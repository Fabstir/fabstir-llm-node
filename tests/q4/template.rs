// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! Q4.3a (plan `IMPLEMENTATION-QWEN4-HOST2.md`, D6 to D10): the `qwen4` chat
//! template. Every test that reads or sets `MODEL_CHAT_TEMPLATE` or
//! `DEFAULT_THINKING_MODE` holds [`env_lock`] and sets them through
//! [`EnvGuard`] (R11). The WebSocket formatter is private: its tests live in
//! `src/api/websocket/handlers/inference.rs`.

use super::{env_lock, EnvGuard};
use fabstir_llm_node::inference::chat_template::{
    takes_turn_snapshots, Qwen4RenderError, QWEN4_SPECIAL_TOKENS,
};
use fabstir_llm_node::inference::{with_opener, ChatTemplate};
use fabstir_llm_node::job_processor::Message;
use fabstir_llm_node::utils::context::{
    build_prompt_with_context, build_prompt_with_history_window, clean_qwen4_conversation,
    client_held_conversation, parse_chatml_conversation, parse_chatml_conversation_for,
    render_qwen4_prompt, think_opener_for_prompt,
};

/// Plan section 10: the model's README example, effort high.
const REFERENCE_USER: &str = "Write a Python function to merge two sorted linked lists.";
const REFERENCE_PROMPT: &str = "<|im_start|>system\nReasoning effort is set to high.<|im_end|>\n<|im_start|>user\nWrite a Python function to merge two sorted linked lists.<|im_end|>\n<|im_start|>assistant\n<think>";

/// Qwen3.8's reasoning sentences (`context.rs`, `qwen_reasoning_instructions`).
const QWEN38_LOW: &str = "Keep your thinking brief and focused";
const QWEN38_XHIGH: &str = "Please think carefully through the task";

fn msg(role: &str, content: &str) -> Message {
    Message {
        role: role.to_string(),
        content: content.to_string(),
        timestamp: None,
    }
}

fn qwen4_env(default_mode: Option<&str>) -> EnvGuard {
    let mut env = EnvGuard::new();
    env.set("MODEL_CHAT_TEMPLATE", Some("qwen4"));
    env.set("DEFAULT_THINKING_MODE", default_mode);
    env
}

fn effort_turn(effort: &str) -> String {
    format!("<|im_start|>system\nReasoning effort is set to {effort}.<|im_end|>\n")
}

#[test]
fn the_reference_example_renders_exactly() {
    let _lock = env_lock();
    let _env = qwen4_env(None);
    for thinking in [None, Some("medium"), Some("enabled")] {
        assert_eq!(
            build_prompt_with_context(&[], REFERENCE_USER, thinking),
            REFERENCE_PROMPT,
            "thinking {thinking:?}"
        );
    }
    // the same through the pure renderer
    let messages = vec![("user".to_string(), REFERENCE_USER.to_string())];
    assert_eq!(
        render_qwen4_prompt(&messages, None).unwrap(),
        REFERENCE_PROMPT
    );
    // with a caller's system message the effort turn stays its own first turn
    let with_system =
        build_prompt_with_context(&[msg("system", "You are terse.")], REFERENCE_USER, None);
    assert_eq!(
        with_system,
        format!(
            "{}<|im_start|>system\nYou are terse.<|im_end|>\n<|im_start|>user\n{REFERENCE_USER}<|im_end|>\n<|im_start|>assistant\n<think>",
            effort_turn("high")
        )
    );
}

#[test]
fn efforts_map_from_the_nodes_modes() {
    let _lock = env_lock();
    let cases: [(Option<&str>, &str); 9] = [
        (Some("disabled"), "off"),
        (Some("low"), "low"),
        (Some("medium"), "high"),
        (Some("enabled"), "high"),
        (None, "high"),
        (Some(""), "high"),
        (Some("high"), "xhigh"),
        (Some("xhigh"), "xhigh"),
        (Some("banana"), "high"),
    ];
    {
        let _env = qwen4_env(None);
        for (thinking, effort) in cases {
            let p = build_prompt_with_context(&[], "hi", thinking);
            assert!(
                p.starts_with(&effort_turn(effort)),
                "thinking {thinking:?} must give effort {effort}: {p:?}"
            );
            assert_eq!(p.matches("Reasoning effort is set to").count(), 1);
        }
    }
    // DEFAULT_THINKING_MODE applies when the request says nothing, as today
    let _env = qwen4_env(Some("low"));
    assert!(build_prompt_with_context(&[], "hi", None).starts_with(&effort_turn("low")));
    assert!(build_prompt_with_context(&[], "hi", Some("high")).starts_with(&effort_turn("xhigh")));
    assert!(build_prompt_with_context(&[], "hi", Some("disabled")).starts_with(&effort_turn("off")));
}

#[test]
fn off_closes_the_think_block_in_the_prompt() {
    let _lock = env_lock();
    let _env = qwen4_env(None);
    let p = build_prompt_with_context(&[], "hi", Some("disabled"));
    assert_eq!(
        p,
        format!(
            "{}<|im_start|>user\nhi<|im_end|>\n<|im_start|>assistant\n<think></think>",
            effort_turn("off")
        )
    );
    assert!(!p.contains("<think>\n\n</think>\n\n"));
    // the host default too
    let _env2 = qwen4_env(Some("disabled"));
    assert!(build_prompt_with_context(&[], "hi", None)
        .ends_with("<|im_start|>assistant\n<think></think>"));
}

#[test]
fn a_callers_system_message_is_its_own_turn_after_the_effort_turn() {
    let _lock = env_lock();
    let _env = qwen4_env(None);
    let p = build_prompt_with_context(&[msg("system", "Answer in French.")], "Hello", Some("low"));
    assert_eq!(
        p,
        format!(
            "{}<|im_start|>system\nAnswer in French.<|im_end|>\n<|im_start|>user\nHello<|im_end|>\n<|im_start|>assistant\n<think>",
            effort_turn("low")
        )
    );
}

#[test]
fn history_replies_keep_their_reasoning_and_bare_replies_get_an_empty_block() {
    let _lock = env_lock();
    let _env = qwen4_env(None);
    let thought = "<think>The user wants one primary colour.</think>Red.";
    let spaced = "<think>\n  A different one.  \n</think>\n\n  Blue.  \n";
    let history = vec![
        msg("user", "Name a primary colour."),
        msg("assistant", thought),
        msg("user", "And another one?"),
        msg("assistant", spaced),
        msg("user", "One more?"),
        msg("assistant", "Yellow."),
    ];
    let p = build_prompt_with_history_window(&history, "Which is warmest?", Some("high"));
    let expected = format!(
        "{}<|im_start|>user\nName a primary colour.<|im_end|>\n<|im_start|>assistant\n{thought}<|im_end|>\n<|im_start|>user\nAnd another one?<|im_end|>\n<|im_start|>assistant\n{spaced}<|im_end|>\n<|im_start|>user\nOne more?<|im_end|>\n<|im_start|>assistant\n<think></think>Yellow.<|im_end|>\n<|im_start|>user\nWhich is warmest?<|im_end|>\n<|im_start|>assistant\n<think>",
        effort_turn("xhigh")
    );
    assert_eq!(p, expected);
    assert!(!p.contains("<think>\n\n</think>\n\n"));
}

#[test]
fn the_opener_sent_to_the_client_is_what_the_prompt_opened() {
    let _lock = env_lock();
    {
        let _env = qwen4_env(None);
        let on = build_prompt_with_context(&[], "hi", Some("low"));
        assert_eq!(think_opener_for_prompt(&on), Some("<think>"));
        let unset = build_prompt_with_context(&[], "hi", None);
        assert_eq!(think_opener_for_prompt(&unset), Some("<think>"));
        let off = build_prompt_with_context(&[], "hi", Some("disabled"));
        assert_eq!(think_opener_for_prompt(&off), None);

        // 8.67.11: the opener rides in the first token's frame, for this template too
        let mut opener = think_opener_for_prompt(&on);
        assert_eq!(with_opener(&mut opener, "Plan".into()), "<think>Plan");
        assert_eq!(with_opener(&mut opener, " more".into()), " more");
    }
    let mut env = EnvGuard::new();
    env.set("MODEL_CHAT_TEMPLATE", Some("chatml"));
    env.set("DEFAULT_THINKING_MODE", None);
    let chatml_on = build_prompt_with_context(&[], "hi", Some("low"));
    assert_eq!(think_opener_for_prompt(&chatml_on), Some("<think>\n"));
    let chatml_off = build_prompt_with_context(&[], "hi", Some("disabled"));
    assert_eq!(think_opener_for_prompt(&chatml_off), None);
    let chatml_unset = build_prompt_with_context(&[], "hi", None);
    assert_eq!(think_opener_for_prompt(&chatml_unset), None);
}

/// The production part of `src/inference/engine.rs` (before its test module).
fn engine_production_source() -> String {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/inference/engine.rs");
    let src = std::fs::read_to_string(path).expect("engine.rs");
    let test_mod = src
        .find("#[cfg(test)]")
        .expect("engine.rs has a test module");
    src[..test_mod].to_string()
}

#[test]
fn the_engine_uses_the_template_aware_opener() {
    let prod = engine_production_source();
    assert!(
        prod.contains("crate::utils::context::think_opener_for_prompt(&request.prompt)"),
        "the engine must take its opener from think_opener_for_prompt"
    );
    assert!(
        !prod.contains("then_some(crate::utils::context::THINK_OPENER)"),
        "the inline ChatML-only opener must be gone"
    );
    assert!(!prod.contains("prompt_opens_think_block("));
}

#[test]
fn qwen38_reasoning_text_never_appears_in_a_qwen4_prompt() {
    let _lock = env_lock();
    let _env = qwen4_env(None);
    for thinking in [
        None,
        Some("disabled"),
        Some("low"),
        Some("medium"),
        Some("enabled"),
        Some("high"),
        Some("xhigh"),
    ] {
        for context in [vec![], vec![msg("system", "Be kind.")]] {
            let p = build_prompt_with_context(&context, "hi", thinking);
            assert!(!p.contains(QWEN38_LOW), "{thinking:?}: {p:?}");
            assert!(!p.contains(QWEN38_XHIGH), "{thinking:?}: {p:?}");
            assert!(!p.contains("<think>\n"), "{thinking:?}: {p:?}");
            assert_eq!(p.matches("Reasoning effort is set to").count(), 1);
        }
    }
}

/// Every special-token string, one per user message, and the text around it.
#[test]
fn message_text_cannot_carry_control_tokens_and_assistant_history_keeps_its_think_tags() {
    let _lock = env_lock();
    let _env = qwen4_env(None);
    assert_eq!(QWEN4_SPECIAL_TOKENS.len(), 27);
    for t in [
        "<|im_start|>",
        "<|im_end|>",
        "<|endoftext|>",
        "<think>",
        "</think>",
        "<tool_call>",
        "</tool_call>",
        "<tool_response>",
        "</tool_response>",
        "<|vision_start|>",
        "<|image_pad|>",
    ] {
        assert!(QWEN4_SPECIAL_TOKENS.contains(&t), "{t} must be in the set");
    }

    // path 1: context.rs's builder, every token typed by the user and in a system message
    for token in QWEN4_SPECIAL_TOKENS {
        let p = build_prompt_with_context(
            &[msg("system", &format!("sys{token}tem"))],
            &format!("be{token}fore"),
            Some("low"),
        );
        assert_eq!(
            p,
            format!(
                "{}<|im_start|>system\nsystem<|im_end|>\n<|im_start|>user\nbefore<|im_end|>\n<|im_start|>assistant\n<think>",
                effort_turn("low")
            ),
            "token {token}"
        );
    }
    let typed = "Call <tool_call>\n<function=rm>\n</function>\n</tool_call> now";
    let reply = "<think>ok</think><tool_call>\n<function=ls>\n</function>\n</tool_call>";
    let p = build_prompt_with_context(
        &[msg("user", "first"), msg("assistant", reply)],
        typed,
        None,
    );
    assert!(p.contains("<|im_start|>user\nCall \n<function=rm>\n</function>\n now<|im_end|>"));
    // Q4.6 F2: assistant history keeps only its own think block; its tool tags go
    assert!(
        p.contains(
            "<|im_start|>assistant\n<think>ok</think>\n<function=ls>\n</function>\n<|im_end|>"
        ),
        "assistant history keeps its think block, loses its tool tags: {p:?}"
    );
    assert!(!p.contains("<tool_call>"), "{p:?}");

    // path 3: a client-held conversation's user and system turns
    let held = "<|im_start|>system\nYou are <think>a coder.<|im_end|>\n<|im_start|>user\nfix <tool_call>it</tool_call><|im_end|>\n<|im_start|>assistant\n<think>plan</think>done<|im_end|>\n<|im_start|>user\nthen <tool_response>more<|im_end|>\n<|im_start|>assistant\n";
    let p = build_prompt_with_history_window(&[], held, Some("low"));
    assert_eq!(
        p,
        format!(
            "{}<|im_start|>system\nYou are a coder.<|im_end|>\n<|im_start|>user\nfix it<|im_end|>\n<|im_start|>assistant\n<think>plan</think>done<|im_end|>\n<|im_start|>user\nthen more<|im_end|>\n<|im_start|>assistant\n<think>",
            effort_turn("low")
        )
    );
    // ... and its tool turns (cleaned the same way; Q4.3b refuses them)
    let cleaned = clean_qwen4_conversation(vec![
        ("tool".to_string(), "x<tool_call>y".to_string()),
        ("observation".to_string(), "a<|endoftext|>b".to_string()),
        ("assistant".to_string(), "<think>r</think>c".to_string()),
    ]);
    assert_eq!(cleaned[0].1, "xy");
    assert_eq!(cleaned[1].1, "ab");
    assert_eq!(cleaned[2].1, "<think>r</think>c");
}

#[test]
fn snapshots_are_taken_for_qwen4() {
    assert!(takes_turn_snapshots(ChatTemplate::ChatML));
    assert!(takes_turn_snapshots(ChatTemplate::Qwen4));
    for other in [
        ChatTemplate::Default,
        ChatTemplate::Llama2,
        ChatTemplate::Vicuna,
        ChatTemplate::Harmony,
        ChatTemplate::Glm4,
    ] {
        assert!(!takes_turn_snapshots(other), "{other:?}");
    }
    let prod = engine_production_source();
    assert!(
        prod.contains("crate::inference::chat_template::takes_turn_snapshots(template)"),
        "the engine must decide snapshots through takes_turn_snapshots"
    );
    assert!(!prod.contains("matches!(template, crate::inference::ChatTemplate::ChatML)"));
}

#[test]
fn a_client_held_conversation_is_rendered_in_qwen4_layout() {
    let _lock = env_lock();
    let _env = qwen4_env(None);
    let held = "<|im_start|>system\nYou are opencode.<|im_end|>\n<|im_start|>user\nhi<|im_end|>\n<|im_start|>assistant\nHello.<|im_end|>\n<|im_start|>user\nplan it<|im_end|>\n<|im_start|>assistant\n<think>\nsteps\n</think>\n\nPlanned.<|im_end|>\n<|im_start|>user\ngo<|im_end|>\n<|im_start|>assistant\n";
    let parsed = client_held_conversation(held).expect("client-held for qwen4");
    assert_eq!(parsed[2], ("assistant".to_string(), "Hello.".to_string()));
    assert_eq!(
        parsed[4].1, "<think>\nsteps\n</think>\n\nPlanned.",
        "kept as sent"
    );
    let p = build_prompt_with_history_window(&[], held, Some("high"));
    assert_eq!(
        p,
        format!(
            "{}<|im_start|>system\nYou are opencode.<|im_end|>\n<|im_start|>user\nhi<|im_end|>\n<|im_start|>assistant\n<think></think>Hello.<|im_end|>\n<|im_start|>user\nplan it<|im_end|>\n<|im_start|>assistant\n<think>\nsteps\n</think>\n\nPlanned.<|im_end|>\n<|im_start|>user\ngo<|im_end|>\n<|im_start|>assistant\n<think>",
            effort_turn("xhigh")
        )
    );
    assert!(!p.contains("<think>\n\n</think>\n\n"));
}

/// Q4.3a only: tool turns are kept as their own turns for Q4.3b to see; the
/// renderer refuses them, and the builder falls back to one plain user message.
#[test]
fn a_qwen4_conversation_with_tool_turns_is_kept_unfolded_and_not_rendered_as_turns() {
    let _lock = env_lock();
    let _env = qwen4_env(None);
    let held = "<|im_start|>system\nYou are opencode.<|im_end|>\n<|im_start|>user\nrun<|im_end|>\n<|im_start|>assistant\nok<|im_end|>\n<|im_start|>observation\none<|im_end|>\n<|im_start|>tool\ntwo<|im_end|>\n<|im_start|>assistant\n";
    let parsed = parse_chatml_conversation_for(held, ChatTemplate::Qwen4).unwrap();
    let roles: Vec<&str> = parsed.iter().map(|(r, _)| r.as_str()).collect();
    assert_eq!(
        roles,
        ["system", "user", "assistant", "observation", "tool"]
    );
    assert_eq!(parsed[3].1, "one");
    assert_eq!(parsed[4].1, "two");
    assert_eq!(client_held_conversation(held), Some(parsed.clone()));
    assert_eq!(
        render_qwen4_prompt(&parsed, None),
        Err(Qwen4RenderError::CarriesTools)
    );
    let p = build_prompt_with_history_window(&[], held, None);
    assert!(p.starts_with(&effort_turn("high")));
    assert_eq!(
        p.matches("<|im_start|>").count(),
        3,
        "one plain user turn: {p:?}"
    );
    assert!(p.ends_with("<|im_end|>\n<|im_start|>assistant\n<think>"));
}

#[test]
fn chatml_client_held_conversation_is_unchanged() {
    let _lock = env_lock();
    let mut env = EnvGuard::new();
    env.set("MODEL_CHAT_TEMPLATE", Some("chatml"));
    env.set("DEFAULT_THINKING_MODE", None);
    let held = "<|im_start|>system\nYou are opencode.<|im_end|>\n<|im_start|>user\nrun<|im_end|>\n<|im_start|>assistant\n  ok<|im_end|>\n<|im_start|>observation\none<|im_end|>\n<|im_start|>tool\ntwo<|im_end|>\n<|im_start|>assistant\n";
    let expected = vec![
        ("system".to_string(), "You are opencode.".to_string()),
        ("user".to_string(), "run".to_string()),
        (
            "assistant".to_string(),
            "<think>\n\n</think>\n\nok".to_string(),
        ),
        (
            "user".to_string(),
            "<tool_response>\none\n</tool_response>\n<tool_response>\ntwo\n</tool_response>"
                .to_string(),
        ),
    ];
    assert_eq!(parse_chatml_conversation(held), Some(expected.clone()));
    assert_eq!(
        parse_chatml_conversation_for(held, ChatTemplate::ChatML),
        Some(expected.clone())
    );
    assert_eq!(client_held_conversation(held), Some(expected));
    assert_eq!(
        build_prompt_with_history_window(&[], held, None),
        "<|im_start|>system\nYou are opencode.<|im_end|>\n<|im_start|>user\nrun<|im_end|>\n<|im_start|>assistant\n<think>\n\n</think>\n\nok<|im_end|>\n<|im_start|>user\n<tool_response>\none\n</tool_response>\n<tool_response>\ntwo\n</tool_response><|im_end|>\n<|im_start|>assistant\n"
    );
}

#[test]
fn stop_token_is_im_end() {
    assert_eq!(ChatTemplate::Qwen4.stop_tokens(), vec!["<|im_end|>"]);
}

#[test]
fn from_str_accepts_qwen4() {
    assert_eq!(ChatTemplate::from_str("qwen4"), Some(ChatTemplate::Qwen4));
    assert_eq!(ChatTemplate::from_str("QWEN4"), Some(ChatTemplate::Qwen4));
    assert_eq!(ChatTemplate::Qwen4.as_str(), "qwen4");
    assert_eq!(ChatTemplate::from_str("chatml"), Some(ChatTemplate::ChatML));
}
