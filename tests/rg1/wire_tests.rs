// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! RG1.2 over a real socket (SI1's harness, `tests/si1/support.rs`, included
//! by path): a real router, no model. The settled answer in the
//! acknowledgement, `session_end` on the wire, and the hold end to end: a
//! card chat that passes the vault gate, sends a chat frame, closes with
//! 1001, is held; an init again cancels it; a close with 1000 is not held.
//! Each test names the mutation that turns it red.

use std::sync::Arc;
use std::time::Duration;

use axum::{routing::post, Json, Router};
use fabstir_llm_node::api::server::version_body_with_tool_calling;
use fabstir_llm_node::contracts::checkpoint_manager::CheckpointManager;
use fabstir_llm_node::contracts::client::{Web3Client, Web3Config};
use futures::SinkExt;
use serde_json::{json, Value};
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::tungstenite::Message;

use super::support::{self, Actor, Ws, VAULT};
use super::ENV_LOCK;

const HOST_KEY: &str = "0x4c0883a69102937d6231471b5dbb6204fe5129617082792ae468d01a3f362318";

/// A real checkpoint manager over a stub chain that answers `eth_chainId`
/// (CL1's `manager()`, copied: it is private to its own target). The vault
/// gate asks for a manager before it looks at the depositor cache.
pub async fn manager() -> Arc<CheckpointManager> {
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

async fn close_with(ws: &mut Ws, code: Option<CloseCode>) {
    let frame = code.map(|code| CloseFrame {
        code,
        reason: "".into(),
    });
    ws.send(Message::Close(frame)).await.unwrap();
}

/// Poll a condition for up to `secs`.
async fn eventually(secs: u64, mut cond: impl FnMut() -> bool) -> bool {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(secs);
    while tokio::time::Instant::now() < deadline {
        if cond() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    cond()
}

/// A crypto-native server (no vault), with a job made known as settled.
#[tokio::test]
async fn an_init_on_an_announced_job_is_acknowledged_with_settled() {
    // mutations: `settled` written always; never.
    let (server, port) = support::serve(vec![]).await;
    let actor = Actor::new(0x41);
    server.settled_sessions().announce(
        5101,
        fabstir_llm_node::api::session_settled::reason::EXPIRED,
    );
    let mut ws = support::connect(port).await;
    let (ack, _) = support::encrypted_init(&mut ws, &actor, 0x41, "5101", Some("5101")).await;
    let ack = ack.expect("an answer");
    assert_eq!(ack["type"], "session_init_ack", "{ack}");
    assert_eq!(ack["settled"], json!(true), "{ack}");

    let mut ws = support::connect(port).await;
    let (ack, _) = support::encrypted_init(&mut ws, &actor, 0x41, "5102", Some("5102")).await;
    let ack = ack.expect("an answer");
    assert_eq!(ack["type"], "session_init_ack", "{ack}");
    assert!(ack.get("settled").is_none(), "{ack}");
}

#[tokio::test]
async fn session_end_gets_no_answer_and_no_error() {
    // A pin: 8.80.0 already answered nothing. mutations: an error frame
    // answered; the frame refused as new work on a settled job.
    let (server, port) = support::serve(vec![]).await;
    let actor = Actor::new(0x42);
    for (job, announced) in [(5201u64, false), (5202, true)] {
        let mut ws = support::connect(port).await;
        let (ack, _) = support::encrypted_init(&mut ws, &actor, 0x42, &job.to_string(), None).await;
        assert_eq!(ack.expect("an answer")["type"], "session_init_ack");
        if announced {
            server
                .settled_sessions()
                .announce(job, fabstir_llm_node::api::session_settled::reason::EXPIRED);
            // The notice that follows an announcement on an open connection.
            let notice = support::wait_for(&mut ws, 5, |v| v["type"] == "session_settled").await;
            assert!(notice.is_some());
        }
        support::send(
            &mut ws,
            json!({"type": "session_end", "session_id": job.to_string()}),
        )
        .await;
        let answer = support::next_json(&mut ws, 1).await;
        assert!(answer.is_none(), "job {job}: {answer:?}");
    }
}

#[tokio::test]
async fn session_end_does_not_make_a_fetch_only_connection_carry_its_job() {
    // mutation: the frame left in the line that sets `did_work`.
    let (server, port) = support::serve(vec![]).await;
    let actor = Actor::new(0x43);
    let mut ws = support::connect(port).await;
    let (ack, key) = support::encrypted_init(&mut ws, &actor, 0x43, "5301", Some("5301")).await;
    assert_eq!(ack.expect("an answer")["type"], "session_init_ack");
    // A fetch makes the connection fetch-only: it no longer carries its job.
    support::encrypted_message(
        &mut ws,
        &key,
        Some("5301"),
        json!({"action": "transcode_result", "jobId": "5301"}),
    )
    .await;
    let _ = support::next_json(&mut ws, 2).await;
    assert!(
        eventually(3, || server
            .job_work()
            .state_excluding(5301, "")
            .other_connections
            == 0)
        .await,
        "fetch-only: not registered"
    );
    support::send(&mut ws, json!({"type": "session_end"})).await;
    // Any frame passes the loop's top; a ping is answered, so we know the
    // goodbye has been read.
    ws.send(Message::Ping(vec![7])).await.unwrap();
    let _ = support::next_json(&mut ws, 1).await;
    assert_eq!(
        server
            .job_work()
            .state_excluding(5301, "")
            .other_connections,
        0,
        "a goodbye is not work"
    );
}

#[tokio::test]
async fn a_card_chat_closed_and_rejoined_over_a_real_socket_is_held_and_released() {
    // mutations: the grace decision removed from the close path (never held);
    // the leaving mark ignored (the close with 1000 is held).
    let _env = ENV_LOCK.lock().await;
    const JOB: u64 = 5401;
    let (server, port) = support::serve(vec![VAULT.to_string()]).await;
    server.set_checkpoint_manager(manager().await).await;
    server.seed_session_depositor_for_test(JOB, VAULT);
    let actor = Actor::new(0x44);
    server
        .session_auth_store()
        .lock()
        .unwrap()
        .insert(JOB, actor.address());
    let grace = version_body_with_tool_calling(&server).await["capabilities"]
        ["sessionCloseGraceSecs"]
        .clone();
    assert_eq!(grace, json!(900));

    // An init that passes the vault gate, one encrypted frame with no action,
    // a close with 1001 ("going away", a browser's unload).
    let mut ws = support::connect(port).await;
    let (ack, key) = support::encrypted_init(&mut ws, &actor, 0x44, "5401", Some("5401")).await;
    let ack = ack.expect("an answer");
    assert_eq!(
        ack["type"], "session_init_ack",
        "the vault gate passed: {ack}"
    );
    support::encrypted_message(&mut ws, &key, Some("5401"), json!({"prompt": "hello"})).await;
    // The deposit gate fails against the stub chain; the job is marked before it.
    let _ = support::next_json(&mut ws, 5).await;
    close_with(&mut ws, Some(CloseCode::Away)).await;
    assert!(
        eventually(5, || server.job_work().in_close_grace(JOB)).await,
        "a card chat closed by an unload is held"
    );

    // The page joins again: the grace is cancelled.
    let mut ws = support::connect(port).await;
    let (ack, _) = support::encrypted_init(&mut ws, &actor, 0x44, "5401", Some("5401")).await;
    let ack = ack.expect("an answer");
    assert_eq!(ack["type"], "session_init_ack", "{ack}");
    assert!(ack.get("settled").is_none(), "{ack}");
    assert!(!server.job_work().in_close_grace(JOB));

    // It leaves on purpose: not held. The decision's own effect is awaited:
    // the immediate completion sets the LTX completing latch before it calls
    // the chain (against the stub chain the call then fails, which is
    // expected and not asserted on). A held close never reaches it.
    close_with(&mut ws, Some(CloseCode::Normal)).await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !server
        .ltx_tracker()
        .is_completing(JOB, Duration::from_secs(60))
        .await
    {
        assert!(
            tokio::time::Instant::now() < deadline,
            "a close with 1000 starts the completion at once"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(
        !server.job_work().in_close_grace(JOB),
        "a close with 1000 is not held"
    );
}
