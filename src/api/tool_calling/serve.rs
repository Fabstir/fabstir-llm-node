// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1

//! What the server needs to run a tool-calling turn (plan TC1: D3a, D5, D10):
//! the refusals and their frames, the preparation of a turn (validate, then
//! render), and the turn's parser on a thread of its own.

use std::sync::Arc;
use std::time::Instant;

use llama_cpp_2::chat::ChatSession;
use serde_json::{json, Value};

use super::deltas::Finished;
use super::model::{RenderError, Rendered, ToolCallingModel};
use super::request::{self, Limits, Refusal, Thinking, ToolRequest, CODE_INVALID_REQUEST};
use super::turn::{End, TurnCounters, TurnParser};

/// The code a host sends when it does not take the request at all.
pub const CODE_UNAVAILABLE: &str = "TOOL_CALLING_UNAVAILABLE";

/// The node's words when a turn's parser could not be made after the request
/// was rendered: a failure inside the node, sent with [`CODE_UNAVAILABLE`]. The
/// server recognises its own error by this text.
pub const PARSER_NOT_MADE: &str = "the turn's parser could not be made on this host";

/// A tool-calling turn that is not run. Nothing is billed and nothing reaches
/// the model. The message is the node's own words and quotes no content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnRefusal {
    pub code: &'static str,
    pub message: String,
}

impl TurnRefusal {
    /// `messages` or `tools` sent to a host whose capability is not true.
    pub fn unavailable() -> Self {
        TurnRefusal {
            code: CODE_UNAVAILABLE,
            message: "This host does not offer tool calling for its model. Send the request to a host whose /v1/version says capabilities.toolCalling is true, or send the conversation without tools."
                .to_string(),
        }
    }

    /// `messages` or `tools` in a session that was opened with a LoRA adapter:
    /// this path answers with the base model only.
    pub fn not_with_an_adapter() -> Self {
        TurnRefusal {
            code: CODE_UNAVAILABLE,
            message: "Tool calling is not offered in a session that uses a LoRA adapter. Open a session without an adapter for it."
                .to_string(),
        }
    }

    /// `messages` or `tools` outside an encrypted WebSocket session.
    pub fn encrypted_sessions_only() -> Self {
        TurnRefusal {
            code: CODE_UNAVAILABLE,
            message: "Tool calling is taken only inside an encrypted WebSocket session: tool definitions and tool results are user content."
                .to_string(),
        }
    }

    pub fn from_render(error: RenderError) -> Self {
        let message = match error {
            RenderError::TemplateRejected => {
                "The model's own chat template rejects this request."
            }
            RenderError::CallerTextRule => {
                "This request's text cannot be kept apart from the model's control tokens with this model's template."
            }
            RenderError::Internal => "The request could not be rendered on this host.",
        };
        TurnRefusal {
            // A failure inside the node is not the request's fault: it may be
            // worth sending elsewhere, which "invalid request" would deny.
            code: match error {
                RenderError::Internal => CODE_UNAVAILABLE,
                _ => CODE_INVALID_REQUEST,
            },
            message: message.to_string(),
        }
    }

    /// The `error` frame, in the shape of every refusal (plan Q4, G16b).
    pub fn error_frame(&self, session_id: Option<&str>, request_id: Option<&Value>) -> Value {
        let mut frame = json!({
            "type": "error",
            "code": self.code,
            "message": self.message,
            "session_id": session_id,
        });
        if let Some(id) = request_id {
            frame["id"] = id.clone();
        }
        frame
    }

    /// The `stream_end` that settles the client's pending promise for the request.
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
}

impl From<Refusal> for TurnRefusal {
    fn from(refusal: Refusal) -> Self {
        TurnRefusal {
            code: refusal.code,
            message: refusal.message,
        }
    }
}

/// The most images one `messages` request may carry over all its user messages
/// (contract rule 5): `MAX_IMAGES_PER_REQUEST`, 16 unless the host sets another
/// number of at least 1.
pub fn max_images_per_request() -> usize {
    static MAX: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *MAX.get_or_init(|| {
        max_images_per_request_from(std::env::var("MAX_IMAGES_PER_REQUEST").ok().as_deref())
    })
}

/// [`max_images_per_request`] from the setting's raw value.
pub fn max_images_per_request_from(raw: Option<&str>) -> usize {
    raw.and_then(|v| v.trim().parse::<usize>().ok())
        .filter(|&n| n >= 1)
        .unwrap_or(Limits::default().max_images_per_request)
}

/// The entries of the payload's `images` array in the order the rendered prompt
/// shows them (plan D13): what the image intake reads, so that image `k` of the
/// intake is image `k` of the prompt.
pub fn image_entries(payload: &Value, rendered: &Rendered) -> Vec<Value> {
    let images = payload.get("images").and_then(Value::as_array);
    rendered
        .image_order
        .iter()
        .filter_map(|&index| images.and_then(|all| all.get(index)).cloned())
        .collect()
}

/// The thinking mode of a turn: the request's own value, else the host's default
/// (`DEFAULT_THINKING_MODE`), exactly as on the `prompt` path (contract rule 4).
/// A host default that is not one of the five values counts as unset.
pub fn resolve_thinking(
    requested: Option<Thinking>,
    host_default: Option<&str>,
) -> Option<Thinking> {
    requested.or(match host_default {
        Some("enabled") => Some(Thinking::Enabled),
        Some("disabled") => Some(Thinking::Disabled),
        Some("low") => Some(Thinking::Low),
        Some("medium") => Some(Thinking::Medium),
        Some("high") => Some(Thinking::High),
        _ => None,
    })
}

/// A turn that is ready to run: validated and rendered. No model lock was taken
/// and no GPU work done to get here.
pub struct PreparedTurn {
    pub request: ToolRequest,
    pub thinking: Option<Thinking>,
    pub rendered: Rendered,
    pub tool_model: Arc<ToolCallingModel>,
    /// CS1 (plan D10): the tokens of the window the turn's reply must have
    /// free, checked before anything is generated. 0 from [`prepare`]: every
    /// turn but a summary turn runs only the window check it always ran.
    pub reply_room: usize,
}

/// Validate a `messages` request and render it (plan D3a, D5, D8). `outer` is the
/// plaintext `encrypted_message` frame, `payload` the decrypted payload.
/// `tool_model` is what the load check stored for the host's chat model, `None`
/// when the host does not offer tool calling.
pub fn prepare(
    outer: &Value,
    payload: &Value,
    tool_model: Option<Arc<ToolCallingModel>>,
    limits: &Limits,
    host_default_thinking: Option<&str>,
) -> Result<PreparedTurn, TurnRefusal> {
    let tool_model = tool_model.ok_or_else(TurnRefusal::unavailable)?;
    let request = request::validate(outer, payload, limits)?;
    let thinking = resolve_thinking(request.thinking, host_default_thinking);
    let rendered = tool_model
        .render(&request, thinking)
        .map_err(TurnRefusal::from_render)?;
    Ok(PreparedTurn {
        request,
        thinking,
        rendered,
        tool_model,
        reply_room: 0,
    })
}

/// The server's end of a turn's parser thread.
pub struct ParserHandle {
    /// Where the engine sends each generated group of raw token bytes with ids.
    /// Give this (and only this) sender to the engine: the parser knows the reply
    /// has ended when it is dropped.
    pub raw_sink: std::sync::mpsc::Sender<Vec<(Vec<u8>, i32)>>,
    /// Changes that are ready to ride on the next frame.
    pub changes: std::sync::mpsc::Receiver<Vec<Value>>,
    /// How the reply ended: `Some` for an ending that has a final message, `None`
    /// (or dropping the sender) for a cancel or an engine error.
    pub end: std::sync::mpsc::Sender<Option<End>>,
    /// The final message with the last changes, and the turn's counters.
    pub finished: tokio::sync::oneshot::Receiver<(Finished, TurnCounters)>,
}

/// Run a turn's parser on a thread of its own (plan D10): it never runs on an
/// async thread and no frame waits for it. `session` is the parse session of the
/// request as sent; a second reading for a tool name in another case is made
/// from it without the model's vocabulary (plan D10a).
pub fn spawn_parser(prepared: &PreparedTurn, session: ChatSession) -> ParserHandle {
    let declared: Vec<String> = prepared
        .request
        .tools
        .iter()
        .filter_map(|tool| tool["function"]["name"].as_str().map(str::to_string))
        .collect();
    let parser = TurnParser::new(
        session,
        prepared.tool_model.protected_strings().to_vec(),
        declared,
    );
    let parser = if prepared.request.parallel_tool_calls {
        parser
    } else {
        parser.one_call_at_a_time()
    };
    let tool_model = prepared.tool_model.clone();
    let request = prepared.request.clone();
    let thinking = prepared.thinking;

    let (raw_sink, raw) = std::sync::mpsc::channel::<Vec<(Vec<u8>, i32)>>();
    let (changes_tx, changes) = std::sync::mpsc::channel::<Vec<Value>>();
    let (end, end_rx) = std::sync::mpsc::channel::<Option<End>>();
    let (finished_tx, finished) = tokio::sync::oneshot::channel();

    std::thread::Builder::new()
        .name("tool-turn-parser".to_string())
        .spawn(move || {
            let mut parser = parser;
            // Every group the engine generates, until it drops its sender.
            while let Ok(group) = raw.recv() {
                let ready = parser.push(&group, Instant::now());
                if !ready.is_empty() {
                    let _ = changes_tx.send(ready);
                }
            }
            // The reply has ended; the server says how.
            if let Ok(Some(how)) = end_rx.recv() {
                let outcome = parser.finish(how, |first, renames| {
                    tool_model
                        .session_with_renames(first, &request, thinking, renames)
                        .ok()
                });
                let _ = finished_tx.send(outcome);
            }
        })
        .expect("the parser thread starts");

    ParserHandle {
        raw_sink,
        changes,
        end,
        finished,
    }
}
