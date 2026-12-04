// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! NV2 (plan `IMPLEMENTATION-UKH1-NATIVE-VISION.md`, section 6 NV2 "Real
//! model"): native image input through the production engine, on a SMALL
//! test model with the same projector type (`qwen3vl_merger`) and rope type
//! (IMROPE) as the UK host's model, but plain attention (no recurrent state).
//! These tests prove the image path, positions and cuts; the recurrent
//! rollback after an image is proven on the real model (NV0).
//!
//! Needs the GPU and models/qwen3vl-2b-test (Apache 2.0), so every test is
//! #[ignore]; run them one at a time, never beside a bigger model:
//!
//!   timeout 1200 cargo test -j 4 --test nv1_vision_gpu -- --ignored --test-threads=1

use base64::Engine as _;
use fabstir_llm_node::api::native_vision::{
    media_marker, prepare_image, IntakeLimits, PreparedImage,
};
use fabstir_llm_node::inference::engine::drop_order_ticks;
use fabstir_llm_node::inference::llama_settings::{LlamaTuning, VisionSettings};
use fabstir_llm_node::inference::session_reuse::ReuseOwner;
use fabstir_llm_node::inference::{
    ChatTemplate, EngineConfig, InferenceRequest, InferenceResult, LlmEngine, MmprojConfig,
    ModelConfig,
};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

const DIR: &str = "qwen3vl-2b-test";
const MODEL: &str = "Qwen3VL-2B-Instruct-Q8_0.gguf";
const MMPROJ: &str = "mmproj-Qwen3VL-2B-Instruct-F16.gguf";
const N_CTX: usize = 8192;
const MIN_TOKENS: u32 = 256;
const MAX_TOKENS: u32 = 1024;

fn path(file: &str) -> PathBuf {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("models")
        .join(DIR)
        .join(file);
    assert!(p.exists(), "{} missing", p.display());
    p
}

fn vision_settings() -> VisionSettings {
    VisionSettings {
        mmproj_path: Some(path(MMPROJ)),
        image_min_tokens: MIN_TOKENS,
        image_max_tokens: MAX_TOKENS,
        ..VisionSettings::default()
    }
}

fn model_config(projector: bool) -> ModelConfig {
    ModelConfig {
        model_path: path(MODEL),
        model_type: "gguf".into(),
        context_size: N_CTX,
        gpu_layers: 99,
        rope_freq_base: 10000.0,
        rope_freq_scale: 1.0,
        chat_template: Some(ChatTemplate::ChatML),
        encrypted: false,
        mmproj: if projector {
            MmprojConfig::from_settings(&vision_settings(), 4)
        } else {
            None
        },
    }
}

async fn engine(projector: bool, reuse: bool) -> (LlmEngine, String) {
    std::env::set_var("MODEL_CHAT_TEMPLATE", "chatml");
    std::env::remove_var("MODEL_STOP_TOKENS");
    let mut engine = LlmEngine::new(EngineConfig {
        models_directory: path(MODEL).parent().unwrap().to_path_buf(),
        max_context_length: N_CTX,
        gpu_layers: 99,
        batch_size: 512,
        ..EngineConfig::default()
    })
    .await
    .unwrap();
    engine.set_tuning(LlamaTuning {
        session_context_reuse: reuse,
        ..LlamaTuning::default()
    });
    let id = engine
        .load_model(model_config(projector))
        .await
        .expect("model loads");
    (engine, id)
}

/// A 320 x 240 PNG, white, with a 160 x 120 square of `colour` in the middle.
fn png_square(colour: [u8; 3]) -> Vec<u8> {
    let img = image::RgbImage::from_fn(320, 240, |x, y| {
        if (80..240).contains(&x) && (60..180).contains(&y) {
            image::Rgb(colour)
        } else {
            image::Rgb([255, 255, 255])
        }
    });
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}

fn prepared(png: &[u8]) -> Arc<PreparedImage> {
    let entry = serde_json::json!({
        "data": base64::engine::general_purpose::STANDARD.encode(png),
        "format": "png",
    });
    Arc::new(prepare_image(&entry, &IntakeLimits::from_settings(&vision_settings())).unwrap())
}

const SYSTEM: &str = "<|im_start|>system\nYou are a helpful assistant.<|im_end|>\n";

fn user_turn(images: usize, text: &str) -> String {
    format!(
        "<|im_start|>user\n{}{text}<|im_end|>\n<|im_start|>assistant\n",
        media_marker().repeat(images)
    )
}

const Q_SQUARE: &str =
    "What colour is the square in the middle of the picture? Answer with one word.";
const Q_BACKGROUND: &str = "What colour is the background around it? Answer with one word.";

fn request(
    model_id: &str,
    prompt: &str,
    images: Vec<Arc<PreparedImage>>,
    max: usize,
) -> InferenceRequest {
    InferenceRequest {
        model_id: model_id.to_string(),
        prompt: prompt.to_string(),
        max_tokens: max,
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
        images,
    }
}

async fn run(
    engine: &LlmEngine,
    req: InferenceRequest,
    owner: Option<&ReuseOwner>,
) -> InferenceResult {
    engine
        .run_inference_for_session(req, None, owner.cloned())
        .await
        .expect("inference")
}

fn owner() -> ReuseOwner {
    ReuseOwner::new(
        "conn-1",
        "session-1",
        7,
        &[3; 32],
        Arc::new(AtomicBool::new(true)),
    )
}

fn prompt_tokens(r: &InferenceResult) -> usize {
    r.context_usage.as_ref().unwrap().prompt_tokens
}

/// Card memory in use, MiB.
fn vram_used() -> u64 {
    let out = std::process::Command::new("nvidia-smi")
        .args(["--query-gpu=memory.used", "--format=csv,noheader,nounits"])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default();
    out.lines()
        .next()
        .and_then(|l| l.trim().parse().ok())
        .unwrap_or(0)
}

fn report_vram(what: &str) {
    eprintln!("VRAM {what}: {} MiB", vram_used());
}

#[tokio::test]
#[ignore]
async fn t01_text_only_prompt_is_unchanged() {
    // mutation: the split path tokenises text differently from the plain path
    report_vram("before");
    let (engine, id) = engine(true, false).await;
    report_vram("loaded");
    let prompt = format!("{SYSTEM}{}", user_turn(0, "Name three primary colours."));
    let plain = engine
        .prompt_keys_for_test(&id, &prompt, &[], false)
        .unwrap();
    let split = engine
        .prompt_keys_for_test(&id, &prompt, &[], true)
        .unwrap();
    assert!(plain.len() > 10);
    assert_eq!(plain, split, "the same keys on both paths");
    let a = run(&engine, request(&id, &prompt, vec![], 40), None).await;
    engine
        .test_probe()
        .force_split
        .store(true, Ordering::SeqCst);
    let b = run(&engine, request(&id, &prompt, vec![], 40), None).await;
    engine
        .test_probe()
        .force_split
        .store(false, Ordering::SeqCst);
    report_vram("after");
    eprintln!("reply: {:?}", a.text);
    assert_eq!(a.text, b.text);
    assert_eq!(a.tokens_generated, b.tokens_generated);
    assert_eq!(prompt_tokens(&a), plain.len());
    assert_eq!(prompt_tokens(&b), plain.len());
}

#[tokio::test]
#[ignore]
async fn t02_reads_text_in_an_image() {
    // mutation: the image not evaluated (or at the wrong positions): the
    // model cannot tell the colours apart
    report_vram("before");
    let (engine, id) = engine(true, false).await;
    report_vram("loaded");
    for (colour, word) in [([220, 20, 20], "red"), ([20, 40, 220], "blue")] {
        let img = prepared(&png_square(colour));
        let prompt = format!("{SYSTEM}{}", user_turn(1, Q_SQUARE));
        let started = Instant::now();
        let r = run(&engine, request(&id, &prompt, vec![img], 20), None).await;
        report_vram(&format!("after {word}"));
        eprintln!(
            "{word}: {:?} (prompt cells {}, {} ms)",
            r.text,
            prompt_tokens(&r),
            started.elapsed().as_millis()
        );
        assert!(r.text.to_lowercase().contains(word), "{word}: {:?}", r.text);
    }
}

#[tokio::test]
#[ignore]
async fn t03_follow_up_continues_the_kept_context() {
    // mutation: positions after the image wrong on continue (garbage reply)
    // or the plan not a continuation
    report_vram("before");
    let (engine, id) = engine(true, true).await;
    let img = prepared(&png_square([220, 20, 20]));
    let o = owner();
    let p1 = format!("{SYSTEM}{}", user_turn(1, Q_SQUARE));
    let r1 = run(&engine, request(&id, &p1, vec![img.clone()], 20), Some(&o)).await;
    eprintln!("turn 1: {:?}", r1.text);
    let kept = engine.session_reuse_stats().kept_tokens;
    assert!(kept > prompt_tokens(&r1));
    let p2 = format!("{p1}{}<|im_end|>\n{}", r1.text, user_turn(0, Q_BACKGROUND));
    let r2 = run(&engine, request(&id, &p2, vec![img.clone()], 20), Some(&o)).await;
    report_vram("after turn 2");
    let s = engine.session_reuse_stats();
    eprintln!(
        "turn 2: {:?} continued={} reused={} decoded={}",
        r2.text, s.continued, s.last_reused_tokens, s.last_decoded_prompt_tokens
    );
    assert_eq!(s.continued, 1);
    assert_eq!(s.last_reused_tokens, kept);
    assert_eq!(s.last_decoded_prompt_tokens, prompt_tokens(&r2) - kept);
    assert!(s.last_decoded_prompt_tokens < 40, "only the new turn");
    assert!(r2.text.to_lowercase().contains("white"), "{:?}", r2.text);
    // the same prompt read in full gives the same reply
    let fresh = run(&engine, request(&id, &p2, vec![img], 20), None).await;
    assert_eq!(r2.text, fresh.text);
}

fn logits_diff(a: &[f32], b: &[f32]) -> (usize, usize, f32, f32) {
    let top = |v: &[f32]| {
        v.iter()
            .enumerate()
            .max_by(|x, y| x.1.total_cmp(y.1))
            .map(|(i, _)| i)
            .unwrap()
    };
    let diffs: Vec<f32> = a.iter().zip(b).map(|(x, y)| (x - y).abs()).collect();
    let max = diffs.iter().cloned().fold(0.0f32, f32::max);
    let mean = diffs.iter().sum::<f32>() / diffs.len() as f32;
    (top(a), top(b), max, mean)
}

#[tokio::test]
#[ignore]
async fn t04_cut_after_an_image_matches_a_fresh_read() {
    // mutation: the cut at the key index instead of its position (the cut
    // fails its check, so the turn is read fresh: the plan count catches it)
    report_vram("before");
    let (engine, id) = engine(true, true).await;
    let img = prepared(&png_square([20, 40, 220]));
    let o = owner();
    let p1 = format!("{SYSTEM}{}", user_turn(1, Q_SQUARE));
    let r1 = run(&engine, request(&id, &p1, vec![img.clone()], 20), Some(&o)).await;
    let base = format!("{p1}{}<|im_end|>\n", r1.text);
    let p2a = format!("{base}{}", user_turn(0, Q_BACKGROUND));
    let r2a = run(&engine, request(&id, &p2a, vec![img.clone()], 20), Some(&o)).await;
    eprintln!("turn 2a: {:?}", r2a.text);
    // the edit of turn 2: diverges after the image turn
    let p2b = format!(
        "{base}{}",
        user_turn(
            0,
            "Is the square bigger than the picture? Answer yes or no."
        )
    );
    engine.test_probe().capture.store(true, Ordering::SeqCst);
    let before = engine.session_reuse_stats();
    let r2b = run(&engine, request(&id, &p2b, vec![img.clone()], 10), Some(&o)).await;
    let after = engine.session_reuse_stats();
    let cut_logits = engine
        .test_probe()
        .data
        .lock()
        .unwrap()
        .first_logits
        .take()
        .unwrap();
    report_vram("after the cut");
    eprintln!(
        "turn 2b: {:?} restored={} truncated={} fresh={} reused={}",
        r2b.text,
        after.restored - before.restored,
        after.truncated - before.truncated,
        after.fresh - before.fresh,
        after.last_reused_tokens
    );
    assert_eq!(
        (after.restored - before.restored) + (after.truncated - before.truncated),
        1,
        "the kept context was cut, not read fresh"
    );
    assert!(after.last_reused_tokens > 0);
    // the same prompt read fresh (no owner)
    let fresh = run(&engine, request(&id, &p2b, vec![img.clone()], 10), None).await;
    let fresh_logits = engine
        .test_probe()
        .data
        .lock()
        .unwrap()
        .first_logits
        .take()
        .unwrap();
    engine.test_probe().capture.store(false, Ordering::SeqCst);
    let (top_cut, top_fresh, max, mean) = logits_diff(&cut_logits, &fresh_logits);
    eprintln!("LOGITS top cut={top_cut} fresh={top_fresh} max_abs_diff={max} mean_abs_diff={mean}");
    assert_eq!(top_cut, top_fresh);
    assert_eq!(r2b.text, fresh.text);

    // The same with NO snapshot (a template other than ChatML takes none):
    // the plain cut, where the cut position itself decides (on a plain
    // attention model a restored snapshot already ends at its point, so the
    // restore above would pass with any cut position).
    std::env::set_var("MODEL_CHAT_TEMPLATE", "vicuna");
    std::env::set_var("MODEL_STOP_TOKENS", "<|im_end|>");
    let o2 = ReuseOwner::new(
        "conn-2",
        "session-2",
        8,
        &[4; 32],
        Arc::new(AtomicBool::new(true)),
    );
    run(&engine, request(&id, &p1, vec![img.clone()], 20), Some(&o2)).await;
    run(
        &engine,
        request(&id, &p2a, vec![img.clone()], 20),
        Some(&o2),
    )
    .await;
    assert_eq!(engine.session_reuse_stats().snapshots, 0);
    engine.test_probe().capture.store(true, Ordering::SeqCst);
    let before = engine.session_reuse_stats();
    let r2c = run(
        &engine,
        request(&id, &p2b, vec![img.clone()], 10),
        Some(&o2),
    )
    .await;
    let after = engine.session_reuse_stats();
    let cut_logits = engine
        .test_probe()
        .data
        .lock()
        .unwrap()
        .first_logits
        .take()
        .unwrap();
    let fresh = run(&engine, request(&id, &p2b, vec![img], 10), None).await;
    let fresh_logits = engine
        .test_probe()
        .data
        .lock()
        .unwrap()
        .first_logits
        .take()
        .unwrap();
    engine.test_probe().capture.store(false, Ordering::SeqCst);
    std::env::set_var("MODEL_CHAT_TEMPLATE", "chatml");
    std::env::remove_var("MODEL_STOP_TOKENS");
    eprintln!(
        "turn 2c: {:?} truncated={} fresh={} reused={}",
        r2c.text,
        after.truncated - before.truncated,
        after.fresh - before.fresh,
        after.last_reused_tokens
    );
    assert_eq!(
        after.truncated - before.truncated,
        1,
        "a plain cut, not a fresh read"
    );
    let (top_cut, top_fresh, max, mean) = logits_diff(&cut_logits, &fresh_logits);
    eprintln!("LOGITS (plain cut) top cut={top_cut} fresh={top_fresh} max_abs_diff={max} mean_abs_diff={mean}");
    assert_eq!(top_cut, top_fresh);
    assert_eq!(r2c.text, fresh.text);
}

#[tokio::test]
#[ignore]
async fn t05_idle_drop_then_full_read_answers_the_same() {
    // mutation: a full read places the image differently from the turns
    // that built the kept context
    report_vram("before");
    let (engine, id) = engine(true, true).await;
    let img = prepared(&png_square([20, 160, 40]));
    let o = owner();
    let p1 = format!("{SYSTEM}{}", user_turn(1, Q_SQUARE));
    let r1 = run(&engine, request(&id, &p1, vec![img.clone()], 20), Some(&o)).await;
    let p2 = format!("{p1}{}<|im_end|>\n{}", r1.text, user_turn(0, Q_BACKGROUND));
    let r2 = run(&engine, request(&id, &p2, vec![img.clone()], 20), Some(&o)).await;
    assert_eq!(engine.session_reuse_stats().continued, 1);
    // idle drop
    assert_eq!(engine.try_release_idle_session_contexts(Duration::ZERO), 1);
    let fresh_before = engine.session_reuse_stats().fresh;
    let r3 = run(&engine, request(&id, &p2, vec![img], 20), Some(&o)).await;
    report_vram("after");
    assert_eq!(engine.session_reuse_stats().fresh, fresh_before + 1);
    eprintln!("continued: {:?} full read: {:?}", r2.text, r3.text);
    assert_eq!(r2.text, r3.text);
    assert_eq!(prompt_tokens(&r2), prompt_tokens(&r3));
}

#[tokio::test]
#[ignore]
async fn t06_projector_drops_before_the_model() {
    // mutation: the model freed before its projector on unload
    report_vram("before");
    // a model without a projector refuses images
    {
        let (engine, id) = engine(false, false).await;
        assert!(!engine.image_input_model(&id) && !engine.image_input_any());
        let img = prepared(&png_square([220, 20, 20]));
        let p = format!("{SYSTEM}{}", user_turn(1, Q_SQUARE));
        let err = engine
            .run_inference(request(&id, &p, vec![img], 5))
            .await
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("image input is not available for model"),
            "{err}"
        );
        // a marker count that differs from the images is refused too
        let err = engine
            .run_inference(request(&id, &p, vec![], 5))
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("image markers"), "{err}");
    }
    let (mut engine, id) = engine(true, false).await;
    report_vram("loaded");
    assert!(engine.image_input_model(&id) && engine.image_input_any());
    let (v0, m0) = drop_order_ticks();
    engine.unload_model(&id).await.unwrap();
    let (v1, m1) = drop_order_ticks();
    eprintln!("ticks before ({v0}, {m0}) after ({v1}, {m1})");
    assert!(v1 > v0 && m1 > m0, "both dropped");
    assert!(v1 < m1, "projector before model");
    assert!(!engine.image_input_model(&id) && !engine.image_input_any());
    // load again: it works
    let id = engine.load_model(model_config(true)).await.unwrap();
    let img = prepared(&png_square([220, 20, 20]));
    let p = format!("{SYSTEM}{}", user_turn(1, Q_SQUARE));
    let r = run(&engine, request(&id, &p, vec![img], 10), None).await;
    report_vram("reloaded");
    assert!(r.text.to_lowercase().contains("red"), "{:?}", r.text);
}

#[tokio::test]
#[ignore]
async fn t07_measure_matches_evaluation() {
    // mutation: measure reports the image chunk only, or positions as cells
    report_vram("before");
    let (engine, id) = engine(true, false).await;
    let wide = {
        let img = image::RgbImage::from_fn(640, 200, |x, _| image::Rgb([(x % 256) as u8, 90, 200]));
        let mut out = std::io::Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Png).unwrap();
        prepared(&out.into_inner())
    };
    let square = prepared(&png_square([220, 20, 20]));
    let images = vec![wide, square];
    let sizes = {
        let engine = engine.clone();
        let id = id.clone();
        let images = images.clone();
        tokio::task::spawn_blocking(move || {
            engine.measure_images_until(&id, &images, Instant::now() + Duration::from_secs(60))
        })
        .await
        .unwrap()
        .unwrap()
    };
    eprintln!("measured: {sizes:?}");
    for s in &sizes {
        assert!(s.n_tokens > s.n_pos, "M-RoPE: more cells than positions");
    }
    engine.test_probe().capture.store(true, Ordering::SeqCst);
    let p = format!(
        "{SYSTEM}{}",
        user_turn(2, "Describe the two pictures in five words.")
    );
    let r = run(&engine, request(&id, &p, images.clone(), 10), None).await;
    report_vram("after");
    let evals = engine.test_probe().data.lock().unwrap().group_evals.clone();
    engine.test_probe().capture.store(false, Ordering::SeqCst);
    eprintln!("evaluated: {evals:?} reply {:?}", r.text);
    assert_eq!(evals, sizes);
    // the usage report counts cells: every key, the image cells included
    let keys = engine.prompt_keys_for_test(&id, &p, &images, true).unwrap();
    assert_eq!(prompt_tokens(&r), keys.len());
    let image_keys = keys
        .iter()
        .filter(|k| {
            matches!(
                k,
                fabstir_llm_node::inference::vision_prompt::PromptKey::Image(..)
            )
        })
        .count();
    let measured: usize = sizes.iter().map(|s| s.n_tokens - 2).sum();
    assert_eq!(image_keys, measured);
}

#[tokio::test]
#[ignore]
async fn t08_cancel_while_reading_an_image_prompt_is_a_clean_cancel() {
    // NV5 review item 4: the cancel flag is read between the prompt's parts;
    // there it ends the request as a cancel (no tokens, finish "cancelled"),
    // not an error, and the part-read context is not kept
    report_vram("before");
    let (engine, id) = engine(true, true).await;
    let img = prepared(&png_square([220, 20, 20]));
    let o = owner();
    let p = format!("{SYSTEM}{}", user_turn(1, Q_SQUARE));
    let mut req = request(&id, &p, vec![img.clone()], 20);
    req.cancel_flag = Some(Arc::new(AtomicBool::new(true)));
    let r = engine
        .run_inference_for_session(req, None, Some(o.clone()))
        .await
        .expect("a cancel is not an error");
    eprintln!("cancelled: {:?} {:?}", r.finish_reason, r.text);
    assert!(r.was_cancelled);
    assert_eq!(r.finish_reason, "cancelled");
    assert_eq!(r.tokens_generated, 0);
    assert!(r.text.is_empty());
    assert_eq!(
        engine.session_reuse_stats().kept_tokens,
        0,
        "nothing part-read is kept"
    );
    // the engine answers the next request as usual
    let r = run(&engine, request(&id, &p, vec![img], 20), Some(&o)).await;
    report_vram("after");
    assert!(r.text.to_lowercase().contains("red"), "{:?}", r.text);
}
