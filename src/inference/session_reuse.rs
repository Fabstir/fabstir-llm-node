// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! Session context reuse (UKH1 U10, plan D22): the pure half.
//!
//! The engine may keep one llama context alive between the turns of one chat
//! session, so a follow-up turn decodes only its new tokens. A wrong reuse
//! gives fluent garbage, not an error, so every rule here leans one way: any
//! doubt means the kept context is dropped and the prompt is decoded in full.
//!
//! This file holds who may reuse a kept context ([`ReuseOwner`]), the decision
//! for one request ([`plan_reuse`]) and the small types the engine and the
//! server share. Nothing here touches llama.cpp, so all of it is tested
//! without a model.

use sha2::{Digest, Sha256};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use zeroize::Zeroize;

/// Domain separator of the owner key tag.
const KEY_TAG_DOMAIN: &[u8] = b"fabstir-ctx-reuse-v1";

/// Most turn-boundary snapshots kept beside one context.
pub const MAX_SNAPSHOTS: usize = 3;

/// Largest recurrent-state snapshot taken. On a plain attention model the
/// "partial" state is the whole cache (gigabytes on a long chat); such a
/// model needs no snapshot, because its context can be cut back directly
/// ([`ReusePlan::Truncate`]). The hybrid recurrent model's is about 113 MiB.
pub const MAX_SNAPSHOT_BYTES: usize = 256 * 1024 * 1024;

/// The one session allowed to continue a kept context (plan D22b).
#[derive(Clone)]
pub struct ReuseOwner {
    /// The node's own id for the WebSocket connection.
    pub conn_id: String,
    pub session_id: String,
    pub job_id: u64,
    /// SHA-256 over a domain string, the session key, the session id and the
    /// job id. The raw session key never enters the engine.
    pub key_tag: [u8; 32],
    /// False once the connection has closed: a request still running then
    /// must not put its context back.
    pub alive: Arc<AtomicBool>,
}

impl ReuseOwner {
    /// key_tag = SHA-256("fabstir-ctx-reuse-v1" || session_key || session_id bytes || job_id big-endian)
    pub fn new(
        conn_id: &str,
        session_id: &str,
        job_id: u64,
        session_key: &[u8; 32],
        alive: Arc<AtomicBool>,
    ) -> Self {
        let mut hasher = Sha256::new();
        hasher.update(KEY_TAG_DOMAIN);
        hasher.update(session_key);
        hasher.update(session_id.as_bytes());
        hasher.update(job_id.to_be_bytes());
        let key_tag: [u8; 32] = hasher.finalize().into();
        Self {
            conn_id: conn_id.to_string(),
            session_id: session_id.to_string(),
            job_id,
            key_tag,
            alive,
        }
    }

    /// Every field except `alive` equal. The key tag is compared in constant
    /// time.
    pub fn same_session(&self, other: &ReuseOwner) -> bool {
        let mut diff = 0u8;
        for (a, b) in self.key_tag.iter().zip(other.key_tag.iter()) {
            diff |= a ^ b;
        }
        let tag_equal = diff == 0;
        let conn_equal = self.conn_id == other.conn_id;
        let session_equal = self.session_id == other.session_id;
        let job_equal = self.job_id == other.job_id;
        tag_equal && conn_equal && session_equal && job_equal
    }
}

impl std::fmt::Debug for ReuseOwner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The key tag is left out on purpose.
        f.debug_struct("ReuseOwner")
            .field("conn_id", &self.conn_id)
            .field("session_id", &self.session_id)
            .field("job_id", &self.job_id)
            .finish_non_exhaustive()
    }
}

/// What to do with the kept context for one request (plan D22c).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReusePlan {
    /// Drop the kept context and decode the whole prompt.
    Fresh,
    /// The prompt extends what the context holds: decode from `from`.
    Continue { from: usize },
    /// Restore snapshot `snapshot_index`, cut the context back to `from` (the
    /// snapshot's position) and decode from there.
    Restore { snapshot_index: usize, from: usize },
    /// No snapshot fits: try to cut the context back to `from` directly. A
    /// plain attention model allows it; a recurrent model refuses, and the
    /// engine then starts fresh.
    Truncate { from: usize },
}

/// Length of the common prefix of `a` and `b`.
pub fn common_prefix_len(a: &[i32], b: &[i32]) -> usize {
    a.iter().zip(b.iter()).take_while(|(x, y)| x == y).count()
}

/// Decide how a request of the SAME owner uses the kept context.
///
/// `kept_tokens` is what the kept context holds, `snapshot_positions` the
/// positions of its snapshots in ascending order, `prompt` the new prompt.
/// At least one prompt token is always left to decode, because the first
/// sampled token needs fresh logits.
pub fn plan_reuse(kept_tokens: &[i32], snapshot_positions: &[usize], prompt: &[i32]) -> ReusePlan {
    let lcp = common_prefix_len(kept_tokens, prompt);
    if !kept_tokens.is_empty() && lcp == kept_tokens.len() && prompt.len() > kept_tokens.len() {
        return ReusePlan::Continue { from: lcp };
    }
    for (index, &pos) in snapshot_positions.iter().enumerate().rev() {
        if pos > 0 && pos <= lcp && pos < prompt.len() {
            return ReusePlan::Restore {
                snapshot_index: index,
                from: pos,
            };
        }
    }
    // lcp > 0 implies the prompt is not empty
    let from = lcp.min(prompt.len().saturating_sub(1));
    if from > 0 {
        return ReusePlan::Truncate { from };
    }
    ReusePlan::Fresh
}

/// How the prompt tokens `from..len` are decoded when a turn-boundary
/// snapshot may be taken on the way: the position to snapshot at (if any) and
/// the token ranges to decode, in order, none of them empty.
///
/// A snapshot is taken at `boundary` only when it is not behind the reused
/// part (`boundary >= from`) and not at position 0. With `boundary == from`
/// the snapshot comes before anything is decoded and there is one range; a
/// zero-token decode is an error in llama.cpp and must never be asked for.
/// The caller takes the snapshot just before decoding the range that starts
/// at the returned position.
pub fn prefill_segments(
    from: usize,
    boundary: Option<usize>,
    len: usize,
) -> (Option<usize>, Vec<std::ops::Range<usize>>) {
    if from >= len {
        return (None, Vec::new());
    }
    match boundary {
        Some(b) if b >= from && b > 0 && b < len => {
            let mut ranges = Vec::with_capacity(2);
            if b > from {
                ranges.push(from..b);
            }
            ranges.push(b..len);
            (Some(b), ranges)
        }
        _ => (None, vec![from..len]),
    }
}

/// Index of the LAST occurrence of `marker` in `prompt`: the start of the
/// turn the model is about to write.
pub fn turn_boundary(prompt: &[i32], marker: i32) -> Option<usize> {
    prompt.iter().rposition(|t| *t == marker)
}

/// Add a snapshot taken at `pos`, keeping the list ascending and at most
/// `max` long (the oldest goes first). A snapshot already at `pos` is
/// replaced.
pub fn push_snapshot<T>(snapshots: &mut Vec<(usize, T)>, pos: usize, data: T, max: usize) {
    snapshots.retain(|(p, _)| *p != pos);
    let at = snapshots.partition_point(|(p, _)| *p < pos);
    snapshots.insert(at, (pos, data));
    while snapshots.len() > max {
        snapshots.remove(0);
    }
}

/// Which kept contexts a release call drops.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReleaseWhich {
    /// Kept for this connection id.
    Conn(String),
    /// Kept for this job id.
    Job(u64),
    /// Every kept context.
    All,
}

impl ReleaseWhich {
    /// Whether a context kept for `owner` is covered.
    pub fn covers(&self, owner: &ReuseOwner) -> bool {
        match self {
            ReleaseWhich::Conn(conn_id) => owner.conn_id == *conn_id,
            ReleaseWhich::Job(job_id) => owner.job_id == *job_id,
            ReleaseWhich::All => true,
        }
    }
}

/// Counters and the state of the slot, for tests, the load gate and logs.
/// Counts and sizes only.
#[derive(Debug, Clone, Default)]
pub struct ReuseStats {
    /// Requests with an owner that decoded the whole prompt.
    pub fresh: u64,
    /// Requests that continued the kept context.
    pub continued: u64,
    /// Requests that restored a turn-boundary snapshot.
    pub restored: u64,
    /// Requests that cut the kept context back without a snapshot.
    pub truncated: u64,
    /// Kept contexts displaced by another owner or by a request with no owner.
    pub evicted: u64,
    /// Kept contexts dropped by a release call or the idle sweep.
    pub released: u64,
    pub last_reused_tokens: usize,
    pub last_decoded_prompt_tokens: usize,
    /// Whether a context is kept now.
    pub kept: bool,
    pub kept_tokens: usize,
    pub snapshots: usize,
    pub snapshot_bytes: usize,
}

/// Recurrent-state snapshot bytes. Zeroised when dropped; `Debug` prints the
/// length only.
pub(crate) struct SnapshotBytes(Vec<u8>);

impl SnapshotBytes {
    pub(crate) fn new(bytes: Vec<u8>) -> Self {
        Self(bytes)
    }

    pub(crate) fn as_slice(&self) -> &[u8] {
        &self.0
    }

    pub(crate) fn as_mut_ptr(&mut self) -> *mut u8 {
        self.0.as_mut_ptr()
    }

    pub(crate) fn len(&self) -> usize {
        self.0.len()
    }
}

impl Drop for SnapshotBytes {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

impl std::fmt::Debug for SnapshotBytes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "SnapshotBytes({} bytes)", self.0.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn owner(conn: &str, session: &str, job: u64, key: u8) -> ReuseOwner {
        ReuseOwner::new(
            conn,
            session,
            job,
            &[key; 32],
            Arc::new(AtomicBool::new(true)),
        )
    }

    #[test]
    fn common_prefix_len_is_exact() {
        assert_eq!(common_prefix_len(&[], &[]), 0);
        assert_eq!(common_prefix_len(&[1, 2, 3], &[]), 0);
        assert_eq!(common_prefix_len(&[1, 2, 3], &[9, 2, 3]), 0);
        assert_eq!(common_prefix_len(&[1, 2, 3], &[1, 2, 4]), 2);
        assert_eq!(common_prefix_len(&[1, 2, 3], &[1, 2, 3]), 3);
        assert_eq!(common_prefix_len(&[1, 2, 3], &[1, 2, 3, 4]), 3);
        assert_eq!(common_prefix_len(&[1, 2, 3, 4], &[1, 2, 3]), 3);
    }

    #[test]
    fn continue_when_the_prompt_extends_the_kept_tokens() {
        assert_eq!(
            plan_reuse(&[1, 2, 3], &[], &[1, 2, 3, 4, 5]),
            ReusePlan::Continue { from: 3 }
        );
        // one new token is enough
        assert_eq!(
            plan_reuse(&[1, 2, 3], &[], &[1, 2, 3, 4]),
            ReusePlan::Continue { from: 3 }
        );
    }

    #[test]
    fn no_continue_when_the_prompt_is_not_longer_than_the_kept_tokens() {
        // the same prompt again: nothing would be left to decode, so the last
        // token is cut off and decoded again
        assert_eq!(
            plan_reuse(&[1, 2, 3], &[], &[1, 2, 3]),
            ReusePlan::Truncate { from: 2 }
        );
        // a prompt that is a strict prefix of the kept tokens
        assert_eq!(
            plan_reuse(&[1, 2, 3], &[], &[1, 2]),
            ReusePlan::Truncate { from: 1 }
        );
        // nothing kept
        assert_eq!(plan_reuse(&[], &[], &[1, 2]), ReusePlan::Fresh);
    }

    #[test]
    fn no_continue_when_the_last_kept_token_differs() {
        // an off-by-one in the prefix length would call this a continuation
        assert_eq!(
            plan_reuse(&[1, 2, 3], &[], &[1, 2, 9, 4]),
            ReusePlan::Truncate { from: 2 }
        );
    }

    #[test]
    fn restore_uses_a_snapshot_at_or_before_the_divergence() {
        let kept = [1, 2, 3, 4, 5, 6];
        // diverges at index 4; snapshot at 4 is usable (everything before it matches)
        assert_eq!(
            plan_reuse(&kept, &[2, 4], &[1, 2, 3, 4, 9, 9]),
            ReusePlan::Restore {
                snapshot_index: 1,
                from: 4
            }
        );
    }

    #[test]
    fn a_snapshot_past_the_divergence_is_never_used() {
        let kept = [1, 2, 3, 4, 5, 6];
        // diverges at index 3: the snapshot at 4 holds a token the prompt does not have
        assert_eq!(
            plan_reuse(&kept, &[4], &[1, 2, 3, 9, 9, 9]),
            ReusePlan::Truncate { from: 3 }
        );
        assert_eq!(
            plan_reuse(&kept, &[2, 4], &[1, 2, 3, 9, 9, 9]),
            ReusePlan::Restore {
                snapshot_index: 0,
                from: 2
            }
        );
    }

    #[test]
    fn a_snapshot_at_the_end_of_the_prompt_is_never_used() {
        // the prompt is exactly the first 4 kept tokens: restoring at 4 would
        // leave nothing to decode
        let kept = [1, 2, 3, 4, 5, 6];
        assert_eq!(
            plan_reuse(&kept, &[4], &[1, 2, 3, 4]),
            ReusePlan::Truncate { from: 3 }
        );
        assert_eq!(
            plan_reuse(&kept, &[2, 4], &[1, 2, 3, 4]),
            ReusePlan::Restore {
                snapshot_index: 0,
                from: 2
            }
        );
    }

    #[test]
    fn a_snapshot_at_position_zero_is_never_used() {
        assert_eq!(
            plan_reuse(&[1, 2, 3], &[0], &[1, 2, 9, 9]),
            ReusePlan::Truncate { from: 2 }
        );
        assert_eq!(plan_reuse(&[1, 2, 3], &[0], &[9, 9]), ReusePlan::Fresh);
    }

    #[test]
    fn truncate_at_the_divergence_when_no_snapshot_fits() {
        let kept = [1, 2, 3, 4, 5, 6];
        assert_eq!(
            plan_reuse(&kept, &[], &[1, 2, 3, 9, 9]),
            ReusePlan::Truncate { from: 3 }
        );
        // the prompt ends inside the common part: one token is left to decode
        assert_eq!(
            plan_reuse(&kept, &[], &[1, 2, 3]),
            ReusePlan::Truncate { from: 2 }
        );
    }

    #[test]
    fn fresh_when_nothing_is_shared() {
        let kept = [1, 2, 3];
        assert_eq!(plan_reuse(&kept, &[], &[9, 2, 3, 4]), ReusePlan::Fresh);
        // one shared token and a one-token prompt: nothing can be reused
        assert_eq!(plan_reuse(&kept, &[], &[1]), ReusePlan::Fresh);
        assert_eq!(plan_reuse(&kept, &[2], &[]), ReusePlan::Fresh);
    }

    #[test]
    fn a_snapshot_is_preferred_to_a_plain_cut() {
        let kept = [1, 2, 3, 4, 5, 6];
        assert_eq!(
            plan_reuse(&kept, &[2], &[1, 2, 3, 4, 9]),
            ReusePlan::Restore {
                snapshot_index: 0,
                from: 2
            }
        );
    }

    #[test]
    fn prefill_segments_split_at_the_boundary() {
        assert_eq!(
            prefill_segments(0, Some(6), 10),
            (Some(6), vec![0..6, 6..10])
        );
        assert_eq!(
            prefill_segments(4, Some(6), 10),
            (Some(6), vec![4..6, 6..10])
        );
    }

    #[test]
    fn prefill_segments_boundary_at_from_has_no_empty_range() {
        // snapshot first, then one decode: never a zero-token range
        assert_eq!(prefill_segments(6, Some(6), 10), (Some(6), vec![6..10]));
    }

    #[test]
    fn prefill_segments_no_snapshot_behind_the_reused_part() {
        assert_eq!(prefill_segments(7, Some(6), 10), (None, vec![7..10]));
    }

    #[test]
    fn prefill_segments_no_snapshot_at_position_zero() {
        assert_eq!(prefill_segments(0, Some(0), 10), (None, vec![0..10]));
    }

    #[test]
    fn prefill_segments_without_a_boundary_is_one_range() {
        assert_eq!(prefill_segments(0, None, 10), (None, vec![0..10]));
        assert_eq!(prefill_segments(9, None, 10), (None, vec![9..10]));
        // nothing to decode (never asked for by the engine): no range at all
        assert_eq!(prefill_segments(10, Some(10), 10), (None, vec![]));
        assert_eq!(prefill_segments(10, None, 10), (None, vec![]));
    }

    #[test]
    fn prefill_segments_cover_from_to_len_exactly() {
        for len in 1..8usize {
            for from in 0..len {
                for b in 0..len {
                    let (snap, ranges) = prefill_segments(from, Some(b), len);
                    let flat: Vec<usize> = ranges.iter().cloned().flatten().collect();
                    assert_eq!(flat, (from..len).collect::<Vec<_>>(), "{from} {b} {len}");
                    assert!(ranges.iter().all(|r| !r.is_empty()));
                    if let Some(p) = snap {
                        assert!(ranges.iter().any(|r| r.start == p));
                    }
                }
            }
        }
    }

    #[test]
    fn the_latest_usable_snapshot_wins() {
        let kept = [1, 2, 3, 4, 5, 6, 7, 8];
        assert_eq!(
            plan_reuse(&kept, &[2, 4, 6], &[1, 2, 3, 4, 5, 6, 9, 9]),
            ReusePlan::Restore {
                snapshot_index: 2,
                from: 6
            }
        );
    }

    #[test]
    fn the_same_prompt_again_restores_the_boundary_snapshot() {
        // regenerate: kept = prompt + reply, the prompt is sent again
        let kept = [1, 2, 3, 4, 5, 6, 7, 8];
        assert_eq!(
            plan_reuse(&kept, &[3], &[1, 2, 3, 4, 5]),
            ReusePlan::Restore {
                snapshot_index: 0,
                from: 3
            }
        );
    }

    #[test]
    fn turn_boundary_is_the_last_marker() {
        assert_eq!(turn_boundary(&[7, 1, 7, 2, 7, 3], 7), Some(4));
        assert_eq!(turn_boundary(&[7, 1, 2], 7), Some(0));
        assert_eq!(turn_boundary(&[1, 2, 3], 7), None);
        assert_eq!(turn_boundary(&[], 7), None);
    }

    #[test]
    fn same_session_needs_every_identity_field() {
        let a = owner("conn-1", "session-1", 11, 1);
        assert!(a.same_session(&owner("conn-1", "session-1", 11, 1)));
        // the alive flag is not part of the identity
        let mut b = owner("conn-1", "session-1", 11, 1);
        b.alive = Arc::new(AtomicBool::new(false));
        assert!(a.same_session(&b));
    }

    #[test]
    fn same_session_compares_the_key_tag() {
        // same ids, another session key
        let a = owner("conn-1", "session-1", 11, 1);
        assert!(!a.same_session(&owner("conn-1", "session-1", 11, 2)));
    }

    // In the three tests below the key tag is copied across, so only the one
    // field differs (the tag itself depends on the session id and job id).

    #[test]
    fn same_session_compares_the_job_id() {
        let a = owner("conn-1", "session-1", 11, 1);
        let mut b = a.clone();
        b.job_id = 12;
        assert!(!a.same_session(&b));
    }

    #[test]
    fn same_session_compares_the_connection_id() {
        let a = owner("conn-1", "session-1", 11, 1);
        let mut b = a.clone();
        b.conn_id = "conn-2".into();
        assert!(!a.same_session(&b));
    }

    #[test]
    fn same_session_compares_the_session_id() {
        let a = owner("conn-1", "session-1", 11, 1);
        let mut b = a.clone();
        b.session_id = "session-2".into();
        assert!(!a.same_session(&b));
    }

    #[test]
    fn key_tag_is_the_documented_hash() {
        let key = [5u8; 32];
        let o = ReuseOwner::new("c", "sess", 0x0102, &key, Arc::new(AtomicBool::new(true)));
        let mut h = Sha256::new();
        h.update(b"fabstir-ctx-reuse-v1");
        h.update(key);
        h.update(b"sess");
        h.update([0u8, 0, 0, 0, 0, 0, 1, 2]);
        let want: [u8; 32] = h.finalize().into();
        assert_eq!(o.key_tag, want);
    }

    #[test]
    fn key_tag_depends_on_the_session_key_the_session_and_the_job() {
        let base = owner("c", "s", 1, 1).key_tag;
        assert_ne!(base, owner("c", "s", 1, 2).key_tag, "session key");
        assert_ne!(base, owner("c", "t", 1, 1).key_tag, "session id");
        assert_ne!(base, owner("c", "s", 2, 1).key_tag, "job id");
        // the connection id is not in the tag (it is compared on its own)
        assert_eq!(base, owner("d", "s", 1, 1).key_tag);
    }

    #[test]
    fn debug_does_not_print_the_key_tag() {
        let o = owner("conn-1", "session-1", 11, 0xAB);
        let shown = format!("{o:?}");
        assert!(shown.contains("conn-1") && shown.contains("session-1"));
        assert!(!shown.contains("key_tag"), "{shown}");
        let first = format!("{}", o.key_tag[0]);
        let hex_first = format!("{:02x}", o.key_tag[0]);
        assert!(
            !shown.contains(&format!("[{first},")) && !shown.contains(&hex::encode(o.key_tag)),
            "{shown} {hex_first}"
        );
    }

    #[test]
    fn release_which_covers_by_connection_job_or_all() {
        let o = owner("conn-1", "session-1", 11, 1);
        assert!(ReleaseWhich::Conn("conn-1".into()).covers(&o));
        assert!(!ReleaseWhich::Conn("conn-2".into()).covers(&o));
        assert!(ReleaseWhich::Job(11).covers(&o));
        assert!(!ReleaseWhich::Job(12).covers(&o));
        assert!(ReleaseWhich::All.covers(&o));
    }

    #[test]
    fn push_snapshot_keeps_the_latest_three_in_order() {
        let mut s: Vec<(usize, u8)> = Vec::new();
        for (pos, v) in [(10, 1u8), (20, 2), (30, 3), (40, 4)] {
            push_snapshot(&mut s, pos, v, MAX_SNAPSHOTS);
        }
        assert_eq!(s, vec![(20, 2), (30, 3), (40, 4)]);
        // a position already present is replaced, not duplicated
        push_snapshot(&mut s, 30, 9, MAX_SNAPSHOTS);
        assert_eq!(s, vec![(20, 2), (30, 9), (40, 4)]);
        // an earlier position (after a restore further back) stays ascending
        push_snapshot(&mut s, 25, 7, MAX_SNAPSHOTS);
        assert_eq!(s, vec![(25, 7), (30, 9), (40, 4)]);
    }

    #[test]
    fn snapshot_bytes_debug_prints_the_length_only() {
        let s = SnapshotBytes::new(vec![0xEE; 5]);
        assert_eq!(format!("{s:?}"), "SnapshotBytes(5 bytes)");
        assert_eq!(s.len(), 5);
        assert_eq!(s.as_slice(), &[0xEE; 5]);
    }
}
