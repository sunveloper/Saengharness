//! Due times of the bot's periodic loops (`loop_runs` in bot.db, docs/architecture.md), so a
//! restart neither re-runs a loop early nor resets its wait. First user: the gate reminder.

use common::store::Db;

use rusqlite::{Connection, OptionalExtension, params};

pub const SCHEMA: &str = "CREATE TABLE loop_runs (
    name TEXT PRIMARY KEY,
    last_run INTEGER NOT NULL
);";

pub struct LoopRuns {
    db: Db,
}

impl LoopRuns {
    /// `conn` must carry [`crate::MIGRATIONS`].
    pub fn new(conn: Connection) -> Self {
        Self { db: Db::new(conn) }
    }

    /// Seconds until loop `name` is due again: 0 when it never ran; never more than `interval`
    /// (a clock moved back). An unreadable row reads as due now.
    pub fn wait_s(&self, name: &str, interval: i64, now: i64) -> i64 {
        self.last(name)
            .map_or(0, |last| (last + interval - now).clamp(0, interval))
    }

    /// When loop `name` last ran; `None` when never (or the row is unreadable: WARN).
    pub fn last(&self, name: &str) -> Option<i64> {
        let conn = self.db.conn();
        conn.query_row(
            "SELECT last_run FROM loop_runs WHERE name = ?1",
            [name],
            |row| row.get(0),
        )
        .optional()
        .unwrap_or_else(|error| {
            tracing::warn!(loop_name = name, %error, "loop_runs: read failed; due now");
            None
        })
    }

    /// Loop `name` ran at `now`.
    pub fn mark(&self, name: &str, now: i64) {
        let conn = self.db.conn();
        if let Err(error) = conn.execute(
            "INSERT INTO loop_runs (name, last_run) VALUES (?1, ?2)
             ON CONFLICT(name) DO UPDATE SET last_run = excluded.last_run",
            params![name, now],
        ) {
            tracing::warn!(loop_name = name, %error, "loop_runs: run not saved");
        }
    }
}
