// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1

//! What a client is told when a session's deposit decides something (plan
//! DX1 D8): the refusal of a turn that cannot be paid, on the WebSocket and on
//! REST, and the mark on the `stream_end` of a reply that was cut at the last
//! token the deposit pays for.
//!
//! Pure builders, no I/O: the socket loop and the REST route send what these
//! return, so the shapes can be tested without a socket.

use serde_json::{json, Value};

use crate::contracts::checkpoint_manager::DepositRefusal;

/// The codes of a deposit-gate refusal (DX1's three, HA2's two and its
/// registry variant of the failed check). A session that has ended on chain
/// is not one of them: it is refused with the existing `SESSION_SETTLED`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DepositCode {
    /// Nothing the turn sent could be claimed.
    Exhausted,
    /// The session record could not be read; the next turn reads again.
    CheckFailed,
    /// A new session whose deposit does not cover its own first claim.
    BelowMinimum { minimum: u64 },
    /// HA2 (D2): this host is private and does not admit the session's
    /// depositor.
    HostPrivate,
    /// HA2 (D1): the session was opened for another host.
    WrongHost,
    /// HA2 (D5): the host's own access rule could not be read. The wire code
    /// is `DEPOSIT_CHECK_FAILED` (today's SDKs retry it); only the message
    /// differs.
    RuleUnknown,
}

/// Every wire code a deposit-gate refusal can carry, and the settled
/// refusal's: the one list behind `routed_prompt_stream_end`, so that a new
/// code can not be left off it.
pub const GATE_REFUSAL_CODES: [&str; 6] = [
    "DEPOSIT_EXHAUSTED",
    "DEPOSIT_CHECK_FAILED",
    "DEPOSIT_BELOW_MINIMUM",
    "HOST_PRIVATE",
    "SESSION_WRONG_HOST",
    "SESSION_SETTLED",
];

impl DepositCode {
    /// The code of a gate's refusal; `None` for a session ended on chain,
    /// which keeps the settled refusal it has everywhere else.
    pub fn of(refusal: DepositRefusal) -> Option<DepositCode> {
        match refusal {
            DepositRefusal::Settled => None,
            DepositRefusal::Exhausted => Some(DepositCode::Exhausted),
            DepositRefusal::CheckFailed => Some(DepositCode::CheckFailed),
            DepositRefusal::BelowMinimum { minimum } => Some(DepositCode::BelowMinimum { minimum }),
            DepositRefusal::Private => Some(DepositCode::HostPrivate),
            DepositRefusal::WrongHost => Some(DepositCode::WrongHost),
            DepositRefusal::RuleUnknown => Some(DepositCode::RuleUnknown),
        }
    }

    pub fn code(&self) -> &'static str {
        match self {
            DepositCode::Exhausted => "DEPOSIT_EXHAUSTED",
            DepositCode::CheckFailed | DepositCode::RuleUnknown => "DEPOSIT_CHECK_FAILED",
            DepositCode::BelowMinimum { .. } => "DEPOSIT_BELOW_MINIMUM",
            DepositCode::HostPrivate => "HOST_PRIVATE",
            DepositCode::WrongHost => "SESSION_WRONG_HOST",
        }
    }

    /// The text an application shows as it is (today's SDK passes it up on
    /// every path), so it says what to do next.
    pub fn message(&self) -> String {
        match self {
            DepositCode::Exhausted => {
                "This session's deposit is used up. Open a new session to continue.".to_string()
            }
            DepositCode::CheckFailed => {
                "The session's deposit could not be read from the chain.".to_string()
            }
            DepositCode::BelowMinimum { minimum } => format!(
                "This session's deposit does not cover its minimum first charge of {minimum} tokens. Open a session with a larger deposit."
            ),
            DepositCode::HostPrivate => {
                "This host is private and does not admit this session's account.".to_string()
            }
            DepositCode::WrongHost => "This session was opened for another host.".to_string(),
            DepositCode::RuleUnknown => {
                "This host's access rule could not be read from the chain.".to_string()
            }
        }
    }

    /// REST: payment required, except for the read that failed, which a
    /// client may simply try again.
    pub fn http_status(&self) -> u16 {
        match self {
            DepositCode::Exhausted | DepositCode::BelowMinimum { .. } => 402,
            DepositCode::CheckFailed | DepositCode::RuleUnknown => 503,
            DepositCode::HostPrivate | DepositCode::WrongHost => 403,
        }
    }
}

/// The `error` frame of a refused turn. Plaintext: it carries no secret, and
/// today's SDK shows a plaintext error's message on every path.
pub fn refusal_frame(
    code: DepositCode,
    session_id: Option<&str>,
    msg_id: Option<&Value>,
    job_id: u64,
) -> Value {
    let mut frame = json!({
        "type": "error",
        "code": code.code(),
        "session_id": session_id.unwrap_or("unknown"),
        "job_id": job_id.to_string(),
        "message": code.message(),
    });
    if let Some(id) = msg_id {
        frame["id"] = id.clone();
    }
    frame
}

/// A refusal frame with the request's `requestId` echoed, as the settled
/// refusal does at the same place: a caller that correlates by `requestId`
/// and not by `id` (vector requests do) can tell which request was refused.
pub fn with_request_id(mut frame: Value, request_id: Option<&Value>) -> Value {
    if let Some(rid) = request_id {
        frame["requestId"] = rid.clone();
    }
    frame
}

/// A gate's refusal as the one frame an action gets (and a prompt gets
/// first): a session ended on chain keeps the settled refusal's own frame.
pub fn gate_refusal_frame(
    refusal: DepositRefusal,
    session_id: Option<&str>,
    msg_id: Option<&Value>,
    job_id: u64,
) -> Value {
    match DepositCode::of(refusal) {
        Some(code) => refusal_frame(code, session_id, msg_id, job_id),
        None => crate::api::session_settled::refused_frame(session_id, msg_id, job_id),
    }
}

/// The `stream_end` that follows a refusal. Only a frame with NO action owns
/// a stream (its caller waits for this frame); an action frame, also one the
/// loop does not route, gets the `error` alone.
pub fn refusal_stream_end(frame_action: Option<&str>, msg_id: Option<&Value>) -> Option<Value> {
    if frame_action.is_some() {
        return None;
    }
    let mut ended = json!({
        "type": "stream_end",
        "reason": "error",
        "tokens_used": 0
    });
    if let Some(id) = msg_id {
        ended["id"] = id.clone();
    }
    Some(ended)
}

/// A prompt that was routed to image generation got `response` from the image
/// handler. If that is a refusal of the session (the deposit's, or settled),
/// the prompt's caller still waits for its `stream_end`: this is it. Any
/// other response (a picture, the handler's own sealed errors) gets none, as
/// before.
pub fn routed_prompt_stream_end(response: &Value, msg_id: Option<&Value>) -> Option<Value> {
    let refused = response.get("type").and_then(Value::as_str) == Some("error")
        && response
            .get("code")
            .and_then(Value::as_str)
            .is_some_and(|code| GATE_REFUSAL_CODES.contains(&code));
    if !refused {
        return None;
    }
    refusal_stream_end(None, msg_id)
}

/// `POST /v1/inference`: the status and body of a refusal, in the settled
/// refusal's body shape.
pub fn rest_body(code: DepositCode, job_id: u64) -> Value {
    json!({
        "error": code.code(),
        "code": code.code(),
        "job_id": job_id.to_string(),
        "message": code.message(),
    })
}

/// `POST /v1/inference`: a gate's refusal. A session ended on chain keeps its
/// 409 and body.
pub fn rest_refusal(refusal: DepositRefusal, job_id: u64) -> (u16, Value) {
    match DepositCode::of(refusal) {
        Some(code) => (code.http_status(), rest_body(code, job_id)),
        None => (409, crate::api::session_settled::refused_body(job_id)),
    }
}

/// The mark of a reply cut by the deposit, applied to the `stream_end` a
/// consumer has ALREADY built, after its engine-result block. `deposit_stop`
/// is the last frame's own field. The engine was stopped by the node, so its
/// own word (`cancelled`, or none yet) would mislead: the client is told
/// `length`, a value it knows, plus the reason in a field of its own.
pub fn apply_deposit_mark(stream_end: &mut Value, deposit_stop: bool) {
    if deposit_stop {
        stream_end["finish_reason"] = json!("length");
        stream_end["deposit_exhausted"] = json!(true);
    }
}

/// CL1 (plan A4): the `/v1/version` feature marker of the figure, added at
/// run time with `capabilities.sessionDepositLeft` only when it is true.
pub const TOKENS_LEFT_MARKER: &str = "deposit-tokens-left";

/// CL1 (plan A2, A3): write `deposit_tokens_left` at the top of a frame the
/// caller has built (a `stream_end` of a turn that ran, or the encrypted
/// `session_init_ack`) when there is a figure, and nothing otherwise: a page
/// keeps its own count wherever the field is absent. Never on a refusal.
pub fn apply_tokens_left(frame: &mut Value, tokens_left: Option<u64>) {
    if let Some(left) = tokens_left {
        frame["deposit_tokens_left"] = json!(left);
    }
}

/// CL1 (plan A3): the acknowledgement's figure from the settled registry's
/// answer and the accessor's. A session already announced as settled gets
/// none: its first prompt would be refused `SESSION_SETTLED`.
pub fn ack_tokens_left(announced_settled: bool, tokens_left: Option<u64>) -> Option<u64> {
    if announced_settled {
        None
    } else {
        tokens_left
    }
}
