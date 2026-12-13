// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1

mod figure_tests;
mod session_end_tests;
mod source_tests;
mod wire_tests;

use fabstir_llm_node::contracts::deposit_ledger::{Budget, LedgerView};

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

/// The code without its whitespace AND without its comment lines.
pub fn squeezed(text: &str) -> String {
    text.lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .flat_map(str::chars)
        .filter(|c| !c.is_whitespace())
        .collect()
}

/// The text from `start` up to the next `end`.
pub fn between<'a>(src: &'a str, start: &str, end: &str) -> &'a str {
    let at = src
        .find(start)
        .unwrap_or_else(|| panic!("{start} not found"));
    let len = src[at..]
        .find(end)
        .unwrap_or_else(|| panic!("{end} not found after {start}"));
    &src[at..at + len]
}
