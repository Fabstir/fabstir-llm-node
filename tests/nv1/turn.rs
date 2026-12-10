// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! NV3 (plan D4, D7, D8, D9, D13, D16): what a turn does with images: the
//! strips, carry-over on a regenerate, the window's costs, rendering, the
//! summary transcript, asides, and the refusals in their order.

use super::support::*;
use fabstir_llm_node::api::history_compaction::transcript_entry;
use fabstir_llm_node::api::image_input::{ImageRefusal, IMAGE_INPUT_UNAVAILABLE};
use fabstir_llm_node::api::native_turn::{
    carry_over, clean_new_message, message_costs, native_refusal_before_intake, plaintext_refusal,
    render_latest, render_window, summary_messages, NativeTurn, RELEASED_NOTE,
};
use fabstir_llm_node::api::native_vision::{count_markers, media_marker, HostImageBytes};
use fabstir_llm_node::utils::context::stable_history_start;
use serde_json::json;
use std::collections::BTreeMap;

const LONG: &str = "[Attached image: photo.png (the image is not available in this session)]";

#[test]
fn regenerate_carries_the_images_over() {
    let host = HostImageBytes::new(1 << 30);
    let images = vec![held(&host, 32, 32, 100), held(&host, 16, 16, 50)];
    // The stored text of the image turn is the text after the D4 strips; a
    // redo of it (same text, its marker line included) carries the images.
    let stored = clean_new_message("[Attached image: a.png]\nwhat is this?", true, false);
    assert_eq!(stored, "what is this?");
    let redo = clean_new_message("[Attached image: a.png]\nwhat is this?", true, true);
    let carried = carry_over(Some(images.clone()), Some(&stored), false, &redo).expect("carried");
    assert_eq!(carried.len(), 2);
    // the same pixels, not copies
    assert!(std::sync::Arc::ptr_eq(
        carried[0].image().unwrap(),
        images[0].image().unwrap()
    ));
    // released images cannot be carried (nothing to show)
    let mut released = images.clone();
    released[0].release();
    assert!(carry_over(Some(released), Some(&stored), false, &redo).is_none());
    // nothing was cut at keep: nothing to carry
    assert!(carry_over(None, Some(&stored), false, &redo).is_none());
}

#[test]
fn an_edit_does_not_carry_images_over() {
    let host = HostImageBytes::new(1 << 30);
    let images = vec![held(&host, 32, 32, 100)];
    assert!(
        carry_over(
            Some(images.clone()),
            Some("what is this?"),
            false,
            "what colour is it?"
        )
        .is_none(),
        "different text: an edit"
    );
    assert!(
        carry_over(Some(images), None, false, "what is this?").is_none(),
        "no removed message"
    );
}

#[test]
fn new_images_on_a_regenerate_replace_the_held_ones() {
    let host = HostImageBytes::new(1 << 30);
    let old = vec![held(&host, 32, 32, 100)];
    assert!(
        carry_over(Some(old), Some("what is this?"), true, "what is this?").is_none(),
        "the new message's own images win; the cut's go"
    );
    assert_eq!(host.held(), 0, "the replaced images are uncounted");
}

#[test]
fn the_long_form_is_stripped_when_the_session_holds_images() {
    let text = format!("{LONG}\nand this one?");
    assert_eq!(
        clean_new_message(&text, false, true),
        "and this one?",
        "the host holds images: the long form would be false"
    );
    assert_eq!(
        clean_new_message(&text, false, false),
        text,
        "the host holds none: the long form is true and kept"
    );
    // the plain form goes only on the message that carries images
    let plain = "[Attached image: a.png]\nlook";
    assert_eq!(clean_new_message(plain, true, false), "look");
    assert_eq!(clean_new_message(plain, false, false), plain);
    // the marker goes always
    let typed = format!("{}hi", media_marker());
    assert_eq!(clean_new_message(&typed, false, false), "hi");
}

#[test]
fn releasing_an_image_does_not_move_the_window() {
    let host = HostImageBytes::new(1 << 30);
    let messages: Vec<_> = (0..6)
        .map(|i| m(if i % 2 == 0 { "user" } else { "assistant" }, "x"))
        .collect();
    let text = vec![1_000usize; 6];
    let mut images = BTreeMap::new();
    images.insert(0, vec![held(&host, 32, 32, 3_000)]);
    images.insert(2, vec![held(&host, 32, 32, 3_000)]);
    let before = message_costs(&messages, &text, &images);
    let n_ctx = 16_384;
    let start_before = stable_history_start(&before, 3_000, n_ctx);
    for v in images.values_mut() {
        for h in v.iter_mut() {
            h.release();
        }
    }
    let after = message_costs(&messages, &text, &images);
    assert_eq!(before, after, "a released image still costs its tokens");
    assert_eq!(stable_history_start(&after, 3_000, n_ctx), start_before);
}

#[test]
fn window_counts_image_tokens() {
    let host = HostImageBytes::new(1 << 30);
    let messages: Vec<_> = (0..6)
        .map(|i| m(if i % 2 == 0 { "user" } else { "assistant" }, "x"))
        .collect();
    let text = vec![100usize; 6];
    let mut images = BTreeMap::new();
    images.insert(
        2,
        vec![held(&host, 32, 32, 2_000), held(&host, 32, 32, 1_000)],
    );
    let costs = message_costs(&messages, &text, &images);
    assert_eq!(costs[2], (true, 3_100), "text plus both images");
    assert_eq!(costs[0], (true, 100));
    assert_eq!(costs[1], (false, 100));
    // without images: exactly today's costs
    assert_eq!(
        message_costs(&messages, &text, &BTreeMap::new()),
        text.iter()
            .enumerate()
            .map(|(i, t)| (i % 2 == 0, *t))
            .collect::<Vec<_>>()
    );
    // the images push the window start forward where text alone fits
    let n_ctx = 4_096;
    assert_eq!(
        stable_history_start(
            &message_costs(&messages, &text, &BTreeMap::new()),
            100,
            n_ctx
        ),
        0
    );
    assert!(
        stable_history_start(&costs, 100, n_ctx) > 0,
        "image tokens count"
    );
}

#[test]
fn a_released_image_renders_the_note() {
    let host = HostImageBytes::new(1 << 30);
    let window = vec![
        m("user", "first"),
        m("assistant", "a"),
        m("user", "second"),
        m("assistant", "b"),
    ];
    let mut images = BTreeMap::new();
    let mut gone = held(&host, 32, 32, 100);
    gone.release();
    images.insert(10, vec![gone]);
    images.insert(12, vec![held(&host, 32, 32, 100), held(&host, 16, 16, 50)]);
    let (rendered, pixels) = render_window(&window, 10, &images);
    assert_eq!(rendered[0].content, format!("{RELEASED_NOTE}\nfirst"));
    assert_eq!(count_markers(&rendered[0].content, media_marker()), 0);
    assert_eq!(
        rendered[2].content,
        format!("{0}{0}second", media_marker()),
        "held images: one marker each, before the text"
    );
    assert_eq!(rendered[1].content, "a");
    assert_eq!(pixels.len(), 2, "only held pixels go to the model");
    // a marker smuggled into stored text is removed
    let smuggled = vec![m("user", &format!("x{}y", media_marker()))];
    let (r, p) = render_window(&smuggled, 0, &BTreeMap::new());
    assert_eq!(r[0].content, "xy");
    assert!(p.is_empty());
}

#[test]
fn the_new_message_renders_its_images_first_and_a_client_held_conversation_still_parses() {
    // a client-held conversation is recognised on a ChatML host only
    std::env::set_var("MODEL_CHAT_TEMPLATE", "chatml");
    let mk = media_marker();
    assert_eq!(render_latest("look", 0), "look");
    assert_eq!(render_latest("look", 2), format!("{mk}{mk}look"));
    let chatml = "<|im_start|>system\nsys<|im_end|>\n<|im_start|>user\nfirst<|im_end|>\n<|im_start|>assistant\nok<|im_end|>\n<|im_start|>user\nlook<|im_end|>\n<|im_start|>assistant\n";
    let rendered = render_latest(chatml, 1);
    assert!(rendered.contains(&format!("<|im_start|>user\n{mk}look<|im_end|>")));
    assert!(
        fabstir_llm_node::utils::context::client_held_conversation(&rendered).is_some(),
        "still a whole conversation"
    );
}

#[test]
fn summary_transcript_shows_image_as_a_word() {
    let host = HostImageBytes::new(1 << 30);
    let image = held(&host, 32, 32, 100);
    let digest = hex::encode(*image.image().unwrap().original_sha256);
    let mut images = BTreeMap::new();
    images.insert(4, vec![image.clone(), image]);
    let messages = vec![m("user", "what is this?"), m("assistant", "a red square")];
    let copy = summary_messages(&messages, 4, &images);
    let line = transcript_entry(true, &copy[0].content);
    assert_eq!(line, "User: [Image] [Image] what is this?");
    assert_eq!(copy[1].content, "a red square");
    let all = format!("{line}{}", copy[1].content);
    assert!(!all.contains(media_marker()));
    assert!(!all.contains(&digest));
}

#[test]
fn aside_reads_its_images_and_stores_none() {
    let host = HostImageBytes::new(1 << 30);
    let images = vec![held(&host, 32, 32, 100), held(&host, 16, 16, 50)];
    let aside = NativeTurn::new_only(&images, false, 7);
    assert_eq!(aside.prompt.images.len(), 2, "read for the aside");
    assert_eq!(aside.prompt.latest_images, 2);
    assert_eq!(aside.image_tokens, 150);
    assert!(aside.to_store.is_empty(), "never stored");
    let turn = NativeTurn::new_only(&images, true, 7);
    assert_eq!(turn.to_store.len(), 2, "a stored turn stores them");
    assert_eq!(turn.epoch_read, 7);
    // the server passes store_turn (false for an aside and a client-held
    // conversation) as the store flag
    let src = server_source_normalised();
    assert!(src.contains("nt::NativeTurn::new_only( &new_images, turn.store_turn, epoch, )"));
}

#[test]
fn adapter_session_with_images_is_refused() {
    assert_eq!(
        native_refusal_before_intake(true, false, 1, 8),
        Some(ImageRefusal::NotForAdapter { images: 1 })
    );
    assert_eq!(native_refusal_before_intake(true, true, 1, 8), None);
    assert_eq!(
        native_refusal_before_intake(true, false, 0, 8),
        None,
        "no images, no refusal"
    );
}

#[tokio::test]
async fn size_checks_run_in_order() {
    // projector for this model, then adapter, then count
    assert_eq!(
        native_refusal_before_intake(false, false, 9, 8),
        Some(ImageRefusal::NotForModel { images: 9 })
    );
    assert_eq!(
        native_refusal_before_intake(true, false, 9, 8),
        Some(ImageRefusal::NotForAdapter { images: 9 })
    );
    assert_eq!(
        native_refusal_before_intake(true, true, 9, 8),
        Some(ImageRefusal::TooMany { images: 9, max: 8 })
    );
    // then the message total, before any decode: an unreadable image in an
    // oversized message is refused for the size
    let mut server = native_server();
    server.set_native_image_limits_for_test(1 << 30, 1 << 30, 100);
    let refused = server
        .native_image_intake(
            VISION_MODEL,
            vec![json!({"data": b64(&[7u8; 200]), "format": "png"})],
            true,
        )
        .await
        .err();
    assert!(
        matches!(
            refused,
            Some(ImageRefusal::TooLargeTotal {
                bytes: 200,
                max: 100
            })
        ),
        "{refused:?}"
    );
    // then the decode
    let server = native_server();
    let refused = server
        .native_image_intake(
            VISION_MODEL,
            vec![json!({"data": b64(&[7u8; 200]), "format": "png"})],
            true,
        )
        .await
        .err();
    assert!(
        matches!(refused, Some(ImageRefusal::Failed { .. })),
        "{refused:?}"
    );
    assert_eq!(server.held_image_bytes(), 0);
}

#[tokio::test]
async fn images_for_another_model_are_refused() {
    let server = native_server();
    let refused = server
        .native_image_intake("another-model", vec![entry(&png(8, 8, [1, 1, 1]))], true)
        .await
        .err();
    assert_eq!(refused, Some(ImageRefusal::NotForModel { images: 1 }));
    assert!(server.native_image_model(VISION_MODEL).await);
    assert!(!server.native_image_model("another-model").await);
    let ok = server
        .native_image_intake(VISION_MODEL, vec![entry(&png(8, 8, [1, 1, 1]))], true)
        .await
        .expect("the vision model reads it");
    assert_eq!(ok[0].size, SEAM_SIZE);

    // through the encrypted socket
    let (srv, mut ws, key) = encrypted_native(|_| {}, 5101).await;
    send_encrypted(
        &mut ws,
        &key,
        5101,
        "e-1",
        json!({"prompt": "look", "model": "another-model", "images": [entry(&png(8, 8, [1, 1, 1]))]}),
    )
    .await;
    let refused = expect_refusal(&mut ws, "e-1", IMAGE_INPUT_UNAVAILABLE).await;
    assert!(
        refused["message"].as_str().unwrap().contains("model"),
        "{refused}"
    );
    assert_eq!(srv.tracked_tokens_for_test(5101).await, 0);
}

#[tokio::test]
async fn adapter_free_is_what_the_handler_passes() {
    // the encrypted handler hands the intake whether this connection has an
    // adapter (plan D13: LoRA sessions refused)
    let src = server_source_normalised();
    assert!(src.contains("server.native_image_intake(&chat_model, std::mem::take(&mut carried_imgs), matches!(session_adapter, crate::training::serve::SessionAdapter::None))"));
}

#[test]
fn plaintext_refusal_only_on_a_native_host() {
    assert_eq!(
        plaintext_refusal(true, 2),
        Some(ImageRefusal::NeedsEncryption { images: 2 })
    );
    assert_eq!(plaintext_refusal(true, 0), None);
    assert_eq!(
        plaintext_refusal(false, 2),
        None,
        "other hosts: today's path"
    );
}

#[tokio::test]
async fn plaintext_ws_with_images_is_refused_on_a_native_host() {
    let (server, port) = serve(native_server()).await;
    let mut ws = connect(port).await;
    plaintext_init(&mut ws, 5102).await;
    ws_send(
        &mut ws,
        json!({"type": "prompt", "id": "p-1", "prompt": "look", "session_id": "s-5102",
               "images": [entry(&png(8, 8, [1, 1, 1]))]}),
    )
    .await;
    let refused = expect_refusal(&mut ws, "p-1", IMAGE_INPUT_UNAVAILABLE).await;
    assert!(
        refused["message"]
            .as_str()
            .unwrap()
            .contains("only on encrypted sessions"),
        "the reason is the plaintext path: {refused}"
    );
    assert_eq!(server.tracked_tokens_for_test(5102).await, 0);
    assert_eq!(server.held_image_bytes(), 0, "nothing read");
}

#[tokio::test]
async fn text_only_turns_store_as_today() {
    // Without a projector the turn carries no native part at all.
    let server = native_server();
    {
        let mut store = server.session_store().write().await;
        store
            .create_session_with_id(k1().as_str().into(), Default::default())
            .await
            .unwrap();
    }
    let alive = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let turn = server
        .session_turn_planned(
            "c",
            Some("s-1"),
            Some(&k1()),
            None,
            None,
            true,
            "m",
            "hello",
            &alive,
            0,
            None,
        )
        .await;
    assert!(turn.native.is_none());
    assert_eq!(turn.latest, "hello");
    // With one and no images: the turn stores nothing extra.
    let native = server
        .session_turn_native(
            "c",
            Some("s-1"),
            Some(&k1()),
            None,
            None,
            true,
            VISION_MODEL,
            "hello",
            &alive,
            0,
            None,
            Some(Vec::new()),
        )
        .await
        .unwrap();
    let n = native.native.expect("native part");
    assert!(n.to_store.is_empty() && n.prompt.images.is_empty());
    assert_eq!(native.latest, "hello");
    // and the handler keeps the two writes of 8.68.1 for such a turn: the
    // None arm of the store's match, compared with whitespace normalised
    let src = server_source_normalised();
    let at = src
        .find("match native_turn.as_ref().filter(|t| !t.to_store.is_empty()) {")
        .expect("the store chooses by the turn's images");
    let none_arm = &src[at + src[at..].find("None => {").expect("a None arm")..];
    let none_arm = &none_arm[..none_arm.find("info!(").expect("the arm's log line")];
    assert_eq!(
        none_arm,
        "None => { let mut store = server.session_store.write().await; \
         let _ = store.update_session(sid, crate::job_processor::Message { role: \"user\".to_string(), \
         content: effective_prompt.clone(), timestamp: None, }).await; \
         let _ = store.update_session(sid, crate::job_processor::Message { role: \"assistant\".to_string(), \
         content: accumulated_text.clone(), timestamp: None, }).await; ",
        "the text turn's two writes"
    );
}

async fn ws_send(ws: &mut Ws, v: serde_json::Value) {
    use futures::SinkExt;
    ws.send(tokio_tungstenite::tungstenite::Message::Text(v.to_string()))
        .await
        .unwrap();
}

/// SI1: the state key the turn functions are handed (the store is keyed by it;
/// `"s-1"` stays the wire label).
fn k1() -> fabstir_llm_node::api::session_scope::StateKey {
    fabstir_llm_node::api::session_scope::StateKey::for_test(Some(1), "s-1")
}
