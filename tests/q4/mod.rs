// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! The Q4 suite's shared pieces: the environment lock (plan R11), a guard
//! that sets environment variables and puts the previous values back, and
//! the fixture helpers (capture or compare, bytes only).

pub mod chatml_fixtures;
pub mod cleaning;
/// The NV1 suite's socket helpers (served router, plaintext and encrypted
/// sessions, the refusal pair), shared rather than copied.
#[path = "../nv1/support.rs"]
pub mod nv1_support;
pub mod refusal_routes;
pub mod template;
pub mod tools_refusal;

use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};

/// Held by EVERY q4 test that reads or sets `MODEL_CHAT_TEMPLATE` or
/// `DEFAULT_THINKING_MODE` (plan R11): they are read at call time.
pub static ENV_LOCK: Mutex<()> = Mutex::new(());

/// The lock, poison tolerant: a failed test must not fail every later one.
pub fn env_lock() -> MutexGuard<'static, ()> {
    ENV_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Sets environment variables and restores the values they had before when
/// dropped. Hold [`env_lock`] for as long as it lives.
pub struct EnvGuard {
    saved: Vec<(&'static str, Option<String>)>,
}

impl EnvGuard {
    pub fn new() -> Self {
        Self { saved: Vec::new() }
    }

    /// `Some(v)` sets the variable, `None` removes it.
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

/// `Q4_CAPTURE_FIXTURES=1`: tests write their fixtures instead of comparing.
pub fn capture_mode() -> bool {
    std::env::var("Q4_CAPTURE_FIXTURES").as_deref() == Ok("1")
}

pub fn fixture_dir(template: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/q4/fixtures")
        .join(template)
}

/// The first byte offset at which two byte strings differ, `None` if equal.
pub fn first_difference(a: &[u8], b: &[u8]) -> Option<usize> {
    if a == b {
        return None;
    }
    Some(
        a.iter()
            .zip(b)
            .position(|(x, y)| x != y)
            .unwrap_or(a.len().min(b.len())),
    )
}

/// Capture mode: writes `bytes` to the fixture (never over a fixture with
/// other bytes: 8.69.0's fixtures must not be regenerated from a later tree;
/// delete the file by hand to recapture). Compare mode: `Err` with the case
/// name and the first differing byte offset, never the prompt itself.
pub fn check_fixture(template: &str, name: &str, bytes: &[u8]) -> Result<(), String> {
    let path = fixture_dir(template).join(format!("{name}.txt"));
    if capture_mode() {
        if let Ok(existing) = std::fs::read(&path) {
            return match first_difference(&existing, bytes) {
                None => Ok(()),
                Some(at) => Err(format!(
                    "{name}: capture refused, the fixture exists with other bytes (first difference at byte {at})"
                )),
            };
        }
        std::fs::create_dir_all(path.parent().expect("fixture dir"))
            .map_err(|e| format!("{name}: {e}"))?;
        return std::fs::write(&path, bytes).map_err(|e| format!("{name}: write failed: {e}"));
    }
    let expected = std::fs::read(&path).map_err(|e| format!("{name}: no fixture ({e})"))?;
    match first_difference(&expected, bytes) {
        None => Ok(()),
        Some(at) => Err(format!(
            "{name}: first differing byte at offset {at} (fixture {} bytes, rendered {} bytes)",
            expected.len(),
            bytes.len()
        )),
    }
}
