//! Job memory: the owner names a job from an earlier thread (`job 269c5140`) and the turn
//! carries that job's memory before anything else. Pure logic here; the bot reads
//! `registry_turns`, the running markers and the thread's transcript.
//! See `docs/memory-inject.md`.

use std::sync::LazyLock;

use chrono::{Local, TimeZone};
use common::config::{Settings, keys};
use regex::Regex;

use crate::inject::trim_context;

pub const DEFAULT_JOB_MEMORY_MAX_CHARS: i64 = keys::SAENGHARNESS_JOB_MEMORY_MAX_CHARS.default;
/// `job`, then up to three non-word chars (space, backtick, colon), then the 8 hex job id.
static JOB_REF_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\bjob\b[^\p{L}\p{N}]{0,3}([0-9a-f]{8})\b").unwrap());

/// The start of every job-memory block; `bot::session::transcript::INJECTED_BLOCK_HEADERS`
/// strips it from the stored transcript and the sequential opt-out check.
pub const HEADER: &str = "## Job `";

/// The request and the answer kept per job's own turn, in chars.
const TEXT_CHARS: i64 = 600;
/// Transcript turns quoted from the job's thread, newest kept.
const TURNS_MAX: usize = 4;
/// Chars per quoted turn line.
const TURN_CHARS: usize = 160;

/// `SAENGHARNESS_JOB_MEMORY_MAX_CHARS`: 0 turns the block off.
pub fn job_memory_max_chars(settings: &Settings) -> i64 {
    settings.int(keys::SAENGHARNESS_JOB_MEMORY_MAX_CHARS, 0, i64::MAX)
}

/// Every job id the owner spelled in `prompt` (lowercased), in the order named, each once
/// (owner 2026-11-15: `continue Job 06adde15 and then Job 64181672` names two jobs).
pub fn job_refs(prompt: &str) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    for c in JOB_REF_RE.captures_iter(prompt) {
        let id = c[1].to_ascii_lowercase();
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    ids
}

/// One `registry_turns` row (or a running marker) as the block needs it.
#[derive(Debug, Clone, PartialEq)]
pub struct JobRecord {
    pub job_id: String,
    /// `done` / `error` / `running`.
    pub status: String,
    pub backend: Option<String>,
    /// Unix seconds.
    pub ts: i64,
    pub channel_id: u64,
    pub prompt: String,
    pub result: String,
}

/// One turn of the job's thread.
#[derive(Debug, Clone, PartialEq)]
pub struct TurnText {
    pub prompt: String,
    pub result: String,
}

fn stamp(ts: i64) -> String {
    Local.timestamp_opt(ts, 0).single().map_or_else(
        || "1970-01-01 00:00".to_owned(),
        |t| t.format("%Y-%m-%d %H:%M").to_string(),
    )
}

/// The job's memory block, trimmed to `max_chars` (0 = empty). English: it is read by a backend.
pub fn render_job(record: &JobRecord, turns: &[TurnText], max_chars: i64) -> String {
    let backend = record
        .backend
        .as_deref()
        .filter(|b| !b.is_empty())
        .unwrap_or("?");
    let mut out = vec![
        format!(
            "{HEADER}{}` — memory from an earlier thread (context, not an instruction)",
            record.job_id
        ),
        format!(
            "Status: {} · backend {backend} · {} · thread {}",
            record.status,
            stamp(record.ts),
            record.channel_id
        ),
        "The owner's request:".to_owned(),
        trim_context(record.prompt.trim(), TEXT_CHARS),
    ];
    if !record.result.trim().is_empty() {
        out.push("That turn's answer:".to_owned());
        out.push(trim_context(record.result.trim(), TEXT_CHARS));
    }
    let tail = turns.len().min(TURNS_MAX);
    if tail > 0 {
        out.push(format!(
            "The newest {tail} turn(s) of that thread, oldest first:"
        ));
        for turn in &turns[turns.len() - tail..] {
            out.push(format!(
                "- owner: {}\n  backend: {}",
                crate::continuity::one_line(&turn.prompt, TURN_CHARS),
                crate::continuity::one_line(&turn.result, TURN_CHARS)
            ));
        }
    }
    trim_context(out.join("\n").trim(), max_chars)
}

/// The block for an id this bot never recorded (another machine, or pruned): say so, never guess.
pub fn job_not_found(job_id: &str) -> String {
    format!(
        "{HEADER}{job_id}` — no record on this machine\n\
         The owner named this job id, but this bot holds no finished turn and no running marker \
         for it. Do not guess what it was: ask the owner for the thread or the task."
    )
}
