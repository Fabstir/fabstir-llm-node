// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! PP1.3 over a real socket: the served router, a checkpoint manager over a
//! stub RPC, the depositor seeded as if read (RG1's pattern). The payer's
//! proofs are real EIP-191 signatures by an EOA depositor. Each test names
//! the mutation that turns it red.

use serde_json::{json, Value};

use super::support::{self, payer_proof_for, Key, CHAIN, MARKETPLACE, VAULT};
use super::ENV_LOCK;

fn payer() -> Key {
    Key::new(0xa1)
}

fn is_refused(v: &Value, code: &str) -> bool {
    v["type"] == "error" && v["code"] == code
}

#[tokio::test]
async fn a_wallet_job_without_a_proof_is_refused_and_takes_no_job() {
    // mutations: the gate after the one write (the connection registers on the
    // job, and is told when the job settles → red); the switch ignored (acked
    // → red).
    let _env = ENV_LOCK.lock().await;
    const JOB: u64 = 6101;
    let (server, port) = support::serve(vec![], true).await;
    server
        .set_checkpoint_manager(support::manager().await)
        .await;
    server.seed_session_depositor_for_test(JOB, &payer().address());
    let client = Key::new(0xb1);
    let mut ws = support::connect(port).await;
    let (answer, key) = support::encrypted_init(
        &mut ws,
        &client,
        0xb1,
        "6101",
        Some("label-6101"),
        json!({}),
    )
    .await;
    let answer = answer.expect("an answer");
    assert!(is_refused(&answer, "PAYER_PROOF_REFUSED"), "{answer}");
    assert_eq!(
        answer["message"],
        "This host requires a payer proof for a wallet-paid session; none was sent (sdk-core 1.39.57 or later sends it)."
    );
    assert_eq!(answer["session_id"], "label-6101", "the attempted label");
    assert_eq!(answer["id"], "init");
    assert!(
        !answer.to_string().contains(&payer().address()[2..]),
        "no address"
    );
    assert_eq!(
        server.job_work().state_excluding(JOB, "").other_connections,
        0,
        "the refused connection holds no job"
    );
    // The connection holds no job: when the job is settled, a connection
    // holding it is told (`session_settled`); this one is not.
    server
        .settled_sessions()
        .announce(JOB, fabstir_llm_node::api::session_settled::reason::EXPIRED);
    let frames = support::frames_for(&mut ws, 2).await;
    assert!(
        frames.iter().all(|f| f["type"] != "session_settled"),
        "{frames:?}"
    );
    let _ = key;
}

#[tokio::test]
async fn a_valid_eoa_proof_for_the_signer_is_admitted() {
    // mutations: the owner taken from anything but the recovered signer
    // (R11; here the attempted label) → refused → red; the key line skipped
    // in the verifier → red.
    let _env = ENV_LOCK.lock().await;
    const JOB: u64 = 6102;
    let (server, port) = support::serve(vec![], true).await;
    server
        .set_checkpoint_manager(support::manager().await)
        .await;
    server.seed_session_depositor_for_test(JOB, &payer().address());
    let client = Key::new(0xb2);
    let proof = payer_proof_for(&payer(), CHAIN, MARKETPLACE, JOB, &client.address());
    let mut ws = support::connect(port).await;
    let (answer, _) = support::encrypted_init(
        &mut ws,
        &client,
        0xb2,
        "6102",
        Some("6102"),
        json!({"payerProof": proof}),
    )
    .await;
    let answer = answer.expect("an answer");
    assert_eq!(answer["type"], "session_init_ack", "{answer}");
    assert!(
        support::eventually(3, || server
            .job_work()
            .state_excluding(JOB, "")
            .other_connections
            == 1)
        .await,
        "the connection carries its job"
    );
}

#[tokio::test]
async fn a_proof_for_another_key_is_refused() {
    // mutation (R11): the owner taken from the proof's own claim rather than
    // the recovered signer cannot be built; this pins that the init's
    // signer, not anything sent, is the key the text names.
    let _env = ENV_LOCK.lock().await;
    const JOB: u64 = 6103;
    let (server, port) = support::serve(vec![], true).await;
    server
        .set_checkpoint_manager(support::manager().await)
        .await;
    server.seed_session_depositor_for_test(JOB, &payer().address());
    let victim_key = Key::new(0xb3).address();
    let stranger = Key::new(0xb4);
    // a proof the payer really signed, for someone else's key
    let proof = payer_proof_for(&payer(), CHAIN, MARKETPLACE, JOB, &victim_key);
    let mut ws = support::connect(port).await;
    let (answer, _) = support::encrypted_init(
        &mut ws,
        &stranger,
        0xb4,
        "6103",
        None,
        json!({"payerProof": proof}),
    )
    .await;
    let answer = answer.expect("an answer");
    // the stub chain answers no delegate/ERC-1271 read: a read failure
    assert!(
        is_refused(&answer, "PAYER_PROOF_REFUSED")
            || is_refused(&answer, "PAYER_PROOF_CHECK_FAILED"),
        "{answer}"
    );
    assert_ne!(answer["type"], "session_init_ack");
    assert_eq!(answer["session_id"], "unknown");
    assert_eq!(
        server.job_work().state_excluding(JOB, "").other_connections,
        0
    );
}

#[tokio::test]
async fn a_card_job_without_a_proof_passes_as_before() {
    // mutation: the card exemption removed → refused → red.
    let _env = ENV_LOCK.lock().await;
    const JOB: u64 = 6104;
    let (server, port) = support::serve(vec![VAULT.to_string()], true).await;
    server
        .set_checkpoint_manager(support::manager().await)
        .await;
    server.seed_session_depositor_for_test(JOB, VAULT);
    let client = Key::new(0xb5);
    server
        .session_auth_store()
        .lock()
        .unwrap()
        .insert(JOB, client.address());
    let mut ws = support::connect(port).await;
    let (answer, _) =
        support::encrypted_init(&mut ws, &client, 0xb5, "6104", Some("6104"), json!({})).await;
    let answer = answer.expect("an answer");
    assert_eq!(answer["type"], "session_init_ack", "{answer}");
}

#[tokio::test]
async fn off_the_member_is_ignored_and_nothing_is_read() {
    // mutation: the switch ignored → with no checkpoint manager the init is
    // refused PAYER_PROOF_CHECK_FAILED → red. A non-string member never
    // fails decryption (R10).
    let (server, port) = support::serve(vec![], false).await;
    assert!(!server.payer_proof_required());
    let client = Key::new(0xb6);
    for (i, member) in [json!(17), json!({"x": 1}), json!("0xzz"), Value::Null]
        .into_iter()
        .enumerate()
    {
        let job = format!("{}", 6110 + i);
        let mut ws = support::connect(port).await;
        let (answer, _) = support::encrypted_init(
            &mut ws,
            &client,
            0xb6,
            &job,
            Some(&job),
            json!({"payerProof": member}),
        )
        .await;
        let answer = answer.expect("an answer");
        assert_eq!(answer["type"], "session_init_ack", "{member}: {answer}");
    }
}

#[tokio::test]
async fn on_with_no_checkpoint_manager_a_wallet_init_is_check_failed() {
    // mutation: a missing manager admitted → red.
    let (_server, port) = support::serve(vec![], true).await;
    let client = Key::new(0xb7);
    let proof = payer_proof_for(&payer(), CHAIN, MARKETPLACE, 6120, &client.address());
    let mut ws = support::connect(port).await;
    let (answer, _) = support::encrypted_init(
        &mut ws,
        &client,
        0xb7,
        "6120",
        Some("6120"),
        json!({"payerProof": proof}),
    )
    .await;
    let answer = answer.expect("an answer");
    assert!(is_refused(&answer, "PAYER_PROOF_CHECK_FAILED"), "{answer}");
}
