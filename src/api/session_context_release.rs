// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! When a kept session context is dropped (UKH1 U10, plan D22f).
//!
//! The engine keeps at most one llama context alive between the turns of one
//! chat session. It must not outlive that session, so it is dropped when:
//!
//! * the WebSocket closes ([`ConnectionReuseGuard`], on every exit path);
//! * the job is settled ([`run_settled_release`]);
//! * it has been idle too long, its connection has gone, or its job is
//!   settled ([`run_sweeper`], which also collects what a missed close or a
//!   lagged settle notice left behind);
//! * another owner asks, the model is unloaded, or the node stops (engine
//!   and `main`).
//!
//! On drop the context's cache buffers are cleared and the snapshot bytes and
//! token list zeroised; logits and compute buffers are freed, not zeroed.
//! Logs carry counts only.

use crate::api::session_settled::SettledSessions;
use crate::inference::session_reuse::{ReleaseWhich, ReuseOwner};
use crate::inference::LlmEngine;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::RwLock;
use tokio_util::sync::CancellationToken;

/// The slot the API server keeps its engine in.
pub type EngineSlot = Arc<RwLock<Option<Arc<LlmEngine>>>>;

/// How often the sweeper looks.
pub const SWEEP_INTERVAL: Duration = Duration::from_secs(10);

/// Bound on the release at an orderly stop, so it cannot hang the stop
/// behind a running generation.
pub const SHUTDOWN_RELEASE_BOUND: Duration = Duration::from_secs(2);

/// One WebSocket connection's liveness for session context reuse.
///
/// Created once per connection. Dropping it, on ANY exit from the
/// connection task (normal close, early return, panic, abort), first sets
/// the flag false, so a generation still running will not put its context
/// back, and then releases whatever is kept for the connection. The release
/// is a blocking call on a detached blocking task: it waits for a running
/// generation and never delays the connection's own close path.
pub struct ConnectionReuseGuard {
    alive: Arc<AtomicBool>,
    /// Set once this connection has been given a reuse owner. A connection
    /// that never chatted with reuse has nothing kept, so its close queues no
    /// release (a release waits for the models mutex on a blocking thread).
    used: Arc<AtomicBool>,
    conn_id: String,
    engine: EngineSlot,
}

impl ConnectionReuseGuard {
    pub fn new(engine: EngineSlot, conn_id: String) -> Self {
        Self {
            alive: Arc::new(AtomicBool::new(true)),
            used: Arc::new(AtomicBool::new(false)),
            conn_id,
            engine,
        }
    }

    /// The flag handed to the engine in each request's [`ReuseOwner`].
    pub fn alive(&self) -> Arc<AtomicBool> {
        self.alive.clone()
    }

    /// Record that a reuse owner was built for this connection.
    pub fn mark_used(&self) {
        self.used.store(true, Ordering::Release);
    }

    /// Whether a reuse owner was ever built for this connection.
    pub fn used(&self) -> bool {
        self.used.load(Ordering::Acquire)
    }
}

impl Drop for ConnectionReuseGuard {
    fn drop(&mut self) {
        // The flag first: from here on nothing new is kept for this
        // connection. Only then the release.
        self.alive.store(false, Ordering::Release);
        if !self.used.load(Ordering::Acquire) {
            return;
        }
        let engine = self.engine.clone();
        let conn_id = std::mem::take(&mut self.conn_id);
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move {
                let engine = engine.read().await.clone();
                if let Some(engine) = engine {
                    if engine.session_reuse_enabled() {
                        let _ = tokio::task::spawn_blocking(move || {
                            engine.release_session_contexts(ReleaseWhich::Conn(conn_id))
                        })
                        .await;
                    }
                }
            });
        }
        // With no runtime the sweeper's `!alive` rule collects it.
    }
}

/// Whether the sweeper drops a context kept for `owner`, unused for `idle`.
pub fn sweep_should_drop(
    owner: &ReuseOwner,
    idle: Duration,
    max_idle: Duration,
    settled: &SettledSessions,
) -> bool {
    idle >= max_idle
        || !owner.alive.load(Ordering::Acquire)
        || settled.reason_for(owner.job_id).is_some()
}

/// One sweep. Never waits on a running generation (a context in use is not
/// in its slot, and is checked again when it comes back).
pub fn sweep_once(engine: &LlmEngine, settled: &SettledSessions, max_idle: Duration) -> usize {
    engine.try_release_session_contexts_if(|owner, idle| {
        sweep_should_drop(owner, idle, max_idle, settled)
    })
}

/// The sweeper: every [`SWEEP_INTERVAL`] until cancelled.
pub async fn run_sweeper(
    engine: Arc<LlmEngine>,
    settled: Arc<SettledSessions>,
    max_idle: Duration,
    interval: Duration,
    cancel: CancellationToken,
) {
    let mut ticker = tokio::time::interval(interval);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            _ = cancel.cancelled() => return,
            _ = ticker.tick() => {
                sweep_once(&engine, &settled, max_idle);
            }
        }
    }
}

/// Drop the kept context of every job the node settles. A lagged receiver
/// has missed notices, so everything kept is dropped (fail safe).
pub async fn run_settled_release(
    engine: Arc<LlmEngine>,
    settled: Arc<SettledSessions>,
    cancel: CancellationToken,
) {
    let mut rx = settled.subscribe();
    loop {
        let which = tokio::select! {
            _ = cancel.cancelled() => return,
            got = rx.recv() => match got {
                Ok((job_id, _reason)) => ReleaseWhich::Job(job_id),
                Err(RecvError::Lagged(_)) => ReleaseWhich::All,
                Err(RecvError::Closed) => return,
            },
        };
        let engine = engine.clone();
        // Blocking: waits for a running generation of that job and then
        // drops what it kept. Detached, so later notices are not held up.
        tokio::task::spawn_blocking(move || engine.release_session_contexts(which));
    }
}

/// Drop every kept context at an orderly stop, bounded by
/// [`SHUTDOWN_RELEASE_BOUND`]. Returns how many went (0 on the bound).
pub async fn release_all_for_shutdown(engine: Arc<LlmEngine>) -> usize {
    // From here no finishing generation keeps its context (a turn that ends
    // during the connection drain would otherwise store one after this
    // release and leave it unwiped at exit).
    engine.stop_session_reuse();
    let task =
        tokio::task::spawn_blocking(move || engine.release_session_contexts(ReleaseWhich::All));
    match tokio::time::timeout(SHUTDOWN_RELEASE_BOUND, task).await {
        Ok(Ok(n)) => n,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn owner(job: u64, alive: bool) -> ReuseOwner {
        ReuseOwner::new("c", "s", job, &[1; 32], Arc::new(AtomicBool::new(alive)))
    }

    #[test]
    fn sweep_drops_on_idle_closed_connection_or_settled_job() {
        let settled = SettledSessions::new();
        let max = Duration::from_secs(600);
        let fresh = Duration::from_secs(5);
        assert!(!sweep_should_drop(&owner(1, true), fresh, max, &settled));
        // idle for the setting or longer
        assert!(sweep_should_drop(&owner(1, true), max, max, &settled));
        assert!(!sweep_should_drop(
            &owner(1, true),
            max - Duration::from_secs(1),
            max,
            &settled
        ));
        // the connection has gone
        assert!(sweep_should_drop(&owner(1, false), fresh, max, &settled));
        // the job is settled (another job's settlement does not count)
        settled.announce(2, crate::api::session_settled::reason::COMPLETION);
        assert!(!sweep_should_drop(&owner(1, true), fresh, max, &settled));
        assert!(sweep_should_drop(&owner(2, true), fresh, max, &settled));
    }

    #[test]
    fn guard_drop_sets_alive_false_without_a_runtime() {
        let slot: EngineSlot = Arc::new(RwLock::new(None));
        let guard = ConnectionReuseGuard::new(slot, "conn-1".into());
        let alive = guard.alive();
        assert!(alive.load(Ordering::Acquire));
        drop(guard);
        assert!(!alive.load(Ordering::Acquire));
    }

    #[test]
    fn guard_is_unused_until_marked() {
        let slot: EngineSlot = Arc::new(RwLock::new(None));
        let guard = ConnectionReuseGuard::new(slot, "conn-1".into());
        assert!(!guard.used());
        guard.mark_used();
        assert!(guard.used());
    }

    #[tokio::test]
    async fn guard_drop_sets_alive_false_on_a_panic_in_the_connection_task() {
        let slot: EngineSlot = Arc::new(RwLock::new(None));
        let guard = ConnectionReuseGuard::new(slot, "conn-1".into());
        let alive = guard.alive();
        let task = tokio::spawn(async move {
            let _guard = guard;
            panic!("connection task dies");
        });
        assert!(task.await.is_err());
        assert!(!alive.load(Ordering::Acquire));
    }
}
