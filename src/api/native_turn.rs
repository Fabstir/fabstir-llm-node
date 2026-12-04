// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! NV3 and NV4 (plan `IMPLEMENTATION-UKH1-NATIVE-VISION.md`, D4, D7, D8, D9,
//! D13, D14, D16): the server's side of native image input, as pure rules.
//! The async calls live in `api::server`; everything here is used ONLY when
//! the requested model has a projector, so a host without one runs exactly
//! the code it ran before.
//!
//! Nothing here logs. No image byte, digest, format or name is ever printed.

use crate::api::image_input::ImageRefusal;
use crate::api::native_vision::{
    media_marker, render_user_content, strip_long_attachment_markers, strip_media_marker,
    strip_plain_attachment_markers, HeldImage, HostImageBytes, IntakeLimits, PreparedImage,
};
use crate::inference::llama_settings::VisionSettings;
use crate::inference::vision_prompt::ImageSize;
use crate::job_processor::Message;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

/// What a message whose images the host has released shows the model
/// (plan D7).
pub const RELEASED_NOTE: &str = "[An image was attached here; the host no longer holds it.]";

/// What the HC1 summary writer's transcript shows for each image (plan D9).
pub const SUMMARY_IMAGE_WORD: &str = "[Image]";

/// Images decoded at once, host-wide (plan D3).
pub const DECODE_PERMITS: usize = 2;

/// How long a message's images may wait for a decode slot (plan D3) before
/// the message is refused with `IMAGE_INPUT_BUSY` (NV5). The measurement
/// after the decode has no limit: it waits for the model as the text path's
/// token count does.
pub const DECODE_WAIT_SECS: u64 = 60;

/// `/v1/ws` message and frame limit when `WS_MAX_MESSAGE_BYTES` is unset
/// (plan D16: about 50 MB of raw images after base64 and hex).
pub const DEFAULT_WS_MAX_MESSAGE_BYTES: usize = 128 * 1024 * 1024;

/// The smallest `WS_MAX_MESSAGE_BYTES` accepted (the transport's own frame
/// default; less would break messages that work today).
pub const MIN_WS_MAX_MESSAGE_BYTES: usize = 16 * 1024 * 1024;

/// `WS_MAX_MESSAGE_BYTES` (plan D16): unset or blank = the default; a value
/// that is not a whole number of bytes, or is under 16 MiB, refuses the start.
pub fn ws_max_message_bytes_from_env(raw: Option<&str>) -> Result<usize, String> {
    match raw.map(str::trim).filter(|v| !v.is_empty()) {
        None => Ok(DEFAULT_WS_MAX_MESSAGE_BYTES),
        Some(v) => match v.parse::<usize>() {
            Ok(n) if n >= MIN_WS_MAX_MESSAGE_BYTES => Ok(n),
            Ok(n) => Err(format!(
                "WS_MAX_MESSAGE_BYTES must be at least {MIN_WS_MAX_MESSAGE_BYTES} (16 MiB), got {n}"
            )),
            Err(_) => Err(format!(
                "WS_MAX_MESSAGE_BYTES must be a whole number of bytes, got {v:?}"
            )),
        },
    }
}

/// The `/v1/ws` upgrade with its message and frame limits (plan D16), on
/// every host: tungstenite's defaults (64 MiB per message, 16 MiB per frame)
/// close the connection on a message whose images total about 6 MB.
pub fn apply_ws_limits(
    ws: axum::extract::ws::WebSocketUpgrade,
    max_bytes: usize,
) -> axum::extract::ws::WebSocketUpgrade {
    ws.max_message_size(max_bytes).max_frame_size(max_bytes)
}

/// The server's native image state: limits, the host-wide byte count, the
/// decode permits and (tests only) models marked as able to read images.
/// A clone shares the count and the permits.
#[derive(Clone)]
pub struct NativeImageHost {
    pub limits: IntakeLimits,
    pub session_max_bytes: usize,
    pub host: HostImageBytes,
    pub decode_permits: Arc<tokio::sync::Semaphore>,
    pub ws_max_message_bytes: usize,
    /// Test seam: models treated as having a projector, each image measured
    /// as the given size. Empty outside tests.
    pub test_models: HashMap<String, ImageSize>,
}

impl NativeImageHost {
    pub fn new(settings: &VisionSettings, ws_max_message_bytes: usize) -> Self {
        Self {
            limits: IntakeLimits::from_settings(settings),
            session_max_bytes: settings.session_max_bytes,
            host: HostImageBytes::new(settings.host_max_bytes),
            decode_permits: Arc::new(tokio::sync::Semaphore::new(DECODE_PERMITS)),
            ws_max_message_bytes,
            test_models: HashMap::new(),
        }
    }
}

/// The refusal decided before any image is decoded, on a host where the
/// native path is on (plan D16's order: a projector for this model, then the
/// adapter, then the count; the 40 MB total and the decode follow in
/// `prepare_images`).
pub fn native_refusal_before_intake(
    model_reads_images: bool,
    adapter_free: bool,
    images: usize,
    max_images: usize,
) -> Option<ImageRefusal> {
    if images == 0 {
        return None;
    }
    if !model_reads_images {
        return Some(ImageRefusal::NotForModel { images });
    }
    if !adapter_free {
        return Some(ImageRefusal::NotForAdapter { images });
    }
    if images > max_images {
        return Some(ImageRefusal::TooMany {
            images,
            max: max_images,
        });
    }
    None
}

/// The refusal for images on the unencrypted WebSocket of a host that reads
/// images natively (plan D13: no plaintext path for user images). `None` on
/// any other host (today's sidecar path or D21 refusal).
pub fn plaintext_refusal(native_host: bool, images: usize) -> Option<ImageRefusal> {
    (native_host && images > 0).then_some(ImageRefusal::NeedsEncryption { images })
}

/// The new message's text as stored and rendered (plan D4): the media
/// marker always goes; the plain UI markers go when the message carries
/// images; the long "not available" form goes when the session holds any
/// image (extraction's whole-prompt fallback could bring the page's history
/// in while the host still holds the picture).
pub fn clean_new_message(latest: &str, carries_images: bool, session_holds_images: bool) -> String {
    let mut text = strip_media_marker(latest);
    if carries_images {
        text = strip_plain_attachment_markers(&text);
    }
    if session_holds_images {
        text = strip_long_attachment_markers(&text);
    }
    text
}

/// Carry-over on a regenerate (plan D7, G12b). The cut removed the message
/// at `keep` (`removed_text`, its stored text) with `cut_images`. They go to
/// the new message only when it carries none of its own AND its text, after
/// the D4 strips, equals the removed message's: an edit carries nothing.
pub fn carry_over(
    cut_images: Option<Vec<HeldImage>>,
    removed_text: Option<&str>,
    new_has_images: bool,
    new_text: &str,
) -> Option<Vec<HeldImage>> {
    if new_has_images {
        return None;
    }
    let images = cut_images.filter(|v| !v.is_empty() && v.iter().all(HeldImage::is_held))?;
    (removed_text? == new_text).then_some(images)
}

/// Carry-over on the retry of a regenerate whose turn stored nothing (NV5,
/// plan D7): the session's pending carry goes to the new message when it
/// brings no images of its own, its text (after the D4 strips) equals the
/// redone message's, and the stored history has not grown since the cut.
pub fn carry_pending(
    pending: Option<&crate::api::websocket::session::PendingCarry>,
    history_len: usize,
    new_has_images: bool,
    new_text: &str,
) -> Option<Vec<HeldImage>> {
    let pending = pending.filter(|p| p.history_len == history_len)?;
    carry_over(
        Some(pending.images.clone()),
        Some(&pending.text),
        new_has_images,
        new_text,
    )
}

/// NV5: the start is refused when a projector is configured
/// (`LLAMA_MMPROJ_PATH`) but the node will not load the `MODEL_PATH` model
/// it belongs to (`DISABLE_LLM`, or no file there): a configured projector
/// is never silently unused.
pub fn projector_unused_refusal(mmproj_configured: bool, model_loads: bool) -> Option<String> {
    (mmproj_configured && !model_loads).then(|| {
        "LLAMA_MMPROJ_PATH is set but the model at MODEL_PATH will not be loaded \
         (DISABLE_LLM is set or the file is missing); the projector would go unused, \
         refusing to start"
            .to_string()
    })
}

/// Tokens a stored message's images take, held or released (plan D8: a
/// release must not move the window start back).
pub fn image_tokens_of(images: Option<&Vec<HeldImage>>) -> usize {
    images.map_or(0, |v| v.iter().map(|i| i.size.n_tokens).sum())
}

/// Each stored message's (is user, cost) for the window rule
/// (`stable_history_start`): its text tokens plus [`image_tokens_of`] its
/// images. Without images, exactly today's costs.
pub fn message_costs(
    messages: &[Message],
    text_tokens: &[usize],
    images: &BTreeMap<usize, Vec<HeldImage>>,
) -> Vec<(bool, usize)> {
    messages
        .iter()
        .zip(text_tokens)
        .enumerate()
        .map(|(i, (m, tokens))| (m.role == "user", tokens + image_tokens_of(images.get(&i))))
        .collect()
}

/// The window's messages as the model sees them, and the pixels in render
/// order (plan D7). A user message with held images gets one marker per
/// image before its text; one whose images were released gets the note; the
/// marker is removed from every message's text first (it cannot come from a
/// stored or client message).
pub fn render_window(
    window: &[Message],
    from: usize,
    images: &BTreeMap<usize, Vec<HeldImage>>,
) -> (Vec<Message>, Vec<Arc<PreparedImage>>) {
    let mut pixels = Vec::new();
    let rendered = window
        .iter()
        .enumerate()
        .map(|(i, message)| {
            let held = images.get(&(from + i)).filter(|v| !v.is_empty());
            let content = match held {
                Some(v) if v.iter().all(HeldImage::is_held) => {
                    pixels.extend(v.iter().filter_map(|h| h.image().cloned()));
                    render_user_content(v.len(), &message.content)
                }
                Some(_) => format!("{RELEASED_NOTE}\n{}", strip_media_marker(&message.content)),
                None => strip_media_marker(&message.content),
            };
            Message {
                content,
                ..message.clone()
            }
        })
        .collect();
    (rendered, pixels)
}

/// The new message with its `images` markers, as the model sees it. A
/// client-held ChatML conversation (8.67.9) gets them at the start of its
/// last user turn, so it still parses as one.
pub fn render_latest(prompt: &str, images: usize) -> String {
    if images == 0 {
        return prompt.to_string();
    }
    const USER: &str = "<|im_start|>user\n";
    if crate::utils::context::client_held_conversation(prompt).is_some() {
        if let Some(at) = prompt.rfind(USER) {
            let body = at + USER.len();
            return format!(
                "{}{}",
                &prompt[..body],
                render_user_content(images, &prompt[body..])
            );
        }
    }
    render_user_content(images, prompt)
}

/// The HC1 summary writer's copy of the messages `from..`: each image of a
/// message becomes the word `[Image]` in front of its text (plan D9), never
/// bytes or a marker.
pub fn summary_messages(
    messages: &[Message],
    from: usize,
    images: &BTreeMap<usize, Vec<HeldImage>>,
) -> Vec<Message> {
    messages
        .iter()
        .enumerate()
        .map(|(i, message)| {
            let text = strip_media_marker(&message.content);
            let content = match images.get(&(from + i)).map(Vec::len).unwrap_or(0) {
                0 => text,
                n => format!("{} {}", vec![SUMMARY_IMAGE_WORD; n].join(" "), text),
            };
            Message {
                content,
                ..message.clone()
            }
        })
        .collect()
}

/// The images of one turn as the server hands them to the prompt builder and
/// the engine.
#[derive(Clone, Default)]
pub struct ImagePrompt {
    /// Every image of the prompt in render order: history first, then the
    /// new message's.
    pub images: Vec<Arc<PreparedImage>>,
    /// How many of them are the new message's (rendered on it).
    pub latest_images: usize,
}

impl ImagePrompt {
    /// The original bytes' digests in render order (the proof, D11).
    pub fn digests(&self) -> Vec<[u8; 32]> {
        self.images.iter().map(|i| *i.original_sha256).collect()
    }
}

/// The marker count of a rendered prompt must equal its image count (the
/// engine checks too); a mismatch is an internal error before anything is
/// committed, tracked or evaluated.
pub fn check_prompt_images(prompt: &str, images: usize) -> Result<(), String> {
    let markers = crate::api::native_vision::count_markers(prompt, media_marker());
    if markers == images {
        Ok(())
    } else {
        Err(format!(
            "the prompt has {markers} image marker(s) for {images} image(s)"
        ))
    }
}

/// What a turn on a model with a projector carries beside its text (in
/// `TurnInputs::native`).
#[derive(Clone, Default)]
pub struct NativeTurn {
    pub prompt: ImagePrompt,
    /// Images the new message took over from the redone one (plan D7).
    pub carried: usize,
    /// Cells taken by images in this prompt (D14 `usage.image_tokens`).
    pub image_tokens: usize,
    /// The new message's images, stored with it after the reply.
    pub to_store: Vec<HeldImage>,
    /// The history epoch the turn planned from (after its own cut); the
    /// store refuses the turn when it has changed.
    pub epoch_read: u64,
}

/// `stream_end.usage` of a turn whose prompt holds images (plan D14):
/// `image_tokens` and `images_carried`. Nothing is added otherwise, and
/// `vlm_tokens` never appears on this path.
pub fn add_image_usage(usage: &mut serde_json::Value, native: Option<&NativeTurn>) {
    if let Some(turn) = native.filter(|t| !t.prompt.images.is_empty()) {
        if usage.is_object() {
            usage["image_tokens"] = serde_json::json!(turn.image_tokens);
            usage["images_carried"] = serde_json::json!(turn.carried);
        }
    }
}

impl NativeTurn {
    /// A turn whose prompt holds only the new message's images (no session,
    /// an aside, a client-held conversation, the last-10 fallback; plan
    /// D13). `store`: the turn is stored, so its images are too.
    pub fn new_only(images: &[HeldImage], store: bool, epoch_read: u64) -> Self {
        Self {
            prompt: ImagePrompt {
                images: images.iter().filter_map(|h| h.image().cloned()).collect(),
                latest_images: images.len(),
            },
            carried: 0,
            image_tokens: images.iter().map(|h| h.size.n_tokens).sum(),
            to_store: if store { images.to_vec() } else { Vec::new() },
            epoch_read,
        }
    }
}
