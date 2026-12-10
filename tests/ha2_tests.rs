// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! Plan HA2 (`docs/development/IMPLEMENTATION-HOST-ACCESS-RULE.md`, section
//! "HA2"): the host enforces its own access rule. The pure rules, the
//! registry read against the workstation's real entry, the wire, and the
//! wiring read as source. No GPU, no chain. The gate itself is tested in
//! module, on a scripted chain (`checkpoint_manager.rs`, `ha2_`).

mod ha2;
