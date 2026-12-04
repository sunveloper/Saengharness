//! `bot::session::pending` (pending markers in the `pending_jobs` table).

use bot::session::pending::{KIND_SCHEMA, Marker, Pending, SCHEMA};
use common::store::{self, Migrations};
use tempfile::TempDir;

const TEST_MIGRATIONS: Migrations = Migrations {
    crate_name: "session_pending_test",
    steps: &[SCHEMA, KIND_SCHEMA],
};

fn pending() -> (TempDir, Pending) {
    let dir = TempDir::new().expect("tempdir");
    let conn = store::open(&dir.path().join("t.db"), &[TEST_MIGRATIONS]).expect("open");
    (dir, Pending::new(conn))
}

fn marker(job_id: &str, started_at: f64) -> Marker {
    Marker {
        job_id: job_id.to_owned(),
        channel_id: 1_562_513_534_640_979_982,
        backend: "claude".to_owned(),
        prompt: "ทำต่อ".to_owned(),
        message_id: Some(42),
        connecting_message_id: None,
        output_file: r"C:\s\.job_a.stdout".to_owned(),
        error_file: r"C:\s\.job_a.stderr".to_owned(),
        pid: None,
        cli_image: None,
        started_at,
        kind: bot::dispatch::TurnKind::Browser,
    }
}

#[test]
fn write_load_update_delete_roundtrip() {
    let (_dir, pending) = pending();
    assert!(pending.load_all().is_empty());
    let first = marker("a", 100.5);
    pending.write(&first).expect("write");
    pending.write(&marker("b", 50.0)).expect("write");
    let all = pending.load_all();
    assert_eq!(
        all.iter().map(|m| m.job_id.as_str()).collect::<Vec<_>>(),
        ["b", "a"]
    );
    assert_eq!(
        all[1], first,
        "every field survives, big snowflake included"
    );

    // ROADMAP §5.2: the job's kind survives (the watchdog's long cap after a restart); no
    // marker reads as none, and a row from before the column reads as an owner turn.
    assert_eq!(pending.kind("a"), Some(bot::dispatch::TurnKind::Browser));
    assert_eq!(pending.kind("zzz"), None);
    assert_eq!(
        bot::dispatch::TurnKind::parse("owner"),
        bot::dispatch::TurnKind::Owner
    );
    assert_eq!(
        bot::dispatch::TurnKind::parse("from-a-newer-build"),
        bot::dispatch::TurnKind::Owner
    );
    for kind in [
        bot::dispatch::TurnKind::Bot,
        bot::dispatch::TurnKind::GoalLoop,
        bot::dispatch::TurnKind::FeedbackAsk,
        bot::dispatch::TurnKind::Browser,
    ] {
        assert_eq!(bot::dispatch::TurnKind::parse(kind.as_str()), kind);
    }

    assert!(pending.update_pid("a", 4321, "cmd.exe").expect("update"));
    let a = pending
        .load_all()
        .into_iter()
        .find(|m| m.job_id == "a")
        .expect("a");
    assert_eq!(
        (a.pid, a.cli_image.as_deref()),
        (Some(4321), Some("cmd.exe"))
    );
    assert!(
        !pending.update_pid("zzz", 1, "x").expect("update"),
        "missing marker"
    );

    pending.delete("a").expect("delete");
    pending.delete("a").expect("delete twice is fine");
    assert_eq!(pending.load_all().len(), 1);
}

#[test]
fn rewriting_a_job_replaces_it() {
    let (_dir, pending) = pending();
    pending.write(&marker("a", 1.0)).expect("write");
    let mut again = marker("a", 2.0);
    again.prompt = "second".to_owned();
    pending.write(&again).expect("write");
    assert_eq!(pending.load_all(), vec![again]);
}

#[test]
fn now_is_unix_seconds() {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_secs_f64();
    assert!((now - bot::session::pending::now()).abs() < 60.0);
}
