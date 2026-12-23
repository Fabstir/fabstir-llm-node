// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! PP1 test helpers: keys that sign as a real client signs (the E2EE v1
//! init message, and the payer's EIP-191 proof over the six-line text,
//! written out here, not taken from the node), the served router (SI1's
//! shape), and a checkpoint manager over a stub RPC (RG1's `manager()`).
#![allow(dead_code)]

use std::sync::Arc;
use std::time::Duration;

use axum::{routing::post, Json, Router};
use fabstir_llm_node::api::server::ApiServer;
use fabstir_llm_node::contracts::checkpoint_manager::CheckpointManager;
use fabstir_llm_node::contracts::client::{Web3Client, Web3Config};
use fabstir_llm_node::crypto::{derive_shared_key, encrypt_with_aead};
use futures::{SinkExt, StreamExt};
use k256::ecdsa::SigningKey;
use k256::SecretKey;
use serde_json::{json, Value};
use tiny_keccak::{Hasher, Keccak};
use tokio_tungstenite::tungstenite::Message;

pub type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

pub const NODE_KEY: [u8; 32] = [0x17; 32];
pub const VAULT: &str = "0x8ba1f109551bd432803012645ac136ddd64dba72";
pub const MARKETPLACE: &str = "0xd067719ee4c514b5735d1ac0ffb46fecf2a9ada4";
pub const CHAIN: u64 = 84532;
const HOST_KEY: &str = "0x4c0883a69102937d6231471b5dbb6204fe5129617082792ae468d01a3f362318";

/// A party with a fixed key.
pub struct Key(pub SigningKey);

impl Key {
    pub fn new(seed: u8) -> Key {
        Key(SigningKey::from_bytes(&[seed; 32].into()).expect("key"))
    }

    /// `0x` + 40 lowercase hex.
    pub fn address(&self) -> String {
        let point = self.0.verifying_key().to_encoded_point(false);
        format!("0x{}", hex::encode(&keccak(&point.as_bytes()[1..])[12..]))
    }

    /// r ‖ s ‖ v with v = 27 or 28, over a 32-byte hash.
    pub fn sign_hash(&self, hash: &[u8; 32], v_base: u8) -> Vec<u8> {
        let (sig, recid) = self.0.sign_prehash_recoverable(hash).unwrap();
        let mut out = sig.to_bytes().to_vec();
        out.push(recid.to_byte() + v_base);
        out
    }
}

pub fn keccak(data: &[u8]) -> [u8; 32] {
    let mut k = Keccak::v256();
    k.update(data);
    let mut out = [0u8; 32];
    k.finalize(&mut out);
    out
}

/// The six-line payer text, written out (plan PP-D3, G-22 D24 (b)).
pub fn proof_text(chain: u64, marketplace: &str, job: u64, key: &str) -> String {
    format!(
        "Fabstir payer proof v1\nI allow this key to use this job.\nchain: {chain}\nmarketplace: {}\njob: {job}\nkey: {}",
        marketplace.to_ascii_lowercase(),
        key.to_ascii_lowercase()
    )
}

pub fn eip191(text: &str) -> [u8; 32] {
    let mut data = format!("\x19Ethereum Signed Message:\n{}", text.len()).into_bytes();
    data.extend_from_slice(text.as_bytes());
    keccak(&data)
}

/// The payer's proof (`0x` hex) that `key` may use `job`.
pub fn payer_proof_for(payer: &Key, chain: u64, marketplace: &str, job: u64, key: &str) -> String {
    let hash = eip191(&proof_text(chain, marketplace, job, key));
    format!("0x{}", hex::encode(payer.sign_hash(&hash, 27)))
}

/// The served router (as `create_router` serves it), no model.
pub async fn serve(vaults: Vec<String>, required: bool) -> (Arc<ApiServer>, u16) {
    let mut server = ApiServer::new_for_test();
    server.set_fiat_vault_addresses_for_test(vaults);
    server.set_node_private_key_for_test(NODE_KEY);
    server.set_payer_proof_required_for_test(required);
    let server = Arc::new(server);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let router = ApiServer::create_router(server.clone());
    tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    (server, port)
}

/// A real checkpoint manager over a stub chain that answers `eth_chainId`
/// and nothing else (every other read fails). Call under `ENV_LOCK`.
pub async fn manager() -> Arc<CheckpointManager> {
    manager_over(|_req| None).await
}

/// A real checkpoint manager over a stub chain: `answer` gives the whole
/// JSON-RPC response for a request (`None`: `eth_chainId` is answered, any
/// other method gets a null result). Call under `ENV_LOCK`.
pub async fn manager_over<F>(answer: F) -> Arc<CheckpointManager>
where
    F: Fn(&Value) -> Option<Value> + Clone + Send + Sync + 'static,
{
    let app = Router::new().fallback(post(move |Json(req): Json<Value>| {
        let answer = answer.clone();
        async move {
            if let Some(resp) = answer(&req) {
                let mut resp = resp;
                resp["jsonrpc"] = json!("2.0");
                resp["id"] = req["id"].clone();
                return Json(resp);
            }
            let result = match req["method"].as_str().unwrap_or_default() {
                "eth_chainId" => json!("0x14a34"),
                _ => Value::Null,
            };
            Json(json!({"jsonrpc": "2.0", "id": req["id"], "result": result}))
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let rpc_url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    std::env::remove_var("ENHANCED_S5_URL");
    std::env::set_var(
        "CONTRACT_JOB_MARKETPLACE",
        "0xD067719Ee4c514B5735d1aC0FfB46FECf2A9adA4",
    );
    std::env::set_var("DISPUTE_WINDOW_SECONDS", "30");
    let web3 = Web3Client::new(Web3Config {
        rpc_url,
        chain_id: CHAIN,
        private_key: Some(HOST_KEY.to_string()),
        ..Web3Config::default()
    })
    .await
    .expect("the stub chain answers eth_chainId");
    Arc::new(CheckpointManager::new(Arc::new(web3)).await.unwrap())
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

/// Every JSON frame that arrives within `secs`.
pub async fn frames_for(ws: &mut Ws, secs: u64) -> Vec<Value> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(secs);
    let mut out = Vec::new();
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        if left.is_zero() {
            return out;
        }
        match tokio::time::timeout(left, ws.next()).await {
            Ok(Some(Ok(Message::Text(text)))) => {
                if let Ok(v) = serde_json::from_str::<Value>(&text) {
                    out.push(v);
                }
            }
            Ok(Some(Ok(_))) => continue,
            _ => return out,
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

/// The session key an init hands the node.
pub fn session_key_of(seed: u8, job: &str) -> [u8; 32] {
    let mut k = [seed; 32];
    for (i, b) in job.bytes().enumerate() {
        k[i % 32] ^= b;
    }
    k
}

/// An encrypted init signed by `signer` as sdk-core signs it, with `extra`
/// members merged into the decrypted plaintext (`payerProof`, ...).
pub fn encrypted_init_frame(
    signer: &Key,
    job: &str,
    label: Option<&str>,
    session_key: &[u8; 32],
    extra: Value,
) -> Value {
    let node_secret = SecretKey::from_slice(&NODE_KEY).unwrap();
    let node_pub = node_secret.public_key().to_sec1_bytes();
    let eph = SecretKey::from_slice(&[0x33; 32]).unwrap();
    let eph_pub = eph.public_key().to_sec1_bytes();
    let shared = derive_shared_key(node_pub.as_ref(), &eph.to_bytes()).unwrap();
    let mut inner = json!({
        "jobId": job,
        "modelName": "qwen3.8-27b",
        "sessionKey": format!("0x{}", hex::encode(session_key)),
        "pricePerToken": 904,
    });
    if let (Some(obj), Some(more)) = (inner.as_object_mut(), extra.as_object()) {
        for (k, v) in more {
            obj.insert(k.clone(), v.clone());
        }
    }
    let nonce = [5u8; 24];
    let ciphertext = encrypt_with_aead(inner.to_string().as_bytes(), &nonce, b"", &shared).unwrap();
    let compressed_node = fabstir_llm_node::crypto::public_key_from_private(&NODE_KEY).unwrap();
    let digest = fabstir_llm_node::crypto::session_init::e2ee_sig_message(
        eph_pub.as_ref(),
        &compressed_node,
        &[0u8; 32],
        &nonce,
        b"",
        b"",
    );
    let (signature, recid) = signer.0.sign_prehash_recoverable(&digest).unwrap();
    let mut sig = [0u8; 65];
    sig[..64].copy_from_slice(&signature.to_bytes());
    sig[64] = recid.to_byte();
    let mut frame = json!({
        "type": "encrypted_session_init",
        "id": "init",
        "chain_id": CHAIN,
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

/// Send an encrypted init; the first init answer and the session key.
pub async fn encrypted_init(
    ws: &mut Ws,
    signer: &Key,
    seed: u8,
    job: &str,
    label: Option<&str>,
    extra: Value,
) -> (Option<Value>, [u8; 32]) {
    let session_key = session_key_of(seed, job);
    send(
        ws,
        encrypted_init_frame(signer, job, label, &session_key, extra),
    )
    .await;
    (wait_for(ws, 25, is_init_answer).await, session_key)
}

/// An `encrypted_message` sealed with `session_key`.
pub async fn encrypted_message(
    ws: &mut Ws,
    session_key: &[u8; 32],
    label: Option<&str>,
    body: Value,
) {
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

/// Poll a condition for up to `secs`.
pub async fn eventually(secs: u64, mut cond: impl FnMut() -> bool) -> bool {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(secs);
    while tokio::time::Instant::now() < deadline {
        if cond() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    cond()
}
