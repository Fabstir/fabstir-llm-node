// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! Plan HA2 (`docs/development/IMPLEMENTATION-HOST-ACCESS-RULE.md`, section
//! "HA2"): the host enforces its own access rule. Pure rules, no I/O.
//!
//! A host states in its own NodeRegistry metadata who may use it:
//!
//! ```json
//! "access": { "mode": "private", "accounts": ["0x...", "0x..."] }
//! ```
//!
//! The fiat service applies that rule to card users before it funds a
//! session (HA1, `services/fiat-service/src/lib/host-access.ts`). This module
//! parses the rule EXACTLY as the fiat service does, so that the two can not
//! disagree about the same entry, and decides at a session's opening read:
//!
//! - D1: the session must name this host (every host);
//! - D2: on a private host the session's depositor must be listed; a
//!   configured vault passes, because the fiat service applied the rule to the
//!   user before it funded the session, and D1 has shown it was funded for
//!   THIS host.

use std::time::{Duration, Instant};

use ethers::abi::{ParamType, Token};
use ethers::types::Address;

/// How long a rule read from the registry is used without reading again (D5).
pub const RULE_FRESH_FOR: Duration = Duration::from_secs(30);

/// How long the last good rule is still used when a refresh fails (D5, 0.3).
/// Past this, or with no good answer ever, the rule is unknown.
pub const RULE_STALE_MAX: Duration = Duration::from_secs(600);

/// After a FAILED read, how long the node answers from what it holds
/// without reading again (review M1): a queue of first turns during a
/// registry outage then costs one read, not one each.
pub const RULE_RETRY_AFTER: Duration = Duration::from_secs(5);

/// The metadata key that holds the rule (the fiat service's `HOST_ACCESS_KEY`).
pub const HOST_ACCESS_KEY: &str = "access";

/// A host's access rule as its registry metadata states it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostRule {
    /// No `access` key, or metadata that is not a JSON object: anyone.
    NoRule,
    /// `"mode": "public"`: anyone.
    Public,
    /// `"mode": "private"`: the listed accounts, lower-cased.
    Private(Vec<String>),
    /// A rule is present but is not one of the two shapes: NOBODY (fail
    /// closed), listed accounts included.
    Unreadable,
}

impl HostRule {
    /// Does this rule restrict who may use the host?
    pub fn is_private(&self) -> bool {
        matches!(self, HostRule::Private(_) | HostRule::Unreadable)
    }

    /// Does the rule admit `account`? Letter case is ignored.
    pub fn admits(&self, account: &Address) -> bool {
        match self {
            HostRule::NoRule | HostRule::Public => true,
            HostRule::Unreadable => false,
            HostRule::Private(accounts) => {
                let wanted = format!("{:#x}", account);
                accounts.iter().any(|listed| *listed == wanted)
            }
        }
    }

    /// One line for the log.
    pub fn describe(&self) -> String {
        match self {
            HostRule::NoRule => "no access rule (public)".to_string(),
            HostRule::Public => "public".to_string(),
            HostRule::Private(accounts) => {
                format!("private, {} account(s) listed", accounts.len())
            }
            HostRule::Unreadable => {
                "private but UNREADABLE: it admits nobody (fix the registry entry)".to_string()
            }
        }
    }
}

/// `^0x[0-9a-fA-F]{40}$`, as the fiat service's `ADDRESS`.
fn is_address_text(text: &str) -> bool {
    text.len() == 42
        && text.starts_with("0x")
        && text[2..].chars().all(|c| c.is_ascii_hexdigit())
}

/// The rule in a host's registry `metadata`, parsed as the fiat service's
/// `decideHostAccess` parses it.
///
/// One place differs by necessity: `serde_json` refuses some texts that
/// `JSON.parse` accepts (a number such as `1e400`, a lone surrogate, nesting
/// deeper than 128). On those the fiat service would read a rule where this
/// parser reads none, and "none" admits everyone. So a text this parser can
/// not read but that names the rule's key, or holds a `\u` escape (with
/// which the key can be written without its letters), is an UNREADABLE rule
/// (nobody), never "no rule". The cost is the other way round and stated
/// (both fail closed, wallet sessions only; card sessions pass by the vault):
/// a text `JSON.parse` also refuses (a leading byte order mark) but that
/// names the key, and a text serde refuses that holds a `\u` escape but no
/// rule at all (`{"note":"\ud800"}`), are unreadable here and "no rule" in
/// the fiat service.
pub fn parse_rule(metadata: &str) -> HostRule {
    let parsed: serde_json::Value = match serde_json::from_str(metadata) {
        Ok(value) => value,
        Err(_) => {
            return if metadata.contains(&format!("\"{}\"", HOST_ACCESS_KEY))
                || metadata.contains("\\u")
            {
                HostRule::Unreadable
            } else {
                HostRule::NoRule
            };
        }
    };
    let Some(object) = parsed.as_object() else {
        return HostRule::NoRule;
    };
    let Some(access) = object.get(HOST_ACCESS_KEY) else {
        return HostRule::NoRule;
    };
    let Some(access) = access.as_object() else {
        return HostRule::Unreadable;
    };
    match access.get("mode").and_then(|mode| mode.as_str()) {
        Some("public") => return HostRule::Public,
        Some("private") => {}
        _ => return HostRule::Unreadable,
    }
    let Some(accounts) = access.get("accounts").and_then(|list| list.as_array()) else {
        return HostRule::Unreadable;
    };
    let mut listed = Vec::with_capacity(accounts.len());
    for entry in accounts {
        match entry.as_str() {
            Some(text) if is_address_text(text) => listed.push(text.to_ascii_lowercase()),
            _ => return HostRule::Unreadable,
        }
    }
    HostRule::Private(listed)
}

/// The `metadata` string of a raw `getNodeFullInfo(address)` return:
/// `(address, uint256, bool, string metadata, string apiUrl, bytes32[],
/// uint256, uint256)`, the fourth value, as the fiat service reads it.
pub fn metadata_from_node_full_info(raw: &[u8]) -> Result<String, String> {
    let types = [
        ParamType::Address,
        ParamType::Uint(256),
        ParamType::Bool,
        ParamType::String,
        ParamType::String,
        ParamType::Array(Box::new(ParamType::FixedBytes(32))),
        ParamType::Uint(256),
        ParamType::Uint(256),
    ];
    let mut values = ethers::abi::decode(&types, raw)
        .map_err(|e| format!("getNodeFullInfo return not decodable: {}", e))?;
    match values.swap_remove(3) {
        Token::String(metadata) => Ok(metadata),
        other => Err(format!("getNodeFullInfo metadata is not a string: {:?}", other)),
    }
}

/// The call data of `getNodeFullInfo(host)`: the selector, then the host's
/// address in one word. The host is this node's OWN address: asked about any
/// other address the registry answers an empty entry, which reads as no rule.
pub fn node_full_info_call(host: Address) -> Vec<u8> {
    let mut call = node_full_info_selector().to_vec();
    call.extend_from_slice(&ethers::abi::encode(&[Token::Address(host)]));
    call
}

/// The 4-byte selector of `getNodeFullInfo(address)`.
pub fn node_full_info_selector() -> [u8; 4] {
    use tiny_keccak::{Hasher, Keccak};
    let mut keccak = Keccak::v256();
    let mut out = [0u8; 32];
    keccak.update(b"getNodeFullInfo(address)");
    keccak.finalize(&mut out);
    [out[0], out[1], out[2], out[3]]
}

/// What the opening read decides about who may use a session (D1, D2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Admission {
    Admit,
    /// D1: the session was opened for another host.
    WrongHost,
    /// D2: this host is private and does not admit the depositor.
    NotAdmitted,
    /// D5: the depositor is not a vault and the rule is unknown.
    RuleUnknown,
}

/// Is `depositor` one of the configured vaults (already lower-cased)?
pub fn is_vault(depositor: &Address, vaults: &[String]) -> bool {
    let depositor = format!("{:#x}", depositor);
    vaults.iter().any(|vault| vault.eq_ignore_ascii_case(&depositor))
}

/// The decision, in the plan's order: the host word first (so a vault
/// session opened for another host is never let past by the exemption),
/// then the vault exemption (which never needs the rule), then the rule.
/// `rule` is `None` when it could not be read.
pub fn admit_session(
    this_host: Address,
    session_host: Address,
    depositor: Address,
    vaults: &[String],
    rule: Option<&HostRule>,
) -> Admission {
    if session_host != this_host {
        return Admission::WrongHost;
    }
    if is_vault(&depositor, vaults) {
        return Admission::Admit;
    }
    match rule {
        None => Admission::RuleUnknown,
        Some(rule) if rule.admits(&depositor) => Admission::Admit,
        Some(_) => Admission::NotAdmitted,
    }
}

/// The rule as held between reads (D5).
#[derive(Debug, Clone)]
pub struct HeldRule {
    pub rule: HostRule,
    pub read_at: Instant,
}

/// Is the held rule fresh enough to use without reading?
pub fn held_is_fresh(held: Option<&HeldRule>, now: Instant, fresh_for: Duration) -> bool {
    held.is_some_and(|held| now.saturating_duration_since(held.read_at) < fresh_for)
}

/// What the holder keeps between reads (D5): the last good rule, and when a
/// read last failed (cleared by a good read).
#[derive(Debug, Clone, Default)]
pub struct RuleHolder {
    pub good: Option<HeldRule>,
    pub failed_at: Option<Instant>,
}

impl RuleHolder {
    /// The answer without a read, or `None` when a read is due: while the
    /// good rule is fresh, that rule; within `retry_after` of a failed read,
    /// what a failed read answers (the good rule up to `stale_max`, else
    /// unknown).
    pub fn answer_without_read(
        &self,
        now: Instant,
        fresh_for: Duration,
        retry_after: Duration,
        stale_max: Duration,
    ) -> Option<Option<HostRule>> {
        if held_is_fresh(self.good.as_ref(), now, fresh_for) {
            return Some(self.good.as_ref().map(|held| held.rule.clone()));
        }
        if self
            .failed_at
            .is_some_and(|at| now.saturating_duration_since(at) < retry_after)
        {
            return Some(rule_after_failed_read(self.good.as_ref(), now, stale_max));
        }
        None
    }
}

/// After a FAILED refresh: the last good rule if it is at most `stale_max`
/// old, else unknown.
pub fn rule_after_failed_read(
    held: Option<&HeldRule>,
    now: Instant,
    stale_max: Duration,
) -> Option<HostRule> {
    held.filter(|held| now.saturating_duration_since(held.read_at) <= stale_max)
        .map(|held| held.rule.clone())
}

/// The start-up warnings for this host's rule (D7). Empty when the host is
/// not private.
pub fn startup_warnings(
    rule: Option<&HostRule>,
    vaults_configured: bool,
    ltx: bool,
    training: bool,
    transcoder: bool,
) -> Vec<String> {
    let mut warnings = Vec::new();
    let Some(rule) = rule else {
        warnings.push(
            "[HA2] this host's access rule could not be read at start-up; new wallet-paid sessions are refused until it is"
                .to_string(),
        );
        return warnings;
    };
    if !rule.is_private() {
        return warnings;
    }
    if !vaults_configured {
        warnings.push(
            "[HA2] this host is PRIVATE and FIAT_VAULT_ADDRESSES is not set: card sessions will be refused HOST_PRIVATE after they were funded, and job-less work (REST inference, frames before a session) is not refused"
                .to_string(),
        );
    }
    for (on, what) in [
        (ltx, "video generation (COMFY_URL or RELIGHT_URL)"),
        (training, "training (TRAIN_ENABLED)"),
        (transcoder, "transcoding (TRANSCODER_ENDPOINT)"),
    ] {
        if on {
            warnings.push(format!(
                "[HA2] this host is PRIVATE but {} is enabled: its own accept gate does not apply the host's access rule",
                what
            ));
        }
    }
    warnings
}
