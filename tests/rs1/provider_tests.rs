// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! The Mojeek provider against a local server that answers as Mojeek's API
//! does (`https://www.mojeek.com/support/api/search/`): what is sent, what is
//! read, and that the API key never appears in an error.

use axum::extract::RawQuery;
use axum::http::StatusCode;
use axum::routing::get;
use axum::Router;
use fabstir_llm_node::search::mojeek::MojeekSearchProvider;
use fabstir_llm_node::search::provider::SearchProvider;
use fabstir_llm_node::search::SearchError;
use std::sync::{Arc, Mutex};

const KEY: &str = "SECRET-KEY-7f3a";

/// A local "Mojeek": records each request's query string and answers `status`
/// with `body`.
async fn server(status: StatusCode, body: &'static str) -> (String, Arc<Mutex<Vec<String>>>) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let record = seen.clone();
    let app = Router::new().route(
        "/search",
        get(move |RawQuery(q): RawQuery| {
            let record = record.clone();
            async move {
                record.lock().unwrap().push(q.unwrap_or_default());
                (status, [("content-type", "application/json")], body)
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (format!("http://{addr}/search"), seen)
}

const TWO_RESULTS: &str = r#"{"response":{"status":"OK","head":{"query":"uk weather","results":2},
  "results":[
    {"url":"https://example.org/a","title":"First","desc":"The first snippet.","date":"5 Dec 2026","size":"12k","score":1.5},
    {"url":"https://example.org/b","title":"Second","desc":"The second snippet."},
    {"url":"","title":"No address","desc":"dropped"}
  ]}}"#;

#[tokio::test]
async fn a_search_sends_the_key_and_query_and_reads_title_address_and_snippet() {
    let (endpoint, seen) = server(StatusCode::OK, TWO_RESULTS).await;
    let provider = MojeekSearchProvider::with_endpoint(KEY.to_string(), endpoint);
    let results = provider.search("uk weather today", 25).await.unwrap();
    assert_eq!(results.len(), 2, "a result without an address is dropped");
    assert_eq!(
        (
            results[0].title.as_str(),
            results[0].url.as_str(),
            results[0].snippet.as_str()
        ),
        ("First", "https://example.org/a", "The first snippet.")
    );
    assert_eq!(results[0].published_date.as_deref(), Some("5 Dec 2026"));
    assert_eq!(results[1].published_date, None);
    assert!(results.iter().all(|r| r.source == "mojeek"));
    // What was sent: the key, the query, JSON, at most ten results, the longest snippets.
    let sent = seen.lock().unwrap().pop().unwrap();
    let pairs: Vec<(String, String)> = url::form_urlencoded::parse(sent.as_bytes())
        .into_owned()
        .collect();
    let value = |k: &str| pairs.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
    assert_eq!(value("api_key"), Some(KEY));
    assert_eq!(value("q"), Some("uk weather today"));
    assert_eq!(value("fmt"), Some("json"));
    assert_eq!(value("t"), Some("10"), "25 asked, the plan's limit is 10");
    assert_eq!(value("dlen"), Some("511"));
    assert_eq!(pairs.len(), 5, "nothing else is sent: {pairs:?}");
}

#[tokio::test]
async fn a_refused_key_a_rate_limit_and_an_error_status_are_told_apart() {
    for (status, want) in [
        (StatusCode::UNAUTHORIZED, "key"),
        (StatusCode::FORBIDDEN, "key"),
        (StatusCode::TOO_MANY_REQUESTS, "rate"),
        (StatusCode::INTERNAL_SERVER_ERROR, "api"),
    ] {
        let (endpoint, _) = server(status, "{}").await;
        let provider = MojeekSearchProvider::with_endpoint(KEY.to_string(), endpoint);
        let error = provider.search("q", 5).await.unwrap_err();
        let kind = match error {
            SearchError::NoApiKey { ref provider } if provider == "mojeek" => "key",
            SearchError::RateLimited { .. } => "rate",
            SearchError::ApiError { .. } => "api",
            _ => "other",
        };
        assert_eq!(kind, want, "{status}: {error}");
        assert!(
            !error.to_string().contains(KEY),
            "the key is in an error: {error}"
        );
    }
}

#[tokio::test]
async fn a_reply_that_says_it_failed_is_an_error_although_the_status_was_200() {
    let (endpoint, _) = server(
        StatusCode::OK,
        r#"{"response":{"status":"Invalid API Key","results":[]}}"#,
    )
    .await;
    let provider = MojeekSearchProvider::with_endpoint(KEY.to_string(), endpoint);
    let error = provider.search("q", 5).await.unwrap_err();
    assert!(matches!(error, SearchError::ApiError { .. }), "{error}");
    // No results is not an error.
    let (endpoint, _) = server(StatusCode::OK, r#"{"response":{"status":"OK"}}"#).await;
    let provider = MojeekSearchProvider::with_endpoint(KEY.to_string(), endpoint);
    assert!(provider.search("q", 5).await.unwrap().is_empty());
}

#[tokio::test]
async fn no_error_carries_the_key_or_the_query_when_the_host_cannot_be_reached_or_answers_rubbish()
{
    // Nothing listens here: the transport error names the URL unless it is stripped.
    let provider = MojeekSearchProvider::with_endpoint(
        KEY.to_string(),
        "http://127.0.0.1:9/search".to_string(),
    );
    let error = provider
        .search("a private question", 5)
        .await
        .unwrap_err()
        .to_string();
    assert!(
        !error.contains(KEY) && !error.contains("private"),
        "{error}"
    );
    // Not JSON.
    let (endpoint, _) = server(StatusCode::OK, "<html>busy</html>").await;
    let provider = MojeekSearchProvider::with_endpoint(KEY.to_string(), endpoint);
    let error = provider
        .search("a private question", 5)
        .await
        .unwrap_err()
        .to_string();
    assert!(
        !error.contains(KEY) && !error.contains("private"),
        "{error}"
    );
}

#[test]
fn a_provider_without_a_key_is_not_available() {
    assert!(!MojeekSearchProvider::new(String::new()).is_available());
    assert!(!MojeekSearchProvider::new("  ".to_string()).is_available());
    let provider = MojeekSearchProvider::new(KEY.to_string());
    assert!(provider.is_available());
    assert_eq!(provider.name(), "mojeek");
}

#[tokio::test]
async fn a_redirect_is_never_followed() {
    // A redirect would carry the request URL (key and query) to the host it
    // names: the second server must never hear from us.
    let (elsewhere, seen_elsewhere) = server(StatusCode::OK, TWO_RESULTS).await;
    let target: &'static str = Box::leak(elsewhere.into_boxed_str());
    let app = Router::new().route(
        "/search",
        get(move || async move { (StatusCode::FOUND, [("location", target)], "") }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let provider =
        MojeekSearchProvider::with_endpoint(KEY.to_string(), format!("http://{addr}/search"));
    let error = provider.search("a private question", 5).await.unwrap_err();
    assert!(
        matches!(error, SearchError::ApiError { status: 302, .. }),
        "{error}"
    );
    assert!(
        seen_elsewhere.lock().unwrap().is_empty(),
        "the redirect was followed"
    );
}

#[tokio::test]
async fn a_date_that_is_not_text_is_ignored_and_the_results_are_kept() {
    let (endpoint, _) = server(
        StatusCode::OK,
        r#"{"response":{"status":"OK","results":[
            {"url":"https://example.org/a","title":"A","desc":"a","date":1796500000},
            {"url":"https://example.org/b","title":"B","desc":"b","date":{"y":2026}},
            {"url":"https://example.org/c","title":"C","desc":"c","date":"6 Dec 2026"}]}}"#,
    )
    .await;
    let provider = MojeekSearchProvider::with_endpoint(KEY.to_string(), endpoint);
    let results = provider.search("q", 5).await.unwrap();
    let dates: Vec<Option<&str>> = results
        .iter()
        .map(|r| r.published_date.as_deref())
        .collect();
    assert_eq!(dates, vec![None, None, Some("6 Dec 2026")]);
}
