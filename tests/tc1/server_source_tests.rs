// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1

//! Plan TC1, D1, D3a, D3b, D12: properties of the server's and the engine's
//! tool-calling code that are kept by reading the source.

fn server() -> &'static str {
    let src = include_str!("../../src/api/server.rs");
    &src[..src.find("#[cfg(test)]\nmod tests").unwrap_or(src.len())]
}

/// The text of `fn name(` up to the next method at the same level.
fn method<'a>(src: &'a str, name: &str) -> &'a str {
    let start = src
        .find(&format!("pub async fn {name}("))
        .unwrap_or_else(|| panic!("{name} is in the source"));
    let rest = &src[start..];
    let end = rest[10..]
        .find("\n    pub async fn ")
        .or_else(|| rest[10..].find("\n    pub fn "))
        .map_or(rest.len(), |at| at + 10);
    &rest[..end]
}

fn squeezed(text: &str) -> String {
    text.chars().filter(|c| !c.is_whitespace()).collect()
}

#[test]
fn a_tool_turn_writes_nothing_to_the_checkpoint_record() {
    // Plan D3b: the client holds the conversation; neither the request's text
    // nor the reply is handed to the checkpoint publisher.
    let handler = method(server(), "handle_tool_turn");
    assert!(handler.len() > 2000, "the handler was found");
    assert!(!handler.contains("track_conversation_message"));
    // The proof side is as for a `prompt` turn.
    assert!(handler.contains("cm.set_prompt_content(jid, &prompt, proof_session_key.as_ref())"));
    // CC1: the counting itself lives in `turn_producer` now, behind one
    // interface for both paths; the handler hands it the job's billing.
    let squeezed_handler = squeezed(handler);
    assert!(squeezed_handler.contains("letbilling=crate::api::turn_producer::JobBilling{job_id,label:None,state_key,checkpoint_manager,token_tracker:self.token_tracker.clone(),proof_interval:Default::default(),cancel_flag:billing_flag,reservation:Default::default(),};"));
    assert!(squeezed_handler.contains("tokio::spawn(crate::api::turn_producer::run_tool_producer("));
    let producers = include_str!("../../src/api/turn_producer.rs");
    assert!(producers.contains("cm.append_response(jid, text).await;"));
    // 8.72.0: the count takes the proofInterval read before the first frame.
    assert!(squeezed(producers).contains(
        "cm.track_tokens_ahead(jid,u64::from(tokens),self.state_key.clone(),self.proof_interval.get().copied(),)"
    ));
    assert!(producers.contains("cm.finalize_response_hash(jid).await;"));
    // The tool path's producer records no assistant message; the prompt path's does.
    let tool = &producers[producers
        .find("pub async fn run_tool_producer")
        .expect("the tool producer")..];
    assert!(!tool.contains("assistant_message("));
    let prompt = &producers[producers.find("pub async fn run_prompt_producer").unwrap()
        ..producers.find("pub async fn run_tool_producer").unwrap()];
    assert!(prompt.contains("billing.assistant_message(&sent_text).await;"));
}

#[test]
fn a_tool_turn_runs_none_of_the_prompt_paths_steps() {
    // Plan D3a: no web search, no stored history, no prompt built by the node's
    // own templates.
    let handler = method(server(), "handle_tool_turn");
    for step in [
        "search_decision",
        "search_service",
        "build_prompt_with_context",
        "build_prompt_with_history_window",
        "conversation_context",
        "extract_last_user_message",
    ] {
        assert!(!handler.contains(step), "{step} in the tool turn's handler");
    }
}

#[test]
fn the_tool_turns_proof_key_is_the_requests_own() {
    // As for every WebSocket inference call (UKH1): the key of the session the
    // REQUEST names, chosen by the helper, is what the handler gets.
    let src = squeezed(server());
    let at = src.find(".handle_tool_turn(").expect("the call site");
    let args = &src[at..at + src[at..].find(").await").expect("the end of the call")];
    // (the turn's images follow it since TC1.6)
    assert!(
        args.ends_with("reuse_owner,proof_key,native_turn.clone(),"),
        "{args}"
    );
    let before = &src[..at];
    let chosen = before
        .rfind("letproof_key=server.proof_session_key_for_request(connection_keys.conn_id(),&request).await;")
        .expect("the proof key is chosen from the request");
    // Nothing reassigns it between the choice and the call.
    assert!(!before[chosen + 20..].contains("letproof_key="));
}

#[test]
fn the_branch_is_taken_before_the_payload_can_become_a_prompt() {
    // Plan D3a: on the encrypted path, the check for `messages`/`tools` comes
    // before the image steps, turn planning and the old tools refusal.
    let src = server();
    let branch = src
        .find("crate::api::tool_calling::request::is_messages_request(&decrypted_json)")
        .expect("the branch");
    let after = &src[branch..];
    for later in [
        "crate::api::image_input::tool_calling_refusal(&plaintext_prompt, &[])",
        "crate::api::image_input::carried_images(",
        // CC1: the planning call carries the client-held mark
        ".session_turn_marked(",
        "needs_image_generation(",
    ] {
        assert!(after.contains(later), "{later} comes after the branch");
    }
    // And the steps that would read the payload's images or plan a turn are
    // switched off for a tool turn (compared without white space: the file's
    // layout is not this test's business).
    let after = squeezed(after);
    for switched_off in [
        "iftool_prepared.is_some(){None}else{decrypted_json.get(\"images\")}",
        "letnative_host=tool_prepared.is_none()&&server.native_image_host().await;",
        "iftool_prepared.is_none()&&server.auto_image_routing",
        "letturn_inputs=iftool_prepared.is_some(){",
    ] {
        assert!(after.contains(switched_off), "{switched_off}");
    }
}

#[test]
fn no_model_family_is_named_on_the_messages_path() {
    // Plan D1: nothing in the path's own modules reads MODEL_CHAT_TEMPLATE or
    // names a template or a model. (The engine's snapshot markers still hang off
    // that setting: plan D9, O4; they are shared code, not this path's.)
    let own = [
        (
            "request.rs",
            include_str!("../../src/api/tool_calling/request.rs"),
        ),
        (
            "caller_text.rs",
            include_str!("../../src/api/tool_calling/caller_text.rs"),
        ),
        (
            "deltas.rs",
            include_str!("../../src/api/tool_calling/deltas.rs"),
        ),
        (
            "model.rs",
            include_str!("../../src/api/tool_calling/model.rs"),
        ),
        (
            "turn.rs",
            include_str!("../../src/api/tool_calling/turn.rs"),
        ),
        (
            "wire.rs",
            include_str!("../../src/api/tool_calling/wire.rs"),
        ),
        (
            "serve.rs",
            include_str!("../../src/api/tool_calling/serve.rs"),
        ),
    ];
    for (file, text) in own {
        // Comments may explain with examples; the code may not name anything.
        let code: String = text
            .lines()
            .filter(|line| !line.trim_start().starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n");
        let lower = code.to_lowercase();
        for word in [
            // the node's own hand-written templates (`crate::inference::chat_template`,
            // its enum `ChatTemplate`); llama.cpp's `ChatTemplates` is the model's own
            "model_chat_template",
            "inference::chat_template",
            "chattemplate::",
            "qwen",
            "chatml",
            "harmony",
            "glm",
            "llama2",
            "vicuna",
            "<|im_start|>",
            "<|im_end|>",
            "<think>",
            "<tool_call>",
            "<tool_response>",
        ] {
            assert!(!lower.contains(word), "{file}: the code names {word}");
        }
    }
    let handler = method(server(), "handle_tool_turn").to_lowercase();
    for word in [
        "model_chat_template",
        "qwen",
        "chatml",
        "<think>",
        "<tool_call>",
    ] {
        assert!(!handler.contains(word), "handle_tool_turn names {word}");
    }
}

#[test]
fn the_engine_takes_no_stop_token_from_the_setting_on_a_tool_turn() {
    // Plan D9: a tool turn stops on the vocabulary's own end tokens.
    let engine = squeezed(include_str!("../../src/inference/engine.rs"));
    assert!(engine.contains(
        "letstop_token_strings=iftool_turn.is_some(){Vec::new()}else{stop_token_strings};"
    ));
    assert!(engine.contains(
        "letvocab_end_token=stop_on_vocab_end_tokens&&model.model.vocab().is_eog(new_token_id);"
    ));
    assert!(engine.contains("ifnew_token_id==eos_token||vocab_end_token{"));
    // The opener comes from the template's generation prompt, not from the prompt's text.
    assert!(engine.contains("letmutthink_opener=matchtool_turn.as_ref(){Some(_)=>None,None=>crate::utils::context::think_opener_for_prompt(&request.prompt),};"));
}

#[test]
fn a_session_with_a_lora_adapter_is_refused_before_the_turn_is_prepared() {
    // The tool path runs the base model only. A session opened with an adapter
    // must never be answered with the wrong weights (review, 5 December), so the
    // refusal comes first in the branch, before validation and rendering.
    let src = squeezed(server());
    let branch = src
        .find("ifcrate::api::tool_calling::request::is_messages_request(&decrypted_json){")
        .expect("the branch");
    let after = &src[branch..];
    let adapter = after
        .find("if!matches!(session_adapter,crate::training::serve::SessionAdapter::None){letrefusal=crate::api::tool_calling::serve::TurnRefusal::not_with_an_adapter();")
        .expect("the adapter check");
    let prepare = after
        .find("crate::api::tool_calling::serve::prepare(")
        .expect("the preparation");
    assert!(
        adapter < prepare,
        "the adapter is checked before the turn is prepared"
    );
    // And the handler takes no engine lock of its own: the session and the token
    // count come from the model's own vocabulary copy.
    let handler = squeezed(method(server(), "handle_tool_turn"));
    assert!(handler.contains("tool_model.own_session(&request,thinking)"));
    assert!(handler.contains("tool_model.prompt_tokens(&rendered)"));
    assert!(!handler.contains("tool_session("));
    assert!(handler.contains("iftokens>=context{returnErr("));
}

#[test]
fn a_failure_to_make_the_parser_is_not_reported_as_an_inference_failure() {
    // Contract 5: a failure inside the node while it prepared the turn is
    // TOOL_CALLING_UNAVAILABLE (scoped check, 5 December). The handler names its
    // error with the module's own text and the error frame recognises it.
    let handler = squeezed(method(server(), "handle_tool_turn"));
    assert_eq!(
        handler
            .matches("ApiError::InternalError(crate::api::tool_calling::serve::PARSER_NOT_MADE.to_string())")
            .count(),
        2
    );
    assert!(handler.contains("ifrequested_model.is_empty(){returnErr(ApiError::ValidationError{field:\"model\".to_string(),"));
    let src = squeezed(server());
    assert!(src.contains(
        "\"code\":iferror_str.contains(crate::api::tool_calling::serve::PARSER_NOT_MADE){crate::api::tool_calling::serve::CODE_UNAVAILABLE}else{\"INFERENCE_FAILED\"},"
    ));
}

// ---- images (plan D13, TC1.6) ----

#[test]
fn a_tool_turns_images_are_read_only_after_the_conversation_was_rendered() {
    // A request the validation or the template rejects reads no image (plan
    // D13). In the branch: the adapter refusal, then `prepare` (validate and
    // render), and only then the intake, of the entries in the prompt's order.
    let src = squeezed(server());
    let branch = src
        .find("ifcrate::api::tool_calling::request::is_messages_request(&decrypted_json){")
        .expect("the branch");
    let after = &src[branch..];
    let prepare = after
        .find("crate::api::tool_calling::serve::prepare(")
        .expect("the preparation");
    let intake = after
        .find("letentries=crate::api::tool_calling::serve::image_entries(&decrypted_json,&turn.rendered);")
        .expect("the entries in the prompt's order");
    let read = after
        .find("server.native_image_intake_capped(&chat_model,entries,true,max_images_per_request).await")
        .expect("the intake");
    assert!(prepare < intake && intake < read);
    // Held until the turn has ended, never stored: the turn's inputs get them.
    assert!(after.contains("&reuse_alive,&tool_images,).await"));
}

#[test]
fn a_tool_turn_with_images_counts_and_commits_them() {
    let handler = squeezed(method(server(), "handle_tool_turn"));
    // The context check counts every cell an image fills.
    assert!(handler.contains("letprompt_tokens=prompt_tokens.map(|tokens|tokens+image_cells);"));
    let fit = handler
        .find("iftokens>=context{returnErr(")
        .expect("the fit check");
    let counted = handler.find("letimage_cells=").expect("the image cells");
    assert!(counted < fit);
    // The proof commits the images' digests, in the `prompt` path's format.
    assert!(handler.contains("crate::api::native_vision::proof_bytes(&prepared.rendered.prompt_with_images(marker),marker,&digests,)"));
    assert!(
        handler.contains("cm.set_prompt_content_bytes(jid,&committed,proof_session_key.as_ref())")
    );
    // The engine gets the images and their places.
    assert!(handler.contains("images:turn_images,"));
    assert!(handler.contains("image_breaks:prepared.rendered.image_breaks.clone(),"));
}

#[test]
fn the_engine_puts_each_image_where_the_prompt_says() {
    use fabstir_llm_node::inference::engine::tool_turn_parts;
    use fabstir_llm_node::inference::vision_prompt::{GroupChunks, LayoutPart, PromptLayout};
    let image = |k: usize| -> Result<LayoutPart, ()> {
        Ok(LayoutPart::Image {
            key: [k as u8; 32],
            chunks: GroupChunks {
                before: vec![900],
                image_cells: 4,
                image_n_pos: 1,
                after: vec![901],
            },
        })
    };
    // Five segments of two tokens each (segment i: 10i, 10i+1); images before
    // segments 1, 3 and 3.
    let parts = tool_turn_parts(
        5,
        &[1, 3, 3],
        |i| vec![10 * i as i32, 10 * i as i32 + 1],
        image,
    )
    .unwrap();
    let shape: Vec<String> = parts
        .iter()
        .map(|part| match part {
            LayoutPart::Text(ids) => format!("{ids:?}"),
            LayoutPart::Image { key, .. } => format!("image {}", key[0]),
        })
        .collect();
    assert_eq!(
        shape,
        [
            "[0, 1]",
            "image 0",
            "[10, 11, 20, 21]",
            "image 1",
            "image 2",
            "[30, 31, 40, 41]"
        ]
    );
    // The layout takes it: text cells in order, three groups, text at the end.
    let layout = PromptLayout::build(&parts).unwrap();
    assert_eq!(layout.image_count(), 3);
    assert_eq!(layout.cells(), 10 + 3 * 6);
    assert_eq!(layout.text_token(0), Some(0));
    assert_eq!(layout.text_token(layout.cells() - 1), Some(41));
    // Without images: one text part, the tokens in order.
    let parts = tool_turn_parts(2, &[], |i| vec![i as i32], image).unwrap();
    assert!(matches!(parts.as_slice(), [LayoutPart::Text(ids)] if ids == &[0, 1]));
    // An image maker's error is passed on.
    assert!(tool_turn_parts(2, &[1], |i| vec![i as i32], |_| Err::<LayoutPart, ()>(())).is_err());
}
