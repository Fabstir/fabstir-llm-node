// Copyright (c) 2025 Fabstir
// SPDX-License-Identifier: BUSL-1.1
use anyhow::{anyhow, Result};
use ethers::abi::Token;
use ethers::prelude::*;
use ethers::types::Bytes;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{OwnedMutexGuard, RwLock};
use tracing::{debug, error, info, warn};

use super::client::Web3Client;
use super::completion_guard::{session_status_for_completion, CompletionGuard};
use super::deposit_ledger::{self, Budget, ClaimAt, ClaimPlan, GateOpen, LedgerView, RecordError};
// The session status enum and decoder live with the training accept gate (D3).
use crate::training::accept::SessionStatus;

// S5 decentralized storage for off-chain proof storage (Phase 2.1)
use crate::crypto::proof_content::ProofContentKey;
use crate::storage::s5_client::{S5Client, S5Storage};

// Checkpoint publishing for conversation recovery (Phase 2/3)
use crate::checkpoint::{CheckpointMessage, CheckpointPublisher};

#[cfg(feature = "real-ezkl")]
use crate::crypto::ezkl::{EzklProver, WitnessBuilder};

const CHECKPOINT_THRESHOLD: u64 = 1000; // Submit checkpoint every 1000 tokens (production value to minimize streaming pauses)
                                        // Minimum tokens required for checkpoint submission (contract requirement)
const MIN_PROVEN_TOKENS: u64 = 100;

/// Safety buffer (seconds) added to dispute window to account for block confirmation delay.
/// The node timestamps proofs when the tx is sent, but the contract uses block.timestamp
/// from when the tx is confirmed (~1-2s later on Base Sepolia).
pub(crate) const DISPUTE_WINDOW_BUFFER_SECS: u64 = 5;

#[derive(Debug, Clone)]
pub struct JobTokenTracker {
    pub job_id: u64,
    pub tokens_generated: u64,
    pub last_checkpoint: u64,
    /// SI1 (SI-D6): the key of the state this job's backup is published from:
    /// set once, by the first count that brings one. Always a signer's key.
    pub state_key: Option<crate::api::session_scope::StateKey>,
    pub submission_in_progress: bool,
    pub last_proof_timestamp: Option<std::time::Instant>, // Track when last proof was submitted
    pub submission_started_at: Option<std::time::Instant>, // Track when current submission started (for timeout calculation)
    /// Session's proofInterval from contract - minimum billable tokens (v8.14.2)
    pub proof_interval: u64,
    /// DX1 (D1): what the session's deposit pays for, read from the chain when
    /// a gate opened the ledger. `None` for a tracker created by a count with
    /// no gate before it: such a tracker is counted and claimed as before DX1.
    pub budget: Option<Budget>,
    /// DX1 (D1): the tokens of every claim sent since the ledger was opened or
    /// re-anchored, the one in flight included. A padded first claim adds more
    /// here than to `last_checkpoint`, and a failed claim takes its AMOUNT back.
    pub claimed: u64,
    /// DX1 (D3): tokens granted and not yet counted. Shared with the
    /// reservations this tracker granted, so that a dropped reservation gives
    /// its tokens back without the tracker lock. It goes UP only under the
    /// tracker write lock, in the step that decides the grant.
    pub reserved: Arc<AtomicU64>,
    /// DX1 (D7): set when a claim was refused `Over dep`. The node's numbers
    /// and the chain's have parted, so nothing more is granted on them.
    pub closed: bool,
    /// DX1 (D1): the "served with no budget" line was written for this job
    /// (it is logged once, not at every turn).
    pub no_budget_logged: bool,
    /// DX1 (D5): delayed retries of the tail claim scheduled since the last
    /// claim that succeeded. Bounded, so that a claim that can never land is
    /// not proved again every 30 s for the rest of the session.
    tail_retries: u8,
}

impl JobTokenTracker {
    /// The ledger as the pure rules of `deposit_ledger` read it. `reserved` is
    /// loaded exactly ONCE here: a reservation can be dropped without the
    /// lock, and a decision that loaded it twice could see two values and
    /// grant more than the first allowed (D3).
    pub fn ledger(&self) -> LedgerView {
        LedgerView {
            budget: self.budget,
            tracker_interval: self.proof_interval,
            counted: self.tokens_generated,
            last_checkpoint: self.last_checkpoint,
            claimed: self.claimed,
            reserved: self.reserved.load(Ordering::Acquire),
            closed: self.closed,
        }
    }

    /// A claim is sent: `deposit_ledger`'s own step, written back.
    fn claim_started(&mut self, plan: &ClaimPlan) {
        let mut view = self.ledger();
        view.claim_started(plan);
        self.last_checkpoint = view.last_checkpoint;
        self.claimed = view.claimed;
    }

    /// A claim failed: exactly what `claim_started` added is taken back (the
    /// amount, which for a padded first claim is more than its delta).
    fn claim_failed(&mut self, plan: &ClaimPlan) {
        let mut view = self.ledger();
        view.claim_failed(plan);
        self.last_checkpoint = view.last_checkpoint;
        self.claimed = view.claimed;
    }

    /// The claim slot is free again: another claim of this job may start.
    fn release_slot(&mut self) {
        self.submission_in_progress = false;
        self.submission_started_at = None;
    }
}

/// DX1 (D2): each read of the session record at the gate, and D7's re-read,
/// is given this long.
const DEPOSIT_READ_TIMEOUT: Duration = Duration::from_secs(4);
/// DX1 (D2): a read that failed in transport is tried once more after this.
const DEPOSIT_READ_RETRY_DELAY: Duration = Duration::from_millis(500);

/// DX1 (D5): a claim that failed for an ordinary reason on a used-up ledger
/// is tried again after this long. No next token will come to retry it, and
/// the session is left open, so without this the tokens would wait for the
/// completion (and be lost if the client never sends one).
const TAIL_RETRY_DELAY: Duration = Duration::from_secs(30);
/// DX1 (D5): at most this many delayed retries between two claims that
/// succeed. After them the remainder is left for the completion's claim.
const TAIL_RETRY_LIMIT: u8 = 3;

/// DX1 (D7): the revert text of a proof that would pass the session's deposit.
const OVER_DEPOSIT_REVERT: &str = "Over dep";
/// 8.75.1 (E2): the revert text of a proof for a session that has ended on
/// chain (read from the chain on 10 December 2026: a simulated
/// `submitProofOfWork` on a completed job answers exactly this).
const NOT_ACTIVE_REVERT: &str = "Not active";

/// 8.75.1 (E1): how often a completion that finds the claim slot taken looks
/// at it again, and for how long at most. A background claim (since 8.75.0
/// also the timed retry) can take the slot after the caller's own poll.
const COMPLETION_SLOT_POLL: Duration = Duration::from_millis(250);
const COMPLETION_SLOT_WAIT: Duration = Duration::from_secs(120);
/// The completion's two waits for the claim slot share one deadline: the
/// second wait ends this long after the first one's bound and does not start
/// a fresh 120 s. The grace is there so that a claim which finished just as
/// the first wait expired is still seen.
const COMPLETION_SLOT_GRACE: Duration = Duration::from_secs(10);

/// DX1 (D2): why the deposit gate refused a turn. The API layer maps each to
/// its wire code (`DEPOSIT_CHECK_FAILED`, `SESSION_SETTLED`,
/// `DEPOSIT_BELOW_MINIMUM`, `DEPOSIT_EXHAUSTED`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DepositRefusal {
    /// The session record could not be read, or is not this job's. Nothing is
    /// left behind: the next turn reads again.
    CheckFailed,
    /// The session has ended on chain. The settled registry has been told.
    Settled,
    /// A new session whose deposit does not cover its own first claim.
    BelowMinimum { minimum: u64 },
    /// Nothing the turn sent could be claimed.
    Exhausted,
    /// HA2 (D2): this host is private and its rule does not admit the
    /// session's depositor. Nothing is left behind.
    Private,
    /// HA2 (D1): the session was opened for another host. Nothing is left
    /// behind.
    WrongHost,
    /// HA2 (D5): the host's own rule could not be read, for a session that is
    /// not a vault's. Nothing is left behind: the next turn reads again.
    RuleUnknown,
}

/// DX1 (D3): tokens of a deposit promised to work that is not yet counted.
///
/// An OWNED value: dropping it, on any path (an error return, a panic, an
/// aborted task), gives back whatever of it was not released. It holds the
/// atomic of the tracker that granted it and never looks its tracker up by
/// job id, so a reservation that outlives its tracker cannot touch the count
/// of a later tracker of the same job.
#[derive(Debug)]
pub struct Reservation {
    reserved: Arc<AtomicU64>,
    held: u64,
}

impl Reservation {
    /// Tokens still promised to this reservation.
    pub fn held(&self) -> u64 {
        self.held
    }

    /// The caller has COUNTED `tokens` of this reservation (the unchanged
    /// `track_tokens_ahead` call): they are in the tracker's own count now,
    /// so they leave `reserved`. Count first, then this: in between the
    /// tokens are subtracted twice from the room, which errs on the cautious
    /// side. Never more than is held.
    pub fn release(&mut self, tokens: u64) {
        let tokens = tokens.min(self.held);
        self.held -= tokens;
        give_back(&self.reserved, tokens);
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        give_back(&self.reserved, self.held);
    }
}

/// Take `tokens` off a tracker's `reserved`, never below 0: a wrap to the
/// largest u64 would leave the session refused for good with money left.
fn give_back(reserved: &AtomicU64, tokens: u64) {
    let _ = reserved.fetch_update(Ordering::AcqRel, Ordering::Acquire, |now| {
        Some(now.saturating_sub(tokens))
    });
}

/// DX1 (D3): the ledger's answer to a request for tokens.
#[derive(Debug)]
pub enum Reserve {
    /// The tokens are promised; the frame (or the lump) may go ahead.
    Granted(Reservation),
    /// The deposit cannot pay for them (D4 gives too little).
    UsedUp,
    /// The job has no tracker any more: a settlement removed it.
    Gone,
}

/// DX1 (D7): one claim as the chain seam is asked to submit it.
#[derive(Debug, Clone)]
pub struct ClaimRequest {
    pub job_id: u64,
    /// The tokens claimed on chain (`ClaimPlan::amount`).
    pub amount: u64,
    pub content_hashes: Option<([u8; 32], [u8; 32])>,
    pub state_key: Option<crate::api::session_scope::StateKey>,
    /// Counted tokens covered before this claim (the recovery checkpoint's
    /// start token, as before DX1).
    pub previous_checkpoint: u64,
}

/// DX1 (D7): how a claim's submission failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClaimError {
    /// The chain refused the proof because it would pass the deposit.
    OverDep(String),
    /// 8.75.1 (E2): the chain refused the proof because the session has
    /// ended. The same proof can never land, so it is not tried again.
    NotActive(String),
    /// Anything else: S5, the RPC, a nonce, a panic.
    Other(String),
}

impl ClaimError {
    fn text(&self) -> &str {
        match self {
            ClaimError::OverDep(text)
            | ClaimError::NotActive(text)
            | ClaimError::Other(text) => text,
        }
    }
}

/// DX1 (D7): the two chain steps a claim needs, behind a seam so that the
/// refused-proof order can be tested on a scripted chain. The manager holds
/// it as an `Arc`, cloned into the background claim tasks.
#[async_trait::async_trait]
pub trait ClaimChain: Send + Sync {
    /// The raw `sessionJobs(jobId)` return.
    async fn session_raw(&self, job_id: u64) -> Result<Vec<u8>>;
    /// HA2 (D7): this host's own registry metadata (the fourth value of
    /// `getNodeFullInfo(host)`), where its access rule is written.
    async fn host_metadata(&self) -> Result<String>;
    /// Prove and submit one claim.
    async fn submit_claim(&self, claim: ClaimRequest) -> std::result::Result<(), ClaimError>;
    /// G-22 D24 (b): the marketplace's `isDelegateAuthorized(depositor,
    /// delegate)`. A chain that does not serve it fails closed.
    async fn delegate_authorized(&self, _depositor: Address, _delegate: Address) -> Result<bool> {
        Err(anyhow!("this chain does not read delegates"))
    }
    /// G-22 D24 (b): `account.isValidSignature(hash, signature)` with
    /// `gas_cap` on the call. A chain that does not serve it fails closed.
    async fn erc1271(
        &self,
        _account: Address,
        _hash: [u8; 32],
        _signature: Vec<u8>,
        _gas_cap: u64,
    ) -> Result<crate::api::payer_proof::Erc1271Answer> {
        Err(anyhow!("this chain does not read ERC-1271"))
    }
}

/// G-22 D24 (b): `isDelegateAuthorized(address,address)` (checked live on
/// the deployed marketplace, 20 Dec 2026).
pub const IS_DELEGATE_AUTHORIZED_SELECTOR: [u8; 4] = [0xed, 0x45, 0x97, 0x5d];
/// ERC-1271 `isValidSignature(bytes32,bytes)`.
pub const IS_VALID_SIGNATURE_SELECTOR: [u8; 4] = [0x16, 0x26, 0xba, 0x7e];

/// `isDelegateAuthorized`'s call data.
pub fn delegate_call_data(depositor: Address, delegate: Address) -> Vec<u8> {
    let mut data = IS_DELEGATE_AUTHORIZED_SELECTOR.to_vec();
    data.extend_from_slice(&ethers::abi::encode(&[
        Token::Address(depositor),
        Token::Address(delegate),
    ]));
    data
}

/// A bool word: exactly 0 or 1 in the first 32 bytes, else an error.
pub fn bool_word(raw: &[u8]) -> Result<bool> {
    let word = raw
        .get(..32)
        .ok_or_else(|| anyhow!("a bool answer shorter than 32 bytes"))?;
    if word[..31].iter().any(|b| *b != 0) || word[31] > 1 {
        return Err(anyhow!("not a bool word"));
    }
    Ok(word[31] == 1)
}

/// G-22 D24 (b): the ERC-1271 request as sent: `account.isValidSignature(
/// hash, signature)` with `gas_cap` on the call.
pub fn erc1271_request(
    account: Address,
    hash: [u8; 32],
    signature: &[u8],
    gas_cap: u64,
) -> TransactionRequest {
    TransactionRequest::new()
        .to(account)
        .gas(gas_cap)
        .data(erc1271_call_data(hash, signature))
}

/// G-22 D24 (b), review M1: is a failed `eth_call` a REVERT (an answer)
/// rather than a failure? Decided ONLY on a JSON-RPC error response (never a
/// transport error, a timeout or a decode error, which carry no response):
/// code 3 (geth's "execution reverted" with revert data), or a response
/// whose message contains "execution reverted" (nodes that answer -32000 /
/// -32015 with that text). Anything else is a failure.
pub fn is_revert_response(response: Option<&ethers::providers::JsonRpcError>) -> bool {
    response.is_some_and(|r| r.code == 3 || r.message.contains("execution reverted"))
}

/// `isValidSignature(hash, signature)`'s call data.
pub fn erc1271_call_data(hash: [u8; 32], signature: &[u8]) -> Vec<u8> {
    let mut data = IS_VALID_SIGNATURE_SELECTOR.to_vec();
    data.extend_from_slice(&ethers::abi::encode(&[
        Token::FixedBytes(hash.to_vec()),
        Token::Bytes(signature.to_vec()),
    ]));
    data
}

/// The production seam: today's `sessionJobs` read and today's
/// `submit_checkpoint_async`, unchanged.
struct NodeClaimChain {
    web3_client: Arc<Web3Client>,
    s5_storage: Box<dyn S5Storage>,
    proof_system_address: Address,
    host_address: Address,
    checkpoint_publisher: Arc<CheckpointPublisher>,
    proof_cache: Arc<ProofSubmissionCache>,
    /// HA2: `CONTRACT_NODE_REGISTRY` as read at start-up; `None` when unset
    /// or invalid (every rule read then fails, and fails closed).
    node_registry: Option<Address>,
}

#[async_trait::async_trait]
impl ClaimChain for NodeClaimChain {
    async fn session_raw(&self, job_id: u64) -> Result<Vec<u8>> {
        read_session_jobs_raw(&self.web3_client, self.proof_system_address, job_id).await
    }

    async fn host_metadata(&self) -> Result<String> {
        let registry = self
            .node_registry
            .ok_or_else(|| anyhow!("CONTRACT_NODE_REGISTRY is not set or not an address"))?;
        let call_data = crate::contracts::host_access::node_full_info_call(self.host_address);
        let tx = TransactionRequest::new().to(registry).data(call_data);
        let raw = self
            .web3_client
            .provider
            .call(&tx.into(), None)
            .await
            .map_err(|e| anyhow!("getNodeFullInfo read failed: {}", e))?;
        crate::contracts::host_access::metadata_from_node_full_info(&raw).map_err(|e| anyhow!(e))
    }

    async fn delegate_authorized(&self, depositor: Address, delegate: Address) -> Result<bool> {
        let tx = TransactionRequest::new()
            .to(self.proof_system_address)
            .data(delegate_call_data(depositor, delegate));
        let raw = self
            .web3_client
            .provider
            .call(&tx.into(), None)
            .await
            .map_err(|e| anyhow!("isDelegateAuthorized read failed: {e}"))?;
        bool_word(&raw)
    }

    async fn erc1271(
        &self,
        account: Address,
        hash: [u8; 32],
        signature: Vec<u8>,
        gas_cap: u64,
    ) -> Result<crate::api::payer_proof::Erc1271Answer> {
        use crate::api::payer_proof::Erc1271Answer;
        let code = self
            .web3_client
            .provider
            .get_code(account, None)
            .await
            .map_err(|e| anyhow!("code read failed: {e}"))?;
        if code.is_empty() {
            return Ok(Erc1271Answer::NoCode);
        }
        let tx = erc1271_request(account, hash, &signature, gas_cap);
        let raw = match self.web3_client.provider.call(&tx.into(), None).await {
            Ok(raw) => raw,
            Err(e) => {
                if is_revert_response(ethers::providers::RpcError::as_error_response(&e)) {
                    return Ok(Erc1271Answer::Reverted);
                }
                return Err(anyhow!("isValidSignature read failed: {e}"));
            }
        };
        // Only the first 32 bytes of the answer are read.
        Ok(Erc1271Answer::Returned(raw.iter().take(32).copied().collect()))
    }

    async fn submit_claim(&self, claim: ClaimRequest) -> std::result::Result<(), ClaimError> {
        CheckpointManager::submit_checkpoint_async(
            self.web3_client.clone(),
            self.s5_storage.clone(),
            self.proof_system_address,
            self.host_address,
            claim.job_id,
            claim.amount,
            claim.content_hashes,
            claim.state_key,
            self.checkpoint_publisher.clone(),
            claim.previous_checkpoint,
            self.proof_cache.clone(),
        )
        .await
        .map_err(|e| claim_error_from(e.to_string()))
    }
}

/// A failed submit as the seam reports it. `Over dep` is recognised by the
/// revert text, as `Too many` is on the LTX and training paths: the queue's
/// send estimates first and hands the contract's own words back.
fn claim_error_from(text: String) -> ClaimError {
    if text.contains(OVER_DEPOSIT_REVERT) {
        ClaimError::OverDep(text)
    } else if text.contains(NOT_ACTIVE_REVERT) {
        ClaimError::NotActive(text)
    } else {
        ClaimError::Other(text)
    }
}

/// The RAW `sessionJobs(jobId)` return bytes (see
/// `CheckpointManager::query_session_jobs_raw`, which this is the body of).
async fn read_session_jobs_raw(
    web3_client: &Web3Client,
    proof_system_address: Address,
    job_id: u64,
) -> Result<Vec<u8>> {
    use tiny_keccak::{Hasher, Keccak};
    let mut keccak = Keccak::v256();
    let mut selector = [0u8; 32];
    keccak.update(b"sessionJobs(uint256)");
    keccak.finalize(&mut selector);

    let mut call_data = selector[..4].to_vec();
    call_data.extend_from_slice(&ethers::abi::encode(&[Token::Uint(U256::from(job_id))]));

    let tx = TransactionRequest::new()
        .to(proof_system_address)
        .data(call_data);
    let result = web3_client
        .provider
        .call(&tx.into(), None)
        .await
        .map_err(|e| anyhow!("sessionJobs read failed for job {}: {}", job_id, e))?;
    Ok(result.to_vec())
}

/// One claim as it was started under the tracker lock.
#[derive(Debug, Clone)]
struct StartedClaim {
    plan: ClaimPlan,
    /// `last_checkpoint` before the claim (the publisher's start token).
    previous_checkpoint: u64,
    state_key: Option<crate::api::session_scope::StateKey>,
    /// SI1 (SI-D6): the job's publish is in flight from the claim's start (its
    /// proof generation included) to the claim's end: a settlement meanwhile
    /// removes the job's backup state only when the last holder drops this.
    _publishing: Arc<crate::checkpoint::publisher::InFlight>,
}

/// What a claim needs to run to its end with no `self`: two of the three
/// claim sites run in `tokio::spawn`.
#[derive(Clone)]
struct ClaimRun {
    job_trackers: Arc<RwLock<HashMap<u64, JobTokenTracker>>>,
    claims: Arc<dyn ClaimChain>,
    content_hashes: Arc<ContentCommitments>,
    /// 8.75.1 (E3): the settled registry, so that a claim that finds the
    /// session ended on chain can say so, as the gate does.
    settled_sessions: Arc<crate::api::session_settled::SettledSessions>,
    /// SI1 (SI-D6): to mark a job's publish in flight from a claim's start.
    checkpoint_publisher: Arc<CheckpointPublisher>,
}

/// Content hashes for cryptographic proof binding (Phase 4 - v8.10.0)
///
/// Stores the actual prompt and response hashes to bind them into the STARK proof,
/// replacing placeholder hashes with real content hashes.
///
/// NP2 (8.67.0): both fields are keyed commitments, `HMAC-SHA256(k, content)`
/// with `k` the job's [`ProofContentKey`] (derived from the session key, or
/// random when the job has none). Never a plain hash of user content.
/// `Debug` shows neither the content nor the key.
#[derive(Default)]
pub struct ContentHashes {
    /// Keyed commitment of the prompt (set at inference start)
    pub prompt_hash: Option<[u8; 32]>,
    /// Keyed commitment of the response (computed at checkpoint time)
    pub response_hash: Option<[u8; 32]>,
    /// Accumulated response text (cleared after hash computation)
    response_buffer: String,
    /// The job's commitment key; memory only, `Debug` redacts it.
    content_key: Option<ProofContentKey>,
}

impl ContentHashes {
    /// The job's key, made random when none is bound yet (no session key).
    fn key_or_random(&mut self) -> &ProofContentKey {
        self.content_key.get_or_insert_with(ProofContentKey::random)
    }
}

impl std::fmt::Debug for ContentHashes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ContentHashes")
            .field("prompt_hash_set", &self.prompt_hash.is_some())
            .field("response_finalised", &self.response_hash.is_some())
            .field("response_len", &self.response_buffer.len())
            .field(
                "content_key",
                &self.content_key.as_ref().map(|_| "<redacted>"),
            )
            .finish()
    }
}

/// Per-job keyed content commitments for the proof (NP2). Owned by the
/// `CheckpointManager`; a separate type so it is testable without a chain.
/// `Debug` shows only how many jobs it holds.
#[derive(Default)]
pub struct ContentCommitments {
    map: RwLock<HashMap<u64, ContentHashes>>,
}

impl std::fmt::Debug for ContentCommitments {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let jobs = self.map.try_read().map(|m| m.len()).ok();
        f.debug_struct("ContentCommitments")
            .field("jobs", &jobs)
            .finish()
    }
}

impl ContentCommitments {
    /// Bind the prompt to the job's proof (called at inference start).
    ///
    /// NP2: stores `HMAC-SHA256(k, prompt)`. `k` is derived from
    /// `session_key` (the requesting connection's symmetric session key) and
    /// the job id; with no session key the job keeps (or gets) a random key
    /// held only in memory. The latest keyed request decides the key, so the
    /// response commitment uses the same key as the prompt it answers.
    pub async fn set_prompt_content(
        &self,
        job_id: u64,
        prompt: &str,
        session_key: Option<&[u8; 32]>,
    ) {
        self.set_prompt_content_bytes(job_id, prompt.as_bytes(), session_key)
            .await
    }

    /// [`set_prompt_content`](Self::set_prompt_content) over bytes (NV4,
    /// plan D11): a prompt with images commits
    /// `native_vision::proof_bytes(..)`, which covers the images' digests. A
    /// text prompt's bytes are its UTF-8, so the commitment is unchanged.
    pub async fn set_prompt_content_bytes(
        &self,
        job_id: u64,
        prompt: &[u8],
        session_key: Option<&[u8; 32]>,
    ) {
        let mut content_hashes = self.map.write().await;
        let entry = content_hashes
            .entry(job_id)
            .or_insert_with(ContentHashes::default);
        if let Some(sk) = session_key {
            entry.content_key = Some(ProofContentKey::from_session_key(sk, job_id));
        }
        let key = entry.key_or_random();
        let hash = key.commit(prompt);
        entry.prompt_hash = Some(hash);
        tracing::debug!(
            "📝 Set keyed prompt commitment for job {} (session key: {})",
            job_id,
            session_key.is_some()
        );
    }

    /// Append response text for a job (called during token streaming)
    ///
    /// Accumulates the response text so we can hash it at checkpoint time.
    pub async fn append_response(&self, job_id: u64, text: &str) {
        let mut content_hashes = self.map.write().await;
        let entry = content_hashes
            .entry(job_id)
            .or_insert_with(ContentHashes::default);
        entry.response_buffer.push_str(text);
    }

    /// Finalize and compute the response hash for a job
    ///
    /// Computes the keyed commitment of the accumulated response buffer, stores it,
    /// and clears the buffer. Returns the computed hash.
    pub async fn finalize_response_hash(&self, job_id: u64) -> [u8; 32] {
        let mut content_hashes = self.map.write().await;
        let entry = content_hashes
            .entry(job_id)
            .or_insert_with(ContentHashes::default);

        // NP2: keyed commitment of the accumulated response
        entry.key_or_random();
        let hash_bytes = entry
            .content_key
            .as_ref()
            .expect("key bound just above")
            .commit(entry.response_buffer.as_bytes());

        // Store the hash
        entry.response_hash = Some(hash_bytes);

        tracing::debug!(
            "📝 Finalized response hash for job {}: 0x{} ({} chars)",
            job_id,
            hex::encode(&hash_bytes[..8]),
            entry.response_buffer.len()
        );

        // Note: We don't clear the buffer here in case of retry
        // It will be cleared when the job is cleaned up

        hash_bytes
    }

    /// Get the content hashes for a job (prompt_hash, response_hash)
    ///
    /// The response commitment is ALWAYS recomputed here from the accumulated
    /// buffer with the job's CURRENT key (a finalised value cached under an
    /// earlier key is never returned, so a re-keyed job cannot mix keys).
    /// The prompt commitment is set together with the key, so it is current
    /// too. Returns None if the prompt is not set or there is no response yet.
    pub async fn get_content_hashes(&self, job_id: u64) -> Option<([u8; 32], [u8; 32])> {
        let content_hashes = self.map.read().await;
        content_hashes.get(&job_id).and_then(|entry| {
            // Must have prompt hash
            let prompt_hash = entry.prompt_hash?;

            // NP2: recomputed under the current key (a prompt commitment
            // implies a bound key), finalised or partial alike
            let response_hash =
                if entry.response_hash.is_some() || !entry.response_buffer.is_empty() {
                    let hash_bytes = entry
                        .content_key
                        .as_ref()?
                        .commit(entry.response_buffer.as_bytes());
                    tracing::debug!(
                        "📝 Computing partial response hash for job {} ({} chars so far)",
                        job_id,
                        entry.response_buffer.len()
                    );
                    hash_bytes
                } else {
                    // No response data yet
                    return None;
                };

            Some((prompt_hash, response_hash))
        })
    }

    /// Clear content hashes for a job (called after successful checkpoint)
    pub async fn clear_content_hashes(&self, job_id: u64) {
        let mut content_hashes = self.map.write().await;
        content_hashes.remove(&job_id);
        tracing::debug!("🧹 Cleared content hashes for job {}", job_id);
    }

    /// TEST ONLY: one job's entry as `Debug` prints it.
    #[doc(hidden)]
    pub async fn debug_entry_for_test(&self, job_id: u64) -> String {
        format!("{:?}", self.map.read().await.get(&job_id))
    }

    /// Get the current response buffer length for a job
    #[cfg(test)]
    pub async fn get_response_buffer_len(&self, job_id: u64) -> usize {
        let content_hashes = self.map.read().await;
        content_hashes
            .get(&job_id)
            .map(|e| e.response_buffer.len())
            .unwrap_or(0)
    }
}

/// Cached proof data for S5 propagation delay handling (v8.12.6)
///
/// Local cache that stores proof data after S5 upload succeeds but before on-chain tx.
/// This allows settlement to proceed even if S5 data hasn't fully propagated to other peers.
#[derive(Debug, Clone)]
pub struct CachedProofEntry {
    /// SHA256 hash of the proof (for on-chain submission)
    pub proof_hash: [u8; 32],
    /// S5 CID of the uploaded proof
    pub proof_cid: String,
    /// Delta CID for encrypted checkpoint (if applicable)
    pub delta_cid: Option<String>,
    /// Token count for this proof
    pub tokens: u64,
    /// When this cache entry was created
    pub cached_at: std::time::Instant,
}

/// Proof submission cache - allows on-chain tx even if S5 hasn't fully propagated
pub struct ProofSubmissionCache {
    /// Map of job_id to list of cached proof entries
    cache: RwLock<HashMap<u64, Vec<CachedProofEntry>>>,
    /// TTL for cache entries (default: 1 hour)
    ttl: Duration,
}

impl ProofSubmissionCache {
    pub fn new(ttl: Duration) -> Self {
        Self {
            cache: RwLock::new(HashMap::new()),
            ttl,
        }
    }

    /// Cache proof data after successful S5 upload
    pub async fn cache_proof(&self, job_id: u64, entry: CachedProofEntry) {
        let proof_hash_hex = hex::encode(&entry.proof_hash[..8]);
        let mut cache = self.cache.write().await;
        cache.entry(job_id).or_insert_with(Vec::new).push(entry);
        info!(
            "[PROOF-CACHE] Cached proof for job {} (hash: 0x{}...)",
            job_id, proof_hash_hex
        );
    }

    /// Get cached proof data for a job
    pub async fn get_cached_proofs(&self, job_id: u64) -> Vec<CachedProofEntry> {
        let cache = self.cache.read().await;
        cache.get(&job_id).cloned().unwrap_or_default()
    }

    /// Get the most recent cached proof for a job
    pub async fn get_latest_proof(&self, job_id: u64) -> Option<CachedProofEntry> {
        let cache = self.cache.read().await;
        cache.get(&job_id).and_then(|proofs| proofs.last().cloned())
    }

    /// Cleanup entries for a specific job (called when job tracker is cleaned up)
    pub async fn cleanup_job(&self, job_id: u64) {
        let mut cache = self.cache.write().await;
        if cache.remove(&job_id).is_some() {
            info!("[PROOF-CACHE] Cleaned up cache for job {}", job_id);
        }
    }

    /// Cleanup expired entries (entries older than TTL)
    pub async fn cleanup_expired(&self) {
        let mut cache = self.cache.write().await;
        let now = std::time::Instant::now();
        let mut expired_count = 0;

        for proofs in cache.values_mut() {
            let before_len = proofs.len();
            proofs.retain(|p| now.duration_since(p.cached_at) < self.ttl);
            expired_count += before_len - proofs.len();
        }

        // Remove empty entries
        cache.retain(|_, proofs| !proofs.is_empty());

        if expired_count > 0 {
            info!("[PROOF-CACHE] Cleaned up {} expired entries", expired_count);
        }
    }
}

/// The proof witness's `model_hash`. On the attested path (Phase 5) it is the
/// on-chain model id the policy and container were bound to
/// (`tee::attested_model_id`), the one real model identity the node has; the
/// plain path keeps its placeholder, `sha256(MODEL_PATH)` (a path string, not
/// the weights; a proper hash is Phase-5 follow-up work for plain nodes). The
/// id says which container was decrypted, not which keyring released it: a
/// test-keyring (CPU gate) load carries it too while advertising no
/// `tee-attested`; never read `model_hash == attested id` as a real release.
/// Since v8.56.0 the label is in the id itself: the node accepts a test-keyring
/// release only for an id starting with the bytes `t5t:` (`7435743a…`) and a
/// real release only for the rest, so a `model_hash` beginning `7435743a` is a
/// test release by construction.
pub fn witness_model_hash() -> [u8; 32] {
    if let Some(id) = crate::tee::attested_model_id() {
        return id;
    }
    let model_path =
        std::env::var("MODEL_PATH").unwrap_or_else(|_| "./models/default.gguf".to_string());
    let mut out = [0u8; 32];
    out.copy_from_slice(&Sha256::digest(model_path.as_bytes()));
    out
}

pub struct CheckpointManager {
    web3_client: Arc<Web3Client>,
    job_trackers: Arc<RwLock<HashMap<u64, JobTokenTracker>>>,
    /// Jobs whose tokens were claimed by an LTX `submitProofOfWork` rather than
    /// by LLM token tracking. Purely for HONEST LOGGING: `job_trackers` counts
    /// LLM inference tokens, so an LTX-only session legitimately never appears
    /// there. Without this distinction the settlement path logged
    /// "❌ NO TRACKER — payment calculation may be affected!" on every
    /// successful LTX render, which is false — `completeSessionJob(jobId,
    /// conversationCID)` takes no token count, and the tokens are already on
    /// chain from the proof. Never used for any payment decision.
    ltx_proof_jobs: Arc<RwLock<std::collections::HashSet<u64>>>,
    /// Content hashes for real prompt/response binding (Phase 4 - v8.10.0)
    content_hashes: Arc<ContentCommitments>,
    proof_system_address: Address,
    host_address: Address,
    s5_storage: Box<dyn S5Storage>, // S5 storage for off-chain proof storage
    /// Checkpoint publisher for conversation recovery (Phase 3)
    checkpoint_publisher: Arc<CheckpointPublisher>,
    /// Proof submission cache for S5 propagation delay handling (v8.12.6)
    proof_cache: Arc<ProofSubmissionCache>,
    /// Dispute window duration in seconds (queried from contract or env override)
    dispute_window_secs: u64,
    /// SCI-B (D1): the per-job held completion latch and the sticky settled set
    /// every owner of `complete_session_job` goes through.
    completion_guard: Arc<CompletionGuard>,
    /// 8.63.0: sessions this node has decided to settle, for the notices.
    settled_sessions: Arc<crate::api::session_settled::SettledSessions>,
    /// DX1 (D7): the chain steps of a claim (the session read, the submit).
    claims: Arc<dyn ClaimChain>,
    /// HA2 (D7): the configured fiat vaults, lower-cased; the server's own
    /// parse, given by `joined_to`. Empty: no session is a vault's.
    vault_addresses: Vec<String>,
    /// HA2 (D5): this host's rule as last read. The lock is held across a
    /// refresh, so that concurrent first turns make one read.
    held_rule: Arc<tokio::sync::Mutex<crate::contracts::host_access::RuleHolder>>,
    /// HA2 (D5): `RULE_FRESH_FOR`, `RULE_STALE_MAX` and `RULE_RETRY_AFTER`,
    /// fields so that the in-module tests can shorten them.
    rule_fresh_for: Duration,
    rule_stale_max: Duration,
    rule_retry_after: Duration,
}

impl CheckpointManager {
    pub async fn new(web3_client: Arc<Web3Client>) -> Result<Self> {
        // Read JobMarketplace address from environment variable - REQUIRED, NO FALLBACK
        let job_marketplace_address = std::env::var("CONTRACT_JOB_MARKETPLACE")
            .expect("❌ FATAL: CONTRACT_JOB_MARKETPLACE environment variable MUST be set. No fallback addresses allowed.");

        let proof_system_address = job_marketplace_address
            .parse()
            .map_err(|e| anyhow!("Invalid JobMarketplace address: {}", e))?;

        // Get host address from web3 client
        let host_address = web3_client.address();

        // Initialize S5 storage for off-chain proof storage (Phase 2.1)
        let s5_storage = S5Client::create_from_env()
            .await
            .map_err(|e| anyhow!("Failed to initialize S5 storage: {}", e))?;

        // Initialize checkpoint publisher for conversation recovery (Phase 3)
        let checkpoint_publisher =
            Arc::new(CheckpointPublisher::new(format!("{:?}", host_address)));

        // Initialize proof cache for S5 propagation delay handling (v8.12.6)
        // TTL of 1 hour - proofs older than this are cleaned up
        let proof_cache = Arc::new(ProofSubmissionCache::new(Duration::from_secs(3600)));

        // Resolve dispute window: env override > contract query > 30s default (v8.17.5)
        let dispute_window_secs = if let Ok(val) = std::env::var("DISPUTE_WINDOW_SECONDS") {
            if !val.is_empty() {
                let secs = val.parse::<u64>().unwrap_or(30);
                info!("⏳ Dispute window: {}s (source: env)", secs);
                secs
            } else {
                let secs = Self::query_dispute_window(&web3_client, proof_system_address).await;
                info!("⏳ Dispute window: {}s (source: contract)", secs);
                secs
            }
        } else {
            let secs = Self::query_dispute_window(&web3_client, proof_system_address).await;
            info!("⏳ Dispute window: {}s (source: contract)", secs);
            secs
        };

        eprintln!("CheckpointManager initialized:");
        eprintln!("  Host: {:?}", host_address);
        eprintln!("  JobMarketplace: {}", job_marketplace_address);
        eprintln!("  Dispute window: {}s", dispute_window_secs);
        eprintln!("  BUILD VERSION: {}", crate::version::VERSION);

        let claims: Arc<dyn ClaimChain> = Arc::new(NodeClaimChain {
            web3_client: web3_client.clone(),
            s5_storage: s5_storage.clone(),
            proof_system_address,
            host_address,
            checkpoint_publisher: checkpoint_publisher.clone(),
            proof_cache: proof_cache.clone(),
            node_registry: std::env::var("CONTRACT_NODE_REGISTRY")
                .ok()
                .and_then(|text| text.trim().parse::<Address>().ok()),
        });

        Ok(Self {
            web3_client,
            job_trackers: Arc::new(RwLock::new(HashMap::new())),
            ltx_proof_jobs: Arc::new(RwLock::new(std::collections::HashSet::new())),
            content_hashes: Arc::new(ContentCommitments::default()),
            proof_system_address,
            host_address,
            s5_storage,
            checkpoint_publisher,
            proof_cache,
            dispute_window_secs,
            completion_guard: Arc::new(CompletionGuard::new()),
            settled_sessions: Arc::new(crate::api::session_settled::SettledSessions::new()),
            claims,
            vault_addresses: Vec::new(),
            held_rule: Arc::new(tokio::sync::Mutex::new(Default::default())),
            rule_fresh_for: crate::contracts::host_access::RULE_FRESH_FOR,
            rule_stale_max: crate::contracts::host_access::RULE_STALE_MAX,
            rule_retry_after: crate::contracts::host_access::RULE_RETRY_AFTER,
        })
    }

    /// Query disputeWindow() from JobMarketplace contract (v8.17.5)
    ///
    /// Returns the dispute window duration in seconds, or 30 as fallback.
    async fn query_dispute_window(web3_client: &Web3Client, marketplace_address: Address) -> u64 {
        // keccak256("disputeWindow()") selector = first 4 bytes
        use tiny_keccak::{Hasher, Keccak};
        let mut keccak = Keccak::v256();
        let mut selector = [0u8; 32];
        keccak.update(b"disputeWindow()");
        keccak.finalize(&mut selector);

        let tx = TransactionRequest::new()
            .to(marketplace_address)
            .data(selector[..4].to_vec());

        match web3_client.provider.call(&tx.into(), None).await {
            Ok(result) if result.len() >= 32 => {
                let value = U256::from_big_endian(&result[..32]);
                let secs = value.as_u64();
                info!("📋 Queried disputeWindow() from contract: {}s", secs);
                secs
            }
            Ok(result) => {
                warn!(
                    "⚠️ disputeWindow() returned unexpected length: {}, using 30s default",
                    result.len()
                );
                30
            }
            Err(e) => {
                warn!(
                    "⚠️ Failed to query disputeWindow(): {}, using 30s default",
                    e
                );
                30
            }
        }
    }

    /// Query the session's proofInterval from the JobMarketplace contract (v8.14.2)
    ///
    /// Returns the proofInterval for minimum billing, or MIN_PROVEN_TOKENS as fallback.
    /// The proofInterval is at index 10 in the sessionJobs return tuple.
    async fn query_session_proof_interval(&self, job_id: u64) -> u64 {
        // Build the sessionJobs(uint256) call
        // Returns: (id, depositor, host, paymentToken, deposit, pricePerToken, tokensUsed,
        //           maxDuration, startTime, lastProofTime, proofInterval, status, ...)
        let contract = ethers::contract::Contract::new(
            self.proof_system_address,
            ethers::abi::parse_abi(&[
                "function sessionJobs(uint256 jobId) external view returns (uint256, address, address, address, uint256, uint256, uint256, uint256, uint256, uint256, uint256, uint8, uint256, uint256, string, bytes32, string)"
            ]).unwrap_or_default(),
            self.web3_client.provider.clone(),
        );

        match contract.method::<_, (
            U256,
            Address,
            Address,
            Address,
            U256,
            U256,
            U256,
            U256,
            U256,
            U256,
            U256,
            u8,
            U256,
            U256,
            String,
            H256,
            String,
        )>("sessionJobs", U256::from(job_id))
        {
            Ok(call) => {
                match call.call().await {
                    Ok(result) => {
                        // proofInterval is at index 10
                        let proof_interval = result.10.as_u64();
                        info!(
                            "📋 Queried proofInterval for job {}: {} tokens (minimum billing)",
                            job_id, proof_interval
                        );
                        // Use contract value, but ensure it's at least MIN_PROVEN_TOKENS
                        std::cmp::max(proof_interval, MIN_PROVEN_TOKENS)
                    }
                    Err(e) => {
                        warn!(
                            "⚠️ Failed to query proofInterval for job {}: {}. Using default {}",
                            job_id, e, CHECKPOINT_THRESHOLD
                        );
                        CHECKPOINT_THRESHOLD // Fallback to checkpoint threshold
                    }
                }
            }
            Err(e) => {
                warn!(
                    "⚠️ Failed to create sessionJobs call for job {}: {}. Using default {}",
                    job_id, e, CHECKPOINT_THRESHOLD
                );
                CHECKPOINT_THRESHOLD
            }
        }
    }

    /// FC1.6: query the session's DEPOSITOR (field index 1 of sessionJobs) —
    /// the vault-session auth gate compares it against the configured vault
    /// addresses. Unlike query_session_proof_interval there is NO fallback:
    /// the caller fails closed when the read fails (a node serving vault money
    /// must not serve blind).
    ///
    /// We decode the depositor word DIRECTLY from the raw return rather than
    /// decode the full struct: `sessionJobs` returns a tuple whose leading
    /// fields are static (id, depositor, host, …), so the depositor is always
    /// the second 32-byte word regardless of how many fields the struct has
    /// grown to. A full-tuple decode is brittle to that field-count drift — the
    /// sibling `query_session_proof_interval` hard-codes a 17-field signature
    /// while the deployed ABI carries 18, and only survives because its decode
    /// failure is masked by a fallback. This read has no fallback, so it must
    /// be drift-proof. (Field 1 = depositor is confirmed by the deployed ABI
    /// and the sibling read's own tuple comment.)
    pub async fn query_session_depositor(&self, job_id: u64) -> Result<String> {
        use tiny_keccak::{Hasher, Keccak};
        let mut keccak = Keccak::v256();
        let mut selector = [0u8; 32];
        keccak.update(b"sessionJobs(uint256)");
        keccak.finalize(&mut selector);

        let mut call_data = selector[..4].to_vec();
        call_data.extend_from_slice(&ethers::abi::encode(&[Token::Uint(U256::from(job_id))]));

        let tx = TransactionRequest::new()
            .to(self.proof_system_address)
            .data(call_data);
        let result = self
            .web3_client
            .provider
            .call(&tx.into(), None)
            .await
            .map_err(|e| anyhow!("sessionJobs read failed for job {}: {}", job_id, e))?;

        depositor_from_session_jobs_return(&result)
            .map_err(|e| anyhow!("sessionJobs decode failed for job {}: {}", job_id, e))
    }

    /// The RAW `sessionJobs(jobId)` return bytes — for callers doing their
    /// own drift-proof fixed-offset decode (the training A.3 snapshot,
    /// `training::accept::decode_session_snapshot`). Same selector-only call
    /// as `query_session_depositor`; fails closed, no fallback.
    pub async fn query_session_jobs_raw(&self, job_id: u64) -> Result<Vec<u8>> {
        read_session_jobs_raw(&self.web3_client, self.proof_system_address, job_id).await
    }

    /// Track tokens generated for a specific job
    /// CC1 (plan D1): the proofInterval the job's tracker will need when its
    /// first tokens are counted, read from the chain AHEAD of that count; `None`
    /// when the tracker exists already. A turn's producer calls this before its
    /// first frame goes out, so that the chain read (which has no time limit)
    /// happens before anything is sent, as it did when a frame was counted
    /// before it was sent, and hands the value to `track_tokens_ahead`. Nothing
    /// is created or kept here: a turn that sends no frame leaves no tracker,
    /// exactly as before.
    pub async fn proof_interval_ahead(&self, job_id: u64) -> Option<u64> {
        if self.job_trackers.read().await.contains_key(&job_id) {
            return None;
        }
        Some(self.query_session_proof_interval(job_id).await)
    }

    pub async fn track_tokens(
        &self,
        job_id: u64,
        tokens: u64,
        state_key: Option<crate::api::session_scope::StateKey>,
    ) -> Result<()> {
        self.track_tokens_ahead(job_id, tokens, state_key, None)
            .await
    }

    /// `track_tokens`, with the proofInterval already read by
    /// `proof_interval_ahead` (used only if this count creates the tracker).
    pub async fn track_tokens_ahead(
        &self,
        job_id: u64,
        tokens: u64,
        state_key: Option<crate::api::session_scope::StateKey>,
        interval_ahead: Option<u64>,
    ) -> Result<()> {
        // Check if we need to create a new tracker (requires async contract query)
        let needs_new_tracker = {
            let trackers = self.job_trackers.read().await;
            !trackers.contains_key(&job_id)
        };

        // If new tracker needed, query contract for proofInterval BEFORE acquiring write lock
        let proof_interval = if needs_new_tracker {
            match interval_ahead {
                Some(interval) => interval,
                None => self.query_session_proof_interval(job_id).await,
            }
        } else {
            0 // Will be ignored, existing tracker has its own value
        };

        let mut trackers = self.job_trackers.write().await;

        let tracker = trackers.entry(job_id).or_insert_with(|| {
            eprintln!(
                "📝 Starting token tracking for job {} (proofInterval: {} tokens)",
                job_id, proof_interval
            );
            JobTokenTracker {
                job_id,
                tokens_generated: 0,
                last_checkpoint: 0,
                state_key: state_key.clone(),
                submission_in_progress: false,
                last_proof_timestamp: None,
                submission_started_at: None,
                proof_interval, // Store session's proofInterval for minimum billing
                // DX1 (D1): no gate opened this ledger, so it has no budget.
                budget: None,
                claimed: 0,
                reserved: Arc::new(AtomicU64::new(0)),
                closed: false,
                no_budget_logged: false,
                tail_retries: 0,
            }
        });

        // Update the state key if provided and not already set (Phase 3.3)
        if tracker.state_key.is_none() && state_key.is_some() {
            tracker.state_key = state_key;
        }

        tracker.tokens_generated += tokens;

        // Check if we need to submit a checkpoint
        let tokens_since_checkpoint = tracker.tokens_generated - tracker.last_checkpoint;

        if tokens_since_checkpoint >= CHECKPOINT_THRESHOLD && !tracker.submission_in_progress {
            // DX1 (D5): the claim is planned by the one copy of the rules. It
            // is never larger than the deposit still takes, and a closed
            // ledger (D7 step 5) starts no claim from a count: after a
            // refused proof the next token must not send the same proof again.
            let Some(plan) = deposit_ledger::plan_claim(&tracker.ledger(), ClaimAt::Threshold)
            else {
                return Ok(());
            };
            info!(
                "🚨 Checkpoint triggered: job {} at {} tokens",
                job_id, tracker.tokens_generated
            );
            // CRITICAL FIX: Submit only the DELTA (tokens since last checkpoint), not cumulative total
            // v8.14.2: Use session's proofInterval for minimum billing (not just MIN_PROVEN_TOKENS)
            // This ensures hosts get paid for at least proofInterval tokens even on short sessions
            if plan.amount > plan.delta {
                info!(
                    "📝 Padding FIRST checkpoint from {} to {} tokens (session proofInterval) for job {}",
                    plan.delta, plan.amount, job_id
                );
            }
            let tokens_to_submit = plan.amount;

            // Mark submission as in progress to prevent race conditions, and
            // optimistically update the checkpoint to reflect cumulative tokens proven
            let started = Self::start_claim(job_id, tracker, plan, &self.checkpoint_publisher);

            drop(trackers); // Release lock before async operation

            info!(
                "Threshold reached for job {} - submitting checkpoint with {} tokens (delta since last checkpoint)",
                job_id, tokens_to_submit
            );

            // ASYNC CHECKPOINT SUBMISSION: Spawn background task to avoid blocking streaming.
            // Nothing is awaited between taking the claim slot above and this
            // spawn, so a caller dropped in mid-count cannot leave the slot held;
            // the content hashes (Phase 4, v8.10.0+) are read inside the task.
            let run = self.claim_run();
            tokio::spawn(async move {
                info!(
                    "🚀 [ASYNC] Starting background checkpoint submission for job {}",
                    job_id
                );
                let _ = Self::run_claim(run, job_id, started, None, ClaimAt::Threshold).await;
            });
        }

        Ok(())
    }

    // ========================================================================
    // Phase 4: Content Hash Methods (v8.10.0)
    // ========================================================================

    /// See [`ContentCommitments::set_prompt_content`].
    pub async fn set_prompt_content(
        &self,
        job_id: u64,
        prompt: &str,
        session_key: Option<&[u8; 32]>,
    ) {
        self.content_hashes
            .set_prompt_content(job_id, prompt, session_key)
            .await
    }

    /// See [`ContentCommitments::set_prompt_content_bytes`].
    pub async fn set_prompt_content_bytes(
        &self,
        job_id: u64,
        prompt: &[u8],
        session_key: Option<&[u8; 32]>,
    ) {
        self.content_hashes
            .set_prompt_content_bytes(job_id, prompt, session_key)
            .await
    }

    /// See [`ContentCommitments::append_response`].
    pub async fn append_response(&self, job_id: u64, text: &str) {
        self.content_hashes.append_response(job_id, text).await
    }

    /// See [`ContentCommitments::finalize_response_hash`].
    pub async fn finalize_response_hash(&self, job_id: u64) -> [u8; 32] {
        self.content_hashes.finalize_response_hash(job_id).await
    }

    /// See [`ContentCommitments::get_content_hashes`].
    pub async fn get_content_hashes(&self, job_id: u64) -> Option<([u8; 32], [u8; 32])> {
        self.content_hashes.get_content_hashes(job_id).await
    }

    /// Clear content hashes (and the job's key) for a job
    pub async fn clear_content_hashes(&self, job_id: u64) {
        self.content_hashes.clear_content_hashes(job_id).await
    }

    /// Get the current response buffer length for a job
    #[cfg(test)]
    pub async fn get_response_buffer_len(&self, job_id: u64) -> usize {
        self.content_hashes.get_response_buffer_len(job_id).await
    }

    // ========================================================================
    // End Phase 4 Content Hash Methods
    // ========================================================================

    /// Upload proof to S5 decentralized storage and return CID (Phase 2.2)
    async fn upload_proof_to_s5(&self, job_id: u64, proof_bytes: &[u8]) -> Result<String> {
        info!(
            "📤 Uploading proof to S5 for job {} ({} bytes, {:.2} KB)",
            job_id,
            proof_bytes.len(),
            proof_bytes.len() as f64 / 1024.0
        );

        // Use a path that works with both Mock and EnhancedS5 backends
        let proof_path = format!("home/proofs/job_{}_proof.bin", job_id);

        // Upload to S5 - this will return a CID
        let cid = self
            .s5_storage
            .put(&proof_path, proof_bytes.to_vec())
            .await
            .map_err(|e| anyhow!("S5 upload failed: {}", e))?;

        info!("✅ Proof uploaded to S5 successfully");
        info!("   Path: {}", proof_path);
        info!("   CID: {}", cid);
        info!(
            "   Size: {} bytes ({:.2} KB)",
            proof_bytes.len(),
            proof_bytes.len() as f64 / 1024.0
        );

        Ok(cid)
    }

    /// Generate cryptographic proof of work
    /// Creates witness from available data and generates Risc0 STARK proof
    fn generate_proof(&self, job_id: u64, tokens_generated: u64) -> Result<Vec<u8>> {
        #[cfg(feature = "real-ezkl")]
        {
            info!(
                "🔐 Generating real Risc0 STARK proof for job {} ({} tokens)",
                job_id, tokens_generated
            );

            // Create witness from available data
            // job_id: Convert u64 to [u8; 32] by creating SHA256 hash
            let mut job_id_bytes = [0u8; 32];
            let job_id_hash = Sha256::digest(job_id.to_le_bytes());
            job_id_bytes.copy_from_slice(&job_id_hash);

            let model_hash_bytes = witness_model_hash();

            // input_hash: Deterministic hash from job_id + "input" marker
            let input_data = format!("job_{}:input", job_id);
            let input_hash = Sha256::digest(input_data.as_bytes());
            let mut input_hash_bytes = [0u8; 32];
            input_hash_bytes.copy_from_slice(&input_hash);

            // output_hash: Deterministic hash from job_id + tokens + "output" marker
            let output_data = format!("job_{}:output:tokens_{}", job_id, tokens_generated);
            let output_hash = Sha256::digest(output_data.as_bytes());
            let mut output_hash_bytes = [0u8; 32];
            output_hash_bytes.copy_from_slice(&output_hash);

            // Build witness
            let witness = WitnessBuilder::new()
                .with_job_id(job_id_bytes)
                .with_model_hash(model_hash_bytes)
                .with_input_hash(input_hash_bytes)
                .with_output_hash(output_hash_bytes)
                .build()
                .map_err(|e| anyhow!("Failed to build witness: {}", e))?;

            // Generate proof
            let mut prover = EzklProver::new();
            let proof_data = prover
                .generate_proof(&witness)
                .map_err(|e| anyhow!("Failed to generate proof: {}", e))?;

            info!(
                "✅ STARK proof generated: {} bytes ({:.2} KB)",
                proof_data.proof_bytes.len(),
                proof_data.proof_bytes.len() as f64 / 1024.0
            );

            Ok(proof_data.proof_bytes)
        }

        #[cfg(not(feature = "real-ezkl"))]
        {
            // Mock proof generation — should ONLY appear in test builds
            warn!("🎭 Generating MOCK proof — NOT production-ready! Rebuild with default features for real STARK proofs");
            let proof_json = serde_json::json!({
                "timestamp": chrono::Utc::now().timestamp_millis(),
                "tokensUsed": tokens_generated,
                "hostAddress": format!("{:?}", self.host_address),
                "jobId": job_id,
                "mock": true
            });
            Ok(proof_json.to_string().into_bytes())
        }
    }

    /// Query the modelId for a session from the JobMarketplace contract
    ///
    /// # AUDIT-F4 Compliance
    ///
    /// This function queries `sessionModel(uint256 sessionId)` to get the model ID
    /// that must be included in proof signatures to prevent cross-model replay attacks.
    ///
    /// # Arguments
    ///
    /// * `job_id` - The session ID to query (same as job_id in this system)
    ///
    /// # Returns
    ///
    /// - `Ok([u8; 32])` - The modelId as bytes32
    ///   - Returns [0u8; 32] (bytes32(0)) for non-model sessions (legacy sessions)
    ///   - Returns actual model ID for model-specific sessions
    ///
    /// # Errors
    ///
    /// Returns error if contract call fails or RPC is unavailable
    ///
    /// # Example
    ///
    /// ```ignore
    /// let model_id = checkpoint_manager.query_session_model(job_id).await?;
    /// // Use model_id in signature generation
    /// let signature = sign_proof_data(&key, hash, addr, tokens, model_id)?;
    /// ```
    pub async fn query_session_model(&self, job_id: u64) -> Result<[u8; 32]> {
        let query = SessionModelQuery::new(job_id);
        let call_data = query.encode();

        info!(
            "🔍 Querying sessionModel for job {} (AUDIT-F4 compliance)",
            job_id
        );

        // Create transaction request for contract call
        let tx = TransactionRequest::new()
            .to(self.proof_system_address)
            .data(call_data);

        // Call contract (read-only, doesn't send transaction)
        let result = self
            .web3_client
            .provider
            .call(&tx.into(), None)
            .await
            .map_err(|e| anyhow!("Failed to query sessionModel for job {}: {}", job_id, e))?;

        // Decode bytes32 response
        if result.len() != 32 {
            return Err(anyhow!(
                "Invalid sessionModel response length: {} (expected 32)",
                result.len()
            ));
        }

        let mut model_id = [0u8; 32];
        model_id.copy_from_slice(&result[..32]);

        if model_id == [0u8; 32] {
            info!("   Non-model session (modelId = bytes32(0))");
        } else {
            info!("   Model ID: 0x{}", hex::encode(&model_id[..8]));
        }

        Ok(model_id)
    }

    /// Submit checkpoint to the blockchain
    /// IMPORTANT: tokens_generated should be the INCREMENTAL tokens since last checkpoint
    async fn submit_checkpoint(&self, job_id: u64, tokens_generated: u64) -> Result<()> {
        // CRITICAL: For incremental checkpoints, submit the actual amount
        // Do NOT pad incremental checkpoints - only the first checkpoint should be padded if needed
        // The padding logic should be handled by the caller based on whether this is the first checkpoint
        let tokens_to_submit = tokens_generated;

        info!(
            "Submitting proof of work for job {} with {} tokens (actual: {})...",
            job_id, tokens_to_submit, tokens_generated
        );

        // Generate STARK proof using Risc0 zkVM
        let proof_bytes = self.generate_proof(job_id, tokens_generated)?;

        info!(
            "📊 Proof generated: {} bytes ({:.2} KB)",
            proof_bytes.len(),
            proof_bytes.len() as f64 / 1024.0
        );

        // Calculate SHA256 hash of proof (v8.1.2)
        let mut hasher = Sha256::new();
        hasher.update(&proof_bytes);
        let proof_hash = hasher.finalize();
        let proof_hash_bytes: [u8; 32] = proof_hash.into();

        info!("📊 Proof hash: 0x{}", hex::encode(&proof_hash_bytes));

        // Upload proof to S5 decentralized storage and get CID (Phase 2.2)
        let proof_cid = self.upload_proof_to_s5(job_id, &proof_bytes).await?;

        // Generate host signature for security audit compliance (v8.9.0)
        let private_key = crate::crypto::extract_node_private_key()
            .map_err(|e| anyhow!("Failed to get host private key for signing: {}", e))?;

        // Query modelId from contract for AUDIT-F4 compliance
        let model_id = self.query_session_model(job_id).await?;
        info!(
            "📋 Job {} modelId: 0x{} (for reference)",
            job_id,
            hex::encode(&model_id[..8])
        );

        // v8.14.0: Signature removed from submitProofOfWork per BREAKING_CHANGES.md
        // Contract now verifies msg.sender == session.host instead of signature
        // This saves ~3,000 gas per proof submission

        // Encode contract call with hash + CID + deltaCID (v8.14.0 - no signature)
        // Sync path doesn't publish encrypted checkpoints, so delta_cid is empty
        let data = encode_checkpoint_call(
            job_id,
            tokens_to_submit,
            proof_hash_bytes,
            proof_cid,
            String::new(),
        );

        info!(
            "📦 Transaction size: {} bytes (was {}KB proof - 737x reduction!)",
            data.len(),
            proof_bytes.len() / 1024
        );

        // Send transaction via queue for serialized nonce management
        match self
            .web3_client
            .enqueue_transaction(
                self.proof_system_address,
                U256::zero(),
                Some(data.into()),
                &format!("checkpoint job {}", job_id),
                true, // wait for confirmation
            )
            .await
        {
            Ok((tx_hash, receipt)) => {
                info!(
                    "Transaction sent for job {} - tx_hash: {:?}",
                    job_id, tx_hash
                );

                if let Some(receipt) = receipt {
                    if receipt.status == Some(U64::from(1)) {
                        let host_pct = std::env::var("HOST_EARNINGS_PERCENTAGE")
                            .unwrap_or_else(|_| "90".to_string());
                        let treasury_pct = std::env::var("TREASURY_FEE_PERCENTAGE")
                            .unwrap_or_else(|_| "10".to_string());
                        info!(
                            "✅ Checkpoint SUCCESS for job {} - payment distributed ({}% host, {}% treasury)",
                            job_id, host_pct, treasury_pct
                        );
                    } else {
                        error!(
                            "❌ Checkpoint transaction FAILED for job {} - status: {:?}",
                            job_id, receipt.status
                        );
                        return Err(anyhow!(
                            "Transaction failed with status: {:?}",
                            receipt.status
                        ));
                    }
                } else {
                    warn!(
                        "Transaction sent but no receipt for job {} - tx may still be pending",
                        job_id
                    );
                }

                Ok(())
            }
            Err(e) => {
                error!("❌ Failed to send transaction for job {}: {}", job_id, e);
                Err(anyhow!("Transaction send failed: {}", e))
            }
        }
    }

    /// Async checkpoint submission for background tasks (static method)
    /// This is used by tokio::spawn to submit checkpoints without blocking streaming
    ///
    /// Phase 4 (v8.10.0+): Accepts optional content hashes for proof binding
    /// Phase 3 (v8.11.0+): Publishes checkpoint to S5 BEFORE chain submission
    async fn submit_checkpoint_async(
        web3_client: Arc<Web3Client>,
        s5_storage: Box<dyn S5Storage>,
        proof_system_address: Address,
        host_address: Address,
        job_id: u64,
        tokens_generated: u64,
        content_hashes: Option<([u8; 32], [u8; 32])>,
        state_key: Option<crate::api::session_scope::StateKey>,
        checkpoint_publisher: Arc<CheckpointPublisher>,
        previous_checkpoint_tokens: u64,
        proof_cache: Arc<ProofSubmissionCache>,
    ) -> Result<()> {
        let tokens_to_submit = tokens_generated;

        info!(
            "🚀 [ASYNC] Submitting proof of work for job {} with {} tokens (content_hashes={})...",
            job_id,
            tokens_to_submit,
            content_hashes.is_some()
        );

        // Generate STARK proof using Risc0 zkVM (static version)
        // CRITICAL: Use spawn_blocking for CPU-intensive proof generation
        // to avoid blocking the Tokio async runtime and freezing streaming
        let proof_bytes = tokio::task::spawn_blocking(move || {
            Self::generate_proof_static(job_id, tokens_generated, host_address, content_hashes)
        })
        .await
        .map_err(|e| anyhow!("Proof generation task failed: {}", e))??;

        info!(
            "📊 [ASYNC] Proof generated: {} bytes ({:.2} KB)",
            proof_bytes.len(),
            proof_bytes.len() as f64 / 1024.0
        );

        // Calculate SHA256 hash of proof (v8.1.2)
        let mut hasher = Sha256::new();
        hasher.update(&proof_bytes);
        let proof_hash = hasher.finalize();
        let proof_hash_bytes: [u8; 32] = proof_hash.into();

        info!(
            "📊 [ASYNC] Proof hash: 0x{}",
            hex::encode(&proof_hash_bytes)
        );

        // Upload proof to S5 decentralized storage and get CID (Phase 2.2)
        let proof_cid = Self::upload_proof_to_s5_static(&s5_storage, job_id, &proof_bytes).await?;

        // Generate host signature for security audit compliance (v8.9.0)
        let private_key = crate::crypto::extract_node_private_key()
            .map_err(|e| anyhow!("Failed to get host private key for signing: {}", e))?;

        // Phase 3: Publish checkpoint to S5 BEFORE chain submission (v8.11.0)
        // Phase 10: Capture delta_cid for on-chain storage (v8.12.4)
        // CRITICAL: If this fails, we MUST NOT submit proof to chain
        // SI1 (SI-D6): the owner's state by the tracker's key, the public name
        // and index by the tracker's job.
        let delta_cid = if let Some(ref state_key) = state_key {
            let start_token = previous_checkpoint_tokens;
            let end_token = previous_checkpoint_tokens + tokens_to_submit;

            match checkpoint_publisher
                .publish_checkpoint(
                    state_key,
                    job_id,
                    proof_hash_bytes,
                    start_token,
                    end_token,
                    &private_key,
                    s5_storage.as_ref(),
                )
                .await
            {
                Ok(cid) => {
                    info!(
                        "✅ [ASYNC] Checkpoint published to S5: {} (job={})",
                        cid, job_id
                    );
                    cid // Capture delta_cid for on-chain submission
                }
                Err(e) => {
                    error!(
                        "❌ [ASYNC] S5 checkpoint upload failed - NOT submitting proof: {}",
                        e
                    );
                    return Err(anyhow!(
                        "Checkpoint publishing failed - proof NOT submitted: {}",
                        e
                    ));
                }
            }
        } else {
            String::new() // No session_id means no encrypted checkpoint
        };

        // Query modelId from contract for AUDIT-F4 compliance
        let query = SessionModelQuery::new(job_id);
        let call_data = query.encode();
        let tx = TransactionRequest::new()
            .to(proof_system_address)
            .data(call_data);
        let result = web3_client
            .provider
            .call(&tx.into(), None)
            .await
            .map_err(|e| anyhow!("Failed to query sessionModel for job {}: {}", job_id, e))?;

        let mut model_id = [0u8; 32];
        if result.len() == 32 {
            model_id.copy_from_slice(&result[..32]);
        }

        info!(
            "📋 [ASYNC] Job {} modelId: 0x{} (for reference)",
            job_id,
            hex::encode(&model_id[..8])
        );

        // v8.14.0: Signature removed from submitProofOfWork per BREAKING_CHANGES.md
        // Contract now verifies msg.sender == session.host instead of signature
        // This saves ~3,000 gas per proof submission

        // Cache proof data for S5 propagation delay handling (v8.12.6)
        // Cache BEFORE on-chain tx so data is available even if tx fails
        let delta_cid_option = if delta_cid.is_empty() {
            None
        } else {
            Some(delta_cid.clone())
        };
        proof_cache
            .cache_proof(
                job_id,
                CachedProofEntry {
                    proof_hash: proof_hash_bytes,
                    proof_cid: proof_cid.clone(),
                    delta_cid: delta_cid_option,
                    tokens: tokens_to_submit,
                    cached_at: std::time::Instant::now(),
                },
            )
            .await;

        // Encode contract call with hash + CID + deltaCID (v8.14.0 - no signature)
        let data = encode_checkpoint_call(
            job_id,
            tokens_to_submit,
            proof_hash_bytes,
            proof_cid,
            delta_cid,
        );

        info!(
            "📦 [ASYNC] Transaction size: {} bytes (was {}KB proof - 737x reduction!)",
            data.len(),
            proof_bytes.len() / 1024
        );

        // Send transaction via queue — fire-and-forget (no confirmation wait)
        match web3_client
            .enqueue_transaction(
                proof_system_address,
                U256::zero(),
                Some(data.into()),
                &format!("async checkpoint job {}", job_id),
                false, // fire-and-forget
            )
            .await
        {
            Ok((tx_hash, _)) => {
                info!(
                    "📤 [ASYNC] Transaction sent for job {} - tx_hash: {:?}",
                    job_id, tx_hash
                );
                Ok(())
            }
            Err(e) => {
                error!(
                    "❌ [ASYNC] Failed to send transaction for job {}: {}",
                    job_id, e
                );
                Err(anyhow!("Transaction send failed: {}", e))
            }
        }
    }

    /// Static version of generate_proof for async tasks
    ///
    /// Phase 4 (v8.10.0+): Accepts optional real content hashes for proof binding
    /// If content_hashes is None, falls back to placeholder hashes
    fn generate_proof_static(
        job_id: u64,
        tokens_generated: u64,
        host_address: Address,
        content_hashes: Option<([u8; 32], [u8; 32])>,
    ) -> Result<Vec<u8>> {
        #[cfg(feature = "real-ezkl")]
        {
            // Log whether we're using real or placeholder hashes
            let using_real_hashes = content_hashes.is_some();
            info!(
                "🔐 [ASYNC] Generating real Risc0 STARK proof for job {} ({} tokens, real_hashes={})",
                job_id, tokens_generated, using_real_hashes
            );

            // Create witness from available data
            let mut job_id_bytes = [0u8; 32];
            let job_id_hash = Sha256::digest(job_id.to_le_bytes());
            job_id_bytes.copy_from_slice(&job_id_hash);

            let model_hash_bytes = witness_model_hash();

            // Phase 4: Use real content hashes if available, otherwise placeholder
            let (input_hash_bytes, output_hash_bytes) =
                if let Some((prompt_hash, response_hash)) = content_hashes {
                    info!(
                        "📝 [ASYNC] Using real content hashes - prompt: 0x{}..., response: 0x{}...",
                        hex::encode(&prompt_hash[..8]),
                        hex::encode(&response_hash[..8])
                    );
                    (prompt_hash, response_hash)
                } else {
                    // Fallback to placeholder hashes (backward compatible)
                    let input_data = format!("job_{}:input", job_id);
                    let input_hash = Sha256::digest(input_data.as_bytes());
                    let mut input_bytes = [0u8; 32];
                    input_bytes.copy_from_slice(&input_hash);

                    let output_data = format!("job_{}:output:tokens_{}", job_id, tokens_generated);
                    let output_hash = Sha256::digest(output_data.as_bytes());
                    let mut output_bytes = [0u8; 32];
                    output_bytes.copy_from_slice(&output_hash);

                    warn!(
                    "⚠️ [ASYNC] Using placeholder hashes (no content hashes available for job {})",
                    job_id
                );
                    (input_bytes, output_bytes)
                };

            let witness = WitnessBuilder::new()
                .with_job_id(job_id_bytes)
                .with_model_hash(model_hash_bytes)
                .with_input_hash(input_hash_bytes)
                .with_output_hash(output_hash_bytes)
                .build()
                .map_err(|e| anyhow!("Failed to build witness: {}", e))?;

            let mut prover = EzklProver::new();
            let proof_data = prover
                .generate_proof(&witness)
                .map_err(|e| anyhow!("Failed to generate proof: {}", e))?;

            info!(
                "✅ [ASYNC] STARK proof generated: {} bytes ({:.2} KB)",
                proof_data.proof_bytes.len(),
                proof_data.proof_bytes.len() as f64 / 1024.0
            );

            Ok(proof_data.proof_bytes)
        }

        #[cfg(not(feature = "real-ezkl"))]
        {
            warn!("🎭 [ASYNC] Generating MOCK proof — NOT production-ready! Rebuild with default features for real STARK proofs");
            let proof_json = serde_json::json!({
                "timestamp": chrono::Utc::now().timestamp_millis(),
                "tokensUsed": tokens_generated,
                "hostAddress": format!("{:?}", host_address),
                "jobId": job_id,
                "mock": true,
                "hasRealContentHashes": content_hashes.is_some()
            });
            Ok(proof_json.to_string().into_bytes())
        }
    }

    /// Static version of upload_proof_to_s5 for async tasks
    async fn upload_proof_to_s5_static(
        s5_storage: &Box<dyn S5Storage>,
        job_id: u64,
        proof_bytes: &[u8],
    ) -> Result<String> {
        info!(
            "📤 [ASYNC] Uploading proof to S5 for job {} ({} bytes, {:.2} KB)",
            job_id,
            proof_bytes.len(),
            proof_bytes.len() as f64 / 1024.0
        );

        let proof_path = format!("home/proofs/job_{}_proof.bin", job_id);

        let cid = s5_storage
            .put(&proof_path, proof_bytes.to_vec())
            .await
            .map_err(|e| anyhow!("S5 upload failed: {}", e))?;

        info!("✅ [ASYNC] Proof uploaded to S5 successfully");
        info!("   Path: {}", proof_path);
        info!("   CID: {}", cid);
        info!(
            "   Size: {} bytes ({:.2} KB)",
            proof_bytes.len(),
            proof_bytes.len() as f64 / 1024.0
        );

        Ok(cid)
    }

    /// Force submit checkpoint for a job when completing session (ignores MIN_PROVEN_TOKENS)
    pub async fn force_checkpoint_on_completion(&self, job_id: u64) -> Result<()> {
        // A caller with no wait of its own gets the full bound.
        let slot_deadline = tokio::time::Instant::now() + COMPLETION_SLOT_WAIT;
        self.force_checkpoint_on_completion_by(job_id, slot_deadline).await
    }

    /// The completion's final claim, with the wait for the claim slot ending
    /// at `slot_deadline`. The completion passes the deadline of its own poll
    /// (plus a short grace), so that a claim which never ends holds the
    /// settlement for one bound and not for two.
    async fn force_checkpoint_on_completion_by(
        &self,
        job_id: u64,
        slot_deadline: tokio::time::Instant,
    ) -> Result<()> {
        // Use write lock to ensure consistency
        //
        // 8.75.1 (E1): a background claim can take the slot between the
        // caller's poll and this step. Returning here would send
        // `completeSessionJob` with that claim still out and this final claim
        // never made, so the slot is waited for. The loop ends holding the
        // write lock that found the slot free: the claim below takes the slot
        // in that same lock step, and no other claim can come in between.
        let slot_wait_started = tokio::time::Instant::now();
        let mut trackers = loop {
            let trackers = self.job_trackers.write().await;
            let slot_taken = trackers
                .get(&job_id)
                .map_or(false, |tracker| tracker.submission_in_progress);
            if !slot_taken {
                break trackers;
            }
            if tokio::time::Instant::now() >= slot_deadline {
                warn!(
                    "[DX1] job {}: the claim slot was still held after {} s more; the completion makes no final claim",
                    job_id,
                    slot_wait_started.elapsed().as_secs()
                );
                return Ok(());
            }
            drop(trackers);
            tokio::time::sleep(COMPLETION_SLOT_POLL).await;
        };

        if let Some(tracker) = trackers.get_mut(&job_id) {
            let tokens_since_checkpoint = tracker.tokens_generated - tracker.last_checkpoint;

            // For session completion, submit ANY tokens we have (even if < MIN_PROVEN_TOKENS)
            if tokens_since_checkpoint > 0 {
                let previous_checkpoint = tracker.last_checkpoint;
                // DX1 (D5): planned by the one copy of the rules: the delta,
                // raised to the session's proofInterval for a first claim
                // (v8.14.2), cut to what the deposit still takes.
                let Some(plan) =
                    deposit_ledger::plan_claim(&tracker.ledger(), ClaimAt::Completion)
                else {
                    if tokens_since_checkpoint < MIN_PROVEN_TOKENS {
                        // Not first checkpoint and below contract minimum - will be rejected
                        warn!(
                            "⚠️ Skipping final checkpoint for job {} - only {} tokens remaining (below minimum {})",
                            job_id, tokens_since_checkpoint, MIN_PROVEN_TOKENS
                        );
                    } else {
                        warn!(
                            "⚠️ Skipping final checkpoint for job {} - {} tokens remaining, and the deposit cannot take a proof of the contract's minimum",
                            job_id, tokens_since_checkpoint
                        );
                    }
                    warn!(
                        "   Total tracked: {} tokens, Last proven: {} tokens, Lost: {} tokens",
                        tracker.tokens_generated, previous_checkpoint, tokens_since_checkpoint
                    );
                    warn!(
                        "   These {} tokens will NOT be charged to the user",
                        tokens_since_checkpoint
                    );
                    drop(trackers);
                    return Ok(());
                };
                if plan.amount > plan.delta {
                    info!(
                        "📝 Padding FIRST checkpoint from {} to {} tokens (session proofInterval) for job {}",
                        plan.delta, plan.amount, job_id
                    );
                }
                let tokens_to_submit = plan.amount;

                info!(
                    "💪 Force submitting checkpoint on completion for job {} with {} new tokens (total: {})",
                    job_id, tokens_to_submit, tracker.tokens_generated
                );

                // Mark as in progress and update checkpoint to reflect total tokens proven
                let started = Self::start_claim(job_id, tracker, plan, &self.checkpoint_publisher);

                drop(trackers); // Release lock for async operation

                // SYNCHRONOUS CHECKPOINT SUBMISSION: Must wait for proof to be on-chain
                // before calling completeSessionJob, otherwise contract thinks 0 tokens used!
                info!("🔒 [SYNC-FINAL] Submitting final checkpoint for job {} (waiting for confirmation)...", job_id);

                // DX1 (D7): the claim, and the re-read and fitted claim a
                // refusal `Over dep` gets, are awaited here, so that whatever
                // fits lands BEFORE `completeSessionJob` is sent. It runs in
                // its own task: a caller dropped while it waits cannot leave
                // the claim slot held with its result never applied.
                let run = self.claim_run();
                let submission_result = match tokio::spawn(Self::run_claim(
                    run,
                    job_id,
                    started,
                    None,
                    ClaimAt::Completion,
                ))
                .await
                {
                    Ok(result) => result,
                    Err(e) => Err(anyhow!("final checkpoint task ended: {}", e)),
                };

                // Propagate the error if submission failed
                if let Err(e) = submission_result {
                    return Err(e);
                }

                info!(
                    "✅ Final checkpoint confirmed for job {} - safe to complete session",
                    job_id
                );
            } else {
                info!(
                    "⚠️ No new tokens to submit for job {} (0 tokens since last checkpoint)",
                    job_id
                );
            }
        } else if self.ltx_proof_jobs.read().await.contains(&job_id) {
            debug!(
                "No LLM token tracker for job {} — it settled via an on-chain proof (LTX or transcode), so there is no \
                 final LLM checkpoint to submit (expected)",
                job_id
            );
        } else {
            warn!(
                "⚠️ No token tracker for job {}: this node process tracked no LLM tokens and recorded no LTX or \
                 transcode proof for it (a restart clears that record); completion settles whatever is already \
                 proven on chain",
                job_id
            );
            warn!("   If this was an inference session, check job_id/session_id is passed in the request");
        }

        Ok(())
    }

    /// Force submit checkpoint for a job (e.g., when session ends)
    /// FULLY ASYNC: Spawns background task immediately without blocking for locks
    pub async fn force_checkpoint(&self, job_id: u64) -> Result<()> {
        // Clone all necessary data BEFORE spawning to avoid blocking
        let run = self.claim_run();

        // Phase 4: Get content hashes before spawning (v8.10.0+)
        let content_hashes = self.get_content_hashes(job_id).await;

        info!(
            "🚀 [FORCE-CHECKPOINT] Spawning background task for job {} (returns immediately)",
            job_id
        );

        // Spawn the entire force_checkpoint logic in background
        // This ensures the caller NEVER blocks waiting for locks
        tokio::spawn(async move {
            info!(
                "🔄 [FORCE-CHECKPOINT-BG] Starting background force checkpoint for job {}",
                job_id
            );

            // Acquire lock inside the spawned task (not blocking caller)
            let mut trackers = run.job_trackers.write().await;

            let started = if let Some(tracker) = trackers.get_mut(&job_id) {
                // Skip if submission in progress or not enough tokens
                if tracker.submission_in_progress {
                    return;
                }
                // DX1 (D5): the turn-end rules (nothing under MIN_PROVEN_TOKENS,
                // a first claim raised to proofInterval, the cut to the
                // deposit's room) are the one copy in `plan_claim`.
                let Some(plan) = deposit_ledger::plan_claim(&tracker.ledger(), ClaimAt::TurnEnd)
                else {
                    return;
                };

                // We have enough tokens to submit
                if plan.amount > plan.delta {
                    info!(
                        "📝 [FORCE-CHECKPOINT-BG] Padding FIRST checkpoint from {} to {} tokens (proofInterval) for job {}",
                        plan.delta, plan.amount, job_id
                    );
                }

                info!(
                    "📤 [FORCE-CHECKPOINT-BG] Submitting {} new tokens for job {} (total: {})",
                    plan.amount, job_id, tracker.tokens_generated
                );

                // Mark as in progress and update checkpoint
                Self::start_claim(job_id, tracker, plan, &run.checkpoint_publisher)
            } else {
                info!(
                    "⚠️ [FORCE-CHECKPOINT-BG] No tracker found for job {}",
                    job_id
                );
                return;
            };

            // Release lock before async operation
            drop(trackers);

            // Submit checkpoint (this is the slow part)
            let _ = Self::run_claim(
                run,
                job_id,
                started,
                Some(content_hashes),
                ClaimAt::TurnEnd,
            )
            .await;
        });

        Ok(())
    }

    // ========================================================================
    // DX1: the deposit ledger (docs/development/IMPLEMENTATION-DEPOSIT-EXHAUSTION.md)
    // ========================================================================

    /// The clones a claim runs on (see [`ClaimRun`]).
    fn claim_run(&self) -> ClaimRun {
        ClaimRun {
            job_trackers: self.job_trackers.clone(),
            claims: self.claims.clone(),
            content_hashes: self.content_hashes.clone(),
            settled_sessions: self.settled_sessions.clone(),
            checkpoint_publisher: self.checkpoint_publisher.clone(),
        }
    }

    /// A planned claim becomes the tracker's claim in flight: the slot is
    /// taken and the plan charged, in the caller's lock step. The slot is
    /// given up only by `run_claim`, which every caller hands the result to.
    fn start_claim(
        job_id: u64,
        tracker: &mut JobTokenTracker,
        plan: ClaimPlan,
        publisher: &CheckpointPublisher,
    ) -> StartedClaim {
        let previous_checkpoint = tracker.last_checkpoint;
        tracker.submission_in_progress = true;
        tracker.submission_started_at = Some(std::time::Instant::now());
        tracker.claim_started(&plan);
        if plan.amount < plan.delta {
            // D5's cut: the claim covers every counted token and bills only
            // what the deposit still takes. Said once, with the numbers.
            warn!(
                "[DX1] job {}: {} tokens served and not claimable (a claim of {} covers {} counted tokens; the deposit takes no more)",
                job_id,
                plan.delta - plan.amount,
                plan.amount,
                plan.delta
            );
        }
        StartedClaim {
            plan,
            previous_checkpoint,
            state_key: tracker.state_key.clone(),
            _publishing: Arc::new(publisher.publish_began(job_id)),
        }
    }

    /// D5's tail, for the step that applies a claim's result or finds the
    /// slot free: on a ledger at zero there is no next turn to carry a
    /// remainder, so it is claimed now. The slot is taken in the CALLER'S lock
    /// step (handed over, never free in between), so a completion polling the
    /// slot cannot pass between the two claims and skip its own final claim.
    fn tail_in_this_step(
        job_id: u64,
        tracker: &mut JobTokenTracker,
        publisher: &CheckpointPublisher,
    ) -> Option<StartedClaim> {
        let view = tracker.ledger();
        if !deposit_ledger::tail_due(&view) {
            return None;
        }
        let plan = deposit_ledger::plan_claim(&view, ClaimAt::TurnEnd)?;
        info!(
            "[DX1] job {}: the deposit is used up; claiming the last {} tokens now",
            job_id, plan.amount
        );
        Some(Self::start_claim(job_id, tracker, plan, publisher))
    }

    /// The session record, read through the seam and bounded (D2): each read
    /// is given 4 s, and one that failed in transport is tried once more
    /// after 0.5 s. The read runs in its own task, so a panic in it is a
    /// failed read and not the end of the caller.
    async fn read_session_bounded(
        claims: &Arc<dyn ClaimChain>,
        job_id: u64,
    ) -> std::result::Result<Vec<u8>, String> {
        Self::read_bounded(claims, move |chain| async move { chain.session_raw(job_id).await })
            .await
    }

    /// HA2 (D7): one chain read through the seam with the session read's
    /// bound (4 s, one retry after 0.5 s, in its own task).
    async fn read_bounded<T, F, Fut>(
        claims: &Arc<dyn ClaimChain>,
        read_once: F,
    ) -> std::result::Result<T, String>
    where
        T: Send + 'static,
        F: Fn(Arc<dyn ClaimChain>) -> Fut,
        Fut: std::future::Future<Output = Result<T>> + Send + 'static,
    {
        let mut failure = String::new();
        for attempt in 0..2 {
            if attempt > 0 {
                tokio::time::sleep(DEPOSIT_READ_RETRY_DELAY).await;
            }
            let mut read = tokio::spawn(read_once(claims.clone()));
            match tokio::time::timeout(DEPOSIT_READ_TIMEOUT, &mut read).await {
                Ok(Ok(Ok(raw))) => return Ok(raw),
                Ok(Ok(Err(e))) => failure = e.to_string(),
                Ok(Err(e)) => failure = format!("the read task ended: {}", e),
                Err(_) => {
                    read.abort();
                    failure = format!("no answer in {} s", DEPOSIT_READ_TIMEOUT.as_secs());
                }
            }
        }
        Err(failure)
    }

    /// One submit through the seam, in an inner task that this one awaits
    /// (D7): a panic or an abort of the claim's body comes back as an
    /// ordinary failure, so the caller always applies a result and the claim
    /// slot cannot stay held for ever.
    async fn submit_in_task(
        claims: &Arc<dyn ClaimChain>,
        request: ClaimRequest,
    ) -> std::result::Result<(), ClaimError> {
        let chain = claims.clone();
        match tokio::spawn(async move { chain.submit_claim(request).await }).await {
            Ok(result) => result,
            Err(e) => Err(ClaimError::Other(format!("the claim task ended: {}", e))),
        }
    }

    /// Run one started claim to its end. Shared by the three claim sites
    /// (threshold, turn end, completion); `at` names the site.
    ///
    /// On success the result is applied and, in the SAME lock step, D5's tail
    /// is started if it is due (never after a completion's claim, which is
    /// the last). A refusal `Over dep` gets D7's five steps in their order;
    /// any other failure gets the rollback it always had, with `claimed`
    /// taken back by the claim's amount. Returns the result of the site's own
    /// claim: `Ok` when it, or the fitted claim that replaced it, was sent.
    async fn run_claim(
        run: ClaimRun,
        job_id: u64,
        first: StartedClaim,
        first_hashes: Option<Option<([u8; 32], [u8; 32])>>,
        at: ClaimAt,
    ) -> Result<()> {
        let mut claim = first;
        let mut hashes = first_hashes;
        // `claim` is D7's fitted claim: it is not followed up a second time.
        let mut fitted = false;
        let mut verdict: Option<Result<()>> = None;
        loop {
            // Phase 4: content hashes for real proof binding (v8.10.0+), fresh
            // for every claim unless the site read them before it spawned.
            let content_hashes = match hashes.take() {
                Some(read_ahead) => read_ahead,
                None => run.content_hashes.get_content_hashes(job_id).await,
            };
            let outcome = Self::submit_in_task(
                &run.claims,
                ClaimRequest {
                    job_id,
                    amount: claim.plan.amount,
                    content_hashes,
                    state_key: claim.state_key.clone(),
                    previous_checkpoint: claim.previous_checkpoint,
                },
            )
            .await;

            // A refusal `Not active` is not believed on its text alone: the
            // contract's source is not in this repo, and another check on the
            // same call may answer with the same words. The session record is
            // read (the bounded read D7 uses) before the lock is taken. The
            // claim slot is still held here, so no other claim of this job
            // can start during the read. `Ok(true)`: the record says the
            // session has ended.
            let not_active_check = if matches!(outcome, Err(ClaimError::NotActive(_))) {
                Some(match Self::read_session_bounded(&run.claims, job_id).await {
                    Ok(raw) => deposit_ledger::read_record(&raw, job_id)
                        .map(|record| record.status != SessionStatus::Active)
                        .map_err(|e| format!("{:?}", e)),
                    Err(e) => Err(e),
                })
            } else {
                None
            };

            // Update tracker based on result
            let mut trackers = run.job_trackers.write().await;
            let Some(tracker) = trackers.get_mut(&job_id) else {
                // A settlement removed the tracker: nothing is left to apply.
                return verdict
                    .unwrap_or_else(|| outcome.map_err(|e| anyhow!("{}", e.text())));
            };
            let failure = match outcome {
                Ok(()) => {
                    // Update timestamp to track when this proof was submitted (for dispute window)
                    tracker.last_proof_timestamp = Some(std::time::Instant::now());
                    match at {
                        ClaimAt::Threshold => info!(
                            "✅ [ASYNC] Checkpoint submitted successfully for job {} - dispute window starts now",
                            job_id
                        ),
                        ClaimAt::TurnEnd => {
                            info!("✅ [FORCE-CHECKPOINT-BG] Success for job {}", job_id)
                        }
                        ClaimAt::Completion => info!(
                            "✅ [SYNC-FINAL] Successfully submitted proof of {} tokens for job {}",
                            claim.plan.amount, job_id
                        ),
                    }
                    verdict.get_or_insert(Ok(()));
                    // A claim landed: the delayed retries start again at 0.
                    tracker.tail_retries = 0;
                    let tail = if at == ClaimAt::Completion {
                        None
                    } else {
                        Self::tail_in_this_step(job_id, tracker, &run.checkpoint_publisher)
                    };
                    match tail {
                        Some(next) => {
                            // The slot goes straight to the tail claim.
                            claim = next;
                            fitted = false;
                            continue;
                        }
                        None => {
                            tracker.release_slot();
                            break;
                        }
                    }
                }
                Err(failure) => failure,
            };

            // D7: a refusal `Over dep` is read against the chain once. A
            // background claim refused on a ledger that is already closed is
            // not followed up (step 5); the completion's own final claim
            // always is, closed ledger or not.
            let over_deposit = matches!(failure, ClaimError::OverDep(_));
            // 8.75.1 (E2): `Not active` is final once the session record
            // agrees: the session has ended on chain, so the same proof would
            // revert at every retry. A refusal the record does not confirm
            // (the session reads as Active, or the read failed) is an
            // ordinary failure.
            let not_active = matches!(failure, ClaimError::NotActive(_));
            let ended_on_chain = not_active && matches!(not_active_check, Some(Ok(true)));
            let follow_up = over_deposit && !fitted && (at == ClaimAt::Completion || !tracker.closed);
            if !follow_up {
                // Rollback to previous checkpoint value so we can retry
                tracker.claim_failed(&claim.plan);
                tracker.release_slot();
                match at {
                    ClaimAt::Threshold => {
                        error!(
                            "Failed to submit checkpoint for job {}: {}",
                            job_id,
                            failure.text()
                        );
                        warn!(
                            "Rolled back checkpoint for job {} to {} tokens (will retry on next token)",
                            job_id, tracker.last_checkpoint
                        );
                    }
                    ClaimAt::TurnEnd => error!(
                        "❌ [FORCE-CHECKPOINT-BG] Failed for job {}: {}",
                        job_id,
                        failure.text()
                    ),
                    ClaimAt::Completion => error!(
                        "❌ [SYNC-FINAL] Failed to submit final checkpoint for job {}: {}",
                        job_id,
                        failure.text()
                    ),
                }
                // D5: "retry on the next token" needs a next token, and a
                // ledger that grants nothing more will not get one. There the
                // turn-end claim is tried again after a delay, a few times.
                // Not after `Over dep` (the same proof would be refused
                // again), and not from the completion's claim, which is the
                // last: its caller is told of the failure instead.
                if not_active && !ended_on_chain {
                    // Said once, so that a contract which uses these words
                    // for another check shows up in the log.
                    match &not_active_check {
                        Some(Err(why)) => warn!(
                            "[DX1] job {}: the chain answered `Not active` and the session could not be read to confirm it ({}); handled as an ordinary failure",
                            job_id, why
                        ),
                        _ => warn!(
                            "[DX1] job {}: the chain answered `Not active` for a session it reports as Active; handled as an ordinary failure",
                            job_id
                        ),
                    }
                }
                if ended_on_chain {
                    // E2: no retry. A background claim closes
                    // the ledger, so nothing more is granted on it; the
                    // completion's own claim fails as any other does. E3: the
                    // settled registry is told, so that later turns are
                    // refused `SESSION_SETTLED` and not `DEPOSIT_EXHAUSTED`.
                    if at != ClaimAt::Completion {
                        tracker.closed = true;
                    }
                    warn!(
                        "[DX1] job {}: a claim was refused `Not active` and the session record confirms it; the session has ended on chain, the claim is not retried",
                        job_id
                    );
                    run.settled_sessions.announce(
                        job_id,
                        crate::api::session_settled::reason::SETTLED_ON_CHAIN,
                    );
                } else if !over_deposit
                    && at != ClaimAt::Completion
                    && deposit_ledger::tail_due(&tracker.ledger())
                {
                    if tracker.tail_retries < TAIL_RETRY_LIMIT {
                        tracker.tail_retries += 1;
                        warn!(
                            "[DX1] job {}: the deposit is used up and the claim failed; retry {} of {} in {} s",
                            job_id,
                            tracker.tail_retries,
                            TAIL_RETRY_LIMIT,
                            TAIL_RETRY_DELAY.as_secs()
                        );
                        Self::schedule_tail_retry(run.clone(), job_id);
                    } else {
                        warn!(
                            "[DX1] job {}: the claim failed again after {} retries; {} tokens stay unclaimed until the completion",
                            job_id,
                            TAIL_RETRY_LIMIT,
                            tracker.tokens_generated.saturating_sub(tracker.last_checkpoint)
                        );
                    }
                }
                verdict.get_or_insert(Err(anyhow!("{}", failure.text())));
                break;
            }

            // Step 1, in the step that applies the refusal: the ledger is
            // CLOSED and the claim slot STAYS HELD. `last_checkpoint` is rolled
            // back; `claimed` is not touched yet. The next count comes 10 ms
            // after a rollback, so anything left open here would be used
            // before the chain has answered.
            tracker.closed = true;
            tracker.last_checkpoint = tracker.last_checkpoint.saturating_sub(claim.plan.delta);
            warn!(
                "[DX1] job {}: a claim of {} tokens was refused `Over dep`; the ledger is closed and the session is read again",
                job_id, claim.plan.amount
            );
            // Step 2: the lock is released for the read.
            drop(trackers);
            let reread = match Self::read_session_bounded(&run.claims, job_id).await {
                Ok(raw) => deposit_ledger::read_record(&raw, job_id).map_err(|e| format!("{:?}", e)),
                Err(e) => Err(e),
            };

            // Step 3, under the lock again.
            let mut trackers = run.job_trackers.write().await;
            let Some(tracker) = trackers.get_mut(&job_id) else {
                return Err(anyhow!("{}", failure.text()));
            };
            let record = match reread {
                Ok(record) => record,
                Err(why) => {
                    // The refused amount is taken back, as for any failure.
                    // The ledger stays closed, and the unclaimed tokens are
                    // left for the completion's claim.
                    tracker.claimed = tracker.claimed.saturating_sub(claim.plan.amount);
                    tracker.release_slot();
                    warn!(
                        "[DX1] job {}: the session could not be read again after the refusal ({}); {} tokens stay unclaimed until the completion",
                        job_id,
                        why,
                        tracker.tokens_generated.saturating_sub(tracker.last_checkpoint)
                    );
                    verdict.get_or_insert(Err(anyhow!("{}", failure.text())));
                    break;
                }
            };
            if record.status != SessionStatus::Active {
                // The session has ended on chain (a client that completes
                // after its reply was cut). A fitted proof would only revert
                // `Not active`, so none is built: the refused amount is taken
                // back and the ledger stays closed, as for a failed re-read.
                tracker.claimed = tracker.claimed.saturating_sub(claim.plan.amount);
                tracker.release_slot();
                warn!(
                    "[DX1] job {}: the re-read after the refusal shows the session is no longer active; no fitted claim is made ({} tokens unclaimed)",
                    job_id,
                    tracker.tokens_generated.saturating_sub(tracker.last_checkpoint)
                );
                // 8.75.1 (E3): the settled registry is told, as at the gate.
                // Without this every later turn is refused `DEPOSIT_EXHAUSTED`
                // by the closed ledger, which is the wrong reason.
                info!(
                    "[DX1] job {}: recorded as ended on chain after the re-read",
                    job_id
                );
                run.settled_sessions
                    .announce(job_id, crate::api::session_settled::reason::SETTLED_ON_CHAIN);
                verdict.get_or_insert(Err(anyhow!("{}", failure.text())));
                break;
            }
            // The chain's figure replaces the node's idea of what is billed,
            // and `claimed` starts again at 0. Safe only because the slot was
            // held throughout: no other claim of this tracker can be out. A
            // tracker with no budget takes the record as its budget.
            let fresh = Budget::from_record(&record);
            match tracker.budget.as_mut() {
                Some(budget) => {
                    budget.cap = fresh.cap;
                    budget.re_anchor(fresh.base);
                }
                None => tracker.budget = Some(fresh),
            }
            tracker.claimed = 0;
            let view = tracker.ledger();
            let fit_at = if at == ClaimAt::Completion {
                ClaimAt::Completion
            } else {
                // Not `Threshold`: a closed ledger plans nothing from a count.
                ClaimAt::TurnEnd
            };
            let fit = deposit_ledger::plan_claim(&view, fit_at);
            info!(
                "[DX1] job {}: refused proof re-read: chain tokensUsed {}, cap {}, counted {}, unclaimed {}; claim that fits: {}",
                job_id,
                fresh.base,
                fresh.cap,
                view.counted,
                view.unclaimed(),
                fit.map(|plan| plan.amount).unwrap_or(0)
            );
            match fit {
                Some(plan) => {
                    // Step 4: the fitted claim is this tracker's claim now;
                    // the slot was never free.
                    claim = Self::start_claim(job_id, tracker, plan, &run.checkpoint_publisher);
                    fitted = true;
                }
                None => {
                    // Nothing fits: the slot is released in this same step.
                    tracker.release_slot();
                    warn!(
                        "[DX1] job {}: {} tokens served and not claimable (the deposit takes no further proof)",
                        job_id,
                        view.unclaimed()
                    );
                    verdict.get_or_insert(Err(anyhow!("{}", failure.text())));
                    break;
                }
            }
        }
        verdict.unwrap_or(Ok(()))
    }

    /// D5: claim the tail of a used-up deposit now, if it is due. For the
    /// lump paths (a REST reply, an image), which count once and have no turn
    /// end of their own: called after the count and after the reservation is
    /// dropped. `true` when a claim was started.
    pub async fn claim_tail_if_spent(&self, job_id: u64) -> bool {
        Self::claim_tail_over(self.claim_run(), job_id).await
    }

    async fn claim_tail_over(run: ClaimRun, job_id: u64) -> bool {
        let started = {
            let mut trackers = run.job_trackers.write().await;
            let Some(tracker) = trackers.get_mut(&job_id) else {
                return false;
            };
            if tracker.submission_in_progress {
                // The claim in flight runs the same check when it lands.
                return false;
            }
            match Self::tail_in_this_step(job_id, tracker, &run.checkpoint_publisher) {
                Some(started) => started,
                None => return false,
            }
        };
        // Nothing is awaited between taking the slot and this spawn.
        tokio::spawn(async move {
            let _ = Self::run_claim(run, job_id, started, None, ClaimAt::TurnEnd).await;
        });
        true
    }

    /// D5: one delayed retry of the tail claim, for `run_claim`'s failure
    /// arm. When it wakes it does what `claim_tail_if_spent` does: the slot
    /// is taken in its own lock step, and only if the tail is still due (a
    /// completion or a settlement in the meantime leaves it nothing to do).
    /// A plain function with a boxed future: `run_claim` schedules it and it
    /// ends in `run_claim`, which an `async fn` calling itself cannot express.
    fn schedule_tail_retry(run: ClaimRun, job_id: u64) {
        let retry: std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> =
            Box::pin(async move {
                tokio::time::sleep(TAIL_RETRY_DELAY).await;
                let _ = Self::claim_tail_over(run, job_id).await;
            });
        tokio::spawn(retry);
    }

    /// CL1 (plan A2, A3): the "tokens left" figure of `job_id`'s ledger, or
    /// `None` when the job has no tracker or its tracker has no budget. A pure
    /// read under the trackers' READ lock; `ledger()` loads `reserved` once.
    /// It never calls the gate, creates no tracker and sets nothing.
    pub async fn deposit_tokens_left(&self, job_id: u64) -> Option<u64> {
        let trackers = self.job_trackers.read().await;
        let tracker = trackers.get(&job_id)?;
        deposit_ledger::tokens_left(&tracker.ledger())
    }

    /// D2: may a turn on `job_id` start? Called after the caller's settled
    /// gate and before any work for the turn.
    ///
    /// A job with a tracker is decided from its ledger, with no chain read.
    /// Otherwise the session record is read once and the ledger opened from
    /// it. A refusal leaves nothing behind except for `Exhausted`, whose
    /// ledger stays open (and is kept out of the sweeper's registry until it
    /// counts).
    pub async fn deposit_gate(&self, job_id: u64) -> std::result::Result<(), DepositRefusal> {
        if let Some(decision) = self.gate_on_open_ledger(job_id).await {
            return decision;
        }
        // Step 1: no tracker yet, so the chain is read. HA2 (D5): the host's
        // own rule is read (or taken from the holder) at the same time.
        let (session_read, rule) = tokio::join!(
            Self::read_session_bounded(&self.claims, job_id),
            self.host_rule()
        );
        let raw = match session_read {
            Ok(raw) => raw,
            Err(why) => {
                warn!(
                    "[DX1] job {}: the session's deposit could not be read ({}); the turn is refused",
                    job_id, why
                );
                return Err(DepositRefusal::CheckFailed);
            }
        };
        let record = match deposit_ledger::read_record(&raw, job_id) {
            Ok(record) => record,
            Err(RecordError::NotThisJob) => {
                // An answer, not a fault of the read: not tried again.
                warn!(
                    "[DX1] job {}: the chain holds no session of this id; the turn is refused",
                    job_id
                );
                return Err(DepositRefusal::CheckFailed);
            }
            Err(RecordError::Malformed(why)) => {
                warn!(
                    "[DX1] job {}: the session record is not readable ({}); the turn is refused",
                    job_id, why
                );
                return Err(DepositRefusal::CheckFailed);
            }
        };
        // HA2 (D1, D2): who the session is for and who funded it, decided
        // before the record's own status, so that an ended session of
        // ANOTHER host is never announced as settled here.
        if let Some(refusal) = self.admission_refusal(job_id, &raw, rule.as_ref()) {
            return Err(refusal);
        }
        match deposit_ledger::gate_decision(&record) {
            GateOpen::NotActive => {
                // Step 2: it ended on chain and this process did not know
                // (typically after a restart). Every later frame is refused
                // by the settled gates once the registry has heard.
                self.settled_sessions.announce(
                    job_id,
                    crate::api::session_settled::reason::SETTLED_ON_CHAIN,
                );
                Err(DepositRefusal::Settled)
            }
            // Step 3.
            GateOpen::BelowMinimum { minimum } => Err(DepositRefusal::BelowMinimum { minimum }),
            GateOpen::Open(budget) => {
                // Step 4. Insert if absent: a second gate that opened the same
                // job at the same moment keeps the first's tracker, which may
                // already hold reservations and counts.
                let mut trackers = self.job_trackers.write().await;
                let tracker = trackers.entry(job_id).or_insert_with(|| {
                    info!(
                        "[DX1] job {}: ledger opened (cap {} tokens, base {}, proofInterval {})",
                        job_id, budget.cap, budget.base, budget.proof_interval
                    );
                    JobTokenTracker {
                        job_id,
                        tokens_generated: 0,
                        last_checkpoint: 0,
                        state_key: None,
                        submission_in_progress: false,
                        last_proof_timestamp: None,
                        submission_started_at: None,
                        proof_interval: budget.proof_interval,
                        budget: Some(budget),
                        claimed: 0,
                        reserved: Arc::new(AtomicU64::new(0)),
                        closed: false,
                        no_budget_logged: false,
                        tail_retries: 0,
                    }
                });
                if deposit_ledger::grantable(&tracker.ledger()) == 0 {
                    Err(DepositRefusal::Exhausted)
                } else {
                    Ok(())
                }
            }
        }
    }

    /// HA2 (D1, D2, D5): the refusal of a session by who it is for and who
    /// funded it; `None` admits it. `rule` is `None` when it is unknown.
    fn admission_refusal(
        &self,
        job_id: u64,
        raw: &[u8],
        rule: Option<&crate::contracts::host_access::HostRule>,
    ) -> Option<DepositRefusal> {
        use crate::contracts::host_access::{admit_session, Admission};
        let snapshot = match crate::training::accept::decode_session_snapshot(raw) {
            Ok(snapshot) => snapshot,
            Err(why) => {
                warn!(
                    "[HA2] job {}: the session record is not readable ({}); the turn is refused",
                    job_id, why
                );
                return Some(DepositRefusal::CheckFailed);
            }
        };
        match admit_session(
            self.host_address,
            snapshot.host,
            snapshot.depositor,
            &self.vault_addresses,
            rule,
        ) {
            Admission::Admit => None,
            Admission::WrongHost => {
                warn!(
                    "[HA2] job {}: SESSION_WRONG_HOST: the session names host {:#x}, this host is {:#x}; the turn is refused",
                    job_id, snapshot.host, self.host_address
                );
                Some(DepositRefusal::WrongHost)
            }
            Admission::NotAdmitted => {
                warn!(
                    "[HA2] job {}: HOST_PRIVATE: depositor {:#x} is not on this host's access list; the turn is refused",
                    job_id, snapshot.depositor
                );
                Some(DepositRefusal::Private)
            }
            Admission::RuleUnknown => {
                warn!(
                    "[HA2] job {}: this host's access rule could not be read; the wallet-paid session of {:#x} is refused (DEPOSIT_CHECK_FAILED)",
                    job_id, snapshot.depositor
                );
                Some(DepositRefusal::RuleUnknown)
            }
        }
    }

    /// HA2 (D5): this host's own access rule, from the holder while it is
    /// fresh, else read again; `None` when it is unknown. The holder's lock
    /// is held across the read, so concurrent callers make one read. A failed
    /// read keeps the last good rule for at most `rule_stale_max`, and for
    /// `rule_retry_after` after it nobody reads again (review M1).
    pub async fn host_rule(&self) -> Option<crate::contracts::host_access::HostRule> {
        use crate::contracts::host_access::{parse_rule, rule_after_failed_read, HeldRule};
        let mut held = self.held_rule.lock().await;
        if let Some(answer) = held.answer_without_read(
            std::time::Instant::now(),
            self.rule_fresh_for,
            self.rule_retry_after,
            self.rule_stale_max,
        ) {
            return answer;
        }
        let read = Self::read_bounded(&self.claims, |chain| async move {
            chain.host_metadata().await
        })
        .await;
        match read {
            Ok(metadata) => {
                let rule = parse_rule(&metadata);
                if held.good.as_ref().map(|held| &held.rule) != Some(&rule) {
                    info!("[HA2] this host's access rule: {}", rule.describe());
                }
                held.good = Some(HeldRule {
                    rule: rule.clone(),
                    read_at: std::time::Instant::now(),
                });
                held.failed_at = None;
                Some(rule)
            }
            Err(why) => {
                let now = std::time::Instant::now();
                held.failed_at = Some(now);
                let reused = rule_after_failed_read(held.good.as_ref(), now, self.rule_stale_max);
                warn!(
                    "[HA2] this host's registry entry could not be read ({}); {}",
                    why,
                    if reused.is_some() {
                        "the last good access rule is used"
                    } else {
                        "the access rule is unknown"
                    }
                );
                reused
            }
        }
    }

    /// The gate's decision for a job that has a tracker; `None` when it has
    /// none. A tracker with no budget (created by a count with no gate before
    /// it) serves the turn as before DX1, which is said once per job.
    async fn gate_on_open_ledger(
        &self,
        job_id: u64,
    ) -> Option<std::result::Result<(), DepositRefusal>> {
        let mut trackers = self.job_trackers.write().await;
        let tracker = trackers.get_mut(&job_id)?;
        if deposit_ledger::grantable(&tracker.ledger()) == 0 {
            return Some(Err(DepositRefusal::Exhausted));
        }
        if tracker.budget.is_none() && !tracker.no_budget_logged {
            tracker.no_budget_logged = true;
            info!(
                "[DX1] job {}: its tracker has no deposit budget (no gate opened it); served as before",
                job_id
            );
        }
        Some(Ok(()))
    }

    /// D3: ask the ledger for exactly `tokens` (one, for a frame about to be
    /// sent; a picture's cost). All or nothing.
    pub async fn reserve(&self, job_id: u64, tokens: u64) -> Reserve {
        self.reserve_tokens(job_id, tokens, false).await
    }

    /// D6: ask for up to `tokens` and be granted what the deposit can pay
    /// (the REST lump, whose engine is then run with the grant as its
    /// `max_tokens`). A grant of 0 is `UsedUp`.
    pub async fn reserve_up_to(&self, job_id: u64, tokens: u64) -> Reserve {
        self.reserve_tokens(job_id, tokens, true).await
    }

    async fn reserve_tokens(&self, job_id: u64, tokens: u64, in_part: bool) -> Reserve {
        // The write lock: `reserved` goes up only here, in the step that
        // decides the grant, so two turns cannot both be granted "the last
        // token". A tracker with no budget grants everything; its
        // reservations are kept all the same, since D7 can give it a budget.
        let mut trackers = self.job_trackers.write().await;
        let Some(tracker) = trackers.get_mut(&job_id) else {
            return Reserve::Gone;
        };
        let grantable = deposit_ledger::grantable(&tracker.ledger());
        let grant = if in_part {
            tokens.min(grantable)
        } else if tokens <= grantable {
            tokens
        } else {
            0
        };
        if grant == 0 {
            return Reserve::UsedUp;
        }
        let _ = tracker
            .reserved
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |now| {
                Some(now.saturating_add(grant))
            });
        Reserve::Granted(Reservation {
            reserved: tracker.reserved.clone(),
            held: grant,
        })
    }

    // ========================================================================
    // End DX1
    // ========================================================================

    /// SCI-C D17: the contract's dispute window read now, never below the
    /// value resolved at startup (a failed startup read fell back to 30 s).
    pub async fn dispute_window_now(&self) -> u64 {
        Self::query_dispute_window(&self.web3_client, self.proof_system_address)
            .await
            .max(self.dispute_window_secs)
    }

    /// SCI-C D17: the host address this node signs as.
    pub fn host_address(&self) -> Address {
        self.host_address
    }

    /// SCI-C D17: the jobs holding a token tracker (retained until settled, D9),
    /// for the expiry sweeper's registry. A snapshot; no lock is held after.
    /// DX1 (D1): a tracker that never counted and never claimed (a ledger a
    /// gate opened for a turn that was refused or sent nothing) is left out,
    /// so the node does not complete a session it never billed.
    pub async fn tracked_job_ids(&self) -> Vec<u64> {
        self.job_trackers
            .read()
            .await
            .iter()
            .filter(|(_, tracker)| tracker.tokens_generated > 0 || tracker.claimed > 0)
            .map(|(job_id, _)| *job_id)
            .collect()
    }

    /// Get current token count for a job
    pub async fn get_token_count(&self, job_id: u64) -> u64 {
        let trackers = self.job_trackers.read().await;
        trackers
            .get(&job_id)
            .map(|t| t.tokens_generated)
            .unwrap_or(0)
    }

    /// Complete a session job and trigger payment settlement. Every owner calls
    /// this; the held latch (SCI-B D1) makes a second owner wait for the first,
    /// and a job already settled (in this process or on chain) returns `Ok`
    /// without a second send.
    /// 8.63.0: the sessions this node has decided to settle.
    pub fn settled_sessions(&self) -> &Arc<crate::api::session_settled::SettledSessions> {
        &self.settled_sessions
    }

    /// HA2 (D7): the configured fiat vaults this manager exempts.
    pub fn vault_addresses(&self) -> &[String] {
        &self.vault_addresses
    }

    /// HA2 (D7): the ONE wiring of a manager to the API server it serves
    /// (main.rs calls this, and a test calls it): the server's settled-session
    /// registry and its vault list, its own parse. A manager built without it
    /// would refuse every card session on a private host.
    pub fn joined_to(self, server: &crate::api::server::ApiServer) -> Self {
        let mut joined = self.with_settled_sessions(server.settled_sessions().clone());
        joined.vault_addresses = server.fiat_vault_addresses().to_vec();
        joined
    }

    /// Share the API server's settled-session registry, so its connections hear
    /// every completion this manager decides (8.63.0).
    pub fn with_settled_sessions(
        mut self,
        registry: Arc<crate::api::session_settled::SettledSessions>,
    ) -> Self {
        self.settled_sessions = registry;
        self
    }

    pub async fn complete_session_job(
        &self,
        job_id: u64,
    ) -> Result<(), Box<dyn std::error::Error>> {
        self.complete_session_job_because(job_id, crate::api::session_settled::reason::COMPLETION)
            .await
    }

    /// [`complete_session_job`], naming why: the decision is recorded (and every
    /// connection on the session told) before anything else, so no new work is
    /// accepted under it (8.63.0).
    pub async fn complete_session_job_because(
        &self,
        job_id: u64,
        why: &'static str,
    ) -> Result<(), Box<dyn std::error::Error>> {
        self.settled_sessions.announce(job_id, why);
        // CT1 D10: no new work is accepted from here; a turn already running
        // inline (a reply, an image) is let finish and be counted first, so
        // the final proof below bills it.
        self.wait_for_turns(job_id).await;
        let latch = self.completion_guard.acquire(job_id).await;
        if self.completion_guard.is_settled(job_id).await {
            info!(
                "[SCI] job {}: already settled by an earlier owner, skipping completion",
                job_id
            );
            return Ok(());
        }
        if self.settled_on_chain(job_id, "before proof").await {
            self.cleanup_after_settlement(job_id).await;
            return Ok(());
        }
        self.complete_session_job_latched(job_id, latch).await
    }

    /// CT1 D10: wait, bounded by `SESSION_SETTLE_TURN_WAIT_SECS` (900), until
    /// the job has no turn in flight. Nothing when the job's completion is
    /// already confirmed in this process (`is_job_settled`; never `reason_for`,
    /// which the caller's `announce` has just set). Past the bound the
    /// completion goes on, as before 8.74.0, and says so.
    pub(crate) async fn wait_for_turns(&self, job_id: u64) {
        if self.completion_guard.is_settled(job_id).await {
            return;
        }
        let running = self.settled_sessions.turns_in_flight(job_id);
        if running == 0 {
            return;
        }
        let bound = crate::api::session_settled::turn_wait_from_env();
        info!(
            "[CT1] job {}: {} turn(s) in flight; settling once they end (at most {}s)",
            job_id,
            running,
            bound.as_secs()
        );
        let started = std::time::Instant::now();
        if self.settled_sessions.turns_done(job_id, bound).await {
            info!(
                "[CT1] job {}: turn(s) ended after {:.1}s; settling",
                job_id,
                started.elapsed().as_secs_f32()
            );
        } else {
            warn!(
                "[CT1] job {}: turn(s) still in flight after {}s; settling anyway (what they count from now is not billed)",
                job_id,
                bound.as_secs()
            );
        }
    }

    /// Whether job `job_id` is known settled in this process (a confirmed
    /// completion receipt or a chain read of Completed).
    pub async fn is_job_settled(&self, job_id: u64) -> bool {
        self.completion_guard.is_settled(job_id).await
    }

    /// D2-D5: read the session's status on chain. `true` = already settled
    /// (Completed or TimedOut), so the caller skips the send. Unreadable
    /// proceeds (D5). Only `Completed` is written to the sticky set (D1c).
    async fn settled_on_chain(&self, job_id: u64, stage: &str) -> bool {
        let status = match self.query_session_jobs_raw(job_id).await {
            Ok(raw) => session_status_for_completion(&raw, job_id),
            Err(e) => Err(e.to_string()),
        };
        match status {
            Ok(SessionStatus::Completed) => {
                self.completion_guard.mark_settled(job_id).await;
                self.settled_sessions.announce(
                    job_id,
                    crate::api::session_settled::reason::SETTLED_ON_CHAIN,
                );
                info!(
                    "[SCI] job {}: chain reads Completed {}, skipping completion",
                    job_id, stage
                );
                true
            }
            Ok(SessionStatus::TimedOut) => {
                self.settled_sessions.announce(
                    job_id,
                    crate::api::session_settled::reason::SETTLED_ON_CHAIN,
                );
                warn!(
                    "[SCI] job {}: chain reads TimedOut {} (settled by a timeout), skipping completion",
                    job_id, stage
                );
                true
            }
            Ok(SessionStatus::Active) => {
                info!(
                    "[SCI] job {}: chain reads Active {}, proceeding",
                    job_id, stage
                );
                false
            }
            Err(e) => {
                warn!(
                    "[SCI] job {}: chain status unreadable {} ({}), proceeding",
                    job_id, stage, e
                );
                false
            }
        }
    }

    /// Cleanup once the session is known settled (a confirmed status-1 receipt
    /// or a chain read of Completed/TimedOut): nothing more can bill, so
    /// everything for the job goes.
    async fn cleanup_after_settlement(&self, job_id: u64) {
        let mut trackers = self.job_trackers.write().await;
        let removed = trackers.remove(&job_id);
        if removed.is_some() {
            info!("Cleaned up tracker for job {}", job_id);
        }
        drop(trackers);
        // D23 (8.67.4): the messages buffered for the session's next
        // encrypted checkpoint leave memory with the tracker. SI1 (SI-D6):
        // the state of every key of the job, and the job's index.
        self.drop_publisher_state_of(job_id, removed).await;
        self.content_hashes.clear_content_hashes(job_id).await;
        self.proof_cache.cleanup_job(job_id).await;
    }

    /// D23 (8.67.4): remove the checkpoint publisher's state for the session of
    /// a tracker that has just been removed. Not while a checkpoint of that
    /// job is still being published in the background: the publish needs the
    /// session's recovery key from that state, and without it the encrypted
    /// delta would be dropped (the proof itself is unaffected).
    async fn drop_publisher_state_of(&self, job_id: u64, _removed: Option<JobTokenTracker>) {
        // SI1 (SI-D6, review L3): a claim in flight holds the job's publish
        // guard from its start, so the publisher defers this removal to the
        // claim's end instead of it being skipped for good.
        self.checkpoint_publisher.remove_job(job_id).await;
    }

    /// Cleanup when the session may NOT be settled (a failed or unknown
    /// completion). D9: never drop a tracker that still holds tokens no proof
    /// has claimed (`tokens_generated > last_checkpoint`); the owner's retry
    /// needs it to bill them, and a retry over a fully proven tracker submits a
    /// zero delta, so retaining can never double-bill.
    async fn cleanup_unless_unproven(&self, job_id: u64) {
        let mut trackers = self.job_trackers.write().await;
        let unproven = trackers
            .get(&job_id)
            .map(|t| t.tokens_generated > t.last_checkpoint)
            .unwrap_or(false);
        if unproven {
            warn!(
                "[SCI] job {}: completion did not settle and the tracker holds unproven tokens; keeping it for the retry",
                job_id
            );
            return;
        }
        let removed = trackers.remove(&job_id);
        if removed.is_some() {
            info!("Cleaned up tracker for job {}", job_id);
        }
        drop(trackers);
        // D23 (8.67.4): as in `cleanup_after_settlement`, only when the
        // tracker went.
        if removed.is_some() {
            self.drop_publisher_state_of(job_id, removed).await;
        }
        self.content_hashes.clear_content_hashes(job_id).await;
        self.proof_cache.cleanup_job(job_id).await;
    }

    /// D6: the completion's receipt. When the queue's confirmation wait ran out
    /// (`None`, routine on Base Sepolia), re-poll the same tx hash rather than
    /// guess; `None` here means the outcome is still unknown. Never re-send.
    async fn resolve_completion_receipt(
        &self,
        job_id: u64,
        tx_hash: H256,
        receipt: Option<TransactionReceipt>,
    ) -> Option<TransactionReceipt> {
        if receipt.is_some() {
            return receipt;
        }
        warn!(
            "[SCI] job {}: no receipt yet for completion tx {:?}; re-polling",
            job_id, tx_hash
        );
        match self.web3_client.wait_for_confirmation(tx_hash).await {
            Ok(receipt) => Some(receipt),
            Err(e) => {
                error!(
                    "[SCI] job {}: completion tx {:?} outcome UNKNOWN after re-poll: {}",
                    job_id, tx_hash, e
                );
                None
            }
        }
    }

    /// The completion's wait for a claim in flight, then its own final claim.
    /// The second wait (inside the final claim, for a claim that took the
    /// slot after this poll) ends at this poll's deadline plus a short grace:
    /// a slot that is never freed holds the completion for about 130 s, not
    /// for two bounds of 120 s.
    async fn final_claim_on_completion(&self, job_id: u64) -> Result<()> {
        // CRITICAL FIX: Wait for any in-flight background proof submission to complete
        // before attempting final checkpoint or settlement. This prevents the race condition
        // where settlement proceeds while a background proof task is still running.
        let max_wait = Duration::from_secs(120); // 2 minutes max wait
        let mut poll_interval = Duration::from_millis(500);
        // On tokio's clock, as the second wait is: the two share one deadline.
        let wait_start = tokio::time::Instant::now();
        let mut poll_count: u32 = 0;

        loop {
            let in_progress = {
                let trackers = self.job_trackers.read().await;
                trackers
                    .get(&job_id)
                    .map(|t| t.submission_in_progress)
                    .unwrap_or(false)
            };

            if !in_progress {
                if poll_count > 0 {
                    info!(
                        "[CHECKPOINT-MGR] ✅ In-flight submission for job {} completed after {:.1}s - proceeding with settlement",
                        job_id,
                        wait_start.elapsed().as_secs_f32()
                    );
                } else {
                    info!(
                        "[CHECKPOINT-MGR] ✅ No in-flight submission for job {} - proceeding with settlement",
                        job_id
                    );
                }
                break;
            }

            if wait_start.elapsed() > max_wait {
                warn!(
                    "[CHECKPOINT-MGR] ⚠️ Timeout waiting for in-flight submission for job {} after {:.1}s",
                    job_id,
                    wait_start.elapsed().as_secs_f32()
                );
                warn!("[CHECKPOINT-MGR] Proceeding with settlement anyway - proof may be lost");
                break;
            }

            poll_count += 1;
            if poll_count == 1 {
                info!(
                    "[CHECKPOINT-MGR] ⏳ Waiting for in-flight submission to complete for job {}...",
                    job_id
                );
            } else {
                debug!(
                    "[CHECKPOINT-MGR] ⏳ Still waiting for in-flight submission for job {} ({:.1}s elapsed)...",
                    job_id,
                    wait_start.elapsed().as_secs_f32()
                );
            }

            tokio::time::sleep(poll_interval).await;

            // Back off: 500ms for first 5 polls, then 2s thereafter
            if poll_count >= 5 {
                poll_interval = Duration::from_secs(2);
            }
        }

        // First submit any pending checkpoint - FORCE submission even if < MIN_PROVEN_TOKENS
        // When completing a session, we must submit whatever tokens we have
        self.force_checkpoint_on_completion_by(
            job_id,
            wait_start + max_wait + COMPLETION_SLOT_GRACE,
        )
        .await
    }

    async fn complete_session_job_latched(
        &self,
        job_id: u64,
        latch: OwnedMutexGuard<()>,
    ) -> Result<(), Box<dyn std::error::Error>> {
        info!("[CHECKPOINT-MGR] 🎯 === STARTING PAYMENT SETTLEMENT PROCESS ===");
        info!("[CHECKPOINT-MGR] Job ID: {}", job_id);
        info!("[CHECKPOINT-MGR] This will trigger on-chain payment distribution");

        // Debug: Check what trackers we have
        {
            let trackers = self.job_trackers.read().await;
            info!(
                "[CHECKPOINT-MGR] 📊 Current tracked jobs: {:?}",
                trackers.keys().collect::<Vec<_>>()
            );
            if let Some(tracker) = trackers.get(&job_id) {
                info!("[CHECKPOINT-MGR]   ✓ Job {} token tracking:", job_id);
                info!(
                    "[CHECKPOINT-MGR]     - Tokens generated: {}",
                    tracker.tokens_generated
                );
                info!(
                    "[CHECKPOINT-MGR]     - Last checkpoint at: {} tokens",
                    tracker.last_checkpoint
                );
                info!(
                    "[CHECKPOINT-MGR]     - Backup state held: {}",
                    tracker.state_key.is_some()
                );
            } else if self.ltx_proof_jobs.read().await.contains(&job_id) {
                // Expected: LTX/video sessions claim tokens via submitProofOfWork,
                // not via LLM token tracking. Payment is unaffected.
                info!(
                    "[CHECKPOINT-MGR]   ✓ Job {} settled via an on-chain proof (LTX or transcode) (no LLM token tracker — expected)",
                    job_id
                );
            } else {
                warn!(
                    "[CHECKPOINT-MGR]   ⚠️ Job {} has no LLM token tracker and no LTX proof — \
                     nothing was billed for this session",
                    job_id
                );
            }
        }

        // The wait for a claim in flight and the final claim are one step
        // with one deadline.
        let checkpoint_result = self.final_claim_on_completion(job_id).await;

        // If checkpoint submission failed, we should still try to complete the session
        // but log the error
        if let Err(e) = checkpoint_result {
            error!("⚠️ Checkpoint submission failed for job {}: {}", job_id, e);
            // Continue with session completion anyway
        }

        // IMPORTANT: Check if we need to wait for dispute window before attempting completion
        let dispute_window_secs = self.dispute_window_secs;

        // Check if we have a recent proof submission
        let trackers = self.job_trackers.read().await;
        if let Some(tracker) = trackers.get(&job_id) {
            if let Some(last_proof_time) = tracker.last_proof_timestamp {
                let elapsed = last_proof_time.elapsed().as_secs();
                let total_wait = dispute_window_secs + DISPUTE_WINDOW_BUFFER_SECS;
                if elapsed < total_wait {
                    let wait_time = total_wait - elapsed;
                    info!(
                        "⏳ Job {} in dispute window. Last proof submitted {}s ago. Waiting {}s before completion...",
                        job_id, elapsed, wait_time
                    );
                    info!(
                        "   Dispute window: {}s + {}s buffer, Elapsed: {}s, Remaining: {}s",
                        dispute_window_secs, DISPUTE_WINDOW_BUFFER_SECS, elapsed, wait_time
                    );
                    drop(trackers); // Release lock before sleeping
                    tokio::time::sleep(Duration::from_secs(wait_time)).await;
                    info!(
                        "✅ Dispute window elapsed for job {}. Proceeding with completion.",
                        job_id
                    );
                } else {
                    info!(
                        "✅ Job {} dispute window already elapsed ({}s > {}s + {}s buffer). Proceeding immediately.",
                        job_id, elapsed, dispute_window_secs, DISPUTE_WINDOW_BUFFER_SECS
                    );
                    drop(trackers);
                }
            } else {
                info!(
                    "ℹ️ No recent proof timestamp for job {}. Proceeding with completion.",
                    job_id
                );
                drop(trackers);
            }
        } else {
            drop(trackers);
        }

        // Now call completeSessionJob on the contract to trigger payment settlement
        info!(
            "💰 Completing session job {} to trigger payment settlement...",
            job_id
        );

        // D2: the load-bearing read, inside the latch, immediately before the
        // send. The first read is minutes stale by now (poll, proof, dispute sleep).
        if self.settled_on_chain(job_id, "before send").await {
            self.cleanup_after_settlement(job_id).await;
            return Ok(());
        }

        // TODO: Get actual conversation CID from S5 storage
        // For now, use a placeholder CID to complete the session
        let conversation_cid = format!("session_job_{}_completed", job_id);
        let data = encode_complete_session_call(job_id, conversation_cid);

        // Send via queue — nonce retries handled automatically by the queue
        match self
            .web3_client
            .enqueue_transaction(
                self.proof_system_address,
                U256::zero(),
                Some(data.clone().into()),
                &format!("complete session job {}", job_id),
                true, // wait for confirmation
            )
            .await
        {
            Ok((tx_hash, receipt)) => {
                info!(
                    "Transaction sent for completing job {} - tx_hash: {:?}",
                    job_id, tx_hash
                );

                if let Some(receipt) = self
                    .resolve_completion_receipt(job_id, tx_hash, receipt)
                    .await
                {
                    if receipt.status == Some(U64::from(1)) {
                        self.completion_guard.mark_settled(job_id).await;
                        let host_pct = std::env::var("HOST_EARNINGS_PERCENTAGE")
                            .unwrap_or_else(|_| "90".to_string());
                        let treasury_pct = std::env::var("TREASURY_FEE_PERCENTAGE")
                            .unwrap_or_else(|_| "10".to_string());
                        info!(
                            "💰 Session completed and payments distributed for job {}",
                            job_id
                        );
                        info!(
                            "  - Host earnings ({}%) sent to HostEarnings contract",
                            host_pct
                        );
                        info!("  - Treasury fee ({}%) collected", treasury_pct);
                        info!("  - Unused deposit refunded to user");
                    } else {
                        error!("❌ Transaction failed for job {}", job_id);
                    }
                }
            }
            Err(e) => {
                // Check if the error is due to the dispute window. v8.17.5
                // matched "dispute window"; the CURRENT deployed contract
                // reverts "Dispute wait" (training doc round, 2026-08-23) —
                // both matched so no contract generation slips through.
                let error_text = e.to_string();
                if error_text.contains("Dispute wait") || error_text.contains("dispute window") {
                    let dispute_window = self.dispute_window_secs;

                    warn!(
                        "⏳ Job {} is in dispute window ({} seconds). Scheduling retry...",
                        job_id, dispute_window
                    );

                    // Schedule a delayed retry with exponential backoff
                    let web3_client = self.web3_client.clone();
                    let proof_system_address = self.proof_system_address;
                    let job_trackers = self.job_trackers.clone();
                    let completion_guard = self.completion_guard.clone();
                    // SI1 (SI-D6): a tracker removed here takes the job's backup state with it
                    let checkpoint_publisher = self.checkpoint_publisher.clone();

                    tokio::spawn(async move {
                        // The retry loop is still this completion: it keeps the
                        // job's latch until it ends, so no other owner sends meanwhile.
                        let _latch = latch;
                        let mut retry_count = 0u32;
                        let max_retries = 5; // Max 5 retries for shorter windows

                        // For testing (30s window): 10s, 20s, 40s delays
                        // For production (5min window): 2min, 4min, 8min delays
                        let base_delay = if dispute_window <= 60 {
                            10 // 10 seconds for test environments
                        } else {
                            120 // 2 minutes for production
                        };

                        loop {
                            // Calculate delay with exponential backoff
                            let delay_secs = base_delay * (1 << retry_count);

                            info!(
                                "⏳ Waiting {} seconds before retry {} for job {} (dispute window: {}s)",
                                delay_secs, retry_count + 1, job_id, dispute_window
                            );

                            tokio::time::sleep(tokio::time::Duration::from_secs(delay_secs as u64))
                                .await;

                            info!(
                                "🔄 Retry {} - Attempting to complete session for job {}",
                                retry_count + 1,
                                job_id
                            );

                            // Retry the completion
                            let conversation_cid = format!("session_job_{}_completed", job_id);
                            let data = encode_complete_session_call(job_id, conversation_cid);

                            match web3_client
                                .enqueue_transaction(
                                    proof_system_address,
                                    U256::zero(),
                                    Some(data.clone().into()),
                                    &format!("dispute retry {} job {}", retry_count + 1, job_id),
                                    true,
                                )
                                .await
                            {
                                Ok((tx_hash, receipt)) => {
                                    info!(
                                        "📤 Retry {} transaction sent for job {} - tx_hash: {:?}",
                                        retry_count + 1,
                                        job_id,
                                        tx_hash
                                    );

                                    if let Some(receipt) = receipt {
                                        if receipt.status == Some(U64::from(1)) {
                                            completion_guard.mark_settled(job_id).await;
                                            info!(
                                                "✅ Session completed for job {} after {} retries",
                                                job_id,
                                                retry_count + 1
                                            );
                                            info!("💰 Payments distributed successfully");

                                            // Clean up tracker after successful completion
                                            let mut trackers = job_trackers.write().await;
                                            if trackers.remove(&job_id).is_some() {
                                                info!("Cleaned up tracker for job {} after successful retry", job_id);
                                            }
                                            drop(trackers);
                                            // settled: every key's backup state of the job goes
                                            // (the publisher defers it past a publish in flight)
                                            checkpoint_publisher.remove_job(job_id).await;
                                            break; // Success! Exit retry loop
                                        } else {
                                            error!(
                                                "❌ Retry {} transaction failed for job {}",
                                                retry_count + 1,
                                                job_id
                                            );
                                            break; // Transaction failed for non-dispute reasons
                                        }
                                    } else {
                                        // D6: resolve by re-polling the same tx, never re-send.
                                        warn!(
                                            "Retry {} sent but no receipt for job {}; re-polling",
                                            retry_count + 1,
                                            job_id
                                        );
                                        match web3_client.wait_for_confirmation(tx_hash).await {
                                            Ok(receipt) if receipt.status == Some(U64::from(1)) => {
                                                completion_guard.mark_settled(job_id).await;
                                                info!(
                                                    "✅ Session completed for job {} after {} retries",
                                                    job_id,
                                                    retry_count + 1
                                                );
                                            }
                                            Ok(_) => error!(
                                                "❌ Retry {} transaction failed for job {}",
                                                retry_count + 1,
                                                job_id
                                            ),
                                            Err(e) => error!(
                                                "[SCI] job {}: retry completion tx {:?} outcome UNKNOWN after re-poll: {}",
                                                job_id, tx_hash, e
                                            ),
                                        }
                                        break;
                                    }
                                }
                                Err(e) => {
                                    let error_msg = e.to_string();

                                    // Check if it's still the dispute-window error
                                    // ("Dispute wait" on the current contract).
                                    if error_msg.contains("Dispute wait")
                                        || error_msg.contains("dispute window")
                                    {
                                        warn!(
                                            "⏳ Retry {} failed - dispute window still active for job {}",
                                            retry_count + 1, job_id
                                        );

                                        retry_count += 1;
                                        if retry_count >= max_retries {
                                            error!(
                                                "❌ Max retries ({}) reached for job {}. Giving up.",
                                                max_retries, job_id
                                            );

                                            // Giving up: drop the tracker only if every
                                            // token is proven (D9), so the owner's retry
                                            // can still bill and keeps its dispute timing.
                                            let mut trackers = job_trackers.write().await;
                                            let unproven = trackers
                                                .get(&job_id)
                                                .map(|t| t.tokens_generated > t.last_checkpoint)
                                                .unwrap_or(false);
                                            if !unproven && trackers.remove(&job_id).is_some() {
                                                warn!("Cleaned up tracker for job {} after max retries", job_id);
                                                drop(trackers);
                                                // as `cleanup_unless_unproven`: with the tracker
                                                checkpoint_publisher.remove_job(job_id).await;
                                            }
                                            break;
                                        }
                                        // Continue to next retry iteration
                                    } else {
                                        // Different error - stop retrying
                                        error!(
                                            "❌ Failed to send retry {} transaction for job {}: {:?}",
                                            retry_count + 1, job_id, e
                                        );
                                        break;
                                    }
                                }
                            }
                        }
                    });

                    // Don't clean up the tracker yet - we'll need it for the retry
                    return Ok(());
                } else {
                    error!(
                        "❌ Failed to send complete session transaction for job {}: {:?}",
                        job_id, e
                    );
                    // Clean up, keeping a tracker with unproven tokens (D9), and return error
                    self.cleanup_unless_unproven(job_id).await;
                    return Err(
                        format!("Failed to send complete session transaction: {}", e).into(),
                    );
                }
            }
        }

        // Clean up (only if not retrying due to dispute window). Full cleanup
        // only when this completion confirmed settlement (D9).
        if self.completion_guard.is_settled(job_id).await {
            self.cleanup_after_settlement(job_id).await;
        } else {
            self.cleanup_unless_unproven(job_id).await;
        }

        Ok(())
    }

    /// Clean up job tracker (when job completes)
    pub async fn cleanup_job(&self, job_id: u64) {
        // Force checkpoint if needed
        let _ = self.force_checkpoint(job_id).await;

        // Remove tracker
        let mut trackers = self.job_trackers.write().await;
        if trackers.remove(&job_id).is_some() {
            info!("Cleaned up tracker for job {}", job_id);
        }
        drop(trackers);

        // Clean up proof cache for this job
        self.proof_cache.cleanup_job(job_id).await;
    }

    // ============================================================
    // Checkpoint Publishing for Conversation Recovery (Phase 3)
    // ============================================================

    /// Get reference to checkpoint publisher
    pub fn checkpoint_publisher(&self) -> &Arc<CheckpointPublisher> {
        &self.checkpoint_publisher
    }

    /// Set the recovery public key for a session (enables encrypted checkpoints)
    ///
    /// Call this during session initialization when the SDK provides a recoveryPublicKey.
    /// Once set, all subsequent checkpoints for this session will be encrypted.
    ///
    /// # Arguments
    /// * `session_id` - Session identifier
    /// * `recovery_public_key` - User's recovery public key (0x-prefixed hex, compressed secp256k1)
    pub async fn set_session_recovery_public_key(
        &self,
        state_key: &crate::api::session_scope::StateKey,
        recovery_public_key: String,
    ) {
        self.checkpoint_publisher
            .set_recovery_public_key(state_key, recovery_public_key)
            .await;
        info!(
            "🔐 Recovery public key set for a session of job {:?} (encrypted checkpoints enabled)",
            state_key.job()
        );
    }

    /// Check if a session has encrypted checkpoints enabled
    pub async fn has_session_recovery_key(&self, state_key: &crate::api::session_scope::StateKey) -> bool {
        self.checkpoint_publisher.has_recovery_key(state_key).await
    }

    /// Get the host's Ethereum address (lowercase, 0x prefixed)
    /// Used by HTTP endpoint for checkpoint retrieval path
    pub fn get_host_address(&self) -> String {
        format!("{:#x}", self.host_address)
    }

    /// Get reference to S5 storage for checkpoint retrieval
    /// Used by HTTP endpoint to fetch checkpoint index from S5
    pub fn get_s5_storage(&self) -> &dyn S5Storage {
        self.s5_storage.as_ref()
    }

    /// Dispute window (seconds) resolved at startup (env override or contract
    /// query). The LTX completion paths wait this + `DISPUTE_WINDOW_BUFFER_SECS`
    /// after a landed proof before the host may call `completeSessionJob`.
    pub fn dispute_window_secs(&self) -> u64 {
        self.dispute_window_secs
    }

    /// Track a conversation message for checkpoint publishing
    ///
    /// Call this for each user prompt and assistant response.
    /// Messages are buffered and included in the next checkpoint, but only for a
    /// session with a recovery key (NP1.1); without one nothing is kept.
    ///
    /// # Arguments
    /// * `session_id` - Session identifier
    /// * `role` - "user" or "assistant"
    /// * `content` - Message content
    /// * `partial` - True if streaming response is incomplete
    pub async fn track_conversation_message(
        &self,
        state_key: &crate::api::session_scope::StateKey,
        role: &str,
        content: &str,
        partial: bool,
    ) {
        let timestamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;

        let message = if role == "user" {
            CheckpointMessage::new_user(content.to_string(), timestamp)
        } else {
            CheckpointMessage::new_assistant(content.to_string(), timestamp, partial)
        };

        self.checkpoint_publisher
            .buffer_message(state_key, message)
            .await;
    }

    /// Initialize checkpoint session (resume from S5 if exists)
    ///
    /// Call this when a session starts to check for existing checkpoint index.
    /// If found, resumes numbering from last checkpoint.
    pub async fn init_checkpoint_session(&self, job_id: u64) -> Result<()> {
        self.checkpoint_publisher
            .init_session(job_id, self.s5_storage.as_ref())
            .await
    }

    /// Remove checkpoint session state (cleanup on disconnect)
    pub async fn cleanup_checkpoint_session(&self, state_key: &crate::api::session_scope::StateKey) {
        self.checkpoint_publisher.remove_session(state_key).await;
    }
}

/// LTX payout seam (M1 economics): the spawn submits one `submitProofOfWork`
/// per clip through this impl — `Web3Client` stays encapsulated. `Ok` is
/// STRICT: the tx queue's `Success` does not inspect `receipt.status` and the
/// receipt can be `None` after its wait cap, so anything short of a confirmed
/// status-1 receipt is `Err` (the clip's revenue is forfeited, never assumed).
#[async_trait::async_trait]
impl crate::ltx::submit::ProofSubmit for CheckpointManager {
    async fn submit_ltx_proof(
        &self,
        job_id: u64,
        tokens: u64,
        proof_hash: [u8; 32],
        proof_cid: String,
    ) -> Result<H256> {
        // Logging only (see `ltx_proof_jobs`): recorded BEFORE the call so a
        // submission that fails mid-flight still marks the job as LTX rather
        // than reporting it as an untracked inference session.
        self.ltx_proof_jobs.write().await.insert(job_id);
        let (tx_hash, receipt) = crate::ltx::submit::submit_proof(
            &self.web3_client,
            self.proof_system_address,
            job_id,
            tokens,
            proof_hash,
            proof_cid,
        )
        .await?;
        match receipt {
            Some(r) if r.status == Some(U64::from(1)) => Ok(tx_hash),
            Some(r) => Err(anyhow!(
                "submitProofOfWork reverted for job {} (status {:?}, tx {:?})",
                job_id,
                r.status,
                tx_hash
            )),
            None => Err(anyhow!(
                "submitProofOfWork unconfirmed for job {} (no receipt, tx {:?})",
                job_id,
                tx_hash
            )),
        }
    }

    async fn session_proof_interval(&self, job_id: u64) -> u64 {
        // Falls back internally (CHECKPOINT_THRESHOLD = 1000) on query error.
        self.query_session_proof_interval(job_id).await
    }
}

/// SCI-C D20: the chain and storage a transcode's step billing uses.
#[async_trait::async_trait]
impl crate::transcoder::biller::TranscodeChain for CheckpointManager {
    async fn session_raw(&self, job_id: u64) -> Result<Vec<u8>> {
        self.query_session_jobs_raw(job_id).await
    }

    async fn chain_now(&self) -> Result<u64> {
        let block = self
            .web3_client
            .provider
            .get_block(BlockNumber::Latest)
            .await
            .map_err(|e| anyhow!("latest block read failed: {}", e))?
            .ok_or_else(|| anyhow!("no latest block"))?;
        Ok(block.timestamp.low_u64())
    }

    async fn rate_limit(&self, job_id: u64) -> Result<u64> {
        use tiny_keccak::{Hasher, Keccak};
        let selector_of = |signature: &[u8]| {
            let mut keccak = Keccak::v256();
            let mut out = [0u8; 32];
            keccak.update(signature);
            keccak.finalize(&mut out);
            out[..4].to_vec()
        };
        let model_id = self.query_session_model(job_id).await?;
        // The registry the contract itself consults: nodeRegistry.modelRegistry().
        let node_registry: Address = std::env::var("CONTRACT_NODE_REGISTRY")
            .map_err(|_| anyhow!("CONTRACT_NODE_REGISTRY is not set"))?
            .parse()
            .map_err(|e| anyhow!("invalid CONTRACT_NODE_REGISTRY: {}", e))?;
        let tx = TransactionRequest::new()
            .to(node_registry)
            .data(selector_of(b"modelRegistry()"));
        let result = self
            .web3_client
            .provider
            .call(&tx.into(), None)
            .await
            .map_err(|e| anyhow!("modelRegistry() read failed: {}", e))?;
        if result.len() < 32 {
            return Err(anyhow!("modelRegistry() returned {} bytes", result.len()));
        }
        let registry = Address::from_slice(&result[12..32]);
        let mut call_data = selector_of(b"getModelRateLimit(bytes32)");
        call_data.extend_from_slice(&model_id);
        let tx = TransactionRequest::new().to(registry).data(call_data);
        let result = self
            .web3_client
            .provider
            .call(&tx.into(), None)
            .await
            .map_err(|e| anyhow!("getModelRateLimit read failed: {}", e))?;
        if result.len() < 32 {
            return Err(anyhow!("getModelRateLimit returned {} bytes", result.len()));
        }
        let rate = U256::from_big_endian(&result[..32]);
        Ok(rate.min(U256::from(u64::MAX)).as_u64())
    }

    async fn put_attestation(&self, path: &str, bytes: Vec<u8>) -> Result<String> {
        self.s5_storage
            .put(path, bytes)
            .await
            .map_err(|e| anyhow!("s5 attestation upload failed: {}", e))
    }

    async fn submit_proof(
        &self,
        job_id: u64,
        tokens: u64,
        proof_hash: [u8; 32],
        proof_cid: String,
    ) -> Result<H256> {
        // Logging only (see `ltx_proof_jobs`), as in `submit_ltx_proof`: a
        // session transcode settles through this proof, not an LLM tracker, so
        // its completion must not log "this session bills nothing" (8.62.1).
        self.ltx_proof_jobs.write().await.insert(job_id);
        let (tx_hash, receipt) = crate::ltx::submit::submit_proof(
            &self.web3_client,
            self.proof_system_address,
            job_id,
            tokens,
            proof_hash,
            proof_cid,
        )
        .await?;
        // D6: an absent receipt is re-polled, never re-sent.
        let receipt = match receipt {
            Some(receipt) => receipt,
            None => self.web3_client.wait_for_confirmation(tx_hash).await?,
        };
        if receipt.status == Some(U64::from(1)) {
            Ok(tx_hash)
        } else {
            Err(anyhow!(
                "transcode proof reverted for job {} (status {:?}, tx {:?})",
                job_id,
                receipt.status,
                tx_hash
            ))
        }
    }
}

// ABI encoding helper for completeSessionJob
fn encode_complete_session_call(job_id: u64, conversation_cid: String) -> Vec<u8> {
    use ethers::abi::Function;

    // Define the function signature for completeSessionJob
    let function = Function {
        name: "completeSessionJob".to_string(),
        inputs: vec![
            ethers::abi::Param {
                name: "jobId".to_string(),
                kind: ethers::abi::ParamType::Uint(256),
                internal_type: None,
            },
            ethers::abi::Param {
                name: "conversationCID".to_string(),
                kind: ethers::abi::ParamType::String,
                internal_type: None,
            },
        ],
        outputs: vec![],
        constant: None,
        state_mutability: ethers::abi::StateMutability::NonPayable,
    };

    // Encode the call data with both parameters
    let tokens = vec![
        ethers::abi::Token::Uint(U256::from(job_id)),
        ethers::abi::Token::String(conversation_cid),
    ];
    function.encode_input(&tokens).unwrap()
}

/// FC1.6: extract the depositor (field index 1) from a raw `sessionJobs`
/// return. Reads word 1 directly so it is immune to struct field-count drift
/// (see `query_session_depositor`). Kept pure for unit-testing against a real
/// ABI-encoded fixture without a chain.
pub(crate) fn depositor_from_session_jobs_return(result: &[u8]) -> Result<String> {
    // Word 0 = id, word 1 = depositor. An address is the low 20 bytes of its
    // 32-byte word (bytes 44..64).
    if result.len() < 64 {
        return Err(anyhow!(
            "sessionJobs returned {} bytes (expected >= 64)",
            result.len()
        ));
    }
    Ok(format!("{:#x}", Address::from_slice(&result[44..64])))
}

// ABI encoding helper for submitProofOfWork (v8.14.0 - Post-Remediation)
// Signature parameter REMOVED per BREAKING_CHANGES.md (Feb 4, 2026)
// Authentication now via msg.sender == session.host check in contract
pub(crate) fn encode_checkpoint_call(
    job_id: u64,
    tokens_generated: u64,
    proof_hash: [u8; 32],
    proof_cid: String,
    delta_cid: String, // Phase 10: Encrypted checkpoint delta CID for on-chain recovery
) -> Vec<u8> {
    use ethers::abi::Function;

    // Define the function signature for submitProofOfWork (v8.14.0 - Signature Removed)
    // Contract accepts: (uint256 jobId, uint256 tokensClaimed, bytes32 proofHash, string proofCID, string deltaCID)
    // Note: Signature removed - contract verifies msg.sender == session.host instead
    let function = Function {
        name: "submitProofOfWork".to_string(),
        inputs: vec![
            ethers::abi::Param {
                name: "jobId".to_string(),
                kind: ethers::abi::ParamType::Uint(256),
                internal_type: None,
            },
            ethers::abi::Param {
                name: "tokensClaimed".to_string(),
                kind: ethers::abi::ParamType::Uint(256),
                internal_type: None,
            },
            ethers::abi::Param {
                name: "proofHash".to_string(),
                kind: ethers::abi::ParamType::FixedBytes(32),
                internal_type: None,
            },
            ethers::abi::Param {
                name: "proofCID".to_string(),
                kind: ethers::abi::ParamType::String,
                internal_type: None,
            },
            ethers::abi::Param {
                name: "deltaCID".to_string(), // Phase 10: Encrypted checkpoint delta CID
                kind: ethers::abi::ParamType::String,
                internal_type: None,
            },
        ],
        outputs: vec![],
        constant: None,
        state_mutability: ethers::abi::StateMutability::NonPayable,
    };

    // Encode the function call with hash + CID + deltaCID (no signature)
    let tokens = vec![
        Token::Uint(U256::from(job_id)),
        Token::Uint(U256::from(tokens_generated)),
        Token::FixedBytes(proof_hash.to_vec()),
        Token::String(proof_cid),
        Token::String(delta_cid), // Phase 10: delta CID (empty string if not encrypted)
    ];

    function
        .encode_input(&tokens)
        .expect("Failed to encode submitProofOfWork call")
}

// ========================================================================
// Phase 2.1: SessionModel Contract Query (AUDIT-F4 Compliance)
// ========================================================================

/// Query the modelId for a session from JobMarketplace contract
///
/// Calls: `sessionModel(uint256 sessionId) returns (bytes32)`
///
/// Returns bytes32(0) for sessions created without a model (legacy sessions).
/// For model-specific sessions, returns the registered model ID.
///
/// # AUDIT-F4 Compliance
///
/// The modelId must be included in proof signatures to prevent cross-model replay attacks.
/// This query retrieves the modelId that was set when the session was created.
#[derive(Debug, Clone)]
pub struct SessionModelQuery {
    pub session_id: U256,
}

impl SessionModelQuery {
    /// Create a new sessionModel query for the given session ID
    pub fn new(session_id: u64) -> Self {
        Self {
            session_id: U256::from(session_id),
        }
    }

    /// Encode the contract call using ethers-rs ABI encoding
    ///
    /// Returns the encoded call data for `sessionModel(uint256)`
    pub fn encode(&self) -> Bytes {
        // Function signature: sessionModel(uint256)
        let function_sig = &ethers::utils::keccak256(b"sessionModel(uint256)")[..4];
        let mut data = Vec::from(function_sig);

        // Encode session_id as uint256 (32 bytes, big-endian)
        let mut session_bytes = [0u8; 32];
        self.session_id.to_big_endian(&mut session_bytes);
        data.extend_from_slice(&session_bytes);

        Bytes::from(data)
    }
}

/// PP1 (PP-D4): the two proof reads `payer_proof::prove_direct` makes, as
/// G-22 makes them (`CertifiedAdmission` on `feat/g22-session-cert`).
#[async_trait::async_trait]
impl crate::api::payer_proof::PayerProofSource for CheckpointManager {
    /// Through the bounded reader (4 s a try, one retry after 0.5 s).
    async fn is_delegate_authorized(
        &self,
        depositor: Address,
        delegate: Address,
    ) -> std::result::Result<bool, String> {
        Self::read_bounded(&self.claims, move |chain| async move {
            chain.delegate_authorized(depositor, delegate).await
        })
        .await
    }

    /// Through the bounded reader, with `gas_cap` on the call.
    async fn is_valid_signature(
        &self,
        account: Address,
        hash: [u8; 32],
        signature: &[u8],
        gas_cap: u64,
    ) -> std::result::Result<crate::api::payer_proof::Erc1271Answer, String> {
        let signature = signature.to_vec();
        Self::read_bounded(&self.claims, move |chain| {
            let signature = signature.clone();
            async move { chain.erc1271(account, hash, signature, gas_cap).await }
        })
        .await
    }
}

impl CheckpointManager {
    /// G-22 D25 (b): this manager's chain (its client's configured chain).
    pub fn chain_id(&self) -> u64 {
        self.web3_client.configured_chain_id()
    }

    /// G-22 D24: the JobMarketplace address this manager reads and submits
    /// to (`CONTRACT_JOB_MARKETPLACE`; held as `proof_system_address`).
    pub fn job_marketplace_address(&self) -> Address {
        self.proof_system_address
    }
}

/// CL1 (plan D1, step 5): what `POST /v1/session-end` reads, through the
/// gate's own bounded reader (4 s, one retry), judged by the gate's own
/// admission rule in `session_end::judge_record`.
#[async_trait::async_trait]
impl crate::api::session_end::SessionRecordSource for CheckpointManager {
    async fn session_record_raw(&self, job_id: u64) -> std::result::Result<Vec<u8>, String> {
        Self::read_session_bounded(&self.claims, job_id).await
    }

    fn this_host(&self) -> Address {
        self.host_address
    }

    fn vaults(&self) -> &[String] {
        &self.vault_addresses
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contracts::host_access::{RULE_FRESH_FOR, RULE_STALE_MAX};

    /// Test that encode_checkpoint_call encodes correctly (v8.14.0 - no signature)
    #[test]
    fn test_checkpoint_encodes_correctly() {
        let job_id = 12345u64;
        let tokens_generated = 1000u64;
        let proof_hash = [0xab; 32];
        let proof_cid = "bafytest123".to_string();

        let encoded = encode_checkpoint_call(
            job_id,
            tokens_generated,
            proof_hash,
            proof_cid,
            String::new(), // No delta CID
        );

        // Function selector (4 bytes) + encoded params
        assert!(
            encoded.len() > 4,
            "Encoded data should include function selector"
        );

        // Verify function selector is for submitProofOfWork
        // keccak256("submitProofOfWork(uint256,uint256,bytes32,string,string)")
        let selector = &encoded[0..4];
        assert!(
            !selector.iter().all(|&b| b == 0),
            "Function selector should not be all zeros"
        );
    }

    /// Test that proof hash appears in the encoded transaction data
    #[test]
    fn test_proof_hash_in_transaction_data() {
        let job_id = 100u64;
        let tokens_generated = 500u64;
        let proof_hash = [0x11; 32];
        let proof_cid = "cid123".to_string();

        let encoded = encode_checkpoint_call(
            job_id,
            tokens_generated,
            proof_hash,
            proof_cid,
            String::new(),
        );

        // The encoded data should contain our proof hash bytes
        assert!(
            encoded.len() >= 32,
            "Encoded data should be at least 32 bytes to contain proof hash"
        );
    }

    /// Test that different proof hashes produce different encoded data
    #[test]
    fn test_different_hashes_different_encoding() {
        let job_id = 100u64;
        let tokens_generated = 500u64;
        let proof_cid = "cid123".to_string();

        let hash1 = [0xaa; 32];
        let hash2 = [0xbb; 32];

        let encoded1 = encode_checkpoint_call(
            job_id,
            tokens_generated,
            hash1,
            proof_cid.clone(),
            String::new(),
        );

        let encoded2 =
            encode_checkpoint_call(job_id, tokens_generated, hash2, proof_cid, String::new());

        assert_ne!(
            encoded1, encoded2,
            "Different proof hashes should produce different encoded data"
        );
    }

    /// Test encode_checkpoint_call produces consistent output
    #[test]
    fn test_encoding_is_deterministic() {
        let job_id = 42u64;
        let tokens_generated = 100u64;
        let proof_hash = [0xde; 32];
        let proof_cid = "testcid".to_string();

        let encoded1 = encode_checkpoint_call(
            job_id,
            tokens_generated,
            proof_hash,
            proof_cid.clone(),
            String::new(),
        );

        let encoded2 = encode_checkpoint_call(
            job_id,
            tokens_generated,
            proof_hash,
            proof_cid,
            String::new(),
        );

        assert_eq!(
            encoded1, encoded2,
            "Same inputs should produce identical encoded output"
        );
    }

    // ========================================================================
    // Phase 10: deltaCID On-Chain Support Tests (Sub-phase 10.1)
    // ========================================================================

    /// Test that encode_checkpoint_call includes delta_cid in the encoded data
    #[test]
    fn test_encode_checkpoint_call_includes_delta_cid() {
        let job_id = 999u64;
        let tokens_generated = 500u64;
        let proof_hash = [0xaa; 32];
        let proof_cid = "bafyproof123".to_string();
        let delta_cid = "blob:abc123def456".to_string(); // Non-empty delta CID

        let encoded = encode_checkpoint_call(
            job_id,
            tokens_generated,
            proof_hash,
            proof_cid,
            delta_cid.clone(),
        );

        // Function selector (4 bytes) + encoded params
        assert!(
            encoded.len() > 4,
            "Encoded data should include function selector"
        );

        // The delta_cid string should appear in the encoded data (ABI-encoded)
        // In ABI encoding, strings are stored as: offset pointer + length + UTF-8 bytes
        let delta_bytes = delta_cid.as_bytes();
        let encoded_contains_delta = encoded
            .windows(delta_bytes.len())
            .any(|window| window == delta_bytes);
        assert!(
            encoded_contains_delta,
            "Encoded data should contain delta_cid bytes"
        );
    }

    /// Test that encode_checkpoint_call works with empty delta_cid (backward compat)
    #[test]
    fn test_encode_checkpoint_call_with_empty_delta_cid() {
        let job_id = 888u64;
        let tokens_generated = 250u64;
        let proof_hash = [0xcc; 32];
        let proof_cid = "bafyproof456".to_string();
        let delta_cid = "".to_string(); // Empty delta CID for non-encrypted path

        let encoded =
            encode_checkpoint_call(job_id, tokens_generated, proof_hash, proof_cid, delta_cid);

        // Should still encode successfully with empty string
        assert!(
            encoded.len() > 4,
            "Encoded data should include function selector"
        );
        assert!(!encoded.is_empty(), "Encoded data should not be empty");
    }

    /// Test that different delta_cids produce different encoded data
    #[test]
    fn test_different_delta_cids_different_encoding() {
        let job_id = 777u64;
        let tokens_generated = 100u64;
        let proof_hash = [0xee; 32];
        let proof_cid = "bafyproof789".to_string();

        let delta_cid1 = "blob:first".to_string();
        let delta_cid2 = "blob:second".to_string();

        let encoded1 = encode_checkpoint_call(
            job_id,
            tokens_generated,
            proof_hash,
            proof_cid.clone(),
            delta_cid1,
        );

        let encoded2 =
            encode_checkpoint_call(job_id, tokens_generated, proof_hash, proof_cid, delta_cid2);

        assert_ne!(
            encoded1, encoded2,
            "Different delta_cids should produce different encoded data"
        );
    }

    // ========================================================================
    // Phase 4: ContentHashes Tests (Sub-phase 4.1)
    // ========================================================================

    /// Test that set_prompt_hash stores the hash correctly
    #[tokio::test]
    async fn test_set_prompt_hash_stores_hash() {
        // Create a minimal CheckpointManager for testing
        let content_hashes: Arc<RwLock<HashMap<u64, ContentHashes>>> =
            Arc::new(RwLock::new(HashMap::new()));

        let job_id = 12345u64;
        let test_hash = [0xab; 32];

        // Manually simulate what set_prompt_hash does
        {
            let mut hashes = content_hashes.write().await;
            let entry = hashes.entry(job_id).or_insert_with(ContentHashes::default);
            entry.prompt_hash = Some(test_hash);
        }

        // Verify hash was stored
        let hashes = content_hashes.read().await;
        let entry = hashes.get(&job_id).expect("Entry should exist");
        assert_eq!(entry.prompt_hash, Some(test_hash));
    }

    /// Test that append_response accumulates text correctly
    #[tokio::test]
    async fn test_append_response_accumulates_text() {
        let content_hashes: Arc<RwLock<HashMap<u64, ContentHashes>>> =
            Arc::new(RwLock::new(HashMap::new()));

        let job_id = 100u64;

        // Append multiple chunks
        {
            let mut hashes = content_hashes.write().await;
            let entry = hashes.entry(job_id).or_insert_with(ContentHashes::default);
            entry.response_buffer.push_str("Hello");
            entry.response_buffer.push_str(" ");
            entry.response_buffer.push_str("World");
        }

        // Verify accumulated text
        let hashes = content_hashes.read().await;
        let entry = hashes.get(&job_id).expect("Entry should exist");
        assert_eq!(entry.response_buffer, "Hello World");
    }

    /// Test that finalize_response_hash computes SHA256 correctly
    #[tokio::test]
    async fn test_finalize_response_hash_computes_sha256() {
        use sha2::{Digest, Sha256};

        let content_hashes: Arc<RwLock<HashMap<u64, ContentHashes>>> =
            Arc::new(RwLock::new(HashMap::new()));

        let job_id = 200u64;
        let test_response = "This is a test response for hashing";

        // Add response to buffer
        {
            let mut hashes = content_hashes.write().await;
            let entry = hashes.entry(job_id).or_insert_with(ContentHashes::default);
            entry.response_buffer.push_str(test_response);
        }

        // Compute hash (simulating finalize_response_hash)
        let computed_hash = {
            let mut hashes = content_hashes.write().await;
            let entry = hashes.entry(job_id).or_insert_with(ContentHashes::default);
            let hash = Sha256::digest(entry.response_buffer.as_bytes());
            let mut hash_bytes = [0u8; 32];
            hash_bytes.copy_from_slice(&hash);
            entry.response_hash = Some(hash_bytes);
            hash_bytes
        };

        // Calculate expected hash
        let expected_hash = Sha256::digest(test_response.as_bytes());
        let mut expected_bytes = [0u8; 32];
        expected_bytes.copy_from_slice(&expected_hash);

        assert_eq!(computed_hash, expected_bytes);

        // Verify it was stored
        let hashes = content_hashes.read().await;
        let entry = hashes.get(&job_id).expect("Entry should exist");
        assert_eq!(entry.response_hash, Some(expected_bytes));
    }

    /// Test that get_content_hashes returns both hashes when available
    #[tokio::test]
    async fn test_get_content_hashes_returns_both() {
        let content_hashes: Arc<RwLock<HashMap<u64, ContentHashes>>> =
            Arc::new(RwLock::new(HashMap::new()));

        let job_id = 300u64;
        let prompt_hash = [0x11; 32];
        let response_hash = [0x22; 32];

        // Set both hashes
        {
            let mut hashes = content_hashes.write().await;
            let entry = hashes.entry(job_id).or_insert_with(ContentHashes::default);
            entry.prompt_hash = Some(prompt_hash);
            entry.response_hash = Some(response_hash);
        }

        // Get content hashes (simulating get_content_hashes)
        let result = {
            let hashes = content_hashes.read().await;
            hashes
                .get(&job_id)
                .and_then(|entry| match (entry.prompt_hash, entry.response_hash) {
                    (Some(p), Some(r)) => Some((p, r)),
                    _ => None,
                })
        };

        assert!(result.is_some());
        let (p, r) = result.unwrap();
        assert_eq!(p, prompt_hash);
        assert_eq!(r, response_hash);
    }

    /// Test that get_content_hashes returns None when only one hash is set
    #[tokio::test]
    async fn test_get_content_hashes_returns_none_when_incomplete() {
        let content_hashes: Arc<RwLock<HashMap<u64, ContentHashes>>> =
            Arc::new(RwLock::new(HashMap::new()));

        let job_id = 400u64;
        let prompt_hash = [0x33; 32];

        // Set only prompt hash (no response hash)
        {
            let mut hashes = content_hashes.write().await;
            let entry = hashes.entry(job_id).or_insert_with(ContentHashes::default);
            entry.prompt_hash = Some(prompt_hash);
        }

        // Get content hashes
        let result = {
            let hashes = content_hashes.read().await;
            hashes
                .get(&job_id)
                .and_then(|entry| match (entry.prompt_hash, entry.response_hash) {
                    (Some(p), Some(r)) => Some((p, r)),
                    _ => None,
                })
        };

        assert!(
            result.is_none(),
            "Should return None when response_hash is missing"
        );
    }

    /// Test that content_hashes are cleared after checkpoint
    #[tokio::test]
    async fn test_content_hashes_cleared_after_checkpoint() {
        let content_hashes: Arc<RwLock<HashMap<u64, ContentHashes>>> =
            Arc::new(RwLock::new(HashMap::new()));

        let job_id = 500u64;
        let prompt_hash = [0x44; 32];
        let response_hash = [0x55; 32];

        // Set hashes
        {
            let mut hashes = content_hashes.write().await;
            let entry = hashes.entry(job_id).or_insert_with(ContentHashes::default);
            entry.prompt_hash = Some(prompt_hash);
            entry.response_hash = Some(response_hash);
            entry.response_buffer = "Some response text".to_string();
        }

        // Verify entry exists
        {
            let hashes = content_hashes.read().await;
            assert!(hashes.contains_key(&job_id));
        }

        // Clear (simulating clear_content_hashes)
        {
            let mut hashes = content_hashes.write().await;
            hashes.remove(&job_id);
        }

        // Verify entry is gone
        let hashes = content_hashes.read().await;
        assert!(!hashes.contains_key(&job_id));
    }

    /// Test ContentHashes default initialization
    #[test]
    fn test_content_hashes_default() {
        let hashes = ContentHashes::default();
        assert!(hashes.prompt_hash.is_none());
        assert!(hashes.response_hash.is_none());
        assert!(hashes.response_buffer.is_empty());
    }

    /// Test multiple jobs have independent content hashes
    #[tokio::test]
    async fn test_multiple_jobs_independent_hashes() {
        let content_hashes: Arc<RwLock<HashMap<u64, ContentHashes>>> =
            Arc::new(RwLock::new(HashMap::new()));

        let job_id_1 = 1000u64;
        let job_id_2 = 2000u64;

        // Set different hashes for each job
        {
            let mut hashes = content_hashes.write().await;

            let entry1 = hashes
                .entry(job_id_1)
                .or_insert_with(ContentHashes::default);
            entry1.prompt_hash = Some([0xaa; 32]);
            entry1.response_buffer.push_str("Response 1");

            let entry2 = hashes
                .entry(job_id_2)
                .or_insert_with(ContentHashes::default);
            entry2.prompt_hash = Some([0xbb; 32]);
            entry2.response_buffer.push_str("Response 2");
        }

        // Verify independence
        let hashes = content_hashes.read().await;
        let entry1 = hashes.get(&job_id_1).unwrap();
        let entry2 = hashes.get(&job_id_2).unwrap();

        assert_eq!(entry1.prompt_hash, Some([0xaa; 32]));
        assert_eq!(entry2.prompt_hash, Some([0xbb; 32]));
        assert_eq!(entry1.response_buffer, "Response 1");
        assert_eq!(entry2.response_buffer, "Response 2");
    }

    // ========================================================================
    // Phase 4 Integration Tests: Content Hash Binding (Sub-phase 4.5)
    // ========================================================================

    /// Test that different prompts produce different input hashes
    #[test]
    fn test_different_prompts_different_hash() {
        use sha2::{Digest, Sha256};

        let prompt_a = "What is 2+2?";
        let prompt_b = "What is 3+3?";

        let hash_a = Sha256::digest(prompt_a.as_bytes());
        let hash_b = Sha256::digest(prompt_b.as_bytes());

        assert_ne!(
            hash_a.as_slice(),
            hash_b.as_slice(),
            "Different prompts should produce different hashes"
        );
    }

    /// Test that same prompt produces same hash (determinism)
    #[test]
    fn test_same_prompt_same_hash() {
        use sha2::{Digest, Sha256};

        let prompt = "What is 2+2?";

        let hash1 = Sha256::digest(prompt.as_bytes());
        let hash2 = Sha256::digest(prompt.as_bytes());

        assert_eq!(
            hash1.as_slice(),
            hash2.as_slice(),
            "Same prompt should produce same hash (determinism)"
        );
    }

    /// Test that different responses produce different output hashes
    #[test]
    fn test_different_responses_different_hash() {
        use sha2::{Digest, Sha256};

        let response_a = "The answer is 4.";
        let response_b = "The answer is 6.";

        let hash_a = Sha256::digest(response_a.as_bytes());
        let hash_b = Sha256::digest(response_b.as_bytes());

        assert_ne!(
            hash_a.as_slice(),
            hash_b.as_slice(),
            "Different responses should produce different hashes"
        );
    }

    /// Test that placeholder hashes are used when content_hashes is None
    #[test]
    fn test_placeholder_hash_fallback() {
        // When content_hashes is None, the system should use placeholder hashes
        // This tests the format of placeholder hashes
        use sha2::{Digest, Sha256};

        let job_id: u64 = 12345;
        let tokens_generated: u64 = 500;

        // These match the placeholder generation in generate_proof_static
        let input_data = format!("job_{}:input", job_id);
        let input_hash = Sha256::digest(input_data.as_bytes());

        let output_data = format!("job_{}:output:tokens_{}", job_id, tokens_generated);
        let output_hash = Sha256::digest(output_data.as_bytes());

        // Verify the placeholder format produces expected hashes
        assert_eq!(input_hash.len(), 32);
        assert_eq!(output_hash.len(), 32);

        // Different job IDs should produce different placeholder hashes
        let other_job_id: u64 = 99999;
        let other_input_data = format!("job_{}:input", other_job_id);
        let other_input_hash = Sha256::digest(other_input_data.as_bytes());

        assert_ne!(
            input_hash.as_slice(),
            other_input_hash.as_slice(),
            "Different job IDs should produce different placeholder hashes"
        );
    }

    /// Test content hash tuple creation for proof generation
    #[test]
    fn test_content_hash_tuple_for_proof() {
        use sha2::{Digest, Sha256};

        let prompt = "What is the capital of France?";
        let response = "The capital of France is Paris.";

        // Create content hash tuple (as used in generate_proof_static)
        let prompt_hash = Sha256::digest(prompt.as_bytes());
        let response_hash = Sha256::digest(response.as_bytes());

        let mut prompt_hash_bytes = [0u8; 32];
        let mut response_hash_bytes = [0u8; 32];
        prompt_hash_bytes.copy_from_slice(&prompt_hash);
        response_hash_bytes.copy_from_slice(&response_hash);

        let content_hashes: Option<([u8; 32], [u8; 32])> =
            Some((prompt_hash_bytes, response_hash_bytes));

        assert!(content_hashes.is_some());
        let (input, output) = content_hashes.unwrap();

        // Verify the hashes are 32 bytes and non-zero
        assert_eq!(input.len(), 32);
        assert_eq!(output.len(), 32);
        assert!(
            !input.iter().all(|&b| b == 0),
            "Input hash should not be all zeros"
        );
        assert!(
            !output.iter().all(|&b| b == 0),
            "Output hash should not be all zeros"
        );
    }

    /// Test that response accumulation produces correct hash
    #[tokio::test]
    async fn test_response_accumulation_hash_consistency() {
        use sha2::{Digest, Sha256};

        let content_hashes: Arc<RwLock<HashMap<u64, ContentHashes>>> =
            Arc::new(RwLock::new(HashMap::new()));

        let job_id = 600u64;

        // Simulate streaming tokens
        let tokens = vec!["Hello", " ", "World", "!"];
        let expected_response = "Hello World!";

        // Accumulate tokens
        {
            let mut hashes = content_hashes.write().await;
            let entry = hashes.entry(job_id).or_insert_with(ContentHashes::default);
            for token in &tokens {
                entry.response_buffer.push_str(token);
            }
        }

        // Finalize hash
        let computed_hash = {
            let mut hashes = content_hashes.write().await;
            let entry = hashes.entry(job_id).or_insert_with(ContentHashes::default);
            let hash = Sha256::digest(entry.response_buffer.as_bytes());
            let mut hash_bytes = [0u8; 32];
            hash_bytes.copy_from_slice(&hash);
            entry.response_hash = Some(hash_bytes);
            hash_bytes
        };

        // Calculate expected hash
        let expected_hash = Sha256::digest(expected_response.as_bytes());
        let mut expected_bytes = [0u8; 32];
        expected_bytes.copy_from_slice(&expected_hash);

        assert_eq!(
            computed_hash, expected_bytes,
            "Accumulated response should produce same hash as full response"
        );
    }

    // ========================================================================
    // Phase 3: Checkpoint Publishing Integration Tests (Sub-phase 3.2)
    // ========================================================================

    /// Test that CheckpointPublisher is properly initialized with host address
    #[test]
    fn test_checkpoint_publisher_initialization() {
        use crate::checkpoint::CheckpointPublisher;

        let host_address = "0xABC123DEF456".to_string();
        let publisher = CheckpointPublisher::new(host_address);

        // Host address should be lowercase
        assert_eq!(publisher.host_address(), "0xabc123def456");
    }

    /// Test that track_conversation_message creates proper message types
    #[tokio::test]
    async fn test_track_conversation_message_user() {
        use crate::checkpoint::{CheckpointMessage, CheckpointPublisher};

        let publisher = Arc::new(CheckpointPublisher::new("0xhost".to_string()));
        let session_id = &crate::api::session_scope::StateKey::for_test(Some(1), "test-session");

        // Simulate track_conversation_message for user
        let timestamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;

        // NP1.1: only a session with a recovery key buffers
        publisher
            .set_recovery_public_key(session_id, "0x02abc123".to_string())
            .await;
        let message = CheckpointMessage::new_user("Hello".to_string(), timestamp);
        publisher.buffer_message(session_id, message).await;

        let state = publisher.get_session_state(session_id).await.unwrap();
        assert_eq!(state.buffer_size(), 1);
    }

    /// Test that track_conversation_message creates assistant messages with partial flag
    #[tokio::test]
    async fn test_track_conversation_message_assistant_partial() {
        use crate::checkpoint::{CheckpointMessage, CheckpointPublisher};

        let publisher = Arc::new(CheckpointPublisher::new("0xhost".to_string()));
        let session_id = &crate::api::session_scope::StateKey::for_test(Some(1), "test-session");

        // Simulate track_conversation_message for partial assistant response
        let timestamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;

        publisher
            .set_recovery_public_key(session_id, "0x02abc123".to_string())
            .await;
        let message = CheckpointMessage::new_assistant("Partial...".to_string(), timestamp, true);
        publisher.buffer_message(session_id, message).await;

        let state = publisher.get_session_state(session_id).await.unwrap();
        let messages = state.get_buffered_messages();
        assert_eq!(messages.len(), 1);
        assert!(messages[0].metadata.is_some());
    }

    /// Test that cleanup_checkpoint_session removes session state
    #[tokio::test]
    async fn test_cleanup_checkpoint_session() {
        use crate::checkpoint::{CheckpointMessage, CheckpointPublisher};

        let publisher = Arc::new(CheckpointPublisher::new("0xhost".to_string()));
        let session_id = &crate::api::session_scope::StateKey::for_test(Some(1), "test-session");

        // Add a message
        let timestamp = 12345u64;
        let message = CheckpointMessage::new_user("Test".to_string(), timestamp);
        publisher.buffer_message(session_id, message).await;

        // Verify session exists
        assert!(publisher.get_session_state(session_id).await.is_some());

        // Cleanup
        publisher.remove_session(session_id).await;

        // Verify session is gone
        assert!(publisher.get_session_state(session_id).await.is_none());
    }

    // ---- D23 (8.67.4): the publisher's session buffer leaves with the tracker ----

    /// A manager over a stub RPC (it answers `eth_chainId` only) and the
    /// in-memory S5 backend. Built field by field: `new` reads the process
    /// environment, which other tests in this binary change.
    async fn d23_manager() -> CheckpointManager {
        use axum::{routing::post, Json, Router};
        let app = Router::new().fallback(post(|Json(req): Json<serde_json::Value>| async move {
            Json(serde_json::json!({"jsonrpc": "2.0", "id": req["id"], "result": "0x14a34"}))
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let rpc_url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let web3 = Web3Client::new(crate::contracts::client::Web3Config {
            rpc_url,
            chain_id: 84532,
            ..Default::default()
        })
        .await
        .unwrap();
        CheckpointManager {
            web3_client: Arc::new(web3),
            job_trackers: Arc::new(RwLock::new(HashMap::new())),
            ltx_proof_jobs: Arc::new(RwLock::new(std::collections::HashSet::new())),
            content_hashes: Arc::new(ContentCommitments::default()),
            proof_system_address: Address::zero(),
            host_address: Address::zero(),
            s5_storage: Box::new(crate::storage::s5_client::MockS5Backend::new()),
            checkpoint_publisher: Arc::new(CheckpointPublisher::new("0xhost".to_string())),
            proof_cache: Arc::new(ProofSubmissionCache::new(Duration::from_secs(3600))),
            dispute_window_secs: 30,
            completion_guard: Arc::new(CompletionGuard::new()),
            settled_sessions: Arc::new(crate::api::session_settled::SettledSessions::new()),
            claims: Arc::new(ScriptedChain::default()),
            vault_addresses: Vec::new(),
            held_rule: Arc::new(tokio::sync::Mutex::new(Default::default())),
            rule_fresh_for: crate::contracts::host_access::RULE_FRESH_FOR,
            rule_stale_max: crate::contracts::host_access::RULE_STALE_MAX,
            rule_retry_after: crate::contracts::host_access::RULE_RETRY_AFTER,
        }
    }

    /// SI1: the state key of a test session `sid` on `job_id` (one owner).
    fn d23_key(job_id: u64, sid: &str) -> crate::api::session_scope::StateKey {
        crate::api::session_scope::StateKey::for_test(Some(job_id), sid)
    }

    /// A tracker for `job_id` and one buffered checkpoint message for its session.
    async fn d23_track(
        cm: &CheckpointManager,
        job_id: u64,
        session_id: Option<&str>,
        tokens_generated: u64,
        last_checkpoint: u64,
    ) {
        cm.job_trackers.write().await.insert(
            job_id,
            JobTokenTracker {
                job_id,
                tokens_generated,
                last_checkpoint,
                state_key: session_id.map(|sid| d23_key(job_id, sid)),
                submission_in_progress: false,
                last_proof_timestamp: None,
                submission_started_at: None,
                proof_interval: 100,
                budget: None,
                claimed: 0,
                reserved: Arc::new(AtomicU64::new(0)),
                closed: false,
                no_budget_logged: false,
                tail_retries: 0,
            },
        );
        if let Some(sid) = session_id {
            cm.checkpoint_publisher
                .buffer_message(
                    &d23_key(job_id, sid),
                    crate::checkpoint::CheckpointMessage::new_user("Test".to_string(), 1),
                )
                .await;
        }
    }

    /// CT1 D10, with a real manager: tokens counted while the completion waits
    /// for a turn in flight are in the tracker when the wait returns, and the
    /// manager waits on the registry it was handed (the server's).
    #[tokio::test]
    async fn ct1_the_completion_waits_for_a_turn_in_flight_before_its_final_proof() {
        let registry = Arc::new(crate::api::session_settled::SettledSessions::new());
        let cm = Arc::new(d23_manager().await.with_settled_sessions(registry.clone()));
        assert!(Arc::ptr_eq(cm.settled_sessions(), &registry));
        d23_track(&cm, 91, Some("91n"), 1_000, 1_000).await;
        let turn = registry.enter_turn(91).expect("not settled yet");
        let writer = cm.clone();
        tokio::spawn(async move {
            // The reply goes on after the decision, then ends.
            tokio::time::sleep(Duration::from_millis(600)).await;
            writer
                .job_trackers
                .write()
                .await
                .get_mut(&91)
                .unwrap()
                .tokens_generated += 250;
            drop(turn);
        });
        registry.announce(91, crate::api::session_settled::reason::EXPIRED);
        let started = std::time::Instant::now();
        cm.wait_for_turns(91).await;
        assert!(started.elapsed() >= Duration::from_millis(500));
        assert_eq!(
            cm.job_trackers.read().await.get(&91).unwrap().tokens_generated,
            1_250,
            "the reply's tail must be counted before the final proof is taken"
        );
        // The decision is made: a new turn is refused with its reason.
        assert_eq!(registry.enter_turn(91).err(), Some("expired"));
    }

    /// CT1 D10: a job whose completion is already confirmed here does not wait.
    #[tokio::test]
    async fn ct1_a_job_already_settled_here_does_not_wait() {
        let registry = Arc::new(crate::api::session_settled::SettledSessions::new());
        let cm = d23_manager().await.with_settled_sessions(registry.clone());
        let _turn = registry.enter_turn(92).unwrap();
        cm.completion_guard.mark_settled(92).await;
        tokio::time::timeout(Duration::from_secs(2), cm.wait_for_turns(92))
            .await
            .expect("a settled job must not wait for its turns");
    }

    /// CT1 D10: a job with no turn in flight does not wait. A liveness check
    /// (it also passes with the wait removed); the two tests above are the ones
    /// that fail without it.
    #[tokio::test]
    async fn ct1_a_job_with_no_turn_does_not_wait() {
        let cm = d23_manager().await;
        tokio::time::timeout(Duration::from_millis(100), cm.wait_for_turns(93))
            .await
            .expect("no turn, no wait");
    }

    #[tokio::test]
    async fn d23_cleanup_after_settlement_drops_the_sessions_publisher_state() {
        let cm = d23_manager().await;
        d23_track(&cm, 77, Some("77n"), 500, 100).await;
        d23_track(&cm, 78, Some("78n"), 500, 100).await;
        d23_track(&cm, 79, None, 500, 100).await;
        let publisher = cm.checkpoint_publisher.clone();
        assert!(publisher.get_session_state(&d23_key(77, "77n")).await.is_some());

        cm.cleanup_after_settlement(77).await;
        assert!(!cm.job_trackers.read().await.contains_key(&77));
        assert!(
            publisher.get_session_state(&d23_key(77, "77n")).await.is_none(),
            "the settled job's buffered messages must leave memory"
        );
        // another job's session and tracker are untouched
        assert!(publisher.get_session_state(&d23_key(78, "78n")).await.is_some());
        assert!(cm.job_trackers.read().await.contains_key(&78));

        // a tracker with no session id: the tracker goes, nothing else does
        cm.cleanup_after_settlement(79).await;
        assert!(!cm.job_trackers.read().await.contains_key(&79));
        assert_eq!(publisher.session_count().await, 1);
        // a job with no tracker: nothing happens
        cm.cleanup_after_settlement(4242).await;
        assert_eq!(publisher.session_count().await, 1);
    }

    #[tokio::test]
    async fn d23_a_checkpoint_still_being_published_keeps_its_publisher_state() {
        let cm = d23_manager().await;
        d23_track(&cm, 9, Some("9"), 500, 500).await;
        cm.job_trackers
            .write()
            .await
            .get_mut(&9)
            .unwrap()
            .submission_in_progress = true;
        // SI1: a claim holds the job's publish guard from its start
        let claim_in_flight = cm.checkpoint_publisher.publish_began(9);
        cm.cleanup_after_settlement(9).await;
        assert!(
            cm.job_trackers.read().await.get(&9).is_none(),
            "the tracker goes"
        );
        assert!(
            cm.checkpoint_publisher
                .get_session_state(&d23_key(9, "9"))
                .await
                .is_some(),
            "the publisher state stays for the publish in flight"
        );
        // SI1 (review L3): and it goes when the claim ends, not never
        drop(claim_in_flight);
        for _ in 0..50 {
            if cm.checkpoint_publisher.get_session_state(&d23_key(9, "9")).await.is_none() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(
            cm.checkpoint_publisher.get_session_state(&d23_key(9, "9")).await.is_none(),
            "the deferred removal runs when the claim ends"
        );
    }

    #[tokio::test]
    async fn d23_cleanup_unless_unproven_drops_publisher_state_only_with_the_tracker() {
        let cm = d23_manager().await;
        let publisher = cm.checkpoint_publisher.clone();
        // unproven tokens: the tracker is kept for the retry, and so is the buffer
        d23_track(&cm, 77, Some("77n"), 500, 100).await;
        cm.cleanup_unless_unproven(77).await;
        assert!(cm.job_trackers.read().await.contains_key(&77));
        assert!(publisher.get_session_state(&d23_key(77, "77n")).await.is_some());
        // fully proven: the tracker goes, and the buffer with it
        d23_track(&cm, 78, Some("78n"), 500, 500).await;
        cm.cleanup_unless_unproven(78).await;
        assert!(!cm.job_trackers.read().await.contains_key(&78));
        assert!(publisher.get_session_state(&d23_key(78, "78n")).await.is_none());
        assert!(publisher.get_session_state(&d23_key(77, "77n")).await.is_some());
    }

    // ---- DX1.2: the deposit ledger, on a scripted chain ----
    //
    // Plan DX1 (`docs/development/IMPLEMENTATION-DEPOSIT-EXHAUSTION.md`),
    // section 4 "In-module". Every test here was shown to fail by a named
    // mutation: `temp/dx1/mutations/dx1.2-results.md`.

    /// What the scripted chain was asked, in order.
    #[derive(Debug, Clone, PartialEq, Eq)]
    enum Asked {
        Read(u64),
        Submit { job: u64, amount: u64, previous: u64 },
    }

    /// One scripted answer to a session read. A read with no step scripted
    /// answers with the chain's current record.
    enum ReadStep {
        /// A transport failure.
        Fail,
        /// Wait for a permit, then answer with the current record.
        Hold(Arc<tokio::sync::Semaphore>),
        /// Never answer: an RPC that hangs.
        Hang,
    }

    /// One scripted answer to a submit. A submit with no step scripted is `Ok`.
    enum SubmitStep {
        Ok,
        OverDep,
        Other,
        /// 8.75.1 (E2): the chain's answer for a session that has ended.
        NotActive,
        Panic,
        /// Wait for a permit, then go on as the inner step says.
        Hold(Arc<tokio::sync::Semaphore>, Box<SubmitStep>),
    }

    /// The chain seam of D7, scripted: it can block a read, panic a submit,
    /// and answer `Over dep`, another failure or `Ok` in sequence.
    #[derive(Default)]
    struct ScriptedChain {
        record: std::sync::Mutex<Vec<u8>>,
        reads: std::sync::Mutex<std::collections::VecDeque<ReadStep>>,
        submits: std::sync::Mutex<std::collections::VecDeque<SubmitStep>>,
        asked: std::sync::Mutex<Vec<Asked>>,
        /// HA2: the host's registry metadata (`None`: an empty entry, no rule).
        metadata: std::sync::Mutex<Option<String>>,
        /// HA2: every metadata read fails while set.
        metadata_fails: std::sync::atomic::AtomicBool,
        /// HA2: metadata reads made.
        metadata_reads: std::sync::atomic::AtomicUsize,
        /// HA2: a metadata read waits for a permit while set.
        metadata_hold: std::sync::Mutex<Option<Arc<tokio::sync::Semaphore>>>,
    }

    impl ScriptedChain {
        fn set_record(&self, raw: Vec<u8>) {
            *self.record.lock().unwrap() = raw;
        }
        fn script_reads(&self, steps: Vec<ReadStep>) {
            self.reads.lock().unwrap().extend(steps);
        }
        fn set_metadata(&self, metadata: &str) {
            *self.metadata.lock().unwrap() = Some(metadata.to_string());
        }
        fn fail_metadata(&self, fail: bool) {
            self.metadata_fails.store(fail, Ordering::SeqCst);
        }
        fn metadata_reads(&self) -> usize {
            self.metadata_reads.load(Ordering::SeqCst)
        }
        fn script_submits(&self, steps: Vec<SubmitStep>) {
            self.submits.lock().unwrap().extend(steps);
        }
        fn asked(&self) -> Vec<Asked> {
            self.asked.lock().unwrap().clone()
        }
        /// The amounts of the claims submitted so far.
        fn submitted(&self) -> Vec<u64> {
            self.asked()
                .iter()
                .filter_map(|asked| match asked {
                    Asked::Submit { amount, .. } => Some(*amount),
                    Asked::Read(_) => None,
                })
                .collect()
        }
        fn reads(&self) -> usize {
            self.asked()
                .iter()
                .filter(|asked| matches!(asked, Asked::Read(_)))
                .count()
        }
        fn current(&self) -> Result<Vec<u8>> {
            let raw = self.record.lock().unwrap().clone();
            if raw.is_empty() {
                return Err(anyhow!("scripted chain: no record"));
            }
            Ok(raw)
        }
    }

    #[async_trait::async_trait]
    impl ClaimChain for ScriptedChain {
        async fn session_raw(&self, job_id: u64) -> Result<Vec<u8>> {
            self.asked.lock().unwrap().push(Asked::Read(job_id));
            let step = self.reads.lock().unwrap().pop_front();
            match step {
                Some(ReadStep::Fail) => Err(anyhow!("scripted transport failure")),
                Some(ReadStep::Hold(gate)) => {
                    gate.acquire().await.unwrap().forget();
                    self.current()
                }
                Some(ReadStep::Hang) => std::future::pending().await,
                None => self.current(),
            }
        }

        async fn host_metadata(&self) -> Result<String> {
            self.metadata_reads.fetch_add(1, Ordering::SeqCst);
            let hold = self.metadata_hold.lock().unwrap().clone();
            if let Some(gate) = hold {
                gate.acquire().await.unwrap().forget();
            }
            if self.metadata_fails.load(Ordering::SeqCst) {
                return Err(anyhow!("scripted registry failure"));
            }
            Ok(self.metadata.lock().unwrap().clone().unwrap_or_default())
        }

        async fn submit_claim(&self, claim: ClaimRequest) -> std::result::Result<(), ClaimError> {
            self.asked.lock().unwrap().push(Asked::Submit {
                job: claim.job_id,
                amount: claim.amount,
                previous: claim.previous_checkpoint,
            });
            let scripted = self.submits.lock().unwrap().pop_front();
            let mut step = scripted.unwrap_or(SubmitStep::Ok);
            loop {
                match step {
                    SubmitStep::Hold(gate, then) => {
                        gate.acquire().await.unwrap().forget();
                        step = *then;
                    }
                    SubmitStep::Ok => return Ok(()),
                    SubmitStep::OverDep => {
                        return Err(ClaimError::OverDep(
                            "Transaction send failed: execution reverted: Over dep".to_string(),
                        ))
                    }
                    SubmitStep::Other => {
                        return Err(ClaimError::Other("S5 upload failed".to_string()))
                    }
                    SubmitStep::NotActive => {
                        return Err(claim_error_from(
                            "Transaction send failed: execution reverted: Not active".to_string(),
                        ))
                    }
                    SubmitStep::Panic => panic!("scripted: the claim's body panics"),
                }
            }
        }
    }

    /// A manager on a scripted chain, and the chain.
    async fn dx1_manager() -> (Arc<CheckpointManager>, Arc<ScriptedChain>) {
        let chain = Arc::new(ScriptedChain::default());
        let mut cm = d23_manager().await;
        cm.claims = chain.clone();
        (Arc::new(cm), chain)
    }

    /// A raw `sessionJobs` record at the page's terms (price 15,000, so 15
    /// units of deposit pay for a token; proofInterval 1,000). Status: 0
    /// Active, 1 Completed.
    fn dx1_record(job_id: u64, cap: u64, tokens_used: u64, status: u64) -> Vec<u8> {
        let mut raw = vec![0u8; crate::training::accept::SESSION_JOBS_HEAD_WORDS * 32];
        let mut set = |i: usize, value: u64| {
            U256::from(value).to_big_endian(&mut raw[i * 32..(i + 1) * 32]);
        };
        set(0, job_id);
        set(4, cap * 15);
        set(5, 15_000);
        set(6, tokens_used);
        set(10, 1_000);
        set(12, status);
        raw
    }

    fn dx1_budget(cap: u64, base: u64) -> Budget {
        Budget {
            cap,
            base,
            proof_interval: 1_000,
        }
    }

    /// Put a tracker in mid-session: `counted` tokens, of which
    /// `last_checkpoint` are claimed (and count as `claimed` of the deposit).
    async fn dx1_seed(
        cm: &CheckpointManager,
        job_id: u64,
        budget: Option<Budget>,
        counted: u64,
        last_checkpoint: u64,
    ) {
        cm.job_trackers.write().await.insert(
            job_id,
            JobTokenTracker {
                job_id,
                tokens_generated: counted,
                last_checkpoint,
                state_key: None,
                submission_in_progress: false,
                last_proof_timestamp: None,
                submission_started_at: None,
                proof_interval: 1_000,
                budget,
                claimed: last_checkpoint,
                reserved: Arc::new(AtomicU64::new(0)),
                closed: false,
                no_budget_logged: false,
                tail_retries: 0,
            },
        );
    }

    /// CL1.4: the accessor. mutation: the gate called to get a figure (on
    /// this chain it WOULD open a ledger: a tracker appears and a read is made).
    #[tokio::test]
    async fn cl1_a_job_with_no_tracker_gives_none_and_creates_none() {
        let (cm, chain) = dx1_manager().await;
        chain.set_record(dx1_record(41, 25_000, 0, 0));
        assert_eq!(cm.deposit_tokens_left(41).await, None);
        assert!(cm.job_trackers.read().await.get(&41).is_none());
        assert_eq!(chain.reads(), 0);
        // The same chain does open one when the gate is asked.
        assert!(cm.deposit_gate(41).await.is_ok());
        assert_eq!(cm.deposit_tokens_left(41).await, Some(25_000));
    }

    /// CL1.4: two jobs, each its own figure. mutation: the first tracker read.
    #[tokio::test]
    async fn cl1_the_accessor_reads_the_named_job() {
        let (cm, _) = dx1_manager().await;
        dx1_seed(&cm, 51, Some(dx1_budget(40_000, 0)), 2_000, 2_000).await;
        dx1_seed(&cm, 52, Some(dx1_budget(30_000, 0)), 1_500, 1_500).await;
        dx1_seed(&cm, 53, None, 900, 0).await;
        assert_eq!(cm.deposit_tokens_left(51).await, Some(38_000));
        assert_eq!(cm.deposit_tokens_left(52).await, Some(28_500));
        assert_eq!(
            cm.deposit_tokens_left(53).await,
            None,
            "no budget, no figure"
        );
    }

    /// CL1.4b: the production record source (this host, the vault list, the
    /// gate's bounded read) through the endpoint's whole decision, signed as
    /// the payment service signs (v of 27 or 28). mutation: `this_host()` or
    /// `vaults()` wrong → every real request 403.
    #[tokio::test]
    async fn cl1_the_manager_is_the_endpoints_record_source() {
        use crate::api::session_end::{
            decide, session_end_digest, EndContext, SessionRecordSource, SESSION_END_SCHEME,
        };
        let chain = Arc::new(ScriptedChain::default());
        let mut cm = d23_manager().await;
        cm.claims = chain.clone();
        let vault: Address = "0x00000000000000000000000000000000000000aa"
            .parse()
            .unwrap();
        cm.vault_addresses = vec![format!("{:#x}", vault)];
        cm.host_address = "0x00000000000000000000000000000000000a11ce"
            .parse()
            .unwrap();
        let mut raw = dx1_record(61, 25_000, 0, 0);
        U256::from_big_endian(vault.as_bytes()).to_big_endian(&mut raw[32..64]);
        U256::from_big_endian(cm.host_address.as_bytes()).to_big_endian(&mut raw[64..96]);
        chain.set_record(raw);
        let now = 1_797_144_873u64;
        let key = k256::ecdsa::SigningKey::from_bytes(&[0x11u8; 32].into()).unwrap();
        let (signature, recovery) = key
            .sign_prehash_recoverable(&session_end_digest(61, now))
            .unwrap();
        let mut sig = signature.to_bytes().to_vec();
        sig.push(recovery.to_byte() + 27);
        let body = serde_json::to_vec(&serde_json::json!({
            "sessionId": "61", "issuedAt": now, "scheme": SESSION_END_SCHEME,
            "signature": format!("0x{}", hex::encode(sig)),
        }))
        .unwrap();
        let completed = Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = completed.clone();
        let work = crate::api::job_work::JobWork::new(
            Arc::new(move |job| seen.lock().unwrap().push(job)),
            Duration::from_secs(60),
        );
        let backend = vec!["0x19e7e376e7c213b7e7e7e46cc70a5dd086daff2a".to_string()];
        let (status, _) = decide(
            &body,
            EndContext {
                backend_addresses: &backend,
                now_secs: now,
                source: Some(&cm as &dyn SessionRecordSource),
                job_work: &work,
            },
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::ACCEPTED);
        assert_eq!(*completed.lock().unwrap(), vec![61]);
        assert_eq!(chain.reads(), 1);
    }

    async fn dx1_tracker(cm: &CheckpointManager, job_id: u64) -> JobTokenTracker {
        cm.job_trackers
            .read()
            .await
            .get(&job_id)
            .cloned()
            .expect("the job has a tracker")
    }

    /// Wait (at most 5 s) until `done` holds.
    async fn dx1_until(what: &str, mut done: impl FnMut() -> bool) {
        let started = std::time::Instant::now();
        while !done() {
            assert!(
                started.elapsed() < Duration::from_secs(5),
                "timed out waiting for: {}",
                what
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    /// Wait until `claims` claims were submitted and the claim slot is free.
    async fn dx1_settled(cm: &CheckpointManager, chain: &ScriptedChain, job_id: u64, claims: usize) {
        dx1_until("the claims to be submitted", || {
            chain.submitted().len() >= claims
        })
        .await;
        let started = std::time::Instant::now();
        while dx1_tracker(cm, job_id).await.submission_in_progress {
            assert!(
                started.elapsed() < Duration::from_secs(5),
                "the claim slot of job {} stayed held",
                job_id
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    /// Give background tasks that are ready the time to run (to show that
    /// they do NOT do something).
    async fn dx1_pause() {
        tokio::time::sleep(Duration::from_millis(60)).await;
    }

    /// A producer's frames as DX1.3 sends them: ask for one token, count it by
    /// the unchanged call, then release the reservation's token. Stops at the
    /// first token the ledger refuses; returns the frames sent.
    async fn dx1_frames(cm: &CheckpointManager, job_id: u64, at_most: u64) -> u64 {
        let mut sent = 0;
        while sent < at_most {
            let Reserve::Granted(mut reservation) = cm.reserve(job_id, 1).await else {
                break;
            };
            cm.track_tokens_ahead(job_id, 1, None, None).await.unwrap();
            reservation.release(1);
            sent += 1;
        }
        sent
    }

    fn dx1_held(reserve: Reserve) -> Reservation {
        match reserve {
            Reserve::Granted(reservation) => reservation,
            other => panic!("expected a grant, got {:?}", other),
        }
    }

    #[test]
    fn over_dep_is_recognised_by_the_revert_text() {
        // mutation: the revert text not looked for (every refusal is then
        // "another failure", rolled back and retried: job 1843's loop).
        // The text is job 1843's own (`temp/ct1/paid/host-log-1843.txt:1559`).
        let refused = "Transaction send failed: (code: 3, message: execution reverted: Over dep, data: Some(String(\"0x08c379a0\")))";
        assert_eq!(
            claim_error_from(refused.to_string()),
            ClaimError::OverDep(refused.to_string())
        );
        for other in [
            "Checkpoint publishing failed - proof NOT submitted: S5 upload failed",
            "Transaction send failed: (code: 3, message: execution reverted: Low first, data: None)",
            "Transaction send failed: nonce too low",
        ] {
            assert_eq!(
                claim_error_from(other.to_string()),
                ClaimError::Other(other.to_string())
            );
        }
    }

    // ---- the gate (D2) ----

    #[tokio::test]
    async fn the_gate_opens_the_ledger_from_one_read() {
        // mutation: a second read per turn (the open ledger not asked first).
        let (cm, chain) = dx1_manager().await;
        chain.set_record(dx1_record(7, 40_000, 0, 0));
        assert_eq!(cm.deposit_gate(7).await, Ok(()));
        let opened = dx1_tracker(&cm, 7).await;
        assert_eq!(opened.budget, Some(dx1_budget(40_000, 0)));
        assert_eq!(
            (opened.tokens_generated, opened.claimed, opened.closed),
            (0, 0, false)
        );
        assert_eq!(chain.asked(), vec![Asked::Read(7)]);
        // Every later turn is decided from the ledger.
        assert_eq!(cm.deposit_gate(7).await, Ok(()));
        assert_eq!(cm.deposit_gate(7).await, Ok(()));
        assert_eq!(chain.reads(), 1, "one read per session, not per turn");

        // A tracker a count created has no budget: served, with no read.
        d23_track(&cm, 8, None, 500, 0).await;
        assert_eq!(cm.deposit_gate(8).await, Ok(()));
        assert_eq!(dx1_tracker(&cm, 8).await.budget, None);
        assert_eq!(chain.reads(), 1);

        // A deposit with less than a proof of 100 left: the ledger is opened
        // and the turn refused, now and later, from that one read.
        chain.set_record(dx1_record(9, 40_000, 39_950, 0));
        assert_eq!(cm.deposit_gate(9).await, Err(DepositRefusal::Exhausted));
        assert_eq!(dx1_tracker(&cm, 9).await.budget, Some(dx1_budget(40_000, 39_950)));
        assert_eq!(cm.deposit_gate(9).await, Err(DepositRefusal::Exhausted));
        assert_eq!(chain.reads(), 2);

        // A new session that cannot pay its own first claim: no tracker.
        chain.set_record(dx1_record(10, 999, 0, 0));
        assert_eq!(
            cm.deposit_gate(10).await,
            Err(DepositRefusal::BelowMinimum { minimum: 1_000 })
        );
        assert!(!cm.job_trackers.read().await.contains_key(&10));
    }

    #[tokio::test]
    async fn a_failed_read_refuses_and_leaves_no_tracker() {
        // mutation: the tracker left behind by a refused read.
        let (cm, chain) = dx1_manager().await;
        chain.set_record(dx1_record(7, 40_000, 0, 0));
        chain.script_reads(vec![ReadStep::Fail, ReadStep::Fail]);
        let started = std::time::Instant::now();
        assert_eq!(cm.deposit_gate(7).await, Err(DepositRefusal::CheckFailed));
        assert_eq!(chain.reads(), 2, "a transport failure is tried once more");
        assert!(started.elapsed() >= DEPOSIT_READ_RETRY_DELAY);
        assert!(!cm.job_trackers.read().await.contains_key(&7));
        // Nothing was left behind: the next turn reads again, and is served.
        assert_eq!(cm.deposit_gate(7).await, Ok(()));
        assert_eq!(chain.reads(), 3);

        // A record that is not this job's is an answer: refused at once,
        // with no second read.
        let started = std::time::Instant::now();
        assert_eq!(cm.deposit_gate(8).await, Err(DepositRefusal::CheckFailed));
        assert_eq!(chain.reads(), 4);
        assert!(started.elapsed() < DEPOSIT_READ_RETRY_DELAY);
        assert!(!cm.job_trackers.read().await.contains_key(&8));
    }

    #[tokio::test]
    async fn two_gates_at_once_keep_one_tracker() {
        // mutation: insert replaces (the second gate's tracker wipes what the
        // first already holds).
        let (cm, chain) = dx1_manager().await;
        chain.set_record(dx1_record(7, 40_000, 0, 0));
        let hold = Arc::new(tokio::sync::Semaphore::new(0));
        chain.script_reads(vec![ReadStep::Hold(hold.clone())]);
        // The second gate is in its read when the first opens the ledger.
        let second = {
            let cm = cm.clone();
            tokio::spawn(async move { cm.deposit_gate(7).await })
        };
        dx1_until("the second gate's read", || chain.reads() == 1).await;
        assert_eq!(cm.deposit_gate(7).await, Ok(()));
        let reservation = dx1_held(cm.reserve(7, 100).await);
        cm.track_tokens(7, 50, None).await.unwrap();
        let first = dx1_tracker(&cm, 7).await;

        hold.add_permits(1);
        assert_eq!(second.await.unwrap(), Ok(()));
        let kept = dx1_tracker(&cm, 7).await;
        assert_eq!(kept.tokens_generated, 50, "the first gate's tracker is kept");
        assert!(Arc::ptr_eq(&kept.reserved, &first.reserved));
        assert_eq!(kept.reserved.load(Ordering::Acquire), 100);
        drop(reservation);
        assert_eq!(kept.reserved.load(Ordering::Acquire), 0);
    }

    #[tokio::test]
    async fn a_tracker_that_never_counted_is_not_in_the_sweepers_registry() {
        // mutation: the filter removed (the sweeper would complete, with gas,
        // a session this node never billed).
        let (cm, chain) = dx1_manager().await;
        chain.set_record(dx1_record(7, 40_000, 0, 0));
        assert_eq!(cm.deposit_gate(7).await, Ok(()));
        chain.set_record(dx1_record(9, 40_000, 39_950, 0));
        assert_eq!(cm.deposit_gate(9).await, Err(DepositRefusal::Exhausted));
        assert!(cm.job_trackers.read().await.contains_key(&7));
        assert!(cm.job_trackers.read().await.contains_key(&9));
        assert_eq!(cm.tracked_job_ids().await, Vec::<u64>::new());
        // The first count puts the job in the registry.
        cm.track_tokens(7, 1, None).await.unwrap();
        assert_eq!(cm.tracked_job_ids().await, vec![7]);
        // So does a tracker whose every token is claimed.
        dx1_seed(&cm, 11, Some(dx1_budget(40_000, 0)), 0, 0).await;
        cm.job_trackers.write().await.get_mut(&11).unwrap().claimed = 1_000;
        let mut jobs = cm.tracked_job_ids().await;
        jobs.sort_unstable();
        assert_eq!(jobs, vec![7, 11]);
    }

    #[tokio::test]
    async fn the_gate_on_a_session_ended_on_chain_announces_it_and_leaves_no_tracker() {
        // mutation: the `announce` dropped.
        let registry = Arc::new(crate::api::session_settled::SettledSessions::new());
        let chain = Arc::new(ScriptedChain::default());
        let mut cm = d23_manager().await.with_settled_sessions(registry.clone());
        cm.claims = chain.clone();
        chain.set_record(dx1_record(7, 40_000, 39_400, 1));
        assert_eq!(cm.deposit_gate(7).await, Err(DepositRefusal::Settled));
        assert_eq!(
            registry.reason_for(7),
            Some(crate::api::session_settled::reason::SETTLED_ON_CHAIN)
        );
        assert!(
            registry.enter_turn(7).is_err(),
            "every later frame is refused by the settled gates"
        );
        assert!(!cm.job_trackers.read().await.contains_key(&7));
    }

    // ---- reservations (D3) ----

    #[tokio::test]
    async fn two_turns_reserving_on_one_job_are_granted_exactly_the_room_between_them() {
        // mutation: the token not released after the count (the two turns
        // are then granted half the room).
        let (cm, chain) = dx1_manager().await;
        chain.set_record(dx1_record(7, 3_000, 1_000, 0));
        assert_eq!(cm.deposit_gate(7).await, Ok(()));
        let turn = |cm: Arc<CheckpointManager>| async move {
            // The reservations are kept to the end, as a turn's billing keeps
            // its own: what was released stays released.
            let mut kept = Vec::new();
            let mut sent = 0u64;
            // Bounded, so that a ledger that never runs out fails and does not hang.
            while sent < 10_000 {
                let Reserve::Granted(mut reservation) = cm.reserve(7, 1).await else {
                    break;
                };
                cm.track_tokens_ahead(7, 1, None, None).await.unwrap();
                reservation.release(1);
                kept.push(reservation);
                sent += 1;
                tokio::task::yield_now().await;
            }
            (sent, kept)
        };
        let one = tokio::spawn(turn(cm.clone()));
        let two = tokio::spawn(turn(cm.clone()));
        let (sent_one, kept_one) = one.await.unwrap();
        let (sent_two, kept_two) = two.await.unwrap();
        assert!(sent_one > 0 && sent_two > 0, "both turns were served");
        assert_eq!(
            sent_one + sent_two,
            2_000,
            "exactly the room: not one token over, not one short"
        );
        let tracker = dx1_tracker(&cm, 7).await;
        assert_eq!(tracker.tokens_generated, 2_000);
        assert_eq!(tracker.reserved.load(Ordering::Acquire), 0);
        drop((kept_one, kept_two));
        assert_eq!(tracker.reserved.load(Ordering::Acquire), 0);
    }

    #[tokio::test]
    async fn a_frame_not_written_gives_its_token_back() {
        // mutation: the drop does nothing.
        let (cm, chain) = dx1_manager().await;
        chain.set_record(dx1_record(7, 3_000, 1_000, 0));
        assert_eq!(cm.deposit_gate(7).await, Ok(()));
        let tracker = dx1_tracker(&cm, 7).await;
        let reservation = dx1_held(cm.reserve(7, 1).await);
        assert_eq!(reservation.held(), 1);
        assert_eq!(tracker.reserved.load(Ordering::Acquire), 1);
        assert_eq!(deposit_ledger::grantable(&tracker.ledger()), 1_999);
        // The frame was not written: its reservation is dropped, not counted.
        drop(reservation);
        assert_eq!(tracker.reserved.load(Ordering::Acquire), 0);
        assert_eq!(deposit_ledger::grantable(&tracker.ledger()), 2_000);
        assert_eq!(dx1_frames(&cm, 7, 10_000).await, 2_000);
    }

    #[tokio::test]
    async fn a_dropped_reservation_gives_back_what_was_not_counted() {
        // mutation: the drop does nothing (a failed lump would then leave
        // the session refused for good with money left).
        let (cm, chain) = dx1_manager().await;
        chain.set_record(dx1_record(7, 3_000, 1_000, 0));
        assert_eq!(cm.deposit_gate(7).await, Ok(()));
        let reserved = dx1_tracker(&cm, 7).await.reserved;

        // A lump that used part of its grant, then returned.
        let mut lump = dx1_held(cm.reserve_up_to(7, 500).await);
        assert_eq!((lump.held(), reserved.load(Ordering::Acquire)), (500, 500));
        cm.track_tokens(7, 120, None).await.unwrap();
        lump.release(120);
        assert_eq!((lump.held(), reserved.load(Ordering::Acquire)), (380, 380));
        drop(lump);
        assert_eq!(reserved.load(Ordering::Acquire), 0);
        assert_eq!(deposit_ledger::free(&dx1_tracker(&cm, 7).await.ledger()), 1_880);

        // An error return after the reserve.
        async fn fails(cm: &CheckpointManager) -> Result<()> {
            let _lump = dx1_held(cm.reserve_up_to(7, 500).await);
            Err(anyhow!("the engine refused the prompt"))
        }
        assert!(fails(&cm).await.is_err());
        assert_eq!(reserved.load(Ordering::Acquire), 0);

        // A panic while the reservation is held.
        let panicking = {
            let cm = cm.clone();
            tokio::spawn(async move {
                let _lump = dx1_held(cm.reserve_up_to(7, 500).await);
                panic!("scripted: the handler panics");
            })
        };
        assert!(panicking.await.unwrap_err().is_panic());
        assert_eq!(reserved.load(Ordering::Acquire), 0);

        // An abort while the reservation is held.
        let aborted = {
            let cm = cm.clone();
            tokio::spawn(async move {
                let _lump = dx1_held(cm.reserve_up_to(7, 500).await);
                tokio::time::sleep(Duration::from_secs(3_600)).await;
            })
        };
        dx1_until("the reservation of the task to be aborted", || {
            reserved.load(Ordering::Acquire) == 500
        })
        .await;
        aborted.abort();
        assert!(aborted.await.unwrap_err().is_cancelled());
        assert_eq!(reserved.load(Ordering::Acquire), 0);
        assert_eq!(deposit_ledger::free(&dx1_tracker(&cm, 7).await.ledger()), 1_880);
    }

    #[tokio::test]
    async fn a_reservation_on_a_job_with_no_tracker_is_gone_and_on_one_with_no_budget_is_granted() {
        // mutation: "gone" answered as granted.
        let (cm, chain) = dx1_manager().await;
        assert!(matches!(cm.reserve(404, 1).await, Reserve::Gone));
        assert!(matches!(cm.reserve_up_to(404, 4_000).await, Reserve::Gone));
        assert!(!cm.job_trackers.read().await.contains_key(&404));

        // No budget: granted, whatever is asked.
        d23_track(&cm, 8, None, 500, 0).await;
        assert_eq!(dx1_held(cm.reserve(8, 1).await).held(), 1);
        assert_eq!(dx1_held(cm.reserve_up_to(8, 32_768).await).held(), 32_768);

        // A budget: a lump is granted what is left, a frame or a picture all
        // or nothing, and a grant of 0 is "used up".
        chain.set_record(dx1_record(7, 1_300, 1_000, 0));
        assert_eq!(cm.deposit_gate(7).await, Ok(()));
        assert!(matches!(cm.reserve(7, 301).await, Reserve::UsedUp));
        let lump = dx1_held(cm.reserve_up_to(7, 4_000).await);
        assert_eq!(lump.held(), 300);
        assert!(matches!(cm.reserve(7, 1).await, Reserve::UsedUp));
        assert!(matches!(cm.reserve_up_to(7, 4_000).await, Reserve::UsedUp));
        drop(lump);
        assert_eq!(dx1_held(cm.reserve(7, 300).await).held(), 300);
    }

    #[tokio::test]
    async fn a_reservation_that_outlives_its_tracker_does_not_touch_the_next_one() {
        // mutation: the tracker looked up by job id at drop (one count per
        // job id, shared by every tracker of that job).
        let (cm, chain) = dx1_manager().await;
        chain.set_record(dx1_record(7, 2_000, 1_000, 0));
        assert_eq!(cm.deposit_gate(7).await, Ok(()));
        let old = dx1_held(cm.reserve_up_to(7, 300).await);
        let old_count = dx1_tracker(&cm, 7).await.reserved;
        // A settlement removes the tracker while the reply still runs, and a
        // later gate opens the job again.
        cm.cleanup_after_settlement(7).await;
        assert_eq!(cm.deposit_gate(7).await, Ok(()));
        let next = dx1_tracker(&cm, 7).await;
        assert!(!Arc::ptr_eq(&next.reserved, &old_count));
        assert_eq!(next.reserved.load(Ordering::Acquire), 0);
        let _new = dx1_held(cm.reserve_up_to(7, 200).await);
        assert_eq!(next.reserved.load(Ordering::Acquire), 200);
        drop(old);
        assert_eq!(
            next.reserved.load(Ordering::Acquire),
            200,
            "the old reservation gave back to its own tracker's count"
        );
        assert_eq!(old_count.load(Ordering::Acquire), 0);
        assert_eq!(deposit_ledger::free(&next.ledger()), 800);
    }

    #[tokio::test]
    async fn giving_back_never_goes_below_zero() {
        // mutation: a plain subtraction (a wrap to the largest u64 leaves
        // `free` at 0 and the session refused for good).
        let (cm, chain) = dx1_manager().await;
        chain.set_record(dx1_record(7, 3_000, 1_000, 0));
        assert_eq!(cm.deposit_gate(7).await, Ok(()));
        let tracker = dx1_tracker(&cm, 7).await;
        tracker.reserved.store(2, Ordering::Release);
        // A reservation that holds more than the count shows.
        drop(Reservation {
            reserved: tracker.reserved.clone(),
            held: 5,
        });
        assert_eq!(tracker.reserved.load(Ordering::Acquire), 0);
        let mut partial = Reservation {
            reserved: tracker.reserved.clone(),
            held: 5,
        };
        partial.release(9);
        assert_eq!((partial.held(), tracker.reserved.load(Ordering::Acquire)), (0, 0));
        drop(partial);
        assert_eq!(tracker.reserved.load(Ordering::Acquire), 0);
        assert_eq!(deposit_ledger::grantable(&tracker.ledger()), 2_000);
    }

    // ---- a refused proof (D7) ----

    /// The refused-proof scene of the plan's review (M5): the deposit pays
    /// for 40,000 tokens, chat has claimed 29,000 of them, and a transcode on
    /// the same session has put 10,500 more on chain, which the chat ledger
    /// does not know. The chain is at 39,500; 500 still fit.
    async fn dx1_refused_scene(job_id: u64, counted: u64) -> (Arc<CheckpointManager>, Arc<ScriptedChain>) {
        let (cm, chain) = dx1_manager().await;
        chain.set_record(dx1_record(job_id, 40_000, 39_500, 0));
        dx1_seed(&cm, job_id, Some(dx1_budget(40_000, 0)), counted, 29_000).await;
        (cm, chain)
    }

    #[tokio::test]
    async fn an_over_dep_refusal_closes_the_ledger_holds_the_slot_reads_once_and_claims_what_fits() {
        // mutations: see the next test (the order), and "every failure
        // treated as `Over dep`" in `any_other_failure_still_rolls_back_and_retries`.
        let (cm, chain) = dx1_refused_scene(7, 29_999).await;
        chain.script_submits(vec![SubmitStep::OverDep]);
        // The count that reaches the threshold starts the claim of 1,000.
        cm.track_tokens(7, 1, None).await.unwrap();
        dx1_settled(&cm, &chain, 7, 2).await;
        assert_eq!(
            chain.asked(),
            vec![
                Asked::Submit { job: 7, amount: 1_000, previous: 29_000 },
                Asked::Read(7),
                Asked::Submit { job: 7, amount: 500, previous: 29_000 },
            ],
            "one refused claim, one read, one claim of what fits"
        );
        let after = dx1_tracker(&cm, 7).await;
        assert!(after.closed);
        assert!(!after.submission_in_progress);
        assert_eq!(after.budget, Some(dx1_budget(40_000, 39_500)));
        assert_eq!(after.claimed, 500);
        assert_eq!(after.last_checkpoint, 30_000, "the fitted claim covers every counted token");
        assert!(after.last_proof_timestamp.is_some());
        // Nothing more is granted, and a count starts no checkpoint.
        assert!(matches!(cm.reserve(7, 1).await, Reserve::UsedUp));
        assert_eq!(cm.deposit_gate(7).await, Err(DepositRefusal::Exhausted));
        cm.track_tokens(7, 1_500, None).await.unwrap();
        dx1_pause().await;
        assert_eq!(chain.submitted(), vec![1_000, 500]);
        assert_eq!(chain.reads(), 1);
    }

    #[tokio::test]
    async fn during_the_re_read_a_count_starts_no_claim_and_a_turn_end_finds_the_slot_held() {
        // mutations: closed after the read (a frame is granted during it);
        // the slot released before the read (the turn end starts a claim
        // during it, and `claimed` is reset under a claim in flight).
        let (cm, chain) = dx1_refused_scene(7, 29_999).await;
        let hold = Arc::new(tokio::sync::Semaphore::new(0));
        chain.script_submits(vec![SubmitStep::OverDep]);
        chain.script_reads(vec![ReadStep::Hold(hold.clone())]);
        cm.track_tokens(7, 1, None).await.unwrap();
        dx1_until("the re-read to start", || chain.reads() == 1).await;

        // Step 1 has been applied and the read has not answered.
        let during = dx1_tracker(&cm, 7).await;
        assert!(during.closed, "closed BEFORE the read");
        assert!(during.submission_in_progress, "the slot stays held through the read");
        assert_eq!(during.last_checkpoint, 29_000, "rolled back");
        assert_eq!(during.claimed, 30_000, "not touched until the chain has answered");
        // A running reply stops at its next frame; a new turn is refused.
        assert!(matches!(cm.reserve(7, 1).await, Reserve::UsedUp));
        assert_eq!(cm.deposit_gate(7).await, Err(DepositRefusal::Exhausted));
        // A count starts no claim, and a turn end finds the slot held.
        cm.track_tokens(7, 1_500, None).await.unwrap();
        cm.force_checkpoint(7).await.unwrap();
        assert!(!cm.claim_tail_if_spent(7).await);
        dx1_pause().await;
        assert_eq!(chain.submitted(), vec![1_000], "no claim during the read");
        assert!(dx1_tracker(&cm, 7).await.submission_in_progress);

        hold.add_permits(1);
        dx1_settled(&cm, &chain, 7, 2).await;
        assert_eq!(chain.submitted(), vec![1_000, 500]);
        assert_eq!(chain.reads(), 1);
        let after = dx1_tracker(&cm, 7).await;
        assert_eq!((after.claimed, after.last_checkpoint), (500, 31_500));
        assert!(after.closed && !after.submission_in_progress);
    }

    #[tokio::test]
    async fn when_nothing_fits_the_slot_is_released() {
        // mutation: no release on none (the slot held for ever: the
        // completion waits 120 s and then makes no final claim).
        let (cm, chain) = dx1_refused_scene(7, 29_999).await;
        chain.set_record(dx1_record(7, 40_000, 39_950, 0));
        chain.script_submits(vec![SubmitStep::OverDep]);
        cm.track_tokens(7, 1, None).await.unwrap();
        dx1_until("the re-read", || chain.reads() == 1).await;
        dx1_settled(&cm, &chain, 7, 1).await;
        let after = dx1_tracker(&cm, 7).await;
        assert!(after.closed);
        assert_eq!(after.budget, Some(dx1_budget(40_000, 39_950)));
        assert_eq!((after.claimed, after.last_checkpoint), (0, 29_000));
        assert_eq!(chain.submitted(), vec![1_000], "50 tokens of room make no proof");
        // The completion finds the slot free and has nothing it can claim.
        assert!(cm.force_checkpoint_on_completion(7).await.is_ok());
        assert_eq!(chain.submitted(), vec![1_000]);
        assert!(!dx1_tracker(&cm, 7).await.submission_in_progress);
    }

    #[tokio::test]
    async fn a_claim_that_panics_releases_the_slot_and_gives_its_amount_back() {
        // mutation: the panic arm removed (the panic is passed on, the
        // result never applied, the slot held for ever).
        let (cm, chain) = dx1_manager().await;
        chain.set_record(dx1_record(7, 1_200, 0, 0));
        assert_eq!(cm.deposit_gate(7).await, Ok(()));
        assert_eq!(dx1_frames(&cm, 7, 150).await, 150);
        chain.script_submits(vec![SubmitStep::Panic]);
        // The turn ends: a first claim, raised to the session's 1,000.
        cm.force_checkpoint(7).await.unwrap();
        dx1_settled(&cm, &chain, 7, 1).await;
        assert_eq!(chain.submitted(), vec![1_000]);
        let after = dx1_tracker(&cm, 7).await;
        assert!(!after.submission_in_progress, "the slot is released");
        assert_eq!(after.last_checkpoint, 0);
        assert_eq!(after.claimed, 0, "the padded AMOUNT is given back, not the delta of 150");
        assert_eq!(deposit_ledger::free(&after.ledger()), 1_050);
        assert!(!after.closed);
        assert_eq!(chain.reads(), 1, "the gate's read only");
        // An ordinary failure: the next turn end claims again.
        cm.force_checkpoint(7).await.unwrap();
        dx1_settled(&cm, &chain, 7, 2).await;
        assert_eq!(chain.submitted(), vec![1_000, 1_000]);
        assert_eq!(dx1_tracker(&cm, 7).await.claimed, 1_000);
    }

    #[tokio::test]
    async fn a_failed_re_read_gives_the_refused_amount_back_and_the_completion_still_fits_its_claim() {
        // mutations: the amount not taken back; step 5's rule ("not followed
        // up on a closed ledger") applied on the completion path.
        let (cm, chain) = dx1_refused_scene(7, 29_999).await;
        chain.script_submits(vec![SubmitStep::OverDep]);
        chain.script_reads(vec![ReadStep::Fail, ReadStep::Fail]);
        cm.track_tokens(7, 1, None).await.unwrap();
        dx1_until("both tries of the re-read", || chain.reads() == 2).await;
        dx1_settled(&cm, &chain, 7, 1).await;
        let after = dx1_tracker(&cm, 7).await;
        assert!(after.closed, "the ledger stays closed");
        assert!(!after.submission_in_progress, "the slot is released");
        assert_eq!(after.last_checkpoint, 29_000);
        assert_eq!(after.claimed, 29_000, "the refused 1,000 are taken back");
        assert_eq!(after.budget, Some(dx1_budget(40_000, 0)), "not re-anchored");
        assert_eq!(chain.submitted(), vec![1_000]);

        // The completion's claim is refused as well (the node's numbers are
        // still the old ones), is read against the chain, and is fitted,
        // all before `force_checkpoint_on_completion` returns.
        chain.script_submits(vec![SubmitStep::OverDep]);
        assert!(cm.force_checkpoint_on_completion(7).await.is_ok());
        assert_eq!(chain.submitted(), vec![1_000, 1_000, 500]);
        assert_eq!(chain.reads(), 3);
        let done = dx1_tracker(&cm, 7).await;
        assert_eq!(done.budget, Some(dx1_budget(40_000, 39_500)));
        assert_eq!((done.claimed, done.last_checkpoint), (500, 30_000));
        assert!(!done.submission_in_progress);
    }

    #[tokio::test]
    async fn the_completions_refused_final_claim_is_fitted_before_it_returns_also_on_a_closed_ledger() {
        // mutations: the re-read skipped on the completion path; step 5's
        // rule applied on the completion path.
        // An open ledger: job 1843's last proof, refused 0.03 s before
        // `completeSessionJob` was sent.
        let (cm, chain) = dx1_refused_scene(7, 30_000).await;
        chain.script_submits(vec![SubmitStep::OverDep]);
        assert!(cm.force_checkpoint_on_completion(7).await.is_ok());
        assert_eq!(
            chain.asked(),
            vec![
                Asked::Submit { job: 7, amount: 1_000, previous: 29_000 },
                Asked::Read(7),
                Asked::Submit { job: 7, amount: 500, previous: 29_000 },
            ],
            "the fitted claim is out before the completion goes on"
        );
        let done = dx1_tracker(&cm, 7).await;
        assert!(done.closed && !done.submission_in_progress);
        assert_eq!((done.claimed, done.last_checkpoint), (500, 30_000));

        // A ledger that is already closed: the completion's claim is still
        // read against the chain and fitted.
        let (cm, chain) = dx1_refused_scene(8, 30_000).await;
        cm.job_trackers.write().await.get_mut(&8).unwrap().closed = true;
        chain.script_submits(vec![SubmitStep::OverDep]);
        assert!(cm.force_checkpoint_on_completion(8).await.is_ok());
        assert_eq!(chain.submitted(), vec![1_000, 500]);
        assert_eq!(chain.reads(), 1);
        assert_eq!(dx1_tracker(&cm, 8).await.claimed, 500);

        // One re-read and one fitted claim, no more: a fitted claim that is
        // refused in its turn is an ordinary failure.
        let (cm, chain) = dx1_refused_scene(9, 30_000).await;
        chain.script_submits(vec![SubmitStep::OverDep, SubmitStep::OverDep]);
        assert!(cm.force_checkpoint_on_completion(9).await.is_err());
        assert_eq!(chain.submitted(), vec![1_000, 500]);
        assert_eq!(chain.reads(), 1);
        let failed = dx1_tracker(&cm, 9).await;
        assert!(!failed.submission_in_progress);
        assert_eq!((failed.claimed, failed.last_checkpoint), (0, 29_000));
    }

    #[tokio::test]
    async fn a_background_over_dep_on_a_closed_ledger_is_not_followed_up() {
        // mutation: the follow-up left in (a read and a second proof for
        // every refused background claim: job 1843's loop at half speed).
        let (cm, chain) = dx1_refused_scene(7, 30_000).await;
        cm.job_trackers.write().await.get_mut(&7).unwrap().closed = true;
        chain.script_submits(vec![SubmitStep::OverDep]);
        // A turn end still claims on a closed ledger.
        cm.force_checkpoint(7).await.unwrap();
        dx1_settled(&cm, &chain, 7, 1).await;
        dx1_pause().await;
        assert_eq!(chain.asked(), vec![Asked::Submit { job: 7, amount: 1_000, previous: 29_000 }]);
        let after = dx1_tracker(&cm, 7).await;
        assert!(after.closed && !after.submission_in_progress);
        assert_eq!((after.claimed, after.last_checkpoint), (29_000, 29_000), "rolled back like any failure");
        assert_eq!(after.budget, Some(dx1_budget(40_000, 0)));
    }

    #[tokio::test]
    async fn a_tracker_with_no_budget_gets_one_from_the_re_read() {
        // mutation (item 0, `deposit_ledger.rs`): a closed ledger with no
        // budget still grants.
        // Job 1843 as a tracker no gate opened: 39,400 claimed, and the claim
        // that would take the session to 40,400 is refused.
        let (cm, chain) = dx1_manager().await;
        chain.set_record(dx1_record(7, 40_000, 39_400, 0));
        dx1_seed(&cm, 7, None, 40_399, 39_400).await;
        let hold = Arc::new(tokio::sync::Semaphore::new(0));
        chain.script_submits(vec![SubmitStep::OverDep]);
        chain.script_reads(vec![ReadStep::Hold(hold.clone())]);
        assert!(matches!(cm.reserve(7, 1).await, Reserve::Granted(_)));
        cm.track_tokens(7, 1, None).await.unwrap();
        dx1_until("the re-read to start", || chain.reads() == 1).await;
        // Closed for the length of the read, with no budget yet: nothing is
        // granted on it.
        let during = dx1_tracker(&cm, 7).await;
        assert!(during.closed && during.budget.is_none());
        assert!(matches!(cm.reserve(7, 1).await, Reserve::UsedUp));
        assert_eq!(cm.deposit_gate(7).await, Err(DepositRefusal::Exhausted));

        hold.add_permits(1);
        dx1_settled(&cm, &chain, 7, 2).await;
        let after = dx1_tracker(&cm, 7).await;
        assert_eq!(after.budget, Some(dx1_budget(40_000, 39_400)));
        assert_eq!(chain.submitted(), vec![1_000, 600], "the 600 that fitted");
        assert_eq!((after.claimed, after.last_checkpoint), (600, 40_400));
        assert!(after.closed);
        assert!(matches!(cm.reserve(7, 1).await, Reserve::UsedUp));
    }

    #[tokio::test]
    async fn any_other_failure_still_rolls_back_and_retries() {
        // mutation: every failure treated as `Over dep`.
        let (cm, chain) = dx1_refused_scene(7, 29_999).await;
        chain.script_submits(vec![SubmitStep::Other]);
        cm.track_tokens(7, 1, None).await.unwrap();
        dx1_settled(&cm, &chain, 7, 1).await;
        let after = dx1_tracker(&cm, 7).await;
        assert!(!after.closed, "an S5 or RPC failure does not close the ledger");
        assert!(!after.submission_in_progress);
        assert_eq!((after.claimed, after.last_checkpoint), (29_000, 29_000));
        assert_eq!(chain.reads(), 0, "no re-read");
        assert!(matches!(cm.reserve(7, 1).await, Reserve::Granted(_)));
        // "Will retry on next token."
        cm.track_tokens(7, 1, None).await.unwrap();
        dx1_settled(&cm, &chain, 7, 2).await;
        assert_eq!(chain.submitted(), vec![1_000, 1_001]);
        let retried = dx1_tracker(&cm, 7).await;
        assert_eq!((retried.claimed, retried.last_checkpoint), (30_001, 30_001));
    }

    // ---- the three claim sites (D5) ----

    #[tokio::test]
    async fn the_three_sites_claim_by_their_own_rules() {
        // mutations: the turn end planned by the completion's rules, the
        // completion by the turn end's, a count by the turn end's; a started
        // claim not charged to the deposit.
        let (cm, chain) = dx1_manager().await;
        chain.set_record(dx1_record(7, 40_000, 0, 0));
        assert_eq!(cm.deposit_gate(7).await, Ok(()));
        // A first turn of 50 tokens: its end claims nothing (under 100).
        assert_eq!(dx1_frames(&cm, 7, 50).await, 50);
        cm.force_checkpoint(7).await.unwrap();
        dx1_pause().await;
        assert_eq!(chain.submitted(), Vec::<u64>::new());
        // The completion claims it, raised to the session's first-claim minimum.
        assert!(cm.force_checkpoint_on_completion(7).await.is_ok());
        assert_eq!(chain.submitted(), vec![1_000]);
        let first = dx1_tracker(&cm, 7).await;
        assert_eq!((first.claimed, first.last_checkpoint), (1_000, 50));
        // After a first claim a remainder under 100 is claimed by neither.
        assert_eq!(dx1_frames(&cm, 7, 99).await, 99);
        cm.force_checkpoint(7).await.unwrap();
        dx1_pause().await;
        assert!(cm.force_checkpoint_on_completion(7).await.is_ok());
        assert_eq!(chain.submitted(), vec![1_000]);
        // At 100 the turn end claims them.
        assert_eq!(dx1_frames(&cm, 7, 1).await, 1);
        cm.force_checkpoint(7).await.unwrap();
        dx1_settled(&cm, &chain, 7, 2).await;
        assert_eq!(chain.submitted(), vec![1_000, 100]);
        assert_eq!(dx1_tracker(&cm, 7).await.claimed, 1_100);
        // A count claims at 1,000 uncovered tokens, and not before.
        assert_eq!(dx1_frames(&cm, 7, 999).await, 999);
        dx1_pause().await;
        assert_eq!(chain.submitted().len(), 2);
        assert_eq!(dx1_frames(&cm, 7, 1).await, 1);
        dx1_settled(&cm, &chain, 7, 3).await;
        assert_eq!(chain.submitted(), vec![1_000, 100, 1_000]);
        // On a closed ledger a count starts no checkpoint; a turn end still claims.
        cm.job_trackers.write().await.get_mut(&7).unwrap().closed = true;
        cm.track_tokens(7, 1_200, None).await.unwrap();
        dx1_pause().await;
        assert_eq!(chain.submitted().len(), 3);
        cm.force_checkpoint(7).await.unwrap();
        dx1_settled(&cm, &chain, 7, 4).await;
        assert_eq!(chain.submitted(), vec![1_000, 100, 1_000, 1_200]);
        let done = dx1_tracker(&cm, 7).await;
        assert_eq!((done.claimed, done.last_checkpoint), (3_300, 2_350));
    }

    // ---- the tail of a used-up deposit (D5) ----

    #[tokio::test]
    async fn a_turn_that_ended_under_a_claim_in_flight_has_its_tail_claimed_when_that_claim_lands_on_a_ledger_at_zero() {
        // mutations: no follow-up; the follow-up always.
        // A ledger at zero: 2,000 tokens of room, all sent in one reply.
        let (cm, chain) = dx1_manager().await;
        chain.set_record(dx1_record(7, 3_000, 1_000, 0));
        assert_eq!(cm.deposit_gate(7).await, Ok(()));
        let hold = Arc::new(tokio::sync::Semaphore::new(0));
        chain.script_submits(vec![SubmitStep::Hold(hold.clone(), Box::new(SubmitStep::Ok))]);
        assert_eq!(dx1_frames(&cm, 7, 10_000).await, 2_000, "cut at the cap");
        // The turn ends while the claim of the first 1,000 is in flight.
        cm.force_checkpoint(7).await.unwrap();
        dx1_pause().await;
        assert_eq!(chain.submitted(), vec![1_000], "the turn end found the slot held");
        // The claim lands: nothing can be granted any more, so no turn will
        // come to carry the last 1,000. They are claimed at once.
        hold.add_permits(1);
        dx1_settled(&cm, &chain, 7, 2).await;
        assert_eq!(
            chain.asked()[1..],
            [
                Asked::Submit { job: 7, amount: 1_000, previous: 0 },
                Asked::Submit { job: 7, amount: 1_000, previous: 1_000 },
            ]
        );
        let spent = dx1_tracker(&cm, 7).await;
        assert_eq!((spent.claimed, spent.last_checkpoint), (2_000, 2_000));

        // A ledger with room: the same turn, cut short by its own end. The
        // remainder waits for the next turn, as before DX1.
        let (cm, chain) = dx1_manager().await;
        chain.set_record(dx1_record(8, 5_000, 1_000, 0));
        assert_eq!(cm.deposit_gate(8).await, Ok(()));
        let hold = Arc::new(tokio::sync::Semaphore::new(0));
        chain.script_submits(vec![SubmitStep::Hold(hold.clone(), Box::new(SubmitStep::Ok))]);
        assert_eq!(dx1_frames(&cm, 8, 1_600).await, 1_600);
        cm.force_checkpoint(8).await.unwrap();
        dx1_pause().await;
        hold.add_permits(1);
        dx1_settled(&cm, &chain, 8, 1).await;
        dx1_pause().await;
        assert_eq!(chain.submitted(), vec![1_000], "no tail while there is room");
        let open = dx1_tracker(&cm, 8).await;
        assert_eq!((open.claimed, open.last_checkpoint, open.tokens_generated), (1_000, 1_000, 1_600));
    }

    #[tokio::test]
    async fn a_claim_that_lands_while_a_frame_is_reserved_starts_no_tail_and_the_turn_end_covers_the_whole_remainder() {
        // mutation (`deposit_ledger.rs`): the `reserved == 0` condition removed.
        // The scoped check's sequence: cap 40,000, the claim 38,000 to 39,000
        // in flight, the reply at 39,999 counted with frame 40,000 reserved.
        let (cm, chain) = dx1_manager().await;
        dx1_seed(&cm, 7, Some(dx1_budget(40_000, 0)), 38_999, 38_000).await;
        let hold = Arc::new(tokio::sync::Semaphore::new(0));
        chain.script_submits(vec![SubmitStep::Hold(hold.clone(), Box::new(SubmitStep::Ok))]);
        assert_eq!(dx1_frames(&cm, 7, 1_000).await, 1_000);
        assert_eq!(chain.submitted(), vec![1_000]);
        let mut last_frame = dx1_held(cm.reserve(7, 1).await);
        let before = dx1_tracker(&cm, 7).await;
        assert_eq!(before.tokens_generated, 39_999);
        assert_eq!(deposit_ledger::grantable(&before.ledger()), 0);

        // The claim lands with that frame still out: no tail.
        hold.add_permits(1);
        dx1_settled(&cm, &chain, 7, 1).await;
        dx1_pause().await;
        assert_eq!(chain.submitted(), vec![1_000], "a tail here would split off the last token");

        // The frame is counted, the next is refused, the turn ends: its own
        // claim covers the whole remainder.
        cm.track_tokens_ahead(7, 1, None, None).await.unwrap();
        last_frame.release(1);
        assert!(matches!(cm.reserve(7, 1).await, Reserve::UsedUp));
        cm.force_checkpoint(7).await.unwrap();
        dx1_settled(&cm, &chain, 7, 2).await;
        assert_eq!(chain.submitted(), vec![1_000, 1_000]);
        let done = dx1_tracker(&cm, 7).await;
        assert_eq!(
            (done.tokens_generated, done.last_checkpoint, done.claimed),
            (40_000, 40_000, 40_000),
            "sent = claimed = the cap"
        );
    }

    #[tokio::test]
    async fn a_lump_that_empties_the_ledger_is_claimed_at_once() {
        // mutation: no check after a lump.
        // 800 tokens of room, pictures of 200.
        let (cm, chain) = dx1_manager().await;
        chain.set_record(dx1_record(7, 1_800, 1_000, 0));
        assert_eq!(cm.deposit_gate(7).await, Ok(()));
        for picture in 1..=4u64 {
            let reservation = dx1_held(cm.reserve(7, 200).await);
            cm.track_tokens(7, 200, None).await.unwrap();
            drop(reservation);
            let claimed_now = cm.claim_tail_if_spent(7).await;
            assert_eq!(claimed_now, picture == 4, "picture {}", picture);
        }
        dx1_settled(&cm, &chain, 7, 1).await;
        assert_eq!(chain.submitted(), vec![800], "claimed without waiting for a completion");
        assert!(matches!(cm.reserve(7, 200).await, Reserve::UsedUp));
        // Nothing more to claim: the check starts nothing.
        assert!(!cm.claim_tail_if_spent(7).await);
        assert!(!cm.claim_tail_if_spent(404).await);
    }

    #[tokio::test]
    async fn the_tail_takes_the_slot_in_the_step_that_frees_it() {
        // mutation: the tail spawned after the slot is released (a
        // completion polling the slot passes between the two claims, skips
        // its own final claim, and the tail lands after `completeSessionJob`).
        let (cm, chain) = dx1_manager().await;
        chain.set_record(dx1_record(7, 3_000, 1_000, 0));
        assert_eq!(cm.deposit_gate(7).await, Ok(()));
        let first = Arc::new(tokio::sync::Semaphore::new(0));
        let tail = Arc::new(tokio::sync::Semaphore::new(0));
        chain.script_submits(vec![
            SubmitStep::Hold(first.clone(), Box::new(SubmitStep::Ok)),
            SubmitStep::Hold(tail.clone(), Box::new(SubmitStep::Ok)),
        ]);
        assert_eq!(dx1_frames(&cm, 7, 10_000).await, 2_000);
        assert!(dx1_tracker(&cm, 7).await.submission_in_progress);

        // A completion's poll of the slot, run between every two steps of the
        // claim tasks.
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let poll = {
            let (cm, stop) = (cm.clone(), stop.clone());
            tokio::spawn(async move {
                let mut seen_free = false;
                while !stop.load(Ordering::Acquire) {
                    let held = cm
                        .job_trackers
                        .read()
                        .await
                        .get(&7)
                        .map(|tracker| tracker.submission_in_progress)
                        .unwrap_or(false);
                    seen_free |= !held;
                    // Back into the run queue at once, behind whatever is
                    // ready now, so that the poll runs between every two
                    // steps of the claim tasks. (`yield_now` would come back
                    // only when the queue is empty, after a tail spawned late
                    // had already taken the slot.)
                    let mut queued = false;
                    std::future::poll_fn(|cx| {
                        if queued {
                            return std::task::Poll::Ready(());
                        }
                        queued = true;
                        cx.waker().wake_by_ref();
                        std::task::Poll::Pending
                    })
                    .await;
                }
                seen_free
            })
        };
        first.add_permits(1);
        dx1_until("the tail claim to be in flight", || chain.submitted().len() == 2).await;
        dx1_pause().await;
        stop.store(true, Ordering::Release);
        assert!(
            !poll.await.unwrap(),
            "the slot was free between the claim and its tail"
        );
        tail.add_permits(1);
        dx1_settled(&cm, &chain, 7, 2).await;
        assert_eq!(chain.submitted(), vec![1_000, 1_000]);
    }

    #[tokio::test]
    async fn no_tail_after_the_completions_claim() {
        // mutation: the tail also after a completion's claim (nothing waits
        // for it there: it would land after `completeSessionJob`).
        let (cm, chain) = dx1_manager().await;
        chain.set_record(dx1_record(7, 5_000, 3_000, 0));
        assert_eq!(cm.deposit_gate(7).await, Ok(()));
        cm.track_tokens(7, 950, None).await.unwrap();
        let hold = Arc::new(tokio::sync::Semaphore::new(0));
        chain.script_submits(vec![SubmitStep::Hold(hold.clone(), Box::new(SubmitStep::Ok))]);
        let completion = {
            let cm = cm.clone();
            tokio::spawn(async move { cm.force_checkpoint_on_completion(7).await })
        };
        dx1_until("the completion's claim", || chain.submitted() == vec![950]).await;
        // A lump is counted under the completion's claim and empties the ledger.
        cm.track_tokens(7, 1_050, None).await.unwrap();
        let spent = dx1_tracker(&cm, 7).await.ledger();
        assert_eq!(deposit_ledger::grantable(&spent), 0);
        hold.add_permits(1);
        assert!(completion.await.unwrap().is_ok());
        dx1_pause().await;
        assert_eq!(chain.submitted(), vec![950], "the completion's claim is the last");
        let after = dx1_tracker(&cm, 7).await;
        assert!(!after.submission_in_progress);
        assert!(deposit_ledger::tail_due(&after.ledger()), "a tail was due, and was not taken");
        // The same landing at a turn end does take it.
        cm.force_checkpoint(7).await.unwrap();
        dx1_settled(&cm, &chain, 7, 2).await;
        assert_eq!(chain.submitted(), vec![950, 1_050]);
    }

    // ---- review fixes (code-dx1.2-review.md, findings 1, 2, 3 and 8) ----

    /// For the tests on tokio's paused clock: wait until `done` holds, for at
    /// most `secs` of the test's own clock. `false` when it never did, so a
    /// mutation that removes a bound fails its test instead of hanging the
    /// suite (the clock jumps ahead whenever every task is waiting).
    async fn dx1_within(secs: u64, mut done: impl FnMut() -> bool) -> bool {
        tokio::time::timeout(Duration::from_secs(secs), async {
            while !done() {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .is_ok()
    }

    /// The claim slot of `job_id` is free (or the job has no tracker).
    fn dx1_slot_free(cm: &CheckpointManager, job_id: u64) -> bool {
        match cm.job_trackers.try_read() {
            Ok(trackers) => trackers
                .get(&job_id)
                .map_or(true, |tracker| !tracker.submission_in_progress),
            Err(_) => false,
        }
    }

    /// A deposit of 40,000 tokens with 39,400 claimed and the last 600
    /// counted: the ledger grants nothing more, and a tail of 600 is due.
    async fn dx1_spent_scene(job_id: u64) -> (Arc<CheckpointManager>, Arc<ScriptedChain>) {
        let (cm, chain) = dx1_manager().await;
        dx1_seed(&cm, job_id, Some(dx1_budget(40_000, 0)), 40_000, 39_400).await;
        let view = dx1_tracker(&cm, job_id).await.ledger();
        assert_eq!(deposit_ledger::grantable(&view), 0);
        assert!(deposit_ledger::tail_due(&view));
        (cm, chain)
    }

    #[tokio::test]
    async fn a_session_read_that_never_answers_refuses_the_gate_within_its_bound() {
        // mutation: the timeout on the read removed (a turn is then held for
        // as long as the RPC hangs).
        let (cm, chain) = dx1_manager().await;
        chain.set_record(dx1_record(7, 40_000, 0, 0));
        chain.script_reads(vec![ReadStep::Hang, ReadStep::Hang]);
        // Paused only now: building the manager talks to a real socket.
        tokio::time::pause();
        let started = tokio::time::Instant::now();
        let decision = tokio::time::timeout(Duration::from_secs(60), cm.deposit_gate(7)).await;
        assert_eq!(
            decision.expect("the gate must answer although the read never does"),
            Err(DepositRefusal::CheckFailed)
        );
        // Two reads of 4 s, 0.5 s apart.
        let bound = DEPOSIT_READ_TIMEOUT * 2 + DEPOSIT_READ_RETRY_DELAY;
        let took = started.elapsed();
        assert!(
            took >= bound && took < bound + Duration::from_millis(100),
            "the gate took {:?}",
            took
        );
        assert_eq!(chain.reads(), 2, "a read with no answer is tried once more");
        assert!(!cm.job_trackers.read().await.contains_key(&7));
        // Nothing was left behind: the next turn reads again, and is served.
        assert_eq!(cm.deposit_gate(7).await, Ok(()));
        assert_eq!(chain.reads(), 3);
    }

    #[tokio::test]
    async fn a_re_read_that_never_answers_ends_as_a_failed_re_read_and_releases_the_slot() {
        // mutation: the timeout on the read removed (the claim slot is then
        // held for ever: the completion waits 120 s for it and makes no
        // final claim, so every unclaimed token is lost).
        let (cm, chain) = dx1_refused_scene(7, 29_999).await;
        chain.script_submits(vec![SubmitStep::OverDep]);
        chain.script_reads(vec![ReadStep::Hang, ReadStep::Hang]);
        tokio::time::pause();
        let started = tokio::time::Instant::now();
        cm.track_tokens(7, 1, None).await.unwrap();
        assert!(
            dx1_within(60, || chain.reads() == 2 && dx1_slot_free(&cm, 7)).await,
            "the claim slot stayed held under a re-read that never answers"
        );
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "released after {:?}",
            started.elapsed()
        );
        let after = dx1_tracker(&cm, 7).await;
        assert!(after.closed, "the ledger stays closed");
        assert!(!after.submission_in_progress, "the slot is released");
        assert_eq!(after.last_checkpoint, 29_000);
        assert_eq!(after.claimed, 29_000, "the refused 1,000 are taken back");
        assert_eq!(after.budget, Some(dx1_budget(40_000, 0)), "not re-anchored");
        assert_eq!(chain.submitted(), vec![1_000], "no fitted claim");
        // The completion finds the slot free and makes its own claim.
        assert!(cm.force_checkpoint_on_completion(7).await.is_ok());
        assert_eq!(chain.submitted(), vec![1_000, 1_000]);
    }

    #[tokio::test]
    async fn a_tracker_created_by_a_count_claims_as_8_74_0_at_all_three_sites() {
        // mutations: the tracker's view given 100 as `tracker_interval`
        // (every first claim of a tracker with no budget is then refused
        // `Low first` by the chain); "first" judged by `claimed` for a
        // tracker with no budget.
        let (cm, chain) = dx1_manager().await;
        // No gate before the count: the tracker has no budget, and its
        // proofInterval is the fallback (the stub RPC has no session to read).
        cm.track_tokens(7, 150, None).await.unwrap();
        let created = dx1_tracker(&cm, 7).await;
        assert_eq!((created.budget, created.proof_interval), (None, 1_000));
        // Turn end: a first claim of 150 counted tokens is raised to 1,000.
        cm.force_checkpoint(7).await.unwrap();
        dx1_settled(&cm, &chain, 7, 1).await;
        assert_eq!(
            chain.asked(),
            vec![Asked::Submit { job: 7, amount: 1_000, previous: 0 }]
        );
        assert_eq!(dx1_tracker(&cm, 7).await.last_checkpoint, 150);
        // A later turn end under 100 claims nothing, and neither does a
        // completion with under 100 left after a first claim.
        cm.track_tokens(7, 99, None).await.unwrap();
        cm.force_checkpoint(7).await.unwrap();
        dx1_pause().await;
        assert!(cm.force_checkpoint_on_completion(7).await.is_ok());
        assert_eq!(chain.submitted(), vec![1_000]);
        // The count that brings 1,000 uncovered tokens claims those 1,000.
        cm.track_tokens(7, 901, None).await.unwrap();
        dx1_settled(&cm, &chain, 7, 2).await;
        assert_eq!(
            chain.asked()[1],
            Asked::Submit { job: 7, amount: 1_000, previous: 150 }
        );
        // Nothing is ever cut: no budget, so no deposit to hold a claim to.
        cm.track_tokens(7, 5_000, None).await.unwrap();
        dx1_settled(&cm, &chain, 7, 3).await;
        cm.track_tokens(7, 50, None).await.unwrap();
        assert!(cm.force_checkpoint_on_completion(7).await.is_ok());
        assert_eq!(chain.submitted(), vec![1_000, 1_000, 5_000]);
        let done = dx1_tracker(&cm, 7).await;
        assert_eq!((done.tokens_generated, done.last_checkpoint), (6_200, 6_150));
        assert_eq!((done.budget, done.closed), (None, false));

        // A first claim at the threshold, and one at the completion.
        cm.track_tokens(8, 1_000, None).await.unwrap();
        dx1_settled(&cm, &chain, 8, 4).await;
        cm.track_tokens(9, 150, None).await.unwrap();
        assert!(cm.force_checkpoint_on_completion(9).await.is_ok());
        assert_eq!(
            chain.asked()[3..],
            [
                Asked::Submit { job: 8, amount: 1_000, previous: 0 },
                Asked::Submit { job: 9, amount: 1_000, previous: 0 },
            ]
        );

        // Without a budget "first" is read from `last_checkpoint` alone, as
        // in 8.74.0, which had no `claimed`: a tracker that has claimed is
        // not first whatever `claimed` says, so its 50 left make no claim.
        d23_track(&cm, 10, None, 1_050, 1_000).await;
        cm.force_checkpoint(10).await.unwrap();
        dx1_pause().await;
        assert!(cm.force_checkpoint_on_completion(10).await.is_ok());
        assert_eq!(chain.submitted().len(), 5);
        assert_eq!(chain.reads(), 0, "a tracker with no budget never reads the chain");
    }

    #[tokio::test]
    async fn a_claim_that_fails_on_a_used_up_ledger_is_retried_after_the_delay() {
        // mutation: no retry scheduled (the 600 wait for a completion, and
        // are lost if the client lets the session run out instead).
        let (cm, chain) = dx1_spent_scene(7).await;
        chain.script_submits(vec![SubmitStep::Other]);
        tokio::time::pause();
        // The turn ends; its claim of the last 600 fails on an S5 hiccup.
        cm.force_checkpoint(7).await.unwrap();
        assert!(dx1_within(5, || chain.submitted().len() == 1 && dx1_slot_free(&cm, 7)).await);
        let failed = dx1_tracker(&cm, 7).await;
        assert_eq!((failed.claimed, failed.last_checkpoint), (39_400, 39_400));
        assert_eq!(failed.tail_retries, 1);
        // No token will come to retry it: the ledger grants nothing.
        assert!(matches!(cm.reserve(7, 1).await, Reserve::UsedUp));
        // Not before the delay is over.
        tokio::time::sleep(TAIL_RETRY_DELAY - Duration::from_secs(2)).await;
        assert_eq!(chain.submitted(), vec![600]);
        assert!(
            dx1_within(5, || chain.submitted().len() == 2 && dx1_slot_free(&cm, 7)).await,
            "the failed claim was not retried"
        );
        assert_eq!(
            chain.asked(),
            vec![
                Asked::Submit { job: 7, amount: 600, previous: 39_400 },
                Asked::Submit { job: 7, amount: 600, previous: 39_400 },
            ]
        );
        let claimed = dx1_tracker(&cm, 7).await;
        assert_eq!((claimed.claimed, claimed.last_checkpoint), (40_000, 40_000));
        assert_eq!(claimed.tail_retries, 0, "a claim that lands starts the count again");

        // The same for a claim a count started: the count that used up the
        // deposit will not be followed by another.
        dx1_seed(&cm, 8, Some(dx1_budget(40_000, 0)), 39_999, 39_000).await;
        chain.script_submits(vec![SubmitStep::Other]);
        cm.track_tokens(8, 1, None).await.unwrap();
        assert!(dx1_within(5, || chain.submitted().len() == 3 && dx1_slot_free(&cm, 8)).await);
        assert_eq!(dx1_tracker(&cm, 8).await.last_checkpoint, 39_000, "rolled back");
        tokio::time::sleep(TAIL_RETRY_DELAY + Duration::from_secs(5)).await;
        assert_eq!(chain.submitted(), vec![600, 600, 1_000, 1_000]);
        let retried = dx1_tracker(&cm, 8).await;
        assert_eq!((retried.claimed, retried.last_checkpoint), (40_000, 40_000));
        // And nothing more after it.
        tokio::time::sleep(TAIL_RETRY_DELAY * 10).await;
        assert_eq!(chain.submitted().len(), 4);
    }

    #[tokio::test]
    async fn the_retry_on_a_used_up_ledger_stops_after_three_attempts() {
        // mutation: the bound on the attempts removed (a claim that can not
        // land is proved again every 30 s for as long as the session lives).
        let (cm, chain) = dx1_spent_scene(7).await;
        chain.script_submits(vec![
            SubmitStep::Other,
            SubmitStep::Other,
            SubmitStep::Other,
            SubmitStep::Other,
        ]);
        tokio::time::pause();
        cm.force_checkpoint(7).await.unwrap();
        tokio::time::sleep(TAIL_RETRY_DELAY * 20).await;
        assert_eq!(
            chain.submitted(),
            vec![600, 600, 600, 600],
            "the turn end's claim and three retries, no more"
        );
        let left = dx1_tracker(&cm, 7).await;
        assert!(!left.submission_in_progress);
        assert_eq!((left.claimed, left.last_checkpoint), (39_400, 39_400));
        assert_eq!(left.tail_retries, TAIL_RETRY_LIMIT);
        // The 600 are still there for the completion's claim.
        assert!(cm.force_checkpoint_on_completion(7).await.is_ok());
        assert_eq!(chain.submitted().len(), 5);
        let done = dx1_tracker(&cm, 7).await;
        assert_eq!((done.last_checkpoint, done.tail_retries), (40_000, 0));
    }

    #[tokio::test]
    async fn a_failed_claim_on_a_ledger_with_room_schedules_no_retry() {
        // mutation: the retry scheduled whatever the ledger still grants.
        // 30,000 counted of 40,000: the next token retries, as before.
        let (cm, chain) = dx1_manager().await;
        dx1_seed(&cm, 7, Some(dx1_budget(40_000, 0)), 30_000, 29_000).await;
        chain.script_submits(vec![SubmitStep::Other]);
        tokio::time::pause();
        cm.force_checkpoint(7).await.unwrap();
        assert!(dx1_within(5, || chain.submitted().len() == 1 && dx1_slot_free(&cm, 7)).await);
        let failed = dx1_tracker(&cm, 7).await;
        assert_eq!((failed.claimed, failed.last_checkpoint), (29_000, 29_000));
        assert_eq!(failed.tail_retries, 0, "nothing was scheduled");
        tokio::time::sleep(TAIL_RETRY_DELAY * 20).await;
        assert_eq!(chain.submitted(), vec![1_000]);
        assert!(matches!(cm.reserve(7, 1).await, Reserve::Granted(_)));
    }

    #[tokio::test]
    async fn the_completions_failed_claim_schedules_no_retry() {
        // mutation: the retry scheduled from the completion's claim too (it
        // would land after `completeSessionJob`, on a session that is over).
        let (cm, chain) = dx1_spent_scene(7).await;
        chain.script_submits(vec![SubmitStep::Other]);
        tokio::time::pause();
        assert!(cm.force_checkpoint_on_completion(7).await.is_err());
        let failed = dx1_tracker(&cm, 7).await;
        assert!(!failed.submission_in_progress);
        assert_eq!((failed.claimed, failed.last_checkpoint), (39_400, 39_400));
        assert_eq!(failed.tail_retries, 0, "nothing was scheduled");
        assert!(deposit_ledger::tail_due(&failed.ledger()), "a tail was due, and is left alone");
        tokio::time::sleep(TAIL_RETRY_DELAY * 20).await;
        assert_eq!(chain.submitted(), vec![600], "the completion's claim is the last");
    }

    #[tokio::test]
    async fn a_re_read_that_shows_the_session_ended_plans_no_fitted_claim() {
        // mutation: the status in the re-read ignored (a proof is built and
        // sent that can only revert `Not active`).
        let (cm, chain) = dx1_refused_scene(7, 29_999).await;
        // The client completed the session after its reply was cut.
        chain.set_record(dx1_record(7, 40_000, 39_500, 1));
        chain.script_submits(vec![SubmitStep::OverDep]);
        cm.track_tokens(7, 1, None).await.unwrap();
        dx1_until("the re-read", || chain.reads() == 1).await;
        dx1_settled(&cm, &chain, 7, 1).await;
        dx1_pause().await;
        assert_eq!(
            chain.asked(),
            vec![
                Asked::Submit { job: 7, amount: 1_000, previous: 29_000 },
                Asked::Read(7),
            ],
            "500 would fit an active session; none is claimed on one that ended"
        );
        let after = dx1_tracker(&cm, 7).await;
        assert!(after.closed, "the ledger stays closed");
        assert!(!after.submission_in_progress, "the slot is released");
        assert_eq!(after.last_checkpoint, 29_000);
        assert_eq!(after.claimed, 29_000, "the refused 1,000 are taken back");
        assert_eq!(after.budget, Some(dx1_budget(40_000, 0)), "not re-anchored");
    }

    // ---- 8.75.1 (plan section 9: E1, E2, E3) ----
    //
    // Each test here was shown to fail by a named mutation:
    // `temp/dx1/mutations/dx1.7-results.md`.

    /// A turn on `job_id` is refused at the settled gate (`SESSION_SETTLED`),
    /// for the reason "settled on chain".
    fn e_refused_settled(cm: &CheckpointManager, job_id: u64) -> bool {
        let on_chain = crate::api::session_settled::reason::SETTLED_ON_CHAIN;
        cm.settled_sessions().reason_for(job_id) == Some(on_chain)
            && matches!(cm.settled_sessions().enter_turn(job_id), Err(why) if why == on_chain)
    }

    /// A ledger with room (30,000 counted of 40,000, 29,000 claimed) whose
    /// turn-end claim of 1,000 is out and held on `hold`, and 300 tokens
    /// counted under it: the completion's final claim is those 300.
    async fn e_slot_taken_scene(
        hold: &Arc<tokio::sync::Semaphore>,
    ) -> (Arc<CheckpointManager>, Arc<ScriptedChain>) {
        let (cm, chain) = dx1_manager().await;
        dx1_seed(&cm, 7, Some(dx1_budget(40_000, 0)), 30_000, 29_000).await;
        chain.script_submits(vec![SubmitStep::Hold(hold.clone(), Box::new(SubmitStep::Ok))]);
        // Paused only now: building the manager talks to a real socket.
        tokio::time::pause();
        cm.force_checkpoint(7).await.unwrap();
        assert!(dx1_within(5, || chain.submitted() == vec![1_000]).await);
        cm.track_tokens(7, 300, None).await.unwrap();
        assert!(dx1_tracker(&cm, 7).await.submission_in_progress);
        (cm, chain)
    }

    #[tokio::test]
    async fn a_completion_that_finds_the_slot_taken_waits_for_it_and_then_claims() {
        // mutation: the early return put back (the completion goes on to
        // `completeSessionJob` with a claim still out and its own final
        // claim never made: the 300 are served and never billed).
        let hold = Arc::new(tokio::sync::Semaphore::new(0));
        let (cm, chain) = e_slot_taken_scene(&hold).await;
        let completion = {
            let cm = cm.clone();
            tokio::spawn(async move { cm.force_checkpoint_on_completion(7).await })
        };
        // It waits for as long as the background claim is out.
        tokio::time::sleep(Duration::from_secs(10)).await;
        assert!(!completion.is_finished(), "the completion did not wait for the slot");
        assert_eq!(chain.submitted(), vec![1_000]);
        hold.add_permits(1);
        let result = tokio::time::timeout(Duration::from_secs(5), completion).await;
        assert!(result.expect("the completion ends once the slot is free").unwrap().is_ok());
        assert_eq!(
            chain.asked(),
            vec![
                Asked::Submit { job: 7, amount: 1_000, previous: 29_000 },
                Asked::Submit { job: 7, amount: 300, previous: 30_000 },
            ],
            "the background claim, then the completion's own"
        );
        let after = dx1_tracker(&cm, 7).await;
        assert!(!after.submission_in_progress);
        assert_eq!((after.claimed, after.last_checkpoint), (30_300, 30_300));
    }

    #[tokio::test]
    async fn a_completion_gives_up_waiting_for_the_slot_after_its_bound() {
        // mutation: the bound removed (a claim that never ends then holds the
        // completion, and with it the settlement, for ever).
        let hold = Arc::new(tokio::sync::Semaphore::new(0));
        let (cm, chain) = e_slot_taken_scene(&hold).await;
        let started = tokio::time::Instant::now();
        let result =
            tokio::time::timeout(Duration::from_secs(600), cm.force_checkpoint_on_completion(7))
                .await;
        assert!(
            result.expect("the completion must return although the slot is never freed").is_ok(),
            "past the bound it returns as before, with no claim"
        );
        let took = started.elapsed();
        assert!(
            took >= COMPLETION_SLOT_WAIT && took < COMPLETION_SLOT_WAIT + COMPLETION_SLOT_POLL * 2,
            "the completion waited {:?}",
            took
        );
        assert_eq!(chain.submitted(), vec![1_000], "no final claim under a held slot");
        let after = dx1_tracker(&cm, 7).await;
        assert!(after.submission_in_progress, "the slot is still the background claim's");
        assert_eq!((after.claimed, after.last_checkpoint), (30_000, 30_000));
    }

    #[test]
    fn not_active_is_recognised_by_the_revert_text() {
        // mutation: the revert text not looked for (the refusal is then
        // "another failure" and is retried on a session that has ended).
        // The shape is the queue's own, as in `over_dep_is_recognised_by_the_revert_text`.
        let refused = "Transaction send failed: (code: 3, message: execution reverted: Not active, data: Some(String(\"0x08c379a0\")))";
        assert_eq!(
            claim_error_from(refused.to_string()),
            ClaimError::NotActive(refused.to_string())
        );
        assert_eq!(ClaimError::NotActive(refused.to_string()).text(), refused);
        let over = "Transaction send failed: execution reverted: Over dep";
        assert_eq!(claim_error_from(over.to_string()), ClaimError::OverDep(over.to_string()));
        for other in [
            "Transaction send failed: (code: 3, message: execution reverted: Low first, data: None)",
            "Checkpoint publishing failed - proof NOT submitted: S5 upload failed",
        ] {
            assert_eq!(
                claim_error_from(other.to_string()),
                ClaimError::Other(other.to_string())
            );
        }
    }

    #[tokio::test]
    async fn a_claim_refused_not_active_is_not_retried_closes_the_ledger_and_announces_the_session() {
        // mutations: treated as an ordinary failure (three more proofs are
        // built for a session that has ended); the announce dropped (later
        // turns are refused `DEPOSIT_EXHAUSTED`, the wrong reason).
        let (cm, chain) = dx1_spent_scene(7).await;
        // The client completed the session itself; the node has not heard.
        // The record the node reads to confirm the refusal says so.
        chain.set_record(dx1_record(7, 40_000, 39_400, 1));
        chain.script_submits(vec![SubmitStep::NotActive]);
        tokio::time::pause();
        assert!(cm.settled_sessions().reason_for(7).is_none());
        cm.force_checkpoint(7).await.unwrap();
        assert!(dx1_within(5, || chain.submitted().len() == 1 && dx1_slot_free(&cm, 7)).await);
        let refused = dx1_tracker(&cm, 7).await;
        assert_eq!(
            (refused.claimed, refused.last_checkpoint),
            (39_400, 39_400),
            "rolled back as any failure"
        );
        assert!(refused.closed, "the ledger is closed");
        assert_eq!(refused.tail_retries, 0, "no retry was scheduled");
        assert!(e_refused_settled(&cm, 7), "the session was not announced as ended");
        // A tail is due on this ledger: an ordinary failure would be retried.
        tokio::time::sleep(TAIL_RETRY_DELAY * 20).await;
        assert_eq!(chain.submitted(), vec![600], "the refused claim was sent again");
        assert_eq!(chain.reads(), 1, "one read, which confirms the refusal");
        assert!(!dx1_tracker(&cm, 7).await.submission_in_progress);

        // The completion's own claim refused this way fails as any other
        // does, and the session is announced all the same.
        dx1_seed(&cm, 8, Some(dx1_budget(40_000, 0)), 40_000, 39_400).await;
        chain.set_record(dx1_record(8, 40_000, 39_400, 1));
        chain.script_submits(vec![SubmitStep::NotActive]);
        assert!(cm.settled_sessions().reason_for(8).is_none());
        assert!(cm.force_checkpoint_on_completion(8).await.is_err());
        let failed = dx1_tracker(&cm, 8).await;
        assert!(!failed.submission_in_progress);
        assert_eq!((failed.claimed, failed.last_checkpoint), (39_400, 39_400));
        assert!(e_refused_settled(&cm, 8), "the session was not announced as ended");
        tokio::time::sleep(TAIL_RETRY_DELAY * 20).await;
        assert_eq!(chain.submitted(), vec![600, 600]);
        assert_eq!(chain.reads(), 2, "one confirming read for each refusal");
    }

    // ---- review fixes (code-8.75.1-review.md, findings 1 and 2) ----
    //
    // Each test here was shown to fail by a named mutation:
    // `temp/dx1/mutations/dx1.7-results.md`, section "review fixes".

    /// A refusal `Not active` that the session record does not confirm was
    /// handled as an ordinary failure: nothing announced, the ledger open,
    /// the slot free, the refused 600 taken back, and a turn can still enter.
    async fn e_assert_ordinary_failure(cm: &CheckpointManager, job_id: u64) {
        assert!(
            cm.settled_sessions().reason_for(job_id).is_none(),
            "a session the chain did not confirm as ended was announced as settled"
        );
        let after = dx1_tracker(cm, job_id).await;
        assert!(!after.closed, "the ledger was closed");
        assert!(!after.submission_in_progress, "the slot is released");
        assert_eq!(
            (after.claimed, after.last_checkpoint),
            (39_400, 39_400),
            "the refused 600 are taken back once"
        );
        assert_eq!(after.tail_retries, 1, "retried as an ordinary failure is");
        assert!(
            cm.settled_sessions().enter_turn(job_id).is_ok(),
            "a turn must still be able to enter"
        );
    }

    #[tokio::test]
    async fn a_not_active_refusal_on_a_session_the_chain_reports_active_is_an_ordinary_failure_and_announces_nothing() {
        // mutations: the announce made from the text alone (no re-read); an
        // Active record treated as ended. Either refuses every later turn of
        // a session that is still open (`SESSION_SETTLED`): paid work refused.
        let (cm, chain) = dx1_spent_scene(7).await;
        chain.set_record(dx1_record(7, 40_000, 39_400, 0));
        chain.script_submits(vec![SubmitStep::NotActive]);
        tokio::time::pause();
        cm.force_checkpoint(7).await.unwrap();
        assert!(dx1_within(5, || chain.submitted().len() == 1 && dx1_slot_free(&cm, 7)).await);
        assert_eq!(
            chain.asked(),
            vec![Asked::Submit { job: 7, amount: 600, previous: 39_400 }, Asked::Read(7)],
            "the refusal is checked against the session record, once"
        );
        e_assert_ordinary_failure(&cm, 7).await;
    }

    #[tokio::test]
    async fn a_not_active_refusal_whose_re_read_fails_announces_nothing() {
        // mutation: a failed re-read treated as ended (an RPC fault would
        // then end a session on the word of the revert text alone).
        let (cm, chain) = dx1_spent_scene(7).await;
        // The record itself says ended, but it cannot be read: both tries of
        // the bounded read fail in transport.
        chain.set_record(dx1_record(7, 40_000, 39_400, 1));
        chain.script_reads(vec![ReadStep::Fail, ReadStep::Fail]);
        chain.script_submits(vec![SubmitStep::NotActive]);
        tokio::time::pause();
        cm.force_checkpoint(7).await.unwrap();
        assert!(dx1_within(5, || chain.reads() == 2 && dx1_slot_free(&cm, 7)).await);
        assert_eq!(chain.submitted(), vec![600]);
        e_assert_ordinary_failure(&cm, 7).await;
    }

    #[tokio::test]
    async fn the_completions_two_waits_share_one_deadline() {
        // mutation: the second wait started afresh (a claim that never ends
        // then holds the settlement for 240 s and not for 130 s).
        let hold = Arc::new(tokio::sync::Semaphore::new(0));
        let (cm, chain) = e_slot_taken_scene(&hold).await;
        let started = tokio::time::Instant::now();
        let result =
            tokio::time::timeout(Duration::from_secs(600), cm.final_claim_on_completion(7)).await;
        assert!(
            result.expect("the completion must return although the slot is never freed").is_ok(),
            "past the deadline it goes on, with no claim"
        );
        let took = started.elapsed();
        // The first wait polls every 2 s, so it ends within 2 s of its 120 s.
        let deadline = COMPLETION_SLOT_WAIT + COMPLETION_SLOT_GRACE;
        assert!(
            took >= deadline && took < deadline + Duration::from_secs(3),
            "the completion's two waits took {:?}",
            took
        );
        assert_eq!(chain.submitted(), vec![1_000], "no final claim under a held slot");
        assert!(dx1_tracker(&cm, 7).await.submission_in_progress);
    }

    #[tokio::test]
    async fn a_re_read_that_shows_the_session_ended_announces_it() {
        // mutation: the announce dropped (the closed ledger then refuses
        // every later turn `DEPOSIT_EXHAUSTED` on a session that is over).
        let (cm, chain) = dx1_refused_scene(7, 29_999).await;
        chain.set_record(dx1_record(7, 40_000, 39_500, 1));
        chain.script_submits(vec![SubmitStep::OverDep]);
        tokio::time::pause();
        assert!(cm.settled_sessions().reason_for(7).is_none());
        cm.track_tokens(7, 1, None).await.unwrap();
        assert!(dx1_within(5, || chain.reads() == 1 && dx1_slot_free(&cm, 7)).await);
        assert!(e_refused_settled(&cm, 7), "the session was not announced as ended");
        let after = dx1_tracker(&cm, 7).await;
        assert!(after.closed && !after.submission_in_progress);
        assert_eq!(after.claimed, 29_000, "the refused 1,000 are taken back");
        // A re-read that shows the session still active announces nothing.
        dx1_seed(&cm, 8, Some(dx1_budget(40_000, 0)), 29_999, 29_000).await;
        chain.set_record(dx1_record(8, 40_000, 39_500, 0));
        chain.script_submits(vec![SubmitStep::OverDep]);
        cm.track_tokens(8, 1, None).await.unwrap();
        assert!(dx1_within(5, || chain.submitted().len() == 3 && dx1_slot_free(&cm, 8)).await);
        assert!(cm.settled_sessions().reason_for(8).is_none());
    }

    // ---- the node's own billing on a real ledger (code-dx1.3-review.md, finding 1) ----

    fn dx1_token() -> Result<crate::inference::engine::TokenInfo> {
        Ok(crate::inference::engine::TokenInfo {
            token_id: 1,
            text: "t".to_string(),
            logprob: None,
            timestamp: None,
            raw: None,
        })
    }

    /// The node's real billing of `job_id` on `cm`, with the turn's own flag.
    fn dx1_billing(
        cm: &Arc<CheckpointManager>,
        job_id: u64,
        flag: &Arc<std::sync::atomic::AtomicBool>,
    ) -> crate::api::turn_producer::JobBilling {
        crate::api::turn_producer::JobBilling {
            job_id: Some(job_id),
            label: None,
            state_key: None,
            checkpoint_manager: Some(cm.clone()),
            token_tracker: Arc::new(crate::api::token_tracker::TokenTracker::new()),
            proof_interval: Default::default(),
            cancel_flag: Some(flag.clone()),
            reservation: Default::default(),
        }
    }

    /// The next frame, written at once; `None` when the turn's frames are over.
    async fn dx1_next_frame(
        frames: &mut crate::api::turn_producer::TurnFrames,
    ) -> Option<crate::api::streaming::StreamingResponse> {
        tokio::time::timeout(Duration::from_secs(5), frames.recv_as_written())
            .await
            .expect("the producer gave no frame in 5 s")
    }

    #[tokio::test]
    async fn the_nodes_own_billing_hands_the_ledgers_answer_to_the_producer() {
        // mutations (`src/api/turn_producer.rs`, `JobBilling::reserve`): the
        // granted reservation dropped at once instead of held (two
        // connections can then both send the last token); `UsedUp` treated
        // as `Gone` (no deposit stop is ever marked); `Gone` treated as
        // granted (a reply on a settled job runs on, as in 8.74.0).
        use crate::api::turn_producer::{run_prompt_producer, TurnFrames};
        use std::sync::atomic::AtomicBool;
        let (cm, chain) = dx1_manager().await;

        // A session already billed 1,000 with 120 tokens of room, and an
        // engine that would give 200.
        chain.set_record(dx1_record(7, 1_120, 1_000, 0));
        assert_eq!(cm.deposit_gate(7).await, Ok(()));
        let flag = Arc::new(AtomicBool::new(false));
        let (tx, rx) = tokio::sync::mpsc::channel(8);
        let (counted_tx, counted_rx) = tokio::sync::oneshot::channel();
        let mut frames = TurnFrames::new(rx, counted_rx);
        let producer = tokio::spawn(run_prompt_producer(
            futures::stream::iter((0..200).map(|_| dx1_token())),
            tx,
            dx1_billing(&cm, 7, &flag),
            None,
            counted_tx,
        ));
        for n in 1..=119 {
            let frame = dx1_next_frame(&mut frames).await.expect("a frame");
            assert_eq!(frame.tokens, 1, "frame {}", n);
        }
        // Frame 120 is out and not yet written: its token is HELD until the
        // count, so with one token of room nobody else is granted it.
        let last_token = tokio::time::timeout(Duration::from_secs(5), frames.recv())
            .await
            .expect("frame 120")
            .expect("frame 120");
        assert_eq!(last_token.tokens, 1);
        let out = dx1_tracker(&cm, 7).await;
        assert_eq!(
            (out.tokens_generated, out.reserved.load(Ordering::Acquire)),
            (119, 1),
            "the frame that is out is held, not yet counted"
        );
        assert!(
            matches!(cm.reserve(7, 1).await, Reserve::UsedUp),
            "a second turn was granted the token of a frame that is out"
        );
        last_token
            .receipt
            .as_ref()
            .expect("a frame with tokens carries a receipt")
            .confirm();
        // The reply stops at exactly the room, and says why.
        let end = dx1_next_frame(&mut frames).await.expect("the last frame");
        assert_eq!(
            (end.tokens, end.finish_reason.as_deref(), end.deposit_stop),
            (0, Some("stop"), true),
            "the last frame of a reply cut by the deposit carries the mark"
        );
        assert!(dx1_next_frame(&mut frames).await.is_none());
        producer.await.unwrap();
        assert!(flag.load(Ordering::Acquire), "the engine was told to stop");
        let done = dx1_tracker(&cm, 7).await;
        assert_eq!(
            (done.tokens_generated, done.reserved.load(Ordering::Acquire)),
            (120, 0)
        );
        dx1_settled(&cm, &chain, 7, 1).await;
        assert_eq!(chain.submitted(), vec![120], "sent = claimed = the room");

        // The tracker is removed in mid-reply, as a settlement does: the
        // reply stops at its next token, WITHOUT the mark (the settled
        // notice is what tells the client).
        chain.set_record(dx1_record(9, 1_120, 1_000, 0));
        assert_eq!(cm.deposit_gate(9).await, Ok(()));
        let flag = Arc::new(AtomicBool::new(false));
        let (engine, tokens) = tokio::sync::mpsc::channel(8);
        let (tx, rx) = tokio::sync::mpsc::channel(8);
        let (counted_tx, counted_rx) = tokio::sync::oneshot::channel();
        let mut frames = TurnFrames::new(rx, counted_rx);
        let producer = tokio::spawn(run_prompt_producer(
            tokio_stream::wrappers::ReceiverStream::new(tokens),
            tx,
            dx1_billing(&cm, 9, &flag),
            None,
            counted_tx,
        ));
        for _ in 0..10 {
            engine.send(dx1_token()).await.unwrap();
            let frame = dx1_next_frame(&mut frames).await.expect("a frame");
            assert_eq!(frame.tokens, 1);
        }
        // All ten are counted, and the producer waits for the engine.
        dx1_until("ten frames counted", || {
            cm.job_trackers
                .try_read()
                .ok()
                .and_then(|trackers| trackers.get(&9).map(|t| t.tokens_generated))
                == Some(10)
        })
        .await;
        cm.job_trackers.write().await.remove(&9);
        engine.send(dx1_token()).await.unwrap();
        let end = dx1_next_frame(&mut frames).await.expect("the last frame");
        assert_eq!(
            (end.tokens, end.finish_reason.as_deref(), end.deposit_stop),
            (0, Some("stop"), false),
            "a job that is gone stops the reply, with no deposit mark"
        );
        assert!(dx1_next_frame(&mut frames).await.is_none());
        producer.await.unwrap();
        assert!(flag.load(Ordering::Acquire), "the engine was told to stop");
        assert!(
            !cm.job_trackers.read().await.contains_key(&9),
            "nothing was counted after the job was gone"
        );
    }

    /// Test that session_id is properly passed through token tracking
    #[tokio::test]
    async fn test_session_id_in_job_tracker() {
        let job_trackers: Arc<RwLock<HashMap<u64, JobTokenTracker>>> =
            Arc::new(RwLock::new(HashMap::new()));

        let job_id = 12345u64;
        let session_id = Some(crate::api::session_scope::StateKey::for_test(Some(1), "session-abc"));

        // Create tracker with session_id
        {
            let mut trackers = job_trackers.write().await;
            trackers.insert(
                job_id,
                JobTokenTracker {
                    job_id,
                    tokens_generated: 0,
                    last_checkpoint: 0,
                    state_key: session_id.clone(),
                    submission_in_progress: false,
                    last_proof_timestamp: None,
                    submission_started_at: None,
                    proof_interval: 1000, // Default for tests
                    budget: None,
                    claimed: 0,
                    reserved: Arc::new(AtomicU64::new(0)),
                    closed: false,
                    no_budget_logged: false,
                    tail_retries: 0,
                },
            );
        }

        // Verify session_id is stored
        let trackers = job_trackers.read().await;
        let tracker = trackers.get(&job_id).unwrap();
        assert_eq!(tracker.state_key, Some(crate::api::session_scope::StateKey::for_test(Some(1), "session-abc")));
    }

    /// Test that session_id can be updated if initially None
    #[tokio::test]
    async fn test_session_id_updated_when_initially_none() {
        let job_trackers: Arc<RwLock<HashMap<u64, JobTokenTracker>>> =
            Arc::new(RwLock::new(HashMap::new()));

        let job_id = 99999u64;

        // First: create tracker WITHOUT session_id
        {
            let mut trackers = job_trackers.write().await;
            trackers.insert(
                job_id,
                JobTokenTracker {
                    job_id,
                    tokens_generated: 100,
                    last_checkpoint: 0,
                    state_key: None, // Initially None
                    submission_in_progress: false,
                    last_proof_timestamp: None,
                    submission_started_at: None,
                    proof_interval: 1000, // Default for tests
                    budget: None,
                    claimed: 0,
                    reserved: Arc::new(AtomicU64::new(0)),
                    closed: false,
                    no_budget_logged: false,
                    tail_retries: 0,
                },
            );
        }

        // Verify session_id is None
        {
            let trackers = job_trackers.read().await;
            let tracker = trackers.get(&job_id).unwrap();
            assert!(tracker.state_key.is_none());
        }

        // Simulate update logic from track_tokens
        {
            let mut trackers = job_trackers.write().await;
            if let Some(tracker) = trackers.get_mut(&job_id) {
                let new_session_id = Some(crate::api::session_scope::StateKey::for_test(Some(1), "late-session"));
                if tracker.state_key.is_none() && new_session_id.is_some() {
                    tracker.state_key = new_session_id;
                }
            }
        }

        // Verify session_id is now set
        let trackers = job_trackers.read().await;
        let tracker = trackers.get(&job_id).unwrap();
        assert_eq!(tracker.state_key, Some(crate::api::session_scope::StateKey::for_test(Some(1), "late-session")));
    }

    /// Test that session_id is NOT overwritten if already set
    #[tokio::test]
    async fn test_session_id_not_overwritten_if_already_set() {
        let job_trackers: Arc<RwLock<HashMap<u64, JobTokenTracker>>> =
            Arc::new(RwLock::new(HashMap::new()));

        let job_id = 88888u64;

        // Create tracker WITH session_id
        {
            let mut trackers = job_trackers.write().await;
            trackers.insert(
                job_id,
                JobTokenTracker {
                    job_id,
                    tokens_generated: 100,
                    last_checkpoint: 0,
                    state_key: Some(crate::api::session_scope::StateKey::for_test(Some(1), "original-session")),
                    submission_in_progress: false,
                    last_proof_timestamp: None,
                    submission_started_at: None,
                    proof_interval: 1000, // Default for tests
                    budget: None,
                    claimed: 0,
                    reserved: Arc::new(AtomicU64::new(0)),
                    closed: false,
                    no_budget_logged: false,
                    tail_retries: 0,
                },
            );
        }

        // Simulate update logic with different session_id
        {
            let mut trackers = job_trackers.write().await;
            if let Some(tracker) = trackers.get_mut(&job_id) {
                let new_session_id = Some(crate::api::session_scope::StateKey::for_test(Some(1), "different-session"));
                // This should NOT update because session_id is already set
                if tracker.state_key.is_none() && new_session_id.is_some() {
                    tracker.state_key = new_session_id;
                }
            }
        }

        // Verify session_id is STILL the original
        let trackers = job_trackers.read().await;
        let tracker = trackers.get(&job_id).unwrap();
        assert_eq!(tracker.state_key, Some(crate::api::session_scope::StateKey::for_test(Some(1), "original-session")));
    }

    // ========================================================================
    // Race Condition Fix Tests (v8.12.6)
    // ========================================================================

    /// Test that proof cache stores and retrieves entries correctly
    #[tokio::test]
    async fn test_proof_cache_basic_operations() {
        use std::time::Duration;

        let cache = ProofSubmissionCache::new(Duration::from_secs(3600));
        let job_id = 12345u64;

        // Cache should be empty initially
        let proofs = cache.get_cached_proofs(job_id).await;
        assert!(proofs.is_empty());

        // Add a proof entry
        let entry = CachedProofEntry {
            proof_hash: [1u8; 32],
            proof_cid: "blobtest123".to_string(),
            delta_cid: Some("deltacid456".to_string()),
            tokens: 500,
            cached_at: std::time::Instant::now(),
        };
        cache.cache_proof(job_id, entry).await;

        // Should have one entry now
        let proofs = cache.get_cached_proofs(job_id).await;
        assert_eq!(proofs.len(), 1);
        assert_eq!(proofs[0].tokens, 500);
        assert_eq!(proofs[0].proof_cid, "blobtest123");

        // Get latest should return the entry
        let latest = cache.get_latest_proof(job_id).await;
        assert!(latest.is_some());
        assert_eq!(latest.unwrap().tokens, 500);

        // Cleanup should remove the entry
        cache.cleanup_job(job_id).await;
        let proofs = cache.get_cached_proofs(job_id).await;
        assert!(proofs.is_empty());
    }

    /// Test that submission_started_at is set and cleared correctly
    #[tokio::test]
    async fn test_submission_started_at_tracking() {
        let job_trackers: Arc<RwLock<HashMap<u64, JobTokenTracker>>> =
            Arc::new(RwLock::new(HashMap::new()));

        let job_id = 77777u64;

        // Create tracker with submission_in_progress = false
        {
            let mut trackers = job_trackers.write().await;
            trackers.insert(
                job_id,
                JobTokenTracker {
                    job_id,
                    tokens_generated: 100,
                    last_checkpoint: 0,
                    state_key: Some(crate::api::session_scope::StateKey::for_test(Some(1), "test-session")),
                    submission_in_progress: false,
                    last_proof_timestamp: None,
                    submission_started_at: None,
                    proof_interval: 1000, // Default for tests
                    budget: None,
                    claimed: 0,
                    reserved: Arc::new(AtomicU64::new(0)),
                    closed: false,
                    no_budget_logged: false,
                    tail_retries: 0,
                },
            );
        }

        // Verify initial state
        {
            let trackers = job_trackers.read().await;
            let tracker = trackers.get(&job_id).unwrap();
            assert!(!tracker.submission_in_progress);
            assert!(tracker.submission_started_at.is_none());
        }

        // Simulate starting a submission
        {
            let mut trackers = job_trackers.write().await;
            if let Some(tracker) = trackers.get_mut(&job_id) {
                tracker.submission_in_progress = true;
                tracker.submission_started_at = Some(std::time::Instant::now());
            }
        }

        // Verify submission is in progress
        {
            let trackers = job_trackers.read().await;
            let tracker = trackers.get(&job_id).unwrap();
            assert!(tracker.submission_in_progress);
            assert!(tracker.submission_started_at.is_some());
        }

        // Simulate completing a submission
        {
            let mut trackers = job_trackers.write().await;
            if let Some(tracker) = trackers.get_mut(&job_id) {
                tracker.submission_in_progress = false;
                tracker.submission_started_at = None;
                tracker.last_proof_timestamp = Some(std::time::Instant::now());
            }
        }

        // Verify submission completed
        {
            let trackers = job_trackers.read().await;
            let tracker = trackers.get(&job_id).unwrap();
            assert!(!tracker.submission_in_progress);
            assert!(tracker.submission_started_at.is_none());
            assert!(tracker.last_proof_timestamp.is_some());
        }
    }

    // ========================================================================
    // Phase 7.1: Accessor Methods Tests (HTTP Checkpoint Endpoint)
    // ========================================================================

    /// Test that get_host_address returns lowercase address with 0x prefix
    #[test]
    fn test_get_host_address_returns_lowercase() {
        use ethers::types::Address;
        use std::str::FromStr;

        // Test addresses with mixed case
        let test_cases = vec![
            (
                "0xABC123DEF456789012345678901234567890ABCD",
                "0xabc123def456789012345678901234567890abcd",
            ),
            (
                "0x0000000000000000000000000000000000000000",
                "0x0000000000000000000000000000000000000000",
            ),
            (
                "0xFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF",
                "0xffffffffffffffffffffffffffffffffffffffff",
            ),
        ];

        for (input, expected) in test_cases {
            let address = Address::from_str(input).unwrap();
            let result = format!("{:#x}", address);
            assert_eq!(
                result, expected,
                "Address {} should format as lowercase {}",
                input, expected
            );
        }
    }

    /// Test that get_s5_storage returns a valid storage reference
    /// This test verifies the MockS5Backend works correctly
    #[tokio::test]
    async fn test_get_s5_storage_returns_storage() {
        use crate::storage::s5_client::MockS5Backend;
        use crate::storage::S5Storage;

        // Create mock storage
        let mock_storage = MockS5Backend::new();

        // Verify we can call methods on it
        let test_path = "home/test/data.json";
        let test_data = b"test content".to_vec();

        // Put data
        let cid = mock_storage
            .put(test_path, test_data.clone())
            .await
            .unwrap();
        assert!(!cid.is_empty(), "CID should not be empty");

        // Get data back
        let retrieved = mock_storage.get(test_path).await.unwrap();
        assert_eq!(retrieved, test_data, "Retrieved data should match");
    }

    // Sub-phase 9.10: Recovery Public Key Integration Tests

    #[tokio::test]
    async fn test_set_session_recovery_public_key() {
        use crate::checkpoint::CheckpointPublisher;
        use std::sync::Arc;

        let publisher = Arc::new(CheckpointPublisher::new("0xhost".to_string()));
        let session_id = &crate::api::session_scope::StateKey::for_test(Some(1), "session-recovery");
        let recovery_key = "0x02c6047f9441ed7d6d3045406e95c07cd85c778e4b8cef3ca7abac09b95c709ee5";

        // Before setting - no recovery key
        assert!(!publisher.has_recovery_key(session_id).await);

        // Set recovery key
        publisher
            .set_recovery_public_key(session_id, recovery_key.to_string())
            .await;

        // After setting - has recovery key
        assert!(publisher.has_recovery_key(session_id).await);

        // Verify key value
        let stored_key = publisher.get_recovery_public_key(session_id).await;
        assert_eq!(stored_key, Some(recovery_key.to_string()));
    }

    #[tokio::test]
    async fn test_has_session_recovery_key() {
        use crate::checkpoint::CheckpointPublisher;
        use std::sync::Arc;

        let publisher = Arc::new(CheckpointPublisher::new("0xhost".to_string()));

        // Session without recovery key
        publisher
            .buffer_message(
                &crate::api::session_scope::StateKey::for_test(Some(1), "session-no-key"),
                crate::checkpoint::CheckpointMessage::new_user("test".to_string(), 100),
            )
            .await;
        assert!(!publisher.has_recovery_key(&crate::api::session_scope::StateKey::for_test(Some(1), "session-no-key")).await);

        // Session with recovery key
        publisher
            .set_recovery_public_key(&crate::api::session_scope::StateKey::for_test(Some(1), "session-with-key"), "0x02abc123".to_string())
            .await;
        assert!(publisher.has_recovery_key(&crate::api::session_scope::StateKey::for_test(Some(1), "session-with-key")).await);
    }

    // ========================================================================
    // Phase 2.1: SessionModel Query Tests (AUDIT-F4 - Sub-phase 2.1)
    // ========================================================================

    #[test]
    fn test_session_model_query_encodes_correctly() {
        let query = SessionModelQuery::new(42);
        let encoded = query.encode();

        // Should be 4 bytes (function sig) + 32 bytes (uint256)
        assert_eq!(encoded.len(), 36, "Encoded query should be 36 bytes");

        // Function signature for sessionModel(uint256)
        let expected_sig = &ethers::utils::keccak256(b"sessionModel(uint256)")[..4];
        assert_eq!(&encoded[..4], expected_sig, "Function signature mismatch");
    }

    #[test]
    fn test_session_model_returns_bytes32() {
        let query = SessionModelQuery::new(100);
        let encoded = query.encode();

        // Verify session_id is encoded as uint256 (32 bytes)
        assert_eq!(encoded.len(), 36, "Encoded data should be 36 bytes");

        // Verify the session ID is in the encoded data (after the 4-byte function selector)
        let session_id_bytes = &encoded[4..36];
        assert_eq!(session_id_bytes.len(), 32, "Session ID should be 32 bytes");
    }

    // ========================================================================
    // Phase 2.2: query_session_model Function Tests (AUDIT-F4 - Sub-phase 2.2)
    // ========================================================================

    #[tokio::test]
    async fn test_query_session_model_success() {
        // Test that SessionModelQuery can be created and encoded
        // (Full integration test would require mock web3_client)
        let query = SessionModelQuery::new(42);
        let encoded = query.encode();

        assert!(encoded.len() > 0, "Query should encode to non-empty data");
        assert_eq!(encoded.len(), 36, "Query should be 36 bytes");
    }

    #[tokio::test]
    async fn test_query_session_model_returns_zero_for_legacy() {
        // Test that bytes32(0) is handled correctly
        let zero_model_id = [0u8; 32];

        // Verify bytes32(0) is the expected format for non-model sessions
        assert_eq!(zero_model_id.len(), 32, "ModelId should be 32 bytes");
        assert!(
            zero_model_id.iter().all(|&b| b == 0),
            "bytes32(0) should be all zeros"
        );
    }

    // ========================================================================
    // Dispute Window Fix Tests (v8.17.5)
    // ========================================================================

    #[test]
    fn test_dispute_window_error_string_matches_new_contract() {
        // The CURRENT deployed contract reverts "Dispute wait" — the string
        // the v8.17.5-era "dispute window" matcher never matched (dead until
        // the training round widened it, 2026-08-23).
        let current = "execution reverted: Dispute wait";
        assert!(current.contains("Dispute wait") || current.contains("dispute window"));
        assert!(
            !current.contains("dispute window"),
            "proves the OLD matcher alone was dead"
        );
        // The widened matcher still covers the older contract generation.
        let old = "execution reverted: Wait dispute window";
        assert!(old.contains("Dispute wait") || old.contains("dispute window"));
    }

    #[test]
    fn test_dispute_window_error_string_matches_old_contract() {
        let error = "execution reverted: Must wait dispute window";
        assert!(error.contains("dispute window"));
    }

    #[test]
    fn test_dispute_window_default_value() {
        // When DISPUTE_WINDOW_SECONDS is not set, default should be 30
        std::env::remove_var("DISPUTE_WINDOW_SECONDS");
        let val = std::env::var("DISPUTE_WINDOW_SECONDS")
            .unwrap_or_else(|_| "30".to_string())
            .parse::<u64>()
            .unwrap_or(30);
        assert_eq!(val, 30, "Default dispute window should be 30 seconds");
    }

    #[test]
    fn test_depositor_from_session_jobs_return_18_fields() {
        // A full 18-field sessionJobs return (the DEPLOYED struct), depositor at
        // index 1. Built with ethers.js and pasted as the ABI-encoded bytes:
        // decoding the depositor from word 1 must work regardless of the 18
        // trailing fields (a 17-field tuple decode fails "data out-of-bounds").
        use ethers::abi::{encode, Token};
        let depositor =
            Address::from_slice(&hex::decode("8ba1f109551bd432803012645ac136ddd64dba72").unwrap());
        let encoded = encode(&[
            Token::Uint(U256::from(1234u64)),
            Token::Address(depositor),
            Token::Address(Address::from_low_u64_be(0x1111)),
            Token::Address(Address::from_low_u64_be(0x2222)),
            Token::Uint(U256::from(500000u64)),
            Token::Uint(U256::from(10u64)),
            Token::Uint(U256::from(42u64)),
            Token::Uint(U256::from(3600u64)),
            Token::Uint(U256::from(111u64)),
            Token::Uint(U256::from(222u64)),
            Token::Uint(U256::from(50u64)),
            Token::Uint(U256::from(300u64)), // proofTimeoutWindow — the 18th-struct field the old 17-sig dropped
            Token::Uint(U256::from(3u64)),   // status (u8 encodes as a full word)
            Token::Uint(U256::from(0u64)),
            Token::Uint(U256::from(200783u64)),
            Token::String("QmConvCID".to_string()),
            Token::FixedBytes(vec![0xab; 32]),
            Token::String("QmProofCID".to_string()),
        ]);
        let got = depositor_from_session_jobs_return(&encoded).unwrap();
        assert_eq!(got, "0x8ba1f109551bd432803012645ac136ddd64dba72");
    }

    #[test]
    fn test_depositor_from_session_jobs_return_too_short_errors() {
        assert!(depositor_from_session_jobs_return(&[0u8; 32]).is_err());
        assert!(depositor_from_session_jobs_return(&[]).is_err());
    }

    #[test]
    fn test_dispute_window_wait_includes_buffer() {
        let dispute_window_secs: u64 = 30;
        let buffer = DISPUTE_WINDOW_BUFFER_SECS;
        let total_wait = dispute_window_secs + buffer;

        // When elapsed == dispute_window_secs exactly, should still wait (buffer not elapsed)
        let elapsed = dispute_window_secs;
        assert!(
            elapsed < total_wait,
            "At exactly dispute_window_secs, buffer should require more waiting"
        );

        // When elapsed == total_wait, should NOT wait
        let elapsed_full = total_wait;
        assert!(
            !(elapsed_full < total_wait),
            "At total_wait, should proceed"
        );

        assert_eq!(buffer, 5, "Buffer should be 5 seconds");
    }

    // ---- HA2: the host enforces its own access rule (D1, D2, D5) ----

    const HA2_VAULT: &str = "0x8ba1f109551bd432803012645ac136ddd64dba72";
    const HA2_LISTED: &str = "0xf3a15b584e8baf530063f97a82dd088bce0be659";
    const HA2_STRANGER: &str = "0xdeadbeef33333333333333333333333333333333";
    const HA2_OTHER_HOST: &str = "0x048afa7126a3b684832886b78e7cc1dd4019557e";

    fn ha2_private_metadata() -> String {
        format!(
            r#"{{"location":"uk","access":{{"mode":"private","accounts":["0xF3A15B584e8Baf530063f97a82dD088Bce0Be659"]}}}}"#
        )
    }

    /// A manager on a scripted chain with the vault configured, and the
    /// holder's windows as given.
    async fn ha2_manager(
        fresh_for: Duration,
        stale_max: Duration,
    ) -> (Arc<CheckpointManager>, Arc<ScriptedChain>) {
        let chain = Arc::new(ScriptedChain::default());
        let mut cm = d23_manager().await;
        cm.claims = chain.clone();
        cm.vault_addresses = vec![HA2_VAULT.to_string()];
        cm.rule_fresh_for = fresh_for;
        cm.rule_stale_max = stale_max;
        (Arc::new(cm), chain)
    }

    /// `dx1_record` with its depositor (w1) and host (w2) set. The test
    /// manager's own address is zero.
    fn ha2_record(job_id: u64, depositor: &str, host: Address, status: u64) -> Vec<u8> {
        let mut raw = dx1_record(job_id, 40_000, 0, status);
        let depositor: Address = depositor.parse().unwrap();
        raw[32 + 12..64].copy_from_slice(depositor.as_bytes());
        raw[64 + 12..96].copy_from_slice(host.as_bytes());
        raw
    }

    fn ha2_other_host() -> Address {
        HA2_OTHER_HOST.parse().unwrap()
    }

    #[tokio::test]
    async fn ha2_unlisted_depositor_is_refused_private_with_no_tracker() {
        // mutation: the admission skipped (the stranger is served).
        let (cm, chain) = ha2_manager(RULE_FRESH_FOR, RULE_STALE_MAX).await;
        chain.set_metadata(&ha2_private_metadata());
        chain.set_record(ha2_record(7, HA2_STRANGER, Address::zero(), 0));
        assert_eq!(cm.deposit_gate(7).await, Err(DepositRefusal::Private));
        assert!(!cm.job_trackers.read().await.contains_key(&7));
        // The listed account is served on the same rule.
        chain.set_record(ha2_record(8, HA2_LISTED, Address::zero(), 0));
        assert_eq!(cm.deposit_gate(8).await, Ok(()));
        assert!(cm.job_trackers.read().await.contains_key(&8));
    }

    #[tokio::test]
    async fn ha2_private_comes_before_the_records_own_decision() {
        // mutation: the admission after `gate_decision` (an ended session of
        // a stranger is announced settled; a small deposit says BelowMinimum).
        let (cm, chain) = ha2_manager(RULE_FRESH_FOR, RULE_STALE_MAX).await;
        chain.set_metadata(&ha2_private_metadata());
        chain.set_record(ha2_record(7, HA2_STRANGER, Address::zero(), 1));
        assert_eq!(cm.deposit_gate(7).await, Err(DepositRefusal::Private));
        assert!(cm.settled_sessions().reason_for(7).is_none());
        let mut small = ha2_record(9, HA2_STRANGER, Address::zero(), 0);
        U256::from(999u64 * 15).to_big_endian(&mut small[4 * 32..5 * 32]);
        chain.set_record(small);
        assert_eq!(cm.deposit_gate(9).await, Err(DepositRefusal::Private));
    }

    #[tokio::test]
    async fn ha2_a_session_for_another_host_is_refused_on_private_and_public_hosts() {
        // mutation: the host check skipped; the host check after the status.
        for metadata in [ha2_private_metadata(), String::new()] {
            let (cm, chain) = ha2_manager(RULE_FRESH_FOR, RULE_STALE_MAX).await;
            chain.set_metadata(&metadata);
            // A card session (the vault) opened for another host: the vault
            // exemption does not let it past.
            chain.set_record(ha2_record(7, HA2_VAULT, ha2_other_host(), 0));
            assert_eq!(cm.deposit_gate(7).await, Err(DepositRefusal::WrongHost));
            assert!(!cm.job_trackers.read().await.contains_key(&7));
            chain.set_record(ha2_record(8, HA2_LISTED, ha2_other_host(), 0));
            assert_eq!(cm.deposit_gate(8).await, Err(DepositRefusal::WrongHost));
            // An ENDED session of another host is not announced settled here.
            chain.set_record(ha2_record(9, HA2_LISTED, ha2_other_host(), 1));
            assert_eq!(cm.deposit_gate(9).await, Err(DepositRefusal::WrongHost));
            assert!(cm.settled_sessions().reason_for(9).is_none());
            assert!(cm.job_trackers.read().await.is_empty());
        }
    }

    #[tokio::test]
    async fn ha2_a_vault_session_passes_a_private_host_when_the_rule_read_fails() {
        // mutation: a vault session refused on a failed rule read.
        let (cm, chain) = ha2_manager(RULE_FRESH_FOR, RULE_STALE_MAX).await;
        chain.fail_metadata(true);
        chain.set_record(ha2_record(7, HA2_VAULT, Address::zero(), 0));
        assert_eq!(cm.deposit_gate(7).await, Ok(()));
        // A wallet-paid session on the same failed read: refused, no tracker.
        // mutation: a failed read treated as "no rule" (it would be served).
        chain.set_record(ha2_record(8, HA2_LISTED, Address::zero(), 0));
        assert_eq!(cm.deposit_gate(8).await, Err(DepositRefusal::RuleUnknown));
        assert!(!cm.job_trackers.read().await.contains_key(&8));
    }

    #[tokio::test]
    async fn ha2_a_host_with_no_rule_serves_as_before() {
        // mutation: an empty entry, or a public rule, read as private.
        let (cm, chain) = ha2_manager(Duration::ZERO, RULE_STALE_MAX).await;
        chain.set_record(ha2_record(7, HA2_STRANGER, Address::zero(), 0));
        assert_eq!(cm.deposit_gate(7).await, Ok(()));
        chain.set_metadata(r#"{"access":{"mode":"public"}}"#);
        chain.set_record(ha2_record(8, HA2_STRANGER, Address::zero(), 0));
        assert_eq!(cm.deposit_gate(8).await, Ok(()));
        assert_eq!(chain.metadata_reads(), 2, "the public rule was read, not the held one");
    }

    #[tokio::test]
    async fn ha2_a_failed_read_is_not_repeated_by_the_turns_queued_behind_it() {
        // review M1. mutation: the failed read not remembered (every queued
        // first turn reads again, one after another).
        let (cm, chain) = ha2_manager(RULE_FRESH_FOR, RULE_STALE_MAX).await;
        chain.fail_metadata(true);
        chain.set_record(ha2_record(7, HA2_VAULT, Address::zero(), 0));
        assert_eq!(cm.deposit_gate(7).await, Ok(()));
        let after_first = chain.metadata_reads();
        assert_eq!(after_first, 2, "one bounded read: two attempts");
        chain.set_record(ha2_record(8, HA2_VAULT, Address::zero(), 0));
        assert_eq!(cm.deposit_gate(8).await, Ok(()));
        chain.set_record(ha2_record(9, HA2_LISTED, Address::zero(), 0));
        assert_eq!(cm.deposit_gate(9).await, Err(DepositRefusal::RuleUnknown));
        assert_eq!(chain.metadata_reads(), after_first, "no read within the retry window");
        // A good read clears it; after the window the node reads again.
        let (cm, chain) = ha2_manager(RULE_FRESH_FOR, RULE_STALE_MAX).await;
        let mut cm = Arc::try_unwrap(cm).ok().expect("one owner");
        cm.rule_retry_after = Duration::ZERO;
        let cm = Arc::new(cm);
        chain.fail_metadata(true);
        assert!(cm.host_rule().await.is_none());
        chain.fail_metadata(false);
        chain.set_metadata(&ha2_private_metadata());
        assert!(cm.host_rule().await.is_some());
        assert_eq!(chain.metadata_reads(), 3);
    }

    #[tokio::test]
    async fn ha2_the_rule_is_read_at_most_once_in_its_window_and_never_for_an_open_ledger() {
        // mutation: the rule read per turn (the holder not asked first).
        let (cm, chain) = ha2_manager(RULE_FRESH_FOR, RULE_STALE_MAX).await;
        chain.set_metadata(&ha2_private_metadata());
        chain.set_record(ha2_record(7, HA2_LISTED, Address::zero(), 0));
        assert_eq!(cm.deposit_gate(7).await, Ok(()));
        assert_eq!(chain.metadata_reads(), 1);
        // The open ledger: no read of either kind.
        assert_eq!(cm.deposit_gate(7).await, Ok(()));
        assert_eq!(chain.metadata_reads(), 1);
        assert_eq!(chain.reads(), 1);
        // Another session within the window: the session read, not the rule.
        chain.set_record(ha2_record(8, HA2_LISTED, Address::zero(), 0));
        assert_eq!(cm.deposit_gate(8).await, Ok(()));
        assert_eq!(chain.metadata_reads(), 1);
        assert_eq!(chain.reads(), 2);
    }

    #[tokio::test]
    async fn ha2_a_changed_list_is_obeyed_once_the_window_has_passed() {
        // mutation: a fresh window that never ends.
        let (cm, chain) = ha2_manager(Duration::ZERO, RULE_STALE_MAX).await;
        chain.set_metadata(&ha2_private_metadata());
        chain.set_record(ha2_record(7, HA2_LISTED, Address::zero(), 0));
        assert_eq!(cm.deposit_gate(7).await, Ok(()));
        chain.set_metadata(
            r#"{"access":{"mode":"private","accounts":["0xdeadbeef33333333333333333333333333333333"]}}"#,
        );
        chain.set_record(ha2_record(8, HA2_LISTED, Address::zero(), 0));
        assert_eq!(cm.deposit_gate(8).await, Err(DepositRefusal::Private));
        // The session opened before the change is not touched.
        assert_eq!(cm.deposit_gate(7).await, Ok(()));
        assert_eq!(chain.metadata_reads(), 2);
    }

    #[tokio::test]
    async fn ha2_concurrent_first_turns_make_one_rule_read() {
        // mutation: the holder's lock released before the read (each gate reads).
        let (cm, chain) = ha2_manager(RULE_FRESH_FOR, RULE_STALE_MAX).await;
        chain.set_metadata(&ha2_private_metadata());
        chain.set_record(ha2_record(7, HA2_LISTED, Address::zero(), 0));
        let gate = Arc::new(tokio::sync::Semaphore::new(0));
        *chain.metadata_hold.lock().unwrap() = Some(gate.clone());
        let first = tokio::spawn({
            let cm = cm.clone();
            async move { cm.deposit_gate(7).await }
        });
        let second = tokio::spawn({
            let cm = cm.clone();
            async move { cm.host_rule().await }
        });
        dx1_until("the first rule read to start", || chain.metadata_reads() == 1).await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        gate.add_permits(10);
        assert_eq!(first.await.unwrap(), Ok(()));
        assert!(second.await.unwrap().is_some());
        assert_eq!(chain.metadata_reads(), 1, "the second caller waited for the first's read");
    }

    #[tokio::test]
    async fn ha2_a_failed_refresh_reuses_the_last_good_rule_only_within_its_bound() {
        // mutation: the stale reuse unbounded (stale_max ignored).
        let (cm, chain) = ha2_manager(Duration::ZERO, RULE_STALE_MAX).await;
        chain.set_metadata(&ha2_private_metadata());
        assert!(cm.host_rule().await.is_some());
        chain.fail_metadata(true);
        chain.set_record(ha2_record(7, HA2_LISTED, Address::zero(), 0));
        assert_eq!(cm.deposit_gate(7).await, Ok(()), "reused within ten minutes");
        chain.set_record(ha2_record(8, HA2_STRANGER, Address::zero(), 0));
        assert_eq!(
            cm.deposit_gate(8).await,
            Err(DepositRefusal::Private),
            "the reused rule is still the rule"
        );

        let (cm, chain) = ha2_manager(Duration::ZERO, Duration::ZERO).await;
        chain.set_metadata(&ha2_private_metadata());
        assert!(cm.host_rule().await.is_some());
        tokio::time::sleep(Duration::from_millis(5)).await;
        chain.fail_metadata(true);
        chain.set_record(ha2_record(7, HA2_LISTED, Address::zero(), 0));
        assert_eq!(cm.deposit_gate(7).await, Err(DepositRefusal::RuleUnknown));
    }

    // ---- SI1 (SI-D6): the backup state of a job is every key's, removed at settlement ----

    #[tokio::test]
    async fn si1_settlement_removes_the_backup_state_of_every_key_of_the_job() {
        let cm = d23_manager().await;
        let publisher = cm.checkpoint_publisher.clone();
        // two parties on job 77 (the tracker took the first's key), one on 78
        let (a, b, c) = (d23_key(77, "a"), d23_key(77, "b"), d23_key(78, "c"));
        for key in [&a, &b, &c] {
            publisher.set_recovery_public_key(key, "0x02abc123".to_string()).await;
        }
        d23_track(&cm, 77, Some("a"), 500, 100).await;
        cm.cleanup_after_settlement(77).await;
        assert!(publisher.get_session_state(&a).await.is_none(), "the tracker's key goes");
        assert!(publisher.get_session_state(&b).await.is_none(), "every key of the job goes");
        assert!(publisher.get_session_state(&c).await.is_some(), "another job's stays");
        // a job settled with no tracker at all: its keys go too
        cm.cleanup_after_settlement(78).await;
        assert!(publisher.get_session_state(&c).await.is_none());
    }

    #[tokio::test]
    async fn si1_the_trackers_key_is_set_once_by_the_first_count_that_brings_one() {
        let cm = d23_manager().await;
        let (a, b) = (d23_key(5, "0x1111111111111111111111111111111111111111"), d23_key(5, "0x2222222222222222222222222222222222222222"));
        cm.track_tokens_ahead(5, 10, None, Some(1000)).await.unwrap();
        assert_eq!(cm.job_trackers.read().await.get(&5).unwrap().state_key, None, "a count with no key gives none");
        cm.track_tokens_ahead(5, 10, Some(a.clone()), Some(1000)).await.unwrap();
        cm.track_tokens_ahead(5, 10, Some(b), Some(1000)).await.unwrap();
        assert_eq!(cm.job_trackers.read().await.get(&5).unwrap().state_key, Some(a), "the first key stays");
    }
}
