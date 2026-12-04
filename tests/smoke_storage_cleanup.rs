//! Live smoke (docs/smoke-checks.md, docs/storage-cleanup.md):
//! `storage_cleanup_prunes_a_temp_data_dir`: the keep-days from `.dev/config.toml`
//! (`bot::storage_cleanup::Plan::from_settings`), real files with real mtimes on a temp data dir
//! and a real bot.db `eval_runs` table; one `prune_storage` pass deletes the gone idle thread
//! dir, the old trace and the old eval run (plus its row) and keeps the rest. No Discord.
//! Run: `cargo test --test all -- --ignored --exact smoke_storage_cleanup::storage_cleanup_prunes_a_temp_data_dir`.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use bot::storage_cleanup::{Plan, prune_storage};
use common::config;

fn dev_file() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(".dev")
        .join("config.toml")
}

fn stamp(path: &Path, at: SystemTime) {
    let mut options = fs::File::options();
    options.write(true);
    #[cfg(windows)]
    if path.is_dir() {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_WRITE_ATTRIBUTES + FILE_FLAG_BACKUP_SEMANTICS: open a dir to stamp its mtime.
        options
            .write(false)
            .access_mode(0x100)
            .custom_flags(0x0200_0000);
    }
    #[cfg(not(windows))]
    if path.is_dir() {
        options.write(false).read(true);
    }
    options.open(path).unwrap().set_modified(at).unwrap();
}

/// `root/name` holding one file, both stamped `days` old.
fn aged_dir(root: &Path, name: &str, days: i64, now: f64) -> PathBuf {
    let path = root.join(name);
    fs::create_dir_all(&path).unwrap();
    fs::write(path.join("f"), "x").unwrap();
    let at = UNIX_EPOCH + Duration::from_secs_f64(now - days as f64 * 86_400.0);
    stamp(&path.join("f"), at);
    stamp(&path, at);
    path
}

fn aged_file(root: &Path, name: &str, days: i64, now: f64) -> PathBuf {
    fs::create_dir_all(root).unwrap();
    let path = root.join(name);
    fs::write(&path, "x").unwrap();
    stamp(
        &path,
        UNIX_EPOCH + Duration::from_secs_f64(now - days as f64 * 86_400.0),
    );
    path
}

#[test]
#[ignore = "live: real files on a temp data dir; run with --ignored"]
fn storage_cleanup_prunes_a_temp_data_dir() {
    let dev = config::load(&dev_file(), |_| None).expect(".dev/config.toml");
    let tmp = tempfile::tempdir().expect("temp dir");
    let data = tmp.path();
    let days = dev.int(bot::lifecycle::IDLE_DAYS_KEY, 1, 365);
    let plan = Plan::from_settings(&dev, data, days);
    println!(
        "plan from .dev: threads {}d traces {}d eval-runs {}d",
        plan.thread_days, plan.trace_days, plan.eval_days
    );
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs_f64();
    let sessions = bot::session::sessions_dir(data);
    let gone = aged_dir(&sessions, "111", plan.thread_days + 2, now);
    let live = aged_dir(&sessions, "222", plan.thread_days + 30, now);
    let old_trace = aged_file(
        &data.join("traces"),
        "job_a.jsonl",
        plan.trace_days + 2,
        now,
    );
    let new_trace = aged_file(&data.join("traces"), "job_b.jsonl", 0, now);
    let runs = data.join("eval-runs");
    let old_run = aged_dir(&runs, "kanban-old", plan.eval_days + 2, now);
    let new_run = aged_dir(&runs, "kanban-new", 0, now);
    let conn =
        common::store::open(&data.join("saengharness.db"), &[bot::MIGRATIONS]).expect("bot store");
    for run in [&old_run, &new_run] {
        conn.execute(
            "INSERT INTO eval_runs (run_dir, prompt, body, created_at) VALUES (?1, 'p', '{}', 1)",
            [run.display().to_string()],
        )
        .unwrap();
    }

    let stats = prune_storage(&conn, &HashSet::from([222]), &plan, now);
    println!("{stats:?}");
    assert_eq!((stats.sessions, stats.traces, stats.eval_runs), (1, 1, 1));
    assert!(!gone.exists() && !old_trace.exists() && !old_run.exists());
    assert!(live.exists() && new_trace.exists() && new_run.exists());
    let rows: Vec<String> = conn
        .prepare("SELECT run_dir FROM eval_runs")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(rows, [new_run.display().to_string()]);
}
