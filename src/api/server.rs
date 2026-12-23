// Copyright (c) 2025 Fabstir
// SPDX-License-Identifier: BUSL-1.1
use anyhow::Result;
use axum::{
    extract::{
        ws::{WebSocket, WebSocketUpgrade},
        DefaultBodyLimit, Json, Path, State,
    },
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post},
    Router,
};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, oneshot, Mutex, RwLock};
use tower_http::cors::CorsLayer;
use tracing::{debug, error, info, warn};

use super::handlers::{HealthResponse, ModelInfo, ModelsResponse};
use super::pool::{ConnectionPool, ConnectionStats, PoolConfig};
use super::{ApiError, InferenceRequest, InferenceResponse, StreamingResponse, UsageInfo};
use crate::api::token_tracker::TokenTracker;
use crate::contracts::checkpoint_manager::CheckpointManager;
use crate::crypto::SessionKeyStore;
use crate::inference::LlmEngine;
use crate::p2p::Node;
use crate::utils::context::{
    build_prompt_with_context, build_prompt_with_history_window, count_context_tokens,
    extract_latest_user_message, stable_history_start,
};
use sha2::{Digest, Sha256};

// TODO: Implement full HTTP server using axum framework
// See tests/client/ for expected functionality

#[derive(Debug, Clone)]
pub struct ApiConfig {
    pub listen_addr: String,
    pub max_connections: usize,
    pub max_connections_per_ip: usize,
    pub request_timeout: Duration,
    pub cors_allowed_origins: Vec<String>,
    pub enable_websocket: bool,
    pub require_api_key: bool,
    pub api_keys: Vec<String>,
    pub rate_limit_per_minute: usize,
    pub enable_http2: bool,
    pub enable_auto_retry: bool,
    pub max_retries: usize,
    pub enable_circuit_breaker: bool,
    pub circuit_breaker_threshold: usize,
    pub circuit_breaker_timeout: Duration,
    pub enable_error_details: bool,
    pub connection_idle_timeout: Duration,
    pub websocket_ping_interval: Duration,
    pub websocket_pong_timeout: Duration,
    pub max_concurrent_streams: usize,
    pub connection_retry_count: usize,
    pub connection_retry_backoff: Duration,
    pub shutdown_timeout: Duration,
    pub enable_connection_health_checks: bool,
    pub health_check_interval: Duration,
}

impl Default for ApiConfig {
    fn default() -> Self {
        Self {
            listen_addr: "127.0.0.1:8080".to_string(),
            max_connections: 1000,
            max_connections_per_ip: 10,
            request_timeout: Duration::from_secs(30),
            cors_allowed_origins: vec!["*".to_string()],
            enable_websocket: false,
            require_api_key: false,
            api_keys: Vec::new(),
            rate_limit_per_minute: 60,
            enable_http2: false,
            enable_auto_retry: false,
            max_retries: 3,
            enable_circuit_breaker: false,
            circuit_breaker_threshold: 5,
            circuit_breaker_timeout: Duration::from_secs(30),
            enable_error_details: false,
            connection_idle_timeout: Duration::from_secs(60),
            websocket_ping_interval: Duration::from_secs(30),
            websocket_pong_timeout: Duration::from_secs(10),
            max_concurrent_streams: 100,
            connection_retry_count: 3,
            connection_retry_backoff: Duration::from_millis(100),
            shutdown_timeout: Duration::from_secs(30),
            enable_connection_health_checks: false,
            health_check_interval: Duration::from_secs(10),
        }
    }
}

struct RateLimiter {
    requests: Arc<RwLock<HashMap<String, Vec<Instant>>>>,
    limit: usize,
}

impl RateLimiter {
    fn new(limit: usize) -> Self {
        Self {
            requests: Arc::new(RwLock::new(HashMap::new())),
            limit,
        }
    }

    async fn check_rate_limit(&self, key: &str) -> Result<(), ApiError> {
        let now = Instant::now();
        let one_minute_ago = now - Duration::from_secs(60);

        let mut requests = self.requests.write().await;
        let entry = requests.entry(key.to_string()).or_insert_with(Vec::new);

        // Remove old requests
        entry.retain(|&t| t > one_minute_ago);

        if entry.len() >= self.limit {
            return Err(ApiError::RateLimitExceeded { retry_after: 60 });
        }

        entry.push(now);
        Ok(())
    }
}

struct CircuitBreaker {
    failures: Arc<Mutex<usize>>,
    last_failure: Arc<Mutex<Option<Instant>>>,
    threshold: usize,
    timeout: Duration,
}

impl CircuitBreaker {
    fn new(threshold: usize, timeout: Duration) -> Self {
        Self {
            failures: Arc::new(Mutex::new(0)),
            last_failure: Arc::new(Mutex::new(None)),
            threshold,
            timeout,
        }
    }

    async fn is_open(&self) -> bool {
        let failures = *self.failures.lock().await;
        if failures < self.threshold {
            return false;
        }

        if let Some(last_failure) = *self.last_failure.lock().await {
            if Instant::now().duration_since(last_failure) > self.timeout {
                // Reset circuit breaker
                *self.failures.lock().await = 0;
                *self.last_failure.lock().await = None;
                return false;
            }
        }

        true
    }

    async fn record_success(&self) {
        *self.failures.lock().await = 0;
        *self.last_failure.lock().await = None;
    }

    async fn record_failure(&self) {
        let mut failures = self.failures.lock().await;
        *failures += 1;
        *self.last_failure.lock().await = Some(Instant::now());
    }
}

/// Wall-clock bound on one serve-back stage (round-2 F-F). The session-init
/// ack has already gone out by the time staging runs, so this is not the
/// SDK's 30s init budget; it bounds how long the connection's message loop
/// can be parked, during which no Ping is answered and no cancel is read.
const ADAPTER_STAGE_BUDGET_SECS: u64 = 300;

/// How long `ApiServer::shutdown` waits for the listener to drain.
pub const SHUTDOWN_DRAIN: std::time::Duration = std::time::Duration::from_secs(5);

/// SCI-C D15: point this connection's registration at its current job, and
/// settle the job it stopped carrying if nothing else carries it. Called right
/// after every `job_id` write and at loop boundaries.
fn register_connection_job(
    server: &ApiServer,
    connection_job: &mut crate::api::job_work::ConnectionJob,
    job_id: Option<u64>,
) {
    if let Some((old_job, left)) = connection_job.set(job_id) {
        if left.work_in_flight == 0 && left.other_connections == 0 {
            server.job_work().complete_if_unowned(old_job);
        }
    }
}

/// SCI-C D17: what the expiry sweeper reads and acts through on this node.
struct NodeSweepTarget {
    cm: Arc<CheckpointManager>,
    job_work: Arc<crate::api::job_work::JobWork>,
    ltx: Arc<crate::ltx::billing::LtxTracker>,
    training: Arc<RwLock<Option<Arc<crate::training::core::TrainingDeps>>>>,
    results: Arc<std::sync::RwLock<Option<Arc<crate::transcoder::result_store::ResultStore>>>>,
}

impl NodeSweepTarget {
    fn store(&self) -> Option<Arc<crate::transcoder::result_store::ResultStore>> {
        self.results
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }
}

#[async_trait::async_trait]
impl crate::contracts::expiry_sweeper::SweepTarget for NodeSweepTarget {
    async fn registry(&self) -> Vec<u64> {
        // Trackers retained until settled (D9), plus every job in the result
        // store, runs a stop interrupted included (D17(a), D19(d)).
        let mut jobs = self.cm.tracked_job_ids().await;
        if let Some(store) = self.store() {
            jobs.extend(store.job_ids());
            jobs.extend(store.interrupted_jobs());
        }
        // LTX clips and training runs bill through their own trackers.
        jobs.extend(self.ltx.job_ids().await);
        let deps = self.training.read().await.clone();
        if let Some(deps) = deps {
            jobs.extend(deps.tracker.job_ids().await);
        }
        jobs
    }
    async fn session_raw(&self, job_id: u64) -> anyhow::Result<Vec<u8>> {
        self.cm.query_session_jobs_raw(job_id).await
    }
    async fn chain_now(&self) -> anyhow::Result<u64> {
        crate::transcoder::biller::TranscodeChain::chain_now(self.cm.as_ref()).await
    }
    async fn dispute_window_secs(&self) -> u64 {
        self.cm.dispute_window_now().await
    }
    fn host_address(&self) -> ethers::types::Address {
        self.cm.host_address()
    }
    async fn is_settled(&self, job_id: u64) -> bool {
        self.cm.is_job_settled(job_id).await
    }
    fn work_in_flight(&self, job_id: u64) -> bool {
        self.job_work.in_flight(job_id) > 0
    }
    async fn owned_elsewhere(&self, job_id: u64) -> bool {
        if self.ltx.has_pending(job_id).await {
            return true;
        }
        let deps = self.training.read().await.clone();
        match deps {
            Some(deps) => deps.tracker.has_pending(job_id).await,
            None => false,
        }
    }
    async fn claim(&self, job_id: u64) -> bool {
        // The same latches the other owners arm, so no clip or slice is
        // accepted under this completion.
        if !self.ltx.mark_completing_if_idle(job_id).await {
            return false;
        }
        let deps = self.training.read().await.clone();
        match deps {
            Some(deps) => deps.tracker.mark_completing_if_idle(job_id).await,
            None => true,
        }
    }
    async fn complete(&self, job_id: u64) -> anyhow::Result<()> {
        self.cm
            .complete_session_job_because(job_id, crate::api::session_settled::reason::EXPIRED)
            .await
            .map_err(|e| anyhow::anyhow!(e.to_string()))
    }
    fn housekeeping(&self) {
        if let Some(store) = self.store() {
            let removed = store.sweep(crate::transcoder::result_store::unix_now());
            if removed > 0 {
                info!(
                    "[SCI-C] result store: {} record(s) past retention deleted",
                    removed
                );
            }
        }
    }
}

/// The D15 completer: settle a job through the checkpoint manager's latched
/// `complete_session_job`, once one is configured.
fn job_work_for(
    checkpoint_manager: &Arc<RwLock<Option<Arc<CheckpointManager>>>>,
    ltx_tracker: &Arc<crate::ltx::billing::LtxTracker>,
) -> Arc<crate::api::job_work::JobWork> {
    let slot = checkpoint_manager.clone();
    let ltx = ltx_tracker.clone();
    crate::api::job_work::JobWork::new(
        Arc::new(move |job_id| {
            let slot = slot.clone();
            let ltx = ltx.clone();
            let Ok(runtime) = tokio::runtime::Handle::try_current() else {
                tracing::warn!("[SCI-C] job {}: no runtime to run its completion", job_id);
                return;
            };
            runtime.spawn(async move {
                // An LTX proof in flight owns completion, exactly as on a disconnect.
                if ltx.defer_completion(job_id).await {
                    tracing::info!(
                        "[SCI-C] job {}: LTX proof in flight; completion deferred to the generation task",
                        job_id
                    );
                    return;
                }
                let Some(cm) = slot.read().await.clone() else {
                    tracing::warn!(
                        "[SCI-C] job {}: completion due but no checkpoint manager is configured",
                        job_id
                    );
                    return;
                };
                // The same steps as the disconnect path: sit out a recent LTX
                // proof's dispute window, latch out new clips, retry once.
                let window = cm.dispute_window_secs()
                    + crate::contracts::checkpoint_manager::DISPUTE_WINDOW_BUFFER_SECS;
                let wait = ltx.proof_wait_remaining(job_id, window).await;
                if !wait.is_zero() {
                    tokio::time::sleep(wait).await;
                }
                if !ltx.mark_completing_if_idle(job_id).await {
                    tracing::info!(
                        "[SCI-C] job {}: a new LTX clip owns completion now; skipping",
                        job_id
                    );
                    return;
                }
                if let Err(e) = cm
                    .complete_session_job_because(job_id, crate::api::session_settled::reason::WORK_FINISHED)
                    .await
                    .map_err(|e| e.to_string())
                {
                    tracing::warn!(
                        "[SCI-C] job {}: node-owned completion failed ({}); retrying once after {}s",
                        job_id, e, window
                    );
                    tokio::time::sleep(std::time::Duration::from_secs(window)).await;
                    if !ltx.mark_completing_if_idle(job_id).await {
                        return;
                    }
                    if let Err(e) = cm
                        .complete_session_job_because(job_id, crate::api::session_settled::reason::WORK_FINISHED)
                        .await
                        .map_err(|e| e.to_string())
                    {
                        tracing::error!(
                            "[SCI-C] job {}: node-owned completion retry failed: {}",
                            job_id, e
                        );
                    }
                }
            });
        }),
        crate::api::job_work::JobWork::grace_from_env(),
    )
}

/// The session's context reuse owner for a turn, when reuse applies: the engine has it
/// on, this connection holds the session key, a job is known (the one the request will
/// bill, so its settlement releases the context) and the session has no LoRA adapter.
/// One rule for both kinds of turn (chat transcript, and from 8.67.9 a client-held
/// conversation); reuse matches on tokens, so neither needs more.
fn reuse_owner(
    reuse_enabled: bool,
    conn_id: &str,
    sid: &str,
    state_key: &crate::api::session_scope::StateKey,
    job_id: Option<u64>,
    session_key: Option<&[u8; 32]>,
    adapter_free: bool,
    reuse_alive: &Arc<std::sync::atomic::AtomicBool>,
) -> Option<crate::inference::session_reuse::ReuseOwner> {
    if !reuse_enabled || !adapter_free {
        return None;
    }
    // SI1 (SI-D1): the job the request bills, else the key's; never the label.
    let job = job_id.or_else(|| state_key.job())?;
    Some(crate::inference::session_reuse::ReuseOwner::new(
        conn_id,
        sid,
        job,
        session_key?,
        reuse_alive.clone(),
    ))
}

/// What an encrypted WebSocket chat turn is run with (`ApiServer::session_turn`).
#[derive(Clone)]
pub struct TurnInputs {
    /// The new message, taken out of the client's prompt.
    pub latest: String,
    /// The stored messages put before it in the model's input.
    pub history: Vec<crate::job_processor::Message>,
    /// The session's context reuse owner, when reuse applies.
    pub owner: Option<crate::inference::session_reuse::ReuseOwner>,
    /// False only for an aside (plan D22j): the turn is not stored.
    pub store_turn: bool,
    /// The history is a chosen window: every message of it is rendered. False
    /// = the prompt builder renders the last 10 of it.
    pub windowed: bool,
    /// Messages stored for the session when the prompt was built: after a cut
    /// on going back, before this turn is added. `Some(0)` = the host holds
    /// nothing for the session. `None` when there is no session, or for an
    /// aside (it is answered without the stored conversation by design).
    pub held: Option<usize>,
    /// HC1 (plan D7): the summary of the stored messages before the window,
    /// put in front of the first user turn of the prompt. `None` = none.
    pub summary: Option<String>,
    /// HC1: how many stored messages `summary` stands for (0 without one).
    pub summarised: usize,
    /// HC1 (plan D11): a summary this turn needs and nobody has written yet.
    /// The caller writes it ([`ApiServer::write_history_summary`]) and hands
    /// the result to [`TurnInputs::with_written_summary`]; a caller that
    /// does not simply runs the turn without one.
    pub pending_summary: Option<crate::api::history_compaction::PendingSummary>,
    /// NV3 (plan D7, D8): the turn's images, when the requested model has a
    /// projector (`None` on every other host and model: today's turn).
    pub native: Option<crate::api::native_turn::NativeTurn>,
    /// KA1 (plan D8, D12): the kept block and the report, exactly when
    /// keeping applies to the turn (`None`: 8.77.0's turn, no arrays).
    pub kept: Option<crate::api::history_attachments::KeptTurn>,
}

impl TurnInputs {
    /// How many of the `held` messages are in the model's input: always the
    /// most recent ones, in one unbroken run. `None` exactly when `held` is.
    /// The turn after its pending summary was written (`Some`) or could not
    /// be (`None`): the window is the same either way.
    pub fn with_written_summary(mut self, written: Option<String>) -> Self {
        if let Some(pending) = self.pending_summary.take() {
            if written.is_some() {
                self.summarised = pending.to;
                self.summary = written;
            }
        }
        self
    }

    pub fn used(&self) -> Option<usize> {
        self.held.map(|_| {
            if self.windowed {
                self.history.len()
            } else {
                self.history.len().min(crate::utils::context::LAST_TEN_RULE)
            }
        })
    }
}

/// Tokens kept free for web search results when the history window is chosen
/// (D24): the handler puts up to 8,000 characters of them in front of the
/// message afterwards.
pub const WEB_SEARCH_RESERVE_TOKENS: usize = 4096;

/// The `usage` object of a `stream_end` frame. From 8.67.6 (plan D24) it
/// carries `history_messages_held` and `history_messages_used` when the turn
/// has them (`TurnInputs::held`, `TurnInputs::used`): a stored message is one
/// user turn or one reply; the used ones are always the most recent of the
/// held ones. Fewer used than held = the model did not see the start of the
/// conversation.
pub fn stream_usage_json(
    cu: &crate::inference::ContextUsage,
    history_view: Option<(usize, usize)>,
) -> serde_json::Value {
    let mut usage = serde_json::json!({
        "prompt_tokens": cu.prompt_tokens,
        "completion_tokens": cu.completion_tokens,
        "total_tokens": cu.total_tokens,
        "context_window_size": cu.context_window_size
    });
    if let Some((held, used)) = history_view {
        usage["history_messages_held"] = serde_json::json!(held);
        usage["history_messages_used"] = serde_json::json!(used);
    }
    usage
}

pub struct ApiServer {
    config: ApiConfig,
    addr: SocketAddr,
    node: Arc<RwLock<Option<Node>>>,
    engine: Arc<RwLock<Option<Arc<LlmEngine>>>>,
    default_model_id: Arc<RwLock<String>>,
    rate_limiter: Arc<RateLimiter>,
    circuit_breaker: Arc<CircuitBreaker>,
    connection_pool: Arc<ConnectionPool>,
    active_connections: Arc<RwLock<HashMap<String, usize>>>,
    metrics: Arc<RwLock<Metrics>>,
    token_tracker: Arc<TokenTracker>,
    checkpoint_manager: Arc<RwLock<Option<Arc<CheckpointManager>>>>,
    /// SCI-C D15: work in flight and live connections per job.
    job_work: Arc<crate::api::job_work::JobWork>,
    /// SCI-C D19(d): stored transcode results, for a fetch after a drop. `None`
    /// when no store could be opened; session transcodes are then refused.
    transcode_results:
        Arc<std::sync::RwLock<Option<Arc<crate::transcoder::result_store::ResultStore>>>>,
    /// SCI-C D17: cancels the running expiry sweeper (one per checkpoint manager).
    expiry_sweeper: Arc<std::sync::Mutex<Option<tokio_util::sync::CancellationToken>>>,
    /// UKH1 U10: cancels the session context sweeper and settle-release
    /// tasks (started with the engine, only when reuse is enabled).
    session_context_tasks: Arc<std::sync::Mutex<Option<tokio_util::sync::CancellationToken>>>,
    /// UKH1 U11 (plan D23): cancels the two tasks that remove a settled
    /// job's entries from the session store (started with the server, on
    /// every host).
    session_history_tasks: Arc<std::sync::Mutex<Option<tokio_util::sync::CancellationToken>>>,
    /// 8.63.0: sessions the node has decided to settle. Shared with the
    /// checkpoint manager (`CheckpointManager::with_settled_sessions`).
    settled_sessions: Arc<crate::api::session_settled::SettledSessions>,
    session_key_store: Arc<SessionKeyStore>,
    /// UKH1: bearer token for `GET /v1/sessions/active` (ACTIVE_SESSIONS_TOKEN);
    /// `None` = the route answers 404.
    active_sessions_token: Option<String>,
    /// D21: images per chat message (`MAX_IMAGES_PER_MESSAGE`, default 8).
    max_images_per_message: usize,
    /// HC1: `SESSION_HISTORY_COMPACTION` and its time limit.
    history_compaction: crate::api::history_compaction::CompactionSettings,
    /// NV3/NV4: native image input's limits, the host-wide count of held
    /// image bytes, the decode permits and the `/v1/ws` size limit.
    native_images: crate::api::native_turn::NativeImageHost,
    node_private_key: Option<[u8; 32]>,
    embedding_model_manager: Arc<RwLock<Option<Arc<crate::embeddings::EmbeddingModelManager>>>>,
    vision_model_manager: Arc<RwLock<Option<Arc<crate::vision::VisionModelManager>>>>,
    search_service: Arc<RwLock<Option<Arc<crate::search::SearchService>>>>,
    diffusion_client: Arc<RwLock<Option<Arc<crate::diffusion::DiffusionClient>>>>,
    image_gen_tracker: Arc<crate::diffusion::billing::ImageGenerationTracker>,
    image_gen_rate_limiter: Arc<crate::diffusion::ImageGenerationRateLimiter>,
    transcoder_client: Arc<RwLock<Option<Arc<crate::transcoder::TranscoderClient>>>>,
    transcoding_tracker: Arc<crate::transcoder::billing::TranscodingTracker>,
    /// Host-reachable seam-#2 moderation verdicts (job_id → result). Absent ⇒ HOLD.
    moderation_store: Arc<crate::moderation::verdict_store::VerdictStore>,
    /// Dark-launch switch (MODERATION_ENFORCE) for the transcode moderation gate.
    /// Default off so merging the gate doesn't brick transcoding before seam #1 is
    /// wired; the gate logic itself is always fail-closed when this is on.
    moderation_enforce: bool,
    /// Encrypted, append-only-audited evidence store for matched material (B6).
    moderation_quarantine: Arc<std::sync::Mutex<crate::moderation::csam::quarantine::Quarantine>>,
    /// NCMEC report sink (mock at launch; the real CyberTipline client swaps in at go-live).
    moderation_report_sink: Arc<dyn crate::moderation::csam::report::ReportSink + Send + Sync>,
    /// Moderation observability counters (§8 #7).
    moderation_metrics: Arc<crate::monitoring::moderation_metrics::ModerationMetrics>,
    /// Seam-#1 `task_id → job_id` map (the transcoder's own task id → the node's u64
    /// job id). Recorded at transcode submit; an unknown `task_id` at
    /// `/v1/moderate/frames` ⇒ 404 ⇒ the transcoder HOLDs (fail-closed). In-memory
    /// like `moderation_store` (a node restart loses it ⇒ unknown ⇒ hold).
    moderation_task_jobs: Arc<std::sync::Mutex<HashMap<String, u64>>>,
    /// Shared secret authenticating `/v1/moderate/frames` (MODERATION_INGEST_TOKEN).
    /// `None`/empty ⇒ every frame POST is rejected (401): an unset secret never means
    /// "accept all" (fail-closed, R3-C1).
    moderation_ingest_token: Option<String>,
    /// The resolved match state both moderation builders serve from (WP-N2):
    /// operator lists from `MODERATION_LIST_FILE`/`MODERATION_OWNHASH_FILE`,
    /// loaded once at startup; without them, the fail-closed default triple.
    frames_match_state: crate::moderation::csam::listfile::FramesMatchState,
    /// `Some(reason)` when a set list env var failed to load (rule 1: the node
    /// starts DEGRADED — fail-closed default — never dies on a broken file).
    /// Surfaced via `health_check()` so degradation is not boot-log archaeology.
    moderation_list_degraded: Option<String>,
    transcoding_rate_limiter: Arc<crate::transcoder::rate_limiter::TranscodingRateLimiter>,
    sidecar_capacity_cache: Arc<crate::transcoder::capacity::CachedSidecarStatus>,
    // LTX 2.3 generation sidecar (mirror of the transcoder fields).
    ltx_client: Arc<RwLock<Option<Arc<crate::ltx::ComfyClient>>>>,
    /// AI provenance (AP2, D10/D18): the signer client + pinned ffmpeg; None ⇒ LTX jobs are refused at accept.
    provenance: Arc<RwLock<Option<Arc<crate::ltx::provenance::Runtime>>>>,
    /// VFX Passes D3: the relight sidecar client (same ComfyUI-shaped transport), its admission config and pins.
    relight_client: Arc<RwLock<Option<Arc<crate::ltx::ComfyClient>>>>,
    admit_cfg: Arc<RwLock<crate::ltx::relight::AdmitCfg>>,
    relight_pins: Arc<RwLock<Option<crate::ltx::relight::RelightPins>>>,
    ltx_template_store: Arc<RwLock<Option<Arc<crate::ltx::TemplateStore>>>>,
    /// Training M0 seams (None until TRAIN_ENABLED wiring at startup).
    training_deps: Arc<RwLock<Option<Arc<crate::training::core::TrainingDeps>>>>,
    ltx_tracker: Arc<crate::ltx::billing::LtxTracker>,
    ltx_rate_limiter: Arc<crate::ltx::rate_limiter::LtxRateLimiter>,
    /// VRAM admission: `MAX_CONCURRENT_GENERATIONS` slots. ComfyUI has no status
    /// endpoint, so LTX gates locally rather than via the transcoder capacity cache.
    ltx_semaphore: Arc<tokio::sync::Semaphore>,
    /// Content checks on the video path (IMPLEMENTATION-CONTENT-CHECKS-LTX.md). `off` until main installs the
    /// configured one. A std lock: the pre-accept gates read it without awaiting (D2).
    content_checks: Arc<std::sync::RwLock<crate::ltx::checks::ContentChecks>>,
    auto_image_routing: bool,
    /// FC1.6: platform vault depositor addresses (lowercase). EMPTY (the
    /// default) ⇒ the vault-session auth gate is skipped entirely — every
    /// current deployment behaves exactly as before.
    fiat_vault_addresses: Vec<String>,
    /// FC1.6: the credits backend's AUTH key address (NOT its funds key).
    /// None ⇒ POST /v1/session-auth 404s (pre-hardening shape).
    /// FC1.6: the addresses whose signatures authorise a client for a vault-paid
    /// session. A SET, not one: each platform funding sessions on this node signs
    /// with its OWN key, and no platform should ever hold another's. Empty = the
    /// feature is off and POST /v1/session-auth 404s.
    fiat_backend_auth_addresses: Vec<String>,
    /// FC1.6: jobId → backend-authorised client address (in-memory; a restart
    /// clears it and the helper simply re-presents before its next submit).
    session_auth_store: Arc<crate::api::session_auth::SessionAuthStore>,
    /// FC1.6: jobId -> depositor, so the gate does not re-read the chain
    /// (and cannot be tripped by one flaky RPC) on every session init.
    session_depositor_cache: Arc<crate::api::session_auth::DepositorCache>,
    /// PP1 (PP-D1): `PAYER_PROOF_REQUIRED`, parsed in `new` before the HTTP
    /// copy is made, copied in `clone_for_http`.
    payer_proof_required: bool,
    /// PP1 (PP-D4, PP-D8): the proof reads' bound and cache, shared by clones.
    proof_gate: Arc<std::sync::Mutex<crate::api::payer_proof::ProofGate>>,
    session_store: Arc<RwLock<crate::api::websocket::session_store::SessionStore>>,
    shutdown_tx: Option<oneshot::Sender<()>>,
    /// The HTTP serve task, so `shutdown` can wait (bounded) for the listener
    /// to close instead of only signalling it.
    server_task: Option<tokio::task::JoinHandle<()>>,
    listener: Option<tokio::net::TcpListener>,
}

#[derive(Default)]
struct Metrics {
    total_requests: u64,
    total_errors: u64,
    request_durations: Vec<Duration>,
}

/// Session key metrics for monitoring
#[derive(Debug, Clone)]
pub struct SessionKeyMetrics {
    pub active_sessions: usize,
}

/// FC1.6 depositor read: attempts and the unit backoff between them (linear:
/// 250 ms × attempt). Ten tries span ≈ 11 s: enough for a public-RPC blip AND
/// for a just-opened session to become visible to a lagging RPC (NM1 D25: a
/// zero depositor is retried, never accepted), while a genuinely unreachable
/// chain still refuses — inside the SDK's 30 s session-init wait only when each
/// failed read returns quickly (`query_session_depositor` has no timeout of its
/// own; a hanging RPC was already unbounded before D25). Fail closed either way.
const DEPOSITOR_READ_ATTEMPTS: u32 = 10;
const DEPOSITOR_READ_BACKOFF: std::time::Duration = std::time::Duration::from_millis(250);

impl ApiServer {
    pub fn new_for_test() -> Self {
        let config = ApiConfig::default();
        let addr = "127.0.0.1:0".parse().unwrap();

        let session_store_config =
            crate::api::websocket::session_store::SessionStoreConfig::default();
        let session_store = Arc::new(RwLock::new(
            crate::api::websocket::session_store::SessionStore::new(session_store_config),
        ));

        let checkpoint_manager_slot = Arc::new(RwLock::new(None));
        let ltx_tracker_slot = Arc::new(crate::ltx::billing::LtxTracker::new());
        let server = ApiServer {
            config,
            addr,
            node: Arc::new(RwLock::new(None)),
            engine: Arc::new(RwLock::new(None)),
            default_model_id: Arc::new(RwLock::new("test-model".to_string())),
            rate_limiter: Arc::new(RateLimiter::new(100)),
            circuit_breaker: Arc::new(CircuitBreaker::new(5, Duration::from_secs(60))),
            connection_pool: Arc::new(ConnectionPool::new_for_test(PoolConfig::default())),
            active_connections: Arc::new(RwLock::new(HashMap::new())),
            metrics: Arc::new(RwLock::new(Metrics {
                total_requests: 0,
                total_errors: 0,
                request_durations: Vec::new(),
            })),
            token_tracker: Arc::new(TokenTracker::new()),
            checkpoint_manager: checkpoint_manager_slot.clone(),
            job_work: job_work_for(&checkpoint_manager_slot, &ltx_tracker_slot),
            transcode_results: Arc::new(std::sync::RwLock::new(None)),
            expiry_sweeper: Arc::new(std::sync::Mutex::new(None)),
            session_context_tasks: Arc::new(std::sync::Mutex::new(None)),
            session_history_tasks: Arc::new(std::sync::Mutex::new(None)),
            settled_sessions: Arc::new(crate::api::session_settled::SettledSessions::new()),
            session_key_store: Arc::new(SessionKeyStore::new()),
            active_sessions_token: None,
            max_images_per_message: crate::api::image_input::DEFAULT_MAX_IMAGES_PER_MESSAGE,
            history_compaction: Default::default(),
            native_images: crate::api::native_turn::NativeImageHost::new(
                &crate::inference::llama_settings::VisionSettings::default(),
                crate::api::native_turn::DEFAULT_WS_MAX_MESSAGE_BYTES,
            ),
            node_private_key: None,
            embedding_model_manager: Arc::new(RwLock::new(None)),
            vision_model_manager: Arc::new(RwLock::new(None)),
            search_service: Arc::new(RwLock::new(None)),
            diffusion_client: Arc::new(RwLock::new(None)),
            image_gen_tracker: Arc::new(crate::diffusion::billing::ImageGenerationTracker::new()),
            image_gen_rate_limiter: Arc::new(crate::diffusion::ImageGenerationRateLimiter::new(10)),
            transcoder_client: Arc::new(RwLock::new(None)),
            transcoding_tracker: Arc::new(crate::transcoder::billing::TranscodingTracker::new()),
            moderation_store: Arc::new(crate::moderation::verdict_store::VerdictStore::new()),
            moderation_enforce: false,
            moderation_quarantine: Arc::new(std::sync::Mutex::new(
                crate::moderation::csam::quarantine::Quarantine::new(
                    b"test-quarantine-key".to_vec(),
                    90,
                ),
            )),
            moderation_report_sink: Arc::new(crate::moderation::csam::report::MockReportSink::new()),
            moderation_metrics: Arc::new(
                crate::monitoring::moderation_metrics::ModerationMetrics::new(),
            ),
            moderation_task_jobs: Arc::new(std::sync::Mutex::new(HashMap::new())),
            moderation_ingest_token: None,
            // NEVER reads env: tests/moderation/test_frames_state.rs pins this
            // snapshot as fail-closed Unavailable (R11) — env leakage here
            // would break that pin and the asset-path 503 pins.
            frames_match_state:
                crate::moderation::csam::listfile::FramesMatchState::fail_closed_default(),
            moderation_list_degraded: None,
            transcoding_rate_limiter: Arc::new(
                crate::transcoder::rate_limiter::TranscodingRateLimiter::new(3),
            ),
            sidecar_capacity_cache: Arc::new(
                crate::transcoder::capacity::CachedSidecarStatus::new(Duration::from_secs(2)),
            ),
            ltx_client: Arc::new(RwLock::new(None)),
            provenance: Arc::new(RwLock::new(None)),
            relight_client: Arc::new(RwLock::new(None)),
            admit_cfg: Arc::new(RwLock::new(crate::ltx::relight::AdmitCfg::from_env())),
            relight_pins: Arc::new(RwLock::new(crate::ltx::relight::RelightPins::from_env())),
            ltx_template_store: Arc::new(RwLock::new(None)),
            training_deps: Arc::new(RwLock::new(None)),
            ltx_tracker: ltx_tracker_slot.clone(),
            ltx_rate_limiter: Arc::new(crate::ltx::rate_limiter::LtxRateLimiter::new(3)),
            ltx_semaphore: Arc::new(tokio::sync::Semaphore::new(1)),
            content_checks: Arc::new(std::sync::RwLock::new(
                crate::ltx::checks::ContentChecks::off(),
            )),
            auto_image_routing: false,
            fiat_vault_addresses: Vec::new(),
            fiat_backend_auth_addresses: Vec::new(),
            session_auth_store: Arc::new(std::sync::Mutex::new(HashMap::new())),
            session_depositor_cache: Arc::new(std::sync::Mutex::new(HashMap::new())),
            payer_proof_required: false,
            proof_gate: Arc::new(std::sync::Mutex::new(
                crate::api::payer_proof::ProofGate::new(),
            )),
            session_store,
            shutdown_tx: None,
            server_task: None,
            listener: None,
        };
        // RG1 (plan D2): the close grace, from the same two handles.
        server.job_work.install_close_grace(
            close_completer_for(&checkpoint_manager_slot, &ltx_tracker_slot),
            crate::api::job_work::JobWork::close_grace_from_env(),
        );
        server.start_session_history_tasks();
        server
    }

    pub async fn new(config: ApiConfig) -> Result<Self> {
        // Version stamp for deployment verification
        eprintln!("BUILD VERSION: {}", crate::version::VERSION);
        info!("🚀 API Server {} started", crate::version::VERSION);
        let (rp, fp, pp, pln) = crate::inference::get_penalty_defaults();
        info!(
            "🎛️ Penalty defaults: repeat={}, frequency={}, presence={}, last_n={}",
            rp, fp, pp, pln
        );

        // Parse the address
        let addr: SocketAddr = config.listen_addr.parse()?;

        // Bind to the address
        let listener = tokio::net::TcpListener::bind(addr).await?;
        let actual_addr = listener.local_addr()?;

        let pool_config = PoolConfig {
            min_connections: 2,
            max_connections: config.max_connections,
            connection_timeout: config.request_timeout,
            idle_timeout: config.connection_idle_timeout,
            ..Default::default()
        };

        let connection_pool = Arc::new(ConnectionPool::new(pool_config).await?);

        // Extract node private key for encrypted sessions (Phase 6.2.1, Sub-phase 6.2)
        // If HOST_PRIVATE_KEY is not set, node will operate in plaintext-only mode
        let node_private_key = match crate::crypto::extract_node_private_key() {
            Ok(key) => {
                info!("🔐 Node private key loaded - encrypted sessions enabled");
                Some(key)
            }
            Err(e) => {
                warn!("⚠️ Failed to load node private key: {}", e);
                warn!("   Node will operate in plaintext-only mode");
                warn!("   Set HOST_PRIVATE_KEY environment variable to enable encrypted sessions");
                None
            }
        };

        // SCI-C D19(d): the transcode result store, keyed from the host key.
        // A store that cannot open leaves session transcodes refused.
        let transcode_results = match node_private_key.as_ref() {
            Some(key) => match crate::transcoder::result_store::ResultStore::open_from_env(key) {
                Ok(store) => {
                    info!(
                        "[SCI-C] transcode result store open ({} record(s))",
                        store.len()
                    );
                    Some(store)
                }
                Err(e) => {
                    error!(
                        "[SCI-C] transcode result store unavailable: {e:#}; session transcodes will be refused (set TRANSCODE_RESULT_DIR to a writable directory)"
                    );
                    None
                }
            },
            None => None,
        };

        // Initialize session store for RAG functionality
        let session_store_config = crate::api::websocket::session_store::SessionStoreConfig {
            max_sessions: 1000,
            cleanup_interval_seconds: 300,
            enable_metrics: true,
            enable_persistence: false,
        };
        let session_store = Arc::new(RwLock::new(
            crate::api::websocket::session_store::SessionStore::new(session_store_config),
        ));

        // WP-N2 operator lists — TWO steps so the one fatal case is structurally
        // separate from the degradable one (a single anyhow::Result cannot
        // discriminate degrade-vs-die). Step 1: the PDQ knob. Its error
        // propagates and the node exits (rule 1's ONLY fatal case: static
        // misconfig no race can produce).
        let frames_max_distance = crate::moderation::csam::listfile::resolve_pdq_max_distance()?;
        // Step 2: file loading. Every error is caught UNCONDITIONALLY (both
        // enforce states, rule 1): a broken list file degrades — fail-closed
        // default, ERROR log, /health issue — it never kills the node (the
        // enforcement outcome is identical to dying: everything holds).
        let (frames_match_state, moderation_list_degraded) =
            match crate::moderation::csam::listfile::FramesMatchState::from_env_files(
                frames_max_distance,
            ) {
                Ok(state) => (state, None),
                Err(e) => {
                    error!(
                        "moderation list degraded: {e:#} — starting fail-closed \
                         (all transcodes will HOLD)"
                    );
                    // /health is UNAUTHENTICATED: surface the root cause only —
                    // the full chain (operator filesystem path) stays in the log.
                    let issue = format!("moderation list degraded: {}", e.root_cause());
                    let state = crate::moderation::csam::listfile::FramesMatchState {
                        max_distance: frames_max_distance,
                        ..crate::moderation::csam::listfile::FramesMatchState::fail_closed_default()
                    };
                    (state, Some(issue))
                }
            };

        // PP1 (PP-D1, R1): parsed HERE, before the HTTP copy is made below; a
        // value that is neither true nor false stops the node.
        let payer_proof_required = crate::api::payer_proof_gate::parse_flag(
            std::env::var(crate::api::payer_proof_gate::FLAG_ENV)
                .ok()
                .as_deref(),
        )
        .map_err(|e| anyhow::anyhow!(e))?;

        let checkpoint_manager_slot = Arc::new(RwLock::new(None));
        let ltx_tracker_slot = Arc::new(crate::ltx::billing::LtxTracker::new());
        let mut server = Self {
            addr: actual_addr,
            node: Arc::new(RwLock::new(None)),
            engine: Arc::new(RwLock::new(None)),
            default_model_id: Arc::new(RwLock::new("tiny-vicuna".to_string())),
            rate_limiter: Arc::new(RateLimiter::new(config.rate_limit_per_minute)),
            circuit_breaker: Arc::new(CircuitBreaker::new(
                config.circuit_breaker_threshold,
                config.circuit_breaker_timeout,
            )),
            connection_pool,
            active_connections: Arc::new(RwLock::new(HashMap::new())),
            metrics: Arc::new(RwLock::new(Metrics::default())),
            token_tracker: Arc::new(TokenTracker::new()),
            checkpoint_manager: checkpoint_manager_slot.clone(),
            job_work: job_work_for(&checkpoint_manager_slot, &ltx_tracker_slot),
            transcode_results: Arc::new(std::sync::RwLock::new(transcode_results)),
            expiry_sweeper: Arc::new(std::sync::Mutex::new(None)),
            session_context_tasks: Arc::new(std::sync::Mutex::new(None)),
            session_history_tasks: Arc::new(std::sync::Mutex::new(None)),
            settled_sessions: Arc::new(crate::api::session_settled::SettledSessions::new()),
            session_key_store: Arc::new(SessionKeyStore::new()),
            max_images_per_message: crate::api::image_input::max_images_per_message_from_env(
                std::env::var("MAX_IMAGES_PER_MESSAGE").ok(),
            ),
            // HC1: a value that is neither true nor false stops the node here
            history_compaction: crate::api::history_compaction::CompactionSettings::from_env()?,
            // NV3/NV4: malformed image limits or WS_MAX_MESSAGE_BYTES stop the node here
            native_images: crate::api::native_turn::NativeImageHost::new(
                &crate::inference::llama_settings::VisionSettings::from_lookup(&|k: &str| {
                    std::env::var(k).ok()
                })?,
                crate::api::native_turn::ws_max_message_bytes_from_env(
                    std::env::var("WS_MAX_MESSAGE_BYTES").ok().as_deref(),
                )
                .map_err(|e| anyhow::anyhow!(e))?,
            ),
            active_sessions_token: active_sessions_token_from_env(
                std::env::var("ACTIVE_SESSIONS_TOKEN").ok(),
            ),
            node_private_key,
            embedding_model_manager: Arc::new(RwLock::new(None)),
            vision_model_manager: Arc::new(RwLock::new(None)),
            search_service: Arc::new(RwLock::new(None)),
            diffusion_client: Arc::new(RwLock::new(None)),
            image_gen_tracker: Arc::new(crate::diffusion::billing::ImageGenerationTracker::new()),
            image_gen_rate_limiter: Arc::new(crate::diffusion::ImageGenerationRateLimiter::new(
                std::env::var("IMAGE_GEN_RATE_LIMIT")
                    .ok()
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(5),
            )),
            transcoder_client: Arc::new(RwLock::new(None)),
            transcoding_tracker: Arc::new(crate::transcoder::billing::TranscodingTracker::new()),
            moderation_store: Arc::new(crate::moderation::verdict_store::VerdictStore::new()),
            moderation_enforce: std::env::var("MODERATION_ENFORCE")
                .map(|v| v == "true" || v == "1")
                .unwrap_or(false),
            moderation_quarantine: Arc::new(std::sync::Mutex::new(
                crate::moderation::csam::quarantine::Quarantine::new(
                    std::env::var("MODERATION_QUARANTINE_KEY")
                        .map(|s| s.into_bytes())
                        .unwrap_or_else(|_| b"launch-quarantine-key".to_vec()),
                    90,
                ),
            )),
            moderation_report_sink: Arc::new(crate::moderation::csam::report::MockReportSink::new()),
            moderation_metrics: Arc::new(
                crate::monitoring::moderation_metrics::ModerationMetrics::new(),
            ),
            moderation_task_jobs: Arc::new(std::sync::Mutex::new(HashMap::new())),
            // Unset OR empty ⇒ None ⇒ /v1/moderate/frames rejects every POST (401).
            moderation_ingest_token: std::env::var("MODERATION_INGEST_TOKEN")
                .ok()
                .filter(|s| !s.is_empty()),
            frames_match_state,
            moderation_list_degraded,
            transcoding_rate_limiter: Arc::new(
                crate::transcoder::rate_limiter::TranscodingRateLimiter::new(
                    std::env::var("TRANSCODE_RATE_LIMIT")
                        .ok()
                        .and_then(|v| v.parse().ok())
                        .unwrap_or(3),
                ),
            ),
            sidecar_capacity_cache: Arc::new(
                crate::transcoder::capacity::CachedSidecarStatus::new(Duration::from_secs(2)),
            ),
            ltx_client: Arc::new(RwLock::new(None)),
            provenance: Arc::new(RwLock::new(None)),
            relight_client: Arc::new(RwLock::new(None)),
            admit_cfg: Arc::new(RwLock::new(crate::ltx::relight::AdmitCfg::from_env())),
            relight_pins: Arc::new(RwLock::new(crate::ltx::relight::RelightPins::from_env())),
            ltx_template_store: Arc::new(RwLock::new(None)),
            training_deps: Arc::new(RwLock::new(None)),
            ltx_tracker: ltx_tracker_slot.clone(),
            ltx_rate_limiter: Arc::new(crate::ltx::rate_limiter::ltx_rate_limiter()),
            ltx_semaphore: Arc::new(tokio::sync::Semaphore::new(
                std::env::var("MAX_CONCURRENT_GENERATIONS")
                    .ok()
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(1),
            )),
            content_checks: Arc::new(std::sync::RwLock::new(
                crate::ltx::checks::ContentChecks::off(),
            )),
            auto_image_routing: match std::env::var("AUTO_IMAGE_ROUTING") {
                Ok(v) => v == "true",
                Err(_) => std::env::var("DIFFUSION_ENDPOINT")
                    .map(|v| !v.is_empty())
                    .unwrap_or(false),
            },
            // FC1.6 (same optional-env posture as MODERATION_INGEST_TOKEN):
            // unset ⇒ feature off ⇒ behaviour identical to pre-FC1.6 builds.
            fiat_vault_addresses: std::env::var("FIAT_VAULT_ADDRESSES")
                .unwrap_or_default()
                .split(',')
                .map(|a| a.trim().to_lowercase())
                .filter(|a| !a.is_empty())
                .collect(),
            // Comma-separated, so one deployment can serve several platforms.
            // A single value is still valid, so existing configuration is unchanged.
            fiat_backend_auth_addresses: std::env::var("FIAT_BACKEND_AUTH_ADDRESS")
                .ok()
                .map(|raw| {
                    raw.split(',')
                        .map(|a| a.trim().to_lowercase())
                        .filter(|a| !a.is_empty())
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default(),
            session_auth_store: Arc::new(std::sync::Mutex::new(HashMap::new())),
            session_depositor_cache: Arc::new(std::sync::Mutex::new(HashMap::new())),
            payer_proof_required,
            proof_gate: Arc::new(std::sync::Mutex::new(
                crate::api::payer_proof::ProofGate::new(),
            )),
            session_store,
            shutdown_tx: None,
            server_task: None,
            listener: Some(listener),
            config,
        };

        // WP-N2 startup visibility (rules 1a-iii + §1): one line for every
        // state, so the operator learns the list situation from the boot log,
        // not from customer complaints.
        {
            let st = &server.frames_match_state;
            // Deliberately `Loaded`, NOT `require_available()` (which also
            // passes Stale): rule 1a-iii's condition is "no list source
            // yielded a Loaded snapshot", and the operator-load path can only
            // produce Loaded or Unavailable. Revisit if D7 stale-reuse lands.
            let loaded = matches!(
                st.snapshot.state,
                crate::moderation::csam::hashlist::ListState::Loaded
            );
            info!(
                "moderation lists: {} (sha256 {}, pdq {}, list-fp {:016x}) + ownhash {} — max_distance {}",
                if loaded { "loaded" } else { "unavailable (fail-closed)" },
                st.snapshot.sha256.len(),
                st.snapshot.pdq.len(),
                st.snapshot.version,
                st.ownhash.len(),
                st.max_distance
            );
            if !loaded && !st.ownhash.is_empty() {
                warn!(
                    "own-hash list loaded WITHOUT an operator list: own-hash can only BLOCK \
                     listed content, it cannot clear anything — all non-listed content will HOLD \
                     until MODERATION_LIST_FILE provides a loaded list"
                );
            }
            // §6 huge-file row: the match state is cloned per scan request, so
            // an NCMEC-scale list on this deploy-time path costs ~MBs of
            // alloc/copy per request. Operator lists are meant to be small.
            let total_entries = st.snapshot.sha256.len() + st.snapshot.pdq.len() + st.ownhash.len();
            if total_entries >= 100_000 {
                warn!(
                    "moderation lists hold {} entries — this deploy-time file path clones the \
                     full state per scan request; lists of this scale belong on the encrypted \
                     NCMEC store path",
                    total_entries
                );
            }
            // Same truthiness as the moderation_enforce field init ("true"/"1").
            if server.moderation_enforce && !loaded {
                warn!(
                    "MODERATION_ENFORCE is on but no moderation list is Loaded — \
                     100% of transcodes will HOLD until a list loads or enforcement is turned off"
                );
            }
        }

        // RG1 (plan D2): the close grace, from the same two handles.
        server.job_work.install_close_grace(
            close_completer_for(&checkpoint_manager_slot, &ltx_tracker_slot),
            crate::api::job_work::JobWork::close_grace_from_env(),
        );

        // U11: a settled job's conversation leaves memory, on every host.
        server.start_session_history_tasks();

        // PP1 (PP-D9): what the switch means on this host, said once.
        if server.payer_proof_required {
            info!("[PP1] payer proof required on wallet-paid sessions");
            if std::env::var("HOST_PRIVATE_KEY").is_err() {
                warn!("[PP1] no HOST_PRIVATE_KEY, so no checkpoint manager will be set: every wallet-paid session init will be refused PAYER_PROOF_CHECK_FAILED");
            }
            if server.fiat_vault_addresses.is_empty() {
                warn!("[PP1] no FIAT_VAULT_ADDRESSES: card sessions cannot be opened on this host");
            }
        }

        // Start the HTTP server in the background
        server.start_http_server().await;

        Ok(server)
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    async fn start_http_server(&mut self) {
        if let Some(listener) = self.listener.take() {
            let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
            self.shutdown_tx = Some(shutdown_tx);

            let server = self.clone_for_http();

            self.server_task = Some(tokio::spawn(async move {
                let app = Self::create_router(server);

                let serve_future = axum::serve(listener, app).with_graceful_shutdown(async move {
                    let _ = shutdown_rx.await;
                });

                let _ = serve_future.await;
            }));
        }
    }

    fn clone_for_http(&self) -> Arc<Self> {
        Arc::new(Self {
            config: self.config.clone(),
            addr: self.addr,
            node: self.node.clone(),
            engine: self.engine.clone(),
            default_model_id: self.default_model_id.clone(),
            rate_limiter: self.rate_limiter.clone(),
            circuit_breaker: self.circuit_breaker.clone(),
            connection_pool: self.connection_pool.clone(),
            active_connections: self.active_connections.clone(),
            metrics: self.metrics.clone(),
            token_tracker: self.token_tracker.clone(),
            checkpoint_manager: self.checkpoint_manager.clone(),
            job_work: self.job_work.clone(),
            transcode_results: self.transcode_results.clone(),
            expiry_sweeper: self.expiry_sweeper.clone(),
            session_context_tasks: self.session_context_tasks.clone(),
            session_history_tasks: self.session_history_tasks.clone(),
            settled_sessions: self.settled_sessions.clone(),
            session_key_store: self.session_key_store.clone(),
            active_sessions_token: self.active_sessions_token.clone(),
            max_images_per_message: self.max_images_per_message,
            history_compaction: self.history_compaction,
            // shares the host-wide image count and the decode permits
            native_images: self.native_images.clone(),
            node_private_key: self.node_private_key,
            embedding_model_manager: self.embedding_model_manager.clone(),
            vision_model_manager: self.vision_model_manager.clone(),
            search_service: self.search_service.clone(),
            diffusion_client: self.diffusion_client.clone(),
            image_gen_tracker: self.image_gen_tracker.clone(),
            image_gen_rate_limiter: self.image_gen_rate_limiter.clone(),
            transcoder_client: self.transcoder_client.clone(),
            transcoding_tracker: self.transcoding_tracker.clone(),
            moderation_store: self.moderation_store.clone(),
            moderation_enforce: self.moderation_enforce,
            moderation_quarantine: self.moderation_quarantine.clone(),
            moderation_report_sink: self.moderation_report_sink.clone(),
            moderation_metrics: self.moderation_metrics.clone(),
            moderation_task_jobs: self.moderation_task_jobs.clone(),
            moderation_ingest_token: self.moderation_ingest_token.clone(),
            frames_match_state: self.frames_match_state.clone(),
            moderation_list_degraded: self.moderation_list_degraded.clone(),
            transcoding_rate_limiter: self.transcoding_rate_limiter.clone(),
            sidecar_capacity_cache: self.sidecar_capacity_cache.clone(),
            ltx_client: self.ltx_client.clone(),
            provenance: self.provenance.clone(),
            relight_client: self.relight_client.clone(),
            admit_cfg: self.admit_cfg.clone(),
            relight_pins: self.relight_pins.clone(),
            ltx_template_store: self.ltx_template_store.clone(),
            training_deps: self.training_deps.clone(),
            ltx_tracker: self.ltx_tracker.clone(),
            ltx_rate_limiter: self.ltx_rate_limiter.clone(),
            ltx_semaphore: self.ltx_semaphore.clone(),
            content_checks: self.content_checks.clone(),
            auto_image_routing: self.auto_image_routing,
            fiat_vault_addresses: self.fiat_vault_addresses.clone(),
            fiat_backend_auth_addresses: self.fiat_backend_auth_addresses.clone(),
            session_auth_store: self.session_auth_store.clone(),
            session_depositor_cache: self.session_depositor_cache.clone(),
            payer_proof_required: self.payer_proof_required,
            proof_gate: self.proof_gate.clone(),
            session_store: self.session_store.clone(),
            shutdown_tx: None,
            server_task: None,
            listener: None,
        })
    }

    pub fn set_node(&mut self, node: Node) {
        *self.node.blocking_write() = Some(node);
    }

    pub async fn set_engine(&self, engine: Arc<LlmEngine>) {
        *self.engine.write().await = Some(engine.clone());
        self.start_session_context_tasks(engine);
    }

    /// UKH1 U10 (plan D22f): with `LLAMA_SESSION_CONTEXT_REUSE=true`, start
    /// (or restart, for a new engine) the two tasks that drop a kept session
    /// context: on settlement of its job, and the sweep for idle contexts,
    /// closed connections and settled jobs. With reuse off nothing is started.
    fn start_session_context_tasks(&self, engine: Arc<LlmEngine>) {
        let mut slot = self
            .session_context_tasks
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        if let Some(previous) = slot.take() {
            previous.cancel();
        }
        if !engine.session_reuse_enabled() {
            return;
        }
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            warn!("[U10] no runtime to run the session context tasks");
            return;
        };
        let cancel = tokio_util::sync::CancellationToken::new();
        *slot = Some(cancel.clone());
        let idle = engine.session_reuse_idle();
        info!(
            "[U10] session context reuse on: idle drop after {} s, sweep every {} s",
            idle.as_secs(),
            crate::api::session_context_release::SWEEP_INTERVAL.as_secs()
        );
        runtime.spawn(crate::api::session_context_release::run_settled_release(
            engine.clone(),
            self.settled_sessions.clone(),
            cancel.clone(),
        ));
        runtime.spawn(crate::api::session_context_release::run_sweeper(
            engine,
            self.settled_sessions.clone(),
            idle,
            crate::api::session_context_release::SWEEP_INTERVAL,
            cancel,
        ));
    }

    /// UKH1 U11 (plan D23): start, once, the two tasks that remove a settled
    /// job's entries (history, vectors, settings) from the session store: on
    /// the settlement notice, and a sweep each minute. Always, on every
    /// host: they depend on no setting and on no engine. They read this
    /// server's own settled-session registry, the one the checkpoint manager
    /// announces into. Outside a runtime (a synchronous test) nothing starts.
    fn start_session_history_tasks(&self) {
        let mut slot = self
            .session_history_tasks
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        if slot.is_some() {
            return;
        }
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let cancel = tokio_util::sync::CancellationToken::new();
        *slot = Some(cancel.clone());
        runtime.spawn(
            crate::api::session_history_release::run_settled_history_release(
                self.session_store.clone(),
                self.settled_sessions.clone(),
                cancel.clone(),
            ),
        );
        runtime.spawn(crate::api::session_history_release::run_history_sweeper(
            self.session_store.clone(),
            self.settled_sessions.clone(),
            crate::api::session_history_release::HISTORY_SWEEP_INTERVAL,
            cancel,
        ));
    }

    /// UKH1 U10: drop every kept session context at an orderly stop. Bounded,
    /// so a running generation cannot hang the stop. Returns how many went.
    pub async fn release_session_contexts_for_shutdown(&self) -> usize {
        let engine = self.engine.read().await.clone();
        match engine {
            Some(engine) if engine.session_reuse_enabled() => {
                crate::api::session_context_release::release_all_for_shutdown(engine).await
            }
            _ => 0,
        }
    }

    /// The in-memory chat session store (per session id conversation history).
    pub fn session_store(
        &self,
    ) -> &Arc<RwLock<crate::api::websocket::session_store::SessionStore>> {
        &self.session_store
    }

    /// The engine slot, for a connection's
    /// [`ConnectionReuseGuard`](crate::api::session_context_release::ConnectionReuseGuard).
    pub fn engine_slot(&self) -> crate::api::session_context_release::EngineSlot {
        self.engine.clone()
    }

    /// What one encrypted WebSocket chat turn hands to inference: the new
    /// user message, the history to render, and (UKH1 U10) the reuse owner.
    ///
    /// The first four fields of [`ApiServer::session_turn`], which holds the
    /// rules (8.67.6: the whole-history window on every host; an owner only
    /// when context reuse applies). Kept for the tests written against it.
    ///
    /// The fourth value says whether the turn is stored in the session history
    /// afterwards: false only for an aside (plan D22j).
    #[allow(clippy::too_many_arguments)]
    pub async fn session_turn_inputs(
        &self,
        conn_id: &str,
        session_id: Option<&str>,
        state_key: Option<&crate::api::session_scope::StateKey>,
        job_id: Option<u64>,
        session_key: Option<&[u8; 32]>,
        adapter_free: bool,
        requested_model: &str,
        plaintext_prompt: &str,
        reuse_alive: &Arc<std::sync::atomic::AtomicBool>,
    ) -> (
        String,
        Vec<crate::job_processor::Message>,
        Option<crate::inference::session_reuse::ReuseOwner>,
        bool,
    ) {
        let turn = self
            .session_turn(
                conn_id,
                session_id,
                state_key,
                job_id,
                session_key,
                adapter_free,
                requested_model,
                plaintext_prompt,
                reuse_alive,
                0,
            )
            .await;
        (turn.latest, turn.history, turn.owner, turn.store_turn)
    }

    /// What an encrypted WebSocket chat turn is run with (8.67.6, plan D24).
    ///
    /// On EVERY host with a loaded model the stored conversation is read
    /// against the client's transcript (plans D22i, D22j) and the history is
    /// ALL the stored messages from [`stable_history_start`] on (plan D22d),
    /// chosen with exact token counts: `windowed` is true and the caller must
    /// render every message of `history`. Before 8.67.6 this was done only
    /// with session context reuse on; every other host rendered the last 10
    /// stored messages, so a document in the first message left the model's
    /// view after five exchanges.
    ///
    /// `owner` is set only when the engine has session context reuse on, this
    /// connection holds `session_key` for the session, a job id is known and
    /// the session has no LoRA adapter.
    ///
    /// If the counts cannot be had (no engine, model not loaded) the turn
    /// falls back to the last 20 stored messages, of which the prompt builder
    /// renders the last 10 (`windowed` false).
    #[allow(clippy::too_many_arguments)]
    pub async fn session_turn(
        &self,
        conn_id: &str,
        session_id: Option<&str>,
        state_key: Option<&crate::api::session_scope::StateKey>,
        job_id: Option<u64>,
        session_key: Option<&[u8; 32]>,
        adapter_free: bool,
        requested_model: &str,
        plaintext_prompt: &str,
        reuse_alive: &Arc<std::sync::atomic::AtomicBool>,
        reserve_tokens: usize,
    ) -> TurnInputs {
        self.session_turn_planned(
            conn_id,
            session_id,
            state_key,
            job_id,
            session_key,
            adapter_free,
            requested_model,
            plaintext_prompt,
            reuse_alive,
            reserve_tokens,
            None,
        )
        .await
    }

    /// [`session_turn`](Self::session_turn) with the client's per-prompt
    /// history compaction switch (HC1, 8.68.0, plan D1 to D4 and D10).
    ///
    /// With `SESSION_HISTORY_COMPACTION` off, or `history_compaction:
    /// Some(false)`, or a window under 8,192 tokens, this is 8.67.12's turn.
    /// Otherwise room for a summary is kept free when the window is chosen,
    /// and when stored messages are out of the window the turn carries the
    /// stored summary of them, or a `pending_summary` for the caller to
    /// write. Nothing slow happens here: the summary is never written in
    /// this call, so the caller can tell the client first.
    #[allow(clippy::too_many_arguments)]
    pub async fn session_turn_planned(
        &self,
        conn_id: &str,
        session_id: Option<&str>,
        state_key: Option<&crate::api::session_scope::StateKey>,
        job_id: Option<u64>,
        session_key: Option<&[u8; 32]>,
        adapter_free: bool,
        requested_model: &str,
        plaintext_prompt: &str,
        reuse_alive: &Arc<std::sync::atomic::AtomicBool>,
        reserve_tokens: usize,
        history_compaction: Option<bool>,
    ) -> TurnInputs {
        match self
            .session_turn_native(
                conn_id,
                session_id,
                state_key,
                job_id,
                session_key,
                adapter_free,
                requested_model,
                plaintext_prompt,
                reuse_alive,
                reserve_tokens,
                history_compaction,
                None,
            )
            .await
        {
            Ok(turn) => turn,
            // never without images
            Err(_) => unreachable!("a turn without native images is never refused"),
        }
    }

    /// [`session_turn_planned`](Self::session_turn_planned) for a model with
    /// a projector (NV3, plan D4, D7, D8, D9, D13). `new_images`: `None` =
    /// today's turn exactly (every host and model without a projector);
    /// `Some` = the new message's images, prepared and measured (possibly
    /// none). Then the stored images in the window are rendered with their
    /// messages, a regenerate carries the redone message's images over, the
    /// window counts every image's recorded tokens, and the session's image
    /// budget is checked (`SessionFull` refuses the turn, nothing billed).
    #[allow(clippy::too_many_arguments)]
    pub async fn session_turn_native(
        &self,
        conn_id: &str,
        session_id: Option<&str>,
        state_key: Option<&crate::api::session_scope::StateKey>,
        job_id: Option<u64>,
        session_key: Option<&[u8; 32]>,
        adapter_free: bool,
        requested_model: &str,
        plaintext_prompt: &str,
        reuse_alive: &Arc<std::sync::atomic::AtomicBool>,
        reserve_tokens: usize,
        history_compaction: Option<bool>,
        new_images: Option<Vec<crate::api::native_vision::HeldImage>>,
    ) -> Result<TurnInputs, crate::api::image_input::ImageRefusal> {
        self.session_turn_marked(
            conn_id,
            session_id,
            state_key,
            job_id,
            session_key,
            adapter_free,
            requested_model,
            plaintext_prompt,
            reuse_alive,
            reserve_tokens,
            history_compaction,
            new_images,
            false,
        )
        .await
    }

    /// [`session_turn_native`](Self::session_turn_native) with the request's
    /// `client_held_conversation` mark (plan CC1 D7). `client_holds`: the client
    /// said that its prompt is the whole conversation. The turn then gets no
    /// stored history and nothing of it is stored, whatever the prompt's shape;
    /// the session's stored history is left exactly as it was.
    #[allow(clippy::too_many_arguments)]
    pub async fn session_turn_marked(
        &self,
        conn_id: &str,
        session_id: Option<&str>,
        state_key: Option<&crate::api::session_scope::StateKey>,
        job_id: Option<u64>,
        session_key: Option<&[u8; 32]>,
        adapter_free: bool,
        requested_model: &str,
        plaintext_prompt: &str,
        reuse_alive: &Arc<std::sync::atomic::AtomicBool>,
        reserve_tokens: usize,
        history_compaction: Option<bool>,
        new_images: Option<Vec<crate::api::native_vision::HeldImage>>,
        client_holds: bool,
    ) -> Result<TurnInputs, crate::api::image_input::ImageRefusal> {
        use crate::api::native_turn as nt;
        let native_on = new_images.is_some();
        let new_images = new_images.unwrap_or_default();
        let new_has_images = !new_images.is_empty();
        // HC1 (plan D6): the summary's time limit runs from here, so a wait
        // for the token counts behind another session's reply counts too
        let turn_started = std::time::Instant::now();
        let plain = |held: Option<usize>| TurnInputs {
            latest: plaintext_prompt.to_string(),
            history: Vec::new(),
            owner: None,
            store_turn: true,
            windowed: false,
            held,
            summary: None,
            summarised: 0,
            pending_summary: None,
            native: None,
            kept: None,
        };
        // NV3 (plan D13): a turn whose prompt holds only the new message's
        // images, its text cleaned as D4 says. Not native: unchanged.
        let new_only = |mut turn: TurnInputs, holds: bool, epoch: u64| {
            if native_on {
                turn.latest = nt::clean_new_message(&turn.latest, new_has_images, holds);
                turn.native = Some(nt::NativeTurn::new_only(
                    &new_images,
                    turn.store_turn,
                    epoch,
                ));
            }
            turn
        };
        // CC1 (plan D7): a turn the client holds is never stored.
        let unstored = |mut turn: TurnInputs| {
            if client_holds {
                turn.store_turn = false;
            }
            turn
        };
        // SI1 (SI-D3): state is chosen by the KEY alone, bound ONCE here; the
        // label (`label`) is used only for the reuse owner.
        let (Some(label), Some(state_key)) = (session_id, state_key) else {
            return Ok(new_only(unstored(plain(None)), false, 0));
        };
        let sid = state_key.as_str();
        // HC1 (plan D2): the epoch and the summary come from the SAME
        // snapshot as the messages, so a summary is only ever planned from,
        // and stored against, the conversation this turn actually read.
        // NV3: the images too, from the same snapshot (shared, not copied),
        // and (NV5) a failed regenerate's pending carry.
        let (all, recent, mut summary_state, held_images, holds_images, pending_carry) = {
            let store = self.session_store.read().await;
            match store.get_session(sid).await {
                Some(session) => {
                    let holds = native_on && session.holds_images();
                    (
                        session.get_all_messages(),
                        session.get_context_messages(),
                        Some((session.history_epoch, session.history_summary.clone())),
                        if native_on {
                            session.history_images.clone()
                        } else {
                            Default::default()
                        },
                        holds,
                        if native_on {
                            session.pending_carry.clone()
                        } else {
                            None
                        },
                    )
                }
                None => return Ok(new_only(unstored(plain(Some(0))), false, 0)),
            }
        };
        let epoch_at_read = summary_state.as_ref().map_or(0, |(epoch, _)| *epoch);
        let held_before = all.len();
        // 8.67.9: a client that sends the whole conversation itself (the OpenAI
        // daemon) gets it rendered alone: nothing stored is put in front of it,
        // and it is not stored, since the client holds the conversation. Before,
        // the stored history went in front, the client's own copy of it followed,
        // and the model saw every turn again on every request. Context reuse still
        // applies: it matches on tokens, and each request extends the one before.
        // CC1 (plan D7): the same when the client SAYS so (`client_held_conversation`),
        // whatever the prompt's shape: one user message from a client that holds
        // its conversation cannot be told from the next turn of a host-held chat
        // by its shape. Such a prompt is rendered as a first message is; it is
        // planned as holding no images of the host's (they are not shown to it).
        let shaped = crate::utils::context::client_held_conversation(plaintext_prompt).is_some();
        if shaped || client_holds {
            let holds_images = shaped && holds_images;
            info!(
                "📝 Client holds its whole conversation ({} chars, {}): rendered on its own, stored history not used",
                plaintext_prompt.len(),
                if shaped { "by its shape" } else { "by its mark" }
            );
            let reuse_enabled = self
                .engine
                .read()
                .await
                .as_ref()
                .is_some_and(|engine| engine.session_reuse_enabled());
            let owner = reuse_owner(
                reuse_enabled,
                conn_id,
                label,
                state_key,
                job_id,
                session_key,
                adapter_free,
                reuse_alive,
            );
            return Ok(new_only(
                TurnInputs {
                    latest: plaintext_prompt.to_string(),
                    history: Vec::new(),
                    owner,
                    store_turn: false,
                    windowed: true,
                    held: Some(held_before),
                    summary: None,
                    summarised: 0,
                    pending_summary: None,
                    native: None,
                    kept: None,
                },
                holds_images,
                epoch_at_read,
            ));
        }
        // Extraction searches for the last stored reply, which both views end with.
        let todays = |history: Vec<crate::job_processor::Message>| {
            if history.is_empty() {
                plain(Some(0))
            } else {
                let latest = extract_latest_user_message(plaintext_prompt, &history);
                info!(
                    "📝 Multi-turn: extracted latest user message ({} chars) from prompt ({} chars), {} history messages",
                    latest.len(), plaintext_prompt.len(), history.len()
                );
                TurnInputs {
                    latest,
                    history,
                    owner: None,
                    store_turn: true,
                    windowed: false,
                    held: Some(held_before),
                    summary: None,
                    summarised: 0,
                    pending_summary: None,
                    native: None,
                    kept: None,
                }
            }
        };
        let Some(engine) = self.engine.read().await.clone() else {
            return Ok(new_only(todays(recent), holds_images, epoch_at_read));
        };
        let model_id = self.resolve_model_id(&engine, requested_model).await;
        let Some(n_ctx) = engine.model_context_size(&model_id) else {
            return Ok(new_only(todays(recent), holds_images, epoch_at_read));
        };
        // Plan D22i: read the client's transcript against the stored
        // conversation. When the client has gone back (regenerate, edit,
        // branch) the stored history is cut to the point the transcript
        // still holds, so the stale turns are not sent to the model again.
        let mut all = all;
        // NV3/NV5 (plan D4, D7): images carried over from the redone message,
        // whether this turn cut, and whether the chat holds images after it
        let mut carried_images: Option<Vec<crate::api::native_vision::HeldImage>> = None;
        let mut cut_made = false;
        let mut holds_after_cut = holds_images;
        let latest = match crate::utils::context::reconcile_transcript(plaintext_prompt, &all) {
            // Plan D22j: not a turn of the chat (the UI's context compaction
            // sends one). It carries its own material, so it is answered with
            // no stored history, it never uses or keeps the session's
            // context, and neither it nor its reply is stored.
            Some(turn) if turn.aside => {
                info!(
                    "📝 Multi-turn: an aside ({} chars), answered on its own; {} stored messages untouched",
                    turn.latest.len(),
                    all.len()
                );
                // Plan D22j / NV3: an aside reads its own images, stores none
                return Ok(new_only(
                    TurnInputs {
                        latest: turn.latest,
                        history: Vec::new(),
                        owner: None,
                        store_turn: false,
                        windowed: true,
                        held: None,
                        summary: None,
                        summarised: 0,
                        pending_summary: None,
                        native: None,
                        kept: None,
                    },
                    holds_images,
                    epoch_at_read,
                ));
            }
            Some(turn) => {
                if let Some(keep) = turn.keep_history.filter(|keep| *keep < all.len()) {
                    let epoch_read = summary_state.as_ref().map_or(0, |(epoch, _)| *epoch);
                    // NV3/NV5 (plan D7): the carry is decided under the cut's
                    // lock; a message with images of its own carries nothing
                    let redo_text = (native_on && !new_has_images)
                        .then(|| nt::clean_new_message(&turn.latest, true, true));
                    let cut = self
                        .session_store
                        .read()
                        .await
                        .truncate_session_history_checked_with_images(
                            sid,
                            keep,
                            epoch_read,
                            redo_text.as_deref(),
                        )
                        .await;
                    let dropped = cut.dropped;
                    // the state after this turn's own cut, or none when
                    // somebody else removed messages meanwhile
                    summary_state = cut.state;
                    // NV3 (plan D7): the redone message's images, handed back
                    // by the cut's own lock (only to a turn whose read is
                    // still current); NV5: the strip follows the chat after it
                    cut_made = true;
                    if native_on {
                        carried_images = cut.carried;
                        holds_after_cut = cut.holds_images;
                    }
                    info!(
                        "📝 Multi-turn: the client went back; history cut from {} to {} messages ({} dropped)",
                        all.len(),
                        keep,
                        dropped
                    );
                    all.truncate(keep);
                }
                turn.latest
            }
            None if all.is_empty() => plaintext_prompt.to_string(),
            None => extract_latest_user_message(plaintext_prompt, &all),
        };
        // NV3 (plan D4, D7): the new message's text cleaned, and its images:
        // its own, or on a regenerate the redone message's, carried over
        let epoch_now = summary_state.as_ref().map_or(0, |(epoch, _)| *epoch);
        let mut held_images = held_images;
        let _ = held_images.split_off(&all.len());
        let (latest, message_images, carried) = if native_on {
            // NV5: the retry of a regenerate whose turn stored nothing takes
            // the pending carry; any other message drops it (uncounted)
            if !cut_made && pending_carry.is_some() {
                carried_images = nt::carry_pending(
                    pending_carry.as_ref(),
                    all.len(),
                    new_has_images,
                    &nt::clean_new_message(&latest, true, true),
                );
                if carried_images.is_none() {
                    self.session_store
                        .read()
                        .await
                        .clear_pending_carry(sid)
                        .await;
                }
            }
            drop(pending_carry);
            match carried_images {
                Some(images) => {
                    let n = images.len();
                    (nt::clean_new_message(&latest, true, true), images, n)
                }
                None => (
                    nt::clean_new_message(&latest, new_has_images, holds_after_cut),
                    new_images.clone(),
                    0,
                ),
            }
        } else {
            (latest, Vec::new(), 0)
        };
        let message_image_tokens: usize = message_images.iter().map(|h| h.size.n_tokens).sum();
        // `reserve_tokens`: room for text the handler adds in front of the
        // message after this choice (web search results). HC1 (plan D4): with
        // compaction on for the turn, room for the summary as well, the same
        // on every such turn so the start still only moves forward as the
        // chat grows. KA1 (plan D5): both worked out before the count.
        use crate::api::history_attachments as ka;
        use crate::api::history_compaction as hc;
        let compaction =
            hc::compaction_applies(self.history_compaction.enabled, history_compaction, n_ctx);
        let summary_reserve = if compaction {
            hc::summary_reserve(n_ctx)
        } else {
            0
        };
        // KA1 (plan D1, D5): with keeping on for the turn, the chat's
        // documents are surveyed before the one counting call, and its images
        // read; a chat with no document and no held image is planned exactly
        // as before.
        let keeping = ka::keeping_applies(
            compaction,
            self.history_compaction.keep_attachments,
            n_ctx,
            self.history_compaction.keep_min_context,
        );
        let image_info = |h: &crate::api::native_vision::HeldImage| ka::ImageInfo {
            held: h.is_held(),
            tokens: h.size.n_tokens,
        };
        let infos_of = |snapshot: &std::collections::BTreeMap<usize, Vec<crate::api::native_vision::HeldImage>>| -> Vec<Vec<ka::ImageInfo>> {
            (0..all.len())
                .map(|i| snapshot.get(&i).map_or_else(Vec::new, |v| v.iter().map(image_info).collect()))
                .chain(std::iter::once(message_images.iter().map(image_info).collect()))
                .collect()
        };
        let mut image_infos = if keeping { infos_of(&held_images) } else { Vec::new() };
        let survey = if keeping {
            let survey = ka::Survey::new(&all, &latest);
            let holds = image_infos.iter().flatten().any(|i| i.held);
            (survey.has_documents() || holds).then_some(survey)
        } else {
            None
        };
        // Exact counts from the loaded model's tokenizer. Blocking: it waits
        // behind a running generation, as the request itself would.
        let counted = {
            let engine = engine.clone();
            let model_id = model_id.clone();
            let texts: Vec<String> = match &survey {
                // KA1 (plan D5): own forms, then each distinct document once
                Some(survey) => survey.texts_to_count(&all, &latest),
                None => {
                    let mut texts: Vec<String> = all.iter().map(|m| m.content.clone()).collect();
                    texts.push(latest.clone());
                    texts
                }
            };
            let expected = texts.len();
            tokio::task::spawn_blocking(move || {
                let refs: Vec<&str> = texts.iter().map(|t| t.as_str()).collect();
                engine.count_tokens_many(&model_id, &refs).map(|counts| (counts, expected))
            })
            .await
        };
        let counts = match counted {
            Ok(Ok((counts, expected))) if counts.len() == expected => counts,
            _ => {
                warn!("[D24] token counts unavailable; this turn uses the last-10 rule");
                // after a cut on going back the stored history is `all`
                let tail = all.len().saturating_sub(20);
                let mut turn = TurnInputs {
                    latest,
                    history: all[tail..].to_vec(),
                    owner: None,
                    store_turn: true,
                    windowed: false,
                    held: Some(all.len()),
                    summary: None,
                    summarised: 0,
                    pending_summary: None,
                    native: None,
                    kept: None,
                };
                // NV3 (plan D13): the new message's images only
                if native_on {
                    let mut native = nt::NativeTurn::new_only(&message_images, true, epoch_now);
                    native.carried = carried;
                    turn.native = Some(native);
                }
                return Ok(turn);
            }
        };
        // KA1 (plan D5, D6): with attachments, the chat's costs and the window
        // against what they leave. Otherwise today's rule: NV3 (plan D8) a
        // message costs its text and the recorded tokens of every image it
        // ever had, held or released.
        let mut costs = survey.as_ref().and_then(|s| s.costs(&counts, &image_infos));
        let latest_tokens = match &costs {
            Some(costs) => costs.new_message().full() + reserve_tokens,
            None => counts[all.len()] + reserve_tokens + message_image_tokens,
        };
        // KA1 (plan D1): keeping applies only to a turn whose new message can
        // run on its own; one that cannot is planned by today's rule
        let turn_fits = hc::turn_can_fit(latest_tokens, summary_reserve, n_ctx);
        let window_extra = reserve_tokens + summary_reserve + ka::KEPT_LABEL_TOKENS;
        let mut window_plan = None;
        let start = match &costs {
            Some(costs) if turn_fits => {
                let plan = ka::plan_window(
                    costs.stored(),
                    costs.new_message(),
                    costs.attachments.len(),
                    window_extra,
                    n_ctx,
                );
                let start = plan.start;
                window_plan = Some(plan);
                start
            }
            Some(costs) => {
                let full: Vec<(bool, usize)> =
                    costs.stored().iter().map(|m| (m.user, m.full())).collect();
                stable_history_start(&full, latest_tokens + summary_reserve, n_ctx)
            }
            None => {
                let sized = nt::message_costs(&all, &counts[..all.len()], &held_images);
                stable_history_start(&sized, latest_tokens + summary_reserve, n_ctx)
            }
        };
        // HC1 (plan D3): the summary of what is out of the window. KA1 (plan
        // D11): chosen before the images make room, and again after when a
        // kept image had to go; the pending summary is built from the last.
        struct SummaryChoice {
            render_from: usize,
            summary: Option<String>,
            summarised: usize,
            write: Option<(usize, usize, Option<String>)>,
        }
        let choose = |start: usize| {
            let mut choice = SummaryChoice {
                render_from: start,
                summary: None,
                summarised: 0,
                write: None,
            };
            if compaction {
                if let Some((_, stored)) = &summary_state {
                    let stored = stored.clone().filter(|s| s.covers <= all.len());
                    match hc::plan_summary(stored.as_ref(), start) {
                        hc::SummaryPlan::Without { render_from: from } => choice.render_from = from,
                        hc::SummaryPlan::Use {
                            render_from: covers,
                            text,
                        } => {
                            // a window begins at a user message (or is empty)
                            choice.render_from = (covers..all.len())
                                .find(|i| all[*i].role == "user")
                                .unwrap_or(all.len());
                            choice.summarised = covers;
                            choice.summary = Some(text);
                        }
                        hc::SummaryPlan::Write { from, to, previous }
                            if hc::turn_can_fit(latest_tokens, summary_reserve, n_ctx) =>
                        {
                            choice.write = Some((from, to, previous));
                        }
                        // the turn cannot run anyway: nothing is written for it
                        hc::SummaryPlan::Write { .. } => {}
                    }
                }
            }
            choice
        };
        let mut choice = choose(start);
        // KA1 (plan D7, D12): what is kept in front of the window, and the report
        let view_for = |costs: &Option<ka::ChatCosts>,
                        plan: &Option<ka::WindowPlan>,
                        render_from: usize,
                        infos: &[Vec<ka::ImageInfo>]| {
            match (&survey, costs, plan) {
                (Some(survey), Some(costs), Some(plan)) => {
                    Some(ka::kept_view(survey, costs, plan, render_from, infos))
                }
                _ => None,
            }
        };
        let mut kept_view = view_for(&costs, &window_plan, choice.render_from, &image_infos);
        // Reuse candidate? The job is the one the request will bill
        // (`request_job`), so a settlement of it releases this context.
        let owner = reuse_owner(
            engine.session_reuse_enabled(),
            conn_id,
            label,
            state_key,
            job_id,
            session_key,
            adapter_free,
            reuse_alive,
        );
        // NV3 (plan D7): new images must fit the chat's budget; held images
        // of messages before the window go first, then the turn is refused.
        // KA1 (plan D11): on a keeping turn, messages with no kept image
        // first, then those with one; never a message in the window.
        if native_on && new_has_images && carried == 0 {
            let new_bytes: usize = message_images.iter().map(|h| h.held_bytes()).sum();
            let max = self.native_images.session_max_bytes;
            let fits = match kept_view.as_ref().map(|v| v.image_messages()) {
                Some(kept_messages) => {
                    let holding: Vec<usize> = held_images
                        .range(..choice.render_from)
                        .filter(|(_, v)| v.iter().any(|h| h.is_held()))
                        .map(|(i, _)| *i)
                        .collect();
                    let order = ka::release_order(&holding, &kept_messages, choice.render_from);
                    let (fits, released) = self
                        .session_store
                        .read()
                        .await
                        .make_room_for_images_in_order(sid, &order, new_bytes, max)
                        .await;
                    // step 4: the same releases in the planner's own copy; a kept
                    // image released means the plan is made once more
                    let kept_went = released.iter().any(|i| kept_messages.contains(i));
                    for index in &released {
                        if let Some(images) = held_images.get_mut(index) {
                            images.iter_mut().for_each(|h| h.release());
                        }
                    }
                    if kept_went {
                        image_infos = infos_of(&held_images);
                        costs = survey.as_ref().and_then(|s| s.costs(&counts, &image_infos));
                        window_plan = costs.as_ref().map(|c| {
                            ka::plan_window(
                                c.stored(),
                                c.new_message(),
                                c.attachments.len(),
                                window_extra,
                                n_ctx,
                            )
                        });
                        // never earlier than the first plan's start (the step stays put)
                        choice = choose(window_plan.as_ref().map_or(start, |p| p.start.max(start)));
                        kept_view =
                            view_for(&costs, &window_plan, choice.render_from, &image_infos);
                    }
                    fits
                }
                None => {
                    self.session_store
                        .read()
                        .await
                        .make_room_for_images(sid, choice.render_from, new_bytes, max)
                        .await
                }
            };
            if !fits {
                info!(
                    "[NV3] chat image budget full: {} image(s) refused",
                    message_images.len()
                );
                return Err(crate::api::image_input::ImageRefusal::SessionFull);
            }
        }
        let render_from = choice.render_from;
        let summary = choice.summary;
        let summarised = choice.summarised;
        // HC1 (plan D11): the summary this turn needs, built from the final choice
        let pending_summary = match (choice.write, &summary_state) {
            (Some((from, to, previous)), Some((epoch, stored))) => {
                let stored = stored.clone().filter(|s| s.covers <= all.len());
                // KA1 (plan D9): a live document is its stand-in line, a dropped
                // one stays in full; counts are each message's own plus its
                // dropped documents
                let (messages, job_counts, stand_ins) = match (&survey, &costs, &window_plan) {
                    (Some(survey), Some(costs), Some(plan)) => {
                        ka::summary_inputs(survey, costs, plan, &all, from, to)
                    }
                    _ => (all[from..to].to_vec(), counts[from..to].to_vec(), false),
                };
                Some(hc::PendingSummary {
                    state_key: state_key.clone(),
                    epoch: *epoch,
                    base: stored.as_ref().and_then(|s| s.base()),
                    to,
                    model_id: model_id.clone(),
                    job: hc::SummaryJob {
                        previous,
                        // NV3 (plan D9): an image is the word [Image]
                        messages: if native_on {
                            nt::summary_messages(&messages, from, &held_images)
                        } else {
                            messages
                        },
                        counts: job_counts,
                        n_ctx,
                        deadline: turn_started
                            .checked_add(Duration::from_secs(self.history_compaction.max_secs))
                            .unwrap_or(turn_started),
                        stand_ins,
                    },
                })
            }
            _ => None,
        };
        info!(
            "📝 Multi-turn: latest user message {} chars, {} of {} history messages from index {}, {} summarised{}",
            latest.len(),
            all.len() - render_from,
            all.len(),
            render_from,
            summarised,
            if pending_summary.is_some() {
                ", a summary to write"
            } else {
                ""
            }
        );
        // KA1 (plan D8, D12, D14): the kept block and the report. A keeping
        // turn of a chat with no document and no held image is planned as
        // 8.77.0 and lists only its released images before the window.
        let kept = match (&survey, &kept_view) {
            (Some(survey), Some(view)) => Some(ka::KeptTurn {
                block: ka::kept_block_for(survey, view),
                report: view.report.clone(),
                tokens: view.tokens,
            }),
            (None, _) if keeping && turn_fits => Some(ka::KeptTurn {
                report: ka::released_report(&image_infos[..all.len()], render_from),
                ..ka::KeptTurn::default()
            }),
            _ => None,
        };
        if let Some(kept) = kept.as_ref().filter(|k| k.block.is_some()) {
            info!("{}", kept.log_line());
        }
        let native = if native_on {
            let (window, pixels) =
                nt::render_window(&all[render_from..], render_from, &held_images);
            let window_tokens: usize = held_images
                .range(render_from..)
                .flat_map(|(_, v)| v.iter())
                .filter(|h| h.is_held())
                .map(|h| h.size.n_tokens)
                .sum();
            // KA1 (plan D8): the kept images' pixels go first, in the order of
            // their markers in the kept block
            let kept_images: Vec<&crate::api::native_vision::HeldImage> = kept_view
                .iter()
                .flat_map(|v| v.images.iter())
                .filter_map(|(m, j)| held_images.get(m).and_then(|v| v.get(*j)))
                .collect();
            let kept_tokens: usize = kept_images.iter().map(|h| h.size.n_tokens).sum();
            let mut images: Vec<_> = kept_images
                .iter()
                .filter_map(|h| h.image().cloned())
                .collect();
            images.extend(pixels);
            images.extend(message_images.iter().filter_map(|h| h.image().cloned()));
            Some((
                window,
                nt::NativeTurn {
                    prompt: nt::ImagePrompt {
                        images,
                        latest_images: message_images.len(),
                    },
                    carried,
                    image_tokens: kept_tokens + window_tokens + message_image_tokens,
                    to_store: message_images,
                    epoch_read: epoch_now,
                },
            ))
        } else {
            None
        };
        let (history, native) = match native {
            Some((window, turn)) => (window, Some(turn)),
            None => (all[render_from..].to_vec(), None),
        };
        Ok(TurnInputs {
            latest,
            history,
            owner,
            store_turn: true,
            windowed: true,
            held: Some(all.len()),
            summary,
            summarised,
            pending_summary,
            native,
            kept,
        })
    }

    /// HC1 (plan D5, D6, D8): write the summary a turn is waiting for and
    /// store it, or store the failure so it is not tried again until the
    /// window moves on. `Some(text)` when it was written.
    ///
    /// Not billed, not proven, not published: the request goes to the engine
    /// directly, never through `handle_streaming_request`, where tokens are
    /// tracked and the prompt and reply are bound to the job's proof. Slow
    /// (up to `SESSION_HISTORY_COMPACTION_MAX_SECS` from the start of the
    /// turn); it never fails the turn.
    pub async fn write_history_summary(
        &self,
        pending: crate::api::history_compaction::PendingSummary,
    ) -> Option<String> {
        use crate::api::history_compaction as hc;
        let engine = self.engine.read().await.clone()?;
        let summariser = crate::api::history_summariser::EngineSummariser::new(
            engine,
            pending.model_id.clone(),
            pending.job.deadline,
        );
        let began = std::time::Instant::now();
        let messages = pending.job.messages.len();
        let (record, text) = match hc::write_summary(&summariser, &pending.job).await {
            Ok(text) => {
                info!(
                    "[HC1] summary written: {} messages up to index {}, {} chars, {} ms",
                    messages,
                    pending.to,
                    text.len(),
                    began.elapsed().as_millis()
                );
                (
                    hc::HistorySummary::written(pending.to, text.clone()),
                    Some(text),
                )
            }
            Err(e) => {
                warn!(
                    "[HC1] summary not written: {} messages up to index {}, {} ms: {}",
                    messages,
                    pending.to,
                    began.elapsed().as_millis(),
                    e
                );
                (
                    hc::HistorySummary::failed(pending.base.clone(), pending.to),
                    None,
                )
            }
        };
        let stored = self
            .session_store
            .read()
            .await
            .set_history_summary(pending.state_key.as_str(), pending.epoch, record)
            .await;
        if !stored {
            info!("[HC1] summary not stored: the session's messages changed while it was written");
        }
        text
    }

    /// HC1 (plan D9): whether this host summarises long chats
    /// (`SESSION_HISTORY_COMPACTION`). Advertised as
    /// `capabilities.sessionHistoryCompaction` in `/v1/version`.
    pub fn history_compaction_capability(&self) -> bool {
        self.history_compaction.enabled
    }

    /// KA1 (plan D13): whether this host keeps attached documents through
    /// summarising (`SESSION_HISTORY_COMPACTION` and
    /// `SESSION_HISTORY_KEEP_ATTACHMENTS` both on). From settings alone, as
    /// `sessionHistoryCompaction` is.
    pub fn history_kept_documents_capability(&self) -> bool {
        self.history_compaction.enabled && self.history_compaction.keep_attachments
    }

    /// KA1 (plan D13): that, and the host reads images natively.
    pub fn history_kept_images_capability(&self) -> bool {
        self.history_kept_documents_capability() && self.native_image_host_now()
    }

    /// HC1 (8.68.1): the summary's time limit in seconds
    /// (`SESSION_HISTORY_COMPACTION_MAX_SECS`), sent on the progress frame.
    pub fn history_compaction_limit_secs(&self) -> u64 {
        self.history_compaction.max_secs
    }

    #[doc(hidden)]
    pub fn set_history_compaction_for_test(
        &mut self,
        settings: crate::api::history_compaction::CompactionSettings,
    ) {
        self.history_compaction = settings;
    }

    /// How many messages the session store holds for `session_id` (0 when it
    /// has no entry). Reported in the encrypted `session_init_ack` (D24).
    pub async fn session_history_len(&self, session_id: &str) -> usize {
        let store = self.session_store.read().await;
        match store.get_session(session_id).await {
            Some(session) => session.get_all_messages().len(),
            None => 0,
        }
    }

    /// The loaded model a request for `requested` runs on (the rule
    /// `handle_streaming_request` applies).
    async fn resolve_model_id(&self, engine: &LlmEngine, requested: &str) -> String {
        if requested == "tiny-vicuna" || requested.is_empty() {
            self.default_model_id.read().await.clone()
        } else if engine
            .list_loaded_models()
            .await
            .contains(&requested.to_string())
        {
            requested.to_string()
        } else {
            self.default_model_id.read().await.clone()
        }
    }

    pub async fn set_default_model_id(&self, model_id: String) {
        *self.default_model_id.write().await = model_id;
    }

    pub async fn set_checkpoint_manager(&self, checkpoint_manager: Arc<CheckpointManager>) {
        if !Arc::ptr_eq(
            checkpoint_manager.settled_sessions(),
            &self.settled_sessions,
        ) {
            error!("[SCI-C] checkpoint manager does not share this server's settled-session registry: build it with with_settled_sessions(server.settled_sessions().clone()); settled sessions will not be announced");
        }
        if checkpoint_manager.vault_addresses() != self.fiat_vault_addresses.as_slice() {
            error!("[HA2] checkpoint manager does not hold this server's vault list: build it with joined_to(server); on a private host every card session would be refused HOST_PRIVATE");
        }
        *self.checkpoint_manager.write().await = Some(checkpoint_manager.clone());
        self.start_expiry_sweeper(checkpoint_manager);
    }

    /// SCI-C D17: start (or restart) the expiry sweeper against this checkpoint
    /// manager. Settlement is single-chain by construction (one `Web3Client`,
    /// trackers keyed by job id alone), so the sweeper runs against that one
    /// chain. `SESSION_SWEEP_ENABLED=false` turns it off.
    fn start_expiry_sweeper(&self, checkpoint_manager: Arc<CheckpointManager>) {
        let mut slot = self
            .expiry_sweeper
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        if let Some(previous) = slot.take() {
            previous.cancel();
        }
        if std::env::var("SESSION_SWEEP_ENABLED")
            .map(|v| v.eq_ignore_ascii_case("false") || v == "0")
            .unwrap_or(false)
        {
            warn!("[SCI-C] expiry sweeper disabled (SESSION_SWEEP_ENABLED=false)");
            return;
        }
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            warn!("[SCI-C] no runtime to run the expiry sweeper");
            return;
        };
        let target: Arc<dyn crate::contracts::expiry_sweeper::SweepTarget> =
            Arc::new(NodeSweepTarget {
                cm: checkpoint_manager,
                job_work: self.job_work.clone(),
                ltx: self.ltx_tracker.clone(),
                training: self.training_deps.clone(),
                results: self.transcode_results.clone(),
            });
        let cancel = tokio_util::sync::CancellationToken::new();
        *slot = Some(cancel.clone());
        let sweeper = crate::contracts::expiry_sweeper::ExpirySweeper::new(
            crate::contracts::expiry_sweeper::SweepConfig::from_env(),
        );
        runtime.spawn(sweeper.run(target, cancel));
    }

    /// FC1.6 accessors (fields are private to this module; the session-auth
    /// handler lives in api::session_auth).
    pub fn fiat_backend_auth_addresses(&self) -> &[String] {
        &self.fiat_backend_auth_addresses
    }

    pub fn session_auth_store(&self) -> &Arc<crate::api::session_auth::SessionAuthStore> {
        &self.session_auth_store
    }

    /// 8.63.0: the sessions the node has decided to settle.
    pub fn settled_sessions(&self) -> &Arc<crate::api::session_settled::SettledSessions> {
        &self.settled_sessions
    }

    /// HA2 (D7): the configured fiat vaults (`FIAT_VAULT_ADDRESSES`, trimmed,
    /// lower-cased, empties dropped), which the checkpoint manager is given
    /// by `CheckpointManager::joined_to`.
    pub fn fiat_vault_addresses(&self) -> &[String] {
        &self.fiat_vault_addresses
    }

    pub async fn get_checkpoint_manager(&self) -> Option<Arc<CheckpointManager>> {
        self.checkpoint_manager.read().await.clone()
    }

    pub async fn set_embedding_model_manager(
        &self,
        manager: Arc<crate::embeddings::EmbeddingModelManager>,
    ) {
        *self.embedding_model_manager.write().await = Some(manager);
    }

    pub async fn get_embedding_model_manager(
        &self,
    ) -> Option<Arc<crate::embeddings::EmbeddingModelManager>> {
        self.embedding_model_manager.read().await.clone()
    }

    pub async fn set_vision_model_manager(&self, manager: Arc<crate::vision::VisionModelManager>) {
        *self.vision_model_manager.write().await = Some(manager);
    }

    pub async fn get_vision_model_manager(&self) -> Option<Arc<crate::vision::VisionModelManager>> {
        self.vision_model_manager.read().await.clone()
    }

    /// Set the search service for web search functionality (v8.7.0+)
    pub async fn set_search_service(&self, service: Arc<crate::search::SearchService>) {
        *self.search_service.write().await = Some(service);
    }

    /// Get the search service for web search functionality
    /// 8.73.0 `capabilities.webSearch`: the search service is set and enabled.
    pub fn web_search_capability(&self) -> bool {
        self.search_service
            .try_read()
            .ok()
            .and_then(|g| g.as_ref().map(|s| s.is_enabled()))
            .unwrap_or(false)
    }

    /// 8.73.0 `capabilities.webSearchInRegion`: a regional node whose RUNNING
    /// search service is enabled, has the in-region provider alone and fetches
    /// no pages. Always false on a Global node.
    pub fn web_search_in_region_capability(&self) -> bool {
        self.web_search_in_region_with(|k| std::env::var(k).ok())
    }

    /// The same, over a given reading of the settings (the tests' way in).
    pub fn web_search_in_region_with(&self, get: impl Fn(&str) -> Option<String>) -> bool {
        let regional = matches!(
            crate::region::check_region_start(get),
            Ok(r) if r != crate::region::Region::Global
        );
        regional
            && self
                .search_service
                .try_read()
                .ok()
                .and_then(|g| g.as_ref().map(|s| s.is_enabled() && s.in_region_only() && !s.is_content_fetch_enabled()))
                .unwrap_or(false)
    }

    pub async fn get_search_service(&self) -> Option<Arc<crate::search::SearchService>> {
        self.search_service.read().await.clone()
    }

    /// Set the diffusion client for image generation (v8.16.0+)
    pub async fn set_diffusion_client(&self, client: Arc<crate::diffusion::DiffusionClient>) {
        *self.diffusion_client.write().await = Some(client);
    }

    /// Get the diffusion client for image generation
    pub async fn get_diffusion_client(&self) -> Option<Arc<crate::diffusion::DiffusionClient>> {
        self.diffusion_client.read().await.clone()
    }

    /// Get the image generation rate limiter (v8.16.0+)
    pub fn image_gen_rate_limiter(&self) -> &crate::diffusion::ImageGenerationRateLimiter {
        &self.image_gen_rate_limiter
    }

    /// Get the image generation billing tracker (v8.16.0+)
    pub fn image_gen_tracker(&self) -> &crate::diffusion::billing::ImageGenerationTracker {
        &self.image_gen_tracker
    }

    /// Set the transcoder client (v8.25.0+)
    pub async fn set_transcoder_client(&self, client: Arc<crate::transcoder::TranscoderClient>) {
        *self.transcoder_client.write().await = Some(client);
    }

    /// Get the transcoder client
    pub async fn get_transcoder_client(&self) -> Option<Arc<crate::transcoder::TranscoderClient>> {
        self.transcoder_client.read().await.clone()
    }

    /// Get the transcoding rate limiter (v8.25.0+)
    pub fn transcoding_rate_limiter(
        &self,
    ) -> &crate::transcoder::rate_limiter::TranscodingRateLimiter {
        &self.transcoding_rate_limiter
    }

    /// Get the transcoding billing tracker (v8.25.0+)
    pub fn transcoding_tracker(&self) -> &crate::transcoder::billing::TranscodingTracker {
        &self.transcoding_tracker
    }

    /// Set the LTX (ComfyUI) generation client.
    pub async fn set_ltx_client(&self, client: Arc<crate::ltx::ComfyClient>) {
        *self.ltx_client.write().await = Some(client);
    }

    /// AP2: install the provenance runtime (main, after the D18 startup checks; tests: the in-process signer).
    pub async fn set_provenance(&self, rt: Arc<crate::ltx::provenance::Runtime>) {
        *self.provenance.write().await = Some(rt);
    }

    /// AP2: the provenance runtime (None ⇒ every LTX job is refused before any GPU time, D10).
    pub async fn provenance(&self) -> Option<Arc<crate::ltx::provenance::Runtime>> {
        self.provenance.read().await.clone()
    }

    /// Get the LTX generation client (None ⇒ sidecar unconfigured ⇒ 503).
    pub async fn get_ltx_client(&self) -> Option<Arc<crate::ltx::ComfyClient>> {
        self.ltx_client.read().await.clone()
    }

    /// VFX Passes D3: set the relight sidecar client.
    pub async fn set_relight_client(&self, client: Arc<crate::ltx::ComfyClient>) {
        *self.relight_client.write().await = Some(client);
    }

    /// VFX Passes D3: the relight sidecar client (None ⇒ relight templates are refused).
    pub async fn get_relight_client(&self) -> Option<Arc<crate::ltx::ComfyClient>> {
        self.relight_client.read().await.clone()
    }

    /// VFX Passes D3: the client a task runs on — the relight client for `sidecar == "relight"`, else the LTX client.
    pub async fn client_for(
        &self,
        task: &crate::api::websocket::handlers::ltx::LtxGenerateTask,
    ) -> Option<Arc<crate::ltx::ComfyClient>> {
        if crate::ltx::relight::RelightRoute::of(task.sidecar.as_deref()).is_some() {
            self.get_relight_client().await
        } else {
            self.get_ltx_client().await
        }
    }

    /// VFX Passes D8: admission / timing config (tests set short budgets).
    pub async fn set_admit_cfg(&self, cfg: crate::ltx::relight::AdmitCfg) {
        *self.admit_cfg.write().await = cfg;
    }

    pub async fn admit_cfg(&self) -> crate::ltx::relight::AdmitCfg {
        self.admit_cfg.read().await.clone()
    }

    /// VFX Passes D11: the expected relight pins (RELIGHT_PINS).
    pub async fn set_relight_pins(&self, pins: Option<crate::ltx::relight::RelightPins>) {
        *self.relight_pins.write().await = pins;
    }

    pub async fn relight_pins(&self) -> Option<crate::ltx::relight::RelightPins> {
        self.relight_pins.read().await.clone()
    }

    /// Set the pinned LTX template store.
    pub async fn set_ltx_template_store(&self, store: Arc<crate::ltx::TemplateStore>) {
        *self.ltx_template_store.write().await = Some(store);
    }

    /// Get the pinned LTX template store.
    pub async fn get_ltx_template_store(&self) -> Option<Arc<crate::ltx::TemplateStore>> {
        self.ltx_template_store.read().await.clone()
    }

    /// Publish the pinned LTX allow-list bundle to S5 so clients can fetch and
    /// authenticate it; the content-addressed CID is the `bundleCID` advertised
    /// on-chain / used for the paid E2E. Returns the CID, or `None` if LTX or S5
    /// isn't configured. Idempotent: identical bundle bytes yield the same CID.
    pub async fn publish_ltx_bundle(&self) -> Option<String> {
        use crate::storage::s5_client::S5Storage;
        let store = self.get_ltx_template_store().await?;
        let cm = self.get_checkpoint_manager().await?;
        let bundle = store.bundle();
        let bytes = match serde_json::to_vec_pretty(bundle) {
            Ok(b) => b,
            Err(e) => {
                println!("⚠️  LTX bundle serialise failed: {e}");
                return None;
            }
        };
        match cm
            .get_s5_storage()
            .put("home/ltx/allowlist-bundle.json", bytes)
            .await
        {
            Ok(cid) => {
                println!(
                    "📦 LTX allow-list bundle published to S5: bundleCID={} (bundleHash={}, allowListVersion={})",
                    cid, bundle.bundle_hash, bundle.allow_list_version
                );
                Some(cid)
            }
            Err(e) => {
                println!("⚠️  LTX bundle publish to S5 failed: {e}");
                None
            }
        }
    }

    /// Get the LTX per-session rate limiter.
    pub fn ltx_rate_limiter(&self) -> &crate::ltx::rate_limiter::LtxRateLimiter {
        &self.ltx_rate_limiter
    }

    /// Get the LTX billing tracker.
    pub fn ltx_tracker(&self) -> &crate::ltx::billing::LtxTracker {
        &self.ltx_tracker
    }

    /// SCI-C D15: per-job work and connections.
    pub fn job_work(&self) -> &Arc<crate::api::job_work::JobWork> {
        &self.job_work
    }

    /// SCI-C D19(d): the transcode result store, if one is open.
    pub fn transcode_result_store(
        &self,
    ) -> Option<Arc<crate::transcoder::result_store::ResultStore>> {
        self.transcode_results
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    /// Install (or remove) the transcode result store.
    pub fn set_transcode_result_store(
        &self,
        store: Option<Arc<crate::transcoder::result_store::ResultStore>>,
    ) {
        *self
            .transcode_results
            .write()
            .unwrap_or_else(|p| p.into_inner()) = store;
    }

    /// VRAM admission semaphore (`MAX_CONCURRENT_GENERATIONS`). Acquire an owned
    /// permit for the generation's lifetime; `try_acquire_owned().is_err()` ⇒ full.
    pub fn ltx_semaphore(&self) -> Arc<tokio::sync::Semaphore> {
        self.ltx_semaphore.clone()
    }

    /// Content checks: install the configured checker (main, after the D12 start-up rules; tests: a stub service).
    pub fn set_content_checks(&self, checks: crate::ltx::checks::ContentChecks) {
        match self.content_checks.write() {
            Ok(mut g) => *g = checks,
            Err(poisoned) => *poisoned.into_inner() = checks,
        }
    }

    /// Content checks: the node's checker (`off` unless main installed another). Never awaits.
    pub fn content_checks(&self) -> crate::ltx::checks::ContentChecks {
        match self.content_checks.read() {
            Ok(g) => g.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }

    /// Host-reachable seam-#2 moderation verdict store (job_id → result). An absent
    /// verdict ⇒ the transcode gate HOLDs (fail-closed, §3.2).
    pub fn moderation_store(&self) -> &crate::moderation::verdict_store::VerdictStore {
        &self.moderation_store
    }

    /// Whether the transcode moderation gate is enforced (MODERATION_ENFORCE).
    /// Default off (dark-launch) until seam-#1 ingest is wired; see [`Self::moderation_store`].
    pub fn moderation_enforce(&self) -> bool {
        self.moderation_enforce
    }

    /// Build the launch asset moderator (B8). Serves from the SAME stored
    /// match state as [`Self::build_frames_match_state`] (WP-N2): without
    /// operator list env vars that state is the fail-closed default —
    /// `Unavailable` snapshot ⇒ image assets HOLD; with an operator list
    /// loaded, both paths see it together (C5: no drift). The subtitle
    /// text-scan list is the launch mock (§4-Q2).
    pub fn build_asset_moderator(&self) -> crate::moderation::asset::AssetModerator {
        crate::moderation::asset::AssetModerator::new(
            self.frames_match_state.snapshot.clone(),
            self.frames_match_state.ownhash.clone(),
            self.frames_match_state.max_distance,
            crate::moderation::asset::TextScanList::launch_mock(),
        )
    }

    /// The CSAM evidence quarantine (B6). Populated when blocking is wired (Phase 7).
    pub fn moderation_quarantine(
        &self,
    ) -> &std::sync::Mutex<crate::moderation::csam::quarantine::Quarantine> {
        &self.moderation_quarantine
    }

    /// The NCMEC report sink (B7). Mock at launch; real client swaps in at go-live.
    pub fn moderation_report_sink(
        &self,
    ) -> Arc<dyn crate::moderation::csam::report::ReportSink + Send + Sync> {
        self.moderation_report_sink.clone()
    }

    /// Moderation observability counters (§8 #7), exposable at `/metrics`.
    pub fn moderation_metrics(&self) -> &crate::monitoring::moderation_metrics::ModerationMetrics {
        &self.moderation_metrics
    }

    /// Record the seam-#1 `task_id → job_id` mapping at transcode submit (C1). A
    /// `task_id` is single-use (a fresh one is minted per submit), so a re-alias to a
    /// DIFFERENT `job_id` is rejected (logged + ignored) — never silently re-pointed,
    /// which could make a `/frames` POST write `VerdictStore[wrong_job]` (R2-F5).
    pub fn record_task_job(&self, task_id: String, job_id: u64) {
        let mut map = self
            .moderation_task_jobs
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        match map.get(&task_id) {
            Some(&existing) if existing != job_id => {
                warn!(
                    "refusing to re-alias moderation task_id {} from job {} to job {}",
                    task_id, existing, job_id
                );
            }
            _ => {
                map.insert(task_id, job_id);
            }
        }
    }

    /// Resolve a transcoder `task_id` to the node's `job_id` (C1). Unknown ⇒ `None`
    /// ⇒ `/v1/moderate/frames` returns 404 ⇒ the transcoder HOLDs (fail-closed).
    pub fn job_for_task(&self, task_id: &str) -> Option<u64> {
        let map = self
            .moderation_task_jobs
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        map.get(task_id).copied()
    }

    /// The configured `/v1/moderate/frames` ingest secret, if set (non-empty).
    pub fn moderation_ingest_token(&self) -> Option<&str> {
        self.moderation_ingest_token.as_deref()
    }

    /// Verify a presented `/v1/moderate/frames` ingest token (C2 / R3-C1). Returns
    /// `false` (reject) when the server's token is unset/empty OR the presented token
    /// is empty; otherwise a plain `==` (a long random shared service secret,
    /// mirroring `reviewer_token`; no constant-time dep — R4-D2). 🔒 An unset secret
    /// NEVER means "accept all".
    pub fn verify_ingest_token(&self, presented: &str) -> bool {
        match self.moderation_ingest_token.as_deref() {
            Some(configured) if !configured.is_empty() && !presented.is_empty() => {
                configured == presented
            }
            _ => false,
        }
    }

    /// Build the frames match-state (C5): a clone of the SAME stored state as
    /// [`Self::build_asset_moderator`], so `/frames` cannot drift from
    /// `/asset`. Without operator lists (WP-N2) this is the fail-closed
    /// default (`Unavailable`, empty own-hash, 31). Clone-per-call is the
    /// existing pattern (`NcmecHashStore::current_snapshot` also returns
    /// owned); an NCMEC-scale list keeps its own store.
    pub fn build_frames_match_state(
        &self,
    ) -> (
        crate::moderation::csam::hashlist::HashListSnapshot,
        crate::moderation::csam::ownhash::OwnHashList,
        u32,
    ) {
        (
            self.frames_match_state.snapshot.clone(),
            self.frames_match_state.ownhash.clone(),
            self.frames_match_state.max_distance,
        )
    }

    /// 🧪 Test-only: set the ingest token after construction (mirrors `set_node`'s
    /// `&mut self` pattern). NOT `#[cfg(test)]` — the integration-test crate compiles
    /// the lib without the test cfg; `#[doc(hidden)]` keeps it off the public surface.
    #[doc(hidden)]
    pub fn set_ingest_token(&mut self, token: Option<String>) {
        self.moderation_ingest_token = token;
    }

    pub async fn has_sidecar_capacity(&self) -> bool {
        match self.get_transcoder_client().await {
            Some(client) => self.sidecar_capacity_cache.has_capacity(&client).await,
            None => false,
        }
    }

    pub async fn get_sidecar_status(&self) -> Option<crate::transcoder::types::SidecarStatus> {
        match self.get_transcoder_client().await {
            Some(client) => self.sidecar_capacity_cache.get_or_fetch(&client).await,
            None => None,
        }
    }

    /// Get the session key store for encryption/decryption operations
    pub fn get_session_key_store(&self) -> Arc<SessionKeyStore> {
        self.session_key_store.clone()
    }

    /// Get the node's private key for encrypted session initialization (Phase 6.2.1, Sub-phase 6.2)
    ///
    /// Returns `Some([u8; 32])` if the node has a private key configured (encrypted mode enabled),
    /// or `None` if operating in plaintext-only mode.
    ///
    /// The private key is used for ECDH key exchange during encrypted_session_init handshake.
    pub fn get_node_private_key(&self) -> Option<[u8; 32]> {
        self.node_private_key
    }

    /// Why a prompt on this connection must be refused before ANY billable
    /// work, or `None` to proceed.
    ///
    /// Round-3 R3-3: `handle_streaming_request` refuses correctly, but the
    /// vision sidecar call and its on-chain `track_tokens` happen in the
    /// CALLER, ahead of it — so a session whose adapter never staged had
    /// every image prompt processed and billed before being told no.
    pub async fn serve_back_refusal(
        &self,
        want: &crate::training::serve::SessionAdapter,
    ) -> Option<String> {
        if matches!(want, crate::training::serve::SessionAdapter::None) {
            return None;
        }
        match self.training_deps.read().await.clone() {
            Some(deps) => deps.adapters.resolve(want).err().map(|e| e.to_string()),
            None => Some(
                "this session asked for a LoRA adapter but training is not enabled on this node"
                    .to_string(),
            ),
        }
    }

    /// TEST ONLY. Turn the transcode moderation gate on or off.
    #[doc(hidden)]
    pub fn set_moderation_enforce_for_test(&mut self, on: bool) {
        self.moderation_enforce = on;
    }

    /// TEST ONLY. Installs a node key so the encrypted session-init path can
    /// be driven end to end from a test. Production builds this key from the
    /// environment in `ApiServer::new`; this exists because that path is the
    /// one that produced two CRITICAL isolation defects in review and needs a
    /// regression guard that actually goes through the router.
    #[doc(hidden)]
    pub fn set_node_private_key_for_test(&mut self, key: [u8; 32]) {
        self.node_private_key = Some(key);
    }

    /// TEST ONLY: the configured fiat vaults (production reads
    /// FIAT_VAULT_ADDRESSES in `ApiServer::new`, trimmed and lower-cased).
    #[doc(hidden)]
    pub fn set_fiat_vault_addresses_for_test(&mut self, vaults: Vec<String>) {
        self.fiat_vault_addresses = vaults;
    }

    /// TEST ONLY (PP1): `PAYER_PROOF_REQUIRED` (production parses it in
    /// `ApiServer::new`, before the HTTP copy is made).
    #[doc(hidden)]
    pub fn set_payer_proof_required_for_test(&mut self, on: bool) {
        self.payer_proof_required = on;
    }

    /// PP1 (PP-D1): does this host require a payer proof on wallet-paid sessions?
    pub fn payer_proof_required(&self) -> bool {
        self.payer_proof_required
    }

    /// PP1 (PP-D3): the encrypted init's payer-proof verdict for `job`, signed
    /// by `owner` (the RECOVERED signer). Off: `Admit`, no read. The depositor
    /// is the read FC1.6 uses; the chain and marketplace are the manager's.
    pub async fn payer_proof_verdict(
        &self,
        job: Option<u64>,
        owner: &str,
        proof: Option<&serde_json::Value>,
    ) -> crate::api::payer_proof_gate::Verdict {
        use crate::api::payer_proof_gate::{decide, ChainSide, InitClaim, CHECK_DEADLINE};
        let claim = InitClaim { job, owner, proof };
        let jid = job.unwrap_or_default();
        let cm = self.get_checkpoint_manager().await;
        let chain = cm.as_deref().map(|cm| ChainSide {
            source: cm,
            chain: cm.chain_id(),
            marketplace: cm.job_marketplace_address(),
        });
        let cache = &self.session_depositor_cache;
        let depositor = async {
            match cm.as_deref() {
                Some(cm) => {
                    crate::api::session_auth::resolve_depositor(
                        jid,
                        cache,
                        || cm.query_session_depositor(jid),
                        DEPOSITOR_READ_ATTEMPTS,
                        DEPOSITOR_READ_BACKOFF,
                    )
                    .await
                }
                None => Err(anyhow::anyhow!("no checkpoint manager")),
            }
        };
        decide(
            self.payer_proof_required,
            claim,
            chain,
            depositor,
            &self.fiat_vault_addresses,
            &self.proof_gate,
            CHECK_DEADLINE,
        )
        .await
    }

    /// TEST ONLY (RG1): the depositor of `job_id` as if already read from the
    /// chain, so a vault gate can pass with no chain behind a stub manager.
    #[doc(hidden)]
    pub fn seed_session_depositor_for_test(&self, job_id: u64, depositor: &str) {
        if let Ok(mut cache) = self.session_depositor_cache.lock() {
            cache.insert(job_id, depositor.to_string());
        }
    }

    /// TEST ONLY: the backend auth addresses (production reads
    /// FIAT_BACKEND_AUTH_ADDRESS in `ApiServer::new`).
    #[doc(hidden)]
    pub fn set_fiat_backend_auth_addresses_for_test(&mut self, addresses: Vec<String>) {
        self.fiat_backend_auth_addresses = addresses;
    }

    /// TEST ONLY: the `GET /v1/sessions/active` token (production reads
    /// ACTIVE_SESSIONS_TOKEN in `ApiServer::new`).
    #[doc(hidden)]
    pub fn set_active_sessions_token_for_test(&mut self, token: Option<String>) {
        self.active_sessions_token = active_sessions_token_from_env(token);
    }

    /// TEST ONLY: the per-message image cap (production reads MAX_IMAGES_PER_MESSAGE).
    pub fn set_max_images_per_message_for_test(&mut self, max: usize) {
        self.max_images_per_message = max;
    }

    /// TEST ONLY: the tokens the in-memory tracker holds for a job (what a
    /// node with no checkpoint manager bills through).
    pub async fn tracked_tokens_for_test(&self, job_id: u64) -> u64 {
        self.token_tracker.get_token_count(job_id).await
    }

    /// D21: whether this host can read chat images, i.e. a VLM sidecar client
    /// is configured. The ONNX OCR/Florence models serve /v1/ocr and
    /// /v1/describe-image only; chat images never reached them.
    pub async fn image_input_available(&self) -> bool {
        self.vision_model_manager
            .read()
            .await
            .as_ref()
            .map_or(false, |m| m.has_vlm())
    }

    /// The same, for the synchronous `/v1/version` body. The lock is written
    /// only at start; while a writer holds it this reads false (fail closed).
    pub fn image_input_capability(&self) -> bool {
        let sidecar = self
            .vision_model_manager
            .try_read()
            .map(|g| g.as_ref().map_or(false, |m| m.has_vlm()))
            .unwrap_or(false);
        // NV4 (plan D14): or a projector is loaded for a model
        sidecar || self.native_image_host_now()
    }

    /// NV3 (plan D1): whether any model on this host reads images through
    /// its own projector. Synchronous; false while the engine lock is held
    /// for writing (only at start).
    fn native_image_host_now(&self) -> bool {
        !self.native_images.test_models.is_empty()
            || self
                .engine
                .try_read()
                .map(|g| g.as_ref().is_some_and(|e| e.image_input_any()))
                .unwrap_or(false)
    }

    /// NV3 (plan D1, D13): whether this host reads chat images through a
    /// model's own projector. When true, the VLM sidecar never reads chat
    /// images (it keeps `/v1/ocr` and `/v1/describe-image`).
    pub async fn native_image_host(&self) -> bool {
        !self.native_images.test_models.is_empty()
            || self
                .engine
                .read()
                .await
                .as_ref()
                .is_some_and(|e| e.image_input_any())
    }

    /// NV3 (plan D1): whether the model a request names (resolved as the
    /// request will be) has a projector.
    pub async fn native_image_model(&self, requested_model: &str) -> bool {
        if self.native_images.test_models.contains_key(requested_model) {
            return true;
        }
        let engine = self.engine.read().await.clone();
        match engine {
            Some(engine) => {
                let model_id = self.resolve_model_id(&engine, requested_model).await;
                engine.image_input_model(&model_id)
            }
            None => {
                (requested_model == "tiny-vicuna" || requested_model.is_empty())
                    && self
                        .native_images
                        .test_models
                        .contains_key(&*self.default_model_id.read().await)
            }
        }
    }

    /// NV3 (plan D3, D5, D16): take a message's images in for a model with a
    /// projector. In order: a projector for this model, no adapter, the
    /// count, the message total, the decode (in `spawn_blocking`, at most
    /// two at a time host-wide, a slot within `DECODE_WAIT_SECS` or
    /// `Busy`), the host cap, the measurement (in `spawn_blocking`, waiting
    /// for the model as the text path does). Any refusal: nothing is billed,
    /// nothing kept. Never bills (plan D10) and never logs an image's bytes,
    /// digest, format or name.
    pub async fn native_image_intake(
        &self,
        requested_model: &str,
        entries: Vec<serde_json::Value>,
        adapter_free: bool,
    ) -> Result<Vec<crate::api::native_vision::HeldImage>, crate::api::image_input::ImageRefusal>
    {
        self.native_image_intake_capped(
            requested_model,
            entries,
            adapter_free,
            self.max_images_per_message,
        )
        .await
    }

    /// [`native_image_intake`](Self::native_image_intake) with the count limit
    /// given by the caller. TC1 (plan D13): a `messages` request brings the
    /// images of ALL its user messages in one intake, under the request's own
    /// limit (the per-message limit was checked when the request was
    /// validated); the decoded total is the same 40 MB, over the whole request.
    pub async fn native_image_intake_capped(
        &self,
        requested_model: &str,
        entries: Vec<serde_json::Value>,
        adapter_free: bool,
        max_images: usize,
    ) -> Result<Vec<crate::api::native_vision::HeldImage>, crate::api::image_input::ImageRefusal>
    {
        use crate::api::image_input::{refusal_from_intake, ImageRefusal};
        let count = entries.len();
        if let Some(refusal) = crate::api::native_turn::native_refusal_before_intake(
            self.native_image_model(requested_model).await,
            adapter_free,
            count,
            max_images,
        ) {
            return Err(refusal);
        }
        let unreadable = ImageRefusal::Failed {
            unread: count,
            images: count,
        };
        // NV5: a decode slot within a minute, or the message is refused as
        // busy (nothing billed); never an open-ended wait
        let permit = match tokio::time::timeout(
            Duration::from_secs(crate::api::native_turn::DECODE_WAIT_SECS),
            self.native_images.decode_permits.clone().acquire_owned(),
        )
        .await
        {
            Ok(Ok(permit)) => permit,
            Ok(Err(_)) => return Err(unreadable),
            Err(_) => {
                info!(
                    "[NV3] no decode slot within {}s: {count} image(s) refused as busy",
                    crate::api::native_turn::DECODE_WAIT_SECS
                );
                return Err(ImageRefusal::Busy);
            }
        };
        let limits = self.native_images.limits.clone();
        let began = std::time::Instant::now();
        // the entries move to the decode thread (no copy of the base64)
        let prepared = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            crate::api::native_vision::prepare_images(&entries, &limits)
        })
        .await
        .map_err(|_| unreadable.clone())?
        .map_err(|e| refusal_from_intake(e, count))?;
        let mut counted = Vec::with_capacity(prepared.len());
        for image in &prepared {
            match self.native_images.host.try_reserve(image.rgb.len()) {
                Some(bytes) => counted.push(bytes),
                None => {
                    info!("[NV3] host image budget full: {count} image(s) refused");
                    return Err(ImageRefusal::HostFull);
                }
            }
        }
        let images: Vec<Arc<crate::api::native_vision::PreparedImage>> =
            prepared.into_iter().map(Arc::new).collect();
        let sizes = self
            .measure_native_images(requested_model, &images)
            .await
            .map_err(|e| {
                warn!("[NV3] {count} image(s) could not be measured: {e}");
                unreadable.clone()
            })?;
        if sizes.len() != images.len() {
            return Err(unreadable);
        }
        info!(
            "[NV3] {} image(s) read: {:?} cells, {} ms",
            images.len(),
            sizes.iter().map(|s| s.n_tokens).collect::<Vec<_>>(),
            began.elapsed().as_millis()
        );
        Ok(images
            .into_iter()
            .zip(sizes)
            .zip(counted)
            .map(|((image, size), bytes)| {
                crate::api::native_vision::HeldImage::new(image, size, bytes)
            })
            .collect())
    }

    /// The size of each image as the model reads it (plan D5): through the
    /// engine (blocking, so in `spawn_blocking`; it waits for the model as
    /// the text path does), or the test seam's fixed size.
    async fn measure_native_images(
        &self,
        requested_model: &str,
        images: &[Arc<crate::api::native_vision::PreparedImage>],
    ) -> anyhow::Result<Vec<crate::inference::vision_prompt::ImageSize>> {
        if let Some(size) = self.native_images.test_models.get(requested_model) {
            return Ok(vec![*size; images.len()]);
        }
        let engine = self
            .engine
            .read()
            .await
            .clone()
            .ok_or_else(|| anyhow::anyhow!("no engine"))?;
        let model_id = self.resolve_model_id(&engine, requested_model).await;
        if let Some(size) = self.native_images.test_models.get(&model_id) {
            return Ok(vec![*size; images.len()]);
        }
        // NV5: waits for the model behind another chat's reply with no
        // limit, as the text path's token count does (a busy host makes the
        // image turn wait, never refuses a valid image)
        let images = images.to_vec();
        tokio::task::spawn_blocking(move || engine.measure_images(&model_id, &images))
            .await
            .map_err(|e| anyhow::anyhow!("measurement task failed: {e}"))?
    }

    /// Test seam (NV3/NV4): treat `model_id` as a model with a projector,
    /// each image measured as `size`, without loading one.
    #[doc(hidden)]
    pub fn set_native_image_model_for_test(
        &mut self,
        model_id: &str,
        size: crate::inference::vision_prompt::ImageSize,
    ) {
        self.native_images
            .test_models
            .insert(model_id.to_string(), size);
    }

    /// Test seam: the native image limits (per chat, per host, per message).
    #[doc(hidden)]
    pub fn set_native_image_limits_for_test(
        &mut self,
        session_max_bytes: usize,
        host_max_bytes: usize,
        message_max_bytes: usize,
    ) {
        self.native_images.session_max_bytes = session_max_bytes;
        self.native_images.host = crate::api::native_vision::HostImageBytes::new(host_max_bytes);
        self.native_images.limits.max_decoded_bytes = message_max_bytes;
    }

    /// Test seam: the host-wide decode permits (plan D3), to hold them.
    #[doc(hidden)]
    pub fn decode_permits_for_test(&self) -> Arc<tokio::sync::Semaphore> {
        self.native_images.decode_permits.clone()
    }

    /// Bytes of image pixels held across the host (NV3, plan D7).
    pub fn held_image_bytes(&self) -> usize {
        self.native_images.host.held()
    }

    /// `/v1/ws`'s message and frame limit (plan D16).
    pub fn ws_max_message_bytes(&self) -> usize {
        self.native_images.ws_max_message_bytes
    }

    /// UKH1 U11: whether the loaded engine keeps a chat session's context
    /// between turns (`LLAMA_SESSION_CONTEXT_REUSE`). False with no engine.
    /// Advertised as `capabilities.sessionContextReuse` in `/v1/version`.
    pub fn session_context_reuse_capability(&self) -> bool {
        self.engine
            .try_read()
            .map(|g| g.as_ref().map_or(false, |e| e.session_reuse_enabled()))
            .unwrap_or(false)
    }

    /// NP2: the session key that keys a WebSocket request's proof content
    /// commitments: the key THIS connection stored for this session (never
    /// another connection's), or `None` (the job then gets a random
    /// in-memory key). The one source both WebSocket inference call sites use.
    pub async fn proof_session_key_for(
        &self,
        conn_id: &str,
        session_id: Option<&str>,
    ) -> Option<[u8; 32]> {
        self.session_key_store
            .get_key_for(conn_id, session_id?)
            .await
    }

    /// NP2: the proof key for one WebSocket inference request, chosen by the
    /// session the REQUEST names (`request.session_id`, after the branch's
    /// own stamping), looked up for THIS connection only. Never the
    /// connection's session paired with another request's job.
    pub async fn proof_session_key_for_request(
        &self,
        conn_id: &str,
        request: &InferenceRequest,
    ) -> Option<[u8; 32]> {
        self.proof_session_key_for(conn_id, request.session_id.as_deref())
            .await
    }

    /// Get session key metrics
    pub async fn session_key_metrics(&self) -> SessionKeyMetrics {
        SessionKeyMetrics {
            active_sessions: self.session_key_store.count().await,
        }
    }

    pub async fn connection_stats(&self) -> ConnectionStats {
        self.connection_pool.stats().await
    }

    /// Signal the HTTP server to stop accepting and wait, bounded by
    /// [`SHUTDOWN_DRAIN`], for it to finish draining. Returns whether the
    /// listener actually closed within the bound (false = still draining, e.g. a
    /// long response in flight; the caller decides what that means for it).
    pub async fn shutdown(mut self) -> bool {
        if let Some(sweeper) = self
            .expiry_sweeper
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take()
        {
            sweeper.cancel();
        }
        if let Some(tasks) = self
            .session_context_tasks
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take()
        {
            tasks.cancel();
        }
        if let Some(tasks) = self
            .session_history_tasks
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take()
        {
            tasks.cancel();
        }
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        match self.server_task.take() {
            // Ok(Err(_)) is a panicked serve task: nothing drained, say so.
            Some(task) => matches!(tokio::time::timeout(SHUTDOWN_DRAIN, task).await, Ok(Ok(()))),
            None => true,
        }
    }

    pub async fn handle_inference_request(
        &self,
        request: InferenceRequest,
        client_ip: String,
    ) -> Result<InferenceResponse, ApiError> {
        // Validate request
        request.validate()?;

        // Check rate limit
        if self.config.require_api_key {
            // Rate limit by API key if available
        } else {
            self.rate_limiter.check_rate_limit(&client_ip).await?;
        }

        // Check circuit breaker
        if self.config.enable_circuit_breaker && self.circuit_breaker.is_open().await {
            return Err(ApiError::CircuitBreakerOpen);
        }

        // Get engine
        let engine_guard = self.engine.read().await;
        let engine = engine_guard.as_ref().ok_or_else(|| {
            ApiError::ServiceUnavailable("inference engine not initialized".to_string())
        })?;

        // Use default model ID if model field is "tiny-vicuna" or similar
        let model_id = if request.model == "tiny-vicuna" || request.model.is_empty() {
            self.default_model_id.read().await.clone()
        } else {
            // Check if this specific model ID is loaded
            let loaded_models = engine.list_loaded_models().await;
            if loaded_models.contains(&request.model) {
                request.model.clone()
            } else {
                // Fall back to default
                self.default_model_id.read().await.clone()
            }
        };

        // Web search integration (v8.7.0+)
        let mut search_metadata: Option<(bool, u32, String)> = None;
        let mut search_context = String::new();

        if request.web_search == Some(true) {
            info!("Web search requested for inference");

            // Get search service
            let search_service_guard = self.search_service.read().await;
            if let Some(search_service) = search_service_guard.as_ref() {
                if search_service.is_enabled() {
                    // Extract search queries from request or derive from prompt (v8.7.11+)
                    // Use extract_last_user_query to strip Harmony markers and get actual query
                    let queries = if let Some(ref custom_queries) = request.search_queries {
                        custom_queries.clone()
                    } else {
                        // Extract last user query, stripping Harmony chat markers
                        let query = crate::search::query_extractor::extract_last_user_query(
                            &request.prompt,
                        );
                        vec![query]
                    };

                    // Limit number of searches
                    let max_searches = std::cmp::min(request.max_searches, 20) as usize;
                    let queries_to_search: Vec<_> =
                        queries.into_iter().take(max_searches).collect();
                    let queries_count = queries_to_search.len() as u32;

                    // Log the actual search query for debugging
                    debug!("🔍 Search queries (cleaned): {:?}", queries_to_search);

                    // Perform searches with content fetching (Phase 9)
                    let mut all_results = Vec::new();
                    let mut provider_name = String::new();
                    let mut content_fetched_count = 0usize;

                    for query in &queries_to_search {
                        // Use search_with_content to fetch actual page content
                        match search_service.search_with_content(query, Some(5)).await {
                            Ok(result) => {
                                provider_name = result.provider.clone();
                                content_fetched_count += result.content_fetched_count;
                                all_results.extend(result.results);
                            }
                            Err(e) => {
                                warn!(
                                    "Search failed for a query of {} chars: {}",
                                    query.chars().count(),
                                    e
                                );
                            }
                        }
                    }

                    if !all_results.is_empty() {
                        // Format search results with content (Phase 9)
                        // Uses actual page content when available, falls back to snippets
                        search_context = format!(
                            "\n{}\n",
                            crate::search::query_extractor::format_results_with_content_for_prompt(
                                &all_results,
                                8000
                            )
                        );
                        search_metadata = Some((true, queries_count, provider_name));
                        info!(
                            "Web search completed: {} results ({} with content) from {} queries",
                            all_results.len(),
                            content_fetched_count,
                            queries_count
                        );
                    }
                } else {
                    warn!("Web search requested but search service is disabled");
                }
            } else {
                warn!("Web search requested but search service is not available");
            }
        }

        // Build prompt with search context (if any) and conversation context
        let prompt_with_search =
            crate::utils::context::prompt_with_search_results(&request.prompt, &search_context);
        let full_prompt = build_prompt_with_context(
            &request.conversation_context,
            &prompt_with_search,
            request.thinking.as_deref(),
        );

        if !request.conversation_context.is_empty() {
            info!(
                "Processing with {} context messages, ~{} tokens",
                request.conversation_context.len(),
                count_context_tokens(&request.conversation_context)
            );
        }

        // Parse job_id early (needed for prompt hash storage). SI1: never the
        // label on the encrypted path (`billed_job`).
        let job_id = request.billed_job();

        // DX1 (plan D6): a REST reply is counted as one lump after the engine
        // has run, so its tokens are promised BEFORE it runs: up to
        // `max_tokens`, cut to what the deposit can still pay. Nothing left
        // (the room went between the route's gate and here): refused before
        // the engine is called. The reservation is held across the call; any
        // early return below drops it, which gives all of it back.
        let mut deposit_hold: Option<crate::contracts::checkpoint_manager::Reservation> = None;
        if let (Some(jid), Some(cm)) = (job_id, self.get_checkpoint_manager().await) {
            match cm.reserve_up_to(jid, u64::from(request.max_tokens)).await {
                crate::contracts::checkpoint_manager::Reserve::Granted(held) => {
                    deposit_hold = Some(held);
                }
                crate::contracts::checkpoint_manager::Reserve::UsedUp
                | crate::contracts::checkpoint_manager::Reserve::Gone => {
                    warn!(
                        "[DX1] job {}: DEPOSIT_EXHAUSTED, POST /v1/inference refused before the engine ran",
                        jid
                    );
                    return Err(ApiError::DepositExhausted { job_id: jid });
                }
            }
        }
        // The engine may generate what was granted and no more (a host with
        // no checkpoint manager has no ledger: the client's own limit).
        let granted_max_tokens = deposit_hold
            .as_ref()
            .map_or(request.max_tokens as usize, |held| held.held() as usize);

        // Phase 4 / NP2 (8.67.0): bind the prompt to the job's proof as a KEYED
        // commitment. The REST path has no session key, so the job gets a
        // random in-memory key; never a plain hash of the prompt.
        if let Some(jid) = job_id {
            if let Some(cm) = self.checkpoint_manager.read().await.as_ref() {
                cm.set_prompt_content(jid, &full_prompt, None).await;
            }
        }

        // Phase 3: Track user message for checkpoint publishing (v8.11.0)
        // Extract just the last user message from Harmony format (v8.12.0 - Bug fix)
        // SI1 (SI-D5): the backup is kept by the caller's state key alone.
        if let Some(ref state_key) = request.state_key {
            if let Some(cm) = self.checkpoint_manager.read().await.as_ref() {
                let user_content = crate::checkpoint::extract_last_user_message(&request.prompt);
                cm.track_conversation_message(state_key, "user", &user_content, false)
                    .await;
            }
        }

        // Create inference request for the engine
        let (repeat_pen, freq_pen, pres_pen, _) = crate::inference::get_penalty_defaults();
        let engine_request = crate::inference::InferenceRequest {
            model_id: model_id.clone(),
            prompt: full_prompt,
            max_tokens: granted_max_tokens,
            temperature: request.temperature,
            top_p: 0.9,
            top_k: 40,
            repeat_penalty: repeat_pen,
            frequency_penalty: freq_pen,
            presence_penalty: pres_pen,
            min_p: 0.0,
            seed: request.seed,
            stop_sequences: vec![],
            stream: false,
            cancel_flag: None,
            token_sender: None,
            result_sender: None,
            images: Vec::new(),
        };

        // Run inference with real model
        let result = engine.run_inference(engine_request).await.map_err(|e| {
            let msg = format!("{}", e);
            if msg.contains("exceeds context window") {
                ApiError::InvalidRequest(msg)
            } else {
                ApiError::InternalError(format!("Inference failed: {}", e))
            }
        })?;

        // Convert to API response (include search metadata if search was performed)
        let (web_search_performed, search_queries_count, search_provider) =
            if let Some((performed, count, provider)) = search_metadata {
                (Some(performed), Some(count), Some(provider))
            } else {
                (None, None, None)
            };

        let response = InferenceResponse {
            model: request.model.clone(),
            content: result.text.clone(),
            tokens_used: result.tokens_generated as u32,
            finish_reason: result.finish_reason,
            request_id: request
                .request_id
                .clone()
                .unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
            chain_id: request.chain_id,
            chain_name: None,
            native_token: None,
            web_search_performed,
            search_queries_count,
            search_provider,
            usage: result.context_usage.map(|cu| UsageInfo {
                prompt_tokens: cu.prompt_tokens as u32,
                completion_tokens: cu.completion_tokens as u32,
                total_tokens: cu.total_tokens as u32,
                context_window_size: cu.context_window_size as u32,
            }),
        };

        // Phase 4: Store response hash for proof binding (non-streaming path - v8.10.0+)
        // In non-streaming, we have the complete response immediately
        if let Some(jid) = job_id {
            if let Some(cm) = self.checkpoint_manager.read().await.as_ref() {
                // Append entire response and finalize in one go
                cm.append_response(jid, &result.text).await;
                let _ = cm.finalize_response_hash(jid).await;
            }
        }

        // Phase 4.2: Track assistant response for checkpoint publishing (v8.11.0)
        if let Some(ref state_key) = request.state_key {
            if let Some(cm) = self.checkpoint_manager.read().await.as_ref() {
                cm.track_conversation_message(state_key, "assistant", &result.text, false)
                    .await;
            }
        }

        if let Some(jid) = job_id {
            info!("📊 Job {} completed: {} tokens", jid, response.tokens_used);
            if let Some(cm) = self.checkpoint_manager.read().await.as_ref() {
                if let Err(e) = cm
                    .track_tokens(jid, response.tokens_used as u64, request.state_key.clone())
                    .await
                {
                    warn!("Token tracking failed for job {}: {}", jid, e);
                }
                // DX1 (plan D6, D5): counted, so the promise is given back;
                // and a lump has no turn end of its own, so if it used up the
                // deposit its tail is claimed now.
                drop(deposit_hold.take());
                let _ = cm.claim_tail_if_spent(jid).await;
            } else {
                self.token_tracker
                    .track_tokens(
                        Some(jid),
                        response.tokens_used as usize,
                        request.session_id.clone(),
                    )
                    .await;
            }
        }

        // Record success
        if self.config.enable_circuit_breaker {
            self.circuit_breaker.record_success().await;
        }

        Ok(response)
    }

    /// `session_adapter` says whether THIS connection asked for an E.2
    /// serve-back adapter, and under which SERVER-MINTED registry key.
    ///
    /// The key never comes from the wire (round-2 F1-R2: keying it on
    /// `request.session_id`, or on the connection's own `session_id`, let a
    /// client name another's session and resolve to their private adapter).
    /// It is resolved through the REGISTRY here rather than cached as a path,
    /// so an eviction is always seen (round-1 F1(b)); a `Required` adapter
    /// that has gone missing fails the request instead of quietly answering
    /// from the base model.
    ///
    /// `proof_session_key` (NP2, 8.67.0) is the requesting connection's
    /// symmetric session key, used only to derive the job's proof content key
    /// (`crypto::proof_content`); `None` on a connection without one.
    #[allow(clippy::too_many_arguments)]
    pub async fn handle_streaming_request(
        &self,
        request: InferenceRequest,
        client_ip: String,
        cancel_flag: Option<Arc<std::sync::atomic::AtomicBool>>,
        reuse: Option<crate::inference::session_reuse::ReuseOwner>,
        history_windowed: bool,
        session_adapter: crate::training::serve::SessionAdapter,
        proof_session_key: Option<[u8; 32]>,
    ) -> Result<
        (
            crate::api::turn_producer::TurnFrames,
            tokio::sync::oneshot::Receiver<crate::inference::InferenceResult>,
        ),
        ApiError,
    > {
        self.handle_streaming_request_with_images(
            request,
            client_ip,
            cancel_flag,
            reuse,
            history_windowed,
            session_adapter,
            proof_session_key,
            None,
        )
        .await
    }

    /// [`handle_streaming_request`](Self::handle_streaming_request) with the
    /// turn's images (NV3/NV4, plan D4, D11, D12). `images: None` is today's
    /// request exactly. With `Some`, `request.conversation_context` already
    /// carries the markers of the history's images (`session_turn_native`)
    /// and the new message's are rendered here; the marker count must equal
    /// the image count before anything is committed or tracked; the proof
    /// commits `native_vision::proof_bytes` (images' digests included); the
    /// checkpoint text never carries a marker; nothing is billed for images.
    #[allow(clippy::too_many_arguments)]
    pub async fn handle_streaming_request_with_images(
        &self,
        request: InferenceRequest,
        client_ip: String,
        cancel_flag: Option<Arc<std::sync::atomic::AtomicBool>>,
        reuse: Option<crate::inference::session_reuse::ReuseOwner>,
        history_windowed: bool,
        session_adapter: crate::training::serve::SessionAdapter,
        proof_session_key: Option<[u8; 32]>,
        images: Option<crate::api::native_turn::ImagePrompt>,
    ) -> Result<
        (
            crate::api::turn_producer::TurnFrames,
            tokio::sync::oneshot::Receiver<crate::inference::InferenceResult>,
        ),
        ApiError,
    > {
        // Validate and check limits (same as non-streaming)
        request.validate()?;

        // Resolved FIRST (round-2 F-C). This used to sit at the end of the
        // preamble, so a request that was about to be refused had already
        // burned a rate-limit token, run outbound web searches, OVERWRITTEN
        // the prompt hash bound to this job (proof state) and appended a user
        // turn to the checkpoint history that would never get a reply.
        // E.2 resolution: through the registry, and fail-closed.
        let adapter_path = {
            let deps = self.training_deps.read().await.clone();
            let resolved = match (&session_adapter, deps) {
                (crate::training::serve::SessionAdapter::None, _) => Ok(None),
                (want, Some(deps)) => deps.adapters.resolve(want),
                // Round-4 F-R4-5: no `{want:?}` here — Debug on a
                // `Required` renders the minted key, and this string is
                // shipped to the client. The caller logs it instead.
                (_, None) => Err(crate::training::serve::ServeError::Validation(
 "this session asked for a LoRA adapter but training is not enabled on this node"
                        .to_string(),
                )),
            };
            match resolved {
                Ok(path) => path,
                Err(error) => {
                    error!("Serve-back resolution failed for {session_adapter:?}: {error}");
                    return Err(ApiError::InternalError(error.to_string()));
                }
            }
        };
        self.rate_limiter.check_rate_limit(&client_ip).await?;

        if self.config.enable_circuit_breaker && self.circuit_breaker.is_open().await {
            return Err(ApiError::CircuitBreakerOpen);
        }

        // Get engine (same as non-streaming)
        let engine_guard = self.engine.read().await;
        let engine = engine_guard.as_ref().ok_or_else(|| {
            ApiError::ServiceUnavailable("inference engine not initialized".to_string())
        })?;

        // Use default model ID if model field is "tiny-vicuna" or similar
        let model_id = if request.model == "tiny-vicuna" || request.model.is_empty() {
            self.default_model_id.read().await.clone()
        } else {
            // Check if this specific model ID is loaded
            let loaded_models = engine.list_loaded_models().await;
            if loaded_models.contains(&request.model) {
                request.model.clone()
            } else {
                // Fall back to default
                self.default_model_id.read().await.clone()
            }
        };

        // Web search integration for streaming (v8.7.5+)
        let mut search_context = String::new();
        // NP1.2 (v8.66.0): search is opt-in. Only an explicit `web_search: true`
        // searches; an absent field or `false` never does.
        let decision =
            crate::search::query_extractor::search_decision(request.web_search, &request.prompt);
        let should_search = decision.should_search();

        if should_search {
            info!(
                "🔍 Web search triggered for streaming inference (explicit={}, auto-detected={})",
                decision == crate::search::query_extractor::SearchDecision::Explicit,
                decision == crate::search::query_extractor::SearchDecision::AutoDetected
            );

            // Get search service
            let search_service_guard = self.search_service.read().await;
            if let Some(search_service) = search_service_guard.as_ref() {
                if search_service.is_enabled() {
                    // Extract search queries from request or derive from prompt (v8.7.11+)
                    // Use extract_last_user_query to strip Harmony markers and get actual query
                    let queries = if let Some(ref custom_queries) = request.search_queries {
                        custom_queries.clone()
                    } else {
                        // Extract last user query, stripping Harmony chat markers
                        let query = crate::search::query_extractor::extract_last_user_query(
                            &request.prompt,
                        );
                        vec![query]
                    };

                    // Limit number of searches
                    let max_searches = std::cmp::min(request.max_searches, 20) as usize;
                    let queries_to_search: Vec<_> =
                        queries.into_iter().take(max_searches).collect();

                    // Log the actual search query for debugging
                    debug!("🔍 Search queries (cleaned): {:?}", queries_to_search);

                    // Perform searches with content fetching (Phase 9)
                    let mut all_results = Vec::new();
                    let mut content_fetched_count = 0usize;

                    for query in &queries_to_search {
                        // Use search_with_content to fetch actual page content
                        match search_service.search_with_content(query, Some(5)).await {
                            Ok(result) => {
                                content_fetched_count += result.content_fetched_count;
                                all_results.extend(result.results);
                            }
                            Err(e) => {
                                warn!(
                                    "Search failed for a streaming query of {} chars: {}",
                                    query.chars().count(),
                                    e
                                );
                            }
                        }
                    }

                    if !all_results.is_empty() {
                        // Format search results with content (Phase 9)
                        search_context = format!(
                            "\n{}\n",
                            crate::search::query_extractor::format_results_with_content_for_prompt(
                                &all_results,
                                8000
                            )
                        );
                        info!(
                            "🔍 Web search completed for streaming: {} results ({} with content)",
                            all_results.len(),
                            content_fetched_count
                        );
                    }
                } else {
                    warn!("🔍 Web search requested but search service is disabled");
                }
            } else {
                warn!("🔍 Web search requested but search service is not available");
            }
        }

        // Build prompt with search context (if any) and conversation context
        // NV3 (plan D4): the new message's images go in front of its text
        let prompt_with_search = match images.as_ref() {
            Some(ip) => crate::utils::context::prompt_with_search_results(
                &crate::api::native_turn::render_latest(&request.prompt, ip.latest_images),
                &search_context,
            ),
            None => {
                crate::utils::context::prompt_with_search_results(&request.prompt, &search_context)
            }
        };
        // Plans D22d and D24: when the caller has already chosen the history
        // window (`session_turn`), every message of it is rendered. Otherwise
        // the last-10 rule as before 8.67.3.
        let full_prompt = if reuse.is_some() || history_windowed {
            build_prompt_with_history_window(
                &request.conversation_context,
                &prompt_with_search,
                request.thinking.as_deref(),
            )
        } else {
            build_prompt_with_context(
                &request.conversation_context,
                &prompt_with_search,
                request.thinking.as_deref(),
            )
        };

        if !request.conversation_context.is_empty() {
            info!(
                "Processing streaming request with {} context messages",
                request.conversation_context.len()
            );
        }

        // Parse job_id early (needed for prompt hash storage)
        // SDK sends "139n" format, so we strip trailing 'n'. SI1: never the
        // label on the encrypted path (`billed_job`).
        let job_id = request.billed_job();

        // NV3 (plan D4): one marker per image, in order, or nothing goes further
        if let Some(ip) = images.as_ref() {
            if let Err(e) =
                crate::api::native_turn::check_prompt_images(&full_prompt, ip.images.len())
            {
                error!("[NV3] {e}; the turn is not run");
                return Err(ApiError::InternalError(
                    "the prompt's images could not be put in order".to_string(),
                ));
            }
        }

        // Phase 4 / NP2 (8.67.0): bind the prompt to the job's proof as a KEYED
        // commitment, keyed from this connection's session key when it has one
        // (the client can recompute it), else a random in-memory per-job key.
        // NV4 (plan D11): a prompt with images commits their digests too.
        let checkpoint_manager = self.checkpoint_manager.read().await.clone();
        if let Some(jid) = job_id {
            if let Some(cm) = checkpoint_manager.as_ref() {
                match images.as_ref().filter(|ip| !ip.images.is_empty()) {
                    Some(ip) => {
                        let committed = crate::api::native_vision::proof_bytes(
                            &full_prompt,
                            crate::api::native_vision::media_marker(),
                            &ip.digests(),
                        );
                        cm.set_prompt_content_bytes(jid, &committed, proof_session_key.as_ref())
                            .await;
                    }
                    None => {
                        cm.set_prompt_content(jid, &full_prompt, proof_session_key.as_ref())
                            .await;
                    }
                }
            }
        }

        // Phase 3: Track user message for checkpoint publishing (v8.11.0)
        // Extract just the last user message from Harmony format (v8.12.0 - Bug fix)
        // NV4 (plan D12): the user's text only, never a marker or an image
        // SI1 (SI-D5): the backup is kept by the caller's state key alone.
        if let Some(ref state_key) = request.state_key {
            if let Some(cm) = checkpoint_manager.as_ref() {
                let mut user_content =
                    crate::checkpoint::extract_last_user_message(&request.prompt);
                if images.is_some() {
                    user_content = crate::api::native_vision::strip_media_marker(&user_content);
                }
                cm.track_conversation_message(state_key, "user", &user_content, false)
                    .await;
            }
        }

        // Log the request for debugging
        info!(
            "Streaming inference request: model={}, prompt_len={}, max_tokens={}",
            model_id,
            full_prompt.len(),
            request.max_tokens
        );

        // DX1 (plan D3): a deposit stop must be able to stop the engine, so a
        // turn that was given no flag (its session is not in the store) makes
        // one: the same flag for the engine and for the billing.
        let cancel_flag = Some(cancel_flag.unwrap_or_default());
        let billing_flag = cancel_flag.clone();

        // Create inference request for the engine with stream=true
        let (repeat_pen, freq_pen, pres_pen, _) = crate::inference::get_penalty_defaults();
        let engine_request = crate::inference::InferenceRequest {
            model_id: model_id.clone(),
            prompt: full_prompt,
            max_tokens: request.max_tokens as usize,
            temperature: request.temperature,
            top_p: 0.9,
            top_k: 40,
            repeat_penalty: repeat_pen,
            frequency_penalty: freq_pen,
            presence_penalty: pres_pen,
            min_p: 0.0,
            seed: request.seed,
            stop_sequences: vec![],
            stream: true, // Enable streaming!
            cancel_flag,
            token_sender: None,
            result_sender: None,
            images: images.map(|ip| ip.images).unwrap_or_default(),
        };

        // Run streaming inference with real model
        let (token_stream, result_rx) = engine
            .run_inference_stream_for_session(engine_request, adapter_path, reuse)
            .await
            .map_err(|e| {
                error!("Failed to start streaming inference: {}", e);
                ApiError::InternalError(format!("Streaming inference failed: {}", e))
            })?;

        let (tx, rx) = mpsc::channel(100);
        // CC1 (plan D1a): fired by the producer when the turn has been counted.
        let (counted_tx, counted_rx) = tokio::sync::oneshot::channel();

        // Log job tracking once at start
        if let Some(jid) = job_id {
            info!("📝 Streaming job {} started", jid);
        }

        // CC1 (plan D1): the producer counts a frame when its consumer has
        // written it (`turn_producer`); the billing calls and their order are
        // those this task made itself up to 8.71.0.
        let billing = crate::api::turn_producer::JobBilling {
            job_id,
            label: request.session_id.clone(),
            state_key: request.state_key.clone(),
            checkpoint_manager,
            token_tracker: self.token_tracker.clone(),
 proof_interval: Default::default(),
 cancel_flag: billing_flag,
 reservation: Default::default(),
        };
        tokio::spawn(crate::api::turn_producer::run_prompt_producer(
            token_stream,
            tx,
            billing,
            request.chain_id,
            counted_tx,
        ));

        // Record success
        if self.config.enable_circuit_breaker {
            self.circuit_breaker.record_success().await;
        }

        Ok((
            crate::api::turn_producer::TurnFrames::new(rx, counted_rx),
            result_rx,
        ))
    }

    // === TC1: tool calling by the model's own chat template ===

    /// TC1 (plan D4): what the load check stored for the chat model a request
    /// names, resolved as the request will be. `None` when the host does not
    /// offer tool calling for it.
    pub async fn tool_calling_for(
        &self,
        requested_model: &str,
    ) -> Option<Arc<crate::api::tool_calling::model::ToolCallingModel>> {
        let engine = self.engine.read().await.clone()?;
        let model_id = self.resolve_model_id(&engine, requested_model).await;
        engine.tool_calling_model(&model_id)
    }

    /// TC1 (plan D3a, D6): what a tool-calling turn is run with. The client holds
    /// the conversation: no stored history, nothing stored afterwards, no
    /// summary; context reuse by matching tokens, with the session's owner.
    pub async fn tool_turn_inputs(
        &self,
        conn_id: &str,
        session_id: Option<&str>,
        state_key: Option<&crate::api::session_scope::StateKey>,
        job_id: Option<u64>,
        session_key: Option<&[u8; 32]>,
        adapter_free: bool,
        reuse_alive: &Arc<std::sync::atomic::AtomicBool>,
        // The request's images in the order its prompt shows them (plan D13).
        // The client holds them as it holds the text: none is stored.
        images: &[crate::api::native_vision::HeldImage],
    ) -> TurnInputs {
        let owner = match (session_id, state_key) {
            (Some(sid), Some(state_key)) => {
                let reuse_enabled = self
                    .engine
                    .read()
                    .await
                    .as_ref()
                    .is_some_and(|engine| engine.session_reuse_enabled());
                reuse_owner(
                    reuse_enabled,
                    conn_id,
                    sid,
                    state_key,
                    job_id,
                    session_key,
                    adapter_free,
                    reuse_alive,
                )
            }
            _ => None,
        };
        TurnInputs {
            latest: String::new(),
            history: Vec::new(),
            owner,
            store_turn: false,
            windowed: true,
            held: None,
            summary: None,
            summarised: 0,
            pending_summary: None,
            native: if images.is_empty() {
                None
            } else {
                Some(crate::api::native_turn::NativeTurn::new_only(images, false, 0))
            },
            kept: None,
        }
    }

    /// TC1 (contract section 2): `capabilities.toolCalling`. True when the host
    /// turned the feature on AND its loaded chat model passed the check at load.
    pub async fn tool_calling_capability(&self) -> bool {
        self.tool_calling_for("").await.is_some()
    }

    /// CS1 (plan D12): the window of `requested_model` when this host writes a
    /// summary of a conversation the client holds (`capabilities.conversationSummary`):
    /// summarising on, tool calling offered for the model, and a window of at
    /// least HC1's minimum. `None` otherwise, and when the window is not known.
    pub async fn conversation_summary_window(&self, requested_model: &str) -> Option<usize> {
        let engine = self.engine.read().await.clone()?;
        let model_id = self.resolve_model_id(&engine, requested_model).await;
        let n_ctx = engine.model_context_size(&model_id);
        let tool_calling = engine.tool_calling_model(&model_id).is_some();
        if crate::api::tool_calling::summary::offered(
            self.history_compaction.enabled,
            tool_calling,
            n_ctx,
        ) {
            n_ctx
        } else {
            None
        }
    }

    /// TC1 (plan D3a, D3b, D10, D11): run a tool-calling turn that was validated
    /// and rendered (`tool_calling::serve::prepare`).
    ///
    /// Beside the stream a `prompt` turn gets, frame for frame, the responses
    /// carry the parsed changes (`parsed`) and the last one the final message
    /// (`message`). What a `prompt` turn does and this does not: web search, the
    /// stored history, history compaction, and the checkpoint publisher's copy
    /// of the conversation (plan D3b: nothing of a tool turn is handed to it).
    /// Tokens are counted, the reply's bytes are appended for the proof and the
    /// prompt's content is bound to the job exactly as for a `prompt` turn.
    #[allow(clippy::too_many_arguments)]
    pub async fn handle_tool_turn(
        &self,
        prepared: crate::api::tool_calling::serve::PreparedTurn,
        requested_model: &str,
        max_tokens: u32,
        temperature: f32,
        seed: Option<u64>,
        // SI1 (SI-D1): the job of the connection or of the frame's own scope,
        // never a label; `state_key` the caller's own (a signer's) key.
        job_id: Option<u64>,
        state_key: Option<crate::api::session_scope::StateKey>,
        chain_id: Option<u64>,
        client_ip: String,
        cancel_flag: Option<Arc<std::sync::atomic::AtomicBool>>,
        reuse: Option<crate::inference::session_reuse::ReuseOwner>,
        proof_session_key: Option<[u8; 32]>,
        // The turn's images, read and measured, in the order of the prompt (plan
        // D13); `None` on a turn without images.
        native: Option<crate::api::native_turn::NativeTurn>,
    ) -> Result<
        (
            crate::api::turn_producer::TurnFrames,
            tokio::sync::oneshot::Receiver<crate::inference::InferenceResult>,
        ),
        ApiError,
    > {
        use crate::api::tool_calling::serve::spawn_parser;

        self.rate_limiter.check_rate_limit(&client_ip).await?;
        if self.config.enable_circuit_breaker && self.circuit_breaker.is_open().await {
            return Err(ApiError::CircuitBreakerOpen);
        }
        let engine = self.engine.read().await.clone().ok_or_else(|| {
            ApiError::ServiceUnavailable("inference engine not initialized".to_string())
        })?;
        let model_id = self.resolve_model_id(&engine, requested_model).await;

        // What the `prompt` path's own validation refuses (review, 5 December).
        if requested_model.is_empty() {
            return Err(ApiError::ValidationError {
                field: "model".to_string(),
                message: "Model name cannot be empty".to_string(),
            });
        }
        if max_tokens == 0 {
            return Err(ApiError::ValidationError {
                field: "max_tokens".to_string(),
                message: "max_tokens must be greater than 0".to_string(),
            });
        }
        if !(0.0..=2.0).contains(&temperature) {
            return Err(ApiError::ValidationError {
                field: "temperature".to_string(),
                message: "Temperature must be between 0 and 2".to_string(),
            });
        }

        // The parse session and the prompt's token count come from the model's
        // own vocabulary copy (kept by the load check): nothing here takes the
        // engine's models mutex, which a generation holds from start to end, so
        // this connection is never left unread behind another session's reply.
        // The work itself (a template render, a tokeniser pass) runs off the
        // async threads.
        let (session, prompt_tokens) = {
            let tool_model = prepared.tool_model.clone();
            let request = prepared.request.clone();
            let thinking = prepared.thinking;
            let rendered = prepared.rendered.clone();
            tokio::task::spawn_blocking(move || {
                (
                    tool_model.own_session(&request, thinking),
                    tool_model.prompt_tokens(&rendered),
                )
            })
            .await
            .map_err(|_| {
                ApiError::InternalError(crate::api::tool_calling::serve::PARSER_NOT_MADE.to_string())
            })?
        };
        let session = session.and_then(Result::ok).ok_or_else(|| {
            ApiError::InternalError(crate::api::tool_calling::serve::PARSER_NOT_MADE.to_string())
        })?;
        // A conversation longer than the context is refused HERE, with the
        // existing refusal and before anything is generated or billed. Left to
        // the engine it would fail inside the generation task and the client
        // would see an empty turn (review, 5 December). An agent's conversation
        // grows until it reaches this, so it is an ordinary ending, not an edge.
        // An image counts with every cell it fills (its vision tokens included).
        let turn_images: Vec<Arc<crate::api::native_vision::PreparedImage>> = native
            .as_ref()
            .map(|turn| turn.prompt.images.clone())
            .unwrap_or_default();
        if turn_images.len() != prepared.rendered.image_breaks.len() {
            return Err(ApiError::InternalError(
                "the turn's images could not be put in order".to_string(),
            ));
        }
        let image_cells = native.as_ref().map(|turn| turn.image_tokens).unwrap_or(0);
        let prompt_tokens = prompt_tokens.map(|tokens| tokens + image_cells);
        if let (Some(tokens), Some(context)) = (prompt_tokens, engine.model_context_size(&model_id))
        {
            if tokens >= context {
                return Err(ApiError::InternalError(format!(
                    "Prompt ({tokens} tokens) exceeds context window ({context} tokens) by {} tokens",
                    tokens - context
                )));
            }
        }
        // CS1 (plan D10): a summary turn's prompt must also leave the room its
        // reply needs. Refused here as the check above refuses, before anything
        // is generated or billed; the words "exceeds context window" give the
        // client TOKEN_LIMIT_EXCEEDED with the prompt's true count and the
        // window. Every other turn has no room to keep (0) and skips this.
        let room = prepared.reply_room;
        if room > 0 {
            if let (Some(tokens), Some(context)) =
                (prompt_tokens, engine.model_context_size(&model_id))
            {
                if !crate::api::tool_calling::summary::leaves_room(tokens, context, room) {
                    return Err(ApiError::InternalError(format!(
                        "Prompt ({tokens} tokens) with room for a summary ({room} tokens) exceeds context window ({context} tokens) by {} tokens",
                        tokens.saturating_add(room).saturating_sub(context)
                    )));
                }
            }
        }

        let prompt = prepared.rendered.prompt();
        let checkpoint_manager = self.checkpoint_manager.read().await.clone();
        if let Some(jid) = job_id {
            if let Some(cm) = checkpoint_manager.as_ref() {
                // The proof's input: the prompt as the node built it. With images
                // it commits their digests too, in the `prompt` path's format
                // (NV4, plan D11 there): an image's place is written `<image>`.
                if turn_images.is_empty() {
                    cm.set_prompt_content(jid, &prompt, proof_session_key.as_ref())
                        .await;
                } else {
                    let marker = crate::api::native_vision::media_marker();
                    let digests: Vec<[u8; 32]> =
                        turn_images.iter().map(|i| *i.original_sha256).collect();
                    let committed = crate::api::native_vision::proof_bytes(
                        &prepared.rendered.prompt_with_images(marker),
                        marker,
                        &digests,
                    );
                    cm.set_prompt_content_bytes(jid, &committed, proof_session_key.as_ref())
                        .await;
                }
            }
        }
        info!(
            "Tool-calling turn: model={}, prompt_len={}, segments={}, images={}, max_tokens={}",
            model_id,
            prompt.len(),
            prepared.rendered.segments.len(),
            turn_images.len(),
            max_tokens
        );

        // The parser's handle goes to the producer whole: the producer feeds it
        // (CC1 plan D5) and ends it.
        let parser = spawn_parser(&prepared, session);

        // DX1 (plan D3): a deposit stop must be able to stop the engine, so a
        // turn that was given no flag makes one: the same flag for the engine
        // and for the billing.
        let cancel_flag = Some(cancel_flag.unwrap_or_default());
        let billing_flag = cancel_flag.clone();

        let (repeat_pen, freq_pen, pres_pen, _) = crate::inference::get_penalty_defaults();
        let engine_request = crate::inference::InferenceRequest {
            model_id: model_id.clone(),
            prompt,
            max_tokens: max_tokens as usize,
            temperature,
            top_p: 0.9,
            top_k: 40,
            repeat_penalty: repeat_pen,
            frequency_penalty: freq_pen,
            presence_penalty: pres_pen,
            min_p: 0.0,
            seed,
            stop_sequences: vec![],
            stream: true,
            cancel_flag,
            token_sender: None,
            result_sender: None,
            images: turn_images,
        };
        let tool_turn = crate::inference::engine::ToolTurn {
            segments: prepared
                .rendered
                .segments
                .iter()
                .map(|segment| (segment.text.clone(), segment.parse_special))
                .collect(),
            image_breaks: prepared.rendered.image_breaks.clone(),
            think_opener: prepared.rendered.think_opener.clone(),
            // Each stream item carries its raw group (CC1 plan D5).
            carry_raw: true,
        };
        let (token_stream, engine_result) = engine
            .run_tool_turn_stream(engine_request, tool_turn, reuse)
            .await
            .map_err(|e| {
                error!("Failed to start a tool-calling turn: {}", e);
                ApiError::InternalError(format!("Streaming inference failed: {}", e))
            })?;

        let (tx, rx) = mpsc::channel(100);
        // CC1 (plan D1a): fired by the producer when the turn has been counted.
        let (counted_tx, counted_rx) = tokio::sync::oneshot::channel();
        // The engine's result is read by the producer first (how the reply ended
        // decides the final message), then handed on for `stream_end`, as before.
        let (result_tx, result_rx) = tokio::sync::oneshot::channel();
        // CC1 (plan D1, D5): the producer counts a frame, and feeds the parser
        // with it, when its consumer has written it (`turn_producer`).
        let billing = crate::api::turn_producer::JobBilling {
            job_id,
            label: None,
            state_key,
            checkpoint_manager,
            token_tracker: self.token_tracker.clone(),
 proof_interval: Default::default(),
 cancel_flag: billing_flag,
 reservation: Default::default(),
        };
        tokio::spawn(crate::api::turn_producer::run_tool_producer(
            token_stream,
            tx,
            billing,
            chain_id,
            counted_tx,
            parser,
            engine_result,
            result_tx,
        ));

        Ok((
            crate::api::turn_producer::TurnFrames::new(rx, counted_rx),
            result_rx,
        ))
    }

    pub async fn get_available_models(&self) -> Result<ModelsResponse, ApiError> {
        let node_guard = self.node.read().await;
        let node = node_guard
            .as_ref()
            .ok_or_else(|| ApiError::ServiceUnavailable("no available nodes".to_string()))?;

        let capabilities = node.capabilities();
        let models = capabilities
            .into_iter()
            .map(|id| ModelInfo {
                id: id.clone(),
                name: id,
                description: None,
            })
            .collect();

        Ok(ModelsResponse {
            models,
            chain_id: None,
            chain_name: None,
        })
    }

    pub async fn health_check(&self) -> HealthResponse {
        let mut issues = Vec::new();

        // Check node availability
        let node_available = self.node.read().await.is_some();
        if !node_available {
            issues.push("No P2P node available".to_string());
        }

        // Check circuit breaker
        if self.config.enable_circuit_breaker && self.circuit_breaker.is_open().await {
            issues.push("Circuit breaker is open".to_string());
        }

        // WP-N2 rule 1a-i: a set-but-broken list file degrades the node loudly —
        // the default match state alone is indistinguishable from a healthy
        // no-env-vars boot, so the load failure is stored and surfaced here.
        if let Some(msg) = &self.moderation_list_degraded {
            issues.push(msg.clone());
        }

        let status = if issues.is_empty() {
            "healthy"
        } else if issues.len() == 1 {
            "degraded"
        } else {
            "unhealthy"
        };

        HealthResponse {
            status: status.to_string(),
            issues: if issues.is_empty() {
                None
            } else {
                Some(issues)
            },
        }
    }

    /// Maximum body size for vision endpoints (20MB to support ~15MB raw images after base64 encoding)
    const VISION_BODY_LIMIT: usize = 20 * 1024 * 1024;

    /// Body cap for the `/v1/moderate` nest. Load-bearing for the frames seam:
    /// PART-A §3.2's batching amendment (2026-07-31) caps the transcoder at
    /// **200 keyframes per POST** — ~17 MB worst-case at 64 KB tap PNGs after
    /// base64 — precisely so full-coverage samples fit under this limit in
    /// batches. Raising the batch cap requires revisiting BOTH this value and
    /// the frames handler's decode-all-at-once memory profile.
    const MODERATION_BODY_LIMIT: usize = 20 * 1024 * 1024;

    pub fn create_router(server: Arc<Self>) -> Router {
        // Vision routes need higher body limit for large images
        let vision_routes = Router::new()
            .route("/ocr", post(ocr_handler_wrapper))
            .route("/describe-image", post(describe_image_handler_wrapper))
            .layer(DefaultBodyLimit::max(Self::VISION_BODY_LIMIT))
            .with_state(server.clone());

        // Moderation asset endpoint (B8) — same large body limit as vision (images).
        let moderation_routes = Router::new()
            .route(
                "/asset",
                post(crate::api::moderation::moderate_asset_handler),
            )
            .route(
                "/review",
                post(crate::api::moderation::moderate_review_handler),
            )
            // Seam #1: the transcoder's keyframe handoff. The handler checks the
            // body-field `ingestToken` itself (no global auth layer on this nest).
            .route(
                "/frames",
                post(crate::api::moderation::moderate_frames_handler),
            )
            .layer(DefaultBodyLimit::max(Self::MODERATION_BODY_LIMIT))
            .with_state(server.clone());

        Router::new()
            .route("/health", get(health_handler))
            // Alias: the SDK browser build probes /v1/health (ClientManager
            // discovery + the per-prompt host-health check). Without it those
            // 404 and read as "unreachable" for healthy hosts. Same handler as
            // /health; keeps the path consistent with the rest of /v1/*.
            .route("/v1/health", get(health_handler))
            .route("/v1/version", get(version_handler))
            // UKH1: read-only count for `uk-host stop`'s open-chat warning.
            .route("/v1/sessions/active", get(active_sessions_handler))
            .route("/v1/models", get(models_handler))
            .route("/v1/checkpoints/:session_id", get(checkpoints_handler))
            .route("/v1/inference", post(simple_inference_handler))
            .route("/v1/embed", post(embed_handler_wrapper))
            .route("/v1/search", post(search_handler_wrapper))
            .route("/v1/images/generate", post(generate_image_handler_wrapper))
            // NP1.3: POST /v1/transcode and GET /v1/transcode/:task_id were removed
            // (unauthenticated, no payment gate); transcodes run over the encrypted WS.
            .route("/v1/transcode/capacity", get(transcode_capacity_handler))
            .route("/v1/training/capacity", get(training_capacity_handler))
            .route("/v1/training/advert", get(training_advert_handler))
            .route("/v1/training/tokenizer", get(training_tokenizer_handler))
            .nest("/v1", vision_routes)
            .nest("/v1/moderate", moderation_routes)
            // FC1.6: the fiat helper presents its backend-signed client
            // authorisation here before its WS submit (self-authenticating;
            // 404 when the feature is unconfigured).
            .route(
                "/v1/session-auth",
                post(crate::api::session_auth::session_auth_handler),
            )
            // CL1 (plan D1): the payment service asks this host to end a card
            // session nothing holds (self-authenticating; 404 when no backend
            // auth address is configured).
            .route(
                "/v1/session-end",
                post(crate::api::session_end::session_end_handler),
            )
            .route("/v1/ws", get(websocket_handler))
            .route("/metrics", get(metrics_handler))
            .layer(CorsLayer::permissive())
            .with_state(server)
    }
}

// Handler functions as free functions
async fn health_handler(State(server): State<Arc<ApiServer>>) -> impl IntoResponse {
    axum::response::Json(server.health_check().await)
}

/// Wire the training seams at startup (TRAIN_ENABLED); None = disabled.
impl ApiServer {
    /// FC1.6/FT1: does this host serve vault (card) money? The sibling of
    /// `session_auth::is_vault_depositor`, which asks whether ONE depositor is
    /// a vault; this asks whether the HOST is in vault mode at all. Empty list
    /// = crypto-native, every vault-paid rule skipped and behaviour unchanged.
    fn serves_vault_money(&self) -> bool {
        !self.fiat_vault_addresses.is_empty()
    }

    pub async fn set_training_deps(&self, deps: Arc<crate::training::core::TrainingDeps>) {
        *self.training_deps.write().await = Some(deps);
    }

    pub async fn get_training_deps(&self) -> Option<Arc<crate::training::core::TrainingDeps>> {
        self.training_deps.read().await.clone()
    }
}

/// The pre-escrow training capacity hint (interface v0.3.1): `{available}`
/// when training is enabled, 404 when not — mirrors /v1/transcode/capacity.
async fn training_capacity_handler(State(server): State<Arc<ApiServer>>) -> impl IntoResponse {
    match server.get_training_deps().await {
        None => (
            StatusCode::NOT_FOUND,
            axum::response::Json(serde_json::json!({ "error": "training not enabled" })),
        )
            .into_response(),
        Some(deps) => {
            // TTL-cached (2 s): a PUBLIC unauthenticated route must never
            // open a sidecar UDS connection per request (T3 converge round —
            // the transcode capacity route's cached-status rule).
            let now = std::time::Instant::now();
            let cached = deps.capacity_cache.lock().ok().and_then(|guard| *guard);
            let available = match cached {
                Some((at, value)) if now.duration_since(at) < std::time::Duration::from_secs(2) => {
                    value
                }
                _ => {
                    let sidecar_free =
                        matches!(deps.trainer.status().await, Ok(s) if s.slot == "free");
                    let gpu_free = server.ltx_semaphore().available_permits() > 0;
                    let value = sidecar_free && gpu_free;
                    if let Ok(mut guard) = deps.capacity_cache.lock() {
                        *guard = Some((now, value));
                    }
                    value
                }
            };
            axum::response::Json(serde_json::json!({ "available": available })).into_response()
        }
    }
}

/// The pre-escrow training advert: the three fields the LTX `AllowListBundle`
/// cannot carry (`tokenizerSha256`, `baseServingModelId`, `alphas`), plus the
/// bounds and the pinned tokenizer's URL and hash. 404 when training is off,
/// mirroring the capacity route.
async fn training_advert_handler(State(server): State<Arc<ApiServer>>) -> impl IntoResponse {
    match server.get_training_deps().await {
        None => (
            StatusCode::NOT_FOUND,
            axum::response::Json(serde_json::json!({ "error": "training not enabled" })),
        )
            .into_response(),
        Some(deps) => axum::response::Json(crate::training::advert::advert_json(
            &deps.template,
            deps.tokenizer.as_ref(),
            &deps.model_id,
            &deps.expected_price,
            deps.allow_list_version,
            deps.rate_limit_tokens_per_sec,
        ))
        .into_response(),
    }
}

/// The tokenizer this host counts with, verified against the template pin at
/// boot. The client MUST hash what it receives and compare against the advert's
/// `tokenizer.sha256` before use: the pin is what makes the bytes safe, not
/// this route.
///
/// Content is immutable for a given pin, so it carries a strong ETag and a
/// long-lived immutable cache directive, and answers `If-None-Match` with 304.
/// That matters because this is a PUBLIC unauthenticated route serving ~12 MB;
/// a client that revalidates costs bytes once rather than once per session.
async fn training_tokenizer_handler(
    State(server): State<Arc<ApiServer>>,
    headers: axum::http::HeaderMap,
) -> impl IntoResponse {
    use axum::http::header;

    let deps = match server.get_training_deps().await {
        None => {
            return (
                StatusCode::NOT_FOUND,
                axum::response::Json(serde_json::json!({ "error": "training not enabled" })),
            )
                .into_response()
        }
        Some(deps) => deps,
    };
    // 503 rather than 404: the route EXISTS on this host, it just has nothing
    // verified to serve. A client must not read that as "wrong URL".
    let Some(tokenizer) = deps.tokenizer.clone() else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            axum::response::Json(serde_json::json!({
                "error": "no verified tokenizer on this host",
                "reason": "notServed",
            })),
        )
            .into_response();
    };
    let etag = tokenizer.etag().to_string();

    // If-None-Match may carry a list, and may be `*`. Match on membership
    // rather than string equality so a conforming client is not made to
    // re-download because it sent `"a", "b"`.
    let fresh = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|raw| {
            raw.trim() == "*"
                || raw
                    .split(',')
                    .map(|candidate| candidate.trim().trim_start_matches("W/"))
                    .any(|candidate| candidate == etag)
        });

    let common = [
        (header::ETAG, etag.clone()),
        (
            header::CACHE_CONTROL,
            "public, max-age=31536000, immutable".to_string(),
        ),
    ];
    if fresh {
        return (StatusCode::NOT_MODIFIED, common).into_response();
    }
    (
        StatusCode::OK,
        common,
        [(header::CONTENT_TYPE, "application/json")],
        tokenizer.bytes().to_vec(),
    )
        .into_response()
}

async fn transcode_capacity_handler(State(server): State<Arc<ApiServer>>) -> impl IntoResponse {
    match server.get_sidecar_status().await {
        Some(status) => axum::response::Json(serde_json::json!({
            "active": status.active_jobs,
            "max": status.max_concurrent,
            "queued": status.queued_jobs,
            "available": status.available(),
            "sidecarConnected": true,
        })),
        None => axum::response::Json(serde_json::json!({
            "active": 0,
            "max": 0,
            "queued": 0,
            "available": 0,
            "sidecarConnected": false,
        })),
    }
}

async fn models_handler(State(server): State<Arc<ApiServer>>) -> impl IntoResponse {
    match server.get_available_models().await {
        Ok(models) => (StatusCode::OK, axum::response::Json(models)).into_response(),
        Err(e) => ApiServer::error_response(e),
    }
}

/// ACTIVE_SESSIONS_TOKEN as configured: trimmed ONCE (a CRLF env file leaves a
/// trailing `\r`), and `None` when blank after trimming (route 404).
pub fn active_sessions_token_from_env(raw: Option<String>) -> Option<String> {
    raw.map(|t| t.trim().to_string()).filter(|t| !t.is_empty())
}

/// Who may read `GET /v1/sessions/active`: nobody when no token is
/// configured (404, so other hosts get no new surface), otherwise only a
/// request carrying exactly `Authorization: Bearer <token>` (401 otherwise).
/// The token is compared in constant time.
pub fn active_sessions_authorised(
    token: Option<&str>,
    authorization: Option<&str>,
) -> Result<(), StatusCode> {
    let Some(token) = token.filter(|t| !t.trim().is_empty()) else {
        return Err(StatusCode::NOT_FOUND);
    };
    // RFC 7235: the auth scheme is case-insensitive ("Bearer", "bearer", ...)
    let presented = authorization
        .and_then(|h| {
            let (scheme, rest) = h.split_at_checked(7)?;
            scheme.eq_ignore_ascii_case("bearer ").then_some(rest)
        })
        .unwrap_or("");
    if constant_time_eq(presented.as_bytes(), token.as_bytes()) {
        Ok(())
    } else {
        Err(StatusCode::UNAUTHORIZED)
    }
}

/// Equal-length inputs are compared without an early exit; a length
/// mismatch returns at once (it reveals only the token's length).
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// `GET /v1/sessions/active` (UKH1, 8.67.0): `{"active_sessions": N}`, the
/// session key store's count (one per stored key, so two sockets on one
/// session count twice). Nothing else: no session ids, no addresses. Served
/// only with ACTIVE_SESSIONS_TOKEN set and the matching bearer token.
async fn active_sessions_handler(
    State(server): State<Arc<ApiServer>>,
    headers: axum::http::HeaderMap,
) -> axum::response::Response {
    let auth = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok());
    if let Err(code) = active_sessions_authorised(server.active_sessions_token.as_deref(), auth) {
        return code.into_response();
    }
    let n = server.session_key_metrics().await.active_sessions;
    axum::response::Json(serde_json::json!({ "active_sessions": n })).into_response()
}

async fn version_handler(State(server): State<Arc<ApiServer>>) -> impl IntoResponse {
    axum::response::Json(version_body_with_tool_calling(&server).await)
}

/// TC1 (contract section 2): `/v1/version` with `capabilities.toolCalling`, and
/// the marker `tool-calling-v1` in `features` ONLY when it is true: the host
/// turned the feature on and its loaded chat model passed the check at load.
/// A host that does not offer it says `false` and carries no marker.
pub async fn version_body_with_tool_calling(server: &ApiServer) -> serde_json::Value {
    let mut v = version_body(server);
    let offered = server.tool_calling_capability().await;
    v["capabilities"]["toolCalling"] = serde_json::json!(offered);
    if offered {
        if let Some(features) = v["features"].as_array_mut() {
            features.push(serde_json::json!(crate::api::tool_calling::MARKER));
        }
    }
    // CS1 (plan D12): a summary of a conversation the client holds, on request.
    // The marker is added here with it, never to the static list.
    let summary = server.conversation_summary_window("").await.is_some();
    v["capabilities"]["conversationSummary"] = serde_json::json!(summary);
    if summary {
        if let Some(features) = v["features"].as_array_mut() {
            features.push(serde_json::json!(
                crate::api::tool_calling::summary::MARKER
            ));
        }
    }
    // CL1 (plan A4): the host's "tokens left" figure, sent where it holds a
    // ledger. True once a checkpoint manager is installed (so false in the
    // first moments after start, or for good when one could not be built).
    let manager = server.get_checkpoint_manager().await.is_some();
    v["capabilities"]["sessionDepositLeft"] = serde_json::json!(manager);
    if let Some(features) = v["features"].as_array_mut() {
        if manager {
            features.push(serde_json::json!(
                crate::api::deposit_guard::TOKENS_LEFT_MARKER
            ));
        }
        // CL1 (plan D1): ending a dead card chat on the payment service's
        // request: a trusted backend key AND a manager to settle with.
        if manager && !server.fiat_backend_auth_addresses().is_empty() {
            features.push(serde_json::json!(crate::api::session_end::MARKER));
        }
    }
    // RG1 (plan D7): the close grace a card chat gets on this host: the
    // setting on a host that serves vault money, else 0; the marker only
    // when above 0.
    let close_grace = if server.serves_vault_money() {
        server.job_work().close_grace_secs()
    } else {
        0
    };
    v["capabilities"]["sessionCloseGraceSecs"] = serde_json::json!(close_grace);
    if close_grace > 0 {
        if let Some(features) = v["features"].as_array_mut() {
            features.push(serde_json::json!(crate::api::reload_grace::MARKER));
        }
    }
    // PP1 (PP-D2): this host requires a payer proof on wallet-paid inits. The
    // last of the marker pushes; only when the switch is on.
    if server.payer_proof_required() {
        if let Some(features) = v["features"].as_array_mut() {
            features.push(serde_json::json!(crate::api::payer_proof_gate::MARKER));
        }
    }
    // TL1 (plan 3.3): on a host that offers tool calling, and whose model's
    // groups are known, the WHOLE `thinking` member again with `messages` in it.
    // Never an index on `messages`: on a body with no `thinking` member (the
    // `prompt` answer unknown) that would make an object holding `messages` alone.
    if offered {
        if let Some(groups) = server
            .tool_calling_for("")
            .await
            .and_then(|model| model.thinking_groups())
        {
            let host_default = crate::utils::context::resolve_thinking_mode(None);
            let messages =
                crate::api::thinking_levels::messages_levels(groups, host_default.as_deref());
            if let Some(thinking) = crate::api::thinking_levels::thinking_json(
                crate::api::thinking_levels::prompt_levels().as_ref(),
                Some(&messages),
            ) {
                v["capabilities"]["thinking"] = thinking;
            }
        }
    }
    v
}

/// `/v1/version`: the version info plus the content checks' mode, pinned bundle hash and breaker state (D12).
pub fn version_body(server: &ApiServer) -> serde_json::Value {
    let mut v = crate::version::get_version_info();
    v["contentChecks"] = server.content_checks().status_json();
    // D21 (8.67.2): a host property, not a model property.
    // U11 (8.67.4): `sessionContextReuse` tells a client not to send
    // context-compaction prompts to this host (plan D22j).
    v["capabilities"] = serde_json::json!({
        "imageInput": server.image_input_capability(),
        "sessionContextReuse": server.session_context_reuse_capability(),
        // HC1 (8.68.0): true when the host summarises a long chat's oldest
        // messages instead of only dropping them.
        "sessionHistoryCompaction": server.history_compaction_capability(),
        // KA1 (8.78.0): true when the host keeps attached documents (and, the
        // second, held images) in the model's input through summarising.
        "sessionHistoryKeptDocuments": server.history_kept_documents_capability(),
        "sessionHistoryKeptImages": server.history_kept_images_capability(),
        // 8.73.0: whether this host searches the web at all, and whether it is a
        // regional host whose searches stay in its region (Mojeek alone, no page
        // fetches). A client in a regional session may offer web search only on
        // a host that says `webSearchInRegion: true`.
        "webSearch": server.web_search_capability(),
        "webSearchInRegion": server.web_search_in_region_capability(),
    });
    // TL1 (8.82.0, plan 3.3): which thinking level a `prompt` chat uses here and
    // which values differ, worked out from the node's own renderers. Left out
    // when it could not be worked out (a client then treats it as unknown).
    if let Some(thinking) = crate::api::thinking_levels::thinking_json(
        crate::api::thinking_levels::prompt_levels().as_ref(),
        None,
    ) {
        v["capabilities"]["thinking"] = thinking;
    }
    v
}

/// GET /v1/checkpoints/:session_id - Returns checkpoint index for SDK conversation recovery
async fn checkpoints_handler(
    State(server): State<Arc<ApiServer>>,
    Path(session_id): Path<String>,
) -> impl IntoResponse {
    use crate::checkpoint::index::CheckpointIndex;

    tracing::info!(
        "🔍 checkpoints_handler called for session_id: {}",
        session_id
    );

    // Get checkpoint_manager from server
    let checkpoint_manager = match server.get_checkpoint_manager().await {
        Some(cm) => cm,
        None => {
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                axum::response::Json(serde_json::json!({
                    "error": "Checkpoint service unavailable"
                })),
            )
                .into_response()
        }
    };

    // Get host address and S5 storage
    let host_address = checkpoint_manager.get_host_address();
    let s5_storage = checkpoint_manager.get_s5_storage();

    // Build S5 path and fetch
    let index_path = CheckpointIndex::s5_path(&host_address, &session_id);
    tracing::info!("🔍 Fetching checkpoint index from: {}", index_path);

    match s5_storage.get(&index_path).await {
        Ok(bytes) => {
            tracing::info!("🔍 Got {} bytes from S5", bytes.len());
            match serde_json::from_slice::<CheckpointIndex>(&bytes) {
                Ok(index) => {
                    tracing::info!(
                        "🔍 Returning checkpoint index: sessionId={}, hostAddress={}, checkpoints={}, hostSignature_len={}",
                        index.session_id,
                        index.host_address,
                        index.checkpoints.len(),
                        index.host_signature.len()
                    );
                    let response = serde_json::to_value(&index).unwrap();
                    tracing::debug!(
                        "🔍 Response JSON: {}",
                        serde_json::to_string(&response).unwrap_or_default()
                    );
                    (StatusCode::OK, axum::response::Json(response)).into_response()
                }
                Err(e) => {
                    tracing::error!("🔍 Failed to parse checkpoint index: {}", e);
                    tracing::error!("🔍 Raw bytes: {}", String::from_utf8_lossy(&bytes));
                    (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        axum::response::Json(serde_json::json!({
                            "error": format!("Failed to parse checkpoint index: {}", e)
                        })),
                    )
                        .into_response()
                }
            }
        }
        Err(crate::storage::StorageError::NotFound(_)) => {
            tracing::warn!("🔍 No checkpoints found for session {}", session_id);
            (
                StatusCode::NOT_FOUND,
                axum::response::Json(serde_json::json!({
                    "error": format!("No checkpoints found for session {}", session_id)
                })),
            )
                .into_response()
        }
        Err(e) => {
            tracing::error!("🔍 Failed to fetch checkpoint index: {}", e);
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                axum::response::Json(serde_json::json!({
                    "error": format!("Failed to fetch checkpoint index: {}", e)
                })),
            )
                .into_response()
        }
    }
}

// Inference handler that properly uses axum extractors
async fn simple_inference_handler(
    State(server): State<Arc<ApiServer>>,
    Json(body): Json<serde_json::Value>,
) -> impl IntoResponse {
    // D21 (8.67.2): this route never reads images. Before, `images` was not a
    // field of the request type and was dropped by deserialisation; now a body
    // carrying any is refused before inference (after the refusals that came
    // first before), nothing billed.
    // TC1 (plan D5, contract section 5): tool definitions and tool results are
    // user content, so `messages` and `tools` are taken only inside an encrypted
    // WebSocket session. Refused before anything else reads the body.
    if crate::api::tool_calling::request::is_messages_request(&body) {
        let refusal = crate::api::tool_calling::serve::TurnRefusal::encrypted_sessions_only();
        warn!(
            "{}: POST /v1/inference with messages or tools; refused (encrypted sessions only)",
            refusal.code
        );
        return (
            StatusCode::BAD_REQUEST,
            axum::response::Json(serde_json::json!({
                "error": refusal.code,
                "message": refusal.message,
            })),
        )
            .into_response();
    }
    let carried_images = crate::api::image_input::carried_images(body.get("images")).len();
    // The same 422 as the former Json<InferenceRequest> extractor.
    let request: InferenceRequest = match serde_json::from_value(body) {
        Ok(r) => r,
        Err(e) => {
            return (
                StatusCode::UNPROCESSABLE_ENTITY,
                format!(
                    "Failed to deserialize the JSON body into the target type: {}",
                    e
                ),
            )
                .into_response()
        }
    };
    // FT1 D7 (c): a host serving vault money bills inference over the gated
    // WebSocket only. This route takes a wire job id with no gate and reaches
    // the core that tracks tokens against it, so on a vault host it is refused
    // outright. Crypto-native hosts: unchanged.
    if server.serves_vault_money() {
        return (
            StatusCode::FORBIDDEN,
            axum::response::Json(serde_json::json!({
                "error": "SESSION_AUTH_DENIED",
                "message": "POST /v1/inference is refused on a host serving vault-paid sessions; use the authenticated WebSocket (/v1/ws)"
            })),
        )
            .into_response();
    }
    // PP1 (PP-D6, B4): under the switch a request that would bill a job is
    // refused; this route carries no proof of who asks.
    if server.payer_proof_required() {
        if let Some(jid) =
            crate::api::session_settled::request_job(request.job_id, request.session_id.as_deref())
        {
            warn!(
                "[PP1] job {}: POST /v1/inference refused: {}",
                jid,
                crate::api::payer_proof_gate::REFUSED
            );
            return (
                StatusCode::FORBIDDEN,
                axum::response::Json(crate::api::payer_proof_gate::rest_refusal_body()),
            )
                .into_response();
        }
    }
    // 8.63.1: a session the node has settled is refused, as on the WebSocket;
    // a REST caller has no connection to be told on.
    // CT1 D9: counted as a turn in flight for the length of this call (the
    // guard is declared outside the gate's block), so a completion decided
    // meanwhile waits for the reply before its final proof.
    let mut _turn_in_flight: Option<crate::api::session_settled::TurnInFlight> = None;
    if let Some(jid) =
        crate::api::session_settled::request_job(request.job_id, request.session_id.as_deref())
    {
        let entered = server.settled_sessions().enter_turn(jid);
        if let Ok(turn) = entered {
            _turn_in_flight = Some(turn);
        } else {
            warn!(
                "[SCI-C] job {}: SESSION_SETTLED, POST /v1/inference refused on a settled session",
                jid
            );
            return (
                StatusCode::CONFLICT,
                axum::response::Json(crate::api::session_settled::refused_body(jid)),
            )
                .into_response();
        }
    }
    // DX1 (plan D2): a turn the deposit cannot pay is refused before any work.
    // After the settled gate's whole block, on the job that gate named.
    if let Some(jid) =
        crate::api::session_settled::request_job(request.job_id, request.session_id.as_deref())
    {
        if let Some(refusal) = deposit_gate_refusal(&server, jid).await {
            return deposit_rest_response(refusal, jid);
        }
    }
    if carried_images > 0 {
        let refusal = crate::api::image_input::ImageRefusal::Unavailable {
            images: carried_images,
        };
        warn!(
            "{}: POST /v1/inference with {} image(s); refused (REST never reads images)",
            refusal.code(),
            carried_images
        );
        return (
            StatusCode::BAD_REQUEST,
            axum::response::Json(refusal.rest_body()),
        )
            .into_response();
    }
    // Q4 (plan D10a): a `qwen4` host refuses a client-held conversation that
    // carries tools, before any prompt is built; nothing billed.
    if let Some(refusal) = crate::api::image_input::tool_calling_refusal(
        &request.prompt,
        &request.conversation_context,
    ) {
        warn!(
            "{}: POST /v1/inference refused (a qwen4 host, a conversation that carries tools)",
            refusal.code()
        );
        return (
            StatusCode::BAD_REQUEST,
            axum::response::Json(refusal.rest_body()),
        )
            .into_response();
    }
    let client_ip = "127.0.0.1".to_string();

    match server.handle_inference_request(request, client_ip).await {
        Ok(response) => (StatusCode::OK, axum::response::Json(response)).into_response(),
        // DX1 (plan D6): the room went between the gate above and the engine call.
        Err(ApiError::DepositExhausted { job_id }) => deposit_rest_response(
            crate::contracts::checkpoint_manager::DepositRefusal::Exhausted,
            job_id,
        ),
        Err(e) => ApiServer::error_response(e),
    }
}

async fn metrics_handler(State(server): State<Arc<ApiServer>>) -> impl IntoResponse {
    // Surface the moderation observability counters (§8 #7) in Prometheus text format —
    // they are incremented in-process by the moderation handlers/gate and must be visible
    // to operators (cleared/blocked/flagged verdicts, fail-closed holds, Track-1 matches,
    // NCMEC reports filed).
    let m = server.moderation_metrics().snapshot();
    let metrics = format!(
        "# HELP http_requests_total Total HTTP requests\n\
         # TYPE http_requests_total counter\n\
         http_requests_total 0\n\
         # HELP http_request_duration_seconds Request duration\n\
         # TYPE http_request_duration_seconds histogram\n\
         http_request_duration_seconds_bucket{{le=\"0.1\"}} 0\n\
         # HELP moderation_verdicts_total Moderation verdicts by outcome\n\
         # TYPE moderation_verdicts_total counter\n\
         moderation_verdicts_total{{outcome=\"cleared\"}} {}\n\
         moderation_verdicts_total{{outcome=\"blocked\"}} {}\n\
         moderation_verdicts_total{{outcome=\"flagged\"}} {}\n\
         # HELP moderation_holds_total Fail-closed moderation holds\n\
         # TYPE moderation_holds_total counter\n\
         moderation_holds_total {}\n\
         # HELP moderation_matches_total Track-1 content matches\n\
         # TYPE moderation_matches_total counter\n\
         moderation_matches_total {}\n\
         # HELP moderation_reports_filed_total NCMEC reports filed\n\
         # TYPE moderation_reports_filed_total counter\n\
         moderation_reports_filed_total {}\n",
        m.cleared, m.blocked, m.flagged, m.held, m.matches, m.reports_filed
    );
    // SCI-C counters (D21).
    let metrics = metrics
        + &crate::monitoring::session_completion_metrics::render(
            &crate::monitoring::session_completion_metrics::SCI_C.snapshot(),
        );

    (
        StatusCode::OK,
        [(
            axum::http::header::CONTENT_TYPE,
            "text/plain; version=0.0.4",
        )],
        metrics,
    )
}

// Embedding handler wrapper that converts ApiServer state to AppState
async fn embed_handler_wrapper(
    State(server): State<Arc<ApiServer>>,
    Json(request): Json<crate::api::EmbedRequest>,
) -> impl IntoResponse {
    use crate::api::http_server::AppState;
    use crate::blockchain::ChainRegistry;

    // Create AppState from ApiServer
    let app_state = AppState {
        api_server: server.clone(),
        chain_registry: Arc::new(ChainRegistry::new()),
        sessions: Arc::new(RwLock::new(std::collections::HashMap::new())),
        chain_stats: Arc::new(RwLock::new(std::collections::HashMap::new())),
        embedding_model_manager: server.embedding_model_manager.clone(),
        vision_model_manager: server.vision_model_manager.clone(),
        search_service: server.search_service.clone(),
        diffusion_client: server.diffusion_client.clone(),
        transcoder_client: server.transcoder_client.clone(),
    };

    // Call the actual embed_handler
    match crate::api::embed_handler(axum::extract::State(app_state), Json(request)).await {
        Ok(response) => (StatusCode::OK, axum::response::Json(response.0)).into_response(),
        Err((status, message)) => (
            status,
            axum::response::Json(serde_json::json!({
                "error": message
            })),
        )
            .into_response(),
    }
}

// OCR handler wrapper that converts ApiServer state to AppState
async fn ocr_handler_wrapper(
    State(server): State<Arc<ApiServer>>,
    Json(request): Json<crate::api::ocr::OcrRequest>,
) -> impl IntoResponse {
    use crate::api::http_server::AppState;
    use crate::blockchain::ChainRegistry;

    // Create AppState from ApiServer
    let app_state = AppState {
        api_server: server.clone(),
        chain_registry: Arc::new(ChainRegistry::new()),
        sessions: Arc::new(RwLock::new(std::collections::HashMap::new())),
        chain_stats: Arc::new(RwLock::new(std::collections::HashMap::new())),
        embedding_model_manager: server.embedding_model_manager.clone(),
        vision_model_manager: server.vision_model_manager.clone(),
        search_service: server.search_service.clone(),
        diffusion_client: server.diffusion_client.clone(),
        transcoder_client: server.transcoder_client.clone(),
    };

    // Call the actual ocr_handler
    match crate::api::ocr_handler(axum::extract::State(app_state), Json(request)).await {
        Ok(response) => (StatusCode::OK, axum::response::Json(response.0)).into_response(),
        Err((status, message)) => (
            status,
            axum::response::Json(serde_json::json!({
                "error": message
            })),
        )
            .into_response(),
    }
}

// Describe image handler wrapper that converts ApiServer state to AppState
async fn describe_image_handler_wrapper(
    State(server): State<Arc<ApiServer>>,
    Json(request): Json<crate::api::describe_image::DescribeImageRequest>,
) -> impl IntoResponse {
    use crate::api::http_server::AppState;
    use crate::blockchain::ChainRegistry;

    // Create AppState from ApiServer
    let app_state = AppState {
        api_server: server.clone(),
        chain_registry: Arc::new(ChainRegistry::new()),
        sessions: Arc::new(RwLock::new(std::collections::HashMap::new())),
        chain_stats: Arc::new(RwLock::new(std::collections::HashMap::new())),
        embedding_model_manager: server.embedding_model_manager.clone(),
        vision_model_manager: server.vision_model_manager.clone(),
        search_service: server.search_service.clone(),
        diffusion_client: server.diffusion_client.clone(),
        transcoder_client: server.transcoder_client.clone(),
    };

    // Call the actual describe_image_handler
    match crate::api::describe_image_handler(axum::extract::State(app_state), Json(request)).await {
        Ok(response) => (StatusCode::OK, axum::response::Json(response.0)).into_response(),
        Err((status, message)) => (
            status,
            axum::response::Json(serde_json::json!({
                "error": message
            })),
        )
            .into_response(),
    }
}

// Search handler wrapper that converts ApiServer state to AppState (v8.7.0+)
async fn search_handler_wrapper(
    State(server): State<Arc<ApiServer>>,
    Json(request): Json<crate::api::search::SearchApiRequest>,
) -> impl IntoResponse {
    use crate::api::http_server::AppState;
    use crate::blockchain::ChainRegistry;

    // Create AppState from ApiServer
    let app_state = AppState {
        api_server: server.clone(),
        chain_registry: Arc::new(ChainRegistry::new()),
        sessions: Arc::new(RwLock::new(std::collections::HashMap::new())),
        chain_stats: Arc::new(RwLock::new(std::collections::HashMap::new())),
        embedding_model_manager: server.embedding_model_manager.clone(),
        vision_model_manager: server.vision_model_manager.clone(),
        search_service: server.search_service.clone(),
        diffusion_client: server.diffusion_client.clone(),
        transcoder_client: server.transcoder_client.clone(),
    };

    // Call the actual search_handler
    match crate::api::search::search_handler(axum::extract::State(app_state), Json(request)).await {
        Ok(response) => (StatusCode::OK, axum::response::Json(response.0)).into_response(),
        Err((status, message)) => (
            status,
            axum::response::Json(serde_json::json!({
                "error": message
            })),
        )
            .into_response(),
    }
}

// Generate image handler wrapper that converts ApiServer state to AppState (v8.16.0+)
async fn generate_image_handler_wrapper(
    State(server): State<Arc<ApiServer>>,
    Json(request): Json<crate::api::generate_image::GenerateImageRequest>,
) -> impl IntoResponse {
    use crate::api::http_server::AppState;
    use crate::blockchain::ChainRegistry;

    // Create AppState from ApiServer
    let app_state = AppState {
        api_server: server.clone(),
        chain_registry: Arc::new(ChainRegistry::new()),
        sessions: Arc::new(RwLock::new(std::collections::HashMap::new())),
        chain_stats: Arc::new(RwLock::new(std::collections::HashMap::new())),
        embedding_model_manager: server.embedding_model_manager.clone(),
        vision_model_manager: server.vision_model_manager.clone(),
        search_service: server.search_service.clone(),
        diffusion_client: server.diffusion_client.clone(),
        transcoder_client: server.transcoder_client.clone(),
    };

    // Call the actual generate_image_handler
    match crate::api::generate_image::generate_image_handler(
        axum::extract::State(app_state),
        Json(request),
    )
    .await
    {
        Ok(response) => (StatusCode::OK, axum::response::Json(response.0)).into_response(),
        Err((status, message)) => (
            status,
            axum::response::Json(serde_json::json!({
                "error": message
            })),
        )
            .into_response(),
    }
}

/// Process images via VLM sidecar, return augmented prompt (v8.15.3+)
///
/// Strip SDK UI markers from prompt before sending to LLM (v8.15.4+)
///
/// The SDK chat UI embeds `<<DISPLAY>>...<</DISPLAY>>` and `<<ATTACHMENTS>>...<</ATTACHMENTS>>`
/// markers in the prompt text. These contain filenames that cause the LLM to hallucinate
/// (e.g., seeing "Book1 - Excel.png" and describing a spreadsheet instead of the actual image).
/// This function removes those markers so the LLM only sees the actual user text and
/// the `[Image Analysis]` block from VLM processing.
fn strip_ui_markers(prompt: &str) -> String {
    use regex::Regex;
    // Strip <<ATTACHMENTS>>...<</ATTACHMENTS>> entirely (filenames cause hallucinations)
    let re_attach = Regex::new(r"<<ATTACHMENTS>>.*?<</ATTACHMENTS>>").unwrap();
    let cleaned = re_attach.replace_all(prompt, "");
    // Strip <<DISPLAY>> and <</DISPLAY>> markers but keep content between them
    let cleaned = cleaned
        .replace("<<DISPLAY>>", "")
        .replace("<</DISPLAY>>", "");
    // Also strip [Attached image: ...] lines that may reference filenames
    let re_attached = Regex::new(r"\[Attached image: [^\]]*\]").unwrap();
    let cleaned = re_attached.replace_all(&cleaned, "");
    // Collapse multiple newlines
    let re_newlines = Regex::new(r"\n{3,}").unwrap();
    re_newlines.replace_all(&cleaned, "\n\n").trim().to_string()
}

/// For each image, calls the VLM sidecar for OCR and a brief description and
/// returns the prompt augmented with `[Image Analysis]...[/Image Analysis]`
/// and the sidecar tokens used.
///
/// D21 (8.67.2): never drops an image silently. `images` are the carried
/// entries (`image_input::carried_images`). With no vision path the message is
/// refused (`IMAGE_INPUT_UNAVAILABLE`); with one, any image the sidecar cannot
/// read (OCR and describe both fail, or no base64 `data` string) refuses it
/// (`IMAGE_INPUT_FAILED`). Nothing here bills; see `read_images_and_bill`.
async fn process_vision_images(
    server: &ApiServer,
    images: &[serde_json::Value],
    user_prompt: &str,
) -> std::result::Result<(String, u64), crate::api::image_input::ImageRefusal> {
    use crate::api::image_input::{
        readable_image, refusal_after_read, refusal_before_read, refusal_before_sidecar,
    };
    if images.is_empty() {
        return Ok((user_prompt.to_string(), 0));
    }
    let vlm_client = server
        .vision_model_manager
        .read()
        .await
        .as_ref()
        .and_then(|m| m.get_vlm_client());
    let vlm_client = match vlm_client {
        Some(c) => c,
        None => {
            let refusal = refusal_before_read(false, images.len())
                .expect("images carried and no vision path");
            warn!(
                "{}: {} image(s) attached, no vision path on this host; refused before inference",
                refusal.code(),
                images.len()
            );
            return Err(refusal);
        }
    };
    // Before any sidecar call: the cap, and every entry readable (no sidecar
    // work spent on a message that will be refused unbilled).
    if let Some(refusal) = refusal_before_sidecar(images, server.max_images_per_message) {
        warn!(
            "{}: {} image(s) attached (cap {}); refused before any sidecar call",
            refusal.code(),
            images.len(),
            server.max_images_per_message
        );
        return Err(refusal);
    }
    let mut descriptions = Vec::new();
    let mut vlm_tokens: u64 = 0;
    let mut unread = 0usize;
    for (i, image) in images.iter().enumerate() {
        let (data, format) = match readable_image(image) {
            Some(r) => r,
            None => {
                warn!("Image {} has no base64 data string; cannot be read", i + 1);
                unread += 1;
                continue;
            }
        };
        info!(
            "Processing image {}/{} via VLM sidecar (OCR + describe)",
            i + 1,
            images.len()
        );

        // Step 1: OCR - extract all text (4096 tokens, temp 0.1)
        let mut parts = Vec::new();
        let mut answered = false;
        match vlm_client.ocr(data, format).await {
            Ok(result) => {
                answered = true;
                let text = result.text.trim().to_string();
                info!(
                    "VLM OCR image {} in {}ms ({} chars, {} tokens)",
                    i + 1,
                    result.processing_time_ms,
                    text.len(),
                    result.tokens_used
                );
                vlm_tokens += result.tokens_used as u64;
                if !text.is_empty() {
                    parts.push(format!("Text content:\n{}", text));
                }
            }
            Err(e) => warn!("VLM OCR failed for image {}: {}", i + 1, e),
        }

        // Step 2: Brief visual description (100 tokens, temp 0.3)
        match vlm_client.describe(data, format, "brief", None).await {
            Ok(result) => {
                answered = true;
                let desc = result.description.trim().to_string();
                info!(
                    "VLM described image {} in {}ms ({} chars, {} tokens)",
                    i + 1,
                    result.processing_time_ms,
                    desc.len(),
                    result.tokens_used
                );
                vlm_tokens += result.tokens_used as u64;
                if !desc.is_empty() {
                    parts.push(format!("Visual: {}", desc));
                }
            }
            Err(e) => warn!("VLM describe failed for image {}: {}", i + 1, e),
        }

        if !answered {
            // Stop here: the message is refused, so no further sidecar calls.
            unread += 1;
            break;
        }
        if !parts.is_empty() {
            descriptions.push(parts.join("\n\n"));
        }
    }
    if let Some(refusal) = refusal_after_read(unread, images.len()) {
        warn!(
            "{}: {} of {} image(s) could not be read; refused before inference, {} sidecar tokens not billed",
            refusal.code(),
            unread,
            images.len(),
            vlm_tokens
        );
        return Err(refusal);
    }
    // Strip UI markers (<<ATTACHMENTS>>, <<DISPLAY>>, [Attached image:]) that
    // contain filenames causing LLM hallucinations (v8.15.4+)
    let clean_prompt = strip_ui_markers(user_prompt);
    let augmented = crate::vision::augment_prompt_with_vision(&descriptions, &clean_prompt);
    info!("VLM vision processing used {} tokens total", vlm_tokens);
    Ok((augmented, vlm_tokens))
}

/// Reads the carried images (`process_vision_images`) and, only when they were
/// all read, tracks the sidecar tokens for the job (v8.15.4+ billing). A
/// refusal bills nothing and records no checkpoint tokens (D21).
async fn read_images_and_bill(
    server: &ApiServer,
    images: &[serde_json::Value],
    prompt: &str,
    job_id: Option<u64>,
    // SI1 (SI-D5): the caller's own (a signer's) state key, for the job's
    // tracker; the plaintext call passes `None`.
    state_key: Option<crate::api::session_scope::StateKey>,
) -> std::result::Result<(String, u64), crate::api::image_input::ImageRefusal> {
    let (augmented, vlm_tokens) = process_vision_images(server, images, prompt).await?;
    if vlm_tokens > 0 {
        if let Some(jid) = job_id {
            info!("📊 VLM vision used {} tokens for job {}", vlm_tokens, jid);
            if let Some(cm) = server.checkpoint_manager.read().await.as_ref() {
                let _ = cm.track_tokens(jid, vlm_tokens, state_key).await;
            } else {
                server
                    .token_tracker
                    .track_tokens(Some(jid), vlm_tokens as usize, None)
                    .await;
            }
        }
    }
    Ok((augmented, vlm_tokens))
}

/// D21: sends the image refusal pair (the `error`, then the `stream_end` that
/// settles the client's promise). Returns false when the socket is gone.
async fn send_image_refusal<S>(
    ws_sender: &mut S,
    refusal: &crate::api::image_input::ImageRefusal,
    session_id: Option<&str>,
    msg_id: Option<&serde_json::Value>,
) -> bool
where
    S: futures::Sink<axum::extract::ws::Message> + Unpin,
{
    use futures::SinkExt;
    if ws_sender
        .send(axum::extract::ws::Message::Text(
            refusal.error_frame(session_id, msg_id).to_string(),
        ))
        .await
        .is_err()
    {
        return false;
    }
    ws_sender
        .send(axum::extract::ws::Message::Text(
            refusal.stream_end_frame(msg_id).to_string(),
        ))
        .await
        .is_ok()
}

/// TC1 (contract section 5): the two frames of a refused tool-calling turn, in
/// the shape of every refusal: `error` with the code, then `stream_end` with
/// `tokens_used: 0`, both with the request's `id`. `false` when the client is gone.
async fn send_tool_refusal<S>(
    ws_sender: &mut S,
    refusal: &crate::api::tool_calling::serve::TurnRefusal,
    session_id: Option<&str>,
    msg_id: Option<&serde_json::Value>,
) -> bool
where
    S: futures::Sink<axum::extract::ws::Message> + Unpin,
{
    use futures::SinkExt;
    if ws_sender
        .send(axum::extract::ws::Message::Text(
            refusal.error_frame(session_id, msg_id).to_string(),
        ))
        .await
        .is_err()
    {
        return false;
    }
    ws_sender
        .send(axum::extract::ws::Message::Text(
            refusal.stream_end_frame(msg_id).to_string(),
        ))
        .await
        .is_ok()
}

/// The chat model a WebSocket message names (priority: the decrypted
/// payload, then the outer message, then the default).
fn requested_chat_model(
    decrypted_json: &serde_json::Value,
    json_msg: &serde_json::Value,
) -> String {
    decrypted_json
        .get("model")
        .and_then(|v| v.as_str())
        .or_else(|| json_msg.get("model").and_then(|v| v.as_str()))
        .unwrap_or("tiny-vicuna")
        .to_string()
}

async fn websocket_handler(
    ws: WebSocketUpgrade,
    State(server): State<Arc<ApiServer>>,
) -> impl IntoResponse {
    // NV4 (plan D16): explicit message and frame limits on every host
    crate::api::native_turn::apply_ws_limits(ws, server.ws_max_message_bytes())
        .on_upgrade(|socket| handle_websocket(socket, server))
}

/// FT1 D7: the SESSION_AUTH_DENIED refusal for a billed or GPU-bearing frame
/// arriving with no gate-passed session on this connection. Both anchors (the
/// encrypted frame and the plaintext prompt/inference branch) MUST emit the
/// same frames — an SDK keys off this code and message — so the envelope lives
/// here rather than being written out per branch.
///
/// `settle_stream` sends the `stream_end` that settles a prompt-shaped frame's
/// pending SDK promise (round-4 F-R4-1); without it the client hangs. The
/// encrypted anchor passes `false` for an `action` frame, which owns no stream.
async fn send_session_auth_denied<S>(
    ws_sender: &mut S,
    session_id: Option<&str>,
    msg_id: Option<&serde_json::Value>,
    settle_stream: bool,
) where
    S: futures::Sink<axum::extract::ws::Message> + Unpin,
{
    use futures::SinkExt;
    use serde_json::json;
    let mut error_msg = json!({
        "type": "error",
        "code": "SESSION_AUTH_DENIED",
        "message": "session authorisation denied: no authorised session on this connection (send a session init that passes the vault gate first)",
        "session_id": session_id.unwrap_or("unknown")
    });
    if let Some(id) = msg_id {
        error_msg["id"] = id.clone();
    }
    let _ = ws_sender
        .send(axum::extract::ws::Message::Text(error_msg.to_string()))
        .await;
    if settle_stream {
        let mut ended = json!({
            "type": "stream_end",
            "reason": "error",
            "tokens_used": 0
        });
        if let Some(id) = msg_id {
            ended["id"] = id.clone();
        }
        let _ = ws_sender
            .send(axum::extract::ws::Message::Text(ended.to_string()))
            .await;
    }
}

/// `SESSION_SETTLED` for new work on a session the node has settled (8.63.0).
/// A prompt-shaped frame also gets the `stream_end` its caller waits for.
async fn send_session_settled_refusal<S>(
    ws_sender: &mut S,
    session_id: Option<&str>,
    msg_id: Option<&serde_json::Value>,
    request_id: Option<&serde_json::Value>,
    job_id: u64,
    settle_stream: bool,
) where
    S: futures::Sink<axum::extract::ws::Message> + Unpin,
{
    use futures::SinkExt;
    warn!(
        "[SCI-C] job {}: SESSION_SETTLED, new work refused on a settled session",
        job_id
    );
    let mut refused = crate::api::session_settled::refused_frame(session_id, msg_id, job_id);
    // 8.63.1: vector requests correlate by `requestId`, not `id`.
    if let Some(rid) = request_id {
        refused["requestId"] = rid.clone();
    }
    let _ = ws_sender
        .send(axum::extract::ws::Message::Text(refused.to_string()))
        .await;
    if settle_stream {
        let mut ended = serde_json::json!({
            "type": "stream_end",
            "reason": "error",
            "tokens_used": 0
        });
        if let Some(id) = msg_id {
            ended["id"] = id.clone();
        }
        let _ = ws_sender
            .send(axum::extract::ws::Message::Text(ended.to_string()))
            .await;
    }
}

/// CL1 (plan A2, A3): the host's "tokens left" figure for `job`, read from
/// its ledger; `None` with no job, no checkpoint manager, or no budget. A pure
/// read: no gate, no grant, no tracker created.
async fn deposit_tokens_left_for(server: &ApiServer, job: Option<u64>) -> Option<u64> {
    let job = job?;
    server
        .get_checkpoint_manager()
        .await?
        .deposit_tokens_left(job)
        .await
}

/// DX1 (plan D2): may a turn on `job_id` start? `None`: yes (also on a host
/// with no checkpoint manager, which has no ledger and serves as before).
/// Called after a settled gate's whole block and before any work for the
/// turn; it never counts a turn in flight itself.
async fn deposit_gate_refusal(
    server: &ApiServer,
    job_id: u64,
) -> Option<crate::contracts::checkpoint_manager::DepositRefusal> {
    let cm = server.get_checkpoint_manager().await?;
    let refusal = cm.deposit_gate(job_id).await.err()?;
    // The wire code, so that a search of the log for the code the client
    // was shown finds this line.
    let code = crate::api::deposit_guard::DepositCode::of(refusal)
        .map(|code| code.code())
        .unwrap_or("SESSION_SETTLED");
    warn!("[DX1] job {}: turn refused at the deposit gate: {}", job_id, code);
    Some(refusal)
}

/// DX1 (plan D8): a deposit refusal in the shape the settled refusal has at
/// the same place: the `error`, and the `stream_end` only for a frame with no
/// action. A session that has ended on chain IS the settled refusal.
async fn send_deposit_refusal<S>(
    ws_sender: &mut S,
    session_id: Option<&str>,
    msg_id: Option<&serde_json::Value>,
    request_id: Option<&serde_json::Value>,
    job_id: u64,
    refusal: crate::contracts::checkpoint_manager::DepositRefusal,
    frame_action: Option<&str>,
) where
    S: futures::Sink<axum::extract::ws::Message> + Unpin,
{
    use futures::SinkExt;
    let Some(code) = crate::api::deposit_guard::DepositCode::of(refusal) else {
        send_session_settled_refusal(
            ws_sender,
            session_id,
            msg_id,
            request_id,
            job_id,
            frame_action.is_none(),
        )
        .await;
        return;
    };
    let refused = crate::api::deposit_guard::refusal_frame(code, session_id, msg_id, job_id);
    let refused = crate::api::deposit_guard::with_request_id(refused, request_id);
    let _ = ws_sender
        .send(axum::extract::ws::Message::Text(refused.to_string()))
        .await;
    if let Some(ended) = crate::api::deposit_guard::refusal_stream_end(frame_action, msg_id) {
        let _ = ws_sender
            .send(axum::extract::ws::Message::Text(ended.to_string()))
            .await;
    }
}

/// DX1 (plan D8): `POST /v1/inference` refused for the deposit: 402, or 503
/// when the chain could not be read, or the settled refusal's 409.
fn deposit_rest_response(
    refusal: crate::contracts::checkpoint_manager::DepositRefusal,
    job_id: u64,
) -> Response {
    let (status, body) = crate::api::deposit_guard::rest_refusal(refusal, job_id);
    (
        StatusCode::from_u16(status).unwrap_or(StatusCode::PAYMENT_REQUIRED),
        axum::response::Json(body),
    )
        .into_response()
}

/// RG1 (plan D2): the close completer. What the close path does when it
/// completes: an LTX proof in flight owns the completion; otherwise the
/// completion sequence with today's reason, `last_connection_closed`. Built
/// from the same two handles `job_work_for` takes.
fn close_completer_for(
    checkpoint_manager: &Arc<RwLock<Option<Arc<CheckpointManager>>>>,
    ltx_tracker: &Arc<crate::ltx::billing::LtxTracker>,
) -> crate::api::job_work::Completer {
    let slot = checkpoint_manager.clone();
    let ltx = ltx_tracker.clone();
    Arc::new(move |job_id| {
        let slot = slot.clone();
        let ltx = ltx.clone();
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            tracing::warn!("[RG1] job {}: no runtime to run its completion", job_id);
            return;
        };
        runtime.spawn(async move {
            if ltx.defer_completion(job_id).await {
                info!(
                    "[RG1] job {}: LTX proof in flight; completion deferred to the generation task",
                    job_id
                );
                return;
            }
            complete_after_last_close(&slot, &ltx, job_id).await;
        });
    })
}

/// The completion of a job whose last connection closed (8.80.0's block of the
/// close path, moved here by RG1 with only its three `server.` receivers
/// changed): sit out a recent LTX proof's dispute window, latch out new clips,
/// complete with `last_connection_closed`, retry once. Called by the immediate
/// close and by the close completer.
async fn complete_after_last_close(
    checkpoint_manager: &Arc<RwLock<Option<Arc<CheckpointManager>>>>,
    ltx_tracker: &Arc<crate::ltx::billing::LtxTracker>,
    jid: u64,
) {
    // Get checkpoint manager and complete the session job
    let cm = checkpoint_manager.read().await;
    info!("   Checkpoint manager available: {}", cm.is_some());

    if let Some(checkpoint_manager) = cm.clone() {
        info!(
            "✅ Spawning complete_session_job in background for job_id: {}",
            jid
        );
        drop(cm); // Release lock before spawning

        // LTX: a proof landed shortly before this disconnect ⇒ the host
        // caller reverts "Dispute wait" until window (+ buffer) elapses
        // since that proof. Snapshot the remaining wait now; the spawned
        // task sleeps it out first. Zero for LLM-only sessions (the LLM
        // wait machinery lives inside complete_session_job).
        let window_secs = checkpoint_manager.dispute_window_secs()
            + crate::contracts::checkpoint_manager::DISPUTE_WINDOW_BUFFER_SECS;
        let ltx_wait = ltx_tracker
            .proof_wait_remaining(jid, window_secs)
            .await;

        // ASYNC: Spawn session completion in background to avoid blocking
        let ltx_tracker = ltx_tracker.clone();
        tokio::spawn(async move {
            info!(
                "[WS-BG] 🚀 Starting background session completion for job_id: {}",
                jid
            );
            if !ltx_wait.is_zero() {
                info!(
                    "[WS-BG] ⏳ LTX dispute window: waiting {}s before completing job {}",
                    ltx_wait.as_secs(),
                    jid
                );
                tokio::time::sleep(ltx_wait).await;
            }

            // Atomic pre-dispatch guard: if a clip was accepted (on a fast
            // RECONNECT) since the defer check — including mid-sleep — its
            // lifecycle owns completion; otherwise set the completing
            // latch so the accept path rejects new clips for the tx
            // duration. No-op effect on LLM-only sessions (nothing
            // consults the latch there).
            if !ltx_tracker.mark_completing_if_idle(jid).await {
                info!(
                    "[WS-BG] ⏸ New LTX clip in flight for job {} — completion ownership \
                     moved to its lifecycle",
                    jid
                );
                return;
            }

            // Stringify errors: complete_session_job's Box<dyn Error> is
            // not Send across the retry-sleep await.
            match checkpoint_manager
                .complete_session_job_because(
                    jid,
                    crate::api::session_settled::reason::LAST_CONNECTION_CLOSED,
                )
                .await
                .map_err(|e| e.to_string())
            {
                Ok(()) => {
                    info!(
                        "[WS-BG] 💰 Settlement completed successfully for job_id: {}",
                        jid
                    );
                }
                Err(e) => {
                    error!("[WS-BG] ❌ Failed to complete session job {}: {}", jid, e);
                    // Belt-and-braces for the LTX path (cm may itself retry
                    // internally): wait one window and retry ONCE.
                    warn!(
                        "[WS-BG] Retrying completion for job {} once after {}s",
                        jid, window_secs
                    );
                    tokio::time::sleep(std::time::Duration::from_secs(window_secs)).await;
                    // Atomically re-latch for the retry; false = a newer
                    // clip owns completion now.
                    if !ltx_tracker.mark_completing_if_idle(jid).await {
                        info!(
                            "[WS-BG] ⏸ New LTX clip in flight for job {} — abandoning the \
                             completion retry to its lifecycle",
                            jid
                        );
                        return;
                    }
                    if let Err(e2) = checkpoint_manager
                        .complete_session_job_because(
                            jid,
                            crate::api::session_settled::reason::LAST_CONNECTION_CLOSED,
                        )
                        .await
                        .map_err(|e| e.to_string())
                    {
                        error!("[WS-BG] ❌ Completion retry failed for job {}: {}", jid, e2);
                    }
                }
            }
        });
    } else {
        drop(cm);
        warn!("⚠️ No checkpoint manager available for settlement");
        warn!("   This means the node is running without blockchain integration");
        warn!("   Check if RPC_URL and HOST_PRIVATE_KEY are configured");
    }
}

async fn handle_websocket(socket: WebSocket, server: Arc<ApiServer>) {
    use futures::{SinkExt, StreamExt};
    use serde_json::json;

    // Split ws_sender into sender + receiver for concurrent access (stream_cancel support)
    let (mut ws_sender, ws_receiver) = socket.split();
    // RG1 (plan D5): every frame this connection receives passes this one
    // adaptor, whichever loop reads the socket, so a goodbye (`session_end`, or
    // a close with code 1000 or no code) is seen even where a loop drops it.
    let mut ws_receiver = crate::api::reload_grace::LeavingReceiver::new(ws_receiver);
    // SCI-C D16: one liveness clock for this connection, shared by the outer
    // read loop and every nested loop that reads the same socket.
    let mut liveness = crate::api::websocket::liveness::Liveness::from_env();

    // SCI-C D18: session keys are stored per connection; this guard clears this
    // connection's keys on every exit.
    let connection_keys = crate::crypto::session_keys::ConnectionKeys::new(
        server.session_key_store.clone(),
        uuid::Uuid::new_v4().to_string(),
    );

    // UKH1 U10 (plan D22f): this connection's liveness for session context
    // reuse. On every exit the guard sets the flag false and releases what the
    // engine keeps for this connection.
    let reuse_guard = crate::api::session_context_release::ConnectionReuseGuard::new(
        server.engine_slot(),
        connection_keys.conn_id().to_string(),
    );
    let reuse_alive = reuse_guard.alive();

    // The LABEL of this connection's current session: the wire `session_id`
    // of the last init that PASSED its gates (SI1, SI-D2), written only in the
    // two post-gate blocks below. Echoed in frames, used to find this
    // connection's own session key, logged. It never selects state.
    let mut session_id: Option<String> = None;
    // SI1 (SI-D1, D2): the scope of the current session (its label and the
    // key its state is filed under), and one scope per label of every
    // ENCRYPTED init this connection passed (a frame may name any session this
    // connection holds a key for). Written beside `session_id`.
    let mut scope: Option<crate::api::session_scope::SessionScope> = None;
    let mut scopes: std::collections::HashMap<String, crate::api::session_scope::SessionScope> =
        std::collections::HashMap::new();
    // Written in exactly ONE place per init arm, AFTER the FC1.6 gate passes
    // (FT1 D7). A refused init falls through and leaves the previous value —
    // `None` on a fresh socket, or this connection's own gate-passed job — so
    // no wire-named job can ever survive a denial. Before this, both arms
    // assigned it from the message BEFORE the gate and a refused plaintext init
    // naming a vault-paid job left the connection able to bill or complete it.
    let mut job_id: Option<u64> = None;
    // The FC1.6-verified client for a VAULT-PAID session (FT1 D7): `Some` only
    // when the encrypted init's depositor is a configured vault and the
    // recovered signer passed `authorise_session_client`. Keys the training
    // registry (C.6) on the customer instead of the shared vault address.
    // Written beside `job_id`, in the same one place.
    let mut vault_client: Option<ethers::types::Address> = None;
    // SCI-C D19(c): the signer recovered from this connection's
    // `encrypted_session_init` (lowercase hex), written beside `job_id` in the
    // encrypted arm and cleared by a plaintext init. It is the owner pinned on a
    // transcode this connection orders, and the identity a fetch is checked
    // against.
    let mut init_signer: Option<String> = None;
    // SCI-C D19(e): this connection has done nothing since its init but fetch
    // stored results. Such a connection does not carry its job: it is not
    // registered on it, and its disconnect does not own completion.
    let mut did_work = false;
    let mut fetch_only = false;
    let mut chain_id: Option<u64> = None;
    // T5.3 / interface E.2. Two connection-local variables, and the split
    // between them is load bearing (round-1 F1/F2):
    //
    //  * `session_adapter` says whether this connection ASKED for an adapter,
    //    and under which REGISTRY KEY. Set as soon as a `lora` field is seen,
    //    so a session whose staging later fails still refuses prompts rather
    //    than quietly answering from the base model.
    //  * `staged_sid` holds that same key, set ONLY after a stage succeeds,
    //    and it is the only thing eviction is keyed on.
    //
    // The key is MINTED SERVER-SIDE and never comes from the wire. Round-1
    // keyed eviction on the connection variable `session_id`; round-2 found
    // that resolution was STILL keyed on it, which was worse: `session_id` is
    // assigned from the OUTER, UNENCRYPTED json before any gate on a route
    // with no auth, so naming a victim's session id (they are job ids,
    // published on-chain) and sending any `lora` at all yielded
    // `Required(victim)` — and the attacker's own prompts then resolved
    // straight to the victim's private adapter. A minted key removes the
    // wire from the lookup entirely, which also kills the reverse attack
    // (squatting a victim's id so THEIR prompts load the attacker's weights)
    // and makes eviction correct by construction rather than by comment.
    let mut session_adapter = crate::training::serve::SessionAdapter::None;
    let mut staged_sid: Option<String> = None;
    // Round-6 F-R6-4: which job the adapter was requested FOR. The predicate
    // used to compare against the connection's mutable `job_id`, but that is
    // overwritten by EVERY init including refused ones, so it degraded to None
    // and no later init could ever prove "different job" — permanently
    // stranding a legitimate new session on that socket. This is written only
    // where `session_adapter` is, so the two cannot drift apart.
    let mut adapter_job_id: Option<u64> = None;

    // Send connection acknowledgment
    let welcome_msg = json!({
        "type": "connected",
        "message": "WebSocket connected successfully"
    });
    if ws_sender
        .send(axum::extract::ws::Message::Text(welcome_msg.to_string()))
        .await
        .is_err()
    {
        return;
    }

    // SCI-C D15: this connection's registration on the job it carries, kept in
    // step with `job_id` and dropped on every exit.
    let mut connection_job = crate::api::job_work::ConnectionJob::new(
        server.job_work().clone(),
        connection_keys.conn_id().to_string(),
    );

    // 8.63.0 `session-settled-notice`: the registry of sessions the node has
    // settled is the record; its broadcast only wakes this loop when idle.
    let settled = server.settled_sessions().clone();
    let mut settled_rx = Some(settled.subscribe());
    let mut settled_notified: Option<u64> = None;
    enum NextFrame<M> {
        Frame(Option<M>),
        Woken(bool),
    }
    loop {
        // Once per job, the moment this connection's job is settled: right
        // after an init on an already-settled job, or when woken below.
        if let Some(jid) = job_id {
            if settled_notified != Some(jid) {
                if let Some(why) = settled.reason_for(jid) {
                    settled_notified = Some(jid);
                    let notice =
                        crate::api::session_settled::settled_frame(session_id.as_deref(), jid, why);
                    if ws_sender
                        .send(axum::extract::ws::Message::Text(notice.to_string()))
                        .await
                        .is_err()
                    {
                        break;
                    }
                    info!("[SCI-C] job {}: session_settled sent ({})", jid, why);
                }
            }
        }
        let next = match settled_rx.as_mut() {
            // One frame wait across every wake: a settlement of some OTHER job
            // must not restart this socket's liveness clock (next_frame touches
            // it on entry), or busy settling would keep dead peers alive.
            Some(rx) => {
                let frame = crate::api::websocket::liveness::next_frame(
                    &mut ws_receiver,
                    &mut ws_sender,
                    &mut liveness,
                );
                tokio::pin!(frame);
                loop {
                    tokio::select! {
                        biased;
                        got = &mut frame => break NextFrame::Frame(got),
                        woken = rx.recv() => match woken {
                            Ok((jid, _)) if job_id != Some(jid) || settled_notified == Some(jid) => {}
                            Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                                break NextFrame::Woken(true)
                            }
                            Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                                break NextFrame::Woken(false)
                            }
                        },
                    }
                }
            }
            None => NextFrame::Frame(
                crate::api::websocket::liveness::next_frame(
                    &mut ws_receiver,
                    &mut ws_sender,
                    &mut liveness,
                )
                .await,
            ),
        };
        let msg = match next {
            NextFrame::Frame(Some(msg)) => msg,
            NextFrame::Frame(None) => break,
            // A notice for any job (or a lag) re-runs the check above.
            NextFrame::Woken(open) => {
                if !open {
                    settled_rx = None;
                }
                continue;
            }
        };
        register_connection_job(
            &server,
            &mut connection_job,
            if fetch_only { None } else { job_id },
        );
        match msg {
            Ok(axum::extract::ws::Message::Text(text)) => {
                // Parse WebSocket message
                if let Ok(json_msg) = serde_json::from_str::<serde_json::Value>(&text) {
                    // SCI-C D19(e): any plaintext frame is work (encrypted frames are
                    // judged after decryption, where a fetch is told apart). RG1
                    // (plan D5): a goodbye is not work.
                    if json_msg["type"] != "encrypted_message" && json_msg["type"] != "session_end" {
                        did_work = true;
                        if fetch_only {
                            fetch_only = false;
                            register_connection_job(&server, &mut connection_job, job_id);
                        }
                    }
                    // Handle stream_cancel (always plaintext, processed before all other types)
                    if json_msg["type"] == "stream_cancel" {
                        // SI1 (SI-D4): only a scope of THIS connection: the label
                        // it names if this connection holds it, else its current one.
                        let named = json_msg["session_id"]
                            .as_str()
                            .or_else(|| json_msg["sessionId"].as_str());
                        let target = crate::api::session_scope::scope_for_label(
                            named,
                            &scopes,
                            scope.as_ref(),
                        );
                        if let Some(target) = target {
                            let label = target.label.as_deref().unwrap_or("unknown");
                            let store = server.session_store.read().await;
                            if let Some(session) = store.get_session(target.key.as_str()).await {
                                let stopped = session.turn_cancel.cancel_running();
info!("🛑 stream_cancel received for session {} ({} running turn(s) told to stop)", label, stopped);
                            } else {
                                debug!("stream_cancel for unknown session {}, ignoring", label);
                            }
                        }
                        continue;
                    }

                    // Track session initialization
                    if json_msg["type"] == "session_init" {
                        // Round-5 F-R5-2: the same capture the encrypted branch
                        // takes. Without it a plaintext init naming the SAME job
                        // evicted an encrypted session's adapter, cleared the
                        // refusal and acked success, and every later prompt was
                        // answered from the base model and billed to that job —
                        // the defect F-R4-6 closed, one branch away.
                        let previously_wanted_adapter = matches!(
                            session_adapter,
                            crate::training::serve::SessionAdapter::Required(_)
                        );

                        // SI1 (SI-D2): the id this init ATTEMPTS, in a local. The
                        // connection's label is written only after the gate.
                        let attempted_sid: Option<String> = json_msg["session_id"]
                            .as_str()
                            .or_else(|| json_msg["sessionId"].as_str())
                            .map(String::from);

                        // Serve-back state belongs to the session that staged
                        // it, so a new init releases the previous session's
                        // weights immediately, before any gate that might
                        // reject this one (round-2 F-E), and on BOTH branches
                        // (F-B: the plaintext branch touched neither variable,
                        // so a plaintext init inherited an encrypted session's
                        // adapter and served it on a different job's escrow).
                        //
                        // What it must NOT do is clear `session_adapter`
                        // (round-3 R3-1). That turned a fail-closed bug into a
                        // fail-open one: the old session key stays live in the
                        // key store and `job_id` is only reassigned inside the
                        // decrypt's Ok arm, so ONE malformed re-init deleted
                        // the adapter, cleared the refusal, and every later
                        // prompt was answered from the BASE MODEL and billed
                        // to the old job, silently. Leaving it `Required` over
                        // an evicted key means those prompts are refused
                        // instead; only an init that actually succeeds
                        // assigns a new value.
                        if let Some(previous) = staged_sid.take() {
                            let deps = server.training_deps.read().await.clone();
                            if let Some(deps) = deps {
                                deps.adapters.evict(&previous).await;
                            }
                        }

                        // Handle job_id (Rust) or jobId (SDK/contracts) as either string or number.
                        // Parsed into a LOCAL: the connection's `job_id` is assigned only
                        // after the FC1.6 gate below passes (FT1 D7).
                        let parsed_job_id: Option<u64> = json_msg["job_id"]
                            .as_u64()
                            .or_else(|| {
                                json_msg["job_id"]
                                    .as_str()
                                    .and_then(|s| s.parse::<u64>().ok())
                            })
                            .or_else(|| json_msg["jobId"].as_u64())
                            .or_else(|| {
                                json_msg["jobId"]
                                    .as_str()
                                    .and_then(|s| s.parse::<u64>().ok())
                            });

                        // Handle chain_id or chainId (assigned in the one write)
                        let attempted_chain_id = json_msg["chain_id"]
                            .as_u64()
                            .or_else(|| json_msg["chainId"].as_u64());

                        // DEPRECATED: Plaintext session (Phase 6.2.1, Sub-phase 5.4)
                        // SDK v6.2+ uses encryption by default. Plaintext is a fallback for clients with `encryption: false`.
                        warn!(
                            "⚠️ DEPRECATED: Plaintext session_init detected for session_id: {:?}. \
                            Encryption is strongly recommended for privacy and security. \
                            Update your SDK to use encrypted sessions or enable encryption: true in session options.",
                            attempted_sid
                        );

                        eprintln!("📝 Session init: job={parsed_job_id:?} session={attempted_sid:?}");

                        // PP1 (PP-D6, B1): under the switch a plaintext init naming a job
                        // is refused (it carries no proof of who asks). No chain read.
                        if server.payer_proof_required() && parsed_job_id.is_some() {
                            warn!(
                                "[PP1] plaintext session_init naming a job refused: {}",
                                crate::api::payer_proof_gate::REFUSED
                            );
                            let frame = crate::api::payer_proof_gate::plaintext_init_refusal_frame(
                                attempted_sid.as_deref(),
                                json_msg.get("id"),
                            );
                            let _ = ws_sender
                                .send(axum::extract::ws::Message::Text(frame.to_string()))
                                .await;
                            continue;
                        }

                        // FC1.6: a plaintext init carries no authenticated client
                        // identity, so vault-paid money must not be spendable
                        // through this path at all (the encrypted path below does
                        // the per-client check). Crypto-native sessions are
                        // untouched, and with no vault configured this is skipped.
                        if server.serves_vault_money() {
                            let denial: Option<String> = match parsed_job_id {
                                None => Some("job id unparseable".to_string()),
                                Some(jid) => {
                                    let depositor = match server.get_checkpoint_manager().await {
                                        Some(cm) => {
                                            crate::api::session_auth::resolve_depositor(
                                                jid,
                                                &server.session_depositor_cache,
                                                || cm.query_session_depositor(jid),
                                                DEPOSITOR_READ_ATTEMPTS,
                                                DEPOSITOR_READ_BACKOFF,
                                            )
                                            .await
                                        }
                                        None => Err(anyhow::anyhow!("no checkpoint manager")),
                                    };
                                    match depositor {
                                        Err(e) => {
                                            // Round-6 F-R6-1: `e` is a chain-query error,
                                            // and reqwest's Display writes
                                            // " for url ({url})" — with the RPC URL
                                            // commonly holding an API key. This string is
                                            // shipped to an unauthenticated client in the
                                            // SESSION_AUTH_DENIED frame. Same class as the
                                            // serve-back leak; log it, do not echo it.
                                            error!("depositor lookup failed: {e}");
                                            Some("the depositor could not be read".to_string())
                                        }
                                        Ok(dep) => {
                                            if crate::api::session_auth::plaintext_session_allowed(
                                                &dep,
                                                &server.fiat_vault_addresses,
                                            ) {
                                                None
                                            } else {
                                                Some(format!(
                                                    "job {} is vault-paid: open it with an encrypted session (plaintext carries no client identity)",
                                                    jid
                                                ))
                                            }
                                        }
                                    }
                                }
                            };
                            if let Some(reason) = denial {
                                error!("🚫 SESSION_AUTH_DENIED (plaintext init): {}", reason);
                                let mut error_msg = json!({
                                    "type": "error",
                                    "code": "SESSION_AUTH_DENIED",
                                    "message": format!("session authorisation denied: {}", reason),
                                    "session_id": attempted_sid.clone().unwrap_or_else(|| "unknown".to_string())
                                });
                                if let Some(msg_id) = json_msg.get("id") {
                                    error_msg["id"] = msg_id.clone();
                                }
                                let _ = ws_sender
                                    .send(axum::extract::ws::Message::Text(error_msg.to_string()))
                                    .await;
                                continue;
                            }
                        }
                        // The ONE write (FT1 D7): after the gate. A plaintext init is never
                        // vault-paid past this point, so the vault client is cleared too.
                        // SI1 (SI-D2): the label, the scope and the chain are written here too.
                        job_id = parsed_job_id;
                        register_connection_job(&server, &mut connection_job, job_id);
                        vault_client = None;
                        init_signer = None;
                        did_work = false;
                        fetch_only = false;
                        ws_receiver.clear_leaving();
                        chain_id = attempted_chain_id;
                        session_id =
                            crate::api::session_scope::label_for_init(attempted_sid.as_deref(), job_id);
                        // A plaintext init proves nothing about who sent it: its state is
                        // this connection's own, and it replaces the connection's previous
                        // connection-owned state (SI-D1, SI-D3).
                        let plain_key = crate::api::session_scope::StateKey::for_connection(
                            job_id,
                            connection_keys.conn_id(),
                        );
                        let replaced: Vec<crate::api::session_scope::StateKey> =
                            scope.take().map(|s| s.key).into_iter().collect();
                        scope = Some(crate::api::session_scope::SessionScope {
                            label: session_id.clone(),
                            key: plain_key.clone(),
                        });
                        for gone in crate::api::session_scope::unreferenced(&replaced, scope.as_ref(), &scopes) {
                            let _ = server.session_store.read().await.remove_session(gone.as_str()).await;
                        }

                        // FIX: Create session in session_store (was missing - caused "Session not found" errors)
                        {
                            let mut store = server.session_store.write().await;
                            match store
                                .create_session_with_chain(
                                    plain_key.as_str().to_string(),
                                    crate::api::websocket::session::SessionConfig::default(),
                                    chain_id.unwrap_or(84532), // Default to Base Sepolia
                                )
                                .await
                            {
                                Ok(_) => {
                                    info!("✅ Session created in store: {:?}", session_id);
                                }
                                Err(e) => {
                                    error!("❌ Failed to create session in store: {}", e);
                                }
                            }
                        }

                        // A plaintext session carries no `lora`, so serve-back is
                        // off for it — but only now that this init has actually
                        // got past its gates (round-3 R3-1), and only when this
                        // is provably a DIFFERENT, parseable job (round-5
                        // F-R5-2/F-R5-3). Same job plus a vanished adapter is a
                        // downgrade, not a new session.
                        // Round-7 F-R7-8, as on the encrypted branch.
                        let is_a_different_job = match (adapter_job_id, job_id) {
                            (Some(before), Some(now)) => before != now,
                            (None, Some(_)) => true,
                            _ => false,
                        };
                        if !previously_wanted_adapter || is_a_different_job {
                            session_adapter = crate::training::serve::SessionAdapter::None;
                            adapter_job_id = None;
                        }

                        // CRITICAL: Send response to session_init so SDK doesn't timeout!
                        // Must echo back the 'id' field for request-response correlation
                        // What a close of this connection would find (same state the
                        // close path reads; registration above is already done).
                        let ack_state = connection_job.state();
                        let mut response = serde_json::json!({
                            "type": "session_init_ack",
                            "status": "success",
                            "session_id": session_id.clone().unwrap_or_else(|| "unknown".to_string()),
                            "job_id": job_id,
                            "chain_id": chain_id,
                            "other_connections": ack_state.other_connections,
                            "work_in_flight": ack_state.work_in_flight,
                            "message": "Session initialized successfully"
                        });

                        // Echo back the message ID if present (SDK uses this for request correlation)
                        if let Some(msg_id) = json_msg.get("id") {
                            response["id"] = msg_id.clone();
                        }

                        if let Err(e) = ws_sender
                            .send(axum::extract::ws::Message::Text(response.to_string()))
                            .await
                        {
                            error!("Failed to send session_init response: {}", e);
                        }
                    }

                    // Handle encrypted session initialization
                    if json_msg["type"] == "encrypted_session_init" {
                        // Round-4 F-R4-6: what this connection held BEFORE the
                        // branch overwrites it. Re-init is a supported flow
                        // (vectors and history survive it), so the node cannot
                        // tell "a new session" from "the SDK refreshing this
                        // session's key" by the message alone — but it CAN tell
                        // by the job id, and the distinction matters: a refresh
                        // that drops `lora` must not silently move a paying
                        // customer onto the base model.
                        let previously_wanted_adapter = matches!(
                            session_adapter,
                            crate::training::serve::SessionAdapter::Required(_)
                        );

                        // SI1 (SI-D2): the id this init ATTEMPTS, in a local. Every frame
                        // up to the one write echoes it; the connection's label, scope
                        // and chain are written only after the gate.
                        let attempted_sid: Option<String> = json_msg["session_id"]
                            .as_str()
                            .or_else(|| json_msg["sessionId"].as_str())
                            .map(String::from);

                        // Serve-back state belongs to the session that staged
                        // it, so a new init releases the previous session's
                        // weights immediately, before any gate that might
                        // reject this one (round-2 F-E), and on BOTH branches
                        // (F-B: the plaintext branch touched neither variable,
                        // so a plaintext init inherited an encrypted session's
                        // adapter and served it on a different job's escrow).
                        //
                        // What it must NOT do is clear `session_adapter`
                        // (round-3 R3-1). That turned a fail-closed bug into a
                        // fail-open one: the old session key stays live in the
                        // key store and `job_id` is only reassigned inside the
                        // decrypt's Ok arm, so ONE malformed re-init deleted
                        // the adapter, cleared the refusal, and every later
                        // prompt was answered from the BASE MODEL and billed
                        // to the old job, silently. Leaving it `Required` over
                        // an evicted key means those prompts are refused
                        // instead; only an init that actually succeeds
                        // assigns a new value.
                        if let Some(previous) = staged_sid.take() {
                            let deps = server.training_deps.read().await.clone();
                            if let Some(deps) = deps {
                                deps.adapters.evict(&previous).await;
                            }
                        }

                        let attempted_chain_id = json_msg["chain_id"]
                            .as_u64()
                            .or_else(|| json_msg["chainId"].as_u64())
                            .or(Some(84532)); // Default to Base Sepolia

                        // Get node's private key from ApiServer (Phase 6.2.1, Sub-phase 6.2)
                        let node_private_key_opt = server.get_node_private_key();

                        if let Some(node_private_key) = node_private_key_opt {
                            // Node has private key - can handle encrypted sessions
                            info!(
                                "✅ Node private key available - processing encrypted session init"
                            );

                            // Parse encrypted payload (Phase 6.2.1, Sub-phase 6.3)
                            if let Some(payload_obj) = json_msg.get("payload") {
                                // Extract hex fields from payload
                                let eph_pub_hex = payload_obj["ephPubHex"].as_str();
                                let ciphertext_hex = payload_obj["ciphertextHex"].as_str();
                                let signature_hex = payload_obj["signatureHex"].as_str();
                                let nonce_hex = payload_obj["nonceHex"].as_str();
                                let aad_hex = payload_obj["aadHex"].as_str();

                                // Validate all required fields are present
                                if let (
                                    Some(eph_pub),
                                    Some(ciphertext),
                                    Some(signature),
                                    Some(nonce),
                                    Some(aad),
                                ) = (
                                    eph_pub_hex,
                                    ciphertext_hex,
                                    signature_hex,
                                    nonce_hex,
                                    aad_hex,
                                ) {
                                    // Strip "0x" prefix if present
                                    let eph_pub = eph_pub.strip_prefix("0x").unwrap_or(eph_pub);
                                    let ciphertext =
                                        ciphertext.strip_prefix("0x").unwrap_or(ciphertext);
                                    let signature =
                                        signature.strip_prefix("0x").unwrap_or(signature);
                                    let nonce = nonce.strip_prefix("0x").unwrap_or(nonce);
                                    let aad = aad.strip_prefix("0x").unwrap_or(aad);

                                    // Decode hex fields
                                    match (
                                        hex::decode(eph_pub),
                                        hex::decode(ciphertext),
                                        hex::decode(signature),
                                        hex::decode(nonce),
                                        hex::decode(aad),
                                    ) {
                                        (
                                            Ok(eph_pub_bytes),
                                            Ok(ciphertext_bytes),
                                            Ok(signature_bytes),
                                            Ok(nonce_bytes),
                                            Ok(aad_bytes),
                                        ) => {
                                            // Validate nonce size (must be 24 bytes for XChaCha20)
                                            if nonce_bytes.len() != 24 {
                                                let mut error_msg = json!({
                                                    "type": "error",
                                                    "code": "INVALID_NONCE_SIZE",
                                                    "message": format!("Invalid nonce size: expected 24 bytes, got {}", nonce_bytes.len()),
                                                    "session_id": attempted_sid.clone().unwrap_or_else(|| "unknown".to_string())
                                                });

                                                if let Some(msg_id) = json_msg.get("id") {
                                                    error_msg["id"] = msg_id.clone();
                                                }

                                                let _ = ws_sender
                                                    .send(axum::extract::ws::Message::Text(
                                                        error_msg.to_string(),
                                                    ))
                                                    .await;
                                                continue;
                                            }

                                            // salt and info are part of the message the client
                                            // SIGNED, so they must come off the wire when present.
                                            // Absent, use the SDK's own defaults (32 zero bytes and
                                            // empty) rather than inventing anything, or recovery
                                            // lands on a different address entirely.
                                            let salt_bytes = payload_obj["saltHex"]
                                                .as_str()
                                                .map(|h| h.strip_prefix("0x").unwrap_or(h))
                                                .and_then(|h| hex::decode(h).ok())
                                                .unwrap_or_else(|| vec![0u8; 32]);
                                            let info_bytes = payload_obj["infoHex"]
                                                .as_str()
                                                .map(|h| h.strip_prefix("0x").unwrap_or(h))
                                                .and_then(|h| hex::decode(h).ok())
                                                .or_else(|| {
                                                    // Some clients send `info` as a plain string.
                                                    payload_obj["info"]
                                                        .as_str()
                                                        .map(|s| s.as_bytes().to_vec())
                                                })
                                                .unwrap_or_default();

                                            // Build EncryptedSessionPayload for decryption
                                            let encrypted_payload =
                                                crate::crypto::EncryptedSessionPayload {
                                                    eph_pub: eph_pub_bytes,
                                                    ciphertext: ciphertext_bytes,
                                                    signature: signature_bytes,
                                                    nonce: nonce_bytes,
                                                    aad: aad_bytes,
                                                };
                                            let sig_context = crate::crypto::SigContext {
                                                salt: salt_bytes,
                                                info: info_bytes,
                                            };

                                            // Decrypt session init payload
                                            match crate::crypto::decrypt_session_init_with_context(
                                                &encrypted_payload,
                                                &node_private_key,
                                                &sig_context,
                                            ) {
                                                Ok(session_init_data) => {
                                                    // Extract session data
                                                    let extracted_session_key =
                                                        session_init_data.session_key;
                                                    let extracted_job_id_str =
                                                        session_init_data.job_id;
                                                    let model_name = session_init_data.model_name;
                                                    let price_per_token =
                                                        session_init_data.price_per_token;
                                                    let client_address =
                                                        session_init_data.client_address;

                                                    // Parse job_id from string into a LOCAL: the connection's
                                                    // `job_id` is assigned only after the FC1.6 gate passes (FT1 D7).
                                                    let parsed: Option<u64> =
                                                        extracted_job_id_str.parse::<u64>().ok();
                                                    // The FC1.6-verified client, set below ONLY when the depositor
                                                    // is a configured vault and this client is authorised.
                                                    let mut vault_client_for_init: Option<
                                                        ethers::types::Address,
                                                    > = None;

                                                    // FC1.6: vault-paid sessions serve only the depositor or
                                                    // a backend-authorised client. With no vault configured
                                                    // (every pre-FC1 deployment) this whole block is skipped.
                                                    // With the gate ON, an unreadable depositor fails CLOSED:
                                                    // a node serving vault money must not serve blind.
                                                    if server.serves_vault_money() {
                                                        let denial: Option<String> = match parsed {
                                                            None => Some(
                                                                "job id unparseable".to_string(),
                                                            ),
                                                            Some(jid) => {
                                                                let depositor = match server
                                                                    .get_checkpoint_manager()
                                                                    .await
                                                                {
                                                                    Some(cm) => {
                                                                        crate::api::session_auth::resolve_depositor(
                                                                            jid,
                                                                            &server.session_depositor_cache,
                                                                            || cm.query_session_depositor(jid),
                                                                            DEPOSITOR_READ_ATTEMPTS,
                                                                            DEPOSITOR_READ_BACKOFF,
                                                                        )
                                                                        .await
                                                                    }
                                                                    None => Err(anyhow::anyhow!(
                                                                        "no checkpoint manager"
                                                                    )),
                                                                };
                                                                match depositor {
                                                                    Err(e) => {
                                                                        // Round-6 F-R6-1,
                                                                        // as above.
                                                                        error!(
                                                                            "depositor lookup failed: {e}"
                                                                        );
                                                                        Some(
                                                                            "the depositor could not be read"
                                                                                .to_string(),
                                                                        )
                                                                    }
                                                                    Ok(dep) => {
                                                                        let authorised = server
                                                                            .session_auth_store
                                                                            .lock()
                                                                            .ok()
                                                                            .and_then(|m| {
                                                                                m.get(&jid).cloned()
                                                                            });
                                                                        // The gate first and unconditionally, then the
                                                                        // FT1 D7 capture: remember the verified client for
                                                                        // a VAULT depositor only, and fail CLOSED on a parse
                                                                        // failure of the recovered address (unreachable by
                                                                        // construction: it is 0x + 40 hex from
                                                                        // recover_client_address) rather than keying the
                                                                        // registry on the shared vault address.
                                                                        if !crate::api::session_auth::authorise_session_client(
                                                                            &dep,
                                                                            &client_address,
                                                                            &server.fiat_vault_addresses,
                                                                            authorised.as_deref(),
                                                                        ) {
                                                                            Some(format!(
                                                                                "client {} (recovered from the E2EE v1 signature) is not authorised for vault-paid job {}; authorised client is {}",
                                                                                client_address,
                                                                                jid,
                                                                                authorised.as_deref().unwrap_or("<none: no authorisation was posted for this job>")
                                                                            ))
                                                                        } else if !crate::api::session_auth::is_vault_depositor(
                                                                            &dep,
                                                                            &server.fiat_vault_addresses,
                                                                        ) {
                                                                            // Crypto-native depositor: no vault client to remember.
                                                                            None
                                                                        } else {
                                                                            match client_address.parse::<ethers::types::Address>() {
                                                                                Ok(client) => {
                                                                                    vault_client_for_init = Some(client);
                                                                                    None
                                                                                }
                                                                                Err(_) => Some(format!(
                                                                                    "recovered client address {client_address} could not be parsed (fail closed)"
                                                                                )),
                                                                            }
                                                                        }
                                                                    }
                                                                }
                                                            }
                                                        };
                                                        if let Some(reason) = denial {
                                                            error!(
                                                                "🚫 SESSION_AUTH_DENIED: {}",
                                                                reason
                                                            );
                                                            let mut error_msg = json!({
                                                                "type": "error",
                                                                "code": "SESSION_AUTH_DENIED",
                                                                "message": format!("session authorisation denied: {}", reason),
                                                                "session_id": attempted_sid.clone().unwrap_or_else(|| "unknown".to_string())
                                                            });
                                                            if let Some(msg_id) = json_msg.get("id")
                                                            {
                                                                error_msg["id"] = msg_id.clone();
                                                            }
                                                            let _ = ws_sender
                                                                .send(axum::extract::ws::Message::Text(
                                                                    error_msg.to_string(),
                                                                ))
                                                                .await;
                                                            continue;
                                                        }
                                                    }
                                                    // PP1 (PP-D3): a wallet-paid job is taken only with a payer
                                                    // proof for THIS signer, under the switch. Before the one
                                                    // write; a refusal leaves the connection with no job.
                                                    if let crate::api::payer_proof_gate::Verdict::Refuse(refusal) = server
                                                        .payer_proof_verdict(
                                                            parsed,
                                                            &client_address,
                                                            session_init_data.payer_proof.as_ref(),
                                                        )
                                                        .await
                                                    {
                                                        warn!("[PP1] encrypted init refused: {}", refusal.code);
                                                        let frame = crate::api::payer_proof_gate::init_refusal_frame(
                                                            refusal,
                                                            attempted_sid.as_deref(),
                                                            json_msg.get("id"),
                                                        );
                                                        let _ = ws_sender
                                                            .send(axum::extract::ws::Message::Text(
                                                                frame.to_string(),
                                                            ))
                                                            .await;
                                                        continue;
                                                    }
                                                    // The ONE write (FT1 D7): after the gate, both branches.
                                                    job_id = parsed;
                                                    register_connection_job(
                                                        &server,
                                                        &mut connection_job,
                                                        job_id,
                                                    );
                                                    vault_client = vault_client_for_init;
                                                    init_signer =
                                                        Some(client_address.to_ascii_lowercase());
                                                    did_work = false;
                                                    fetch_only = false;
                                                    ws_receiver.clear_leaving();
                                                    // SI1 (SI-D1, D2): the label, the chain and the scope, in
                                                    // the same one write. The key is the signed job and the
                                                    // recovered signer; a job that does not parse gets a key
                                                    // of this connection's own. Never the label.
                                                    chain_id = attempted_chain_id;
                                                    session_id = crate::api::session_scope::label_for_init(
                                                        attempted_sid.as_deref(),
                                                        parsed,
                                                    );
                                                    let init_key = parsed
                                                        .and_then(|jid| {
                                                            crate::api::session_scope::StateKey::for_signer(
                                                                jid,
                                                                &client_address,
                                                            )
                                                        })
                                                        .unwrap_or_else(|| {
                                                            crate::api::session_scope::StateKey::for_sealed_connection(
                                                                parsed,
                                                                connection_keys.conn_id(),
                                                            )
                                                        });
                                                    let init_scope = crate::api::session_scope::SessionScope {
                                                        label: session_id.clone(),
                                                        key: init_key.clone(),
                                                    };
                                                    // The scope this init replaces (the current one, and
                                                    // the map's entry of this label): a connection-owned
                                                    // state that nothing names any more goes at once.
                                                    let mut replaced: Vec<crate::api::session_scope::StateKey> =
                                                        scope.take().map(|s| s.key).into_iter().collect();
                                                    scope = Some(init_scope.clone());
                                                    if let Some(label) = &session_id {
                                                        if let Some(old) = scopes.insert(label.clone(), init_scope) {
                                                            replaced.push(old.key);
                                                        }
                                                    }
                                                    for gone in crate::api::session_scope::unreferenced(&replaced, scope.as_ref(), &scopes) {
                                                        let _ = server.session_store.read().await.remove_session(gone.as_str()).await;
                                                    }

                                                    eprintln!("🔐 Encrypted session started: job={:?} session={:?} model={}", job_id, session_id, model_name);

                                                    // Store session key in SessionKeyStore
                                                    if let Some(sid) = &session_id {
                                                        server
                                                            .session_key_store
                                                            .store_key_for(
                                                                connection_keys.conn_id(),
                                                                sid.clone(),
                                                                extracted_session_key,
                                                            )
                                                            .await;

                                                        // Ensure session exists without replacing (preserves vectors/history on re-init)
                                                        {
                                                            let mut store =
                                                                server.session_store.write().await;
                                                            match store.ensure_session_exists_with_chain(
                                                                init_key.as_str().to_string(),
                                                                crate::api::websocket::session::SessionConfig::default(),
                                                                chain_id.unwrap_or(84532),
                                                            ).await {
                                                                Ok(true) => {
                                                                    info!("✅ Encrypted session created in store: {}", sid);
                                                                }
                                                                Ok(false) => {
                                                                    info!("✅ Session re-init, preserving existing state: {}", sid);
                                                                }
                                                                Err(e) => {
                                                                    error!("❌ Failed to ensure session exists: {}", e);
                                                                }
                                                            }
                                                        }

                                                        // Set recovery public key in checkpoint manager (for encrypted checkpoint deltas)
                                                        if let Some(recovery_pubkey) =
                                                            &session_init_data.recovery_public_key
                                                        {
                                                            if let Some(cm) = server
                                                                .get_checkpoint_manager()
                                                                .await
                                                            {
                                                                cm.set_session_recovery_public_key(
                                                                    &init_key,
                                                                    recovery_pubkey.clone(),
                                                                )
                                                                .await;
                                                                info!("🔐 Recovery public key set for session {} (encrypted checkpoints enabled)", sid);
                                                            } else {
                                                                warn!("⚠️ Recovery public key provided but checkpoint manager not available");
                                                            }
                                                        } else {
                                                            debug!("ℹ️ No recovery public key in session init - checkpoints will be plaintext");
                                                        }

                                                        // Handle vector_database if provided (Sub-phase 3.3)
                                                        if let Some(vdb_info) = session_init_data
                                                            .vector_database
                                                            .clone()
                                                        {
                                                            info!(
                                                                "📦 Vector database requested: {}",
                                                                vdb_info.manifest_path
                                                            );

                                                            // Get session from store and update it
                                                            let mut store =
                                                                server.session_store.write().await;
                                                            if let Some(mut session) =
                                                                store.get_session_mut(init_key.as_str()).await
                                                            {
                                                                // Store encryption key in session
                                                                session.encryption_key = Some(
                                                                    extracted_session_key.to_vec(),
                                                                );

                                                                // Set vector_database info
                                                                session.set_vector_database(Some(
                                                                    vdb_info.clone(),
                                                                ));

                                                                // Set status to Loading
                                                                session.set_vector_loading_status(
                                                                    crate::api::websocket::session::VectorLoadingStatus::Loading
                                                                );

                                                                // Get cancel_token for background task
                                                                let cancel_token =
                                                                    session.cancel_token.clone();

                                                                info!("🚀 Spawning async vector loading task for session: {}", sid);

                                                                // Spawn background task
                                                                let sid_clone = init_key.as_str().to_string();
                                                                let session_store_clone =
                                                                    server.session_store.clone();
                                                                let encryption_key_clone = Some(
                                                                    extracted_session_key.to_vec(),
                                                                );

                                                                tokio::spawn(async move {
                                                                    crate::api::websocket::vector_loading::load_vectors_async(
                                                                        sid_clone,
                                                                        vdb_info,
                                                                        session_store_clone,
                                                                        cancel_token,
                                                                        encryption_key_clone,
                                                                    ).await;
                                                                });
                                                            } else {
                                                                warn!("⚠️ Session not found in store: {}", sid);
                                                            }
                                                        }
                                                    } else {
                                                        warn!("⚠️ No session_id provided - session key not stored");
                                                    }

                                                    // T5.3 / E.2, part 1 of 2: record the
                                                    // REQUEST before the ack, under a
                                                    // SERVER-MINTED key. A session that asked
                                                    // for an adapter must refuse prompts until
                                                    // it has one, even if staging later fails,
                                                    // or the customer is billed for
                                                    // base-model answers on a session they
                                                    // believe serves their fine-tune.
                                                    let lora_request =
                                                        session_init_data.lora.clone();
                                                    let adapter_key = lora_request
                                                        .as_ref()
                                                        .map(|_| uuid::Uuid::new_v4().to_string());
                                                    // Session 1126: a client SENT lora but the
                                                    // decrypted init did not carry it, and the
                                                    // didn't-ask path is silent BY DESIGN — so
                                                    // "sent but not parsed" and "never sent"
                                                    // were indistinguishable in one grep. This
                                                    // is the positive opening line matching the
                                                    // STAGED closing line. Key logging is
                                                    // deliberate (operator log; isolation is
                                                    // wire-unacceptance, not secrecy).
                                                    match &adapter_key {
                                                        Some(sid) => info!(
                                                            "🧬 Session init carries lora (job {:?}): registry key {} minted",
                                                            job_id, sid
                                                        ),
                                                        None => info!(
                                                            "🧬 Session init carries NO lora (job {:?}): base model only",
                                                            job_id
                                                        ),
                                                    }
                                                    // Round-5 F-R5-3: `previous_job_id ==
                                                    // job_id` failed OPEN. A re-init whose
                                                    // jobId does not parse to u64 (`""`,
                                                    // `"0x309"`, a trailing space) decrypts
                                                    // fine and yields None, so
                                                    // `Some(777) == None` was false and the
                                                    // guard cleared — exactly the case it
                                                    // exists for. Clear only when this is
                                                    // provably a DIFFERENT, parseable job.
                                                    // Round-7 F-R7-8: `(None, Some(_))` used to
                                                    // fall through to false, so a `lora` whose
                                                    // jobId did not parse left the connection
                                                    // Required with no job bound, and NO later
                                                    // init on any job could ever clear it —
                                                    // refused for the socket's lifetime. An
                                                    // adapter that never bound to a job also
                                                    // never staged, so there is nothing to
                                                    // protect and a real job IS a new session.
                                                    let is_a_different_job =
                                                        match (adapter_job_id, job_id) {
                                                            (Some(before), Some(now)) => {
                                                                before != now
                                                            }
                                                            (None, Some(_)) => true,
                                                            _ => false,
                                                        };
                                                    session_adapter = match (
                                                        &adapter_key,
                                                        previously_wanted_adapter && !is_a_different_job,
                                                    ) {
                                                        (Some(key), _) => crate::training::serve::SessionAdapter::Required(
                                                            key.clone(),
                                                        ),
                                                        // Same job, previously serving an
                                                        // adapter, and this init dropped the
                                                        // `lora`: a refresh, not a new
                                                        // session. Stay refusing over the
                                                        // evicted key rather than answering
                                                        // from the base model (F-R4-6).
                                                        (None, true) => session_adapter.clone(),
                                                        (None, false) => crate::training::serve::SessionAdapter::None,
                                                    };
                                                    // Written only here and at the plaintext
                                                    // clear, so it can never drift from
                                                    // `session_adapter` (F-R6-4).
                                                    adapter_job_id = match &session_adapter {
                                                        crate::training::serve::SessionAdapter::Required(_)
                                                            if adapter_key.is_some() =>
                                                        {
                                                            job_id
                                                        }
                                                        crate::training::serve::SessionAdapter::Required(_) => {
                                                            adapter_job_id
                                                        }
                                                        crate::training::serve::SessionAdapter::None => None,
                                                    };

                                                    // D24 (8.67.6): how many messages this host holds for
                                                    // the session now. 0 after a restart or for a new
                                                    // session: the client must send whatever the model
                                                    // needs (attached documents) with its next prompt.
                                                    // SI1 (SI-D3): the caller's OWN state, by the scope's key.
                                                    let history_messages_held =
                                                        server.session_history_len(init_key.as_str()).await;
                                                    // Send session_init_ack response
                                                    let ack_state = connection_job.state();
                                                    let mut response = json!({
                                                        "type": "session_init_ack",
                                                        "status": "success",
                                                        "session_id": session_id.clone().unwrap_or_else(|| "unknown".to_string()),
                                                        "job_id": job_id,
                                                        "chain_id": chain_id,
                                                        "client_address": client_address,
                                                        "other_connections": ack_state.other_connections,
                                                        "work_in_flight": ack_state.work_in_flight,
                                                        "history_messages_held": history_messages_held,
                                                        "message": "Encrypted session initialized successfully"
                                                    });
                                                    // CL1 (plan A3): the figure, from the init's own job, when the
                                                    // host holds a ledger for it and has not begun to settle it. No
                                                    // chain read here: a session with no ledger yet gets its figure
                                                    // with its first reply.
                                                    if let Some(jid) = job_id {
                                                        // Announced as settled, or its completion already decided
                                                        // (closing, before the announcement lands).
                                                        let announced = server.settled_sessions().reason_for(jid).is_some()
                                                            || server.job_work().is_closing(jid);
                                                        crate::api::deposit_guard::apply_tokens_left(
                                                            &mut response,
                                                            crate::api::deposit_guard::ack_tokens_left(
                                                                announced,
                                                                deposit_tokens_left_for(&server, Some(jid)).await,
                                                            ),
                                                        );
                                                    }
                                                    // RG1 (plan D6): `settled: true` when the host has
                                                    // settled the session or decided to; absent otherwise.
                                                    if let Some(jid) = job_id {
                                                        crate::api::reload_grace::apply_settled(
                                                            &mut response,
                                                            server.settled_sessions().reason_for(jid).is_some(),
                                                            server.job_work().is_closing(jid),
                                                        );
                                                    }

                                                    if let Some(msg_id) = json_msg.get("id") {
                                                        response["id"] = msg_id.clone();
                                                    }

                                                    if let Err(e) = ws_sender
                                                        .send(axum::extract::ws::Message::Text(
                                                            response.to_string(),
                                                        ))
                                                        .await
                                                    {
                                                        error!("Failed to send encrypted session_init_ack: {}", e);
                                                    }

                                                    // T5.3 / E.2, part 2 of 2: stage AFTER the
                                                    // ack (round-1 F3: the SDK rejects a
                                                    // session init after exactly 30s and an
                                                    // adapter fetch has no such budget, so
                                                    // blocking the ack timed the client out
                                                    // while the node went on to stage — and
                                                    // the client's retry then hit "already has
                                                    // an adapter", a loop that never
                                                    // converges). Ordering survives the move
                                                    // because this message loop is strictly
                                                    // sequential: no prompt is read until this
                                                    // returns.
                                                    if let (Some(lora), Some(sid)) =
                                                        (lora_request, adapter_key)
                                                    {
                                                        let deps = server
                                                            .training_deps
                                                            .read()
                                                            .await
                                                            .clone();
                                                        let staged = match tokio::time::timeout(
                                                            std::time::Duration::from_secs(ADAPTER_STAGE_BUDGET_SECS),
                                                            async {
                                                                // Round-2 F-F: unbounded, this parked the whole
                                                                // message loop — 64 shards x a 120s per-request
                                                                // timeout — during which the node answers no Pings
                                                                // and defers every cancel, because they are handled
                                                                // in this same loop.
                                                                match (deps, job_id) {
                                                                (Some(deps), Some(jid)) => {
                                                                    // E.2's base pin, against the
                                                                    // AUTHORITATIVE on-chain model
                                                                    // for this job. NOT the
                                                                    // client's own `modelName`
                                                                    // (round-1 F4): that is a
                                                                    // string the client writes
                                                                    // into its own payload, so as
                                                                    // a gate it proved nothing,
                                                                    // and being a NAME it could
                                                                    // never equal a bytes32 id, so
                                                                    // no honest serve-back session
                                                                    // could ever have passed.
                                                                    match deps.sessions.session_model(jid).await {
                                                                        Ok(model) => {
                                                                            deps.adapters
                                                                                .stage(
                                                                                    &deps.s5_base,
                                                                                    &deps.staging_root,
                                                                                    &sid,
                                                                                    &format!("0x{}", hex::encode(model)),
                                                                                    &deps.template.base_serving_model_id,
                                                                                    &lora,
                                                                                )
                                                                                .await
                                                                        }
                                                                        Err(e) => Err(
                                                                            crate::training::serve::ServeError::Chain(
                                                                                format!("session model read failed: {e}"),
                                                                            ),
                                                                        ),
                                                                    }
                                                                }
                                                                (None, _) => Err(
                                                                    crate::training::serve::ServeError::Validation(
                                                                        "serve-back unavailable: training is not enabled on this node"
                                                                            .to_string(),
                                                                    ),
                                                                ),
                                                                (_, None) => Err(
                                                                    crate::training::serve::ServeError::Validation(
                                                                        "serve-back needs a jobId: the session's model is read on-chain"
                                                                            .to_string(),
                                                                    ),
                                                                ),
                                                                }
                                                            },
                                                        )
                                                        .await
                                                        {
                                                            Ok(result) => result,
                                                            Err(_) => Err(crate::training::serve::ServeError::Budget(format!(
                                                                "adapter staging exceeded {ADAPTER_STAGE_BUDGET_SECS}s"
                                                            ))),
                                                        };
                                                        match staged {
                                                            Ok(staged) => {
                                                                // The positive staged line. `sid` is the
                                                                // MINTED registry key, and logging it is
                                                                // deliberate: isolation comes from the key
                                                                // never being accepted from the wire, not
                                                                // from secrecy, and it is the only stable
                                                                // handle that correlates this line with the
                                                                // eviction below.
                                                                info!(
                                                                    "🎯 Adapter STAGED for job {:?}: {} ({} bytes, {} shard(s), sha256 {}) key {}",
                                                                    job_id,
                                                                    staged.file,
                                                                    staged.bytes,
                                                                    staged.shards,
                                                                    staged.sha256,
                                                                    sid
                                                                );
                                                                staged_sid = Some(sid);
                                                            }
                                                            Err(error) => {
                                                                error!(
                                                                    "❌ Serve-back staging failed for session {}: {}",
                                                                    sid, error
                                                                );
                                                                // `code` + `message` is the
                                                                // shape the SDK reads (round-1
                                                                // F5: an `error` key threw the
                                                                // reason away). `session_adapter`
                                                                // stays Required, so every
                                                                // prompt on this session is
                                                                // refused rather than answered
                                                                // from the base model.
                                                                let failure = json!({
                                                                    "type": "error",
                                                                    "code": "LORA_STAGING_FAILED",
                                                                    // Round-4 F-R4-4: the Io class
                                                                    // embeds the staging PATH, which
                                                                    // contains the minted key and the
                                                                    // node's absolute root. Reachable
                                                                    // on ENOSPC, which is the expected
                                                                    // failure under exactly the disk
                                                                    // pressure the cap bounds. The full
                                                                    // error is in the log above.
                                                                    // WHITELIST, not blacklist
                                                                    // (round-5 F-R5-1). Round 4
                                                                    // blacklisted `Io` and left
                                                                    // `Transport` echoing a FOREIGN
                                                                    // error's Display — and reqwest
                                                                    // writes " for url ({url})", with
                                                                    // the RPC URL commonly holding an
                                                                    // API key. Only the classes whose
                                                                    // text is built purely from the
                                                                    // client's own claims are echoed;
                                                                    // the full error is logged above.
                                                                    // Machine-readable and never
                                                                    // suppressed (round-6 F-R6-3):
                                                                    // the whitelist collapsed four
                                                                    // distinct causes into one
                                                                    // sentence, so a customer whose
                                                                    // adapter was simply too large
                                                                    // to stage in the window was
                                                                    // told the same thing as one
                                                                    // hitting a node-side chain
                                                                    // outage.
                                                                    "reason": error.reason(),
                                                                    "message": match &error {
                                                                        // Built only from the
                                                                        // client's own claims, or a
                                                                        // compile-time constant.
                                                                        crate::training::serve::ServeError::Validation(detail)
                                                                        | crate::training::serve::ServeError::Integrity(detail)
                                                                        | crate::training::serve::ServeError::Budget(detail) => {
                                                                            format!("serve-back staging failed: {detail}")
                                                                        }
                                                                        crate::training::serve::ServeError::Transport(_) =>
                                                                            "serve-back staging failed: the node could not fetch the adapter"
                                                                                .to_string(),
                                                                        crate::training::serve::ServeError::Chain(_) =>
                                                                            "serve-back staging failed: the node could not read this session's model on-chain — try another host"
                                                                                .to_string(),
                                                                        crate::training::serve::ServeError::Io(_) =>
                                                                            "serve-back staging failed: the node could not write the adapter"
                                                                                .to_string(),
                                                                        crate::training::serve::ServeError::Cancelled(_) =>
                                                                            "serve-back staging failed: the session ended during staging"
                                                                                .to_string(),
                                                                    },
                                                                    // The REAL session id, not the minted
                                                                    // registry key (round-3 R3-2): every
                                                                    // other error frame in this file puts
                                                                    // the session id here, and the key is
                                                                    // deliberately never wire-visible.
                                                                    "session_id": session_id
                                                                        .clone()
                                                                        .unwrap_or_default(),
                                                                });
                                                                if ws_sender
                                                                    .send(axum::extract::ws::Message::Text(
                                                                        failure.to_string(),
                                                                    ))
                                                                    .await
                                                                    .is_err()
                                                                {
                                                                    break;
                                                                }
                                                            }
                                                        }
                                                    }
                                                }
                                                Err(e) => {
                                                    error!("Failed to decrypt session init: {}", e);
                                                    let mut error_msg = json!({
                                                        "type": "error",
                                                        "code": "DECRYPTION_FAILED",
                                                        "message": format!("Failed to decrypt session init payload: {}", e),
                                                        "session_id": attempted_sid.clone().unwrap_or_else(|| "unknown".to_string())
                                                    });

                                                    if let Some(msg_id) = json_msg.get("id") {
                                                        error_msg["id"] = msg_id.clone();
                                                    }

                                                    let _ = ws_sender
                                                        .send(axum::extract::ws::Message::Text(
                                                            error_msg.to_string(),
                                                        ))
                                                        .await;
                                                }
                                            }
                                        }
                                        _ => {
                                            let mut error_msg = json!({
                                                "type": "error",
                                                "code": "INVALID_HEX_ENCODING",
                                                "message": "Failed to decode hex fields in encrypted session init payload",
                                                "session_id": attempted_sid.clone().unwrap_or_else(|| "unknown".to_string())
                                            });

                                            if let Some(msg_id) = json_msg.get("id") {
                                                error_msg["id"] = msg_id.clone();
                                            }

                                            let _ = ws_sender
                                                .send(axum::extract::ws::Message::Text(
                                                    error_msg.to_string(),
                                                ))
                                                .await;
                                        }
                                    }
                                } else {
                                    let mut error_msg = json!({
                                        "type": "error",
                                        "code": "INVALID_PAYLOAD",
                                        "message": "Missing required fields in encrypted session init payload (ephPubHex, ciphertextHex, signatureHex, nonceHex, aadHex)",
                                        "session_id": attempted_sid.clone().unwrap_or_else(|| "unknown".to_string())
                                    });

                                    if let Some(msg_id) = json_msg.get("id") {
                                        error_msg["id"] = msg_id.clone();
                                    }

                                    let _ = ws_sender
                                        .send(axum::extract::ws::Message::Text(
                                            error_msg.to_string(),
                                        ))
                                        .await;
                                }
                            } else {
                                let mut error_msg = json!({
                                    "type": "error",
                                    "code": "MISSING_PAYLOAD",
                                    "message": "encrypted_session_init must include payload object",
                                    "session_id": attempted_sid.clone().unwrap_or_else(|| "unknown".to_string())
                                });

                                if let Some(msg_id) = json_msg.get("id") {
                                    error_msg["id"] = msg_id.clone();
                                }

                                let _ = ws_sender
                                    .send(axum::extract::ws::Message::Text(error_msg.to_string()))
                                    .await;
                            }
                        } else {
                            // No private key - node operates in plaintext-only mode
                            warn!("⚠️ Encrypted session init requested but node private key not configured");
                            warn!(
                                "   Set HOST_PRIVATE_KEY environment variable to enable encryption"
                            );

                            // Send error response directing client to use plaintext
                            let mut response = json!({
                                "type": "error",
                                "code": "ENCRYPTION_NOT_SUPPORTED",
                                "message": "Node does not have encryption key configured. Please use plaintext session_init or configure HOST_PRIVATE_KEY.",
                                "session_id": attempted_sid.clone().unwrap_or_else(|| "unknown".to_string())
                            });

                            if let Some(msg_id) = json_msg.get("id") {
                                response["id"] = msg_id.clone();
                            }

                            if let Err(e) = ws_sender
                                .send(axum::extract::ws::Message::Text(response.to_string()))
                                .await
                            {
                                error!(
                                    "Failed to send encrypted_session_init error response: {}",
                                    e
                                );
                            }
                        }
                    }

                    // Handle encrypted messages
                    if json_msg["type"] == "encrypted_message" {
                        // Extract session_id
                        let current_session_id = json_msg["session_id"]
                            .as_str()
                            .or_else(|| json_msg["sessionId"].as_str())
                            .map(String::from)
                            .or(session_id.clone());

                        if let Some(sid) = &current_session_id {
                            // SI1 (SI-D3): the frame's label picks THIS connection's own
                            // scope of that label, the same lookup that finds its key. A
                            // label this connection has no scope for is answered as one
                            // it has no key for.
                            let frame_scope: Option<crate::api::session_scope::SessionScope> =
                                scopes.get(sid).cloned();
                            let frame_key: Option<crate::api::session_scope::StateKey> =
                                frame_scope.as_ref().map(|s| s.key.clone());
                            // SI1 (SI-D1, scoped check N1): the job this frame is gated,
                            // billed and tracked under: the connection's, else its own
                            // scope's, NEVER the label.
                            let frame_job = crate::api::session_scope::encrypted_frame_job(
                                job_id,
                                frame_scope.as_ref(),
                            );
                            // Try to retrieve session key from store
                            let session_key_result = match frame_scope {
                                Some(_) => {
                                    server
                                        .session_key_store
                                        .get_key_for(connection_keys.conn_id(), sid)
                                        .await
                                }
                                None => None,
                            };

                            if let Some(session_key) = session_key_result {
                                // Parse encrypted payload
                                if let Some(payload_obj) = json_msg.get("payload") {
                                    let ciphertext_hex = payload_obj["ciphertextHex"].as_str();
                                    let nonce_hex = payload_obj["nonceHex"].as_str();
                                    let aad_hex = payload_obj["aadHex"].as_str();

                                    if let (Some(ct_hex), Some(n_hex), Some(a_hex)) =
                                        (ciphertext_hex, nonce_hex, aad_hex)
                                    {
                                        // Strip "0x" prefix if present
                                        let ct_hex = ct_hex.strip_prefix("0x").unwrap_or(ct_hex);
                                        let n_hex = n_hex.strip_prefix("0x").unwrap_or(n_hex);
                                        let a_hex = a_hex.strip_prefix("0x").unwrap_or(a_hex);

                                        // Decode hex fields
                                        match (
                                            hex::decode(ct_hex),
                                            hex::decode(n_hex),
                                            hex::decode(a_hex),
                                        ) {
                                            (Ok(ciphertext), Ok(nonce_bytes), Ok(aad_bytes)) => {
                                                // Validate nonce size
                                                if nonce_bytes.len() != 24 {
                                                    let mut error_msg = json!({
                                                        "type": "error",
                                                        "code": "INVALID_NONCE_SIZE",
                                                        "message": format!(
                                                            "Invalid nonce size: expected 24 bytes, got {}",
                                                            nonce_bytes.len()
                                                        )
                                                    });

                                                    if let Some(msg_id) = json_msg.get("id") {
                                                        error_msg["id"] = msg_id.clone();
                                                    }

                                                    let _ = ws_sender
                                                        .send(axum::extract::ws::Message::Text(
                                                            error_msg.to_string(),
                                                        ))
                                                        .await;
                                                    continue;
                                                }

                                                // Convert nonce to array
                                                let mut nonce = [0u8; 24];
                                                nonce.copy_from_slice(&nonce_bytes);

                                                // Decrypt message
                                                match crate::crypto::decrypt_with_aead(
                                                    &ciphertext,
                                                    &nonce,
                                                    &aad_bytes,
                                                    &session_key,
                                                ) {
                                                    Ok(plaintext_bytes) => {
                                                        // Convert plaintext to string
                                                        match String::from_utf8(plaintext_bytes) {
                                                            Ok(plaintext_str) => {
                                                                info!(
                                                                    "✅ Decrypted message ({} chars)",
                                                                    plaintext_str.len()
                                                                );

                                                                // Try to parse decrypted content as JSON (SDK v6.2+)
                                                                // Falls back to treating it as plain prompt string
                                                                let decrypted_json: serde_json::Value =
                                                                    serde_json::from_str(&plaintext_str)
                                                                        .unwrap_or_else(|_| {
                                                                            // If not JSON, treat as plain prompt
                                                                            json!({"prompt": plaintext_str})
                                                                        });

                                                                // SCI-C D15: anything but a transcode makes this job
                                                                // ineligible for the transcode grace completion.
                                                                let frame_action = decrypted_json
                                                                    .get("action")
                                                                    .and_then(|v| v.as_str());
                                                                // 8.63.0: new work on a session the node has
                                                                // settled. The result fetch and cancels pass.
                                                                // The job is the core's (`request_job`): the
                                                                // connection's, else the frame's session id.
                                                                // CT1 D9: work run inline here is counted as a
                                                                // turn in flight in the same step as that test,
                                                                // and the guard lives to the end of this message
                                                                // (declared here, outside the gate's block), so
                                                                // a completion decided meanwhile waits for it.
                                                                let mut _turn_in_flight: Option<crate::api::session_settled::TurnInFlight> = None;
                                                                if let Some(jid) = frame_job {
                                                                    // Cancels may name themselves by `type`.
                                                                    let named = frame_action
                                                                        .or_else(|| {
                                                                            decrypted_json
                                                                                .get("type")
                                                                                .and_then(|v| {
                                                                                    v.as_str()
                                                                                })
                                                                        });
                                                                    let refusable = crate::api::session_settled::refused_when_settled(
                                                                        "encrypted_message",
                                                                        named,
                                                                    );
                                                                    // CT1 D9: whether this frame is a turn is read from its
                                                                    // `action` alone: a frame with no action runs as a chat
                                                                    // turn below, whatever its `type` says.
                                                                    let refused = if crate::api::session_settled::encrypted_action_is_turn(frame_action) {
                                                                        match settled.enter_turn(jid) {
                                                                            Ok(turn) => {
                                                                                _turn_in_flight = Some(turn);
                                                                                false
                                                                            }
                                                                            Err(_) => refusable,
                                                                        }
                                                                    } else {
                                                                        // A training run or an LTX clip (its own latch owns its
                                                                        // completion), or a frame that starts no work.
                                                                        refusable && settled.reason_for(jid).is_some()
                                                                    };
                                                                    if refused
                                                                    {
                                                                        send_session_settled_refusal(
                                                                            &mut ws_sender,
                                                                            current_session_id.as_deref(),
                                                                            json_msg.get("id"),
                                                                            decrypted_json.get("requestId").or_else(|| json_msg.get("requestId")),
                                                                            jid,
                                                                            frame_action.is_none(),
                                                                        )
                                                                        .await;
                                                                        continue;
                                                                    }
                                                                    // RG1 (plan D1): what this frame says about
                                                                    // its own job: a chat, other work, nothing.
                                                                    server.job_work().note_frame(
                                                                        jid,
                                                                        crate::api::job_work::frame_mark(
                                                                            frame_action,
                                                                            decrypted_json.get("type").and_then(|v| v.as_str()),
                                                                            _turn_in_flight.is_some(),
                                                                        ),
                                                                    );
                                                                }
                                                                if let Some(j) = job_id {
                                                                    if frame_action
                                                                        != Some("transcode")
                                                                        && frame_action
                                                                            != Some(
                                                                                "transcode_result",
                                                                            )
                                                                    {
                                                                        server
                                                                            .job_work()
                                                                            .note_other_work(j);
                                                                    }
                                                                }
                                                                // SCI-C D19(e): any frame but a fetch is work; a
                                                                // connection that was fetch-only carries its job again.
                                                                if frame_action
                                                                    != Some("transcode_result")
                                                                {
                                                                    did_work = true;
                                                                    if fetch_only {
                                                                        fetch_only = false;
                                                                        register_connection_job(
                                                                            &server,
                                                                            &mut connection_job,
                                                                            job_id,
                                                                        );
                                                                    }
                                                                }

                                                                // FT1 D7 vault-host billing rule: on a host serving vault
                                                                // money, a billed or GPU-bearing frame needs a gate-passed
                                                                // session on THIS connection. Anchored here, before every
                                                                // action dispatch and the prompt branch (VLM vision and the
                                                                // auto-image route included). The inference cores derive a
                                                                // job from the message's session id when the request has
                                                                // none, so a job-less connection could bill a wire-named
                                                                // job. Crypto-native hosts: skipped, byte-identical.
                                                                if server.serves_vault_money()
                                                                    && job_id.is_none()
                                                                {
                                                                    error!("🚫 SESSION_AUTH_DENIED (encrypted frame): no authorised session on this connection");
                                                                    // An `action` frame owns no stream promise, so it
                                                                    // gets no stream_end (round-4 F-R4-1).
                                                                    send_session_auth_denied(
                                                                        &mut ws_sender,
                                                                        current_session_id
                                                                            .as_deref(),
                                                                        json_msg.get("id"),
                                                                        decrypted_json
                                                                            .get("action")
                                                                            .is_none(),
                                                                    )
                                                                    .await;
                                                                    continue;
                                                                }

                                                                // DX1 (plan D2): a turn the deposit cannot pay is refused
                                                                // before any work. After the settled gate and the vault-host
                                                                // check, for the frames that run as a chat turn here (no
                                                                // action, or one the loop does not route). NOT for
                                                                // `image_generation`: its handler checks once, in a shape
                                                                // today's SDK can show. Leaving the iteration drops the
                                                                // turn guard, as the settled refusal does.
                                                                if crate::api::session_settled::encrypted_action_is_turn(frame_action)
                                                                    && frame_action != Some("image_generation")
                                                                {
                                                                    if let Some(jid) = frame_job {
                                                                        if let Some(refusal) = deposit_gate_refusal(&server, jid).await {
                                                                            send_deposit_refusal(
                                                                                &mut ws_sender,
                                                                                current_session_id.as_deref(),
                                                                                json_msg.get("id"),
                                                                                decrypted_json.get("requestId").or_else(|| json_msg.get("requestId")),
                                                                                jid,
                                                                                refusal,
                                                                                frame_action,
                                                                            )
                                                                            .await;
                                                                            continue;
                                                                        }
                                                                    }
                                                                }

                                                                // Log decrypted JSON keys for debugging (v8.15.3+)
                                                                if let Some(obj) =
                                                                    decrypted_json.as_object()
                                                                {
                                                                    let keys: Vec<&String> =
                                                                        obj.keys().collect();
                                                                    info!(
                                                                        "Decrypted JSON keys: {:?}",
                                                                        keys
                                                                    );
                                                                    if let Some(images_val) =
                                                                        obj.get("images")
                                                                    {
                                                                        info!("images field type: {}, is_array={}, is_null={}",
                                                                            match images_val {
                                                                                serde_json::Value::Array(a) => format!("array(len={})", a.len()),
                                                                                serde_json::Value::String(_) => "string".to_string(),
                                                                                serde_json::Value::Null => "null".to_string(),
                                                                                serde_json::Value::Object(_) => "object".to_string(),
                                                                                _ => format!("{:?}", images_val),
                                                                            },
                                                                            images_val.is_array(),
                                                                            images_val.is_null()
                                                                        );
                                                                    } else {
                                                                        info!("No 'images' field in decrypted JSON");
                                                                    }
                                                                }

                                                                // SCI-C D19(e): fetch a stored transcode result. Before
                                                                // every accept and billing path: it reads the store only.
                                                                if frame_action
                                                                    == Some("transcode_result")
                                                                {
                                                                    let response = crate::api::websocket::handlers::transcode_result::handle_transcode_result(
                                                                        &server,
                                                                        &decrypted_json,
                                                                        &session_key,
                                                                        current_session_id.as_deref().unwrap_or("unknown"),
                                                                        job_id,
                                                                        init_signer.as_deref(),
                                                                        json_msg.get("id"),
                                                                    );
                                                                    if job_id.is_some()
                                                                        && !did_work
                                                                        && !fetch_only
                                                                    {
                                                                        fetch_only = true;
                                                                        register_connection_job(
                                                                            &server,
                                                                            &mut connection_job,
                                                                            None,
                                                                        );
                                                                    }
                                                                    let _ = ws_sender
                                                                        .send(axum::extract::ws::Message::Text(
                                                                            response.to_string(),
                                                                        ))
                                                                        .await;
                                                                    continue;
                                                                }

                                                                // Image generation routing (v8.16.0+)
                                                                if decrypted_json
                                                                    .get("action")
                                                                    .and_then(|v| v.as_str())
                                                                    == Some("image_generation")
                                                                {
                                                                    info!("Routing encrypted message to image generation handler");
                                                                    let response_msg = crate::api::websocket::handlers::image_generation::handle_encrypted_image_generation(
                                                                        &server,
                                                                        &decrypted_json,
                                                                        &session_key,
                                                                        current_session_id.as_deref().unwrap_or("unknown"),
                                                                        frame_key.as_ref().filter(|k| k.is_signer()),
                                                                        job_id,
                                                                        json_msg.get("id"),
                                                                    ).await;
                                                                    let _ = ws_sender.send(axum::extract::ws::Message::Text(response_msg.to_string())).await;
                                                                    continue;
                                                                }

                                                                // Transcoding routing (v8.25.0+)
                                                                if decrypted_json
                                                                    .get("action")
                                                                    .and_then(|v| v.as_str())
                                                                    == Some("transcode")
                                                                {
                                                                    info!("Routing encrypted message to transcode handler");
                                                                    let (ack, progress_task) = crate::api::websocket::handlers::transcode::handle_encrypted_transcode_for(
                                                                        &server,
                                                                        &decrypted_json,
                                                                        &session_key,
                                                                        current_session_id.as_deref().unwrap_or("unknown"),
                                                                        job_id,
                                                                        init_signer.clone(),
                                                                        json_msg.get("id"),
                                                                    ).await;
                                                                    // SCI-C D16: bounded, so a client that stops reading cannot hold the
                                                                    // accepted unit of work before its task is even spawned (D19: the run
                                                                    // is spawned and carries on regardless).
                                                                    if crate::api::websocket::handlers::ltx::send_ws_frame_bounded(
                                                                        &mut ws_sender,
                                                                        axum::extract::ws::Message::Text(ack.to_string()),
                                                                        crate::api::websocket::handlers::ltx::ltx_ws_write_timeout(),
                                                                    ).await.client_is_gone() {
                                                                        liveness.mark_dead();
                                                                    }

                                                                    // If a progress task was returned, spawn it and stream progress
                                                                    if let Some(task) =
                                                                        progress_task
                                                                    {
                                                                        let (progress_tx, mut progress_rx) = tokio::sync::mpsc::channel::<serde_json::Value>(32);
                                                                        let tc = server
                                                                            .get_transcoder_client()
                                                                            .await
                                                                            .unwrap();
                                                                        let cancel_task_id =
                                                                            task.task_id.clone();
                                                                        // D19(a)(i): the task owns the sidecar cancel.
                                                                        let cancel_token =
                                                                            task.cancel.clone();
                                                                        let server_arc =
                                                                            server.clone();
                                                                        // Clone formats from decrypted_json for the background task
                                                                        let formats: Vec<crate::transcoder::VideoFormat> = decrypted_json.get("mediaFormats")
                                                                            .and_then(|v| serde_json::from_value(v.clone()).ok())
                                                                            .unwrap_or_default();
                                                                        let is_encrypted_flag =
                                                                            decrypted_json
                                                                                .get("isEncrypted")
                                                                                .and_then(|v| {
                                                                                    v.as_bool()
                                                                                })
                                                                                .unwrap_or(true);

                                                                        task.spawn(
                                                                            tc,
                                                                            session_key,
                                                                            current_session_id
                                                                                .clone()
                                                                                .unwrap_or_default(
                                                                                ),
                                                                            job_id,
                                                                            server_arc,
                                                                            progress_tx,
                                                                            formats,
                                                                            is_encrypted_flag,
                                                                        );
                                                                        // A client already gone gets no relay; the run carries on.
                                                                        if liveness.is_dead() {
                                                                            continue;
                                                                        }

                                                                        // Drain progress messages until task completes. SCI-C D16:
                                                                        // bounded writes and the connection's liveness rule; a client
                                                                        // that goes away ends only this relay, never the run (D19).
                                                                        let relay_write_timeout = crate::api::websocket::handlers::ltx::ltx_ws_write_timeout();
                                                                        liveness.touch();
                                                                        loop {
                                                                            tokio::select! {
                                                                                biased;
                                                                                msg = progress_rx.recv() => match msg {
                                                                                    Some(msg) => {
                                                                                        let outcome = crate::api::websocket::handlers::ltx::send_ws_frame_bounded(
                                                                                            &mut ws_sender,
                                                                                            axum::extract::ws::Message::Text(msg.to_string()),
                                                                                            relay_write_timeout,
                                                                                        ).await;
                                                                                        if outcome.client_is_gone() {
                                                                                            info!("[SCI-C] transcode {} relay write {:?}; client gone, the run carries on", cancel_task_id, outcome);
                                                                                            liveness.mark_dead();
                                                                                            break;
                                                                                        }
                                                                                        liveness.note_write();
                                                                                    }
                                                                                    // The task ended (SCI-C D16(c)): back to the main loop, which
                                                                                    // handles every other frame again.
                                                                                    None => break,
                                                                                },
                                                                                ws_msg = ws_receiver.next() => {
                                                                                    if ws_msg.is_some() {
                                                                                        liveness.touch();
                                                                                    }
                                                                                    match ws_msg {
                                                                                        Some(Ok(axum::extract::ws::Message::Text(txt))) => {
                                                                                            // Check for cancel
                                                                                            if let Ok(cancel_json) = serde_json::from_str::<serde_json::Value>(&txt) {
                                                                                                if cancel_json.get("type").and_then(|v| v.as_str()) == Some("transcode_cancel") {
                                                                                                    info!("Transcode cancel received for task {}", cancel_task_id);
                                                                                                    cancel_token.cancel();
                                                                                                    break;
                                                                                                }
                                                                                            }
                                                                                        }
                                                                                        Some(Ok(axum::extract::ws::Message::Close(_))) | Some(Err(_)) | None => {
                                                                                            liveness.mark_dead();
                                                                                            break;
                                                                                        }
                                                                                        _ => {}
                                                                                    }
                                                                                }
                                                                                _ = tokio::time::sleep_until(liveness.deadline()) => {
                                                                                    if !liveness.on_deadline(&mut ws_sender).await {
                                                                                        break;
                                                                                    }
                                                                                }
                                                                                else => break,
                                                                            }
                                                                        }
                                                                    }
                                                                    continue;
                                                                }

                                                                // LTX 2.3 generation routing
                                                                if decrypted_json
                                                                    .get("action")
                                                                    .and_then(|v| v.as_str())
                                                                    == Some("ltx_generate")
                                                                {
                                                                    info!("Routing encrypted message to ltx_generate handler");
                                                                    let (ack, gen_task) = crate::api::websocket::handlers::ltx::handle_encrypted_ltx_generate_from(
                                                                        &server,
                                                                        &decrypted_json,
                                                                        &session_key,
                                                                        current_session_id.as_deref().unwrap_or("unknown"),
                                                                        job_id,
                                                                        json_msg.get("id"),
                                                                        init_signer.as_deref(),
                                                                    ).await;
                                                                    // OQ-L24 (accept path). This write happens AFTER the handler
                                                                    // has taken the VRAM permit and marked the proof pending, but
                                                                    // BEFORE the task is spawned — so if it parks on a wedged
                                                                    // client there is no task in existence to release either. The
                                                                    // permit would be leaked with no owner (MAX_CONCURRENT_
                                                                    // GENERATIONS defaults to 1, so that disables LTX on the node
                                                                    // until restart) and the pending would never resolve. Bound it,
                                                                    // and on a gone client honour LtxGenerateTask's documented
                                                                    // drop-without-spawn contract before leaving the loop.
                                                                    let ack_timeout = crate::api::websocket::handlers::ltx::ltx_ws_write_timeout();
                                                                    let ack_outcome = crate::api::websocket::handlers::ltx::send_ws_frame_bounded(
                                                                        &mut ws_sender,
                                                                        axum::extract::ws::Message::Text(ack.to_string()),
                                                                        ack_timeout,
                                                                    ).await;
                                                                    if ack_outcome.client_is_gone()
                                                                    {
                                                                        if let Some(t) = gen_task {
                                                                            if t.pending_marked {
                                                                                if let Some(jid) =
                                                                                    t.job_id
                                                                                {
                                                                                    server.ltx_tracker().mark_proof_forfeited(jid).await;
                                                                                }
                                                                            }
                                                                            drop(t);
                                                                            // releases the VRAM permit
                                                                        }
                                                                        warn!(
                                                                            "LTX ack write {:?} (bound {}s) — client cannot receive; \
                                                                             forfeited the pending proof and released the slot",
                                                                            ack_outcome,
                                                                            ack_timeout.as_secs()
                                                                        );
                                                                        break; // treat as disconnected: run the settlement path
                                                                    }

                                                                    if let Some(task) = gen_task {
                                                                        let (progress_tx, mut progress_rx) = tokio::sync::mpsc::channel::<serde_json::Value>(32);
                                                                        // Graceful re-fetch (never None in practice; client is set once
                                                                        // at startup). If it vanished, give the client a terminal error
                                                                        // rather than silence (it already got the "processing" ack).
                                                                        // VFX Passes D3: route by the verified template's family, so spawn
                                                                        // and cancel (`cancel_lc` below) always use the same client.
                                                                        let Some(lc) = server
                                                                            .client_for(&task)
                                                                            .await
                                                                        else {
                                                                            // The task dies unspawned: resolve the pending the
                                                                            // handler marked at accept, or a disconnect would
                                                                            // defer completion to a task that never runs.
                                                                            if task.pending_marked {
                                                                                if let Some(jid) =
                                                                                    task.job_id
                                                                                {
                                                                                    server.ltx_tracker().mark_proof_forfeited(jid).await;
                                                                                }
                                                                            }
                                                                            let err = crate::api::websocket::handlers::ltx::build_ltx_error(
                                                                                "SIDECAR_UNAVAILABLE",
                                                                                "LTX sidecar became unavailable",
                                                                                &session_key,
                                                                                current_session_id.as_deref().unwrap_or("unknown"),
                                                                                decrypted_json.get("requestId").and_then(|v| v.as_str()),
                                                                                json_msg.get("id"),
                                                                            );
                                                                            // Bounded for the same reason: `task` still holds the
                                                                            // permit until the `continue` drops it.
                                                                            let _ = crate::api::websocket::handlers::ltx::send_ws_frame_bounded(
                                                                                &mut ws_sender,
                                                                                axum::extract::ws::Message::Text(err.to_string()),
                                                                                crate::api::websocket::handlers::ltx::ltx_ws_write_timeout(),
                                                                            ).await;
                                                                            continue;
                                                                        };
                                                                        let cancel_lc = lc.clone();
                                                                        let server_arc =
                                                                            server.clone();
                                                                        task.spawn(
                                                                            lc,
                                                                            session_key,
                                                                            current_session_id
                                                                                .clone()
                                                                                .unwrap_or_else(|| "unknown".to_string()),
                                                                            server_arc,
                                                                            progress_tx,
                                                                        );

                                                                        // Drain progress until the generation task completes.
                                                                        // Breaking this loop drops progress_rx, which is what the
                                                                        // spawn's disconnect gates detect — so a failed WS write and
                                                                        // a read error must BREAK (not be swallowed), or the spawn
                                                                        // would bill a clip whose ltx_complete provably cannot land.
                                                                        //
                                                                        // OQ-L24: the write is BOUNDED. Unbounded, a client that holds
                                                                        // the socket open but stops reading TCP parks this write for
                                                                        // ever; this loop stops draining; the 32-slot channel fills;
                                                                        // and every send inside the generation core then parks too, so
                                                                        // the core never returns, the permit is never released and the
                                                                        // single-exit cleanup never forfeits — stranding the session's
                                                                        // escrow until the USER pays a triggerSessionTimeout reclaim.
                                                                        let ltx_write_timeout = crate::api::websocket::handlers::ltx::ltx_ws_write_timeout();
                                                                        liveness.touch();
                                                                        loop {
                                                                            tokio::select! {
                                                                                biased;
                                                                                msg = progress_rx.recv() => {
                                                                                    match msg {
                                                                                        Some(m) => {
                                                                                            let outcome = crate::api::websocket::handlers::ltx::send_ws_frame_bounded(
                                                                                                &mut ws_sender,
                                                                                                axum::extract::ws::Message::Text(m.to_string()),
                                                                                                ltx_write_timeout,
                                                                                            ).await;
                                                                                            if outcome.client_is_gone() {
                                                                                                info!(
                                                                                                    "LTX progress write {:?} (bound {}s) — client gone, dropping progress channel",
                                                                                                    outcome,
                                                                                                    ltx_write_timeout.as_secs()
                                                                                                );
                                                                                                liveness.mark_dead();
                                                                                                break;
                                                                                            }
                                                                                            liveness.note_write();
                                                                                        }
                                                                                        None => break, // task finished (sender dropped)
                                                                                    }
                                                                                }
                                                                                ws_msg = ws_receiver.next() => {
                                                                                    if ws_msg.is_some() {
                                                                                        liveness.touch();
                                                                                    }
                                                                                    match ws_msg {
                                                                                        Some(Ok(axum::extract::ws::Message::Text(txt))) => {
                                                                                            if let Ok(cancel_json) = serde_json::from_str::<serde_json::Value>(&txt) {
                                                                                                if cancel_json.get("type").and_then(|v| v.as_str()) == Some("ltx_cancel") {
                                                                                                    info!("LTX cancel received");
                                                                                                    let _ = cancel_lc.interrupt().await;
                                                                                                    break;
                                                                                                }
                                                                                            }
                                                                                        }
                                                                                        Some(Ok(axum::extract::ws::Message::Close(_))) | Some(Err(_)) | None => {
                                                                                            liveness.mark_dead();
                                                                                            break;
                                                                                        }
                                                                                        _ => {}
                                                                                    }
                                                                                }
                                                                                // SCI-C D16: the connection's liveness rule.
                                                                                _ = tokio::time::sleep_until(liveness.deadline()) => {
                                                                                    if !liveness.on_deadline(&mut ws_sender).await {
                                                                                        break;
                                                                                    }
                                                                                }
                                                                                else => break,
                                                                            }
                                                                        }
                                                                    }
                                                                    continue;
                                                                }

                                                                if decrypted_json
                                                                    .get("action")
                                                                    .and_then(|v| v.as_str())
                                                                    == Some("train")
                                                                {
                                                                    info!("Routing encrypted message to train handler");
                                                                    let train_now_secs =
                                                                        std::time::SystemTime::now(
                                                                        )
                                                                        .duration_since(
                                                                            std::time::UNIX_EPOCH,
                                                                        )
                                                                        .map(|d| d.as_secs())
                                                                        .unwrap_or_default();
                                                                    let train_deps = server
                                                                        .get_training_deps()
                                                                        .await;
                                                                    let allow_list_version =
                                                                        train_deps
                                                                            .as_ref()
                                                                            .map(|d| {
                                                                                d.allow_list_version
                                                                            })
                                                                            .unwrap_or_default();
                                                                    let (train_ack, train_task) =
                                                                        crate::api::websocket::handlers::training::handle_encrypted_train_for_client(
                                                                            train_deps.clone(),
                                                                            server.ltx_semaphore(),
                                                                            allow_list_version,
                                                                            &decrypted_json,
                                                                            &session_key,
                                                                            current_session_id.as_deref().unwrap_or("unknown"),
                                                                            job_id,
                                                                            json_msg.get("id"),
                                                                            train_now_secs,
                                                                            vault_client,
                                                                        )
                                                                        .await;
                                                                    let train_timeout =
                                                                        crate::api::websocket::handlers::training::train_ws_write_timeout();
                                                                    let ack_outcome = crate::api::websocket::handlers::ltx::send_ws_frame_bounded(
                                                                        &mut ws_sender,
                                                                        axum::extract::ws::Message::Text(train_ack.to_string()),
                                                                        train_timeout,
                                                                    )
                                                                    .await;
                                                                    if ack_outcome.client_is_gone()
                                                                    {
                                                                        // The T4 drop-without-spawn rule (OQ-L24 shape): an accepted
                                                                        // task whose ack never reached the client must not strand the
                                                                        // session TrainActive — consume + settle (capacity class, no
                                                                        // cooldown); the permit frees with the task drop.
                                                                        if let (
                                                                            Some(task),
                                                                            Some(deps),
                                                                        ) = (
                                                                            train_task,
                                                                            train_deps.as_ref(),
                                                                        ) {
                                                                            crate::training::core::terminal_reject_effects(
                                                                                deps,
                                                                                task.job_id,
                                                                                &task.accepted.snapshot,
                                                                                train_now_secs,
                                                                                false,
                                                                            )
                                                                            .await;
                                                                        }
                                                                        break;
                                                                    }
                                                                    if let (
                                                                        Some(task),
                                                                        Some(deps),
                                                                    ) = (train_task, train_deps)
                                                                    {
                                                                        let (train_frame_tx, mut train_frame_rx) =
                                                                            tokio::sync::mpsc::channel::<serde_json::Value>(64);
                                                                        let train_cancel =
                                                                            std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
                                                                        let train_request_id =
                                                                            decrypted_json
                                                                                .get("requestId")
                                                                                .and_then(|v| {
                                                                                    v.as_str()
                                                                                })
                                                                                .map(
                                                                                    str::to_string,
                                                                                );
                                                                        let exec_session_id = current_session_id
                                                                            .clone()
                                                                            .unwrap_or_else(|| "unknown".to_string());
                                                                        let exec = tokio::spawn(task.execute(
                                                                            deps,
                                                                            session_key,
                                                                            exec_session_id,
                                                                            train_request_id,
                                                                            train_frame_tx,
                                                                            train_cancel.clone(),
                                                                            std::time::Duration::from_secs(55) /* strictly inside the 60 s rule */,
                                                                            std::time::Duration::from_secs(120),
                                                                            train_now_secs,
                                                                        ));
                                                                        let mut client_gone = false;
                                                                        liveness.touch();
                                                                        loop {
                                                                            tokio::select! {
                                                                                biased;
                                                                                frame = train_frame_rx.recv() => match frame {
                                                                                    Some(frame) => {
                                                                                        if client_gone {
                                                                                            // Dead socket: DISCARD frames — the run keeps settling,
                                                                                            // but each write must not burn the 900 s bound.
                                                                                            continue;
                                                                                        }
                                                                                        let outcome = crate::api::websocket::handlers::ltx::send_ws_frame_bounded(
                                                                                            &mut ws_sender,
                                                                                            axum::extract::ws::Message::Text(frame.to_string()),
                                                                                            train_timeout,
                                                                                        )
                                                                                        .await;
                                                                                        if outcome.client_is_gone() {
                                                                                            // Wedged/dead client: abort at the next slice
                                                                                            // boundary; execute still settles + completes.
                                                                                            train_cancel.store(true, std::sync::atomic::Ordering::SeqCst);
                                                                                            client_gone = true;
                                                                                            liveness.mark_dead();
                                                                                        } else {
                                                                                            liveness.note_write();
                                                                                        }
                                                                                    }
                                                                                    None => break, // execute finished
                                                                                },
                                                                                inbound = ws_receiver.next(), if !client_gone => match inbound {
                                                                                    Some(Ok(axum::extract::ws::Message::Text(text))) => {
                                                                                        liveness.touch();
                                                                                        if let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) {
                                                                                            let mut is_cancel = value.get("type").and_then(|t| t.as_str()) == Some("train_cancel")
                                                                                                || value.get("action").and_then(|a| a.as_str()) == Some("train_cancel");
                                                                                            // The SPEC'd cancel arrives INSIDE an encrypted_message
                                                                                            // (T4 converge round: the plaintext-only match made the
                                                                                            // SDK's cancel inoperative — an unstoppable bill).
                                                                                            if !is_cancel && value.get("type").and_then(|t| t.as_str()) == Some("encrypted_message") {
                                                                                                if let Some(payload) = value.get("payload") {
                                                                                                    let hex_field = |k: &str| payload.get(k).and_then(|v| v.as_str()).map(|s| s.trim_start_matches("0x").to_string());
                                                                                                    if let (Some(ct), Some(nonce), Some(aad)) = (hex_field("ciphertextHex"), hex_field("nonceHex"), hex_field("aadHex")) {
                                                                                                        if let (Ok(ct), Ok(nonce), Ok(aad)) = (hex::decode(ct), hex::decode(nonce), hex::decode(aad)) {
                                                                                                            if let Ok(plain) = crate::crypto::decrypt_with_aead(&ct, &nonce, &aad, &session_key) {
                                                                                                                if let Ok(inner) = serde_json::from_slice::<serde_json::Value>(&plain) {
                                                                                                                    is_cancel = inner.get("action").and_then(|a| a.as_str()) == Some("train_cancel");
                                                                                                                }
                                                                                                            }
                                                                                                        }
                                                                                                    }
                                                                                                }
                                                                                            }
                                                                                            if is_cancel {
                                                                                                info!("train_cancel received; aborting at the next slice boundary");
                                                                                                train_cancel.store(true, std::sync::atomic::Ordering::SeqCst);
                                                                                            }
                                                                                        }
                                                                                    }
                                                                                    Some(Ok(_)) => liveness.touch(),
                                                                                    _ => {
                                                                                        liveness.mark_dead();
                                                                                        // Disconnect: cancel; keep DRAINING (the run settles its
                                                                                        // completed slices) — but stop polling the dead receiver
                                                                                        // (converge round: the select spun hot to run end).
                                                                                        train_cancel.store(true, std::sync::atomic::Ordering::SeqCst);
                                                                                        client_gone = true;
                                                                                    }
                                                                                },
                                                                                // SCI-C D16: a half-open socket is a disconnect.
                                                                                _ = tokio::time::sleep_until(liveness.deadline()), if !client_gone => {
                                                                                    if !liveness.on_deadline(&mut ws_sender).await {
                                                                                        train_cancel.store(true, std::sync::atomic::Ordering::SeqCst);
                                                                                        client_gone = true;
                                                                                    }
                                                                                }
                                                                            }
                                                                        }
                                                                        if let Err(join_error) =
                                                                            exec.await
                                                                        {
                                                                            tracing::error!("training task died abnormally: {join_error}");
                                                                        }
                                                                        if client_gone {
                                                                            break;
                                                                        }
                                                                    }
                                                                    continue;
                                                                }

                                                                // Extract prompt from decrypted JSON or use entire string
                                                                let plaintext_prompt =
                                                                    decrypted_json
                                                                        .get("prompt")
                                                                        .and_then(|v| v.as_str())
                                                                        .unwrap_or(&plaintext_str)
                                                                        .to_string();

                                                                // Refuse BEFORE the vision sidecar
                                                                // and its on-chain token tracking
                                                                // (round-3 R3-3).
                                                                if let Some(reason) = server
                                                                    .serve_back_refusal(
                                                                        &session_adapter,
                                                                    )
                                                                    .await
                                                                {
                                                                    // Round-4 F-R4-1: correlate with
                                                                    // the request id AND close the
                                                                    // stream. The path this gate
                                                                    // displaced did both, and without
                                                                    // them the SDK's pending promise
                                                                    // for this id never settles — the
                                                                    // customer sees a hang instead of
                                                                    // "your adapter is not staged".
                                                                    let mut frame = json!({
                                                                        "type": "error",
                                                                        "code": "LORA_NOT_STAGED",
                                                                        "message": reason,
                                                                        "session_id": current_session_id,
                                                                    });
                                                                    let mut ended = json!({
                                                                        "type": "stream_end",
                                                                        "reason": "error",
                                                                        "tokens_used": 0,
                                                                    });
                                                                    if let Some(msg_id) =
                                                                        json_msg.get("id")
                                                                    {
                                                                        frame["id"] =
                                                                            msg_id.clone();
                                                                        ended["id"] =
                                                                            msg_id.clone();
                                                                    }
                                                                    if ws_sender
                                                                        .send(axum::extract::ws::Message::Text(
                                                                            frame.to_string(),
                                                                        ))
                                                                        .await
                                                                        .is_err()
                                                                    {
                                                                        break;
                                                                    }
                                                                    let _ = ws_sender
                                                                        .send(axum::extract::ws::Message::Text(
                                                                            ended.to_string(),
                                                                        ))
                                                                        .await;
                                                                    continue;
                                                                }

                                                                // Q4 (plan D10a): on a `qwen4` host a client-held conversation that
                                                                // carries tools is refused here, before any image is read (and billed)
                                                                // and before turn planning builds a prompt; nothing stored or billed.
                                                                // TC1 (plan D3a): a request that carries `messages` or `tools` leaves the
                                                                // `prompt` path HERE, before the payload can become a prompt string. It
                                                                // is validated and rendered with the model's own template; none of the
                                                                // steps below that read the prompt's text (image routing, turn planning,
                                                                // the stored history, compaction, web search) see it.
                                                                // CC1 (plan D7): the client's own word that it holds the conversation. Read from the
                                                                // encrypted payload, and a value that is not a boolean is refused HERE, before any
                                                                // image is read and before a tool turn is prepared: nothing is read, billed or stored.
                                                                let client_holds = match crate::api::handlers::client_held_mark(&decrypted_json) {
                                                                    Ok(held) => held,
                                                                    Err(message) => {
                                                                        let refusal = crate::api::tool_calling::serve::TurnRefusal { code: crate::api::handlers::INVALID_REQUEST, message: message.to_string() };
                                                                        warn!("{}: client_held_conversation is not a boolean", refusal.code);
                                                                        if !send_tool_refusal(&mut ws_sender, &refusal, current_session_id.as_deref(), json_msg.get("id")).await {
                                                                            break;
                                                                        }
                                                                        continue;
                                                                    }
                                                                };
                                                                let mut tool_prepared: Option<crate::api::tool_calling::serve::PreparedTurn> = None;
                                                                // CS1 (plan D7 step 4): the host's settings for a summary turn; `None` on every other turn.
                                                                let mut summary_settings: Option<crate::api::tool_calling::summary::TurnSettings> = None;
// The turn's images (plan D13), held until the turn has ended; never stored.
let mut tool_images: Vec<crate::api::native_vision::HeldImage> = Vec::new();
                                                                if crate::api::tool_calling::request::is_messages_request(&decrypted_json) {
                                                                    // A session with a LoRA adapter must be answered with THAT adapter (the
                                                                    // `prompt` path resolves it and refuses if it cannot). The tool path
                                                                    // runs the base model only, so such a session is refused here: never
                                                                    // the wrong weights on a paid session (review, 5 December).
                                                                    if !matches!(session_adapter, crate::training::serve::SessionAdapter::None) {
                                                                        let refusal = crate::api::tool_calling::serve::TurnRefusal::not_with_an_adapter();
                                                                        warn!("{}: tool-calling turn refused (the session has a LoRA adapter)", refusal.code);
                                                                        if !send_tool_refusal(&mut ws_sender, &refusal, current_session_id.as_deref(), json_msg.get("id")).await {
                                                                            break;
                                                                        }
                                                                        continue;
                                                                    }
                                                                    let chat_model = requested_chat_model(&decrypted_json, &json_msg);
                                                                    let tool_model = server.tool_calling_for(&chat_model).await;
                                                                    let limits = crate::api::tool_calling::request::Limits {
    max_images_per_message: server.max_images_per_message,
    max_images_per_request: crate::api::tool_calling::serve::max_images_per_request(),
// The decoded total of the request: the host's LLAMA_IMAGE_MESSAGE_MAX_BYTES (contract rule 5).
max_image_bytes_per_request: server.native_images.limits.max_decoded_bytes,
    ..Default::default()
};
let max_images_per_request = limits.max_images_per_request;
                                                                    let host_default = crate::utils::context::resolve_thinking_mode(None);
                                                                    // CS1 (plan D6, D7): a summary request, on a host that offers it, is
                                                                    // the host's own question about the client's conversation, prepared as
                                                                    // an ordinary turn and run by the same call below. Anything else takes
                                                                    // today's path, where rule 7 refuses the field.
                                                                    let summary_window = server.conversation_summary_window(&chat_model).await;
                                                                    let summary_turn = summary_window.filter(|_| crate::api::tool_calling::summary::wanted(&decrypted_json, true));
                                                                    summary_settings = summary_turn.map(crate::api::tool_calling::summary::turn_settings);
                                                                    let (outer, payload) = (json_msg.clone(), decrypted_json.clone());
                                                                    // Rendering runs a template: off the async threads.
                                                                    let prepared = tokio::task::spawn_blocking(move || {
                                                                        match summary_turn {
                                                                            Some(n_ctx) => crate::api::tool_calling::summary::prepare(&outer, &payload, tool_model, &limits, n_ctx).map(|made| {
                                                                                // Counts only: never a word of the conversation.
                                                                                info!("[CS1] summary request: {} messages, {} tool texts shortened", made.messages, made.shortened);
                                                                                made.turn
                                                                            }),
                                                                            None => crate::api::tool_calling::serve::prepare(&outer, &payload, tool_model, &limits, host_default.as_deref()),
                                                                        }
                                                                    })
                                                                    .await
                                                                    .unwrap_or_else(|_| Err(crate::api::tool_calling::serve::TurnRefusal::from_render(crate::api::tool_calling::model::RenderError::Internal)));
                                                                    match prepared {
                                                                        // Images (plan D13): read only now, AFTER the conversation was validated and
// rendered, so a request the template rejects reads no image. All the request's
// images in one intake, in the order the prompt shows them; nothing is billed.
Ok(turn) if !turn.request.images.is_empty() => {
    let entries = crate::api::tool_calling::serve::image_entries(&decrypted_json, &turn.rendered);
    info!("Found {} image(s) on a tool-calling turn, reading them with the model's own projector", entries.len());
    match server.native_image_intake_capped(&chat_model, entries, true, max_images_per_request).await {
        Ok(held) => {
            tool_images = held;
            tool_prepared = Some(turn);
        }
        Err(refusal) => {
            warn!("{}: a tool-calling turn's images were not read", refusal.code());
            if !send_image_refusal(&mut ws_sender, &refusal, current_session_id.as_deref(), json_msg.get("id")).await {
                break;
            }
            continue;
        }
    }
}
Ok(turn) => tool_prepared = Some(turn),
                                                                        Err(refusal) => {
                                                                            warn!("{}: tool-calling turn refused", refusal.code);
                                                                            if !send_tool_refusal(&mut ws_sender, &refusal, current_session_id.as_deref(), json_msg.get("id")).await {
                                                                                break;
                                                                            }
                                                                            continue;
                                                                        }
                                                                    }
                                                                }
                                                                // CS1 (plan D7 step 4): on a summary turn the host's size, temperature and
                                                                // seed stand in the payload in place of the client's. The payload is where
                                                                // each is read first, so every read below (the reply's size, the sampling,
                                                                // the reuse owner, the call of the turn) gets the host's value. Every
                                                                // other turn keeps its payload as it came.
                                                                let decrypted_json = match summary_settings {
                                                                    Some(settings) => settings.apply(decrypted_json),
                                                                    None => decrypted_json,
                                                                };
                                                                // TC1 (contract 4.3): the request id that every encrypted object of a
                                                                // tool-calling turn is bound to. `None` on a `prompt` turn.
                                                                let tool_turn_id: Option<String> = tool_prepared.as_ref().map(|turn| turn.request.id.clone());
                                                                // On a tool turn the steps below get an empty prompt and no images.
                                                                let plaintext_prompt = if tool_prepared.is_some() { String::new() } else { plaintext_prompt };
                                                                if let Some(refusal) = crate::api::image_input::tool_calling_refusal(&plaintext_prompt, &[]) {
                                                                    warn!("{}: encrypted chat turn refused (a qwen4 host, a client-held conversation that carries tools)", refusal.code());
                                                                    if !send_image_refusal(&mut ws_sender, &refusal, current_session_id.as_deref(), json_msg.get("id")).await {
                                                                        break;
                                                                    }
                                                                    continue;
                                                                }

                                                                // Vision pre-processing: route images to VLM sidecar (v8.15.3+).
                                                                // D21: images are read or the message is refused here, before
                                                                // inference, with nothing billed.
                                                                let mut vlm_tokens_used: u64 = 0;
                                                                let mut carried_imgs = crate::api::image_input::carried_images(
                                                                    if tool_prepared.is_some() { None } else { decrypted_json.get("images") },
                                                                );
                                                                // NV3 (plan D1, D3, D10, D16): a host whose model reads images
                                                                // itself takes them in here (nothing billed, the sidecar never
                                                                // called); `native_new` is `Some` only for a model with a projector.
                                                                let mut native_new: Option<Vec<crate::api::native_vision::HeldImage>> = None;
                                                                let native_host = tool_prepared.is_none() && server.native_image_host().await;
                                                                if native_host {
                                                                    let chat_model = requested_chat_model(&decrypted_json, &json_msg);
                                                                    if !carried_imgs.is_empty() {
                                                                        info!("Found {} image(s) in encrypted message, reading them with the model's own projector", carried_imgs.len());
                                                                        match server.native_image_intake(&chat_model, std::mem::take(&mut carried_imgs), matches!(session_adapter, crate::training::serve::SessionAdapter::None)).await {
                                                                            Ok(held) => native_new = Some(held),
                                                                            Err(refusal) => {
                                                                                if !send_image_refusal(&mut ws_sender, &refusal, current_session_id.as_deref(), json_msg.get("id")).await {
                                                                                    break;
                                                                                }
                                                                                continue;
                                                                            }
                                                                        }
                                                                    } else if server.native_image_model(&chat_model).await {
                                                                        native_new = Some(Vec::new());
                                                                    }
                                                                }
                                                                let plaintext_prompt =
                                                                    if carried_imgs.is_empty() || native_host {
                                                                        plaintext_prompt
                                                                    } else {
                                                                        info!("Found {} image(s) in encrypted message, routing to VLM sidecar", carried_imgs.len());
                                                                        match read_images_and_bill(
                                                                            &server,
                                                                            &carried_imgs,
                                                                            &plaintext_prompt,
                                                                            frame_job,
                                                                            frame_key.clone().filter(|k| k.is_signer()),
                                                                        )
                                                                        .await
                                                                        {
                                                                            Ok((
                                                                                augmented,
                                                                                vlm_tokens,
                                                                            )) => {
                                                                                vlm_tokens_used =
                                                                                    vlm_tokens;
                                                                                augmented
                                                                            }
                                                                            Err(refusal) => {
                                                                                if !send_image_refusal(
                                                                                &mut ws_sender,
                                                                                &refusal,
                                                                                current_session_id.as_deref(),
                                                                                json_msg.get("id"),
                                                                            )
                                                                            .await
                                                                            {
                                                                                break;
                                                                            }
                                                                                continue;
                                                                            }
                                                                        }
                                                                    };

                                                                // Auto-route image intent to diffusion sidecar (v8.16.1+)
                                                                if tool_prepared.is_none() && server.auto_image_routing
                                                                    && server
                                                                        .get_diffusion_client()
                                                                        .await
                                                                        .is_some()
                                                                {
                                                                    let last_user_msg = crate::search::query_extractor::extract_last_user_query(&plaintext_prompt);
                                                                    if crate::search::query_extractor::needs_image_generation(&last_user_msg) {
                                                                    info!("🎨 Auto-routing prompt to image generation (intent detected)");
                                                                    let auto_json = serde_json::json!({
                                                                        "action": "image_generation",
                                                                        "prompt": last_user_msg,
                                                                    });
                                                                    let response_msg = crate::api::websocket::handlers::image_generation::handle_encrypted_image_generation(
                                                                        &server,
                                                                        &auto_json,
                                                                        &session_key,
                                                                        current_session_id.as_deref().unwrap_or("unknown"),
                                                                        frame_key.as_ref().filter(|k| k.is_signer()),
                                                                        job_id,
                                                                        json_msg.get("id"),
                                                                    ).await;
                                                                    let _ = ws_sender.send(axum::extract::ws::Message::Text(response_msg.to_string())).await;
                                                                    // DX1 (plan D6): this was a PROMPT. If the handler refused it for
                                                                    // the deposit, the prompt's caller still waits for its stream_end.
                                                                    if let Some(ended) = crate::api::deposit_guard::routed_prompt_stream_end(&response_msg, json_msg.get("id")) {
                                                                        let _ = ws_sender.send(axum::extract::ws::Message::Text(ended.to_string())).await;
                                                                    }
                                                                    continue;
                                                                    }
                                                                }

                                                                // Extract model (priority: decrypted > outer message > default)
                                                                let model = requested_chat_model(&decrypted_json, &json_msg);

                                                                // Extract max_tokens (priority: decrypted > outer message > default)
                                                                let max_tokens =
                                                                    crate::api::handlers::resolve_max_tokens(&decrypted_json, &json_msg);

                                                                // Extract temperature (priority: decrypted > outer message > default)
                                                                let temperature = decrypted_json
                                                                    .get("temperature")
                                                                    .and_then(|v| v.as_f64())
                                                                    .or_else(|| {
                                                                        json_msg
                                                                            .get("temperature")
                                                                            .and_then(|v| {
                                                                                v.as_f64()
                                                                            })
                                                                    })
                                                                    .unwrap_or(0.7);

                                                                // Extract stream (priority: decrypted > outer message > default)
                                                                let stream = decrypted_json
                                                                    .get("stream")
                                                                    .and_then(|v| v.as_bool())
                                                                    .or_else(|| {
                                                                        json_msg
                                                                            .get("stream")
                                                                            .and_then(|v| {
                                                                                v.as_bool()
                                                                            })
                                                                    })
                                                                    .unwrap_or(true);

                                                                // Extract web_search fields from outer message (v8.7.9+)
                                                                // SDK sends these at message level, not inside encrypted payload
                                                                // Kept optional (v8.65.2+); only an explicit true searches (NP1.2, v8.66.0).
                                                                let web_search: Option<bool> =
                                                                    decrypted_json
                                                                        .get("web_search")
                                                                        .and_then(|v| v.as_bool())
                                                                        .or_else(|| {
                                                                            json_msg
                                                                                .get("web_search")
                                                                                .and_then(|v| {
                                                                                    v.as_bool()
                                                                                })
                                                                        });

                                                                let max_searches = decrypted_json
                                                                    .get("max_searches")
                                                                    .and_then(|v| v.as_i64())
                                                                    .or_else(|| {
                                                                        json_msg
                                                                            .get("max_searches")
                                                                            .and_then(|v| {
                                                                                v.as_i64()
                                                                            })
                                                                    })
                                                                    .unwrap_or(5);

                                                                let search_queries: Option<
                                                                    Vec<String>,
                                                                > = decrypted_json
                                                                    .get("search_queries")
                                                                    .or_else(|| {
                                                                        json_msg
                                                                            .get("search_queries")
                                                                    })
                                                                    .and_then(|v| {
                                                                        serde_json::from_value(
                                                                            v.clone(),
                                                                        )
                                                                        .ok()
                                                                    });

                                                                // Extract thinking mode (v8.17.0+)
                                                                let thinking: Option<String> =
                                                                    decrypted_json
                                                                        .get("thinking")
                                                                        .and_then(|v| v.as_str())
                                                                        .or_else(|| {
                                                                            json_msg
                                                                                .get("thinking")
                                                                                .and_then(|v| {
                                                                                    v.as_str()
                                                                                })
                                                                        })
                                                                        .map(|s| s.to_string());

                                                                // Log thinking mode for debugging
                                                                info!(
                                                                    "🧠 Thinking mode: {:?} (raw JSON value: {:?})",
                                                                    thinking,
                                                                    decrypted_json.get("thinking")
                                                                );

                                                                // Fetch session conversation history for proper multi-turn formatting (v8.22.5+)
                                                                // D24 (8.67.6): on every host the whole stored history from a
                                                                // stable start is handed over; with session context reuse on (and
                                                                // a session key, a job and no adapter) also the reuse owner.
                                                                // HC1 (8.68.0, plan D10): the client's per-prompt switch;
                                                                // `false` = no summary for this turn, else the host's default.
                                                                let history_compaction = crate::api::history_compaction::resolve_switch(&decrypted_json, &json_msg);
                                                                // TC1 (plan D3a, D6): a tool turn is a conversation the client holds: nothing
                                                                // is read from the stored history and nothing of it is stored.
                                                                let turn_inputs = if tool_prepared.is_some() {
                                                                    server
                                                                        .tool_turn_inputs(
                                                                            connection_keys.conn_id(),
                                                                            current_session_id.as_deref(),
                                                                            frame_key.as_ref(),
                                                                            frame_job,
                                                                            Some(&session_key),
                                                                            matches!(session_adapter, crate::training::serve::SessionAdapter::None),
                                                                            &reuse_alive,
&tool_images,
                                                                        )
                                                                        .await
                                                                } else {
                                                                match server
                                                                    .session_turn_marked(
                                                                        connection_keys.conn_id(),
                                                                        current_session_id.as_deref(),
                                                                        frame_key.as_ref(),
                                                                        frame_job,
                                                                        Some(&session_key),
                                                                        matches!(
                                                                            session_adapter,
                                                                            crate::training::serve::SessionAdapter::None
                                                                        ),
                                                                        &model,
                                                                        &plaintext_prompt,
                                                                        &reuse_alive,
                                                                        if web_search == Some(true) {
                                                                            WEB_SEARCH_RESERVE_TOKENS
                                                                        } else {
                                                                            0
                                                                        },
                                                                        history_compaction,
                                                                        native_new,
                                                                        client_holds,
                                                                    )
                                                                    .await
                                                                {
                                                                    Ok(turn) => turn,
                                                                    // NV3 (plan D7): the chat's image budget; nothing billed
                                                                    Err(refusal) => {
                                                                        if !send_image_refusal(&mut ws_sender, &refusal, current_session_id.as_deref(), json_msg.get("id")).await {
                                                                            break;
                                                                        }
                                                                        continue;
                                                                    }
                                                                }
                                                                };
                                                                // HC1 (plan D11): a summary this turn needs is written here, not
                                                                // in the planning call, so the client is told first: the work can
                                                                // take up to SESSION_HISTORY_COMPACTION_MAX_SECS. It is not billed
                                                                // (plan D8) and never fails the turn.
                                                                let turn_inputs = match turn_inputs.pending_summary.clone() {
                                                                    Some(pending) => {
                                                                        let frame = crate::api::history_compaction::compaction_frame(current_session_id.as_deref(), json_msg.get("id"), server.history_compaction_limit_secs());
                                                                        let client_there = crate::api::websocket::chat_write::send_chat_frame(&mut ws_sender, axum::extract::ws::Message::Text(frame.to_string()), crate::api::websocket::chat_write::chat_ws_write_timeout(), &mut liveness, None).await;
                                                                        // a client that is gone gets no summary written for it
                                                                        let written = if client_there {
                                                                            server.write_history_summary(pending).await
                                                                        } else {
                                                                            None
                                                                        };
                                                                        liveness.touch();
                                                                        turn_inputs.with_written_summary(written)
                                                                    }
                                                                    None => turn_inputs,
                                                                };
                                                                let history_summarised = turn_inputs.summarised;
                                                                let turn_summary = turn_inputs.summary.clone();
                                                                // KA1 (plan D8, D12): the kept block and the report
                                                                let turn_kept = turn_inputs.kept.clone();
                                                                // D24: how much of the stored conversation the model sees this turn
                                                                let history_view = turn_inputs.held.zip(turn_inputs.used());
                                                                let history_windowed = turn_inputs.windowed;
                                                                let TurnInputs {
                                                                    latest: effective_prompt,
                                                                    history: turn_history,
                                                                    owner: reuse_owner,
                                                                    store_turn,
                                                                    native: native_turn,
                                                                    ..
                                                                } = turn_inputs;
                                                                // 8.67.12: a request with a seed is computed from scratch: a reused
                                                                // cache gives slightly different numbers, so the same seed would not
                                                                // repeat its reply (seen with orchestrator 0.9.4 on the UK host).
                                                                let reuse_owner = crate::api::handlers::reuse_unless_seeded(
                                                                    reuse_owner,
                                                                    crate::api::handlers::resolve_seed(&decrypted_json, &json_msg),
                                                                );
                                                                if reuse_owner.is_some() {
                                                                    // only such a connection has anything to release at close
                                                                    reuse_guard.mark_used();
                                                                }
                                                                // HC1 (plan D7): the summary rides in front of the window
                                                                let conversation_context_json =
                                                                    serde_json::to_value(
                                                                        crate::api::history_compaction::context_with_front(&turn_history, turn_summary.as_deref(), turn_kept.as_ref().and_then(|k| k.block.as_deref())),
                                                                    )
                                                                    .unwrap_or(json!([]));

                                                                let mut request_value = json!({
                                                                    "model": model,
                                                                    "prompt": effective_prompt,
                                                                    "job_id": frame_job,
                                                                    "session_id": current_session_id,
                                                                    "max_tokens": max_tokens,
                                                                    "temperature": temperature,
                                                                    "seed": crate::api::handlers::resolve_seed(&decrypted_json, &json_msg),
                                                                    "stream": stream,
                                                                    "web_search": web_search,
                                                                    "max_searches": max_searches,
                                                                    "thinking": thinking,
                                                                    "conversation_context": conversation_context_json
                                                                });

                                                                // Add search_queries if present
                                                                if let Some(queries) =
                                                                    search_queries
                                                                {
                                                                    request_value
                                                                        ["search_queries"] =
                                                                        json!(queries);
                                                                }

                                                                // Extract message ID for response correlation
                                                                let message_id =
                                                                    json_msg.get("id").cloned();

                                                                if let Ok(mut request) =
                                                                    serde_json::from_value::<
                                                                        InferenceRequest,
                                                                    >(
                                                                        request_value
                                                                    )
                                                                {
                                                                    // SI1 (SI-D5): set on the PARSED value (the field is
                                                                    // never read from JSON); only a signer's key is handed
                                                                    // to the core, and the job is the scope's, never the label.
                                                                    request.state_key = frame_key.clone().filter(|k| k.is_signer());
                                                                    request.job_from_scope = true;
                                                                    // The cancel flag of this turn
                                                                    let cancel_flag = if let Some(
                                                                        ref sid,
                                                                    ) =
                                                                        frame_key
                                                                    {
                                                                        let store = server
                                                                            .session_store
                                                                            .read()
                                                                            .await;
                                                                        if let Some(session) = store
                                                                            .get_session(sid.as_str())
                                                                            .await
                                                                        {
                                                                            // CC1: this turn's OWN flag (never the previous turn's, never reset).
Some(session.turn_cancel.begin_turn())
                                                                        } else {
                                                                            None
                                                                        }
                                                                    } else {
                                                                        None
                                                                    };

                                                                    // NP2: the proof key of the session THIS request names (this connection's
                                                                    // key for it), chosen before `request` moves into the call
                                                                    let proof_key = server
                                                                        .proof_session_key_for_request(connection_keys.conn_id(), &request)
                                                                        .await;
                                                                    // Handle streaming inference
                                                                    // TC1: a tool-calling turn takes its own handler (the other arm).
                                                                    let stream_started = match tool_prepared.take() {
                                                                        None => {
                                                                            server
                                                                        .handle_streaming_request_with_images(
                                                                            request,
                                                                            "ws-client".to_string(),
                                                                            cancel_flag.clone(),
                                                                            reuse_owner,
                                                                            history_windowed,
                                                                            session_adapter.clone(),
                                                                            proof_key,
                                                                            native_turn.as_ref().map(|t| t.prompt.clone()),
                                                                        )
                                                                        .await
                                                                        }
                                                                        Some(prepared) => {
                                                                            server
                                                                                .handle_tool_turn(
                                                                                    prepared,
                                                                                    &model,
                                                                                    max_tokens.min(u64::from(u32::MAX)) as u32,
                                                                                    temperature as f32,
                                                                                    crate::api::handlers::resolve_seed(&decrypted_json, &json_msg),
                                                                                    frame_job,
                                                                                    request.state_key.clone(),
                                                                                    request.chain_id,
                                                                                    "ws-client".to_string(),
                                                                                    cancel_flag.clone(),
                                                                                    reuse_owner,
                                                                                    proof_key,
native_turn.clone(),
                                                                                )
                                                                                .await
                                                                        }
                                                                    };
                                                                    match stream_started
                                                                    {
                                                                        Ok((
                                                                            mut receiver,
                                                                            mut result_rx,
                                                                        )) => {
                                                                            let mut total_tokens =
                                                                                0u64;
                                                                            let mut
                                                                            accumulated_text =
                                                                                String::new();

                                                                            let mut chunk_index =
                                                                                0u32;

                                                                            liveness.touch();
                                                                            loop {
                                                                                let response = tokio::select! {
                                                                                    biased;
                                                                                    resp = receiver.recv() => {
                                                                                        match resp {
                                                                                            Some(r) => {
                                                                                                liveness.note_write();
                                                                                                r
                                                                                            }
                                                                                            None => break, // channel closed
                                                                                        }
                                                                                    }
                                                                                    ws_msg = ws_receiver.next() => {
                                                                                        if ws_msg.is_some() {
                                                                                            liveness.touch();
                                                                                        }
                                                                                        match ws_msg {
                                                                                            Some(Ok(axum::extract::ws::Message::Text(text))) => {
                                                                                                if let Ok(cj) = serde_json::from_str::<serde_json::Value>(&text) {
                                                                                                    if cj["type"] == "stream_cancel" {
                                                                                                        if let Some(ref flag) = cancel_flag {
                                                                                                            flag.store(true, std::sync::atomic::Ordering::Release);
                                                                                                        }
                                                                                                        info!("🛑 stream_cancel during encrypted streaming");
                                                                                                        let mut end_msg = json!({"type": "stream_end", "reason": "cancelled", "tokens_used": total_tokens, "finish_reason": "cancelled"});
// CC1 (plan D2): image reading billed before generation stays billed; say so here too.
if vlm_tokens_used > 0 { end_msg["vlm_tokens"] = json!(vlm_tokens_used); }
                                                                                                        if let Some(ref msg_id) = message_id { end_msg["id"] = msg_id.clone(); }
                                                                                                        if let Some(ref sid) = current_session_id { end_msg["session_id"] = json!(sid); }
// CL1 (plan A2): the frame's own job; the cancel path's order is unchanged.
crate::api::deposit_guard::apply_tokens_left(&mut end_msg, deposit_tokens_left_for(&server, frame_job).await);
                                                                                                        crate::api::websocket::chat_write::send_chat_frame(&mut ws_sender, axum::extract::ws::Message::Text(end_msg.to_string()), crate::api::websocket::chat_write::chat_ws_write_timeout(), &mut liveness, cancel_flag.as_deref()).await;
                                                                                                        break;
                                                                                                    }
                                                                                                }
                                                                                                continue; // non-cancel message, keep streaming
                                                                                            }
                                                                                            Some(Ok(axum::extract::ws::Message::Close(_))) | None => {
                                                                                                liveness.mark_dead();
// CC1 (plan D3): a closed socket stops generation, as stream_cancel does.
if let Some(ref flag) = cancel_flag { flag.store(true, std::sync::atomic::Ordering::Release); }
                                                                                                break;
                                                                                            }
                                                                                            _ => continue,
                                                                                        }
                                                                                    }
                                                                                    // SCI-C D16: the connection's liveness rule.
                                                                                    _ = tokio::time::sleep_until(liveness.deadline()) => {
                                                                                        if !liveness.on_deadline(&mut ws_sender).await {
                                                                                            // A dead peer stops generation, as stream_cancel does.
                                                                                            if let Some(ref flag) = cancel_flag {
                                                                                                flag.store(true, std::sync::atomic::Ordering::Release);
                                                                                            }
                                                                                            break;
                                                                                        }
                                                                                        continue;
                                                                                    }
                                                                                };
                                                                                {
                                                                                    // CC1 (plan D3): a frame is counted and stored AFTER it was written (below).

                                                                                    // Encrypt response chunks with session key
                                                                                    // Generate random 24-byte nonce using CSPRNG
                                                                                    let mut nonce =
                                                                                        [0u8; 24];
                                                                                    use rand::RngCore;
                                                                                    rand::thread_rng()
                                                                                    .fill_bytes(
                                                                                        &mut nonce,
                                                                                    );

                                                                                    // Prepare AAD with chunk index for ordering validation
                                                                                    let aad = match tool_turn_id.as_deref() {
                                                                                            // TC1 (contract 4.3): bound to the request on a tool-calling turn
                                                                                            Some(id) => crate::api::tool_calling::wire::aad_chunk(chunk_index, id),
                                                                                            None => format!("chunk_{}", chunk_index),
                                                                                        };
                                                                                    let aad_bytes =
                                                                                    aad.as_bytes();

                                                                                    // Encrypt the response content
                                                                                    match crate::crypto::encrypt_with_aead(
                                                                                    response.content.as_bytes(),
                                                                                    &nonce,
                                                                                    aad_bytes,
                                                                                    &session_key,
                                                                                ) {
                                                                                    Ok(ciphertext) => {
                                                                                        // Build encrypted_chunk message
                                                                                        let mut ws_msg = json!({
                                                                                            "type": "encrypted_chunk",
                                                                                            "tokens": response.tokens,
                                                                                            "payload": {
                                                                                                "ciphertextHex": hex::encode(&ciphertext),
                                                                                                "nonceHex": hex::encode(&nonce),
                                                                                                "aadHex": hex::encode(aad_bytes),
                                                                                                "index": chunk_index
                                                                                            }
                                                                                        });

                                                                                        // TC1 (plan D11): the parsed changes ride on this chunk, sealed
                                                                                                // and bound to the request and the chunk.
                                                                                                if let (Some(changes), Some(id)) = (response.parsed.as_ref(), tool_turn_id.as_deref()) {
                                                                                                    match crate::api::tool_calling::wire::seal_changes(changes, chunk_index, id, &session_key) {
                                                                                                        Ok(sealed) => ws_msg["payload"]["parsed"] = sealed,
                                                                                                        Err(e) => error!("Failed to seal the parsed changes: {}", e),
                                                                                                    }
                                                                                                }

                                                                                                // Include message ID for correlation
                                                                                        if let Some(ref msg_id) = message_id {
                                                                                            ws_msg["id"] = msg_id.clone();
                                                                                        }

                                                                                        // Include session_id
                                                                                        if let Some(ref sid) = current_session_id {
                                                                                            ws_msg["session_id"] = json!(sid);
                                                                                        }

                                                                                        // CRITICAL: Add "final": true to last chunk for mobile browser compatibility
                                                                                        // Mobile browsers buffer small WebSocket messages (<8KB) and may not flush
                                                                                        // the tiny encrypted_response/stream_end messages
                                                                                        if response.finish_reason.is_some() {
                                                                                            ws_msg["final"] = json!(true);
                                                                                        }

                                                                                        // Send encrypted chunk
                                                                                        if !crate::api::websocket::chat_write::send_chat_frame(&mut ws_sender, axum::extract::ws::Message::Text(ws_msg.to_string()), crate::api::websocket::chat_write::chat_ws_write_timeout(), &mut liveness, cancel_flag.as_deref()).await {
                                                                                            error!("Failed to send chunk {}: client gone", chunk_index);
                                                                                            break;
                                                                                        }

                                                                                        chunk_index += 1;

// CC1 (plan D1, D3): the frame was written. Only now does it count here
// (`stream_end.tokens_used`, the stored reply) and for the producer, which
// bills it when this receipt is confirmed. The node's own error text
// (no tokens) is never stored.
if response.tokens > 0 {
    total_tokens += response.tokens as u64;
    accumulated_text.push_str(&response.content);
}
if let Some(receipt) = response.receipt.as_ref() {
    receipt.confirm();
}

                                                                                        // Handle streaming completion
                                                                                        if response.finish_reason.is_some() {
                                                                                            // Send final encrypted_response message
                                                                                            // Generate new nonce for final message
                                                                                            let mut final_nonce = [0u8; 24];
                                                                                            rand::thread_rng().fill_bytes(&mut final_nonce);

                                                                                            // AAD for final message
                                                                                            let final_aad_text = match tool_turn_id.as_deref() {
                                                                                                        // TC1 (contract 4.3)
                                                                                                        Some(id) => crate::api::tool_calling::wire::aad_response(id),
                                                                                                        None => "encrypted_response_final".to_string(),
                                                                                                    };
                                                                                                    let final_aad = final_aad_text.as_bytes();

                                                                                            // Encrypt finish_reason
                                                                                            let finish_reason_str = response.finish_reason.as_ref().unwrap();
                                                                                            match crate::crypto::encrypt_with_aead(
                                                                                                finish_reason_str.as_bytes(),
                                                                                                &final_nonce,
                                                                                                final_aad,
                                                                                                &session_key,
                                                                                            ) {
                                                                                                Ok(final_ciphertext) => {
                                                                                                    let mut end_msg = json!({
                                                                                                        "type": "encrypted_response",
                                                                                                        "payload": {
                                                                                                            "ciphertextHex": hex::encode(&final_ciphertext),
                                                                                                            "nonceHex": hex::encode(&final_nonce),
                                                                                                            "aadHex": hex::encode(final_aad),
                                                                                                        }
                                                                                                    });

                                                                                                    // TC1 (plan D11): the final parsed message, sealed and bound to the request.
                                                                                                            if let (Some(message), Some(id)) = (response.message.as_ref(), tool_turn_id.as_deref()) {
                                                                                                                match crate::api::tool_calling::wire::seal_message(message, id, &session_key) {
                                                                                                                    Ok(sealed) => end_msg["payload"]["message"] = sealed,
                                                                                                                    Err(e) => error!("Failed to seal the final message: {}", e),
                                                                                                                }
                                                                                                            }

                                                                                                            // Include message ID
                                                                                                    if let Some(ref msg_id) = message_id {
                                                                                                        end_msg["id"] = msg_id.clone();
                                                                                                    }

                                                                                                    // Include session_id
                                                                                                    if let Some(ref sid) = current_session_id {
                                                                                                        end_msg["session_id"] = json!(sid);
                                                                                                    }

                                                                                                    // Send final encrypted_response
                                                                                                    match crate::api::websocket::chat_write::send_chat_frame(&mut ws_sender, axum::extract::ws::Message::Text(end_msg.to_string()), crate::api::websocket::chat_write::chat_ws_write_timeout(), &mut liveness, cancel_flag.as_deref()).await {
                                                                                                        true => {
                                                                                                            // Send stream_end for SDK compatibility
                                                                                                            let mut stream_end_msg = json!({"type": "stream_end", "reason": "complete", "tokens_used": total_tokens});
                                                                                                            if let Some(ref msg_id) = message_id {
                                                                                                                stream_end_msg["id"] = msg_id.clone();
                                                                                                            }
                                                                                                            if let Some(ref sid) = current_session_id {
                                                                                                                stream_end_msg["session_id"] = json!(sid);
                                                                                                            }
                                                                                                            if vlm_tokens_used > 0 {
                                                                                                                stream_end_msg["vlm_tokens"] = json!(vlm_tokens_used);
                                                                                                            }
                                                                                                            // Add usage and finish_reason from inference result (v8.21.0)
                                                                                                            if let Ok(meta) = result_rx.try_recv() {
                                                                                                                stream_end_msg["finish_reason"] = json!(&meta.finish_reason);
                                                                                                                if let Some(ref cu) = meta.context_usage {
                                                                                                                    stream_end_msg["usage"] = stream_usage_json(cu, history_view);
                                                                                                                    crate::api::history_compaction::add_summarised(&mut stream_end_msg["usage"], history_view, history_summarised);
                                                                                                                    // KA1 (plan D12): the four arrays, keeping turns only
                                                                                                                    crate::api::history_attachments::add_kept_report(&mut stream_end_msg["usage"], history_view, turn_kept.as_ref().map(|k| &k.report));
                                                                                                                    // NV4 (plan D14): image_tokens and images_carried, image turns only
                                                                                                                    crate::api::native_turn::add_image_usage(&mut stream_end_msg["usage"], native_turn.as_ref());
                                                                                                                }
                                                                                                            }
                                                                                                            // DX1 (plan D8): a reply cut by the deposit says so here, whatever the
                                                                                                            // engine's result says and also when it has not arrived. The sealed
                                                                                                            // word above stays the frame's own ("stop").
                                                                                                            crate::api::deposit_guard::apply_deposit_mark(&mut stream_end_msg, response.deposit_stop);
                                                                                                            // CL1 (plan A2): the host's figure, under the frame's own job.
                                                                                                            crate::api::deposit_guard::apply_tokens_left(&mut stream_end_msg, deposit_tokens_left_for(&server, frame_job).await);
                                                                                                            crate::api::websocket::chat_write::send_chat_frame(&mut ws_sender, axum::extract::ws::Message::Text(stream_end_msg.to_string()), crate::api::websocket::chat_write::chat_ws_write_timeout(), &mut liveness, cancel_flag.as_deref()).await;
                                                                                                        }
                                                                                                        false => {
                                                                                                            error!("❌ Failed to send final encrypted_response: client gone");
                                                                                                        }
                                                                                                    }
                                                                                                }
                                                                                                Err(e) => {
                                                                                                    error!("Failed to encrypt final response: {}", e);
                                                                                                }
                                                                                            }
                                                                                            break;
                                                                                        }
                                                                                    }
                                                                                    Err(e) => {
                                                                                        error!("Failed to encrypt response chunk: {}", e);
// CC1 (review): nothing more can be sent on this turn, so generation stops, as at every other exit of this loop.
if let Some(ref flag) = cancel_flag { flag.store(true, std::sync::atomic::Ordering::Release); }
                                                                                        // Send error message
                                                                                        let mut error_msg = json!({
                                                                                            "type": "error",
                                                                                            "code": "ENCRYPTION_FAILED",
                                                                                            "message": format!("Failed to encrypt response: {}", e)
                                                                                        });

                                                                                        if let Some(ref msg_id) = message_id {
                                                                                            error_msg["id"] = msg_id.clone();
                                                                                        }

                                                                                        crate::api::websocket::chat_write::send_chat_frame(&mut ws_sender, axum::extract::ws::Message::Text(error_msg.to_string()), crate::api::websocket::chat_write::chat_ws_write_timeout(), &mut liveness, cancel_flag.as_deref()).await;
                                                                                        // Send stream_end after error
                                                                                        let mut stream_end_msg = json!({"type": "stream_end", "reason": "error", "tokens_used": total_tokens});
                                                                                        if let Some(ref msg_id) = message_id {
                                                                                            stream_end_msg["id"] = msg_id.clone();
                                                                                        }
                                                                                        crate::api::websocket::chat_write::send_chat_frame(&mut ws_sender, axum::extract::ws::Message::Text(stream_end_msg.to_string()), crate::api::websocket::chat_write::chat_ws_write_timeout(), &mut liveness, cancel_flag.as_deref()).await;
                                                                                        break;
                                                                                    }
                                                                                }
                                                                                }
                                                                                // close tokio::select! response block
                                                                            } // close loop
// CC1 (plan D1a): frames still queued lose their receipts, and the turn is counted
// before anything else (a stored turn, a completion) can follow.
receiver.settle().await;

                                                                            info!(
                                                                                "📊 Encrypted session complete - Total tokens: {}",
                                                                                total_tokens
                                                                            );

                                                                            // Store user prompt and assistant response in session history (v8.22.5+).
                                                                            // An aside (plan D22j) is not a turn of the chat and is not stored.
                                                                            if let Some(ref sid) =
                                                                                frame_key
                                                                            {
                                                                                let sid = sid.as_str();
                                                                                if store_turn
                                                                                    && !accumulated_text
                                                                                        .is_empty()
                                                                                {
                                                                                    // NV3 (plan D7): a turn that stores images is stored in ONE guarded
                                                                                    // write (refused if messages were cut meanwhile); a text turn as before
                                                                                    match native_turn.as_ref().filter(|t| !t.to_store.is_empty()) {
                                                                                        Some(turn) => {
                                                                                            let stored = server.session_store.read().await.store_turn(
                                                                                                sid,
                                                                                                turn.epoch_read,
                                                                                                crate::job_processor::Message { role: "user".to_string(), content: effective_prompt.clone(), timestamp: None },
                                                                                                turn.to_store.clone(),
                                                                                                crate::job_processor::Message { role: "assistant".to_string(), content: accumulated_text.clone(), timestamp: None },
                                                                                            ).await;
                                                                                            match stored {
                                                                                                Ok(at) => info!("💾 Stored multi-turn context: user ({} chars, {} image(s)) + assistant ({} chars) at index {}", effective_prompt.len(), at.images, accumulated_text.len(), at.index),
                                                                                                Err(e) => warn!("[NV3] turn with images not stored: {e}"),
                                                                                            }
                                                                                        }
                                                                                        None => {
                                                                                            let mut store = server.session_store.write().await;
                                                                                            let _ = store.update_session(sid, crate::job_processor::Message {
                                                                                                role: "user".to_string(),
                                                                                                content: effective_prompt.clone(),
                                                                                                timestamp: None,
                                                                                            }).await;
                                                                                            let _ = store.update_session(sid, crate::job_processor::Message {
                                                                                                role: "assistant".to_string(),
                                                                                                content: accumulated_text.clone(),
                                                                                                timestamp: None,
                                                                                            }).await;
                                                                                            info!("💾 Stored multi-turn context: user ({} chars) + assistant ({} chars)", effective_prompt.len(), accumulated_text.len());
                                                                                        }
                                                                                    }
                                                                                }
                                                                            }
                                                                        }
                                                                        Err(e) => {
                                                                            let error_str =
                                                                                e.to_string();
                                                                            let mut error_msg = if error_str.contains("exceeds context window") {
                                                                                // Parse token counts from error message for structured error
                                                                                let mut em = json!({
                                                                                    "type": "error",
                                                                                    "code": "TOKEN_LIMIT_EXCEEDED",
                                                                                    "message": error_str,
                                                                                });
                                                                                // Extract prompt_tokens and context_window_size from message pattern
                                                                                // "Prompt (N tokens) exceeds context window (M tokens) by K tokens"
                                                                                if let Some(start) = error_str.find("Prompt (") {
                                                                                    let after = &error_str[start + 8..];
                                                                                    if let Some(end) = after.find(" tokens)") {
                                                                                        if let Ok(pt) = after[..end].parse::<u64>() { em["prompt_tokens"] = json!(pt); }
                                                                                    }
                                                                                }
                                                                                if let Some(start) = error_str.find("context window (") {
                                                                                    let after = &error_str[start + 16..];
                                                                                    if let Some(end) = after.find(" tokens)") {
                                                                                        if let Ok(cw) = after[..end].parse::<u64>() { em["context_window_size"] = json!(cw); }
                                                                                    }
                                                                                }
                                                                                em
                                                                            } else {
                                                                                json!({
                                                                                    "type": "error",
                                                                                    // Round-2 F-D(ii): the SDK reads
                                                                                    // `message` and branches on `code`;
                                                                                    // an `error` key alone threw the
                                                                                    // reason away, which is how a
                                                                                    // serve-back refusal reached the
                                                                                    // customer as a bare "Request
                                                                                    // failed". `error` is kept for
                                                                                    // older clients.
                                                                                    "code": if error_str.contains(crate::api::tool_calling::serve::PARSER_NOT_MADE) { crate::api::tool_calling::serve::CODE_UNAVAILABLE } else { "INFERENCE_FAILED" },
                                                                                    "message": error_str,
                                                                                    "error": error_str
                                                                                })
                                                                            };

                                                                            if let Some(
                                                                                ref msg_id,
                                                                            ) = message_id
                                                                            {
                                                                                error_msg["id"] =
                                                                                    msg_id.clone();
                                                                            }

                                                                            crate::api::websocket::chat_write::send_chat_frame(&mut ws_sender, axum::extract::ws::Message::Text(error_msg.to_string()), crate::api::websocket::chat_write::chat_ws_write_timeout(), &mut liveness, None).await;

                                                                            // CRITICAL: Send stream_end even on error so SDK knows stream is done
                                                                            let mut stream_end_msg = json!({"type": "stream_end", "reason": "error", "tokens_used": 0});
                                                                            if let Some(
                                                                                ref msg_id,
                                                                            ) = message_id
                                                                            {
                                                                                stream_end_msg
                                                                                    ["id"] =
                                                                                    msg_id.clone();
                                                                            }
                                                                            crate::api::websocket::chat_write::send_chat_frame(&mut ws_sender, axum::extract::ws::Message::Text(stream_end_msg.to_string()), crate::api::websocket::chat_write::chat_ws_write_timeout(), &mut liveness, None).await;
                                                                        }
                                                                    }
                                                                }
                                                            }
                                                            Err(_) => {
                                                                let mut error_msg = json!({
                                                                    "type": "error",
                                                                    "code": "INVALID_UTF8",
                                                                    "message": "Decrypted plaintext is not valid UTF-8"
                                                                });

                                                                if let Some(msg_id) =
                                                                    json_msg.get("id")
                                                                {
                                                                    error_msg["id"] =
                                                                        msg_id.clone();
                                                                }

                                                                let _ = ws_sender
                                                                    .send(
                                                                        axum::extract::ws::Message::Text(
                                                                            error_msg.to_string(),
                                                                        ),
                                                                    )
                                                                    .await;
                                                            }
                                                        }
                                                    }
                                                    Err(e) => {
                                                        let mut error_msg = json!({
                                                            "type": "error",
                                                            "code": "DECRYPTION_FAILED",
                                                            "message": format!("Failed to decrypt message: {}", e)
                                                        });

                                                        if let Some(msg_id) = json_msg.get("id") {
                                                            error_msg["id"] = msg_id.clone();
                                                        }

                                                        let _ = ws_sender
                                                            .send(axum::extract::ws::Message::Text(
                                                                error_msg.to_string(),
                                                            ))
                                                            .await;
                                                    }
                                                }
                                            }
                                            _ => {
                                                let mut error_msg = json!({
                                                    "type": "error",
                                                    "code": "INVALID_HEX_ENCODING",
                                                    "message": "Failed to decode hex fields in payload"
                                                });

                                                if let Some(msg_id) = json_msg.get("id") {
                                                    error_msg["id"] = msg_id.clone();
                                                }

                                                let _ = ws_sender
                                                    .send(axum::extract::ws::Message::Text(
                                                        error_msg.to_string(),
                                                    ))
                                                    .await;
                                            }
                                        }
                                    } else {
                                        let mut error_msg = json!({
                                            "type": "error",
                                            "code": "MISSING_PAYLOAD_FIELDS",
                                            "message": "Payload must contain ciphertextHex, nonceHex, and aadHex"
                                        });

                                        if let Some(msg_id) = json_msg.get("id") {
                                            error_msg["id"] = msg_id.clone();
                                        }

                                        let _ = ws_sender
                                            .send(axum::extract::ws::Message::Text(
                                                error_msg.to_string(),
                                            ))
                                            .await;
                                    }
                                } else {
                                    let mut error_msg = json!({
                                        "type": "error",
                                        "code": "MISSING_PAYLOAD",
                                        "message": "encrypted_message must include payload object"
                                    });

                                    if let Some(msg_id) = json_msg.get("id") {
                                        error_msg["id"] = msg_id.clone();
                                    }

                                    let _ = ws_sender
                                        .send(axum::extract::ws::Message::Text(
                                            error_msg.to_string(),
                                        ))
                                        .await;
                                }
                            } else {
                                let mut error_msg = json!({
                                    "type": "error",
                                    "code": "SESSION_KEY_NOT_FOUND",
                                    "message": format!("No session key found for session_id: {}", sid)
                                });

                                if let Some(msg_id) = json_msg.get("id") {
                                    error_msg["id"] = msg_id.clone();
                                }

                                let _ = ws_sender
                                    .send(axum::extract::ws::Message::Text(error_msg.to_string()))
                                    .await;
                            }
                        } else {
                            let mut error_msg = json!({
                                "type": "error",
                                "code": "MISSING_SESSION_ID",
                                "message": "encrypted_message requires session_id"
                            });

                            if let Some(msg_id) = json_msg.get("id") {
                                error_msg["id"] = msg_id.clone();
                            }

                            let _ = ws_sender
                                .send(axum::extract::ws::Message::Text(error_msg.to_string()))
                                .await;
                        }
                    }

                    // 8.63.0: new work on a session the node has settled.
                    if let Some(jid) = job_id {
                        let frame_type = json_msg["type"].as_str().unwrap_or("");
                        if frame_type != "encrypted_message"
                            && crate::api::session_settled::refused_when_settled(frame_type, None)
                            && settled.reason_for(jid).is_some()
                        {
                            send_session_settled_refusal(
                                &mut ws_sender,
                                session_id.as_deref(),
                                json_msg.get("id"),
                                json_msg.get("requestId"),
                                jid,
                                frame_type == "prompt" || frame_type == "inference",
                            )
                            .await;
                            continue;
                        }
                    }

                    // Handle both "prompt" and "inference" messages
                    if json_msg["type"] == "prompt"
                        || json_msg["type"] == "inference"
                        || json_msg["type"] == "uploadVectors"
                        || json_msg["type"] == "searchVectors"
                    {
                        // SCI-C D15: chat or RAG work on this job.
                        if let Some(j) = job_id {
                            server.job_work().note_other_work(j);
                        }
                    }

                    if json_msg["type"] == "prompt" || json_msg["type"] == "inference" {
                        // FT1 D7 vault-host billing rule (plaintext half): no gate-passed
                        // session on this connection → refused before anything is built.
                        // Crypto-native hosts: skipped, byte-identical.
                        if server.serves_vault_money() && job_id.is_none() {
                            error!("🚫 SESSION_AUTH_DENIED (plaintext {}): no authorised session on this connection", json_msg["type"]);
                            // Both frame types here are prompt-shaped: always settle.
                            send_session_auth_denied(
                                &mut ws_sender,
                                session_id.as_deref(),
                                json_msg.get("id"),
                                true,
                            )
                            .await;
                            continue;
                        }
                        // PP1 review (every host, switch on or off): a nested `request` is
                        // read only as a JSON object. Another form (an array is read by serde
                        // as a positional struct) would escape the connection-job stamp below
                        // and bill a job the gates never saw (FT1 D7 on a vault host).
                        if crate::api::handlers::plaintext_request_not_an_object(&json_msg) {
                            warn!("WebSocket inference request refused: the request member is not a JSON object");
                            let (frame, ended) = crate::api::handlers::unreadable_request_frames(
                                session_id.as_deref(),
                                json_msg.get("id"),
                                "the request member must be a JSON object",
                            );
                            let _ = ws_sender
                                .send(axum::extract::ws::Message::Text(frame.to_string()))
                                .await;
                            let _ = ws_sender
                                .send(axum::extract::ws::Message::Text(ended.to_string()))
                                .await;
                            continue;
                        }
                        // PP1 (PP-D6, B2/B3, R2/R3): under the switch, a plaintext frame
                        // that would bill ANY job is refused, judged on the job the steps
                        // below would bill (a numeric session_id included), before the
                        // frame is adopted, counted as a turn or passed to the deposit gate.
                        if server.payer_proof_required() {
                            if let Some(jid) = crate::api::payer_proof_gate::plaintext_billed_job(
                                &json_msg,
                                job_id,
                                session_id.as_deref(),
                                server.serves_vault_money(),
                            ) {
                                warn!(
                                    "[PP1] job {}: plaintext {} refused: {}",
                                    jid,
                                    json_msg["type"],
                                    crate::api::payer_proof_gate::REFUSED
                                );
                                let frames =
                                    crate::api::payer_proof_gate::plaintext_prompt_refusal_frames(
                                        session_id.as_deref(),
                                        json_msg.get("id"),
                                    );
                                for frame in frames {
                                    let _ = ws_sender
                                        .send(axum::extract::ws::Message::Text(frame.to_string()))
                                        .await;
                                }
                                continue;
                            }
                        }
                        // DEPRECATED: Plaintext prompt/inference (Phase 6.2.1, Sub-phase 5.4)
                        // SDK v6.2+ uses encryption by default. Plaintext is a fallback for clients with `encryption: false`.
                        warn!(
                            "⚠️ DEPRECATED: Plaintext {} message detected for session_id: {:?}. \
                            Encryption is strongly recommended for privacy and security. \
                            Update your SDK to use encrypted_message or enable encryption: true in session options.",
                            json_msg["type"], session_id
                        );

                        // Extract message ID for response correlation
                        let message_id = json_msg.get("id").cloned();

                        // Extract job_id from messages if not already set. NOT on a vault
                        // host (FT1 D7): there the connection's job comes only from a
                        // gate-passed init (and the guard above has already refused None).
                        if job_id.is_none() && !server.serves_vault_money() {
                            // Try to get job_id (Rust) or jobId (SDK/contracts)
                            job_id = json_msg["job_id"]
                                .as_u64()
                                .or_else(|| {
                                    json_msg["job_id"]
                                        .as_str()
                                        .and_then(|s| s.parse::<u64>().ok())
                                })
                                .or_else(|| json_msg["jobId"].as_u64())
                                .or_else(|| {
                                    json_msg["jobId"]
                                        .as_str()
                                        .and_then(|s| s.parse::<u64>().ok())
                                });

                            register_connection_job(&server, &mut connection_job, job_id);
                            if let Some(adopted) = job_id {
                                info!(
                                    "📋 Got job_id from {} message: {:?}",
                                    json_msg["type"], job_id
                                );
                                // SCI-C D15: this frame is chat work on the adopted job.
                                server.job_work().note_other_work(adopted);
                            }
                        }

                        // Log the message for debugging
                        info!(
                            "💬 {} message received with job_id: {:?}, message_id: {:?}",
                            json_msg["type"], job_id, message_id
                        );

                        // Build InferenceRequest from either prompt or inference message
                        let mut request_value = if json_msg["type"] == "prompt" {
                            // For prompt messages, use the nested request object if available
                            if json_msg.get("request").is_some() {
                                // SDK sends a nested request object with all parameters
                                json_msg["request"].clone()
                            } else {
                                // Fallback: build request from message fields
                                json!({
                                    "model": json_msg["model"].as_str().unwrap_or("tiny-vicuna"),
                                    "prompt": json_msg["prompt"].as_str().unwrap_or(""),
                                    "job_id": job_id,
                                    "session_id": session_id.clone(),
                                    "max_tokens": crate::api::handlers::resolve_max_tokens(&serde_json::Value::Null, &json_msg),
                                    "temperature": json_msg["temperature"].as_f64().unwrap_or(0.7),
                                    "stream": json_msg["stream"].as_bool().unwrap_or(true),
                                    "thinking": json_msg["thinking"].as_str()
                                })
                            }
                        } else {
                            // For inference messages, use the nested request object.
                            json_msg["request"].clone()
                        };
                        // Whose job id wins, stated ONCE for this branch: the
                        // CONNECTION's, never the wire's. A `prompt` frame has always
                        // been pinned; on a vault host an `inference` frame is too
                        // (FT1 D7) — a verbatim clone let a wire-named job ride past
                        // the guard. The no-nested-request fallback above already
                        // carries these two values, so re-stamping it changes nothing,
                        // and a non-object request has no fields to stamp.
                        if json_msg["type"] == "prompt" || server.serves_vault_money() {
                            if let Some(obj) = request_value.as_object_mut() {
                                obj.insert("job_id".to_string(), json!(job_id));
                                obj.insert("session_id".to_string(), json!(session_id));
                            }
                        }
                        // 8.63.0: the job this request bills, once settled, as the
                        // gate above for the connection's job (a job adopted from
                        // this frame, or an `inference` request's own job_id).
                        // The core's own rule (`request_job`), job_id then session id.
                        let billed_job = crate::api::session_settled::request_job(
                            request_value.get("job_id").and_then(|v| {
                                v.as_u64()
                                    .or_else(|| v.as_str().and_then(|s| s.parse::<u64>().ok()))
                            }),
                            request_value.get("session_id").and_then(|v| v.as_str()),
                        )
                        // PP1 review: and the job the core will bill by its typed read
                        // (`jobId`, the alias of `job_id`, included), so no request
                        // reaches the core on a job these gates did not see.
                        .or_else(|| crate::api::handlers::request_value_billed_job(&request_value))
                        .or(job_id);
                        // CT1 D9: the turn is counted in the same step as the settled test, and
                        // the guard lives to the end of this message (declared outside the gate's
                        // block), so a completion decided meanwhile waits for the reply.
                        let mut _turn_in_flight: Option<crate::api::session_settled::TurnInFlight> = None;
                        if let Some(jid) = billed_job {
                            let entered = settled.enter_turn(jid);
                            if let Ok(turn) = entered {
                                _turn_in_flight = Some(turn);
                            } else {
                                send_session_settled_refusal(
                                    &mut ws_sender,
                                    session_id.as_deref(),
                                    json_msg.get("id"),
                                    json_msg.get("requestId"),
                                    jid,
                                    true,
                                )
                                .await;
                                continue;
                            }
                        }
                        // DX1 (plan D2): a turn the deposit cannot pay is refused before any
                        // work, on the job the request bills. Leaving the iteration drops the
                        // turn guard, as the settled refusal does.
                        if let Some(jid) = billed_job {
                            if let Some(refusal) = deposit_gate_refusal(&server, jid).await {
                                send_deposit_refusal(
                                    &mut ws_sender,
                                    session_id.as_deref(),
                                    json_msg.get("id"),
                                    json_msg.get("requestId"),
                                    jid,
                                    refusal,
                                    None,
                                )
                                .await;
                                continue;
                            }
                        }

                        // Vision pre-processing for plaintext messages (v8.15.3+)
                        // Refuse BEFORE the vision sidecar and its on-chain token
                        // tracking (round-3 R3-3).
                        if let Some(reason) = server.serve_back_refusal(&session_adapter).await {
                            // Round-4 F-R4-1: correlate and close the stream, as
                            // the path this gate displaced did.
                            let mut frame = json!({
                                "type": "error",
                                "code": "LORA_NOT_STAGED",
                                "message": reason,
                                "session_id": session_id.clone(),
                            });
                            let mut ended = json!({
                                "type": "stream_end",
                                "reason": "error",
                                "tokens_used": 0,
                            });
                            if let Some(msg_id) = json_msg.get("id") {
                                frame["id"] = msg_id.clone();
                                ended["id"] = msg_id.clone();
                            }
                            if ws_sender
                                .send(axum::extract::ws::Message::Text(frame.to_string()))
                                .await
                                .is_err()
                            {
                                break;
                            }
                            let _ = ws_sender
                                .send(axum::extract::ws::Message::Text(ended.to_string()))
                                .await;
                            continue;
                        }

                        // D21: images on the frame or in its nested request are read or
                        // the message is refused here, before inference, nothing billed.
                        let mut vlm_tokens_used: u64 = 0;
                        // The frame's list wins; the nested request's is used only
                        // when the frame carries none (a client mirroring both is
                        // read and billed once).
                        let mut carried_imgs =
                            crate::api::image_input::carried_images(json_msg.get("images"));
                        if carried_imgs.is_empty() {
                            carried_imgs = crate::api::image_input::carried_images(
                                request_value.get("images"),
                            );
                        }
                        // NV4 (plan D13): a host whose model reads images itself never
                        // takes them on a plaintext path
                        if let Some(refusal) = crate::api::native_turn::plaintext_refusal(
                            server.native_image_host().await,
                            carried_imgs.len(),
                        ) {
                            if !send_image_refusal(
                                &mut ws_sender,
                                &refusal,
                                session_id.as_deref(),
                                json_msg.get("id"),
                            )
                            .await
                            {
                                break;
                            }
                            continue;
                        }
                        // TC1 (plan D5, contract section 5): `messages` and `tools`
                        // are taken only inside an encrypted session.
                        if crate::api::tool_calling::request::is_messages_request(&request_value)
                            || crate::api::tool_calling::request::is_messages_request(&json_msg)
                        {
                            let refusal = crate::api::tool_calling::serve::TurnRefusal::encrypted_sessions_only();
                            warn!(
                                "{}: plaintext chat turn with messages or tools; refused (encrypted sessions only)",
                                refusal.code
                            );
                            if !send_tool_refusal(
                                &mut ws_sender,
                                &refusal,
                                session_id.as_deref(),
                                json_msg.get("id"),
                            )
                            .await
                            {
                                break;
                            }
                            continue;
                        }
                        // Q4 (plan D10a): a `qwen4` host refuses a conversation that carries
                        // tools, in the prompt or (Q4.6 F3) in the client's
                        // `conversation_context`, before any image is read or prompt built.
                        // A context that does not parse here fails the request's own parse
                        // below, unserved.
                        let client_context: Vec<crate::job_processor::Message> = request_value
                            .get("conversation_context")
                            .and_then(|v| serde_json::from_value(v.clone()).ok())
                            .unwrap_or_default();
                        if let Some(refusal) = crate::api::image_input::tool_calling_refusal(
                            request_value
                                .get("prompt")
                                .and_then(|v| v.as_str())
                                .unwrap_or(""),
                            &client_context,
                        ) {
                            warn!(
                                "{}: plaintext chat turn refused (a qwen4 host, a conversation that carries tools)",
                                refusal.code()
                            );
                            if !send_image_refusal(
                                &mut ws_sender,
                                &refusal,
                                session_id.as_deref(),
                                json_msg.get("id"),
                            )
                            .await
                            {
                                break;
                            }
                            continue;
                        }
                        let request_value = if carried_imgs.is_empty() {
                            request_value
                        } else {
                            info!(
                                "Found {} image(s) in plaintext message, routing to VLM sidecar",
                                carried_imgs.len()
                            );
                            let prompt = request_value
                                .get("prompt")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .to_string();
                            match read_images_and_bill(
                                &server,
                                &carried_imgs,
                                &prompt,
                                job_id,
                                None,
                            )
                            .await
                            {
                                Ok((augmented, vlm_tokens)) => {
                                    vlm_tokens_used = vlm_tokens;
                                    let mut rv = request_value;
                                    rv["prompt"] = serde_json::Value::String(augmented);
                                    rv
                                }
                                Err(refusal) => {
                                    if !send_image_refusal(
                                        &mut ws_sender,
                                        &refusal,
                                        session_id.as_deref(),
                                        json_msg.get("id"),
                                    )
                                    .await
                                    {
                                        break;
                                    }
                                    continue;
                                }
                            }
                        };

                        // Field names and sizes only: the request carries the user's text (before
                        // 8.67.9 the whole request, prompt included, was logged at info).
                        info!(
                            "🔍 WebSocket inference request received: fields {:?}, prompt {} chars",
                            request_value
                                .as_object()
                                .map(|o| o.keys().cloned().collect::<Vec<_>>())
                                .unwrap_or_default(),
                            request_value
                                .get("prompt")
                                .and_then(|v| v.as_str())
                                .map(|p| p.chars().count())
                                .unwrap_or(0)
                        );

                        let parsed = serde_json::from_value::<InferenceRequest>(request_value);
                        if let Err(e) = &parsed {
                            // Never dropped in silence (before 8.67.8 the client got no reply and
                            // waited out its timeout). The detail goes to the client only: a serde
                            // message can quote a value, so it stays out of the log.
                            warn!("WebSocket inference request refused: a field is missing or has the wrong type");
                            let (frame, ended) = crate::api::handlers::unreadable_request_frames(
                                session_id.as_deref(),
                                json_msg.get("id"),
                                &e.to_string(),
                            );
                            let timeout =
                                crate::api::websocket::chat_write::chat_ws_write_timeout();
                            if !crate::api::websocket::chat_write::send_chat_frame(
                                &mut ws_sender,
                                axum::extract::ws::Message::Text(frame.to_string()),
                                timeout,
                                &mut liveness,
                                None,
                            )
                            .await
                            {
                                break;
                            }
                            let _ = crate::api::websocket::chat_write::send_chat_frame(
                                &mut ws_sender,
                                axum::extract::ws::Message::Text(ended.to_string()),
                                timeout,
                                &mut liveness,
                                None,
                            )
                            .await;
                            continue;
                        }
                        if let Ok(request) = parsed {
                            // Update tracked job_id if not already set (never on a vault host, FT1 D7)
                            if let Some(req_job_id) = request.job_id {
                                if job_id.is_none() && !server.serves_vault_money() {
                                    job_id = Some(req_job_id);
                                    register_connection_job(&server, &mut connection_job, job_id);
                                    // SCI-C D15: this prompt is chat work on the adopted job.
                                    server.job_work().note_other_work(req_job_id);
                                    did_work = true;
                                }
                            }

                            // The cancel flag of this turn (SI1: the current scope's key)
                            let cancel_flag = if let Some(ref current) = scope {
                                let store = server.session_store.read().await;
                                if let Some(session) = store.get_session(current.key.as_str()).await {
                                    // CC1: this turn's OWN flag (never the previous turn's, never reset).
Some(session.turn_cancel.begin_turn())
                                } else {
                                    None
                                }
                            } else {
                                None
                            };

                            // NP2: the proof key of the session THIS request names (this connection's
                            // key for it), chosen before `request` moves into the call
                            let proof_key = server
                                .proof_session_key_for_request(connection_keys.conn_id(), &request)
                                .await;
                            // Handle streaming inference
                            match server
                                .handle_streaming_request(
                                    request,
                                    "ws-client".to_string(),
                                    cancel_flag.clone(),
                                    None,
                                    false,
                                    session_adapter.clone(),
                                    proof_key,
                                )
                                .await
                            {
                                Ok((mut receiver, mut result_rx)) => {
                                    let mut total_tokens = 0u64;

                                    liveness.touch();
                                    loop {
                                        let response = tokio::select! {
                                            biased;
                                            resp = receiver.recv() => {
                                                match resp {
                                                    Some(r) => {
                                                        liveness.note_write();
                                                        r
                                                    }
                                                    None => break,
                                                }
                                            }
                                            ws_msg = ws_receiver.next() => {
                                                if ws_msg.is_some() {
                                                    liveness.touch();
                                                }
                                                match ws_msg {
                                                    Some(Ok(axum::extract::ws::Message::Text(text))) => {
                                                        if let Ok(cj) = serde_json::from_str::<serde_json::Value>(&text) {
                                                            if cj["type"] == "stream_cancel" {
                                                                if let Some(ref flag) = cancel_flag {
                                                                    flag.store(true, std::sync::atomic::Ordering::Release);
                                                                }
                                                                info!("🛑 stream_cancel during plaintext streaming");
                                                                let mut end_msg = json!({"type": "stream_end", "reason": "cancelled", "tokens_used": total_tokens, "finish_reason": "cancelled"});
// CC1 (plan D2): image reading billed before generation stays billed; say so here too.
if vlm_tokens_used > 0 { end_msg["vlm_tokens"] = json!(vlm_tokens_used); }
                                                                if let Some(ref sid) = session_id { end_msg["session_id"] = json!(sid); }
// CL1 (plan A2): the job this turn's gate and count use; the cancel path's order is unchanged.
crate::api::deposit_guard::apply_tokens_left(&mut end_msg, deposit_tokens_left_for(&server, billed_job).await);
                                                                crate::api::websocket::chat_write::send_chat_frame(&mut ws_sender, axum::extract::ws::Message::Text(end_msg.to_string()), crate::api::websocket::chat_write::chat_ws_write_timeout(), &mut liveness, cancel_flag.as_deref()).await;
                                                                break;
                                                            }
                                                        }
                                                        continue;
                                                    }
                                                    Some(Ok(axum::extract::ws::Message::Close(_))) | None => {
                                                        liveness.mark_dead();
// CC1 (plan D3): a closed socket stops generation, as stream_cancel does.
if let Some(ref flag) = cancel_flag { flag.store(true, std::sync::atomic::Ordering::Release); }
                                                        break;
                                                    }
                                                    _ => continue,
                                                }
                                            }
                                            // SCI-C D16: the connection's liveness rule.
                                            _ = tokio::time::sleep_until(liveness.deadline()) => {
                                                if !liveness.on_deadline(&mut ws_sender).await {
                                                    // A dead peer stops generation, as stream_cancel does.
                                                    if let Some(ref flag) = cancel_flag {
                                                        flag.store(true, std::sync::atomic::Ordering::Release);
                                                    }
                                                    break;
                                                }
                                                continue;
                                            }
                                        };
                                        {
                                            // CC1 (plan D3): a frame is counted AFTER it was written (below).

                                            let mut ws_msg = json!({
                                                "type": "stream_chunk",
                                                "content": response.content,
                                                "tokens": response.tokens,
                                            });

                                            // Include message ID if present for correlation
                                            if let Some(ref msg_id) = message_id {
                                                ws_msg["id"] = msg_id.clone();
                                            }

                                            if !crate::api::websocket::chat_write::send_chat_frame(&mut ws_sender, axum::extract::ws::Message::Text(ws_msg.to_string()), crate::api::websocket::chat_write::chat_ws_write_timeout(), &mut liveness, cancel_flag.as_deref()).await {
                                                break;
                                            }

// CC1 (plan D1, D3): written, so counted here and confirmed to the producer.
if response.tokens > 0 {
    total_tokens += response.tokens as u64;
}
if let Some(receipt) = response.receipt.as_ref() {
    receipt.confirm();
}

                                            if response.finish_reason.is_some() {
                                                let mut end_msg = json!({"type": "stream_end", "reason": "complete", "tokens_used": total_tokens});

                                                // Include message ID in end message too
                                                if let Some(ref msg_id) = message_id {
                                                    end_msg["id"] = msg_id.clone();
                                                }
                                                if vlm_tokens_used > 0 {
                                                    end_msg["vlm_tokens"] = json!(vlm_tokens_used);
                                                }
                                                // Add usage and finish_reason from inference result (v8.21.0)
                                                if let Ok(meta) = result_rx.try_recv() {
                                                    end_msg["finish_reason"] =
                                                        json!(&meta.finish_reason);
                                                    if let Some(ref cu) = meta.context_usage {
                                                        end_msg["usage"] = json!({
                                                            "prompt_tokens": cu.prompt_tokens,
                                                            "completion_tokens": cu.completion_tokens,
                                                            "total_tokens": cu.total_tokens,
                                                            "context_window_size": cu.context_window_size
                                                        });
                                                    }
                                                }
                                                // DX1 (plan D8): a reply cut by the deposit says so here, whatever
                                                // the engine's result says and also when it has not arrived.
                                                crate::api::deposit_guard::apply_deposit_mark(&mut end_msg, response.deposit_stop);
                                                // CL1 (plan A2): the host's figure, under the job this turn's gate and count use.
                                                crate::api::deposit_guard::apply_tokens_left(&mut end_msg, deposit_tokens_left_for(&server, billed_job).await);

                                                crate::api::websocket::chat_write::send_chat_frame(&mut ws_sender, axum::extract::ws::Message::Text(end_msg.to_string()), crate::api::websocket::chat_write::chat_ws_write_timeout(), &mut liveness, cancel_flag.as_deref()).await;
                                                break;
                                            }
                                        } // close tokio::select! response block
                                    } // close loop
// CC1 (plan D1a): frames still queued lose their receipts, and the turn is counted
// before anything else (a stored turn, a completion) can follow.
receiver.settle().await;

                                    // Log total tokens tracked for this session
                                    if total_tokens > 0 {
                                        info!("📊 WebSocket session complete - Total tokens tracked for job {:?}: {}",
                                              job_id, total_tokens);
                                    }
                                }
                                Err(e) => {
                                    let error_str = e.to_string();
                                    let mut error_msg = if error_str
                                        .contains("exceeds context window")
                                    {
                                        let mut em = json!({
                                            "type": "error",
                                            "code": "TOKEN_LIMIT_EXCEEDED",
                                            "message": error_str,
                                        });
                                        if let Some(start) = error_str.find("Prompt (") {
                                            let after = &error_str[start + 8..];
                                            if let Some(end) = after.find(" tokens)") {
                                                if let Ok(pt) = after[..end].parse::<u64>() {
                                                    em["prompt_tokens"] = json!(pt);
                                                }
                                            }
                                        }
                                        if let Some(start) = error_str.find("context window (") {
                                            let after = &error_str[start + 16..];
                                            if let Some(end) = after.find(" tokens)") {
                                                if let Ok(cw) = after[..end].parse::<u64>() {
                                                    em["context_window_size"] = json!(cw);
                                                }
                                            }
                                        }
                                        em
                                    } else {
                                        json!({
                                            "type": "error",
                                            // Round-2 F-D(ii), as above.
                                            "code": "INFERENCE_FAILED",
                                            "message": error_str,
                                            "error": error_str
                                        })
                                    };

                                    // Include message ID in error message
                                    if let Some(ref msg_id) = message_id {
                                        error_msg["id"] = msg_id.clone();
                                    }

                                    crate::api::websocket::chat_write::send_chat_frame(
                                        &mut ws_sender,
                                        axum::extract::ws::Message::Text(error_msg.to_string()),
                                        crate::api::websocket::chat_write::chat_ws_write_timeout(),
                                        &mut liveness,
                                        None,
                                    )
                                    .await;

                                    // CRITICAL: Send stream_end even on error so SDK knows stream is done
                                    let mut stream_end_msg = json!({"type": "stream_end", "reason": "error", "tokens_used": 0});
                                    if let Some(ref msg_id) = message_id {
                                        stream_end_msg["id"] = msg_id.clone();
                                    }
                                    crate::api::websocket::chat_write::send_chat_frame(
                                        &mut ws_sender,
                                        axum::extract::ws::Message::Text(
                                            stream_end_msg.to_string(),
                                        ),
                                        crate::api::websocket::chat_write::chat_ws_write_timeout(),
                                        &mut liveness,
                                        None,
                                    )
                                    .await;
                                }
                            }
                        }
                    }

                    // Handle RAG uploadVectors message (Phase 3.4)
                    if json_msg["type"] == "uploadVectors" {
                        info!(
                            "📤 uploadVectors message received, WS session_id={:?}",
                            session_id
                        );
                        // SI1 (SI-D4): documents belong to a session on THIS
                        // connection; with none the frame is refused. No shared store.
                        let Some(vector_scope) = scope.clone() else {
                            error!("🚫 SESSION_AUTH_DENIED (uploadVectors): no session on this connection");
                            let denied = crate::api::session_scope::no_session_denial(&json_msg);
                            if ws_sender
                                .send(axum::extract::ws::Message::Text(denied.to_string()))
                                .await
                                .is_err()
                            {
                                break;
                            }
                            continue;
                        };
                        let label = vector_scope
                            .label
                            .clone()
                            .unwrap_or_else(|| "unknown".to_string());

                        match serde_json::from_value::<
                            crate::api::websocket::message_types::UploadVectorsRequest,
                        >(json_msg.clone())
                        {
                            Ok(request) => {
                                // Get or create session with RAG enabled (SI1: by the scope's key)
                                let sid = vector_scope.key.as_str().to_string();
                                info!("📤 uploadVectors using session: {}", label);

                                // Use the new helper method
                                let rag_session = {
                                    let mut store = server.session_store.write().await;
                                    match store
                                        .get_or_create_rag_session(sid.clone(), 100_000)
                                        .await
                                    {
                                        Ok(sess) => {
                                            info!("✅ Session ready with RAG enabled: {}", label);
                                            sess
                                        }
                                        Err(e) => {
                                            error!("Failed to create RAG session: {}", e);
                                            let error_msg = json!({
                                                "type": "error",
                                                "error": format!("Failed to create RAG session: {}", e)
                                            });
                                            if ws_sender
                                                .send(axum::extract::ws::Message::Text(
                                                    error_msg.to_string(),
                                                ))
                                                .await
                                                .is_err()
                                            {
                                                break;
                                            }
                                            continue;
                                        }
                                    }
                                };

                                let rag_session_arc = Arc::new(std::sync::Mutex::new(rag_session));

                                // Call the RAG handler
                                match crate::api::websocket::handlers::rag::handle_upload_vectors(
                                    &rag_session_arc,
                                    request,
                                ) {
                                    Ok(response) => {
                                        match serde_json::to_string(&response) {
                                            Ok(response_json) => {
                                                info!("✅ uploadVectors response: {} uploaded, {} rejected",
                                                      response.uploaded, response.rejected);
                                                if ws_sender
                                                    .send(axum::extract::ws::Message::Text(
                                                        response_json,
                                                    ))
                                                    .await
                                                    .is_err()
                                                {
                                                    error!("Failed to send uploadVectors response");
                                                    break;
                                                }
                                            }
                                            Err(e) => {
                                                error!("Failed to serialize uploadVectors response: {}", e);
                                            }
                                        }
                                    }
                                    Err(e) => {
                                        error!("uploadVectors handler error: {}", e);
                                        let error_msg = json!({
                                            "type": "error",
                                            "error": format!("Upload vectors failed: {}", e)
                                        });
                                        if ws_sender
                                            .send(axum::extract::ws::Message::Text(
                                                error_msg.to_string(),
                                            ))
                                            .await
                                            .is_err()
                                        {
                                            break;
                                        }
                                    }
                                }
                            }
                            Err(e) => {
                                error!("Invalid uploadVectors request: {}", e);
                                let error_msg = json!({
                                    "type": "error",
                                    "error": format!("Invalid uploadVectors request: {}", e)
                                });
                                if ws_sender
                                    .send(axum::extract::ws::Message::Text(error_msg.to_string()))
                                    .await
                                    .is_err()
                                {
                                    break;
                                }
                            }
                        }
                    }

                    // Handle RAG searchVectors message (Phase 3.4)
                    if json_msg["type"] == "searchVectors" {
                        info!(
                            "🔍 searchVectors message received, WS session_id={:?}",
                            session_id
                        );
                        // SI1 (SI-D4): documents belong to a session on THIS
                        // connection; with none the frame is refused. No shared store.
                        let Some(vector_scope) = scope.clone() else {
                            error!("🚫 SESSION_AUTH_DENIED (searchVectors): no session on this connection");
                            let denied = crate::api::session_scope::no_session_denial(&json_msg);
                            if ws_sender
                                .send(axum::extract::ws::Message::Text(denied.to_string()))
                                .await
                                .is_err()
                            {
                                break;
                            }
                            continue;
                        };
                        let label = vector_scope
                            .label
                            .clone()
                            .unwrap_or_else(|| "unknown".to_string());

                        match serde_json::from_value::<
                            crate::api::websocket::message_types::SearchVectorsRequest,
                        >(json_msg.clone())
                        {
                            Ok(request) => {
                                // Get existing session with RAG (SI1: by the scope's key)
                                let sid = vector_scope.key.as_str().to_string();
                                info!("🔍 searchVectors using session: {}", label);

                                // Get session from store
                                let rag_session = {
                                    let store = server.session_store.read().await;
                                    match store.get_session(&sid).await {
                                        Some(sess) => {
                                            info!("✅ Found session for search: {}", label);
                                            if sess.get_vector_store().is_none() {
                                                warn!(
                                                    "⚠️  Session {} exists but RAG not enabled!",
                                                    label
                                                );
                                                let error_msg = json!({
                                                    "type": "error",
                                                    "error": format!("Session {} found but RAG not enabled. Upload vectors first.", label)
                                                });
                                                if ws_sender
                                                    .send(axum::extract::ws::Message::Text(
                                                        error_msg.to_string(),
                                                    ))
                                                    .await
                                                    .is_err()
                                                {
                                                    break;
                                                }
                                                continue;
                                            }
                                            sess
                                        }
                                        None => {
                                            error!("❌ Session {} not found for search!", label);
                                            let error_msg = json!({
                                                "type": "error",
                                                "error": format!("Session {} not found. Upload vectors first.", label)
                                            });
                                            if ws_sender
                                                .send(axum::extract::ws::Message::Text(
                                                    error_msg.to_string(),
                                                ))
                                                .await
                                                .is_err()
                                            {
                                                break;
                                            }
                                            continue;
                                        }
                                    }
                                };

                                let rag_session_arc = Arc::new(std::sync::Mutex::new(rag_session));

                                // Call the RAG handler
                                match crate::api::websocket::handlers::rag::handle_search_vectors(
                                    &rag_session_arc,
                                    request,
                                ) {
                                    Ok(response) => {
                                        match serde_json::to_string(&response) {
                                            Ok(response_json) => {
                                                info!("✅ searchVectors response: {} results in {:.2}ms",
                                                      response.results.len(), response.search_time_ms);
                                                if ws_sender
                                                    .send(axum::extract::ws::Message::Text(
                                                        response_json,
                                                    ))
                                                    .await
                                                    .is_err()
                                                {
                                                    error!("Failed to send searchVectors response");
                                                    break;
                                                }
                                            }
                                            Err(e) => {
                                                error!("Failed to serialize searchVectors response: {}", e);
                                            }
                                        }
                                    }
                                    Err(e) => {
                                        error!("searchVectors handler error: {}", e);
                                        let error_msg = json!({
                                            "type": "error",
                                            "error": format!("Search vectors failed: {}", e)
                                        });
                                        if ws_sender
                                            .send(axum::extract::ws::Message::Text(
                                                error_msg.to_string(),
                                            ))
                                            .await
                                            .is_err()
                                        {
                                            break;
                                        }
                                    }
                                }
                            }
                            Err(e) => {
                                error!("Invalid searchVectors request: {}", e);
                                let error_msg = json!({
                                    "type": "error",
                                    "error": format!("Invalid searchVectors request: {}", e)
                                });
                                if ws_sender
                                    .send(axum::extract::ws::Message::Text(error_msg.to_string()))
                                    .await
                                    .is_err()
                                {
                                    break;
                                }
                            }
                        }
                    }
                }
            }
            Ok(axum::extract::ws::Message::Ping(data)) => {
                if ws_sender
                    .send(axum::extract::ws::Message::Pong(data))
                    .await
                    .is_err()
                {
                    break;
                }
            }
            Ok(axum::extract::ws::Message::Close(frame)) => {
                info!("📴 WebSocket closed by client - Close frame: {:?}", frame);
                info!(
                    "🔍 Current tracked job_id: {:?}, session_id: {:?}",
                    job_id, session_id
                );
                break;
            }
            Err(e) => {
                info!(
                    "⚠️ WebSocket error: {} - job_id: {:?}, session_id: {:?}",
                    e, job_id, session_id
                );
                break;
            }
            _ => {}
        }
    }

    // CRITICAL FIX: Trigger settlement on disconnect
    info!("🔚 WebSocket connection ended - Checking for settlement...");
    info!("   Session ID: {:?}", session_id);
    info!("   Job ID: {:?}", job_id);
    info!("   Chain ID: {:?}", chain_id);

    // T5.3 / interface E.2: "unloaded at session end". Runs on EVERY close,
    // before the settlement branch, so a session that never carried a job_id
    // still has its private weights deleted. A stage still in flight is
    // flagged rather than dropped; that stage deletes its own bytes.
    if let Some(sid) = &staged_sid {
        let deps = server.training_deps.read().await.clone();
        if let Some(deps) = deps {
            deps.adapters.evict(sid).await;
        }
    }

    // Cancel background vector loading task if active (Phase 5). SI1 (SI-D3):
    // the current scope's own state, never a session named on the wire.
    if let Some(current) = &scope {
        let store = server.session_store.read().await;
        if let Some(session) = store.get_session(current.key.as_str()).await {
            // Cancel the background task
            session.cancel_token.cancel();
            info!(
                "🛑 Cancelled background vector loading task for session: {:?}",
                current.label
            );
        }
    }

    // SI1 (SI-D3): this connection's OWN state (connection-owned keys) goes
    // with it, before the fetch-only return below. A signer's key stays: the
    // owner's other connections and reconnects use it, and it goes when the
    // node decides to settle its job (SI-D7).
    {
        let mut owned: Vec<crate::api::session_scope::StateKey> = scopes
            .values()
            .chain(scope.iter())
            .map(|s| s.key.clone())
            .filter(|k| !k.is_signer())
            .collect();
        owned.sort_by(|a, b| a.as_str().cmp(b.as_str()));
        owned.dedup();
        if !owned.is_empty() {
            let store = server.session_store.read().await;
            for key in &owned {
                let _ = store.remove_session(key.as_str()).await;
            }
            info!("🧹 {} connection-owned session state(s) removed at close", owned.len());
        }
    }

    register_connection_job(
        &server,
        &mut connection_job,
        if fetch_only { None } else { job_id },
    );

    // SCI-C D19(e): a connection that only fetched stored results never
    // carried its job, so its close is not a completion owner.
    if fetch_only {
        info!(
            "[SCI-C] fetch-only connection for job {:?} closed; no completion",
            job_id
        );
        return;
    }

    if let Some(jid) = job_id {
        info!("\n🚨 WEBSOCKET DISCONNECTED - STARTING SETTLEMENT PROCESS");
        info!("   Job ID from WebSocket session: {}", jid);
        info!("   Session ID: {:?}", session_id);
        info!("   Chain ID: {:?}", chain_id);

        // SCI-C D15: completion belongs to the job. Leave it to whatever still
        // carries the job: work in flight completes it when the work ends, and
        // another live connection completes it when that one closes.
        let job_state = connection_job.close().map(|(_, state)| state).unwrap_or(
            crate::api::job_work::JobState {
                work_in_flight: 0,
                other_connections: 0,
            },
        );
        if !job_state.completes_on_close() {
            info!(
                "[SCI-C] job {}: {} unit(s) of work in flight, {} other connection(s); completion left to them",
                jid, job_state.work_in_flight, job_state.other_connections
            );
            return;
        }

        // M1 economics: an LTX proof in flight means completing NOW would
        // settle at 0 tokens under a rendering/submitting clip. Defer — the
        // finishing generation task (single-exit cleanup) owns completion.
        // LLM-only sessions have no LTX entry and never defer.
        if server.ltx_tracker().defer_completion(jid).await {
            info!(
                "[WS-BG] ⏸ LTX proof in flight for job {} — completion deferred to the \
                 generation task",
                jid
            );
            return;
        }

        // RG1 (plan D1, D2): a card chat whose last connection closed without
        // leaving on purpose is held for the close grace, so that its page can
        // join it again. Every other close completes now, as before.
        let leaving = ws_receiver.signs();
        if crate::api::reload_grace::close_may_be_held(vault_client.is_some(), leaving.on_purpose()) {
            match server.job_work().hold_after_last_close(jid) {
                crate::api::job_work::CloseHold::Held => {
                    info!(
                        "[RG1] job {}: card chat's last connection closed ({}); held {}s for its page to join again",
                        jid,
                        leaving.reason(),
                        server.job_work().close_grace_secs()
                    );
                    return;
                }
                crate::api::job_work::CloseHold::Taken => {
                    info!(
                        "[RG1] job {}: closed ({}); a connection or work holds the job now, completion left to it",
                        jid,
                        leaving.reason()
                    );
                    return;
                }
                crate::api::job_work::CloseHold::No(why) => {
                    info!(
                        "[RG1] job {}: closed ({}); not held ({:?}), settling now",
                        jid,
                        leaving.reason(),
                        why
                    );
                }
            }
        } else {
            info!(
                "[RG1] job {}: closed ({}); {}, settling now",
                jid,
                leaving.reason(),
                if vault_client.is_some() {
                    "a card session left on purpose"
                } else {
                    "not a card session"
                }
            );
        }
        complete_after_last_close(&server.checkpoint_manager, &server.ltx_tracker, jid).await;
    } else {
        info!("ℹ️ WebSocket closed without job_id - no settlement needed");
        info!("   Session might not have been properly initialized");
        info!("   Ensure SDK sends job_id in session_init or prompt messages");
    }
}

impl ApiServer {
    fn error_response(error: ApiError) -> Response {
        let status =
            StatusCode::from_u16(error.status_code()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        let body = error.to_response(None);

        (status, axum::response::Json(body)).into_response()
    }
}

// Add uuid to dependencies
use uuid;

/// Test server for integration tests
pub struct TestServer {
    pub port: u16,
}

pub async fn create_test_server() -> Result<TestServer> {
    // Find an available port
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();

    // Create minimal config for testing
    let config = ApiConfig {
        listen_addr: format!("127.0.0.1:{}", port),
        max_connections: 100,
        max_connections_per_ip: 10,
        request_timeout: Duration::from_secs(30),
        cors_allowed_origins: vec!["*".to_string()],
        enable_websocket: true,
        require_api_key: false,
        api_keys: vec![],
        rate_limit_per_minute: 100,
        enable_http2: false,
        enable_auto_retry: false,
        max_retries: 0,
        enable_circuit_breaker: false,
        circuit_breaker_threshold: 10,
        circuit_breaker_timeout: Duration::from_secs(60),
        enable_error_details: true,
        connection_idle_timeout: Duration::from_secs(60),
        websocket_ping_interval: Duration::from_secs(30),
        websocket_pong_timeout: Duration::from_secs(10),
        max_concurrent_streams: 100,
        connection_retry_count: 0,
        connection_retry_backoff: Duration::from_millis(100),
        enable_connection_health_checks: false,
        health_check_interval: Duration::from_secs(60),
        shutdown_timeout: Duration::from_secs(30),
    };

    // Create server and start in background
    let server = Arc::new(ApiServer::new(config).await?);

    // Note: ApiServer doesn't have a run() method yet
    // This would need to be implemented to actually start the server

    // Wait for server to start
    tokio::time::sleep(Duration::from_millis(100)).await;

    Ok(TestServer { port })
}
