// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! Mojeek Search API provider: the in-region provider for UK hosts.
//!
//! Mojeek (Mojeek Limited, England) runs its own crawler and index on its own
//! servers in the UK. A host whose user content must stay in the UK may search
//! the web through this provider and through no other: with
//! `SEARCH_PROVIDER=mojeek` the search service uses Mojeek alone, with no
//! fallback (see `SearchService::new`), and `crate::region` lets a regional
//! node start with web search on only in that configuration.
//!
//! What leaves the host: the search query and the host's address. The API key
//! travels as a query parameter (Mojeek's interface), so no error or log line
//! may carry the request URL.

use async_trait::async_trait;
use reqwest::Client;
use std::time::Duration;

use super::provider::SearchProvider;
use super::types::{SearchError, SearchResult};

const MOJEEK_API_URL: &str = "https://api.mojeek.com/search";

/// The most results one request may ask for (the plan's limit).
pub const MOJEEK_MAX_RESULTS: usize = 10;
/// The longest snippet Mojeek returns; the snippet is all the model gets, since
/// a regional host does not fetch the result pages.
const SNIPPET_CHARS: &str = "511";

/// Mojeek Search API provider
pub struct MojeekSearchProvider {
    api_key: String,
    endpoint: String,
    client: Client,
}

impl MojeekSearchProvider {
    /// A provider for Mojeek's public endpoint.
    pub fn new(api_key: String) -> Self {
        Self::with_endpoint(api_key, MOJEEK_API_URL.to_string())
    }

    /// TEST SEAM: the same provider against another endpoint (a local server).
    /// Not reachable from any setting: a host's endpoint is always Mojeek's.
    pub fn with_endpoint(api_key: String, endpoint: String) -> Self {
        // No redirects, and no Referer: a redirect would carry the request URL,
        // which holds the key and the query, to whatever host it names.
        let client = Client::builder()
            .timeout(Duration::from_secs(10))
            .redirect(reqwest::redirect::Policy::none())
            .referer(false)
            .build()
            .expect("Failed to create HTTP client");
        Self {
            api_key,
            endpoint,
            client,
        }
    }
}

#[async_trait]
impl SearchProvider for MojeekSearchProvider {
    async fn search(
        &self,
        query: &str,
        num_results: usize,
    ) -> Result<Vec<SearchResult>, SearchError> {
        let count = num_results.clamp(1, MOJEEK_MAX_RESULTS).to_string();
        let response = self
            .client
            .get(&self.endpoint)
            .query(&[
                ("api_key", self.api_key.as_str()),
                ("q", query),
                ("fmt", "json"),
                ("t", count.as_str()),
                ("dlen", SNIPPET_CHARS),
            ])
            .send()
            .await
            .map_err(|e| {
                if e.is_timeout() {
                    SearchError::Timeout { timeout_ms: 10000 }
                } else {
                    // The URL carries the API key and the query: never in an error.
                    SearchError::ApiError {
                        status: 0,
                        message: e.without_url().to_string(),
                    }
                }
            })?;

        let status = response.status();
        if status == 429 {
            return Err(SearchError::RateLimited {
                retry_after_secs: 60,
            });
        }
        if status == 401 || status == 403 {
            return Err(SearchError::NoApiKey {
                provider: "mojeek".to_string(),
            });
        }
        if status.is_redirection() {
            return Err(SearchError::ApiError {
                status: status.as_u16(),
                message: "Mojeek answered with a redirect, which is not followed".to_string(),
            });
        }
        if !status.is_success() {
            return Err(SearchError::ApiError {
                status: status.as_u16(),
                message: "Mojeek answered with an error status".to_string(),
            });
        }

        let data: MojeekEnvelope = response.json().await.map_err(|e| SearchError::ApiError {
            status: 0,
            message: format!("JSON parse error: {}", e.without_url()),
        })?;
        results_of(data)
    }

    fn name(&self) -> &'static str {
        "mojeek"
    }

    fn is_available(&self) -> bool {
        !self.api_key.trim().is_empty()
    }

    fn priority(&self) -> u8 {
        5
    }
}

/// The reply's results as ours. A reply whose own status is not "OK" is an
/// error (Mojeek reports a bad key or an exhausted plan this way with HTTP 200).
fn results_of(data: MojeekEnvelope) -> Result<Vec<SearchResult>, SearchError> {
    let body = data.response;
    if let Some(status) = body.status.as_deref() {
        if !status.eq_ignore_ascii_case("ok") {
            return Err(SearchError::ApiError {
                status: 0,
                message: format!(
                    "Mojeek status: {}",
                    status.chars().take(80).collect::<String>()
                ),
            });
        }
    }
    Ok(body
        .results
        .into_iter()
        .filter(|r| !r.url.is_empty())
        .map(|r| SearchResult {
            title: r.title,
            url: r.url,
            snippet: r.desc,
            // A date is kept only when it is text (anything else is ignored,
            // never a reason to lose the results).
            published_date: r
                .date
                .and_then(|d| d.as_str().map(str::to_string))
                .filter(|d| !d.is_empty()),
            source: "mojeek".to_string(),
        })
        .collect())
}

#[derive(Debug, serde::Deserialize)]
struct MojeekEnvelope {
    response: MojeekBody,
}

#[derive(Debug, serde::Deserialize)]
struct MojeekBody {
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    results: Vec<MojeekResult>,
}

#[derive(Debug, serde::Deserialize)]
struct MojeekResult {
    #[serde(default)]
    url: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    desc: String,
    #[serde(default)]
    date: Option<serde_json::Value>,
}
