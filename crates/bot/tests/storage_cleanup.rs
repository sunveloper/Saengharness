//! On-disk storage pruning (`bot::storage_cleanup`): orphaned idle thread dirs, old traces, old eval-run dirs plus their `eval_runs` rows.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use bot::storage_cleanup::{Plan, Stats, prune_storage};
use rusqlite::{Connection, params};

const DAY: f64 = 86_400.0;

fn set_mtime(path: &Path, at: SystemTime) {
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

fn age(path: &Path, days: f64, now: f64) {
    let at = UNIX_EPOCH + Duration::from_secs_f64(now - days * DAY);
    if path.is_dir() {
        for entry in fs::read_dir(path).unwrap() {
            set_mtime(&entry.unwrap().path(), at);
        }
    }
    set_mtime(path, at);
}

fn dir(root: &Path, name: &str, days: f64, now: f64) -> PathBuf {
    let path = root.join(name);
    fs::create_dir_all(&path).unwrap();
    fs::write(path.join("f"), "x").unwrap();
    age(&path, days, now);
    path
}

fn file(root: &Path, name: &str, days: f64, now: f64) -> PathBuf {
    fs::create_dir_all(root).unwrap();
    let path = root.join(name);
    fs::write(&path, "x").unwrap();
    age(&path, days, now);
    path
}

fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs_f64()
}

fn plan(data: &Path) -> Plan {
    Plan {
        data_dir: data.to_path_buf(),
        thread_days: 3,
        trace_days: 14,
        eval_days: 14,
    }
}

fn db(data: &Path) -> Connection {
    common::store::open(&data.join("bot.db"), &[bot::MIGRATIONS]).unwrap()
}

fn eval_row(conn: &Connection, run_dir: &Path) {
    conn.execute(
        "INSERT INTO eval_runs (run_dir, prompt, body, created_at) VALUES (?1, 'p', '{}', 1)",
        params![run_dir.display().to_string()],
    )
    .unwrap();
}

fn eval_rows(conn: &Connection) -> Vec<String> {
    let mut stmt = conn
        .prepare("SELECT run_dir FROM eval_runs ORDER BY run_dir")
        .unwrap();
    stmt.query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

#[test]
fn removes_only_orphaned_and_expired() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path();
    let now = now();
    let sessions = bot::session::sessions_dir(data);
    let traces = data.join("traces");
    let runs = data.join("eval-runs");

    let orphan = dir(&sessions, "111", 5.0, now);
    let live = dir(&sessions, "222", 30.0, now); // thread still exists
    let fresh_orphan = dir(&sessions, "333", 1.0, now); // touched inside the idle window
    let not_a_thread = dir(&sessions, "_shared", 30.0, now);
    let old_trace = file(&traces, "job_a.jsonl", 20.0, now);
    let new_trace = file(&traces, "job_b.jsonl", 2.0, now);
    let old_run = dir(&runs, "kanban-2026091901", 20.0, now);
    let new_run = dir(&runs, "kanban-2026100101", 2.0, now);
    let lanes = data.join("lead-wt");
    let old_lane = dir(&lanes, "job1-t1", 5.0, now); // a crash left it
    let new_lane = dir(&lanes, "job2-t1", 1.0, now);
    let conn = db(data);
    eval_row(&conn, &old_run);
    eval_row(&conn, &new_run);

    let stats = prune_storage(&conn, &HashSet::from([222]), &plan(data), now);

    let gone: Vec<_> = [&orphan, &old_trace, &old_run, &old_lane]
        .into_iter()
        .filter(|p| p.exists())
        .collect();
    let kept: Vec<_> = [
        &live,
        &fresh_orphan,
        &not_a_thread,
        &new_trace,
        &new_run,
        &new_lane,
    ]
    .into_iter()
    .filter(|p| !p.exists())
    .collect();
    assert!(
        gone.is_empty() && kept.is_empty(),
        "should be gone: {gone:?}; should be kept: {kept:?}"
    );
    assert_eq!(
        stats,
        Stats {
            sessions: 1,
            traces: 1,
            eval_runs: 1,
            lane_worktrees: 1
        }
    );
    assert_eq!(eval_rows(&conn), [new_run.display().to_string()]);
}

#[test]
fn tolerates_missing_roots() {
    let tmp = tempfile::tempdir().unwrap();
    let conn = db(tmp.path());
    let stats = prune_storage(
        &conn,
        &HashSet::new(),
        &plan(&tmp.path().join("nope")),
        now(),
    );
    assert_eq!(stats, Stats::default());
}

#[test]
fn plan_reads_the_keep_day_settings() {
    let tmp = tempfile::tempdir().unwrap();
    let map: std::collections::HashMap<&str, &str> = [
        ("STORAGE_TRACES_KEEP_DAYS", "5"),
        ("STORAGE_EVAL_RUNS_KEEP_DAYS", "9"),
    ]
    .into();
    let settings = common::config::load(&tmp.path().join("config.toml"), move |k| {
        map.get(k).map(|v| v.to_string())
    })
    .unwrap();
    let plan = Plan::from_settings(&settings, tmp.path(), 3);
    assert_eq!(
        (plan.thread_days, plan.trace_days, plan.eval_days),
        (3, 5, 9)
    );
    assert_eq!(plan.data_dir, tmp.path());
}
