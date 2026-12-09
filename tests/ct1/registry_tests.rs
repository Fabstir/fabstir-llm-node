// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! The turns-in-flight registry (plan CT1 D8) and its bounded wait (D10).
//! Each test names the mutation that turns it red.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use fabstir_llm_node::api::session_settled::{
    encrypted_action_is_turn, reason, turn_wait_from, SettledSessions, TURN_WAIT_DEFAULT_SECS,
};

#[test]
fn a_turn_entered_before_the_decision_is_counted_and_one_after_is_refused_with_its_reason() {
    // mutation: `enter_turn` skips the settled check → the second enter succeeds.
    let reg = SettledSessions::new();
    let turn = reg.enter_turn(5).expect("not settled yet");
    assert_eq!(turn.job_id(), 5);
    assert_eq!(reg.turns_in_flight(5), 1);
    reg.announce(5, reason::EXPIRED);
    assert_eq!(reg.enter_turn(5).err(), Some("expired"));
    // The refused enter counted nothing; the earlier turn still runs.
    assert_eq!(reg.turns_in_flight(5), 1);
    // Another job is untouched.
    assert!(reg.enter_turn(6).is_ok());
}

#[test]
fn the_count_falls_when_the_guard_goes_and_an_entry_at_zero_is_removed() {
    // mutation: the guard's drop does nothing → the count stays at 2.
    let reg = SettledSessions::new();
    let a = reg.enter_turn(7).unwrap();
    let b = reg.enter_turn(7).unwrap();
    assert_eq!(reg.turns_in_flight(7), 2);
    drop(a);
    assert_eq!(reg.turns_in_flight(7), 1);
    drop(b);
    assert_eq!(reg.turns_in_flight(7), 0);
    assert_eq!(reg.jobs_with_turns(), 0, "an entry at zero is removed");
}

#[test]
fn a_guard_dropped_by_a_panic_ends_its_turn() {
    let reg = Arc::new(SettledSessions::new());
    let inner = reg.clone();
    let joined = std::thread::spawn(move || {
        let _turn = inner.enter_turn(8).unwrap();
        panic!("a turn that panics");
    })
    .join();
    assert!(joined.is_err());
    assert_eq!(reg.turns_in_flight(8), 0);
    // The registry still works afterwards (its lock is entered when poisoned).
    assert!(reg.enter_turn(8).is_ok());
}

#[tokio::test]
async fn a_guard_in_an_aborted_task_ends_its_turn() {
    let reg = Arc::new(SettledSessions::new());
    let inner = reg.clone();
    let task = tokio::spawn(async move {
        let _turn = inner.enter_turn(9).unwrap();
        tokio::time::sleep(Duration::from_secs(3600)).await;
    });
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(reg.turns_in_flight(9), 1);
    task.abort();
    let _ = task.await;
    assert_eq!(reg.turns_in_flight(9), 0);
}

#[tokio::test]
async fn the_wait_ends_when_the_last_guard_goes() {
    // mutation: `turns_done` returns at once → it returns before 400 ms.
    let reg = Arc::new(SettledSessions::new());
    let first = reg.enter_turn(10).unwrap();
    let second = reg.enter_turn(10).unwrap();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(150)).await;
        drop(first);
        tokio::time::sleep(Duration::from_millis(300)).await;
        drop(second);
    });
    let started = Instant::now();
    assert!(reg.turns_done(10, Duration::from_secs(10)).await);
    let waited = started.elapsed();
    assert!(waited >= Duration::from_millis(400), "returned after {waited:?}");
    assert!(waited < Duration::from_secs(3), "returned after {waited:?}");
}

#[tokio::test]
async fn the_wait_is_bounded() {
    // mutation: the bound ignored → this test hangs past its timeout.
    let reg = SettledSessions::new();
    let _turn = reg.enter_turn(11).unwrap();
    let started = Instant::now();
    let done = tokio::time::timeout(
        Duration::from_secs(5),
        reg.turns_done(11, Duration::from_millis(300)),
    )
    .await
    .expect("the wait must end at its bound");
    assert!(!done);
    assert!(started.elapsed() >= Duration::from_millis(300));
}

#[tokio::test]
async fn a_job_with_no_turn_does_not_wait() {
    let reg = SettledSessions::new();
    let started = Instant::now();
    assert!(reg.turns_done(12, Duration::from_secs(10)).await);
    assert!(started.elapsed() < Duration::from_millis(100));
}

#[test]
fn the_bound_reads_its_setting_and_falls_back() {
    // mutation: the setting ignored → 60 reads as 900.
    assert_eq!(TURN_WAIT_DEFAULT_SECS, 900);
    assert_eq!(turn_wait_from(None), Duration::from_secs(900));
    assert_eq!(turn_wait_from(Some("60")), Duration::from_secs(60));
    assert_eq!(turn_wait_from(Some(" 30 ")), Duration::from_secs(30));
    assert_eq!(turn_wait_from(Some("soon")), Duration::from_secs(900));
    assert_eq!(turn_wait_from(Some("")), Duration::from_secs(900));
}

#[test]
fn every_encrypted_action_is_a_turn_but_a_training_run_and_an_ltx_clip() {
    // mutations: a training run counted as a turn → it would wait on itself
    // (it completes its own session from inside its loop iteration); the
    // refused-when-settled test left out → a transcode counted as a turn.
    assert!(encrypted_action_is_turn(None));
    assert!(encrypted_action_is_turn(Some("image_generation")));
    // An action the loop does not route falls through to the chat turn.
    assert!(encrypted_action_is_turn(Some("something_new")));
    assert!(!encrypted_action_is_turn(Some("train")));
    assert!(!encrypted_action_is_turn(Some("ltx_generate")));
    // Frames that start no work, or that their own gate refuses.
    for quiet in ["transcode", "transcode_result", "transcode_cancel", "ltx_cancel", "train_cancel"] {
        assert!(!encrypted_action_is_turn(Some(quiet)), "{quiet}");
    }
}

#[test]
fn the_bound_is_read_from_its_named_setting() {
    // mutation: a typo in the variable's name → 7 reads as the default 900.
    std::env::set_var("SESSION_SETTLE_TURN_WAIT_SECS", "7");
    let bound = fabstir_llm_node::api::session_settled::turn_wait_from_env();
    std::env::remove_var("SESSION_SETTLE_TURN_WAIT_SECS");
    assert_eq!(bound, Duration::from_secs(7));
}

/// A supplement, with no mutation claimed (plan section 2a): many threads
/// entering and leaving while the decision is made never leave a turn that
/// entered after the wait ended.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn no_turn_is_counted_after_the_wait_has_ended() {
    let reg = Arc::new(SettledSessions::new());
    let stop = Arc::new(AtomicBool::new(false));
    let entered = Arc::new(AtomicUsize::new(0));
    let mut threads = Vec::new();
    for _ in 0..6 {
        let (reg, stop, entered) = (reg.clone(), stop.clone(), entered.clone());
        threads.push(std::thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                if let Ok(turn) = reg.enter_turn(13) {
                    entered.fetch_add(1, Ordering::Relaxed);
                    std::thread::sleep(Duration::from_micros(200));
                    drop(turn);
                }
            }
        }));
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    reg.announce(13, reason::EXPIRED);
    assert!(reg.turns_done(13, Duration::from_secs(10)).await);
    let at_end = entered.load(Ordering::Relaxed);
    tokio::time::sleep(Duration::from_millis(100)).await;
    stop.store(true, Ordering::Relaxed);
    for t in threads {
        t.join().unwrap();
    }
    assert!(at_end > 0, "the threads did enter before the decision");
    assert_eq!(entered.load(Ordering::Relaxed), at_end, "a turn entered after the wait");
    assert_eq!(reg.turns_in_flight(13), 0);
}
