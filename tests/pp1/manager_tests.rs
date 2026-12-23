// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! PP1.1 (review finding 5): the delegate and ERC-1271 reads through the
//! PRODUCTION seam (`PayerProofSource for CheckpointManager` over
//! `NodeClaimChain`), against a stub RPC that answers `eth_call` by selector
//! and `eth_getCode`: the delegate only for (depositor, delegate) in that
//! order, the account's magic word for the real signature and a code-3
//! revert for the junk one. Each names the mutation that turns it red.

use std::sync::Mutex;

use ethers::types::Address;
use fabstir_llm_node::api::payer_proof::{
    prove_direct, DirectProof, Erc1271Answer, PayerProofSource, ProofGate, JUNK_SIGNATURE,
};
use serde_json::{json, Value};

use super::support::{self, payer_proof_for, Key, CHAIN, MARKETPLACE};
use super::ENV_LOCK;

const ACCOUNT: &str = "0x00000000000000000000000000000000000a11ce";

fn addr(text: &str) -> Address {
    text.parse().unwrap()
}

fn word(addr: &str) -> String {
    format!(
        "{:0>64}",
        addr.trim_start_matches("0x").to_ascii_lowercase()
    )
}

fn bool_word(yes: bool) -> String {
    format!("0x{:064x}", u8::from(yes))
}

/// The stub chain: `delegate` is recorded for `depositor` only; ACCOUNT has
/// code and is an honest ERC-1271 account; a call with no gas cap is refused
/// as the provider would refuse an unbounded call it cannot run.
fn chain(
    depositor: String,
    delegate: String,
) -> impl Fn(&Value) -> Option<Value> + Clone + Send + Sync + 'static {
    move |req: &Value| {
        let params = &req["params"];
        match req["method"].as_str()? {
            "eth_getCode" => {
                let account = params[0].as_str()?.to_ascii_lowercase();
                let code = if account == ACCOUNT { "0x6080" } else { "0x" };
                Some(json!({"result": code}))
            }
            "eth_call" => {
                let tx = &params[0];
                let data = tx["data"]
                    .as_str()
                    .or_else(|| tx["input"].as_str())?
                    .to_ascii_lowercase();
                let data = data.trim_start_matches("0x").to_string();
                let to = tx["to"].as_str()?.to_ascii_lowercase();
                if data.starts_with("ed45975d") {
                    let yes = to == MARKETPLACE
                        && data[8..72] == word(&depositor)
                        && data[72..136] == word(&delegate);
                    return Some(json!({"result": bool_word(yes)}));
                }
                if data.starts_with("1626ba7e") && to == ACCOUNT {
                    if tx["gas"].is_null() {
                        return Some(
                            json!({"error": {"code": -32000, "message": "gas required exceeds allowance"}}),
                        );
                    }
                    // the bytes argument: offset word, then length, then data
                    let len = usize::from_str_radix(&data[8 + 128..8 + 192], 16).ok()?;
                    let sig = &data[8 + 192..8 + 192 + 2 * len];
                    if sig == hex::encode(JUNK_SIGNATURE) {
                        return Some(
                            json!({"error": {"code": 3, "message": "execution reverted", "data": "0x"}}),
                        );
                    }
                    let mut magic = "1626ba7e".to_string();
                    magic.push_str(&"0".repeat(56));
                    return Some(json!({"result": format!("0x{magic}")}));
                }
                None
            }
            _ => None,
        }
    }
}

#[tokio::test]
async fn the_managers_delegate_read_asks_for_depositor_then_delegate() {
    // mutation: the two addresses swapped in the manager's delegate read → red.
    let _env = ENV_LOCK.lock().await;
    let payer = Key::new(0xa1);
    let delegate = Key::new(0xd1);
    let cm = support::manager_over(chain(payer.address(), delegate.address())).await;
    assert_eq!(
        cm.is_delegate_authorized(addr(&payer.address()), addr(&delegate.address()))
            .await,
        Ok(true)
    );
    assert_eq!(
        cm.is_delegate_authorized(addr(&delegate.address()), addr(&payer.address()))
            .await,
        Ok(false)
    );
    // end to end through prove_direct, with the manager's own chain values
    assert_eq!(cm.chain_id(), CHAIN);
    assert_eq!(format!("{:?}", cm.job_marketplace_address()), MARKETPLACE);
    let owner = Key::new(0xb1).address();
    let proof = payer_proof_for(&delegate, CHAIN, MARKETPLACE, 8101, &owner);
    let gate = Mutex::new(ProofGate::new());
    let got = prove_direct(
        &gate,
        &*cm,
        DirectProof {
            chain: cm.chain_id(),
            marketplace: cm.job_marketplace_address(),
            job: 8101,
            owner: &owner,
            depositor: addr(&payer.address()),
            proof: Some(&proof),
        },
    )
    .await;
    assert_eq!(got, Ok(()));
}

#[tokio::test]
async fn the_managers_erc1271_read_takes_a_revert_as_an_answer_and_carries_the_gas_cap() {
    // mutations: a revert mapped to a read failure (→ CHECK_FAILED, not a
    // yes) → red; the gas cap dropped from the call → red; a junk revert
    // counted as yes → red.
    let _env = ENV_LOCK.lock().await;
    let cm = support::manager_over(chain(ACCOUNT.to_string(), ACCOUNT.to_string())).await;
    assert_eq!(
        cm.is_valid_signature(addr(ACCOUNT), [7; 32], &JUNK_SIGNATURE, 300_000)
            .await,
        Ok(Erc1271Answer::Reverted)
    );
    let eoa = Key::new(0xa1).address();
    assert_eq!(
        cm.is_valid_signature(addr(&eoa), [7; 32], &[1; 65], 300_000)
            .await,
        Ok(Erc1271Answer::NoCode)
    );
    let owner = Key::new(0xb1).address();
    let proof = payer_proof_for(&Key::new(0xc1), CHAIN, MARKETPLACE, 8102, &owner);
    let gate = Mutex::new(ProofGate::new());
    let got = prove_direct(
        &gate,
        &*cm,
        DirectProof {
            chain: CHAIN,
            marketplace: cm.job_marketplace_address(),
            job: 8102,
            owner: &owner,
            depositor: addr(ACCOUNT),
            proof: Some(&proof),
        },
    )
    .await;
    assert_eq!(
        got,
        Ok(()),
        "magic for the real signature, revert for the junk one"
    );
}
