// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! Router-test helpers for SI1: a real router over a real socket, no model,
//! no chain. Encrypted inits are signed as a real client signs them (the
//! E2EE v1 message, `sign_prehash_recoverable`, the recovery id in byte 64)
//! by a FIXED key per actor, so one actor recovers the same address on every
//! connection (plan SI1, review M6).

use fabstir_llm_node::api::server::ApiServer;
use fabstir_llm_node::crypto::{derive_shared_key, encrypt_with_aead};
use futures::{SinkExt, StreamExt};
use k256::ecdsa::SigningKey;
use k256::SecretKey;
use serde_json::{json, Value};
use tiny_keccak::{Hasher, Keccak};
use std::sync::Arc;
use std::time::Duration;
use tokio_tungstenite::tungstenite::Message;

pub type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

pub const VAULT: &str = "0x8ba1f109551bd432803012645ac136ddd64dba72";
pub const SECRET: &str = "VICTIM-DOCUMENT: the merger closes on 3 March";
pub const NODE_KEY: [u8; 32] = [0x17; 32];

/// A party with a fixed signing key.
pub struct Actor {
    key: SigningKey,
}

impl Actor {
    pub fn new(seed: u8) -> Actor {
        Actor {
            key: SigningKey::from_bytes(&[seed; 32].into()).expect("key"),
        }
    }

    /// The address a node recovers for this actor (lower case).
    pub fn address(&self) -> String {
        let point = self.key.verifying_key().to_encoded_point(false);
        let mut hasher = Keccak::v256();
        let mut hash = [0u8; 32];
        hasher.update(&point.as_bytes()[1..]);
        hasher.finalize(&mut hash);
        format!("0x{}", hex::encode(&hash[12..]))
    }
}

pub async fn serve(vaults: Vec<String>) -> (Arc<ApiServer>, u16) {
    let mut server = ApiServer::new_for_test();
    server.set_fiat_vault_addresses_for_test(vaults);
    server.set_node_private_key_for_test(NODE_KEY);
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
    let (ws, _) = tokio_tungstenite::connect_async(format!("ws://127.0.0.1:{port}/v1/ws"))
        .await
        .expect("connect");
    ws
}

/// The next JSON frame within `secs`, skipping pings and non-JSON.
pub async fn next_json(ws: &mut Ws, secs: u64) -> Option<Value> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(secs);
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(left, ws.next()).await {
            Ok(Some(Ok(Message::Text(text)))) => {
                if let Ok(v) = serde_json::from_str::<Value>(&text) {
                    return Some(v);
                }
            }
            Ok(Some(Ok(_))) => continue,
            _ => return None,
        }
    }
}

pub async fn wait_for(ws: &mut Ws, secs: u64, want: impl Fn(&Value) -> bool) -> Option<Value> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(secs);
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        let v = next_json(ws, left.as_secs().max(1)).await?;
        if want(&v) {
            return Some(v);
        }
        if tokio::time::Instant::now() >= deadline {
            return None;
        }
    }
}

pub async fn send(ws: &mut Ws, frame: Value) {
    ws.send(Message::Text(frame.to_string())).await.unwrap();
}

pub fn is_init_answer(v: &Value) -> bool {
    v["type"] == "session_init_ack" || v["type"] == "error"
}

/// A plaintext init. `job`/`label` as given (absent when `None`).
pub async fn plaintext_init(ws: &mut Ws, job: Option<u64>, label: Option<&str>) -> Option<Value> {
    let mut frame = json!({"type": "session_init", "id": "init", "chain_id": 84532});
    if let Some(j) = job {
        frame["job_id"] = json!(j);
    }
    if let Some(l) = label {
        frame["session_id"] = json!(l);
    }
    send(ws, frame).await;
    wait_for(ws, 5, is_init_answer).await
}

/// The session key an encrypted init hands the node, fixed per actor and job.
pub fn session_key_of(actor_seed: u8, job: &str) -> [u8; 32] {
    let mut k = [actor_seed; 32];
    for (i, b) in job.bytes().enumerate() {
        k[i % 32] ^= b;
    }
    k
}

/// An encrypted init signed as sdk-core signs it. `job` is the signed
/// `jobId` text; `label` the outer `session_id` (absent when `None`).
/// Returns the first answer and the session key it carried.
pub async fn encrypted_init(
    ws: &mut Ws,
    actor: &Actor,
    actor_seed: u8,
    job: &str,
    label: Option<&str>,
) -> (Option<Value>, [u8; 32]) {
    let session_key = session_key_of(actor_seed, job);
    let frame = encrypted_init_frame(actor, job, label, &session_key, false);
    send(ws, frame).await;
    (wait_for(ws, 5, is_init_answer).await, session_key)
}

/// The frame itself. `broken`: the ciphertext is damaged so it cannot decrypt.
pub fn encrypted_init_frame(
    actor: &Actor,
    job: &str,
    label: Option<&str>,
    session_key: &[u8; 32],
    broken: bool,
) -> Value {
    let node_secret = SecretKey::from_slice(&NODE_KEY).unwrap();
    let node_pub = node_secret.public_key().to_sec1_bytes();
    let eph = SecretKey::from_slice(&[0x33; 32]).unwrap();
    let eph_pub = eph.public_key().to_sec1_bytes();
    let shared = derive_shared_key(node_pub.as_ref(), &eph.to_bytes()).unwrap();
    let inner = json!({
        "jobId": job,
        "modelName": "qwen3.8-27b",
        "sessionKey": format!("0x{}", hex::encode(session_key)),
        "pricePerToken": 904,
    });
    let nonce = [5u8; 24];
    let mut ciphertext = encrypt_with_aead(inner.to_string().as_bytes(), &nonce, b"", &shared).unwrap();
    if broken {
        ciphertext[0] ^= 0xff;
    }
    let compressed_node = fabstir_llm_node::crypto::public_key_from_private(&NODE_KEY).unwrap();
    let digest = fabstir_llm_node::crypto::session_init::e2ee_sig_message(
        eph_pub.as_ref(),
        &compressed_node,
        &[0u8; 32],
        &nonce,
        b"",
        b"",
    );
    let (signature, recid) = actor.key.sign_prehash_recoverable(&digest).unwrap();
    let mut sig = [0u8; 65];
    sig[..64].copy_from_slice(&signature.to_bytes());
    sig[64] = recid.to_byte();
    let mut frame = json!({
        "type": "encrypted_session_init",
        "id": "init",
        "chain_id": 84532,
        "payload": {
            "ephPubHex": format!("0x{}", hex::encode(eph_pub.as_ref())),
            "ciphertextHex": format!("0x{}", hex::encode(&ciphertext)),
            "nonceHex": format!("0x{}", hex::encode(nonce)),
            "signatureHex": format!("0x{}", hex::encode(sig)),
            "aadHex": "",
        },
    });
    if let Some(l) = label {
        frame["session_id"] = json!(l);
    }
    frame
}

/// An `encrypted_message` sealed with `session_key`, naming `label` (absent
/// when `None`).
pub async fn encrypted_message(ws: &mut Ws, session_key: &[u8; 32], label: Option<&str>, body: Value) {
    let nonce = [9u8; 24];
    let ct = encrypt_with_aead(body.to_string().as_bytes(), &nonce, b"", session_key).unwrap();
    let mut frame = json!({
        "type": "encrypted_message",
        "id": "m-1",
        "payload": {
            "ciphertextHex": hex::encode(&ct),
            "nonceHex": hex::encode(nonce),
            "aadHex": "",
        },
    });
    if let Some(l) = label {
        frame["session_id"] = json!(l);
    }
    send(ws, frame).await;
}

fn vector(seed: f32) -> Vec<f32> {
    (0..384).map(|i| ((i as f32) * 0.01 + seed).sin()).collect()
}

/// Upload one document chunk with `text`. Returns the answer.
pub async fn upload(ws: &mut Ws, text: &str, replace: bool) -> Option<Value> {
    send(ws, json!({"type": "uploadVectors", "requestId": "up-1", "replace": replace,
        "vectors": [{"id": format!("doc-{}", text.len()), "vector": vector(0.5), "metadata": {"text": text}}]}))
    .await;
    wait_for(ws, 5, |v| v["type"] == "uploadVectorsResponse" || v["type"] == "error").await
}

/// Search; the answer as a JSON value (`Null` if none came).
pub async fn search(ws: &mut Ws) -> Value {
    send(ws, json!({"type": "searchVectors", "requestId": "s-1", "queryVector": vector(0.5), "k": 5})).await;
    wait_for(ws, 5, |v| v["type"] == "searchVectorsResponse" || v["type"] == "error")
        .await
        .unwrap_or(Value::Null)
}

pub fn is_denied(v: &Value) -> bool {
    v["type"] == "error" && v["code"] == "SESSION_AUTH_DENIED"
}
