// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! TL1.2 (plan D6, 3.5): a `DEFAULT_THINKING_MODE` that is not one of the five
//! values is reported once at start. Pure: the value is passed in.

use fabstir_llm_node::api::thinking_levels::default_thinking_warning;

#[test]
fn an_odd_default_is_named() {
    // mutation: warn for `enabled`.
    let warning = default_thinking_warning(Some("xhigh")).expect("a warning");
    assert!(warning.contains("\"xhigh\""), "{warning}");
    assert!(warning.contains("DEFAULT_THINKING_MODE"), "{warning}");
    assert!(warning.contains("messages turns"), "{warning}");
    assert!(default_thinking_warning(Some("HIGH")).is_some());
    assert!(default_thinking_warning(Some("none")).is_some());
    for ok in ["disabled", "low", "medium", "high", "enabled"] {
        assert_eq!(default_thinking_warning(Some(ok)), None, "{ok}");
    }
    assert_eq!(default_thinking_warning(Some("")), None);
    assert_eq!(default_thinking_warning(None), None);
}
