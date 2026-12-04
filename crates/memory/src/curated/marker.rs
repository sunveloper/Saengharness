//! `SAENGHARNESS_MEMORY` reply marker, failed-write feedback and the review nudge.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex};

use regex::Regex;
use serde_json::{Map, Value};

use super::{Mode, Outcome, Store};

pub const MARKER: &str = "SAENGHARNESS_MEMORY";
pub const MARKER_FORMAT: &str = "To save a durable fact (in English), end your reply with one line per write: SAENGHARNESS_MEMORY {\"target\": \"memory\" or \"user\", \"action\": \"add\" | \"replace\" | \"remove\", \"content\": \"...\", \"old_text\": \"...\"} — or {\"target\": \"...\", \"operations\": [{\"action\": ..., ...}]} for an all-or-nothing batch.";
pub const FAILURE_HEADER: &str =
    "[Memory write result — the last reply's SAENGHARNESS_MEMORY line failed]";
pub const NUDGE: &str = concat!(
    "[Memory review] Before you finish, look back over this conversation for anything worth saving to memory. There are two stores and each fact goes in exactly one: target \"user\" is who the owner is — persona, preferences, communication and work style, personal details they shared, how they expect you to behave; target \"memory\" is the environment you work in — tool quirks, project conventions, config gotchas, paths and endpoints that matter. Saving a fact to both bloats both until they hit their limits; the wrong store hides it from the next session. If only one target is available, use that one. If something stands out, save it once, in the right store. If nothing is worth saving, write nothing about memory. In this turn an add is saved at once; a replace or remove is staged for the owner's approval.\n",
    "To save a durable fact (in English), end your reply with one line per write: SAENGHARNESS_MEMORY {\"target\": \"memory\" or \"user\", \"action\": \"add\" | \"replace\" | \"remove\", \"content\": \"...\", \"old_text\": \"...\"} — or {\"target\": \"...\", \"operations\": [{\"action\": ..., ...}]} for an all-or-nothing batch."
);
const NO_JSON: &str =
    "The SAENGHARNESS_MEMORY line did not carry a JSON object; nothing was written.";

/// Per-channel turn state: failed marker writes waiting for the next prompt, nudge counters,
/// and the runtime write-approval switch (`!memory approval`).
pub struct MemoryTurns {
    failures: Mutex<HashMap<u64, Vec<Outcome>>>,
    turns: Mutex<HashMap<u64, u32>>,
    approval: AtomicBool,
}

impl MemoryTurns {
    pub fn new(write_approval: bool) -> Self {
        Self {
            failures: Mutex::default(),
            turns: Mutex::default(),
            approval: AtomicBool::new(write_approval),
        }
    }

    pub fn approval(&self) -> bool {
        self.approval.load(Ordering::Relaxed)
    }

    pub fn set_approval(&self, on: bool) {
        self.approval.store(on, Ordering::Relaxed);
        tracing::info!(outcome = on, "memory: write approval switched");
    }

    /// Strips every line that starts (after indent) with the marker, applies each write in
    /// order and returns `(clean reply, notices)`. Failures wait for [`Self::inject_feedback`].
    pub fn apply_markers(
        &self,
        text: &str,
        channel: u64,
        store: &mut Store,
        review_turn: bool,
    ) -> (String, Vec<String>) {
        let (clean, writes) = take_markers(text, MARKER, MarkerAt::LineStart);
        if writes.is_empty() {
            return (clean, Vec::new());
        }
        lock(&self.turns).insert(channel, 0);
        let mode = Mode {
            review_turn,
            approval: self.approval(),
            origin: "marker",
        };
        let mut notices = Vec::new();
        for chunk in writes {
            let Some(data) = json_object_after(chunk) else {
                tracing::warn!(
                    channel,
                    reason = "no json object",
                    "memory: marker write dropped"
                );
                lock(&self.failures)
                    .entry(channel)
                    .or_default()
                    .push(Outcome::fail(NO_JSON));
                continue;
            };
            let result = store.tool(&Value::Object(data.clone()), mode);
            if !result.success {
                tracing::warn!(
                    channel,
                    error = result.error.as_deref().unwrap_or(""),
                    "memory: marker write failed"
                );
                lock(&self.failures)
                    .entry(channel)
                    .or_default()
                    .push(result);
                continue;
            }
            let target = result
                .target
                .clone()
                .or_else(|| {
                    data.get("target")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                })
                .unwrap_or_else(|| "memory".to_string());
            notices.push(if result.staged == Some(true) {
                format!(
                    "💾 Memory staged for approval ({target}: !memory pending {})",
                    result.pending_id.as_deref().unwrap_or("")
                )
            } else {
                format!(
                    "💾 Memory updated ({target}: {})",
                    result
                        .message
                        .as_deref()
                        .or(result.usage.as_deref())
                        .unwrap_or("")
                )
            });
        }
        tracing::info!(
            channel,
            count = notices.len(),
            "memory: marker writes applied"
        );
        (clean, notices)
    }

    /// Prepends the channel's failed marker writes (once) to the next prompt.
    pub fn inject_feedback(&self, prompt: &str, channel: u64) -> String {
        let Some(failures) = lock(&self.failures).remove(&channel) else {
            return prompt.to_string();
        };
        let mut lines = vec![FAILURE_HEADER.to_string()];
        lines.extend(
            failures
                .iter()
                .map(|f| {
                    serde_json::to_string(f).unwrap_or_else(|e| {
                        tracing::warn!(error = %e, reason = "failure not serializable, line left empty", "memory: failure marker line dropped");
                        String::new()
                    })
                }),
        );
        lines.push(MARKER_FORMAT.to_string());
        format!("{}\n\n{prompt}", lines.join("\n"))
    }

    /// Every `interval`-th owner turn without a memory write gets the review nudge appended.
    /// `interval` 0 = off. Returns `(prompt, nudged)`.
    pub fn review_nudge(&self, prompt: &str, channel: u64, interval: u32) -> (String, bool) {
        if interval == 0 {
            return (prompt.to_string(), false);
        }
        let mut turns = lock(&self.turns);
        let count = turns.get(&channel).copied().unwrap_or(0) + 1;
        if count < interval {
            turns.insert(channel, count);
            return (prompt.to_string(), false);
        }
        turns.insert(channel, 0);
        tracing::info!(channel, "memory: review nudge added");
        (format!("{prompt}\n\n{NUDGE}"), true)
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

static MARKER_TAG: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)<(SAENGHARNESS_[A-Z][A-Z_]*)>").unwrap());
/// A fenced block or a one-line inline code span: a tag named there is text (job 1e55a78f).
static CODE_SPAN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)```[^\n]*\n.*?```|`[^`\n]+`").unwrap());

/// Rewrites a marker written as a tag (`<SAENGHARNESS_GATE>{json}</SAENGHARNESS_GATE>`, job 649cf379)
/// into the line form every marker parser reads: `\nSAENGHARNESS_GATE {json}\n`, a multi-line body
/// folded onto that line. An open tag without its close becomes `SAENGHARNESS_X ` in place. A tag
/// inside code (fence or inline span) is left as written. The tag name is case-insensitive
/// (`<saengharness_gate>`, jobs 3a4746e4 / 069c4e79) and comes out upper-case. Text without a
/// marker tag comes back unchanged.
pub fn untag_markers(text: &str) -> String {
    // ASCII lower-casing keeps byte offsets, so positions found in `lower` index `text`.
    let lower = text.to_ascii_lowercase();
    if !lower.contains("<saengharness_") {
        return text.to_owned();
    }
    let code: Vec<(usize, usize)> = CODE_SPAN
        .find_iter(text)
        .map(|m| (m.start(), m.end()))
        .collect();
    let mut out = String::with_capacity(text.len());
    let mut pos = 0;
    while let Some(open) = MARKER_TAG.captures_at(text, pos) {
        let whole = open.get(0).unwrap();
        let name = open.get(1).unwrap().as_str().to_ascii_uppercase();
        if let Some(&(_, end)) = code
            .iter()
            .find(|(s, e)| *s <= whole.start() && whole.start() < *e)
        {
            out.push_str(&text[pos..end]);
            pos = end;
            continue;
        }
        out.push_str(&text[pos..whole.start()]);
        let close = format!("</{}>", name.to_ascii_lowercase());
        match lower[whole.end()..].find(&close) {
            Some(at) => {
                let body = text[whole.end()..whole.end() + at].trim();
                let folded: Vec<&str> = body.lines().collect();
                out.push_str(&format!("\n{name} {}\n", folded.join(" ")));
                pos = whole.end() + at + close.len();
            }
            None => {
                out.push_str(&name);
                out.push(' ');
                pos = whole.end();
            }
        }
    }
    out.push_str(&text[pos..]);
    out
}

/// Where a marker counts in [`take_markers`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MarkerAt {
    /// Anywhere in a line; one payload per occurrence, cut at the next occurrence on that line
    /// (`text.split(marker)` semantics). Gate, preference, goal.
    Anywhere,
    /// Only at the start of a line (after indent); the payload is the rest of the line.
    /// `SAENGHARNESS_MEMORY`.
    LineStart,
}

/// Marker lines out of a reply: `(clean, payloads)`. `clean` = every line holding the marker
/// (per `at`) removed, lines joined with `\n`, trimmed; `payloads` = the raw text after each
/// marker (up to the end of its line), in order, for the caller to parse with
/// [`json_object_after`]. No marker: `(text unchanged, [])`.
pub fn take_markers<'a>(text: &'a str, marker: &str, at: MarkerAt) -> (String, Vec<&'a str>) {
    if marker.is_empty() || !text.contains(marker) {
        return (text.to_owned(), Vec::new());
    }
    let mut payloads = Vec::new();
    let mut kept = Vec::new();
    for line in text.lines() {
        let before = payloads.len();
        match at {
            MarkerAt::Anywhere => payloads.extend(line.split(marker).skip(1)),
            MarkerAt::LineStart => payloads.extend(line.trim_start().strip_prefix(marker)),
        }
        if payloads.len() == before {
            kept.push(line);
        }
    }
    if payloads.is_empty() {
        return (text.to_owned(), payloads);
    }
    (kept.join("\n").trim().to_owned(), payloads)
}

/// The first balanced `{...}` after the first `{` (braces inside strings ignored), parsed;
/// `None` unless it is a JSON object.
pub fn json_object_after(text: &str) -> Option<Map<String, Value>> {
    let start = text.find('{')?;
    let (mut depth, mut in_string, mut escaped) = (0usize, false, false);
    for (offset, c) in text[start..].char_indices() {
        if in_string {
            match c {
                _ if escaped => escaped = false,
                '\\' => escaped = true,
                '"' => in_string = false,
                _ => {}
            }
            continue;
        }
        match c {
            '"' => in_string = true,
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return match serde_json::from_str(&text[start..=start + offset]) {
                        Ok(Value::Object(map)) => Some(map),
                        _ => None,
                    };
                }
            }
            _ => {}
        }
    }
    None
}
