//! State sync (docs/state-sync.md): bot.db -> `VACUUM INTO` -> scrubbed JSONL per table ordered
//! by PK -> commit -> push; read-only toward the remote. The state is one SQLite file.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};

use bot::loop_runs::LoopRuns;
use bot::state_sync::{self, Outcome, Probe, Settings, StateSync};
use rusqlite::Connection;

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

fn config(pairs: &[(&str, &str)]) -> common::config::Settings {
    let map: HashMap<String, String> = pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    let dir = tempfile::tempdir().unwrap();
    common::config::load(&dir.path().join("config.toml"), move |k| {
        map.get(k).cloned()
    })
    .unwrap()
}

fn settings(repo: &Path) -> Settings {
    Settings {
        repo: repo.display().to_string(),
        interval_s: 1800,
        ssh_key: String::new(),
    }
}

fn bot_db(path: &Path) -> Connection {
    common::store::open(path, &[memory::MIGRATIONS, bot::MIGRATIONS]).unwrap()
}

fn runs(db: &Path) -> LoopRuns {
    LoopRuns::new(bot_db(db))
}

fn no_probe() -> Probe {
    Arc::new(|_: &str| None)
}

fn sync_for(repo: &Path, db: &Path, data_dir: &Path, probe: Probe) -> StateSync {
    StateSync::new(
        settings(repo),
        db.to_path_buf(),
        vec![data_dir.to_path_buf()],
        runs(db),
        probe,
    )
}

fn lines(path: &Path) -> Vec<serde_json::Value> {
    std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

/// A bare origin with one clone (identity set), both under `root`.
fn origin_and_clone(root: &Path) -> (PathBuf, PathBuf) {
    let origin = root.join("origin.git");
    std::fs::create_dir_all(&origin).unwrap();
    git(&origin, &["init", "--bare", "-q", "-b", "main"]);
    let work = root.join("sync");
    git(
        root,
        &[
            "clone",
            "-q",
            origin.to_str().unwrap(),
            work.to_str().unwrap(),
        ],
    );
    git(&work, &["config", "user.email", "bot@example.invalid"]);
    git(&work, &["config", "user.name", "Saengharness"]);
    git(&work, &["checkout", "-q", "-B", "main"]);
    (origin, work)
}

// ── Settings ─────────────────────────────────────────────────────

#[test]
fn settings_default_off_and_interval_floored() {
    let s = Settings::from_settings(&config(&[]));
    assert_eq!(s.repo, "");
    assert_eq!(s.interval_s, 1800);
    let s = Settings::from_settings(&config(&[
        (state_sync::REPO_KEY.name, " \"C:/scratch/state\" "),
        (state_sync::INTERVAL_KEY.name, "10"),
    ]));
    assert_eq!(s.repo, "C:/scratch/state");
    assert_eq!(s.interval_s, 300);
}

// ── Export ───────────────────────────────────────────────────────

#[test]
fn export_writes_one_jsonl_per_table_ordered_by_pk() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("bot.db");
    let conn = Connection::open(&db).unwrap();
    conn.execute_batch(
        "CREATE TABLE notes (id INTEGER PRIMARY KEY, body TEXT, score REAL, raw BLOB);
         INSERT INTO notes VALUES (3, 'c', 1.5, NULL), (1, 'a', NULL, x'00ff'), (2, 'b', 2, NULL);
         CREATE TABLE pairs (b TEXT, a INTEGER, v TEXT, PRIMARY KEY (a, b)) WITHOUT ROWID;
         INSERT INTO pairs VALUES ('y', 2, 'p'), ('z', 1, 'q'), ('x', 2, 'r');
         CREATE TABLE plain (v TEXT);
         INSERT INTO plain VALUES ('first'), ('second');",
    )
    .unwrap();
    let out = dir.path().join("out");

    let export = state_sync::export_db(&db, &out).unwrap();

    assert_eq!((export.tables, export.rows), (3, 8));
    let notes = lines(&out.join("tables").join("notes.jsonl"));
    let ids: Vec<_> = notes
        .iter()
        .map(|row| row["id"].as_i64().unwrap())
        .collect();
    assert_eq!(ids, [1, 2, 3]);
    assert_eq!(notes[0]["raw"], serde_json::json!({"$base64": "AP8="}));
    assert_eq!(notes[2]["score"], 1.5);
    // Columns keep the table's order, so a diff of one row reads like the schema.
    let first = std::fs::read_to_string(out.join("tables").join("notes.jsonl")).unwrap();
    assert!(
        first.starts_with(r#"{"id":1,"body":"a","score":null,"#),
        "{first}"
    );
    let pairs = lines(&out.join("tables").join("pairs.jsonl"));
    let keys: Vec<_> = pairs
        .iter()
        .map(|row| {
            (
                row["a"].as_i64().unwrap(),
                row["b"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    assert_eq!(keys, [(1, "z".into()), (2, "x".into()), (2, "y".into())]);
    let plain = lines(&out.join("tables").join("plain.jsonl"));
    assert_eq!(plain[0]["v"], "first");
}

#[test]
fn export_skips_fts_shadow_tables_and_the_loop_ledger() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("bot.db");
    let conn = bot_db(&db);
    LoopRuns::new(bot_db(&db)).mark("state_sync", 1);
    drop(conn);
    let out = dir.path().join("out");

    state_sync::export_db(&db, &out).unwrap();

    let names: Vec<String> = std::fs::read_dir(out.join("tables"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        names.contains(&"observations.jsonl".to_owned()),
        "{names:?}"
    );
    assert!(names.contains(&"cards.jsonl".to_owned()), "{names:?}");
    assert!(!names.iter().any(|n| n.contains("_fts")), "{names:?}");
    assert!(!names.contains(&"loop_runs.jsonl".to_owned()), "{names:?}");
    assert!(!names.iter().any(|n| n.starts_with("sqlite_")), "{names:?}");
}

#[test]
fn export_drops_the_file_of_a_dropped_table() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("bot.db");
    let conn = Connection::open(&db).unwrap();
    conn.execute_batch(
        "CREATE TABLE a (id INTEGER PRIMARY KEY); CREATE TABLE b (id INTEGER PRIMARY KEY);",
    )
    .unwrap();
    let out = dir.path().join("out");
    state_sync::export_db(&db, &out).unwrap();
    assert!(out.join("tables").join("b.jsonl").is_file());

    conn.execute_batch("DROP TABLE b").unwrap();
    state_sync::export_db(&db, &out).unwrap();

    assert!(out.join("tables").join("a.jsonl").is_file());
    assert!(!out.join("tables").join("b.jsonl").exists());
}

#[test]
fn export_scrubs_secrets_and_emails_and_stays_parseable() {
    common::redact::global().add_value("known-secret-value-1234");
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("bot.db");
    let conn = Connection::open(&db).unwrap();
    let token = format!("ghp_{}", "c".repeat(36));
    conn.execute("CREATE TABLE t (id INTEGER PRIMARY KEY, body TEXT)", [])
        .unwrap();
    for (id, body) in [
        (1, format!("exported {token} to the \"shell\"")),
        (2, "mail owner.name+x@example.co.th now".to_owned()),
        (3, "token=known-secret-value-1234".to_owned()),
        (4, "git@github.com:org/repo.git stays".to_owned()),
        (5, "AZDO_PAT=abcd1234efgh5678ijkl".to_owned()),
    ] {
        conn.execute("INSERT INTO t VALUES (?1, ?2)", rusqlite::params![id, body])
            .unwrap();
    }
    let out = dir.path().join("out");

    let export = state_sync::export_db(&db, &out).unwrap();

    let file = out.join("tables").join("t.jsonl");
    let raw = std::fs::read_to_string(&file).unwrap();
    for secret in [
        token.as_str(),
        "owner.name+x@example.co.th",
        "known-secret-value-1234",
        "abcd1234efgh5678ijkl",
    ] {
        assert!(!raw.contains(secret), "{secret} leaked: {raw}");
    }
    let rows = lines(&file);
    assert_eq!(
        rows[0]["body"],
        "exported [redacted:github-token] to the \"shell\""
    );
    assert_eq!(rows[1]["body"], "mail [redacted:email] now");
    assert_eq!(rows[2]["body"], "token=[redacted:env]");
    assert_eq!(rows[3]["body"], "git@github.com:org/repo.git stays");
    assert_eq!(rows[4]["body"], "AZDO_PAT=[redacted:env]");
    assert_eq!(export.redacted, 4);
}

#[test]
fn export_reads_a_db_another_connection_holds_open() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("bot.db");
    let live = bot_db(&db);
    live.execute_batch(
        "CREATE TABLE scheduled (id INTEGER PRIMARY KEY, prompt TEXT);
         INSERT INTO scheduled (prompt) VALUES ('poll the board');",
    )
    .unwrap();
    let out = dir.path().join("out");

    state_sync::export_db(&db, &out).unwrap();
    // Twice: `VACUUM INTO` refuses an existing target, so the temp copy must be gone.
    state_sync::export_db(&db, &out).unwrap();

    let rows = lines(&out.join("tables").join("scheduled.jsonl"));
    assert_eq!(rows[0]["prompt"], "poll the board");
    drop(live);
}

#[test]
fn export_of_a_missing_db_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let error =
        state_sync::export_db(&dir.path().join("nope.db"), &dir.path().join("out")).unwrap_err();
    assert!(error.to_string().contains("no database"), "{error}");
}

// ── Guards ───────────────────────────────────────────────────────

#[test]
fn no_repo_configured_is_a_no_op() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("bot.db");
    let mut s = settings(Path::new(""));
    s.repo.clear();
    let sync = StateSync::new(s, db.clone(), vec![], runs(&db), no_probe());
    assert_eq!(sync.sync_once(), Outcome::Off);
}

#[test]
fn a_missing_repo_disables_instead_of_raising_and_stays_disabled() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("data").join("bot.db");
    let sync = sync_for(
        &dir.path().join("nowhere"),
        &db,
        &dir.path().join("data"),
        no_probe(),
    );
    let Outcome::Disabled(reason) = sync.sync_once() else {
        panic!("not disabled")
    };
    assert!(reason.contains("not a directory"), "{reason}");
    // Sticky: created later, still off until a restart.
    std::fs::create_dir_all(dir.path().join("nowhere").join(".git")).unwrap();
    assert!(matches!(sync.sync_once(), Outcome::Disabled(r) if r == reason));
}

#[test]
fn a_plain_directory_is_not_a_sync_target() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("plain");
    std::fs::create_dir_all(&repo).unwrap();
    let db = dir.path().join("data").join("bot.db");
    let sync = sync_for(&repo, &db, &dir.path().join("data"), no_probe());
    assert!(
        matches!(sync.sync_once(), Outcome::Disabled(r) if r.contains("not a git working tree"))
    );
}

#[test]
fn a_tree_inside_the_data_dir_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let inner = data.join("backup");
    std::fs::create_dir_all(inner.join(".git")).unwrap();
    let db = data.join("bot.db");
    let sync = sync_for(&inner, &db, &data, no_probe());
    assert!(matches!(sync.sync_once(), Outcome::Disabled(r) if r.contains("overlaps")));
}

#[test]
fn a_public_remote_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let (_origin, work) = origin_and_clone(dir.path());
    let db = dir.path().join("data").join("bot.db");
    let probe: Probe = Arc::new(|_: &str| Some(true));
    let sync = sync_for(&work, &db, &dir.path().join("data"), probe);
    assert!(matches!(sync.sync_once(), Outcome::Disabled(r) if r.contains("publicly readable")));
}

#[test]
fn overlapping_runs_skip() {
    let dir = tempfile::tempdir().unwrap();
    let (_origin, work) = origin_and_clone(dir.path());
    let data = dir.path().join("data");
    let db = data.join("bot.db");
    drop(bot_db(&db));
    let slot: Arc<OnceLock<Arc<StateSync>>> = Arc::default();
    let inner = Arc::new(AtomicUsize::new(0));
    let (slot_probe, inner_probe) = (slot.clone(), inner.clone());
    // The probe runs mid-tick, so a second tick from inside it overlaps the first.
    let probe: Probe = Arc::new(move |_: &str| {
        if let Some(sync) = slot_probe.get()
            && sync.sync_once() == Outcome::Busy
        {
            inner_probe.fetch_add(1, Ordering::SeqCst);
        }
        Some(false)
    });
    let sync = Arc::new(sync_for(&work, &db, &data, probe));
    let _ = slot.set(sync.clone());
    assert!(matches!(sync.sync_once(), Outcome::Pushed { .. }));
    assert_eq!(inner.load(Ordering::SeqCst), 1);
}

#[test]
fn https_form_of_git_remotes() {
    assert_eq!(
        state_sync::https_form("https://host/org/repo.git/").as_deref(),
        Some("https://host/org/repo.git")
    );
    assert_eq!(
        state_sync::https_form("git@github.com:org/repo.git").as_deref(),
        Some("https://github.com/org/repo.git")
    );
    assert_eq!(
        state_sync::https_form("ssh://git@host:2222/org/repo.git").as_deref(),
        Some("https://host/org/repo.git")
    );
    assert_eq!(state_sync::https_form("C:/scratch/origin.git"), None);
}

#[tokio::test]
async fn an_unreachable_host_does_not_count_as_public() {
    let client = reqwest::Client::new();
    assert_eq!(
        state_sync::remote_is_public(&client, "https://127.0.0.1:9/org/repo.git").await,
        None
    );
    // A local path has no HTTPS form: unknown, not public.
    assert_eq!(
        state_sync::remote_is_public(&client, "C:/x/origin.git").await,
        None
    );
}

// ── End to end ───────────────────────────────────────────────────

#[test]
fn sync_pushes_then_reports_no_change() {
    let dir = tempfile::tempdir().unwrap();
    let (origin, work) = origin_and_clone(dir.path());
    let data = dir.path().join("data");
    let db = data.join("bot.db");
    let conn = bot_db(&db);
    conn.execute_batch(
        "CREATE TABLE extra (id INTEGER PRIMARY KEY, v TEXT); INSERT INTO extra VALUES (2, 'b'), (1, 'a');",
    )
    .unwrap();
    let sync = sync_for(&work, &db, &data, no_probe());

    let first = sync.sync_once();
    assert!(matches!(first, Outcome::Pushed { .. }), "{first:?}");
    let pushed = git(&origin, &["show", "main:tables/extra.jsonl"]);
    assert_eq!(pushed, "{\"id\":1,\"v\":\"a\"}\n{\"id\":2,\"v\":\"b\"}");

    // The tick's own `loop_runs` row must not manufacture a commit every 30 minutes.
    LoopRuns::new(bot_db(&db)).mark("state_sync", 99);
    assert_eq!(sync.sync_once(), Outcome::NoChange);
    assert_eq!(git(&origin, &["rev-list", "--count", "main"]), "1");

    conn.execute("INSERT INTO extra VALUES (3, 'c')", [])
        .unwrap();
    assert!(matches!(sync.sync_once(), Outcome::Pushed { .. }));
    assert_eq!(git(&origin, &["rev-list", "--count", "main"]), "2");
}

#[test]
fn a_diverged_remote_notifies_once_and_is_never_overwritten() {
    let dir = tempfile::tempdir().unwrap();
    let (origin, work) = origin_and_clone(dir.path());
    let data = dir.path().join("data");
    let db = data.join("bot.db");
    let conn = bot_db(&db);
    conn.execute_batch(
        "CREATE TABLE extra (id INTEGER PRIMARY KEY); INSERT INTO extra VALUES (1);",
    )
    .unwrap();
    let sync = sync_for(&work, &db, &data, no_probe());
    assert!(matches!(sync.sync_once(), Outcome::Pushed { .. }));

    // Someone else pushes to the same branch.
    let other = dir.path().join("other");
    git(
        dir.path(),
        &[
            "clone",
            "-q",
            origin.to_str().unwrap(),
            other.to_str().unwrap(),
        ],
    );
    git(&other, &["config", "user.email", "o@example.invalid"]);
    git(&other, &["config", "user.name", "Other"]);
    std::fs::write(other.join("README.md"), "theirs").unwrap();
    git(&other, &["add", "README.md"]);
    git(&other, &["commit", "-q", "-m", "theirs"]);
    git(&other, &["push", "-q", "origin", "HEAD:main"]);
    let tip = git(&origin, &["rev-parse", "main"]);
    let local = git(&work, &["rev-parse", "HEAD"]);
    conn.execute("INSERT INTO extra VALUES (2)", []).unwrap();

    let Outcome::Diverged { tip: seen, notice } = sync.sync_once() else {
        panic!("not diverged")
    };
    assert_eq!(seen, tip);
    let notice = notice.expect("first divergence notifies");
    assert!(
        notice.contains("force-push") && notice.contains(&tip[..8]),
        "{notice}"
    );
    assert!(matches!(
        sync.sync_once(),
        Outcome::Diverged { notice: None, .. }
    ));
    // A restart reads the ledger: still no second notice.
    let again = sync_for(&work, &db, &data, no_probe());
    assert!(matches!(
        again.sync_once(),
        Outcome::Diverged { notice: None, .. }
    ));

    assert_eq!(
        git(&origin, &["rev-parse", "main"]),
        tip,
        "origin rewritten"
    );
    assert_eq!(
        git(&work, &["rev-parse", "HEAD"]),
        local,
        "local committed while diverged"
    );
}

#[test]
fn notice_text_names_the_branch_and_the_tip() {
    let text = state_sync::diverged_text("C:/scratch/state", "main", "0123456789abcdef");
    assert!(
        text.contains("`origin/main`") && text.contains("01234567"),
        "{text}"
    );
}

#[test]
fn back_to_back_snapshot_names_never_repeat() {
    let names: std::collections::HashSet<_> =
        (0..5000).map(|_| state_sync::snapshot_path()).collect();
    assert_eq!(names.len(), 5000, "every export gets its own temp snapshot");
}
