// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! The two producers (plan CC1 D1, D1a, D2, D5): driven with a made-up token
//! stream, a recording billing and a test consumer that confirms some frames
//! and then stops.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use fabstir_llm_node::api::streaming::{FrameReceipt, StreamingResponse};
use fabstir_llm_node::api::tool_calling::serve::ParserHandle;
use fabstir_llm_node::api::tool_calling::turn::End;
use fabstir_llm_node::api::turn_producer::{
    run_prompt_producer, run_tool_producer, TurnBilling, TurnFrames,
};
use fabstir_llm_node::inference::engine::{InferenceResult, TokenInfo};
use serde_json::{json, Value};
use tokio::sync::{mpsc, oneshot};

/// What the billing was asked to do, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Call {
    Prepared,
    Sent(String, u32),
    Ended,
    Assistant(String),
}

#[derive(Clone, Default)]
struct Recording {
    calls: Arc<Mutex<Vec<Call>>>,
    /// Makes every count slow, as a first chain read can be.
    slow: Option<Duration>,
}

impl Recording {
    fn calls(&self) -> Vec<Call> {
        self.calls.lock().unwrap().clone()
    }
}

impl TurnBilling for Recording {
    async fn prepare(&self) {
        self.calls.lock().unwrap().push(Call::Prepared);
    }
    async fn frame_sent(&self, text: &str, tokens: u32) {
        if let Some(wait) = self.slow {
            tokio::time::sleep(wait).await;
        }
        self.calls
            .lock()
            .unwrap()
            .push(Call::Sent(text.to_string(), tokens));
    }
    async fn turn_ended(&self) {
        // slow too, so that a signal fired before this step is seen as early
        if let Some(wait) = self.slow {
            tokio::time::sleep(wait).await;
        }
        self.calls.lock().unwrap().push(Call::Ended);
    }
    async fn assistant_message(&self, text: &str) {
        self.calls
            .lock()
            .unwrap()
            .push(Call::Assistant(text.to_string()));
    }
}

fn item(text: &str) -> anyhow::Result<TokenInfo> {
    Ok(TokenInfo {
        token_id: 1,
        text: text.to_string(),
        logprob: None,
        timestamp: None,
        raw: None,
    })
}

fn item_with_raw(text: &str, raw: &[u8]) -> anyhow::Result<TokenInfo> {
    Ok(TokenInfo {
        token_id: 1,
        text: text.to_string(),
        logprob: None,
        timestamp: None,
        raw: Some(vec![(raw.to_vec(), 7)]),
    })
}

struct Turn {
    frames: TurnFrames,
    billing: Recording,
    task: tokio::task::JoinHandle<()>,
}

fn prompt_turn(items: Vec<anyhow::Result<TokenInfo>>, billing: Recording) -> Turn {
    let (tx, rx) = mpsc::channel(100);
    let (counted_tx, counted_rx) = oneshot::channel();
    let task = tokio::spawn(run_prompt_producer(
        futures::stream::iter(items),
        tx,
        billing.clone(),
        Some(84532),
        counted_tx,
    ));
    Turn {
        frames: TurnFrames::new(rx, counted_rx),
        billing,
        task,
    }
}

/// The calls of a turn up to its end: the preparation, then each frame sent.
fn sent(texts: &[&str]) -> Vec<Call> {
    std::iter::once(Call::Prepared)
        .chain(texts.iter().map(|t| Call::Sent(t.to_string(), 1)))
        .collect()
}

/// A consumer that writes `confirm` frames (confirming each) and then stops.
async fn consume(turn: &mut Turn, confirm: usize) -> Vec<StreamingResponse> {
    let mut written = Vec::new();
    while written.len() < confirm {
        let Some(frame) = turn.frames.recv().await else {
            break;
        };
        if let Some(receipt) = frame.receipt.as_ref() {
            receipt.confirm();
        }
        written.push(frame);
    }
    turn.frames.settle().await;
    written
}

#[tokio::test]
async fn an_uncancelled_turn_makes_exactly_todays_calls() {
    // The preparation first (before any frame goes out). Per counted frame: the
    // response text, then the count. Then the end of the turn, then the assistant
    // message with all of the text. Then the last, empty frame.
    let mut turn = prompt_turn(
        vec![item("Hel"), item("lo"), item(" there")],
        Recording::default(),
    );
    let mut frames = Vec::new();
    while let Some(frame) = turn.frames.recv().await {
        // a consumer that lags
        tokio::time::sleep(Duration::from_millis(20)).await;
        if let Some(receipt) = frame.receipt.as_ref() {
            receipt.confirm();
        }
        frames.push(frame);
    }
    turn.frames.settle().await;
    turn.task.await.unwrap();
    let mut expected = sent(&["Hel", "lo", " there"]);
    expected.push(Call::Ended);
    expected.push(Call::Assistant("Hello there".into()));
    assert_eq!(turn.billing.calls(), expected);
    assert_eq!(frames.len(), 4);
    assert!(frames[..3]
        .iter()
        .all(|f| f.tokens == 1 && f.receipt.is_some() && f.finish_reason.is_none()));
    let last = &frames[3];
    assert_eq!(
        (
            last.tokens,
            last.content.as_str(),
            last.finish_reason.as_deref()
        ),
        (0, "", Some("stop"))
    );
    assert!(
        last.receipt.is_none(),
        "the last frame carries no tokens and no receipt"
    );
    assert_eq!(last.chain_id, Some(84532));
}

#[tokio::test]
async fn a_turn_counts_exactly_the_frames_that_were_confirmed() {
    // Six frames produced, the consumer writes two and stops: two are counted,
    // the assistant message is their text. (The engine is told to stop by the
    // consumer, never by the producer: the cancel flag is the session's.)
    let items = vec![
        item("a"),
        item("b"),
        item("c"),
        item("d"),
        item("e"),
        item("f"),
    ];
    let mut turn = prompt_turn(items, Recording::default());
    let written = consume(&mut turn, 2).await;
    turn.task.await.unwrap();
    assert_eq!(written.len(), 2);
    let mut expected = sent(&["a", "b"]);
    expected.push(Call::Ended);
    expected.push(Call::Assistant("ab".into()));
    assert_eq!(turn.billing.calls(), expected);
}

#[tokio::test]
async fn a_frame_received_but_not_written_is_not_counted() {
    // The consumer takes the second frame and drops it without confirming (a
    // write that failed, or a cancel read just then).
    let mut turn = prompt_turn(vec![item("a"), item("b"), item("c")], Recording::default());
    let first = turn.frames.recv().await.unwrap();
    first.receipt.as_ref().unwrap().confirm();
    let second = turn.frames.recv().await.unwrap();
    drop(second);
    turn.frames.settle().await;
    turn.task.await.unwrap();
    assert_eq!(
        turn.billing.calls(),
        vec![
            Call::Prepared,
            Call::Sent("a".into(), 1),
            Call::Ended,
            Call::Assistant("a".into())
        ]
    );
}

#[tokio::test]
async fn a_turn_cancelled_before_its_first_frame_counts_nothing() {
    let mut turn = prompt_turn(vec![item("a"), item("b")], Recording::default());
    let written = consume(&mut turn, 0).await;
    turn.task.await.unwrap();
    assert!(written.is_empty());
    assert_eq!(
        turn.billing.calls(),
        vec![Call::Prepared, Call::Ended, Call::Assistant(String::new())]
    );
}

#[tokio::test]
async fn the_turn_is_counted_before_the_consumer_goes_on() {
    // Plan D1a: the count of a confirmed frame can be slow (a first chain read).
    // A consumer that stops right after confirming must find the turn counted
    // when `settle` returns, so that nothing can be settled in between.
    let billing = Recording {
        slow: Some(Duration::from_millis(300)),
        ..Recording::default()
    };
    let mut turn = prompt_turn(vec![item("a"), item("b")], billing);
    let frame = turn.frames.recv().await.unwrap();
    frame.receipt.as_ref().unwrap().confirm();
    turn.frames.settle().await;
    // No waiting for the task here: `settle` itself must have waited.
    assert_eq!(
        turn.billing.calls(),
        vec![
            Call::Prepared,
            Call::Sent("a".into(), 1),
            Call::Ended,
            Call::Assistant("a".into())
        ],
        "counted when settle returned"
    );
    turn.task.await.unwrap();
}

#[tokio::test]
async fn empty_items_are_no_frames_and_an_error_is_never_counted() {
    // An empty item after the first is skipped, as before. An engine error goes
    // out as the node's own words: no tokens, no receipt, not counted, and the
    // text is not part of the assistant message.
    let items = vec![
        item("a"),
        item(""),
        item("b"),
        Err(anyhow::anyhow!("engine stopped")),
    ];
    let mut turn = prompt_turn(items, Recording::default());
    let mut frames = Vec::new();
    while let Some(frame) = turn.frames.recv_as_written().await {
        frames.push(frame);
    }
    turn.frames.settle().await;
    turn.task.await.unwrap();
    let texts: Vec<&str> = frames.iter().map(|f| f.content.as_str()).collect();
    assert_eq!(texts, ["a", "b", "Error: engine stopped", ""]);
    assert_eq!(frames[2].tokens, 0);
    assert_eq!(frames[2].finish_reason.as_deref(), Some("error"));
    assert!(frames[2].receipt.is_none());
    let mut expected = sent(&["a", "b"]);
    expected.push(Call::Ended);
    expected.push(Call::Assistant("ab".into()));
    assert_eq!(turn.billing.calls(), expected);
}

#[test]
fn a_receipt_is_confirmed_once_and_a_dropped_one_says_not_sent() {
    let (receipt, mut written) = FrameReceipt::pending();
    assert!(written.try_recv().is_err(), "not written yet");
    receipt.confirm();
    receipt.confirm();
    assert!(written.try_recv().is_ok());
    // A clone is the same receipt.
    let (receipt, mut written) = FrameReceipt::pending();
    let copy = receipt.clone();
    drop(receipt);
    assert!(
        matches!(written.try_recv(), Err(oneshot::error::TryRecvError::Empty)),
        "a copy still lives"
    );
    drop(copy);
    assert!(
        matches!(
            written.try_recv(),
            Err(oneshot::error::TryRecvError::Closed)
        ),
        "dropped: not sent"
    );
}

// ---- the tool-calling producer ----

struct ToolTurn {
    frames: TurnFrames,
    billing: Recording,
    /// What the producer gave the parser.
    raw: std::sync::mpsc::Receiver<Vec<(Vec<u8>, i32)>>,
    changes: std::sync::mpsc::Sender<Vec<Value>>,
    end: std::sync::mpsc::Receiver<Option<End>>,
    finished: Option<
        oneshot::Sender<(
            fabstir_llm_node::api::tool_calling::deltas::Finished,
            fabstir_llm_node::api::tool_calling::turn::TurnCounters,
        )>,
    >,
    result: oneshot::Receiver<InferenceResult>,
    task: tokio::task::JoinHandle<()>,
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

fn tool_turn(items: Vec<anyhow::Result<TokenInfo>>, finish_reason: &str) -> ToolTurn {
    let (tx, rx) = mpsc::channel(100);
    let (counted_tx, counted_rx) = oneshot::channel();
    let (raw_sink, raw) = std::sync::mpsc::channel();
    let (changes, changes_rx) = std::sync::mpsc::channel();
    let (end_tx, end) = std::sync::mpsc::channel();
    let (finished_tx, finished_rx) = oneshot::channel();
    let (engine_tx, engine_rx) = oneshot::channel();
    let (result_tx, result) = oneshot::channel();
    engine_tx.send(engine_result(finish_reason)).unwrap();
    let billing = Recording::default();
    let task = tokio::spawn(run_tool_producer(
        futures::stream::iter(items),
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
    ToolTurn {
        frames: TurnFrames::new(rx, counted_rx),
        billing,
        raw,
        changes,
        end,
        finished: Some(finished_tx),
        result,
        task,
    }
}

fn finished(
    message: Value,
) -> (
    fabstir_llm_node::api::tool_calling::deltas::Finished,
    fabstir_llm_node::api::tool_calling::turn::TurnCounters,
) {
    (
        fabstir_llm_node::api::tool_calling::deltas::Finished {
            last_changes: vec![json!({"content_delta": "!"})],
            message,
            parse: "ok",
            deltas_match: true,
        },
        Default::default(),
    )
}

#[tokio::test]
async fn the_parser_is_fed_only_what_was_written_and_is_ended_by_the_producer() {
    // A full turn. Each group reaches the parser after its frame was confirmed;
    // a group held back rides on a later item; the last bytes, which gave no
    // text of their own, come as an item without text. Then the producer drops
    // its sender, says how the reply ended, and sends the final message.
    let items = vec![
        item_with_raw("He", b"He"),
        item("l"),                   // bytes held back: no group yet
        item_with_raw("lo", b"llo"), // released here
        item_with_raw("", b"<eot>"), // the remainder: no frame
    ];
    let mut turn = tool_turn(items, "stop");
    let mut frames = Vec::new();
    let mut seen_by_parser_at_frame = Vec::new();
    for _ in 0..3 {
        let frame = turn.frames.recv().await.unwrap();
        // Not written yet: the parser has not been given this frame's group.
        seen_by_parser_at_frame.push(turn.raw.try_iter().count());
        frame.receipt.as_ref().unwrap().confirm();
        frames.push(frame);
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    // The parser's end: every group, in order, then the sender is gone.
    let how = tokio::task::spawn_blocking({
        let end = turn.end;
        move || end.recv_timeout(Duration::from_secs(5))
    })
    .await
    .unwrap();
    assert_eq!(how, Ok(Some(End::Stopped)));
    let groups_after: Vec<Vec<u8>> = turn.raw.try_iter().map(|g| g[0].0.clone()).collect();
    assert!(
        matches!(
            turn.raw.try_recv(),
            Err(std::sync::mpsc::TryRecvError::Disconnected)
        ),
        "the producer dropped the only sender"
    );
    // The parser answers; the final frame carries its message.
    turn.changes
        .send(vec![json!({"content_delta": "Hello"})])
        .unwrap();
    turn.finished
        .take()
        .unwrap()
        .send(finished(json!({"content": "Hello!", "parse": "ok"})))
        .ok()
        .unwrap();
    let last = turn.frames.recv().await.expect("the final frame");
    assert_eq!(
        last.message,
        Some(json!({"content": "Hello!", "parse": "ok"}))
    );
    assert_eq!(
        last.parsed,
        Some(vec![
            json!({"content_delta": "Hello"}),
            json!({"content_delta": "!"})
        ])
    );
    assert!(turn.frames.recv().await.is_none());
    turn.frames.settle().await;
    turn.task.await.unwrap();
    // First frame: nothing fed before it was confirmed. Second frame (held
    // back): the first group is there, drained by the count above.
    assert_eq!(
        seen_by_parser_at_frame[0], 0,
        "no group before the first frame was written"
    );
    assert_eq!(seen_by_parser_at_frame[1], 1);
    assert_eq!(
        seen_by_parser_at_frame[2], 0,
        "the held-back frame released nothing"
    );
    assert_eq!(groups_after, vec![b"llo".to_vec(), b"<eot>".to_vec()]);
    let texts: Vec<&str> = frames.iter().map(|f| f.content.as_str()).collect();
    assert_eq!(texts, ["He", "l", "lo"]);
    let mut expected = sent(&["He", "l", "lo"]);
    expected.push(Call::Ended);
    assert_eq!(
        turn.billing.calls(),
        expected,
        "no assistant message on a tool turn"
    );
    assert_eq!(
        turn.result.await.unwrap().finish_reason,
        "stop",
        "the engine's result is handed on"
    );
}

#[tokio::test]
async fn a_frame_that_was_not_sent_gives_no_final_message_and_feeds_the_parser_nothing_more() {
    // The consumer writes one frame and stops. The parser got that frame's group
    // only, is told that there is no final message (whatever the engine says:
    // here it says `stop`), and its sender is gone.
    let items = vec![
        item_with_raw("a", b"a"),
        item_with_raw("b", b"b"),
        item_with_raw("c", b"c"),
    ];
    let mut turn = tool_turn(items, "stop");
    let frame = turn.frames.recv().await.unwrap();
    frame.receipt.as_ref().unwrap().confirm();
    turn.frames.settle().await;
    turn.task.await.unwrap();
    let groups: Vec<Vec<u8>> = turn.raw.try_iter().map(|g| g[0].0.clone()).collect();
    assert_eq!(groups, vec![b"a".to_vec()]);
    assert!(matches!(
        turn.raw.try_recv(),
        Err(std::sync::mpsc::TryRecvError::Disconnected)
    ));
    assert_eq!(turn.end.try_recv(), Ok(None), "no final message");
    assert_eq!(
        turn.billing.calls(),
        vec![Call::Prepared, Call::Sent("a".into(), 1), Call::Ended]
    );
}

#[tokio::test]
async fn a_cut_reply_is_told_to_the_parser_as_cut() {
    let mut turn = tool_turn(vec![item_with_raw("a", b"a")], "length");
    let frame = turn.frames.recv().await.unwrap();
    frame.receipt.as_ref().unwrap().confirm();
    let end = turn.end;
    let how = tokio::task::spawn_blocking(move || end.recv_timeout(Duration::from_secs(5)))
        .await
        .unwrap();
    assert_eq!(how, Ok(Some(End::Cut)));
    turn.finished
        .take()
        .unwrap()
        .send(finished(json!({"parse": "partial"})))
        .ok()
        .unwrap();
    assert!(turn.frames.recv().await.unwrap().message.is_some());
    turn.frames.settle().await;
    turn.task.await.unwrap();
}

#[tokio::test]
async fn the_preparation_comes_before_the_first_frame_is_sent() {
    // The chain read of a job's first count can be slow: it must happen before
    // anything is sent, so that a frame's own count never waits on it.
    #[derive(Clone, Default)]
    struct SlowStart(Recording);
    impl TurnBilling for SlowStart {
        async fn prepare(&self) {
            tokio::time::sleep(Duration::from_millis(200)).await;
            self.0.prepare().await;
        }
        async fn frame_sent(&self, text: &str, tokens: u32) {
            self.0.frame_sent(text, tokens).await;
        }
        async fn turn_ended(&self) {
            self.0.turn_ended().await;
        }
        async fn assistant_message(&self, text: &str) {
            self.0.assistant_message(text).await;
        }
    }
    let (tx, rx) = mpsc::channel(100);
    let (counted_tx, counted_rx) = oneshot::channel();
    let billing = SlowStart::default();
    let task = tokio::spawn(run_prompt_producer(
        futures::stream::iter(vec![item("a")]),
        tx,
        billing.clone(),
        None,
        counted_tx,
    ));
    let mut frames = TurnFrames::new(rx, counted_rx);
    let first = frames.recv().await.expect("the first frame");
    assert_eq!(
        billing.0.calls(),
        vec![Call::Prepared],
        "prepared before the first frame left"
    );
    first.receipt.as_ref().unwrap().confirm();
    while frames.recv_as_written().await.is_some() {}
    frames.settle().await;
    task.await.unwrap();
}

#[tokio::test]
async fn a_remainder_that_comes_first_is_no_frame() {
    // A reply whose tokens gave no text at all: the engine's remainder item is
    // the first and only item. It is given to the parser and is NOT a frame: no
    // empty chunk, no token billed (as before 8.72.0, when no item came at all).
    let mut turn = tool_turn(vec![item_with_raw("", b"<eot>")], "stop");
    let end = turn.end;
    let how = tokio::task::spawn_blocking(move || end.recv_timeout(Duration::from_secs(5)))
        .await
        .unwrap();
    assert_eq!(how, Ok(Some(End::Stopped)));
    let groups: Vec<Vec<u8>> = turn.raw.try_iter().map(|g| g[0].0.clone()).collect();
    assert_eq!(groups, vec![b"<eot>".to_vec()]);
    turn.finished
        .take()
        .unwrap()
        .send(finished(json!({"parse": "ok"})))
        .ok()
        .unwrap();
    let last = turn.frames.recv().await.expect("the final frame");
    assert_eq!((last.tokens, last.content.as_str()), (0, ""));
    assert!(last.message.is_some());
    assert!(
        turn.frames.recv().await.is_none(),
        "no frame for the remainder"
    );
    turn.frames.settle().await;
    turn.task.await.unwrap();
    assert_eq!(
        turn.billing.calls(),
        vec![Call::Prepared, Call::Ended],
        "nothing billed"
    );
}

#[tokio::test]
async fn the_nodes_own_billing_counts_a_written_frame_with_the_plain_tracker() {
    // `JobBilling` itself, on a host without a checkpoint manager: a written
    // frame is counted with the job's tracker; without a job nothing is counted.
    use fabstir_llm_node::api::token_tracker::TokenTracker;
    use fabstir_llm_node::api::turn_producer::JobBilling;
    let tracker = Arc::new(TokenTracker::new());
    let billing = JobBilling {
        job_id: Some(4242),
        label: Some("s".into()),
        state_key: None,
        checkpoint_manager: None,
        token_tracker: tracker.clone(),
        proof_interval: Default::default(),
        cancel_flag: None,
        reservation: Default::default(),
    };
    billing.prepare().await;
    assert_eq!(
        tracker.get_token_count(4242).await,
        0,
        "preparing counts nothing"
    );
    billing.frame_sent("He", 1).await;
    billing.frame_sent("llo", 1).await;
    billing.turn_ended().await;
    billing.assistant_message("Hello").await;
    assert_eq!(tracker.get_token_count(4242).await, 2);
    assert_eq!(billing.job(), Some(4242));
    let nobody = JobBilling {
        job_id: None,
        label: None,
        state_key: None,
        checkpoint_manager: None,
        token_tracker: tracker.clone(),
        proof_interval: Default::default(),
        cancel_flag: None,
        reservation: Default::default(),
    };
    nobody.prepare().await;
    nobody.frame_sent("x", 1).await;
    nobody.turn_ended().await;
    assert_eq!(
        tracker.get_token_count(4242).await,
        2,
        "no job, nothing counted"
    );
}
