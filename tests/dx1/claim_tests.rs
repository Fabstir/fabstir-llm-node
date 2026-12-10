// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! The one copy of the claim rules (plan DX1 D5). Each test names the
//! mutation that turns it red.

use fabstir_llm_node::contracts::deposit_ledger::{
    plan_claim, ClaimAt, ClaimPlan, LedgerView,
};

use super::{budget, no_budget, view};

fn plan(delta: u64, amount: u64) -> Option<ClaimPlan> {
    Some(ClaimPlan { delta, amount })
}

#[test]
fn a_first_claim_is_raised_to_proof_interval_only_when_the_chain_is_at_zero() {
    // mutations: "first" judged without `base` (case 2); "first" judged
    // without `claimed` (case 3); the raise removed (case 1); the raise to a
    // fixed 1,000 instead of the session's interval (case 4).
    // 1. A new session's first turn of 150: the contract takes no first
    // proof under the interval, so the claim is raised to it.
    let new = view(budget(40_000, 0, 1_000), 150, 0, 0);
    assert_eq!(plan_claim(&new, ClaimAt::TurnEnd), plan(150, 1_000));
    // 2. The same turn after a restart (the chain holds 1,000 already): this
    // process has claimed nothing, but a second padding would charge the
    // user for tokens that were never sent.
    let restarted = view(budget(40_000, 1_000, 1_000), 150, 0, 0);
    assert_eq!(plan_claim(&restarted, ClaimAt::TurnEnd), plan(150, 150));
    // 3. A second turn in the same process.
    let second = view(budget(40_000, 0, 1_000), 300, 150, 1_000);
    assert_eq!(plan_claim(&second, ClaimAt::TurnEnd), plan(150, 150));
    // 4. The session's own interval, not a fixed 1,000.
    let own = view(budget(40_000, 0, 500), 150, 0, 0);
    assert_eq!(plan_claim(&own, ClaimAt::TurnEnd), plan(150, 500));
    let wide = view(budget(40_000, 0, 2_500), 1_000, 0, 0);
    assert_eq!(plan_claim(&wide, ClaimAt::Threshold), plan(1_000, 2_500));
    // 5. A first claim already above the interval is not changed.
    let long = view(budget(40_000, 0, 1_000), 1_500, 0, 0);
    assert_eq!(plan_claim(&long, ClaimAt::TurnEnd), plan(1_500, 1_500));
}

#[test]
fn a_claim_is_cut_to_the_room() {
    // mutation: the cut removed -> 1,000 is asked of a deposit with 600 left
    // (job 1843's refused proof).
    // The delta still covers every counted token: what does not fit was
    // served and can not be claimed, and must not be carried into a later claim.
    let over = view(budget(40_000, 0, 1_000), 40_400, 39_400, 39_400);
    for at in [ClaimAt::Threshold, ClaimAt::TurnEnd, ClaimAt::Completion] {
        assert_eq!(plan_claim(&over, at), plan(1_000, 600), "{at:?}");
    }
    // `base` is part of the room: opened at 39,400 on chain.
    let late = view(budget(40_000, 39_400, 1_000), 1_000, 0, 0);
    assert_eq!(plan_claim(&late, ClaimAt::Threshold), plan(1_000, 600));
    // A first claim is cut as well, to no less than its own minimum.
    let first = view(budget(1_500, 0, 1_000), 2_000, 0, 0);
    assert_eq!(plan_claim(&first, ClaimAt::Completion), plan(2_000, 1_500));
    // A claim that fits is not touched.
    let fits = view(budget(40_000, 0, 1_000), 40_000, 39_400, 39_400);
    assert_eq!(plan_claim(&fits, ClaimAt::TurnEnd), plan(600, 600));
}

#[test]
fn a_cut_claim_below_the_minimum_is_not_made() {
    // mutations: the check after the cut removed (cases 1 and 3); a first
    // claim held to 100 instead of its interval (case 3).
    // 1. 50 left in the deposit: a proof of 50 would be refused `Min tokens`.
    let dust = view(budget(40_000, 0, 1_000), 40_250, 39_950, 39_950);
    for at in [ClaimAt::Threshold, ClaimAt::TurnEnd, ClaimAt::Completion] {
        assert_eq!(plan_claim(&dust, at), None, "{at:?}");
    }
    // 2. Exactly 100 left: made.
    let edge = view(budget(40_000, 0, 1_000), 40_200, 39_900, 39_900);
    assert_eq!(plan_claim(&edge, ClaimAt::TurnEnd), plan(300, 100));
    // 3. A first claim that the deposit cuts under the session's interval
    // would be refused `Low first`, although it is well above 100.
    let low_first = view(budget(900, 0, 1_000), 150, 0, 0);
    assert_eq!(plan_claim(&low_first, ClaimAt::TurnEnd), None);
    assert_eq!(plan_claim(&low_first, ClaimAt::Completion), None);
    // 4. Nothing left at all.
    let spent = view(budget(40_000, 0, 1_000), 40_500, 40_000, 40_000);
    assert_eq!(plan_claim(&spent, ClaimAt::Completion), None);
}

#[test]
fn threshold_turn_end_and_completion_keep_their_minimums() {
    // mutations: the turn-end minimum dropped (the first-turn case); the
    // completion's under-100 rule dropped (the no-budget twin of this test
    // sees it; here the check after the cut holds the same line); a closed
    // ledger still planning at the threshold.
    let b = budget(40_000, 0, 1_000);
    let after_first = |unclaimed: u64| view(b, 1_000 + unclaimed, 1_000, 1_000);
    // Turn end: nothing under 100.
    assert_eq!(plan_claim(&after_first(99), ClaimAt::TurnEnd), None);
    assert_eq!(plan_claim(&after_first(100), ClaimAt::TurnEnd), plan(100, 100));
    // Also for a first turn: 99 tokens wait for the next turn or the
    // completion, they are not padded to 1,000 at the turn's end.
    assert_eq!(plan_claim(&view(b, 99, 0, 0), ClaimAt::TurnEnd), None);
    assert_eq!(plan_claim(&view(b, 100, 0, 0), ClaimAt::TurnEnd), plan(100, 1_000));
    // Completion: whatever is left of a session never claimed, padded.
    assert_eq!(plan_claim(&view(b, 1, 0, 0), ClaimAt::Completion), plan(1, 1_000));
    // After a first claim a remainder under 100 is never claimed.
    assert_eq!(plan_claim(&after_first(99), ClaimAt::Completion), None);
    assert_eq!(plan_claim(&after_first(100), ClaimAt::Completion), plan(100, 100));
    // Nothing unclaimed: no claim anywhere, and no padded claim of nothing.
    for at in [ClaimAt::Threshold, ClaimAt::TurnEnd, ClaimAt::Completion] {
        assert_eq!(plan_claim(&after_first(0), at), None, "{at:?}");
        assert_eq!(plan_claim(&LedgerView::opening(b), at), None, "{at:?}");
    }
    // Threshold: the caller has checked its 1,000.
    assert_eq!(plan_claim(&after_first(1_000), ClaimAt::Threshold), plan(1_000, 1_000));
    assert_eq!(plan_claim(&view(b, 1_000, 0, 0), ClaimAt::Threshold), plan(1_000, 1_000));
    // A closed ledger starts no claim from a count; its turn end and its
    // completion still claim.
    let closed = LedgerView {
        closed: true,
        ..after_first(1_000)
    };
    assert_eq!(plan_claim(&closed, ClaimAt::Threshold), None);
    assert_eq!(plan_claim(&closed, ClaimAt::TurnEnd), plan(1_000, 1_000));
    assert_eq!(plan_claim(&closed, ClaimAt::Completion), plan(1_000, 1_000));
}

#[test]
fn a_tracker_with_no_budget_plans_as_8_74_0() {
    // mutations: the cut applied without a budget (a room of 0 for `None`);
    // "first" judged by the budget's rule without a budget; the completion's
    // under-100 rule dropped; the turn-end minimum dropped.
    // Threshold (`checkpoint_manager.rs:716` in 8.74.0): the delta, the
    // first raised to the tracker's interval.
    assert_eq!(plan_claim(&no_budget(1_000, 1_000, 0), ClaimAt::Threshold), plan(1_000, 1_000));
    assert_eq!(plan_claim(&no_budget(2_500, 1_000, 0), ClaimAt::Threshold), plan(1_000, 2_500));
    assert_eq!(plan_claim(&no_budget(1_000, 6_000, 5_000), ClaimAt::Threshold), plan(1_000, 1_000));
    // Turn end (`:1657`): nothing under 100; the first raised.
    assert_eq!(plan_claim(&no_budget(1_000, 99, 0), ClaimAt::TurnEnd), None);
    assert_eq!(plan_claim(&no_budget(1_000, 150, 0), ClaimAt::TurnEnd), plan(150, 1_000));
    assert_eq!(plan_claim(&no_budget(1_000, 1_099, 1_000), ClaimAt::TurnEnd), None);
    assert_eq!(plan_claim(&no_budget(1_000, 1_150, 1_000), ClaimAt::TurnEnd), plan(150, 150));
    // Completion (`:1478`): anything above 0, the first raised; after a
    // first claim nothing under 100.
    assert_eq!(plan_claim(&no_budget(1_000, 0, 0), ClaimAt::Completion), None);
    assert_eq!(plan_claim(&no_budget(1_000, 5, 0), ClaimAt::Completion), plan(5, 1_000));
    assert_eq!(plan_claim(&no_budget(1_000, 4_600, 0), ClaimAt::Completion), plan(4_600, 4_600));
    assert_eq!(plan_claim(&no_budget(1_000, 1_099, 1_000), ClaimAt::Completion), None);
    assert_eq!(plan_claim(&no_budget(1_000, 1_100, 1_000), ClaimAt::Completion), plan(100, 100));
    // A first claim under 100 with an interval of 100 is raised to it.
    assert_eq!(plan_claim(&no_budget(100, 5, 0), ClaimAt::Completion), plan(5, 100));
    // "First" is "nothing claimed in this process" (`last_checkpoint == 0`),
    // whatever else the view holds, and there is no room to cut to: job
    // 1843's proofs past the deposit are planned whole, as they were sent.
    let odd = LedgerView {
        claimed: 39_400,
        closed: true,
        ..no_budget(1_000, 150, 0)
    };
    assert_eq!(plan_claim(&odd, ClaimAt::TurnEnd), plan(150, 1_000));
    let past = LedgerView {
        claimed: 43_000,
        closed: true,
        ..no_budget(1_000, 44_000, 43_000)
    };
    assert_eq!(plan_claim(&past, ClaimAt::Completion), plan(1_000, 1_000));
    // The same tracker before it was refused sent that proof from a count.
    let open = LedgerView { closed: false, ..past };
    assert_eq!(plan_claim(&open, ClaimAt::Threshold), plan(1_000, 1_000));
}

#[test]
fn a_closed_tracker_with_no_budget_starts_no_claim_from_a_count() {
    // mutation: `closed` stops a threshold claim only with a budget -> a
    // tracker with no budget, refused `Over dep` and left closed by a failed
    // re-read, sends the refused proof again at every token (job 1843's loop).
    let refused = LedgerView {
        closed: true,
        ..no_budget(1_000, 44_000, 43_000)
    };
    assert_eq!(plan_claim(&refused, ClaimAt::Threshold), None);
    // Its turn end and its completion still claim, as on any closed ledger.
    assert_eq!(plan_claim(&refused, ClaimAt::TurnEnd), plan(1_000, 1_000));
    assert_eq!(plan_claim(&refused, ClaimAt::Completion), plan(1_000, 1_000));
}
