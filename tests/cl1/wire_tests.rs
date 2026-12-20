// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! CL1.4: the wire (plan A2 to A4) and the version. The field is written only
//! when there is a figure; the acknowledgement's figure is one small function
//! of the settled registry's answer and the accessor's; `/v1/version` says
//! `capabilities.sessionDepositLeft` with its marker only when true, and the
//! session-end marker only with a backend address AND a checkpoint manager.
//! Each test names the mutation that turns it red.

use std::sync::Arc;

use axum::{routing::post, Json, Router};
use fabstir_llm_node::api::deposit_guard::{
    ack_tokens_left, apply_tokens_left, TOKENS_LEFT_MARKER,
};
use fabstir_llm_node::api::server::{version_body, version_body_with_tool_calling, ApiServer};
use fabstir_llm_node::contracts::checkpoint_manager::CheckpointManager;
use fabstir_llm_node::contracts::client::{Web3Client, Web3Config};
use serde_json::{json, Value};

const HOST_KEY: &str = "0x4c0883a69102937d6231471b5dbb6204fe5129617082792ae468d01a3f362318";

/// The process settings a real manager reads are set under this lock.
static ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[test]
fn the_field_is_written_only_when_there_is_a_figure() {
    // mutation: null or 0 written for no figure → the key is present.
    let mut none = json!({"type": "stream_end", "reason": "complete", "tokens_used": 12});
    apply_tokens_left(&mut none, None);
    assert!(none.get("deposit_tokens_left").is_none(), "{none}");
    let mut zero = json!({"type": "stream_end"});
    apply_tokens_left(&mut zero, Some(0));
    assert_eq!(zero["deposit_tokens_left"], json!(0));
    let mut some = json!({"type": "stream_end"});
    apply_tokens_left(&mut some, Some(198_900));
    assert_eq!(some["deposit_tokens_left"], json!(198_900));
}

#[test]
fn a_job_announced_settled_gives_no_figure_at_init() {
    // mutation: the settled test dropped → a figure for a session whose first
    // prompt is refused SESSION_SETTLED.
    assert_eq!(ack_tokens_left(true, Some(24_000)), None);
    assert_eq!(ack_tokens_left(false, Some(24_000)), Some(24_000));
    assert_eq!(ack_tokens_left(false, None), None);
    assert_eq!(ack_tokens_left(true, None), None);
}

/// A real checkpoint manager over a stub chain that answers `eth_chainId`.
async fn manager() -> Arc<CheckpointManager> {
    let app = Router::new().fallback(post(|Json(req): Json<Value>| async move {
        let result = match req["method"].as_str().unwrap_or_default() {
            "eth_chainId" => json!("0x14a34"),
            _ => Value::Null,
        };
        Json(json!({"jsonrpc": "2.0", "id": req["id"], "result": result}))
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let rpc_url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    std::env::remove_var("ENHANCED_S5_URL");
    std::env::set_var(
        "CONTRACT_JOB_MARKETPLACE",
        "0xD067719Ee4c514B5735d1aC0FfB46FECf2A9adA4",
    );
    std::env::set_var("DISPUTE_WINDOW_SECONDS", "30");
    let web3 = Web3Client::new(Web3Config {
        rpc_url,
        chain_id: 84532,
        private_key: Some(HOST_KEY.to_string()),
        ..Web3Config::default()
    })
    .await
    .expect("the stub chain answers eth_chainId");
    Arc::new(CheckpointManager::new(Arc::new(web3)).await.unwrap())
}

fn features(v: &Value) -> Vec<String> {
    v["features"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f.as_str().unwrap().to_string())
        .collect()
}

#[tokio::test]
async fn the_capability_and_its_marker_come_with_a_checkpoint_manager_and_only_then() {
    // mutation: the marker made a constant (in the static list) → present
    // without a manager; the capability always true.
    let _env = ENV_LOCK.lock().await;
    let server = ApiServer::new_for_test();
    let without = version_body_with_tool_calling(&server).await;
    assert_eq!(without["capabilities"]["sessionDepositLeft"], json!(false));
    assert!(!features(&without).contains(&TOKENS_LEFT_MARKER.to_string()));
    assert_eq!(TOKENS_LEFT_MARKER, "deposit-tokens-left");

    server.set_checkpoint_manager(manager().await).await;
    let with = version_body_with_tool_calling(&server).await;
    assert_eq!(with["capabilities"]["sessionDepositLeft"], json!(true));
    assert!(features(&with).contains(&TOKENS_LEFT_MARKER.to_string()));

    // `version_body` alone is unchanged: the capability is the wrapper's.
    assert!(version_body(&server)["capabilities"]
        .get("sessionDepositLeft")
        .is_none());
    assert!(!features(&version_body(&server)).contains(&TOKENS_LEFT_MARKER.to_string()));
}

#[tokio::test]
async fn the_session_end_marker_needs_the_backend_address_and_the_checkpoint_manager() {
    // mutation: the marker on the address alone (a manager-less host would
    // advertise a route that answers 503 for ever), or on the manager alone.
    let _env = ENV_LOCK.lock().await;
    let marker = fabstir_llm_node::api::session_end::MARKER.to_string();
    assert_eq!(marker, "session-end-on-request");

    let mut address_only = ApiServer::new_for_test();
    address_only.set_fiat_backend_auth_addresses_for_test(vec![
        "0x19e7e376e7c213b7e7e7e46cc70a5dd086daff2a".to_string(),
    ]);
    assert!(!features(&version_body_with_tool_calling(&address_only).await).contains(&marker));

    let manager_only = ApiServer::new_for_test();
    manager_only.set_checkpoint_manager(manager().await).await;
    assert!(!features(&version_body_with_tool_calling(&manager_only).await).contains(&marker));

    address_only.set_checkpoint_manager(manager().await).await;
    assert!(features(&version_body_with_tool_calling(&address_only).await).contains(&marker));
    // Never in the static list.
    assert!(!features(&version_body(&address_only)).contains(&marker));
}

#[test]
fn the_version_is_8_80_0() {
    // mutation: the version not raised.
    assert_eq!(fabstir_llm_node::version::VERSION_NUMBER, "8.82.0");
    assert_eq!(
        fabstir_llm_node::version::VERSION,
        "v8.82.0-thinking-levels-2026-12-20"
    );
    assert_eq!(fabstir_llm_node::version::VERSION_MINOR, 82);
    assert!(fabstir_llm_node::version::FEATURES.contains(&"host-credits-left-and-dead-chat-end"));
}
