// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! The wiring of plan HA2 D7, read as source: main.rs is not callable from a
//! test. Each test names the mutation that turns it red.

fn squeezed(text: &str) -> String {
    text.lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .flat_map(str::chars)
        .filter(|c| !c.is_whitespace())
        .collect()
}

fn main_rs() -> String {
    squeezed(include_str!("../../src/main.rs"))
}

fn manager() -> String {
    squeezed(include_str!("../../src/contracts/checkpoint_manager.rs"))
}

/// main.rs builds the manager with the ONE wiring function, which carries
/// the vault list. Mutations: main.rs back on `with_settled_sessions` alone;
/// `joined_to` not setting the vault list.
#[test]
fn ha2_main_wires_the_manager_with_joined_to() {
    let main = main_rs();
    assert!(
        main.contains("CheckpointManager::new(web3_client).await"),
        "anchor moved"
    );
    assert!(main.contains("checkpoint_manager.joined_to(&api_server)"));
    assert!(!main.contains(".with_settled_sessions(api_server.settled_sessions().clone())"));
    let manager = manager();
    let at = manager.find("pubfnjoined_to(").expect("joined_to exists");
    let body = &manager[at..at + 400];
    assert!(body.contains("with_settled_sessions(server.settled_sessions().clone())"), "{body}");
    assert!(body.contains("vault_addresses=server.fiat_vault_addresses().to_vec()"), "{body}");
}

/// The production registry read asks about this node's own address, at the
/// registry named by `CONTRACT_NODE_REGISTRY` (review M2). Mutations: another
/// address passed; another variable read.
#[test]
fn ha2_registry_read_asks_this_host_at_the_node_registry() {
    let manager = manager();
    let at = manager.find("asyncfnhost_metadata(&self)->Result<String>{letregistry").expect("the production read");
    let body = &manager[at..at + 600];
    assert!(body.contains("node_full_info_call(self.host_address)"), "{body}");
    assert!(manager.contains(
        "node_registry:std::env::var(\"CONTRACT_NODE_REGISTRY\").ok().and_then(|text|text.trim().parse::<Address>().ok()),"
    ));
}

/// The server reports a manager whose vault list is not its own. Mutation:
/// the check removed.
#[test]
fn ha2_server_checks_the_managers_vault_list() {
    let server = squeezed(include_str!("../../src/api/server.rs"));
    assert!(server.contains(
        "ifcheckpoint_manager.vault_addresses()!=self.fiat_vault_addresses.as_slice()"
    ));
}

/// The rule is read beside the session record, and the decision sits
/// before the record's own (so an ended session of another host is never
/// announced settled here). Mutation: the admission after `gate_decision`.
#[test]
fn ha2_admission_sits_before_the_records_own_decision() {
    let manager = manager();
    let gate = manager.find("pubasyncfndeposit_gate(").expect("gate");
    let admission = manager[gate..]
        .find("self.admission_refusal(job_id,&raw,rule.as_ref())")
        .expect("admission in the gate");
    let decision = manager[gate..]
        .find("matchdeposit_ledger::gate_decision(&record)")
        .expect("decision in the gate");
    assert!(admission < decision);
    assert!(manager[gate..].contains("tokio::join!(Self::read_session_bounded(&self.claims,job_id),self.host_rule())"));
}
