// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1

//! A summary of a conversation the client holds, written by the host's own
//! summariser on request (plan CS1, D6 to D12; contract version 1.2, section 3a).
//!
//! A `messages` request whose payload carries `"history_compaction":
//! {"summary": true}` is not answered: the conversation becomes a transcript
//! inside one question of the host's own (HC1's instruction with this path's
//! paragraph, then a closing line), and that question is an ORDINARY `messages`
//! turn: rendered by the model's own template through [`serve::prepare`], run by
//! the one call of `handle_tool_turn`, billed per frame written as any reply.
//! The host's settings replace the client's (thinking off, the summary's size,
//! temperature and seed), and the turn is refused before generation when its
//! prompt leaves no room for the summary.
//!
//! Everything here is pure: nothing is logged, sent, stored or tracked.

use std::collections::HashMap;
use std::sync::Arc;

use serde_json::{json, Value};

use super::model::ToolCallingModel;
use super::request::{self, Limits};
use super::serve::{self, PreparedTurn, TurnRefusal};
use crate::api::history_compaction as hc;

/// The marker a host carries in `/v1/version`'s `features` when it says
/// `capabilities.conversationSummary: true`. Added at run time, never to the
/// static list.
pub const MARKER: &str = "conversation-summary-v1";

/// The closing line after the transcript (plan section 4).
pub const CLOSING_LINE: &str =
    "Now write the summary described at the top. Do not answer the conversation and do not continue it.";

/// Tool text (a call's arguments, a result) longer than this many characters
/// is shown by its two ends (plan D8).
pub const TOOL_TEXT_LIMIT: usize = 8_000;
/// How many characters of each end are kept.
pub const TOOL_TEXT_END: usize = 4_000;

/// Whether a `messages` request asks for a summary: the PAYLOAD's
/// `history_compaction` is exactly `{"summary": true}` and the host offers the
/// capability. In every other case the request takes today's path, where
/// contract rule 7 refuses the field.
pub fn wanted(payload: &Value, offered: bool) -> bool {
    offered && payload.get("history_compaction") == Some(&json!({ "summary": true }))
}

/// `capabilities.conversationSummary` (plan D12): summarising on, tool calling
/// offered for the loaded chat model, and a window of at least HC1's minimum.
/// False when the window is not known.
pub fn offered(compaction_on: bool, tool_calling: bool, n_ctx: Option<usize>) -> bool {
    compaction_on && tool_calling && n_ctx.is_some_and(|n| n >= hc::MIN_CONTEXT_TOKENS)
}

/// A transcript and how many tool texts it shows shortened (a count for the log).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Transcript {
    pub text: String,
    pub shortened: usize,
}

/// Every kind of line break as `\n`: a model may read any of them as the start
/// of a line, so each must start a quoted line.
fn one_kind_of_line_break(text: &str) -> String {
    text.replace("\r\n", "\n").replace(
        [
            '\r', '\u{000B}', '\u{000C}', '\u{0085}', '\u{2028}', '\u{2029}',
        ],
        "\n",
    )
}

/// A tool's name on a head line, with no line break or other control character
/// in it: a name is caller text too, and must not start a line of its own.
fn one_line(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_control() || c == '\u{2028}' || c == '\u{2029}' {
                ' '
            } else {
                c
            }
        })
        .collect()
}

/// Tool text as quoted lines: shortened to its two ends when long, then every
/// line begun with `| ` (plan D8). An empty text gives no line.
fn quoted(text: &str, shortened: &mut usize) -> String {
    if text.is_empty() {
        return String::new();
    }
    let text = one_kind_of_line_break(text);
    let text = text.as_str();
    let n = text.chars().count();
    let shown = if n > TOOL_TEXT_LIMIT {
        *shortened += 1;
        let head_end = text
            .char_indices()
            .nth(TOOL_TEXT_END)
            .map_or(text.len(), |(i, _)| i);
        let tail_start = text
            .char_indices()
            .nth(n - TOOL_TEXT_END)
            .map_or(text.len(), |(i, _)| i);
        format!(
            "{}\n[... {} characters left out here ...]\n{}",
            &text[..head_end],
            n - TOOL_TEXT_LIMIT,
            &text[tail_start..]
        )
    } else {
        text.to_string()
    };
    shown
        .split('\n')
        .map(|line| format!("| {line}"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn push_quoted(lines: &mut Vec<String>, head: String, text: &str, shortened: &mut usize) {
    lines.push(head);
    let q = quoted(text, shortened);
    if !q.is_empty() {
        lines.push(q);
    }
}

/// The transcript of a conversation as [`request::validate_summary`] returns it
/// (plan D8). One entry for each message with something to show, the entries
/// joined by an empty line. User and assistant text is never shortened;
/// reasoning and the system message are never shown; tool text is quoted.
pub fn transcript(messages: &[Value]) -> Transcript {
    let mut shortened = 0;
    let mut names: HashMap<&str, &str> = HashMap::new();
    let mut entries: Vec<String> = Vec::new();
    for m in messages {
        let role = m["role"].as_str().unwrap_or("");
        let content = m["content"].as_str().unwrap_or("");
        let mut lines: Vec<String> = Vec::new();
        match role {
            "user" if !content.is_empty() => lines.push(format!("User: {content}")),
            "assistant" => {
                if !content.is_empty() {
                    lines.push(format!("Assistant: {content}"));
                }
                for call in m["tool_calls"].as_array().into_iter().flatten() {
                    let name = call["function"]["name"].as_str().unwrap_or("");
                    if let Some(id) = call["id"].as_str() {
                        names.insert(id, name);
                    }
                    let arguments = call["function"]["arguments"].as_str().unwrap_or("");
                    push_quoted(
                        &mut lines,
                        format!("Assistant called {}:", one_line(name)),
                        arguments,
                        &mut shortened,
                    );
                }
            }
            "tool" => {
                let id = m["tool_call_id"].as_str().unwrap_or("");
                let name = names.get(id).copied().unwrap_or("");
                push_quoted(
                    &mut lines,
                    format!("Result of {}:", one_line(name)),
                    content,
                    &mut shortened,
                );
            }
            _ => {}
        }
        if !lines.is_empty() {
            entries.push(lines.join("\n"));
        }
    }
    Transcript {
        text: entries.join("\n\n"),
        shortened,
    }
}

/// The one text of a summary turn (plan D9, section 4): HC1's instruction with
/// this path's paragraph, HC1's two marker lines around the transcript, then
/// the closing line.
pub fn request_text(words: usize, transcript: &str) -> String {
    let mut text = hc::instruction_for_summary_request(words);
    text.push_str("\n\n[Earlier part of the conversation]\n");
    text.push_str(transcript);
    text.push_str("\n\n[End of the earlier part]\n\n");
    text.push_str(CLOSING_LINE);
    text
}

/// The node's own payload for the turn (plan D7 step 3): one user message, no
/// tools, thinking off. Rendered by the ordinary [`serve::prepare`], so every
/// character of the transcript is caller text (contract rule 6).
pub fn payload(text: &str) -> Value {
    json!({
        "messages": [{ "role": "user", "content": text }],
        "thinking": "disabled",
    })
}

/// The host's settings for a summary turn (plan D7 step 4).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TurnSettings {
    pub max_tokens: usize,
    pub temperature: f32,
    pub seed: u64,
}

/// HC1's size rule, temperature and seed.
pub fn turn_settings(n_ctx: usize) -> TurnSettings {
    TurnSettings {
        max_tokens: hc::summary_max_tokens(n_ctx),
        temperature: hc::SUMMARY_TEMPERATURE,
        seed: hc::SUMMARY_SEED,
    }
}

impl TurnSettings {
    /// The client's decrypted payload with these settings in place of its own
    /// `max_tokens`, `temperature` and `seed`. The payload is where the server
    /// reads each of them first, so every read on the turn's path (the reply's
    /// size, the sampling, the reuse owner, the call of the turn) gets the
    /// host's value.
    pub fn apply(&self, mut client_payload: Value) -> Value {
        if let Some(object) = client_payload.as_object_mut() {
            object.insert("max_tokens".into(), json!(self.max_tokens));
            object.insert("temperature".into(), json!(f64::from(self.temperature)));
            object.insert("seed".into(), json!(self.seed));
        }
        client_payload
    }
}

/// The room a summary turn's prompt must leave in the window (plan D10): the
/// summary's size and HC1's label allowance.
pub fn reply_room(n_ctx: usize) -> usize {
    hc::summary_reserve(n_ctx)
}

/// Whether a prompt of `prompt_tokens` leaves `room` tokens of a window of
/// `context` (plan D10).
pub fn leaves_room(prompt_tokens: usize, context: usize, room: usize) -> bool {
    prompt_tokens.saturating_add(room) <= context
}

/// A summary turn ready to run, and the counts the server logs.
pub struct SummaryTurn {
    pub turn: PreparedTurn,
    pub messages: usize,
    pub shortened: usize,
}

/// Prepare a summary turn (plan D7 steps 1 to 4): validate the client's
/// conversation, write the request text, and render the node's own payload
/// with the client's outer frame through the ordinary [`serve::prepare`]. The
/// prepared turn carries the room its reply needs.
pub fn prepare(
    outer: &Value,
    client_payload: &Value,
    tool_model: Option<Arc<ToolCallingModel>>,
    limits: &Limits,
    n_ctx: usize,
) -> Result<SummaryTurn, TurnRefusal> {
    let tool_model = tool_model.ok_or_else(TurnRefusal::unavailable)?;
    let conversation = request::validate_summary(outer, client_payload, limits)?;
    let transcript = transcript(&conversation.messages);
    if transcript.text.is_empty() {
        // Nothing to summarise: refused rather than a billed summary of nothing.
        return Err(TurnRefusal::from(request::Refusal {
            code: request::CODE_INVALID_REQUEST,
            field: "messages",
            message: "A summary request needs a message with something to summarise.".to_string(),
        }));
    }
    let words = hc::summary_max_tokens(n_ctx) / 2;
    let text = request_text(words, &transcript.text);
    let mut turn = serve::prepare(outer, &payload(&text), Some(tool_model), limits, None)?;
    turn.reply_room = reply_room(n_ctx);
    Ok(SummaryTurn {
        turn,
        messages: conversation.messages.len(),
        shortened: transcript.shortened,
    })
}
