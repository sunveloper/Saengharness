// From claude-mem (Apache-2.0), translated to Rust and modified; see docs/third-party-notices.md.
//! Memory store: sessions, observations, summaries, user_prompts, tool_uses, obs_files (M4.2).
//! Doc: docs/memory-store.md. Every text field passes `clean` (privacy strip, trim, redact, cap)
//! before it is stored; write through these functions only, raw UPDATEs leave `seg` stale.

mod privacy;

use std::collections::HashMap;

use chrono::{DateTime, SecondsFormat, Utc};
use rusqlite::{Connection, OptionalExtension, Row, params};
use sha2::{Digest, Sha256};

pub use privacy::strip_tags;

use crate::search;

/// Cap per observation/summary/tool field, in chars.
pub const FIELD_MAX_CHARS: usize = 8000;
/// Cap for a user prompt, in chars.
pub const PROMPT_MAX_CHARS: usize = 4000;

/// The memory crate's SQLite schema (in `saengharness.db`), for [`common::store::open`]. Each module
/// owns a `SCHEMA` const; the lead appends it here when the module merges (forward-only).
pub const MIGRATIONS: common::store::Migrations = common::store::Migrations {
    crate_name: "memory",
    steps: &[
        crate::experience::SCHEMA,
        crate::continuity::SCHEMA,
        crate::curated::SCHEMA,
        crate::store::SCHEMA,
        QUEUE_SCHEMA_RETIRED,
        // Owner 2026-11-02: `!clear` held bot.db 75 s: every observation delete ran the
        // `ON DELETE SET NULL` check as a full `tool_uses` scan (45 s for 1,075 rows).
        crate::store::TOOL_USES_OBSERVATION_INDEX,
        // The observer queue is gone (turns record straight through `obs::record_turn`).
        DROP_MEMORY_QUEUE,
        // P8/P9: cross-session title dedup and reinforcement history.
        crate::store::DEDUP_SCHEMA,
        // P13: marker outcome counters for `!memory doctor`.
        crate::store::OUTCOMES_SCHEMA,
    ],
};

/// Step 5, frozen: the observer queue table as released; step 7 drops it. Never edit.
const QUEUE_SCHEMA_RETIRED: &str = "
CREATE TABLE memory_queue (
    id INTEGER PRIMARY KEY,
    kind TEXT NOT NULL CHECK (kind IN ('observe', 'summarize', 'end')),
    session TEXT NOT NULL,
    project TEXT NOT NULL,
    payload TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'pending' CHECK (status IN ('pending', 'running', 'failed')),
    attempts INTEGER NOT NULL DEFAULT 0,
    last_error TEXT,
    created_at_epoch INTEGER NOT NULL,
    updated_at_epoch INTEGER NOT NULL
);
CREATE INDEX memory_queue_status ON memory_queue (status, session, id);
";

const DROP_MEMORY_QUEUE: &str = "DROP TABLE IF EXISTS memory_queue;";

/// `tool_uses.observation_id` index: the observation delete's `ON DELETE SET NULL` check (with
/// `foreign_keys=ON`) looks rows up by it; without it each deleted observation scans `tool_uses`.
pub const TOOL_USES_OBSERVATION_INDEX: &str =
    "CREATE INDEX IF NOT EXISTS tool_uses_observation ON tool_uses (observation_id);";

/// Step 8: `title_key` (normalized-title hash, NULL = never merges; filled by
/// `dedup::backfill_title_keys` at open), `occurrence_count`, `reinforced_at` (JSON epoch seconds).
pub const DEDUP_SCHEMA: &str = "
ALTER TABLE observations ADD COLUMN title_key TEXT;
ALTER TABLE observations ADD COLUMN occurrence_count INTEGER NOT NULL DEFAULT 1;
ALTER TABLE observations ADD COLUMN reinforced_at TEXT NOT NULL DEFAULT '[]';
CREATE INDEX observations_title_key ON observations (project, title_key);
";

/// Step 9: one counter row per day x backend x model x marker outcome (`record_turn` bumps it).
pub const OUTCOMES_SCHEMA: &str = "
CREATE TABLE obs_outcomes (
    day TEXT NOT NULL,
    backend TEXT NOT NULL,
    model TEXT NOT NULL,
    outcome TEXT NOT NULL,
    count INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (day, backend, model, outcome)
) WITHOUT ROWID;
";

/// The memory schema as one migration step (crate `memory`).
pub const SCHEMA: &str = r#"
CREATE TABLE sessions (
    id INTEGER PRIMARY KEY,
    content_session_id TEXT NOT NULL UNIQUE,
    memory_session_id TEXT NOT NULL UNIQUE,
    project TEXT NOT NULL,
    user_prompt TEXT,
    status TEXT NOT NULL DEFAULT 'active',
    started_at TEXT NOT NULL,
    started_at_epoch INTEGER NOT NULL
);

CREATE TABLE observations (
    id INTEGER PRIMARY KEY,
    memory_session_id TEXT NOT NULL,
    project TEXT NOT NULL,
    type TEXT NOT NULL,
    title TEXT NOT NULL,
    subtitle TEXT,
    narrative TEXT,
    facts TEXT NOT NULL DEFAULT '[]',
    concepts TEXT NOT NULL DEFAULT '[]',
    files_read TEXT NOT NULL DEFAULT '[]',
    files_modified TEXT NOT NULL DEFAULT '[]',
    prompt_number INTEGER NOT NULL DEFAULT 0,
    discovery_tokens INTEGER NOT NULL DEFAULT 0,
    content_hash TEXT NOT NULL,
    seg TEXT NOT NULL DEFAULT '',
    created_at TEXT NOT NULL,
    created_at_epoch INTEGER NOT NULL,
    UNIQUE (memory_session_id, content_hash)
);
CREATE INDEX observations_project_epoch ON observations (project COLLATE NOCASE, created_at_epoch);
CREATE INDEX observations_epoch ON observations (created_at_epoch, id);

CREATE TABLE obs_files (
    observation_id INTEGER NOT NULL REFERENCES observations (id) ON DELETE CASCADE,
    kind TEXT NOT NULL CHECK (kind IN ('read', 'modified')),
    path TEXT NOT NULL,
    PRIMARY KEY (observation_id, kind, path)
) WITHOUT ROWID;
CREATE INDEX obs_files_path ON obs_files (path);

CREATE TABLE summaries (
    id INTEGER PRIMARY KEY,
    memory_session_id TEXT NOT NULL,
    project TEXT NOT NULL,
    request TEXT,
    investigated TEXT,
    learned TEXT,
    completed TEXT,
    next_steps TEXT,
    notes TEXT,
    files_read TEXT NOT NULL DEFAULT '[]',
    files_edited TEXT NOT NULL DEFAULT '[]',
    prompt_number INTEGER NOT NULL DEFAULT 0,
    discovery_tokens INTEGER NOT NULL DEFAULT 0,
    seg TEXT NOT NULL DEFAULT '',
    created_at TEXT NOT NULL,
    created_at_epoch INTEGER NOT NULL
);
CREATE INDEX summaries_project_epoch ON summaries (project COLLATE NOCASE, created_at_epoch);

CREATE TABLE user_prompts (
    id INTEGER PRIMARY KEY,
    content_session_id TEXT NOT NULL,
    memory_session_id TEXT NOT NULL,
    project TEXT NOT NULL,
    prompt_number INTEGER NOT NULL,
    prompt_text TEXT NOT NULL,
    created_at TEXT NOT NULL,
    created_at_epoch INTEGER NOT NULL
);
CREATE INDEX user_prompts_project_epoch ON user_prompts (project COLLATE NOCASE, created_at_epoch);

CREATE TABLE tool_uses (
    id INTEGER PRIMARY KEY,
    tool_use_id TEXT NOT NULL UNIQUE,
    content_session_id TEXT NOT NULL,
    memory_session_id TEXT NOT NULL,
    project TEXT NOT NULL,
    tool_name TEXT NOT NULL,
    tool_input TEXT NOT NULL,
    tool_response TEXT NOT NULL,
    cwd TEXT,
    prompt_number INTEGER NOT NULL DEFAULT 0,
    observation_id INTEGER REFERENCES observations (id) ON DELETE SET NULL,
    created_at TEXT NOT NULL,
    created_at_epoch INTEGER NOT NULL
);
CREATE INDEX tool_uses_session ON tool_uses (memory_session_id, created_at_epoch);

CREATE TABLE memory_meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);

CREATE VIRTUAL TABLE observations_fts USING fts5(
    title, subtitle, narrative, facts, concepts,
    content='observations', content_rowid='id', tokenize="unicode61 remove_diacritics 2 categories 'L* N* Co M*'"
);
CREATE VIRTUAL TABLE observations_fts_tri USING fts5(
    title, subtitle, narrative, facts, concepts,
    content='observations', content_rowid='id', tokenize='trigram'
);
CREATE VIRTUAL TABLE observations_fts_word USING fts5(
    seg, content='observations', content_rowid='id', tokenize="unicode61 remove_diacritics 2 categories 'L* N* Co M*'"
);
CREATE TRIGGER observations_ai AFTER INSERT ON observations BEGIN
    INSERT INTO observations_fts (rowid, title, subtitle, narrative, facts, concepts) VALUES (new.id, new.title, new.subtitle, new.narrative, new.facts, new.concepts);
    INSERT INTO observations_fts_tri (rowid, title, subtitle, narrative, facts, concepts) VALUES (new.id, new.title, new.subtitle, new.narrative, new.facts, new.concepts);
    INSERT INTO observations_fts_word (rowid, seg) VALUES (new.id, new.seg);
END;
CREATE TRIGGER observations_ad AFTER DELETE ON observations BEGIN
    INSERT INTO observations_fts (observations_fts, rowid, title, subtitle, narrative, facts, concepts) VALUES ('delete', old.id, old.title, old.subtitle, old.narrative, old.facts, old.concepts);
    INSERT INTO observations_fts_tri (observations_fts_tri, rowid, title, subtitle, narrative, facts, concepts) VALUES ('delete', old.id, old.title, old.subtitle, old.narrative, old.facts, old.concepts);
    INSERT INTO observations_fts_word (observations_fts_word, rowid, seg) VALUES ('delete', old.id, old.seg);
END;
CREATE TRIGGER observations_au AFTER UPDATE OF title, subtitle, narrative, facts, concepts, seg ON observations BEGIN
    INSERT INTO observations_fts (observations_fts, rowid, title, subtitle, narrative, facts, concepts) VALUES ('delete', old.id, old.title, old.subtitle, old.narrative, old.facts, old.concepts);
    INSERT INTO observations_fts_tri (observations_fts_tri, rowid, title, subtitle, narrative, facts, concepts) VALUES ('delete', old.id, old.title, old.subtitle, old.narrative, old.facts, old.concepts);
    INSERT INTO observations_fts_word (observations_fts_word, rowid, seg) VALUES ('delete', old.id, old.seg);
    INSERT INTO observations_fts (rowid, title, subtitle, narrative, facts, concepts) VALUES (new.id, new.title, new.subtitle, new.narrative, new.facts, new.concepts);
    INSERT INTO observations_fts_tri (rowid, title, subtitle, narrative, facts, concepts) VALUES (new.id, new.title, new.subtitle, new.narrative, new.facts, new.concepts);
    INSERT INTO observations_fts_word (rowid, seg) VALUES (new.id, new.seg);
END;

CREATE VIRTUAL TABLE summaries_fts USING fts5(
    request, investigated, learned, completed, next_steps, notes,
    content='summaries', content_rowid='id', tokenize="unicode61 remove_diacritics 2 categories 'L* N* Co M*'"
);
CREATE VIRTUAL TABLE summaries_fts_tri USING fts5(
    request, investigated, learned, completed, next_steps, notes,
    content='summaries', content_rowid='id', tokenize='trigram'
);
CREATE VIRTUAL TABLE summaries_fts_word USING fts5(
    seg, content='summaries', content_rowid='id', tokenize="unicode61 remove_diacritics 2 categories 'L* N* Co M*'"
);
CREATE TRIGGER summaries_ai AFTER INSERT ON summaries BEGIN
    INSERT INTO summaries_fts (rowid, request, investigated, learned, completed, next_steps, notes) VALUES (new.id, new.request, new.investigated, new.learned, new.completed, new.next_steps, new.notes);
    INSERT INTO summaries_fts_tri (rowid, request, investigated, learned, completed, next_steps, notes) VALUES (new.id, new.request, new.investigated, new.learned, new.completed, new.next_steps, new.notes);
    INSERT INTO summaries_fts_word (rowid, seg) VALUES (new.id, new.seg);
END;
CREATE TRIGGER summaries_ad AFTER DELETE ON summaries BEGIN
    INSERT INTO summaries_fts (summaries_fts, rowid, request, investigated, learned, completed, next_steps, notes) VALUES ('delete', old.id, old.request, old.investigated, old.learned, old.completed, old.next_steps, old.notes);
    INSERT INTO summaries_fts_tri (summaries_fts_tri, rowid, request, investigated, learned, completed, next_steps, notes) VALUES ('delete', old.id, old.request, old.investigated, old.learned, old.completed, old.next_steps, old.notes);
    INSERT INTO summaries_fts_word (summaries_fts_word, rowid, seg) VALUES ('delete', old.id, old.seg);
END;
CREATE TRIGGER summaries_au AFTER UPDATE OF request, investigated, learned, completed, next_steps, notes, seg ON summaries BEGIN
    INSERT INTO summaries_fts (summaries_fts, rowid, request, investigated, learned, completed, next_steps, notes) VALUES ('delete', old.id, old.request, old.investigated, old.learned, old.completed, old.next_steps, old.notes);
    INSERT INTO summaries_fts_tri (summaries_fts_tri, rowid, request, investigated, learned, completed, next_steps, notes) VALUES ('delete', old.id, old.request, old.investigated, old.learned, old.completed, old.next_steps, old.notes);
    INSERT INTO summaries_fts_word (summaries_fts_word, rowid, seg) VALUES ('delete', old.id, old.seg);
    INSERT INTO summaries_fts (rowid, request, investigated, learned, completed, next_steps, notes) VALUES (new.id, new.request, new.investigated, new.learned, new.completed, new.next_steps, new.notes);
    INSERT INTO summaries_fts_tri (rowid, request, investigated, learned, completed, next_steps, notes) VALUES (new.id, new.request, new.investigated, new.learned, new.completed, new.next_steps, new.notes);
    INSERT INTO summaries_fts_word (rowid, seg) VALUES (new.id, new.seg);
END;
"#;

/// Result order for id lookups and searches.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Order {
    /// Rank order (search) or input id order (lookups).
    #[default]
    Relevance,
    DateDesc,
    DateAsc,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    pub id: i64,
    pub content_session_id: String,
    pub memory_session_id: String,
    pub project: String,
    pub user_prompt: Option<String>,
    pub status: String,
    pub started_at: String,
    pub started_at_epoch: i64,
}

/// Observation to store. `created_at_epoch` (ms) defaults to now.
#[derive(Debug, Clone, Default)]
pub struct NewObservation {
    pub memory_session_id: String,
    pub project: String,
    pub obs_type: String,
    pub title: String,
    pub subtitle: Option<String>,
    pub narrative: Option<String>,
    pub facts: Vec<String>,
    pub concepts: Vec<String>,
    pub files_read: Vec<String>,
    pub files_modified: Vec<String>,
    pub prompt_number: i64,
    pub discovery_tokens: i64,
    pub created_at_epoch: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Observation {
    pub id: i64,
    pub memory_session_id: String,
    pub project: String,
    pub obs_type: String,
    pub title: String,
    pub subtitle: Option<String>,
    pub narrative: Option<String>,
    pub facts: Vec<String>,
    pub concepts: Vec<String>,
    pub files_read: Vec<String>,
    pub files_modified: Vec<String>,
    pub prompt_number: i64,
    pub discovery_tokens: i64,
    pub content_hash: String,
    pub created_at: String,
    pub created_at_epoch: i64,
}

/// Session summary to store. `created_at_epoch` (ms) defaults to now.
#[derive(Debug, Clone, Default)]
pub struct NewSummary {
    pub memory_session_id: String,
    pub project: String,
    pub request: Option<String>,
    pub investigated: Option<String>,
    pub learned: Option<String>,
    pub completed: Option<String>,
    pub next_steps: Option<String>,
    pub notes: Option<String>,
    pub files_read: Vec<String>,
    pub files_edited: Vec<String>,
    pub prompt_number: i64,
    pub discovery_tokens: i64,
    pub created_at_epoch: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Summary {
    pub id: i64,
    pub memory_session_id: String,
    pub project: String,
    pub request: Option<String>,
    pub investigated: Option<String>,
    pub learned: Option<String>,
    pub completed: Option<String>,
    pub next_steps: Option<String>,
    pub notes: Option<String>,
    pub files_read: Vec<String>,
    pub files_edited: Vec<String>,
    pub prompt_number: i64,
    pub discovery_tokens: i64,
    pub created_at: String,
    pub created_at_epoch: i64,
}

#[derive(Debug, Clone, Default)]
pub struct NewUserPrompt {
    pub content_session_id: String,
    pub memory_session_id: String,
    pub project: String,
    pub prompt_number: i64,
    pub prompt_text: String,
    pub created_at_epoch: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserPrompt {
    pub id: i64,
    pub content_session_id: String,
    pub memory_session_id: String,
    pub project: String,
    pub prompt_number: i64,
    pub prompt_text: String,
    pub created_at: String,
    pub created_at_epoch: i64,
}

#[derive(Debug, Clone, Default)]
pub struct NewToolUse {
    pub tool_use_id: String,
    pub content_session_id: String,
    pub memory_session_id: String,
    pub project: String,
    pub tool_name: String,
    pub tool_input: String,
    pub tool_response: String,
    pub cwd: Option<String>,
    pub prompt_number: i64,
    pub observation_id: Option<i64>,
    pub created_at_epoch: Option<i64>,
}

/// `saengharness-{channel}-{sha1(normcase(project), ASCII-lowercased)[:12]}`: channel runs of non-alphanumerics become `-`, trimmed, empty = `unknown`.
pub fn memory_session_id(channel: &str, project: &str) -> String {
    let mut chan = String::new();
    for c in channel.chars() {
        if c.is_ascii_alphanumeric() {
            chan.push(c);
        } else if !chan.ends_with('-') {
            chan.push('-');
        }
    }
    let chan = chan.trim_matches('-');
    let chan = if chan.is_empty() { "unknown" } else { chan };
    let key = if cfg!(windows) {
        project.to_lowercase().replace('/', "\\")
    } else {
        project.to_string()
    };
    let digest = sha1_smol::Sha1::from(key.to_ascii_lowercase())
        .digest()
        .to_string();
    format!("saengharness-{chan}-{}", &digest[..12])
}

/// `\` to `/`, repeated `/` collapsed, trailing `/` dropped, leading `./` (repeated too) stripped;
/// `../` is kept.
pub fn normalize_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for c in path.chars().map(|c| if c == '\\' { '/' } else { c }) {
        if !(c == '/' && out.ends_with('/')) {
            out.push(c);
        }
    }
    let mut rest = out.trim_end_matches('/');
    while let Some(r) = rest.strip_prefix("./") {
        rest = r;
    }
    rest.to_string()
}

/// First `max` chars of `text`.
pub fn cap_chars(text: &str, max: usize) -> String {
    common::text::clip_chars(text, max).to_owned()
}

static REDACT_KEYED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// `[memory] redact_keyed_values`: also run `common::redact::scrub_keyed` in [`clean`]. Set once
/// by `Feed::open`; process-wide because `clean` has no settings handle.
pub fn set_redact_keyed(on: bool) {
    REDACT_KEYED.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// Privacy strip, trim, clip to 2 x `max`, redact, cap: the form every stored text takes. The
/// clip bounds the redaction scan; a secret straddling the clip is cut too, as the cap would.
pub fn clean(text: &str, max: usize) -> String {
    let stripped = strip_tags(text);
    let head = common::text::clip_chars(stripped.trim(), max.saturating_mul(2));
    let mut redacted = common::redact::global().redact(head);
    if REDACT_KEYED.load(std::sync::atomic::Ordering::Relaxed) {
        redacted = common::redact::scrub_keyed(&redacted).0;
    }
    cap_chars(&redacted, max)
}

pub(crate) fn clean_opt(text: Option<&str>, max: usize) -> Option<String> {
    text.map(|t| clean(t, max)).filter(|t| !t.is_empty())
}

pub(crate) fn clean_list(items: &[String]) -> Vec<String> {
    items
        .iter()
        .map(|t| clean(t, FIELD_MAX_CHARS))
        .filter(|t| !t.is_empty())
        .collect()
}

pub(crate) fn paths(items: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for p in items
        .iter()
        .map(|p| normalize_path(&clean(p, FIELD_MAX_CHARS)))
    {
        if !p.is_empty() && !out.contains(&p) {
            out.push(p);
        }
    }
    out
}

pub(crate) fn json(items: &[String]) -> String {
    serde_json::to_string(items).unwrap_or_else(|_| "[]".into())
}

pub(crate) fn list(text: String) -> Vec<String> {
    serde_json::from_str(&text)
        .map_err(|e| tracing::warn!(error = %e, reason = "stored list unparsable, treated as empty", "memory-store: list column invalid"))
        .unwrap_or_default()
}

pub(crate) fn now_ms() -> i64 {
    Utc::now().timestamp_millis()
}

pub(crate) fn iso(epoch_ms: i64) -> String {
    DateTime::from_timestamp_millis(epoch_ms)
        .unwrap_or_else(|| {
            tracing::warn!(
                epoch_ms,
                reason = "timestamp out of range, using epoch 0",
                "memory-store: bad timestamp"
            );
            Default::default()
        })
        .to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// Creates the session or returns the id of the one with this `content_session_id` /
/// `memory_session_id` (first prompt wins).
pub fn create_session(
    conn: &mut Connection,
    content_session_id: &str,
    memory_session_id: &str,
    project: &str,
    user_prompt: Option<&str>,
) -> rusqlite::Result<i64> {
    let id = common::store::write(conn, |tx| {
        create_session_in(
            tx,
            content_session_id,
            memory_session_id,
            project,
            user_prompt,
        )
    })?;
    tracing::info!(
        session = memory_session_id,
        project,
        id,
        "memory-store: session ready"
    );
    Ok(id)
}

/// [`create_session`] inside the caller's transaction (no log).
pub fn create_session_in(
    tx: &Connection,
    content_session_id: &str,
    memory_session_id: &str,
    project: &str,
    user_prompt: Option<&str>,
) -> rusqlite::Result<i64> {
    let prompt = clean_opt(user_prompt, PROMPT_MAX_CHARS);
    let epoch = now_ms();
    tx.execute(
            "INSERT OR IGNORE INTO sessions
                (content_session_id, memory_session_id, project, user_prompt, started_at, started_at_epoch)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![content_session_id, memory_session_id, project, prompt, iso(epoch), epoch],
        )?;
    tx.query_row(
        "SELECT id FROM sessions WHERE memory_session_id = ?1 OR content_session_id = ?2",
        params![memory_session_id, content_session_id],
        |r| r.get(0),
    )
}

pub fn get_session(
    conn: &Connection,
    memory_session_id: &str,
) -> rusqlite::Result<Option<Session>> {
    conn.query_row(
        "SELECT id, content_session_id, memory_session_id, project, user_prompt, status, started_at,
                started_at_epoch
         FROM sessions WHERE memory_session_id = ?1",
        [memory_session_id],
        |r| {
            Ok(Session {
                id: r.get(0)?,
                content_session_id: r.get(1)?,
                memory_session_id: r.get(2)?,
                project: r.get(3)?,
                user_prompt: r.get(4)?,
                status: r.get(5)?,
                started_at: r.get(6)?,
                started_at_epoch: r.get(7)?,
            })
        },
    )
    .optional()
}

/// `sha256(memory_session_id \0 title \0 narrative)` hex, first 16 chars.
pub(crate) fn content_hash(
    memory_session_id: &str,
    title: &str,
    narrative: Option<&str>,
) -> String {
    let digest = Sha256::digest(format!(
        "{memory_session_id}\0{title}\0{}",
        narrative.unwrap_or("")
    ));
    digest.iter().take(8).map(|b| format!("{b:02x}")).collect()
}

/// Stores a cleaned observation. `None` when the title is empty after cleaning (skipped);
/// a duplicate (same session + content hash) returns the existing id.
pub fn insert_observation(
    conn: &mut Connection,
    obs: &NewObservation,
) -> rusqlite::Result<Option<i64>> {
    let Some((id, fresh)) = common::store::write(conn, |tx| insert_observation_in(tx, obs))? else {
        return Ok(None);
    };
    log_observation(obs, id, fresh);
    Ok(Some(id))
}

/// Logs an [`insert_observation_in`] result once its transaction committed.
pub fn log_observation(obs: &NewObservation, id: i64, fresh: bool) {
    if fresh {
        tracing::info!(session = %obs.memory_session_id, project = %obs.project, id, kind = %obs.obs_type, "memory-store: observation stored");
    } else {
        tracing::info!(session = %obs.memory_session_id, id, "memory-store: observation duplicate, kept existing");
    }
}

/// [`insert_observation`] inside the caller's transaction: `(id, fresh)`, `None` = empty
/// title (skipped). Log with [`log_observation`] after commit.
pub fn insert_observation_in(
    tx: &Connection,
    obs: &NewObservation,
) -> rusqlite::Result<Option<(i64, bool)>> {
    insert_observation_keyed(tx, obs, true)
}

/// [`insert_observation_in`]; `keyed = false` stores a NULL `title_key` (a raw record, whose
/// title is a prompt line, never a merge candidate).
pub(crate) fn insert_observation_keyed(
    tx: &Connection,
    obs: &NewObservation,
    keyed: bool,
) -> rusqlite::Result<Option<(i64, bool)>> {
    let title = clean(&obs.title, FIELD_MAX_CHARS);
    if title.is_empty() {
        tracing::warn!(session = %obs.memory_session_id, "memory-store: observation skipped, empty title");
        return Ok(None);
    }
    let subtitle = clean_opt(obs.subtitle.as_deref(), FIELD_MAX_CHARS);
    let narrative = clean_opt(obs.narrative.as_deref(), FIELD_MAX_CHARS);
    let facts = clean_list(&obs.facts);
    let concepts = clean_list(&obs.concepts);
    let files_read = paths(&obs.files_read);
    let files_modified = paths(&obs.files_modified);
    let hash = content_hash(&obs.memory_session_id, &title, narrative.as_deref());
    let seg = search::observation_shadow(
        &title,
        subtitle.as_deref(),
        narrative.as_deref(),
        &facts,
        &concepts,
    );
    let epoch = obs.created_at_epoch.unwrap_or_else(now_ms);
    let key = if keyed {
        crate::dedup::title_key(&obs.project, &title)
    } else {
        None
    };
    let inserted: Option<i64> = tx
        .query_row(
            "INSERT INTO observations
                    (memory_session_id, project, type, title, subtitle, narrative, facts, concepts,
                     files_read, files_modified, prompt_number, discovery_tokens, content_hash, seg,
                     created_at, created_at_epoch, title_key)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)
                 ON CONFLICT (memory_session_id, content_hash) DO NOTHING
                 RETURNING id",
            params![
                obs.memory_session_id,
                obs.project,
                obs.obs_type,
                title,
                subtitle,
                narrative,
                json(&facts),
                json(&concepts),
                json(&files_read),
                json(&files_modified),
                obs.prompt_number,
                obs.discovery_tokens,
                hash,
                seg,
                iso(epoch),
                epoch,
                key
            ],
            |r| r.get(0),
        )
        .optional()?;
    let Some(id) = inserted else {
        let id = tx.query_row(
            "SELECT id FROM observations WHERE memory_session_id = ?1 AND content_hash = ?2",
            params![obs.memory_session_id, hash],
            |r| r.get(0),
        )?;
        // A replayed duplicate strengthens the row once per UTC day; occurrence_count stays.
        crate::dedup::reinforce_in(tx, id, now_ms() / 1000)?;
        return Ok(Some((id, false)));
    };
    let mut file = tx.prepare(
        "INSERT OR IGNORE INTO obs_files (observation_id, kind, path) VALUES (?1, ?2, ?3)",
    )?;
    for (kind, list) in [("read", &files_read), ("modified", &files_modified)] {
        for path in list {
            file.execute(params![id, kind, path])?;
        }
    }
    Ok(Some((id, true)))
}

/// Stores a cleaned session summary; returns its id.
pub fn insert_summary(conn: &mut Connection, s: &NewSummary) -> rusqlite::Result<i64> {
    let id = common::store::write(conn, |tx| insert_summary_in(tx, s))?;
    tracing::info!(session = %s.memory_session_id, project = %s.project, id, "memory-store: summary stored");
    Ok(id)
}

/// [`insert_summary`] inside the caller's transaction (no log).
pub fn insert_summary_in(tx: &Connection, s: &NewSummary) -> rusqlite::Result<i64> {
    let f = |t: &Option<String>| clean_opt(t.as_deref(), FIELD_MAX_CHARS);
    let fields = [
        f(&s.request),
        f(&s.investigated),
        f(&s.learned),
        f(&s.completed),
        f(&s.next_steps),
        f(&s.notes),
    ];
    let seg = search::summary_shadow(&fields);
    let epoch = s.created_at_epoch.unwrap_or_else(now_ms);
    let [request, investigated, learned, completed, next_steps, notes] = &fields;
    tx.query_row(
            "INSERT INTO summaries
                (memory_session_id, project, request, investigated, learned, completed, next_steps, notes,
                 files_read, files_edited, prompt_number, discovery_tokens, seg, created_at, created_at_epoch)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)
             RETURNING id",
            params![
                s.memory_session_id,
                s.project,
                request,
                investigated,
                learned,
                completed,
                next_steps,
                notes,
                json(&paths(&s.files_read)),
                json(&paths(&s.files_edited)),
                s.prompt_number,
                s.discovery_tokens,
                seg,
                iso(epoch),
                epoch
            ],
            |r| r.get(0),
        )
}

/// Stores a cleaned user prompt (capped at [`PROMPT_MAX_CHARS`]); returns its id.
pub fn insert_user_prompt(conn: &mut Connection, p: &NewUserPrompt) -> rusqlite::Result<i64> {
    let id = common::store::write(conn, |tx| insert_user_prompt_in(tx, p))?;
    tracing::debug!(session = %p.memory_session_id, id, "memory-store: prompt stored");
    Ok(id)
}

/// [`insert_user_prompt`] inside the caller's transaction (no log).
pub fn insert_user_prompt_in(tx: &Connection, p: &NewUserPrompt) -> rusqlite::Result<i64> {
    let text = clean(&p.prompt_text, PROMPT_MAX_CHARS);
    let epoch = p.created_at_epoch.unwrap_or_else(now_ms);
    tx.query_row(
            "INSERT INTO user_prompts
                (content_session_id, memory_session_id, project, prompt_number, prompt_text, created_at,
                 created_at_epoch)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7) RETURNING id",
            params![p.content_session_id, p.memory_session_id, p.project, p.prompt_number, text, iso(epoch), epoch],
            |r| r.get(0),
        )
}

/// Stores a tool call once per `tool_use_id` (a repeat returns the existing id); input and
/// response are cleaned and capped at [`FIELD_MAX_CHARS`].
pub fn insert_tool_use(conn: &mut Connection, t: &NewToolUse) -> rusqlite::Result<i64> {
    let id = common::store::write(conn, |tx| insert_tool_use_in(tx, t))?;
    tracing::debug!(session = %t.memory_session_id, tool = %t.tool_name, id, "memory-store: tool use stored");
    Ok(id)
}

/// [`insert_tool_use`] inside the caller's transaction (no log).
pub fn insert_tool_use_in(tx: &Connection, t: &NewToolUse) -> rusqlite::Result<i64> {
    let input = clean(&t.tool_input, FIELD_MAX_CHARS);
    let response = clean(&t.tool_response, FIELD_MAX_CHARS);
    let cwd = t.cwd.as_deref().map(normalize_path);
    let epoch = t.created_at_epoch.unwrap_or_else(now_ms);
    tx.execute(
        "INSERT OR IGNORE INTO tool_uses
                (tool_use_id, content_session_id, memory_session_id, project, tool_name, tool_input,
                 tool_response, cwd, prompt_number, observation_id, created_at, created_at_epoch)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
        params![
            t.tool_use_id,
            t.content_session_id,
            t.memory_session_id,
            t.project,
            t.tool_name,
            input,
            response,
            cwd,
            t.prompt_number,
            t.observation_id,
            iso(epoch),
            epoch
        ],
    )?;
    tx.query_row(
        "SELECT id FROM tool_uses WHERE tool_use_id = ?1",
        [&t.tool_use_id],
        |r| r.get(0),
    )
}

pub(crate) const OBS_COLS: &str = "id, memory_session_id, project, type, title, subtitle, narrative, facts, concepts, \
     files_read, files_modified, prompt_number, discovery_tokens, content_hash, created_at, created_at_epoch";

pub(crate) fn observation_row(r: &Row<'_>) -> rusqlite::Result<Observation> {
    Ok(Observation {
        id: r.get(0)?,
        memory_session_id: r.get(1)?,
        project: r.get(2)?,
        obs_type: r.get(3)?,
        title: r.get(4)?,
        subtitle: r.get(5)?,
        narrative: r.get(6)?,
        facts: list(r.get(7)?),
        concepts: list(r.get(8)?),
        files_read: list(r.get(9)?),
        files_modified: list(r.get(10)?),
        prompt_number: r.get(11)?,
        discovery_tokens: r.get(12)?,
        content_hash: r.get(13)?,
        created_at: r.get(14)?,
        created_at_epoch: r.get(15)?,
    })
}

pub(crate) const SUM_COLS: &str = "id, memory_session_id, project, request, investigated, learned, completed, next_steps, \
     notes, files_read, files_edited, prompt_number, discovery_tokens, created_at, created_at_epoch";

pub(crate) fn summary_row(r: &Row<'_>) -> rusqlite::Result<Summary> {
    Ok(Summary {
        id: r.get(0)?,
        memory_session_id: r.get(1)?,
        project: r.get(2)?,
        request: r.get(3)?,
        investigated: r.get(4)?,
        learned: r.get(5)?,
        completed: r.get(6)?,
        next_steps: r.get(7)?,
        notes: r.get(8)?,
        files_read: list(r.get(9)?),
        files_edited: list(r.get(10)?),
        prompt_number: r.get(11)?,
        discovery_tokens: r.get(12)?,
        created_at: r.get(13)?,
        created_at_epoch: r.get(14)?,
    })
}

pub(crate) const PROMPT_COLS: &str = "id, content_session_id, memory_session_id, project, prompt_number, prompt_text, created_at, created_at_epoch";

pub(crate) fn prompt_row(r: &Row<'_>) -> rusqlite::Result<UserPrompt> {
    Ok(UserPrompt {
        id: r.get(0)?,
        content_session_id: r.get(1)?,
        memory_session_id: r.get(2)?,
        project: r.get(3)?,
        prompt_number: r.get(4)?,
        prompt_text: r.get(5)?,
        created_at: r.get(6)?,
        created_at_epoch: r.get(7)?,
    })
}

/// Rows of `table` with these ids: `Relevance` keeps the input order, the date orders sort by
/// (`created_at_epoch`, id). Unknown ids are left out.
fn by_ids<T>(
    conn: &Connection,
    table: &str,
    cols: &str,
    ids: &[i64],
    order: Order,
    map: fn(&Row<'_>) -> rusqlite::Result<T>,
    key: fn(&T) -> (i64, i64),
) -> rusqlite::Result<Vec<T>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let ids_json = serde_json::to_string(ids).unwrap_or_else(|_| "[]".into());
    let mut rows: Vec<T> = conn
        .prepare(&format!(
            "SELECT {cols} FROM {table} WHERE id IN (SELECT value FROM json_each(?1))"
        ))?
        .query_map([ids_json], map)?
        .collect::<rusqlite::Result<_>>()?;
    match order {
        Order::Relevance => {
            let pos: HashMap<i64, usize> = ids.iter().enumerate().map(|(i, id)| (*id, i)).collect();
            rows.sort_by_key(|r| pos.get(&key(r).1).copied().unwrap_or(usize::MAX));
        }
        Order::DateAsc => rows.sort_by_key(key),
        Order::DateDesc => rows.sort_by_key(|r| std::cmp::Reverse(key(r))),
    }
    Ok(rows)
}

pub fn get_observations(
    conn: &Connection,
    ids: &[i64],
    order: Order,
) -> rusqlite::Result<Vec<Observation>> {
    by_ids(
        conn,
        "observations",
        OBS_COLS,
        ids,
        order,
        observation_row,
        |o| (o.created_at_epoch, o.id),
    )
}

pub fn get_summaries(
    conn: &Connection,
    ids: &[i64],
    order: Order,
) -> rusqlite::Result<Vec<Summary>> {
    by_ids(conn, "summaries", SUM_COLS, ids, order, summary_row, |s| {
        (s.created_at_epoch, s.id)
    })
}
