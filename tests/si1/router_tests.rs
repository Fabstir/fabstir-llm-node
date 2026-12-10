// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! SI1.2 through the real router (plan SI1, "Through the real router"). Each
//! test is "a stranger gets nothing and changes nothing", with its "the owner
//! still can" twin. Takes over the four red tests of the former
//! `tests/vector_access_tests.rs` (tests 1, 3 and 4 below).

use super::support::*;
use fabstir_llm_node::api::session_scope::StateKey;
use fabstir_llm_node::job_processor::Message as ChatMessage;
use serde_json::{json, Value};

const OWNER: u8 = 0x51;
const STRANGER: u8 = 0x52;

fn found(v: &Value, text: &str) -> bool {
    v["type"] == "searchVectorsResponse" && v.to_string().contains(text)
}

async fn store_history(server: &fabstir_llm_node::api::server::ApiServer, key: &StateKey, n: usize) {
    for i in 0..n {
        server
            .session_store()
            .write()
            .await
            .update_session(
                key.as_str(),
                ChatMessage {
                    role: if i % 2 == 0 { "user" } else { "assistant" }.to_string(),
                    content: format!("my diagnosis is confidential {i}"),
                    timestamp: None,
                },
            )
            .await
            .expect("stored");
    }
}

/// Test 1a (was `a_refused_session_start_does_not_let_a_stranger_search_that_session_on_a_vault_host`):
/// an init that is REFUSED leaves no session: vector frames after it are
/// refused. A router test has no checkpoint manager, so on a host with a
/// vault list every init is refused (the depositor cannot be read).
#[tokio::test]
async fn a_refused_init_leaves_no_session_on_a_vault_host() {
    let (_server, port) = serve(vec![VAULT.to_string()]).await;
    let owner = Actor::new(OWNER);
    let mut ws = connect(port).await;
    let (ack, _) = encrypted_init(&mut ws, &owner, OWNER, "1234", Some("1234")).await;
    let ack = ack.expect("answered");
    assert!(is_denied(&ack), "{ack}");
    assert_eq!(ack["session_id"], "1234", "the denial echoes the attempted id: {ack}");
    let s = search(&mut ws).await;
    assert!(is_denied(&s), "a search after a refused init: {s}");
    let u = upload(&mut ws, SECRET, false).await.expect("answered");
    assert!(is_denied(&u), "an upload after a refused init: {u}");
    // A refused PLAINTEXT init, the same.
    let mut ws2 = connect(port).await;
    let ack = plaintext_init(&mut ws2, Some(1234), Some("1234")).await.expect("answered");
    assert!(is_denied(&ack), "{ack}");
    assert!(is_denied(&search(&mut ws2).await));
}

/// Test 1b: an init that fails to decrypt, on a host without a vault list.
#[tokio::test]
async fn an_init_that_does_not_decrypt_leaves_no_session() {
    let (_server, port) = serve(Vec::new()).await;
    let stranger = Actor::new(STRANGER);
    let mut ws = connect(port).await;
    let frame = encrypted_init_frame(&stranger, "1234", Some("1234"), &[1u8; 32], true);
    send(&mut ws, frame).await;
    let ack = wait_for(&mut ws, 5, is_init_answer).await.expect("answered");
    assert_eq!(ack["code"], "DECRYPTION_FAILED", "{ack}");
    let s = search(&mut ws).await;
    assert!(is_denied(&s), "{s}");
    let u = upload(&mut ws, SECRET, false).await.expect("answered");
    assert!(is_denied(&u), "{u}");
}

/// Test 2: no init at all: vector frames are refused; there is no shared
/// `default-rag-session`.
#[tokio::test]
async fn vector_frames_without_a_session_are_refused_and_nothing_is_shared() {
    let (server, port) = serve(Vec::new()).await;
    let mut a = connect(port).await;
    let u = upload(&mut a, SECRET, false).await.expect("answered");
    assert!(is_denied(&u), "{u}");
    assert_eq!(u["requestId"], "up-1", "the request id is echoed: {u}");
    let mut b = connect(port).await;
    let s = search(&mut b).await;
    assert!(is_denied(&s), "{s}");
    assert!(!found(&s, SECRET));
    assert!(
        !server.session_store().read().await.session_exists("default-rag-session").await,
        "no shared store entry"
    );
}

/// Test 3 (was `a_stranger_with_their_own_job_cannot_attach_to_another_sessions_conversation`
/// and `a_stranger_cannot_search_another_sessions_documents_on_a_host_without_vaults`):
/// a stranger's own job, the victim's label.
#[tokio::test]
async fn a_stranger_with_their_own_job_and_the_victims_label_gets_nothing() {
    let (server, port) = serve(Vec::new()).await;
    let owner = Actor::new(OWNER);
    let stranger = Actor::new(STRANGER);
    let mut v = connect(port).await;
    let (ack, _) = encrypted_init(&mut v, &owner, OWNER, "1234", Some("1234")).await;
    assert_eq!(ack.unwrap()["type"], "session_init_ack");
    let up = upload(&mut v, SECRET, false).await.unwrap();
    assert_eq!(up["type"], "uploadVectorsResponse", "{up}");
    let owner_key = StateKey::for_signer(1234, &owner.address()).unwrap();
    store_history(&server, &owner_key, 2).await;

    let mut s = connect(port).await;
    let (ack, _) = encrypted_init(&mut s, &stranger, STRANGER, "5555", Some("1234")).await;
    let ack = ack.unwrap();
    assert_eq!(ack["type"], "session_init_ack", "{ack}");
    assert_eq!(ack["history_messages_held"], 0, "LEAK: attached to the victim's conversation: {ack}");
    let found_s = search(&mut s).await;
    assert!(!found(&found_s, SECRET), "LEAK: {found_s}");
    let _ = upload(&mut s, "STRANGER-TEXT", true).await;

    // The owner's state is untouched: the document is still there, the
    // stranger's upload is not, and `replace: true` cleared nothing of it.
    let mine = search(&mut v).await;
    assert!(found(&mine, SECRET), "the owner lost their document: {mine}");
    assert!(!found(&mine, "STRANGER-TEXT"), "the stranger wrote into the owner's documents: {mine}");
    // The owner's re-init sees their own history.
    let (ack, _) = encrypted_init(&mut v, &owner, OWNER, "1234", Some("1234")).await;
    assert_eq!(ack.unwrap()["history_messages_held"], 2);
}

/// Test 4 (was `a_stranger_with_an_encrypted_start_cannot_search_another_sessions_documents`):
/// a stranger's encrypted init on the victim's OWN wallet job, with its own key.
#[tokio::test]
async fn a_stranger_on_the_victims_own_job_with_another_key_gets_nothing() {
    let (server, port) = serve(Vec::new()).await;
    let owner = Actor::new(OWNER);
    let stranger = Actor::new(STRANGER);
    let mut v = connect(port).await;
    let (ack, _) = encrypted_init(&mut v, &owner, OWNER, "1234", Some("1234")).await;
    assert_eq!(ack.unwrap()["type"], "session_init_ack");
    upload(&mut v, SECRET, false).await.unwrap();
    store_history(&server, &StateKey::for_signer(1234, &owner.address()).unwrap(), 2).await;

    let mut s = connect(port).await;
    let (ack, _) = encrypted_init(&mut s, &stranger, STRANGER, "1234", Some("1234")).await;
    let ack = ack.unwrap();
    assert_eq!(ack["type"], "session_init_ack", "{ack}");
    assert_eq!(ack["history_messages_held"], 0, "{ack}");
    assert!(!found(&search(&mut s).await, SECRET));
    let _ = upload(&mut s, "STRANGER-TEXT", true).await;
    let mine = search(&mut v).await;
    assert!(found(&mine, SECRET), "{mine}");
    assert!(!found(&mine, "STRANGER-TEXT"), "{mine}");
}

/// Test 5: a plaintext init naming the victim's job and label does not
/// replace the victim's state.
#[tokio::test]
async fn a_plaintext_init_naming_the_victims_job_and_label_replaces_nothing() {
    let (server, port) = serve(Vec::new()).await;
    let owner = Actor::new(OWNER);
    let mut v = connect(port).await;
    encrypted_init(&mut v, &owner, OWNER, "1234", Some("1234")).await;
    upload(&mut v, SECRET, false).await.unwrap();
    let key = StateKey::for_signer(1234, &owner.address()).unwrap();
    store_history(&server, &key, 2).await;

    let mut s = connect(port).await;
    let ack = plaintext_init(&mut s, Some(1234), Some("1234")).await.unwrap();
    assert_eq!(ack["type"], "session_init_ack", "{ack}");
    assert!(!found(&search(&mut s).await, SECRET));
    assert_eq!(server.session_history_len(key.as_str()).await, 2, "the victim's history was replaced");
    assert!(found(&search(&mut v).await, SECRET), "the victim's documents were replaced");
    // and two plaintext sessions naming the same job and label share nothing
    let mut p1 = connect(port).await;
    plaintext_init(&mut p1, Some(4444), Some("4444")).await.unwrap();
    upload(&mut p1, "PLAIN-ONE", false).await.unwrap();
    let mut p2 = connect(port).await;
    plaintext_init(&mut p2, Some(4444), Some("4444")).await.unwrap();
    assert!(!found(&search(&mut p2).await, "PLAIN-ONE"), "a plaintext session reached another's documents");
    assert!(found(&search(&mut p1).await, "PLAIN-ONE"), "and the first still has its own");
}

/// Test 6: `stream_cancel` from another connection stops nothing; from the
/// owner's own connection it does.
#[tokio::test]
async fn only_the_owners_connection_can_cancel_the_owners_running_reply() {
    let (server, port) = serve(Vec::new()).await;
    let owner = Actor::new(OWNER);
    let stranger = Actor::new(STRANGER);
    let mut v = connect(port).await;
    encrypted_init(&mut v, &owner, OWNER, "1234", Some("1234")).await;
    let key = StateKey::for_signer(1234, &owner.address()).unwrap();
    let flag = {
        let store = server.session_store().read().await;
        store.get_session(key.as_str()).await.expect("owner's entry").turn_cancel.begin_turn()
    };
    let mut s = connect(port).await;
    encrypted_init(&mut s, &stranger, STRANGER, "5555", Some("1234")).await;
    send(&mut s, json!({"type": "stream_cancel", "session_id": "1234"})).await;
    let mut bare = connect(port).await;
    send(&mut bare, json!({"type": "stream_cancel", "session_id": "1234"})).await;
    // a round trip on each socket so the cancels were read
    let _ = search(&mut s).await;
    let _ = search(&mut bare).await;
    assert!(!flag.load(std::sync::atomic::Ordering::Acquire), "a stranger stopped the owner's reply");

    send(&mut v, json!({"type": "stream_cancel", "session_id": "1234"})).await;
    let _ = search(&mut v).await;
    assert!(flag.load(std::sync::atomic::Ordering::Acquire), "the owner could not stop their own reply");
}

/// Test 7: a stranger's connection closing does not cancel the owner's
/// loading token and removes none of the owner's state; a plaintext
/// connection's own state is gone after it closes.
#[tokio::test]
async fn a_close_touches_only_the_closing_connections_own_state() {
    let (server, port) = serve(Vec::new()).await;
    let owner = Actor::new(OWNER);
    let stranger = Actor::new(STRANGER);
    let mut v = connect(port).await;
    encrypted_init(&mut v, &owner, OWNER, "1234", Some("1234")).await;
    upload(&mut v, SECRET, false).await.unwrap();
    let key = StateKey::for_signer(1234, &owner.address()).unwrap();
    let token = server.session_store().read().await.get_session(key.as_str()).await.unwrap().cancel_token.clone();

    let mut s = connect(port).await;
    encrypted_init(&mut s, &stranger, STRANGER, "5555", Some("1234")).await;
    let mut p = connect(port).await;
    plaintext_init(&mut p, Some(1234), Some("1234")).await;
    upload(&mut p, "PLAINTEXT-OWN", false).await.unwrap();
    let before = server.session_store().read().await.get_all_sessions().await.len();
    drop(s);
    drop(p);
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    assert!(!token.is_cancelled(), "a stranger's close cancelled the owner's loading");
    assert!(found(&search(&mut v).await, SECRET));
    let ids: Vec<String> = server
        .session_store()
        .read()
        .await
        .get_all_sessions()
        .await
        .into_iter()
        .map(|s| s.id.clone())
        .collect();
    assert!(!ids.iter().any(|id| id.contains("@conn-")), "a closed connection's own state stayed: {ids:?}");
    assert_eq!(ids.len(), before - 1, "{ids:?}");
}

/// Test 8: the owner on a NEW connection with the same key finds history
/// and documents; the same owner in two connections shares them.
#[tokio::test]
async fn the_owner_finds_their_state_from_any_connection() {
    let (server, port) = serve(Vec::new()).await;
    let owner = Actor::new(OWNER);
    let mut a = connect(port).await;
    encrypted_init(&mut a, &owner, OWNER, "1234", Some("1234")).await;
    upload(&mut a, SECRET, false).await.unwrap();
    store_history(&server, &StateKey::for_signer(1234, &owner.address()).unwrap(), 4).await;

    let mut b = connect(port).await;
    let (ack, _) = encrypted_init(&mut b, &owner, OWNER, "1234", Some("1234")).await;
    assert_eq!(ack.unwrap()["history_messages_held"], 4);
    assert!(found(&search(&mut b).await, SECRET), "a second tab of the owner lost the documents");
    drop(a);
    drop(b);
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    let mut c = connect(port).await;
    let (ack, _) = encrypted_init(&mut c, &owner, OWNER, "1234", Some("1234")).await;
    assert_eq!(ack.unwrap()["history_messages_held"], 4, "a reconnect lost the history");
    assert!(found(&search(&mut c).await, SECRET), "a reconnect lost the documents");
}

/// Test 9: at a job's settlement every key of that job leaves the store, and
/// a key of another job stays.
#[tokio::test]
async fn a_settlement_removes_every_key_of_its_job_only() {
    let (server, port) = serve(Vec::new()).await;
    let owner = Actor::new(OWNER);
    let stranger = Actor::new(STRANGER);
    let mut a = connect(port).await;
    encrypted_init(&mut a, &owner, OWNER, "1234", Some("1234")).await;
    let mut b = connect(port).await;
    encrypted_init(&mut b, &stranger, STRANGER, "1234", Some("1234")).await;
    let mut c = connect(port).await;
    encrypted_init(&mut c, &owner, OWNER, "1235", Some("1235")).await;
    let mut d = connect(port).await;
    plaintext_init(&mut d, Some(1234), Some("1234")).await;
    let removed = fabstir_llm_node::api::session_history_release::release_job_history(
        server.session_store(),
        1234,
    )
    .await;
    assert_eq!(removed, 3, "every key of job 1234");
    let store = server.session_store().read().await;
    assert!(store.session_exists(StateKey::for_signer(1235, &owner.address()).unwrap().as_str()).await);
    assert!(!store.session_exists(StateKey::for_signer(1234, &owner.address()).unwrap().as_str()).await);
}

/// Test 10: an init that fails before the gate is answered with the id it
/// ATTEMPTED, on a connection that already holds another session.
#[tokio::test]
async fn a_failed_init_echoes_the_attempted_id() {
    let (_server, port) = serve(Vec::new()).await;
    let owner = Actor::new(OWNER);
    let mut ws = connect(port).await;
    let (ack, _) = encrypted_init(&mut ws, &owner, OWNER, "1234", Some("1234")).await;
    assert_eq!(ack.unwrap()["session_id"], "1234");
    send(&mut ws, encrypted_init_frame(&owner, "777", Some("777"), &[2u8; 32], true)).await;
    let err = wait_for(&mut ws, 5, is_init_answer).await.unwrap();
    assert_eq!(err["code"], "DECRYPTION_FAILED", "{err}");
    assert_eq!(err["session_id"], "777", "the SDK matches the answer by the attempted id: {err}");
    // and a frame with a bad payload shape, the same
    send(&mut ws, json!({"type": "encrypted_session_init", "id": "x", "session_id": "778"})).await;
    let err = wait_for(&mut ws, 5, is_init_answer).await.unwrap();
    assert_eq!(err["code"], "MISSING_PAYLOAD", "{err}");
    assert_eq!(err["session_id"], "778", "{err}");
}

/// Test 11: a passing init with no `session_id` gets its job number as its
/// label: the ack echoes it, and an encrypted frame naming no session is
/// decrypted with the key stored under it.
#[tokio::test]
async fn an_init_without_a_session_id_takes_its_job_number() {
    let (_server, port) = serve(Vec::new()).await;
    let owner = Actor::new(OWNER);
    let mut ws = connect(port).await;
    let (ack, key) = encrypted_init(&mut ws, &owner, OWNER, "4321", None).await;
    let ack = ack.unwrap();
    assert_eq!(ack["type"], "session_init_ack", "{ack}");
    assert_eq!(ack["session_id"], "4321", "{ack}");
    encrypted_message(&mut ws, &key, None, json!({"action": "transcode_result", "taskId": "t-none"})).await;
    let answer = next_json(&mut ws, 5).await.expect("answered");
    assert_ne!(answer["code"], "SESSION_KEY_NOT_FOUND", "{answer}");
    assert_ne!(answer["code"], "MISSING_SESSION_ID", "{answer}");
    assert_ne!(answer["code"], "DECRYPTION_FAILED", "{answer}");
}

/// Test 12: the label is not a job in the encrypted path. A connection whose
/// encrypted init named label `1234` with a job of its own (5555), then sent
/// a plaintext init with no job, sends an `encrypted_message` naming `1234`
/// after job 1234 was settled: it is NOT refused (the gate looks at 5555).
/// The twin: once 5555 is settled the same frame IS refused.
#[tokio::test]
async fn the_label_is_never_the_job_of_an_encrypted_frame() {
    let (server, port) = serve(Vec::new()).await;
    let stranger = Actor::new(STRANGER);
    let mut ws = connect(port).await;
    let (_, key) = encrypted_init(&mut ws, &stranger, STRANGER, "5555", Some("1234")).await;
    let ack = plaintext_init(&mut ws, None, None).await.unwrap();
    assert_eq!(ack["type"], "session_init_ack", "{ack}");
    server
        .settled_sessions()
        .announce(1234, fabstir_llm_node::api::session_settled::reason::EXPIRED);
    encrypted_message(&mut ws, &key, Some("1234"), json!({"prompt": "hello", "model": "m"})).await;
    let answer = wait_for(&mut ws, 5, |v| v["type"] == "error" || v["type"] == "stream_end").await;
    let answer = answer.unwrap_or(Value::Null);
    assert_ne!(answer["code"], "SESSION_SETTLED", "the label was read as job 1234: {answer}");

    server
        .settled_sessions()
        .announce(5555, fabstir_llm_node::api::session_settled::reason::EXPIRED);
    encrypted_message(&mut ws, &key, Some("1234"), json!({"prompt": "hello", "model": "m"})).await;
    let answer = wait_for(&mut ws, 5, |v| v["code"] == "SESSION_SETTLED").await;
    assert!(answer.is_some(), "a frame on a session whose own job is settled is refused");
}

/// Test 13: an encrypted init whose job does not parse gets a
/// connection-owned session: not visible to a second connection of the same
/// signer, and gone when it closes.
#[tokio::test]
async fn an_unparseable_job_gets_a_session_of_its_connection_only() {
    let (server, port) = serve(Vec::new()).await;
    let owner = Actor::new(OWNER);
    let mut a = connect(port).await;
    let (ack, _) = encrypted_init(&mut a, &owner, OWNER, "x", Some("lbl")).await;
    assert_eq!(ack.unwrap()["type"], "session_init_ack");
    upload(&mut a, SECRET, false).await.unwrap();
    assert!(found(&search(&mut a).await, SECRET), "the connection's own documents");
    let mut b = connect(port).await;
    encrypted_init(&mut b, &owner, OWNER, "x", Some("lbl")).await;
    assert!(!found(&search(&mut b).await, SECRET), "another connection of the same signer saw them");
    drop(a);
    tokio::time::sleep(std::time::Duration::from_millis(400)).await;
    let left: Vec<String> = server
        .session_store()
        .read()
        .await
        .get_all_sessions()
        .await
        .into_iter()
        .map(|s| s.id.clone())
        .collect();
    assert_eq!(left.len(), 1, "the closed connection's state stayed: {left:?}");
}

fn conn_owned(server_ids: &[String]) -> Vec<String> {
    server_ids.iter().filter(|id| id.contains("@conn-")).cloned().collect()
}

async fn ids(server: &fabstir_llm_node::api::server::ApiServer) -> Vec<String> {
    server
        .session_store()
        .read()
        .await
        .get_all_sessions()
        .await
        .into_iter()
        .map(|s| s.id.clone())
        .collect()
}

/// Test 7b: a connection whose last frame only fetched a stored result
/// (fetch-only: its close is not a completion owner and returns early) still
/// takes its own state with it.
#[tokio::test]
async fn a_fetch_only_connection_still_takes_its_own_state_with_it() {
    let (server, port) = serve(Vec::new()).await;
    let owner = Actor::new(OWNER);
    let mut ws = connect(port).await;
    // an encrypted session whose job does not parse (connection-owned, keyed)
    let (_, key) = encrypted_init(&mut ws, &owner, OWNER, "x", Some("a")).await;
    // a plaintext session on job 5: the connection's current one, no work yet
    let ack = plaintext_init(&mut ws, Some(5), Some("b")).await.unwrap();
    assert_eq!(ack["type"], "session_init_ack", "{ack}");
    assert_eq!(conn_owned(&ids(&server).await).len(), 2, "{:?}", ids(&server).await);
    // a result fetch only: the connection becomes fetch-only
    encrypted_message(&mut ws, &key, Some("a"), json!({"action": "transcode_result", "taskId": "t-none"})).await;
    let _ = next_json(&mut ws, 5).await;
    drop(ws);
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    let left = ids(&server).await;
    assert!(conn_owned(&left).is_empty(), "a fetch-only connection's own state stayed: {left:?}");
}

/// Test 14: a later init replaces this connection's plaintext session: that
/// state, reachable by nothing any more, goes at once.
#[tokio::test]
async fn a_replaced_plaintext_session_leaves_nothing_behind() {
    let (server, port) = serve(Vec::new()).await;
    let owner = Actor::new(OWNER);
    let mut ws = connect(port).await;
    plaintext_init(&mut ws, Some(5), Some("5")).await.unwrap();
    upload(&mut ws, "PLAINTEXT-OWN", false).await.unwrap();
    assert_eq!(conn_owned(&ids(&server).await).len(), 1);
    plaintext_init(&mut ws, Some(6), Some("6")).await.unwrap();
    assert_eq!(conn_owned(&ids(&server).await).len(), 1, "{:?}", ids(&server).await);
    encrypted_init(&mut ws, &owner, OWNER, "6", Some("6")).await;
    let left = ids(&server).await;
    assert!(conn_owned(&left).is_empty(), "{left:?}");
    assert!(!found(&search(&mut ws).await, "PLAINTEXT-OWN"));
}

/// Test 15 (review L1): a label reused on one connection, first by an
/// encrypted session whose job does not parse and then by one with a job,
/// leaves no connection-owned state behind; and such a sealed session and the
/// same connection's plaintext session with no job are two states.
#[tokio::test]
async fn a_reused_label_leaves_nothing_behind_and_sealed_and_plaintext_state_are_apart() {
    let (server, port) = serve(Vec::new()).await;
    let owner = Actor::new(OWNER);
    let mut ws = connect(port).await;
    encrypted_init(&mut ws, &owner, OWNER, "x", Some("L")).await;
    upload(&mut ws, SECRET, false).await.unwrap();
    assert_eq!(conn_owned(&ids(&server).await).len(), 1);
    let ack = plaintext_init(&mut ws, None, None).await.unwrap();
    assert_eq!(ack["type"], "session_init_ack", "{ack}");
    assert!(!found(&search(&mut ws).await, SECRET), "the plaintext session sees the sealed one's documents");
    assert_eq!(conn_owned(&ids(&server).await).len(), 2, "two states: {:?}", ids(&server).await);
    // the same label, now with a job of the owner's own: the sealed state is named by nothing
    encrypted_init(&mut ws, &owner, OWNER, "5", Some("L")).await;
    let left = conn_owned(&ids(&server).await);
    assert!(left.is_empty(), "a connection-owned state was orphaned: {left:?}");
}
