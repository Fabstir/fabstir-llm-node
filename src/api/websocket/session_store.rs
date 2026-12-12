// Copyright (c) 2025 Fabstir
// SPDX-License-Identifier: BUSL-1.1
use super::persistence::{PersistenceConfig, SessionPersistence};
use super::session::{SessionConfig, SessionMetrics, WebSocketSession};
use crate::job_processor::Message;
use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::RwLock;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionStoreConfig {
    pub max_sessions: usize,
    pub cleanup_interval_seconds: u64,
    pub enable_metrics: bool,
    pub enable_persistence: bool,
}

impl Default for SessionStoreConfig {
    fn default() -> Self {
        Self {
            max_sessions: 1000,
            cleanup_interval_seconds: 300, // 5 minutes
            enable_metrics: true,
            enable_persistence: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoreMetrics {
    pub total_sessions: usize,
    pub active_sessions: usize,
    pub total_messages: usize,
    pub total_memory_bytes: usize,
}

/// What [`SessionStore::truncate_session_history_checked_with_images`] did.
pub struct HistoryCut {
    pub dropped: usize,
    /// The epoch and summary after the cut, `None` when somebody else had
    /// removed messages since the turn read them (as the checked cut).
    pub state: Option<(u64, Option<crate::api::history_compaction::HistorySummary>)>,
    /// The images of the message at `keep` that the new message carries
    /// over (also kept as the session's pending carry), if any.
    pub carried: Option<Vec<crate::api::native_vision::HeldImage>>,
    /// Whether the session still holds any image after the cut (plan D4's
    /// long-form strip is decided from this, NV5).
    pub holds_images: bool,
}

/// Where [`SessionStore::store_turn`] put a turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredTurn {
    /// The user message's index (its images are keyed by it).
    pub index: usize,
    pub images: usize,
}

pub struct SessionStore {
    config: SessionStoreConfig,
    sessions: Arc<RwLock<HashMap<String, WebSocketSession>>>,
    persistence: Option<Arc<SessionPersistence>>,
}

impl SessionStore {
    pub fn new(config: SessionStoreConfig) -> Self {
        Self {
            config,
            sessions: Arc::new(RwLock::new(HashMap::new())),
            persistence: None,
        }
    }

    pub fn with_persistence(
        config: SessionStoreConfig,
        persistence_config: PersistenceConfig,
    ) -> Self {
        let persistence = SessionPersistence::new(persistence_config);
        Self {
            config,
            sessions: Arc::new(RwLock::new(HashMap::new())),
            persistence: Some(Arc::new(persistence)),
        }
    }

    /// Recover sessions from persistence on startup
    pub async fn recover_sessions(&mut self) -> Result<usize> {
        if let Some(persistence) = &self.persistence {
            let recovered = persistence.recover_all_sessions().await?;
            let count = recovered.len();

            let mut sessions = self.sessions.write().await;
            for session in recovered {
                sessions.insert(session.id.clone(), session);
            }

            Ok(count)
        } else {
            Ok(0)
        }
    }

    pub fn session_count(&self) -> usize {
        // This is a synchronous placeholder
        // Use async_session_count() in async contexts
        0
    }

    pub fn active_sessions(&self) -> usize {
        // This is a synchronous placeholder
        // Use async_active_sessions() in async contexts
        0
    }

    pub async fn create_session_with_id(
        &mut self,
        session_id: String,
        config: SessionConfig,
    ) -> Result<()> {
        let sessions_count = self.sessions.read().await.len();
        if sessions_count >= self.config.max_sessions {
            return Err(anyhow!("Maximum sessions limit reached"));
        }

        let session = WebSocketSession::with_config(session_id.clone(), config);
        let mut sessions = self.sessions.write().await;
        sessions.insert(session_id, session);
        Ok(())
    }

    pub async fn create_session(&mut self, config: SessionConfig) -> String {
        let session_id = WebSocketSession::generate_id();
        let session = WebSocketSession::with_config(session_id.clone(), config);

        // Persist if enabled
        if let Some(persistence) = &self.persistence {
            let _ = persistence.save_session(&session).await;
        }

        let mut sessions = self.sessions.write().await;
        sessions.insert(session_id.clone(), session);

        session_id
    }

    pub async fn try_create_session(&mut self, config: SessionConfig) -> Result<String> {
        let sessions = self.sessions.read().await;

        if sessions.len() >= self.config.max_sessions {
            return Err(anyhow!("Maximum number of sessions reached"));
        }

        drop(sessions); // Release read lock before getting write lock

        let session_id = WebSocketSession::generate_id();
        let session = WebSocketSession::with_config(session_id.clone(), config);

        let mut sessions = self.sessions.write().await;
        sessions.insert(session_id.clone(), session);

        Ok(session_id)
    }

    /// Create a session with a specific chain ID
    pub async fn create_session_with_chain(
        &mut self,
        session_id: String,
        config: SessionConfig,
        chain_id: u64,
    ) -> Result<()> {
        let sessions_count = self.sessions.read().await.len();
        if sessions_count >= self.config.max_sessions {
            return Err(anyhow!("Maximum sessions limit reached"));
        }

        let session = WebSocketSession::with_chain(session_id.clone(), config, chain_id);

        // Persist if enabled
        if let Some(persistence) = &self.persistence {
            let _ = persistence.save_session(&session).await;
        }

        let mut sessions = self.sessions.write().await;
        sessions.insert(session_id, session);
        Ok(())
    }

    /// Ensure a session exists, creating only if not already present.
    /// Returns Ok(true) if created, Ok(false) if already existed.
    /// This preserves existing session state (vectors, history) on re-init.
    pub async fn ensure_session_exists_with_chain(
        &mut self,
        session_id: String,
        config: SessionConfig,
        chain_id: u64,
    ) -> Result<bool> {
        let mut sessions = self.sessions.write().await;
        if sessions.contains_key(&session_id) {
            return Ok(false);
        }
        if sessions.len() >= self.config.max_sessions {
            return Err(anyhow!("Maximum sessions limit reached"));
        }
        let session = WebSocketSession::with_chain(session_id.clone(), config, chain_id);
        if let Some(persistence) = &self.persistence {
            let _ = persistence.save_session(&session).await;
        }
        sessions.insert(session_id, session);
        Ok(true)
    }

    pub async fn get_session(&self, session_id: &str) -> Option<WebSocketSession> {
        let sessions = self.sessions.read().await;
        sessions.get(session_id).cloned()
    }

    pub async fn get_session_mut(&self, session_id: &str) -> Option<WebSocketSession> {
        let sessions = self.sessions.read().await;
        sessions.get(session_id).cloned()
    }

    pub async fn update_session(&mut self, session_id: &str, message: Message) -> Result<()> {
        let mut sessions = self.sessions.write().await;

        match sessions.get_mut(session_id) {
            Some(session) => {
                session.add_message(message)?;

                // Persist if enabled
                if let Some(persistence) = &self.persistence {
                    let _ = persistence.save_session(session).await;
                }

                Ok(())
            }
            None => Err(anyhow!("Session not found")),
        }
    }

    pub async fn destroy_session(&mut self, session_id: &str) -> bool {
        let mut sessions = self.sessions.write().await;

        if let Some(removed_session) = sessions.remove(session_id) {
            // Delete from persistence if enabled
            if let Some(persistence) = &self.persistence {
                let _ = persistence
                    .delete_session(removed_session.chain_id, session_id)
                    .await;
            }
            true
        } else {
            false
        }
    }

    /// Remove every session whose id satisfies `pred` (and its persisted
    /// copy when persistence is on). Returns how many went.
    pub async fn remove_sessions_where(&self, pred: impl Fn(&str) -> bool) -> usize {
        let mut sessions = self.sessions.write().await;
        let ids: Vec<String> = sessions.keys().filter(|id| pred(id)).cloned().collect();
        let mut removed = 0;
        for id in ids {
            if let Some(session) = sessions.remove(&id) {
                // stop the session's background work (vector loading)
                session.cancel_token.cancel();
                removed += 1;
                if let Some(persistence) = &self.persistence {
                    let _ = persistence.delete_session(session.chain_id, &id).await;
                }
            }
        }
        removed
    }

    /// Remove every session whose KEY names `job_id` (plan D23; SI1 SI-D7):
    /// every state key of that job, whoever owns it, found with
    /// `session_scope::job_of_key`, never by parsing a wire label. Returns how
    /// many went.
    pub async fn remove_sessions_for_job(&self, job_id: u64) -> usize {
        self.remove_sessions_where(|id| {
            crate::api::session_scope::job_of_key(id) == Some(job_id)
        })
        .await
    }

    pub async fn session_exists(&self, session_id: &str) -> bool {
        let sessions = self.sessions.read().await;
        sessions.contains_key(session_id)
    }

    pub async fn remove_session(&self, session_id: &str) -> Result<()> {
        let mut sessions = self.sessions.write().await;
        sessions.remove(session_id);
        Ok(())
    }

    pub async fn cleanup_expired(&mut self) -> usize {
        let mut sessions = self.sessions.write().await;
        let initial_count = sessions.len();

        sessions.retain(|_, session| !session.is_expired());

        initial_count - sessions.len()
    }

    pub async fn get_all_sessions(&self) -> Vec<WebSocketSession> {
        let sessions = self.sessions.read().await;
        sessions.values().cloned().collect()
    }

    pub async fn clear_all(&mut self) {
        let mut sessions = self.sessions.write().await;
        sessions.clear();
    }

    /// Keep only the first `keep` messages of a session's history (plan
    /// D22i). Returns how many were dropped (0 for an unknown session).
    pub async fn truncate_session_history(&self, session_id: &str, keep: usize) -> usize {
        let mut sessions = self.sessions.write().await;
        match sessions.get_mut(session_id) {
            Some(session) => {
                let dropped = session.truncate_history(keep);
                if dropped > 0 {
                    if let Some(persistence) = &self.persistence {
                        let _ = persistence.save_session(session).await;
                    }
                }
                dropped
            }
            None => 0,
        }
    }

    /// HC1 (plan D2): store the summary a turn has written, or its recorded
    /// failure. Refused (false) when the session is gone, when messages have
    /// been removed since the turn read it (`epoch_read` no longer current),
    /// or when it would cover more messages than are stored: a summary
    /// written during a cut must never land on different messages.
    pub async fn set_history_summary(
        &self,
        session_id: &str,
        epoch_read: u64,
        summary: crate::api::history_compaction::HistorySummary,
    ) -> bool {
        let mut sessions = self.sessions.write().await;
        match sessions.get_mut(session_id) {
            Some(session)
                if session.history_epoch == epoch_read
                    && summary.covers <= session.conversation_history.len() =>
            {
                session.history_summary = Some(summary);
                true
            }
            _ => false,
        }
    }

    /// [`truncate_session_history`](Self::truncate_session_history) for a
    /// turn that also plans a summary (HC1, plan D2). The cut is made
    /// whatever the epoch, as before. The second value is the session's epoch
    /// and summary AFTER the cut, taken under the same lock, but only when
    /// the epoch BEFORE the cut was `epoch_read`: `None` means somebody else
    /// removed messages since the turn read the conversation, so what the
    /// turn holds is not what is stored and it must not plan a summary.
    pub async fn truncate_session_history_checked(
        &self,
        session_id: &str,
        keep: usize,
        epoch_read: u64,
    ) -> (
        usize,
        Option<(u64, Option<crate::api::history_compaction::HistorySummary>)>,
    ) {
        let mut sessions = self.sessions.write().await;
        match sessions.get_mut(session_id) {
            Some(session) => {
                let unchanged = session.history_epoch == epoch_read;
                let dropped = session.truncate_history(keep);
                if dropped > 0 {
                    if let Some(persistence) = &self.persistence {
                        let _ = persistence.save_session(session).await;
                    }
                }
                let state =
                    unchanged.then(|| (session.history_epoch, session.history_summary.clone()));
                (dropped, state)
            }
            None => (0, None),
        }
    }

    /// [`truncate_session_history_checked`](Self::truncate_session_history_checked)
    /// that also carries the images of the message at `keep` over to the new
    /// message, decided under the SAME write lock as the cut (NV3, NV5,
    /// plan D7; `WebSocketSession::truncate_history_carrying`): a regenerate
    /// whose read is current, with `redo_text` equal to that message's text,
    /// carries them, and they stay pending until its turn is stored.
    pub async fn truncate_session_history_checked_with_images(
        &self,
        session_id: &str,
        keep: usize,
        epoch_read: u64,
        redo_text: Option<&str>,
    ) -> HistoryCut {
        let mut sessions = self.sessions.write().await;
        match sessions.get_mut(session_id) {
            Some(session) => {
                let unchanged = session.history_epoch == epoch_read;
                let (dropped, carried) =
                    session.truncate_history_carrying(keep, redo_text.filter(|_| unchanged));
                if dropped > 0 {
                    if let Some(persistence) = &self.persistence {
                        let _ = persistence.save_session(session).await;
                    }
                }
                HistoryCut {
                    dropped,
                    state: unchanged
                        .then(|| (session.history_epoch, session.history_summary.clone())),
                    carried,
                    holds_images: session.holds_images(),
                }
            }
            None => HistoryCut {
                dropped: 0,
                state: None,
                carried: None,
                holds_images: false,
            },
        }
    }

    /// NV3 (plan D7): store a turn that carries images, under ONE write
    /// lock. Refused when the session is gone or its history epoch is no
    /// longer `epoch_read` (messages were cut since the turn read them, so
    /// the images could land on the wrong message). The user message first,
    /// its images only if it was stored, then the reply; a reply that cannot
    /// be stored takes the other two back out. Text-only turns do not use
    /// this: they keep their two writes.
    pub async fn store_turn(
        &self,
        session_id: &str,
        epoch_read: u64,
        user: Message,
        images: Vec<crate::api::native_vision::HeldImage>,
        reply: Message,
    ) -> Result<StoredTurn> {
        let mut sessions = self.sessions.write().await;
        let session = sessions
            .get_mut(session_id)
            .ok_or_else(|| anyhow!("Session not found"))?;
        if session.history_epoch != epoch_read {
            return Err(anyhow!(
                "the conversation changed while this turn ran; the turn is not stored"
            ));
        }
        let images_stored = images.len();
        let index = session.add_turn_with_images(user, images, reply)?;
        if let Some(persistence) = &self.persistence {
            let _ = persistence.save_session(session).await;
        }
        Ok(StoredTurn {
            index,
            images: images_stored,
        })
    }

    /// NV5 (plan D7): drop a session's pending carry (the next message was
    /// not the retry), so its images are uncounted.
    pub async fn clear_pending_carry(&self, session_id: &str) {
        let mut sessions = self.sessions.write().await;
        if let Some(session) = sessions.get_mut(session_id) {
            session.pending_carry = None;
        }
    }

    /// NV3 (plan D7): make room in a session for `new_bytes` of images
    /// (see `WebSocketSession::make_room_for_images`). False when the
    /// session is gone or the images do not fit.
    pub async fn make_room_for_images(
        &self,
        session_id: &str,
        window_start: usize,
        new_bytes: usize,
        max: usize,
    ) -> bool {
        let mut sessions = self.sessions.write().await;
        sessions
            .get_mut(session_id)
            .is_some_and(|s| s.make_room_for_images(window_start, new_bytes, max))
    }

    /// KA1 (plan D11 step 3): make room in a session for `new_bytes` of
    /// images, releasing whole messages in `order` (see
    /// `WebSocketSession::make_room_for_images_in_order`). `(false, [])` when
    /// the session is gone.
    pub async fn make_room_for_images_in_order(
        &self,
        session_id: &str,
        order: &[usize],
        new_bytes: usize,
        max: usize,
    ) -> (bool, Vec<usize>) {
        let mut sessions = self.sessions.write().await;
        sessions
            .get_mut(session_id)
            .map_or((false, Vec::new()), |s| {
                s.make_room_for_images_in_order(order, new_bytes, max)
            })
    }

    /// HC1: a session's history epoch and what it holds about its summary,
    /// read together (after any cut the turn itself made).
    pub async fn history_summary_state(
        &self,
        session_id: &str,
    ) -> Option<(u64, Option<crate::api::history_compaction::HistorySummary>)> {
        let sessions = self.sessions.read().await;
        sessions
            .get(session_id)
            .map(|session| (session.history_epoch, session.history_summary.clone()))
    }

    pub async fn clear_session(&mut self, session_id: &str) -> Result<()> {
        let mut sessions = self.sessions.write().await;
        if let Some(session) = sessions.get_mut(session_id) {
            session.clear();
            Ok(())
        } else {
            Err(anyhow!("Session not found"))
        }
    }

    pub async fn get_store_metrics(&self) -> StoreMetrics {
        let sessions = self.sessions.read().await;

        let mut total_messages = 0;
        let mut total_memory_bytes = 0;

        for session in sessions.values() {
            let metrics = session.metrics();
            total_messages += metrics.total_messages;
            total_memory_bytes += metrics.memory_bytes;
        }

        StoreMetrics {
            total_sessions: sessions.len(),
            active_sessions: sessions.len(), // All non-expired sessions are considered active
            total_messages,
            total_memory_bytes,
        }
    }

    // Helper methods for synchronous access in tests
    pub async fn async_session_count(&self) -> usize {
        let sessions = self.sessions.read().await;
        sessions.len()
    }

    pub async fn async_active_sessions(&self) -> usize {
        let sessions = self.sessions.read().await;
        sessions.values().filter(|s| !s.is_expired()).count()
    }

    /// Get or create a session and enable RAG with specified max vectors
    ///
    /// This is a convenience method for RAG functionality that:
    /// 1. Creates session if it doesn't exist
    /// 2. Enables RAG on the session if not already enabled
    /// 3. Returns a clone of the session with RAG enabled
    ///
    /// The session remains in the store with RAG enabled, and the returned
    /// clone shares the same vector store Arc.
    pub async fn get_or_create_rag_session(
        &mut self,
        session_id: String,
        max_vectors: usize,
    ) -> Result<crate::api::websocket::session::WebSocketSession> {
        let mut sessions = self.sessions.write().await;

        // Create if doesn't exist
        if !sessions.contains_key(&session_id) {
            let sess = crate::api::websocket::session::WebSocketSession::new(session_id.clone());
            sessions.insert(session_id.clone(), sess);
        }

        // Get mutable reference and enable RAG
        let session = sessions
            .get_mut(&session_id)
            .ok_or_else(|| anyhow!("Session not found"))?;

        if session.get_vector_store().is_none() {
            session.enable_rag(max_vectors);
        }

        // Return a clone (Arc is shallow-copied, so vector store is shared)
        Ok(session.clone())
    }
}

// Implement methods that need to work synchronously for compatibility
impl SessionStore {
    pub fn session_count_sync(&self) -> usize {
        // This would need a different approach in production
        // For now, return a placeholder
        0
    }

    pub fn active_sessions_sync(&self) -> usize {
        // This would need a different approach in production
        // For now, return a placeholder
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;


    /// SI1 (SI-D7): the store is keyed by state keys. A test id that is a
    /// number N names a signer's key of job N, `Nn` a connection's key of job
    /// N; anything else is kept as it is (it names no job).
    fn k(id: &str) -> String {
        if let Ok(n) = id.parse::<u64>() {
            format!("{n}@0x1111111111111111111111111111111111111111")
        } else if let Some(n) = id.strip_suffix('n').and_then(|n| n.parse::<u64>().ok()) {
            format!("{n}@conn-n")
        } else {
            id.to_string()
        }
    }

    async fn store_with(ids: &[&str]) -> SessionStore {
        let mut store = SessionStore::new(SessionStoreConfig::default());
        for id in ids {
            store
                .create_session_with_id(k(id), SessionConfig::default())
                .await
                .unwrap();
        }
        store
    }

    #[tokio::test]
    async fn remove_sessions_for_job_takes_every_key_of_the_job() {
        // SI1: every key of job 77 (a signer's, a connection's); a bare number
        // or a label is not a key and names no job.
        let mut store = store_with(&["77", "77n", "78", "78n", "7", "770", "chat-77", "n"]).await;
        store.create_session_with_id("77".into(), SessionConfig::default()).await.unwrap();
        assert_eq!(store.remove_sessions_for_job(77).await, 2);
        assert!(!store.session_exists(&k("77")).await);
        assert!(!store.session_exists(&k("77n")).await);
        assert!(store.session_exists("77").await, "a bare number is a label, not a key");
        store.remove_session("77").await.unwrap();
        for id in ["78", "78n", "7", "770", "chat-77", "n"] {
            assert!(store.session_exists(&k(id)).await, "{id} must stay");
        }
        assert_eq!(store.async_session_count().await, 6);
        // nothing left for that job
        assert_eq!(store.remove_sessions_for_job(77).await, 0);
        assert_eq!(store.remove_sessions_for_job(999).await, 0);
    }

    #[tokio::test]
    async fn removing_a_session_cancels_its_background_work() {
        let store = store_with(&["77", "78"]).await;
        let gone = store.get_session(&k("77")).await.unwrap().cancel_token.clone();
        let kept = store.get_session(&k("78")).await.unwrap().cancel_token.clone();
        assert!(!gone.is_cancelled());
        assert_eq!(store.remove_sessions_for_job(77).await, 1);
        assert!(
            gone.is_cancelled(),
            "the removed session's token is cancelled"
        );
        assert!(!kept.is_cancelled(), "another session's is not");
    }

    #[tokio::test]
    async fn remove_sessions_where_removes_exactly_the_matches() {
        let store = store_with(&["a1", "a2", "b1"]).await;
        assert_eq!(
            store.remove_sessions_where(|id| id.starts_with('a')).await,
            2
        );
        assert!(store.session_exists("b1").await);
        assert_eq!(store.async_session_count().await, 1);
        assert_eq!(store.remove_sessions_where(|_| false).await, 0);
        assert_eq!(store.async_session_count().await, 1);
    }
}
