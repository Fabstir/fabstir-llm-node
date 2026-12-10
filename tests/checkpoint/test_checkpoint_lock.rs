// Copyright (c) 2025 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! Lock contention regression tests for CheckpointPublisher

use async_trait::async_trait;
use fabstir_llm_node::checkpoint::{CheckpointMessage, CheckpointPublisher};
use super::test_no_plaintext_deltas::k;
use fabstir_llm_node::storage::s5_client::{MockS5Backend, S5Entry, S5ListResult, StorageError};
use fabstir_llm_node::storage::S5Storage;
use k256::ecdsa::SigningKey;
use rand::rngs::OsRng;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::time::{timeout, Duration};

/// Mock S5 backend that adds a 2-second delay to every put() call.
struct SlowMockS5(MockS5Backend);

impl SlowMockS5 {
    fn new() -> Self {
        Self(MockS5Backend::new())
    }
}

#[async_trait]
impl S5Storage for SlowMockS5 {
    async fn put(&self, path: &str, data: Vec<u8>) -> Result<String, StorageError> {
        tokio::time::sleep(Duration::from_secs(2)).await;
        self.0.put(path, data).await
    }
    async fn put_with_metadata(
        &self,
        path: &str,
        data: Vec<u8>,
        _meta: HashMap<String, String>,
    ) -> Result<String, StorageError> {
        self.put(path, data).await
    }
    async fn get(&self, path: &str) -> Result<Vec<u8>, StorageError> {
        self.0.get(path).await
    }
    async fn get_metadata(&self, path: &str) -> Result<HashMap<String, String>, StorageError> {
        self.0.get_metadata(path).await
    }
    async fn get_by_cid(&self, cid: &str) -> Result<Vec<u8>, StorageError> {
        self.0.get_by_cid(cid).await
    }
    async fn list(&self, path: &str) -> Result<Vec<S5Entry>, StorageError> {
        self.0.list(path).await
    }
    async fn list_with_options(
        &self,
        path: &str,
        limit: Option<usize>,
        cursor: Option<String>,
    ) -> Result<S5ListResult, StorageError> {
        self.0.list_with_options(path, limit, cursor).await
    }
    async fn delete(&self, path: &str) -> Result<(), StorageError> {
        self.0.delete(path).await
    }
    async fn exists(&self, path: &str) -> Result<bool, StorageError> {
        self.0.exists(path).await
    }
    fn clone(&self) -> Box<dyn S5Storage> {
        Box::new(SlowMockS5(MockS5Backend::new()))
    }
}

/// NP1.1: only a session with a recovery key buffers and uploads, so each test sets one.
const RECOVERY_PUBKEY: &str =
    "0x02c6047f9441ed7d6d3045406e95c07cd85c778e4b8cef3ca7abac09b95c709ee5";

fn generate_test_private_key() -> [u8; 32] {
    SigningKey::random(&mut OsRng).to_bytes().into()
}

/// Failed S5 uploads must not corrupt the checkpoint index.
#[tokio::test]
async fn test_failed_upload_does_not_write_index_entry() {
    let publisher = CheckpointPublisher::new("0xfail_test".to_string());
    let key = generate_test_private_key();

    // Quota of 0 causes every put() to fail permanently (survives retries)
    let mock = MockS5Backend::new();
    mock.set_quota_limit(0).await;

    publisher
        .set_recovery_public_key(&k("9201"), RECOVERY_PUBKEY.to_string())
        .await;
    publisher
        .buffer_message(
            &k("9201"),
            CheckpointMessage::new_user("test".to_string(), 100),
        )
        .await;
    publisher
        .buffer_message(
            &k("9201"),
            CheckpointMessage::new_assistant("reply".to_string(), 200, false),
        )
        .await;

    let result = publisher
        .publish_checkpoint(&k("9201"), 9201, [1u8; 32], 0, 200, &key, &mock)
        .await;
    assert!(result.is_err(), "publish should fail with S5 error");

    let state = publisher.get_session_state(&k("9201")).await.unwrap();
    // Buffer cleared and index incremented (lock phase 1 ran), but no index entry.
    // SI1 (SI-D6): the buffer is the owner's (by key), the counter and index the job's.
    assert!(state.message_buffer.is_empty(), "buffer should be cleared");
    let job = publisher.get_job_state(9201).await.expect("the job's counter state");
    assert_eq!(
        job.checkpoint_index, 1,
        "checkpoint_index should be incremented"
    );
    assert!(
        job
            .index
            .as_ref()
            .map_or(true, |idx| idx.checkpoints.is_empty()),
        "index must have no entries after failed upload"
    );
}

/// Regression test: set_recovery_public_key must NOT be blocked by a concurrent
/// publish_checkpoint waiting on slow S5 uploads.
///
/// Buggy code (lock held during upload): FAILS with timeout.
/// Fixed code (lock released before upload): PASSES.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_set_recovery_key_not_blocked_by_publish() {
    let publisher = Arc::new(CheckpointPublisher::new("0xlock_test_host".to_string()));

    // Buffer messages so publish_checkpoint has work to do
    publisher
        .set_recovery_public_key(&k("9202"), RECOVERY_PUBKEY.to_string())
        .await;
    publisher
        .buffer_message(
            &k("9202"),
            CheckpointMessage::new_user("hello".to_string(), 100),
        )
        .await;
    publisher
        .buffer_message(
            &k("9202"),
            CheckpointMessage::new_assistant("world".to_string(), 200, false),
        )
        .await;

    // Spawn publish_checkpoint — acquires write lock, then sleeps 2s per upload
    let pub_clone = Arc::clone(&publisher);
    let _handle = tokio::spawn(async move {
        let slow_s5 = SlowMockS5::new();
        let key = generate_test_private_key();
        let _ = pub_clone
            .publish_checkpoint(&k("9202"), 9202, [0u8; 32], 0, 200, &key, &slow_s5)
            .await;
    });

    // Give publish_checkpoint time to acquire the lock
    tokio::time::sleep(Duration::from_millis(100)).await;

    // If lock is NOT held during uploads, this completes in <1ms.
    // If lock IS held, this blocks ~4s and times out (test FAILS).
    let result = timeout(
        Duration::from_secs(1),
        publisher.set_recovery_public_key(&k("9202"), "04abcdef1234".to_string()),
    )
    .await;

    assert!(
        result.is_ok(),
        "set_recovery_public_key blocked >1s — lock contention bug still present"
    );
}

/// Messages buffered AFTER lock phase 1 (during the unlocked upload window)
/// must not be lost — they belong to the NEXT checkpoint, not the current one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_buffer_message_during_upload_not_lost() {
    let publisher = Arc::new(CheckpointPublisher::new("0xbuf_test".to_string()));

    publisher
        .set_recovery_public_key(&k("9203"), RECOVERY_PUBKEY.to_string())
        .await;
    publisher
        .buffer_message(
            &k("9203"),
            CheckpointMessage::new_user("first".to_string(), 100),
        )
        .await;
    publisher
        .buffer_message(
            &k("9203"),
            CheckpointMessage::new_assistant("reply".to_string(), 200, false),
        )
        .await;

    // Spawn slow publish — lock phase 1 clears buffer, then uploads take ~4s
    let pub_clone = Arc::clone(&publisher);
    let handle = tokio::spawn(async move {
        let slow_s5 = SlowMockS5::new();
        let key = generate_test_private_key();
        pub_clone
            .publish_checkpoint(&k("9203"), 9203, [0u8; 32], 0, 200, &key, &slow_s5)
            .await
    });

    // Wait for lock phase 1 to complete (buffer cleared, lock released)
    tokio::time::sleep(Duration::from_millis(100)).await;

    // Buffer a new message while S5 upload is in progress (lock is free)
    publisher
        .buffer_message(
            &k("9203"),
            CheckpointMessage::new_user("second message".to_string(), 300),
        )
        .await;

    // Wait for publish to finish
    let _ = handle.await;

    // The new message must survive — it was added after clear_buffer ran
    let state = publisher.get_session_state(&k("9203")).await.unwrap();
    assert_eq!(
        state.message_buffer.len(),
        1,
        "new message should be in buffer"
    );
    assert_eq!(state.message_buffer[0].content, "second message");
}

/// SI1 (review L3): a job's settlement during a publish of that job waits for
/// the publish to end. Removed at once, the publish's second phase found no
/// index state and uploaded an index holding only its own entry over the job's.
#[tokio::test]
async fn si1_a_removal_during_a_publish_waits_for_it_to_end() {
    let publisher = Arc::new(CheckpointPublisher::new("0xhostdefer".to_string()));
    let key = generate_test_private_key();
    publisher
        .set_recovery_public_key(&k("9204"), RECOVERY_PUBKEY.to_string())
        .await;
    publisher
        .buffer_message(&k("9204"), CheckpointMessage::new_user("q".to_string(), 1))
        .await;
    let slow_s5 = SlowMockS5::new();
    let p = publisher.clone();
    let publish = tokio::spawn(async move {
        p.publish_checkpoint(&k("9204"), 9204, [4u8; 32], 0, 100, &key, &slow_s5)
            .await
    });
    tokio::time::sleep(Duration::from_millis(300)).await;
    publisher.remove_job(9204).await;
    assert!(
        publisher.get_job_state(9204).await.is_some(),
        "the job's index state must stay while its publish runs"
    );
    assert!(publisher.get_session_state(&k("9204")).await.is_some());
    publish.await.unwrap().expect("the publish completes");
    // the deferred removal runs when the publish ends
    for _ in 0..50 {
        if publisher.get_job_state(9204).await.is_none() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(publisher.get_job_state(9204).await.is_none(), "removed once the publish ended");
    assert!(publisher.get_session_state(&k("9204")).await.is_none());
    // and a removal with nothing in flight is at once
    publisher
        .set_recovery_public_key(&k("9205"), RECOVERY_PUBKEY.to_string())
        .await;
    publisher.remove_job(9205).await;
    assert!(publisher.get_session_state(&k("9205")).await.is_none());
}
