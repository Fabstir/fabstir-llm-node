// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! CL1.4 and CL1.4b read as source: the end frames and the acknowledgement
//! are inline in the socket loop, which cannot be driven without a socket, a
//! model and a chain. These scans prove TEXT: that the figure is written at
//! the four end frames of a turn that ran, under the frame's own job, and
//! nowhere else; that the new code names no grant, count or claim; that the
//! endpoint reaches a completion only through `complete_if_unowned`, which is
//! byte for byte what it was. That a complete reply's figure equals the
//! ledger is shown by the paid check of CL1.6. Each test names the mutation
//! that turns it red.

use super::{between, squeezed};

fn server() -> String {
    squeezed(include_str!("../../src/api/server.rs"))
}

const APPLY: &str = "crate::api::deposit_guard::apply_tokens_left(";

/// Every occurrence of `needle` in `src`, as the text from it up to the next `end`.
fn each<'a>(src: &'a str, needle: &str, end: &str) -> Vec<&'a str> {
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(at) = src[from..].find(needle) {
        let start = from + at;
        let len = src[start..]
            .find(end)
            .unwrap_or_else(|| panic!("{end} not found"));
        out.push(&src[start..start + len]);
        from = start + needle.len();
    }
    out
}

#[test]
fn the_figure_is_written_at_the_four_end_frames_under_the_frames_own_job() {
    // mutations: a site left out; the connection's job read in the encrypted
    // consumer (`job_id` for `frame_job`); the plaintext consumer reading
    // another job than the one its gate and count use.
    let src = server();
    let cancelled = each(
        &src,
        r#"json!({"type":"stream_end","reason":"cancelled""#,
        "send_chat_frame(",
    );
    let complete = each(
        &src,
        r#"json!({"type":"stream_end","reason":"complete""#,
        "send_chat_frame(",
    );
    assert_eq!(cancelled.len(), 2);
    assert_eq!(complete.len(), 2);
    let encrypted =
        |name: &str| format!("{APPLY}&mut{name},deposit_tokens_left_for(&server,frame_job).await)");
    let plaintext = |name: &str| {
        format!("{APPLY}&mut{name},deposit_tokens_left_for(&server,billed_job).await)")
    };
    // Encrypted consumer first in the file, plaintext second.
    assert!(
        cancelled[0].contains(&encrypted("end_msg")),
        "{}",
        cancelled[0]
    );
    assert!(
        complete[0].contains(&encrypted("stream_end_msg")),
        "{}",
        complete[0]
    );
    assert!(
        cancelled[1].contains(&plaintext("end_msg")),
        "{}",
        cancelled[1]
    );
    assert!(
        complete[1].contains(&plaintext("end_msg")),
        "{}",
        complete[1]
    );
}

#[test]
fn the_figure_is_not_written_anywhere_else() {
    // mutations: the field on a refusal's or a broken turn's stream_end; a
    // literal 0 in the refusal builders.
    let src = server();
    assert_eq!(
        src.matches(APPLY).count(),
        5,
        "four end frames and the acknowledgement"
    );
    for frame in each(&src, r#"json!({"type":"stream_end","reason":"error""#, ";") {
        assert!(!frame.contains("deposit_tokens_left"), "{frame}");
    }
    let guard = squeezed(include_str!("../../src/api/deposit_guard.rs"));
    let refusals = between(&guard, "pubfnrefusal_stream_end(", "pubfnrest_body(");
    assert!(!refusals.contains("deposit_tokens_left"));
    assert!(!refusals.contains("apply_tokens_left"));
}

#[test]
fn the_acknowledgement_carries_it_from_the_inits_own_job_unless_settled() {
    // mutations: the settled test dropped at the ack; another job read; the
    // plaintext acknowledgement given the field.
    let src = server();
    let acks = each(&src, r#""type":"session_init_ack""#, "ws_sender");
    assert_eq!(acks.len(), 2);
    assert!(
        !acks[0].contains("deposit_tokens_left"),
        "the plaintext ack"
    );
    let encrypted = between(
        &src[src.find(acks[1]).unwrap()..],
        r#""type":"session_init_ack""#,
        ".send(",
    );
    assert!(
        encrypted.contains(
            "ifletSome(jid)=job_id{letannounced=server.settled_sessions().reason_for(jid).is_some()||server.job_work().is_closing(jid);\
             crate::api::deposit_guard::apply_tokens_left(&mutresponse,\
             crate::api::deposit_guard::ack_tokens_left(announced,deposit_tokens_left_for(&server,Some(jid)).await,),);}"
        ),
        "{encrypted}"
    );
}

#[test]
fn the_new_code_names_no_grant_count_or_claim() {
    // mutations: the gate called to get a figure (a tracker created, a grant
    // made); the trackers' write lock taken.
    let src = server();
    // The helper sits right before `deposit_gate_refusal`, the accessor right
    // before `deposit_gate` (comment lines are not in the squeezed text).
    let helper = between(
        &src,
        "asyncfndeposit_tokens_left_for(",
        "asyncfndeposit_gate_refusal(",
    );
    let cm = squeezed(include_str!("../../src/contracts/checkpoint_manager.rs"));
    let accessor = between(
        &cm,
        "pubasyncfndeposit_tokens_left(",
        "pubasyncfndeposit_gate(",
    );
    assert!(
        accessor.contains("self.job_trackers.read().await"),
        "{accessor}"
    );
    for body in [helper, accessor] {
        for forbidden in [
            "deposit_gate",
            "gate_on_open_ledger",
            ".write()",
            "or_insert",
            "reserve",
            "track_tokens",
            "plan_claim",
            "claim_started",
            "force_checkpoint",
        ] {
            assert!(!body.contains(forbidden), "{forbidden} in {body}");
        }
    }
    assert!(accessor.contains("deposit_ledger::tokens_left("));
}

#[test]
fn the_endpoint_completes_only_through_complete_if_unowned_after_the_read() {
    // mutations: a completion by another path; `complete_if_unowned` called
    // before the record is read.
    let end = squeezed(include_str!("../../src/api/session_end.rs"));
    let decide = between(&end, "pubasyncfndecide(", "fnlogged(");
    assert_eq!(decide.matches("complete_if_unowned(").count(), 1);
    for forbidden in [
        "complete_session_job",
        "deposit_gate",
        "track_tokens",
        "submit_claim",
        "announce(",
    ] {
        assert!(!end.contains(forbidden), "{forbidden}");
    }
    let read = decide.find("session_record_raw(").expect("the read");
    let in_use = decide.find("state_excluding(").expect("the in-use test");
    let complete = decide.find("complete_if_unowned(").expect("the completion");
    assert!(in_use < read && read < complete);
}

#[test]
fn complete_if_unowned_and_the_completer_are_byte_for_byte_what_they_were() {
    // mutation: any edit to either.
    let work = include_str!("../../src/api/job_work.rs");
    let want = include_str!("fixtures/complete_if_unowned.rs.txt");
    assert!(work.contains(want), "complete_if_unowned changed");
    let server = include_str!("../../src/api/server.rs");
    let want = include_str!("fixtures/job_work_for.rs.txt");
    assert!(server.contains(want), "job_work_for changed");
}

#[test]
fn the_route_is_registered_and_the_markers_are_added_at_run_time() {
    // mutations: the route not registered; a marker put in the static list.
    let src = server();
    assert!(src.contains(
        r#".route("/v1/session-end",post(crate::api::session_end::session_end_handler),)"#
    ));
    let wrapper = between(
        &src,
        "pubasyncfnversion_body_with_tool_calling(",
        "pubfnversion_body(",
    );
    assert!(wrapper.contains("crate::api::deposit_guard::TOKENS_LEFT_MARKER"));
    assert!(wrapper.contains("crate::api::session_end::MARKER"));
    let version = include_str!("../../src/version.rs");
    assert!(!version.contains("\"deposit-tokens-left\""));
    assert!(!version.contains("\"session-end-on-request\""));
}
