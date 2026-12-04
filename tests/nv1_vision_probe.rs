// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! NV0 (plan `IMPLEMENTATION-UKH1-NATIVE-VISION.md`, section 6 NV0): the
//! measurements on the REAL model (Qwen3.8 Flash Next + its projector) that
//! the small stand-in of `nv1_vision_gpu.rs` cannot give: VRAM with the
//! projector at full context, encode time per image, and the recurrent
//! restore right after an image turn. Needs the whole GPU (the UK node
//! stopped), so it is #[ignore]. Run by `temp/nv1/nv0/run-nv0.sh`, which sets:
//!
//!   NV0_MODEL=<shard 1>  NV0_CTX=131072  NV0_STEPS=one,eight,restore,answers,long:110000
//!   LLAMA_MMPROJ_PATH=...  LLAMA_MMPROJ_SHA256=...  LLAMA_IMAGE_MAX_TOKENS=2048
//!   LLAMA_SESSION_CONTEXT_REUSE=true LLAMA_USE_MMAP=false LLAMA_TOP_K=20
//!
//! Lines `MARK <unix ms> <label>` line up with the outside VRAM sampler.
//! Lines `NV0 ...` are the results the EXECUTION table takes.

use base64::Engine as _;
use fabstir_llm_node::api::native_vision::{
    media_marker, prepare_image, IntakeLimits, PreparedImage,
};
use fabstir_llm_node::inference::llama_settings::{verify_mmproj_sha256, LlamaTuning};
use fabstir_llm_node::inference::session_reuse::ReuseOwner;
use fabstir_llm_node::inference::{
    ChatTemplate, EngineConfig, InferenceRequest, InferenceResult, LlmEngine, MmprojConfig,
    ModelConfig,
};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

fn mark(label: &str) {
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis();
    println!("MARK {ms} {label}");
}

fn vram_used() -> u64 {
    std::process::Command::new("nvidia-smi")
        .args(["--query-gpu=memory.used", "--format=csv,noheader,nounits"])
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .and_then(|s| s.lines().next().map(|l| l.trim().to_string()))
        .and_then(|s| s.parse().ok())
        .unwrap_or(0)
}

const SYSTEM: &str = "<|im_start|>system\nYou are a helpful assistant.<|im_end|>\n";

fn user_turn(images: usize, text: &str) -> String {
    // thinking off, as the node renders `thinking: disabled` for ChatML/Qwen
    format!(
        "<|im_start|>user\n{}{text}<|im_end|>\n<|im_start|>assistant\n<think>\n\n</think>\n\n",
        media_marker().repeat(images)
    )
}

/// A photo-like test picture: smooth gradients plus fine noise, so the
/// encoder gets no shortcut; `seed` makes each picture different.
fn photo(w: u32, h: u32, seed: u32) -> Vec<u8> {
    let mut x = seed.wrapping_mul(2654435761).wrapping_add(1);
    let img = image::RgbImage::from_fn(w, h, |i, j| {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        let n = (x & 31) as u8;
        image::Rgb([
            ((i * 255 / w) as u8).saturating_add(n),
            ((j * 255 / h) as u8).saturating_add(n / 2),
            (((i + j + seed) % 256) as u8).saturating_sub(n),
        ])
    });
    png(&img)
}

/// White picture with a coloured square in the middle.
fn square(colour: [u8; 3]) -> Vec<u8> {
    let img = image::RgbImage::from_fn(1280, 720, |x, y| {
        if (480..800).contains(&x) && (200..520).contains(&y) {
            image::Rgb(colour)
        } else {
            image::Rgb([255, 255, 255])
        }
    });
    png(&img)
}

/// `n` black discs in a row on white.
fn discs(n: u32) -> Vec<u8> {
    let img = image::RgbImage::from_fn(1280, 720, |x, y| {
        for k in 0..n {
            let cx = 160 + k as i64 * 200;
            let (dx, dy) = (x as i64 - cx, y as i64 - 360);
            if dx * dx + dy * dy < 60 * 60 {
                return image::Rgb([0, 0, 0]);
            }
        }
        image::Rgb([255, 255, 255])
    });
    png(&img)
}

fn png(img: &image::RgbImage) -> Vec<u8> {
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}

fn prepared(bytes: &[u8], limits: &IntakeLimits) -> Arc<PreparedImage> {
    let entry = serde_json::json!({
        "data": base64::engine::general_purpose::STANDARD.encode(bytes),
        "format": "png",
    });
    Arc::new(prepare_image(&entry, limits).expect("image prepares"))
}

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
        seed: Some(7),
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
    label: &str,
    req: InferenceRequest,
    owner: Option<&ReuseOwner>,
) -> InferenceResult {
    let images = req.images.len();
    mark(&format!("{label}:start"));
    let t = Instant::now();
    let r = engine
        .run_inference_for_session(req, None, owner.cloned())
        .await
        .expect("inference");
    let secs = t.elapsed().as_secs_f64();
    mark(&format!("{label}:end"));
    let s = engine.session_reuse_stats();
    println!(
        "NV0 {label} images={images} wall_s={secs:.2} prompt_cells={:?} generated={} tok_per_s={:.1} vram_mib={} reuse: continued={} restored={} truncated={} fresh={} reused={} decoded={} snapshots={} snapshot_bytes={} text={:?}",
        r.context_usage.as_ref().map(|u| u.prompt_tokens),
        r.tokens_generated,
        r.tokens_per_second,
        vram_used(),
        s.continued,
        s.restored,
        s.truncated,
        s.fresh,
        s.last_reused_tokens,
        s.last_decoded_prompt_tokens,
        s.snapshots,
        s.snapshot_bytes,
        r.text.chars().take(200).collect::<String>()
    );
    r
}

fn owner(n: u64) -> ReuseOwner {
    ReuseOwner::new(
        &format!("nv0-conn-{n}"),
        &format!("nv0-session-{n}"),
        9100 + n,
        &[n as u8; 32],
        Arc::new(AtomicBool::new(true)),
    )
}

fn logits_diff(a: &[f32], b: &[f32]) -> (usize, usize, f32, f32) {
    let top = |v: &[f32]| {
        v.iter()
            .enumerate()
            .max_by(|x, y| x.1.total_cmp(y.1))
            .map(|(i, _)| i)
            .unwrap_or(0)
    };
    let diffs: Vec<f32> = a.iter().zip(b.iter()).map(|(x, y)| (x - y).abs()).collect();
    let max = diffs.iter().cloned().fold(0.0f32, f32::max);
    let mean = diffs.iter().sum::<f32>() / diffs.len().max(1) as f32;
    (top(a), top(b), max, mean)
}

fn filler(tokens: usize) -> String {
    let lines = tokens / 33;
    let mut s = String::from("Below is a receiver log, for context only.\n\n");
    for i in 0..lines {
        if i == lines / 10 {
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
    s
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "NV0: needs the whole GPU and the real model; run by temp/nv1/nv0/run-nv0.sh"]
async fn nv0_real_model_probe() {
    let model = PathBuf::from(std::env::var("NV0_MODEL").expect("NV0_MODEL"));
    let ctx: usize = std::env::var("NV0_CTX")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(131072);
    let steps = std::env::var("NV0_STEPS").unwrap_or_else(|_| "one".into());
    std::env::set_var("MODEL_CHAT_TEMPLATE", "chatml");
    std::env::set_var("MAX_CONTEXT_LENGTH", ctx.to_string());
    let tuning = LlamaTuning::from_env().expect("llama settings");
    assert!(tuning.vision.enabled(), "LLAMA_MMPROJ_PATH must be set");
    let vision = tuning.vision.clone();
    println!(
        "NV0 config ctx={ctx} steps={steps} image_max_tokens={} image_min_tokens={} gpu={} vram_before_mib={}",
        vision.image_max_tokens,
        vision.image_min_tokens,
        vision.gpu,
        vram_used()
    );
    let t = Instant::now();
    verify_mmproj_sha256(
        vision.mmproj_path.as_ref().unwrap(),
        vision.mmproj_sha256.as_ref().unwrap(),
    )
    .expect("projector hash");
    println!("NV0 hash_s={:.1}", t.elapsed().as_secs_f64());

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
    let id = engine
        .load_model(ModelConfig {
            model_path: model.clone(),
            model_type: "gguf".into(),
            context_size: ctx,
            gpu_layers: 99,
            rope_freq_base: 10000.0,
            rope_freq_scale: 1.0,
            chat_template: Some(ChatTemplate::ChatML),
            encrypted: false,
            mmproj: MmprojConfig::from_settings(&vision, 4),
        })
        .await
        .expect("model and projector load");
    mark("load:end");
    println!(
        "NV0 load wall_s={:.1} vram_mib={}",
        t.elapsed().as_secs_f64(),
        vram_used()
    );
    let limits = IntakeLimits::from_settings(&vision);

    for step in steps.split(',').map(str::trim) {
        match step {
            "one" => {
                // one full-HD photo-like picture: the size of a screenshot
                let img = prepared(&photo(1920, 1080, 1), &limits);
                let sizes = engine
                    .measure_images_until(&id, &[img.clone()], Instant::now() + std::time::Duration::from_secs(60))
                    .expect("measure");
                println!("NV0 one size n_tokens={} n_pos={}", sizes[0].n_tokens, sizes[0].n_pos);
                let p = format!("{SYSTEM}{}", user_turn(1, "Describe this picture in one sentence."));
                run(&engine, "one-first-token", request(&id, &p, vec![img.clone()], 1), None).await;
                run(&engine, "one-again", request(&id, &p, vec![img], 1), None).await;
            }
            "eight" => {
                let imgs: Vec<_> = (0..8)
                    .map(|k| prepared(&photo(1920, 1080, 10 + k), &limits))
                    .collect();
                let p = format!("{SYSTEM}{}", user_turn(8, "How many pictures are there? Answer with the number."));
                run(&engine, "eight-first-token", request(&id, &p, imgs, 8), None).await;
            }
            "restore" => {
                // the D6 question on the recurrent model: an edit right after
                // an image turn restores a snapshot and cuts at a POSITION;
                // compare its first logits with a fresh read of the same prompt
                let img = prepared(&square([20, 40, 220]), &limits);
                let o = owner(1);
                let p1 = format!("{SYSTEM}{}", user_turn(1, "What colour is the square in the middle? Answer with one word."));
                let r1 = run(&engine, "restore-turn1", request(&id, &p1, vec![img.clone()], 20), Some(&o)).await;
                let base = format!("{p1}{}<|im_end|>\n", r1.text);
                let p2a = format!("{base}{}", user_turn(0, "What colour is the background? Answer with one word."));
                run(&engine, "restore-turn2", request(&id, &p2a, vec![img.clone()], 20), Some(&o)).await;
                let p2b = format!("{base}{}", user_turn(0, "Is the square bigger than the whole picture? Answer yes or no."));
                engine.test_probe().capture.store(true, Ordering::SeqCst);
                let before = engine.session_reuse_stats();
                let cut = run(&engine, "restore-edit", request(&id, &p2b, vec![img.clone()], 10), Some(&o)).await;
                let after = engine.session_reuse_stats();
                let cut_logits = engine.test_probe().data.lock().unwrap().first_logits.take().unwrap();
                let fresh = run(&engine, "restore-fresh", request(&id, &p2b, vec![img], 10), None).await;
                let fresh_logits = engine.test_probe().data.lock().unwrap().first_logits.take().unwrap();
                engine.test_probe().capture.store(false, Ordering::SeqCst);
                let (tc, tf, max, mean) = logits_diff(&cut_logits, &fresh_logits);
                println!(
                    "NV0 restore restored={} truncated={} fresh_reads={} top_cut={tc} top_fresh={tf} max_abs_diff={max:.3} mean_abs_diff={mean:.4} same_text={} cut={:?} fresh={:?}",
                    after.restored - before.restored,
                    after.truncated - before.truncated,
                    after.fresh - before.fresh,
                    cut.text == fresh.text,
                    cut.text,
                    fresh.text
                );
            }
            "answers" => {
                for (label, img, q) in [
                    ("answer-colour", square([200, 30, 30]), "What colour is the square in the middle? Answer with one word."),
                    ("answer-count", discs(5), "How many black circles are in the picture? Answer with the number only."),
                ] {
                    let img = prepared(&img, &limits);
                    let p = format!("{SYSTEM}{}", user_turn(1, q));
                    run(&engine, label, request(&id, &p, vec![img], 10), None).await;
                }
            }
            s if s.starts_with("long:") => {
                // a long chat with two pictures in it, read in full: the worst
                // first-token wait after an idle drop or a window step
                let n: usize = s["long:".len()..].parse().expect("long:<tokens>");
                let imgs = vec![
                    prepared(&photo(1920, 1080, 101), &limits),
                    prepared(&photo(1920, 1080, 102), &limits),
                ];
                let p = format!(
                    "{SYSTEM}{}",
                    user_turn(2, &format!("{}\nWhat is the maintenance code for station ZULU-7? Answer with the number only.", filler(n)))
                );
                run(&engine, &format!("long{n}-first-token"), request(&id, &p, imgs, 8), None).await;
            }
            "files" => {
                // real pictures with real questions (NV0_FILES and NV0_FILE_QUESTIONS, both
                // separated by '|'); the whole answer is printed for a person to judge
                let files = std::env::var("NV0_FILES").expect("NV0_FILES");
                let questions = std::env::var("NV0_FILE_QUESTIONS").expect("NV0_FILE_QUESTIONS");
                for (k, (file, q)) in files.split('|').zip(questions.split('|')).enumerate() {
                    let bytes = std::fs::read(file).expect("image file");
                    let img = prepared(&bytes, &limits);
                    let p = format!("{SYSTEM}{}", user_turn(1, q));
                    let r = run(&engine, &format!("file{k}"), request(&id, &p, vec![img], 700), None).await;
                    println!("NV0 file{k} FULL ANSWER >>>\n{}\n<<<", r.text);
                }
            }
            "text" => {
                // one text-only question, to see reply speed and quality without images
                let q = "A caesium clock drifts linearly by 3 ns per day and a GNSS disciplined oscillator has white phase noise of 5 ns RMS. After how many days of holdover does the caesium's accumulated drift exceed three times the GNSS noise? Show the working in three lines.";
                let p = format!("{SYSTEM}{}", user_turn(0, q));
                let r = run(&engine, "text", request(&id, &p, vec![], 400), None).await;
                println!("NV0 text FULL ANSWER >>>\n{}\n<<<", r.text);
            }
            other => panic!("unknown step {other}"),
        }
    }
    println!("NV0 done vram_mib={}", vram_used());
}
