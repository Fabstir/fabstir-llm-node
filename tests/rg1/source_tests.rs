// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! RG1.2 read as source (the house pattern for `src/api/server.rs`, whose
//! socket loop cannot be driven whole without a model and a chain). These
//! prove TEXT: the close path's order and its two returns, the completion
//! block existing once and moved with only its receivers changed, where the
//! marks are written, where the leaving mark is cleared, where `settled` is
//! written, which work actions the loop routes, and that the receiver is
//! wrapped where the socket is split. Each test names its mutation.

use super::{between, squeezed};
use fabstir_llm_node::api::job_work::{frame_mark, FrameMark};

fn server() -> String {
    squeezed(include_str!("../../src/api/server.rs"))
}

fn in_order(src: &str, steps: &[&str]) {
    let mut from = 0;
    for step in steps {
        let at = src[from..]
            .find(step)
            .unwrap_or_else(|| panic!("{step} not found in order"));
        from += at + step.len();
    }
}

fn the_close_path(src: &str) -> &str {
    let at = src
        .find("info!(\"🔚WebSocketconnectionended")
        .expect("the close path");
    let end = src[at..].find("implApiServer{").expect("its end");
    &src[at..at + end]
}

#[test]
fn the_close_path_keeps_its_order_and_returns_on_held_and_on_taken() {
    // mutations: the grace decision before the LTX deferral or after the
    // completion; no return on "held" (completed at once as well); no return
    // on "taken"; the decision read from another connection's state.
    let src = server();
    let close = the_close_path(&src);
    in_order(
        close,
        &[
            "iffetch_only{",
            "connection_job.close()",
            "if!job_state.completes_on_close(){",
            "return;",
            "ifserver.ltx_tracker().defer_completion(jid).await{",
            "return;",
            "letleaving=ws_receiver.signs();",
            "crate::api::reload_grace::close_may_be_held(vault_client.is_some(),leaving.on_purpose())",
            "server.job_work().hold_after_last_close(jid)",
            "crate::api::job_work::CloseHold::Held=>{",
            "return;",
            "crate::api::job_work::CloseHold::Taken=>{",
            "return;",
            "crate::api::job_work::CloseHold::No(why)=>{",
            "complete_after_last_close(&server.checkpoint_manager,&server.ltx_tracker,jid).await;",
        ],
    );
    assert_eq!(close.matches("hold_after_last_close(").count(), 1);
}

/// The fixture with the three receivers changed, as the plan allows (D2).
fn moved_block() -> String {
    let old = include_str!("fixtures/completion_block_8.80.0.rs.txt");
    let old = squeezed(old);
    assert_eq!(
        old.matches("server.").count(),
        3,
        "three receivers in 8.80.0"
    );
    old.replace(
        "server.checkpoint_manager.read()",
        "checkpoint_manager.read()",
    )
    .replace(
        "server.ltx_tracker().proof_wait_remaining",
        "ltx_tracker.proof_wait_remaining",
    )
    .replace(
        "letltx_tracker=server.ltx_tracker.clone();",
        "letltx_tracker=ltx_tracker.clone();",
    )
}

#[test]
fn the_completion_block_exists_once_moved_with_only_its_receivers_changed() {
    // mutations: the block copied rather than moved (two); a line changed in
    // the move; the immediate close or the close completer not calling it.
    let src = server();
    let block = moved_block();
    assert!(!block.contains("server."));
    assert_eq!(
        src.matches("info!(\"Checkpointmanageravailable:{}\",cm.is_some());")
            .count(),
        1,
        "the opening log line, once"
    );
    // The function's body, up to the socket handler that follows it.
    let body = between(
        &src,
        "asyncfncomplete_after_last_close(",
        "asyncfnhandle_websocket(",
    );
    assert!(
        body.contains(&block),
        "the 8.80.0 block, its three receivers changed, and nothing else"
    );
    assert_eq!(src.matches("asyncfncomplete_after_last_close(").count(), 1);
    // Called by the immediate close and by the close completer.
    assert_eq!(src.matches("complete_after_last_close(&").count(), 2);
    let completer = between(
        &src,
        "fnclose_completer_for(",
        "asyncfncomplete_after_last_close(",
    );
    in_order(
        completer,
        &[
            "ifltx.defer_completion(job_id).await{",
            "return;",
            "complete_after_last_close(&slot,&ltx,job_id).await;",
        ],
    );
    // The reason is today's.
    assert!(block.contains("crate::api::session_settled::reason::LAST_CONNECTION_CLOSED"));
}

#[test]
fn the_close_grace_is_installed_in_both_constructors_from_the_same_handles() {
    // mutation: installed in one constructor only; from other handles.
    let src = server();
    let install = "server.job_work.install_close_grace(close_completer_for(&checkpoint_manager_slot,&ltx_tracker_slot),crate::api::job_work::JobWork::close_grace_from_env(),);";
    assert_eq!(src.matches(install).count(), 2);
    assert_eq!(src.matches("install_close_grace(").count(), 2);
}

#[test]
fn note_frame_is_called_at_the_encrypted_gate_with_the_frames_own_job_after_the_refusal() {
    // mutations: before the settled refusal (a refused frame would mark); the
    // admission ignored. Also pinned as TEXT only: the connection's `job_id`
    // instead of the frame's (an equivalent mutant today: `frame_job` is the
    // connection's job first, so inside the gate both are the same job).
    let src = server();
    let gate = between(
        &src,
        "letrefused=ifcrate::api::session_settled::encrypted_action_is_turn(frame_action){",
        "ifletSome(j)=job_id{",
    );
    in_order(
        gate,
        &[
            "ifrefused{send_session_settled_refusal(",
            "continue;}",
            "server.job_work().note_frame(jid,crate::api::job_work::frame_mark(frame_action,decrypted_json.get(\"type\").and_then(|v|v.as_str()),_turn_in_flight.is_some(),),);",
        ],
    );
    assert_eq!(src.matches(".note_frame(").count(), 1);
}

#[test]
fn the_leaving_mark_is_cleared_only_beside_the_two_passed_inits() {
    // mutations: cleared elsewhere (a goodbye forgotten); cleared at a refused
    // init; not cleared at one of the inits.
    let src = server();
    assert_eq!(src.matches("clear_leaving()").count(), 2);
    assert_eq!(
        src.matches("did_work=false;fetch_only=false;ws_receiver.clear_leaving();")
            .count(),
        2
    );
    in_order(
        &src,
        &[
            "job_id=parsed_job_id;",
            "did_work=false;fetch_only=false;ws_receiver.clear_leaving();",
            "job_id=parsed;",
            "did_work=false;fetch_only=false;ws_receiver.clear_leaving();",
        ],
    );
}

#[test]
fn a_goodbye_is_not_work() {
    // mutation: the exemption dropped (also shown over a socket).
    let src = server();
    assert!(src.contains(
        "ifjson_msg[\"type\"]!=\"encrypted_message\"&&json_msg[\"type\"]!=\"session_end\"{did_work=true;"
    ));
}

#[test]
fn settled_is_written_after_the_cl1_block_and_before_the_send() {
    // mutations: written before CL1's figure; written by `apply_tokens_left`;
    // after the send.
    let src = server();
    let enc_ack = src
        .find("\"type\":\"session_init_ack\",\"status\":\"success\",\"session_id\":session_id.clone().unwrap_or_else(||\"unknown\".to_string()),\"job_id\":job_id,\"chain_id\":chain_id,\"client_address\"")
        .expect("the encrypted acknowledgement");
    let window = &src[enc_ack..];
    let window = &window[..window.find(".send(").unwrap()];
    in_order(
        window,
        &[
            "crate::api::deposit_guard::apply_tokens_left(",
            "crate::api::reload_grace::apply_settled(&mutresponse,server.settled_sessions().reason_for(jid).is_some(),server.job_work().is_closing(jid),);",
        ],
    );
    assert_eq!(src.matches("apply_settled(").count(), 1);
}

/// Every action name the socket loop compares a frame's `action` with, in
/// either form the loop uses: `frame_action == Some("x")`, or
/// `<value>.get("action").and_then(|v| v.as_str()) == Some("x")` whatever the
/// closure's name. (A `match` on the action is not used in the loop; a new
/// route written that way would not be seen, and is named here so that a
/// reviewer looks for it.)
fn routed_actions(lp: &str) -> Vec<String> {
    let mut out = Vec::new();
    for (i, _) in lp.match_indices("==Some(\"") {
        let before = &lp[..i];
        let on_action = before.ends_with("frame_action")
            || before
                .rfind(".get(\"action\").and_then(|")
                .is_some_and(|k| {
                    let tail = &before[k + ".get(\"action\").and_then(|".len()..];
                    // `x|x.as_str())` for a one-word closure variable
                    tail.split_once('|').is_some_and(|(var, rest)| {
                        !var.is_empty()
                            && var.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                            && rest == format!("{var}.as_str())")
                    })
                });
        if on_action {
            let rest = &lp[i + "==Some(\"".len()..];
            out.push(rest[..rest.find('"').unwrap()].to_string());
        }
    }
    out.sort();
    out.dedup();
    out
}

#[test]
fn the_loop_routes_exactly_the_work_actions_of_the_plan() {
    // R6: a new action routed by the loop must be named here and in the
    // marks. mutations: an action added to the loop's routing in the
    // `.get("action")` form; in the `frame_action ==` form.
    let src = server();
    let at = src.find("asyncfnhandle_websocket(").expect("the loop");
    let routed = routed_actions(&src[at..]);
    assert_eq!(
        routed,
        vec![
            "image_generation",
            "ltx_generate",
            "train",
            "train_cancel",
            "transcode",
            "transcode_result",
        ]
    );
    for action in &routed {
        let want = match action.as_str() {
            "image_generation" => FrameMark::Chat,
            "transcode_result" | "train_cancel" => FrameMark::Nothing,
            _ => FrameMark::OtherWork,
        };
        assert_eq!(frame_mark(Some(action), None, true), want, "{action}");
    }
}

#[test]
fn the_receiver_is_wrapped_where_the_socket_is_split() {
    // mutation: a loop reading the raw half by another name (the socket used
    // again, or the raw half kept). The wrap itself cannot be removed and still
    // compile: the close path and both inits call the adaptor's own methods.
    let src = server();
    let at = src.find("asyncfnhandle_websocket(").expect("the loop");
    let lp = &src[at..];
    assert!(lp.contains(
        "let(mutws_sender,ws_receiver)=socket.split();letmutws_receiver=crate::api::reload_grace::LeavingReceiver::new(ws_receiver);"
    ));
    assert_eq!(
        lp.matches("socket.").count(),
        1,
        "the socket is used only at the split"
    );
    assert!(!src.contains("SplitStream"));
}
