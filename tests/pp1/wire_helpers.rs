// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! PP1.1: G-22's pure chain-read tests (`tests/g22/test_g2d_wire.rs` at
//! 7d0d8cc), unchanged: the production chain-read code pinned without a
//! chain. The expected bytes are written out here from the ABI rules, not
//! produced by the node's encoder. Each names the mutation that turns it red.

use ethers::providers::JsonRpcError;
use ethers::types::{Address, U256};
use fabstir_llm_node::contracts::checkpoint_manager::{
    bool_word, delegate_call_data, erc1271_call_data, erc1271_request, is_revert_response,
};

fn word_of(byte: u8, n: usize) -> String {
    format!("{}{}", "00".repeat(32 - n), hex::encode(vec![byte; n]))
}

#[test]
fn the_delegate_call_data_is_the_selector_and_two_address_words() {
    // mutation R4: a selector byte changed → red.
    let depositor = Address::repeat_byte(0x11);
    let delegate = Address::repeat_byte(0x22);
    let want = format!("ed45975d{}{}", word_of(0x11, 20), word_of(0x22, 20));
    assert_eq!(hex::encode(delegate_call_data(depositor, delegate)), want);
}

#[test]
fn the_erc1271_call_data_is_the_selector_the_hash_and_the_bytes() {
    // mutation R5: a selector byte changed → red.
    let hash = [0xaa; 32];
    // 65 bytes: head offset 0x40, length 0x41, data padded to 96 bytes
    let want = format!(
        "1626ba7e{}{:064x}{:064x}{}{}",
        "aa".repeat(32),
        0x40,
        65,
        "bb".repeat(65),
        "00".repeat(31)
    );
    assert_eq!(hex::encode(erc1271_call_data(hash, &[0xbb; 65])), want);
    // 4,096 bytes: a whole number of words, no padding
    let want = format!(
        "1626ba7e{}{:064x}{:064x}{}",
        "aa".repeat(32),
        0x40,
        4096,
        "cc".repeat(4096)
    );
    assert_eq!(hex::encode(erc1271_call_data(hash, &[0xcc; 4096])), want);
}

#[test]
fn the_erc1271_request_carries_the_gas_cap_the_account_and_the_call() {
    // mutation R6: `.gas(...)` dropped from the request → red.
    let account = Address::repeat_byte(0x33);
    let tx = erc1271_request(account, [0xaa; 32], &[0xbb; 65], 300_000);
    assert_eq!(tx.gas, Some(U256::from(300_000u64)));
    assert_eq!(tx.to, Some(account.into()));
    assert_eq!(
        tx.data.as_ref().map(|d| d.to_vec()),
        Some(erc1271_call_data([0xaa; 32], &[0xbb; 65]))
    );
}

#[test]
fn bool_word_takes_only_a_word_of_zero_or_one() {
    // mutation R7: bool_word loosened to "any non-zero word is true" → red.
    let mut one = [0u8; 32];
    one[31] = 1;
    assert!(!bool_word(&[0u8; 32]).unwrap());
    assert!(bool_word(&one).unwrap());
    assert!(
        bool_word(&[&one[..], &[0xff; 32][..]].concat()).unwrap(),
        "first word only"
    );
    let mut two = [0u8; 32];
    two[31] = 2;
    assert!(bool_word(&two).is_err());
    let mut dirty = one;
    dirty[0] = 1;
    assert!(bool_word(&dirty).is_err());
    assert!(bool_word(&one[..31]).is_err());
    assert!(bool_word(&[]).is_err());
}

fn rpc(code: i64, message: &str) -> JsonRpcError {
    JsonRpcError {
        code,
        message: message.to_string(),
        data: None,
    }
}

#[test]
fn a_revert_is_told_apart_from_a_failure_only_on_a_json_rpc_response() {
    // mutations R8: any JSON-RPC error response is a revert → red;
    // R9: only code 3 is a revert → red.
    assert!(is_revert_response(Some(&rpc(3, "execution reverted"))));
    assert!(is_revert_response(Some(&rpc(
        3,
        "execution reverted: GS025"
    ))));
    assert!(is_revert_response(Some(&rpc(-32000, "execution reverted"))));
    assert!(!is_revert_response(Some(&rpc(-32000, "header not found"))));
    assert!(!is_revert_response(Some(&rpc(-32005, "limit exceeded"))));
    assert!(!is_revert_response(Some(&rpc(429, "Too Many Requests"))));
    assert!(
        !is_revert_response(None),
        "a transport error has no response"
    );
}
