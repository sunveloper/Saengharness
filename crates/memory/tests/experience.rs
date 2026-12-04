//! `memory::experience` (the `experience` table).

use common::store::{self, Migrations};
use memory::experience::{
    self, Limits, SCHEMA, TEACHER_CHANNEL_ID, Turn, confidence_for, load_experience,
    record_experience, source_type_for,
};
use rusqlite::Connection;
use tempfile::TempDir;

const TEST_MIGRATIONS: Migrations = Migrations {
    crate_name: "experience_test",
    steps: &[SCHEMA],
};

fn db() -> (TempDir, Connection) {
    let dir = TempDir::new().expect("tempdir");
    let conn = store::open(&dir.path().join("t.db"), &[TEST_MIGRATIONS]).expect("open");
    (dir, conn)
}

fn turn(job_id: &str, prompt: &str) -> Turn {
    Turn {
        job_id: job_id.to_owned(),
        channel: 111,
        user: Some(42),
        backend: "claude".to_owned(),
        prompt: prompt.to_owned(),
        result: "done ok".to_owned(),
        status: "done".to_owned(),
        ..Turn::default()
    }
}

#[test]
fn append_then_load() {
    let (_d, mut conn) = db();
    let limits = Limits::default();
    record_experience(&mut conn, &turn("j1", "hello"), 1_700_000_000.0, &limits).unwrap();
    record_experience(&mut conn, &turn("j2", "world"), 1_700_000_001.0, &limits).unwrap();
    let prompts: Vec<_> = load_experience(&conn)
        .unwrap()
        .into_iter()
        .map(|r| r.prompt)
        .collect();
    assert_eq!(prompts, ["hello", "world"]);
}

#[test]
fn rotation_caps_store() {
    // ~1.4 KB rows: 3 fit 5000 B, 4 do not. Each byte-cap trim also applies max_entries = 2,
    // so the count goes 3 -> 2 on every even insert; 50 inserts end at 2.
    let (_d, mut conn) = db();
    let limits = Limits {
        max_bytes: 5000,
        max_entries: 2,
    };
    for i in 0..50 {
        let t = turn(&format!("j{i}"), &format!("{} {i}", "x".repeat(1000)));
        record_experience(&mut conn, &t, 1_700_000_000.0 + f64::from(i), &limits).unwrap();
    }
    let rows = load_experience(&conn).unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows.last().unwrap().job_id, "j49"); // newest kept
}

#[test]
fn rotation_noop_below_cap() {
    let (_d, mut conn) = db();
    let limits = Limits::default();
    assert_eq!(limits.max_bytes, 50 * 1024 * 1024);
    assert_eq!(limits.max_entries, 20_000);
    for i in 0..10 {
        record_experience(
            &mut conn,
            &turn(&format!("j{i}"), "p"),
            f64::from(i),
            &limits,
        )
        .unwrap();
    }
    assert_eq!(load_experience(&conn).unwrap().len(), 10);
}

#[test]
fn rotation_needs_both_caps() {
    // Many tiny rows stay while the byte cap is not crossed.
    let (_d, mut conn) = db();
    let limits = Limits {
        max_bytes: 1_000_000,
        max_entries: 3,
    };
    for i in 0..10 {
        record_experience(
            &mut conn,
            &turn(&format!("j{i}"), "p"),
            f64::from(i),
            &limits,
        )
        .unwrap();
    }
    assert_eq!(load_experience(&conn).unwrap().len(), 10);
}

#[test]
fn rotation_prunes_large_rows_to_byte_cap() {
    // Few big rows under max_entries still must fit the byte budget: oldest go first.
    let (_d, mut conn) = db();
    let limits = Limits {
        max_bytes: 5_500,
        max_entries: 100,
    };
    let big = "x".repeat(2_000); // ~2.4-2.6 KB per row with overhead
    for i in 0..5 {
        let t = turn(&format!("j{i}"), &big);
        record_experience(&mut conn, &t, f64::from(i), &limits).unwrap();
    }
    let ids: Vec<_> = load_experience(&conn)
        .unwrap()
        .into_iter()
        .map(|r| r.job_id)
        .collect();
    assert_eq!(ids, ["j3", "j4"]);
}

// ── provenance ──

#[test]
fn confidence_table_is_deterministic() {
    assert_eq!(confidence_for("backend_result", "done", Some(true)), 0.95);
    assert_eq!(confidence_for("backend_result", "done", Some(false)), 0.2);
    assert_eq!(confidence_for("backend_result", "done", None), 0.6);
    assert_eq!(confidence_for("backend_result", "error", None), 0.3);
    assert_eq!(confidence_for("teacher_run", "done", None), 0.5);
}

#[test]
fn a_verified_turn_outranks_an_unchecked_one() {
    let checked = confidence_for("backend_result", "done", Some(true));
    let unchecked = confidence_for("backend_result", "done", None);
    let failed = confidence_for("backend_result", "done", Some(false));
    assert!(checked > unchecked && unchecked > failed);
}

#[test]
fn teacher_runs_are_tagged_by_their_reserved_channel() {
    assert_eq!(source_type_for(TEACHER_CHANNEL_ID), "teacher_run");
    assert_eq!(source_type_for(111), "backend_result");
}

#[test]
fn record_carries_provenance() {
    let (_d, mut conn) = db();
    let t = Turn {
        verified: Some(true),
        ..turn("j1", "p")
    };
    record_experience(&mut conn, &t, 1.0, &Limits::default()).unwrap();
    let r = &load_experience(&conn).unwrap()[0];
    assert_eq!(r.source_type, "backend_result");
    assert_eq!(r.verified, Some(true));
    assert_eq!(r.confidence, 0.95);
    assert!(r.usable_for_instruction);
    assert_eq!(r.superseded_by, None);
    assert_eq!(r.repeat_count, 1);
}

#[test]
fn a_failed_verify_gate_bars_the_turn_from_being_quoted() {
    let (_d, mut conn) = db();
    let t = Turn {
        verified: Some(false),
        result: "r".to_owned(),
        ..turn("j2", "p")
    };
    record_experience(&mut conn, &t, 1.0, &Limits::default()).unwrap();
    let r = &load_experience(&conn).unwrap()[0];
    assert_eq!(r.verified, Some(false));
    assert!(!r.usable_for_instruction);
    assert_eq!(r.result, "r"); // still recorded: the learning loop mines failures
}

#[test]
fn an_unchecked_turn_stays_quotable() {
    let (_d, mut conn) = db();
    record_experience(&mut conn, &turn("j3", "p"), 1.0, &Limits::default()).unwrap();
    let r = &load_experience(&conn).unwrap()[0];
    assert_eq!(r.verified, None);
    assert!(r.usable_for_instruction);
}

#[test]
fn teacher_turn_gets_teacher_confidence() {
    let (_d, mut conn) = db();
    let t = Turn {
        channel: TEACHER_CHANNEL_ID,
        ..turn("j4", "p")
    };
    record_experience(&mut conn, &t, 1.0, &Limits::default()).unwrap();
    let r = &load_experience(&conn).unwrap()[0];
    assert_eq!(r.source_type, "teacher_run");
    assert_eq!(r.confidence, 0.5);
}

#[test]
fn error_flags_come_from_status_and_result() {
    let f = experience::error_flags("error", "⏱️ ตอบช้าเกินไป (600s)");
    assert!(f.is_error && f.timeout && f.error_result_prefix && !f.not_installed);
    let f = experience::error_flags("done", "❌ CLI ไม่เจอที่ path C:\\x");
    assert!(!f.is_error && f.not_installed && f.error_result_prefix && !f.timeout);
    let f = experience::error_flags("done", "all good ❌");
    assert!(!f.is_error && !f.not_installed && !f.error_result_prefix && !f.timeout);
}

#[test]
fn every_field_round_trips() {
    let (_d, mut conn) = db();
    let t = Turn {
        status: "error".to_owned(),
        result: "⚠️ boom".to_owned(),
        tokens: serde_json::json!({"input": 10, "output": 3}),
        active_skills: Some(vec!["a".to_owned(), "b".to_owned()]),
        repo: Some(r"C:\src\one".to_owned()),
        is_new_thread: true,
        followup_attempt: 2,
        repo_map_chars: 1500,
        carryover_chars: 300,
        memory_chars: 77,
        ..turn("j5", "p")
    };
    record_experience(&mut conn, &t, 12.5, &Limits::default()).unwrap();
    let r = &load_experience(&conn).unwrap()[0];
    assert_eq!(r.ts, 12.5);
    assert_eq!(r.channel, 111);
    assert_eq!(r.user, Some(42));
    assert_eq!(r.tokens, serde_json::json!({"input": 10, "output": 3}));
    assert_eq!(
        r.active_skills.as_deref(),
        Some(&["a".to_owned(), "b".to_owned()][..])
    );
    assert_eq!(r.repo.as_deref(), Some(r"C:\src\one"));
    assert!(r.is_new_thread);
    assert_eq!(
        (
            r.followup_attempt,
            r.repo_map_chars,
            r.carryover_chars,
            r.memory_chars
        ),
        (2, 1500, 300, 77)
    );
    assert!(r.error_flags.is_error && r.error_flags.error_result_prefix);
    assert_eq!(r.confidence, 0.3);
    assert_eq!(r.strength, None);
}

#[test]
fn empty_tokens_store_as_an_empty_object() {
    let (_d, mut conn) = db();
    record_experience(&mut conn, &turn("j6", "p"), 1.0, &Limits::default()).unwrap();
    assert_eq!(
        load_experience(&conn).unwrap()[0].tokens,
        serde_json::json!({})
    );
}
