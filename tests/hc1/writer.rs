// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! HC1.2: the summary writer against a fake engine (plan D5, D6).

use anyhow::{anyhow, Result};
use fabstir_llm_node::api::history_compaction::{
    summary_max_tokens, write_summary, Generated, Summariser, SummaryJob,
};
use fabstir_llm_node::job_processor::Message;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Counts a token per whitespace-separated word; answers from a script.
struct Fake {
    replies: Mutex<Vec<Result<Generated>>>,
    prompts: Mutex<Vec<String>>,
}

impl Fake {
    fn new(replies: Vec<Result<Generated>>) -> Self {
        Self {
            replies: Mutex::new(replies.into_iter().rev().collect()),
            prompts: Mutex::new(Vec::new()),
        }
    }
    fn prompts(&self) -> Vec<String> {
        self.prompts.lock().unwrap().clone()
    }
}

fn ok(text: &str) -> Result<Generated> {
    Ok(Generated {
        text: text.to_string(),
        hit_limit: false,
    })
}

#[async_trait::async_trait]
impl Summariser for Fake {
    async fn count_tokens(&self, text: &str) -> Result<usize> {
        Ok(text.split_whitespace().count())
    }
    async fn generate(
        &self,
        user_message: &str,
        _max_tokens: usize,
        deadline: Instant,
    ) -> Result<Generated> {
        if Instant::now() >= deadline {
            return Err(anyhow!("deadline"));
        }
        self.prompts.lock().unwrap().push(user_message.to_string());
        self.replies
            .lock()
            .unwrap()
            .pop()
            .unwrap_or_else(|| Err(anyhow!("no scripted reply left")))
    }
}

fn msg(role: &str, words: usize, tag: &str) -> Message {
    Message {
        role: role.to_string(),
        content: std::iter::repeat(tag)
            .take(words)
            .collect::<Vec<_>>()
            .join(" "),
        timestamp: None,
    }
}

fn job(messages: Vec<Message>, n_ctx: usize, previous: Option<&str>) -> SummaryJob {
    let counts = messages
        .iter()
        .map(|m| m.content.split_whitespace().count())
        .collect();
    SummaryJob {
        previous: previous.map(|p| p.to_string()),
        messages,
        counts,
        n_ctx,
        deadline: Instant::now() + Duration::from_secs(30),
        stand_ins: false,
    }
}

const N_CTX: usize = 8192;

#[tokio::test]
async fn one_chunk_writes_once() {
    let fake = Fake::new(vec![ok("SUMMARY ONE")]);
    let j = job(
        vec![msg("user", 50, "alpha"), msg("assistant", 50, "beta")],
        N_CTX,
        None,
    );
    let text = write_summary(&fake, &j).await.unwrap();
    assert_eq!(text, "SUMMARY ONE");
    let prompts = fake.prompts();
    assert_eq!(prompts.len(), 1);
    assert!(
        prompts[0].contains("User: alpha alpha") && prompts[0].contains("Assistant: beta beta")
    );
    assert!(!prompts[0].contains("written earlier"));
}

#[tokio::test]
async fn a_previous_summary_is_folded_into_the_first_chunk() {
    let fake = Fake::new(vec![ok("SUMMARY TWO")]);
    let j = job(vec![msg("user", 20, "gamma")], N_CTX, Some("SUMMARY ONE"));
    assert_eq!(write_summary(&fake, &j).await.unwrap(), "SUMMARY TWO");
    let p = &fake.prompts()[0];
    assert!(p.find("SUMMARY ONE").unwrap() < p.find("User: gamma").unwrap());
}

#[tokio::test]
async fn fold_feeds_each_summary_into_the_next() {
    // 8192 window: output 256, so a chunk holds about 8192 - 512 - instruction - 256
    // words; three messages of 4,000 words need three requests
    let fake = Fake::new(vec![ok("S1"), ok("S2"), ok("S3")]);
    let j = job(
        vec![
            msg("user", 4000, "a"),
            msg("assistant", 4000, "b"),
            msg("user", 4000, "c"),
        ],
        N_CTX,
        None,
    );
    assert_eq!(write_summary(&fake, &j).await.unwrap(), "S3");
    let prompts = fake.prompts();
    assert_eq!(prompts.len(), 3);
    assert!(!prompts[0].contains("written earlier"));
    assert!(
        prompts[1].contains("written earlier]\nS1\n"),
        "chunk 2 carries summary 1"
    );
    assert!(
        prompts[2].contains("written earlier]\nS2\n"),
        "chunk 3 carries summary 2"
    );
    assert!(
        !prompts[2].contains("\nS1\n"),
        "only the latest summary is carried"
    );
    // every message appears in exactly one prompt, in order
    assert!(prompts[0].contains("User: a a") && !prompts[0].contains("b b"));
    assert!(prompts[1].contains("Assistant: b b") && !prompts[1].contains("c c"));
    assert!(prompts[2].contains("User: c c"));
}

#[tokio::test]
async fn every_prompt_leaves_room_for_the_summary() {
    let fake = Fake::new((0..40).map(|i| ok(&format!("S{i}"))).collect());
    // many small messages: the per-message labels must be counted
    let messages: Vec<Message> = (0..3000)
        .map(|i| msg(if i % 2 == 0 { "user" } else { "assistant" }, 5, "w"))
        .collect();
    let j = job(messages, N_CTX, None);
    write_summary(&fake, &j).await.unwrap();
    let max = summary_max_tokens(N_CTX);
    for p in fake.prompts() {
        let tokens = p.split_whitespace().count();
        assert!(
            tokens + max + 64 + 128 <= N_CTX,
            "a prompt of {tokens} tokens leaves no room in {N_CTX}"
        );
    }
}

#[tokio::test]
async fn oversized_message_is_cut_until_it_fits() {
    let fake = Fake::new(vec![ok("S")]);
    let j = job(vec![msg("user", 20_000, "big")], N_CTX, None);
    assert_eq!(write_summary(&fake, &j).await.unwrap(), "S");
    let p = &fake.prompts()[0];
    let tokens = p.split_whitespace().count();
    assert!(
        tokens + summary_max_tokens(N_CTX) + 64 + 128 <= N_CTX,
        "{tokens}"
    );
    assert!(p.contains("[The rest of this message was left out here.]"));
    assert!(
        p.matches("big").count() > 3000,
        "most of the room is used, not thrown away"
    );
}

#[tokio::test]
async fn empty_output_is_a_failure() {
    let fake = Fake::new(vec![ok("<think>\nnothing else")]);
    let j = job(vec![msg("user", 20, "x")], N_CTX, None);
    assert!(write_summary(&fake, &j).await.is_err());
}

#[tokio::test]
async fn an_engine_error_is_a_failure() {
    let fake = Fake::new(vec![Err(anyhow!("boom"))]);
    let j = job(vec![msg("user", 20, "x")], N_CTX, None);
    assert!(write_summary(&fake, &j).await.is_err());
}

#[tokio::test]
async fn time_limit_stops_before_the_next_chunk() {
    let fake = Fake::new(vec![ok("S1"), ok("S2")]);
    let mut j = job(
        vec![msg("user", 4000, "a"), msg("assistant", 4000, "b")],
        N_CTX,
        None,
    );
    j.deadline = Instant::now() - Duration::from_millis(1);
    assert!(write_summary(&fake, &j).await.is_err());
    assert!(
        fake.prompts().is_empty(),
        "nothing is asked of the engine past the limit"
    );
}

#[tokio::test]
async fn a_reply_that_hit_the_limit_is_cut_to_a_whole_line() {
    let fake = Fake::new(vec![Ok(Generated {
        text: "Point one.\nPoint tw".to_string(),
        hit_limit: true,
    })]);
    let j = job(vec![msg("user", 20, "x")], N_CTX, None);
    assert_eq!(write_summary(&fake, &j).await.unwrap(), "Point one.");
}

#[tokio::test]
async fn a_chunk_whose_prompt_is_too_long_is_split() {
    // stored counts that undershoot (1 each for 50-word messages): sizing by
    // them gives one chunk of 20,000 words; the exact count must split it
    let fake = Fake::new((0..40).map(|i| ok(&format!("S{i}"))).collect());
    let messages: Vec<Message> = (0..400)
        .map(|i| {
            msg(
                if i % 2 == 0 { "user" } else { "assistant" },
                50,
                &format!("m{i}"),
            )
        })
        .collect();
    let mut j = job(messages, N_CTX, None);
    j.counts = vec![1; 400];
    write_summary(&fake, &j).await.unwrap();
    let prompts = fake.prompts();
    assert!(prompts.len() >= 3, "{} requests", prompts.len());
    let max = summary_max_tokens(N_CTX);
    let mut seen = Vec::new();
    for p in &prompts {
        assert!(p.split_whitespace().count() + max + 64 + 128 <= N_CTX);
        for i in 0..400 {
            if p.contains(&format!(": m{i} m{i}")) {
                seen.push(i);
            }
        }
    }
    assert_eq!(
        seen,
        (0..400).collect::<Vec<_>>(),
        "every message once, in order"
    );
}
