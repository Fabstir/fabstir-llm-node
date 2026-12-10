// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! What a client is told (plan DX1 D8): the frame builders of
//! `src/api/deposit_guard.rs`. Each test names the mutation that turns it red.

use fabstir_llm_node::api::deposit_guard::{
    apply_deposit_mark, gate_refusal_frame, refusal_frame, refusal_stream_end, rest_body,
    rest_refusal, routed_prompt_stream_end, with_request_id, DepositCode,
};
use fabstir_llm_node::api::websocket::handlers::image_generation::requested_image_tokens;
use fabstir_llm_node::contracts::checkpoint_manager::DepositRefusal;
use serde_json::{json, Value};

const USED_UP: &str = "This session's deposit is used up. Open a new session to continue.";
const UNREAD: &str = "The session's deposit could not be read from the chain.";
const TOO_SMALL: &str = "This session's deposit does not cover its minimum first charge of 1000 tokens. Open a session with a larger deposit.";

fn codes() -> [(DepositRefusal, &'static str, &'static str, u16); 3] {
    [
        (DepositRefusal::Exhausted, "DEPOSIT_EXHAUSTED", USED_UP, 402),
        (DepositRefusal::CheckFailed, "DEPOSIT_CHECK_FAILED", UNREAD, 503),
        (
            DepositRefusal::BelowMinimum { minimum: 1000 },
            "DEPOSIT_BELOW_MINIMUM",
            TOO_SMALL,
            402,
        ),
    ]
}

#[test]
fn the_refusal_pair_per_code() {
    // mutations: two codes swapped; the minimum left out of the message; the
    // `id` or the `job_id` not echoed.
    let id = json!("req-7");
    for (refusal, code, message, _) in codes() {
        let code_of = DepositCode::of(refusal).expect("a deposit code");
        let frame = refusal_frame(code_of, Some("1843"), Some(&id), 1843);
        assert_eq!(
            frame,
            json!({
                "type": "error",
                "code": code,
                "session_id": "1843",
                "job_id": "1843",
                "message": message,
                "id": "req-7",
            })
        );
        assert_eq!(gate_refusal_frame(refusal, Some("1843"), Some(&id), 1843), frame);
        // `requestId` is echoed when the request had one, as the settled
        // refusal does; without one the frame is left as it is.
        let rid = json!("vec-3");
        let mut echoed = frame.clone();
        echoed["requestId"] = rid.clone();
        assert_eq!(with_request_id(frame.clone(), Some(&rid)), echoed);
        assert_eq!(with_request_id(frame.clone(), None), frame);
        // The prompt's own second frame: the same as every refusal's.
        assert_eq!(
            refusal_stream_end(None, Some(&id)),
            Some(json!({"type": "stream_end", "reason": "error", "tokens_used": 0, "id": "req-7"}))
        );
    }
    // Without an id or a session id.
    let bare = refusal_frame(DepositCode::Exhausted, None, None, 7);
    assert_eq!(bare["session_id"], "unknown");
    assert!(bare.get("id").is_none());
    assert_eq!(
        refusal_stream_end(None, None),
        Some(json!({"type": "stream_end", "reason": "error", "tokens_used": 0}))
    );
    let minimum = DepositCode::BelowMinimum { minimum: 250 }.message();
    assert!(minimum.contains("first charge of 250 tokens"));
}

#[test]
fn an_action_frame_gets_the_error_alone() {
    // mutation: the `stream_end` built whatever the frame's action.
    let id = json!(3);
    // Also an action the loop does not route (it runs as a chat turn, but
    // its caller owns no stream).
    for action in ["image_generation", "no_such_action"] {
        assert_eq!(refusal_stream_end(Some(action), Some(&id)), None);
    }
}

#[test]
fn a_session_ended_on_chain_keeps_the_settled_refusal() {
    // mutation: `Settled` mapped to a deposit code.
    assert_eq!(DepositCode::of(DepositRefusal::Settled), None);
    let id = json!("a");
    let frame = gate_refusal_frame(DepositRefusal::Settled, Some("9"), Some(&id), 9);
    assert_eq!(
        frame,
        fabstir_llm_node::api::session_settled::refused_frame(Some("9"), Some(&id), 9)
    );
    assert_eq!(frame["code"], "SESSION_SETTLED");
    assert_eq!(
        rest_refusal(DepositRefusal::Settled, 9),
        (409, fabstir_llm_node::api::session_settled::refused_body(9))
    );
}

#[test]
fn the_rest_bodies_and_statuses() {
    // mutations: 402 for the failed read; the body without `code`.
    for (refusal, code, message, status) in codes() {
        let (got_status, body) = rest_refusal(refusal, 1843);
        assert_eq!(got_status, status, "{code}");
        assert_eq!(
            body,
            json!({"error": code, "code": code, "job_id": "1843", "message": message})
        );
        assert_eq!(body, rest_body(DepositCode::of(refusal).unwrap(), 1843));
        // The settled refusal's body shape: the same keys.
        let keys = |v: &Value| v.as_object().unwrap().keys().cloned().collect::<Vec<_>>();
        assert_eq!(
            keys(&body),
            keys(&fabstir_llm_node::api::session_settled::refused_body(1843))
        );
    }
}

fn stream_end(engine_says: Option<&str>) -> Value {
    let mut built = json!({"type": "stream_end", "reason": "complete", "tokens_used": 412});
    if let Some(word) = engine_says {
        built["finish_reason"] = json!(word);
    }
    built
}

#[test]
fn the_mark_on_a_stream_end_already_built() {
    // mutations: the field always set; the engine's word copied over the
    // mark; the field set only when the engine's result is there.
    // A marked last frame: always "length" and the field, with the engine's
    // result absent, "cancelled" (what a stopped engine says) and "stop".
    for engine_says in [None, Some("cancelled"), Some("stop"), Some("length")] {
        let mut built = stream_end(engine_says);
        apply_deposit_mark(&mut built, true);
        assert_eq!(built["finish_reason"], "length", "engine said {engine_says:?}");
        assert_eq!(built["deposit_exhausted"], true, "engine said {engine_says:?}");
        assert_eq!(built["reason"], "complete");
        assert_eq!(built["tokens_used"], 412);
    }
    // An unmarked one: nothing added, the engine's word as today.
    for engine_says in [None, Some("cancelled"), Some("stop"), Some("length")] {
        let mut built = stream_end(engine_says);
        apply_deposit_mark(&mut built, false);
        assert_eq!(built, stream_end(engine_says));
        assert!(built.get("deposit_exhausted").is_none());
    }
}

#[test]
fn a_prompt_routed_to_image_generation_gets_its_stream_end_only_for_a_refusal() {
    // mutation: the `stream_end` added for every response of the handler.
    let id = json!("p1");
    let ended = json!({"type": "stream_end", "reason": "error", "tokens_used": 0, "id": "p1"});
    for refusal in [
        DepositRefusal::Exhausted,
        DepositRefusal::CheckFailed,
        DepositRefusal::BelowMinimum { minimum: 1000 },
        DepositRefusal::Settled,
    ] {
        let frame = gate_refusal_frame(refusal, Some("5"), Some(&id), 5);
        assert_eq!(routed_prompt_stream_end(&frame, Some(&id)), Some(ended.clone()));
    }
    // A picture, the handler's sealed errors, its own plaintext error.
    for other in [
        json!({"type": "encrypted_response", "payload": {}, "id": "p1"}),
        json!({"type": "error", "code": "ENCRYPTION_FAILED", "message": "x"}),
        json!({"type": "error"}),
    ] {
        assert_eq!(routed_prompt_stream_end(&other, Some(&id)), None);
    }
}

#[test]
fn a_picture_is_priced_from_the_request_as_it_is_billed_afterwards() {
    // mutation: the steps left out of the price asked for.
    use fabstir_llm_node::diffusion::billing::calculate_generation_units;
    for (size, w, h, steps) in [("1024x1024", 1024, 1024, 4), ("512x768", 512, 768, 30)] {
        let billed = (calculate_generation_units(w, h, steps, 1.0) * 1000.0).ceil() as u64;
        assert_eq!(requested_image_tokens(size, steps), billed);
    }
    assert_eq!(requested_image_tokens("1024x1024", 4), 200);
    // A size that does not read is priced as the default size.
    assert_eq!(requested_image_tokens("large", 4), 200);
}
