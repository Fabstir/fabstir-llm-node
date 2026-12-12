// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! The long chat of the KA1 turn tests (and of the `k01` fixtures captured
//! from 8.77.0). Changing anything here invalidates `fixtures/k01/`.

use fabstir_llm_node::job_processor::Message;

pub const SID: &str = "78";
pub const FILLER: &str =
    "The harbour master logs each vessel, its tonnage and its berth before noon. ";

/// A document of about `lines` x 14 tokens, named `name`.
pub fn document(name: &str, lines: usize) -> String {
    let mut text = format!("=== FILE: {name} ===\n");
    for i in 0..lines {
        text.push_str(&format!(
            "Line {i} of {name}: the pilot boards at the outer mark.\n"
        ));
    }
    text.push_str("=== END OF FILE ===");
    text
}

/// 80 stored messages of about 130 tokens each; user messages 0 and 2 carry
/// one document each, in the page's form.
pub fn long_chat() -> Vec<Message> {
    (0..80)
        .map(|i| Message {
            role: if i % 2 == 0 { "user" } else { "assistant" }.to_string(),
            content: match i {
                0 => format!(
                    "{}\nUser question: Question number 0? {}",
                    document("pilots.txt", 12),
                    FILLER.repeat(2)
                ),
                2 => format!(
                    "User: {}\nUser question: Question number 2? {}",
                    document("berths.csv", 12),
                    FILLER.repeat(2)
                ),
                i if i % 2 == 0 => format!("User: Question number {i}? {}", FILLER.repeat(7)),
                _ => format!("Answer number {i}. {}", FILLER.repeat(7)),
            },
            timestamp: None,
        })
        .collect()
}

/// A turn as the page sends it: the whole conversation as a labelled
/// transcript, then the new message. Stored user messages after the first
/// already carry their `User: ` label.
pub fn transcript(chat: &[Message], latest: &str) -> String {
    let mut text = String::new();
    for (i, m) in chat.iter().enumerate() {
        if m.role == "user" {
            if i == 0 {
                text.push_str(&format!("User: {}\n\n", m.content));
            } else {
                text.push_str(&format!("{}\n\n", m.content));
            }
        } else {
            text.push_str(&format!("Assistant: {}\n\n", m.content));
        }
    }
    text.push_str(&format!("User: {latest}"));
    text
}

pub const FIXED_SUMMARY: &str =
    "The user asked numbered questions about the harbour and attached two files.";
