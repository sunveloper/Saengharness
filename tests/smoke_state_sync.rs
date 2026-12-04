//! Live smoke (docs/smoke-checks.md S8.12, docs/state-sync.md):
//! `sync_pushes_scrubbed_jsonl_then_refuses_a_diverged_origin`: real git on a temp working tree
//! with a temp bare origin (never a real remote) and a real temp bot.db (memory + bot
//! migrations). One sync pushes `tables/*.jsonl` ordered by PK with the token and email gone;
//! then another clone pushes, and the next two syncs report the divergence once, write nothing
//! and leave the origin tip unchanged (no force-push). No Discord.
//! Run: `cargo test --test all -- --ignored --exact smoke_state_sync::sync_pushes_scrubbed_jsonl_then_refuses_a_diverged_origin`.

use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use bot::loop_runs::LoopRuns;
use bot::state_sync::{Outcome, Probe, Settings, StateSync};

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .expect("git runs");
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

fn clone(root: &Path, origin: &Path, name: &str) -> std::path::PathBuf {
    let work = root.join(name);
    git(
        root,
        &[
            "clone",
            "-q",
            origin.to_str().unwrap(),
            work.to_str().unwrap(),
        ],
    );
    git(&work, &["config", "user.email", "smoke@example.invalid"]);
    git(&work, &["config", "user.name", "Smoke"]);
    git(&work, &["checkout", "-q", "-B", "main"]);
    work
}

#[test]
#[ignore = "live: real git on a temp origin"]
fn sync_pushes_scrubbed_jsonl_then_refuses_a_diverged_origin() {
    let root = tempfile::tempdir().unwrap();
    let origin = root.path().join("origin.git");
    std::fs::create_dir_all(&origin).unwrap();
    git(&origin, &["init", "--bare", "-q", "-b", "main"]);
    let work = clone(root.path(), &origin, "state");
    let data = root.path().join("data");
    let db = data.join("bot.db");
    let migrations = [memory::MIGRATIONS, bot::MIGRATIONS];
    let conn = common::store::open(&db, &migrations).unwrap();
    let token = format!("ghp_{}", "s".repeat(36));
    conn.execute_batch("CREATE TABLE smoke_notes (id INTEGER PRIMARY KEY, body TEXT);")
        .unwrap();
    for (id, body) in [
        (3, "third".to_owned()),
        (1, format!("pasted {token} by mistake")),
        (2, "reply to someone.real@example.com".to_owned()),
    ] {
        conn.execute(
            "INSERT INTO smoke_notes VALUES (?1, ?2)",
            rusqlite::params![id, body],
        )
        .unwrap();
    }
    let probe: Probe = Arc::new(|_: &str| Some(false));
    let settings = Settings {
        repo: work.display().to_string(),
        interval_s: 1800,
        ssh_key: String::new(),
    };
    let runs = || LoopRuns::new(common::store::open(&db, &migrations).unwrap());
    let sync = StateSync::new(
        settings.clone(),
        db.clone(),
        vec![data.clone()],
        runs(),
        probe.clone(),
    );

    let first = sync.sync_once();
    println!("first sync: {first:?}");
    assert!(matches!(first, Outcome::Pushed { .. }), "{first:?}");

    // Read what origin holds through an independent clone, not the sync's own tree.
    let check = clone(root.path(), &origin, "check");
    let tables = check.join("tables");
    let notes = std::fs::read_to_string(tables.join("smoke_notes.jsonl")).unwrap();
    let ids: Vec<i64> = notes
        .lines()
        .map(|line| {
            serde_json::from_str::<serde_json::Value>(line).unwrap()["id"]
                .as_i64()
                .unwrap()
        })
        .collect();
    assert_eq!(ids, [1, 2, 3], "{notes}");
    let mut files = 0;
    for entry in std::fs::read_dir(&tables).unwrap() {
        let path = entry.unwrap().path();
        let text = std::fs::read_to_string(&path).unwrap();
        for line in text.lines() {
            serde_json::from_str::<serde_json::Value>(line).expect("JSONL line parses");
        }
        assert!(!text.contains(&token), "token in {}", path.display());
        assert!(
            !text.contains("someone.real@example.com"),
            "email in {}",
            path.display()
        );
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        assert!(
            !name.contains("_fts") && name != "loop_runs.jsonl",
            "{name}"
        );
        files += 1;
    }
    println!("pushed {files} table files; ids {ids:?}; token and email absent");

    // Someone else moves origin/main.
    let other = clone(root.path(), &origin, "other");
    std::fs::write(other.join("NOTE.md"), "theirs").unwrap();
    git(&other, &["add", "NOTE.md"]);
    git(&other, &["commit", "-q", "-m", "theirs"]);
    git(&other, &["push", "-q", "origin", "HEAD:main"]);
    let tip = git(&origin, &["rev-parse", "main"]);
    let local = git(&work, &["rev-parse", "HEAD"]);
    conn.execute("INSERT INTO smoke_notes VALUES (4, 'after divergence')", [])
        .unwrap();

    let second = sync.sync_once();
    println!("second sync: {second:?}");
    let Outcome::Diverged {
        tip: seen,
        notice: Some(notice),
    } = second
    else {
        panic!("first divergence must notify: {second:?}")
    };
    assert_eq!(seen, tip);
    assert!(notice.contains("force-push"), "{notice}");
    let third = sync.sync_once();
    println!("third sync: {third:?}");
    assert!(
        matches!(third, Outcome::Diverged { notice: None, .. }),
        "{third:?}"
    );
    // A restart (new instance, same bot.db) stays quiet too.
    let restarted = StateSync::new(settings, db.clone(), vec![data.clone()], runs(), probe);
    assert!(matches!(
        restarted.sync_once(),
        Outcome::Diverged { notice: None, .. }
    ));

    assert_eq!(
        git(&origin, &["rev-parse", "main"]),
        tip,
        "origin tip moved"
    );
    assert_eq!(
        git(&work, &["rev-parse", "HEAD"]),
        local,
        "local committed while diverged"
    );
    println!("origin tip unchanged at {tip}; notice sent once");
    drop(conn);
}

/// S8.42: eight real exports of one real bot.db started at the same time (the case that collided
/// on one temp snapshot name under `cargo llvm-cov`) all succeed and write the same tables.
#[test]
#[ignore = "live: real temp bot.db, concurrent exports"]
fn concurrent_exports_of_one_db_all_succeed() {
    let root = tempfile::tempdir().unwrap();
    let db = root.path().join("bot.db");
    let migrations = [memory::MIGRATIONS, bot::MIGRATIONS];
    drop(common::store::open(&db, &migrations).unwrap());
    let started = std::time::Instant::now();
    let runs: Vec<_> = (0..8)
        .map(|i| {
            let db = db.clone();
            let out = root.path().join(format!("out{i}"));
            std::thread::spawn(move || bot::state_sync::export_db(&db, &out).map(|e| e.tables))
        })
        .collect();
    let tables: Vec<usize> = runs
        .into_iter()
        .map(|h| h.join().unwrap().expect("export succeeds"))
        .collect();
    assert!(
        tables.iter().all(|&t| t == tables[0] && t > 0),
        "{tables:?}"
    );
    println!(
        "8 concurrent exports, {} tables each, {:?}",
        tables[0],
        started.elapsed()
    );
}
