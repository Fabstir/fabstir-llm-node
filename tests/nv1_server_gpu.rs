// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! NV1 builder D: image turns end to end through the real `ApiServer` and a
//! real engine (small test model with its projector, reuse on, ChatML):
//! encrypted socket in, encrypted chunks out, the stored history after.
//!
//! Needs the GPU and models/qwen3vl-2b-test, so every test is #[ignore];
//! run them one at a time:
//!
//!   timeout 1200 cargo test -j 4 --test nv1_server_gpu -- --ignored --test-threads=1 s01

use base64::Engine as _;
use fabstir_llm_node::api::image_input::IMAGE_INPUT_UNAVAILABLE;
use fabstir_llm_node::api::native_vision::media_marker;
use fabstir_llm_node::api::server::ApiServer;
use fabstir_llm_node::crypto::{decrypt_with_aead, derive_shared_key, encrypt_with_aead};
use fabstir_llm_node::inference::llama_settings::{LlamaTuning, VisionSettings};
use fabstir_llm_node::inference::{
    ChatTemplate, EngineConfig, LlmEngine, MmprojConfig, ModelConfig,
};
use futures::{SinkExt, StreamExt};
use k256::ecdsa::{signature::Signer, SigningKey};
use k256::SecretKey;
use rand::rngs::OsRng;
use serde_json::{json, Value};
use sha2::Digest;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio_tungstenite::tungstenite::Message;

type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

const N_CTX: usize = 8192;
const Q1: &str = "What colour is the square in the middle? Answer with one word.";
const Q_BG: &str = "What colour is the background? Answer with one word.";

fn path(file: &str) -> PathBuf {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("models/qwen3vl-2b-test")
        .join(file);
    assert!(p.exists(), "{} missing", p.display());
    p
}

fn vision_settings() -> VisionSettings {
    VisionSettings {
        mmproj_path: Some(path("mmproj-Qwen3VL-2B-Instruct-F16.gguf")),
        image_min_tokens: 256,
        image_max_tokens: 1024,
        ..VisionSettings::default()
    }
}

async fn engine() -> (Arc<LlmEngine>, String) {
    std::env::set_var("MODEL_CHAT_TEMPLATE", "chatml");
    std::env::remove_var("MODEL_STOP_TOKENS");
    let model = path("Qwen3VL-2B-Instruct-Q8_0.gguf");
    let mut engine = LlmEngine::new(EngineConfig {
        models_directory: model.parent().unwrap().to_path_buf(),
        max_context_length: N_CTX,
        gpu_layers: 99,
        batch_size: 512,
        ..EngineConfig::default()
    })
    .await
    .unwrap();
    engine.set_tuning(LlamaTuning {
        session_context_reuse: true,
        vision: vision_settings(),
        ..LlamaTuning::default()
    });
    let id = engine
        .load_model(ModelConfig {
            model_path: model,
            model_type: "gguf".into(),
            context_size: N_CTX,
            gpu_layers: 99,
            rope_freq_base: 10000.0,
            rope_freq_scale: 1.0,
            chat_template: Some(ChatTemplate::ChatML),
            encrypted: false,
            mmproj: MmprojConfig::from_settings(&vision_settings(), 4),
        })
        .await
        .expect("model loads");
    (Arc::new(engine), id)
}

/// A 320 x 240 PNG, white, with a blue 160 x 120 square in the middle.
fn blue_square_png() -> Vec<u8> {
    let img = image::RgbImage::from_fn(320, 240, |x, y| {
        if (80..240).contains(&x) && (60..180).contains(&y) {
            image::Rgb([20, 40, 220])
        } else {
            image::Rgb([255, 255, 255])
        }
    });
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}

/// Card memory in use (MiB), sampled every 250 ms until dropped; the peak.
struct Vram {
    stop: Arc<AtomicBool>,
    peak: Arc<AtomicU64>,
    before: u64,
}

fn vram_used() -> u64 {
    let out = std::process::Command::new("nvidia-smi")
        .args(["--query-gpu=memory.used", "--format=csv,noheader,nounits"])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
        .unwrap_or_default();
    out.lines()
        .next()
        .and_then(|l| l.trim().parse().ok())
        .unwrap_or(0)
}

impl Vram {
    fn start() -> Self {
        let (stop, peak) = (
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicU64::new(0)),
        );
        let (s, p) = (stop.clone(), peak.clone());
        std::thread::spawn(move || {
            while !s.load(Ordering::SeqCst) {
                p.fetch_max(vram_used(), Ordering::SeqCst);
                std::thread::sleep(Duration::from_millis(250));
            }
        });
        Self {
            stop,
            peak,
            before: vram_used(),
        }
    }
}

impl Drop for Vram {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        eprintln!(
            "VRAM before {} MiB, peak {} MiB",
            self.before,
            self.peak.load(Ordering::SeqCst)
        );
    }
}

/// A served native server with the real engine.
struct Rig {
    server: Arc<ApiServer>,
    engine: Arc<LlmEngine>,
    model: String,
    port: u16,
    node: SecretKey,
}

async fn rig() -> Rig {
    let (engine, model) = engine().await;
    let node = SecretKey::random(&mut OsRng);
    let mut server = ApiServer::new_for_test();
    server.set_node_private_key_for_test(node.to_bytes().into());
    let server = Arc::new(server);
    server.set_engine(engine.clone()).await;
    server.set_default_model_id(model.clone()).await;
    assert!(server.native_image_host().await, "the projector is loaded");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let router = ApiServer::create_router(server.clone());
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    Rig {
        server,
        engine,
        model,
        port,
        node,
    }
}

async fn connect(port: u16) -> Ws {
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://127.0.0.1:{port}/v1/ws"))
        .await
        .expect("connects");
    let _welcome = tokio::time::timeout(Duration::from_secs(5), ws.next()).await;
    ws
}

async fn next_json(ws: &mut Ws, secs: u64) -> Option<Value> {
    tokio::time::timeout(Duration::from_secs(secs), async {
        while let Some(Ok(frame)) = ws.next().await {
            if let Message::Text(t) = frame {
                if let Ok(v) = serde_json::from_str::<Value>(&t) {
                    return Some(v);
                }
            }
        }
        None
    })
    .await
    .ok()
    .flatten()
}

async fn encrypted_init(rig: &Rig, ws: &mut Ws, job: u64) -> [u8; 32] {
    let key = [0x37u8; 32];
    let client = SecretKey::random(&mut OsRng);
    let shared = derive_shared_key(
        rig.node.public_key().to_sec1_bytes().as_ref(),
        &client.to_bytes(),
    )
    .unwrap();
    let inner = json!({"jobId": job.to_string(), "modelName": rig.model,
                       "sessionKey": format!("0x{}", hex::encode(key)), "pricePerToken": 904});
    let nonce = [5u8; 24];
    let ct = encrypt_with_aead(inner.to_string().as_bytes(), &nonce, b"", &shared).unwrap();
    let sig: k256::ecdsa::Signature = SigningKey::random(&mut OsRng).sign(&ct);
    let mut sig65 = [0u8; 65];
    sig65[..64].copy_from_slice(&sig.to_bytes());
    let init = json!({"type": "encrypted_session_init", "id": "init", "session_id": format!("s-{job}"),
        "payload": {"ephPubHex": format!("0x{}", hex::encode(client.public_key().to_sec1_bytes())),
                    "ciphertextHex": format!("0x{}", hex::encode(&ct)),
                    "nonceHex": format!("0x{}", hex::encode(nonce)),
                    "signatureHex": format!("0x{}", hex::encode(sig65)), "aadHex": ""}});
    ws.send(Message::Text(init.to_string())).await.unwrap();
    loop {
        let v = next_json(ws, 10).await.expect("init ack");
        if v["type"] == "session_init_ack" {
            return key;
        }
        assert_ne!(v["type"], "error", "init refused: {v}");
    }
}

/// What came back for one message.
#[derive(Debug)]
struct Turn {
    reply: String,
    chunk_tokens: u64,
    end: Value,
    frames: Vec<String>,
}

/// One encrypted chat message; collects the decrypted reply and stream_end.
async fn chat(
    ws: &mut Ws,
    key: &[u8; 32],
    job: u64,
    id: &str,
    mut body: Value,
    model: &str,
) -> Turn {
    body["model"] = json!(model);
    body["max_tokens"] = json!(16);
    body["temperature"] = json!(0.0);
    let nonce: [u8; 24] = rand::random();
    let ct = encrypt_with_aead(body.to_string().as_bytes(), &nonce, b"", key).unwrap();
    let msg = json!({"type": "encrypted_message", "id": id, "session_id": format!("s-{job}"),
        "payload": {"ciphertextHex": hex::encode(ct), "nonceHex": hex::encode(nonce), "aadHex": ""}});
    ws.send(Message::Text(msg.to_string())).await.unwrap();
    let (mut reply, mut chunk_tokens, mut frames) = (String::new(), 0u64, Vec::new());
    loop {
        let v = next_json(ws, 180)
            .await
            .unwrap_or_else(|| panic!("no stream_end for {id}"));
        frames.push(v.to_string());
        if v["type"] == "encrypted_chunk" && v["id"] == id {
            let p = &v["payload"];
            let h = |k: &str| hex::decode(p[k].as_str().unwrap()).unwrap();
            let text = decrypt_with_aead(&h("ciphertextHex"), &h("nonceHex"), &h("aadHex"), key)
                .expect("chunk decrypts");
            reply.push_str(&String::from_utf8(text).unwrap());
            chunk_tokens += v["tokens"].as_u64().unwrap_or(0);
        } else if v["type"] == "stream_end" && v["id"] == id {
            let turn = Turn {
                reply,
                chunk_tokens,
                end: v,
                frames,
            };
            eprintln!(
                "[{id}] reply {:?}, chunk tokens {}, stream_end {}",
                turn.reply, turn.chunk_tokens, turn.end
            );
            return turn;
        } else if v["type"] == "error" && v["id"] == id {
            panic!("{id} refused: {v}");
        }
    }
}

/// The stored history of `s-<job>`: (role, text, images held at it) per
/// message, polled until it has `want` messages (the store follows stream_end).
async fn stored(server: &ApiServer, job: u64, want: usize) -> Vec<(String, String, usize)> {
    for _ in 0..100 {
        let session = server
            .session_store()
            .read()
            .await
            .get_session(key_of_job(server, job).await.as_str())
            .await;
        if let Some(s) = session {
            let msgs = s.get_all_messages();
            if msgs.len() == want {
                return msgs
                    .iter()
                    .enumerate()
                    .map(|(i, m)| {
                        let n = s.history_images.get(&i).map_or(0, |v| v.len());
                        (m.role.clone(), m.content.clone(), n)
                    })
                    .collect();
            }
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("s-{job} never held {want} messages");
}

fn image_entry(png: &[u8]) -> Value {
    json!([{"data": base64::engine::general_purpose::STANDARD.encode(png), "format": "png"}])
}

/// s01's turn: an encrypted session with the blue square and Q1.
async fn first_turn(rig: &Rig, job: u64) -> (Ws, [u8; 32], Turn) {
    let mut ws = connect(rig.port).await;
    let key = encrypted_init(rig, &mut ws, job).await;
    let turn = chat(
        &mut ws,
        &key,
        job,
        "e-1",
        json!({"prompt": Q1, "images": image_entry(&blue_square_png())}),
        &rig.model,
    )
    .await;
    (ws, key, turn)
}

fn has_word(text: &str, word: &str) -> bool {
    text.to_lowercase().contains(word)
}

#[tokio::test]
#[ignore]
async fn s01_image_turn_answers_from_the_picture() {
    let _vram = Vram::start();
    let rig = rig().await;
    let job = 6101;
    let (_ws, _key, t) = first_turn(&rig, job).await;
    assert!(has_word(&t.reply, "blue"), "reply: {:?}", t.reply);
    let usage = &t.end["usage"];
    assert!(
        usage["image_tokens"].as_u64().unwrap_or(0) > 0,
        "usage: {usage}"
    );
    assert!(
        t.frames.iter().all(|f| !f.contains("vlm_tokens")),
        "no sidecar tokens anywhere"
    );
    let tracked = rig.server.tracked_tokens_for_test(job).await;
    eprintln!(
        "tracked {tracked}, chunk tokens {}, stream_end tokens_used {}",
        t.chunk_tokens, t.end["tokens_used"]
    );
    assert!(t.chunk_tokens > 0);
    assert_eq!(
        tracked, t.chunk_tokens,
        "only the reply's tokens are billed"
    );
    let history = stored(&rig.server, job, 2).await;
    eprintln!("stored: {history:?}");
    assert_eq!(history[0].2, 1, "the image is held at message 0");
}

#[tokio::test]
#[ignore]
async fn s02_follow_up_sees_the_held_image() {
    let _vram = Vram::start();
    let rig = rig().await;
    let job = 6102;
    let (mut ws, key, t1) = first_turn(&rig, job).await;
    stored(&rig.server, job, 2).await;
    let continued = rig.engine.session_reuse_stats().continued;
    let prompt = format!("User: {Q1}\n\nAssistant: {}\n\nUser: {Q_BG}", t1.reply);
    let t2 = chat(
        &mut ws,
        &key,
        job,
        "e-2",
        json!({"prompt": prompt}),
        &rig.model,
    )
    .await;
    let stats = rig.engine.session_reuse_stats();
    eprintln!(
        "reuse: continued {} -> {}, reused {}, decoded {}",
        continued, stats.continued, stats.last_reused_tokens, stats.last_decoded_prompt_tokens
    );
    assert!(has_word(&t2.reply, "white"), "reply: {:?}", t2.reply);
    assert!(stats.continued > continued, "the kept context continued");
    let history = stored(&rig.server, job, 4).await;
    eprintln!("stored: {history:?}");
    assert_eq!(history[0].2, 1, "the image stays at message 0");
    assert_eq!(history[2].2, 0);
    assert_eq!(
        rig.server.tracked_tokens_for_test(job).await,
        t1.chunk_tokens + t2.chunk_tokens
    );
}

#[tokio::test]
#[ignore]
async fn s03_regenerate_carries_the_image_over() {
    let _vram = Vram::start();
    let rig = rig().await;
    let job = 6103;
    let (mut ws, key, t1) = first_turn(&rig, job).await;
    stored(&rig.server, job, 2).await;
    // reconcile_transcript: no Assistant label and exactly the stored first
    // message = a first-turn regenerate (history cut to 0)
    let t2 = chat(&mut ws, &key, job, "e-2", json!({"prompt": Q1}), &rig.model).await;
    assert!(
        has_word(&t2.reply, "blue"),
        "reply: {:?} (first: {:?})",
        t2.reply,
        t1.reply
    );
    assert_eq!(
        t2.end["usage"]["images_carried"],
        json!(1),
        "usage: {}",
        t2.end["usage"]
    );
    let history = stored(&rig.server, job, 2).await;
    eprintln!("stored: {history:?}");
    assert_eq!(
        history[0].2, 1,
        "the carried image is stored with the redone message"
    );
}

#[tokio::test]
#[ignore]
async fn s04_an_edit_does_not_carry_it() {
    let _vram = Vram::start();
    let rig = rig().await;
    // A: an edit of the FIRST message (different text, no images)
    let job = 6104;
    let (mut ws, key, _t1) = first_turn(&rig, job).await;
    stored(&rig.server, job, 2).await;
    let edit = "What shape is in the middle? Answer with one word.";
    let ta = chat(
        &mut ws,
        &key,
        job,
        "e-2",
        json!({"prompt": edit}),
        &rig.model,
    )
    .await;
    let carried = ta.end["usage"]["images_carried"].as_u64().unwrap_or(0);
    let history = stored(&rig.server, job, 4).await;
    eprintln!("A (first-message edit): carried {carried}, stored {history:?}");
    assert_eq!(carried, 0, "an edit carries nothing");
    // reconcile_transcript cannot tell a first-message edit from a client
    // that sends only its new message: no cut, the turn is a follow-up, so
    // the image stays at message 0 and stays in the window (see SUMMARY.md)
    assert_eq!(history.len(), 4, "not cut: a follow-up");
    drop(ws);

    // B: an edit the node CAN recognise: the image message is the second
    // one, and the client goes back to it with different text
    let job = 6114;
    let mut ws = connect(rig.port).await;
    let key = encrypted_init(&rig, &mut ws, job).await;
    let q0 = "Say hello in one word.";
    let t0 = chat(&mut ws, &key, job, "b-1", json!({"prompt": q0}), &rig.model).await;
    let p1 = format!("User: {q0}\n\nAssistant: {}\n\nUser: {Q1}", t0.reply);
    let t1 = chat(
        &mut ws,
        &key,
        job,
        "b-2",
        json!({"prompt": p1, "images": image_entry(&blue_square_png())}),
        &rig.model,
    )
    .await;
    assert!(has_word(&t1.reply, "blue"), "{:?}", t1.reply);
    assert_eq!(stored(&rig.server, job, 4).await[2].2, 1);
    let pe = format!(
        "User: {q0}\n\nAssistant: {}\n\nUser: Name a primary colour. Answer with one word.",
        t0.reply
    );
    let te = chat(&mut ws, &key, job, "b-3", json!({"prompt": pe}), &rig.model).await;
    let history = stored(&rig.server, job, 4).await;
    eprintln!(
        "B (edit of the image message): usage {}, stored {history:?}",
        te.end["usage"]
    );
    assert_eq!(te.end["usage"]["images_carried"].as_u64().unwrap_or(0), 0);
    assert!(
        te.end["usage"].get("image_tokens").is_none(),
        "the model is shown no image"
    );
    assert!(
        history.iter().all(|m| m.2 == 0),
        "no message holds an image"
    );
}

#[tokio::test]
#[ignore]
async fn s05_plaintext_images_are_refused() {
    let _vram = Vram::start();
    let rig = rig().await;
    let job = 6105;
    let mut ws = connect(rig.port).await;
    ws.send(Message::Text(
        json!({"type": "session_init", "id": "init", "job_id": job,
        "session_id": format!("s-{job}"), "chain_id": 84532})
        .to_string(),
    ))
    .await
    .unwrap();
    while next_json(&mut ws, 10).await.expect("ack")["type"] != "session_init_ack" {}
    ws.send(Message::Text(
        json!({"type": "prompt", "id": "p-1", "prompt": Q1, "model": rig.model,
        "session_id": format!("s-{job}"), "images": image_entry(&blue_square_png())})
        .to_string(),
    ))
    .await
    .unwrap();
    let refused = loop {
        let v = next_json(&mut ws, 30).await.expect("a reply");
        if v["id"] == "p-1" && (v["type"] == "error" || v["type"] == "stream_end") {
            break v;
        }
    };
    eprintln!("refusal: {refused}");
    assert_eq!(refused["code"], IMAGE_INPUT_UNAVAILABLE);
    let end = next_json(&mut ws, 5).await.expect("stream_end");
    assert_eq!(
        (end["type"].as_str(), end["tokens_used"].as_u64()),
        (Some("stream_end"), Some(0))
    );
    assert_eq!(
        rig.server.tracked_tokens_for_test(job).await,
        0,
        "nothing billed"
    );
}

#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Captured {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
#[ignore]
async fn s06_no_log_line_carries_the_image() {
    let captured = Captured::default();
    let writer = captured.clone();
    tracing::subscriber::set_global_default(
        tracing_subscriber::fmt()
            .with_max_level(tracing::Level::TRACE)
            .with_ansi(false)
            .with_writer(move || writer.clone())
            .finish(),
    )
    .unwrap();
    // fd 2 (llama.cpp and ggml write there) to a file for the whole run
    let err_path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("temp/nv1/builder-d/s06-stderr.log");
    let err_file = std::fs::File::create(&err_path).unwrap();
    let saved = unsafe { libc::dup(2) };
    assert!(saved >= 0);
    unsafe { libc::dup2(std::os::fd::AsRawFd::as_raw_fd(&err_file), 2) };
    let outcome = async {
        let rig = rig().await;
        let job = 6106;
        let (_ws, _key, t) = first_turn(&rig, job).await;
        stored(&rig.server, job, 2).await;
        t
    }
    .await;
    unsafe {
        libc::dup2(saved, 2);
        libc::close(saved);
    }
    let png = blue_square_png();
    let b64 = base64::engine::general_purpose::STANDARD.encode(&png);
    let digest = hex::encode(sha2::Sha256::digest(&png));
    let logs = String::from_utf8_lossy(&captured.0.lock().unwrap()).into_owned();
    let stderr = std::fs::read_to_string(&err_path).unwrap();
    eprintln!(
        "reply {:?}; tracing {} bytes, stderr {} bytes",
        outcome.reply,
        logs.len(),
        stderr.len()
    );
    assert!(logs.contains("[NV3]"), "the intake logged its counts");
    assert!(has_word(&outcome.reply, "blue"));
    for (name, text) in [("tracing", &logs), ("stderr", &stderr)] {
        assert!(!text.contains(&b64[..40]), "{name}: base64 of the image");
        assert!(
            !text.contains(&b64[b64.len() / 2..b64.len() / 2 + 40]),
            "{name}: base64 (middle)"
        );
        assert!(!text.contains(&digest[..16]), "{name}: the digest");
        assert!(!text.contains(media_marker()), "{name}: the media marker");
    }
}

// ---- NV5 review fixes (builder E) ----

/// The long "not available" form of the page's attachment line.
const LONG: &str = "[Attached image: photo.png (the image is not available in this session)]";
/// A fenced code block with three blank lines inside it.
const CODE: &str = "Why does this print twice?\n```\nx = 1\n\n\n\nprint(x)\n```";

#[tokio::test]
#[ignore]
async fn s07_image_turn_waits_behind_a_busy_model() {
    // review item 1: another chat holds the model for longer than the old
    // 30 s measurement deadline; the image turn waits, as a text turn does
    let _vram = Vram::start();
    let rig = rig().await;
    let engine = rig.engine.clone();
    let holder = std::thread::spawn(move || engine.hold_models_for_test(Duration::from_secs(35)));
    tokio::time::sleep(Duration::from_millis(500)).await;
    let started = std::time::Instant::now();
    let (_ws, _key, t) = first_turn(&rig, 6107).await;
    eprintln!("answered after {} ms", started.elapsed().as_millis());
    holder.join().unwrap();
    assert!(started.elapsed() >= Duration::from_secs(30), "it waited");
    assert!(has_word(&t.reply, "blue"), "reply: {:?}", t.reply);
}

/// Plans the regenerate of the first message (the cut) and drops the turn
/// without storing it: what an error, a cancel before the first token or an
/// empty reply leave behind.
async fn failed_regenerate(rig: &Rig, job: u64, key: &[u8; 32]) {
    let alive = Arc::new(AtomicBool::new(true));
    let turn = rig
        .server
        .session_turn_native(
            "conn-x",
            Some(&format!("s-{job}")),
            Some(&key_of_job(&rig.server, job).await),
            Some(job),
            Some(key),
            true,
            &rig.model,
            Q1,
            &alive,
            0,
            None,
            Some(Vec::new()),
        )
        .await
        .expect("planned");
    assert_eq!(
        turn.native.as_ref().unwrap().carried,
        1,
        "the regenerate carries"
    );
    drop(turn);
}

#[tokio::test]
#[ignore]
async fn s08_a_failed_regenerate_keeps_its_images_for_the_retry() {
    // review item 2
    let _vram = Vram::start();
    let rig = rig().await;
    let job = 6108;
    let (mut ws, key, _t1) = first_turn(&rig, job).await;
    stored(&rig.server, job, 2).await;
    failed_regenerate(&rig, job, &key).await;
    assert!(
        rig.server.held_image_bytes() > 0,
        "the cut images wait for the retry"
    );
    let t = chat(&mut ws, &key, job, "e-2", json!({"prompt": Q1}), &rig.model).await;
    assert_eq!(
        t.end["usage"]["images_carried"],
        json!(1),
        "usage: {}",
        t.end["usage"]
    );
    assert!(has_word(&t.reply, "blue"), "reply: {:?}", t.reply);
    let history = stored(&rig.server, job, 2).await;
    assert_eq!(history[0].2, 1, "stored with the retried message");
}

#[tokio::test]
#[ignore]
async fn s09_a_different_message_after_a_failed_regenerate_drops_them() {
    // review item 2: the pending images go, and the host count with them
    let _vram = Vram::start();
    let rig = rig().await;
    let job = 6109;
    let (mut ws, key, _t1) = first_turn(&rig, job).await;
    stored(&rig.server, job, 2).await;
    failed_regenerate(&rig, job, &key).await;
    assert!(rig.server.held_image_bytes() > 0, "pending");
    let other = "Name a primary colour. Answer with one word.";
    // the next message is planned (and, say, fails too): the pending images
    // go at once, not only when a turn is stored
    let alive = Arc::new(AtomicBool::new(true));
    let turn = rig
        .server
        .session_turn_native(
            "conn-x",
            Some(&format!("s-{job}")),
            Some(&key_of_job(&rig.server, job).await),
            Some(job),
            Some(&key),
            true,
            &rig.model,
            other,
            &alive,
            0,
            None,
            Some(Vec::new()),
        )
        .await
        .expect("planned");
    assert_eq!(turn.native.as_ref().unwrap().carried, 0);
    drop(turn);
    assert_eq!(rig.server.held_image_bytes(), 0, "dropped by the planning");
    let t = chat(
        &mut ws,
        &key,
        job,
        "e-2",
        json!({"prompt": other}),
        &rig.model,
    )
    .await;
    assert!(
        t.end["usage"].get("images_carried").is_none(),
        "{}",
        t.end["usage"]
    );
    assert!(
        t.end["usage"].get("image_tokens").is_none(),
        "{}",
        t.end["usage"]
    );
    let history = stored(&rig.server, job, 2).await;
    assert!(history.iter().all(|m| m.2 == 0), "{history:?}");
    assert_eq!(rig.server.held_image_bytes(), 0, "uncounted");
}

#[tokio::test]
#[ignore]
async fn s10_a_code_block_is_stored_unchanged_in_a_chat_with_images() {
    // review item 3
    let _vram = Vram::start();
    let rig = rig().await;
    let job = 6110;
    let (mut ws, key, t1) = first_turn(&rig, job).await;
    stored(&rig.server, job, 2).await;
    let prompt = format!("User: {Q1}\n\nAssistant: {}\n\nUser: {CODE}", t1.reply);
    chat(
        &mut ws,
        &key,
        job,
        "e-2",
        json!({"prompt": prompt}),
        &rig.model,
    )
    .await;
    let history = stored(&rig.server, job, 4).await;
    eprintln!("stored: {history:?}");
    assert!(history[2].1.ends_with(CODE), "{:?}", history[2].1);
}

#[tokio::test]
#[ignore]
async fn s11_a_cut_that_removes_every_image_keeps_the_long_form() {
    // review item 5: the strip is decided from the chat after the cut
    let _vram = Vram::start();
    let rig = rig().await;
    let job = 6111;
    let mut ws = connect(rig.port).await;
    let key = encrypted_init(&rig, &mut ws, job).await;
    let q0 = "Say hello in one word.";
    let t0 = chat(&mut ws, &key, job, "b-1", json!({"prompt": q0}), &rig.model).await;
    let p1 = format!("User: {q0}\n\nAssistant: {}\n\nUser: {Q1}", t0.reply);
    chat(
        &mut ws,
        &key,
        job,
        "b-2",
        json!({"prompt": p1, "images": image_entry(&blue_square_png())}),
        &rig.model,
    )
    .await;
    assert_eq!(stored(&rig.server, job, 4).await[2].2, 1);
    let edit = format!(
        "User: {q0}\n\nAssistant: {}\n\nUser: {LONG}\nName a primary colour. Answer with one word.",
        t0.reply
    );
    chat(
        &mut ws,
        &key,
        job,
        "b-3",
        json!({"prompt": edit}),
        &rig.model,
    )
    .await;
    let history = stored(&rig.server, job, 4).await;
    eprintln!("stored: {history:?}");
    assert!(
        history.iter().all(|m| m.2 == 0),
        "the cut removed the image"
    );
    assert!(
        history[2].1.contains(LONG),
        "nothing is held, so the line is true and stays: {:?}",
        history[2].1
    );
}

/// SI1: the state key the node derived for job `job`'s socket session (the
/// job and the signer the init recovered), found in the store.
async fn key_of_job(server: &ApiServer, job: u64) -> fabstir_llm_node::api::session_scope::StateKey {
    let store = server.session_store().read().await;
    let id = store
        .get_all_sessions()
        .await
        .into_iter()
        .map(|s| s.id.clone())
        .find(|id| fabstir_llm_node::api::session_scope::job_of_key(id) == Some(job))
        .unwrap_or_default();
    let owner = id.split_once('@').map(|(_, o)| o.to_string()).unwrap_or_default();
    fabstir_llm_node::api::session_scope::StateKey::for_test(Some(job), &owner)
}
