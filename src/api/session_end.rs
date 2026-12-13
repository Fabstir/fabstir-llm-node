// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! CL1 Part D (plan `IMPLEMENTATION-CREDITS-LEFT-AND-CHAT-CAPS.md`, D1):
//! `POST /v1/session-end`, a dead card chat ended early by its host.
//!
//! The payment service reports, with a request signed by the key this host
//! already trusts for card sessions (`FIAT_BACKEND_AUTH_ADDRESS`), that a
//! page has given up a card chat. The host settles the session ONLY if
//! nothing holds it (no registered connection, no counted work), and ONLY
//! through the existing `JobWork::complete_if_unowned`, so what the disconnect
//! path guarantees holds here: the session is announced as settled before
//! anything else, a turn admitted a moment before is finished and billed, what
//! the host still holds a count of is claimed, then the session is completed
//! on the chain. This module adds no settlement code.
//!
//! Answers, in this order (the plan's table):
//!
//! | Step | Case | Answer |
//! |---|---|---|
//! | 1 | no backend address configured | 404 |
//! | 2 | a body that is not the request, or another scheme | 400 |
//! | 2 | the signature does not recover to a configured address | 401 |
//! | 2 | `issuedAt` more than 300 s from the host's clock | 409 `{"status":"stale"}` |
//! | 3 | no checkpoint manager | 503 |
//! | 4 | a connection registered for the job, or work counted on it | 409 `{"status":"in_use"}` (no chain read) |
//! | 5 | the record cannot be read | 503 |
//! | 5 | no such session, another host's, or not paid by a configured vault | 403 |
//! | 5 | the session is not Active | 200 `{"status":"settled"}` |
//! | 6 | `complete_if_unowned` started the completion | 202 `{"status":"settling"}` |
//! | 6 | the job was already closing | 200 `{"status":"settling"}` |
//! | 6 | a connection arrived meanwhile | 409 `{"status":"in_use"}` |
//!
//! The record is read BEFORE `complete_if_unowned` and never after: that call
//! makes a registry entry for whatever job it is given, so only a real card
//! session of this host can reach it.

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::Json;
use ethers::types::Address;
use serde::Deserialize;
use serde_json::{json, Value};
use tiny_keccak::{Hasher, Keccak};
use tracing::info;

use super::job_work::JobWork;
use super::server::ApiServer;
use crate::contracts::deposit_ledger::{read_record, RecordError};
use crate::contracts::host_access::{admit_session, Admission};
use crate::training::accept::{decode_session_snapshot, SessionStatus};

/// The request's scheme, locked cross-repo with the payment service
/// (`services/fiat-service/src/lib/fiat-vault.ts::SESSION_END_SCHEME`).
pub const SESSION_END_SCHEME: &str = "fc1-session-end-v1";

/// How far `issuedAt` may be from this host's clock, either way.
pub const MAX_SKEW_SECS: u64 = 300;

/// The `/v1/version` feature marker: added only when a backend address is
/// configured AND a checkpoint manager is installed.
pub const MARKER: &str = "session-end-on-request";

/// The signed text, locked cross-repo with the payment service
/// (`sessionEndDigest`): `keccak256("FC1-SESSION-END:<sessionId>:<issuedAt>")`,
/// the raw digest with no EIP-191 prefix, as for session-auth. A text of its
/// own, so that an authorisation can never be replayed as an end request, nor
/// the reverse.
pub fn session_end_digest(session_id: u64, issued_at: u64) -> [u8; 32] {
    let message = format!("FC1-SESSION-END:{session_id}:{issued_at}");
    let mut keccak = Keccak::v256();
    let mut digest = [0u8; 32];
    keccak.update(message.as_bytes());
    keccak.finalize(&mut digest);
    digest
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SessionEndRequest {
    session_id: String,
    issued_at: u64,
    scheme: String,
    signature: String,
}

/// What step 5 needs from the chain: the gate's own bounded read of the
/// session record, and the two facts the gate's admission rule takes.
/// `CheckpointManager` is the production source; tests hand in a fake.
#[async_trait::async_trait]
pub trait SessionRecordSource: Send + Sync {
    /// One bounded read of the raw `sessionJobs(jobId)` return.
    async fn session_record_raw(&self, job_id: u64) -> Result<Vec<u8>, String>;
    /// This host's address.
    fn this_host(&self) -> Address;
    /// The configured vaults (the depositors of card sessions).
    fn vaults(&self) -> &[String];
}

/// What a session record says to this endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndRecord {
    /// A session of this host whose depositor is a configured vault.
    Card { active: bool },
    /// No such session (a record of zeros), a session of another host, or a
    /// session not paid by a configured vault: not this endpoint's to end.
    NotOurs,
}

/// Judge a raw record by the gate's own rule: `admit_session` with no host
/// rule admits exactly a session of this host whose depositor is a vault.
/// Wrong host is decided before status, as at the gate. `Err`: unreadable.
pub fn judge_record(
    raw: &[u8],
    job_id: u64,
    this_host: Address,
    vaults: &[String],
) -> Result<EndRecord, String> {
    match read_record(raw, job_id) {
        Ok(_) => {}
        Err(RecordError::NotThisJob) => return Ok(EndRecord::NotOurs),
        Err(RecordError::Malformed(why)) => return Err(why),
    }
    let snapshot = decode_session_snapshot(raw)?;
    match admit_session(this_host, snapshot.host, snapshot.depositor, vaults, None) {
        Admission::Admit => Ok(EndRecord::Card {
            active: snapshot.status == SessionStatus::Active,
        }),
        _ => Ok(EndRecord::NotOurs),
    }
}

/// What the handler has to hand, so that the decision can be run whole in a
/// test with a fake chain, a `JobWork` with a recording completer and a clock.
pub struct EndContext<'a> {
    pub backend_addresses: &'a [String],
    pub now_secs: u64,
    pub source: Option<&'a dyn SessionRecordSource>,
    pub job_work: &'a JobWork,
}

fn answer(status: StatusCode, body: Value) -> (StatusCode, Value) {
    (status, body)
}

/// The whole decision of D1, in the table's order.
pub async fn decide(body: &[u8], ctx: EndContext<'_>) -> (StatusCode, Value) {
    // Step 1: no backend key is trusted here (an older node has no route and
    // answers the same).
    if ctx.backend_addresses.is_empty() {
        return answer(
            StatusCode::NOT_FOUND,
            json!({"error": "session-end is not enabled on this node"}),
        );
    }
    // Step 2: the request itself.
    let Ok(request) = serde_json::from_slice::<SessionEndRequest>(body) else {
        return answer(
            StatusCode::BAD_REQUEST,
            json!({"error": "the body must be JSON with sessionId, issuedAt, scheme and signature"}),
        );
    };
    if request.scheme != SESSION_END_SCHEME {
        return answer(
            StatusCode::BAD_REQUEST,
            json!({"error": format!("unknown scheme {} (expected {})", request.scheme, SESSION_END_SCHEME)}),
        );
    }
    let Ok(session_id) = request.session_id.parse::<u64>() else {
        return answer(
            StatusCode::BAD_REQUEST,
            json!({"error": "sessionId must be a decimal string"}),
        );
    };
    let Ok(signature) = hex::decode(request.signature.trim_start_matches("0x")) else {
        return answer(
            StatusCode::BAD_REQUEST,
            json!({"error": "signature must be hex"}),
        );
    };
    let digest = session_end_digest(session_id, request.issued_at);
    let trusted = crate::crypto::recover_client_address(&signature, &digest)
        .ok()
        .is_some_and(|signer| {
            ctx.backend_addresses
                .iter()
                .any(|a| a.eq_ignore_ascii_case(&signer))
        });
    if !trusted {
        return answer(
            StatusCode::UNAUTHORIZED,
            json!({"error": "the request is not signed by the configured backend auth key"}),
        );
    }
    if ctx.now_secs.abs_diff(request.issued_at) > MAX_SKEW_SECS {
        return logged(session_id, StatusCode::CONFLICT, json!({"status": "stale"}));
    }
    // Step 3.
    let Some(source) = ctx.source else {
        return logged(
            session_id,
            StatusCode::SERVICE_UNAVAILABLE,
            json!({"error": "this host has no checkpoint manager"}),
        );
    };
    // Step 4: in use is answered before any read of the chain, and this read
    // of the registry creates no entry.
    let held = ctx.job_work.state_excluding(session_id, "");
    if held.work_in_flight > 0 || held.other_connections > 0 {
        return logged(
            session_id,
            StatusCode::CONFLICT,
            json!({"status": "in_use"}),
        );
    }
    // Step 5: one bounded read, judged by the gate's rule, BEFORE anything is
    // started.
    let raw = match source.session_record_raw(session_id).await {
        Ok(raw) => raw,
        Err(_) => {
            return logged(
                session_id,
                StatusCode::SERVICE_UNAVAILABLE,
                json!({"error": "the session record could not be read"}),
            )
        }
    };
    match judge_record(&raw, session_id, source.this_host(), source.vaults()) {
        Err(_) => {
            return logged(
                session_id,
                StatusCode::SERVICE_UNAVAILABLE,
                json!({"error": "the session record could not be read"}),
            )
        }
        Ok(EndRecord::NotOurs) => {
            return logged(
                session_id,
                StatusCode::FORBIDDEN,
                json!({"error": "not a card session of this host"}),
            )
        }
        Ok(EndRecord::Card { active: false }) => {
            return logged(session_id, StatusCode::OK, json!({"status": "settled"}))
        }
        Ok(EndRecord::Card { active: true }) => {}
    }
    // Step 6: the completion, only through the unchanged step. Its own log line
    // names a connection that moved to another job (it is unchanged on
    // purpose); this line says which request it was.
    info!(
        "[CL1] session-end: job {}: nothing holds it; asking the completion step (it starts only if nothing has taken the job meanwhile)",
        session_id
    );
    if ctx.job_work.complete_if_unowned(session_id) {
        return logged(
            session_id,
            StatusCode::ACCEPTED,
            json!({"status": "settling"}),
        );
    }
    if ctx.job_work.is_closing(session_id) {
        return logged(session_id, StatusCode::OK, json!({"status": "settling"}));
    }
    logged(
        session_id,
        StatusCode::CONFLICT,
        json!({"status": "in_use"}),
    )
}

/// The job and the answer are logged, nothing else.
fn logged(session_id: u64, status: StatusCode, body: Value) -> (StatusCode, Value) {
    let word = body
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("refused");
    info!(
        "[CL1] session-end: job {}: {} {}",
        session_id,
        status.as_u16(),
        word
    );
    (status, body)
}

/// `POST /v1/session-end`. Self-authenticating: only a request signed by a
/// configured backend auth key is acted on, so the route needs no bearer.
pub async fn session_end_handler(
    State(server): State<Arc<ApiServer>>,
    body: Bytes,
) -> impl IntoResponse {
    let cm = server.get_checkpoint_manager().await;
    let now_secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let source = cm.as_deref().map(|cm| cm as &dyn SessionRecordSource);
    let (status, body) = decide(
        &body,
        EndContext {
            backend_addresses: server.fiat_backend_auth_addresses(),
            now_secs,
            source,
            job_work: server.job_work(),
        },
    )
    .await;
    (status, Json(body))
}
