// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! The deposit ledger of plan DX1 (`docs/development/IMPLEMENTATION-DEPOSIT-EXHAUSTION.md`),
//! as pure rules: no I/O, no async, no locks.
//!
//! Job 1843 was sent 44,000 tokens on a deposit that paid for 40,000, and the
//! chain billed 39,400: a proof that would pass the deposit is refused whole
//! (`Over dep`), and nothing cut a claim down to what was left. The rule that
//! replaces that is one sentence: a token is served only if it can be claimed.
//! To hold it, the node keeps the deposit in its OWN count. The chain's
//! `tokensUsed` is behind by whatever is counted and not yet mined and ahead
//! by the padding of a first claim, so a chain read per token can not say how
//! much room is left; the node's count can, because it is always the larger.
//!
//! The checkpoint manager owns the numbers and the lock. It hands a snapshot
//! (`LedgerView`) to these functions, so that the gate, the per-frame grant
//! and the three claim sites all decide by the same arithmetic.

use ethers::types::{U256, U512};

use crate::training::accept::{decode_session_snapshot, SessionStatus, SESSION_JOBS_HEAD_WORDS};
use crate::transcoder::proof_steps::{MIN_PROVEN_TOKENS, PRICE_PRECISION};

/// The `sessionJobs` word that holds `proofInterval` (a token count).
const PROOF_INTERVAL_WORD: usize = 10;

/// What one session's deposit pays for, in tokens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Budget {
    /// Every token the deposit can pay for over the session's whole life.
    pub cap: u64,
    /// The chain's `tokensUsed` when the ledger was opened or last re-anchored.
    /// Not 0 after a node restart in mid-session, or when a transcode billed
    /// the session first.
    pub base: u64,
    /// The session's own first-claim minimum, never below the contract's
    /// smallest proof.
    pub proof_interval: u64,
}

/// The fields of a `sessionJobs` record the ledger is opened from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Record {
    pub status: SessionStatus,
    pub deposit: U256,
    pub price_per_token: U256,
    pub tokens_used: U256,
    pub proof_interval: U256,
}

/// Why a raw `sessionJobs` return was not accepted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecordError {
    /// Word 0 is not the job id. A job that does not exist reads as a record
    /// of zeros, so this is an answer and not a fault of the read: reading
    /// again would give the same words, and the caller must not retry.
    NotThisJob,
    /// Too short, or a status the node does not know. Refused rather than
    /// guessed at, because every number below is taken by fixed offset.
    Malformed(String),
}

/// What the gate does with a turn, as far as the record alone can say.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GateOpen {
    /// The ledger is opened with this budget. Whether the turn is then served
    /// is `grantable` on the opened ledger: 0 means the deposit is used up.
    Open(Budget),
    /// The session has ended on chain. Its proofs would revert `Not active`.
    NotActive,
    /// A new session whose deposit does not cover its own first claim of
    /// `minimum` tokens: nothing it was sent could ever be claimed.
    BelowMinimum { minimum: u64 },
}

/// A snapshot of one tracker's ledger, taken under the tracker's lock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LedgerView {
    /// `None` for a tracker created by a count with no gate before it. Such a
    /// tracker is counted and claimed exactly as before DX1.
    pub budget: Option<Budget>,
    /// The first-claim minimum of a tracker with NO budget (the tracker's own
    /// `proof_interval`). Not read when there is a budget.
    pub tracker_interval: u64,
    /// Tokens counted (`tokens_generated`).
    pub counted: u64,
    /// Counted tokens covered by a claim already sent.
    pub last_checkpoint: u64,
    /// Tokens of every claim sent since the ledger was opened or re-anchored,
    /// the one in flight included. More than `last_checkpoint` when a first
    /// claim was padded.
    pub claimed: u64,
    /// Tokens granted and not yet counted. Loaded ONCE by the caller for each
    /// decision: a reservation can be dropped without the lock, and a second
    /// load in the middle of a decision could disagree with the first.
    pub reserved: u64,
    /// Set when a claim was refused `Over dep`: the node's numbers and the
    /// chain's have parted, so nothing more is granted on them.
    pub closed: bool,
}

fn word(raw: &[u8], i: usize) -> U256 {
    U256::from_big_endian(&raw[i * 32..(i + 1) * 32])
}

fn saturate(value: U256) -> u64 {
    if value > U256::from(u64::MAX) {
        u64::MAX
    } else {
        value.low_u64()
    }
}

/// Read the raw `sessionJobs` return of `job_id`.
///
/// The canary is checked before anything else is believed, and on its own,
/// so that "there is no such job" is told apart from a damaged record. The
/// numbers are kept as the record's 256-bit words: a deposit in wei is not
/// certain to fit 64 bits, and a decode that refused it would refuse a paid
/// session.
pub fn read_record(raw: &[u8], job_id: u64) -> Result<Record, RecordError> {
    if raw.len() < SESSION_JOBS_HEAD_WORDS * 32 {
        return Err(RecordError::Malformed(format!(
            "sessionJobs return too short: {} bytes",
            raw.len()
        )));
    }
    if word(raw, 0) != U256::from(job_id) {
        return Err(RecordError::NotThisJob);
    }
    let snapshot = decode_session_snapshot(raw).map_err(RecordError::Malformed)?;
    Ok(Record {
        status: snapshot.status,
        deposit: snapshot.deposit,
        price_per_token: snapshot.price_per_token,
        tokens_used: snapshot.tokens_used,
        proof_interval: word(raw, PROOF_INTERVAL_WORD),
    })
}

impl Budget {
    /// The budget a record gives.
    ///
    /// The cap is worked out in 512 bits, because deposit x 1000 passes 64
    /// bits for an ordinary native deposit (10^18 wei) and can pass 256 for a
    /// hostile one. A cap too large for u64 is held at the largest u64: no
    /// session can count that many tokens, so nothing is lost. A price of 0
    /// gives a cap of 0 (the gate refuses it before this matters).
    pub fn from_record(record: &Record) -> Budget {
        let cap = if record.price_per_token.is_zero() {
            0
        } else {
            let tokens = record.deposit.full_mul(U256::from(PRICE_PRECISION))
                / U512::from(record.price_per_token);
            if tokens > U512::from(u64::MAX) {
                u64::MAX
            } else {
                tokens.low_u64()
            }
        };
        Budget {
            cap,
            base: saturate(record.tokens_used),
            proof_interval: saturate(record.proof_interval).max(MIN_PROVEN_TOKENS),
        }
    }

    /// D7 step 3: after a claim was refused `Over dep`, the chain's figure
    /// replaces the node's idea of what is already billed. The caller sets
    /// `claimed` to 0 in the same step, which is safe only because it held
    /// the claim slot throughout, so no other claim of the tracker is out.
    pub fn re_anchor(&mut self, chain_tokens_used: u64) {
        self.base = chain_tokens_used;
    }
}

/// The gate's decision from the record alone (D2 steps 2 to 4).
///
/// A session that is not Active is refused first: today such a turn is served
/// and every proof for it reverts. Then a new session that cannot pay its own
/// first claim: the contract takes no first proof below `proofInterval`, so
/// not one of its tokens could be claimed. A price of 0 is refused the same
/// way, since no cap can be worked out from it. A session already billed is
/// not judged by that minimum, because its first claim is behind it.
pub fn gate_decision(record: &Record) -> GateOpen {
    if record.status != SessionStatus::Active {
        return GateOpen::NotActive;
    }
    let budget = Budget::from_record(record);
    if record.price_per_token.is_zero() {
        return GateOpen::BelowMinimum {
            minimum: budget.proof_interval,
        };
    }
    if budget.base == 0 && budget.cap < budget.proof_interval {
        return GateOpen::BelowMinimum {
            minimum: budget.proof_interval,
        };
    }
    GateOpen::Open(budget)
}

impl LedgerView {
    /// The ledger as the gate opens it: nothing counted, claimed or reserved.
    pub fn opening(budget: Budget) -> LedgerView {
        LedgerView {
            budget: Some(budget),
            tracker_interval: budget.proof_interval,
            counted: 0,
            last_checkpoint: 0,
            claimed: 0,
            reserved: 0,
            closed: false,
        }
    }

    /// Counted tokens no claim covers yet.
    pub fn unclaimed(&self) -> u64 {
        self.counted.saturating_sub(self.last_checkpoint)
    }

    /// A claim is sent: its counted tokens are covered, and its AMOUNT is
    /// taken from the deposit (for a padded first claim that is more).
    pub fn claim_started(&mut self, plan: &ClaimPlan) {
        self.last_checkpoint = self.last_checkpoint.saturating_add(plan.delta);
        self.claimed = self.claimed.saturating_add(plan.amount);
    }

    /// A claim failed: exactly what `claim_started` added is taken back. The
    /// amount, not the delta: a padded first claim that fails would otherwise
    /// leave its padding charged against the deposit, and a session with
    /// money left would be refused.
    pub fn claim_failed(&mut self, plan: &ClaimPlan) {
        self.last_checkpoint = self.last_checkpoint.saturating_sub(plan.delta);
        self.claimed = self.claimed.saturating_sub(plan.amount);
    }

    fn first_claim_to_come(&self) -> bool {
        match self.budget {
            // The chain decides: nothing billed there and nothing sent from
            // here. After a restart `base` is not 0, so the next claim is not
            // padded a second time for tokens that were never sent.
            Some(budget) => budget.base == 0 && self.claimed == 0,
            // No budget: as before DX1, "nothing claimed in this process".
            None => self.last_checkpoint == 0,
        }
    }

    /// What the deposit can still take in claims; no limit without a budget.
    fn claim_room(&self) -> u64 {
        match self.budget {
            Some(budget) => budget
                .cap
                .saturating_sub(budget.base)
                .saturating_sub(self.claimed),
            None => u64::MAX,
        }
    }
}

/// Tokens of the deposit that nothing has a call on yet (D1). Everything the
/// node has counted, claimed or promised is taken off, in the node's own
/// numbers, so the answer does not depend on how far behind the chain is.
/// Without a budget there is no limit to hold the tracker to.
pub fn free(view: &LedgerView) -> u64 {
    let Some(budget) = view.budget else {
        return u64::MAX;
    };
    budget
        .cap
        .saturating_sub(budget.base)
        .saturating_sub(view.claimed)
        .saturating_sub(view.unclaimed())
        .saturating_sub(view.reserved)
}

/// How many more tokens may be served (D4): only tokens that can be claimed.
///
/// Until the first claim every free token is claimable, because a first claim
/// of any size is made at completion at the latest. After it the contract
/// takes no proof under 100 tokens, so when what is unclaimed, promised and
/// free cannot reach 100 together, those last tokens would be served for
/// nothing: they are left in the deposit and refunded at completion.
///
/// A closed ledger grants nothing, with or without a budget: a tracker with
/// no budget is closed for the length of the re-read that gives it one (D7),
/// and until then nothing says its tokens could be claimed.
pub fn grantable(view: &LedgerView) -> u64 {
    if view.closed {
        return 0;
    }
    if view.budget.is_none() {
        return u64::MAX;
    }
    let free = free(view);
    if view.first_claim_to_come() {
        return free;
    }
    let reachable = view
        .unclaimed()
        .saturating_add(view.reserved)
        .saturating_add(free);
    if reachable < MIN_PROVEN_TOKENS {
        return 0;
    }
    free
}

/// CL1 (plan A1): the largest whole number a page holds exactly (2^53 - 1).
/// A cap can be the largest u64 (`Budget::from_record`).
pub const PAGE_SAFE_MAX: u64 = 9_007_199_254_740_991;

/// CL1 (plan A1): the host's "tokens left" figure for a session, as sent to
/// the client: exactly `grantable`, the number the gate and the per-frame cut
/// already use, held to `PAGE_SAFE_MAX`. `None` when the tracker has no
/// budget (nothing is known, nothing is sent), and that comes first, also for
/// a closed tracker with no budget. So 0 means exactly: the next prompt is
/// refused `DEPOSIT_EXHAUSTED`. Before a new session's first claim the figure
/// does not yet show that claim's padding: it falls by (proof interval less
/// the tokens claimed) when the claim is planned, and rises back if the claim
/// fails. No new arithmetic on money.
pub fn tokens_left(view: &LedgerView) -> Option<u64> {
    view.budget?;
    Some(grantable(view).min(PAGE_SAFE_MAX))
}

/// Where a claim is being made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClaimAt {
    /// A count reached the checkpoint threshold (the caller checked it).
    Threshold,
    /// A turn ended.
    TurnEnd,
    /// The session is being completed.
    Completion,
}

/// One claim.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClaimPlan {
    /// The counted tokens the claim covers: all that are unclaimed.
    pub delta: u64,
    /// The tokens claimed on chain: the delta, raised to the first-claim
    /// minimum for a first claim, then cut to what the deposit still takes.
    pub amount: u64,
}

/// The one copy of the claim rules (D5), in place of three.
///
/// The minimums are those the three sites had: a turn end claims nothing
/// under 100, a completion claims whatever is left but, after a first claim,
/// nothing under 100 (the contract would refuse it). New is the cut: a claim
/// never asks for more than the deposit has left, which turns "one token
/// over" from a refused proof into a slightly smaller one. A claim the cut
/// brings under the contract's minimum is not made, since it would only be
/// refused. A closed ledger starts no claim from a count (D7 step 5), with or
/// without a budget: a refused tracker with no budget would otherwise send
/// the same refused proof again at its next token. Its turn-end and
/// completion claims still run. A tracker with no budget that is not closed
/// plans as before DX1.
pub fn plan_claim(view: &LedgerView, at: ClaimAt) -> Option<ClaimPlan> {
    let delta = view.unclaimed();
    if delta == 0 {
        return None;
    }
    let first = view.first_claim_to_come();
    let interval = match view.budget {
        Some(budget) => budget.proof_interval,
        None => view.tracker_interval,
    };
    if at == ClaimAt::Threshold && view.closed {
        return None;
    }
    if at == ClaimAt::TurnEnd && delta < MIN_PROVEN_TOKENS {
        return None;
    }
    // The completion's rule (after a first claim, nothing under 100) is the
    // contract's minimum below: an uncut claim is its own delta.
    let wanted = if first { delta.max(interval) } else { delta };
    let amount = wanted.min(view.claim_room());
    let minimum = if first { interval } else { MIN_PROVEN_TOKENS };
    if amount < minimum {
        return None;
    }
    Some(ClaimPlan { delta, amount })
}

/// Is the tail of a used-up deposit to be claimed now (D5)?
///
/// On a ledger at zero there is no next turn to carry a remainder, and the
/// session is left open, so the remainder is claimed at once. Not while a
/// frame is reserved: that reply is still running and ends with its own
/// turn-end claim, and a tail taken under it would split off its last tokens
/// into a remainder below 100 that is never billed. A tracker with no budget
/// is at zero only while it is closed, so it has no tail before that.
pub fn tail_due(view: &LedgerView) -> bool {
    grantable(view) == 0 && view.reserved == 0 && plan_claim(view, ClaimAt::TurnEnd).is_some()
}
