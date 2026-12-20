// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! TL1.3 (plan 3.2): the `messages` answer from a model's groups and the host
//! default, which counts only when a `messages` turn would take it.

use fabstir_llm_node::api::thinking_levels::messages_levels;

/// Qwen4 and the UK model: no value, `medium` and `enabled` share a class.
const LIVE: [u8; 6] = [0, 1, 2, 0, 3, 0];

#[test]
fn the_host_default_names_the_default() {
    // mutation: map `xhigh` to `high`.
    assert_eq!(
        messages_levels(LIVE, Some("low")).default.as_deref(),
        Some("low")
    );
    assert_eq!(
        messages_levels(LIVE, Some("high")).default.as_deref(),
        Some("high")
    );
    assert_eq!(
        messages_levels(LIVE, Some("disabled")).default.as_deref(),
        Some("disabled")
    );
    // Ignored by a `messages` turn, so ignored here: the template's own default.
    assert_eq!(
        messages_levels(LIVE, Some("xhigh")).default.as_deref(),
        Some("medium")
    );
    assert_eq!(
        messages_levels(LIVE, Some("")).default.as_deref(),
        Some("medium")
    );
    assert_eq!(
        messages_levels(LIVE, None).default.as_deref(),
        Some("medium")
    );
    let got = messages_levels(LIVE, None);
    assert_eq!(got.levels, ["disabled", "low", "medium", "high"]);
    assert_eq!(
        got.same_as,
        vec![("enabled".to_string(), "medium".to_string())]
    );
}

#[test]
fn a_template_that_renders_alike_has_one_on_state() {
    // Only the template arguments part `disabled` from the rest.
    let got = messages_levels([0, 1, 0, 0, 0, 0], None);
    assert_eq!(got.levels, ["disabled", "enabled"]);
    assert_eq!(got.default.as_deref(), Some("enabled"));
}
