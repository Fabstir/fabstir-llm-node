// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! The two socket loops that write a turn's frames (plan CC1 D1a, D2, D3), read
//! as source: they are inline in the WebSocket handler and cannot be driven
//! without a socket, so their order of steps is pinned here, and proved end to
//! end by `tests/cc1_cancel_gpu.rs`.

fn server() -> &'static str {
    include_str!("../../src/api/server.rs")
}

/// The code without its whitespace AND without its comment lines: a step that
/// was commented out is not a step.
fn squeezed(text: &str) -> String {
    text.lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .flat_map(str::chars)
        .filter(|c| !c.is_whitespace())
        .collect()
}

/// How each of the two loops ends in the squeezed code: its last statements,
/// the block's and the loop's closing braces, then the wait for the count.
const LOOP_END: &str = "}//closeloopreceiver.settle().await;";

/// The text of a loop: from `start` to its end and the settle after it.
fn loop_from<'a>(src: &'a str, start: &str) -> &'a str {
    let at = src
        .find(start)
        .unwrap_or_else(|| panic!("{start} not found"));
    let end = src[at..].find(LOOP_END).expect("the loop's end") + at;
    &src[at..end + 200]
}

#[test]
fn both_loops_count_and_confirm_a_frame_only_after_it_was_written() {
    let src = squeezed(server());
    // The encrypted loop.
    let encrypted = loop_from(&src, "info!(\"🛑stream_cancelduringencryptedstreaming\");");
    let write = encrypted
        .find("error!(\"Failedtosendchunk{}:clientgone\",chunk_index);break;}chunk_index+=1;")
        .expect("the chunk's write and its failure branch");
    let count = encrypted
        .find("ifresponse.tokens>0{total_tokens+=response.tokensasu64;accumulated_text.push_str(&response.content);}")
        .expect("counted and stored");
    let confirm = encrypted
        .find("ifletSome(receipt)=response.receipt.as_ref(){receipt.confirm();}")
        .expect("confirmed");
    assert!(
        write < count && count < confirm,
        "write, then count, then confirm"
    );
    assert_eq!(
        encrypted.matches("receipt.confirm()").count(),
        1,
        "confirmed in one place"
    );
    assert_eq!(
        encrypted.matches("accumulated_text.push_str(").count(),
        1,
        "stored in one place"
    );
    assert_eq!(
        encrypted.matches("total_tokens+=").count(),
        1,
        "counted in one place"
    );

    // The plaintext loop.
    let plaintext = loop_from(&src, "info!(\"🛑stream_cancelduringplaintextstreaming\");");
    let write = plaintext
        .find("\"type\":\"stream_chunk\"")
        .expect("the chunk");
    let count = plaintext
        .find("ifresponse.tokens>0{total_tokens+=response.tokensasu64;}")
        .expect("counted");
    let confirm = plaintext
        .find("ifletSome(receipt)=response.receipt.as_ref(){receipt.confirm();}")
        .expect("confirmed");
    let failure = plaintext[write..]
        .find("{break;}")
        .expect("the write's failure branch")
        + write;
    assert!(write < failure && failure < count && count < confirm);
    assert_eq!(plaintext.matches("receipt.confirm()").count(), 1);
    assert_eq!(plaintext.matches("total_tokens+=").count(), 1);
}

#[test]
fn both_loops_wait_for_the_turn_to_be_counted_when_they_end() {
    // Directly after each loop's closing brace (comments apart): nothing can
    // come between the last frame and the wait.
    let raw = server();
    assert_eq!(raw.matches("} // close loop\n").count(), 2, "the two loops");
    for (at, _) in raw.match_indices("} // close loop\n") {
        let after: Vec<&str> = raw[at..]
            .lines()
            .skip(1)
            .map(str::trim)
            .filter(|line| !line.is_empty() && !line.starts_with("//"))
            .take(1)
            .collect();
        assert_eq!(
            after,
            ["receiver.settle().await;"],
            "the first statement after the loop"
        );
    }
    let src = squeezed(raw);
    assert_eq!(src.matches("receiver.settle().await;").count(), 2);
}

#[test]
fn a_closed_socket_stops_generation_and_a_cancel_reports_billed_image_tokens() {
    let src = squeezed(server());
    for start in [
        "info!(\"🛑stream_cancelduringencryptedstreaming\");",
        "info!(\"🛑stream_cancelduringplaintextstreaming\");",
    ] {
        let text = loop_from(&src, start);
        // The cancelled stream_end, then the image tokens billed before generation.
        let cancelled = text
            .find("\"reason\":\"cancelled\"")
            .expect("the cancelled stream_end");
        let vlm = text
            .find("ifvlm_tokens_used>0{end_msg[\"vlm_tokens\"]=json!(vlm_tokens_used);}")
            .expect("vlm_tokens on a cancel");
        let sent = text[vlm..]
            .find("send_chat_frame(")
            .expect("the frame is sent")
            + vlm;
        assert!(
            cancelled < vlm && vlm < sent,
            "set before the frame goes out"
        );
        // A closed socket: dead, and generation is told to stop.
        assert!(text.contains(
            "Some(Ok(axum::extract::ws::Message::Close(_)))|None=>{liveness.mark_dead();"
        ));
        let close = text.find("liveness.mark_dead();").unwrap();
        let flag = text[close..].find("ifletSome(refflag)=cancel_flag{flag.store(true,std::sync::atomic::Ordering::Release);}").expect("the flag");
        let brk = text[close..].find("break;").unwrap();
        assert!(flag < brk, "the flag is set before the loop is left");
    }
}

#[test]
fn every_exit_of_the_encrypted_loop_tells_the_engine_to_stop_and_the_producers_never_do() {
    // The cancel flag is the SESSION's: it is set by the loop that owns the turn,
    // at the moment it leaves, and never by a producer, which may still be
    // finishing when the next turn has begun (review, 6 December).
    let src = squeezed(server());
    let encrypted = loop_from(&src, "info!(\"🛑stream_cancelduringencryptedstreaming\");");
    let failure = encrypted
        .find("error!(\"Failedtoencryptresponsechunk:{}\",e);")
        .expect("the encryption-failure branch");
    assert!(encrypted[failure..].starts_with(
        "error!(\"Failedtoencryptresponsechunk:{}\",e);ifletSome(refflag)=cancel_flag{flag.store(true,std::sync::atomic::Ordering::Release);}"
    ));
    // Every exit that is not a normal end: a closed socket, the dead-peer
    // deadline (and, in the encrypted loop, the encryption failure) set the
    // flag themselves; a failed chunk write sets it inside `send_chat_frame`,
    // which is handed the flag. (The cancel's own store comes before the text
    // these loops are cut at.)
    const STOP: &str =
        "ifletSome(refflag)=cancel_flag{flag.store(true,std::sync::atomic::Ordering::Release);}";
    const CHUNK_WRITE: &str = "axum::extract::ws::Message::Text(ws_msg.to_string()),crate::api::websocket::chat_write::chat_ws_write_timeout(),&mutliveness,cancel_flag.as_deref()).await{";
    let plaintext = loop_from(&src, "info!(\"🛑stream_cancelduringplaintextstreaming\");");
    assert_eq!(
        encrypted.matches(STOP).count(),
        3,
        "encrypted: close, deadline, encryption failure"
    );
    assert_eq!(
        plaintext.matches(STOP).count(),
        2,
        "plaintext: close, deadline"
    );
    assert_eq!(encrypted.matches(CHUNK_WRITE).count(), 1);
    assert_eq!(plaintext.matches(CHUNK_WRITE).count(), 1);
    // Squeezed: comment lines do not count, and nothing is cut by byte offset.
    let producers = squeezed(include_str!("../../src/api/turn_producer.rs"));
    // DX1 (plan D3) changed this on purpose. It was "no flag in the
    // producers", from when the flag was the session's. Flags are per turn
    // now, and a producer sets its own turn's flag in ONE place: the deposit
    // stop, where the engine must stop before the end-of-turn steps.
    assert_eq!(
        producers.matches(".store(").count(),
        1,
        "exactly one store in the producers"
    );
    // The same pin as `tests/dx1/source_tests.rs`: `JobBilling`'s
    // `stop_engine` (the trait's default is empty).
    assert!(
        producers.contains(
            "fnstop_engine(&self){ifletSome(flag)=self.cancel_flag.as_ref(){flag.store(true,std::sync::atomic::Ordering::Release);}}"
        ),
        "the one store is in the deposit stop"
    );
}
