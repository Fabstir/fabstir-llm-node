// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! KA1.3 (plan D14): money, proofs, privacy. Source scans.

/// The code lines of a source text: comments dropped.
fn code(src: &str) -> Vec<&str> {
    src.lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect()
}

/// Mutation: a log macro, or a billing or proof name, put in the module.
#[test]
fn the_new_module_names_no_billing_or_proof_type_and_logs_nothing() {
    let src = include_str!("../../src/api/history_attachments.rs");
    let lines = code(src);
    assert!(lines.len() > 300, "the module was read");
    for needle in [
        "info!",
        "warn!",
        "debug!",
        "error!",
        "trace!",
        "tracing",
        "println!",
        "eprintln!",
        "log::",
        "track_tokens",
        "checkpoint",
        "Checkpoint",
        "proof",
        "Proof",
        "billing",
        "settle",
        "Settle",
        "sha2",
        "Sha256",
        "digest",
        "hash",
    ] {
        let hits: Vec<&&str> = lines.iter().filter(|l| l.contains(needle)).collect();
        assert!(hits.is_empty(), "{needle}: {hits:?}");
    }
}

/// Mutation: a `[KA1]` log line written by hand in the planner (it could
/// carry a name), or a billing or proof call added to it.
#[test]
fn the_turn_planner_calls_no_billing_or_proof_function_and_its_ka1_log_lines_come_from_log_line() {
    let src = include_str!("../../src/api/server.rs");
    let start = src.find("pub async fn session_turn_marked(").unwrap();
    let end = src.find("pub async fn write_history_summary(").unwrap();
    assert!(start < end);
    let body = &src[start..end];
    for needle in [
        "track_tokens",
        "set_prompt_content",
        "append_response",
        "track_conversation_message",
    ] {
        assert!(!body.contains(needle), "{needle}");
    }
    for line in body.lines().filter(|l| l.contains("[KA1]")) {
        assert!(line.contains("log_line("), "{line}");
    }
    assert_eq!(
        body.matches("kept.log_line()").count(),
        1,
        "the one KA1 log line"
    );
    // nothing of a kept turn but its log line is logged
    for line in code(body)
        .iter()
        .filter(|l| l.contains("info!(") || l.contains("warn!("))
    {
        assert!(
            !line.contains("block") && !line.contains("survey"),
            "{line}"
        );
    }
}
