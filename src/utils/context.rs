// Copyright (c) 2025 Fabstir
// SPDX-License-Identifier: BUSL-1.1
use crate::inference::ChatTemplate;
use crate::job_processor::Message;

/// Build a prompt with conversation context
///
/// Uses MODEL_CHAT_TEMPLATE environment variable to select template.
/// Supported values: default, llama2, vicuna, harmony, chatml
/// Defaults to "harmony" if not set (for GPT-OSS-20B compatibility)
///
/// Note: Chat template markers are automatically stripped from message content
/// to prevent double-formatting issues when SDK/client pre-formats messages.
pub fn build_prompt_with_context(
    context: &[Message],
    prompt: &str,
    thinking: Option<&str>,
) -> String {
    // Take the last LAST_TEN_RULE messages maximum
    let recent_context = if context.len() > LAST_TEN_RULE {
        &context[context.len() - LAST_TEN_RULE..]
    } else {
        context
    };

    build_prompt_from_window(recent_context, prompt, thinking, None, None)
}

/// Build the prompt from an ALREADY CHOSEN history window (UKH1 U10, plan
/// D22d). Session context reuse needs the prompt of turn N to begin with the
/// prompt of turn N-1, which the last-10 rule above breaks from turn 7 on;
/// the caller chooses the window with [`stable_history_start`] instead and
/// every message it passes is rendered. Formatting is the same code as
/// [`build_prompt_with_context`].
pub fn build_prompt_with_history_window(
    window: &[Message],
    prompt: &str,
    thinking: Option<&str>,
) -> String {
    // HC1 (plan D7): a leading message of the reserved role is the summary
    // of the stored messages before the window, put there by the server.
    // KA1 (plan D8): then, in that fixed order, the kept attachments.
    let (summary, rest) = match window.split_first() {
        Some((first, rest)) if first.role == HISTORY_SUMMARY_ROLE => {
            (Some(first.content.as_str()), rest)
        }
        _ => (None, window),
    };
    let (kept, rest) = match rest.split_first() {
        Some((first, rest)) if first.role == HISTORY_KEPT_ROLE => {
            (Some(first.content.as_str()), rest)
        }
        _ => (None, rest),
    };
    build_prompt_from_window(rest, prompt, thinking, summary, kept)
}

/// How the Qwen ChatML template opens the model's reply when thinking is on: the
/// generation prompt ends inside an opened think block (8.67.10).
pub const THINK_OPENER: &str = "<think>\n";

/// The think block the template puts in an earlier assistant turn with no reasoning.
pub const EMPTY_THINK_BLOCK: &str = "<think>\n\n</think>\n\n";

/// True when a ChatML prompt ends inside the think block it opened for the model, so the
/// engine sends that opener to the client first: clients then receive exactly the text
/// they received when the model wrote `<think>` itself (8.67.10).
pub fn prompt_opens_think_block(prompt: &str) -> bool {
    prompt.ends_with("<|im_start|>assistant\n<think>\n")
}

/// How the `qwen4` template opens the model's reply (plan G4): `<think>` with no newline.
pub const QWEN4_THINK_OPENER: &str = "<think>";

/// The think opener a prompt ends with, which the engine sends to the client at the
/// front of the first generated token's text (plan D7): [`THINK_OPENER`] for a ChatML
/// prompt that [`prompt_opens_think_block`], [`QWEN4_THINK_OPENER`] for a prompt that
/// ends `<|im_start|>assistant\n<think>`, `None` when the block is closed or absent.
pub fn think_opener_for_prompt(prompt: &str) -> Option<&'static str> {
    if prompt_opens_think_block(prompt) {
        Some(THINK_OPENER)
    } else if prompt.ends_with("<|im_start|>assistant\n<think>") {
        Some(QWEN4_THINK_OPENER)
    } else {
        None
    }
}

/// A prompt that is already a whole ChatML conversation, split into its messages.
///
/// An OpenAI-style client (the orchestrator's OpenAI daemon, 8.67.9) renders the
/// complete conversation itself and sends it on every request: system block, user
/// turns, the assistant's earlier tool calls and the tool results. Such a prompt must
/// reach the model with its roles intact and on its own. Before 8.67.9 the node
/// stripped the markers, put the whole text in ONE user message and, in a session,
/// put its own stored history in front, which the client had already included. The
/// model then saw every earlier turn several times, in two different tool-call
/// formats, and drifted between them.
///
/// Strict on purpose: `Some` only when the WHOLE prompt is `<|im_start|>ROLE\n
/// CONTENT<|im_end|>` blocks (whitespace between them allowed) ending with an open
/// `<|im_start|>assistant\n` and nothing after it, with at least one user message and
/// only the roles system, user, assistant, tool and observation. Anything else (the
/// Platformless UI's `User:`/`Assistant:` transcript, a message that merely quotes a
/// marker) is `None` and keeps the behaviour before.
///
/// A tool result (role `tool`, or `observation` as the daemon writes it) becomes a
/// user message wrapped in `<tool_response>` tags, the way the Qwen ChatML templates
/// present one to the model; consecutive results share one such turn. The closing open
/// assistant turn is dropped: the formatter adds the generation prompt itself.
pub fn parse_chatml_conversation(prompt: &str) -> Option<Vec<(String, String)>> {
    parse_chatml_conversation_for(prompt, ChatTemplate::ChatML)
}

/// [`parse_chatml_conversation`] for the loaded template (plan D10). For `qwen4`
/// assistant turns are kept exactly as sent (its renderer gives a bare one
/// `<think></think>`; Qwen3.8's [`EMPTY_THINK_BLOCK`] is never inserted) and `tool` /
/// `observation` turns stay turns of their own, unfolded. For every other template
/// the result is that of [`parse_chatml_conversation`].
pub fn parse_chatml_conversation_for(
    prompt: &str,
    template: ChatTemplate,
) -> Option<Vec<(String, String)>> {
    let qwen4 = template == ChatTemplate::Qwen4;
    const START: &str = "<|im_start|>";
    const END: &str = "<|im_end|>";
    let mut rest = prompt.trim_start();
    let mut messages = Vec::new();
    loop {
        rest = rest.strip_prefix(START)?;
        let newline = rest.find('\n')?;
        let role = &rest[..newline];
        rest = &rest[newline + 1..];
        if role == "assistant" && !rest.contains(START) && !rest.contains(END) {
            // the open generation prompt: it must be the very end
            if !rest.trim().is_empty() {
                return None;
            }
            break;
        }
        let end = rest.find(END)?;
        let content = &rest[..end];
        if content.contains(START) {
            return None;
        }
        let content = content.strip_suffix('\n').unwrap_or(content);
        match role {
            "system" | "user" => messages.push((role.to_string(), content.to_string())),
            "assistant" | "tool" | "observation" if qwen4 => {
                messages.push((role.to_string(), content.to_string()))
            }
            // the template gives every earlier assistant turn a think block, empty when
            // the client sent no reasoning (8.67.10)
            "assistant" if content.starts_with("<think>") => {
                messages.push((role.to_string(), content.to_string()))
            }
            "assistant" => messages.push((
                role.to_string(),
                format!("{}{}", EMPTY_THINK_BLOCK, content.trim_start()),
            )),
            "tool" | "observation" => {
                let response = format!("<tool_response>\n{}\n</tool_response>", content);
                // consecutive results share one user turn, as the Qwen templates lay them out
                match messages.last_mut() {
                    Some((last_role, last))
                        if last_role == "user" && last.starts_with("<tool_response>") =>
                    {
                        last.push('\n');
                        last.push_str(&response);
                    }
                    _ => messages.push(("user".to_string(), response)),
                }
            }
            _ => return None,
        }
        rest = rest[end + END.len()..].trim_start();
    }
    if messages.iter().any(|(role, _)| role == "user") {
        Some(messages)
    } else {
        None
    }
}

/// The conversation a client holds and sends whole, when this node should render it as
/// sent (8.67.9): the loaded model's template is ChatML (`MODEL_CHAT_TEMPLATE`), the
/// prompt parses with [`parse_chatml_conversation`], and it shows that it carries the
/// conversation, with a system message or an earlier assistant turn. A single
/// pre-formatted user turn is `None`: such a client relies on the session's stored
/// history, as before. One helper, so the session turn (which drops the stored history)
/// and the renderer (which keeps the roles) always agree.
pub fn client_held_conversation(prompt: &str) -> Option<Vec<(String, String)>> {
    let template_name =
        std::env::var("MODEL_CHAT_TEMPLATE").unwrap_or_else(|_| "harmony".to_string());
    // Q4 (plan D10): `qwen4` too, through its own parse.
    let template = match ChatTemplate::from_str(&template_name) {
        Some(t @ (ChatTemplate::ChatML | ChatTemplate::Qwen4)) => t,
        _ => return None,
    };
    let messages = parse_chatml_conversation_for(prompt, template)?;
    if messages
        .iter()
        .any(|(role, _)| role == "system" || role == "assistant")
    {
        Some(messages)
    } else {
        None
    }
}

/// Whether the PARSED turns of a client-held conversation carry tools (plan D10a,
/// G16a): a turn of role `tool` or `observation`; an assistant turn containing
/// `<tool_call>`; a system turn containing both `<tools>` and `</tools>`; and
/// (8.71.0, plan TC1 D14a) a system turn containing `<tool_call>`, which is how
/// the two older bridges describe tools: "# Tools" text with `<tool_call>`
/// instructions and no `<tools>` block, so 8.70.0 served and billed their first
/// agent turn. Any one of them is enough. Pure: the caller decides when it applies (only for `qwen4`,
/// [`qwen4_conversation_carries_tools`]).
pub fn conversation_carries_tools(turns: &[(String, String)]) -> bool {
    turns
        .iter()
        .any(|(role, content)| message_carries_tools(role, content))
}

/// One message of [`conversation_carries_tools`].
fn message_carries_tools(role: &str, content: &str) -> bool {
    match role {
        "tool" | "observation" => true,
        "assistant" => content.contains("<tool_call>"),
        "system" => {
            (content.contains("<tools>") && content.contains("</tools>"))
                || content.contains("<tool_call>")
        }
        _ => false,
    }
}

fn template_is_qwen4() -> bool {
    let template_name =
        std::env::var("MODEL_CHAT_TEMPLATE").unwrap_or_else(|_| "harmony".to_string());
    ChatTemplate::from_str(&template_name) == Some(ChatTemplate::Qwen4)
}

/// Plan D10a: true when the loaded template is `qwen4` and `prompt` is a
/// client-held conversation ([`client_held_conversation`]) that carries tools
/// ([`conversation_carries_tools`]), or (Q4.6 F3) a whole-conversation prompt that
/// is not client-held, because it does not parse, but is structurally a tools
/// conversation ([`raw_conversation_carries_tools`]). Such a turn is refused with
/// `TOOL_CALLING_UNAVAILABLE` before any prompt is built. On every other template
/// the turns are not even looked at (D5: `chatml` serves them as in 8.69.0).
pub fn qwen4_conversation_carries_tools(prompt: &str) -> bool {
    if !template_is_qwen4() {
        return false;
    }
    match client_held_conversation(prompt) {
        Some(turns) => conversation_carries_tools(&turns),
        None => raw_conversation_carries_tools(prompt),
    }
}

/// Q4.6 F3: a prompt that, trimmed at the start, begins with `<|im_start|>` and
/// either has a `tool` or `observation` turn, or opens with a system turn whose
/// text up to the first `<|im_end|>` holds both `<tools>` and `</tools>`, or
/// (8.71.0, D14a) holds `<tool_call>`. For a
/// whole conversation the parser could not split (a tool result that contains
/// `<|im_end|>`, a user turn that contains `<|im_start|>`). A prompt that does not
/// begin with `<|im_start|>` never matches.
fn raw_conversation_carries_tools(prompt: &str) -> bool {
    const START: &str = "<|im_start|>";
    let whole = prompt.trim_start();
    let Some(after_start) = whole.strip_prefix(START) else {
        return false;
    };
    if whole.contains("<|im_start|>tool\n") || whole.contains("<|im_start|>observation\n") {
        return true;
    }
    match after_start.strip_prefix("system\n") {
        Some(system) => {
            let first_turn = system.split("<|im_end|>").next().unwrap_or(system);
            (first_turn.contains("<tools>") && first_turn.contains("</tools>"))
                // 8.71.0 (plan TC1 D14a): the older bridges' system turn
                || first_turn.contains("<tool_call>")
        }
        None => false,
    }
}

/// Q4.6 F3: true when the loaded template is `qwen4` and a client-supplied
/// `conversation_context` (`POST /v1/inference`, the plaintext WebSocket) carries
/// tools by the same three marks as [`conversation_carries_tools`]. On every other
/// template the messages are not looked at.
pub fn qwen4_context_carries_tools(context: &[Message]) -> bool {
    template_is_qwen4()
        && context
            .iter()
            .any(|m| message_carries_tools(&m.role, &m.content))
}

/// Web search results for a turn, placed for the prompt the client sent: inside a
/// client-held conversation they become a user turn just before the open assistant
/// turn, so the conversation still parses (8.67.9); otherwise they go in front of
/// the prompt, as before.
pub fn prompt_with_search_results(prompt: &str, search_context: &str) -> String {
    if search_context.is_empty() {
        return prompt.to_string();
    }
    if client_held_conversation(prompt).is_some() {
        if let Some(pos) = prompt.rfind("<|im_start|>assistant") {
            return format!(
                "{}<|im_start|>user\n{}<|im_end|>\n{}",
                &prompt[..pos],
                search_context.trim(),
                &prompt[pos..]
            );
        }
    }
    format!("{}{}", search_context, prompt)
}

fn build_prompt_from_window(
    recent_context: &[Message],
    prompt: &str,
    thinking: Option<&str>,
    history_summary: Option<&str>,
    history_kept: Option<&str>,
) -> String {
    // Get template from environment variable
    let template_name =
        std::env::var("MODEL_CHAT_TEMPLATE").unwrap_or_else(|_| "harmony".to_string());

    let template = ChatTemplate::from_str(&template_name).unwrap_or(ChatTemplate::Harmony); // Default to Harmony for GPT-OSS-20B

    // 8.67.9: a whole ChatML conversation from the client (the OpenAI daemon) is
    // rendered as the messages it holds, roles intact, and on its own.
    // KA1 (plan D8): nor with a kept block, which only the server puts there.
    if recent_context.is_empty() && history_summary.is_none() && history_kept.is_none() {
        if let Some(messages) = client_held_conversation(prompt) {
            tracing::debug!(
                "🔧 Client sent a whole ChatML conversation ({} messages): rendered with its roles",
                messages.len()
            );
            if template != ChatTemplate::Qwen4 {
                return format_messages_for_template(template, messages, thinking);
            }
            // Q4 (plan D9, D10): its user, system and tool turns are cleaned first.
            match render_qwen4_prompt(&clean_qwen4_conversation(messages), thinking) {
                Ok(rendered) => return rendered,
                // Plan D10a: a conversation that carries tools never gets here from
                // the server: every chat entry point refuses it first with
                // TOOL_CALLING_UNAVAILABLE (`image_input::tool_calling_refusal`).
                // This String-returning builder cannot refuse, so a direct caller
                // (a test, a probe) gets the ordinary path below, one plain user
                // message cleaned like any other, and an error in the log.
                Err(e) => tracing::error!(
                    "🔧 qwen4: client-held conversation not rendered as turns ({}): sent as one user message; the server refuses such a turn before this point",
                    e.name()
                ),
            }
        }
    }

    if template == ChatTemplate::Qwen4 {
        return build_qwen4_prompt_from_window(
            recent_context,
            prompt,
            thinking,
            history_summary,
            history_kept,
        );
    }

    // Build message list for template, stripping any pre-existing chat markers
    // This prevents double-formatting when SDK/client pre-formats messages
    let mut messages: Vec<(String, String)> = recent_context
        .iter()
        .map(|msg| {
            let cleaned_content = strip_chat_template_markers(&msg.content);
            if cleaned_content != msg.content {
                tracing::debug!(
                    "🔧 Stripped chat markers from context message (role: {}, original len: {}, cleaned len: {})",
                    msg.role, msg.content.len(), cleaned_content.len()
                );
            }
            (msg.role.clone(), cleaned_content)
        })
        .collect();

    // Add current prompt as user message, also stripping any pre-existing markers
    let cleaned_prompt = strip_chat_template_markers(prompt);
    if cleaned_prompt != prompt {
        tracing::debug!(
            "🔧 Stripped chat markers from prompt (original len: {}, cleaned len: {})",
            prompt.len(),
            cleaned_prompt.len()
        );
    }
    messages.push(("user".to_string(), cleaned_prompt));

    // KA1 (plan D8): the kept attachments go in front of the first user
    // turn, inside it, cleaned as a user message is; the summary then goes
    // in front of them.
    if let Some(kept) = history_kept {
        if let Some((_, content)) = messages.iter_mut().find(|(role, _)| role == "user") {
            *content = merge_history_kept(&strip_chat_template_markers(kept), content);
        }
    }
    // HC1 (plan D7): the summary goes in front of the first user turn, inside
    // it. There always is one: the new message is a user turn.
    if let Some(summary) = history_summary {
        if let Some((_, content)) = messages.iter_mut().find(|(role, _)| role == "user") {
            *content = merge_history_summary(&strip_chat_template_markers(summary), content);
        }
    }

    format_messages_for_template(template, messages, thinking)
}

/// [`build_prompt_from_window`] for `qwen4` (plan D6, D9): stored user and system
/// messages, the new message and the summary are cleaned of chat markers and of
/// Qwen4's special tokens; stored assistant replies keep only their own think
/// block ([`clean_qwen4_conversation`]).
fn build_qwen4_prompt_from_window(
    recent_context: &[Message],
    prompt: &str,
    thinking: Option<&str>,
    history_summary: Option<&str>,
    history_kept: Option<&str>,
) -> String {
    let mut messages: Vec<(String, String)> = recent_context
        .iter()
        .map(|msg| (msg.role.clone(), msg.content.clone()))
        .collect();
    messages.push(("user".to_string(), prompt.to_string()));
    let mut messages = clean_qwen4_conversation(messages);
    // KA1 (plan D8): cleaned on its own, as the summary is
    if let Some(kept) = history_kept {
        if let Some((_, content)) = messages.iter_mut().find(|(role, _)| role == "user") {
            *content = merge_history_kept(&clean_qwen4_text(kept), content);
        }
    }
    if let Some(summary) = history_summary {
        if let Some((_, content)) = messages.iter_mut().find(|(role, _)| role == "user") {
            *content = merge_history_summary(&clean_qwen4_text(summary), content);
        }
    }
    format_messages_for_template(ChatTemplate::Qwen4, messages, thinking)
}

/// `text` without the characters the engine's tokenizer step deletes
/// ([`crate::inference::engine::tokenizer_keeps`], Q4.6 F1), so that cleaning sees
/// what the tokenizer will see.
fn drop_tokenizer_deleted(text: &str) -> String {
    text.chars()
        .filter(|c| crate::inference::engine::tokenizer_keeps(*c))
        .collect()
}

/// User, system and tool text for `qwen4` (plan D9, Q4.6 F1): the characters the
/// tokenizer step deletes dropped first, then chat markers stripped as for every
/// template, then every special-token string of the model removed, in one linear
/// pass.
fn clean_qwen4_text(content: &str) -> String {
    crate::inference::chat_template::strip_qwen4_special_tokens(&strip_chat_template_markers(
        &drop_tokenizer_deleted(content),
    ))
}

/// Assistant text for `qwen4` with whitespace kept byte for byte (Q4.6 F2): the
/// characters the tokenizer step deletes and every special-token string removed,
/// with no marker strip and no trimming.
fn clean_qwen4_reply_text(text: &str) -> String {
    crate::inference::chat_template::strip_qwen4_special_tokens(&drop_tokenizer_deleted(text))
}

/// A stored or client-sent assistant turn for `qwen4` (Q4.6 F2): it keeps only its
/// own think block. A reply that starts with `<think>` is split at the first
/// `</think>` into reasoning and rest (no `</think>`: all of it is reasoning and
/// the block stays open); both are cleaned ([`clean_qwen4_reply_text`]) and put
/// back as `<think>` + reasoning (+ `</think>` + rest). Any other reply is cleaned
/// whole, and [`ChatTemplate::format_qwen4`] puts `<think></think>` in front.
fn clean_qwen4_reply(content: &str) -> String {
    const OPEN: &str = "<think>";
    const CLOSE: &str = "</think>";
    match content.strip_prefix(OPEN) {
        Some(after) => match after.find(CLOSE) {
            Some(end) => format!(
                "{OPEN}{}{CLOSE}{}",
                clean_qwen4_reply_text(&after[..end]),
                clean_qwen4_reply_text(&after[end + CLOSE.len()..])
            ),
            None => format!("{OPEN}{}", clean_qwen4_reply_text(after)),
        },
        None => clean_qwen4_reply_text(content),
    }
}

/// A `qwen4` message list cleaned for rendering (plan D9, Q4.6 F2): assistant
/// turns through [`clean_qwen4_reply`] (only their own think block survives),
/// every other turn through [`clean_qwen4_text`]. Used by all three prompt paths
/// (the window builder, the client-held conversation, the WebSocket formatter).
pub fn clean_qwen4_conversation(messages: Vec<(String, String)>) -> Vec<(String, String)> {
    messages
        .into_iter()
        .map(|(role, content)| {
            let cleaned = if role == "assistant" {
                clean_qwen4_reply(&content)
            } else {
                clean_qwen4_text(&content)
            };
            (role, cleaned)
        })
        .collect()
}

/// Qwen4's reasoning effort for the node's thinking mode (plan D7), after
/// `DEFAULT_THINKING_MODE` has applied: disabled → off; low → low; medium, enabled
/// and no mode → high (the model's own default); high and xhigh → xhigh (the node's
/// `high` is the top effort, as for Qwen3.8); anything else → high.
pub fn qwen4_effort(mode: Option<&str>) -> &'static str {
    match mode {
        Some("disabled") => "off",
        Some("low") => "low",
        Some("high") | Some("xhigh") => "xhigh",
        _ => "high",
    }
}

/// The whole `qwen4` prompt for a cleaned message list (plan D6, D7): ALWAYS first
/// the effort turn `<|im_start|>system\nReasoning effort is set to {effort}.<|im_end|>\n`,
/// then the turns ([`ChatTemplate::format_qwen4`]), then the generation prompt
/// `<|im_start|>assistant\n<think>`, closed with `</think>` when the effort is `off`.
/// The one owner of Qwen4's effort line and prefill, for both prompt paths
/// (`format_messages_for_template` and the WebSocket handler's formatter); Qwen3.8's
/// reasoning sentence and think prefill never run for this template.
pub fn render_qwen4_prompt(
    messages: &[(String, String)],
    thinking: Option<&str>,
) -> Result<String, crate::inference::chat_template::Qwen4RenderError> {
    let mode = resolve_thinking_mode(thinking);
    let effort = qwen4_effort(mode.as_deref());
    let turns = ChatTemplate::format_qwen4(messages)?;
    let close = if effort == "off" { "</think>" } else { "" };
    Ok(format!(
        "<|im_start|>system\nReasoning effort is set to {effort}.<|im_end|>\n{turns}{QWEN4_THINK_OPENER}{close}"
    ))
}

/// [`render_qwen4_prompt`] for callers that cannot refuse: a list it does not
/// render (a `tool` turn) is rendered as its last user message
/// alone, never with turns dropped silently, and an error is logged. Not reached
/// from the server with tool turns: a conversation that carries tools is refused
/// at every chat entry point first (plan D10a, `TOOL_CALLING_UNAVAILABLE`); the
/// server's message lists hold only `system`, `user` and `assistant` turns.
pub(crate) fn render_qwen4_prompt_or_last_user(
    messages: &[(String, String)],
    thinking: Option<&str>,
) -> String {
    match render_qwen4_prompt(messages, thinking) {
        Ok(rendered) => rendered,
        // Plan D10a: the server refuses such a conversation before any renderer
        // (`image_input::tool_calling_refusal`); this is the last resort of a
        // caller that cannot refuse.
        Err(e) => {
            tracing::error!(
                "🔧 qwen4: message list not rendered as turns ({}): its last user message alone; the server refuses such a turn before this point",
                e.name()
            );
            let last_user = messages
                .iter()
                .rev()
                .find(|(role, _)| role == "user")
                .map(|(_, content)| content.clone())
                .unwrap_or_default();
            render_qwen4_prompt(&[("user".to_string(), last_user)], thinking)
                .expect("a single user turn always renders")
        }
    }
}

/// Thinking injection and template formatting for a finished message list (the tail
/// of [`build_prompt_from_window`], shared with the whole-conversation path, 8.67.9).
fn format_messages_for_template(
    template: ChatTemplate,
    mut messages: Vec<(String, String)>,
    thinking: Option<&str>,
) -> String {
    // Q4 (plan D6): Qwen4 has its own effort turn and prefill; none of the
    // injection and prefill below runs for it.
    if template == ChatTemplate::Qwen4 {
        return render_qwen4_prompt_or_last_user(&messages, thinking);
    }

    // Inject thinking directive if specified (v8.17.0+)
    // Returns Some(level) when Harmony post-processing is needed
    // v8.22.3: Removed GLM-4 auto-/think injection — causes degenerate meta-reasoning
    // loops on multi-turn conversations. /think must be explicitly requested via SDK.
    let effective_mode = resolve_thinking_mode(thinking);
    let post_process_level = if let Some(ref mode) = effective_mode {
        tracing::info!(
            "🧠 Injecting thinking directive: mode={}, template={}",
            mode,
            template.as_str()
        );
        inject_thinking_directive(&template, &mut messages, mode)
    } else {
        tracing::debug!(
            "🧠 No thinking mode specified (explicit={:?}, DEFAULT_THINKING_MODE not set)",
            thinking
        );
        None
    };

    // Format using template (with thinking mode control for GLM-4). TL1 (plan D5):
    // the mode in force, the same one the injection above was given, so both
    // halves of a GLM-4 prompt follow one rule (`glm4_thinking_on`).
    let mut formatted =
        template.format_messages_with_thinking(&messages, effective_mode.as_deref());

    // Post-process: replace "Reasoning: medium" with desired level in the
    // formatted output. This preserves the full default system prompt
    // (AI identity, date, web search, Valid channels) while changing the level.
    if let Some(ref level) = post_process_level {
        if level == "none" {
            formatted = formatted.replace(
                "Reasoning: medium",
                "Reasoning: none\nProvide brief, direct answers without extensive analysis.",
            );
        } else if level != "medium" {
            formatted = formatted.replace("Reasoning: medium", &format!("Reasoning: {}", level));
        }
    }

    apply_chatml_thinking_prefill(&template, effective_mode.as_deref(), &mut formatted);

    tracing::debug!(
        "🎨 Formatted prompt using {} template ({} messages, {} chars)",
        template.as_str(),
        messages.len(),
        formatted.len()
    );

    formatted
}

/// Resolve thinking mode: explicit value takes priority over env var default
///
/// Empty strings are treated as None (no thinking mode) to handle
/// docker-compose `${DEFAULT_THINKING_MODE:-}` resolving to "".
pub(crate) fn resolve_thinking_mode(explicit: Option<&str>) -> Option<String> {
    if let Some(mode) = explicit {
        if !mode.is_empty() {
            return Some(mode.to_string());
        }
        return None;
    }
    std::env::var("DEFAULT_THINKING_MODE")
        .ok()
        .filter(|s| !s.is_empty())
}

/// Dispatch thinking injection to the appropriate template handler
///
/// Returns `Some(level)` when Harmony post-processing is needed (no system
/// message exists, so the template's default must be preserved and the
/// `Reasoning: medium` line replaced after formatting).
pub(crate) fn inject_thinking_directive(
    template: &ChatTemplate,
    messages: &mut Vec<(String, String)>,
    thinking_mode: &str,
) -> Option<String> {
    match template {
        ChatTemplate::Harmony => inject_harmony_thinking(messages, thinking_mode),
        ChatTemplate::Glm4 => {
            inject_glm4_thinking(messages, thinking_mode);
            None
        }
        ChatTemplate::ChatML => {
            inject_qwen_reasoning(messages, thinking_mode);
            None
        }
        _ => {
            tracing::debug!("Thinking mode ignored for {} template", template.as_str());
            None
        }
    }
}

/// Inject Reasoning level into Harmony system message
///
/// Maps thinking values: enabled/medium → medium, disabled → none, low → low, high → high
/// If user already provided "Reasoning:" in a system message, skip injection.
/// If a system message exists without "Reasoning:", append to it, return None.
/// If no system message exists, return Some(level) for post-processing —
/// the caller must replace "Reasoning: medium" in the formatted output to
/// preserve the template's full default system prompt.
fn inject_harmony_thinking(
    messages: &mut Vec<(String, String)>,
    thinking_mode: &str,
) -> Option<String> {
    let level = match thinking_mode {
        "enabled" | "medium" => "medium",
        "disabled" => "none",
        "low" => "low",
        "high" => "high",
        _ => "medium",
    };

    // Check if any system message already contains "Reasoning:"
    let has_reasoning = messages
        .iter()
        .any(|(role, content)| role == "system" && content.contains("Reasoning:"));
    if has_reasoning {
        tracing::debug!(
            "User system message already contains Reasoning: directive, skipping injection"
        );
        return None;
    }

    // Find existing system message index
    let sys_idx = messages.iter().position(|(role, _)| role == "system");

    if let Some(idx) = sys_idx {
        // Append reasoning to existing system message
        messages[idx]
            .1
            .push_str(&format!("\n\nReasoning: {}", level));
        None
    } else {
        // No system message — return level for post-processing.
        // Do NOT insert a bare system message here; that would cause
        // format_harmony() to skip its rich default system prompt.
        Some(level.to_string())
    }
}

/// Inject /think prefix for GLM-4 template
///
/// TL1 (plan D5): `/think` exactly when [`glm4_thinking_on`] says the prompt
/// thinks (`enabled`, `low`, `medium`, `high`), the rule the formatter follows
/// for the think block. Anything else (`disabled`, a host default that is not one
/// of the five) skips it: GLM-4 does not think when no directive is present, so
/// "Off" simply skips injection for concise output (~483 tokens).
///
/// [`glm4_thinking_on`]: crate::inference::chat_template::glm4_thinking_on
fn inject_glm4_thinking(messages: &mut Vec<(String, String)>, thinking_mode: &str) {
    if !crate::inference::chat_template::glm4_thinking_on(Some(thinking_mode)) {
        tracing::debug!(
            "GLM-4: thinking off for this mode — skipping injection (natural non-thinking)"
        );
        return;
    }

    // The four modes that think inject /think
    if let Some(last_user) = messages.iter_mut().rev().find(|(role, _)| role == "user") {
        last_user.1 = format!("/think\n{}", last_user.1);
    }
}

/// Apply the ChatML thinking-off prefill, when the template and mode call for it.
///
/// Qwen suppresses reasoning by prefilling an empty think block on the assistant
/// turn rather than by instruction — a system message cannot do this job, because
/// the model opens `<think>` spontaneously otherwise. It therefore has to run
/// after formatting, so it lands behind the `<|im_start|>assistant\n` generation
/// prefix, and it has to run on BOTH prompt paths: `build_prompt_with_context`
/// (HTTP `/v1/inference`) and the WebSocket handler's `format_prompt_for_inference`,
/// which the UI chat actually uses.
pub(crate) fn apply_chatml_thinking_prefill(
    template: &ChatTemplate,
    effective_mode: Option<&str>,
    formatted: &mut String,
) {
    if !matches!(template, ChatTemplate::ChatML) {
        return;
    }
    match effective_mode {
        Some("disabled") => formatted.push_str("<think>\n\n</think>\n\n"),
        // 8.67.10: a host or caller that sets a thinking level gets the reply opened inside
        // the think block, as the Qwen3.8 template does. Before, the reply started bare and
        // the model now and then ended its turn at once, an empty reply (UK host, 1 Dec).
        // With no level set nothing changes, so hosts that never opted in see no difference.
        Some(_) => formatted.push_str(THINK_OPENER),
        None => {}
    }
}

/// Qwen 3.5-family reasoning-effort instruction, verbatim from the model's own
/// chat template.
///
/// Qwen3.8 added a `reasoning_effort` control that Qwen3.6 did not have, and its
/// template defaults to `xhigh` when the caller says nothing. We format ChatML
/// ourselves rather than running the model's Jinja, so without this the model
/// gets no instruction at all and falls back to its untuned default — long
/// `<think>` blocks on every reply, which a per-token-billed host pays for.
///
/// `medium` deliberately maps to `None`: Qwen's template sets no instruction for
/// it, so injecting one would be us inventing text the model was not tuned on.
fn qwen_reasoning_instructions(thinking_mode: &str) -> Option<&'static str> {
    match thinking_mode {
        "low" => Some(
            "Reasoning effort is set to low. Keep your thinking brief and focused, \
             moving directly to the conclusion without unnecessary elaboration.",
        ),
        "high" | "xhigh" => Some(
            "Reasoning effort is set to xhigh. Please think carefully through the task, \
             validate key assumptions, consider plausible alternatives, and prioritize \
             correctness, consistency, and clarity in the final answer.",
        ),
        // "medium"/"enabled" -> Qwen's medium, which carries no instruction.
        // "disabled" -> handled by the empty-think prefill in
        // `build_prompt_with_context`, which is how Qwen's template does it.
        _ => None,
    }
}

/// Inject the Qwen reasoning-effort instruction into the system message.
///
/// Mirrors the placement in Qwen's own template: the instruction leads the
/// system message, separated from any caller-supplied system content by a blank
/// line. When the conversation carries no system message, one is created holding
/// just the instruction.
///
/// Note this keys off `MODEL_CHAT_TEMPLATE=chatml` rather than off the loaded
/// model, so a non-Qwen ChatML model would also receive the sentence. It reads
/// as ordinary prose, and host2 is the only ChatML deployment, so that is
/// preferred over adding a model-family env var nobody would remember to set.
fn inject_qwen_reasoning(messages: &mut Vec<(String, String)>, thinking_mode: &str) {
    let Some(instructions) = qwen_reasoning_instructions(thinking_mode) else {
        return;
    };

    match messages.iter_mut().find(|(role, _)| role == "system") {
        Some(system) if system.1.trim().is_empty() => system.1 = instructions.to_string(),
        Some(system) => system.1 = format!("{}\n\n{}", instructions, system.1),
        None => messages.insert(0, ("system".to_string(), instructions.to_string())),
    }
}

/// The role of the leading context message that carries a history summary
/// (HC1, plan D7). Only [`build_prompt_with_history_window`] gives it a
/// meaning, and only as the FIRST message: the server puts it there itself,
/// from its own store.
pub const HISTORY_SUMMARY_ROLE: &str = "history_summary";

/// The reserved role of the kept attachments (KA1, plan D8): only as the
/// leading message, or the one after the summary, of a window the server
/// built ([`build_prompt_with_history_window`]).
pub const HISTORY_KEPT_ROLE: &str = "history_kept";

/// A user message with the kept attachments in front of it, inside the same
/// turn (KA1, plan D8).
pub fn merge_history_kept(kept: &str, user_text: &str) -> String {
    format!("{kept}\n\n{user_text}")
}

/// A user message with the summary of the earlier conversation in front of
/// it, inside the same turn (HC1, plan D7), so every template keeps its
/// user / assistant alternation.
pub fn merge_history_summary(summary: &str, user_text: &str) -> String {
    format!(
        "[Summary of the earlier part of this conversation. The full text no longer fits in the context, so the host summarised it.]\n{}\n[End of summary. The conversation continues below.]\n\n{}",
        summary.trim(),
        user_text
    )
}

/// [`strip_chat_template_markers`] for the rest of the crate (HC1: the
/// summariser's transcript and its reply).
pub(crate) fn strip_markers(content: &str) -> String {
    strip_chat_template_markers(content)
}

/// Strip chat template markers from content to prevent double-formatting
///
/// Handles common chat template formats:
/// - Harmony: `<|start|>role<|message|>content<|end|>` → `content`
/// - ChatML: `<|im_start|>role\ncontent<|im_end|>` → `content`
/// - Llama2: `[INST] content [/INST]` → `content`
fn strip_chat_template_markers(content: &str) -> String {
    // Q4.6 F1 (plan D9a): look at the text as the tokenizer will see it. Only when
    // that shows a marker is the cleaned text the one without the deleted
    // characters; marker-free text keeps them, byte for byte as in 8.69.0 (the
    // engine deletes them later, and `input_hash` covers the prompt string).
    let candidate = drop_tokenizer_deleted(content);
    let mut result = if BARE_CHAT_MARKERS.iter().any(|m| candidate.contains(m)) {
        candidate
    } else {
        content.to_string()
    };

    // Harmony format: <|start|>role<|message|>content<|end|>
    // We need to extract just the content part
    if result.contains("<|start|>") || result.contains("<|message|>") || result.contains("<|end|>")
    {
        // Remove complete Harmony message wrappers
        // Pattern: <|start|>user<|message|>...<|end|> or <|start|>assistant<|message|>...<|end|>
        let harmony_patterns = [
            "<|start|>user<|message|>",
            "<|start|>assistant<|message|>",
            "<|start|>system<|message|>",
            "<|start|>assistant<|channel|>final<|message|>",
            "<|start|>assistant<|channel|>analysis<|message|>",
            "<|start|>assistant<|channel|>commentary<|message|>",
            "<|end|>",
            "<|start|>",
            "<|message|>",
            "<|channel|>final",
            "<|channel|>analysis",
            "<|channel|>commentary",
        ];

        for pattern in harmony_patterns {
            result = result.replace(pattern, "");
        }

        // Also handle partial patterns like just "user" or "assistant" left over
        // after stripping markers (e.g., "<|start|>user<|message|>" leaves nothing)
        result = result.trim().to_string();
    }

    // ChatML format: <|im_start|>role\ncontent<|im_end|>
    if result.contains("<|im_start|>") || result.contains("<|im_end|>") {
        let chatml_patterns = [
            "<|im_start|>user\n",
            "<|im_start|>assistant\n",
            "<|im_start|>system\n",
            "<|im_start|>user",
            "<|im_start|>assistant",
            "<|im_start|>system",
            "<|im_end|>",
            "<|im_start|>",
        ];

        for pattern in chatml_patterns {
            result = result.replace(pattern, "");
        }
        result = result.trim().to_string();
    }

    // GLM-4 format: <|system|>\ncontent<|user|>\ncontent<|assistant|>\n
    if result.contains("<|system|>")
        || result.contains("<|user|>")
        || result.contains("<|observation|>")
    {
        let glm4_patterns = [
            "<|system|>\n",
            "<|user|>\n",
            "<|assistant|>\n",
            "<|observation|>\n",
            "<|system|>",
            "<|user|>",
            "<|assistant|>",
            "<|observation|>",
        ];
        for pattern in glm4_patterns {
            result = result.replace(pattern, "");
        }
        result = result.trim().to_string();
    }

    // Llama2 format: [INST] content [/INST]
    if result.contains("[INST]") || result.contains("[/INST]") {
        let llama2_patterns = ["[INST]", "[/INST]", "<<SYS>>", "<</SYS>>"];

        for pattern in llama2_patterns {
            result = result.replace(pattern, "");
        }
        result = result.trim().to_string();
    }

    // Q4.6 F1 (plan D9a): the passes above are single passes, so a nested marker
    // (`<|im_<|im_start|>start|>`) leaves one behind, and a pass can itself put a
    // marker together around a character the tokenizer step deletes
    // (`<|im_st\u{1}[INST]art|>`: the check at the top saw no marker). So look at
    // the RESULT as the tokenizer will see it: if that shows a marker, the cleaned
    // text is the one without the deleted characters and without any marker;
    // otherwise the result stands, byte for byte (a marker in `result` is also in
    // `seen`, since deleting characters cannot remove one).
    let seen = drop_tokenizer_deleted(&result);
    if BARE_CHAT_MARKERS.iter().any(|m| seen.contains(m)) {
        crate::inference::chat_template::strip_tokens_linear(&seen, &BARE_CHAT_MARKERS)
    } else {
        result
    }
}

/// The bare chat markers of the three families [`strip_chat_template_markers`]
/// knows (Harmony, ChatML, GLM-4), as its own pattern lists hold them; also used by
/// the WebSocket handler's copy (Q4.6 F1, plan D9a).
pub(crate) const BARE_CHAT_MARKERS: [&str; 10] = [
    "<|start|>",
    "<|message|>",
    "<|end|>",
    "<|channel|>",
    "<|im_start|>",
    "<|im_end|>",
    "<|system|>",
    "<|user|>",
    "<|assistant|>",
    "<|observation|>",
];

/// Check if a prompt contains chat template markers
fn is_prompt_already_formatted(prompt: &str) -> bool {
    // Harmony format markers (GPT-OSS-20B)
    let has_harmony = prompt.contains("<|start|>")
        || prompt.contains("<|message|>")
        || prompt.contains("<|end|>");

    // ChatML format markers
    let has_chatml = prompt.contains("<|im_start|>") || prompt.contains("<|im_end|>");

    // Llama2 format markers
    let has_llama2 = prompt.contains("[INST]") || prompt.contains("[/INST]");

    // GLM-4 format markers
    let has_glm4 = prompt.contains("<|system|>") && prompt.contains("<|user|>");

    has_harmony || has_chatml || has_llama2 || has_glm4
}

/// Extract the latest user message from a prompt that may contain inline conversation history.
///
/// When session history is available, the SDK's prompt often embeds the full conversation
/// (user+assistant turns concatenated). This function strips the known history prefix
/// so that only the latest user message remains.
///
/// Strategy: find the last assistant response text in the prompt and take everything after it.
/// If no match, return the full prompt (first turn scenario).
pub fn extract_latest_user_message(prompt: &str, session_history: &[Message]) -> String {
    if session_history.is_empty() {
        return prompt.to_string();
    }

    // 8.67.3 (plan D22e): when the client's transcript holds the stored
    // conversation in order, the split point is exact.
    if let Some(latest) = aligned_latest_message(prompt, session_history) {
        return latest;
    }

    // Otherwise the rule before 8.67.3: the first occurrence of the last
    // stored reply (and, new, of that reply as shown without its thinking).
    let last_assistant = session_history.iter().rev().find(|m| m.role == "assistant");
    if let Some(assistant_msg) = last_assistant {
        let needle = assistant_msg.content.trim();
        let shown = strip_think_block(needle);
        for reply in [needle, shown] {
            if reply.is_empty() {
                continue;
            }
            if let Some(pos) = prompt.find(reply) {
                let after = prompt[pos + reply.len()..].trim();
                if !after.is_empty() {
                    return after.to_string();
                }
            }
        }
    }

    // Fallback: return the full prompt
    prompt.to_string()
}

/// The new user message, found by walking the stored conversation through the
/// client's transcript in order (8.67.3, plan D22e). `None` unless EVERY
/// stored message up to the last reply is found, each after the one before.
///
/// Why: the Platformless UI sends `User: u1\n\nAssistant: a1\n\nUser: u2`,
/// and searching the whole transcript for the last reply goes wrong when
/// that reply occurs more than once. A short reply ("Yes.", "7") occurs
/// earlier, and the first occurrence then returns a piece of the transcript
/// as the new message; a user who pastes a transcript puts it later, and the
/// last occurrence would cut their message short. Walking in order, each
/// match lies at or before the message's real place, so the text returned
/// always contains the whole new message.
///
/// A stored reply is looked for as stored and then as a client shows it,
/// without its thinking block (a client may inline either). For the last
/// reply an occurrence followed by a `User:` label is preferred, which keeps
/// a one-letter reply from matching inside the word "Assistant".
fn aligned_latest_message(prompt: &str, history: &[Message]) -> Option<String> {
    let last_reply_at = history.iter().rposition(|m| m.role == "assistant")?;
    let mut cursor = 0usize;
    for message in &history[..last_reply_at] {
        let stored = message.content.trim();
        let shown = if message.role == "assistant" {
            strip_think_block(stored)
        } else {
            stored
        };
        if stored.is_empty() || shown.is_empty() {
            // nothing a client could have inlined (for example a reply cut
            // off while still thinking, shown without it): skip
            continue;
        }
        let end = [stored, shown].iter().find_map(|needle| {
            prompt[cursor..]
                .find(needle)
                .map(|p| cursor + p + needle.len())
        })?;
        cursor = end;
    }

    let stored = history[last_reply_at].content.trim();
    let shown = strip_think_block(stored);
    let candidates: Vec<&str> = if shown == stored {
        vec![stored]
    } else {
        vec![stored, shown]
    };
    let rest = &prompt[cursor..];
    // first an occurrence followed by the UI's `User:` label, then any
    for labelled_only in [true, false] {
        for reply in &candidates {
            if reply.is_empty() {
                continue;
            }
            for (pos, _) in rest.match_indices(reply) {
                let after = rest[pos + reply.len()..].trim();
                if after.is_empty() {
                    continue;
                }
                if !labelled_only || after.starts_with("User:") {
                    return Some(after.to_string());
                }
            }
        }
    }
    None
}

/// `reply` without its reasoning: the text after the first `</think>`,
/// trimmed. A reply with no thinking is returned unchanged; a reply that is
/// only (or an unfinished) thinking block gives the empty string.
pub(crate) fn strip_think_block(reply: &str) -> &str {
    match reply.find("</think>") {
        Some(end) => reply[end + "</think>".len()..].trim(),
        None if reply.trim_start().starts_with("<think>") => "",
        None => reply,
    }
}

/// What one prompt of a labelled client transcript means for the stored
/// conversation (UKH1 U10, plan D22i and D22j).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranscriptTurn {
    /// The new user message (what follows the last reply the client kept), or
    /// for an aside the whole prompt.
    pub latest: String,
    /// `Some(n)`: the client's conversation stops after the first `n` stored
    /// messages (it regenerated or edited a later message, or branched), so
    /// the stored history must be cut to `n` before this turn. `None`: the
    /// stored history stands.
    pub keep_history: Option<usize>,
    /// The prompt is NOT a turn of the chat: it carries part of the stored
    /// conversation but is neither its next turn nor a clean step back (the
    /// UI's context compaction sends one: an instruction to summarise,
    /// followed by the older messages). It is answered on its own: no stored
    /// history is read, the history is not cut, and neither the prompt nor
    /// its reply is stored.
    pub aside: bool,
}

/// Read a labelled transcript (`User: ...` / `Assistant: ...`, the
/// Platformless UI's form) against the stored conversation.
///
/// The UI sends every kept reply back exactly as the node streamed it, so a
/// stored reply is an anchor: it is looked for directly after an
/// `Assistant:` label and directly before a `User:` label, each anchor after
/// the one before. A reply the client received only in part (a connection
/// dropped mid-stream: its copy is a beginning of the stored one) still
/// anchors. Then:
/// - every stored reply is there (or, when the UI has replaced the older
///   messages with a summary, a run of them ending at the LAST one): an
///   ordinary turn, the new message is what follows the last reply. The
///   stored history is kept; it is fuller than a summary.
/// - the stored replies are there only up to some point, in a transcript of
///   the chat shape (nothing before the first turn but `[...]` blocks): the
///   client has gone back (regenerate, edit, branch) or holds a different
///   continuation. The history is cut after the latest stored reply the
///   transcript still holds, and everything after it is the new message, so
///   nothing the client sent is lost and the two agree again afterwards.
/// - the prompt holds stored replies but is not of the chat shape: an aside
///   (see [`TranscriptTurn::aside`]). Cutting history is destructive, so it
///   needs that shape; anything else leaves the store alone.
/// - no `Assistant:` turn and the prompt is exactly the stored first
///   message, from a client known to send transcripts: the first turn is
///   being regenerated, the history is cut to 0.
/// - anything else (a client that sends only its message, a transcript of
///   some other conversation): `None`; the caller uses
///   `extract_latest_user_message` and leaves the history alone.
pub fn reconcile_transcript(prompt: &str, history: &[Message]) -> Option<TranscriptTurn> {
    let replies: Vec<(usize, &str)> = history
        .iter()
        .enumerate()
        .filter(|(_, m)| m.role == "assistant")
        .map(|(i, m)| (i, m.content.trim()))
        .filter(|(_, text)| !text.is_empty())
        .collect();
    if replies.is_empty() {
        return None;
    }

    if !has_assistant_label(prompt) {
        // No reply in the transcript at all. The one case with evidence:
        // the first stored message sent again, alone.
        let first = history.first()?;
        let bare = prompt.trim();
        let stored = first.content.trim();
        let unlabelled = bare.strip_prefix("User:").map(str::trim_start);
        // A client that sends only its new message may simply repeat its
        // first one, and that must not wipe its history. The UI's later
        // turns are stored with the `User:` label, so a labelled third
        // message (or no third message yet) is what marks a transcript
        // client, for which the first message alone means "start again".
        let transcript_client = history
            .get(2)
            .map_or(true, |m| m.role == "user" && m.content.starts_with("User:"));
        if first.role == "user"
            && transcript_client
            && !bare.is_empty()
            && (bare == stored || unlabelled == Some(stored))
        {
            return Some(TranscriptTurn {
                latest: bare.to_string(),
                keep_history: Some(0),
                aside: false,
            });
        }
        return None;
    }

    let last = replies.len() - 1;
    let ordinary = |end: usize| TranscriptTurn {
        latest: prompt[end..].trim().to_string(),
        keep_history: None,
        aside: false,
    };
    let aside = || TranscriptTurn {
        latest: prompt.trim().to_string(),
        keep_history: None,
        aside: true,
    };
    // A step back is accepted only in a transcript of the chat shape: nothing
    // before the first turn except `[...]` blocks. The history is cut after
    // the last reply still held and EVERYTHING after it becomes the new
    // message, so nothing the client sent is lost and the store agrees with
    // the client again from the next turn on. Without that shape (an
    // instruction to summarise in front, say) nothing is cut: an aside.
    let back_to = |end: usize, reply: usize| {
        let rest = prompt[end..].trim();
        if has_chat_preamble(prompt) {
            TranscriptTurn {
                latest: rest.to_string(),
                keep_history: Some(replies[reply].0 + 1),
                aside: false,
            }
        } else {
            aside()
        }
    };
    match align_replies(prompt, &replies, true) {
        // every stored reply, in order: an ordinary turn
        Ok(end) => Some(ordinary(end)),
        // The transcript begins with this conversation and holds its first
        // `held` replies, then departs from it.
        Err(held) if held >= 1 => {
            let end = align_replies(prompt, &replies[..held], true).ok()?;
            Some(back_to(end, held - 1))
        }
        // The first stored reply is not there: the UI has replaced the older
        // messages with a summary, so look for the replies it still sends.
        Err(_) => {
            if let Some(end) = align_replies_ending_at(prompt, &replies, last) {
                return Some(ordinary(end));
            }
            // The latest earlier reply that stands as a full turn. A run can
            // only end at a reply that is itself there, so one scan per reply
            // finds the candidate and the (costlier) run is walked once.
            for held in (0..last).rev() {
                if labelled_reply_end(prompt, replies[held].1, 0).is_none() {
                    continue;
                }
                if let Some(end) = align_replies_ending_at(prompt, &replies, held) {
                    return Some(back_to(end, held));
                }
            }
            // no reply stands as a full turn; is any of them there at all?
            if replies
                .iter()
                .any(|(_, reply)| reply_after_label(prompt, reply, 0).is_some())
            {
                return Some(aside());
            }
            None
        }
    }
}

/// Whether `prompt` has a line that starts with the `Assistant:` label.
fn has_assistant_label(prompt: &str) -> bool {
    prompt.starts_with("Assistant:") || prompt.contains("\nAssistant:")
}

/// The text before the first turn of `prompt` is empty or made of the UI's
/// `[...]` blocks (`[Instructions]`, `[Response style]`,
/// `[Conversation summary]`), as in every chat transcript the UI sends. A
/// free-text opening (an instruction to summarise, for example) is not.
fn has_chat_preamble(prompt: &str) -> bool {
    let first_turn = ["User:", "Assistant:"]
        .iter()
        .filter_map(|label| {
            if prompt.starts_with(label) {
                Some(0)
            } else {
                prompt.find(&format!("\n{label}")).map(|p| p + 1)
            }
        })
        .min();
    let before = match first_turn {
        Some(pos) => prompt[..pos].trim(),
        None => return false,
    };
    before.is_empty() || before.starts_with('[')
}

/// Start and end of the first occurrence of `reply` at or after `from` that
/// stands directly after an `Assistant:` label at a line start (white space
/// aside), whatever follows it.
fn reply_after_label(prompt: &str, reply: &str, from: usize) -> Option<(usize, usize)> {
    let mut search = from;
    while let Some(pos) = prompt[search..].find(reply) {
        let start = search + pos;
        let end = start + reply.len();
        let before = prompt[..start].trim_end();
        if let Some(head) = before.strip_suffix("Assistant:") {
            if head.is_empty() || head.ends_with('\n') {
                return Some((start, end));
            }
        }
        // step to the next character boundary after this occurrence's start
        search = start + prompt[start..].chars().next().map_or(1, |c| c.len_utf8());
    }
    None
}

/// End of the first occurrence of `reply` at or after `from` that stands
/// directly after an `Assistant:` label at a line start and directly before a
/// `User:` label (white space aside).
fn labelled_reply_end(prompt: &str, reply: &str, from: usize) -> Option<usize> {
    let mut search = from;
    while let Some((start, end)) = reply_after_label(prompt, reply, search) {
        if prompt[end..].trim_start().starts_with("User:") {
            return Some(end);
        }
        search = start + prompt[start..].chars().next().map_or(1, |c| c.len_utf8());
    }
    None
}

/// Walk `replies` (stored order) through the transcript from its start, each
/// after the one before. `Ok(end of the last)`, or `Err(index)` of the first
/// reply that is not there. A reply is tried as stored, then as shown
/// without its thinking block, then as a partial copy (the client holds only
/// its beginning) in the next `Assistant:` turn. The partial form needs a
/// known place: it is tried for the first reply of the walk only when
/// `from_conversation_start` says that reply is the conversation's first.
fn align_replies(
    prompt: &str,
    replies: &[(usize, &str)],
    from_conversation_start: bool,
) -> Result<usize, usize> {
    let mut cursor = 0usize;
    for (k, (_, stored)) in replies.iter().enumerate() {
        let shown = strip_think_block(stored);
        let found = labelled_reply_end(prompt, stored, cursor)
            .or_else(|| {
                if shown != *stored && !shown.is_empty() {
                    labelled_reply_end(prompt, shown, cursor)
                } else {
                    None
                }
            })
            .or_else(|| {
                if k > 0 || from_conversation_start {
                    partial_reply_end(prompt, stored, cursor)
                } else {
                    None
                }
            });
        match found {
            Some(end) => cursor = end,
            None => return Err(k),
        }
    }
    Ok(cursor)
}

/// The longest run of stored replies ending at `replies[j]` that the
/// transcript holds in order; the end of `replies[j]` in it, or `None` when
/// that reply is not there.
fn align_replies_ending_at(prompt: &str, replies: &[(usize, &str)], j: usize) -> Option<usize> {
    let mut start = 0usize;
    loop {
        match align_replies(prompt, &replies[start..=j], start == 0) {
            Ok(end) => return Some(end),
            Err(_) if start == j => return None,
            Err(k) => start = (start + k + 1).min(j),
        }
    }
}

/// The client's copy of a reply when it is only a beginning of the stored
/// one: the first `Assistant:` turn after `from` (the end
/// of the reply before it) whose text, up to the next `User:` turn, is a
/// prefix of `stored`. Returns the end of that copy.
fn partial_reply_end(prompt: &str, stored: &str, from: usize) -> Option<usize> {
    let rest = &prompt[from..];
    let label = if from == 0 && rest.starts_with("Assistant:") {
        0
    } else {
        rest.find("\nAssistant:")? + 1
    };
    let text_start = from + label + "Assistant:".len();
    let text_end = text_start + prompt[text_start..].find("\nUser:")?;
    let copy = prompt[text_start..text_end].trim();
    // An EMPTY copy is no evidence: a turn whose reply never came looks the
    // same, and taking it for this reply would hide a step back.
    if !copy.is_empty() && stored.starts_with(copy) {
        Some(text_end)
    } else {
        None
    }
}

/// Tokens the fixed parts of a prompt are allowed for in
/// [`stable_history_start`]: the system message with the reasoning sentence
/// and the generation prefix.
/// The number of stored messages [`build_prompt_with_context`] renders.
pub const LAST_TEN_RULE: usize = 10;

pub const HISTORY_FIXED_OVERHEAD_TOKENS: usize = 128;
/// Tokens of template markers allowed per message (`<|im_start|>role\n` and
/// `<|im_end|>\n`).
pub const HISTORY_MESSAGE_OVERHEAD_TOKENS: usize = 8;

/// Index of the first history message to render, for session context reuse
/// (UKH1 U10, plan D22d).
///
/// `history` is (is_user, content tokens) per stored message, oldest first;
/// `current_tokens` is the new user message. Everything is kept while it fits
/// the budget `n_ctx - n_ctx/8` (the eighth is the reply's room). Past that the
/// oldest messages go in steps of half the budget, and the window starts at a
/// user message. Because the conversation only grows, the start only moves
/// forward and stays where it is between steps, so consecutive prompts share
/// their beginning (which a sliding window never does).
pub fn stable_history_start(
    history: &[(bool, usize)],
    current_tokens: usize,
    n_ctx: usize,
) -> usize {
    stable_history_start_within(history, current_tokens, n_ctx - n_ctx / 8)
}

/// [`stable_history_start`] against a `budget` handed in (KA1, plan D6: the
/// budget the live attachments leave). A budget of 0 leaves every stored
/// message out.
pub fn stable_history_start_within(
    history: &[(bool, usize)],
    current_tokens: usize,
    budget: usize,
) -> usize {
    let step = (budget / 2).max(1);
    let cost = |tokens: usize| tokens + HISTORY_MESSAGE_OVERHEAD_TOKENS;
    let total: usize = HISTORY_FIXED_OVERHEAD_TOKENS
        + cost(current_tokens)
        + history.iter().map(|(_, t)| cost(*t)).sum::<usize>();
    if total <= budget {
        return 0;
    }
    let to_drop = (total - budget).div_ceil(step) * step;
    let mut dropped = 0usize;
    for (i, (is_user, tokens)) in history.iter().enumerate() {
        if dropped >= to_drop && *is_user {
            return i;
        }
        dropped += cost(*tokens);
    }
    history.len()
}

/// Estimate token count for context
pub fn count_context_tokens(context: &[Message]) -> usize {
    context
        .iter()
        .map(|msg| (msg.content.len() + msg.role.len()) / 4)
        .sum()
}

/// Check if context is within limits
pub fn is_context_within_limits(context: &[Message], max_tokens: usize) -> bool {
    count_context_tokens(context) <= max_tokens
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_build_prompt_with_empty_context() {
        // Set template to default for predictable test output
        std::env::set_var("MODEL_CHAT_TEMPLATE", "default");

        let context = vec![];
        let prompt = "Hello";
        let result = build_prompt_with_context(&context, prompt, None);

        // Should contain user message and assistant prompt
        assert!(result.contains("Hello"));
        assert!(result.contains("Assistant:"));
    }

    #[test]
    fn test_build_prompt_harmony_format() {
        // Set template to harmony
        std::env::set_var("MODEL_CHAT_TEMPLATE", "harmony");

        let context = vec![];
        let prompt = "Hello";
        let result = build_prompt_with_context(&context, prompt, None);

        // Should use Harmony format (GPT-OSS-20B compatible)
        // Harmony uses: <|start|>role<|message|>content<|end|>
        assert!(result.contains("<|start|>user<|message|>"));
        assert!(result.contains("Hello"));
        assert!(result.contains("<|end|>"));
        assert!(result.contains("<|start|>assistant"));
    }

    #[test]
    fn test_token_counting() {
        let context = vec![Message {
            role: "user".to_string(),
            content: "test message".to_string(),
            timestamp: None,
        }];
        let tokens = count_context_tokens(&context);
        assert!(tokens > 0);
    }

    #[test]
    fn test_is_prompt_already_formatted_harmony() {
        // Harmony format markers
        assert!(is_prompt_already_formatted(
            "<|start|>user<|message|>Hello<|end|>"
        ));
        assert!(is_prompt_already_formatted(
            "Some text with <|message|> in it"
        ));
        assert!(is_prompt_already_formatted("Ending with <|end|>"));
    }

    #[test]
    fn test_is_prompt_already_formatted_chatml() {
        // ChatML format markers
        assert!(is_prompt_already_formatted(
            "<|im_start|>user\nHello<|im_end|>"
        ));
        assert!(is_prompt_already_formatted("Text with <|im_end|> marker"));
    }

    #[test]
    fn test_is_prompt_already_formatted_llama2() {
        // Llama2 format markers
        assert!(is_prompt_already_formatted("[INST] Hello [/INST]"));
        assert!(is_prompt_already_formatted("Text with [INST] marker"));
    }

    #[test]
    fn test_is_prompt_not_formatted() {
        // Plain text should not be considered formatted
        assert!(!is_prompt_already_formatted("Hello, how are you?"));
        assert!(!is_prompt_already_formatted("What is 2+2?"));
        assert!(!is_prompt_already_formatted("Tell me about Iron Man movie"));
    }

    #[test]
    fn test_strip_harmony_markers() {
        // Test stripping Harmony format markers
        let input = "<|start|>user<|message|>What is 2+2?<|end|>";
        let result = strip_chat_template_markers(input);
        assert_eq!(result, "What is 2+2?");

        // Test with channel markers
        let input2 = "<|start|>assistant<|channel|>final<|message|>Hello world<|end|>";
        let result2 = strip_chat_template_markers(input2);
        assert_eq!(result2, "Hello world");
    }

    #[test]
    fn test_strip_chatml_markers() {
        // Test stripping ChatML format markers
        let input = "<|im_start|>user\nWhat is 2+2?<|im_end|>";
        let result = strip_chat_template_markers(input);
        assert_eq!(result, "What is 2+2?");
    }

    #[test]
    fn test_strip_llama2_markers() {
        // Test stripping Llama2 format markers
        let input = "[INST] What is 2+2? [/INST]";
        let result = strip_chat_template_markers(input);
        assert_eq!(result, "What is 2+2?");
    }

    #[test]
    fn test_strip_glm4_markers() {
        let input = "<|system|>\nYou are helpful.\n<|user|>\nWhat is 2+2?\n<|assistant|>\n";
        let result = strip_chat_template_markers(input);
        assert_eq!(result, "You are helpful.\nWhat is 2+2?");
    }

    #[test]
    fn test_strip_glm4_preserves_content() {
        let input = "<|user|>\nHello world\n";
        let result = strip_chat_template_markers(input);
        assert_eq!(result, "Hello world");
    }

    #[test]
    fn test_strip_glm4_no_false_positives() {
        // Plain text mentioning user should NOT be stripped
        let input = "The user asked a question";
        let result = strip_chat_template_markers(input);
        assert_eq!(result, input);
    }

    #[test]
    fn test_is_formatted_glm4() {
        assert!(is_prompt_already_formatted(
            "<|system|>\nYou are helpful.\n<|user|>\nHello\n"
        ));
    }

    #[test]
    fn test_is_formatted_glm4_negative() {
        // Just <|user|> alone should NOT trigger (needs both <|system|> and <|user|>)
        assert!(!is_prompt_already_formatted("The <|user|> typed something"));
    }

    #[test]
    fn test_strip_preserves_plain_text() {
        // Plain text should remain unchanged
        let input = "What is the plot of Iron Man?";
        let result = strip_chat_template_markers(input);
        assert_eq!(result, input);
    }

    #[test]
    fn test_build_prompt_strips_and_reformats() {
        std::env::set_var("MODEL_CHAT_TEMPLATE", "harmony");

        let context = vec![];
        // SDK sends pre-formatted prompt
        let pre_formatted_prompt = "<|start|>user<|message|>What is 2+2?<|end|>";

        let result = build_prompt_with_context(&context, pre_formatted_prompt, None);

        // Should strip markers and reformat properly
        assert!(result.contains("<|start|>user<|message|>What is 2+2?<|end|>"));
        // Verify it does NOT have double formatting
        assert!(!result.contains("<|start|>user<|message|><|start|>user<|message|>"));
    }

    #[test]
    fn test_build_prompt_strips_context_messages() {
        std::env::set_var("MODEL_CHAT_TEMPLATE", "harmony");

        // Context contains pre-formatted message (simulating SDK behavior)
        let context = vec![Message {
            role: "user".to_string(),
            content: "<|start|>user<|message|>Previous question<|end|>".to_string(),
            timestamp: None,
        }];
        let prompt = "Follow-up question";

        let result = build_prompt_with_context(&context, prompt, None);

        // Should contain properly formatted messages without double markers
        assert!(result.contains("Previous question"));
        assert!(result.contains("Follow-up question"));
        // Verify no double formatting
        assert!(!result.contains("<|start|>user<|message|><|start|>user<|message|>"));
        // Count occurrences of user message marker - should be exactly 2 (one for each message)
        let user_marker_count = result.matches("<|start|>user<|message|>").count();
        assert_eq!(
            user_marker_count, 2,
            "Expected exactly 2 user message markers, got {}",
            user_marker_count
        );
    }

    #[test]
    fn test_build_prompt_formats_plain_text() {
        std::env::set_var("MODEL_CHAT_TEMPLATE", "harmony");

        let context = vec![];
        let plain_prompt = "What is the plot of Iron Man?";

        let result = build_prompt_with_context(&context, plain_prompt, None);

        // Should format with Harmony template
        assert!(result.contains("<|start|>user<|message|>"));
        assert!(result.contains("What is the plot of Iron Man?"));
        assert!(result.contains("<|end|>"));
        // Verify it does NOT have double user prefix
        assert!(!result.contains("<|start|>user<|message|><|start|>user<|message|>"));
    }

    // === Thinking Mode Tests (v8.17.0) ===

    #[test]
    fn test_harmony_thinking_high_injects_reasoning_high() {
        std::env::set_var("MODEL_CHAT_TEMPLATE", "harmony");
        std::env::remove_var("DEFAULT_THINKING_MODE");
        let result = build_prompt_with_context(&[], "Hello", Some("high"));
        assert!(
            result.contains("Reasoning: high"),
            "Expected 'Reasoning: high' in: {}",
            result
        );
    }

    #[test]
    fn test_harmony_thinking_disabled_injects_reasoning_none() {
        std::env::set_var("MODEL_CHAT_TEMPLATE", "harmony");
        std::env::remove_var("DEFAULT_THINKING_MODE");
        let result = build_prompt_with_context(&[], "Hello", Some("disabled"));
        assert!(
            result.contains("Reasoning: none"),
            "Expected 'Reasoning: none' in: {}",
            result
        );
    }

    #[test]
    fn test_harmony_no_thinking_preserves_default_medium() {
        std::env::set_var("MODEL_CHAT_TEMPLATE", "harmony");
        std::env::remove_var("DEFAULT_THINKING_MODE");
        let result = build_prompt_with_context(&[], "Hello", None);
        assert!(
            result.contains("Reasoning: medium"),
            "Expected 'Reasoning: medium' in: {}",
            result
        );
    }

    #[test]
    fn test_harmony_user_system_message_with_reasoning_not_overridden() {
        std::env::set_var("MODEL_CHAT_TEMPLATE", "harmony");
        std::env::remove_var("DEFAULT_THINKING_MODE");
        let context = vec![Message {
            role: "system".to_string(),
            content: "You are helpful.\n\nReasoning: low".to_string(),
            timestamp: None,
        }];
        let result = build_prompt_with_context(&context, "Hello", Some("high"));
        assert!(
            result.contains("Reasoning: low"),
            "Should preserve user's Reasoning: low"
        );
        assert!(
            !result.contains("Reasoning: high"),
            "Should NOT inject Reasoning: high"
        );
    }

    #[test]
    fn test_glm4_thinking_enabled_prepends_think_tag() {
        std::env::set_var("MODEL_CHAT_TEMPLATE", "glm4");
        std::env::remove_var("DEFAULT_THINKING_MODE");
        let result = build_prompt_with_context(&[], "Hello", Some("enabled"));
        assert!(
            result.contains("/think\n"),
            "Expected /think prefix in: {}",
            result
        );
    }

    #[test]
    fn test_glm4_thinking_disabled_skips_injection() {
        std::env::set_var("MODEL_CHAT_TEMPLATE", "glm4");
        std::env::remove_var("DEFAULT_THINKING_MODE");
        let result = build_prompt_with_context(&[], "Hello", Some("disabled"));
        assert!(
            !result.contains("/no_think"),
            "Disabled should NOT inject /no_think: {}",
            result
        );
        // v8.22.5: </think> is now part of the GLM-4 template (official disable mechanism),
        // so we check for the old /think injection, not the template's </think>
        assert!(
            !result.contains("\n/think"),
            "Disabled should NOT inject /think prefix: {}",
            result
        );
        // Should still have the official </think> disable marker
        assert!(
            result.ends_with("<|assistant|>\n</think>"),
            "Should use official GLM-4 thinking disable: {}",
            result
        );
    }

    #[test]
    fn test_glm4_default_no_auto_think() {
        // v8.22.5: GLM-4 uses official </think> mechanism to disable thinking.
        std::env::set_var("MODEL_CHAT_TEMPLATE", "glm4");
        std::env::remove_var("DEFAULT_THINKING_MODE");
        let result = build_prompt_with_context(&[], "Hello", None);
        // Should NOT have old-style /think injection
        assert!(
            !result.contains("\n/think\n"),
            "GLM-4 must NOT auto-inject /think prefix: {}",
            result
        );
        // Should have official </think> disable marker
        assert!(
            result.ends_with("<|assistant|>\n</think>"),
            "GLM-4 should use official </think> to disable thinking: {}",
            result
        );
    }

    // === v8.46.0 Qwen (ChatML) reasoning-effort control ===

    #[test]
    fn test_chatml_thinking_low_injects_qwen_low_instruction() {
        std::env::set_var("MODEL_CHAT_TEMPLATE", "chatml");
        std::env::remove_var("DEFAULT_THINKING_MODE");
        let result = build_prompt_with_context(&[], "Hello", Some("low"));
        assert!(
            result.contains(
                "Reasoning effort is set to low. Keep your thinking brief and focused, \
                 moving directly to the conclusion without unnecessary elaboration."
            ),
            "Expected Qwen's verbatim low instruction in: {}",
            result
        );
        assert!(
            result.contains("<|im_start|>system\nReasoning effort is set to low."),
            "Instruction must lead a system message: {}",
            result
        );
    }

    #[test]
    fn test_chatml_thinking_high_injects_qwen_xhigh_instruction() {
        std::env::set_var("MODEL_CHAT_TEMPLATE", "chatml");
        std::env::remove_var("DEFAULT_THINKING_MODE");
        let result = build_prompt_with_context(&[], "Hello", Some("high"));
        assert!(
            result.contains("Reasoning effort is set to xhigh."),
            "Expected xhigh instruction in: {}",
            result
        );
    }

    #[test]
    fn test_chatml_thinking_medium_injects_nothing() {
        // Qwen's template sets no instruction for medium; inventing one would
        // feed the model text it was never tuned on.
        std::env::set_var("MODEL_CHAT_TEMPLATE", "chatml");
        std::env::remove_var("DEFAULT_THINKING_MODE");
        let result = build_prompt_with_context(&[], "Hello", Some("medium"));
        assert!(
            !result.contains("Reasoning effort is set to"),
            "medium must not inject an instruction: {}",
            result
        );
        assert!(
            !result.contains("<|im_start|>system"),
            "medium must not fabricate a system message: {}",
            result
        );
    }

    #[test]
    fn test_chatml_thinking_disabled_prefills_empty_think_block() {
        std::env::set_var("MODEL_CHAT_TEMPLATE", "chatml");
        std::env::remove_var("DEFAULT_THINKING_MODE");
        let result = build_prompt_with_context(&[], "Hello", Some("disabled"));
        assert!(
            result.ends_with("<|im_start|>assistant\n<think>\n\n</think>\n\n"),
            "disabled must prefill an empty think block on the assistant turn: {}",
            result
        );
        assert!(
            !result.contains("Reasoning effort is set to"),
            "disabled must not also inject a reasoning instruction: {}",
            result
        );
    }

    #[test]
    fn test_chatml_no_thinking_mode_unchanged() {
        // Regression guard: with no mode set the ChatML path must behave exactly
        // as it did before v8.46.0, so Qwen3.6 hosts see no change.
        std::env::set_var("MODEL_CHAT_TEMPLATE", "chatml");
        std::env::remove_var("DEFAULT_THINKING_MODE");
        let result = build_prompt_with_context(&[], "Hello", None);
        assert_eq!(
            result, "<|im_start|>user\nHello<|im_end|>\n<|im_start|>assistant\n",
            "Unset thinking mode must leave the ChatML prompt untouched"
        );
    }

    #[test]
    fn test_chatml_instruction_leads_existing_system_message() {
        std::env::set_var("MODEL_CHAT_TEMPLATE", "chatml");
        std::env::remove_var("DEFAULT_THINKING_MODE");
        let context = vec![Message {
            role: "system".to_string(),
            content: "You are a helpful assistant.".to_string(),
            timestamp: None,
        }];
        let result = build_prompt_with_context(&context, "Hello", Some("low"));
        assert!(
            result.contains("<|im_start|>system\nReasoning effort is set to low."),
            "Instruction must lead the system message: {}",
            result
        );
        assert!(
            result.contains("\n\nYou are a helpful assistant.<|im_end|>"),
            "Caller's system content must survive, separated by a blank line: {}",
            result
        );
    }

    #[test]
    fn test_chatml_env_var_default_thinking_mode() {
        std::env::set_var("MODEL_CHAT_TEMPLATE", "chatml");
        std::env::set_var("DEFAULT_THINKING_MODE", "low");
        let result = build_prompt_with_context(&[], "Hello", None);
        std::env::remove_var("DEFAULT_THINKING_MODE");
        assert!(
            result.contains("Reasoning effort is set to low."),
            "DEFAULT_THINKING_MODE must drive the ChatML path: {}",
            result
        );
    }

    #[test]
    fn test_default_template_thinking_ignored() {
        std::env::set_var("MODEL_CHAT_TEMPLATE", "default");
        std::env::remove_var("DEFAULT_THINKING_MODE");
        let with_thinking = build_prompt_with_context(&[], "Hello", Some("high"));
        let without_thinking = build_prompt_with_context(&[], "Hello", None);
        assert_eq!(with_thinking, without_thinking);
    }

    #[test]
    fn test_env_var_default_thinking_mode() {
        std::env::set_var("MODEL_CHAT_TEMPLATE", "harmony");
        std::env::set_var("DEFAULT_THINKING_MODE", "high");
        let result = build_prompt_with_context(&[], "Hello", None);
        std::env::remove_var("DEFAULT_THINKING_MODE");
        assert!(
            result.contains("Reasoning: high"),
            "Expected env var default 'Reasoning: high' in: {}",
            result
        );
    }

    #[test]
    fn test_explicit_thinking_overrides_env_var() {
        std::env::set_var("MODEL_CHAT_TEMPLATE", "harmony");
        std::env::set_var("DEFAULT_THINKING_MODE", "low");
        let result = build_prompt_with_context(&[], "Hello", Some("high"));
        std::env::remove_var("DEFAULT_THINKING_MODE");
        assert!(
            result.contains("Reasoning: high"),
            "Explicit should override env var"
        );
    }

    // === v8.17.1 Bugfix Tests ===

    #[test]
    fn test_empty_string_thinking_mode_treated_as_none() {
        std::env::set_var("MODEL_CHAT_TEMPLATE", "harmony");
        std::env::set_var("DEFAULT_THINKING_MODE", "");
        let result = build_prompt_with_context(&[], "Hello", None);
        std::env::remove_var("DEFAULT_THINKING_MODE");
        assert!(
            result.contains("Reasoning: medium"),
            "Empty env var should fall through to template default: {}",
            result
        );
        assert!(
            result.contains("Valid channels"),
            "Empty env var must preserve full default system prompt: {}",
            result
        );
    }

    #[test]
    fn test_explicit_empty_string_treated_as_none() {
        std::env::set_var("MODEL_CHAT_TEMPLATE", "harmony");
        std::env::remove_var("DEFAULT_THINKING_MODE");
        let result = build_prompt_with_context(&[], "Hello", Some(""));
        assert!(
            result.contains("Reasoning: medium"),
            "Explicit empty string should fall through to template default: {}",
            result
        );
        assert!(
            result.contains("Valid channels"),
            "Explicit empty string must preserve full default system prompt: {}",
            result
        );
    }

    #[test]
    fn test_harmony_thinking_high_preserves_valid_channels() {
        std::env::set_var("MODEL_CHAT_TEMPLATE", "harmony");
        std::env::remove_var("DEFAULT_THINKING_MODE");
        let result = build_prompt_with_context(&[], "Hello", Some("high"));
        assert!(
            result.contains("Reasoning: high"),
            "Expected Reasoning: high in: {}",
            result
        );
        assert!(
            result.contains("Valid channels: analysis, commentary, final"),
            "thinking=high must preserve full system prompt with Valid channels: {}",
            result
        );
    }

    #[test]
    fn test_harmony_thinking_disabled_preserves_valid_channels() {
        std::env::set_var("MODEL_CHAT_TEMPLATE", "harmony");
        std::env::remove_var("DEFAULT_THINKING_MODE");
        let result = build_prompt_with_context(&[], "Hello", Some("disabled"));
        assert!(
            result.contains("Reasoning: none"),
            "Expected Reasoning: none in: {}",
            result
        );
        assert!(
            result.contains("Valid channels: analysis, commentary, final"),
            "thinking=disabled must preserve full system prompt with Valid channels: {}",
            result
        );
    }

    // === v8.17.2 Conciseness Directive Tests ===

    #[test]
    fn test_harmony_thinking_off_includes_conciseness_directive() {
        std::env::set_var("MODEL_CHAT_TEMPLATE", "harmony");
        std::env::remove_var("DEFAULT_THINKING_MODE");
        let result = build_prompt_with_context(&[], "Hello", Some("disabled"));
        assert!(
            result.contains("Provide brief, direct answers"),
            "thinking=disabled should include conciseness directive: {}",
            result
        );
        assert!(
            result.contains("Reasoning: none"),
            "Expected Reasoning: none"
        );
        assert!(
            result.contains("Valid channels"),
            "Must preserve full system prompt"
        );
    }

    #[test]
    fn test_harmony_thinking_with_env_default_preserves_system_prompt() {
        std::env::set_var("MODEL_CHAT_TEMPLATE", "harmony");
        std::env::set_var("DEFAULT_THINKING_MODE", "high");
        let result = build_prompt_with_context(&[], "Hello", None);
        std::env::remove_var("DEFAULT_THINKING_MODE");
        assert!(
            result.contains("Reasoning: high"),
            "Expected Reasoning: high in: {}",
            result
        );
        assert!(
            result.contains("You are a helpful AI assistant"),
            "Env default must preserve full default system prompt: {}",
            result
        );
    }

    #[test]
    fn test_glm4_rag_context_in_prompt_preserves_context() {
        std::env::set_var("MODEL_CHAT_TEMPLATE", "glm4");
        std::env::remove_var("DEFAULT_THINKING_MODE");
        let rag_prompt = "[Relevant Context]\nPlatformless AI is a decentralized compute marketplace.\n[End Context]\n\nWhat is Platformless AI?";
        let result = build_prompt_with_context(&[], rag_prompt, None);
        // v8.22.0: System prompt is simple (no RAG instruction)
        assert!(
            result.contains("You are a helpful assistant"),
            "GLM-4 should have simple system prompt: {}",
            result
        );
        // The RAG context should be in the user message
        assert!(
            result.contains("Platformless AI is a decentralized compute marketplace"),
            "RAG context should be preserved in user message: {}",
            result
        );
    }

    // === UKH1 U10 (plan D22d, D22e) ===

    fn msg(role: &str, content: &str) -> Message {
        Message {
            role: role.to_string(),
            content: content.to_string(),
            timestamp: None,
        }
    }

    #[test]
    fn test_d22e_short_repeated_reply_takes_the_last_labelled_occurrence() {
        // The reply "Yes." also ends turn 1. First-occurrence matching returned
        // "User: q2\n\nAssistant: Yes.\n\nUser: q3" as the new message.
        let history = vec![
            msg("user", "q1"),
            msg("assistant", "Yes."),
            msg("user", "User: q2"),
            msg("assistant", "Yes."),
        ];
        let prompt = "User: q1\n\nAssistant: Yes.\n\nUser: q2\n\nAssistant: Yes.\n\nUser: q3";
        assert_eq!(extract_latest_user_message(prompt, &history), "User: q3");
    }

    #[test]
    fn test_d22e_reply_text_inside_the_document_is_not_the_split_point() {
        let history = vec![
            msg("user", "The code is 7 and the gain is 7."),
            msg("assistant", "7"),
        ];
        let prompt = "User: The code is 7 and the gain is 7.\n\nAssistant: 7\n\nUser: why?";
        assert_eq!(extract_latest_user_message(prompt, &history), "User: why?");
    }

    #[test]
    fn test_d22e_reply_inlined_without_its_thinking_is_found() {
        let stored = "<think>\nThe user asks for the capital.\n</think>\n\nWarsaw.";
        let history = vec![msg("user", "Capital of Poland?"), msg("assistant", stored)];
        let prompt = "User: Capital of Poland?\n\nAssistant: Warsaw.\n\nUser: And of France?";
        assert_eq!(
            extract_latest_user_message(prompt, &history),
            "User: And of France?"
        );
    }

    #[test]
    fn test_d22e_reply_inlined_with_its_thinking_is_unchanged() {
        let stored = "<think>\nThe user asks for the capital.\n</think>\n\nWarsaw.";
        let history = vec![msg("user", "Capital of Poland?"), msg("assistant", stored)];
        let prompt =
            format!("User: Capital of Poland?\n\nAssistant: {stored}\n\nUser: And of France?");
        assert_eq!(
            extract_latest_user_message(&prompt, &history),
            "User: And of France?"
        );
    }

    #[test]
    fn test_d22e_unlabelled_transcript_keeps_first_occurrence_rule() {
        // No "User:" labels: the pre-8.67.3 rule (first occurrence) still applies.
        let history = vec![msg("user", "Q1"), msg("assistant", "A1")];
        let prompt = "Q1\n\nA1\n\nQ2 mentions A1 again\n\nmore";
        assert_eq!(
            extract_latest_user_message(prompt, &history),
            "Q2 mentions A1 again\n\nmore"
        );
    }

    #[test]
    fn test_d22e_reply_that_is_only_thinking_falls_back_to_the_whole_prompt() {
        let history = vec![
            msg("user", "q1"),
            msg("assistant", "<think>\nstill thinking"),
        ];
        let prompt = "User: q1\n\nAssistant: \n\nUser: q2";
        assert_eq!(extract_latest_user_message(prompt, &history), prompt);
    }

    #[test]
    fn test_d22e_pasted_transcript_does_not_cut_the_new_message() {
        // The user pastes text that holds the last reply followed by a
        // "User:" line. The split must stay at the REAL inlined reply.
        let history = vec![msg("user", "q1"), msg("assistant", "Done.")];
        let new_message =
            "User: look at this log:\nAssistant: Done.\n\nUser: thanks\nwhat went wrong?";
        let prompt = format!("User: q1\n\nAssistant: Done.\n\n{new_message}");
        assert_eq!(extract_latest_user_message(&prompt, &history), new_message);
    }

    #[test]
    fn test_d22e_one_letter_reply_is_not_matched_inside_the_label() {
        let history = vec![msg("user", "Pick A or B."), msg("assistant", "A")];
        let prompt = "User: Pick A or B.\n\nAssistant: A\n\nUser: why A?";
        assert_eq!(
            extract_latest_user_message(prompt, &history),
            "User: why A?"
        );
    }

    #[test]
    fn test_d22e_repeated_user_messages_and_replies_align_in_order() {
        let history = vec![
            msg("user", "continue"),
            msg("assistant", "Part 1."),
            msg("user", "User: continue"),
            msg("assistant", "Part 2."),
            msg("user", "User: continue"),
            msg("assistant", "Part 1."),
        ];
        let prompt = "User: continue\n\nAssistant: Part 1.\n\nUser: continue\n\nAssistant: Part 2.\n\nUser: continue\n\nAssistant: Part 1.\n\nUser: continue";
        assert_eq!(
            extract_latest_user_message(prompt, &history),
            "User: continue"
        );
    }

    #[test]
    fn test_d22e_earlier_reply_shown_without_thinking_still_aligns() {
        let history = vec![
            msg("user", "q1"),
            msg("assistant", "<think>\nhm\n</think>\n\nYes."),
            msg("user", "User: q2"),
            msg("assistant", "<think>\nhm again\n</think>\n\nYes."),
        ];
        let prompt = "User: q1\n\nAssistant: Yes.\n\nUser: q2\n\nAssistant: Yes.\n\nUser: q3";
        assert_eq!(extract_latest_user_message(prompt, &history), "User: q3");
    }

    #[test]
    fn test_d22e_message_alone_keeps_the_rule_before_8_67_3() {
        // A client that sends only the new message: the stored conversation
        // is not in the prompt, so nothing is aligned and nothing is cut.
        let history = vec![
            msg("user", "What is a holdover oscillator?"),
            msg(
                "assistant",
                "A clock that keeps time when the reference is lost.",
            ),
        ];
        let prompt = "What is a holdover oscillator? I mean in a base station.";
        assert_eq!(extract_latest_user_message(prompt, &history), prompt);
    }

    #[test]
    fn test_d22e_whole_transcript_stored_after_a_restart_aligns_next_turn() {
        // After a node restart the history is empty, so the whole transcript
        // is stored as one user message; the next turn must still split.
        let blob = "User: q1\n\nAssistant: a1\n\nUser: q2";
        let history = vec![msg("user", blob), msg("assistant", "a2")];
        let prompt = format!("{blob}\n\nAssistant: a2\n\nUser: q3");
        assert_eq!(extract_latest_user_message(&prompt, &history), "User: q3");
    }

    // === reconcile_transcript (plan D22i) ===

    /// The UI's transcript for `turns` (user, reply) pairs, then `new`.
    fn transcript(turns: &[(&str, &str)], new: &str) -> String {
        let mut t = String::new();
        for (u, a) in turns {
            t.push_str(&format!("User: {u}\n\nAssistant: {a}\n\n"));
        }
        t.push_str(&format!("User: {new}"));
        t
    }

    /// The node's stored history for the same turns (first user message bare,
    /// later ones with the UI's label, as extraction stores them).
    fn stored(turns: &[(&str, &str)]) -> Vec<Message> {
        let mut h = Vec::new();
        for (i, (u, a)) in turns.iter().enumerate() {
            let user = if i == 0 {
                u.to_string()
            } else {
                format!("User: {u}")
            };
            h.push(msg("user", &user));
            h.push(msg("assistant", a));
        }
        h
    }

    const T: [(&str, &str); 4] = [
        (
            "first question",
            "<think>\nabout one\n</think>\n\nAnswer one.",
        ),
        (
            "second question",
            "<think>\nabout two\n</think>\n\nAnswer two.",
        ),
        ("third question", "Answer three."),
        (
            "fourth question",
            "<think>\nabout four\n</think>\n\nAnswer four.",
        ),
    ];

    #[test]
    fn test_d22i_ordinary_turn_keeps_history_and_returns_the_new_message() {
        let got = reconcile_transcript(&transcript(&T, "fifth"), &stored(&T)).unwrap();
        assert_eq!(got.latest, "User: fifth");
        assert_eq!(got.keep_history, None);
    }

    #[test]
    fn test_d22i_instruction_blocks_before_the_history_are_ignored() {
        let prompt = format!(
            "[Instructions]\nBe brief.\n\n[Response style]\nPlain.\n\n{}",
            transcript(&T, "fifth")
        );
        let got = reconcile_transcript(&prompt, &stored(&T)).unwrap();
        assert_eq!(got.latest, "User: fifth");
        assert_eq!(got.keep_history, None);
    }

    #[test]
    fn test_d22i_regenerating_the_last_reply_cuts_the_last_exchange() {
        // the UI sends the conversation up to the user message being answered again
        let prompt = transcript(&T[..3], "fourth question");
        let got = reconcile_transcript(&prompt, &stored(&T)).unwrap();
        assert_eq!(got.latest, "User: fourth question");
        assert_eq!(got.keep_history, Some(6));
    }

    #[test]
    fn test_d22i_editing_an_earlier_message_cuts_back_to_before_it() {
        let prompt = transcript(&T[..1], "second question, reworded");
        let got = reconcile_transcript(&prompt, &stored(&T)).unwrap();
        assert_eq!(got.latest, "User: second question, reworded");
        assert_eq!(got.keep_history, Some(2));
    }

    #[test]
    fn test_d22i_regenerating_the_first_reply_restarts_the_history() {
        for prompt in ["first question", "User: first question"] {
            let got = reconcile_transcript(prompt, &stored(&T)).unwrap();
            assert_eq!(got.latest, prompt);
            assert_eq!(got.keep_history, Some(0));
        }
    }

    #[test]
    fn test_d22i_a_message_alone_is_left_to_the_ordinary_extraction() {
        // a client that sends only its new message: no evidence of going back
        assert_eq!(reconcile_transcript("a new question", &stored(&T)), None);
        assert_eq!(
            reconcile_transcript("User: a new question", &stored(&T)),
            None
        );
        // and an empty history is never reconciled
        assert_eq!(reconcile_transcript(&transcript(&T, "x"), &[]), None);
    }

    #[test]
    fn test_d22i_summarised_older_messages_keep_the_fuller_stored_history() {
        // long chat: the UI sends a summary and the recent messages in full
        let prompt = format!(
            "[Conversation summary]\nThey discussed two questions.\n\n[Recent conversation]\n\n{}",
            transcript(&T[2..], "fifth")
        );
        let got = reconcile_transcript(&prompt, &stored(&T)).unwrap();
        assert_eq!(got.latest, "User: fifth");
        assert_eq!(got.keep_history, None);
    }

    #[test]
    fn test_d22i_summarised_and_regenerated_cuts_after_the_last_reply_still_sent() {
        let prompt = format!(
            "[Conversation summary]\nEarlier talk.\n\n[Recent conversation]\n\n{}",
            transcript(&T[1..3], "fourth question")
        );
        let got = reconcile_transcript(&prompt, &stored(&T)).unwrap();
        assert_eq!(got.latest, "User: fourth question");
        assert_eq!(got.keep_history, Some(6));
    }

    #[test]
    fn test_d22i_last_reply_received_only_in_part_is_not_a_rollback() {
        // the connection dropped mid-stream: the UI holds a beginning of the reply
        let mut cut = T;
        cut[3].1 = "<think>\nabout fo";
        let got = reconcile_transcript(&transcript(&cut, "fifth"), &stored(&T)).unwrap();
        assert_eq!(got.latest, "User: fifth");
        assert_eq!((got.keep_history, got.aside), (None, false));
        // An EMPTY copy is no evidence that the stored reply was ever sent (a
        // turn whose reply never came looks the same), and a DIFFERENT reply
        // is not a copy at all. Either way the client's text wins: the stored
        // last exchange goes, and everything after the last reply both sides
        // hold is the new message, so nothing the client sent is lost.
        for theirs in ["", "Something else entirely."] {
            cut[3].1 = theirs;
            let got = reconcile_transcript(&transcript(&cut, "fifth"), &stored(&T)).unwrap();
            assert_eq!(
                (got.keep_history, got.aside),
                (Some(6), false),
                "{theirs:?}"
            );
            assert!(
                got.latest
                    .starts_with("User: fourth question\n\nAssistant:"),
                "{theirs:?}"
            );
            assert!(got.latest.ends_with("\n\nUser: fifth"), "{theirs:?}");
            assert!(got.latest.contains(theirs));
        }
    }

    #[test]
    fn test_d22i_repeated_short_replies_count_from_the_start() {
        let turns = [("q1", "Yes."), ("q2", "Yes."), ("q3", "Yes.")];
        // ordinary
        let got = reconcile_transcript(&transcript(&turns, "q4"), &stored(&turns)).unwrap();
        assert_eq!((got.latest.as_str(), got.keep_history), ("User: q4", None));
        // regenerate turn 2: one "Yes." in the transcript means ONE reply is kept
        let got = reconcile_transcript(&transcript(&turns[..1], "q2"), &stored(&turns)).unwrap();
        assert_eq!(
            (got.latest.as_str(), got.keep_history),
            ("User: q2", Some(2))
        );
    }

    #[test]
    fn test_d22i_reply_cut_off_while_thinking_is_an_anchor_as_stored() {
        let turns = [
            ("q1", "<think>\nstill thinking when it was stopped"),
            ("q2", "Done."),
        ];
        let got = reconcile_transcript(&transcript(&turns, "q3"), &stored(&turns)).unwrap();
        assert_eq!((got.latest.as_str(), got.keep_history), ("User: q3", None));
    }

    #[test]
    fn test_d22i_pasted_transcript_in_the_new_message_is_kept_whole() {
        let new = "see this:\nAssistant: Answer four.\n\nUser: thanks\nwhat happened?";
        let got = reconcile_transcript(&transcript(&T, new), &stored(&T)).unwrap();
        assert_eq!(got.latest, format!("User: {new}"));
        assert_eq!(got.keep_history, None);
    }

    #[test]
    fn test_d22i_user_message_stored_with_file_text_does_not_break_the_reading() {
        // the UI sends an earlier file-carrying message back as typed text only
        let mut history = stored(&T);
        history[2].content =
            "User: second question\n\n[file report.txt]\nmany lines of file text".into();
        let got = reconcile_transcript(&transcript(&T, "fifth"), &history).unwrap();
        assert_eq!(
            (got.latest.as_str(), got.keep_history),
            ("User: fifth", None)
        );
    }

    #[test]
    fn test_d22i_foreign_labelled_transcript_is_left_alone() {
        let other = [("other q", "Other answer.")];
        assert_eq!(
            reconcile_transcript(&transcript(&other, "next"), &stored(&T)),
            None
        );
    }

    #[test]
    fn test_d22i_reply_text_must_stand_between_the_labels() {
        // the last reply's words inside a user message are not the reply
        let turns = [("q1", "A1."), ("is it 7 or 8?", "7")];
        let got = reconcile_transcript(&transcript(&turns, "why 7"), &stored(&turns)).unwrap();
        assert_eq!(
            (got.latest.as_str(), got.keep_history),
            ("User: why 7", None)
        );
        // regenerate turn 2: "7" occurs in the user message but not as a reply
        let got = reconcile_transcript(&transcript(&turns[..1], "is it 7 or 8?"), &stored(&turns))
            .unwrap();
        assert_eq!(
            (got.latest.as_str(), got.keep_history),
            ("User: is it 7 or 8?", Some(2))
        );
    }

    #[test]
    fn test_d22i_reply_words_before_a_user_label_but_not_after_an_assistant_label() {
        // going back to turn 2 with a message that holds the old reply's text
        // ("7") on a line of its own, followed by a "User:" line
        let turns = [("q1", "A1."), ("q2", "7")];
        for new in [
            "log:\n7\n\nUser: x\nwhat is it?",
            "my Assistant: 7\n\nUser: y\nwhy?",
        ] {
            let got = reconcile_transcript(&transcript(&turns[..1], new), &stored(&turns)).unwrap();
            assert_eq!(got.latest, format!("User: {new}"));
            assert_eq!(got.keep_history, Some(2));
        }
    }

    #[test]
    fn test_d22i_a_longer_reply_that_starts_like_the_stored_one_is_not_it() {
        // "Yes" stands after the label but is not the whole reply there: it is
        // no anchor (nothing is cut, no split inside the longer reply), and the
        // prompt is answered on its own
        let turns = [("q1", "Yes")];
        let prompt = "User: q1\n\nAssistant: Yes, but longer.\n\nUser: q2";
        let got = reconcile_transcript(prompt, &stored(&turns)).unwrap();
        assert!(got.aside);
        assert_eq!((got.latest.as_str(), got.keep_history), (prompt, None));
    }

    // === asides and the exact shape of a step back (plan D22j) ===

    const COMPACT: &str = "Summarize the following conversation concisely, preserving key facts, decisions, and code snippets needed for continuation. Keep under 500 words. Output ONLY the summary.";

    #[test]
    fn test_d22j_compaction_prompt_is_an_aside_and_cuts_nothing() {
        // the UI's context compaction: an instruction, then the OLDER messages
        // (here the first two exchanges of four), ending with a reply
        let older = "User: first question\n\nAssistant: <think>\nabout one\n</think>\n\nAnswer one.\n\nUser: second question\n\nAssistant: <think>\nabout two\n</think>\n\nAnswer two.";
        let prompt = format!("{COMPACT}\n\n{older}");
        let got = reconcile_transcript(&prompt, &stored(&T)).unwrap();
        assert!(got.aside, "a compaction prompt is not a turn of the chat");
        assert_eq!(got.keep_history, None, "and never a step back");
        assert_eq!(got.latest, prompt);
        // with a previous summary after the older messages
        let prompt = format!("{COMPACT}\n\n{older}\n\nPrevious summary:\nThey talked.");
        let got = reconcile_transcript(&prompt, &stored(&T)).unwrap();
        assert!(got.aside && got.keep_history.is_none());
    }

    #[test]
    fn test_d22j_compaction_prompt_ending_with_a_user_message_is_still_an_aside() {
        // the older part ends with a user message, so what follows the last
        // reply held is one user turn: only the free-text opening tells it
        // from a step back
        let prompt = format!("{COMPACT}\n\n{}", transcript(&T[..2], "third question"));
        let got = reconcile_transcript(&prompt, &stored(&T)).unwrap();
        assert!(got.aside);
        assert_eq!(got.keep_history, None);
        // the same turns WITHOUT the instruction are a step back (an edit or
        // regenerate of the third message)
        let got =
            reconcile_transcript(&transcript(&T[..2], "third question"), &stored(&T)).unwrap();
        assert_eq!((got.aside, got.keep_history), (false, Some(4)));
    }

    #[test]
    fn test_d22j_compaction_prompt_with_one_older_reply_is_an_aside() {
        // an 8 message chat: the older part is the first exchange only, and
        // its reply is the last thing in the prompt
        let prompt = format!(
            "{COMPACT}\n\nUser: first question\n\nAssistant: <think>\nabout one\n</think>\n\nAnswer one."
        );
        let got = reconcile_transcript(&prompt, &stored(&T)).unwrap();
        assert!(got.aside && got.keep_history.is_none());
    }

    #[test]
    fn test_d22j_turn_after_compaction_is_ordinary_and_keeps_the_full_history() {
        let prompt = format!(
            "[Conversation summary]\nThey discussed one and two.\n\n[Recent conversation]\n\n{}",
            transcript(&T[1..], "fifth")
        );
        let got = reconcile_transcript(&prompt, &stored(&T)).unwrap();
        assert_eq!(
            (got.latest.as_str(), got.keep_history, got.aside),
            ("User: fifth", None, false)
        );
    }

    #[test]
    fn test_d22j_an_earlier_reply_received_in_part_still_anchors() {
        // the connection dropped during the SECOND reply; two turns later the
        // UI still holds only its beginning
        let mut cut = T;
        cut[1].1 = "<think>\nabout tw";
        let got = reconcile_transcript(&transcript(&cut, "fifth"), &stored(&T)).unwrap();
        assert_eq!(
            (got.latest.as_str(), got.keep_history, got.aside),
            ("User: fifth", None, false)
        );
        // an EMPTY second reply anchors nothing: the store is cut back to the
        // first exchange and the rest of the transcript is the new message
        cut[1].1 = "";
        let got = reconcile_transcript(&transcript(&cut, "fifth"), &stored(&T)).unwrap();
        assert_eq!((got.keep_history, got.aside), (Some(2), false));
        assert!(got.latest.starts_with("User: second question"));
        assert!(got.latest.contains("Answer three.") && got.latest.ends_with("User: fifth"));
    }

    #[test]
    fn test_d22j_edit_that_pastes_a_transcript_keeps_the_whole_message() {
        // the edited message itself holds reply lines; it is still the edit of
        // the second message, and all of it is the new message
        let new = "compare with this:\nAssistant: something\n\nUser: else";
        let got = reconcile_transcript(&transcript(&T[..1], new), &stored(&T)).unwrap();
        assert_eq!(
            (got.latest, got.keep_history, got.aside),
            (format!("User: {new}"), Some(2), false)
        );
    }

    #[test]
    fn test_d22j_a_store_that_disagrees_heals_on_the_next_turn() {
        // The client holds a different fourth reply (its regenerate never
        // reached the node). Turn A: the store is cut to what both hold and
        // the rest becomes one message. Turn B: with that message and its
        // reply stored, the next transcript is an ordinary turn again.
        let mut theirs = T;
        theirs[3].1 = "A reply the node never stored.";
        let a = reconcile_transcript(&transcript(&theirs, "fifth"), &stored(&T)).unwrap();
        assert_eq!((a.keep_history, a.aside), (Some(6), false));
        let mut history = stored(&T);
        history.truncate(6);
        history.push(msg("user", &a.latest));
        history.push(msg("assistant", "Reply five."));
        let mut next = theirs.to_vec();
        next.push(("fifth", "Reply five."));
        let b = reconcile_transcript(&transcript(&next, "sixth"), &history).unwrap();
        assert_eq!(
            (b.latest.as_str(), b.keep_history, b.aside),
            ("User: sixth", None, false)
        );
    }

    #[test]
    fn test_d22j_first_message_repeated_by_a_message_only_client_keeps_its_history() {
        // a client that sends only its new message stores every turn bare
        let history = vec![
            msg("user", "hello"),
            msg("assistant", "Hi there"),
            msg("user", "what is 2+2"),
            msg("assistant", "4"),
        ];
        assert_eq!(reconcile_transcript("hello", &history), None);
        // the UI (later turns stored with the label) regenerating its first reply
        let ui = vec![
            msg("user", "hello"),
            msg("assistant", "Hi there"),
            msg("user", "User: what is 2+2"),
            msg("assistant", "4"),
        ];
        assert_eq!(
            reconcile_transcript("hello", &ui).unwrap().keep_history,
            Some(0)
        );
        // one exchange only: nothing tells the two apart, and the first reply
        // is regenerated (at worst a repeated first message starts afresh)
        assert_eq!(
            reconcile_transcript("hello", &ui[..2])
                .unwrap()
                .keep_history,
            Some(0)
        );
    }

    #[test]
    fn test_d22j_step_back_keeps_working_with_ui_blocks_in_front() {
        let prompt = format!(
            "[Instructions]\nBe brief.\n\n[Response style]\nPlain.\n\n{}",
            transcript(&T[..3], "fourth question")
        );
        let got = reconcile_transcript(&prompt, &stored(&T)).unwrap();
        assert_eq!(
            (got.latest.as_str(), got.keep_history, got.aside),
            ("User: fourth question", Some(6), false)
        );
    }

    #[test]
    fn test_strip_think_block_cases() {
        assert_eq!(strip_think_block("plain answer"), "plain answer");
        assert_eq!(
            strip_think_block("<think>\nx\n</think>\n\nanswer"),
            "answer"
        );
        assert_eq!(strip_think_block("<think>\nunfinished"), "");
        assert_eq!(strip_think_block("<think>\nx\n</think>"), "");
    }

    #[test]
    fn test_d22d_everything_is_kept_while_it_fits() {
        // 12 messages is more than the old last-10 window; all are kept.
        let history: Vec<(bool, usize)> = (0..12).map(|i| (i % 2 == 0, 500)).collect();
        assert_eq!(stable_history_start(&history, 500, 131_072), 0);
    }

    #[test]
    fn test_d22d_window_builder_renders_more_than_ten_messages() {
        // No template is set here on purpose (other tests set it; any template will do).
        let history: Vec<Message> = (0..12)
            .map(|i| {
                msg(
                    if i % 2 == 0 { "user" } else { "assistant" },
                    &format!("turn-{i:02}"),
                )
            })
            .collect();
        let windowed = build_prompt_with_history_window(&history, "now", None);
        let capped = build_prompt_with_context(&history, "now", None);
        assert!(windowed.contains("turn-00") && windowed.contains("turn-01"));
        assert!(!capped.contains("turn-00") && !capped.contains("turn-01"));
        assert!(capped.contains("turn-02"));
        // same formatting: the capped prompt is the windowed prompt of the last 10
        assert_eq!(
            capped,
            build_prompt_with_history_window(&history[2..], "now", None)
        );
    }

    #[test]
    fn test_d22d_over_budget_drops_in_half_budget_steps_and_starts_at_a_user_message() {
        let n_ctx = 8_000; // budget 7,000, step 3,500
                           // 20 messages of 492 tokens (500 with overhead): total 128 + 508 + 10,000
        let history: Vec<(bool, usize)> = (0..20).map(|i| (i % 2 == 0, 492)).collect();
        let start = stable_history_start(&history, 500, n_ctx);
        // total 10,636, over by 3,636: two steps = 7,000 to drop = 14 messages
        assert_eq!(start, 14);
        assert!(history[start].0, "window starts at a user message");
    }

    #[test]
    fn test_d22d_cut_never_lands_on_an_assistant_message() {
        let n_ctx = 8_000;
        // a long user message and a short reply: the token threshold (3,500)
        // falls between a user message and its reply (after 4 exchanges and one
        // user message 3,537 tokens are passed), where the cut must not land
        let history: Vec<(bool, usize)> = (0..40)
            .map(|i| (i % 2 == 0, if i % 2 == 0 { 613 } else { 100 }))
            .collect();
        let mut cuts = 0;
        for upto in 2..=40 {
            let start = stable_history_start(&history[..upto], 100, n_ctx);
            if start > 0 && start < upto {
                cuts += 1;
                assert!(
                    history[start].0,
                    "start {start} of {upto} is not a user message"
                );
            }
        }
        assert!(cuts > 0, "the scenario never cut");
        // the first cut: threshold passed at index 9 (a reply), window starts at 10
        assert_eq!(stable_history_start(&history[..20], 100, n_ctx), 10);
    }

    #[test]
    fn test_d22d_start_only_moves_forward_and_rarely() {
        let n_ctx = 131_072;
        let mut history: Vec<(bool, usize)> = Vec::new();
        let mut last = 0usize;
        let mut moves = 0usize;
        // 400 turns of about 2,900 tokens each: about 1.16 million tokens
        for turn in 0..400 {
            let user = 150 + (turn * 37) % 400;
            let start = stable_history_start(&history, user, n_ctx);
            assert!(
                start >= last,
                "turn {turn}: start went back {last} -> {start}"
            );
            if start != last {
                moves += 1;
                last = start;
            }
            // the kept window fits the budget
            let kept: usize =
                history[start..].iter().map(|(_, t)| t + 8).sum::<usize>() + user + 8 + 128;
            assert!(
                kept <= n_ctx - n_ctx / 8,
                "turn {turn}: window {kept} over budget"
            );
            history.push((true, user));
            history.push((false, 2_400 + (turn * 91) % 700));
        }
        // a step is 57,344 tokens, about 19 turns here: a sliding window would move 380 times
        assert!(moves >= 15 && moves <= 25, "moved {moves} times");
    }

    #[test]
    fn test_d22d_one_oversized_message_keeps_no_history() {
        let history = vec![(true, 100), (false, 100)];
        assert_eq!(stable_history_start(&history, 200_000, 131_072), 2);
    }

    // === extract_latest_user_message Tests ===

    #[test]
    fn test_extract_latest_user_message_no_history() {
        let prompt = "What is the capital of Poland?";
        let history: Vec<Message> = vec![];
        let result = extract_latest_user_message(prompt, &history);
        assert_eq!(result, "What is the capital of Poland?");
    }

    #[test]
    fn test_extract_latest_user_message_with_history() {
        let prompt = "What is the capital of Poland?\n\nThe capital of Poland is Warsaw.\n\nTell me about it";
        let history = vec![
            Message {
                role: "user".to_string(),
                content: "What is the capital of Poland?".to_string(),
                timestamp: None,
            },
            Message {
                role: "assistant".to_string(),
                content: "The capital of Poland is Warsaw.".to_string(),
                timestamp: None,
            },
        ];
        let result = extract_latest_user_message(prompt, &history);
        assert_eq!(result, "Tell me about it");
    }

    #[test]
    fn test_extract_latest_user_message_first_turn() {
        let prompt = "Hello";
        let history: Vec<Message> = vec![];
        let result = extract_latest_user_message(prompt, &history);
        assert_eq!(result, "Hello");
    }

    #[test]
    fn test_extract_latest_user_message_no_match_in_prompt() {
        // History exists but assistant response not found in prompt (different session?)
        let prompt = "A completely different question";
        let history = vec![
            Message {
                role: "user".to_string(),
                content: "Old question".to_string(),
                timestamp: None,
            },
            Message {
                role: "assistant".to_string(),
                content: "Old answer".to_string(),
                timestamp: None,
            },
        ];
        let result = extract_latest_user_message(prompt, &history);
        assert_eq!(result, "A completely different question");
    }

    #[test]
    fn test_extract_latest_user_message_multi_turn_history() {
        let prompt = "Q1\n\nA1\n\nQ2\n\nA2\n\nQ3";
        let history = vec![
            Message {
                role: "user".to_string(),
                content: "Q1".to_string(),
                timestamp: None,
            },
            Message {
                role: "assistant".to_string(),
                content: "A1".to_string(),
                timestamp: None,
            },
            Message {
                role: "user".to_string(),
                content: "Q2".to_string(),
                timestamp: None,
            },
            Message {
                role: "assistant".to_string(),
                content: "A2".to_string(),
                timestamp: None,
            },
        ];
        let result = extract_latest_user_message(prompt, &history);
        assert_eq!(result, "Q3");
    }

    #[test]
    fn test_glm4_multi_turn_proper_formatting() {
        // Verify that with proper conversation_context, GLM-4 produces correct multi-turn format
        std::env::set_var("MODEL_CHAT_TEMPLATE", "glm4");
        std::env::remove_var("DEFAULT_THINKING_MODE");

        let context = vec![
            Message {
                role: "user".to_string(),
                content: "What is the capital of Poland?".to_string(),
                timestamp: None,
            },
            Message {
                role: "assistant".to_string(),
                content: "The capital of Poland is Warsaw.".to_string(),
                timestamp: None,
            },
        ];

        let result = build_prompt_with_context(&context, "Tell me about it", None);

        // Should have proper multi-turn format with separate user/assistant turns
        assert!(
            result.contains("<|user|>\nWhat is the capital of Poland?\n"),
            "Should have first user turn: {}",
            result
        );
        assert!(
            result.contains("<|assistant|>\n</think>The capital of Poland is Warsaw.\n"),
            "Should have assistant turn with </think> prefix (clear_thinking): {}",
            result
        );
        assert!(
            result.contains("<|user|>\nTell me about it\n"),
            "Should have second user turn: {}",
            result
        );
        // Should end with assistant prompt + </think> (thinking disabled by default)
        assert!(
            result.ends_with("<|assistant|>\n</think>"),
            "Should end with </think> to disable thinking: {}",
            result
        );
        // Should NOT have the history embedded in a single user message
        let user_count = result.matches("<|user|>").count();
        assert_eq!(
            user_count, 2,
            "Should have exactly 2 <|user|> markers (multi-turn), got {}: {}",
            user_count, result
        );
    }
}
