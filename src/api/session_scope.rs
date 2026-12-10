// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! Plan SI1 (`docs/development/IMPLEMENTATION-SESSION-ISOLATION.md`, SI-D1):
//! a session's state belongs to its owner.
//!
//! A host keeps each chat session's state in memory (the conversation, its
//! images, uploaded documents, the conversation backup and its key). Before
//! 8.77.0 all of it was filed under the session id string the CLIENT chose,
//! which no signature covers and which sdk-core sets to the public job
//! number. From 8.77.0 it is filed under a [`StateKey`] that the NODE derives
//! from what it has verified, and the wire session id is kept as a LABEL only
//! (echoed, used to find this connection's own session key, logged).
//!
//! A key has exactly two forms:
//! * owned by a signer: `"{job}@{signer}"`, the job from the signed init
//!   payload and the signer recovered from its signature (`0x` and 40 lower
//!   case hex digits). The owner's reconnects, tabs and devices derive the
//!   same key; nobody else can.
//! * owned by a connection: `"{job}@conn-{connection id}"`, or
//!   `"nojob@conn-{connection id}"` when the init named no usable job. Made
//!   for a plaintext init (which proves nothing about who sent it) and for an
//!   encrypted init whose signed job does not parse. Private to the
//!   connection, and removed when it closes.
//!
//! The label is never part of a key. This module is pure: no I/O, no locks.

use std::fmt;

/// The prefix of a connection owner inside a key.
const CONN: &str = "conn-";
/// The job part of a key that names no job.
const NOJOB: &str = "nojob";

/// The key session state is filed under. The field is private: a key is made
/// only by [`StateKey::for_signer`], [`StateKey::for_connection`] or the test
/// constructor, never from a wire string.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct StateKey(String);

impl StateKey {
    /// The key of a verified signer on a job. `None` when `signer` is not an
    /// address (`0x` and 40 hex digits, either case: it is lower-cased).
    pub fn for_signer(job: u64, signer: &str) -> Option<StateKey> {
        let lower = signer.to_ascii_lowercase();
        is_address(&lower).then(|| StateKey(format!("{job}@{lower}")))
    }

    /// The key of an ENCRYPTED session of a connection whose signed job does
    /// not parse. Its own owner form (`conn-{id}.sealed`), so it is never the
    /// key of the same connection's plaintext session.
    pub fn for_sealed_connection(job: Option<u64>, conn_id: &str) -> StateKey {
        StateKey::for_connection(job, &format!("{conn_id}.sealed"))
    }

    /// The key of a connection, with the job its init named if any.
    /// `conn_id` is the node's own connection id (a uuid).
    pub fn for_connection(job: Option<u64>, conn_id: &str) -> StateKey {
        match job {
            Some(j) => StateKey(format!("{j}@{CONN}{conn_id}")),
            None => StateKey(format!("{NOJOB}@{CONN}{conn_id}")),
        }
    }

    /// FOR TESTS ONLY. The suites under `tests/` link the library without
    /// `cfg(test)`, so this is compiled always and hidden from the docs; a
    /// source scan (`tests/si1/source_tests.rs`) pins that `src/` calls it
    /// only inside `#[cfg(test)]` modules. An `owner` that is an address
    /// gives the signer form; anything else gives the connection form with
    /// `owner` as the connection id.
    #[doc(hidden)]
    pub fn for_test(job: Option<u64>, owner: &str) -> StateKey {
        match job {
            Some(j) if is_address(&owner.to_ascii_lowercase()) => {
                StateKey(format!("{j}@{}", owner.to_ascii_lowercase()))
            }
            _ => StateKey::for_connection(job, owner),
        }
    }

    /// The stored string.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The job part, if the key names one.
    pub fn job(&self) -> Option<u64> {
        job_of_key(&self.0)
    }

    /// Is this a signer's key (as opposed to a connection's)?
    pub fn is_signer(&self) -> bool {
        self.0
            .split_once('@')
            .map(|(_, owner)| owner.starts_with("0x"))
            .unwrap_or(false)
    }
}

impl fmt::Display for StateKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// `0x` and exactly 40 LOWER case hex digits.
fn is_address(s: &str) -> bool {
    s.len() == 42
        && s.starts_with("0x")
        && s[2..]
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// A job number exactly as `u64`'s `Display` writes it (no sign, no leading
/// zero), so a key has one spelling.
fn canonical_job(s: &str) -> Option<u64> {
    let n = s.parse::<u64>().ok()?;
    (n.to_string() == s).then_some(n)
}

/// The job of a stored key string: the inverse of [`StateKey::job`]. `None`
/// for anything that is not a key (a bare number, a label, `1234@`,
/// `@0x..`, an upper-case signer) and for a key that names no job. Settlement
/// and the history sweeper find a job's state with this, never by parsing a
/// wire label.
pub fn job_of_key(key: &str) -> Option<u64> {
    let (job, owner) = key.split_once('@')?;
    let owner_ok = if let Some(conn) = owner.strip_prefix(CONN) {
        !conn.is_empty() && !conn.contains('@')
    } else {
        is_address(owner)
    };
    if !owner_ok {
        return None;
    }
    canonical_job(job)
}

/// The key a rate limiter counts under (SI-D8): per job when the connection
/// has one, else per label (work with no job is never billed). The two have
/// their own prefixes, so no label can name a job's bucket.
pub fn limiter_key(job: Option<u64>, label: &str) -> String {
    match job {
        Some(j) => format!("job:{j}"),
        None => format!("label:{label}"),
    }
}

/// The label a passing init takes (SI-D2): its own `session_id` when it sent
/// a non-empty one, else its job number in decimal, else none.
pub fn label_for_init(session_id: Option<&str>, job: Option<u64>) -> Option<String> {
    match session_id {
        Some(s) if !s.is_empty() => Some(s.to_string()),
        _ => job.map(|j| j.to_string()),
    }
}

/// What a connection holds for one session it opened: the label the client
/// uses and the key its state is filed under. Its job is the key's job.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionScope {
    pub label: Option<String>,
    pub key: StateKey,
}

impl SessionScope {
    /// The job this session was opened on (the key's job).
    pub fn job(&self) -> Option<u64> {
        self.key.job()
    }
}

/// The job an `encrypted_message` is gated, billed and tracked under (SI-D1,
/// scoped check N1): the connection's job, else the job of the frame's own
/// scope, else none. NEVER the label.
pub fn encrypted_frame_job(connection_job: Option<u64>, scope: Option<&SessionScope>) -> Option<u64> {
    connection_job.or_else(|| scope.and_then(|s| s.job()))
}

/// The scope a frame that names `named` acts on, among THIS connection's own
/// (SI-D4): the scope of that label if this connection holds it, else its
/// current one. Another connection's session can never be reached.
pub fn scope_for_label<'a>(
    named: Option<&str>,
    scopes: &'a std::collections::HashMap<String, SessionScope>,
    current: Option<&'a SessionScope>,
) -> Option<&'a SessionScope> {
    named.and_then(|label| scopes.get(label)).or(current)
}

/// The refusal of a frame that needs a session on its connection and finds
/// none (SI-D4): the existing `SESSION_AUTH_DENIED`, the frame's `requestId`
/// and `id` echoed.
pub fn no_session_denial(frame: &serde_json::Value) -> serde_json::Value {
    let mut denied = serde_json::json!({
        "type": "error",
        "code": "SESSION_AUTH_DENIED",
        "message": "session authorisation denied: no session on this connection",
        "session_id": "unknown",
    });
    if let Some(request_id) = frame.get("requestId") {
        denied["requestId"] = request_id.clone();
    }
    if let Some(id) = frame.get("id") {
        denied["id"] = id.clone();
    }
    denied
}

/// The connection-owned keys among `candidates` that nothing on the
/// connection names any more (neither its current scope nor any entry of its
/// map): their state can never be reached again, so it goes at once (SI-D3).
/// A signer's key is never in the answer: the owner's other connections use it.
pub fn unreferenced(
    candidates: &[StateKey],
    current: Option<&SessionScope>,
    scopes: &std::collections::HashMap<String, SessionScope>,
) -> Vec<StateKey> {
    let mut out: Vec<StateKey> = Vec::new();
    for key in candidates {
        let named = current.is_some_and(|s| &s.key == key) || scopes.values().any(|s| &s.key == key);
        if !key.is_signer() && !named && !out.contains(key) {
            out.push(key.clone());
        }
    }
    out
}

/// How a log line names the state under `key` (SI-D3: a log never prints a
/// key, which carries the owner's address): its job, or that it has none.
pub fn log_label(key: &str) -> String {
    match job_of_key(key) {
        Some(job) => format!("job {job}"),
        None => "a session with no job".to_string(),
    }
}
