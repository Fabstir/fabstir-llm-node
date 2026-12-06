// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! A UK node starts with web search ON in exactly one configuration: the
//! in-region provider alone, with its key, and with page fetching off.

use fabstir_llm_node::region::{check_region_start, Region};
use std::collections::HashMap;

fn check(pairs: &[(&str, &str)]) -> Result<Region, String> {
    let m: HashMap<String, String> = pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    check_region_start(|k| m.get(k).cloned())
}

const UK_SEARCH: &[(&str, &str)] = &[
    ("FABSTIR_REGION", "uk"),
    ("WEB_SEARCH_ENABLED", "true"),
    ("SEARCH_PROVIDER", "mojeek"),
    ("MOJEEK_API_KEY", "k"),
    ("CONTENT_FETCH_ENABLED", "false"),
];

fn without(key: &str) -> Vec<(&'static str, &'static str)> {
    UK_SEARCH
        .iter()
        .copied()
        .filter(|(k, _)| *k != key)
        .collect()
}

fn with(key: &'static str, value: &'static str) -> Vec<(&'static str, &'static str)> {
    let mut pairs = without(key);
    pairs.push((key, value));
    pairs
}

#[test]
fn a_uk_node_starts_with_web_search_through_mojeek_alone() {
    assert_eq!(check(UK_SEARCH), Ok(Region::Uk));
    // Unset WEB_SEARCH_ENABLED means enabled: the same rule applies.
    assert_eq!(check(&without("WEB_SEARCH_ENABLED")), Ok(Region::Uk));
    assert_eq!(check(&with("SEARCH_PROVIDER", " Mojeek ")), Ok(Region::Uk));
}

#[test]
fn every_other_search_configuration_is_refused_in_the_uk() {
    for (what, pairs) in [
        (
            "no provider named (the default chain)",
            without("SEARCH_PROVIDER"),
        ),
        ("another provider", with("SEARCH_PROVIDER", "brave")),
        ("no key", without("MOJEEK_API_KEY")),
        ("an empty key", with("MOJEEK_API_KEY", "  ")),
        (
            "page fetching not switched off (unset means on)",
            without("CONTENT_FETCH_ENABLED"),
        ),
        ("page fetching on", with("CONTENT_FETCH_ENABLED", "true")),
        (
            "page fetching on, other spelling",
            with("CONTENT_FETCH_ENABLED", "TRUE"),
        ),
    ] {
        let error = check(&pairs).expect_err(what);
        assert!(
            error.contains("SEARCH_PROVIDER=mojeek")
                && error.contains("CONTENT_FETCH_ENABLED=false"),
            "{what}: {error}"
        );
    }
}

#[test]
fn search_off_in_the_uk_needs_none_of_it_and_global_is_untouched() {
    assert_eq!(
        check(&[("FABSTIR_REGION", "uk"), ("WEB_SEARCH_ENABLED", "false")]),
        Ok(Region::Uk)
    );
    assert_eq!(
        check(&[("WEB_SEARCH_ENABLED", "true"), ("SEARCH_PROVIDER", "brave")]),
        Ok(Region::Global)
    );
    assert_eq!(
        check(&[
            ("FABSTIR_REGION", "global"),
            ("CONTENT_FETCH_ENABLED", "true")
        ]),
        Ok(Region::Global)
    );
}

#[test]
fn the_three_readings_are_the_ones_the_services_use() {
    // The start check and the services must read each setting the same way.
    use fabstir_llm_node::search::config::{in_region_provider, web_search_enabled};
    use fabstir_llm_node::search::content::config::content_fetch_enabled;
    assert!(
        in_region_provider(Some("MOJEEK"))
            && !in_region_provider(Some("brave"))
            && !in_region_provider(None)
    );
    assert!(web_search_enabled(None) && !web_search_enabled(Some("False")));
    assert!(
        content_fetch_enabled(None)
            && content_fetch_enabled(Some("True"))
            && !content_fetch_enabled(Some("false"))
            && !content_fetch_enabled(Some("0"))
    );
    let src = include_str!("../../src/search/content/config.rs");
    assert!(src.contains(
        "enabled: content_fetch_enabled(env::var(\"CONTENT_FETCH_ENABLED\").ok().as_deref()),"
    ));
    let src = include_str!("../../src/search/config.rs");
    assert!(src.contains("in_region_provider(Some(&self.preferred_provider))"));
}
