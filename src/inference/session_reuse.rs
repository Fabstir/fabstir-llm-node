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

/// Length of the common prefix of `a` and `b` (token ids).
pub fn common_prefix_len(a: &[i32], b: &[i32]) -> usize {
    common_prefix_len_of(a, b)
}

/// Length of the common prefix of `a` and `b`, for any key type (NV2, plan
/// D6: token ids, or the prompt keys of a prompt with images).
pub fn common_prefix_len_of<T: PartialEq>(a: &[T], b: &[T]) -> usize {
    a.iter().zip(b.iter()).take_while(|(x, y)| x == y).count()
}

/// Decide how a request of the SAME owner uses the kept context.
///
/// `kept_tokens` is what the kept context holds, `snapshot_positions` the
/// positions of its snapshots in ascending order, `prompt` the new prompt.
/// At least one prompt token is always left to decode, because the first
/// sampled token needs fresh logits.
///
/// Generic over the key type (NV2, plan D6): token ids for a text prompt,
/// one key per KV cell for a prompt with images. The positions here are KEY
/// INDICES; the engine maps them to rotary positions for the cut.
pub fn plan_reuse<T: PartialEq>(
    kept_tokens: &[T],
    snapshot_positions: &[usize],
    prompt: &[T],
) -> ReusePlan {
    let lcp = common_prefix_len_of(kept_tokens, prompt);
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

/// How the prompt tokens `from..len` are decoded when turn-boundary
/// snapshots may be taken on the way: the positions to snapshot at
/// (ascending) and the token ranges to decode, in order, none of them empty.
///
/// A snapshot is taken at a boundary only when it is not behind the reused
/// part (`boundary >= from`), not at position 0 and before the end of the
/// prompt. With `boundary == from` the snapshot comes before anything is
/// decoded; a zero-token decode is an error in llama.cpp and must never be
/// asked for. The caller takes each snapshot just before decoding the range
/// that starts at its position.
pub fn prefill_segments(
    from: usize,
    boundaries: &[usize],
    len: usize,
) -> (Vec<usize>, Vec<std::ops::Range<usize>>) {
    if from >= len {
        return (Vec::new(), Vec::new());
    }
    let mut usable: Vec<usize> = boundaries
        .iter()
        .copied()
        .filter(|b| *b >= from && *b > 0 && *b < len)
        .collect();
    usable.sort_unstable();
    usable.dedup();
    let mut ranges = Vec::with_capacity(usable.len() + 1);
    let mut start = from;
    for &b in &usable {
        if b > start {
            ranges.push(start..b);
        }
        start = b;
    }
    ranges.push(start..len);
    (usable, ranges)
}

/// Positions, ascending, of the last `max` starts of a turn written by the
/// role the model is about to write: the LAST occurrence of `marker`, and the
/// earlier occurrences that are followed by the same token as it is (in
/// ChatML the role name after the marker). Plan D22k.
///
/// The last one is the start of the reply about to be written; each earlier
/// one is where an earlier reply began. A snapshot at each lets the chat go
/// back to before that reply, so after a full read the context holds the same
/// rollback points as after `max` ordinary turns. The role token is read from
/// the prompt itself: a prompt whose earlier turns are marked differently
/// yields fewer positions, never a wrong one.
pub fn turn_boundaries<T: PartialEq>(prompt: &[T], marker: T, max: usize) -> Vec<usize> {
    let Some(last) = prompt.iter().rposition(|t| *t == marker) else {
        return Vec::new();
    };
    if max == 0 {
        return Vec::new();
    }
    let mut found = vec![last];
    if let Some(role) = prompt.get(last + 1) {
        let mut i = last;
        while found.len() < max && i > 0 {
            i -= 1;
            if prompt[i] == marker && prompt[i + 1] == *role {
                found.push(i);
            }
        }
    }
    found.reverse();
    found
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
        assert_eq!(prefill_segments(0, &[6], 10), (vec![6], vec![0..6, 6..10]));
        assert_eq!(prefill_segments(4, &[6], 10), (vec![6], vec![4..6, 6..10]));
    }

    #[test]
    fn prefill_segments_split_at_every_boundary() {
        // D22k: a full read stops at each reply start, not only the last
        assert_eq!(
            prefill_segments(0, &[3, 6, 8], 10),
            (vec![3, 6, 8], vec![0..3, 3..6, 6..8, 8..10])
        );
        // only the boundaries at or after the reused part count
        assert_eq!(
            prefill_segments(4, &[3, 6, 8], 10),
            (vec![6, 8], vec![4..6, 6..8, 8..10])
        );
    }

    #[test]
    fn prefill_segments_take_boundaries_in_any_order_once() {
        assert_eq!(
            prefill_segments(0, &[8, 3, 8, 6, 3], 10),
            (vec![3, 6, 8], vec![0..3, 3..6, 6..8, 8..10])
        );
    }

    #[test]
    fn prefill_segments_boundary_at_from_has_no_empty_range() {
        // snapshot first, then one decode: never a zero-token range
        assert_eq!(prefill_segments(6, &[6], 10), (vec![6], vec![6..10]));
        assert_eq!(
            prefill_segments(6, &[6, 8], 10),
            (vec![6, 8], vec![6..8, 8..10])
        );
    }

    #[test]
    fn prefill_segments_no_snapshot_behind_the_reused_part() {
        assert_eq!(prefill_segments(7, &[6], 10), (vec![], vec![7..10]));
    }

    #[test]
    fn prefill_segments_no_snapshot_at_position_zero() {
        assert_eq!(prefill_segments(0, &[0], 10), (vec![], vec![0..10]));
        assert_eq!(
            prefill_segments(0, &[0, 5], 10),
            (vec![5], vec![0..5, 5..10])
        );
    }

    #[test]
    fn prefill_segments_no_snapshot_at_or_past_the_end() {
        assert_eq!(prefill_segments(0, &[10], 10), (vec![], vec![0..10]));
        assert_eq!(
            prefill_segments(0, &[4, 10, 11], 10),
            (vec![4], vec![0..4, 4..10])
        );
    }

    #[test]
    fn prefill_segments_without_a_boundary_is_one_range() {
        assert_eq!(prefill_segments(0, &[], 10), (vec![], vec![0..10]));
        assert_eq!(prefill_segments(9, &[], 10), (vec![], vec![9..10]));
        // nothing to decode (never asked for by the engine): no range at all
        assert_eq!(prefill_segments(10, &[10], 10), (vec![], vec![]));
        assert_eq!(prefill_segments(10, &[], 10), (vec![], vec![]));
    }

    #[test]
    fn prefill_segments_cover_from_to_len_exactly() {
        for len in 1..8usize {
            for from in 0..len {
                for b1 in 0..=len {
                    for b2 in 0..=len {
                        let (snaps, ranges) = prefill_segments(from, &[b1, b2], len);
                        // the ranges are from..len, in order, none empty
                        assert_eq!(ranges.first().map(|r| r.start), Some(from));
                        assert_eq!(ranges.last().map(|r| r.end), Some(len));
                        for r in &ranges {
                            assert!(r.start < r.end, "empty range {r:?}");
                        }
                        for pair in ranges.windows(2) {
                            assert_eq!(pair[0].end, pair[1].start);
                        }
                        // every snapshot is at the start of a range, is not
                        // behind the reused part, not at 0, not at the end
                        for s in &snaps {
                            assert!(ranges.iter().any(|r| r.start == *s));
                            assert!(*s >= from && *s > 0 && *s < len);
                        }
                        // and every usable boundary is a snapshot
                        for b in [b1, b2] {
                            let usable = b >= from && b > 0 && b < len;
                            assert_eq!(snaps.contains(&b), usable, "b={b} from={from} len={len}");
                        }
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

    // ---- D22k: rollback points after a full read ----
    // marker 9; role tokens: 1 = user, 2 = assistant, 3 = system

    #[test]
    fn turn_boundaries_end_at_the_last_marker() {
        assert_eq!(
            turn_boundaries(&[9, 2, 5, 9, 2, 6, 9, 2], 9, 3),
            vec![0, 3, 6]
        );
        assert_eq!(turn_boundaries(&[9, 1, 5], 9, 3), vec![0]);
        assert_eq!(turn_boundaries(&[1, 2, 3], 9, 3), Vec::<usize>::new());
        assert_eq!(turn_boundaries(&[], 9, 3), Vec::<usize>::new());
    }

    #[test]
    fn turn_boundaries_are_reply_starts_only() {
        // system, user, assistant, user, assistant, user, assistant-to-write
        let prompt = [
            9, 3, 40, 9, 1, 50, 9, 2, 60, 9, 1, 51, 9, 2, 61, 9, 1, 52, 9, 2,
        ];
        // the user and system starts (0, 3, 9, 15) are never chosen
        assert_eq!(turn_boundaries(&prompt, 9, 3), vec![6, 12, 18]);
        assert_eq!(turn_boundaries(&prompt, 9, 8), vec![6, 12, 18]);
    }

    #[test]
    fn turn_boundaries_keep_the_last_max_only() {
        let prompt = [9, 2, 9, 2, 9, 2, 9, 2, 9, 2];
        assert_eq!(turn_boundaries(&prompt, 9, 3), vec![4, 6, 8]);
        assert_eq!(turn_boundaries(&prompt, 9, 1), vec![8]);
        assert_eq!(turn_boundaries(&prompt, 9, 0), Vec::<usize>::new());
    }

    #[test]
    fn turn_boundaries_with_nothing_after_the_last_marker_is_that_marker_alone() {
        // no role token to compare with: the old single boundary
        assert_eq!(turn_boundaries(&[9, 2, 5, 9, 2, 6, 9], 9, 3), vec![6]);
    }

    #[test]
    fn an_edit_right_after_a_full_read_goes_back_to_the_reply_before() {
        // Jules's case, 30 November: the kept context was dropped (idle), the
        // next message paid the full read, and an edit of that same message
        // paid it again because the read left one snapshot only.
        // three exchanges; the model is about to write the third reply
        let prompt = vec![
            9, 1, 50, 51, // 0: user 1
            9, 2, 60, 61, // 4: reply 1
            9, 1, 52, 53, // 8: user 2
            9, 2, 62, 63, // 12: reply 2
            9, 1, 54, 55, // 16: user 3
            9, 2, // 20: reply 3 starts
        ];
        let boundaries = turn_boundaries(&prompt, 9, MAX_SNAPSHOTS);
        let (snaps, ranges) = prefill_segments(0, &boundaries, prompt.len());
        assert_eq!(snaps, vec![4, 12, 20]);
        assert_eq!(ranges, vec![0..4, 4..12, 12..20, 20..22]);
        // the context then holds the prompt and the reply
        let mut kept = prompt.clone();
        kept.extend([64, 65]);
        // regenerate: the same prompt again
        assert_eq!(
            plan_reuse(&kept, &snaps, &prompt),
            ReusePlan::Restore {
                snapshot_index: 2,
                from: 20
            }
        );
        // user 3 edited: back to the start of reply 2
        let mut edited = prompt[..18].to_vec();
        edited.extend([99, 55, 9, 2]);
        assert_eq!(
            plan_reuse(&kept, &snaps, &edited),
            ReusePlan::Restore {
                snapshot_index: 1,
                from: 12
            }
        );
        // user 2 edited: back to the start of reply 1
        let mut edited = prompt[..10].to_vec();
        edited.extend([98, 9, 2]);
        assert_eq!(
            plan_reuse(&kept, &snaps, &edited),
            ReusePlan::Restore {
                snapshot_index: 0,
                from: 4
            }
        );
        // the edit's own prefill starts at the restored snapshot and adds the
        // new reply start; the restored position is not snapshotted twice
        let edited_boundaries: Vec<usize> = turn_boundaries(&edited, 9, MAX_SNAPSHOTS)
            .into_iter()
            .filter(|b| *b != 4)
            .collect();
        assert_eq!(
            prefill_segments(4, &edited_boundaries, edited.len()),
            (vec![11], vec![4..11, 11..13])
        );
    }

    #[test]
    fn a_continued_turn_adds_its_own_reply_start_only() {
        // kept = prompt + reply; the next prompt extends it by one exchange
        let kept = [9, 1, 50, 9, 2, 60, 61];
        let next = [9, 1, 50, 9, 2, 60, 61, 9, 1, 51, 9, 2];
        assert_eq!(
            plan_reuse(&kept, &[3], &next),
            ReusePlan::Continue { from: 7 }
        );
        let boundaries = turn_boundaries(&next, 9, MAX_SNAPSHOTS);
        assert_eq!(boundaries, vec![3, 10]);
        assert_eq!(
            prefill_segments(7, &boundaries, next.len()),
            (vec![10], vec![7..10, 10..12])
        );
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
