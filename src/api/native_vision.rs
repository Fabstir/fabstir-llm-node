// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! NV1 (plan `IMPLEMENTATION-UKH1-NATIVE-VISION.md`, D3, D4, D6, D11): the
//! pure, model-free core of native image input.
//!
//! - Intake (D3): base64 decode, format from the bytes, dimensions from the
//!   header before any pixel is decoded, decode in Rust under allocation
//!   limits, EXIF orientation, GIF first frame, alpha flattened onto white,
//!   RGB8, downscaled to the token cap. llama.cpp only ever receives raw RGB
//!   of a known size; its own decoders (stb_image, ffmpeg) are never used.
//! - Markers and text (D4): a per-process random media marker, the strips of
//!   the UI's attachment markers, rendering a user turn, splitting a rendered
//!   prompt into text and image parts.
//! - Keys and proof bytes (D6, D11).
//!
//! Nothing here logs. No image byte, hash, format or name is ever printed:
//! the `Debug` of [`PreparedImage`] shows only its size in pixels.

use crate::inference::llama_settings::VisionSettings;
use base64::engine::general_purpose::{GeneralPurpose, GeneralPurposeConfig};
use base64::engine::DecodePaddingMode;
use base64::Engine as _;
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader};
use sha2::{Digest, Sha256};
use std::io::Cursor;
use std::sync::OnceLock;
use zeroize::{Zeroize, Zeroizing};

/// Longest side accepted from a client's header (plan D3).
pub const MAX_SIDE: u32 = 16_384;
/// Most pixels accepted from a client's header (plan D3: a 48 MP phone photo fits).
pub const MAX_PIXELS_IN: u64 = 50_000_000;
/// Allocation cap handed to the decoder (plan D3: a 50 MP RGBA picture is 200 MB).
pub const DECODE_MAX_ALLOC: u64 = 256 * 1024 * 1024;

/// One image as the model will be given it. `Debug` prints only `nx x ny`.
pub struct PreparedImage {
    /// `nx * ny * 3` bytes, after orientation, alpha flatten and downscale.
    pub rgb: Zeroizing<Vec<u8>>,
    pub nx: u32,
    pub ny: u32,
    /// SHA-256 of the decoded base64 bytes (what the client sent), for the
    /// proof (D11). Zeroised on drop, as the pixels are.
    pub original_sha256: Zeroizing<[u8; 32]>,
    /// Reuse key (D6), see [`image_key`]. Zeroised on drop.
    pub key: Zeroizing<[u8; 32]>,
}

impl std::fmt::Debug for PreparedImage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "PreparedImage({}x{})", self.nx, self.ny)
    }
}

/// Bounds the intake works within.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IntakeLimits {
    /// Longest side accepted from the header.
    pub max_side: u32,
    /// Most pixels accepted from the header.
    pub max_pixels_in: u64,
    /// Most pixels handed on (the image is downscaled to fit).
    pub max_pixels_out: u64,
    /// The process's image token bounds (part of the reuse key).
    pub min_tokens: u32,
    pub max_tokens: u32,
    /// Most decoded (base64-decoded) bytes on one message.
    pub max_decoded_bytes: usize,
}

impl IntakeLimits {
    pub fn from_settings(v: &VisionSettings) -> Self {
        Self {
            max_side: MAX_SIDE,
            max_pixels_in: MAX_PIXELS_IN,
            max_pixels_out: v.max_pixels(),
            min_tokens: v.image_min_tokens,
            max_tokens: v.image_max_tokens,
            max_decoded_bytes: v.message_max_bytes,
        }
    }
}

/// Why an image could not be taken in. Carries no user content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IntakeError {
    /// No `data` string, or it is not base64.
    NotBase64,
    /// The bytes are not PNG, JPEG, WebP or GIF.
    UnsupportedFormat,
    /// The header's dimensions are over the limits; nothing was decoded.
    TooLarge { width: u32, height: u32 },
    /// The pixel data could not be decoded.
    Decode,
    /// The message's images total more decoded bytes than allowed.
    MessageTooLarge { bytes: usize, max: usize },
}

fn b64_engine() -> GeneralPurpose {
    GeneralPurpose::new(
        &base64::alphabet::STANDARD,
        GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent),
    )
}

/// The base64 text of an entry (`{data, format}`), trimmed.
fn entry_data(entry: &serde_json::Value) -> Result<&str, IntakeError> {
    entry
        .get("data")
        .and_then(|d| d.as_str())
        .map(str::trim)
        .filter(|d| !d.is_empty())
        .ok_or(IntakeError::NotBase64)
}

/// The decoded length of base64 text, without decoding it. Exact for
/// well-formed standard base64 with or without padding; malformed text is
/// caught by the decode itself.
fn decoded_len(data: &str) -> usize {
    let unpadded = data.trim_end_matches('=').len();
    unpadded / 4 * 3 + (unpadded % 4).saturating_sub(1)
}

/// Pixels out for an `nx x ny` image under `max_pixels` (aspect kept, never
/// upscaled, at least 1 x 1).
pub fn fit_within(nx: u32, ny: u32, max_pixels: u64) -> (u32, u32) {
    let pixels = u64::from(nx) * u64::from(ny);
    if pixels <= max_pixels || nx == 0 || ny == 0 {
        return (nx, ny);
    }
    let scale = (max_pixels as f64 / pixels as f64).sqrt();
    let mut w = ((f64::from(nx) * scale).floor() as u32).clamp(1, nx);
    let mut h = ((f64::from(ny) * scale).floor() as u32).clamp(1, ny);
    while u64::from(w) * u64::from(h) > max_pixels && (w > 1 || h > 1) {
        if w >= h {
            w -= 1;
        } else {
            h -= 1;
        }
    }
    (w, h)
}

/// Decode one carried entry (`{data, format}`; `format` is ignored for
/// decoding: the bytes decide).
pub fn prepare_image(
    entry: &serde_json::Value,
    limits: &IntakeLimits,
) -> Result<PreparedImage, IntakeError> {
    let data = entry_data(entry)?;
    let estimate = decoded_len(data);
    if estimate > limits.max_decoded_bytes {
        return Err(IntakeError::MessageTooLarge {
            bytes: estimate,
            max: limits.max_decoded_bytes,
        });
    }
    let bytes = Zeroizing::new(
        b64_engine()
            .decode(data)
            .map_err(|_| IntakeError::NotBase64)?,
    );
    let original_sha256: [u8; 32] = Sha256::digest(&bytes[..]).into();

    let format = image::guess_format(&bytes).map_err(|_| IntakeError::UnsupportedFormat)?;
    if !matches!(
        format,
        ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::WebP | ImageFormat::Gif
    ) {
        return Err(IntakeError::UnsupportedFormat);
    }

    let mut reader = ImageReader::with_format(Cursor::new(&bytes[..]), format);
    let mut decoder_limits = image::Limits::default();
    decoder_limits.max_alloc = Some(DECODE_MAX_ALLOC);
    reader.limits(decoder_limits);
    // The header only: no pixel is decoded before the size is known to be fine.
    let mut decoder = reader.into_decoder().map_err(|_| IntakeError::Decode)?;
    let (width, height) = decoder.dimensions();
    if width > limits.max_side
        || height > limits.max_side
        || u64::from(width) * u64::from(height) > limits.max_pixels_in
    {
        return Err(IntakeError::TooLarge { width, height });
    }
    if width == 0 || height == 0 {
        return Err(IntakeError::Decode);
    }
    let orientation = decoder
        .orientation()
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut img = DynamicImage::from_decoder(decoder).map_err(|_| IntakeError::Decode)?;
    img.apply_orientation(orientation);
    drop(bytes);

    let (nx, ny) = (img.width(), img.height());
    let full: Zeroizing<Vec<u8>> = if img.color().has_alpha() {
        let rgba = Zeroizing::new(img.into_rgba8().into_raw());
        let mut rgb = Vec::with_capacity(rgba.len() / 4 * 3);
        for px in rgba.chunks_exact(4) {
            let a = u32::from(px[3]);
            for &c in &px[..3] {
                // Over white: c * a + 255 * (255 - a), rounded.
                let v = (u32::from(c) * a + 255 * (255 - a) + 127) / 255;
                rgb.push(v as u8);
            }
        }
        Zeroizing::new(rgb)
    } else {
        Zeroizing::new(img.into_rgb8().into_raw())
    };

    let (ox, oy) = fit_within(nx, ny, limits.max_pixels_out);
    let rgb = if (ox, oy) == (nx, ny) {
        full
    } else {
        let mut full = full;
        let src: image::RgbImage = image::ImageBuffer::from_raw(nx, ny, std::mem::take(&mut *full))
            .ok_or(IntakeError::Decode)?;
        let out = image::imageops::resize(&src, ox, oy, image::imageops::FilterType::CatmullRom);
        // Wipe the full-size copy we own before it is freed.
        src.into_raw().zeroize();
        Zeroizing::new(out.into_raw())
    };
    debug_assert_eq!(rgb.len(), ox as usize * oy as usize * 3);
    let key = image_key(&rgb, ox, oy, limits.min_tokens, limits.max_tokens);
    Ok(PreparedImage {
        rgb,
        nx: ox,
        ny: oy,
        original_sha256: Zeroizing::new(original_sha256),
        key: Zeroizing::new(key),
    })
}

/// All of a message's entries, in order. The total decoded size is checked
/// against `max_decoded_bytes` BEFORE any pixel is decoded; any entry that
/// cannot be taken in refuses the whole message (fail closed, D3).
pub fn prepare_images(
    entries: &[serde_json::Value],
    limits: &IntakeLimits,
) -> Result<Vec<PreparedImage>, IntakeError> {
    let mut total = 0usize;
    for e in entries {
        total = total.saturating_add(decoded_len(entry_data(e)?));
    }
    if total > limits.max_decoded_bytes {
        return Err(IntakeError::MessageTooLarge {
            bytes: total,
            max: limits.max_decoded_bytes,
        });
    }
    entries.iter().map(|e| prepare_image(e, limits)).collect()
}

/// Domain tag of [`image_key`].
pub const IMAGE_KEY_DOMAIN: &[u8] = b"fabstir-image-key-v1";

/// The reuse key of an image (D6): SHA-256 over the domain tag, `nx`, `ny`,
/// `min_tokens`, `max_tokens` (each u32 big-endian), then the RGB bytes. Two
/// different images, or one image under different bounds, never share a key.
pub fn image_key(rgb: &[u8], nx: u32, ny: u32, min_tokens: u32, max_tokens: u32) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(IMAGE_KEY_DOMAIN);
    h.update(nx.to_be_bytes());
    h.update(ny.to_be_bytes());
    h.update(min_tokens.to_be_bytes());
    h.update(max_tokens.to_be_bytes());
    h.update(rgb);
    h.finalize().into()
}

// ---- markers and text (D4) ----

static MEDIA_MARKER: OnceLock<String> = OnceLock::new();

/// The per-process random media marker, `<__fabstir_media_` + 32 lowercase
/// hex + `__>`. A client cannot know it, so cannot type it.
pub fn media_marker() -> &'static str {
    MEDIA_MARKER.get_or_init(|| {
        use rand::RngCore;
        let mut b = [0u8; 16];
        rand::rngs::OsRng.fill_bytes(&mut b);
        format!("<__fabstir_media_{}__>", hex::encode(b))
    })
}

/// Removes every occurrence of the marker (belt and braces: it is random).
pub fn strip_media_marker(text: &str) -> String {
    text.replace(media_marker(), "")
}

/// The suffix that marks the long form of the UI's attachment line (G14b).
pub const NOT_AVAILABLE_SUFFIX: &str = "(the image is not available in this session)]";

fn attached_image_re() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r"\[Attached image: [^\]]*\]").expect("static regex"))
}

/// `text` with the matches of `re` that `remove` picks taken out. Text with
/// nothing removed comes back byte for byte. Only where something was
/// removed is the text tidied: the gap it leaves is at most one blank line
/// (two newlines), and at the start or end of the text it goes altogether.
fn remove_matches(text: &str, re: &regex::Regex, remove: impl Fn(&str) -> bool) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    let mut removed = false;
    for m in re.find_iter(text) {
        if !remove(m.as_str()) {
            continue;
        }
        join_tidy(&mut out, &text[last..m.start()], removed);
        removed = true;
        last = m.end();
    }
    if !removed {
        return text.to_string();
    }
    join_tidy(&mut out, &text[last..], true);
    if last == text.len() || text[last..].trim().is_empty() {
        out.truncate(out.trim_end().len());
    }
    out
}

/// Appends `piece` to `out`; `after_removal`: a removed match lies between
/// them, so the newlines on both sides of the join are tidied.
fn join_tidy(out: &mut String, piece: &str, after_removal: bool) {
    if !after_removal {
        out.push_str(piece);
        return;
    }
    if out.trim().is_empty() {
        out.clear();
        out.push_str(piece.trim_start());
        return;
    }
    let left = out.len() - out.trim_end_matches('\n').len();
    let right = piece.len() - piece.trim_start_matches('\n').len();
    if left + right > 2 {
        out.truncate(out.len() - left);
        out.push_str("\n\n");
        out.push_str(&piece[right..]);
    } else {
        out.push_str(piece);
    }
}

/// The plain UI markers of the message that carries images:
/// `<<ATTACHMENTS>>..<</ATTACHMENTS>>` blocks, the `<<DISPLAY>>` tags (their
/// content kept) and `[Attached image: NAME]`, but NOT the long form
/// `[Attached image: NAME (the image is not available in this session)]`,
/// which is left untouched (D4). Only where something was removed is the
/// text tidied (`remove_matches`); text with none of them comes back byte
/// for byte (a code block's blank lines are the user's).
pub fn strip_plain_attachment_markers(text: &str) -> String {
    static ATTACH: OnceLock<regex::Regex> = OnceLock::new();
    static DISPLAY: OnceLock<regex::Regex> = OnceLock::new();
    let attach = ATTACH.get_or_init(|| {
        regex::Regex::new(r"(?s)<<ATTACHMENTS>>.*?<</ATTACHMENTS>>").expect("static regex")
    });
    let display =
        DISPLAY.get_or_init(|| regex::Regex::new(r"<</?DISPLAY>>").expect("static regex"));
    let cleaned = remove_matches(text, attach, |_| true);
    let cleaned = remove_matches(&cleaned, display, |_| true);
    remove_matches(&cleaned, attached_image_re(), |m| {
        !m.ends_with(NOT_AVAILABLE_SUFFIX)
    })
}

/// The long form only (used when the session holds images, D4), tidied as
/// [`strip_plain_attachment_markers`] is.
pub fn strip_long_attachment_markers(text: &str) -> String {
    remove_matches(text, attached_image_re(), |m| {
        m.ends_with(NOT_AVAILABLE_SUFFIX)
    })
}

/// A user turn's content: one marker per image, contiguous, in order, then
/// the text (no separator), the text first cleaned of any marker.
pub fn render_user_content(images: usize, text: &str) -> String {
    let marker = media_marker();
    let mut out = String::with_capacity(marker.len() * images + text.len());
    for _ in 0..images {
        out.push_str(marker);
    }
    out.push_str(&strip_media_marker(text));
    out
}

/// One part of a rendered prompt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PromptPart {
    Text(String),
    /// Index into the prompt's image list, in order.
    Image(usize),
}

/// Split a rendered prompt at the marker. Empty text parts are skipped (a
/// zero-token decode is an error). Image indices count up from 0.
pub fn split_at_markers(prompt: &str, marker: &str) -> Vec<PromptPart> {
    let mut parts = Vec::new();
    let mut next_image = 0usize;
    for (i, piece) in prompt.split(marker).enumerate() {
        if i > 0 {
            parts.push(PromptPart::Image(next_image));
            next_image += 1;
        }
        if !piece.is_empty() {
            parts.push(PromptPart::Text(piece.to_string()));
        }
    }
    parts
}

/// Occurrences of the marker in a rendered prompt.
pub fn count_markers(prompt: &str, marker: &str) -> usize {
    prompt.matches(marker).count()
}

/// Whether the part at `index` (of the split list) adds BOS: only the first
/// part, and only when it is text (D4).
pub fn part_adds_bos(index: usize, part: &PromptPart) -> bool {
    index == 0 && matches!(part, PromptPart::Text(_))
}

// ---- proof bytes (D11) ----

/// What each marker becomes in the committed bytes (the random marker is
/// unknowable to the client).
pub const PROOF_IMAGE_PLACEHOLDER: &str = "<image>";
/// Domain tag of the committed bytes of a prompt with images.
pub const PROOF_DOMAIN: &[u8] = b"fabstir-prompt-images-v1";

/// No digests: exactly `prompt.as_bytes()` (today's commitment). With
/// digests: the domain tag, the byte length of the text as u64 big-endian,
/// the prompt with every marker replaced by [`PROOF_IMAGE_PLACEHOLDER`], the
/// count as u32 big-endian, then each 32-byte digest in order (D11).
pub fn proof_bytes(prompt: &str, marker: &str, digests: &[[u8; 32]]) -> Vec<u8> {
    if digests.is_empty() {
        return prompt.as_bytes().to_vec();
    }
    let text = prompt.replace(marker, PROOF_IMAGE_PLACEHOLDER);
    let mut out = Vec::with_capacity(PROOF_DOMAIN.len() + 8 + text.len() + 4 + 32 * digests.len());
    out.extend_from_slice(PROOF_DOMAIN);
    out.extend_from_slice(&(text.len() as u64).to_be_bytes());
    out.extend_from_slice(text.as_bytes());
    out.extend_from_slice(&(digests.len() as u32).to_be_bytes());
    for d in digests {
        out.extend_from_slice(d);
    }
    out
}

// ---- held images and host-wide accounting (NV3, plan D7) ----

/// The bytes of held images across every session on the host. Shared by
/// every [`HeldBytes`] guard; the count returns to what it was when the last
/// clone of a held image is dropped, on every path (cut, clear, settlement,
/// release, a turn that fails).
#[derive(Clone, Debug)]
pub struct HostImageBytes {
    held: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    max: usize,
}

impl HostImageBytes {
    pub fn new(max: usize) -> Self {
        Self {
            held: Default::default(),
            max,
        }
    }

    /// Bytes held now.
    pub fn held(&self) -> usize {
        self.held.load(std::sync::atomic::Ordering::SeqCst)
    }

    pub fn max(&self) -> usize {
        self.max
    }

    /// Count `bytes` against the host cap, or `None` when they would pass it.
    pub fn try_reserve(&self, bytes: usize) -> Option<HeldBytes> {
        use std::sync::atomic::Ordering;
        let mut current = self.held.load(Ordering::SeqCst);
        loop {
            let next = current.checked_add(bytes).filter(|n| *n <= self.max)?;
            match self
                .held
                .compare_exchange(current, next, Ordering::SeqCst, Ordering::SeqCst)
            {
                Ok(_) => {
                    return Some(HeldBytes {
                        counter: self.held.clone(),
                        bytes,
                    })
                }
                Err(seen) => current = seen,
            }
        }
    }
}

/// One image's bytes counted against the host cap; uncounted on drop.
pub struct HeldBytes {
    counter: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    bytes: usize,
}

impl Drop for HeldBytes {
    fn drop(&mut self) {
        self.counter
            .fetch_sub(self.bytes, std::sync::atomic::Ordering::SeqCst);
    }
}

struct HeldPixels {
    image: std::sync::Arc<PreparedImage>,
    _counted: HeldBytes,
}

/// An image a session holds with its user message (plan D7). Cloning shares
/// the pixels (an `Arc`), never copies them. Once released, only its size is
/// kept: the window rule still counts its tokens (D8) and the message renders
/// a note instead. `Debug` prints only the size in pixels and cells.
#[derive(Clone)]
pub struct HeldImage {
    pixels: Option<std::sync::Arc<HeldPixels>>,
    pub size: crate::inference::vision_prompt::ImageSize,
    nx: u32,
    ny: u32,
}

impl HeldImage {
    /// `counted` must be the host-cap reservation for `image.rgb.len()` bytes.
    pub fn new(
        image: std::sync::Arc<PreparedImage>,
        size: crate::inference::vision_prompt::ImageSize,
        counted: HeldBytes,
    ) -> Self {
        let (nx, ny) = (image.nx, image.ny);
        Self {
            pixels: Some(std::sync::Arc::new(HeldPixels {
                image,
                _counted: counted,
            })),
            size,
            nx,
            ny,
        }
    }

    /// The pixels, while held.
    pub fn image(&self) -> Option<&std::sync::Arc<PreparedImage>> {
        self.pixels.as_ref().map(|p| &p.image)
    }

    pub fn is_held(&self) -> bool {
        self.pixels.is_some()
    }

    /// Bytes this image holds (0 once released).
    pub fn held_bytes(&self) -> usize {
        self.image().map_or(0, |i| i.rgb.len())
    }

    /// Let go of the pixels (zeroised when the last clone goes); the size stays.
    pub fn release(&mut self) {
        self.pixels = None;
    }
}

impl std::fmt::Debug for HeldImage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "HeldImage({}x{}, {} cells{})",
            self.nx,
            self.ny,
            self.size.n_tokens,
            if self.is_held() { "" } else { ", released" }
        )
    }
}
