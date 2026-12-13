// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1

mod grace_tests;
mod leaving_tests;
mod source_tests;
#[path = "../si1/support.rs"]
#[allow(dead_code)]
mod support;
mod version_tests;
mod wire_tests;

/// The process settings this target sets (the close grace, the manager's
/// contract address) are set under this lock.
pub static ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// The code without its whitespace AND without its comment lines.
pub fn squeezed(text: &str) -> String {
    text.lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .flat_map(str::chars)
        .filter(|c| !c.is_whitespace())
        .collect()
}

/// The text from `start` up to the next `end`.
pub fn between<'a>(src: &'a str, start: &str, end: &str) -> &'a str {
    let at = src
        .find(start)
        .unwrap_or_else(|| panic!("{start} not found"));
    let len = src[at..]
        .find(end)
        .unwrap_or_else(|| panic!("{end} not found after {start}"));
    &src[at..at + len]
}
