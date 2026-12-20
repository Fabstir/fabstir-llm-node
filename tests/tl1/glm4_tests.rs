// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! TL1.2 (plan D5, 3.4): one rule decides both halves of a GLM-4 prompt. The
//! prompts, date masked, against the captures taken on the untouched 8.81.0
//! line (TL1.0b). No GLM-4 model is run: these are prompt strings only.
//! And Harmony's six prompts against their captures: a guard against a slip,
//! not a test of the mend (the Harmony arm never reads the argument).

use fabstir_llm_node::api::thinking_levels::{prompt_levels, PROBE_FIRST};
use fabstir_llm_node::inference::chat_template::glm4_thinking_on;
use fabstir_llm_node::utils::context::build_prompt_with_history_window;

use super::{capture, env_lock, masked, EnvGuard};

/// The one-message probe under `thinking`, date masked.
fn prompt(thinking: Option<&str>) -> String {
    masked(&build_prompt_with_history_window(
        &[],
        PROBE_FIRST,
        thinking,
    ))
}

fn names(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

#[test]
fn glm4_with_no_default_equals_the_captures_and_enabled_now_thinks() {
    // mutation: take `enabled` out of `glm4_thinking_on` (the `enabled` case
    // goes red).
    let _lock = env_lock();
    let _env = EnvGuard::with(Some("glm4"), None);
    assert_eq!(prompt(None), capture("glm4_none"));
    assert_eq!(prompt(Some("disabled")), capture("glm4_disabled"));
    for value in ["low", "medium", "high"] {
        assert_eq!(
            prompt(Some(value)),
            capture(&format!("glm4_{value}")),
            "{value}"
        );
    }
    // Was `/think` and a closed think block; now the form `low` already has.
    assert_eq!(prompt(Some("enabled")), capture("glm4_low"));
    assert_ne!(capture("glm4_enabled"), capture("glm4_low"));
}

#[test]
fn glm4_with_default_low_and_no_value_thinks() {
    // mutation: pass the request's value to the formatter again (this case
    // goes red: `/think` and then a closed think block).
    let _lock = env_lock();
    let _env = EnvGuard::with(Some("glm4"), Some("low"));
    assert_eq!(prompt(None), capture("glm4_low"));
}

#[test]
fn glm4_with_an_odd_default_is_off() {
    // mutation: let the injection keep its old rule (anything but `disabled`
    // writes `/think`: this case goes red).
    let _lock = env_lock();
    for odd in ["xhigh", "none", "HIGH"] {
        let _env = EnvGuard::with(Some("glm4"), Some(odd));
        assert_eq!(prompt(None), capture("glm4_none"), "{odd}");
    }
}

#[test]
fn glm4_thinking_on_is_exactly_the_four() {
    for (mode, on) in [
        (None, false),
        (Some("disabled"), false),
        (Some("low"), true),
        (Some("medium"), true),
        (Some("high"), true),
        (Some("enabled"), true),
        (Some("xhigh"), false),
        (Some("none"), false),
        (Some("HIGH"), false),
        (Some(""), false),
    ] {
        assert_eq!(glm4_thinking_on(mode), on, "{mode:?}");
    }
}

#[test]
fn glm4_is_off_and_on() {
    // Through `prompt_levels` (plan TL1.2). Before the mend `enabled` was a
    // third state of its own.
    let _lock = env_lock();
    let _env = EnvGuard::with(Some("glm4"), None);
    let got = prompt_levels().expect("known");
    assert_eq!(got.levels, names(&["disabled", "enabled"]));
    assert_eq!(
        got.same_as,
        vec![
            ("low".to_string(), "enabled".to_string()),
            ("medium".to_string(), "enabled".to_string()),
            ("high".to_string(), "enabled".to_string()),
        ]
    );
    assert_eq!(got.default.as_deref(), Some("disabled"));
}

#[test]
fn glm4_with_default_low_is_on() {
    let _lock = env_lock();
    let _env = EnvGuard::with(Some("glm4"), Some("low"));
    let got = prompt_levels().expect("known");
    assert_eq!(got.levels, names(&["disabled", "enabled"]));
    assert_eq!(got.default.as_deref(), Some("enabled"));
}

#[test]
fn harmony_prompts_equal_the_captures() {
    // A guard against a slip, not a test of the mend.
    let _lock = env_lock();
    let _env = EnvGuard::with(Some("harmony"), None);
    assert_eq!(prompt(None), capture("harmony_none"));
    for value in ["disabled", "low", "medium", "high", "enabled"] {
        assert_eq!(
            prompt(Some(value)),
            capture(&format!("harmony_{value}")),
            "{value}"
        );
    }
}
