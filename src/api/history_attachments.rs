// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! Documents and images kept through summarising (KA1, node 8.78.0). Plan:
//! `docs/development/IMPLEMENTATION-KEPT-ATTACHMENTS.md`.
//!
//! When a summarising chat's stored messages leave the window, the model's
//! input becomes: the summary, then one "kept block" holding every attached
//! document of the summarised part word for word and one marker for every
//! image the host still holds, then the recent messages exactly as stored.
//! Messages are never rewritten. Past three quarters of the usable window
//! the oldest attachments (least recently sent) are dropped: summarised as
//! before, named to the model, and reported to the page by position.
//!
//! Pure on purpose (plan D14): text and numbers in, text and numbers out.
//! Nothing here logs; the server's log lines for this work come from
//! [`log_line`], which takes numbers only. No document name, text or digest
//! ever leaves through a log or a plain frame.

use crate::api::native_vision::{media_marker, strip_media_marker};
use crate::job_processor::Message;
use crate::utils::context::{
    stable_history_start_within, HISTORY_FIXED_OVERHEAD_TOKENS, HISTORY_MESSAGE_OVERHEAD_TOKENS,
};
use std::collections::{BTreeMap, BTreeSet};

/// The operator's off switch (plan D13): unset, empty or `true` = on wherever
/// summarising is on; `false` = off; anything else refuses the start.
pub const KEEP_SETTING: &str = "SESSION_HISTORY_KEEP_ATTACHMENTS";
/// Keeping needs a window of at least this many tokens (plan D1, R6).
pub const KEEP_MIN_CONTEXT_TOKENS: usize = 65_536;
/// Added to a document's own count, for the tokens that differ at its edges.
pub const ATTACHMENT_OVERHEAD_TOKENS: usize = 8;
/// Room the caller keeps for the kept block's label lines (plan D6).
pub const KEPT_LABEL_TOKENS: usize = 160;
/// Room for the "no longer in view" line when anything is dropped; the line
/// is at most this many BYTES, so at most this many tokens (section 4).
pub const DROPPED_LINE_MAX_TOKENS: usize = 700;
/// FILE blocks recognised in one message (plan D2).
pub const MAX_BLOCKS_PER_MESSAGE: usize = 64;
/// A dropped document's name is cut to this many bytes in the line.
pub const DROPPED_NAME_MAX_BYTES: usize = 60;
/// At most this many dropped documents are named; the rest are counted.
pub const DROPPED_NAMES_MAX: usize = 6;

const OPEN_PREFIX: &str = "=== FILE: ";
const OPEN_SUFFIX: &str = " ===";
const CLOSE_LINE: &str = "=== END OF FILE ===";
const USER_LABEL: &str = "User: ";
const ASSISTANT_LABEL: &str = "Assistant: ";

const DOCUMENTS_LABEL: &str =
    "[Documents the user attached earlier in this conversation, kept in full.]";
const DOCUMENTS_END: &str = "[End of the kept documents.]";
const IMAGES_LABEL: &str = "[Images the user attached earlier in this conversation, oldest first.]";

/// Whether keeping applies to a turn's settings (plan D1): summarising
/// applies to it, the operator has not switched keeping off, and the window
/// is at least `min_ctx`. The turn's other conditions (exact counts, a new
/// message that can run on its own) are the planner's.
pub fn keeping_applies(compaction: bool, keep: bool, n_ctx: usize, min_ctx: usize) -> bool {
    compaction && keep && n_ctx >= min_ctx
}

/// One FILE block of a user message (plan D2): `start..end` is its text in
/// the message's bytes, from the first `=` of the opening line to the last
/// `=` of the closing line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileBlock {
    pub start: usize,
    pub end: usize,
    pub name: String,
}

impl FileBlock {
    pub fn text<'a>(&self, content: &'a str) -> &'a str {
        &content[self.start..self.end]
    }
}

/// The name of an opening line, and where its first `=` is in the line.
fn opening_line(line: &str) -> Option<(usize, &str)> {
    let (at, body) = match line.strip_prefix(USER_LABEL) {
        Some(body) => (USER_LABEL.len(), body),
        None => (0, line),
    };
    let name = body.strip_prefix(OPEN_PREFIX)?.strip_suffix(OPEN_SUFFIX)?;
    (!name.is_empty()).then_some((at, name))
}

/// The FILE blocks of one user message, in text order, found in ONE pass
/// over its lines (plan D2). A line is compared without the `\r`, spaces and
/// tabs at its end; nothing is ignored at its start. A closing line pairs
/// with the NEAREST opening line before it; an opening line met while
/// another waits replaces it; a closing line with none waiting is text.
/// While none waits, a line beginning `Assistant: ` starts a stretch in
/// which marker lines are text, until a line beginning `User: `. At most
/// [`MAX_BLOCKS_PER_MESSAGE`] blocks.
pub fn find_file_blocks(content: &str) -> Vec<FileBlock> {
    let mut blocks = Vec::new();
    let mut waiting: Option<(usize, &str)> = None;
    let mut quoted = false;
    let mut line_start = 0;
    for line in content.split('\n') {
        let at = line_start;
        line_start += line.len() + 1;
        if blocks.len() == MAX_BLOCKS_PER_MESSAGE {
            break;
        }
        if waiting.is_none() {
            if quoted {
                if !line.starts_with(USER_LABEL) {
                    continue;
                }
                quoted = false;
            } else if line.starts_with(ASSISTANT_LABEL) {
                quoted = true;
                continue;
            }
        }
        let trimmed = line.trim_end_matches([' ', '\t', '\r']);
        if let Some((offset, name)) = opening_line(trimmed) {
            waiting = Some((at + offset, name));
        } else if trimmed == CLOSE_LINE {
            if let Some((start, name)) = waiting.take() {
                blocks.push(FileBlock {
                    start,
                    end: at + trimmed.len(),
                    name: name.to_string(),
                });
            }
        }
    }
    blocks
}

/// The line that stands for a document (section 4).
pub fn stand_in(name: &str) -> String {
    format!("[Attached document \"{name}\"]")
}

/// `content` with each block replaced by its stand-in, except those for
/// which `full(ordinal)` is true, which stay word for word.
fn replace_blocks(content: &str, blocks: &[FileBlock], full: impl Fn(usize) -> bool) -> String {
    let mut out = String::with_capacity(content.len());
    let mut from = 0;
    for (k, block) in blocks.iter().enumerate() {
        if full(k) {
            continue;
        }
        out.push_str(&content[from..block.start]);
        out.push_str(&stand_in(&block.name));
        from = block.end;
    }
    out.push_str(&content[from..]);
    out
}

/// A message's own text (plan D5): every block replaced by its stand-in.
pub fn stand_in_form(content: &str, blocks: &[FileBlock]) -> String {
    replace_blocks(content, blocks, |_| false)
}

/// The summary writer's form of a message (plan D9): a LIVE document is its
/// stand-in, a dropped one (`dropped(ordinal)`) stays in full.
pub fn transcript_form(
    content: &str,
    blocks: &[FileBlock],
    dropped: impl Fn(usize) -> bool,
) -> String {
    replace_blocks(content, blocks, dropped)
}

/// One image of a message, as the planner sees it: whether the host still
/// holds its pixels, and its recorded tokens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImageInfo {
    pub held: bool,
    pub tokens: usize,
}

/// What a chat holds in documents (plan D3, D5): the blocks of every stored
/// user message and of the new one (index `n`), and the distinct documents.
#[derive(Debug, Clone)]
pub struct Survey {
    /// Per message, stored ones then the new one.
    blocks: Vec<Vec<FileBlock>>,
    /// Per message: a user message (the new one always is).
    users: Vec<bool>,
    /// Per message and block: its document.
    doc_of: Vec<Vec<usize>>,
    /// Distinct documents: block text (name line included) and name.
    docs: Vec<(String, String)>,
}

impl Survey {
    /// Survey the stored `messages` and the new message `latest`. Only user
    /// messages are searched. Two blocks are one document when their text
    /// is byte for byte equal (compared as text; no digest is made).
    pub fn new(messages: &[Message], latest: &str) -> Self {
        let mut blocks = Vec::with_capacity(messages.len() + 1);
        let mut users = Vec::with_capacity(messages.len() + 1);
        let mut doc_of = Vec::with_capacity(messages.len() + 1);
        let mut docs: Vec<(String, String)> = Vec::new();
        let mut seen: BTreeMap<String, usize> = BTreeMap::new();
        let contents = messages
            .iter()
            .map(|m| (m.role == "user", m.content.as_str()))
            .chain(std::iter::once((true, latest)));
        for (user, content) in contents {
            let found = if user {
                find_file_blocks(content)
            } else {
                Vec::new()
            };
            let ids = found
                .iter()
                .map(|b| {
                    let text = b.text(content);
                    match seen.get(text) {
                        Some(id) => *id,
                        None => {
                            let id = docs.len();
                            docs.push((text.to_string(), b.name.clone()));
                            seen.insert(text.to_string(), id);
                            id
                        }
                    }
                })
                .collect();
            blocks.push(found);
            users.push(user);
            doc_of.push(ids);
        }
        Self {
            blocks,
            users,
            doc_of,
            docs,
        }
    }

    /// The number of stored messages surveyed.
    pub fn stored(&self) -> usize {
        self.blocks.len() - 1
    }

    pub fn has_documents(&self) -> bool {
        !self.docs.is_empty()
    }

    pub fn blocks(&self, message: usize) -> &[FileBlock] {
        &self.blocks[message]
    }

    /// A document's text (its block, name line included) and its name.
    pub fn document(&self, doc: usize) -> (&str, &str) {
        let (text, name) = &self.docs[doc];
        (text, name)
    }

    /// The texts of the one counting call (plan D5): each message's own
    /// form (its content when it has no block), the new message last, then
    /// each distinct document once.
    pub fn texts_to_count(&self, messages: &[Message], latest: &str) -> Vec<String> {
        let contents = messages
            .iter()
            .map(|m| m.content.as_str())
            .chain(std::iter::once(latest));
        contents
            .zip(&self.blocks)
            .map(|(content, blocks)| {
                if blocks.is_empty() {
                    content.to_string()
                } else {
                    stand_in_form(content, blocks)
                }
            })
            .chain(self.docs.iter().map(|(text, _)| text.clone()))
            .collect()
    }

    /// The chat's costs from the counts of [`Self::texts_to_count`] and each
    /// message's images (`images[i]`, stored messages then the new one; a
    /// missing entry is a message without images). `None` when the counts
    /// are not one per text.
    pub fn costs(&self, counts: &[usize], images: &[Vec<ImageInfo>]) -> Option<ChatCosts> {
        let n_messages = self.blocks.len();
        if counts.len() != n_messages + self.docs.len() {
            return None;
        }
        let doc_tokens: Vec<usize> = counts[n_messages..]
            .iter()
            .map(|c| c + ATTACHMENT_OVERHEAD_TOKENS)
            .collect();
        let mut attachments: Vec<Attachment> =
            (0..self.docs.len()).map(Attachment::Document).collect();
        let mut tokens: Vec<usize> = doc_tokens.clone();
        let mut messages = Vec::with_capacity(n_messages);
        for (i, count) in counts[..n_messages].iter().enumerate() {
            let mut own = *count;
            let mut atts: Vec<(usize, usize)> = self.doc_of[i]
                .iter()
                .map(|d| (*d, doc_tokens[*d]))
                .collect();
            for (ordinal, image) in images.get(i).into_iter().flatten().enumerate() {
                if image.held {
                    atts.push((attachments.len(), image.tokens));
                    attachments.push(Attachment::Image {
                        message: i,
                        ordinal,
                    });
                    tokens.push(image.tokens);
                } else {
                    // NV1 D8: a released image's tokens stay with its message
                    own += image.tokens;
                }
            }
            messages.push(MessageCost {
                user: self.users[i],
                own,
                atts,
            });
        }
        Some(ChatCosts {
            messages,
            text_tokens: counts[..n_messages].to_vec(),
            attachments,
            tokens,
        })
    }
}

/// What an attachment is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Attachment {
    /// A distinct document ([`Survey::document`]).
    Document(usize),
    /// A held image: its message and its place among that message's images.
    Image { message: usize, ordinal: usize },
}

/// One message as the window rule sees it (plan D5): whether it is a user
/// message, its own tokens, and each attachment occurrence in it, in order
/// (documents in text order, then images) as `(attachment, tokens)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageCost {
    pub user: bool,
    pub own: usize,
    pub atts: Vec<(usize, usize)>,
}

impl MessageCost {
    /// What the message costs when it is rendered.
    pub fn full(&self) -> usize {
        self.own + self.atts.iter().map(|(_, t)| t).sum::<usize>()
    }
}

/// A chat's costs: the stored messages then the new one, and its attachments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatCosts {
    pub messages: Vec<MessageCost>,
    /// Each message's own text count (its stand-in form), without images:
    /// what the summary writer reads of it.
    pub text_tokens: Vec<usize>,
    pub attachments: Vec<Attachment>,
    /// Each attachment's tokens.
    pub tokens: Vec<usize>,
}

impl ChatCosts {
    pub fn stored(&self) -> &[MessageCost] {
        &self.messages[..self.messages.len() - 1]
    }

    pub fn new_message(&self) -> &MessageCost {
        self.messages
            .last()
            .expect("the new message is always there")
    }
}

/// The result of [`plan_window`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowPlan {
    /// The first stored message the window keeps in view.
    pub start: usize,
    /// Per attachment: dropped on this turn.
    pub dropped: Vec<bool>,
    /// Per attachment: its position, the newest occurrence (message, place).
    pub positions: Vec<(usize, usize)>,
    /// The `extra` used, the dropped line's room included when anything is
    /// dropped.
    pub extra: usize,
}

impl WindowPlan {
    /// Attachments in D3's order: by position, oldest first.
    pub fn order(&self) -> Vec<usize> {
        let mut order: Vec<usize> = (0..self.positions.len()).collect();
        order.sort_by_key(|a| self.positions[*a]);
        order
    }

    pub fn any_dropped(&self) -> bool {
        self.dropped.iter().any(|d| *d)
    }
}

fn cost(tokens: usize) -> usize {
    tokens + HISTORY_MESSAGE_OVERHEAD_TOKENS
}

/// The window rule with attachments (plan D6; its model is
/// `temp/ka1/window-rule-model.py`). `history` are the stored messages,
/// `new` the new message, `attachments` how many attachment ids there are,
/// `extra` the caller's reserves (web search, summary, label lines).
pub fn plan_window(
    history: &[MessageCost],
    new: &MessageCost,
    attachments: usize,
    extra: usize,
    n_ctx: usize,
) -> WindowPlan {
    let budget = n_ctx - n_ctx / 8;
    let cap = budget * 3 / 4;
    let fixed = HISTORY_FIXED_OVERHEAD_TOKENS;
    let n = history.len();
    // each attachment's newest occurrence, and its tokens
    let mut positions = vec![(usize::MAX, usize::MAX); attachments];
    let mut tokens = vec![0usize; attachments];
    for (i, m) in history.iter().chain(std::iter::once(new)).enumerate() {
        for (j, (a, t)) in m.atts.iter().enumerate() {
            positions[*a] = (i, j);
            tokens[*a] = *t;
        }
    }
    let nothing = WindowPlan {
        start: 0,
        dropped: vec![false; attachments],
        positions: positions.clone(),
        extra,
    };
    // 1. the gate: everything in place, as today
    let all: usize =
        fixed + cost(new.full() + extra) + history.iter().map(|m| cost(m.full())).sum::<usize>();
    if all <= budget {
        return nothing;
    }
    // what a message costs with only the copies that are not positions
    let carried = |i: usize, m: &MessageCost| {
        m.own
            + m.atts
                .iter()
                .enumerate()
                .filter(|(j, (a, _))| positions[*a] != (i, *j))
                .map(|(_, (_, t))| t)
                .sum::<usize>()
    };
    let mut order: Vec<usize> = (0..attachments)
        .filter(|a| positions[*a].0 != usize::MAX)
        .collect();
    order.sort_by_key(|a| positions[*a]);
    let new_carried = carried(n, new);
    // 2. which attachments stay live
    let drop = |ex: usize| {
        let mut live: usize = order.iter().map(|a| tokens[*a]).sum();
        let hard = budget.saturating_sub(fixed + cost(new_carried + ex));
        let mut out = vec![false; attachments];
        for a in &order {
            if live <= cap && live <= hard {
                break;
            }
            if positions[*a].0 == n {
                break;
            }
            out[*a] = true;
            live -= tokens[*a];
        }
        (out, live)
    };
    let (mut dropped, mut live) = drop(extra);
    let mut extra = extra;
    if dropped.iter().any(|d| *d) {
        extra += DROPPED_LINE_MAX_TOKENS;
        (dropped, live) = drop(extra);
    }
    // 3. the conversation against what the live attachments leave
    let conversation: Vec<(bool, usize)> = history
        .iter()
        .enumerate()
        .map(|(i, m)| (m.user, carried(i, m)))
        .collect();
    let within = stable_history_start_within(
        &conversation,
        new_carried + extra,
        budget.saturating_sub(live),
    );
    // 4. a dropped attachment takes its message out
    let newest_dropped = (0..attachments)
        .filter(|a| dropped[*a])
        .map(|a| positions[a].0)
        .max();
    let after_dropped = match newest_dropped {
        Some(i) => (i + 1..n).find(|k| history[*k].user).unwrap_or(n),
        None => 0,
    };
    WindowPlan {
        start: within.max(after_dropped),
        dropped,
        positions,
        extra,
    }
}

/// What the page is told (plan D12): `[message, ordinal]` pairs, numbers only.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KeptReport {
    pub documents_kept: Vec<[usize; 2]>,
    pub documents_dropped: Vec<[usize; 2]>,
    pub images_kept: Vec<[usize; 2]>,
    pub images_dropped: Vec<[usize; 2]>,
}

/// What is kept on a turn for a render start (plan D7, D10, D12).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KeptView {
    /// Kept documents, in D3's order.
    pub documents: Vec<usize>,
    /// Kept images as (message, ordinal), in D3's order.
    pub images: Vec<(usize, usize)>,
    /// Dropped documents, newest first.
    pub dropped_documents: Vec<usize>,
    /// Dropped images: by the cap, and released ones before the window.
    pub dropped_images: usize,
    /// Tokens of the kept attachments.
    pub tokens: usize,
    pub report: KeptReport,
}

impl KeptView {
    /// Messages before the window that hold a kept image.
    pub fn image_messages(&self) -> BTreeSet<usize> {
        self.images.iter().map(|(m, _)| *m).collect()
    }
}

/// The kept view for `render_from` (plan D7): every live attachment whose
/// position is before it, in D3's order, and the report of every FILE block
/// and image of every stored message before it.
pub fn kept_view(
    survey: &Survey,
    costs: &ChatCosts,
    plan: &WindowPlan,
    render_from: usize,
    images: &[Vec<ImageInfo>],
) -> KeptView {
    let mut view = KeptView::default();
    let order = plan.order();
    for a in &order {
        let before = plan.positions[*a].0 < render_from;
        if before && !plan.dropped[*a] {
            view.tokens += costs.tokens[*a];
        }
        match (costs.attachments[*a], plan.dropped[*a]) {
            (Attachment::Document(d), false) if before => view.documents.push(d),
            (Attachment::Image { message, ordinal }, false) if before => {
                view.images.push((message, ordinal))
            }
            (Attachment::Document(d), true) => view.dropped_documents.push(d),
            (Attachment::Image { .. }, true) => view.dropped_images += 1,
            _ => {}
        }
    }
    view.dropped_documents.reverse();
    // image ids by (message, ordinal), for the report
    let image_ids: BTreeMap<(usize, usize), usize> = costs
        .attachments
        .iter()
        .enumerate()
        .filter_map(|(a, kind)| match kind {
            Attachment::Image { message, ordinal } => Some(((*message, *ordinal), a)),
            Attachment::Document(_) => None,
        })
        .collect();
    let until = render_from.min(survey.stored());
    for i in 0..until {
        for (k, d) in survey.doc_of[i].iter().enumerate() {
            if plan.dropped[*d] {
                view.report.documents_dropped.push([i, k]);
            } else {
                view.report.documents_kept.push([i, k]);
            }
        }
        for (j, image) in images.get(i).into_iter().flatten().enumerate() {
            let live = image.held && image_ids.get(&(i, j)).is_some_and(|a| !plan.dropped[*a]);
            if live {
                view.report.images_kept.push([i, j]);
            } else {
                view.report.images_dropped.push([i, j]);
                if !image.held {
                    view.dropped_images += 1;
                }
            }
        }
    }
    view
}

/// The report of a keeping turn whose chat holds no FILE block and no held
/// image (plan D1: planned as 8.77.0): every image of a stored message before
/// `render_from` was released, so each is listed dropped (plan D12).
pub fn released_report(images: &[Vec<ImageInfo>], render_from: usize) -> KeptReport {
    let mut report = KeptReport::default();
    for (i, message_images) in images.iter().enumerate().take(render_from) {
        for j in 0..message_images.len() {
            report.images_dropped.push([i, j]);
        }
    }
    report
}

/// A name cut to at most [`DROPPED_NAME_MAX_BYTES`] bytes, at a character
/// boundary.
fn cut_name(name: &str) -> &str {
    if name.len() <= DROPPED_NAME_MAX_BYTES {
        return name;
    }
    let mut end = DROPPED_NAME_MAX_BYTES;
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    &name[..end]
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// The "no longer in view" line (section 4): newest dropped documents named
/// first (at most six, each cut to 60 bytes), the rest counted, then the
/// images. `None` when nothing was dropped. Never longer than 700 bytes.
pub fn dropped_line(names_newest_first: &[&str], images: usize) -> Option<String> {
    if names_newest_first.is_empty() && images == 0 {
        return None;
    }
    let mut items: Vec<String> = names_newest_first
        .iter()
        .take(DROPPED_NAMES_MAX)
        .map(|n| format!("\"{}\"", cut_name(n)))
        .collect();
    let more = names_newest_first.len().saturating_sub(DROPPED_NAMES_MAX);
    if more > 0 {
        items.push(format!(
            "and {}",
            plural(more, "more document", "more documents")
        ));
    }
    if images > 0 {
        items.push(plural(images, "image", "images"));
    }
    Some(format!(
        "[Attached earlier and no longer in view, because the attachments do not all fit: {}. \
Only what the summary says of them remains. If one of them is needed for an answer, say so and ask the user to attach it again.]",
        items.join(", ")
    ))
}

/// The kept block (plan D8, section 4): the kept documents word for word
/// between two label lines, then one marker per kept image under a label
/// line, then the dropped line. Each part only when it has content; parts
/// separated by one newline. `None` when every part is empty. The
/// documents' text loses any media marker before the image markers go in.
pub fn render_kept_block(
    documents: &[&str],
    images: usize,
    dropped_names_newest_first: &[&str],
    dropped_images: usize,
) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    if !documents.is_empty() {
        let texts: Vec<String> = documents.iter().map(|d| strip_media_marker(d)).collect();
        parts.push(format!(
            "{DOCUMENTS_LABEL}\n{}\n{DOCUMENTS_END}",
            texts.join("\n\n")
        ));
    }
    if images > 0 {
        parts.push(format!("{IMAGES_LABEL}\n{}", media_marker().repeat(images)));
    }
    if let Some(line) = dropped_line(dropped_names_newest_first, dropped_images) {
        parts.push(line);
    }
    (!parts.is_empty()).then(|| parts.join("\n"))
}

/// The block for a kept view.
pub fn kept_block_for(survey: &Survey, view: &KeptView) -> Option<String> {
    let documents: Vec<&str> = view
        .documents
        .iter()
        .map(|d| survey.document(*d).0)
        .collect();
    let names: Vec<&str> = view
        .dropped_documents
        .iter()
        .map(|d| survey.document(*d).1)
        .collect();
    render_kept_block(&documents, view.images.len(), &names, view.dropped_images)
}

/// The summary writer's messages `[from..to)` (plan D9): a live document is
/// its stand-in, a dropped one stays in full. With their counts (each
/// message's text, as 8.77.0 counted it, plus its dropped documents) and
/// whether any stand-in was made.
pub fn summary_inputs(
    survey: &Survey,
    costs: &ChatCosts,
    plan: &WindowPlan,
    messages: &[Message],
    from: usize,
    to: usize,
) -> (Vec<Message>, Vec<usize>, bool) {
    let mut stand_ins = false;
    let mut out = Vec::with_capacity(to.saturating_sub(from));
    let mut counts = Vec::with_capacity(to.saturating_sub(from));
    for (i, message) in messages.iter().enumerate().take(to).skip(from) {
        let blocks = &survey.blocks[i];
        let docs = &survey.doc_of[i];
        let dropped = |k: usize| plan.dropped[docs[k]];
        if (0..blocks.len()).any(|k| !dropped(k)) {
            stand_ins = true;
        }
        let content = if blocks.is_empty() {
            message.content.clone()
        } else {
            transcript_form(&message.content, blocks, dropped)
        };
        let dropped_tokens: usize = docs
            .iter()
            .filter(|d| plan.dropped[**d])
            .map(|d| costs.tokens[*d])
            .sum();
        counts.push(costs.text_tokens[i] + dropped_tokens);
        out.push(Message {
            content,
            ..message.clone()
        });
    }
    (out, counts, stand_ins)
}

/// The order in which messages give up their images for a new image's room
/// (plan D11 step 3): only messages before `render_from` that hold images;
/// first those with no kept image, oldest first, then those with one.
pub fn release_order(
    holding: &[usize],
    kept_image_messages: &BTreeSet<usize>,
    render_from: usize,
) -> Vec<usize> {
    let before = holding.iter().copied().filter(|m| *m < render_from);
    let (kept, not_kept): (Vec<usize>, Vec<usize>) =
        before.partition(|m| kept_image_messages.contains(m));
    not_kept.into_iter().chain(kept).collect()
}

/// What a turn that keeping applies to carries beside its text
/// (`TurnInputs::kept`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KeptTurn {
    /// The kept block, `None` when there is nothing to put in front.
    pub block: Option<String>,
    pub report: KeptReport,
    /// Tokens of the kept attachments (for the log line).
    pub tokens: usize,
}

impl KeptTurn {
    /// The server's one log line for this turn (numbers only).
    pub fn log_line(&self) -> String {
        log_line(
            self.report.documents_kept.len(),
            self.report.documents_dropped.len(),
            self.report.images_kept.len(),
            self.report.images_dropped.len(),
            self.tokens,
        )
    }
}

/// The log line of a keeping turn (plan D14): numbers only.
pub fn log_line(
    documents_kept: usize,
    documents_dropped: usize,
    images_kept: usize,
    images_dropped: usize,
    tokens: usize,
) -> String {
    format!(
        "[KA1] attachments before the window: {documents_kept} document block(s) kept, {documents_dropped} dropped; {images_kept} image(s) kept, {images_dropped} dropped; {tokens} tokens kept"
    )
}

/// Add the four arrays to a `stream_end` usage object (plan D12), exactly
/// when the turn carries the history counts and keeping applied to it.
pub fn add_kept_report(
    usage: &mut serde_json::Value,
    history_view: Option<(usize, usize)>,
    report: Option<&KeptReport>,
) {
    if let (Some(_), Some(report)) = (history_view, report) {
        if usage.is_object() {
            usage["history_documents_kept"] = serde_json::json!(report.documents_kept);
            usage["history_documents_dropped"] = serde_json::json!(report.documents_dropped);
            usage["history_images_kept"] = serde_json::json!(report.images_kept);
            usage["history_images_dropped"] = serde_json::json!(report.images_dropped);
        }
    }
}
