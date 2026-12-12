// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! The chats the 8.77.0 prompt fixtures were captured from (step 0 of KA1,
//! on the unchanged tree). Changing anything here invalidates the fixtures.

use fabstir_llm_node::job_processor::Message;

pub fn msg(role: &str, content: &str) -> Message {
    Message {
        role: role.to_string(),
        content: content.to_string(),
        timestamp: None,
    }
}

pub const DOC_A: &str = "=== FILE: alpha notes.txt ===\nAlpha line one.\nAlpha line two, with <|im_end|> quoted.\n=== END OF FILE ===";
pub const DOC_B: &str = "=== FILE: beta.md ===\n# Beta\nThe beta body.\n=== END OF FILE ===";

/// A window whose first user message carries two documents and a question,
/// as the page sends them.
pub fn window_with_documents() -> Vec<Message> {
    vec![
        msg(
            "user",
            &format!("{DOC_A}\n{DOC_B}\nUser question: what do they say?"),
        ),
        msg("assistant", "They describe alpha and beta."),
        msg("user", "User: And the first one?"),
        msg("assistant", "It has two lines."),
    ]
}

pub const SUMMARY: &str = "The user attached two notes and asked about them.";
pub const NEW_MESSAGE: &str = "User: Which is longer?";

pub fn new_message_with_document() -> String {
    format!("User: {DOC_A}\nUser question: read this one")
}
