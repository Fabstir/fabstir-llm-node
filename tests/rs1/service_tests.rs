// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! `SEARCH_PROVIDER=mojeek` means Mojeek ALONE: no other provider is built, a
//! failed search never falls through to one, and results are not kept in the
//! cross-user cache.

use async_trait::async_trait;
use fabstir_llm_node::search::provider::SearchProvider;
use fabstir_llm_node::search::{SearchConfig, SearchError, SearchResult, SearchService};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

fn config(provider: &str, mojeek_key: Option<&str>) -> SearchConfig {
    let mut config = SearchConfig::default();
    config.providers.preferred_provider = provider.to_string();
    config.providers.mojeek_api_key = mojeek_key.map(str::to_string);
    config.providers.brave_api_key = Some("brave-key".to_string());
    config.providers.bing_api_key = Some("bing-key".to_string());
    config
}

#[test]
fn with_mojeek_chosen_no_other_provider_exists() {
    let service = SearchService::new(config("mojeek", Some("k")));
    assert_eq!(service.available_providers(), vec!["mojeek"]);
    assert!(service.in_region_only());
    // Spelling and spaces do not matter; a key for another provider adds nothing.
    let service = SearchService::new(config(" Mojeek ", Some("k")));
    assert_eq!(service.available_providers(), vec!["mojeek"]);
    // Without its key there is NO provider at all (and never a fallback).
    let service = SearchService::new(config("mojeek", None));
    assert!(service.available_providers().is_empty());
}

#[test]
fn without_mojeek_chosen_the_providers_are_todays_and_mojeek_is_not_among_them() {
    let service = SearchService::new(config("brave", Some("k")));
    assert_eq!(
        service.available_providers(),
        vec!["brave", "bing", "duckduckgo"]
    );
    assert!(!service.in_region_only());
}

/// A provider that counts its calls and answers or fails as told.
struct Counting {
    name: &'static str,
    calls: Arc<AtomicUsize>,
    fails: bool,
    priority: u8,
}

#[async_trait]
impl SearchProvider for Counting {
    async fn search(&self, query: &str, _n: usize) -> Result<Vec<SearchResult>, SearchError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if self.fails {
            return Err(SearchError::ApiError {
                status: 500,
                message: "down".into(),
            });
        }
        Ok(vec![SearchResult {
            title: format!("about {query}"),
            url: "https://example.org".into(),
            snippet: "s".into(),
            published_date: None,
            source: self.name.into(),
        }])
    }
    fn name(&self) -> &'static str {
        self.name
    }
    fn is_available(&self) -> bool {
        true
    }
    fn priority(&self) -> u8 {
        self.priority
    }
}

#[tokio::test]
async fn in_region_results_are_never_served_from_the_shared_cache() {
    let calls = Arc::new(AtomicUsize::new(0));
    let provider = Counting {
        name: "mojeek",
        calls: calls.clone(),
        fails: false,
        priority: 5,
    };
    let service =
        SearchService::with_providers(config("mojeek", Some("k")), vec![Box::new(provider)]);
    let first = service.search("the same question", None).await.unwrap();
    let second = service.search("the same question", None).await.unwrap();
    assert!(!first.cached && !second.cached);
    assert_eq!(
        calls.load(Ordering::SeqCst),
        2,
        "each search goes to the provider"
    );

    // The ordinary chain still caches, as before.
    let calls = Arc::new(AtomicUsize::new(0));
    let provider = Counting {
        name: "brave",
        calls: calls.clone(),
        fails: false,
        priority: 10,
    };
    let service = SearchService::with_providers(config("brave", None), vec![Box::new(provider)]);
    service.search("the same question", None).await.unwrap();
    assert!(
        service
            .search("the same question", None)
            .await
            .unwrap()
            .cached
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_failed_in_region_search_fails_and_goes_nowhere_else() {
    // Even handed a working provider from outside the UK beside a failing
    // Mojeek, an in-region service keeps Mojeek alone: the search fails and the
    // other provider is never called.
    let mojeek_calls = Arc::new(AtomicUsize::new(0));
    let outside_calls = Arc::new(AtomicUsize::new(0));
    let providers: Vec<Box<dyn SearchProvider>> = vec![
        Box::new(Counting {
            name: "brave",
            calls: outside_calls.clone(),
            fails: false,
            priority: 1,
        }),
        Box::new(Counting {
            name: "mojeek",
            calls: mojeek_calls.clone(),
            fails: true,
            priority: 5,
        }),
    ];
    let service = SearchService::with_providers(config("mojeek", Some("k")), providers);
    assert_eq!(service.available_providers(), vec!["mojeek"]);
    assert!(service.search("q", None).await.is_err());
    assert_eq!(mojeek_calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        outside_calls.load(Ordering::SeqCst),
        0,
        "a provider outside the UK was called"
    );
}

#[tokio::test]
async fn the_host_says_whether_it_searches_and_whether_that_stays_in_its_region() {
    use fabstir_llm_node::api::ApiServer;
    use std::collections::HashMap;
    let settings = |pairs: &[(&str, &str)]| {
        let m: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        move |k: &str| m.get(k).cloned()
    };
    let uk = [
        ("FABSTIR_REGION", "uk"),
        ("WEB_SEARCH_ENABLED", "true"),
        ("SEARCH_PROVIDER", "mojeek"),
        ("MOJEEK_API_KEY", "k"),
        ("CONTENT_FETCH_ENABLED", "false"),
    ];
    // No search service: neither.
    let server = ApiServer::new_for_test();
    assert!(!server.web_search_capability());
    assert!(!server.web_search_in_region_with(settings(&uk)));
    // A UK node searching through Mojeek alone and fetching no pages: both.
    server
        .set_search_service(Arc::new(
            SearchService::new(config("mojeek", Some("k"))).without_page_fetching(),
        ))
        .await;
    assert!(server.web_search_capability());
    assert!(server.web_search_in_region_with(settings(&uk)));
    // The SERVICE decides: one that would fetch result pages claims no region,
    // whatever the settings say.
    let fetching = ApiServer::new_for_test();
    let service = SearchService::new(config("mojeek", Some("k")));
    assert!(
        service.is_content_fetch_enabled(),
        "page fetching is on unless switched off"
    );
    fetching.set_search_service(Arc::new(service)).await;
    assert!(!fetching.web_search_in_region_with(settings(&uk)));
    // The same service on a Global node searches, but claims no region.
    assert!(!server.web_search_in_region_with(settings(&[("WEB_SEARCH_ENABLED", "true")])));
    // A Global node on the ordinary chain: searches, no region.
    let server = ApiServer::new_for_test();
    server
        // (page fetching off here, so that only the PROVIDER rule can say no)
        .set_search_service(Arc::new(
            SearchService::new(config("brave", None)).without_page_fetching(),
        ))
        .await;
    assert!(server.web_search_capability());
    assert!(!server.web_search_in_region_with(settings(&[])));
    // Should the settings and the running service ever disagree, the SERVICE
    // decides: a chain with providers outside the UK is never called in region.
    assert!(!server.web_search_in_region_with(settings(&uk)));
    // A service that is switched off is not a capability.
    let mut off = config("mojeek", Some("k"));
    off.enabled = false;
    let server = ApiServer::new_for_test();
    server
        .set_search_service(Arc::new(SearchService::new(off).without_page_fetching()))
        .await;
    assert!(!server.web_search_capability());
    assert!(!server.web_search_in_region_with(settings(&uk)));
}
