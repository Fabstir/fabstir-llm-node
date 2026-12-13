// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! RG1.2 (plan D1 tests 2 and 3, D5, D6): the pure rules of the socket side
//! and the adaptor round the receiver. Each test names its mutation.

use std::borrow::Cow;

use axum::extract::ws::{CloseFrame, Message};
use fabstir_llm_node::api::reload_grace::{
    apply_settled, close_may_be_held, left_on_purpose, LeavingReceiver, LeavingSigns,
    SESSION_END_MAX_BYTES,
};
use futures::StreamExt;
use serde_json::json;

fn close(code: u16) -> Message {
    Message::Close(Some(CloseFrame {
        code,
        reason: Cow::Borrowed(""),
    }))
}

fn text(v: serde_json::Value) -> Message {
    Message::Text(v.to_string())
}

#[test]
fn a_close_may_be_held_only_for_a_vault_connection_that_did_not_leave_on_purpose() {
    // mutations: `vault_client` ignored; the leaving mark ignored.
    assert!(close_may_be_held(true, false));
    assert!(!close_may_be_held(false, false), "a wallet paid session");
    assert!(!close_may_be_held(true, true), "a deliberate leave");
    assert!(!close_may_be_held(false, true));
}

#[test]
fn a_close_is_on_purpose_only_by_its_frame_or_its_code() {
    // mutations: 1001 taken as deliberate; no frame taken as deliberate; the
    // `session_end` frame ignored.
    assert!(
        left_on_purpose(true, None),
        "session_end, then no close frame"
    );
    assert!(left_on_purpose(true, Some(Some(1001))));
    assert!(left_on_purpose(false, Some(Some(1000))));
    assert!(
        left_on_purpose(false, Some(None)),
        "a close frame with no code"
    );
    for code in [1001u16, 1002, 1006, 1011, 3000, 4999] {
        assert!(!left_on_purpose(false, Some(Some(code))), "{code}");
    }
    assert!(!left_on_purpose(false, None), "no close frame at all");
    // A goodbye that a later init cleared.
    let mut signs = LeavingSigns::default();
    signs.observe(&text(json!({"type": "session_end"})));
    assert!(signs.on_purpose());
    signs.session_end = false;
    assert!(!signs.on_purpose());
}

#[tokio::test]
async fn the_receiver_records_what_every_loop_would_have_dropped() {
    // mutations: a frame swallowed; the record not kept after a later frame;
    // every frame parsed (the large frame below is a goodbye by its type but
    // too large to be one).
    let big = json!({"type": "session_end", "pad": "x".repeat(SESSION_END_MAX_BYTES)});
    assert!(big.to_string().len() > SESSION_END_MAX_BYTES);
    let frames: Vec<Message> = vec![
        text(json!({"type": "encrypted_message", "payload": {}})),
        text(big.clone()),
        Message::Ping(vec![1]),
        text(json!({"type": "prompt", "prompt": "hi"})),
    ];
    let mut rx = LeavingReceiver::new(futures::stream::iter(
        frames.clone().into_iter().map(Ok::<Message, ()>),
    ));
    let mut out = Vec::new();
    while let Some(Ok(m)) = rx.next().await {
        out.push(m);
    }
    assert_eq!(out, frames, "every frame out, unchanged and in order");
    assert_eq!(
        rx.signs(),
        LeavingSigns::default(),
        "the large frame was not parsed"
    );

    // A goodbye among other text frames, during a reply, then a 1001 close.
    let frames: Vec<Message> = vec![
        text(json!({"type": "stream_cancel"})),
        text(json!({"type": "session_end", "session_id": "someone-else"})),
        text(json!({"type": "encrypted_message", "payload": {}})),
        close(1001),
    ];
    let mut rx = LeavingReceiver::new(futures::stream::iter(
        frames.clone().into_iter().map(Ok::<Message, ()>),
    ));
    let mut out = Vec::new();
    while let Some(Ok(m)) = rx.next().await {
        out.push(m);
    }
    assert_eq!(out, frames);
    assert!(rx.signs().session_end, "kept after later frames");
    assert_eq!(rx.signs().close, Some(Some(1001)));
    assert!(rx.signs().on_purpose());
    rx.clear_leaving();
    assert!(
        !rx.signs().on_purpose(),
        "an init that passed clears the goodbye"
    );

    // Each close form.
    for (frame, want) in [
        (close(1000), Some(Some(1000))),
        (close(1001), Some(Some(1001))),
        (Message::Close(None), Some(None)),
    ] {
        let mut rx = LeavingReceiver::new(futures::stream::iter(vec![Ok::<Message, ()>(frame)]));
        assert!(rx.next().await.is_some());
        assert_eq!(rx.signs().close, want);
    }
    // An error or the end of the stream: no close frame.
    let mut rx = LeavingReceiver::new(futures::stream::iter(vec![Err::<Message, ()>(())]));
    assert!(matches!(rx.next().await, Some(Err(()))));
    assert!(rx.next().await.is_none());
    assert_eq!(rx.signs().close, None);
    assert!(!rx.signs().on_purpose());
}

#[test]
fn settled_is_written_only_for_a_job_announced_or_closing() {
    // mutations: written always; never; written as `false` or `null`.
    let blank = || json!({"type": "session_init_ack"});
    let mut r = blank();
    apply_settled(&mut r, false, false);
    assert!(
        r.get("settled").is_none(),
        "absent: never false, never null"
    );
    for (announced, closing) in [(true, false), (false, true), (true, true)] {
        let mut r = blank();
        apply_settled(&mut r, announced, closing);
        assert_eq!(r["settled"], json!(true));
    }
}
