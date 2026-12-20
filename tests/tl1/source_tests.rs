// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! TL1.2, TL1.3: what can only be read in the source. Each names its mutation.

use super::squeezed;

fn read(path: &str) -> String {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(path);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path:?}: {e}"))
}

/// The text of `version_body_with_tool_calling`, up to the next function.
fn version_body_with_tool_calling_text() -> String {
    let src = read("src/api/server.rs");
    let start = src
        .find("pub async fn version_body_with_tool_calling(")
        .expect("version_body_with_tool_calling");
    let len = src[start..]
        .find("pub fn version_body(")
        .expect("version_body after it");
    src[start..start + len].to_string()
}

#[test]
fn main_prints_the_start_warning() {
    // mutation: remove the call.
    let main = squeezed(&read("src/main.rs"));
    assert!(
        main.contains("thinking_levels::default_thinking_warning(env::var(\"DEFAULT_THINKING_MODE\").ok().as_deref()"),
        "src/main.rs does not print the start warning"
    );
}

#[test]
fn the_uk_compose_sets_high() {
    // P1 stands (plan D6): `xhigh` was ignored on `messages` turns.
    let compose = read("docker-compose.uk-3xsz.yml");
    assert!(compose.contains("DEFAULT_THINKING_MODE: high\n"), "compose");
    assert!(!compose.contains("DEFAULT_THINKING_MODE: xhigh"), "compose");
}

#[test]
fn the_messages_answer_rebuilds_the_whole_member() {
    // Plan 3.3: the wrapper calls `thinking_json` with the `messages` levels and
    // never assigns to a `["messages"]` index (that would make an object holding
    // `messages` alone on a body with no `thinking` member). Mutation: remove
    // the call.
    let body = squeezed(&version_body_with_tool_calling_text());
    assert!(
        body.contains("thinking_levels::messages_levels("),
        "messages_levels"
    );
    assert!(
        body.contains("thinking_levels::thinking_json(crate::api::thinking_levels::prompt_levels().as_ref(),Some(&messages)"),
        "thinking_json with the messages levels"
    );
    assert!(body.contains("v[\"capabilities\"][\"thinking\"]=thinking;"));
    assert!(!body.contains("[\"messages\"]"), "an index on messages");
}
