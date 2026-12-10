// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! The two producers under a deposit (plan DX1 D3): driven with a made-up
//! token stream and a recording billing whose ledger grants a set number of
//! frames and then answers "used up" or "gone". Each test names the mutation
//! that turns it red.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use fabstir_llm_node::api::streaming::StreamingResponse;
use fabstir_llm_node::api::tool_calling::serve::ParserHandle;
use fabstir_llm_node::api::tool_calling::turn::End;
use fabstir_llm_node::api::turn_producer::{
    run_prompt_producer, run_tool_producer, FrameGrant, JobBilling, TurnBilling, TurnFrames,
};
use fabstir_llm_node::inference::engine::{InferenceResult, TokenInfo};
use serde_json::{json, Value};
use tokio::sync::{mpsc, oneshot};

/// What the billing was asked to do, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Call {
    Prepared,
    Reserved(FrameGrant),
    Sent(String),
    NotSent,
    EngineStopped,
    Ended,
    Assistant(String),
}
use Call::*;

/// A ledger that grants `grants` frames and then answers `then`.
#[derive(Clone)]
struct Recording {
    calls: Arc<Mutex<Vec<Call>>>,
    grants: Arc<AtomicUsize>,
    then: FrameGrant,
}

impl Recording {
    fn granting(grants: usize, then: FrameGrant) -> Self {
        Recording {
            calls: Default::default(),
            grants: Arc::new(AtomicUsize::new(grants)),
            then,
        }
    }
    fn calls(&self) -> Vec<Call> {
        self.calls.lock().unwrap().clone()
    }
    fn push(&self, call: Call) {
        self.calls.lock().unwrap().push(call);
    }
}

impl TurnBilling for Recording {
    async fn prepare(&self) {
        self.push(Prepared);
    }
    async fn reserve(&self) -> FrameGrant {
        let granted = self
            .grants
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
            .is_ok();
        let answer = if granted { FrameGrant::Granted } else { self.then };
        self.push(Reserved(answer));
        answer
    }
    async fn frame_sent(&self, text: &str, _tokens: u32) {
        self.push(Sent(text.to_string()));
    }
    async fn not_sent(&self) {
        self.push(NotSent);
    }
    fn stop_engine(&self) {
        self.push(EngineStopped);
    }
    async fn turn_ended(&self) {
        self.push(Ended);
    }
    async fn assistant_message(&self, text: &str) {
        self.push(Assistant(text.to_string()));
    }
}

fn items(texts: &[&str]) -> Vec<anyhow::Result<TokenInfo>> {
    texts
        .iter()
        .map(|text| {
            Ok(TokenInfo {
                token_id: 1,
                text: text.to_string(),
                logprob: None,
                timestamp: None,
                raw: None,
            })
        })
        .collect()
}

/// Run the prompt producer to its end with a consumer that writes `confirm`
/// frames (confirming each) and then stops reading.
async fn prompt_turn(
    texts: &[&str],
    billing: &Recording,
    confirm: usize,
) -> Vec<StreamingResponse> {
    let (tx, rx) = mpsc::channel(100);
    let (counted_tx, counted_rx) = oneshot::channel();
    let task = tokio::spawn(run_prompt_producer(
        futures::stream::iter(items(texts)),
        tx,
        billing.clone(),
        Some(84532),
        counted_tx,
    ));
    let mut frames = TurnFrames::new(rx, counted_rx);
    let mut written = Vec::new();
    while written.len() < confirm {
        let Some(frame) = frames.recv().await else {
            break;
        };
        if let Some(receipt) = frame.receipt.as_ref() {
            receipt.confirm();
        }
        written.push(frame);
    }
    frames.settle().await;
    task.await.unwrap();
    written
}

const GRANTED: Call = Reserved(FrameGrant::Granted);

#[tokio::test]
async fn the_prompt_producer_stops_at_the_frame_the_ledger_refuses_sets_the_flag_and_ends_the_turn()
{
    // mutations: the reserve call removed (all four frames go out); the flag
    // not set (no `EngineStopped`, and the engine would run on unread).
    let billing = Recording::granting(2, FrameGrant::UsedUp);
    let written = prompt_turn(&["a", "b", "c", "d"], &billing, usize::MAX).await;
    let texts: Vec<&str> = written.iter().map(|f| f.content.as_str()).collect();
    assert_eq!(texts, ["a", "b", ""], "two paid frames, then the last frame");
    assert_eq!(
        billing.calls(),
        vec![
            Prepared,
            GRANTED,
            Sent("a".into()),
            GRANTED,
            Sent("b".into()),
            Reserved(FrameGrant::UsedUp),
            // The engine is stopped BEFORE the end-of-turn steps, which run
            // with exactly what was confirmed.
            EngineStopped,
            Ended,
            Assistant("ab".into()),
        ]
    );
}

#[tokio::test]
async fn the_last_frame_of_a_deposit_stop_is_marked_and_still_says_stop() {
    // mutation: the mark dropped (`last.deposit_stop` never set).
    let billing = Recording::granting(1, FrameGrant::UsedUp);
    let written = prompt_turn(&["a", "b"], &billing, usize::MAX).await;
    let last = written.last().unwrap();
    assert!(last.deposit_stop, "the last frame carries the mark");
    assert_eq!(last.finish_reason.as_deref(), Some("stop"), "the sealed word");
    assert_eq!((last.tokens, last.content.as_str()), (0, ""));
    assert!(!written[0].deposit_stop, "a paid frame is not marked");
    // The field is never on the wire.
    let wire = serde_json::to_value(last).unwrap();
    assert!(wire.get("deposit_stop").is_none());
    // A reply that the deposit pays for in full is not marked.
    let roomy = Recording::granting(9, FrameGrant::UsedUp);
    let written = prompt_turn(&["a", "b"], &roomy, usize::MAX).await;
    assert_eq!(written.len(), 3);
    assert!(written.iter().all(|f| !f.deposit_stop));
    assert!(!roomy.calls().contains(&EngineStopped));
}

#[tokio::test]
async fn a_gone_tracker_stops_the_reply_without_the_mark() {
    // mutation: the mark set for "gone" as well.
    let billing = Recording::granting(1, FrameGrant::Gone);
    let written = prompt_turn(&["a", "b", "c"], &billing, usize::MAX).await;
    let texts: Vec<&str> = written.iter().map(|f| f.content.as_str()).collect();
    assert_eq!(texts, ["a", ""]);
    assert!(!written.last().unwrap().deposit_stop, "no mark: settled");
    assert_eq!(written.last().unwrap().finish_reason.as_deref(), Some("stop"));
    let calls = billing.calls();
    assert_eq!(
        calls[3..],
        [
            Reserved(FrameGrant::Gone),
            EngineStopped,
            Ended,
            Assistant("a".into())
        ]
    );
}

#[tokio::test]
async fn a_frame_not_written_calls_not_sent() {
    // mutation: `not_sent` not called (the frame's token would stay promised
    // until the billing is dropped).
    let billing = Recording::granting(9, FrameGrant::UsedUp);
    // The consumer writes one frame and stops: the second was granted, sent
    // into the channel, and never written.
    prompt_turn(&["a", "b", "c"], &billing, 1).await;
    assert_eq!(
        billing.calls(),
        vec![
            Prepared,
            GRANTED,
            Sent("a".into()),
            GRANTED,
            NotSent,
            Ended,
            Assistant("a".into()),
        ],
        "not sent, not counted, and no deposit stop"
    );
}

fn engine_result(finish_reason: &str) -> InferenceResult {
    InferenceResult {
        text: String::new(),
        tokens_generated: 0,
        generation_time: Duration::from_millis(1),
        tokens_per_second: 0.0,
        model_id: "m".into(),
        finish_reason: finish_reason.into(),
        token_info: Vec::new(),
        was_cancelled: false,
        context_usage: None,
    }
}

/// A tool-calling turn of three tokens to its end: how the parser was told
/// the reply ended, and the frames.
async fn tool_turn(billing: &Recording, engine_says: &str) -> (Option<End>, Vec<StreamingResponse>) {
    let (tx, rx) = mpsc::channel(100);
    let (counted_tx, counted_rx) = oneshot::channel();
    let (raw_sink, _raw) = std::sync::mpsc::channel();
    let (_changes, changes_rx) = std::sync::mpsc::channel::<Vec<Value>>();
    let (end_tx, end) = std::sync::mpsc::channel();
    let (finished_tx, finished_rx) = oneshot::channel();
    let (engine_tx, engine_rx) = oneshot::channel();
    let (result_tx, _result) = oneshot::channel();
    engine_tx.send(engine_result(engine_says)).unwrap();
    // The parser's answer is ready before it is asked for: it is read only
    // if the producer says the reply ended in a way that has a final message.
    let _ = finished_tx.send((
        fabstir_llm_node::api::tool_calling::deltas::Finished {
            last_changes: Vec::new(),
            message: json!({"finish_reason": "length"}),
            parse: "partial",
            deltas_match: true,
        },
        Default::default(),
    ));
    let task = tokio::spawn(run_tool_producer(
        futures::stream::iter(items(&["a", "b", "c"])),
        tx,
        billing.clone(),
        None,
        counted_tx,
        ParserHandle {
            raw_sink,
            changes: changes_rx,
            end: end_tx,
            finished: finished_rx,
        },
        engine_rx,
        result_tx,
    ));
    let mut frames = TurnFrames::new(rx, counted_rx);
    let mut written = Vec::new();
    while let Some(frame) = frames.recv_as_written().await {
        written.push(frame);
    }
    task.await.unwrap();
    let how = end.recv_timeout(Duration::from_secs(5)).unwrap();
    (how, written)
}

#[tokio::test]
async fn the_tool_producer_ends_a_deposit_stop_as_a_cut_reply_whatever_the_engine_says() {
    // mutations: `End::Cut` replaced by none (no final message); the tool
    // producer's mark dropped; its reserve call removed.
    for engine_says in ["cancelled", "stop", "length"] {
        let billing = Recording::granting(2, FrameGrant::UsedUp);
        let (how, written) = tool_turn(&billing, engine_says).await;
        assert_eq!(how, Some(End::Cut), "engine said {engine_says}");
        let texts: Vec<&str> = written.iter().map(|f| f.content.as_str()).collect();
        assert_eq!(texts, ["a", "b", ""]);
        let last = written.last().unwrap();
        assert!(last.deposit_stop);
        assert_eq!(last.finish_reason.as_deref(), Some("stop"));
        assert!(last.message.is_some(), "the final message of a cut reply");
        let calls = billing.calls();
        assert_eq!(
            calls[5..],
            [Reserved(FrameGrant::UsedUp), EngineStopped, Ended]
        );
    }
    // A job that is gone is cut the same way, without the mark.
    let gone = Recording::granting(1, FrameGrant::Gone);
    let (how, written) = tool_turn(&gone, "cancelled").await;
    assert_eq!(how, Some(End::Cut));
    assert!(!written.last().unwrap().deposit_stop);
    // With room the engine's own word decides, as before.
    let roomy = Recording::granting(9, FrameGrant::UsedUp);
    let (how, written) = tool_turn(&roomy, "stop").await;
    assert_eq!(how, Some(End::Stopped));
    assert_eq!(written.len(), 4);
    assert!(!written.last().unwrap().deposit_stop);
    let (how, _) = tool_turn(&Recording::granting(9, FrameGrant::UsedUp), "cancelled").await;
    assert_eq!(how, None, "a cancel has no final message");
}

#[tokio::test]
async fn the_nodes_own_billing_stops_its_own_turns_engine_and_grants_without_a_ledger() {
    // mutation: the store removed from `JobBilling::stop_engine`.
    let flag = Arc::new(AtomicBool::new(false));
    let billing = JobBilling {
        job_id: Some(4242),
        label: Some("s".into()),
        state_key: None,
        checkpoint_manager: None,
        token_tracker: Arc::new(fabstir_llm_node::api::token_tracker::TokenTracker::new()),
        proof_interval: Default::default(),
        cancel_flag: Some(flag.clone()),
        reservation: Default::default(),
    };
    // A host with no checkpoint manager has no ledger: every frame is granted.
    assert_eq!(billing.reserve().await, FrameGrant::Granted);
    billing.not_sent().await;
    assert!(!flag.load(Ordering::Acquire), "nothing stopped yet");
    billing.stop_engine();
    assert!(flag.load(Ordering::Acquire), "the turn's own flag is set");
}
