// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! The rule as the host wrote it (plan HA2 D2, D5, D7), parsed as the fiat
//! service parses it. Each test names the mutation that turns it red.

use std::str::FromStr;
use std::time::{Duration, Instant};

use ethers::abi::Token;
use ethers::types::{Address, U256};
use fabstir_llm_node::contracts::host_access::{
    admit_session, held_is_fresh, metadata_from_node_full_info, node_full_info_call,
    node_full_info_selector, parse_rule, rule_after_failed_read, startup_warnings, Admission,
    HeldRule, HostRule, RuleHolder, RULE_FRESH_FOR, RULE_RETRY_AFTER, RULE_STALE_MAX,
};
use serde_json::Value;

const CASES: &str = include_str!("../fixtures/ha2/host-access-cases.json");
/// The workstation's raw `getNodeFullInfo` answer, read from Base Sepolia on
/// 10 December 2026 (after its list was set, tx 0xf72b13c5...062b).
const WORKSTATION: &str = include_str!("../fixtures/ha2/workstation-node-full-info.hex");

fn addr(text: &str) -> Address {
    Address::from_str(text).expect("an address")
}

/// What the fiat service's `decideHostAccess` answers, in its own words.
fn decide(metadata: &str, account: &str) -> &'static str {
    let rule = parse_rule(metadata);
    match (&rule, rule.admits(&addr(account))) {
        (HostRule::NoRule, true) => "none",
        (HostRule::Public, true) => "public",
        (HostRule::Private(_), true) => "listed",
        (HostRule::Private(_), false) => "not-listed",
        (HostRule::Unreadable, false) => "unreadable",
        (other, admits) => panic!("impossible: {other:?} admits={admits}"),
    }
}

/// Every case of the fiat service's suite, and the serde divergence.
/// Mutations: an unreadable rule admits everyone; `mode` compared without
/// case; the entry check loosened (no `0x` needed); the divergence branch
/// removed; the account compare made case-sensitive.
#[test]
fn ha2_rule_parses_as_the_fiat_service_parses_it() {
    let doc: Value = serde_json::from_str(CASES).expect("the case fixture is JSON");
    let cases = doc["cases"].as_array().expect("cases");
    assert!(cases.len() >= 30, "the fixture lost cases: {}", cases.len());
    let mut failures = Vec::new();
    for case in cases {
        let name = case["name"].as_str().unwrap();
        let got = decide(case["metadata"].as_str().unwrap(), case["account"].as_str().unwrap());
        let want = case["expect"].as_str().unwrap();
        if got != want {
            failures.push(format!("{name}: want {want}, got {got}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The fixture holds addresses with a-f in BOTH cases, so letter case can
/// matter (HA1's mutation run found a case test whose addresses had none).
#[test]
fn ha2_case_fixture_addresses_have_letters_in_both_cases() {
    assert!(CASES.contains("0xAbCdEf1111111111111111111111111111111111"));
    assert!(CASES.contains("0xabcdef1111111111111111111111111111111111"));
    assert!(CASES.contains("0xFEDCBA2222222222222222222222222222222222"));
}

/// The registry read against the workstation's REAL answer: the fourth value
/// is the metadata and its rule is private with the four accounts set on
/// 10 December. Mutation: the wrong field read (the URL: the host then reads
/// as having no rule, and everyone is admitted).
#[test]
fn ha2_workstation_entry_reads_as_private_with_its_four_accounts() {
    let raw = hex::decode(WORKSTATION.trim()).expect("hex");
    let metadata = metadata_from_node_full_info(&raw).expect("decodable");
    let rule = parse_rule(&metadata);
    let HostRule::Private(accounts) = &rule else {
        panic!("the workstation's rule must read as private, got {rule:?}");
    };
    assert_eq!(
        accounts,
        &vec![
            "0xf334da08f941856f410a2b2d3ba9d496f1a6a59c".to_string(),
            "0x1d423073782ffc84fe3b7dc1a68a1c0ad622999e".to_string(),
            "0x2a5aebc4c31e67480205c090defcaadb548e19ca".to_string(),
            "0xf3a15b584e8baf530063f97a82dd088bce0be659".to_string(),
        ]
    );
    // TEST_USER_2 is admitted; the team kits' shared payer is not.
    assert!(rule.admits(&addr("0xf3a15b584e8baf530063f97a82dd088bce0be659")));
    assert!(!rule.admits(&addr("0x90D9b6ae9975df6EAaFE41FCEa8615bA48E0833b")));
}

/// The call is the fiat service's: `getNodeFullInfo(address)`. Mutation: a
/// different signature hashed.
#[test]
fn ha2_registry_selector_is_get_node_full_info() {
    assert_eq!(node_full_info_selector(), [0xdf, 0x08, 0x09, 0x1f]);
}

/// The call asks about THIS host: the workstation's call data, as the capture
/// script sent it (`temp/ha2/fixture/read-node-full-info.mjs`). Mutation: the
/// address left out or another one asked about (the registry then answers an
/// empty entry: no rule, everyone admitted).
#[test]
fn ha2_registry_call_asks_about_this_host() {
    let call = node_full_info_call(addr(THIS));
    assert_eq!(
        hex::encode(&call),
        "df08091f0000000000000000000000004594f755f593b517bb3194f4dec20c48a3f04504"
    );
}

/// A return that is not the eight-value tuple is an error (fail closed: the
/// rule is then unknown), never "no rule".
#[test]
fn ha2_undecodable_registry_return_is_an_error() {
    assert!(metadata_from_node_full_info(&[]).is_err());
    assert!(metadata_from_node_full_info(&[0u8; 64]).is_err());
    // A well-formed answer with the URL in the fifth place: the fourth is read.
    let raw = ethers::abi::encode(&[
        Token::Address(Address::zero()),
        Token::Uint(U256::from(1)),
        Token::Bool(true),
        Token::String("{\"access\":{\"mode\":\"public\"}}".into()),
        Token::String("https://example.invalid".into()),
        Token::Array(vec![]),
        Token::Uint(U256::zero()),
        Token::Uint(U256::zero()),
    ]);
    assert_eq!(
        metadata_from_node_full_info(&raw).unwrap(),
        "{\"access\":{\"mode\":\"public\"}}"
    );
}

const THIS: &str = "0x4594f755f593b517bb3194f4dec20c48a3f04504";
const OTHER_HOST: &str = "0x048afa7126a3b684832886b78e7cc1dd4019557e";
const VAULT: &str = "0x8ba1f109551bd432803012645ac136ddd64dba72";
const LISTED: &str = "0xf3a15b584e8baf530063f97a82dd088bce0be659";
const STRANGER: &str = "0xdeadbeef33333333333333333333333333333333";

fn private_rule() -> HostRule {
    HostRule::Private(vec![LISTED.to_string()])
}

/// D1, D2 in the plan's order. Mutations: the host check removed; the vault
/// exemption removed; the vault exemption before the host check; an unknown
/// rule treated as no rule.
#[test]
fn ha2_admission_in_the_plans_order() {
    let vaults = vec![VAULT.to_string()];
    let rule = private_rule();
    let this = addr(THIS);
    // D1 first: a vault session opened for another host is NOT let past.
    assert_eq!(
        admit_session(this, addr(OTHER_HOST), addr(VAULT), &vaults, Some(&rule)),
        Admission::WrongHost
    );
    assert_eq!(
        admit_session(this, addr(OTHER_HOST), addr(LISTED), &vaults, Some(&HostRule::NoRule)),
        Admission::WrongHost
    );
    // The vault exemption needs no rule.
    assert_eq!(admit_session(this, this, addr(VAULT), &vaults, Some(&rule)), Admission::Admit);
    assert_eq!(admit_session(this, this, addr(VAULT), &vaults, None), Admission::Admit);
    // A wallet-paid session.
    assert_eq!(admit_session(this, this, addr(LISTED), &vaults, Some(&rule)), Admission::Admit);
    assert_eq!(
        admit_session(this, this, addr(STRANGER), &vaults, Some(&rule)),
        Admission::NotAdmitted
    );
    assert_eq!(
        admit_session(this, this, addr(STRANGER), &vaults, Some(&HostRule::Unreadable)),
        Admission::NotAdmitted
    );
    assert_eq!(admit_session(this, this, addr(STRANGER), &vaults, None), Admission::RuleUnknown);
    // No rule or a public one: as 8.75.1.
    assert_eq!(
        admit_session(this, this, addr(STRANGER), &vaults, Some(&HostRule::NoRule)),
        Admission::Admit
    );
    assert_eq!(
        admit_session(this, this, addr(STRANGER), &[], Some(&HostRule::Public)),
        Admission::Admit
    );
    // With no vault configured the vault's own address is just an account.
    assert_eq!(
        admit_session(this, this, addr(VAULT), &[], Some(&rule)),
        Admission::NotAdmitted
    );
}

/// The vault list is compared without regard to case (the server lower-cases
/// it; a checksummed entry must still match). Mutation: case-sensitive.
#[test]
fn ha2_vault_compare_ignores_case() {
    let vaults = vec!["0x8BA1F109551BD432803012645AC136DDD64DBA72".to_string()];
    let this = addr(THIS);
    assert_eq!(
        admit_session(this, this, addr(VAULT), &vaults, Some(&private_rule())),
        Admission::Admit
    );
}

/// D5: fresh for 30 s; after a failed read the last good rule for at most
/// 10 minutes, then unknown. Mutations: the stale reuse unbounded; a failed
/// read treated as "no rule"; the fresh window ignored.
#[test]
fn ha2_holder_policy() {
    assert_eq!(RULE_FRESH_FOR, Duration::from_secs(30));
    assert_eq!(RULE_STALE_MAX, Duration::from_secs(600));
    let read_at = Instant::now();
    let held = HeldRule {
        rule: private_rule(),
        read_at,
    };
    assert!(held_is_fresh(Some(&held), read_at + Duration::from_secs(29), RULE_FRESH_FOR));
    assert!(!held_is_fresh(Some(&held), read_at + Duration::from_secs(30), RULE_FRESH_FOR));
    assert!(!held_is_fresh(None, read_at, RULE_FRESH_FOR));
    assert_eq!(
        rule_after_failed_read(Some(&held), read_at + Duration::from_secs(600), RULE_STALE_MAX),
        Some(private_rule())
    );
    assert_eq!(
        rule_after_failed_read(Some(&held), read_at + Duration::from_secs(601), RULE_STALE_MAX),
        None
    );
    assert_eq!(rule_after_failed_read(None, read_at, RULE_STALE_MAX), None);
}

/// Review M1: after a failed read the holder answers without reading for
/// `RULE_RETRY_AFTER`, from the last good rule (within its 10 minutes) or
/// unknown. Mutations: the retry window ignored; a failed read answered as
/// "no rule".
#[test]
fn ha2_holder_answers_without_reading_just_after_a_failed_read() {
    assert_eq!(RULE_RETRY_AFTER, Duration::from_secs(5));
    let t0 = Instant::now();
    let good = HeldRule {
        rule: private_rule(),
        read_at: t0,
    };
    let holder = RuleHolder {
        good: Some(good.clone()),
        failed_at: Some(t0 + Duration::from_secs(40)),
    };
    let at = |s: u64| t0 + Duration::from_secs(s);
    // Fresh: the rule, whatever else.
    assert_eq!(
        holder.answer_without_read(at(10), RULE_FRESH_FOR, RULE_RETRY_AFTER, RULE_STALE_MAX),
        Some(Some(private_rule()))
    );
    // Stale, 2 s after a failed read: the reused rule, no read.
    assert_eq!(
        holder.answer_without_read(at(42), RULE_FRESH_FOR, RULE_RETRY_AFTER, RULE_STALE_MAX),
        Some(Some(private_rule()))
    );
    // 2 s after a failed read but the good rule is past its 10 minutes:
    // unknown, still no read (scoped check F1).
    let old = RuleHolder {
        good: Some(good.clone()),
        failed_at: Some(t0 + Duration::from_secs(601)),
    };
    assert_eq!(
        old.answer_without_read(at(603), RULE_FRESH_FOR, RULE_RETRY_AFTER, RULE_STALE_MAX),
        Some(None)
    );
    // Stale, 6 s after it: read.
    assert_eq!(
        holder.answer_without_read(at(46), RULE_FRESH_FOR, RULE_RETRY_AFTER, RULE_STALE_MAX),
        None
    );
    // Never a good read, just failed: unknown, no read.
    let never = RuleHolder {
        good: None,
        failed_at: Some(t0),
    };
    assert_eq!(
        never.answer_without_read(at(1), RULE_FRESH_FOR, RULE_RETRY_AFTER, RULE_STALE_MAX),
        Some(None)
    );
    assert_eq!(
        RuleHolder::default().answer_without_read(t0, RULE_FRESH_FOR, RULE_RETRY_AFTER, RULE_STALE_MAX),
        None
    );
}

/// D7: the start-up warnings. Mutations: the no-vault warning dropped; a
/// public host warned about.
#[test]
fn ha2_startup_warnings() {
    assert!(startup_warnings(Some(&HostRule::NoRule), false, true, true, true).is_empty());
    assert!(startup_warnings(Some(&HostRule::Public), false, true, true, true).is_empty());
    assert!(startup_warnings(Some(&private_rule()), true, false, false, false).is_empty());
    let no_vault = startup_warnings(Some(&private_rule()), false, false, false, false);
    assert_eq!(no_vault.len(), 1);
    assert!(no_vault[0].contains("FIAT_VAULT_ADDRESSES"));
    let all = startup_warnings(Some(&HostRule::Unreadable), true, true, true, true);
    assert_eq!(all.len(), 3, "{all:?}");
    assert!(all.iter().any(|w| w.contains("COMFY_URL")));
    assert!(all.iter().any(|w| w.contains("TRAIN_ENABLED")));
    assert!(all.iter().any(|w| w.contains("TRANSCODER_ENDPOINT")));
    let unknown = startup_warnings(None, true, false, false, false);
    assert_eq!(unknown.len(), 1);
    assert!(unknown[0].contains("could not be read"));
}
