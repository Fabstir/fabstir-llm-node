// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1

//! Tool calling by the model's own chat template, for any GGUF (plan TC1,
//! `docs/TOOL-CALLING-WIRE-CONTRACT.md`).
//!
//! - [`request`]: validate and normalise a `messages` request (pure).
//! - [`caller_text`]: text from a caller can never become a protected token (pure).
//! - [`deltas`]: the streamed changes and the final message (pure).
//! - [`model`]: the loaded model's templates, protected tokens and load check.
//! - [`turn`]: the parse of one turn, batched, with the read-to-the-end rule.
//! - [`wire`]: the AADs and the sealing of the new objects.
//! - [`serve`]: what the server needs to run a turn: refusals, preparation, the
//!   parser thread.
//! - [`summary`]: a summary of the conversation, written by the host on request
//!   (plan CS1; contract section 3a).
//!
//! Nothing on this path names a model or a template family.

/// The marker a host carries in `/v1/version`'s `features` when it offers this
/// contract (version 1).
pub const MARKER: &str = "tool-calling-v1";

pub mod caller_text;
pub mod deltas;
pub mod model;
pub mod request;
pub mod serve;
pub mod summary;
pub mod turn;
pub mod wire;
