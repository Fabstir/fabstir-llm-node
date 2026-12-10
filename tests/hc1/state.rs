// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! HC1.2: the summary on the session (plan D2). A summary stands for stored
//! messages `[0..covers)`; it must go when any of them goes, and a summary
//! written while messages were being removed must never be stored.

use fabstir_llm_node::api::history_compaction::HistorySummary;
use fabstir_llm_node::api::server::ApiServer;
use fabstir_llm_node::api::websocket::session::WebSocketSession;
use fabstir_llm_node::job_processor::Message;

fn message(i: usize) -> Message {
    Message {
        role: if i % 2 == 0 { "user" } else { "assistant" }.into(),
        content: format!("message {i}"),
        timestamp: None,
    }
}

fn session_with(messages: usize, covers: usize) -> WebSocketSession {
    let mut session = WebSocketSession::new("s");
    for i in 0..messages {
        session.add_message(message(i)).unwrap();
    }
    session.history_summary = Some(HistorySummary::written(covers, "the summary".into()));
    session
}

#[test]
fn truncate_below_covers_drops_the_summary() {
    let mut session = session_with(10, 6);
    assert_eq!(session.truncate_history(5), 5);
    assert_eq!(session.history_summary, None);
}

#[test]
fn truncate_at_or_above_covers_keeps_it() {
    let mut session = session_with(10, 6);
    session.truncate_history(6);
    assert!(
        session.history_summary.is_some(),
        "all six covered messages are still there"
    );
    let mut session = session_with(10, 6);
    session.truncate_history(8);
    assert_eq!(session.history_summary.as_ref().unwrap().covers, 6);
}

#[test]
fn every_cut_raises_the_epoch_and_a_cut_of_nothing_does_not() {
    let mut session = session_with(10, 6);
    let before = session.history_epoch;
    assert_eq!(session.truncate_history(10), 0);
    assert_eq!(session.history_epoch, before, "nothing was removed");
    session.truncate_history(8);
    assert_ne!(session.history_epoch, before);
}

#[test]
fn no_two_sessions_share_an_epoch() {
    // a session rebuilt under the same id must not accept a summary written
    // for the one before it
    let a = WebSocketSession::new("same-id");
    let b = WebSocketSession::new("same-id");
    assert_ne!(a.history_epoch, b.history_epoch);
    assert_eq!(
        a.clone().history_epoch,
        a.history_epoch,
        "a clone is the same conversation"
    );
}

#[test]
fn clear_drops_the_summary() {
    let mut session = session_with(10, 6);
    let before = session.history_epoch;
    session.clear();
    assert_eq!(session.history_summary, None);
    assert_ne!(session.history_epoch, before);
}

async fn server_with(id: &str, messages: usize) -> ApiServer {
    let server = ApiServer::new_for_test();
    {
        let mut store = server.session_store().write().await;
        store
            .create_session_with_id(id.to_string(), Default::default())
            .await
            .unwrap();
        for i in 0..messages {
            store.update_session(id, message(i)).await.unwrap();
        }
    }
    server
}

fn summary(covers: usize) -> HistorySummary {
    HistorySummary::written(covers, "written".into())
}

async fn epoch(server: &ApiServer, id: &str) -> u64 {
    let store = server.session_store().read().await;
    store.history_summary_state(id).await.unwrap().0
}

async fn stored(server: &ApiServer, id: &str) -> Option<HistorySummary> {
    let store = server.session_store().read().await;
    store.get_session(id).await.and_then(|s| s.history_summary)
}

#[tokio::test]
async fn a_summary_is_written_back_when_nothing_was_removed() {
    let server = server_with("a", 10).await;
    let epoch = epoch(&server, "a").await;
    let store = server.session_store().read().await;
    assert!(store.set_history_summary("a", epoch, summary(6)).await);
    drop(store);
    assert_eq!(stored(&server, "a").await, Some(summary(6)));
    // messages added meanwhile do not matter: the covered ones are unchanged
    server
        .session_store()
        .write()
        .await
        .update_session("a", message(10))
        .await
        .unwrap();
    let store = server.session_store().read().await;
    assert!(store.set_history_summary("a", epoch, summary(8)).await);
}

#[tokio::test]
async fn a_write_back_after_a_cut_is_refused() {
    let server = server_with("a", 10).await;
    let epoch_read = epoch(&server, "a").await;
    // the client goes back while the summary is being written, then the chat
    // grows again past the old length with DIFFERENT messages
    {
        let store = server.session_store().read().await;
        assert_eq!(store.truncate_session_history("a", 2).await, 8);
    }
    {
        let mut store = server.session_store().write().await;
        for i in 100..110 {
            store.update_session("a", message(i)).await.unwrap();
        }
    }
    let store = server.session_store().read().await;
    assert!(
        !store.set_history_summary("a", epoch_read, summary(6)).await,
        "the summary describes messages that are no longer stored"
    );
    drop(store);
    assert_eq!(stored(&server, "a").await, None);
}

#[tokio::test]
async fn a_write_back_to_a_removed_session_is_refused() {
    let server = server_with("a", 10).await;
    let epoch_read = epoch(&server, "a").await;
    server
        .session_store()
        .write()
        .await
        .destroy_session("a")
        .await;
    {
        let store = server.session_store().read().await;
        assert!(!store.set_history_summary("a", epoch_read, summary(6)).await);
        assert!(
            !store
                .set_history_summary("never-existed", epoch_read, summary(6))
                .await
        );
    }
    // the same id again, with as many messages: still not the conversation
    // the summary was written for
    {
        let mut store = server.session_store().write().await;
        store
            .create_session_with_id("a".to_string(), Default::default())
            .await
            .unwrap();
        for i in 50..60 {
            store.update_session("a", message(i)).await.unwrap();
        }
    }
    let store = server.session_store().read().await;
    assert!(!store.set_history_summary("a", epoch_read, summary(6)).await);
}

#[tokio::test]
async fn a_summary_never_covers_more_than_is_stored() {
    let server = server_with("a", 4).await;
    let epoch = epoch(&server, "a").await;
    let store = server.session_store().read().await;
    assert!(!store.set_history_summary("a", epoch, summary(6)).await);
}

#[tokio::test]
async fn settlement_removes_the_summary_with_the_session() {
    // SI1 (SI-D7): settlement finds the entry by its key's job
    let k77 = fabstir_llm_node::api::session_scope::StateKey::for_test(Some(77), "c");
    let id = k77.as_str();
    let server = server_with(id, 10).await;
    {
        let epoch = epoch(&server, id).await;
        let store = server.session_store().read().await;
        assert!(store.set_history_summary(id, epoch, summary(6)).await);
    }
    // the removal a settlement performs (plan D23 of UKH1): the whole entry
    let removed = server
        .session_store()
        .read()
        .await
        .remove_sessions_for_job(77)
        .await;
    assert_eq!(removed, 1);
    assert_eq!(stored(&server, id).await, None);
    assert!(server.shutdown().await);
}

#[tokio::test]
async fn a_turns_own_cut_gives_it_the_state_after_the_cut() {
    let server = server_with("a", 10).await;
    let read = epoch(&server, "a").await;
    {
        let store = server.session_store().read().await;
        assert!(store.set_history_summary("a", read, summary(4)).await);
    }
    let store = server.session_store().read().await;
    let (dropped, state) = store.truncate_session_history_checked("a", 6, read).await;
    assert_eq!(dropped, 4);
    let (after, kept) = state.expect("nobody else touched the session");
    assert_ne!(after, read, "the cut gave the session a new epoch");
    assert_eq!(
        kept,
        Some(summary(4)),
        "four covered messages are all still there"
    );
    // and a summary written by this turn is accepted under the new epoch
    assert!(store.set_history_summary("a", after, summary(6)).await);
}

#[tokio::test]
async fn a_turn_that_read_a_conversation_since_cut_by_another_gets_no_state() {
    let server = server_with("a", 10).await;
    let read = epoch(&server, "a").await;
    // another connection goes back and the chat grows again, differently
    {
        let store = server.session_store().read().await;
        store.truncate_session_history("a", 4).await;
    }
    {
        let mut store = server.session_store().write().await;
        for i in 100..108 {
            store.update_session("a", message(i)).await.unwrap();
        }
    }
    let store = server.session_store().read().await;
    let (dropped, state) = store.truncate_session_history_checked("a", 8, read).await;
    assert_eq!(dropped, 4, "the cut itself is made as before");
    assert_eq!(
        state, None,
        "but this turn must not plan a summary from what it read"
    );
    let (_, none) = store
        .truncate_session_history_checked("gone", 1, read)
        .await;
    assert_eq!(none, None);
}
