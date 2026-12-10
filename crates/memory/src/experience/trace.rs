//! Job traces: `<traces_dir>/job_<id>.jsonl`, one JSON event per line under a `meta` header,
//! copied from the job's stdout log after the run. Kept
//! `STORAGE_TRACES_KEEP_DAYS` days ([`prune_traces`]). [`last_tool_calls`] feeds the observer.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use common::config::Settings;
use common::config::keys;
use serde_json::{Map, Value, json};

/// Tool calls the observer gets per turn (the newest ones).
pub const OBSERVATIONS_PER_TURN: usize = 40;
/// A tool input / response longer than this (compact JSON chars) becomes `{"raw": <prefix>}`.
pub const FIELD_MAX_CHARS: usize = 8000;

/// `STORAGE_TRACES_KEEP_DAYS` (1..=3650).
pub fn keep_days(settings: &Settings) -> i64 {
    settings.int(keys::STORAGE_TRACES_KEEP_DAYS, 1, 3650)
}

pub fn trace_path(traces_dir: &Path, job_id: &str) -> PathBuf {
    traces_dir.join(format!("job_{job_id}.jsonl"))
}

/// Copy every JSON line of `stdout_log` into the job's trace file. Returns the events written
/// (meta header excluded); no JSON line or no log = no file, `Ok(0)`.
pub fn capture_job_trace(traces_dir: &Path, job_id: &str, stdout_log: &Path) -> io::Result<usize> {
    let text = match fs::read(stdout_log) {
        Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(e),
    };
    let events: Vec<Value> = text
        .lines()
        .enumerate()
        .filter_map(|(i, line)| {
            let line = line.trim();
            if line.is_empty() {
                return None;
            }
            let data: Value = serde_json::from_str(line)
                .map_err(|e| tracing::warn!(line = i, error = %e, reason = "trace line not json, skipped", "experience: trace line unparsable"))
                .ok()?;
            let kind = data
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("event")
                .to_owned();
            Some(json!({"type": kind, "line": i + 1, "data": data}))
        })
        .collect();
    if events.is_empty() {
        return Ok(0);
    }
    let meta = json!({"type": "meta", "line": 0, "data": {
        "json_lines": events.len(),
        "source": format!("logs/job_{job_id}.stdout"),
    }});
    let body: String = std::iter::once(&meta)
        .chain(&events)
        .map(|v| format!("{v}\n"))
        .collect();
    fs::create_dir_all(traces_dir)?;
    let path = trace_path(traces_dir, job_id);
    fs::write(&path, body)?;
    tracing::info!(job = %job_id, count = events.len(), path = %path.display(), "experience: trace written");
    Ok(events.len())
}

/// Remove every entry of `traces_dir` (file or dir) whose newest mtime (a dir: itself and its
/// direct children) is older than `keep_days`. Returns the entries removed; a missing dir = 0.
pub fn prune_traces(traces_dir: &Path, keep_days: i64, now: SystemTime) -> usize {
    let Ok(entries) = fs::read_dir(traces_dir) else {
        return 0;
    };
    let keep = Duration::from_secs(keep_days.max(0) as u64 * 86_400);
    let Some(cutoff) = now.checked_sub(keep) else {
        return 0;
    };
    let mut removed = 0;
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(newest) = newest_mtime(&path) else {
            continue;
        };
        if newest >= cutoff {
            continue;
        }
        let outcome = if path.is_dir() {
            fs::remove_dir_all(&path)
        } else {
            fs::remove_file(&path)
        };
        match outcome {
            Ok(()) => removed += 1,
            Err(e) => {
                tracing::warn!(path = %path.display(), error = %e, "experience: trace prune skipped")
            }
        }
    }
    if removed > 0 {
        tracing::info!(count = removed, keep_days, "experience: traces pruned");
    }
    removed
}

fn newest_mtime(path: &Path) -> Option<SystemTime> {
    let own = fs::metadata(path)
        .and_then(|m| m.modified())
        .map_err(
            |e| tracing::warn!(path = %path.display(), error = %e, "experience: mtime unreadable"),
        )
        .ok()?;
    if !path.is_dir() {
        return Some(own);
    }
    let children = fs::read_dir(path)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            e.metadata()
                .and_then(|m| m.modified())
                .map_err(|err| tracing::warn!(path = %path.display(), error = %err, "experience: child mtime unreadable"))
                .ok()
        });
    Some(children.fold(own, SystemTime::max))
}

/// One tool call of a turn, paired with its result when the trace has one.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolCall {
    pub tool_name: String,
    pub tool_input: Value,
    pub tool_use_id: String,
    /// `Null` when no result was seen.
    pub tool_response: Value,
    /// The tool itself failed or was denied (result carrier `is_error` / `isError` true or
    /// `status: failed`); a command with a non-zero exit still ran and is not an error here.
    pub is_error: bool,
}

/// The newest `n` tool calls of the job's trace, oldest first. Flat `tool_call` / `tool_result`
/// events and `message.content` blocks (`tool_use` / `tool_result`) both count. Missing trace or
/// bad lines = skipped. Fields over [`FIELD_MAX_CHARS`] are capped.
pub fn last_tool_calls(traces_dir: &Path, job_id: &str, n: usize) -> Vec<ToolCall> {
    let Ok(bytes) = fs::read(trace_path(traces_dir, job_id)) else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&bytes);
    let mut calls: Vec<ToolCall> = Vec::new();
    for line in text.lines() {
        let Ok(Value::Object(row)) = serde_json::from_str::<Value>(line.trim()) else {
            continue;
        };
        match row.get("data") {
            Some(Value::Object(data)) => scan_event(data, &mut calls),
            _ => scan_event(&row, &mut calls),
        }
    }
    let skip = calls.len().saturating_sub(n);
    calls
        .into_iter()
        .skip(skip)
        .map(|c| ToolCall {
            tool_input: capped(c.tool_input),
            tool_response: capped(c.tool_response),
            ..c
        })
        .collect()
}

/// Tools whose path inputs are edits; every other tool with a path input counts as a read.
const WRITE_TOOLS: [&str; 6] = [
    "write_file",
    "str_replace",
    "Edit",
    "Write",
    "MultiEdit",
    "NotebookEdit",
];

/// `(read, modified)` paths of a turn's tool calls (input keys `path`, `file_path`, `paths`),
/// normalized with [`crate::store::normalize_path`], first-seen order, no duplicates.
pub fn touched_paths(calls: &[ToolCall]) -> (Vec<String>, Vec<String>) {
    let (mut read, mut modified) = (Vec::new(), Vec::new());
    for call in calls.iter().filter(|c| !c.is_error) {
        let target = if WRITE_TOOLS.contains(&call.tool_name.as_str()) {
            &mut modified
        } else {
            &mut read
        };
        let input = &call.tool_input;
        let mut found: Vec<&str> = Vec::new();
        for key in ["path", "file_path"] {
            found.extend(input.get(key).and_then(Value::as_str));
        }
        if let Some(Value::Array(items)) = input.get("paths") {
            found.extend(items.iter().filter_map(Value::as_str));
        }
        for path in found.into_iter().filter(|p| !p.trim().is_empty()) {
            let path = crate::store::normalize_path(path);
            if !target.contains(&path) {
                target.push(path);
            }
        }
    }
    (read, modified)
}

fn text_of(obj: &Map<String, Value>, keys: &[&str]) -> String {
    keys.iter()
        .find_map(|k| obj.get(*k).and_then(Value::as_str))
        // silent-ok: Option, a missing key is an empty text
        .unwrap_or_default()
        .to_owned()
}

fn push_call(calls: &mut Vec<ToolCall>, id: String, name: String, input: Option<&Value>) {
    calls.push(ToolCall {
        tool_name: name,
        tool_input: input.cloned().unwrap_or(Value::Null),
        tool_use_id: id,
        tool_response: Value::Null,
        is_error: false,
    });
}

/// Failure flag of a result carrier: `is_error` / `isError` true, or `status` "failed"/"error".
fn carrier_failed(carrier: &Map<String, Value>) -> bool {
    ["is_error", "isError"]
        .iter()
        .any(|k| carrier.get(*k).and_then(Value::as_bool) == Some(true))
        || carrier
            .get("status")
            .and_then(Value::as_str)
            .is_some_and(|s| matches!(s.to_ascii_lowercase().as_str(), "failed" | "error"))
}

fn attach_result(
    calls: &mut [ToolCall],
    id: &str,
    value: Option<&Value>,
    carrier: &Map<String, Value>,
) {
    if id.is_empty() {
        return;
    }
    if let Some(call) = calls.iter_mut().rev().find(|c| c.tool_use_id == id) {
        call.tool_response = flatten(value.cloned().unwrap_or(Value::Null));
        call.is_error = carrier_failed(carrier);
    }
}

fn scan_event(data: &Map<String, Value>, calls: &mut Vec<ToolCall>) {
    match data.get("type").and_then(Value::as_str) {
        Some("tool_call" | "tool_use") => push_call(
            calls,
            text_of(data, &["toolCallId", "id", "tool_use_id"]),
            text_of(data, &["toolName", "name"]),
            data.get("input"),
        ),
        Some("tool_result") => attach_result(
            calls,
            &text_of(data, &["toolCallId", "tool_use_id"]),
            data.get("output").or_else(|| data.get("content")),
            data,
        ),
        _ => {
            let blocks = data
                .get("message")
                .and_then(|m| m.get("content"))
                .and_then(Value::as_array);
            for block in blocks.into_iter().flatten().filter_map(Value::as_object) {
                match block.get("type").and_then(Value::as_str) {
                    Some("tool_use") => push_call(
                        calls,
                        text_of(block, &["id"]),
                        text_of(block, &["name"]),
                        block.get("input"),
                    ),
                    Some("tool_result") => attach_result(
                        calls,
                        &text_of(block, &["tool_use_id"]),
                        block.get("content").or_else(|| block.get("output")),
                        block,
                    ),
                    _ => {}
                }
            }
        }
    }
}

/// A list of content parts becomes their text joined by newlines; anything else is unchanged.
fn flatten(value: Value) -> Value {
    let Value::Array(parts) = value else {
        return value;
    };
    let text: Vec<String> = parts
        .iter()
        .filter_map(|p| match p {
            Value::String(s) => Some(s.clone()),
            Value::Object(o) => o
                .get("text")
                .or_else(|| o.get("content"))
                .and_then(Value::as_str)
                .map(str::to_owned),
            _ => None,
        })
        .filter(|s| !s.is_empty())
        .collect();
    Value::String(text.join("\n"))
}

fn capped(value: Value) -> Value {
    let encoded = value.to_string();
    if encoded.chars().count() <= FIELD_MAX_CHARS {
        return value;
    }
    json!({"raw": encoded.chars().take(FIELD_MAX_CHARS).collect::<String>()})
}
