// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! Where the deposit guard is wired into the socket loop, the REST path and
//! the image handler (plan DX1 D2, D3, D6, D8), read as source: those sites
//! are inline in handlers that cannot be driven without a socket, a model or
//! a sidecar. Each test names the mutation that turns it red.

fn server() -> String {
    squeezed(include_str!("../../src/api/server.rs"))
}

fn producers() -> String {
    squeezed(include_str!("../../src/api/turn_producer.rs"))
}

fn image_handler() -> String {
    squeezed(include_str!(
        "../../src/api/websocket/handlers/image_generation.rs"
    ))
}

/// The code without its whitespace AND without its comment lines.
fn squeezed(text: &str) -> String {
    text.lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .flat_map(str::chars)
        .filter(|c| !c.is_whitespace())
        .collect()
}

/// The text from `start` up to the next `end`.
fn between<'a>(src: &'a str, start: &str, end: &str) -> &'a str {
    let at = src
        .find(start)
        .unwrap_or_else(|| panic!("{start} not found"));
    let len = src[at..]
        .find(end)
        .unwrap_or_else(|| panic!("{end} not found after {start}"));
    &src[at..at + len]
}

/// Each step is in `src`, in this order.
fn in_order(src: &str, steps: &[&str]) {
    let mut from = 0;
    for step in steps {
        let at = src[from..]
            .find(step)
            .unwrap_or_else(|| panic!("missing, or out of order: {step}"));
        from += at + step.len();
    }
}

const GATE: &str = "ifletSome(refusal)=deposit_gate_refusal(&server,jid).await{";

#[test]
fn the_deposit_gate_is_asked_in_three_places_and_reads_the_ledger_in_one() {
    // mutations: a fourth site; the helper counting a turn in flight itself;
    // the helper refusing on a host with no checkpoint manager.
    let src = server();
    assert_eq!(src.matches("deposit_gate_refusal(&server,jid)").count(), 3);
    assert_eq!(src.matches(GATE).count(), 3);
    assert_eq!(src.matches(".deposit_gate(").count(), 1);
    let helper = between(&src, "asyncfndeposit_gate_refusal(", "asyncfnsend_deposit_refusal<S>(");
    assert!(helper.contains(
        "letcm=server.get_checkpoint_manager().await?;letrefusal=cm.deposit_gate(job_id).await.err()?;"
    ));
    assert!(!helper.contains("enter_turn"));
    // The refusal's shape: the settled refusal for a session ended on chain,
    // else the pair built by `deposit_guard`.
    let send = between(&src, "asyncfnsend_deposit_refusal<S>(", "fndeposit_rest_response(");
    in_order(
        send,
        &[
            "letSome(code)=crate::api::deposit_guard::DepositCode::of(refusal)else{send_session_settled_refusal(ws_sender,session_id,msg_id,request_id,job_id,frame_action.is_none(),).await;return;};",
            "letrefused=crate::api::deposit_guard::refusal_frame(code,session_id,msg_id,job_id);",
            "letrefused=crate::api::deposit_guard::with_request_id(refused,request_id);",
            "ifletSome(ended)=crate::api::deposit_guard::refusal_stream_end(frame_action,msg_id){",
        ],
    );
}

#[test]
fn the_encrypted_gate_comes_after_the_vault_host_check_and_not_for_image_generation() {
    // mutations: the gate moved before the vault-host check; the
    // `image_generation` exclusion removed; the `continue` removed; the
    // stream_end sent for an action frame (`None` passed as the action).
    let src = server();
    let vault_check = "send_session_auth_denied(&mutws_sender,current_session_id.as_deref(),json_msg.get(\"id\"),decrypted_json.get(\"action\").is_none(),).await;continue;}";
    let gate = format!(
        "{vault_check}ifcrate::api::session_settled::encrypted_action_is_turn(frame_action)&&frame_action!=Some(\"image_generation\"){{ifletSome(jid)=frame_job{{{GATE}send_deposit_refusal(&mutws_sender,current_session_id.as_deref(),json_msg.get(\"id\"),decrypted_json.get(\"requestId\").or_else(||json_msg.get(\"requestId\")),jid,refusal,frame_action,).await;continue;}}}}}}"
    );
    assert!(src.contains(&gate), "the encrypted deposit gate");
}

#[test]
fn the_plaintext_gate_comes_after_the_billed_job_gate_on_the_job_the_request_bills() {
    // mutations: the gate on the connection's job; the `continue` removed.
    let src = server();
    let gate = format!(
        "send_session_settled_refusal(&mutws_sender,session_id.as_deref(),json_msg.get(\"id\"),json_msg.get(\"requestId\"),jid,true,).await;continue;}}}}ifletSome(jid)=billed_job{{{GATE}send_deposit_refusal(&mutws_sender,session_id.as_deref(),json_msg.get(\"id\"),json_msg.get(\"requestId\"),jid,refusal,None,).await;continue;}}}}"
    );
    assert!(src.contains(&gate), "the plaintext deposit gate");
}

#[test]
fn the_rest_gate_comes_after_the_settled_gate_and_answers_with_the_deposit_body() {
    // mutations: the gate removed; the handler's refusal mapped to the
    // generic error body.
    let src = server();
    let gate = format!(
        "axum::response::Json(crate::api::session_settled::refused_body(jid)),).into_response();}}}}ifletSome(jid)=crate::api::session_settled::request_job(request.job_id,request.session_id.as_deref()){{{GATE}returndeposit_rest_response(refusal,jid);}}}}"
    );
    assert!(src.contains(&gate), "the REST deposit gate");
    assert!(src.contains(
        "Err(ApiError::DepositExhausted{job_id})=>deposit_rest_response(crate::contracts::checkpoint_manager::DepositRefusal::Exhausted,job_id,),"
    ));
    assert!(src.contains(
        "let(status,body)=crate::api::deposit_guard::rest_refusal(refusal,job_id);"
    ));
}

#[test]
fn both_stream_consumers_mark_their_stream_end_after_the_engine_result_block() {
    // mutations (one per consumer): the mark applied before the
    // engine-result block (the engine's word would overwrite it); the mark
    // removed; the sealed word taken from the mark.
    let src = server();
    // CL1 (8.80.0): the host's figure (`deposit_tokens_left`) is written after the mark and before the send.
    // Encrypted: the sealed word is the frame's own, as before.
    assert!(src.contains(
        "letfinish_reason_str=response.finish_reason.as_ref().unwrap();matchcrate::crypto::encrypt_with_aead(finish_reason_str.as_bytes(),"
    ));
    assert!(src.contains(
        "ifletOk(meta)=result_rx.try_recv(){stream_end_msg[\"finish_reason\"]=json!(&meta.finish_reason);"
    ));
    assert!(src.contains(
        "crate::api::native_turn::add_image_usage(&mutstream_end_msg[\"usage\"],native_turn.as_ref());}}crate::api::deposit_guard::apply_deposit_mark(&mutstream_end_msg,response.deposit_stop);crate::api::deposit_guard::apply_tokens_left(&mutstream_end_msg,deposit_tokens_left_for(&server,frame_job).await);crate::api::websocket::chat_write::send_chat_frame(&mutws_sender,axum::extract::ws::Message::Text(stream_end_msg.to_string()),"
    ));
    // Plaintext.
    assert!(src.contains(
        "ifletOk(meta)=result_rx.try_recv(){end_msg[\"finish_reason\"]=json!(&meta.finish_reason);"
    ));
    assert!(src.contains(
        "\"context_window_size\":cu.context_window_size});}}crate::api::deposit_guard::apply_deposit_mark(&mutend_msg,response.deposit_stop);crate::api::deposit_guard::apply_tokens_left(&mutend_msg,deposit_tokens_left_for(&server,billed_job).await);crate::api::websocket::chat_write::send_chat_frame(&mutws_sender,axum::extract::ws::Message::Text(end_msg.to_string()),"
    ));
    assert_eq!(src.matches("apply_deposit_mark(").count(), 2);
}

#[test]
fn the_rest_reply_reserves_before_the_engine_runs_and_runs_it_with_the_grant() {
    // mutations: the client's `max_tokens` kept for the engine; a grant of 0
    // passed to the engine (the refusal's `return` removed); the reservation
    // dropped before the engine call; no tail check after the count.
    let src = server();
    let body = between(
        &src,
        "pubasyncfnhandle_inference_request(",
        "pubasyncfnhandle_streaming_request(",
    );
    in_order(
        body,
        &[
            "letmutdeposit_hold:Option<crate::contracts::checkpoint_manager::Reservation>=None;iflet(Some(jid),Some(cm))=(job_id,self.get_checkpoint_manager().await){matchcm.reserve_up_to(jid,u64::from(request.max_tokens)).await{crate::contracts::checkpoint_manager::Reserve::Granted(held)=>{deposit_hold=Some(held);}",
            "crate::contracts::checkpoint_manager::Reserve::UsedUp|crate::contracts::checkpoint_manager::Reserve::Gone=>{",
            "returnErr(ApiError::DepositExhausted{job_id:jid});}}}",
            "letgranted_max_tokens=deposit_hold.as_ref().map_or(request.max_tokensasusize,|held|held.held()asusize);",
            "max_tokens:granted_max_tokens,",
            "engine.run_inference(engine_request).await",
            ".track_tokens(jid,response.tokens_usedasu64,request.state_key.clone()).await",
            "drop(deposit_hold.take());let_=cm.claim_tail_if_spent(jid).await;",
        ],
    );
    assert!(!body.contains("max_tokens:request.max_tokensasusize"));
    // Held across the call: the one place the reservation is let go of is
    // after the count.
    assert_eq!(body.matches("deposit_hold.take()").count(), 1);
    assert_eq!(body.matches("drop(deposit_hold").count(), 1);
}

#[test]
fn the_image_handler_reserves_before_the_sidecar_and_counts_the_actual_size() {
    // mutations: the reservation after the sidecar call; the gate removed;
    // the requested size counted; no tail check after the count; the routed
    // prompt's `stream_end` not sent.
    let src = image_handler();
    let body = between(&src, "pubasyncfnhandle_encrypted_image_generation(", "build_encrypted_response(&response_json");
    in_order(
        body,
        &[
            "iflet(Some(jid),Some(cm))=(job_id,server.get_checkpoint_manager().await){ifletErr(refusal)=cm.deposit_gate(jid).await{",
            "returncrate::api::deposit_guard::gate_refusal_frame(refusal,Some(session_id),message_id,jid,);}",
            "matchcm.reserve(jid,requested_image_tokens(size_str,steps)).await{crate::contracts::checkpoint_manager::Reserve::Granted(held)=>{deposit_hold=Some(held);}",
            "crate::contracts::checkpoint_manager::Reserve::UsedUp|crate::contracts::checkpoint_manager::Reserve::Gone=>{",
            "returncrate::api::deposit_guard::refusal_frame(crate::api::deposit_guard::DepositCode::Exhausted,Some(session_id),message_id,jid,);}}}",
            "client.generate(&sidecar_request).await",
            "let(width,height)=(gen_result.width,gen_result.height);",
            "letunits=calculate_generation_units(width,height,steps,1.0);",
            "letimage_tokens=image_tokens(units);ifletErr(e)=cm.track_tokens(jid,image_tokens,state_key.cloned()).await{",
            "drop(deposit_hold.take());let_=cm.claim_tail_if_spent(jid).await;",
        ],
    );
    assert_eq!(body.matches("deposit_hold.take()").count(), 1);
    // The same rule prices the request and the picture.
    assert!(src.contains(
        "image_tokens(calculate_generation_units(width,height,steps,1.0))}"
    ));
    // The prompt that was routed here still gets its `stream_end`.
    assert!(server().contains(
        "let_=ws_sender.send(axum::extract::ws::Message::Text(response_msg.to_string())).await;ifletSome(ended)=crate::api::deposit_guard::routed_prompt_stream_end(&response_msg,json_msg.get(\"id\")){let_=ws_sender.send(axum::extract::ws::Message::Text(ended.to_string())).await;}continue;"
    ));
}

#[test]
fn a_streaming_handler_given_no_flag_makes_one_for_the_engine_and_the_billing() {
    // mutations: the flag made for the billing only (the engine keeps
    // `None` and cannot be stopped); `None` handed to the billing.
    let src = server();
    for handler in [
        between(&src, "pubasyncfnhandle_streaming_request_with_images(", "tokio::spawn(crate::api::turn_producer::run_prompt_producer("),
        between(&src, "pubasyncfnhandle_tool_turn(", "tokio::spawn(crate::api::turn_producer::run_tool_producer("),
    ] {
        in_order(
            handler,
            &[
                "letcancel_flag=Some(cancel_flag.unwrap_or_default());letbilling_flag=cancel_flag.clone();",
                "letengine_request=crate::inference::InferenceRequest{",
                "cancel_flag,token_sender:None,",
                "proof_interval:Default::default(),cancel_flag:billing_flag,reservation:Default::default(),};",
            ],
        );
    }
}

#[test]
fn the_one_store_in_the_producers_is_the_deposit_stop_and_the_count_call_is_unchanged() {
    // mutations: the reservation released before the count; the count call
    // changed; a second store.
    let src = producers();
    assert_eq!(src.matches(".store(").count(), 1);
    assert!(src.contains(
        "fnstop_engine(&self){ifletSome(flag)=self.cancel_flag.as_ref(){flag.store(true,std::sync::atomic::Ordering::Release);}}"
    ));
    // Counted first (the pinned call), released second.
    assert!(src.contains(
        "let_=cm.track_tokens_ahead(jid,u64::from(tokens),self.state_key.clone(),self.proof_interval.get().copied(),).await;ifletSome(mutheld)=self.take_reservation(){held.release(u64::from(tokens));}"
    ));
    // One token per frame, asked for before the frame is built, in both
    // producers; a refusal stops the engine.
    assert!(src.contains("matchcm.reserve(jid,1).await{"));
    assert_eq!(
        src.matches("ifletSome(marked)=deposit_stop_before_frame(&billing).await{").count(),
        2
    );
    assert!(src.contains(
        "FrameGrant::UsedUp=>true,FrameGrant::Gone=>false,};billing.stop_engine();"
    ));
    // A frame that was not written gives its token back.
    assert!(src.contains(
        "iftx.send(frame).await.is_err()||written.await.is_err(){billing.not_sent().await;returnfalse;}"
    ));
}

#[test]
fn the_version_lists_the_feature() {
    assert!(fabstir_llm_node::version::FEATURES.contains(&"deposit-guard"));
    assert_eq!(fabstir_llm_node::version::VERSION_NUMBER, "8.82.0");
    assert_eq!(
        fabstir_llm_node::version::VERSION,
        "v8.82.0-thinking-levels-2026-12-20"
    );
}
