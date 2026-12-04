// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! Shared fixtures for the NV3/NV4 tests: real images through the real
//! intake, held images counted against a host budget, sessions, and an
//! encrypted WebSocket client for the socket rows.

#![allow(dead_code)]

use base64::Engine as _;
use fabstir_llm_node::api::native_vision::{
    prepare_images, HeldImage, HostImageBytes, IntakeLimits, PreparedImage,
};
use fabstir_llm_node::api::server::ApiServer;
use fabstir_llm_node::crypto::{derive_shared_key, encrypt_with_aead};
use fabstir_llm_node::inference::llama_settings::VisionSettings;
use fabstir_llm_node::inference::vision_prompt::ImageSize;
use fabstir_llm_node::job_processor::Message;
use futures::{SinkExt, StreamExt};
use k256::ecdsa::{signature::Signer, SigningKey};
use k256::SecretKey;
use rand::rngs::OsRng;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;
use tokio_tungstenite::tungstenite::Message as WsMessage;

pub type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// The model the test seam marks as reading images.
pub const VISION_MODEL: &str = "nv-vision-model";
/// Each image measures as this many cells in the seam.
pub const SEAM_SIZE: ImageSize = ImageSize {
    n_tokens: 300,
    n_pos: 20,
};

pub fn m(role: &str, content: &str) -> Message {
    Message {
        role: role.into(),
        content: content.into(),
        timestamp: None,
    }
}

/// A `w x h` PNG of one colour, as bytes.
pub fn png(w: u32, h: u32, rgb: [u8; 3]) -> Vec<u8> {
    let img = image::RgbImage::from_pixel(w, h, image::Rgb(rgb));
    let mut out = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb8(img)
        .write_to(&mut out, image::ImageFormat::Png)
        .unwrap();
    out.into_inner()
}

pub fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

/// An `images` entry as the SDK sends it.
pub fn entry(bytes: &[u8]) -> Value {
    json!({"data": b64(bytes), "format": "png"})
}

pub fn limits() -> IntakeLimits {
    IntakeLimits::from_settings(&VisionSettings::default())
}

/// A prepared image through the real intake.
pub fn prepared(w: u32, h: u32, rgb: [u8; 3]) -> PreparedImage {
    prepare_images(&[entry(&png(w, h, rgb))], &limits())
        .unwrap()
        .remove(0)
}

/// A held image of `w x h` pixels, counted against `host`.
pub fn held(host: &HostImageBytes, w: u32, h: u32, n_tokens: usize) -> HeldImage {
    let image = Arc::new(prepared(w, h, [200, 30, 30]));
    let counted = host
        .try_reserve(image.rgb.len())
        .expect("under the host cap");
    HeldImage::new(
        image,
        ImageSize {
            n_tokens,
            n_pos: 10,
        },
        counted,
    )
}

/// A server whose `VISION_MODEL` reads images (the seam; no projector loaded).
pub fn native_server() -> ApiServer {
    let mut server = ApiServer::new_for_test();
    server.set_native_image_model_for_test(VISION_MODEL, SEAM_SIZE);
    server
}

pub async fn serve(server: ApiServer) -> (Arc<ApiServer>, u16) {
    let server = Arc::new(server);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let router = ApiServer::create_router(server.clone());
    tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    (server, port)
}

pub async fn connect(port: u16) -> Ws {
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://127.0.0.1:{port}/v1/ws"))
        .await
        .expect("connects");
    let _welcome = tokio::time::timeout(Duration::from_secs(5), ws.next()).await;
    ws
}

pub async fn next_json(ws: &mut Ws, secs: u64) -> Option<Value> {
    tokio::time::timeout(Duration::from_secs(secs), async {
        while let Some(Ok(frame)) = ws.next().await {
            if let WsMessage::Text(t) = frame {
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

pub async fn wait_for(ws: &mut Ws, secs: u64, want: impl Fn(&Value) -> bool) -> Option<Value> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(secs);
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        if left.is_zero() {
            return None;
        }
        let frame = next_json(ws, left.as_secs().max(1)).await?;
        if want(&frame) {
            return Some(frame);
        }
    }
}

/// The first reply to request `id`: an error frame or a stream_end.
pub async fn reply_to(ws: &mut Ws, id: &str) -> Value {
    wait_for(ws, 30, |v| {
        v["id"] == id && (v["type"] == "error" || v["type"] == "stream_end")
    })
    .await
    .unwrap_or_else(|| panic!("no reply to {id}"))
}

pub async fn plaintext_init(ws: &mut Ws, job: u64) {
    ws.send(WsMessage::Text(
        json!({"type": "session_init", "id": "init", "job_id": job, "session_id": format!("s-{job}"), "chain_id": 84532})
            .to_string(),
    ))
    .await
    .unwrap();
    assert!(
        wait_for(ws, 5, |v| v["type"] == "session_init_ack")
            .await
            .is_some(),
        "the init is acknowledged"
    );
}

/// An encrypted session for `job` on a server built with
/// `set_node_private_key_for_test(node_priv)`. Returns the session key.
pub async fn encrypted_init(ws: &mut Ws, node_secret: &SecretKey, job: u64) -> [u8; 32] {
    let session_key = [0x37u8; 32];
    let client_secret = SecretKey::random(&mut OsRng);
    let shared = derive_shared_key(
        node_secret.public_key().to_sec1_bytes().as_ref(),
        &client_secret.to_bytes(),
    )
    .unwrap();
    let inner = json!({
        "jobId": job.to_string(),
        "modelName": VISION_MODEL,
        "sessionKey": format!("0x{}", hex::encode(session_key)),
        "pricePerToken": 904,
    });
    let nonce = [5u8; 24];
    let ciphertext = encrypt_with_aead(inner.to_string().as_bytes(), &nonce, b"", &shared).unwrap();
    let signature: k256::ecdsa::Signature = SigningKey::random(&mut OsRng).sign(&ciphertext);
    let mut sig = [0u8; 65];
    sig[..64].copy_from_slice(&signature.to_bytes());
    ws.send(WsMessage::Text(
        json!({
            "type": "encrypted_session_init",
            "id": "init",
            "session_id": format!("s-{job}"),
            "payload": {
                "ephPubHex": format!("0x{}", hex::encode(client_secret.public_key().to_sec1_bytes())),
                "ciphertextHex": format!("0x{}", hex::encode(&ciphertext)),
                "nonceHex": format!("0x{}", hex::encode(nonce)),
                "signatureHex": format!("0x{}", hex::encode(sig)),
                "aadHex": "",
            },
        })
        .to_string(),
    ))
    .await
    .unwrap();
    assert!(
        wait_for(ws, 5, |v| v["type"] == "session_init_ack")
            .await
            .is_some(),
        "the encrypted init succeeds"
    );
    session_key
}

/// Send an encrypted chat message with `body` (prompt, images, model ...).
pub async fn send_encrypted(ws: &mut Ws, key: &[u8; 32], job: u64, id: &str, body: Value) {
    let nonce: [u8; 24] = rand::random();
    let ct = encrypt_with_aead(body.to_string().as_bytes(), &nonce, b"", key).unwrap();
    ws.send(WsMessage::Text(
        json!({
            "type": "encrypted_message",
            "id": id,
            "session_id": format!("s-{job}"),
            "payload": {"ciphertextHex": hex::encode(ct), "nonceHex": hex::encode(nonce), "aadHex": ""},
        })
        .to_string(),
    ))
    .await
    .unwrap();
}

/// A served native server with an encrypted session open for `job`.
pub async fn encrypted_native(
    configure: impl FnOnce(&mut ApiServer),
    job: u64,
) -> (Arc<ApiServer>, Ws, [u8; 32]) {
    let node_secret = SecretKey::random(&mut OsRng);
    let node_priv: [u8; 32] = node_secret.to_bytes().into();
    let mut server = native_server();
    server.set_node_private_key_for_test(node_priv);
    configure(&mut server);
    let (server, port) = serve(server).await;
    let mut ws = connect(port).await;
    let key = encrypted_init(&mut ws, &node_secret, job).await;
    (server, ws, key)
}

/// The refusal pair: the error with `code`, then a stream_end with 0 tokens.
pub async fn expect_refusal(ws: &mut Ws, id: &str, code: &str) -> Value {
    let refused = reply_to(ws, id).await;
    assert_eq!(refused["type"], "error", "got {refused}");
    assert_eq!(refused["code"], code, "got {refused}");
    let ended = next_json(ws, 5).await.expect("stream_end");
    assert_eq!(ended["type"], "stream_end", "got {ended}");
    assert_eq!(ended["id"], id);
    assert_eq!(ended["tokens_used"], 0);
    refused
}

/// The encrypted chat handler's source, from the native intake to the
/// turn's store (for the order tests, as HC1's wire test reads it).
pub fn server_source() -> &'static str {
    include_str!("../../src/api/server.rs")
}

/// `text` with every run of whitespace made one space (source checks that
/// do not break when rustfmt moves a line).
pub fn normalised(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The server's source, whitespace-normalised.
pub fn server_source_normalised() -> String {
    normalised(server_source())
}
