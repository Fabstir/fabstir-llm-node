// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! CS1 (plan `IMPLEMENTATION-CONVERSATION-SUMMARY.md`, contract
//! `docs/TOOL-CALLING-WIRE-CONTRACT.md` version 1.2, section 3a): a summary of a
//! conversation the client holds, written by the host's summariser on request.
//!
//! No GPU. The render tests run on the vocabulary-only copies of tc1
//! (`models/tc1-vocab/`, or `TC1_VOCAB_DIR`).
//!
//! Run: timeout 600 cargo test -j 4 --test cs1_tests -- --test-threads=2

mod cs1;
