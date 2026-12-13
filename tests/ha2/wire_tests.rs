// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! What a client is told (plan HA2 D6). Each test names the mutation that
//! turns it red.

use fabstir_llm_node::api::deposit_guard::{
    gate_refusal_frame, refusal_stream_end, rest_refusal, routed_prompt_stream_end, DepositCode,
    GATE_REFUSAL_CODES,
};
use fabstir_llm_node::contracts::checkpoint_manager::DepositRefusal;
use serde_json::json;

const PRIVATE: &str = "This host is private and does not admit this session's account.";
const WRONG: &str = "This session was opened for another host.";
const RULE: &str = "This host's access rule could not be read from the chain.";

fn ha2_codes() -> [(DepositRefusal, &'static str, &'static str, u16); 3] {
    [
        (DepositRefusal::Private, "HOST_PRIVATE", PRIVATE, 403),
        (DepositRefusal::WrongHost, "SESSION_WRONG_HOST", WRONG, 403),
        (DepositRefusal::RuleUnknown, "DEPOSIT_CHECK_FAILED", RULE, 503),
    ]
}

/// The frame, its text and the REST status of each HA2 refusal, and never
/// the settled refusal. Mutations: `Private` mapped to `None` (it would go
/// out as SESSION_SETTLED); a code or status changed.
#[test]
fn ha2_refusals_on_the_wire() {
    for (refusal, code, message, status) in ha2_codes() {
        let frame = gate_refusal_frame(refusal, Some("s-1"), Some(&json!("m-1")), 42);
        assert_eq!(frame["type"], "error");
        assert_eq!(frame["code"], code);
        assert_eq!(frame["message"], message);
        assert_eq!(frame["id"], "m-1");
        assert_eq!(frame["job_id"], "42");
        assert_ne!(frame["code"], "SESSION_SETTLED");
        let (http, body) = rest_refusal(refusal, 42);
        assert_eq!(http, status, "{code}");
        assert_eq!(body["code"], code);
        assert_eq!(body["message"], message);
        assert!(DepositCode::of(refusal).is_some());
    }
}

/// A prompt routed to image generation and refused by either HA2 code still
/// gets its `stream_end`. Mutation: a code left off `GATE_REFUSAL_CODES`.
#[test]
fn ha2_routed_prompt_gets_stream_end_for_both_codes() {
    for (refusal, ..) in ha2_codes() {
        let frame = gate_refusal_frame(refusal, Some("s-1"), Some(&json!("m-1")), 42);
        let ended = routed_prompt_stream_end(&frame, Some(&json!("m-1")))
            .expect("a refused routed prompt gets its stream_end");
        assert_eq!(ended["type"], "stream_end");
        assert_eq!(ended["id"], "m-1");
    }
    // A prompt-shaped frame gets the pair; an action frame the error alone.
    assert!(refusal_stream_end(None, None).is_some());
    assert!(refusal_stream_end(Some("vectors"), None).is_none());
}

/// Every refusal the gate has. The `match` has no wildcard, so a new
/// variant does not compile until it is added here (review L6).
fn every_refusal() -> Vec<DepositRefusal> {
    let all = vec![
        DepositRefusal::Exhausted,
        DepositRefusal::CheckFailed,
        DepositRefusal::BelowMinimum { minimum: 1000 },
        DepositRefusal::Private,
        DepositRefusal::WrongHost,
        DepositRefusal::RuleUnknown,
        DepositRefusal::Settled,
    ];
    for refusal in &all {
        match refusal {
            DepositRefusal::Exhausted
            | DepositRefusal::CheckFailed
            | DepositRefusal::BelowMinimum { .. }
            | DepositRefusal::Private
            | DepositRefusal::WrongHost
            | DepositRefusal::RuleUnknown
            | DepositRefusal::Settled => {}
        }
    }
    all
}

/// Every code a gate refusal can carry is on the one list. Mutation: a new
/// code added to `DepositCode::code` and not to the list.
#[test]
fn ha2_every_gate_code_is_on_the_list() {
    for refusal in every_refusal() {
        let Some(code) = DepositCode::of(refusal) else {
            assert_eq!(refusal, DepositRefusal::Settled, "only Settled has no code of its own");
            continue;
        };
        let code = code.code();
        assert!(GATE_REFUSAL_CODES.contains(&code), "{code}");
    }
    assert!(GATE_REFUSAL_CODES.contains(&"SESSION_SETTLED"));
}

/// `/v1/version` lists the feature (still, at 8.77.0). Mutation: the marker removed.
#[test]
fn ha2_the_version_lists_the_feature() {
    assert!(fabstir_llm_node::version::FEATURES.contains(&"host-access-rule"));
    assert_eq!(fabstir_llm_node::version::VERSION_NUMBER, "8.79.0");
    assert_eq!(
        fabstir_llm_node::version::VERSION,
        "v8.79.0-conversation-summary-2026-12-13"
    );
}
