// Copyright (c) 2025 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! A prompt that names no `max_tokens` gets 32,768 (8.67.9), still clamped to the context
//! room. Before 8.67.7 the node filled in 4,000, which cut a long reasoning pass or a large
//! tool call mid-way; 8.67.7 and 8.67.8 left it unbounded up to the context window.
use fabstir_llm_node::api::handlers::{
    resolve_max_tokens, InferenceRequest, DEFAULT_MAX_TOKENS, UNREADABLE_MAX_TOKENS,
};
use serde_json::json;

#[test]
fn absent_max_tokens_means_the_32768_default_not_4000() {
    let got = resolve_max_tokens(&json!({"prompt": "hi"}), &json!({"type": "prompt"}));
    assert_eq!(got, 32_768);
    assert_eq!(got, u64::from(DEFAULT_MAX_TOKENS));
}

#[test]
fn null_counts_as_absent() {
    assert_eq!(
        resolve_max_tokens(&json!({"max_tokens": null}), &json!({"max_tokens": 900})),
        900
    );
    assert_eq!(
        resolve_max_tokens(&json!({"max_tokens": null}), &json!({})),
        32_768
    );
}

#[test]
fn a_whole_number_written_as_a_float_is_that_number() {
    assert_eq!(
        resolve_max_tokens(&json!({"max_tokens": 4096.0}), &json!({})),
        4096
    );
}

#[test]
fn an_unreadable_value_gets_the_old_4000_never_more_room() {
    for bad in [
        json!("lots"),
        json!(-5),
        json!(12.5),
        json!(true),
        json!([1]),
    ] {
        let got = resolve_max_tokens(
            &json!({"max_tokens": bad.clone()}),
            &json!({"max_tokens": 99}),
        );
        assert_eq!(got, u64::from(UNREADABLE_MAX_TOKENS), "{bad}");
    }
}

#[test]
fn the_encrypted_payloads_value_wins_over_the_outer_message() {
    let got = resolve_max_tokens(&json!({"max_tokens": 16000}), &json!({"max_tokens": 50}));
    assert_eq!(got, 16000);
}

#[test]
fn the_outer_messages_value_is_used_when_the_payload_has_none() {
    let got = resolve_max_tokens(&json!({}), &json!({"max_tokens": 750}));
    assert_eq!(got, 750);
}

#[test]
fn a_value_too_large_for_the_request_type_is_capped_not_refused() {
    let got = resolve_max_tokens(&json!({"max_tokens": 9_000_000_000u64}), &json!({}));
    assert_eq!(got, u64::from(u32::MAX));
}

#[test]
fn an_explicit_zero_is_passed_through_so_validation_still_refuses_it() {
    assert_eq!(resolve_max_tokens(&json!({"max_tokens": 0}), &json!({})), 0);
}

#[test]
fn a_request_built_with_the_default_value_deserialises_and_validates() {
    let max_tokens = resolve_max_tokens(&json!({}), &json!({}));
    let request: InferenceRequest = serde_json::from_value(json!({
        "model": "m",
        "prompt": "hello",
        "max_tokens": max_tokens,
    }))
    .expect("the default must fit the request type");
    assert_eq!(request.max_tokens, DEFAULT_MAX_TOKENS);
    assert!(request.validate().is_ok());
}

// 8.67.8: the request type itself no longer requires the field (REST /v1/inference and
// the nested unencrypted WebSocket request), and an unreadable request gets an answer.
use fabstir_llm_node::api::handlers::unreadable_request_frames;

#[test]
fn a_request_with_no_max_tokens_field_deserialises_as_the_default() {
    let request: InferenceRequest =
        serde_json::from_value(json!({"model": "m", "prompt": "hello"}))
            .expect("max_tokens must be optional on the request type");
    assert_eq!(request.max_tokens, DEFAULT_MAX_TOKENS);
    assert!(request.validate().is_ok());
}

#[test]
fn a_request_with_a_wrongly_typed_max_tokens_is_still_refused() {
    let got = serde_json::from_value::<InferenceRequest>(
        json!({"model": "m", "prompt": "hello", "max_tokens": "lots"}),
    );
    assert!(got.is_err());
}

#[test]
fn an_unreadable_request_gets_an_error_and_a_stream_end_with_the_clients_id() {
    let id = json!("msg-7");
    let (error, ended) = unreadable_request_frames(Some("s1"), Some(&id), "missing field `prompt`");
    assert_eq!(error["type"], "error");
    assert_eq!(error["code"], "INVALID_REQUEST");
    assert_eq!(error["session_id"], "s1");
    assert_eq!(error["id"], "msg-7");
    assert!(error["message"]
        .as_str()
        .unwrap()
        .contains("missing field `prompt`"));
    assert_eq!(ended["type"], "stream_end");
    assert_eq!(ended["reason"], "error");
    assert_eq!(ended["tokens_used"], 0);
    assert_eq!(ended["id"], "msg-7");
    assert_eq!(ended["session_id"], "s1");
}

#[test]
fn an_unreadable_request_without_an_id_gets_frames_without_one() {
    let (error, ended) = unreadable_request_frames(None, None, "bad");
    assert!(error.get("id").is_none());
    assert!(ended.get("id").is_none());
    assert!(error["session_id"].is_null());
}

// 8.67.11: a client's seed reaches the sampler; without one the node draws a random seed.
use fabstir_llm_node::api::handlers::resolve_seed;

#[test]
fn the_payloads_seed_wins_then_the_outer_messages() {
    assert_eq!(
        resolve_seed(&json!({"seed": 7}), &json!({"seed": 9})),
        Some(7)
    );
    assert_eq!(resolve_seed(&json!({}), &json!({"seed": 9})), Some(9));
    assert_eq!(resolve_seed(&json!({}), &json!({})), None);
}

#[test]
fn a_seed_that_is_not_an_unsigned_integer_is_ignored() {
    for bad in [json!(-1), json!(1.5), json!("42"), json!(null)] {
        assert_eq!(
            resolve_seed(&json!({"seed": bad.clone()}), &json!({})),
            None,
            "{bad}"
        );
    }
}

#[test]
fn the_request_type_carries_an_optional_seed() {
    let with: InferenceRequest =
        serde_json::from_value(json!({"model": "m", "prompt": "p", "seed": 42})).unwrap();
    assert_eq!(with.seed, Some(42));
    let without: InferenceRequest =
        serde_json::from_value(json!({"model": "m", "prompt": "p"})).unwrap();
    assert_eq!(without.seed, None);
}

#[test]
fn a_seeded_request_does_not_use_context_reuse() {
    use fabstir_llm_node::api::handlers::reuse_unless_seeded;
    assert_eq!(reuse_unless_seeded(Some("owner"), Some(1234)), None);
    assert_eq!(reuse_unless_seeded(Some("owner"), None), Some("owner"));
    assert_eq!(reuse_unless_seeded::<&str>(None, Some(1)), None);
}
