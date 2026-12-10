// Copyright (c) 2025 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! 8.67.9: a client that sends its whole conversation as ChatML (the orchestrator's
//! OpenAI daemon, used by coding agents such as OpenCode) gets it rendered with its
//! roles intact and on its own. Before, the node flattened it into one user message and
//! put its own stored history in front, so the model saw every turn again on every
//! request, in two tool-call formats, and drifted between them (traces of 30 Nov 2026).
//!
//! The fixture is a real prompt from the shipped 0.9.1 converter (`convertOpenAIMessages`)
//! for a two-tool-call conversation.
//!
//! These tests read and set the process-wide `MODEL_CHAT_TEMPLATE` and `DEFAULT_THINKING_MODE`. Each one
//! takes one lock for its whole body (`chatml_env`), so the suite gives the same result on any number of
//! test threads and in any order. Before, it was only right on one thread, and one test relied on an
//! earlier one having set the template.
#![allow(clippy::await_holding_lock)] // a single-threaded test runtime; the lock IS the point
use fabstir_llm_node::api::ApiServer;
use fabstir_llm_node::job_processor::Message;
use fabstir_llm_node::utils::context::{
    build_prompt_with_history_window, client_held_conversation, extract_latest_user_message,
    parse_chatml_conversation, prompt_with_search_results,
};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

const DAEMON_PROMPT: &str = include_str!("fixtures/daemon_chatml_prompt_0.9.1.txt");

static ENV: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// The environment as a ChatML host has it, held until the guard is dropped. A test that needs another
/// template sets it AFTER taking the guard. A test that panicked while holding it does not block the rest.
#[must_use = "the environment is this test's only while the guard lives"]
fn chatml_env() -> std::sync::MutexGuard<'static, ()> {
    let guard = ENV.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    std::env::set_var("MODEL_CHAT_TEMPLATE", "chatml");
    std::env::remove_var("DEFAULT_THINKING_MODE");
    guard
}

// ---- the parser -------------------------------------------------------------------

#[test]
fn the_daemons_prompt_parses_into_its_six_messages_with_roles() {
    let _env = chatml_env();
    let m = parse_chatml_conversation(DAEMON_PROMPT).expect("a whole ChatML conversation");
    let roles: Vec<&str> = m.iter().map(|(r, _)| r.as_str()).collect();
    assert_eq!(
        roles,
        ["system", "user", "assistant", "user", "assistant", "user"]
    );
    assert!(m[0].1.starts_with("You are opencode, a coding agent."));
    assert!(m[0].1.contains("# Tools"));
    assert_eq!(m[1].1, "Create todo.py, then run the tests.");
    assert!(m[2]
        .1
        .starts_with("<think>\n\n</think>\n\n<tool_call>{\"name\":\"write\""));
    assert_eq!(
        m[3].1,
        "<tool_response>\nWrote file successfully.\n</tool_response>"
    );
    assert_eq!(
        m[5].1,
        "<tool_response>\n2 passed in 0.01s\n</tool_response>"
    );
}

#[test]
fn a_ui_transcript_is_not_a_chatml_conversation() {
    let _env = chatml_env();
    assert!(parse_chatml_conversation("User: hi\n\nAssistant: hello\n\nUser: and now?").is_none());
}

#[test]
fn a_message_that_only_quotes_a_marker_is_not_a_conversation() {
    let _env = chatml_env();
    assert!(parse_chatml_conversation("What does <|im_start|>user mean in ChatML?").is_none());
}

#[test]
fn text_after_the_open_assistant_turn_is_refused() {
    let _env = chatml_env();
    let p = "<|im_start|>user\nhi<|im_end|>\n<|im_start|>assistant\nsneaked in";
    assert!(parse_chatml_conversation(p).is_none());
}

#[test]
fn a_conversation_without_the_open_assistant_turn_is_refused() {
    let _env = chatml_env();
    assert!(parse_chatml_conversation("<|im_start|>user\nhi<|im_end|>\n").is_none());
}

#[test]
fn an_unknown_role_is_refused() {
    let _env = chatml_env();
    let p = "<|im_start|>narrator\nonce<|im_end|>\n<|im_start|>user\nhi<|im_end|>\n<|im_start|>assistant\n";
    assert!(parse_chatml_conversation(p).is_none());
}

#[test]
fn a_conversation_with_no_user_message_is_refused() {
    let _env = chatml_env();
    let p = "<|im_start|>system\nrules<|im_end|>\n<|im_start|>assistant\n";
    assert!(parse_chatml_conversation(p).is_none());
}

#[test]
fn a_block_missing_its_end_is_refused() {
    let _env = chatml_env();
    let p = "<|im_start|>user\nhi\n<|im_start|>user\nagain<|im_end|>\n<|im_start|>assistant\n";
    assert!(parse_chatml_conversation(p).is_none());
}

#[test]
fn leading_whitespace_and_the_tool_role_are_accepted() {
    let _env = chatml_env();
    let p = "\n  <|im_start|>user\nrun it<|im_end|>\n<|im_start|>tool\nok<|im_end|>\n<|im_start|>assistant\n";
    let m = parse_chatml_conversation(p).unwrap();
    assert_eq!(
        m[1],
        (
            "user".to_string(),
            "<tool_response>\nok\n</tool_response>".to_string()
        )
    );
}

// ---- the rendering ----------------------------------------------------------------

#[test]
fn a_small_conversation_renders_byte_for_byte_with_its_roles() {
    let _env = chatml_env();
    let p = "<|im_start|>system\nBe brief.\n<|im_end|>\n<|im_start|>user\nhi\n<|im_end|>\n<|im_start|>assistant\n<tool_call>{\"name\":\"bash\",\"arguments\":{\"command\":\"ls\"}}</tool_call>\n<|im_end|>\n<|im_start|>observation\na.txt\n<|im_end|>\n<|im_start|>assistant\n";
    let got = build_prompt_with_history_window(&[], p, Some("xhigh"));
    let want = "<|im_start|>system\nReasoning effort is set to xhigh. Please think carefully through the task, validate key assumptions, consider plausible alternatives, and prioritize correctness, consistency, and clarity in the final answer.\n\nBe brief.<|im_end|>\n<|im_start|>user\nhi<|im_end|>\n<|im_start|>assistant\n<think>\n\n</think>\n\n<tool_call>{\"name\":\"bash\",\"arguments\":{\"command\":\"ls\"}}</tool_call><|im_end|>\n<|im_start|>user\n<tool_response>\na.txt\n</tool_response><|im_end|>\n<|im_start|>assistant\n<think>\n";
    assert_eq!(got, want);
}

#[test]
fn the_daemons_prompt_renders_every_message_once_with_real_roles() {
    let _env = chatml_env();
    let got = build_prompt_with_history_window(&[], DAEMON_PROMPT, Some("xhigh"));
    assert_eq!(got.matches("<|im_start|>system").count(), 1);
    assert_eq!(
        got.matches("<|im_start|>assistant\n<think>\n\n</think>\n\n<tool_call>")
            .count(),
        2
    );
    assert_eq!(got.matches("<|im_start|>user\n<tool_response>").count(), 2);
    for once in [
        "Create todo.py, then run the tests.",
        "Wrote file successfully.",
        "2 passed in 0.01s",
        "# Tools",
    ] {
        assert_eq!(
            got.matches(once).count(),
            1,
            "{once:?} must appear exactly once"
        );
    }
    assert!(
        !got.contains("observation"),
        "no role the model was not trained on"
    );
    assert!(got.ends_with("<|im_start|>assistant\n<think>\n"));
}

#[test]
fn a_thinking_level_goes_into_the_clients_system_message_not_a_second_one() {
    let _env = chatml_env();
    let got = build_prompt_with_history_window(&[], DAEMON_PROMPT, Some("high"));
    assert_eq!(got.matches("<|im_start|>system").count(), 1);
    assert!(got.contains("You are opencode, a coding agent."));
}

#[test]
fn a_ui_transcript_still_renders_as_one_user_message() {
    let _env = chatml_env();
    let got =
        build_prompt_with_history_window(&[], "User: hi\n\nAssistant: hello\n\nUser: next", None);
    assert_eq!(
        got.matches("<|im_start|>user").count(),
        1,
        "unchanged behaviour for the UI"
    );
}

// ---- the session turn -------------------------------------------------------------

/// What the node stored after the daemon's first turn: the daemon's first prompt as the
/// user message, and the model's raw reply in its OWN tool-call format.
fn stored_after_first_turn() -> Vec<Message> {
    vec![
        Message {
            role: "user".into(),
            content: "<|im_start|>user\nCreate todo.py, then run the tests.\n<|im_end|>\n<|im_start|>assistant\n".into(),
            timestamp: None,
        },
        Message {
            role: "assistant".into(),
            content: "<think>\nWrite it.\n</think>\n\n<tool_call>\n<function=write>\n<parameter=filePath>\ntodo.py\n</parameter>\n<parameter=content>\nprint(\"hi\")\n</parameter>\n</function>\n</tool_call>".into(),
            timestamp: None,
        },
    ]
}

#[test]
fn why_stored_history_must_not_be_used_the_old_extraction_returns_the_whole_prompt() {
    let _env = chatml_env();
    // The daemon replays the call as JSON, so the stored native reply is never found
    // in its next prompt and the old rule fell back to the whole prompt as "new".
    let got = extract_latest_user_message(DAEMON_PROMPT, &stored_after_first_turn());
    assert_eq!(got, DAEMON_PROMPT);
}

async fn server_with_session(stored: &[Message]) -> ApiServer {
    let server = ApiServer::new_for_test();
    let mut store = server.session_store().write().await;
    store
        .create_session_with_id(k77().as_str().to_string(), Default::default())
        .await
        .unwrap();
    for m in stored {
        store.update_session(k77().as_str(), m.clone()).await.unwrap();
    }
    drop(store);
    server
}

#[tokio::test]
async fn a_whole_conversation_is_taken_alone_and_not_stored() {
    let _env = chatml_env();
    let server = server_with_session(&stored_after_first_turn()).await;
    let alive = Arc::new(AtomicBool::new(true));
    let (latest, history, owner, store_turn) = server
        .session_turn_inputs(
            "conn-1",
            Some("77"),
            Some(&k77()),
            None,
            Some(&[9u8; 32]),
            true,
            "",
            DAEMON_PROMPT,
            &alive,
        )
        .await;
    assert_eq!(
        latest, DAEMON_PROMPT,
        "the client's conversation, untouched"
    );
    assert!(history.is_empty(), "no stored history in front of it");
    assert!(
        owner.is_none(),
        "no context reuse bookkeeping for a client-held conversation"
    );
    assert!(
        !store_turn,
        "the client holds the conversation; the node does not store it"
    );
}

#[tokio::test]
async fn a_ui_transcript_on_a_session_still_gets_its_stored_history() {
    let _env = chatml_env();
    let stored = vec![
        Message {
            role: "user".into(),
            content: "hi".into(),
            timestamp: None,
        },
        Message {
            role: "assistant".into(),
            content: "hello".into(),
            timestamp: None,
        },
    ];
    let server = server_with_session(&stored).await;
    let alive = Arc::new(AtomicBool::new(true));
    let (latest, history, _owner, store_turn) = server
        .session_turn_inputs(
            "conn-1",
            Some("77"),
            Some(&k77()),
            None,
            Some(&[9u8; 32]),
            true,
            "",
            "User: hi\n\nAssistant: hello\n\nUser: next",
            &alive,
        )
        .await;
    assert_eq!(latest, "User: next");
    assert_eq!(history.len(), 2, "unchanged behaviour for the UI");
    assert!(store_turn);
}

// ---- after review (8.67.9) --------------------------------------------------------

#[test]
fn consecutive_tool_results_share_one_user_turn() {
    let _env = chatml_env();
    let p = "<|im_start|>user\nrun both<|im_end|>\n<|im_start|>assistant\n<tool_call>a</tool_call><tool_call>b</tool_call><|im_end|>\n<|im_start|>observation\none<|im_end|>\n<|im_start|>observation\ntwo<|im_end|>\n<|im_start|>assistant\n";
    let m = parse_chatml_conversation(p).unwrap();
    assert_eq!(m.len(), 3);
    assert_eq!(
        m[2].1,
        "<tool_response>\none\n</tool_response>\n<tool_response>\ntwo\n</tool_response>"
    );
}

#[test]
fn a_single_preformatted_user_turn_is_not_a_client_held_conversation() {
    let _env = chatml_env();
    let p = "<|im_start|>user\nhi<|im_end|>\n<|im_start|>assistant\n";
    assert!(parse_chatml_conversation(p).is_some(), "it parses");
    assert!(
        client_held_conversation(p).is_none(),
        "but carries no history, so stored history still applies"
    );
}

#[test]
fn the_daemons_first_request_system_plus_user_is_client_held() {
    let _env = chatml_env();
    let p = "<|im_start|>system\nYou are opencode.<|im_end|>\n<|im_start|>user\nhi<|im_end|>\n<|im_start|>assistant\n";
    assert!(client_held_conversation(p).is_some());
}

#[test]
fn on_a_non_chatml_model_nothing_is_client_held_and_rendering_is_unchanged() {
    let _env = chatml_env();
    std::env::remove_var("DEFAULT_THINKING_MODE");
    for template in ["harmony", "glm4"] {
        std::env::set_var("MODEL_CHAT_TEMPLATE", template);
        assert!(
            client_held_conversation(DAEMON_PROMPT).is_none(),
            "{template}"
        );
    }
}

#[tokio::test]
async fn on_a_non_chatml_model_the_session_keeps_its_stored_history() {
    let _env = chatml_env();
    std::env::set_var("MODEL_CHAT_TEMPLATE", "harmony");
    let server = server_with_session(&stored_after_first_turn()).await;
    let alive = Arc::new(AtomicBool::new(true));
    let (_latest, history, _owner, store_turn) = server
        .session_turn_inputs(
            "conn-1",
            Some("77"),
            Some(&k77()),
            None,
            Some(&[9u8; 32]),
            true,
            "",
            DAEMON_PROMPT,
            &alive,
        )
        .await;
    assert_eq!(
        history.len(),
        2,
        "unchanged behaviour where the renderer cannot keep the roles"
    );
    assert!(store_turn);
}

#[test]
fn web_search_results_become_a_turn_inside_a_client_held_conversation() {
    let _env = chatml_env();
    let got = prompt_with_search_results(DAEMON_PROMPT, "\nResult: Rust 1.90 is out.\n");
    assert!(
        client_held_conversation(&got).is_some(),
        "still a conversation after the results go in"
    );
    assert!(got.ends_with(
        "<|im_start|>user\nResult: Rust 1.90 is out.<|im_end|>\n<|im_start|>assistant\n"
    ));
    let rendered = build_prompt_with_history_window(&[], &got, None);
    assert_eq!(rendered.matches("<|im_start|>system").count(), 1);
    assert!(rendered.contains("<|im_start|>user\nResult: Rust 1.90 is out.<|im_end|>"));
}

#[test]
fn web_search_results_still_go_in_front_of_an_ordinary_prompt() {
    let _env = chatml_env();
    assert_eq!(
        prompt_with_search_results("User: hi", "[results]\n"),
        "[results]\nUser: hi"
    );
    assert_eq!(prompt_with_search_results("User: hi", ""), "User: hi");
}

// ---- the model's own template (8.67.10) ---------------------------------------------

/// What orchestrator 0.9.2 sends in its native format (FABSTIR_TOOL_FORMAT=function) for
/// one agent conversation, and what the model's OWN chat template (read from the GGUF,
/// rendered with jinja2) produces for the same messages and tools, reasoning effort xhigh.
const DAEMON_092_FUNCTION_PROMPT: &str = include_str!("fixtures/daemon_0.9.2_function_prompt.txt");
const QWEN38_TEMPLATE_GOLDEN_XHIGH: &str =
    include_str!("fixtures/qwen38_template_golden_xhigh.txt");

#[test]
fn the_daemons_native_prompt_renders_exactly_as_the_models_own_template() {
    let _env = chatml_env();
    let got = build_prompt_with_history_window(&[], DAEMON_092_FUNCTION_PROMPT, Some("xhigh"));
    if got != QWEN38_TEMPLATE_GOLDEN_XHIGH {
        let at = got
            .bytes()
            .zip(QWEN38_TEMPLATE_GOLDEN_XHIGH.bytes())
            .position(|(a, b)| a != b)
            .unwrap_or(got.len().min(QWEN38_TEMPLATE_GOLDEN_XHIGH.len()));
        let from = at.saturating_sub(80);
        panic!(
            "differs at byte {at}:\n node: {:?}\n tmpl: {:?}",
            &got[from..(at + 80).min(got.len())],
            &QWEN38_TEMPLATE_GOLDEN_XHIGH[from..(at + 80).min(QWEN38_TEMPLATE_GOLDEN_XHIGH.len())]
        );
    }
}

#[test]
fn the_reply_opens_inside_a_think_block_when_a_thinking_level_is_set() {
    let _env = chatml_env();
    let on = build_prompt_with_history_window(&[], DAEMON_PROMPT, Some("xhigh"));
    assert!(fabstir_llm_node::utils::context::prompt_opens_think_block(
        &on
    ));
    let unset = build_prompt_with_history_window(&[], "User: hi", None);
    assert!(
        unset.ends_with("<|im_start|>assistant\n"),
        "no thinking level set: unchanged, as hosts that never opted in expect"
    );

    let off = build_prompt_with_history_window(&[], "User: hi", Some("disabled"));
    assert!(off.ends_with("<think>\n\n</think>\n\n"));
    assert!(!fabstir_llm_node::utils::context::prompt_opens_think_block(
        &off
    ));
}

#[test]
fn an_assistant_turn_that_already_carries_its_reasoning_keeps_it() {
    let _env = chatml_env();
    let p = "<|im_start|>user\nhi<|im_end|>\n<|im_start|>assistant\n<think>\nplan\n</think>\n\ndone<|im_end|>\n<|im_start|>user\nmore<|im_end|>\n<|im_start|>assistant\n";
    let m = parse_chatml_conversation(p).unwrap();
    assert_eq!(m[1].1, "<think>\nplan\n</think>\n\ndone");
}

#[test]
fn no_seed_means_a_fresh_random_seed_and_a_client_seed_is_kept() {
    let _env = chatml_env();
    use fabstir_llm_node::inference::sampler_seed;
    assert_eq!(
        sampler_seed(None),
        0xFFFF_FFFF,
        "llama.cpp LLAMA_DEFAULT_SEED = draw a random seed"
    );
    assert_eq!(sampler_seed(Some(42)), 42);
    assert_ne!(
        sampler_seed(None),
        0,
        "0 is a fixed seed: the same prompt gave the same reply"
    );
}

#[test]
fn the_think_opener_rides_in_the_first_tokens_frame_once() {
    let _env = chatml_env();
    use fabstir_llm_node::inference::with_opener;
    let mut opener = Some("<think>\n");
    assert_eq!(with_opener(&mut opener, "Plan".into()), "<think>\nPlan");
    assert_eq!(
        with_opener(&mut opener, " more".into()),
        " more",
        "only once"
    );
    let mut none: Option<&'static str> = None;
    assert_eq!(with_opener(&mut none, "x".into()), "x");
}

#[test]
fn every_client_seed_is_repeatable_and_none_becomes_random() {
    let _env = chatml_env();
    use fabstir_llm_node::inference::sampler_seed;
    // unchanged from 8.67.11 below the sentinel
    assert_eq!(sampler_seed(Some(0)), 0);
    assert_eq!(sampler_seed(Some(4_294_967_294)), 4_294_967_294);
    // the sentinel itself and above: never random, repeatable, not a small seed's result
    for s in [
        4_294_967_295u64,
        1 << 32,
        (1 << 32) + 1,
        u64::MAX,
        9_007_199_254_740_991,
    ] {
        let got = sampler_seed(Some(s));
        assert_ne!(got, u32::MAX, "seed {s} must not become random");
        assert_eq!(got, sampler_seed(Some(s)), "seed {s} must repeat");
    }
    assert_ne!(sampler_seed(Some(1 << 32)), sampler_seed(Some(0)));
    assert_ne!(sampler_seed(Some((1 << 32) + 1)), sampler_seed(Some(1)));
}

/// SI1: the state key of the session labelled `"77"` (job 77).
fn k77() -> fabstir_llm_node::api::session_scope::StateKey {
    fabstir_llm_node::api::session_scope::StateKey::for_test(Some(77), "conn-1")
}
