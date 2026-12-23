// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! PP1.2: the switch (`PAYER_PROOF_REQUIRED`, PP-D1) and its marker (PP-D2).
//! Each names the mutation that turns it red.

use fabstir_llm_node::api::payer_proof_gate::{parse_flag, FLAG_ENV, MARKER};
use fabstir_llm_node::api::server::{version_body_with_tool_calling, ApiConfig, ApiServer};
use serde_json::Value;

use super::support;
use super::ENV_LOCK;

#[test]
fn the_switch_is_parsed_strictly() {
    // mutation: a lenient parse (anything not "true" is off, or trimmed) → red.
    let on = ["true", "1", "TRUE", "True"];
    let off = ["false", "0", "FALSE"];
    let refused = ["yes", "no", "TRUE ", " true", "", "on", "2", "truee"];
    assert_eq!(parse_flag(None), Ok(false), "unset is off");
    for v in on {
        assert_eq!(parse_flag(Some(v)), Ok(true), "{v:?}");
    }
    for v in off {
        assert_eq!(parse_flag(Some(v)), Ok(false), "{v:?}");
    }
    for v in refused {
        let err = parse_flag(Some(v)).expect_err(v);
        assert!(err.contains(FLAG_ENV), "{err}");
    }
}

fn features(v: &Value) -> Vec<String> {
    v["features"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|f| f.as_str().map(str::to_string))
        .collect()
}

#[tokio::test]
async fn the_marker_is_listed_only_when_the_switch_is_on() {
    // mutation: the marker pushed unconditionally → red.
    let (off, _) = support::serve(vec![], false).await;
    let (on, _) = support::serve(vec![], true).await;
    let off = features(&version_body_with_tool_calling(&off).await);
    let on = features(&version_body_with_tool_calling(&on).await);
    assert!(!off.contains(&MARKER.to_string()));
    assert!(on.contains(&MARKER.to_string()));
    assert_eq!(
        on.last().map(String::as_str),
        Some(MARKER),
        "the last marker pushed"
    );
    // this build can check, on every host; the run-time marker is never static
    assert!(off.contains(&"payer-proof-check".to_string()));
    assert!(fabstir_llm_node::version::FEATURES.contains(&"payer-proof-check"));
    assert!(!fabstir_llm_node::version::FEATURES.contains(&MARKER));
}

async fn served_features(port: u16) -> Vec<String> {
    let body: Value = reqwest::get(format!("http://127.0.0.1:{port}/v1/version"))
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    features(&body)
}

#[tokio::test]
async fn new_reads_the_switch_before_it_serves() {
    // R1. mutations: the switch not copied in `clone_for_http`; read after
    // the HTTP copy is made; a bad value accepted → red.
    let _env = ENV_LOCK.lock().await;
    let config = |port: u16| ApiConfig {
        listen_addr: format!("127.0.0.1:{port}"),
        ..ApiConfig::default()
    };
    let free_port = || {
        std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port()
    };

    std::env::set_var(FLAG_ENV, "true");
    let port = free_port();
    let server = ApiServer::new(config(port)).await.expect("starts");
    assert!(server.payer_proof_required());
    assert!(
        served_features(port).await.contains(&MARKER.to_string()),
        "the SERVED copy has the switch"
    );
    drop(server);

    std::env::set_var(FLAG_ENV, "false");
    let port = free_port();
    let server = ApiServer::new(config(port)).await.expect("starts");
    assert!(!server.payer_proof_required());
    assert!(!served_features(port).await.contains(&MARKER.to_string()));
    drop(server);

    std::env::set_var(FLAG_ENV, "yes");
    let refused = ApiServer::new(config(free_port())).await;
    std::env::remove_var(FLAG_ENV);
    let err = refused
        .err()
        .expect("a bad value stops the node")
        .to_string();
    assert!(err.contains(FLAG_ENV), "{err}");
}
