// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! TL1.1 (plan 3.1, 3.3): `classify`, `prompt_levels_with` over invented
//! renderers, and `thinking_json`. Pure: no setting is read. Each test names
//! the mutation that must turn it red.

use std::cell::Cell;

use fabstir_llm_node::api::thinking_levels::{
    classify, prompt_levels_with, thinking_json, ThinkingLevels, VALUES,
};
use fabstir_llm_node::job_processor::Message;
use serde_json::{json, Value};

fn names(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
    list.iter()
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .collect()
}

#[test]
fn all_the_same_is_not_supported() {
    // mutation: report classes although there is one.
    let got = classify(&[7, 7, 7, 7, 7], &7);
    assert_eq!(
        got,
        ThinkingLevels {
            supported: false,
            default: None,
            levels: vec![],
            same_as: vec![],
        }
    );
    // Not supported even when no value differs from all of them.
    assert!(!classify(&[7, 7, 7, 7, 7], &9).supported);
}

#[test]
fn all_different_is_five_levels_enabled_last() {
    // A guard of the plain case (no mutation of plan section 7 is named here;
    // the naming rule's mutation is `a_class_is_named_by_its_first_member`'s).
    let got = classify(&[1, 2, 3, 4, 5], &3);
    assert!(got.supported);
    assert_eq!(got.levels, names(&VALUES));
    assert_eq!(got.levels.last().map(String::as_str), Some("enabled"));
    assert!(got.same_as.is_empty());
    assert_eq!(got.default.as_deref(), Some("medium"));
}

#[test]
fn a_class_is_named_by_its_first_member() {
    // mutation: name a class by its last member (enabled would name the
    // medium class).
    let got = classify(&[0, 1, 2, 3, 2], &2);
    assert_eq!(got.levels, names(&["disabled", "low", "medium", "high"]));
    assert_eq!(got.same_as, pairs(&[("enabled", "medium")]));
    assert_eq!(got.default.as_deref(), Some("medium"));
}

#[test]
fn low_medium_high_enabled_alike_is_named_enabled() {
    // mutation: drop the single-on-state rule (the class would be `low`).
    let got = classify(&["off", "on", "on", "on", "on"], &"off");
    assert_eq!(got.levels, names(&["disabled", "enabled"]));
    assert_eq!(
        got.same_as,
        pairs(&[
            ("low", "enabled"),
            ("medium", "enabled"),
            ("high", "enabled")
        ])
    );
    assert_eq!(got.default.as_deref(), Some("disabled"));
    let on = classify(&["off", "on", "on", "on", "on"], &"on");
    assert_eq!(on.default.as_deref(), Some("enabled"));
}

#[test]
fn a_default_matching_none_is_null() {
    // mutation: fall back to `medium` when nothing matches.
    let got = classify(&[0, 1, 2, 3, 2], &9);
    assert!(got.supported);
    assert_eq!(got.default, None);
    let v = serde_json::to_value(&got).unwrap();
    assert_eq!(v["default"], Value::Null);
}

/// The guarantee the page relies on (plan 3.1; the UI developer's reply, point
/// 2), checked on a result and on its JSON.
fn keeps_the_wire_rule(got: &ThinkingLevels, case: &[u8; 6]) {
    let v = serde_json::to_value(got).unwrap();
    let supported = v["supported"].as_bool().expect("supported is a boolean");
    let levels: Vec<String> = v["levels"]
        .as_array()
        .expect("levels is an array")
        .iter()
        .map(|l| l.as_str().expect("a level is a string").to_string())
        .collect();
    let same_as = v["sameAs"].as_object().expect("sameAs is an object");
    let default = &v["default"];
    if !supported {
        assert!(levels.is_empty() && same_as.is_empty(), "{case:?}");
        assert_eq!(*default, Value::Null, "{case:?}");
        return;
    }
    assert!(!levels.is_empty(), "{case:?}");
    for (i, l) in levels.iter().enumerate() {
        assert!(VALUES.contains(&l.as_str()), "{case:?}: {l}");
        assert!(!levels[..i].contains(l), "{case:?}: {l} repeated");
    }
    for value in VALUES {
        let listed = levels.iter().any(|l| l == value);
        let mapped = same_as.get(value);
        assert!(listed != mapped.is_some(), "{case:?}: {value}");
        if let Some(target) = mapped {
            assert!(
                levels.iter().any(|l| Some(l.as_str()) == target.as_str()),
                "{case:?}: {value} -> {target}"
            );
        }
    }
    assert_eq!(same_as.len() + levels.len(), 5, "{case:?}");
    match default {
        Value::Null => {}
        Value::String(d) => assert!(levels.contains(d), "{case:?}: default {d}"),
        other => panic!("{case:?}: default {other}"),
    }
}

#[test]
fn every_grouping_keeps_the_wire_rule() {
    // mutation: name a class `enabled` when it holds `low`, `medium` and
    // `high` but not `enabled`.
    let mut cases = 0;
    for n in 0..6u32.pow(6) {
        let mut case = [0u8; 6];
        let mut rest = n;
        for slot in case.iter_mut() {
            *slot = (rest % 6) as u8;
            rest /= 6;
        }
        let five = [case[1], case[2], case[3], case[4], case[5]];
        keeps_the_wire_rule(&classify(&five, &case[0]), &case);
        cases += 1;
    }
    assert_eq!(cases, 46656);
}

/// A renderer that writes the chat and the value, except that it gives `low`
/// and `medium` the same text when the chat has no earlier turns.
fn later_turn_renderer(window: &[Message], message: &str, thinking: Option<&str>) -> String {
    let shown = match thinking {
        Some("low") if window.is_empty() => "medium",
        Some(t) => t,
        None => "none",
    };
    format!("{}|{message}|{shown}", window.len())
}

#[test]
fn a_later_turn_can_separate_two_values() {
    // mutation: compare only the first probe.
    let got = prompt_levels_with(later_turn_renderer).expect("steady");
    assert!(got.levels.contains(&"low".to_string()), "{got:?}");
    assert!(got.levels.contains(&"medium".to_string()), "{got:?}");
}

#[test]
fn a_render_that_changes_is_unknown() {
    // mutation: drop the repeated render.
    let counter = Cell::new(0u64);
    let got = prompt_levels_with(|_, _, thinking| {
        counter.set(counter.get() + 1);
        format!("{:?}{}", thinking, counter.get())
    });
    assert_eq!(got, None);
}

#[test]
fn a_render_that_settles_is_used() {
    // mutation: drop the repeated render (the first, changed render is used:
    // no value then matches no level), or give up at the first change.
    let calls = Cell::new(0u32);
    let got = prompt_levels_with(|_, _, thinking| {
        calls.set(calls.get() + 1);
        // The first render of no value differs from every later one.
        let first = calls.get() == 1;
        match thinking {
            None if first => "changed".to_string(),
            None => "medium".to_string(),
            Some("enabled") => "medium".to_string(),
            Some(t) => t.to_string(),
        }
    })
    .expect("settled");
    assert_eq!(got.default.as_deref(), Some("medium"));
    assert_eq!(got.levels, names(&["disabled", "low", "medium", "high"]));
}

#[test]
fn thinking_json_with_and_without_messages() {
    // mutation: leave `messages` out.
    let prompt = classify(&[0, 1, 2, 3, 2], &1);
    let messages = classify(&[0, 1, 2, 3, 2], &2);
    let both = thinking_json(Some(&prompt), Some(&messages)).unwrap();
    assert_eq!(
        both,
        json!({
            "supported": true, "default": "low",
            "levels": ["disabled", "low", "medium", "high"],
            "sameAs": {"enabled": "medium"},
            "messages": {
                "supported": true, "default": "medium",
                "levels": ["disabled", "low", "medium", "high"],
                "sameAs": {"enabled": "medium"}
            }
        })
    );
    let outer = thinking_json(Some(&prompt), None).unwrap();
    assert!(outer.get("messages").is_none());
    assert_eq!(outer["default"], json!("low"));
    // Never `messages` alone.
    assert_eq!(thinking_json(None, Some(&messages)), None);
    assert_eq!(thinking_json(None, None), None);
}

#[test]
fn same_as_is_serialised_in_the_order_of_the_values() {
    // The struct itself writes `sameAs` in the order of the five values (a
    // `serde_json::Value` built from it sorts its keys: JSON gives object
    // members no order).
    let got = classify(&["off", "on", "on", "on", "on"], &"off");
    let text = serde_json::to_string(&got).unwrap();
    assert!(
        text.contains(r#""sameAs":{"low":"enabled","medium":"enabled","high":"enabled"}"#),
        "{text}"
    );
}
