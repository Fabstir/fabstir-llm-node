// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! Q4 (plan `IMPLEMENTATION-QWEN4-HOST2.md`): the node on the new llama.cpp
//! and the `qwen4` chat template. `chatml_fixtures` (Q4.2a, D5): every ChatML
//! prompt compared byte for byte with what 8.69.0 rendered.
//!
//! Run: cargo test --test q4_tests -j 4 -- --test-threads=1
//! Every test that reads or sets `MODEL_CHAT_TEMPLATE` or
//! `DEFAULT_THINKING_MODE` holds `q4::ENV_LOCK` (R11).

mod q4;
