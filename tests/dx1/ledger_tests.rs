// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! The room and the grant (plan DX1 D1, D4), the tail rule (D5) and the
//! re-anchoring of D7. Each test names the mutation that turns it red.

use fabstir_llm_node::contracts::deposit_ledger::{
    free, gate_decision, grantable, plan_claim, read_record, tail_due, ClaimAt, ClaimPlan,
    GateOpen, LedgerView,
};

use super::{budget, no_budget, raw, record_with, view, RECORD_1843};
use ethers::types::U256;

#[test]
fn free_is_the_cap_less_everything_counted_claimed_and_reserved() {
    // mutations: `reserved` left out (row 4); `claimed` left out (row 2);
    // the unclaimed tokens left out (row 3); `base` left out (row 5).
    // (cap, base, claimed, counted, last_checkpoint, reserved) -> free
    let rows: [(u64, u64, u64, u64, u64, u64, u64); 8] = [
        (40_000, 0, 0, 0, 0, 0, 40_000),
        // A first turn of 150 claimed as a padded 1,000: the padding is spent.
        (40_000, 0, 1_000, 150, 150, 0, 39_000),
        (40_000, 0, 1_000, 400, 150, 0, 38_750),
        (40_000, 0, 1_000, 400, 150, 7, 38_743),
        // Opened after a restart: the chain already holds 39,400.
        (40_000, 39_400, 0, 0, 0, 0, 600),
        (40_000, 39_400, 500, 60, 0, 40, 0),
        // Never below 0, whichever term passes the cap.
        (1_000, 0, 1_000, 150, 150, 50, 0),
        (100, 0, 0, 500, 0, 0, 0),
    ];
    for (i, (cap, base, claimed, counted, last, reserved, want)) in rows.into_iter().enumerate() {
        let v = LedgerView {
            reserved,
            ..view(budget(cap, base, 1_000), counted, last, claimed)
        };
        assert_eq!(free(&v), want, "row {}", i + 1);
    }
    // A tracker with no budget has no limit to be held to.
    assert_eq!(free(&no_budget(1_000, 5_000, 4_000)), u64::MAX);
}

#[test]
fn until_the_first_claim_every_free_token_is_granted() {
    // mutation: the first-claim arm of `grantable` removed -> 50 becomes 0.
    // 950 counted of a cap of 1,000 and nothing claimed: the 50 left can
    // still be claimed, because the first claim takes the whole 1,000.
    let v = view(budget(1_000, 0, 1_000), 950, 0, 0);
    assert_eq!(grantable(&v), 50);
    assert_eq!(grantable(&view(budget(1_000, 0, 1_000), 1_000, 0, 0)), 0);
    // The rule as the plan writes it, on a ledger the gate never opens (a cap
    // under 100): behind the gate the arm and the 100 rule always agree,
    // because before a first claim what is unclaimed, reserved and free adds
    // up to the cap.
    assert_eq!(grantable(&view(budget(60, 0, 100), 10, 0, 0)), 50);
}

#[test]
fn after_the_first_claim_a_remainder_under_100_is_not_served() {
    // mutation: the dust rule removed -> the 99 below is granted.
    let after = |cap, counted, reserved| LedgerView {
        reserved,
        ..view(budget(cap, 0, 1_000), counted, 1_000, 1_000)
    };
    // Room for a whole proof: served.
    assert_eq!(grantable(&after(2_000, 1_000, 0)), 1_000);
    assert_eq!(grantable(&after(1_100, 1_000, 0)), 100);
    // 99 left and nothing unclaimed: no proof of 100 can ever be made.
    assert_eq!(free(&after(1_099, 1_000, 0)), 99);
    assert_eq!(grantable(&after(1_099, 1_000, 0)), 0);
    // One token unclaimed, 98 free: 99 together, still no proof.
    assert_eq!(grantable(&after(1_099, 1_001, 0)), 0);
    // Unclaimed and reserved tokens count towards the 100: a reply already
    // running on its last proof is not cut short of it.
    assert_eq!(grantable(&after(1_100, 1_001, 0)), 99);
    assert_eq!(grantable(&after(1_100, 1_000, 1)), 99);
    assert_eq!(grantable(&after(1_100, 1_050, 49)), 1);
    assert_eq!(grantable(&after(1_100, 1_050, 50)), 0);
}

#[test]
fn a_session_the_chain_has_billed_is_past_its_first_claim() {
    // mutation: "first claim to come" judged without `base` -> 50 is granted.
    // Opened after a restart with 50 tokens of room: nothing claimed by this
    // process, but the first claim is on chain, so 50 can never be a proof.
    let v = view(budget(39_450, 39_400, 1_000), 0, 0, 0);
    assert_eq!(free(&v), 50);
    assert_eq!(grantable(&v), 0);
}

#[test]
fn a_closed_ledger_grants_nothing() {
    // mutation: `grantable` ignores `closed` -> 30,000 is granted.
    let open = view(budget(40_000, 0, 1_000), 10_000, 10_000, 10_000);
    assert_eq!(grantable(&open), 30_000);
    assert_eq!(grantable(&LedgerView { closed: true, ..open }), 0);
    // Also before a first claim.
    let fresh = LedgerView::opening(budget(40_000, 0, 1_000));
    assert_eq!(grantable(&LedgerView { closed: true, ..fresh }), 0);
}

#[test]
fn a_closed_tracker_with_no_budget_grants_nothing() {
    // mutation: the no-budget case answered before `closed` -> a tracker
    // refused `Over dep` goes on granting while the chain is read again (D7).
    let refused = LedgerView {
        closed: true,
        ..no_budget(1_000, 44_000, 39_000)
    };
    assert_eq!(grantable(&refused), 0);
    assert!(!tail_due(&no_budget(1_000, 44_000, 39_000)));
}

#[test]
fn a_tracker_with_no_budget_always_grants() {
    // mutation: `grantable` without a budget returns 0.
    assert_eq!(grantable(&no_budget(1_000, 44_000, 39_000)), u64::MAX);
}

/// Serve one reply frame by frame, as a producer does: ask, send, count,
/// and claim at every 1,000 counted. Returns the claims made.
fn stream(v: &mut LedgerView, max_tokens: u64) -> Vec<ClaimPlan> {
    let mut claims = Vec::new();
    for _ in 0..max_tokens {
        if grantable(v) == 0 {
            break;
        }
        v.counted += 1;
        if v.unclaimed() >= 1_000 {
            if let Some(plan) = plan_claim(v, ClaimAt::Threshold) {
                v.claim_started(&plan);
                claims.push(plan);
            }
        }
    }
    claims
}

#[test]
fn the_job_1843_numbers_stop_at_40000_and_claim_600_last() {
    // mutations: the dust rule removed, the cut removed and `claimed` left
    // out of `free` each change a number below.
    // Job 1843 as the node had it when the chain stood at 39,400: every
    // counted token claimed, 4,600 more to come in the reply.
    let b = budget(40_000, 0, 1_000);
    let mut v = view(b, 39_400, 39_400, 39_400);
    let claims = stream(&mut v, 4_600);
    assert_eq!(v.counted, 40_000, "the reply is cut at the cap");
    assert!(claims.is_empty(), "600 unclaimed never reaches the threshold");
    assert_eq!(grantable(&v), 0);
    assert!(tail_due(&v));
    let last = plan_claim(&v, ClaimAt::TurnEnd).expect("the tail is claimed");
    assert_eq!(last, ClaimPlan { delta: 600, amount: 600 });
    v.claim_started(&last);
    assert_eq!(v.claimed, 40_000, "the chain ends on the cap, not over it");
    // The next prompt is refused before any work, and nothing is left to claim.
    assert_eq!(grantable(&v), 0);
    assert_eq!(plan_claim(&v, ClaimAt::Completion), None);
    assert!(!tail_due(&v));

    // The whole session from its first token: 44,000 asked for, 40,000
    // served, and the claims add up to the deposit exactly.
    let mut whole = LedgerView::opening(b);
    let claims = stream(&mut whole, 44_000);
    assert_eq!(whole.counted, 40_000);
    assert_eq!(claims.len(), 40);
    assert_eq!(claims.iter().map(|c| c.amount).sum::<u64>(), 40_000);
    assert_eq!(plan_claim(&whole, ClaimAt::Completion), None);

    // The same session opened from the real record after a restart (the
    // record made Active again): 600 served, and the 600 is not padded.
    let mut bytes = raw(RECORD_1843);
    bytes[12 * 32 + 31] = 0;
    let record = read_record(&bytes, 1843).expect("job 1843's record");
    let GateOpen::Open(from_chain) = gate_decision(&record) else {
        panic!("an Active record with room opens the ledger");
    };
    let mut restarted = LedgerView::opening(from_chain);
    stream(&mut restarted, 4_600);
    assert_eq!(restarted.counted, 600);
    assert_eq!(
        plan_claim(&restarted, ClaimAt::TurnEnd),
        Some(ClaimPlan { delta: 600, amount: 600 })
    );
}

#[test]
fn a_failed_padded_first_claim_gives_back_the_padded_amount() {
    // mutation: `claim_failed` takes back the delta instead of the amount ->
    // `free` is 200 after the failure (850 of padding stay charged).
    let mut v = view(budget(1_200, 0, 1_000), 150, 0, 0);
    let plan = plan_claim(&v, ClaimAt::TurnEnd).expect("a first turn of 150");
    assert_eq!(plan, ClaimPlan { delta: 150, amount: 1_000 });
    v.claim_started(&plan);
    assert_eq!((v.claimed, v.last_checkpoint), (1_000, 150));
    assert_eq!(free(&v), 200, "in flight, the padded claim holds 1,000");
    v.claim_failed(&plan);
    assert_eq!((v.claimed, v.last_checkpoint), (0, 0));
    assert_eq!(free(&v), 1_050, "only the 150 sent are still held");
    // And the retry is a first claim again.
    assert_eq!(plan_claim(&v, ClaimAt::TurnEnd), Some(plan));
}

#[test]
fn a_claim_started_covers_its_delta_and_charges_its_amount() {
    // mutation: `claim_started` adds the delta to `claimed` -> 150, not 1,000.
    let mut v = view(budget(40_000, 0, 1_000), 150, 0, 0);
    v.claim_started(&ClaimPlan { delta: 150, amount: 1_000 });
    assert_eq!((v.last_checkpoint, v.claimed, v.unclaimed()), (150, 1_000, 0));
    // A failure with less on the books than it takes back stops at 0.
    let mut low = view(budget(40_000, 0, 1_000), 100, 100, 100);
    low.claim_failed(&ClaimPlan { delta: 150, amount: 1_000 });
    assert_eq!((low.last_checkpoint, low.claimed), (0, 0));
}

#[test]
fn the_tail_of_a_spent_deposit_is_due_only_with_nothing_reserved() {
    // mutations: the `reserved == 0` condition removed (case 2); the
    // `grantable == 0` condition removed (case 3); the plan not asked (case 4).
    let b = budget(40_000, 0, 1_000);
    // 1. Spent, a turn's last 600 unclaimed, nothing running: due.
    assert!(tail_due(&view(b, 40_000, 39_400, 39_400)));
    // 2. The scoped check's sequence: 39,999 counted and the last token
    // reserved. Nothing more is granted, but that reply is still running.
    let running = LedgerView {
        reserved: 1,
        ..view(b, 39_999, 39_000, 39_000)
    };
    assert_eq!(grantable(&running), 0);
    assert!(!tail_due(&running));
    // 3. Room left: today's timing, the next turn or the completion claims it.
    assert!(!tail_due(&view(b, 39_600, 39_000, 39_000)));
    // 4. Spent with less than a proof unclaimed: nothing to claim.
    assert!(!tail_due(&view(b, 40_000, 39_950, 39_950)));
    // 5. A closed ledger grants nothing, so its tail is due as well.
    let closed = LedgerView {
        closed: true,
        ..view(b, 39_600, 39_000, 39_000)
    };
    assert!(tail_due(&closed));
    // 6. A tracker with no budget is never at zero.
    assert!(!tail_due(&no_budget(1_000, 1_600, 1_000)));
}

#[test]
fn re_anchoring_takes_the_chains_figure_and_the_next_claim_is_the_one_that_fits() {
    // mutation: `re_anchor` leaves `base` as it was -> the plan claims all 4,600.
    // Job 1843 at completion on 8.74.0's numbers: 44,000 counted, the node
    // believes 39,400 claimed plus the refused 1,000 in flight; D7 step 1 has
    // rolled `last_checkpoint` back and closed the ledger.
    let mut b = budget(40_000, 0, 1_000);
    let before = LedgerView {
        closed: true,
        ..view(b, 44_000, 39_400, 40_400)
    };
    assert_eq!(plan_claim(&before, ClaimAt::Completion), None);
    // Step 3: the chain says 39,400; the caller zeroes `claimed`.
    b.re_anchor(39_400);
    let after = LedgerView {
        budget: Some(b),
        claimed: 0,
        ..before
    };
    assert_eq!(
        plan_claim(&after, ClaimAt::Completion),
        Some(ClaimPlan { delta: 4_600, amount: 600 }),
        "the 600 that fitted; the other 4,000 were served and are not claimable"
    );
    assert_eq!(grantable(&after), 0, "re-anchoring does not reopen the ledger");

    // A tracker with no budget gets one from the same re-read.
    let record = read_record(
        &record_with(9, U256::from(600_000u64), U256::from(15_000u64), U256::from(39_400u64), U256::from(1_000u64), 0),
        9,
    )
    .unwrap();
    let GateOpen::Open(fresh) = gate_decision(&record) else {
        panic!("Active with room");
    };
    let given = LedgerView {
        budget: Some(fresh),
        closed: true,
        ..no_budget(1_000, 44_000, 39_400)
    };
    assert_eq!(
        plan_claim(&given, ClaimAt::Completion),
        Some(ClaimPlan { delta: 4_600, amount: 600 })
    );
}
