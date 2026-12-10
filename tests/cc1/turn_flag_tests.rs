// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! A cancel belongs to ONE turn (plan CC1 section 2a). Up to 8.71.0 a session
//! had one flag that every turn shared and each new turn reset: a new turn
//! could take back the cancel of a turn that had not read it yet, and a store
//! made late for one turn could stop the next.

use fabstir_llm_node::api::websocket::session::WebSocketSession;
use std::sync::atomic::Ordering;

#[test]
fn a_new_turn_neither_takes_back_the_last_turns_cancel_nor_inherits_it() {
    let session = WebSocketSession::new("turns");
    let first = session.turn_cancel.begin_turn();
    first.store(true, Ordering::Release);
    let second = session.turn_cancel.begin_turn();
    assert!(
        first.load(Ordering::Acquire),
        "the first turn stays cancelled"
    );
    assert!(
        !second.load(Ordering::Acquire),
        "the second turn starts clean"
    );
    // A store made late for the first turn does not reach the second.
    first.store(true, Ordering::Release);
    assert!(!second.load(Ordering::Acquire));
}

#[test]
fn a_cancel_for_the_session_reaches_every_running_turn_and_no_later_one() {
    let session = WebSocketSession::new("turns");
    let ended = session.turn_cancel.begin_turn();
    let one = session.turn_cancel.begin_turn();
    let two = session.turn_cancel.begin_turn();
    drop(ended);
    // The handler works on a copy of the session: the flags are shared with it.
    let copy = session.clone();
    assert_eq!(copy.turn_cancel.cancel_running(), 2);
    assert!(one.load(Ordering::Acquire) && two.load(Ordering::Acquire));
    let later = session.turn_cancel.begin_turn();
    assert!(
        !later.load(Ordering::Acquire),
        "a cancel does not wait for a turn to come"
    );
    drop((one, two));
    assert_eq!(
        session.turn_cancel.cancel_running(),
        1,
        "only the turn still running"
    );
    assert!(later.load(Ordering::Acquire));
}

fn squeezed(text: &str) -> String {
    text.lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .flat_map(str::chars)
        .filter(|c| !c.is_whitespace())
        .collect()
}

#[test]
fn the_server_gives_each_turn_its_own_flag_and_never_resets_one() {
    let src = squeezed(include_str!("../../src/api/server.rs"));
    // Both turn starts (encrypted, plaintext).
    assert_eq!(
        src.matches("Some(session.turn_cancel.begin_turn())")
            .count(),
        2
    );
    // A stream_cancel that no turn's own loop read.
    assert_eq!(
        src.matches("session.turn_cancel.cancel_running()").count(),
        1
    );
    // Nothing sets a cancel flag back to false.
    assert!(!src.contains(".store(false,std::sync::atomic::Ordering::Release)"));
}

#[test]
fn the_first_count_of_a_job_uses_the_interval_read_before_the_first_frame() {
    // The chain read must not sit between a frame's write and its count, and a
    // turn that sends nothing must leave no tracker (the expiry sweeper walks
    // the trackers): the value is read ahead and only handed over.
    let manager = squeezed(include_str!("../../src/contracts/checkpoint_manager.rs"));
    assert!(manager.contains(
        "letproof_interval=ifneeds_new_tracker{matchinterval_ahead{Some(interval)=>interval,None=>self.query_session_proof_interval(job_id).await,}}else{0"
    ));
    let ahead = manager
        .find("pubasyncfnproof_interval_ahead(&self,job_id:u64)->Option<u64>{")
        .expect("the read-ahead");
    let body = &manager[ahead..manager[ahead..].find("pubasyncfntrack_tokens(").unwrap() + ahead];
    assert!(body.contains("returnNone;}Some(self.query_session_proof_interval(job_id).await)}"));
    assert!(!body.contains("insert"), "the read-ahead creates nothing");
    let producers = squeezed(include_str!("../../src/api/turn_producer.rs"));
    assert!(producers.contains(
        "ifletSome(interval)=cm.proof_interval_ahead(jid).await{let_=self.proof_interval.set(interval);}"
    ));
    assert!(producers.contains(
        // SI1 (SI-D5): the tracker is handed the caller's state key
        "cm.track_tokens_ahead(jid,u64::from(tokens),self.state_key.clone(),self.proof_interval.get().copied(),)"
    ));
}
