// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! What the tool-calling GPU tests share (`tc1_server_gpu`, `tc1_images_gpu`):
//! a served `ApiServer` with a real engine and the small dev model, an
//! encrypted session, and one turn sent and read back frame by frame.
#![allow(dead_code)]

use axum::body::Body;
use axum::http::Request;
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
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio_tungstenite::tungstenite::Message;
use tower::ServiceExt;

pub type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

pub const N_CTX: usize = 8192;

pub struct Rig {
    pub server: Arc<ApiServer>,
    pub engine: Arc<LlmEngine>,
    pub model: String,
    pub port: u16,
    pub node: SecretKey,
}

pub async fn rig(tool_calling: bool) -> Rig {
    rig_with(tool_calling, false).await
}

/// `vision`: the model's own projector is loaded too, so the host reads images.
pub async fn rig_with(tool_calling: bool, vision: bool) -> Rig {
    rig_opts(tool_calling, vision, false).await
}

/// `reuse`: the host keeps a session's context between turns (`sessionContextReuse`).
pub async fn rig_opts(tool_calling: bool, vision: bool, reuse: bool) -> Rig {
    rig_full(tool_calling, vision, reuse, false).await
}

/// CS1 (plan section 7): tool calling on, context reuse on, and summarising
/// (`SESSION_HISTORY_COMPACTION`) as given: what a host that offers
/// `capabilities.conversationSummary` runs with.
pub async fn rig_summary(summarising: bool) -> Rig {
    rig_full(true, false, true, summarising).await
}

pub async fn rig_full(tool_calling: bool, vision: bool, reuse: bool, summarising: bool) -> Rig {
    std::env::set_var("MODEL_CHAT_TEMPLATE", "chatml");
    std::env::remove_var("MODEL_STOP_TOKENS");
    std::env::remove_var("DEFAULT_THINKING_MODE");
    let model = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("models/qwen3vl-2b-test/Qwen3VL-2B-Instruct-Q8_0.gguf");
    assert!(model.exists(), "{} missing", model.display());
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
        tool_calling,
        session_context_reuse: reuse,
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
            mmproj: if vision {
                let projector = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                    .join("models/qwen3vl-2b-test/mmproj-Qwen3VL-2B-Instruct-F16.gguf");
                assert!(projector.exists(), "{} missing", projector.display());
                MmprojConfig::from_settings(
                    &VisionSettings {
                        mmproj_path: Some(projector),
                        image_min_tokens: 256,
                        image_max_tokens: 1024,
                        ..VisionSettings::default()
                    },
                    4,
                )
            } else {
                None
            },
        })
        .await
        .expect("model loads");
    let node = SecretKey::random(&mut OsRng);
    let mut server = ApiServer::new_for_test();
    server.set_node_private_key_for_test(node.to_bytes().into());
    if summarising {
        server.set_history_compaction_for_test(
            fabstir_llm_node::api::history_compaction::CompactionSettings {
                enabled: true,
                ..Default::default()
            },
        );
    }
    let server = Arc::new(server);
    let engine = Arc::new(engine);
    server.set_engine(engine.clone()).await;
    server.set_default_model_id(id.clone()).await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let router = ApiServer::create_router(server.clone());
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    Rig {
        server,
        engine,
        model: id,
        port,
        node,
    }
}

pub async fn version(rig: &Rig) -> Value {
    let resp = ApiServer::create_router(rig.server.clone())
        .oneshot(Request::get("/v1/version").body(Body::empty()).unwrap())
        .await
        .unwrap();
    let body = axum::body::to_bytes(resp.into_body(), 1 << 20)
        .await
        .unwrap();
    serde_json::from_slice(&body).unwrap()
}

pub async fn next_json(ws: &mut Ws, secs: u64) -> Option<Value> {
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

pub async fn session(rig: &Rig, job: u64) -> (Ws, [u8; 32]) {
    let (mut ws, _) =
        tokio_tungstenite::connect_async(format!("ws://127.0.0.1:{}/v1/ws", rig.port))
            .await
            .expect("connects");
    let _welcome = tokio::time::timeout(Duration::from_secs(5), ws.next()).await;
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
        let v = next_json(&mut ws, 10).await.expect("init ack");
        if v["type"] == "session_init_ack" {
            return (ws, key);
        }
        assert_ne!(v["type"], "error", "init refused: {v}");
    }
}

/// Everything one request brought back, decrypted the way the contract tells a
/// client to: with AADs the CLIENT builds from the id it sent (`bound`), or the
/// old fixed ones for a `prompt` turn.
#[derive(Debug, Default)]
pub struct Turn {
    pub raw: String,
    pub chunk_tokens: u64,
    pub chunks: usize,
    pub changes: Vec<Value>,
    pub message: Option<Value>,
    pub finish_word: Option<String>,
    pub end: Value,
    pub error: Option<Value>,
    pub frames: Vec<Value>,
}

pub async fn send(
    ws: &mut Ws,
    key: &[u8; 32],
    job: u64,
    id: &str,
    body: &Value,
    bound: bool,
) -> Turn {
    let nonce: [u8; 24] = rand::random();
    let ct = encrypt_with_aead(body.to_string().as_bytes(), &nonce, b"", key).unwrap();
    let msg = json!({"type": "encrypted_message", "id": id, "session_id": format!("s-{job}"),
        "payload": {"ciphertextHex": hex::encode(ct), "nonceHex": hex::encode(nonce), "aadHex": ""}});
    ws.send(Message::Text(msg.to_string())).await.unwrap();
    let open = |object: &Value, aad: String| -> Vec<u8> {
        let h = |k: &str| hex::decode(object[k].as_str().unwrap()).unwrap();
        decrypt_with_aead(&h("ciphertextHex"), &h("nonceHex"), aad.as_bytes(), key)
            .unwrap_or_else(|e| panic!("{id}: does not decrypt under the AAD {aad}: {e}"))
    };
    let mut turn = Turn::default();
    loop {
        let v = next_json(ws, 240)
            .await
            .unwrap_or_else(|| panic!("no stream_end for {id}"));
        assert_eq!(
            v["id"], id,
            "every frame of the turn carries the request id: {v}"
        );
        turn.frames.push(v.clone());
        match v["type"].as_str().unwrap_or("") {
            "encrypted_chunk" => {
                let p = &v["payload"];
                let index = p["index"].as_u64().unwrap();
                assert_eq!(
                    index as usize, turn.chunks,
                    "{id}: chunk indices run in order"
                );
                let aad = if bound {
                    format!("chunk_{index}_{id}")
                } else {
                    format!("chunk_{index}")
                };
                turn.raw.push_str(&String::from_utf8(open(p, aad)).unwrap());
                turn.chunk_tokens += v["tokens"].as_u64().unwrap_or(0);
                turn.chunks += 1;
                if let Some(parsed) = p.get("parsed") {
                    assert!(bound, "{id}: a prompt turn carries no parsed object");
                    let list: Value =
                        serde_json::from_slice(&open(parsed, format!("parsed_{index}_{id}")))
                            .unwrap();
                    turn.changes
                        .extend(list.as_array().expect("a list of changes").iter().cloned());
                }
            }
            "encrypted_response" => {
                let p = &v["payload"];
                let aad = if bound {
                    format!("encrypted_response_final_{id}")
                } else {
                    "encrypted_response_final".to_string()
                };
                turn.finish_word = Some(String::from_utf8(open(p, aad)).unwrap());
                if let Some(message) = p.get("message") {
                    assert!(bound, "{id}: a prompt turn carries no final message");
                    turn.message = Some(
                        serde_json::from_slice(&open(message, format!("parsed_message_{id}")))
                            .unwrap(),
                    );
                }
            }
            "error" => turn.error = Some(v.clone()),
            "stream_end" => {
                turn.end = v;
                eprintln!(
                    "[{id}] raw {:?}\n[{id}] chunks {}, tokens {}, changes {}, message {}, stream_end {}",
                    turn.raw, turn.chunks, turn.chunk_tokens, turn.changes.len(),
                    turn.message.as_ref().map_or("none".to_string(), Value::to_string), turn.end
                );
                return turn;
            }
            other => panic!("{id}: unexpected frame {other}: {v}"),
        }
    }
}

/// As [`send`], but the client sends `stream_cancel` once `cancel_after` chunks have
/// arrived, and may wait `pause` before reading each chunk (a slow client).
pub async fn send_then_cancel(
    ws: &mut Ws,
    key: &[u8; 32],
    job: u64,
    id: &str,
    body: &Value,
    bound: bool,
    cancel_after: usize,
    pause: Duration,
) -> Turn {
    let nonce: [u8; 24] = rand::random();
    let ct = encrypt_with_aead(body.to_string().as_bytes(), &nonce, b"", key).unwrap();
    let msg = json!({"type": "encrypted_message", "id": id, "session_id": format!("s-{job}"),
        "payload": {"ciphertextHex": hex::encode(ct), "nonceHex": hex::encode(nonce), "aadHex": ""}});
    ws.send(Message::Text(msg.to_string())).await.unwrap();
    let open = |object: &Value, aad: String| -> Vec<u8> {
        let h = |k: &str| hex::decode(object[k].as_str().unwrap()).unwrap();
        decrypt_with_aead(&h("ciphertextHex"), &h("nonceHex"), aad.as_bytes(), key)
            .unwrap_or_else(|e| panic!("{id}: does not decrypt under the AAD {aad}: {e}"))
    };
    let mut turn = Turn::default();
    let mut cancelled = false;
    loop {
        let v = next_json(ws, 240)
            .await
            .unwrap_or_else(|| panic!("no stream_end for {id}"));
        assert_eq!(
            v["id"], id,
            "every frame of the turn carries the request id: {v}"
        );
        turn.frames.push(v.clone());
        match v["type"].as_str().unwrap_or("") {
            "encrypted_chunk" => {
                if !pause.is_zero() {
                    tokio::time::sleep(pause).await;
                }
                if !cancelled && turn.chunks + 1 >= cancel_after {
                    cancelled = true;
                    let cancel = json!({"type": "stream_cancel", "session_id": format!("s-{job}"), "reason": "user_cancelled"});
                    ws.send(Message::Text(cancel.to_string())).await.unwrap();
                }
                let p = &v["payload"];
                let index = p["index"].as_u64().unwrap();
                assert_eq!(
                    index as usize, turn.chunks,
                    "{id}: chunk indices run in order"
                );
                let aad = if bound {
                    format!("chunk_{index}_{id}")
                } else {
                    format!("chunk_{index}")
                };
                turn.raw.push_str(&String::from_utf8(open(p, aad)).unwrap());
                turn.chunk_tokens += v["tokens"].as_u64().unwrap_or(0);
                turn.chunks += 1;
                if let Some(parsed) = p.get("parsed") {
                    assert!(bound, "{id}: a prompt turn carries no parsed object");
                    let list: Value =
                        serde_json::from_slice(&open(parsed, format!("parsed_{index}_{id}")))
                            .unwrap();
                    turn.changes
                        .extend(list.as_array().expect("a list of changes").iter().cloned());
                }
            }
            "encrypted_response" => {
                let p = &v["payload"];
                let aad = if bound {
                    format!("encrypted_response_final_{id}")
                } else {
                    "encrypted_response_final".to_string()
                };
                turn.finish_word = Some(String::from_utf8(open(p, aad)).unwrap());
                if let Some(message) = p.get("message") {
                    assert!(bound, "{id}: a prompt turn carries no final message");
                    turn.message = Some(
                        serde_json::from_slice(&open(message, format!("parsed_message_{id}")))
                            .unwrap(),
                    );
                }
            }
            "error" => turn.error = Some(v.clone()),
            "stream_end" => {
                turn.end = v;
                eprintln!(
                    "[{id}] raw {:?}\n[{id}] chunks {}, tokens {}, changes {}, message {}, stream_end {}",
                    turn.raw, turn.chunks, turn.chunk_tokens, turn.changes.len(),
                    turn.message.as_ref().map_or("none".to_string(), Value::to_string), turn.end
                );
                return turn;
            }
            other => panic!("{id}: unexpected frame {other}: {v}"),
        }
    }
}

pub fn weather_tools() -> Value {
    json!([{"type": "function", "function": {
        "name": "get_weather", "description": "Get the current weather for a city.",
        "parameters": {"type": "object", "properties": {"city": {"type": "string", "description": "The city"}}, "required": ["city"]}
    }}])
}

pub fn joined(changes: &[Value]) -> (String, String) {
    let (mut reasoning, mut content) = (String::new(), String::new());
    for change in changes {
        reasoning.push_str(change["reasoning_content_delta"].as_str().unwrap_or(""));
        content.push_str(change["content_delta"].as_str().unwrap_or(""));
    }
    (reasoning, content)
}

/// The invariants of every tool-calling turn that ended normally (contract 4, 6).
pub fn check_turn(id: &str, turn: &Turn) -> Value {
    assert!(turn.error.is_none(), "{id}: {:?}", turn.error);
    let message = turn
        .message
        .clone()
        .unwrap_or_else(|| panic!("{id}: the final message"));
    for field in [
        "role",
        "content",
        "reasoning_content",
        "tool_calls",
        "finish_reason",
        "parse",
        "deltas_match",
    ] {
        assert!(
            message.get(field).is_some(),
            "{id}: the final message has {field}"
        );
    }
    assert_eq!(
        turn.finish_word.as_deref(),
        Some("stop"),
        "{id}: the old finish word is unchanged"
    );
    // Frames: the chunks, one encrypted_response, one stream_end, nothing else.
    assert_eq!(
        turn.frames.len(),
        turn.chunks + 2,
        "{id}: no frame was added"
    );
    let last_chunk = &turn.frames[turn.chunks - 1];
    assert_eq!(last_chunk["final"], true, "{id}");
    assert_eq!(
        last_chunk["tokens"], 0,
        "{id}: the last chunk bills nothing"
    );
    // Billing: the chunks' tokens are what stream_end reports.
    assert_eq!(
        turn.end["tokens_used"].as_u64(),
        Some(turn.chunk_tokens),
        "{id}"
    );
    // Nothing parsed in a plaintext frame.
    for frame in &turn.frames {
        let text = frame.to_string();
        assert!(
            !text.contains("tool_calls") && !text.contains("content_delta"),
            "{id}: parsed data in plaintext"
        );
    }
    if message["deltas_match"] == true {
        let (reasoning, content) = joined(&turn.changes);
        assert_eq!(
            reasoning,
            message["reasoning_content"].as_str().unwrap(),
            "{id}"
        );
        assert_eq!(content, message["content"].as_str().unwrap(), "{id}");
    }
    for call in message["tool_calls"].as_array().unwrap() {
        let arguments: Value =
            serde_json::from_str(call["function"]["arguments"].as_str().unwrap())
                .expect("arguments are JSON");
        assert!(arguments.is_object(), "{id}");
        assert!(
            call["id"].as_str().unwrap().starts_with("call_")
                && call["id"].as_str().unwrap().len() == 29,
            "{id}"
        );
    }
    message
}
