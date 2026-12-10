// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! SI1: `/v1/version` lists the feature, at 8.77.0. Mutation: the marker removed.

#[test]
fn the_version_lists_session_state_owned() {
    assert!(fabstir_llm_node::version::FEATURES.contains(&"session-state-owned"));
    assert_eq!(fabstir_llm_node::version::VERSION_NUMBER, "8.77.0");
    assert_eq!(
        fabstir_llm_node::version::VERSION,
        "v8.77.0-session-state-owned-2026-12-10"
    );
}
