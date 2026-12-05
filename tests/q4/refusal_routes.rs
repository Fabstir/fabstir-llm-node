// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! Q4.6 review fix F3 (plan D10a): on a `qwen4` host the tools refusal also
//! covers a client-supplied `conversation_context` (REST and the plaintext
//! WebSocket), a whole-conversation prompt that does not parse but is
//! structurally a tools conversation, and it comes before any image is read.
//! On `chatml` the same requests are served as in 8.69.0 (D5).

use super::nv1_support::{
    connect, encrypted_init, encrypted_native, entry, expect_refusal, plaintext_init, png,
    reply_to, send_encrypted, serve, Ws,
};
use super::{env_lock, EnvGuard};
use axum::body::Body;
use axum::http::{Request, StatusCode};
use fabstir_llm_node::api::image_input::{
    tool_calling_refusal, ImageRefusal, TOOL_CALLING_UNAVAILABLE,
};
use fabstir_llm_node::api::server::ApiServer;
use fabstir_llm_node::job_processor::Message;
use fabstir_llm_node::utils::context::client_held_conversation;
use futures::SinkExt;
use k256::SecretKey;
use rand::rngs::OsRng;
use serde_json::{json, Value};
use std::sync::Arc;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tower::ServiceExt;

fn template_env(template: &str) -> EnvGuard {
    let mut env = EnvGuard::new();
    env.set("MODEL_CHAT_TEMPLATE", Some(template));
    env.set("DEFAULT_THINKING_MODE", None);
    env
}

/// One `conversation_context` per mark: (name, messages as JSON).
fn contexts_carrying_tools() -> Vec<(&'static str, Value)> {
    vec![
        (
            "tool role",
            json!([{"role": "user", "content": "list it"}, {"role": "tool", "content": "2 files"}]),
        ),
        (
            "observation role",
            json!([{"role": "user", "content": "list it"}, {"role": "observation", "content": "a.txt"}]),
        ),
        (
            "tool call",
            json!([{"role": "user", "content": "list it"},
                   {"role": "assistant", "content": "<tool_call>\n{\"name\":\"ls\"}\n</tool_call>"}]),
        ),
        (
            "tools block",
            json!([{"role": "system", "content": "Use these.\n<tools>\n{\"name\":\"ls\"}\n</tools>"},
                   {"role": "user", "content": "list it"}]),
        ),
    ]
}

fn plain_context() -> Value {
    json!([{"role": "system", "content": "Be brief."}, {"role": "user", "content": "q"},
           {"role": "assistant", "content": "a"}])
}

fn messages(context: &Value) -> Vec<Message> {
    serde_json::from_value(context.clone()).expect("messages")
}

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

async fn plaintext_with_context(ws: &mut Ws, id: &str, context: &Value) {
    ws.send(WsMessage::Text(
        json!({"type": "prompt", "id": id,
               "request": {"model": "m", "prompt": "hi", "max_tokens": 8,
                           "conversation_context": context}})
        .to_string(),
    ))
    .await
    .unwrap();
}

#[tokio::test]
async fn a_conversation_context_that_carries_tools_is_refused() {
    let _lock = env_lock();
    {
        let _env = template_env("qwen4");
        for (name, context) in contexts_carrying_tools() {
            assert_eq!(
                tool_calling_refusal("hi", &messages(&context)),
                Some(ImageRefusal::ToolCallingUnavailable),
                "{name}"
            );
        }
        assert_eq!(
            tool_calling_refusal("hi", &messages(&plain_context())),
            None
        );

        // REST
        let server = Arc::new(ApiServer::new_for_test());
        for (name, context) in contexts_carrying_tools() {
            let (status, body) = rest_inference(
                server.clone(),
                json!({"model": "m", "prompt": "hi", "max_tokens": 8,
                       "conversation_context": context}),
            )
            .await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{name}: {body}");
            assert_eq!(body["error"], TOOL_CALLING_UNAVAILABLE, "{name}: {body}");
        }
        let (_, body) = rest_inference(
            server,
            json!({"model": "m", "prompt": "hi", "max_tokens": 8,
                   "conversation_context": plain_context()}),
        )
        .await;
        assert_ne!(body["error"], TOOL_CALLING_UNAVAILABLE, "{body}");

        // the plaintext WebSocket
        let (_server, port) = serve(ApiServer::new_for_test()).await;
        let mut ws = connect(port).await;
        plaintext_init(&mut ws, 5401).await;
        for (i, (name, context)) in contexts_carrying_tools().into_iter().enumerate() {
            let id = format!("c-{i}");
            plaintext_with_context(&mut ws, &id, &context).await;
            let refused = expect_refusal(&mut ws, &id, TOOL_CALLING_UNAVAILABLE).await;
            assert!(!refused.to_string().contains("list it"), "{name}");
        }
        plaintext_with_context(&mut ws, "c-plain", &plain_context()).await;
        let reply = reply_to(&mut ws, "c-plain").await;
        assert_ne!(reply["code"], TOOL_CALLING_UNAVAILABLE, "{reply}");
    }

    // chatml serves the same contexts
    let _env = template_env("chatml");
    for (name, context) in contexts_carrying_tools() {
        assert_eq!(
            tool_calling_refusal("hi", &messages(&context)),
            None,
            "{name}"
        );
    }
    let server = Arc::new(ApiServer::new_for_test());
    let (_, body) = rest_inference(
        server,
        json!({"model": "m", "prompt": "hi", "max_tokens": 8,
               "conversation_context": contexts_carrying_tools()[0].1}),
    )
    .await;
    assert_ne!(body["error"], TOOL_CALLING_UNAVAILABLE, "{body}");
    let (_server, port) = serve(ApiServer::new_for_test()).await;
    let mut ws = connect(port).await;
    plaintext_init(&mut ws, 5402).await;
    plaintext_with_context(&mut ws, "m-0", &contexts_carrying_tools()[0].1).await;
    let reply = reply_to(&mut ws, "m-0").await;
    assert_ne!(reply["code"], TOOL_CALLING_UNAVAILABLE, "{reply}");
}

/// TC1 (plan D5, contract section 5): `messages` and `tools` are taken only
/// inside an encrypted session. On REST and on the plaintext WebSocket they are
/// refused with TOOL_CALLING_UNAVAILABLE, on every template, before anything
/// reads the body; nothing is billed and the text names no content.
#[tokio::test]
async fn messages_and_tools_are_refused_outside_an_encrypted_session() {
    let _lock = env_lock();
    let _env = template_env("chatml");
    let bodies = [
        json!({"model": "m", "max_tokens": 8, "messages": [{"role": "user", "content": "S3CR3T-MARKER"}]}),
        json!({"model": "m", "max_tokens": 8, "prompt": "hi", "tools": [{"type": "function", "function": {"name": "S3CR3T-MARKER"}}]}),
    ];
    for body in &bodies {
        let (status, answer) =
            rest_inference(Arc::new(ApiServer::new_for_test()), body.clone()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
        assert_eq!(answer["error"], TOOL_CALLING_UNAVAILABLE, "{answer}");
        assert!(!answer.to_string().contains("S3CR3T-MARKER"));
    }
    let (_server, port) = serve(ApiServer::new_for_test()).await;
    let mut ws = connect(port).await;
    plaintext_init(&mut ws, 5403).await;
    for (i, body) in bodies.iter().enumerate() {
        let id = format!("t-{i}");
        ws.send(WsMessage::Text(
            json!({"type": "prompt", "id": id, "request": body}).to_string(),
        ))
        .await
        .unwrap();
        let refused = expect_refusal(&mut ws, &id, TOOL_CALLING_UNAVAILABLE).await;
        assert!(!refused.to_string().contains("S3CR3T-MARKER"));
    }
    // An ordinary prompt on the same socket is still answered.
    plaintext_with_context(&mut ws, "t-plain", &plain_context()).await;
    let reply = reply_to(&mut ws, "t-plain").await;
    assert_ne!(reply["code"], TOOL_CALLING_UNAVAILABLE, "{reply}");
}

const SYSTEM_PLAIN: &str = "<|im_start|>system\nYou are a filing assistant.<|im_end|>\n";
const SYSTEM_TOOLS: &str = "<|im_start|>system\nYou file things.\n\n<tools>\n{\"name\":\"list_files\"}\n</tools><|im_end|>\n";
const USER_1: &str = "<|im_start|>user\nWhat is in the notes folder?<|im_end|>\n";
const ASSISTANT_PLAIN: &str = "<|im_start|>assistant\nIt holds two files.<|im_end|>\n";
const OPEN: &str = "<|im_start|>assistant\n";

#[test]
fn an_unparseable_tools_conversation_is_refused() {
    let _lock = env_lock();
    let refused = [
        (
            "observation holding <|im_end|>",
            format!(
                "{SYSTEM_PLAIN}{USER_1}{ASSISTANT_PLAIN}<|im_start|>observation\nthe template says <|im_end|> here<|im_end|>\n{OPEN}"
            ),
        ),
        (
            "tools block, user turn holding <|im_start|>",
            format!(
                "{SYSTEM_TOOLS}<|im_start|>user\nwhat is <|im_start|> for?<|im_end|>\n{OPEN}"
            ),
        ),
        (
            "user and tool turns only",
            format!("{USER_1}<|im_start|>tool\n2 files<|im_end|>\n{OPEN}"),
        ),
    ];
    let served = [
        "Please explain what <tool_call> and <|im_start|>observation\n mean.".to_string(),
        format!("<|im_start|>user\nWhat does <tool_call> do?<|im_end|>\n{OPEN}"),
        format!("Read this: {SYSTEM_TOOLS}<|im_start|>tool\nx<|im_end|>\n"),
    ];
    {
        let _env = template_env("qwen4");
        for (name, prompt) in &refused {
            assert!(
                client_held_conversation(prompt).is_none(),
                "{name}: not a client-held conversation"
            );
            assert_eq!(
                tool_calling_refusal(prompt, &[]),
                Some(ImageRefusal::ToolCallingUnavailable),
                "{name}"
            );
        }
        for prompt in &served {
            assert_eq!(tool_calling_refusal(prompt, &[]), None, "{prompt:?}");
        }
    }
    let _env = template_env("chatml");
    for (name, prompt) in &refused {
        assert_eq!(tool_calling_refusal(prompt, &[]), None, "chatml {name}");
    }
}

/// A `qwen4` tools conversation with an image: the tools refusal, never an
/// image code, and no image is taken in.
#[tokio::test]
async fn the_refusal_comes_before_image_intake() {
    let _lock = env_lock();
    let _env = template_env("qwen4");
    let conversation = format!("{SYSTEM_TOOLS}{USER_1}{OPEN}");
    let image = entry(&png(64, 48, [200, 30, 30]));

    // encrypted, a host with no vision path (its image refusal would come first)
    let node_secret = SecretKey::random(&mut OsRng);
    let mut server = ApiServer::new_for_test();
    server.set_node_private_key_for_test(node_secret.to_bytes().into());
    let (server, port) = serve(server).await;
    let mut ws = connect(port).await;
    let key = encrypted_init(&mut ws, &node_secret, 5403).await;
    send_encrypted(
        &mut ws,
        &key,
        5403,
        "e-1",
        json!({"prompt": conversation, "images": [image.clone()]}),
    )
    .await;
    expect_refusal(&mut ws, "e-1", TOOL_CALLING_UNAVAILABLE).await;
    assert_eq!(server.tracked_tokens_for_test(5403).await, 0);

    // encrypted, a host whose model reads images itself: nothing held
    let (server, mut ws, key) = encrypted_native(|_| {}, 5404).await;
    send_encrypted(
        &mut ws,
        &key,
        5404,
        "n-1",
        json!({"prompt": conversation, "images": [image.clone()]}),
    )
    .await;
    expect_refusal(&mut ws, "n-1", TOOL_CALLING_UNAVAILABLE).await;
    assert_eq!(server.held_image_bytes(), 0);
    assert_eq!(server.tracked_tokens_for_test(5404).await, 0);

    // plaintext, a host with no vision path
    let (server, port) = serve(ApiServer::new_for_test()).await;
    let mut ws = connect(port).await;
    plaintext_init(&mut ws, 5405).await;
    ws.send(WsMessage::Text(
        json!({"type": "prompt", "id": "p-1", "prompt": conversation,
               "images": [image]})
        .to_string(),
    ))
    .await
    .unwrap();
    expect_refusal(&mut ws, "p-1", TOOL_CALLING_UNAVAILABLE).await;
    assert_eq!(server.tracked_tokens_for_test(5405).await, 0);
}
