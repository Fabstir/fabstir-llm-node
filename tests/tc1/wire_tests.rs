// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1

//! Wire contract 4.3 (plan D11): every encrypted object of a `messages` turn is
//! bound to its request and its place.

use fabstir_llm_node::api::tool_calling::wire::*;
use fabstir_llm_node::crypto::decrypt_with_aead;
use serde_json::{json, Value};

const KEY: [u8; 32] = [7u8; 32];

fn open(sealed: &Value, aad: &str) -> Result<Vec<u8>, String> {
    let ciphertext = hex::decode(sealed["ciphertextHex"].as_str().unwrap()).unwrap();
    let nonce = hex::decode(sealed["nonceHex"].as_str().unwrap()).unwrap();
    decrypt_with_aead(&ciphertext, &nonce, aad.as_bytes(), &KEY).map_err(|e| e.to_string())
}

#[test]
fn the_four_aads_have_the_contracts_form() {
    assert_eq!(aad_chunk(41, "req-7f3a"), "chunk_41_req-7f3a");
    assert_eq!(
        aad_response("req-7f3a"),
        "encrypted_response_final_req-7f3a"
    );
    assert_eq!(aad_parsed(41, "req-7f3a"), "parsed_41_req-7f3a");
    assert_eq!(aad_message("req-7f3a"), "parsed_message_req-7f3a");
    // The index is decimal without leading zeros; the id is used as sent.
    assert_eq!(aad_parsed(0, "a_b_1"), "parsed_0_a_b_1");
}

#[test]
fn parsed_objects_are_bound_to_their_request_and_place() {
    let changes = vec![json!({"content_delta": "Hello"})];
    let sealed = seal_changes(&changes, 3, "req-A", &KEY).expect("seal");
    // The client builds the AAD it expects and decrypts with that.
    let plain = open(&sealed, "parsed_3_req-A").expect("the right request and place opens");
    assert_eq!(
        serde_json::from_slice::<Value>(&plain).unwrap(),
        json!(changes)
    );
    assert!(
        open(&sealed, "parsed_3_req-B").is_err(),
        "another request's id"
    );
    assert!(open(&sealed, "parsed_4_req-A").is_err(), "another place");
    assert!(open(&sealed, "parsed_3").is_err(), "the unbound form");

    let message = json!({"role": "assistant", "content": "", "tool_calls": []});
    let sealed = seal_message(&message, "req-A", &KEY).expect("seal");
    assert_eq!(
        serde_json::from_slice::<Value>(&open(&sealed, "parsed_message_req-A").unwrap()).unwrap(),
        message
    );
    assert!(
        open(&sealed, "parsed_message_req-B").is_err(),
        "replayed into another request"
    );
    assert!(
        open(&sealed, "parsed_message_final").is_err(),
        "the unbound form"
    );
    // The frame's own aadHex is the same text, for symmetry only.
    assert_eq!(
        hex::decode(sealed["aadHex"].as_str().unwrap()).unwrap(),
        b"parsed_message_req-A"
    );
}

#[test]
fn each_sealing_uses_a_fresh_nonce() {
    let a = seal(b"x", "parsed_0_r", &KEY).unwrap();
    let b = seal(b"x", "parsed_0_r", &KEY).unwrap();
    assert_ne!(a["nonceHex"], b["nonceHex"]);
    assert_eq!(a["nonceHex"].as_str().unwrap().len(), 48);
}
