//! Feature usage counter (`feature_usage` in bot.db, docs/feature-usage.md): one row per local
//! day and feature name, so `saengharness diag usage` can show what the owner never uses. Names:
//! `cmd:!<command>`, `short:<key>`, `click:<kind>[:<action>]`, `backend:<name>`, `tool:<name>`.
//! Counting never fails a turn: a lost write is a WARN.

use common::store::Db;
use std::fmt::Write as _;
use std::sync::OnceLock;

use rusqlite::{Connection, params};

pub const SCHEMA: &str = "CREATE TABLE feature_usage (
    day TEXT NOT NULL,
    name TEXT NOT NULL,
    count INTEGER NOT NULL,
    first INTEGER NOT NULL,
    last INTEGER NOT NULL,
    PRIMARY KEY (day, name)
);";

/// One feature's total over the report window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub name: String,
    pub count: i64,
    /// Local `YYYY-MM-DD` of the first and last hit in the window.
    pub first_day: String,
    pub last_day: String,
}

pub struct FeatureUsage {
    db: Db,
}

impl FeatureUsage {
    pub fn new(conn: Connection) -> Self {
        Self { db: Db::new(conn) }
    }

    pub fn hit_at(&self, name: &str, now: i64) {
        let conn = self.db.conn();
        if let Err(error) = conn.execute(
            "INSERT INTO feature_usage (day, name, count, first, last)
             VALUES (date(?2, 'unixepoch', 'localtime'), ?1, 1, ?2, ?2)
             ON CONFLICT(day, name) DO UPDATE SET count = count + 1, last = excluded.last",
            params![name, now],
        ) {
            tracing::warn!(feature = name, %error, "feature-usage: hit not saved");
        }
    }

    /// Totals for days on or after the local day of `since`, least used first.
    pub fn rows(&self, since: i64) -> Vec<Row> {
        let conn = self.db.conn();
        let query = |conn: &Connection| -> rusqlite::Result<Vec<Row>> {
            let mut stmt = conn.prepare(
                "SELECT name, SUM(count), date(MIN(first), 'unixepoch', 'localtime'),
                        date(MAX(last), 'unixepoch', 'localtime')
                 FROM feature_usage WHERE day >= date(?1, 'unixepoch', 'localtime')
                 GROUP BY name ORDER BY SUM(count), name",
            )?;
            stmt.query_map(params![since], |r| {
                Ok(Row {
                    name: r.get(0)?,
                    count: r.get(1)?,
                    first_day: r.get(2)?,
                    last_day: r.get(3)?,
                })
            })?
            .collect()
        };
        query(&conn).unwrap_or_else(|error| {
            tracing::warn!(%error, "feature-usage: read failed");
            Vec::new()
        })
    }

    /// Local day of the first hit ever recorded; `None` before any hit.
    pub fn first_day(&self) -> Option<String> {
        let conn = self.db.conn();
        conn.query_row(
            "SELECT date(MIN(first), 'unixepoch', 'localtime') FROM feature_usage",
            [],
            |r| r.get(0),
        )
        .ok()
        .flatten()
    }
}

/// Names that should show up in the never-used list even before their first hit.
pub fn known() -> Vec<String> {
    let commands = crate::dispatch::command_names().map(|c| format!("cmd:{c}"));
    let shorthands = crate::dispatch::SHORTHANDS
        .iter()
        .map(|s| format!("short:{s}"));
    let backends = crate::dispatch::BACKENDS
        .iter()
        .map(|b| format!("backend:{b}"));
    commands.chain(shorthands).chain(backends).collect()
}

/// `click:<kind>` for a bot button id, plus `:<action>` when the second segment is a word (a
/// dashboard action), never an id. `None` for another bot's id.
pub fn click_name(custom_id: &str) -> Option<String> {
    let rest = custom_id.strip_prefix(crate::cards::PREFIX)?;
    let mut parts = rest.split(':');
    let kind = parts.next().filter(|k| !k.is_empty())?;
    let word = |s: &&str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_lowercase() || b == b'_');
    Some(match parts.next().filter(word) {
        Some(action) => format!("click:{kind}:{action}"),
        None => format!("click:{kind}"),
    })
}

/// The `diag usage` report: used features least first, then the known names with no hit.
pub fn render(rows: &[Row], known: &[String], days: i64, first_day: Option<&str>) -> String {
    let mut out = String::new();
    let Some(first) = first_day else {
        out.push_str("feature-usage: no hits recorded yet\n");
        return out;
    };
    // silent-ok: writeln! into a String cannot fail
    let _ = writeln!(
        out,
        "feature usage, last {days} days (counting since {first})"
    );
    // silent-ok: writeln! into a String cannot fail
    let _ = writeln!(out, "{:>7}  {:<10}  name", "count", "last");
    for row in rows {
        // silent-ok: writeln! into a String cannot fail
        let _ = writeln!(out, "{:>7}  {:<10}  {}", row.count, row.last_day, row.name);
    }
    let never: Vec<&String> = known
        .iter()
        .filter(|k| !rows.iter().any(|r| &r.name == *k))
        .collect();
    // silent-ok: writeln! into a String cannot fail
    let _ = writeln!(out, "never used in {days} days ({}):", never.len());
    for name in never {
        // silent-ok: writeln! into a String cannot fail
        let _ = writeln!(out, "  {name}");
    }
    out
}

static GLOBAL: OnceLock<FeatureUsage> = OnceLock::new();

/// Makes [`hit`] count into `usage`; the first install wins.
pub fn install(usage: FeatureUsage) {
    if GLOBAL.set(usage).is_err() {
        tracing::warn!("feature-usage: already installed, kept the first");
    }
}

/// Counts one use of `name` now; a no-op until [`install`].
pub fn hit(name: &str) {
    if let Some(usage) = GLOBAL.get() {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs() as i64);
        usage.hit_at(name, now);
    }
}
