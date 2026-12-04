//! Stale-gate reminder (M6.2, docs/gate.md): a gate parked past `SAENGHARNESS_GATE_REMIND_HOURS`
//! gets exactly one main-channel ping; `reminded_at` lives in bot.db so a restart cannot re-ping.
//! Every case passes an explicit `now`. Plus
//! the `loop_runs` due-time table the remind loop waits on.

use std::path::Path;

use bot::gate::{self, GateStore};
use bot::loop_runs::LoopRuns;
use tempfile::TempDir;

const KEY: &str = "github.com/sunveloper/example";
const HOUR: i64 = 3600;
const HOURS: i64 = 24;

fn db(dir: &Path) -> rusqlite::Connection {
    common::store::open(&dir.join("bot.db"), &[bot::MIGRATIONS]).expect("open bot.db")
}

fn store() -> (TempDir, GateStore) {
    let tmp = tempfile::tempdir().unwrap();
    let store = GateStore::new(db(tmp.path()));
    (tmp, store)
}

fn ids(gates: &[gate::Gate]) -> Vec<&str> {
    gates.iter().map(|g| g.id.as_str()).collect()
}

#[test]
fn due_after_threshold() {
    let (_tmp, store) = store();
    let gate = store
        .open(KEY, 123, "เลือกทางไหน?", &["A".into(), "B".into()], "", "")
        .unwrap();
    let due = store.due_reminders(HOURS, gate.created_at + 25 * HOUR);
    assert_eq!(ids(&due), [gate.id.as_str()]);
}

#[test]
fn due_exactly_at_threshold() {
    let (_tmp, store) = store();
    let gate = store.open(KEY, 123, "q?", &[], "", "").unwrap();
    let due = store.due_reminders(HOURS, gate.created_at + 24 * HOUR);
    assert_eq!(ids(&due), [gate.id.as_str()]);
}

#[test]
fn not_due_when_fresh() {
    let (_tmp, store) = store();
    let gate = store.open(KEY, 123, "q?", &[], "", "").unwrap();
    assert!(
        store
            .due_reminders(HOURS, gate.created_at + HOUR)
            .is_empty()
    );
}

#[test]
fn reminded_once_and_persisted() {
    let tmp = tempfile::tempdir().unwrap();
    let store = GateStore::new(db(tmp.path()));
    let gate = store.open(KEY, 123, "q?", &[], "", "").unwrap();
    let now = gate.created_at + 25 * HOUR;
    assert_eq!(ids(&store.due_reminders(HOURS, now)), [gate.id.as_str()]);
    assert!(store.mark_reminded(KEY, &gate.id, now));
    assert!(store.due_reminders(HOURS, now).is_empty());
    drop(store);
    // A restart: the one-ping guard is in the file.
    let store = GateStore::new(db(tmp.path()));
    assert!(store.due_reminders(HOURS, now).is_empty());
    assert_eq!(store.all(KEY)[0].reminded_at, Some(now));
}

#[test]
fn mark_unknown_gate_is_false() {
    let (_tmp, store) = store();
    assert!(!store.mark_reminded(KEY, "g999", 0));
}

#[test]
fn mark_resolved_gate_is_false() {
    let (_tmp, store) = store();
    let gate = store.open(KEY, 123, "q?", &[], "", "").unwrap();
    store.resolve(KEY, &gate.id, "A").unwrap();
    assert!(!store.mark_reminded(KEY, &gate.id, gate.created_at));
}

#[test]
fn resolved_gate_not_reminded() {
    let (_tmp, store) = store();
    let gate = store.open(KEY, 123, "q?", &[], "", "").unwrap();
    store.resolve(KEY, &gate.id, "A").unwrap();
    assert!(
        store
            .due_reminders(HOURS, gate.created_at + 48 * HOUR)
            .is_empty()
    );
}

#[test]
fn superseded_gate_not_reminded() {
    let (_tmp, store) = store();
    let first = store.open(KEY, 123, "q1?", &[], "", "").unwrap();
    store.open(KEY, 123, "q2?", &[], "", "").unwrap();
    let due = store.due_reminders(HOURS, first.created_at + 48 * HOUR);
    assert_eq!(ids(&due), ["g2"]);
}

#[test]
fn disabled_when_zero_hours() {
    let (_tmp, store) = store();
    let gate = store.open(KEY, 123, "q?", &[], "", "").unwrap();
    assert!(
        store
            .due_reminders(0, gate.created_at + 1000 * HOUR)
            .is_empty()
    );
}

#[test]
fn multi_repo() {
    let (_tmp, store) = store();
    let other = "github.com/sunveloper/other-repo";
    let a = store.open(KEY, 123, "q1?", &[], "", "").unwrap();
    let b = store.open(other, 456, "q2?", &[], "", "").unwrap();
    let now = a.created_at.max(b.created_at) + 25 * HOUR;
    let mut keys: Vec<String> = store
        .due_reminders(HOURS, now)
        .into_iter()
        .map(|g| g.repo_key)
        .collect();
    keys.sort();
    assert_eq!(keys, [KEY, other]);
}

/// The owner rule is split, never cut (no 120-char cut of the question), so
/// the full question stays (the loop sends the text through `chunk_text`).
#[test]
fn remind_text_combined_and_full() {
    let (_tmp, store) = store();
    store.open(KEY, 123, "q1?", &[], "", "").unwrap();
    let long_q = "ยาว".repeat(200);
    let b = store.open(KEY, 456, &long_q, &[], "", "").unwrap();
    let now = b.created_at + 30 * HOUR;
    let text = gate::remind_text(&store.due_reminders(HOURS, now), now).expect("text");
    assert!(text.contains("🔔 gate g1 (github.com/sunveloper/example) ค้างมา 30 ชม. — q1?"));
    assert!(text.contains("g2") && text.contains(&long_q), "{text}");
    assert_eq!(text.lines().count(), 2);
    assert_eq!(gate::remind_text(&[], now), None);
}

#[test]
fn remind_text_age_is_at_least_one_hour() {
    let (_tmp, store) = store();
    let gate = store.open(KEY, 123, "q?", &[], "", "").unwrap();
    let text = gate::remind_text(std::slice::from_ref(&gate), gate.created_at).unwrap();
    assert!(text.contains("ค้างมา 1 ชม."), "{text}");
}

// ---- loop_runs ----

#[test]
fn a_loop_never_run_is_due_now_then_waits_its_interval() {
    let tmp = tempfile::tempdir().unwrap();
    let runs = LoopRuns::new(db(tmp.path()));
    assert_eq!(runs.wait_s("gate_remind", 1800, 10_000), 0);
    runs.mark("gate_remind", 10_000);
    assert_eq!(runs.wait_s("gate_remind", 1800, 10_000), 1800);
    assert_eq!(runs.wait_s("gate_remind", 1800, 10_600), 1200);
    assert_eq!(runs.wait_s("gate_remind", 1800, 20_000), 0);
    // Another loop has its own row.
    assert_eq!(runs.wait_s("health", 21_600, 10_000), 0);
    drop(runs);
    // A restart keeps the due time.
    let runs = LoopRuns::new(db(tmp.path()));
    assert_eq!(runs.wait_s("gate_remind", 1800, 10_900), 900);
}

#[test]
fn a_clock_moved_back_waits_at_most_one_interval() {
    let tmp = tempfile::tempdir().unwrap();
    let runs = LoopRuns::new(db(tmp.path()));
    runs.mark("gate_remind", 50_000);
    assert_eq!(runs.wait_s("gate_remind", 1800, 10_000), 1800);
}
