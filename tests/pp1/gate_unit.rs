// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! PP1.3 / PP1.4 units: `payer_proof_gate::decide` (the encrypted init's
//! check, PP-D3), its refusal mapping, and `plaintext_billed_job` (the job a
//! plaintext frame would bill, PP-D6). Each names the mutation that turns it
//! red.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use fabstir_llm_node::api::payer_proof::ProofGate;
use fabstir_llm_node::api::payer_proof_gate::{
    decide, plaintext_billed_job, refusal_of, ChainSide, InitClaim, Refusal, Verdict,
    CHECK_DEADLINE, CHECK_FAILED, REFUSED,
};
use serde_json::{json, Value};

use super::proof_unit::{addr, Script};
use super::support::{payer_proof_for, Key, CHAIN, MARKETPLACE, VAULT};

fn payer() -> Key {
    Key::new(0xa1)
}

fn chain(src: &Script) -> Option<ChainSide<'_>> {
    Some(ChainSide {
        source: src,
        chain: CHAIN,
        marketplace: addr(MARKETPLACE),
    })
}

async fn run(
    required: bool,
    job: Option<u64>,
    owner: &str,
    proof: Option<&Value>,
    chain: Option<ChainSide<'_>>,
    depositor: Result<String, String>,
    vaults: &[String],
) -> (Verdict, bool) {
    let polled = AtomicBool::new(false);
    let gate = Mutex::new(ProofGate::new());
    let dep = async {
        polled.store(true, Ordering::SeqCst);
        depositor.map_err(|e| anyhow::anyhow!(e))
    };
    let verdict = decide(
        required,
        InitClaim { job, owner, proof },
        chain,
        dep,
        vaults,
        &gate,
        CHECK_DEADLINE,
    )
    .await;
    (verdict, polled.load(Ordering::SeqCst))
}

#[tokio::test(start_paused = true)]
async fn off_admits_with_no_read_whatever_is_sent() {
    // mutation: the switch ignored → the depositor read and a refusal → red.
    let src = Script::default();
    let junk = json!(42);
    let (v, polled) = run(
        false,
        Some(2001),
        "0xb1",
        Some(&junk),
        chain(&src),
        Ok(payer().address()),
        &[],
    )
    .await;
    assert_eq!(v, Verdict::Admit);
    assert!(!polled, "no depositor read with the switch off");
    let (v, polled) = run(
        false,
        Some(2001),
        "0xb1",
        None,
        None,
        Err("down".into()),
        &[],
    )
    .await;
    assert_eq!(v, Verdict::Admit);
    assert!(!polled);
}

#[tokio::test(start_paused = true)]
async fn an_unparsed_job_is_left_to_todays_rules() {
    let src = Script::default();
    let (v, polled) = run(
        true,
        None,
        "0xb1",
        None,
        chain(&src),
        Ok(payer().address()),
        &[],
    )
    .await;
    assert_eq!(v, Verdict::Admit);
    assert!(!polled);
}

#[tokio::test(start_paused = true)]
async fn no_checkpoint_manager_fails_closed() {
    // mutation: a missing manager admitted → red.
    let (v, _) = run(
        true,
        Some(2002),
        "0xb1",
        None,
        None,
        Ok(payer().address()),
        &[],
    )
    .await;
    assert_eq!(v, Verdict::Refuse(Refusal::CHECK_FAILED));
    assert_eq!(Refusal::CHECK_FAILED.code, CHECK_FAILED);
}

#[tokio::test(start_paused = true)]
async fn an_unreadable_depositor_is_check_failed() {
    let src = Script::default();
    let (v, polled) = run(
        true,
        Some(2003),
        "0xb1",
        None,
        chain(&src),
        Err("rpc down".into()),
        &[],
    )
    .await;
    assert!(polled);
    assert_eq!(v, Verdict::Refuse(Refusal::CHECK_FAILED));
}

#[tokio::test(start_paused = true)]
async fn a_card_job_needs_no_proof() {
    // mutation: the card exemption removed → refused for no proof → red.
    let src = Script::default();
    let vaults = vec![VAULT.to_string()];
    let upper = VAULT.to_ascii_uppercase().replacen("0X", "0x", 1);
    let (v, _) = run(
        true,
        Some(2004),
        "0xb1",
        None,
        chain(&src),
        Ok(upper),
        &vaults,
    )
    .await;
    assert_eq!(v, Verdict::Admit);
    assert_eq!(src.reads(), 0);
    // with no vault list the same depositor is a direct-paid job nobody can prove
    let (v, _) = run(
        true,
        Some(2004),
        "0xb1",
        None,
        chain(&src),
        Ok(VAULT.to_string()),
        &[],
    )
    .await;
    assert_eq!(v, Verdict::Refuse(Refusal::NO_PROOF));
}

#[tokio::test(start_paused = true)]
async fn a_wallet_job_without_a_proof_or_with_a_non_string_is_refused() {
    let src = Script::default();
    let dep = || Ok(payer().address());
    let (v, _) = run(true, Some(2005), "0xb1", None, chain(&src), dep(), &[]).await;
    assert_eq!(v, Verdict::Refuse(Refusal::NO_PROOF));
    let null = Value::Null;
    let (v, _) = run(
        true,
        Some(2005),
        "0xb1",
        Some(&null),
        chain(&src),
        dep(),
        &[],
    )
    .await;
    assert_eq!(v, Verdict::Refuse(Refusal::NO_PROOF));
    for odd in [json!(7), json!({"sig": "0x"}), json!(["0x"]), json!(true)] {
        let (v, _) = run(
            true,
            Some(2005),
            "0xb1",
            Some(&odd),
            chain(&src),
            dep(),
            &[],
        )
        .await;
        assert_eq!(v, Verdict::Refuse(Refusal::NOT_PROVEN), "{odd}");
        assert_eq!(Refusal::NOT_PROVEN.code, REFUSED);
    }
}

#[tokio::test(start_paused = true)]
async fn the_proof_is_checked_for_the_owner_given() {
    // mutation (R11): the owner not passed through → the right key refused.
    let src = Script::default();
    let me = Key::new(0xb1).address();
    let other = Key::new(0xb2).address();
    let proof = json!(payer_proof_for(&payer(), CHAIN, MARKETPLACE, 2006, &me));
    let (v, _) = run(
        true,
        Some(2006),
        &me.to_ascii_uppercase().replacen("0X", "0x", 1),
        Some(&proof),
        chain(&src),
        Ok(payer().address()),
        &[],
    )
    .await;
    assert_eq!(v, Verdict::Admit, "the recovered signer, in any case");
    let (v, _) = run(
        true,
        Some(2006),
        &other,
        Some(&proof),
        chain(&src),
        Ok(payer().address()),
        &[],
    )
    .await;
    assert_eq!(v, Verdict::Refuse(Refusal::NOT_PROVEN));
}

#[tokio::test(start_paused = true)]
async fn the_whole_check_has_one_deadline() {
    // mutation: the deadline removed → a read that never answers hangs → red
    // (the outer limit, well past the deadline, fires).
    let src = Script::default();
    let gate = Mutex::new(ProofGate::new());
    let started = tokio::time::Instant::now();
    let verdict = tokio::time::timeout(
        Duration::from_secs(600),
        decide(
            true,
            InitClaim {
                job: Some(2007),
                owner: "0xb1",
                proof: None,
            },
            chain(&src),
            std::future::pending::<anyhow::Result<String>>(),
            &[],
            &gate,
            CHECK_DEADLINE,
        ),
    )
    .await
    .expect("answered inside the deadline");
    assert_eq!(verdict, Verdict::Refuse(Refusal::CHECK_FAILED));
    assert!(
        started.elapsed() >= CHECK_DEADLINE
            && started.elapsed() < CHECK_DEADLINE + Duration::from_secs(1)
    );
    assert_eq!(CHECK_DEADLINE, Duration::from_secs(20));
}

#[test]
fn a_verdict_on_the_proof_is_refused_and_a_read_failure_is_check_failed() {
    // mutation: a read failure mapped to REFUSED (or the other way) → red.
    assert_eq!(
        refusal_of("direct-paid job: no payerProof"),
        Refusal::NO_PROOF
    );
    for kind in [
        "direct-paid job: payerProof is not hex",
        "direct-paid job: payerProof length",
        "direct-paid job: proof refused",
        "direct-paid job: proof refused (cached)",
    ] {
        assert_eq!(refusal_of(kind), Refusal::NOT_PROVEN, "{kind}");
    }
    for kind in [
        "proof read bound spent",
        "proof read failed",
        "proof read overran its limit",
    ] {
        assert_eq!(refusal_of(kind), Refusal::CHECK_FAILED, "{kind}");
    }
}

#[test]
fn the_messages_name_no_address_and_say_which() {
    assert_eq!(
        Refusal::NO_PROOF.message,
        "This host requires a payer proof for a wallet-paid session; none was sent (sdk-core 1.39.57 or later sends it)."
    );
    assert_eq!(
        Refusal::NOT_PROVEN.message,
        "The payer proof does not prove this session's payer for this key."
    );
    assert_eq!(
        Refusal::ENCRYPTED_ONLY.message,
        "This host requires an encrypted session with a payer proof."
    );
    for r in [
        Refusal::NO_PROOF,
        Refusal::NOT_PROVEN,
        Refusal::ENCRYPTED_ONLY,
        Refusal::CHECK_FAILED,
    ] {
        assert!(!r.message.contains("0x"));
    }
}

/// An `InferenceRequest` written as a JSON array (fields in order).
fn positional(job: u64) -> Value {
    json!([
        "m",
        "x",
        16,
        0.7,
        null,
        true,
        null,
        [],
        job,
        null,
        null,
        null,
        5,
        null,
        null
    ])
}

/// (frame, connection job, connection label, vault host, billed job)
type BilledCase = (Value, Option<u64>, Option<&'static str>, bool, Option<u64>);

#[test]
fn the_billed_job_of_a_plaintext_frame_is_worked_out_as_the_loop_bills() {
    // mutations (R2, R3): the numeric session_id ignored; the nested
    // request's job ignored; the frame's own job not adopted; the typed
    // read dropped (the `jobId` and array cases).
    let cases: Vec<BilledCase> = vec![
        // nothing names a job
        (
            json!({"type": "prompt", "prompt": "hi"}),
            None,
            None,
            false,
            None,
        ),
        (
            json!({"type": "inference", "request": {"prompt": "hi"}}),
            None,
            None,
            false,
            None,
        ),
        // the connection's job
        (
            json!({"type": "prompt", "prompt": "hi"}),
            Some(5),
            None,
            false,
            Some(5),
        ),
        (
            json!({"type": "prompt", "prompt": "hi"}),
            Some(5),
            None,
            true,
            Some(5),
        ),
        // adopted from the frame on a host with no vault list, never on a vault host
        (
            json!({"type": "prompt", "job_id": 6}),
            None,
            None,
            false,
            Some(6),
        ),
        (
            json!({"type": "prompt", "jobId": "7"}),
            None,
            None,
            false,
            Some(7),
        ),
        (
            json!({"type": "prompt", "job_id": 6}),
            None,
            None,
            true,
            None,
        ),
        // a numeric label names a job (`request_job`)
        (
            json!({"type": "prompt", "prompt": "hi"}),
            None,
            Some("88"),
            false,
            Some(88),
        ),
        (
            json!({"type": "prompt", "prompt": "hi"}),
            None,
            Some("chat-a"),
            false,
            None,
        ),
        // an inference frame's nested request, as sent, on a host with no vault list
        (
            json!({"type": "inference", "request": {"job_id": 9}}),
            None,
            None,
            false,
            Some(9),
        ),
        (
            json!({"type": "inference", "request": {"job_id": "10"}}),
            None,
            None,
            false,
            Some(10),
        ),
        (
            json!({"type": "inference", "request": {"session_id": "77"}}),
            None,
            None,
            false,
            Some(77),
        ),
        (
            json!({"type": "inference", "request": {"session_id": "77n"}}),
            None,
            None,
            false,
            Some(77),
        ),
        // ... but stamped with the connection's on a vault host
        (
            json!({"type": "inference", "request": {"job_id": 9}}),
            None,
            None,
            true,
            None,
        ),
        (
            json!({"type": "inference", "request": {"job_id": 9}}),
            Some(3),
            None,
            true,
            Some(3),
        ),
        // a prompt frame's nested request is always stamped
        (
            json!({"type": "prompt", "request": {"job_id": 9}}),
            None,
            None,
            false,
            None,
        ),
        // the alias the core's typed read takes (review finding 1)
        (
            json!({"type": "inference", "request": {"model": "m", "prompt": "x", "jobId": 42}}),
            None,
            None,
            false,
            Some(42),
        ),
        // a positional (array) request, which serde reads as the struct (finding 2)
        (
            json!({"type": "inference", "request": positional(44)}),
            None,
            None,
            false,
            Some(44),
        ),
        (
            json!({"type": "prompt", "request": positional(45)}),
            None,
            None,
            false,
            Some(45),
        ),
    ];
    for (frame, job, label, vault, want) in cases {
        assert_eq!(
            plaintext_billed_job(&frame, job, label, vault),
            want,
            "{frame} {job:?} {label:?} {vault}"
        );
    }
}
