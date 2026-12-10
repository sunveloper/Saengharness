use common::store::open;
use memory::maint::{FTS_TABLES, run_maintenance};
use memory::search::{SearchOptions, search_observations};
use memory::store::{NewObservation, NewToolUse, insert_observation, insert_tool_use};
use rusqlite::Connection;

const DAY: i64 = 86_400_000;
const NOW: i64 = 1_800_000_000_000;

fn db() -> (tempfile::TempDir, Connection) {
    let dir = tempfile::tempdir().unwrap();
    let conn = open(&dir.path().join("memory.db"), &[memory::MIGRATIONS]).unwrap();
    (dir, conn)
}

fn tool_use(conn: &mut Connection, id: &str, epoch: i64) {
    insert_tool_use(
        conn,
        &NewToolUse {
            tool_use_id: id.into(),
            content_session_id: "c".into(),
            memory_session_id: "m".into(),
            project: "p".into(),
            tool_name: "Edit".into(),
            created_at_epoch: Some(epoch),
            ..Default::default()
        },
    )
    .unwrap();
}

fn count(conn: &Connection) -> i64 {
    conn.query_row("SELECT COUNT(*) FROM tool_uses", [], |r| r.get(0))
        .unwrap()
}

#[test]
fn merge_runs_on_every_fts_table_and_search_still_works() {
    let (_dir, mut conn) = db();
    insert_observation(
        &mut conn,
        &NewObservation {
            memory_session_id: "m".into(),
            project: "p".into(),
            obs_type: "discovery".into(),
            title: "zebrafinch migration".into(),
            narrative: Some("birds".into()),
            created_at_epoch: Some(NOW),
            ..Default::default()
        },
    )
    .unwrap();
    let report = run_maintenance(&conn, NOW, 0).unwrap();
    assert_eq!(report.fts_merged, FTS_TABLES.len());
    let found = search_observations(&conn, "zebrafinch", &SearchOptions::default()).unwrap();
    assert_eq!(found.len(), 1);
}

#[test]
fn old_tool_uses_deleted_new_kept() {
    let (_dir, mut conn) = db();
    tool_use(&mut conn, "old", NOW - 31 * DAY);
    tool_use(&mut conn, "new", NOW - 29 * DAY);
    let report = run_maintenance(&conn, NOW, 30).unwrap();
    assert_eq!(report.tool_uses_deleted, 1);
    assert_eq!(count(&conn), 1);
    let left: String = conn
        .query_row("SELECT tool_use_id FROM tool_uses", [], |r| r.get(0))
        .unwrap();
    assert_eq!(left, "new");
}

#[test]
fn keep_days_zero_or_negative_deletes_nothing() {
    let (_dir, mut conn) = db();
    tool_use(&mut conn, "old", 1);
    for keep in [0, -5] {
        assert_eq!(
            run_maintenance(&conn, NOW, keep).unwrap().tool_uses_deleted,
            0
        );
    }
    assert_eq!(count(&conn), 1);
}
