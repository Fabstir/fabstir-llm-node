// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! Plan PP1 (`docs/development/IMPLEMENTATION-PAYER-PROOF-PP1.md`): payer
//! proof on ordinary session inits, behind `PAYER_PROOF_REQUIRED`. The
//! verifier ported from G-22 (PP1.1), the switch and its marker (PP1.2), the
//! encrypted init's gate (PP1.3) and the plaintext bypasses (PP1.4). No GPU,
//! no chain: a scripted proof source, and the served router over a stub RPC.

mod pp1;
