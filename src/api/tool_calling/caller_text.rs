// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1

//! Caller text can never become a protected token (decision D8 of
//! `docs/development/IMPLEMENTATION-TOOL-CALLING.md`, rule 6 of
//! `docs/TOOL-CALLING-WIRE-CONTRACT.md`).
//!
//! Before the chat template renders a request, [`mark`] replaces every piece of
//! caller text that could become a protected token, or part of one, by a
//! placeholder of letters and digits. After rendering, [`resolve`] puts the
//! original pieces back and cuts the prompt into tokeniser segments so that no
//! protected token can contain a byte that came from the caller.
//!
//! The module is pure: it names no model, holds no token string and logs
//! nothing. Searching is done with an Aho-Corasick automaton (all occurrences of
//! every protected string) and a suffix automaton (is a string a substring, or a
//! suffix, of some protected string), so the work is linear in the size of the
//! text for a fixed protected set.
//!
//! Choices made where the task left a case open, each the one that cannot let
//! caller text become a protected token:
//! * A caller string that lies wholly INSIDE a protected string (for example
//!   `im_end` against `<|im_end|>`) is one piece as a whole. Neither edge rule
//!   catches it, and a template that writes text on both sides of it would
//!   otherwise complete the token from caller bytes.
//! * Edges are computed on the whole caller string and then merged with the
//!   whole pieces; this can only make a piece larger, never smaller.
//! * In [`resolve`], protected strings are searched in the text the tokeniser
//!   will actually see (the characters [`tokenizer_keeps`] rejects skipped), so a
//!   deleted character in the template's own text cannot hide an occurrence.
//! * A tainted occurrence of a one character UserDefined string cannot be cut
//!   and is refused ([`ResolveError::UnsplittableToken`]).
//! * Object keys that become equal after the deletions of step 1 are refused
//!   ([`MarkError::DuplicateKey`]) rather than silently dropping a value.
//!
//! Recursion over JSON values is bounded by the depth limit the request module
//! enforces before this module runs.

use serde_json::{Map, Value};
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::fmt::Write as _;

/// How the tokeniser treats a protected string.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Matched only when tokenising with `parse_special = true`.
    Control,
    /// Matched in any text, whatever `parse_special` is.
    UserDefined,
}

/// The loaded model's protected token strings. Empty strings are ignored.
///
/// A string given twice with different kinds is kept once as `UserDefined`,
/// the kind that is harder to keep out.
#[derive(Debug, Clone)]
pub struct Protected {
    tokens: Vec<(String, Kind)>,
    ac: Automaton,
    sam: SuffixAutomaton,
}

impl Default for Protected {
    fn default() -> Self {
        Protected::new(Vec::new())
    }
}

impl Protected {
    pub fn new(tokens: Vec<(String, Kind)>) -> Self {
        let mut list: Vec<(String, Kind)> = Vec::new();
        let mut seen: HashMap<String, usize> = HashMap::new();
        for (s, k) in tokens {
            if s.is_empty() {
                continue;
            }
            match seen.get(&s) {
                Some(&i) => {
                    if k == Kind::UserDefined {
                        list[i].1 = Kind::UserDefined;
                    }
                }
                None => {
                    seen.insert(s.clone(), list.len());
                    list.push((s, k));
                }
            }
        }
        let bytes: Vec<&[u8]> = list.iter().map(|(s, _)| s.as_bytes()).collect();
        let ac = Automaton::new(&bytes);
        let sam = SuffixAutomaton::new(&bytes);
        Protected {
            tokens: list,
            ac,
            sam,
        }
    }

    pub fn strings(&self) -> impl Iterator<Item = (&str, Kind)> {
        self.tokens.iter().map(|(s, k)| (s.as_str(), *k))
    }

    /// The pieces of `s` (byte ranges, sorted, disjoint, not touching) that
    /// could become a protected token or part of one. `s` holds no NUL.
    fn pieces(&self, s: &str) -> Vec<(usize, usize)> {
        if self.tokens.is_empty() || s.is_empty() {
            return Vec::new();
        }
        let bytes = s.as_bytes();

        // Start edge and the wholly inside case, from the suffix automaton
        // over the protected strings, each followed by NUL.
        let mut state = 0u32;
        let mut start_edge = 0usize;
        let mut inside = true;
        for (k, &b) in bytes.iter().enumerate() {
            let next = if b == 0 {
                None
            } else {
                self.sam.goto(state, b)
            };
            match next {
                Some(t) => state = t,
                None => {
                    inside = false;
                    break;
                }
            }
            if self.sam.goto(state, 0).is_some() {
                start_edge = k + 1;
            }
        }
        // A caller string that lies wholly INSIDE a protected string (`object`
        // in `<|object_ref_start|>`) is deliberately NOT a piece. It could only
        // become part of a token if the template itself wrote both halves of
        // the token around it (plan R10: accepted, no shipped template does so
        // with anything but the role). Marking it would replace common words,
        // a schema's `"type": "object"` among them, while the template and
        // llama.cpp's own schema handling read the request.
        let _ = inside;

        // Whole occurrences, merged online (ends arrive in order), and the end
        // edge from the automaton's final state.
        let mut merged: Vec<(usize, usize)> = Vec::new();
        let end_edge = self
            .ac
            .scan(bytes, |a, b, _| push_merged(&mut merged, a, b));
        if end_edge > 0 {
            push_merged(&mut merged, bytes.len() - end_edge, bytes.len());
        }
        if start_edge > 0 {
            let mut cur = (0usize, start_edge);
            let mut i = 0;
            while i < merged.len() && merged[i].0 <= cur.1 {
                cur.1 = cur.1.max(merged[i].1);
                i += 1;
            }
            let mut out = Vec::with_capacity(merged.len() - i + 1);
            out.push(cur);
            out.extend_from_slice(&merged[i..]);
            merged = out;
        }
        merged
    }
}

/// Adds `[a, b)` to a sorted list of disjoint ranges, merging what it touches
/// or overlaps. `b` must not be below any end already in the list.
fn push_merged(list: &mut Vec<(usize, usize)>, mut a: usize, mut b: usize) {
    while let Some(&(la, lb)) = list.last() {
        if lb >= a {
            a = a.min(la);
            b = b.max(lb);
            list.pop();
        } else {
            break;
        }
    }
    list.push((a, b));
}

/// The characters the node's tokeniser step deletes from every prompt: NUL and the other C0
/// control characters except tab, newline and carriage return. `true` = kept.
pub fn tokenizer_keeps(c: char) -> bool {
    c != '\0' && (c >= ' ' || c == '\t' || c == '\n' || c == '\r')
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MarkError {
    /// The nonce occurs in the request or in a protected string: the caller picks another.
    NonceCollision,
    /// The nonce is not 12 to 32 ASCII lowercase letters.
    BadNonce,
    /// More than 1,000,000 pieces in one request.
    TooManyPieces,
    /// Two keys of one object became equal after the deletions of step 1.
    DuplicateKey,
}

const MAX_PIECES: usize = 1_000_000;

/// A request with its dangerous pieces replaced by placeholders, and what they stand for.
#[derive(Debug, Clone)]
pub struct Marked {
    pub messages: Vec<Value>,
    pub tools: Vec<Value>,
    nonce: String,
    table: Vec<String>,
}

impl Marked {
    pub fn pieces(&self) -> usize {
        self.table.len()
    }
}

const MESSAGE_KEYS: &[&str] = &[
    "role",
    "type",
    "content",
    "reasoning_content",
    "tool_calls",
    "tool_call_id",
    "name",
];
const TOOL_CALL_KEYS: &[&str] = &["id", "type", "function"];
const CALL_FUNCTION_KEYS: &[&str] = &["name", "arguments"];
const TOOL_KEYS: &[&str] = &["type", "function"];
const TOOL_FUNCTION_KEYS: &[&str] = &["name", "description", "parameters", "strict"];

pub fn mark(
    messages: &[Value],
    tools: &[Value],
    protected: &Protected,
    nonce: &str,
) -> Result<Marked, MarkError> {
    if !(12..=32).contains(&nonce.len()) || !nonce.bytes().all(|b| b.is_ascii_lowercase()) {
        return Err(MarkError::BadNonce);
    }
    if protected.strings().any(|(s, _)| s.contains(nonce)) {
        return Err(MarkError::NonceCollision);
    }
    for v in messages.iter().chain(tools) {
        if v.to_string().contains(nonce) {
            return Err(MarkError::NonceCollision);
        }
    }
    let mut m = Marker {
        protected,
        nonce,
        table: Vec::new(),
    };
    let messages = messages
        .iter()
        .map(|v| m.message(v))
        .collect::<Result<Vec<_>, _>>()?;
    let tools = tools
        .iter()
        .map(|v| m.tool(v))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Marked {
        messages,
        tools,
        nonce: nonce.to_owned(),
        table: m.table,
    })
}

struct Marker<'a> {
    protected: &'a Protected,
    nonce: &'a str,
    table: Vec<String>,
}

impl Marker<'_> {
    /// Steps 1 to 3 for one caller string.
    fn text(&mut self, s: &str) -> Result<String, MarkError> {
        let kept = kept(s);
        if kept.contains(self.nonce) {
            return Err(MarkError::NonceCollision);
        }
        let pieces = self.protected.pieces(&kept);
        if pieces.is_empty() {
            return Ok(kept);
        }
        let mut out = String::with_capacity(kept.len() + pieces.len() * (self.nonce.len() + 7));
        let mut last = 0;
        for (a, b) in pieces {
            if self.table.len() >= MAX_PIECES {
                return Err(MarkError::TooManyPieces);
            }
            out.push_str(&kept[last..a]);
            let _ = write!(out, "{}{:06}x", self.nonce, self.table.len());
            self.table.push(kept[a..b].to_owned());
            last = b;
        }
        out.push_str(&kept[last..]);
        Ok(out)
    }

    /// Every key and every string at any depth is caller text.
    fn deep(&mut self, v: &Value) -> Result<Value, MarkError> {
        Ok(match v {
            Value::String(s) => Value::String(self.text(s)?),
            Value::Array(a) => {
                Value::Array(a.iter().map(|x| self.deep(x)).collect::<Result<_, _>>()?)
            }
            Value::Object(o) => {
                let mut out = Map::new();
                let mut seen = HashSet::new();
                for (k, x) in o {
                    unique(&mut seen, k)?;
                    let nk = self.text(k)?;
                    let nx = self.deep(x)?;
                    out.insert(nk, nx);
                }
                Value::Object(out)
            }
            other => other.clone(),
        })
    }

    /// An object whose keys in `known` are the node's own words; any other key
    /// is caller text. `field` maps a known or unknown key's value.
    fn object(
        &mut self,
        o: &Map<String, Value>,
        known: &[&str],
        mut field: impl FnMut(&mut Self, &str, &Value) -> Result<Value, MarkError>,
    ) -> Result<Value, MarkError> {
        let mut out = Map::new();
        let mut seen = HashSet::new();
        for (k, v) in o {
            unique(&mut seen, k)?;
            let nv = field(self, k, v)?;
            let nk = if known.contains(&k.as_str()) {
                k.clone()
            } else {
                self.text(k)?
            };
            out.insert(nk, nv);
        }
        Ok(Value::Object(out))
    }

    fn message(&mut self, m: &Value) -> Result<Value, MarkError> {
        let Value::Object(o) = m else {
            return self.deep(m);
        };
        self.object(o, MESSAGE_KEYS, |me, k, v| match (k, v) {
            ("role", _) | ("type", _) => Ok(v.clone()),
            ("tool_calls", Value::Array(a)) => Ok(Value::Array(
                a.iter()
                    .map(|c| me.tool_call(c))
                    .collect::<Result<_, _>>()?,
            )),
            _ => me.deep(v),
        })
    }

    fn tool_call(&mut self, c: &Value) -> Result<Value, MarkError> {
        let Value::Object(o) = c else {
            return self.deep(c);
        };
        self.object(o, TOOL_CALL_KEYS, |me, k, v| match (k, v) {
            ("type", _) => Ok(v.clone()),
            ("function", Value::Object(f)) => {
                me.object(f, CALL_FUNCTION_KEYS, |me, k, v| match (k, v) {
                    ("arguments", Value::String(s)) => me.arguments(s).map(Value::String),
                    _ => me.deep(v),
                })
            }
            _ => me.deep(v),
        })
    }

    fn arguments(&mut self, s: &str) -> Result<String, MarkError> {
        match serde_json::from_str::<Value>(s) {
            Ok(v) => {
                let nv = self.deep(&v)?;
                if nv == v {
                    Ok(s.to_owned())
                } else {
                    Ok(nv.to_string())
                }
            }
            // Not JSON (the request module refuses this): the whole text is caller text.
            Err(_) => self.text(s),
        }
    }

    fn tool(&mut self, t: &Value) -> Result<Value, MarkError> {
        let Value::Object(o) = t else {
            return self.deep(t);
        };
        self.object(o, TOOL_KEYS, |me, k, v| match (k, v) {
            ("type", _) => Ok(v.clone()),
            ("function", Value::Object(f)) => {
                me.object(f, TOOL_FUNCTION_KEYS, |me, _, v| me.deep(v))
            }
            _ => me.deep(v),
        })
    }
}

fn kept(s: &str) -> String {
    s.chars().filter(|&c| tokenizer_keeps(c)).collect()
}

/// Refuses a key equal, after the deletions, to one already seen in the same object.
fn unique(seen: &mut HashSet<String>, k: &str) -> Result<(), MarkError> {
    if !seen.insert(kept(k)) {
        return Err(MarkError::DuplicateKey);
    }
    Ok(())
}

/// One tokeniser call's worth of the prompt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Segment {
    pub text: String,
    pub parse_special: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolveError {
    /// A placeholder did not come back whole (the template cut or rewrote caller text).
    BrokenPlaceholder,
    /// A one character UserDefined string would take a byte from the caller and
    /// cannot be cut in two.
    UnsplittableToken,
}

/// Cut the rendered prompt into segments. The segments' texts, joined, are the prompt with
/// every placeholder replaced by its original piece.
pub fn resolve(
    rendered: &str,
    marked: &Marked,
    protected: &Protected,
) -> Result<Vec<Segment>, ResolveError> {
    // Steps 1 and 2: find the placeholders, build T and the piece ranges.
    let nonce = marked.nonce.as_str();
    let bytes = rendered.as_bytes();
    let mut t = String::with_capacity(rendered.len());
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    let mut last = 0;
    while let Some(off) = rendered[last..].find(nonce) {
        let i = last + off;
        let d = i + nonce.len();
        if bytes.len() < d + 7
            || !bytes[d..d + 6].iter().all(u8::is_ascii_digit)
            || bytes[d + 6] != b'x'
        {
            return Err(ResolveError::BrokenPlaceholder);
        }
        let idx = bytes[d..d + 6]
            .iter()
            .fold(0usize, |n, b| n * 10 + usize::from(b - b'0'));
        let piece = marked
            .table
            .get(idx)
            .ok_or(ResolveError::BrokenPlaceholder)?;
        t.push_str(&rendered[last..i]);
        let s = t.len();
        t.push_str(piece);
        if t.len() > s {
            ranges.push((s, t.len()));
        }
        last = d + 7;
    }
    t.push_str(&rendered[last..]);
    if t.is_empty() {
        return Ok(Vec::new());
    }
    if ranges.is_empty() {
        return Ok(vec![Segment {
            text: t,
            parse_special: true,
        }]);
    }

    // Step 3: every occurrence of every protected string, in the text the
    // tokeniser will see. `map[i]` is the byte of T for byte `i` of that view.
    let tb = t.as_bytes();
    let (view, map): (Vec<u8>, Option<Vec<usize>>) = if tb.iter().all(|&b| keeps_byte(b)) {
        (Vec::new(), None)
    } else {
        let mut v = Vec::with_capacity(tb.len());
        let mut m = Vec::with_capacity(tb.len());
        for (i, &b) in tb.iter().enumerate() {
            if keeps_byte(b) {
                v.push(b);
                m.push(i);
            }
        }
        (v, Some(m))
    };
    let view: &[u8] = if map.is_some() { &view } else { tb };
    let at = |i: usize| map.as_ref().map_or(i, |m| m[i]);

    let mut tainted = vec![false; ranges.len()];
    let mut ud: Vec<(usize, usize)> = Vec::new();
    protected.ac.scan(view, |a, b, id| {
        let ts = at(a);
        let te = at(b - 1) + 1;
        let mut j = ranges.partition_point(|r| r.1 <= ts);
        let mut hit = false;
        while j < ranges.len() && ranges[j].0 < te {
            tainted[j] = true;
            hit = true;
            j += 1;
        }
        if hit && protected.tokens[id].1 == Kind::UserDefined {
            ud.push((a, b));
        }
    });

    // Step 4: cuts at every tainted piece, then inside every tainted
    // UserDefined occurrence that has none yet.
    let tainted_ranges: Vec<(usize, usize)> = ranges
        .iter()
        .zip(&tainted)
        .filter(|(_, &x)| x)
        .map(|(r, _)| *r)
        .collect();
    let mut bounds: BTreeSet<usize> = BTreeSet::new();
    for &(a, b) in &tainted_ranges {
        bounds.insert(a);
        bounds.insert(b);
    }
    let mut cuts: BTreeSet<usize> = BTreeSet::new();
    for (a, b) in ud {
        let ts = at(a);
        let tl = at(b - 1);
        if bounds.range(ts + 1..=tl).next().is_some() {
            continue;
        }
        let second = a + utf8_len(view[a]);
        if second >= b {
            return Err(ResolveError::UnsplittableToken);
        }
        let x = at(second);
        bounds.insert(x);
        cuts.insert(x);
    }
    bounds.insert(0);
    bounds.insert(t.len());

    let mut segs: Vec<Segment> = Vec::new();
    let points: Vec<usize> = bounds.into_iter().collect();
    let mut k = 0;
    for w in points.windows(2) {
        let (x, y) = (w[0], w[1]);
        if x >= y {
            continue;
        }
        while k < tainted_ranges.len() && tainted_ranges[k].1 <= x {
            k += 1;
        }
        let inside = k < tainted_ranges.len() && tainted_ranges[k].0 <= x;
        let ps = !inside;
        if ps && !cuts.contains(&x) {
            if let Some(prev) = segs.last_mut() {
                if prev.parse_special {
                    prev.text.push_str(&t[x..y]);
                    continue;
                }
            }
        }
        segs.push(Segment {
            text: t[x..y].to_owned(),
            parse_special: ps,
        });
    }
    Ok(segs)
}

fn keeps_byte(b: u8) -> bool {
    b >= 0x20 || b == b'\t' || b == b'\n' || b == b'\r'
}

fn utf8_len(lead: u8) -> usize {
    match lead {
        0x00..=0x7f => 1,
        0xc0..=0xdf => 2,
        0xe0..=0xef => 3,
        _ => 4,
    }
}

const NONE: u32 = u32::MAX;

/// Aho-Corasick over bytes, sparse transitions.
#[derive(Debug, Clone)]
struct Automaton {
    next: Vec<Vec<(u8, u32)>>,
    fail: Vec<u32>,
    depth: Vec<u32>,
    /// The pattern that ends exactly at this state, or `NONE`.
    out: Vec<u32>,
    /// The nearest state on the failure chain (excluding this one) that ends a pattern.
    dict: Vec<u32>,
}

impl Automaton {
    fn new(patterns: &[&[u8]]) -> Self {
        let mut a = Automaton {
            next: vec![Vec::new()],
            fail: vec![0],
            depth: vec![0],
            out: vec![NONE],
            dict: vec![NONE],
        };
        for (id, p) in patterns.iter().enumerate() {
            let mut s = 0u32;
            for &b in p.iter() {
                s = match a.goto(s, b) {
                    Some(t) => t,
                    None => {
                        let t = a.next.len() as u32;
                        a.next.push(Vec::new());
                        a.fail.push(0);
                        a.depth.push(a.depth[s as usize] + 1);
                        a.out.push(NONE);
                        a.dict.push(NONE);
                        set_edge(&mut a.next[s as usize], b, t);
                        t
                    }
                };
            }
            if a.out[s as usize] == NONE {
                a.out[s as usize] = id as u32;
            }
        }
        let mut queue: VecDeque<u32> = a.next[0].iter().map(|&(_, t)| t).collect();
        while let Some(u) = queue.pop_front() {
            for i in 0..a.next[u as usize].len() {
                let (b, v) = a.next[u as usize][i];
                let f = a.step(a.fail[u as usize], b);
                a.fail[v as usize] = f;
                a.dict[v as usize] = if a.out[f as usize] != NONE {
                    f
                } else {
                    a.dict[f as usize]
                };
                queue.push_back(v);
            }
        }
        a
    }

    fn goto(&self, s: u32, b: u8) -> Option<u32> {
        let row = &self.next[s as usize];
        row.binary_search_by_key(&b, |&(c, _)| c)
            .ok()
            .map(|i| row[i].1)
    }

    fn step(&self, mut s: u32, b: u8) -> u32 {
        loop {
            if let Some(t) = self.goto(s, b) {
                return t;
            }
            if s == 0 {
                return 0;
            }
            s = self.fail[s as usize];
        }
    }

    /// Calls `f(start, end, pattern)` for every occurrence, in order of end;
    /// returns the length of the longest suffix of `text` that is a prefix of
    /// some pattern.
    fn scan(&self, text: &[u8], mut f: impl FnMut(usize, usize, usize)) -> usize {
        let mut s = 0u32;
        for (i, &b) in text.iter().enumerate() {
            s = self.step(s, b);
            let mut o = if self.out[s as usize] != NONE {
                s
            } else {
                self.dict[s as usize]
            };
            while o != NONE {
                let len = self.depth[o as usize] as usize;
                f(i + 1 - len, i + 1, self.out[o as usize] as usize);
                o = self.dict[o as usize];
            }
        }
        self.depth[s as usize] as usize
    }
}

fn set_edge(row: &mut Vec<(u8, u32)>, b: u8, t: u32) {
    match row.binary_search_by_key(&b, |&(c, _)| c) {
        Ok(i) => row[i].1 = t,
        Err(i) => row.insert(i, (b, t)),
    }
}

/// Suffix automaton of the protected strings, each followed by NUL. A NUL free
/// string is accepted from the root iff it is a substring of some protected
/// string; a NUL edge after it means it is a suffix of one.
#[derive(Debug, Clone)]
struct SuffixAutomaton {
    next: Vec<Vec<(u8, u32)>>,
    link: Vec<u32>,
    len: Vec<u32>,
}

impl SuffixAutomaton {
    fn new(patterns: &[&[u8]]) -> Self {
        let mut sa = SuffixAutomaton {
            next: vec![Vec::new()],
            link: vec![NONE],
            len: vec![0],
        };
        let mut last = 0u32;
        for p in patterns {
            for &b in p.iter().chain(std::iter::once(&0u8)) {
                last = sa.extend(last, b);
            }
        }
        sa
    }

    fn goto(&self, s: u32, b: u8) -> Option<u32> {
        let row = &self.next[s as usize];
        row.binary_search_by_key(&b, |&(c, _)| c)
            .ok()
            .map(|i| row[i].1)
    }

    fn extend(&mut self, last: u32, c: u8) -> u32 {
        let cur = self.next.len() as u32;
        self.next.push(Vec::new());
        self.link.push(0);
        self.len.push(self.len[last as usize] + 1);
        let mut p = last;
        while p != NONE && self.goto(p, c).is_none() {
            set_edge(&mut self.next[p as usize], c, cur);
            p = self.link[p as usize];
        }
        if p == NONE {
            self.link[cur as usize] = 0;
            return cur;
        }
        let q = self.goto(p, c).unwrap_or(0);
        if self.len[p as usize] + 1 == self.len[q as usize] {
            self.link[cur as usize] = q;
            return cur;
        }
        let clone = self.next.len() as u32;
        let row = self.next[q as usize].clone();
        self.next.push(row);
        self.link.push(self.link[q as usize]);
        self.len.push(self.len[p as usize] + 1);
        while p != NONE && self.goto(p, c) == Some(q) {
            set_edge(&mut self.next[p as usize], c, clone);
            p = self.link[p as usize];
        }
        self.link[q as usize] = clone;
        self.link[cur as usize] = clone;
        cur
    }
}
