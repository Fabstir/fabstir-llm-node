// Copyright (c) 2025 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! Completion keyed to the JOB, not the connection (SCI-C D15,
//! IMPLEMENTATION-SESSION-COMPLETION-INTEGRITY).
//!
//! Before this, a session was completed only when the per-connection read loop
//! exited, so a client that never hung up (session 1433) was never settled, and
//! closing one socket completed the session under work running on another.
//! `JobWork` records, per job, the live connections carrying it and the units
//! of work in flight. A `WorkGuard` holds one unit for as long as it runs and
//! releases it on every exit, panics included. When the last unit ends:
//!
//! - no live connection: the job is completed now (billed or not);
//! - live connections, every unit transcode, the last one billed: completion is
//!   scheduled after a grace period, and only runs if nothing new was accepted
//!   meanwhile. A job that carried any other work (chat, LTX, training) is never
//!   completed under its live connection.
//!
//! The completion itself goes through `CheckpointManager::complete_session_job`,
//! whose held latch makes every owner safe to call it.
//!
//! RG1 (plan `IMPLEMENTATION-RELOAD-GRACE.md`, D1 to D3): when the last
//! connection of a CARD CHAT closes without leaving on purpose, the close path
//! asks `hold_after_last_close`; a held job is completed by the close completer
//! (installed once with `install_close_grace`) when its grace ends, unless a
//! connection registers for it first (`connection_opened` cancels the wait).
//! The transcode grace above and its epoch are not touched by any of it.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

/// Starts settlement of a job; it must not block (it spawns).
pub type Completer = Arc<dyn Fn(u64) + Send + Sync>;

/// Why a new unit of work was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkRefusal {
    /// The job's completion has been decided; it takes no new work.
    Closing,
}

#[derive(Default)]
struct JobWorkEntry {
    count: u32,
    connections: HashSet<String>,
    other_work: bool,
    /// Some unit of work on the job has had its proof confirmed.
    billed: bool,
    epoch: u64,
    closing: bool,
    /// RG1 (plan D1): a chat frame passed the encrypted gate on this job.
    chat_frame: bool,
    /// RG1 (plan D1): a render, training run or transcode frame passed it.
    work_frame: bool,
    /// RG1 (plan D2): the close grace pending on this job, by its number.
    pending_grace: Option<u64>,
    /// The number of the last close grace armed on this job.
    graces_armed: u64,
}

/// What the disconnect path needs to know about a job.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JobState {
    pub work_in_flight: u32,
    pub other_connections: usize,
}

impl JobState {
    /// The close path's test: a closing connection completes the job only when
    /// no work is in flight and no other connection holds it. The
    /// `session_init_ack` counts are read through the same rule.
    pub fn completes_on_close(&self) -> bool {
        self.work_in_flight == 0 && self.other_connections == 0
    }
}

pub struct JobWork {
    jobs: Mutex<HashMap<u64, JobWorkEntry>>,
    completer: Completer,
    grace: Duration,
    /// RG1 (plan D2): the close completer and the close grace, installed once
    /// after construction. Empty: no job is ever held.
    close_grace: OnceLock<CloseGrace>,
}

impl JobWork {
    pub fn new(completer: Completer, grace: Duration) -> Arc<Self> {
        Arc::new(Self {
            jobs: Mutex::new(HashMap::new()),
            completer,
            grace,
            close_grace: OnceLock::new(),
        })
    }

    /// The grace period from `TRANSCODE_COMPLETE_GRACE_SECS` (default 60 s).
    pub fn grace_from_env() -> Duration {
        Duration::from_secs(
            std::env::var("TRANSCODE_COMPLETE_GRACE_SECS")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(60),
        )
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<u64, JobWorkEntry>> {
        self.jobs
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Connection `conn_id` now carries job `job_id`. RG1 (plan D2, "Cancel"):
    /// a pending close grace on the job is cancelled; the epoch is not touched.
    pub fn connection_opened(&self, job_id: u64, conn_id: &str) {
        let cancelled = {
            let mut jobs = self.lock();
            let entry = jobs.entry(job_id).or_default();
            entry.connections.insert(conn_id.to_string());
            entry.pending_grace.take().is_some()
        };
        if cancelled {
            tracing::info!(
                "[RG1] job {}: a connection joined during its close grace; the grace is cancelled and the session goes on",
                job_id
            );
        }
    }

    /// Connection `conn_id` no longer carries job `job_id` (closed, or re-inited
    /// onto another job). Returns what is left on the job.
    pub fn connection_closed(&self, job_id: u64, conn_id: &str) -> JobState {
        let mut jobs = self.lock();
        let entry = jobs.entry(job_id).or_default();
        entry.connections.remove(conn_id);
        JobState {
            work_in_flight: entry.count,
            other_connections: entry.connections.len(),
        }
    }

    /// What `connection_closed` would report for `conn_id`, without removing it
    /// and without creating an entry: the OTHER connections holding the job and
    /// its work in flight (the `session_init_ack` counts).
    pub fn state_excluding(&self, job_id: u64, conn_id: &str) -> JobState {
        match self.lock().get(&job_id) {
            Some(entry) => JobState {
                work_in_flight: entry.count,
                other_connections: entry
                    .connections
                    .iter()
                    .filter(|c| c.as_str() != conn_id)
                    .count(),
            },
            None => JobState {
                work_in_flight: 0,
                other_connections: 0,
            },
        }
    }

    /// Job `job_id` carried work that is not a transcode, so it is never
    /// completed by the transcode grace timer.
    pub fn note_other_work(&self, job_id: u64) {
        let mut jobs = self.lock();
        let entry = jobs.entry(job_id).or_default();
        entry.other_work = true;
        // A pending grace timer must not complete under this work.
        entry.epoch += 1;
    }

    /// A unit of work on job `job_id` has had its proof confirmed.
    pub fn mark_billed(&self, job_id: u64) {
        self.lock().entry(job_id).or_default().billed = true;
    }

    /// Units of work in flight on job `job_id` (for the expiry sweeper, D17).
    pub fn in_flight(&self, job_id: u64) -> u32 {
        self.lock().get(&job_id).map(|e| e.count).unwrap_or(0)
    }

    pub fn is_closing(&self, job_id: u64) -> bool {
        self.lock().get(&job_id).map(|e| e.closing).unwrap_or(false)
    }

    /// Begin one unit of transcode work on job `job_id`, refused once the job's
    /// completion has been decided.
    pub fn begin(self: &Arc<Self>, job_id: u64) -> Result<WorkGuard, WorkRefusal> {
        let mut jobs = self.lock();
        let entry = jobs.entry(job_id).or_default();
        if entry.closing {
            return Err(WorkRefusal::Closing);
        }
        entry.count += 1;
        entry.epoch += 1;
        Ok(WorkGuard {
            work: self.clone(),
            job_id,
        })
    }

    fn finish(self: &Arc<Self>, job_id: u64) {
        let action = {
            let mut jobs = self.lock();
            let entry = jobs.entry(job_id).or_default();
            entry.count = entry.count.saturating_sub(1);
            let action = finish_action(
                entry.count,
                entry.connections.len(),
                entry.other_work,
                entry.billed,
            );
            if action == Some(FinishAction::CompleteNow) {
                entry.closing = true;
            }
            action.map(|action| (action, entry.epoch))
        };
        match action {
            Some((FinishAction::CompleteNow, _)) => {
                tracing::info!(
                    "[SCI-C] job {}: last unit of work ended with no live connection; completing",
                    job_id
                );
                crate::monitoring::session_completion_metrics::SCI_C.completed_last_work();
                (self.completer)(job_id);
            }
            Some((FinishAction::CompleteAfterGrace, epoch)) => {
                tracing::info!(
                    "[SCI-C] job {}: transcode finished and billed; completing in {}s unless new work arrives",
                    job_id,
                    self.grace.as_secs()
                );
                let work = self.clone();
                let grace = self.grace;
                match tokio::runtime::Handle::try_current() {
                    Ok(runtime) => {
                        runtime.spawn(async move {
                            tokio::time::sleep(grace).await;
                            if work.close_if_idle(job_id, epoch) {
                                tracing::info!("[SCI-C] job {}: grace elapsed, completing", job_id);
                                crate::monitoring::session_completion_metrics::SCI_C.completed_grace();
                                (work.completer)(job_id);
                            }
                        });
                    }
                    Err(_) => tracing::warn!(
                        "[SCI-C] job {}: no runtime to arm the grace completion; the disconnect path stays the owner",
                        job_id
                    ),
                }
            }
            None => {}
        }
    }

    /// Complete job `job_id` now if nothing carries it any more (no work in
    /// flight, no live connection): the connection that carried it moved to
    /// another job. Returns whether completion started.
    pub fn complete_if_unowned(&self, job_id: u64) -> bool {
        {
            let mut jobs = self.lock();
            let entry = jobs.entry(job_id).or_default();
            if entry.count > 0 || !entry.connections.is_empty() || entry.closing {
                return false;
            }
            entry.closing = true;
        }
        tracing::info!(
            "[SCI-C] job {}: its connection moved to another job and nothing else carries it; completing",
            job_id
        );
        crate::monitoring::session_completion_metrics::SCI_C.completed_unowned();
        (self.completer)(job_id);
        true
    }

    /// The grace timer's atomic decision (D15d): close the job iff nothing is
    /// in flight and nothing was accepted since the timer was armed. Once
    /// closing, `begin` refuses new work.
    pub fn close_if_idle(&self, job_id: u64, armed_epoch: u64) -> bool {
        let mut jobs = self.lock();
        match jobs.get_mut(&job_id) {
            Some(entry)
                if entry.count == 0
                    && entry.epoch == armed_epoch
                    && !entry.closing
                    && !entry.other_work =>
            {
                entry.closing = true;
                true
            }
            _ => false,
        }
    }

    // ---- RG1 (plan D1 to D3): the close grace of a card chat. ----

    /// The close grace from `SESSION_CLOSE_GRACE_SECS` (plan D3).
    pub fn close_grace_from_env() -> Duration {
        close_grace_from(std::env::var("SESSION_CLOSE_GRACE_SECS").ok().as_deref())
    }

    /// Install the close completer and its grace, once, after construction
    /// (plan D2). A second call is ignored.
    pub fn install_close_grace(&self, completer: Completer, grace: Duration) {
        if self
            .close_grace
            .set(CloseGrace { completer, grace })
            .is_err()
        {
            tracing::warn!("[RG1] a close grace was already installed; the second is ignored");
        }
    }

    /// The installed close grace in seconds, 0 when none is installed or it is off.
    pub fn close_grace_secs(&self) -> u64 {
        self.close_grace
            .get()
            .map(|g| g.grace.as_secs())
            .unwrap_or(0)
    }

    /// RG1 (plan D1): record what a frame that passed the encrypted gate says
    /// about its job. The marks only ever switch on.
    pub fn note_frame(&self, job_id: u64, mark: FrameMark) {
        match mark {
            FrameMark::Chat => self.lock().entry(job_id).or_default().chat_frame = true,
            FrameMark::OtherWork => self.lock().entry(job_id).or_default().work_frame = true,
            FrameMark::Nothing => {}
        }
    }

    /// Whether a close grace is pending on job `job_id` (for the log and tests).
    pub fn in_close_grace(&self, job_id: u64) -> bool {
        self.lock()
            .get(&job_id)
            .is_some_and(|e| e.pending_grace.is_some())
    }

    /// RG1 (plan D2, "Arm"): the last connection of job `job_id` closed, it
    /// passed the vault gate and did not leave on purpose. One decision under
    /// the registry's lock: not held (the caller completes now, as before);
    /// taken (something arrived meanwhile and holds the job: its own end
    /// decides); or held (a timer completes it when the grace ends).
    pub fn hold_after_last_close(self: &Arc<Self>, job_id: u64) -> CloseHold {
        let Some(close) = self.close_grace.get() else {
            return CloseHold::No(NotHeld::Off);
        };
        if close.grace.is_zero() {
            return CloseHold::No(NotHeld::Off);
        }
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return CloseHold::No(NotHeld::NoRuntime);
        };
        let number = {
            let mut jobs = self.lock();
            let entry = jobs.entry(job_id).or_default();
            if entry.closing {
                return CloseHold::No(NotHeld::Closing);
            }
            if !entry.chat_frame || entry.work_frame {
                return CloseHold::No(NotHeld::NotAChat);
            }
            if entry.count > 0 || !entry.connections.is_empty() {
                return CloseHold::Taken;
            }
            entry.graces_armed += 1;
            entry.pending_grace = Some(entry.graces_armed);
            entry.graces_armed
        };
        let work = self.clone();
        let grace = close.grace;
        runtime.spawn(async move {
            tokio::time::sleep(grace).await;
            if work.close_grace_ends(job_id, number) {
                tracing::info!(
                    "[RG1] job {}: close grace of {}s ended with nobody back; settling the session",
                    job_id,
                    grace.as_secs()
                );
                if let Some(close) = work.close_grace.get() {
                    (close.completer)(job_id);
                }
            }
        });
        CloseHold::Held
    }

    /// RG1 (plan D2, "Fire"): the timer's decision. Completes only if the
    /// pending grace is still THIS one and the job is not closing (a job that
    /// `POST /v1/session-end` has taken is left to it). Clears the pending
    /// grace. Does NOT set `closing`, as the close path does not (plan N3).
    fn close_grace_ends(&self, job_id: u64, number: u64) -> bool {
        let mut jobs = self.lock();
        let Some(entry) = jobs.get_mut(&job_id) else {
            return false;
        };
        if entry.pending_grace != Some(number) {
            return false;
        }
        entry.pending_grace = None;
        if entry.closing {
            tracing::info!(
                "[RG1] job {}: close grace ended; its completion was already decided elsewhere",
                job_id
            );
            return false;
        }
        // Follows from the pending grace (every registration clears it, and
        // work begins only on a registered connection); checked again anyway.
        entry.count == 0 && entry.connections.is_empty()
    }
}

// ===== RG1 (plan D1 to D3): the close grace of a card chat. =====

/// The default close grace (plan P1): fifteen minutes.
pub const CLOSE_GRACE_DEFAULT_SECS: u64 = 900;
/// The ceiling (plan D3): a card chat with no proof for an hour can be timed
/// out on the chain by anyone, so the host never promises more.
pub const CLOSE_GRACE_MAX_SECS: u64 = 3_600;

/// What a frame that passed the encrypted gate says about its job (plan D1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameMark {
    /// A chat turn, a tool calling turn, a summary request, an image generation.
    Chat,
    /// A render (every VFX pass and relight included), a training run, a transcode.
    OtherWork,
    /// A fetch, a cancel, an action this host does not route.
    Nothing,
}

/// The cancels a frame may name by its inner `type` (or its `action`).
const CANCELS: [&str; 4] = [
    "stream_cancel",
    "ltx_cancel",
    "train_cancel",
    "transcode_cancel",
];

/// RG1 (plan D1): the mark of a frame at the encrypted gate, from its
/// `action`, its inner `type` and whether `enter_turn` admitted it. Chat is a
/// positive list; an action this host does not know marks nothing.
pub fn frame_mark(action: Option<&str>, inner_type: Option<&str>, admitted: bool) -> FrameMark {
    match action {
        Some("ltx_generate") | Some("train") | Some("transcode") => FrameMark::OtherWork,
        Some("image_generation") if admitted => FrameMark::Chat,
        None if admitted && !inner_type.is_some_and(|t| CANCELS.contains(&t)) => FrameMark::Chat,
        _ => FrameMark::Nothing,
    }
}

/// RG1 (plan D3): the close grace from the text of `SESSION_CLOSE_GRACE_SECS`.
/// Unset, blank or not a whole number: the default; 0: off; never above the
/// ceiling.
pub fn close_grace_from(value: Option<&str>) -> Duration {
    let secs = value
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(CLOSE_GRACE_DEFAULT_SECS);
    Duration::from_secs(secs.min(CLOSE_GRACE_MAX_SECS))
}

/// Why a closing connection's job is not held (plan D2, "No").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotHeld {
    /// No close grace installed, or a grace of zero.
    Off,
    /// No runtime to run the timer on.
    NoRuntime,
    /// The job's completion is already decided.
    Closing,
    /// Not a card chat by its marks: no chat frame, or a render, training run
    /// or transcode frame.
    NotAChat,
}

/// The answer of `hold_after_last_close` (plan D2, "Arm").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseHold {
    /// Not held: the caller completes the job now, as before RG1.
    No(NotHeld),
    /// A connection or a unit of work arrived meanwhile and holds the job:
    /// the caller does nothing, that holder's own end decides.
    Taken,
    /// Held: a timer completes the job when the grace ends, unless a
    /// connection registers for it first.
    Held,
}

/// The close completer and its grace, installed once after construction.
struct CloseGrace {
    completer: Completer,
    grace: Duration,
}

/// What happens when a unit of work ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FinishAction {
    CompleteNow,
    CompleteAfterGrace,
}

/// D15(c): the pure rule for the end of a unit of work.
pub fn finish_action(
    remaining: u32,
    connections: usize,
    other_work: bool,
    billed: bool,
) -> Option<FinishAction> {
    if remaining > 0 {
        return None;
    }
    if connections == 0 {
        return Some(FinishAction::CompleteNow);
    }
    if billed && !other_work {
        return Some(FinishAction::CompleteAfterGrace);
    }
    None
}

/// One unit of work in flight on a job. Dropping it, on any path, ends it.
pub struct WorkGuard {
    work: Arc<JobWork>,
    job_id: u64,
}

impl WorkGuard {
    /// The unit's proof has been confirmed. Recorded on the job, not the unit,
    /// so a later unit that fails cannot erase it: once the job's last unit
    /// ends under a live connection, it is completed after the grace period.
    pub fn mark_billed(&self) {
        self.work.mark_billed(self.job_id);
    }

    pub fn job_id(&self) -> u64 {
        self.job_id
    }
}

impl Drop for WorkGuard {
    fn drop(&mut self) {
        self.work.finish(self.job_id);
    }
}

/// A connection's registration on the job it carries. Dropping it, on any
/// path (a panic or an aborted handler included), deregisters the connection
/// so a dead connection never holds a job open.
pub struct ConnectionJob {
    work: Arc<JobWork>,
    conn_id: String,
    job_id: Option<u64>,
}

impl ConnectionJob {
    pub fn new(work: Arc<JobWork>, conn_id: String) -> Self {
        Self {
            work,
            conn_id,
            job_id: None,
        }
    }

    /// Point the registration at `job_id`. Returns the state left on the job
    /// the connection stopped carrying, if it changed.
    pub fn set(&mut self, job_id: Option<u64>) -> Option<(u64, JobState)> {
        if self.job_id == job_id {
            return None;
        }
        let left = self
            .job_id
            .take()
            .map(|old| (old, self.work.connection_closed(old, &self.conn_id)));
        if let Some(new) = job_id {
            self.work.connection_opened(new, &self.conn_id);
        }
        self.job_id = job_id;
        left
    }

    /// What a close of this connection would find on its job right now: the
    /// state excluding itself. Zeros when it carries no job (its close completes
    /// nothing).
    pub fn state(&self) -> JobState {
        match self.job_id {
            Some(job) => self.work.state_excluding(job, &self.conn_id),
            None => JobState {
                work_in_flight: 0,
                other_connections: 0,
            },
        }
    }

    /// Deregister now (the connection is closing). Returns what is left on the job.
    pub fn close(&mut self) -> Option<(u64, JobState)> {
        self.job_id
            .take()
            .map(|old| (old, self.work.connection_closed(old, &self.conn_id)))
    }
}

impl Drop for ConnectionJob {
    fn drop(&mut self) {
        self.close();
    }
}
