// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! Plan CC1 (D1 to D5), end to end through the real `ApiServer` and a real
//! engine over the encrypted WebSocket: a cancelled turn is counted by the
//! frames that were sent, on the `prompt` path and on the `messages` path.
//!
//! Needs the GPU and models/qwen3vl-2b-test, so every test is #[ignore]; run
//! them one at a time:
//!
//!   timeout 1200 cargo test -j 4 --test cc1_cancel_gpu -- --ignored --test-threads=1 c01

#[path = "tc1_gpu_common/mod.rs"]
mod tc1_gpu_common;

use serde_json::json;
use std::time::Duration;
use tc1_gpu_common::*;

/// The tokens counted for `job` since `before`, read when they reach `want` or
/// after a second (a count that never comes, or overshoots, is then reported).
async fn counted_since(rig: &Rig, job: u64, before: u64, want: u64) -> u64 {
    let mut counted = 0;
    for _ in 0..50 {
        counted = rig.server.tracked_tokens_for_test(job).await - before;
        if counted >= want {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    // An overshoot would show a moment later, not at once.
    tokio::time::sleep(Duration::from_millis(100)).await;
    counted.max(rig.server.tracked_tokens_for_test(job).await - before)
}

const LONG: &str = "Write a detailed essay of about 600 words on the history of the bicycle.";

#[tokio::test]
#[ignore = "needs the GPU and models/qwen3vl-2b-test"]
async fn c01_a_cancelled_turn_is_counted_by_the_frames_that_were_sent() {
    let rig = rig(true).await;
    let job = 9201;
    let (mut ws, key) = session(&rig, job).await;

    // The `prompt` path.
    let before = rig.server.tracked_tokens_for_test(job).await;
    let body = json!({"prompt": LONG, "max_tokens": 600, "temperature": 0.0, "model": rig.model});
    let turn = send_then_cancel(&mut ws, &key, job, "cc-p", &body, false, 25, Duration::ZERO).await;
    assert_eq!(turn.end["reason"], "cancelled", "{}", turn.end);
    assert_eq!(turn.end["finish_reason"], "cancelled");
    assert!(
        turn.finish_word.is_none() && turn.message.is_none(),
        "no encrypted_response after a cancel"
    );
    let reported = turn.end["tokens_used"].as_u64().unwrap();
    assert!(
        reported >= 25 && reported < 600,
        "it stopped early: {reported}"
    );
    assert_eq!(
        reported, turn.chunk_tokens,
        "the host reports the frames it sent"
    );
    // The cancelled stream_end goes out before the producer has counted the last
    // confirmed frame, so give the count a moment (the consumer's own wait for it
    // is tested in `producer_tests`).
    let counted = counted_since(&rig, job, before, reported).await;
    assert_eq!(counted, reported, "prompt path: billed = sent");

    // The `messages` path, same session.
    let before = rig.server.tracked_tokens_for_test(job).await;
    let body = json!({"messages": [{"role": "user", "content": LONG}], "tools": weather_tools(),
        "max_tokens": 600, "temperature": 0.0, "model": rig.model});
    let turn = send_then_cancel(&mut ws, &key, job, "cc-m", &body, true, 25, Duration::ZERO).await;
    assert_eq!(turn.end["reason"], "cancelled", "{}", turn.end);
    assert!(
        turn.finish_word.is_none() && turn.message.is_none(),
        "no final message after a cancel"
    );
    let reported = turn.end["tokens_used"].as_u64().unwrap();
    assert!(
        reported >= 25 && reported < 600,
        "it stopped early: {reported}"
    );
    assert_eq!(reported, turn.chunk_tokens);
    let counted = counted_since(&rig, job, before, reported).await;
    assert_eq!(counted, reported, "messages path: billed = sent");
    // The changes never ran ahead of the text that was sent.
    let (_, content) = joined(&turn.changes);
    assert!(
        turn.raw.starts_with(&content) || content.is_empty(),
        "changes {content:?} against sent text {:?}",
        turn.raw
    );

    // The session is whole: the next turn runs and is counted in full.
    let before = rig.server.tracked_tokens_for_test(job).await;
    let body = json!({"messages": [{"role": "user", "content": "Say hello."}], "max_tokens": 16,
        "temperature": 0.0, "model": rig.model});
    let turn = send(&mut ws, &key, job, "cc-after", &body, true).await;
    let message = check_turn("cc-after", &turn);
    assert_eq!(message["parse"], "ok");
    let counted = rig.server.tracked_tokens_for_test(job).await - before;
    assert_eq!(
        counted,
        turn.end["tokens_used"].as_u64().unwrap(),
        "an uncancelled turn: billed = sent, as before"
    );
    assert_eq!(counted, turn.chunk_tokens);
}

#[tokio::test]
#[ignore = "needs the GPU and models/qwen3vl-2b-test"]
async fn c02_with_a_slow_client_the_changes_never_run_ahead_and_the_count_holds() {
    // A client that reads slowly: the engine runs ahead of the socket. Every
    // batch of parsed changes must describe text that was already sent, and a
    // cancel then leaves billed = sent.
    let rig = rig(true).await;
    let job = 9202;
    let (mut ws, key) = session(&rig, job).await;
    let before = rig.server.tracked_tokens_for_test(job).await;
    let body = json!({"messages": [{"role": "user", "content": LONG}], "tools": weather_tools(),
        "max_tokens": 400, "temperature": 0.0, "model": rig.model});
    let turn = send_then_cancel(
        &mut ws,
        &key,
        job,
        "cc-slow",
        &body,
        true,
        40,
        Duration::from_millis(40),
    )
    .await;
    assert_eq!(turn.end["reason"], "cancelled");
    let reported = turn.end["tokens_used"].as_u64().unwrap();
    assert_eq!(reported, turn.chunk_tokens);
    assert_eq!(
        counted_since(&rig, job, before, reported).await,
        reported,
        "billed = sent"
    );
    let (_, content) = joined(&turn.changes);
    assert!(!content.is_empty(), "changes arrived");
    assert!(
        turn.raw.starts_with(&content),
        "changes {content:?} run ahead of the sent text {:?}",
        turn.raw
    );
}

#[tokio::test]
#[ignore = "needs the GPU and models/qwen3vl-2b-test"]
async fn c03_a_marked_one_message_request_is_answered_on_its_own() {
    // What was seen on the UK host on 5 December (job 1814): independent
    // one-message requests through one session were answered as one growing
    // conversation, so the same seed gave two different replies. With the mark
    // each is answered on its own; without it, nothing changes.
    let rig = rig_opts(true, false, true).await;
    let job = 9203;
    let (mut ws, key) = session(&rig, job).await;
    let turn_of =
        |question: &str| format!("<|im_start|>user\n{question}<|im_end|>\n<|im_start|>assistant\n");
    let colour = turn_of("Invent a name for a new colour and describe it in one sentence.");
    let request = |prompt: &str, marked: Option<serde_json::Value>| {
        let mut body = json!({"prompt": prompt, "max_tokens": 40, "temperature": 1.0, "seed": 1234, "model": rig.model});
        if let Some(mark) = marked {
            body["client_held_conversation"] = mark;
        }
        body
    };
    let prompt_tokens = |turn: &Turn| turn.end["usage"]["prompt_tokens"].as_u64().expect("usage");

    // Unmarked, two different questions: the second has the first one's turn in
    // front of it (the host-held chat, as before).
    let river = turn_of("Name a river in France, in one word.");
    let u1 = send(&mut ws, &key, job, "mk-u1", &request(&river, None), false).await;
    let u2 = send(&mut ws, &key, job, "mk-u2", &request(&colour, None), false).await;

    // Marked: each on its own. The same prompt, the same seed, the same reply,
    // and the stored chat neither used nor added to.
    let m1 = send(
        &mut ws,
        &key,
        job,
        "mk-m1",
        &request(&colour, Some(json!(true))),
        false,
    )
    .await;
    let m2 = send(
        &mut ws,
        &key,
        job,
        "mk-m2",
        &request(&colour, Some(json!(true))),
        false,
    )
    .await;
    assert_eq!(
        prompt_tokens(&m1),
        prompt_tokens(&m2),
        "marked: the same prompt both times"
    );
    assert!(
        prompt_tokens(&u2) > prompt_tokens(&m1),
        "unmarked, the same question had the earlier turn in front: {} against {}",
        prompt_tokens(&u2),
        prompt_tokens(&m1)
    );
    assert_eq!(m1.raw, m2.raw, "marked: the same seed repeats its reply");
    assert!(!m1.raw.is_empty() && !u1.raw.is_empty());
    // `false` is the same as absent: the next unmarked turn continues the stored
    // chat, which holds the two unmarked turns and nothing of the marked ones.
    let spain = turn_of("Name a river in Spain, in one word.");
    let u3 = send(
        &mut ws,
        &key,
        job,
        "mk-u3",
        &request(&spain, Some(json!(false))),
        false,
    )
    .await;
    assert!(
        prompt_tokens(&u3) > prompt_tokens(&u2),
        "the stored chat goes on from the unmarked turns"
    );
    // Had even ONE marked turn been stored, the third unmarked turn would have at
    // least that turn more in front of it.
    let marked_turn = prompt_tokens(&m1) + m1.chunk_tokens;
    assert!(
        prompt_tokens(&u3) < prompt_tokens(&u2) + u2.chunk_tokens + marked_turn,
        "the marked turns were not stored: {} tokens in front of the third unmarked turn",
        prompt_tokens(&u3)
    );

    // A value that is not a boolean: refused, nothing generated or billed.
    let before = rig.server.tracked_tokens_for_test(job).await;
    let refused = send(
        &mut ws,
        &key,
        job,
        "mk-bad",
        &request(&colour, Some(json!("yes"))),
        false,
    )
    .await;
    let error = refused.error.expect("an error frame");
    assert_eq!(error["code"], "INVALID_REQUEST", "{error}");
    assert_eq!(refused.end["tokens_used"], 0);
    assert_eq!(refused.chunks, 0);
    assert_eq!(
        rig.server.tracked_tokens_for_test(job).await,
        before,
        "nothing billed"
    );
    // On a `messages` request a boolean changes nothing.
    let body = json!({"messages": [{"role": "user", "content": "Say hello."}], "max_tokens": 16,
        "temperature": 0.0, "client_held_conversation": true, "model": rig.model});
    let turn = send(&mut ws, &key, job, "mk-msg", &body, true).await;
    assert_eq!(check_turn("mk-msg", &turn)["parse"], "ok");

    // The version says so.
    let v = version(&rig).await;
    let features = v["features"].as_array().unwrap();
    assert!(features.contains(&json!("client-held-conversation-mark")));
    assert!(features.contains(&json!("cancelled-turn-bills-sent")));
}
