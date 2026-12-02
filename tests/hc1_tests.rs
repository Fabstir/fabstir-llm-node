// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! HC1 (8.68.0): summarising a long chat on the host. Plan:
//! docs/development/IMPLEMENTATION-SESSION-HISTORY-COMPACTION.md. No model
//! needed; the GPU tests are in `hc1_compaction_gpu.rs`.

mod hc1 {
    pub mod pure;
    pub mod state;
    pub mod wire;
    pub mod writer;
}
