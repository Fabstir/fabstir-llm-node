// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1

mod bypass_tests;
mod flag_tests;
mod gate_unit;
mod manager_tests;
mod proof_unit;
mod support;
mod wire_helpers;
mod wire_tests;

/// The process settings this target sets (the switch, the manager's
/// contract address) are set under this lock.
pub static ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
