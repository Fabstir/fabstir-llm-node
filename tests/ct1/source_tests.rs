// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! The three gates that count a turn (plan CT1 D9) and the completion's order
//! of steps (D10), read as source: the gates are inline in the WebSocket
//! handler and the REST handler and cannot be driven without a socket and a
//! model. Each test names the mutation that turns it red.

fn server() -> &'static str {
    include_str!("../../src/api/server.rs")
}

fn manager() -> &'static str {
    include_str!("../../src/contracts/checkpoint_manager.rs")
}

/// The code without its whitespace AND without its comment lines.
fn squeezed(text: &str) -> String {
    text.lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .flat_map(str::chars)
        .filter(|c| !c.is_whitespace())
        .collect()
}

/// The guard, declared OUTSIDE the gate's `if let` block, so it lives to the
/// end of the message, not to the gate's closing brace.
const DECLARED: &str =
    "letmut_turn_in_flight:Option<crate::api::session_settled::TurnInFlight>=None;";

#[test]
fn the_encrypted_gate_counts_a_turn_for_inline_work_and_keeps_it_to_the_end_of_the_message() {
    // mutations: the guard declared inside the gate's block; bound to `_`;
    // `reason_for` kept for chat turns; training counted as a turn; the turn
    // read from `named` (a type-named cancel with no action) instead of `action`.
    let src = squeezed(server());
    let gate = format!(
        // SI1 (SI-D1): the frame's own job (`frame_job`), never its label
        "{DECLARED}ifletSome(jid)=frame_job{{"
    );
    let at = src.find(&gate).expect("the encrypted gate, with its guard declared before it");
    let body = &src[at..at + 1400];
    for step in [
        "letrefusable=crate::api::session_settled::refused_when_settled(\"encrypted_message\",named,);",
        "letrefused=ifcrate::api::session_settled::encrypted_action_is_turn(frame_action){",
        "matchsettled.enter_turn(jid){Ok(turn)=>{_turn_in_flight=Some(turn);false}Err(_)=>refusable,}",
        "}else{refusable&&settled.reason_for(jid).is_some()};ifrefused{send_session_settled_refusal(",
    ] {
        assert!(body.contains(step), "missing step: {step}");
    }
}

#[test]
fn the_plaintext_billed_job_gate_counts_a_turn_on_the_job_the_request_bills() {
    // mutations: the guard declared inside the block; `reason_for` kept.
    let src = squeezed(server());
    let gate = format!(
        "{DECLARED}ifletSome(jid)=billed_job{{letentered=settled.enter_turn(jid);ifletOk(turn)=entered{{_turn_in_flight=Some(turn);}}else{{send_session_settled_refusal("
    );
    assert!(src.contains(&gate), "the plaintext billed-job gate");
}

#[test]
fn the_rest_gate_counts_a_turn_for_the_length_of_the_call() {
    // mutations: the guard declared inside the block; `reason_for` kept.
    let src = squeezed(server());
    let gate = format!(
        "{DECLARED}ifletSome(jid)=crate::api::session_settled::request_job(request.job_id,request.session_id.as_deref()){{letentered=server.settled_sessions().enter_turn(jid);ifletOk(turn)=entered{{_turn_in_flight=Some(turn);}}else{{"
    );
    assert!(src.contains(&gate), "the REST gate");
}

#[test]
fn exactly_three_gates_count_a_turn_and_the_every_frame_gate_is_unchanged() {
    // mutation: a fourth site (the every-frame plaintext gate, which guards
    // the connection's job and bills nothing) made to count a turn.
    let src = squeezed(server());
    assert_eq!(src.matches(".enter_turn(").count(), 3);
    assert_eq!(src.matches(DECLARED).count(), 3);
    assert!(src.contains(
        "&&crate::api::session_settled::refused_when_settled(frame_type,None)&&settled.reason_for(jid).is_some()"
    ));
}

#[test]
fn the_completion_closes_the_door_then_waits_then_takes_the_latch() {
    // mutations: the wait removed; the wait before `announce` (new work would
    // be accepted during it); the wait after the latch.
    let src = squeezed(manager());
    let start = src
        .find("pubasyncfncomplete_session_job_because(")
        .expect("complete_session_job_because");
    let body = &src[start..start + 700];
    let announce = body.find("self.settled_sessions.announce(job_id,why);").expect("announce");
    let wait = body.find("self.wait_for_turns(job_id).await;").expect("the wait");
    let latch = body.find("self.completion_guard.acquire(job_id).await").expect("the latch");
    assert!(announce < wait && wait < latch);
}

#[test]
fn the_wait_skips_a_job_confirmed_settled_and_reads_its_bound() {
    // mutation: the short cut on `reason_for` (always set by the announce just
    // made) instead of the confirmed settlement → no completion would wait.
    let src = squeezed(manager());
    let start = src.find("pub(crate)asyncfnwait_for_turns(").expect("wait_for_turns");
    let body = &src[start..start + 600];
    assert!(body.contains("ifself.completion_guard.is_settled(job_id).await{return;}"));
    assert!(!body.contains("reason_for("));
    assert!(body.contains("crate::api::session_settled::turn_wait_from_env()"));
}

#[test]
fn the_version_lists_the_feature() {
    assert!(fabstir_llm_node::version::FEATURES.contains(&"settles-after-reply"));
    assert_eq!(fabstir_llm_node::version::VERSION_NUMBER, "8.78.0");
}
