// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! UKH1 U11 (8.67.4, plan D23 and D22j).
//!
//! * The server removes a settled job's entries from its session store, on
//!   every host, from the moment it is built until `shutdown`.
//! * `/v1/version` advertises `capabilities.sessionContextReuse`: true
//!   exactly when the loaded engine keeps a session's context between turns.
//!
//! No model is loaded here: an engine is built and given its settings only.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use fabstir_llm_node::api::server::{version_body, ApiServer};
use fabstir_llm_node::api::session_settled::reason;
use fabstir_llm_node::inference::llama_settings::LlamaTuning;
use fabstir_llm_node::inference::{EngineConfig, LlmEngine};
use fabstir_llm_node::job_processor::Message;
use serde_json::{json, Value};
use tower::ServiceExt;

/// A session with one stored message.
async fn put(server: &ApiServer, id: &str) {
    let mut store = server.session_store().write().await;
    store
        .create_session_with_id(id.to_string(), Default::default())
        .await
        .unwrap();
    store
        .update_session(
            id,
            Message {
                role: "user".into(),
                content: "hello".into(),
                timestamp: None,
            },
        )
        .await
        .unwrap();
}

async fn has(server: &ApiServer, id: &str) -> bool {
    server.session_store().read().await.session_exists(id).await
}

/// Wait up to a second for `id` to leave the store.
async fn leaves(server: &ApiServer, id: &str) -> bool {
    for _ in 0..50 {
        if !has(server, id).await {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    false
}

#[tokio::test]
async fn the_server_removes_a_settled_jobs_history_until_shutdown() {
    // SI1 (SI-D7): entries are found by their KEY's job: two keys of job 77
    // (a signer's and a connection's), one of job 78, and ids that name no
    // job (a bare number is not a key, so it names none either).
    use fabstir_llm_node::api::session_scope::StateKey;
    let k77 = StateKey::for_test(Some(77), "0x1111111111111111111111111111111111111111");
    let k77c = StateKey::for_test(Some(77), "conn-a");
    let k78 = StateKey::for_test(Some(78), "0x1111111111111111111111111111111111111111");
    let (a, b, c) = (k77.as_str(), k77c.as_str(), k78.as_str());
    let server = ApiServer::new_for_test();
    for id in [a, b, c, "chat-abc", "77"] {
        put(&server, id).await;
    }
    // let both tasks start: the release task has subscribed and the sweeper
    // has made its first (empty) sweep, so only the notice can remove job 77
    tokio::time::sleep(Duration::from_millis(100)).await;
    for id in [a, b, c, "chat-abc", "77"] {
        assert!(has(&server, id).await, "{id}: nothing is settled yet");
    }

    server.settled_sessions().announce(77, reason::COMPLETION);
    assert!(leaves(&server, a).await, "gone within a second");
    assert!(leaves(&server, b).await);
    assert!(has(&server, c).await, "an unsettled job keeps its history");
    assert!(has(&server, "chat-abc").await, "an id that names no job");
    assert!(has(&server, "77").await, "a bare number is a label, not a key");
    let kept = server
        .session_store()
        .read()
        .await
        .get_session(c)
        .await
        .unwrap();
    assert_eq!(kept.conversation_history().len(), 1);

    // after shutdown the tasks are cancelled: a notice removes nothing
    let store = server.session_store().clone();
    let settled = server.settled_sessions().clone();
    assert!(server.shutdown().await);
    tokio::time::sleep(Duration::from_millis(50)).await;
    settled.announce(78, reason::COMPLETION);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(store.read().await.session_exists(c).await);
}

async fn engine(reuse: bool) -> Arc<LlmEngine> {
    let mut engine = LlmEngine::new(EngineConfig {
        models_directory: PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("ukh1-u11-no-models"),
        ..EngineConfig::default()
    })
    .await
    .unwrap();
    engine.set_tuning(LlamaTuning {
        session_context_reuse: reuse,
        ..LlamaTuning::default()
    });
    Arc::new(engine)
}

#[tokio::test]
async fn session_context_reuse_is_advertised_only_when_the_engine_has_it_on() {
    let server = ApiServer::new_for_test();
    assert_eq!(
        version_body(&server)["capabilities"]["sessionContextReuse"],
        json!(false),
        "no engine"
    );
    server.set_engine(engine(false).await).await;
    assert_eq!(
        version_body(&server)["capabilities"]["sessionContextReuse"],
        json!(false),
        "an engine with the setting off"
    );
    let server = ApiServer::new_for_test();
    server.set_engine(engine(true).await).await;
    let v = version_body(&server);
    assert_eq!(v["capabilities"]["sessionContextReuse"], json!(true));
    assert_eq!(v["capabilities"]["imageInput"], json!(false));
    assert!(server.shutdown().await);
}

#[tokio::test]
async fn the_version_route_carries_session_context_reuse() {
    let server = ApiServer::new_for_test();
    server.set_engine(engine(true).await).await;
    let resp = ApiServer::create_router(Arc::new(server))
        .oneshot(Request::get("/v1/version").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = axum::body::to_bytes(resp.into_body(), 1 << 20)
        .await
        .unwrap();
    let mut v: Value = serde_json::from_slice(&body).unwrap();
    // TL1 (8.82.0): `thinking` depends on MODEL_CHAT_TEMPLATE, which another
    // test of this binary sets with no lock (ui_captures); its content is
    // tl1_tests' business. Here: it is an object, then out of the comparison.
    let thinking = v["capabilities"]
        .as_object_mut()
        .unwrap()
        .remove("thinking");
    assert!(
        thinking.is_some_and(|t| t.is_object()),
        "capabilities.thinking"
    );
    assert_eq!(
        v["capabilities"],
        json!({"conversationSummary": false, "imageInput": false, "sessionContextReuse": true, "sessionHistoryCompaction": false, "sessionHistoryKeptDocuments": false, "sessionHistoryKeptImages": false, "sessionCloseGraceSecs": 0, "sessionDepositLeft": false, "toolCalling": false, "webSearch": false, "webSearchInRegion": false})
    );
}
