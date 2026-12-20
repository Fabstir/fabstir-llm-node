// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1

//! What the node knows about the loaded chat model for tool calling (plan TC1:
//! D4, D7, D8, D9): its templates, its protected tokens, the check it must pass
//! at load, and how a validated request becomes prompt segments.
//!
//! Nothing here names a model or a template family. Everything comes from the
//! loaded GGUF: the template through llama.cpp's `common/chat`
//! (`llama_cpp_2::chat`), the protected tokens from the vocabulary's attributes.

use std::sync::Mutex;

use llama_cpp_2::chat::{ChatError, ChatFinish, ChatSession, ChatTemplates};
use llama_cpp_2::model::LlamaModel;
use llama_cpp_2::token::LlamaToken;
use llama_cpp_2::token_type::LlamaTokenAttr;
use llama_cpp_2::vocab::LlamaVocab;
use serde_json::{json, Value};

use super::caller_text::{self, Kind, Protected, Segment};
use super::request::{Thinking, ToolChoice, ToolRequest};

/// The step of the load check that failed (plan D4). The log shows the number only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckFailure {
    /// 0: the check could not start. The vocabulary-only copy of the model file
    /// did not load, or it is not the served model's vocabulary and template.
    VocabularyCopy,
    /// 1: the GGUF has no chat template of its own.
    NoTemplate,
    /// 2: the template does not support tools, or a probe render with a tool raised.
    NoTools,
    /// 3: a call written by the template is not read back, token by token with ids.
    RoundTrip,
    /// 4: the template's end of turn is not an end-of-generation token, or it needs a stop string.
    CannotStop,
    /// 5: text from a caller can become a protected token on this vocabulary.
    CallerText,
}

impl CheckFailure {
    pub fn step(self) -> u8 {
        match self {
            CheckFailure::VocabularyCopy => 0,
            CheckFailure::NoTemplate => 1,
            CheckFailure::NoTools => 2,
            CheckFailure::RoundTrip => 3,
            CheckFailure::CannotStop => 4,
            CheckFailure::CallerText => 5,
        }
    }
}

/// Why a turn could not be rendered. Categories only: no text from llama.cpp.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RenderError {
    /// The model's template rejects the request (plan section 4).
    TemplateRejected,
    /// A placeholder did not come back whole: the caller-text rule cannot be kept (D8).
    CallerTextRule,
    /// Anything else inside the interface.
    Internal,
}

/// A request rendered and cut for the tokeniser (plan D8).
#[derive(Debug, Clone)]
pub struct Rendered {
    pub segments: Vec<Segment>,
    /// Where the request's images go (plan D13), one entry per image in the
    /// order the prompt shows them: the index of the segment the image comes
    /// BEFORE. Never `segments.len()`: a prompt ends with text. An image is its
    /// own part of the prompt, so no token spans it.
    pub image_breaks: Vec<usize>,
    /// The payload's `images` indexes in that same order (by user message, then
    /// as the array has them).
    pub image_order: Vec<usize>,
    /// What the template writes to open the model's reply.
    pub generation_prompt: String,
    /// The think opener the stream puts in front of the first piece, when the
    /// generation prompt ends inside an opened think block (plan D9).
    pub think_opener: Option<String>,
}

impl Rendered {
    /// The prompt as the node built it: what `input_hash` covers.
    pub fn prompt(&self) -> String {
        self.segments.iter().map(|s| s.text.as_str()).collect()
    }

    /// The prompt with `marker` where each image goes: the form the proof's
    /// committed bytes are made from on a turn with images.
    pub fn prompt_with_images(&self, marker: &str) -> String {
        let mut out = String::new();
        let mut next = 0;
        for (i, segment) in self.segments.iter().enumerate() {
            while self.image_breaks.get(next) == Some(&i) {
                out.push_str(marker);
                next += 1;
            }
            out.push_str(&segment.text);
        }
        out
    }
}

/// The loaded chat model, checked for tool calling.
pub struct ToolCallingModel {
    // `ChatTemplates` is not `Sync`: renders are serialised.
    templates: Mutex<ChatTemplates>,
    protected: Protected,
    protected_strings: Vec<String>,
    /// How many of `protected_strings`, from the front, are user-defined.
    user_defined: usize,
    effort_levels: Vec<String>,
    /// A vocabulary-only copy of the model, owned here ([`load_owned`](Self::load_owned)).
    /// The engine holds its models mutex for a whole generation, so anything on
    /// the request path that needed the engine's model would queue behind other
    /// sessions with the connection not being read (review, 5 December). With
    /// this copy the parse session and the token count need no engine lock.
    own: Option<LlamaModel>,
    /// TL1 (plan 3.2): which thinking values a `messages` turn tells apart on this
    /// template. Index 0 = no value, 1 to 5 = disabled, low, medium, high, enabled;
    /// each entry the class number of that value. `None`: not known.
    thinking_groups: Option<[u8; 6]>,
}

/// Efforts from weakest to strongest, as llama.cpp names them.
const EFFORT_ORDER: [&str; 7] = ["none", "minimal", "low", "medium", "high", "xhigh", "max"];

fn effort_rank(level: &str) -> usize {
    EFFORT_ORDER
        .iter()
        .position(|l| *l == level)
        .unwrap_or(EFFORT_ORDER.len())
}

/// The template arguments for a request's thinking mode (plan D7): one rule,
/// driven by the levels the template itself lists. Returns `(enable_thinking, effort)`.
pub fn thinking_arguments(thinking: Option<Thinking>, levels: &[String]) -> (bool, Option<String>) {
    let real: Vec<&String> = levels
        .iter()
        .filter(|l| l.as_str() != "none" && l.as_str() != "off")
        .collect();
    match thinking {
        Some(Thinking::Disabled) => (false, None),
        Some(Thinking::Low) => (
            true,
            real.iter()
                .min_by_key(|l| effort_rank(l))
                .map(|l| (*l).clone()),
        ),
        Some(Thinking::High) => (
            true,
            real.iter()
                .max_by_key(|l| effort_rank(l))
                .map(|l| (*l).clone()),
        ),
        Some(Thinking::Medium) | Some(Thinking::Enabled) | None => (
            true,
            real.iter()
                .find(|l| l.as_str() == "medium")
                .map(|l| (*l).clone()),
        ),
    }
}

/// The vocabulary's protected tokens (plan D8): every token with the control or
/// the user-defined attribute, with the kind the tokeniser treats it as.
///
/// This is the tokeniser's own set of special tokens (llama.cpp's special-token
/// cache: control, user-defined and unknown). A control or an unknown token is
/// matched only when special-token parsing is on (kind `Control` here); a
/// user-defined one always. Each token is protected under its piece AND under
/// its raw text when the two differ, because the tokeniser matches the raw text.
pub fn protected_from_vocab(vocab: &LlamaVocab<'_>) -> Vec<(String, Kind)> {
    let mut out: Vec<(String, Kind)> = Vec::new();
    let mut add = |text: String, kind: Kind| {
        if !text.is_empty() && !out.iter().any(|(t, k)| *t == text && *k == kind) {
            out.push((text, kind));
        }
    };
    for token in vocab.tokens() {
        let Some(kind) = protected_kind(vocab, token) else {
            continue;
        };
        if let Ok(piece) = String::from_utf8(vocab.token_to_piece(token, true, None)) {
            add(piece, kind);
        }
        if let Some(raw) = vocab.text(token).and_then(|t| t.to_str().ok()) {
            add(raw.to_string(), kind);
        }
    }
    out
}

/// Whether two loaded models have the same vocabulary and chat template: the
/// same number of tokens, every token's text and attributes, and the template's
/// text. What a vocabulary-only copy must share with the model it stands for.
pub fn same_vocabulary(a: &LlamaModel, b: &LlamaModel) -> bool {
    const TEMPLATE: &str = "tokenizer.chat_template";
    if a.n_vocab() != b.n_vocab() {
        return false;
    }
    if a.meta_val_str(TEMPLATE).ok() != b.meta_val_str(TEMPLATE).ok() {
        return false;
    }
    let (va, vb) = (a.vocab(), b.vocab());
    va.tokens()
        .all(|token| va.text(token) == vb.text(token) && va.attr(token) == vb.attr(token))
}

fn protected_kind(vocab: &LlamaVocab<'_>, token: LlamaToken) -> Option<Kind> {
    let attrs = vocab.attr(token);
    if attrs.contains(LlamaTokenAttr::UserDefined) {
        Some(Kind::UserDefined)
    } else if attrs.contains(LlamaTokenAttr::Control) || attrs.contains(LlamaTokenAttr::Unknown) {
        Some(Kind::Control)
    } else {
        None
    }
}

fn is_protected_token(vocab: &LlamaVocab<'_>, token: LlamaToken) -> bool {
    protected_kind(vocab, token).is_some()
}

/// The think opener of a generation prompt: the text from its last thinking
/// start tag, when no end tag follows it.
pub fn think_opener(
    generation_prompt: &str,
    start_tag: &str,
    end_tags: &[String],
) -> Option<String> {
    if start_tag.is_empty() {
        return None;
    }
    let at = generation_prompt.rfind(start_tag)?;
    let after = &generation_prompt[at + start_tag.len()..];
    if end_tags
        .iter()
        .any(|end| !end.trim().is_empty() && after.contains(end.trim()))
    {
        return None;
    }
    Some(generation_prompt[at..].to_string())
}

/// What stands for image `k` in a user message while the template renders it.
fn image_placeholder(nonce: &str, k: usize) -> String {
    format!("{nonce}x{k}x")
}

/// Take the image placeholders out of the rendered segments and say where each
/// image goes (plan D13). Every placeholder must have come back exactly once,
/// in order, whole and inside the node's own text (a segment with
/// `parse_special`), with text before the first and after the last one.
/// `None` otherwise: the template did not carry the user message through as
/// written.
pub fn place_images(
    segments: Vec<Segment>,
    nonce: &str,
    count: usize,
) -> Option<(Vec<Segment>, Vec<usize>)> {
    let joined: String = segments.iter().map(|s| s.text.as_str()).collect();
    let mut ranges = Vec::with_capacity(count);
    let mut from = 0;
    for k in 0..count {
        let placeholder = image_placeholder(nonce, k);
        let at = joined[from..].find(&placeholder)? + from;
        ranges.push(at..at + placeholder.len());
        from = at + placeholder.len();
    }
    if joined.matches(nonce).count() != count {
        return None;
    }
    let mut out: Vec<Segment> = Vec::with_capacity(segments.len() + count);
    let mut breaks = Vec::with_capacity(count);
    let (mut offset, mut next) = (0usize, 0usize);
    for segment in segments {
        let (start, end) = (offset, offset + segment.text.len());
        offset = end;
        let mut cursor = start;
        while next < ranges.len() && ranges[next].start < end {
            let range = ranges[next].clone();
            if range.start < cursor || range.end > end || !segment.parse_special {
                return None;
            }
            if range.start > cursor {
                out.push(Segment {
                    text: segment.text[cursor - start..range.start - start].to_string(),
                    parse_special: segment.parse_special,
                });
            }
            breaks.push(out.len());
            cursor = range.end;
            next += 1;
        }
        if cursor < end {
            out.push(Segment {
                text: segment.text[cursor - start..].to_string(),
                parse_special: segment.parse_special,
            });
        }
    }
    // Text after the last image (the first sampled token needs it), and text
    // before the first: a prompt that began with an image would get its BOS
    // behind the image.
    if next != count
        || breaks.last().is_some_and(|&last| last >= out.len())
        || breaks.first() == Some(&0)
    {
        return None;
    }
    Some((out, breaks))
}

/// The request's images in the order the prompt shows them: by user message,
/// then as the payload's array has them. `(index in images, index in messages)`.
pub fn images_in_render_order(images: &[super::request::ImageRef]) -> Vec<(usize, usize)> {
    let mut order: Vec<(usize, usize)> = images.iter().map(|i| (i.image, i.message)).collect();
    order.sort_by_key(|&(image, message)| (message, image));
    order
}

fn random_nonce() -> String {
    use rand::Rng;
    let mut rng = rand::thread_rng();
    (0..20)
        .map(|_| char::from(b'a' + rng.gen_range(0..26u8)))
        .collect()
}

fn interface_request(
    messages: &[Value],
    tools: &[Value],
    tool_choice: ToolChoice,
    parallel_tool_calls: bool,
    enable_thinking: bool,
    effort: Option<&str>,
    add_generation_prompt: bool,
) -> String {
    let mut request = json!({
        "messages": messages,
        "parallel_tool_calls": parallel_tool_calls,
        "enable_thinking": enable_thinking,
        "add_generation_prompt": add_generation_prompt,
    });
    if !tools.is_empty() {
        request["tools"] = Value::Array(tools.to_vec());
        request["tool_choice"] = json!(match tool_choice {
            ToolChoice::Auto => "auto",
            ToolChoice::None => "none",
        });
    }
    if let Some(effort) = effort {
        request["chat_template_kwargs"] = json!({ "reasoning_effort": effort });
    }
    request.to_string()
}

fn render_error(error: ChatError) -> RenderError {
    match error {
        ChatError::TemplateRaised | ChatError::BadRequest => RenderError::TemplateRejected,
        _ => RenderError::Internal,
    }
}

impl ToolCallingModel {
    /// The levels of effort the template lists, as run.
    pub fn effort_levels(&self) -> &[String] {
        &self.effort_levels
    }

    /// TL1 (plan 3.2): which thinking values a `messages` turn tells apart, worked
    /// out at load ([`load_with_template`](Self::load_with_template)). Index 0 = no
    /// value, 1 to 5 = disabled, low, medium, high, enabled; each entry the class
    /// number of that value. `None` when it could not be worked out.
    pub fn thinking_groups(&self) -> Option<[u8; 6]> {
        self.thinking_groups
    }

    /// Work out [`thinking_groups`](Self::thinking_groups) (plan 3.2): two probe
    /// requests (one user message and no tools; the same with the load check's
    /// own tool) rendered with no value and with each of the five values. Two
    /// values are the same only when both rendered prompts, their think openers
    /// AND the template arguments `thinking_arguments` gives are the same: the
    /// reply's reader (`session_request`) is built from those arguments too. The
    /// no-value render is repeated at the end; a difference, or a render error for
    /// any value, leaves the answer unknown. Never fails the load.
    fn work_out_thinking_groups(&self) -> Option<[u8; 6]> {
        let request = |tools: Vec<Value>| ToolRequest {
            id: "thinking-levels-probe".to_string(),
            messages: vec![
                json!({"role": "user", "content": "What is the weather in Paris for three days?"}),
            ],
            tools,
            tool_choice: ToolChoice::Auto,
            parallel_tool_calls: true,
            thinking: None,
            images: Vec::new(),
        };
        let probes = [
            request(Vec::new()),
            request(vec![probe_tool(
                "probe_weather",
                "The forecast for a city.",
            )]),
        ];
        type Signature = (Vec<(String, Option<String>)>, (bool, Option<String>));
        let signature = |thinking: Option<Thinking>| -> Option<Signature> {
            let mut rendered = Vec::with_capacity(probes.len());
            for probe in &probes {
                let r = self.render(probe, thinking).ok()?;
                rendered.push((r.prompt(), r.think_opener));
            }
            Some((rendered, thinking_arguments(thinking, &self.effort_levels)))
        };
        let values = [
            None,
            Some(Thinking::Disabled),
            Some(Thinking::Low),
            Some(Thinking::Medium),
            Some(Thinking::High),
            Some(Thinking::Enabled),
        ];
        let signatures: Vec<Signature> = values
            .iter()
            .map(|t| signature(*t))
            .collect::<Option<_>>()?;
        if signature(None)? != signatures[0] {
            return None;
        }
        // Class numbers in the order of first appearance.
        let mut groups = [0u8; 6];
        let mut firsts: Vec<usize> = Vec::new();
        for (i, sig) in signatures.iter().enumerate() {
            groups[i] = match firsts.iter().position(|&f| signatures[f] == *sig) {
                Some(class) => class as u8,
                None => {
                    firsts.push(i);
                    (firsts.len() - 1) as u8
                }
            };
        }
        Some(groups)
    }

    /// What step 5 of the load check probes by token id: EVERY user-defined
    /// string (they head the list, see `load_with_template`: the ones the
    /// tokeniser matches in any text), then the first 48 others.
    pub fn probe_strings(&self) -> Vec<&String> {
        self.protected_strings
            .iter()
            .take(self.user_defined + 48)
            .collect()
    }

    /// The protected token strings, for the hold-back rule of the streamed changes.
    pub fn protected_strings(&self) -> &[String] {
        &self.protected_strings
    }

    /// Render a validated request (plan D8): mark the caller text, render with the
    /// model's template, put the pieces back and cut the prompt into segments.
    pub fn render(
        &self,
        request: &ToolRequest,
        thinking: Option<Thinking>,
    ) -> Result<Rendered, RenderError> {
        let (enable_thinking, effort) = thinking_arguments(thinking, &self.effort_levels);
        let order = images_in_render_order(&request.images);
        let image_messages: Vec<usize> = order.iter().map(|&(_, message)| message).collect();
        let mut rendered = self.render_parts(
            &request.messages,
            &request.tools,
            request.tool_choice,
            request.parallel_tool_calls,
            enable_thinking,
            effort.as_deref(),
            true,
            &image_messages,
        )?;
        rendered.image_order = order.iter().map(|&(image, _)| image).collect();
        Ok(rendered)
    }

    #[allow(clippy::too_many_arguments)]
    fn render_parts(
        &self,
        messages: &[Value],
        tools: &[Value],
        tool_choice: ToolChoice,
        parallel_tool_calls: bool,
        enable_thinking: bool,
        effort: Option<&str>,
        add_generation_prompt: bool,
        // The index in `messages` of the user message each image belongs to, in
        // the order the prompt shows them (plan D13). Empty: no images.
        image_messages: &[usize],
    ) -> Result<Rendered, RenderError> {
        // A nonce that occurs in the request is refused by `mark`: try another.
        let mut marked = None;
        for _ in 0..8 {
            match caller_text::mark(messages, tools, &self.protected, &random_nonce()) {
                Ok(m) => {
                    marked = Some(m);
                    break;
                }
                Err(caller_text::MarkError::NonceCollision) => continue,
                Err(_) => return Err(RenderError::CallerTextRule),
            }
        }
        let marked = marked.ok_or(RenderError::CallerTextRule)?;
        // Images (plan D13): each stands in its user message as a placeholder of
        // the node's own, in front of the text (as on the `prompt` path), while
        // the template renders. The placeholders are put in AFTER the caller text
        // was marked, so they are the node's text, and they are taken out again
        // below: the image becomes a part of the prompt of its own.
        let mut messages = marked.messages.clone();
        let mut image_nonce = None;
        if !image_messages.is_empty() {
            let request_text = Value::Array(vec![
                Value::Array(marked.messages.clone()),
                Value::Array(marked.tools.clone()),
            ])
            .to_string();
            let nonce = (0..8)
                .map(|_| random_nonce())
                .find(|nonce| !request_text.contains(nonce.as_str()))
                .ok_or(RenderError::Internal)?;
            let mut prefixes: std::collections::BTreeMap<usize, String> = Default::default();
            for (k, &message) in image_messages.iter().enumerate() {
                prefixes
                    .entry(message)
                    .or_default()
                    .push_str(&image_placeholder(&nonce, k));
            }
            for (message, prefix) in prefixes {
                let entry = messages.get_mut(message).ok_or(RenderError::Internal)?;
                if entry["role"] != "user" {
                    return Err(RenderError::Internal);
                }
                let content = entry["content"].as_str().ok_or(RenderError::Internal)?;
                entry["content"] = Value::String(format!("{prefix}{content}"));
            }
            image_nonce = Some(nonce);
        }
        let text = interface_request(
            &messages,
            &marked.tools,
            tool_choice,
            parallel_tool_calls,
            enable_thinking,
            effort,
            add_generation_prompt,
        );
        let rendered = {
            let templates = self.templates.lock().map_err(|_| RenderError::Internal)?;
            templates.render(&text).map_err(render_error)?
        };
        let rendered: Value = serde_json::from_str(&rendered).map_err(|_| RenderError::Internal)?;
        let prompt = rendered["prompt"].as_str().ok_or(RenderError::Internal)?;
        let segments = caller_text::resolve(prompt, &marked, &self.protected)
            .map_err(|_| RenderError::CallerTextRule)?;
        let (segments, image_breaks) = match image_nonce {
            Some(nonce) => place_images(segments, &nonce, image_messages.len())
                .ok_or(RenderError::TemplateRejected)?,
            None => (segments, Vec::new()),
        };
        let generation_prompt = rendered["generation_prompt"]
            .as_str()
            .unwrap_or("")
            .to_string();
        let end_tags: Vec<String> = rendered["thinking_end_tags"]
            .as_array()
            .map(|tags| {
                tags.iter()
                    .filter_map(|t| t.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        let opener = think_opener(
            &generation_prompt,
            rendered["thinking_start_tag"].as_str().unwrap_or(""),
            &end_tags,
        );
        Ok(Rendered {
            segments,
            image_breaks,
            image_order: Vec::new(),
            generation_prompt,
            think_opener: opener,
        })
    }

    /// The request as the interface takes it for a parse session: AS SENT (plan
    /// D8: a placeholder in a tool's name would make the parser expect it), with
    /// the tools of `renames` offered under the spelling the model wrote as well
    /// (plan D10a).
    fn session_request(
        &self,
        request: &ToolRequest,
        thinking: Option<Thinking>,
        renames: &[(String, String)],
    ) -> String {
        let (enable_thinking, effort) = thinking_arguments(thinking, &self.effort_levels);
        // Each tool stays under its declared name and is ALSO offered under every
        // other spelling the model wrote: a reply may use both (`bash`, then `Bash`).
        let mut tools = request.tools.clone();
        for (declared, written) in renames {
            let copy = request
                .tools
                .iter()
                .find(|tool| tool["function"]["name"].as_str() == Some(declared.as_str()))
                .cloned();
            if let Some(mut copy) = copy {
                copy["function"]["name"] = Value::String(written.clone());
                tools.push(copy);
            }
        }
        interface_request(
            &request.messages,
            &tools,
            request.tool_choice,
            request.parallel_tool_calls,
            enable_thinking,
            effort.as_deref(),
            true,
        )
    }

    /// The parse session for a request's reply. Needs the model's vocabulary, so
    /// it is made before generation starts (the engine holds its model lock for
    /// a whole generation).
    pub fn session(
        &self,
        vocab: &LlamaVocab<'_>,
        request: &ToolRequest,
        thinking: Option<Thinking>,
    ) -> Result<ChatSession, RenderError> {
        let text = self.session_request(request, thinking, &[]);
        let templates = self.templates.lock().map_err(|_| RenderError::Internal)?;
        templates.session(Some(vocab), &text).map_err(render_error)
    }

    /// A second parse session for the same request with the tools of
    /// `(declared, written)` offered under the written spelling too: the one
    /// retry of plan D10a. Made from the first
    /// session WITHOUT the vocabulary, so it never waits behind a generation.
    pub fn session_with_renames(
        &self,
        first: &ChatSession,
        request: &ToolRequest,
        thinking: Option<Thinking>,
        renames: &[(String, String)],
    ) -> Result<ChatSession, RenderError> {
        let text = self.session_request(request, thinking, renames);
        let templates = self.templates.lock().map_err(|_| RenderError::Internal)?;
        first.sibling(&templates, &text).map_err(render_error)
    }

    /// The load check (plan D4): five steps on the loaded model's own template and
    /// vocabulary. No GPU work. `Err` names the first step that failed.
    pub fn load(model: &LlamaModel) -> Result<Self, CheckFailure> {
        Self::load_with_template(model, None)
    }

    /// The load check on a vocabulary-only copy of the model file, which is then
    /// KEPT: what a host uses. The copy has the model's tokeniser and template
    /// and no weights, so sessions and token counts need nothing from the engine.
    ///
    /// `served` is the model the engine generates with. The copy is opened by
    /// path a moment after it, so it is compared with it first: a copy that is
    /// not the served model's vocabulary and template (the file was replaced
    /// between the two opens) is never used.
    pub fn load_owned(vocab_model: LlamaModel, served: &LlamaModel) -> Result<Self, CheckFailure> {
        if !same_vocabulary(served, &vocab_model) {
            return Err(CheckFailure::VocabularyCopy);
        }
        let mut this = Self::load_with_template(&vocab_model, None)?;
        this.own = Some(vocab_model);
        Ok(this)
    }

    /// The parse session for a request's reply, on the model's own vocabulary
    /// copy: no engine lock. `None` when this was not made by
    /// [`load_owned`](Self::load_owned).
    pub fn own_session(
        &self,
        request: &ToolRequest,
        thinking: Option<Thinking>,
    ) -> Option<Result<ChatSession, RenderError>> {
        let model = self.own.as_ref()?;
        Some(self.session(&model.vocab(), request, thinking))
    }

    /// How many tokens a rendered turn's prompt is, counted exactly as the engine
    /// will tokenise it (each segment on its own, the tokeniser step's deletions,
    /// BOS on the first). `None` when this was not made by `load_owned`.
    pub fn prompt_tokens(&self, rendered: &Rendered) -> Option<usize> {
        let model = self.own.as_ref()?;
        let vocab = model.vocab();
        let mut count = 0;
        for (i, segment) in rendered.segments.iter().enumerate() {
            let clean: String = segment
                .text
                .chars()
                .filter(|c| caller_text::tokenizer_keeps(*c))
                .collect();
            count += vocab
                .tokenize(clean.as_bytes(), i == 0, segment.parse_special)
                .len();
        }
        Some(count)
    }

    /// The load check with a template given as text in place of the model's own.
    /// For tests only (a small model given a target model's template, plan R15;
    /// failing fixtures): a host always runs the model's own template.
    #[doc(hidden)]
    pub fn load_with_template(
        model: &LlamaModel,
        template_source: Option<&str>,
    ) -> Result<Self, CheckFailure> {
        let vocab = model.vocab();

        // 1. A template of its own (the interface refuses llama.cpp's silent fallback).
        let templates = match template_source {
            None => ChatTemplates::from_model(model),
            Some(source) => ChatTemplates::from_model_with_source(model, source),
        }
        .map_err(|_| CheckFailure::NoTemplate)?;

        // 2. Tools supported, and a probe render with a tool does not raise.
        let caps: Value = templates
            .caps()
            .ok()
            .and_then(|c| serde_json::from_str(&c).ok())
            .ok_or(CheckFailure::NoTools)?;
        if caps["supports_tools"] != json!(true) || caps["supports_tool_calls"] != json!(true) {
            return Err(CheckFailure::NoTools);
        }
        let effort_levels: Vec<String> = caps["reasoning_effort_levels"]
            .as_array()
            .map(|levels| {
                levels
                    .iter()
                    .filter_map(|l| l.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();

        let protected_list = protected_from_vocab(&vocab);
        // User-defined ones first: they are the ones the tokeniser matches in
        // any text, and step 5 probes from the front of this list.
        let mut protected_strings: Vec<String> = protected_list
            .iter()
            .filter(|(_, kind)| *kind == Kind::UserDefined)
            .map(|(s, _)| s.clone())
            .collect();
        let user_defined = protected_strings.len();
        for (text, _) in &protected_list {
            if !protected_strings.contains(text) {
                protected_strings.push(text.clone());
            }
        }
        let mut this = ToolCallingModel {
            templates: Mutex::new(templates),
            protected: Protected::new(protected_list),
            protected_strings,
            user_defined,
            effort_levels,
            own: None,
            thinking_groups: None,
        };

        let tool = probe_tool("probe_weather", "The forecast for a city.");
        let user =
            json!({"role": "user", "content": "What is the weather in Paris for three days?"});
        let base = [user.clone()];
        let tools = [tool.clone()];
        let probe = |messages: &[Value], add_generation_prompt: bool| {
            let templates = this.templates.lock().map_err(|_| CheckFailure::NoTools)?;
            let text = interface_request(
                messages,
                &tools,
                ToolChoice::Auto,
                true,
                true,
                None,
                add_generation_prompt,
            );
            let rendered = templates.render(&text).map_err(|_| CheckFailure::NoTools)?;
            serde_json::from_str::<Value>(&rendered).map_err(|_| CheckFailure::NoTools)
        };
        let without = probe(&base, true)?;
        let prompt_without = without["prompt"].as_str().ok_or(CheckFailure::NoTools)?;
        let generation_prompt = without["generation_prompt"]
            .as_str()
            .ok_or(CheckFailure::NoTools)?;

        // 4a. No stop string is needed (the engine acts on tokens only).
        if without["additional_stops"]
            .as_array()
            .is_some_and(|stops| !stops.is_empty())
        {
            return Err(CheckFailure::CannotStop);
        }

        // 3. The call as the template itself writes it, with and without reasoning,
        //    fed token by token with ids; and 4b, the turn ends on an end token.
        let prefix = prompt_without
            .strip_suffix(generation_prompt)
            .ok_or(CheckFailure::RoundTrip)?;
        let arguments = json!({"city": "Paris", "days": 3});
        for reasoning in [None, Some("Paris, three days: one call.")] {
            let mut assistant = json!({
                "role": "assistant",
                "content": "",
                "tool_calls": [{
                    "id": "call_probe",
                    "type": "function",
                    "function": {"name": "probe_weather", "arguments": arguments.to_string()}
                }]
            });
            let assistant_has_reasoning = reasoning.is_some();
            if let Some(reasoning) = reasoning {
                assistant["reasoning_content"] = json!(reasoning);
            }
            let with =
                probe(&[user.clone(), assistant], false).map_err(|_| CheckFailure::RoundTrip)?;
            let turn = with["prompt"]
                .as_str()
                .and_then(|p| p.strip_prefix(prefix))
                .ok_or(CheckFailure::RoundTrip)?;
            let body = turn
                .strip_prefix(generation_prompt)
                .ok_or(CheckFailure::RoundTrip)?;
            // A template that does not write reasoning into an earlier turn (a
            // model without a think block) has nothing more to show here: its
            // bare call was read back in the first pass.
            let reasoning = reasoning.filter(|text| body.contains(text));
            if reasoning.is_none() && assistant_has_reasoning {
                continue;
            }

            let request_text =
                interface_request(&base, &tools, ToolChoice::Auto, true, true, None, true);
            let mut session = {
                let templates = this.templates.lock().map_err(|_| CheckFailure::RoundTrip)?;
                templates
                    .session(Some(&vocab), &request_text)
                    .map_err(|_| CheckFailure::RoundTrip)?
            };
            // 4b. The template ends the assistant turn with one of the vocabulary's
            // end-of-generation tokens: that is where generation will stop.
            let tokens = vocab.tokenize(body.as_bytes(), false, true);
            let end_of_turn = tokens
                .iter()
                .position(|token| vocab.is_eog(*token))
                .ok_or(CheckFailure::CannotStop)?;
            // 3. The model's part, before that token, fed token by token with ids.
            for token in &tokens[..end_of_turn] {
                let piece = vocab.token_to_piece(*token, true, None);
                session
                    .feed(&[(piece.as_slice(), *token)])
                    .map_err(|_| CheckFailure::RoundTrip)?;
            }
            let reply = session
                .finish(ChatFinish::Complete)
                .map_err(|_| CheckFailure::RoundTrip)?;
            if reply.unread_bytes != 0 {
                return Err(CheckFailure::RoundTrip);
            }
            let message: Value =
                serde_json::from_str(&reply.message).map_err(|_| CheckFailure::RoundTrip)?;
            let calls = message["tool_calls"]
                .as_array()
                .ok_or(CheckFailure::RoundTrip)?;
            if calls.len() != 1 || calls[0]["function"]["name"] != json!("probe_weather") {
                return Err(CheckFailure::RoundTrip);
            }
            let read: Value = calls[0]["function"]["arguments"]
                .as_str()
                .and_then(|a| serde_json::from_str(a).ok())
                .ok_or(CheckFailure::RoundTrip)?;
            if read != arguments {
                return Err(CheckFailure::RoundTrip);
            }
            if let Some(reasoning) = reasoning {
                if message["reasoning_content"].as_str().map(str::trim) != Some(reasoning) {
                    return Err(CheckFailure::RoundTrip);
                }
            }
        }

        // 5. The caller-text rule holds on this vocabulary.
        this.check_caller_text(&vocab)?;

        // TL1 (plan 3.2): which thinking values a `messages` turn tells apart. Here,
        // not in `load`: hosts load through `load_owned`, which comes here too.
        this.thinking_groups = this.work_out_thinking_groups();
        match this.thinking_groups {
            Some(groups) => tracing::info!(
                "🧠 Tool calling thinking levels worked out at load: groups {:?} (no value, disabled, low, medium, high, enabled)",
                groups
            ),
            None => tracing::warn!(
                "🧠 Tool calling thinking levels could not be worked out at load: /v1/version leaves capabilities.thinking.messages out"
            ),
        }
        Ok(this)
    }

    /// Step 5 (plan D4, D8): protected strings in every place a caller can write,
    /// rendered and tokenised; no protected token may contain caller bytes, and the
    /// tokens must decode back to the rendered text.
    fn check_caller_text(&self, vocab: &LlamaVocab<'_>) -> Result<(), CheckFailure> {
        const SENTINEL: &str = "zqprobe";
        let samples = self.probe_strings();
        let fail = CheckFailure::CallerText;
        let mut n = 0usize;
        let mut tag = |payload: &str, probes: &mut Vec<String>| -> String {
            n += 1;
            let text = format!("{SENTINEL}{n:04}x {payload}");
            probes.push(text.clone());
            text
        };
        for chunk in samples.chunks(4) {
            let mut probes: Vec<String> = Vec::new();
            let all: String = chunk
                .iter()
                .map(|s| s.as_str())
                .collect::<Vec<_>>()
                .join(" and ");
            let first = chunk[0].as_str();
            // An edge: a name that ends with the beginning of a protected string.
            let edge = if first.chars().count() > 1 {
                let cut = first.char_indices().last().map_or(0, |(i, _)| i);
                first[..cut].to_string()
            } else {
                String::new()
            };
            let tool_name = tag(&edge, &mut probes).replace(' ', "_");
            probes.pop();
            probes.push(tool_name.clone());
            let parameter = tag(&edge, &mut probes).replace(' ', "_");
            probes.pop();
            probes.push(parameter.clone());
            let description = tag(&all, &mut probes);
            let schema_text = tag(&all, &mut probes);
            let tools = [json!({
                "type": "function",
                "function": {
                    "name": tool_name,
                    "description": description,
                    "parameters": {
                        "type": "object",
                        "properties": { parameter.clone(): {"type": "string", "description": schema_text} }
                    }
                }
            })];
            let messages = [
                json!({"role": "system", "content": tag(&all, &mut probes)}),
                json!({"role": "user", "content": tag(&all, &mut probes)}),
                json!({
                    "role": "assistant",
                    "content": tag(&all, &mut probes),
                    "reasoning_content": tag(&all, &mut probes),
                    "tool_calls": [{
                        "id": "call_probe",
                        "type": "function",
                        "function": {
                            "name": tool_name,
                            "arguments": json!({ parameter.clone(): tag(&all, &mut probes) }).to_string()
                        }
                    }]
                }),
                json!({"role": "tool", "tool_call_id": "call_probe", "content": tag(&all, &mut probes)}),
                json!({"role": "user", "content": tag(first, &mut probes)}),
            ];
            let rendered = self
                .render_parts(
                    &messages,
                    &tools,
                    ToolChoice::Auto,
                    true,
                    true,
                    None,
                    true,
                    &[],
                )
                .map_err(|_| fail)?;
            let prompt = rendered.prompt();
            // Where the probe strings stand in the prompt.
            let mut caller: Vec<(usize, usize)> = Vec::new();
            for probe in &probes {
                let head = &probe[..SENTINEL.len() + 5];
                let mut from = 0;
                while let Some(at) = prompt[from..].find(head) {
                    let start = from + at;
                    caller.push((start, (start + probe.len()).min(prompt.len())));
                    from = start + head.len();
                }
            }
            if caller.is_empty() {
                return Err(fail);
            }
            let mut offset = 0usize;
            for segment in &rendered.segments {
                let tokens = vocab.tokenize(segment.text.as_bytes(), false, segment.parse_special);
                let mut decoded = Vec::with_capacity(segment.text.len());
                for token in tokens {
                    let piece = vocab.token_to_piece(token, true, None);
                    let (start, end) =
                        (offset + decoded.len(), offset + decoded.len() + piece.len());
                    if is_protected_token(vocab, token)
                        && caller.iter().any(|(a, b)| start < *b && *a < end)
                    {
                        return Err(fail);
                    }
                    decoded.extend_from_slice(&piece);
                }
                if decoded != segment.text.as_bytes() {
                    return Err(fail);
                }
                offset += segment.text.len();
            }
        }
        Ok(())
    }
}

fn probe_tool(name: &str, description: &str) -> Value {
    json!({
        "type": "function",
        "function": {
            "name": name,
            "description": description,
            "parameters": {
                "type": "object",
                "properties": {
                    "city": {"type": "string", "description": "The city"},
                    "days": {"type": "integer", "description": "How many days ahead"}
                },
                "required": ["city"]
            }
        }
    })
}
