// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1

//! The parse of one tool-calling turn (plan TC1: D10, D10a, D10b).
//!
//! Generated tokens go in as raw pieces with their ids; the changes for the
//! client come out, and at the end the final message. llama.cpp's parser reads
//! the whole reply again at every call, so parses are batched by time; and its
//! complete parse reports success on a reply it read only in part, so the end
//! checks that nothing was left unread before it calls a reply `ok`.
//!
//! This type is synchronous and holds no lock: the server runs it off the async
//! threads and never holds a frame back for it.

use std::time::{Duration, Instant};

use llama_cpp_2::chat::{ChatFinish, ChatSession};
use llama_cpp_2::token::LlamaToken;
use serde_json::Value;

use super::deltas::{
    new_call_id, restore_declared_names, spellings_in_another_case, Ending, Finished, Parsed,
    Tracker,
};

/// A parse starts only when this many times the last parse's duration has
/// passed since it ended: parsing then takes under 2% of the reply's time
/// (plan D10).
pub const PARSE_SPACING: u32 = 50;

/// The most other spellings of tool names the second reading takes (plan D10a).
pub const MAX_SPELLINGS: usize = 16;

/// How the reply ended, for the endings that have a final message (plan D10).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    /// The model ended its turn.
    Stopped,
    /// The reply was cut: `max_tokens`, or the context is full.
    Cut,
}

/// Counters of one turn, without content (plan D10).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TurnCounters {
    pub parses: u32,
    pub parse_time: Duration,
    /// "ok" | "partial" | "failed"
    pub outcome: &'static str,
    /// The reply was read again with a tool's name in the case the model wrote.
    pub retried_for_case: bool,
    pub deltas_match: bool,
    pub changes_stopped_early: bool,
}

pub struct TurnParser {
    session: ChatSession,
    tracker: Tracker,
    declared: Vec<String>,
    /// The request's `parallel_tool_calls`. With `false`, a reply that holds more
    /// than one call is not `ok`, whatever the layout's own parser does with it
    /// (one layout's parser stops after the first call, another's reads them all).
    parallel_tool_calls: bool,
    /// Every piece of the reply with its token id (kept for the one retry).
    pieces: Vec<(Vec<u8>, i32)>,
    /// How many of `pieces` the session has been fed.
    fed: usize,
    last_parse_end: Option<Instant>,
    last_parse_took: Duration,
    counters: TurnCounters,
}

impl TurnParser {
    /// `session`: the parse session of the request as sent. `protected`: the
    /// model's protected token strings. `declared`: the request's tool names.
    pub fn new(session: ChatSession, protected: Vec<String>, declared: Vec<String>) -> Self {
        Self::with_ids(session, protected, declared, Box::new(new_call_id))
    }

    /// Say that the request asked for one call at a time (`parallel_tool_calls: false`).
    pub fn one_call_at_a_time(mut self) -> Self {
        self.parallel_tool_calls = false;
        self
    }

    /// As [`new`](Self::new) with the tool call ids made by `new_id` (tests).
    pub fn with_ids(
        session: ChatSession,
        protected: Vec<String>,
        declared: Vec<String>,
        new_id: Box<dyn FnMut() -> String + Send>,
    ) -> Self {
        TurnParser {
            session,
            tracker: Tracker::new(protected, new_id),
            declared,
            parallel_tool_calls: true,
            pieces: Vec::new(),
            fed: 0,
            last_parse_end: None,
            last_parse_took: Duration::ZERO,
            counters: TurnCounters::default(),
        }
    }

    /// Whether a parse may start at `now` (plan D10's spacing rule).
    fn due(&self, now: Instant) -> bool {
        match self.last_parse_end {
            None => true,
            Some(end) => now.saturating_duration_since(end) >= self.last_parse_took * PARSE_SPACING,
        }
    }

    fn feed_pending(&mut self) -> Option<Parsed> {
        if self.fed == self.pieces.len() {
            return None;
        }
        let batch: Vec<(&[u8], LlamaToken)> = self.pieces[self.fed..]
            .iter()
            .map(|(bytes, id)| (bytes.as_slice(), LlamaToken(*id)))
            .collect();
        self.fed = self.pieces.len();
        let started = Instant::now();
        let so_far = self.session.feed(&batch).ok();
        self.last_parse_took = started.elapsed();
        self.last_parse_end = Some(Instant::now());
        self.counters.parses += 1;
        self.counters.parse_time += self.last_parse_took;
        so_far.and_then(|json| Parsed::from_interface_json(&json))
    }

    /// One generated group of tokens: its raw pieces with their ids. Returns the
    /// changes to send now (usually none: parses are spaced out).
    pub fn push(&mut self, group: &[(Vec<u8>, i32)], now: Instant) -> Vec<Value> {
        self.pieces.extend(group.iter().cloned());
        if !self.due(now) {
            return Vec::new();
        }
        match self.feed_pending() {
            Some(parsed) => self.tracker.update(&parsed),
            None => Vec::new(),
        }
    }

    /// The reply ended. `retry` builds a second parse session, from this turn's
    /// first one, with the given tools renamed `(declared, written)`: it is
    /// called at most once, when the reply was not read to its end and a declared
    /// tool's name appears in it in another case (plan D10a).
    pub fn finish(
        mut self,
        end: End,
        retry: impl FnOnce(&ChatSession, &[(String, String)]) -> Option<ChatSession>,
    ) -> (Finished, TurnCounters) {
        // Whatever was not parsed yet goes in first, so the changes are as
        // complete as they can be before the end.
        let last = self.feed_pending();
        let mut early = Vec::new();
        if let Some(parsed) = &last {
            early = self.tracker.update(parsed);
        }
        let ending = match end {
            End::Cut => {
                let partial = self
                    .session
                    .finish(ChatFinish::Cut)
                    .ok()
                    .and_then(|reply| Parsed::from_interface_json(&reply.message));
                Ending::Cut { partial }
            }
            End::Stopped => {
                let started = Instant::now();
                let first = self.session.finish(ChatFinish::Complete);
                self.counters.parses += 1;
                self.counters.parse_time += started.elapsed();
                let (complete, unread_bytes) = match first {
                    Ok(reply) => (
                        Parsed::from_interface_json(&reply.message),
                        reply.unread_bytes,
                    ),
                    // The parse raised: nothing is known to be read.
                    Err(_) => (None, 1),
                };
                // One call at a time was asked and the reply holds more: not read
                // as asked, on any layout (contract section 3).
                let too_many_calls = !self.parallel_tool_calls
                    && complete
                        .as_ref()
                        .is_some_and(|parsed| parsed.calls.len() > 1);
                if too_many_calls {
                    Ending::Stopped {
                        complete,
                        unread_bytes: 1,
                    }
                } else if unread_bytes == 0 && complete.is_some() {
                    Ending::Stopped {
                        complete,
                        unread_bytes: 0,
                    }
                } else {
                    match self.read_again_in_the_written_case(retry) {
                        Some(parsed) => {
                            self.counters.retried_for_case = true;
                            // The second reading answers to the same rule as the
                            // first: one call at a time, if that was asked.
                            let too_many_calls =
                                !self.parallel_tool_calls && parsed.calls.len() > 1;
                            Ending::Stopped {
                                complete: Some(parsed),
                                unread_bytes: usize::from(too_many_calls),
                            }
                        }
                        None => Ending::Stopped {
                            complete,
                            unread_bytes: unread_bytes.max(1),
                        },
                    }
                }
            }
        };
        let mut finished = self.tracker.finish(ending);
        if !early.is_empty() {
            early.append(&mut finished.last_changes);
            finished.last_changes = early;
        }
        self.counters.outcome = finished.parse;
        self.counters.deltas_match = finished.deltas_match;
        self.counters.changes_stopped_early = self.tracker.stopped_early();
        (finished, self.counters)
    }

    /// Plan D10a, step 1: when a declared tool's name stands in the reply in
    /// another case, read the whole reply again with that spelling; `Some` only
    /// when that reading leaves nothing unread.
    fn read_again_in_the_written_case(
        &mut self,
        retry: impl FnOnce(&ChatSession, &[(String, String)]) -> Option<ChatSession>,
    ) -> Option<Parsed> {
        let raw: Vec<u8> = self
            .pieces
            .iter()
            .flat_map(|(b, _)| b.iter().copied())
            .collect();
        let raw = String::from_utf8_lossy(&raw);
        let renames = spellings_in_another_case(&raw, &self.declared);
        // A handful of spellings is a model's slip. Many are not, and each one
        // adds a tool to the second reading's parser.
        if renames.is_empty() || renames.len() > MAX_SPELLINGS {
            return None;
        }
        let mut session = retry(&self.session, &renames)?;
        let all: Vec<(&[u8], LlamaToken)> = self
            .pieces
            .iter()
            .map(|(bytes, id)| (bytes.as_slice(), LlamaToken(*id)))
            .collect();
        let started = Instant::now();
        session.feed(&all).ok()?;
        let reply = session.finish(ChatFinish::Complete).ok()?;
        self.counters.parses += 2;
        self.counters.parse_time += started.elapsed();
        if reply.unread_bytes != 0 {
            return None;
        }
        let mut parsed = Parsed::from_interface_json(&reply.message)?;
        restore_declared_names(&mut parsed, &renames);
        Some(parsed)
    }
}
