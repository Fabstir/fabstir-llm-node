// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! Q4.3b (plan `IMPLEMENTATION-QWEN4-HOST2.md`, D10a, G16a, G16b): with
//! `MODEL_CHAT_TEMPLATE=qwen4` a client-held conversation that carries tools
//! (a `<tools>` block in a system turn, a `tool` or `observation` turn, a
//! `<tool_call>` in an assistant turn) is refused with
//! `TOOL_CALLING_UNAVAILABLE`: the image refusal's frame pair on the
//! WebSocket, 400 on REST, nothing billed, stored or sent to a model. On
//! `chatml` the same conversation is served as in 8.69.0 (D5).
//!
//! The conversations are written in the orchestrator daemon's layout (G16a;
//! `fixtures/chatml/client_held_agent_tools.txt` shows the shape), one mark
//! per case so each check is seen on its own. The socket rows run the real
//! router with no engine loaded: a turn that is not refused fails at the
//! missing engine, so a refusal that arrives instead proves the turn never
//! got that far.

use super::chatml_fixtures::CLIENT_AGENT_TOOLS;
use super::nv1_support::{
    connect, encrypted_init, expect_refusal, plaintext_init, reply_to, send_encrypted, serve, Ws,
};
use super::{check_fixture, env_lock, EnvGuard};
use axum::body::Body;
use axum::http::{Request, StatusCode};
use fabstir_llm_node::api::image_input::{
    tool_calling_refusal, ImageRefusal, TOOL_CALLING_UNAVAILABLE,
};
use fabstir_llm_node::api::native_turn::render_latest;
use fabstir_llm_node::api::native_vision::media_marker;
use fabstir_llm_node::api::server::ApiServer;
use fabstir_llm_node::utils::context::{
    build_prompt_with_context, client_held_conversation, conversation_carries_tools,
};
use futures::SinkExt;
use k256::SecretKey;
use rand::rngs::OsRng;
use serde_json::{json, Value};
use std::sync::Arc;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tower::ServiceExt;

/// The client-facing text of the refusal, fixed (plan D10a).
const REFUSAL_TEXT: &str = "This host's model does not take tools written into a prompt, so a conversation that carries tool definitions, tool calls or tool results in that form was not run. Nothing was billed. Send the tools as `messages` and `tools` to a host whose /v1/version says capabilities.toolCalling is true, or send the conversation without tools.";

// ---- the daemon's turns (G16a) ----

const SYSTEM_PLAIN: &str = "<|im_start|>system\nYou are a filing assistant.<|im_end|>\n";
const SYSTEM_TOOLS: &str = "<|im_start|>system\nYou are a filing assistant.\n\n# Tools\n\nYou may call one or more functions to assist with the user query.\n\n<tools>\n{\"type\":\"function\",\"function\":{\"name\":\"list_files\",\"description\":\"List files in a folder\",\"parameters\":{\"type\":\"object\",\"properties\":{\"folder\":{\"type\":\"string\"}},\"required\":[\"folder\"]}}}\n</tools>\n\nFor each function call, return a json object within <tool_call></tool_call> tags.<|im_end|>\n";
const USER_1: &str = "<|im_start|>user\nWhat is in the notes folder?<|im_end|>\n";
const ASSISTANT_PLAIN: &str = "<|im_start|>assistant\nIt holds two files.<|im_end|>\n";
const ASSISTANT_CALL: &str = "<|im_start|>assistant\n<tool_call>\n{\"name\":\"list_files\",\"arguments\":{\"folder\":\"notes\"}}\n</tool_call><|im_end|>\n";
const OBSERVATION: &str = "<|im_start|>observation\nshopping.txt\nideas.txt<|im_end|>\n";
const TOOL: &str = "<|im_start|>tool\n2 files listed.<|im_end|>\n";
const USER_2: &str = "<|im_start|>user\nAnd which is longer?<|im_end|>\n";
const OPEN: &str = "<|im_start|>assistant\n";

/// One case per mark: (name, conversation).
fn carrying_tools() -> Vec<(&'static str, String)> {
    vec![
        ("tools block", format!("{SYSTEM_TOOLS}{USER_1}{OPEN}")),
        (
            "observation turn",
            format!("{SYSTEM_PLAIN}{USER_1}{ASSISTANT_PLAIN}{OBSERVATION}{OPEN}"),
        ),
        (
            "tool turn",
            format!("{SYSTEM_PLAIN}{USER_1}{ASSISTANT_PLAIN}{TOOL}{OPEN}"),
        ),
        (
            "tool call",
            format!("{SYSTEM_PLAIN}{USER_1}{ASSISTANT_CALL}{USER_2}{OPEN}"),
        ),
    ]
}

/// The same conversation with no tools at all.
fn without_tools() -> String {
    format!("{SYSTEM_PLAIN}{USER_1}{ASSISTANT_PLAIN}{USER_2}{OPEN}")
}

fn template_env(template: &str) -> EnvGuard {
    let mut env = EnvGuard::new();
    env.set("MODEL_CHAT_TEMPLATE", Some(template));
    env.set("DEFAULT_THINKING_MODE", None);
    env
}

#[test]
fn a_qwen4_conversation_that_carries_tools_is_refused() {
    let _lock = env_lock();
    let _env = template_env("qwen4");
    for (name, conversation) in carrying_tools() {
        let turns = client_held_conversation(&conversation)
            .unwrap_or_else(|| panic!("{name}: a client-held conversation"));
        assert!(conversation_carries_tools(&turns), "{name}: carries tools");
        assert_eq!(
            tool_calling_refusal(&conversation, &[]),
            Some(ImageRefusal::ToolCallingUnavailable),
            "{name}: refused"
        );
    }
    // the negative: no tools, not refused, rendered in Qwen4's layout (D10)
    let plain = without_tools();
    let turns = client_held_conversation(&plain).expect("a client-held conversation");
    assert!(!conversation_carries_tools(&turns));
    assert_eq!(tool_calling_refusal(&plain, &[]), None);
    assert_eq!(
        build_prompt_with_context(&[], &plain, None),
        "<|im_start|>system\nReasoning effort is set to high.<|im_end|>\n\
         <|im_start|>system\nYou are a filing assistant.<|im_end|>\n\
         <|im_start|>user\nWhat is in the notes folder?<|im_end|>\n\
         <|im_start|>assistant\n<think></think>It holds two files.<|im_end|>\n\
         <|im_start|>user\nAnd which is longer?<|im_end|>\n\
         <|im_start|>assistant\n<think>"
    );
    // a `<tools>` without its closing tag is not a tools block
    let half = format!(
        "{}{USER_1}{OPEN}",
        SYSTEM_PLAIN.replace("assistant.", "assistant. Mention <tools> freely.")
    );
    assert_eq!(tool_calling_refusal(&half, &[]), None);
}

/// How the two older bridges (openai-bridge, claude-bridge) describe tools: "# Tools"
/// text with `<tool_call>` instructions in the system turn and NO `<tools>` block.
const SYSTEM_BRIDGE: &str = "<|im_start|>system\nYou are a filing assistant.\n\n# Tools\n\nYou may call functions. For each function call, return a JSON object within <tool_call></tool_call> tags:\n<tool_call>\n{\"name\": <function-name>, \"arguments\": <args-json-object>}\n</tool_call>\n\n- list_files(folder): lists a folder<|im_end|>\n";

/// 8.71.0 (plan TC1 D14a): 8.70.0 looked for a `<tools>` block, so it served and
/// billed a bridge's FIRST agent turn on a qwen4 host and refused only from the
/// second. A system turn that contains `<tool_call>` is now a mark of its own.
#[test]
fn a_bridge_style_first_turn_is_refused_on_qwen4() {
    let _lock = env_lock();
    let first = format!("{SYSTEM_BRIDGE}{USER_1}{OPEN}");
    // one the parser cannot split: a user turn that quotes a turn header
    let unparseable =
        format!("{SYSTEM_BRIDGE}<|im_start|>user\nWhat does <|im_start|> mean?<|im_end|>\n{OPEN}");
    {
        let _env = template_env("qwen4");
        assert!(client_held_conversation(&first).is_some());
        assert_eq!(
            tool_calling_refusal(&first, &[]),
            Some(ImageRefusal::ToolCallingUnavailable),
            "the first turn, parsed"
        );
        assert!(client_held_conversation(&unparseable).is_none());
        assert_eq!(
            tool_calling_refusal(&unparseable, &[]),
            Some(ImageRefusal::ToolCallingUnavailable),
            "the first turn, unparseable"
        );
        // a system turn that only talks about tools in words is still served
        let words = format!(
            "{}{USER_1}{OPEN}",
            SYSTEM_PLAIN.replace("assistant.", "assistant. You have no tools to call.")
        );
        assert_eq!(tool_calling_refusal(&words, &[]), None);
    }
    // on ChatML both are served as before
    let _env = template_env("chatml");
    assert_eq!(tool_calling_refusal(&first, &[]), None);
    assert_eq!(tool_calling_refusal(&unparseable, &[]), None);
}

#[test]
fn the_same_tools_conversation_is_served_on_chatml() {
    let _lock = env_lock();
    let _env = template_env("chatml");
    for (name, conversation) in carrying_tools() {
        assert_eq!(
            tool_calling_refusal(&conversation, &[]),
            None,
            "{name}: served on chatml"
        );
    }
    assert_eq!(tool_calling_refusal(CLIENT_AGENT_TOOLS, &[]), None);
    // rendered byte for byte as 8.69.0 rendered it
    let rendered = build_prompt_with_context(&[], CLIENT_AGENT_TOOLS, None);
    check_fixture("chatml", "client_held_agent_tools", rendered.as_bytes())
        .expect("8.69.0's rendering");
}

#[test]
fn the_refusal_message_holds_no_user_content() {
    let refusal = ImageRefusal::ToolCallingUnavailable;
    assert_eq!(refusal.code(), TOOL_CALLING_UNAVAILABLE);
    assert_eq!(TOOL_CALLING_UNAVAILABLE, "TOOL_CALLING_UNAVAILABLE");
    assert_eq!(refusal.message(), REFUSAL_TEXT);
    let frame = refusal.error_frame(Some("s-1"), Some(&json!("r-1")));
    assert_eq!(
        frame,
        json!({"type": "error", "code": TOOL_CALLING_UNAVAILABLE, "message": REFUSAL_TEXT,
               "session_id": "s-1", "id": "r-1"})
    );
    assert_eq!(
        refusal.stream_end_frame(Some(&json!("r-1"))),
        json!({"type": "stream_end", "reason": "error", "tokens_used": 0, "id": "r-1"})
    );
    assert_eq!(
        refusal.rest_body(),
        json!({"error": TOOL_CALLING_UNAVAILABLE, "message": REFUSAL_TEXT})
    );
}

#[test]
fn the_media_marker_survives_qwen4_cleaning() {
    let _lock = env_lock();
    let _env = template_env("qwen4");
    let marker = media_marker();
    // a plain message with two images
    let latest = render_latest("Describe what you see.", 2);
    assert_eq!(
        build_prompt_with_context(&[], &latest, None),
        format!(
            "<|im_start|>system\nReasoning effort is set to high.<|im_end|>\n\
             <|im_start|>user\n{marker}{marker}Describe what you see.<|im_end|>\n\
             <|im_start|>assistant\n<think>"
        )
    );
    // a client-held conversation: the markers open its last user turn
    let held = format!("{SYSTEM_PLAIN}{USER_1}{ASSISTANT_PLAIN}{USER_2}{OPEN}");
    let latest = render_latest(&held, 1);
    assert_eq!(
        build_prompt_with_context(&[], &latest, None),
        format!(
            "<|im_start|>system\nReasoning effort is set to high.<|im_end|>\n\
             <|im_start|>system\nYou are a filing assistant.<|im_end|>\n\
             <|im_start|>user\nWhat is in the notes folder?<|im_end|>\n\
             <|im_start|>assistant\n<think></think>It holds two files.<|im_end|>\n\
             <|im_start|>user\n{marker}And which is longer?<|im_end|>\n\
             <|im_start|>assistant\n<think>"
        )
    );
}

// ---- through the real server ----

/// SI1: the store is keyed by a key the node derives (the job and the client,
/// or the connection), never by the wire label, so the messages held for a
/// JOB are counted over every key of it. An entry for the job must exist (the
/// init made it), so the count is never of nothing.
async fn stored_messages(server: &ApiServer, job: u64) -> usize {
    let store = server.session_store().read().await;
    let of_job: Vec<_> = store
        .get_all_sessions()
        .await
        .into_iter()
        .filter(|s| fabstir_llm_node::api::session_scope::job_of_key(&s.id) == Some(job))
        .collect();
    assert!(!of_job.is_empty(), "the init stored no entry for job {job}");
    of_job.iter().map(|s| s.get_all_messages().len()).sum()
}

/// The refusal pair for `id`, its message the fixed text.
async fn expect_tools_refusal(ws: &mut Ws, id: &str) {
    let refused = expect_refusal(ws, id, TOOL_CALLING_UNAVAILABLE).await;
    assert_eq!(refused["message"], REFUSAL_TEXT, "{refused}");
    let text = refused.to_string();
    for user_content in ["list_files", "filing", "notes", "shopping"] {
        assert!(!text.contains(user_content), "{text}");
    }
}

/// A non-refused turn reaches inference, which fails here (no engine).
async fn expect_not_refused(ws: &mut Ws, id: &str) {
    let reply = reply_to(ws, id).await;
    assert_ne!(reply["code"], TOOL_CALLING_UNAVAILABLE, "{reply}");
}

async fn plaintext_prompt(ws: &mut Ws, job: u64, id: &str, prompt: &str) {
    ws.send(WsMessage::Text(
        json!({"type": "prompt", "id": id, "prompt": prompt, "session_id": format!("s-{job}")})
            .to_string(),
    ))
    .await
    .unwrap();
}

#[tokio::test]
async fn a_tools_refusal_bills_nothing_and_reaches_no_model() {
    let _lock = env_lock();
    let _env = template_env("qwen4");

    // the plaintext WebSocket
    let (server, port) = serve(ApiServer::new_for_test()).await;
    let mut ws = connect(port).await;
    plaintext_init(&mut ws, 5301).await;
    for (i, (name, conversation)) in carrying_tools().into_iter().enumerate() {
        let id = format!("p-{i}");
        plaintext_prompt(&mut ws, 5301, &id, &conversation).await;
        expect_tools_refusal(&mut ws, &id).await;
        assert_eq!(server.tracked_tokens_for_test(5301).await, 0, "{name}");
        assert_eq!(stored_messages(&server, 5301).await, 0, "{name}");
    }
    plaintext_prompt(&mut ws, 5301, "p-plain", &without_tools()).await;
    expect_not_refused(&mut ws, "p-plain").await;

    // the encrypted WebSocket
    let node_secret = SecretKey::random(&mut OsRng);
    let mut server = ApiServer::new_for_test();
    server.set_node_private_key_for_test(node_secret.to_bytes().into());
    let (server, port) = serve(server).await;
    let mut ws = connect(port).await;
    let key = encrypted_init(&mut ws, &node_secret, 5302).await;
    for (i, (name, conversation)) in carrying_tools().into_iter().enumerate() {
        let id = format!("e-{i}");
        send_encrypted(&mut ws, &key, 5302, &id, json!({"prompt": conversation})).await;
        expect_tools_refusal(&mut ws, &id).await;
        assert_eq!(server.tracked_tokens_for_test(5302).await, 0, "{name}");
        assert_eq!(stored_messages(&server, 5302).await, 0, "{name}");
    }
    send_encrypted(
        &mut ws,
        &key,
        5302,
        "e-plain",
        json!({"prompt": without_tools()}),
    )
    .await;
    expect_not_refused(&mut ws, "e-plain").await;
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

#[tokio::test]
async fn rest_answers_400_tool_calling_unavailable() {
    let _lock = env_lock();
    let _env = template_env("qwen4");
    let server = Arc::new(ApiServer::new_for_test());
    for (name, conversation) in carrying_tools() {
        let (status, body) = rest_inference(
            server.clone(),
            json!({"model": "m", "prompt": conversation, "max_tokens": 8, "job_id": 5303}),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{name}: {body}");
        assert_eq!(
            body,
            json!({"error": TOOL_CALLING_UNAVAILABLE, "message": REFUSAL_TEXT}),
            "{name}"
        );
    }
    assert_eq!(server.tracked_tokens_for_test(5303).await, 0);
    // without tools the route goes on to inference (which fails here: no engine)
    let (status, body) = rest_inference(
        server,
        json!({"model": "m", "prompt": without_tools(), "max_tokens": 8}),
    )
    .await;
    assert_ne!(body["error"], TOOL_CALLING_UNAVAILABLE, "{status} {body}");
    assert_ne!(status, StatusCode::BAD_REQUEST, "{body}");
}
