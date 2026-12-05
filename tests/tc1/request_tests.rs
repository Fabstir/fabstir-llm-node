// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1

//! Tests of the tool calling request check (contract sections 3 and 5).

use fabstir_llm_node::api::tool_calling::request::*;
use serde_json::{json, Value};

fn outer() -> Value {
    json!({ "type": "encrypted_message", "id": "req-1" })
}

fn user(text: &str) -> Value {
    json!({ "role": "user", "content": text })
}

fn tool(name: &str) -> Value {
    json!({ "type": "function", "function": { "name": name, "description": "d",
        "parameters": { "type": "object", "properties": {} } } })
}

fn run(payload: Value) -> Result<ToolRequest, Refusal> {
    validate(&outer(), &payload, &Limits::default())
}

fn ok(payload: Value) -> ToolRequest {
    run(payload).expect("expected the request to be accepted")
}

fn refused(payload: Value, field: &str) {
    let r = run(payload).expect_err("expected a refusal");
    assert_eq!(r.code, CODE_INVALID_REQUEST);
    assert_eq!(r.field, field);
}

fn msgs(m: Vec<Value>) -> Value {
    json!({ "messages": m })
}

/// A value of `depth` nested containers (an object chain ending in an empty object).
fn nest(depth: usize) -> Value {
    let mut v = json!({});
    for _ in 1..depth {
        v = json!({ "x": v });
    }
    v
}

/// Takes a deep chain apart without recursion.
fn dismantle(mut v: Value) {
    loop {
        v = match v {
            Value::Object(mut m) => match m.remove("x").or_else(|| m.remove("parameters")) {
                Some(next) => next,
                None => return,
            },
            _ => return,
        };
    }
}

fn agent_conversation() -> Value {
    json!({
        "model": "m", "max_tokens": 100, "thinking": "low", "parallel_tool_calls": false,
        "tool_choice": "none",
        "tools": [tool("read_file"), tool("list_dir")],
        "messages": [
            { "role": "system", "content": "You are a coding agent." },
            { "role": "user", "content": [{ "type": "text", "text": "Look" }, { "type": "text", "text": "here" }] },
            { "role": "assistant", "content": null, "reasoning_content": "plan",
              "tool_calls": [
                { "id": "call_1", "type": "function", "function": { "name": "read_file", "arguments": "{ \"path\" : \"a.rs\" }" } },
                { "id": "toolu_2", "function": { "name": "list_dir", "arguments": "" } } ] },
            { "role": "tool", "tool_call_id": "call_1", "content": "fn main() {}" },
            { "role": "tool", "tool_call_id": "toolu_2", "content": [{ "type": "text", "text": "a.rs" }] },
            { "role": "user", "content": "Thanks" }
        ],
        "images": [{ "data": "aGVsbG8=", "format": "png" }, { "data": "aGk=", "format": "png", "message": 1 }]
    })
}

#[test]
fn accepts_a_realistic_agent_conversation() {
    let r = ok(agent_conversation());
    assert_eq!(r.id, "req-1");
    assert_eq!(r.tool_choice, ToolChoice::None);
    assert!(!r.parallel_tool_calls);
    assert_eq!(r.thinking, Some(Thinking::Low));
    assert_eq!(r.tools, vec![tool("read_file"), tool("list_dir")]);
    assert_eq!(
        r.messages,
        vec![
            json!({ "role": "system", "content": "You are a coding agent." }),
            json!({ "role": "user", "content": "Look\nhere" }),
            json!({ "role": "assistant", "content": "", "reasoning_content": "plan", "tool_calls": [
                { "id": "call_1", "type": "function", "function": { "name": "read_file", "arguments": "{\"path\":\"a.rs\"}" } },
                { "id": "toolu_2", "type": "function", "function": { "name": "list_dir", "arguments": "{}" } } ] }),
            json!({ "role": "tool", "tool_call_id": "call_1", "content": "fn main() {}" }),
            json!({ "role": "tool", "tool_call_id": "toolu_2", "content": "a.rs" }),
            json!({ "role": "user", "content": "Thanks" }),
        ]
    );
    assert_eq!(
        r.images,
        vec![
            ImageRef {
                image: 0,
                message: 5
            },
            ImageRef {
                image: 1,
                message: 1
            }
        ]
    );
}

#[test]
fn defaults_when_optional_fields_are_absent() {
    let r = ok(msgs(vec![user("hi")]));
    assert_eq!(r.tool_choice, ToolChoice::Auto);
    assert!(r.parallel_tool_calls);
    assert_eq!(r.thinking, None);
    assert!(r.tools.is_empty() && r.images.is_empty());
}

#[test]
fn is_messages_request_looks_for_messages_or_tools() {
    assert!(is_messages_request(&json!({ "messages": [] })));
    // An empty or null tools list with NO prompt is refused by name on this path;
    // on the `prompt` path its JSON text would be answered and billed.
    assert!(is_messages_request(&json!({ "tools": [] })));
    assert!(is_messages_request(&json!({ "tools": null })));
    assert!(is_messages_request(
        &json!({ "tools": [], "messages": null })
    ));
    assert!(validate(
        &json!({ "id": "r" }),
        &json!({ "tools": [] }),
        &Limits::default()
    )
    .is_err());
    assert!(is_messages_request(
        &json!({ "tools": [{ "type": "function" }] })
    ));
    assert!(!is_messages_request(&json!({ "prompt": "hi" })));
    assert!(!is_messages_request(&json!("messages")));
}

#[test]
fn rule01_payload_must_be_an_object() {
    refused(json!(["messages"]), "payload");
    ok(msgs(vec![user("hi")]));
}

#[test]
fn rule02_prompt_with_messages_and_tools_without_messages() {
    refused(json!({ "prompt": "p", "messages": [user("hi")] }), "prompt");
    refused(json!({ "prompt": "p", "tools": [tool("a")] }), "tools");
    ok(json!({ "messages": [user("hi")], "tools": [tool("a")] }));
}

#[test]
fn rule03_id() {
    let p = msgs(vec![user("hi")]);
    let l = Limits::default();
    for bad in [
        json!({}),
        json!({ "id": 7 }),
        json!({ "id": "" }),
        json!({ "id": "a".repeat(129) }),
    ] {
        assert_eq!(validate(&bad, &p, &l).unwrap_err().field, "id");
    }
    let r = validate(&json!({ "id": "é".repeat(64) }), &p, &l).unwrap();
    assert_eq!(r.id.len(), 128);
    assert!(validate(&json!({ "id": format!("a{}", "é".repeat(64)) }), &p, &l).is_err());
}

#[test]
fn rule04_messages_array_size() {
    refused(json!({ "messages": [] }), "messages");
    refused(json!({ "messages": "hi" }), "messages");
    refused(json!({ "messages": [user("a"), "b"] }), "messages[]");
    let many: Vec<Value> = (0..2000).map(|_| user("a")).collect();
    ok(msgs(many.clone()));
    let mut more = many;
    more.push(user("a"));
    refused(msgs(more), "messages");
}

#[test]
fn rule05_roles() {
    for role in ["developer", "function", "", "User"] {
        refused(
            msgs(vec![json!({ "role": role, "content": "x" }), user("a")]),
            "messages[].role",
        );
    }
    refused(msgs(vec![json!({ "content": "x" })]), "messages[].role");
    ok(msgs(vec![
        json!({ "role": "assistant", "content": "x" }),
        user("a"),
    ]));
}

#[test]
fn rule06_one_system_message_first() {
    let sys = json!({ "role": "system", "content": "s" });
    ok(msgs(vec![sys.clone(), user("a")]));
    refused(
        msgs(vec![user("a"), sys.clone(), user("b")]),
        "messages[].role",
    );
    refused(msgs(vec![sys.clone(), sys, user("b")]), "messages[].role");
}

#[test]
fn rule07_content() {
    let parts = json!([{ "type": "text", "text": "a" }, { "type": "text", "text": "b" }]);
    assert_eq!(
        ok(msgs(vec![json!({ "role": "user", "content": parts })])).messages[0]["content"],
        "a\nb"
    );
    let img = json!([{ "type": "image_url", "image_url": { "url": "x" } }]);
    refused(
        msgs(vec![json!({ "role": "user", "content": img })]),
        "messages[].content",
    );
    refused(
        msgs(vec![
            json!({ "role": "user", "content": [{ "type": "text", "text": 1 }] }),
        ]),
        "messages[].content",
    );
    refused(
        msgs(vec![
            json!({ "role": "user", "content": [{ "type": "image_url", "text": "x" }] }),
        ]),
        "messages[].content",
    );
    refused(
        msgs(vec![json!({ "role": "user", "content": 5 })]),
        "messages[].content",
    );
    for role in ["system", "user"] {
        refused(
            msgs(vec![json!({ "role": role, "content": null }), user("a")]),
            "messages[].content",
        );
        refused(
            msgs(vec![json!({ "role": role }), user("a")]),
            "messages[].content",
        );
    }
    let call =
        json!({ "role": "assistant", "tool_calls": [{ "id": "c", "function": { "name": "f" } }] });
    refused(
        msgs(vec![
            user("a"),
            call.clone(),
            json!({ "role": "tool", "tool_call_id": "c" }),
        ]),
        "messages[].content",
    );
    let r = ok(msgs(vec![
        user("a"),
        call,
        json!({ "role": "tool", "tool_call_id": "c", "content": "" }),
    ]));
    assert_eq!(r.messages[1]["content"], "");
}

fn with_call(call: Value) -> Value {
    msgs(vec![
        user("a"),
        json!({ "role": "assistant", "content": "", "tool_calls": [call] }),
        user("b"),
    ])
}

fn call_args(args: Value) -> Value {
    json!({ "id": "c1", "function": { "name": "f", "arguments": args } })
}

#[test]
fn rule08_assistant_fields_and_arguments() {
    let args = |a: Value| {
        ok(with_call(call_args(a))).messages[1]["tool_calls"][0]["function"]["arguments"].clone()
    };
    assert_eq!(args(json!("")), json!("{}"));
    assert_eq!(args(json!(null)), json!("{}"));
    assert_eq!(args(json!("{\"a\": [1, 2]}")), json!("{\"a\":[1,2]}"));
    let f = "messages[].tool_calls[].function.arguments";
    for bad in [
        json!("[1]"),
        json!("3"),
        json!("\"s\""),
        json!("{"),
        json!({ "a": 1 }),
    ] {
        refused(with_call(call_args(bad)), f);
    }
    refused(
        with_call(json!({ "id": "", "function": { "name": "f" } })),
        "messages[].tool_calls[].id",
    );
    refused(
        with_call(json!({ "id": "a".repeat(129), "function": { "name": "f" } })),
        "messages[].tool_calls[].id",
    );
    ok(with_call(
        json!({ "id": "a".repeat(128), "function": { "name": "f" } }),
    ));
    refused(
        with_call(json!({ "id": "c", "function": { "name": "" } })),
        "messages[].tool_calls[].function.name",
    );
    refused(
        with_call(json!({ "id": "c" })),
        "messages[].tool_calls[].function",
    );
    refused(
        with_call(json!({ "id": "c", "type": "tool", "function": { "name": "f" } })),
        "messages[].tool_calls[].type",
    );
    let reasoning = |r: Value| {
        msgs(vec![
            user("a"),
            json!({ "role": "assistant", "content": "", "reasoning_content": r }),
            user("b"),
        ])
    };
    refused(reasoning(json!(1)), "messages[].reasoning_content");
    ok(reasoning(json!("why")));
    refused(
        msgs(vec![
            user("a"),
            json!({ "role": "assistant", "tool_calls": {} }),
            user("b"),
        ]),
        "messages[].tool_calls",
    );
}

#[test]
fn rule09_call_ids_unique() {
    let a = |ids: [&str; 2]| {
        msgs(vec![
            user("a"),
            json!({ "role": "assistant", "content": "", "tool_calls": [{ "id": ids[0], "function": { "name": "f" } }] }),
            user("b"),
            json!({ "role": "assistant", "content": "", "tool_calls": [{ "id": ids[1], "function": { "name": "f" } }] }),
            user("c"),
        ])
    };
    ok(a(["x", "y"]));
    refused(a(["x", "x"]), "messages[].tool_calls[].id");
}

#[test]
fn rule10_tool_results_match_earlier_calls() {
    let asst = json!({ "role": "assistant", "content": "", "tool_calls": [{ "id": "c1", "function": { "name": "f" } }] });
    let res = |id: &str| json!({ "role": "tool", "tool_call_id": id, "content": "r" });
    ok(msgs(vec![user("a"), asst.clone(), res("c1")]));
    ok(msgs(vec![user("a"), asst.clone(), user("never mind")]));
    refused(
        msgs(vec![user("a"), asst.clone(), res("c2")]),
        "messages[].tool_call_id",
    );
    refused(
        msgs(vec![user("a"), res("c1"), asst.clone(), user("b")]),
        "messages[].tool_call_id",
    );
    refused(
        msgs(vec![user("a"), asst.clone(), res("c1"), res("c1")]),
        "messages[].tool_call_id",
    );
    refused(
        msgs(vec![
            user("a"),
            asst,
            json!({ "role": "tool", "content": "r" }),
        ]),
        "messages[].tool_call_id",
    );
}

#[test]
fn rule11_last_message_user_or_tool() {
    refused(
        msgs(vec![
            user("a"),
            json!({ "role": "assistant", "content": "pre" }),
        ]),
        "messages",
    );
    refused(
        msgs(vec![json!({ "role": "system", "content": "s" })]),
        "messages",
    );
    ok(msgs(vec![
        json!({ "role": "system", "content": "s" }),
        user("a"),
    ]));
}

fn with_tools(tools: Vec<Value>) -> Value {
    json!({ "messages": [user("a")], "tools": tools })
}

#[test]
fn rule12_tools() {
    let many: Vec<Value> = (0..128).map(|i| tool(&format!("t{i}"))).collect();
    ok(with_tools(many.clone()));
    let mut more = many;
    more.push(tool("t128"));
    refused(with_tools(more), "tools");
    refused(
        with_tools(vec![tool("a"), tool("a")]),
        "tools[].function.name",
    );
    refused(
        with_tools(vec![
            json!({ "type": "function", "function": { "name": "" } }),
        ]),
        "tools[].function.name",
    );
    refused(
        with_tools(vec![json!({ "type": "fn", "function": { "name": "a" } })]),
        "tools[].type",
    );
    refused(
        with_tools(vec![json!({ "type": "function" })]),
        "tools[].function",
    );
    refused(
        with_tools(vec![
            json!({ "type": "function", "function": { "name": "a", "description": 1 } }),
        ]),
        "tools[].function.description",
    );
    refused(
        with_tools(vec![
            json!({ "type": "function", "function": { "name": "a", "parameters": [] } }),
        ]),
        "tools[].function.parameters",
    );
    ok(with_tools(vec![
        json!({ "type": "function", "function": { "name": "a" } }),
    ]));
    refused(json!({ "messages": [user("a")], "tools": {} }), "tools");
    // $ref must point inside the schema.
    let r = |s: &str| {
        with_tools(vec![json!({ "type": "function", "function": { "name": "a",
        "parameters": { "type": "object", "properties": { "p": { "anyOf": [{ "$ref": s }] } } } } })])
    };
    ok(r("#/$defs/x"));
    refused(
        r("https://example.com/s.json"),
        "tools[].function.parameters",
    );
    refused(r("other.json#/x"), "tools[].function.parameters");
}

#[test]
fn rule12_tool_definition_bytes() {
    let sized = |n: usize| {
        let base = json!([{ "type": "function", "function": { "name": "a", "description": "" } }]);
        let len = serde_json::to_vec(&base).unwrap().len();
        with_tools(vec![
            json!({ "type": "function", "function": { "name": "a", "description": "d".repeat(n - len) } }),
        ])
    };
    ok(sized(256 * 1024));
    refused(sized(256 * 1024 + 1), "tools");
}

#[test]
fn rule13_tool_choice() {
    ok(json!({ "messages": [user("a")], "tool_choice": "auto" }));
    ok(json!({ "messages": [user("a")], "tool_choice": null }));
    for bad in [
        json!("required"),
        json!({ "type": "function", "function": { "name": "f" } }),
        json!("AUTO"),
        json!(1),
    ] {
        refused(
            json!({ "messages": [user("a")], "tool_choice": bad }),
            "tool_choice",
        );
    }
}

#[test]
fn rule14_parallel_tool_calls() {
    assert!(
        ok(json!({ "messages": [user("a")], "parallel_tool_calls": true })).parallel_tool_calls
    );
    refused(
        json!({ "messages": [user("a")], "parallel_tool_calls": "false" }),
        "parallel_tool_calls",
    );
}

#[test]
fn rule15_thinking() {
    let t = |v: Value| run(json!({ "messages": [user("a")], "thinking": v }));
    let want = [
        ("enabled", Thinking::Enabled),
        ("disabled", Thinking::Disabled),
        ("low", Thinking::Low),
        ("medium", Thinking::Medium),
        ("high", Thinking::High),
    ];
    for (s, e) in want {
        assert_eq!(t(json!(s)).unwrap().thinking, Some(e));
    }
    assert_eq!(t(json!(null)).unwrap().thinking, None);
    for bad in [json!("xhigh"), json!("High"), json!(true), json!("")] {
        assert_eq!(t(bad).unwrap_err().field, "thinking");
    }
}

#[test]
fn rule16_depth() {
    // messages array (1) > message (2) > content parts array (3) > part (4) > ... nest.
    let deep = |d: usize| {
        msgs(vec![
            json!({ "role": "user", "content": "a", "extra": nest(d - 2) }),
        ])
    };
    ok(deep(64));
    refused(deep(65), "messages");
    // tools array (1) > tool (2) > function (3) > parameters (4).
    let deep_tool = |d: usize| {
        with_tools(vec![
            json!({ "type": "function", "function": { "name": "a", "parameters": nest(d - 3) } }),
        ])
    };
    ok(deep_tool(64));
    refused(deep_tool(65), "tools");
}

/// Wraps `v` as the only value of `key` in a new object, moving it (json! would copy it recursively).
fn wrap(key: &str, v: Value) -> Value {
    let mut m = serde_json::Map::new();
    m.insert(key.to_string(), v);
    Value::Object(m)
}

#[test]
fn a_deeply_nested_request_does_not_overflow_the_stack() {
    let mut v = json!({});
    for _ in 0..100_000 {
        v = wrap("x", v);
    }
    let mut function = wrap("parameters", v);
    function["name"] = json!("a");
    let mut t = wrap("function", function);
    t["type"] = json!("function");
    let mut payload = wrap("tools", Value::Array(vec![t]));
    payload["messages"] = json!([user("a")]);
    let r = validate(&outer(), &payload, &Limits::default()).unwrap_err();
    assert_eq!((r.code, r.field), (CODE_INVALID_REQUEST, "tools"));
    dismantle(payload["tools"][0]["function"]["parameters"].take());
}

#[test]
fn rule17_fields_of_other_features() {
    let p = |extra: Value| {
        let mut base = msgs(vec![user("a")]);
        base.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        base
    };
    let passes = [
        json!({ "web_search": false, "search_queries": null, "max_searches": 5 }),
        json!({ "search_queries": [], "history_compaction": false, "mediaFormats": [] }),
        json!({ "web_search": null, "history_compaction": null, "mediaFormats": {} }),
    ];
    let refusals = [
        (json!({ "web_search": true }), "web_search"),
        (json!({ "search_queries": ["q"] }), "search_queries"),
        (json!({ "history_compaction": true }), "history_compaction"),
        (
            json!({ "history_compaction": { "keep": 2 } }),
            "history_compaction",
        ),
        (json!({ "mediaFormats": ["mp4"] }), "mediaFormats"),
        (
            json!({ "mediaFormats": { "video": "mp4" } }),
            "mediaFormats",
        ),
    ];
    let l = Limits::default();
    for good in passes.iter() {
        let mut o = outer();
        o.as_object_mut()
            .unwrap()
            .extend(good.as_object().unwrap().clone());
        validate(&o, &p(good.clone()), &l).expect("must pass");
    }
    for (bad, field) in refusals.iter() {
        assert_eq!(run(p(bad.clone())).unwrap_err().field, *field, "payload");
        let mut o = outer();
        o.as_object_mut()
            .unwrap()
            .extend(bad.as_object().unwrap().clone());
        assert_eq!(
            validate(&o, &msgs(vec![user("a")]), &l).unwrap_err().field,
            *field,
            "outer"
        );
    }
}

fn img(message: Option<usize>, data: &str) -> Value {
    match message {
        Some(m) => json!({ "data": data, "format": "png", "message": m }),
        None => json!({ "data": data, "format": "png" }),
    }
}

fn with_images(m: Vec<Value>, images: Vec<Value>) -> Value {
    json!({ "messages": m, "images": images })
}

fn too_many(p: Value) {
    let r = run(p).expect_err("expected a refusal");
    assert_eq!((r.code, r.field), (CODE_IMAGE_TOO_MANY, "images"));
}

#[test]
fn rule18_images_placement() {
    let conv = || {
        vec![
            user("a"),
            json!({ "role": "assistant", "content": "x" }),
            user("b"),
            json!({ "role": "assistant", "content": "y" }),
            user("c"),
        ]
    };
    assert!(ok(json!({ "messages": conv(), "images": null }))
        .images
        .is_empty());
    let r = ok(with_images(
        conv(),
        vec![img(Some(0), "aA=="), img(None, "aA==")],
    ));
    assert_eq!(
        r.images,
        vec![
            ImageRef {
                image: 0,
                message: 0
            },
            ImageRef {
                image: 1,
                message: 4
            }
        ]
    );
    refused(
        with_images(conv(), vec![img(Some(1), "aA==")]),
        "images[].message",
    );
    refused(
        with_images(conv(), vec![img(Some(5), "aA==")]),
        "images[].message",
    );
    refused(
        with_images(
            conv(),
            vec![json!({ "data": "aA==", "format": "png", "message": -1 })],
        ),
        "images[].message",
    );
    refused(
        with_images(conv(), vec![json!({ "data": 1, "format": "png" })]),
        "images[].data",
    );
    refused(
        with_images(conv(), vec![json!({ "data": "aA==" })]),
        "images[].format",
    );
    let tool_end = vec![
        json!({ "role": "system", "content": "s" }),
        json!({ "role": "assistant", "content": "", "tool_calls": [{ "id": "c", "function": { "name": "f" } }] }),
        json!({ "role": "tool", "tool_call_id": "c", "content": "r" }),
    ];
    refused(with_images(tool_end, vec![img(None, "aA==")]), "images");
}

#[test]
fn rule18_image_limits() {
    let conv = || vec![user("a"), user("b"), user("c")];
    ok(with_images(
        conv(),
        (0..8).map(|_| img(Some(0), "aA==")).collect(),
    ));
    too_many(with_images(
        conv(),
        (0..9).map(|_| img(Some(0), "aA==")).collect(),
    ));
    too_many(with_images(
        conv(),
        (0..9).map(|_| img(None, "aA==")).collect(),
    ));
    let spread = |n: usize| with_images(conv(), (0..n).map(|i| img(Some(i % 3), "aA==")).collect());
    ok(spread(16));
    too_many(spread(17));
    // 40,000,000 decoded bytes is the limit; it is computed from the base64 length, padding counted.
    let big = |s: String| with_images(conv(), vec![img(None, &s)]);
    ok(big(format!("{}AA==", "A".repeat(53_333_332))));
    too_many(big(format!("{}AAA=", "A".repeat(53_333_332))));
}

#[test]
fn refusals_never_quote_content() {
    let m = "S3CR3T-MARKER";
    let s = |x: &str| format!("{m}{x}");
    let call = |id: String, args: String| {
        json!({ "role": "assistant", "content": s("c"), "reasoning_content": s("r"),
        "tool_calls": [{ "id": id, "type": "function", "function": { "name": s("n"), "arguments": args } }] })
    };
    let t = json!({ "type": "function", "function": { "name": s("t"), "description": s("d"), "parameters": { "$ref": s("") } } });
    let cases = vec![
        json!({ "prompt": s(""), "messages": [user(&s(""))] }),
        msgs(vec![json!({ "role": s(""), "content": s("") })]),
        msgs(vec![
            user(&s("")),
            json!({ "role": "system", "content": s("") }),
            user(&s("")),
        ]),
        msgs(vec![
            json!({ "role": "user", "content": [{ "type": s(""), "text": s("") }] }),
        ]),
        msgs(vec![user(&s("")), call(s("i"), s("[")), user(&s(""))]),
        msgs(vec![
            user(&s("")),
            call(s("i"), "{}".into()),
            call(s("i"), "{}".into()),
            user(&s("")),
        ]),
        msgs(vec![
            user(&s("")),
            call(s("i"), "{}".into()),
            json!({ "role": "tool", "tool_call_id": s("j"), "content": s("") }),
        ]),
        msgs(vec![user(&s("")), call(s("i"), "{}".into())]),
        json!({ "messages": [user(&s(""))], "tools": [t.clone()] }),
        json!({ "messages": [user(&s(""))], "tools": [t.clone(), t] }),
        json!({ "messages": [user(&s(""))], "tool_choice": s("") }),
        json!({ "messages": [user(&s(""))], "thinking": s("") }),
        json!({ "messages": [user(&s(""))], "web_search": true, "search_queries": [s("")] }),
        json!({ "messages": [user(&s(""))], "images": [{ "data": s(""), "format": s(""), "message": 9 }] }),
        json!({ "messages": [user(&s(""))], "images": (0..9).map(|_| json!({ "data": s(""), "format": s("") })).collect::<Vec<_>>() }),
        json!({ "messages": [{ "role": "user", "content": s(""), "deep": nest(70) }] }),
    ];
    let l = Limits::default();
    for (i, c) in cases.into_iter().enumerate() {
        for o in [json!({ "id": s("") }), json!({ "id": s("x").repeat(20) })] {
            let r = validate(&o, &c, &l).expect_err("every case must be refused");
            assert!(
                !r.message.contains(m) && !r.field.contains(m),
                "case {i} quoted content"
            );
            assert!(!r.message.contains("S3CR3T"), "case {i}");
        }
    }
}

#[test]
fn tools_are_rebuilt_with_only_the_defined_keys() {
    // A template prints the whole tool object as JSON, so nothing the node does
    // not know may stay in it.
    let request = validate(
        &json!({ "id": "r1" }),
        &json!({
            "messages": [{ "role": "user", "content": "Go." }],
            "tools": [{
                "type": "function",
                "strict": true,
                "cache_control": { "note": "S3CR3T-MARKER" },
                "function": {
                    "name": "read_file",
                    "description": "Reads a file.",
                    "parameters": { "type": "object", "properties": { "path": { "type": "string" } } },
                    "x-extra": "S3CR3T-MARKER"
                }
            }]
        }),
        &Limits::default(),
    )
    .expect("accepted");
    assert_eq!(
        request.tools,
        vec![json!({
            "type": "function",
            "function": {
                "name": "read_file",
                "description": "Reads a file.",
                "parameters": { "type": "object", "properties": { "path": { "type": "string" } } }
            }
        })]
    );
}

#[test]
fn null_and_empty_fields_beside_a_prompt_keep_the_prompt_path() {
    // A client that always writes these on a plain prompt is not a tool request.
    assert!(!is_messages_request(
        &json!({ "prompt": "hi", "tools": [] })
    ));
    assert!(!is_messages_request(
        &json!({ "prompt": "hi", "tools": null })
    ));
    assert!(!is_messages_request(
        &json!({ "prompt": "hi", "messages": null })
    ));
    assert!(!is_messages_request(&json!("not an object")));
    // These are tool requests (and a `tools` that is not an array is refused by name there).
    assert!(is_messages_request(&json!({ "messages": [] })));
    assert!(is_messages_request(
        &json!({ "prompt": "hi", "tools": [{ "type": "function" }] })
    ));
    assert!(is_messages_request(
        &json!({ "prompt": "hi", "tools": "x" })
    ));
}

#[test]
fn thinking_is_read_from_the_outer_frame_when_the_payload_has_none() {
    let messages = json!([{ "role": "user", "content": "Go." }]);
    let read = |outer: Value, payload: Value| {
        validate(&outer, &payload, &Limits::default())
            .unwrap_or_else(|r| panic!("{}", r.message))
            .thinking
    };
    assert_eq!(
        read(json!({ "id": "r" }), json!({ "messages": messages })),
        None
    );
    assert_eq!(
        read(
            json!({ "id": "r", "thinking": "low" }),
            json!({ "messages": messages })
        ),
        Some(Thinking::Low)
    );
    // The payload's own value wins.
    assert_eq!(
        read(
            json!({ "id": "r", "thinking": "low" }),
            json!({ "messages": messages, "thinking": "high" })
        ),
        Some(Thinking::High)
    );
    // An unknown value on the outer frame is refused like one in the payload.
    let refused = validate(
        &json!({ "id": "r", "thinking": "xhigh" }),
        &json!({ "messages": messages }),
        &Limits::default(),
    )
    .unwrap_err();
    assert_eq!(refused.field, "thinking");
}

#[test]
fn the_depth_limit_holds_inside_a_calls_arguments() {
    let nested = |levels: usize| {
        let mut v = json!("x");
        for _ in 0..levels {
            v = json!({ "k": v });
        }
        v.to_string()
    };
    let request = |arguments: String| {
        json!({ "messages": [
            { "role": "user", "content": "Go." },
            { "role": "assistant", "content": "", "tool_calls": [
                { "id": "c1", "type": "function", "function": { "name": "t", "arguments": arguments } }] },
            { "role": "tool", "tool_call_id": "c1", "content": "done" }
        ] })
    };
    let limits = Limits::default();
    assert!(validate(
        &json!({ "id": "r" }),
        &request(nested(limits.max_depth - 1)),
        &limits
    )
    .is_ok());
    let refused = validate(
        &json!({ "id": "r" }),
        &request(nested(limits.max_depth + 1)),
        &limits,
    )
    .unwrap_err();
    assert_eq!(refused.field, "messages[].tool_calls[].function.arguments");
}

#[test]
fn a_broken_conversation_is_refused_for_its_rule_whatever_its_images_are() {
    // Contract rule 5: the conversation's rules come first, the images last.
    let broken = vec![
        user("a"),
        json!({ "role": "tool", "tool_call_id": "nobody-called-this", "content": "x" }),
    ];
    for images in [
        (0..17).map(|_| img(Some(0), "aA==")).collect::<Vec<_>>(),
        vec![img(Some(1), "aA==")],
        vec![json!(null)],
    ] {
        let r = run(with_images(broken.clone(), images)).expect_err("refused");
        assert_eq!(r.code, CODE_INVALID_REQUEST);
        // The conversation's own rule, by its field: never one of the images' fields.
        assert_eq!(r.field, "messages[].tool_call_id");
    }
    // With the conversation in order, the images' own rules speak.
    too_many(with_images(
        vec![user("a")],
        (0..9).map(|_| img(None, "aA==")).collect(),
    ));
}
