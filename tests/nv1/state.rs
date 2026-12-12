// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! NV3 (plan D7, D8): the session holds images with their messages, one
//! guarded write stores a turn with images, cuts and clears drop them, the
//! budgets release and refuse, and the host count always returns.

use super::support::*;
use fabstir_llm_node::api::native_vision::{HeldImage, HostImageBytes};
use fabstir_llm_node::api::websocket::session::{SessionConfig, WebSocketSession};
use fabstir_llm_node::api::websocket::session_store::{SessionStore, SessionStoreConfig};
use std::sync::Arc;

fn session_with_turns(turns: usize) -> WebSocketSession {
    let mut s = WebSocketSession::new("s-1");
    for i in 0..turns {
        s.add_message(m("user", &format!("question {i}"))).unwrap();
        s.add_message(m("assistant", &format!("answer {i}")))
            .unwrap();
    }
    s
}

async fn store_with(id: &str, turns: usize) -> SessionStore {
    let mut store = SessionStore::new(SessionStoreConfig::default());
    store
        .create_session_with_id(id.to_string(), SessionConfig::default())
        .await
        .unwrap();
    for i in 0..turns {
        store
            .update_session(id, m("user", &format!("question {i}")))
            .await
            .unwrap();
        store
            .update_session(id, m("assistant", &format!("answer {i}")))
            .await
            .unwrap();
    }
    store
}

async fn epoch(store: &SessionStore, id: &str) -> u64 {
    store.get_session(id).await.unwrap().history_epoch
}

#[tokio::test]
async fn images_are_stored_with_their_message_in_one_write() {
    let host = HostImageBytes::new(1 << 30);
    let store = store_with("s-1", 1).await;
    let e = epoch(&store, "s-1").await;
    let images = vec![held(&host, 64, 48, 300), held(&host, 32, 32, 200)];
    let stored = store
        .store_turn(
            "s-1",
            e,
            m("user", "what is in these?"),
            images,
            m("assistant", "a red square, twice"),
        )
        .await
        .unwrap();
    assert_eq!(stored.index, 2, "the user message's index");
    assert_eq!(stored.images, 2);
    let session = store.get_session("s-1").await.unwrap();
    assert_eq!(session.conversation_history.len(), 4);
    assert_eq!(session.conversation_history[2].content, "what is in these?");
    assert_eq!(session.conversation_history[3].role, "assistant");
    assert_eq!(
        session.history_images.keys().copied().collect::<Vec<_>>(),
        vec![2]
    );
    assert_eq!(session.history_images[&2].len(), 2);

    // The handler stores a turn with images through this one method, and a
    // text turn through today's two writes.
    let src = server_source();
    let at = src
        .find("match native_turn.as_ref().filter(|t| !t.to_store.is_empty())")
        .expect("the store chooses by the turn's images");
    let tail = &src[at..at + 2500];
    let one = tail
        .find(".store_turn(")
        .expect("image turns use store_turn");
    let two = tail
        .find("store.update_session(sid")
        .expect("text turns keep their writes");
    assert!(one < two, "the guarded write is the image branch");
}

#[tokio::test]
async fn a_failed_message_write_stores_no_images() {
    let host = HostImageBytes::new(1 << 30);
    // The user message itself does not fit the session's text budget.
    let mut tiny = WebSocketSession::with_config(
        "s-1",
        SessionConfig {
            max_memory_bytes: 10,
            ..Default::default()
        },
    );
    let err = tiny.add_turn_with_images(
        m("user", "far too long for ten bytes"),
        vec![held(&host, 32, 32, 100)],
        m("assistant", "x"),
    );
    assert!(err.is_err());
    assert!(
        tiny.history_images.is_empty(),
        "no images without their message"
    );
    assert!(tiny.conversation_history.is_empty());

    // The user message fits, the reply does not: both go back out.
    let size_of_msg = std::mem::size_of::<fabstir_llm_node::job_processor::Message>();
    let mut tight = WebSocketSession::with_config(
        "s-2",
        SessionConfig {
            max_memory_bytes: size_of_msg + 4 + 2 + size_of_msg,
            ..Default::default()
        },
    );
    let err = tight.add_turn_with_images(
        m("user", "hi"),
        vec![held(&host, 32, 32, 100)],
        m("assistant", "a reply that is far too long"),
    );
    assert!(err.is_err());
    assert!(tight.history_images.is_empty(), "rolled back");
    assert!(tight.conversation_history.is_empty(), "rolled back");
    assert_eq!(tight.memory_used(), 0);
    drop((tiny, tight));
    assert_eq!(host.held(), 0, "the host count returns");
}

#[test]
fn held_images_are_shared_not_copied_and_debug_prints_no_bytes() {
    let host = HostImageBytes::new(1 << 30);
    let mut s = session_with_turns(1);
    let image = held(&host, 64, 48, 300);
    let bytes = image.held_bytes();
    assert_eq!(bytes, 64 * 48 * 3);
    let digest_hex = hex::encode(*image.image().unwrap().original_sha256);
    s.history_images.insert(0, vec![image]);
    let copy = s.clone();
    assert!(Arc::ptr_eq(
        s.history_images[&0][0].image().unwrap(),
        copy.history_images[&0][0].image().unwrap()
    ));
    assert_eq!(host.held(), bytes, "a clone counts nothing more");
    assert_eq!(s.held_image_bytes(), bytes);

    let debug = format!("{:?} {:?}", s, s.history_images[&0][0]);
    assert!(debug.contains("HeldImage(64x48, 300 cells)"), "{debug}");
    assert!(!debug.contains("rgb"), "no pixel field printed");
    assert!(!debug.contains(&digest_hex), "no digest printed");
    assert!(!debug.contains("200, 30, 30"), "no pixel bytes printed");

    // Never serialised: the session's JSON has no image in it.
    let json = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(s.to_json())
        .unwrap();
    assert!(!json.contains("image"), "{json}");
}

#[test]
fn a_cut_drops_images_at_and_after_keep() {
    let host = HostImageBytes::new(1 << 30);
    let mut s = session_with_turns(3);
    for i in [0, 2, 4] {
        s.history_images.insert(i, vec![held(&host, 32, 32, 100)]);
    }
    let one = 32 * 32 * 3;
    assert_eq!(host.held(), 3 * one);
    let (dropped, at_keep) = s.truncate_history_taking_images(2);
    assert_eq!(dropped, 4);
    assert_eq!(
        at_keep.as_ref().map(Vec::len),
        Some(1),
        "the image at keep is handed back"
    );
    assert_eq!(
        s.history_images.keys().copied().collect::<Vec<_>>(),
        vec![0]
    );
    drop(at_keep);
    assert_eq!(host.held(), one, "the dropped images are uncounted");
}

#[test]
fn a_cut_after_an_image_message_keeps_its_images() {
    let host = HostImageBytes::new(1 << 30);
    let mut s = session_with_turns(3);
    s.history_images.insert(2, vec![held(&host, 32, 32, 100)]);
    // keep the image message (2) and its reply (3)
    let (_, at_keep) = s.truncate_history_taking_images(4);
    assert!(at_keep.is_none());
    assert_eq!(
        s.history_images.keys().copied().collect::<Vec<_>>(),
        vec![2]
    );
    // and a cut right after the image message (its reply goes)
    let (_, at_keep) = s.truncate_history_taking_images(3);
    assert!(at_keep.is_none());
    assert!(s.history_images.contains_key(&2), "the image message stays");
    assert_eq!(host.held(), 32 * 32 * 3);
}

#[tokio::test]
async fn the_cut_returns_the_images_it_removes_under_one_lock() {
    let host = HostImageBytes::new(1 << 30);
    let store = store_with("s-1", 2).await;
    let e = epoch(&store, "s-1").await;
    store
        .store_turn(
            "s-1",
            e,
            m("user", "look"),
            vec![held(&host, 32, 32, 100)],
            m("assistant", "red"),
        )
        .await
        .unwrap();
    let e = epoch(&store, "s-1").await;
    let cut = store
        .truncate_session_history_checked_with_images("s-1", 4, e, Some("look"))
        .await;
    assert_eq!(cut.dropped, 2);
    let images = cut.carried.expect("the cut hands the images back");
    assert_eq!(images.len(), 1);
    assert!(images[0].is_held(), "still alive in the hand-back");
    let (new_epoch, _) = cut.state.expect("the turn's read was current");
    let session = store.get_session("s-1").await.unwrap();
    assert!(session.history_images.is_empty(), "no longer in the store");
    assert_eq!(session.history_epoch, new_epoch, "read under the same lock");
    drop(session);
    drop(images);
    // NV5: pending until the turn is stored; the next cut drops them
    assert_eq!(host.held(), 32 * 32 * 3);

    // The old checked cut keeps its result and its behaviour.
    let (dropped, state) = store
        .truncate_session_history_checked("s-1", 2, new_epoch)
        .await;
    assert_eq!(dropped, 2);
    assert!(state.is_some());
    assert_eq!(host.held(), 0);
}

#[test]
fn clear_and_settlement_drop_and_zeroise_images() {
    let host = HostImageBytes::new(1 << 30);
    let mut s = session_with_turns(2);
    let image = held(&host, 32, 32, 100);
    let watch = Arc::downgrade(image.image().unwrap());
    s.history_images.insert(0, vec![image]);
    assert!(host.held() > 0);
    s.clear();
    assert!(s.history_images.is_empty());
    assert_eq!(host.held(), 0, "clear uncounts");
    // The pixels are gone (their buffer is `Zeroizing`: wiped on drop).
    assert!(watch.upgrade().is_none(), "clear drops the pixels");

    // Settlement (plan D23) removes the session: the same.
    let rt = tokio::runtime::Runtime::new().unwrap();
    // SI1 (SI-D7): settlement finds the entry by its key's job
    let k77 = fabstir_llm_node::api::session_scope::StateKey::for_test(Some(77), "c");
    rt.block_on(async {
        let store = store_with(k77.as_str(), 1).await;
        let e = epoch(&store, k77.as_str()).await;
        let image = held(&host, 32, 32, 100);
        let watch = Arc::downgrade(image.image().unwrap());
        store
            .store_turn(
                k77.as_str(),
                e,
                m("user", "look"),
                vec![image],
                m("assistant", "ok"),
            )
            .await
            .unwrap();
        assert!(host.held() > 0);
        assert_eq!(store.remove_sessions_for_job(77).await, 1);
        assert_eq!(host.held(), 0, "settlement uncounts");
        assert!(watch.upgrade().is_none(), "settlement drops the pixels");
    });
}

#[tokio::test]
async fn a_turn_write_after_a_cut_is_refused() {
    let host = HostImageBytes::new(1 << 30);
    let store = store_with("s-1", 3).await;
    let read = epoch(&store, "s-1").await;
    // another turn cuts while this one runs
    store.truncate_session_history("s-1", 2).await;
    let refused = store
        .store_turn(
            "s-1",
            read,
            m("user", "look"),
            vec![held(&host, 32, 32, 100)],
            m("assistant", "red"),
        )
        .await;
    assert!(refused.is_err(), "a stale epoch is refused");
    let session = store.get_session("s-1").await.unwrap();
    assert_eq!(session.conversation_history.len(), 2, "nothing stored");
    assert!(session.history_images.is_empty());
    assert_eq!(host.held(), 0);
    // and a gone session
    assert!(store
        .store_turn("nope", read, m("user", "a"), vec![], m("assistant", "b"))
        .await
        .is_err());
}

#[test]
fn budget_releases_out_of_window_images_first_then_refuses() {
    let host = HostImageBytes::new(1 << 30);
    let one = 32 * 32 * 3;
    let mut s = session_with_turns(3);
    for i in [0, 2, 4] {
        s.history_images.insert(i, vec![held(&host, 32, 32, 100)]);
    }
    // budget for three; a fourth (window starts at 4) releases the oldest
    assert!(s.make_room_for_images(4, one, 3 * one));
    assert!(!s.history_images[&0][0].is_held(), "oldest released");
    assert!(s.history_images[&2][0].is_held(), "only as much as needed");
    assert!(s.history_images[&4][0].is_held(), "in the window: kept");
    assert_eq!(host.held(), 2 * one);
    // three more need the in-window one: refused, and it is still held
    assert!(!s.make_room_for_images(4, 3 * one, 3 * one));
    assert!(
        !s.history_images[&2][0].is_held(),
        "out of window: released"
    );
    assert!(
        s.history_images[&4][0].is_held(),
        "an in-window image is never released"
    );
    assert_eq!(host.held(), one);
    // released images keep their recorded size (plan D8)
    assert_eq!(s.history_images[&0][0].size.n_tokens, 100);
    // a fitting message releases nothing
    let mut fresh = session_with_turns(1);
    fresh
        .history_images
        .insert(0, vec![held(&host, 32, 32, 100)]);
    assert!(fresh.make_room_for_images(2, one, 3 * one));
    assert!(fresh.history_images[&0][0].is_held());
}

#[test]
fn host_cap_refuses_past_the_limit() {
    let host = HostImageBytes::new(10_000);
    let a = host.try_reserve(6_000).expect("fits");
    assert!(host.try_reserve(5_000).is_none(), "past the cap");
    assert_eq!(host.held(), 6_000, "a refusal counts nothing");
    let b = host.try_reserve(4_000).expect("exactly the cap");
    assert_eq!(host.held(), 10_000);
    drop(a);
    assert_eq!(host.held(), 4_000);
    drop(b);
    assert_eq!(host.held(), 0);
}

#[tokio::test]
async fn host_cap_refuses_past_the_limit_through_the_intake() {
    use fabstir_llm_node::api::image_input::ImageRefusal;
    let one = 32 * 32 * 3;
    let mut server = native_server();
    server.set_native_image_limits_for_test(1 << 30, one + 10, 40_000_000);
    let first = server
        .native_image_intake(VISION_MODEL, vec![entry(&png(32, 32, [1, 2, 3]))], true)
        .await
        .expect("fits the host");
    let refused = server
        .native_image_intake(VISION_MODEL, vec![entry(&png(32, 32, [1, 2, 3]))], true)
        .await;
    assert_eq!(refused.err(), Some(ImageRefusal::HostFull));
    assert_eq!(
        server.held_image_bytes(),
        one,
        "the refused one is not counted"
    );
    drop(first);
    assert_eq!(server.held_image_bytes(), 0);
}

#[test]
fn text_only_sessions_are_untouched() {
    // A session that never held an image behaves as before: no map entries,
    // and a cut returns nothing to carry.
    let mut s = session_with_turns(3);
    let (dropped, at_keep) = s.truncate_history_taking_images(2);
    assert_eq!(dropped, 4);
    assert!(at_keep.is_none());
    assert!(s.history_images.is_empty());
    assert_eq!(s.held_image_bytes(), 0);
    assert!(!s.holds_images());
    let _: Option<HeldImage> = None;
}

/// KA1 (plan D11 step 3). Mutation: released in index order whatever the
/// order given, part of a message released, or the released list wrong.
#[test]
fn make_room_in_order_releases_whole_messages_in_the_order_given_and_says_which() {
    let host = HostImageBytes::new(1 << 30);
    let one = 32 * 32 * 3;
    let mut s = session_with_turns(4);
    s.history_images.insert(0, vec![held(&host, 32, 32, 100)]);
    s.history_images
        .insert(2, vec![held(&host, 32, 32, 100), held(&host, 32, 32, 100)]);
    s.history_images.insert(4, vec![held(&host, 32, 32, 100)]);
    // four held; room for one more under a budget of four: one message goes,
    // the first in the order given (message 2, both its images)
    let (fits, released) = s.make_room_for_images_in_order(&[2, 0], one, 4 * one);
    assert!(fits);
    assert_eq!(released, [2]);
    assert!(
        s.history_images[&2].iter().all(|i| !i.is_held()),
        "the whole message"
    );
    assert!(s.history_images[&0][0].is_held() && s.history_images[&4][0].is_held());
    // nothing to release fits at once and says so
    let (fits, released) = s.make_room_for_images_in_order(&[0], one, 4 * one);
    assert!(fits && released.is_empty());
    // a message not in the order is never released; refused when not enough
    let (fits, released) = s.make_room_for_images_in_order(&[0, 2], 3 * one, 3 * one);
    assert!(!fits);
    assert_eq!(
        released,
        [0],
        "message 2 holds nothing any more; 4 is not in the order"
    );
    assert!(s.history_images[&4][0].is_held());
}
