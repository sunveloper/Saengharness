//! The `/work` Taskboard store (docs/work-board.md): the `azdo_board_*` tables `!work sync`
//! fills ([`super::board_sync`]) and the read-time board model (sidebar tree, one sprint's
//! swimlanes, one item's detail) the HTTP API serves. HTML stays raw here; the API sanitizes.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{LazyLock, Mutex, PoisonError};

use chrono::{Datelike, NaiveDate, Weekday};
use common::store::Db;
use regex::Regex;
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use serde_json::{Value, json};

use super::azdo::{identity_mail, identity_name, opt_float, opt_int, quote};

/// Appended to `bot::MIGRATIONS` (design docs/designs/work-sync-taskboard.md §1).
pub const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS azdo_board_scopes (
  scope TEXT PRIMARY KEY,
  project TEXT NOT NULL, team TEXT NOT NULL,
  columns_json TEXT NOT NULL DEFAULT '[]',
  working_days TEXT NOT NULL DEFAULT '[]',
  synced_at INTEGER, last_error TEXT NOT NULL DEFAULT '');
CREATE TABLE IF NOT EXISTS azdo_board_sprints (
  scope TEXT NOT NULL, iteration_id TEXT NOT NULL,
  name TEXT NOT NULL, number INTEGER NOT NULL,
  path TEXT NOT NULL,
  start_date TEXT, finish_date TEXT, time_frame TEXT NOT NULL DEFAULT '',
  PRIMARY KEY (scope, iteration_id));
CREATE TABLE IF NOT EXISTS azdo_board_items (
  id INTEGER PRIMARY KEY, rev INTEGER NOT NULL, project TEXT NOT NULL,
  work_item_type TEXT NOT NULL, title TEXT NOT NULL, state TEXT NOT NULL, reason TEXT NOT NULL DEFAULT '',
  assigned_name TEXT NOT NULL DEFAULT '', assigned_mail TEXT NOT NULL DEFAULT '',
  area_path TEXT NOT NULL DEFAULT '', iteration_path TEXT NOT NULL DEFAULT '',
  parent_id INTEGER, tags TEXT NOT NULL DEFAULT '', priority INTEGER, severity TEXT NOT NULL DEFAULT '',
  remaining_work REAL, effort REAL,
  rank REAL,
  comment_count INTEGER NOT NULL DEFAULT 0,
  changed_date TEXT NOT NULL DEFAULT '', changed_by TEXT NOT NULL DEFAULT '',
  web_url TEXT NOT NULL,
  fields_json TEXT NOT NULL,
  relations_json TEXT NOT NULL DEFAULT '[]',
  synced_at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS azdo_board_members (
  scope TEXT NOT NULL, iteration_id TEXT NOT NULL, item_id INTEGER NOT NULL,
  role TEXT NOT NULL,
  PRIMARY KEY (scope, iteration_id, item_id));
CREATE TABLE IF NOT EXISTS azdo_board_comments (
  item_id INTEGER NOT NULL, comment_id INTEGER NOT NULL,
  author_name TEXT NOT NULL, author_mail TEXT NOT NULL DEFAULT '',
  created_date TEXT NOT NULL, modified_date TEXT NOT NULL DEFAULT '', html TEXT NOT NULL,
  PRIMARY KEY (item_id, comment_id));
CREATE TABLE IF NOT EXISTS azdo_board_types (
  project TEXT NOT NULL, name TEXT NOT NULL, ref_name TEXT NOT NULL DEFAULT '',
  color TEXT NOT NULL DEFAULT '', icon_svg TEXT NOT NULL DEFAULT '',
  states_json TEXT NOT NULL DEFAULT '[]',
  layout_json TEXT NOT NULL DEFAULT '',
  PRIMARY KEY (project, name));
CREATE TABLE IF NOT EXISTS azdo_board_runs (
  id INTEGER PRIMARY KEY AUTOINCREMENT, started_at INTEGER NOT NULL, finished_at INTEGER,
  ok INTEGER NOT NULL DEFAULT 0, scopes INTEGER NOT NULL DEFAULT 0, sprints INTEGER NOT NULL DEFAULT 0,
  items INTEGER NOT NULL DEFAULT 0, comments INTEGER NOT NULL DEFAULT 0, error TEXT NOT NULL DEFAULT '');";

/// Member roles.
pub const MINE: &str = "mine";
pub const PARENT: &str = "parent";

/// A synced sprint's iteration node name: `Sp N`, one ASCII space, case-sensitive.
pub static SPRINT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^Sp ([0-9]+)$").expect("sprint regex"));

/// The sprint number of an iteration node name, or why it is skipped.
pub fn sprint_number(name: &str) -> Result<i64, &'static str> {
    let caps = SPRINT_RE.captures(name).ok_or("name is not `Sp N`")?;
    let number: i64 = caps[1].parse().map_err(|_| "number out of range")?;
    if number < 1 {
        return Err("number below 1");
    }
    Ok(number)
}

// ── Write side (filled by `board_sync`) ───────────────────────────

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SprintRow {
    pub iteration_id: String,
    pub name: String,
    pub number: i64,
    pub path: String,
    pub start_date: Option<String>,
    pub finish_date: Option<String>,
    /// `past` | `current` | `future`.
    pub time_frame: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ItemRow {
    pub id: i64,
    pub rev: i64,
    pub project: String,
    pub work_item_type: String,
    pub title: String,
    pub state: String,
    pub reason: String,
    pub assigned_name: String,
    pub assigned_mail: String,
    pub area_path: String,
    pub iteration_path: String,
    pub parent_id: Option<i64>,
    pub tags: String,
    pub priority: Option<i64>,
    pub severity: String,
    pub remaining_work: Option<f64>,
    pub effort: Option<f64>,
    pub rank: Option<f64>,
    pub comment_count: i64,
    pub changed_date: String,
    pub changed_by: String,
    pub web_url: String,
    pub fields_json: String,
    pub relations_json: String,
}

/// The work item id at the end of a relation URL (`.../_apis/wit/workItems/123`).
fn relation_target(url: &str) -> Option<i64> {
    let lower = url.to_ascii_lowercase();
    if !lower.contains("/workitems/") {
        return None;
    }
    url.rsplit('/').next()?.parse().ok() // silent-ok: a non-numeric tail is a non-item link
}

impl ItemRow {
    /// One `$expand=all` work item; `None` without an id.
    pub fn from_raw(raw: &Value, project: &str, org_url: &str) -> Option<Self> {
        let id = opt_int(&raw["id"])?;
        let f = &raw["fields"];
        let text = |key: &str| f[key].as_str().unwrap_or("").trim().to_owned();
        let first_float = |keys: &[&str]| keys.iter().find_map(|k| opt_float(&f[*k]));
        let relations: Vec<Value> = raw["relations"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|r| {
                let url = r["url"].as_str().unwrap_or("");
                json!({
                    "rel": r["rel"].as_str().unwrap_or(""),
                    "id": relation_target(url),
                    "name": r["attributes"]["name"].as_str().unwrap_or(""),
                    "url": url,
                })
            })
            .collect();
        Some(Self {
            id,
            rev: opt_int(&raw["rev"])
                .or_else(|| opt_int(&f["System.Rev"]))
                .unwrap_or(0),
            project: project.to_owned(),
            work_item_type: text("System.WorkItemType"),
            title: text("System.Title"),
            state: text("System.State"),
            reason: text("System.Reason"),
            assigned_name: identity_name(&f["System.AssignedTo"]),
            assigned_mail: identity_mail(&f["System.AssignedTo"]),
            area_path: text("System.AreaPath"),
            iteration_path: text("System.IterationPath"),
            parent_id: opt_int(&f["System.Parent"]),
            tags: text("System.Tags"),
            priority: opt_int(&f["Microsoft.VSTS.Common.Priority"]),
            severity: text("Microsoft.VSTS.Common.Severity"),
            remaining_work: opt_float(&f["Microsoft.VSTS.Scheduling.RemainingWork"]),
            effort: first_float(&[
                "Microsoft.VSTS.Scheduling.Effort",
                "Microsoft.VSTS.Scheduling.StoryPoints",
                "Microsoft.VSTS.Scheduling.Size",
            ]),
            rank: first_float(&[
                "Microsoft.VSTS.Common.BacklogPriority",
                "Microsoft.VSTS.Common.StackRank",
            ]),
            comment_count: opt_int(&f["System.CommentCount"]).unwrap_or(0),
            changed_date: text("System.ChangedDate"),
            changed_by: identity_name(&f["System.ChangedBy"]),
            web_url: format!("{org_url}/{}/_workitems/edit/{id}", quote(project)),
            fields_json: f.to_string(),
            relations_json: Value::Array(relations).to_string(),
        })
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct TypeRow {
    pub project: String,
    pub name: String,
    pub ref_name: String,
    pub color: String,
    pub icon_svg: String,
    /// `[{name, color, category}]`.
    pub states_json: String,
    /// The process form layout; `''` = generic layout.
    pub layout_json: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct CommentRow {
    pub comment_id: i64,
    pub author_name: String,
    pub author_mail: String,
    pub created_date: String,
    pub modified_date: String,
    /// Raw HTML as AzDO stores it.
    pub html: String,
}

impl CommentRow {
    /// One comment of the comments endpoint; `None` without an id.
    pub fn from_raw(raw: &Value) -> Option<Self> {
        Some(Self {
            comment_id: opt_int(&raw["id"])?,
            author_name: identity_name(&raw["createdBy"]),
            author_mail: identity_mail(&raw["createdBy"]),
            created_date: raw["createdDate"].as_str().unwrap_or("").to_owned(),
            modified_date: raw["modifiedDate"].as_str().unwrap_or("").to_owned(),
            html: raw["text"].as_str().unwrap_or("").to_owned(),
        })
    }
}

/// Everything one scope's sync writes in one transaction.
#[derive(Clone, Debug, Default)]
pub struct ScopeWrite {
    pub scope: String,
    pub project: String,
    pub team: String,
    pub columns_json: String,
    pub working_days: String,
    pub sprints: Vec<SprintRow>,
    pub items: Vec<ItemRow>,
    /// `(iteration_id, item_id, role)`.
    pub members: Vec<(String, i64, &'static str)>,
    pub types: Vec<TypeRow>,
    /// Comment threads of the items re-read this run (replaced whole).
    pub comments: Vec<(i64, Vec<CommentRow>)>,
}

/// Counts of one finished sync, for `azdo_board_runs`.
#[derive(Clone, Copy, Debug, Default)]
pub struct RunCounts {
    pub ok: bool,
    pub scopes: usize,
    pub sprints: usize,
    pub items: usize,
    pub comments: usize,
}

// ── Read side (served by W2's HTTP API) ───────────────────────────

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct SprintNode {
    pub iteration_id: String,
    /// `Sp 1`, or `Sp 1 · Phase 2` when the scope has two sprints of that name.
    pub label: String,
    pub name: String,
    pub number: i64,
    pub path: String,
    pub start_date: Option<String>,
    pub finish_date: Option<String>,
    pub time_frame: String,
    /// Team working days between start and finish, both counted.
    pub work_days: i64,
    /// Working days from today (counted) to finish; 0 once finished.
    pub work_days_left: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ScopeNode {
    pub team: String,
    pub project: String,
    pub scope: String,
    pub synced_at: Option<i64>,
    pub last_error: String,
    /// `time_frame = current`, else the latest started sprint.
    pub default_sprint: Option<String>,
    pub sprints: Vec<SprintNode>,
}

/// A row item or a child card.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Card {
    pub id: i64,
    #[serde(rename = "type")]
    pub work_item_type: String,
    pub title: String,
    pub state: String,
    pub assigned_name: String,
    pub remaining_work: Option<f64>,
    pub effort: Option<f64>,
    pub tags: String,
    pub priority: Option<i64>,
    pub web_url: String,
    pub parent_id: Option<i64>,
    /// `System.AreaPath` (the page's Area filter).
    pub area_path: String,
    /// `sync_sum_field` read from `fields_json`.
    pub sum: Option<f64>,
    /// Assigned to `sync_assignee`.
    pub mine: bool,
    #[serde(skip)]
    rank: Option<f64>,
    #[serde(skip)]
    role: String,
    #[serde(skip)]
    assigned_mail: String,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ColumnTotal {
    pub name: String,
    pub total: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct BoardRow {
    pub item: Card,
    pub total: f64,
    /// One cell per column, in column order.
    pub cells: Vec<Vec<Card>>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct TypeInfo {
    pub ref_name: String,
    pub color: String,
    pub icon_svg: String,
    pub states: Value,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct SprintBoard {
    pub scope: String,
    pub sprint: SprintNode,
    pub columns: Vec<ColumnTotal>,
    pub rows: Vec<BoardRow>,
    pub types: BTreeMap<String, TypeInfo>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ItemHeader {
    pub id: i64,
    pub rev: i64,
    pub project: String,
    #[serde(rename = "type")]
    pub work_item_type: String,
    pub title: String,
    pub state: String,
    pub reason: String,
    pub assigned_name: String,
    pub assigned_mail: String,
    pub area_path: String,
    pub iteration_path: String,
    pub parent_id: Option<i64>,
    pub tags: String,
    pub priority: Option<i64>,
    pub severity: String,
    pub remaining_work: Option<f64>,
    pub effort: Option<f64>,
    pub comment_count: i64,
    pub changed_date: String,
    pub changed_by: String,
    pub web_url: String,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct RelationView {
    pub rel: String,
    pub name: String,
    pub id: Option<i64>,
    pub url: String,
    /// Title/state/type when the target is synced.
    pub title: Option<String>,
    pub state: Option<String>,
    #[serde(rename = "type")]
    pub work_item_type: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ItemDetail {
    pub header: ItemHeader,
    /// Every field as AzDO returned it (HTML raw).
    pub fields: Value,
    pub relations: Vec<RelationView>,
    /// Newest first.
    pub comments: Vec<CommentRow>,
    /// The type's process layout JSON, or `''` (generic layout).
    pub layout: String,
    pub type_info: Option<TypeInfo>,
}

/// Unix seconds now (the sync's `synced_at`).
pub fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or_default() // silent-ok: clock before epoch, 0 is a sane timestamp
}

fn date_of(raw: Option<&str>) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(raw?.get(..10)?, "%Y-%m-%d").ok() // silent-ok: an unparsable date counts no days
}

fn weekday(name: &str) -> Option<Weekday> {
    Some(match name.trim().to_ascii_lowercase().as_str() {
        "monday" => Weekday::Mon,
        "tuesday" => Weekday::Tue,
        "wednesday" => Weekday::Wed,
        "thursday" => Weekday::Thu,
        "friday" => Weekday::Fri,
        "saturday" => Weekday::Sat,
        "sunday" => Weekday::Sun,
        _ => return None,
    })
}

/// Working days from `from` to `to`, both counted.
fn count_days(from: NaiveDate, to: NaiveDate, days: &HashSet<Weekday>) -> i64 {
    from.iter_days()
        .take_while(|d| *d <= to)
        .filter(|d| days.contains(&d.weekday()))
        .count() as i64
}

/// `{name: category}` of one type's `states_json`.
fn categories(states_json: &str) -> HashMap<String, String> {
    serde_json::from_str::<Value>(states_json)
        .ok() // silent-ok: a bad states list only loses the category fallback
        .and_then(|v| v.as_array().cloned())
        .into_iter()
        .flatten()
        .filter_map(|s| {
            Some((
                s["name"].as_str()?.to_owned(),
                s["category"].as_str().unwrap_or("").to_owned(),
            ))
        })
        .collect()
}

struct Column {
    name: String,
    /// `(workItemType, state)`.
    mappings: Vec<(String, String)>,
}

fn parse_columns(columns_json: &str) -> Vec<Column> {
    let mut raw: Vec<Value> = serde_json::from_str::<Value>(columns_json)
        .ok() // silent-ok: a bad column list falls back to one column below
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default(); // silent-ok: see above
    raw.sort_by_key(|c| opt_int(&c["order"]).unwrap_or(i64::MAX));
    let mut columns: Vec<Column> = raw
        .iter()
        .map(|c| Column {
            name: c["name"].as_str().unwrap_or("").to_owned(),
            mappings: c["mappings"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|m| {
                    (
                        m["workItemType"].as_str().unwrap_or("").to_owned(),
                        m["state"].as_str().unwrap_or("").to_owned(),
                    )
                })
                .collect(),
        })
        .collect();
    if columns.is_empty() {
        // ponytail: a team without taskboard columns gets one catch-all column.
        columns.push(Column {
            name: "Items".to_owned(),
            mappings: Vec::new(),
        });
    }
    columns
}

/// The `/work` store over its own `bot.db` connection.
pub struct BoardStore {
    db: Db,
    sum_field: String,
    assignee: String,
    /// `(type, state)` already warned unmapped since the last sync write.
    warned: Mutex<HashSet<(String, String)>>,
}

const CARD_COLUMNS: &str = "i.id, i.work_item_type, i.title, i.state, i.assigned_name, i.remaining_work, i.effort, i.tags, i.priority, i.web_url, i.parent_id, i.rank, i.fields_json, i.assigned_mail, i.area_path";

impl BoardStore {
    /// `conn` must carry `bot::MIGRATIONS`. `sum_field` = `[azdo] sync_sum_field`, `assignee` =
    /// the resolved sync assignee (flags row items as `mine`).
    pub fn new(conn: Connection, sum_field: &str, assignee: &str) -> Self {
        Self {
            db: Db::new(conn),
            sum_field: sum_field.to_owned(),
            assignee: assignee.to_owned(),
            warned: Mutex::new(HashSet::new()),
        }
    }

    /// Stored `rev` per item id.
    pub fn revs(&self) -> rusqlite::Result<HashMap<i64, i64>> {
        let conn = self.db.conn();
        let mut stmt = conn.prepare("SELECT id, rev FROM azdo_board_items")?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.collect()
    }

    /// One scope's sync result in one transaction: scope, sprints (the scope's unseen ones
    /// deleted), items, types, re-read comments, and that scope's members replaced.
    pub fn write_scope(&self, w: &ScopeWrite, now: i64) -> rusqlite::Result<()> {
        let mut conn = self.db.conn();
        common::store::write(&mut conn, |tx| {
            tx.execute(
                "INSERT INTO azdo_board_scopes (scope, project, team, columns_json, working_days, synced_at, last_error)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, '')
                 ON CONFLICT(scope) DO UPDATE SET project = excluded.project, team = excluded.team,
                    columns_json = excluded.columns_json, working_days = excluded.working_days,
                    synced_at = excluded.synced_at, last_error = ''",
                params![w.scope, w.project, w.team, w.columns_json, w.working_days, now],
            )?;
            tx.execute(
                "DELETE FROM azdo_board_sprints WHERE scope = ?1",
                [&w.scope],
            )?;
            for s in &w.sprints {
                tx.execute(
                    "INSERT OR REPLACE INTO azdo_board_sprints (scope, iteration_id, name, number, path, start_date, finish_date, time_frame)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                    params![w.scope, s.iteration_id, s.name, s.number, s.path, s.start_date, s.finish_date, s.time_frame],
                )?;
            }
            for i in &w.items {
                tx.execute(
                    "INSERT OR REPLACE INTO azdo_board_items (id, rev, project, work_item_type, title, state, reason,
                        assigned_name, assigned_mail, area_path, iteration_path, parent_id, tags, priority, severity,
                        remaining_work, effort, rank, comment_count, changed_date, changed_by, web_url, fields_json,
                        relations_json, synced_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25)",
                    params![
                        i.id, i.rev, i.project, i.work_item_type, i.title, i.state, i.reason,
                        i.assigned_name, i.assigned_mail, i.area_path, i.iteration_path, i.parent_id,
                        i.tags, i.priority, i.severity, i.remaining_work, i.effort, i.rank,
                        i.comment_count, i.changed_date, i.changed_by, i.web_url, i.fields_json,
                        i.relations_json, now
                    ],
                )?;
            }
            for t in &w.types {
                tx.execute(
                    // Another scope of the project may not have seen this type: an empty icon or
                    // layout keeps the stored one.
                    "INSERT INTO azdo_board_types (project, name, ref_name, color, icon_svg, states_json, layout_json)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                     ON CONFLICT(project, name) DO UPDATE SET ref_name = excluded.ref_name,
                        color = excluded.color, states_json = excluded.states_json,
                        icon_svg = CASE WHEN excluded.icon_svg = '' THEN icon_svg ELSE excluded.icon_svg END,
                        layout_json = CASE WHEN excluded.layout_json = '' THEN layout_json ELSE excluded.layout_json END",
                    params![t.project, t.name, t.ref_name, t.color, t.icon_svg, t.states_json, t.layout_json],
                )?;
            }
            for (item, list) in &w.comments {
                tx.execute("DELETE FROM azdo_board_comments WHERE item_id = ?1", [item])?;
                for c in list {
                    tx.execute(
                        "INSERT OR REPLACE INTO azdo_board_comments (item_id, comment_id, author_name, author_mail, created_date, modified_date, html)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                        params![item, c.comment_id, c.author_name, c.author_mail, c.created_date, c.modified_date, c.html],
                    )?;
                }
            }
            tx.execute(
                "DELETE FROM azdo_board_members WHERE scope = ?1",
                [&w.scope],
            )?;
            for (iteration, item, role) in &w.members {
                tx.execute(
                    "INSERT OR REPLACE INTO azdo_board_members (scope, iteration_id, item_id, role) VALUES (?1, ?2, ?3, ?4)",
                    params![w.scope, iteration, item, role],
                )?;
            }
            Ok(())
        })?;
        drop(conn);
        self.warned
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
        Ok(())
    }

    /// A failed scope: its rows stay, `last_error` is set.
    pub fn record_error(
        &self,
        scope: &str,
        project: &str,
        team: &str,
        error: &str,
    ) -> rusqlite::Result<()> {
        self.db.conn().execute(
            "INSERT INTO azdo_board_scopes (scope, project, team, last_error) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(scope) DO UPDATE SET last_error = excluded.last_error",
            params![scope, project, team, error],
        )?;
        Ok(())
    }

    /// Deletes items no sprint holds any more and their comments; the number of items removed.
    pub fn prune(&self) -> rusqlite::Result<usize> {
        let mut conn = self.db.conn();
        common::store::write(&mut conn, |tx| {
            tx.execute(
                "DELETE FROM azdo_board_comments WHERE item_id NOT IN (SELECT item_id FROM azdo_board_members)",
                [],
            )?;
            tx.execute(
                "DELETE FROM azdo_board_items WHERE id NOT IN (SELECT item_id FROM azdo_board_members)",
                [],
            )
        })
    }

    pub fn start_run(&self, now: i64) -> rusqlite::Result<i64> {
        let conn = self.db.conn();
        conn.execute(
            "INSERT INTO azdo_board_runs (started_at) VALUES (?1)",
            [now],
        )?;
        Ok(conn.last_insert_rowid())
    }

    pub fn finish_run(
        &self,
        id: i64,
        now: i64,
        counts: RunCounts,
        error: &str,
    ) -> rusqlite::Result<()> {
        self.db.conn().execute(
            "UPDATE azdo_board_runs SET finished_at = ?2, ok = ?3, scopes = ?4, sprints = ?5, items = ?6, comments = ?7, error = ?8 WHERE id = ?1",
            params![
                id,
                now,
                counts.ok,
                counts.scopes as i64,
                counts.sprints as i64,
                counts.items as i64,
                counts.comments as i64,
                error
            ],
        )?;
        Ok(())
    }

    /// The newest `synced_at` of any scope (the status card's `synced` time).
    pub fn last_synced(&self) -> Option<i64> {
        self.db
            .conn()
            .query_row("SELECT MAX(synced_at) FROM azdo_board_scopes", [], |r| {
                r.get(0)
            })
            .inspect_err(|e| tracing::warn!(target: "bot::work", op = "work-board: read", error = %e, next = "status shows never synced", "work-board: store read failed"))
            .ok()
            .flatten()
    }

    /// `(item_id, role)` of one sprint board, by id.
    pub fn members(&self, scope: &str, iteration_id: &str) -> Vec<(i64, String)> {
        let conn = self.db.conn();
        let read = || -> rusqlite::Result<Vec<(i64, String)>> {
            let mut stmt = conn.prepare(
                "SELECT item_id, role FROM azdo_board_members WHERE scope = ?1 AND iteration_id = ?2 ORDER BY item_id",
            )?;
            let rows =
                stmt.query_map(params![scope, iteration_id], |r| Ok((r.get(0)?, r.get(1)?)))?;
            rows.collect()
        };
        read().unwrap_or_else(|e| {
            tracing::warn!(target: "bot::work", op = "work-board: read", scope, iteration_id, error = %e, "work-board: store read failed");
            Vec::new()
        })
    }

    /// The sidebar tree: Team -> Project -> sprints ordered by start date, then number.
    pub fn tree(&self) -> Vec<ScopeNode> {
        self.tree_at(chrono::Local::now().date_naive())
    }

    /// [`Self::tree`] with `today` given (work days left).
    pub fn tree_at(&self, today: NaiveDate) -> Vec<ScopeNode> {
        self.read_tree(today).unwrap_or_else(|e| {
            tracing::warn!(target: "bot::work", op = "work-board: tree", error = %e, "work-board: store read failed");
            Vec::new()
        })
    }

    fn read_tree(&self, today: NaiveDate) -> rusqlite::Result<Vec<ScopeNode>> {
        let conn = self.db.conn();
        let mut stmt = conn.prepare(
            "SELECT scope, project, team, working_days, synced_at, last_error FROM azdo_board_scopes ORDER BY team, project",
        )?;
        let scopes: Vec<(String, String, String, String, Option<i64>, String)> = stmt
            .query_map([], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                ))
            })?
            .collect::<rusqlite::Result<_>>()?;
        let mut sprint_stmt = conn.prepare(
            "SELECT iteration_id, name, number, path, start_date, finish_date, time_frame FROM azdo_board_sprints WHERE scope = ?1",
        )?;
        let mut out = Vec::new();
        for (scope, project, team, working_days, synced_at, last_error) in scopes {
            let mut days: HashSet<Weekday> = serde_json::from_str::<Vec<String>>(&working_days)
                .unwrap_or_default() // silent-ok: a bad list falls back to Mon..Fri below
                .iter()
                .filter_map(|d| weekday(d))
                .collect();
            if days.is_empty() {
                days = [
                    Weekday::Mon,
                    Weekday::Tue,
                    Weekday::Wed,
                    Weekday::Thu,
                    Weekday::Fri,
                ]
                .into_iter()
                .collect();
            }
            let mut sprints: Vec<SprintNode> = sprint_stmt
                .query_map([&scope], |r| {
                    Ok(SprintNode {
                        iteration_id: r.get(0)?,
                        name: r.get(1)?,
                        label: String::new(),
                        number: r.get(2)?,
                        path: r.get(3)?,
                        start_date: r.get(4)?,
                        finish_date: r.get(5)?,
                        time_frame: r.get(6)?,
                        work_days: 0,
                        work_days_left: 0,
                    })
                })?
                .collect::<rusqlite::Result<_>>()?;
            sprints.sort_by(|a, b| {
                (a.start_date.is_none(), &a.start_date, a.number).cmp(&(
                    b.start_date.is_none(),
                    &b.start_date,
                    b.number,
                ))
            });
            let mut name_count: HashMap<String, usize> = HashMap::new();
            for s in &sprints {
                *name_count.entry(s.name.clone()).or_default() += 1;
            }
            for s in &mut sprints {
                s.label = if name_count[&s.name] > 1 {
                    let segments: Vec<&str> = s.path.split('\\').collect();
                    match segments.len().checked_sub(2).map(|i| segments[i]) {
                        Some(phase) if !phase.is_empty() => format!("{} · {phase}", s.name),
                        _ => s.name.clone(),
                    }
                } else {
                    s.name.clone()
                };
                let (start, finish) = (
                    date_of(s.start_date.as_deref()),
                    date_of(s.finish_date.as_deref()),
                );
                if let (Some(start), Some(finish)) = (start, finish) {
                    s.work_days = count_days(start, finish, &days);
                    s.work_days_left = if today > finish {
                        0
                    } else {
                        count_days(start.max(today), finish, &days)
                    };
                }
            }
            let default_sprint = sprints
                .iter()
                .find(|s| s.time_frame == "current")
                .or_else(|| {
                    sprints
                        .iter()
                        .rfind(|s| date_of(s.start_date.as_deref()).is_some_and(|d| d <= today))
                })
                .or(sprints.last())
                .map(|s| s.iteration_id.clone());
            out.push(ScopeNode {
                team,
                project,
                scope,
                synced_at,
                last_error,
                default_sprint,
                sprints,
            });
        }
        Ok(out)
    }

    fn types_of(conn: &Connection, project: &str) -> rusqlite::Result<BTreeMap<String, TypeInfo>> {
        let mut stmt = conn.prepare(
            "SELECT name, ref_name, color, icon_svg, states_json FROM azdo_board_types WHERE project = ?1",
        )?;
        let rows = stmt.query_map([project], |r| {
            let states: String = r.get(4)?;
            Ok((
                r.get::<_, String>(0)?,
                TypeInfo {
                    ref_name: r.get(1)?,
                    color: r.get(2)?,
                    icon_svg: r.get(3)?,
                    states: serde_json::from_str(&states).unwrap_or(Value::Array(Vec::new())), // silent-ok: a bad states list reads as none
                },
            ))
        })?;
        rows.collect()
    }

    /// One sprint's swimlanes, or `None` for an unknown scope/sprint.
    pub fn sprint_board(&self, scope: &str, iteration_id: &str) -> Option<SprintBoard> {
        self.sprint_board_at(scope, iteration_id, chrono::Local::now().date_naive())
    }

    /// [`Self::sprint_board`] with `today` given.
    pub fn sprint_board_at(
        &self,
        scope: &str,
        iteration_id: &str,
        today: NaiveDate,
    ) -> Option<SprintBoard> {
        let sprint = self
            .tree_at(today)
            .into_iter()
            .find(|s| s.scope == scope)?
            .sprints
            .into_iter()
            .find(|s| s.iteration_id == iteration_id)?;
        match self.read_board(scope, iteration_id) {
            Ok(Some((columns, rows, types))) => Some(SprintBoard {
                scope: scope.to_owned(),
                sprint,
                columns,
                rows,
                types,
            }),
            Ok(None) => None,
            Err(e) => {
                tracing::warn!(target: "bot::work", op = "work-board: board", scope, iteration_id, error = %e, "work-board: store read failed");
                None
            }
        }
    }

    #[allow(clippy::type_complexity)]
    fn read_board(
        &self,
        scope: &str,
        iteration_id: &str,
    ) -> rusqlite::Result<Option<(Vec<ColumnTotal>, Vec<BoardRow>, BTreeMap<String, TypeInfo>)>>
    {
        let conn = self.db.conn();
        let Some((project, columns_json)): Option<(String, String)> = conn
            .query_row(
                "SELECT project, columns_json FROM azdo_board_scopes WHERE scope = ?1",
                [scope],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
        else {
            return Ok(None);
        };
        let types = Self::types_of(&conn, &project)?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {CARD_COLUMNS}, m.role FROM azdo_board_members m JOIN azdo_board_items i ON i.id = m.item_id
             WHERE m.scope = ?1 AND m.iteration_id = ?2"
        ))?;
        let mut cards: Vec<Card> = stmt
            .query_map(params![scope, iteration_id], |r| {
                let fields: String = r.get(12)?;
                let sum = serde_json::from_str::<Value>(&fields)
                    .ok() // silent-ok: a bad fields blob only loses the sum
                    .and_then(|f| opt_float(&f[self.sum_field.as_str()]));
                Ok(Card {
                    id: r.get(0)?,
                    work_item_type: r.get(1)?,
                    title: r.get(2)?,
                    state: r.get(3)?,
                    assigned_name: r.get(4)?,
                    remaining_work: r.get(5)?,
                    effort: r.get(6)?,
                    tags: r.get(7)?,
                    priority: r.get(8)?,
                    web_url: r.get(9)?,
                    parent_id: r.get(10)?,
                    rank: r.get(11)?,
                    sum,
                    assigned_mail: r.get(13)?,
                    area_path: r.get(14)?,
                    role: r.get(15)?,
                    mine: false,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        drop(stmt);
        drop(conn);
        for c in &mut cards {
            c.mine = c.role == MINE
                || (!self.assignee.is_empty()
                    && c.assigned_mail.eq_ignore_ascii_case(&self.assignee));
        }
        cards.sort_by(|a, b| {
            (a.rank.is_none(), a.rank.unwrap_or(0.0), a.id)
                .partial_cmp(&(b.rank.is_none(), b.rank.unwrap_or(0.0), b.id))
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        let members: HashSet<i64> = cards.iter().map(|c| c.id).collect();
        // Rows: parents + mine whose parent is not on this board; cards: mine under a row.
        let mut row_ids: HashSet<i64> = cards
            .iter()
            .filter(|c| c.role == PARENT || c.parent_id.is_none_or(|p| !members.contains(&p)))
            .map(|c| c.id)
            .collect();
        // A mine card whose parent is itself a card (no row) becomes a row, so nothing hides.
        let orphans: Vec<i64> = cards
            .iter()
            .filter(|c| !row_ids.contains(&c.id))
            .filter(|c| c.parent_id.is_none_or(|p| !row_ids.contains(&p)))
            .map(|c| c.id)
            .collect();
        row_ids.extend(orphans);
        let columns = parse_columns(&columns_json);
        let cats: HashMap<String, HashMap<String, String>> = types
            .iter()
            .map(|(name, t)| (name.clone(), categories(&t.states.to_string())))
            .collect();
        let category = |kind: &str, state: &str| {
            cats.get(kind)
                .and_then(|m| m.get(state))
                .filter(|c| !c.is_empty())
                .cloned()
        };
        let place = |card: &Card| -> usize {
            if let Some(i) = columns.iter().position(|c| {
                c.mappings
                    .iter()
                    .any(|(t, s)| t == &card.work_item_type && s == &card.state)
            }) {
                return i;
            }
            let wanted = category(&card.work_item_type, &card.state);
            let by_category = wanted.as_ref().and_then(|want| {
                columns.iter().position(|c| {
                    c.mappings
                        .iter()
                        .any(|(t, s)| category(t, s).as_ref() == Some(want))
                })
            });
            let index = by_category.unwrap_or(0);
            let key = (card.work_item_type.clone(), card.state.clone());
            if self
                .warned
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(key)
            {
                tracing::warn!(
                    target: "bot::work",
                    work_item_type = %card.work_item_type,
                    state = %card.state,
                    column = %columns[index].name,
                    "work-board: state not mapped"
                );
            }
            index
        };
        let mut totals = vec![0.0; columns.len()];
        let mut rows: Vec<BoardRow> = cards
            .iter()
            .filter(|c| row_ids.contains(&c.id))
            .map(|c| BoardRow {
                item: c.clone(),
                total: 0.0,
                cells: vec![Vec::new(); columns.len()],
            })
            .collect();
        for card in cards.iter().filter(|c| !row_ids.contains(&c.id)) {
            let Some(row) = rows.iter_mut().find(|r| Some(r.item.id) == card.parent_id) else {
                continue;
            };
            let col = place(card);
            let value = card.sum.unwrap_or(0.0);
            row.total += value;
            totals[col] += value;
            row.cells[col].push(card.clone());
        }
        let columns = columns
            .iter()
            .zip(totals)
            .map(|(c, total)| ColumnTotal {
                name: c.name.clone(),
                total,
            })
            .collect();
        Ok(Some((columns, rows, types)))
    }

    /// One item with its fields, relations, comments (newest first) and type layout.
    pub fn item(&self, id: i64) -> Option<ItemDetail> {
        self.read_item(id).unwrap_or_else(|e| {
            tracing::warn!(target: "bot::work", op = "work-board: item", id, error = %e, "work-board: store read failed");
            None
        })
    }

    fn read_item(&self, id: i64) -> rusqlite::Result<Option<ItemDetail>> {
        let conn = self.db.conn();
        let row = conn
            .query_row(
                "SELECT id, rev, project, work_item_type, title, state, reason, assigned_name, assigned_mail,
                    area_path, iteration_path, parent_id, tags, priority, severity, remaining_work, effort,
                    comment_count, changed_date, changed_by, web_url, fields_json, relations_json
                 FROM azdo_board_items WHERE id = ?1",
                [id],
                |r| {
                    Ok((
                        ItemHeader {
                            id: r.get(0)?,
                            rev: r.get(1)?,
                            project: r.get(2)?,
                            work_item_type: r.get(3)?,
                            title: r.get(4)?,
                            state: r.get(5)?,
                            reason: r.get(6)?,
                            assigned_name: r.get(7)?,
                            assigned_mail: r.get(8)?,
                            area_path: r.get(9)?,
                            iteration_path: r.get(10)?,
                            parent_id: r.get(11)?,
                            tags: r.get(12)?,
                            priority: r.get(13)?,
                            severity: r.get(14)?,
                            remaining_work: r.get(15)?,
                            effort: r.get(16)?,
                            comment_count: r.get(17)?,
                            changed_date: r.get(18)?,
                            changed_by: r.get(19)?,
                            web_url: r.get(20)?,
                        },
                        r.get::<_, String>(21)?,
                        r.get::<_, String>(22)?,
                    ))
                },
            )
            .optional()?;
        let Some((header, fields, relations)) = row else {
            return Ok(None);
        };
        let mut lookup = conn
            .prepare("SELECT title, state, work_item_type FROM azdo_board_items WHERE id = ?1")?;
        let mut views = Vec::new();
        // silent-ok: a bad relations blob reads as none
        for r in serde_json::from_str::<Vec<Value>>(&relations).unwrap_or_default() {
            let target = opt_int(&r["id"]);
            let synced: Option<(String, String, String)> = match target {
                Some(t) => lookup
                    .query_row([t], |x| Ok((x.get(0)?, x.get(1)?, x.get(2)?)))
                    .optional()?,
                None => None,
            };
            views.push(RelationView {
                rel: r["rel"].as_str().unwrap_or("").to_owned(),
                name: r["name"].as_str().unwrap_or("").to_owned(),
                id: target,
                url: r["url"].as_str().unwrap_or("").to_owned(),
                title: synced.as_ref().map(|s| s.0.clone()),
                state: synced.as_ref().map(|s| s.1.clone()),
                work_item_type: synced.map(|s| s.2),
            });
        }
        drop(lookup);
        let mut stmt = conn.prepare(
            "SELECT comment_id, author_name, author_mail, created_date, modified_date, html
             FROM azdo_board_comments WHERE item_id = ?1 ORDER BY created_date DESC, comment_id DESC",
        )?;
        let comments = stmt
            .query_map([id], |r| {
                Ok(CommentRow {
                    comment_id: r.get(0)?,
                    author_name: r.get(1)?,
                    author_mail: r.get(2)?,
                    created_date: r.get(3)?,
                    modified_date: r.get(4)?,
                    html: r.get(5)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        drop(stmt);
        let layout: String = conn
            .query_row(
                "SELECT layout_json FROM azdo_board_types WHERE project = ?1 AND name = ?2",
                params![header.project, header.work_item_type],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or_default(); // silent-ok: Option, an unsynced type means the generic layout
        let type_info = Self::types_of(&conn, &header.project)?.remove(&header.work_item_type);
        Ok(Some(ItemDetail {
            fields: serde_json::from_str(&fields).unwrap_or(Value::Null), // silent-ok: a bad blob reads as null
            header,
            relations: views,
            comments,
            layout,
            type_info,
        }))
    }
}
