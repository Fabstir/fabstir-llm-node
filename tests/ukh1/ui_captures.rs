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
                keep_history: None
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
