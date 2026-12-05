// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1

//! Tests of the streamed changes and the final message (contract 4.1 and 4.2;
//! plan D10, D10a, D10b).

use fabstir_llm_node::api::tool_calling::deltas::*;
use serde_json::{json, Value};

// ---------- helpers ----------

fn counter() -> Box<dyn FnMut() -> String + Send> {
    let mut n = 0u32;
    Box::new(move || {
        n += 1;
        format!("call_{}", n)
    })
}

fn tracker() -> Tracker {
    Tracker::new(vec![], counter())
}

fn tagged() -> Tracker {
    Tracker::new(vec!["<tool_call>".into(), "</think>".into()], counter())
}

fn call(name: &str, arguments: &str) -> ParsedCall {
    ParsedCall {
        name: name.into(),
        arguments: arguments.into(),
    }
}

fn parsed(reasoning: &str, content: &str, calls: Vec<ParsedCall>) -> Parsed {
    Parsed {
        content: content.into(),
        reasoning: reasoning.into(),
        calls,
    }
}

/// What a display client builds from the changes.
#[derive(Debug, Default, Clone, PartialEq)]
struct Acc {
    reasoning: String,
    content: String,
    /// (id, name, arguments)
    calls: Vec<(String, String, String)>,
}

impl Acc {
    fn apply(&mut self, changes: &[Value]) {
        for c in changes {
            let obj = c.as_object().expect("a change is an object");
            if let Some(t) = obj.get("reasoning_content_delta") {
                let t = t.as_str().unwrap();
                assert!(!t.is_empty(), "an empty delta was sent");
                self.reasoning.push_str(t);
            } else if let Some(t) = obj.get("content_delta") {
                let t = t.as_str().unwrap();
                assert!(!t.is_empty(), "an empty delta was sent");
                self.content.push_str(t);
            } else {
                let i = obj["tool_call_index"].as_u64().unwrap() as usize;
                let d = obj["tool_call_delta"].as_object().unwrap();
                if let Some(id) = d.get("id") {
                    assert_eq!(i, self.calls.len(), "calls are announced in order");
                    assert_eq!(d["arguments"], json!(""));
                    self.calls.push((
                        id.as_str().unwrap().into(),
                        d["name"].as_str().unwrap().into(),
                        String::new(),
                    ));
                } else {
                    assert!(d.get("name").is_none(), "a name is sent once");
                    let frag = d["arguments"].as_str().unwrap();
                    assert!(!frag.is_empty(), "an empty fragment was sent");
                    self.calls[i].2.push_str(frag);
                }
            }
        }
    }

    fn assert_equals_message(&self, message: &Value) {
        assert_eq!(
            self.reasoning,
            message["reasoning_content"].as_str().unwrap()
        );
        assert_eq!(self.content, message["content"].as_str().unwrap());
        let calls = message["tool_calls"].as_array().unwrap();
        for (i, c) in calls.iter().enumerate() {
            let (id, name, args) = &self.calls[i];
            assert_eq!(c["id"].as_str().unwrap(), id);
            assert_eq!(c["function"]["name"].as_str().unwrap(), name);
            assert_eq!(c["function"]["arguments"].as_str().unwrap(), args);
        }
    }
}

fn mentions_a_call(changes: &[Value]) -> bool {
    changes.iter().any(|c| c.get("tool_call_index").is_some())
}

fn assert_seven_fields(m: &Value) {
    let obj = m.as_object().unwrap();
    assert_eq!(obj.len(), 7, "{m}");
    assert_eq!(obj["role"], json!("assistant"));
    assert!(obj["content"].is_string());
    assert!(obj["reasoning_content"].is_string());
    assert!(obj["tool_calls"].is_array());
    assert!(obj["finish_reason"].is_string());
    assert!(obj["parse"].is_string());
    assert!(obj["deltas_match"].is_boolean());
    for c in obj["tool_calls"].as_array().unwrap() {
        assert_eq!(c["type"], json!("function"));
        assert!(c["id"].is_string());
        assert!(c["function"]["name"].is_string());
        assert!(c["function"]["arguments"].is_string());
    }
}

fn ok(p: Parsed) -> Ending {
    Ending::Stopped {
        complete: Some(p),
        unread_bytes: 0,
    }
}

// ---------- from_interface_json ----------

#[test]
fn from_interface_json_content_only() {
    let p = Parsed::from_interface_json(r#"{"role":"assistant","content":"Hi"}"#).unwrap();
    assert_eq!(p, parsed("", "Hi", vec![]));
}

#[test]
fn from_interface_json_null_content_with_tool_calls() {
    let p = Parsed::from_interface_json(
        r#"{"role":"assistant","content":null,"tool_calls":[
            {"type":"function","function":{"name":"read_file","arguments":"{\"path\":\"a\"}"},"id":"x"},
            {"type":"function","function":{"name":"bash","arguments":""}}]}"#,
    )
    .unwrap();
    assert_eq!(
        p,
        parsed(
            "",
            "",
            vec![call("read_file", r#"{"path":"a"}"#), call("bash", "")]
        )
    );
}

#[test]
fn from_interface_json_reasoning_present() {
    let p = Parsed::from_interface_json(
        r#"{"role":"assistant","content":"A","reasoning_content":"think"}"#,
    )
    .unwrap();
    assert_eq!(p, parsed("think", "A", vec![]));
}

#[test]
fn from_interface_json_missing_keys() {
    assert_eq!(
        Parsed::from_interface_json("{}").unwrap(),
        Parsed::default()
    );
}

#[test]
fn from_interface_json_not_an_object() {
    assert!(Parsed::from_interface_json("[]").is_none());
    assert!(Parsed::from_interface_json("\"text\"").is_none());
    assert!(Parsed::from_interface_json("not json").is_none());
    assert!(Parsed::from_interface_json(r#"{"content":5}"#).is_none());
    assert!(Parsed::from_interface_json(r#"{"tool_calls":[{"function":{}}]}"#).is_none());
    assert!(Parsed::from_interface_json(r#"{"tool_calls":5}"#).is_none());
}

// ---------- streaming ----------

#[test]
fn a_growing_reply() {
    let mut t = tagged();
    let mut acc = Acc::default();
    let r = "The user wants a file";
    let c = "I'll read it.";
    let steps = vec![
        parsed("The user", "", vec![]),
        parsed(r, "", vec![]),
        parsed(r, "I'll", vec![]),
        parsed(r, c, vec![]),
        parsed(r, c, vec![call("read_file", "")]),
        parsed(r, c, vec![call("read_file", "{")]),
        parsed(r, c, vec![call("read_file", "{\"pa")]),
        parsed(r, c, vec![call("read_file", "{\"path\": \"src/")]),
        parsed(r, c, vec![call("read_file", "{\"path\": \"src/main")]),
        parsed(r, c, vec![call("read_file", "{\"path\": \"src/main.rs\"}")]),
    ];
    let mut ids = vec![];
    for p in &steps {
        acc.apply(&t.update(p));
        assert_eq!(acc.reasoning, p.reasoning);
        assert_eq!(acc.content, p.content);
        if !p.calls.is_empty() && !p.calls[0].arguments.is_empty() {
            assert_eq!(acc.calls.len(), 1);
            assert_eq!(acc.calls[0].1, p.calls[0].name);
            assert_eq!(acc.calls[0].2, p.calls[0].arguments);
            ids.push(acc.calls[0].0.clone());
        }
    }
    assert!(ids.iter().all(|i| i == "call_1"));
    let f = t.finish(ok(steps.last().unwrap().clone()));
    acc.apply(&f.last_changes);
    assert!(f.last_changes.is_empty());
    acc.assert_equals_message(&f.message);
    assert!(f.deltas_match);
    assert_eq!(f.parse, "ok");
    assert_eq!(f.message["finish_reason"], json!("tool_calls"));
    assert_eq!(f.message["tool_calls"][0]["id"], json!("call_1"));
    assert!(!t.stopped_early());
}

#[test]
fn a_name_is_sent_only_when_complete() {
    let mut t = tracker();
    assert!(t.update(&parsed("", "", vec![call("re", "")])).is_empty());
    assert!(t
        .update(&parsed("", "", vec![call("read_file", "")]))
        .is_empty());
    let ch = t.update(&parsed("", "", vec![call("read_file", "{\"p")]));
    let mut acc = Acc::default();
    acc.apply(&ch);
    assert_eq!(
        acc.calls,
        vec![("call_1".into(), "read_file".into(), "{\"p".into())]
    );
    assert!(!t.stopped_early());
}

#[test]
fn two_calls() {
    // The first call with "{}" is announced as soon as it has arguments.
    let mut t = tracker();
    let ch = t.update(&parsed("", "", vec![call("a", "{}")]));
    assert!(mentions_a_call(&ch));

    // Truly empty arguments: announced only when a second call appears.
    let mut t = tracker();
    assert!(t.update(&parsed("", "", vec![call("a", "")])).is_empty());
    let ch = t.update(&parsed("", "", vec![call("a", ""), call("b", "")]));
    let mut acc = Acc::default();
    acc.apply(&ch);
    assert_eq!(acc.calls, vec![("call_1".into(), "a".into(), "".into())]);
    let ch = t.update(&parsed("", "", vec![call("a", ""), call("b", "{}")]));
    acc.apply(&ch);
    assert_eq!(acc.calls[1], ("call_2".into(), "b".into(), "{}".into()));
    let f = t.finish(ok(parsed("", "", vec![call("a", ""), call("b", "{}")])));
    acc.apply(&f.last_changes);
    acc.assert_equals_message(&f.message);
    assert_eq!(f.message["tool_calls"][1]["id"], json!("call_2"));
}

#[test]
fn the_end_of_the_text_is_held_while_it_may_be_a_tag() {
    let mut t = tagged();
    let mut acc = Acc::default();
    let ch = t.update(&parsed("", "Hello <to", vec![]));
    assert_eq!(ch, vec![json!({"content_delta": "Hello "})]);
    acc.apply(&ch);
    let ch = t.update(&parsed("", "Hello <tomato", vec![]));
    assert_eq!(ch, vec![json!({"content_delta": "<tomato"})]);
    acc.apply(&ch);
    let ch = t.update(&parsed("", "Hello <tomato <", vec![]));
    assert_eq!(ch, vec![json!({"content_delta": " "})]);
    acc.apply(&ch);
    // Reasoning is held too.
    let ch = t.update(&parsed("hm </th", "Hello <tomato <", vec![]));
    assert_eq!(ch, vec![json!({"reasoning_content_delta": "hm "})]);
    acc.apply(&ch);
    let f = t.finish(ok(parsed("hm </th", "Hello <tomato <", vec![])));
    assert_eq!(
        f.last_changes,
        vec![
            json!({"reasoning_content_delta": "</th"}),
            json!({"content_delta": "<"})
        ]
    );
    acc.apply(&f.last_changes);
    acc.assert_equals_message(&f.message);
    assert!(f.deltas_match);
}

#[test]
fn a_whole_tag_and_multibyte_text_are_not_held() {
    let mut t = tagged();
    let ch = t.update(&parsed("", "x</think>", vec![]));
    assert_eq!(ch, vec![json!({"content_delta": "x</think>"})]);
    let ch = t.update(&parsed("", "x</think>é€<", vec![]));
    assert_eq!(ch, vec![json!({"content_delta": "é€"})]);
}

fn not_a_continuation(first: Parsed, second: Parsed) {
    let mut t = tracker();
    assert!(!t.update(&first).is_empty());
    assert!(!t.stopped_early());
    assert!(t.update(&second).is_empty(), "{second:?}");
    assert!(t.stopped_early(), "{second:?}");
    // Later updates send nothing, even one that continues what was sent.
    let mut later = first.clone();
    later.content.push_str(" more");
    later.reasoning.push_str(" more");
    assert!(t.update(&later).is_empty(), "{later:?}");
    assert!(t.stopped_early());
}

#[test]
fn changes_stop_when_a_parse_is_not_a_continuation() {
    // content shrinks
    not_a_continuation(parsed("", "Hello", vec![]), parsed("", "Hell", vec![]));
    // content changes in the middle
    not_a_continuation(parsed("", "Hello", vec![]), parsed("", "Help!!", vec![]));
    // reasoning changes
    not_a_continuation(parsed("abc", "", vec![]), parsed("abd", "", vec![]));
    // the call list shrinks
    not_a_continuation(
        parsed("", "", vec![call("a", "{"), call("b", "{")]),
        parsed("", "", vec![call("a", "{")]),
    );
    // an announced call's name changes
    not_a_continuation(
        parsed("", "", vec![call("a", "{")]),
        parsed("", "", vec![call("b", "{")]),
    );
    // an announced call's arguments change instead of growing
    not_a_continuation(
        parsed("", "", vec![call("a", "{\"x")]),
        parsed("", "", vec![call("a", "{\"y\"")]),
    );
}

#[test]
fn a_continuation_is_judged_against_what_was_sent() {
    // The held-back "<to" may change: it was never sent.
    let mut t = tagged();
    t.update(&parsed("", "Hi <to", vec![]));
    let ch = t.update(&parsed("", "Hi <x", vec![]));
    assert_eq!(ch, vec![json!({"content_delta": "<x"})]);
    assert!(!t.stopped_early());
    // An unannounced name may change.
    let mut t = tracker();
    t.update(&parsed("", "", vec![call("re", "")]));
    t.update(&parsed("", "", vec![call("xy", "")]));
    assert!(!t.stopped_early());
}

#[test]
fn after_stopping_the_missing_end_is_still_sent_when_it_fits() {
    let mut t = tracker();
    let mut acc = Acc::default();
    acc.apply(&t.update(&parsed("r", "Hello", vec![call("a", "{")])));
    acc.apply(&t.update(&parsed("r", "Hel", vec![])));
    assert!(t.stopped_early());
    let fin = parsed(
        "r and",
        "Hello world",
        vec![call("a", "{}"), call("b", "{\"x\":1}")],
    );
    let f = t.finish(ok(fin));
    acc.apply(&f.last_changes);
    acc.assert_equals_message(&f.message);
    assert!(f.deltas_match);
    assert_eq!(f.message["tool_calls"][0]["id"], json!("call_1"));
    assert_eq!(f.message["tool_calls"][1]["id"], json!("call_2"));
}

#[test]
fn deltas_match_is_false_when_text_was_taken_back() {
    let mut t = tracker();
    t.update(&parsed("", "Hello", vec![]));
    let f = t.finish(ok(parsed("", "Help", vec![])));
    assert!(!f.deltas_match);
    assert_eq!(f.message["deltas_match"], json!(false));
    assert!(f.last_changes.is_empty());
    assert_eq!(f.message["content"], json!("Help"));

    // Reasoning alone taken back also makes it false.
    let mut t = tracker();
    t.update(&parsed("abc", "", vec![]));
    let f = t.finish(ok(parsed("ab", "x", vec![])));
    assert!(!f.deltas_match);
    assert_eq!(f.last_changes, vec![json!({"content_delta": "x"})]);
}

#[test]
fn announced_calls_not_in_the_final_list_get_nothing() {
    let mut t = tracker();
    t.update(&parsed("", "", vec![call("a", "{")]));
    let f = t.finish(Ending::Cut {
        partial: Some(parsed("", "", vec![call("a", "{\"x\"")])),
    });
    assert!(!mentions_a_call(&f.last_changes));
}

// ---------- endings ----------

#[test]
fn stopped_ok_without_calls() {
    let mut t = tracker();
    t.update(&parsed("", "Hi", vec![]));
    let f = t.finish(ok(parsed("", "Hi there", vec![])));
    assert_eq!(f.parse, "ok");
    assert_eq!(f.message["finish_reason"], json!("stop"));
    assert_eq!(f.message["parse"], json!("ok"));
    assert_eq!(f.message["tool_calls"], json!([]));
    assert_eq!(f.last_changes, vec![json!({"content_delta": " there"})]);
}

#[test]
fn stopped_ok_with_calls() {
    let mut t = tracker();
    let f = t.finish(ok(parsed("", "", vec![call("bash", "{\"c\":1}")])));
    assert_eq!(f.parse, "ok");
    assert_eq!(f.message["finish_reason"], json!("tool_calls"));
    assert_eq!(
        f.message["tool_calls"],
        json!([{"id":"call_1","type":"function","function":{"name":"bash","arguments":"{\"c\":1}"}}])
    );
    let mut acc = Acc::default();
    acc.apply(&f.last_changes);
    acc.assert_equals_message(&f.message);
}

#[test]
fn stopped_with_unread_bytes_is_failed() {
    let mut t = tracker();
    t.update(&parsed("r", "text", vec![call("bash", "{")]));
    let f = t.finish(Ending::Stopped {
        complete: Some(parsed("r", "text", vec![call("bash", "{}")])),
        unread_bytes: 12,
    });
    assert_eq!(f.parse, "failed");
    assert_eq!(f.message["parse"], json!("failed"));
    assert_eq!(f.message["finish_reason"], json!("stop"));
    assert_eq!(f.message["tool_calls"], json!([]));
    assert_eq!(f.message["content"], json!("text"));
    assert_eq!(f.message["reasoning_content"], json!("r"));
    assert!(f.deltas_match);
}

#[test]
fn stopped_with_no_complete_parse_is_failed_with_the_last_texts() {
    let mut t = tracker();
    t.update(&parsed("r", "te", vec![]));
    t.update(&parsed("r2", "text", vec![call("bash", "{}")]));
    let f = t.finish(Ending::Stopped {
        complete: None,
        unread_bytes: 0,
    });
    assert_eq!(f.parse, "failed");
    assert_eq!(f.message["finish_reason"], json!("stop"));
    assert_eq!(f.message["content"], json!("text"));
    assert_eq!(f.message["reasoning_content"], json!("r2"));
    assert_eq!(f.message["tool_calls"], json!([]));
    assert!(f.deltas_match);
}

#[test]
fn cut_with_two_calls_keeps_the_first() {
    let mut t = tracker();
    let mut acc = Acc::default();
    acc.apply(&t.update(&parsed("", "x", vec![call("a", "{}"), call("b", "{\"y")])));
    let f = t.finish(Ending::Cut {
        partial: Some(parsed("", "x", vec![call("a", "{}"), call("b", "{\"y\":")])),
    });
    assert_eq!(f.parse, "partial");
    assert_eq!(f.message["finish_reason"], json!("length"));
    assert_eq!(
        f.message["tool_calls"],
        json!([{"id":"call_1","type":"function","function":{"name":"a","arguments":"{}"}}])
    );
}

#[test]
fn cut_with_one_call_keeps_none() {
    let mut t = tracker();
    let f = t.finish(Ending::Cut {
        partial: Some(parsed("", "x", vec![call("a", "{\"p\":1}")])),
    });
    assert_eq!(f.parse, "partial");
    assert_eq!(f.message["tool_calls"], json!([]));
    assert!(!mentions_a_call(&f.last_changes));
}

#[test]
fn cut_with_content_only() {
    let mut t = tagged();
    t.update(&parsed("", "abc <tool", vec![]));
    let f = t.finish(Ending::Cut {
        partial: Some(parsed("", "abc <tool", vec![])),
    });
    assert_eq!(f.parse, "partial");
    assert_eq!(f.message["finish_reason"], json!("length"));
    assert_eq!(f.message["content"], json!("abc <tool"));
    assert_eq!(f.last_changes, vec![json!({"content_delta": "<tool"})]);
    assert!(f.deltas_match);
}

#[test]
fn cut_with_no_partial_uses_the_last_update() {
    let mut t = tracker();
    t.update(&parsed("", "y", vec![call("a", "{}"), call("b", "{")]));
    let f = t.finish(Ending::Cut { partial: None });
    assert_eq!(f.parse, "partial");
    assert_eq!(f.message["finish_reason"], json!("length"));
    assert_eq!(f.message["content"], json!("y"));
    assert_eq!(f.message["tool_calls"].as_array().unwrap().len(), 1);
}

#[test]
fn a_cut_reply_of_which_nothing_reads_is_partial_with_empty_texts() {
    // Contract 4.2: a cut reply is `length` with `partial`, whatever could be read.
    let mut t = tracker();
    let f = t.finish(Ending::Cut { partial: None });
    assert_eq!(f.parse, "partial");
    assert_eq!(f.message["parse"], json!("partial"));
    assert_eq!(f.message["finish_reason"], json!("length"));
    assert_eq!(f.message["content"], json!(""));
    assert_eq!(f.message["reasoning_content"], json!(""));
    assert_eq!(f.message["tool_calls"], json!([]));
    assert!(f.deltas_match);
}

#[test]
fn the_final_message_always_has_its_seven_fields() {
    let p = parsed("r", "c", vec![call("a", "{}"), call("b", "{}")]);
    let endings = vec![
        ok(p.clone()),
        ok(Parsed::default()),
        Ending::Stopped {
            complete: Some(p.clone()),
            unread_bytes: 3,
        },
        Ending::Stopped {
            complete: None,
            unread_bytes: 0,
        },
        Ending::Cut {
            partial: Some(p.clone()),
        },
        Ending::Cut { partial: None },
    ];
    for e in endings {
        for with_update in [false, true] {
            let mut t = tracker();
            if with_update {
                t.update(&p);
            }
            let f = t.finish(e.clone());
            assert_seven_fields(&f.message);
            assert_eq!(f.message["parse"], json!(f.parse));
            assert_eq!(f.message["deltas_match"], json!(f.deltas_match));
        }
    }
}

// ---------- ids and names ----------

#[test]
fn new_call_id_has_its_form_and_differs() {
    let a = new_call_id();
    let b = new_call_id();
    assert_ne!(a, b);
    for id in [&a, &b] {
        assert_eq!(id.len(), 29);
        assert!(id.starts_with("call_"));
        assert!(id[5..].chars().all(|c| c.is_ascii_alphanumeric()));
    }
}

fn names(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

#[test]
fn spellings_in_another_case_are_found() {
    let pairs = |a: &[(&str, &str)]| -> Vec<(String, String)> {
        a.iter()
            .map(|(x, y)| (x.to_string(), y.to_string()))
            .collect()
    };
    assert_eq!(
        spellings_in_another_case("<function=Bash>", &names(&["bash"])),
        pairs(&[("bash", "Bash")])
    );
    // exact spelling not returned
    assert!(spellings_in_another_case("<function=bash>", &names(&["bash"])).is_empty());
    // two declared names that differ only in case
    assert!(spellings_in_another_case("READ", &names(&["read", "Read"])).is_empty());
    // not inside a longer word
    assert!(spellings_in_another_case("bashful my_BASH Bash2 xBash", &names(&["bash"])).is_empty());
    // non-ASCII neighbours do not join a word
    assert_eq!(
        spellings_in_another_case("éBashé", &names(&["bash"])),
        pairs(&[("bash", "Bash")])
    );
    // several spellings, no duplicates
    let got = spellings_in_another_case("Bash BASH Bash Read_File", &names(&["bash", "read_file"]));
    assert_eq!(
        got,
        pairs(&[
            ("bash", "Bash"),
            ("bash", "BASH"),
            ("read_file", "Read_File")
        ])
    );
}

#[test]
fn restore_declared_names_puts_bash_back() {
    let mut p = parsed(
        "",
        "",
        vec![call("Bash", "{}"), call("other", "{}"), call("BASH", "")],
    );
    restore_declared_names(
        &mut p,
        &[
            ("bash".into(), "Bash".into()),
            ("bash".into(), "BASH".into()),
        ],
    );
    assert_eq!(p.calls[0].name, "bash");
    assert_eq!(p.calls[1].name, "other");
    assert_eq!(p.calls[2].name, "bash");
}

#[test]
fn a_call_whose_arguments_are_not_whole_json_is_never_ok() {
    // llama.cpp's lenient parse returns this for a parameter the model never
    // closed: cut-off JSON with the markup that followed inside it, reported as
    // a success with nothing left unread.
    let broken = ParsedCall {
        name: "read_file".into(),
        arguments: "{\"path\":\"src/main.rs\\n</function>\\n</tool_call>".into(),
    };
    let whole = ParsedCall {
        name: "read_file".into(),
        arguments: "{\"path\":\"a\"}".into(),
    };
    let parse = |calls: Vec<ParsedCall>| Parsed {
        content: "Reading.".into(),
        reasoning: String::new(),
        calls,
    };

    // The model stopped: not `ok`, and no call is listed, not even the whole one before it.
    let finished = tracker().finish(Ending::Stopped {
        complete: Some(parse(vec![whole.clone(), broken.clone()])),
        unread_bytes: 0,
    });
    assert_eq!(finished.parse, "failed");
    assert_eq!(finished.message["tool_calls"], json!([]));
    assert_eq!(finished.message["content"], "Reading.");
    assert_eq!(finished.message["finish_reason"], "stop");

    // Whole arguments are `ok`; empty arguments mean none and are written `{}`.
    let finished = tracker().finish(Ending::Stopped {
        complete: Some(parse(vec![
            whole.clone(),
            ParsedCall {
                name: "list".into(),
                arguments: String::new(),
            },
        ])),
        unread_bytes: 0,
    });
    assert_eq!(finished.parse, "ok");
    assert_eq!(
        finished.message["tool_calls"][1]["function"]["arguments"],
        "{}"
    );

    // A cut reply: the last call is dropped anyway, and nothing from a broken one on.
    let finished = tracker().finish(Ending::Cut {
        partial: Some(parse(vec![whole.clone(), broken, whole.clone(), whole])),
    });
    assert_eq!(finished.parse, "partial");
    assert_eq!(finished.message["tool_calls"].as_array().unwrap().len(), 1);
}

#[test]
fn a_different_call_at_an_announced_place_gets_its_own_id() {
    // The changes stopped early (the call list was reread differently); the final
    // message must not reuse the id announced for another call.
    let mut tracker = tracker();
    let first = Parsed {
        content: String::new(),
        reasoning: String::new(),
        calls: vec![ParsedCall {
            name: "read_file".into(),
            arguments: "{\"path\":\"a\"}".into(),
        }],
    };
    let announced = tracker.update(&first);
    let announced_id = announced[0]["tool_call_delta"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let finished = tracker.finish(Ending::Stopped {
        complete: Some(Parsed {
            content: String::new(),
            reasoning: String::new(),
            calls: vec![ParsedCall {
                name: "write_file".into(),
                arguments: "{\"path\":\"b\"}".into(),
            }],
        }),
        unread_bytes: 0,
    });
    let call = &finished.message["tool_calls"][0];
    assert_eq!(call["function"]["name"], "write_file");
    assert_eq!(call["function"]["arguments"], "{\"path\":\"b\"}");
    // No change re-announces the place: changes only ever append (contract 4.1).
    assert!(
        finished
            .last_changes
            .iter()
            .all(|c| c.get("tool_call_delta").is_none()),
        "{:?}",
        finished.last_changes
    );
    assert_ne!(
        call["id"].as_str().unwrap(),
        announced_id,
        "another call, another id"
    );
    // The same call keeps its id.
    let mut tracker = super::deltas_tests::tracker();
    let announced = tracker.update(&first);
    let finished = tracker.finish(Ending::Stopped {
        complete: Some(first.clone()),
        unread_bytes: 0,
    });
    assert_eq!(
        finished.message["tool_calls"][0]["id"],
        announced[0]["tool_call_delta"]["id"]
    );
}
