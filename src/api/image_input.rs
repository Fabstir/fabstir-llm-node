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
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImageRefusal {
    /// No vision path on this host (`capabilities.imageInput` false), or REST.
    Unavailable { images: usize },
    /// A vision path exists but `unread` of `images` could not be read.
    Failed { unread: usize, images: usize },
    /// More than `max` images on one message.
    TooMany { images: usize, max: usize },
}

impl ImageRefusal {
    pub fn code(&self) -> &'static str {
        match self {
            ImageRefusal::Unavailable { .. } => IMAGE_INPUT_UNAVAILABLE,
            ImageRefusal::Failed { .. } => IMAGE_INPUT_FAILED,
            ImageRefusal::TooMany { .. } => IMAGE_INPUT_TOO_MANY,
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
    /// on any host, so its message says where images are read.
    pub fn rest_body(&self) -> Value {
        json!({
            "error": self.code(),
            "message": "POST /v1/inference never reads images. Nothing was billed. Send them over \
                        the WebSocket (/v1/ws) to a host whose /v1/version \
                        capabilities.imageInput is true.",
        })
    }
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
