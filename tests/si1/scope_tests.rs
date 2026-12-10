// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! SI1.1: the pure key rules (`src/api/session_scope.rs`, SI-D1, D2, D8).

use fabstir_llm_node::api::session_scope::{
    encrypted_frame_job, job_of_key, label_for_init, limiter_key, log_label, unreferenced, SessionScope,
    StateKey,
};
use std::collections::HashMap;

const ALICE: &str = "0x1111111111111111111111111111111111111111";
const BOB: &str = "0x2222222222222222222222222222222222222222";
const MIXED: &str = "0xAbCdEf0123456789aBcDeF0123456789AbCdEf01";

#[test]
fn a_signer_key_is_the_job_and_the_lower_case_signer() {
    let k = StateKey::for_signer(1234, ALICE).unwrap();
    assert_eq!(k.as_str(), format!("1234@{ALICE}"));
    assert!(k.is_signer());
    let m = StateKey::for_signer(7, MIXED).unwrap();
    assert_eq!(m.as_str(), format!("7@{}", MIXED.to_ascii_lowercase()));
}

#[test]
fn a_signer_key_needs_a_well_formed_address() {
    for bad in ["", "0x", "1111111111111111111111111111111111111111", "0x123", "0xzz11111111111111111111111111111111111111", "0x11111111111111111111111111111111111111111", "conn-x"] {
        assert!(StateKey::for_signer(1, bad).is_none(), "{bad:?} made a signer key");
    }
}

#[test]
fn a_connection_key_has_the_job_or_nojob() {
    let k = StateKey::for_connection(Some(5), "abc-uuid");
    assert_eq!(k.as_str(), "5@conn-abc-uuid");
    assert!(!k.is_signer());
    let n = StateKey::for_connection(None, "abc-uuid");
    assert_eq!(n.as_str(), "nojob@conn-abc-uuid");
    assert_eq!(n.job(), None);
}

#[test]
fn two_signers_on_one_job_and_one_signer_on_two_jobs_get_different_keys() {
    let a = StateKey::for_signer(1234, ALICE).unwrap();
    let b = StateKey::for_signer(1234, BOB).unwrap();
    let a2 = StateKey::for_signer(1235, ALICE).unwrap();
    assert_ne!(a, b);
    assert_ne!(a, a2);
    assert_ne!(b, a2);
    // And a connection on the same job is a third, distinct key.
    assert_ne!(a, StateKey::for_connection(Some(1234), "c1"));
    assert_ne!(StateKey::for_connection(Some(1234), "c1"), StateKey::for_connection(Some(1234), "c2"));
}

#[test]
fn the_same_signer_on_the_same_job_always_gets_the_same_key() {
    // A reconnect, a second tab or a second device of the owner (SI-F8).
    assert_eq!(StateKey::for_signer(9, ALICE), StateKey::for_signer(9, ALICE));
    assert_eq!(StateKey::for_signer(9, MIXED), StateKey::for_signer(9, &MIXED.to_ascii_lowercase()));
}

#[test]
fn job_and_job_of_key_are_inverses() {
    for job in [0u64, 1, 77, 1234, u64::MAX] {
        let s = StateKey::for_signer(job, ALICE).unwrap();
        assert_eq!(s.job(), Some(job));
        assert_eq!(job_of_key(s.as_str()), Some(job));
        let c = StateKey::for_connection(Some(job), "uuid-1");
        assert_eq!(c.job(), Some(job));
        assert_eq!(job_of_key(c.as_str()), Some(job));
    }
    assert_eq!(job_of_key(StateKey::for_connection(None, "u").as_str()), None);
}

#[test]
fn job_of_key_refuses_anything_that_is_not_a_key() {
    for not_a_key in [
        "1234",
        "1234n",
        "77n",
        "chat-abc",
        "",
        "1234@",
        &format!("@{ALICE}"),
        "1234@0xABCDEF0123456789ABCDEF0123456789ABCDEF01",
        &format!("1234@{}", &ALICE[..41]),
        "1234@conn-",
        "1234@conn-a@b",
        "1234@someone",
        &format!("+1234@{ALICE}"),
        &format!("01234@{ALICE}"),
        &format!("-1@{ALICE}"),
        &format!("x@{ALICE}"),
        &format!("18446744073709551616@{ALICE}"),
    ] {
        assert_eq!(job_of_key(not_a_key), None, "{not_a_key:?} read as a key");
    }
}

#[test]
fn a_label_is_never_part_of_a_key() {
    // Whatever the wire calls the session, the keys are made from the job and
    // the owner only: two labels, the same verified owner, the same key.
    let label_a = "1234";
    let label_b = "victim-session";
    let k = StateKey::for_signer(5555, ALICE).unwrap();
    assert!(!k.as_str().contains(label_b));
    assert_eq!(k.as_str(), format!("5555@{ALICE}"));
    // A label that is another job's number does not become the key's job.
    assert_eq!(k.job(), Some(5555));
    assert_ne!(k.job(), label_a.parse::<u64>().ok());
}

#[test]
fn the_test_constructor_gives_the_two_forms_only() {
    assert_eq!(StateKey::for_test(Some(4), ALICE), StateKey::for_signer(4, ALICE).unwrap());
    assert_eq!(StateKey::for_test(Some(4), "s"), StateKey::for_connection(Some(4), "s"));
    assert_eq!(StateKey::for_test(None, ALICE), StateKey::for_connection(None, ALICE));
    assert_eq!(job_of_key(StateKey::for_test(Some(4), "s").as_str()), Some(4));
}

#[test]
fn limiter_counts_per_job_else_per_label() {
    assert_eq!(limiter_key(Some(1234), "1234"), "job:1234");
    assert_eq!(limiter_key(Some(1234), "renamed"), "job:1234");
    assert_eq!(limiter_key(None, "lbl"), "label:lbl");
    // a label cannot name a job's bucket
    assert_ne!(limiter_key(None, "job:1234"), limiter_key(Some(1234), "x"));
}

#[test]
fn an_init_with_no_session_id_takes_its_job_number_as_its_label() {
    assert_eq!(label_for_init(Some("abc"), Some(5)), Some("abc".to_string()));
    assert_eq!(label_for_init(None, Some(5)), Some("5".to_string()));
    assert_eq!(label_for_init(Some(""), Some(5)), Some("5".to_string()));
    assert_eq!(label_for_init(None, None), None);
    assert_eq!(label_for_init(Some(""), None), None);
}

#[test]
fn an_encrypted_frame_is_billed_to_the_connection_job_else_its_own_scope_never_the_label() {
    let scope = SessionScope { label: Some("1234".into()), key: StateKey::for_signer(5555, ALICE).unwrap() };
    assert_eq!(scope.job(), Some(5555));
    assert_eq!(encrypted_frame_job(Some(9), Some(&scope)), Some(9));
    assert_eq!(encrypted_frame_job(None, Some(&scope)), Some(5555));
    let jobless = SessionScope { label: Some("1234".into()), key: StateKey::for_connection(None, "c") };
    assert_eq!(encrypted_frame_job(None, Some(&jobless)), None);
    assert_eq!(encrypted_frame_job(None, None), None);
}

#[test]
fn a_sealed_connection_key_is_not_the_same_connections_plaintext_key() {
    let sealed = StateKey::for_sealed_connection(None, "c1");
    assert_ne!(sealed, StateKey::for_connection(None, "c1"));
    assert!(!sealed.is_signer());
    assert_eq!(sealed.job(), None);
    assert_eq!(job_of_key(StateKey::for_sealed_connection(Some(4), "c1").as_str()), Some(4));
}

#[test]
fn only_connection_keys_that_nothing_names_are_unreferenced() {
    let current = SessionScope { label: Some("b".into()), key: StateKey::for_connection(Some(5), "c") };
    let mut scopes = HashMap::new();
    let kept = StateKey::for_sealed_connection(None, "c");
    scopes.insert("a".to_string(), SessionScope { label: Some("a".into()), key: kept.clone() });
    let gone = StateKey::for_connection(Some(4), "c");
    let signer = StateKey::for_signer(4, ALICE).unwrap();
    let out = unreferenced(&[gone.clone(), kept, current.key.clone(), signer, gone.clone()], Some(&current), &scopes);
    assert_eq!(out, vec![gone], "only the connection key nothing names, once");
}

#[test]
fn a_log_names_the_job_never_the_key() {
    let k = StateKey::for_signer(77, ALICE).unwrap();
    assert_eq!(log_label(k.as_str()), "job 77");
    assert!(!log_label(k.as_str()).contains("0x"));
    assert_eq!(log_label("nojob@conn-x"), "a session with no job");
}
