// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! NV2 (plan section 6, NV2 "Pure"): the engine's model-free half of a
//! prompt with images: keys, positions, groups, the reuse plan over keys,
//! the cut position and the decode calls. Each test names the mutation that
//! must turn it red.

use fabstir_llm_node::inference::session_reuse::{
    common_prefix_len_of, plan_reuse, prefill_segments, turn_boundaries, ReusePlan,
};
use fabstir_llm_node::inference::vision_prompt::{
    check_marker_count, check_prompt_fits, clean_cut, cut_position, decode_steps,
    group_from_chunks, kept_context_is_consistent, plan_reuse_keys, pos_max_after_cut,
    snapshot_boundaries, ChunkInfo, DecodeStep, GroupChunks, ImageSize, LayoutPart, PositionMap,
    PromptKey, PromptLayout,
};

// Token ids of the simulated vocabulary.
const IM: i32 = 9; // <|im_start|>
const USER: i32 = 1;
const ASST: i32 = 2;
const VS: i32 = 100; // <|vision_start|>
const VE: i32 = 101; // <|vision_end|>

fn text(ids: &[i32]) -> Vec<PromptKey> {
    ids.iter().map(|&t| PromptKey::Text(t)).collect()
}

/// An image group as mtmd returns it for the Qwen-VL projector: text
/// `<|vision_start|>`, the image (`cells` tokens over `n_pos` positions),
/// text `<|vision_end|>`.
fn chunks(cells: usize, n_pos: usize) -> GroupChunks {
    group_from_chunks(&[
        ChunkInfo::Text(vec![VS]),
        ChunkInfo::Image {
            n_tokens: cells,
            n_pos,
        },
        ChunkInfo::Text(vec![VE]),
    ])
    .expect("text, image, text")
}

fn image(key: u8, cells: usize, n_pos: usize) -> LayoutPart {
    LayoutPart::Image {
        key: [key; 32],
        chunks: chunks(cells, n_pos),
    }
}

/// user turn with one image then "5 6", then the assistant header.
fn image_turn(key: u8) -> Vec<LayoutPart> {
    vec![
        LayoutPart::Text(vec![IM, USER]),
        image(key, 12, 4),
        LayoutPart::Text(vec![5, 6, IM, ASST]),
    ]
}

// ---- generic plan_reuse ----

/// Every `plan_reuse` case of `session_reuse.rs`'s tests: (kept, snapshots,
/// prompt, expected).
fn existing_cases() -> Vec<(Vec<i32>, Vec<usize>, Vec<i32>, ReusePlan)> {
    use ReusePlan::*;
    let k6 = vec![1, 2, 3, 4, 5, 6];
    let k8 = vec![1, 2, 3, 4, 5, 6, 7, 8];
    let r = |snapshot_index, from| Restore {
        snapshot_index,
        from,
    };
    let mut cases = vec![
        (
            vec![1, 2, 3],
            vec![],
            vec![1, 2, 3, 4, 5],
            Continue { from: 3 },
        ),
        (
            vec![1, 2, 3],
            vec![],
            vec![1, 2, 3, 4],
            Continue { from: 3 },
        ),
        (vec![1, 2, 3], vec![], vec![1, 2, 3], Truncate { from: 2 }),
        (vec![1, 2, 3], vec![], vec![1, 2], Truncate { from: 1 }),
        (vec![], vec![], vec![1, 2], Fresh),
        (
            vec![1, 2, 3],
            vec![],
            vec![1, 2, 9, 4],
            Truncate { from: 2 },
        ),
        (k6.clone(), vec![2, 4], vec![1, 2, 3, 4, 9, 9], r(1, 4)),
        (
            k6.clone(),
            vec![4],
            vec![1, 2, 3, 9, 9, 9],
            Truncate { from: 3 },
        ),
        (k6.clone(), vec![2, 4], vec![1, 2, 3, 9, 9, 9], r(0, 2)),
        (k6.clone(), vec![4], vec![1, 2, 3, 4], Truncate { from: 3 }),
        (k6.clone(), vec![2, 4], vec![1, 2, 3, 4], r(0, 2)),
        (
            vec![1, 2, 3],
            vec![0],
            vec![1, 2, 9, 9],
            Truncate { from: 2 },
        ),
        (vec![1, 2, 3], vec![0], vec![9, 9], Fresh),
        (
            k6.clone(),
            vec![],
            vec![1, 2, 3, 9, 9],
            Truncate { from: 3 },
        ),
        (k6.clone(), vec![], vec![1, 2, 3], Truncate { from: 2 }),
        (vec![1, 2, 3], vec![], vec![9, 2, 3, 4], Fresh),
        (vec![1, 2, 3], vec![], vec![1], Fresh),
        (vec![1, 2, 3], vec![2], vec![], Fresh),
        (k6.clone(), vec![2], vec![1, 2, 3, 4, 9], r(0, 2)),
        (
            k8.clone(),
            vec![2, 4, 6],
            vec![1, 2, 3, 4, 5, 6, 9, 9],
            r(2, 6),
        ),
        (k8.clone(), vec![3], vec![1, 2, 3, 4, 5], r(0, 3)),
        (
            vec![9, 1, 50, 9, 2, 60, 61],
            vec![3],
            vec![9, 1, 50, 9, 2, 60, 61, 9, 1, 51, 9, 2],
            Continue { from: 7 },
        ),
    ];
    // D22k: an edit right after a full read
    let prompt = vec![
        9, 1, 50, 51, 9, 2, 60, 61, 9, 1, 52, 53, 9, 2, 62, 63, 9, 1, 54, 55, 9, 2,
    ];
    let mut kept = prompt.clone();
    kept.extend([64, 65]);
    let snaps = vec![4, 12, 20];
    cases.push((kept.clone(), snaps.clone(), prompt.clone(), r(2, 20)));
    let mut edited = prompt[..18].to_vec();
    edited.extend([99, 55, 9, 2]);
    cases.push((kept.clone(), snaps.clone(), edited, r(1, 12)));
    let mut edited = prompt[..10].to_vec();
    edited.extend([98, 9, 2]);
    cases.push((kept, snaps, edited, r(0, 4)));
    cases
}

#[test]
fn plan_reuse_is_generic_and_text_only_plans_are_unchanged() {
    // mutation: the generic form behaves differently for i32 (e.g. Restore
    // demoted to a plain cut in plan_reuse_keys)
    for (kept, snaps, prompt, want) in existing_cases() {
        assert_eq!(
            plan_reuse(&kept, &snaps, &prompt),
            want,
            "i32 {kept:?} {prompt:?}"
        );
        let (kk, pk) = (text(&kept), text(&prompt));
        assert_eq!(
            plan_reuse(&kk, &snaps, &pk),
            want,
            "keys {kept:?} {prompt:?}"
        );
        assert_eq!(
            plan_reuse_keys(&kk, &[], &snaps, &pk, &[]),
            want,
            "plan_reuse_keys {kept:?} {prompt:?}"
        );
    }
}

#[test]
fn text_only_prompts_read_exactly_as_before() {
    // mutation: the text batches of decode_steps differ from the loop before
    // NV2 (another chunking, or not starting at the range start)
    for len in 1..40usize {
        for from in 0..len {
            for bs in [1usize, 2, 3, 7, 16, 64] {
                let mut legacy = Vec::new();
                let mut processed = from;
                while processed < len {
                    let end = (processed + bs).min(len);
                    legacy.push(DecodeStep::Text(processed..end));
                    processed = end;
                }
                assert_eq!(decode_steps(from..len, &[], bs).unwrap(), legacy);
            }
        }
    }
    let ids: Vec<i32> = (0..50).map(|i| (i * 7) % 13).collect();
    let layout = PromptLayout::text_only(&ids);
    assert!(layout.map.is_identity());
    assert_eq!(layout.cells(), 50);
    assert_eq!(layout.map.end(), 50);
    for i in 0..50 {
        assert_eq!(layout.map.pos(i), i as i32);
        assert_eq!(layout.text_token(i), Some(ids[i]));
    }
    // built from one text part: the same keys and map
    let built = PromptLayout::build(&[LayoutPart::Text(ids.clone())]).unwrap();
    assert_eq!(built.keys, layout.keys);
    assert_eq!(built.map, layout.map);
    // snapshots exactly where turn_boundaries put them
    let prompt = [9, 1, 50, 9, 2, 60, 9, 1, 51, 9, 2];
    assert_eq!(
        snapshot_boundaries(&text(&prompt), 9, &[], 3),
        turn_boundaries(&prompt, 9, 3)
    );
}

// ---- positions ----

#[test]
fn key_to_position_map_with_simulated_chunks() {
    // mutation: the running position advances by the image's cell count
    let g = chunks(12, 4);
    assert_eq!(
        g.size(),
        ImageSize {
            n_tokens: 14,
            n_pos: 6
        }
    );
    let layout = PromptLayout::build(&[
        LayoutPart::Text(vec![IM, USER, 3]),
        image(7, 12, 4),
        LayoutPart::Text(vec![4, 5, IM, ASST]),
    ])
    .unwrap();
    // keys: 3 text, vision_start, 12 image cells, vision_end, 4 text
    assert_eq!(layout.cells(), 3 + 14 + 4);
    let grp = &layout.groups[0];
    assert_eq!((grp.first, grp.last, grp.cells.clone()), (3, 16, 4..16));
    assert_eq!(layout.map.pos(3), 3, "vision_start");
    for i in 4..16 {
        assert_eq!(layout.map.pos(i), 4, "every image cell at pos_0");
        assert_eq!(layout.keys[i], PromptKey::Image([7; 32], (i - 4) as u32));
    }
    assert_eq!(layout.map.pos(16), 8, "vision_end after n_pos positions");
    assert_eq!(layout.map.pos(17), 9);
    assert_eq!(layout.map.end(), 13, "next generated token");
    assert_eq!(layout.map.last_pos(), 12);
    // a cut at the first text key after the image lands on its position
    assert_eq!(cut_position(&layout.map, 17), 9);
    assert_eq!(pos_max_after_cut(&layout.map, 17), 8);
    // what eval_chunks must return for the group: the position after it
    assert_eq!(layout.map.pos(grp.last) + 1, 9);
    // generated tokens continue at running positions
    let mut map = layout.map.clone();
    map.push_running(2);
    assert_eq!(
        (map.len(), map.pos(21), map.pos(22), map.end()),
        (23, 13, 14, 15)
    );
}

#[test]
fn cells_and_positions_are_counted_apart() {
    // mutation: positions used for the context limit
    let layout = PromptLayout::build(&[
        LayoutPart::Text(vec![IM, USER]),
        image(1, 100, 10),
        LayoutPart::Text(vec![IM, ASST]),
    ])
    .unwrap();
    assert_eq!(layout.cells(), 2 + 102 + 2);
    assert_eq!(layout.map.end(), 2 + 12 + 2);
    assert_eq!(layout.image_cells(), 102);
    // 50 positions would fit 16; 106 cells do not
    let err = check_prompt_fits(&layout, 50).unwrap_err().to_string();
    assert!(err.contains("106 tokens"), "{err}");
    assert!(check_prompt_fits(&layout, 106).is_err());
    assert!(check_prompt_fits(&layout, 107).is_ok());
    // the text form keeps the message of the code before NV2
    let t = PromptLayout::text_only(&[1, 2, 3]);
    assert_eq!(
        check_prompt_fits(&t, 3).unwrap_err().to_string(),
        "Prompt (3 tokens) exceeds context window (3 tokens) by 0 tokens"
    );
}

#[test]
fn a_cut_lands_on_the_snapshots_position_not_its_index() {
    // mutation: the cut uses the key index
    let mut parts = image_turn(1);
    parts.extend([LayoutPart::Text(vec![70, 71, IM, USER, 8, IM, ASST])]);
    let layout = PromptLayout::build(&parts).unwrap();
    // reply starts (IM ASST) after the image
    let snaps = snapshot_boundaries(&layout.keys, IM, &layout.groups, 3);
    let last = *snaps.last().unwrap();
    assert!(last > layout.groups[0].last);
    // the image took 14 cells but 6 positions: 8 fewer positions than keys
    assert_eq!(cut_position(&layout.map, last), last as u32 - 8);
    assert_ne!(cut_position(&layout.map, last), last as u32);
    assert_eq!(pos_max_after_cut(&layout.map, last), last as i32 - 9);
    // text only: position and index agree
    let t = PromptLayout::text_only(&[IM, USER, 5, IM, ASST]);
    assert_eq!(cut_position(&t.map, 3), 3);
    assert_eq!(pos_max_after_cut(&t.map, 3), 2);
    assert_eq!(pos_max_after_cut(&t.map, 0), -1);
}

#[test]
fn kept_check_uses_the_last_position() {
    // mutation: key count used (keys - 1)
    let layout = PromptLayout::build(&image_turn(1)).unwrap();
    let last_pos = layout.map.last_pos();
    assert_ne!(last_pos, layout.cells() as i32 - 1);
    assert!(kept_context_is_consistent(last_pos, &layout.map));
    assert!(!kept_context_is_consistent(
        layout.cells() as i32 - 1,
        &layout.map
    ));
    // a kept context: prompt plus 3 generated tokens
    let mut map = layout.map.clone();
    map.push_running(3);
    assert!(kept_context_is_consistent(last_pos + 3, &map));
    assert!(!kept_context_is_consistent(last_pos + 2, &map));
    // text only: the check before NV2 (len - 1)
    let t = PositionMap::identity(10);
    assert!(kept_context_is_consistent(9, &t));
    assert!(!kept_context_is_consistent(10, &t));
    assert!(kept_context_is_consistent(-1, &PositionMap::identity(0)));
}

// ---- groups and cuts ----

#[test]
fn clean_cut_moves_into_group_start() {
    // mutation: clean_cut removed (returns `from`)
    let layout = PromptLayout::build(&image_turn(1)).unwrap();
    let g = layout.groups[0].clone();
    assert_eq!((g.first, g.last), (2, 15));
    assert_eq!(clean_cut(&layout.groups, g.first), g.first);
    for from in g.first + 1..=g.last {
        assert_eq!(clean_cut(&layout.groups, from), g.first, "from {from}");
    }
    assert_eq!(clean_cut(&layout.groups, g.last + 1), g.last + 1);
    assert_eq!(clean_cut(&layout.groups, 1), 1);
    // a decode range never starts or ends inside a group
    assert!(decode_steps(g.first + 1..layout.cells(), &layout.groups, 8).is_err());
    assert!(decode_steps(0..g.last, &layout.groups, 8).is_err());
}

#[test]
fn divergence_inside_an_image_falls_back_to_the_snapshot_before_it() {
    // mutation: clean_cut removed (a plain cut lands inside the image)
    let mut first_turn = vec![LayoutPart::Text(vec![IM, ASST, 40, IM, USER])];
    first_turn.push(image(1, 12, 4));
    first_turn.push(LayoutPart::Text(vec![5, 6, IM, ASST]));
    let kept_layout = PromptLayout::build(&first_turn).unwrap();
    let mut kept = kept_layout.keys.clone();
    kept.extend(text(&[80, 81]));
    // the same text, another image at the same place
    let mut other = first_turn.clone();
    other[1] = image(2, 12, 4);
    let prompt = PromptLayout::build(&other).unwrap();
    let g = &prompt.groups[0];
    assert_eq!(common_prefix_len_of(&kept, &prompt.keys), g.cells.start);
    // with a snapshot before the image: restore it
    assert_eq!(
        plan_reuse_keys(
            &kept,
            &kept_layout.groups,
            &[0, 3],
            &prompt.keys,
            &prompt.groups
        ),
        ReusePlan::Restore {
            snapshot_index: 1,
            from: 3
        }
    );
    // without one: cut at the group's first key, never inside it
    assert_eq!(
        plan_reuse_keys(
            &kept,
            &kept_layout.groups,
            &[],
            &prompt.keys,
            &prompt.groups
        ),
        ReusePlan::Truncate { from: g.first }
    );
    // an image at the very start of the prompt: nothing to keep
    let a = PromptLayout::build(&[image(1, 4, 2), LayoutPart::Text(vec![IM, ASST])]).unwrap();
    let b = PromptLayout::build(&[image(2, 4, 2), LayoutPart::Text(vec![IM, ASST])]).unwrap();
    assert_eq!(
        plan_reuse_keys(&a.keys, &a.groups, &[], &b.keys, &b.groups),
        ReusePlan::Fresh
    );
}

#[test]
fn no_snapshot_inside_an_image() {
    // mutation: boundaries inside a group accepted
    let layout = PromptLayout::build(&[
        LayoutPart::Text(vec![IM, USER]),
        image(1, 6, 3),
        LayoutPart::Text(vec![IM, 5, IM, ASST]),
    ])
    .unwrap();
    let g = &layout.groups[0];
    // a marker that is the group's own vision_end token: its boundary falls
    // at the group's last key, inside the group
    let raw = turn_boundaries(&layout.keys, PromptKey::Text(VE), 3);
    assert_eq!(raw, vec![g.last]);
    assert!(snapshot_boundaries(&layout.keys, VE, &layout.groups, 3).is_empty());
    // the real marker: reply starts after the image only
    let snaps = snapshot_boundaries(&layout.keys, IM, &layout.groups, 3);
    assert!(!snaps.is_empty());
    for s in &snaps {
        assert!(*s <= g.first || *s > g.last, "{s} inside {g:?}");
    }
    // and the prefill ranges built from them take each image whole
    let (_, ranges) = prefill_segments(0, &snaps, layout.cells());
    for r in ranges {
        let steps = decode_steps(r, &layout.groups, 4).unwrap();
        assert!(steps
            .iter()
            .all(|s| matches!(s, DecodeStep::Text(_) | DecodeStep::Group(0))));
    }
}

#[test]
fn restore_to_a_snapshot_after_an_image() {
    // a plan_reuse case: the image turn, a reply, then an edit of the NEXT
    // user message restores the reply-start snapshot after the image
    let mut turn1 = image_turn(1);
    let l1 = PromptLayout::build(&turn1).unwrap();
    let reply = [80, 81, 82];
    let mut kept = l1.keys.clone();
    kept.extend(text(&reply));
    let mut kept_map = l1.map.clone();
    kept_map.push_running(reply.len());
    let snap = l1.cells() - 2; // the assistant header after the image
    assert_eq!(l1.keys[snap], PromptKey::Text(IM));
    // turn 2 as sent, then the edit of turn 2
    let mut tail = vec![IM, ASST];
    tail.extend(reply);
    turn1.pop();
    turn1.push(LayoutPart::Text(vec![5, 6]));
    let mut edited = turn1.clone();
    let mut t = tail.clone();
    t.extend([IM, USER, 99, IM, ASST]);
    edited.push(LayoutPart::Text(t));
    let prompt = PromptLayout::build(&edited).unwrap();
    // a snapshot at the reply start, and a later one past the divergence
    let plan = plan_reuse_keys(
        &kept,
        &l1.groups,
        &[snap, snap + 6],
        &prompt.keys,
        &prompt.groups,
    );
    // the continuation diverges only after the reply: Continue, the next
    // user turn decoded from there
    assert_eq!(plan, ReusePlan::Continue { from: kept.len() });
    // an edit of the reply's turn: back to the reply start after the image
    let mut regen = turn1.clone();
    regen.push(LayoutPart::Text(vec![IM, ASST]));
    let regen = PromptLayout::build(&regen).unwrap();
    assert_eq!(
        plan_reuse_keys(&kept, &l1.groups, &[snap], &regen.keys, &regen.groups),
        ReusePlan::Restore {
            snapshot_index: 0,
            from: snap
        }
    );
    // the cut goes to the snapshot's position, 8 below its index
    assert_eq!(cut_position(&kept_map, snap), snap as u32 - 8);
    assert_eq!(regen.map.pos(snap), kept_map.pos(snap));
}

#[test]
fn two_different_images_differ_at_their_first_cell() {
    // mutation: image cells keyed without the image key
    let a = PromptLayout::build(&image_turn(1)).unwrap();
    let b = PromptLayout::build(&image_turn(2)).unwrap();
    assert_eq!(a.cells(), b.cells());
    let g = &a.groups[0];
    assert_eq!(common_prefix_len_of(&a.keys, &b.keys), g.cells.start);
    // the same image again: equal throughout
    let c = PromptLayout::build(&image_turn(1)).unwrap();
    assert_eq!(a.keys, c.keys);
    // Debug never prints an image key
    let shown = format!("{:?}", a.keys[g.cells.start]);
    assert_eq!(shown, "Image(cell 0)");
    assert!(!format!("{:?}", a.keys).contains("[1, 1"));
}

#[test]
fn group_chunks_must_be_text_image_text() {
    // mutation: any chunk list accepted
    let img = ChunkInfo::Image {
        n_tokens: 4,
        n_pos: 2,
    };
    let t = |v: &[i32]| ChunkInfo::Text(v.to_vec());
    assert!(group_from_chunks(&[t(&[VS]), img.clone(), t(&[VE])]).is_ok());
    for bad in [
        vec![img.clone()],
        vec![t(&[VS]), img.clone()],
        vec![img.clone(), t(&[VE])],
        vec![t(&[]), img.clone(), t(&[VE])],
        vec![t(&[VS]), img.clone(), t(&[VE]), t(&[5])],
        vec![t(&[VS]), img.clone(), img.clone(), t(&[VE])],
        vec![t(&[VS]), ChunkInfo::Other, t(&[VE])],
        vec![
            t(&[VS]),
            ChunkInfo::Image {
                n_tokens: 0,
                n_pos: 0,
            },
            t(&[VE]),
        ],
    ] {
        assert!(group_from_chunks(&bad).is_err(), "{bad:?}");
    }
    // a prompt with images must end with text
    assert!(PromptLayout::build(&[LayoutPart::Text(vec![1]), image(1, 4, 2)]).is_err());
}

#[test]
fn decode_steps_take_each_image_whole() {
    // mutation: an image split across batches or decoded as text
    let layout = PromptLayout::build(&[
        LayoutPart::Text(vec![1, 2, 3, 4, 5]),
        image(1, 6, 3),
        image(2, 6, 3),
        LayoutPart::Text(vec![6, 7, 8]),
    ])
    .unwrap();
    let steps = decode_steps(0..layout.cells(), &layout.groups, 2).unwrap();
    assert_eq!(
        steps,
        vec![
            DecodeStep::Text(0..2),
            DecodeStep::Text(2..4),
            DecodeStep::Text(4..5),
            DecodeStep::Group(0),
            DecodeStep::Group(1),
            DecodeStep::Text(21..23),
            DecodeStep::Text(23..24),
        ]
    );
    // two adjacent images, each at its own start position
    assert_eq!(
        layout.map.pos(layout.groups[1].first),
        layout.map.pos(layout.groups[0].last) + 1
    );
}

#[test]
fn marker_count_mismatch_is_an_error() {
    // mutation: the check accepts any count (or fewer images than markers)
    let m = "<__m__>";
    assert!(check_marker_count("no marker", m, 0).is_ok());
    assert!(check_marker_count("a<__m__>b<__m__>", m, 2).is_ok());
    assert!(check_marker_count("a<__m__>b<__m__>", m, 1).is_err());
    assert!(check_marker_count("a<__m__>b", m, 2).is_err());
    assert!(check_marker_count("a<__m__>b", m, 0).is_err());
    assert!(check_marker_count("text", m, 1).is_err());
}
