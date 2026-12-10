// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! The chain record, the budget it gives and the gate's decision (plan DX1
//! D1, D2), on the real records of jobs 1843 and 1844. Each test names the
//! mutation that turns it red.

use ethers::types::U256;
use fabstir_llm_node::contracts::deposit_ledger::{
    gate_decision, grantable, read_record, Budget, GateOpen, LedgerView, RecordError,
};
use fabstir_llm_node::training::accept::SessionStatus;

use super::{active, budget, raw, record_with, RECORD_1843, RECORD_1844};

fn u(v: u64) -> U256 {
    U256::from(v)
}

fn budget_of(bytes: &[u8], job_id: u64) -> Budget {
    Budget::from_record(&read_record(bytes, job_id).expect("a readable record"))
}

#[test]
fn the_budget_from_the_record_of_job_1843() {
    // mutations: any of the four words read from another offset; the cap
    // without the x 1000 of PRICE_PRECISION.
    let record = read_record(&raw(RECORD_1843), 1843).expect("job 1843's record");
    assert_eq!(record.status, SessionStatus::Completed);
    assert_eq!(record.deposit, u(600_000));
    assert_eq!(record.price_per_token, u(15_000));
    assert_eq!(record.tokens_used, u(39_400));
    assert_eq!(record.proof_interval, u(1_000));
    assert_eq!(Budget::from_record(&record), budget(40_000, 39_400, 1_000));
    assert_eq!(gate_decision(&record), GateOpen::NotActive);

    let record = read_record(&raw(RECORD_1844), 1844).expect("job 1844's record");
    assert_eq!(record.status, SessionStatus::Completed);
    assert_eq!(Budget::from_record(&record), budget(80_000, 8_930, 1_000));
    assert_eq!(gate_decision(&record), GateOpen::NotActive);
}

#[test]
fn a_native_scale_deposit_gives_its_true_cap() {
    // mutation: the product in 64 bits (10^18 x 1000 wraps) -> a cap of
    // about 92 million instead of 440 thousand million.
    // 1 ETH at the lowest native price: 10^21 / 2,272,727,273, rounded down.
    let bytes = record_with(7, U256::exp10(18), u(2_272_727_273), u(0), u(1_000), 0);
    assert_eq!(budget_of(&bytes, 7), budget(439_999_999_947, 0, 1_000));
}

#[test]
fn a_deposit_word_above_u64_is_read() {
    // mutation: the deposit decoded as u64 -> the record's deposit and its
    // cap are those of the low 64 bits (0).
    let deposit = U256::from(1u64) << 70;
    let bytes = record_with(7, deposit, u(1_000_000_000_000), u(0), u(1_000), 0);
    let record = read_record(&bytes, 7).expect("a deposit above u64 is a valid record");
    assert_eq!(record.deposit, deposit);
    assert_eq!(Budget::from_record(&record).cap, 1_180_591_620_717);
    assert!(matches!(gate_decision(&record), GateOpen::Open(_)));
}

#[test]
fn a_cap_beyond_u64_is_held_at_the_largest() {
    // mutations: the cap truncated to its low 64 bits (2^200 x 1000 has none
    // set); the product in 256 bits (the largest deposit wraps).
    let huge = record_with(7, U256::from(1u64) << 200, u(1), u(0), u(1_000), 0);
    assert_eq!(budget_of(&huge, 7).cap, u64::MAX);
    // Exactly on the edge: 2^64 tokens is one too many, 2^64 - 1 fits.
    let edge = |deposit: U256| budget_of(&record_with(7, deposit, u(1_000), u(0), u(1_000), 0), 7);
    assert_eq!(edge(U256::from(1u64) << 64).cap, u64::MAX);
    assert_eq!(edge(u(u64::MAX - 1)).cap, u64::MAX - 1);
    // The largest deposit a word can hold: the product passes 256 bits.
    let largest = record_with(7, U256::MAX, u(1_000), u(0), u(1_000), 0);
    assert_eq!(budget_of(&largest, 7).cap, u64::MAX);
    let priced = record_with(7, U256::MAX, U256::MAX, u(0), u(1_000), 0);
    assert_eq!(budget_of(&priced, 7).cap, 1_000);
}

#[test]
fn the_base_and_the_interval_are_held_within_their_limits() {
    // mutations: the floor of 100 on `proof_interval` removed; `tokensUsed`
    // or `proofInterval` truncated instead of held at the largest u64.
    let with = |used: U256, interval: U256| {
        budget_of(&record_with(7, u(600_000), u(15_000), used, interval, 0), 7)
    };
    assert_eq!(with(u(0), u(0)).proof_interval, 100);
    assert_eq!(with(u(0), u(99)).proof_interval, 100);
    assert_eq!(with(u(0), u(100)).proof_interval, 100);
    assert_eq!(with(u(0), u(2_500)).proof_interval, 2_500);
    assert_eq!(with(u(0), U256::from(1u64) << 64).proof_interval, u64::MAX);
    assert_eq!(with(u(8_930), u(1_000)).base, 8_930);
    assert_eq!(with(U256::from(1u64) << 64, u(1_000)).base, u64::MAX);
}

#[test]
fn a_record_that_is_not_this_jobs_is_refused_without_a_second_read() {
    // mutations: the canary skipped -> job 1844 is opened on job 1843's
    // deposit; the canary compared in 64 bits (the last case).
    // The answer is its own error, so the caller can tell it from a read
    // that failed and does not ask the chain again.
    assert_eq!(read_record(&raw(RECORD_1843), 1844), Err(RecordError::NotThisJob));
    assert_eq!(read_record(&raw(RECORD_1844), 1843), Err(RecordError::NotThisJob));
    // A job that does not exist reads as a record of zeros.
    assert_eq!(read_record(&[0u8; 18 * 32], 1843), Err(RecordError::NotThisJob));
    // The canary is judged before the rest is believed: a record of another
    // job with a status this node does not know is still "not this job".
    let other = record_with(8, u(600_000), u(15_000), u(0), u(1_000), 9);
    assert_eq!(read_record(&other, 7), Err(RecordError::NotThisJob));
    // An id that agrees only in its low 64 bits is another job.
    let mut high = active(600_000, 0);
    high[0] = 1;
    assert_eq!(read_record(&high, 7), Err(RecordError::NotThisJob));
}

#[test]
fn a_damaged_record_is_malformed_and_not_another_jobs() {
    // mutation: the length check removed (a panic on the slice).
    let whole = active(600_000, 0);
    assert!(matches!(
        read_record(&whole[..18 * 32 - 1], 7),
        Err(RecordError::Malformed(_))
    ));
    assert!(matches!(read_record(&[], 7), Err(RecordError::Malformed(_))));
    let unknown = record_with(7, u(600_000), u(15_000), u(0), u(1_000), 3);
    assert!(matches!(read_record(&unknown, 7), Err(RecordError::Malformed(_))));
    assert!(read_record(&whole, 7).is_ok());
}

#[test]
fn a_price_of_zero_is_below_the_minimum() {
    // mutation: the price check of `gate_decision` removed -> a session
    // already billed at price 0 is opened.
    let new = record_with(7, u(600_000), u(0), u(0), u(1_000), 0);
    let record = read_record(&new, 7).unwrap();
    assert_eq!(Budget::from_record(&record).cap, 0, "no division by zero");
    assert_eq!(gate_decision(&record), GateOpen::BelowMinimum { minimum: 1_000 });
    let billed = record_with(7, u(600_000), u(0), u(2_000), u(500), 0);
    assert_eq!(
        gate_decision(&read_record(&billed, 7).unwrap()),
        GateOpen::BelowMinimum { minimum: 500 }
    );
}

fn decide(bytes: &[u8]) -> GateOpen {
    gate_decision(&read_record(bytes, 7).expect("a readable record"))
}

#[test]
fn the_gate_opens_an_active_session_with_room() {
    // mutation: the status check inverted -> NotActive.
    let open = decide(&active(600_000, 0));
    assert_eq!(open, GateOpen::Open(budget(40_000, 0, 1_000)));
    assert_eq!(grantable(&LedgerView::opening(budget(40_000, 0, 1_000))), 40_000);
    // Part used (a restart in mid-session): the room is what is left.
    let GateOpen::Open(part) = decide(&active(600_000, 39_400)) else {
        panic!("Active with 600 tokens of room");
    };
    assert_eq!(part, budget(40_000, 39_400, 1_000));
    assert_eq!(grantable(&LedgerView::opening(part)), 600);
}

#[test]
fn the_gate_refuses_a_session_that_is_not_active() {
    // mutation: the status check removed -> job 1843's ended session is
    // opened with 600 tokens of room and served unpaid.
    for status in [1, 2] {
        let ended = record_with(7, u(600_000), u(15_000), u(39_400), u(1_000), status);
        assert_eq!(decide(&ended), GateOpen::NotActive, "status {status}");
    }
    // Not Active comes first: an ended session below its minimum is "ended".
    let ended_small = record_with(7, u(1), u(15_000), u(0), u(1_000), 1);
    assert_eq!(decide(&ended_small), GateOpen::NotActive);
}

#[test]
fn the_gate_refuses_a_new_session_below_its_first_claim_minimum() {
    // mutations: the check removed; `<` made `<=` (the 1,000 case); the
    // minimum reported as a fixed 1,000 (the 2,500 case); `base == 0`
    // dropped (the session already billed).
    // 14,999 micro-USDC at 15 per token: 999 tokens, one short of a first claim.
    assert_eq!(decide(&active(14_999, 0)), GateOpen::BelowMinimum { minimum: 1_000 });
    assert_eq!(decide(&active(15_000, 0)), GateOpen::Open(budget(1_000, 0, 1_000)));
    // The minimum is the session's own interval.
    let own = record_with(7, u(30_000), u(15_000), u(0), u(2_500), 0);
    assert_eq!(decide(&own), GateOpen::BelowMinimum { minimum: 2_500 });
    let low = record_with(7, u(30_000), u(15_000), u(0), u(50), 0);
    assert_eq!(decide(&low), GateOpen::Open(budget(2_000, 0, 100)));
    // A session already billed has its first claim behind it: the rule is
    // not for it (a transcode's first proof can be smaller than a chat's).
    let billed = record_with(7, u(12_000), u(15_000), u(300), u(1_000), 0);
    let GateOpen::Open(b) = decide(&billed) else {
        panic!("a billed session is not judged by the first-claim minimum");
    };
    assert_eq!(b, budget(800, 300, 1_000));
    assert_eq!(grantable(&LedgerView::opening(b)), 500);
}

#[test]
fn the_gate_opens_a_used_up_session_and_grants_it_nothing() {
    // mutation: `base` left out of `free` -> a spent deposit grants 40,000.
    // The ledger is opened (so the turn is refused as used up, not as
    // unreadable or below a minimum) and `grantable` on it is 0.
    for used in [40_000, 39_950, 39_901, 41_000] {
        let GateOpen::Open(b) = decide(&active(600_000, used)) else {
            panic!("Active: the ledger is opened ({used} used)");
        };
        assert_eq!(b, budget(40_000, used, 1_000));
        assert_eq!(grantable(&LedgerView::opening(b)), 0, "{used} used");
    }
    // 100 left is a proof: served.
    let GateOpen::Open(b) = decide(&active(600_000, 39_900)) else {
        panic!("Active");
    };
    assert_eq!(grantable(&LedgerView::opening(b)), 100);
}
