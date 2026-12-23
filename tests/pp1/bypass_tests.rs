// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! PP1.4: the ways to bill a job without an encrypted init (B1 to B4) close
//! under the switch, and are unchanged with it off. The served router, no
//! model, no chain. Each test is turned red by deleting its refusal.

use serde_json::{json, Value};

use super::support::{self, payer_proof_for, Key, Ws, CHAIN, MARKETPLACE, VAULT};
use super::ENV_LOCK;

const ENCRYPTED_ONLY: &str = "This host requires an encrypted session with a payer proof.";

fn refused(v: &Value) -> bool {
    v["type"] == "error" && v["code"] == "PAYER_PROOF_REFUSED"
}

async fn plaintext_init(ws: &mut Ws, job: Option<u64>, label: Option<&str>) -> Value {
    let mut frame = json!({"type": "session_init", "id": "init", "chain_id": CHAIN});
    if let Some(j) = job {
        frame["job_id"] = json!(j);
    }
    if let Some(l) = label {
        frame["session_id"] = json!(l);
    }
    support::send(ws, frame).await;
    support::wait_for(ws, 5, support::is_init_answer)
        .await
        .expect("an answer")
}

/// Send a plaintext frame and collect what comes back for 2 s.
async fn plaintext_frame(ws: &mut Ws, frame: Value) -> Vec<Value> {
    support::send(ws, frame).await;
    // the greeting a fresh connection gets is not an answer
    support::frames_for(ws, 2)
        .await
        .into_iter()
        .filter(|f| f["type"] != "connected")
        .collect()
}

fn assert_prompt_refused(frames: &[Value], what: &str) {
    assert!(frames.len() >= 2, "{what}: {frames:?}");
    assert!(refused(&frames[0]), "{what}: {frames:?}");
    assert_eq!(frames[0]["message"], ENCRYPTED_ONLY, "{what}");
    assert_eq!(frames[0]["id"], "p-1", "{what}");
    assert_eq!(frames[1]["type"], "stream_end", "{what}: {frames:?}");
    assert_eq!(frames[1]["id"], "p-1", "{what}");
}

fn none_refused(frames: &[Value]) -> bool {
    frames.iter().all(|f| !refused(f))
}

#[tokio::test]
async fn b1_a_plaintext_init_naming_a_job_is_refused() {
    // mutation: the B1 refusal deleted → acked → red.
    let (server, port) = support::serve(vec![], true).await;
    let mut ws = support::connect(port).await;
    let answer = plaintext_init(&mut ws, Some(7101), Some("lbl")).await;
    assert!(refused(&answer), "{answer}");
    assert_eq!(answer["message"], ENCRYPTED_ONLY);
    assert_eq!(answer["session_id"], "lbl");
    assert_eq!(
        server
            .job_work()
            .state_excluding(7101, "")
            .other_connections,
        0
    );
    // job-less: today's rules
    let answer = plaintext_init(&mut ws, None, Some("chat")).await;
    assert_eq!(answer["type"], "session_init_ack", "{answer}");

    // off: unchanged
    let (_server, port) = support::serve(vec![], false).await;
    let mut ws = support::connect(port).await;
    let answer = plaintext_init(&mut ws, Some(7101), None).await;
    assert_eq!(answer["type"], "session_init_ack", "{answer}");
}

#[tokio::test]
async fn b2_a_plaintext_prompt_naming_a_job_is_refused_before_it_is_adopted() {
    // mutation: the B2/B3 refusal deleted → the frame's job is adopted onto
    // the connection and no refusal is sent → red.
    let (server, port) = support::serve(vec![], true).await;
    let mut ws = support::connect(port).await;
    let frames = plaintext_frame(
        &mut ws,
        json!({"type": "prompt", "id": "p-1", "job_id": 7201, "prompt": "hi"}),
    )
    .await;
    assert_prompt_refused(&frames, "frame job");
    assert_eq!(
        server
            .job_work()
            .state_excluding(7201, "")
            .other_connections,
        0,
        "not adopted"
    );
    // a numeric label names a job (R3)
    let mut ws = support::connect(port).await;
    let ack = plaintext_init(&mut ws, None, Some("7202")).await;
    assert_eq!(ack["type"], "session_init_ack", "{ack}");
    let frames = plaintext_frame(
        &mut ws,
        json!({"type": "prompt", "id": "p-1", "prompt": "hi"}),
    )
    .await;
    assert_prompt_refused(&frames, "numeric label");

    // off: no PP1 refusal
    let (_server, port) = support::serve(vec![], false).await;
    let mut ws = support::connect(port).await;
    let frames = plaintext_frame(
        &mut ws,
        json!({"type": "prompt", "id": "p-1", "job_id": 7201, "prompt": "hi"}),
    )
    .await;
    assert!(none_refused(&frames), "{frames:?}");
}

#[tokio::test]
async fn b3_a_plaintext_inference_whose_request_names_a_job_is_refused() {
    // mutation: the B2/B3 refusal deleted → red.
    let (_server, port) = support::serve(vec![], true).await;
    for request in [
        json!({"job_id": 7301, "prompt": "hi"}),
        json!({"session_id": "7302", "prompt": "hi"}),
    ] {
        let mut ws = support::connect(port).await;
        let frames = plaintext_frame(
            &mut ws,
            json!({"type": "inference", "id": "p-1", "request": request}),
        )
        .await;
        assert_prompt_refused(&frames, &request.to_string());
    }
    let (_server, port) = support::serve(vec![], false).await;
    let mut ws = support::connect(port).await;
    let frames = plaintext_frame(
        &mut ws,
        json!({"type": "inference", "id": "p-1", "request": {"job_id": 7301, "prompt": "hi"}}),
    )
    .await;
    assert!(none_refused(&frames), "{frames:?}");
}

#[tokio::test]
async fn a_passed_encrypted_init_does_not_make_plaintext_prompts_on_its_job_acceptable() {
    // PP-D6 / PP-D10. mutation: the B2/B3 refusal deleted → red.
    let _env = ENV_LOCK.lock().await;
    const JOB: u64 = 7401;
    let payer = Key::new(0xa1);
    let (server, port) = support::serve(vec![], true).await;
    server
        .set_checkpoint_manager(support::manager().await)
        .await;
    server.seed_session_depositor_for_test(JOB, &payer.address());
    let client = Key::new(0xb8);
    let proof = payer_proof_for(&payer, CHAIN, MARKETPLACE, JOB, &client.address());
    let mut ws = support::connect(port).await;
    let (ack, _) = support::encrypted_init(
        &mut ws,
        &client,
        0xb8,
        "7401",
        Some("7401"),
        json!({"payerProof": proof}),
    )
    .await;
    assert_eq!(ack.expect("an answer")["type"], "session_init_ack");
    let frames = plaintext_frame(
        &mut ws,
        json!({"type": "prompt", "id": "p-1", "prompt": "hi"}),
    )
    .await;
    assert_prompt_refused(&frames, "after an encrypted init");
}

async fn post_inference(port: u16, body: Value) -> (u16, Value) {
    let resp = reqwest::Client::new()
        .post(format!("http://127.0.0.1:{port}/v1/inference"))
        .json(&body)
        .send()
        .await
        .unwrap();
    let status = resp.status().as_u16();
    let body = resp.json::<Value>().await.unwrap_or(Value::Null);
    (status, body)
}

#[tokio::test]
async fn b4_post_inference_naming_a_job_is_403() {
    // mutation: the B4 refusal deleted → red.
    let (_server, port) = support::serve(vec![], true).await;
    for body in [
        json!({"model": "m", "prompt": "hi", "max_tokens": 4, "job_id": 7501}),
        json!({"model": "m", "prompt": "hi", "max_tokens": 4, "session_id": "7502"}),
    ] {
        let (status, answer) = post_inference(port, body.clone()).await;
        assert_eq!(status, 403, "{body}: {answer}");
        assert_eq!(
            answer,
            json!({"code": "PAYER_PROOF_REFUSED", "message": ENCRYPTED_ONLY})
        );
    }
    // job-less: today's rules (no PP1 refusal)
    let (status, answer) =
        post_inference(port, json!({"model": "m", "prompt": "hi", "max_tokens": 4})).await;
    assert_ne!(answer["code"], "PAYER_PROOF_REFUSED", "{status} {answer}");

    let (_server, port) = support::serve(vec![], false).await;
    let (status, answer) = post_inference(
        port,
        json!({"model": "m", "prompt": "hi", "max_tokens": 4, "job_id": 7501}),
    )
    .await;
    assert_ne!(answer["code"], "PAYER_PROOF_REFUSED", "{status} {answer}");
}

/// An `InferenceRequest` written as a JSON array (fields in order), naming `job`.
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

#[tokio::test]
async fn b3_the_job_id_alias_in_a_nested_request_is_refused() {
    // Review finding 1. mutation: the typed read dropped from
    // `plaintext_billed_job` → not refused → red.
    let (server, port) = support::serve(vec![], true).await;
    let mut ws = support::connect(port).await;
    let frames = plaintext_frame(
        &mut ws,
        json!({"type": "inference", "id": "p-1", "request": {"model": "m", "prompt": "x", "jobId": 7601}}),
    )
    .await;
    assert_prompt_refused(&frames, "nested jobId");
    assert_eq!(
        server
            .job_work()
            .state_excluding(7601, "")
            .other_connections,
        0
    );
}

#[tokio::test]
async fn the_job_id_alias_goes_through_the_settled_gate_with_the_switch_off() {
    // Review finding 1, the loop's own gates (every host). mutation: the
    // typed read dropped from the loop's `billed_job` → the settled gate is
    // skipped → red.
    let (server, port) = support::serve(vec![], false).await;
    server.settled_sessions().announce(
        7701,
        fabstir_llm_node::api::session_settled::reason::EXPIRED,
    );
    let mut ws = support::connect(port).await;
    let frames = plaintext_frame(
        &mut ws,
        json!({"type": "inference", "id": "p-1", "request": {"model": "m", "prompt": "x", "jobId": 7701}}),
    )
    .await;
    assert!(
        frames.iter().any(|f| f["code"] == "SESSION_SETTLED"),
        "{frames:?}"
    );
}

fn assert_not_an_object_refused(frames: &[Value], what: &str) {
    assert!(frames.len() >= 2, "{what}: {frames:?}");
    assert_eq!(frames[0]["code"], "INVALID_REQUEST", "{what}: {frames:?}");
    assert!(
        frames[0]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("must be a JSON object"),
        "{what}: {frames:?}"
    );
    assert_eq!(frames[0]["id"], "p-1", "{what}");
    assert_eq!(frames[1]["type"], "stream_end", "{what}: {frames:?}");
}

#[tokio::test]
async fn a_non_object_request_is_refused_on_a_vault_host_with_the_switch_off_or_on() {
    // Review finding 3 (pre-existing, FT1 D7): a client with a passed card
    // session on job A names job B in a positional request. mutation: the
    // non-object refusal deleted → red.
    let _env = ENV_LOCK.lock().await;
    const JOB_A: u64 = 7801;
    const JOB_B: u64 = 7802;
    for required in [false, true] {
        let (server, port) = support::serve(vec![VAULT.to_string()], required).await;
        server
            .set_checkpoint_manager(support::manager().await)
            .await;
        server.seed_session_depositor_for_test(JOB_A, VAULT);
        let client = Key::new(0xb9);
        server
            .session_auth_store()
            .lock()
            .unwrap()
            .insert(JOB_A, client.address());
        let mut ws = support::connect(port).await;
        let (ack, _) =
            support::encrypted_init(&mut ws, &client, 0xb9, "7801", Some("7801"), json!({})).await;
        assert_eq!(ack.expect("an answer")["type"], "session_init_ack");
        for kind in ["inference", "prompt"] {
            let frames = plaintext_frame(
                &mut ws,
                json!({"type": kind, "id": "p-1", "request": positional(JOB_B)}),
            )
            .await;
            assert_not_an_object_refused(&frames, &format!("{kind}, switch {required}"));
        }
        assert_eq!(
            server
                .job_work()
                .state_excluding(JOB_B, "")
                .other_connections,
            0
        );
        assert_eq!(server.tracked_tokens_for_test(JOB_B).await, 0);
    }
}

#[tokio::test]
async fn a_non_object_request_is_refused_on_a_host_with_no_vault_list() {
    // Review finding 2. mutation: the non-object refusal deleted, with the
    // typed read also dropped from `plaintext_billed_job` → red; with only the
    // refusal deleted the switch still refuses the array (PAYER_PROOF_REFUSED).
    let (server, port) = support::serve(vec![], true).await;
    let mut ws = support::connect(port).await;
    let frames = plaintext_frame(
        &mut ws,
        json!({"type": "inference", "id": "p-1", "request": positional(7901)}),
    )
    .await;
    assert_not_an_object_refused(&frames, "array");
    assert_eq!(
        server
            .job_work()
            .state_excluding(7901, "")
            .other_connections,
        0
    );
}
