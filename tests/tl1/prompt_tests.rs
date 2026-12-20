// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! TL1.1 (plan 3.1, 2.2): `prompt_levels` over the builder the server calls,
//! per template and host default. Every test holds the environment lock and
//! puts both settings back. Each names the mutation that must turn it red.

use fabstir_llm_node::api::thinking_levels::{prompt_levels, ThinkingLevels};

use super::{env_lock, EnvGuard};

fn names(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

fn levels_under(template: &str, default: Option<&str>) -> ThinkingLevels {
    let _env = EnvGuard::with(Some(template), default);
    prompt_levels().expect("the answer is known")
}

/// The four levels of Qwen4, ChatML and Harmony, `enabled` the same as `medium`.
fn assert_four_levels(got: &ThinkingLevels) {
    assert!(got.supported, "{got:?}");
    assert_eq!(
        got.levels,
        names(&["disabled", "low", "medium", "high"]),
        "{got:?}"
    );
    assert_eq!(
        got.same_as,
        vec![("enabled".to_string(), "medium".to_string())],
        "{got:?}"
    );
}

#[test]
fn qwen4_with_default_low() {
    // mutation: render the no-value probe with Some("medium") in place of None.
    let _lock = env_lock();
    let got = levels_under("qwen4", Some("low"));
    assert_four_levels(&got);
    assert_eq!(got.default.as_deref(), Some("low"));
}

#[test]
fn qwen4_with_no_default_is_medium() {
    // mutation: return None for the default when the host has none.
    let _lock = env_lock();
    let got = levels_under("qwen4", None);
    assert_four_levels(&got);
    assert_eq!(got.default.as_deref(), Some("medium"));
    // An empty setting is unset (docker-compose `${DEFAULT_THINKING_MODE:-}`).
    assert_eq!(levels_under("qwen4", Some("")), got);
}

#[test]
fn chatml_default_xhigh_reports_high() {
    // The UK host's answer before D6, kept as a pin of it. Mutation: the one
    // of `qwen4_with_default_low` (it then says `medium`).
    let _lock = env_lock();
    let got = levels_under("chatml", Some("xhigh"));
    assert_four_levels(&got);
    assert_eq!(got.default.as_deref(), Some("high"));
}

#[test]
fn chatml_default_high_reports_high() {
    // The UK host's answer after D6. Mutation: as above.
    let _lock = env_lock();
    let got = levels_under("chatml", Some("high"));
    assert_four_levels(&got);
    assert_eq!(got.default.as_deref(), Some("high"));
}

#[test]
fn chatml_with_no_default_is_null() {
    // Plan 2.3: no value is a sixth behaviour on such a host. Mutation:
    // hard-code the result of another template.
    let _lock = env_lock();
    let got = levels_under("chatml", None);
    assert_four_levels(&got);
    assert_eq!(got.default, None);
}

#[test]
fn harmony_with_no_default_is_medium() {
    // Mutation: hard-code the result of another template.
    let _lock = env_lock();
    let got = levels_under("harmony", None);
    assert_four_levels(&got);
    assert_eq!(got.default.as_deref(), Some("medium"));
}

#[test]
fn harmony_with_default_high_is_high() {
    // Mutation: hard-code the result of another template.
    let _lock = env_lock();
    let got = levels_under("harmony", Some("high"));
    assert_four_levels(&got);
    assert_eq!(got.default.as_deref(), Some("high"));
}

#[test]
fn default_llama2_and_vicuna_ignore_it() {
    // Mutation: hard-code the result of another template.
    let _lock = env_lock();
    for template in ["default", "llama2", "vicuna"] {
        for default in [None, Some("high")] {
            let got = levels_under(template, default);
            assert_eq!(
                got,
                ThinkingLevels {
                    supported: false,
                    default: None,
                    levels: vec![],
                    same_as: vec![],
                },
                "{template} {default:?}"
            );
        }
    }
}

#[test]
fn a_changed_setting_is_seen() {
    // The cell is not served stale after either setting changes. Mutation: key
    // the cell by the template alone.
    let _lock = env_lock();
    assert_eq!(
        levels_under("qwen4", Some("low")).default.as_deref(),
        Some("low")
    );
    assert_eq!(
        levels_under("qwen4", Some("high")).default.as_deref(),
        Some("high")
    );
    assert_eq!(
        levels_under("chatml", Some("high")).default.as_deref(),
        Some("high")
    );
    assert_eq!(levels_under("chatml", None).default, None);
    assert!(!levels_under("vicuna", None).supported);
    // And back: the answer is the same as the first time.
    assert_eq!(
        levels_under("qwen4", Some("low")).default.as_deref(),
        Some("low")
    );
}
