// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! CL1.4b: `POST /v1/session-end` (plan D1). The handler's decision is run
//! whole over a fake chain reader that records when it is called, a `JobWork`
//! with a recording completer, and a clock handed in. No model, no chain.
//! Each test names the mutation that turns it red.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::http::StatusCode;
use ethers::signers::{LocalWallet, Signer};
use ethers::types::{Address, U256};
use fabstir_llm_node::api::job_work::JobWork;
use fabstir_llm_node::api::session_auth::session_auth_digest;
use fabstir_llm_node::api::session_end::{
    decide, session_end_digest, EndContext, SessionRecordSource, SESSION_END_SCHEME,
};
use k256::ecdsa::SigningKey;
use serde_json::{json, Value};

const RECORD_1843: &str = include_str!("../dx1/fixtures/sessionJobs-1843.hex");
const AUTH_KEY: [u8; 32] = [0x11; 32];
const AUTH_ADDRESS: &str = "0x19e7e376e7c213b7e7e7e46cc70a5dd086daff2a";
const VAULT_KEY: [u8; 32] = [0x22; 32];
const OTHER_KEY: [u8; 32] = [0x33; 32];
const NOW: u64 = 1_797_144_873;
const JOB: u64 = 1897;

fn this_host() -> Address {
    "0x00000000000000000000000000000000000a11ce"
        .parse()
        .unwrap()
}
fn other_host() -> Address {
    "0x00000000000000000000000000000000000b0b00"
        .parse()
        .unwrap()
}
fn address_of(key: [u8; 32]) -> Address {
    LocalWallet::from_bytes(&key).unwrap().address()
}
fn vault() -> Address {
    address_of(VAULT_KEY)
}

fn set_word(raw: &mut [u8], i: usize, value: U256) {
    value.to_big_endian(&mut raw[i * 32..(i + 1) * 32]);
}

/// Job 1843's real record with the fields this endpoint reads replaced.
/// Status: 0 Active, 1 Completed, 2 TimedOut.
fn record(job_id: u64, depositor: Address, host: Address, status: u64) -> Vec<u8> {
    let mut raw = hex::decode(RECORD_1843.trim().trim_start_matches("0x")).unwrap();
    set_word(&mut raw, 0, U256::from(job_id));
    set_word(&mut raw, 1, U256::from_big_endian(depositor.as_bytes()));
    set_word(&mut raw, 2, U256::from_big_endian(host.as_bytes()));
    set_word(&mut raw, 12, U256::from(status));
    raw
}

/// The fake chain: one answer, and a record of every read.
struct FakeChain {
    answer: Result<Vec<u8>, String>,
    reads: Mutex<Vec<u64>>,
    vaults: Vec<String>,
    /// Run during the read (a connection arriving meanwhile).
    during_read: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl FakeChain {
    fn new(answer: Result<Vec<u8>, String>) -> Self {
        Self {
            answer,
            reads: Mutex::new(Vec::new()),
            vaults: vec![format!("{:#x}", vault())],
            during_read: Mutex::new(None),
        }
    }
    fn reads(&self) -> usize {
        self.reads.lock().unwrap().len()
    }
}

#[async_trait::async_trait]
impl SessionRecordSource for FakeChain {
    async fn session_record_raw(&self, job_id: u64) -> Result<Vec<u8>, String> {
        self.reads.lock().unwrap().push(job_id);
        if let Some(hook) = self.during_read.lock().unwrap().take() {
            hook();
        }
        self.answer.clone()
    }
    fn this_host(&self) -> Address {
        this_host()
    }
    fn vaults(&self) -> &[String] {
        &self.vaults
    }
}

/// A `JobWork` whose completer records the jobs it is asked to complete.
fn job_work() -> (Arc<JobWork>, Arc<Mutex<Vec<u64>>>) {
    let completed = Arc::new(Mutex::new(Vec::new()));
    let seen = completed.clone();
    let work = JobWork::new(
        Arc::new(move |job| seen.lock().unwrap().push(job)),
        Duration::from_secs(60),
    );
    (work, completed)
}

fn sign(key: [u8; 32], digest: [u8; 32]) -> String {
    let key = SigningKey::from_bytes(&key.into()).unwrap();
    let (signature, recovery_id) = key.sign_prehash_recoverable(&digest).unwrap();
    let mut bytes = signature.to_bytes().to_vec();
    bytes.push(recovery_id.to_byte());
    format!("0x{}", hex::encode(bytes))
}

fn body(job: u64, issued_at: u64, key: [u8; 32]) -> Vec<u8> {
    serde_json::to_vec(&json!({
        "sessionId": job.to_string(),
        "issuedAt": issued_at,
        "scheme": SESSION_END_SCHEME,
        "signature": sign(key, session_end_digest(job, issued_at)),
    }))
    .unwrap()
}

async fn ask(
    request: &[u8],
    backend: &[String],
    chain: Option<&FakeChain>,
    work: &JobWork,
) -> (StatusCode, Value) {
    decide(
        request,
        EndContext {
            backend_addresses: backend,
            now_secs: NOW,
            source: chain.map(|c| c as &dyn SessionRecordSource),
            job_work: work,
        },
    )
    .await
}

fn backend() -> Vec<String> {
    vec![AUTH_ADDRESS.to_string()]
}

fn card(status: u64) -> FakeChain {
    FakeChain::new(Ok(record(JOB, vault(), this_host(), status)))
}

#[test]
fn the_signed_text_is_the_agreed_one() {
    // The vector the payment service's test holds (cl1-session-end.test.ts).
    // mutation: the session-auth text reused → another digest.
    assert_eq!(
        hex::encode(session_end_digest(1897, 1_797_144_873)),
        "47ed1ead72de3ce17541f8e50175090314d382ea494d54d7aec042ebeacab323"
    );
    assert_ne!(
        session_end_digest(1897, 1_797_144_873),
        session_auth_digest(1897, "0x0000000000000000000000000000000000000000")
    );
    assert_eq!(SESSION_END_SCHEME, "fc1-session-end-v1");
}

#[tokio::test]
async fn only_a_configured_backend_may_ask() {
    // mutations: the signature check dropped (another signer acted on); none
    // configured not 404; a configured vault's address taken as a signer.
    let (work, completed) = job_work();
    let chain = card(0);
    let (status, _) = ask(&body(JOB, NOW, OTHER_KEY), &backend(), Some(&chain), &work).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = ask(&body(JOB, NOW, VAULT_KEY), &backend(), Some(&chain), &work).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = ask(&body(JOB, NOW, AUTH_KEY), &[], Some(&chain), &work).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(chain.reads(), 0);
    assert!(completed.lock().unwrap().is_empty());
    // Malformed requests: 400, before anything is read.
    for bad in [
        b"not json".to_vec(),
        serde_json::to_vec(&json!({"sessionId": "1897", "issuedAt": NOW, "scheme": "fc1-session-auth-v1", "signature": sign(AUTH_KEY, session_end_digest(JOB, NOW))})).unwrap(),
        serde_json::to_vec(&json!({"sessionId": "x", "issuedAt": NOW, "scheme": SESSION_END_SCHEME, "signature": "0x00"})).unwrap(),
        serde_json::to_vec(&json!({"sessionId": "1897", "issuedAt": NOW, "scheme": SESSION_END_SCHEME, "signature": "0xzz"})).unwrap(),
    ] {
        let (status, _) = ask(&bad, &backend(), Some(&chain), &work).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }
    assert_eq!(chain.reads(), 0);
    // The form the payment service sends (ethers: v of 27 or 28) is acted on too.
    let (work27, completed27) = job_work();
    let mut v27: Value = serde_json::from_slice(&body(JOB, NOW, AUTH_KEY)).unwrap();
    let mut sig = hex::decode(v27["signature"].as_str().unwrap().trim_start_matches("0x")).unwrap();
    sig[64] += 27;
    v27["signature"] = json!(format!("0x{}", hex::encode(sig)));
    let (status, _) = ask(
        &serde_json::to_vec(&v27).unwrap(),
        &backend(),
        Some(&card(0)),
        &work27,
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(*completed27.lock().unwrap(), vec![JOB]);
    // The configured key is acted on.
    let (status, answer) = ask(&body(JOB, NOW, AUTH_KEY), &backend(), Some(&chain), &work).await;
    assert_eq!(
        (status, answer),
        (StatusCode::ACCEPTED, json!({"status": "settling"}))
    );
}

#[tokio::test]
async fn a_stale_or_future_request_says_stale() {
    // mutations: no bound; a one-sided bound (the future accepted); 403
    // answered (which the service takes as final).
    for issued in [NOW - 301, NOW + 301] {
        let (work, completed) = job_work();
        let chain = card(0);
        let (status, answer) = ask(
            &body(JOB, issued, AUTH_KEY),
            &backend(),
            Some(&chain),
            &work,
        )
        .await;
        assert_eq!(
            (status, answer),
            (StatusCode::CONFLICT, json!({"status": "stale"})),
            "{issued}"
        );
        assert_eq!(chain.reads(), 0);
        assert!(completed.lock().unwrap().is_empty());
    }
    for issued in [NOW - 299, NOW + 299] {
        let (work, _) = job_work();
        let chain = card(0);
        let (status, _) = ask(
            &body(JOB, issued, AUTH_KEY),
            &backend(),
            Some(&chain),
            &work,
        )
        .await;
        assert_eq!(status, StatusCode::ACCEPTED, "{issued}");
    }
}

#[tokio::test]
async fn no_checkpoint_manager_is_503() {
    let (work, completed) = job_work();
    let (status, _) = ask(&body(JOB, NOW, AUTH_KEY), &backend(), None, &work).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(completed.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_job_with_a_connection_or_counted_work_is_in_use_and_the_chain_is_not_read() {
    // mutations: the record read first (a read made); completion started and
    // in_use answered (the completer ran, the job is closing).
    let (work, completed) = job_work();
    work.connection_opened(JOB, "conn-1");
    let chain = card(0);
    let (status, answer) = ask(&body(JOB, NOW, AUTH_KEY), &backend(), Some(&chain), &work).await;
    assert_eq!(
        (status, answer),
        (StatusCode::CONFLICT, json!({"status": "in_use"}))
    );
    assert_eq!(chain.reads(), 0);
    assert!(completed.lock().unwrap().is_empty());
    assert!(!work.is_closing(JOB));
    assert_eq!(work.state_excluding(JOB, "").other_connections, 1);

    let (work, completed) = job_work();
    let _guard = work.begin(JOB).expect("work begins");
    let chain = card(0);
    let (status, answer) = ask(&body(JOB, NOW, AUTH_KEY), &backend(), Some(&chain), &work).await;
    assert_eq!(
        (status, answer),
        (StatusCode::CONFLICT, json!({"status": "in_use"}))
    );
    assert_eq!(chain.reads(), 0);
    assert!(completed.lock().unwrap().is_empty());
    assert!(!work.is_closing(JOB));
}

#[tokio::test]
async fn the_record_is_read_before_anything_is_started() {
    // mutations: `complete_if_unowned` called before the read (the job is
    // closing and the completer ran on a session that is not ours); the vault
    // test dropped (a wallet-paid session ended).
    let wallet: Address = "0x00000000000000000000000000000000000c0ffe"
        .parse()
        .unwrap();
    let cases: [(FakeChain, StatusCode); 5] = [
        (
            FakeChain::new(Err("no answer in 4 s".into())),
            StatusCode::SERVICE_UNAVAILABLE,
        ),
        (
            FakeChain::new(Ok(vec![0u8; 3])),
            StatusCode::SERVICE_UNAVAILABLE,
        ),
        (
            FakeChain::new(Ok(vec![0u8; record(JOB, vault(), this_host(), 0).len()])),
            StatusCode::FORBIDDEN,
        ),
        (
            FakeChain::new(Ok(record(JOB, vault(), other_host(), 0))),
            StatusCode::FORBIDDEN,
        ),
        (
            FakeChain::new(Ok(record(JOB, wallet, this_host(), 0))),
            StatusCode::FORBIDDEN,
        ),
    ];
    for (i, (chain, want)) in cases.into_iter().enumerate() {
        let (work, completed) = job_work();
        let (status, _) = ask(&body(JOB, NOW, AUTH_KEY), &backend(), Some(&chain), &work).await;
        assert_eq!(status, want, "case {i}");
        assert_eq!(chain.reads(), 1, "case {i}");
        assert!(completed.lock().unwrap().is_empty(), "case {i}");
        assert!(!work.is_closing(JOB), "case {i}");
    }
}

#[tokio::test]
async fn a_session_that_is_not_active_answers_settled_and_starts_nothing() {
    // mutation: the status not read → a completion started on an ended session.
    for status_word in [1, 2] {
        let (work, completed) = job_work();
        let chain = card(status_word);
        let (status, answer) =
            ask(&body(JOB, NOW, AUTH_KEY), &backend(), Some(&chain), &work).await;
        assert_eq!(
            (status, answer),
            (StatusCode::OK, json!({"status": "settled"}))
        );
        assert!(completed.lock().unwrap().is_empty());
        assert!(!work.is_closing(JOB));
    }
}

#[tokio::test]
async fn a_job_nothing_holds_is_completed_once() {
    // mutation: a second completion on a repeated request (the closing test
    // dropped, or the completion started outside `complete_if_unowned`).
    let (work, completed) = job_work();
    let chain = card(0);
    let (status, answer) = ask(&body(JOB, NOW, AUTH_KEY), &backend(), Some(&chain), &work).await;
    assert_eq!(
        (status, answer),
        (StatusCode::ACCEPTED, json!({"status": "settling"}))
    );
    for later in 1..4 {
        let (status, answer) = ask(
            &body(JOB, NOW + later, AUTH_KEY),
            &backend(),
            Some(&chain),
            &work,
        )
        .await;
        assert_eq!(
            (status, answer),
            (StatusCode::OK, json!({"status": "settling"}))
        );
    }
    assert_eq!(*completed.lock().unwrap(), vec![JOB]);
}

#[tokio::test]
async fn a_connection_that_arrives_during_the_read_makes_it_in_use() {
    // Step 6: `complete_if_unowned` does not start, and the job is not
    // closing. mutation: `settling` answered whenever the completion did not start.
    let (work, completed) = job_work();
    let chain = card(0);
    let arriving = work.clone();
    *chain.during_read.lock().unwrap() =
        Some(Box::new(move || arriving.connection_opened(JOB, "late")));
    let (status, answer) = ask(&body(JOB, NOW, AUTH_KEY), &backend(), Some(&chain), &work).await;
    assert_eq!(
        (status, answer),
        (StatusCode::CONFLICT, json!({"status": "in_use"}))
    );
    assert!(completed.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_closing_job_whose_completion_failed_answers_settling_and_changes_nothing() {
    // A record of the design (plan D1, "How long"), with no mutation: the
    // completion failed for good, the job stays closing, the record stays
    // Active; later requests say settling and start nothing.
    let (work, completed) = job_work();
    assert!(work.complete_if_unowned(JOB));
    assert_eq!(*completed.lock().unwrap(), vec![JOB]);
    let chain = card(0);
    let (status, answer) = ask(&body(JOB, NOW, AUTH_KEY), &backend(), Some(&chain), &work).await;
    assert_eq!(
        (status, answer),
        (StatusCode::OK, json!({"status": "settling"}))
    );
    assert_eq!(*completed.lock().unwrap(), vec![JOB]);
}
