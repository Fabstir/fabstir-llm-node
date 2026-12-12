// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! KA1 (8.78.0): documents and images kept through summarising. Plan:
//! docs/development/IMPLEMENTATION-KEPT-ATTACHMENTS.md. No model needed; the
//! turn tests on the real engine are in `ka1_kept_gpu.rs`.

mod ka1 {
    pub mod fixture_chats;
    pub mod page;
    pub mod parse;
    pub mod plan;
    pub mod render;
    pub mod source;
    pub mod support;
    pub mod wire;
}
