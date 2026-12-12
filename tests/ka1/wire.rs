// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! KA1.5 (plan D12, D13, D14): what the page is told, the setting, the
//! advert, and the handler's order. Each test names the mutation that must
//! turn it red.

use fabstir_llm_node::api::history_attachments::{
    add_kept_report, kept_view, plan_window, KeptReport, Survey, KEEP_SETTING,
};
use fabstir_llm_node::api::history_compaction::CompactionSettings;
use fabstir_llm_node::api::server::{version_body, ApiServer};
use fabstir_llm_node::inference::vision_prompt::ImageSize;
use fabstir_llm_node::job_processor::Message;
use serde_json::{json, Value};

fn report() -> KeptReport {
    KeptReport {
        documents_kept: vec![[0, 0], [0, 1]],
        documents_dropped: vec![[0, 2]],
        images_kept: vec![[4, 0]],
        images_dropped: vec![],
    }
}

fn usage() -> Value {
    json!({"prompt_tokens": 10, "history_messages_held": 12, "history_messages_used": 6})
}

/// Mutation: an array left out or renamed.
#[test]
fn usage_carries_the_four_arrays_beside_the_counts() {
    let mut u = usage();
    add_kept_report(&mut u, Some((12, 6)), Some(&report()));
    assert_eq!(
        u,
        json!({
            "prompt_tokens": 10, "history_messages_held": 12, "history_messages_used": 6,
            "history_documents_kept": [[0,0],[0,1]],
            "history_documents_dropped": [[0,2]],
            "history_images_kept": [[4,0]],
            "history_images_dropped": []
        })
    );
}

/// Mutation: the arrays always sent.
#[test]
fn no_arrays_when_keeping_does_not_apply() {
    let mut u = usage();
    add_kept_report(&mut u, Some((12, 6)), None);
    assert_eq!(u, usage(), "keeping did not apply to the turn");
    let mut u = usage();
    add_kept_report(&mut u, None, Some(&report()));
    assert_eq!(u, usage(), "the turn carries no history counts");
    // keeping applied and nothing is listed: four empty arrays
    let mut u = usage();
    add_kept_report(&mut u, Some((12, 6)), Some(&KeptReport::default()));
    for key in [
        "history_documents_kept",
        "history_documents_dropped",
        "history_images_kept",
        "history_images_dropped",
    ] {
        assert_eq!(u[key], json!([]), "{key}");
    }
}

fn msg(role: &str, content: &str) -> Message {
    Message {
        role: role.to_string(),
        content: content.to_string(),
        timestamp: None,
    }
}

/// Mutation: a name (or any text) added to the report.
#[test]
fn the_report_holds_numbers_only() {
    let secret = "=== FILE: secret-merger-plan.docx ===\nTOP SECRET TEXT\n=== END OF FILE ===";
    let mut messages = vec![msg("user", &format!("{secret}\nUser question: q"))];
    for i in 0..40 {
        messages.push(msg(
            if i % 2 == 0 { "assistant" } else { "user" },
            &"w".repeat(2_000),
        ));
    }
    let survey = Survey::new(&messages, "User: next");
    let counts: Vec<usize> = survey
        .texts_to_count(&messages, "User: next")
        .iter()
        .map(|t| t.len())
        .collect();
    let costs = survey.costs(&counts, &[]).unwrap();
    let plan = plan_window(
        costs.stored(),
        costs.new_message(),
        costs.attachments.len(),
        0,
        65_536,
    );
    assert!(plan.start > 0);
    let view = kept_view(&survey, &costs, &plan, plan.start, &[]);
    let mut u = usage();
    add_kept_report(&mut u, Some((41, 41 - plan.start)), Some(&view.report));
    let text = u.to_string();
    assert!(!text.contains("secret") && !text.contains("SECRET") && !text.contains("docx"));
    for key in [
        "history_documents_kept",
        "history_documents_dropped",
        "history_images_kept",
        "history_images_dropped",
    ] {
        for entry in u[key].as_array().unwrap() {
            let pair = entry.as_array().unwrap();
            assert_eq!(pair.len(), 2);
            assert!(pair.iter().all(Value::is_u64), "{key}: {entry}");
        }
    }
    assert_eq!(u["history_documents_kept"], json!([[0, 0]]));
}

fn lookup(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
    let pairs: Vec<(String, String)> = pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    move |name: &str| {
        pairs
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.clone())
    }
}

/// Mutation: a typing mistake read as on (or as off).
#[test]
fn the_kill_switch_parses_and_a_typing_mistake_refuses_the_start() {
    assert_eq!(KEEP_SETTING, "SESSION_HISTORY_KEEP_ATTACHMENTS");
    let on = |v: &str| {
        CompactionSettings::from_lookup(lookup(&[
            ("SESSION_HISTORY_COMPACTION", "true"),
            (KEEP_SETTING, v),
        ]))
    };
    assert!(on("true").unwrap().keep_attachments);
    assert!(on("").unwrap().keep_attachments);
    assert!(on("  ").unwrap().keep_attachments);
    assert!(!on("false").unwrap().keep_attachments);
    assert!(!on(" false ").unwrap().keep_attachments);
    for bad in ["no", "0", "False", "off", "yes"] {
        let e = on(bad).expect_err(bad).to_string();
        assert!(e.contains(KEEP_SETTING), "{e}");
    }
    let unset =
        CompactionSettings::from_lookup(lookup(&[("SESSION_HISTORY_COMPACTION", "true")])).unwrap();
    assert!(unset.keep_attachments);
    assert_eq!(
        unset.keep_min_context, 65_536,
        "no setting reaches the minimum"
    );
    let off = CompactionSettings::from_lookup(lookup(&[(KEEP_SETTING, "true")])).unwrap();
    assert!(
        !off.enabled && off.keep_attachments,
        "the switch alone turns nothing on"
    );
}

/// Mutation: a capability from the wrong setting, or the feature missing.
#[test]
fn version_lists_the_feature_and_the_two_capabilities_follow_the_settings() {
    let caps = |enabled: bool, keep: bool, native: bool| {
        let mut server = ApiServer::new_for_test();
        server.set_history_compaction_for_test(CompactionSettings {
            enabled,
            keep_attachments: keep,
            ..CompactionSettings::default()
        });
        if native {
            server.set_native_image_model_for_test(
                "m",
                ImageSize {
                    n_tokens: 64,
                    n_pos: 10,
                },
            );
        }
        let v = version_body(&server);
        assert!(v["features"]
            .as_array()
            .unwrap()
            .contains(&json!("session-history-kept-attachments")));
        (
            v["capabilities"]["sessionHistoryKeptDocuments"].clone(),
            v["capabilities"]["sessionHistoryKeptImages"].clone(),
        )
    };
    assert_eq!(caps(true, true, true), (json!(true), json!(true)));
    assert_eq!(caps(true, true, false), (json!(true), json!(false)));
    assert_eq!(caps(true, false, true), (json!(false), json!(false)));
    assert_eq!(caps(false, true, true), (json!(false), json!(false)));
}

/// Mutation: the block or the report not passed on, or out of order.
#[test]
fn the_encrypted_chat_path_passes_the_kept_block_and_reports() {
    let src = include_str!("../../src/api/server.rs");
    let prod: String = src[..src.find("#[cfg(test)]\nmod tests").unwrap_or(src.len())]
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    let one = |needle: &str| {
        assert_eq!(prod.matches(needle).count(), 1, "{needle}");
        prod.find(needle).unwrap()
    };
    let plan =
        one("WEB_SEARCH_RESERVE_TOKENS}else{0},history_compaction,native_new,client_holds,).await");
    let write = one("server.write_history_summary(pending).await");
    let kept = one("letturn_kept=turn_inputs.kept.clone();");
    let context = one("crate::api::history_compaction::context_with_front(&turn_history,turn_summary.as_deref(),turn_kept.as_ref().and_then(|k|k.block.as_deref())),");
    let report = one("crate::api::history_attachments::add_kept_report(&mutstream_end_msg[\"usage\"],history_view,turn_kept.as_ref().map(|k|&k.report));");
    let summarised = one("crate::api::history_compaction::add_summarised(&mutstream_end_msg[\"usage\"],history_view,history_summarised);");
    assert!(
        plan < write
            && write < kept
            && kept < context
            && context < summarised
            && summarised < report
    );
}
