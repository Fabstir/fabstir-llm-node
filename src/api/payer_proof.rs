// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! G-22 D24: who paid, proved inside a certified init.
//!
//! A job's depositor (from the admission read) decides its kind: a
//! depositor on the node's vault list is a CARD job and needs `sessionAuth`
//! ([`prove_card`]); any other is a DIRECT-PAID job and needs `payerProof`
//! ([`prove_direct`]). Each kind takes only its own proof.
//!
//! `payerProof` is an EIP-191 signature over [`payer_text`], which the node
//! rebuilds from its OWN chain and marketplace, the init's job and the owner
//! address it recovered. Accepted signers, in order, the first that holds
//! wins: (1) a 65-byte signature (v 27/28) recovering the depositor, no read;
//! (2) one recovering an address the marketplace records as the depositor's
//! delegate, one read; (3) the depositor's ERC-1271 `isValidSignature`
//! answering the magic value, AND not answering it for [`JUNK_SIGNATURE`].
//! Reads (2) and (3) go through the admission seam under their OWN bound
//! ([`ProofGate`]): 6 a minute per job, 60 a minute across the host; a
//! verdict is reused 30 s (yes) or 5 s (no), keyed by job, owner and the
//! signature's SHA-256; an RPC failure, an overrun or a spent bound is never
//! cached. Every failure is the caller's `SESSION_REFUSED`; the `Err` here is
//! a KIND for a debug line, never an address.
//!
//! PP1 (`docs/development/IMPLEMENTATION-PAYER-PROOF-PP1.md`, PP-D4): the
//! released line uses [`prove_direct`] for ordinary (legacy) encrypted inits
//! under `PAYER_PROOF_REQUIRED`; there the caller's refusal codes are
//! `PAYER_PROOF_REFUSED` / `PAYER_PROOF_CHECK_FAILED`
//! (`payer_proof_gate.rs`). The reads go through [`PayerProofSource`] (the
//! two read methods of G-22's `CertifiedAdmission`, with their signatures);
//! the logic, constants, text, bounds and cache are G-22's, unchanged.

use ethers::types::Address;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;
use tiny_keccak::{Hasher, Keccak};
use tokio::time::Instant;

/// PP1 (PP-D4): the two chain reads a payer proof may need, with the
/// signatures of G-22's `CertifiedAdmission` methods of the same names
/// (there `CertifiedAdmission: PayerProofSource` after the merge). The
/// production implementation is `CheckpointManager`'s (its bounded reader).
#[async_trait::async_trait]
pub trait PayerProofSource: Send + Sync {
    /// D24 (b) signer (2): the marketplace's `isDelegateAuthorized(depositor,
    /// delegate)` (selector `0xed45975d`). `Err`: the read failed.
    async fn is_delegate_authorized(
        &self,
        depositor: ethers::types::Address,
        delegate: ethers::types::Address,
    ) -> Result<bool, String>;
    /// D24 (b) signer (3): `account.isValidSignature(hash, signature)`
    /// (ERC-1271, selector `0x1626ba7e`) made with `gas_cap` on the call; an
    /// account with no code answers `NoCode`. `Err`: the read failed.
    async fn is_valid_signature(
        &self,
        account: ethers::types::Address,
        hash: [u8; 32],
        signature: &[u8],
        gas_cap: u64,
    ) -> Result<Erc1271Answer, String>;
}

/// Hex on the wire (D25 (a)): with or without `0x`/`0X`, either case.
/// (G-22 `crypto/certified_init.rs`, copied: that module is G-22-only.)
fn wire_hex(text: &str) -> Option<Vec<u8>> {
    let digits = text
        .strip_prefix("0x")
        .or_else(|| text.strip_prefix("0X"))
        .unwrap_or(text);
    hex::decode(digits).ok()
}

/// D24 (b): the decoded `payerProof` may be at most this long.
pub const PAYER_PROOF_MAX_BYTES: usize = 4096;
/// ERC-1271's magic value (`isValidSignature(bytes32,bytes)`'s selector).
pub const ERC1271_MAGIC: [u8; 4] = [0x16, 0x26, 0xba, 0x7e];
/// D24 (b): the gas cap on the ERC-1271 call.
pub const ERC1271_GAS_CAP: u64 = 300_000;
/// D24 (b): a fixed junk signature an honest account must refuse.
pub const JUNK_SIGNATURE: [u8; 65] = [0x01; 65];
/// D24 (b): proof reads per job per minute.
pub const PROOF_READS_PER_JOB: u32 = 6;
/// D24 (b): proof reads per minute across the host.
pub const PROOF_READS_PER_MINUTE: u32 = 60;
/// D24 (b): how long a verdict that needed a read is reused.
pub const PROOF_YES_TTL: Duration = Duration::from_secs(30);
pub const PROOF_NO_TTL: Duration = Duration::from_secs(5);
/// The wrapper's own limit on one proof read through the seam (the
/// manager's bounded reader gives each try 4 s and one retry after 0.5 s,
/// so this is above what it can take; a double that hangs meets it).
pub const PROOF_READ_LIMIT: Duration = Duration::from_secs(10);
/// D24 (c): `sessionAuth` decodes to 65 bytes (`0x` + 130 hex, or any hex form
/// D25 (a) allows).
pub const SESSION_AUTH_BYTES: usize = 65;

/// What the seam's `isValidSignature` call came back with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Erc1271Answer {
    /// The account has no code: not a smart account, so not valid.
    NoCode,
    /// The call REVERTED (a JSON-RPC error response that is a revert; see
    /// `checkpoint_manager::is_revert_response`): an answer, and not a yes.
    /// On the real signature it is a cacheable no; on the junk one it passes.
    Reverted,
    /// The call's return data (only its first 32 bytes are judged).
    Returned(Vec<u8>),
}

/// The six-line payer text (D24 (b)): lines joined by one `\n`, no `\r`, no
/// trailing `\n`; the marketplace and the key `0x` + 40 lowercase hex; the
/// job in decimal (no leading zeros, as `u64` prints it).
pub fn payer_text(chain: u64, marketplace: Address, job: u64, owner: &str) -> String {
    [
        "Fabstir payer proof v1".to_string(),
        "I allow this key to use this job.".to_string(),
        format!("chain: {chain}"),
        format!("marketplace: 0x{}", hex::encode(marketplace.as_bytes())),
        format!("job: {job}"),
        format!("key: {}", owner.to_ascii_lowercase()),
    ]
    .join("\n")
}

/// EIP-191 (`personal_sign`): keccak256("\x19Ethereum Signed Message:\n" ‖
/// the text's byte length in decimal ‖ the text).
pub fn eip191_hash(text: &str) -> [u8; 32] {
    let mut keccak = Keccak::v256();
    keccak.update(b"\x19Ethereum Signed Message:\n");
    keccak.update(text.len().to_string().as_bytes());
    keccak.update(text.as_bytes());
    let mut out = [0u8; 32];
    keccak.finalize(&mut out);
    out
}

/// Only the first 32 bytes of an ERC-1271 answer are read: the magic value
/// left-aligned in that word, the rest zero.
pub fn erc1271_says_yes(answer: &Erc1271Answer) -> bool {
    match answer {
        Erc1271Answer::NoCode | Erc1271Answer::Reverted => false,
        Erc1271Answer::Returned(raw) => raw
            .get(..32)
            .is_some_and(|word| word[..4] == ERC1271_MAGIC && word[4..].iter().all(|b| *b == 0)),
    }
}

/// The signer of a 65-byte signature with v = 27 or 28 over `hash`.
fn recovered_signer(signature: &[u8], hash: &[u8; 32]) -> Option<Address> {
    if signature.len() != 65 || !matches!(signature[64], 27 | 28) {
        return None;
    }
    let key = crate::crypto::recover_public_key(signature, hash).ok()?;
    crate::crypto::address_of_key(&key).parse().ok()
}

type CacheKey = (u64, String, [u8; 32]);

/// D24 (b): the proof reads' own bound and cache, apart from admission's.
#[derive(Debug)]
pub struct ProofGate {
    verdicts: HashMap<CacheKey, (Instant, bool)>,
    per_job: HashMap<u64, (Instant, u32)>,
    host: (Instant, u32),
    /// [`PROOF_READ_LIMIT`]; a field so a test may shorten it.
    pub read_limit: Duration,
}

impl ProofGate {
    pub fn new() -> Self {
        Self {
            verdicts: HashMap::new(),
            per_job: HashMap::new(),
            host: (Instant::now(), 0),
            read_limit: PROOF_READ_LIMIT,
        }
    }

    fn cached(&mut self, key: &CacheKey, now: Instant) -> Option<bool> {
        let (at, yes) = *self.verdicts.get(key)?;
        let ttl = if yes { PROOF_YES_TTL } else { PROOF_NO_TTL };
        if now.saturating_duration_since(at) < ttl {
            Some(yes)
        } else {
            self.verdicts.remove(key);
            None
        }
    }

    fn note(&mut self, key: CacheKey, yes: bool, now: Instant) {
        self.verdicts.retain(|_, (at, yes)| {
            let ttl = if *yes { PROOF_YES_TTL } else { PROOF_NO_TTL };
            now.saturating_duration_since(*at) < ttl
        });
        self.verdicts.insert(key, (now, yes));
    }

    /// Take one read for `job` at `now`: `false` (nothing charged) when the
    /// job's six or the host's sixty this minute are spent.
    fn take_read(&mut self, job: u64, now: Instant) -> bool {
        let minute = Duration::from_secs(60);
        if now.saturating_duration_since(self.host.0) >= minute {
            self.host = (now, 0);
        }
        self.per_job
            .retain(|_, (start, _)| now.saturating_duration_since(*start) < minute);
        let job_reads = self.per_job.get(&job).map_or(0, |(_, n)| *n);
        if job_reads >= PROOF_READS_PER_JOB || self.host.1 >= PROOF_READS_PER_MINUTE {
            return false;
        }
        self.host.1 += 1;
        self.per_job.entry(job).or_insert((now, 0)).1 += 1;
        true
    }

    /// The proof reads charged this minute across the host (tests).
    pub fn reads_this_minute(&self) -> u32 {
        self.host.1
    }
}

impl Default for ProofGate {
    fn default() -> Self {
        Self::new()
    }
}

fn lock(gate: &Mutex<ProofGate>) -> std::sync::MutexGuard<'_, ProofGate> {
    gate.lock().unwrap_or_else(|e| e.into_inner())
}

/// One proof read: charged to the bound first (spent → refused, no read),
/// then the seam's call under the wrapper's limit (an overrun or an error is
/// an RPC failure). `Err` = the kind for the debug line.
async fn read<T, F>(gate: &Mutex<ProofGate>, job: u64, call: F) -> Result<T, &'static str>
where
    F: std::future::Future<Output = Result<T, String>>,
{
    let limit = {
        let mut g = lock(gate);
        if !g.take_read(job, Instant::now()) {
            return Err("proof read bound spent");
        }
        g.read_limit
    };
    match tokio::time::timeout(limit, call).await {
        Ok(Ok(answer)) => Ok(answer),
        Ok(Err(_)) => Err("proof read failed"),
        Err(_) => Err("proof read overran its limit"),
    }
}

/// A direct-paid job's proof, as the node checks it.
#[derive(Debug, Clone, Copy)]
pub struct DirectProof<'a> {
    pub chain: u64,
    pub marketplace: Address,
    pub job: u64,
    /// The owner address the node recovered from the init.
    pub owner: &'a str,
    pub depositor: Address,
    /// `data.payerProof` as sent.
    pub proof: Option<&'a str>,
}

/// D24 (b): a direct-paid job's `payerProof`. `Ok(())` = proven.
pub async fn prove_direct(
    gate: &Mutex<ProofGate>,
    source: &dyn PayerProofSource,
    p: DirectProof<'_>,
) -> Result<(), &'static str> {
    let proof = p.proof.ok_or("direct-paid job: no payerProof")?;
    // Every hex form D25 (a) allows (with or without 0x/0X, either case).
    let signature = wire_hex(proof).ok_or("direct-paid job: payerProof is not hex")?;
    if signature.is_empty() || signature.len() > PAYER_PROOF_MAX_BYTES {
        return Err("direct-paid job: payerProof length");
    }
    let hash = eip191_hash(&payer_text(p.chain, p.marketplace, p.job, p.owner));
    // (1) a key account: recovery, no read. Recovery always comes first.
    let signer = recovered_signer(&signature, &hash);
    if signer == Some(p.depositor) {
        return Ok(());
    }
    let key: CacheKey = (
        p.job,
        p.owner.to_ascii_lowercase(),
        Sha256::digest(&signature).into(),
    );
    if let Some(yes) = lock(gate).cached(&key, Instant::now()) {
        return if yes {
            Ok(())
        } else {
            Err("direct-paid job: proof refused (cached)")
        };
    }
    let yes = reads(gate, source, &p, signer, &hash, &signature).await?;
    lock(gate).note(key, yes, Instant::now());
    if yes {
        Ok(())
    } else {
        Err("direct-paid job: proof refused")
    }
}

/// Signers (2) and (3), through the seam. `Ok(verdict)` may be cached;
/// `Err` (RPC failure, overrun, bound) never is.
async fn reads(
    gate: &Mutex<ProofGate>,
    source: &dyn PayerProofSource,
    p: &DirectProof<'_>,
    signer: Option<Address>,
    hash: &[u8; 32],
    signature: &[u8],
) -> Result<bool, &'static str> {
    if let Some(delegate) = signer {
        let authorised = read(
            gate,
            p.job,
            source.is_delegate_authorized(p.depositor, delegate),
        )
        .await?;
        if authorised {
            return Ok(true);
        }
    }
    let answer = read(
        gate,
        p.job,
        source.is_valid_signature(p.depositor, *hash, signature, ERC1271_GAS_CAP),
    )
    .await?;
    if !erc1271_says_yes(&answer) {
        return Ok(false);
    }
    let junk = read(
        gate,
        p.job,
        source.is_valid_signature(p.depositor, *hash, &JUNK_SIGNATURE, ERC1271_GAS_CAP),
    )
    .await?;
    Ok(!erc1271_says_yes(&junk))
}

/// D24 (c): a card job's `sessionAuth` (65 bytes in any wire hex form): the payment
/// service's `fc1-session-auth-v1` signature for this job and the owner the
/// node recovered, by one of `backend_addresses`. The HTTP grant store is
/// never consulted. `Ok(())` = proven.
pub fn prove_card(
    job: u64,
    owner: &str,
    session_auth: Option<&str>,
    backend_addresses: &[String],
) -> Result<(), &'static str> {
    if backend_addresses.is_empty() {
        return Err("card job: no payment-service address on this host");
    }
    let text = session_auth.ok_or("card job: no sessionAuth")?;
    // Every hex form D25 (a) allows; 65 bytes once decoded.
    let signature = wire_hex(text)
        .filter(|sig| sig.len() == SESSION_AUTH_BYTES)
        .ok_or("card job: sessionAuth form")?;
    let signer = crate::api::session_auth::verify_session_auth(job, owner, &signature)
        .map_err(|_| "card job: sessionAuth does not recover")?;
    if backend_addresses
        .iter()
        .any(|a| a.eq_ignore_ascii_case(&signer))
    {
        Ok(())
    } else {
        Err("card job: sessionAuth not by the payment service")
    }
}
