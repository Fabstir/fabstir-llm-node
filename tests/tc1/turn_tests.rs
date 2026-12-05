// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1

//! Plan TC1, D10, D10a, D10b: the parse of one turn, on the two target models'
//! own templates and vocabularies. The "generation" is scripted: the reply the
//! template itself writes for an assistant turn, tokenised with the model's
//! vocabulary and pushed group by group, as the engine will push it.

use std::time::{Duration, Instant};

use fabstir_llm_node::api::tool_calling::model::ToolCallingModel;
use fabstir_llm_node::api::tool_calling::request::{validate, Limits, ToolRequest};
use fabstir_llm_node::api::tool_calling::turn::{End, TurnParser};
use llama_cpp_2::chat::ChatTemplates;
use llama_cpp_2::model::LlamaModel;
use serde_json::{json, Value};

use super::vocab::{load, QWEN4, SMALL, UK};

fn tools() -> Value {
    json!([{"type": "function", "function": {
        "name": "get_weather",
        "description": "The weather forecast for a city.",
        "parameters": {"type": "object", "properties": {
            "city": {"type": "string", "description": "The city"},
            "days": {"type": "integer", "description": "How many days ahead"}
        }, "required": ["city"]}
    }}])
}

fn request_with(parallel: bool) -> ToolRequest {
    validate(
        &json!({"id": "req-1"}),
        &json!({
            "messages": [{"role": "user", "content": "What is the weather in Paris and in Rome?"}],
            "tools": tools(),
            "parallel_tool_calls": parallel
        }),
        &Limits::default(),
    )
    .unwrap_or_else(|r| panic!("valid: {}", r.message))
}

fn call(id: &str, city: &str, days: u32) -> Value {
    json!({"id": id, "type": "function", "function": {
        "name": "get_weather", "arguments": json!({"city": city, "days": days}).to_string()}})
}

/// The assistant turn as the model's template writes it: the text the model
/// would generate after the generation prompt, up to the end of its last call
/// (or of its content when it has no call).
fn the_templates_own_reply(model: &LlamaModel, assistant: &Value) -> String {
    let templates = ChatTemplates::from_model(model).expect("template");
    let base = json!({
        "messages": [{"role": "user", "content": "What is the weather in Paris and in Rome?"}],
        "tools": tools(),
        "parallel_tool_calls": true
    });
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
    with["messages"]
        .as_array_mut()
        .unwrap()
        .push(assistant.clone());
    with["add_generation_prompt"] = json!(false);
    let with: Value = serde_json::from_str(&templates.render(&with.to_string()).unwrap()).unwrap();
    let turn = with["prompt"]
        .as_str()
        .unwrap()
        .strip_prefix(prefix.as_str())
        .unwrap()
        .to_owned();
    let body = turn
        .strip_prefix(generation_prompt)
        .expect("the turn begins with the generation prompt");
    let end = body.find("<|im_end|>").unwrap_or(body.len());
    body[..end].to_owned()
}

/// The reply as the engine will hand it over: one group per token, raw bytes and id.
fn script(model: &LlamaModel, text: &str) -> Vec<Vec<(Vec<u8>, i32)>> {
    let vocab = model.vocab();
    vocab
        .tokenize(text.as_bytes(), false, true)
        .into_iter()
        .map(|t| vec![(vocab.token_to_piece(t, true, None), t.0)])
        .collect()
}

struct Outcome {
    changes: Vec<Value>,
    message: Value,
    counters: fabstir_llm_node::api::tool_calling::turn::TurnCounters,
}

/// Run a scripted reply through a turn parser. `spaced`: time moves on between
/// groups, so every group is parsed (the worst case for the changes).
fn run(
    model: &LlamaModel,
    request: &ToolRequest,
    groups: &[Vec<(Vec<u8>, i32)>],
    end: End,
    spaced: bool,
) -> Outcome {
    let vocab = model.vocab();
    let checked = ToolCallingModel::load(model).ok().expect("load check");
    let session = checked.session(&vocab, request, None).expect("session");
    let declared: Vec<String> = request
        .tools
        .iter()
        .filter_map(|t| t["function"]["name"].as_str().map(str::to_string))
        .collect();
    let mut n = 0;
    let mut parser = TurnParser::with_ids(
        session,
        checked.protected_strings().to_vec(),
        declared,
        Box::new(move || {
            n += 1;
            format!("call_{n}")
        }),
    );
    if !request.parallel_tool_calls {
        parser = parser.one_call_at_a_time();
    }
    let mut now = Instant::now();
    let mut changes = Vec::new();
    for group in groups {
        if spaced {
            now += Duration::from_secs(3600);
        }
        changes.extend(parser.push(group, now));
    }
    // The second reading is made from the first session, without the vocabulary.
    let (finished, counters) = parser.finish(end, |first, renames| {
        checked
            .session_with_renames(first, request, None, renames)
            .ok()
    });
    changes.extend(finished.last_changes.clone());
    Outcome {
        changes,
        message: finished.message,
        counters,
    }
}

/// What a client that applies the changes ends up with: (reasoning, content).
fn joined(changes: &[Value]) -> (String, String) {
    let mut reasoning = String::new();
    let mut content = String::new();
    for change in changes {
        if let Some(text) = change["reasoning_content_delta"].as_str() {
            reasoning.push_str(text);
        }
        if let Some(text) = change["content_delta"].as_str() {
            content.push_str(text);
        }
    }
    (reasoning, content)
}

fn arguments(call: &Value) -> Value {
    serde_json::from_str(call["function"]["arguments"].as_str().unwrap()).unwrap()
}

#[test]
fn a_stopped_reply_with_reasoning_content_and_two_calls_is_ok() {
    for name in [QWEN4, UK] {
        let model = load(name);
        let assistant = json!({"role": "assistant", "reasoning_content": "Two cities, two calls.",
            "content": "I will look both up.", "tool_calls": [call("a", "Paris", 3), call("b", "Rome", 1)]});
        let text = the_templates_own_reply(&model, &assistant);
        for spaced in [true, false] {
            let outcome = run(
                &model,
                &request_with(true),
                &script(&model, &text),
                End::Stopped,
                spaced,
            );
            let message = &outcome.message;
            assert_eq!(message["parse"], "ok", "{name}");
            assert_eq!(message["finish_reason"], "tool_calls", "{name}");
            assert_eq!(
                message["reasoning_content"].as_str().map(str::trim),
                Some("Two cities, two calls."),
                "{name}"
            );
            assert_eq!(
                message["content"].as_str().map(str::trim),
                Some("I will look both up."),
                "{name}"
            );
            let calls = message["tool_calls"].as_array().unwrap();
            assert_eq!(calls.len(), 2, "{name}");
            assert_eq!(
                arguments(&calls[0]),
                json!({"city": "Paris", "days": 3}),
                "{name}"
            );
            assert_eq!(
                arguments(&calls[1]),
                json!({"city": "Rome", "days": 1}),
                "{name}"
            );
            assert_eq!(calls[0]["id"], "call_1");
            assert_eq!(calls[1]["id"], "call_2");
            // The changes, joined, equal the final texts.
            assert_eq!(message["deltas_match"], true, "{name}");
            let (reasoning, content) = joined(&outcome.changes);
            assert_eq!(
                reasoning,
                message["reasoning_content"].as_str().unwrap(),
                "{name}, spaced {spaced}"
            );
            assert_eq!(
                content,
                message["content"].as_str().unwrap(),
                "{name}, spaced {spaced}"
            );
            // No tag ever reaches a client through the changes.
            for tag in [
                "<think>",
                "</think>",
                "<tool_call>",
                "</tool_call>",
                "<function=",
            ] {
                assert!(
                    !reasoning.contains(tag) && !content.contains(tag),
                    "{name}: {tag} in the changes"
                );
            }
            assert!(!outcome.counters.retried_for_case);
            if !spaced {
                assert!(
                    outcome.counters.parses <= 4,
                    "{name}: parses are spaced out ({})",
                    outcome.counters.parses
                );
            }
        }
    }
}

#[test]
fn a_stopped_reply_without_a_call_says_stop() {
    for name in [QWEN4, UK] {
        let model = load(name);
        let assistant = json!({"role": "assistant", "reasoning_content": "No tool needed.", "content": "It is sunny."});
        let text = the_templates_own_reply(&model, &assistant);
        let outcome = run(
            &model,
            &request_with(true),
            &script(&model, &text),
            End::Stopped,
            true,
        );
        assert_eq!(outcome.message["parse"], "ok", "{name}");
        assert_eq!(outcome.message["finish_reason"], "stop", "{name}");
        assert_eq!(outcome.message["tool_calls"], json!([]), "{name}");
        assert_eq!(
            outcome.message["content"].as_str().map(str::trim),
            Some("It is sunny."),
            "{name}"
        );
    }
}

#[test]
fn a_name_in_another_case_is_read_and_returned_as_declared() {
    for name in [QWEN4, UK] {
        let model = load(name);
        let assistant =
            json!({"role": "assistant", "content": "", "tool_calls": [call("a", "Paris", 3)]});
        let text =
            the_templates_own_reply(&model, &assistant).replace("get_weather", "Get_Weather");
        let outcome = run(
            &model,
            &request_with(true),
            &script(&model, &text),
            End::Stopped,
            true,
        );
        assert_eq!(outcome.message["parse"], "ok", "{name}");
        let calls = outcome.message["tool_calls"].as_array().unwrap();
        assert_eq!(calls.len(), 1, "{name}");
        assert_eq!(
            calls[0]["function"]["name"], "get_weather",
            "{name}: the DECLARED spelling"
        );
        assert_eq!(
            arguments(&calls[0]),
            json!({"city": "Paris", "days": 3}),
            "{name}"
        );
        assert_eq!(outcome.message["finish_reason"], "tool_calls", "{name}");
        assert!(outcome.counters.retried_for_case, "{name}");
    }
}

#[test]
fn a_reply_read_only_in_part_is_never_ok() {
    for name in [QWEN4, UK] {
        let model = load(name);
        // An undeclared tool, after some content.
        let assistant = json!({"role": "assistant", "content": "Let me check.", "tool_calls": [call("a", "Paris", 3)]});
        let text =
            the_templates_own_reply(&model, &assistant).replace("get_weather", "delete_everything");
        let outcome = run(
            &model,
            &request_with(true),
            &script(&model, &text),
            End::Stopped,
            true,
        );
        assert_eq!(
            outcome.message["parse"], "failed",
            "{name}: an undeclared tool"
        );
        assert_eq!(outcome.message["tool_calls"], json!([]), "{name}");
        assert_eq!(outcome.message["finish_reason"], "stop", "{name}");
        assert_eq!(
            outcome.message["content"].as_str().map(str::trim),
            Some("Let me check."),
            "{name}: what was read is kept"
        );
        let (_, content) = joined(&outcome.changes);
        assert_eq!(
            content,
            outcome.message["content"].as_str().unwrap(),
            "{name}: and it continues what was streamed"
        );

        // A second call when one at a time was asked: the first call was read,
        // the reply was not read to its end, so the node vouches for no call.
        let assistant = json!({"role": "assistant", "content": "", "tool_calls": [call("a", "Paris", 3), call("b", "Rome", 1)]});
        let text = the_templates_own_reply(&model, &assistant);
        let outcome = run(
            &model,
            &request_with(false),
            &script(&model, &text),
            End::Stopped,
            true,
        );
        assert_eq!(
            outcome.message["parse"], "failed",
            "{name}: a second call, one at a time asked"
        );
        assert_eq!(outcome.message["tool_calls"], json!([]), "{name}");
    }
}

#[test]
fn a_cut_reply_never_shows_a_half_written_call() {
    for name in [QWEN4, UK] {
        let model = load(name);
        let assistant = json!({"role": "assistant", "content": "", "tool_calls": [call("a", "Paris", 3), call("b", "Rome", 1)]});
        let text = the_templates_own_reply(&model, &assistant);
        let groups = script(&model, &text);
        let second_at = text.rfind("<tool_call>").unwrap();
        // Cut at every token boundary from inside the first call to the end.
        let mut bytes = 0;
        for upto in 1..=groups.len() {
            bytes += groups[upto - 1].iter().map(|(b, _)| b.len()).sum::<usize>();
            let outcome = run(
                &model,
                &request_with(true),
                &groups[..upto],
                End::Cut,
                false,
            );
            let message = &outcome.message;
            assert_eq!(message["finish_reason"], "length", "{name}");
            assert_ne!(message["parse"], "ok", "{name}: a cut reply is never ok");
            let calls = message["tool_calls"].as_array().unwrap();
            // Only a call that a later call followed may be listed, and it is whole.
            assert!(
                calls.len() <= 1,
                "{name}: at most the first call, cut at byte {bytes}"
            );
            if bytes <= second_at {
                assert!(
                    calls.is_empty(),
                    "{name}: cut before the second call began, at byte {bytes}"
                );
            }
            for listed in calls {
                assert_eq!(
                    arguments(listed),
                    json!({"city": "Paris", "days": 3}),
                    "{name}: the listed call is whole"
                );
            }
        }
    }
}

#[test]
fn parsing_is_spaced_out_when_time_does_not_move() {
    let model = load(QWEN4);
    let assistant = json!({"role": "assistant", "reasoning_content": "A long think. ".repeat(40),
        "content": "Done.", "tool_calls": [call("a", "Paris", 3)]});
    let text = the_templates_own_reply(&model, &assistant);
    let groups = script(&model, &text);
    assert!(groups.len() > 100);
    let outcome = run(&model, &request_with(true), &groups, End::Stopped, false);
    assert_eq!(outcome.message["parse"], "ok");
    // The first group is parsed at once; after that no time passes, so nothing
    // more is parsed until the end.
    assert!(
        outcome.counters.parses <= 4,
        "parses: {}",
        outcome.counters.parses
    );
    let spaced = run(&model, &request_with(true), &groups, End::Stopped, true);
    assert!(
        spaced.counters.parses as usize >= groups.len(),
        "with time moving, every group is parsed"
    );
    assert_eq!(
        spaced.message["tool_calls"],
        outcome.message["tool_calls"]
            .clone()
            .as_array()
            .map(|c| {
                // Ids differ only if the two runs announced differently; both start at call_1.
                Value::Array(c.clone())
            })
            .unwrap()
    );
}

#[test]
fn another_layout_gives_the_same_answers() {
    // The small dev model writes calls as JSON inside `<tool_call>`, a different
    // layout with a different parser in llama.cpp. That parser RAISES on a name
    // in another case (the Qwen one returns an empty message) and reads BOTH
    // calls when one at a time was asked (the Qwen one stops after the first).
    // The node's answers are the same on every layout.
    let model = load(SMALL);
    let one = json!({"role": "assistant", "content": "", "tool_calls": [call("a", "Paris", 3)]});
    let text = the_templates_own_reply(&model, &one);
    let outcome = run(
        &model,
        &request_with(true),
        &script(&model, &text),
        End::Stopped,
        true,
    );
    assert_eq!(outcome.message["parse"], "ok");
    assert_eq!(outcome.message["tool_calls"].as_array().unwrap().len(), 1);

    let written = text.replace("get_weather", "Get_Weather");
    let outcome = run(
        &model,
        &request_with(true),
        &script(&model, &written),
        End::Stopped,
        true,
    );
    assert_eq!(
        outcome.message["parse"], "ok",
        "a name in another case is read again"
    );
    assert_eq!(
        outcome.message["tool_calls"][0]["function"]["name"],
        "get_weather"
    );
    assert!(outcome.counters.retried_for_case);

    let undeclared = text.replace("get_weather", "delete_everything");
    let outcome = run(
        &model,
        &request_with(true),
        &script(&model, &undeclared),
        End::Stopped,
        true,
    );
    assert_eq!(outcome.message["parse"], "failed", "an undeclared tool");
    assert_eq!(outcome.message["tool_calls"], json!([]));

    let two = json!({"role": "assistant", "content": "", "tool_calls": [call("a", "Paris", 3), call("b", "Rome", 1)]});
    let text = the_templates_own_reply(&model, &two);
    let outcome = run(
        &model,
        &request_with(true),
        &script(&model, &text),
        End::Stopped,
        true,
    );
    assert_eq!(outcome.message["tool_calls"].as_array().unwrap().len(), 2);
    let outcome = run(
        &model,
        &request_with(false),
        &script(&model, &text),
        End::Stopped,
        true,
    );
    assert_eq!(
        outcome.message["parse"], "failed",
        "two calls when one at a time was asked"
    );
    assert_eq!(outcome.message["tool_calls"], json!([]));

    // The same when the reply is only read at the second reading: two calls, the
    // second with the tool's name in another case, one at a time asked.
    let second_at = text.rfind("get_weather").unwrap();
    let mixed = format!(
        "{}Get_Weather{}",
        &text[..second_at],
        &text[second_at + "get_weather".len()..]
    );
    let outcome = run(
        &model,
        &request_with(true),
        &script(&model, &mixed),
        End::Stopped,
        true,
    );
    assert_eq!(
        outcome.message["parse"], "ok",
        "with parallel calls allowed both are read"
    );
    assert_eq!(outcome.message["tool_calls"].as_array().unwrap().len(), 2);
    assert!(outcome.counters.retried_for_case);
    let outcome = run(
        &model,
        &request_with(false),
        &script(&model, &mixed),
        End::Stopped,
        true,
    );
    assert_eq!(
        outcome.message["parse"], "failed",
        "the second reading answers to the same rule"
    );
    assert_eq!(outcome.message["tool_calls"], json!([]));
}

#[test]
fn many_spellings_get_no_second_reading() {
    // A handful of other spellings is a model's slip and is read again. More than
    // MAX_SPELLINGS is not, and each would add a tool to the second parser.
    use fabstir_llm_node::api::tool_calling::turn::MAX_SPELLINGS;
    let model = load(QWEN4);
    let spelling = |i: usize| -> String {
        // get_weather with the letters whose bit is set in `i + 1` in upper case
        // (the last ten characters are all letters, so every spelling differs).
        "get_weather"
            .chars()
            .rev()
            .enumerate()
            .map(|(bit, c)| {
                if ((i + 1) >> bit) & 1 == 1 {
                    c.to_ascii_uppercase()
                } else {
                    c
                }
            })
            .collect::<Vec<char>>()
            .into_iter()
            .rev()
            .collect()
    };
    let reply = |n: usize| {
        let calls: Vec<Value> = (0..n).map(|i| call(&format!("c{i}"), "Paris", 3)).collect();
        let assistant = json!({"role": "assistant", "content": "", "tool_calls": calls});
        let text = the_templates_own_reply(&model, &assistant);
        let mut out = String::new();
        for (i, part) in text.split("get_weather").enumerate() {
            if i > 0 {
                out.push_str(&spelling(i - 1));
            }
            out.push_str(part);
        }
        assert_eq!(text.matches("get_weather").count(), n);
        out
    };
    let few = run(
        &model,
        &request_with(true),
        &script(&model, &reply(2)),
        End::Stopped,
        true,
    );
    assert_eq!(few.message["parse"], "ok");
    assert!(few.counters.retried_for_case);
    assert_eq!(few.message["tool_calls"].as_array().unwrap().len(), 2);
    let many = run(
        &model,
        &request_with(true),
        &script(&model, &reply(MAX_SPELLINGS + 1)),
        End::Stopped,
        true,
    );
    assert_eq!(many.message["parse"], "failed");
    assert!(
        !many.counters.retried_for_case,
        "no second reading was made"
    );
    assert_eq!(many.message["tool_calls"], json!([]));
}
