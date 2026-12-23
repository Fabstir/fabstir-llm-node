// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! PP1.1: `payer_proof::prove_direct` (G-22's verifier, ported) against a
//! scripted `PayerProofSource`, under paused tokio time. Proofs are real
//! EIP-191 signatures over the six-line text written out in `support`.
//! Each test names the mutation that turns it red.

use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::Duration;

use ethers::types::Address;
use fabstir_llm_node::api::payer_proof::{
    prove_direct, DirectProof, Erc1271Answer, PayerProofSource, ProofGate, JUNK_SIGNATURE,
    PROOF_READS_PER_JOB,
};

use super::support::{eip191, payer_proof_for, proof_text, Key, CHAIN, MARKETPLACE};

/// One scripted ERC-1271 call: the signature it was asked about.
#[derive(Default)]
pub struct Script {
    pub delegate: Mutex<VecDeque<Result<bool, String>>>,
    pub erc1271: Mutex<VecDeque<Result<Erc1271Answer, String>>>,
    pub delegate_calls: Mutex<Vec<(Address, Address)>>,
    pub erc1271_calls: Mutex<Vec<Vec<u8>>>,
}

impl Script {
    pub fn reads(&self) -> usize {
        self.delegate_calls.lock().unwrap().len() + self.erc1271_calls.lock().unwrap().len()
    }
    pub fn on_delegate(&self, answer: Result<bool, String>) {
        self.delegate.lock().unwrap().push_back(answer);
    }
    pub fn on_erc1271(&self, answer: Result<Erc1271Answer, String>) {
        self.erc1271.lock().unwrap().push_back(answer);
    }
}

#[async_trait::async_trait]
impl PayerProofSource for Script {
    async fn is_delegate_authorized(
        &self,
        depositor: Address,
        delegate: Address,
    ) -> Result<bool, String> {
        self.delegate_calls
            .lock()
            .unwrap()
            .push((depositor, delegate));
        self.delegate
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or(Ok(false))
    }

    async fn is_valid_signature(
        &self,
        _account: Address,
        _hash: [u8; 32],
        signature: &[u8],
        _gas_cap: u64,
    ) -> Result<Erc1271Answer, String> {
        self.erc1271_calls.lock().unwrap().push(signature.to_vec());
        self.erc1271
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or(Ok(Erc1271Answer::NoCode))
    }
}

/// A smart-account depositor (no key behind it).
pub const ACCOUNT: &str = "0x00000000000000000000000000000000000a11ce";

pub fn addr(text: &str) -> Address {
    text.parse().unwrap()
}

pub fn magic() -> Vec<u8> {
    let mut w = vec![0u8; 32];
    w[..4].copy_from_slice(&[0x16, 0x26, 0xba, 0x7e]);
    w
}

fn payer() -> Key {
    Key::new(0xa1)
}

fn owner() -> String {
    Key::new(0xb1).address()
}

async fn prove(
    gate: &Mutex<ProofGate>,
    src: &Script,
    job: u64,
    owner: &str,
    depositor: &str,
    proof: &str,
) -> Result<(), &'static str> {
    prove_direct(
        gate,
        src,
        DirectProof {
            chain: CHAIN,
            marketplace: addr(MARKETPLACE),
            job,
            owner,
            depositor: addr(depositor),
            proof: Some(proof),
        },
    )
    .await
}

#[test]
fn the_text_is_the_six_lines_the_sdk_signs() {
    // A pin of the text against the node's own builder. mutation: the
    // `key` line skipped → red.
    let text = fabstir_llm_node::api::payer_proof::payer_text(
        CHAIN,
        addr(MARKETPLACE),
        1901,
        "0xABCDEF0000000000000000000000000000000001",
    );
    assert_eq!(
        text,
        proof_text(
            CHAIN,
            MARKETPLACE,
            1901,
            "0xabcdef0000000000000000000000000000000001"
        )
    );
    assert_eq!(text.lines().count(), 6);
    assert_eq!(
        fabstir_llm_node::api::payer_proof::eip191_hash(&text),
        eip191(&text)
    );
}

#[tokio::test(start_paused = true)]
async fn the_depositors_own_key_proves_with_no_read() {
    // mutations: the key line skipped (the text differs → refused); reads made
    // before recovery.
    let (gate, src) = (Mutex::new(ProofGate::new()), Script::default());
    let proof = payer_proof_for(&payer(), CHAIN, MARKETPLACE, 1902, &owner());
    assert_eq!(
        prove(&gate, &src, 1902, &owner(), &payer().address(), &proof).await,
        Ok(())
    );
    assert_eq!(src.reads(), 0);
    assert_eq!(gate.lock().unwrap().reads_this_minute(), 0);
}

#[tokio::test(start_paused = true)]
async fn a_proof_for_another_job_key_chain_or_marketplace_is_refused() {
    // A pin: the node rebuilds the text from its OWN values, so a proof made
    // for any other job, key, chain or marketplace recovers a stranger.
    let other_market = "0x1111111111111111111111111111111111111111";
    let other_key = Key::new(0xb2).address();
    let cases = [
        payer_proof_for(&payer(), CHAIN, MARKETPLACE, 9999, &owner()),
        payer_proof_for(&payer(), CHAIN, MARKETPLACE, 1903, &other_key),
        payer_proof_for(&payer(), 1, MARKETPLACE, 1903, &owner()),
        payer_proof_for(&payer(), CHAIN, other_market, 1903, &owner()),
    ];
    for (i, proof) in cases.iter().enumerate() {
        let (gate, src) = (Mutex::new(ProofGate::new()), Script::default());
        let got = prove(&gate, &src, 1903, &owner(), &payer().address(), proof).await;
        assert_eq!(got, Err("direct-paid job: proof refused"), "case {i}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_delegate_the_marketplace_records_proves_with_one_read() {
    let (gate, src) = (Mutex::new(ProofGate::new()), Script::default());
    let delegate = Key::new(0xd1);
    src.on_delegate(Ok(true));
    let proof = payer_proof_for(&delegate, CHAIN, MARKETPLACE, 1904, &owner());
    assert_eq!(
        prove(&gate, &src, 1904, &owner(), &payer().address(), &proof).await,
        Ok(())
    );
    assert_eq!(
        src.delegate_calls.lock().unwrap().clone(),
        vec![(addr(&payer().address()), addr(&delegate.address()))]
    );
    assert_eq!(src.reads(), 1);
}

#[tokio::test(start_paused = true)]
async fn a_smart_account_proves_when_it_reverts_on_the_junk_signature() {
    // mutation: a revert counted as yes → the junk check fails → red.
    let (gate, src) = (Mutex::new(ProofGate::new()), Script::default());
    src.on_erc1271(Ok(Erc1271Answer::Returned(magic())));
    src.on_erc1271(Ok(Erc1271Answer::Reverted));
    let proof = payer_proof_for(&Key::new(0xc1), CHAIN, MARKETPLACE, 1905, &owner());
    assert_eq!(
        prove(&gate, &src, 1905, &owner(), ACCOUNT, &proof).await,
        Ok(())
    );
    let calls = src.erc1271_calls.lock().unwrap().clone();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[1], JUNK_SIGNATURE.to_vec());
}

#[tokio::test(start_paused = true)]
async fn a_smart_account_that_also_takes_the_junk_signature_is_refused() {
    // mutation: the junk check dropped → accepted → red.
    let (gate, src) = (Mutex::new(ProofGate::new()), Script::default());
    src.on_erc1271(Ok(Erc1271Answer::Returned(magic())));
    src.on_erc1271(Ok(Erc1271Answer::Returned(magic())));
    let proof = payer_proof_for(&Key::new(0xc1), CHAIN, MARKETPLACE, 1906, &owner());
    assert_eq!(
        prove(&gate, &src, 1906, &owner(), ACCOUNT, &proof).await,
        Err("direct-paid job: proof refused")
    );
}

#[tokio::test(start_paused = true)]
async fn a_revert_on_the_real_signature_is_a_no() {
    // mutation: a revert counted as yes → accepted → red.
    let (gate, src) = (Mutex::new(ProofGate::new()), Script::default());
    src.on_erc1271(Ok(Erc1271Answer::Reverted));
    src.on_erc1271(Ok(Erc1271Answer::Returned(vec![0u8; 32])));
    let proof = payer_proof_for(&Key::new(0xc1), CHAIN, MARKETPLACE, 1907, &owner());
    assert_eq!(
        prove(&gate, &src, 1907, &owner(), ACCOUNT, &proof).await,
        Err("direct-paid job: proof refused")
    );
}

#[tokio::test(start_paused = true)]
async fn a_failed_read_is_an_error_and_is_not_cached() {
    // mutation: an Err cached as a no → the retry is refused (cached) → red.
    let (gate, src) = (Mutex::new(ProofGate::new()), Script::default());
    src.on_erc1271(Err("rpc down".into()));
    let proof = payer_proof_for(&Key::new(0xc1), CHAIN, MARKETPLACE, 1908, &owner());
    assert_eq!(
        prove(&gate, &src, 1908, &owner(), ACCOUNT, &proof).await,
        Err("proof read failed")
    );
    src.on_erc1271(Ok(Erc1271Answer::Returned(magic())));
    src.on_erc1271(Ok(Erc1271Answer::Reverted));
    assert_eq!(
        prove(&gate, &src, 1908, &owner(), ACCOUNT, &proof).await,
        Ok(())
    );
}

#[tokio::test(start_paused = true)]
async fn the_per_job_read_bound_once_spent_refuses_without_a_read() {
    // mutation: the bound not checked → a seventh read → red.
    let (gate, src) = (Mutex::new(ProofGate::new()), Script::default());
    for i in 0..PROOF_READS_PER_JOB {
        // a different 64-byte signature each time: no cache hit, one read
        let sig = format!("0x{}", hex::encode([i as u8 + 1; 64]));
        assert_eq!(
            prove(&gate, &src, 1909, &owner(), ACCOUNT, &sig).await,
            Err("direct-paid job: proof refused")
        );
    }
    assert_eq!(src.reads(), PROOF_READS_PER_JOB as usize);
    let sig = format!("0x{}", hex::encode([0x77u8; 64]));
    assert_eq!(
        prove(&gate, &src, 1909, &owner(), ACCOUNT, &sig).await,
        Err("proof read bound spent")
    );
    assert_eq!(
        src.reads(),
        PROOF_READS_PER_JOB as usize,
        "no read past the bound"
    );
    // a minute later the job may read again
    tokio::time::advance(Duration::from_secs(61)).await;
    assert_eq!(
        prove(&gate, &src, 1909, &owner(), ACCOUNT, &sig).await,
        Err("direct-paid job: proof refused")
    );
}

#[tokio::test(start_paused = true)]
async fn a_yes_is_reused_30_s_and_a_no_5_s() {
    // mutations: no cache (a second read inside the window); a TTL changed.
    let (gate, src) = (Mutex::new(ProofGate::new()), Script::default());
    let delegate = Key::new(0xd2);
    src.on_delegate(Ok(true));
    let proof = payer_proof_for(&delegate, CHAIN, MARKETPLACE, 1910, &owner());
    let dep = payer().address();
    assert_eq!(
        prove(&gate, &src, 1910, &owner(), &dep, &proof).await,
        Ok(())
    );
    tokio::time::advance(Duration::from_secs(29)).await;
    assert_eq!(
        prove(&gate, &src, 1910, &owner(), &dep, &proof).await,
        Ok(())
    );
    assert_eq!(src.reads(), 1, "the yes reused at 29 s");
    tokio::time::advance(Duration::from_secs(2)).await;
    // past 30 s: read again (the script now answers no)
    assert!(prove(&gate, &src, 1910, &owner(), &dep, &proof)
        .await
        .is_err());
    assert!(src.reads() > 1, "read again after 30 s");

    // a no: reused at 4 s, read again at 6 s
    let (gate, src) = (Mutex::new(ProofGate::new()), Script::default());
    let sig = format!("0x{}", hex::encode([0x55u8; 64]));
    assert!(prove(&gate, &src, 1911, &owner(), ACCOUNT, &sig)
        .await
        .is_err());
    assert_eq!(src.reads(), 1);
    tokio::time::advance(Duration::from_secs(4)).await;
    assert_eq!(
        prove(&gate, &src, 1911, &owner(), ACCOUNT, &sig).await,
        Err("direct-paid job: proof refused (cached)")
    );
    assert_eq!(src.reads(), 1, "the no reused at 4 s");
    tokio::time::advance(Duration::from_secs(2)).await;
    assert_eq!(
        prove(&gate, &src, 1911, &owner(), ACCOUNT, &sig).await,
        Err("direct-paid job: proof refused")
    );
    assert_eq!(src.reads(), 2, "read again after 5 s");
}

#[tokio::test(start_paused = true)]
async fn a_proof_that_is_not_hex_or_too_long_is_refused_with_no_read() {
    let (gate, src) = (Mutex::new(ProofGate::new()), Script::default());
    assert_eq!(
        prove(&gate, &src, 1912, &owner(), ACCOUNT, "0xzz").await,
        Err("direct-paid job: payerProof is not hex")
    );
    let long = format!("0x{}", hex::encode(vec![7u8; 4097]));
    assert_eq!(
        prove(&gate, &src, 1912, &owner(), ACCOUNT, &long).await,
        Err("direct-paid job: payerProof length")
    );
    assert_eq!(src.reads(), 0);
}
