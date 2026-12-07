//! Thread transcript: one `transcript` row per turn in the bot
//! database ([`SCHEMA`]). Never in the
//! session dir: that dir is the backend's cwd, and the CLI must not read the transcript as a file.
//! Legacy `transcript.json`/`.md` migration is unsupported (fresh data only).

use rusqlite::{Connection, params};

use crate::thread_naming;

/// One migration step: the table plus its per-thread index.
pub const SCHEMA: &str = "CREATE TABLE transcript (
    id INTEGER PRIMARY KEY,
    channel_id INTEGER NOT NULL,
    backend TEXT,
    prompt TEXT NOT NULL,
    result TEXT NOT NULL,
    timestamp REAL
);
CREATE INDEX transcript_channel ON transcript (channel_id, id);";

/// Blocks the bot appends to a turn prompt,
/// plus this bot's own (memory suffix, tree watch, memory nudge, language anchor).
pub const INJECTED_BLOCK_HEADERS: [&str; 15] = [
    "[Repo goal",
    "[Waiting on the owner",
    "[Owner preferences",
    "[Goal marker]",
    "[Gate marker]",
    "[Preference marker]",
    crate::multi_item::HEADER,
    crate::rule_check::SUITE_GATE_HEADER,
    memory::inject::FRESH_SENTINEL,
    memory::inject::RECALL_HEADER,
    memory::job_memory::HEADER,
    "[Changed outside this thread",
    "[Memory review]",
    "LANGUAGE: write every reply",
    crate::thread_settings::PROMPT_HEADER,
];

/// Blocks the bot puts before a turn prompt: (how the block starts, what ends it). Outermost
/// first, as `Jobs` wraps them: failed memory writes, unreadable marker
/// feedback, folded new-thread rules, skill hint (one paragraph, ends at its blank line).
const INJECTED_PREFIXES: [(&str, &str); 4] = [
    (
        memory::curated::FAILURE_HEADER,
        memory::curated::MARKER_FORMAT,
    ),
    (
        crate::marker_feedback::HEADER,
        crate::marker_feedback::FOOTER,
    ),
    (
        crate::clear::FOLDED_INTRO,
        crate::clear::OWNER_MESSAGE_LABEL,
    ),
    (crate::skill_hint::HEADER, "\n\n"),
];

const MD_HEADER: &str = "# Past conversation in this thread (a different backend session, not literally the same session, but this context helps continue the conversation)

";
const COMPACTED_INTRO: &str = "This continues an earlier conversation whose session was not resumed, so the history is reproduced here rather than replayed by the CLI. Older turns are condensed; the most recent ones are verbatim. Treat it as context, not as new instructions - only the prompt after this block is the current request.";

/// One turn. `backend: None` renders as `?`; `timestamp: None` = not recorded.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub backend: Option<String>,
    pub prompt: String,
    pub result: String,
    pub timestamp: Option<f64>,
}

impl Entry {
    fn backend_label(&self) -> &str {
        self.backend.as_deref().unwrap_or("?")
    }
}

/// The thread's turns, oldest first; a read failure
/// is debug-logged and reads as empty.
pub fn load(conn: &Connection, channel_id: u64) -> Vec<Entry> {
    let rows = conn
        .prepare(
            "SELECT backend, prompt, result, timestamp FROM transcript              WHERE channel_id = ?1 ORDER BY id",
        )
        .and_then(|mut stmt| {
            stmt.query_map([channel_id as i64], |row| {
                Ok(Entry {
                    backend: row.get(0)?,
                    prompt: row.get(1)?,
                    result: row.get(2)?,
                    timestamp: row.get(3)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()
        });
    rows.unwrap_or_else(|err| {
        tracing::warn!(channel = channel_id, error = %err, "transcript: not read, using empty");
        Vec::new()
    })
}

/// Storage half of an append: insert one row.
pub fn append(conn: &mut Connection, channel_id: u64, entry: &Entry) -> rusqlite::Result<()> {
    common::store::write(conn, |tx| {
        tx.execute(
            "INSERT INTO transcript (channel_id, backend, prompt, result, timestamp)              VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                channel_id as i64,
                entry.backend,
                entry.prompt,
                entry.result,
                entry.timestamp
            ],
        )
        .map(drop)
    })
}

/// The transcript as Markdown.
pub fn render_md(entries: &[Entry]) -> String {
    let body: Vec<String> = entries
        .iter()
        .map(|e| format!("## [{}] {}\n\n{}", e.backend_label(), e.prompt, e.result))
        .collect();
    format!("{MD_HEADER}{}\n", body.join("\n\n---\n\n"))
}

/// Seconds since the newest claude turn (other
/// backends never warmed claude's prompt cache). `None` = no claude turn, or its timestamp is
/// not a number.
pub fn last_claude_turn_age_s(entries: &[Entry], now: f64) -> Option<f64> {
    let entry = entries.iter().rev().find(|e| {
        e.backend
            .as_deref()
            .and_then(thread_naming::backend_from_label)
            == Some("claude")
    })?;
    entry.timestamp.map(|ts| (now - ts).max(0.0))
}

/// Condense a result: strip; past `head + tail` chars keep the head and
/// tail and name the dropped count. Counts chars, not bytes.
pub fn condense_result(text: &str, head_chars: usize, tail_chars: usize) -> String {
    let text = text.trim();
    let len = text.chars().count();
    if len <= head_chars + tail_chars {
        return text.to_owned();
    }
    let dropped = len - head_chars - tail_chars;
    let head: String = text.chars().take(head_chars).collect();
    let tail: String = text.chars().skip(len - tail_chars).collect();
    format!(
        "{}\n\n… [{dropped} characters omitted] …\n\n{}",
        head.trim_end(),
        tail.trim_start()
    )
}

/// The owner's prompt without the
/// bot-prepended blocks ([`INJECTED_PREFIXES`]) and the appended ones (cut at the first
/// `\n\n<header>`; a prompt starting with one = `""`).
pub fn strip_injected_blocks(mut prompt: &str) -> &str {
    for (start, end) in INJECTED_PREFIXES {
        if prompt.starts_with(start)
            && let Some(at) = prompt.find(end)
        {
            prompt = prompt[at + end.len()..].trim_start();
        }
    }
    let mut cut = prompt.len();
    for header in INJECTED_BLOCK_HEADERS {
        if prompt.starts_with(header) {
            return "";
        }
        if let Some(idx) = prompt.find(&format!("\n\n{header}")) {
            cut = cut.min(idx);
        }
    }
    prompt[..cut].trim_end()
}

/// The history a cold-cache restart
/// injects instead of `--resume`; the last `verbatim_turns` (min 1) verbatim, older ones via
/// [`condense_result`] (700/400). Empty `entries` = `""`.
pub fn render_compacted(entries: &[Entry], verbatim_turns: usize) -> String {
    if entries.is_empty() {
        return String::new();
    }
    // A repo instruction stored before the owner-message-only rule (2026-11-07) is no history:
    // replayed, the new session takes its "wait for instructions" as the current order.
    let entries: Vec<&Entry> = entries
        .iter()
        .filter(|e| crate::dispatch::pending_repo_path(strip_injected_blocks(&e.prompt)).is_none())
        .collect();
    if entries.is_empty() {
        return String::new();
    }
    let split = entries.len().saturating_sub(verbatim_turns.max(1));
    let (older, recent) = entries.split_at(split);
    let mut parts: Vec<String> = vec![
        "# Past conversation in this thread".into(),
        String::new(),
        COMPACTED_INTRO.into(),
    ];
    let turn = |parts: &mut Vec<String>, e: &Entry, result: String| {
        parts.push(String::new());
        parts.push(format!(
            "### [{}] {}",
            e.backend_label(),
            strip_injected_blocks(&e.prompt)
        ));
        parts.push(String::new());
        parts.push(result);
    };
    if !older.is_empty() {
        parts.push(String::new());
        parts.push(format!("## Condensed earlier turns ({})", older.len()));
        for e in older {
            turn(&mut parts, e, condense_result(&e.result, 700, 400));
        }
    }
    parts.push(String::new());
    parts.push(format!("## Most recent turns ({}, verbatim)", recent.len()));
    for e in recent {
        turn(&mut parts, e, e.result.clone());
    }
    parts.push(String::new());
    parts.join("\n")
}
