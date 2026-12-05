// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! The real replies of Qwen4-35B-A3B from host2 (`docs/tool-calling-vectors/
//! live-qwen4-35b-a3b/`, node 8.71.0, 5 December 2026) read again by the node's
//! own parser on Qwen4's vocabulary and template: each must give the final
//! message the host sent. They are the model's own writing, which differs from
//! the template's layout (no line break before a call, calls back to back).

use std::path::PathBuf;
use std::time::Instant;

use fabstir_llm_node::api::tool_calling::model::ToolCallingModel;
use fabstir_llm_node::api::tool_calling::request::{validate, Limits};
use fabstir_llm_node::api::tool_calling::serve::resolve_thinking;
use fabstir_llm_node::api::tool_calling::turn::{End, TurnParser};
use serde_json::{json, Value};

use super::vocab::{load, QWEN4};

fn live_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("TC1_LIVE_VECTORS") {
        return PathBuf::from(dir);
    }
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let here = manifest.join("docs/tool-calling-vectors/live-qwen4-35b-a3b");
    if here.is_dir() {
        here
    } else {
        // The scratch crate that includes this file sits three folders down.
        manifest.join("../../../docs/tool-calling-vectors/live-qwen4-35b-a3b")
    }
}

fn live(name: &str) -> Value {
    let path = live_dir().join(format!("{name}.json"));
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    serde_json::from_str(&text).expect("json")
}

/// A call without its id (ids are made per turn), its arguments as a JSON value.
fn calls_of(message: &Value) -> Vec<(String, Value)> {
    message["tool_calls"]
        .as_array()
        .expect("tool_calls")
        .iter()
        .map(|c| {
            let arguments = c["function"]["arguments"].as_str().expect("arguments");
            (
                c["function"]["name"].as_str().expect("name").to_string(),
                serde_json::from_str(arguments).expect("arguments are JSON"),
            )
        })
        .collect()
}

/// Read a live reply again and return the final message the node makes of it.
fn read_again(
    checked: &ToolCallingModel,
    model: &llama_cpp_2::model::LlamaModel,
    v: &Value,
) -> Value {
    let name = v["name"].as_str().unwrap();
    let mut payload = v["request"]["payload"].clone();
    // The photograph is not kept; the parse of a reply does not depend on it.
    payload.as_object_mut().unwrap().remove("images");
    let outer = json!({"type": "encrypted_message", "id": v["request"]["id"], "session_id": "s"});
    let request = validate(&outer, &payload, &Limits::default())
        .unwrap_or_else(|r| panic!("{name}: the request is valid: {} ({})", r.message, r.field));
    let thinking = resolve_thinking(
        request.thinking,
        v["source"]["host_default_thinking"].as_str(),
    );
    let vocab = model.vocab();
    let session = checked
        .session(&vocab, &request, thinking)
        .expect("session");
    let declared: Vec<String> = request
        .tools
        .iter()
        .filter_map(|t| t["function"]["name"].as_str().map(str::to_string))
        .collect();
    let parser = TurnParser::new(session, checked.protected_strings().to_vec(), declared);
    let mut parser = if request.parallel_tool_calls {
        parser
    } else {
        parser.one_call_at_a_time()
    };
    // What the model generated: the stream's text without the opener, which is
    // the end of the prompt and not part of the reply.
    let raw = v["generation"]["raw_text"].as_str().unwrap();
    let opener = v["generation"]["think_opener"].as_str().unwrap_or("");
    let reply = raw
        .strip_prefix(opener)
        .expect("the opener leads the raw text");
    let group: Vec<(Vec<u8>, i32)> = vocab
        .tokenize(reply.as_bytes(), false, true)
        .into_iter()
        .map(|token| (vocab.token_to_piece(token, true, None), token.0))
        .collect();
    let joined: Vec<u8> = group.iter().flat_map(|(b, _)| b.iter().copied()).collect();
    assert_eq!(
        String::from_utf8_lossy(&joined),
        reply,
        "{name}: the tokens are the reply"
    );
    parser.push(&group, Instant::now());
    let end = match v["generation"]["ended"].as_str().unwrap() {
        "stop" => End::Stopped,
        "length" => End::Cut,
        other => panic!("{name}: no final message after {other}"),
    };
    let (finished, _) = parser.finish(end, |first, renames| {
        checked
            .session_with_renames(first, &request, thinking, renames)
            .ok()
    });
    finished.message
}

#[test]
fn the_real_replies_of_qwen4_read_the_same_again() {
    let model = load(QWEN4);
    let checked = ToolCallingModel::load(&model).ok().expect("load check");
    let mut read = 0;
    for name in [
        "call",
        "result",
        "reasoning",
        "two",
        "two-single",
        "cut",
        "hostile",
        "image",
        "image-again",
    ] {
        let v = live(name);
        let sent = &v["message"];
        let again = read_again(&checked, &model, &v);
        for field in [
            "role",
            "content",
            "reasoning_content",
            "finish_reason",
            "parse",
        ] {
            assert_eq!(again[field], sent[field], "{name}: {field}");
        }
        assert_eq!(calls_of(&again), calls_of(sent), "{name}: the calls");
        // The changes the host sent add up to the message it sent.
        if sent["deltas_match"] == true {
            let join = |key: &str| -> String {
                v["changes"]["list"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter_map(|c| c[key].as_str())
                    .collect()
            };
            assert_eq!(
                join("content_delta"),
                sent["content"].as_str().unwrap(),
                "{name}"
            );
            assert_eq!(
                join("reasoning_content_delta"),
                sent["reasoning_content"].as_str().unwrap(),
                "{name}"
            );
        }
        read += 1;
    }
    assert_eq!(read, 9);

    // What the live run showed, pinned: these are the model's own habits.
    let call = live("call");
    assert_eq!(call["message"]["parse"], "ok");
    assert!(
        call["generation"]["raw_text"]
            .as_str()
            .unwrap()
            .contains("for you.<tool_call>"),
        "no line break before the call"
    );
    let two = live("two");
    assert_eq!(two["message"]["tool_calls"].as_array().unwrap().len(), 2);
    assert!(
        two["generation"]["raw_text"]
            .as_str()
            .unwrap()
            .contains("</tool_call><tool_call>"),
        "calls back to back"
    );
    let single = live("two-single");
    assert_eq!(single["message"]["parse"], "failed");
    assert_eq!(single["message"]["tool_calls"], json!([]));
    let cut = live("cut");
    assert_eq!(
        (
            cut["message"]["parse"].as_str(),
            cut["message"]["finish_reason"].as_str()
        ),
        (Some("partial"), Some("length"))
    );
    assert_eq!(cut["message"]["tool_calls"], json!([]));
    let reasoning = live("reasoning");
    assert!(!reasoning["message"]["reasoning_content"]
        .as_str()
        .unwrap()
        .is_empty());
    assert_eq!(reasoning["generation"]["think_opener"], "<think>");

    // The turns without a final message say why.
    assert!(live("cancel")["message"].is_null());
    assert_eq!(live("cancel")["stream_end"]["finish_reason"], "cancelled");
    assert!(
        live("plain")["message"].is_null()
            && live("plain")["changes"]["list"]
                .as_array()
                .unwrap()
                .is_empty()
    );
    for (name, code) in [
        ("refused-rule", "TOOL_CALLING_INVALID_REQUEST"),
        ("refused-old-layout", "TOOL_CALLING_UNAVAILABLE"),
        ("refused-bridge-layout", "TOOL_CALLING_UNAVAILABLE"),
    ] {
        let v = live(name);
        assert_eq!(v["error"]["code"], code, "{name}");
        assert_eq!(v["stream_end"]["tokens_used"], 0, "{name}");
        assert!(v["message"].is_null(), "{name}");
    }
}
