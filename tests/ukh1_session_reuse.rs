// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! UKH1 U10 (plan D22): session context reuse through the production engine
//! with a small model. A wrong reuse gives fluent garbage, not an error, so
//! every reuse test compares its reply, at temperature 0, with the same
//! prompt on an engine that has reuse off.
//!
//! Needs the GPU and models/tiny-vicuna-1b.q4_k_m.gguf, so the tests are
//! #[ignore]; run them one at a time:
//!
//!   timeout 1200 cargo test -j 4 --test ukh1_session_reuse -- --ignored --test-threads=1
//!
//! tiny-vicuna is a plain attention model with no ChatML marker: these tests
//! cover continue, truncate, eviction and release. The snapshot restore path
//! needs the hybrid recurrent model and is proven by tests/ukh1_load_gate.rs.

use fabstir_llm_node::inference::llama_settings::LlamaTuning;
use fabstir_llm_node::inference::session_reuse::{ReleaseWhich, ReuseOwner};
use fabstir_llm_node::inference::{
    ChatTemplate, EngineConfig, InferenceRequest, InferenceResult, LlmEngine, ModelConfig,
};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

const MODEL: &str = "tiny-vicuna-1b.q4_k_m.gguf";
const N_CTX: usize = 2048;

fn model_path() -> PathBuf {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("models")
        .join(MODEL);
    assert!(path.exists(), "{} missing", path.display());
    path
}

fn model_config() -> ModelConfig {
    ModelConfig {
        model_path: model_path(),
        model_type: "gguf".into(),
        context_size: N_CTX,
        gpu_layers: 99,
        rope_freq_base: 10000.0,
        rope_freq_scale: 1.0,
        chat_template: Some(ChatTemplate::Vicuna),
        encrypted: false,
        mmproj: None,
    }
}

/// An engine with one small model loaded; `reuse` is LLAMA_SESSION_CONTEXT_REUSE.
async fn engine(reuse: bool) -> (LlmEngine, String) {
    engine_with(reuse, 512).await
}

async fn engine_with(reuse: bool, batch_size: usize) -> (LlmEngine, String) {
    std::env::set_var("MODEL_CHAT_TEMPLATE", "vicuna");
    let mut engine = LlmEngine::new(EngineConfig {
        models_directory: model_path().parent().unwrap().to_path_buf(),
        max_context_length: N_CTX,
        gpu_layers: 99,
        batch_size,
        ..EngineConfig::default()
    })
    .await
    .unwrap();
    if reuse {
        engine.set_tuning(LlamaTuning {
            session_context_reuse: true,
            ..LlamaTuning::default()
        });
    }
    let model_id = engine
        .load_model(model_config())
        .await
        .expect("model loads");
    (engine, model_id)
}

fn request(model_id: &str, prompt: &str, max_tokens: usize) -> InferenceRequest {
    InferenceRequest {
        model_id: model_id.to_string(),
        prompt: prompt.to_string(),
        max_tokens,
        temperature: 0.0,
        top_p: 1.0,
        top_k: 40,
        repeat_penalty: 1.0,
        frequency_penalty: 0.0,
        presence_penalty: 0.0,
        min_p: 0.0,
        seed: Some(1),
        stop_sequences: vec![],
        stream: false,
        cancel_flag: None,
        token_sender: None,
        result_sender: None,
        images: Vec::new(),
    }
}

async fn turn(
    engine: &LlmEngine,
    model_id: &str,
    prompt: &str,
    max_tokens: usize,
    owner: Option<&ReuseOwner>,
) -> InferenceResult {
    engine
        .run_inference_for_session(request(model_id, prompt, max_tokens), None, owner.cloned())
        .await
        .expect("inference")
}

fn owner(conn: &str, session: &str, job: u64, key: u8) -> ReuseOwner {
    ReuseOwner::new(
        conn,
        session,
        job,
        &[key; 32],
        Arc::new(AtomicBool::new(true)),
    )
}

fn prompt_tokens(r: &InferenceResult) -> usize {
    r.context_usage
        .as_ref()
        .expect("context usage")
        .prompt_tokens
}

const P1: &str =
    "A chat between a user and an assistant.\nUSER: Name three primary colours.\nASSISTANT:";

fn follow_up(first_prompt: &str, reply: &str) -> String {
    // `</s>` closes the assistant turn (one EOS token in the prompt), so the
    // model answers the new question and stops instead of writing more turns
    format!("{first_prompt}{reply}</s>\nUSER: Now name three farm animals.\nASSISTANT:")
}

/// The same reply by every measure that is billed or shown.
fn assert_same_reply(reused: &InferenceResult, plain: &InferenceResult, what: &str) {
    assert_eq!(reused.text, plain.text, "{what}: text");
    assert_eq!(
        reused.tokens_generated, plain.tokens_generated,
        "{what}: tokens_generated"
    );
    assert_eq!(
        prompt_tokens(reused),
        prompt_tokens(plain),
        "{what}: prompt_tokens"
    );
    assert_eq!(
        reused.finish_reason, plain.finish_reason,
        "{what}: finish_reason"
    );
    let (a, b) = (
        reused.context_usage.as_ref().unwrap(),
        plain.context_usage.as_ref().unwrap(),
    );
    assert_eq!(a.completion_tokens, b.completion_tokens, "{what}");
    assert_eq!(a.total_tokens, b.total_tokens, "{what}");
}

#[tokio::test]
#[ignore = "needs the GPU and models/tiny-vicuna-1b.q4_k_m.gguf"]
async fn t01_reuse_off_keeps_nothing() {
    let (engine, id) = engine(false).await;
    assert!(!engine.session_reuse_enabled());
    let o = owner("conn-1", "s-1", 1, 1);
    let r1 = turn(&engine, &id, P1, 24, Some(&o)).await;
    let _ = turn(&engine, &id, &follow_up(P1, &r1.text), 24, Some(&o)).await;
    let st = engine.session_reuse_stats();
    assert!(!st.kept, "{st:?}");
    assert_eq!(
        (
            st.fresh,
            st.continued,
            st.restored,
            st.truncated,
            st.evicted,
            st.released
        ),
        (0, 0, 0, 0, 0, 0),
        "{st:?}"
    );
    assert_eq!((st.kept_tokens, st.snapshots, st.snapshot_bytes), (0, 0, 0));
    assert_eq!(engine.release_session_contexts(ReleaseWhich::All), 0);
}

#[tokio::test]
#[ignore = "needs the GPU and models/tiny-vicuna-1b.q4_k_m.gguf"]
async fn t02_same_owner_second_turn_decodes_only_the_new_tokens() {
    let (engine, id) = engine(true).await;
    assert!(engine.session_reuse_enabled());
    assert_eq!(engine.session_reuse_idle(), Duration::from_secs(600));
    let o = owner("conn-1", "s-1", 1, 1);
    let r1 = turn(&engine, &id, P1, 24, Some(&o)).await;
    let st1 = engine.session_reuse_stats();
    assert_eq!((st1.fresh, st1.continued), (1, 0), "{st1:?}");
    assert!(st1.kept);
    assert_eq!(st1.last_reused_tokens, 0);
    assert_eq!(st1.last_decoded_prompt_tokens, prompt_tokens(&r1));
    // the context holds the prompt and every generated token
    assert_eq!(st1.kept_tokens, prompt_tokens(&r1) + r1.tokens_generated);

    let p2 = follow_up(P1, &r1.text);
    let r2 = turn(&engine, &id, &p2, 24, Some(&o)).await;
    let st2 = engine.session_reuse_stats();
    assert_eq!(
        (st2.fresh, st2.continued, st2.truncated, st2.evicted),
        (1, 1, 0, 0),
        "{st2:?}"
    );
    assert_eq!(st2.last_reused_tokens, st1.kept_tokens, "{st2:?}");
    assert_eq!(
        st2.last_decoded_prompt_tokens,
        prompt_tokens(&r2) - st1.kept_tokens
    );
    assert!(
        st2.last_decoded_prompt_tokens > 0 && st2.last_decoded_prompt_tokens < 24,
        "only the new turn is decoded: {st2:?}"
    );
    assert_eq!(st2.kept_tokens, prompt_tokens(&r2) + r2.tokens_generated);
}

#[tokio::test]
#[ignore = "needs the GPU and models/tiny-vicuna-1b.q4_k_m.gguf"]
async fn t03_money_and_identity_reused_turn_equals_the_no_reuse_turn() {
    let (plain_engine, plain_id) = engine(false).await;
    let p1 = turn(&plain_engine, &plain_id, P1, 24, None).await;
    let p2_prompt = follow_up(P1, &p1.text);
    let p2 = turn(&plain_engine, &plain_id, &p2_prompt, 40, None).await;
    drop(plain_engine);

    let (engine, id) = engine(true).await;
    let o = owner("conn-1", "s-1", 1, 1);
    let r1 = turn(&engine, &id, P1, 24, Some(&o)).await;
    assert_same_reply(&r1, &p1, "turn 1");
    let r2 = turn(&engine, &id, &p2_prompt, 40, Some(&o)).await;
    let st = engine.session_reuse_stats();
    assert_eq!(st.continued, 1, "turn 2 must have reused: {st:?}");
    assert_same_reply(&r2, &p2, "turn 2");
    // the whole prompt is reported, not only the part that was decoded
    assert!(prompt_tokens(&r2) > st.last_decoded_prompt_tokens);
    assert_eq!(
        r2.context_usage.as_ref().unwrap().context_window_size,
        N_CTX
    );

    // a third turn: what was kept after turn 2 must include turn 2's reply
    let p3_prompt = format!(
        "{p2_prompt}{}</s>\nUSER: Thank you. Say goodbye.\nASSISTANT:",
        p2.text
    );
    let r3 = turn(&engine, &id, &p3_prompt, 24, Some(&o)).await;
    let st = engine.session_reuse_stats();
    assert_eq!(st.continued, 2, "{st:?}");
    drop(engine);
    let (plain_engine, plain_id) = self::engine(false).await;
    let p3 = turn(&plain_engine, &plain_id, &p3_prompt, 24, None).await;
    assert_same_reply(&r3, &p3, "turn 3");
}

#[tokio::test]
#[ignore = "needs the GPU and models/tiny-vicuna-1b.q4_k_m.gguf"]
async fn t04_another_owner_never_reuses_and_evicts() {
    let (plain_engine, plain_id) = engine(false).await;
    let p1 = turn(&plain_engine, &plain_id, P1, 24, None).await;
    let p2_prompt = follow_up(P1, &p1.text);
    let p2 = turn(&plain_engine, &plain_id, &p2_prompt, 24, None).await;
    drop(plain_engine);

    let (engine, id) = engine(true).await;
    let a = owner("conn-1", "s-1", 1, 1);
    let _ = turn(&engine, &id, P1, 24, Some(&a)).await;

    // another connection, same session id, job and key
    let b = owner("conn-2", "s-1", 1, 1);
    let r = turn(&engine, &id, &p2_prompt, 24, Some(&b)).await;
    let st = engine.session_reuse_stats();
    assert_eq!(
        (st.fresh, st.continued, st.truncated, st.evicted),
        (2, 0, 0, 1),
        "{st:?}"
    );
    assert_eq!(st.last_reused_tokens, 0);
    assert_same_reply(&r, &p2, "other connection");

    // kept for b now; the same ids with another session key must not reuse it
    let c = owner("conn-2", "s-1", 1, 2);
    let r = turn(&engine, &id, &p2_prompt, 24, Some(&c)).await;
    let st = engine.session_reuse_stats();
    assert_eq!(
        (st.fresh, st.continued, st.truncated, st.evicted),
        (3, 0, 0, 2),
        "{st:?}"
    );
    assert_same_reply(&r, &p2, "other session key");

    // another job id and another session id likewise
    for (n, o) in [owner("conn-2", "s-1", 2, 2), owner("conn-2", "s-9", 2, 2)]
        .iter()
        .enumerate()
    {
        let r = turn(&engine, &id, &p2_prompt, 24, Some(o)).await;
        let st = engine.session_reuse_stats();
        assert_eq!(
            (st.fresh, st.continued, st.truncated, st.evicted),
            (4 + n as u64, 0, 0, 3 + n as u64),
            "{st:?}"
        );
        assert_same_reply(&r, &p2, "other job or session");
    }
}

#[tokio::test]
#[ignore = "needs the GPU and models/tiny-vicuna-1b.q4_k_m.gguf"]
async fn t05_early_divergence_is_not_continued() {
    // The "fluent garbage" guard: the second prompt shares only its opening
    // with what the context holds.
    let other = "A chat between a user and an assistant.\nUSER: What is the tallest mountain on Earth?\nASSISTANT:";
    let (plain_engine, plain_id) = engine(false).await;
    let want = turn(&plain_engine, &plain_id, other, 24, None).await;
    drop(plain_engine);

    let (engine, id) = engine(true).await;
    let o = owner("conn-1", "s-1", 1, 1);
    let r1 = turn(&engine, &id, P1, 24, Some(&o)).await;
    let got = turn(&engine, &id, other, 24, Some(&o)).await;
    let st = engine.session_reuse_stats();
    assert_eq!(st.continued, 0, "{st:?}");
    assert_eq!(st.fresh + st.truncated, 2, "{st:?}");
    // at most the shared opening was reused, never the first question
    assert!(
        st.last_reused_tokens < prompt_tokens(&r1) - 6,
        "reused {} of a {} token first prompt",
        st.last_reused_tokens,
        prompt_tokens(&r1)
    );
    assert_same_reply(&got, &want, "diverging prompt");
}

#[tokio::test]
#[ignore = "needs the GPU and models/tiny-vicuna-1b.q4_k_m.gguf"]
async fn t05b_divergence_in_the_middle_truncates_to_the_common_prefix() {
    let shared = "A chat between a user and an assistant.\nUSER: Here is a list. Apples are red. Bananas are yellow. Grass is green. The sky is blue.\n";
    let first = format!("{shared}Which item is yellow?\nASSISTANT:");
    let second = format!("{shared}Tell me a short fact about the sea.\nASSISTANT:");
    let (plain_engine, plain_id) = engine(false).await;
    let want = turn(&plain_engine, &plain_id, &second, 24, None).await;
    let shared_tokens = plain_engine
        .count_tokens_many(&plain_id, &[shared])
        .unwrap()[0];
    drop(plain_engine);

    let (engine, id) = engine(true).await;
    let o = owner("conn-1", "s-1", 1, 1);
    let _ = turn(&engine, &id, &first, 24, Some(&o)).await;
    let got = turn(&engine, &id, &second, 24, Some(&o)).await;
    let st = engine.session_reuse_stats();
    assert_eq!(
        (st.fresh, st.continued, st.truncated, st.evicted),
        (1, 0, 1, 0),
        "{st:?}"
    );
    // the common prefix: the BOS token and the shared text
    assert_eq!(st.last_reused_tokens, shared_tokens + 1, "{st:?}");
    assert_eq!(
        st.last_decoded_prompt_tokens,
        prompt_tokens(&got) - st.last_reused_tokens
    );
    assert_same_reply(&got, &want, "truncated context");

    // the same prompt again (regenerate): everything but its last token is reused
    let again = turn(&engine, &id, &second, 24, Some(&o)).await;
    let st = engine.session_reuse_stats();
    assert_eq!((st.truncated, st.fresh), (2, 1), "{st:?}");
    assert_eq!(st.last_reused_tokens, prompt_tokens(&again) - 1);
    assert_eq!(st.last_decoded_prompt_tokens, 1);
    assert_same_reply(&again, &want, "regenerate");
}

#[tokio::test]
#[ignore = "needs the GPU and models/tiny-vicuna-1b.q4_k_m.gguf"]
async fn t06_a_request_with_no_owner_or_an_adapter_drops_the_kept_context() {
    let (engine, id) = engine(true).await;
    let o = owner("conn-1", "s-1", 1, 1);
    let r1 = turn(&engine, &id, P1, 24, Some(&o)).await;
    assert!(engine.session_reuse_stats().kept);

    // no owner (REST, or a session with no key): evicts and keeps nothing
    let p2 = follow_up(P1, &r1.text);
    let _ = turn(&engine, &id, &p2, 24, None).await;
    let st = engine.session_reuse_stats();
    assert!(!st.kept, "{st:?}");
    assert_eq!((st.evicted, st.continued, st.fresh), (1, 0, 1), "{st:?}");
    assert_eq!(engine.release_session_contexts(ReleaseWhich::All), 0);

    // an adapter request never reuses, even with the owner; the kept context
    // goes before the adapter is touched (this adapter file does not exist,
    // so the request itself fails after the eviction)
    let _ = turn(&engine, &id, P1, 24, Some(&o)).await;
    assert!(engine.session_reuse_stats().kept);
    let missing = PathBuf::from("/nonexistent/ukh1-session-reuse-adapter.gguf");
    let res = engine
        .run_inference_for_session(request(&id, &p2, 24), Some(missing), Some(o.clone()))
        .await;
    assert!(res.is_err(), "the adapter file does not exist");
    let st = engine.session_reuse_stats();
    assert!(!st.kept, "{st:?}");
    assert_eq!((st.evicted, st.continued), (2, 0), "{st:?}");
    assert_eq!(engine.release_session_contexts(ReleaseWhich::All), 0);
}

#[tokio::test]
#[ignore = "needs the GPU and models/tiny-vicuna-1b.q4_k_m.gguf"]
async fn t07_a_closed_connection_keeps_nothing() {
    let (engine, id) = engine(true).await;
    // closed before the request
    let o = owner("conn-1", "s-1", 1, 1);
    o.alive.store(false, Ordering::Release);
    let _ = turn(&engine, &id, P1, 24, Some(&o)).await;
    let st = engine.session_reuse_stats();
    assert!(!st.kept, "{st:?}");
    assert_eq!(st.fresh, 1);
    assert_eq!(engine.release_session_contexts(ReleaseWhich::All), 0);

    // closed between two turns: the second turn may use the context but must
    // not put it back
    let o = owner("conn-2", "s-2", 2, 1);
    let r1 = turn(&engine, &id, P1, 24, Some(&o)).await;
    assert!(engine.session_reuse_stats().kept);
    o.alive.store(false, Ordering::Release);
    let _ = turn(&engine, &id, &follow_up(P1, &r1.text), 24, Some(&o)).await;
    let st = engine.session_reuse_stats();
    assert!(!st.kept, "{st:?}");
    assert_eq!((st.kept_tokens, st.snapshots, st.snapshot_bytes), (0, 0, 0));
    assert_eq!(engine.release_session_contexts(ReleaseWhich::All), 0);
}

#[tokio::test]
#[ignore = "needs the GPU and models/tiny-vicuna-1b.q4_k_m.gguf"]
async fn t08_release_by_connection_job_all_idle_and_predicate() {
    let (engine, id) = engine(true).await;
    let o = owner("conn-1", "s-1", 7, 1);

    let _ = turn(&engine, &id, P1, 8, Some(&o)).await;
    assert_eq!(
        engine.release_session_contexts(ReleaseWhich::Conn("conn-2".into())),
        0
    );
    assert_eq!(engine.release_session_contexts(ReleaseWhich::Job(8)), 0);
    assert!(engine.session_reuse_stats().kept, "non-matching releases");
    assert_eq!(
        engine.try_release_idle_session_contexts(Duration::from_secs(3600)),
        0
    );
    assert_eq!(
        engine.try_release_session_contexts_if(|owner, _| owner.job_id == 8),
        0
    );
    assert!(engine.session_reuse_stats().kept);
    assert_eq!(
        engine.release_session_contexts(ReleaseWhich::Conn("conn-1".into())),
        1
    );
    let st = engine.session_reuse_stats();
    assert!(!st.kept, "{st:?}");
    assert_eq!((st.released, st.kept_tokens), (1, 0), "{st:?}");

    let _ = turn(&engine, &id, P1, 8, Some(&o)).await;
    assert_eq!(engine.release_session_contexts(ReleaseWhich::Job(7)), 1);
    assert!(!engine.session_reuse_stats().kept);

    let _ = turn(&engine, &id, P1, 8, Some(&o)).await;
    assert_eq!(engine.release_session_contexts(ReleaseWhich::All), 1);
    assert!(!engine.session_reuse_stats().kept);

    let _ = turn(&engine, &id, P1, 8, Some(&o)).await;
    assert_eq!(engine.try_release_idle_session_contexts(Duration::ZERO), 1);
    assert!(!engine.session_reuse_stats().kept);

    // the predicate sees the owner and the time since last use
    let _ = turn(&engine, &id, P1, 8, Some(&o)).await;
    o.alive.store(false, Ordering::Release);
    assert_eq!(
        engine.try_release_session_contexts_if(|owner, idle| {
            idle < Duration::from_secs(60) && !owner.alive.load(Ordering::Acquire)
        }),
        1
    );
    let st = engine.session_reuse_stats();
    assert!(!st.kept);
    assert_eq!(st.released, 5, "{st:?}");

    // after a release the next turn is a full prefill
    let o = owner("conn-1", "s-1", 7, 1);
    let r1 = turn(&engine, &id, P1, 8, Some(&o)).await;
    engine.release_session_contexts(ReleaseWhich::All);
    let _ = turn(&engine, &id, &follow_up(P1, &r1.text), 8, Some(&o)).await;
    let st = engine.session_reuse_stats();
    assert_eq!(st.continued, 0, "{st:?}");
    assert_eq!(st.last_reused_tokens, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs the GPU and models/tiny-vicuna-1b.q4_k_m.gguf"]
async fn t09_cancel_mid_reply_then_follow_up_equals_no_reuse() {
    use futures::StreamExt;
    let (engine, id) = engine(true).await;
    let o = owner("conn-1", "s-1", 1, 1);
    let cancel = Arc::new(AtomicBool::new(false));
    let mut req = request(&id, P1, 200);
    req.cancel_flag = Some(cancel.clone());
    let (stream, result_rx) = engine
        .run_inference_stream_for_session(req, None, Some(o.clone()))
        .await
        .expect("stream starts");
    futures::pin_mut!(stream);
    let mut seen = 0;
    while let Some(tok) = stream.next().await {
        if tok.is_ok() {
            seen += 1;
            if seen == 4 {
                cancel.store(true, Ordering::Release);
            }
        }
    }
    let partial = result_rx.await.expect("result");
    assert!(partial.was_cancelled, "finish={}", partial.finish_reason);
    assert!(partial.tokens_generated >= 4 && partial.tokens_generated < 200);
    let st = engine.session_reuse_stats();
    assert!(
        st.kept,
        "a cancelled reply leaves a consistent context: {st:?}"
    );
    assert_eq!(
        st.kept_tokens,
        prompt_tokens(&partial) + partial.tokens_generated
    );

    let p2 = follow_up(P1, &partial.text);
    let got = turn(&engine, &id, &p2, 24, Some(&o)).await;
    let st = engine.session_reuse_stats();
    assert_eq!(
        st.continued + st.truncated,
        1,
        "the follow-up reused: {st:?}"
    );
    assert!(st.last_reused_tokens >= prompt_tokens(&partial));
    drop(engine);

    let (plain_engine, plain_id) = self::engine(false).await;
    let want = turn(&plain_engine, &plain_id, &p2, 24, None).await;
    assert_same_reply(&got, &want, "follow-up after a cancel");
}

#[tokio::test]
#[ignore = "needs the GPU and models/tiny-vicuna-1b.q4_k_m.gguf"]
async fn t10_count_tokens_many_is_the_engine_count_without_bos() {
    let (engine, id) = engine(false).await;
    let texts = [P1, "Hello there.", ""];
    let counts = engine.count_tokens_many(&id, &texts).unwrap();
    assert_eq!(counts.len(), 3);
    let r = turn(&engine, &id, P1, 1, None).await;
    assert_eq!(
        counts[0],
        prompt_tokens(&r) - 1,
        "prompt count minus the BOS"
    );
    let r = turn(&engine, &id, "Hello there.", 1, None).await;
    assert_eq!(counts[1], prompt_tokens(&r) - 1);
    assert_eq!(counts[2], 0);
    assert!(engine.count_tokens_many("no-such-model", &texts).is_err());
    assert_eq!(engine.model_context_size(&id), Some(N_CTX));
    assert_eq!(engine.model_context_size("no-such-model"), None);
}

#[tokio::test]
#[ignore = "needs the GPU and models/tiny-vicuna-1b.q4_k_m.gguf"]
async fn t11_unloading_the_model_drops_what_it_kept() {
    // (One engine cannot hold two loaded models in this process: the second
    // `LlamaBackend::init` is refused. The rule "one kept context across all
    // loaded models" therefore has no two-model test here.)
    let (mut engine, id) = engine(true).await;
    let a = owner("conn-a", "s-a", 1, 1);
    let _ = turn(&engine, &id, P1, 8, Some(&a)).await;
    let st = engine.session_reuse_stats();
    assert!(st.kept && st.kept_tokens > 0, "{st:?}");
    engine.unload_model(&id).await.unwrap();
    let st = engine.session_reuse_stats();
    assert!(!st.kept, "{st:?}");
    assert_eq!((st.kept_tokens, st.released), (0, 1), "{st:?}");
    assert_eq!(engine.model_context_size(&id), None);
    assert_eq!(engine.release_session_contexts(ReleaseWhich::All), 0);
}

// === Server level: the drop hooks and the turn inputs ===

use fabstir_llm_node::api::server::ApiServer;
use fabstir_llm_node::api::session_context_release::{
    release_all_for_shutdown, run_settled_release, sweep_once, ConnectionReuseGuard, EngineSlot,
};
use fabstir_llm_node::api::session_settled::{reason, SettledSessions};
use fabstir_llm_node::job_processor::Message;
use tokio_util::sync::CancellationToken;

/// Wait (bounded) until the slot is empty.
async fn slot_empties(engine: &LlmEngine) -> bool {
    for _ in 0..100 {
        if !engine.session_reuse_stats().kept {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    false
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs the GPU and models/tiny-vicuna-1b.q4_k_m.gguf"]
async fn t12_settlement_of_the_job_releases_its_context() {
    let (engine, id) = engine(true).await;
    let engine = Arc::new(engine);
    let settled = Arc::new(SettledSessions::new());
    let cancel = CancellationToken::new();
    let task = tokio::spawn(run_settled_release(
        engine.clone(),
        settled.clone(),
        cancel.clone(),
    ));
    tokio::time::sleep(Duration::from_millis(100)).await; // subscribed

    let o = owner("conn-1", "s-1", 41, 1);
    let _ = turn(&engine, &id, P1, 8, Some(&o)).await;
    // another job settles: nothing happens
    settled.announce(40, reason::COMPLETION);
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(
        engine.session_reuse_stats().kept,
        "another job's settlement"
    );
    // this job settles
    settled.announce(41, reason::COMPLETION);
    assert!(slot_empties(&engine).await, "settlement must release");
    assert_eq!(engine.session_reuse_stats().released, 1);

    // the sweeper's rule collects a settled job's context too (a notice
    // missed, or a generation that put its context back after the release)
    let _ = turn(&engine, &id, P1, 8, Some(&o)).await;
    assert!(engine.session_reuse_stats().kept);
    assert_eq!(sweep_once(&engine, &settled, Duration::from_secs(600)), 1);
    assert!(!engine.session_reuse_stats().kept);
    // and leaves a live, unsettled, recent one alone
    let live = owner("conn-2", "s-2", 42, 1);
    let _ = turn(&engine, &id, P1, 8, Some(&live)).await;
    assert_eq!(sweep_once(&engine, &settled, Duration::from_secs(600)), 0);
    assert!(engine.session_reuse_stats().kept);
    // a closed connection is collected
    live.alive.store(false, Ordering::Release);
    assert_eq!(sweep_once(&engine, &settled, Duration::from_secs(600)), 1);

    // orderly stop
    let live = owner("conn-3", "s-3", 43, 1);
    let _ = turn(&engine, &id, P1, 8, Some(&live)).await;
    assert_eq!(release_all_for_shutdown(engine.clone()).await, 1);
    assert!(!engine.session_reuse_stats().kept);

    cancel.cancel();
    let _ = task.await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs the GPU and models/tiny-vicuna-1b.q4_k_m.gguf"]
async fn t13_closing_the_connection_sets_alive_false_then_releases() {
    let (engine, id) = engine(true).await;
    let engine = Arc::new(engine);
    let slot: EngineSlot = Arc::new(tokio::sync::RwLock::new(Some(engine.clone())));

    let guard = ConnectionReuseGuard::new(slot.clone(), "conn-1".into());
    let o = ReuseOwner::new("conn-1", "s-1", 1, &[1; 32], guard.alive());
    // the server marks a connection once it has built a reuse owner for it;
    // only a marked connection queues a release when it closes
    guard.mark_used();
    let other_guard = ConnectionReuseGuard::new(slot.clone(), "conn-2".into());
    other_guard.mark_used();
    let _ = turn(&engine, &id, P1, 8, Some(&o)).await;
    assert!(engine.session_reuse_stats().kept);

    // another connection closing does not touch it
    drop(other_guard);
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(engine.session_reuse_stats().kept);
    assert!(o.alive.load(Ordering::Acquire));

    drop(guard);
    // the flag is false at once, before the (asynchronous) release
    assert!(!o.alive.load(Ordering::Acquire));
    assert!(slot_empties(&engine).await, "close must release");

    // a request still running for the closed connection keeps nothing
    let _ = turn(&engine, &id, P1, 8, Some(&o)).await;
    assert!(!engine.session_reuse_stats().kept);

    // A connection that was never marked queues no release at close (nothing
    // of its own can be kept). Its flag still goes false, so even a context
    // wrongly kept for it is collected by the sweep.
    let unmarked = ConnectionReuseGuard::new(slot.clone(), "conn-3".into());
    let o3 = ReuseOwner::new("conn-3", "s-3", 3, &[3; 32], unmarked.alive());
    let _ = turn(&engine, &id, P1, 8, Some(&o3)).await;
    assert!(engine.session_reuse_stats().kept);
    drop(unmarked);
    assert!(!o3.alive.load(Ordering::Acquire));
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(engine.session_reuse_stats().kept, "no release was queued");
    let settled = fabstir_llm_node::api::session_settled::SettledSessions::new();
    assert_eq!(
        fabstir_llm_node::api::session_context_release::sweep_once(
            &engine,
            &settled,
            Duration::from_secs(600)
        ),
        1,
        "the sweep collects a closed connection's context"
    );

    // An orderly stop: after it, a finishing request keeps nothing.
    let stopping = ConnectionReuseGuard::new(slot.clone(), "conn-4".into());
    let o4 = ReuseOwner::new("conn-4", "s-4", 4, &[4; 32], stopping.alive());
    engine.stop_session_reuse();
    let _ = turn(&engine, &id, P1, 8, Some(&o4)).await;
    assert!(
        !engine.session_reuse_stats().kept,
        "nothing is kept once stopping"
    );
}

fn history(messages: usize) -> Vec<Message> {
    (0..messages)
        .map(|i| Message {
            role: if i % 2 == 0 { "user" } else { "assistant" }.to_string(),
            content: if i % 2 == 0 {
                format!("Question number {i}?")
            } else {
                format!("Answer number {i}.")
            },
            timestamp: None,
        })
        .collect()
}

/// Every exchange costs the same tokens, so prompts can be compared by count.
fn uniform_history(messages: usize) -> Vec<Message> {
    (0..messages)
        .map(|i| Message {
            role: if i % 2 == 0 { "user" } else { "assistant" }.to_string(),
            content: if i % 2 == 0 {
                "A question?"
            } else {
                "An answer."
            }
            .to_string(),
            timestamp: None,
        })
        .collect()
}

async fn server_with(engine: Arc<LlmEngine>, model_id: &str, stored: &[Message]) -> ApiServer {
    let server = ApiServer::new_for_test();
    server.set_engine(engine).await;
    server.set_default_model_id(model_id.to_string()).await;
    {
        let mut store = server.session_store().write().await;
        store
            .create_session_with_id(sk("77").as_str().to_string(), Default::default())
            .await
            .unwrap();
        for m in stored {
            store.update_session(sk("77").as_str(), m.clone()).await.unwrap();
        }
    }
    server
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs the GPU and models/tiny-vicuna-1b.q4_k_m.gguf"]
async fn t14_turn_inputs_whole_history_and_owner_only_when_reuse_applies() {
    let stored = history(30);
    let transcript = "User: old\n\nAssistant: Answer number 29.\n\nUser: And now?";
    let key = [9u8; 32];
    let alive = Arc::new(AtomicBool::new(true));

    // reuse on
    let (engine, id) = engine(true).await;
    let engine = Arc::new(engine);
    let server = server_with(engine.clone(), &id, &stored).await;
    let (latest, window, owner, _stored) = server
        .session_turn_inputs(
            "conn-1",
            Some("77"),
            (Some("77")).map(|s| sk(s)).as_ref(),
            None,
            Some(&key),
            true,
            "",
            transcript,
            &alive,
        )
        .await;
    assert_eq!(latest, "User: And now?");
    assert_eq!(window.len(), 30, "all stored history, not the last 20");
    assert_eq!(window[0].content, "Question number 0?");
    let owner = owner.expect("owner when reuse applies");
    let want = ReuseOwner::new("conn-1", "77", 77, &key, alive.clone());
    assert!(
        owner.same_session(&want),
        "job from the session id, key tag from the key"
    );
    assert!(Arc::ptr_eq(&owner.alive, &alive));
    // an explicit job id wins over the session id
    let (_, _, o, _stored) = server
        .session_turn_inputs(
            "conn-1",
            Some("77"),
            (Some("77")).map(|s| sk(s)).as_ref(),
            Some(5),
            Some(&key),
            true,
            "",
            transcript,
            &alive,
        )
        .await;
    assert_eq!(o.unwrap().job_id, 5);
    // first turn (no history): an owner, so the context is kept from turn 1
    {
        let mut store = server.session_store().write().await;
        store
            .create_session_with_id(sk("78").as_str().to_string(), Default::default())
            .await
            .unwrap();
    }
    let (latest, window, o, _stored) = server
        .session_turn_inputs(
            "conn-1",
            Some("78"),
            (Some("78")).map(|s| sk(s)).as_ref(),
            None,
            Some(&key),
            true,
            "",
            "Hello",
            &alive,
        )
        .await;
    assert_eq!((latest.as_str(), window.len()), ("Hello", 0));
    assert!(o.is_some());

    // no owner when: no session key, a LoRA session, no job id, or an unknown
    // session. The history is the whole window all the same (D24, 8.67.6;
    // before, such a turn got the last 20 and the last 10 were rendered).
    for (sid, key, adapter_free) in [("77", None, true), ("77", Some(&key), false)] {
        let (latest, window, o, _stored) = server
            .session_turn_inputs(
                "conn-1",
                Some(sid),
                (Some(sid)).map(|s| sk(s)).as_ref(),
                None,
                key,
                adapter_free,
                "",
                transcript,
                &alive,
            )
            .await;
        assert!(o.is_none());
        assert_eq!(window.len(), 30);
        assert_eq!(window[0].content, "Question number 0?");
        assert_eq!(latest, "User: And now?");
    }
    {
        let mut store = server.session_store().write().await;
        store
            .create_session_with_id(sk("not-a-number").as_str().to_string(), Default::default())
            .await
            .unwrap();
    }
    let (_, _, o, _stored) = server
        .session_turn_inputs(
            "conn-1",
            Some("not-a-number"),
            (Some("not-a-number")).map(|s| sk(s)).as_ref(),
            None,
            Some(&key),
            true,
            "",
            "Hi",
            &alive,
        )
        .await;
    assert!(o.is_none(), "no job id, no owner");
    let (latest, window, o, _stored) = server
        .session_turn_inputs(
            "conn-1",
            Some("unknown"),
            // SI1: every non-numeric label maps to the connection's key, so the
            // unknown session needs a key of its own (fixed in KA1, 8.78.0)
            Some(&fabstir_llm_node::api::session_scope::StateKey::for_test(
                None,
                "conn-unknown",
            )),
            Some(1),
            Some(&key),
            true,
            "",
            "Hi",
            &alive,
        )
        .await;
    assert_eq!(
        (latest.as_str(), window.len(), o.is_none()),
        ("Hi", 0, true)
    );
    let (latest, window, o, _stored) = server
        .session_turn_inputs("conn-1", None, None, Some(1), Some(&key), true, "", "Hi", &alive)
        .await;
    assert_eq!(
        (latest.as_str(), window.len(), o.is_none()),
        ("Hi", 0, true)
    );
    // stop the server's tasks and free the model before the next engine
    server.shutdown().await;
    for _ in 0..100 {
        if Arc::strong_count(&engine) == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(
        Arc::strong_count(&engine),
        1,
        "the server's tasks released the engine"
    );
    drop(engine);

    // reuse off (D24, 8.67.6): the same whole history, with no owner. Before
    // 8.67.6 such a host handed over the last 20 and rendered the last 10.
    let (engine, id) = self::engine(false).await;
    let server = server_with(Arc::new(engine), &id, &stored).await;
    let (latest, window, o, _stored) = server
        .session_turn_inputs(
            "conn-1",
            Some("77"),
            (Some("77")).map(|s| sk(s)).as_ref(),
            None,
            Some(&key),
            true,
            "",
            transcript,
            &alive,
        )
        .await;
    assert!(o.is_none());
    assert_eq!(window.len(), 30, "all stored history on every host");
    assert_eq!(window[0].content, "Question number 0?");
    assert_eq!(latest, "User: And now?");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs the GPU and models/tiny-vicuna-1b.q4_k_m.gguf"]
async fn t15_streaming_request_renders_last_ten_without_an_owner_and_all_with_one() {
    use fabstir_llm_node::training::serve::SessionAdapter;
    let (engine, id) = engine(true).await;
    let engine = Arc::new(engine);
    let server = server_with(engine.clone(), &id, &[]).await;
    let request = |messages: usize| -> fabstir_llm_node::api::InferenceRequest {
        serde_json::from_value(serde_json::json!({
            "model": "tiny-vicuna", "prompt": "And now?", "max_tokens": 1, "temperature": 0.0, "stream": true,
            "session_id": "77", "web_search": false,
            "conversation_context": uniform_history(messages),
        }))
        .unwrap()
    };
    async fn prompt_tokens_of(
        server: &ApiServer,
        request: fabstir_llm_node::api::InferenceRequest,
        reuse: Option<ReuseOwner>,
        windowed: bool,
    ) -> usize {
        let (mut rx, result_rx) = server
            .handle_streaming_request(
                request,
                "test".into(),
                None,
                reuse,
                windowed,
                SessionAdapter::None,
                None,
            )
            .await
            .expect("stream starts");
        // CC1: a frame counts once it is confirmed as written
        while rx.recv_as_written().await.is_some() {}
        result_rx
            .await
            .expect("result")
            .context_usage
            .unwrap()
            .prompt_tokens
    }
    let o = owner("conn-1", "77", 77, 1);
    let ten_plain = prompt_tokens_of(&server, request(10), None, false).await;
    let twelve_plain = prompt_tokens_of(&server, request(12), None, false).await;
    // D24: a chosen window with no owner (a host without reuse) is rendered in full
    let twelve_windowed = prompt_tokens_of(&server, request(12), None, true).await;
    let twelve_owned = prompt_tokens_of(&server, request(12), Some(o.clone()), false).await;
    let ten_owned = prompt_tokens_of(&server, request(10), Some(o.clone()), false).await;
    // without an owner the last-10 rule drops the two oldest of twelve (every
    // exchange costs the same tokens, so the capped twelve equals the ten)
    assert_eq!(twelve_plain, ten_plain, "last-10 rule without an owner");
    // with an owner every message passed is rendered
    assert!(twelve_owned > ten_owned, "{twelve_owned} vs {ten_owned}");
    assert_eq!(ten_owned, ten_plain, "same formatting for the same window");
    assert_eq!(
        twelve_windowed, twelve_owned,
        "a chosen window is rendered in full with or without an owner"
    );
    // and the owner reached the engine
    assert!(engine.session_reuse_stats().kept);
}

/// Plan D22i: the client's transcript says it went back (regenerate, edit).
/// The stored history is cut to the point the transcript still holds. This
/// test runs with reuse on; t17 shows the same on a host without it (8.67.6).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs the GPU and models/tiny-vicuna-1b.q4_k_m.gguf"]
async fn t16_a_client_that_went_back_has_its_stored_history_cut_only_with_reuse_on() {
    let stored = history(6); // Q0 A1 Q2 A3 Q4 A5
    let key = [9u8; 32];
    let alive = Arc::new(AtomicBool::new(true));
    // regenerate the last reply: the transcript ends at the third question
    let regenerate = "User: Question number 0?\n\nAssistant: Answer number 1.\n\nUser: Question number 2?\n\nAssistant: Answer number 3.\n\nUser: Question number 4?";
    let stored_len = |server: &ApiServer| {
        let store = server.session_store().clone();
        async move {
            let store = store.read().await;
            store
                .get_session(sk("77").as_str())
                .await
                .unwrap()
                .get_all_messages()
                .len()
        }
    };

    // reuse on: cut to 4 messages, the new message is the question again
    let (reuse_on, id) = engine(true).await;
    let server = server_with(Arc::new(reuse_on), &id, &stored).await;
    let (latest, window, owner, _stored) = server
        .session_turn_inputs(
            "conn-1",
            Some("77"),
            (Some("77")).map(|s| sk(s)).as_ref(),
            None,
            Some(&key),
            true,
            "",
            regenerate,
            &alive,
        )
        .await;
    assert_eq!(latest, "User: Question number 4?");
    assert_eq!(window.len(), 4);
    assert_eq!(window[3].content, "Answer number 3.");
    assert!(owner.is_some());
    assert_eq!(
        stored_len(&server).await,
        4,
        "the stale exchange is gone from the store"
    );

    // an ordinary next turn cuts nothing
    let next = "User: Question number 0?\n\nAssistant: Answer number 1.\n\nUser: Question number 2?\n\nAssistant: Answer number 3.\n\nUser: And now?";
    let (latest, window, _, _stored) = server
        .session_turn_inputs(
            "conn-1",
            Some("77"),
            (Some("77")).map(|s| sk(s)).as_ref(),
            None,
            Some(&key),
            true,
            "",
            next,
            &alive,
        )
        .await;
    assert_eq!((latest.as_str(), window.len()), ("User: And now?", 4));
    assert_eq!(stored_len(&server).await, 4);

    // editing the second question: back to the first exchange
    let edit = "User: Question number 0?\n\nAssistant: Answer number 1.\n\nUser: A different second question?";
    let (latest, window, _, _stored) = server
        .session_turn_inputs(
            "conn-1",
            Some("77"),
            (Some("77")).map(|s| sk(s)).as_ref(),
            None,
            Some(&key),
            true,
            "",
            edit,
            &alive,
        )
        .await;
    assert_eq!(latest, "User: A different second question?");
    assert_eq!(window.len(), 2);
    assert_eq!(stored_len(&server).await, 2);

    // regenerating the first reply: the first message alone restarts the history
    let (latest, window, _, _stored) = server
        .session_turn_inputs(
            "conn-1",
            Some("77"),
            (Some("77")).map(|s| sk(s)).as_ref(),
            None,
            Some(&key),
            true,
            "",
            "Question number 0?",
            &alive,
        )
        .await;
    assert_eq!((latest.as_str(), window.len()), ("Question number 0?", 0));
    assert_eq!(stored_len(&server).await, 0);
}

/// The other half of t16 (its own test: one llama backend per process at a time).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs the GPU and models/tiny-vicuna-1b.q4_k_m.gguf"]
async fn t17_with_reuse_off_a_client_that_went_back_has_its_history_cut_too() {
    let stored = history(6);
    let key = [9u8; 32];
    let alive = Arc::new(AtomicBool::new(true));
    let regenerate = "User: Question number 0?\n\nAssistant: Answer number 1.\n\nUser: Question number 2?\n\nAssistant: Answer number 3.\n\nUser: Question number 4?";
    let stored_len = |server: &ApiServer| {
        let store = server.session_store().clone();
        async move {
            let store = store.read().await;
            store
                .get_session(sk("77").as_str())
                .await
                .unwrap()
                .get_all_messages()
                .len()
        }
    };
    let (reuse_off, id) = engine(false).await;
    let server = server_with(Arc::new(reuse_off), &id, &stored).await;
    let (_, window, owner, _stored) = server
        .session_turn_inputs(
            "conn-1",
            Some("77"),
            (Some("77")).map(|s| sk(s)).as_ref(),
            None,
            Some(&key),
            true,
            "",
            regenerate,
            &alive,
        )
        .await;
    assert!(owner.is_none());
    // D24 (8.67.6): every host follows the client back. Before, a host
    // without reuse kept the stale turn and took the whole transcript as a
    // new message.
    assert_eq!(window.len(), 4);
    assert_eq!(
        stored_len(&server).await,
        4,
        "reuse off: the stale turn is cut from the stored history too"
    );
}

/// Plan D24 (8.67.6): what the model sees of the stored conversation, as the
/// usage report and the session init acknowledgement state it. Reuse OFF: the
/// counts and the whole-history window do not depend on the setting.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs the GPU and models/tiny-vicuna-1b.q4_k_m.gguf"]
async fn t19_every_host_reports_how_much_of_the_chat_the_model_sees() {
    let key = [9u8; 32];
    let alive = Arc::new(AtomicBool::new(true));
    let transcript = "User: old\n\nAssistant: Answer number 29.\n\nUser: And now?";
    let (engine, id) = engine(false).await;
    let engine = Arc::new(engine);
    let stored = history(30);
    let server = server_with(engine.clone(), &id, &stored).await;

    // everything fits: all 30 held, all 30 used, no owner
    let turn = server
        .session_turn(
            "conn-1",
            Some("77"),
            (Some("77")).map(|s| sk(s)).as_ref(),
            None,
            Some(&key),
            true,
            "",
            transcript,
            &alive,
            0,
        )
        .await;
    assert!(turn.windowed && turn.owner.is_none() && turn.store_turn);
    assert_eq!((turn.held, turn.used()), (Some(30), Some(30)));
    assert_eq!(turn.history.len(), 30);
    assert_eq!(server.session_history_len(sk("77").as_str()).await, 30);

    // a session the host holds nothing for (a restart, a new session)
    let turn = server
        .session_turn(
            "conn-1",
            Some("99"),
            (Some("99")).map(|s| sk(s)).as_ref(),
            None,
            Some(&key),
            true,
            "",
            "Hello",
            &alive,
            0,
        )
        .await;
    assert_eq!((turn.held, turn.used()), (Some(0), Some(0)));
    assert_eq!(server.session_history_len(sk("99").as_str()).await, 0);
    // no session at all: nothing is claimed
    let turn = server
        .session_turn(
            "conn-1",
            None,
            None,
            None,
            Some(&key),
            true,
            "",
            "Hello",
            &alive,
            0,
        )
        .await;
    assert_eq!((turn.held, turn.used()), (None, None));

    // an aside: answered without the stored conversation by design, no counts
    let aside = "Summarize the following conversation concisely. Output ONLY the summary.\n\nUser: Question number 0?\n\nAssistant: Answer number 1.";
    let turn = server
        .session_turn(
            "conn-1",
            Some("77"),
            (Some("77")).map(|s| sk(s)).as_ref(),
            None,
            Some(&key),
            true,
            "",
            aside,
            &alive,
            0,
        )
        .await;
    assert!(!turn.store_turn, "an aside is not stored");
    assert_eq!((turn.held, turn.used()), (None, None));
    assert!(turn.history.is_empty());

    // going back: held is what is left after the cut
    let back = "User: Question number 0?\n\nAssistant: Answer number 1.\n\nUser: Something else?";
    let turn = server
        .session_turn(
            "conn-1",
            Some("77"),
            (Some("77")).map(|s| sk(s)).as_ref(),
            None,
            Some(&key),
            true,
            "",
            back,
            &alive,
            0,
        )
        .await;
    assert_eq!((turn.held, turn.used()), (Some(2), Some(2)));
    assert_eq!(server.session_history_len(sk("77").as_str()).await, 2);

    // more than fits: the oldest are dropped in one run, and the counts say so
    let long: Vec<Message> = (0..60)
        .map(|i| Message {
            role: if i % 2 == 0 { "user" } else { "assistant" }.to_string(),
            content: format!(
                "Message {i}: the quick brown fox jumps over the lazy dog near the old stone bridge at dawn, again and again."
            ),
            timestamp: None,
        })
        .collect();
    {
        let mut store = server.session_store().write().await;
        store
            .create_session_with_id(sk("78").as_str().to_string(), Default::default())
            .await
            .unwrap();
        for m in &long {
            store.update_session(sk("78").as_str(), m.clone()).await.unwrap();
        }
    }
    let next = format!(
        "User: x\n\nAssistant: {}\n\nUser: And now?",
        long[59].content
    );
    let turn = server
        .session_turn(
            "conn-1",
            Some("78"),
            (Some("78")).map(|s| sk(s)).as_ref(),
            None,
            Some(&key),
            true,
            "",
            &next,
            &alive,
            0,
        )
        .await;
    let used = turn.used().unwrap();
    assert_eq!(turn.held, Some(60));
    assert!(used > 0 && used < 60, "trimmed: {used} of 60");
    assert_eq!(turn.history.len(), used);
    assert_eq!(
        turn.history[0].content,
        long[60 - used].content,
        "the used messages are the most recent ones, in one unbroken run"
    );
    assert_eq!(
        turn.history[0].role, "user",
        "the window starts at a user message"
    );
    // room kept for web search text shrinks the window further
    let reserved = server
        .session_turn(
            "conn-1",
            Some("78"),
            (Some("78")).map(|s| sk(s)).as_ref(),
            None,
            Some(&key),
            true,
            "",
            &next,
            &alive,
            600,
        )
        .await;
    assert!(
        reserved.used().unwrap() < used,
        "{} with a reserve vs {used} without",
        reserved.used().unwrap()
    );
    assert_eq!(
        server.session_history_len(sk("78").as_str()).await,
        60,
        "nothing is deleted by trimming"
    );
}

/// D24: with no model loaded the counts still tell the truth about the
/// last-10 rule the turn falls back to. Needs no model.
#[tokio::test]
async fn t20_without_an_engine_the_counts_state_the_last_ten_rule() {
    let key = [9u8; 32];
    let alive = Arc::new(AtomicBool::new(true));
    let server = ApiServer::new_for_test();
    {
        let mut store = server.session_store().write().await;
        store
            .create_session_with_id(sk("77").as_str().to_string(), Default::default())
            .await
            .unwrap();
        for m in history(30) {
            store.update_session(sk("77").as_str(), m).await.unwrap();
        }
    }
    let transcript = "User: old\n\nAssistant: Answer number 29.\n\nUser: And now?";
    let turn = server
        .session_turn(
            "conn-1",
            Some("77"),
            (Some("77")).map(|s| sk(s)).as_ref(),
            None,
            Some(&key),
            true,
            "",
            transcript,
            &alive,
            0,
        )
        .await;
    assert!(!turn.windowed && turn.owner.is_none());
    assert_eq!(turn.history.len(), 20, "the last 20 are handed over");
    assert_eq!(
        (turn.held, turn.used()),
        (Some(30), Some(10)),
        "and the prompt builder renders the last 10 of them"
    );
    assert_eq!(turn.latest, "User: And now?");
}

/// Plan D22j: a prompt that carries part of the stored conversation but is not its next turn (the UI's context
/// compaction) is answered on its own: no history, no owner, nothing cut, and the caller is told not to store it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs the GPU and models/tiny-vicuna-1b.q4_k_m.gguf"]
async fn t18_an_aside_gets_no_history_no_owner_and_is_not_stored() {
    let stored = history(8); // Q0 A1 Q2 A3 Q4 A5 Q6 A7
    let key = [9u8; 32];
    let alive = Arc::new(AtomicBool::new(true));
    let (reuse_on, id) = engine(true).await;
    let server = server_with(Arc::new(reuse_on), &id, &stored).await;
    // the older part of the chat (its first exchange) under an instruction
    let compaction = "Summarize the following conversation concisely. Output ONLY the summary.\n\nUser: Question number 0?\n\nAssistant: Answer number 1.";
    let (latest, window, owner, store_turn) = server
        .session_turn_inputs(
            "conn-1",
            Some("77"),
            (Some("77")).map(|s| sk(s)).as_ref(),
            None,
            Some(&key),
            true,
            "",
            compaction,
            &alive,
        )
        .await;
    assert_eq!(latest, compaction, "the whole prompt is the message");
    assert!(window.is_empty(), "no stored history is sent with it");
    assert!(
        owner.is_none(),
        "it neither uses nor keeps the session's context"
    );
    assert!(!store_turn, "and it is not stored");
    let kept = {
        let store = server.session_store().read().await;
        store
            .get_session(sk("77").as_str())
            .await
            .unwrap()
            .get_all_messages()
            .len()
    };
    assert_eq!(kept, 8, "the stored conversation is untouched");

    // the next real turn (summary + the recent six + a new message) is ordinary
    let next = "[Conversation summary]\nA summary.\n\n[Recent conversation]\n\nUser: Question number 2?\n\nAssistant: Answer number 3.\n\nUser: Question number 4?\n\nAssistant: Answer number 5.\n\nUser: Question number 6?\n\nAssistant: Answer number 7.\n\nUser: And now?";
    let (latest, window, owner, store_turn) = server
        .session_turn_inputs(
            "conn-1",
            Some("77"),
            (Some("77")).map(|s| sk(s)).as_ref(),
            None,
            Some(&key),
            true,
            "",
            next,
            &alive,
        )
        .await;
    assert_eq!(latest, "User: And now?");
    assert_eq!(window.len(), 8, "the node keeps its fuller history");
    assert!(owner.is_some() && store_turn);
}

/// SI1: the state key a session labelled `label` is filed under in these tests
/// (a number is that job's session; anything else names no job).
fn sk(label: &str) -> fabstir_llm_node::api::session_scope::StateKey {
    fabstir_llm_node::api::session_scope::StateKey::for_test(label.parse().ok(), "conn-1")
}
