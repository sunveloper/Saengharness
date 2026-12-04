//! The log read
//! back for `saengharness diag log`. New: the reader parses what the logger writes; CRLF; TRACE.

use std::fs;

use common::log::read::{self, Filter, Record};
use common::log::{self, LOG_FILE};
use common::redact::SharedRedactor;
use tracing::Level;

const LOG: &str = "\
[2026-10-07 23:59:00,001] [ERROR] old failure
[2026-10-08 10:00:00,001] [INFO] started
[2026-10-08 10:05:00,001] [WARNING] tree_watch: git exploded
[2026-10-08 10:06:00,001] [ERROR] Thread 42 crashed
Traceback (most recent call last):
  File \"a.py\", line 1, in <module>
    boom()
  File \"b.py\", line 9, in boom
    raise ValueError('bad')
ValueError: bad
[2026-10-08 10:07:00,001] [INFO] Thread 42 retry ok
";

fn levels<'a>(records: impl IntoIterator<Item = &'a Record>) -> Vec<&'a str> {
    records.into_iter().map(|r| r.level.as_str()).collect()
}

#[test]
fn log_blocks_attach_traceback_lines_to_their_record() {
    let records = read::parse(LOG);
    assert_eq!(
        levels(&records),
        ["ERROR", "INFO", "WARNING", "ERROR", "INFO"]
    );
    assert_eq!(records[3].lines.last().unwrap(), "ValueError: bad");
    assert_eq!(records[3].time, "2026-10-08 10:06:00");
}

#[test]
fn log_select_by_level_since_and_grep() {
    let records = read::parse(LOG);
    let since = Filter {
        since: Some("10:00".into()),
        ..Filter::default()
    };
    // 23:59 the day before is out.
    assert_eq!(levels(read::select(&records, &since)), ["WARNING", "ERROR"]);
    let grep = Filter {
        level: "info".into(),
        grep: Some(read::grep("thread 42").unwrap()),
        ..Filter::default()
    };
    assert_eq!(levels(read::select(&records, &grep)), ["ERROR", "INFO"]);
    let last = Filter {
        level: "ERROR".into(),
        n: 1,
        ..Filter::default()
    };
    let picked = read::select(&records, &last);
    assert_eq!(picked.len(), 1);
    assert!(picked[0].lines[0].ends_with("Thread 42 crashed"));
    let unknown = Filter {
        level: "LOUD".into(),
        ..Filter::default()
    };
    assert_eq!(
        levels(read::select(&records, &unknown)),
        ["ERROR", "WARNING", "ERROR"]
    );
}

#[test]
fn log_render_keeps_the_traceback_tail() {
    let text = read::render(&read::parse(LOG)[3], "dist");
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(
        lines[0],
        "dist [2026-10-08 10:06:00,001] [ERROR] Thread 42 crashed"
    );
    assert_eq!(lines[1], "    … 3 lines");
    assert_eq!(lines.last().unwrap().trim(), "ValueError: bad");
    assert!(!text.contains("a.py"), "{text}"); // only the last frames survive
}

#[test]
fn reads_back_what_the_logger_writes() {
    let dir = tempfile::tempdir().unwrap();
    let (subscriber, _guard) =
        log::subscriber(dir.path(), Level::INFO, SharedRedactor::default(), None).unwrap();
    // This test's target is not an app target: the file gets WARNING and up.
    tracing::subscriber::with_default(subscriber, || {
        tracing::warn!("disk low");
        tracing::error!(trace = "frame one\nframe two", "thread 7 crashed");
    });
    let text = fs::read_to_string(dir.path().join(LOG_FILE)).unwrap();
    let records = read::parse(&text);
    assert_eq!(levels(&records), ["WARNING", "ERROR"], "{text}");
    assert_eq!(records[1].lines.len(), 3, "{text}");
    let errors = Filter {
        level: "ERROR".into(),
        ..Filter::default()
    };
    let picked = read::select(&records, &errors);
    assert_eq!(levels(picked.iter().copied()), ["ERROR"]);
    assert!(
        picked[0].lines[0].contains("] [ERROR] thread 7 crashed pid="),
        "{text}"
    );
}

#[test]
fn crlf_lines_and_trace_level() {
    let text = LOG.replace('\n', "\r\n") + "[2026-10-08 10:08:00,001] [TRACE] noise\r\n";
    let records = read::parse(&text);
    assert_eq!(records[3].lines.last().unwrap(), "ValueError: bad");
    let all = Filter {
        level: "TRACE".into(),
        n: 0,
        ..Filter::default()
    };
    assert_eq!(read::select(&records, &all).len(), 6);
}

// `diag job` / `diag thread` / `diag feature` selection and rendering.

const JOBS: &str = "\
[2026-10-08 10:00:00,001] [INFO] job: start job=ab12cd34 channel=111
[2026-10-08 10:00:05,001] [INFO] backend: spawn job ab12cd34
[2026-10-08 10:00:06,001] [INFO] job: start job=ab12cd345 channel=222
[2026-10-08 10:01:00,001] [WARNING] claude: retry
Error: ab12cd34 timed out
[2026-10-08 10:02:30,001] [INFO] job: done job=ab12cd34 outcome=ok
[2026-10-08 10:03:00,001] [INFO] jobber: done job=zz
";

#[test]
fn id_matches_as_a_word_in_message_fields_or_trace() {
    let records = read::parse(JOBS);
    let id = read::id_regex("ab12cd34");
    let picked = read::pick(&records, 0, |r| read::mentions(r, &id));
    let times: Vec<&str> = picked.iter().map(|r| &r.time[11..]).collect();
    // `ab12cd345` (another job) is not a word match; the trace line of the warning is.
    assert_eq!(times, ["10:00:00", "10:00:05", "10:01:00", "10:02:30"]);
    let channel = read::id_regex("111");
    assert_eq!(
        read::pick(&records, 0, |r| read::mentions(r, &channel)).len(),
        1
    );
    // `n` keeps the last ones.
    let last = read::pick(&records, 1, |r| read::mentions(r, &id));
    assert_eq!(last[0].time, "2026-10-08 10:02:30");
}

#[test]
fn span_line_gives_first_last_and_duration() {
    let records = read::parse(JOBS);
    let all: Vec<&Record> = records.iter().collect();
    assert_eq!(
        read::span(&all[..4]).unwrap(),
        "first 2026-10-08 10:00:00, last 2026-10-08 10:01:00, duration 1m0s"
    );
    assert_eq!(
        read::span(&all[..1]).unwrap(),
        "first 2026-10-08 10:00:00, last 2026-10-08 10:00:00, duration 0s"
    );
    assert_eq!(read::span(&[]), None);
}

#[test]
fn feature_prefix_matches_the_message_start_only() {
    let records = read::parse(JOBS);
    assert_eq!(
        read::message(&records[0]),
        "job: start job=ab12cd34 channel=111"
    );
    let picked = read::pick(&records, 0, |r| read::has_feature(r, "job"));
    // `jobber: ` and `backend: spawn job ...` are other features.
    assert_eq!(picked.len(), 3);
    assert!(picked.iter().all(|r| read::message(r).starts_with("job: ")));
}

#[test]
fn rotated_files_oldest_first() {
    // Old numbered backups (`.3` oldest), then the daily archives by date and part, then the
    // base; files that are not archives are left out.
    let dir = tempfile::tempdir().unwrap();
    for name in [
        "saengharness.log.1",
        "saengharness.log.3",
        "saengharness.log.2026-11-05.10",
        "saengharness.log.2026-11-05",
        "saengharness.log.2026-11-05.2",
        "saengharness.log.2026-11-04",
        "saengharness.log.rotating",
        "saengharness.log.bak",
        "other.log",
    ] {
        fs::write(dir.path().join(name), "").unwrap();
    }
    let base = dir.path().join(LOG_FILE);
    let names: Vec<String> = read::rotated(&base)
        .iter()
        .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        names,
        [
            "saengharness.log.3",
            "saengharness.log.1",
            "saengharness.log.2026-11-04",
            "saengharness.log.2026-11-05",
            "saengharness.log.2026-11-05.2",
            "saengharness.log.2026-11-05.10",
            "saengharness.log"
        ]
    );
}

#[test]
fn preview_cuts_to_120_chars_and_keeps_one_line() {
    assert_eq!(read::preview("a\r\nb\n"), "a\\nb\\n");
    let long = "ก".repeat(200);
    assert_eq!(read::preview(&long).chars().count(), 121); // 120 + `…`
    assert_eq!(
        read::text_field("prompt", "hi\nthere"),
        "prompt(len=8): \"hi\\nthere\""
    );
}

#[test]
fn session_files_list_size_and_preview_of_small_text_only() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("model.txt"), "opus\n").unwrap();
    fs::write(dir.path().join("big.log"), "x".repeat(64 * 1024 + 1)).unwrap();
    fs::write(dir.path().join("blob.bin"), [0xff_u8, 0xfe, 0x00]).unwrap();
    fs::create_dir(dir.path().join("sub")).unwrap();
    let lines = read::session_files(dir.path()).unwrap();
    assert_eq!(lines.len(), 4, "{lines:?}");
    // Sorted by name.
    assert!(lines[0].starts_with("  big.log  65537 B  "), "{lines:?}");
    assert!(lines[0].ends_with("(over 64 KiB, not read)"), "{lines:?}");
    assert!(lines[1].starts_with("  blob.bin  3 B  ") && lines[1].ends_with("(binary)"));
    assert!(lines[2].starts_with("  model.txt  5 B  ") && lines[2].ends_with("\"opus\\n\""));
    assert!(lines[3].starts_with("  sub/  "), "{lines:?}");
}

const TRANSCRIPT: &str = "CREATE TABLE transcript (id INTEGER PRIMARY KEY, channel_id INTEGER \
    NOT NULL, backend TEXT, prompt TEXT NOT NULL, result TEXT NOT NULL, timestamp REAL);
CREATE TABLE pending_jobs (job_id TEXT PRIMARY KEY, channel_id INTEGER NOT NULL, backend TEXT \
    NOT NULL, prompt TEXT NOT NULL, message_id INTEGER, connecting_message_id INTEGER, \
    output_file TEXT NOT NULL, error_file TEXT NOT NULL, pid INTEGER, cli_image TEXT, \
    started_at REAL NOT NULL);
INSERT INTO transcript (channel_id, backend, prompt, result, timestamp) VALUES
    (7, 'claude', 'first', 'one', 0), (8, 'agy', 'other', 'x', 0),
    (7, NULL, 'second', '', NULL), (7, 'claude', 'third', 'three', 0);
INSERT INTO pending_jobs VALUES ('ab12cd34', 7, 'claude', 'do it', NULL, NULL, 'o', 'e', 42, \
    NULL, 0);";

#[test]
fn db_rows_for_one_channel_last_n_with_lengths() {
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    conn.execute_batch(TRANSCRIPT).unwrap();
    let rows = read::transcript_rows(&conn, 7, 2).unwrap();
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert!(rows[0].starts_with("  #3 - backend=? "), "{rows:?}");
    assert!(
        rows[0].ends_with("prompt(len=6): \"second\" result(len=0): \"\""),
        "{rows:?}"
    );
    assert!(rows[1].starts_with("  #4 "), "{rows:?}");
    let pending = read::pending_rows(&conn, 7).unwrap();
    assert_eq!(pending.len(), 1);
    assert!(
        pending[0].starts_with("  job=ab12cd34 backend=claude pid=42 "),
        "{pending:?}"
    );
    assert!(
        pending[0].ends_with("prompt(len=5): \"do it\""),
        "{pending:?}"
    );
    assert!(read::pending_rows(&conn, 9).unwrap().is_empty());
}

#[test]
fn claude_transcripts_match_project_dirs_naming_the_channel() {
    let home = tempfile::tempdir().unwrap();
    let hit = home
        .path()
        .join(".claude-2")
        .join("projects")
        .join("C--data-sessions-777");
    fs::create_dir_all(&hit).unwrap();
    fs::write(hit.join("s1.jsonl"), "{}\n").unwrap();
    fs::write(hit.join("notes.txt"), "no").unwrap();
    let miss = home
        .path()
        .join(".claude")
        .join("projects")
        .join("C--data-sessions-778");
    fs::create_dir_all(&miss).unwrap();
    fs::write(miss.join("s2.jsonl"), "{}\n").unwrap();
    let other = home.path().join("claude").join("projects").join("x-777");
    fs::create_dir_all(&other).unwrap();
    fs::write(other.join("s3.jsonl"), "{}\n").unwrap();
    let lines = read::claude_transcripts(home.path(), "777");
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(
        lines[0].contains("s1.jsonl") && lines[0].contains(" 3 B "),
        "{lines:?}"
    );
}
