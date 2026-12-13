// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! CL1.3: the figure (plan A1). `tokens_left` is `grantable` itself, held to a
//! page's largest exact whole number, and absent with no budget. Each test
//! names the mutation that turns it red.

use fabstir_llm_node::contracts::deposit_ledger::{
    grantable, plan_claim, tokens_left, ClaimAt, LedgerView, PAGE_SAFE_MAX,
};

use super::{budget, view};

#[test]
fn no_budget_gives_no_figure() {
    // mutation: the largest number reported for no budget (grantable is
    // u64::MAX there); 0 reported for a closed tracker with no budget.
    let open = LedgerView {
        budget: None,
        tracker_interval: 1_000,
        counted: 400,
        last_checkpoint: 0,
        claimed: 0,
        reserved: 0,
        closed: false,
    };
    assert_eq!(tokens_left(&open), None);
    let closed = LedgerView {
        closed: true,
        ..open
    };
    assert_eq!(grantable(&closed), 0);
    assert_eq!(tokens_left(&closed), None);
}

#[test]
fn a_new_session_has_its_whole_deposit_left() {
    // mutation: the first claim's minimum taken off in advance → 24,000.
    let v = LedgerView::opening(budget(25_000, 0, 1_000));
    assert_eq!(tokens_left(&v), Some(25_000));
}

#[test]
fn a_token_in_flight_is_already_taken_off() {
    // As at a cancel: one token reserved, nothing counted. mutation:
    // `reserved` ignored → 25,000.
    let v = LedgerView {
        reserved: 1,
        ..LedgerView::opening(budget(25_000, 0, 1_000))
    };
    assert_eq!(tokens_left(&v), Some(24_999));
}

/// A small deterministic generator (no new dependency).
struct Lcg(u64);
impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 33
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

#[test]
fn the_figure_is_what_the_gate_grants() {
    // Over random ledgers with a budget, small and large, closed and open,
    // before and after a first claim, with reservations.
    // mutations: `free` used (differs where under 100 can be reached); the
    // under-100 rule dropped; a closed ledger not 0.
    let mut rng = Lcg(0xC11);
    let mut under_100 = 0;
    let mut closed = 0;
    for _ in 0..20_000 {
        let cap = 1 + rng.below(3_000);
        let base = if rng.below(4) == 0 {
            rng.below(cap + 1)
        } else {
            0
        };
        let interval = 100 + rng.below(1_200);
        let claimed = if rng.below(2) == 0 {
            0
        } else {
            rng.below(cap + 50)
        };
        let last = rng.below(cap + 1);
        let counted = last + rng.below(400);
        let v = LedgerView {
            reserved: rng.below(3),
            closed: rng.below(10) == 0,
            ..view(budget(cap, base, interval), counted, last, claimed)
        };
        let g = grantable(&v);
        assert_eq!(tokens_left(&v), Some(g), "{v:?}");
        if v.closed {
            closed += 1;
        }
        if !v.closed && g == 0 && fabstir_llm_node::contracts::deposit_ledger::free(&v) > 0 {
            under_100 += 1;
        }
    }
    // The generator did reach the two cases the mutations live in.
    assert!(under_100 > 50, "under-100 cases: {under_100}");
    assert!(closed > 50, "closed cases: {closed}");
}

#[test]
fn under_100_reachable_after_the_first_claim_is_0() {
    // After a first claim of 1,000 on a cap of 1,060: 50 free, 0 unclaimed,
    // so under 100 can be reached. mutation: the under-100 rule dropped → 50.
    let v = view(budget(1_060, 0, 1_000), 300, 300, 1_010);
    assert_eq!(fabstir_llm_node::contracts::deposit_ledger::free(&v), 50);
    assert_eq!(tokens_left(&v), Some(0));
}

#[test]
fn a_closed_ledger_is_0() {
    // mutation: a closed ledger not 0 → its free tokens.
    let v = LedgerView {
        closed: true,
        ..view(budget(40_000, 0, 1_000), 2_000, 2_000, 2_000)
    };
    assert_eq!(tokens_left(&v), Some(0));
}

#[test]
fn a_cap_too_large_for_a_page_is_held_to_its_largest_whole_number() {
    // mutation: the cap passed through → u64::MAX on the wire.
    let v = LedgerView::opening(budget(u64::MAX, 0, 1_000));
    assert_eq!(PAGE_SAFE_MAX, 9_007_199_254_740_991);
    assert_eq!(tokens_left(&v), Some(PAGE_SAFE_MAX));
    let just = LedgerView::opening(budget(PAGE_SAFE_MAX, 0, 1_000));
    assert_eq!(tokens_left(&just), Some(PAGE_SAFE_MAX));
}

#[test]
fn the_first_claims_padding_shows_when_it_is_planned_and_goes_when_it_fails() {
    // The documented movement (plan A1), pinned so that nobody "fixes" it
    // silently. Cap 200,000, interval 1,000, a first reply of 250 tokens.
    let mut v = view(budget(200_000, 0, 1_000), 250, 0, 0);
    // Before the claim: the reply's tokens only.
    assert_eq!(tokens_left(&v), Some(199_750));
    let plan = plan_claim(&v, ClaimAt::TurnEnd).expect("a first claim of 250 is planned");
    assert_eq!((plan.delta, plan.amount), (250, 1_000));
    // Planned: the padding (1,000 less 250) shows.
    v.claim_started(&plan);
    assert_eq!(tokens_left(&v), Some(199_000));
    // Failed and taken back: it goes again.
    v.claim_failed(&plan);
    assert_eq!(tokens_left(&v), Some(199_750));
    // A later reply of 100 after a claim that landed: the cap less the first
    // claim less the tokens since.
    v.claim_started(&plan);
    v.counted += 100;
    assert_eq!(tokens_left(&v), Some(198_900));
}
