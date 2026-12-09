// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! Plan CT1 (`docs/development/IMPLEMENTATION-CARD-CHAT-LIFETIME.md`), Part B:
//! a session is never settled under a reply. The turns-in-flight registry, the
//! completion's bounded wait, and the three gates that count a turn, read as
//! source. No GPU, no chain. The wait with a real checkpoint manager is an
//! in-module test of `src/contracts/checkpoint_manager.rs` (`ct1_*`).

mod ct1;
