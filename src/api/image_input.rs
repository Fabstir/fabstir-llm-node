// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! D21 (8.67.2): images on a chat message are read through the host's vision
//! path (the VLM sidecar) or the message is refused before inference. Before
//! 8.67.2 a node with no sidecar dropped them silently.
//!
//! Pure rules here; the async read and the call sites live in `api::server`.

use serde_json::{json, Value};

/// The message carries images and this host has no vision path (or the route never reads images).
pub const IMAGE_INPUT_UNAVAILABLE: &str = "IMAGE_INPUT_UNAVAILABLE";
/// The host has a vision path but could not read at least one attached image.
pub const IMAGE_INPUT_FAILED: &str = "IMAGE_INPUT_FAILED";
/// More images on one message than `MAX_IMAGES_PER_MESSAGE` allows.
pub const IMAGE_INPUT_TOO_MANY: &str = "IMAGE_INPUT_TOO_MANY";
/// NV1: the host is busy reading other images; try again in a moment.
pub const IMAGE_INPUT_BUSY: &str = "IMAGE_INPUT_BUSY";
/// Q4 (plan D10a, 8.70.0): a `qwen4` host and a client-held conversation that
/// carries tool definitions, tool calls or tool results.
pub const TOOL_CALLING_UNAVAILABLE: &str = "TOOL_CALLING_UNAVAILABLE";

/// Images per message when `MAX_IMAGES_PER_MESSAGE` is unset (or not a whole
/// number of at least 1).
pub const DEFAULT_MAX_IMAGES_PER_MESSAGE: usize = 8;

/// The per-message image cap from the raw `MAX_IMAGES_PER_MESSAGE` value:
/// trimmed; unset, blank, 0 or not a number = the default.
pub fn max_images_per_message_from_env(raw: Option<String>) -> usize {
    raw.as_deref()
        .map(str::trim)
        .and_then(|v| v.parse::<usize>().ok())
        .filter(|n| *n >= 1)
        .unwrap_or(DEFAULT_MAX_IMAGES_PER_MESSAGE)
}

/// Why a message carrying images is refused. Nothing is billed for either.
/// Q4 (plan D10a): also the one refusal that is not about images,
/// [`ImageRefusal::ToolCallingUnavailable`], so that it is sent as the same frame
/// pair by the same code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImageRefusal {
    /// No vision path on this host (`capabilities.imageInput` false), or REST.
    Unavailable { images: usize },
    /// A vision path exists but `unread` of `images` could not be read.
    Failed { unread: usize, images: usize },
    /// More than `max` images on one message.
    TooMany { images: usize, max: usize },
    /// NV1 (D16): the message's images total `bytes` decoded, over `max`.
    TooLargeTotal { bytes: usize, max: usize },
    /// NV1 (D7): the chat already holds its budget of images.
    SessionFull,
    /// NV1 (D7): the host holds its budget of images for all chats.
    HostFull,
    /// NV1 (D13): this host reads images only on encrypted sessions.
    NeedsEncryption { images: usize },
    /// NV1 (D13): not in a session with a LoRA adapter.
    NotForAdapter { images: usize },
    /// NV1 (D1): the requested model cannot read images on this host.
    NotForModel { images: usize },
    /// NV1 (D3): no decode slot came free in time (other chats' images are
    /// being read).
    Busy,
    /// Q4 (plan D10a): a `qwen4` host was sent a client-held conversation that
    /// carries tools ([`tool_calling_refusal`]).
    ToolCallingUnavailable,
}

/// Bytes as decimal megabytes with one decimal place (the SDK's 10 MB is
/// 10,000,000 bytes).
fn decimal_mb(bytes: usize) -> String {
    format!("{:.1}", bytes as f64 / 1_000_000.0)
}

impl ImageRefusal {
    pub fn code(&self) -> &'static str {
        match self {
            ImageRefusal::Unavailable { .. } => IMAGE_INPUT_UNAVAILABLE,
            ImageRefusal::Failed { .. } => IMAGE_INPUT_FAILED,
            ImageRefusal::TooMany { .. }
            | ImageRefusal::TooLargeTotal { .. }
            | ImageRefusal::SessionFull
            | ImageRefusal::HostFull => IMAGE_INPUT_TOO_MANY,
            ImageRefusal::NeedsEncryption { .. }
            | ImageRefusal::NotForAdapter { .. }
            | ImageRefusal::NotForModel { .. } => IMAGE_INPUT_UNAVAILABLE,
            ImageRefusal::Busy => IMAGE_INPUT_BUSY,
            ImageRefusal::ToolCallingUnavailable => TOOL_CALLING_UNAVAILABLE,
        }
    }

    /// The client-facing message. Never contains user content.
    pub fn message(&self) -> String {
        match self {
            ImageRefusal::Unavailable { images } => format!(
                "This host cannot read images ({images} attached): it has no vision path. \
                 Nothing was billed. Resend without the images, or use a host whose \
                 /v1/version capabilities.imageInput is true."
            ),
            ImageRefusal::Failed { unread, images } => format!(
                "This host could not read {unread} of the {images} attached image(s), so it \
                 did not answer without them. Nothing was billed. Retry, or resend without \
                 the unreadable image(s)."
            ),
            ImageRefusal::TooMany { images, max } => format!(
                "This host reads at most {max} image(s) per message and {images} were attached. \
                 Nothing was billed. Send them over several messages."
            ),
            ImageRefusal::TooLargeTotal { bytes, max } => format!(
                "The images on this message total {} MB and this host reads at most {} MB of \
                 images per message. Nothing was billed. Send fewer or smaller images.",
                decimal_mb(*bytes),
                decimal_mb(*max)
            ),
            ImageRefusal::SessionFull => "This chat already holds as many images as this host \
                 keeps for one chat. Nothing was billed. Start a new chat to send more images."
                .to_string(),
            ImageRefusal::HostFull => "This host is holding its limit of images for all chats \
                 right now. Nothing was billed. Try again later."
                .to_string(),
            ImageRefusal::NeedsEncryption { images } => format!(
                "This host reads images ({images} attached) only on encrypted sessions. Nothing \
                 was billed. Resend over an encrypted session, or without the images."
            ),
            ImageRefusal::NotForAdapter { images } => format!(
                "This host does not read images ({images} attached) in a session with a LoRA \
                 adapter. Nothing was billed. Resend without the images, or in a session \
                 without an adapter."
            ),
            ImageRefusal::NotForModel { images } => format!(
                "The requested model cannot read images ({images} attached) on this host. \
                 Nothing was billed. Resend without the images, or choose the model this host \
                 reads images with."
            ),
            ImageRefusal::Busy => "This host is busy reading other images. Nothing was billed. \
                 Try again in a moment."
                .to_string(),
            // 8.71.0: true on a host that offers tool calling too (it takes tools
            // as `messages` and `tools`, never as markup in a prompt), and it says
            // where such a request goes.
            ImageRefusal::ToolCallingUnavailable => "This host's model does not take tools written \
                 into a prompt, so a conversation that carries tool definitions, tool calls or tool \
                 results in that form was not run. Nothing was billed. Send the tools as `messages` \
                 and `tools` to a host whose /v1/version says capabilities.toolCalling is true, or \
                 send the conversation without tools."
                .to_string(),
        }
    }

    /// The WebSocket `error` frame, correlated with the request id.
    pub fn error_frame(&self, session_id: Option<&str>, request_id: Option<&Value>) -> Value {
        let mut frame = json!({
            "type": "error",
            "code": self.code(),
            "message": self.message(),
            "session_id": session_id,
        });
        if let Some(id) = request_id {
            frame["id"] = id.clone();
        }
        frame
    }

    /// The `stream_end` that settles the client's pending promise for this request.
    pub fn stream_end_frame(&self, request_id: Option<&Value>) -> Value {
        let mut ended = json!({
            "type": "stream_end",
            "reason": "error",
            "tokens_used": 0,
        });
        if let Some(id) = request_id {
            ended["id"] = id.clone();
        }
        ended
    }

    /// The REST body (`POST /v1/inference`). That route never reads images,
    /// on any host, so its message says where images are read. The tools
    /// refusal (plan D10a) carries its own message.
    pub fn rest_body(&self) -> Value {
        if *self == ImageRefusal::ToolCallingUnavailable {
            return json!({
                "error": self.code(),
                "message": self.message(),
            });
        }
        json!({
            "error": self.code(),
            "message": "POST /v1/inference never reads images. Nothing was billed. Send them over \
                        the WebSocket (/v1/ws) to a host whose /v1/version \
                        capabilities.imageInput is true.",
        })
    }
}

/// Q4 (plan D10a): the refusal for a turn that carries tools on a `qwen4` host:
/// its prompt is a whole conversation that carries tools
/// ([`crate::utils::context::qwen4_conversation_carries_tools`]), or (Q4.6 F3) the
/// client-supplied `conversation_context` does
/// ([`crate::utils::context::qwen4_context_carries_tools`]). `None` on every other
/// template and for every other turn. Every chat entry point (encrypted and
/// plaintext WebSocket, `POST /v1/inference`) asks this before it builds a prompt
/// or reads an image; the encrypted WebSocket passes no context (its history is
/// the node's own store, roles user and assistant only).
pub fn tool_calling_refusal(
    prompt: &str,
    conversation_context: &[crate::job_processor::Message],
) -> Option<ImageRefusal> {
    (crate::utils::context::qwen4_conversation_carries_tools(prompt)
        || crate::utils::context::qwen4_context_carries_tools(conversation_context))
    .then_some(ImageRefusal::ToolCallingUnavailable)
}

fn is_blank(v: &Value) -> bool {
    match v {
        Value::Null => true,
        Value::String(s) => s.trim().is_empty(),
        Value::Array(a) => a.is_empty(),
        Value::Object(o) => o.is_empty(),
        _ => false,
    }
}

/// Whether one `images` entry carries an image. Not an image: null, an empty
/// string, or an object whose fields other than `format` are all blank.
/// Anything else (including a malformed entry) counts, so nothing is dropped
/// silently: it is read or the message is refused.
pub fn entry_carries_image(entry: &Value) -> bool {
    match entry {
        Value::Object(o) => o.iter().any(|(k, v)| k != "format" && !is_blank(v)),
        other => !is_blank(other),
    }
}

/// The entries of an `images` value that carry an image. Absent or null:
/// none. An array: its carrying entries. Any other non-blank value (one object,
/// a string): one image.
pub fn carried_images(images: Option<&Value>) -> Vec<Value> {
    match images {
        None => Vec::new(),
        Some(Value::Array(a)) => a
            .iter()
            .filter(|e| entry_carries_image(e))
            .cloned()
            .collect(),
        Some(v) if entry_carries_image(v) => vec![v.clone()],
        Some(_) => Vec::new(),
    }
}

/// The base64 data and format the sidecar can read, or `None` (unreadable).
pub fn readable_image(entry: &Value) -> Option<(&str, &str)> {
    let data = entry.get("data")?.as_str()?;
    if data.trim().is_empty() {
        return None;
    }
    Some((
        data,
        entry
            .get("format")
            .and_then(|f| f.as_str())
            .unwrap_or("png"),
    ))
}

/// The refusal for `images` carried images before any read: only the
/// no-vision-path case is known up front.
pub fn refusal_before_read(vision_path: bool, images: usize) -> Option<ImageRefusal> {
    if images > 0 && !vision_path {
        Some(ImageRefusal::Unavailable { images })
    } else {
        None
    }
}

/// The refusal after the reads: any image not read refuses the message
/// (fail closed: the model never answers without an image it was sent).
pub fn refusal_after_read(unread: usize, images: usize) -> Option<ImageRefusal> {
    if unread > 0 {
        Some(ImageRefusal::Failed { unread, images })
    } else {
        None
    }
}

/// The refusal decided before any sidecar call on a host with a vision path:
/// over the cap, or any entry with no readable base64 `data` (so no sidecar
/// work is spent on a message that will be refused).
pub fn refusal_before_sidecar(images: &[Value], max: usize) -> Option<ImageRefusal> {
    if images.len() > max {
        return Some(ImageRefusal::TooMany {
            images: images.len(),
            max,
        });
    }
    let unread = images
        .iter()
        .filter(|e| readable_image(e).is_none())
        .count();
    refusal_after_read(unread, images.len())
}

/// The refusal for an image the native intake could not take in (NV1, D3,
/// D16). `images` is the number carried on the message. A total over the
/// message cap is the size form of `IMAGE_INPUT_TOO_MANY`; anything else
/// refuses the whole message as unreadable (fail closed). The intake stops at
/// the first unreadable image, so `unread` is 1 (at least one).
pub fn refusal_from_intake(
    err: crate::api::native_vision::IntakeError,
    images: usize,
) -> ImageRefusal {
    use crate::api::native_vision::IntakeError;
    match err {
        IntakeError::MessageTooLarge { bytes, max } => ImageRefusal::TooLargeTotal { bytes, max },
        IntakeError::NotBase64
        | IntakeError::UnsupportedFormat
        | IntakeError::TooLarge { .. }
        | IntakeError::Decode => ImageRefusal::Failed { unread: 1, images },
    }
}
