//! What the session-rollover handoff calls cost, read from Claude's own JSONL
//! (docs/claude.md#handoff-usage).
//!
//! A handoff = a user entry starting with [`HANDOFF_START`]. Idle = its time minus the last
//! assistant entry before it; usage = the first assistant entry after it. Warm = cache read
//! covers more than the cache write, else cold (prefix re-written). Compacted = a
//! `compact_boundary` between prompt and reply (that compact call's own cost is not in the JSONL).
//! Cost in input-token equivalents: input 1, cache read 0.1, 5m write 1.25, 1h write 2, output 5.

use std::path::{Path, PathBuf};

use chrono::DateTime;
use serde_json::Value;

use crate::claude::account::profile_suffix;
use crate::live_progress::thousands;

/// Opening sentence of [`crate::claude::rollover::HANDOFF_PROMPT_TEMPLATE`].
pub const HANDOFF_START: &str = "We are about to roll this conversation over into a fresh session.";

/// Idle buckets: upper bound in seconds (exclusive), label.
const BUCKETS: [(Option<f64>, &str); 3] = [
    (Some(5.0 * 60.0), "<5m"),
    (Some(45.0 * 60.0), "5-45m"),
    (None, ">45m"),
];

/// One handoff call.
#[derive(Debug, Clone, PartialEq)]
pub struct Handoff {
    /// The prompt entry's raw `timestamp`.
    pub when: String,
    pub idle_s: Option<f64>,
    pub read: u64,
    pub write: u64,
    pub write_5m: u64,
    pub write_1h: u64,
    pub output: u64,
    pub warm: bool,
    pub compacted: bool,
    pub cost: f64,
}

/// JSON objects from JSONL text; blank, broken and non-object lines are skipped.
pub fn parse_lines(text: &str) -> Vec<Value> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        // silent-ok: a broken JSONL line is skipped
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(Value::is_object)
        .collect()
}

fn num(v: &Value, key: &str) -> u64 {
    v.get(key).and_then(Value::as_u64).unwrap_or(0)
}

/// Input-token equivalents of one call's usage; no 5m/1h split = all writes priced 5m.
pub fn cost(usage: &Value) -> f64 {
    let split = usage.get("cache_creation");
    let w5 = split
        .and_then(|s| s.get("ephemeral_5m_input_tokens"))
        .and_then(Value::as_u64);
    let w1 = split
        .and_then(|s| s.get("ephemeral_1h_input_tokens"))
        .and_then(Value::as_u64);
    let (w5, w1) = match (w5, w1) {
        (None, None) => (num(usage, "cache_creation_input_tokens"), 0),
        (w5, w1) => (w5.unwrap_or(0), w1.unwrap_or(0)),
    };
    num(usage, "input_tokens") as f64
        + 0.1 * num(usage, "cache_read_input_tokens") as f64
        + 1.25 * w5 as f64
        + 2.0 * w1 as f64
        + 5.0 * num(usage, "output_tokens") as f64
}

fn kind(entry: &Value) -> &str {
    entry.get("type").and_then(Value::as_str).unwrap_or("")
}

fn ts(entry: &Value) -> Option<DateTime<chrono::FixedOffset>> {
    DateTime::parse_from_rfc3339(entry.get("timestamp")?.as_str()?).ok()
}

/// First text of a message `content` (string, or the first `text` block).
fn text_of(content: Option<&Value>) -> &str {
    match content {
        Some(Value::String(s)) => s,
        Some(Value::Array(blocks)) => blocks
            .iter()
            .find(|b| b.get("type").and_then(Value::as_str) == Some("text"))
            .and_then(|b| b.get("text")?.as_str())
            .unwrap_or(""),
        _ => "",
    }
}

/// One row per handoff prompt in one session's entries; a prompt with no usage reply is skipped.
pub fn find_handoffs(entries: &[Value]) -> Vec<Handoff> {
    let mut rows = Vec::new();
    for (idx, entry) in entries.iter().enumerate() {
        if kind(entry) != "user"
            || !text_of(entry.get("message").and_then(|m| m.get("content")))
                .starts_with(HANDOFF_START)
        {
            continue;
        }
        let prev = entries[..idx].iter().rev().find(|e| kind(e) == "assistant");
        let Some(reply_idx) = (idx + 1..entries.len()).find(|&j| kind(&entries[j]) == "assistant")
        else {
            continue;
        };
        let Some(usage) = entries[reply_idx]
            .get("message")
            .and_then(|m| m.get("usage"))
            .filter(|u| u.is_object())
        else {
            continue;
        };
        let split = usage.get("cache_creation").unwrap_or(&Value::Null);
        let (read, write) = (
            num(usage, "cache_read_input_tokens"),
            num(usage, "cache_creation_input_tokens"),
        );
        rows.push(Handoff {
            when: entry
                .get("timestamp")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            idle_s: ts(entry)
                .zip(prev.and_then(ts))
                .map(|(when, before)| (when - before).num_milliseconds() as f64 / 1000.0),
            read,
            write,
            write_5m: num(split, "ephemeral_5m_input_tokens"),
            write_1h: num(split, "ephemeral_1h_input_tokens"),
            output: num(usage, "output_tokens"),
            warm: read > write,
            compacted: entries[idx + 1..reply_idx].iter().any(|e| {
                kind(e) == "system"
                    && e.get("subtype").and_then(Value::as_str) == Some("compact_boundary")
            }),
            cost: cost(usage),
        });
    }
    rows
}

/// Idle bucket label; `?` = no idle known.
pub fn bucket(idle_s: Option<f64>) -> &'static str {
    let Some(idle) = idle_s else { return "?" };
    BUCKETS
        .iter()
        .find(|(limit, _)| limit.is_none_or(|limit| idle < limit))
        .map_or("?", |(_, name)| name)
}

/// `<home>/.claude/projects`, then every `<home>/.claude-N/projects` (by N) that exists.
pub fn default_roots(home: &Path) -> Vec<PathBuf> {
    let mut profiles: Vec<(u64, PathBuf)> = std::fs::read_dir(home)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| Some((profile_suffix(&e.file_name().to_string_lossy())?, e.path())))
        .collect();
    profiles.sort();
    std::iter::once(home.join(".claude"))
        .chain(profiles.into_iter().map(|(_, dir)| dir))
        .map(|dir| dir.join("projects"))
        .filter(|dir| dir.is_dir())
        .collect()
}

/// Handoffs in `<root>/*/*.jsonl` for every root, on or after `since` (`YYYY-MM-DD`), by time.
pub fn scan(roots: &[PathBuf], since: Option<&str>) -> Vec<Handoff> {
    let mut rows: Vec<Handoff> = roots
        .iter()
        .flat_map(|root| std::fs::read_dir(root).into_iter().flatten().flatten())
        .flat_map(|project| {
            std::fs::read_dir(project.path())
                .into_iter()
                .flatten()
                .flatten()
        })
        .map(|file| file.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "jsonl") && path.is_file())
        // silent-ok: an unreadable transcript is skipped
        .filter_map(|path| std::fs::read(&path).ok())
        .flat_map(|bytes| find_handoffs(&parse_lines(&String::from_utf8_lossy(&bytes))))
        .filter(|row| since.is_none_or(|day| row.when.get(..10).unwrap_or("") >= day))
        .collect();
    rows.sort_by(|a, b| a.when.cmp(&b.when));
    rows
}

fn sum(rows: &[&Handoff], f: impl Fn(&Handoff) -> u64) -> u64 {
    rows.iter().map(|r| f(r)).sum()
}

fn cost_sum(rows: &[&Handoff]) -> f64 {
    rows.iter().map(|r| r.cost).sum()
}

fn eq(cost: f64) -> String {
    thousands(cost.round() as u64)
}

/// The decisive lines: totals, then per idle bucket warm/cold counts and cost.
pub fn summarize(rows: &[Handoff]) -> Vec<String> {
    let all: Vec<&Handoff> = rows.iter().collect();
    let warm_n = |g: &[&Handoff]| g.iter().filter(|r| r.warm).count();
    let compacted_n = |g: &[&Handoff]| g.iter().filter(|r| r.compacted).count();
    let mut lines = vec![format!(
        "handoffs: {}  warm: {}  cold: {}  compacted: {}  write_5m: {}  write_1h: {}  cost(input-eq): {}",
        all.len(),
        warm_n(&all),
        all.len() - warm_n(&all),
        compacted_n(&all),
        sum(&all, |r| r.write_5m),
        sum(&all, |r| r.write_1h),
        eq(cost_sum(&all)),
    )];
    for name in BUCKETS.iter().map(|(_, name)| *name).chain(["?"]) {
        let group: Vec<&Handoff> = all
            .iter()
            .copied()
            .filter(|r| bucket(r.idle_s) == name)
            .collect();
        if group.is_empty() {
            continue;
        }
        let (warm, cold): (Vec<&Handoff>, Vec<&Handoff>) = group.iter().partition(|r| r.warm);
        let avg = |g: &[&Handoff]| {
            if g.is_empty() {
                0.0
            } else {
                cost_sum(g) / g.len() as f64
            }
        };
        lines.push(format!(
            "idle {name:>5}: n={:<4} warm={:<4} cold={:<4} compacted={:<4} cost={:>12}  avg_cold={:>9}  avg_warm={:>9}",
            group.len(),
            warm.len(),
            cold.len(),
            compacted_n(&group),
            eq(cost_sum(&group)),
            eq(avg(&cold)),
            eq(avg(&warm)),
        ));
    }
    lines
}

/// `--rows`: one line per handoff.
pub fn row_line(r: &Handoff) -> String {
    let idle = r
        .idle_s
        .map_or("?".to_owned(), |s| format!("{:.1}m", s / 60.0));
    format!(
        "{} idle={idle:>8} {}{} read={} write={} (5m={} 1h={}) out={} cost={}",
        r.when.get(..19).unwrap_or(&r.when),
        if r.warm { "warm" } else { "COLD" },
        if r.compacted { " COMPACTED" } else { "" },
        r.read,
        r.write,
        r.write_5m,
        r.write_1h,
        r.output,
        eq(r.cost),
    )
}
