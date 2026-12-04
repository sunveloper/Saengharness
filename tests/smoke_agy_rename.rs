//! Live smoke S11.135 (docs/smoke-checks.md, docs/agy.md, TODO.md "Spec — Anvil backend" step 2):
//! the backend key `gemini` renamed `agy`, still shown as **Gemini**. The real agy backfill
//! (`AGY_BACKFILL`, a `bot::MIGRATIONS` step) on a `VACUUM INTO` snapshot of the installed bot's
//! `saengharness.db` (the live file is only read). The installed db held no `gemini` key
//! (2026-11-05), so the snapshot also gets old rows seeded at its own schema version (a transcript
//! row, a `geminix` lookalike, a usage row, `backend:gemini` usage counts, an eval body): every
//! `gemini` key in the bot tables is gone afterwards, the lookalike and an eval arm named `gemini`
//! stay, the usage counts merge into `backend:agy`, the row counts are unchanged and a second run
//! changes nothing. The installed db is already past the step (bot schema 60 > 41, 2026-11-27) and
//! `store::open` runs a step once, so the step's own text (found in `bot::MIGRATIONS.steps`) runs
//! on the snapshot the way `store::migrate` runs it: one transaction. Skips when the installed db
//! is missing. No Discord, no agy CLI (a key rename needs neither; the old-name reads are covered
//! by `bot/agy_rename`).
//! Run: `cargo test --test all smoke_agy_rename:: -- --ignored --nocapture`.

use std::path::Path;
use std::time::Instant;

/// (table, column) pairs that hold a backend key.
const KEY_COLUMNS: [(&str, &str); 8] = [
    ("transcript", "backend"),
    ("pending_jobs", "backend"),
    ("turn_usage", "backend"),
    ("kanban_boards", "backend"),
    ("kanban_cards", "backend"),
    ("lead", "primary_backend"),
    ("lead", "fallback"),
    ("lead", "fallback2"),
];

fn count(conn: &rusqlite::Connection, sql: &str) -> i64 {
    conn.query_row(sql, [], |r| r.get(0)).unwrap_or(-1)
}

/// Rows holding `key` over [`KEY_COLUMNS`] (a missing table counts 0).
fn keyed(conn: &rusqlite::Connection, key: &str) -> i64 {
    KEY_COLUMNS
        .iter()
        .map(|(t, c)| {
            count(
                conn,
                &format!("SELECT COUNT(*) FROM {t} WHERE {c} = '{key}'"),
            )
            .max(0)
        })
        .sum()
}

/// `(old keys left, usage rows named backend:gemini, rows per table)`; -1 = the table is missing.
fn census(conn: &rusqlite::Connection) -> (i64, i64, Vec<i64>) {
    let usage = count(
        conn,
        "SELECT COUNT(*) FROM feature_usage WHERE name = 'backend:gemini'",
    )
    .max(0);
    let rows = KEY_COLUMNS
        .iter()
        .map(|(t, _)| count(conn, &format!("SELECT COUNT(*) FROM {t}")))
        .collect();
    (keyed(conn, "gemini"), usage, rows)
}

/// `AGY_BACKFILL` as shipped: the one `bot::MIGRATIONS` step that rewrites `gemini` keys.
fn agy_step() -> &'static str {
    let found: Vec<&str> = bot::MIGRATIONS
        .steps
        .iter()
        .copied()
        .filter(|s| s.contains("SET backend = 'agy' WHERE backend = 'gemini'"))
        .collect();
    assert_eq!(found.len(), 1, "AGY_BACKFILL steps in bot::MIGRATIONS");
    found[0]
}

/// Runs `step` in one transaction, as `common::store` runs a migration step.
fn run_step(conn: &mut rusqlite::Connection, step: &str) {
    let tx = conn.transaction().unwrap();
    tx.execute_batch(step)
        .expect("AGY_BACKFILL on the snapshot");
    tx.commit().unwrap();
}

#[test]
#[ignore = "live: reads the installed bot db (snapshot); run with --ignored"]
fn the_agy_backfill_on_a_snapshot_of_the_real_db_leaves_no_gemini_key() {
    let local = std::env::var("LOCALAPPDATA").unwrap_or_default();
    let live = Path::new(&local)
        .join("Saengharness")
        .join("saengharness.db");
    if !live.exists() {
        println!("S11.135 skipped: no {}", live.display());
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let copy = dir.path().join("saengharness.db");
    let source =
        rusqlite::Connection::open_with_flags(&live, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap();
    source
        .execute("VACUUM INTO ?1", [copy.to_string_lossy()])
        .unwrap();
    drop(source);
    let seeded = rusqlite::Connection::open(&copy).unwrap();
    let real = census(&seeded);
    let real_agy = keyed(&seeded, "agy");
    seeded
        .execute_batch(SEED)
        .expect("seed old rows at the snapshot's schema");
    let before = census(&seeded);
    drop(seeded);
    // The bot opens it as usual (steps past the snapshot's version only), then the step itself.
    let mut conn =
        common::store::open(&copy, &[memory::MIGRATIONS, bot::MIGRATIONS]).expect("migrate");
    let step = agy_step();
    let started = Instant::now();
    run_step(&mut conn, step);
    let ms = started.elapsed().as_millis();
    let after = census(&conn);
    let agy = keyed(&conn, "agy");
    let lookalike = count(
        &conn,
        "SELECT COUNT(*) FROM transcript WHERE backend = 'geminix' AND prompt = 'smoke S11.135'",
    );
    let usage = count(
        &conn,
        "SELECT count FROM feature_usage WHERE day = '1999-01-01' AND name = 'backend:agy'",
    );
    let body: String = conn
        .query_row(
            "SELECT body FROM eval_state WHERE channel_id = ?1",
            [SEED_CH],
            |r| r.get(0),
        )
        .expect("seeded eval body");
    run_step(&mut conn, step);
    let second = census(&conn);
    println!(
        "S11.135: real db gemini keys {}, backend:gemini usage rows {}, agy keys {real_agy}; with \
         seeds gemini keys {} -> {}, usage rows {} -> {}, agy keys after {agy}, rows {:?}, \
         migrate {ms} ms",
        real.0, real.1, before.0, after.0, before.1, after.1, after.2
    );
    assert_eq!(after.0, 0, "gemini keys left after the backfill");
    assert_eq!(after.1, 0, "backend:gemini usage rows left");
    assert_eq!(agy, real_agy + before.0, "every old key became agy");
    assert_eq!(lookalike, 1, "the geminix lookalike stays");
    assert_eq!(usage, 3, "backend:gemini counts merge into backend:agy");
    assert_eq!(
        body,
        r#"{"target":"agy","judge":"agy","arms":[{"name":"gemini","target":"agy"}]}"#
    );
    assert_eq!(before.2, after.2, "row counts changed");
    assert_eq!(second, after, "a second run changed something");
}

/// The eval channel the seed uses: far above any real Discord id, so it never collides.
const SEED_CH: i64 = 9_134_000_000_000_000_000;

/// Old rows seeded into the snapshot (never the live db), at its own schema version.
const SEED: &str = "
INSERT INTO transcript (channel_id, backend, prompt, result) VALUES
  (1, 'gemini', 'smoke S11.135', 'r'), (1, 'geminix', 'smoke S11.135', 'r');
INSERT INTO turn_usage (ts, channel_id, job_id, backend, input, output, cache_read,
  cache_write_5m, cache_write_1h, reasoning, calls, ms, status)
  VALUES (0, 1, 'smoke-s11-134', 'gemini', 0, 0, 0, 0, 0, 0, 0, 0, 'ok');
INSERT INTO feature_usage (day, name, count, first, last) VALUES
  ('1999-01-01', 'backend:gemini', 2, 0, 0), ('1999-01-01', 'backend:agy', 1, 0, 0);
INSERT INTO eval_state (channel_id, body) VALUES (9134000000000000000,
  '{\"target\":\"gemini\",\"judge\":\"gemini\",\"arms\":[{\"name\":\"gemini\",\"target\":\"gemini\"}]}');
";
