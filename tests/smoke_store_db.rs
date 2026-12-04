//! Live smoke S11.245 (docs/smoke-checks.md): `common::store::Db` on a real on-disk `bot.db` in a
//! `.dev`-style temp data dir. A migrated store (`Db::open` with `bot::MIGRATIONS`) writes two
//! rows of the inert `leases` table; a separate `Db::open` of the same file reads them back through WAL; a thread panics while
//! holding that `Db`'s lock and the next `conn()` still reads and writes (a delete); a reopened `Db`
//! sees only `repo-b` in the `leases` table after that delete through the poisoned-then-recovered `Db`. No Discord.
//! Run: `cargo test --test all smoke_store_db:: -- --ignored --nocapture`.

use std::sync::Arc;
use std::time::Instant;

use common::store::Db;

#[test]
#[ignore = "live smoke: real SQLite file; cargo test --test all smoke_store_db:: -- --ignored"]
fn a_migrated_store_round_trips_rows_through_db_and_survives_a_poisoned_lock() {
    let started = Instant::now();
    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().join(".dev").join("data").join("bot.db");

    let first = Db::open(&path, &[bot::MIGRATIONS]).unwrap();
    for (repo, job) in [("repo-a", "job-1"), ("repo-b", "job-2")] {
        first
            .conn()
            .execute(
                "INSERT INTO leases (repo_key, holder_channel, job_id, scope, acquired_at, renewed_at) VALUES (?1, 7, ?2, 'repo', 1, 1)",
                [repo, job],
            )
            .unwrap();
    }

    let db = Arc::new(Db::open(&path, &[bot::MIGRATIONS]).unwrap());
    let rows: Vec<(String, String)> = {
        let conn = db.conn();
        let mut stmt = conn
            .prepare("SELECT repo_key, job_id FROM leases ORDER BY repo_key")
            .unwrap();
        stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    };
    assert_eq!(
        rows,
        [
            ("repo-a".into(), "job-1".into()),
            ("repo-b".into(), "job-2".into())
        ]
    );

    let poisoner = Arc::clone(&db);
    let joined = std::thread::spawn(move || {
        let _held = poisoner.conn();
        panic!("smoke: poison the Db lock");
    })
    .join();
    assert!(joined.is_err(), "the poisoning thread must panic");
    let deleted = db
        .conn()
        .execute("DELETE FROM leases WHERE repo_key = 'repo-a'", [])
        .unwrap();
    assert_eq!(deleted, 1, "conn() after the poison still writes");

    drop(first);
    let reopened = Db::open(&path, &[bot::MIGRATIONS]).unwrap();
    let left: Vec<String> = {
        let conn = reopened.conn();
        let mut stmt = conn.prepare("SELECT repo_key FROM leases").unwrap();
        stmt.query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    };
    assert_eq!(
        left,
        ["repo-b"],
        "a reopened store sees the recovered Db's write"
    );
    drop(reopened);
    drop(db);
    println!(
        "smoke_store_db: file={} rows=2 poisoned+recovered deleted=1 left={left:?} elapsed_ms={}",
        path.display(),
        started.elapsed().as_millis()
    );
}
