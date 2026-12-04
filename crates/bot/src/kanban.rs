//! Kanban board store and the pure card picker (M8.2).
//! Doc: `docs/kanban.md`.
//!
//! Boards (one per normalized repo path), cards and the status event log live in SQLite
//! (`kanban_boards`, `kanban_cards`, `kanban_events`, plus `kanban_state` for the folder
//! picker's last path; the loop on/off switch is `card_job::LoopSwitch::KANBAN`). Field writes take a JSON object (what the REST
//! API receives) and every key is whitelisted and type-checked here, so the API and the runner
//! share one validator. [`pick_next`] is pure: no clock, no Discord. Every method is blocking.

use common::config::keys;
use common::store::Db;
use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};

use common::config::Settings;
use rusqlite::types::Value as Sql;
use rusqlite::{Connection, OptionalExtension, Row, params, params_from_iter};
use serde::Serialize;
use serde_json::{Map, Value};

use crate::card_job::LoopSwitch;

pub const STATUS_BACKLOG: &str = "Backlog";
pub const STATUS_TODO: &str = "To Do";
pub const STATUS_IN_PROGRESS: &str = "In Progress";
pub const STATUS_REVIEW: &str = "Review";
pub const STATUS_DONE: &str = "Done";
pub const STATUS_REWORK: &str = "Rework";
pub const STATUS_BLOCKED: &str = "Blocked";
pub const STATUSES: [&str; 7] = [
    STATUS_BACKLOG,
    STATUS_TODO,
    STATUS_IN_PROGRESS,
    STATUS_REVIEW,
    STATUS_DONE,
    STATUS_REWORK,
    STATUS_BLOCKED,
];
/// Stored as the index 0-3; 0 = Urgent.
pub const PRIORITIES: [&str; 4] = ["Urgent", "High", "Normal", "Low"];
pub const COMMIT_POLICIES: [&str; 4] = ["repo_rules", "none", "commit", "commit_push"];
pub const COMMIT_STATUSES: [&str; 3] = ["Uncommitted", "Committed", "Pushed"];
pub const MODES: [&str; 2] = ["do", "plan_first"];

/// Owner-editable board columns (PATCH `/boards/{id}`).
pub const BOARD_EDITABLE: [&str; 7] = [
    "name",
    "backend",
    "model",
    "effort",
    "default_priority",
    "default_commit_policy",
    "default_timeout_min",
];
/// Card columns the store accepts besides title/description/status.
pub const CARD_FIELDS: [&str; 17] = [
    "priority",
    "folder",
    "backend",
    "model",
    "effort",
    "branch",
    "commit_policy",
    "mode",
    "acceptance",
    "labels",
    "depends_on",
    "timeout_min",
    "start_at",
    "thread_id",
    "last_job_id",
    "commit_status",
    "note",
];
/// What the owner (the page's `CARD_KEYS`) may set; the rest is bot-owned.
pub const OWNER_CARD_KEYS: [&str; 15] = [
    "title",
    "description",
    "folder",
    "backend",
    "model",
    "effort",
    "priority",
    "branch",
    "commit_policy",
    "mode",
    "acceptance",
    "labels",
    "depends_on",
    "timeout_min",
    "start_at",
];

pub const STATE_FS_LAST_PATH: &str = "fs_last_path";

/// A step of [`crate::MIGRATIONS`].
pub const SCHEMA: &str = "CREATE TABLE kanban_boards (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    repo_path TEXT NOT NULL UNIQUE,
    name TEXT NOT NULL,
    backend TEXT,
    model TEXT,
    effort TEXT,
    default_priority INTEGER NOT NULL DEFAULT 2,
    default_commit_policy TEXT NOT NULL DEFAULT 'repo_rules',
    default_timeout_min INTEGER NOT NULL DEFAULT 120,
    created_at REAL NOT NULL,
    updated_at REAL NOT NULL
);
CREATE TABLE kanban_cards (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    board_id INTEGER NOT NULL,
    title TEXT NOT NULL,
    description TEXT NOT NULL,
    status TEXT NOT NULL,
    priority INTEGER NOT NULL,
    folder TEXT,
    backend TEXT,
    model TEXT,
    effort TEXT,
    branch TEXT,
    commit_policy TEXT NOT NULL,
    mode TEXT NOT NULL,
    acceptance TEXT,
    labels TEXT,
    depends_on INTEGER,
    timeout_min INTEGER,
    start_at REAL,
    status_since REAL NOT NULL,
    thread_id INTEGER,
    last_job_id TEXT,
    commit_status TEXT,
    note TEXT,
    created_at REAL NOT NULL,
    updated_at REAL NOT NULL
);
CREATE INDEX kanban_cards_board ON kanban_cards (board_id, status);
CREATE TABLE kanban_events (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    card_id INTEGER NOT NULL,
    at REAL NOT NULL,
    actor TEXT NOT NULL,
    from_status TEXT,
    to_status TEXT NOT NULL,
    note TEXT
);
CREATE INDEX kanban_events_card ON kanban_events (card_id);
CREATE TABLE kanban_state (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);";

#[derive(Debug, thiserror::Error)]
pub enum KanbanError {
    /// Bad input; the API answers 400 with this text.
    #[error("{0}")]
    Invalid(String),
    /// The API answers 404 `not found`.
    #[error("not found")]
    Missing,
    #[error("kanban store: {0}")]
    Db(String),
}

impl From<rusqlite::Error> for KanbanError {
    fn from(err: rusqlite::Error) -> Self {
        Self::Db(err.to_string())
    }
}

impl From<common::store::StoreError> for KanbanError {
    fn from(err: common::store::StoreError) -> Self {
        Self::Db(err.to_string())
    }
}

pub type Result<T> = std::result::Result<T, KanbanError>;

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Board {
    pub id: i64,
    pub repo_path: String,
    pub name: String,
    pub backend: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub default_priority: i64,
    pub default_commit_policy: String,
    pub default_timeout_min: i64,
    pub created_at: f64,
    pub updated_at: f64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Card {
    pub id: i64,
    pub board_id: i64,
    pub title: String,
    pub description: String,
    pub status: String,
    pub priority: i64,
    pub folder: Option<String>,
    pub backend: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub branch: Option<String>,
    pub commit_policy: String,
    pub mode: String,
    pub acceptance: Option<String>,
    pub labels: Option<String>,
    pub depends_on: Option<i64>,
    pub timeout_min: Option<i64>,
    pub start_at: Option<f64>,
    pub status_since: f64,
    pub thread_id: Option<i64>,
    pub last_job_id: Option<String>,
    pub commit_status: Option<String>,
    pub note: Option<String>,
    pub created_at: f64,
    pub updated_at: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Event {
    pub id: i64,
    pub card_id: i64,
    pub at: f64,
    pub actor: String,
    pub from_status: Option<String>,
    pub to_status: String,
    pub note: Option<String>,
}

/// `KANBAN_*` settings, read once at boot.
#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    pub enabled: bool,
    pub poll_s: u64,
    pub start_delay_s: f64,
    pub max_parallel: usize,
    pub timeout_min: i64,
    /// `SAENGHARNESS_API_SECRET`; empty = no secret check.
    pub api_secret: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            enabled: true,
            poll_s: 20,
            start_delay_s: 180.0,
            max_parallel: 1,
            timeout_min: 120,
            api_secret: String::new(),
        }
    }
}

impl Config {
    pub fn from_settings(settings: &Settings) -> Self {
        Self {
            enabled: settings.bool(keys::KANBAN_ENABLED),
            poll_s: settings.int(keys::KANBAN_POLL_S, 5, 3600) as u64,
            start_delay_s: settings.float(keys::KANBAN_START_DELAY_S, 0.0),
            max_parallel: settings.int(keys::KANBAN_MAX_PARALLEL, 1, 8) as usize,
            timeout_min: settings.int(keys::KANBAN_TIMEOUT_MIN, 1, 1440),
            api_secret: settings
                .str(keys::SAENGHARNESS_API_SECRET)
                .trim()
                .to_owned(),
        }
    }
}

/// Unix seconds as `f64` (the column type of every timestamp here).
pub use common::clock::secs_f64 as now;

/// Absolute, lexically normalized (`..` folded), lowercased on Windows
/// (`normcase(abspath(p))`). Board identity.
pub fn norm_repo(repo_path: &str) -> Result<String> {
    let text = required_text(repo_path, "repo_path")?;
    let absolute = std::path::absolute(Path::new(&text)).unwrap_or_else(|_| PathBuf::from(&text));
    let mut out = PathBuf::new();
    for part in absolute.components() {
        match part {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    let text = out.to_string_lossy().into_owned();
    Ok(if cfg!(windows) {
        text.to_lowercase()
    } else {
        text
    })
}

/// Earliest start: explicit `start_at`, else `status_since + start_delay_s`.
pub fn not_before(card: &Card, start_delay_s: f64) -> f64 {
    card.start_at.unwrap_or(card.status_since + start_delay_s)
}

fn waiting(card: &Card) -> bool {
    card.status == STATUS_TODO || card.status == STATUS_REWORK
}

/// Next To Do/Rework card to run: lowest priority int, then oldest. Skipped: board not in
/// `boards`, board already running a job, threshold in the future, `depends_on` not Done.
pub fn pick_next<'a>(
    cards: &'a [Card],
    boards: &HashSet<i64>,
    now: f64,
    start_delay_s: f64,
    running_board_ids: &HashSet<i64>,
    running_count: usize,
    max_parallel: usize,
) -> Option<&'a Card> {
    if running_count >= max_parallel {
        return None;
    }
    cards
        .iter()
        .filter(|card| waiting(card))
        .filter(|card| {
            boards.contains(&card.board_id) && !running_board_ids.contains(&card.board_id)
        })
        .filter(|card| not_before(card, start_delay_s) <= now)
        .filter(|card| match card.depends_on {
            None => true,
            Some(dep) => cards
                .iter()
                .any(|other| other.id == dep && other.status == STATUS_DONE),
        })
        .min_by(|a, b| {
            (a.priority, a.created_at)
                .partial_cmp(&(b.priority, b.created_at))
                .unwrap_or(std::cmp::Ordering::Equal)
        })
}

/// Waiting cards whose `depends_on` can never be met (no such card, or itself): the picker
/// skips them forever, so the runner notices them once.
pub fn bad_dependencies(cards: &[Card]) -> Vec<i64> {
    cards
        .iter()
        .filter(|card| waiting(card))
        .filter(|card| match card.depends_on {
            None => false,
            Some(dep) => dep == card.id || !cards.iter().any(|other| other.id == dep),
        })
        .map(|card| card.id)
        .collect()
}

/// `str.format` with named fields only: `{{`/`}}` are literal braces, `{key}` must be in
/// `values`, a lone brace is an error. One pass, so a value holding braces stays as is.
pub fn render(template: &str, values: &[(&str, &str)]) -> std::result::Result<String, String> {
    let mut out = String::with_capacity(template.len());
    let mut chars = template.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '{' if chars.peek() == Some(&'{') => {
                chars.next();
                out.push('{');
            }
            '}' if chars.peek() == Some(&'}') => {
                chars.next();
                out.push('}');
            }
            '}' => return Err("single '}' encountered in format string".into()),
            '{' => {
                let mut key = String::new();
                loop {
                    match chars.next() {
                        Some('}') => break,
                        Some(c) => key.push(c),
                        None => return Err("expected '}' before end of string".into()),
                    }
                }
                let value = values
                    .iter()
                    .find(|(name, _)| *name == key)
                    .ok_or_else(|| format!("unknown placeholder {{{key}}}"))?;
                out.push_str(value.1);
            }
            c => out.push(c),
        }
    }
    Ok(out)
}

/// Embedded prompt templates, keyed by [`template_slug`].
const TEMPLATES: [(&str, &str); 3] = [
    (
        "in_progress",
        include_str!("../../../assets/prompts/kanban/in_progress.md"),
    ),
    (
        "rework",
        include_str!("../../../assets/prompts/kanban/rework.md"),
    ),
    (
        "done",
        include_str!("../../../assets/prompts/kanban/done.md"),
    ),
];

/// `In Progress` -> `in_progress`.
pub fn template_slug(status: &str) -> String {
    status.to_lowercase().replace(' ', "_")
}

/// Where PUT `/prompts/{status}` writes and where an override is read from.
pub fn template_override(data_dir: &Path, status: &str) -> PathBuf {
    data_dir
        .join("prompts")
        .join("kanban")
        .join(format!("{}.md", template_slug(status)))
}

/// The override under `data_dir`, else the embedded copy, else `None` (no prompt for that
/// status). An unreadable override logs WARN and falls back to the embedded copy.
pub fn template(data_dir: &Path, status: &str) -> Option<String> {
    let path = template_override(data_dir, status);
    match std::fs::read_to_string(&path) {
        Ok(text) => return Some(text),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => tracing::warn!(
            path = %path.display(),
            error = %err,
            outcome = "embedded copy",
            "kanban: template override unreadable"
        ),
    }
    let slug = template_slug(status);
    TEMPLATES
        .iter()
        .find(|(name, _)| *name == slug)
        .map(|(_, text)| (*text).to_owned())
}

fn required_text(value: &str, name: &str) -> Result<String> {
    let text = value.trim();
    if text.is_empty() {
        return Err(KanbanError::Invalid(format!("{name} must be non-empty")));
    }
    Ok(text.to_owned())
}

fn one_of(key: &str, value: &Value, allowed: &[&str], nullable: bool) -> Result<Sql> {
    if nullable && value.is_null() {
        return Ok(Sql::Null);
    }
    match value.as_str() {
        Some(text) if allowed.contains(&text) => Ok(Sql::Text(text.to_owned())),
        _ => Err(KanbanError::Invalid(format!(
            "{key} must be one of [{}], got {value}",
            allowed
                .iter()
                .map(|a| format!("'{a}'"))
                .collect::<Vec<_>>()
                .join(", ")
        ))),
    }
}

/// One column value, validated by key. `key` is already whitelisted by the caller.
fn check(key: &str, value: &Value) -> Result<Sql> {
    let bad = |what: &str| KanbanError::Invalid(format!("{key} must be {what}, got {value}"));
    match key {
        "priority" | "default_priority" => match value.as_i64() {
            Some(n) if (0..PRIORITIES.len() as i64).contains(&n) => Ok(Sql::Integer(n)),
            _ => Err(KanbanError::Invalid(format!(
                "{key} must be 0-3, got {value}"
            ))),
        },
        "commit_policy" | "default_commit_policy" => one_of(key, value, &COMMIT_POLICIES, false),
        "commit_status" => one_of(key, value, &COMMIT_STATUSES, true),
        "mode" => one_of(key, value, &MODES, false),
        "status" => one_of(key, value, &STATUSES, false),
        "title" | "description" | "name" => match value.as_str() {
            Some(text) => required_text(text, key).map(Sql::Text),
            None => Err(KanbanError::Invalid(format!("{key} must be non-empty"))),
        },
        "timeout_min" | "default_timeout_min" => match value {
            Value::Null if key == "timeout_min" => Ok(Sql::Null),
            _ => match value.as_i64() {
                Some(n) if n >= 1 => Ok(Sql::Integer(n)),
                _ => Err(bad("an integer >= 1")),
            },
        },
        "depends_on" | "thread_id" => match value {
            Value::Null => Ok(Sql::Null),
            _ => value
                .as_i64()
                .map(Sql::Integer)
                .ok_or_else(|| bad("an integer")),
        },
        "start_at" => match value {
            Value::Null => Ok(Sql::Null),
            _ => value
                .as_f64()
                .filter(|n| n.is_finite())
                .map(Sql::Real)
                .ok_or_else(|| bad("a number")),
        },
        _ => match value {
            Value::Null => Ok(Sql::Null),
            Value::String(text) if text.trim().is_empty() => Ok(Sql::Null),
            Value::String(text) => Ok(Sql::Text(text.clone())),
            _ => Err(bad("a string")),
        },
    }
}

fn unknown_keys<'a>(fields: &'a Map<String, Value>, allowed: &[&str]) -> Vec<&'a str> {
    let mut unknown: Vec<&str> = fields
        .keys()
        .map(String::as_str)
        .filter(|key| !allowed.contains(key))
        .collect();
    unknown.sort_unstable();
    unknown
}

fn reject_unknown(what: &str, unknown: &[&str]) -> Result<()> {
    if unknown.is_empty() {
        return Ok(());
    }
    let listed = unknown
        .iter()
        .map(|k| format!("'{k}'"))
        .collect::<Vec<_>>()
        .join(", ");
    Err(KanbanError::Invalid(format!("{what}: [{listed}]")))
}

fn checked(fields: &Map<String, Value>) -> Result<Vec<(String, Sql)>> {
    fields
        .iter()
        .map(|(key, value)| Ok((key.clone(), check(key, value)?)))
        .collect()
}

fn board_row(row: &Row<'_>) -> rusqlite::Result<Board> {
    Ok(Board {
        id: row.get("id")?,
        repo_path: row.get("repo_path")?,
        name: row.get("name")?,
        backend: row.get("backend")?,
        model: row.get("model")?,
        effort: row.get("effort")?,
        default_priority: row.get("default_priority")?,
        default_commit_policy: row.get("default_commit_policy")?,
        default_timeout_min: row.get("default_timeout_min")?,
        created_at: row.get("created_at")?,
        updated_at: row.get("updated_at")?,
    })
}

fn card_row(row: &Row<'_>) -> rusqlite::Result<Card> {
    Ok(Card {
        id: row.get("id")?,
        board_id: row.get("board_id")?,
        title: row.get("title")?,
        description: row.get("description")?,
        status: row.get("status")?,
        priority: row.get("priority")?,
        folder: row.get("folder")?,
        backend: row.get("backend")?,
        model: row.get("model")?,
        effort: row.get("effort")?,
        branch: row.get("branch")?,
        commit_policy: row.get("commit_policy")?,
        mode: row.get("mode")?,
        acceptance: row.get("acceptance")?,
        labels: row.get("labels")?,
        depends_on: row.get("depends_on")?,
        timeout_min: row.get("timeout_min")?,
        start_at: row.get("start_at")?,
        status_since: row.get("status_since")?,
        thread_id: row.get("thread_id")?,
        last_job_id: row.get("last_job_id")?,
        commit_status: row.get("commit_status")?,
        note: row.get("note")?,
        created_at: row.get("created_at")?,
        updated_at: row.get("updated_at")?,
    })
}

fn insert(conn: &Connection, table: &str, values: &[(String, Sql)]) -> rusqlite::Result<i64> {
    let names = values
        .iter()
        .map(|(k, _)| k.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    let marks = vec!["?"; values.len()].join(", ");
    conn.execute(
        &format!("INSERT INTO {table} ({names}) VALUES ({marks})"),
        params_from_iter(values.iter().map(|(_, v)| v)),
    )?;
    Ok(conn.last_insert_rowid())
}

/// Callers pass whitelisted column names only; values are bound.
fn update(
    conn: &Connection,
    table: &str,
    id: i64,
    values: &[(String, Sql)],
) -> rusqlite::Result<()> {
    let sets = values
        .iter()
        .map(|(k, _)| format!("{k} = ?"))
        .collect::<Vec<_>>()
        .join(", ");
    let mut bound: Vec<Sql> = values.iter().map(|(_, v)| v.clone()).collect();
    bound.push(Sql::Integer(id));
    conn.execute(
        &format!("UPDATE {table} SET {sets} WHERE id = ?"),
        params_from_iter(bound.iter()),
    )?;
    Ok(())
}

pub struct Kanban {
    db: Db,
}

impl Kanban {
    pub fn new(conn: Connection) -> Self {
        Self { db: Db::new(conn) }
    }

    pub fn open(db: &Path) -> std::result::Result<Self, common::store::StoreError> {
        Ok(Self::new(common::store::open(db, &[crate::MIGRATIONS])?))
    }

    // ── Boards ──

    /// One board per normalized repo path; an existing board is returned as is.
    pub fn create_board(
        &self,
        repo_path: &str,
        name: &str,
        defaults: &Map<String, Value>,
    ) -> Result<Board> {
        let path = norm_repo(repo_path)?;
        reject_unknown(
            "create_board got unknown defaults",
            &unknown_keys(defaults, &BOARD_EDITABLE[1..]),
        )?;
        let mut values = checked(defaults)?;
        if let Some(existing) = self.board_for_repo(&path)? {
            return Ok(existing);
        }
        let now = now();
        values.push(("repo_path".into(), Sql::Text(path)));
        values.push(("name".into(), Sql::Text(required_text(name, "name")?)));
        values.push(("created_at".into(), Sql::Real(now)));
        values.push(("updated_at".into(), Sql::Real(now)));
        let id = insert(&self.db.conn(), "kanban_boards", &values)?;
        tracing::info!(board = id, "kanban: board created");
        self.get_board(id)?.ok_or(KanbanError::Missing)
    }

    pub fn get_board(&self, id: i64) -> Result<Option<Board>> {
        Ok(self
            .db
            .conn()
            .query_row("SELECT * FROM kanban_boards WHERE id = ?", [id], board_row)
            .optional()?)
    }

    pub fn board_for_repo(&self, repo_path: &str) -> Result<Option<Board>> {
        let path = norm_repo(repo_path)?;
        Ok(self
            .db
            .conn()
            .query_row(
                "SELECT * FROM kanban_boards WHERE repo_path = ?",
                [path],
                board_row,
            )
            .optional()?)
    }

    pub fn list_boards(&self) -> Result<Vec<Board>> {
        let conn = self.db.conn();
        let mut stmt = conn.prepare("SELECT * FROM kanban_boards ORDER BY id")?;
        let rows = stmt.query_map([], board_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn update_board(&self, id: i64, columns: &Map<String, Value>) -> Result<Board> {
        reject_unknown(
            "update_board got unknown columns",
            &unknown_keys(columns, &BOARD_EDITABLE),
        )?;
        let mut values = checked(columns)?;
        if self.get_board(id)?.is_none() {
            return Err(KanbanError::Invalid(format!("unknown board_id {id}")));
        }
        values.push(("updated_at".into(), Sql::Real(now())));
        update(&self.db.conn(), "kanban_boards", id, &values)?;
        self.get_board(id)?.ok_or(KanbanError::Missing)
    }

    // ── Cards ──

    /// The card inherits backend/model/effort/priority/commit_policy/timeout_min from the
    /// board unless `fields` sets them.
    pub fn create_card(
        &self,
        board_id: i64,
        title: &str,
        description: &str,
        fields: &Map<String, Value>,
    ) -> Result<Card> {
        let board = self
            .get_board(board_id)?
            .ok_or_else(|| KanbanError::Invalid(format!("unknown board_id {board_id}")))?;
        let mut allowed = CARD_FIELDS.to_vec();
        allowed.push("status");
        reject_unknown(
            "create_card got unknown fields",
            &unknown_keys(fields, &allowed),
        )?;
        let now = now();
        let text = |v: &Option<String>| v.clone().map_or(Sql::Null, Sql::Text);
        let mut values: Vec<(String, Sql)> = vec![
            ("board_id".into(), Sql::Integer(board_id)),
            ("title".into(), Sql::Text(required_text(title, "title")?)),
            (
                "description".into(),
                Sql::Text(required_text(description, "description")?),
            ),
            ("status".into(), Sql::Text(STATUS_TODO.into())),
            ("priority".into(), Sql::Integer(board.default_priority)),
            ("backend".into(), text(&board.backend)),
            ("model".into(), text(&board.model)),
            ("effort".into(), text(&board.effort)),
            (
                "commit_policy".into(),
                Sql::Text(board.default_commit_policy.clone()),
            ),
            (
                "timeout_min".into(),
                Sql::Integer(board.default_timeout_min),
            ),
            ("mode".into(), Sql::Text("do".into())),
        ];
        for (key, value) in checked(fields)? {
            match values.iter_mut().find(|(k, _)| *k == key) {
                Some(slot) => slot.1 = value,
                None => values.push((key, value)),
            }
        }
        values.push(("status_since".into(), Sql::Real(now)));
        values.push(("created_at".into(), Sql::Real(now)));
        values.push(("updated_at".into(), Sql::Real(now)));
        let id = insert(&self.db.conn(), "kanban_cards", &values)?;
        tracing::info!(card = id, board = board_id, "kanban: card created");
        self.get_card(id)?.ok_or(KanbanError::Missing)
    }

    pub fn get_card(&self, id: i64) -> Result<Option<Card>> {
        Ok(self
            .db
            .conn()
            .query_row("SELECT * FROM kanban_cards WHERE id = ?", [id], card_row)
            .optional()?)
    }

    pub fn list_cards(&self, board_id: Option<i64>, status: Option<&str>) -> Result<Vec<Card>> {
        let mut clauses = Vec::new();
        let mut bound = Vec::new();
        if let Some(board_id) = board_id {
            clauses.push("board_id = ?");
            bound.push(Sql::Integer(board_id));
        }
        if let Some(status) = status {
            bound.push(check("status", &Value::String(status.to_owned()))?);
            clauses.push("status = ?");
        }
        let filter = if clauses.is_empty() {
            String::new()
        } else {
            format!(" WHERE {}", clauses.join(" AND "))
        };
        let conn = self.db.conn();
        let mut stmt = conn.prepare(&format!(
            "SELECT * FROM kanban_cards{filter} ORDER BY priority, created_at, id"
        ))?;
        let rows = stmt.query_map(params_from_iter(bound.iter()), card_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn update_card(&self, id: i64, columns: &Map<String, Value>) -> Result<Card> {
        if columns.contains_key("status") {
            return Err(KanbanError::Invalid(
                "status changes only via set_status".into(),
            ));
        }
        let mut allowed = CARD_FIELDS.to_vec();
        allowed.extend(["title", "description"]);
        reject_unknown(
            "update_card got unknown columns",
            &unknown_keys(columns, &allowed),
        )?;
        let mut values = checked(columns)?;
        if self.get_card(id)?.is_none() {
            return Err(KanbanError::Invalid(format!("unknown card_id {id}")));
        }
        values.push(("updated_at".into(), Sql::Real(now())));
        update(&self.db.conn(), "kanban_cards", id, &values)?;
        self.get_card(id)?.ok_or(KanbanError::Missing)
    }

    /// Removes the card and its events; false when it did not exist.
    pub fn delete_card(&self, id: i64) -> Result<bool> {
        let mut conn = self.db.conn();
        let removed = common::store::write(&mut conn, |tx| {
            tx.execute("DELETE FROM kanban_events WHERE card_id = ?", [id])?;
            tx.execute("DELETE FROM kanban_cards WHERE id = ?", [id])
        })?;
        Ok(removed > 0)
    }

    /// Moves the card, resets `status_since`, appends one event. `note` replaces the card note
    /// only when given. In Progress belongs to the bot: actor `owner` may not enter or leave it.
    pub fn set_status(
        &self,
        id: i64,
        status: &str,
        actor: &str,
        note: Option<&str>,
        at: f64,
    ) -> Result<Card> {
        check("status", &Value::String(status.to_owned()))?;
        let mut conn = self.db.conn();
        let outcome = common::store::write(&mut conn, |tx| {
            let from: Option<String> = tx
                .query_row("SELECT status FROM kanban_cards WHERE id = ?", [id], |r| {
                    r.get(0)
                })
                .optional()?;
            let Some(from) = from else {
                return Ok(Err(KanbanError::Invalid(format!("unknown card_id {id}"))));
            };
            if actor == "owner" && (status == STATUS_IN_PROGRESS || from == STATUS_IN_PROGRESS) {
                return Ok(Err(KanbanError::Invalid(
                    "In Progress is bot-only: the owner cannot move a card into or out of it"
                        .into(),
                )));
            }
            tx.execute(
                "UPDATE kanban_cards SET status = ?1, status_since = ?2, updated_at = ?2, \
                 note = COALESCE(?3, note) WHERE id = ?4",
                params![status, at, note, id],
            )?;
            tx.execute(
                "INSERT INTO kanban_events (card_id, at, actor, from_status, to_status, note) \
                 VALUES (?, ?, ?, ?, ?, ?)",
                params![id, at, actor, from, status, note],
            )?;
            Ok(Ok(from))
        })?;
        drop(conn);
        let from = outcome?;
        tracing::info!(card = id, from = %from, to = status, actor, "kanban: status changed");
        self.get_card(id)?.ok_or(KanbanError::Missing)
    }

    pub fn list_events(&self, card_id: i64) -> Result<Vec<Event>> {
        let conn = self.db.conn();
        let mut stmt = conn.prepare("SELECT * FROM kanban_events WHERE card_id = ? ORDER BY id")?;
        let rows = stmt.query_map([card_id], |row| {
            Ok(Event {
                id: row.get("id")?,
                card_id: row.get("card_id")?,
                at: row.get("at")?,
                actor: row.get("actor")?,
                from_status: row.get("from_status")?,
                to_status: row.get("to_status")?,
                note: row.get("note")?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    // ── State ──

    pub fn state_get(&self, key: &str) -> Result<Option<String>> {
        Ok(self
            .db
            .conn()
            .query_row("SELECT value FROM kanban_state WHERE key = ?", [key], |r| {
                r.get(0)
            })
            .optional()?)
    }

    pub fn state_set(&self, key: &str, value: &str) -> Result<()> {
        self.db.conn().execute(
            "INSERT INTO kanban_state (key, value) VALUES (?1, ?2) \
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            [key, value],
        )?;
        Ok(())
    }

    /// Sets the loop switch (`!kanban on|off`, [`LoopSwitch::KANBAN`]).
    pub fn set_loop_enabled(&self, on: bool) -> Result<()> {
        Ok(LoopSwitch::KANBAN.set(&self.db.conn(), on)?)
    }

    /// The loop switch (`!kanban on|off`); on unless turned off.
    pub fn loop_enabled(&self) -> bool {
        match LoopSwitch::KANBAN.get(&self.db.conn()) {
            Ok(value) => value != Some(false),
            Err(err) => {
                tracing::warn!(error = %err, "kanban: loop switch unreadable, treating as on");
                true
            }
        }
    }
}
