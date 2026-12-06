// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! Plan CC1 (`docs/development/IMPLEMENTATION-CANCEL-BILLING-AND-CLIENT-HELD.md`):
//! a turn is counted by the frames that were written to the client, and a
//! client can say that it holds the conversation. No GPU, no chain.

mod cc1;
