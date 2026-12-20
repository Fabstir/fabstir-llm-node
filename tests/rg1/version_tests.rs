// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! RG1.2 (plan D7): `/v1/version` says the close grace a card chat gets:
//! `capabilities.sessionCloseGraceSecs`, the setting on a host that serves
//! vault money and 0 without one, with the run-time marker
//! `session-close-grace` only when above 0. The static feature name is
//! another string. And the version (the pin moves with each release). Each
//! test names its mutation.

use fabstir_llm_node::api::reload_grace::MARKER;
use fabstir_llm_node::api::server::{version_body, version_body_with_tool_calling, ApiServer};
use serde_json::{json, Value};

use super::ENV_LOCK;

fn features(v: &Value) -> Vec<String> {
    v["features"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f.as_str().unwrap().to_string())
        .collect()
}

fn server(vault: bool) -> ApiServer {
    let mut s = ApiServer::new_for_test();
    if vault {
        s.set_fiat_vault_addresses_for_test(vec![super::support::VAULT.to_string()]);
    }
    s
}

#[tokio::test]
async fn the_capability_is_the_setting_on_a_vault_host_and_the_marker_follows_it() {
    // mutations: the capability without the vault test (a wallet only host
    // says 900); the marker made a constant (pushed at 0, or in the static
    // list); the setting not read.
    let _env = ENV_LOCK.lock().await;
    assert_eq!(MARKER, "session-close-grace");
    assert!(fabstir_llm_node::version::FEATURES.contains(&"reload-grace"));
    assert!(!fabstir_llm_node::version::FEATURES.contains(&MARKER));

    std::env::remove_var("SESSION_CLOSE_GRACE_SECS");
    let with = version_body_with_tool_calling(&server(true)).await;
    assert_eq!(with["capabilities"]["sessionCloseGraceSecs"], json!(900));
    assert!(features(&with).contains(&MARKER.to_string()));
    // `version_body` alone is unchanged: the capability is the wrapper's.
    assert!(version_body(&server(true))["capabilities"]
        .get("sessionCloseGraceSecs")
        .is_none());

    let without = version_body_with_tool_calling(&server(false)).await;
    assert_eq!(without["capabilities"]["sessionCloseGraceSecs"], json!(0));
    assert!(!features(&without).contains(&MARKER.to_string()));

    std::env::set_var("SESSION_CLOSE_GRACE_SECS", "120");
    let short = version_body_with_tool_calling(&server(true)).await;
    assert_eq!(short["capabilities"]["sessionCloseGraceSecs"], json!(120));

    std::env::set_var("SESSION_CLOSE_GRACE_SECS", "0");
    let off = version_body_with_tool_calling(&server(true)).await;
    std::env::remove_var("SESSION_CLOSE_GRACE_SECS");
    assert_eq!(off["capabilities"]["sessionCloseGraceSecs"], json!(0));
    assert!(!features(&off).contains(&MARKER.to_string()));
}

#[test]
fn the_version_is_8_81_0() {
    assert_eq!(fabstir_llm_node::version::VERSION_NUMBER, "8.82.0");
    assert_eq!(
        fabstir_llm_node::version::VERSION,
        "v8.82.0-thinking-levels-2026-12-20"
    );
}
