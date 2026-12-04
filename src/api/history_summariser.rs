// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! The engine behind the history summary writer (HC1, plan D5, D6, D8).
//!
//! A summary request is an engine call of its own: one user message through
//! the host's chat template, thinking off, no owner, no adapter. It never
//! passes the billed inference path, and this file names no billing or proof
//! type on purpose.

use crate::api::history_compaction::{Generated, Summariser, SUMMARY_SEED, SUMMARY_TEMPERATURE};
use crate::inference::{InferenceRequest, LlmEngine};
use crate::utils::context::build_prompt_with_history_window;
use anyhow::{anyhow, Result};
use std::sync::Arc;
use std::time::Instant;

pub struct EngineSummariser {
    engine: Arc<LlmEngine>,
    model_id: String,
    /// Counting gives up here too: it waits for the same mutex as a request.
    deadline: Instant,
}

impl EngineSummariser {
    pub fn new(engine: Arc<LlmEngine>, model_id: String, deadline: Instant) -> Self {
        Self {
            engine,
            model_id,
            deadline,
        }
    }
}

#[async_trait::async_trait]
impl Summariser for EngineSummariser {
    async fn count_tokens(&self, text: &str) -> Result<usize> {
        let engine = self.engine.clone();
        let model_id = self.model_id.clone();
        let text = text.to_string();
        let deadline = self.deadline;
        let counts = tokio::task::spawn_blocking(move || {
            engine.count_tokens_many_until(&model_id, &[text.as_str()], deadline)
        })
        .await
        // a fixed text: a panic message must never reach a log through this
        .map_err(|_| anyhow!("the token count task stopped"))??;
        counts
            .first()
            .copied()
            .ok_or_else(|| anyhow!("no token count"))
    }

    async fn generate(
        &self,
        user_message: &str,
        max_tokens: usize,
        deadline: Instant,
    ) -> Result<Generated> {
        // the host's own template; thinking off, so the reply is the summary
        let prompt = build_prompt_with_history_window(&[], user_message, Some("disabled"));
        let (repeat_penalty, frequency_penalty, presence_penalty, _) =
            crate::inference::get_penalty_defaults();
        let request = InferenceRequest {
            model_id: self.model_id.clone(),
            prompt,
            max_tokens,
            temperature: SUMMARY_TEMPERATURE,
            top_p: 0.9,
            top_k: 40,
            repeat_penalty,
            frequency_penalty,
            presence_penalty,
            min_p: 0.0,
            seed: Some(SUMMARY_SEED),
            stop_sequences: vec![],
            stream: false,
            cancel_flag: None,
            token_sender: None,
            result_sender: None,
            images: Vec::new(),
        };
        let engine = self.engine.clone();
        // a blocking thread, as streaming generation uses: the call holds
        // the models mutex for the whole run
        let result = tokio::task::spawn_blocking(move || {
            tokio::runtime::Handle::current()
                .block_on(engine.run_inference_until(request, deadline))
        })
        .await
        .map_err(|_| anyhow!("the summary task stopped"))??;
        Ok(Generated {
            text: result.text,
            hit_limit: result.finish_reason == "length",
        })
    }
}
