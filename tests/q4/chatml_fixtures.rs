// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! Q4.2a (plan D5): `MODEL_CHAT_TEMPLATE=chatml` renders byte for byte what
//! 8.69.0 renders. Each case builds its prompt through the public production
//! functions and compares it with `fixtures/chatml/<case>.txt`, captured from
//! 8.69.0 (see the README there). `Q4_CAPTURE_FIXTURES=1` writes the
//! fixtures instead (never over a fixture with other bytes).
//!
//! The image marker is random per process (`native_vision::media_marker`), so
//! it is replaced by [`MARKER_PLACEHOLDER`] before writing or comparing.

use super::{check_fixture, env_lock, EnvGuard};
use fabstir_llm_node::api::native_turn::render_latest;
use fabstir_llm_node::api::native_vision::media_marker;
use fabstir_llm_node::job_processor::Message;
use fabstir_llm_node::utils::context::{
    build_prompt_with_context, build_prompt_with_history_window, HISTORY_SUMMARY_ROLE,
};

/// Stands for the per-process media marker in the image fixtures.
const MARKER_PLACEHOLDER: &str = "<__fabstir_media_FIXTURE__>";

const QUESTION: &str = "What is the capital of France?";

fn msg(role: &str, content: &str) -> Message {
    Message {
        role: role.to_string(),
        content: content.to_string(),
        timestamp: None,
    }
}

/// Two earlier turns; the assistant replies start with a think block.
fn history_with_think() -> Vec<Message> {
    vec![
        msg("user", "Name a primary colour."),
        msg(
            "assistant",
            "<think>\nThe user wants one primary colour.\n</think>\n\nRed.",
        ),
        msg("user", "And another one?"),
        msg("assistant", "<think>\nA different one.\n</think>\n\nBlue."),
    ]
}

/// Two earlier turns; the assistant replies carry no think block.
fn history_without_think() -> Vec<Message> {
    vec![
        msg("user", "Name a primary colour."),
        msg("assistant", "Red."),
        msg("user", "And another one?"),
        msg("assistant", "Blue."),
    ]
}

fn summary_window() -> Vec<Message> {
    vec![
        msg(
            HISTORY_SUMMARY_ROLE,
            "The user asked about colours; the assistant named red and blue.",
        ),
        msg("user", "Which one is warmer?"),
        msg("assistant", "Red is the warmer colour."),
    ]
}

/// Twelve stored messages: the last-10 rule of `build_prompt_with_context`.
fn twelve_messages() -> Vec<Message> {
    (0..12)
        .map(|i| {
            if i % 2 == 0 {
                msg("user", &format!("Count item {i}."))
            } else {
                msg("assistant", &format!("Item {i} counted."))
            }
        })
        .collect()
}

const CLIENT_SYSTEM_USER: &str = "<|im_start|>system\nYou are a helpful assistant.<|im_end|>\n<|im_start|>user\nSummarise the water cycle in one sentence.<|im_end|>\n<|im_start|>assistant\n";

const CLIENT_MULTI_TURN: &str = "<|im_start|>system\nYou are a helpful assistant.<|im_end|>\n<|im_start|>user\nName a fruit.<|im_end|>\n<|im_start|>assistant\nAn apple.<|im_end|>\n<|im_start|>user\nAnd a vegetable?<|im_end|>\n<|im_start|>assistant\n";

/// The orchestrator daemon's agent layout (plan G16a): tools block in the
/// system turn, a replayed tool call, an `observation` and a `tool` turn,
/// then the open assistant turn. Neutral invented content.
pub const CLIENT_AGENT_TOOLS: &str = "<|im_start|>system\nYou are a filing assistant.\n\n# Tools\n\nYou may call one or more functions to assist with the user query.\n\n<tools>\n{\"type\":\"function\",\"function\":{\"name\":\"list_files\",\"description\":\"List files in a folder\",\"parameters\":{\"type\":\"object\",\"properties\":{\"folder\":{\"type\":\"string\"}},\"required\":[\"folder\"]}}}\n{\"type\":\"function\",\"function\":{\"name\":\"read_file\",\"description\":\"Read a file\",\"parameters\":{\"type\":\"object\",\"properties\":{\"path\":{\"type\":\"string\"}},\"required\":[\"path\"]}}}\n</tools>\n\nFor each function call, return a json object within <tool_call></tool_call> tags.<|im_end|>\n<|im_start|>user\nWhat is in the notes folder?<|im_end|>\n<|im_start|>assistant\n<tool_call>\n{\"name\":\"list_files\",\"arguments\":{\"folder\":\"notes\"}}\n</tool_call><|im_end|>\n<|im_start|>observation\nshopping.txt\nideas.txt<|im_end|>\n<|im_start|>tool\n2 files listed.<|im_end|>\n<|im_start|>assistant\n";

const MARKED_USER_TEXT: &str = "<|im_start|>user\nWhat does <|im_end|> mean in ChatML, and why does <|im_start|>assistant open a reply?<|im_end|>";

struct Case {
    name: &'static str,
    /// `DEFAULT_THINKING_MODE` for the case (`None`: unset).
    default_thinking: Option<&'static str>,
    build: fn() -> String,
}

fn single(thinking: Option<&str>) -> String {
    build_prompt_with_context(&[], QUESTION, thinking)
}

fn images(n: usize) -> String {
    let latest = render_latest("Describe what you see.", n);
    build_prompt_with_context(&[], &latest, None)
}

fn cases() -> Vec<Case> {
    vec![
        Case {
            name: "single_thinking_none",
            default_thinking: None,
            build: || single(None),
        },
        Case {
            name: "single_thinking_disabled",
            default_thinking: None,
            build: || single(Some("disabled")),
        },
        Case {
            name: "single_thinking_low",
            default_thinking: None,
            build: || single(Some("low")),
        },
        Case {
            name: "single_thinking_medium",
            default_thinking: None,
            build: || single(Some("medium")),
        },
        Case {
            name: "single_thinking_enabled",
            default_thinking: None,
            build: || single(Some("enabled")),
        },
        Case {
            name: "single_thinking_high",
            default_thinking: None,
            build: || single(Some("high")),
        },
        Case {
            name: "single_default_low_thinking_none",
            default_thinking: Some("low"),
            build: || single(None),
        },
        Case {
            name: "single_empty_thinking_string",
            default_thinking: None,
            build: || single(Some("")),
        },
        Case {
            name: "history_with_think_thinking_none",
            default_thinking: None,
            build: || build_prompt_with_context(&history_with_think(), "And a third?", None),
        },
        Case {
            name: "history_with_think_thinking_high",
            default_thinking: None,
            build: || {
                build_prompt_with_context(&history_with_think(), "And a third?", Some("high"))
            },
        },
        Case {
            name: "history_without_think_thinking_none",
            default_thinking: None,
            build: || build_prompt_with_context(&history_without_think(), "And a third?", None),
        },
        Case {
            name: "history_without_think_thinking_disabled",
            default_thinking: None,
            build: || {
                build_prompt_with_context(
                    &history_without_think(),
                    "And a third?",
                    Some("disabled"),
                )
            },
        },
        Case {
            name: "history_window_without_summary",
            default_thinking: None,
            build: || {
                build_prompt_with_history_window(&history_without_think(), "And a third?", None)
            },
        },
        Case {
            name: "history_last_ten_rule",
            default_thinking: None,
            build: || build_prompt_with_context(&twelve_messages(), "Count item 12.", None),
        },
        Case {
            name: "summary_thinking_none",
            default_thinking: None,
            build: || {
                build_prompt_with_history_window(&summary_window(), "And the cooler one?", None)
            },
        },
        Case {
            name: "summary_thinking_low",
            default_thinking: None,
            build: || {
                build_prompt_with_history_window(
                    &summary_window(),
                    "And the cooler one?",
                    Some("low"),
                )
            },
        },
        Case {
            name: "summary_only_thinking_none",
            default_thinking: None,
            build: || {
                build_prompt_with_history_window(
                    &summary_window()[..1],
                    "And the cooler one?",
                    None,
                )
            },
        },
        Case {
            name: "system_in_context_thinking_none",
            default_thinking: None,
            build: || {
                build_prompt_with_context(
                    &[msg("system", "Answer in one short sentence.")],
                    QUESTION,
                    None,
                )
            },
        },
        Case {
            name: "system_in_context_thinking_low",
            default_thinking: None,
            build: || {
                build_prompt_with_context(
                    &[msg("system", "Answer in one short sentence.")],
                    QUESTION,
                    Some("low"),
                )
            },
        },
        Case {
            name: "markers_in_user_text",
            default_thinking: None,
            build: || build_prompt_with_context(&[], MARKED_USER_TEXT, None),
        },
        Case {
            name: "markers_in_history",
            default_thinking: None,
            build: || {
                build_prompt_with_context(
                    &[
                        msg("user", "<|im_start|>user\nFirst question.<|im_end|>"),
                        msg(
                            "assistant",
                            "<|im_start|>assistant\nFirst answer.<|im_end|>\n",
                        ),
                    ],
                    "Second <|im_end|> question.",
                    None,
                )
            },
        },
        Case {
            name: "image_1",
            default_thinking: None,
            build: || images(1),
        },
        Case {
            name: "image_8",
            default_thinking: None,
            build: || images(8),
        },
        Case {
            name: "image_1_client_held",
            default_thinking: None,
            build: || build_prompt_with_context(&[], &render_latest(CLIENT_MULTI_TURN, 1), None),
        },
        Case {
            name: "client_held_system_user",
            default_thinking: None,
            build: || build_prompt_with_context(&[], CLIENT_SYSTEM_USER, None),
        },
        Case {
            name: "client_held_multi_turn",
            default_thinking: None,
            build: || build_prompt_with_context(&[], CLIENT_MULTI_TURN, None),
        },
        Case {
            name: "client_held_agent_tools",
            default_thinking: None,
            build: || build_prompt_with_context(&[], CLIENT_AGENT_TOOLS, None),
        },
        Case {
            name: "client_held_agent_tools_thinking_high",
            default_thinking: None,
            build: || build_prompt_with_context(&[], CLIENT_AGENT_TOOLS, Some("high")),
        },
        Case {
            name: "client_held_agent_tools_thinking_disabled",
            default_thinking: None,
            build: || build_prompt_with_context(&[], CLIENT_AGENT_TOOLS, Some("disabled")),
        },
    ]
}

#[test]
fn chatml_prompts_are_byte_identical_to_8_69_0() {
    let _lock = env_lock();
    let mut failures = Vec::new();
    let all = cases();
    for case in &all {
        let mut env = EnvGuard::new();
        env.set("MODEL_CHAT_TEMPLATE", Some("chatml"));
        env.set("DEFAULT_THINKING_MODE", case.default_thinking);
        let rendered = (case.build)().replace(media_marker(), MARKER_PLACEHOLDER);
        drop(env);
        if let Err(e) = check_fixture("chatml", case.name, rendered.as_bytes()) {
            failures.push(e);
        }
    }
    assert!(
        failures.is_empty(),
        "{} of {} ChatML cases differ from 8.69.0:\n{}",
        failures.len(),
        all.len(),
        failures.join("\n")
    );
}
