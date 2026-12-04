//! `memory::experience::consolidate` (the archive is the `experience_archive` table,
//! the rewrite one transaction).

use common::store::{self, Migrations};
use memory::experience::consolidate::{ConsolidateConfig, Steps, consolidate, decay_strength};
use memory::experience::{Limits, SCHEMA, Turn, load_experience, record_experience};
use rusqlite::Connection;
use tempfile::TempDir;

const DAY: f64 = 86_400.0;
const NOW: f64 = 1_800_000_000.0;

const TEST_MIGRATIONS: Migrations = Migrations {
    crate_name: "experience_test",
    steps: &[SCHEMA],
};

fn db() -> (TempDir, Connection) {
    let dir = TempDir::new().expect("tempdir");
    let conn = store::open(&dir.path().join("t.db"), &[TEST_MIGRATIONS]).expect("open");
    (dir, conn)
}

/// One turn `days_ago` before NOW.
fn seed(conn: &mut Connection, days_ago: f64, job_id: &str, prompt: &str, repo: Option<&str>) {
    let t = Turn {
        job_id: job_id.to_owned(),
        channel: 111,
        backend: "claude".to_owned(),
        prompt: prompt.to_owned(),
        result: "done ok".to_owned(),
        status: "done".to_owned(),
        repo: repo.map(str::to_owned),
        ..Turn::default()
    };
    record_experience(conn, &t, NOW - days_ago * DAY, &Limits::default()).unwrap();
}

fn cfg(steps: &str) -> ConsolidateConfig {
    ConsolidateConfig {
        steps: Steps::parse(steps),
        ..ConsolidateConfig::default()
    }
}

fn ids(conn: &Connection) -> Vec<String> {
    load_experience(conn)
        .unwrap()
        .into_iter()
        .map(|r| r.job_id)
        .collect()
}

fn archived(conn: &Connection) -> Vec<(String, String)> {
    let mut stmt = conn
        .prepare("SELECT job_id, reason FROM experience_archive ORDER BY archive_id")
        .unwrap();
    stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

// ── the formula ──

#[test]
fn strength_falls_with_age() {
    let h = 30.0;
    let (fresh, old, older) = (
        decay_strength(0.0, "done", None, h),
        decay_strength(30.0, "done", None, h),
        decay_strength(365.0, "done", None, h),
    );
    assert!(fresh > old && old > older);
}

#[test]
fn halflife_is_what_it_says() {
    let half = decay_strength(30.0, "done", None, 30.0);
    let full = decay_strength(0.0, "done", None, 30.0);
    assert!((half - full / 2.0).abs() < 1e-6);
}

#[test]
fn confidence_sets_the_starting_height() {
    let verified = decay_strength(10.0, "done", Some(0.95), 30.0);
    let unchecked = decay_strength(10.0, "done", Some(0.6), 30.0);
    let red = decay_strength(10.0, "done", Some(0.2), 30.0);
    assert!(verified > unchecked && unchecked > red);
}

#[test]
fn an_errored_turn_starts_lower_than_a_finished_one() {
    assert!(decay_strength(1.0, "error", None, 30.0) < decay_strength(1.0, "done", None, 30.0));
}

#[test]
fn negative_age_is_clamped() {
    assert_eq!(
        decay_strength(-5.0, "done", None, 30.0),
        decay_strength(0.0, "done", None, 30.0)
    );
}

#[test]
fn halflife_floor_is_half_a_day() {
    assert_eq!(
        decay_strength(1.0, "done", None, 0.0),
        decay_strength(1.0, "done", None, 0.5)
    );
}

#[test]
fn strength_is_rounded_to_six_places() {
    assert_eq!(decay_strength(1.0, "done", None, 3.0), 0.476_22);
}

// ── pruning ──

#[test]
fn old_weak_records_are_pruned() {
    let (_d, mut conn) = db();
    seed(&mut conn, 400.0, "ancient", "forgotten", None);
    seed(&mut conn, 1.0, "fresh", "today", None);
    let report = consolidate(&mut conn, NOW, &cfg("prune"));
    assert_eq!(report.pruned, 1);
    assert!(!report.aborted);
    assert_eq!(ids(&conn), ["fresh"]);
}

#[test]
fn recent_records_are_never_pruned() {
    let (_d, mut conn) = db();
    seed(&mut conn, 1.0, "fresh", "today", None);
    let c = ConsolidateConfig {
        prune_floor: 1.0, // prune everything eligible
        ..cfg("prune")
    };
    let report = consolidate(&mut conn, NOW, &c);
    assert_eq!(report.pruned, 0);
    assert_eq!(ids(&conn), ["fresh"]);
}

// ── the write-ahead archive ──

#[test]
fn pruned_records_land_in_the_archive_first() {
    let (_d, mut conn) = db();
    seed(&mut conn, 400.0, "ancient", "forgotten", None);
    consolidate(&mut conn, NOW, &cfg("prune"));
    assert_eq!(
        archived(&conn),
        [("ancient".to_owned(), "prune".to_owned())]
    );
}

#[test]
fn a_failed_archive_write_aborts_and_deletes_nothing() {
    let (_d, mut conn) = db();
    seed(&mut conn, 400.0, "ancient", "x", None);
    seed(&mut conn, 1.0, "fresh", "y", None);
    conn.execute_batch("DROP TABLE experience_archive").unwrap();
    let report = consolidate(&mut conn, NOW, &cfg("prune"));
    assert!(report.aborted);
    assert_eq!(report.pruned, 0);
    assert_eq!(ids(&conn), ["ancient", "fresh"]); // nothing was lost
}

#[test]
fn a_failed_rewrite_aborts_too() {
    let (_d, mut conn) = db();
    seed(&mut conn, 400.0, "ancient", "x", None);
    seed(&mut conn, 1.0, "fresh", "y", None);
    conn.execute_batch(
        "CREATE TRIGGER no_delete BEFORE DELETE ON experience BEGIN SELECT RAISE(ABORT, 'no'); END;",
    )
    .unwrap();
    let report = consolidate(&mut conn, NOW, &cfg("prune"));
    assert!(report.aborted);
    assert_eq!(report.pruned, 0);
    assert_eq!(ids(&conn), ["ancient", "fresh"]);
    assert!(archived(&conn).is_empty()); // the archive rolled back with it
}

// ── merging ──

#[test]
fn repeats_of_one_task_collapse_into_the_newest() {
    let (_d, mut conn) = db();
    seed(&mut conn, 100.0, "a", "rebuild the parser", None);
    seed(&mut conn, 90.0, "b", "Rebuild   the parser", None);
    seed(&mut conn, 80.0, "c", "rebuild the parser", None);
    let report = consolidate(&mut conn, NOW, &cfg("merge"));
    assert_eq!(report.merged, 2);
    let kept = load_experience(&conn).unwrap();
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].job_id, "c");
    assert_eq!(kept[0].repeat_count, 3);
    assert_eq!(archived(&conn).len(), 2);
    assert!(archived(&conn).iter().all(|(_, reason)| reason == "merge"));
}

#[test]
fn repeat_count_accumulates_across_passes() {
    let (_d, mut conn) = db();
    seed(&mut conn, 100.0, "a", "same", None);
    seed(&mut conn, 90.0, "b", "same", None);
    consolidate(&mut conn, NOW, &cfg("merge"));
    seed(&mut conn, 50.0, "c", "same", None);
    consolidate(&mut conn, NOW, &cfg("merge"));
    let kept = load_experience(&conn).unwrap();
    assert_eq!((kept.len(), kept[0].repeat_count), (1, 3));
}

#[test]
fn different_tasks_are_not_merged() {
    let (_d, mut conn) = db();
    seed(&mut conn, 100.0, "a", "task one", None);
    seed(&mut conn, 90.0, "b", "task two", None);
    consolidate(&mut conn, NOW, &cfg("merge"));
    assert_eq!(ids(&conn).len(), 2);
}

#[test]
fn the_same_prompt_on_another_repo_is_another_task() {
    let (_d, mut conn) = db();
    seed(
        &mut conn,
        100.0,
        "a",
        "run the migration",
        Some(r"C:\src\one"),
    );
    seed(
        &mut conn,
        90.0,
        "b",
        "run the migration",
        Some(r"C:\src\two"),
    );
    consolidate(&mut conn, NOW, &cfg("merge"));
    assert_eq!(ids(&conn).len(), 2);
}

#[test]
fn empty_prompts_are_never_merged() {
    let (_d, mut conn) = db();
    seed(&mut conn, 100.0, "a", "  ", None);
    seed(&mut conn, 90.0, "b", "", None);
    consolidate(&mut conn, NOW, &cfg("merge"));
    assert_eq!(ids(&conn).len(), 2);
}

#[test]
fn recent_repeats_are_left_alone() {
    let (_d, mut conn) = db();
    seed(&mut conn, 1.0, "a", "same question", None);
    seed(&mut conn, 0.0, "b", "same question", None);
    consolidate(&mut conn, NOW, &cfg("merge"));
    assert_eq!(ids(&conn).len(), 2);
}

// ── strengthen + step switches ──

#[test]
fn strengthen_writes_the_strength_onto_survivors() {
    let (_d, mut conn) = db();
    seed(&mut conn, 30.0, "a", "x", None);
    let report = consolidate(&mut conn, NOW, &cfg("strengthen"));
    assert_eq!(report.strengthened, 1);
    let r = &load_experience(&conn).unwrap()[0];
    assert_eq!(r.strength, Some(0.3)); // 0.6 halved once (30-day halflife)
}

#[test]
fn steps_can_be_switched_off() {
    let (_d, mut conn) = db();
    seed(&mut conn, 400.0, "ancient", "x", None);
    seed(&mut conn, 300.0, "also-ancient", "x", None);
    let report = consolidate(&mut conn, NOW, &cfg("strengthen"));
    assert_eq!((report.pruned, report.merged), (0, 0));
    assert_eq!(ids(&conn).len(), 2);
}

#[test]
fn steps_parse_trims_and_lowercases() {
    let s = Steps::parse(" Merge , PRUNE,,");
    assert!(s.merge && s.prune && !s.strengthen);
    let s = Steps::parse("");
    assert!(!s.merge && !s.prune && !s.strengthen);
}

#[test]
fn consolidation_defaults_are_the_documented_ones() {
    let c = ConsolidateConfig::default();
    assert!(c.steps.merge && c.steps.prune && c.steps.strengthen);
    assert_eq!(
        (c.min_age_days, c.halflife_days, c.prune_floor, c.interval_s),
        (7, 30, 0.05, 21_600)
    );
}

#[test]
fn an_empty_store_is_a_no_op() {
    let (_d, mut conn) = db();
    let report = consolidate(&mut conn, NOW, &ConsolidateConfig::default());
    assert_eq!((report.scanned, report.pruned), (0, 0));
}

#[test]
fn merge_then_prune_in_one_pass() {
    let (_d, mut conn) = db();
    seed(&mut conn, 400.0, "a", "same", None);
    seed(&mut conn, 390.0, "b", "same", None);
    seed(&mut conn, 2.0, "c", "other", None);
    let report = consolidate(&mut conn, NOW, &ConsolidateConfig::default());
    assert_eq!((report.scanned, report.merged, report.pruned), (3, 1, 1));
    assert_eq!(report.strengthened, 1);
    assert_eq!(ids(&conn), ["c"]);
    assert_eq!(archived(&conn).len(), 2);
}
