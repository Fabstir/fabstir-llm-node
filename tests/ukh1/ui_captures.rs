// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! UKH1 U10 (plan D22e, D22i): the Platformless UI's real per-turn prompts,
//! captured by the UI developer on 29 November 2026 at the point the page
//! hands the prompt to the SDK (Qwen3.8-27B, thinking on), run through the
//! node's transcript reading.
//!
//! 1. a follow-up after a finished reply with thinking;
//! 2. a third message, where the second reply had an EMPTY thinking block;
//! 3. a follow-up after a reply stopped while it was still thinking (opening
//!    `<think>`, the thinking that had arrived, no closing tag).
//! 4. the page's context-compaction prompt, and 5. the first chat prompt
//!    after it (plan D22j).

use fabstir_llm_node::job_processor::Message;
use fabstir_llm_node::utils::context::{
    build_prompt_with_history_window, extract_latest_user_message, reconcile_transcript,
    TranscriptTurn,
};

const CAPTURE_1: &str = include_str!("fixtures/ui-captures/1-follow-up-after-a-finished-reply.txt");
const CAPTURE_2: &str =
    include_str!("fixtures/ui-captures/2-third-message-reply-with-empty-think.txt");
const CAPTURE_3: &str =
    include_str!("fixtures/ui-captures/3-follow-up-after-a-reply-stopped-while-thinking.txt");
// 4 and 5 are not captures off the wire: the UI developer produced them on 29 November 2026 with the page's own
// prompt-building code on a sample chat, so the form is exact (the summary line in 5 stands in for the model's
// reply). In 4 the older messages are joined by ONE newline; a chat prompt uses a blank line.
const COMPACTION_PROMPT: &str = include_str!("fixtures/ui-captures/4-compaction-prompt.txt");
const AFTER_COMPACTION: &str =
    include_str!("fixtures/ui-captures/5-first-prompt-after-compaction.txt");

/// The turns of a captured transcript: (is_user, text), in order.
fn turns(capture: &str) -> Vec<(bool, String)> {
    let mut marks: Vec<(usize, bool, usize)> = Vec::new(); // (label start, is_user, text start)
    for (label, is_user) in [("User: ", true), ("Assistant: ", false)] {
        if capture.starts_with(label) {
            marks.push((0, is_user, label.len()));
        }
        let sep = format!("\n\n{label}");
        for (pos, _) in capture.match_indices(&sep) {
            marks.push((pos, is_user, pos + sep.len()));
        }
    }
    marks.sort();
    let mut out = Vec::new();
    for (i, (_, is_user, text_start)) in marks.iter().enumerate() {
        let end = marks.get(i + 1).map_or(capture.len(), |m| m.0);
        out.push((*is_user, capture[*text_start..end].to_string()));
    }
    out
}

fn msg(role: &str, content: &str) -> Message {
    Message {
        role: role.to_string(),
        content: content.to_string(),
        timestamp: None,
    }
}

/// What the node has stored when the capture's LAST message arrives: the
/// first user message bare (turn 1 is sent bare), later ones with the UI's
/// label (as extraction stores them), each reply as it was streamed.
fn stored_before_last(capture: &str) -> (Vec<Message>, String) {
    let t = turns(capture);
    let (last, earlier) = t.split_last().expect("a capture has turns");
    assert!(last.0, "a capture ends with the new user message");
    let mut history = Vec::new();
    for (i, (is_user, text)) in earlier.iter().enumerate() {
        if *is_user {
            let content = if i == 0 {
                text.clone()
            } else {
                format!("User: {text}")
            };
            history.push(msg("user", &content));
        } else {
            history.push(msg("assistant", text));
        }
    }
    (history, format!("User: {}", last.1))
}

#[test]
fn captures_parse_into_the_turns_the_developer_described() {
    let shape = |c: &str| turns(c).iter().map(|(u, _)| *u).collect::<Vec<_>>();
    assert_eq!(shape(CAPTURE_1), [true, false, true]);
    assert_eq!(shape(CAPTURE_2), [true, false, true, false, true]);
    assert_eq!(shape(CAPTURE_3), [true, false, true]);
    // 1: thinking and answer both sent back
    let reply = &turns(CAPTURE_1)[1].1;
    assert!(reply.starts_with("<think>\n") && reply.contains("\n</think>\n\nSunlight's"));
    // 2: the empty thinking block is sent back as it came
    assert!(turns(CAPTURE_2)[3]
        .1
        .starts_with("<think>\n\n</think>\n\nTo calculate"));
    // 3: opening tag, partial thinking, no closing tag
    let cut = &turns(CAPTURE_3)[1].1;
    assert!(cut.starts_with("<think>\nWe need answer user") && !cut.contains("</think>"));
}

#[test]
fn each_capture_reads_as_an_ordinary_turn_with_the_new_message_exact() {
    for (name, capture) in [("1", CAPTURE_1), ("2", CAPTURE_2), ("3", CAPTURE_3)] {
        let (history, new_message) = stored_before_last(capture);
        // with session context reuse on (plan D22i)
        assert_eq!(
            reconcile_transcript(capture, &history),
            Some(TranscriptTurn {
                latest: new_message.clone(),
                keep_history: None,
                aside: false
            }),
            "capture {name}"
        );
        // and on every host, setting on or off (plan D22e)
        assert_eq!(
            extract_latest_user_message(capture, &history),
            new_message,
            "capture {name}"
        );
    }
}

#[test]
fn a_reply_stopped_mid_thought_matches_when_the_node_holds_more_or_less_of_it() {
    let (mut history, new_message) = stored_before_last(CAPTURE_3);
    let page_copy = history[1].content.clone();
    // the node had streamed a few more tokens than the page kept
    history[1].content = format!("{page_copy} the 40th such prime. First");
    let got = reconcile_transcript(CAPTURE_3, &history).expect("read");
    assert_eq!(
        (got.latest.as_str(), got.keep_history),
        (new_message.as_str(), None)
    );
    // the node stored a trailing space the page trimmed
    history[1].content = format!("{page_copy} ");
    let got = reconcile_transcript(CAPTURE_3, &history).expect("read");
    assert_eq!(
        (got.latest.as_str(), got.keep_history),
        (new_message.as_str(), None)
    );
}

#[test]
fn regenerating_and_editing_in_the_captured_chat_cut_the_stored_history() {
    // the node holds the whole of capture 2's chat plus a reply to its last message
    let (mut history, last_message) = stored_before_last(CAPTURE_2);
    history.push(msg("user", &last_message));
    history.push(msg("assistant", "<think>\n\n</think>\n\ndone"));
    assert_eq!(history.len(), 6);
    // regenerate the last reply: the page sends capture 2 again (it stops at that message)
    let got = reconcile_transcript(CAPTURE_2, &history).expect("read");
    assert_eq!(
        (got.latest.as_str(), got.keep_history),
        (last_message.as_str(), Some(4))
    );
    // regenerate the SECOND reply: the page sends capture 1 (it stops at the second message)
    let got = reconcile_transcript(CAPTURE_1, &history).expect("read");
    assert_eq!(
        (got.latest.as_str(), got.keep_history),
        (
            "User: Work out 17 x 23 step by step, then give the result.",
            Some(2)
        )
    );
    // regenerate the FIRST reply: the first message alone
    let first = turns(CAPTURE_2)[0].1.clone();
    let got = reconcile_transcript(&first, &history).expect("read");
    assert_eq!(
        (got.latest.as_str(), got.keep_history),
        (first.as_str(), Some(0))
    );
}

/// What context reuse rests on: the prompt the node builds for one turn is
/// the beginning of the prompt it builds for the next (the previous prompt,
/// then the reply exactly as stored).
#[test]
fn the_prompt_of_each_captured_turn_begins_the_prompt_of_the_next() {
    std::env::set_var("MODEL_CHAT_TEMPLATE", "chatml");
    let t = turns(CAPTURE_2);
    let mut history: Vec<Message> = Vec::new();
    let mut previous: Option<(String, String)> = None; // (prompt, reply)
    let mut i = 0;
    while i < t.len() {
        let user = if i == 0 {
            t[i].1.clone()
        } else {
            format!("User: {}", t[i].1)
        };
        // the transcript the page sends for this turn, read against the store
        let sent = if i == 0 {
            t[0].1.clone()
        } else {
            let end = CAPTURE_2.find(&format!("\n\nUser: {}", t[i].1)).unwrap();
            format!("{}\n\nUser: {}", &CAPTURE_2[..end], t[i].1)
        };
        if i > 0 {
            let read = reconcile_transcript(&sent, &history).expect("read");
            assert_eq!(
                (read.latest.as_str(), read.keep_history),
                (user.as_str(), None)
            );
        }
        let prompt = build_prompt_with_history_window(&history, &user, Some("high"));
        if let Some((before, reply)) = &previous {
            // 8.67.10: with a thinking level set the prompt ends inside the
            // think block it opened, and the reply as stored begins with that
            // same opener (the engine sends it in front of the first token):
            // it is in the prefix once, not twice.
            let opener = fabstir_llm_node::utils::context::THINK_OPENER;
            let reply = if before.ends_with(opener) {
                reply.strip_prefix(opener).unwrap_or(reply)
            } else {
                reply
            };
            assert!(
                prompt.starts_with(&format!("{before}{reply}")),
                "turn {} does not begin with the turn before it and its reply",
                i / 2 + 1
            );
        }
        history.push(msg("user", &user));
        if let Some((_, reply)) = t.get(i + 1) {
            history.push(msg("assistant", reply));
            previous = Some((prompt, reply.clone()));
        }
        i += 2;
    }
    assert_eq!(history.len(), 5);
}

/// The sample chat behind texts 4 and 5, as the node stores it: five
/// exchanges, the first user message bare, later ones with the UI's label.
fn inertia_chat(exchanges: usize) -> Vec<Message> {
    let turns = [
        ("What is inertia?", "Inertia is an object's resistance to a change in its motion. It depends only on mass."),
        ("Give me an everyday example.", "In a braking car your body keeps moving forward until the seatbelt stops it."),
        ("Then what is the difference between inertia and momentum?", "Inertia is a property (mass only). Momentum is a quantity, p = m × v, with a direction."),
        ("Can something have inertia but no momentum?", "Yes: a parked car has mass, so it has inertia, but with v = 0 its momentum is zero."),
        ("And the reverse?", "No. Anything with momentum has mass, so it has inertia."),
    ];
    let mut history = Vec::new();
    for (i, (user, reply)) in turns.iter().take(exchanges).enumerate() {
        let user = if i == 0 {
            user.to_string()
        } else {
            format!("User: {user}")
        };
        history.push(msg("user", &user));
        history.push(msg("assistant", reply));
    }
    history
}

#[test]
fn the_compaction_prompt_is_an_aside_whenever_it_arrives() {
    // after the fifth reply has finished, or while it is still in progress
    for exchanges in [5, 4] {
        let got = reconcile_transcript(COMPACTION_PROMPT, &inertia_chat(exchanges)).expect("read");
        assert!(
            got.aside,
            "{exchanges} exchanges stored: not a turn of the chat"
        );
        assert_eq!(
            got.keep_history, None,
            "{exchanges} exchanges stored: nothing is cut"
        );
        assert_eq!(got.latest, COMPACTION_PROMPT, "it is answered whole");
    }
}

#[test]
fn a_second_compaction_with_a_previous_summary_is_an_aside_too() {
    // built from the developer's description: [Previous summary] and the old
    // summary come before the messages (here the next two exchanges)
    let prompt = format!(
        "{}\n\n[Previous summary]\nThe user asked about inertia and an everyday example.\n\nUser: Then what is the difference between inertia and momentum?\nAssistant: Inertia is a property (mass only). Momentum is a quantity, p = m × v, with a direction.\nUser: Can something have inertia but no momentum?\nAssistant: Yes: a parked car has mass, so it has inertia, but with v = 0 its momentum is zero.",
        COMPACTION_PROMPT.lines().next().unwrap()
    );
    let got = reconcile_transcript(&prompt, &inertia_chat(5)).expect("read");
    assert!(got.aside && got.keep_history.is_none());
}

#[test]
fn the_first_prompt_after_compaction_is_an_ordinary_turn() {
    let new_message = "User: How does a seatbelt reduce the force on me?";
    assert_eq!(
        reconcile_transcript(AFTER_COMPACTION, &inertia_chat(5)),
        Some(TranscriptTurn {
            latest: new_message.to_string(),
            keep_history: None, // the node keeps its own, fuller history
            aside: false
        })
    );
    // and on a host without context reuse the new message is found as well
    assert_eq!(
        extract_latest_user_message(AFTER_COMPACTION, &inertia_chat(5)),
        new_message
    );
    // with [Instructions] and [Response style] blocks in front, as the page adds them
    let with_blocks =
        format!("[Instructions]\nBe brief.\n\n[Response style]\nPlain.\n\n{AFTER_COMPACTION}");
    let got = reconcile_transcript(&with_blocks, &inertia_chat(5)).expect("read");
    assert_eq!(
        (got.latest.as_str(), got.keep_history, got.aside),
        (new_message, None, false)
    );
}

#[test]
fn going_back_inside_a_compacted_chat_cuts_after_the_last_reply_still_sent() {
    // regenerate the fifth reply: the compacted transcript stops at its question
    let end = AFTER_COMPACTION
        .find("\n\nAssistant: No. Anything")
        .unwrap();
    let regenerate = &AFTER_COMPACTION[..end];
    assert!(regenerate.ends_with("User: And the reverse?"));
    let got = reconcile_transcript(regenerate, &inertia_chat(5)).expect("read");
    assert_eq!(
        (got.latest.as_str(), got.keep_history, got.aside),
        ("User: And the reverse?", Some(8), false)
    );
}
