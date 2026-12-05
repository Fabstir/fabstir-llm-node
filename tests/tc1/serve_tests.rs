// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1

//! Plan TC1, D3a, D5, D10: what the server runs a turn with. The refusals, the
//! preparation of a turn, and the parser on its own thread fed as the engine
//! feeds it.

use std::sync::Arc;

use fabstir_llm_node::api::tool_calling::model::ToolCallingModel;
use fabstir_llm_node::api::tool_calling::request::{Limits, Thinking, CODE_INVALID_REQUEST};
use fabstir_llm_node::api::tool_calling::serve::{
    prepare, resolve_thinking, spawn_parser, TurnRefusal, CODE_UNAVAILABLE,
};
use fabstir_llm_node::api::tool_calling::turn::End;
use llama_cpp_2::chat::ChatTemplates;
use llama_cpp_2::model::LlamaModel;
use serde_json::{json, Value};

use super::vocab::{load, QWEN4, UK};

const MARKER: &str = "S3CR3T-MARKER";

fn payload() -> Value {
    json!({
        "messages": [{"role": "user", "content": format!("What is the weather in Paris? {MARKER}")}],
        "tools": [{"type": "function", "function": {
            "name": "get_weather", "description": "The weather forecast for a city.",
            "parameters": {"type": "object", "properties": {"city": {"type": "string"}}, "required": ["city"]}
        }}]
    })
}

fn outer() -> Value {
    json!({"type": "encrypted_message", "id": "req-1", "session_id": "s1"})
}

#[test]
fn a_host_without_the_capability_refuses_before_anything_else() {
    // Even a malformed request gets the same answer: the host does not take it.
    for body in [payload(), json!({"messages": "no", "tools": 7})] {
        let refusal = prepare(&outer(), &body, None, &Limits::default(), None)
            .err()
            .unwrap();
        assert_eq!(refusal.code, CODE_UNAVAILABLE);
        assert!(!refusal.message.contains(MARKER));
    }
}

#[test]
fn refusals_have_the_frames_of_every_refusal_and_quote_nothing() {
    let model = load(QWEN4);
    let checked = Arc::new(ToolCallingModel::load(&model).ok().expect("load check"));
    let mut bad = payload();
    bad["tool_choice"] = json!("required");
    let refusal = prepare(
        &outer(),
        &bad,
        Some(checked.clone()),
        &Limits::default(),
        None,
    )
    .err()
    .unwrap();
    assert_eq!(refusal.code, CODE_INVALID_REQUEST);
    assert!(!refusal.message.contains(MARKER));

    let id = json!("req-1");
    let frame = refusal.error_frame(Some("s1"), Some(&id));
    assert_eq!(frame["type"], "error");
    assert_eq!(frame["code"], CODE_INVALID_REQUEST);
    assert_eq!(frame["id"], "req-1");
    assert_eq!(frame["session_id"], "s1");
    let ended = refusal.stream_end_frame(Some(&id));
    assert_eq!(
        ended,
        json!({"type": "stream_end", "reason": "error", "tokens_used": 0, "id": "req-1"})
    );
    // The request id rides on both frames (the SDK relies on it).
    assert_eq!(
        TurnRefusal::unavailable().stream_end_frame(Some(&id))["id"],
        "req-1"
    );
}

#[test]
fn the_hosts_default_thinking_applies_as_on_the_prompt_path() {
    assert_eq!(resolve_thinking(None, None), None);
    assert_eq!(resolve_thinking(None, Some("low")), Some(Thinking::Low));
    assert_eq!(
        resolve_thinking(None, Some("disabled")),
        Some(Thinking::Disabled)
    );
    // The request's own value wins over the host's default.
    assert_eq!(
        resolve_thinking(Some(Thinking::High), Some("low")),
        Some(Thinking::High)
    );
    // A default that is not one of the five values counts as unset.
    assert_eq!(resolve_thinking(None, Some("")), None);
    assert_eq!(resolve_thinking(None, Some("xhigh")), None);
}

#[test]
fn the_same_thinking_value_gives_the_same_effort_on_both_paths_of_a_qwen4_host() {
    // The `prompt` path on a qwen4 host (plan Q4, D7): disabled = off, low = low,
    // medium, enabled and unset = high (the template's default), high = xhigh.
    // The `messages` path must render the same effort for the same value.
    let model = load(QWEN4);
    let checked = Arc::new(ToolCallingModel::load(&model).ok().expect("load check"));
    let prompt_for = |thinking: Option<&str>, host_default: Option<&str>| {
        let mut body = json!({"messages": [{"role": "user", "content": "Hello."}]});
        if let Some(value) = thinking {
            body["thinking"] = json!(value);
        }
        prepare(
            &outer(),
            &body,
            Some(checked.clone()),
            &Limits::default(),
            host_default,
        )
        .unwrap_or_else(|r| panic!("{}", r.message))
        .rendered
        .prompt()
    };
    let unset = prompt_for(None, None);
    assert_eq!(
        prompt_for(Some("medium"), None),
        unset,
        "medium is the template's default"
    );
    assert_eq!(
        prompt_for(Some("enabled"), None),
        unset,
        "enabled is the template's default"
    );
    let low = prompt_for(Some("low"), None);
    let high = prompt_for(Some("high"), None);
    let off = prompt_for(Some("disabled"), None);
    for (a, b) in [
        (&unset, &low),
        (&unset, &high),
        (&unset, &off),
        (&low, &high),
        (&low, &off),
        (&high, &off),
    ] {
        assert_ne!(a, b, "the four efforts render differently");
    }
    // The host's default applies first, exactly as a request's own value would.
    assert_eq!(prompt_for(None, Some("low")), low);
    assert_eq!(prompt_for(Some("high"), Some("low")), high);
}

/// The reply the model's template writes for one call, as the engine hands it over.
fn scripted_call(model: &LlamaModel, written_name: &str) -> Vec<Vec<(Vec<u8>, i32)>> {
    let templates = ChatTemplates::from_model(model).expect("template");
    let mut base = payload();
    base["parallel_tool_calls"] = json!(true);
    let without: Value =
        serde_json::from_str(&templates.render(&base.to_string()).unwrap()).unwrap();
    let generation_prompt = without["generation_prompt"].as_str().unwrap();
    let prefix = without["prompt"]
        .as_str()
        .unwrap()
        .strip_suffix(generation_prompt)
        .unwrap()
        .to_owned();
    let mut with = base.clone();
    with["messages"].as_array_mut().unwrap().push(json!({"role": "assistant", "content": "", "tool_calls": [
        {"id": "a", "type": "function", "function": {"name": "get_weather", "arguments": "{\"city\":\"Paris\"}"}}]}));
    with["add_generation_prompt"] = json!(false);
    let with: Value = serde_json::from_str(&templates.render(&with.to_string()).unwrap()).unwrap();
    let turn = with["prompt"]
        .as_str()
        .unwrap()
        .strip_prefix(prefix.as_str())
        .unwrap()
        .to_owned();
    let body = turn.strip_prefix(generation_prompt).unwrap();
    let text =
        body[..body.find("<|im_end|>").unwrap_or(body.len())].replace("get_weather", written_name);
    let vocab = model.vocab();
    vocab
        .tokenize(text.as_bytes(), false, true)
        .into_iter()
        .map(|t| vec![(vocab.token_to_piece(t, true, None), t.0)])
        .collect()
}

#[test]
fn the_parser_thread_reads_a_turn_fed_as_the_engine_feeds_it() {
    for name in [QWEN4, UK] {
        let model = load(name);
        let checked = Arc::new(ToolCallingModel::load(&model).ok().expect("load check"));
        // The model writes the tool's name in another case: the thread makes the
        // second reading itself, from the first session, without the vocabulary.
        for (written, retried) in [("get_weather", false), ("Get_Weather", true)] {
            let prepared = prepare(
                &outer(),
                &payload(),
                Some(checked.clone()),
                &Limits::default(),
                None,
            )
            .unwrap_or_else(|r| panic!("{}", r.message));
            let session = checked
                .session(&model.vocab(), &prepared.request, prepared.thinking)
                .expect("session");
            let handle = spawn_parser(&prepared, session);
            let mut changes: Vec<Value> = Vec::new();
            for group in scripted_call(&model, written) {
                handle
                    .raw_sink
                    .send(group)
                    .expect("the parser is listening");
                while let Ok(ready) = handle.changes.try_recv() {
                    changes.extend(ready);
                }
            }
            // The engine drops its sender when the reply has ended; the server says how.
            drop(handle.raw_sink);
            handle
                .end
                .send(Some(End::Stopped))
                .expect("the parser is waiting");
            let (finished, counters) = handle.finished.blocking_recv().expect("the final message");
            assert_eq!(finished.message["parse"], "ok", "{name}, {written}");
            assert_eq!(
                finished.message["finish_reason"], "tool_calls",
                "{name}, {written}"
            );
            assert_eq!(
                finished.message["tool_calls"][0]["function"]["name"], "get_weather",
                "{name}, {written}"
            );
            assert_eq!(counters.retried_for_case, retried, "{name}, {written}");
            assert_eq!(counters.outcome, "ok");
        }

        // A cancel or an engine error: the server sends no ending, and no final message comes.
        let prepared = prepare(
            &outer(),
            &payload(),
            Some(checked.clone()),
            &Limits::default(),
            None,
        )
        .ok()
        .unwrap();
        let session = checked
            .session(&model.vocab(), &prepared.request, prepared.thinking)
            .expect("session");
        let handle = spawn_parser(&prepared, session);
        for group in scripted_call(&model, "get_weather").into_iter().take(5) {
            handle.raw_sink.send(group).unwrap();
        }
        drop(handle.raw_sink);
        handle.end.send(None).unwrap();
        assert!(
            handle.finished.blocking_recv().is_err(),
            "{name}: a cancelled turn has no final message"
        );
    }
}

#[test]
fn the_refusals_that_are_not_the_requests_fault_say_unavailable() {
    use fabstir_llm_node::api::tool_calling::model::RenderError;
    // A session with a LoRA adapter: this path runs the base model only.
    let refusal = TurnRefusal::not_with_an_adapter();
    assert_eq!(refusal.code, CODE_UNAVAILABLE);
    assert!(refusal.message.contains("LoRA adapter"));
    assert_eq!(
        TurnRefusal::encrypted_sessions_only().code,
        CODE_UNAVAILABLE
    );
    // A failure inside the node is worth sending elsewhere; a request the model's
    // template rejects is not.
    assert_eq!(
        TurnRefusal::from_render(RenderError::Internal).code,
        CODE_UNAVAILABLE
    );
    assert_eq!(
        TurnRefusal::from_render(RenderError::TemplateRejected).code,
        CODE_INVALID_REQUEST
    );
    assert_eq!(
        TurnRefusal::from_render(RenderError::CallerTextRule).code,
        CODE_INVALID_REQUEST
    );
}

// ---- images (plan D13, TC1.6) ----

#[test]
fn the_intake_reads_the_images_in_the_order_the_prompt_shows_them() {
    use fabstir_llm_node::api::tool_calling::request::validate;
    use fabstir_llm_node::api::tool_calling::serve::{image_entries, max_images_per_request_from};
    let model = load(QWEN4);
    let checked = ToolCallingModel::load(&model).ok().expect("load check");
    // Tagged entries, out of order: one for the last user message by default,
    // one for the first by index, one for the last by index.
    let payload = json!({
        "messages": [
            {"role": "user", "content": "First."},
            {"role": "assistant", "content": "Yes."},
            {"role": "user", "content": "Second."}],
        "images": [
            {"data": "QUFB", "format": "png"},
            {"data": "QkJC", "format": "png", "message": 0},
            {"data": "Q0ND", "format": "png", "message": 2}]
    });
    let request = validate(&json!({"id": "r"}), &payload, &Limits::default())
        .unwrap_or_else(|r| panic!("{}", r.message));
    let rendered = checked.render(&request, None).expect("renders");
    let entries = image_entries(&payload, &rendered);
    let data: Vec<&str> = entries
        .iter()
        .map(|e| e["data"].as_str().unwrap())
        .collect();
    assert_eq!(
        data,
        ["QkJC", "QUFB", "Q0ND"],
        "by user message, then as the array has them"
    );
    assert_eq!(entries.len(), rendered.image_breaks.len());
    // No images, no entries.
    let plain = json!({"messages": [{"role": "user", "content": "First."}]});
    let request = validate(&json!({"id": "r"}), &plain, &Limits::default())
        .unwrap_or_else(|r| panic!("{}", r.message));
    assert!(image_entries(&plain, &checked.render(&request, None).unwrap()).is_empty());

    // The request's limit: 16 unless the host sets a number of at least 1.
    assert_eq!(max_images_per_request_from(None), 16);
    assert_eq!(max_images_per_request_from(Some(" 24 ")), 24);
    assert_eq!(max_images_per_request_from(Some("0")), 16);
    assert_eq!(max_images_per_request_from(Some("many")), 16);
}
