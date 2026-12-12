// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! KA1 (8.78.0): attachments kept through summarising, through the real turn
//! planner and the production engine, with a small model. Plan:
//! docs/development/IMPLEMENTATION-KEPT-ATTACHMENTS.md, section 7.
//!
//! Needs the GPU and models/tiny-vicuna-1b.q4_k_m.gguf, so the tests are
//! #[ignore]; run them one at a time, beside nothing else on the card:
//!
//!   timeout 1200 cargo test -j 4 --test ka1_kept_gpu -- --ignored --test-threads=1
//!
//! tiny-vicuna is loaded with an 8,192 token window, under keeping's 65,536
//! minimum: the tests lower the minimum through the test setter. What the
//! model writes is not judged here, only the mechanics. Each test names the
//! mutation that must turn it red.

#[path = "ka1/gpu_chat.rs"]
mod gpu_chat;
#[path = "nv1/support.rs"]
#[allow(dead_code)]
mod nv1_support;
#[path = "ka1/support.rs"]
#[allow(dead_code)]
mod support;

use fabstir_llm_node::api::history_attachments::{KeptReport, KeptTurn};
use fabstir_llm_node::api::history_compaction::{
    context_with_front, summary_reserve, CompactionSettings, HistorySummary,
};
use fabstir_llm_node::api::server::{ApiServer, TurnInputs};
use fabstir_llm_node::inference::{ChatTemplate, EngineConfig, LlmEngine, ModelConfig};
use fabstir_llm_node::job_processor::Message;
use fabstir_llm_node::utils::context::{build_prompt_with_history_window, stable_history_start};
use gpu_chat::*;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::{Duration, Instant};

const MODEL: &str = "tiny-vicuna-1b.q4_k_m.gguf";
const N_CTX: usize = 8192;
const QUESTION: &str = "Which file names a berth?";

fn sk(label: &str) -> fabstir_llm_node::api::session_scope::StateKey {
    fabstir_llm_node::api::session_scope::StateKey::for_test(label.parse().ok(), "conn-1")
}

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
    let id = engine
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
    (Arc::new(engine), id)
}

/// How a test server is set up.
#[derive(Clone, Copy)]
struct Setup {
    compaction: bool,
    keep: bool,
    /// Lower keeping's minimum to the small model's window.
    lowered: bool,
    max_secs: u64,
}

const KEEPING: Setup = Setup {
    compaction: true,
    keep: true,
    lowered: true,
    max_secs: 120,
};

async fn server(engine: Arc<LlmEngine>, id: &str, setup: Setup, chat: &[Message]) -> ApiServer {
    let mut server = ApiServer::new_for_test();
    let mut settings = CompactionSettings {
        enabled: setup.compaction,
        max_secs: setup.max_secs,
        keep_attachments: setup.keep,
        ..CompactionSettings::default()
    };
    if setup.lowered {
        settings.keep_min_context = N_CTX;
    }
    server.set_history_compaction_for_test(settings);
    server.set_engine(engine).await;
    server.set_default_model_id(id.to_string()).await;
    let store = server.session_store();
    let mut store = store.write().await;
    store
        .create_session_with_id(sk(SID).as_str().to_string(), Default::default())
        .await
        .unwrap();
    for m in chat {
        store
            .update_session(sk(SID).as_str(), m.clone())
            .await
            .unwrap();
    }
    drop(store);
    server
}

async fn plan_prompt(server: &ApiServer, prompt: &str, switch: Option<bool>) -> TurnInputs {
    let alive = Arc::new(AtomicBool::new(true));
    server
        .session_turn_planned(
            "conn-1",
            Some(SID),
            Some(&sk(SID)),
            None,
            Some(&[9u8; 32]),
            true,
            "",
            prompt,
            &alive,
            0,
            switch,
        )
        .await
}

async fn plan(server: &ApiServer, switch: Option<bool>) -> TurnInputs {
    plan_prompt(server, &transcript(&long_chat(), QUESTION), switch).await
}

/// Plan the turn and write its pending summary, as the handler does.
async fn plan_and_write(server: &ApiServer, prompt: &str) -> TurnInputs {
    let turn = plan_prompt(server, prompt, None).await;
    match turn.pending_summary.clone() {
        Some(pending) => {
            let written = server.write_history_summary(pending).await;
            turn.with_written_summary(written)
        }
        None => turn,
    }
}

/// The prompt the handler builds for a planned turn (the new message's image
/// markers put in as the handler does, `render_latest`).
fn render(t: &TurnInputs) -> String {
    let latest = fabstir_llm_node::api::native_turn::render_latest(
        &t.latest,
        t.native.as_ref().map_or(0, |n| n.prompt.latest_images),
    );
    build_prompt_with_history_window(
        &context_with_front(
            &t.history,
            t.summary.as_deref(),
            t.kept.as_ref().and_then(|k| k.block.as_deref()),
        ),
        &latest,
        None,
    )
}

/// The k01 fixture form: the planner's numbers, then the prompt.
fn fixture_text(t: &TurnInputs) -> String {
    format!(
        "held={:?} used={:?} summarised={} pending_to={:?}\n{}",
        t.held,
        t.used(),
        t.summarised,
        t.pending_summary.as_ref().map(|p| p.to),
        render(t)
    )
}

fn assert_8_77_0(name: &str, t: &TurnInputs) {
    assert!(t.kept.is_none(), "{name}: keeping did not apply, no arrays");
    support::check_fixture("k01", name, fixture_text(t).as_bytes()).unwrap();
}

async fn store_summary(server: &ApiServer, to: usize) {
    let store = server.session_store();
    let store = store.read().await;
    let epoch = store
        .history_summary_state(sk(SID).as_str())
        .await
        .unwrap()
        .0;
    assert!(
        store
            .set_history_summary(
                sk(SID).as_str(),
                epoch,
                HistorySummary::written(to, FIXED_SUMMARY.to_string())
            )
            .await
    );
}

/// Mutation: the switch ignored (a switched-off turn after a kept turn
/// still gets the block).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs the GPU and models/tiny-vicuna-1b.q4_k_m.gguf"]
async fn k01_setting_off_kill_switch_off_and_prompt_switch_off_give_8_77_0s_prompt() {
    let (engine, id) = engine().await;
    let chat = long_chat();
    let off = server(
        engine.clone(),
        &id,
        Setup {
            compaction: false,
            ..KEEPING
        },
        &chat,
    )
    .await;
    assert_8_77_0("setting_off", &plan(&off, None).await);

    let killed = server(
        engine.clone(),
        &id,
        Setup {
            keep: false,
            ..KEEPING
        },
        &chat,
    )
    .await;
    let pending = plan(&killed, None).await;
    assert_8_77_0("on_pending_not_written", &pending);
    assert_8_77_0("on_switch_off", &plan(&killed, Some(false)).await);
    store_summary(&killed, pending.pending_summary.as_ref().unwrap().to).await;
    assert_8_77_0("on_stored_summary", &plan(&killed, None).await);

    // the default minimum: a server that did not lower it keeps nothing here
    let unlowered = server(
        engine.clone(),
        &id,
        Setup {
            lowered: false,
            ..KEEPING
        },
        &chat,
    )
    .await;
    assert_8_77_0("on_pending_not_written", &plan(&unlowered, None).await);

    let keeping = server(engine.clone(), &id, KEEPING, &chat).await;
    let kept = plan(&keeping, None).await;
    assert!(
        kept.kept.as_ref().is_some_and(|k| k.block.is_some()),
        "keeping applies"
    );
    assert_8_77_0("on_switch_off", &plan(&keeping, Some(false)).await);
    store_summary(&keeping, pending.pending_summary.as_ref().unwrap().to).await;
    assert!(plan(&keeping, None).await.kept.is_some());
    assert_8_77_0(
        "on_stored_summary_switch_off",
        &plan(&keeping, Some(false)).await,
    );
    for s in [off, killed, unlowered, keeping] {
        assert!(s.shutdown().await);
    }
}

fn count(haystack: &str, needle: &str) -> usize {
    haystack.matches(needle).count()
}

/// Mutation: the kept block not rendered.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs the GPU and models/tiny-vicuna-1b.q4_k_m.gguf"]
async fn k02_past_the_step_the_prompt_holds_the_summary_the_documents_then_the_window() {
    let (engine, id) = engine().await;
    let server = server(engine.clone(), &id, KEEPING, &long_chat()).await;
    let turn = plan_and_write(&server, &transcript(&long_chat(), QUESTION)).await;
    let summary = turn.summary.clone().expect("the summary was written");
    assert!(
        turn.summarised > 2,
        "both documents' messages are summarised"
    );
    let kept = turn.kept.clone().expect("keeping applied");
    assert_eq!(kept.report.documents_kept, [[0, 0], [2, 0]]);
    assert!(kept.report.documents_dropped.is_empty());
    let prompt = render(&turn);
    for doc in [document("pilots.txt", 12), document("berths.csv", 12)] {
        assert_eq!(count(&prompt, &doc), 1, "each document word for word, once");
    }
    let s = prompt.find(summary.trim()).unwrap();
    let d = prompt.find("=== FILE: pilots.txt ===").unwrap();
    let w = prompt.find(&turn.history[0].content).unwrap();
    assert!(
        s < d && d < w,
        "summary, then the documents, then the window"
    );
    assert!(server.shutdown().await);
}

/// The common prefix of two prompts, in bytes.
fn shared_prefix(a: &str, b: &str) -> usize {
    a.bytes().zip(b.bytes()).take_while(|(x, y)| x == y).count()
}

/// Mutation: the kept block rebuilt in another order on the next turn.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs the GPU and models/tiny-vicuna-1b.q4_k_m.gguf"]
async fn k03_consecutive_prompts_between_steps_extend_one_another() {
    let (engine, id) = engine().await;
    let mut chat = long_chat();
    let server = server(engine.clone(), &id, KEEPING, &chat).await;
    let first = plan_and_write(&server, &transcript(&chat, QUESTION)).await;
    let mut previous = render(&first);
    let start = first.summarised;
    let mut asked = QUESTION.to_string();
    // what the handler stores for a turn is the planner's new message
    let mut latest = first.latest.clone();
    for k in 0..3 {
        // the turn just asked is stored with its reply, as the handler does
        let reply = format!("Reply {k}.");
        let stored_question = latest.clone();
        {
            let store = server.session_store();
            let mut store = store.write().await;
            for m in [
                ("user", stored_question.as_str()),
                ("assistant", reply.as_str()),
            ] {
                store
                    .update_session(
                        sk(SID).as_str(),
                        Message {
                            role: m.0.to_string(),
                            content: m.1.to_string(),
                            timestamp: None,
                        },
                    )
                    .await
                    .unwrap();
            }
        }
        chat.push(Message {
            role: "user".into(),
            content: stored_question.clone(),
            timestamp: None,
        });
        chat.push(Message {
            role: "assistant".into(),
            content: reply.clone(),
            timestamp: None,
        });
        let previous_latest = previous.rfind(asked.as_str()).unwrap() + asked.len();
        asked = format!("Follow-up {k}?");
        let next = plan_and_write(&server, &transcript(&chat, &asked)).await;
        assert_eq!(next.summarised, start, "no step between these turns");
        assert!(next.pending_summary.is_none());
        latest = next.latest.clone();
        let prompt = render(&next);
        // everything up to the end of the previous turn's new message is shared
        assert!(
            shared_prefix(&previous, &prompt) > previous_latest,
            "turn {k}: the front of the prompt moved"
        );
        previous = prompt;
    }
    assert!(server.shutdown().await);
}

/// Mutation: the kept block tied to the summary (none when it failed).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs the GPU and models/tiny-vicuna-1b.q4_k_m.gguf"]
async fn k04_a_summary_that_fails_its_time_limit_still_leaves_the_documents_kept() {
    let (engine, id) = engine().await;
    let server = server(engine.clone(), &id, KEEPING, &long_chat()).await;
    let planned = plan(&server, None).await;
    let mut pending = planned.pending_summary.clone().expect("a step");
    pending.job.deadline = Instant::now() - Duration::from_secs(1);
    assert_eq!(server.write_history_summary(pending).await, None);
    let turn = planned.with_written_summary(None);
    assert!(turn.summary.is_none());
    let prompt = render(&turn);
    assert_eq!(count(&prompt, &document("pilots.txt", 12)), 1);
    assert_eq!(count(&prompt, &document("berths.csv", 12)), 1);
    assert_eq!(turn.kept.unwrap().report.documents_kept, [[0, 0], [2, 0]]);
    assert!(server.shutdown().await);
}

/// The long chat with the first document sent again in message 4.
fn chat_with_repeat() -> Vec<Message> {
    let mut chat = long_chat();
    chat[4].content = format!(
        "User: {}\nUser question: again {}",
        document("pilots.txt", 12),
        FILLER
    );
    chat
}

/// Mutation: blocks not compared (each copy its own document).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs the GPU and models/tiny-vicuna-1b.q4_k_m.gguf"]
async fn k05_two_copies_in_the_summarised_part_give_one_in_the_prompt_and_two_kept_entries() {
    let (engine, id) = engine().await;
    let chat = chat_with_repeat();
    let server = server(engine.clone(), &id, KEEPING, &chat).await;
    let turn = plan_prompt(&server, &transcript(&chat, QUESTION), None).await;
    assert!(turn.pending_summary.as_ref().unwrap().to > 4);
    let prompt = render(&turn);
    assert_eq!(count(&prompt, &document("pilots.txt", 12)), 1);
    assert_eq!(
        turn.kept.unwrap().report.documents_kept,
        [[0, 0], [2, 0], [4, 0]]
    );
    assert!(server.shutdown().await);
}

/// Lines a document needs to be about 40% of the cap (5,376 of an 8,192
/// window), counted with the model's own tokenizer: two fit, three do not.
fn lines_for_two_fifths_of_the_cap(engine: &LlmEngine, id: &str) -> usize {
    let counts = engine
        .count_tokens_many(id, &[document("berths.csv", 100).as_str()])
        .unwrap();
    let cap = (N_CTX - N_CTX / 8) * 3 / 4;
    (cap * 2 / 5) * 100 / counts[0]
}

/// Three documents of `lines` lines each in messages 0, 2 and 4.
fn chat_past_the_cap(lines: usize) -> Vec<Message> {
    let mut chat = long_chat();
    chat[0].content = format!("{}\nUser question: zero", document("pilots.txt", lines));
    chat[2].content = format!(
        "User: {}\nUser question: two",
        document("berths.csv", lines)
    );
    chat[4].content = format!("User: {}\nUser question: four", document("tides.md", lines));
    chat
}

/// Mutation: the cap ignored.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs the GPU and models/tiny-vicuna-1b.q4_k_m.gguf"]
async fn k06_past_the_cap_the_oldest_is_dropped_named_listed_and_summarised_in_full() {
    let (engine, id) = engine().await;
    let lines = lines_for_two_fifths_of_the_cap(&engine, &id);
    let chat = chat_past_the_cap(lines);
    let server = server(engine.clone(), &id, KEEPING, &chat).await;
    let turn = plan_prompt(&server, &transcript(&chat, QUESTION), None).await;
    let kept = turn.kept.clone().expect("keeping applied");
    assert_eq!(kept.report.documents_dropped, [[0, 0]]);
    assert_eq!(kept.report.documents_kept, [[2, 0], [4, 0]]);
    let prompt = render(&turn);
    assert_eq!(count(&prompt, "=== FILE: pilots.txt ==="), 0);
    assert_eq!(count(&prompt, &document("berths.csv", lines)), 1);
    assert_eq!(count(&prompt, &document("tides.md", lines)), 1);
    assert!(prompt.contains("no longer in view") && prompt.contains("\"pilots.txt\""));
    let job = &turn.pending_summary.as_ref().expect("a step").job;
    assert!(job.stand_ins);
    assert!(
        job.messages[0]
            .content
            .contains(&document("pilots.txt", lines)),
        "dropped: in full"
    );
    assert!(job.messages[2]
        .content
        .contains("[Attached document \"berths.csv\"]"));
    assert!(!job.messages[2].content.contains("=== FILE: berths.csv ==="));
    assert!(server.shutdown().await);
}

/// Mutation: a kept block from a stored summary after going back.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs the GPU and models/tiny-vicuna-1b.q4_k_m.gguf"]
async fn k07_going_back_to_before_the_step_gives_the_real_messages_and_no_kept_block() {
    let (engine, id) = engine().await;
    let chat = long_chat();
    let server = server(engine.clone(), &id, KEEPING, &chat).await;
    let step = plan_and_write(&server, &transcript(&chat, QUESTION)).await;
    assert!(step.summarised > 4);
    let back = plan_prompt(
        &server,
        &transcript(&chat[..4], "A different question?"),
        None,
    )
    .await;
    assert_eq!(back.held, Some(4));
    assert_eq!(back.used(), Some(4));
    assert!(back.summary.is_none());
    let kept = back
        .kept
        .clone()
        .expect("keeping applies, nothing before the window");
    assert_eq!(
        kept,
        KeptTurn {
            block: None,
            report: KeptReport::default(),
            tokens: 0
        }
    );
    assert_eq!(
        count(&render(&back), "=== FILE: pilots.txt ==="),
        1,
        "in its own message"
    );
    assert!(server.shutdown().await);
}

/// Mutation: the new message not surveyed (the document twice in the prompt).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs the GPU and models/tiny-vicuna-1b.q4_k_m.gguf"]
async fn k08_a_kept_document_sent_again_sits_once_in_the_new_message() {
    let (engine, id) = engine().await;
    let chat = long_chat();
    let server = server(engine.clone(), &id, KEEPING, &chat).await;
    let again = format!("{}\nUser question: look again", document("pilots.txt", 12));
    let turn = plan_prompt(&server, &transcript(&chat, &again), None).await;
    let prompt = render(&turn);
    assert_eq!(count(&prompt, &document("pilots.txt", 12)), 1);
    assert_eq!(count(&prompt, &document("berths.csv", 12)), 1);
    let kept = turn.kept.unwrap();
    assert!(
        !kept.block.unwrap().contains("pilots.txt"),
        "it is in the new message"
    );
    assert_eq!(kept.report.documents_kept, [[0, 0], [2, 0]]);
    assert!(server.shutdown().await);
}

/// A chat without documents whose window start depends on 160 tokens:
/// found by counting with the model's tokenizer; whole turns only, so the
/// chat ends with a reply as a stored chat does (the new message counted
/// with and without its label, so either extraction gives the boundary).
async fn chat_at_the_label_boundary(engine: &LlmEngine, id: &str) -> Vec<Message> {
    let reserve = summary_reserve(N_CTX);
    for extra in 0..60 {
        let chat: Vec<Message> = (0..80 + 2 * extra)
            .map(|i| Message {
                role: if i % 2 == 0 { "user" } else { "assistant" }.to_string(),
                content: match i {
                    0 => format!("Line 0: {}", FILLER.repeat(7)),
                    i if i % 2 == 0 => format!("User: Line {i}: {}", FILLER.repeat(7)),
                    _ => format!("Line {i}: {}", FILLER.repeat(7)),
                },
                timestamp: None,
            })
            .collect();
        let mut texts: Vec<&str> = chat.iter().map(|m| m.content.as_str()).collect();
        texts.push("And now?");
        texts.push("User: And now?");
        let counts = engine.count_tokens_many(id, &texts).unwrap();
        let costs: Vec<(bool, usize)> = chat
            .iter()
            .zip(&counts)
            .map(|(m, c)| (m.role == "user", *c))
            .collect();
        let differs = |n: usize| {
            stable_history_start(&costs, n + reserve, N_CTX)
                != stable_history_start(&costs, n + reserve + 160, N_CTX)
        };
        if differs(counts[chat.len()]) && differs(counts[chat.len() + 1]) {
            return chat;
        }
    }
    panic!("no chat found at the boundary");
}

/// Mutation: the keeping path taken for a chat without attachments.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs the GPU and models/tiny-vicuna-1b.q4_k_m.gguf"]
async fn k09_a_chat_without_attachments_plans_as_8_77_0_and_reports_four_empty_arrays() {
    let (engine, id) = engine().await;
    let chat = chat_at_the_label_boundary(&engine, &id).await;
    let on = server(engine.clone(), &id, KEEPING, &chat).await;
    let off = server(
        engine.clone(),
        &id,
        Setup {
            keep: false,
            ..KEEPING
        },
        &chat,
    )
    .await;
    let prompt = transcript(&chat, "And now?");
    let a = plan_prompt(&on, &prompt, None).await;
    let b = plan_prompt(&off, &prompt, None).await;
    assert_eq!(a.held, b.held);
    assert_eq!(a.used(), b.used(), "the same window");
    assert_eq!(
        a.pending_summary.as_ref().map(|p| p.to),
        b.pending_summary.as_ref().map(|p| p.to)
    );
    assert_eq!(render(&a), render(&b));
    assert_eq!(a.kept, Some(KeptTurn::default()), "four empty arrays");
    assert!(b.kept.is_none());
    assert!(on.shutdown().await && off.shutdown().await);
}

/// Mutation: the feasibility check removed (or read on the stand-in form).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs the GPU and models/tiny-vicuna-1b.q4_k_m.gguf"]
async fn k13_a_new_message_that_cannot_fit_is_planned_by_todays_rule() {
    let (engine, id) = engine().await;
    let chat = long_chat();
    let server = server(engine.clone(), &id, KEEPING, &chat).await;
    let huge = format!(
        "{}\nUser question: all of it",
        document("manifest.txt", 600)
    );
    let turn = plan_prompt(&server, &transcript(&chat, &huge), None).await;
    assert!(turn.kept.is_none(), "no kept block and no arrays");
    assert!(
        turn.pending_summary.is_none(),
        "no summary is written for it"
    );
    assert!(server.shutdown().await);
}

// ---- KA1.4: images (plan D10, D11) ----

use fabstir_llm_node::api::native_turn::check_prompt_images;
use fabstir_llm_node::api::native_vision::{HeldImage, HostImageBytes};

/// One image's pixel bytes in these tests (32 x 32 RGB).
const IMAGE_BYTES: usize = 32 * 32 * 3;

fn image(host: &HostImageBytes, tokens: usize) -> HeldImage {
    nv1_support::held(host, 32, 32, tokens)
}

/// The long chat stored with `images` on the given user messages; the
/// chat's image budget is `max_images` images.
async fn image_server(
    engine: Arc<LlmEngine>,
    id: &str,
    images: Vec<(usize, Vec<HeldImage>)>,
    max_images: usize,
) -> ApiServer {
    let mut server = ApiServer::new_for_test();
    server.set_history_compaction_for_test(CompactionSettings {
        enabled: true,
        max_secs: 120,
        keep_attachments: true,
        keep_min_context: N_CTX,
    });
    server.set_native_image_limits_for_test(max_images * IMAGE_BYTES, 1 << 30, 1 << 30);
    server.set_engine(engine).await;
    server.set_default_model_id(id.to_string()).await;
    let chat = long_chat();
    let mut images: std::collections::BTreeMap<usize, Vec<HeldImage>> =
        images.into_iter().collect();
    let store = server.session_store();
    let mut store = store.write().await;
    store
        .create_session_with_id(sk(SID).as_str().to_string(), Default::default())
        .await
        .unwrap();
    for pair in chat.chunks(2) {
        let i = store
            .get_session(sk(SID).as_str())
            .await
            .unwrap()
            .conversation_history
            .len();
        match images.remove(&i) {
            Some(held) => {
                let epoch = store
                    .get_session(sk(SID).as_str())
                    .await
                    .unwrap()
                    .history_epoch;
                store
                    .store_turn(
                        sk(SID).as_str(),
                        epoch,
                        pair[0].clone(),
                        held,
                        pair[1].clone(),
                    )
                    .await
                    .unwrap();
            }
            None => {
                for m in pair {
                    store
                        .update_session(sk(SID).as_str(), m.clone())
                        .await
                        .unwrap();
                }
            }
        }
    }
    drop(store);
    server
}

async fn plan_images(server: &ApiServer, new_images: Vec<HeldImage>) -> TurnInputs {
    let alive = Arc::new(AtomicBool::new(true));
    server
        .session_turn_native(
            "conn-1",
            Some(SID),
            Some(&sk(SID)),
            None,
            Some(&[9u8; 32]),
            true,
            "",
            &transcript(&long_chat(), QUESTION),
            &alive,
            0,
            None,
            Some(new_images),
        )
        .await
        .expect("planned")
}

async fn stored_image(server: &ApiServer, message: usize) -> HeldImage {
    let store = server.session_store();
    let store = store.read().await;
    store
        .get_session(sk(SID).as_str())
        .await
        .unwrap()
        .history_images[&message][0]
        .clone()
}

/// Mutation: the kept images' pixels appended after the window's.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs the GPU and models/tiny-vicuna-1b.q4_k_m.gguf"]
async fn k10_a_held_image_of_a_summarised_message_is_kept_pixels_in_marker_order() {
    let (engine, id) = engine().await;
    let host = HostImageBytes::new(1 << 30);
    let server = image_server(
        engine.clone(),
        &id,
        vec![(0, vec![image(&host, 300)]), (78, vec![image(&host, 200)])],
        8,
    )
    .await;
    let turn = plan_images(&server, Vec::new()).await;
    let kept = turn.kept.clone().expect("keeping applied");
    assert_eq!(kept.report.images_kept, [[0, 0]]);
    assert!(kept.report.images_dropped.is_empty());
    let native = turn.native.as_ref().unwrap();
    let kept_image = stored_image(&server, 0).await;
    let window_image = stored_image(&server, 78).await;
    assert_eq!(native.prompt.images.len(), 2);
    assert!(
        Arc::ptr_eq(&native.prompt.images[0], kept_image.image().unwrap()),
        "kept first"
    );
    assert!(
        Arc::ptr_eq(&native.prompt.images[1], window_image.image().unwrap()),
        "then the window's"
    );
    assert_eq!(native.image_tokens, 300 + 200);
    let prompt = render(&turn);
    check_prompt_images(&prompt, 2).unwrap();
    assert!(
        prompt.find("[Images the user attached").unwrap()
            < prompt.find(&turn.history[0].content[..20]).unwrap()
    );
    assert!(server.shutdown().await);
}

/// Mutation: a released image listed kept, or left out of the line.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs the GPU and models/tiny-vicuna-1b.q4_k_m.gguf"]
async fn k11_a_released_image_is_counted_in_the_line_and_listed_dropped() {
    let (engine, id) = engine().await;
    let host = HostImageBytes::new(1 << 30);
    let server = image_server(engine.clone(), &id, vec![(0, vec![image(&host, 300)])], 8).await;
    // the host released it earlier for the byte budget
    {
        let store = server.session_store();
        let store = store.read().await;
        assert!(!store.make_room_for_images(sk(SID).as_str(), 1, 1, 0).await);
    }
    assert!(!stored_image(&server, 0).await.is_held());
    let turn = plan_images(&server, Vec::new()).await;
    let kept = turn.kept.clone().expect("keeping applied");
    assert!(kept.report.images_kept.is_empty());
    assert_eq!(kept.report.images_dropped, [[0, 0]]);
    let block = kept.block.expect("the line");
    assert!(
        block.contains("no longer in view") && block.contains("1 image."),
        "{block}"
    );
    assert_eq!(turn.native.as_ref().unwrap().prompt.images.len(), 0);
    check_prompt_images(&render(&turn), 0).unwrap();
    assert!(server.shutdown().await);
}

/// Mutation: no second plan after a kept image is released (or the old
/// release order: the same here, as a dropped image is always the oldest).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs the GPU and models/tiny-vicuna-1b.q4_k_m.gguf"]
async fn k12_a_new_image_releases_unkept_before_kept_and_a_released_kept_image_leaves_that_prompt()
{
    let (engine, id) = engine().await;
    let host = HostImageBytes::new(1 << 30);
    // two images of 3,000 tokens: past the cap of 5,376, the older is dropped
    let images = || {
        vec![
            (0, vec![image(&host, 3_000)]),
            (2, vec![image(&host, 3_000)]),
        ]
    };

    // room for one more image: the dropped one's message goes first
    let server = image_server(engine.clone(), &id, images(), 2).await;
    let turn = plan_images(&server, vec![image(&host, 300)]).await;
    let first_used = turn.used();
    let first_to = turn.pending_summary.as_ref().map(|p| p.to);
    assert!(
        !stored_image(&server, 0).await.is_held(),
        "not kept: released"
    );
    assert!(stored_image(&server, 2).await.is_held(), "kept: still held");
    let kept = turn.kept.clone().unwrap();
    assert_eq!(kept.report.images_kept, [[2, 0]]);
    assert_eq!(kept.report.images_dropped, [[0, 0]]);
    let native = turn.native.as_ref().unwrap();
    assert_eq!(
        native.prompt.images.len(),
        2,
        "the kept one and the new one"
    );
    check_prompt_images(&render(&turn), 2).unwrap();
    assert!(server.shutdown().await);

    // room for none of them: the kept one goes too, and leaves this prompt
    let server = image_server(engine.clone(), &id, images(), 1).await;
    let turn = plan_images(&server, vec![image(&host, 300)]).await;
    // the second plan never starts earlier than the first (review L2)
    assert_eq!(turn.used(), first_used, "the window did not move");
    assert_eq!(turn.pending_summary.as_ref().map(|p| p.to), first_to);
    assert!(!stored_image(&server, 2).await.is_held());
    let kept = turn.kept.clone().unwrap();
    assert!(kept.report.images_kept.is_empty());
    assert_eq!(kept.report.images_dropped, [[0, 0], [2, 0]]);
    assert!(kept.block.unwrap().contains("2 images."));
    let native = turn.native.as_ref().unwrap();
    assert_eq!(native.prompt.images.len(), 1, "the new one only");
    check_prompt_images(&render(&turn), 1).unwrap();
    assert!(server.shutdown().await);
}
