// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! UKH1 U4 load gate: load a large GGUF through the production engine with the
//! llama settings read from the environment (as main.rs does), read replies,
//! and print timings. Needs the GPU and the model, so it is #[ignore].
//!
//!   UKH1_GATE_MODEL=/path/to/model-00001-of-0000N.gguf \
//!   UKH1_GATE_CTX=32768 UKH1_GATE_STEPS=basic,ctx0,long:32000,pair \
//!   LLAMA_USE_MMAP=false LLAMA_TOP_K=20 \
//!   cargo test -j 4 --test ukh1_load_gate -- --ignored --nocapture --test-threads=1
//!
//! Lines starting `MARK <unix ms> <label>` let an outside sampler (VRAM, RAM)
//! be lined up with the steps.

use fabstir_llm_node::inference::llama_settings::LlamaTuning;
use fabstir_llm_node::inference::{
    ChatTemplate, EngineConfig, InferenceRequest, InferenceResult, LlmEngine, ModelConfig,
};
use fabstir_llm_node::inference::session_reuse::{ReleaseWhich, ReuseOwner};
use fabstir_llm_node::job_processor::Message;
use fabstir_llm_node::utils::context::{build_prompt_with_context, build_prompt_with_history_window};
use sha2::{Digest, Sha256};
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

fn mark(label: &str) {
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis();
    let rss = std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            s.lines()
                .find(|l| l.starts_with("VmRSS:"))
                .map(|l| l.split_whitespace().nth(1).unwrap_or("0").to_string())
        })
        .unwrap_or_default();
    println!("MARK {ms} {label} rss_kb={rss}");
}

fn request(model_id: &str, prompt: String, max_tokens: usize) -> InferenceRequest {
    InferenceRequest {
        model_id: model_id.to_string(),
        prompt,
        max_tokens,
        temperature: 0.6,
        top_p: 0.95,
        top_k: 40,
        repeat_penalty: 1.0,
        frequency_penalty: 0.0,
        presence_penalty: 0.0,
        min_p: 0.0,
        seed: Some(7),
        stop_sequences: vec![],
        stream: false,
        cancel_flag: None,
        token_sender: None,
        result_sender: None,
        images: Vec::new(),
    }
}

async fn run(
    engine: &LlmEngine,
    model_id: &str,
    label: &str,
    question: &str,
    thinking: &str,
    max_tokens: usize,
) -> Option<InferenceResult> {
    let prompt = build_prompt_with_context(&[], question, Some(thinking));
    mark(&format!("{label}:start"));
    let t = Instant::now();
    let res = engine
        .run_inference(request(model_id, prompt, max_tokens))
        .await;
    let wall = t.elapsed().as_secs_f64();
    mark(&format!("{label}:end"));
    match res {
        Ok(r) => {
            let (pt, ct) = r
                .context_usage
                .as_ref()
                .map(|c| (c.prompt_tokens, c.completion_tokens))
                .unwrap_or((0, r.tokens_generated));
            println!(
                "RESULT {label} prompt_tokens={pt} completion_tokens={ct} wall_s={wall:.2} gen_s={:.2} engine_tps={:.1} finish={}",
                r.generation_time.as_secs_f64(),
                r.tokens_per_second,
                r.finish_reason
            );
            let shown: String = r.text.chars().take(1500).collect();
            println!("TEXT {label} >>>\n{shown}\n<<<");
            Some(r)
        }
        Err(e) => {
            println!("RESULT {label} ERROR wall_s={wall:.2}: {e:#}");
            None
        }
    }
}

/// One chat turn as the server runs it with session context reuse (U10): the
/// prompt is rendered from the whole history, the reply is streamed, and the
/// wait before the first token is printed. `owner` is the session's reuse
/// owner (ignored by the engine when LLAMA_SESSION_CONTEXT_REUSE is not true).
#[allow(clippy::too_many_arguments)]
async fn turn(
    engine: &LlmEngine,
    model_id: &str,
    label: &str,
    history: &mut Vec<Message>,
    user: &str,
    thinking: &str,
    owner: &ReuseOwner,
    max_tokens: usize,
    store: bool,
) {
    use futures::StreamExt;
    let prompt = build_prompt_with_history_window(history, user, Some(thinking));
    let mut req = request(model_id, prompt, max_tokens);
    req.temperature = 0.0;
    req.stream = true;
    let before = engine.session_reuse_stats();
    mark(&format!("{label}:start"));
    let t = Instant::now();
    let (stream, result_rx) = match engine
        .run_inference_stream_for_session(req, None, Some(owner.clone()))
        .await
    {
        Ok(v) => v,
        Err(e) => {
            println!("TURN {label} ERROR {e:#}");
            return;
        }
    };
    futures::pin_mut!(stream);
    let mut first: Option<f64> = None;
    let mut text = String::new();
    while let Some(tok) = stream.next().await {
        if first.is_none() {
            first = Some(t.elapsed().as_secs_f64());
        }
        if let Ok(tok) = tok {
            text.push_str(&tok.text);
        }
    }
    let total = t.elapsed().as_secs_f64();
    mark(&format!("{label}:end"));
    let after = engine.session_reuse_stats();
    let plan = if after.continued > before.continued {
        "continued"
    } else if after.restored > before.restored {
        "restored"
    } else if after.fresh > before.fresh {
        "fresh"
    } else {
        "no-reuse"
    };
    let sha = hex::encode(&Sha256::digest(text.as_bytes())[..6]);
    match result_rx.await {
        Ok(r) => {
            let (pt, ct) = r
                .context_usage
                .as_ref()
                .map(|c| (c.prompt_tokens, c.completion_tokens))
                .unwrap_or((0, r.tokens_generated));
            println!(
                "TURN {label} thinking={thinking} prompt_tokens={pt} completion_tokens={ct} first_token_s={:.2} total_s={total:.2} plan={plan} reused={} decoded={} snapshots={} snapshot_mib={:.0} finish={} sha={sha}",
                first.unwrap_or(-1.0),
                after.last_reused_tokens,
                after.last_decoded_prompt_tokens,
                after.snapshots,
                after.snapshot_bytes as f64 / 1048576.0,
                r.finish_reason
            );
        }
        Err(_) => println!("TURN {label} ERROR no result (first_token_s={:?} total_s={total:.2})", first),
    }
    let shown: String = text.chars().take(400).collect();
    println!("TEXT {label} >>>\n{shown}\n<<<");
    if store {
        history.push(Message { role: "user".into(), content: user.to_string(), timestamp: None });
        history.push(Message { role: "assistant".into(), content: text, timestamp: None });
    }
}

fn owner(conn: &str, session: &str, job: u64) -> ReuseOwner {
    ReuseOwner::new(conn, session, job, &[7u8; 32], Arc::new(AtomicBool::new(true)))
}

/// About `tokens` tokens of telemetry-like filler with one fact buried a tenth
/// of the way in.
fn long_question(tokens: usize) -> String {
    let lines = tokens / 33;
    let needle_at = lines / 10;
    let mut s = String::from(
        "Below is a receiver log. Read it, then answer the question at the end.\n\n",
    );
    for i in 0..lines {
        if i == needle_at {
            s.push_str("Note: the maintenance code for station ZULU-7 is 48213.\n");
        }
        s.push_str(&format!(
            "Record {:06}: station KILO-{} logged clock offset {}.{:03} ns, C/N0 {}.{} dB-Hz, {} satellites tracked.\n",
            i,
            i % 97,
            (i * 7) % 50,
            (i * 13) % 1000,
            35 + (i % 15),
            i % 10,
            6 + (i % 9)
        ));
    }
    s.push_str("\nQuestion: what is the maintenance code for station ZULU-7? Answer with the number only.");
    s
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs the GPU and UKH1_GATE_MODEL"]
async fn flash_next_gate() {
    let model = PathBuf::from(std::env::var("UKH1_GATE_MODEL").expect("UKH1_GATE_MODEL"));
    assert!(model.exists(), "{} missing", model.display());
    let ctx: usize = std::env::var("UKH1_GATE_CTX")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(32768);
    let steps = std::env::var("UKH1_GATE_STEPS").unwrap_or_else(|_| "basic".into());
    std::env::set_var("MODEL_CHAT_TEMPLATE", "chatml");
    std::env::set_var("MAX_CONTEXT_LENGTH", ctx.to_string());

    let tuning = LlamaTuning::from_env().expect("llama settings");
    println!("TUNING {tuning:?} ctx={ctx} steps={steps}");

    let mut engine = LlmEngine::new(EngineConfig {
        models_directory: model.parent().unwrap().to_path_buf(),
        max_loaded_models: 1,
        max_context_length: ctx,
        gpu_layers: 99,
        ..EngineConfig::default()
    })
    .await
    .unwrap();
    engine.set_tuning(tuning);

    mark("load:start");
    let t = Instant::now();
    let model_id = engine
        .load_model(ModelConfig {
            model_path: model.clone(),
            model_type: "gguf".into(),
            context_size: ctx,
            gpu_layers: 99,
            rope_freq_base: 10000.0,
            rope_freq_scale: 1.0,
            chat_template: Some(ChatTemplate::ChatML),
            encrypted: false,
            mmproj: None,
        })
        .await
        .expect("model loads");
    println!("LOAD wall_s={:.1}", t.elapsed().as_secs_f64());
    mark("load:end");

    for step in steps.split(',') {
        let step = step.trim();
        if step == "basic" {
            run(&engine, &model_id, "cold-capital", "What is the capital of France? Answer in one word.", "low", 200).await;
            run(&engine, &model_id, "warm-capital", "What is the capital of France? Answer in one word.", "low", 200).await;
            run(&engine, &model_id, "pseudorange", "A GNSS receiver's clock bias jumps by 1 microsecond. Roughly how many metres of pseudorange error is that? Show the arithmetic in two lines.", "low", 600).await;
            run(&engine, &model_id, "causes", "List three causes of GNSS timing degradation at a fixed site, one line each.", "low", 600).await;
            run(&engine, &model_id, "xhigh", "A caesium clock drifts linearly by 3 ns per day and a GNSS disciplined oscillator has white phase noise of 5 ns RMS. After how many days of holdover does the caesium's accumulated drift exceed three times the GNSS noise? Give the number of days.", "xhigh", 2500).await;
        } else if step == "ctx0" {
            run(&engine, &model_id, "ctx0", "Hi", "disabled", 1).await;
            run(&engine, &model_id, "ctx0-again", "Hi", "disabled", 1).await;
        } else if step == "speed" {
            run(&engine, &model_id, "speed", "Write a detailed, plain-prose explanation of how a GNSS receiver computes time from pseudoranges, about 600 words.", "disabled", 900).await;
        } else if let Some(n) = step.strip_prefix("long:") {
            let n: usize = n.parse().expect("long:<tokens>");
            let q = long_question(n);
            run(&engine, &model_id, &format!("long{n}-prefill"), &q, "disabled", 1).await;
            run(&engine, &model_id, &format!("long{n}-answer"), &q, "low", 300).await;
        } else if let Some(n) = step.strip_prefix("turns:") {
            // U10: a long first turn and follow-ups, as one chat session. Run the
            // whole gate twice, with LLAMA_SESSION_CONTEXT_REUSE=true and unset,
            // and compare the TURN lines (waits differ, sha should not).
            let n: usize = n.parse().expect("turns:<tokens>");
            let doc = long_question(n);
            // A: thinking on (low). Follow-ups continue the live context.
            let a = owner("conn-a", "session-a", 9001);
            let mut h: Vec<Message> = Vec::new();
            turn(&engine, &model_id, "A1-long", &mut h, &doc, "low", &a, 400, true).await;
            turn(&engine, &model_id, "A2", &mut h, "User: How many satellites did the record just after that note track? Answer with the number only.", "low", &a, 400, true).await;
            turn(&engine, &model_id, "A3", &mut h, "User: Which station logged record 000010, and what was its C/N0? One line.", "low", &a, 400, true).await;
            turn(&engine, &model_id, "A4", &mut h, "User: In two sentences, what kind of data is this log?", "low", &a, 400, true).await;
            // regenerate: the same prompt again (not stored), then carry on
            turn(&engine, &model_id, "A5-regenerate", &mut h, "User: Name one thing a receiver operator would check first in this log. One sentence.", "low", &a, 400, false).await;
            turn(&engine, &model_id, "A5", &mut h, "User: Name one thing a receiver operator would check first in this log. One sentence.", "low", &a, 400, true).await;
            // thinking changed mid-chat: the system message changes, one full prefill, then reuse again
            turn(&engine, &model_id, "A6-thinking-off", &mut h, "User: What is the maintenance code again? Number only.", "disabled", &a, 200, true).await;
            turn(&engine, &model_id, "A7-thinking-off", &mut h, "User: And the station it belongs to? Name only.", "disabled", &a, 200, true).await;
            turn(&engine, &model_id, "A8-xhigh", &mut h, "User: Is 48213 a prime number? Answer yes or no, then one line of reasoning.", "xhigh", &a, 1500, true).await;
            turn(&engine, &model_id, "A9-xhigh", &mut h, "User: Thank you. Summarise this conversation in one sentence.", "xhigh", &a, 1500, true).await;
            // B: another session (evicts A). Thinking off from the start: every
            // follow-up goes through the turn-boundary snapshot.
            let b = owner("conn-b", "session-b", 9002);
            let mut h: Vec<Message> = Vec::new();
            turn(&engine, &model_id, "B1-long", &mut h, &doc, "disabled", &b, 200, true).await;
            turn(&engine, &model_id, "B2", &mut h, "User: How many satellites did the record just after that note track? Number only.", "disabled", &b, 200, true).await;
            turn(&engine, &model_id, "B3", &mut h, "User: Which station logged record 000020? Name only.", "disabled", &b, 200, true).await;
            turn(&engine, &model_id, "B4", &mut h, "User: And record 000030? Name only.", "disabled", &b, 200, true).await;
            // regenerate turn 2 from three turns back: the OLDEST kept snapshot is
            // restored; the reply must equal B2's (same prompt)
            let mut h_turn2: Vec<Message> = h[..2].to_vec();
            turn(&engine, &model_id, "B5-regenerate-turn2", &mut h_turn2, "User: How many satellites did the record just after that note track? Number only.", "disabled", &b, 200, false).await;
            // and the full chat carries on after that rollback
            turn(&engine, &model_id, "B6", &mut h, "User: Last one: record 000040? Name only.", "disabled", &b, 200, true).await;
            // back to session A on a new connection: must not reuse B's context
            let a2 = owner("conn-a2", "session-a", 9001);
            let mut h2: Vec<Message> = Vec::new();
            turn(&engine, &model_id, "C1-other-owner", &mut h2, "User: Say the single word ready.", "disabled", &a2, 50, true).await;
            let st = engine.session_reuse_stats();
            println!("STATS {st:?}");
        } else if let Some(n) = step.strip_prefix("edits:") {
            // D22k (8.67.5): the edit that paid a full read on 30 November.
            // Three turns, the kept context dropped as the idle sweep drops
            // it, one full read, then edits of that same message. With
            // LLAMA_SESSION_CONTEXT_REUSE=true the full read must leave three
            // snapshots and every edit must restore one; the step panics at
            // its end when a CHECK line says FAILED.
            let n: usize = n.parse().expect("edits:<tokens>");
            let doc = long_question(n);
            let on = engine.session_reuse_enabled();
            let mut failed: Vec<String> = Vec::new();
            // `before` is the counter read before the turn: fresh, restored,
            // or for "reused" continued + restored (a follow-up continues the
            // live context, or restores its newest snapshot when the stored
            // reply does not tokenise to exactly what was generated).
            let mut check = |label: &str, want_plan: &str, want_snapshots: usize, before: u64| {
                let st = engine.session_reuse_stats();
                let now = match want_plan {
                    "restored" => st.restored,
                    "fresh" => st.fresh,
                    _ => st.continued + st.restored,
                };
                let ok = !on || (now == before + 1 && st.snapshots == want_snapshots);
                println!(
                    "CHECK {label} want plan={want_plan} snapshots={want_snapshots}: {} (snapshots={} decoded={})",
                    if ok { "ok" } else { "FAILED" },
                    st.snapshots,
                    st.last_decoded_prompt_tokens
                );
                if !ok {
                    failed.push(label.to_string());
                }
            };
            let reused = |e: &LlmEngine| {
                let st = e.session_reuse_stats();
                st.continued + st.restored
            };
            let e = owner("conn-e", "session-e", 9003);
            let mut h: Vec<Message> = Vec::new();
            let b = engine.session_reuse_stats().fresh;
            turn(&engine, &model_id, "E1-long", &mut h, &doc, "low", &e, 300, true).await;
            check("E1-long", "fresh", 1, b);
            let b = reused(&engine);
            turn(&engine, &model_id, "E2", &mut h, "User: How many satellites did the record just after that note track? Answer with the number only.", "low", &e, 300, true).await;
            check("E2", "reused", 2, b);
            let b = reused(&engine);
            turn(&engine, &model_id, "E3", &mut h, "User: Which station logged record 000010, and what was its C/N0? One line.", "low", &e, 300, true).await;
            check("E3", "reused", 3, b);
            // the idle sweep's effect: the kept context and its snapshots go
            let dropped = engine.release_session_contexts(ReleaseWhich::All);
            println!("EDITS released={dropped}");
            // the next message pays the full read and must leave THREE rollback points
            let b = engine.session_reuse_stats().fresh;
            turn(&engine, &model_id, "E4-after-idle", &mut h, "User: In two sentences, what kind of data is this log?", "low", &e, 300, true).await;
            check("E4-after-idle", "fresh", 3, b);
            // that message edited, twice (Jules: 25 s each on 8.67.4)
            let mut h3: Vec<Message> = h[..6].to_vec();
            let b = engine.session_reuse_stats().restored;
            turn(&engine, &model_id, "E4-edit-1", &mut h3, "User: In one sentence, what kind of data is this log?", "low", &e, 300, false).await;
            check("E4-edit-1", "restored", 3, b);
            let b = engine.session_reuse_stats().restored;
            turn(&engine, &model_id, "E4-edit-2", &mut h3, "User: In three words, what kind of data is this log?", "low", &e, 300, false).await;
            check("E4-edit-2", "restored", 3, b);
            // the message before it edited: back one reply further
            let mut h2: Vec<Message> = h[..4].to_vec();
            let b = engine.session_reuse_stats().restored;
            turn(&engine, &model_id, "E3-edit", &mut h2, "User: Which station logged record 000020? Name only.", "low", &e, 300, false).await;
            check("E3-edit", "restored", 2, b);
            // regenerate that reply
            let b = engine.session_reuse_stats().restored;
            turn(&engine, &model_id, "E3-edit-regenerate", &mut h2, "User: Which station logged record 000020? Name only.", "low", &e, 300, false).await;
            check("E3-edit-regenerate", "restored", 2, b);
            // and the original four-turn chat carries on from there
            let b = engine.session_reuse_stats().restored;
            turn(&engine, &model_id, "E5", &mut h, "User: What is the maintenance code? Number only.", "low", &e, 300, true).await;
            check("E5", "restored", 3, b);
            let b = reused(&engine);
            turn(&engine, &model_id, "E6", &mut h, "User: And the station it belongs to? Name only.", "low", &e, 300, true).await;
            check("E6", "reused", 3, b);
            println!("STATS {:?}", engine.session_reuse_stats());
            assert!(failed.is_empty(), "D22k checks FAILED: {failed:?}");
        } else if step == "pair" {
            mark("pair:start");
            let t = Instant::now();
            let mut handles = Vec::new();
            for i in 0..2 {
                let e = engine.clone();
                let id = model_id.clone();
                handles.push(tokio::spawn(async move {
                    let prompt = build_prompt_with_context(
                        &[],
                        "Explain in about 150 words what holdover means for a timing receiver.",
                        Some("disabled"),
                    );
                    let t = Instant::now();
                    let r = tokio::task::spawn_blocking(move || {
                        tokio::runtime::Handle::current()
                            .block_on(async move { e.run_inference(request(&id, prompt, 300)).await })
                    })
                    .await
                    .unwrap();
                    (i, t.elapsed().as_secs_f64(), r)
                }));
            }
            for h in handles {
                let (i, wall, r) = h.await.unwrap();
                match r {
                    Ok(r) => println!(
                        "RESULT pair-{i} completion_tokens={} wall_s={wall:.2} engine_tps={:.1} finish={}",
                        r.tokens_generated, r.tokens_per_second, r.finish_reason
                    ),
                    Err(e) => println!("RESULT pair-{i} ERROR wall_s={wall:.2}: {e:#}"),
                }
            }
            println!("PAIR total_wall_s={:.2}", t.elapsed().as_secs_f64());
            mark("pair:end");
        } else if !step.is_empty() {
            println!("unknown step {step}");
        }
    }
    mark("unload:start");
    drop(engine);
    mark("unload:end");
}
