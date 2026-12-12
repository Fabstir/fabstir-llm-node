// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! KA1 plan O1: the page's real bytes. `fixtures/page/` holds the nine
//! captures the UI developer made on 12 December 2026 with the page's own
//! code (each file is the prompt string handed to sendPromptStreaming).

use fabstir_llm_node::api::history_attachments::{find_file_blocks, Survey};
use fabstir_llm_node::job_processor::Message;
use fabstir_llm_node::utils::context::extract_latest_user_message;

fn capture(name: &str) -> String {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/ka1/fixtures/page")
        .join(name);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn msg(role: &str, content: &str) -> Message {
    Message {
        role: role.to_string(),
        content: content.to_string(),
        timestamp: None,
    }
}

fn names(content: &str) -> Vec<String> {
    find_file_blocks(content)
        .into_iter()
        .map(|b| b.name)
        .collect()
}

const NOTES: &str = "=== FILE: notes.txt ===\nProject Kestrel notes\nThe access code is 7391-KESTREL.\nReview date: 14 January.\n=== END OF FILE ===";
const BUDGET: &str =
    "=== FILE: budget.csv ===\nitem,cost\nhosting,120\nstorage,45\n=== END OF FILE ===";

/// The new message as the host takes it out of a later prompt, with the
/// stored history the page's transcript shows.
fn new_message(prompt: &str, history: &[Message]) -> String {
    extract_latest_user_message(prompt, history)
}

/// Mutation: the end of a quoted stretch needing text after the `User: `
/// label (the page puts the label on a line of its own), or a marker with a
/// space in front of it read as a marker.
#[test]
fn the_pages_captured_messages_parse() {
    // 1a: the chat's first message, no label
    let first = capture("1a-two-documents-first-message.txt");
    let blocks = find_file_blocks(&first);
    assert_eq!(names(&first), ["notes.txt", "budget.csv"]);
    assert_eq!(blocks[0].text(&first), NOTES);
    assert_eq!(blocks[1].text(&first), BUDGET);

    // 1b: a later message: the new message holds both documents
    let later = capture("1b-two-documents-later-message.txt");
    let history = [
        msg("user", "Hello, I will send two files."),
        msg("assistant", "Ready when you are."),
    ];
    let latest = new_message(&later, &history);
    assert_eq!(
        names(&latest),
        ["notes.txt", "budget.csv"],
        "new message: {latest:?}"
    );
    let survey = Survey::new(&history, &latest);
    assert!(survey.has_documents());
    assert_eq!(survey.blocks(2).len(), 2);
    // and the prompt read whole (a transcript) finds them after the reply
    assert_eq!(names(&later), ["notes.txt", "budget.csv"]);

    // 2: one document and one image: the image line is not a document
    let mixed = capture("2-document-and-image-later-message.txt");
    let history = [
        msg("user", "Hello."),
        msg("assistant", "Hello. How can I help?"),
    ];
    let latest = new_message(&mixed, &history);
    assert_eq!(names(&latest), ["notes.txt"]);
    assert!(latest.contains("[Attached image: photo.png]"));
    let options: serde_json::Value =
        serde_json::from_str(&capture("2-document-and-image-later-message.options.json")).unwrap();
    assert_eq!(options["images"].as_array().unwrap().len(), 1);

    // 3a: after a restart in a live session: text only, then the document again
    assert!(names(&capture("3a-1-first-prompt-after-restart.txt")).is_empty());
    let again = capture("3a-2-next-prompt-documents-sent-again.txt");
    assert_eq!(names(&again), ["notes.txt"]);

    // 4: the page spaces off a document's own marker lines: one document, whole
    let marked = capture("4-document-with-marker-lines.txt");
    let blocks = find_file_blocks(&marked);
    assert_eq!(names(&marked), ["markers.txt"]);
    assert_eq!(
        blocks[0].text(&marked),
        "=== FILE: markers.txt ===\npart one\n === END OF FILE ===\n === FILE: fake.txt ===\npart two\n=== END OF FILE ==="
    );
}

/// Mutation: as above (a document after an `Assistant: ` turn of a whole
/// transcript missed), or a "[Document sent again: ...]" line counted.
#[test]
fn the_restart_transcripts_blocks_are_numbered_as_the_page_counts_them() {
    // After a restart the whole transcript is ONE stored message, index 0;
    // the page counts the FILE blocks of the user turns in text order.
    for (name, expected) in [
        ("3b-first-prompt-of-continued-chat.txt", vec!["notes.txt"]),
        (
            "3c-continued-chat-holding-a-document-twice.txt",
            vec!["notes.txt"],
        ),
        (
            "3a-2-next-prompt-documents-sent-again.txt",
            vec!["notes.txt"],
        ),
        (
            "1b-two-documents-later-message.txt",
            vec!["notes.txt", "budget.csv"],
        ),
    ] {
        let transcript = capture(name);
        let survey = Survey::new(&[msg("user", &transcript)], "User: next");
        let found: Vec<&str> = survey.blocks(0).iter().map(|b| b.name.as_str()).collect();
        assert_eq!(found, expected, "{name}");
    }
    // 3c: the copy sent again is a line of its own, not a block: one ordinal
    let twice = capture("3c-continued-chat-holding-a-document-twice.txt");
    assert!(twice.contains("[Document sent again: notes.txt"));
    assert_eq!(find_file_blocks(&twice).len(), 1);
}
