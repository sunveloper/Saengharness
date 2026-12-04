//! `!lead` was deleted (owner 2026-12-04) but history is never deleted: its migration steps stay
//! byte for byte, the `lead`, `lead_model` and `leases` tables stay in an existing DB as inert
//! tables that nothing reads, and a DB at the previous schema version still migrates.

use tempfile::TempDir;

fn tables(conn: &rusqlite::Connection) -> Vec<String> {
    let mut stmt = conn
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name")
        .expect("prepare");
    stmt.query_map([], |r| r.get::<_, String>(0))
        .expect("query")
        .map(|v| v.expect("row"))
        .collect()
}

#[test]
fn the_inert_lead_and_lease_tables_stay_in_a_fresh_store() {
    let dir = TempDir::new().expect("tempdir");
    let conn = common::store::open(&dir.path().join("bot.db"), &[bot::MIGRATIONS]).expect("db");
    let names = tables(&conn);
    for table in ["lead", "lead_model", "leases"] {
        assert!(
            names.iter().any(|n| n == table),
            "{table} missing: {names:?}"
        );
    }
}

#[test]
fn a_db_at_the_previous_schema_version_still_migrates_and_keeps_its_lead_rows() {
    let dir = TempDir::new().expect("tempdir");
    let db = dir.path().join("bot.db");
    let all = bot::MIGRATIONS.steps;
    // The step that adds the lead phase columns is found by its SQL, not by an index.
    let step = all
        .iter()
        .position(|s| s.contains("ALTER TABLE lead ADD COLUMN goldfish TEXT"))
        .expect("the lead phase step");
    let before = common::store::Migrations {
        crate_name: "bot",
        steps: &all[..step],
    };
    let conn = common::store::open(&db, &[before]).expect("open at the previous version");
    conn.execute_batch(
        "INSERT INTO lead (channel_id, enabled, primary_backend, fallback, fallback2, max_rounds,
           strategy) VALUES (7, 1, 'anvil', NULL, NULL, 0, 'escalate');",
    )
    .expect("old lead row");
    drop(conn);
    let conn = common::store::open(&db, &[bot::MIGRATIONS]).expect("migrate");
    let (mode, phase): (String, String) = conn
        .query_row(
            "SELECT mode, phase FROM lead WHERE channel_id = 7",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .expect("the old row survives with the new columns");
    assert_eq!((mode.as_str(), phase.as_str()), ("full", "design"));
    assert!(tables(&conn).iter().any(|n| n == "leases"));
}
