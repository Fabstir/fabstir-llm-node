// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1

//! CS1.3: properties of the server's summary lines kept by reading the source
//! (plan D7, D10, D13), in the house style of `tests/tc1/server_source_tests.rs`.

fn server() -> &'static str {
    let src = include_str!("../../src/api/server.rs");
    &src[..src.find("#[cfg(test)]\nmod tests").unwrap_or(src.len())]
}

fn summary_rs() -> &'static str {
    include_str!("../../src/api/tool_calling/summary.rs")
}

fn squeezed(text: &str) -> String {
    text.chars().filter(|c| !c.is_whitespace()).collect()
}

fn at(src: &str, needle: &str) -> usize {
    assert_eq!(src.matches(needle).count(), 1, "exactly once: {needle}");
    src.find(needle).unwrap()
}

/// From the `messages` branch to the end of the encrypted turn's call.
fn branch_to_call(src: &str) -> &str {
    let start = at(
        src,
        "ifcrate::api::tool_calling::request::is_messages_request(&decrypted_json){",
    );
    let end = at(src, ".handle_tool_turn(");
    &src[start..end + 2000]
}

#[test]
fn the_summary_lines_stand_after_the_adapter_refusal() {
    // mutation: the summary prepared before the session's adapter is checked.
    let src = squeezed(server());
    let s = branch_to_call(&src);
    let adapter = at(s, "TurnRefusal::not_with_an_adapter();");
    let window = at(
        s,
        "letsummary_window=server.conversation_summary_window(&chat_model).await;",
    );
    let wanted = at(
        s,
        "crate::api::tool_calling::summary::wanted(&decrypted_json,true)",
    );
    let prepare = at(
        s,
        "crate::api::tool_calling::summary::prepare(&outer,&payload,tool_model,&limits,n_ctx)",
    );
    assert!(adapter < window && window < wanted && wanted < prepare);
}

#[test]
fn the_summary_turn_goes_into_the_one_call_of_the_tool_turn() {
    // mutation: a second call of handle_tool_turn (or of the engine) for the
    // summary; its turn kept in a variable of its own.
    let src = squeezed(server());
    assert_eq!(src.matches(".handle_tool_turn(").count(), 1, "one call");
    let s = branch_to_call(&src);
    // The two preparations are the two arms of ONE value, `prepared`, which the
    // existing arms put into `tool_prepared`, which the one call takes.
    let arms = at(
        s,
        "letprepared=tokio::task::spawn_blocking(move||{matchsummary_turn{Some(n_ctx)=>crate::api::tool_calling::summary::prepare(",
    );
    let other = at(s, "None=>crate::api::tool_calling::serve::prepare(&outer,&payload,tool_model,&limits,host_default.as_deref()),}})");
    assert!(arms < other);
    assert!(s[other..].contains("Ok(turn)=>tool_prepared=Some(turn),"));
    assert!(s.contains("letstream_started=matchtool_prepared.take(){"));
    assert!(s.contains("Some(prepared)=>{server.handle_tool_turn(prepared,&model,"));
    let mapped = at(
        s,
        "summary::prepare(&outer,&payload,tool_model,&limits,n_ctx).map(|made|{",
    );
    assert!(
        s[mapped..other].contains("made.turn}),"),
        "the summary arm hands on its prepared turn"
    );
    // Nothing of the summary path reaches the engine or the summariser itself.
    let summary_lines = &s[arms..other];
    for name in [
        "history_summariser",
        "track_conversation_message",
        "write_summary",
        "engine",
    ] {
        assert!(!summary_lines.contains(name), "{name} in the summary lines");
        assert!(!summary_rs().contains(name), "{name} in summary.rs");
    }
}

#[test]
fn a_summary_turn_reads_the_hosts_settings_and_no_seed_of_the_client() {
    // mutations: the settings not applied; applied after a read of the client's
    // seed, size or temperature (the three places G13 names, and the size and
    // temperature reads).
    let src = squeezed(server());
    let s = branch_to_call(&src);
    let chosen = at(
        s,
        "summary_settings=summary_turn.map(crate::api::tool_calling::summary::turn_settings);",
    );
    let applied = at(
        s,
        "letdecrypted_json=matchsummary_settings{Some(settings)=>settings.apply(decrypted_json),None=>decrypted_json,};",
    );
    assert!(chosen < applied);
    let reads = [
        "crate::api::handlers::resolve_max_tokens(&decrypted_json,&json_msg)",
        "lettemperature=decrypted_json.get(\"temperature\")",
        "crate::api::handlers::reuse_unless_seeded(reuse_owner,crate::api::handlers::resolve_seed(&decrypted_json,&json_msg),)",
        "\"seed\":crate::api::handlers::resolve_seed(&decrypted_json,&json_msg),",
        "temperatureasf32,crate::api::handlers::resolve_seed(&decrypted_json,&json_msg),frame_job,",
    ];
    for read in reads {
        let r = s.find(read).unwrap_or_else(|| panic!("the read: {read}"));
        assert!(applied < r, "read before the host's settings: {read}");
    }
    // Every read of the client's seed in the turn's path is one of those.
    assert_eq!(s.matches("resolve_seed(").count(), 3);
    // And nothing after the settings reads the three fields another way.
    for direct in [
        "decrypted_json.get(\"seed\")",
        "decrypted_json[\"seed\"]",
        "decrypted_json.get(\"max_tokens\")",
        "decrypted_json[\"max_tokens\"]",
    ] {
        assert!(!s[applied..].contains(direct), "{direct}");
    }
    // The settings are the host's: HC1's size rule, temperature and seed.
    let module = squeezed(summary_rs());
    assert!(module.contains("max_tokens:hc::summary_max_tokens(n_ctx),temperature:hc::SUMMARY_TEMPERATURE,seed:hc::SUMMARY_SEED,"));
}

#[test]
fn the_second_size_check_keeps_the_room_and_the_first_is_unchanged() {
    // mutation: the room check left out, or its text without the words the
    // frame builder reads.
    let src = squeezed(server());
    let first = at(&src, "iftokens>=context{returnErr(ApiError::InternalError(format!(\"Prompt({tokens}tokens)exceedscontextwindow({context}tokens)by{}tokens\",tokens-context)));}}");
    let room = at(&src, "letroom=prepared.reply_room;ifroom>0{");
    let check = at(&src, "if!crate::api::tool_calling::summary::leaves_room(tokens,context,room){returnErr(ApiError::InternalError(format!(\"Prompt({tokens}tokens)withroomforasummary({room}tokens)exceedscontextwindow({context}tokens)by{}tokens\",");
    assert!(first < room && room < check);
    // In the handler, before the prompt is committed to the proof.
    let commit = src
        .find("cm.set_prompt_content(jid,&prompt,proof_session_key.as_ref())")
        .unwrap();
    assert!(check < commit);
    // The room comes from the summary path alone.
    let serve = squeezed(include_str!("../../src/api/tool_calling/serve.rs"));
    assert!(serve.contains("reply_room:0,"));
    assert!(squeezed(summary_rs()).contains("turn.reply_room=reply_room(n_ctx);"));
}

#[test]
fn nothing_of_the_conversation_is_logged() {
    // mutations: a log statement in summary.rs; the branch's line given text.
    let module = summary_rs();
    for logger in [
        "info!",
        "warn!",
        "debug!",
        "error!",
        "trace!",
        "println!",
        "eprintln!",
        "log::",
        "tracing::",
    ] {
        assert!(!module.contains(logger), "{logger} in summary.rs");
    }
    let src = squeezed(server());
    let s = branch_to_call(&src);
    let line = "info!(\"[CS1]summaryrequest:{}messages,{}tooltextsshortened\",made.messages,made.shortened);";
    at(s, line);
    assert_eq!(src.matches("[CS1]").count(), 1, "one log line");
    // No other log statement in the summary arm.
    let arm = &s[at(
        s,
        "Some(n_ctx)=>crate::api::tool_calling::summary::prepare(",
    )..at(s, "None=>crate::api::tool_calling::serve::prepare(")];
    for logger in [
        "info!(",
        "warn!(",
        "debug!(",
        "error!(",
        "trace!(",
        "println!(",
        "eprintln!(",
    ] {
        assert_eq!(
            arm.matches(logger).count(),
            usize::from(logger == "info!("),
            "{logger}"
        );
    }
}

#[test]
fn the_capability_and_its_marker_are_added_at_run_time() {
    // mutation: the marker in the static list, or pushed without the capability.
    let src = squeezed(server());
    let v = at(&src, "pubasyncfnversion_body_with_tool_calling(");
    let body = &src[v..v + 1200];
    assert!(body.contains(
        "letsummary=server.conversation_summary_window(\"\").await.is_some();v[\"capabilities\"][\"conversationSummary\"]=serde_json::json!(summary);ifsummary{"
    ));
    assert!(body.contains("crate::api::tool_calling::summary::MARKER"));
    assert!(!fabstir_llm_node::version::FEATURES.contains(&"conversation-summary-v1"));
}
