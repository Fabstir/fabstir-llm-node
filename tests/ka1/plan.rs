// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! KA1.1 (plan D1, D5, D6, D7, D10, D11, D12): the window rule with
//! attachments, the kept view and the report. Fixed cases were worked out on
//! the model `temp/ka1/window-rule-model.py`; the two property tests use its
//! generator (documents sent again, the same document twice in one message
//! and in the new message, the web search reserve switching on and off).
//! Each test names the mutation that must turn it red.

use fabstir_llm_node::api::history_attachments::{
    keeping_applies, kept_view, plan_window, release_order, released_report, summary_inputs,
    ImageInfo, MessageCost, Survey, WindowPlan, DROPPED_LINE_MAX_TOKENS, KEEP_MIN_CONTEXT_TOKENS,
    KEPT_LABEL_TOKENS,
};
use fabstir_llm_node::api::history_compaction::{summary_reserve, CompactionSettings};
use fabstir_llm_node::job_processor::Message;
use fabstir_llm_node::utils::context::stable_history_start;
use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};
use std::collections::{BTreeMap, BTreeSet};

const F: usize = 128;
const N_CTX: usize = 65_536;
const B: usize = N_CTX - N_CTX / 8;

fn u(own: usize, atts: &[(usize, usize)]) -> MessageCost {
    MessageCost {
        user: true,
        own,
        atts: atts.to_vec(),
    }
}

fn a(own: usize) -> MessageCost {
    MessageCost {
        user: false,
        own,
        atts: Vec::new(),
    }
}

/// `k` conversation messages of `size` after a user message: assistant first.
fn conversation(k: usize, size: usize) -> Vec<MessageCost> {
    (0..k)
        .map(|i| if i % 2 == 0 { a(size) } else { u(size, &[]) })
        .collect()
}

fn ids(history: &[MessageCost], new: &MessageCost) -> usize {
    history
        .iter()
        .chain(std::iter::once(new))
        .flat_map(|m| m.atts.iter().map(|(a, _)| a + 1))
        .max()
        .unwrap_or(0)
}

fn plan(history: &[MessageCost], new: &MessageCost, extra: usize, n_ctx: usize) -> WindowPlan {
    plan_window(history, new, ids(history, new), extra, n_ctx)
}

fn cost(t: usize) -> usize {
    t + 8
}

fn next_user(history: &[MessageCost], from: usize) -> usize {
    (from..history.len())
        .find(|i| history[*i].user)
        .unwrap_or(history.len())
}

/// The model's `in_view`: what the prompt holds for a render start, and the
/// kept attachments.
fn in_view(
    history: &[MessageCost],
    new: &MessageCost,
    plan: &WindowPlan,
    render_from: usize,
) -> (usize, Vec<usize>) {
    let mut tokens = BTreeMap::new();
    for m in history.iter().chain(std::iter::once(new)) {
        for (a, t) in &m.atts {
            tokens.insert(*a, *t);
        }
    }
    let kept: Vec<usize> = plan
        .order()
        .into_iter()
        .filter(|a| {
            tokens.contains_key(a) && !plan.dropped[*a] && plan.positions[*a].0 < render_from
        })
        .collect();
    let total = F
        + cost(new.full() + plan.extra)
        + history[render_from..]
            .iter()
            .map(|m| cost(m.full()))
            .sum::<usize>()
        + kept.iter().map(|a| tokens[a]).sum::<usize>();
    (total, kept)
}

/// Mutation: the minimum window ignored, the switch ignored, or the default
/// minimum not 65,536 (a setter-free server would keep at 8,192).
#[test]
fn keeping_needs_compaction_the_switch_and_a_65536_window() {
    assert!(keeping_applies(true, true, 65_536, KEEP_MIN_CONTEXT_TOKENS));
    assert!(keeping_applies(
        true,
        true,
        131_072,
        KEEP_MIN_CONTEXT_TOKENS
    ));
    assert!(!keeping_applies(
        false,
        true,
        131_072,
        KEEP_MIN_CONTEXT_TOKENS
    ));
    assert!(!keeping_applies(
        true,
        false,
        131_072,
        KEEP_MIN_CONTEXT_TOKENS
    ));
    assert!(!keeping_applies(
        true,
        true,
        65_535,
        KEEP_MIN_CONTEXT_TOKENS
    ));
    assert!(!keeping_applies(true, true, 8_192, KEEP_MIN_CONTEXT_TOKENS));
    assert!(
        keeping_applies(true, true, 8_192, 8_192),
        "the test setter's minimum"
    );
    assert_eq!(KEEP_MIN_CONTEXT_TOKENS, 65_536);
    let default = CompactionSettings::default();
    assert!(
        default.keep_attachments,
        "on by default where summarising is on"
    );
    assert_eq!(default.keep_min_context, 65_536);
}

/// Mutation: the gate removed (a large document in a chat that fits would
/// be dropped by the cap).
#[test]
fn a_chat_that_fits_keeps_everything_in_place() {
    let history = vec![u(100, &[(0, 45_000)]), a(500), u(500, &[])];
    let new = u(50, &[]);
    let plan = plan(&history, &new, 3_000, N_CTX);
    assert_eq!(plan.start, 0);
    assert_eq!(plan.dropped, [false]);
    assert_eq!(plan.extra, 3_000);
}

fn pick(rng: &mut StdRng, from: &[usize]) -> usize {
    from[rng.gen_range(0..from.len())]
}

/// Random chats without attachments.
fn plain_chat(rng: &mut StdRng, n_ctx: usize) -> (Vec<MessageCost>, MessageCost) {
    let budget = n_ctx - n_ctx / 8;
    let history = (0..rng.gen_range(0..80))
        .map(|i| {
            let own = {
                let d = pick(rng, &[6, 20, 60, 200]);
                rng.gen_range(5..budget / d)
            };
            if i % 2 == 0 {
                u(own, &[])
            } else {
                a(own)
            }
        })
        .collect();
    let new = u(rng.gen_range(5..budget / 20), &[]);
    (history, new)
}

/// Mutation: the label allowance (or any extra) added inside `plan_window`.
#[test]
fn without_attachments_the_rule_is_stable_history_start() {
    let mut rng = StdRng::seed_from_u64(78);
    for _ in 0..20_000 {
        let n_ctx = [8_192, 65_536, 131_072, 262_144][rng.gen_range(0..4)];
        let (history, new) = plain_chat(&mut rng, n_ctx);
        let extra = rng.gen_range(0..6_000);
        let costs: Vec<(bool, usize)> = history.iter().map(|m| (m.user, m.own)).collect();
        let today = stable_history_start(&costs, new.own + extra, n_ctx);
        let planned = plan(&history, &new, extra, n_ctx);
        assert_eq!(planned.start, today, "n_ctx {n_ctx}, extra {extra}");
        assert!(planned.dropped.is_empty());
    }
}

/// Mutation: documents counted in their message as well as in `D`.
#[test]
fn documents_stay_and_the_conversation_leaves() {
    let mut history = vec![u(100, &[(0, 12_000)])];
    history.extend(conversation(46, 1_000));
    let plan = plan(&history, &u(50, &[]), 0, N_CTX);
    assert_eq!(plan.dropped, [false], "the document stays");
    assert_eq!(plan.start, 24, "the model's start");
}

/// Mutation: the step taken from `B`, not `B_c`.
#[test]
fn the_conversation_is_windowed_against_what_the_documents_leave() {
    let mut history = vec![u(100, &[(0, 20_000)])];
    history.extend(conversation(40, 1_000));
    let plan = plan(&history, &u(50, &[]), 0, N_CTX);
    assert_eq!(plan.start, 20, "the model's start (30 with a step from B)");
    assert_eq!(plan.dropped, [false]);
}

/// Mutation: any sliding of the start.
#[test]
fn the_start_does_not_move_between_steps() {
    let mut history = vec![u(100, &[(0, 20_000)])];
    history.extend(conversation(20, 1_000));
    let mut starts = Vec::new();
    for _ in 0..30 {
        starts.push(plan(&history, &u(50, &[]), 0, N_CTX).start);
        history.push(u(1_000, &[]));
        history.push(a(1_000));
    }
    let expected: Vec<usize> = [0; 9]
        .into_iter()
        .chain([20; 9])
        .chain([39; 9])
        .chain([57; 3])
        .collect();
    assert_eq!(starts, expected);
}

/// The model's generator: one chat of random turns; for each turn the
/// stored messages, the new one and the `extra` of that turn.
struct Generated {
    n_ctx: usize,
    turns: Vec<(Vec<MessageCost>, MessageCost, usize)>,
}

fn generate(rng: &mut StdRng) -> Generated {
    let n_ctx = [65_536, 131_072, 262_144][rng.gen_range(0..3)];
    let budget = n_ctx - n_ctx / 8;
    let base = summary_reserve(n_ctx) + KEPT_LABEL_TOKENS;
    let mut history: Vec<MessageCost> = Vec::new();
    let mut sizes: Vec<usize> = Vec::new();
    let mut turns = Vec::new();
    for _ in 0..rng.gen_range(3..=60) {
        let extra = base + [0, 0, 4_096][rng.gen_range(0..3)];
        let mut atts = Vec::new();
        if rng.gen_bool(0.25) {
            for _ in 0..rng.gen_range(1..=5) {
                // sent again, also twice in one message
                let id = if !sizes.is_empty() && rng.gen_bool(0.4) {
                    rng.gen_range(0..sizes.len())
                } else {
                    let d = pick(rng, &[2, 4, 8, 20]);
                    sizes.push(rng.gen_range(50..=budget / d));
                    sizes.len() - 1
                };
                atts.push((id, sizes[id]));
            }
        }
        let new = u(
            {
                let d = pick(rng, &[6, 20, 60, 200]);
                rng.gen_range(5..=budget / d)
            },
            &atts,
        );
        turns.push((history.clone(), new.clone(), extra));
        history.push(new);
        history.push(a({
            let d = pick(rng, &[10, 40, 200]);
            rng.gen_range(5..=budget / d)
        }));
    }
    Generated { n_ctx, turns }
}

/// Mutation: copies that are not the position not charged (the fault the
/// model's first generator hid).
#[test]
fn the_prompt_never_passes_the_budget() {
    let mut rng = StdRng::seed_from_u64(7);
    let (mut runs, mut over, mut quiet) = (0, 0, 0);
    for _ in 0..3_000 {
        let chat = generate(&mut rng);
        let budget = chat.n_ctx - chat.n_ctx / 8;
        let mut covers = 0;
        let mut last: Option<(usize, Vec<usize>, Vec<bool>)> = None;
        for (history, new, extra) in &chat.turns {
            let plan = plan(history, new, *extra, chat.n_ctx);
            // HC1's choice of render start: a stored summary that covers it
            let render_from = if plan.start == 0 {
                0
            } else if covers >= plan.start {
                next_user(history, covers)
            } else {
                covers = plan.start;
                plan.start
            };
            let (total, kept) = in_view(history, new, &plan, render_from);
            runs += 1;
            if F + cost(new.full() + extra + DROPPED_LINE_MAX_TOKENS) <= budget && total > budget {
                over += 1;
            }
            // the dropped set is the oldest run of the order
            let order = plan.order();
            let dropped: Vec<usize> = order.iter().copied().filter(|a| plan.dropped[*a]).collect();
            assert_eq!(dropped, order[..dropped.len()], "dropped is the oldest run");
            // a dropped attachment is never rendered
            for m in history[render_from..].iter().chain(std::iter::once(new)) {
                assert!(
                    m.atts.iter().all(|(a, _)| !plan.dropped[*a]),
                    "a dropped attachment is rendered"
                );
            }
            if let Some((rf, k, d)) = &last {
                if new.atts.is_empty() && *rf == render_from && *d == plan.dropped && *k != kept {
                    quiet += 1;
                }
            }
            last = Some((render_from, kept, plan.dropped.clone()));
        }
    }
    assert!(runs > 50_000, "{runs} turns");
    assert_eq!(over, 0, "{over} of {runs} turns over the budget");
    assert_eq!(quiet, 0, "the kept list changed while nothing else did");
}

/// Mutation: as above, as a fixed case: a message carrying one document
/// twice is charged for the second copy.
#[test]
fn the_same_document_twice_in_one_message_is_charged_for_each_copy_but_one() {
    let mut history = vec![u(100, &[(0, 15_000), (0, 15_000)])];
    history.extend(conversation(30, 1_000));
    let new = u(50, &[]);
    let plan = plan(&history, &new, 0, N_CTX);
    assert_eq!(plan.start, 8, "the model's start (0 when the copy is free)");
    let (total, kept) = in_view(&history, &new, &plan, plan.start);
    assert_eq!(kept, [0]);
    assert!(total <= B, "{total} > {B}");
}

/// Mutation: the newest dropped first, or the cap ignored.
#[test]
fn past_the_cap_the_oldest_go_first() {
    let history = vec![
        u(50, &[(0, 15_000), (1, 15_000)]),
        a(50),
        u(50, &[(2, 15_000)]),
        a(50),
        u(50, &[(3, 15_000)]),
        a(50),
    ];
    let plan = plan(&history, &u(50, &[]), 0, N_CTX);
    assert_eq!(plan.dropped, [true, true, false, false]);
    assert_eq!(plan.extra, DROPPED_LINE_MAX_TOKENS);
}

/// Mutation: step 4 removed (a dropped document's message stays in view).
#[test]
fn a_dropped_attachment_takes_its_message_out_of_the_window() {
    let history = vec![
        u(50, &[(0, 30_000)]),
        a(50),
        u(50, &[(1, 30_000)]),
        a(50),
        u(50, &[]),
        a(50),
    ];
    let plan = plan(&history, &u(50, &[]), 0, N_CTX);
    assert_eq!(plan.dropped, [true, false]);
    assert_eq!(plan.start, 2);
}

/// Mutation: the position taken as the first occurrence.
#[test]
fn a_document_sent_again_is_the_newest_and_is_counted_once() {
    let history = vec![
        u(50, &[(0, 25_000)]),
        a(50),
        u(50, &[(1, 25_000)]),
        a(50),
        u(50, &[(0, 25_000)]),
        a(50),
    ];
    let plan = plan(&history, &u(50, &[]), 0, N_CTX);
    assert_eq!(plan.positions[0], (4, 0));
    assert_eq!(
        plan.dropped,
        [false, true],
        "the document sent again is the newest"
    );
    assert_eq!(plan.start, 4);
}

/// Mutation: the new message's attachments dropped like any other.
#[test]
fn the_new_messages_attachments_are_never_dropped() {
    let history = vec![u(50, &[(0, 10_000)]), a(50)];
    let new = u(50, &[(1, 50_000)]);
    let plan = plan(&history, &new, 0, N_CTX);
    assert_eq!(plan.dropped, [true, false]);
    assert_eq!(plan.start, 2);
}

/// Mutation: the second condition of step 2 removed.
#[test]
fn a_very_large_new_message_drops_attachments_before_the_turn_fails() {
    let history = vec![u(50, &[(0, 20_000)]), a(50)];
    let new = u(40_000, &[]);
    let plan = plan(&history, &new, 0, N_CTX);
    assert_eq!(plan.dropped, [true]);
    assert_eq!(plan.start, 2);
}

/// Mutation: the second pass (with the line's 700) removed.
#[test]
fn the_line_for_dropped_attachments_has_its_room_when_anything_is_dropped() {
    let history = vec![u(50, &[(0, 1_000)]), a(50), u(50, &[(1, 20_000)]), a(50)];
    let new = u(37_000, &[]);
    let plan = plan(&history, &new, 0, N_CTX);
    assert_eq!(plan.extra, DROPPED_LINE_MAX_TOKENS);
    assert_eq!(
        plan.dropped,
        [true, true],
        "decided again with the line's room"
    );
}

fn msg(role: &str, content: &str) -> Message {
    Message {
        role: role.to_string(),
        content: content.to_string(),
        timestamp: None,
    }
}

fn doc(name: &str, bytes: usize) -> String {
    format!(
        "=== FILE: {name} ===\n{}\n=== END OF FILE ===",
        "x".repeat(bytes)
    )
}

/// Survey, costs (one token a byte) and plan of a chat.
fn surveyed(
    messages: &[Message],
    latest: &str,
    images: &[Vec<ImageInfo>],
    extra: usize,
) -> (
    Survey,
    fabstir_llm_node::api::history_attachments::ChatCosts,
    WindowPlan,
) {
    let survey = Survey::new(messages, latest);
    let counts: Vec<usize> = survey
        .texts_to_count(messages, latest)
        .iter()
        .map(|t| t.len())
        .collect();
    let costs = survey.costs(&counts, images).expect("one count a text");
    let plan = plan_window(
        costs.stored(),
        costs.new_message(),
        costs.attachments.len(),
        extra,
        N_CTX,
    );
    (survey, costs, plan)
}

fn talk(k: usize) -> Vec<Message> {
    (0..k)
        .map(|i| {
            if i % 2 == 0 {
                msg("assistant", &"r".repeat(2_000))
            } else {
                msg("user", &"q".repeat(2_000))
            }
        })
        .collect()
}

/// Mutation: kept taken from the start, not the render start.
#[test]
fn kept_is_live_and_before_the_window() {
    // one step drops messages 0 and 1 (the long reply): the start is 2
    let mut messages = vec![
        msg("user", &format!("{}\nUser question: a", doc("one", 5_000))),
        msg("assistant", &"r".repeat(24_000)),
        msg("user", "User: short"),
        msg("assistant", "short"),
        msg(
            "user",
            &format!("User: {}\nUser question: b", doc("two", 5_000)),
        ),
    ];
    messages.extend(talk(15));
    let (survey, costs, plan) = surveyed(&messages, "User: next", &[], 0);
    assert_eq!(plan.start, 2);
    assert_eq!(plan.dropped, [false, false]);
    // a stored summary covers more: the window renders from message 6
    let view = kept_view(&survey, &costs, &plan, 6, &[]);
    assert_eq!(
        view.documents,
        [0, 1],
        "both live documents before the render start"
    );
    assert_eq!(view.report.documents_kept, [[0, 0], [4, 0]]);
    let at_start = kept_view(&survey, &costs, &plan, plan.start, &[]);
    assert_eq!(at_start.documents, [0]);
    assert_eq!(at_start.report.documents_kept, [[0, 0]]);
}

/// Mutation: only the newest occurrence reported.
#[test]
fn every_attachment_before_the_window_is_reported_once() {
    let one = doc("one", 5_000);
    let mut messages = vec![msg("user", &format!("{one}\n{one}\nUser question: a"))];
    messages.extend(talk(1));
    messages.push(msg("user", &format!("User: {one}\nUser question: again")));
    messages.extend(talk(45));
    let (survey, costs, plan) = surveyed(&messages, "User: next", &[], 0);
    assert!(plan.start > 2, "start {}", plan.start);
    let view = kept_view(&survey, &costs, &plan, plan.start, &[]);
    assert_eq!(view.documents, [0], "kept once");
    assert_eq!(view.report.documents_kept, [[0, 0], [0, 1], [2, 0]]);
    assert!(view.report.documents_dropped.is_empty());
}

fn held(tokens: usize) -> ImageInfo {
    ImageInfo { held: true, tokens }
}

fn released(tokens: usize) -> ImageInfo {
    ImageInfo {
        held: false,
        tokens,
    }
}

/// Mutation: a released image listed kept, or a held one not kept.
#[test]
fn a_held_image_is_kept_and_a_released_one_is_reported_dropped() {
    let mut messages = vec![msg("user", "look"), msg("assistant", "seen")];
    messages.push(msg("user", "User: and this"));
    messages.extend(talk(45));
    let mut images = vec![
        vec![held(2_048), held(2_048)],
        vec![],
        vec![released(2_048)],
    ];
    images.resize(messages.len() + 1, Vec::new());
    let (survey, costs, plan) = surveyed(&messages, "User: next", &images, 0);
    assert!(plan.start > 2);
    let view = kept_view(&survey, &costs, &plan, plan.start, &images);
    assert_eq!(view.images, [(0, 0), (0, 1)]);
    assert_eq!(view.report.images_kept, [[0, 0], [0, 1]]);
    assert_eq!(view.report.images_dropped, [[2, 0]]);
    assert_eq!(view.dropped_images, 1, "counted in the line");
    assert_eq!(view.tokens, 4_096);
}

/// Mutation: a released image's tokens left out of its message.
#[test]
fn a_released_images_tokens_stay_with_its_message() {
    let messages = vec![msg("user", "abcd"), msg("assistant", "ok")];
    let images = vec![vec![released(300), held(200)]];
    let survey = Survey::new(&messages, "x");
    let costs = survey.costs(&[4, 2, 1], &images).unwrap();
    assert_eq!(costs.messages[0].own, 4 + 300);
    assert_eq!(
        costs.messages[0].atts.len(),
        1,
        "only the held image is an attachment"
    );
    assert_eq!(costs.messages[0].full(), 4 + 300 + 200);
}

/// Mutation: the old order (oldest first whatever is kept), or a message in
/// the window released.
#[test]
fn the_release_order_is_not_kept_first_then_kept_never_the_window() {
    let kept: BTreeSet<usize> = [0, 4].into_iter().collect();
    assert_eq!(release_order(&[0, 2, 4, 6, 9], &kept, 8), [2, 6, 0, 4]);
    assert_eq!(release_order(&[9, 10], &kept, 8), Vec::<usize>::new());
}

/// Review L1. Mutation: the released images of a chat with nothing to keep
/// left unlisted (or the window's listed).
#[test]
fn with_nothing_to_keep_the_released_images_before_the_window_are_listed_dropped() {
    let images = vec![
        vec![released(300), released(300)],
        vec![],
        vec![released(200)],
        vec![],
        vec![released(100)],
    ];
    let report = released_report(&images, 4);
    assert_eq!(report.images_dropped, [[0, 0], [0, 1], [2, 0]]);
    assert!(report.images_kept.is_empty() && report.documents_kept.is_empty());
    assert!(released_report(&[], 0).images_dropped.is_empty());
}

/// Review L3. Mutation: the writer's counts taken from `own` (released
/// images' tokens included), or the dropped document's cost left out.
#[test]
fn the_writers_counts_are_the_text_and_the_dropped_documents() {
    let old = doc("old", 30_000);
    let live = doc("live", 2_000);
    let mut messages = vec![
        msg("user", &format!("{old}\nUser question: a")),
        msg("assistant", "ok"),
    ];
    messages.push(msg("user", &format!("User: {live}\nUser question: b")));
    messages.extend(talk(3));
    messages.push(msg(
        "user",
        &format!("User: {}\nUser question: c", doc("new", 30_000)),
    ));
    messages.extend(talk(5));
    let mut images = vec![vec![released(5_000)]];
    images.resize(messages.len() + 1, Vec::new());
    let (survey, costs, plan) = surveyed(&messages, "User: next", &images, 0);
    assert!(
        plan.dropped[0] && !plan.dropped[1],
        "the oldest document dropped, the next live"
    );
    let (out, counts, stand_ins) = summary_inputs(&survey, &costs, &plan, &messages, 0, 3);
    assert!(stand_ins);
    assert!(out[0].content.contains(&old), "dropped: in full");
    assert!(out[2].content.contains("[Attached document \"live\"]"));
    assert_eq!(
        counts[0],
        costs.text_tokens[0] + costs.tokens[0],
        "text plus the dropped document"
    );
    assert_eq!(
        counts[0],
        out[0].content.len() - old.len() + "[Attached document \"old\"]".len() + old.len() + 8
    );
    assert_eq!(
        counts[2], costs.text_tokens[2],
        "a live document is not counted"
    );
}
