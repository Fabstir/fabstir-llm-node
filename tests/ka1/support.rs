// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! KA1's shared test pieces: the environment lock, a guard that puts
//! environment variables back, and the fixture helpers (capture or compare).

use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};

/// Held by every KA1 test that reads or sets `MODEL_CHAT_TEMPLATE` or
/// `DEFAULT_THINKING_MODE`: the builders read them at call time.
pub static ENV_LOCK: Mutex<()> = Mutex::new(());

pub fn env_lock() -> MutexGuard<'static, ()> {
    ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner())
}

/// Sets environment variables and restores the earlier values when dropped.
pub struct EnvGuard {
    saved: Vec<(&'static str, Option<String>)>,
}

impl EnvGuard {
    pub fn new() -> Self {
        Self { saved: Vec::new() }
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

/// `KA1_CAPTURE_FIXTURES=1`: write the fixtures instead of comparing (only
/// ever on the unchanged 8.77.0 tree; an existing fixture is never rewritten).
pub fn capture_mode() -> bool {
    std::env::var("KA1_CAPTURE_FIXTURES").as_deref() == Ok("1")
}

pub fn fixture_path(group: &str, name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/ka1/fixtures")
        .join(group)
        .join(format!("{name}.txt"))
}

fn first_difference(a: &[u8], b: &[u8]) -> Option<usize> {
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

/// Capture mode: write `bytes` (refused over a fixture with other bytes).
/// Compare mode: `Err` with the case and the first differing offset only.
pub fn check_fixture(group: &str, name: &str, bytes: &[u8]) -> Result<(), String> {
    let path = fixture_path(group, name);
    if capture_mode() {
        if let Ok(existing) = std::fs::read(&path) {
            return match first_difference(&existing, bytes) {
                None => Ok(()),
                Some(at) => Err(format!("{name}: capture refused, other bytes at {at}")),
            };
        }
        std::fs::create_dir_all(path.parent().unwrap()).map_err(|e| e.to_string())?;
        return std::fs::write(&path, bytes).map_err(|e| format!("{name}: {e}"));
    }
    let expected = std::fs::read(&path).map_err(|e| format!("{name}: no fixture ({e})"))?;
    match first_difference(&expected, bytes) {
        None => Ok(()),
        Some(at) => Err(format!(
            "{name}: first differing byte at {at} (fixture {} bytes, rendered {} bytes)",
            expected.len(),
            bytes.len()
        )),
    }
}
