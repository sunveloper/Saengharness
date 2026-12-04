//! AI Lounge (`/api/lounge`: agents on this machine post one-line notes; agy's prompt opens
//! with the recent ones) and scheduled tasks (`/api/tasks`: a prompt run in a thread every N
//! seconds, fired by [`crate::scheduler`]). Both on the memory API socket. docs/lounge.md.

use common::store::Db;
use std::path::Path;
use std::sync::Arc;

use axum::Router;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path as UrlPath, Request, State};
use axum::http::StatusCode;
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use serde_json::{Map, Value, json};

pub const SCHEMA: &str = "CREATE TABLE lounge_entries (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    ts REAL NOT NULL,
    agent TEXT NOT NULL,
    msg TEXT NOT NULL,
    channel_id INTEGER
);
CREATE TABLE scheduled_tasks (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    channel_id INTEGER NOT NULL,
    prompt TEXT NOT NULL,
    interval_seconds INTEGER NOT NULL,
    next_run_at REAL NOT NULL,
    created_at REAL NOT NULL
);";

/// Rows kept in `lounge_entries` .
pub const MAX_ENTRIES: usize = 50;
/// Shortest task interval .
pub const TASK_MIN_INTERVAL_SECONDS: i64 = 60;
const DEFAULT_AGENT: &str = "agy";

/// One scheduled task. `active` is always 1: a closed task is deleted (retention rule).
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Task {
    pub id: i64,
    pub channel_id: i64,
    pub prompt: String,
    pub interval_seconds: i64,
    pub next_run_at: f64,
    pub created_at: f64,
    pub active: i64,
    /// A one-shot wakeup (harness `schedule_wakeup`): deleted after it fires, never rescheduled.
    #[serde(skip)]
    pub once: bool,
    /// [`WAKE_ASKED`] .. [`WAKE_EXPIRED`]; a repeating task is always [`WAKE_ARMED`].
    #[serde(skip)]
    pub state: i64,
}

/// Wakeup states (owner 2026-11-09, docs/lounge.md#wakeups): a `schedule_wakeup` row waits for
/// the owner's ✅ ([`WAKE_ASKED`]); only [`WAKE_ARMED`] rows fire. Rejected, cancelled and expired
/// rows stay as notes until the owner's next message in the thread carries them to the model
/// ([`Lounge::take_wakeup_notes`]).
pub const WAKE_ASKED: i64 = 0;
pub const WAKE_ARMED: i64 = 1;
pub const WAKE_REJECTED: i64 = 2;
pub const WAKE_CANCELLED: i64 = 3;
pub const WAKE_EXPIRED: i64 = 4;
/// The step that adds [`Task::state`] (`bot::MIGRATIONS`): existing rows are armed.
pub const STATE_SCHEMA: &str =
    "ALTER TABLE scheduled_tasks ADD COLUMN state INTEGER NOT NULL DEFAULT 1;";

pub struct Lounge {
    db: Db,
    /// The DB file (`open`); `None` for an in-memory store (`new`).
    path: Option<std::path::PathBuf>,
}

fn entry_json(ts: f64, agent: &str, msg: &str, channel_id: Option<i64>) -> Value {
    json!({
        "ts": ts,
        "agent": agent,
        "label": agent,
        "msg": msg,
        "message": msg,
        "channel_id": channel_id,
    })
}

fn task_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Task> {
    Ok(Task {
        id: row.get(0)?,
        channel_id: row.get(1)?,
        prompt: row.get(2)?,
        interval_seconds: row.get(3)?,
        next_run_at: row.get(4)?,
        created_at: row.get(5)?,
        active: 1,
        once: row.get::<_, i64>(6)? != 0,
        state: row.get(7)?,
    })
}

const TASK_COLUMNS: &str = "SELECT id, channel_id, prompt, interval_seconds, next_run_at, created_at, once, state FROM scheduled_tasks";

pub use common::clock::secs_f64 as now;

impl Lounge {
    pub fn open(db: &Path) -> Result<Self, common::store::StoreError> {
        let mut store = Self::new(common::store::open(db, &[crate::MIGRATIONS])?);
        store.path = Some(db.to_path_buf());
        Ok(store)
    }

    pub fn new(conn: Connection) -> Self {
        Self {
            db: Db::new(conn),
            path: None,
        }
    }

    /// The DB file this store opened (the harness `schedule_wakeup` opens it too).
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// Appends one entry and trims the table to the last [`MAX_ENTRIES`]; the entry JSON.
    pub fn post(
        &self,
        agent: &str,
        msg: &str,
        channel_id: Option<i64>,
        ts: f64,
    ) -> rusqlite::Result<Value> {
        let conn = self.db.conn();
        conn.execute(
            "INSERT INTO lounge_entries (ts, agent, msg, channel_id) VALUES (?1, ?2, ?3, ?4)",
            params![ts, agent, msg, channel_id],
        )?;
        conn.execute(
            "DELETE FROM lounge_entries WHERE id NOT IN \
             (SELECT id FROM lounge_entries ORDER BY id DESC LIMIT ?1)",
            [MAX_ENTRIES as i64],
        )?;
        Ok(entry_json(ts, agent, msg, channel_id))
    }

    /// The last `limit` entries, oldest first.
    pub fn entries(&self, limit: usize) -> rusqlite::Result<Vec<Value>> {
        let conn = self.db.conn();
        let mut stmt = conn.prepare(
            "SELECT ts, agent, msg, channel_id FROM \
             (SELECT * FROM lounge_entries ORDER BY id DESC LIMIT ?1) ORDER BY id",
        )?;
        let rows = stmt.query_map([limit as i64], |row| {
            Ok(entry_json(
                row.get(0)?,
                &row.get::<_, String>(1)?,
                &row.get::<_, String>(2)?,
                row.get(3)?,
            ))
        })?;
        rows.collect()
    }

    /// The agy prompt context ([`crate::agy::LOUNGE_CONTEXT_LIMIT`] entries); a store fault is
    /// WARN and no context.
    pub fn recent(&self, limit: usize) -> Vec<Value> {
        self.entries(limit).unwrap_or_else(|error| {
            tracing::warn!(%error, outcome = "no context", "lounge: read failed");
            Vec::new()
        })
    }

    pub fn create_task(
        &self,
        channel_id: i64,
        prompt: &str,
        interval_seconds: i64,
        now: f64,
    ) -> rusqlite::Result<Task> {
        let conn = self.db.conn();
        conn.execute(
            "INSERT INTO scheduled_tasks (channel_id, prompt, interval_seconds, next_run_at, created_at) \
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![channel_id, prompt, interval_seconds, now + interval_seconds as f64, now],
        )?;
        let id = conn.last_insert_rowid();
        conn.query_row(&format!("{TASK_COLUMNS} WHERE id = ?1"), [id], task_row)
    }

    /// A one-shot wakeup for `channel_id` at `now + delay_seconds`, waiting for the owner's ✅
    /// ([`WAKE_ASKED`]); replaces that channel's unconfirmed one. An armed one stays until this
    /// one is confirmed ([`Self::confirm_wakeup`]: one armed wakeup per thread).
    pub fn create_wakeup(
        &self,
        channel_id: i64,
        prompt: &str,
        delay_seconds: i64,
        now: f64,
    ) -> rusqlite::Result<Task> {
        let conn = self.db.conn();
        conn.execute(
            "DELETE FROM scheduled_tasks WHERE channel_id = ?1 AND once = 1 AND state = ?2",
            params![channel_id, WAKE_ASKED],
        )?;
        conn.execute(
            "INSERT INTO scheduled_tasks \
             (channel_id, prompt, interval_seconds, next_run_at, created_at, once, state) \
             VALUES (?1, ?2, ?3, ?4, ?5, 1, ?6)",
            params![
                channel_id,
                prompt,
                delay_seconds,
                now + delay_seconds as f64,
                now,
                WAKE_ASKED
            ],
        )?;
        let id = conn.last_insert_rowid();
        conn.query_row(&format!("{TASK_COLUMNS} WHERE id = ?1"), [id], task_row)
    }

    /// A one-shot bot task, armed at once (no confirm card): the goal loop's retry of a failed
    /// turn. Listed and cancellable like a wakeup (`!wakeup`).
    pub fn create_retry(
        &self,
        channel_id: i64,
        prompt: &str,
        delay_seconds: i64,
        now: f64,
    ) -> rusqlite::Result<Task> {
        let conn = self.db.conn();
        conn.execute(
            "INSERT INTO scheduled_tasks \
             (channel_id, prompt, interval_seconds, next_run_at, created_at, once, state) \
             VALUES (?1, ?2, ?3, ?4, ?5, 1, ?6)",
            params![
                channel_id,
                prompt,
                delay_seconds,
                now + delay_seconds as f64,
                now,
                WAKE_ARMED
            ],
        )?;
        let id = conn.last_insert_rowid();
        conn.query_row(&format!("{TASK_COLUMNS} WHERE id = ?1"), [id], task_row)
    }

    /// Deletes `channel_id`'s pending one-shot tasks whose prompt is `prompt` (`!goal stop`
    /// cancels the loop's scheduled retry); how many went.
    pub fn delete_once(&self, channel_id: i64, prompt: &str) -> rusqlite::Result<usize> {
        self.db.conn().execute(
            "DELETE FROM scheduled_tasks WHERE channel_id = ?1 AND once = 1 AND prompt = ?2 \
             AND state IN (?3, ?4)",
            params![channel_id, prompt, WAKE_ASKED, WAKE_ARMED],
        )
    }

    /// The owner's ✅: wakeup `id` goes from [`WAKE_ASKED`] to [`WAKE_ARMED`] and replaces the
    /// thread's armed one. `None` = not an unconfirmed wakeup any more (answered, cancelled,
    /// expired, fired) or its run time passed (`now`): then it expires.
    pub fn confirm_wakeup(&self, id: i64, now: f64) -> rusqlite::Result<Option<Task>> {
        common::store::write(&mut self.db.conn(), |tx| {
            let task = tx
                .query_row(
                    &format!("{TASK_COLUMNS} WHERE id = ?1 AND once = 1 AND state = ?2"),
                    params![id, WAKE_ASKED],
                    task_row,
                )
                .optional()?;
            let Some(task) = task else { return Ok(None) };
            if task.next_run_at <= now {
                tx.execute(
                    "UPDATE scheduled_tasks SET state = ?2 WHERE id = ?1",
                    params![id, WAKE_EXPIRED],
                )?;
                return Ok(None);
            }
            tx.execute(
                "DELETE FROM scheduled_tasks WHERE channel_id = ?1 AND once = 1 AND state = ?2",
                params![task.channel_id, WAKE_ARMED],
            )?;
            tx.execute(
                "UPDATE scheduled_tasks SET state = ?2 WHERE id = ?1",
                params![id, WAKE_ARMED],
            )?;
            Ok(Some(Task {
                state: WAKE_ARMED,
                ..task
            }))
        })
    }

    /// The owner's ❌ ([`WAKE_REJECTED`]) or `!wakeup cancel` ([`WAKE_CANCELLED`]) on wakeup `id`
    /// while it is unconfirmed or armed; the row stays as a note for the model. `None` = no such
    /// live wakeup.
    pub fn stop_wakeup(&self, id: i64, state: i64) -> rusqlite::Result<Option<Task>> {
        common::store::write(&mut self.db.conn(), |tx| {
            let task = tx
                .query_row(
                    &format!("{TASK_COLUMNS} WHERE id = ?1 AND once = 1 AND state IN (?2, ?3)"),
                    params![id, WAKE_ASKED, WAKE_ARMED],
                    task_row,
                )
                .optional()?;
            let Some(task) = task else { return Ok(None) };
            tx.execute(
                "UPDATE scheduled_tasks SET state = ?2 WHERE id = ?1",
                params![id, state],
            )?;
            Ok(Some(Task { state, ..task }))
        })
    }

    /// Unconfirmed and armed wakeups, by run time; `channel_id` `None` = every thread.
    pub fn live_wakeups(&self, channel_id: Option<i64>) -> rusqlite::Result<Vec<Task>> {
        self.query_tasks(
            &format!(
                "{TASK_COLUMNS} WHERE once = 1 AND state IN (?1, ?2) \
                 AND (?3 IS NULL OR channel_id = ?3) ORDER BY next_run_at, id"
            ),
            params![WAKE_ASKED, WAKE_ARMED, channel_id],
        )
    }

    /// Takes (deletes and returns) `channel_id`'s rejected, cancelled and expired wakeups: the
    /// notes the owner's next message carries to the model.
    pub fn take_wakeup_notes(&self, channel_id: i64) -> rusqlite::Result<Vec<Task>> {
        common::store::write(&mut self.db.conn(), |tx| {
            let sql = format!(
                "{TASK_COLUMNS} WHERE channel_id = ?1 AND once = 1 AND state IN (?2, ?3, ?4) \
                 ORDER BY id"
            );
            let notes = {
                let mut stmt = tx.prepare(&sql)?;
                let rows = stmt.query_map(
                    params![channel_id, WAKE_REJECTED, WAKE_CANCELLED, WAKE_EXPIRED],
                    task_row,
                )?;
                rows.collect::<rusqlite::Result<Vec<_>>>()?
            };
            for note in &notes {
                tx.execute("DELETE FROM scheduled_tasks WHERE id = ?1", [note.id])?;
            }
            Ok(notes)
        })
    }

    /// Marks wakeup `id` expired (its run time passed unconfirmed); `false` = not unconfirmed.
    pub fn expire_wakeup(&self, id: i64) -> rusqlite::Result<bool> {
        Ok(self.db.conn().execute(
            "UPDATE scheduled_tasks SET state = ?2 WHERE id = ?1 AND state = ?3",
            params![id, WAKE_EXPIRED, WAKE_ASKED],
        )? > 0)
    }

    pub fn task(&self, id: i64) -> rusqlite::Result<Option<Task>> {
        self.db
            .conn()
            .query_row(&format!("{TASK_COLUMNS} WHERE id = ?1"), [id], task_row)
            .optional()
    }

    /// Every task, by id.
    /// Live tasks (`/api/tasks`): stopped wakeups waiting as notes are not listed.
    pub fn tasks(&self) -> rusqlite::Result<Vec<Task>> {
        self.query_tasks(
            &format!("{TASK_COLUMNS} WHERE state IN (?1, ?2) ORDER BY id"),
            params![WAKE_ASKED, WAKE_ARMED],
        )
    }

    /// Armed tasks with `next_run_at <= now`, plus unconfirmed wakeups past their time (the
    /// scheduler expires those), by id.
    pub fn due_tasks(&self, now: f64) -> rusqlite::Result<Vec<Task>> {
        self.query_tasks(
            &format!("{TASK_COLUMNS} WHERE next_run_at <= ?1 AND state IN (?2, ?3) ORDER BY id"),
            params![now, WAKE_ASKED, WAKE_ARMED],
        )
    }

    fn query_tasks(&self, sql: &str, args: &[&dyn rusqlite::ToSql]) -> rusqlite::Result<Vec<Task>> {
        let conn = self.db.conn();
        let mut stmt = conn.prepare(sql)?;
        let rows = stmt.query_map(args, task_row)?;
        rows.collect()
    }

    pub fn reschedule(&self, id: i64, next_run_at: f64) -> rusqlite::Result<()> {
        self.db.conn().execute(
            "UPDATE scheduled_tasks SET next_run_at = ?1 WHERE id = ?2",
            params![next_run_at, id],
        )?;
        Ok(())
    }

    /// Closes a task (the row is deleted); `false` = no such task.
    pub fn delete_task(&self, id: i64) -> rusqlite::Result<bool> {
        Ok(self
            .db
            .conn()
            .execute("DELETE FROM scheduled_tasks WHERE id = ?1", [id])?
            > 0)
    }
}

/// Route state: `port` = the bound web port (Host/Origin), `secret` = `SAENGHARNESS_API_SECRET`.
pub struct LoungeApi {
    pub store: Arc<Lounge>,
    pub port: u16,
    pub secret: String,
}

pub fn routes(api: Arc<LoungeApi>) -> Router {
    Router::new()
        .route("/api/lounge", get(lounge_get).post(lounge_post))
        .route("/api/tasks", get(tasks_get).post(tasks_post))
        .route("/api/tasks/{id}", delete(tasks_delete))
        .layer(middleware::from_fn_with_state(api.clone(), guard))
        .layer(DefaultBodyLimit::max(crate::memory_api::MAX_BODY_BYTES))
        .with_state(api)
}

async fn guard(State(api): State<Arc<LoungeApi>>, req: Request, next: Next) -> Response {
    if let Err((reason, response)) = crate::kanban_api::local_check(&req, api.port, &api.secret) {
        tracing::warn!(path = req.uri().path(), reason, "lounge-api: rejected");
        return response;
    }
    next.run(req).await
}

fn error(status: StatusCode, message: &str) -> Response {
    (status, axum::Json(json!({"error": message}))).into_response()
}

fn bad(message: &str) -> Response {
    error(StatusCode::BAD_REQUEST, message)
}

fn store_failed(error: impl std::fmt::Display) -> Response {
    tracing::error!(%error, "lounge-api: store failed");
    self::error(StatusCode::INTERNAL_SERVER_ERROR, "store failed")
}

#[allow(clippy::result_large_err)] // axum early-return shape; one per request
fn body_object(body: &Bytes) -> Result<Map<String, Value>, Response> {
    match serde_json::from_slice::<Value>(body) {
        Ok(Value::Object(map)) => Ok(map),
        Ok(_) => Err(bad("body must be a JSON object")),
        // silent-ok: the client gets a 400 'invalid JSON body' reply
        Err(_) => Err(bad("invalid JSON body")),
    }
}

/// The text at `key`: falsy values (null, "", 0, false) read as empty.
fn text(map: &Map<String, Value>, key: &str) -> String {
    match map.get(key) {
        None | Some(Value::Null) | Some(Value::Bool(false)) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) if n.as_f64() == Some(0.0) => String::new(),
        Some(other) => other.to_string(),
    }
}

/// Runs blocking store work off the async workers.
#[allow(clippy::result_large_err)] // axum early-return shape; one per request
async fn blocking<T: Send + 'static>(
    api: &Arc<LoungeApi>,
    work: impl FnOnce(&Lounge) -> rusqlite::Result<T> + Send + 'static,
) -> Result<T, Response> {
    let store = api.store.clone();
    match tokio::task::spawn_blocking(move || work(&store)).await {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(err)) => Err(store_failed(err)),
        Err(err) => Err(store_failed(err)),
    }
}

async fn lounge_get(State(api): State<Arc<LoungeApi>>) -> Response {
    match blocking(&api, |s| s.entries(MAX_ENTRIES)).await {
        Ok(entries) => axum::Json(entries).into_response(),
        Err(response) => response,
    }
}

async fn lounge_post(State(api): State<Arc<LoungeApi>>, body: Bytes) -> Response {
    let data = match body_object(&body) {
        Ok(data) => data,
        Err(response) => return response,
    };
    let mut agent = text(&data, "agent");
    if agent.is_empty() {
        agent = text(&data, "label");
    }
    let agent = match agent.trim() {
        "" => DEFAULT_AGENT.to_owned(),
        trimmed => trimmed.to_owned(),
    };
    let mut msg = text(&data, "msg");
    if msg.is_empty() {
        msg = text(&data, "message");
    }
    let msg = msg.trim().to_owned();
    if msg.is_empty() {
        return bad("msg field is required");
    }
    let channel_id = match data.get("channel_id") {
        None | Some(Value::Null) => None,
        Some(Value::Number(n)) if n.as_i64().is_some() => n.as_i64(),
        Some(Value::String(s)) if s.trim().parse::<i64>().is_ok() => s.trim().parse().ok(),
        Some(_) => return bad("channel_id must be an integer"),
    };
    let ts = now();
    tracing::info!(agent, chars = msg.chars().count(), "lounge: posted");
    match blocking(&api, move |s| s.post(&agent, &msg, channel_id, ts)).await {
        Ok(entry) => (
            StatusCode::CREATED,
            axum::Json(json!({"status": "ok", "entry": entry})),
        )
            .into_response(),
        Err(response) => response,
    }
}

async fn tasks_get(State(api): State<Arc<LoungeApi>>) -> Response {
    match blocking(&api, |s| s.tasks()).await {
        Ok(tasks) => axum::Json(tasks).into_response(),
        Err(response) => response,
    }
}

async fn tasks_post(State(api): State<Arc<LoungeApi>>, body: Bytes) -> Response {
    let data = match body_object(&body) {
        Ok(data) => data,
        Err(response) => return response,
    };
    let Some(channel_id) = data
        .get("channel_id")
        .and_then(Value::as_i64)
        .filter(|c| *c >= 0)
    else {
        return bad("channel_id must be a non-negative integer");
    };
    let prompt = text(&data, "prompt").trim().to_owned();
    if prompt.is_empty() {
        return bad("prompt is required");
    }
    let Some(interval) = data
        .get("interval_seconds")
        .and_then(Value::as_i64)
        .filter(|i| *i >= TASK_MIN_INTERVAL_SECONDS)
    else {
        return bad(&format!(
            "interval_seconds must be an integer >= {TASK_MIN_INTERVAL_SECONDS}"
        ));
    };
    let created = now();
    match blocking(&api, move |s| {
        s.create_task(channel_id, &prompt, interval, created)
    })
    .await
    {
        Ok(task) => {
            tracing::info!(
                task = task.id,
                channel = channel_id,
                interval,
                "scheduler: task created"
            );
            (StatusCode::CREATED, axum::Json(task)).into_response()
        }
        Err(response) => response,
    }
}

async fn tasks_delete(
    State(api): State<Arc<LoungeApi>>,
    UrlPath(raw): UrlPath<String>,
) -> Response {
    let Some(id) = raw
        .bytes()
        .all(|b| b.is_ascii_digit())
        .then(|| raw.parse::<i64>().ok())
        .flatten()
    else {
        return bad("task_id must be an integer");
    };
    match blocking(&api, move |s| s.delete_task(id)).await {
        Ok(true) => {
            tracing::info!(task = id, reason = "api", "scheduler: task closed");
            axum::Json(json!({"status": "deactivated"})).into_response()
        }
        Ok(false) => error(StatusCode::NOT_FOUND, "task not found"),
        Err(response) => response,
    }
}
