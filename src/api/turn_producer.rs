// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1

//! The producers of a chat turn's frames (plan CC1): the two loops that turn the
//! engine's token stream into frames for a socket, and that count each frame
//! for the bill and the proof.
//!
//! The rule (plan CC1 D1): a frame is counted when the consumer has WRITTEN it
//! to the client, never before. Every frame that carries tokens goes out with a
//! receipt ([`FrameReceipt`]); the producer waits for it and only then counts
//! the frame. A receipt that is dropped unconfirmed means "not sent": nothing is
//! counted for that frame, the turn stops, and its end-of-turn steps run with
//! exactly what was confirmed. So on a cancelled turn what was sent, what is
//! stored and what is billed end at the same frame.

use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures::{Stream, StreamExt};
use tokio::sync::{mpsc, oneshot};
use tracing::{error, info, warn};

use crate::api::streaming::{FrameReceipt, StreamingResponse};
use crate::api::token_tracker::TokenTracker;
use crate::api::tool_calling::serve::ParserHandle;
use crate::api::tool_calling::turn::End;
use crate::contracts::checkpoint_manager::{CheckpointManager, Reservation, Reserve};
use crate::inference::engine::{InferenceResult, TokenInfo};

/// How long a consumer waits for its producer to finish counting (plan D1a).
pub const COUNTED_WAIT: Duration = Duration::from_secs(5);

/// DX1 (plan D3): the deposit's answer for the one frame a producer is about
/// to send.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameGrant {
    /// The frame's token can be claimed: send it.
    Granted,
    /// The deposit is used up: the reply stops here and says so.
    UsedUp,
    /// The job is no longer tracked (a settlement removed it while the turn
    /// ran): the reply stops; the settled notice is what tells the client.
    Gone,
}

/// What a turn is counted with. One real version ([`JobBilling`]); tests record.
pub trait TurnBilling: Send + Sync + 'static {
    /// Before the first frame goes out: whatever the counting needs that may
    /// take time (the chain read of a job's first count), so that a frame's own
    /// count never waits.
    fn prepare(&self) -> impl std::future::Future<Output = ()> + Send;
    /// DX1 (plan D3): before each frame, ask the deposit for its one token.
    /// A billing with no ledger grants, so a turn runs as it did before.
    fn reserve(&self) -> impl std::future::Future<Output = FrameGrant> + Send {
        async { FrameGrant::Granted }
    }
    /// One frame was written to the client: the proof's response text, then the count.
    fn frame_sent(&self, text: &str, tokens: u32) -> impl std::future::Future<Output = ()> + Send;
    /// DX1 (plan D3): the frame that was granted was NOT written, so its
    /// token goes back to the deposit.
    fn not_sent(&self) -> impl std::future::Future<Output = ()> + Send {
        async {}
    }
    /// DX1 (plan D3): the reply is stopped by the deposit, so the engine must
    /// stop generating before the end-of-turn steps run.
    fn stop_engine(&self) {}
    /// The reply has ended (or was cut off): the response hash, then the checkpoint.
    fn turn_ended(&self) -> impl std::future::Future<Output = ()> + Send;
    /// The assistant's text for the session's encrypted recovery record.
    fn assistant_message(&self, text: &str) -> impl std::future::Future<Output = ()> + Send;
    /// The job, for the completion line of the log.
    fn job(&self) -> Option<u64> {
        None
    }
}

/// The node's billing of a job: the checkpoint manager when the host has one,
/// else the plain token tracker. The calls and their order are those the
/// producers made themselves up to 8.71.0.
pub struct JobBilling {
    pub job_id: Option<u64>,
    /// The session's wire label: the plain token tracker's log label only.
    pub label: Option<String>,
    /// SI1 (SI-D5): the caller's own (a signer's) state key: the key handed
    /// to the job's tracker and the conversation backup. `None` on REST and
    /// the plaintext path.
    pub state_key: Option<crate::api::session_scope::StateKey>,
    pub checkpoint_manager: Option<Arc<CheckpointManager>>,
    pub token_tracker: Arc<TokenTracker>,
    /// The session's proofInterval, read ahead by `prepare` when this turn's
    /// first count will create the job's tracker (see `proof_interval_ahead`).
    pub proof_interval: std::sync::OnceLock<u64>,
    /// DX1 (plan D3): this turn's OWN cancel flag (one per turn since CC1), so
    /// that a deposit stop can stop the engine.
    pub cancel_flag: Option<Arc<AtomicBool>>,
    /// DX1 (plan D3): the one reservation a producer has out: the token of
    /// the frame being sent. Dropped with the billing, which gives it back.
    pub reservation: Mutex<Option<Reservation>>,
}

impl JobBilling {
    fn take_reservation(&self) -> Option<Reservation> {
        self.reservation
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
    }
}

impl TurnBilling for JobBilling {
    async fn prepare(&self) {
        if let (Some(jid), Some(cm)) = (self.job_id, self.checkpoint_manager.as_ref()) {
            if let Some(interval) = cm.proof_interval_ahead(jid).await {
                let _ = self.proof_interval.set(interval);
            }
        }
    }

    async fn reserve(&self) -> FrameGrant {
        // No job, or a host with no checkpoint manager: no ledger, as before.
        let (Some(jid), Some(cm)) = (self.job_id, self.checkpoint_manager.as_ref()) else {
            return FrameGrant::Granted;
        };
        match cm.reserve(jid, 1).await {
            Reserve::Granted(held) => {
                *self.reservation.lock().unwrap_or_else(|e| e.into_inner()) = Some(held);
                FrameGrant::Granted
            }
            Reserve::UsedUp => FrameGrant::UsedUp,
            Reserve::Gone => FrameGrant::Gone,
        }
    }

    async fn frame_sent(&self, text: &str, tokens: u32) {
        let Some(jid) = self.job_id else { return };
        match self.checkpoint_manager.as_ref() {
            Some(cm) => {
                cm.append_response(jid, text).await;
                let _ = cm
                    .track_tokens_ahead(
                        jid,
                        u64::from(tokens),
                        self.state_key.clone(),
                        self.proof_interval.get().copied(),
                    )
                    .await;
                // Counted first, released second: in between the token is
                // taken off the room twice, which errs on the cautious side.
                if let Some(mut held) = self.take_reservation() {
                    held.release(u64::from(tokens));
                }
            }
            None => {
                self.token_tracker
                    .track_tokens(Some(jid), tokens as usize, self.label.clone())
                    .await;
            }
        }
    }

    async fn not_sent(&self) {
        // Dropping the reservation gives its token back.
        drop(self.take_reservation());
    }

    fn stop_engine(&self) {
        // The flag is this turn's own, so setting it here cannot stop a later
        // turn (the reason CC1 once kept every set in the consumer).
        if let Some(flag) = self.cancel_flag.as_ref() {
            flag.store(true, std::sync::atomic::Ordering::Release);
        }
    }

    async fn turn_ended(&self) {
        let Some(jid) = self.job_id else { return };
        match self.checkpoint_manager.as_ref() {
            Some(cm) => {
                let _ = cm.finalize_response_hash(jid).await;
                let _ = cm.force_checkpoint(jid).await;
                // No clean-up here: the session goes on across prompts.
            }
            None => self.token_tracker.force_checkpoint(jid).await,
        }
    }

    async fn assistant_message(&self, text: &str) {
        if let (Some(state_key), Some(cm)) =
            (self.state_key.as_ref(), self.checkpoint_manager.as_ref())
        {
            cm.track_conversation_message(state_key, "assistant", text, false)
                .await;
        }
    }

    fn job(&self) -> Option<u64> {
        self.job_id
    }
}

/// A turn's frames as a consumer reads them, with the producer's "counted" signal.
pub struct TurnFrames {
    frames: mpsc::Receiver<StreamingResponse>,
    counted: Option<oneshot::Receiver<()>>,
}

impl TurnFrames {
    pub fn new(frames: mpsc::Receiver<StreamingResponse>, counted: oneshot::Receiver<()>) -> Self {
        TurnFrames {
            frames,
            counted: Some(counted),
        }
    }

    /// The next frame. A frame that carries a receipt must be confirmed after it
    /// was written, or dropped if it was not.
    pub async fn recv(&mut self) -> Option<StreamingResponse> {
        self.frames.recv().await
    }

    /// The next frame, confirmed as written at once: for a reader that has no
    /// socket to write to (tests, and nothing else).
    pub async fn recv_as_written(&mut self) -> Option<StreamingResponse> {
        let frame = self.frames.recv().await?;
        if let Some(receipt) = frame.receipt.as_ref() {
            receipt.confirm();
        }
        Some(frame)
    }

    /// The consumer has stopped reading, for whatever reason (plan D1a). Frames
    /// still queued are dropped, which releases their receipts unconfirmed, so
    /// the producer is never left waiting; then the consumer waits, with a bound,
    /// until the producer has counted the turn, so that the session cannot be
    /// settled between a frame's confirmation and its counting.
    pub async fn settle(&mut self) {
        // After `close`, `recv` gives what was queued (and a send that was
        // already under way) and then `None`: nothing can arrive after that.
        self.frames.close();
        while self.frames.recv().await.is_some() {}
        if let Some(counted) = self.counted.take() {
            if tokio::time::timeout(COUNTED_WAIT, counted).await.is_err() {
                warn!("a turn's producer had not finished counting after {COUNTED_WAIT:?}");
            }
        }
    }
}

fn frame(
    text: String,
    tokens: u32,
    finish_reason: Option<&str>,
    chain_id: Option<u64>,
) -> StreamingResponse {
    StreamingResponse {
        content: text,
        tokens,
        finish_reason: finish_reason.map(str::to_string),
        chain_id,
        chain_name: None,
        native_token: None,
        parsed: None,
        message: None,
        receipt: None,
        deposit_stop: false,
    }
}

/// DX1 (plan D3): ask the deposit for the next frame's token. `None`: granted.
/// `Some(marked)`: the reply stops here; the engine has been told to stop,
/// and `marked` says whether the last frame carries the deposit mark (not when
/// the job is gone: the settled notice tells the client).
async fn deposit_stop_before_frame<B: TurnBilling>(billing: &B) -> Option<bool> {
    let marked = match billing.reserve().await {
        FrameGrant::Granted => return None,
        FrameGrant::UsedUp => true,
        FrameGrant::Gone => false,
    };
    billing.stop_engine();
    if let Some(jid) = billing.job() {
        info!(
            "[DX1] job {}: reply stopped, {}",
            jid,
            if marked {
                "the deposit is used up"
            } else {
                "the job is no longer tracked"
            }
        );
    }
    Some(marked)
}

/// Send one frame that carries tokens, wait for its receipt, and count it.
/// `false`: the frame was not written (the consumer stopped or its write
/// failed) and nothing was counted for it.
async fn send_and_count<B: TurnBilling>(
    tx: &mpsc::Sender<StreamingResponse>,
    mut frame: StreamingResponse,
    billing: &B,
) -> bool {
    let (receipt, written) = FrameReceipt::pending();
    frame.receipt = Some(receipt);
    let (text, tokens) = (frame.content.clone(), frame.tokens);
    if tx.send(frame).await.is_err() || written.await.is_err() {
        billing.not_sent().await;
        return false;
    }
    billing.frame_sent(&text, tokens).await;
    true
}

/// The `prompt` path's producer.
pub async fn run_prompt_producer<S, B>(
    token_stream: S,
    tx: mpsc::Sender<StreamingResponse>,
    billing: B,
    chain_id: Option<u64>,
    counted: oneshot::Sender<()>,
) where
    S: Stream<Item = anyhow::Result<TokenInfo>> + Send,
    B: TurnBilling,
{
    futures::pin_mut!(token_stream);
    billing.prepare().await;
    // What was SENT: the text of the confirmed frames (the recovery record).
    let mut sent_text = String::new();
    let mut total_tokens = 0u64;
    let mut got_any_tokens = false;
    // DX1 (plan D3): the last frame of a reply cut by the deposit is marked.
    let mut deposit_stop = false;

    while let Some(token_result) = token_stream.next().await {
        match token_result {
            Ok(token_info) => {
                got_any_tokens = true;
                total_tokens += 1;
                // Skip empty tokens except for the first one
                if token_info.text.is_empty() && total_tokens > 1 {
                    continue;
                }
                // DX1 (plan D3): a frame goes out only if its token can be
                // claimed. If not, the reply ends here, with what was sent.
                if let Some(marked) = deposit_stop_before_frame(&billing).await {
                    deposit_stop = marked;
                    break;
                }
                let response = frame(token_info.text.clone(), 1, None, chain_id);
                if !send_and_count(&tx, response, &billing).await {
                    // Not sent. The CONSUMER tells the engine to stop (a cancel,
                    // a closed socket, a dead peer, a failed write): the flag is
                    // the session's, and a producer that set it late could stop
                    // the NEXT turn.
                    break;
                }
                sent_text.push_str(&token_info.text);
            }
            Err(e) => {
                error!("Token stream error: {}", e);
                // The node's own words: no tokens, no receipt, never counted.
                let _ = tx
                    .send(frame(format!("Error: {}", e), 0, Some("error"), chain_id))
                    .await;
                break;
            }
        }
    }

    if !got_any_tokens {
        error!("Stream completed with no tokens generated");
    } else if let Some(jid) = billing.job() {
        eprintln!(
            "✅ Streaming job {} completed: {} tokens",
            jid, total_tokens
        );
    }

    // The end-of-turn steps, with exactly what was confirmed.
    billing.turn_ended().await;
    billing.assistant_message(&sent_text).await;
    let _ = counted.send(());

    // The stream's last frame: empty text, no tokens. Its word stays "stop"
    // on a deposit stop too (the sealed word never says why a reply ended);
    // the mark is what the consumer puts into `stream_end`.
    let mut last = frame(String::new(), 0, Some("stop"), chain_id);
    last.deposit_stop = deposit_stop;
    let _ = tx.send(last).await;
}

/// The tool-calling (`messages`) path's producer (plan TC1 D10, D11; CC1 D5).
/// The parser is fed HERE, with a frame's raw group once the frame was written:
/// a `parsed` object can only describe text that has been sent.
#[allow(clippy::too_many_arguments)]
pub async fn run_tool_producer<S, B>(
    token_stream: S,
    tx: mpsc::Sender<StreamingResponse>,
    billing: B,
    chain_id: Option<u64>,
    counted: oneshot::Sender<()>,
    parser: ParserHandle,
    engine_result: oneshot::Receiver<InferenceResult>,
    result_tx: oneshot::Sender<InferenceResult>,
) where
    S: Stream<Item = anyhow::Result<TokenInfo>> + Send,
    B: TurnBilling,
{
    futures::pin_mut!(token_stream);
    billing.prepare().await;
    let ParserHandle {
        raw_sink,
        changes,
        end,
        finished,
    } = parser;

    let mut total_tokens = 0u64;
    let mut got_any_tokens = false;
    let mut failed = false;
    let mut not_sent = false;
    // DX1 (plan D3): stopped by the deposit (`Some(marked)`, as above).
    let mut deposit_stop: Option<bool> = None;
    // Changes the parser has ready ride on whichever frame goes out next.
    let ready_changes = |changes: &std::sync::mpsc::Receiver<Vec<serde_json::Value>>| {
        let mut ready: Vec<serde_json::Value> = Vec::new();
        while let Ok(mut more) = changes.try_recv() {
            ready.append(&mut more);
        }
        if ready.is_empty() {
            None
        } else {
            Some(ready)
        }
    };

    while let Some(token_result) = token_stream.next().await {
        match token_result {
            Ok(token_info) => {
                got_any_tokens = true;
                total_tokens += 1;
                // Skip empty tokens except for the first one. Such an item is no
                // frame; raw bytes it carries belong behind the frames already
                // written (every one of them was confirmed, or we would have
                // stopped). An item with NO text that carries a group is the
                // engine's remainder and never a frame, also when it comes first
                // (a reply whose tokens gave no text at all).
                if token_info.text.is_empty() && (total_tokens > 1 || token_info.raw.is_some()) {
                    if let Some(group) = token_info.raw {
                        let _ = raw_sink.send(group);
                    }
                    continue;
                }
                if let Some(marked) = deposit_stop_before_frame(&billing).await {
                    deposit_stop = Some(marked);
                    break;
                }
                let mut response = frame(token_info.text.clone(), 1, None, chain_id);
                response.parsed = ready_changes(&changes);
                if !send_and_count(&tx, response, &billing).await {
                    not_sent = true;
                    break;
                }
                // Written: now the parser may read it.
                if let Some(group) = token_info.raw {
                    let _ = raw_sink.send(group);
                }
            }
            Err(e) => {
                error!("Token stream error: {}", e);
                failed = true;
                // The node's own text: never given to the parser.
                let _ = tx
                    .send(frame(format!("Error: {}", e), 0, Some("error"), chain_id))
                    .await;
                break;
            }
        }
    }

    if !got_any_tokens {
        error!("Tool-calling turn completed with no tokens generated");
    }
    billing.turn_ended().await;
    let _ = counted.send(());
    // The parser reads until its only sender is gone: that is how it learns that
    // the reply has ended.
    drop(raw_sink);

    // How the reply ended (plan TC1 D10): awaited before the last frame.
    let result = tokio::time::timeout(Duration::from_secs(10), engine_result)
        .await
        .ok()
        .and_then(Result::ok);
    let how = if failed || not_sent {
        // An engine error, or a frame that was not sent: no final message,
        // whatever the engine itself says about how it ended.
        None
    } else if deposit_stop.is_some() {
        // DX1 (plan D3): a reply the deposit stopped is a cut reply, whatever
        // the engine says (it was told to stop, so it says "cancelled").
        Some(End::Cut)
    } else {
        match result.as_ref().map(|r| r.finish_reason.as_str()) {
            Some("stop") => Some(End::Stopped),
            Some("length") => Some(End::Cut),
            // A cancel, or anything unknown: no final message.
            _ => None,
        }
    };
    if let Some(result) = result {
        let _ = result_tx.send(result);
    }
    let _ = end.send(how);
    if failed {
        // The error response above was the stream's last.
        return;
    }
    let outcome = match how {
        Some(_) => tokio::time::timeout(Duration::from_secs(60), finished)
            .await
            .ok()
            .and_then(Result::ok),
        None => None,
    };
    let (last_changes, message) = match outcome {
        Some((finished, counters)) => {
            // Counters without content (plan TC1 D10).
            info!(
                "Tool-calling turn parsed: outcome={}, parses={}, parse_ms={}, retried_for_case={}, deltas_match={}, changes_stopped_early={}",
                counters.outcome,
                counters.parses,
                counters.parse_time.as_millis(),
                counters.retried_for_case,
                counters.deltas_match,
                counters.changes_stopped_early
            );
            let mut last = ready_changes(&changes).unwrap_or_default();
            last.extend(finished.last_changes);
            (
                if last.is_empty() { None } else { Some(last) },
                Some(finished.message),
            )
        }
        None => (None, None),
    };
    // The stream's existing last response: empty text, no tokens. What the
    // parser still had rides on it, and the final message with it.
    let mut final_response = frame(String::new(), 0, Some("stop"), chain_id);
    final_response.parsed = last_changes;
    final_response.message = message;
    final_response.deposit_stop = deposit_stop == Some(true);
    let _ = tx.send(final_response).await;
}
