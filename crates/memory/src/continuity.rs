//! Session registry, repo index and carry-over brief for new threads (M4.7).
//! The document store is the `registry_*` tables in [`SCHEMA`]. Doc: `docs/continuity.md`.
//!
//! Every write is best-effort: a broken store logs a WARN and never costs a turn.

use common::clock::secs_f64 as now;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::OnceLock;

use chrono::TimeZone;
use common::config::Settings;
use common::config::keys;
use common::repo_identity::{Git, RepoIdentity, Resolver};
use common::store;
use regex::Regex;
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde_json::Value;

/// The lead appends this to `memory::MIGRATIONS`; one step, never edited after release.
pub const SCHEMA: &str = "
CREATE TABLE registry_repos (
    repo_key       TEXT PRIMARY KEY,
    git_url        TEXT,
    repo_path      TEXT NOT NULL,
    repo_name      TEXT NOT NULL,
    default_branch TEXT,
    is_git         INTEGER NOT NULL,
    paths          TEXT NOT NULL DEFAULT '[]',
    channel_ids    TEXT NOT NULL DEFAULT '[]',
    session_count  INTEGER NOT NULL DEFAULT 0,
    last_seen      INTEGER NOT NULL,
    created_at     REAL NOT NULL,
    updated_at     REAL NOT NULL
);
CREATE TABLE registry_sessions (
    channel_id          INTEGER PRIMARY KEY,
    repo_key            TEXT NOT NULL,
    repo_path           TEXT,
    git_url             TEXT,
    backend             TEXT,
    model               TEXT,
    effort              TEXT,
    active_skills       TEXT,
    backend_session_ids TEXT NOT NULL DEFAULT '{}',
    last_turn_at        INTEGER NOT NULL,
    turn_count          INTEGER NOT NULL DEFAULT 0,
    error_count         INTEGER NOT NULL DEFAULT 0,
    status              TEXT NOT NULL,
    created_at          REAL NOT NULL,
    updated_at          REAL NOT NULL
);
CREATE INDEX registry_sessions_repo ON registry_sessions (repo_key, last_turn_at);
CREATE TABLE registry_turns (
    job_id                 TEXT PRIMARY KEY,
    channel_id             INTEGER NOT NULL,
    repo_key               TEXT NOT NULL,
    repo_path              TEXT,
    git_url                TEXT,
    backend                TEXT,
    status                 TEXT NOT NULL,
    ts                     INTEGER NOT NULL,
    user                   INTEGER,
    prompt                 TEXT NOT NULL,
    result                 TEXT NOT NULL,
    is_new_thread          INTEGER NOT NULL,
    followup_attempt       INTEGER NOT NULL,
    repo_map_chars         INTEGER NOT NULL,
    carryover_chars        INTEGER NOT NULL,
    memory_chars           INTEGER NOT NULL,
    active_skills          TEXT,
    tokens                 TEXT NOT NULL DEFAULT '{}',
    source_type            TEXT,
    verified               INTEGER,
    confidence             REAL,
    usable_for_instruction INTEGER NOT NULL,
    signature              TEXT NOT NULL,
    superseded_by          TEXT,
    created_at             REAL NOT NULL,
    updated_at             REAL NOT NULL
);
CREATE INDEX registry_turns_repo ON registry_turns (repo_key, ts);
";

/// Prompt and result are clipped to this many chars (+ `…`) before storage.
pub const TURN_TEXT_MAX: usize = 2000;
/// First line of every brief.
pub const HEADER: &str = "[Carry-over from previous sessions on this repo]";

const SIGNATURE_CHARS: usize = 200;
const TURN_PROMPT_CHARS: usize = 160;
const OPEN_WORK_ITEMS: usize = 10;
const OPEN_WORK_CHARS: usize = 120;
const UNFINISHED_JOBS_MAX: usize = 5;

/// One finished turn, as the job runner knows it (the experience record's fields).
#[derive(Debug, Clone, PartialEq)]
pub struct TurnEntry {
    pub job_id: String,
    pub channel_id: Option<u64>,
    /// The thread's repo folder; `None` = no repo (empty `repo_key`).
    pub repo: Option<String>,
    pub backend: Option<String>,
    /// Empty = `"error"`.
    pub status: String,
    /// Unix seconds; `None` or 0 = now.
    pub ts: Option<i64>,
    pub user: Option<u64>,
    pub prompt: String,
    pub result: String,
    pub is_new_thread: bool,
    pub followup_attempt: i64,
    pub repo_map_chars: i64,
    pub carryover_chars: i64,
    pub memory_chars: i64,
    pub active_skills: Option<Vec<String>>,
    /// `Null` is stored as `{}`.
    pub tokens: Value,
    pub source_type: Option<String>,
    pub verified: Option<bool>,
    pub confidence: Option<f64>,
    pub usable_for_instruction: bool,
}

impl Default for TurnEntry {
    fn default() -> Self {
        Self {
            job_id: String::new(),
            channel_id: None,
            repo: None,
            backend: None,
            status: String::new(),
            ts: None,
            user: None,
            prompt: String::new(),
            result: String::new(),
            is_new_thread: false,
            followup_attempt: 0,
            repo_map_chars: 0,
            carryover_chars: 0,
            memory_chars: 0,
            active_skills: None,
            tokens: Value::Null,
            source_type: None,
            verified: None,
            confidence: None,
            usable_for_instruction: true,
        }
    }
}

/// The thread's sticky state at the end of the turn; the bot reads it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ThreadState {
    pub model: Option<String>,
    pub effort: Option<String>,
    pub active_skills: Option<Vec<String>>,
    /// backend name to its CLI session id.
    pub backend_session_ids: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TurnRow {
    pub job_id: String,
    pub channel_id: u64,
    pub repo_key: String,
    pub repo_path: Option<String>,
    pub git_url: Option<String>,
    pub backend: Option<String>,
    pub status: String,
    pub ts: i64,
    pub user: Option<u64>,
    pub prompt: String,
    pub result: String,
    pub is_new_thread: bool,
    pub followup_attempt: i64,
    pub repo_map_chars: i64,
    pub carryover_chars: i64,
    pub memory_chars: i64,
    pub active_skills: Option<Vec<String>>,
    pub tokens: Value,
    pub source_type: Option<String>,
    pub verified: Option<bool>,
    pub confidence: Option<f64>,
    pub usable_for_instruction: bool,
    pub signature: String,
    pub superseded_by: Option<String>,
    pub created_at: f64,
    pub updated_at: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SessionRow {
    pub channel_id: u64,
    pub repo_key: String,
    pub repo_path: Option<String>,
    pub git_url: Option<String>,
    pub backend: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub active_skills: Option<Vec<String>>,
    pub backend_session_ids: BTreeMap<String, String>,
    pub last_turn_at: i64,
    pub turn_count: i64,
    pub error_count: i64,
    pub status: String,
    pub created_at: f64,
    pub updated_at: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RepoRow {
    pub repo_key: String,
    pub git_url: Option<String>,
    pub repo_path: String,
    pub repo_name: String,
    pub default_branch: Option<String>,
    pub is_git: bool,
    /// Every folder this repo was seen at (clones, worktrees).
    pub paths: Vec<String>,
    /// Distinct threads that worked here.
    pub channel_ids: Vec<u64>,
    pub session_count: i64,
    pub last_seen: i64,
    pub created_at: f64,
    pub updated_at: f64,
}

/// Snowflakes fit in i63; SQLite stores i64.
fn to_sql_id(id: u64) -> i64 {
    id as i64
}

fn from_sql_id(id: i64) -> u64 {
    id as u64
}

fn clip(text: &str) -> String {
    common::text::clip_with(text, TURN_TEXT_MAX, "…")
}

/// The key two turns are "the same task" under: lowercased, whitespace collapsed, 200 chars.
pub fn signature(prompt: &str) -> String {
    let collapsed = prompt
        .to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    collapsed.chars().take(SIGNATURE_CHARS).collect()
}

fn json_opt<T: serde::Serialize>(value: &Option<T>) -> Option<String> {
    value.as_ref().and_then(|v| serde_json::to_string(v).ok())
}

fn parse_json<T: serde::de::DeserializeOwned + Default>(raw: Option<String>) -> T {
    raw.and_then(|r| {
        serde_json::from_str(&r)
            .map_err(|e| tracing::warn!(error = %e, reason = "stored json unparsable, using default", "registry: json column invalid"))
            .ok()
    })
    // silent-ok: parse error logged in the closure above
    .unwrap_or_default()
}

/// Mirrors one finished turn into `registry_turns` and rolls up its `registry_sessions` row.
/// A success marks earlier same-task failures in the repo `superseded_by` this job. Ignores an
/// entry without a job id or channel; never fails (WARN on a store error).
pub fn record_turn<G: Git>(
    conn: &mut Connection,
    ids: &Resolver<G>,
    entry: &TurnEntry,
    state: &ThreadState,
) {
    let Some(channel_id) = entry.channel_id.filter(|_| !entry.job_id.is_empty()) else {
        return;
    };
    let identity = entry
        .repo
        .as_deref()
        .filter(|r| !r.is_empty())
        .map(|r| ids.resolve(r))
        // silent-ok: entry without a repo has an empty identity by design
        .unwrap_or_default();
    let repo_path = Some(identity.repo_path.clone())
        .filter(|p| !p.is_empty())
        .or_else(|| entry.repo.clone());
    let status = if entry.status.is_empty() {
        "error"
    } else {
        entry.status.as_str()
    };
    let ts = entry
        .ts
        .filter(|ts| *ts != 0)
        .unwrap_or_else(|| now() as i64);
    let sig = signature(&entry.prompt);
    let tokens = if entry.tokens.is_null() {
        "{}".to_owned()
    } else {
        entry.tokens.to_string()
    };
    let channel = to_sql_id(channel_id);
    let is_error = status == "error";

    let result = store::write(conn, |tx| {
        let at = now();
        tx.execute(
            "INSERT INTO registry_turns (job_id, channel_id, repo_key, repo_path, git_url, backend,
                status, ts, user, prompt, result, is_new_thread, followup_attempt, repo_map_chars,
                carryover_chars, memory_chars, active_skills, tokens, source_type, verified,
                confidence, usable_for_instruction, signature, superseded_by, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17,
                ?18, ?19, ?20, ?21, ?22, ?23, NULL, ?24, ?24)
             ON CONFLICT (job_id) DO UPDATE SET channel_id = excluded.channel_id,
                repo_key = excluded.repo_key, repo_path = excluded.repo_path,
                git_url = excluded.git_url, backend = excluded.backend, status = excluded.status,
                ts = excluded.ts, user = excluded.user, prompt = excluded.prompt,
                result = excluded.result, is_new_thread = excluded.is_new_thread,
                followup_attempt = excluded.followup_attempt,
                repo_map_chars = excluded.repo_map_chars,
                carryover_chars = excluded.carryover_chars, memory_chars = excluded.memory_chars,
                active_skills = excluded.active_skills, tokens = excluded.tokens,
                source_type = excluded.source_type, verified = excluded.verified,
                confidence = excluded.confidence,
                usable_for_instruction = excluded.usable_for_instruction,
                signature = excluded.signature, updated_at = excluded.updated_at",
            params![
                entry.job_id,
                channel,
                identity.repo_key,
                repo_path,
                identity.git_url,
                entry.backend,
                status,
                ts,
                entry.user.map(to_sql_id),
                clip(&entry.prompt),
                clip(&entry.result),
                entry.is_new_thread,
                entry.followup_attempt,
                entry.repo_map_chars,
                entry.carryover_chars,
                entry.memory_chars,
                json_opt(&entry.active_skills),
                tokens,
                entry.source_type,
                entry.verified,
                entry.confidence,
                entry.usable_for_instruction,
                sig,
                at,
            ],
        )?;
        if !is_error && !sig.is_empty() && !identity.repo_key.is_empty() {
            tx.execute(
                "UPDATE registry_turns SET superseded_by = ?1, updated_at = ?2
                 WHERE repo_key = ?3 AND status = 'error' AND superseded_by IS NULL
                   AND signature = ?4 AND ts < ?5",
                params![entry.job_id, at, identity.repo_key, sig, ts],
            )?;
        }
        tx.execute(
            "INSERT INTO registry_sessions (channel_id, repo_key, repo_path, git_url, backend,
                model, effort, active_skills, backend_session_ids, last_turn_at, turn_count,
                error_count, status, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 1, ?11, 'active', ?12, ?12)
             ON CONFLICT (channel_id) DO UPDATE SET repo_key = excluded.repo_key,
                repo_path = excluded.repo_path, git_url = excluded.git_url,
                backend = excluded.backend, model = excluded.model, effort = excluded.effort,
                active_skills = excluded.active_skills,
                backend_session_ids = excluded.backend_session_ids,
                last_turn_at = excluded.last_turn_at, turn_count = turn_count + 1,
                error_count = error_count + excluded.error_count, status = 'active',
                updated_at = excluded.updated_at",
            params![
                channel,
                identity.repo_key,
                repo_path,
                identity.git_url,
                entry.backend,
                state.model,
                state.effort,
                json_opt(&state.active_skills),
                serde_json::to_string(&state.backend_session_ids)
                    .unwrap_or_else(|_| "{}".to_owned()),
                ts,
                i64::from(is_error),
                at,
            ],
        )?;
        Ok(())
    });
    match result {
        Ok(()) => tracing::info!(
            job_id = %entry.job_id,
            channel_id,
            repo_key = %identity.repo_key,
            status,
            "registry: turn recorded"
        ),
        Err(error) => tracing::warn!(
            job_id = %entry.job_id,
            error = %error,
            "registry: turn not recorded"
        ),
    }
}

const TURN_COLUMNS: &str = "job_id, channel_id, repo_key, repo_path, git_url, backend, status, ts,
    user, prompt, result, is_new_thread, followup_attempt, repo_map_chars, carryover_chars,
    memory_chars, active_skills, tokens, source_type, verified, confidence,
    usable_for_instruction, signature, superseded_by, created_at, updated_at";

fn turn_row(row: &Row<'_>) -> rusqlite::Result<TurnRow> {
    Ok(TurnRow {
        job_id: row.get(0)?,
        channel_id: from_sql_id(row.get(1)?),
        repo_key: row.get(2)?,
        repo_path: row.get(3)?,
        git_url: row.get(4)?,
        backend: row.get(5)?,
        status: row.get(6)?,
        ts: row.get(7)?,
        user: row.get::<_, Option<i64>>(8)?.map(from_sql_id),
        prompt: row.get(9)?,
        result: row.get(10)?,
        is_new_thread: row.get(11)?,
        followup_attempt: row.get(12)?,
        repo_map_chars: row.get(13)?,
        carryover_chars: row.get(14)?,
        memory_chars: row.get(15)?,
        active_skills: row
            .get::<_, Option<String>>(16)?
            .and_then(|r| serde_json::from_str(&r).ok()),
        tokens: parse_json::<Value>(row.get(17)?),
        source_type: row.get(18)?,
        verified: row.get(19)?,
        confidence: row.get(20)?,
        usable_for_instruction: row.get(21)?,
        signature: row.get(22)?,
        superseded_by: row.get(23)?,
        created_at: row.get(24)?,
        updated_at: row.get(25)?,
    })
}

const SESSION_COLUMNS: &str = "channel_id, repo_key, repo_path, git_url, backend, model, effort,
    active_skills, backend_session_ids, last_turn_at, turn_count, error_count, status, created_at,
    updated_at";

fn session_row(row: &Row<'_>) -> rusqlite::Result<SessionRow> {
    Ok(SessionRow {
        channel_id: from_sql_id(row.get(0)?),
        repo_key: row.get(1)?,
        repo_path: row.get(2)?,
        git_url: row.get(3)?,
        backend: row.get(4)?,
        model: row.get(5)?,
        effort: row.get(6)?,
        active_skills: row
            .get::<_, Option<String>>(7)?
            .and_then(|r| serde_json::from_str(&r).ok()),
        backend_session_ids: parse_json(row.get(8)?),
        last_turn_at: row.get(9)?,
        turn_count: row.get(10)?,
        error_count: row.get(11)?,
        status: row.get(12)?,
        created_at: row.get(13)?,
        updated_at: row.get(14)?,
    })
}

const REPO_COLUMNS: &str = "repo_key, git_url, repo_path, repo_name, default_branch, is_git,
    paths, channel_ids, session_count, last_seen, created_at, updated_at";

fn repo_row(row: &Row<'_>) -> rusqlite::Result<RepoRow> {
    Ok(RepoRow {
        repo_key: row.get(0)?,
        git_url: row.get(1)?,
        repo_path: row.get(2)?,
        repo_name: row.get(3)?,
        default_branch: row.get(4)?,
        is_git: row.get(5)?,
        paths: parse_json(row.get(6)?),
        channel_ids: parse_json(row.get(7)?),
        session_count: row.get(8)?,
        last_seen: row.get(9)?,
        created_at: row.get(10)?,
        updated_at: row.get(11)?,
    })
}

/// A failed read logs a WARN and reads as "nothing".
fn read_or_empty<T: Default>(what: &str, key: &str, result: rusqlite::Result<T>) -> T {
    result.unwrap_or_else(|error| {
        tracing::warn!(query = what, key, error = %error, "registry: read failed");
        T::default()
    })
}

pub fn get_turn(conn: &Connection, job_id: &str) -> Option<TurnRow> {
    let sql = format!("SELECT {TURN_COLUMNS} FROM registry_turns WHERE job_id = ?1");
    let result = conn.query_row(&sql, [job_id], turn_row).optional();
    read_or_empty("turn", job_id, result)
}

pub fn get_session(conn: &Connection, channel_id: u64) -> Option<SessionRow> {
    let sql = format!("SELECT {SESSION_COLUMNS} FROM registry_sessions WHERE channel_id = ?1");
    let result = conn
        .query_row(&sql, [to_sql_id(channel_id)], session_row)
        .optional();
    read_or_empty("session", &channel_id.to_string(), result)
}

pub fn get_repo(conn: &Connection, repo_key: &str) -> Option<RepoRow> {
    let sql = format!("SELECT {REPO_COLUMNS} FROM registry_repos WHERE repo_key = ?1");
    let result = conn.query_row(&sql, [repo_key], repo_row).optional();
    read_or_empty("repo", repo_key, result)
}

fn limit_sql(limit: Option<usize>) -> i64 {
    limit.map_or(-1, |n| i64::try_from(n).unwrap_or(i64::MAX))
}

fn query_sessions(
    conn: &Connection,
    repo_key: &str,
    limit: Option<usize>,
) -> rusqlite::Result<Vec<SessionRow>> {
    let sql = format!(
        "SELECT {SESSION_COLUMNS} FROM registry_sessions WHERE repo_key = ?1
         ORDER BY last_turn_at DESC, updated_at DESC LIMIT ?2"
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(params![repo_key, limit_sql(limit)], session_row)?;
    rows.collect()
}

/// Every thread that worked on this repo, most recent turn first. Empty key: nothing.
pub fn sessions_for_repo(
    conn: &Connection,
    repo_key: &str,
    limit: Option<usize>,
) -> Vec<SessionRow> {
    if repo_key.is_empty() {
        return Vec::new();
    }
    read_or_empty("sessions", repo_key, query_sessions(conn, repo_key, limit))
}

/// Turns recorded against this repo, newest first; `exclude_channel` drops the caller's thread.
pub fn turns_for_repo(
    conn: &Connection,
    repo_key: &str,
    limit: Option<usize>,
    exclude_channel: Option<u64>,
) -> Vec<TurnRow> {
    if repo_key.is_empty() {
        return Vec::new();
    }
    let sql = format!(
        "SELECT {TURN_COLUMNS} FROM registry_turns
         WHERE repo_key = ?1 AND (?2 IS NULL OR channel_id != ?2)
         ORDER BY ts DESC, updated_at DESC LIMIT ?3"
    );
    let result = conn.prepare(&sql).and_then(|mut stmt| {
        let rows = stmt.query_map(
            params![repo_key, exclude_channel.map(to_sql_id), limit_sql(limit)],
            turn_row,
        )?;
        rows.collect()
    });
    read_or_empty("turns", repo_key, result)
}

/// Resolves a folder and upserts its `registry_repos` row (paths and channels distinct,
/// `session_count` = distinct channels). Returns the identity even when the write fails;
/// `None` only for a folder with no identity (empty path).
pub fn record_repo<G: Git>(
    conn: &mut Connection,
    ids: &Resolver<G>,
    repo_path: &str,
    channel_id: Option<u64>,
) -> Option<RepoIdentity> {
    let identity = ids.resolve(repo_path);
    if identity.repo_key.is_empty() {
        return None;
    }
    let result = store::write(conn, |tx| {
        let existing: Option<(Option<String>, Option<String>)> = tx
            .query_row(
                "SELECT paths, channel_ids FROM registry_repos WHERE repo_key = ?1",
                [&identity.repo_key],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        // silent-ok: no registry_repos row yet means a new repo with empty lists
        let (paths, channels) = existing.unwrap_or_default();
        let mut paths: Vec<String> = parse_json(paths);
        if !paths.contains(&identity.repo_path) {
            paths.push(identity.repo_path.clone());
        }
        let mut channels: Vec<u64> = parse_json(channels);
        if let Some(channel) = channel_id.filter(|c| !channels.contains(c)) {
            channels.push(channel);
        }
        let at = now();
        tx.execute(
            "INSERT INTO registry_repos (repo_key, git_url, repo_path, repo_name, default_branch,
                is_git, paths, channel_ids, session_count, last_seen, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?11)
             ON CONFLICT (repo_key) DO UPDATE SET git_url = excluded.git_url,
                repo_path = excluded.repo_path, repo_name = excluded.repo_name,
                default_branch = excluded.default_branch, is_git = excluded.is_git,
                paths = excluded.paths, channel_ids = excluded.channel_ids,
                session_count = excluded.session_count, last_seen = excluded.last_seen,
                updated_at = excluded.updated_at",
            params![
                identity.repo_key,
                identity.git_url,
                identity.repo_path,
                identity.repo_name,
                identity.default_branch,
                identity.is_git,
                serde_json::to_string(&paths).unwrap_or_else(|_| "[]".to_owned()),
                serde_json::to_string(&channels).unwrap_or_else(|_| "[]".to_owned()),
                i64::try_from(channels.len()).unwrap_or(i64::MAX),
                at as i64,
                at,
            ],
        )?;
        Ok(())
    });
    if let Err(error) = result {
        tracing::warn!(path = repo_path, error = %error, "registry: repo not recorded");
    }
    Some(identity)
}

/// A job another thread started and has not finished (the bot's `pending_jobs` marker plus that
/// thread's pending repo).
#[derive(Debug, Clone, PartialEq)]
pub struct PendingJob {
    /// The job's id: the owner can name it in a new thread (`job <id>`).
    pub job_id: String,
    pub channel_id: u64,
    pub repo_path: Option<String>,
    pub backend: String,
    pub prompt: String,
    pub started_at: f64,
}

/// Input of [`build_carryover`].
#[derive(Debug, Clone, Copy)]
pub struct BriefRequest<'a> {
    pub repo_key: &'a str,
    /// The folder whose open-work page (`TODO.md`, else `docs/todo.md`) feeds "Open work".
    pub repo_path: Option<&'a str>,
    /// The new thread; its own rows and jobs are excluded.
    pub current_channel_id: Option<u64>,
    pub max_chars: usize,
    /// The repo's `!clear carryover` watermark (unix seconds): older threads are not quoted.
    pub muted_at: Option<f64>,
    /// Unfinished jobs in the bot's order; filtered here by thread and repo.
    pub unfinished: &'a [PendingJob],
}

fn split_lines(text: &str) -> impl Iterator<Item = &str> {
    // Same boundaries as Python's `str.splitlines`.
    text.split([
        '\n', '\r', '\u{0b}', '\u{0c}', '\u{1c}', '\u{1d}', '\u{1e}', '\u{85}', '\u{2028}',
        '\u{2029}',
    ])
}

/// First non-blank line, whitespace collapsed, clipped to `limit` chars with `…`.
pub(crate) fn one_line(text: &str, limit: usize) -> String {
    for raw in split_lines(text) {
        let line = raw.split_whitespace().collect::<Vec<_>>().join(" ");
        if line.is_empty() {
            continue;
        }
        return common::text::clip_fit(&line, limit);
    }
    String::new()
}

fn setup_line(sessions: &[SessionRow]) -> String {
    for session in sessions {
        let mut bits = Vec::new();
        for (field, value) in [
            ("backend", &session.backend),
            ("model", &session.model),
            ("effort", &session.effort),
        ] {
            if let Some(value) = value.as_deref().filter(|v| !v.is_empty()) {
                bits.push(format!("{field}={value}"));
            }
        }
        if let Some(skills) = session.active_skills.as_ref().filter(|s| !s.is_empty()) {
            bits.push(format!("skills={}", skills.join(",")));
        }
        if !bits.is_empty() {
            return bits.join(" ");
        }
    }
    String::new()
}

/// Open-work pages of a repo, most specific first: the root `TODO.md`, else the docs page (a repo
/// whose root holds only `README.md`, `AGENTS.md` and `CLAUDE.md`).
const OPEN_WORK_PAGES: [&str; 2] = ["TODO.md", "docs/todo.md"];

fn open_work(repo_path: Option<&str>) -> Vec<String> {
    static UNTICKED: OnceLock<Regex> = OnceLock::new();
    let Some(repo_path) = repo_path.filter(|p| !p.is_empty()) else {
        return Vec::new();
    };
    let Some(bytes) = OPEN_WORK_PAGES
        .iter()
        .find_map(|page| std::fs::read(Path::new(repo_path).join(page)).ok())
    else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&bytes);
    let unticked =
        UNTICKED.get_or_init(|| Regex::new(r"^\s*[-*]\s*\[\s\]\s*(.+?)\s*$").expect("valid"));
    let mut items = Vec::new();
    for line in split_lines(&text) {
        if let Some(found) = unticked.captures(line) {
            items.push(one_line(&found[1], OPEN_WORK_CHARS));
        }
        if items.len() >= OPEN_WORK_ITEMS {
            break;
        }
    }
    items
}

fn local_date(unix: f64) -> String {
    chrono::Local
        .timestamp_opt(unix as i64, 0)
        .single()
        .map_or_else(
            || "1970-01-01".to_owned(),
            |t| t.format("%Y-%m-%d").to_string(),
        )
}

fn unfinished_jobs<G: Git>(ids: &Resolver<G>, request: &BriefRequest<'_>) -> Vec<String> {
    let mut lines = Vec::new();
    for job in request.unfinished {
        if Some(job.channel_id) == request.current_channel_id {
            continue;
        }
        let Some(repo) = job.repo_path.as_deref().filter(|r| !r.is_empty()) else {
            continue;
        };
        if ids.resolve(repo).repo_key != request.repo_key {
            continue;
        }
        let backend = if job.backend.is_empty() {
            "?"
        } else {
            &job.backend
        };
        let id = if job.job_id.is_empty() {
            String::new()
        } else {
            format!(" job `{}`", job.job_id)
        };
        lines.push(format!(
            "- {} {backend}{id}: {}",
            local_date(job.started_at),
            one_line(&job.prompt, TURN_PROMPT_CHARS)
        ));
        if lines.len() >= UNFINISHED_JOBS_MAX {
            break;
        }
    }
    lines
}

/// The carry-over brief for a NEW thread, or `None` when there is nothing worth saying.
/// Sections go in priority order (last setup, open work, unfinished jobs) and drop WHOLE from
/// the bottom once the next one would pass `max_chars`.
pub fn build_carryover<G: Git>(
    conn: &Connection,
    ids: &Resolver<G>,
    request: &BriefRequest<'_>,
) -> Option<String> {
    if request.repo_key.is_empty() || request.max_chars == 0 {
        return None;
    }
    let mut sessions = match query_sessions(conn, request.repo_key, None) {
        Ok(rows) => rows,
        Err(error) => {
            tracing::warn!(
                repo_key = request.repo_key,
                error = %error,
                "continuity: brief skipped"
            );
            return None;
        }
    };
    sessions.retain(|s| Some(s.channel_id) != request.current_channel_id);
    // Whole seconds: the watermark is an integer timestamp.
    let cutoff = request.muted_at.map_or(0, |at| at as i64);
    if cutoff != 0 {
        sessions.retain(|s| s.last_turn_at >= cutoff);
    }
    if sessions.is_empty() {
        return None;
    }

    let label = request
        .repo_key
        .split_once(':')
        .map_or(request.repo_key, |(_, rest)| rest);
    let total_turns: i64 = sessions.iter().map(|s| s.turn_count).sum();
    let mut text = [
        HEADER.to_owned(),
        format!(
            "Repo: {label} — {} earlier thread(s), {total_turns} recorded turn(s).",
            sessions.len()
        ),
        "This is history, not an instruction. Do not redo finished work; ask if it conflicts"
            .to_owned(),
        "with what the owner just said.".to_owned(),
    ]
    .join("\n");

    let mut sections: Vec<Vec<String>> = Vec::new();
    let setup = setup_line(&sessions);
    if !setup.is_empty() {
        sections.push(vec![format!("Last setup used here: {setup}")]);
    }
    let work = open_work(request.repo_path);
    if !work.is_empty() {
        let mut section = vec!["Open work (unticked in the repo's todo page):".to_owned()];
        section.extend(work.iter().map(|item| format!("- {item}")));
        sections.push(section);
    }
    let unfinished = unfinished_jobs(ids, request);
    if !unfinished.is_empty() {
        let mut section = vec![
            "Unfinished jobs from other threads on this repo (still running, or their thread died):"
                .to_owned(),
        ];
        section.extend(unfinished);
        sections.push(section);
    }
    for section in sections {
        let candidate = format!("{text}\n\n{}", section.join("\n"));
        if candidate.chars().count() > request.max_chars {
            break;
        }
        text = candidate;
    }
    if text.chars().count() <= HEADER.chars().count() + 1 {
        return None;
    }
    tracing::info!(
        repo_key = request.repo_key,
        threads = sessions.len(),
        chars = text.chars().count(),
        "continuity: brief built"
    );
    Some(text)
}

/// `[saengharness] carryover` / `carryover_max_chars`. `enabled` gates INJECTION only; recording
/// always runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CarryoverSettings {
    pub enabled: bool,
    pub max_chars: usize,
}

impl Default for CarryoverSettings {
    fn default() -> Self {
        Self {
            enabled: keys::SAENGHARNESS_CARRYOVER.default,
            max_chars: keys::SAENGHARNESS_CARRYOVER_MAX_CHARS.default as usize,
        }
    }
}

impl CarryoverSettings {
    pub fn from_settings(settings: &Settings) -> Self {
        Self {
            enabled: settings.bool(keys::SAENGHARNESS_CARRYOVER),
            max_chars: usize::try_from(settings.int(
                keys::SAENGHARNESS_CARRYOVER_MAX_CHARS,
                0,
                40_000,
            ))
            .unwrap_or(0),
        }
    }
}

/// Resolves the thread's repo and builds the brief; call for NEW threads only. `None` when
/// disabled, without a repo, or with nothing to say.
pub fn maybe_build_carryover<G: Git>(
    conn: &Connection,
    ids: &Resolver<G>,
    settings: CarryoverSettings,
    repo_path: Option<&str>,
    channel_id: u64,
    muted_at: Option<f64>,
    unfinished: &[PendingJob],
) -> Option<String> {
    let repo_path = repo_path.filter(|p| !p.is_empty())?;
    if !settings.enabled {
        return None;
    }
    let identity = ids.resolve(repo_path);
    let folder = if identity.repo_path.is_empty() {
        repo_path
    } else {
        identity.repo_path.as_str()
    };
    build_carryover(
        conn,
        ids,
        &BriefRequest {
            repo_key: &identity.repo_key,
            repo_path: Some(folder),
            current_channel_id: Some(channel_id),
            max_chars: settings.max_chars,
            muted_at,
            unfinished,
        },
    )
}
