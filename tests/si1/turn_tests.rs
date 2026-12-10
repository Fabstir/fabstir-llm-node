// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! SI1.2: the turn functions called directly (no engine, no GPU). State is
//! chosen by the KEY, never by the label: history stored under one key is not
//! read through another key of the same job or through the same label. With
//! no engine a turn reads and returns; the cut, the summary and the image
//! budget sit after the engine check and use the same one binding of the key
//! (pinned by `source_tests.rs`).

use fabstir_llm_node::api::server::ApiServer;
use fabstir_llm_node::api::session_scope::StateKey;
use fabstir_llm_node::job_processor::Message;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

const ALICE: &str = "0x1111111111111111111111111111111111111111";
const MALLORY: &str = "0x9999999999999999999999999999999999999999";

async fn seeded(key: &StateKey, n: usize) -> ApiServer {
    let server = ApiServer::new_for_test();
    let mut store = server.session_store().write().await;
    store
        .create_session_with_id(key.as_str().to_string(), Default::default())
        .await
        .unwrap();
    for i in 0..n {
        store
            .update_session(
                key.as_str(),
                Message {
                    role: if i % 2 == 0 { "user" } else { "assistant" }.into(),
                    content: format!("private turn {i}"),
                    timestamp: None,
                },
            )
            .await
            .unwrap();
    }
    drop(store);
    server
}

async fn held(server: &ApiServer, label: &str, key: &StateKey) -> (Option<usize>, usize) {
    let alive = Arc::new(AtomicBool::new(true));
    let turn = server
        .session_turn_marked(
            "conn-1",
            Some(label),
            Some(key),
            key.job(),
            Some(&[7u8; 32]),
            true,
            "tiny-vicuna",
            "next question",
            &alive,
            0,
            None,
            None,
            false,
        )
        .await
        .expect("no images");
    (turn.held, turn.history.len())
}

#[tokio::test]
async fn the_owners_key_reads_the_owners_history() {
    let owner = StateKey::for_signer(1234, ALICE).unwrap();
    let server = seeded(&owner, 4).await;
    let (held_n, history) = held(&server, "1234", &owner).await;
    assert_eq!(held_n, Some(4));
    assert_eq!(history, 4);
}

#[tokio::test]
async fn another_key_on_the_same_job_with_the_same_label_reads_nothing() {
    let owner = StateKey::for_signer(1234, ALICE).unwrap();
    let server = seeded(&owner, 4).await;
    let stranger = StateKey::for_signer(1234, MALLORY).unwrap();
    let (held_n, history) = held(&server, "1234", &stranger).await;
    assert_eq!(held_n, Some(0), "the stranger's turn saw the owner's history");
    assert_eq!(history, 0);
    let conn = StateKey::for_connection(Some(1234), "c-2");
    assert_eq!(held(&server, "1234", &conn).await, (Some(0), 0));
    // the owner's state is unchanged by those turns
    assert_eq!(held(&server, "1234", &owner).await, (Some(4), 4));
}

#[tokio::test]
async fn a_label_that_names_the_stored_key_reads_nothing() {
    // Even a label spelled like the owner's stored key does not select it.
    let owner = StateKey::for_signer(1234, ALICE).unwrap();
    let server = seeded(&owner, 2).await;
    let stranger = StateKey::for_signer(5555, MALLORY).unwrap();
    assert_eq!(held(&server, owner.as_str(), &stranger).await, (Some(0), 0));
}

#[tokio::test]
async fn the_history_count_of_the_ack_is_by_key() {
    let owner = StateKey::for_signer(1234, ALICE).unwrap();
    let server = seeded(&owner, 3).await;
    assert_eq!(server.session_history_len(owner.as_str()).await, 3);
    assert_eq!(server.session_history_len("1234").await, 0, "a label finds nothing");
}
