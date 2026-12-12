// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! HC1 (8.68.0): history compaction through the production engine and the
//! real turn planner, with a small model. Plan:
//! docs/development/IMPLEMENTATION-SESSION-HISTORY-COMPACTION.md.
//!
//! Needs the GPU and models/tiny-vicuna-1b.q4_k_m.gguf, so the tests are
//! #[ignore]; run them one at a time:
//!
//!   timeout 1200 cargo test -j 4 --test hc1_compaction_gpu -- --ignored --test-threads=1
//!
//! tiny-vicuna is loaded with an 8,192 token window (the smallest compaction
//! works in), four times what it was trained on: what it writes is not
//! judged here, only that the mechanics hold. Summary quality is a hands-on
//! check on the real model (plan O1).

use fabstir_llm_node::api::history_compaction::{
    summary_reserve, CompactionSettings, HistorySummary,
};
use fabstir_llm_node::api::server::{ApiServer, TurnInputs};
use fabstir_llm_node::inference::engine::DEADLINE_ERROR;
use fabstir_llm_node::inference::{
    ChatTemplate, EngineConfig, InferenceRequest, LlmEngine, ModelConfig,
};
use fabstir_llm_node::job_processor::Message;
use fabstir_llm_node::utils::context::stable_history_start;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::{Duration, Instant};

const MODEL: &str = "tiny-vicuna-1b.q4_k_m.gguf";
const N_CTX: usize = 8192;
const SID: &str = "77";

fn model_path() -> PathBuf {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("models")
        .join(MODEL);
    assert!(path.exists(), "{} missing", path.display());
    path
}

async fn engine() -> (Arc<LlmEngine>, String) {
    std::env::set_var("MODEL_CHAT_TEMPLATE", "vicuna");
    let mut engine = LlmEngine::new(EngineConfig {
        models_directory: model_path().parent().unwrap().to_path_buf(),
        max_context_length: N_CTX,
        gpu_layers: 99,
        batch_size: 512,
        ..EngineConfig::default()
    })
    .await
    .unwrap();
    let model_id = engine
        .load_model(ModelConfig {
            model_path: model_path(),
            model_type: "gguf".into(),
            context_size: N_CTX,
            gpu_layers: 99,
            rope_freq_base: 10000.0,
            rope_freq_scale: 1.0,
            chat_template: Some(ChatTemplate::Vicuna),
            encrypted: false,
            mmproj: None,
        })
        .await
        .expect("model loads");
    (Arc::new(engine), model_id)
}

/// 80 stored messages of about 130 tokens each: well past the 7,168 token
/// budget of an 8,192 window, so the window starts far from message 0.
fn long_chat() -> Vec<Message> {
    let filler = "The harbour master logs each vessel, its tonnage and its berth before noon. ";
    (0..80)
        .map(|i| Message {
            role: if i % 2 == 0 { "user" } else { "assistant" }.to_string(),
            content: if i % 2 == 0 {
                format!("Question number {i}? {}", filler.repeat(7))
            } else {
                format!("Answer number {i}. {}", filler.repeat(7))
            },
            timestamp: None,
        })
        .collect()
}

async fn server(engine: Arc<LlmEngine>, model_id: &str, compaction: bool) -> ApiServer {
    let mut server = ApiServer::new_for_test();
    server.set_history_compaction_for_test(CompactionSettings {
        enabled: compaction,
        max_secs: 120,
        keep_attachments: false,
        ..CompactionSettings::default()
    });
    server.set_engine(engine).await;
    server.set_default_model_id(model_id.to_string()).await;
    {
        let mut store = server.session_store().write().await;
        store
            .create_session_with_id(sk(SID).as_str().to_string(), Default::default())
            .await
            .unwrap();
        for m in long_chat() {
            store.update_session(sk(SID).as_str(), m).await.unwrap();
        }
    }
    server
}

/// A turn of the chat as the Platformless UI sends it: the whole
/// conversation as a labelled transcript, then the new message.
fn transcript(latest: &str) -> String {
    let mut text = String::new();
    for m in long_chat() {
        let label = if m.role == "user" {
            "User"
        } else {
            "Assistant"
        };
        text.push_str(&format!("{label}: {}\n\n", m.content));
    }
    text.push_str(&format!("User: {latest}"));
    text
}

fn next_prompt() -> String {
    transcript("And now?")
}

async fn plan(
    server: &ApiServer,
    prompt: &str,
    reserve: usize,
    switch: Option<bool>,
) -> TurnInputs {
    let alive = Arc::new(AtomicBool::new(true));
    server
        .session_turn_planned(
            "conn-1",
            Some(SID),
            (Some(SID)).map(|s| sk(s)).as_ref(),
            None,
            Some(&[9u8; 32]),
            true,
            "",
            prompt,
            &alive,
            reserve,
            switch,
        )
        .await
}

async fn stored(server: &ApiServer) -> Option<HistorySummary> {
    let store = server.session_store().read().await;
    store.history_summary_state(sk(SID).as_str()).await.unwrap().1
}

/// Plan the turn and write its pending summary, as the WebSocket handler does.
async fn plan_and_write(
    server: &ApiServer,
    prompt: &str,
    reserve: usize,
    switch: Option<bool>,
) -> TurnInputs {
    let turn = plan(server, prompt, reserve, switch).await;
    match turn.pending_summary.clone() {
        Some(pending) => {
            let written = server.write_history_summary(pending).await;
            turn.with_written_summary(written)
        }
        None => turn,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs the GPU and models/tiny-vicuna-1b.q4_k_m.gguf"]
async fn h01_setting_off_and_switch_off_give_the_8_67_12_turn() {
    let (engine, id) = engine().await;
    let off = server(engine.clone(), &id, false).await;
    let on = server(engine.clone(), &id, true).await;
    let prompt = next_prompt();

    let base = plan(&off, &prompt, 0, None).await;
    assert!(base.pending_summary.is_none() && base.summary.is_none());
    assert_eq!(base.summarised, 0);
    assert_eq!(base.held, Some(80));
    let used_off = base.used().unwrap();
    assert!(
        used_off < 80,
        "the chat overflows the window: {used_off} of 80 used"
    );

    // a client cannot turn it on where the host has it off
    let asked = plan(&off, &prompt, 0, Some(true)).await;
    assert!(asked.pending_summary.is_none());
    assert_eq!(asked.used(), Some(used_off));

    // host on, switched off for the prompt: the same window, no reserve, nothing to write
    let switched = plan(&on, &prompt, 0, Some(false)).await;
    assert!(switched.pending_summary.is_none() && switched.summary.is_none());
    assert_eq!(
        switched.used(),
        Some(used_off),
        "no room is kept for a summary"
    );
    assert_eq!(
        switched.history.first().map(|m| m.content.clone()),
        base.history.first().map(|m| m.content.clone())
    );
    assert_eq!(stored(&on).await, None, "nothing was written or recorded");
    assert!(off.shutdown().await && on.shutdown().await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs the GPU and models/tiny-vicuna-1b.q4_k_m.gguf"]
async fn h02_a_step_writes_a_summary_once_and_later_turns_use_it() {
    let (engine, id) = engine().await;
    let server = server(engine.clone(), &id, true).await;
    let prompt = next_prompt();

    // planning writes nothing and is quick
    let before = engine.get_metrics().await.total_inferences;
    let planned = plan(&server, &prompt, 0, None).await;
    assert_eq!(engine.get_metrics().await.total_inferences, before);
    let pending = planned.pending_summary.clone().expect("a summary to write");
    let used = planned.used().unwrap();
    assert_eq!(
        pending.to + used,
        80,
        "the summary covers exactly what is out of the window"
    );
    assert_eq!(pending.job.messages.len(), pending.to);
    assert!(pending.job.previous.is_none() && pending.base.is_none());
    assert_eq!(planned.summarised, 0, "not counted before it exists");
    // the handler's next step: write it
    let text = server
        .write_history_summary(pending.clone())
        .await
        .expect("the summary is written");
    assert!(!text.trim().is_empty());
    assert!(
        engine.get_metrics().await.total_inferences > before,
        "the engine wrote it"
    );
    assert_eq!(
        stored(&server).await,
        Some(HistorySummary::written(pending.to, text.clone()))
    );
    let turn = planned.with_written_summary(Some(text.clone()));
    assert_eq!(turn.summarised + turn.used().unwrap(), turn.held.unwrap());

    // the next turn of the same window: the stored summary, nothing to write
    let after_write = engine.get_metrics().await.total_inferences;
    let again = plan(&server, &prompt, 0, None).await;
    assert!(again.pending_summary.is_none());
    assert_eq!(again.summary.as_deref(), Some(text.as_str()));
    assert_eq!(again.summarised, pending.to);
    assert_eq!(again.used(), Some(used));
    assert_eq!(engine.get_metrics().await.total_inferences, after_write);

    // switched off for a turn, then on again: the stored summary is still there
    let off = plan(&server, &prompt, 0, Some(false)).await;
    assert!(off.summary.is_none() && off.pending_summary.is_none());
    assert_eq!(off.summarised, 0);
    let on = plan(&server, &prompt, 0, None).await;
    assert_eq!(on.summary.as_deref(), Some(text.as_str()));
    assert!(on.pending_summary.is_none());
    assert_eq!(engine.get_metrics().await.total_inferences, after_write);
    assert!(server.shutdown().await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs the GPU and models/tiny-vicuna-1b.q4_k_m.gguf"]
async fn h03_a_larger_reserve_on_one_turn_does_not_rewrite() {
    let (engine, id) = engine().await;
    let server = server(engine.clone(), &id, true).await;
    let prompt = next_prompt();

    // a web search turn keeps 4,096 more tokens free: its window starts later
    let searched = plan_and_write(&server, &prompt, 4096, None).await;
    let covers = searched.summarised;
    assert!(covers > 0, "the summary was written");
    let plain_start = 80 - plan(&server, &prompt, 0, Some(false)).await.used().unwrap();
    assert!(
        covers > plain_start,
        "the search turn's window starts later: {covers} > {plain_start}"
    );

    // the next turn has no search: its own window would start earlier, but
    // the stored summary covers more, so it is used as it is
    let written = engine.get_metrics().await.total_inferences;
    let next = plan(&server, &prompt, 0, None).await;
    assert!(next.pending_summary.is_none(), "nothing is rewritten");
    assert_eq!(next.summarised, covers);
    assert_eq!(
        next.used(),
        Some(80 - covers),
        "rendered from where the summary ends"
    );
    assert_eq!(next.history[0].role, "user");
    assert_eq!(engine.get_metrics().await.total_inferences, written);
    assert!(server.shutdown().await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs the GPU and models/tiny-vicuna-1b.q4_k_m.gguf"]
async fn h04_going_back_before_the_summary_gives_the_real_messages() {
    let (engine, id) = engine().await;
    let server = server(engine.clone(), &id, true).await;
    let turn = plan_and_write(&server, &next_prompt(), 0, None).await;
    assert!(turn.summarised > 4);

    // the client edits its third message: the transcript ends after reply 3
    let chat = long_chat();
    let back = format!(
        "User: {}\n\nAssistant: {}\n\nUser: {}\n\nAssistant: {}\n\nUser: A different question?",
        chat[0].content, chat[1].content, chat[2].content, chat[3].content
    );
    let after = plan(&server, &back, 0, None).await;
    assert_eq!(
        after.held,
        Some(4),
        "the stored conversation was cut to what the client holds"
    );
    assert_eq!(after.used(), Some(4), "it fits whole");
    assert!(after.summary.is_none() && after.pending_summary.is_none());
    assert_eq!(after.summarised, 0);
    assert_eq!(
        stored(&server).await,
        None,
        "a summary of removed messages is gone"
    );
    assert!(server.shutdown().await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs the GPU and models/tiny-vicuna-1b.q4_k_m.gguf"]
async fn h05_a_summary_written_during_a_cut_is_not_stored() {
    let (engine, id) = engine().await;
    let server = server(engine.clone(), &id, true).await;
    let planned = plan(&server, &next_prompt(), 0, None).await;
    let pending = planned.pending_summary.clone().unwrap();
    // another connection cuts the conversation while the summary is written
    server
        .session_store()
        .read()
        .await
        .truncate_session_history(sk(SID).as_str(), 10)
        .await;
    let text = server.write_history_summary(pending).await;
    assert!(text.is_some(), "this turn still uses what it read");
    assert_eq!(
        stored(&server).await,
        None,
        "but it is not stored against other messages"
    );
    assert!(server.shutdown().await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs the GPU and models/tiny-vicuna-1b.q4_k_m.gguf"]
async fn h06_a_time_limit_already_passed_records_a_failure_and_is_not_retried() {
    let (engine, id) = engine().await;
    let server = server(engine.clone(), &id, true).await;
    let prompt = next_prompt();
    let planned = plan(&server, &prompt, 0, None).await;
    let mut pending = planned.pending_summary.clone().unwrap();
    pending.job.deadline = Instant::now() - Duration::from_secs(1);
    let began = Instant::now();
    assert_eq!(server.write_history_summary(pending.clone()).await, None);
    assert!(
        began.elapsed() < Duration::from_secs(5),
        "it gave up at once"
    );
    assert_eq!(
        stored(&server).await,
        Some(HistorySummary::failed(None, pending.to)),
        "the failure is recorded"
    );
    let turn = planned.with_written_summary(None);
    assert_eq!(turn.summarised, 0);
    assert!(turn.summary.is_none());

    // the same window again: no second attempt, the turn runs as in 8.67.12
    let again = plan(&server, &prompt, 0, None).await;
    assert!(
        again.pending_summary.is_none(),
        "not tried again until the window moves on"
    );
    assert!(again.summary.is_none());
    assert_eq!(again.used(), turn.used());
    assert!(server.shutdown().await);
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs the GPU and models/tiny-vicuna-1b.q4_k_m.gguf"]
async fn h07_the_engine_deadline_stops_a_request_and_none_changes_nothing() {
    let (engine, id) = engine().await;
    let long = "The harbour master logs each vessel before noon. ".repeat(500);

    // past: refused before any work
    let began = Instant::now();
    let e = engine.clone();
    let req = request(&id, &long, 64);
    let past = tokio::task::spawn_blocking(move || {
        tokio::runtime::Handle::current()
            .block_on(e.run_inference_until(req, Instant::now() - Duration::from_millis(1)))
    })
    .await
    .unwrap();
    let error = past.expect_err("a passed deadline is an error").to_string();
    assert!(error.contains(DEADLINE_ERROR), "{error}");
    assert!(began.elapsed() < Duration::from_secs(3));

    // counting gives up the same way only when it must wait: with the mutex
    // free it answers
    let counts = engine
        .count_tokens_many_until(
            &id,
            &["one two three"],
            Instant::now() + Duration::from_secs(5),
        )
        .unwrap();
    assert_eq!(
        counts,
        engine.count_tokens_many(&id, &["one two three"]).unwrap()
    );

    // a generous deadline gives the reply the plain path gives
    let short = "USER: Name one colour.\nASSISTANT:";
    let plain = engine
        .run_inference_for_session(request(&id, short, 12), None, None)
        .await
        .unwrap();
    let e = engine.clone();
    let req = request(&id, short, 12);
    let bounded = tokio::task::spawn_blocking(move || {
        tokio::runtime::Handle::current()
            .block_on(e.run_inference_until(req, Instant::now() + Duration::from_secs(120)))
    })
    .await
    .unwrap()
    .unwrap();
    assert_eq!(bounded.text, plain.text);
    assert_eq!(bounded.tokens_generated, plain.tokens_generated);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs the GPU and models/tiny-vicuna-1b.q4_k_m.gguf"]
async fn h08_room_for_the_summary_is_kept_when_the_window_is_chosen() {
    let (engine, id) = engine().await;
    let server = server(engine.clone(), &id, true).await;
    let chat = long_chat();
    let texts: Vec<&str> = chat.iter().map(|m| m.content.as_str()).collect();
    let counts = engine.count_tokens_many(&id, &texts).unwrap();
    let sized: Vec<(bool, usize)> = chat
        .iter()
        .zip(&counts)
        .map(|(m, c)| (m.role == "user", *c))
        .collect();
    // a new message of a size at which the reserve moves the window start
    let mut found = None;
    for words in (0..6000).step_by(8) {
        let latest = format!("And now? {}", "pad ".repeat(words))
            .trim_end()
            .to_string();
        // the node keeps the transcript's label on the message it extracts
        let extracted = format!("User: {latest}");
        let n = engine
            .count_tokens_many(&id, &[extracted.as_str()])
            .unwrap()[0];
        let off = stable_history_start(&sized, n, N_CTX);
        let on = stable_history_start(&sized, n + summary_reserve(N_CTX), N_CTX);
        if on != off {
            found = Some((latest, off, on));
            break;
        }
    }
    let (latest, off, on) = found.expect("a message size at which the reserve matters");
    assert!(on > off);
    let prompt = transcript(&latest);
    let with = plan(&server, &prompt, 0, None).await;
    assert_eq!(with.latest, format!("User: {latest}"));
    assert_eq!(with.pending_summary.as_ref().map(|p| p.to), Some(on));
    assert_eq!(
        with.used(),
        Some(80 - on),
        "chosen with the summary's room kept free"
    );
    let without = plan(&server, &prompt, 0, Some(false)).await;
    assert_eq!(
        without.used(),
        Some(80 - off),
        "switched off: 8.67.12's window"
    );
    assert!(server.shutdown().await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs the GPU and models/tiny-vicuna-1b.q4_k_m.gguf"]
async fn h09_no_summary_is_planned_for_a_turn_that_cannot_run() {
    let (engine, id) = engine().await;
    let server = server(engine.clone(), &id, true).await;
    // a new message larger than the window: the turn ends in TOKEN_LIMIT_EXCEEDED
    let huge = format!("And now? {}", "pad ".repeat(9000));
    let turn = plan(&server, &transcript(&huge), 0, None).await;
    assert!(
        turn.pending_summary.is_none(),
        "no work for a turn that cannot run"
    );
    assert!(turn.summary.is_none());
    assert_eq!(stored(&server).await, None);
    assert!(server.shutdown().await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs the GPU and models/tiny-vicuna-1b.q4_k_m.gguf"]
async fn h10_a_request_waiting_for_a_busy_engine_gives_up_at_its_deadline() {
    let (engine, id) = engine().await;
    // another session's reply holds the models mutex: a long prompt, then
    // as many tokens as the window has room for
    let long = "The harbour master logs each vessel before noon. ".repeat(500);
    let busy = {
        let engine = engine.clone();
        let req = request(&id, &long, 4000);
        tokio::task::spawn_blocking(move || {
            tokio::runtime::Handle::current()
                .block_on(engine.run_inference_for_session(req, None, None))
        })
    };
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert!(!busy.is_finished(), "the other reply is still running");

    // counting for a summary must not wait it out
    let began = Instant::now();
    let e = engine.clone();
    let model = id.clone();
    let counted = tokio::task::spawn_blocking(move || {
        e.count_tokens_many_until(
            &model,
            &["one two"],
            Instant::now() + Duration::from_millis(200),
        )
    })
    .await
    .unwrap();
    let error = counted.expect_err("the mutex is held").to_string();
    assert!(error.contains(DEADLINE_ERROR), "{error}");
    assert!(
        began.elapsed() < Duration::from_secs(2),
        "{:?}",
        began.elapsed()
    );

    // nor must the summary request itself
    let began = Instant::now();
    let e = engine.clone();
    let req = request(&id, "USER: hello\nASSISTANT:", 8);
    let waited = tokio::task::spawn_blocking(move || {
        tokio::runtime::Handle::current()
            .block_on(e.run_inference_until(req, Instant::now() + Duration::from_millis(200)))
    })
    .await
    .unwrap();
    assert!(waited
        .expect_err("the mutex is held")
        .to_string()
        .contains(DEADLINE_ERROR));
    assert!(began.elapsed() < Duration::from_secs(2));
    assert!(
        !busy.is_finished(),
        "the busy reply outlasted both: the waits were real"
    );
    let _ = busy.await;
}

/// SI1: the state key a session labelled `label` is filed under in these tests
/// (a number is that job's session; anything else names no job).
fn sk(label: &str) -> fabstir_llm_node::api::session_scope::StateKey {
    fabstir_llm_node::api::session_scope::StateKey::for_test(label.parse().ok(), "conn-1")
}
