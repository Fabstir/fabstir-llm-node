// Copyright (c) 2025 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! Settled-session notices (node 8.63.0, feature `session-settled-notice`).
//!
//! The node settles sessions on its own: when a job's last connection closes,
//! after the transcode grace, at the end of an LTX clip or a training run, on
//! the expiry sweep, or when a chain read finds the session already ended. A
//! client still connected to the session had no way to know, so it could send
//! work the node would answer but never bill.
//!
//! Every node completion goes through `CheckpointManager::complete_session_job`,
//! which records the job here the moment completion is decided, and every
//! connection is subscribed. A connection carrying that job is then sent one
//! plaintext `session_settled` frame, and new work on the job is refused with
//! `SESSION_SETTLED`. `encrypted_session_init` itself is not refused, because a
//! client fetching a dropped transcode's result inits on a completed session;
//! the init succeeds and the notice follows it. The result fetch is never refused.
//!
//! In memory only: after a restart the node no longer knows which sessions it
//! settled, and the client's own chain read covers that.
//!
//! Turns in flight (node 8.74.0, plan CT1 D8): the same registry counts, per
//! job, the work a socket loop is running inline (a chat turn, a tool-calling
//! turn, an image generation). The settled map and the counts are ONE state
//! behind ONE lock, so a frame either finds the job settled at its gate or is
//! counted before the decision; a completion waits for the counts to fall to
//! zero (bounded) before its final proof, so a reply in progress is billed.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};
use tokio::sync::broadcast;

/// Why a session was settled, as sent in the frame's `reason`.
pub mod reason {
    pub const LAST_CONNECTION_CLOSED: &str = "last_connection_closed";
    pub const WORK_FINISHED: &str = "work_finished";
    pub const LTX_FINISHED: &str = "ltx_finished";
    pub const TRAINING_FINISHED: &str = "training_finished";
    pub const EXPIRED: &str = "expired";
    pub const SETTLED_ON_CHAIN: &str = "settled_on_chain";
    pub const COMPLETION: &str = "completion";
}

/// How many notices a slow connection may fall behind before it re-reads the
/// registry instead.
const CHANNEL_CAPACITY: usize = 256;

/// How often a completion looks again at a job's turns in flight.
pub const TURN_POLL: Duration = Duration::from_millis(250);
/// How long a completion waits for its job's turns in flight by default
/// (`SESSION_SETTLE_TURN_WAIT_SECS`).
pub const TURN_WAIT_DEFAULT_SECS: u64 = 900;

/// `SESSION_SETTLE_TURN_WAIT_SECS`, or the default when unset or not a number.
pub fn turn_wait_from_env() -> Duration {
    turn_wait_from(std::env::var("SESSION_SETTLE_TURN_WAIT_SECS").ok().as_deref())
}

/// The bound from a raw setting (testable without the environment).
pub fn turn_wait_from(raw: Option<&str>) -> Duration {
    Duration::from_secs(
        raw.and_then(|v| v.trim().parse::<u64>().ok())
            .unwrap_or(TURN_WAIT_DEFAULT_SECS),
    )
}

/// The registry's one state: why each settled job was settled, and how many
/// turns are in flight per job. Never two locks (plan CT1 D8).
#[derive(Default)]
struct State {
    jobs: HashMap<u64, &'static str>,
    turns: HashMap<u64, u32>,
}

fn lock(state: &Mutex<State>) -> std::sync::MutexGuard<'_, State> {
    state.lock().unwrap_or_else(|p| p.into_inner())
}

pub struct SettledSessions {
    state: Arc<Mutex<State>>,
    tx: broadcast::Sender<(u64, &'static str)>,
}

/// One turn in flight on a job. Dropping it, on any path (a panic or an
/// aborted task included), ends it.
#[must_use = "a turn is in flight only while its guard lives"]
pub struct TurnInFlight {
    state: Arc<Mutex<State>>,
    job_id: u64,
}

impl TurnInFlight {
    pub fn job_id(&self) -> u64 {
        self.job_id
    }
}

impl Drop for TurnInFlight {
    fn drop(&mut self) {
        let mut state = lock(&self.state);
        let left = match state.turns.get_mut(&self.job_id) {
            Some(count) => {
                *count = count.saturating_sub(1);
                *count
            }
            None => 0,
        };
        if left == 0 {
            state.turns.remove(&self.job_id);
        }
    }
}

impl Default for SettledSessions {
    fn default() -> Self {
        Self::new()
    }
}

impl SettledSessions {
    pub fn new() -> Self {
        let (tx, _) = broadcast::channel(CHANNEL_CAPACITY);
        Self {
            state: Arc::new(Mutex::new(State::default())),
            tx,
        }
    }

    /// The node has decided to settle `job_id`. The first reason recorded is
    /// kept; only the first announcement is broadcast.
    pub fn announce(&self, job_id: u64, why: &'static str) {
        let first = {
            let mut state = lock(&self.state);
            if state.jobs.contains_key(&job_id) {
                false
            } else {
                state.jobs.insert(job_id, why);
                true
            }
        };
        if first {
            tracing::info!(
                "[SCI-C] job {}: session settling ({}), notifying its connections",
                job_id,
                why
            );
            let _ = self.tx.send((job_id, why));
        }
    }

    /// Why `job_id` was settled, if the node has settled it.
    pub fn reason_for(&self, job_id: u64) -> Option<&'static str> {
        lock(&self.state).jobs.get(&job_id).copied()
    }

    /// A turn starts on `job_id` (plan CT1 D8). If the node has settled the job,
    /// the reason, and nothing is counted: the caller refuses the frame with
    /// `SESSION_SETTLED`. Otherwise the turn is counted, in the same step,
    /// until its guard is dropped.
    pub fn enter_turn(&self, job_id: u64) -> Result<TurnInFlight, &'static str> {
        {
            let mut state = lock(&self.state);
            if let Some(why) = state.jobs.get(&job_id) {
                return Err(*why);
            }
            *state.turns.entry(job_id).or_insert(0) += 1;
        }
        Ok(TurnInFlight {
            state: self.state.clone(),
            job_id,
        })
    }

    /// Turns in flight on `job_id` now.
    pub fn turns_in_flight(&self, job_id: u64) -> u32 {
        lock(&self.state).turns.get(&job_id).copied().unwrap_or(0)
    }

    /// How many jobs have an entry in the turn counts (an entry at zero is
    /// removed, so this is the jobs with a turn in flight).
    pub fn jobs_with_turns(&self) -> usize {
        lock(&self.state).turns.len()
    }

    /// Wait until `job_id` has no turn in flight, at most `bound`. `true`: none
    /// is left. A poll, as the wait for a proof submission is: no wake-up to lose.
    pub async fn turns_done(&self, job_id: u64, bound: Duration) -> bool {
        let deadline = tokio::time::Instant::now() + bound;
        loop {
            if self.turns_in_flight(job_id) == 0 {
                return true;
            }
            let now = tokio::time::Instant::now();
            if now >= deadline {
                return false;
            }
            tokio::time::sleep(TURN_POLL.min(deadline - now)).await;
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<(u64, &'static str)> {
        self.tx.subscribe()
    }
}

/// Does an encrypted frame with this `action` count as a turn in flight (plan
/// CT1 D9)? Read from the decrypted `action` ALONE (a frame with no action runs
/// as a chat turn whatever its `type` says). Every action that starts work and
/// that the socket loop runs inline, completing nothing itself: no action (a
/// chat or tool-calling turn), `image_generation`, and any action the loop does
/// not route, which falls through to the chat turn. NOT a training run or an
/// LTX clip: each holds its loop iteration for the whole run and owns its own
/// completion (a training run completes its session from inside that
/// iteration, so a turn counted for it would wait on itself). NOT the frames
/// that start no work or are refused by their own gate (a transcode, its
/// result fetch, the cancels).
pub fn encrypted_action_is_turn(action: Option<&str>) -> bool {
    refused_when_settled("encrypted_message", action)
        && !matches!(action, Some("train") | Some("ltx_generate"))
}

/// The job a request bills: its own `job_id`, else its session id (the SDK
/// sends `"139n"`, so a trailing `n` is stripped). The inference cores derive
/// it with this rule, and the settled gates check the same job (8.63.1).
pub fn request_job(job_id: Option<u64>, session_id: Option<&str>) -> Option<u64> {
    job_id.or_else(|| session_id.and_then(|sid| sid.trim_end_matches('n').parse::<u64>().ok()))
}

/// The refusal body of `POST /v1/inference`, sent with HTTP 409 (8.63.1).
pub fn refused_body(job_id: u64) -> Value {
    json!({
        "error": "SESSION_SETTLED",
        "code": "SESSION_SETTLED",
        "job_id": job_id.to_string(),
        "message": format!("session {job_id} has been settled; open a new session for new work"),
    })
}

/// The plaintext notice. It carries no secret.
pub fn settled_frame(session_id: Option<&str>, job_id: u64, why: &str) -> Value {
    json!({
        "type": "session_settled",
        "session_id": session_id.unwrap_or("unknown"),
        "job_id": job_id.to_string(),
        "reason": why,
    })
}

/// The refusal sent for new work on a settled session.
pub fn refused_frame(session_id: Option<&str>, msg_id: Option<&Value>, job_id: u64) -> Value {
    let mut frame = json!({
        "type": "error",
        "code": "SESSION_SETTLED",
        "session_id": session_id.unwrap_or("unknown"),
        "message": format!("session {job_id} has been settled; open a new session for new work"),
    });
    if let Some(id) = msg_id {
        frame["id"] = id.clone();
    }
    frame
}

/// Does this frame start new work, and so get refused on a settled session?
/// `frame_type` is the outer frame's `type`; `action` the decrypted action of an
/// `encrypted_message` (`None` for a prompt). Inits, cancels, the result fetch and
/// anything else that starts no work pass; a transcode is refused by its own
/// accept gate instead.
pub fn refused_when_settled(frame_type: &str, action: Option<&str>) -> bool {
    match frame_type {
        "prompt" | "inference" | "uploadVectors" | "searchVectors" | "searchRequest" => true,
        // A transcode keeps the encrypted SESSION_SETTLED it has had since
        // 8.62.0, sent by its own accept gate.
        "encrypted_message" => !matches!(
            action,
            Some("transcode")
                | Some("transcode_result")
                | Some("transcode_cancel")
                | Some("ltx_cancel")
                | Some("train_cancel")
        ),
        _ => false,
    }
}
