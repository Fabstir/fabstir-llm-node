// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! UKH1 D24 (8.67.6): the usage report says how much of the stored
//! conversation the model saw, and the session init acknowledgement says how
//! many messages the host holds. Needs no model.

use fabstir_llm_node::api::server::stream_usage_json;
use fabstir_llm_node::inference::ContextUsage;

fn usage() -> ContextUsage {
    ContextUsage {
        prompt_tokens: 100,
        completion_tokens: 7,
        total_tokens: 107,
        context_window_size: 2048,
    }
}

#[test]
fn the_usage_report_carries_both_counts_when_the_turn_has_them() {
    let v = stream_usage_json(&usage(), Some((12, 8)));
    assert_eq!(v["history_messages_held"], 12);
    assert_eq!(v["history_messages_used"], 8);
    // the four fields a client already reads are unchanged
    assert_eq!(v["prompt_tokens"], 100);
    assert_eq!(v["completion_tokens"], 7);
    assert_eq!(v["total_tokens"], 107);
    assert_eq!(v["context_window_size"], 2048);
    assert_eq!(v.as_object().unwrap().len(), 6);
}

#[test]
fn a_host_that_holds_nothing_says_zero_not_nothing() {
    let v = stream_usage_json(&usage(), Some((0, 0)));
    assert_eq!(v["history_messages_held"], 0);
    assert_eq!(v["history_messages_used"], 0);
}

#[test]
fn a_turn_with_no_counts_adds_no_field() {
    let v = stream_usage_json(&usage(), None);
    let o = v.as_object().unwrap();
    assert_eq!(o.len(), 4, "exactly the report before 8.67.6: {o:?}");
    assert!(!o.contains_key("history_messages_held"));
    assert!(!o.contains_key("history_messages_used"));
}

/// The encrypted chat path must use the helper with this turn's counts, hand
/// the window flag to the handler, and the acknowledgement must carry the
/// host's count. Read from the source: the WebSocket handler has no seam.
#[test]
fn the_encrypted_chat_path_reports_the_counts() {
    let src = include_str!("../../src/api/server.rs");
    let prod: String = src[..src.find("#[cfg(test)]\nmod tests").unwrap_or(src.len())]
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    assert_eq!(
        prod.matches("stream_end_msg[\"usage\"]=stream_usage_json(cu,history_view);")
            .count(),
        1,
        "the encrypted stream_end uses this turn's counts"
    );
    assert_eq!(
        prod.matches("lethistory_view=turn_inputs.held.zip(turn_inputs.used());")
            .count(),
        1
    );
    assert_eq!(
        prod.matches("reuse_owner,history_windowed,session_adapter.clone(),proof_key,")
            .count(),
        1,
        "the chosen window reaches the handler"
    );
    assert_eq!(
        prod.matches("\"history_messages_held\":history_messages_held,")
            .count(),
        1,
        "the session init acknowledgement carries the count"
    );
    assert_eq!(
        // SI1 (SI-D3): the count is of the caller's OWN state, by its key
        prod.matches("lethistory_messages_held=server.session_history_len(init_key.as_str()).await;")
            .count(),
        1
    );
}
