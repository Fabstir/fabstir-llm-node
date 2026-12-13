// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1

//! CS1.3: `/v1/version` through the router (plan D12). The capability's true
//! side needs a loaded model with tool calling: GPU test `c01`.

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use fabstir_llm_node::api::history_compaction::CompactionSettings;
use fabstir_llm_node::api::server::ApiServer;
use serde_json::{json, Value};
use tower::ServiceExt;

async fn version_of(server: ApiServer) -> Value {
    let resp = ApiServer::create_router(Arc::new(server))
        .oneshot(Request::get("/v1/version").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = axum::body::to_bytes(resp.into_body(), 1 << 20)
        .await
        .unwrap();
    serde_json::from_slice(&body).unwrap()
}

#[tokio::test]
async fn the_version_says_whether_a_summary_is_offered() {
    // mutations: the key left out of /v1/version; true where the host offers no
    // tool calling (summarising alone); the marker pushed when it is false.
    for summarising in [false, true] {
        let mut server = ApiServer::new_for_test();
        server.set_history_compaction_for_test(CompactionSettings {
            enabled: summarising,
            ..Default::default()
        });
        let v = version_of(server).await;
        assert_eq!(
            v["capabilities"]["conversationSummary"],
            json!(false),
            "{summarising}"
        );
        assert_eq!(
            v["capabilities"]["sessionHistoryCompaction"],
            json!(summarising)
        );
        let features = v["features"].as_array().unwrap();
        assert!(!features.contains(&json!("conversation-summary-v1")));
    }
}

#[test]
fn the_version_is_8_79_0() {
    assert_eq!(fabstir_llm_node::version::VERSION_NUMBER, "8.79.0");
    assert_eq!(
        fabstir_llm_node::version::VERSION,
        "v8.79.0-conversation-summary-2026-12-13"
    );
}
