// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! SI1.3 (SI-D6): the conversation backup is kept per state key, its public
//! name and index per job. Through the publisher's public API with a mock S5.

use fabstir_llm_node::api::session_scope::StateKey;
use fabstir_llm_node::checkpoint::{CheckpointIndex, CheckpointMessage, CheckpointPublisher};
use fabstir_llm_node::storage::s5_client::MockS5Backend;
use fabstir_llm_node::storage::S5Storage;

const ALICE: &str = "0x1111111111111111111111111111111111111111";
const MALLORY: &str = "0x9999999999999999999999999999999999999999";
const HOST: &str = "0xhostsi1";

fn recovery_pub(seed: u8) -> String {
    let secret = k256::SecretKey::from_slice(&[seed; 32]).unwrap();
    format!("0x{}", hex::encode(secret.public_key().to_sec1_bytes()))
}

fn user(text: &str) -> CheckpointMessage {
    CheckpointMessage::new_user(text.to_string(), 1)
}

#[tokio::test]
async fn a_second_key_on_the_same_job_cannot_change_the_owners_backup_key_or_see_its_buffer() {
    let publisher = CheckpointPublisher::new(HOST.into());
    let owner = StateKey::for_signer(1234, ALICE).unwrap();
    let stranger = StateKey::for_signer(1234, MALLORY).unwrap();
    publisher.set_recovery_public_key(&owner, recovery_pub(1)).await;
    publisher.buffer_message(&owner, user("owner's secret")).await;
    // the stranger's init with its own recovery key
    publisher.set_recovery_public_key(&stranger, recovery_pub(2)).await;
    assert_eq!(publisher.get_recovery_public_key(&owner).await, Some(recovery_pub(1)));
    let theirs = publisher.get_session_state(&stranger).await.unwrap();
    assert!(theirs.message_buffer.is_empty(), "the stranger sees the owner's buffer");
    let mine = publisher.get_session_state(&owner).await.unwrap();
    assert_eq!(mine.message_buffer.len(), 1);
}

#[tokio::test]
async fn a_publish_takes_the_trackers_keys_buffer_and_is_named_by_the_trackers_job() {
    let publisher = CheckpointPublisher::new(HOST.into());
    let s5 = MockS5Backend::new();
    let owner = StateKey::for_signer(1234, ALICE).unwrap();
    let stranger = StateKey::for_signer(1234, MALLORY).unwrap();
    publisher.set_recovery_public_key(&owner, recovery_pub(1)).await;
    publisher.set_recovery_public_key(&stranger, recovery_pub(2)).await;
    publisher.buffer_message(&owner, user("owner turn")).await;
    publisher.buffer_message(&stranger, user("stranger turn")).await;
    let cid = publisher
        .publish_checkpoint(&owner, 1234, [1u8; 32], 0, 100, &[7u8; 32], &s5)
        .await
        .unwrap();
    assert!(!cid.is_empty());
    // named by the job, in decimal: what the SDK fetches
    let index: CheckpointIndex =
        serde_json::from_slice(&s5.get(&CheckpointIndex::s5_path(HOST, "1234")).await.unwrap()).unwrap();
    assert_eq!(index.session_id, "1234");
    assert_eq!(index.checkpoints.len(), 1);
    assert!(s5.get(&format!("home/checkpoints/{HOST}/1234/delta_0.json")).await.is_ok());
    // the owner's buffer went into it, the stranger's did not
    assert!(publisher.get_session_state(&owner).await.unwrap().message_buffer.is_empty());
    assert_eq!(publisher.get_session_state(&stranger).await.unwrap().message_buffer.len(), 1);
}

#[tokio::test]
async fn one_key_publishing_under_two_jobs_keeps_each_jobs_index_its_own() {
    let publisher = CheckpointPublisher::new(HOST.into());
    let s5 = MockS5Backend::new();
    let key = StateKey::for_signer(1234, ALICE).unwrap();
    publisher.set_recovery_public_key(&key, recovery_pub(1)).await;
    publisher.buffer_message(&key, user("a")).await;
    publisher.publish_checkpoint(&key, 1234, [1u8; 32], 0, 100, &[7u8; 32], &s5).await.unwrap();
    publisher.buffer_message(&key, user("b")).await;
    publisher.publish_checkpoint(&key, 1235, [2u8; 32], 0, 100, &[7u8; 32], &s5).await.unwrap();
    publisher.buffer_message(&key, user("c")).await;
    publisher.publish_checkpoint(&key, 1234, [3u8; 32], 100, 200, &[7u8; 32], &s5).await.unwrap();
    let a: CheckpointIndex =
        serde_json::from_slice(&s5.get(&CheckpointIndex::s5_path(HOST, "1234")).await.unwrap()).unwrap();
    let b: CheckpointIndex =
        serde_json::from_slice(&s5.get(&CheckpointIndex::s5_path(HOST, "1235")).await.unwrap()).unwrap();
    assert_eq!(a.checkpoints.len(), 2, "job 1234's index holds its own two entries");
    assert_eq!(b.checkpoints.len(), 1, "job 1235's index holds its own one");
    assert_eq!(a.checkpoints[1].index, 1, "job 1234's counter is its own");
    assert_eq!(b.checkpoints[0].index, 0);
}

#[tokio::test]
async fn a_jobs_settlement_removes_every_key_of_that_job_and_no_other() {
    let publisher = CheckpointPublisher::new(HOST.into());
    let a = StateKey::for_signer(1234, ALICE).unwrap();
    let b = StateKey::for_signer(1234, MALLORY).unwrap();
    let other = StateKey::for_signer(1235, ALICE).unwrap();
    for k in [&a, &b, &other] {
        publisher.set_recovery_public_key(k, recovery_pub(1)).await;
    }
    publisher.remove_job(1234).await;
    assert!(publisher.get_session_state(&a).await.is_none());
    assert!(publisher.get_session_state(&b).await.is_none());
    assert!(publisher.get_session_state(&other).await.is_some(), "another job's state stays");
}
