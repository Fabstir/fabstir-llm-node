// Copyright (c) 2025 Fabstir
// SPDX-License-Identifier: BUSL-1.1
pub mod deposit_guard;
pub mod describe_image;
pub mod embed;
pub mod errors;
pub mod generate_image;
pub mod handlers;
pub mod history_attachments;
pub mod history_compaction;
pub mod history_summariser;
pub mod http_server;
pub mod image_input;
pub mod job_work;
pub mod moderation;
pub mod payer_proof;
pub mod payer_proof_gate;
pub mod native_turn;
pub mod native_vision;
pub mod ocr;
pub mod pool;
pub mod reload_grace;
pub mod response_formatter;
pub mod search;
pub mod server;
pub mod session_context_release;
pub mod session_history_release;
pub mod session_scope;
pub mod session_settled;
pub mod session_auth;
pub mod session_end;
pub mod streaming;
pub mod thinking_levels;
pub mod token_tracker;
pub mod tool_calling;
pub mod turn_producer;
pub mod websocket;

pub use describe_image::{describe_image_handler, DescribeImageRequest, DescribeImageResponse};
pub use embed::{embed_handler, EmbedRequest, EmbedResponse, EmbeddingResult};
pub use errors::{ApiError, ErrorResponse};
pub use generate_image::{generate_image_handler, GenerateImageRequest, GenerateImageResponse};
pub use handlers::{
    ChainInfo, ChainStatistics, ChainStatsResponse, ChainsResponse, HealthResponse,
    InferenceRequest, InferenceResponse, ModelInfo, ModelsResponse, SessionInfo,
    SessionInfoResponse, SessionStatus, TotalStatistics, UsageInfo,
};
pub use ocr::{ocr_handler, OcrRequest, OcrResponse};
pub use pool::{ConnectionPool, ConnectionStats, PoolConfig};
pub use search::{search_handler, SearchApiRequest, SearchApiResponse};
pub use server::{ApiConfig, ApiServer};
pub use streaming::StreamingResponse;
