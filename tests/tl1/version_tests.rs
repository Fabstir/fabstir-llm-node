// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! TL1.3 (plan 3.3, section 4): `capabilities.thinking` on `/v1/version`, the
//! static marker `thinking-levels`, and the version 8.82.0. Each test names
//! its mutation.

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use fabstir_llm_node::api::server::{version_body, version_body_with_tool_calling, ApiServer};
use fabstir_llm_node::api::thinking_levels::MARKER;
use serde_json::{json, Value};
use tower::ServiceExt;

use super::{env_lock, EnvGuard};

async fn served_version() -> Value {
    let server = Arc::new(ApiServer::new_for_test());
    let resp = ApiServer::create_router(server)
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
async fn qwen4_with_default_low_says_low() {
    // mutation: serve a fixed object.
    let v = {
        let _lock = env_lock();
        let _env = EnvGuard::with(Some("qwen4"), Some("low"));
        served_version().await
    };
    assert_eq!(
        v["capabilities"]["thinking"],
        json!({
            "supported": true,
            "default": "low",
            "levels": ["disabled", "low", "medium", "high"],
            "sameAs": {"enabled": "medium"}
        })
    );
    // Without tool calling there is no `messages` member.
    assert_eq!(v["capabilities"]["toolCalling"], json!(false));
    assert!(v["capabilities"]["thinking"].get("messages").is_none());
}

#[tokio::test]
async fn chatml_with_no_default_says_null() {
    // mutation: serve a fixed object.
    let v = {
        let _lock = env_lock();
        let _env = EnvGuard::with(Some("chatml"), None);
        served_version().await
    };
    assert_eq!(v["capabilities"]["thinking"]["supported"], json!(true));
    assert_eq!(v["capabilities"]["thinking"]["default"], Value::Null);
}

#[tokio::test]
async fn both_version_functions_carry_it_and_the_marker_is_static() {
    // mutation: the marker left out of the static list.
    let _lock = env_lock();
    let _env = EnvGuard::with(Some("vicuna"), None);
    assert_eq!(MARKER, "thinking-levels");
    assert!(fabstir_llm_node::version::FEATURES.contains(&MARKER));
    let server = ApiServer::new_for_test();
    let plain = version_body(&server);
    assert_eq!(
        plain["capabilities"]["thinking"],
        json!({"supported": false, "default": null, "levels": [], "sameAs": {}})
    );
    assert!(plain["features"]
        .as_array()
        .unwrap()
        .contains(&json!("thinking-levels")));
    let wrapped = version_body_with_tool_calling(&server).await;
    assert_eq!(
        wrapped["capabilities"]["thinking"],
        plain["capabilities"]["thinking"]
    );
}

#[test]
fn the_version_is_8_82_0() {
    assert_eq!(fabstir_llm_node::version::VERSION_NUMBER, "8.82.0");
    assert_eq!(
        fabstir_llm_node::version::VERSION,
        "v8.82.0-thinking-levels-2026-12-20"
    );
}
