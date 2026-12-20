// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! UKH1 U2c (plan D21, 8.67.2): a chat message carrying images is read by the
//! host's vision path or refused before inference (`IMAGE_INPUT_UNAVAILABLE`
//! with no vision path, `IMAGE_INPUT_FAILED` when an image cannot be read),
//! nothing billed. `/v1/version` advertises `capabilities.imageInput`.
//! Socket rows run through the real router; the VLM sidecar is a loopback mock.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use fabstir_llm_node::api::image_input::{
    carried_images, max_images_per_message_from_env, refusal_after_read, refusal_before_read,
    refusal_before_sidecar, ImageRefusal, DEFAULT_MAX_IMAGES_PER_MESSAGE, IMAGE_INPUT_FAILED,
    IMAGE_INPUT_TOO_MANY, IMAGE_INPUT_UNAVAILABLE,
};
use fabstir_llm_node::api::server::{version_body, ApiServer};
use fabstir_llm_node::crypto::{derive_shared_key, encrypt_with_aead};
use fabstir_llm_node::vision::{VisionModelConfig, VisionModelManager};
use futures::{SinkExt, StreamExt};
use k256::ecdsa::{signature::Signer, SigningKey};
use k256::SecretKey;
use rand::rngs::OsRng;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio_tungstenite::tungstenite::Message;
use tower::ServiceExt;

type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// Tokens the mock sidecar reports per call (OCR and describe each).
const VLM_TOKENS_PER_CALL: u64 = 25;

// ---- pure rules ----

#[test]
fn what_counts_as_an_image() {
    assert!(carried_images(None).is_empty());
    assert!(carried_images(Some(&Value::Null)).is_empty());
    assert!(carried_images(Some(&json!([]))).is_empty());
    assert!(carried_images(Some(&json!([null, "", "  ", {}, {"data": ""}, {"format": "png"}, {"data": null, "format": "jpeg"}]))).is_empty());
    assert_eq!(
        carried_images(Some(&json!([{"data": "QUJD", "format": "png"}]))).len(),
        1
    );
    // malformed entries are not dropped: read or refused
    assert_eq!(
        carried_images(Some(&json!(["QUJD", {"url": "x"}, 7]))).len(),
        3
    );
    // a non-array value that is not blank is one image
    assert_eq!(carried_images(Some(&json!({"data": "QUJD"}))).len(), 1);
    assert_eq!(
        carried_images(Some(&json!([null, {"data": "QUJD"}]))).len(),
        1
    );
}

#[test]
fn refusal_rules() {
    assert_eq!(refusal_before_read(true, 0), None);
    assert_eq!(refusal_before_read(false, 0), None);
    assert_eq!(refusal_before_read(true, 2), None);
    assert_eq!(
        refusal_before_read(false, 2),
        Some(ImageRefusal::Unavailable { images: 2 })
    );
    assert_eq!(refusal_after_read(0, 3), None);
    assert_eq!(
        refusal_after_read(1, 3),
        Some(ImageRefusal::Failed {
            unread: 1,
            images: 3
        })
    );
    assert_eq!(
        refusal_after_read(3, 3),
        Some(ImageRefusal::Failed {
            unread: 3,
            images: 3
        })
    );
}

#[test]
fn the_cap_defaults_to_eight_and_is_read_from_the_env_value() {
    assert_eq!(DEFAULT_MAX_IMAGES_PER_MESSAGE, 8);
    for raw in [
        None,
        Some(""),
        Some("  "),
        Some("0"),
        Some("-3"),
        Some("many"),
    ] {
        assert_eq!(
            max_images_per_message_from_env(raw.map(String::from)),
            8,
            "{raw:?}"
        );
    }
    assert_eq!(max_images_per_message_from_env(Some("3".into())), 3);
    assert_eq!(max_images_per_message_from_env(Some(" 12\r".into())), 12);
}

#[test]
fn before_any_sidecar_call_the_count_and_every_entry_are_checked() {
    let good = json!({"data": "QUJD"});
    let bad = json!({"url": "https://x/y.png"});
    assert_eq!(
        refusal_before_sidecar(&[good.clone(), good.clone()], 2),
        None
    );
    assert_eq!(
        refusal_before_sidecar(&[good.clone(), good.clone(), good.clone()], 2),
        Some(ImageRefusal::TooMany { images: 3, max: 2 })
    );
    assert_eq!(
        refusal_before_sidecar(&[good.clone(), bad.clone(), bad], 8),
        Some(ImageRefusal::Failed {
            unread: 2,
            images: 3
        })
    );
    assert_eq!(
        ImageRefusal::TooMany { images: 9, max: 8 }.code(),
        IMAGE_INPUT_TOO_MANY
    );
}

#[test]
fn refusal_frames_have_the_agreed_shape() {
    let r = ImageRefusal::Unavailable { images: 1 };
    let f = r.error_frame(Some("s-1"), Some(&json!("p-9")));
    assert_eq!(f["type"], "error");
    assert_eq!(f["code"], IMAGE_INPUT_UNAVAILABLE);
    assert_eq!(f["id"], "p-9");
    assert_eq!(f["session_id"], "s-1");
    let e = r.stream_end_frame(Some(&json!("p-9")));
    assert_eq!(
        e,
        json!({"type": "stream_end", "reason": "error", "tokens_used": 0, "id": "p-9"})
    );
    assert_eq!(
        ImageRefusal::Failed {
            unread: 1,
            images: 2
        }
        .code(),
        IMAGE_INPUT_FAILED
    );
    assert!(r.error_frame(None, None).get("id").is_none());
}

// ---- the version advert ----

async fn manager(endpoint: Option<&str>) -> Arc<VisionModelManager> {
    Arc::new(
        VisionModelManager::new(VisionModelConfig {
            ocr_model_dir: None,
            florence_model_dir: None,
            vlm_endpoint: endpoint.map(String::from),
            vlm_model_name: None,
        })
        .await
        .unwrap(),
    )
}

#[tokio::test]
async fn image_input_is_advertised_only_with_a_vision_path() {
    let server = ApiServer::new_for_test();
    assert_eq!(
        version_body(&server)["capabilities"]["imageInput"],
        json!(false),
        "no vision manager"
    );
    server.set_vision_model_manager(manager(None).await).await;
    assert_eq!(
        version_body(&server)["capabilities"]["imageInput"],
        json!(false),
        "vision manager without a VLM endpoint (ONNX models do not read chat images)"
    );
    let server = ApiServer::new_for_test();
    server
        .set_vision_model_manager(manager(Some("   ")).await)
        .await;
    assert_eq!(
        version_body(&server)["capabilities"]["imageInput"],
        json!(false),
        "a blank VLM_ENDPOINT is no vision path"
    );
    let server = ApiServer::new_for_test();
    server
        .set_vision_model_manager(manager(Some("http://127.0.0.1:9")).await)
        .await;
    assert_eq!(
        version_body(&server)["capabilities"]["imageInput"],
        json!(true)
    );
}

#[tokio::test]
async fn the_version_route_carries_the_capability() {
    let server = Arc::new(ApiServer::new_for_test());
    let resp = ApiServer::create_router(server)
        .oneshot(Request::get("/v1/version").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = axum::body::to_bytes(resp.into_body(), 1 << 20)
        .await
        .unwrap();
    let mut v: Value = serde_json::from_slice(&body).unwrap();
    // TL1 (8.82.0): `thinking` depends on MODEL_CHAT_TEMPLATE, which another
    // test of this binary sets with no lock (ui_captures); its content is
    // tl1_tests' business. Here: it is an object, then out of the comparison.
    let thinking = v["capabilities"]
        .as_object_mut()
        .unwrap()
        .remove("thinking");
    assert!(
        thinking.is_some_and(|t| t.is_object()),
        "capabilities.thinking"
    );
    assert_eq!(
        v["capabilities"],
        json!({"conversationSummary": false, "imageInput": false, "sessionContextReuse": false, "sessionHistoryCompaction": false, "sessionHistoryKeptDocuments": false, "sessionHistoryKeptImages": false, "sessionCloseGraceSecs": 0, "sessionDepositLeft": false, "toolCalling": false, "webSearch": false, "webSearchInRegion": false})
    );
}

// ---- REST never reads images ----

async fn rest_inference(server: Arc<ApiServer>, body: Value) -> (StatusCode, Value) {
    let resp = ApiServer::create_router(server)
        .oneshot(
            Request::post("/v1/inference")
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
        .await
        .unwrap();
    (
        status,
        serde_json::from_slice(&bytes)
            .unwrap_or(Value::String(String::from_utf8_lossy(&bytes).into_owned())),
    )
}

#[tokio::test]
async fn rest_inference_with_images_is_refused_before_inference() {
    let server = Arc::new(ApiServer::new_for_test());
    server
        .set_vision_model_manager(manager(Some("http://127.0.0.1:9")).await)
        .await;
    let (status, body) = rest_inference(
        server.clone(),
        json!({"model": "m", "prompt": "what is in this picture?", "max_tokens": 8, "job_id": 4401,
               "images": [{"data": "QUJD", "format": "png"}]}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"], IMAGE_INPUT_UNAVAILABLE);
    assert!(
        body["message"].as_str().unwrap().contains("/v1/ws"),
        "{body}"
    );
    assert_eq!(server.tracked_tokens_for_test(4401).await, 0);

    // Without images the route behaves as before (it reaches inference, which fails here: no model).
    let (status, body) = rest_inference(
        server,
        json!({"model": "m", "prompt": "hi", "max_tokens": 8, "images": []}),
    )
    .await;
    assert_ne!(body["error"], IMAGE_INPUT_UNAVAILABLE, "{status} {body}");
    // A body that does not fit the request type is still 422, as with Json<InferenceRequest>.
    let (status, _) = rest_inference(
        Arc::new(ApiServer::new_for_test()),
        json!({"prompt": "no model field"}),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
}

// ---- through the WebSocket ----

async fn serve(server: ApiServer) -> (Arc<ApiServer>, u16) {
    let server = Arc::new(server);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let router = ApiServer::create_router(server.clone());
    tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    (server, port)
}

/// A loopback VLM sidecar: an image whose base64 is `BAD` fails (500, no JSON);
/// any other image answers with VLM_TOKENS_PER_CALL tokens.
async fn mock_vlm() -> String {
    mock_vlm_counted().await.0
}

/// The mock and the number of sidecar calls it has answered.
async fn mock_vlm_counted() -> (String, Arc<AtomicUsize>) {
    use axum::routing::post;
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = calls.clone();
    let app = axum::Router::new().route(
        "/v1/chat/completions",
        post(move |body: String| async move {
            counter.fetch_add(1, Ordering::SeqCst);
            if body.contains("base64,BAD") {
                (StatusCode::INTERNAL_SERVER_ERROR, "sidecar down".to_string())
            } else {
                (
                    StatusCode::OK,
                    json!({
                        "choices": [{"message": {"content": "a red square"}}],
                        "usage": {"prompt_tokens": 20, "completion_tokens": 5, "total_tokens": VLM_TOKENS_PER_CALL}
                    })
                    .to_string(),
                )
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (format!("http://127.0.0.1:{port}"), calls)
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

async fn wait_for(ws: &mut Ws, secs: u64, want: impl Fn(&Value) -> bool) -> Option<Value> {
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
async fn reply_to(ws: &mut Ws, id: &str) -> Value {
    wait_for(ws, 20, |v| {
        v["id"] == id && (v["type"] == "error" || v["type"] == "stream_end")
    })
    .await
    .unwrap_or_else(|| panic!("no reply to {id}"))
}

fn is_image_code(v: &Value) -> bool {
    v["code"] == IMAGE_INPUT_UNAVAILABLE || v["code"] == IMAGE_INPUT_FAILED
}

async fn plaintext_init(ws: &mut Ws, job: u64) {
    ws.send(Message::Text(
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

async fn send_prompt(ws: &mut Ws, job: u64, id: &str, extra: Value) {
    let mut frame = json!({"type": "prompt", "id": id, "prompt": "what is in this picture?", "session_id": format!("s-{job}")});
    for (k, v) in extra.as_object().unwrap() {
        frame[k] = v.clone();
    }
    ws.send(Message::Text(frame.to_string())).await.unwrap();
}

/// Checks the refusal pair: the error with `code`, then stream_end with 0 tokens.
async fn expect_refusal(ws: &mut Ws, id: &str, code: &str) {
    let refused = reply_to(ws, id).await;
    assert_eq!(refused["type"], "error", "got {refused}");
    assert_eq!(refused["code"], code, "got {refused}");
    let ended = next_json(ws, 5).await.expect("stream_end");
    assert_eq!(ended["type"], "stream_end", "got {ended}");
    assert_eq!(ended["id"], id);
    assert_eq!(ended["tokens_used"], 0);
}

#[tokio::test]
async fn plaintext_images_with_no_vision_path_are_refused_before_inference() {
    let (server, port) = serve(ApiServer::new_for_test()).await;
    let mut ws = connect(port).await;
    plaintext_init(&mut ws, 4402).await;

    send_prompt(
        &mut ws,
        4402,
        "p-1",
        json!({"images": [{"data": "QUJD", "format": "png"}]}),
    )
    .await;
    expect_refusal(&mut ws, "p-1", IMAGE_INPUT_UNAVAILABLE).await;

    // Images in the nested request object are not dropped either.
    ws.send(Message::Text(
        json!({"type": "prompt", "id": "p-2", "session_id": "s-4402",
               "request": {"model": "m", "prompt": "describe", "max_tokens": 8,
                           "images": [{"data": "QUJD"}]}})
        .to_string(),
    ))
    .await
    .unwrap();
    expect_refusal(&mut ws, "p-2", IMAGE_INPUT_UNAVAILABLE).await;
    assert_eq!(
        server.tracked_tokens_for_test(4402).await,
        0,
        "nothing billed"
    );

    // Control: the same prompt with no (or only blank) images reaches inference.
    send_prompt(&mut ws, 4402, "p-3", json!({"images": [{"data": ""}]})).await;
    let reply = reply_to(&mut ws, "p-3").await;
    assert!(
        !is_image_code(&reply),
        "blank images are not images: {reply}"
    );
}

#[tokio::test]
async fn encrypted_images_with_no_vision_path_are_refused_before_inference() {
    let node_secret = SecretKey::random(&mut OsRng);
    let node_priv: [u8; 32] = node_secret.to_bytes().into();
    let mut server = ApiServer::new_for_test();
    server.set_node_private_key_for_test(node_priv);
    let (server, port) = serve(server).await;
    let session_key = [0x37u8; 32];

    let client_secret = SecretKey::random(&mut OsRng);
    let shared = derive_shared_key(
        node_secret.public_key().to_sec1_bytes().as_ref(),
        &client_secret.to_bytes(),
    )
    .unwrap();
    let inner = json!({
        "jobId": "4403",
        "modelName": "qwen3.8-flash-next",
        "sessionKey": format!("0x{}", hex::encode(session_key)),
        "pricePerToken": 904,
    });
    let nonce = [5u8; 24];
    let ciphertext = encrypt_with_aead(inner.to_string().as_bytes(), &nonce, b"", &shared).unwrap();
    let signature: k256::ecdsa::Signature = SigningKey::random(&mut OsRng).sign(&ciphertext);
    let mut sig = [0u8; 65];
    sig[..64].copy_from_slice(&signature.to_bytes());
    let mut ws = connect(port).await;
    ws.send(Message::Text(
        json!({
            "type": "encrypted_session_init",
            "id": "init",
            "session_id": "s-4403",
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
        wait_for(&mut ws, 5, |v| v["type"] == "session_init_ack")
            .await
            .is_some(),
        "the encrypted init succeeds"
    );

    let nonce = [9u8; 24];
    let body = json!({"prompt": "what is in this picture?", "images": [{"data": "QUJD", "format": "png"}]});
    let ct = encrypt_with_aead(body.to_string().as_bytes(), &nonce, b"", &session_key).unwrap();
    ws.send(Message::Text(
        json!({
            "type": "encrypted_message",
            "id": "e-1",
            "session_id": "s-4403",
            "payload": {"ciphertextHex": hex::encode(ct), "nonceHex": hex::encode(nonce), "aadHex": ""},
        })
        .to_string(),
    ))
    .await
    .unwrap();
    expect_refusal(&mut ws, "e-1", IMAGE_INPUT_UNAVAILABLE).await;
    assert_eq!(
        server.tracked_tokens_for_test(4403).await,
        0,
        "nothing billed"
    );
}

#[tokio::test]
async fn an_unreadable_image_refuses_the_message_and_bills_nothing() {
    let endpoint = mock_vlm().await;
    let server = ApiServer::new_for_test();
    server
        .set_vision_model_manager(manager(Some(&endpoint)).await)
        .await;
    let (server, port) = serve(server).await;
    let mut ws = connect(port).await;
    plaintext_init(&mut ws, 4404).await;

    // One good image (2 sidecar calls, 50 tokens spent) and one the sidecar cannot read.
    send_prompt(
        &mut ws,
        4404,
        "p-1",
        json!({"images": [{"data": "GOOD", "format": "png"}, {"data": "BAD", "format": "png"}]}),
    )
    .await;
    expect_refusal(&mut ws, "p-1", IMAGE_INPUT_FAILED).await;
    assert_eq!(
        server.tracked_tokens_for_test(4404).await,
        0,
        "a refused message bills nothing, not even the sidecar tokens"
    );

    // An entry with no base64 data string cannot be read either.
    send_prompt(
        &mut ws,
        4404,
        "p-2",
        json!({"images": [{"url": "https://x/y.png"}]}),
    )
    .await;
    expect_refusal(&mut ws, "p-2", IMAGE_INPUT_FAILED).await;
    assert_eq!(server.tracked_tokens_for_test(4404).await, 0);
}

#[tokio::test]
async fn readable_images_go_on_to_inference_and_bill_the_sidecar_tokens() {
    let endpoint = mock_vlm().await;
    let server = ApiServer::new_for_test();
    server
        .set_vision_model_manager(manager(Some(&endpoint)).await)
        .await;
    let (server, port) = serve(server).await;
    let mut ws = connect(port).await;
    plaintext_init(&mut ws, 4405).await;

    send_prompt(
        &mut ws,
        4405,
        "p-1",
        json!({"images": [{"data": "GOOD", "format": "png"}]}),
    )
    .await;
    let reply = reply_to(&mut ws, "p-1").await;
    assert!(
        !is_image_code(&reply),
        "a read image is not refused: {reply}"
    );
    assert_eq!(
        server.tracked_tokens_for_test(4405).await,
        2 * VLM_TOKENS_PER_CALL,
        "OCR + describe tokens billed as before"
    );
}

// ---- check fixes: no free sidecar compute, no double read ----

async fn counted_server(max: Option<usize>) -> (Arc<ApiServer>, u16, Arc<AtomicUsize>) {
    let (endpoint, calls) = mock_vlm_counted().await;
    let mut server = ApiServer::new_for_test();
    if let Some(m) = max {
        server.set_max_images_per_message_for_test(m);
    }
    server
        .set_vision_model_manager(manager(Some(&endpoint)).await)
        .await;
    let (server, port) = serve(server).await;
    (server, port, calls)
}

fn imgs(data: &[&str]) -> Value {
    Value::Array(
        data.iter()
            .map(|d| json!({"data": d, "format": "png"}))
            .collect(),
    )
}

#[tokio::test]
async fn an_unreadable_entry_is_refused_before_any_sidecar_call() {
    let (_server, port, calls) = counted_server(None).await;
    let mut ws = connect(port).await;
    plaintext_init(&mut ws, 4406).await;
    let mut images = imgs(&["GOOD", "GOOD"]);
    images
        .as_array_mut()
        .unwrap()
        .push(json!({"url": "https://x/y.png"}));
    send_prompt(&mut ws, 4406, "p-1", json!({ "images": images })).await;
    expect_refusal(&mut ws, "p-1", IMAGE_INPUT_FAILED).await;
    assert_eq!(calls.load(Ordering::SeqCst), 0, "no sidecar call");
}

#[tokio::test]
async fn reading_stops_at_the_first_image_the_sidecar_cannot_read() {
    let (server, port, calls) = counted_server(None).await;
    let mut ws = connect(port).await;
    plaintext_init(&mut ws, 4407).await;
    send_prompt(
        &mut ws,
        4407,
        "p-1",
        json!({ "images": imgs(&["BAD", "GOOD", "GOOD"]) }),
    )
    .await;
    expect_refusal(&mut ws, "p-1", IMAGE_INPUT_FAILED).await;
    assert_eq!(
        calls.load(Ordering::SeqCst),
        2,
        "OCR + describe on the failing image only"
    );
    assert_eq!(server.tracked_tokens_for_test(4407).await, 0);
}

#[tokio::test]
async fn more_images_than_the_cap_are_refused_before_any_sidecar_call() {
    let (server, port, calls) = counted_server(Some(2)).await;
    let mut ws = connect(port).await;
    plaintext_init(&mut ws, 4408).await;
    send_prompt(
        &mut ws,
        4408,
        "p-1",
        json!({ "images": imgs(&["GOOD", "GOOD", "GOOD"]) }),
    )
    .await;
    expect_refusal(&mut ws, "p-1", IMAGE_INPUT_TOO_MANY).await;
    assert_eq!(calls.load(Ordering::SeqCst), 0, "no sidecar call");

    // At the cap: read as before.
    send_prompt(
        &mut ws,
        4408,
        "p-2",
        json!({ "images": imgs(&["GOOD", "GOOD"]) }),
    )
    .await;
    let reply = reply_to(&mut ws, "p-2").await;
    assert!(!is_image_code(&reply), "{reply}");
    assert_eq!(calls.load(Ordering::SeqCst), 4);
    assert_eq!(
        server.tracked_tokens_for_test(4408).await,
        4 * VLM_TOKENS_PER_CALL
    );
}

#[tokio::test]
async fn the_default_cap_is_eight() {
    let (_server, port, calls) = counted_server(None).await;
    let mut ws = connect(port).await;
    plaintext_init(&mut ws, 4409).await;
    send_prompt(
        &mut ws,
        4409,
        "p-1",
        json!({ "images": imgs(&["GOOD"; 9]) }),
    )
    .await;
    expect_refusal(&mut ws, "p-1", IMAGE_INPUT_TOO_MANY).await;
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn images_mirrored_in_the_nested_request_are_read_once() {
    let (server, port, calls) = counted_server(None).await;
    let mut ws = connect(port).await;
    plaintext_init(&mut ws, 4410).await;
    ws.send(Message::Text(
        json!({"type": "prompt", "id": "p-1", "session_id": "s-4410",
               "images": imgs(&["GOOD"]),
               "request": {"model": "m", "prompt": "describe", "max_tokens": 8,
                           "images": imgs(&["GOOD"])}})
        .to_string(),
    ))
    .await
    .unwrap();
    let reply = reply_to(&mut ws, "p-1").await;
    assert!(!is_image_code(&reply), "{reply}");
    assert_eq!(calls.load(Ordering::SeqCst), 2, "the frame list only");
    assert_eq!(
        server.tracked_tokens_for_test(4410).await,
        2 * VLM_TOKENS_PER_CALL
    );
}
