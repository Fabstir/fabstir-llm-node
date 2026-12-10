// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1

mod claim_tests;
mod ledger_tests;
mod producer_tests;
mod record_tests;
mod source_tests;
mod wire_tests;

use ethers::types::U256;
use fabstir_llm_node::contracts::deposit_ledger::{Budget, LedgerView};

/// The raw `sessionJobs` returns of jobs 1843 and 1844, as read from Base
/// Sepolia on 9 December 2026.
pub const RECORD_1843: &str = include_str!("fixtures/sessionJobs-1843.hex");
pub const RECORD_1844: &str = include_str!("fixtures/sessionJobs-1844.hex");

pub fn raw(fixture: &str) -> Vec<u8> {
    hex::decode(fixture.trim().trim_start_matches("0x")).expect("fixture is hex")
}

fn set_word(raw: &mut [u8], i: usize, value: U256) {
    value.to_big_endian(&mut raw[i * 32..(i + 1) * 32]);
}

/// Job 1843's real record with the ledger's fields replaced. Status: 0
/// Active, 1 Completed, 2 TimedOut.
pub fn record_with(
    job_id: u64,
    deposit: U256,
    price: U256,
    tokens_used: U256,
    proof_interval: U256,
    status: u64,
) -> Vec<u8> {
    let mut bytes = raw(RECORD_1843);
    set_word(&mut bytes, 0, U256::from(job_id));
    set_word(&mut bytes, 4, deposit);
    set_word(&mut bytes, 5, price);
    set_word(&mut bytes, 6, tokens_used);
    set_word(&mut bytes, 10, proof_interval);
    set_word(&mut bytes, 12, U256::from(status));
    bytes
}

/// An Active record of job 7 at the page's terms (price 15,000, interval 1,000).
pub fn active(deposit: u64, tokens_used: u64) -> Vec<u8> {
    record_with(
        7,
        U256::from(deposit),
        U256::from(15_000u64),
        U256::from(tokens_used),
        U256::from(1_000u64),
        0,
    )
}

pub fn budget(cap: u64, base: u64, proof_interval: u64) -> Budget {
    Budget {
        cap,
        base,
        proof_interval,
    }
}

/// A ledger with a budget, mid-session.
pub fn view(b: Budget, counted: u64, last_checkpoint: u64, claimed: u64) -> LedgerView {
    LedgerView {
        counted,
        last_checkpoint,
        claimed,
        ..LedgerView::opening(b)
    }
}

/// A tracker with no budget (created by a count with no gate before it).
pub fn no_budget(tracker_interval: u64, counted: u64, last_checkpoint: u64) -> LedgerView {
    LedgerView {
        budget: None,
        tracker_interval,
        counted,
        last_checkpoint,
        claimed: 0,
        reserved: 0,
        closed: false,
    }
}
