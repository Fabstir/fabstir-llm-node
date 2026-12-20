// Copyright (c) 2025 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! Chat template system for model-specific prompt formatting
//!
//! Different LLM models expect different prompt formats. This module provides
//! a template system to correctly format conversations for each model type.

use serde::{Deserialize, Serialize};

/// Supported chat template formats
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatTemplate {
    /// Default format: "User: ...\nAssistant: ..."
    Default,
    /// Llama2 format: "[INST] ... [/INST]"
    Llama2,
    /// Vicuna format: "USER: ...\nASSISTANT: ..."
    Vicuna,
    /// Harmony format (GPT-OSS-20B): "<|im_start|>user\n...<|im_end|>"
    Harmony,
    /// ChatML format: Similar to Harmony
    ChatML,
    /// GLM-4 format: "<|system|>\n...<|user|>\n...<|assistant|>\n"
    Glm4,
    /// Qwen4 (Qwen4-35B-A3B): ChatML turns behind an effort system turn, with a
    /// think block in every assistant turn (plan `IMPLEMENTATION-QWEN4-HOST2.md`
    /// G4, D6). The full prompt is built by `utils::context::render_qwen4_prompt`.
    Qwen4,
}

impl ChatTemplate {
    /// Parse template name from string
    pub fn from_str(s: &str) -> Option<Self> {
        match s.to_lowercase().as_str() {
            "default" => Some(Self::Default),
            "llama2" | "llama-2" => Some(Self::Llama2),
            "vicuna" => Some(Self::Vicuna),
            "harmony" | "gpt-oss-20b" => Some(Self::Harmony), // GPT-OSS-20B REQUIRES Harmony format
            "chatml" | "chat-ml" => Some(Self::ChatML),
            "glm4" | "glm-4" | "glm4-flash" | "glm-4.7-flash" => Some(Self::Glm4),
            "qwen4" => Some(Self::Qwen4),
            _ => None,
        }
    }

    /// Get template name as string
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Llama2 => "llama2",
            Self::Vicuna => "vicuna",
            Self::Harmony => "harmony",
            Self::ChatML => "chatml",
            Self::Glm4 => "glm4",
            Self::Qwen4 => "qwen4",
        }
    }

    /// Get model-specific stop token strings.
    /// These tokens cause generation to stop when encountered.
    /// Returns empty vec for templates that only use EOS token.
    pub fn stop_tokens(&self) -> Vec<&'static str> {
        match self {
            Self::Default => vec![],
            Self::Llama2 => vec![],
            Self::Vicuna => vec![],
            Self::Harmony => vec!["<|return|>", "<|end|>"],
            Self::ChatML => vec!["<|im_end|>"],
            Self::Glm4 => vec!["<|user|>", "<|observation|>", "<|endoftext|>", "</think>"],
            Self::Qwen4 => vec!["<|im_end|>"],
        }
    }

    /// Format a conversation using this template
    ///
    /// # Arguments
    ///
    /// * `messages` - List of chat messages with role and content
    ///
    /// # Returns
    ///
    /// Formatted prompt string ready for model inference
    pub fn format_messages(&self, messages: &[(String, String)]) -> String {
        self.format_messages_with_thinking(messages, None)
    }

    /// Format a conversation with explicit thinking mode control
    ///
    /// For GLM-4: when thinking is None or disabled, appends `</think>` after `<|assistant|>`
    /// to prevent spontaneous thinking. When thinking is explicitly enabled, appends `<think>`.
    /// This matches the official GLM-4.7-Flash jinja template behavior.
    pub fn format_messages_with_thinking(
        &self,
        messages: &[(String, String)],
        thinking: Option<&str>,
    ) -> String {
        match self {
            Self::Default => self.format_default(messages),
            Self::Llama2 => self.format_llama2(messages),
            Self::Vicuna => self.format_vicuna(messages),
            Self::Harmony => self.format_harmony(messages),
            Self::ChatML => self.format_chatml(messages),
            Self::Glm4 => self.format_glm4_with_thinking(messages, thinking),
            // The node's two prompt paths call `render_qwen4_prompt` themselves; this
            // arm serves direct callers (tests, probes) with the same text.
            Self::Qwen4 => {
                crate::utils::context::render_qwen4_prompt_or_last_user(messages, thinking)
            }
        }
    }

    /// Default format: "User: ...\nAssistant: ...\n"
    fn format_default(&self, messages: &[(String, String)]) -> String {
        let mut prompt = String::new();

        for (role, content) in messages {
            match role.as_str() {
                "system" => {
                    prompt.push_str(&format!("System: {}\n\n", content));
                }
                "user" => {
                    prompt.push_str(&format!("User: {}\n", content));
                }
                "assistant" => {
                    prompt.push_str(&format!("Assistant: {}\n", content));
                }
                _ => {}
            }
        }

        // Add prompt for assistant response
        prompt.push_str("Assistant: ");
        prompt
    }

    /// Llama2 format: "[INST] ... [/INST]"
    fn format_llama2(&self, messages: &[(String, String)]) -> String {
        let mut prompt = String::new();
        let mut system_prompt = String::new();

        // Extract system message if present
        for (role, content) in messages {
            if role == "system" {
                system_prompt = content.clone();
                break;
            }
        }

        // Format conversation
        let mut first_user = true;
        for (role, content) in messages {
            match role.as_str() {
                "user" => {
                    if first_user && !system_prompt.is_empty() {
                        prompt.push_str(&format!(
                            "[INST] <<SYS>>\n{}\n<</SYS>>\n\n{} [/INST] ",
                            system_prompt, content
                        ));
                        first_user = false;
                    } else {
                        prompt.push_str(&format!("[INST] {} [/INST] ", content));
                    }
                }
                "assistant" => {
                    prompt.push_str(&format!("{} ", content));
                }
                _ => {}
            }
        }

        prompt
    }

    /// Vicuna format: "USER: ...\nASSISTANT: ..."
    fn format_vicuna(&self, messages: &[(String, String)]) -> String {
        let mut prompt = String::new();

        for (role, content) in messages {
            match role.as_str() {
                "system" => {
                    prompt.push_str(&format!("SYSTEM: {}\n", content));
                }
                "user" => {
                    prompt.push_str(&format!("USER: {}\n", content));
                }
                "assistant" => {
                    prompt.push_str(&format!("ASSISTANT: {}\n", content));
                }
                _ => {}
            }
        }

        // Add prompt for assistant response
        prompt.push_str("ASSISTANT: ");
        prompt
    }

    /// Harmony format (GPT-OSS-20B): "<|start|>user<|message|>...<|end|>"
    /// Official spec: https://cookbook.openai.com/articles/openai-harmony
    /// CRITICAL: GPT-OSS-20B REQUIRES the Harmony format with channels to function correctly!
    fn format_harmony(&self, messages: &[(String, String)]) -> String {
        let mut prompt = String::new();

        // Check if system message already exists
        let has_system = messages.iter().any(|(role, _)| role == "system");

        // If no system message, add the required one for GPT-OSS-20B with reasoning level
        if !has_system {
            let current_date = chrono::Local::now().format("%Y-%m-%d");
            prompt.push_str(&format!(
                "<|start|>system<|message|>You are a helpful AI assistant.\nCurrent date: {}\n\nIMPORTANT: When you see [Web Search Results] in the user message, these are REAL search results from the internet. You MUST:\n1. Use this information to answer the user's question\n2. Present the search results as helpful sources\n3. NEVER say \"I cannot browse the web\" - the search has already been done for you\n4. If results are links/descriptions, recommend which sources to visit\n\nReasoning: medium\n\n# Valid channels: analysis, commentary, final.<|end|>\n",
                current_date
            ));
        }

        for (role, content) in messages {
            match role.as_str() {
                "system" => {
                    prompt.push_str(&format!("<|start|>system<|message|>{}<|end|>\n", content));
                }
                "user" => {
                    prompt.push_str(&format!("<|start|>user<|message|>{}<|end|>\n", content));
                }
                "assistant" => {
                    // For assistant messages in context, include channel if present
                    // Format: <|start|>assistant<|channel|>final<|message|>content<|end|>
                    prompt.push_str(&format!(
                        "<|start|>assistant<|message|>{}<|end|>\n",
                        content
                    ));
                }
                _ => {}
            }
        }

        // Add prompt for assistant response with channel specification
        // The model will output to the 'final' channel for user-facing responses
        prompt.push_str("<|start|>assistant<|channel|>final<|message|>");
        prompt
    }

    /// GLM-4 format: "<|system|>\n{content}<|user|>\n{content}<|assistant|>\n"
    /// Reference: https://huggingface.co/zai-org/GLM-4.7/blob/main/chat_template.jinja
    /// Note: [gMASK]<sop> BOS tokens are handled by llama.cpp via GGUF metadata
    fn format_glm4(&self, messages: &[(String, String)]) -> String {
        self.format_glm4_with_thinking(messages, None)
    }

    /// GLM-4 format with thinking mode control (v8.22.5+)
    ///
    /// Matches the official GLM-4.7-Flash jinja chat template:
    /// - When thinking is off ([`glm4_thinking_on`] false: no mode, `disabled`, or any
    ///   string that is not one of the five values): appends `</think>` after
    ///   `<|assistant|>` to prevent spontaneous thinking (the official disable mechanism)
    /// - When thinking is on: appends `<think>` to trigger reasoning
    ///
    /// For multi-turn, previous assistant messages include `</think>` prefix to match
    /// the official template's `clear_thinking` behavior (strips thinking from history).
    fn format_glm4_with_thinking(
        &self,
        messages: &[(String, String)],
        thinking: Option<&str>,
    ) -> String {
        let mut prompt = String::new();
        let has_system = messages.iter().any(|(role, _)| role == "system");
        if !has_system {
            let current_date = chrono::Local::now().format("%Y-%m-%d");
            prompt.push_str(&format!(
                "<|system|>\nYou are a helpful assistant.\nCurrent date: {}\n",
                current_date
            ));
        }

        // TL1 (plan D5): the one rule both halves of a GLM-4 prompt ask.
        let thinking_enabled = glm4_thinking_on(thinking);

        for (role, content) in messages {
            match role.as_str() {
                "system" => prompt.push_str(&format!("<|system|>\n{}\n", content)),
                "user" => prompt.push_str(&format!("<|user|>\n{}\n", content)),
                "assistant" => {
                    // Per official jinja template: previous assistant turns get </think> prefix
                    // (clear_thinking behavior — strip reasoning from history)
                    prompt.push_str(&format!("<|assistant|>\n</think>{}\n", content));
                }
                _ => {}
            }
        }

        // Final assistant turn: control thinking via the official mechanism
        if thinking_enabled {
            prompt.push_str("<|assistant|>\n<think>\n");
        } else {
            // Official GLM-4 way to disable thinking: output </think> immediately
            prompt.push_str("<|assistant|>\n</think>");
        }
        prompt
    }

    /// ChatML format: "<|im_start|>user\n...<|im_end|>"
    fn format_chatml(&self, messages: &[(String, String)]) -> String {
        let mut prompt = String::new();

        for (role, content) in messages {
            match role.as_str() {
                "system" => {
                    prompt.push_str(&format!("<|im_start|>system\n{}<|im_end|>\n", content));
                }
                "user" => {
                    prompt.push_str(&format!("<|im_start|>user\n{}<|im_end|>\n", content));
                }
                "assistant" => {
                    prompt.push_str(&format!("<|im_start|>assistant\n{}<|im_end|>\n", content));
                }
                _ => {}
            }
        }

        // Add prompt for assistant response
        prompt.push_str("<|im_start|>assistant\n");
        prompt
    }

    /// Qwen4's turns (plan D6, D7), ending with the open `<|im_start|>assistant\n`;
    /// the effort turn in front and the think prefill behind are added by
    /// `utils::context::render_qwen4_prompt`, which is what callers use.
    ///
    /// System and user turns as ChatML. An assistant turn that begins with `<think>`
    /// is written verbatim: as stored, apart from special-token strings and
    /// tokenizer-deleted characters removed by the caller's cleaning
    /// (`utils::context::clean_qwen4_conversation`, plan D9, Q4.6 F2), which keeps
    /// only the reply's own leading `<think>` and first `</think>`; whitespace is
    /// kept byte for byte (it is what the model wrote and what the kept context
    /// holds). Any other gets `<think></think>` in front, as the model's template
    /// gives every earlier assistant turn a think block.
    ///
    /// A message whose role it does not know is dropped, alone, as
    /// [`ChatTemplate::format_chatml`] drops it (Q4.6 F3). `tool`/`observation`
    /// turns are [`Qwen4RenderError::CarriesTools`] (plan D10a: refused before
    /// any prompt is built).
    pub fn format_qwen4(messages: &[(String, String)]) -> Result<String, Qwen4RenderError> {
        let mut prompt = String::new();
        for (role, content) in messages {
            match role.as_str() {
                "system" | "user" => {
                    prompt.push_str(&format!("<|im_start|>{role}\n{content}<|im_end|>\n"));
                }
                "assistant" if content.starts_with("<think>") => {
                    prompt.push_str(&format!("<|im_start|>assistant\n{content}<|im_end|>\n"));
                }
                "assistant" => {
                    prompt.push_str(&format!(
                        "<|im_start|>assistant\n<think></think>{content}<|im_end|>\n"
                    ));
                }
                "tool" | "observation" => return Err(Qwen4RenderError::CarriesTools),
                _ => {}
            }
        }
        prompt.push_str("<|im_start|>assistant\n");
        Ok(prompt)
    }
}

/// Why a conversation is not rendered for `qwen4`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Qwen4RenderError {
    /// It has a `tool` or `observation` turn (plan D10a: refused with
    /// `TOOL_CALLING_UNAVAILABLE`, Q4.3b).
    CarriesTools,
}

impl Qwen4RenderError {
    /// The variant's name, for logs (it never carries client text).
    pub fn name(&self) -> &'static str {
        match self {
            Qwen4RenderError::CarriesTools => "CarriesTools",
        }
    }
}

/// Every special token of Qwen4-35B-A3B: each `added_tokens_decoder` entry marked
/// `"special": true` in `Qwen/Qwen4-35B-A3B` `tokenizer_config.json`
/// (https://huggingface.co/Qwen/Qwen4-35B-A3B/raw/main/tokenizer_config.json, read
/// 4 December 2026), ids 248044 to 248076 in id order. The engine tokenises with
/// special tokens ON, so any of these left in user or system text would become a
/// control token: `qwen4` removes them from that text (plan D9).
///
/// Six added tokens in that id range are NOT here, on purpose: `<|fim_prefix|>`
/// (248060), `<|fim_middle|>` (248061), `<|fim_suffix|>` (248062), `<|fim_pad|>`
/// (248063), `<|repo_name|>` (248064) and `<|file_sep|>` (248065), marked
/// `"special": false`. The model's own reference encoder also reads them as single
/// tokens inside message text, they are not turn or role markers (code-completion
/// markers), and plan D9 strips exactly the entries marked special.
pub const QWEN4_SPECIAL_TOKENS: [&str; 27] = [
    "<|endoftext|>",
    "<|im_start|>",
    "<|im_end|>",
    "<|object_ref_start|>",
    "<|object_ref_end|>",
    "<|box_start|>",
    "<|box_end|>",
    "<|quad_start|>",
    "<|quad_end|>",
    "<|vision_start|>",
    "<|vision_end|>",
    "<|vision_pad|>",
    "<|image_pad|>",
    "<|video_pad|>",
    "<tool_call>",
    "</tool_call>",
    "<tool_response>",
    "</tool_response>",
    "<think>",
    "</think>",
    "<|audio_start|>",
    "<|audio_end|>",
    "<tts_pad>",
    "<tts_text_bos>",
    "<tts_text_eod>",
    "<tts_text_bos_single>",
    "<|audio_pad|>",
];

/// `text` without any of [`QWEN4_SPECIAL_TOKENS`] (plan D9), nested and split
/// forms included, in one linear pass ([`strip_tokens_linear`]).
pub fn strip_qwen4_special_tokens(text: &str) -> String {
    strip_tokens_linear(text, &QWEN4_SPECIAL_TOKENS)
}

/// `text` with every occurrence of `tokens` removed, including the ones a removal
/// would put together (`<|im_<|im_start|>start|>`, a token split by another), in a
/// single pass (Q4.6 F1): each character is pushed to the output, and while the
/// output then ends with a token, that token is cut off its end. The output never
/// contains a token: before each push it contains none, so a new one can only be a
/// suffix, and a cut leaves a prefix of a token-free string. O(len × tokens), no
/// rescanning (a fixed-point loop of `replace` is quadratic on nested input).
pub fn strip_tokens_linear(text: &str, tokens: &[&str]) -> String {
    let tokens: Vec<&str> = tokens.iter().copied().filter(|t| !t.is_empty()).collect();
    // a token can only end where one of these bytes was just pushed
    let last_bytes: Vec<u8> = tokens
        .iter()
        .filter_map(|t| t.as_bytes().last().copied())
        .collect();
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        out.push(c);
        while let Some(&last) = out.as_bytes().last() {
            if !last_bytes.contains(&last) {
                break;
            }
            match tokens.iter().find(|t| out.ends_with(**t)) {
                Some(token) => out.truncate(out.len() - token.len()),
                None => break,
            }
        }
    }
    out
}

/// Whether a GLM-4 prompt thinks (TL1, plan D5): exactly for `enabled`, `low`,
/// `medium` and `high`, as written (no case folding). The ONE rule both halves of
/// a GLM-4 prompt ask: the `/think` the injection writes into the user's message
/// (`context::inject_glm4_thinking`) and the think block the formatter opens.
/// Before 8.82.0 the two used different rules, so `enabled`, and any host
/// default, wrote `/think` and then closed the think block. A mode that is none of
/// the five values (a host default such as `xhigh`) is off on both halves.
pub fn glm4_thinking_on(mode: Option<&str>) -> bool {
    matches!(mode, Some("enabled" | "low" | "medium" | "high"))
}

/// Whether session context reuse takes its rollback snapshots at the turn marker
/// `<|im_start|>` for this template (plan D8): ChatML and Qwen4, whose turn marker
/// is the same single token.
pub fn takes_turn_snapshots(template: ChatTemplate) -> bool {
    matches!(template, ChatTemplate::ChatML | ChatTemplate::Qwen4)
}

impl Default for ChatTemplate {
    fn default() -> Self {
        Self::Default
    }
}

/// Parse MODEL_STOP_TOKENS env var into a list of stop token strings.
/// Format: comma-separated, e.g. "<|user|>,<|observation|>"
/// Returns empty vec if not set (template defaults will be used).
pub fn parse_stop_tokens_env() -> Vec<String> {
    std::env::var("MODEL_STOP_TOKENS")
        .ok()
        .map(|v| {
            v.split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_from_str() {
        assert_eq!(
            ChatTemplate::from_str("default"),
            Some(ChatTemplate::Default)
        );
        assert_eq!(ChatTemplate::from_str("llama2"), Some(ChatTemplate::Llama2));
        assert_eq!(
            ChatTemplate::from_str("llama-2"),
            Some(ChatTemplate::Llama2)
        );
        assert_eq!(ChatTemplate::from_str("vicuna"), Some(ChatTemplate::Vicuna));
        assert_eq!(
            ChatTemplate::from_str("harmony"),
            Some(ChatTemplate::Harmony)
        );
        assert_eq!(
            ChatTemplate::from_str("gpt-oss-20b"),
            Some(ChatTemplate::Harmony)
        );
        assert_eq!(ChatTemplate::from_str("chatml"), Some(ChatTemplate::ChatML));
        assert_eq!(ChatTemplate::from_str("unknown"), None);
    }

    #[test]
    fn test_default_format() {
        let template = ChatTemplate::Default;
        let messages = vec![
            ("user".to_string(), "Hello".to_string()),
            ("assistant".to_string(), "Hi there".to_string()),
            ("user".to_string(), "How are you?".to_string()),
        ];

        let formatted = template.format_messages(&messages);
        assert!(formatted.contains("User: Hello"));
        assert!(formatted.contains("Assistant: Hi there"));
        assert!(formatted.contains("User: How are you?"));
        assert!(formatted.ends_with("Assistant: "));
    }

    #[test]
    fn test_llama2_format() {
        let template = ChatTemplate::Llama2;
        let messages = vec![
            ("system".to_string(), "You are helpful".to_string()),
            ("user".to_string(), "Hello".to_string()),
            ("assistant".to_string(), "Hi".to_string()),
        ];

        let formatted = template.format_messages(&messages);
        assert!(formatted.contains("[INST]"));
        assert!(formatted.contains("[/INST]"));
        assert!(formatted.contains("<<SYS>>"));
    }

    #[test]
    fn test_vicuna_format() {
        let template = ChatTemplate::Vicuna;
        let messages = vec![
            ("user".to_string(), "Hello".to_string()),
            ("assistant".to_string(), "Hi".to_string()),
        ];

        let formatted = template.format_messages(&messages);
        assert!(formatted.contains("USER: Hello"));
        assert!(formatted.contains("ASSISTANT: Hi"));
        assert!(formatted.ends_with("ASSISTANT: "));
    }

    #[test]
    fn test_harmony_format() {
        let template = ChatTemplate::Harmony;
        let messages = vec![
            (
                "user".to_string(),
                "What is the capital of Turkey?".to_string(),
            ),
            ("assistant".to_string(), "Ankara".to_string()),
            (
                "user".to_string(),
                "What is the capital of Australia?".to_string(),
            ),
        ];

        let formatted = template.format_messages(&messages);
        assert!(formatted.contains("<|start|>user<|message|>What is the capital of Turkey?<|end|>"));
        assert!(formatted.contains("<|start|>assistant<|message|>Ankara<|end|>"));
        assert!(
            formatted.contains("<|start|>user<|message|>What is the capital of Australia?<|end|>")
        );
        // Harmony format includes channel specification for assistant responses
        assert!(formatted.ends_with("<|start|>assistant<|channel|>final<|message|>"));
    }

    #[test]
    fn test_chatml_format() {
        let template = ChatTemplate::ChatML;
        let messages = vec![("user".to_string(), "Hello".to_string())];

        let formatted = template.format_messages(&messages);
        // ChatML uses <|im_start|> format
        assert!(formatted.contains("<|im_start|>user"));
        assert!(formatted.contains("<|im_end|>"));
        assert!(formatted.ends_with("<|im_start|>assistant\n"));
    }

    #[test]
    fn test_system_message_default() {
        let template = ChatTemplate::Default;
        let messages = vec![
            ("system".to_string(), "Be helpful".to_string()),
            ("user".to_string(), "Hello".to_string()),
        ];

        let formatted = template.format_messages(&messages);
        assert!(formatted.contains("System: Be helpful"));
    }

    #[test]
    fn test_system_message_harmony() {
        let template = ChatTemplate::Harmony;
        let messages = vec![
            ("system".to_string(), "Be helpful".to_string()),
            ("user".to_string(), "Hello".to_string()),
        ];

        let formatted = template.format_messages(&messages);
        assert!(formatted.contains("<|start|>system<|message|>Be helpful<|end|>"));
    }

    #[test]
    fn test_from_str_glm4() {
        assert_eq!(ChatTemplate::from_str("glm4"), Some(ChatTemplate::Glm4));
        assert_eq!(ChatTemplate::from_str("glm-4"), Some(ChatTemplate::Glm4));
        assert_eq!(
            ChatTemplate::from_str("glm4-flash"),
            Some(ChatTemplate::Glm4)
        );
        assert_eq!(
            ChatTemplate::from_str("glm-4.7-flash"),
            Some(ChatTemplate::Glm4)
        );
    }

    #[test]
    fn test_glm4_as_str() {
        assert_eq!(ChatTemplate::Glm4.as_str(), "glm4");
    }

    #[test]
    fn test_glm4_format_basic() {
        let template = ChatTemplate::Glm4;
        let messages = vec![("user".to_string(), "What is 2+2?".to_string())];
        let formatted = template.format_messages(&messages);
        assert!(formatted.contains("<|user|>\nWhat is 2+2?\n"));
        // Default (no thinking): ends with </think> to disable spontaneous thinking
        assert!(
            formatted.ends_with("<|assistant|>\n</think>"),
            "GLM-4 should end with </think> to disable thinking by default: {}",
            formatted
        );
    }

    #[test]
    fn test_glm4_format_with_system() {
        let template = ChatTemplate::Glm4;
        let messages = vec![
            ("system".to_string(), "You are helpful.".to_string()),
            ("user".to_string(), "Hello".to_string()),
        ];
        let formatted = template.format_messages(&messages);
        assert!(formatted.contains("<|system|>\nYou are helpful.\n"));
        assert!(formatted.contains("<|user|>\nHello\n"));
        assert!(formatted.ends_with("<|assistant|>\n</think>"));
        // Should NOT auto-inject system message when one is provided
        assert_eq!(formatted.matches("<|system|>").count(), 1);
    }

    #[test]
    fn test_glm4_format_multi_turn() {
        let template = ChatTemplate::Glm4;
        let messages = vec![
            ("user".to_string(), "Hi".to_string()),
            ("assistant".to_string(), "Hello!".to_string()),
            ("user".to_string(), "How are you?".to_string()),
        ];
        let formatted = template.format_messages(&messages);
        assert!(formatted.contains("<|user|>\nHi\n"));
        // Previous assistant turns get </think> prefix (clear_thinking behavior)
        assert!(
            formatted.contains("<|assistant|>\n</think>Hello!\n"),
            "Previous assistant turn should have </think> prefix: {}",
            formatted
        );
        assert!(formatted.contains("<|user|>\nHow are you?\n"));
        assert!(formatted.ends_with("<|assistant|>\n</think>"));
    }

    #[test]
    fn test_glm4_format_thinking_enabled() {
        let template = ChatTemplate::Glm4;
        let messages = vec![("user".to_string(), "Solve this puzzle".to_string())];
        let formatted = template.format_messages_with_thinking(&messages, Some("high"));
        // When thinking is enabled, should end with <think> to trigger reasoning
        assert!(
            formatted.ends_with("<|assistant|>\n<think>\n"),
            "GLM-4 with thinking=high should end with <think>: {}",
            formatted
        );
    }

    #[test]
    fn test_glm4_format_thinking_disabled_explicit() {
        let template = ChatTemplate::Glm4;
        let messages = vec![("user".to_string(), "Hello".to_string())];
        let formatted = template.format_messages_with_thinking(&messages, Some("none"));
        // "none" is not high/medium/low, so thinking is disabled
        assert!(
            formatted.ends_with("<|assistant|>\n</think>"),
            "GLM-4 with thinking=none should end with </think>: {}",
            formatted
        );
    }

    #[test]
    fn test_glm4_auto_system_message() {
        let template = ChatTemplate::Glm4;
        let messages = vec![("user".to_string(), "Hello".to_string())];
        let formatted = template.format_messages(&messages);
        assert!(formatted.contains("<|system|>\nYou are a helpful assistant.\nCurrent date:"));
        // v8.22.0: RAG instruction removed — was causing hallucinations
        assert!(
            !formatted.contains("reference material"),
            "GLM-4 default system prompt must not contain RAG instruction"
        );
        // v8.22.5: Should disable thinking by default
        assert!(
            formatted.ends_with("<|assistant|>\n</think>"),
            "GLM-4 should disable thinking by default"
        );
    }

    #[test]
    fn test_glm4_auto_system_message_simple() {
        let template = ChatTemplate::Glm4;
        let messages = vec![("user".to_string(), "Summarise the document".to_string())];
        let formatted = template.format_messages(&messages);
        // v8.22.0: System prompt is simple — no RAG instruction
        assert!(formatted.contains("You are a helpful assistant."));
        assert!(formatted.contains("Current date:"));
        assert!(
            !formatted.contains("NEVER claim"),
            "System prompt must not contain RAG-specific instructions"
        );
    }

    #[test]
    fn test_glm4_auto_system_message_includes_date() {
        let template = ChatTemplate::Glm4;
        let messages = vec![("user".to_string(), "Hello".to_string())];
        let formatted = template.format_messages(&messages);
        assert!(
            formatted.contains("Current date:"),
            "GLM-4 auto system prompt should include current date: {}",
            formatted
        );
    }

    #[test]
    fn test_glm4_user_system_message_not_overridden() {
        let template = ChatTemplate::Glm4;
        let messages = vec![
            (
                "system".to_string(),
                "You are a pirate assistant.".to_string(),
            ),
            ("user".to_string(), "Hello".to_string()),
        ];
        let formatted = template.format_messages(&messages);
        // User's system message should be preserved
        assert!(formatted.contains("You are a pirate assistant."));
        // Should NOT auto-inject context instructions
        assert!(
            !formatted.contains("NEVER claim you cannot access"),
            "Should not inject context instructions when user provides system message"
        );
        // Only 1 system marker
        assert_eq!(
            formatted.matches("<|system|>").count(),
            1,
            "Should have exactly one <|system|> marker"
        );
    }

    #[test]
    fn test_stop_tokens_harmony() {
        let tokens = ChatTemplate::Harmony.stop_tokens();
        assert_eq!(tokens, vec!["<|return|>", "<|end|>"]);
    }

    #[test]
    fn test_stop_tokens_glm4() {
        let tokens = ChatTemplate::Glm4.stop_tokens();
        assert_eq!(
            tokens,
            vec!["<|user|>", "<|observation|>", "<|endoftext|>", "</think>"]
        );
    }

    #[test]
    fn test_stop_tokens_chatml() {
        let tokens = ChatTemplate::ChatML.stop_tokens();
        assert_eq!(tokens, vec!["<|im_end|>"]);
    }

    #[test]
    fn test_stop_tokens_default_empty() {
        assert!(ChatTemplate::Default.stop_tokens().is_empty());
    }

    #[test]
    fn test_stop_tokens_llama2_empty() {
        assert!(ChatTemplate::Llama2.stop_tokens().is_empty());
    }

    #[test]
    fn test_parse_stop_tokens_env_set() {
        std::env::set_var("MODEL_STOP_TOKENS", "<|user|>,<|observation|>");
        let tokens = parse_stop_tokens_env();
        std::env::remove_var("MODEL_STOP_TOKENS");
        assert_eq!(tokens, vec!["<|user|>", "<|observation|>"]);
    }

    #[test]
    fn test_parse_stop_tokens_env_unset() {
        std::env::remove_var("MODEL_STOP_TOKENS");
        let tokens = parse_stop_tokens_env();
        assert!(tokens.is_empty());
    }

    #[test]
    fn test_parse_stop_tokens_env_whitespace() {
        std::env::set_var("MODEL_STOP_TOKENS", " <|user|> , <|observation|> ");
        let tokens = parse_stop_tokens_env();
        std::env::remove_var("MODEL_STOP_TOKENS");
        assert_eq!(tokens, vec!["<|user|>", "<|observation|>"]);
    }

    #[test]
    fn test_glm4_default_system_prompt_no_rag_instruction() {
        let template = ChatTemplate::Glm4;
        let messages = vec![("user".to_string(), "Hello".to_string())];
        let formatted = template.format_messages(&messages);
        assert!(formatted.contains("You are a helpful assistant."));
        assert!(formatted.contains("Current date:"));
        assert!(
            !formatted.contains("reference material"),
            "GLM-4 default system prompt must NOT contain RAG instruction: {}",
            formatted
        );
    }

    #[test]
    fn test_harmony_auto_system_message() {
        let template = ChatTemplate::Harmony;
        // No system message provided
        let messages = vec![("user".to_string(), "What is 2+2?".to_string())];

        let formatted = template.format_messages(&messages);

        // Should auto-add system message (v8.7.12+ format)
        assert!(formatted.contains("<|start|>system<|message|>You are a helpful AI assistant"));
        assert!(formatted.contains("Current date:"));
        assert!(formatted.contains("IMPORTANT: When you see [Web Search Results]"));
        assert!(formatted.contains("NEVER say \"I cannot browse the web\""));
        assert!(formatted.contains("<|start|>user<|message|>What is 2+2?<|end|>"));
        // Harmony format includes channel specification for assistant responses
        assert!(formatted.ends_with("<|start|>assistant<|channel|>final<|message|>"));
    }
}
