// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1

//! TL1 (plan `IMPLEMENTATION-THINKING-LEVELS.md`): which thinking level a chat
//! uses on this host, stated on `/v1/version` as `capabilities.thinking`.
//!
//! The node keeps no table of what each template does with `thinking`. It works
//! the answer out from its own renderers (plan D2): the same short chats are
//! rendered once with no value and once with each of the five values, and values
//! whose renders are the same, byte for byte, are the same level. On a `prompt`
//! turn the value changes nothing but the prompt, so the same prompt is the same
//! reply (plan 2.6). On a `messages` turn the reply's reader takes the value too,
//! so the model's step (`ToolCallingModel::thinking_groups`) also compares the
//! template arguments (plan 3.2).

use std::sync::Mutex;

use serde::ser::{SerializeMap, Serializer};
use serde::Serialize;
use serde_json::Value;

use crate::api::tool_calling::request::Thinking;
use crate::api::tool_calling::serve::resolve_thinking;
use crate::job_processor::Message;

/// The feature marker, in the static list (plan D1). A node that carries it but
/// no `capabilities.thinking` could not work the answer out: unknown.
pub const MARKER: &str = "thinking-levels";

/// The five values a client can send, in the one order used everywhere.
pub const VALUES: [&str; 5] = ["disabled", "low", "medium", "high", "enabled"];

/// The probe chats (plan 3.1): fixed sentences of the node's own, never a
/// user's text. A first message alone, and a user, assistant, user chat.
pub const PROBE_FIRST: &str = "What is two plus two?";
/// The earlier reply of the second probe.
pub const PROBE_REPLY: &str = "Four.";
/// The later message of the second probe.
pub const PROBE_LATER: &str = "And three plus three?";

/// What the host does with `thinking` on one kind of turn (plan section 4).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ThinkingLevels {
    /// More than one level among the five values.
    pub supported: bool,
    /// The level that gives the same reply as sending no value; `None` (JSON
    /// `null`) when none does, or when `supported` is false.
    pub default: Option<String>,
    /// The values that differ from each other, in the order of [`VALUES`].
    pub levels: Vec<String>,
    /// Each value not in `levels`, with the level it is the same as, in the
    /// order of [`VALUES`].
    #[serde(rename = "sameAs", serialize_with = "ordered_object")]
    pub same_as: Vec<(String, String)>,
}

fn ordered_object<S: Serializer>(pairs: &[(String, String)], s: S) -> Result<S::Ok, S::Error> {
    let mut map = s.serialize_map(Some(pairs.len()))?;
    for (k, v) in pairs {
        map.serialize_entry(k, v)?;
    }
    map.end()
}

impl ThinkingLevels {
    fn not_supported() -> Self {
        ThinkingLevels {
            supported: false,
            default: None,
            levels: Vec::new(),
            same_as: Vec::new(),
        }
    }
}

/// Group the five values by their signatures (plan 3.1). `five` is the
/// signature of each value in the order of [`VALUES`], `no_value` the signature
/// of sending none.
///
/// A class is named by its first member in that order, except that a class
/// holding all of `low`, `medium`, `high` and `enabled` is named `enabled` (the
/// model has one "on" state). Whatever the signatures: when `supported` is true,
/// `levels` is not empty, holds only values of the five, without repeats; each
/// of the five is in `levels` or a key of `same_as` whose value is in `levels`,
/// never both; and `default` is `None` or an entry of `levels`. A class's name is
/// always one of its own members, so this holds by construction.
pub fn classify<S: PartialEq>(five: &[S; 5], no_value: &S) -> ThinkingLevels {
    // The first value with the same signature stands for each value's class.
    let first: [usize; 5] =
        std::array::from_fn(|i| (0..5).find(|&j| five[j] == five[i]).unwrap_or(i));
    let classes: Vec<usize> = (0..5).filter(|&i| first[i] == i).collect();
    if classes.len() < 2 {
        return ThinkingLevels::not_supported();
    }
    // The name (an index into VALUES) of the class that `rep` stands for.
    let name = |rep: usize| -> usize {
        let on_state = (1..5).all(|m| first[m] == rep);
        if on_state {
            4
        } else {
            rep
        }
    };
    let mut names: Vec<usize> = classes.iter().map(|&rep| name(rep)).collect();
    names.sort_unstable();
    let levels = names.iter().map(|&i| VALUES[i].to_string()).collect();
    let same_as = (0..5)
        .filter(|i| !names.contains(i))
        .map(|i| (VALUES[i].to_string(), VALUES[name(first[i])].to_string()))
        .collect();
    let default = (0..5)
        .find(|&i| five[i] == *no_value)
        .map(|i| VALUES[name(first[i])].to_string());
    ThinkingLevels {
        supported: true,
        default,
        levels,
        same_as,
    }
}

/// The probe chats as `(window, new message)`.
fn probes() -> [(Vec<Message>, &'static str); 2] {
    let message = |role: &str, content: &str| Message {
        role: role.to_string(),
        content: content.to_string(),
        timestamp: None,
    };
    [
        (Vec::new(), PROBE_FIRST),
        (
            vec![
                message("user", PROBE_FIRST),
                message("assistant", PROBE_REPLY),
            ],
            PROBE_LATER,
        ),
    ]
}

/// How many times a render that changed under the node's hands is started over.
const ATTEMPTS: usize = 3;

/// The `prompt` answer over a given builder (plan 3.1): `render(window,
/// message, thinking)` must return the prompt the server would build. The
/// signature of a value is its pair of prompts. The no-value pair is rendered
/// again at the end: when it differs from the first, nothing about this render
/// can be trusted (a date rendered across midnight, a template that writes
/// something changing), so it starts over, at most three times, then `None`.
pub fn prompt_levels_with(
    render: impl Fn(&[Message], &str, Option<&str>) -> String,
) -> Option<ThinkingLevels> {
    let probes = probes();
    let signature = |thinking: Option<&str>| -> Vec<String> {
        probes
            .iter()
            .map(|(window, message)| render(window, message, thinking))
            .collect()
    };
    for _ in 0..ATTEMPTS {
        let no_value = signature(None);
        let five: [Vec<String>; 5] = VALUES.map(|v| signature(Some(v)));
        if signature(None) == no_value {
            return Some(classify(&five, &no_value));
        }
    }
    None
}

/// The two settings the builder reads at call time: the cell's key.
fn settings() -> (Option<String>, Option<String>) {
    (
        std::env::var("MODEL_CHAT_TEMPLATE").ok(),
        std::env::var("DEFAULT_THINKING_MODE").ok(),
    )
}

type Cell = Option<((Option<String>, Option<String>), ThinkingLevels)>;
static CELL: Mutex<Cell> = Mutex::new(None);

/// The `prompt` answer of this host (plan 3.1), over the builder the server
/// calls. Kept, keyed by `MODEL_CHAT_TEMPLATE` and `DEFAULT_THINKING_MODE`, and
/// worked out again only when one of them changes (in production: once per
/// start). A `None` is not kept.
pub fn prompt_levels() -> Option<ThinkingLevels> {
    let key = settings();
    {
        let cell = CELL.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((kept_key, kept)) = cell.as_ref() {
            if *kept_key == key {
                return Some(kept.clone());
            }
        }
    }
    let levels = prompt_levels_with(crate::utils::context::build_prompt_with_history_window)?;
    // Kept only if the settings did not change while it was worked out.
    if settings() == key {
        *CELL.lock().unwrap_or_else(|e| e.into_inner()) = Some((key, levels.clone()));
    }
    Some(levels)
}

/// The `messages` answer (plan 3.2) from the model's groups: index 0 = no value,
/// 1 to 5 = the five values in the order of [`VALUES`], each entry the class
/// number of that value. The no-value class is that of what the turn itself
/// resolves (`serve::resolve_thinking`), so a host default the turn ignores is
/// ignored here too.
pub fn messages_levels(groups: [u8; 6], host_default: Option<&str>) -> ThinkingLevels {
    let index = match resolve_thinking(None, host_default) {
        None => 0,
        Some(Thinking::Disabled) => 1,
        Some(Thinking::Low) => 2,
        Some(Thinking::Medium) => 3,
        Some(Thinking::High) => 4,
        Some(Thinking::Enabled) => 5,
    };
    let five = [groups[1], groups[2], groups[3], groups[4], groups[5]];
    classify(&five, &groups[index])
}

/// The `capabilities.thinking` member (plan 3.3): `None` when the `prompt`
/// answer is unknown, whatever `messages` is; else the four fields of `prompt`,
/// plus `messages` when given. Always the whole member: a client must never see
/// an object that holds `messages` alone.
pub fn thinking_json(
    prompt: Option<&ThinkingLevels>,
    messages: Option<&ThinkingLevels>,
) -> Option<Value> {
    let mut v = serde_json::to_value(prompt?).ok()?;
    if let Some(messages) = messages {
        v["messages"] = serde_json::to_value(messages).ok()?;
    }
    Some(v)
}

/// The start warning (plan 3.5): `None` for unset, empty and the five values;
/// else one sentence naming the value. Printed once at start; no refusal.
pub fn default_thinking_warning(raw: Option<&str>) -> Option<String> {
    let raw = raw.filter(|r| !r.is_empty())?;
    if VALUES.contains(&raw) {
        return None;
    }
    Some(format!(
        "⚠️  DEFAULT_THINKING_MODE={raw:?} is not one of disabled, low, medium, high, enabled: prompt turns treat it as the chat template does, and messages turns (tool calling) ignore it as if unset. /v1/version capabilities.thinking says what each kind of turn uses."
    ))
}
