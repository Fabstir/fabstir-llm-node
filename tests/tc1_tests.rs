// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! TC1 (plan `IMPLEMENTATION-TOOL-CALLING.md`, contract
//! `docs/TOOL-CALLING-WIRE-CONTRACT.md`): tool calling by the model's own chat
//! template, for any GGUF.
//!
//! No GPU. The tests of `model_tests` and `turn_tests` run on the
//! vocabulary-only copies of the two target models (`models/tc1-vocab/`, made by
//! `temp/tc1/make-vocab-gguf.py`; set `TC1_VOCAB_DIR` to keep them elsewhere).
//!
//! Run: cargo test --test tc1_tests -j 4 -- --test-threads=1
//!
//! The same files also run, in seconds and without building the node, in the
//! scratch crates under `temp/tc1/` (`pure-*` and `glue`).

mod tc1;
