//! Live progress card, offer card, `!progress` (M3).
//!
//! Pure half: stdout-tail parsers (claude stream-json, agy `step_update`) and the ⏳ embeds.
//! Stateful half: [`LiveProgress`], the per-channel preference (one resolver,
//! [`LiveProgress::enabled`]), the live-card registry swept at boot, the one-time offer card,
//! the post-job auto-off and the 1 s tick loop that writes through the [`EditQueue`].
//! See `docs/progress.md`.

mod state;
pub mod sub_agents;

use std::collections::HashSet;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use common::usage::cost::Tokens;
use serde_json::{Map, Value};
use twilight_model::channel::message::Embed;
use twilight_model::channel::message::embed::{EmbedAuthor, EmbedField};

use crate::jobs::summary::Summary;
use crate::turn_usage::TurnStats;

pub use state::{
    CLICK_OFF, CLICK_ON, CardCost, CardMeter, LiveProgress, OFFER_KIND, SCHEMA, Settings,
    StreamReader, job_renderer, offer_components, offer_embed, offer_text, status_text,
};

/// Left rail of every ⏳ card.
pub const COLOR: u32 = 0x00F0_B232;
pub const PROGRESS_COMMAND: &str = "!progress";
/// Bytes of a job's stdout read per refresh.
pub const TAIL_BYTES: u64 = 262_144;
/// Activity lines a card shows.
pub const TAIL_LINES: usize = 16;
/// Width of a 🔧 / ⚙️ line.
pub const TOOL_WIDTH: usize = 200;
/// Width of a 💬 line.
pub const TEXT_WIDTH: usize = 700;
/// Whole fallback body under Discord's 4096-char description cap.
pub const DESCRIPTION_BUDGET: usize = 4000;
/// `"```\n" + "\n```"` plus the `"\n\n"` before the live snippet.
pub const BODY_OVERHEAD: usize = 10;
/// Discord's field value cap.
pub const FIELD_MAX: usize = 1024;
pub fn waiting_line() -> &'static str {
    crate::t!(th: "⏳ รอ CLI…", en: "⏳ Waiting for CLI…")
}

const TOOL_PREVIEW_KEYS: [&str; 6] = [
    "file_path",
    "path",
    "command",
    "pattern",
    "url",
    "description",
];
const FILE_WRITE_MARKERS: [&str; 8] = [
    "write", "edit", "replace", "patch", "create", "delete", "move", "rename",
];

/// Which stdout schema a backend writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Parser {
    /// Claude stream-json (`assistant` content blocks, `system` events).
    Claude,
    /// agy NDJSON (`init`, `step_update`).
    Agy,
    /// Harness `--json` events (`text`, `tool_call`, `reasoning_chunk`, `error`); every
    /// harness profile.
    Harness,
}

/// What the card body shows: recent lines, counts over the scanned tail only.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Activity {
    pub lines: Vec<String>,
    pub tool_count: usize,
    pub file_count: usize,
    /// The running harness turn's token totals; other backends stay `None`.
    pub usage: Option<CardUsage>,
}

/// The `type=usage` events of a running harness turn, run-cumulative (last one wins);
/// `input` is already uncached. The renderer prices it with the ledger's table.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CardUsage {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    /// Cache-write part (the cc endpoint), not in `input`.
    pub cache_write: u64,
    /// Priced per tick by `job_renderer`'s cost closure; `None` = no ledger or unpriced model.
    pub cost_usd: Option<f64>,
    /// The thread's recorded total plus this turn so far ([`CardMeter`]); `None` = unpriced.
    pub thread_usd: Option<f64>,
}

impl CardUsage {
    /// The summary card's token + cost buckets; cost only when both turn and thread are priced.
    pub fn stats(&self) -> TurnStats {
        TurnStats {
            tokens: Tokens {
                input: self.input,
                output: self.output,
                cache_read: self.cache_read,
                cache_write_5m: self.cache_write,
                ..Tokens::default()
            },
            cost: self.cost_usd.zip(self.thread_usd),
        }
    }
}

/// `HH:MM:SS` of epoch `epoch_s` in `tz` (the card's clock; [`clock`] is the local zone).
pub fn clock_in<Tz: chrono::TimeZone>(epoch_s: f64, tz: &Tz) -> String
where
    Tz::Offset: std::fmt::Display,
{
    #[allow(clippy::cast_possible_truncation)]
    let at = chrono::DateTime::from_timestamp(epoch_s.floor() as i64, 0).unwrap_or_default(); // silent-ok: out-of-range timestamp renders the epoch clock, display only
    at.with_timezone(tz).format("%H:%M:%S").to_string()
}

/// [`clock_in`] the machine's local zone.
pub fn clock(epoch_s: f64) -> String {
    clock_in(epoch_s, &chrono::Local)
}

/// [`clock`] of now: the ⏳ card title, refreshed every tick.
pub fn clock_now() -> String {
    clock_in(chrono::Utc::now().timestamp() as f64, &chrono::Local)
}

/// `9s`, `3m59s`, `1h0m5s`, `1d23h59m59s`: leading zero units dropped; negative reads as 0.
pub fn span(seconds: f64) -> String {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let s = seconds.max(0.0) as u64;
    let parts = [(s / 86_400, "d"), (s / 3600 % 24, "h"), (s / 60 % 60, "m")];
    let mut out = String::new();
    for (n, unit) in parts {
        if n > 0 || !out.is_empty() {
            out.push_str(&format!("{n}{unit}"));
        }
    }
    format!("{out}{}s", s % 60)
}

/// `12s`, `1m 5s`, `1h 2m 3s`; negative reads as 0.
pub fn format_elapsed(seconds: f64) -> String {
    // Truncation is the point: whole seconds, no rounding.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let total = seconds.max(0.0) as u64;
    if total < 60 {
        return format!("{total}s");
    }
    let (minutes, secs) = (total / 60, total % 60);
    if minutes < 60 {
        return format!("{minutes}m {secs}s");
    }
    format!("{}h {}m {secs}s", minutes / 60, minutes % 60)
}

/// The last `max_bytes` of `path`, minus the partial first line when it was cut; "" on any
/// read failure (the card then degrades to elapsed-only).
pub fn read_stdout_tail(path: &Path, max_bytes: u64) -> String {
    let read = || -> std::io::Result<(u64, Vec<u8>)> {
        let mut file = File::open(path)?;
        let size = file.seek(SeekFrom::End(0))?;
        file.seek(SeekFrom::Start(size.saturating_sub(max_bytes)))?;
        let mut chunk = Vec::new();
        file.read_to_end(&mut chunk)?;
        Ok((size, chunk))
    };
    let (size, chunk) = match read() {
        Ok(read) => read,
        Err(e) => {
            if e.kind() != std::io::ErrorKind::NotFound {
                tracing::debug!(path = %path.display(), error = %e, "progress: stdout tail not read");
            }
            return String::new();
        }
    };
    let text = String::from_utf8_lossy(&chunk).into_owned();
    if size > max_bytes {
        return text
            .split_once('\n')
            .map_or_else(String::new, |(_, rest)| rest.to_owned());
    }
    text
}

fn chars(text: &str) -> usize {
    text.chars().count()
}

/// The last `n` chars of `text`.
use common::text::{clip_chars as first_chars, clip_tail as last_chars};

fn squash(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Char length of a leading `🔧 <name><spaces>` label, if any.
fn tool_label(line: &str) -> Option<usize> {
    let rest = line.strip_prefix("🔧 ")?;
    let name = rest.chars().take_while(|c| !c.is_whitespace()).count();
    let gap = rest
        .chars()
        .skip(name)
        .take_while(|c| c.is_whitespace())
        .count();
    (name > 0 && gap > 0).then(|| 2 + name + gap)
}

/// Backticks swapped (they close the card's fence); over `width` a tool line keeps its label
/// and the argument's tail, any other line is cut at the end behind `…`.
pub fn truncate_line(line: &str, width: usize) -> String {
    let line = fence_safe(line);
    if chars(&line) <= width {
        return line;
    }
    if let Some(label) = tool_label(&line)
        && width.saturating_sub(label) > 1
    {
        return format!(
            "{}…{}",
            first_chars(&line, label),
            last_chars(&line, width - label - 1)
        );
    }
    format!("{}…", first_chars(&line, width.saturating_sub(1)))
}

/// A line that grows as deltas fold into it, cut from the head so the newest words stay.
pub fn folded_line(icon: &str, text: &str) -> String {
    let keep = TEXT_WIDTH.saturating_sub(chars(icon) + 2);
    if chars(text) <= keep + 1 {
        format!("{icon} {text}")
    } else {
        format!("{icon} …{}", last_chars(text, keep))
    }
}

fn writes_file(tool: &str) -> bool {
    let name = tool.to_lowercase();
    FILE_WRITE_MARKERS
        .iter()
        .any(|marker| name.contains(marker))
}

fn tool_preview(input: &Map<String, Value>) -> String {
    TOOL_PREVIEW_KEYS
        .iter()
        .filter_map(|key| input.get(*key).and_then(Value::as_str))
        .find(|value| !value.trim().is_empty())
        .map(squash)
        // silent-ok: no preview key present means empty preview
        .unwrap_or_default()
}

/// Harness tool input as one card preview: every target of the call (docs/progress.md);
/// unknown tools fall back to [`tool_preview`].
fn harness_preview(name: &str, input: &Map<String, Value>) -> String {
    let s = |key: &str| {
        input
            .get(key)
            .and_then(Value::as_str)
            .map(squash)
            .filter(|v| !v.is_empty())
    };
    let list = |key: &str| {
        input
            .get(key)
            .and_then(Value::as_array)
            .filter(|a| !a.is_empty())
    };
    let within = |head: String| match s("cwd") {
        Some(cwd) => format!("{head} in {cwd}"),
        None => head,
    };
    let preview = match name {
        "read_files" => list("paths").map(|paths| {
            paths
                .iter()
                .filter_map(|p| match p {
                    Value::String(path) => Some(path.clone()),
                    Value::Object(o) => {
                        let path = o.get("path").and_then(Value::as_str)?;
                        let num = |k: &str| o.get(k).and_then(Value::as_u64);
                        Some(match (num("offset"), num("limit")) {
                            (Some(at), Some(n)) => format!("{path}:{at}+{n}"),
                            (Some(at), None) => format!("{path}:{at}"),
                            (None, Some(n)) => format!("{path}:1+{n}"),
                            (None, None) => path.to_owned(),
                        })
                    }
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join(", ")
        }),
        "str_replace" => s("path").map(|path| match list("replacements").map_or(0, Vec::len) {
            0 => path,
            n => format!("{path} ({n} edits)"),
        }),
        "code_search" => s("pattern").map(|p| {
            let head = within(format!("\"{p}\""));
            match s("flags") {
                Some(flags) => format!("{head} [{flags}]"),
                None => head,
            }
        }),
        "glob" => s("pattern").map(within),
        "run_terminal_command" => s("command").map(|c| match s("cwd") {
            Some(cwd) => format!("{c} ({cwd})"),
            None => c,
        }),
        "write_todos" => list("todos").map(|todos| {
            let done = |t: &&Value| t.get("completed").and_then(Value::as_bool) == Some(true);
            let complete = todos.iter().filter(done).count();
            let next = todos
                .iter()
                .find(|t| !done(t))
                .and_then(|t| t.get("task").and_then(Value::as_str))
                .map(squash);
            match next {
                Some(task) => format!("{complete}/{} · {task}", todos.len()),
                None => format!("{complete}/{}", todos.len()),
            }
        }),
        "ask_user" => list("questions").map(|qs| {
            qs.iter()
                .filter_map(|q| q.get("question").and_then(Value::as_str))
                .map(squash)
                .collect::<Vec<_>>()
                .join("; ")
        }),
        "skill" => s("name"),
        "memory" => {
            let target = s("target").unwrap_or_else(|| "memory".to_owned());
            let actions: Vec<String> = match list("operations") {
                Some(ops) => ops
                    .iter()
                    .filter_map(|op| op.get("action").and_then(Value::as_str).map(str::to_owned))
                    .collect(),
                None => s("action").into_iter().collect(),
            };
            Some(format!("{target}: {}", actions.join(", ")))
        }
        _ => None,
    };
    preview
        .filter(|p| !p.is_empty())
        .unwrap_or_else(|| tool_preview(input))
}

/// One ⚠ line for a harness `policy_violation` event (guard refusal); `of` is optional.
fn blocked_line(event: &Map<String, Value>) -> String {
    let list = |key: &str| {
        event
            .get(key)
            .and_then(Value::as_array)
            .map(|a| {
                let items: Vec<String> = a.iter().filter_map(Value::as_str).map(squash).collect();
                common::text::cap_list(&items)
            })
            // silent-ok: a missing list renders empty
            .unwrap_or_default()
    };
    let (tool, paths, classes) = (text_of(event.get("tool")), list("paths"), list("classes"));
    let strike = event.get("strike").and_then(Value::as_u64).unwrap_or(0);
    let count = match event.get("of").and_then(Value::as_u64) {
        Some(of) => format!("{strike}/{of}"),
        None => strike.to_string(),
    };
    crate::t!(
        th: format!("⚠️ ถูกบล็อก `{tool}` {paths} ({classes}) · strike {count}"),
        en: format!("⚠️ blocked `{tool}` {paths} ({classes}) · strike {count}"),
    )
}

fn text_of(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    }
}

fn json_lines(tail: &str) -> impl Iterator<Item = Map<String, Value>> + '_ {
    tail.lines()
        .filter_map(|raw| match serde_json::from_str(raw.trim()) {
            Ok(Value::Object(map)) => Some(map),
            _ => None,
        })
}

/// Content blocks of a claude `assistant` event (nested `message.content` or flat `content`).
fn assistant_blocks(event: &Map<String, Value>) -> Vec<&Map<String, Value>> {
    if event.get("type").and_then(Value::as_str) != Some("assistant") {
        return Vec::new();
    }
    let content = match event.get("message") {
        Some(Value::Object(message)) => message.get("content"),
        _ => event.get("content"),
    };
    content
        .and_then(Value::as_array)
        .map(|blocks| blocks.iter().filter_map(Value::as_object).collect())
        // silent-ok: event without a content array has no blocks
        .unwrap_or_default()
}

fn startup_line(event: &Map<String, Value>) -> Option<String> {
    let field = |key: &str| text_of(event.get(key)).trim().to_owned();
    match event.get("subtype").and_then(Value::as_str)? {
        "init" => {
            let detail = [field("model"), field("cwd")]
                .into_iter()
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join(" · ");
            let detail = if detail.is_empty() {
                String::new()
            } else {
                format!(" — {detail}")
            };
            Some(crate::t!(
                th: format!("⚙️ Session พร้อม{detail}"),
                en: format!("⚙️ Session ready{detail}"),
            ))
        }
        "hook_started" => {
            let hook = or_hook(field("hook_name"));
            Some(crate::t!(
                th: format!("🪝 hook {hook} กำลังรัน…"),
                en: format!("🪝 hook {hook} running…"),
            ))
        }
        "hook_response" => {
            let outcome = field("outcome");
            let outcome = if outcome.is_empty() {
                String::new()
            } else {
                format!(" ({outcome})")
            };
            let hook = or_hook(field("hook_name"));
            Some(crate::t!(
                th: format!("🪝 hook {hook} เสร็จ{outcome}"),
                en: format!("🪝 hook {hook} done{outcome}"),
            ))
        }
        _ => None,
    }
}

fn or_hook(name: String) -> String {
    if name.is_empty() {
        "hook".to_owned()
    } else {
        name
    }
}

pub(crate) fn thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

fn finish(
    lines: &[(usize, String)],
    extra: Vec<String>,
    tools: usize,
    files: usize,
    usage: Option<CardUsage>,
) -> Activity {
    let start = lines.len().saturating_sub(TAIL_LINES);
    let mut shown: Vec<String> = lines[start..]
        .iter()
        .map(|(width, line)| truncate_line(line, *width))
        .collect();
    shown.extend(extra);
    Activity {
        lines: shown,
        tool_count: tools,
        file_count: files,
        usage,
    }
}

/// Claude stream-json tail: tool calls and text blocks; before the first block, the startup
/// events and a waiting line; a `🧠 Thinking ~N tokens` line while only thinking heartbeats
/// arrive. None when nothing parsed.
pub fn parse_claude(tail: &str) -> Option<Activity> {
    let mut lines: Vec<(usize, String)> = Vec::new();
    let mut tools = 0;
    let mut files: HashSet<String> = HashSet::new();
    let mut startup: Vec<String> = Vec::new();
    let mut thinking: Option<u64> = None;
    for event in json_lines(tail) {
        match event.get("type").and_then(Value::as_str) {
            Some("system") => {
                if event.get("subtype").and_then(Value::as_str) == Some("thinking_tokens")
                    && let Some(estimate) = event.get("estimated_tokens").and_then(Value::as_u64)
                {
                    thinking = Some(estimate);
                }
                startup.extend(startup_line(&event));
            }
            Some("assistant" | "user") => thinking = None,
            _ => {}
        }
        for block in assistant_blocks(&event) {
            match block.get("type").and_then(Value::as_str) {
                Some("tool_use") => {
                    tools += 1;
                    let name = match text_of(block.get("name")) {
                        name if name.is_empty() => "tool".to_owned(),
                        name => name,
                    };
                    let input = block.get("input").and_then(Value::as_object);
                    if let Some(input) = input
                        && writes_file(&name)
                        && let Some(path) = ["file_path", "path"]
                            .iter()
                            .filter_map(|key| input.get(*key).and_then(Value::as_str))
                            .find(|path| !path.is_empty())
                        && !path.trim().is_empty()
                    {
                        files.insert(path.trim().to_owned());
                    }
                    let preview = input.map(tool_preview).unwrap_or_default(); // silent-ok: tool input absent means empty preview
                    let line = format!("🔧 {name:<8} {preview}").trim_end().to_owned();
                    lines.push((TOOL_WIDTH, line));
                }
                Some("text") => {
                    let text = squash(&text_of(block.get("text")));
                    if !text.is_empty() {
                        lines.push((TEXT_WIDTH, format!("💬 {text}")));
                    }
                }
                _ => {}
            }
        }
    }
    let thinking: Vec<String> = thinking
        .map(|n| {
            let n = thousands(n);
            crate::t!(th: format!("🧠 กำลังคิด ~{n} tokens"), en: format!("🧠 Thinking ~{n} tokens"))
        })
        .into_iter()
        .collect();
    if lines.is_empty() {
        if startup.is_empty() && thinking.is_empty() {
            return None;
        }
        let startup: Vec<(usize, String)> = startup.into_iter().map(|l| (TOOL_WIDTH, l)).collect();
        let extra = if thinking.is_empty() {
            vec![waiting_line().to_owned()]
        } else {
            thinking
        };
        return Some(finish(&startup, extra, 0, 0, None));
    }
    Some(finish(&lines, thinking, tools, files.len(), None))
}

/// Paths named by an agy tool's parameters: any non-blank string whose key mentions
/// path/file/dir.
fn agy_paths(params: &Map<String, Value>) -> Vec<String> {
    params
        .iter()
        .filter(|(key, _)| {
            let key = key.to_lowercase();
            ["path", "file", "dir"]
                .iter()
                .any(|part| key.contains(part))
        })
        .filter_map(|(_, value)| value.as_str())
        .filter(|value| !value.trim().is_empty())
        .map(|value| value.trim().to_owned())
        .collect()
}

/// agy NDJSON tail: `init` cwd, ACTIVE tool steps, `agent_response` deltas folded into one
/// 💬 line until a tool or turn boundary. None when nothing parsed.
pub fn parse_agy(tail: &str) -> Option<Activity> {
    let mut lines: Vec<(usize, String)> = Vec::new();
    let mut tools = 0;
    let mut files: HashSet<String> = HashSet::new();
    let mut open: Option<(usize, String, &str)> = None;
    for event in json_lines(tail) {
        match event.get("event").and_then(Value::as_str) {
            Some("init") => {
                if let Some(cwd) = event
                    .get("init")
                    .and_then(|init| init.get("cwd"))
                    .filter(|cwd| !matches!(cwd, Value::Null) && cwd.as_str() != Some(""))
                {
                    let cwd = text_of(Some(cwd));
                    lines.push((TOOL_WIDTH, format!("⚙️ session: {cwd}")));
                }
                continue;
            }
            Some("step_update") => {}
            _ => continue,
        }
        let Some(step) = event.get("step_update").and_then(Value::as_object) else {
            continue;
        };
        match step.get("step_type").and_then(Value::as_str) {
            // `thought` = the ACP turn's `agent_thought_chunk` (backends/agy_turn.rs CardFeed).
            Some(kind @ ("agent_response" | "thought")) => {
                let mark = if kind == "thought" { "🧠" } else { "💬" };
                let delta = text_of(step.get("text_delta"));
                if open.as_ref().is_some_and(|(_, _, m)| *m != mark) {
                    open = None;
                }
                // The raw text accumulates: squashing each delta would drop its edge spaces.
                match &mut open {
                    None if delta.trim().is_empty() => {}
                    None => {
                        lines.push((TEXT_WIDTH, folded_line(mark, &squash(&delta))));
                        open = Some((lines.len() - 1, delta, mark));
                    }
                    Some((index, raw, _)) => {
                        raw.push_str(&delta);
                        lines[*index] = (TEXT_WIDTH, folded_line(mark, &squash(raw)));
                    }
                }
            }
            Some("tool") => {
                open = None;
                if step.get("state").and_then(Value::as_str) != Some("ACTIVE") {
                    continue;
                }
                tools += 1;
                let name = match text_of(step.get("tool_name")) {
                    name if name.is_empty() => "tool".to_owned(),
                    name => name,
                };
                let empty = Map::new();
                let params = step
                    .get("tool_info")
                    .and_then(|info| info.get("parameters"))
                    .and_then(Value::as_object)
                    .unwrap_or(&empty);
                let paths = agy_paths(params);
                if writes_file(&name) {
                    files.extend(paths.iter().cloned());
                }
                let mut preview = tool_preview(params);
                if preview.is_empty()
                    && let Some(command) = params.get("CommandLine").and_then(Value::as_str)
                {
                    preview = squash(command);
                }
                if preview.is_empty()
                    && let Some(first) = paths.first()
                {
                    preview.clone_from(first);
                }
                lines.push((
                    TOOL_WIDTH,
                    format!("🔧 {name:<10} {preview}").trim_end().to_owned(),
                ));
            }
            Some("user_input" | "checkpoint") => open = None,
            _ => {}
        }
    }
    (!lines.is_empty()).then(|| finish(&lines, Vec::new(), tools, files.len(), None))
}

/// Harness `--json` tail (docs/harness.md events): `text` and `error` lines, `tool_call`
/// lines, `reasoning_chunk` deltas folded into one 🧠 line until text or a tool, and
/// `usage` snapshots (last one wins). None when nothing parsed.
pub fn parse_harness(tail: &str) -> Option<Activity> {
    let mut lines: Vec<(usize, String)> = Vec::new();
    let mut tools = 0;
    let mut files: HashSet<String> = HashSet::new();
    let mut usage: Option<CardUsage> = None;
    // Open 🧠 line: its index and raw text, rendered once on close; squashing per chunk would
    // drop chunk-edge spaces and re-squash the whole run every chunk.
    let mut open: Option<(usize, String)> = None;
    let close = |open: &mut Option<(usize, String)>, lines: &mut Vec<(usize, String)>| {
        if let Some((index, raw)) = open.take() {
            lines[index].1 = folded_line("🧠", &squash(&raw));
        }
    };
    for event in json_lines(tail) {
        let kind = event.get("type").and_then(Value::as_str);
        if kind == Some("reasoning_chunk") {
            let chunk = text_of(event.get("chunk"));
            match &mut open {
                None if chunk.trim().is_empty() => {}
                None => {
                    lines.push((TEXT_WIDTH, String::new()));
                    open = Some((lines.len() - 1, chunk));
                }
                Some((_, raw)) => raw.push_str(&chunk),
            }
            continue;
        }
        close(&mut open, &mut lines);
        match kind {
            Some("text") => {
                let text = squash(&text_of(event.get("text")));
                if !text.is_empty() {
                    lines.push((TEXT_WIDTH, folded_line("💬", &text)));
                }
            }
            Some("error") => {
                lines.push((
                    TOOL_WIDTH,
                    format!("⚠️ {}", squash(&text_of(event.get("message")))),
                ));
            }
            Some("policy_violation") => {
                lines.push((TOOL_WIDTH, blocked_line(&event)));
            }
            Some("tool_call") => {
                tools += 1;
                let name = match text_of(event.get("toolName")) {
                    name if name.is_empty() => "tool".to_owned(),
                    name => name,
                };
                let empty = Map::new();
                let input = event
                    .get("input")
                    .and_then(Value::as_object)
                    .unwrap_or(&empty);
                if writes_file(&name) {
                    files.extend(input.get("path").and_then(Value::as_str).map(str::to_owned));
                }
                let preview = harness_preview(&name, input);
                lines.push((
                    TOOL_WIDTH,
                    format!("🔧 {name:<10} {preview}").trim_end().to_owned(),
                ));
            }
            Some("usage") => {
                // Run-cumulative snapshot (keys camelCase); the last one wins.
                let num = |key: &str| event.get(key).and_then(Value::as_u64).unwrap_or(0);
                let (cache, write) = (num("cacheHit"), num("cacheWrite"));
                usage = Some(CardUsage {
                    input: num("input").saturating_sub(cache + write),
                    output: num("output"),
                    cache_read: cache,
                    cache_write: write,
                    ..CardUsage::default()
                });
            }
            _ => {}
        }
    }
    close(&mut open, &mut lines);
    (!lines.is_empty() || usage.is_some())
        .then(|| finish(&lines, Vec::new(), tools, files.len(), usage))
}

/// The stdout a job's run writes now: for `<dir>/.job_<id>.stdout`, the newest of it and its
/// tagged siblings `.job_<id>.<tag>.stdout` (idle retry `.retry`, rollover `.handoff`; the
/// runner deletes the main run's file before they start, job fd8180e6 2026-11-03). Any other
/// name, or no match on disk, = `file` itself.
pub fn current_job_stdout(file: &Path) -> PathBuf {
    let name = file
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default(); // silent-ok: a non-UTF-8 name is never a job file
    let (Some(stem), Some(dir)) = (
        name.strip_prefix(".job_")
            .and_then(|_| name.strip_suffix(".stdout")),
        file.parent(),
    ) else {
        return file.to_path_buf();
    };
    let tagged = format!("{stem}.");
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) => {
            tracing::debug!(path = %dir.display(), error = %e, "progress: session dir not listed");
            return file.to_path_buf();
        }
    };
    entries
        .flatten()
        .filter(|entry| {
            let n = entry.file_name();
            let n = n.to_string_lossy();
            n == name || (n.starts_with(&tagged) && n.ends_with(".stdout"))
        })
        // silent-ok: an entry whose mtime cannot be read sorts oldest
        .max_by_key(|entry| entry.metadata().and_then(|m| m.modified()).ok())
        .map_or_else(|| file.to_path_buf(), |entry| entry.path())
}

/// Parses `file`'s stdout tail with `parser` ([`current_job_stdout`] for a job file); None for
/// no parser, no file or nothing parsed.
pub fn activity(parser: Option<Parser>, file: Option<&Path>) -> Option<Activity> {
    let tail = read_stdout_tail(&current_job_stdout(file?), TAIL_BYTES);
    match parser? {
        Parser::Claude => parse_claude(&tail),
        Parser::Agy => parse_agy(&tail),
        Parser::Harness => parse_harness(&tail),
    }
}

/// Backticks end a fenced block early; swapped for apostrophes.
pub fn fence_safe(text: &str) -> String {
    text.replace('`', "'")
}

/// `1. 2. 3. …` over the visible lines.
pub fn numbered(lines: &[String]) -> Vec<String> {
    lines
        .iter()
        .enumerate()
        .map(|(i, line)| format!("{}. {line}", i + 1))
        .collect()
}

/// `text` cut to `max_chars` from the start behind a `…` line, dropping whole lines; one
/// over-long line keeps its tail.
pub fn tail_text(text: &str, max_chars: usize) -> String {
    if chars(text) <= max_chars {
        return text.to_owned();
    }
    let tail = last_chars(text, max_chars.saturating_sub(2));
    let rest = tail.split_once('\n').map_or(tail, |(_, rest)| rest);
    format!("…\n{rest}")
}

/// Numbered lines joined, newest kept: [`tail_text`] over [`numbered`].
pub fn tail_block(lines: &[String], max_chars: usize) -> String {
    tail_text(&numbered(lines).join("\n"), max_chars)
}

/// Tail of the streamed answer, whitespace squashed, fence-safe, `…`-prefixed when clipped.
pub fn live_text_snippet(live_text: &str, max_chars: usize) -> String {
    if live_text.is_empty() || max_chars == 0 {
        return String::new();
    }
    let text = fence_safe(&squash(live_text));
    if chars(&text) <= max_chars {
        return text;
    }
    format!("…{}", last_chars(&text, max_chars - 1))
}

pub(crate) fn embed(title: Option<String>, body: &str) -> Embed {
    Embed {
        author: None,
        color: Some(COLOR),
        description: Some(format!("```\n{}\n```", fence_safe(body))),
        fields: Vec::new(),
        footer: None,
        image: None,
        kind: "rich".to_owned(),
        provider: None,
        thumbnail: None,
        timestamp: None,
        title,
        url: None,
        video: None,
    }
}

pub(crate) fn author(name: String) -> Option<EmbedAuthor> {
    Some(EmbedAuthor {
        icon_url: None,
        name,
        proxy_icon_url: None,
        url: None,
    })
}

/// The ⏳ job card's author line and the connecting line's tail (live progress off).
pub fn working() -> &'static str {
    crate::t!(th: "กำลังทำงาน…", en: "Working…")
}

/// The ⏳ job card (owner 2026-11-03): author [`working`], the activity block as the
/// description (numbered lines; none yet = `Thinking…` plus the `live_text` snippet), then one
/// `⏳ Job <id>` field laid out like the job summary card ([`crate::jobs::summary`]), live:
/// model, account + `⏱️` elapsed (`head.secs`), `🛠️ tools · 📝 files` (none while both are 0),
/// tokens, limits, cost (`activity.usage`), then the `status` lines (watchdog, bot phase),
/// blanks dropped.
pub fn progress_embed(
    head: &Summary,
    activity: Option<&Activity>,
    live_text: Option<&str>,
    status: &[&str],
) -> Embed {
    // An activity with no lines yet (a harness turn's first event is `usage`) shows `Thinking…`,
    // not an empty block; its usage lines below still render.
    let body = match activity.filter(|a| !a.lines.is_empty()) {
        None => {
            let prefix = crate::t!(th: "กำลังคิด…", en: "Thinking…");
            let budget = DESCRIPTION_BUDGET.saturating_sub(chars(prefix) + BODY_OVERHEAD);
            let snippet = live_text_snippet(live_text.unwrap_or_default(), budget); // silent-ok: no live text yet means empty snippet
            if snippet.is_empty() {
                prefix.to_owned()
            } else {
                format!(
                    "{prefix}

{snippet}"
                )
            }
        }
        Some(activity) => tail_block(&activity.lines, DESCRIPTION_BUDGET),
    };
    let mut card = embed(None, &body);
    card.author = author(working().to_owned());
    let mut live = head.clone();
    live.stats = activity
        .and_then(|a| a.usage.as_ref())
        .map(CardUsage::stats);
    // Same body as the job summary card, then the counts and status lines (owner 2026-11-03).
    let counts = activity
        .filter(|a| a.tool_count > 0 || a.file_count > 0)
        .map(|a| format!("🛠️ {} · 📝 {}", a.tool_count, a.file_count));
    let extra = counts
        .into_iter()
        .chain(status.iter().map(|l| (*l).to_owned()));
    let lines = crate::jobs::summary::body_lines(&live, extra);
    card.fields.push(EmbedField {
        inline: false,
        name: format!("⏳ Job {}", head.job_id),
        value: first_chars(
            &lines.join(
                "
",
            ),
            FIELD_MAX,
        )
        .to_owned(),
    });
    card
}

/// Replaces the frozen timer while post-job work runs.
pub fn finishing_embed(job_id: &str) -> Embed {
    let mut card = embed(
        Some(format!("⏳ job `{job_id}`")),
        crate::t!(th: "เสร็จแล้ว — กำลังส่งผลลัพธ์…", en: "Done — sending result…"),
    );
    card.author = author(working().to_owned());
    card
}

/// The ticking card of a backend switch's ping (not gated by the preference: it answers a
/// click). `clock` = `HH:MM:SS` ([`clock_now`]); `title` / `author_name` override the switch
/// wording.
pub fn backend_switch_embed(
    requested_display: &str,
    current_display: &str,
    clock: &str,
    activity: Option<&Activity>,
    title: Option<&str>,
    author_name: Option<&str>,
) -> Embed {
    let header = crate::t!(th: format!("กำลังเชื่อมต่อ… {clock}"), en: format!("Connecting… {clock}"));
    let body = match activity {
        None => header,
        Some(activity) => {
            let budget = DESCRIPTION_BUDGET.saturating_sub(chars(&header) + 2);
            format!("{header}\n\n{}", tail_block(&activity.lines, budget))
        }
    };
    let title = title.map_or_else(
        || {
            crate::t!(
                th: format!("⏳ เปลี่ยน backend → {requested_display}"),
                en: format!("⏳ Switching backend → {requested_display}"),
            )
        },
        str::to_owned,
    );
    let mut card = embed(Some(title), &body);
    card.author = author(author_name.map_or_else(
        || {
            crate::t!(
                th: format!("ตอนนี้ใช้ {current_display} อยู่"),
                en: format!("Currently on {current_display}"),
            )
        },
        str::to_owned,
    ));
    card
}
