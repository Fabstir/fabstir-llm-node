// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! TC1.6 (plan `IMPLEMENTATION-TOOL-CALLING.md`, D13): images on a tool-calling
//! (`messages`) turn, end to end through the real `ApiServer` and a real engine
//! with the small dev model and ITS OWN vision projector.
//!
//! Needs the GPU and models/qwen3vl-2b-test, so every test is #[ignore]; run
//! them one at a time:
//!
//!   timeout 1200 cargo test -j 4 --test tc1_images_gpu -- --ignored --test-threads=1 g05

mod tc1_gpu_common;

use base64::Engine as _;
use serde_json::{json, Value};
use tc1_gpu_common::*;

const Q_SQUARE: &str = "What colour is the square in the middle? Answer with one word.";

/// A 320 x 240 PNG, white, with a square of `rgb` (160 x 120) in the middle.
fn square_png(rgb: [u8; 3]) -> Value {
    let img = image::RgbImage::from_fn(320, 240, |x, y| {
        if (80..240).contains(&x) && (60..180).contains(&y) {
            image::Rgb(rgb)
        } else {
            image::Rgb([255, 255, 255])
        }
    });
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png).unwrap();
    json!({ "data": base64::engine::general_purpose::STANDARD.encode(out.into_inner()), "format": "png" })
}

fn on_message(mut image: Value, message: usize) -> Value {
    image["message"] = json!(message);
    image
}

fn content_of(message: &Value) -> String {
    message["content"].as_str().unwrap_or("").to_lowercase()
}

#[tokio::test]
#[ignore = "needs the GPU and models/qwen3vl-2b-test"]
async fn g05_images_on_a_tool_turn_are_read_and_belong_to_their_message() {
    let rig = rig_with(true, true).await;
    let v = version(&rig).await;
    assert_eq!(v["capabilities"]["toolCalling"], true);
    assert_eq!(v["capabilities"]["imageInput"], true);
    let (mut ws, key) = session(&rig, 9105).await;
    let (blue, red) = (square_png([20, 40, 220]), square_png([220, 30, 30]));

    // 1. One image on the only user message (no `message` index: the last user message).
    let body = json!({"messages": [{"role": "user", "content": Q_SQUARE}], "tools": weather_tools(),
        "images": [blue.clone()], "max_tokens": 24, "temperature": 0.0, "model": rig.model});
    let turn = send(&mut ws, &key, 9105, "img-1", &body, true).await;
    let message = check_turn("img-1", &turn);
    assert_eq!(message["parse"], "ok");
    assert!(
        content_of(&message).contains("blue"),
        "the image was read: {message}"
    );
    let usage = &turn.end["usage"];
    let one_image = usage["image_tokens"].as_u64().expect("image_tokens");
    assert!(one_image > 0, "{usage}");
    assert_eq!(usage["images_carried"], 0);
    // Images are not billed: the tokens are the generated ones.
    assert_eq!(turn.end["tokens_used"].as_u64().unwrap(), turn.chunk_tokens);

    // 2. The conversation goes on. The client sends the first message's image
    // again with its index, and a second image on the new message: each is shown
    // with its own message, so the model can tell them apart.
    let body = json!({"messages": [
            {"role": "user", "content": Q_SQUARE},
            {"role": "assistant", "content": "Blue."},
            {"role": "user", "content": "And the square in this second picture? Answer with one word."}],
        "tools": weather_tools(),
        "images": [red.clone(), on_message(blue.clone(), 0)],
        "max_tokens": 24, "temperature": 0.0, "model": rig.model});
    let turn = send(&mut ws, &key, 9105, "img-2", &body, true).await;
    let message = check_turn("img-2", &turn);
    assert_eq!(message["parse"], "ok");
    assert!(
        content_of(&message).contains("red"),
        "the new message's own image: {message}"
    );
    assert_eq!(
        turn.end["usage"]["image_tokens"].as_u64().unwrap(),
        2 * one_image
    );

    // 3. A tool call on a turn that carries an image.
    let body = json!({"messages": [
            {"role": "user", "content": Q_SQUARE},
            {"role": "assistant", "content": "Blue."},
            {"role": "user", "content": "What is the weather in Paris? Use the tool."}],
        "tools": weather_tools(), "images": [on_message(blue.clone(), 0)],
        "max_tokens": 96, "temperature": 0.0, "model": rig.model});
    let turn = send(&mut ws, &key, 9105, "img-3", &body, true).await;
    let message = check_turn("img-3", &turn);
    assert_eq!(message["parse"], "ok", "{message}");
    let calls = message["tool_calls"].as_array().unwrap();
    assert_eq!(calls.len(), 1, "{message}");
    assert_eq!(calls[0]["function"]["name"], "get_weather");

    // 4. An image that cannot be read: the turn is refused, nothing is billed.
    let broken = json!({"data": base64::engine::general_purpose::STANDARD.encode(b"not an image at all"), "format": "png"});
    let body = json!({"messages": [{"role": "user", "content": Q_SQUARE}], "tools": weather_tools(),
        "images": [broken.clone()], "max_tokens": 24, "model": rig.model});
    let refused = send(&mut ws, &key, 9105, "img-bad", &body, true).await;
    let error = refused.error.expect("an error frame");
    assert_eq!(error["code"], "IMAGE_INPUT_FAILED", "{error}");
    assert_eq!(refused.end["tokens_used"], 0);
    assert_eq!(refused.chunks, 0);

    // 5. The conversation is checked BEFORE any image is read: a request that
    // breaks a rule is refused for that rule, whatever its images are.
    let body = json!({"messages": [
            {"role": "user", "content": Q_SQUARE},
            {"role": "tool", "tool_call_id": "nobody-called-this", "content": "x"}],
        "tools": weather_tools(), "images": [on_message(broken, 0)], "max_tokens": 24, "model": rig.model});
    let refused = send(&mut ws, &key, 9105, "img-rule", &body, true).await;
    assert_eq!(
        refused.error.expect("an error frame")["code"],
        "TOOL_CALLING_INVALID_REQUEST"
    );

    // 6. More images than a request may carry (16 by default), over THREE messages
    // that each stay under the per-message limit of 8: only the request's own
    // limit can refuse this.
    let mut many: Vec<Value> = (0..6).map(|_| on_message(blue.clone(), 0)).collect();
    many.extend((0..6).map(|_| on_message(blue.clone(), 2)));
    many.extend((0..5).map(|_| blue.clone()));
    assert_eq!(many.len(), 17);
    let conversation = json!([
        {"role": "user", "content": "First."},
        {"role": "assistant", "content": "Yes."},
        {"role": "user", "content": "Second."},
        {"role": "assistant", "content": "Yes."},
        {"role": "user", "content": "Third."}]);
    let body =
        json!({"messages": conversation, "images": many, "max_tokens": 8, "model": rig.model});
    let refused = send(&mut ws, &key, 9105, "img-many", &body, true).await;
    assert_eq!(
        refused.error.expect("an error frame")["code"],
        "IMAGE_INPUT_TOO_MANY"
    );
    assert_eq!(refused.end["tokens_used"], 0);

    // The session is still good for an ordinary tool turn.
    let body = json!({"messages": [{"role": "user", "content": "Say hello."}], "max_tokens": 16,
        "temperature": 0.0, "model": rig.model});
    let turn = send(&mut ws, &key, 9105, "img-after", &body, true).await;
    assert_eq!(check_turn("img-after", &turn)["parse"], "ok");
    assert!(
        turn.end["usage"].get("image_tokens").is_none(),
        "no image, no image usage"
    );
}

#[tokio::test]
#[ignore = "needs the GPU and models/qwen3vl-2b-test"]
async fn g06_a_host_without_a_projector_refuses_images_on_a_tool_turn() {
    // Tool calling on, no projector loaded: the turn with an image is refused with
    // the image code and nothing is billed; the same turn without it runs.
    let rig = rig(true).await;
    assert_eq!(version(&rig).await["capabilities"]["imageInput"], false);
    let (mut ws, key) = session(&rig, 9106).await;
    let body = json!({"messages": [{"role": "user", "content": Q_SQUARE}], "tools": weather_tools(),
        "images": [square_png([20, 40, 220])], "max_tokens": 16, "model": rig.model});
    let refused = send(&mut ws, &key, 9106, "noimg-1", &body, true).await;
    assert_eq!(
        refused.error.expect("an error frame")["code"],
        "IMAGE_INPUT_UNAVAILABLE"
    );
    assert_eq!(refused.end["tokens_used"], 0);
    assert_eq!(refused.chunks, 0);
    let body = json!({"messages": [{"role": "user", "content": "Say hello."}], "max_tokens": 16,
        "temperature": 0.0, "model": rig.model});
    let turn = send(&mut ws, &key, 9106, "noimg-2", &body, true).await;
    assert_eq!(check_turn("noimg-2", &turn)["parse"], "ok");
}

#[tokio::test]
#[ignore = "needs the GPU and models/qwen3vl-2b-test"]
async fn g07_an_image_sent_again_is_not_encoded_again_on_a_host_that_keeps_the_context() {
    // The client holds the images as it holds the text and sends them again on
    // every request. What that costs on a host with `sessionContextReuse`: the
    // image is decoded again (CPU), but its cells in the model's context are
    // found again by the image's own key and kept, like the text in front of it.
    let rig = rig_opts(true, true, true).await;
    assert_eq!(
        version(&rig).await["capabilities"]["sessionContextReuse"],
        true
    );
    let (mut ws, key) = session(&rig, 9107).await;
    let blue = square_png([20, 40, 220]);
    let first = json!({"role": "user", "content": Q_SQUARE});
    let body = json!({"messages": [first], "tools": weather_tools(), "images": [blue.clone()],
        "max_tokens": 24, "temperature": 0.0, "model": rig.model});
    let began = std::time::Instant::now();
    let turn = send(&mut ws, &key, 9107, "keep-1", &body, true).await;
    let first_ms = began.elapsed().as_millis();
    let message = check_turn("keep-1", &turn);
    let image_cells = turn.end["usage"]["image_tokens"].as_u64().unwrap();
    let before = rig.engine.session_reuse_stats();

    let body = json!({"messages": [
            first,
            {"role": "assistant", "content": message["content"]},
            {"role": "user", "content": "And the background? Answer with one word."}],
        "tools": weather_tools(), "images": [on_message(blue, 0)],
        "max_tokens": 24, "temperature": 0.0, "model": rig.model});
    let began = std::time::Instant::now();
    let turn = send(&mut ws, &key, 9107, "keep-2", &body, true).await;
    let second_ms = began.elapsed().as_millis();
    let message = check_turn("keep-2", &turn);
    let after = rig.engine.session_reuse_stats();
    eprintln!(
        "[keep] image cells {image_cells}; first turn {first_ms} ms, second {second_ms} ms; continued {} -> {}, reused {}, decoded {}",
        before.continued, after.continued, after.last_reused_tokens, after.last_decoded_prompt_tokens
    );
    assert!(
        content_of(&message).contains("white"),
        "the image is still seen: {message}"
    );
    assert!(
        after.continued > before.continued,
        "the kept context continued"
    );
    assert!(
        after.last_reused_tokens as u64 > image_cells,
        "the image's cells were kept, not encoded again"
    );
    assert_eq!(
        turn.end["usage"]["image_tokens"].as_u64().unwrap(),
        image_cells
    );
}
