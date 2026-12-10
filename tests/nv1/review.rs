// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! NV5 review fixes (builder E): the decode wait's limit and its refusal,
//! user text left byte for byte, no image key in a Debug print, a projector
//! that would go unused refuses the start, and a regenerate whose turn
//! stored nothing keeps its images for the retry.

use super::support::*;
use fabstir_llm_node::api::image_input::{ImageRefusal, IMAGE_INPUT_BUSY};
use fabstir_llm_node::api::native_turn::clean_new_message;
use fabstir_llm_node::api::native_vision::{
    strip_long_attachment_markers, strip_plain_attachment_markers, HostImageBytes,
};
use fabstir_llm_node::inference::vision_prompt::{GroupChunks, LayoutPart};
use std::sync::Arc;
use std::time::Duration;

/// A fenced code block with three blank lines inside it.
const CODE: &str = "Why does this print twice?\n```\nx = 1\n\n\n\nprint(x)\n```";

#[tokio::test(start_paused = true)]
async fn a_full_decode_queue_refuses_busy_after_a_minute() {
    let server = native_server();
    let permits = server.decode_permits_for_test();
    let _held = permits.clone().acquire_many_owned(2).await.unwrap();
    let started = tokio::time::Instant::now();
    let refused = tokio::time::timeout(
        Duration::from_secs(600),
        server.native_image_intake(VISION_MODEL, vec![entry(&png(8, 8, [1, 1, 1]))], true),
    )
    .await
    .expect("the wait for a decode slot has a limit")
    .err();
    assert_eq!(refused, Some(ImageRefusal::Busy));
    let waited = started.elapsed();
    assert!(
        waited >= Duration::from_secs(60) && waited < Duration::from_secs(61),
        "waited {waited:?}"
    );
    let busy = ImageRefusal::Busy;
    assert_eq!(busy.code(), IMAGE_INPUT_BUSY);
    assert_eq!(
        busy.message(),
        "This host is busy reading other images. Nothing was billed. Try again in a moment."
    );
    assert_eq!(server.held_image_bytes(), 0, "nothing read, nothing held");
    // a slot free again: the next message is read
    drop(_held);
    let ok = server
        .native_image_intake(VISION_MODEL, vec![entry(&png(8, 8, [1, 1, 1]))], true)
        .await
        .expect("read once a slot is free");
    assert_eq!(ok.len(), 1);
}

#[test]
fn text_with_nothing_to_strip_comes_back_byte_for_byte() {
    for (carries, holds) in [(false, true), (true, true), (true, false), (false, false)] {
        assert_eq!(clean_new_message(CODE, carries, holds), CODE);
    }
    assert_eq!(strip_plain_attachment_markers(CODE), CODE);
    assert_eq!(strip_long_attachment_markers(CODE), CODE);
    let spaced = "  indented first line\n\n\n\nand a gap  ";
    assert_eq!(strip_long_attachment_markers(spaced), spaced);
    assert_eq!(strip_plain_attachment_markers(spaced), spaced);
}

#[test]
fn a_strip_tidies_only_around_what_it_removed() {
    // the marker line goes with its newline; the code block keeps its gap
    let typed = format!("[Attached image: a.png]\n{CODE}");
    assert_eq!(clean_new_message(&typed, true, false), CODE);
    let long = format!(
        "{CODE}\n\n[Attached image: b.png (the image is not available in this session)]\n\nmore"
    );
    assert_eq!(
        clean_new_message(&long, false, true),
        format!("{CODE}\n\nmore"),
        "the gap left by the line is two newlines; the code's own gap stays"
    );
    assert_eq!(
        strip_plain_attachment_markers("a\n\n[Attached image: x.png]\n\nb\n\n\n\nc"),
        "a\n\nb\n\n\n\nc"
    );
}

#[tokio::test]
async fn a_code_block_in_a_chat_that_holds_images_is_planned_unchanged() {
    // the chat holds an image (stored with its first message); a follow-up
    // with a code block: the text the turn stores and commits is the user's
    let server = native_server();
    let host = HostImageBytes::new(1 << 30);
    {
        let mut store = server.session_store().write().await;
        store
            .create_session_with_id(k1().as_str().into(), Default::default())
            .await
            .unwrap();
    }
    let store = server.session_store().read().await;
    let e = store.history_summary_state(k1().as_str()).await.unwrap().0;
    store
        .store_turn(
            k1().as_str(),
            e,
            m("user", "what is this?"),
            vec![held(&host, 32, 32, 100)],
            m("assistant", "a red square"),
        )
        .await
        .unwrap();
    drop(store);
    let alive = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let prompt = format!("User: what is this?\n\nAssistant: a red square\n\nUser: {CODE}");
    let turn = server
        .session_turn_native(
            "c",
            Some("s-1"),
            Some(&k1()),
            None,
            None,
            true,
            VISION_MODEL,
            &prompt,
            &alive,
            0,
            None,
            Some(Vec::new()),
        )
        .await
        .unwrap();
    assert!(
        turn.latest.ends_with(CODE),
        "the user's text unchanged: {:?}",
        turn.latest
    );
}

#[test]
fn a_layout_part_prints_no_image_key() {
    let part = LayoutPart::Image {
        key: [0xAB; 32],
        chunks: GroupChunks {
            before: vec![1],
            image_cells: 4,
            image_n_pos: 2,
            after: vec![2],
        },
    };
    let shown = format!("{part:?} {part:#?}");
    assert!(!shown.contains("171"), "{shown}");
    assert!(!shown.to_lowercase().contains("abab"), "{shown}");
    assert!(shown.contains("Image"), "{shown}");
    let text = format!("{:?}", LayoutPart::Text(vec![7, 8]));
    assert!(text.contains('7'), "text parts still print: {text}");
}

// ---- item 2: a regenerate whose turn stores nothing keeps its images ----

use fabstir_llm_node::api::native_turn::{carry_pending, projector_unused_refusal};
use fabstir_llm_node::api::websocket::session::{SessionConfig, WebSocketSession};
use fabstir_llm_node::api::websocket::session_store::{SessionStore, SessionStoreConfig};

/// A session: "question 0" / "answer 0", then "look" with one image (held
/// against `host`) / "red".
fn session_with_image(host: &HostImageBytes) -> WebSocketSession {
    let mut s = WebSocketSession::new("s-1");
    s.add_message(m("user", "question 0")).unwrap();
    s.add_message(m("assistant", "answer 0")).unwrap();
    s.add_turn_with_images(
        m("user", "look"),
        vec![held(host, 32, 32, 100)],
        m("assistant", "red"),
    )
    .unwrap();
    s
}

const BYTES: usize = 32 * 32 * 3;

#[test]
fn a_regenerate_cut_keeps_its_images_pending_until_the_turn_is_stored() {
    let host = HostImageBytes::new(1 << 30);
    let mut s = session_with_image(&host);
    let (dropped, carried) = s.truncate_history_carrying(2, Some("look"));
    assert_eq!(dropped, 2);
    let carried = carried.expect("a regenerate carries");
    assert_eq!(carried.len(), 1);
    let pending = s.pending_carry.clone().expect("kept for a retry");
    assert_eq!((pending.text.as_str(), pending.history_len), ("look", 2));
    assert!(s.history_images.is_empty(), "off the stored messages");
    drop(carried);
    assert_eq!(host.held(), BYTES, "the turn failed: still counted, once");
    // the retry: same text, nothing stored since
    let retry = carry_pending(s.pending_carry.as_ref(), 2, false, "look").expect("carried again");
    assert!(Arc::ptr_eq(
        retry[0].image().unwrap(),
        pending.images[0].image().unwrap()
    ));
    // another message, new images of its own, or a grown history: not carried
    assert!(carry_pending(s.pending_carry.as_ref(), 2, false, "something else").is_none());
    assert!(carry_pending(s.pending_carry.as_ref(), 2, true, "look").is_none());
    assert!(carry_pending(s.pending_carry.as_ref(), 4, false, "look").is_none());
    drop(pending);
    // the retry is stored with its images: the pending carry goes, the
    // count stays exact (the stored message holds them now)
    s.add_turn_with_images(m("user", "look"), retry, m("assistant", "red"))
        .unwrap();
    assert!(s.pending_carry.is_none());
    assert_eq!(host.held(), BYTES);
    s.clear();
    assert_eq!(host.held(), 0);
}

#[test]
fn an_edit_cut_keeps_nothing_pending() {
    let host = HostImageBytes::new(1 << 30);
    let mut s = session_with_image(&host);
    let (_, carried) = s.truncate_history_carrying(2, Some("what colour is it?"));
    assert!(carried.is_none());
    assert!(s.pending_carry.is_none());
    assert_eq!(host.held(), 0);
    let mut s = session_with_image(&host);
    let (_, carried) = s.truncate_history_carrying(2, None);
    assert!(carried.is_none(), "new images of its own: nothing carried");
    assert!(s.pending_carry.is_none());
    assert_eq!(host.held(), 0);
}

#[test]
fn a_cut_a_clear_or_a_stored_message_drop_the_pending_carry() {
    let host = HostImageBytes::new(1 << 30);
    for how in ["cut", "clear", "message"] {
        let mut s = session_with_image(&host);
        let (_, carried) = s.truncate_history_carrying(2, Some("look"));
        drop(carried);
        assert_eq!(host.held(), BYTES, "{how}");
        match how {
            "cut" => {
                s.truncate_history_carrying(0, None);
            }
            "clear" => s.clear(),
            _ => s.add_message(m("user", "next")).unwrap(),
        }
        assert!(s.pending_carry.is_none(), "{how}");
        assert_eq!(host.held(), 0, "{how}: uncounted");
    }
}

#[tokio::test]
async fn the_store_cuts_carrying_under_one_lock_and_clears_the_pending_carry() {
    let host = HostImageBytes::new(1 << 30);
    let mut store = SessionStore::new(SessionStoreConfig::default());
    store
        .create_session_with_id(k1().as_str().into(), SessionConfig::default())
        .await
        .unwrap();
    let e = store.history_summary_state(k1().as_str()).await.unwrap().0;
    store
        .store_turn(
            k1().as_str(),
            e,
            m("user", "look"),
            vec![held(&host, 32, 32, 100)],
            m("assistant", "red"),
        )
        .await
        .unwrap();
    let e = store.history_summary_state(k1().as_str()).await.unwrap().0;
    let cut = store
        .truncate_session_history_checked_with_images(k1().as_str(), 0, e, Some("look"))
        .await;
    assert_eq!(cut.carried.as_ref().map(Vec::len), Some(1));
    assert!(!cut.holds_images, "the chat holds nothing after the cut");
    drop(cut);
    let session = store.get_session(k1().as_str()).await.unwrap();
    assert!(session.pending_carry.is_some());
    drop(session);
    assert_eq!(host.held(), BYTES);
    store.clear_pending_carry(k1().as_str()).await;
    assert!(store
        .get_session(k1().as_str())
        .await
        .unwrap()
        .pending_carry
        .is_none());
    assert_eq!(host.held(), 0);
    // a stale read (somebody else cut meanwhile) carries nothing
    for text in ["look", "more"] {
        let e = store.history_summary_state(k1().as_str()).await.unwrap().0;
        store
            .store_turn(
                k1().as_str(),
                e,
                m("user", text),
                vec![held(&host, 32, 32, 100)],
                m("assistant", "red"),
            )
            .await
            .unwrap();
    }
    let e = store.history_summary_state(k1().as_str()).await.unwrap().0;
    store.truncate_session_history(k1().as_str(), 2).await;
    let cut = store
        .truncate_session_history_checked_with_images(k1().as_str(), 0, e, Some("look"))
        .await;
    assert!(cut.state.is_none() && cut.carried.is_none());
    assert!(store
        .get_session(k1().as_str())
        .await
        .unwrap()
        .pending_carry
        .is_none());
    assert_eq!(host.held(), 0);
}

// ---- item 9: a projector that would go unused refuses the start ----

#[test]
fn a_projector_without_its_model_refuses_the_start() {
    assert_eq!(projector_unused_refusal(false, false), None, "no projector");
    assert_eq!(
        projector_unused_refusal(true, true),
        None,
        "the model loads"
    );
    let refusal = projector_unused_refusal(true, false).expect("refused");
    assert!(refusal.contains("LLAMA_MMPROJ_PATH"), "{refusal}");
    // main checks it before the model load, with the load's own conditions
    let main = normalised(include_str!("../../src/main.rs"));
    let check = main
        .find("projector_unused_refusal( vision_settings.mmproj_path.is_some(), !disable_llm && load_path.exists(), )")
        .expect("main refuses an unused projector");
    let load = main.find("if disable_llm {").expect("the load");
    assert!(check < load);
}

// ---- item 8: the digest and the key are zeroised with the image ----

#[test]
fn an_images_digest_and_key_are_zeroised_on_drop() {
    let p = prepared(4, 4, [9, 9, 9]);
    let _: &zeroize::Zeroizing<[u8; 32]> = &p.key;
    let _: &zeroize::Zeroizing<[u8; 32]> = &p.original_sha256;
    assert!(!format!("{p:?}").contains(&hex::encode(*p.key)));
}

/// SI1: the state key the turn functions are handed (the store is keyed by it;
/// `"s-1"` stays the wire label).
fn k1() -> fabstir_llm_node::api::session_scope::StateKey {
    fabstir_llm_node::api::session_scope::StateKey::for_test(Some(1), "s-1")
}
