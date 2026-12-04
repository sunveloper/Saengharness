//! The production repo-memory rows (`ObservationRows`) and the `!memory` usage line.

use memory::curated::{
    CuratedSettings, Mode, ObservationRows, RepoMemoryRows, RowEdit, Store, Target, usage_line,
};
use serde_json::json;

const DIRECT: Mode = Mode {
    review_turn: false,
    approval: false,
    origin: "tool",
};

fn open() -> (tempfile::TempDir, rusqlite::Connection) {
    let dir = tempfile::tempdir().unwrap();
    let conn =
        common::store::open(&dir.path().join("saengharness.db"), &[memory::MIGRATIONS]).unwrap();
    (dir, conn)
}

fn texts(conn: &rusqlite::Connection, project: &str) -> Vec<String> {
    ObservationRows
        .list(conn, project)
        .unwrap()
        .into_iter()
        .map(|r| r.text)
        .collect()
}

#[test]
fn rows_insert_update_delete_per_project_in_id_order() {
    let (_dir, conn) = open();
    let rows = ObservationRows;
    rows.apply(
        &conn,
        "git:a",
        &[RowEdit::Insert("one".into()), RowEdit::Insert("two".into())],
    )
    .unwrap();
    rows.apply(&conn, "git:b", &[RowEdit::Insert("other".into())])
        .unwrap();
    assert_eq!(texts(&conn, "git:a"), ["one", "two"]);
    assert_eq!(texts(&conn, "git:b"), ["other"]);
    let first = rows.list(&conn, "git:a").unwrap()[0].id;
    rows.apply(
        &conn,
        "git:a",
        &[RowEdit::Update {
            id: first,
            text: "uno".into(),
        }],
    )
    .unwrap();
    assert_eq!(texts(&conn, "git:a"), ["uno", "two"]);
    // A row of another project is never touched through this one.
    let other = rows.list(&conn, "git:b").unwrap()[0].id;
    rows.apply(&conn, "git:a", &[RowEdit::Delete(other)])
        .unwrap();
    assert_eq!(texts(&conn, "git:b"), ["other"]);
    rows.apply(&conn, "git:a", &[RowEdit::Delete(first)])
        .unwrap();
    assert_eq!(texts(&conn, "git:a"), ["two"]);
}

#[test]
fn rows_are_searchable_observations_of_the_manual_session() {
    let (_dir, mut conn) = open();
    let settings = CuratedSettings::default();
    let rows = ObservationRows;
    let out = Store::new(&mut conn, &rows, Some("git:a"), &settings).tool(
        &json!({"target": "memory", "action": "add", "content": "deploy uses port 8766"}),
        DIRECT,
    );
    assert!(out.success, "{out:?}");
    let (session, kind, narrative): (String, String, String) = conn
        .query_row(
            "SELECT memory_session_id, type, narrative FROM observations WHERE project = 'git:a'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(session, "manual-content-git:a-saengharness");
    assert_eq!(kind, "discovery");
    assert_eq!(narrative, "deploy uses port 8766");
    // Auto-captured observations of the same project are not memory rows.
    conn.execute(
        "INSERT INTO observations (memory_session_id, project, type, title, narrative, content_hash, created_at, created_at_epoch)
         VALUES ('auto-1', 'git:a', 'discovery', 't', 'auto', 'h1', '2026-01-01T00:00:00Z', 1)",
        [],
    )
    .unwrap();
    let entries = Store::new(&mut conn, &rows, Some("git:a"), &settings).entries(Target::Memory);
    assert_eq!(entries, ["deploy uses port 8766"]);
}

#[test]
fn usage_line_counts_entries_and_delimiters() {
    assert_eq!(usage_line(&[], 2200), "0% — 0/2,200 chars");
    // 3 + 3 + delimiter (3 chars) = 9 of 10.
    assert_eq!(
        usage_line(&["abc".to_string(), "def".to_string()], 10),
        "90% — 9/10 chars"
    );
}
