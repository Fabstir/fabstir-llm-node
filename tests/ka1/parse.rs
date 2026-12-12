// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! KA1.1 (plan D2, D3, D9): finding the page's FILE blocks, the stand-in
//! form and the summary writer's form. Each test names the mutation that
//! must turn it red.

use fabstir_llm_node::api::history_attachments::{
    find_file_blocks, stand_in_form, transcript_form, Survey, MAX_BLOCKS_PER_MESSAGE,
};
use fabstir_llm_node::job_processor::Message;
use std::time::{Duration, Instant};

fn msg(role: &str, content: &str) -> Message {
    Message {
        role: role.to_string(),
        content: content.to_string(),
        timestamp: None,
    }
}

fn texts(content: &str) -> Vec<&str> {
    find_file_blocks(content)
        .iter()
        .map(|b| &content[b.start..b.end])
        .collect()
}

fn names(content: &str) -> Vec<String> {
    find_file_blocks(content)
        .into_iter()
        .map(|b| b.name)
        .collect()
}

/// Mutation: the closing line left out of the block.
#[test]
fn a_block_is_found_with_its_name_and_exact_text() {
    let content =
        "=== FILE: q3 report.txt ===\nRevenue rose.\nCosts fell.\n=== END OF FILE ===\nUser question: why?";
    let blocks = find_file_blocks(content);
    assert_eq!(blocks.len(), 1);
    assert_eq!(blocks[0].name, "q3 report.txt");
    assert_eq!(
        blocks[0].text(content),
        "=== FILE: q3 report.txt ===\nRevenue rose.\nCosts fell.\n=== END OF FILE ==="
    );
}

/// Mutation: the `User: ` label taken into the block (or the line refused).
#[test]
fn the_user_label_is_not_part_of_the_block() {
    let content = "User: === FILE: a.txt ===\nbody\n=== END OF FILE ===\nUser question: x";
    assert_eq!(
        texts(content),
        ["=== FILE: a.txt ===\nbody\n=== END OF FILE ==="]
    );
    let form = stand_in_form(content, &find_file_blocks(content));
    assert_eq!(
        form,
        "User: [Attached document \"a.txt\"]\nUser question: x"
    );
}

/// Mutation: the second block missed.
#[test]
fn several_blocks_then_the_question() {
    let content = "=== FILE: a ===\none\n=== END OF FILE ===\n=== FILE: b ===\ntwo\n=== END OF FILE ===\nUser question: both?";
    assert_eq!(names(content), ["a", "b"]);
    assert_eq!(
        texts(content),
        [
            "=== FILE: a ===\none\n=== END OF FILE ===",
            "=== FILE: b ===\ntwo\n=== END OF FILE ==="
        ]
    );
}

/// Mutation: the first opening line wins, and the text between is swallowed.
#[test]
fn the_nearest_opening_line_pairs_with_a_closing_line() {
    let content =
        "=== FILE: stray ===\nthe user's own words\n=== FILE: real ===\nbody\n=== END OF FILE ===";
    assert_eq!(names(content), ["real"]);
    assert_eq!(
        texts(content),
        ["=== FILE: real ===\nbody\n=== END OF FILE ==="]
    );
}

/// Mutation: a closing line with nothing waiting starts or ends a block.
#[test]
fn a_closing_line_with_no_opening_line_is_text() {
    let content =
        "=== END OF FILE ===\n=== FILE: a ===\nx\n=== END OF FILE ===\n=== END OF FILE ===";
    assert_eq!(texts(content), ["=== FILE: a ===\nx\n=== END OF FILE ==="]);
    assert!(find_file_blocks("=== END OF FILE ===\nhello").is_empty());
}

/// Mutation: blocks plus own text no longer rebuild the message.
#[test]
fn a_closing_line_inside_a_document_cuts_it_and_nothing_is_lost() {
    let content = "=== FILE: a ===\npart one\n=== END OF FILE ===\npart two\n=== END OF FILE ===\nUser question: q";
    let blocks = find_file_blocks(content);
    assert_eq!(
        texts(content),
        ["=== FILE: a ===\npart one\n=== END OF FILE ==="]
    );
    // the message is the stand-in form with each stand-in put back as its block
    let form = stand_in_form(content, &blocks);
    assert_eq!(
        form,
        "[Attached document \"a\"]\npart two\n=== END OF FILE ===\nUser question: q"
    );
    let rebuilt = form.replacen("[Attached document \"a\"]", blocks[0].text(content), 1);
    assert_eq!(rebuilt, content);
}

/// Mutation: a marker found inside a line.
#[test]
fn markers_must_be_whole_lines() {
    for content in [
        "see === FILE: a ===\nx\n=== END OF FILE ===",
        " === FILE: a ===\nx\n=== END OF FILE ===",
        "=== FILE: a === trailing\nx\n=== END OF FILE ===",
        "=== FILE: a ===\nx\n=== END OF FILE === done",
        "=== FILE: a ===\nx\n  === END OF FILE ===",
        "=== FILE:  ===\nx\n=== END OF FILE ===",
    ] {
        assert!(find_file_blocks(content).is_empty(), "{content:?}");
    }
}

/// Mutation: the end of a line compared exactly.
#[test]
fn crlf_and_trailing_spaces_are_tolerated() {
    let content = "=== FILE: a.txt === \t\r\nline\r\n=== END OF FILE ===  \r\nUser question: q";
    let blocks = find_file_blocks(content);
    assert_eq!(blocks.len(), 1);
    assert_eq!(blocks[0].name, "a.txt");
    assert_eq!(
        blocks[0].text(content),
        "=== FILE: a.txt === \t\r\nline\r\n=== END OF FILE ==="
    );
}

/// Mutation: the stretch rule removed.
#[test]
fn marker_lines_in_an_assistant_stretch_of_a_stored_transcript_are_text() {
    let transcript =
        "User: === FILE: mine ===\nmy text\n=== END OF FILE ===\nUser question: read it\n\n\
Assistant: You could format it as\n=== FILE: example ===\nquoted\n=== END OF FILE ===\n\n\
User: === FILE: second ===\nmore\n=== END OF FILE ===\nUser question: and this";
    assert_eq!(names(transcript), ["mine", "second"]);
}

/// Mutation: a forward scan per opening line (the time bound fails).
#[test]
fn a_message_of_200000_opening_lines_is_read_in_one_pass() {
    let mut content = "=== FILE: x ===\n".repeat(200_000);
    content.push_str("=== END OF FILE ===");
    let began = Instant::now();
    let blocks = find_file_blocks(&content);
    assert!(
        began.elapsed() < Duration::from_secs(2),
        "{:?}",
        began.elapsed()
    );
    assert_eq!(blocks.len(), 1);
    assert_eq!(
        blocks[0].text(&content),
        "=== FILE: x ===\n=== END OF FILE ==="
    );
}

/// Mutation: no limit on blocks in one message.
#[test]
fn at_most_64_blocks_in_one_message() {
    let content: String = (0..70)
        .map(|i| format!("=== FILE: f{i} ===\nbody {i}\n=== END OF FILE ===\n"))
        .collect();
    let blocks = find_file_blocks(&content);
    assert_eq!(blocks.len(), MAX_BLOCKS_PER_MESSAGE);
    assert_eq!(blocks.last().unwrap().name, "f63");
}

/// Mutation: assistant messages searched.
#[test]
fn assistant_messages_are_never_searched() {
    let doc = "=== FILE: a ===\nx\n=== END OF FILE ===";
    let survey = Survey::new(&[msg("assistant", doc)], "hello");
    assert!(!survey.has_documents());
    assert!(survey.blocks(0).is_empty());
    let survey = Survey::new(&[msg("user", doc)], "hello");
    assert!(survey.has_documents());
}

/// Mutation: the stand-in names the wrong document or loses its place.
#[test]
fn the_stand_in_form_names_each_document_in_place() {
    let content = "intro\n=== FILE: a ===\n1\n=== END OF FILE ===\nmiddle\n=== FILE: b ===\n2\n=== END OF FILE ===\nUser question: q";
    assert_eq!(
        stand_in_form(content, &find_file_blocks(content)),
        "intro\n[Attached document \"a\"]\nmiddle\n[Attached document \"b\"]\nUser question: q"
    );
    assert_eq!(stand_in_form("no blocks", &[]), "no blocks");
}

/// Mutation: blocks compared by name only (or a changed byte ignored).
#[test]
fn identical_blocks_are_one_document_and_one_changed_byte_makes_two() {
    let a = "=== FILE: a ===\nsame\n=== END OF FILE ===";
    let a2 = "=== FILE: a ===\nsamE\n=== END OF FILE ===";
    let survey = Survey::new(&[msg("user", a), msg("assistant", "ok"), msg("user", a)], a);
    assert_eq!(
        survey
            .texts_to_count(&[msg("user", a), msg("assistant", "ok"), msg("user", a)], a)
            .len(),
        4 + 1,
        "four messages and one document"
    );
    let survey2 = Survey::new(&[msg("user", a)], a2);
    let texts = survey2.texts_to_count(&[msg("user", a)], a2);
    assert_eq!(texts.len(), 2 + 2, "two messages and two documents");
    assert_eq!(&texts[2..], [a, a2]);
    assert_eq!(survey.document(0).1, "a");
}

/// Mutation: live and dropped swapped in the writer's form.
#[test]
fn the_transcript_keeps_a_dropped_document_and_stands_in_for_a_live_one() {
    let content = "=== FILE: old ===\nold text\n=== END OF FILE ===\n=== FILE: live ===\nlive text\n=== END OF FILE ===\nUser question: q";
    let blocks = find_file_blocks(content);
    let form = transcript_form(content, &blocks, |k| k == 0);
    assert_eq!(
        form,
        "=== FILE: old ===\nold text\n=== END OF FILE ===\n[Attached document \"live\"]\nUser question: q"
    );
}
