// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! RG1.1 (plan D1 to D3): the marks of a job and their pure rule, the close
//! grace (arm, cancel, fire) and its setting. The registry is
//! `JobWork::new(recording completer, a transcode grace)` followed by
//! `install_close_grace(a second recording completer, a grace)`. Timers run on
//! tokio's paused clock. Each test names the mutation that turns it red.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::http::StatusCode;
use ethers::signers::{LocalWallet, Signer};
use ethers::types::{Address, U256};
use fabstir_llm_node::api::job_work::{
    close_grace_from, frame_mark, CloseHold, Completer, FrameMark, JobWork, NotHeld,
    CLOSE_GRACE_DEFAULT_SECS, CLOSE_GRACE_MAX_SECS,
};
use fabstir_llm_node::api::session_end::{
    decide, session_end_digest, EndContext, SessionRecordSource, SESSION_END_SCHEME,
};
use k256::ecdsa::SigningKey;
use serde_json::{json, Value};

const JOB: u64 = 1897;
const GRACE: Duration = Duration::from_secs(900);
const TRANSCODE_GRACE: Duration = Duration::from_secs(60);

type Calls = Arc<Mutex<Vec<u64>>>;

fn recording() -> (Completer, Calls) {
    let calls: Calls = Arc::new(Mutex::new(Vec::new()));
    let sink = calls.clone();
    (Arc::new(move |job| sink.lock().unwrap().push(job)), calls)
}

fn calls(c: &Calls) -> Vec<u64> {
    c.lock().unwrap().clone()
}

/// The registry under test: (registry, the `WORK_FINISHED` completer's calls,
/// the close completer's calls).
fn registry(grace: Duration) -> (Arc<JobWork>, Calls, Calls) {
    let (work_finished, finished) = recording();
    let (close, closed) = recording();
    let work = JobWork::new(work_finished, TRANSCODE_GRACE);
    work.install_close_grace(close, grace);
    (work, finished, closed)
}

/// A connection that carried `job`, sent frames with these marks, and closed.
fn chat_closed(work: &Arc<JobWork>, job: u64, marks: &[FrameMark]) {
    work.connection_opened(job, "c1");
    for m in marks {
        work.note_frame(job, *m);
    }
    let left = work.connection_closed(job, "c1");
    assert!(left.completes_on_close());
}

async fn at(secs: u64, start: tokio::time::Instant) {
    tokio::time::sleep_until(start + Duration::from_secs(secs)).await;
}

#[test]
fn the_mark_is_read_from_the_action_the_type_and_the_turn() {
    // mutations: any admitted turn marks chat (an unknown action or a cancel
    // by type would); image generation counted as other work; a fetch counted
    // as work; admission ignored.
    assert_eq!(frame_mark(None, None, true), FrameMark::Chat, "a chat turn");
    assert_eq!(frame_mark(None, Some("prompt"), true), FrameMark::Chat);
    assert_eq!(
        frame_mark(Some("image_generation"), None, true),
        FrameMark::Chat
    );
    for cancel in [
        "stream_cancel",
        "ltx_cancel",
        "train_cancel",
        "transcode_cancel",
    ] {
        assert_eq!(
            frame_mark(None, Some(cancel), true),
            FrameMark::Nothing,
            "{cancel}"
        );
        assert_eq!(
            frame_mark(Some(cancel), None, false),
            FrameMark::Nothing,
            "{cancel}"
        );
    }
    assert_eq!(
        frame_mark(Some("relight_everything"), None, true),
        FrameMark::Nothing,
        "an action this host does not route runs as a chat turn but marks nothing"
    );
    for work in ["ltx_generate", "train", "transcode"] {
        assert_eq!(
            frame_mark(Some(work), None, false),
            FrameMark::OtherWork,
            "{work}"
        );
        assert_eq!(
            frame_mark(Some(work), None, true),
            FrameMark::OtherWork,
            "{work}"
        );
    }
    assert_eq!(
        frame_mark(Some("transcode_result"), None, false),
        FrameMark::Nothing
    );
    assert_eq!(
        frame_mark(None, None, false),
        FrameMark::Nothing,
        "not admitted"
    );
    assert_eq!(
        frame_mark(Some("image_generation"), None, false),
        FrameMark::Nothing
    );
}

#[tokio::test(start_paused = true)]
async fn a_chat_only_job_is_held_and_completed_once_when_the_grace_ends() {
    // mutations: completed at once; never completed; the WORK_FINISHED
    // completer used; `closing` set by the fire.
    let start = tokio::time::Instant::now();
    let (work, finished, closed) = registry(GRACE);
    chat_closed(&work, JOB, &[FrameMark::Chat]);
    assert_eq!(work.hold_after_last_close(JOB), CloseHold::Held);
    assert!(work.in_close_grace(JOB));
    at(899, start).await;
    assert!(calls(&closed).is_empty(), "nothing before the grace ends");
    at(901, start).await;
    assert_eq!(calls(&closed), vec![JOB]);
    assert!(calls(&finished).is_empty());
    assert!(
        !work.is_closing(JOB),
        "the grace's end does not set closing (plan N3)"
    );
    assert!(!work.in_close_grace(JOB));
    at(5_000, start).await;
    assert_eq!(calls(&closed), vec![JOB], "once");
}

#[tokio::test(start_paused = true)]
async fn a_job_with_no_chat_frame_is_not_held() {
    // mutation: test 4 dropped (no chat frame needed).
    let start = tokio::time::Instant::now();
    let (work, finished, closed) = registry(GRACE);
    chat_closed(&work, JOB, &[FrameMark::Nothing]);
    assert_eq!(
        work.hold_after_last_close(JOB),
        CloseHold::No(NotHeld::NotAChat)
    );
    assert!(!work.in_close_grace(JOB));
    at(2_000, start).await;
    assert!(calls(&closed).is_empty() && calls(&finished).is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_job_that_carried_a_render_a_training_run_or_a_transcode_is_not_held() {
    // mutations: test 5 dropped; the later mark overwriting the earlier.
    for (i, action) in ["ltx_generate", "train", "transcode"].iter().enumerate() {
        let other = frame_mark(Some(action), None, true);
        let chat = frame_mark(None, None, true);
        for (n, marks) in [vec![other], vec![other, chat], vec![chat, other]]
            .iter()
            .enumerate()
        {
            let (work, _, _) = registry(GRACE);
            let job = 100 + (i * 10 + n) as u64;
            chat_closed(&work, job, marks);
            assert_eq!(
                work.hold_after_last_close(job),
                CloseHold::No(NotHeld::NotAChat),
                "{action}, order {n}"
            );
        }
    }
}

#[tokio::test(start_paused = true)]
async fn a_connection_that_returns_cancels_the_grace() {
    // mutation: `connection_opened` does not clear the pending grace. The
    // returning connection closes again WITHOUT arming (it left on purpose)
    // before the grace ends, so no registered connection hides the mutation
    // behind the fire's second look.
    let start = tokio::time::Instant::now();
    let (work, finished, closed) = registry(GRACE);
    chat_closed(&work, JOB, &[FrameMark::Chat]);
    assert_eq!(work.hold_after_last_close(JOB), CloseHold::Held);
    at(200, start).await;
    work.connection_opened(JOB, "c2");
    assert!(!work.in_close_grace(JOB), "cancelled at registration");
    at(300, start).await;
    assert!(work.connection_closed(JOB, "c2").completes_on_close());
    at(2_000, start).await;
    assert!(calls(&closed).is_empty(), "the cancelled grace never fires");
    assert!(calls(&finished).is_empty());

    // And a connection still registered when the sleep ends: nothing either.
    let (work, _, closed) = registry(GRACE);
    let start = tokio::time::Instant::now();
    chat_closed(&work, JOB, &[FrameMark::Chat]);
    assert_eq!(work.hold_after_last_close(JOB), CloseHold::Held);
    at(200, start).await;
    work.connection_opened(JOB, "c2");
    at(2_000, start).await;
    assert!(calls(&closed).is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_second_close_starts_a_whole_new_grace() {
    // mutation: the number not renewed at arming (the first timer completes
    // at 900 s).
    let start = tokio::time::Instant::now();
    let (work, _, closed) = registry(GRACE);
    chat_closed(&work, JOB, &[FrameMark::Chat]);
    assert_eq!(work.hold_after_last_close(JOB), CloseHold::Held);
    at(200, start).await;
    work.connection_opened(JOB, "c2");
    assert!(work.connection_closed(JOB, "c2").completes_on_close());
    assert_eq!(work.hold_after_last_close(JOB), CloseHold::Held);
    at(1_000, start).await;
    assert!(calls(&closed).is_empty(), "nothing at 900 s");
    at(1_101, start).await;
    assert_eq!(calls(&closed), vec![JOB], "once, at 1,100 s");
}

#[tokio::test(start_paused = true)]
async fn a_connection_that_arrives_before_the_arming_keeps_the_job() {
    // mutations: "held" answered (a timer over a registered connection); "no"
    // answered (the caller would complete under the new connection).
    let start = tokio::time::Instant::now();
    let (work, finished, closed) = registry(GRACE);
    chat_closed(&work, JOB, &[FrameMark::Chat]);
    work.connection_opened(JOB, "c2");
    assert_eq!(work.hold_after_last_close(JOB), CloseHold::Taken);
    assert!(!work.in_close_grace(JOB));
    at(5_000, start).await;
    assert!(calls(&closed).is_empty() && calls(&finished).is_empty());

    // A unit of work that began meanwhile holds it too.
    let (work, _, _) = registry(GRACE);
    chat_closed(&work, 7, &[FrameMark::Chat]);
    let guard = work.begin(7).expect("accepted");
    assert_eq!(work.hold_after_last_close(7), CloseHold::Taken);
    drop(guard);
}

#[tokio::test(start_paused = true)]
async fn a_closing_job_is_not_held() {
    // mutation: the closing test removed (a grace armed on a job whose
    // completion is decided).
    let (work, finished, _) = registry(GRACE);
    chat_closed(&work, JOB, &[FrameMark::Chat]);
    assert!(work.complete_if_unowned(JOB));
    assert_eq!(calls(&finished), vec![JOB]);
    assert_eq!(
        work.hold_after_last_close(JOB),
        CloseHold::No(NotHeld::Closing)
    );
    assert!(!work.in_close_grace(JOB));
}

#[test]
fn with_no_runtime_the_job_is_not_held() {
    // mutation: the runtime test removed (a grace recorded with no timer to
    // end it, so nobody would ever complete the job).
    let (work, _, closed) = registry(GRACE);
    chat_closed(&work, JOB, &[FrameMark::Chat]);
    assert_eq!(
        work.hold_after_last_close(JOB),
        CloseHold::No(NotHeld::NoRuntime)
    );
    assert!(!work.in_close_grace(JOB));
    assert!(calls(&closed).is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_registry_with_no_close_grace_installed_holds_nothing() {
    // mutation: a registry with nothing installed holds with a default.
    let (completer, _) = recording();
    let work = JobWork::new(completer, TRANSCODE_GRACE);
    chat_closed(&work, JOB, &[FrameMark::Chat]);
    assert_eq!(work.hold_after_last_close(JOB), CloseHold::No(NotHeld::Off));
    assert_eq!(work.close_grace_secs(), 0);
}

#[tokio::test(start_paused = true)]
async fn a_grace_of_zero_holds_nothing() {
    // mutation: 0 read as the default.
    let (work, _, _) = registry(close_grace_from(Some("0")));
    chat_closed(&work, JOB, &[FrameMark::Chat]);
    assert_eq!(work.hold_after_last_close(JOB), CloseHold::No(NotHeld::Off));
    assert_eq!(work.close_grace_secs(), 0);
    let (work, _, _) = registry(GRACE);
    assert_eq!(work.close_grace_secs(), 900);
}

#[test]
fn the_setting_reads_its_default_its_zero_and_its_ceiling() {
    // mutations: no ceiling; not a number read as 0.
    assert_eq!(CLOSE_GRACE_DEFAULT_SECS, 900);
    assert_eq!(CLOSE_GRACE_MAX_SECS, 3_600);
    let secs = |v: Option<&str>| close_grace_from(v).as_secs();
    assert_eq!(secs(None), 900);
    assert_eq!(secs(Some("")), 900);
    assert_eq!(secs(Some("  ")), 900);
    assert_eq!(secs(Some("fifteen")), 900);
    assert_eq!(secs(Some("-5")), 900);
    assert_eq!(secs(Some("0")), 0);
    assert_eq!(secs(Some(" 300 ")), 300);
    assert_eq!(secs(Some("3600")), 3_600);
    assert_eq!(secs(Some("3601")), 3_600);
    assert_eq!(secs(Some("99999999")), 3_600);
}

#[tokio::test(start_paused = true)]
async fn a_connection_joining_during_the_transcode_grace_still_does_not_stop_it() {
    // mutation: `connection_opened` bumps `epoch` (the transcode grace would
    // change under a connection that joins).
    let start = tokio::time::Instant::now();
    let (work, finished, closed) = registry(GRACE);
    work.connection_opened(JOB, "c1");
    let guard = work.begin(JOB).expect("accepted");
    guard.mark_billed();
    drop(guard);
    at(10, start).await;
    work.connection_opened(JOB, "c2");
    at(61, start).await;
    assert_eq!(calls(&finished), vec![JOB]);
    assert!(calls(&closed).is_empty());
}

// ---- Through `POST /v1/session-end`'s decision, with a fake record source
// of this suite's own.

const RECORD_1843: &str = include_str!("../dx1/fixtures/sessionJobs-1843.hex");
const AUTH_KEY: [u8; 32] = [0x11; 32];
const AUTH_ADDRESS: &str = "0x19e7e376e7c213b7e7e7e46cc70a5dd086daff2a";
const VAULT_KEY: [u8; 32] = [0x22; 32];
const NOW: u64 = 1_797_144_873;

fn this_host() -> Address {
    "0x00000000000000000000000000000000000a11ce"
        .parse()
        .unwrap()
}

fn vault() -> Address {
    LocalWallet::from_bytes(&VAULT_KEY).unwrap().address()
}

/// Job 1843's real record as an Active card session of this host.
fn active_card_record(job: u64) -> Vec<u8> {
    let mut raw = hex::decode(RECORD_1843.trim().trim_start_matches("0x")).unwrap();
    let mut put = |i: usize, v: U256| v.to_big_endian(&mut raw[i * 32..(i + 1) * 32]);
    put(0, U256::from(job));
    put(1, U256::from_big_endian(vault().as_bytes()));
    put(2, U256::from_big_endian(this_host().as_bytes()));
    put(12, U256::zero());
    raw
}

struct Chain {
    vaults: Vec<String>,
}

#[async_trait::async_trait]
impl SessionRecordSource for Chain {
    async fn session_record_raw(&self, job_id: u64) -> Result<Vec<u8>, String> {
        Ok(active_card_record(job_id))
    }
    fn this_host(&self) -> Address {
        this_host()
    }
    fn vaults(&self) -> &[String] {
        &self.vaults
    }
}

fn request(job: u64) -> Vec<u8> {
    let key = SigningKey::from_bytes(&AUTH_KEY.into()).unwrap();
    let (sig, rid) = key
        .sign_prehash_recoverable(&session_end_digest(job, NOW))
        .unwrap();
    let mut bytes = sig.to_bytes().to_vec();
    bytes.push(rid.to_byte());
    serde_json::to_vec(&json!({
        "sessionId": job.to_string(),
        "issuedAt": NOW,
        "scheme": SESSION_END_SCHEME,
        "signature": format!("0x{}", hex::encode(bytes)),
    }))
    .unwrap()
}

async fn end(work: &JobWork, job: u64) -> (StatusCode, Value) {
    let chain = Chain {
        vaults: vec![format!("{:#x}", vault())],
    };
    let backend = vec![AUTH_ADDRESS.to_string()];
    decide(
        &request(job),
        EndContext {
            backend_addresses: &backend,
            now_secs: NOW,
            source: Some(&chain),
            job_work: work,
        },
    )
    .await
}

#[tokio::test(start_paused = true)]
async fn a_request_to_end_a_held_job_ends_it_at_once_and_the_timer_then_does_nothing() {
    // mutations: `in_use` answered for a job in its grace; the fire ignoring
    // `closing`.
    let start = tokio::time::Instant::now();
    let (work, finished, closed) = registry(GRACE);
    chat_closed(&work, JOB, &[FrameMark::Chat]);
    assert_eq!(work.hold_after_last_close(JOB), CloseHold::Held);
    at(60, start).await;
    let (status, body) = end(&work, JOB).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    assert_eq!(body["status"], "settling");
    assert_eq!(calls(&finished), vec![JOB]);
    at(2_000, start).await;
    assert!(calls(&closed).is_empty(), "the timer finds the job closing");
}

#[tokio::test(start_paused = true)]
async fn after_a_grace_has_ended_a_request_to_end_the_job_still_starts_a_completion() {
    // mutation: `closing` set by the fire (a completion that failed at the
    // grace's end could not be started again by the payment service).
    let start = tokio::time::Instant::now();
    let (work, finished, closed) = registry(GRACE);
    chat_closed(&work, JOB, &[FrameMark::Chat]);
    assert_eq!(work.hold_after_last_close(JOB), CloseHold::Held);
    at(901, start).await;
    assert_eq!(calls(&closed), vec![JOB]);
    let (status, body) = end(&work, JOB).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    assert_eq!(body["status"], "settling");
    assert_eq!(calls(&finished), vec![JOB]);
}
