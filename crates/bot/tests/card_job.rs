//! `card_job` (ROADMAP §5.3, docs/card-job.md): the outcome of a watched turn, the kill on a
//! timeout, the loop switch table and its migration from the two old homes. Binding and the
//! starter thread run through `kanban_host.rs` / `work_host.rs` / `daily_work.rs`.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use bot::card_job::{LoopSwitch, TurnOutcome, await_turn};
use tokio::sync::oneshot;

fn counter() -> (Arc<AtomicUsize>, Box<dyn FnOnce() + Send>) {
    let kills = Arc::new(AtomicUsize::new(0));
    let seen = kills.clone();
    (
        kills,
        Box::new(move || {
            seen.fetch_add(1, Ordering::SeqCst);
        }),
    )
}

#[tokio::test]
async fn await_turn_returns_the_reply_of_a_finished_job_and_kills_nothing() {
    let (kills, kill) = counter();
    let (tx, rx) = oneshot::channel();
    tx.send((false, "done: card 42".to_owned())).unwrap();
    let outcome = await_turn(rx, Duration::from_secs(60), kill).await;
    assert_eq!(outcome, TurnOutcome::Done("done: card 42".to_owned()));
    assert_eq!(kills.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn await_turn_reads_an_error_job_as_failed_with_its_text() {
    let (kills, kill) = counter();
    let (tx, rx) = oneshot::channel();
    tx.send((true, "❌ backend crashed".to_owned())).unwrap();
    let outcome = await_turn(rx, Duration::from_secs(60), kill).await;
    assert_eq!(
        outcome,
        TurnOutcome::Failed("❌ backend crashed".to_owned())
    );
    assert_eq!(kills.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn await_turn_reads_a_dropped_sender_as_dropped() {
    let (kills, kill) = counter();
    let (tx, rx) = oneshot::channel::<(bool, String)>();
    drop(tx);
    assert_eq!(
        await_turn(rx, Duration::from_secs(60), kill).await,
        TurnOutcome::Dropped
    );
    assert_eq!(kills.load(Ordering::SeqCst), 0);
}

#[tokio::test(start_paused = true)]
async fn await_turn_past_the_limit_kills_the_job_once() {
    let (kills, kill) = counter();
    let (_tx, rx) = oneshot::channel::<(bool, String)>();
    assert_eq!(
        await_turn(rx, Duration::from_secs(120), kill).await,
        TurnOutcome::TimedOut
    );
    assert_eq!(kills.load(Ordering::SeqCst), 1, "kill ran exactly once");
}

#[tokio::test(start_paused = true)]
async fn await_turn_survives_a_kill_that_panics() {
    let (_tx, rx) = oneshot::channel::<(bool, String)>();
    let kill: Box<dyn FnOnce() + Send> = Box::new(|| panic!("tree kill blew up"));
    assert_eq!(
        await_turn(rx, Duration::from_secs(1), kill).await,
        TurnOutcome::TimedOut
    );
}

#[test]
fn bind_marks_the_thread_as_a_card_thread() {
    let tmp = tempfile::tempdir().unwrap();
    let db = common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let sessions = bot::session::SessionStore::new(tmp.path(), "claude", db);
    assert!(!sessions.is_card(7));
    let pin = bot::card_job::ThreadPin {
        backend: "claude",
        repo: "C:/repos/shop",
        ..Default::default()
    };
    bot::card_job::bind(&sessions, 7, &pin);
    assert!(sessions.is_card(7));
    assert!(!sessions.is_card(8));
}

#[test]
fn loop_switches_are_one_row_per_loop() {
    let dir = crate::scratch::Scratch::new();
    let conn = common::store::open(&dir.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    assert_eq!(LoopSwitch::WORK.get(&conn).unwrap(), None);
    assert_eq!(LoopSwitch::KANBAN.get(&conn).unwrap(), None);
    LoopSwitch::WORK.set(&conn, false).unwrap();
    LoopSwitch::KANBAN.set(&conn, true).unwrap();
    LoopSwitch::WORK.set(&conn, true).unwrap();
    assert_eq!(LoopSwitch::WORK.get(&conn).unwrap(), Some(true));
    assert_eq!(LoopSwitch::KANBAN.get(&conn).unwrap(), Some(true));
    let rows: i64 = conn
        .query_row("SELECT COUNT(*) FROM loop_switch", [], |r| r.get(0))
        .unwrap();
    assert_eq!(rows, 2);
}

/// A db at the step before the switch table keeps both owner choices: `!work off` and
/// `!kanban off` stored in the old rows read back off after the migration.
#[test]
fn the_migration_carries_both_old_switches_over() {
    let dir = crate::scratch::Scratch::new();
    let db = dir.path().join("bot.db");
    let all = bot::MIGRATIONS.steps;
    let step = all
        .iter()
        .position(|s| s.contains("CREATE TABLE loop_switch"))
        .expect("the loop switch step");
    let before = common::store::Migrations {
        crate_name: "bot",
        steps: &all[..step],
    };
    let conn = common::store::open(&db, &[before]).unwrap();
    conn.execute_batch(
        "INSERT INTO work_state (id, poll_enabled) VALUES (1, 0);
         INSERT INTO kanban_state (key, value) VALUES ('loop_enabled', '0'),
                                                      ('fs_last_path', 'C:/x');",
    )
    .unwrap();
    drop(conn);
    let conn = common::store::open(&db, &[bot::MIGRATIONS]).unwrap();
    assert_eq!(LoopSwitch::WORK.get(&conn).unwrap(), Some(false));
    assert_eq!(LoopSwitch::KANBAN.get(&conn).unwrap(), Some(false));
    let store = bot::kanban::Kanban::new(conn);
    assert!(!store.loop_enabled(), "kanban stays off after the upgrade");
    assert_eq!(
        store.state_get("fs_last_path").unwrap().as_deref(),
        Some("C:/x"),
        "other kanban_state keys stay"
    );
}

/// No old rows: no switch row either, so `!work` falls back to `AZDO_AUTOSTART` and kanban
/// reads on, exactly as before.
#[test]
fn the_migration_of_a_db_that_never_switched_adds_no_row() {
    let dir = crate::scratch::Scratch::new();
    let conn = common::store::open(&dir.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let rows: i64 = conn
        .query_row("SELECT COUNT(*) FROM loop_switch", [], |r| r.get(0))
        .unwrap();
    assert_eq!(rows, 0);
    assert!(bot::kanban::Kanban::new(conn).loop_enabled());
}
