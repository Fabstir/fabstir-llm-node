// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! The `client_held_conversation` mark (plan CC1 D7): the client says that its
//! prompt is the whole conversation. No engine, no GPU: the turn's planning is
//! what decides, and it is read here.

use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use fabstir_llm_node::api::handlers::client_held_mark;
use fabstir_llm_node::api::server::{ApiServer, TurnInputs};
use fabstir_llm_node::job_processor::Message;
use serde_json::json;

const SESSION: &str = "s-cc1";

/// SI1: state is filed under a key the node derives; the label `SESSION`
/// names it on the wire only.
fn key() -> fabstir_llm_node::api::session_scope::StateKey {
    fabstir_llm_node::api::session_scope::StateKey::for_test(Some(77), "s-cc1")
}
const PLAIN: &str = "Invent a name for a new colour and describe it in one sentence.";
const ONE_TURN: &str = "<|im_start|>user\nInvent a name for a new colour and describe it in one sentence.<|im_end|>\n<|im_start|>assistant\n";
const WHOLE: &str = "<|im_start|>system\nYou are a helpful assistant.<|im_end|>\n<|im_start|>user\nInvent a name for a new colour.<|im_end|>\n<|im_start|>assistant\n";

fn message(role: &str, content: &str) -> Message {
    Message {
        role: role.into(),
        content: content.into(),
        timestamp: None,
    }
}

/// `MODEL_CHAT_TEMPLATE` is the PROCESS's setting: every test that plans a turn
/// holds this lock from before it sets the variable until it has finished, so
/// that tests running side by side cannot change it under one another.
static TEMPLATE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// A server whose session holds two earlier turns of some OTHER conversation.
/// Call with the [`TEMPLATE`] lock held.
async fn server_with_history() -> ApiServer {
    std::env::set_var("MODEL_CHAT_TEMPLATE", "chatml");
    let server = ApiServer::new_for_test();
    let mut store = server.session_store().write().await;
    store
        .create_session_with_id(key().as_str().to_string(), Default::default())
        .await
        .unwrap();
    for m in [
        message("user", "What is the capital of France?"),
        message("assistant", "Paris."),
        message("user", "And of Italy?"),
        message("assistant", "Rome."),
    ] {
        store.update_session(key().as_str(), m).await.unwrap();
    }
    drop(store);
    server
}

async fn stored(server: &ApiServer) -> usize {
    let store = server.session_store().read().await;
    store
        .get_session(key().as_str())
        .await
        .map_or(0, |s| s.get_all_messages().len())
}

async fn plan(
    server: &ApiServer,
    session: Option<&str>,
    prompt: &str,
    marked: bool,
    native: bool,
) -> TurnInputs {
    let alive = Arc::new(AtomicBool::new(true));
    // each label its own key (the label SESSION is `key()`'s)
    let key = session.map(|s| fabstir_llm_node::api::session_scope::StateKey::for_test(Some(77), s));
    server
        .session_turn_marked(
            "conn-1",
            session,
            key.as_ref(),
            Some(77),
            Some(&[7u8; 32]),
            true,
            "tiny-vicuna",
            prompt,
            &alive,
            0,
            None,
            if native { Some(Vec::new()) } else { None },
            marked,
        )
        .await
        .expect("planned")
}

#[tokio::test]
async fn a_marked_single_message_gets_no_stored_history_and_stores_none() {
    let _template = TEMPLATE.lock().await;
    let server = server_with_history().await;
    for prompt in [PLAIN, ONE_TURN] {
        // Unmarked: the next turn of the host-held chat, as before.
        let unmarked = plan(&server, Some(SESSION), prompt, false, false).await;
        assert_eq!(unmarked.history.len(), 4, "the stored chat goes in front");
        assert!(unmarked.store_turn, "and the turn is stored");
        // Marked: on its own, not stored.
        let marked = plan(&server, Some(SESSION), prompt, true, false).await;
        assert!(
            marked.history.is_empty(),
            "no stored history in front of a marked turn"
        );
        assert!(!marked.store_turn, "nothing of a marked turn is stored");
        assert_eq!(
            marked.latest, prompt,
            "the prompt is the whole conversation"
        );
        assert!(marked.summary.is_none() && marked.pending_summary.is_none());
    }
    assert_eq!(
        stored(&server).await,
        4,
        "the stored history is left as it was"
    );
}

#[tokio::test]
async fn a_marked_turn_is_planned_as_the_first_message_of_a_new_chat_is() {
    // What the renderer is given must be the same: the latest message, no
    // history, no summary. (Whether the turn is stored, and the history figures,
    // differ by design.) Also on a host that reads images itself, where a
    // message's text is cleaned of the page's attachment lines.
    let _template = TEMPLATE.lock().await;
    let server = server_with_history().await;
    let with_marker =
        "[Attached image: photo.png (the image is not available in this session)]\nWhat is this?";
    for native in [false, true] {
        for prompt in [PLAIN, ONE_TURN, with_marker] {
            let marked = plan(&server, Some(SESSION), prompt, true, native).await;
            // A chat the host has never seen: its first message.
            let first = plan(&server, Some("s-new"), prompt, false, native).await;
            assert_eq!(marked.latest, first.latest, "native={native}: {prompt:?}");
            assert_eq!(marked.history.len(), first.history.len());
            assert!(first.history.is_empty());
            assert_eq!(marked.summary, first.summary);
            assert_eq!(marked.native.is_some(), first.native.is_some());
            if let (Some(a), Some(b)) = (marked.native.as_ref(), first.native.as_ref()) {
                assert_eq!(a.prompt.images.len(), b.prompt.images.len());
                assert!(a.to_store.is_empty(), "a marked turn keeps no image");
            }
        }
    }
}

#[tokio::test]
async fn a_marked_turn_is_never_stored_whatever_the_host_holds() {
    let _template = TEMPLATE.lock().await;
    let server = server_with_history().await;
    // No session at all, and a session the host has no entry for.
    assert!(!plan(&server, None, PLAIN, true, false).await.store_turn);
    assert!(
        !plan(&server, Some("s-unknown"), PLAIN, true, false)
            .await
            .store_turn
    );
    // Unmarked, both are stored as before.
    assert!(plan(&server, None, PLAIN, false, false).await.store_turn);
    assert!(
        plan(&server, Some("s-unknown"), PLAIN, false, false)
            .await
            .store_turn
    );
}

#[tokio::test]
async fn a_conversation_recognised_by_its_shape_is_unchanged_by_the_mark() {
    let _template = TEMPLATE.lock().await;
    let server = server_with_history().await;
    let by_shape = plan(&server, Some(SESSION), WHOLE, false, false).await;
    let marked = plan(&server, Some(SESSION), WHOLE, true, false).await;
    assert!(
        by_shape.history.is_empty() && !by_shape.store_turn,
        "client-held by its shape, as since 8.67.9"
    );
    assert_eq!(marked.latest, by_shape.latest);
    assert_eq!(marked.history.len(), by_shape.history.len());
    assert_eq!(marked.store_turn, by_shape.store_turn);
    assert_eq!(marked.windowed, by_shape.windowed);
    assert_eq!(marked.held, by_shape.held);
}

#[tokio::test]
async fn on_a_host_with_another_template_the_mark_means_the_same_two_things() {
    let _template = TEMPLATE.lock().await;
    let server = server_with_history().await;
    std::env::set_var("MODEL_CHAT_TEMPLATE", "harmony");
    // Here nothing is recognised by shape, so an unmarked whole conversation is
    // the next turn of the stored chat...
    let unmarked = plan(&server, Some(SESSION), WHOLE, false, false).await;
    // ...and a marked one is on its own and not stored.
    let marked = plan(&server, Some(SESSION), WHOLE, true, false).await;
    std::env::set_var("MODEL_CHAT_TEMPLATE", "chatml");
    assert_eq!(unmarked.history.len(), 4);
    assert!(marked.history.is_empty() && !marked.store_turn);
    assert_eq!(marked.latest, WHOLE);
}

#[test]
fn the_mark_is_a_boolean_or_it_is_refused() {
    assert_eq!(
        client_held_mark(&json!({"prompt": "hi"})),
        Ok(false),
        "absent"
    );
    assert_eq!(
        client_held_mark(&json!({"client_held_conversation": false})),
        Ok(false)
    );
    assert_eq!(
        client_held_mark(&json!({"client_held_conversation": true})),
        Ok(true)
    );
    for bad in [
        json!("true"),
        json!(1),
        json!(null),
        json!([true]),
        json!({"v": true}),
    ] {
        let refused = client_held_mark(&json!({"client_held_conversation": bad}));
        assert!(refused.is_err(), "{bad} is not a boolean");
        assert!(
            !refused.unwrap_err().contains("hi"),
            "the refusal quotes nothing of the request"
        );
    }
    // Only this spelling, only in the payload it is given.
    assert_eq!(
        client_held_mark(&json!({"clientHeldConversation": true})),
        Ok(false)
    );
}

#[test]
fn a_bad_mark_is_refused_before_images_and_before_a_tool_turn_is_prepared() {
    let src: String = include_str!("../../src/api/server.rs")
        .lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .flat_map(str::chars)
        .filter(|c| !c.is_whitespace())
        .collect();
    let mark = src
        .find("letclient_holds=matchcrate::api::handlers::client_held_mark(&decrypted_json){")
        .expect("the mark is read from the decrypted payload");
    let refusal = src[mark..]
        .find(
            "TurnRefusal{code:crate::api::handlers::INVALID_REQUEST,message:message.to_string()};",
        )
        .expect("refused with INVALID_REQUEST")
        + mark;
    let tool_branch = src
        .find("letmuttool_prepared:Option<crate::api::tool_calling::serve::PreparedTurn>=None;")
        .expect("the tool branch");
    let images = src
        .find("server.native_image_intake(&chat_model,")
        .expect("the image intake");
    let planning = src
        .find(".session_turn_marked(connection_keys.conn_id(),")
        .expect("the encrypted path plans with the mark");
    assert!(mark < refusal && refusal < tool_branch && tool_branch < images && images < planning);
    // A marked turn that is not a conversation by its shape is planned as holding
    // none of the host's images (they are not shown to it), so that its text is
    // cleaned as a first message's is. Pinned here as source: a session that
    // really holds images needs a projector to build.
    assert!(src.contains("letshaped=crate::utils::context::client_held_conversation(plaintext_prompt).is_some();ifshaped||client_holds{letholds_images=shaped&&holds_images;"));
    // The planning call's last argument is the mark.
    let call_end = src[planning..].find(").await").unwrap() + planning;
    assert!(src[planning..call_end].ends_with("native_new,client_holds,"));
}
