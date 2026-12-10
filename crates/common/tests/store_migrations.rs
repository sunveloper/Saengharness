//! `store::open` pragmas and per-crate migrations, `store::write` locking and retries.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Barrier};
use std::thread;
use std::time::Duration;

use rusqlite::ffi::{self, ErrorCode};
use rusqlite::{Connection, OptionalExtension};

use common::store::{self, Migrations, WRITE_ATTEMPTS};

/// No `IF NOT EXISTS`: running a step twice fails.
const ALPHA: Migrations = Migrations {
    crate_name: "alpha",
    steps: &[
        "CREATE TABLE one (n INTEGER NOT NULL);",
        "CREATE TABLE two (n INTEGER NOT NULL);",
    ],
};

fn db() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("data").join("saengharness.db");
    (dir, path)
}

fn version(path: &Path, crate_name: &str) -> Option<i64> {
    let conn = Connection::open(path).unwrap();
    conn.query_row(
        "SELECT version FROM schema_version WHERE crate = ?1",
        [crate_name],
        |row| row.get(0),
    )
    .optional()
    .unwrap_or(None)
}

fn has_table(conn: &Connection, name: &str) -> bool {
    conn.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
        [name],
        |row| row.get::<_, i64>(0),
    )
    .unwrap()
        == 1
}

fn busy(code: i32) -> rusqlite::Error {
    rusqlite::Error::SqliteFailure(ffi::Error::new(code), None)
}

#[test]
fn fresh_db_gets_every_step() {
    let (_dir, path) = db();
    let conn = store::open(&path, &[ALPHA]).unwrap();
    assert!(has_table(&conn, "one") && has_table(&conn, "two"));
    assert_eq!(version(&path, "alpha"), Some(2));
}

#[test]
fn reopening_applies_nothing() {
    let (_dir, path) = db();
    store::open(&path, &[ALPHA])
        .unwrap()
        .execute("INSERT INTO one (n) VALUES (7)", [])
        .unwrap();
    let conn = store::open(&path, &[ALPHA]).unwrap();
    let kept: i64 = conn
        .query_row("SELECT n FROM one", [], |r| r.get(0))
        .unwrap();
    assert_eq!(kept, 7);
    assert_eq!(version(&path, "alpha"), Some(2));
    drop(conn);

    const LONGER: Migrations = Migrations {
        crate_name: "alpha",
        steps: &[ALPHA.steps[0], ALPHA.steps[1], "CREATE TABLE three (n);"],
    };
    let conn = store::open(&path, &[LONGER]).unwrap();
    assert!(has_table(&conn, "three"));
    assert_eq!(version(&path, "alpha"), Some(3));
}

/// A data step (the Anvil key backfill, owner 2026-11-05) logs how many rows it rewrote, once, on
/// the `store: migrated` line; schema-only steps log 0.
#[test]
fn the_migrated_line_counts_the_rows_the_steps_rewrote() {
    use std::sync::Mutex;
    use tracing_subscriber::layer::SubscriberExt;

    #[derive(Clone, Default)]
    struct Rows(Arc<Mutex<Vec<String>>>);
    struct Visit<'a>(&'a mut Option<String>);
    impl tracing::field::Visit for Visit<'_> {
        fn record_debug(&mut self, _: &tracing::field::Field, _: &dyn std::fmt::Debug) {}
        fn record_u64(&mut self, field: &tracing::field::Field, value: u64) {
            if field.name() == "rows" {
                *self.0 = Some(value.to_string());
            }
        }
    }
    impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for Rows {
        fn on_event(
            &self,
            event: &tracing::Event<'_>,
            _: tracing_subscriber::layer::Context<'_, S>,
        ) {
            let mut rows = None;
            event.record(&mut Visit(&mut rows));
            self.0
                .lock()
                .unwrap()
                .push(rows.unwrap_or_else(|| "-".into()));
        }
    }

    let (_dir, path) = db();
    let rows = Rows::default();
    // A parallel test thread that first hits a `store:` callsite while only this thread has a
    // scoped subscriber registers it against its own (none) default and caches Interest::never
    // for every thread. A registered global dispatcher makes each registration consult it too
    // (sometimes), and registering it rebuilds the cache for callsites already poisoned.
    // Err = another test installed one already, which is just as good.
    let _ = tracing::subscriber::set_global_default(tracing_subscriber::registry());
    let subscriber = tracing_subscriber::registry().with(rows.clone());
    tracing::subscriber::with_default(subscriber, || {
        const DATA: Migrations = Migrations {
            crate_name: "alpha",
            steps: &[
                "CREATE TABLE one (n INTEGER NOT NULL);",
                "INSERT INTO one (n) VALUES (1), (2), (3);",
            ],
        };
        store::open(&path, &[DATA]).unwrap();
        const BACKFILL: Migrations = Migrations {
            crate_name: "alpha",
            steps: &[
                DATA.steps[0],
                DATA.steps[1],
                "UPDATE one SET n = n + 10 WHERE n > 1;",
            ],
        };
        store::open(&path, &[BACKFILL]).unwrap();
        store::open(&path, &[BACKFILL]).unwrap();
    });
    let seen = rows.0.lock().unwrap().clone();
    let migrated: Vec<_> = seen.iter().filter(|r| *r != "-").cloned().collect();
    assert_eq!(migrated, ["3", "2"], "{seen:?}");
}

#[test]
fn failing_step_rolls_back() {
    let (_dir, path) = db();
    let broken = Migrations {
        crate_name: "beta",
        steps: &[
            "CREATE TABLE b1 (n);",
            "CREATE TABLE b2 (n); INSERT INTO missing VALUES (1);",
        ],
    };
    let err = store::open(&path, &[ALPHA, broken])
        .unwrap_err()
        .to_string();
    assert!(err.contains("beta migration to version 2 failed"), "{err}");
    assert!(err.contains("missing"), "{err}");
    let conn = Connection::open(&path).unwrap();
    assert!(!has_table(&conn, "b1") && !has_table(&conn, "b2"));
    assert_eq!(version(&path, "beta"), None);
    // One transaction per crate: alpha's steps stay.
    assert_eq!(version(&path, "alpha"), Some(2));
}

#[test]
fn newer_db_is_refused() {
    let (_dir, path) = db();
    store::open(&path, &[ALPHA]).unwrap();
    let older = Migrations {
        crate_name: "alpha",
        steps: &ALPHA.steps[..1],
    };
    let err = store::open(&path, &[older]).unwrap_err().to_string();
    assert!(err.starts_with(&path.display().to_string()), "{err}");
    assert!(
        err.contains("alpha schema version 2 is newer than this build's 1"),
        "{err}"
    );
    assert_eq!(version(&path, "alpha"), Some(2));
}

#[test]
fn many_connections_first_open_at_once_all_succeed() {
    for _ in 0..20 {
        let (_dir, path) = db();
        let start = Arc::new(Barrier::new(8));
        let openers: Vec<_> = (0..8)
            .map(|_| {
                let (path, start) = (path.clone(), Arc::clone(&start));
                thread::spawn(move || {
                    start.wait();
                    store::open(&path, &[ALPHA]).expect("concurrent first open");
                })
            })
            .collect();
        for opener in openers {
            opener.join().unwrap();
        }
    }
}

#[test]
fn two_connections_writing_at_once_both_succeed() {
    let (_dir, path) = db();
    let start = Arc::new(Barrier::new(2));
    let writers: Vec<_> = (0..2)
        .map(|_| {
            let (path, start) = (path.clone(), Arc::clone(&start));
            thread::spawn(move || {
                start.wait();
                let mut conn = store::open(&path, &[ALPHA]).expect("concurrent first open");
                for _ in 0..50 {
                    // Read then write: fails at once with `database is locked` when DEFERRED.
                    store::write(&mut conn, |tx| {
                        let seen: i64 =
                            tx.query_row("SELECT COUNT(*) FROM one", [], |r| r.get(0))?;
                        tx.execute("INSERT INTO one (n) VALUES (?1)", [seen])
                    })
                    .unwrap();
                }
            })
        })
        .collect();
    for writer in writers {
        writer.join().unwrap();
    }
    let conn = Connection::open(&path).unwrap();
    let (rows, distinct): (i64, i64) = conn
        .query_row("SELECT COUNT(*), COUNT(DISTINCT n) FROM one", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    assert_eq!((rows, distinct), (100, 100));
}

#[test]
fn open_sets_wal_and_pragmas() {
    let (_dir, path) = db();
    let conn = store::open(&path, &[]).unwrap();
    let pragma = |name: &str| -> String {
        conn.query_row(&format!("PRAGMA {name}"), [], |r| {
            r.get::<_, rusqlite::types::Value>(0)
        })
        .map(|value| match value {
            rusqlite::types::Value::Integer(n) => n.to_string(),
            rusqlite::types::Value::Text(text) => text,
            other => format!("{other:?}"),
        })
        .unwrap()
    };
    assert_eq!(pragma("journal_mode"), "wal");
    assert_eq!(pragma("synchronous"), "1");
    assert_eq!(pragma("journal_size_limit"), "4194304");
    assert_eq!(pragma("foreign_keys"), "1");
    assert_eq!(pragma("busy_timeout"), "5000");
}

/// Coordinator S3.3: `transaction()` on a store connection is `BEGIN IMMEDIATE`.
#[test]
fn transaction_takes_the_write_lock_at_begin() {
    let (_dir, path) = db();
    let mut a = store::open(&path, &[ALPHA]).unwrap();
    let tx = a.transaction().unwrap();
    let b = Connection::open(&path).unwrap();
    b.busy_timeout(Duration::ZERO).unwrap();
    let err = b.execute_batch("BEGIN IMMEDIATE").unwrap_err();
    assert_eq!(
        err.sqlite_error_code(),
        Some(ErrorCode::DatabaseBusy),
        "{err}"
    );
    drop(tx);
}

#[test]
fn write_retries_the_whole_transaction_on_busy() {
    let (_dir, path) = db();
    let mut conn = store::open(&path, &[ALPHA]).unwrap();
    let mut calls = 0;
    store::write(&mut conn, |tx| {
        calls += 1;
        tx.execute("INSERT INTO one (n) VALUES (?1)", [calls])?;
        // 517 = SQLITE_BUSY_SNAPSHOT.
        if calls == 1 { Err(busy(517)) } else { Ok(()) }
    })
    .unwrap();
    assert_eq!(calls, 2);
    let ns: Vec<i64> = conn
        .prepare("SELECT n FROM one")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(ns, [2]);
}

#[test]
fn write_stops_retrying() {
    let (_dir, path) = db();
    let mut conn = store::open(&path, &[ALPHA]).unwrap();
    let mut calls = 0;
    let err = store::write(&mut conn, |_| -> rusqlite::Result<()> {
        calls += 1;
        Err(busy(5))
    })
    .unwrap_err();
    assert_eq!(err.sqlite_error_code(), Some(ErrorCode::DatabaseBusy));
    assert_eq!(calls, WRITE_ATTEMPTS);

    calls = 0;
    store::write(&mut conn, |_| -> rusqlite::Result<()> {
        calls += 1;
        Err(rusqlite::Error::QueryReturnedNoRows)
    })
    .unwrap_err();
    assert_eq!(calls, 1);
}

#[test]
fn read_only_open_reads_but_never_writes_or_creates() {
    let (_dir, path) = db();
    assert!(
        store::open_read_only(&path).is_err(),
        "missing file must not be created"
    );
    assert!(!path.exists());
    drop(store::open(&path, &[ALPHA]).unwrap());
    let conn = store::open_read_only(&path).unwrap();
    assert!(has_table(&conn, "two"));
    let err = conn
        .execute("INSERT INTO one (n) VALUES (1)", [])
        .unwrap_err();
    assert_eq!(err.sqlite_error_code(), Some(ErrorCode::ReadOnly), "{err}");
}

#[test]
fn db_opens_migrated_and_its_conn_survives_a_poisoned_lock() {
    let (_dir, path) = db();
    let store = Arc::new(store::Db::open(&path, &[ALPHA]).unwrap());
    store
        .conn()
        .execute("INSERT INTO one (n) VALUES (1)", [])
        .unwrap();
    let poisoner = Arc::clone(&store);
    let panicked = thread::spawn(move || {
        let _guard = poisoner.conn();
        panic!("poison the store lock");
    })
    .join();
    assert!(panicked.is_err());
    let n: i64 = store
        .conn()
        .query_row("SELECT COUNT(*) FROM one", [], |r| r.get(0))
        .unwrap();
    assert_eq!(
        n, 1,
        "conn() after a poisoned lock reads the same connection"
    );
}

#[test]
fn db_wraps_a_connection_and_reports_an_open_error() {
    let memory = store::Db::new(Connection::open_in_memory().unwrap());
    assert_eq!(
        memory
            .conn()
            .query_row("SELECT 7", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        7
    );
    let (dir, _) = db();
    let file = dir.path().join("file");
    std::fs::write(&file, b"x").unwrap();
    let err = store::Db::open(&file.join("x.db"), &[ALPHA]).err().unwrap();
    assert!(matches!(err, store::StoreError::Io { .. }), "{err}");
}

/// A test fixture that owns both the temp dir and the open store, declared the way the
/// bot's fixtures are: the dir BEFORE the connection. Rust drops fields in declaration
/// order, so the dir goes first while the connection still holds `bot.db` open; on Windows
/// that delete is refused and `TempDir` swallows the error (the `.tmp*` leak,
/// docs/agent-lessons.md "TempDir before the connection").
struct DirFirst {
    _dir: tempfile::TempDir,
    _conn: Connection,
}

/// The same fixture with the connection declared first: closed before the dir is removed.
struct ConnFirst {
    _conn: Connection,
    _dir: tempfile::TempDir,
}

#[test]
fn a_fixture_that_drops_its_connection_before_its_dir_leaves_nothing_behind() {
    let (dir, path) = db();
    let conn = store::open(&path, &[ALPHA]).unwrap();
    let root = dir.path().to_path_buf();
    drop(ConnFirst {
        _conn: conn,
        _dir: dir,
    });
    assert!(
        !root.exists(),
        "conn-first fixture: dir still exists at {}",
        root.display()
    );
}

#[test]
fn a_fixture_that_drops_its_dir_before_its_connection_leaks_the_dir_on_windows() {
    let (dir, path) = db();
    let conn = store::open(&path, &[ALPHA]).unwrap();
    let root = dir.path().to_path_buf();
    drop(DirFirst {
        _dir: dir,
        _conn: conn,
    });
    if cfg!(windows) {
        assert!(
            root.exists(),
            "dir-first fixture on Windows: expected the dir to be left behind"
        );
        // The connection is gone now; clean up after the demonstration.
        std::fs::remove_dir_all(&root).unwrap();
    } else {
        assert!(
            !root.exists(),
            "unix unlinks open files: {}",
            root.display()
        );
    }
}
