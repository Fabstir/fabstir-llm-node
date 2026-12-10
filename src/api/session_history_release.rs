// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! A settled job's conversation leaves the node's memory (UKH1 U11, plan D23).
//!
//! The session store keeps each session's history, vectors and settings by
//! session id. Before 8.67.4 nothing removed an entry while the process ran,
//! and the store refused new sessions after its cap. New work on a settled
//! job is refused already, so nothing reads the entry again: it is removed
//!
//! * when the job is announced as settled ([`run_settled_history_release`]);
//! * by a sweep each minute ([`run_history_sweeper`]), which collects what a
//!   lagged notice missed and the empty entry an `encrypted_session_init` on
//!   an already settled session creates (that init is allowed, for fetching
//!   a dropped transcode's result).
//!
//! On every host, with no setting. An entry whose id names no job is never
//! touched (nothing ever settles it). Logs carry the job id and a count only.

use crate::api::session_scope::job_of_key;
use crate::api::session_settled::SettledSessions;
use crate::api::websocket::session_store::SessionStore;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::broadcast::Receiver;
use tokio::sync::RwLock;
use tokio_util::sync::CancellationToken;

/// The server's session store.
pub type SharedSessionStore = Arc<RwLock<SessionStore>>;

/// How often the sweep runs.
pub const HISTORY_SWEEP_INTERVAL: Duration = Duration::from_secs(60);

fn log_removed(job_id: u64, entries: usize) {
    if entries > 0 {
        tracing::info!(
            "[U11] job {}: settled, {} session store entr{} removed from memory",
            job_id,
            entries,
            if entries == 1 { "y" } else { "ies" }
        );
    }
}

/// Remove the store entries of one settled job. Returns how many went.
pub async fn release_job_history(store: &SharedSessionStore, job_id: u64) -> usize {
    let removed = store.read().await.remove_sessions_for_job(job_id).await;
    log_removed(job_id, removed);
    removed
}

/// Remove every entry whose job the node has settled. An entry whose id
/// names no job, or whose job is not settled, is left alone. Returns how
/// many went.
pub async fn sweep_settled_history(store: &SharedSessionStore, settled: &SettledSessions) -> usize {
    let per_job: Mutex<BTreeMap<u64, usize>> = Mutex::new(BTreeMap::new());
    let removed = store
        .read()
        .await
        .remove_sessions_where(|session_id| match job_of_key(session_id) {
            Some(job) if settled.reason_for(job).is_some() => {
                *per_job
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .entry(job)
                    .or_insert(0) += 1;
                true
            }
            _ => false,
        })
        .await;
    for (job, entries) in per_job.into_inner().unwrap_or_else(|p| p.into_inner()) {
        log_removed(job, entries);
    }
    removed
}

/// What one receive on the settled channel leads to. `None` ends the task.
/// A lagged receiver has missed notices, so the whole store is swept.
pub async fn handle_settled_notice(
    store: &SharedSessionStore,
    settled: &SettledSessions,
    got: Result<(u64, &'static str), RecvError>,
) -> Option<usize> {
    match got {
        Ok((job_id, _reason)) => Some(release_job_history(store, job_id).await),
        Err(RecvError::Lagged(_)) => Some(sweep_settled_history(store, settled).await),
        Err(RecvError::Closed) => None,
    }
}

/// The release loop over a receiver the caller subscribed.
pub async fn run_settled_history_release_on(
    store: SharedSessionStore,
    settled: Arc<SettledSessions>,
    mut rx: Receiver<(u64, &'static str)>,
    cancel: CancellationToken,
) {
    loop {
        let got = tokio::select! {
            _ = cancel.cancelled() => return,
            got = rx.recv() => got,
        };
        if handle_settled_notice(&store, &settled, got).await.is_none() {
            return;
        }
    }
}

/// Remove a job's store entries when the node settles it. Ends when the
/// channel closes or on cancel.
pub async fn run_settled_history_release(
    store: SharedSessionStore,
    settled: Arc<SettledSessions>,
    cancel: CancellationToken,
) {
    let rx = settled.subscribe();
    run_settled_history_release_on(store, settled, rx, cancel).await
}

/// The sweep, every `interval` (first at once) until cancelled.
pub async fn run_history_sweeper(
    store: SharedSessionStore,
    settled: Arc<SettledSessions>,
    interval: Duration,
    cancel: CancellationToken,
) {
    let mut ticker = tokio::time::interval(interval);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            _ = cancel.cancelled() => return,
            _ = ticker.tick() => {
                sweep_settled_history(&store, &settled).await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::session_settled::reason;
    use crate::api::websocket::session_store::SessionStoreConfig;
    use crate::job_processor::Message;

    fn new_store(max_sessions: usize) -> SharedSessionStore {
        Arc::new(RwLock::new(SessionStore::new(SessionStoreConfig {
            max_sessions,
            ..SessionStoreConfig::default()
        })))
    }


    /// SI1 (SI-D7): the store is keyed by state keys. A test id that is a
    /// number N names a signer's key of job N, `Nn` a connection's key of job
    /// N; anything else is kept as it is (it names no job).
    fn k(id: &str) -> String {
        if let Ok(n) = id.parse::<u64>() {
            format!("{n}@0x1111111111111111111111111111111111111111")
        } else if let Some(n) = id.strip_suffix('n').and_then(|n| n.parse::<u64>().ok()) {
            format!("{n}@conn-n")
        } else {
            id.to_string()
        }
    }

    /// A session with one stored message.
    async fn put(store: &SharedSessionStore, id: &str) {
        let id = &k(id);
        let mut s = store.write().await;
        s.create_session_with_id(id.to_string(), Default::default())
            .await
            .unwrap();
        s.update_session(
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

    async fn has(store: &SharedSessionStore, id: &str) -> bool {
        store.read().await.session_exists(&k(id)).await
    }

    /// Wait (bounded) until `id` has left the store.
    async fn leaves(store: &SharedSessionStore, id: &str) -> bool {
        for _ in 0..100 {
            if !has(store, id).await {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        false
    }

    #[tokio::test]
    async fn an_announced_job_loses_its_entries_and_no_other_does() {
        let store = new_store(1000);
        for id in ["77", "77n", "78", "7", "770", "chat-abc"] {
            put(&store, id).await;
        }
        let settled = Arc::new(SettledSessions::new());
        let cancel = CancellationToken::new();
        let rx = settled.subscribe();
        let task = tokio::spawn(run_settled_history_release_on(
            store.clone(),
            settled.clone(),
            rx,
            cancel.clone(),
        ));
        settled.announce(77, reason::COMPLETION);
        assert!(leaves(&store, "77").await);
        assert!(leaves(&store, "77n").await);
        for id in ["78", "7", "770", "chat-abc"] {
            assert!(has(&store, id).await, "{id} must stay");
        }
        cancel.cancel();
        task.await.unwrap();
        // cancelled: a later notice removes nothing
        settled.announce(78, reason::COMPLETION);
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(has(&store, "78").await);
    }

    #[tokio::test]
    async fn the_sweep_removes_only_entries_of_settled_jobs() {
        let store = new_store(1000);
        for id in ["41", "41n", "42", "43n", "chat-abc", "n", ""] {
            put(&store, id).await;
        }
        let settled = SettledSessions::new();
        // nothing settled: nothing goes
        assert_eq!(sweep_settled_history(&store, &settled).await, 0);
        // settled before anything subscribed
        settled.announce(41, reason::EXPIRED);
        settled.announce(43, reason::COMPLETION);
        assert_eq!(sweep_settled_history(&store, &settled).await, 3);
        for id in ["41", "41n", "43n"] {
            assert!(!has(&store, id).await, "{id} must go");
        }
        // an unsettled job's history and ids that name no job survive
        for id in ["42", "chat-abc", "n", ""] {
            assert!(has(&store, id).await, "{id} must stay");
        }
        let kept = store.read().await.get_session(&k("42")).await.unwrap();
        assert_eq!(kept.conversation_history().len(), 1);
        assert_eq!(sweep_settled_history(&store, &settled).await, 0);
    }

    #[tokio::test]
    async fn the_sweeper_task_collects_a_job_settled_before_it_started() {
        let store = new_store(1000);
        put(&store, "5").await;
        put(&store, "6").await;
        let settled = Arc::new(SettledSessions::new());
        settled.announce(5, reason::COMPLETION);
        let cancel = CancellationToken::new();
        let task = tokio::spawn(run_history_sweeper(
            store.clone(),
            settled.clone(),
            Duration::from_millis(50),
            cancel.clone(),
        ));
        assert!(leaves(&store, "5").await);
        assert!(has(&store, "6").await);
        // and it keeps sweeping
        settled.announce(6, reason::COMPLETION);
        assert!(leaves(&store, "6").await);
        cancel.cancel();
        task.await.unwrap();
    }

    #[tokio::test]
    async fn a_lagged_receiver_sweeps() {
        let store = new_store(1000);
        put(&store, "1").await;
        put(&store, "900").await;
        let settled = Arc::new(SettledSessions::new());
        let rx = settled.subscribe();
        // More notices than the channel holds before the task reads any:
        // job 1's own notice is among those lost.
        for job in 1..=300u64 {
            settled.announce(job, reason::COMPLETION);
        }
        let cancel = CancellationToken::new();
        let task = tokio::spawn(run_settled_history_release_on(
            store.clone(),
            settled.clone(),
            rx,
            cancel.clone(),
        ));
        assert!(leaves(&store, "1").await, "lagged: the sweep must run");
        assert!(has(&store, "900").await);
        cancel.cancel();
        task.await.unwrap();
    }

    #[tokio::test]
    async fn the_notice_handler_sweeps_on_lagged_and_ends_on_closed() {
        let store = new_store(1000);
        put(&store, "1").await;
        put(&store, "2").await;
        put(&store, "3").await;
        let settled = SettledSessions::new();
        settled.announce(1, reason::COMPLETION);
        assert_eq!(
            handle_settled_notice(&store, &settled, Err(RecvError::Lagged(9))).await,
            Some(1)
        );
        assert!(!has(&store, "1").await);
        // a notice removes that job only (even one the registry does not hold)
        assert_eq!(
            handle_settled_notice(&store, &settled, Ok((2, reason::COMPLETION))).await,
            Some(1)
        );
        assert!(!has(&store, "2").await);
        assert!(has(&store, "3").await);
        assert_eq!(
            handle_settled_notice(&store, &settled, Err(RecvError::Closed)).await,
            None
        );
    }

    #[tokio::test]
    async fn an_init_after_removal_gets_a_fresh_empty_entry_that_the_sweep_removes() {
        let store = new_store(1000);
        put(&store, "77").await;
        let settled = SettledSessions::new();
        settled.announce(77, reason::COMPLETION);
        assert_eq!(release_job_history(&store, 77).await, 1);
        // the init a result fetch makes on the settled session
        let created = store
            .write()
            .await
            .ensure_session_exists_with_chain(k("77"), Default::default(), 84532)
            .await
            .unwrap();
        assert!(created, "a fresh entry, not the old one");
        let fresh = store.read().await.get_session(&k("77")).await.unwrap();
        assert!(fresh.conversation_history().is_empty());
        assert_eq!(sweep_settled_history(&store, &settled).await, 1);
        assert!(!has(&store, "77").await);
    }

    #[tokio::test]
    async fn settlement_frees_a_slot_under_the_cap() {
        let cap = 1000;
        let store = new_store(cap);
        {
            let mut s = store.write().await;
            for job in 0..cap {
                s.create_session_with_id(k(&job.to_string()), Default::default())
                    .await
                    .unwrap();
            }
            assert!(s
                .ensure_session_exists_with_chain("5000".to_string(), Default::default(), 84532)
                .await
                .is_err());
            assert!(s
                .create_session_with_chain("5000".to_string(), Default::default(), 84532)
                .await
                .is_err());
        }
        let settled = SettledSessions::new();
        settled.announce(500, reason::COMPLETION);
        assert_eq!(
            handle_settled_notice(&store, &settled, Ok((500, reason::COMPLETION))).await,
            Some(1)
        );
        let mut s = store.write().await;
        assert_eq!(s.async_session_count().await, cap - 1);
        assert!(s
            .ensure_session_exists_with_chain("5000".to_string(), Default::default(), 84532)
            .await
            .unwrap());
        // full again
        assert!(s
            .ensure_session_exists_with_chain("5001".to_string(), Default::default(), 84532)
            .await
            .is_err());
    }
}
