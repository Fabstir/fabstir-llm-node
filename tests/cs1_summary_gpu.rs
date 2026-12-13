// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! CS1.3 (plan `IMPLEMENTATION-CONVERSATION-SUMMARY.md`, section 7): a summary
//! request end to end through the real `ApiServer` and a real engine, over the
//! encrypted WebSocket. The window is the rig's 8,192 tokens, so a summary is
//! at most 256 tokens and needs 320 tokens of room.
//!
//! Needs the GPU and models/qwen3vl-2b-test, so every test is #[ignore]; run
//! them one at a time, beside the live node only on Jules's word:
//!
//!   timeout 1200 cargo test -j 4 --test cs1_summary_gpu -- --ignored --test-threads=1 c01

#[path = "tc1_gpu_common/mod.rs"]
mod tc1_gpu_common;

use std::time::Duration;

use fabstir_llm_node::api::history_compaction::{summary_max_tokens, SUMMARY_SEED};
use fabstir_llm_node::api::tool_calling::request::{validate_summary, Limits};
use fabstir_llm_node::api::tool_calling::summary;
use serde_json::{json, Value};
use tc1_gpu_common::*;

const ROOM: usize = 256 + 64;

/// The tokens counted for `job` since `before`, read when they reach `want` or
/// after a second (as `cc1_cancel_gpu`).
async fn counted_since(rig: &Rig, job: u64, before: u64, want: u64) -> u64 {
    let mut counted = 0;
    for _ in 0..50 {
        counted = rig.server.tracked_tokens_for_test(job).await - before;
        if counted >= want {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    counted.max(rig.server.tracked_tokens_for_test(job).await - before)
}

/// A short piece of coding work, ending with the assistant's answer.
fn coding_work() -> Vec<Value> {
    vec![
        json!({"role": "system", "content": "You are a coding agent."}),
        json!({"role": "user", "content": "The build of the parser crate fails. Find out why and fix it."}),
        json!({"role": "assistant", "content": "I will read the build log first.", "tool_calls": [
            {"id": "call_1", "type": "function", "function": {"name": "shell", "arguments": "{\"command\":\"cargo build -p parser\"}"}}]}),
        json!({"role": "tool", "tool_call_id": "call_1", "content": "error[E0425]: cannot find value `tokens` in this scope\n --> src/lexer.rs:42:9"}),
        json!({"role": "assistant", "content": null, "tool_calls": [
            {"id": "call_2", "type": "function", "function": {"name": "edit", "arguments": "{\"path\":\"src/lexer.rs\",\"line\":42,\"text\":\"let tokens = Vec::new();\"}"}}]}),
        json!({"role": "tool", "tool_call_id": "call_2", "content": "Edited src/lexer.rs."}),
        json!({"role": "assistant", "content": "The build failed because `tokens` was not declared in src/lexer.rs at line 42. I declared it; the build passes now."}),
    ]
}

/// The host's own question for `messages`, exactly as the summary turn renders it.
fn hosts_question(messages: &[Value]) -> String {
    let payload = json!({"messages": messages, "history_compaction": {"summary": true}});
    let outer = json!({"type": "encrypted_message", "id": "q"});
    let request = validate_summary(&outer, &payload, &Limits::default()).expect("valid");
    let transcript = summary::transcript(&request.messages);
    summary::request_text(summary_max_tokens(N_CTX) / 2, &transcript.text)
}

fn summary_body(rig: &Rig, messages: &[Value]) -> Value {
    json!({"messages": messages, "history_compaction": {"summary": true}, "model": rig.model})
}

/// The invariants of a summary turn that ended normally.
fn check_summary(id: &str, turn: &Turn) -> String {
    let message = check_turn(id, turn);
    assert_eq!(message["tool_calls"], json!([]), "{id}");
    let finish = message["finish_reason"].as_str().unwrap();
    assert!(finish == "stop" || finish == "length", "{id}: {finish}");
    let content = message["content"].as_str().unwrap().to_string();
    assert!(!content.trim().is_empty(), "{id}: a summary was written");
    let used = turn.end["tokens_used"].as_u64().unwrap() as usize;
    assert!(
        used <= summary_max_tokens(N_CTX),
        "{id}: {used} tokens, above the summary's size"
    );
    content
}

#[tokio::test]
#[ignore = "needs the GPU and models/qwen3vl-2b-test"]
async fn c01_a_summary_request_gets_the_hosts_summary_billed_as_sent() {
    let rig = rig_summary(true).await;
    let v = version(&rig).await;
    assert_eq!(v["capabilities"]["conversationSummary"], true);
    assert!(v["features"]
        .as_array()
        .unwrap()
        .contains(&json!("conversation-summary-v1")));
    let job = 9301;
    let (mut ws, key) = session(&rig, job).await;
    let before = rig.server.tracked_tokens_for_test(job).await;
    let mut work = coding_work();
    work.push(json!({"role": "user", "content": "Now add a test for it."}));
    let mut body = summary_body(&rig, &work);
    // The client's own settings are not used: the host's are.
    body["max_tokens"] = json!(5);
    body["temperature"] = json!(2.0);
    body["seed"] = json!(424242);
    body["thinking"] = json!("high");
    let turn = send(&mut ws, &key, job, "cs-1", &body, true).await;
    let content = check_summary("cs-1", &turn);
    assert_eq!(
        turn.message.as_ref().unwrap()["reasoning_content"],
        "",
        "thinking is off whatever the client asks"
    );
    let used = turn.end["tokens_used"].as_u64().unwrap();
    assert!(used > 5, "the client's max_tokens was not used: {used}");
    assert_eq!(used, turn.chunk_tokens, "frames written = stream_end");
    assert_eq!(
        counted_since(&rig, job, before, used).await,
        used,
        "billed = sent"
    );
    eprintln!("[cs-1] summary: {content}");
}

#[tokio::test]
#[ignore = "needs the GPU and models/qwen3vl-2b-test"]
async fn c02_a_conversation_ending_in_an_assistant_message() {
    let rig = rig_summary(true).await;
    let job = 9302;
    let (mut ws, key) = session(&rig, job).await;
    let work = coding_work();
    assert_eq!(work.last().unwrap()["role"], "assistant");
    let turn = send(&mut ws, &key, job, "cs-2", &summary_body(&rig, &work), true).await;
    check_summary("cs-2", &turn);
}

#[tokio::test]
#[ignore = "needs the GPU and models/qwen3vl-2b-test"]
async fn c03_a_cancel_mid_summary_bills_what_was_sent() {
    let rig = rig_summary(true).await;
    let job = 9303;
    let (mut ws, key) = session(&rig, job).await;
    let before = rig.server.tracked_tokens_for_test(job).await;
    let body = summary_body(&rig, &coding_work());
    let turn = send_then_cancel(&mut ws, &key, job, "cs-3", &body, true, 8, Duration::ZERO).await;
    assert_eq!(turn.end["reason"], "cancelled", "{}", turn.end);
    assert!(turn.message.is_none(), "no final message after a cancel");
    let reported = turn.end["tokens_used"].as_u64().unwrap();
    assert!(reported >= 8, "{reported}");
    assert_eq!(reported, turn.chunk_tokens);
    assert_eq!(
        counted_since(&rig, job, before, reported).await,
        reported,
        "billed = sent"
    );
}

#[tokio::test]
#[ignore = "needs the GPU and models/qwen3vl-2b-test"]
async fn c04_a_prompt_that_fits_the_window_but_not_the_room_is_refused() {
    let rig = rig_summary(true).await;
    let job = 9304;
    let tool_model = rig
        .engine
        .tool_calling_model(&rig.model)
        .expect("tool calling on");
    let id = "cs-4";
    let outer = json!({"type": "encrypted_message", "id": id, "session_id": format!("s-{job}")});
    let conversation = |words: usize| -> Vec<Value> {
        vec![
            json!({"role": "user", "content": format!("Read this. {}", "word ".repeat(words))}),
            json!({"role": "assistant", "content": "Read."}),
        ]
    };
    let measure = |words: usize| -> usize {
        let payload =
            json!({"messages": conversation(words), "history_compaction": {"summary": true}});
        let made = summary::prepare(
            &outer,
            &payload,
            Some(tool_model.clone()),
            &Limits::default(),
            N_CTX,
        )
        .ok()
        .expect("prepares");
        tool_model
            .prompt_tokens(&made.turn.rendered)
            .expect("counted")
    };
    // The largest filler whose prompt still fits the window, by halving.
    let (mut lo, mut hi) = (0usize, N_CTX);
    while lo + 1 < hi {
        let mid = (lo + hi) / 2;
        if measure(mid) < N_CTX {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    let words = lo;
    let measured = measure(words);
    assert!(
        measured < N_CTX && measured + ROOM > N_CTX,
        "measured {measured}"
    );
    let (mut ws, key) = session(&rig, job).await;
    let before = rig.server.tracked_tokens_for_test(job).await;
    let refused = send(
        &mut ws,
        &key,
        job,
        id,
        &summary_body(&rig, &conversation(words)),
        true,
    )
    .await;
    let error = refused.error.expect("an error frame");
    assert_eq!(error["code"], "TOKEN_LIMIT_EXCEEDED", "{error}");
    assert_eq!(error["prompt_tokens"], measured, "{error}");
    assert_eq!(error["context_window_size"], N_CTX, "{error}");
    assert!(
        !error.to_string().contains("word word"),
        "the refusal quotes no content"
    );
    assert_eq!(refused.end["tokens_used"], 0);
    assert_eq!(refused.chunks, 0, "nothing was generated");
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        rig.server.tracked_tokens_for_test(job).await,
        before,
        "nothing tracked"
    );
    // The other side of the edge: a prompt that leaves exactly the room is served.
    let (mut lo, mut hi) = (0usize, words);
    while lo + 1 < hi {
        let mid = (lo + hi) / 2;
        if measure(mid) + ROOM <= N_CTX {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    let fits = measure(lo);
    assert!(
        fits + ROOM <= N_CTX && fits + ROOM > N_CTX - 8,
        "measured {fits}"
    );
    let served = send(
        &mut ws,
        &key,
        job,
        "cs-4-fits",
        &summary_body(&rig, &conversation(lo)),
        true,
    )
    .await;
    check_summary("cs-4-fits", &served);
}

#[tokio::test]
#[ignore = "needs the GPU and models/qwen3vl-2b-test"]
async fn c05_the_same_conversation_gives_the_same_summary_whatever_the_client_sends() {
    let rig = rig_summary(true).await;
    let job = 9305;
    let (mut ws, key) = session(&rig, job).await;
    let mut first = summary_body(&rig, &coding_work());
    first["seed"] = json!(1);
    first["temperature"] = json!(0.0);
    let mut second = summary_body(&rig, &coding_work());
    second["seed"] = json!(987654);
    second["temperature"] = json!(1.9);
    let a = send(&mut ws, &key, job, "cs-5a", &first, true).await;
    let b = send(&mut ws, &key, job, "cs-5b", &second, true).await;
    check_summary("cs-5a", &a);
    check_summary("cs-5b", &b);
    assert_eq!(
        a.raw, b.raw,
        "the host's seed and temperature, not the client's"
    );
    // The host's question run as an ORDINARY turn with the host's settings gives
    // the summary token for token: the same prompt, size, temperature and seed.
    let control = |seed: u64| {
        json!({"messages": [{"role": "user", "content": hosts_question(&coding_work())}],
            "thinking": "disabled", "max_tokens": summary_max_tokens(N_CTX),
            "temperature": 0.3, "seed": seed, "model": rig.model})
    };
    let same = send(&mut ws, &key, job, "cs-5c", &control(SUMMARY_SEED), true).await;
    check_turn("cs-5c", &same);
    assert_eq!(
        same.raw, a.raw,
        "the summary is the host's question under the host's settings"
    );
    // And the seed matters for this question at this temperature, so the equality
    // above says something about the seed (else the test cannot decide).
    let other = send(&mut ws, &key, job, "cs-5d", &control(987654), true).await;
    check_turn("cs-5d", &other);
    assert_ne!(
        other.raw, a.raw,
        "inconclusive: two seeds give the same text for this question on this model"
    );
}

#[tokio::test]
#[ignore = "needs the GPU and models/qwen3vl-2b-test"]
async fn c06_an_ordinary_turn_is_the_same_before_and_after_a_summary_turn() {
    let rig = rig_summary(true).await;
    let job = 9306;
    let (mut ws, key) = session(&rig, job).await;
    let ordinary = json!({"messages": [{"role": "user", "content": "Write three sentences about rivers."}],
        "tools": weather_tools(), "max_tokens": 300, "temperature": 0.8, "seed": 31, "thinking": "enabled",
        "model": rig.model});
    // And one that may use the kept context (no seed), at temperature 0.
    let reusable = json!({"messages": [{"role": "user", "content": "Name three rivers in Europe."}],
        "max_tokens": 48, "temperature": 0.0, "model": rig.model});
    let a = send(&mut ws, &key, job, "cs-6a", &ordinary, true).await;
    check_turn("cs-6a", &a);
    let r1 = send(&mut ws, &key, job, "cs-6r1", &reusable, true).await;
    check_turn("cs-6r1", &r1);
    let s = send(
        &mut ws,
        &key,
        job,
        "cs-6s",
        &summary_body(&rig, &coding_work()),
        true,
    )
    .await;
    check_summary("cs-6s", &s);
    let b = send(&mut ws, &key, job, "cs-6b", &ordinary, true).await;
    check_turn("cs-6b", &b);
    let r2 = send(&mut ws, &key, job, "cs-6r2", &reusable, true).await;
    check_turn("cs-6r2", &r2);
    assert_eq!(a.raw, b.raw, "the same reply");
    assert_eq!(a.end["tokens_used"], b.end["tokens_used"], "the same count");
    assert_eq!(r1.raw, r2.raw, "the same reply on the reuse path");
    assert_eq!(
        r1.end["usage"]["prompt_tokens"],
        r2.end["usage"]["prompt_tokens"]
    );
    assert_eq!(r1.end["tokens_used"], r2.end["tokens_used"]);
}

#[tokio::test]
#[ignore = "needs the GPU and models/qwen3vl-2b-test"]
async fn c07_with_summarising_off_the_object_is_refused_by_rule_7() {
    let rig = rig_summary(false).await;
    let v = version(&rig).await;
    assert_eq!(v["capabilities"]["conversationSummary"], false);
    assert!(!v["features"]
        .as_array()
        .unwrap()
        .contains(&json!("conversation-summary-v1")));
    assert_eq!(v["capabilities"]["toolCalling"], true);
    let job = 9307;
    let (mut ws, key) = session(&rig, job).await;
    let before = rig.server.tracked_tokens_for_test(job).await;
    let refused = send(
        &mut ws,
        &key,
        job,
        "cs-7",
        &summary_body(&rig, &coding_work()),
        true,
    )
    .await;
    let error = refused.error.expect("an error frame");
    assert_eq!(error["code"], "TOOL_CALLING_INVALID_REQUEST", "{error}");
    assert!(
        error["message"]
            .as_str()
            .unwrap()
            .contains("History compaction"),
        "{error}"
    );
    assert_eq!(refused.end["tokens_used"], 0);
    assert_eq!(refused.chunks, 0);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        rig.server.tracked_tokens_for_test(job).await,
        before,
        "nothing tracked"
    );
}

#[tokio::test]
#[ignore = "needs the GPU and models/qwen3vl-2b-test"]
async fn c08_without_tool_calling_no_summary_is_offered_or_run() {
    // Summarising on, tool calling off: the capability needs both.
    let rig = rig_full(false, false, true, true).await;
    let v = version(&rig).await;
    assert_eq!(v["capabilities"]["sessionHistoryCompaction"], true);
    assert_eq!(v["capabilities"]["toolCalling"], false);
    assert_eq!(v["capabilities"]["conversationSummary"], false);
    assert!(!v["features"]
        .as_array()
        .unwrap()
        .contains(&json!("conversation-summary-v1")));
    let job = 9308;
    let (mut ws, key) = session(&rig, job).await;
    let before = rig.server.tracked_tokens_for_test(job).await;
    let refused = send(
        &mut ws,
        &key,
        job,
        "cs-8",
        &summary_body(&rig, &coding_work()),
        true,
    )
    .await;
    let error = refused.error.expect("an error frame");
    assert_eq!(error["code"], "TOOL_CALLING_UNAVAILABLE", "{error}");
    assert_eq!(refused.end["tokens_used"], 0);
    assert_eq!(refused.chunks, 0);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        rig.server.tracked_tokens_for_test(job).await,
        before,
        "nothing tracked"
    );
}
