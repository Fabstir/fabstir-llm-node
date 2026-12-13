// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1

//! CS1.2: `request::validate_summary` (plan D6). `validate` itself is untouched:
//! its rule 7 test (`tests/tc1/request_tests.rs`, `rule17_fields_of_other_features`)
//! stays as it is.

use fabstir_llm_node::api::tool_calling::request::*;
use serde_json::{json, Value};

fn outer() -> Value {
    json!({ "type": "encrypted_message", "id": "req-1" })
}

fn summary(messages: Value) -> Value {
    json!({ "messages": messages, "history_compaction": { "summary": true } })
}

fn check(payload: &Value) -> Result<ToolRequest, Refusal> {
    validate_summary(&outer(), payload, &Limits::default())
}

fn refused(payload: &Value, field: &str) {
    let r = check(payload).expect_err("expected a refusal");
    assert_eq!(
        (r.code, r.field),
        (CODE_INVALID_REQUEST, field),
        "{}",
        r.message
    );
}

fn user(text: &str) -> Value {
    json!({ "role": "user", "content": text })
}

fn assistant_calls(ids: &[&str]) -> Value {
    let calls: Vec<Value> = ids
        .iter()
        .map(|id| json!({ "id": id, "type": "function", "function": { "name": "read", "arguments": "{}" } }))
        .collect();
    json!({ "role": "assistant", "content": null, "tool_calls": calls })
}

#[test]
fn a_summary_request_may_end_with_any_role_and_a_turn_may_not() {
    // mutation: the rule lifted for both.
    let ends_with_assistant = json!([user("q"), { "role": "assistant", "content": "a" }]);
    let ok =
        check(&summary(ends_with_assistant.clone())).expect("a summary may end with the assistant");
    assert_eq!(ok.messages.len(), 2);
    for last in ["user", "tool", "assistant"] {
        let mut m = vec![user("q"), assistant_calls(&["c1"])];
        match last {
            "user" => m.push(user("again")),
            "tool" => m.push(json!({ "role": "tool", "tool_call_id": "c1", "content": "r" })),
            _ => m.push(json!({ "role": "assistant", "content": "done" })),
        }
        check(&summary(Value::Array(m))).unwrap_or_else(|r| panic!("{last}: {}", r.message));
    }
    // An ordinary turn still needs a user or tool message last.
    let r = validate(
        &outer(),
        &json!({ "messages": ends_with_assistant }),
        &Limits::default(),
    )
    .expect_err("a turn may not end with the assistant");
    assert_eq!(r.field, "messages");
}

#[test]
fn a_summary_request_needs_one_message_that_is_not_system() {
    // mutation: the check left out (a conversation of one system message is taken).
    refused(
        &summary(json!([{ "role": "system", "content": "s" }])),
        "messages",
    );
    refused(&summary(json!([])), "messages");
    check(&summary(
        json!([{ "role": "system", "content": "s" }, user("q")]),
    ))
    .expect("valid");
    check(&summary(json!([{ "role": "assistant", "content": "a" }]))).expect("valid");
}

#[test]
fn tools_or_images_on_a_summary_request_are_refused() {
    // mutation: dropped silently.
    let mut p = summary(json!([user("q")]));
    p["tools"] = json!([{ "type": "function", "function": { "name": "read" } }]);
    refused(&p, "tools");
    let mut p = summary(json!([user("q")]));
    p["images"] = json!([{ "data": "aGk=", "format": "png" }]);
    refused(&p, "images");
    // Even a broken image entry: refused as an image on this path, never read.
    let mut p = summary(json!([user("q")]));
    p["images"] = json!([7]);
    refused(&p, "images");
    // Empty is nothing to honour.
    let mut p = summary(json!([user("q")]));
    p["tools"] = json!([]);
    p["images"] = json!([]);
    check(&p).expect("empty lists are taken");
    let mut p = summary(json!([user("q")]));
    p["tools"] = Value::Null;
    p["images"] = Value::Null;
    check(&p).expect("null lists are taken");
}

#[test]
fn the_outer_frames_fields_are_still_refused_on_a_summary_request() {
    // mutations: the outer frame not checked; the object accepted there.
    let payload = summary(json!([user("q")]));
    for (extra, field) in [
        (
            json!({ "history_compaction": { "summary": true } }),
            "history_compaction",
        ),
        (json!({ "history_compaction": true }), "history_compaction"),
        (json!({ "web_search": true }), "web_search"),
        (json!({ "search_queries": ["q"] }), "search_queries"),
        (json!({ "mediaFormats": ["mp4"] }), "mediaFormats"),
    ] {
        let mut o = outer();
        o.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let r = validate_summary(&o, &payload, &Limits::default()).expect_err("outer refused");
        assert_eq!(r.field, field, "{extra}");
    }
    // The other fields of rule 7 in the payload too; and any other value of
    // history_compaction there.
    for (extra, field) in [
        (json!({ "web_search": true }), "web_search"),
        (json!({ "search_queries": ["q"] }), "search_queries"),
        (
            json!({ "mediaFormats": { "video": "mp4" } }),
            "mediaFormats",
        ),
        (
            json!({ "history_compaction": { "summary": true, "keep": 2 } }),
            "history_compaction",
        ),
        (json!({ "history_compaction": true }), "history_compaction"),
    ] {
        let mut p = payload.clone();
        p.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        refused(&p, field);
    }
    // And the frame id is the request's.
    let r = validate_summary(
        &json!({ "type": "encrypted_message" }),
        &payload,
        &Limits::default(),
    )
    .expect_err("no id");
    assert_eq!(r.field, "id");
    assert_eq!(check(&payload).unwrap().id, "req-1");
}

#[test]
fn a_bad_thinking_or_tool_choice_is_refused_on_a_summary_request() {
    // mutation: the fields not checked at all.
    for (key, bad) in [
        ("thinking", json!("very")),
        ("thinking", json!(1)),
        ("tool_choice", json!("required")),
        ("parallel_tool_calls", json!("yes")),
    ] {
        let mut p = summary(json!([user("q")]));
        p[key] = bad;
        refused(&p, key);
    }
    let mut o = outer();
    o["thinking"] = json!("very");
    let r = validate_summary(&o, &summary(json!([user("q")])), &Limits::default()).unwrap_err();
    assert_eq!(r.field, "thinking");
    // Good values are taken (and then not used: the node's payload decides).
    let mut p = summary(json!([user("q")]));
    p["thinking"] = json!("high");
    p["tool_choice"] = json!("none");
    p["parallel_tool_calls"] = json!(false);
    p["max_tokens"] = json!(5);
    p["temperature"] = json!(2);
    p["seed"] = json!(7);
    check(&p).expect("taken");
}

#[test]
fn the_hosts_limits_hold_for_a_summary_request() {
    // mutations: 2,001 messages taken; a call id used twice taken.
    let many: Vec<Value> = (0..2001).map(|i| user(&format!("m{i}"))).collect();
    refused(&summary(Value::Array(many)), "messages");
    let enough: Vec<Value> = (0..2000).map(|i| user(&format!("m{i}"))).collect();
    check(&summary(Value::Array(enough))).expect("2,000 are taken");
    let twice = json!([user("q"), assistant_calls(&["c1"]),
        { "role": "tool", "tool_call_id": "c1", "content": "r" }, assistant_calls(&["c1"])]);
    refused(&summary(twice), "messages[].tool_calls[].id");
    let unanswered_id =
        json!([user("q"), { "role": "tool", "tool_call_id": "zz", "content": "r" }]);
    refused(&summary(unanswered_id), "messages[].tool_call_id");
    let answered_twice = json!([user("q"), assistant_calls(&["c1"]),
        { "role": "tool", "tool_call_id": "c1", "content": "r" },
        { "role": "tool", "tool_call_id": "c1", "content": "r" }]);
    refused(&summary(answered_twice), "messages[].tool_call_id");
    let bad_args = json!([user("q"), { "role": "assistant", "content": null, "tool_calls": [
        { "id": "c1", "type": "function", "function": { "name": "read", "arguments": "[1]" } }] }]);
    refused(
        &summary(bad_args),
        "messages[].tool_calls[].function.arguments",
    );
    let long_id = "x".repeat(129);
    refused(
        &summary(json!([user("q"), assistant_calls(&[long_id.as_str()])])),
        "messages[].tool_calls[].id",
    );
    // Both `prompt` and `messages`: refused as on any messages request.
    let mut p = summary(json!([user("q")]));
    p["prompt"] = json!("p");
    refused(&p, "prompt");
}
