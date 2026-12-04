// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! NV2 (plan `IMPLEMENTATION-UKH1-NATIVE-VISION.md`, D4, D5, D6): the pure
//! half of a prompt with images.
//!
//! A prompt with images is a list of KEYS, one per KV cell: a text token is
//! `PromptKey::Text(id)` (the `<|vision_start|>` and `<|vision_end|>` tokens
//! llama.cpp puts around an image included), an image cell is
//! `PromptKey::Image(key, i)`. Beside the keys a [`PositionMap`] gives each
//! key's rotary position: after an image the position advances by the
//! image's `n_pos`, not by its cell count (plan G2, G11b), so a key's index is
//! no longer its position. Context limits count cells (keys); the cut, the
//! kept-context check and generation use positions (plan D5).
//!
//! A text-only prompt is one `Text` key per token and the identity map, so
//! everything here reduces to the code before NV2 for it.
//!
//! Nothing here touches llama.cpp, so all of it is tested without a model.
//! Nothing here logs; the `Debug` of a key never prints an image key.

use crate::inference::session_reuse::{plan_reuse, turn_boundaries, ReusePlan};
use anyhow::{anyhow, Result};
use std::ops::Range;

/// One KV cell of a prompt (plan D6).
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum PromptKey {
    /// A text token id.
    Text(i32),
    /// Cell `i` of the image whose reuse key is the array
    /// (`native_vision::image_key`).
    Image([u8; 32], u32),
}

impl std::fmt::Debug for PromptKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PromptKey::Text(id) => write!(f, "Text({id})"),
            // the image key is a hash of the pixels: never printed
            PromptKey::Image(_, i) => write!(f, "Image(cell {i})"),
        }
    }
}

/// The size of one image as llama.cpp will evaluate it (plan D5): `n_tokens`
/// cells (the `<|vision_start|>` and `<|vision_end|>` tokens included) and
/// `n_pos` positions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImageSize {
    pub n_tokens: usize,
    pub n_pos: usize,
}

/// One chunk of what `MtmdContext::tokenize` returned, as plain data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChunkInfo {
    Text(Vec<i32>),
    Image {
        n_tokens: usize,
        n_pos: usize,
    },
    /// Anything else (audio): always refused.
    Other,
}

/// The shape-checked chunks of one image: text, image, text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupChunks {
    /// The tokens before the image (`<|vision_start|>`).
    pub before: Vec<i32>,
    pub image_cells: usize,
    pub image_n_pos: usize,
    /// The tokens after the image (`<|vision_end|>`).
    pub after: Vec<i32>,
}

impl GroupChunks {
    /// Cells and positions of the whole group, as `total_tokens()` and
    /// `total_positions()` report them.
    pub fn size(&self) -> ImageSize {
        ImageSize {
            n_tokens: self.before.len() + self.image_cells + self.after.len(),
            n_pos: self.before.len() + self.image_n_pos + self.after.len(),
        }
    }
}

/// Check that the marker alone tokenised with one bitmap gave exactly a text
/// chunk, one image chunk and a text chunk, each non-empty (plan G3, D4).
/// Anything else is an error: the layout below relies on that shape.
pub fn group_from_chunks(chunks: &[ChunkInfo]) -> Result<GroupChunks> {
    match chunks {
        [ChunkInfo::Text(before), ChunkInfo::Image { n_tokens, n_pos }, ChunkInfo::Text(after)]
            if !before.is_empty() && !after.is_empty() && *n_tokens > 0 && *n_pos > 0 =>
        {
            Ok(GroupChunks {
                before: before.clone(),
                image_cells: *n_tokens,
                image_n_pos: *n_pos,
                after: after.clone(),
            })
        }
        _ => Err(anyhow!(
            "unexpected image chunk layout ({} chunks): expected text, image, text",
            chunks.len()
        )),
    }
}

/// The position of every key of a prompt (plan D6, `pos_at`).
#[derive(Clone, PartialEq, Eq)]
pub enum PositionMap {
    /// Key `i` is at position `i` (every text-only prompt).
    Identity { len: usize },
    /// `pos[i]` is key `i`'s position; `end` the position of the next key.
    Explicit { pos: Vec<i32>, end: i32 },
}

impl std::fmt::Debug for PositionMap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PositionMap::Identity { len } => write!(f, "PositionMap::Identity({len})"),
            PositionMap::Explicit { pos, end } => {
                write!(f, "PositionMap::Explicit(keys={}, end={end})", pos.len())
            }
        }
    }
}

impl PositionMap {
    pub fn identity(len: usize) -> Self {
        PositionMap::Identity { len }
    }

    /// Number of keys.
    pub fn len(&self) -> usize {
        match self {
            PositionMap::Identity { len } => *len,
            PositionMap::Explicit { pos, .. } => pos.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn is_identity(&self) -> bool {
        matches!(self, PositionMap::Identity { .. })
    }

    /// Position of key `i`. `i == len()` is the next key's position (`end`).
    pub fn pos(&self, i: usize) -> i32 {
        match self {
            PositionMap::Identity { .. } => i as i32,
            PositionMap::Explicit { pos, end } => pos.get(i).copied().unwrap_or(*end),
        }
    }

    /// The position the next key (the first generated token) takes.
    pub fn end(&self) -> i32 {
        match self {
            PositionMap::Identity { len } => *len as i32,
            PositionMap::Explicit { end, .. } => *end,
        }
    }

    /// Position of the last key, `-1` when there is none: what
    /// `kv_cache_seq_pos_max(0)` must report for a context that holds
    /// exactly these keys (plan G11b, D6).
    pub fn last_pos(&self) -> i32 {
        match self {
            PositionMap::Identity { len } => *len as i32 - 1,
            PositionMap::Explicit { pos, .. } => pos.last().copied().unwrap_or(-1),
        }
    }

    /// Append `n` keys at running positions from `end` (generated tokens).
    pub fn push_running(&mut self, n: usize) {
        match self {
            PositionMap::Identity { len } => *len += n,
            PositionMap::Explicit { pos, end } => {
                for _ in 0..n {
                    pos.push(*end);
                    *end += 1;
                }
            }
        }
    }
}

/// One image in a prompt's key list: `first` is its `<|vision_start|>` key,
/// `last` its `<|vision_end|>` key, `cells` the image cells between.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageGroup {
    /// Index of the image in the request's image list.
    pub image: usize,
    pub first: usize,
    pub last: usize,
    pub cells: Range<usize>,
}

/// One part of a prompt for [`PromptLayout::build`]. `Debug` never prints an
/// image's key (a hash of its pixels).
#[derive(Clone)]
pub enum LayoutPart {
    Text(Vec<i32>),
    Image { key: [u8; 32], chunks: GroupChunks },
}

impl std::fmt::Debug for LayoutPart {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LayoutPart::Text(ids) => f.debug_tuple("Text").field(ids).finish(),
            LayoutPart::Image { chunks, .. } => {
                f.debug_struct("Image").field("chunks", chunks).finish()
            }
        }
    }
}

/// A prompt as keys, positions and image groups.
#[derive(Debug, Clone)]
pub struct PromptLayout {
    pub keys: Vec<PromptKey>,
    pub map: PositionMap,
    pub groups: Vec<ImageGroup>,
}

impl PromptLayout {
    /// A text-only prompt: one key per token, the identity map.
    pub fn text_only(ids: &[i32]) -> Self {
        PromptLayout {
            keys: ids.iter().map(|&t| PromptKey::Text(t)).collect(),
            map: PositionMap::identity(ids.len()),
            groups: Vec::new(),
        }
    }

    /// Lay the parts out in order (plan D4, D5, G11b): text keys at running
    /// positions; each image's cells all at the image's start position
    /// (`pos_0`), after which the running position advances by the image's
    /// `n_pos`. With no image part the map is the identity. The last key must
    /// be text (the assistant header: the first sampled token needs its
    /// logits).
    pub fn build(parts: &[LayoutPart]) -> Result<Self> {
        let has_image = parts.iter().any(|p| matches!(p, LayoutPart::Image { .. }));
        if !has_image {
            let ids: Vec<i32> = parts
                .iter()
                .flat_map(|p| match p {
                    LayoutPart::Text(t) => t.clone(),
                    LayoutPart::Image { .. } => Vec::new(),
                })
                .collect();
            if ids.is_empty() {
                return Err(anyhow!("the prompt has no tokens"));
            }
            return Ok(Self::text_only(&ids));
        }
        let mut keys = Vec::new();
        let mut pos = Vec::new();
        let mut groups = Vec::new();
        let mut running: i32 = 0;
        fn push_text(keys: &mut Vec<PromptKey>, pos: &mut Vec<i32>, t: i32, r: &mut i32) {
            keys.push(PromptKey::Text(t));
            pos.push(*r);
            *r += 1;
        }
        for part in parts {
            match part {
                LayoutPart::Text(ids) => {
                    for &t in ids {
                        push_text(&mut keys, &mut pos, t, &mut running);
                    }
                }
                LayoutPart::Image { key, chunks } => {
                    let first = keys.len();
                    for &t in &chunks.before {
                        push_text(&mut keys, &mut pos, t, &mut running);
                    }
                    let start = keys.len();
                    for i in 0..chunks.image_cells {
                        keys.push(PromptKey::Image(*key, i as u32));
                        pos.push(running);
                    }
                    running += chunks.image_n_pos as i32;
                    let cells = start..keys.len();
                    for &t in &chunks.after {
                        push_text(&mut keys, &mut pos, t, &mut running);
                    }
                    groups.push(ImageGroup {
                        image: groups.len(),
                        first,
                        last: keys.len() - 1,
                        cells,
                    });
                }
            }
        }
        let last_is_text = matches!(keys.last(), Some(PromptKey::Text(_)))
            && groups.last().is_none_or(|g| g.last < keys.len() - 1);
        if !last_is_text {
            return Err(anyhow!("a prompt with images must end with text"));
        }
        Ok(PromptLayout {
            keys,
            map: PositionMap::Explicit { pos, end: running },
            groups,
        })
    }

    /// KV cells the prompt fills: what the context limit counts (plan D5).
    pub fn cells(&self) -> usize {
        self.keys.len()
    }

    /// The token id of a text key.
    pub fn text_token(&self, i: usize) -> Option<i32> {
        match self.keys.get(i) {
            Some(PromptKey::Text(t)) => Some(*t),
            _ => None,
        }
    }

    /// The prompt's image keys (one per group), in order.
    pub fn image_count(&self) -> usize {
        self.groups.len()
    }

    /// Cells taken by images (group cells, the vision tokens included).
    pub fn image_cells(&self) -> usize {
        self.groups.iter().map(|g| g.last + 1 - g.first).sum()
    }
}

/// The context limit on CELLS, never positions (plan D5; `engine.rs` before
/// NV2 refused a prompt of `n_ctx` tokens or more, with this message).
pub fn check_prompt_fits(layout: &PromptLayout, context_size: usize) -> Result<()> {
    let cells = layout.cells();
    if cells >= context_size {
        let overflow = cells - context_size;
        return Err(anyhow!(
            "Prompt ({cells} tokens) exceeds context window ({context_size} tokens) by {overflow} tokens"
        ));
    }
    Ok(())
}

/// Lower a cut point that falls inside an image group to the group's first
/// key (plan G11b): a cut never splits `<|vision_start|>`..`<|vision_end|>`.
/// "Inside" is after the group's first key and at or before its last.
pub fn clean_cut(groups: &[ImageGroup], from: usize) -> usize {
    for g in groups {
        if from > g.first && from <= g.last {
            return g.first;
        }
    }
    from
}

/// [`plan_reuse`] over keys with every cut point made clean against both the
/// kept context's groups and the prompt's (plan D6, G11b). A plan whose
/// point moves becomes a plain cut at the clean point (or fresh at 0).
pub fn plan_reuse_keys(
    kept: &[PromptKey],
    kept_groups: &[ImageGroup],
    snapshots: &[usize],
    prompt: &[PromptKey],
    prompt_groups: &[ImageGroup],
) -> ReusePlan {
    let plan = plan_reuse(kept, snapshots, prompt);
    let clean = |from: usize| clean_cut(kept_groups, from).min(clean_cut(prompt_groups, from));
    let moved = |c: usize| {
        if c > 0 {
            ReusePlan::Truncate { from: c }
        } else {
            ReusePlan::Fresh
        }
    };
    match plan {
        ReusePlan::Fresh => ReusePlan::Fresh,
        ReusePlan::Continue { from } | ReusePlan::Restore { from, .. } => {
            let c = clean(from);
            if c == from {
                plan
            } else {
                moved(c)
            }
        }
        ReusePlan::Truncate { from } => moved(clean(from)),
    }
}

/// Snapshot points of a prompt: [`turn_boundaries`] over its keys, without
/// any that would fall inside an image group (plan D6: snapshots stay at
/// `<|im_start|>` text keys, never inside an image).
pub fn snapshot_boundaries(
    keys: &[PromptKey],
    marker: i32,
    groups: &[ImageGroup],
    max: usize,
) -> Vec<usize> {
    turn_boundaries(keys, PromptKey::Text(marker), max)
        .into_iter()
        .filter(|&b| clean_cut(groups, b) == b)
        .collect()
}

/// Where `kv_cache_seq_rm` cuts for a cut at key `from` (plan D6): the
/// key's POSITION, never its index.
pub fn cut_position(map: &PositionMap, from: usize) -> u32 {
    map.pos(from).max(0) as u32
}

/// What `kv_cache_seq_pos_max(0)` must report after a cut at key `from`:
/// the position of the key before it, `-1` for a cut at 0.
pub fn pos_max_after_cut(map: &PositionMap, from: usize) -> i32 {
    if from == 0 {
        -1
    } else {
        map.pos(from - 1)
    }
}

/// The kept-context sanity check (plan D6): the context's highest position
/// is the position of the last decoded key, not the key count minus one.
pub fn kept_context_is_consistent(pos_max: i32, map: &PositionMap) -> bool {
    pos_max == map.last_pos()
}

/// One decode call of a prompt read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecodeStep {
    /// One `llama_decode` of the text keys in the range (at most `n_batch`).
    Text(Range<usize>),
    /// `eval_chunks` of the image group with this index.
    Group(usize),
}

/// The decode calls for the keys in `range`, in order (plan D4): text in
/// batches of at most `batch_size` (exactly the loop before NV2 when there is
/// no group), each image group whole. A range that starts or ends inside a
/// group is an error.
pub fn decode_steps(
    range: Range<usize>,
    groups: &[ImageGroup],
    batch_size: usize,
) -> Result<Vec<DecodeStep>> {
    if batch_size == 0 {
        return Err(anyhow!("batch size is 0"));
    }
    let mut steps = Vec::new();
    let mut i = range.start;
    while i < range.end {
        if let Some((gi, g)) = groups.iter().enumerate().find(|(_, g)| g.first == i) {
            if g.last >= range.end {
                return Err(anyhow!("a decode range ends inside an image"));
            }
            steps.push(DecodeStep::Group(gi));
            i = g.last + 1;
            continue;
        }
        if groups.iter().any(|g| i > g.first && i <= g.last) {
            return Err(anyhow!("a decode range starts inside an image"));
        }
        let next_group = groups
            .iter()
            .map(|g| g.first)
            .filter(|&f| f > i && f < range.end)
            .min()
            .unwrap_or(range.end);
        while i < next_group {
            let end = (i + batch_size).min(next_group);
            steps.push(DecodeStep::Text(i..end));
            i = end;
        }
    }
    Ok(steps)
}

/// The marker count of a prompt must equal its image count (plan D4, D12),
/// checked before any engine work.
pub fn check_marker_count(prompt: &str, marker: &str, images: usize) -> Result<()> {
    let markers = crate::api::native_vision::count_markers(prompt, marker);
    if markers != images {
        return Err(anyhow!(
            "the prompt has {markers} image markers but the request carries {images} images"
        ));
    }
    Ok(())
}
