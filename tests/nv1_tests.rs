// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! NV1 (plan `IMPLEMENTATION-UKH1-NATIVE-VISION.md`): native image input on
//! the loaded model. `pure`: settings, intake, markers, keys and proof bytes,
//! with no model. `engine_pure`: the engine's model-free half (NV2): keys,
//! positions, image groups, the reuse plan over keys and the decode calls.
//! `state`, `turn`, `wire` (NV3, NV4): the session's held images, the turn
//! and the wire, with no model (a test seam marks a model as reading images).

mod nv1 {
    pub mod engine_pure;
    pub mod pure;
    pub mod review;
    pub mod state;
    pub mod support;
    pub mod turn;
    pub mod wire;
}
