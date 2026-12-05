// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1

//! The wire side of a tool-calling turn (wire contract 4.1 to 4.3; plan D11):
//! the four AADs that bind every encrypted object of a `messages` turn to its
//! request and its place, and the sealing of the two new objects.

use anyhow::Result;
use rand::RngCore;
use serde_json::{json, Value};

/// AAD of a chunk's own ciphertext (the raw text) on a `messages` turn.
pub fn aad_chunk(index: u32, id: &str) -> String {
    format!("chunk_{index}_{id}")
}

/// AAD of the `encrypted_response`'s own ciphertext on a `messages` turn.
pub fn aad_response(id: &str) -> String {
    format!("encrypted_response_final_{id}")
}

/// AAD of the list of changes that rides on chunk `index`.
pub fn aad_parsed(index: u32, id: &str) -> String {
    format!("parsed_{index}_{id}")
}

/// AAD of the final parsed message.
pub fn aad_message(id: &str) -> String {
    format!("parsed_message_{id}")
}

/// Seal `plaintext` with the session key under `aad` and a fresh 24-byte nonce:
/// `{ "ciphertextHex", "nonceHex", "aadHex" }`, the shape of today's payloads.
pub fn seal(plaintext: &[u8], aad: &str, session_key: &[u8]) -> Result<Value> {
    let mut nonce = [0u8; 24];
    rand::thread_rng().fill_bytes(&mut nonce);
    let ciphertext =
        crate::crypto::encrypt_with_aead(plaintext, &nonce, aad.as_bytes(), session_key)?;
    Ok(json!({
        "ciphertextHex": hex::encode(ciphertext),
        "nonceHex": hex::encode(nonce),
        "aadHex": hex::encode(aad.as_bytes()),
    }))
}

/// The `parsed` object of a chunk: the changes, as a JSON array, sealed.
pub fn seal_changes(changes: &[Value], index: u32, id: &str, session_key: &[u8]) -> Result<Value> {
    let plaintext = serde_json::to_vec(changes)?;
    seal(&plaintext, &aad_parsed(index, id), session_key)
}

/// The `message` object of the `encrypted_response`: the final message, sealed.
pub fn seal_message(message: &Value, id: &str, session_key: &[u8]) -> Result<Value> {
    let plaintext = serde_json::to_vec(message)?;
    seal(&plaintext, &aad_message(id), session_key)
}
