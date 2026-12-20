// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! Plan TL1 (`docs/development/IMPLEMENTATION-THINKING-LEVELS.md`): a host says
//! which thinking level a chat uses (`capabilities.thinking` on `/v1/version`),
//! worked out from its own renderers; the GLM-4 mend; the start warning. No GPU,
//! no chain. Every test that reads or sets `MODEL_CHAT_TEMPLATE` or
//! `DEFAULT_THINKING_MODE` holds `tl1::env_lock()` for its whole length.
//!
//! Run: cargo test --test tl1_tests -j 4 -- --test-threads=2

mod tl1;
