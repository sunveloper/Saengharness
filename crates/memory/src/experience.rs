//! Experience store (M4.6): one `experience` row per finished backend turn. Deterministic, no LLM: every field
//! comes from data the job pipeline already holds. [`trace`] = `traces/job_<id>.jsonl` files,
//! [`consolidate`] = decay / merge / prune. Doc: `docs/experience.md`.

pub mod consolidate;
pub mod trace;

use common::config::Settings;
use common::config::keys;
use rusqlite::{Connection, Row, params};
use serde_json::Value;

/// One migration step: the store plus the consolidation archive (write-ahead copy of every
/// merged or pruned row; never pruned itself).
pub const SCHEMA: &str = "CREATE TABLE experience (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    ts REAL NOT NULL,
    job_id TEXT NOT NULL,
    channel INTEGER NOT NULL,
    user INTEGER,
    backend TEXT NOT NULL,
    prompt TEXT NOT NULL,
    result TEXT NOT NULL,
    status TEXT NOT NULL,
    error_flags TEXT NOT NULL,
    tokens TEXT NOT NULL,
    active_skills TEXT,
    repo TEXT,
    is_new_thread INTEGER NOT NULL,
    followup_attempt INTEGER NOT NULL,
    repo_map_chars INTEGER NOT NULL,
    carryover_chars INTEGER NOT NULL,
    memory_chars INTEGER NOT NULL,
    source_type TEXT NOT NULL,
    verified INTEGER,
    confidence REAL NOT NULL,
    usable_for_instruction INTEGER NOT NULL,
    superseded_by TEXT,
    repeat_count INTEGER NOT NULL DEFAULT 1,
    strength REAL
);
CREATE INDEX experience_job ON experience (job_id);
CREATE TABLE experience_archive (
    archive_id INTEGER PRIMARY KEY,
    archived_at REAL NOT NULL,
    reason TEXT NOT NULL,
    id INTEGER NOT NULL,
    ts REAL NOT NULL,
    job_id TEXT NOT NULL,
    channel INTEGER NOT NULL,
    user INTEGER,
    backend TEXT NOT NULL,
    prompt TEXT NOT NULL,
    result TEXT NOT NULL,
    status TEXT NOT NULL,
    error_flags TEXT NOT NULL,
    tokens TEXT NOT NULL,
    active_skills TEXT,
    repo TEXT,
    is_new_thread INTEGER NOT NULL,
    followup_attempt INTEGER NOT NULL,
    repo_map_chars INTEGER NOT NULL,
    carryover_chars INTEGER NOT NULL,
    memory_chars INTEGER NOT NULL,
    source_type TEXT NOT NULL,
    verified INTEGER,
    confidence REAL NOT NULL,
    usable_for_instruction INTEGER NOT NULL,
    superseded_by TEXT,
    repeat_count INTEGER NOT NULL,
    strength REAL
);";

/// Every `experience` column after `id`, in schema order (shared by insert, load, archive).
pub(crate) const COLUMNS: &str = "ts, job_id, channel, user, backend, prompt, result, status, \
    error_flags, tokens, active_skills, repo, is_new_thread, followup_attempt, repo_map_chars, \
    carryover_chars, memory_chars, source_type, verified, confidence, usable_for_instruction, \
    superseded_by, repeat_count, strength";

/// Reserved channel of the learning loop's teacher runs.
pub const TEACHER_CHANNEL_ID: i64 = -999;

/// Twin of `bot::kill_job::ERROR_RESULT_PREFIXES` (memory cannot depend on bot).
const ERROR_RESULT_PREFIXES: [&str; 3] = ["❌", "⚠️", "⏱️"];
/// Marks a backend CLI that is not installed.
const NOT_INSTALLED_MARK: &str = "CLI ไม่เจอที่ path";
const TIMEOUT_MARK: &str = "ตอบช้าเกินไป";

/// Fixed per-row byte overhead in the size estimate (the JSONL keys count).
const ROW_OVERHEAD_BYTES: i64 = 400;

pub fn source_type_for(channel: i64) -> &'static str {
    if channel == TEACHER_CHANNEL_ID {
        "teacher_run"
    } else {
        "backend_result"
    }
}

/// `_confidence_for`: a fixed table, never a model's own claim.
pub fn confidence_for(source_type: &str, status: &str, verified: Option<bool>) -> f64 {
    match verified {
        Some(true) => 0.95,
        Some(false) => 0.2,
        None if source_type == "teacher_run" => 0.5,
        None if status == "error" => 0.3,
        None => 0.6,
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ErrorFlags {
    pub is_error: bool,
    pub not_installed: bool,
    pub timeout: bool,
    pub error_result_prefix: bool,
}

pub fn error_flags(status: &str, result: &str) -> ErrorFlags {
    ErrorFlags {
        is_error: status == "error",
        not_installed: result.contains(NOT_INSTALLED_MARK),
        timeout: result.contains(TIMEOUT_MARK),
        error_result_prefix: ERROR_RESULT_PREFIXES.iter().any(|p| result.starts_with(p)),
    }
}

impl ErrorFlags {
    fn to_json(self) -> String {
        serde_json::json!({
            "is_error": self.is_error,
            "not_installed": self.not_installed,
            "timeout": self.timeout,
            "error_result_prefix": self.error_result_prefix,
        })
        .to_string()
    }

    fn from_json(text: &str) -> ErrorFlags {
        let v: Value = serde_json::from_str(text).unwrap_or(Value::Null);
        let flag = |k: &str| v.get(k).and_then(Value::as_bool).unwrap_or(false);
        ErrorFlags {
            is_error: flag("is_error"),
            not_installed: flag("not_installed"),
            timeout: flag("timeout"),
            error_result_prefix: flag("error_result_prefix"),
        }
    }
}

/// Store cap: once the rows pass `max_bytes` (estimate), keep the newest rows that fit both
/// `max_bytes` and `max_entries`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub max_bytes: i64,
    pub max_entries: i64,
}

impl Default for Limits {
    fn default() -> Limits {
        Limits {
            max_bytes: keys::EXPERIENCE_MAX_BYTES.default,
            max_entries: keys::EXPERIENCE_MAX_ENTRIES.default,
        }
    }
}

impl Limits {
    /// `EXPERIENCE_MAX_BYTES`, `EXPERIENCE_MAX_ENTRIES`.
    pub fn from_settings(settings: &Settings) -> Limits {
        Limits {
            max_bytes: settings.int(keys::EXPERIENCE_MAX_BYTES, 1, i64::MAX),
            max_entries: settings.int(keys::EXPERIENCE_MAX_ENTRIES, 1, i64::MAX),
        }
    }
}

/// One finished turn, as the job pipeline knows it. The caller resolves `active_skills`
/// (thread's active skill) and `repo` (pending repo instruction, else the prompt's path).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Turn {
    pub job_id: String,
    pub channel: i64,
    pub user: Option<i64>,
    pub backend: String,
    pub prompt: String,
    pub result: String,
    /// `done` | `error`.
    pub status: String,
    /// JSON object; `Null` stores `{}`.
    pub tokens: Value,
    pub active_skills: Option<Vec<String>>,
    pub repo: Option<String>,
    pub is_new_thread: bool,
    pub followup_attempt: i64,
    pub repo_map_chars: i64,
    pub carryover_chars: i64,
    pub memory_chars: i64,
    /// `Some(true)` the bot watched the repo's tests pass, `Some(false)` fail, `None` unchecked.
    pub verified: Option<bool>,
}

/// One stored row.
#[derive(Debug, Clone, PartialEq)]
pub struct Record {
    pub id: i64,
    pub ts: f64,
    pub job_id: String,
    pub channel: i64,
    pub user: Option<i64>,
    pub backend: String,
    pub prompt: String,
    pub result: String,
    pub status: String,
    pub error_flags: ErrorFlags,
    pub tokens: Value,
    pub active_skills: Option<Vec<String>>,
    pub repo: Option<String>,
    pub is_new_thread: bool,
    pub followup_attempt: i64,
    pub repo_map_chars: i64,
    pub carryover_chars: i64,
    pub memory_chars: i64,
    pub source_type: String,
    pub verified: Option<bool>,
    pub confidence: f64,
    /// `false` when the verify gate failed it: never quoted back as a worked example.
    pub usable_for_instruction: bool,
    pub superseded_by: Option<String>,
    /// Turns merged into this one by consolidation, itself included.
    pub repeat_count: i64,
    /// Last strength consolidation computed; `None` until the first pass.
    pub strength: Option<f64>,
}

impl Record {
    pub(crate) fn from_row(row: &Row<'_>) -> rusqlite::Result<Record> {
        let flags: String = row.get("error_flags")?;
        let tokens: String = row.get("tokens")?;
        let skills: Option<String> = row.get("active_skills")?;
        Ok(Record {
            id: row.get("id")?,
            ts: row.get("ts")?,
            job_id: row.get("job_id")?,
            channel: row.get("channel")?,
            user: row.get("user")?,
            backend: row.get("backend")?,
            prompt: row.get("prompt")?,
            result: row.get("result")?,
            status: row.get("status")?,
            error_flags: ErrorFlags::from_json(&flags),
            tokens: serde_json::from_str(&tokens).unwrap_or_else(|_| serde_json::json!({})),
            active_skills: skills.and_then(|s| serde_json::from_str(&s).ok()),
            repo: row.get("repo")?,
            is_new_thread: row.get("is_new_thread")?,
            followup_attempt: row.get("followup_attempt")?,
            repo_map_chars: row.get("repo_map_chars")?,
            carryover_chars: row.get("carryover_chars")?,
            memory_chars: row.get("memory_chars")?,
            source_type: row.get("source_type")?,
            verified: row.get("verified")?,
            confidence: row.get("confidence")?,
            usable_for_instruction: row.get("usable_for_instruction")?,
            superseded_by: row.get("superseded_by")?,
            repeat_count: row.get("repeat_count")?,
            strength: row.get("strength")?,
        })
    }
}

/// `_record_experience`: insert one turn at `now` (epoch s), then apply [`Limits`]. Called for
/// every finished job, done AND error. Returns the row id; a failure is logged WARN and returned.
pub fn record_experience(
    conn: &mut Connection,
    turn: &Turn,
    now: f64,
    limits: &Limits,
) -> rusqlite::Result<i64> {
    let source_type = source_type_for(turn.channel);
    let confidence = confidence_for(source_type, &turn.status, turn.verified);
    let tokens = match &turn.tokens {
        Value::Null => "{}".to_owned(),
        other => other.to_string(),
    };
    let skills = turn
        .active_skills
        .as_ref()
        .map(|s| serde_json::to_string(s).unwrap_or_else(|_| "[]".to_owned()));
    let flags = error_flags(&turn.status, &turn.result).to_json();
    let sql = format!(
        "INSERT INTO experience ({COLUMNS}) VALUES \
         (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, \
          ?20, ?21, NULL, 1, NULL)"
    );
    let outcome = common::store::write(conn, |tx| {
        tx.execute(
            &sql,
            params![
                now,
                turn.job_id,
                turn.channel,
                turn.user,
                turn.backend,
                turn.prompt,
                turn.result,
                turn.status,
                flags,
                tokens,
                skills,
                turn.repo,
                turn.is_new_thread,
                turn.followup_attempt,
                turn.repo_map_chars,
                turn.carryover_chars,
                turn.memory_chars,
                source_type,
                turn.verified,
                confidence,
                turn.verified != Some(false),
            ],
        )?;
        let id = tx.last_insert_rowid();
        let trimmed = trim(tx, limits)?;
        Ok((id, trimmed))
    });
    match outcome {
        Ok((id, trimmed)) => {
            tracing::info!(
                job = %turn.job_id,
                channel = turn.channel,
                status = %turn.status,
                confidence,
                "experience: recorded"
            );
            if trimmed > 0 {
                tracing::info!(
                    count = trimmed,
                    keep = limits.max_entries,
                    max_bytes = limits.max_bytes,
                    "experience: store trimmed"
                );
            }
            Ok(id)
        }
        Err(e) => {
            tracing::warn!(job = %turn.job_id, error = %e, "experience: record failed");
            Err(e)
        }
    }
}

/// Byte size of one row in the size estimate (text columns + [`ROW_OVERHEAD_BYTES`]).
const ROW_BYTES_SQL: &str = "LENGTH(CAST(prompt AS BLOB)) + LENGTH(CAST(result AS BLOB))      + LENGTH(CAST(tokens AS BLOB)) + LENGTH(CAST(error_flags AS BLOB))      + COALESCE(LENGTH(CAST(active_skills AS BLOB)), 0)      + COALESCE(LENGTH(CAST(repo AS BLOB)), 0) + ?1";

/// `_maybe_trim_experience`, byte-exact: once the estimated size passes `max_bytes`, keep only
/// the newest rows (by id) whose running size stays within `max_bytes` and whose count stays
/// within `max_entries`; older rows go. Under the byte cap nothing is trimmed (row count alone
/// never trims). Returns the rows deleted.
fn trim(conn: &Connection, limits: &Limits) -> rusqlite::Result<usize> {
    let bytes: i64 = conn.query_row(
        &format!("SELECT COALESCE(SUM({ROW_BYTES_SQL}), 0) FROM experience"),
        [ROW_OVERHEAD_BYTES],
        |r| r.get(0),
    )?;
    if bytes <= limits.max_bytes {
        return Ok(0);
    }
    conn.execute(
        &format!(
            "DELETE FROM experience WHERE id IN (SELECT id FROM (SELECT id,              SUM({ROW_BYTES_SQL}) OVER (ORDER BY id DESC) AS run_bytes,              ROW_NUMBER() OVER (ORDER BY id DESC) AS rn FROM experience)              WHERE run_bytes > ?2 OR rn > ?3)"
        ),
        [ROW_OVERHEAD_BYTES, limits.max_bytes, limits.max_entries],
    )
}

/// `_load_experience`: every row, oldest (first inserted) first.
pub fn load_experience(conn: &Connection) -> rusqlite::Result<Vec<Record>> {
    let mut stmt = conn.prepare(&format!("SELECT id, {COLUMNS} FROM experience ORDER BY id"))?;
    let rows = stmt.query_map([], Record::from_row)?;
    rows.collect()
}
