//! Every module's `SCHEMA` applies together on one database, in `memory::MIGRATIONS` order.

#[test]
fn all_memory_migrations_apply_on_one_database() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("saengharness.db");
    let mut conn = common::store::open(&path, &[memory::MIGRATIONS]).unwrap();
    memory::search::ensure_segmenter_version(&mut conn).unwrap();
    for table in [
        "experience",
        "registry_repos",
        "user_memory",
        "memory_pending",
        "observations",
    ] {
        let n: i64 = conn
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
                [table],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 1, "missing table {table}");
    }
    let queue: i64 = conn
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE name = 'memory_queue'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(queue, 0, "memory_queue must be dropped by the last step");
    drop(conn);
    // Reopen: no step runs twice.
    common::store::open(&path, &[memory::MIGRATIONS]).unwrap();
}

#[test]
fn dedup_columns_exist_after_migrate() {
    let dir = tempfile::tempdir().unwrap();
    let conn =
        common::store::open(&dir.path().join("saengharness.db"), &[memory::MIGRATIONS]).unwrap();
    let cols: Vec<String> = conn
        .prepare("SELECT name FROM pragma_table_info('observations')")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    for c in ["title_key", "occurrence_count", "reinforced_at"] {
        assert!(cols.iter().any(|x| x == c), "missing {c}: {cols:?}");
    }
}

#[test]
fn obs_outcomes_exists_after_migrate() {
    let dir = tempfile::tempdir().unwrap();
    let conn =
        common::store::open(&dir.path().join("saengharness.db"), &[memory::MIGRATIONS]).unwrap();
    let n: i64 = conn
        .query_row(
            "SELECT count(*) FROM pragma_table_info('obs_outcomes') WHERE name IN ('day','backend','model','outcome','count')",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(n, 5);
}

/// Owner 2026-11-02: an observation delete's `ON DELETE SET NULL` check on `tool_uses` must use
/// an index (`!clear` held bot.db 75 s scanning `tool_uses` once per deleted observation).
#[test]
fn the_tool_uses_observation_lookup_uses_an_index() {
    let dir = tempfile::tempdir().unwrap();
    let conn =
        common::store::open(&dir.path().join("saengharness.db"), &[memory::MIGRATIONS]).unwrap();
    let plan: Vec<String> = conn
        .prepare("EXPLAIN QUERY PLAN SELECT 1 FROM tool_uses WHERE observation_id = ?1")
        .unwrap()
        .query_map([1], |r| r.get::<_, String>(3))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert!(
        plan.iter()
            .any(|p| p.contains("USING") && p.contains("tool_uses_observation")),
        "{plan:?}"
    );
}
