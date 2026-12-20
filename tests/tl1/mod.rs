// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1

mod classify_tests;
mod glm4_tests;
mod messages_tests;
mod prompt_tests;
mod source_tests;
mod version_tests;
mod warning_tests;

use std::sync::{Mutex, MutexGuard};

/// Held by EVERY test of this target that reads or sets `MODEL_CHAT_TEMPLATE`
/// or `DEFAULT_THINKING_MODE` (plan R3): both are read at call time.
pub static ENV_LOCK: Mutex<()> = Mutex::new(());

/// The lock, poison tolerant: a failed test must not fail every later one.
pub fn env_lock() -> MutexGuard<'static, ()> {
    ENV_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Sets the two settings and puts the values they had back when dropped. Hold
/// [`env_lock`] for as long as it lives.
pub struct EnvGuard {
    saved: Vec<(&'static str, Option<String>)>,
}

impl EnvGuard {
    /// Both settings at once: `None` removes one.
    pub fn with(template: Option<&str>, default: Option<&str>) -> Self {
        let mut guard = EnvGuard { saved: Vec::new() };
        guard.set("MODEL_CHAT_TEMPLATE", template);
        guard.set("DEFAULT_THINKING_MODE", default);
        guard
    }

    pub fn set(&mut self, name: &'static str, value: Option<&str>) {
        if !self.saved.iter().any(|(n, _)| *n == name) {
            self.saved.push((name, std::env::var(name).ok()));
        }
        match value {
            Some(v) => std::env::set_var(name, v),
            None => std::env::remove_var(name),
        }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        for (name, value) in self.saved.drain(..).rev() {
            match value {
                Some(v) => std::env::set_var(name, v),
                None => std::env::remove_var(name),
            }
        }
    }
}

/// A prompt with its date replaced by `{DATE}`, as the captures hold it.
pub fn masked(prompt: &str) -> String {
    let re = regex::Regex::new(r"Current date: \d{4}-\d{2}-\d{2}").unwrap();
    re.replace_all(prompt, "Current date: {DATE}").into_owned()
}

/// A capture taken on the untouched 8.81.0 line (TL1.0b), `tests/tl1/fixtures/`.
pub fn capture(name: &str) -> String {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/tl1/fixtures")
        .join(format!("{name}.txt"));
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path:?}: {e}"))
}

/// The code without its whitespace AND without its comment lines.
pub fn squeezed(text: &str) -> String {
    text.lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .flat_map(str::chars)
        .filter(|c| !c.is_whitespace())
        .collect()
}
