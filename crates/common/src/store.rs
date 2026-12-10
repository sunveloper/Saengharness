//! Store: SQLite open (WAL, busy timeout) and per-crate `schema_version` migrations.
//! Every transaction that may write is `BEGIN IMMEDIATE`: a DEFERRED read-then-write fails at
//! once with `database is locked`, because the busy timeout never runs while the connection
//! holds a read snapshot.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use rusqlite::ffi::ErrorCode;
use rusqlite::{Connection, OpenFlags, OptionalExtension, Transaction, TransactionBehavior};

/// Set on every connection; nominal (5 s gave up after 5.5 s on Windows).
pub const BUSY_TIMEOUT: Duration = Duration::from_secs(5);
/// Runs of one busy-retried operation: [`write`]'s whole transaction.
pub const WRITE_ATTEMPTS: usize = 3;

const SCHEMA_TABLE: &str =
    "CREATE TABLE IF NOT EXISTS schema_version (crate TEXT PRIMARY KEY, version INTEGER NOT NULL);";

/// One crate's forward-only schema: `steps[i]` moves the crate from version `i` to `i + 1`.
#[derive(Debug, Clone, Copy)]
pub struct Migrations {
    pub crate_name: &'static str,
    pub steps: &'static [&'static str],
}

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("{}: {source}", path.display())]
    Io { path: PathBuf, source: io::Error },
    #[error("{}: {source}", path.display())]
    Sqlite {
        path: PathBuf,
        source: rusqlite::Error,
    },
    #[error("{}: journal_mode is {mode}, not wal", path.display())]
    NotWal { path: PathBuf, mode: String },
    #[error(
        "{}: {crate_name} schema version {found} is newer than this build's {known} — run a newer saengharness",
        path.display()
    )]
    TooNew {
        path: PathBuf,
        crate_name: &'static str,
        found: i64,
        known: i64,
    },
    #[error("{}: {crate_name} migration to version {version} failed: {source}", path.display())]
    Migration {
        path: PathBuf,
        crate_name: &'static str,
        version: usize,
        source: rusqlite::Error,
    },
}

/// Opens `path` (creating its dir), sets busy timeout, WAL, `synchronous=NORMAL`,
/// `foreign_keys=ON` and IMMEDIATE as the `transaction()` default, then brings each crate's
/// schema up to date in one IMMEDIATE transaction per crate.
pub fn open(path: &Path, migrations: &[Migrations]) -> Result<Connection, StoreError> {
    if let Some(dir) = path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
        fs::create_dir_all(dir).map_err(|source| StoreError::Io {
            path: dir.to_path_buf(),
            source,
        })?;
    }
    let sqlite = |source| StoreError::Sqlite {
        path: path.to_path_buf(),
        source,
    };
    let mut conn = Connection::open(path).map_err(sqlite)?;
    conn.busy_timeout(BUSY_TIMEOUT).map_err(sqlite)?;
    // The WAL switch reads the header, then upgrades to a write lock (sqlite3BtreeSetVersion);
    // SQLite skips the busy handler on that upgrade, so a second connection switching a fresh
    // file at the same time gets SQLITE_BUSY at once. Reruns back-to-back all lose while the
    // first one still holds the lock (confirmed: 3 instant attempts failed ~1 in 20 runs), so
    // sleep between reruns until BUSY_TIMEOUT has passed; then WAL is already set.
    let started = Instant::now();
    let mut attempt = 0u32;
    let mode: String = loop {
        match conn.query_row("PRAGMA journal_mode=WAL", [], |row| row.get(0)) {
            Err(err) if is_busy(&err) && started.elapsed() < BUSY_TIMEOUT => {
                attempt += 1;
                tracing::warn!(
                    op = "store.open",
                    step = "wal",
                    attempt,
                    error = %err,
                    "store: database busy, retrying"
                );
                thread::sleep(Duration::from_millis(u64::from(attempt.min(20)) * 5));
            }
            Ok(mode) => break mode,
            Err(err) => {
                tracing::error!(op = "store.open", step = "wal", path = %path.display(), attempt, error = %err, "store: open failed");
                return Err(sqlite(err));
            }
        }
    };
    if !mode.eq_ignore_ascii_case("wal") {
        return Err(StoreError::NotWal {
            path: path.to_path_buf(),
            mode,
        });
    }
    conn.execute_batch(
        "PRAGMA synchronous=NORMAL; PRAGMA foreign_keys=ON; PRAGMA journal_size_limit=4194304;",
    )
    .map_err(sqlite)?;
    conn.set_transaction_behavior(TransactionBehavior::Immediate);
    for crate_migrations in migrations {
        migrate(path, &mut conn, crate_migrations)?;
    }
    tracing::info!(
        path = %path.display(),
        count = migrations.len(),
        "store: opened"
    );
    Ok(conn)
}

/// A store's one connection behind a mutex (ROADMAP §5.8). [`Db::conn`] is poison-tolerant: a
/// panic while another caller held the lock leaves the connection usable (SQLite rolled back
/// any open transaction when its guard dropped).
pub struct Db(Mutex<Connection>);

impl Db {
    pub fn new(conn: Connection) -> Self {
        Self(Mutex::new(conn))
    }

    /// [`open`] wrapped in a [`Db`].
    pub fn open(path: &Path, migrations: &[Migrations]) -> Result<Self, StoreError> {
        open(path, migrations).map(Self::new)
    }

    /// Locks the connection; the guard holds the lock until dropped.
    pub fn conn(&self) -> MutexGuard<'_, Connection> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Opens an existing `path` read-only (`diag thread`): no dir, no WAL switch, no migration;
/// busy timeout set. A missing file is an error.
pub fn open_read_only(path: &Path) -> Result<Connection, StoreError> {
    let sqlite = |source| StoreError::Sqlite {
        path: path.to_path_buf(),
        source,
    };
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = Connection::open_with_flags(path, flags).map_err(sqlite)?;
    conn.busy_timeout(BUSY_TIMEOUT).map_err(sqlite)?;
    tracing::info!(path = %path.display(), "store: opened read-only");
    Ok(conn)
}

fn migrate(path: &Path, conn: &mut Connection, migrations: &Migrations) -> Result<(), StoreError> {
    let sqlite = |source| StoreError::Sqlite {
        path: path.to_path_buf(),
        source,
    };
    let Migrations { crate_name, steps } = *migrations;
    let tx = conn.transaction().map_err(sqlite)?;
    tx.execute_batch(SCHEMA_TABLE).map_err(sqlite)?;
    let found: i64 = tx
        .query_row(
            "SELECT version FROM schema_version WHERE crate = ?1",
            [crate_name],
            |row| row.get(0),
        )
        .optional()
        .map_err(sqlite)?
        .unwrap_or(0);
    let known = steps.len() as i64;
    if found > known {
        return Err(StoreError::TooNew {
            path: path.to_path_buf(),
            crate_name,
            found,
            known,
        });
    }
    if found == known {
        return Ok(());
    }
    // A negative (corrupt) version reruns every step; the first one that exists fails.
    let applied = usize::try_from(found).unwrap_or(0);
    // Rows the steps rewrote (a data backfill logs its count once, on this line).
    let changes_before = tx.total_changes();
    for (index, step) in steps.iter().enumerate().skip(applied) {
        tx.execute_batch(step)
            .map_err(|source| StoreError::Migration {
                path: path.to_path_buf(),
                crate_name,
                version: index + 1,
                source,
            })?;
    }
    let rows = tx.total_changes() - changes_before;
    tx.execute(
        "INSERT INTO schema_version (crate, version) VALUES (?1, ?2)
         ON CONFLICT (crate) DO UPDATE SET version = excluded.version",
        (crate_name, known),
    )
    .map_err(sqlite)?;
    tx.commit().map_err(sqlite)?;
    tracing::info!(
        path = %path.display(),
        crate_name,
        from = found,
        to = known,
        rows,
        "store: migrated"
    );
    Ok(())
}

/// Runs `f` in a `BEGIN IMMEDIATE` transaction and commits. While SQLite answers busy
/// (extended codes 5 and 517) it rolls back and reruns the whole transaction, up to
/// [`WRITE_ATTEMPTS`] times; any other error rolls back and returns.
pub fn write<T>(
    conn: &mut Connection,
    mut f: impl FnMut(&Transaction<'_>) -> rusqlite::Result<T>,
) -> rusqlite::Result<T> {
    retry_busy(|| {
        let tx = Transaction::new(conn, TransactionBehavior::Immediate)?;
        let value = f(&tx)?;
        tx.commit()?;
        Ok(value)
    })
}

/// Reruns `run` while SQLite answers busy, up to [`WRITE_ATTEMPTS`] runs in all.
fn retry_busy<T>(mut run: impl FnMut() -> rusqlite::Result<T>) -> rusqlite::Result<T> {
    let mut attempt = 1;
    loop {
        match run() {
            Err(err) if attempt < WRITE_ATTEMPTS && is_busy(&err) => {
                tracing::warn!(
                    attempt,
                    max = WRITE_ATTEMPTS,
                    error = %err,
                    "store: database busy, retrying"
                );
                attempt += 1;
            }
            done => return done,
        }
    }
}

fn is_busy(err: &rusqlite::Error) -> bool {
    err.sqlite_error_code() == Some(ErrorCode::DatabaseBusy)
}
