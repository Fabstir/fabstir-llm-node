// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1

//! Streamed changes and the final message of a tool-calling turn
//! (wire contract sections 4.1 and 4.2; plan decisions D10, D10a, D10b).
//!
//! The node hands the whole reply so far to llama.cpp's parser at intervals and
//! gets back the whole message so far (a "parse"). This module turns successive
//! parses into the small changes sent to the client, and at the end builds the
//! final message. It parses no model markup and names no model.

use rand::distributions::Alphanumeric;
use rand::Rng;
use serde_json::{json, Value};

/// One parse of the reply, as llama.cpp's interface returns it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Parsed {
    pub content: String,
    pub reasoning: String,
    pub calls: Vec<ParsedCall>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedCall {
    pub name: String,
    pub arguments: String,
}

/// Reads an optional string field: absent or null gives "", a string gives itself,
/// anything else is not the expected shape.
fn optional_string(obj: &serde_json::Map<String, Value>, key: &str) -> Option<String> {
    match obj.get(key) {
        None | Some(Value::Null) => Some(String::new()),
        Some(Value::String(s)) => Some(s.clone()),
        Some(_) => None,
    }
}

impl Parsed {
    /// From the interface's JSON: an OpenAI assistant message in which `content` may be a
    /// string or null/absent, `reasoning_content` may be absent, and `tool_calls` may be absent:
    /// `[{"type":"function","function":{"name":..,"arguments":".."}, "id": ..optional}]`.
    /// `None` when the text is not such an object.
    pub fn from_interface_json(text: &str) -> Option<Parsed> {
        let value: Value = serde_json::from_str(text).ok()?;
        let obj = value.as_object()?;
        let content = optional_string(obj, "content")?;
        let reasoning = optional_string(obj, "reasoning_content")?;
        let mut calls = Vec::new();
        match obj.get("tool_calls") {
            None | Some(Value::Null) => {}
            Some(Value::Array(items)) => {
                for item in items {
                    let function = item.as_object()?.get("function")?.as_object()?;
                    let name = function.get("name")?.as_str()?.to_string();
                    let arguments = function.get("arguments")?.as_str()?.to_string();
                    calls.push(ParsedCall { name, arguments });
                }
            }
            Some(_) => return None,
        }
        Some(Parsed {
            content,
            reasoning,
            calls,
        })
    }
}

/// How the reply ended (only the endings that have a final message).
#[derive(Debug, Clone)]
pub enum Ending {
    /// The model stopped. `complete` is llama.cpp's complete parse (`None` if it raised);
    /// `unread_bytes` is how much of the reply that parse did not read.
    Stopped {
        complete: Option<Parsed>,
        unread_bytes: usize,
    },
    /// The reply was cut (max_tokens, context full). `partial` is the partial parse of all of it.
    Cut { partial: Option<Parsed> },
}

/// What `finish` returns.
#[derive(Debug, Clone)]
pub struct Finished {
    /// Changes still to send, to ride on the stream's last chunk (may be empty).
    pub last_changes: Vec<Value>,
    /// The final message, exactly the JSON object of contract 4.2 (seven fields).
    pub message: Value,
    /// "ok" | "partial" | "failed" (also inside `message`), for the node's counters.
    pub parse: &'static str,
    pub deltas_match: bool,
}

/// A call already announced to the client.
struct SentCall {
    id: String,
    name: String,
    arguments: String,
}

pub struct Tracker {
    protected: Vec<String>,
    new_id: Box<dyn FnMut() -> String + Send>,
    sent_reasoning: String,
    sent_content: String,
    sent_calls: Vec<SentCall>,
    last_parse: Option<Parsed>,
    stopped: bool,
}

/// The length in bytes of the longest tail of `text` that is a proper prefix
/// (1 or more characters, shorter than the whole) of any protected string.
fn held_tail_len(text: &str, protected: &[String]) -> usize {
    let mut longest = 0;
    for token in protected {
        for k in 1..token.len() {
            if k <= longest || !token.is_char_boundary(k) {
                continue;
            }
            let prefix = &token[..k];
            if text.ends_with(prefix) && text.is_char_boundary(text.len() - k) {
                longest = k;
            }
        }
    }
    longest
}

/// Whether a call's arguments are a complete JSON object. llama.cpp's parser is
/// lenient at the end of its input: a parameter the model never closed comes
/// back as a call whose arguments are cut-off JSON with the markup that
/// followed inside it, and the parse is reported as a success. Such a call is
/// never passed on. (Empty arguments mean no arguments.)
fn arguments_are_whole(call: &ParsedCall) -> bool {
    call.arguments.trim().is_empty()
        || matches!(
            serde_json::from_str::<Value>(&call.arguments),
            Ok(Value::Object(_))
        )
}

/// The rest of `full` after `sent`, when `sent` is a prefix of it.
fn missing_end<'a>(sent: &str, full: &'a str) -> Option<&'a str> {
    if full.starts_with(sent) {
        Some(&full[sent.len()..])
    } else {
        None
    }
}

impl Tracker {
    /// `protected`: the model's protected token strings (for the hold-back rule).
    /// `new_id`: makes a tool call id; use `new_call_id` in production, a counter in tests.
    pub fn new(protected: Vec<String>, new_id: Box<dyn FnMut() -> String + Send>) -> Self {
        Tracker {
            protected,
            new_id,
            sent_reasoning: String::new(),
            sent_content: String::new(),
            sent_calls: Vec::new(),
            last_parse: None,
            stopped: false,
        }
    }

    /// True once a parse was not a continuation of the one before (the changes stopped).
    pub fn stopped_early(&self) -> bool {
        self.stopped
    }

    /// Whether `parsed` continues what was SENT so far.
    fn continues(&self, parsed: &Parsed) -> bool {
        if !parsed.reasoning.starts_with(&self.sent_reasoning) {
            return false;
        }
        if !parsed.content.starts_with(&self.sent_content) {
            return false;
        }
        if parsed.calls.len() < self.sent_calls.len() {
            return false;
        }
        self.sent_calls
            .iter()
            .zip(parsed.calls.iter())
            .all(|(sent, now)| sent.name == now.name && now.arguments.starts_with(&sent.arguments))
    }

    /// Sends the new part of one text, holding back a tail that may still be a tag.
    fn text_change(&self, sent: &str, now: &str) -> Option<String> {
        let new = &now[sent.len()..];
        let send_len = new.len() - held_tail_len(new, &self.protected);
        if send_len == 0 {
            None
        } else {
            Some(new[..send_len].to_string())
        }
    }

    fn announce(&mut self, index: usize, name: &str, changes: &mut Vec<Value>) {
        let id = (self.new_id)();
        changes.push(json!({
            "tool_call_index": index,
            "tool_call_delta": { "id": id, "name": name, "arguments": "" }
        }));
        self.sent_calls.push(SentCall {
            id,
            name: name.to_string(),
            arguments: String::new(),
        });
    }

    fn fragment(&mut self, index: usize, fragment: &str, changes: &mut Vec<Value>) {
        if fragment.is_empty() {
            return;
        }
        changes.push(json!({
            "tool_call_index": index,
            "tool_call_delta": { "arguments": fragment }
        }));
        self.sent_calls[index].arguments.push_str(fragment);
    }

    /// A new parse during streaming. Returns the changes to send now (often empty).
    pub fn update(&mut self, parsed: &Parsed) -> Vec<Value> {
        self.last_parse = Some(parsed.clone());
        if self.stopped {
            return Vec::new();
        }
        if !self.continues(parsed) {
            self.stopped = true;
            return Vec::new();
        }
        let mut changes = Vec::new();
        if let Some(text) = self.text_change(&self.sent_reasoning, &parsed.reasoning) {
            self.sent_reasoning.push_str(&text);
            changes.push(json!({ "reasoning_content_delta": text }));
        }
        if let Some(text) = self.text_change(&self.sent_content, &parsed.content) {
            self.sent_content.push_str(&text);
            changes.push(json!({ "content_delta": text }));
        }
        for (i, call) in parsed.calls.iter().enumerate() {
            if i >= self.sent_calls.len() {
                // A name can no longer grow once its arguments began or a later call exists.
                let name_is_whole = !call.arguments.is_empty() || i + 1 < parsed.calls.len();
                if !name_is_whole {
                    break;
                }
                self.announce(i, &call.name, &mut changes);
            }
            let sent_len = self.sent_calls[i].arguments.len();
            let fragment = call.arguments[sent_len..].to_string();
            self.fragment(i, &fragment, &mut changes);
        }
        changes
    }

    /// The reply ended. Call once.
    pub fn finish(&mut self, ending: Ending) -> Finished {
        let last = self.last_parse.clone();
        let (final_parse, parse, finish_reason): (Parsed, &'static str, &'static str) = match ending
        {
            Ending::Stopped {
                complete: Some(p),
                unread_bytes: 0,
            } if p.calls.iter().all(arguments_are_whole) => {
                let reason = if p.calls.is_empty() {
                    "stop"
                } else {
                    "tool_calls"
                };
                (p, "ok", reason)
            }
            Ending::Stopped { complete, .. } => {
                let mut p = complete.or(last).unwrap_or_default();
                // The node vouches for no call of a reply it could not read to the end.
                p.calls.clear();
                (p, "failed", "stop")
            }
            Ending::Cut { partial } => match partial.or(last) {
                Some(mut p) => {
                    // The last call of a cut reply is always dropped.
                    p.calls.pop();
                    // And nothing from a call whose arguments are not whole.
                    if let Some(broken) = p.calls.iter().position(|c| !arguments_are_whole(c)) {
                        p.calls.truncate(broken);
                    }
                    (p, "partial", "length")
                }
                // Nothing of it could be read: still a cut reply, with empty texts.
                None => (Parsed::default(), "partial", "length"),
            },
        };

        // Empty arguments mean none: the final message writes them `{}`, and the
        // changes are completed to match.
        let mut final_parse = final_parse;
        for call in &mut final_parse.calls {
            if call.arguments.trim().is_empty() {
                call.arguments = "{}".to_string();
            }
        }

        let mut last_changes = Vec::new();
        if let Some(rest) = missing_end(&self.sent_reasoning, &final_parse.reasoning) {
            if !rest.is_empty() {
                last_changes.push(json!({ "reasoning_content_delta": rest }));
                self.sent_reasoning.push_str(rest);
            }
        }
        if let Some(rest) = missing_end(&self.sent_content, &final_parse.content) {
            if !rest.is_empty() {
                last_changes.push(json!({ "content_delta": rest }));
                self.sent_content.push_str(rest);
            }
        }
        let deltas_match = self.sent_reasoning == final_parse.reasoning
            && self.sent_content == final_parse.content;

        let mut tool_calls = Vec::new();
        for (i, call) in final_parse.calls.iter().enumerate() {
            if i >= self.sent_calls.len() {
                self.announce(i, &call.name, &mut last_changes);
            } else if self.sent_calls[i].name != call.name {
                // After the changes stopped early, the call at this place may be
                // another one than was announced. It gets an id of its own in the
                // FINAL MESSAGE, and no change is sent for it: the contract's
                // changes only ever append, they never replace a call.
                tool_calls.push(json!({
                    "id": (self.new_id)(),
                    "type": "function",
                    "function": { "name": call.name, "arguments": call.arguments }
                }));
                continue;
            }
            if let Some(rest) = missing_end(&self.sent_calls[i].arguments, &call.arguments) {
                let rest = rest.to_string();
                self.fragment(i, &rest, &mut last_changes);
            }
            tool_calls.push(json!({
                "id": self.sent_calls[i].id,
                "type": "function",
                "function": { "name": call.name, "arguments": call.arguments }
            }));
        }

        let message = json!({
            "role": "assistant",
            "content": final_parse.content,
            "reasoning_content": final_parse.reasoning,
            "tool_calls": tool_calls,
            "finish_reason": finish_reason,
            "parse": parse,
            "deltas_match": deltas_match,
        });
        Finished {
            last_changes,
            message,
            parse,
            deltas_match,
        }
    }
}

/// `call_` followed by 24 random characters from [A-Za-z0-9].
pub fn new_call_id() -> String {
    let tail: String = rand::thread_rng()
        .sample_iter(&Alphanumeric)
        .take(24)
        .map(char::from)
        .collect();
    format!("call_{}", tail)
}

fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// For the retry of a tool name written in another case (plan D10a). `declared` are the
/// request's tool names. Returns `(declared, written)` for every spelling found in `raw_reply`
/// that equals a declared name ignoring ASCII case but not exactly, WHEN exactly one declared
/// name matches that spelling ignoring case. A spelling counts only as a whole word: the
/// characters before and after it are not ASCII letters, digits or `_`. No duplicates.
pub fn spellings_in_another_case(raw_reply: &str, declared: &[String]) -> Vec<(String, String)> {
    let raw = raw_reply.as_bytes();
    let mut found: Vec<(String, String)> = Vec::new();
    for name in declared {
        let n = name.len();
        if n == 0 || n > raw.len() {
            continue;
        }
        for start in 0..=raw.len() - n {
            let end = start + n;
            if !raw[start..end].eq_ignore_ascii_case(name.as_bytes()) {
                continue;
            }
            if start > 0 && is_word_byte(raw[start - 1]) {
                continue;
            }
            if end < raw.len() && is_word_byte(raw[end]) {
                continue;
            }
            let written = match raw_reply.get(start..end) {
                Some(w) => w,
                None => continue,
            };
            if written == name {
                continue;
            }
            let matching = declared
                .iter()
                .filter(|d| d.eq_ignore_ascii_case(written))
                .count();
            if matching != 1 {
                continue;
            }
            let pair = (name.clone(), written.to_string());
            if !found.contains(&pair) {
                found.push(pair);
            }
        }
    }
    found
}

/// Put the declared names back after a retry: every call whose name is a `written` spelling
/// gets its `declared` name.
pub fn restore_declared_names(parsed: &mut Parsed, renames: &[(String, String)]) {
    for call in &mut parsed.calls {
        if let Some((declared, _)) = renames.iter().find(|(_, written)| *written == call.name) {
            call.name = declared.clone();
        }
    }
}
