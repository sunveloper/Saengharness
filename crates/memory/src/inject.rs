// From claude-mem (Apache-2.0), translated to Rust and modified; see docs/third-party-notices.md.
//! Prompt memory injection: one char budget (`SAENGHARNESS_INJECT_MAX_CHARS`) shared by the
//! carry-over, the fresh-session context render, recall hits and the repo map, plus the runner's
//! per-session prefix. Pure composition here; the bot wires the db, settings and repo.
//! See `docs/memory-inject.md`.

use std::fmt::Display;
use std::sync::LazyLock;

use chrono::{DateTime, TimeZone, Timelike, Utc};
use common::config::Settings;
use common::config::keys;
use regex::Regex;
use rusqlite::{Connection, params};

use crate::search::{Filters, SearchOptions, search_observations};

pub const DEFAULT_INJECT_MAX_CHARS: i64 = keys::SAENGHARNESS_INJECT_MAX_CHARS.default;
/// Between blocks of one turn suffix.
pub const BLOCK_SEPARATOR: &str = "\n\n";
/// Between the session prefix parts and the prompt.
pub const SESSION_SEPARATOR: &str = "\n\n---\n\n";
pub const TRUNCATION_MARK: &str = "\n…";
/// Leads a new thread's suffix, so the runner does not render the context a second time.
pub const FRESH_SENTINEL: &str = "<!-- saengharness: fresh-session memory injected -->";
pub const RECALL_HEADER: &str = "## Related past work (memory search)";
pub const RECALL_LIMIT: usize = 5;
pub const RECALL_QUERY_CHARS: usize = 200;
/// The context render's own cap, before the inject budget applies.
pub const CONTEXT_OUTPUT_LIMIT: usize = 10_000;
pub const CONTEXT_OBSERVATIONS: usize = 20;
pub const CONTEXT_SESSIONS: usize = 10;

/// Any product name: the retired one is matched without being spelled.
static SENTINEL_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"<!-- [a-z]+: fresh-session memory injected -->").unwrap());

static RECALL_HINT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)(เหมือน|เช่นเดียวกับ|แบบเดิม|เหมือนเดิม|ครั้งก่อน|รอบก่อน|เมื่อก่อน|ก่อนหน้านี้|เหมือนตอน|เหมือนที่เคย|same as (before|last)|like (before|last|earlier|the previous)|as before|do it (again|like) (before|last)|last time)",
    )
    .unwrap()
});

/// Code-mode observation types with their legend icons, in legend order.
const TYPES: [(&str, &str); 9] = [
    ("bugfix", "●"),
    ("feature", "◆"),
    ("refactor", "↻"),
    ("change", "✓"),
    ("discovery", "○"),
    ("decision", "⚖"),
    ("security_alert", "⚠"),
    ("security_note", "⚷"),
    ("sensitive", "⊘"),
];
const MODE_LINE: &str = "Mode: Code Development (code)";

fn chars(text: &str) -> i64 {
    text.chars().count() as i64
}

/// `SAENGHARNESS_INJECT_MAX_CHARS`: 0 turns every injected block off.
pub fn inject_max_chars(settings: &Settings) -> i64 {
    settings.int(keys::SAENGHARNESS_INJECT_MAX_CHARS, 0, i64::MAX)
}

/// `text` in at most `limit` chars: cut at a newline in the back half when there is one, then
/// [`TRUNCATION_MARK`]. Empty when not even the mark fits.
pub fn trim_context(text: &str, limit: i64) -> String {
    if chars(text) <= limit {
        return text.to_string();
    }
    let keep = limit - chars(TRUNCATION_MARK);
    if keep <= 0 {
        return String::new();
    }
    let mut head: String = text.chars().take(keep as usize).collect();
    if let Some(byte) = head.rfind('\n')
        && chars(&head[..byte]) > keep / 2
    {
        head.truncate(byte);
    }
    format!("{}{TRUNCATION_MARK}", head.trim_end())
}

/// Blocks in priority order inside `budget` (separators counted): each takes what it needs,
/// the one that straddles the edge is trimmed, the rest drop. Slots stay aligned.
pub fn fit_blocks(blocks: &[String], budget: i64) -> Vec<String> {
    let sep = chars(BLOCK_SEPARATOR);
    let mut room = budget.max(0);
    blocks
        .iter()
        .map(|block| {
            if block.is_empty() {
                return String::new();
            }
            let kept = if room > sep {
                trim_context(block, room - sep)
            } else {
                String::new()
            };
            room = if kept.is_empty() {
                0
            } else {
                room - chars(&kept) - sep
            };
            kept
        })
        .collect()
}

/// The prompt already carries a fresh-session suffix (any product's sentinel).
pub fn is_injected(prompt: &str) -> bool {
    SENTINEL_RE.is_match(prompt)
}

/// The owner points back at earlier work ("same as last time", "เหมือนครั้งก่อน").
pub fn recall_hint(prompt: &str) -> bool {
    RECALL_HINT_RE.is_match(prompt)
}

/// Top [`RECALL_LIMIT`] observation hits for a back-reference prompt, or "".
pub fn recall_block(conn: &Connection, project: Option<&str>, prompt: &str) -> String {
    let Some(project) = project.filter(|p| !p.is_empty()) else {
        return String::new();
    };
    if !recall_hint(prompt) {
        return String::new();
    }
    let query: String = prompt.trim().chars().take(RECALL_QUERY_CHARS).collect();
    let opts = SearchOptions {
        filters: Filters {
            project: Some(project.to_string()),
            ..Filters::default()
        },
        limit: RECALL_LIMIT,
        ..SearchOptions::default()
    };
    let hits = match search_observations(conn, &query, &opts) {
        Ok(hits) => hits,
        Err(err) => {
            tracing::warn!(error = %err, project, "memory-inject: recall skipped");
            return String::new();
        }
    };
    let lines: Vec<String> = hits
        .iter()
        .filter_map(|o| {
            let detail = o
                .narrative
                .as_deref()
                .or(o.subtitle.as_deref())
                .unwrap_or("");
            let parts: Vec<&str> = [o.title.trim(), detail.trim()]
                .into_iter()
                .filter(|p| !p.is_empty())
                .collect();
            (!parts.is_empty()).then(|| format!("- #{} {}", o.id, parts.join(": ")))
        })
        .collect();
    if lines.is_empty() {
        return String::new();
    }
    format!("{RECALL_HEADER}\n{}", lines.join("\n"))
}

struct Row {
    id: i64,
    kind: String,
    title: String,
    read_units: usize,
    discovery_tokens: i64,
    epoch: i64,
}

struct SummaryRow {
    id: i64,
    request: Option<String>,
    epoch: i64,
}

fn context_rows(conn: &Connection, project: &str) -> rusqlite::Result<Vec<Row>> {
    let kinds = TYPES.map(|(k, _)| format!("'{k}'")).join(",");
    conn.prepare(&format!(
        "SELECT id, type, title, subtitle, narrative, facts, discovery_tokens, created_at_epoch
         FROM observations WHERE project = ?1 COLLATE NOCASE AND type IN ({kinds})
         ORDER BY created_at_epoch DESC, id DESC LIMIT ?2"
    ))?
    .query_map(params![project, CONTEXT_OBSERVATIONS as i64], |r| {
        let utf16 = |s: Option<String>| s.map_or(0, |s| s.encode_utf16().count());
        let title: String = r.get(2)?;
        let facts: String = r.get(5)?;
        // The worker's read estimate: string lengths plus the JSON-quoted facts text.
        let read_units = utf16(Some(title.clone()))
            + utf16(r.get(3)?)
            + utf16(r.get(4)?)
            + utf16(serde_json::to_string(&facts).ok());
        Ok(Row {
            id: r.get(0)?,
            kind: r.get(1)?,
            title,
            read_units,
            discovery_tokens: r.get(6)?,
            epoch: r.get(7)?,
        })
    })?
    .collect()
}

fn summary_rows(conn: &Connection, project: &str) -> rusqlite::Result<Vec<SummaryRow>> {
    conn.prepare(
        "SELECT id, request, created_at_epoch FROM summaries WHERE project = ?1 COLLATE NOCASE
         ORDER BY created_at_epoch DESC, id DESC LIMIT ?2",
    )?
    .query_map(params![project, CONTEXT_SESSIONS as i64 + 1], |r| {
        Ok(SummaryRow {
            id: r.get(0)?,
            request: r.get(1)?,
            epoch: r.get(2)?,
        })
    })?
    .collect()
}

fn thousands(n: i64) -> String {
    let digits = n.unsigned_abs().to_string();
    let mut out = String::new();
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    if n < 0 { format!("-{out}") } else { out }
}

/// JS `Math.round`: halves go up.
fn js_round(x: f64) -> i64 {
    (x + 0.5).floor() as i64
}

fn clock<Tz: TimeZone>(t: &DateTime<Tz>) -> (u32, &'static str) {
    let (pm, h) = t.hour12();
    (h, if pm { "PM" } else { "AM" })
}

fn tz_label(offset_s: i32) -> String {
    if offset_s == 0 {
        return "GMT".into();
    }
    let sign = if offset_s < 0 { '-' } else { '+' };
    let (h, m) = (offset_s.abs() / 3600, offset_s.abs() % 3600 / 60);
    if m == 0 {
        format!("GMT{sign}{h}")
    } else {
        format!("GMT{sign}{h}:{m:02}")
    }
}

/// The code-mode context block for `project`, rendered in `now`'s time zone
/// and shrunk (sessions, then observations) to [`CONTEXT_OUTPUT_LIMIT`].
pub fn render_context<Tz>(
    conn: &Connection,
    project: &str,
    now: &DateTime<Tz>,
) -> rusqlite::Result<String>
where
    Tz: TimeZone,
    Tz::Offset: Display,
{
    let zone = now.timezone();
    let (h, ampm) = clock(now);
    let offset = now.fixed_offset().offset().local_minus_utc();
    let header_time = format!(
        "{} {h}:{:02}{} {}",
        now.format("%Y-%m-%d"),
        now.minute(),
        ampm.to_lowercase(),
        tz_label(offset)
    );
    let header = format!("# [{project}] recent context, {header_time}");
    let rows = context_rows(conn, project)?;
    let summaries = summary_rows(conn, project)?;
    if rows.is_empty() && summaries.is_empty() {
        return Ok(format!(
            "{header}\n{MODE_LINE}\n\nNo previous sessions found."
        ));
    }
    let local = |epoch: i64| {
        Utc.timestamp_millis_opt(epoch)
            .single()
            .unwrap_or_else(|| {
                tracing::warn!(
                    epoch,
                    reason = "timestamp out of range, using epoch 0",
                    "memory-inject: bad timestamp"
                );
                Default::default()
            })
            .with_timezone(&zone)
    };
    let render = |n_obs: usize, n_sessions: usize| {
        let obs = &rows[..n_obs.min(rows.len())];
        let all = &summaries[..(n_sessions + 1).min(summaries.len())];
        let read: i64 = obs.iter().map(|o| o.read_units.div_ceil(4) as i64).sum();
        let disc: i64 = obs.iter().map(|o| o.discovery_tokens).sum();
        let savings = disc - read;
        let mut out = vec![header.clone(), MODE_LINE.into(), String::new()];
        let legend = TYPES.map(|(k, i)| format!("{i}{k}")).join(" ");
        out.push(format!("Legend: 🎯session {legend}"));
        out.push("Format: ID TIME TYPE TITLE".into());
        out.push("Fetch details: get_observations([IDs]) | Search: mem-search skill".into());
        out.push(String::new());
        let mut stats = format!(
            "Stats: {} obs ({}t read) | {}t work",
            obs.len(),
            thousands(read),
            thousands(disc)
        );
        if disc > 0 {
            let pct = js_round(savings as f64 / disc as f64 * 100.0);
            stats.push_str(&format!(" | {pct}% savings"));
        }
        out.push(stats);
        out.push(String::new());

        // Summaries take the next-older summary's time
        // except the newest (the worker's display rule).
        enum Item<'a> {
            Obs(&'a Row),
            Sum(&'a SummaryRow),
        }
        let mut items: Vec<(i64, Item)> = obs.iter().map(|o| (o.epoch, Item::Obs(o))).collect();
        for (i, s) in all.iter().take(n_sessions).enumerate() {
            let epoch = if i == 0 {
                s.epoch
            } else {
                all.get(i + 1).map_or(s.epoch, |older| older.epoch)
            };
            items.push((epoch, Item::Sum(s)));
        }
        items.sort_by_key(|(epoch, _)| *epoch);
        let mut day = String::new();
        let mut last_time = String::new();
        for (epoch, item) in &items {
            let t = local(*epoch);
            let this_day = t.format("%b %-d, %Y").to_string();
            if this_day != day {
                out.push(format!("### {this_day}"));
                day = this_day;
                last_time.clear();
            }
            let (h, ampm) = clock(&t);
            match item {
                Item::Sum(s) => out.push(format!(
                    "S{} {} ({} {h}:{:02} {ampm})",
                    s.id,
                    s.request
                        .as_deref()
                        .filter(|r| !r.is_empty())
                        .unwrap_or("Session started"),
                    t.format("%b %-d,"),
                    t.minute()
                )),
                Item::Obs(o) => {
                    let time = format!("{h}:{:02}{}", t.minute(), ampm[..1].to_lowercase());
                    let shown = if time == last_time {
                        "\"".to_string()
                    } else {
                        time.clone()
                    };
                    last_time = time;
                    let icon = TYPES
                        .iter()
                        .find(|(k, _)| *k == o.kind)
                        .map_or("📝", |(_, i)| i);
                    let title = if o.title.is_empty() {
                        "Untitled"
                    } else {
                        &o.title
                    };
                    out.push(format!("{} {shown} {icon} {title}", o.id));
                }
            }
        }
        if disc > 0 && savings > 0 {
            out.push(String::new());
            out.push(format!(
                "Access {}k tokens of past work via get_observations([IDs]) or mem-search skill.",
                js_round(disc as f64 / 1000.0)
            ));
        }
        out.join("\n").trim_end().to_string()
    };
    let (mut n_obs, mut n_sessions) = (rows.len(), CONTEXT_SESSIONS);
    loop {
        let text = render(n_obs, n_sessions);
        if text.chars().count() <= CONTEXT_OUTPUT_LIMIT {
            return Ok(text);
        }
        if n_sessions > 0 {
            n_sessions /= 2;
        } else if n_obs > 1 {
            n_obs /= 2;
        } else {
            return Ok(text);
        }
    }
}

/// The context render trimmed to `min(max, budget)`; "" without a project, room or rows.
pub fn context_block<Tz>(
    conn: &Connection,
    project: Option<&str>,
    max: i64,
    budget: i64,
    now: &DateTime<Tz>,
) -> String
where
    Tz: TimeZone,
    Tz::Offset: Display,
{
    let limit = max.min(budget);
    let Some(project) = project.filter(|p| !p.is_empty()) else {
        return String::new();
    };
    if limit <= 0 {
        return String::new();
    }
    match render_context(conn, project, now) {
        Ok(text) => trim_context(text.trim(), limit),
        Err(err) => {
            tracing::warn!(error = %err, project, "memory-inject: context skipped");
            String::new()
        }
    }
}

/// Chars kept per kind, for the turn's log line.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Sizes {
    pub job_chars: usize,
    pub carryover_chars: usize,
    pub memory_chars: usize,
    pub repo_map_chars: usize,
}

/// A turn's prompt suffix (no leading separator) inside `max`. New thread: [`FRESH_SENTINEL`],
/// then the named job's memory, carry-over, context, recall, repo map (cut in reverse order) in
/// the room the session block leaves; `context(room)` renders the context. Resumed turn: the job
/// memory and recall alone.
pub fn turn_memory(
    new_thread: bool,
    session_block_len: usize,
    job: &str,
    carryover: &str,
    recall: &str,
    repo_map: &str,
    max: i64,
    context: impl FnOnce(i64) -> String,
) -> (String, Sizes) {
    if !new_thread {
        let kept = fit_blocks(&[job.to_string(), recall.to_string()], max);
        let n = |i: usize| kept[i].chars().count();
        let sizes = Sizes {
            job_chars: n(0),
            memory_chars: n(1),
            ..Sizes::default()
        };
        let suffix = kept
            .into_iter()
            .filter(|p| !p.is_empty())
            .collect::<Vec<_>>()
            .join(BLOCK_SEPARATOR);
        return (suffix, sizes);
    }
    let room = max - session_block_len as i64 - chars(FRESH_SENTINEL) - chars(BLOCK_SEPARATOR);
    let context = context(room);
    let kept = fit_blocks(
        &[
            job.to_string(),
            carryover.to_string(),
            context,
            recall.to_string(),
            repo_map.to_string(),
        ],
        room,
    );
    let n = |i: usize| kept[i].chars().count();
    let sizes = Sizes {
        job_chars: n(0),
        carryover_chars: n(1),
        memory_chars: n(2) + n(3),
        repo_map_chars: n(4),
    };
    let suffix = std::iter::once(FRESH_SENTINEL)
        .chain(kept.iter().map(String::as_str))
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join(BLOCK_SEPARATOR);
    (suffix, sizes)
}

/// The runner's fresh-session prompt: context (skipped when the turn suffix already carried
/// it), the curated `session_block`, then `prompt`. `context(limit)` renders the context.
pub fn with_session_memory(
    prompt: &str,
    session_block: &str,
    max: i64,
    context: impl FnOnce(i64) -> String,
) -> String {
    let context = if is_injected(prompt) {
        String::new()
    } else {
        context(max - chars(session_block))
    };
    let mut parts: Vec<&str> = [context.as_str(), session_block]
        .into_iter()
        .filter(|p| !p.is_empty())
        .collect();
    parts.push(prompt);
    parts.join(SESSION_SEPARATOR)
}
