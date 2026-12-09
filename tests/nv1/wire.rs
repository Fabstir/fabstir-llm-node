// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! NV4 (plan D10 to D14, D16): what the client, the chain and the logs see of
//! native image input: the advert, the version marker, no billing, the proof
//! commitment, the checkpoint text, the logs, the usage fields, the socket's
//! size limit, the per-message total, and the handler's order.

use super::support::*;
use fabstir_llm_node::api::image_input::IMAGE_INPUT_TOO_MANY;
use fabstir_llm_node::api::native_turn::{
    add_image_usage, apply_ws_limits, clean_new_message, ws_max_message_bytes_from_env,
    ImagePrompt, NativeTurn, DEFAULT_WS_MAX_MESSAGE_BYTES,
};
use fabstir_llm_node::api::native_vision::{media_marker, proof_bytes, HostImageBytes};
use fabstir_llm_node::api::server::{version_body, ApiServer};
use fabstir_llm_node::contracts::checkpoint_manager::ContentCommitments;
use fabstir_llm_node::crypto::proof_content::proof_content_commitment;
use fabstir_llm_node::vision::{VisionModelConfig, VisionModelManager};
use futures::SinkExt;
use serde_json::json;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio_tungstenite::tungstenite::Message as WsMessage;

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
async fn capability_true_with_a_projector_and_with_a_sidecar_false_with_neither() {
    let neither = ApiServer::new_for_test();
    assert_eq!(
        version_body(&neither)["capabilities"]["imageInput"],
        json!(false)
    );
    let projector = native_server();
    assert_eq!(
        version_body(&projector)["capabilities"]["imageInput"],
        json!(true)
    );
    assert!(projector.native_image_host().await);
    assert!(!neither.native_image_host().await);
    let sidecar = ApiServer::new_for_test();
    sidecar
        .set_vision_model_manager(manager(Some("http://127.0.0.1:9")).await)
        .await;
    assert_eq!(
        version_body(&sidecar)["capabilities"]["imageInput"],
        json!(true)
    );
    assert!(
        !sidecar.native_image_host().await,
        "a sidecar is not the native path"
    );
}

#[test]
fn version_lists_native_image_input() {
    use fabstir_llm_node::version::{FEATURES, VERSION_NUMBER};
    assert!(FEATURES.contains(&"native-image-input"));
    assert_eq!(VERSION_NUMBER, "8.74.0");
    let v = version_body(&ApiServer::new_for_test());
    assert!(
        v.to_string().contains("native-image-input"),
        "the marker is in /v1/version"
    );
}

#[tokio::test]
async fn native_images_bill_nothing() {
    let (server, mut ws, key) = encrypted_native(|_| {}, 5201).await;
    send_encrypted(
        &mut ws,
        &key,
        5201,
        "e-1",
        json!({"prompt": "what colour is this?", "model": VISION_MODEL,
               "images": [entry(&png(64, 48, [200, 30, 30]))]}),
    )
    .await;
    // No engine in the test server: the turn ends in an error after the
    // intake and the planning. Nothing is billed on the way.
    let reply = reply_to(&mut ws, "e-1").await;
    assert_ne!(
        reply["code"], IMAGE_INPUT_TOO_MANY,
        "the image was taken in: {reply}"
    );
    assert!(reply.get("vlm_tokens").is_none());
    assert_eq!(
        server.tracked_tokens_for_test(5201).await,
        0,
        "nothing billed"
    );
    // the turn's images are dropped with it
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(server.held_image_bytes(), 0);
    // and the native branch never calls the sidecar's billing read (the
    // reply's billing with a real model: nv1_server_gpu s01)
    let src = server_source_normalised();
    let start = src.find("if native_host {").expect("native branch");
    let end = start + src[start..].find("let plaintext_prompt =").unwrap();
    let branch = &src[start..end];
    assert!(!branch.contains("read_images_and_bill"));
    assert!(!branch.contains("track_tokens"));
}

#[tokio::test]
async fn proof_commitment_covers_the_images() {
    let cc = ContentCommitments::default();
    let sk = [9u8; 32];
    let prompt = format!(
        "<|im_start|>user\n{}what is this?<|im_end|>\n",
        media_marker()
    );
    let a = prepared(8, 8, [1, 2, 3]);
    let b = prepared(8, 8, [3, 2, 1]);
    let with_a = proof_bytes(&prompt, media_marker(), &[*a.original_sha256]);
    cc.set_prompt_content_bytes(41, &with_a, Some(&sk)).await;
    cc.append_response(41, "red").await;
    let committed = cc.get_content_hashes(41).await.unwrap().0;
    assert_eq!(committed, proof_content_commitment(&sk, 41, &with_a));
    // another image: another commitment
    let with_b = proof_bytes(&prompt, media_marker(), &[*b.original_sha256]);
    assert_ne!(committed, proof_content_commitment(&sk, 41, &with_b));
    // the images left out: another commitment
    assert_ne!(
        committed,
        proof_content_commitment(&sk, 41, prompt.as_bytes())
    );
    // the random marker is not committed (the client cannot know it)
    assert!(!String::from_utf8_lossy(&with_a).contains(media_marker()));

    // The streaming path commits these bytes for a prompt with images, with
    // every image's digest in render order.
    let src = server_source_normalised();
    assert!(src.contains(
        "let committed = crate::api::native_vision::proof_bytes( &full_prompt, \
         crate::api::native_vision::media_marker(), &ip.digests(), ); \
         cm.set_prompt_content_bytes(jid, &committed, proof_session_key.as_ref())"
    ));
    let ip = ImagePrompt {
        images: vec![Arc::new(a), Arc::new(b)],
        latest_images: 1,
    };
    let d = ip.digests();
    assert_eq!(d.len(), 2);
    assert_eq!(d[0], *ip.images[0].original_sha256, "render order");
}

#[tokio::test]
async fn text_only_proof_commitment_is_unchanged() {
    let cc = ContentCommitments::default();
    let sk = [9u8; 32];
    let prompt = "<|im_start|>user\nWhat is a gaffer?<|im_end|>\n";
    cc.set_prompt_content(1, prompt, Some(&sk)).await;
    cc.set_prompt_content_bytes(2, prompt.as_bytes(), Some(&sk))
        .await;
    cc.append_response(1, "r").await;
    cc.append_response(2, "r").await;
    let one = cc.get_content_hashes(1).await.unwrap().0;
    assert_eq!(one, proof_content_commitment(&sk, 1, prompt.as_bytes()));
    assert_eq!(
        cc.get_content_hashes(2).await.unwrap().0,
        proof_content_commitment(&sk, 2, prompt.as_bytes())
    );
    assert_eq!(proof_bytes(prompt, media_marker(), &[]), prompt.as_bytes());
    // the vector handed to the SDK developer (UKH1 NP2) still holds
    let vk: [u8; 32] =
        hex::decode("c0ffeec0ffeec0ffeec0ffeec0ffeec0ffeec0ffeec0ffeec0ffeec0ffee0001")
            .unwrap()
            .try_into()
            .unwrap();
    cc.set_prompt_content(1540, prompt, Some(&vk)).await;
    cc.append_response(1540, "r").await;
    assert_eq!(
        hex::encode(cc.get_content_hashes(1540).await.unwrap().0),
        "51bcca6d2a22db466acf0b38b805c10cda96ad84bee607c5599fbe8cc7115ef5"
    );
}

#[test]
fn checkpoint_message_carries_no_marker_and_no_image() {
    // The published user text is the turn's stored text: the marker and the
    // UI's image lines are gone from it, and the markers are added only to
    // the model's copy.
    let typed = format!("[Attached image: a.png]\n{}what is this?", media_marker());
    let published = clean_new_message(&typed, true, false);
    assert_eq!(published, "what is this?");
    let src = server_source_normalised();
    let at = src
        .find("// NV4 (plan D12): the user's text only, never a marker or an image")
        .expect("checkpoint publishing");
    let block = &src[at..at
        + src[at..]
            .find("// Log the request")
            .expect("the block's end")];
    assert!(block.contains(
        "let mut user_content = crate::checkpoint::extract_last_user_message(&request.prompt); \
         if images.is_some() { \
         user_content = crate::api::native_vision::strip_media_marker(&user_content); } \
         cm.track_conversation_message(session_id, \"user\", &user_content, false)"
    ), "{block}");
    // the request's prompt is never the rendered one: rendering builds a new
    // string for the model only
    assert!(
        src.contains("&crate::api::native_turn::render_latest(&request.prompt, ip.latest_images)")
    );
}

#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Captured {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn no_log_line_contains_image_bytes_or_hash() {
    // One process-wide subscriber (a thread-local one misses events whose
    // callsite interest another test thread cached first); every test's logs
    // land in it, which only makes the check stricter.
    static CAPTURED: std::sync::OnceLock<Captured> = std::sync::OnceLock::new();
    let captured = CAPTURED
        .get_or_init(|| {
            let captured = Captured::default();
            let writer = captured.clone();
            let subscriber = tracing_subscriber::fmt()
                .with_max_level(tracing::Level::TRACE)
                .with_ansi(false)
                .with_writer(move || writer.clone())
                .finish();
            tracing::subscriber::set_global_default(subscriber).expect("first subscriber");
            captured
        })
        .clone();

    let bytes = png(40, 30, [12, 34, 56]);
    let image_b64 = b64(&bytes);
    let digest = hex::encode(*prepared(40, 30, [12, 34, 56]).original_sha256);
    let (server, mut ws, key) = encrypted_native(|_| {}, 5202).await;
    send_encrypted(
        &mut ws,
        &key,
        5202,
        "e-1",
        json!({"prompt": "[Attached image: secret-name.png]\nwhat is this?", "model": VISION_MODEL,
               "images": [{"data": image_b64, "format": "png"}]}),
    )
    .await;
    let _ = reply_to(&mut ws, "e-1").await;
    // and a refusal path
    send_encrypted(
        &mut ws,
        &key,
        5202,
        "e-2",
        json!({"prompt": "again", "model": "another-model", "images": [{"data": b64(&bytes), "format": "png"}]}),
    )
    .await;
    let _ = reply_to(&mut ws, "e-2").await;
    // the intake on its own
    let _ = server
        .native_image_intake(VISION_MODEL, vec![entry(&bytes)], true)
        .await;

    let logs = String::from_utf8(captured.0.lock().unwrap().clone()).unwrap();
    assert!(
        logs.contains("[NV3]"),
        "the intake logged its counts: {logs}"
    );
    assert!(!logs.contains(&image_b64[..40]), "no base64 of the image");
    assert!(!logs.contains(&digest), "no digest");
    assert!(!logs.contains(&digest[..16]), "no part of the digest");
    assert!(!logs.contains(media_marker()), "no marker");
    assert!(!logs.contains("secret-name"), "no file name");
}

#[test]
fn usage_reports_image_tokens_and_carried() {
    let host = HostImageBytes::new(1 << 30);
    let images = vec![held(&host, 8, 8, 300), held(&host, 8, 8, 200)];
    let mut turn = NativeTurn::new_only(&images, true, 1);
    turn.carried = 2;
    let mut usage = json!({"prompt_tokens": 900});
    add_image_usage(&mut usage, Some(&turn));
    assert_eq!(usage["image_tokens"], json!(500));
    assert_eq!(usage["images_carried"], json!(2));
    assert!(usage.get("vlm_tokens").is_none());
    // a text turn: absent
    let mut plain = json!({"prompt_tokens": 9});
    add_image_usage(&mut plain, Some(&NativeTurn::new_only(&[], true, 1)));
    add_image_usage(&mut plain, None);
    assert_eq!(plain, json!({"prompt_tokens": 9}));
    // the stream_end path adds them
    assert!(server_source().contains(
        "crate::api::native_turn::add_image_usage(&mut stream_end_msg[\"usage\"], native_turn.as_ref());"
    ));
}

#[test]
fn ws_limit_setting_parses_and_refuses_nonsense() {
    assert_eq!(
        ws_max_message_bytes_from_env(None),
        Ok(DEFAULT_WS_MAX_MESSAGE_BYTES)
    );
    assert_eq!(
        ws_max_message_bytes_from_env(Some(" ")),
        Ok(DEFAULT_WS_MAX_MESSAGE_BYTES)
    );
    assert_eq!(
        ws_max_message_bytes_from_env(Some("33554432")),
        Ok(33_554_432)
    );
    assert!(
        ws_max_message_bytes_from_env(Some("1000")).is_err(),
        "under 16 MiB"
    );
    assert!(ws_max_message_bytes_from_env(Some("lots")).is_err());
    assert_eq!(DEFAULT_WS_MAX_MESSAGE_BYTES, 128 * 1024 * 1024);
    let _ = apply_ws_limits; // used by the upgrade
}

#[tokio::test]
async fn a_message_of_the_largest_allowed_size_is_read() {
    // The real router: a 60 MB text frame (over tungstenite's 16 MiB frame
    // default) must not close the connection.
    let (_server, port) = serve(ApiServer::new_for_test()).await;
    let mut ws = connect(port).await;
    let pad = "a".repeat(60_000_000);
    let big = format!("{{\"type\":\"nv1_padding\",\"pad\":\"{pad}\"}}");
    drop(pad);
    ws.send(WsMessage::Text(big)).await.expect("sent");
    // the connection is still there: a session init is answered
    plaintext_init(&mut ws, 5203).await;
    // and the upgrade sets the limits
    let src = server_source();
    assert!(
        src.contains("crate::api::native_turn::apply_ws_limits(ws, server.ws_max_message_bytes())")
    );
}

#[tokio::test]
async fn images_over_the_message_total_are_refused_cleanly() {
    let (server, mut ws, key) = encrypted_native(
        |s| s.set_native_image_limits_for_test(1 << 30, 1 << 30, 1_000),
        5204,
    )
    .await;
    // each image under the cap, the two together over it (a single image over
    // the cap is refused by the per-image check as well)
    let noisy: Vec<u8> = (0..600u32).map(|i| (i * 7919 % 251) as u8).collect();
    send_encrypted(
        &mut ws,
        &key,
        5204,
        "e-1",
        json!({"prompt": "look", "model": VISION_MODEL,
               "images": [{"data": b64(&noisy), "format": "png"}, {"data": b64(&noisy), "format": "png"}]}),
    )
    .await;
    let refused = expect_refusal(&mut ws, "e-1", IMAGE_INPUT_TOO_MANY).await;
    assert!(
        refused["message"].as_str().unwrap().contains("MB"),
        "{refused}"
    );
    assert_eq!(server.tracked_tokens_for_test(5204).await, 0);
    assert_eq!(server.held_image_bytes(), 0);
    // the connection is still there
    send_encrypted(
        &mut ws,
        &key,
        5204,
        "e-2",
        json!({"prompt": "hello", "model": VISION_MODEL}),
    )
    .await;
    let reply = reply_to(&mut ws, "e-2").await;
    assert_ne!(reply["code"], IMAGE_INPUT_TOO_MANY);
}

#[test]
fn encrypted_chat_path_reads_renders_and_stores_in_that_order() {
    let src = server_source();
    let intake = src
        .find("server.native_image_intake(&chat_model, std::mem::take(&mut carried_imgs)")
        .expect("read");
    let sidecar = src[intake..]
        .find("read_images_and_bill(")
        .map(|i| intake + i)
        .expect("the sidecar path stays after it");
    let plan = src[intake..]
        // CC1: the planning call carries the client-held mark
        .find(".session_turn_marked(")
        .map(|i| intake + i)
        .expect("planned");
    let render = src[plan..]
        .find(".handle_streaming_request_with_images(")
        .map(|i| plan + i)
        .expect("rendered");
    let store = src[render..]
        .find(".store_turn(")
        .map(|i| render + i)
        .expect("stored");
    assert!(intake < sidecar, "the native read comes first");
    assert!(intake < plan && plan < render && render < store);
    // the sidecar path is skipped on a native host
    assert!(src.contains("if carried_imgs.is_empty() || native_host {"));
    // the old log line says "VLM sidecar" only on the sidecar path
    let native_log = "reading them with the model's own projector";
    assert!(src.contains(native_log));
}
