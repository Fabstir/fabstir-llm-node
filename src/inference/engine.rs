// Copyright (c) 2025 Fabstir
// SPDX-License-Identifier: BUSL-1.1
use crate::api::native_vision::{
    media_marker, part_adds_bos, split_at_markers, PreparedImage, PromptPart,
};
use crate::inference::session_reuse::{
    prefill_segments, push_snapshot, ReleaseWhich, ReuseOwner, ReusePlan, ReuseStats,
    SnapshotBytes, MAX_SNAPSHOTS, MAX_SNAPSHOT_BYTES,
};
use crate::inference::vision_prompt::{
    check_marker_count, check_prompt_fits, cut_position, decode_steps, group_from_chunks,
    kept_context_is_consistent, plan_reuse_keys, pos_max_after_cut, snapshot_boundaries, ChunkInfo,
    DecodeStep, GroupChunks, ImageGroup, ImageSize, LayoutPart, PositionMap, PromptKey,
    PromptLayout,
};
use anyhow::{anyhow, Result};
use futures::FutureExt;
use llama_cpp_2::{
    context::params::{KvCacheType, LlamaContextParams},
    context::session::LlamaStateSeqFlags,
    context::LlamaContext,
    llama_backend::LlamaBackend,
    llama_batch::LlamaBatch,
    model::{params::LlamaModelParams, LlamaModel},
    mtmd::{
        MtmdBitmap, MtmdContext, MtmdContextParams, MtmdInputChunkType, MtmdInputChunks,
        MtmdInputText,
    },
    sampling::LlamaSampler,
    token::LlamaToken,
};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::num::NonZeroU32;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, RwLock};
use tokio_stream::wrappers::ReceiverStream;
use uuid::Uuid;

/// Tokenize `text` the way llama-cpp-2 0.1.154's `str_to_token` did: special
/// tokens are ALWAYS parsed (`<|im_start|>` becomes one control token, not
/// plain text), and BOS is added only when `add_bos` (the old `AddBos`).
/// Getting `parse_special` wrong yields fluent garbage, not an error (U1).
pub fn tokenize_like_0_1_154(model: &LlamaModel, text: &str, add_bos: bool) -> Vec<LlamaToken> {
    model.vocab().tokenize(text.as_bytes(), add_bos, true)
}

/// Render one generated token as 0.1.154's
/// `token_to_bytes(token, Special::Tokenize)` did: special tokens rendered
/// (e.g. `<think>`), no lstrip. An empty piece was the old
/// `UnknownTokenType` error and stays an error here.
pub fn render_token_like_0_1_154(model: &LlamaModel, token: LlamaToken) -> Result<Vec<u8>> {
    let bytes = model.vocab().token_to_piece(token, true, None);
    if bytes.is_empty() {
        return Err(anyhow!(
            "token {} has no text (unknown token type)",
            token.0
        ));
    }
    Ok(bytes)
}

/// Sanitize prompt text for tokenization
///
/// Removes characters that cause issues with C string handling in llama.cpp:
/// - Null bytes (\0) - C strings use null as terminator
/// - Other control characters that may cause issues
///
/// This is necessary when prompt content comes from PDFs or other binary sources
/// that may contain embedded null bytes or invalid Unicode.
fn sanitize_prompt_for_tokenizer(prompt: &str) -> String {
    prompt.chars().filter(|c| tokenizer_keeps(*c)).collect()
}

/// Whether the tokenizer step keeps `c` ([`sanitize_prompt_for_tokenizer`]): it
/// deletes NUL (a C string terminator, NulError) and the other C0 control
/// characters except tab (0x09), newline (0x0A) and carriage return (0x0D).
/// Q4.6 (plan D9, D9a): message cleaning (`utils::context`) drops the same
/// characters BEFORE it looks for special-token strings, through this one
/// predicate, so that it sees what the tokenizer will see and the two cannot drift.
pub fn tokenizer_keeps(c: char) -> bool {
    c != '\0' && (c >= ' ' || c == '\t' || c == '\n' || c == '\r')
}

/// Clamp a requested `max_tokens` to the context room that actually remains.
///
/// The generation loop runs until `prompt_tokens + max_tokens`, but the context
/// window is a hard wall: crossing `context_size` fails the decode part-way
/// through, which on a paid session means erroring out *after* escrow is open and
/// tokens have already been billed. The caller can legitimately ask for more than
/// fits — a client that always sends `max_tokens: 16000` against a 32k window is
/// not doing anything wrong, and most such requests stop at EOS long before the
/// wall — so this clamps rather than rejects. An over-large request then ends
/// cleanly with `finish_reason: length` instead of failing mid-stream.
///
/// Callers must already have rejected `prompt_tokens >= context_size`; the
/// saturating subtraction is a belt-and-braces guard, not the real check.
pub(crate) fn clamp_max_tokens_to_context(
    requested: usize,
    prompt_tokens: usize,
    context_size: usize,
) -> usize {
    let room = context_size.saturating_sub(prompt_tokens);
    requested.min(room)
}

/// The text every deadline error carries (HC1, plan D6).
pub const DEADLINE_ERROR: &str = "deadline reached";

/// An error once `deadline` has passed; `None` never fails.
fn past_deadline(deadline: Option<Instant>) -> Result<()> {
    match deadline {
        Some(deadline) if Instant::now() >= deadline => Err(anyhow!(DEADLINE_ERROR)),
        _ => Ok(()),
    }
}

/// TC1 (plan D3a, D8, D9, D10): a turn whose prompt was rendered by the model's
/// own chat template. Present only on a tool-calling (`messages`) turn; without
/// it the engine does exactly what it did before.
#[derive(Clone)]
pub struct ToolTurn {
    /// The prompt, cut for the tokeniser: each text with "parse special tokens"
    /// (plan D8). A token never spans two segments.
    pub segments: Vec<(String, bool)>,
    /// Where the turn's images go (plan D13), one entry per image of the
    /// request in order: the index of the segment the image comes before. Each
    /// image is a part of the prompt of its own, so no token spans one.
    pub image_breaks: Vec<usize>,
    /// The think opener of the template's generation prompt, put in front of the
    /// first generated piece (plan D9); not taken from `MODEL_CHAT_TEMPLATE`.
    pub think_opener: Option<String>,
    /// Every stream item carries the raw bytes and token ids it stands for
    /// ([`TokenInfo::raw`]), for the turn's parser (plan D10; CC1 D5). The
    /// frames' text is not what a parser needs: it carries the opener and a
    /// normalised thought tag. The producer hands a group to the parser when
    /// its frame has been written to the client, never before.
    pub carry_raw: bool,
}

/// The token ids of a tool turn's prompt (plan D8): each segment tokenised on its
/// own, special tokens parsed only where the segment says so, BOS as for a whole
/// prompt (on the first segment). The tokeniser step's deletions apply to every
/// segment, as to every prompt.
pub fn tokenize_tool_turn(model: &LlamaModel, segments: &[(String, bool)]) -> Vec<i32> {
    let mut ids = Vec::new();
    for (i, (text, parse_special)) in segments.iter().enumerate() {
        ids.extend(tokenize_tool_segment(model, i, text, *parse_special));
    }
    ids
}

/// One segment of a tool turn's prompt as token ids: BOS only on the first.
fn tokenize_tool_segment(
    model: &LlamaModel,
    index: usize,
    text: &str,
    parse_special: bool,
) -> Vec<i32> {
    let clean = sanitize_prompt_for_tokenizer(text);
    model
        .vocab()
        .tokenize(clean.as_bytes(), index == 0, parse_special)
        .iter()
        .map(|t| t.0)
        .collect()
}

/// The parts of a tool turn's prompt with images (plan D13): the segments'
/// tokens as text parts, each image where `image_breaks` puts it. `image` makes
/// the layout part of image `k`. Pure but for `tokens_of`, so the order is
/// tested without a model.
pub fn tool_turn_parts<E>(
    segments: usize,
    image_breaks: &[usize],
    mut tokens_of: impl FnMut(usize) -> Vec<i32>,
    mut image: impl FnMut(usize) -> std::result::Result<LayoutPart, E>,
) -> std::result::Result<Vec<LayoutPart>, E> {
    let mut parts = Vec::new();
    let mut text: Vec<i32> = Vec::new();
    let mut next = 0;
    for i in 0..segments {
        while image_breaks.get(next) == Some(&i) {
            if !text.is_empty() {
                parts.push(LayoutPart::Text(std::mem::take(&mut text)));
            }
            parts.push(image(next)?);
            next += 1;
        }
        text.extend(tokens_of(i));
    }
    if !text.is_empty() {
        parts.push(LayoutPart::Text(text));
    }
    Ok(parts)
}

/// A tool turn's prompt with images as a layout, plus each image's chunks in
/// order. Text is tokenised exactly as on a tool turn without images.
fn build_tool_prompt_with_images(
    model: &RealLlamaModel,
    turn: &ToolTurn,
    images: &[Arc<PreparedImage>],
) -> Result<(PromptLayout, Vec<MtmdInputChunks>)> {
    let in_order = turn.image_breaks.windows(2).all(|w| w[0] <= w[1]);
    let in_range = turn.image_breaks.iter().all(|&at| at < turn.segments.len());
    if turn.image_breaks.len() != images.len() || !in_order || !in_range {
        return Err(anyhow!("the turn's images have no place in its prompt"));
    }
    let vision = model
        .vision
        .as_ref()
        .ok_or_else(|| anyhow!("image input is not available for this model"))?;
    let mut image_chunks = Vec::with_capacity(images.len());
    let layout_parts = tool_turn_parts(
        turn.segments.len(),
        &turn.image_breaks,
        |i| {
            let (text, parse_special) = &turn.segments[i];
            tokenize_tool_segment(&model.model, i, text, *parse_special)
        },
        |k| -> Result<LayoutPart> {
            let (chunks, group) = tokenize_image(&vision.0, &images[k])?;
            image_chunks.push(chunks);
            Ok(LayoutPart::Image {
                key: *images[k].key,
                chunks: group,
            })
        },
    )?;
    let layout = PromptLayout::build(&layout_parts)?;
    if layout.groups.len() != image_chunks.len() {
        return Err(anyhow!("image groups and chunks disagree"));
    }
    Ok((layout, image_chunks))
}

/// NV2 (plan D4): the cancel flag, read between the parts of a prompt with
/// images. A cancel there ends the request as a cancel between generated
/// tokens does (finish reason `cancelled`, no tokens), not as an error; the
/// prompt is half read, so nothing is generated and the context is not kept.
fn cancelled_between_parts(request: &InferenceRequest) -> bool {
    request
        .cancel_flag
        .as_ref()
        .is_some_and(|flag| flag.load(Ordering::Acquire))
}

/// A generated token's text with the pending think opener put in front of it, once
/// (8.67.11): the opener rides in the first token's frame so frames still equal tokens.
pub fn with_opener(opener: &mut Option<&'static str>, text: String) -> String {
    match opener.take() {
        Some(o) => format!("{o}{text}"),
        None => text,
    }
}

/// The sampler seed for a request: the client's own seed when it sent one, else
/// llama.cpp's `LLAMA_DEFAULT_SEED`, which makes it draw a fresh random seed. Before
/// 8.67.10 a request with no seed used 0, so the same prompt always produced the same
/// reply: a retry or a Regenerate could not get a different answer, and a malformed tool
/// call at a given step came back identically every time.
///
/// llama.cpp takes a 32-bit seed and reads 0xFFFFFFFF as "random". A client seed below
/// that is used as it is (as in 8.67.11). From 8.67.12 a seed at or above it is mixed
/// down to 32 bits (splitmix64) and never to 0xFFFFFFFF, so it stays repeatable and does
/// not collide with the small seeds clients usually send; in 8.67.11 the low 32 bits were
/// kept, so 0xFFFFFFFF itself became random and 2^32 + n repeated seed n.
pub fn sampler_seed(seed: Option<u64>) -> u32 {
    const RANDOM: u32 = u32::MAX; // LLAMA_DEFAULT_SEED
    match seed {
        None => RANDOM,
        Some(s) if s < u64::from(RANDOM) => s as u32,
        Some(s) => {
            let mixed = splitmix64(s) as u32;
            if mixed == RANDOM {
                RANDOM - 1
            } else {
                mixed
            }
        }
    }
}

/// The splitmix64 finaliser: a fixed, well-mixed 64-bit permutation.
fn splitmix64(mut z: u64) -> u64 {
    z = z.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// v8.21.2: Normalize `<thought>` → `<think>` for consistent thinking tags.
/// GLM-4 emits `<thought>` (special token) but `</think>` (text), creating a mismatch.
fn normalize_thought_token(token: &str) -> &str {
    if token == "<thought>" {
        "<think>"
    } else if token == "</thought>" {
        "</think>"
    } else {
        token
    }
}

/// Result of flushing the UTF-8 byte buffer.
#[derive(Debug, Default)]
struct Utf8FlushResult {
    text: String,
    has_pending_bytes: bool,
    invalid_bytes_discarded: u32,
}

/// Flush a UTF-8 byte buffer, extracting complete characters.
/// If `force` is true, discard any incomplete trailing bytes.
fn flush_utf8_buffer(buf: &mut Vec<u8>, force: bool) -> Utf8FlushResult {
    let mut result = Utf8FlushResult::default();
    while !buf.is_empty() {
        match std::str::from_utf8(buf) {
            Ok(valid) => {
                result.text.push_str(valid);
                buf.clear();
                break;
            }
            Err(e) => {
                let valid_up_to = e.valid_up_to();
                if valid_up_to > 0 {
                    let valid = std::str::from_utf8(&buf[..valid_up_to]).unwrap();
                    result.text.push_str(valid);
                    buf.drain(..valid_up_to);
                    continue;
                }
                match e.error_len() {
                    Some(n) => {
                        result.invalid_bytes_discarded += n as u32;
                        buf.drain(..n);
                        continue;
                    }
                    None => {
                        if force {
                            result.invalid_bytes_discarded += buf.len() as u32;
                            buf.clear();
                        } else {
                            result.has_pending_bytes = true;
                        }
                        break;
                    }
                }
            }
        }
    }
    result
}

/// Parse a KV cache type string into a KvCacheType enum.
/// Supports: "q8_0", "q4_0", "f16", "bf16", "f32" (case-insensitive).
/// Returns None for unrecognized types (will use llama.cpp default = fp16).
pub fn parse_kv_cache_type(s: &str) -> Option<KvCacheType> {
    match s.to_lowercase().as_str() {
        "q8_0" => Some(KvCacheType::Q8_0),
        "q4_0" => Some(KvCacheType::Q4_0),
        "q4_1" => Some(KvCacheType::Q4_1),
        "q5_0" => Some(KvCacheType::Q5_0),
        "q5_1" => Some(KvCacheType::Q5_1),
        "q6_k" => Some(KvCacheType::Q6_K),
        "f16" => Some(KvCacheType::F16),
        "bf16" => Some(KvCacheType::BF16),
        "f32" => Some(KvCacheType::F32),
        _ => None,
    }
}

fn default_repeat_penalty() -> f32 {
    get_penalty_defaults().0
}
fn default_frequency_penalty() -> f32 {
    get_penalty_defaults().1
}
fn default_presence_penalty() -> f32 {
    get_penalty_defaults().2
}

/// Read penalty env vars with safe fallbacks. Returns (repeat, frequency, presence, last_n).
pub fn get_penalty_defaults() -> (f32, f32, f32, i32) {
    let repeat = std::env::var("REPEAT_PENALTY")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(1.1);
    let freq = std::env::var("FREQUENCY_PENALTY")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0.0);
    let presence = std::env::var("PRESENCE_PENALTY")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0.0);
    let last_n = std::env::var("PENALTY_LAST_N")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(256);
    (repeat, freq, presence, last_n)
}

/// A llama context whose lifetime is not tied to the Rust `LlamaModel`
/// borrow, so that it can be kept between requests (UKH1 U10, plan D22a).
/// When `wipe_on_drop` is set (every request that carries a reuse owner, and
/// every kept context) the cache buffers are cleared with their data before
/// the context is freed. Logits and compute buffers are freed, not zeroed.
struct LiveContext {
    context: LlamaContext<'static>,
    wipe_on_drop: bool,
}

impl std::ops::Deref for LiveContext {
    type Target = LlamaContext<'static>;
    fn deref(&self) -> &Self::Target {
        &self.context
    }
}

impl std::ops::DerefMut for LiveContext {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.context
    }
}

impl Drop for LiveContext {
    fn drop(&mut self) {
        if self.wipe_on_drop {
            self.context.clear_kv_cache();
        }
    }
}

/// The keys of a kept context (token ids, and image keys after NV2),
/// zeroised when dropped. (A request's own working copies of its prompt keys
/// are freed like the prompt text itself, not zeroised.)
struct WipedKeys(Vec<PromptKey>);

impl Drop for WipedKeys {
    fn drop(&mut self) {
        use zeroize::Zeroize;
        for k in self.0.iter_mut() {
            match k {
                PromptKey::Text(t) => t.zeroize(),
                PromptKey::Image(key, i) => {
                    key.zeroize();
                    i.zeroize();
                }
            }
        }
    }
}

/// The one context kept between the turns of one chat session (plan D22a).
/// It has no `Drop` of its own: the context clears its cache buffers, the
/// token list and the snapshot bytes zeroise themselves, on every drop path.
struct KeptContext {
    context: LiveContext,
    /// Exactly the keys the context has decoded, in order (one per KV cell;
    /// for a text-only chat, the token ids).
    keys: WipedKeys,
    /// The position of each key (NV2, plan D6): the identity for a text-only
    /// chat.
    map: PositionMap,
    /// The image groups among the keys (none for a text-only chat).
    groups: Vec<ImageGroup>,
    /// Turn-boundary snapshots (KEY INDEX, recurrent-state bytes), ascending.
    /// A cut at a snapshot goes to that key's POSITION in `map`.
    snapshots: Vec<(usize, SnapshotBytes)>,
    owner: ReuseOwner,
    n_ctx: usize,
    last_used: Instant,
}

impl KeptContext {
    fn snapshot_bytes(&self) -> usize {
        self.snapshots.iter().map(|(_, b)| b.len()).sum()
    }
}

/// Create a context that does not borrow the Rust `LlamaModel`.
///
/// SAFETY: (1) the Rust LlamaContext holds no reference into the Rust LlamaModel (PhantomData only),
/// so moving RealLlamaModel is harmless; (2) the context is freed before the model: a kept context is a
/// field declared before `model`, and a context in use is a local inside the models mutex block, which
/// keeps the map entry (and so the model) alive until the local is dropped.
fn new_static_context(
    model: &LlamaModel,
    backend: &LlamaBackend,
    params: LlamaContextParams,
) -> Result<LlamaContext<'static>> {
    let context = model
        .new_context(backend, params)
        .map_err(|e| anyhow!("Failed to create context: {:?}", e))?;
    // SAFETY: see the function comment. Only the lifetime parameter changes.
    Ok(unsafe { std::mem::transmute::<LlamaContext<'_>, LlamaContext<'static>>(context) })
}

/// Monotonic counter of the drops recorded below (test of the drop order,
/// plan NV2 g06).
static DROP_TICK: AtomicU64 = AtomicU64::new(0);
static VISION_DROPPED_AT: AtomicU64 = AtomicU64::new(0);
static MODEL_DROPPED_AT: AtomicU64 = AtomicU64::new(0);

/// The ticks at which a projector and a model were last dropped (0 = never).
/// For the drop-order test only: a projector freed after its model would
/// read freed memory.
#[doc(hidden)]
pub fn drop_order_ticks() -> (u64, u64) {
    (
        VISION_DROPPED_AT.load(Ordering::SeqCst),
        MODEL_DROPPED_AT.load(Ordering::SeqCst),
    )
}

fn note_drop(at: &AtomicU64) {
    let tick = DROP_TICK.fetch_add(1, Ordering::SeqCst) + 1;
    at.store(tick, Ordering::SeqCst);
}

/// The projector of a loaded model (NV2, plan D1, D2).
struct VisionContext(MtmdContext);

impl Drop for VisionContext {
    fn drop(&mut self) {
        // the MtmdContext is freed right after this, before any later field
        note_drop(&VISION_DROPPED_AT);
    }
}

/// Declared right before `model` in [`RealLlamaModel`]: its drop marks the
/// moment the model is about to be freed.
struct ModelDropMarker;

impl Drop for ModelDropMarker {
    fn drop(&mut self) {
        note_drop(&MODEL_DROPPED_AT);
    }
}

// Wrapper around the real LLama model
struct RealLlamaModel {
    /// U10: the kept session context. FIRST field on purpose: Rust drops
    /// fields in declaration order, and the context must be freed before the
    /// backend and the model.
    kept: Option<KeptContext>,
    /// NV2 (plan D2): the projector. AFTER `kept` and BEFORE `backend` and
    /// `model` on purpose: `MtmdContext` holds a raw pointer into the model
    /// (Rust does not stop it outliving it), so it must be freed after any
    /// kept context and before the model it points into.
    vision: Option<VisionContext>,
    backend: LlamaBackend,
    _model_drop_marker: ModelDropMarker,
    model: LlamaModel,
    context_size: usize,
}

/// Turn a projector's tokenised chunks into plain data.
fn chunk_infos(chunks: &MtmdInputChunks) -> Vec<ChunkInfo> {
    (0..chunks.len())
        .map(|i| match chunks.get(i) {
            None => ChunkInfo::Other,
            Some(c) => match c.chunk_type() {
                MtmdInputChunkType::Text => ChunkInfo::Text(
                    c.text_tokens()
                        .map(|t| t.iter().map(|x| x.0).collect())
                        .unwrap_or_default(),
                ),
                MtmdInputChunkType::Image => ChunkInfo::Image {
                    n_tokens: c.n_tokens(),
                    n_pos: c.n_positions().max(0) as usize,
                },
                _ => ChunkInfo::Other,
            },
        })
        .collect()
}

/// One image as chunks (plan D4): the media marker alone tokenised with this
/// one bitmap (`add_special: false`, so llama.cpp never adds BOS here and
/// never merges two images), shape-checked: text, image, text.
fn tokenize_image(
    vision: &MtmdContext,
    image: &PreparedImage,
) -> Result<(MtmdInputChunks, GroupChunks)> {
    let bitmap = MtmdBitmap::from_image_data(image.nx, image.ny, &image.rgb)
        .map_err(|e| anyhow!("image bitmap could not be made: {e:?}"))?;
    let chunks = vision
        .tokenize(
            MtmdInputText {
                text: media_marker().to_string(),
                add_special: false,
                parse_special: true,
            },
            &[&bitmap],
        )
        .map_err(|e| anyhow!("image could not be tokenised: {e:?}"))?;
    drop(bitmap);
    let group = group_from_chunks(&chunk_infos(&chunks))?;
    Ok((chunks, group))
}

/// A prompt with images as keys, positions and groups, plus each image's
/// chunks in order (plan D4). Text parts are tokenised exactly as a text
/// prompt is (`tokenize_like_0_1_154`), BOS only on a first text part.
fn build_prompt_with_images(
    model: &RealLlamaModel,
    prompt: &str,
    images: &[Arc<PreparedImage>],
) -> Result<(PromptLayout, Vec<MtmdInputChunks>)> {
    let parts = split_at_markers(prompt, media_marker());
    let mut layout_parts = Vec::with_capacity(parts.len());
    let mut image_chunks = Vec::with_capacity(images.len());
    for (i, part) in parts.iter().enumerate() {
        match part {
            PromptPart::Text(text) => {
                let ids = tokenize_like_0_1_154(&model.model, text, part_adds_bos(i, part))
                    .iter()
                    .map(|t| t.0)
                    .collect();
                layout_parts.push(LayoutPart::Text(ids));
            }
            PromptPart::Image(k) => {
                let image = images
                    .get(*k)
                    .ok_or_else(|| anyhow!("image marker {k} has no image"))?;
                let vision = model
                    .vision
                    .as_ref()
                    .ok_or_else(|| anyhow!("image input is not available for this model"))?;
                let (chunks, group) = tokenize_image(&vision.0, image)?;
                image_chunks.push(chunks);
                layout_parts.push(LayoutPart::Image {
                    key: *image.key,
                    chunks: group,
                });
            }
        }
    }
    let layout = PromptLayout::build(&layout_parts)?;
    if layout.groups.len() != image_chunks.len() {
        return Err(anyhow!("image groups and chunks disagree"));
    }
    Ok((layout, image_chunks))
}

/// Test hooks of the engine (plan NV2 g01, g04, g07). Off unless a test turns
/// them on; never read on the text path except one relaxed atomic load.
#[doc(hidden)]
#[derive(Default)]
pub struct EngineTestProbe {
    /// Send a text-only prompt through the image path (g01).
    pub force_split: AtomicBool,
    /// Record the first token's logits and each image evaluation (g04, g07).
    pub capture: AtomicBool,
    pub data: std::sync::Mutex<EngineProbeData>,
}

#[doc(hidden)]
#[derive(Debug, Default, Clone)]
pub struct EngineProbeData {
    /// Logits of the first generated token of the last request.
    pub first_logits: Option<Vec<f32>>,
    /// For each image evaluated: the cells `eval_chunks` decoded and the
    /// positions it advanced.
    pub group_evals: Vec<ImageSize>,
}

#[derive(Debug, Clone)]
pub struct EngineConfig {
    pub models_directory: PathBuf,
    pub max_loaded_models: usize,
    pub max_context_length: usize,
    pub gpu_layers: usize,
    pub thread_count: usize,
    pub batch_size: usize,
    pub use_mmap: bool,
    pub use_mlock: bool,
    pub max_concurrent_inferences: usize,
    pub model_eviction_policy: String,
    pub kv_cache_type_k: Option<String>,
    pub kv_cache_type_v: Option<String>,
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            models_directory: PathBuf::from("./models"),
            max_loaded_models: 3,
            max_context_length: 4096,
            gpu_layers: 35,
            thread_count: 8,
            batch_size: std::env::var("LLAMA_BATCH_SIZE")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(2048), // Increased default from 512 to 2048
            use_mmap: true,
            use_mlock: false,
            max_concurrent_inferences: 4,
            model_eviction_policy: "lru".to_string(),
            kv_cache_type_k: None,
            kv_cache_type_v: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ModelConfig {
    pub model_path: PathBuf,
    pub model_type: String,
    pub context_size: usize,
    pub gpu_layers: usize,
    pub rope_freq_base: f32,
    pub rope_freq_scale: f32,
    pub chat_template: Option<crate::inference::ChatTemplate>,
    /// True iff these weights came from a TEE-encrypted container (decrypted to
    /// tmpfs by `tee::model_source::prepare_encrypted_model`). Drives the
    /// verify-then-load TOCTOU warning below; the non-TEE fail-closed refusal is
    /// enforced upstream at decrypt time, so reaching here implies TEE was enabled.
    pub encrypted: bool,
    /// NV2 (plan D1): the vision projector loaded with this model. `None`
    /// everywhere except the `MODEL_PATH` model of a host that sets
    /// `LLAMA_MMPROJ_PATH`.
    pub mmproj: Option<MmprojConfig>,
}

/// The projector settings for [`ModelConfig::mmproj`] (plan D1, D14).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MmprojConfig {
    pub path: PathBuf,
    pub gpu: bool,
    pub image_min_tokens: u32,
    pub image_max_tokens: u32,
    pub n_threads: i32,
}

impl MmprojConfig {
    /// From the parsed settings; `None` when no projector is configured.
    pub fn from_settings(
        v: &crate::inference::llama_settings::VisionSettings,
        n_threads: i32,
    ) -> Option<Self> {
        v.mmproj_path.as_ref().map(|path| MmprojConfig {
            path: path.clone(),
            gpu: v.gpu,
            image_min_tokens: v.image_min_tokens,
            image_max_tokens: v.image_max_tokens,
            n_threads,
        })
    }
}

#[derive(Serialize, Deserialize)]
pub struct InferenceRequest {
    pub model_id: String,
    pub prompt: String,
    pub max_tokens: usize,
    pub temperature: f32,
    pub top_p: f32,
    pub top_k: usize,
    #[serde(default = "default_repeat_penalty")]
    pub repeat_penalty: f32,
    #[serde(default = "default_frequency_penalty")]
    pub frequency_penalty: f32,
    #[serde(default = "default_presence_penalty")]
    pub presence_penalty: f32,
    /// Min-P sampling threshold (0.0 = disabled, typical: 0.01-0.1)
    pub min_p: f32,
    pub seed: Option<u64>,
    pub stop_sequences: Vec<String>,
    pub stream: bool,
    /// Cancellation flag — set to true to abort generation between tokens
    #[serde(skip)]
    pub cancel_flag: Option<Arc<AtomicBool>>,
    /// Token sender — sends each token as it's generated (for true streaming)
    #[serde(skip)]
    pub token_sender: Option<mpsc::Sender<Result<TokenInfo>>>,
    /// Result sender — sends the complete InferenceResult after generation (for streaming metadata)
    #[serde(skip)]
    pub result_sender: Option<tokio::sync::oneshot::Sender<InferenceResult>>,
    /// NV2 (plan D12): the images of the prompt, one per media marker, in
    /// order. Empty = a text prompt, read exactly as before NV2. Never
    /// serialised; `Debug` prints only the count.
    #[serde(skip)]
    pub images: Vec<Arc<PreparedImage>>,
}

impl std::fmt::Debug for InferenceRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InferenceRequest")
            .field("model_id", &self.model_id)
            .field("prompt", &self.prompt)
            .field("max_tokens", &self.max_tokens)
            .field("temperature", &self.temperature)
            .field("top_p", &self.top_p)
            .field("top_k", &self.top_k)
            .field("repeat_penalty", &self.repeat_penalty)
            .field("frequency_penalty", &self.frequency_penalty)
            .field("presence_penalty", &self.presence_penalty)
            .field("min_p", &self.min_p)
            .field("seed", &self.seed)
            .field("stop_sequences", &self.stop_sequences)
            .field("stream", &self.stream)
            .field("cancel_flag", &self.cancel_flag)
            .field("token_sender", &self.token_sender)
            .field("result_sender", &self.result_sender)
            .field("images", &self.images.len())
            .finish()
    }
}

impl Clone for InferenceRequest {
    fn clone(&self) -> Self {
        Self {
            model_id: self.model_id.clone(),
            prompt: self.prompt.clone(),
            max_tokens: self.max_tokens,
            temperature: self.temperature,
            top_p: self.top_p,
            top_k: self.top_k,
            repeat_penalty: self.repeat_penalty,
            frequency_penalty: self.frequency_penalty,
            presence_penalty: self.presence_penalty,
            min_p: self.min_p,
            seed: self.seed,
            stop_sequences: self.stop_sequences.clone(),
            stream: self.stream,
            cancel_flag: self.cancel_flag.clone(),
            token_sender: self.token_sender.clone(),
            result_sender: None, // oneshot::Sender is not cloneable
            images: self.images.clone(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: String,
    pub content: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InferenceResult {
    pub text: String,
    pub tokens_generated: usize,
    pub generation_time: Duration,
    pub tokens_per_second: f32,
    pub model_id: String,
    pub finish_reason: String,
    pub token_info: Vec<TokenInfo>,
    pub was_cancelled: bool,
    pub context_usage: Option<ContextUsage>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TokenInfo {
    pub token_id: i32,
    pub text: String,
    pub logprob: Option<f32>,
    pub timestamp: Option<f32>,
    /// CC1 (plan D5), tool turns only: the raw bytes and ids of the tokens this
    /// item releases to the parser. `None` on any other turn, and on an item
    /// whose bytes are still held back with part of a character (they ride on
    /// the later item that releases them). An item with EMPTY text and a group
    /// is the remainder at the end of the reply.
    #[serde(skip)]
    pub raw: Option<Vec<(Vec<u8>, i32)>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContextUsage {
    pub prompt_tokens: usize,
    pub completion_tokens: usize,
    pub total_tokens: usize,
    pub context_window_size: usize,
}

#[derive(Debug, Clone)]
pub struct Model {
    pub id: String,
    pub config: ModelConfig,
    pub status: ModelStatus,
    pub loaded_at: std::time::SystemTime,
    pub usage_count: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ModelStatus {
    Loading,
    Ready,
    Error(String),
}

#[derive(Debug, Clone)]
pub struct EngineCapabilities {
    pub max_context_length: usize,
    pub supports_gpu: bool,
    pub max_batch_size: usize,
    pub supported_models: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct EngineMetrics {
    pub total_inferences: usize,
    pub total_tokens_generated: usize,
    pub average_tokens_per_second: f32,
    pub total_inference_time: Duration,
}

pub type TokenStream = ReceiverStream<Result<TokenInfo>>;

#[derive(Clone)]
pub struct LlmEngine {
    config: EngineConfig,
    models: Arc<std::sync::Mutex<HashMap<String, RealLlamaModel>>>,
    model_info: Arc<RwLock<HashMap<String, Model>>>,
    inference_count: Arc<RwLock<usize>>,
    metrics: Arc<RwLock<EngineMetrics>>,
    /// UKH1 U2 settings; `Default` is today's behaviour.
    tuning: crate::inference::llama_settings::LlamaTuning,
    /// U10 counters and slot state. Its own small mutex, never the models
    /// mutex, so reading it never waits behind a generation.
    reuse_stats: Arc<std::sync::Mutex<ReuseStats>>,
    /// Context size of each loaded model, readable without the models mutex.
    context_sizes: Arc<std::sync::RwLock<HashMap<String, usize>>>,
    /// U10: set at an orderly stop. From then on no request keeps its context.
    reuse_stopping: Arc<std::sync::atomic::AtomicBool>,
    /// NV2: the loaded models that have a projector, readable without the
    /// models mutex.
    vision_models: Arc<std::sync::RwLock<std::collections::HashSet<String>>>,
    /// TC1 (plan D4): the loaded models that passed the tool-calling check at
    /// load, with what the check found. Readable without the models mutex.
    tool_models: Arc<
        std::sync::RwLock<HashMap<String, Arc<crate::api::tool_calling::model::ToolCallingModel>>>,
    >,
    /// NV2 test hooks.
    probe: Arc<EngineTestProbe>,
}

impl LlmEngine {
    /// Apply the llama.cpp settings read by `LlamaTuning::from_env` (before
    /// `load_model`). Not calling this keeps today's behaviour.
    pub fn set_tuning(&mut self, tuning: crate::inference::llama_settings::LlamaTuning) {
        self.tuning = tuning;
    }

    pub async fn new(config: EngineConfig) -> Result<Self> {
        // Create models directory if it doesn't exist
        tokio::fs::create_dir_all(&config.models_directory).await?;

        Ok(Self {
            config,
            models: Arc::new(std::sync::Mutex::new(HashMap::new())),
            model_info: Arc::new(RwLock::new(HashMap::new())),
            inference_count: Arc::new(RwLock::new(0)),
            metrics: Arc::new(RwLock::new(EngineMetrics {
                total_inferences: 0,
                total_tokens_generated: 0,
                average_tokens_per_second: 0.0,
                total_inference_time: Duration::default(),
            })),
            tuning: Default::default(),
            reuse_stats: Arc::new(std::sync::Mutex::new(ReuseStats::default())),
            context_sizes: Arc::new(std::sync::RwLock::new(HashMap::new())),
            reuse_stopping: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            vision_models: Arc::new(std::sync::RwLock::new(std::collections::HashSet::new())),
            tool_models: Arc::new(std::sync::RwLock::new(HashMap::new())),
            probe: Arc::new(EngineTestProbe::default()),
        })
    }

    pub fn is_ready(&self) -> bool {
        true
    }

    pub fn capabilities(&self) -> EngineCapabilities {
        EngineCapabilities {
            max_context_length: self.config.max_context_length,
            supports_gpu: false, // Would check for CUDA in production
            max_batch_size: self.config.batch_size,
            supported_models: vec![
                "llama".to_string(),
                "llama2".to_string(),
                "mistral".to_string(),
                "phi".to_string(),
            ],
        }
    }

    pub async fn load_model(&mut self, config: ModelConfig) -> Result<String> {
        let model_id = Uuid::new_v4().to_string();

        // 4.3.2 — encrypted weights are hash-verified (verify-then-load) before this
        // call, but llama.cpp re-opens the file here, leaving a TOCTOU gap a host
        // could exploit by swapping the tmpfs file between verify and load. Phase 5
        // closes it (fd-based load / file sealing / re-verify before mmap). Logged so
        // the window is explicit to operators. (Non-TEE refusal is upstream.)
        if config.encrypted {
            tracing::warn!(
                target: "tee",
                "loading ENCRYPTED model from {} — verify→load TOCTOU window is open (Phase-4 risk; closed in Phase 5)",
                config.model_path.display()
            );
        }

        // Update model info
        let model = Model {
            id: model_id.clone(),
            config: config.clone(),
            status: ModelStatus::Loading,
            loaded_at: std::time::SystemTime::now(),
            usage_count: 0,
        };

        self.model_info
            .write()
            .await
            .insert(model_id.clone(), model.clone());

        // Initialize backend
        let backend =
            LlamaBackend::init().map_err(|e| anyhow!("Failed to initialize backend: {:?}", e))?;

        // Load the GGUF model. U2: the CPU expert override string is declared
        // BEFORE the params so it outlives them (the params hold a raw pointer
        // into it until load_from_file returns and they drop).
        let cpu_override = self.tuning.cpu_moe_override();
        if let Some(ref p) = cpu_override {
            tracing::info!(
                "🧩 LLAMA_CPU_MOE_LAYERS={}: expert tensors matching {} go to RAM (CPU buffer)",
                self.tuning.cpu_moe_layers,
                p.to_string_lossy()
            );
        }
        if self.tuning.disable_mmap {
            tracing::info!("📥 LLAMA_USE_MMAP=false: weights read into memory, not mapped");
        }
        let model_params = self.tuning.model_params(
            LlamaModelParams::default().with_n_gpu_layers(config.gpu_layers as u32),
            cpu_override.as_deref(),
        );

        let model = LlamaModel::load_from_file(&backend, &config.model_path, &model_params)
            .map_err(|e| anyhow!("Failed to load model: {:?}", e))?;
        drop(model_params);
        drop(cpu_override);

        // NV2 (plan D1): the projector, right after its model. A projector
        // that fails to load or cannot read images fails the load.
        let vision = match config.mmproj.as_ref() {
            None => None,
            Some(mm) => {
                let started = Instant::now();
                let params = MtmdContextParams {
                    use_gpu: mm.gpu,
                    print_timings: false,
                    n_threads: mm.n_threads,
                    media_marker: std::ffi::CString::new(media_marker())
                        .map_err(|_| anyhow!("the media marker has a NUL byte"))?,
                    image_min_tokens: mm.image_min_tokens as i32,
                    image_max_tokens: mm.image_max_tokens as i32,
                };
                let path = mm
                    .path
                    .to_str()
                    .ok_or_else(|| anyhow!("the projector path is not UTF-8"))?;
                let ctx = MtmdContext::init_from_file(path, &model, &params)
                    .map_err(|e| anyhow!("Failed to load the vision projector {path}: {e:?}"))?;
                if !ctx.support_vision() {
                    drop(ctx);
                    return Err(anyhow!("the projector {path} does not support image input"));
                }
                tracing::info!(
                    "🖼️  vision projector loaded: gpu={}, image_tokens={}..{}, load_ms={}",
                    mm.gpu,
                    mm.image_min_tokens,
                    mm.image_max_tokens,
                    started.elapsed().as_millis()
                );
                Some(VisionContext(ctx))
            }
        };
        let has_vision = vision.is_some();

        // TC1 (plan D4): with LLAMA_TOOL_CALLING=true, the model's own template
        // and vocabulary must pass the check; a model that fails is served as
        // before, without tool calling. No GPU work; the step number is all
        // that is logged.
        let tool_model = if self.tuning.tool_calling {
            let started = Instant::now();
            // The check runs on a vocabulary-only copy of the same file (its
            // tokeniser and template, no weights), which the result keeps: the
            // request path then needs nothing under the models mutex, which a
            // generation holds from start to end.
            let vocab_params = LlamaModelParams::default().with_vocab_only(true);
            let checked = LlamaModel::load_from_file(&backend, &config.model_path, &vocab_params)
                .map_err(|_| crate::api::tool_calling::model::CheckFailure::VocabularyCopy)
                .and_then(|copy| {
                    // The copy is compared with the served model before it is used.
                    crate::api::tool_calling::model::ToolCallingModel::load_owned(copy, &model)
                });
            match checked {
                Ok(checked) => {
                    tracing::info!(
                        "🧰 tool calling: the model's template passed the load check (5 steps) in {} ms",
                        started.elapsed().as_millis()
                    );
                    Some(Arc::new(checked))
                }
                Err(crate::api::tool_calling::model::CheckFailure::VocabularyCopy) => {
                    tracing::warn!(
                        "🧰 tool calling: NOT offered for this model, the vocabulary-only copy of the model file did not load or is not the served model's (step 0)"
                    );
                    None
                }
                Err(failure) => {
                    tracing::warn!(
                        "🧰 tool calling: NOT offered for this model, the load check failed at step {}",
                        failure.step()
                    );
                    None
                }
            }
        } else {
            None
        };

        let real_model = RealLlamaModel {
            kept: None,
            vision,
            backend,
            _model_drop_marker: ModelDropMarker,
            model,
            context_size: config.context_size,
        };

        // Store the loaded model
        self.models
            .lock()
            .unwrap()
            .insert(model_id.clone(), real_model);
        self.context_sizes
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(model_id.clone(), config.context_size);
        if let Some(tool_model) = tool_model {
            self.tool_models
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .insert(model_id.clone(), tool_model);
        }
        if has_vision {
            self.vision_models
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .insert(model_id.clone());
        }

        // Update status to ready
        if let Some(model) = self.model_info.write().await.get_mut(&model_id) {
            model.status = ModelStatus::Ready;
        }

        println!("Model loaded successfully!");
        Ok(model_id)
    }

    pub async fn is_model_loaded(&self, model_id: &str) -> bool {
        self.model_info.read().await.contains_key(model_id)
    }

    pub async fn list_loaded_models(&self) -> Vec<String> {
        self.model_info.read().await.keys().cloned().collect()
    }

    /// Ordinary inference: no session adapter.
    pub async fn run_inference(&self, request: InferenceRequest) -> Result<InferenceResult> {
        self.run_inference_with_adapter(request, None).await
    }

    /// Inference with an optional SESSION-SCOPED LoRA adapter (training M0,
    /// interface E.2 / TD9). `adapter_path` must come from that session's
    /// own `training::serve::AdapterRegistry` entry and from nowhere else:
    /// the isolation guarantee is that one client's private adapter is never
    /// visible to a concurrent session on the same base model.
    ///
    /// TD9 DEVIATION (recorded; REASON AND COST BOTH CORRECTED in the T5
    /// converge round). TD9 specified an `unsafe impl Send` newtype so the
    /// adapter could live in the engine's shared model map. It is not
    /// needed HERE — but not for the reason first recorded.
    ///
    /// The operative invariant is that **the adapter is never live across an
    /// `.await`**: it is created after `new_context` and dropped at the end
    /// of the same models-mutex block, and that block contains no await at
    /// all (the pre-existing `MutexGuard` is itself `!Send`, which is why
    /// the block ends "Release the mutex here before any await"). A local
    /// that never spans an await never enters the future's state machine, so
    /// `Send` is not required of it. The originally recorded reason —
    /// "generation runs inside `spawn_blocking`" — is NOT why, and is false
    /// for the non-streaming path that reaches this function.
    ///
    /// KNOWN COST, worse than first recorded: `LlamaLoraAdapter` in
    /// llama-cpp-2 0.1.154 (and still 0.1.161) has **no `Drop` impl and the crate never calls
    /// `llama_adapter_lora_free`** (verified: zero of each in its source), so
    /// every `lora_adapter_init` LEAKS its adapter allocation — on a CUDA
    /// build, VRAM. Loading per request therefore leaks once per REQUEST,
    /// where TD9's per-session design would have leaked once per SESSION.
    /// That is the real trade the deviation makes, and it runs the opposite
    /// way from the "a few MB, one-off" first written here. It is accepted
    /// for M0 and T6 MUST measure per-request VRAM growth, not just latency;
    /// if the growth bites, the fix is TD9's per-session hold (which buys
    /// back the `unsafe`) or a vendored `llama_adapter_lora_free` binding.
    pub async fn run_inference_with_adapter(
        &self,
        request: InferenceRequest,
        adapter_path: Option<std::path::PathBuf>,
    ) -> Result<InferenceResult> {
        self.run_inference_for_session(request, adapter_path, None)
            .await
    }

    /// Inference that may reuse the context kept for `owner`'s chat session
    /// (UKH1 U10, plan D22). With `owner: None`, with a LoRA adapter, or with
    /// `LLAMA_SESSION_CONTEXT_REUSE` not true, this is the path before
    /// 8.67.3: a new context per request, nothing kept, and whatever context
    /// was kept is dropped first so two contexts never share the VRAM.
    ///
    /// A request takes the kept context OUT of its slot and puts it back only
    /// after a clean finish, so any error on the way drops it. Billing
    /// counters and the reply are those of the no-reuse path: the prompt
    /// token count is the WHOLE prompt whether or not part of it was reused.
    pub async fn run_inference_for_session(
        &self,
        request: InferenceRequest,
        adapter_path: Option<std::path::PathBuf>,
        owner: Option<ReuseOwner>,
    ) -> Result<InferenceResult> {
        self.run_inference_inner(request, adapter_path, owner, None, None)
            .await
    }

    /// One request that must end by `deadline` (HC1, plan D6: the request
    /// that writes a chat's history summary, the only caller). No owner and
    /// no adapter. Unlike the cancel flag, which is read between generated
    /// tokens only, the deadline is also checked while waiting for the models
    /// mutex and before each batch of the prompt read, so the call is bounded
    /// whatever the engine is busy with. Past the deadline it returns an
    /// error whose text holds [`DEADLINE_ERROR`], and nothing is kept.
    ///
    /// BLOCKING while it waits and runs: call it from a blocking thread.
    pub async fn run_inference_until(
        &self,
        request: InferenceRequest,
        deadline: Instant,
    ) -> Result<InferenceResult> {
        self.run_inference_inner(request, None, None, Some(deadline), None)
            .await
    }

    /// The one inference path. `deadline` is `None` for every request except
    /// [`run_inference_until`]'s, and with `None` this is the code before
    /// 8.68.0 unchanged.
    async fn run_inference_inner(
        &self,
        mut request: InferenceRequest,
        adapter_path: Option<std::path::PathBuf>,
        owner: Option<ReuseOwner>,
        deadline: Option<Instant>,
        tool_turn: Option<ToolTurn>,
    ) -> Result<InferenceResult> {
        let start_time = Instant::now();
        let effective_owner = if self.tuning.session_context_reuse && adapter_path.is_none() {
            owner
        } else {
            None
        };

        // Check if model exists
        if !self.model_info.read().await.contains_key(&request.model_id) {
            return Err(anyhow!("Model not found: {}", request.model_id));
        }

        // NV2 (plan D4, D12): one image per marker, and images only for a
        // model with a projector, both before any engine work.
        // TC1 (plan D13): a tool turn's images are placed by `image_breaks`, never
        // by a marker in the text.
        match tool_turn.as_ref() {
            Some(turn) if turn.image_breaks.len() != request.images.len() => {
                return Err(anyhow!(
                    "the turn has {} image place(s) for {} image(s)",
                    turn.image_breaks.len(),
                    request.images.len()
                ));
            }
            Some(_) => {}
            None => check_marker_count(&request.prompt, media_marker(), request.images.len())?,
        }
        if !request.images.is_empty() && !self.image_input_model(&request.model_id) {
            return Err(anyhow!(
                "image input is not available for model {}",
                request.model_id
            ));
        }

        // Update metrics
        *self.inference_count.write().await += 1;

        // Check if we have a real model loaded and perform generation
        let (
            output,
            tokens_generated,
            generation_time,
            token_info_list,
            stop_reason,
            total_prompt_tokens,
            context_size,
        ) = {
            let mut models = match deadline {
                None => self.models.lock().unwrap(),
                Some(deadline) => self.lock_models_until(deadline)?,
            };
            let has_real_model = models.contains_key(&request.model_id);

            if !has_real_model {
                return Err(anyhow!(
                    "Model {} is not loaded in memory",
                    request.model_id
                ));
            }

            // Create necessary data before borrowing the model
            let (layout, image_chunks, context_size, eos_token, stop_token_ids, turn_marker) = {
                let model = models
                    .get_mut(&request.model_id)
                    .ok_or_else(|| anyhow!("Model not found in storage"))?;

                // Sanitize prompt before tokenization to prevent NulError
                // Remove null bytes and other problematic characters that break C string handling
                let sanitized_prompt = sanitize_prompt_for_tokenizer(&request.prompt);
                if sanitized_prompt.len() != request.prompt.len() {
                    tracing::warn!(
                        "🧹 Sanitized prompt: removed {} problematic bytes (original: {}, sanitized: {})",
                        request.prompt.len() - sanitized_prompt.len(),
                        request.prompt.len(),
                        sanitized_prompt.len()
                    );
                }

                // Tokenize the sanitized prompt. NV2: a prompt with images
                // is split at its markers (plan D4); a prompt without one is
                // tokenised whole, exactly as before.
                let split =
                    !request.images.is_empty() || self.probe.force_split.load(Ordering::Relaxed);
                let (layout, image_chunks) = if let Some(turn) = tool_turn.as_ref() {
                    // TC1 (plan D8): the template's prompt, segment by segment.
                    // With images (plan D13), each is a part of its own between
                    // the segments.
                    if request.images.is_empty() {
                        let ids = tokenize_tool_turn(&model.model, &turn.segments);
                        (PromptLayout::text_only(&ids), Vec::new())
                    } else {
                        build_tool_prompt_with_images(model, turn, &request.images)?
                    }
                } else if split {
                    build_prompt_with_images(model, &sanitized_prompt, &request.images)?
                } else {
                    let tokens_list = tokenize_like_0_1_154(&model.model, &sanitized_prompt, true);
                    let ids: Vec<i32> = tokens_list.iter().map(|t| t.0).collect();
                    (PromptLayout::text_only(&ids), Vec::new())
                };

                let eos = model.model.vocab().eos();

                // Resolve stop tokens from template (or MODEL_STOP_TOKENS env override)
                let template_name =
                    std::env::var("MODEL_CHAT_TEMPLATE").unwrap_or_else(|_| "harmony".to_string());
                let template = crate::inference::ChatTemplate::from_str(&template_name)
                    .unwrap_or(crate::inference::ChatTemplate::Harmony);

                let stop_token_strings = {
                    let env_overrides = crate::inference::chat_template::parse_stop_tokens_env();
                    if env_overrides.is_empty() {
                        template
                            .stop_tokens()
                            .iter()
                            .map(|s| s.to_string())
                            .collect::<Vec<_>>()
                    } else {
                        env_overrides
                    }
                };

                let mut stop_ids: Vec<llama_cpp_2::token::LlamaToken> = Vec::new();
                // TC1 (plan D9): a tool turn stops on the vocabulary's own
                // end-of-generation tokens (checked in the loop), never on the
                // stop set of `MODEL_CHAT_TEMPLATE`.
                let stop_token_strings = if tool_turn.is_some() {
                    Vec::new()
                } else {
                    stop_token_strings
                };
                for token_str in &stop_token_strings {
                    let tokens = tokenize_like_0_1_154(&model.model, token_str, false);
                    if let Some(&tok) = tokens.first() {
                        stop_ids.push(tok);
                    }
                }

                tracing::debug!(
                    "🎯 Stop tokens: eos={}, template={}, strings={:?}, ids={:?}",
                    eos,
                    template_name,
                    stop_token_strings,
                    stop_ids.iter().map(|t| t.0).collect::<Vec<_>>()
                );

                // U10: the turn marker, for ChatML and Qwen4 (Q4, plan D8) and only
                // when it is exactly one token. Other templates take no snapshot.
                let turn_marker = if effective_owner.is_some()
                    && crate::inference::chat_template::takes_turn_snapshots(template)
                {
                    let marker = tokenize_like_0_1_154(&model.model, "<|im_start|>", false);
                    if marker.len() == 1 {
                        Some(marker[0])
                    } else {
                        None
                    }
                } else {
                    None
                };

                (
                    layout,
                    image_chunks,
                    model.context_size,
                    eos,
                    stop_ids,
                    turn_marker,
                )
            };
            // NV2 (plan D5): cells, not positions, fill the context.
            let prompt_cells = layout.cells();
            if !layout.groups.is_empty() {
                tracing::info!(
                    "🖼️  prompt with images: images={}, cells={}, image_cells={}, end_position={}",
                    layout.image_count(),
                    prompt_cells,
                    layout.image_cells(),
                    layout.map.end()
                );
            }

            // Check for context overflow before creating context
            check_prompt_fits(&layout, context_size)?;

            // U10: take the kept context OUT of its slot and decide what it
            // is good for. From here to the store at the end it lives in
            // locals only, so every early return drops (and wipes) it.
            let mut prefill_from = 0usize;
            let mut reuse_plan = "fresh";
            let mut reused: Option<KeptContext> = None;
            let taken = models
                .get_mut(&request.model_id)
                .and_then(|m| m.kept.take());
            if let Some(mut kept) = taken {
                self.note_slot(None);
                let same_owner = match effective_owner.as_ref() {
                    Some(o) => kept.owner.same_session(o) && kept.n_ctx == context_size,
                    None => false,
                };
                if !same_owner {
                    // another session, another context size, or a request
                    // with no owner: displaced
                    self.bump_stats(|s| s.evicted += 1);
                    drop(kept);
                } else if !kept_context_is_consistent(
                    kept.context.kv_cache_seq_pos_max(0),
                    &kept.map,
                ) {
                    // the context does not hold what was recorded: no reuse
                    drop(kept);
                } else {
                    // snapshot points are key indices (NV2: a cut goes to
                    // the key's position in the kept map)
                    let positions: Vec<usize> = kept.snapshots.iter().map(|(p, _)| *p).collect();
                    let plan = plan_reuse_keys(
                        &kept.keys.0,
                        &kept.groups,
                        &positions,
                        &layout.keys,
                        &layout.groups,
                    );
                    // the prompt must place the reused part where the kept
                    // context has it (always so for text)
                    let plan = match plan {
                        ReusePlan::Continue { from }
                        | ReusePlan::Restore { from, .. }
                        | ReusePlan::Truncate { from }
                            if layout.map.pos(from) != kept.map.pos(from) =>
                        {
                            ReusePlan::Fresh
                        }
                        other => other,
                    };
                    match plan {
                        ReusePlan::Fresh => drop(kept),
                        ReusePlan::Continue { from } => {
                            prefill_from = from;
                            reuse_plan = "continued";
                            reused = Some(kept);
                        }
                        ReusePlan::Restore {
                            snapshot_index,
                            from,
                        } => {
                            // SAFETY: the bytes were written by
                            // state_seq_get_data_ext on this same context.
                            let restored = unsafe {
                                kept.context.context.state_seq_set_data_ext(
                                    kept.snapshots[snapshot_index].1.as_slice(),
                                    0,
                                    LlamaStateSeqFlags::PARTIAL_ONLY,
                                )
                            };
                            let cut_at = cut_position(&kept.map, from);
                            let cut = restored
                                && kept.context.kv_cache_seq_rm(0, Some(cut_at), None).is_ok()
                                && kept.context.kv_cache_seq_pos_max(0)
                                    == pos_max_after_cut(&kept.map, from);
                            if cut {
                                // (the token list is rebuilt from the prompt
                                // when the context is stored again)
                                kept.snapshots.retain(|(p, _)| *p <= from);
                                prefill_from = from;
                                reuse_plan = "restored";
                                reused = Some(kept);
                            } else {
                                drop(kept);
                            }
                        }
                        ReusePlan::Truncate { from } => {
                            // A plain attention model can be cut back
                            // directly; a recurrent one refuses.
                            let cut_at = cut_position(&kept.map, from);
                            let cut = kept.context.kv_cache_seq_rm(0, Some(cut_at), None).is_ok()
                                && kept.context.kv_cache_seq_pos_max(0)
                                    == pos_max_after_cut(&kept.map, from);
                            if cut {
                                // (the token list is rebuilt from the prompt
                                // when the context is stored again)
                                kept.snapshots.retain(|(p, _)| *p <= from);
                                prefill_from = from;
                                reuse_plan = "truncated";
                                reused = Some(kept);
                            } else {
                                drop(kept);
                            }
                        }
                    }
                }
            }
            let (reused_context, mut snapshots) = match reused {
                Some(kept) => {
                    let KeptContext {
                        context, snapshots, ..
                    } = kept;
                    (Some(context), snapshots)
                }
                None => {
                    // Never two contexts in VRAM: before a new one is
                    // created, drop the context kept by ANY loaded model.
                    for other in models.values_mut() {
                        if let Some(kept) = other.kept.take() {
                            self.bump_stats(|s| s.evicted += 1);
                            drop(kept);
                        }
                    }
                    self.note_slot(None);
                    (None, Vec::new())
                }
            };

            // Now work with the model again for context creation and generation
            let model = models
                .get_mut(&request.model_id)
                .ok_or_else(|| anyhow!("Model not found in storage"))?;

            // Create context
            let ctx_params = LlamaContextParams::default()
                .with_n_ctx(NonZeroU32::new(context_size as u32))
                .with_n_batch(self.config.batch_size as u32);
            // U2: LLAMA_THREADS / LLAMA_THREADS_BATCH / ROPE_SCALING / YARN_ORIG_CTX
            let mut ctx_params = self.tuning.apply_to_context(ctx_params);

            if let Some(ref type_k_str) = self.config.kv_cache_type_k {
                if let Some(kv_type) = parse_kv_cache_type(type_k_str) {
                    ctx_params = ctx_params.with_type_k(kv_type);
                    tracing::info!("KV cache K type set to: {}", type_k_str);
                }
            }
            if let Some(ref type_v_str) = self.config.kv_cache_type_v {
                if let Some(kv_type) = parse_kv_cache_type(type_v_str) {
                    ctx_params = ctx_params.with_type_v(kv_type);
                    tracing::info!("KV cache V type set to: {}", type_v_str);
                }
            }

            // TD9: the session's own adapter, loaded BEFORE the context
            // (llama-cpp-2 0.1.161's `lora_adapter_init` takes `&mut` model,
            // which a live context borrows; 0.1.154 took `&self`). Declared
            // before the context so it outlives it; applied right after
            // context creation below. ONLY for a request carrying this
            // session's own adapter; the engine keeps no adapter state
            // between requests.
            let mut session_lora = match adapter_path.as_ref() {
                Some(path) => {
                    // The crate's `lora_adapter_init` carries a
                    // `debug_assert!(path.exists())`. A session ending
                    // mid-request evicts the file, so in a DEBUG build that
                    // assert panics while this thread holds the models
                    // mutex — poisoning it and killing inference for the
                    // whole process (T5 round-1 F7). Check explicitly.
                    //
                    // This NARROWS the race, it does not close it (round-2
                    // R2-15): an evict landing between this check and
                    // `lora_adapter_init` still hits the assert. Release
                    // builds compile it out and llama returns null, which
                    // becomes the Err below, so the residual exposure is
                    // debug-only. Closing it properly means holding the
                    // adapter for the session's lifetime — the same change
                    // the leak already argues for, deferred to T6's measurement.
                    if !path.exists() {
                        return Err(anyhow!(
                            "the session LoRA adapter is no longer present (evicted?)"
                        ));
                    }
                    let adapter = model
                        .model
                        .lora_adapter_init(path)
                        .map_err(|e| anyhow!("failed to load the session LoRA adapter: {e:?}"))?;
                    Some((adapter, path.clone()))
                }
                None => None,
            };

            let mut context = match reused_context {
                Some(context) => context,
                None => LiveContext {
                    context: new_static_context(&model.model, &model.backend, ctx_params)?,
                    wipe_on_drop: effective_owner.is_some(),
                },
            };

            // TD9 application point: immediately after context creation,
            // inside the models-mutex scope, at scale 1.0.
            if let Some((adapter, path)) = session_lora.as_mut() {
                context
                    .lora_adapter_set(adapter, 1.0)
                    .map_err(|e| anyhow!("failed to apply the session LoRA adapter: {e:?}"))?;
                tracing::info!("🎯 session LoRA adapter applied at scale 1.0: {path:?}");
            }

            // Create batch with configured batch size
            let mut batch = LlamaBatch::new(self.config.batch_size, 1);

            // Process prompt tokens in chunks of batch_size (v8.15.4+)
            // Previously all tokens were added to a single batch, causing
            // InsufficientSpace errors when prompt exceeded batch_size.
            let total_prompt_tokens = prompt_cells;
            // U10: with an owner the prefill starts after the reused part and
            // stops at each of the last reply starts in its range to take a
            // snapshot (D22k: every one of them, so a full read leaves the
            // same rollback points as a run of ordinary turns). With no
            // owner there is one range, 0 to the end: the loop before 8.67.3.
            let (snapshot_at, prefill_ranges) = if effective_owner.is_some() {
                let boundaries: Vec<usize> = turn_marker
                    .map(|marker| {
                        snapshot_boundaries(&layout.keys, marker.0, &layout.groups, MAX_SNAPSHOTS)
                    })
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|b| !snapshots.iter().any(|(p, _)| p == b))
                    .collect();
                prefill_segments(prefill_from, &boundaries, total_prompt_tokens)
            } else {
                (Vec::new(), vec![0..total_prompt_tokens])
            };
            // NV5: a cancel read between an image prompt's parts
            let mut prompt_cancelled = false;
            'prefill: for range in prefill_ranges {
                if snapshot_at.contains(&range.start) {
                    let partial = LlamaStateSeqFlags::PARTIAL_ONLY;
                    let size = context.state_seq_get_size_ext(0, partial);
                    if size > 0 && size <= MAX_SNAPSHOT_BYTES {
                        let mut bytes = SnapshotBytes::new(vec![0u8; size]);
                        // SAFETY: the buffer is `size` bytes, the size
                        // llama.cpp has just reported for this state.
                        let written = unsafe {
                            context.state_seq_get_data_ext(bytes.as_mut_ptr(), 0, partial)
                        };
                        if written == size {
                            push_snapshot(&mut snapshots, range.start, bytes, MAX_SNAPSHOTS);
                        }
                    }
                }
                // NV2 (plan D4): text in batches of at most n_batch, as
                // before (with no image this is the loop before NV2, chunk
                // for chunk), at the map's positions; each image whole
                // through eval_chunks at its group's start position.
                for step in decode_steps(range, &layout.groups, self.config.batch_size)? {
                    match step {
                        DecodeStep::Text(chunk) => {
                            past_deadline(deadline)?;
                            if !layout.groups.is_empty() && cancelled_between_parts(&request) {
                                prompt_cancelled = true;
                                break 'prefill;
                            }
                            batch.clear();
                            for i in chunk.clone() {
                                let is_last = i == total_prompt_tokens - 1;
                                let token = layout
                                    .text_token(i)
                                    .ok_or_else(|| anyhow!("key {i} is not text"))?;
                                batch
                                    .add(LlamaToken::new(token), layout.map.pos(i), &[0], is_last)
                                    .map_err(|e| {
                                        anyhow!("Failed to add token to batch: {:?}", e)
                                    })?;
                            }
                            context.decode(&mut batch).map_err(|e| {
                                anyhow!(
                                    "Decode failed at chunk {}/{}: {:?}",
                                    chunk.start,
                                    total_prompt_tokens,
                                    e
                                )
                            })?;
                        }
                        DecodeStep::Group(gi) => {
                            past_deadline(deadline)?;
                            if cancelled_between_parts(&request) {
                                prompt_cancelled = true;
                                break 'prefill;
                            }
                            let group = &layout.groups[gi];
                            let chunks = image_chunks
                                .get(group.image)
                                .ok_or_else(|| anyhow!("image {} has no chunks", group.image))?;
                            let vision = model
                                .vision
                                .as_mut()
                                .ok_or_else(|| anyhow!("image input is not available"))?;
                            let n_past = layout.map.pos(group.first);
                            let started = Instant::now();
                            let new_past = chunks
                                .eval_chunks(
                                    &mut vision.0,
                                    &mut context.context,
                                    n_past,
                                    0,
                                    self.config.batch_size as i32,
                                    false,
                                )
                                .map_err(|e| anyhow!("image evaluation failed: {e:?}"))?;
                            let want = layout.map.pos(group.last) + 1;
                            if new_past != want {
                                return Err(anyhow!(
                                    "image evaluation ended at position {new_past}, expected {want}"
                                ));
                            }
                            if self.probe.capture.load(Ordering::Relaxed) {
                                if let Ok(mut d) = self.probe.data.lock() {
                                    d.group_evals.push(ImageSize {
                                        n_tokens: chunks.total_tokens(),
                                        n_pos: (new_past - n_past) as usize,
                                    });
                                }
                            }
                            tracing::info!(
                                "🖼️  image evaluated: cells={}, positions={}, ms={}",
                                group.last + 1 - group.first,
                                new_past - n_past,
                                started.elapsed().as_millis()
                            );
                        }
                    }
                }
            }
            if prompt_cancelled {
                tracing::info!("🛑 Inference cancelled while reading the prompt");
            } else if self.probe.capture.load(Ordering::Relaxed) {
                if let Ok(mut d) = self.probe.data.lock() {
                    d.first_logits = Some(context.get_logits().to_vec());
                }
            }

            // Generate tokens
            let mut output = String::new();
            let mut token_info_list: Vec<TokenInfo> = Vec::new();
            // 8.67.10: the prompt opened the model's think block (the Qwen template does);
            // the client receives that opener at the front of the first generated token's
            // text, as when the model wrote it. 8.67.11: in the SAME frame, never a frame of
            // its own: the server bills one token per streamed frame, and an extra frame
            // billed every reply one token it never generated.
            let mut think_opener = match tool_turn.as_ref() {
                Some(_) => None,
                None => crate::utils::context::think_opener_for_prompt(&request.prompt),
            };
            // TC1 (plan D9): on a tool turn the opener is the template's own.
            let mut tool_opener: Option<String> = tool_turn
                .as_ref()
                .and_then(|turn| turn.think_opener.clone());
            // TC1 (plan D10): the raw bytes and ids of the group being assembled.
            let mut raw_group: Vec<(Vec<u8>, i32)> = Vec::new();
            let carry_raw = tool_turn.as_ref().is_some_and(|turn| turn.carry_raw);
            let stop_on_vocab_end_tokens = tool_turn.is_some();
            // NV2 (plan D5): `n_cur` counts CELLS (the limit and the counts);
            // a generated token's POSITION is `n_cur + gen_pos_offset`, which
            // is `n_cur` itself for a text prompt.
            let mut n_cur = prompt_cells;
            let gen_pos_offset = layout.map.end() - prompt_cells as i32;
            let max_tokens =
                clamp_max_tokens_to_context(request.max_tokens, prompt_cells, context_size);
            if max_tokens < request.max_tokens {
                tracing::warn!(
                    "✂️  max_tokens clamped {} -> {} to fit the context window ({} prompt tokens of {}); generation will end with finish_reason=length rather than failing mid-stream",
                    request.max_tokens,
                    max_tokens,
                    prompt_cells,
                    context_size
                );
            }
            let mut consecutive_invalid_utf8: u32 = 0; // Track consecutive invalid UTF-8 bytes
            const MAX_CONSECUTIVE_INVALID: u32 = 10; // Break if stuck generating invalid bytes
            let mut stop_reason = if prompt_cancelled {
                "cancelled"
            } else {
                "loop_condition" // v8.4.18: Track why we stopped
            };
            let mut utf8_buf: Vec<u8> = Vec::new();
            let mut utf8_token_ids: Vec<i32> = Vec::new();
            // U10: every generated token that was decoded into the context
            // (the EOS or stop token that ends the loop is not).
            let mut decoded_reply: Vec<LlamaToken> = Vec::new();

            let (_, _, _, penalty_last_n) = get_penalty_defaults();
            tracing::info!(
                "🚀 Starting generation: prompt_tokens={}, max_tokens={}, context_size={}, limit={}, penalties(repeat={}, freq={}, pres={}, last_n={})",
                prompt_cells,
                max_tokens,
                context_size,
                prompt_cells + max_tokens,
                request.repeat_penalty,
                request.frequency_penalty,
                request.presence_penalty,
                penalty_last_n
            );

            // Build sampler chain ONCE before loop so penalties sampler persists
            // and accumulates token history across all generated tokens.
            // temp → penalties → top_p → min_p → dist/greedy
            let mut samplers: Vec<LlamaSampler> = Vec::new();
            samplers.push(LlamaSampler::temp(request.temperature));
            if request.repeat_penalty != 1.0
                || request.frequency_penalty != 0.0
                || request.presence_penalty != 0.0
            {
                samplers.push(LlamaSampler::penalties(
                    model.model.n_vocab(),
                    penalty_last_n,
                    request.repeat_penalty,
                    request.frequency_penalty,
                    request.presence_penalty,
                ));
            }
            // U2: LLAMA_TOP_K only (unset = none, today); request.top_k is not used
            if let Some(top_k) = self.tuning.top_k_sampler() {
                samplers.push(top_k);
            }
            samplers.push(LlamaSampler::top_p(request.top_p, 1));
            if request.min_p > 0.0 {
                samplers.push(LlamaSampler::min_p(request.min_p, 1));
            }
            if request.temperature > 0.0 {
                samplers.push(LlamaSampler::dist(sampler_seed(request.seed)));
            } else {
                samplers.push(LlamaSampler::greedy());
            }
            let mut sampler = LlamaSampler::chain_simple(samplers);
            let mut sampler_reset_done = false;

            while n_cur < prompt_cells + max_tokens && !prompt_cancelled {
                past_deadline(deadline)?;
                // Check cancellation flag between tokens
                if let Some(ref flag) = request.cancel_flag {
                    if flag.load(Ordering::Acquire) {
                        stop_reason = "cancelled";
                        tracing::info!(
                            "🛑 Inference cancelled after {} tokens",
                            n_cur - prompt_cells
                        );
                        break;
                    }
                }

                let new_token_id = sampler.sample(&context, -1);

                let tokens_so_far = n_cur - prompt_cells;
                // TC1 (plan D9): on a tool turn every end-of-generation token of the
                // vocabulary ends the reply, as the model's own end of turn.
                let vocab_end_token =
                    stop_on_vocab_end_tokens && model.model.vocab().is_eog(new_token_id);
                let is_special = new_token_id == eos_token
                    || vocab_end_token
                    || stop_token_ids.contains(&new_token_id);

                // Stop on EOS token
                if new_token_id == eos_token || vocab_end_token {
                    stop_reason = "eos_token";
                    tracing::info!(
                        "🛑 EOS token after {} chars, {} tokens",
                        output.len(),
                        token_info_list.len()
                    );
                    break;
                }

                // Stop on template-specific stop tokens
                if stop_token_ids.contains(&new_token_id) {
                    stop_reason = "stop_token";
                    tracing::info!(
                        "🛑 Stop token {} after {} chars, {} tokens",
                        new_token_id,
                        output.len(),
                        token_info_list.len()
                    );
                    break;
                }

                // v8.23.0: Convert token to bytes and accumulate in UTF-8 buffer
                match render_token_like_0_1_154(&model.model, new_token_id) {
                    Ok(bytes) => {
                        utf8_buf.extend_from_slice(&bytes);
                        utf8_token_ids.push(new_token_id.0 as i32);
                        if carry_raw {
                            raw_group.push((bytes.clone(), new_token_id.0 as i32));
                        }
                        let flush = flush_utf8_buffer(&mut utf8_buf, false);
                        if !flush.text.is_empty() {
                            // TC1 (plan D10), CC1 (plan D5): the raw group rides on
                            // this item, as it was before the opener and the thought
                            // tag change the frame's text; and only when no part of a
                            // character is still held back, so that a parse never
                            // sees half a character.
                            let raw = if carry_raw && utf8_buf.is_empty() {
                                Some(std::mem::take(&mut raw_group))
                            } else {
                                None
                            };
                            let text = with_opener(
                                &mut think_opener,
                                normalize_thought_token(&flush.text).to_string(),
                            );
                            let text = match tool_opener.take() {
                                Some(opener) => format!("{opener}{text}"),
                                None => text,
                            };
                            output.push_str(&text);

                            // v8.22.3: Reset sampler after thinking block
                            if !sampler_reset_done
                                && (output.contains("</think>") || output.contains("</thought>"))
                            {
                                sampler.reset();
                                sampler_reset_done = true;
                                tracing::info!(
                                    "🔄 Sampler reset after thinking block (token {})",
                                    n_cur.saturating_sub(prompt_cells)
                                );
                            }

                            let last_id = utf8_token_ids.last().copied().unwrap_or(0);
                            let token_info = TokenInfo {
                                token_id: last_id,
                                text,
                                logprob: None,
                                timestamp: None,
                                raw,
                            };
                            if let Some(ref tx) = request.token_sender {
                                let _ = tx.try_send(Ok(token_info.clone()));
                            }
                            // the result's list keeps the text, not the raw bytes
                            token_info_list.push(TokenInfo {
                                raw: None,
                                ..token_info
                            });
                            utf8_token_ids.clear();
                            consecutive_invalid_utf8 = 0;
                        }
                        if flush.invalid_bytes_discarded > 0 {
                            consecutive_invalid_utf8 += flush.invalid_bytes_discarded;
                            tracing::warn!(
                                discarded = flush.invalid_bytes_discarded,
                                consecutive_invalid = consecutive_invalid_utf8,
                                "Discarded invalid UTF-8 bytes during generation"
                            );
                        }
                    }
                    Err(e) => {
                        consecutive_invalid_utf8 += 1;
                        tracing::error!(
                            token_id = new_token_id.0,
                            error = %e,
                            "token render failed"
                        );
                    }
                }

                // v8.23.0: Break on too many consecutive invalid UTF-8 bytes
                if consecutive_invalid_utf8 >= MAX_CONSECUTIVE_INVALID {
                    stop_reason = "invalid_utf8";
                    tracing::error!(
                        "Breaking: {} consecutive invalid UTF-8 bytes",
                        consecutive_invalid_utf8
                    );
                    break;
                }

                // CRITICAL: Always add token to batch and decode to advance model state
                // This prevents infinite loops on invalid UTF-8 tokens
                batch.clear();
                batch
                    .add(new_token_id, n_cur as i32 + gen_pos_offset, &[0], true)
                    .map_err(|e| anyhow!("Failed to add token: {:?}", e))?;
                context
                    .decode(&mut batch)
                    .map_err(|e| anyhow!("Decode failed: {:?}", e))?;
                decoded_reply.push(new_token_id);

                n_cur += 1;
            } // end generation loop

            // v8.23.0: Force-flush any remaining bytes in the UTF-8 buffer
            if !utf8_buf.is_empty() {
                let flush = flush_utf8_buffer(&mut utf8_buf, true);
                if !flush.text.is_empty() {
                    let text = with_opener(
                        &mut think_opener,
                        normalize_thought_token(&flush.text).to_string(),
                    );
                    let text = match tool_opener.take() {
                        Some(opener) => format!("{opener}{text}"),
                        None => text,
                    };
                    output.push_str(&text);
                    let last_id = utf8_token_ids.last().copied().unwrap_or(0);
                    let token_info = TokenInfo {
                        token_id: last_id,
                        text,
                        logprob: None,
                        timestamp: None,
                        // the last bytes of the reply ride on its last item
                        raw: if carry_raw && !raw_group.is_empty() {
                            Some(std::mem::take(&mut raw_group))
                        } else {
                            None
                        },
                    };
                    if let Some(ref tx) = request.token_sender {
                        let _ = tx.try_send(Ok(token_info.clone()));
                    }
                    token_info_list.push(TokenInfo {
                        raw: None,
                        ..token_info
                    });
                }
                if flush.invalid_bytes_discarded > 0 {
                    tracing::warn!(
                        discarded = flush.invalid_bytes_discarded,
                        "Discarded incomplete UTF-8 bytes at end of generation"
                    );
                }
            }

            // TC1 (plan D10), CC1 (plan D5): raw bytes that no item carried (tokens
            // that gave no text of their own) go out as a last item with EMPTY
            // text. It is no frame and no token of the bill: the producer hands
            // its group to the parser when every frame before it was written.
            if carry_raw && !raw_group.is_empty() {
                if let Some(ref tx) = request.token_sender {
                    let _ = tx.try_send(Ok(TokenInfo {
                        token_id: 0,
                        text: String::new(),
                        logprob: None,
                        timestamp: None,
                        raw: Some(std::mem::take(&mut raw_group)),
                    }));
                }
            }

            let tokens_generated = n_cur - prompt_cells;
            let generation_time = start_time.elapsed();

            tracing::info!(
                "🏁 Generation ended: tokens_generated={}, output_chars={}, n_cur={}, limit={}, stop_reason={}",
                tokens_generated,
                output.len(),
                n_cur,
                prompt_cells + max_tokens,
                stop_reason
            );

            // U10: after a clean finish, and only while the owner's
            // connection is alive, put the context back with exactly the
            // tokens it has decoded. Otherwise it drops (wiped) with this
            // block. A cancelled reply leaves the context consistent with the
            // recorded tokens, so it is kept too.
            // NV5: a prompt cancelled part-read is never kept (dropped here)
            if let Some(owner) = effective_owner.filter(|_| !prompt_cancelled) {
                let snapshot_count = snapshots.len();
                let snapshot_bytes: usize = snapshots.iter().map(|(_, b)| b.len()).sum();
                let keep = owner.alive.load(Ordering::Acquire)
                    && !self.reuse_stopping.load(Ordering::Acquire);
                self.bump_stats(|s| {
                    match reuse_plan {
                        "continued" => s.continued += 1,
                        "restored" => s.restored += 1,
                        "truncated" => s.truncated += 1,
                        _ => s.fresh += 1,
                    }
                    s.last_reused_tokens = prefill_from;
                    s.last_decoded_prompt_tokens = total_prompt_tokens - prefill_from;
                });
                tracing::info!(
                    "♻️  session context: plan={}, reused_tokens={}, decoded_prompt_tokens={}, snapshots={}, snapshot_bytes={}, kept={}",
                    reuse_plan,
                    prefill_from,
                    total_prompt_tokens - prefill_from,
                    snapshot_count,
                    snapshot_bytes,
                    keep
                );
                if keep {
                    let PromptLayout {
                        mut keys,
                        mut map,
                        groups,
                    } = layout;
                    keys.extend(decoded_reply.iter().map(|t| PromptKey::Text(t.0)));
                    map.push_running(decoded_reply.len());
                    let kept = KeptContext {
                        context,
                        keys: WipedKeys(keys),
                        map,
                        groups,
                        snapshots,
                        owner,
                        n_ctx: context_size,
                        last_used: Instant::now(),
                    };
                    self.note_slot(Some(&kept));
                    model.kept = Some(kept);
                }
            }

            (
                output,
                tokens_generated,
                generation_time,
                token_info_list,
                stop_reason,
                total_prompt_tokens,
                context_size,
            )
        }; // Release the mutex here before any await

        let tokens_per_second = tokens_generated as f32 / generation_time.as_secs_f32();

        // Update metrics
        {
            let mut metrics = self.metrics.write().await;
            metrics.total_inferences += 1;
            metrics.total_tokens_generated += tokens_generated;
            metrics.total_inference_time += generation_time;
            metrics.average_tokens_per_second =
                metrics.total_tokens_generated as f32 / metrics.total_inference_time.as_secs_f32();
        }

        let result = InferenceResult {
            text: output,
            tokens_generated,
            generation_time,
            tokens_per_second,
            model_id: request.model_id,
            finish_reason: match stop_reason {
                "cancelled" => "cancelled".to_string(),
                "loop_condition" => "length".to_string(),
                // TC1 (review, 5 December): on a tool turn only the model's own
                // end token is a stop. A reply the engine broke off is a cut one,
                // read with the partial parse and never with the complete one.
                "invalid_utf8" if tool_turn.is_some() => "length".to_string(),
                _ => "stop".to_string(),
            },
            token_info: token_info_list,
            was_cancelled: stop_reason == "cancelled",
            // NV5: `prompt_tokens` counts context CELLS, image cells
            // included. It is a usage report only: nothing is billed from
            // it, and nothing may be (prompt input, images too, is never
            // billed; only generated tokens are).
            context_usage: Some(ContextUsage {
                prompt_tokens: total_prompt_tokens,
                completion_tokens: tokens_generated,
                total_tokens: total_prompt_tokens + tokens_generated,
                context_window_size: context_size,
            }),
        };

        if let Some(sender) = request.result_sender.take() {
            let _ = sender.send(result.clone());
        }

        Ok(result)
    }

    /// Ordinary streaming inference: no session adapter.
    pub async fn run_inference_stream(
        &self,
        request: InferenceRequest,
    ) -> Result<(TokenStream, tokio::sync::oneshot::Receiver<InferenceResult>)> {
        self.run_inference_stream_with_adapter(request, None).await
    }

    /// Streaming inference WITH an optional session adapter. The WebSocket
    /// session type E.2 attaches `lora` to routes through here, so the
    /// selector must exist on this path too — the first cut put it only on
    /// the non-streaming HTTP entry, where E.2's sessions never go (T5
    /// converge round 1, F4).
    pub async fn run_inference_stream_with_adapter(
        &self,
        request: InferenceRequest,
        adapter_path: Option<std::path::PathBuf>,
    ) -> Result<(TokenStream, tokio::sync::oneshot::Receiver<InferenceResult>)> {
        self.run_inference_stream_for_session(request, adapter_path, None)
            .await
    }

    /// Streaming inference that may reuse the context kept for `owner`'s
    /// chat session; see [`run_inference_for_session`](Self::run_inference_for_session).
    pub async fn run_inference_stream_for_session(
        &self,
        request: InferenceRequest,
        adapter_path: Option<std::path::PathBuf>,
        owner: Option<ReuseOwner>,
    ) -> Result<(TokenStream, tokio::sync::oneshot::Receiver<InferenceResult>)> {
        self.run_stream_inner(request, adapter_path, owner, None)
            .await
    }

    /// TC1: stream a tool-calling turn. `request.prompt` is the joined text of
    /// the turn's segments (what the proof's input hash covers); the engine
    /// tokenises the segments, stops on the vocabulary's end tokens and hands the
    /// raw token groups on the stream's items (`TokenInfo::raw`).
    pub async fn run_tool_turn_stream(
        &self,
        request: InferenceRequest,
        tool_turn: ToolTurn,
        owner: Option<ReuseOwner>,
    ) -> Result<(TokenStream, tokio::sync::oneshot::Receiver<InferenceResult>)> {
        self.run_stream_inner(request, None, owner, Some(tool_turn))
            .await
    }

    async fn run_stream_inner(
        &self,
        request: InferenceRequest,
        adapter_path: Option<std::path::PathBuf>,
        owner: Option<ReuseOwner>,
        tool_turn: Option<ToolTurn>,
    ) -> Result<(TokenStream, tokio::sync::oneshot::Receiver<InferenceResult>)> {
        // Check if model exists
        if !self.model_info.read().await.contains_key(&request.model_id) {
            return Err(anyhow!("Model not found: {}", request.model_id));
        }

        let (tx, rx) = mpsc::channel(4096);
        let (result_tx, result_rx) = tokio::sync::oneshot::channel();

        // Check if we have a real model loaded
        let has_real_model = self.models.lock().unwrap().contains_key(&request.model_id);

        if has_real_model {
            // True token-by-token streaming via spawn_blocking (v8.19.1)
            // Each token is sent over the channel as it's generated in the loop.
            let mut inference_request = request;
            inference_request.stream = false;
            inference_request.token_sender = Some(tx);
            inference_request.result_sender = Some(result_tx);
            // Clone engine — all fields are Arc, cheap clone
            let engine = self.clone();
            // Run generation on blocking thread pool (solves !Send constraint)
            tokio::task::spawn_blocking(move || {
                let handle = tokio::runtime::Handle::current();
                handle.block_on(async move {
                    // Round-5 F-R5-6: this discard is why an adapter that
                    // fails to LOAD produces no terminal frame at all — the
                    // token channel just closes and the client waits out its
                    // own timeout. Reachable on serve-back because the bytes
                    // are only checked against the CLIENT'S OWN manifest hash,
                    // so a well-formed manifest over invalid GGUF gets that
                    // far. Self-inflicted and confined to that session, so it
                    // is recorded rather than fixed here; the fix is to carry
                    // this result to a terminal frame. Log it loudly meanwhile,
                    // so an operator can tell a hang from a silent success.
                    if let Err(error) = engine
                        .run_inference_inner(inference_request, adapter_path, owner, None, tool_turn)
                        .await
                    {
                        tracing::error!(
                            "streaming generation ended with an error and no terminal chunk: {error}"
                        );
                    }
                    // tx drops here → rx returns None → stream ends
                })
            });
        } else {
            // Model not loaded in memory
            return Err(anyhow!(
                "Model {} is not loaded in memory for streaming",
                request.model_id
            ));
        }

        Ok((ReceiverStream::new(rx), result_rx))
    }

    pub async fn unload_model(&mut self, model_id: &str) -> Result<()> {
        {
            let mut models = self.models.lock().unwrap();
            if let Some(mut model) = models.remove(model_id) {
                // U10: the kept context goes first, explicitly (the field
                // order would free it before the model anyway).
                if let Some(kept) = model.kept.take() {
                    drop(kept);
                    self.bump_stats(|s| s.released += 1);
                    self.note_slot(None);
                }
                // NV2 (plan D2): then the projector, before the model it
                // points into.
                drop(model.vision.take());
                drop(model);
            }
        }
        self.vision_models
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(model_id);
        self.tool_models
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(model_id);
        self.context_sizes
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(model_id);
        self.model_info.write().await.remove(model_id);
        Ok(())
    }

    // === TC1: tool calling by the model's own template (plan D4, D8, D10) ===

    /// What the load check found for `model_id`, when that model passed it.
    /// Never takes the models mutex.
    pub fn tool_calling_model(
        &self,
        model_id: &str,
    ) -> Option<Arc<crate::api::tool_calling::model::ToolCallingModel>> {
        self.tool_models
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(model_id)
            .cloned()
    }

    /// Whether any loaded model offers tool calling.
    pub fn tool_calling_any(&self) -> bool {
        !self
            .tool_models
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .is_empty()
    }

    // === NV2: native image input (plan D1, D5) ===

    /// Whether `model_id` is loaded with a projector. Never takes the models
    /// mutex.
    pub fn image_input_model(&self, model_id: &str) -> bool {
        self.vision_models
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .contains(model_id)
    }

    /// Whether any loaded model has a projector.
    pub fn image_input_any(&self) -> bool {
        !self
            .vision_models
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .is_empty()
    }

    /// The size of each image as the model will read it (plan D5): the
    /// marker alone tokenised with the image (CPU preprocessing, no GPU),
    /// under the models mutex. BLOCKING: waits for the mutex behind a running
    /// generation for as long as it takes, as the text path's token count
    /// does; call it from `spawn_blocking`.
    pub fn measure_images(
        &self,
        model_id: &str,
        images: &[Arc<PreparedImage>],
    ) -> Result<Vec<ImageSize>> {
        let models = self.models.lock().unwrap_or_else(|e| e.into_inner());
        Self::measure_images_locked(&models, model_id, images, None)
    }

    /// [`measure_images`](Self::measure_images) that gives up at `deadline`.
    pub fn measure_images_until(
        &self,
        model_id: &str,
        images: &[Arc<PreparedImage>],
        deadline: Instant,
    ) -> Result<Vec<ImageSize>> {
        let models = self.lock_models_until(deadline)?;
        Self::measure_images_locked(&models, model_id, images, Some(deadline))
    }

    fn measure_images_locked(
        models: &HashMap<String, RealLlamaModel>,
        model_id: &str,
        images: &[Arc<PreparedImage>],
        deadline: Option<Instant>,
    ) -> Result<Vec<ImageSize>> {
        let model = models
            .get(model_id)
            .ok_or_else(|| anyhow!("Model {model_id} is not loaded in memory"))?;
        let vision = model
            .vision
            .as_ref()
            .ok_or_else(|| anyhow!("image input is not available for model {model_id}"))?;
        let mut sizes = Vec::with_capacity(images.len());
        for image in images {
            past_deadline(deadline)?;
            let (chunks, group) = tokenize_image(&vision.0, image)?;
            let size = ImageSize {
                n_tokens: chunks.total_tokens(),
                n_pos: chunks.total_positions().max(0) as usize,
            };
            if size != group.size() {
                return Err(anyhow!("image chunk totals disagree with the chunks"));
            }
            sizes.push(size);
        }
        Ok(sizes)
    }

    /// Test hook: hold the models mutex for `hold` (as a long generation
    /// does). BLOCKING: call it from a thread of its own.
    #[doc(hidden)]
    pub fn hold_models_for_test(&self, hold: Duration) {
        let _models = self.models.lock().unwrap_or_else(|e| e.into_inner());
        std::thread::sleep(hold);
    }

    /// Test hooks (plan NV2 g01, g04, g07).
    #[doc(hidden)]
    pub fn test_probe(&self) -> &EngineTestProbe {
        &self.probe
    }

    /// The keys a prompt is read as, through the image path (`split`) or
    /// the text path. For the tests that compare the two (g01).
    #[doc(hidden)]
    pub fn prompt_keys_for_test(
        &self,
        model_id: &str,
        prompt: &str,
        images: &[Arc<PreparedImage>],
        split: bool,
    ) -> Result<Vec<PromptKey>> {
        let models = self.models.lock().unwrap_or_else(|e| e.into_inner());
        let model = models
            .get(model_id)
            .ok_or_else(|| anyhow!("Model {} is not loaded in memory", model_id))?;
        let sanitized = sanitize_prompt_for_tokenizer(prompt);
        if split {
            Ok(build_prompt_with_images(model, &sanitized, images)?.0.keys)
        } else {
            Ok(tokenize_like_0_1_154(&model.model, &sanitized, true)
                .iter()
                .map(|t| PromptKey::Text(t.0))
                .collect())
        }
    }

    // === UKH1 U10: session context reuse (plan D22) ===

    fn bump_stats(&self, change: impl FnOnce(&mut ReuseStats)) {
        let mut stats = self.reuse_stats.lock().unwrap_or_else(|e| e.into_inner());
        change(&mut stats);
    }

    /// Record what the slot holds now (`None` = empty).
    fn note_slot(&self, kept: Option<&KeptContext>) {
        self.bump_stats(|s| {
            s.kept = kept.is_some();
            s.kept_tokens = kept.map_or(0, |k| k.keys.0.len());
            s.snapshots = kept.map_or(0, |k| k.snapshots.len());
            s.snapshot_bytes = kept.map_or(0, |k| k.snapshot_bytes());
        });
    }

    /// Orderly stop: from now on no request keeps its context. Call it
    /// before the final `release_session_contexts(ReleaseWhich::All)`.
    pub fn stop_session_reuse(&self) {
        self.reuse_stopping.store(true, Ordering::Release);
    }

    /// `LLAMA_SESSION_CONTEXT_REUSE=true`.
    pub fn session_reuse_enabled(&self) -> bool {
        self.tuning.session_context_reuse
    }

    /// `LLAMA_SESSION_CONTEXT_IDLE_SECS` (default 600 s).
    pub fn session_reuse_idle(&self) -> Duration {
        Duration::from_secs(self.tuning.session_context_idle_secs)
    }

    /// Counters and the state of the slot. Never takes the models mutex.
    pub fn session_reuse_stats(&self) -> ReuseStats {
        self.reuse_stats
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Drop every kept context `drop_it` says yes to (owner, time since last
    /// use), over every loaded model. On drop the cache buffers are cleared
    /// and the snapshot bytes and token list zeroised.
    fn release_kept_in(
        &self,
        models: &mut HashMap<String, RealLlamaModel>,
        drop_it: impl Fn(&ReuseOwner, Duration) -> bool,
    ) -> usize {
        let mut released = 0usize;
        for model in models.values_mut() {
            let matches = model
                .kept
                .as_ref()
                .is_some_and(|k| drop_it(&k.owner, k.last_used.elapsed()));
            if matches {
                if let Some(kept) = model.kept.take() {
                    drop(kept);
                    released += 1;
                }
            }
        }
        if released > 0 {
            self.bump_stats(|s| s.released += released as u64);
            let remaining = models.values().find_map(|m| m.kept.as_ref());
            self.note_slot(remaining);
            tracing::info!("♻️  session context released: count={released}");
        }
        released
    }

    /// Drop the kept context of a connection, of a job, or all of them.
    /// BLOCKING: waits for the models mutex, so behind a running generation,
    /// and then drops what that generation kept. Call it from
    /// `spawn_blocking`.
    pub fn release_session_contexts(&self, which: ReleaseWhich) -> usize {
        let mut models = self.models.lock().unwrap_or_else(|e| e.into_inner());
        self.release_kept_in(&mut models, |owner, _| which.covers(owner))
    }

    /// Drop every kept context `pred` says yes to (owner, time since last
    /// use). Never waits: when a generation holds the models mutex nothing is
    /// released and 0 is returned (a context in use is not in its slot).
    pub fn try_release_session_contexts_if(
        &self,
        pred: impl Fn(&ReuseOwner, Duration) -> bool,
    ) -> usize {
        let mut models = match self.models.try_lock() {
            Ok(guard) => guard,
            Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => return 0,
        };
        self.release_kept_in(&mut models, pred)
    }

    /// Drop kept contexts unused for `max_idle` or longer. Never waits: a
    /// running generation is not idle.
    pub fn try_release_idle_session_contexts(&self, max_idle: Duration) -> usize {
        self.try_release_session_contexts_if(|_, idle| idle >= max_idle)
    }

    /// The models mutex, or an error at `deadline` (HC1, plan D6). The mutex
    /// is not fair: behind a queue of ordinary requests this can lose every
    /// time until the deadline, which then counts as a failure to write the
    /// summary. A poisoned mutex is an error here, never a panic.
    fn lock_models_until(
        &self,
        deadline: Instant,
    ) -> Result<std::sync::MutexGuard<'_, HashMap<String, RealLlamaModel>>> {
        loop {
            past_deadline(Some(deadline))?;
            match self.models.try_lock() {
                Ok(guard) => return Ok(guard),
                Err(std::sync::TryLockError::Poisoned(_)) => {
                    return Err(anyhow!("the models mutex is poisoned"));
                }
                Err(std::sync::TryLockError::WouldBlock) => {
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
        }
    }

    /// [`count_tokens_many`](Self::count_tokens_many) that gives up at
    /// `deadline` instead of waiting behind a running generation for as long
    /// as it takes (HC1, plan D6). BLOCKING until then.
    pub fn count_tokens_many_until(
        &self,
        model_id: &str,
        texts: &[&str],
        deadline: Instant,
    ) -> Result<Vec<usize>> {
        let models = self.lock_models_until(deadline)?;
        let model = models
            .get(model_id)
            .ok_or_else(|| anyhow!("Model {} is not loaded in memory", model_id))?;
        Ok(texts
            .iter()
            .map(|text| {
                let sanitized = sanitize_prompt_for_tokenizer(text);
                tokenize_like_0_1_154(&model.model, &sanitized, false).len()
            })
            .collect())
    }

    /// The token ids of `text` with the loaded model's tokenizer, tokenised as
    /// the engine tokenises a prompt (special tokens parsed) but WITHOUT the BOS
    /// token. For probes and tests that compare with a model's published
    /// reference ids (Q4, plan Q4.4). BLOCKING: waits for the models mutex.
    #[doc(hidden)]
    pub fn token_ids(&self, model_id: &str, text: &str) -> Result<Vec<i32>> {
        let models = self.models.lock().unwrap_or_else(|e| e.into_inner());
        let model = models
            .get(model_id)
            .ok_or_else(|| anyhow!("Model {} is not loaded in memory", model_id))?;
        let sanitized = sanitize_prompt_for_tokenizer(text);
        Ok(tokenize_like_0_1_154(&model.model, &sanitized, false)
            .into_iter()
            .map(|t| t.0)
            .collect())
    }

    /// Exact token counts of `texts` with the loaded model's tokenizer,
    /// tokenised as the engine tokenises a prompt but WITHOUT the BOS token.
    /// BLOCKING: waits for the models mutex.
    pub fn count_tokens_many(&self, model_id: &str, texts: &[&str]) -> Result<Vec<usize>> {
        let models = self.models.lock().unwrap_or_else(|e| e.into_inner());
        let model = models
            .get(model_id)
            .ok_or_else(|| anyhow!("Model {} is not loaded in memory", model_id))?;
        Ok(texts
            .iter()
            .map(|text| {
                let sanitized = sanitize_prompt_for_tokenizer(text);
                tokenize_like_0_1_154(&model.model, &sanitized, false).len()
            })
            .collect())
    }

    /// The context size a loaded model was loaded with. Does not take the
    /// models mutex.
    pub fn model_context_size(&self, model_id: &str) -> Option<usize> {
        self.context_sizes
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(model_id)
            .copied()
    }

    pub async fn cancel_inference(&self, _inference_id: &str) -> Result<()> {
        // In real implementation, would cancel ongoing inference
        Ok(())
    }

    pub async fn get_metrics(&self) -> EngineMetrics {
        self.metrics.read().await.clone()
    }

    pub async fn run_inference_async(&self, request: InferenceRequest) -> InferenceHandle {
        // Since we can't move the engine to another thread, we need to run inference
        // on the current task and wrap the result in a future
        let result = self.run_inference(request).await;

        // Create a completed future with the result
        let task = tokio::spawn(async move { result });

        InferenceHandle { task }
    }

    pub async fn get_model_capabilities(&self, model_id: &str) -> Option<ModelCapabilities> {
        let models = self.model_info.read().await;
        if let Some(model) = models.get(model_id) {
            let model_name = &model.config.model_type;

            Some(ModelCapabilities {
                supports_completion: true,
                supports_chat: model_name.contains("chat") || model_name.contains("llama"),
                supports_code: model_name.contains("code"),
                supports_fim: model_name.contains("code"), // Code models support fill-in-middle
                supports_embedding: false,
                max_sequence_length: 2048,
            })
        } else {
            None
        }
    }

    pub async fn create_prompt_template(
        &self,
        model_id: &str,
        template_type: &str,
    ) -> Option<String> {
        let models = self.model_info.read().await;
        if models.contains_key(model_id) {
            match template_type {
                "chat" => Some("[INST] {prompt} [/INST]".to_string()),
                "completion" => Some("{prompt}".to_string()),
                _ => None,
            }
        } else {
            None
        }
    }

    pub fn create_chat_request(
        &self,
        model_id: String,
        messages: Vec<ChatMessage>,
    ) -> InferenceRequest {
        let prompt = messages
            .iter()
            .map(|m| format!("{}: {}", m.role, m.content))
            .collect::<Vec<_>>()
            .join("\n");

        InferenceRequest {
            model_id,
            prompt,
            max_tokens: 1000,
            temperature: 0.7,
            top_p: 0.9,
            top_k: 40,
            repeat_penalty: 1.0,
            frequency_penalty: 0.0,
            presence_penalty: 0.0,
            min_p: 0.0,
            seed: None,
            stop_sequences: vec![],
            stream: false,
            cancel_flag: None,
            token_sender: None,
            result_sender: None,
            images: Vec::new(),
        }
    }

    pub async fn count_tokens(&self, model_id: &str, text: &str) -> Result<usize> {
        // Check if we have a real model loaded
        if self.models.lock().unwrap().contains_key(model_id) {
            // Note: llama_cpp_rs might not expose direct tokenization
            // For now, we'll use an approximation
            // Typically, one token is roughly 4 characters
            Ok(text.len() / 4)
        } else {
            // Mock token counting for tests - roughly 4 chars per token
            Ok(text.len() / 4)
        }
    }

    pub async fn reset_metrics(&mut self) {
        *self.metrics.write().await = EngineMetrics {
            total_inferences: 0,
            total_tokens_generated: 0,
            average_tokens_per_second: 0.0,
            total_inference_time: Duration::default(),
        };
    }
}

// Async inference handle for cancellation
pub struct InferenceHandle {
    task: tokio::task::JoinHandle<Result<InferenceResult>>,
}

impl InferenceHandle {
    pub async fn cancel(&self) {
        self.task.abort();
    }
}

impl std::future::Future for InferenceHandle {
    type Output = Result<InferenceResult>;

    fn poll(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Self::Output> {
        match self.task.poll_unpin(cx) {
            std::task::Poll::Ready(Ok(result)) => std::task::Poll::Ready(result),
            std::task::Poll::Ready(Err(_)) => {
                std::task::Poll::Ready(Err(anyhow!("Task cancelled")))
            }
            std::task::Poll::Pending => std::task::Poll::Pending,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ModelCapabilities {
    pub supports_completion: bool,
    pub supports_chat: bool,
    pub supports_code: bool,
    pub supports_fim: bool,
    pub supports_embedding: bool,
    pub max_sequence_length: usize,
}

// Model capability enum for tests
#[derive(Debug, Clone, PartialEq)]
pub enum ModelCapability {
    TextGeneration,
    CodeGeneration,
    Instruction,
    Chat,
    Embedding,
}

#[cfg(test)]
mod tests {
    use super::*;

    // === v8.46.1 Context-window clamp ===
    //
    // The generation loop runs to `prompt_tokens + max_tokens`. Before this, a
    // request whose prompt plus budget crossed `context_size` was accepted and
    // then failed the decode part-way through, which on a paid session means
    // erroring after escrow is open. It clamps rather than rejects, because a
    // client that always sends a large max_tokens is not misbehaving.

    #[test]
    fn test_clamp_max_tokens_leaves_a_fitting_request_alone() {
        // 104 prompt + 16000 budget against a 32768 window: fits, untouched.
        assert_eq!(clamp_max_tokens_to_context(16000, 104, 32768), 16000);
    }

    #[test]
    fn test_clamp_max_tokens_trims_to_remaining_room() {
        // The real case: a long multi-turn conversation with the UI's default
        // budget. 20000 + 16000 = 36000 > 32768, so the budget becomes 12768.
        assert_eq!(clamp_max_tokens_to_context(16000, 20000, 32768), 12768);
    }

    #[test]
    fn test_clamp_max_tokens_exact_fit_is_not_trimmed() {
        // prompt + requested == context_size is the last legal request; the loop
        // stops exactly at the wall without crossing it.
        assert_eq!(clamp_max_tokens_to_context(768, 32000, 32768), 768);
    }

    #[test]
    fn test_clamp_max_tokens_one_over_is_trimmed_by_one() {
        assert_eq!(clamp_max_tokens_to_context(769, 32000, 32768), 768);
    }

    #[test]
    fn test_clamp_max_tokens_saturates_when_prompt_fills_context() {
        // Callers reject `prompt >= context_size` earlier; this proves the
        // arithmetic cannot underflow if that check is ever moved or missed.
        assert_eq!(clamp_max_tokens_to_context(500, 32768, 32768), 0);
        assert_eq!(clamp_max_tokens_to_context(500, 40000, 32768), 0);
    }

    // === KV Cache Type Parsing Tests (Sub-phase 1.1) ===

    #[test]
    fn test_parse_kv_cache_type_q8_0() {
        assert_eq!(parse_kv_cache_type("q8_0"), Some(KvCacheType::Q8_0));
    }

    #[test]
    fn test_parse_kv_cache_type_q4_0() {
        assert_eq!(parse_kv_cache_type("q4_0"), Some(KvCacheType::Q4_0));
    }

    #[test]
    fn test_parse_kv_cache_type_f16() {
        assert_eq!(parse_kv_cache_type("f16"), Some(KvCacheType::F16));
    }

    #[test]
    fn test_parse_kv_cache_type_invalid() {
        assert_eq!(parse_kv_cache_type("invalid"), None);
    }

    #[test]
    fn test_parse_kv_cache_type_case_insensitive() {
        assert_eq!(parse_kv_cache_type("Q8_0"), Some(KvCacheType::Q8_0));
        assert_eq!(parse_kv_cache_type("F16"), Some(KvCacheType::F16));
        assert_eq!(parse_kv_cache_type("BF16"), Some(KvCacheType::BF16));
    }

    // === EngineConfig KV Cache Default Test (Sub-phase 1.2) ===

    #[test]
    fn test_engine_config_default_kv_cache() {
        let config = EngineConfig::default();
        assert_eq!(config.kv_cache_type_k, None);
        assert_eq!(config.kv_cache_type_v, None);
    }

    #[test]
    fn test_sanitize_removes_null_bytes() {
        let input = "Hello\0World";
        let result = sanitize_prompt_for_tokenizer(input);
        assert_eq!(result, "HelloWorld");
        assert!(!result.contains('\0'));
    }

    #[test]
    fn test_sanitize_removes_control_characters() {
        // \x01 through \x1F are control characters (except \t, \n, \r)
        let input = "Hello\x01\x02\x03World";
        let result = sanitize_prompt_for_tokenizer(input);
        assert_eq!(result, "HelloWorld");
    }

    #[test]
    fn test_sanitize_preserves_whitespace() {
        let input = "Hello\tWorld\nNew\rLine";
        let result = sanitize_prompt_for_tokenizer(input);
        assert_eq!(result, "Hello\tWorld\nNew\rLine");
    }

    #[test]
    fn test_sanitize_preserves_normal_text() {
        let input = "What is the plot of the movie `Iron Man`?";
        let result = sanitize_prompt_for_tokenizer(input);
        assert_eq!(result, input);
    }

    #[test]
    fn test_sanitize_handles_unicode() {
        let input = "Hello 世界 🌍";
        let result = sanitize_prompt_for_tokenizer(input);
        assert_eq!(result, input);
    }

    #[test]
    fn test_sanitize_pdf_like_content() {
        // Simulate content that might come from a PDF with embedded nulls
        let input = "PDF content\0with\0null\0bytes and normal text";
        let result = sanitize_prompt_for_tokenizer(input);
        assert_eq!(result, "PDF contentwithnullbytes and normal text");
        assert!(!result.contains('\0'));
    }

    // === ContextUsage + finish_reason Tests (Sub-phase 1.1) ===

    #[test]
    fn test_context_usage_creation() {
        let cu = ContextUsage {
            prompt_tokens: 100,
            completion_tokens: 50,
            total_tokens: 150,
            context_window_size: 4096,
        };
        assert_eq!(cu.prompt_tokens, 100);
        assert_eq!(cu.completion_tokens, 50);
        assert_eq!(cu.total_tokens, 150);
        assert_eq!(cu.context_window_size, 4096);
    }

    #[test]
    fn test_context_usage_serialization() {
        let cu = ContextUsage {
            prompt_tokens: 1250,
            completion_tokens: 150,
            total_tokens: 1400,
            context_window_size: 32768,
        };
        let json = serde_json::to_value(&cu).unwrap();
        assert_eq!(json["prompt_tokens"], 1250);
        assert_eq!(json["completion_tokens"], 150);
        assert_eq!(json["total_tokens"], 1400);
        assert_eq!(json["context_window_size"], 32768);
    }

    #[test]
    fn test_finish_reason_loop_condition_maps_to_length() {
        let stop_reason = "loop_condition";
        let finish_reason = match stop_reason {
            "cancelled" => "cancelled",
            "loop_condition" => "length",
            _ => "stop",
        };
        assert_eq!(finish_reason, "length");
    }

    #[test]
    fn test_finish_reason_eos_maps_to_stop() {
        let stop_reason = "eos_token";
        let finish_reason = match stop_reason {
            "cancelled" => "cancelled",
            "loop_condition" => "length",
            _ => "stop",
        };
        assert_eq!(finish_reason, "stop");
    }

    #[test]
    fn test_finish_reason_cancelled_maps_to_cancelled() {
        let stop_reason = "cancelled";
        let finish_reason = match stop_reason {
            "cancelled" => "cancelled",
            "loop_condition" => "length",
            _ => "stop",
        };
        assert_eq!(finish_reason, "cancelled");
    }

    // === Think-tag passthrough tests (v8.21.1) ===

    /// Verify that the engine renders special tokens (0.1.154's Special::Tokenize,
    /// 0.1.161's `special = true`) so tokens like <think> appear as text, and
    /// that tokenizing parses special tokens (0.1.154's str_to_token always did).
    #[test]
    fn test_token_to_bytes_uses_tokenize_mode() {
        let src = include_str!("engine.rs");
        let pattern_render = "model.vocab().token_to_piece(token, true, None)";
        let pattern_suppress = {
            let mut p = String::from("token_to_piece(token, ");
            p.push_str("false");
            p
        };
        let pattern_parse = "model.vocab().tokenize(text.as_bytes(), add_bos, true)";
        assert!(
            src.contains(pattern_render),
            "engine.rs must render special tokens (e.g. <think>)"
        );
        assert!(
            !src.contains(&pattern_suppress),
            "engine.rs must not suppress special tokens"
        );
        assert!(
            src.contains(pattern_parse),
            "engine.rs must tokenize with parse_special = true"
        );
        assert!(
            src.contains("match render_token_like_0_1_154(&model.model, new_token_id)"),
            "the generation loop must render through render_token_like_0_1_154"
        );
    }

    /// Structural invariant: stop tokens (EOS + template) are checked BEFORE
    /// token_to_str is called, so template markers never leak into output.
    #[test]
    fn test_stop_tokens_checked_before_rendering() {
        let src = include_str!("engine.rs");
        let eos_check = src.find("if new_token_id == eos_token");
        let stop_check = src.find("if stop_token_ids.contains(&new_token_id)");
        let render_call = src.find("render_token_like_0_1_154(&model.model, new_token_id)");
        assert!(eos_check.is_some(), "EOS check must exist");
        assert!(stop_check.is_some(), "stop token check must exist");
        assert!(render_call.is_some(), "render call must exist");
        assert!(
            eos_check.unwrap() < render_call.unwrap(),
            "EOS check must come before rendering"
        );
        assert!(
            stop_check.unwrap() < render_call.unwrap(),
            "stop token check must come before rendering"
        );
    }

    /// GLM-4 stop tokens must include template markers so they are caught
    /// before rendering even with Special::Tokenize.
    #[test]
    fn test_glm4_stop_tokens_include_template_markers() {
        let tokens = crate::inference::ChatTemplate::Glm4.stop_tokens();
        assert!(tokens.contains(&"<|user|>"), "GLM-4 must stop on <|user|>");
        assert!(
            tokens.contains(&"<|observation|>"),
            "GLM-4 must stop on <|observation|>"
        );
        assert!(
            tokens.contains(&"<|endoftext|>"),
            "GLM-4 must stop on <|endoftext|> (EOS, matches Ollama)"
        );
    }

    // === Thought→think normalization tests (v8.21.2) ===

    /// Verify that `<thought>` is normalized to `<think>`.
    #[test]
    fn test_thought_tag_normalized_to_think() {
        let result = super::normalize_thought_token("<thought>");
        assert_eq!(result, "<think>", "<thought> must be normalized to <think>");
    }

    /// Verify that `</thought>` is normalized to `</think>`.
    #[test]
    fn test_thought_close_tag_normalized() {
        let result = super::normalize_thought_token("</thought>");
        assert_eq!(
            result, "</think>",
            "</thought> must be normalized to </think>"
        );
    }

    /// Verify that normal tokens are not affected by normalization.
    #[test]
    fn test_non_thought_tokens_unchanged() {
        assert_eq!(super::normalize_thought_token("hello"), "hello");
        assert_eq!(super::normalize_thought_token("<|user|>"), "<|user|>");
        assert_eq!(super::normalize_thought_token("<think>"), "<think>");
        assert_eq!(super::normalize_thought_token("</think>"), "</think>");
    }

    // === Configurable Penalties Tests (v8.21.3) ===

    #[test]
    fn test_get_penalty_defaults_returns_defaults() {
        let (repeat, freq, presence, last_n) = get_penalty_defaults();
        assert_eq!(repeat, 1.1);
        assert_eq!(freq, 0.0);
        assert_eq!(presence, 0.0);
        assert_eq!(last_n, 256);
    }

    #[test]
    fn test_get_penalty_defaults_reads_env_vars() {
        std::env::set_var("REPEAT_PENALTY", "1.5");
        std::env::set_var("FREQUENCY_PENALTY", "0.2");
        std::env::set_var("PRESENCE_PENALTY", "0.3");
        std::env::set_var("PENALTY_LAST_N", "512");
        let (repeat, freq, presence, last_n) = get_penalty_defaults();
        assert_eq!(repeat, 1.5);
        assert_eq!(freq, 0.2);
        assert_eq!(presence, 0.3);
        assert_eq!(last_n, 512);
        std::env::remove_var("REPEAT_PENALTY");
        std::env::remove_var("FREQUENCY_PENALTY");
        std::env::remove_var("PRESENCE_PENALTY");
        std::env::remove_var("PENALTY_LAST_N");
    }

    #[test]
    fn test_get_penalty_defaults_invalid_env_uses_fallback() {
        std::env::set_var("REPEAT_PENALTY", "notanumber");
        let (repeat, _, _, _) = get_penalty_defaults();
        assert_eq!(repeat, 1.1);
        std::env::remove_var("REPEAT_PENALTY");
    }

    #[test]
    fn test_inference_request_has_penalty_fields() {
        let req = InferenceRequest {
            model_id: "test".to_string(),
            prompt: "hi".to_string(),
            max_tokens: 10,
            temperature: 0.7,
            top_p: 0.9,
            top_k: 40,
            repeat_penalty: 1.1,
            min_p: 0.0,
            frequency_penalty: 0.1,
            presence_penalty: 0.2,
            seed: None,
            stop_sequences: vec![],
            stream: false,
            cancel_flag: None,
            token_sender: None,
            result_sender: None,
            images: Vec::new(),
        };
        assert_eq!(req.frequency_penalty, 0.1);
        assert_eq!(req.presence_penalty, 0.2);
    }

    #[test]
    fn test_inference_request_serde_defaults() {
        // Simulate the encrypted WS path: JSON without penalty fields
        let json = serde_json::json!({
            "model_id": "test",
            "prompt": "hi",
            "max_tokens": 10,
            "temperature": 0.7,
            "top_p": 0.9,
            "top_k": 40,
            "min_p": 0.0,
            "stop_sequences": [],
            "stream": false
        });
        let req: InferenceRequest = serde_json::from_value(json).unwrap();
        assert_eq!(
            req.repeat_penalty, 1.1,
            "serde default must use env var / 1.1 fallback"
        );
        assert_eq!(req.frequency_penalty, 0.0);
        assert_eq!(req.presence_penalty, 0.0);
    }

    #[test]
    fn test_sampler_chain_built_outside_loop() {
        let src = include_str!("engine.rs");
        // Only look at non-test production code
        let test_mod = src.find("#[cfg(test)]").expect("test module must exist");
        let prod_src = &src[..test_mod];
        let chain_pos = prod_src
            .find("LlamaSampler::chain_simple(")
            .expect("chain_simple must exist in production code");
        let while_pos = prod_src
            .find("while n_cur <")
            .expect("while loop must exist");
        assert!(
            chain_pos < while_pos,
            "Sampler chain_simple must be constructed BEFORE the while loop (chain_pos={} >= while_pos={})",
            chain_pos, while_pos
        );
        // Also verify no chain_simple inside the loop body
        let loop_body = &prod_src[while_pos..];
        let end_marker = loop_body.find("// end generation loop");
        if let Some(end) = end_marker {
            assert!(
                !loop_body[..end].contains("LlamaSampler::chain_simple("),
                "chain_simple must NOT appear inside the generation loop"
            );
        }
    }

    #[test]
    fn test_sampler_reset_after_think_close_tag() {
        let src = include_str!("engine.rs");
        let test_mod = src.find("#[cfg(test)]").expect("test module must exist");
        let prod_src = &src[..test_mod];
        // Find the generation loop
        let while_pos = prod_src
            .find("while n_cur <")
            .expect("while loop must exist");
        let loop_body = &prod_src[while_pos..];
        let end_marker = loop_body
            .find("// end generation loop")
            .expect("end generation loop marker must exist");
        let loop_code = &loop_body[..end_marker];
        // Verify sampler.reset() is called after detecting </think> or </thought>
        assert!(
            loop_code.contains("sampler.reset()"),
            "Generation loop must call sampler.reset() after think tag detection to prevent penalty poisoning"
        );
        assert!(
            loop_code.contains("</think>"),
            "Generation loop must detect </think> closing tag"
        );
        assert!(
            loop_code.contains("</thought>"),
            "Generation loop must detect </thought> closing tag (GLM-4 multi-token variant)"
        );
        assert!(
            loop_code.contains("sampler_reset_done"),
            "Generation loop must guard sampler reset with a flag to prevent multiple resets"
        );
    }

    #[test]
    fn test_sampler_chain_uses_penalty_fields() {
        let src = include_str!("engine.rs");
        // Find the LlamaSampler::penalties() call and verify it uses request fields
        let penalties_call = src
            .find("LlamaSampler::penalties(")
            .expect("penalties call must exist");
        let call_region = &src[penalties_call..penalties_call + 300];
        assert!(
            call_region.contains("request.frequency_penalty"),
            "LlamaSampler::penalties() must use request.frequency_penalty, not hardcoded 0.0"
        );
        assert!(
            call_region.contains("request.presence_penalty"),
            "LlamaSampler::penalties() must use request.presence_penalty, not hardcoded 0.0"
        );
    }

    // === UTF-8 byte buffering tests (v8.23.0) ===

    #[test]
    fn test_flush_utf8_complete_ascii() {
        let mut buf = b"hello".to_vec();
        let result = super::flush_utf8_buffer(&mut buf, false);
        assert_eq!(result.text, "hello");
        assert!(buf.is_empty());
        assert_eq!(result.invalid_bytes_discarded, 0);
    }

    #[test]
    fn test_flush_utf8_complete_multibyte() {
        let mut buf = vec![0xE2, 0x80, 0x94]; // em dash U+2014
        let result = super::flush_utf8_buffer(&mut buf, false);
        assert_eq!(result.text, "\u{2014}");
        assert!(buf.is_empty());
    }

    #[test]
    fn test_flush_utf8_incomplete_tail() {
        let mut buf = vec![0xE2, 0x80]; // incomplete 3-byte sequence
        let result = super::flush_utf8_buffer(&mut buf, false);
        assert_eq!(result.text, "");
        assert!(result.has_pending_bytes);
        assert_eq!(buf.len(), 2);
    }

    #[test]
    fn test_flush_utf8_valid_prefix_then_incomplete() {
        let mut buf = vec![0x41, 0xE2, 0x80]; // "A" + partial em dash
        let result = super::flush_utf8_buffer(&mut buf, false);
        assert_eq!(result.text, "A");
        assert_eq!(buf, vec![0xE2, 0x80]);
    }

    #[test]
    fn test_flush_utf8_genuinely_invalid_byte() {
        let mut buf = vec![0x41, 0xFF, 0x42]; // "A" + invalid + "B"
        let result = super::flush_utf8_buffer(&mut buf, false);
        assert_eq!(result.text, "AB");
        assert_eq!(result.invalid_bytes_discarded, 1);
    }

    #[test]
    fn test_flush_utf8_force_discards_incomplete() {
        let mut buf = vec![0xE2, 0x80]; // incomplete
        let result = super::flush_utf8_buffer(&mut buf, true);
        assert_eq!(result.text, "");
        assert_eq!(result.invalid_bytes_discarded, 2);
        assert!(buf.is_empty());
    }

    #[test]
    fn test_flush_utf8_empty_buffer() {
        let mut buf: Vec<u8> = Vec::new();
        let result = super::flush_utf8_buffer(&mut buf, false);
        assert_eq!(result.text, "");
        assert_eq!(result.invalid_bytes_discarded, 0);
        assert!(!result.has_pending_bytes);
    }

    #[test]
    fn test_flush_utf8_mixed_valid_invalid_valid() {
        let mut buf = vec![0x41, 0xFF, 0xE2, 0x80, 0x94, 0x42]; // "A" + bad + em dash + "B"
        let result = super::flush_utf8_buffer(&mut buf, false);
        assert_eq!(result.text, "A\u{2014}B");
        assert_eq!(result.invalid_bytes_discarded, 1);
    }

    // === Structural invariant tests for byte buffering (v8.23.0) ===

    #[test]
    fn test_generation_loop_uses_token_to_bytes() {
        let src = include_str!("engine.rs");
        let test_mod = src.find("#[cfg(test)]").expect("test module must exist");
        let prod_src = &src[..test_mod];
        assert!(
            prod_src.contains("render_token_like_0_1_154(&model.model, new_token_id)"),
            "Generation loop must render raw bytes (token_to_piece), not token_to_str"
        );
    }

    #[test]
    fn test_utf8_buffer_declared_before_loop() {
        let src = include_str!("engine.rs");
        let test_mod = src.find("#[cfg(test)]").expect("test module must exist");
        let prod_src = &src[..test_mod];
        let buf_pos = prod_src.find("utf8_buf").expect("utf8_buf must exist");
        let while_pos = prod_src
            .find("while n_cur <")
            .expect("while loop must exist");
        assert!(
            buf_pos < while_pos,
            "utf8_buf must be declared before the while loop"
        );
    }

    #[test]
    fn test_utf8_buffer_flushed_after_loop() {
        let src = include_str!("engine.rs");
        let test_mod = src.find("#[cfg(test)]").expect("test module must exist");
        let prod_src = &src[..test_mod];
        let end_loop = prod_src
            .find("// end generation loop")
            .expect("end marker must exist");
        let after_loop = &prod_src[end_loop..];
        assert!(
            after_loop.contains("flush_utf8_buffer(&mut utf8_buf, true)"),
            "Must force-flush utf8_buf after generation loop ends"
        );
    }

    #[test]
    fn test_max_consecutive_invalid_is_checked() {
        let src = include_str!("engine.rs");
        let test_mod = src.find("#[cfg(test)]").expect("test module must exist");
        let prod_src = &src[..test_mod];
        let while_pos = prod_src
            .find("while n_cur <")
            .expect("while loop must exist");
        let end_pos = prod_src
            .find("// end generation loop")
            .expect("end marker must exist");
        let loop_body = &prod_src[while_pos..end_pos];
        let check_pos = loop_body.find("consecutive_invalid_utf8 >= MAX_CONSECUTIVE_INVALID");
        assert!(
            check_pos.is_some(),
            "Must check consecutive_invalid_utf8 against MAX_CONSECUTIVE_INVALID"
        );
        // Verify break follows within 8 lines
        let after_check = &loop_body[check_pos.unwrap()..];
        let next_lines: String = after_check.lines().take(8).collect::<Vec<_>>().join("\n");
        assert!(
            next_lines.contains("break"),
            "Must break after MAX_CONSECUTIVE_INVALID check"
        );
    }
}
