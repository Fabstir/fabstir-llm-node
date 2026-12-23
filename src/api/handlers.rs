// Copyright (c) 2025 Fabstir
// SPDX-License-Identifier: BUSL-1.1
use crate::job_processor::Message;
use serde::{Deserialize, Serialize};

/// The reply cap when the client names none: 32,768 generated tokens, still clamped to the
/// context room that remains (`clamp_max_tokens_to_context`).
///
/// History: until 8.67.6 the node filled in 4,000, which cut a long reasoning pass or a
/// large tool call part-way. 8.67.7 and 8.67.8 used the whole remaining context instead,
/// which left a runaway reply (a model stuck repeating itself) bounded only by the
/// context window, up to some 120,000 tokens of GPU time on a 131k host. 32,768 matches
/// the SDK's own default (sdk-core 1.39.40) and is ample for an agent's tool call.
pub const DEFAULT_MAX_TOKENS: u32 = 32_768;

/// The value used when a client sent a `max_tokens` the node cannot read (a string, a
/// negative or fractional number): the default before 8.67.7, so such a request is never
/// given more room than it had before.
pub const UNREADABLE_MAX_TOKENS: u32 = 4_000;

fn default_max_tokens() -> u32 {
    DEFAULT_MAX_TOKENS
}

/// The `seed` for a session prompt (8.67.11): the encrypted payload's value, else the
/// outer message's, else none (a fresh random seed). Only an unsigned integer counts; any
/// other value is ignored rather than guessed at.
pub fn resolve_seed(payload: &serde_json::Value, outer: &serde_json::Value) -> Option<u64> {
    payload
        .get("seed")
        .and_then(|v| v.as_u64())
        .or_else(|| outer.get("seed").and_then(|v| v.as_u64()))
}

/// The code of a request field that has the wrong type (the existing invalid-request pair).
pub const INVALID_REQUEST: &str = "INVALID_REQUEST";

/// CC1 (plan D7): the payload's `client_held_conversation`. The client says that
/// its `prompt` is the whole conversation and that it holds it: the host adds no
/// stored history and stores nothing of the turn. Absent or `false`: today's
/// behaviour. Read from the encrypted payload only. Any value that is not a
/// boolean is an error, never a guess: a client that meant "yes" must not be
/// answered with someone else's history in front of its message.
pub fn client_held_mark(payload: &serde_json::Value) -> Result<bool, &'static str> {
    match payload.get("client_held_conversation") {
        None => Ok(false),
        Some(serde_json::Value::Bool(held)) => Ok(*held),
        Some(_) => Err("The field client_held_conversation must be true or false."),
    }
}

/// A turn's context reuse, unless the request carries a seed (8.67.12): reuse restores a
/// cached state and decodes only the new tokens, which gives slightly different numbers
/// from a full prefill, so a seeded request would not repeat its reply. Seeds ask for
/// repeatability, so such a request is computed from scratch; the session's kept context
/// is left as it was, as for an aside.
pub fn reuse_unless_seeded<T>(owner: Option<T>, seed: Option<u64>) -> Option<T> {
    if seed.is_some() {
        None
    } else {
        owner
    }
}

/// The two frames sent when a WebSocket inference request cannot be read (a field is
/// missing or has the wrong type): the error, then the stream's end, both carrying the
/// client's message id when it sent one. Before 8.67.8 such a request was dropped with
/// no reply and the client waited out its own timeout.
pub fn unreadable_request_frames(
    session_id: Option<&str>,
    message_id: Option<&serde_json::Value>,
    detail: &str,
) -> (serde_json::Value, serde_json::Value) {
    let mut error = serde_json::json!({
        "type": "error",
        "code": "INVALID_REQUEST",
        "message": format!("The inference request could not be read: {detail}"),
        "session_id": session_id,
    });
    let mut ended = serde_json::json!({
        "type": "stream_end",
        "reason": "error",
        "tokens_used": 0,
        "session_id": session_id,
    });
    if let Some(id) = message_id {
        error["id"] = id.clone();
        ended["id"] = id.clone();
    }
    (error, ended)
}

/// The `max_tokens` for a session prompt: the encrypted payload's value, else the outer
/// message's, else [`DEFAULT_MAX_TOKENS`]. `null` counts as absent. A whole number written
/// as a float (4096.0) is that number. A value the node cannot read (a string, a negative
/// or fractional number) gives [`UNREADABLE_MAX_TOKENS`]. A value too large for the
/// request type is capped; an explicit 0 is passed through for validation to refuse.
pub fn resolve_max_tokens(payload: &serde_json::Value, outer: &serde_json::Value) -> u64 {
    fn read(source: &serde_json::Value) -> Option<u64> {
        let value = source.get("max_tokens")?;
        if value.is_null() {
            return None;
        }
        if let Some(n) = value.as_u64() {
            return Some(n);
        }
        match value.as_f64() {
            Some(f) if f.is_finite() && f >= 0.0 && f.fract() == 0.0 => Some(f as u64),
            _ => Some(u64::from(UNREADABLE_MAX_TOKENS)),
        }
    }
    read(payload)
        .or_else(|| read(outer))
        .unwrap_or(u64::from(DEFAULT_MAX_TOKENS))
        .min(u64::from(u32::MAX))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InferenceRequest {
    pub model: String,
    pub prompt: String,
    /// Absent means [`DEFAULT_MAX_TOKENS`]. Before 8.67.8 the field was required here, so a
    /// REST request or an unencrypted WebSocket prompt without it failed to deserialise; the
    /// WebSocket one was dropped with no reply.
    #[serde(default = "default_max_tokens")]
    pub max_tokens: u32,
    #[serde(default = "default_temperature")]
    pub temperature: f32,
    /// The client's sampler seed, for repeatable output (8.67.11). Absent: a fresh random
    /// seed per request (8.67.10).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed: Option<u64>,
    #[serde(default)]
    pub stream: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    #[serde(default)]
    pub conversation_context: Vec<Message>,
    #[serde(skip_serializing_if = "Option::is_none", alias = "jobId")]
    pub job_id: Option<u64>, // Blockchain job ID for payment (accepts job_id or jobId)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", alias = "chainId")]
    pub chain_id: Option<u64>, // Chain ID for multi-chain support (accepts chain_id or chainId)
    /// Web search before inference (v8.7.0+).
    /// `Some(true)`: search. `Some(false)`: never search, whatever the prompt
    /// says (v8.65.2+). Absent: the streaming path may detect search intent
    /// from the prompt. A plain bool could not tell "no" from "not stated",
    /// so a client's explicit refusal used to be overridden by detection.
    #[serde(default, alias = "webSearch")]
    pub web_search: Option<bool>,
    /// Maximum number of searches to perform (default 5, max 20)
    #[serde(default = "default_max_searches", alias = "maxSearches")]
    pub max_searches: u32,
    /// Custom search queries (optional, auto-extracted from prompt if not provided)
    #[serde(skip_serializing_if = "Option::is_none", alias = "searchQueries")]
    pub search_queries: Option<Vec<String>>,
    /// Thinking/reasoning mode (v8.17.0+)
    /// Values: "enabled", "disabled", "low", "medium", "high"
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub thinking: Option<String>,
    /// SI1 (SI-D5): the key of the caller's own conversation state, a SIGNER's
    /// key. Never read from or written to JSON: only the encrypted WebSocket
    /// path sets it, on the parsed value. The core uses it, and nothing else,
    /// for the conversation backup and as the key it hands the job's tracker.
    #[serde(skip)]
    pub state_key: Option<crate::api::session_scope::StateKey>,
    /// SI1 (SI-D1): set only by the encrypted WebSocket path: `job_id` is the
    /// job of the connection or of the frame's own scope, and the session
    /// label is never read as a job. Never read from JSON.
    #[serde(skip)]
    pub job_from_scope: bool,
}

impl InferenceRequest {
    /// The job this request is billed, gated and tracked under: its
    /// `job_id`; else, on REST and the plaintext path only, the job its
    /// session label parses to (`request_job`). On the encrypted path
    /// (`job_from_scope`) never the label.
    pub fn billed_job(&self) -> Option<u64> {
        if self.job_from_scope {
            self.job_id
        } else {
            crate::api::session_settled::request_job(self.job_id, self.session_id.as_deref())
        }
    }
}

/// PP1 review: the job a plaintext request VALUE bills, read by the same
/// typed parse the core reads it with (so `jobId`, the alias of `job_id`,
/// counts). `None` when the value does not parse (it is then refused as
/// unreadable, unserved) or names no job.
pub fn request_value_billed_job(request: &serde_json::Value) -> Option<u64> {
    serde_json::from_value::<InferenceRequest>(request.clone())
        .ok()
        .and_then(|r| r.billed_job())
}

/// PP1 review: a plaintext `prompt`/`inference` frame's nested `request`
/// is read only as a JSON object. Any other JSON (an array, which serde reads
/// as a positional struct, a string, null) would escape the connection-job
/// stamp and the raw job reads, so it is refused on every host.
pub fn plaintext_request_not_an_object(frame: &serde_json::Value) -> bool {
    frame.get("request").is_some_and(|r| !r.is_object())
}

fn default_max_searches() -> u32 {
    5
}

fn default_temperature() -> f32 {
    0.7
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InferenceResponse {
    pub model: String,
    pub content: String,
    pub tokens_used: u32,
    pub finish_reason: String,
    pub request_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chain_id: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chain_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub native_token: Option<String>,
    /// Whether web search was performed (v8.7.0+)
    #[serde(skip_serializing_if = "Option::is_none", alias = "webSearchPerformed")]
    pub web_search_performed: Option<bool>,
    /// Number of search queries executed
    #[serde(skip_serializing_if = "Option::is_none", alias = "searchQueriesCount")]
    pub search_queries_count: Option<u32>,
    /// Search provider used (if search was performed)
    #[serde(skip_serializing_if = "Option::is_none", alias = "searchProvider")]
    pub search_provider: Option<String>,
    /// Context usage information (v8.21.0+)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage: Option<UsageInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UsageInfo {
    pub prompt_tokens: u32,
    pub completion_tokens: u32,
    pub total_tokens: u32,
    pub context_window_size: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelInfo {
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelsResponse {
    pub models: Vec<ModelInfo>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chain_id: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chain_name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HealthResponse {
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub issues: Option<Vec<String>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionInfo {
    pub job_id: u64,
    pub chain_id: Option<u64>,
    pub user_address: String,
    pub start_time: chrono::DateTime<chrono::Utc>,
    pub tokens_used: u64,
    pub status: SessionStatus,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum SessionStatus {
    Active,
    Completed,
    Failed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionInfoResponse {
    pub session_id: u64,
    pub chain_id: u64,
    pub chain_name: String,
    pub native_token: String,
    pub status: String,
    pub tokens_used: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChainInfo {
    pub chain_id: u64,
    pub name: String,
    pub native_token: String,
    pub rpc_url: String,
    pub contracts: crate::blockchain::ContractAddresses,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChainsResponse {
    pub chains: Vec<ChainInfo>,
    pub default_chain: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChainStatistics {
    pub chain_id: u64,
    pub chain_name: String,
    pub total_sessions: u64,
    pub active_sessions: u64,
    pub total_tokens_processed: u64,
    pub total_settlements: u64,
    pub failed_settlements: u64,
    pub average_settlement_time_ms: u64,
    pub last_activity: chrono::DateTime<chrono::Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChainStatsResponse {
    pub chains: Vec<ChainStatistics>,
    pub total: TotalStatistics,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TotalStatistics {
    pub total_sessions: u64,
    pub active_sessions: u64,
    pub total_tokens_processed: u64,
}

impl InferenceRequest {
    pub fn validate(&self) -> Result<(), crate::api::ApiError> {
        use crate::api::ApiError;

        if self.model.is_empty() {
            return Err(ApiError::ValidationError {
                field: "model".to_string(),
                message: "Model name cannot be empty".to_string(),
            });
        }

        if self.prompt.is_empty() {
            return Err(ApiError::ValidationError {
                field: "prompt".to_string(),
                message: "Prompt cannot be empty".to_string(),
            });
        }

        if self.max_tokens == 0 {
            return Err(ApiError::ValidationError {
                field: "max_tokens".to_string(),
                message: "max_tokens must be greater than 0".to_string(),
            });
        }

        if self.temperature < 0.0 || self.temperature > 2.0 {
            return Err(ApiError::ValidationError {
                field: "temperature".to_string(),
                message: "Temperature must be between 0.0 and 2.0".to_string(),
            });
        }

        if let Some(ref thinking) = self.thinking {
            let valid = ["enabled", "disabled", "low", "medium", "high"];
            if !valid.contains(&thinking.as_str()) {
                return Err(ApiError::ValidationError {
                    field: "thinking".to_string(),
                    message: format!(
                        "Invalid thinking mode '{}'. Valid: enabled, disabled, low, medium, high",
                        thinking
                    ),
                });
            }
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_thinking_field_deserializes_all_values() {
        for val in &["enabled", "high", "disabled", "low", "medium"] {
            let json = format!(
                r#"{{"model":"m","prompt":"p","max_tokens":10,"thinking":"{}"}}"#,
                val
            );
            let req: InferenceRequest = serde_json::from_str(&json).unwrap();
            assert_eq!(req.thinking.as_deref(), Some(*val));
        }
        let json = r#"{"model":"m","prompt":"p","max_tokens":10,"thinking":null}"#;
        let req: InferenceRequest = serde_json::from_str(json).unwrap();
        assert!(req.thinking.is_none());
    }

    #[test]
    fn test_thinking_field_defaults_to_none() {
        let json = r#"{"model":"m","prompt":"p","max_tokens":10}"#;
        let req: InferenceRequest = serde_json::from_str(json).unwrap();
        assert!(req.thinking.is_none());
    }

    #[test]
    fn test_thinking_field_validation_rejects_invalid() {
        let json = r#"{"model":"m","prompt":"p","max_tokens":10,"thinking":"invalid_value"}"#;
        let req: InferenceRequest = serde_json::from_str(json).unwrap();
        let err = req.validate().unwrap_err();
        assert!(format!("{:?}", err).contains("thinking"));
    }

    #[test]
    fn test_thinking_field_validation_accepts_all_valid() {
        for val in &["enabled", "disabled", "low", "medium", "high"] {
            let json = format!(
                r#"{{"model":"m","prompt":"p","max_tokens":10,"thinking":"{}"}}"#,
                val
            );
            let req: InferenceRequest = serde_json::from_str(&json).unwrap();
            assert!(
                req.validate().is_ok(),
                "validate() failed for thinking={}",
                val
            );
        }
    }
}
