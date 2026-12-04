//! Crash-recovery pending markers: a `pending_jobs` row per job; [`SCHEMA`]
//! is a `crate::MIGRATIONS` step.

use common::store::Db;

use rusqlite::{Connection, OptionalExtension, Row, params};

/// One migration step creating the table.
pub const SCHEMA: &str = "CREATE TABLE pending_jobs (
    job_id TEXT PRIMARY KEY,
    channel_id INTEGER NOT NULL,
    backend TEXT NOT NULL,
    prompt TEXT NOT NULL,
    message_id INTEGER,
    connecting_message_id INTEGER,
    output_file TEXT NOT NULL,
    error_file TEXT NOT NULL,
    pid INTEGER,
    cli_image TEXT,
    started_at REAL NOT NULL
);";

/// The step that adds [`Marker::kind`] (`bot::MIGRATIONS`); older rows read as owner turns.
pub const KIND_SCHEMA: &str =
    "ALTER TABLE pending_jobs ADD COLUMN kind TEXT NOT NULL DEFAULT 'owner';";

/// The pending marker record.
#[derive(Debug, Clone, PartialEq)]
pub struct Marker {
    pub job_id: String,
    pub channel_id: u64,
    pub backend: String,
    pub prompt: String,
    pub message_id: Option<u64>,
    pub connecting_message_id: Option<u64>,
    pub output_file: String,
    pub error_file: String,
    /// Set by [`Pending::update_pid`] once the CLI spawned.
    pub pid: Option<u32>,
    pub cli_image: Option<String>,
    /// Unix seconds ([`now`]).
    pub started_at: f64,
    /// What started the job: a recovered run keeps its watchdog cap (ROADMAP §5.2).
    pub kind: crate::dispatch::TurnKind,
}

/// Unix seconds, the `started_at` clock.
pub use common::clock::secs_f64 as now;

pub struct Pending {
    db: Db,
}

impl Pending {
    pub fn new(conn: Connection) -> Self {
        Self { db: Db::new(conn) }
    }

    /// `_write_pending_marker`; a second write for the same job replaces it.
    pub fn write(&self, marker: &Marker) -> rusqlite::Result<()> {
        let channel = to_i64(marker.channel_id)?;
        let message = marker.message_id.map(to_i64).transpose()?;
        let connecting = marker.connecting_message_id.map(to_i64).transpose()?;
        let result = common::store::write(&mut self.db.conn(), |tx| {
            tx.execute(
                "INSERT OR REPLACE INTO pending_jobs (job_id, channel_id, backend, prompt, \
                 message_id, connecting_message_id, output_file, error_file, pid, cli_image, \
                 started_at, kind) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                params![
                    marker.job_id,
                    channel,
                    marker.backend,
                    marker.prompt,
                    message,
                    connecting,
                    marker.output_file,
                    marker.error_file,
                    marker.pid,
                    marker.cli_image,
                    marker.started_at,
                    marker.kind.as_str(),
                ],
            )
            .map(drop)
        });
        match &result {
            Ok(()) => tracing::info!(
                job = %marker.job_id,
                channel = marker.channel_id,
                backend = %marker.backend,
                len = marker.prompt.chars().count(),
                "pending: marker written"
            ),
            Err(e) => {
                tracing::warn!(job = %marker.job_id, error = %e, "pending: marker not written")
            }
        }
        result
    }

    /// `_update_pending_marker_pid`; `false` when no marker exists for `job_id`.
    pub fn update_pid(&self, job_id: &str, pid: u32, cli_image: &str) -> rusqlite::Result<bool> {
        let result = common::store::write(&mut self.db.conn(), |tx| {
            tx.execute(
                "UPDATE pending_jobs SET pid = ?2, cli_image = ?3 WHERE job_id = ?1",
                params![job_id, pid, cli_image],
            )
        })
        .map(|rows| rows > 0);
        match &result {
            Ok(true) => {
                tracing::info!(job = job_id, pid, path = cli_image, "pending: pid recorded")
            }
            Ok(false) => tracing::warn!(
                job = job_id,
                pid,
                reason = "no marker",
                "pending: pid not recorded"
            ),
            Err(e) => tracing::warn!(job = job_id, pid, error = %e, "pending: pid not recorded"),
        }
        result
    }

    /// The kind of `job_id`'s marker; `None` = no marker (a side turn) or the read failed
    /// (logged): the run gets the normal watchdog caps.
    pub fn kind(&self, job_id: &str) -> Option<crate::dispatch::TurnKind> {
        let read = self
            .db
            .conn()
            .query_row(
                "SELECT kind FROM pending_jobs WHERE job_id = ?1",
                [job_id],
                |row| row.get::<_, String>(0),
            )
            .optional();
        match read {
            Ok(kind) => kind.map(|k| crate::dispatch::TurnKind::parse(&k)),
            Err(e) => {
                tracing::warn!(job = job_id, error = %e, outcome = "normal caps", "pending: kind not read");
                None
            }
        }
    }

    /// The thread of `job_id`'s marker; `None` = no marker or the read failed (logged).
    pub fn channel(&self, job_id: &str) -> Option<u64> {
        let read = self
            .db
            .conn()
            .query_row(
                "SELECT channel_id FROM pending_jobs WHERE job_id = ?1",
                [job_id],
                |row| row.get::<_, i64>(0),
            )
            .optional();
        match read {
            Ok(channel) => channel.map(|c| c as u64),
            Err(e) => {
                tracing::warn!(job = job_id, error = %e, outcome = "no channel", "pending: channel not read");
                None
            }
        }
    }

    /// `_delete_pending_marker`; missing is fine.
    pub fn delete(&self, job_id: &str) -> rusqlite::Result<()> {
        let result = common::store::write(&mut self.db.conn(), |tx| {
            tx.execute("DELETE FROM pending_jobs WHERE job_id = ?1", [job_id])
                .map(drop)
        });
        match &result {
            Ok(()) => tracing::info!(job = job_id, "pending: marker deleted"),
            Err(e) => tracing::warn!(job = job_id, error = %e, "pending: marker not deleted"),
        }
        result
    }

    /// `_load_pending_markers`, oldest first; a bad row is logged and skipped.
    pub fn load_all(&self) -> Vec<Marker> {
        let conn = self.db.conn();
        let rows = conn
            .prepare(
                "SELECT job_id, channel_id, backend, prompt, message_id, connecting_message_id, \
                 output_file, error_file, pid, cli_image, started_at, kind FROM pending_jobs \
                 ORDER BY started_at, job_id",
            )
            .and_then(|mut stmt| {
                stmt.query_map([], decode)
                    .map(|rows| rows.collect::<Vec<_>>())
            });
        match rows {
            Ok(rows) => {
                let markers: Vec<Marker> = rows
                    .into_iter()
                    .filter_map(|row| {
                        row.map_err(|err| {
                            tracing::warn!(error = %err, "pending: bad marker row skipped");
                        })
                        .ok()
                    })
                    .collect();
                tracing::info!(count = markers.len(), "pending: markers loaded");
                markers
            }
            Err(err) => {
                tracing::warn!(error = %err, "pending: markers not read, recovering none");
                Vec::new()
            }
        }
    }
}

fn to_i64(value: u64) -> rusqlite::Result<i64> {
    i64::try_from(value).map_err(|err| rusqlite::Error::ToSqlConversionFailure(Box::new(err)))
}

fn decode(row: &Row<'_>) -> rusqlite::Result<Marker> {
    // Stored by `write` from u64 via `to_i64`, so the casts round-trip.
    Ok(Marker {
        job_id: row.get(0)?,
        channel_id: row.get::<_, i64>(1)? as u64,
        backend: row.get(2)?,
        prompt: row.get(3)?,
        message_id: row.get::<_, Option<i64>>(4)?.map(|v| v as u64),
        connecting_message_id: row.get::<_, Option<i64>>(5)?.map(|v| v as u64),
        output_file: row.get(6)?,
        error_file: row.get(7)?,
        pid: row.get(8)?,
        cli_image: row.get(9)?,
        started_at: row.get(10)?,
        kind: crate::dispatch::TurnKind::parse(&row.get::<_, String>(11)?),
    })
}
