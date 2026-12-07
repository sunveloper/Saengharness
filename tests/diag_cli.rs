//! `saengharness diag log` end to end: the built binary reads the log of a temp data dir.

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

const LOG: &str = "\
[2026-10-08 09:00:00,001] [ERROR] early crashed
[2026-10-08 10:05:00,001] [WARNING] git crashed
[2026-10-08 10:06:00,001] [ERROR] first crashed
[2026-10-08 10:07:00,001] [ERROR] thread crashed
  boom
[2026-10-08 10:08:00,001] [ERROR] other failure
";

fn diag_log(cfg: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_saengharness"))
        .arg("--config")
        .arg(cfg)
        .args(["diag", "log"])
        .args(args)
        .env_remove("SAENGHARNESS_CONFIG")
        .env_remove("SAENGHARNESS_DATA_DIR")
        .output()
        .unwrap()
}

#[test]
fn log_reads_the_data_dirs_log_with_every_filter() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("config.toml");
    fs::write(&cfg, "[saengharness]\ndata_dir = 'data'\n").unwrap();
    let logs = dir.path().join("data").join("logs");
    fs::create_dir_all(&logs).unwrap();
    let log = logs.join("saengharness.log");
    fs::write(&log, LOG).unwrap();

    // Each flag drops one record: since 09:00, level the WARNING, -n the first, grep the last.
    let args = [
        "-n", "1", "--level", "error", "--grep", "CRASHED", "--since", "10:01",
    ];
    let out = diag_log(&cfg, &args);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        String::from_utf8(out.stdout).unwrap(),
        format!(
            "== {}: 1 record(s)\n[2026-10-08 10:07:00,001] [ERROR] thread crashed\n    boom\n",
            log.display()
        )
    );
}

#[test]
fn log_without_a_log_file_fails() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("gone.log");
    let out = diag_log(
        &dir.path().join("config.toml"),
        &["--file", missing.to_str().unwrap()],
    );
    assert!(!out.status.success(), "{out:?}");
    assert_eq!(
        String::from_utf8(out.stderr).unwrap(),
        "error: no log file found\n"
    );
    let out = diag_log(&dir.path().join("config.toml"), &[]);
    assert_eq!(
        String::from_utf8(out.stderr).unwrap(),
        "error: no log file found\n"
    );
}

/// `diag <args>` on `cfg`, home (`.claude*` lookup) = `home`.
fn diag(cfg: &Path, home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_saengharness"))
        .arg("--config")
        .arg(cfg)
        .arg("diag")
        .args(args)
        .env_remove("SAENGHARNESS_CONFIG")
        .env_remove("SAENGHARNESS_DATA_DIR")
        .env("USERPROFILE", home)
        .env("HOME", home)
        .output()
        .unwrap()
}

/// A temp dir with `config.toml` (data dir `data`) and `data/logs/`; returns (dir, cfg, logs).
fn data_dir() -> (tempfile::TempDir, std::path::PathBuf, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("config.toml");
    fs::write(&cfg, "[saengharness]\ndata_dir = 'data'\n").unwrap();
    let logs = dir.path().join("data").join("logs");
    fs::create_dir_all(&logs).unwrap();
    (dir, cfg, logs)
}

fn text(bytes: Vec<u8>) -> String {
    String::from_utf8(bytes).unwrap()
}

#[test]
fn job_reads_rotated_files_oldest_first_with_a_span() {
    let (dir, cfg, logs) = data_dir();
    fs::write(
        logs.join("saengharness.log.1"),
        "[2026-10-08 10:00:00,001] [INFO] job: start job=ab12cd34 channel=777\r\n",
    )
    .unwrap();
    fs::write(
        logs.join("saengharness.log"),
        "[2026-10-08 10:00:30,001] [INFO] job: start job=ffff0000\n\
         [2026-10-08 10:01:05,001] [INFO] job: done job=ab12cd34 outcome=ok\n",
    )
    .unwrap();
    let out = diag(&cfg, dir.path(), &["job", "ab12cd34"]);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        text(out.stdout),
        "== job ab12cd34: 2 record(s)\n\
         [2026-10-08 10:00:00,001] [INFO] job: start job=ab12cd34 channel=777\n\
         [2026-10-08 10:01:05,001] [INFO] job: done job=ab12cd34 outcome=ok\n\
         first 2026-10-08 10:00:00, last 2026-10-08 10:01:05, duration 1m5s\n"
    );
    let out = diag(&cfg, dir.path(), &["job", "deadbeef"]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert_eq!(text(out.stderr), "error: no log lines for job deadbeef\n");
}

#[test]
fn feature_keeps_records_with_the_prefix() {
    let (dir, cfg, logs) = data_dir();
    fs::write(
        logs.join("saengharness.log"),
        "[2026-10-08 10:00:00,001] [INFO] store: open path=x\n\
         [2026-10-08 10:00:01,001] [WARNING] store: busy retry\n\
         [2026-10-08 10:00:02,001] [INFO] storefront: no\n",
    )
    .unwrap();
    let out = diag(
        &cfg,
        dir.path(),
        &["feature", "store", "--level", "warning"],
    );
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        text(out.stdout),
        "== feature store: 1 record(s)\n[2026-10-08 10:00:01,001] [WARNING] store: busy retry\n"
    );
    let out = diag(&cfg, dir.path(), &["feature", "llm"]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert_eq!(text(out.stderr), "error: no log lines for feature llm\n");
}

#[test]
fn thread_reports_log_session_dir_db_and_claude_transcripts() {
    let (dir, cfg, logs) = data_dir();
    fs::write(
        logs.join("saengharness.log"),
        "[2026-10-08 10:00:00,001] [INFO] job: start job=ab12cd34 channel=777\n\
         [2026-10-08 10:00:01,001] [INFO] job: start job=ab12cd35 channel=7777\n",
    )
    .unwrap();
    let data = dir.path().join("data");
    let session = data.join("sessions").join("777");
    fs::create_dir_all(&session).unwrap();
    fs::write(session.join("model.txt"), "opus").unwrap();
    let db = rusqlite::Connection::open(data.join("saengharness.db")).unwrap();
    db.execute_batch(
        "CREATE TABLE transcript (id INTEGER PRIMARY KEY, channel_id INTEGER NOT NULL, \
         backend TEXT, prompt TEXT NOT NULL, result TEXT NOT NULL, timestamp REAL);
         CREATE TABLE pending_jobs (job_id TEXT PRIMARY KEY, channel_id INTEGER NOT NULL, \
         backend TEXT NOT NULL, prompt TEXT NOT NULL, message_id INTEGER, \
         connecting_message_id INTEGER, output_file TEXT NOT NULL, error_file TEXT NOT NULL, \
         pid INTEGER, cli_image TEXT, started_at REAL NOT NULL);
         INSERT INTO transcript (channel_id, backend, prompt, result, timestamp)
             VALUES (777, 'claude', 'hello', '', 0);",
    )
    .unwrap();
    drop(db);
    let project = dir
        .path()
        .join(".claude")
        .join("projects")
        .join("C--data-sessions-777");
    fs::create_dir_all(&project).unwrap();
    fs::write(project.join("s1.jsonl"), "{\"secret\":1}\n").unwrap();

    let out = diag(&cfg, dir.path(), &["thread", "777"]);
    assert!(out.status.success(), "{out:?}");
    let stdout = text(out.stdout);
    for want in [
        "== log: 1 record(s) mentioning 777\n",
        "job=ab12cd34 channel=777\n",
        "== session dir ",
        "  model.txt  4 B  ",
        "\"opus\"\n",
        "== transcript: 1 row(s)\n",
        "prompt(len=5): \"hello\" result(len=0): \"\"\n",
        "== pending_jobs: 0 row(s)\n",
        "== claude transcripts: 1 file(s)\n",
        "s1.jsonl  13 B  ",
    ] {
        assert!(stdout.contains(want), "missing {want:?} in:\n{stdout}");
    }
    assert!(
        !stdout.contains("7777") && !stdout.contains("secret"),
        "{stdout}"
    );

    let out = diag(&cfg, dir.path(), &["thread", "999"]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert_eq!(
        text(out.stderr),
        "error: nothing found for channel 999 (no log lines, session dir, db rows or claude transcripts)\n"
    );
}

#[test]
fn usage_lists_least_used_first_and_never_used() {
    let (dir, cfg, _logs) = data_dir();
    let db = dir.path().join("data").join("saengharness.db");
    let usage = bot::feature_usage::FeatureUsage::new(
        common::store::open(&db, &[bot::MIGRATIONS]).unwrap(),
    );
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    for _ in 0..3 {
        usage.hit_at("cmd:!kanban", now);
    }
    usage.hit_at("tool:Read", now);
    drop(usage);
    let out = diag(&cfg, dir.path(), &["usage", "--days", "7"]);
    assert!(out.status.success(), "{out:?}");
    let stdout = text(out.stdout);
    let read = stdout.find("tool:Read").expect(&stdout);
    let kanban = stdout.find("cmd:!kanban").expect(&stdout);
    assert!(read < kanban, "{stdout}");
    let never = stdout.find("never used in 7 days").expect(&stdout);
    assert!(stdout[never..].contains("short:help"), "{stdout}");
}

#[test]
fn usage_without_a_db_fails_with_one_line() {
    let (dir, cfg, _logs) = data_dir();
    let out = diag(&cfg, dir.path(), &["usage"]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let stderr = text(out.stderr);
    assert!(stderr.starts_with("error: no db at "), "{stderr}");
}

#[test]
fn tokens_reports_the_ledger_with_the_shared_flags() {
    let (dir, cfg, _logs) = data_dir();
    let db = dir.path().join("data").join("saengharness.db");
    let ledger = bot::turn_usage::Ledger::new(
        common::store::open(&db, &[bot::MIGRATIONS]).unwrap(),
        Default::default(),
    );
    let now = chrono::Local::now().timestamp();
    for (backend, cost) in [
        ("claude", Some(0.25)),
        ("claude", Some(0.5)),
        ("anvil", None),
    ] {
        ledger.record(&bot::turn_usage::Row {
            ts: now,
            channel_id: 9,
            backend: backend.into(),
            model: Some("m".into()),
            tokens: common::usage::cost::Tokens {
                input: 1500,
                ..Default::default()
            },
            calls: 1,
            cost_usd: cost,
            status: "ok".into(),
            ..Default::default()
        });
    }
    drop(ledger);
    let out = diag(
        &cfg,
        dir.path(),
        &["tokens", "--since", "today", "--by", "backend"],
    );
    assert!(out.status.success(), "{out:?}");
    let stdout = text(out.stdout);
    assert!(
        stdout.contains("claude  2 turns  2 calls  in 3.0K"),
        "{stdout}"
    );
    assert!(stdout.contains("$0.7500"), "{stdout}");
    assert!(stdout.contains("anvil  1 turns"), "{stdout}");
    assert!(stdout.contains("1 unpriced"), "{stdout}");
    assert!(stdout.contains("total  3 turns"), "{stdout}");

    let out = diag(&cfg, dir.path(), &["tokens", "--by", "colour"]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(
        text(out.stderr).starts_with("error: --by colour"),
        "bad flag named"
    );
    let out = diag(&cfg, dir.path(), &["tokens", "here"]);
    assert!(
        text(out.stderr).contains("`here` works only"),
        "no thread in the CLI"
    );
}

#[test]
fn handoff_usage_reads_every_profile_and_exits_1_on_none() {
    let (dir, cfg, _logs) = data_dir();
    let session = concat!(
        r#"{"type":"assistant","timestamp":"2026-10-08T03:00:00Z","message":{"usage":{}}}"#,
        "\r\n",
        r#"{"type":"user","timestamp":"2026-10-08T03:10:00Z","message":{"content":"We are about to roll this conversation over into a fresh session. x"}}"#,
        "\r\n",
        r#"{"type":"assistant","timestamp":"2026-10-08T03:10:05Z","message":{"usage":{"cache_read_input_tokens":5000,"cache_creation_input_tokens":10,"output_tokens":100}}}"#,
        "\r\n",
    );
    for profile in [".claude", ".claude-3"] {
        let project = dir.path().join(profile).join("projects").join("p");
        fs::create_dir_all(&project).unwrap();
        fs::write(project.join("s.jsonl"), session).unwrap();
    }

    let out = diag(&cfg, dir.path(), &["handoff-usage", "--rows"]);
    assert!(out.status.success(), "{out:?}");
    let stdout = text(out.stdout);
    assert!(
        stdout.contains("2026-10-08T03:10:00 idle=   10.0m warm read=5000 write=10"),
        "{stdout}"
    );
    assert!(stdout.contains("handoffs: 2  warm: 2  cold: 0"), "{stdout}");
    assert!(stdout.contains("idle 5-45m: n=2"), "{stdout}");

    let out = diag(
        &cfg,
        dir.path(),
        &["handoff-usage", "--since", "2026-10-09"],
    );
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(text(out.stderr).starts_with("error: no handoff found"));
    let out = diag(&cfg, dir.path(), &["handoff-usage", "--since", "10/09"]);
    assert_eq!(out.status.code(), Some(2), "bad date is a usage error");
    let missing = dir.path().join("nope");
    let out = diag(
        &cfg,
        dir.path(),
        &["handoff-usage", "--root", missing.to_str().unwrap()],
    );
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(text(out.stderr).contains("no such dir"));
}

/// [`diag`] without named env vars (the no-home edge of `diag thread`).
fn diag_removed(cfg: &Path, args: &[&str], remove: &[&str]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_saengharness"));
    command
        .arg("--config")
        .arg(cfg)
        .arg("diag")
        .args(args)
        .env_remove("SAENGHARNESS_CONFIG")
        .env_remove("SAENGHARNESS_DATA_DIR")
        .env("USERPROFILE", "")
        .env("HOME", "");
    for name in remove {
        command.env_remove(name);
    }
    command.output().unwrap()
}

#[test]
fn job_reads_files_in_the_given_order() {
    let (dir, cfg, logs) = data_dir();
    fs::write(
        logs.join("saengharness.log"),
        "[2026-10-08 10:00:00,001] [INFO] job: start job=ab12cd34 channel=777\n",
    )
    .unwrap();
    fs::write(
        logs.join("saengharness.log.1"),
        "[2026-10-08 10:05:00,001] [INFO] job: done job=ab12cd34 outcome=ok\n",
    )
    .unwrap();
    // --file beats the rotated set and keeps this exact order (not oldest first).
    let out = diag(
        &cfg,
        dir.path(),
        &[
            "job",
            "ab12cd34",
            "--file",
            logs.join("saengharness.log").to_str().unwrap(),
            "--file",
            logs.join("saengharness.log.1").to_str().unwrap(),
        ],
    );
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        text(out.stdout),
        "== job ab12cd34: 2 record(s)\n\
         [2026-10-08 10:00:00,001] [INFO] job: start job=ab12cd34 channel=777\n\
         [2026-10-08 10:05:00,001] [INFO] job: done job=ab12cd34 outcome=ok\n\
         first 2026-10-08 10:00:00, last 2026-10-08 10:05:00, duration 5m0s\n"
    );
}

#[test]
fn tokens_without_a_db_names_the_file() {
    let (dir, cfg, _logs) = data_dir();
    let out = diag(&cfg, dir.path(), &["tokens"]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(text(out.stderr).starts_with("error: no db at "));
}

#[test]
fn handoff_usage_with_a_root_and_without_rows() {
    let (dir, cfg, _logs) = data_dir();
    let session = concat!(
        r#"{"type":"user","timestamp":"2026-10-08T03:10:00Z","message":{"content":"We are about to roll this conversation over into a fresh session. x"}}"#,
        "\r\n",
        r#"{"type":"assistant","timestamp":"2026-10-08T03:10:05Z","message":{"usage":{"cache_read_input_tokens":5000,"cache_creation_input_tokens":10,"output_tokens":100}}}"#,
        "\r\n",
    );
    let root = dir.path().join("given").join("projects");
    let project = root.join("p");
    fs::create_dir_all(&project).unwrap();
    fs::write(project.join("s.jsonl"), session).unwrap();

    // --root skips the home default set; no --rows: the summary only.
    let out = diag(
        &cfg,
        dir.path(),
        &["handoff-usage", "--root", root.to_str().unwrap()],
    );
    assert!(out.status.success(), "{out:?}");
    let stdout = text(out.stdout);
    assert!(stdout.contains("handoffs: 1"), "{stdout}");
    assert!(
        !stdout.contains("idle="),
        "row lines only with --rows: {stdout}"
    );
}

#[test]
fn thread_reports_the_edges_without_a_home_or_a_readable_db() {
    let (dir, cfg, logs) = data_dir();
    fs::write(
        logs.join("saengharness.log"),
        "[2026-10-08 10:00:00,001] [INFO] job: start job=ab12cd34 channel=4242\n",
    )
    .unwrap();
    let data = dir.path().join("data");

    // No db file: the one "(no db)" line.
    let out = diag(&cfg, dir.path(), &["thread", "4242"]);
    assert!(out.status.success(), "{out:?}");
    let stdout = text(out.stdout);
    assert!(stdout.contains("  (no db)\n"), "{stdout}");

    // A db the child cannot open (an exclusive no-share lock, as a crashed writer would
    // leave on Windows): "(unreadable: ...)".
    fs::write(data.join("saengharness.db"), b"placeholder bytes").unwrap();
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        let lock = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .share_mode(0)
            .open(data.join("saengharness.db"))
            .unwrap();
        let out = diag(&cfg, dir.path(), &["thread", "4242"]);
        assert!(out.status.success(), "{out:?}");
        assert!(text(out.stdout).contains("  (unreadable: "));
        drop(lock);
    }

    // A valid db without the transcript tables: the per-table error line.
    fs::remove_file(data.join("saengharness.db")).unwrap();
    let db = rusqlite::Connection::open(data.join("saengharness.db")).unwrap();
    db.execute_batch("CREATE TABLE other (x INTEGER);").unwrap();
    drop(db);
    let out = diag(&cfg, dir.path(), &["thread", "4242"]);
    assert!(out.status.success(), "{out:?}");
    let stdout = text(out.stdout);
    assert!(stdout.contains("== transcript: "), "{stdout}");
    assert!(
        !stdout.contains("== transcript: 0 row(s)"),
        "a missing table is an error line: {stdout}"
    );
    assert!(stdout.contains("== pending_jobs: "), "{stdout}");
    assert!(
        !stdout.contains("== pending_jobs: 0 row(s)"),
        "a missing table is an error line: {stdout}"
    );

    // No USERPROFILE and no HOME: the transcripts section says so.
    let out = diag_removed(&cfg, &["thread", "4242"], &["USERPROFILE", "HOME"]);
    assert!(out.status.success(), "{out:?}");
    let stdout = text(out.stdout);
    assert!(
        stdout.contains("== claude transcripts: no USERPROFILE or HOME\n"),
        "{stdout}"
    );
}

/// `diag smoke` with fake CLIs: `CLAUDE_COMMAND` / `AGY_COMMAND` point at `.cmd` scripts in `dir`.
#[cfg(windows)]
fn diag_smoke(dir: &Path, args: &[&str]) -> Output {
    let cfg = dir.join("config.toml");
    fs::write(&cfg, "").unwrap();
    // Env, not the file: a host `AGY_COMMAND` / `CLAUDE_COMMAND` env would win over the file.
    Command::new(env!("CARGO_BIN_EXE_saengharness"))
        .arg("--config")
        .arg(&cfg)
        .args(["diag", "smoke"])
        .args(args)
        .env_remove("SAENGHARNESS_CONFIG")
        .env_remove("SAENGHARNESS_DATA_DIR")
        .env("CLAUDE_COMMAND", dir.join("claude.cmd"))
        .env("AGY_COMMAND", dir.join("agy.cmd"))
        .env("USERPROFILE", dir)
        .env("HOME", dir)
        .output()
        .unwrap()
}

/// Fake `claude`: `ok` when the profile dir (env) ends in `-ok` or is unset, else an error JSON.
#[cfg(windows)]
#[test]
fn smoke_claude_pings_each_combo_per_dir_and_fails_a_bad_one() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("claude.cmd"),
        "@echo off\r\nif \"%CLAUDE_CONFIG_DIR:~-3%\"==\"bad\" (echo {\"result\":\"limit\",\"is_error\":true} & exit /b 1)\r\necho {\"result\":\"pong %4 %6\",\"is_error\":false,\"modelUsage\":{\"m-%4\":{}}}\r\n",
    )
    .unwrap();
    let out = diag_smoke(
        dir.path(),
        &[
            "claude",
            "--model",
            "haiku",
            "--effort",
            "low",
            "--dir",
            "C:/x/.claude-ok",
            "--dir",
            "C:/x/.claude-bad",
        ],
    );
    let stdout = text(out.stdout);
    assert_eq!(out.status.code(), Some(1), "{stdout}");
    assert!(
        stdout.contains("OK   haiku            low     .claude-ok pong haiku low [m-haiku]"),
        "{stdout}"
    );
    assert!(
        stdout.contains("FAIL haiku            low     .claude-bad limit"),
        "{stdout}"
    );
    assert!(stdout.contains("1/2 ok"), "{stdout}");
    assert!(text(out.stderr).contains("1 of 2 ping(s) failed"));

    let out = diag_smoke(
        dir.path(),
        &["claude", "--model", "haiku", "--effort", "nope"],
    );
    assert_eq!(out.status.code(), Some(1));
    assert!(text(out.stderr).contains("no model x effort combo matches the filters"));
}

/// Fake `agy`: the first call answers `No capacity`, the next `SUCCESS` (a marker file counts).
#[cfg(windows)]
#[test]
fn smoke_agy_retries_a_capacity_error_once() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("agy.cmd"),
        "@echo off\r\nmore >nul\r\nif exist \"%~dp0seen\" (echo {\"event\":\"init\",\"init\":{\"model\":\"m\"}} & echo {\"event\":\"result\",\"result\":{\"status\":\"SUCCESS\",\"response\":\"pong\"}} & exit /b 0)\r\necho x>\"%~dp0seen\"\r\necho {\"event\":\"result\",\"result\":{\"status\":\"ERROR\",\"error\":\"503 No capacity\"}}\r\nexit /b 1\r\n",
    )
    .unwrap();
    // Read the id from the live table so a model rename never stales this test.
    let model = bot::agy::profile::MODELS
        .iter()
        .find(|m| m.efforts.contains(&"low"))
        .expect("an agy model with effort low")
        .id;
    let out = diag_smoke(
        dir.path(),
        &["agy", "--model", model, "--effort", "low", "--jobs", "1"],
    );
    let stdout = text(out.stdout);
    assert!(out.status.success(), "{stdout}{}", text(out.stderr));
    assert!(
        stdout.contains(&format!("OK   {model:<16} low     (retried) pong [m]")),
        "{stdout}"
    );
}

/// No network: every account here lacks a token, so no fetch runs and the smoke fails.
#[cfg(windows)]
#[test]
fn smoke_usage_names_token_less_accounts_and_fails() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join(".claude")).unwrap();
    let out = diag_smoke(dir.path(), &["usage"]);
    let stdout = text(out.stdout);
    assert_eq!(out.status.code(), Some(1), "{stdout}");
    assert!(stdout.starts_with("TTL=300s"), "{stdout}");
    assert!(stdout.contains(": no OAuth token"), "{stdout}");
    assert!(
        stdout.contains("✓ cache: re-read within TTL made 0 HTTP calls"),
        "{stdout}"
    );
    assert!(stdout.contains("HTTP calls: 0"), "{stdout}");
    let gone = dir.path().join("gone");
    let out = diag_smoke(dir.path(), &["usage", "--dir", gone.to_str().unwrap()]);
    assert!(text(out.stdout).contains(&format!("✗ {}: no OAuth token", gone.display())));
}

/// `diag procs` on a temp data dir: a child whose command line holds that dir's sessions path
/// and has no bot above it is a leftover (exit 1); once it is gone, all clear (exit 0).
#[cfg(windows)]
#[test]
fn procs_flags_a_marked_child_and_clears_when_it_ends() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("config.toml");
    fs::write(&cfg, "").unwrap();
    let marker = dir.path().join("sessions").join("procs-test");
    let procs = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_saengharness"))
            .arg("--config")
            .arg(&cfg)
            .args(["diag", "procs"])
            .args(args)
            .env_remove("SAENGHARNESS_CONFIG")
            .env_remove("SAENGHARNESS_DATA_DIR")
            .output()
            .unwrap()
    };
    // A ping to loopback holds the line ~30 s; the marker rides along as a `rem` argument.
    let mut child = Command::new("cmd")
        .args(["/d", "/c", "ping -n 30 -w 1000 127.0.0.1 >nul & rem"])
        .arg(&marker)
        .spawn()
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(500));
    let out = procs(&["--full"]);
    let stdout = text(out.stdout);
    child.kill().unwrap();
    child.wait().unwrap();
    assert_eq!(out.status.code(), Some(1), "{stdout}");
    assert!(
        stdout.contains(&format!("LEFTOVER PID={:<7}", child.id())),
        "{stdout}"
    );
    assert!(stdout.contains(&marker.display().to_string()), "{stdout}");
    assert!(
        stdout.ends_with("leftover Saengharness process(es).\n"),
        "{stdout}"
    );
    let out = procs(&[]);
    let stdout = text(out.stdout);
    assert!(!stdout.contains(&marker.display().to_string()), "{stdout}");
}
