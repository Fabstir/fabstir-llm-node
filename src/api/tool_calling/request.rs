// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1

//! Validation and normalisation of a tool calling `messages` request.
//!
//! The specification is `docs/TOOL-CALLING-WIRE-CONTRACT.md`, sections 3 and 5.
//! This module is pure: it renders nothing, sends nothing on and logs nothing.
//! A refusal names the field in the node's own words and never quotes any
//! content of the request.
//!
//! Depth is counted in containers: the `messages` array (or the `tools` array)
//! is level 1, each message (or tool) object level 2, and so on. A scalar adds
//! no level. The walk is iterative, so no input can exhaust the stack here.

use serde_json::{Map, Value};
use std::collections::HashSet;
use std::io::Write;

pub const CODE_INVALID_REQUEST: &str = "TOOL_CALLING_INVALID_REQUEST";
pub const CODE_IMAGE_TOO_MANY: &str = "IMAGE_INPUT_TOO_MANY";

/// Host limits (contract rule 8 and rule 5). All settable by the host; these are the defaults.
#[derive(Debug, Clone)]
pub struct Limits {
    pub max_tools: usize,
    /// The serialised `tools` array, in bytes.
    pub max_tool_definition_bytes: usize,
    pub max_messages: usize,
    /// JSON nesting anywhere in `messages` or `tools`.
    pub max_depth: usize,
    pub max_id_bytes: usize,
    pub max_images_per_message: usize,
    pub max_images_per_request: usize,
    /// Decoded bytes in total.
    pub max_image_bytes_per_request: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            max_tools: 128,
            max_tool_definition_bytes: 256 * 1024,
            max_messages: 2000,
            max_depth: 64,
            max_id_bytes: 128,
            max_images_per_message: 8,
            max_images_per_request: 16,
            max_image_bytes_per_request: 40_000_000,
        }
    }
}

/// Why a request is refused. `message` names the field and never quotes content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    pub code: &'static str,
    pub field: &'static str,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolChoice {
    Auto,
    None,
}

/// The request's `thinking` value, exactly the five the contract allows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Thinking {
    Enabled,
    Disabled,
    Low,
    Medium,
    High,
}

/// One image of the request and the user message it belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageRef {
    /// Index in the payload's `images` array.
    pub image: usize,
    /// Index in `messages`.
    pub message: usize,
}

/// A validated request, normalised so that every model's template sees the same shapes.
#[derive(Debug, Clone)]
pub struct ToolRequest {
    pub id: String,
    /// OpenAI messages, normalised: `content` always a string ("" for null or absent on an
    /// assistant message); text parts joined with one "\n"; every tool call's
    /// `function.arguments` a string holding a JSON object ("{}" for "" or absent);
    /// `type` set to "function" on each call. Keys the contract does not define are dropped.
    pub messages: Vec<Value>,
    /// The `tools` array, validated and rebuilt with only the keys the contract
    /// defines; empty when absent.
    pub tools: Vec<Value>,
    pub tool_choice: ToolChoice,
    pub parallel_tool_calls: bool,
    pub thinking: Option<Thinking>,
    pub images: Vec<ImageRef>,
}

fn refuse(field: &'static str, message: &str) -> Refusal {
    Refusal {
        code: CODE_INVALID_REQUEST,
        field,
        message: message.to_string(),
    }
}

fn too_many_images(message: &str) -> Refusal {
    Refusal {
        code: CODE_IMAGE_TOO_MANY,
        field: "images",
        message: message.to_string(),
    }
}

/// A key's value, with `null` treated as absent.
fn get<'a>(obj: &'a Map<String, Value>, key: &str) -> Option<&'a Value> {
    match obj.get(key) {
        None | Some(Value::Null) => None,
        Some(v) => Some(v),
    }
}

/// True when the decrypted payload takes the new path: it has the key `messages` or the key `tools`.
///
/// `"messages": null` counts as absent, and an empty or null `tools` beside a
/// `prompt` leaves the request an ordinary prompt: a client that always writes
/// `"tools": []` on a plain prompt keeps the `prompt` path, on every host.
pub fn is_messages_request(payload: &Value) -> bool {
    let Some(object) = payload.as_object() else {
        return false;
    };
    let present = |key: &str| object.get(key).is_some_and(|v| !v.is_null());
    if present("messages") {
        return true;
    }
    match object.get("tools") {
        None => false,
        // Empty or null beside a `prompt`: an ordinary prompt. With NO prompt the
        // payload goes to this path and is refused by name; on the `prompt` path
        // its own JSON text would be taken as the prompt, answered and billed.
        Some(Value::Null) => !present("prompt"),
        Some(Value::Array(tools)) if tools.is_empty() => !present("prompt"),
        // A non-empty list, or not a list at all (refused by name here).
        Some(_) => true,
    }
}

/// Validate. `outer` is the plaintext `encrypted_message` frame (it holds `id`, and may hold
/// the search fields); `payload` is the decrypted payload object.
pub fn validate(outer: &Value, payload: &Value, limits: &Limits) -> Result<ToolRequest, Refusal> {
    validate_as(outer, payload, limits, Kind::Turn)
}

/// Validate a summary request (plan CS1, D6; contract section 3a): a `messages`
/// request whose payload carries `"history_compaction": {"summary": true}`. As
/// [`validate`], with four differences: that object is taken in the PAYLOAD
/// (on the outer frame, and any other value, it is refused as rule 7 says);
/// the last message may have any role; at least one message is not `system`;
/// and `tools` or `images` that hold anything are refused, by name, after the
/// frame `id` and rule 7 and before the conversation, the tools or the images
/// are read (the host cannot honour them here and drops no content silently). The conversation comes back as [`validate`]
/// gives it.
pub fn validate_summary(
    outer: &Value,
    payload: &Value,
    limits: &Limits,
) -> Result<ToolRequest, Refusal> {
    validate_as(outer, payload, limits, Kind::Summary)
}

/// Which entry a request came in by.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Turn,
    Summary,
}

fn validate_as(
    outer: &Value,
    payload: &Value,
    limits: &Limits,
    kind: Kind,
) -> Result<ToolRequest, Refusal> {
    // Cheap structural checks first.
    let p = payload
        .as_object()
        .ok_or_else(|| refuse("payload", "The payload must be a JSON object."))?;

    let has_messages = get(p, "messages").is_some();
    if has_messages && get(p, "prompt").is_some() {
        return Err(refuse(
            "prompt",
            "The request carries both prompt and messages; send one or the other.",
        ));
    }
    if !has_messages && get(p, "tools").is_some() {
        return Err(refuse(
            "tools",
            "The field tools is only taken together with messages.",
        ));
    }

    let id = check_id(outer, limits)?;
    check_other_features(outer)?;
    if kind == Kind::Summary {
        check_summary_payload(p)?;
    } else {
        check_other_features(payload)?;
    }

    let tool_choice = match get(p, "tool_choice") {
        None => ToolChoice::Auto,
        Some(Value::String(s)) if s == "auto" => ToolChoice::Auto,
        Some(Value::String(s)) if s == "none" => ToolChoice::None,
        Some(_) => {
            return Err(refuse(
                "tool_choice",
                "The field tool_choice must be \"auto\" or \"none\" in version 1.",
            ))
        }
    };
    let parallel_tool_calls = match get(p, "parallel_tool_calls") {
        None => true,
        Some(Value::Bool(b)) => *b,
        Some(_) => {
            return Err(refuse(
                "parallel_tool_calls",
                "The field parallel_tool_calls must be a boolean.",
            ))
        }
    };
    // The payload's value, else the outer frame's: where the `prompt` path reads it.
    let thinking =
        match get(p, "thinking").or_else(|| outer.as_object().and_then(|o| get(o, "thinking"))) {
            None => None,
            Some(Value::String(s)) => Some(match s.as_str() {
                "enabled" => Thinking::Enabled,
                "disabled" => Thinking::Disabled,
                "low" => Thinking::Low,
                "medium" => Thinking::Medium,
                "high" => Thinking::High,
                _ => {
                    return Err(refuse(
                        "thinking",
                        "The value of thinking is not one the node takes.",
                    ))
                }
            }),
            Some(_) => {
                return Err(refuse(
                    "thinking",
                    "The value of thinking is not one the node takes.",
                ))
            }
        };

    // Sizes of the two arrays (limits) before any deep walk.
    let messages = match get(p, "messages") {
        Some(Value::Array(a)) if !a.is_empty() => a,
        _ => {
            return Err(refuse(
                "messages",
                "The field messages must be a non-empty array.",
            ))
        }
    };
    if messages.len() > limits.max_messages {
        return Err(refuse(
            "messages",
            "The request has more messages than this host takes.",
        ));
    }
    let tools: &[Value] = match get(p, "tools") {
        None => &[],
        Some(Value::Array(a)) => a,
        Some(_) => return Err(refuse("tools", "The field tools must be an array.")),
    };
    if tools.len() > limits.max_tools {
        return Err(refuse(
            "tools",
            "The request has more tools than this host takes.",
        ));
    }

    // Depth, iteratively, before anything that walks or serialises deep content.
    if exceeds_depth(get(p, "messages"), limits.max_depth) {
        return Err(refuse(
            "messages",
            "The messages are nested deeper than this host takes.",
        ));
    }
    if exceeds_depth(get(p, "tools"), limits.max_depth) {
        return Err(refuse(
            "tools",
            "The tools are nested deeper than this host takes.",
        ));
    }
    if let Some(t) = get(p, "tools") {
        if serialised_len_exceeds(t, limits.max_tool_definition_bytes) {
            return Err(refuse(
                "tools",
                "The tool definitions are larger than this host takes.",
            ));
        }
    }
    let tools = check_tools(tools)?;

    let normalised = check_messages(messages, limits, kind)?;
    // The images come LAST: a conversation that breaks a rule is refused for
    // that rule whatever its images are (contract rule 5).
    let image_entries = check_image_totals(p, limits)?;
    let images = place_images(image_entries, messages, limits)?;

    Ok(ToolRequest {
        id,
        messages: normalised,
        tools,
        tool_choice,
        parallel_tool_calls,
        thinking,
        images,
    })
}

fn check_id(outer: &Value, limits: &Limits) -> Result<String, Refusal> {
    match outer.get("id") {
        Some(Value::String(s)) if !s.is_empty() && s.len() <= limits.max_id_bytes => Ok(s.clone()),
        _ => Err(refuse(
            "id",
            "A messages request needs a frame id that is a string of 1 to 128 bytes.",
        )),
    }
}

/// Contract rule 7: fields of other features are refused when they ask for something.
fn check_other_features(v: &Value) -> Result<(), Refusal> {
    match v.as_object() {
        Some(o) => check_other_fields(o, true),
        None => Ok(()),
    }
}

/// Rule 7 over one object; `history_compaction` is left to the caller when
/// `compaction` is false (a summary request's payload, which checks it itself).
fn check_other_fields(o: &Map<String, Value>, compaction: bool) -> Result<(), Refusal> {
    if let Some(Value::Bool(true)) = o.get("web_search") {
        return Err(refuse(
            "web_search",
            "Web search cannot be asked for on a messages request.",
        ));
    }
    if let Some(Value::Array(a)) = o.get("search_queries") {
        if !a.is_empty() {
            return Err(refuse(
                "search_queries",
                "Search queries cannot be sent on a messages request.",
            ));
        }
    }
    match o.get("history_compaction").filter(|_| compaction) {
        Some(Value::Bool(true)) | Some(Value::Object(_)) => {
            return Err(refuse(
                "history_compaction",
                "History compaction cannot be asked for on a messages request.",
            ))
        }
        _ => {}
    }
    let media_set = match o.get("mediaFormats") {
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(m)) => !m.is_empty(),
        Some(Value::String(s)) => !s.is_empty(),
        _ => false,
    };
    if media_set {
        return Err(refuse(
            "mediaFormats",
            "Media formats cannot be asked for on a messages request.",
        ));
    }
    Ok(())
}

/// A summary request's payload (plan CS1, D6): rule 7 with the one exception,
/// and nothing that this path cannot honour.
fn check_summary_payload(p: &Map<String, Value>) -> Result<(), Refusal> {
    match p.get("history_compaction") {
        Some(Value::Object(o)) if o.len() == 1 && o.get("summary") == Some(&Value::Bool(true)) => {}
        _ => {
            return Err(refuse(
                "history_compaction",
                "A summary request carries history_compaction exactly as {\"summary\": true}.",
            ))
        }
    }
    check_other_fields(p, false)?;
    if let Some(Value::Array(tools)) = get(p, "tools") {
        if !tools.is_empty() {
            return Err(refuse(
                "tools",
                "Tools cannot be sent on a summary request.",
            ));
        }
    }
    match get(p, "images") {
        None => {}
        Some(Value::Array(images)) if images.is_empty() => {}
        Some(_) => {
            return Err(refuse(
                "images",
                "Images cannot be sent on a summary request.",
            ))
        }
    }
    Ok(())
}

/// True when `root` holds containers nested deeper than `max`. Iterative.
fn exceeds_depth(root: Option<&Value>, max: usize) -> bool {
    let mut stack: Vec<(&Value, usize)> = Vec::new();
    if let Some(v) = root {
        stack.push((v, 1));
    }
    while let Some((v, d)) = stack.pop() {
        let children: Box<dyn Iterator<Item = &Value>> = match v {
            Value::Array(a) => Box::new(a.iter()),
            Value::Object(m) => Box::new(m.values()),
            _ => continue,
        };
        if d > max {
            return true;
        }
        for c in children {
            if c.is_array() || c.is_object() {
                stack.push((c, d + 1));
            }
        }
    }
    false
}

/// Counts serialised bytes and stops as soon as the limit is passed.
struct Counter {
    n: usize,
    max: usize,
}

impl Write for Counter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.n += buf.len();
        if self.n > self.max {
            return Err(std::io::Error::other("over"));
        }
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Call only after the depth check: serialising recurses.
fn serialised_len_exceeds(v: &Value, max: usize) -> bool {
    let mut c = Counter { n: 0, max };
    serde_json::to_writer(&mut c, v).is_err()
}

/// Checks the tools and rebuilds each with ONLY the keys the contract defines
/// (`type`, and in `function`: `name`, `description`, `parameters`). Templates print
/// a whole tool object as JSON, so a key the node does not know would reach the
/// prompt without passing the caller-text rule.
fn check_tools(tools: &[Value]) -> Result<Vec<Value>, Refusal> {
    let mut names: HashSet<&str> = HashSet::new();
    let mut out = Vec::with_capacity(tools.len());
    for t in tools {
        let t = t
            .as_object()
            .ok_or_else(|| refuse("tools[]", "Each tool must be an object."))?;
        if t.get("type").and_then(Value::as_str) != Some("function") {
            return Err(refuse(
                "tools[].type",
                "Each tool must have the type \"function\".",
            ));
        }
        let f = t
            .get("function")
            .and_then(Value::as_object)
            .ok_or_else(|| {
                refuse(
                    "tools[].function",
                    "Each tool must carry a function object.",
                )
            })?;
        let name = match f.get("name") {
            Some(Value::String(s)) if !s.is_empty() => s.as_str(),
            _ => {
                return Err(refuse(
                    "tools[].function.name",
                    "Each tool must have a non-empty name.",
                ))
            }
        };
        if !names.insert(name) {
            return Err(refuse(
                "tools[].function.name",
                "Two tools have the same name.",
            ));
        }
        match get(f, "description") {
            None | Some(Value::String(_)) => {}
            Some(_) => {
                return Err(refuse(
                    "tools[].function.description",
                    "A tool description must be a string.",
                ))
            }
        }
        match get(f, "parameters") {
            None | Some(Value::Object(_)) => {}
            Some(_) => {
                return Err(refuse(
                    "tools[].function.parameters",
                    "Tool parameters must be a JSON Schema object.",
                ))
            }
        }
        if has_outside_ref(f) {
            return Err(refuse(
                "tools[].function.parameters",
                "A $ref in a tool schema must point inside that schema.",
            ));
        }
        let mut function = Map::new();
        function.insert("name".to_string(), Value::String(name.to_string()));
        if let Some(description) = get(f, "description") {
            function.insert("description".to_string(), description.clone());
        }
        if let Some(parameters) = get(f, "parameters") {
            function.insert("parameters".to_string(), parameters.clone());
        }
        let mut tool = Map::new();
        tool.insert("type".to_string(), Value::String("function".to_string()));
        tool.insert("function".to_string(), Value::Object(function));
        out.push(Value::Object(tool));
    }
    Ok(out)
}

/// True when any string under a `$ref` key does not start with `#`. Iterative.
fn has_outside_ref(root: &Map<String, Value>) -> bool {
    let mut stack: Vec<&Map<String, Value>> = vec![root];
    let mut arrays: Vec<&Vec<Value>> = Vec::new();
    loop {
        if let Some(m) = stack.pop() {
            for (k, v) in m {
                if k == "$ref" {
                    if let Value::String(s) = v {
                        if !s.starts_with('#') {
                            return true;
                        }
                    }
                }
                match v {
                    Value::Object(o) => stack.push(o),
                    Value::Array(a) => arrays.push(a),
                    _ => {}
                }
            }
        } else if let Some(a) = arrays.pop() {
            for v in a {
                match v {
                    Value::Object(o) => stack.push(o),
                    Value::Array(x) => arrays.push(x),
                    _ => {}
                }
            }
        } else {
            return false;
        }
    }
}

/// `content` as one string, or `None` when it is null or absent.
fn content_text(m: &Map<String, Value>) -> Result<Option<String>, Refusal> {
    match get(m, "content") {
        None => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(Value::Array(parts)) => {
            let mut texts: Vec<&str> = Vec::with_capacity(parts.len());
            for part in parts {
                let po = part.as_object();
                let is_text =
                    po.and_then(|o| o.get("type")).and_then(Value::as_str) == Some("text");
                match (is_text, po.and_then(|o| o.get("text"))) {
                    (true, Some(Value::String(t))) => texts.push(t),
                    _ => {
                        return Err(refuse(
                            "messages[].content",
                            "Each content part must be a text part with a string text.",
                        ))
                    }
                }
            }
            Ok(Some(texts.join("\n")))
        }
        Some(_) => Err(refuse(
            "messages[].content",
            "Message content must be a string or an array of text parts.",
        )),
    }
}

fn check_messages(messages: &[Value], limits: &Limits, kind: Kind) -> Result<Vec<Value>, Refusal> {
    let mut out = Vec::with_capacity(messages.len());
    let mut call_ids: HashSet<&str> = HashSet::new();
    let mut answered: HashSet<&str> = HashSet::new();
    for (i, m) in messages.iter().enumerate() {
        let m = m
            .as_object()
            .ok_or_else(|| refuse("messages[]", "Each message must be an object."))?;
        let role = m.get("role").and_then(Value::as_str).unwrap_or("");
        let content = content_text(m);
        let mut n = Map::new();
        match role {
            "system" => {
                if i != 0 {
                    return Err(refuse(
                        "messages[].role",
                        "A system message may only be the first message, and only one is taken.",
                    ));
                }
            }
            "user" | "tool" | "assistant" => {}
            _ => {
                return Err(refuse(
                    "messages[].role",
                    "A message has a role the node does not take.",
                ))
            }
        }
        n.insert("role".into(), Value::String(role.to_string()));
        let text = match (content?, role) {
            (Some(t), _) => t,
            (None, "assistant") => String::new(),
            (None, _) => {
                return Err(refuse(
                    "messages[].content",
                    "This message needs content as a string or text parts.",
                ))
            }
        };
        n.insert("content".into(), Value::String(text));
        if role == "assistant" {
            match get(m, "reasoning_content") {
                None => {}
                Some(Value::String(s)) => {
                    n.insert("reasoning_content".into(), Value::String(s.clone()));
                }
                Some(_) => {
                    return Err(refuse(
                        "messages[].reasoning_content",
                        "The field reasoning_content must be a string.",
                    ))
                }
            }
            match get(m, "tool_calls") {
                None => {}
                Some(Value::Array(calls)) => {
                    let mut norm = Vec::with_capacity(calls.len());
                    for c in calls {
                        norm.push(check_call(c, &mut call_ids, limits)?);
                    }
                    n.insert("tool_calls".into(), Value::Array(norm));
                }
                Some(_) => {
                    return Err(refuse(
                        "messages[].tool_calls",
                        "The field tool_calls must be an array.",
                    ))
                }
            }
        }
        if role == "tool" {
            let tid = match m.get("tool_call_id") {
                Some(Value::String(s)) => s.as_str(),
                _ => {
                    return Err(refuse(
                        "messages[].tool_call_id",
                        "A tool message needs a tool_call_id string.",
                    ))
                }
            };
            if !call_ids.contains(tid) {
                return Err(refuse(
                    "messages[].tool_call_id",
                    "A tool message answers no call of an earlier assistant message.",
                ));
            }
            if !answered.insert(tid) {
                return Err(refuse(
                    "messages[].tool_call_id",
                    "A tool call is answered more than once.",
                ));
            }
            n.insert("tool_call_id".into(), Value::String(tid.to_string()));
        }
        out.push(Value::Object(n));
    }
    if kind == Kind::Summary {
        // A user compacts after the assistant has answered: any role may come
        // last. Something other than the system message must be there.
        if !out.iter().any(|m| m["role"] != "system") {
            return Err(refuse(
                "messages",
                "A summary request needs a message that is not the system message.",
            ));
        }
        return Ok(out);
    }
    let last = out.last().and_then(|m| m["role"].as_str()).unwrap_or("");
    if last != "user" && last != "tool" {
        return Err(refuse(
            "messages",
            "The last message must be a user or a tool message.",
        ));
    }
    Ok(out)
}

fn check_call<'a>(
    c: &'a Value,
    call_ids: &mut HashSet<&'a str>,
    limits: &Limits,
) -> Result<Value, Refusal> {
    let c = c.as_object().ok_or_else(|| {
        refuse(
            "messages[].tool_calls[]",
            "Each tool call must be an object.",
        )
    })?;
    let id = match c.get("id") {
        Some(Value::String(s)) if !s.is_empty() && s.len() <= limits.max_id_bytes => s.as_str(),
        _ => {
            return Err(refuse(
                "messages[].tool_calls[].id",
                "Each tool call needs an id that is a string of 1 to 128 bytes.",
            ))
        }
    };
    match get(c, "type") {
        None => {}
        Some(Value::String(s)) if s == "function" => {}
        Some(_) => {
            return Err(refuse(
                "messages[].tool_calls[].type",
                "A tool call's type must be \"function\".",
            ))
        }
    }
    let f = c
        .get("function")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            refuse(
                "messages[].tool_calls[].function",
                "Each tool call must carry a function object.",
            )
        })?;
    let name = match f.get("name") {
        Some(Value::String(s)) if !s.is_empty() => s.clone(),
        _ => {
            return Err(refuse(
                "messages[].tool_calls[].function.name",
                "Each tool call needs a non-empty name.",
            ))
        }
    };
    let arguments = match get(f, "arguments") {
        None => "{}".to_string(),
        Some(Value::String(s)) if s.is_empty() => "{}".to_string(),
        Some(Value::String(s)) => match serde_json::from_str::<Value>(s) {
            Ok(v @ Value::Object(_)) => {
                // The depth limit holds inside the arguments too (contract rule 8):
                // they are rendered and marked like everything else.
                if exceeds_depth(Some(&v), limits.max_depth) {
                    return Err(refuse(
                        "messages[].tool_calls[].function.arguments",
                        "A tool call's arguments are nested deeper than this host takes.",
                    ));
                }
                v.to_string()
            }
            _ => {
                return Err(refuse(
                    "messages[].tool_calls[].function.arguments",
                    "A tool call's arguments must be a string holding a JSON object.",
                ))
            }
        },
        Some(_) => {
            return Err(refuse(
                "messages[].tool_calls[].function.arguments",
                "A tool call's arguments must be a string holding a JSON object.",
            ))
        }
    };
    if !call_ids.insert(id) {
        return Err(refuse(
            "messages[].tool_calls[].id",
            "Two tool calls of the conversation have the same id.",
        ));
    }
    let mut func = Map::new();
    func.insert("name".into(), Value::String(name));
    func.insert("arguments".into(), Value::String(arguments));
    let mut n = Map::new();
    n.insert("id".into(), Value::String(id.to_string()));
    n.insert("type".into(), Value::String("function".into()));
    n.insert("function".into(), Value::Object(func));
    Ok(Value::Object(n))
}

/// Decoded size from the base64 length, without decoding.
fn decoded_len(b64: &str) -> usize {
    let s = b64.trim_end();
    let pad = s.bytes().rev().take(2).filter(|&b| b == b'=').count();
    let n = s.len();
    (n / 4 * 3 + n % 4 * 3 / 4).saturating_sub(pad)
}

/// One image entry: its own index and its optional `message` index.
type ImageEntry = (usize, Option<usize>);

fn check_image_totals(p: &Map<String, Value>, limits: &Limits) -> Result<Vec<ImageEntry>, Refusal> {
    let images = match get(p, "images") {
        None => return Ok(Vec::new()),
        Some(Value::Array(a)) => a,
        Some(_) => return Err(refuse("images", "The field images must be an array.")),
    };
    if images.len() > limits.max_images_per_request {
        return Err(too_many_images(
            "The request has more images than this host takes.",
        ));
    }
    let mut total: usize = 0;
    let mut out = Vec::with_capacity(images.len());
    for (k, e) in images.iter().enumerate() {
        let o = e
            .as_object()
            .ok_or_else(|| refuse("images[]", "Each image must be an object."))?;
        let data = match o.get("data") {
            Some(Value::String(s)) => s,
            _ => {
                return Err(refuse(
                    "images[].data",
                    "Each image needs base64 data as a string.",
                ))
            }
        };
        if !matches!(o.get("format"), Some(Value::String(_))) {
            return Err(refuse(
                "images[].format",
                "Each image needs a format string.",
            ));
        }
        let msg = match get(o, "message") {
            None => None,
            Some(v) => match v.as_u64() {
                Some(n) => Some(usize::try_from(n).unwrap_or(usize::MAX)),
                None => {
                    return Err(refuse(
                        "images[].message",
                        "An image's message index must be a non-negative integer.",
                    ))
                }
            },
        };
        total = total.saturating_add(decoded_len(data));
        out.push((k, msg));
    }
    if total > limits.max_image_bytes_per_request {
        return Err(too_many_images(
            "The images of the request are larger than this host takes.",
        ));
    }
    Ok(out)
}

fn place_images(
    entries: Vec<ImageEntry>,
    messages: &[Value],
    limits: &Limits,
) -> Result<Vec<ImageRef>, Refusal> {
    if entries.is_empty() {
        return Ok(Vec::new());
    }
    let is_user = |i: usize| {
        messages
            .get(i)
            .and_then(|m| m.get("role"))
            .and_then(Value::as_str)
            == Some("user")
    };
    let last_user = (0..messages.len()).rev().find(|&i| is_user(i));
    let mut per_message: std::collections::HashMap<usize, usize> = Default::default();
    let mut out = Vec::with_capacity(entries.len());
    for (k, msg) in entries {
        let target = match msg {
            Some(i) if is_user(i) => i,
            Some(_) => {
                return Err(refuse(
                    "images[].message",
                    "An image's message index is not that of a user message.",
                ))
            }
            None => last_user
                .ok_or_else(|| refuse("images", "An image has no user message to belong to."))?,
        };
        let count = per_message.entry(target).or_insert(0);
        *count += 1;
        if *count > limits.max_images_per_message {
            return Err(too_many_images(
                "A user message has more images than this host takes.",
            ));
        }
        out.push(ImageRef {
            image: k,
            message: target,
        });
    }
    Ok(out)
}
