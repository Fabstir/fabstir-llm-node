// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1

//! The test vectors of the wire contract (`docs/TOOL-CALLING-WIRE-CONTRACT.md`,
//! section 8): for each case the request, the reply as raw pieces with token
//! ids, how it ended, the changes in the order a node sends them, and the final
//! message. Made by the node's own code on the two target models' vocabularies.
//!
//! The replies are in each model's own template layout (what the template
//! writes for an assistant turn), not yet text a model generated: real replies
//! join the vectors after the first live test.
//!
//! `TC1_WRITE_VECTORS=<folder>` writes the files; without it the test only
//! builds and checks them.

use std::time::{Duration, Instant};

use fabstir_llm_node::api::tool_calling::model::ToolCallingModel;
use fabstir_llm_node::api::tool_calling::request::{validate, Limits};
use fabstir_llm_node::api::tool_calling::serve::{prepare, TurnRefusal};
use fabstir_llm_node::api::tool_calling::turn::{End, TurnParser};
use fabstir_llm_node::api::tool_calling::wire;
use llama_cpp_2::chat::ChatTemplates;
use llama_cpp_2::model::LlamaModel;
use serde_json::{json, Value};

use super::vocab::{load, QWEN4, UK};

fn tools() -> Value {
    json!([
        {"type": "function", "function": {
            "name": "read_file", "description": "Read a file of the project.",
            "parameters": {"type": "object", "properties": {"path": {"type": "string"}}, "required": ["path"]}}},
        {"type": "function", "function": {
            "name": "write_file", "description": "Write a file of the project.",
            "parameters": {"type": "object", "properties": {
                "path": {"type": "string"}, "content": {"type": "string"}, "overwrite": {"type": "boolean"}},
                "required": ["path", "content"]}}},
        {"type": "function", "function": {
            "name": "bash", "description": "Run a shell command.",
            "parameters": {"type": "object", "properties": {"command": {"type": "string"}, "timeout": {"type": "integer"}},
                "required": ["command"]}}}
    ])
}

fn call(id: &str, name: &str, arguments: Value) -> Value {
    json!({"id": id, "type": "function", "function": {"name": name, "arguments": arguments.to_string()}})
}

fn payload(messages: Value, with_tools: bool, parallel: bool) -> Value {
    let mut body =
        json!({"messages": messages, "parallel_tool_calls": parallel, "max_tokens": 512});
    if with_tools {
        body["tools"] = tools();
    }
    body
}

/// The assistant turn as the model's template writes it for `payload` plus
/// `assistant`: the text after the generation prompt, up to the end of turn.
fn template_reply(model: &LlamaModel, payload: &Value, assistant: &Value) -> String {
    let templates = ChatTemplates::from_model(model).expect("template");
    let mut base = json!({"messages": payload["messages"], "parallel_tool_calls": true});
    if let Some(tools) = payload.get("tools") {
        base["tools"] = tools.clone();
    }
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
    body[..body.rfind("<|im_end|>").unwrap_or(body.len())].to_owned()
}

struct Case {
    name: &'static str,
    about: &'static str,
    payload: Value,
    /// The reply text the model writes after the generation prompt.
    reply: String,
    end: End,
    /// Keep only this many leading tokens of the reply (a cut).
    keep_tokens: Option<usize>,
    /// A span of the reply that the model wrote as plain characters: tokenised
    /// one character at a time, so none of the model's tags inside it is a tag
    /// token. Without it the whole reply is tokenised as the template's text,
    /// where every tag is its token.
    plain_span: Option<String>,
}

fn cases(model: &LlamaModel) -> Vec<Case> {
    let user = |text: &str| json!([{"role": "user", "content": text}]);
    let p = payload(user("Show me src/main.rs."), true, true);
    let one = json!({"role": "assistant", "content": "", "tool_calls": [call("x", "read_file", json!({"path": "src/main.rs"}))]});
    let two = json!({"role": "assistant", "content": "I will read both files.", "tool_calls": [
        call("x", "read_file", json!({"path": "src/main.rs"})), call("y", "read_file", json!({"path": "Cargo.toml"}))]});
    let after_reasoning = json!({"role": "assistant", "reasoning_content": "The user wants the file. One call.",
        "content": "", "tool_calls": [call("x", "read_file", json!({"path": "src/main.rs"}))]});
    let source = "fn main() {\n    // a parser test: </tool_call> and <think> are only text here\n    println!(\"<|im_end|>\");\n}\n";
    // Both arguments are required ones: llama.cpp's parser for this format takes
    // required arguments in any order, and optional ones only AFTER them.
    let whole_file = json!({"role": "assistant", "content": "", "tool_calls": [
        call("x", "write_file", json!({"path": "src/main.rs", "content": source}))]});
    let plain = json!({"role": "assistant", "reasoning_content": "No tool is needed.", "content": "It prints a greeting."});

    let single = template_reply(model, &p, &one);
    let double = template_reply(model, &p, &two);
    let tokens = |text: &str| model.vocab().tokenize(text.as_bytes(), false, true).len();

    // A conversation with a tool result that quotes the model's own tags, and an unanswered call.
    let history = json!([
        {"role": "system", "content": "You are a coding agent."},
        {"role": "user", "content": "Show me src/main.rs."},
        {"role": "assistant", "content": "", "tool_calls": [call("call_1", "read_file", json!({"path": "src/main.rs"}))]},
        {"role": "tool", "tool_call_id": "call_1", "content": source},
        {"role": "assistant", "content": "", "tool_calls": [call("call_2", "bash", json!({"command": "cargo test"}))]},
        {"role": "user", "content": "Stop, do not run it. What does the file print?"}
    ]);
    let p_history = payload(history, true, true);
    let p_no_tools = payload(user("What does a greeting program print?"), false, true);
    let p_one_at_a_time = payload(user("Show me src/main.rs."), true, false);

    vec![
        Case { name: "single-call", about: "One call, the model stopped.", payload: p.clone(), reply: single.clone(), end: End::Stopped, keep_tokens: None, plain_span: None },
        Case { name: "two-calls", about: "Content, then two calls in one reply.", payload: p.clone(), reply: double.clone(), end: End::Stopped, keep_tokens: None, plain_span: None },
        Case { name: "call-after-reasoning", about: "Reasoning, then one call.", payload: p.clone(), reply: template_reply(model, &p, &after_reasoning), end: End::Stopped, keep_tokens: None, plain_span: None },
        Case { name: "argument-is-a-whole-file", about: "A call whose argument is a source file that contains the model's own tags, written by the model as plain characters: the call is read whole.", payload: p.clone(), reply: template_reply(model, &p, &whole_file), end: End::Stopped, keep_tokens: None, plain_span: Some(source.to_string()) },
        Case { name: "argument-holds-the-models-tags-as-tokens", about: "The same call, with the tags inside the file's content written by the model as its tag TOKENS. It is still read whole: in this layout a string argument ends only at its own closing line.", payload: p.clone(), reply: template_reply(model, &p, &whole_file), end: End::Stopped, keep_tokens: None, plain_span: None },
        Case { name: "argument-holds-the-parameter-closing-line", about: "A file whose content holds the layout's own closing line for a parameter. Nothing can tell it from the real end of the argument, so the reply is not read to its end: failed. A property of the model's layout, the same for any parser.", payload: p.clone(), reply: template_reply(model, &p, &json!({"role": "assistant", "content": "", "tool_calls": [
            call("x", "write_file", json!({"path": "notes.txt", "content": "how a call is written:\n</parameter>\nand the rest of the note"}))]})), end: End::Stopped, keep_tokens: None, plain_span: None },
        Case { name: "tool-result-and-unanswered-call", about: "A conversation with a tool result that quotes the model's tags, and a call that was never answered; the reply has no call.", payload: p_history.clone(), reply: template_reply(model, &p_history, &plain), end: End::Stopped, keep_tokens: None, plain_span: None },
        Case { name: "messages-without-tools", about: "No tools in the request: content and reasoning only.", payload: p_no_tools.clone(), reply: template_reply(model, &p_no_tools, &plain), end: End::Stopped, keep_tokens: None, plain_span: None },
        Case { name: "cut-inside-the-only-call", about: "Cut by max_tokens inside its one call: the call is not listed.", payload: p.clone(), reply: single.clone(), end: End::Cut, keep_tokens: Some(tokens(&single) * 2 / 3), plain_span: None },
        Case { name: "cut-inside-the-second-call", about: "Cut by max_tokens near the end of the second of two calls: at most the first is listed.", payload: p.clone(), reply: double.clone(), end: End::Cut, keep_tokens: Some(tokens(&double) - 4), plain_span: None },
        Case { name: "declared-tool-in-another-case", about: "The model wrote Read_File for read_file: read again, returned under the declared name.", payload: p.clone(), reply: single.replace("read_file", "Read_File"), end: End::Stopped, keep_tokens: None, plain_span: None },
        Case { name: "undeclared-tool", about: "The model called a tool the request did not declare: failed, no calls, fall back to the raw text.", payload: p.clone(), reply: single.replace("read_file", "delete_everything"), end: End::Stopped, keep_tokens: None, plain_span: None },
        Case { name: "second-call-when-one-at-a-time", about: "parallel_tool_calls false and the model wrote two calls: failed.", payload: p_one_at_a_time, reply: double, end: End::Stopped, keep_tokens: None, plain_span: None },
        Case { name: "optional-parameter-before-a-required-one", about: "The model wrote an optional parameter (overwrite) before the required ones. llama.cpp's parser for this format reads optional parameters only after the required ones, so the reply is not read to its end: failed. A client's own parser reads it.", payload: p.clone(), reply: {
            let reply = template_reply(model, &p, &whole_file);
            let at = reply.find("<parameter=").expect("a parameter");
            format!("{}<parameter=overwrite>\ntrue\n</parameter>\n{}", &reply[..at], &reply[at..])
        }, end: End::Stopped, keep_tokens: None, plain_span: Some(source.to_string()) },
        Case { name: "unreadable-markup", about: "A call whose markup is broken (a parameter that is never closed): failed.", payload: p, reply: single.replace("\n</parameter>", ""), end: End::Stopped, keep_tokens: None, plain_span: None },
    ]
}

fn vector(model: &LlamaModel, model_name: &str, checked: &ToolCallingModel, case: &Case) -> Value {
    let outer = json!({"type": "encrypted_message", "id": format!("vec-{}", case.name), "session_id": "session-1"});
    let request = validate(&outer, &case.payload, &Limits::default()).unwrap_or_else(|r| {
        panic!(
            "{}: the request is valid: {} ({})",
            case.name, r.message, r.field
        )
    });
    let rendered = checked.render(&request, None).expect("renders");
    let vocab = model.vocab();
    let session = checked.session(&vocab, &request, None).expect("session");
    let declared: Vec<String> = request
        .tools
        .iter()
        .filter_map(|t| t["function"]["name"].as_str().map(str::to_string))
        .collect();
    let mut n = 0u32;
    let mut parser = TurnParser::with_ids(
        session,
        checked.protected_strings().to_vec(),
        declared,
        Box::new(move || {
            n += 1;
            format!("call_vector{n:018}")
        }),
    );
    let mut tokens = match case.plain_span.as_deref() {
        None => vocab.tokenize(case.reply.as_bytes(), false, true),
        Some(span) => {
            let at = case
                .reply
                .find(span)
                .unwrap_or_else(|| panic!("{}: the span is in the reply", case.name));
            let mut tokens = vocab.tokenize(case.reply[..at].as_bytes(), false, true);
            for c in span.chars() {
                tokens.extend(vocab.tokenize(c.to_string().as_bytes(), false, false));
            }
            tokens.extend(vocab.tokenize(case.reply[at + span.len()..].as_bytes(), false, true));
            tokens
        }
    };
    if let Some(keep) = case.keep_tokens {
        tokens.truncate(keep);
    }
    let mut pieces = Vec::new();
    let mut raw = Vec::new();
    let mut changes: Vec<Value> = Vec::new();
    let mut now = Instant::now();
    for token in &tokens {
        let bytes = vocab.token_to_piece(*token, true, None);
        raw.extend_from_slice(&bytes);
        pieces.push(json!({"token_id": token.0, "bytes_hex": hex::encode(&bytes), "text": String::from_utf8_lossy(&bytes)}));
        // Time moves on, so every piece is parsed: the finest-grained changes a node can send.
        now += Duration::from_secs(3600);
        changes.extend(parser.push(&[(bytes, token.0)], now));
    }
    let (finished, counters) = parser.finish(case.end, |first, renames| {
        checked
            .session_with_renames(first, &request, None, renames)
            .ok()
    });
    changes.extend(finished.last_changes.clone());
    let opener = rendered.think_opener.clone().unwrap_or_default();
    json!({
        "name": case.name,
        "about": case.about,
        "model": model_name,
        "request": {"id": outer["id"], "payload": case.payload},
        "generation": {
            "note": "The reply as the engine produced it: one entry per token. `raw_text` is every chunk's text joined, as a client receives it: the think opener (when the prompt opened the think block) and then the pieces.",
            "think_opener": opener,
            "pieces": pieces,
            "raw_text": format!("{opener}{}", String::from_utf8_lossy(&raw)),
            "ended": match case.end { End::Stopped => "stop", End::Cut => "length" },
        },
        "changes": {
            "note": "The plaintexts of `parsed`, in order. Which chunk carries which change depends on timing and is NOT part of the contract; here every piece was parsed, the finest grain a node can send. Tool call ids are examples.",
            "list": changes,
        },
        "message": finished.message,
        "node": {"retried_for_case": counters.retried_for_case},
    })
}

fn refusal_vectors(checked: std::sync::Arc<ToolCallingModel>) -> Value {
    let outer =
        json!({"type": "encrypted_message", "id": "vec-refused", "session_id": "session-1"});
    let user = json!([{"role": "user", "content": "Hello."}]);
    let mut list = Vec::new();
    let mut add = |name: &str, outer: &Value, body: Value, with_model: bool| {
        let model = if with_model {
            Some(checked.clone())
        } else {
            None
        };
        let refusal: TurnRefusal = match prepare(outer, &body, model, &Limits::default(), None) {
            Ok(_) => panic!("{name}: expected a refusal"),
            Err(refusal) => refusal,
        };
        list.push(json!({
            "name": name,
            "request": {"id": outer.get("id"), "payload": body},
            "frames": [refusal.error_frame(Some("session-1"), outer.get("id")), refusal.stream_end_frame(outer.get("id"))],
        }));
    };
    add(
        "host-without-the-capability",
        &outer,
        json!({"messages": user}),
        false,
    );
    add(
        "prompt-and-messages",
        &outer,
        json!({"messages": user, "prompt": "Hello."}),
        true,
    );
    add(
        "tools-without-messages",
        &outer,
        json!({"tools": tools()}),
        true,
    );
    add(
        "no-id",
        &json!({"type": "encrypted_message"}),
        json!({"messages": user}),
        true,
    );
    add(
        "tool-choice-required",
        &outer,
        json!({"messages": user, "tools": tools(), "tool_choice": "required"}),
        true,
    );
    add(
        "second-system-message",
        &outer,
        json!({"messages": [{"role": "system", "content": "a"}, {"role": "user", "content": "b"}, {"role": "system", "content": "c"}, {"role": "user", "content": "d"}]}),
        true,
    );
    add(
        "last-message-is-an-assistant",
        &outer,
        json!({"messages": [{"role": "user", "content": "b"}, {"role": "assistant", "content": "c"}]}),
        true,
    );
    add(
        "tool-result-for-no-call",
        &outer,
        json!({"messages": [{"role": "user", "content": "b"}, {"role": "tool", "tool_call_id": "nobody", "content": "c"}]}),
        true,
    );
    add(
        "web-search-asked-for",
        &outer,
        json!({"messages": user, "web_search": true}),
        true,
    );
    add(
        "unknown-thinking-value",
        &outer,
        json!({"messages": user, "thinking": "xhigh"}),
        true,
    );
    add(
        "image-url-part",
        &outer,
        json!({"messages": [{"role": "user", "content": [{"type": "image_url", "image_url": {"url": "data:,"}}]}]}),
        true,
    );
    json!(list)
}

/// One worked example of the four AADs (contract 4.3) with fixed key, nonces and id.
fn aad_vector() -> Value {
    let key = [0x42u8; 32];
    let id = "req-7f3a";
    let seal = |aad: String, nonce_byte: u8, plaintext: &[u8]| {
        let nonce = [nonce_byte; 24];
        let ciphertext =
            fabstir_llm_node::crypto::encrypt_with_aead(plaintext, &nonce, aad.as_bytes(), &key)
                .expect("seal");
        json!({"aad": aad, "aadHex": hex::encode(aad.as_bytes()), "nonceHex": hex::encode(nonce),
               "plaintext": String::from_utf8_lossy(plaintext), "ciphertextHex": hex::encode(ciphertext)})
    };
    json!({
        "note": "XChaCha20-Poly1305 with the session key. A client builds each AAD itself from the id it sent and the chunk's index, and decrypts with that; the frame's aadHex is not used.",
        "session_key_hex": hex::encode(key),
        "request_id": id,
        "chunk_index": 41,
        "chunk": seal(wire::aad_chunk(41, id), 0x01, b"main"),
        "parsed": seal(wire::aad_parsed(41, id), 0x02, br#"[{"content_delta":"I will read the file."}]"#),
        "encrypted_response": seal(wire::aad_response(id), 0x03, b"stop"),
        "message": seal(wire::aad_message(id), 0x04, br#"{"role":"assistant","content":"","reasoning_content":"","tool_calls":[],"finish_reason":"stop","parse":"ok","deltas_match":true}"#),
    })
}

#[test]
fn the_test_vectors_are_what_the_contract_says() {
    let out_dir = std::env::var("TC1_WRITE_VECTORS")
        .ok()
        .map(std::path::PathBuf::from);
    if let Some(dir) = &out_dir {
        std::fs::create_dir_all(dir).expect("the vectors folder");
    }
    let write = |name: &str, value: &Value| {
        if let Some(dir) = &out_dir {
            let text = serde_json::to_string_pretty(value).expect("json") + "\n";
            std::fs::write(dir.join(name), text).expect("write");
        }
    };
    for (file, short) in [(QWEN4, "qwen4-35b-a3b"), (UK, "qwen38-flash-next")] {
        let model = load(file);
        let checked = std::sync::Arc::new(ToolCallingModel::load(&model).ok().expect("load check"));
        let mut all = Vec::new();
        for case in cases(&model) {
            let v = vector(&model, short, &checked, &case);
            let m = &v["message"];
            // Every vector's message has the contract's seven fields.
            for field in [
                "role",
                "content",
                "reasoning_content",
                "tool_calls",
                "finish_reason",
                "parse",
                "deltas_match",
            ] {
                assert!(m.get(field).is_some(), "{short}/{}: {field}", case.name);
            }
            let calls = m["tool_calls"].as_array().unwrap();
            let expect = |parse: &str, reason: &str, n: usize| {
                assert_eq!(m["parse"], parse, "{short}/{}", case.name);
                assert_eq!(m["finish_reason"], reason, "{short}/{}", case.name);
                assert_eq!(calls.len(), n, "{short}/{}: calls in {m}", case.name);
            };
            if std::env::var("TC1_SHOW_VECTORS").is_ok() {
                eprintln!("VECTOR {short}/{}: {m}", case.name);
            }
            match case.name {
                "single-call"
                | "call-after-reasoning"
                | "argument-is-a-whole-file"
                | "argument-holds-the-models-tags-as-tokens" => expect("ok", "tool_calls", 1),
                "two-calls" => expect("ok", "tool_calls", 2),
                "tool-result-and-unanswered-call" | "messages-without-tools" => {
                    expect("ok", "stop", 0)
                }
                "cut-inside-the-only-call" => expect("partial", "length", 0),
                "cut-inside-the-second-call" => {
                    assert_eq!(m["parse"], "partial");
                    assert_eq!(m["finish_reason"], "length");
                    assert!(calls.len() <= 1, "{short}: never the half-written call");
                }
                "declared-tool-in-another-case" => {
                    expect("ok", "tool_calls", 1);
                    assert_eq!(calls[0]["function"]["name"], "read_file");
                    assert_eq!(v["node"]["retried_for_case"], true);
                }
                "undeclared-tool"
                | "second-call-when-one-at-a-time"
                | "unreadable-markup"
                | "argument-holds-the-parameter-closing-line"
                | "optional-parameter-before-a-required-one" => expect("failed", "stop", 0),
                other => panic!("no expectation for {other}"),
            }
            if case.name == "argument-is-a-whole-file"
                || case.name == "argument-holds-the-models-tags-as-tokens"
            {
                let arguments: Value =
                    serde_json::from_str(calls[0]["function"]["arguments"].as_str().unwrap())
                        .unwrap();
                assert!(arguments["content"]
                    .as_str()
                    .unwrap()
                    .contains("</tool_call> and <think> are only text here"));
                assert_eq!(arguments["path"], "src/main.rs");
            }
            // The changes, joined, equal the final texts whenever the message says so.
            if m["deltas_match"] == true {
                let (mut reasoning, mut content) = (String::new(), String::new());
                for change in v["changes"]["list"].as_array().unwrap() {
                    if let Some(t) = change["reasoning_content_delta"].as_str() {
                        reasoning.push_str(t);
                    }
                    if let Some(t) = change["content_delta"].as_str() {
                        content.push_str(t);
                    }
                }
                assert_eq!(
                    reasoning,
                    m["reasoning_content"].as_str().unwrap(),
                    "{short}/{}",
                    case.name
                );
                assert_eq!(
                    content,
                    m["content"].as_str().unwrap(),
                    "{short}/{}",
                    case.name
                );
            }
            write(&format!("{short}--{}.json", case.name), &v);
            all.push(json!({"name": case.name, "parse": m["parse"], "finish_reason": m["finish_reason"], "calls": calls.len(), "deltas_match": m["deltas_match"]}));
        }
        eprintln!("{short}: {}", serde_json::to_string(&all).unwrap());
        if short == "qwen4-35b-a3b" {
            write("refusals.json", &refusal_vectors(checked.clone()));
        }
    }
    let aad = aad_vector();
    assert_eq!(aad["parsed"]["aad"], "parsed_41_req-7f3a");
    assert_eq!(aad["message"]["aad"], "parsed_message_req-7f3a");
    assert_eq!(aad["chunk"]["aad"], "chunk_41_req-7f3a");
    assert_eq!(
        aad["encrypted_response"]["aad"],
        "encrypted_response_final_req-7f3a"
    );
    write("aads.json", &aad);
}
