// Copyright (c) 2025 Fabstir
// SPDX-License-Identifier: BUSL-1.1
use crate::api::websocket::message_types::VectorDatabaseInfo;
use crate::config::chains::ChainRegistry;
use crate::job_processor::Message;
use crate::rag::session_vector_store::SessionVectorStore;
use crate::vector::hnsw::HnswIndex;
use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Instant;
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::RwLock;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SessionState {
    Active,
    Idle,
    Failed,
    Closed,
}

/// Status of S5 vector database loading (Sub-phase 1.2)
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum VectorLoadingStatus {
    /// Not started (no vector_database provided or not initiated yet)
    NotStarted,
    /// Currently loading from S5
    Loading,
    /// Successfully loaded
    Loaded {
        vector_count: usize,
        load_time_ms: u64,
    },
    /// Failed to load
    Error { error: String },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionConfig {
    pub max_memory_bytes: usize,
    pub context_window_size: usize,
    pub timeout_seconds: u64,
    pub enable_compression: bool,
    pub enable_persistence: bool,
}

impl Default for SessionConfig {
    fn default() -> Self {
        Self {
            max_memory_bytes: 10 * 1024 * 1024, // 10MB
            context_window_size: 20,
            timeout_seconds: 1800, // 30 minutes
            enable_compression: true,
            enable_persistence: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionMetrics {
    pub total_messages: usize,
    pub user_messages: usize,
    pub assistant_messages: usize,
    pub system_messages: usize,
    pub total_tokens: usize,
    pub memory_bytes: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionChainInfo {
    pub chain_id: u64,
    pub chain_name: String,
    pub native_token: String,
    pub native_token_decimals: u8,
}

impl SessionChainInfo {
    pub fn from_chain_id(chain_id: u64) -> Self {
        match chain_id {
            84532 => Self {
                chain_id,
                chain_name: "Base Sepolia".to_string(),
                native_token: "ETH".to_string(),
                native_token_decimals: 18,
            },
            5611 => Self {
                chain_id,
                chain_name: "opBNB Testnet".to_string(),
                native_token: "BNB".to_string(),
                native_token_decimals: 18,
            },
            _ => Self {
                chain_id,
                chain_name: format!("Unknown Chain {}", chain_id),
                native_token: "UNKNOWN".to_string(),
                native_token_decimals: 18,
            },
        }
    }
}

/// HC1: the next history epoch. Unique in the process, never 0.
fn next_history_epoch() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// NV5 (plan D7): a regenerate's carried images while its turn has not been
/// stored. `Debug` prints no text and no image.
#[derive(Clone)]
pub struct PendingCarry {
    /// The redone message's stored text: the retry must send the same.
    pub text: String,
    pub images: Vec<crate::api::native_vision::HeldImage>,
    /// Stored messages after the cut: the retry's history must not have grown.
    pub history_len: usize,
}

impl std::fmt::Debug for PendingCarry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "PendingCarry({} image(s) after {} message(s))",
            self.images.len(),
            self.history_len
        )
    }
}

/// The cancel flags of a session's RUNNING turns (CC1, review of 6 December).
///
/// A cancel belongs to ONE turn. Up to 8.71.0 a session had a single flag that
/// every turn shared and that each new turn reset to false, so a new turn could
/// take back the cancel of a turn that had not yet read it (that turn then ran
/// on to `max_tokens` with nobody reading), and a store made late for one turn
/// could stop the next. Now every turn gets its own flag: it starts false, it
/// is never reset, and nothing done for another turn reaches it.
///
/// The session keeps the flags only weakly: a flag lives as long as its turn's
/// socket loop or its generation holds it.
#[derive(Debug, Clone, Default)]
pub struct TurnCancel(Arc<Mutex<Vec<Weak<AtomicBool>>>>);

impl TurnCancel {
    /// A turn begins: its own flag, false. Flags of turns that have ended are
    /// forgotten here.
    pub fn begin_turn(&self) -> Arc<AtomicBool> {
        let flag = Arc::new(AtomicBool::new(false));
        let mut turns = self.0.lock().unwrap_or_else(|e| e.into_inner());
        turns.retain(|turn| turn.strong_count() > 0);
        turns.push(Arc::downgrade(&flag));
        flag
    }

    /// A `stream_cancel` for the session that no turn's own socket loop read
    /// (it came on another connection, or between turns): every turn of the
    /// session that is still running is told to stop. Returns how many.
    pub fn cancel_running(&self) -> usize {
        let turns = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let running: Vec<Arc<AtomicBool>> = turns.iter().filter_map(Weak::upgrade).collect();
        for flag in &running {
            flag.store(true, Ordering::Release);
        }
        running.len()
    }
}

#[derive(Debug, Clone)]
pub struct WebSocketSession {
    pub id: String,
    pub chain_id: u64,
    pub config: SessionConfig,
    pub conversation_history: Vec<Message>,
    /// HC1 (plan D2): the summary standing for `conversation_history[0..covers)`
    /// in the model's input once those messages no longer fit the window. The
    /// messages themselves stay. In memory only; leaves with the session.
    pub history_summary: Option<crate::api::history_compaction::HistorySummary>,
    /// HC1 (plan D2): a value no other session instance in this process has,
    /// replaced whenever stored messages are removed. A summary is written
    /// back only if this still equals what its turn read, so one written
    /// while messages were cut, or for a session since rebuilt under the same
    /// id, is never stored.
    pub history_epoch: u64,
    /// NV3 (plan D7): the images each user message came with, keyed by the
    /// message's index in `conversation_history`. Shared, never copied (the
    /// per-turn session clone copies pointers). Never persisted or
    /// serialised; leaves with the session. Counted against the image budget,
    /// not `max_memory_bytes`.
    pub history_images:
        std::collections::BTreeMap<usize, Vec<crate::api::native_vision::HeldImage>>,
    /// NV5 (plan D7): the images a regenerate's cut carried over, kept until
    /// the turn is stored, so a turn that stores nothing (an error, a cancel
    /// before the first token, an empty reply) leaves them for the retry.
    /// Still counted against the host. Cleared by any cut, a clear, any
    /// stored message, and with the session at settlement.
    pub pending_carry: Option<PendingCarry>,
    pub created_at: Instant,
    pub last_activity: Instant,
    pub total_memory_used: usize,
    pub state: SessionState,
    pub messages: Arc<RwLock<Vec<Message>>>,
    pub metadata: Arc<RwLock<HashMap<String, String>>>,
    pub vector_store: Option<Arc<Mutex<SessionVectorStore>>>,

    // S5 Vector Database Loading (Sub-phase 1.2)
    /// Information about S5 vector database to load for RAG
    pub vector_database: Option<VectorDatabaseInfo>,
    /// Status of S5 vector database loading
    pub vector_loading_status: VectorLoadingStatus,

    // HNSW Index for S5-loaded vectors (Sub-phase 4.2)
    /// HNSW index built from S5-loaded vectors (when vector_database is provided)
    /// This is separate from vector_store (for uploaded vectors)
    pub vector_index: Option<Arc<HnswIndex>>,

    // Async Vector Loading Support (Sub-phase 3.3)
    /// Encryption key for this session (extracted from session_init)
    /// Used to decrypt vector_database paths if encryption is enabled
    pub encryption_key: Option<Vec<u8>>,
    /// The cancel flags of this session's running turns: one flag per TURN
    /// (CC1), shared with that turn's generation loop.
    pub turn_cancel: TurnCancel,
    /// Cancellation token for background vector loading task
    /// Used to gracefully cancel loading when session disconnects
    pub cancel_token: CancellationToken,
    /// Message sender for WebSocket communication
    /// Allows background tasks to send progress updates to client
    pub tx: Option<UnboundedSender<Message>>,
}

impl WebSocketSession {
    pub fn new(id: impl Into<String>) -> Self {
        Self::with_config(id, SessionConfig::default())
    }

    pub fn with_config(id: impl Into<String>, config: SessionConfig) -> Self {
        Self::with_chain(id, config, 84532) // Default to Base Sepolia
    }

    pub fn with_chain(id: impl Into<String>, config: SessionConfig, chain_id: u64) -> Self {
        Self {
            id: id.into(),
            chain_id,
            config,
            conversation_history: Vec::new(),
            history_summary: None,
            history_epoch: next_history_epoch(),
            history_images: std::collections::BTreeMap::new(),
            pending_carry: None,
            created_at: Instant::now(),
            last_activity: Instant::now(),
            total_memory_used: 0,
            state: SessionState::Active,
            messages: Arc::new(RwLock::new(Vec::new())),
            metadata: Arc::new(RwLock::new(HashMap::new())),
            vector_store: None,
            vector_database: None,
            vector_loading_status: VectorLoadingStatus::NotStarted,
            vector_index: None,
            encryption_key: None,
            turn_cancel: TurnCancel::default(),
            cancel_token: CancellationToken::new(),
            tx: None,
        }
    }

    pub fn with_validated_chain(
        id: impl Into<String>,
        config: SessionConfig,
        chain_id: u64,
        registry: &ChainRegistry,
    ) -> Result<Self> {
        if !registry.is_chain_supported(chain_id) {
            return Err(anyhow!("Unsupported chain ID: {}", chain_id));
        }

        Ok(Self::with_chain(id, config, chain_id))
    }

    pub fn with_default_chain(id: impl Into<String>, config: SessionConfig) -> Self {
        let registry = ChainRegistry::new();
        Self::with_chain(id, config, registry.default_chain())
    }

    pub fn migrate_to_chain_aware(mut legacy_session: Self) -> Self {
        // If session doesn't have a valid chain_id (0 or uninitialized), set to default
        if legacy_session.chain_id == 0 {
            legacy_session.chain_id = 84532; // Default to Base Sepolia
        }
        legacy_session
    }

    pub fn get_chain_id(&self) -> u64 {
        self.chain_id
    }

    pub fn get_chain_info(&self) -> SessionChainInfo {
        SessionChainInfo::from_chain_id(self.chain_id)
    }

    pub fn switch_chain(&mut self, new_chain_id: u64, registry: &ChainRegistry) -> Result<()> {
        if !registry.is_chain_supported(new_chain_id) {
            return Err(anyhow!(
                "Cannot switch to unsupported chain: {}",
                new_chain_id
            ));
        }

        self.chain_id = new_chain_id;
        Ok(())
    }

    pub fn generate_id() -> String {
        Uuid::new_v4().to_string()
    }

    pub fn id(&self) -> &String {
        &self.id
    }

    pub fn message_count(&self) -> usize {
        self.conversation_history.len()
    }

    pub fn conversation_history(&self) -> &[Message] {
        &self.conversation_history
    }

    pub fn created_at(&self) -> Instant {
        self.created_at
    }

    pub fn last_activity(&self) -> Instant {
        self.last_activity
    }

    pub fn add_message(&mut self, message: Message) -> Result<()> {
        // Calculate memory size of the new message
        let message_size = Self::calculate_message_size(&message);

        // Check if adding this message would exceed memory limit
        if self.total_memory_used + message_size > self.config.max_memory_bytes {
            return Err(anyhow!("Session memory limit exceeded"));
        }

        // Add message and update metrics. NV5: the history grows, so a
        // pending carry (a failed regenerate's images) is no longer current.
        self.pending_carry = None;
        self.conversation_history.push(message);
        self.total_memory_used += message_size;
        self.last_activity = Instant::now();

        Ok(())
    }

    pub fn get_context_messages(&self) -> Vec<Message> {
        // Apply session's context window for backward compatibility
        let history_len = self.conversation_history.len();
        if history_len <= self.config.context_window_size {
            self.conversation_history.clone()
        } else {
            let start_idx = history_len - self.config.context_window_size;
            self.conversation_history[start_idx..].to_vec()
        }
    }

    pub fn get_all_messages(&self) -> Vec<Message> {
        // Return all messages for ContextManager to process
        self.conversation_history.clone()
    }

    /// Keep only the first `keep` messages (UKH1 U10, plan D22i: the client
    /// went back to an earlier point of the conversation). Returns how many
    /// messages were dropped.
    pub fn truncate_history(&mut self, keep: usize) -> usize {
        self.truncate_history_taking_images(keep).0
    }

    /// [`truncate_history`](Self::truncate_history) that also hands back the
    /// images the message at `keep` held (NV3, plan D7: a regenerate carries
    /// them over). Images of messages at or after `keep` leave the session;
    /// those before it stay.
    pub fn truncate_history_taking_images(
        &mut self,
        keep: usize,
    ) -> (usize, Option<Vec<crate::api::native_vision::HeldImage>>) {
        if keep >= self.conversation_history.len() {
            return (0, None);
        }
        // NV5: any cut drops a pending carry
        self.pending_carry = None;
        let mut cut = self.history_images.split_off(&keep);
        let at_keep = cut.remove(&keep);
        drop(cut);
        let dropped = self.conversation_history.len() - keep;
        self.conversation_history.truncate(keep);
        // HC1: the messages a summary covers must all still be there
        self.history_epoch = next_history_epoch();
        self.history_summary = self
            .history_summary
            .take()
            .and_then(|summary| summary.after_cut(keep));
        self.total_memory_used = self
            .conversation_history
            .iter()
            .map(Self::calculate_message_size)
            .sum();
        self.last_activity = Instant::now();
        (dropped, at_keep)
    }

    /// A regenerate's cut (NV3, NV5, plan D7): [`truncate_history_taking_images`]
    /// (Self::truncate_history_taking_images), then the images of the message
    /// at `keep` are carried when `redo_text` (the new message's text after
    /// the D4 strips; `None` when it brings images of its own) equals that
    /// message's stored text (`native_turn::carry_over`). Carried images are
    /// returned and also kept as the pending carry until the turn is stored.
    pub fn truncate_history_carrying(
        &mut self,
        keep: usize,
        redo_text: Option<&str>,
    ) -> (usize, Option<Vec<crate::api::native_vision::HeldImage>>) {
        let removed = self
            .conversation_history
            .get(keep)
            .map(|m| m.content.clone());
        let (dropped, at_keep) = self.truncate_history_taking_images(keep);
        let carried = redo_text.and_then(|text| {
            crate::api::native_turn::carry_over(at_keep, removed.as_deref(), false, text)
        });
        if let (Some(images), Some(text)) = (&carried, removed) {
            self.pending_carry = Some(PendingCarry {
                text,
                images: images.clone(),
                history_len: keep,
            });
        }
        (dropped, carried)
    }

    /// NV3 (plan D7): a turn that stores images, in one step: the user
    /// message, then its images at its index (only if the message was
    /// stored), then the reply. A reply that cannot be stored takes the user
    /// message and the images back out. Returns the user message's index.
    pub fn add_turn_with_images(
        &mut self,
        user: Message,
        images: Vec<crate::api::native_vision::HeldImage>,
        reply: Message,
    ) -> Result<usize> {
        let index = self.conversation_history.len();
        self.add_message(user)?;
        if !images.is_empty() {
            self.history_images.insert(index, images);
        }
        if let Err(e) = self.add_message(reply) {
            self.history_images.remove(&index);
            self.conversation_history.truncate(index);
            self.total_memory_used = self
                .conversation_history
                .iter()
                .map(Self::calculate_message_size)
                .sum();
            return Err(e);
        }
        Ok(index)
    }

    /// Bytes of image pixels this session holds (NV3, plan D7).
    pub fn held_image_bytes(&self) -> usize {
        self.history_images
            .values()
            .flatten()
            .map(|i| i.held_bytes())
            .sum()
    }

    /// Whether any stored message still holds an image's pixels.
    pub fn holds_images(&self) -> bool {
        self.history_images.values().flatten().any(|i| i.is_held())
    }

    /// NV3 (plan D7): make room for `new_bytes` of images under `max`.
    /// Releases the images of messages BEFORE `window_start`, oldest first
    /// (summarised messages are the oldest), until they fit; never one in
    /// the window. False when they still do not fit.
    pub fn make_room_for_images(
        &mut self,
        window_start: usize,
        new_bytes: usize,
        max: usize,
    ) -> bool {
        let fits = |held: usize| held.saturating_add(new_bytes) <= max;
        let mut held = self.held_image_bytes();
        if fits(held) {
            return true;
        }
        for images in self
            .history_images
            .range_mut(..window_start)
            .map(|(_, v)| v)
        {
            for image in images.iter_mut() {
                held -= image.held_bytes();
                image.release();
            }
            if fits(held) {
                return true;
            }
        }
        fits(held)
    }

    /// KA1 (plan D11 step 3): make room for `new_bytes` of images under
    /// `max`, releasing ALL the images of one message at a time in the order
    /// given (the caller's: only messages before the window). Returns whether
    /// they fit, and the indexes of the messages whose images were released.
    pub fn make_room_for_images_in_order(
        &mut self,
        order: &[usize],
        new_bytes: usize,
        max: usize,
    ) -> (bool, Vec<usize>) {
        let fits = |held: usize| held.saturating_add(new_bytes) <= max;
        let mut held = self.held_image_bytes();
        let mut released = Vec::new();
        for index in order {
            if fits(held) {
                break;
            }
            if let Some(images) = self.history_images.get_mut(index) {
                if images.iter().any(|i| i.is_held()) {
                    for image in images.iter_mut() {
                        held -= image.held_bytes();
                        image.release();
                    }
                    released.push(*index);
                }
            }
        }
        (fits(held), released)
    }

    pub fn clear(&mut self) {
        self.conversation_history.clear();
        self.history_images.clear();
        self.pending_carry = None;
        self.history_summary = None;
        self.history_epoch = next_history_epoch();
        self.total_memory_used = 0;
        self.last_activity = Instant::now();

        // Clear vector store if RAG is enabled
        if let Some(store) = &self.vector_store {
            if let Ok(mut store_locked) = store.lock() {
                store_locked.clear();
            }
        }
    }

    /// Enable RAG functionality for this session
    ///
    /// # Arguments
    /// * `max_vectors` - Maximum number of vectors to store (memory limit)
    pub fn enable_rag(&mut self, max_vectors: usize) {
        let store = SessionVectorStore::new(self.id.clone(), max_vectors);
        self.vector_store = Some(Arc::new(Mutex::new(store)));
    }

    /// Get the vector store for this session (if RAG enabled)
    ///
    /// # Returns
    /// * `Some(Arc<Mutex<SessionVectorStore>>)` if RAG enabled
    /// * `None` if RAG not enabled
    pub fn get_vector_store(&self) -> Option<Arc<Mutex<SessionVectorStore>>> {
        self.vector_store.clone()
    }

    /// Set the S5 vector database information for this session
    ///
    /// # Arguments
    /// * `vdb` - Optional VectorDatabaseInfo containing manifest_path and user_address
    pub fn set_vector_database(&mut self, vdb: Option<VectorDatabaseInfo>) {
        self.vector_database = vdb;
    }

    /// Get the S5 vector database information for this session
    ///
    /// # Returns
    /// * `Some(&VectorDatabaseInfo)` if S5 vector database is configured
    /// * `None` if no S5 vector database configured
    pub fn get_vector_database_info(&self) -> Option<&VectorDatabaseInfo> {
        self.vector_database.as_ref()
    }

    /// Set the S5 vector database loading status
    ///
    /// # Arguments
    /// * `status` - The new VectorLoadingStatus (NotStarted, Loading, Loaded, Error)
    pub fn set_vector_loading_status(&mut self, status: VectorLoadingStatus) {
        self.vector_loading_status = status;
    }

    /// Get the HNSW index for S5-loaded vectors
    ///
    /// # Returns
    /// * `Some(Arc<HnswIndex>)` if S5 vectors have been loaded and indexed
    /// * `None` if no S5 vectors loaded or indexing not complete
    pub fn get_vector_index(&self) -> Option<Arc<HnswIndex>> {
        self.vector_index.clone()
    }

    /// Set the HNSW index for S5-loaded vectors
    ///
    /// # Arguments
    /// * `index` - The built HNSW index wrapped in Arc for thread-safe sharing
    pub fn set_vector_index(&mut self, index: Arc<HnswIndex>) {
        self.vector_index = Some(index);
    }

    pub fn is_expired(&self) -> bool {
        self.last_activity.elapsed().as_secs() > self.config.timeout_seconds
    }

    pub fn created_at_iso(&self) -> String {
        // Return ISO timestamp of creation time
        let elapsed = self.created_at.elapsed();
        let now = std::time::SystemTime::now();
        let created = now - elapsed;
        let datetime: chrono::DateTime<chrono::Utc> = created.into();
        datetime.to_rfc3339()
    }

    pub fn last_activity_iso(&self) -> String {
        // Return ISO timestamp of last activity
        let elapsed = self.last_activity.elapsed();
        let now = std::time::SystemTime::now();
        let last = now - elapsed;
        let datetime: chrono::DateTime<chrono::Utc> = last.into();
        datetime.to_rfc3339()
    }

    pub fn total_tokens(&self) -> usize {
        // Rough estimate: ~1 token per 4 characters
        self.conversation_history
            .iter()
            .map(|msg| (msg.content.len() + msg.role.len()) / 4)
            .sum()
    }

    pub fn memory_used(&self) -> usize {
        self.total_memory_used
    }

    pub fn get_metadata(&self) -> HashMap<String, serde_json::Value> {
        // Return empty metadata for now
        // In a real implementation, this would store session metadata
        HashMap::new()
    }

    pub fn metrics(&self) -> SessionMetrics {
        let mut user_messages = 0;
        let mut assistant_messages = 0;
        let mut system_messages = 0;

        for msg in &self.conversation_history {
            match msg.role.as_str() {
                "user" => user_messages += 1,
                "assistant" => assistant_messages += 1,
                "system" => system_messages += 1,
                _ => {}
            }
        }

        SessionMetrics {
            total_messages: self.conversation_history.len(),
            user_messages,
            assistant_messages,
            system_messages,
            total_tokens: self.total_tokens(),
            memory_bytes: self.total_memory_used,
        }
    }

    fn calculate_message_size(message: &Message) -> usize {
        // Calculate approximate memory size
        std::mem::size_of::<Message>()
            + message.role.len()
            + message.content.len()
            + if message.timestamp.is_some() { 8 } else { 0 }
    }

    pub async fn to_json(&self) -> Result<String> {
        let metadata = self.metadata.read().await;
        let messages = self.messages.read().await;

        let session_data = serde_json::json!({
            "id": self.id,
            "chain_id": self.chain_id,
            "config": self.config,
            "conversation_history": self.conversation_history,
            "state": self.state,
            "metadata": metadata.clone(),
            "messages": messages.clone(),
            "total_memory_used": self.total_memory_used,
        });

        Ok(serde_json::to_string(&session_data)?)
    }

    pub async fn from_json(json_str: &str) -> Result<Self> {
        let value: serde_json::Value = serde_json::from_str(json_str)?;

        let id = value["id"]
            .as_str()
            .ok_or_else(|| anyhow!("Missing id field"))?
            .to_string();

        let chain_id = value["chain_id"]
            .as_u64()
            .ok_or_else(|| anyhow!("Missing or invalid chain_id field"))?;

        let config: SessionConfig =
            serde_json::from_value(value["config"].clone()).unwrap_or_default();

        let conversation_history: Vec<Message> =
            serde_json::from_value(value["conversation_history"].clone()).unwrap_or_default();

        let state: SessionState =
            serde_json::from_value(value["state"].clone()).unwrap_or(SessionState::Active);

        let metadata: HashMap<String, String> =
            serde_json::from_value(value["metadata"].clone()).unwrap_or_default();

        let messages: Vec<Message> =
            serde_json::from_value(value["messages"].clone()).unwrap_or_default();

        let total_memory_used = value["total_memory_used"].as_u64().unwrap_or(0) as usize;

        let mut session = Self::with_chain(id, config, chain_id);
        session.conversation_history = conversation_history;
        session.state = state;
        session.total_memory_used = total_memory_used;

        // Set metadata
        {
            let mut session_metadata = session.metadata.write().await;
            *session_metadata = metadata;
        }

        // Set messages
        {
            let mut session_messages = session.messages.write().await;
            *session_messages = messages;
        }

        Ok(session)
    }

    pub async fn add_message_async(&mut self, role: &str, content: &str) -> Result<()> {
        let message = Message {
            role: role.to_string(),
            content: content.to_string(),
            timestamp: Some(
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)?
                    .as_secs() as i64,
            ),
        };
        self.conversation_history.push(message.clone());
        self.messages.write().await.push(message);
        Ok(())
    }

    pub async fn set_state(&self, state: SessionState) -> Result<()> {
        // Note: state field is not behind RwLock in current structure
        // This would need refactoring to make state mutable
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_session_creation() {
        let session = WebSocketSession::new("test-id");

        assert_eq!(session.id(), "test-id");
        assert_eq!(session.message_count(), 0);
    }

    #[test]
    fn test_add_message() {
        let mut session = WebSocketSession::new("test-id");

        let message = Message {
            role: "user".to_string(),
            content: "Hello".to_string(),
            timestamp: None,
        };

        session.add_message(message).unwrap();
        assert_eq!(session.message_count(), 1);
    }
}
