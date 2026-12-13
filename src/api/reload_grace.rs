// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! RG1 (plan `IMPLEMENTATION-RELOAD-GRACE.md`): a reloaded card chat keeps its
//! session. The socket side of the close grace: whether a connection left on
//! purpose (D5), read by ONE adaptor round the receiver where the socket is
//! split, so that every loop that reads the socket is seen, a goodbye sent
//! during a reply included; whether a close may be held at all (D1, tests 2
//! and 3); and `settled` in the acknowledgement (D6). The waiting itself lives
//! in `JobWork` (`src/api/job_work.rs`).

use std::pin::Pin;
use std::task::{Context, Poll};

use axum::extract::ws::Message;
use futures::Stream;

/// The run-time marker in `/v1/version` `features`, pushed only when the host
/// gives a card chat a close grace (plan D7). Clients test this, never the
/// static feature name `reload-grace`.
pub const MARKER: &str = "session-close-grace";

/// The plaintext frame a client sends to say it is leaving on purpose.
pub const SESSION_END_TYPE: &str = "session_end";

/// A text frame longer than this is not read as a goodbye, and is not parsed
/// a second time (an image frame can be megabytes). A bare `session_end`,
/// even with a long `session_id`, is far smaller. Documented: "send it bare".
pub const SESSION_END_MAX_BYTES: usize = 1024;

/// The close code of an ordinary close by the client.
pub const NORMAL_CLOSURE: u16 = 1000;

/// What a connection's receiver has seen of its leaving.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LeavingSigns {
    /// A plaintext `session_end` arrived since the last init that passed.
    pub session_end: bool,
    /// The client's close frame: `None` when none arrived; `Some(None)` for a
    /// close frame with no code; `Some(Some(code))` otherwise.
    pub close: Option<Option<u16>>,
}

impl LeavingSigns {
    /// Look at one received frame (plan D5).
    pub fn observe(&mut self, msg: &Message) {
        match msg {
            Message::Text(text) => {
                if text.len() <= SESSION_END_MAX_BYTES && is_session_end(text) {
                    self.session_end = true;
                }
            }
            Message::Close(frame) => {
                self.close = Some(frame.as_ref().map(|f| f.code));
            }
            _ => {}
        }
    }

    /// Whether the connection left on purpose (plan D5).
    pub fn on_purpose(&self) -> bool {
        left_on_purpose(self.session_end, self.close)
    }

    /// The reason, for the log line of each decision (plan R2, RG1.4).
    pub fn reason(&self) -> String {
        let close = match self.close {
            None => "no close frame".to_string(),
            Some(None) => "a close frame with no code".to_string(),
            Some(Some(code)) => format!("close code {code}"),
        };
        if self.session_end {
            format!("session_end received; {close}")
        } else {
            close
        }
    }
}

/// Whether a text frame is the plaintext `session_end` (any `session_id` in it
/// is ignored: the frame speaks for its connection).
fn is_session_end(text: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(text)
        .ok()
        .is_some_and(|v| v.get("type").and_then(|t| t.as_str()) == Some(SESSION_END_TYPE))
}

/// RG1 (plan D5): a connection left on purpose when it sent `session_end`, or
/// closed the socket in the ordinary way: a close frame with code 1000 or with
/// no code. Any other code (1001 is a browser's unload), no close frame at
/// all, an error or the host's own liveness close is not a deliberate leave.
pub fn left_on_purpose(session_end: bool, close: Option<Option<u16>>) -> bool {
    session_end || matches!(close, Some(None) | Some(Some(NORMAL_CLOSURE)))
}

/// RG1 (plan D1, tests 2 and 3): a close may be held only for a connection
/// that passed the vault gate for its job and did not leave on purpose. The
/// grace's length and the job's marks are `JobWork`'s to judge.
pub fn close_may_be_held(vault_client: bool, on_purpose: bool) -> bool {
    vault_client && !on_purpose
}

/// RG1 (plan D6): `settled: true` in the encrypted `session_init_ack` when the
/// host has announced the job as settled or its completion is decided
/// (closing). Absent otherwise: never `false`, never `null`.
pub fn apply_settled(response: &mut serde_json::Value, announced: bool, closing: bool) {
    if announced || closing {
        response["settled"] = serde_json::Value::Bool(true);
    }
}

/// The adaptor round the receiver (plan D5): every frame passes through
/// unchanged and in order, whoever reads the socket; the leaving signs are
/// recorded on the way.
pub struct LeavingReceiver<S> {
    inner: S,
    signs: LeavingSigns,
}

impl<S> LeavingReceiver<S> {
    pub fn new(inner: S) -> Self {
        Self {
            inner,
            signs: LeavingSigns::default(),
        }
    }

    /// What has been seen so far.
    pub fn signs(&self) -> LeavingSigns {
        self.signs
    }

    /// An init passed: a goodbye sent before it no longer counts.
    pub fn clear_leaving(&mut self) {
        self.signs.session_end = false;
    }
}

impl<S, E> Stream for LeavingReceiver<S>
where
    S: Stream<Item = Result<Message, E>> + Unpin,
{
    type Item = Result<Message, E>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        let polled = Pin::new(&mut this.inner).poll_next(cx);
        if let Poll::Ready(Some(Ok(msg))) = &polled {
            this.signs.observe(msg);
        }
        polled
    }
}
