// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! PP1 (`docs/development/IMPLEMENTATION-PAYER-PROOF-PP1.md`): payer proof on
//! ordinary session inits, behind `PAYER_PROOF_REQUIRED`.
//!
//! - [`parse_flag`]: the strict switch (PP-D1), read once in `ApiServer::new`.
//! - [`decide`]: the encrypted init's check (PP-D3): the depositor, the card
//!   exemption, then G-22's [`payer_proof::prove_direct`], all under ONE
//!   deadline ([`CHECK_DEADLINE`]).
//! - [`plaintext_billed_job`]: the job a plaintext `prompt`/`inference` frame
//!   would bill, worked out BEFORE the frame touches the connection (PP-D6).
//! - Every refusal frame and body of PP1, for the encrypted init and the
//!   plaintext paths (PP-D7). None carries an address or the proof.

use crate::api::payer_proof::{self, DirectProof, PayerProofSource, ProofGate};
use ethers::types::Address;
use serde_json::{json, Value};
use std::future::Future;
use std::sync::Mutex;
use std::time::Duration;

/// The host's switch (PP-D1).
pub const FLAG_ENV: &str = "PAYER_PROOF_REQUIRED";
/// The run-time marker on `/v1/version` when the switch is on (PP-D2).
pub const MARKER: &str = "payer-proof-required";
/// PP-D7: do not retry with the same proof.
pub const REFUSED: &str = "PAYER_PROOF_REFUSED";
/// PP-D7: retry after a short wait.
pub const CHECK_FAILED: &str = "PAYER_PROOF_CHECK_FAILED";
/// PP-D3 (R4): the whole init check runs under this one deadline (the SDK
/// waits 30 s for its init answer).
pub const CHECK_DEADLINE: Duration = Duration::from_secs(20);

/// PP-D7 messages.
pub const MSG_NO_PROOF: &str = "This host requires a payer proof for a wallet-paid session; none was sent (sdk-core 1.39.57 or later sends it).";
pub const MSG_NOT_PROVEN: &str =
    "The payer proof does not prove this session's payer for this key.";
pub const MSG_ENCRYPTED_ONLY: &str = "This host requires an encrypted session with a payer proof.";
pub const MSG_CHECK_FAILED: &str =
    "The payer proof could not be checked just now; try again after a short wait.";

/// `PAYER_PROOF_REQUIRED`: `true`/`1` on, `false`/`0` or unset off (the words
/// in any case, as G-22's `TEE_REQUIRE_CERTIFIED_SESSIONS`), anything else
/// (an empty value, `yes`, a trailing space) is refused: the node does not
/// start.
pub fn parse_flag(raw: Option<&str>) -> Result<bool, String> {
    match raw {
        None => Ok(false),
        Some(v) if v == "1" || v.eq_ignore_ascii_case("true") => Ok(true),
        Some(v) if v == "0" || v.eq_ignore_ascii_case("false") => Ok(false),
        Some(v) => Err(format!(
            "{FLAG_ENV} must be true or false, got {v:?}; refusing to start"
        )),
    }
}

/// A refusal: its wire code and message (both fixed texts).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Refusal {
    pub code: &'static str,
    pub message: &'static str,
}

impl Refusal {
    pub const NO_PROOF: Refusal = Refusal {
        code: REFUSED,
        message: MSG_NO_PROOF,
    };
    pub const NOT_PROVEN: Refusal = Refusal {
        code: REFUSED,
        message: MSG_NOT_PROVEN,
    };
    pub const ENCRYPTED_ONLY: Refusal = Refusal {
        code: REFUSED,
        message: MSG_ENCRYPTED_ONLY,
    };
    pub const CHECK_FAILED: Refusal = Refusal {
        code: CHECK_FAILED,
        message: MSG_CHECK_FAILED,
    };
}

/// What [`decide`] answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Admit,
    Refuse(Refusal),
}

/// The chain side of the check: where proof reads go, and the node's OWN
/// chain and JobMarketplace address (never the client's).
#[derive(Clone, Copy)]
pub struct ChainSide<'a> {
    pub source: &'a dyn PayerProofSource,
    pub chain: u64,
    pub marketplace: Address,
}

/// What the init claims, as the node knows it after decryption.
#[derive(Debug, Clone, Copy)]
pub struct InitClaim<'a> {
    /// The signed `jobId`, parsed (`None`: handled as today, nothing billable).
    pub job: Option<u64>,
    /// The signer the node RECOVERED from the init (lower case).
    pub owner: &'a str,
    /// The decrypted init's `payerProof` member, as sent.
    pub proof: Option<&'a Value>,
}

/// PP-D3: may this encrypted init take its job? With the switch off, or no
/// parseable job, `Admit` with no read (`depositor` is never polled).
/// `chain` is `None` when no checkpoint manager is set: fail closed.
/// `depositor` is the bounded, cached read FC1.6 uses (`resolve_depositor`).
/// A vault depositor (a card job) passes: FC1.6 binds it on a vault host.
/// Steps 1 to 3 run under one `deadline`; past it, `CHECK_FAILED`.
pub async fn decide<D>(
    required: bool,
    claim: InitClaim<'_>,
    chain: Option<ChainSide<'_>>,
    depositor: D,
    vaults: &[String],
    gate: &Mutex<ProofGate>,
    deadline: Duration,
) -> Verdict
where
    D: Future<Output = anyhow::Result<String>>,
{
    if !required {
        return Verdict::Admit;
    }
    let Some(job) = claim.job else {
        return Verdict::Admit;
    };
    let Some(chain) = chain else {
        tracing::warn!(
            "[PP1] job {}: no checkpoint manager; payer proof cannot be checked",
            job
        );
        return Verdict::Refuse(Refusal::CHECK_FAILED);
    };
    match tokio::time::timeout(deadline, check(job, claim, chain, depositor, vaults, gate)).await {
        Ok(verdict) => verdict,
        Err(_) => {
            tracing::warn!("[PP1] job {}: payer proof check overran its deadline", job);
            Verdict::Refuse(Refusal::CHECK_FAILED)
        }
    }
}

async fn check<D>(
    job: u64,
    claim: InitClaim<'_>,
    chain: ChainSide<'_>,
    depositor: D,
    vaults: &[String],
    gate: &Mutex<ProofGate>,
) -> Verdict
where
    D: Future<Output = anyhow::Result<String>>,
{
    // 1. the depositor (cached per job, shared with FC1.6)
    let depositor = match depositor.await {
        Ok(d) => d,
        Err(e) => {
            tracing::warn!("[PP1] job {}: depositor could not be read: {}", job, e);
            return Verdict::Refuse(Refusal::CHECK_FAILED);
        }
    };
    // 2. a card job passes here unchanged (PP-D5)
    if crate::api::session_auth::is_vault_depositor(&depositor, vaults) {
        return Verdict::Admit;
    }
    let Ok(depositor) = depositor.parse::<Address>() else {
        tracing::warn!("[PP1] job {}: depositor is not an address", job);
        return Verdict::Refuse(Refusal::CHECK_FAILED);
    };
    // 3. G-22's verifier, unchanged. A non-string member proves nothing.
    let proof = match claim.proof {
        None | Some(Value::Null) => return Verdict::Refuse(Refusal::NO_PROOF),
        Some(Value::String(s)) => s.as_str(),
        Some(_) => return Verdict::Refuse(Refusal::NOT_PROVEN),
    };
    let owner = claim.owner.to_ascii_lowercase();
    let result = payer_proof::prove_direct(
        gate,
        chain.source,
        DirectProof {
            chain: chain.chain,
            marketplace: chain.marketplace,
            job,
            owner: &owner,
            depositor,
            proof: Some(proof),
        },
    )
    .await;
    match result {
        Ok(()) => Verdict::Admit,
        Err(kind) => {
            tracing::info!("[PP1] job {}: payer proof refused: {}", job, kind);
            Verdict::Refuse(refusal_of(kind))
        }
    }
}

/// `prove_direct`'s `Err` kinds: a verdict on the proof itself (`direct-paid
/// job: ...`) is `REFUSED`; a read that failed, overran or met the spent
/// bound is `CHECK_FAILED` (never cached by the verifier).
pub fn refusal_of(kind: &str) -> Refusal {
    if kind == "direct-paid job: no payerProof" {
        Refusal::NO_PROOF
    } else if kind.starts_with("direct-paid job:") {
        Refusal::NOT_PROVEN
    } else {
        Refusal::CHECK_FAILED
    }
}

/// The init refusal frame (FC1.6's shape): `session_id` is the label the init
/// ATTEMPTED (SI1), `id` echoed when sent.
pub fn init_refusal_frame(
    refusal: Refusal,
    attempted_sid: Option<&str>,
    msg_id: Option<&Value>,
) -> Value {
    let mut frame = json!({
        "type": "error",
        "code": refusal.code,
        "message": refusal.message,
        "session_id": attempted_sid.unwrap_or("unknown"),
    });
    if let Some(id) = msg_id {
        frame["id"] = id.clone();
    }
    frame
}

/// B1: the plaintext `session_init` naming a job, refused (no frame touches
/// the connection's job).
pub fn plaintext_init_refusal_frame(attempted_sid: Option<&str>, msg_id: Option<&Value>) -> Value {
    init_refusal_frame(Refusal::ENCRYPTED_ONLY, attempted_sid, msg_id)
}

/// B2/B3: a plaintext `prompt`/`inference` frame that would bill a job: the
/// error and the `stream_end` that settles the client's pending prompt, as
/// the deposit refusals send for prompt-shaped frames.
pub fn plaintext_prompt_refusal_frames(
    session_id: Option<&str>,
    msg_id: Option<&Value>,
) -> [Value; 2] {
    let error = init_refusal_frame(Refusal::ENCRYPTED_ONLY, session_id, msg_id);
    let mut ended = json!({
        "type": "stream_end",
        "reason": "error",
        "tokens_used": 0,
    });
    if let Some(id) = msg_id {
        ended["id"] = id.clone();
    }
    [error, ended]
}

/// B4: `POST /v1/inference` naming a job: HTTP 403 and this body.
pub fn rest_refusal_body() -> Value {
    json!({
        "code": REFUSED,
        "message": MSG_ENCRYPTED_ONLY,
    })
}

fn wire_job(v: &Value) -> Option<u64> {
    v.as_u64()
        .or_else(|| v.as_str().and_then(|s| s.parse::<u64>().ok()))
}

/// B2/B3 (R2, R3): the job a plaintext `prompt`/`inference` frame would bill,
/// by the same steps the socket loop takes, before any of them is taken:
/// the connection's job, else (on a host with no vault list) the frame's
/// `job_id`/`jobId`; the request (a `prompt` frame's, and on a vault host
/// every frame's, stamped with that job and the connection's label; an
/// `inference` frame's nested request otherwise as sent); then
/// `session_settled::request_job` over the request's raw `job_id` and
/// `session_id` (a numeric `session_id` names a job), else the job the
/// request parses to as `InferenceRequest` (the core's own read: `jobId`
/// counts, and so does a positional array), else the job.
pub fn plaintext_billed_job(
    frame: &Value,
    connection_job: Option<u64>,
    connection_label: Option<&str>,
    vault_host: bool,
) -> Option<u64> {
    let job = if connection_job.is_none() && !vault_host {
        frame["job_id"]
            .as_u64()
            .or_else(|| frame["job_id"].as_str().and_then(|s| s.parse::<u64>().ok()))
            .or_else(|| frame["jobId"].as_u64())
            .or_else(|| frame["jobId"].as_str().and_then(|s| s.parse::<u64>().ok()))
    } else {
        connection_job
    };
    let is_prompt = frame["type"] == "prompt";
    // The request as the loop builds it.
    let request = if is_prompt && frame.get("request").is_none() {
        // the fallback request carries the job and the label
        json!({"job_id": job, "session_id": connection_label})
    } else {
        frame["request"].clone()
    };
    let stamped = (is_prompt || vault_host) && request.is_object();
    let request = if stamped {
        let mut r = request;
        if let Some(obj) = r.as_object_mut() {
            obj.insert("job_id".to_string(), json!(job));
            obj.insert("session_id".to_string(), json!(connection_label));
        }
        r
    } else {
        request
    };
    // The raw reads the loop's settled and deposit gates take ...
    let raw = crate::api::session_settled::request_job(
        request.get("job_id").and_then(wire_job),
        request.get("session_id").and_then(|v| v.as_str()),
    );
    // ... and the typed parse the core bills by (`jobId` included). Either
    // naming a job is enough.
    raw.or_else(|| crate::api::handlers::request_value_billed_job(&request))
        .or(job)
}
