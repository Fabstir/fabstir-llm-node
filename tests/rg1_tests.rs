// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! Plan RG1 (`docs/development/IMPLEMENTATION-RELOAD-GRACE.md`): a reloaded
//! card chat keeps its session. The close grace in `JobWork` (RG1.1), the
//! socket side: leaving on purpose, `settled` in the acknowledgement, the
//! capability (RG1.2). No GPU, no chain.

mod rg1;
