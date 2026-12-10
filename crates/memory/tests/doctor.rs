use common::store::open;
use memory::doctor::{Status, repair_fts, report, trigger_sql};
use memory::search::{SearchOptions, search_observations};
use memory::store::{NewObservation, NewToolUse, insert_observation, insert_tool_use};
use rusqlite::Connection;

fn db() -> (tempfile::TempDir, Connection) {
    let dir = tempfile::tempdir().unwrap();
    let mut conn = open(&dir.path().join("memory.db"), &[memory::MIGRATIONS]).unwrap();
    memory::search::ensure_segmenter_version(&mut conn).unwrap();
    (dir, conn)
}

fn obs(conn: &mut Connection, project: &str, title: &str) -> i64 {
    insert_observation(
        conn,
        &NewObservation {
            memory_session_id: format!("m-{project}"),
            project: project.into(),
            obs_type: "discovery".into(),
            title: title.into(),
            narrative: Some("narrative".into()),
            created_at_epoch: Some(1_700_000_000_000),
            ..Default::default()
        },
    )
    .unwrap()
    .unwrap()
}

fn tool(conn: &mut Connection, id: &str, name: &str, project: &str) {
    insert_tool_use(
        conn,
        &NewToolUse {
            tool_use_id: id.into(),
            content_session_id: "c".into(),
            memory_session_id: "m".into(),
            project: project.into(),
            tool_name: name.into(),
            created_at_epoch: Some(1_700_000_000_000),
            ..Default::default()
        },
    )
    .unwrap();
}

fn found(conn: &Connection, q: &str) -> usize {
    search_observations(conn, q, &SearchOptions::default())
        .unwrap()
        .len()
}

fn fts_docs(conn: &Connection, table: &str) -> i64 {
    conn.query_row(&format!("SELECT COUNT(*) FROM {table}_docsize"), [], |r| {
        r.get(0)
    })
    .unwrap()
}

#[test]
fn report_counts_size_tools_and_integrity() {
    let (_d, mut conn) = db();
    obs(&mut conn, "p", "alpha");
    obs(&mut conn, "q", "beta");
    tool(&mut conn, "t1", "Edit", "p");
    tool(&mut conn, "t2", "Edit", "p");
    tool(&mut conn, "t3", "Read", "q");
    let all = report(&conn, None).unwrap();
    assert_eq!((all.observations, all.tool_uses), (2, 3));
    assert_eq!(all.first_row_epoch, Some(1_700_000_000_000));
    assert!(all.db_bytes > 0);
    assert_eq!(all.tools[0], ("Edit".to_owned(), 2));
    assert!(all.fts.iter().all(|(_, e)| e.is_none()), "{:?}", all.fts);
    assert!(
        all.checks.iter().all(|c| c.status == Status::Ok),
        "{:?}",
        all.checks
    );
    assert!(all.segmenter.is_some());
    let one = report(&conn, Some("p")).unwrap();
    assert_eq!((one.observations, one.tool_uses), (1, 2));
}

#[test]
fn report_finds_orphans_and_merged_duplicates() {
    let (_d, mut conn) = db();
    let id = obs(&mut conn, "p", "alpha");
    conn.execute(
        "UPDATE observations SET occurrence_count = 4 WHERE id = ?1",
        [id],
    )
    .unwrap();
    conn.execute("PRAGMA foreign_keys = OFF", []).unwrap();
    conn.execute(
        "INSERT INTO obs_files (observation_id, kind, path) VALUES (999, 'read', 'a.rs')",
        [],
    )
    .unwrap();
    tool(&mut conn, "t1", "Edit", "p");
    conn.execute("UPDATE tool_uses SET observation_id = 998", [])
        .unwrap();
    let r = report(&conn, None).unwrap();
    assert_eq!((r.orphan_obs_files, r.orphan_tool_uses), (1, 1));
    assert_eq!(r.merged_duplicates, 3);
    let orphans = r.checks.iter().find(|c| c.name == "orphans").unwrap();
    assert_eq!(orphans.status, Status::Warn);
}

#[test]
fn report_outcome_rate_comes_from_obs_outcomes() {
    let (_d, conn) = db();
    let today = chrono::Utc::now().format("%Y-%m-%d").to_string();
    for (day, outcome, n) in [
        (today.as_str(), "valid", 3),
        (today.as_str(), "missing", 1),
        ("2000-01-01", "invalid", 50),
    ] {
        conn.execute(
            "INSERT INTO obs_outcomes (day, backend, model, outcome, count) VALUES (?1, 'claude', 'm1', ?2, ?3)",
            rusqlite::params![day, outcome, n],
        )
        .unwrap();
    }
    let r = report(&conn, None).unwrap();
    assert_eq!(r.outcomes.len(), 1);
    let o = &r.outcomes[0];
    assert_eq!(
        (o.valid, o.missing, o.invalid),
        (3, 1, 0),
        "old day excluded"
    );
}

#[test]
fn integrity_check_failure_is_a_failed_check() {
    let (_d, conn) = db();
    // Corrupt the FTS index: delete a row's index entries behind the content table's back.
    let mut conn = conn;
    obs(&mut conn, "p", "alpha");
    conn.execute(
        "INSERT INTO observations_fts_word (rowid, seg) VALUES (4242, 'ghost')",
        [],
    )
    .unwrap();
    let r = report(&conn, None).unwrap();
    assert!(r.fts.iter().any(|(_, e)| e.is_some()), "{:?}", r.fts);
    let c = r.checks.iter().find(|c| c.name == "fts_integrity").unwrap();
    assert_eq!(c.status, Status::Fail);
}

#[test]
fn no_gap_repairs_nothing() {
    let (_d, mut conn) = db();
    obs(&mut conn, "p", "alpha");
    assert!(repair_fts(&mut conn).unwrap().is_empty());
    assert!(report(&conn, None).unwrap().last_repair.is_none());
}

#[test]
fn dropped_trigger_is_recreated_and_search_works() {
    let (_d, mut conn) = db();
    obs(&mut conn, "p", "alpha");
    conn.execute("DROP TRIGGER observations_ai", []).unwrap();
    // Written while the trigger is gone: the FTS tables miss this row.
    obs(&mut conn, "p", "zebrafinch");
    assert_eq!(fts_docs(&conn, "observations_fts"), 1);
    let repairs = repair_fts(&mut conn).unwrap();
    assert_eq!(repairs.len(), 3);
    assert!(repairs.iter().all(|r| r.reason == "missing_trigger"));
    let n: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'trigger' AND name = 'observations_ai'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(n, 1);
    assert_eq!(found(&conn, "zebrafinch"), 1);
    obs(&mut conn, "p", "gadwall");
    assert_eq!(
        found(&conn, "gadwall"),
        1,
        "recreated trigger indexes new rows"
    );
    let last = report(&conn, None).unwrap().last_repair.unwrap();
    assert_eq!(last.reason, "missing_trigger");
    assert!(last.table.starts_with("observations_fts"));
    assert!(repair_fts(&mut conn).unwrap().is_empty());
}

#[test]
fn emptied_fts_is_rebuilt() {
    let (_d, mut conn) = db();
    obs(&mut conn, "p", "zebrafinch");
    conn.execute(
        "INSERT INTO observations_fts(observations_fts) VALUES('delete-all')",
        [],
    )
    .unwrap();
    assert_eq!(fts_docs(&conn, "observations_fts"), 0);
    let repairs = repair_fts(&mut conn).unwrap();
    assert_eq!(repairs.len(), 1);
    assert_eq!(
        (repairs[0].table.as_str(), repairs[0].reason),
        ("observations_fts", "count_mismatch")
    );
    assert_eq!(fts_docs(&conn, "observations_fts"), 1);
    assert_eq!(found(&conn, "zebrafinch"), 1);
}

#[test]
fn trigger_sql_matches_schema_text() {
    for name in [
        "observations_ai",
        "observations_ad",
        "observations_au",
        "summaries_ai",
        "summaries_ad",
        "summaries_au",
    ] {
        let sql = trigger_sql(name).unwrap();
        assert!(sql.starts_with(&format!("CREATE TRIGGER {name} ")), "{sql}");
        assert!(sql.ends_with("END;"));
        assert!(memory::store::SCHEMA.contains(sql));
    }
}
