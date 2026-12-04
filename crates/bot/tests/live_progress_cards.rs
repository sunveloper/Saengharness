//! The live-card registry survives a
//! restart and the boot sweep deletes stale ⏳ cards with one note each.

use crate::fake;

use std::sync::Arc;
use std::time::Duration;

use bot::live_progress::{LiveProgress, SCHEMA, Settings};
use fake::*;
use rusqlite::Connection;

fn store(path: &std::path::Path) -> Connection {
    let conn = Connection::open(path).unwrap();
    conn.execute_batch(SCHEMA).unwrap();
    conn
}

fn memory(fake: &Arc<Fake>) -> Arc<LiveProgress> {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(SCHEMA).unwrap();
    LiveProgress::new(conn, Settings::default(), new_queue(fake))
}

#[tokio::test(start_paused = true)]
async fn register_and_forget_round_trip() {
    let fake = Fake::new();
    let live = memory(&fake);
    live.register_card("j1", msg(500));
    assert_eq!(live.cards(), [("j1".to_owned(), msg(500))]);
    live.forget("j1");
    assert!(live.cards().is_empty());
    // forget closes the card: a late tick can no longer repaint it.
    live.queue().queue_edit(msg(500), text("late tick"));
    assert!(live.queue().drain(Some(Duration::from_secs(5))).await);
    assert!(fake.lock().edits.is_empty());
}

#[tokio::test(start_paused = true)]
async fn registry_survives_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bot.db");
    let fake = Fake::new();
    let first = LiveProgress::new(store(&path), Settings::default(), new_queue(&fake));
    first.register_card("j9", msg(900));
    drop(first);
    let second = LiveProgress::new(store(&path), Settings::default(), new_queue(&fake));
    assert_eq!(second.cards(), [("j9".to_owned(), msg(900))]);
}

#[tokio::test(start_paused = true)]
async fn sweep_deletes_stale_card_and_posts_note() {
    let fake = Fake::new();
    let live = memory(&fake);
    live.register_card("abc123", msg(500));
    assert_eq!(live.sweep().await, 1);
    let state = fake.lock();
    assert_eq!(state.sent.len(), 1);
    let (channel, note) = &state.sent[0];
    assert_eq!(*channel, CHANNEL);
    assert_eq!(
        note.content,
        "🔄 บอท restart ระหว่าง job `abc123` รันอยู่ — ลบการ์ดค้าง\nงานที่ยังรันจะถูกกู้แบบเงียบ (ผลเข้า transcript) งานที่ตายไปสั่งใหม่ได้"
    );
    assert_eq!(state.deletes, [500]);
    assert_eq!(state.order, ["send", "delete"]);
    drop(state);
    assert!(live.cards().is_empty());
}

#[tokio::test(start_paused = true)]
async fn sweep_survives_already_gone_card() {
    let fake = Fake::new();
    fake.lock().missing.insert(500);
    let live = memory(&fake);
    live.register_card("gone", msg(500));
    assert_eq!(live.sweep().await, 1);
    let state = fake.lock();
    assert!(state.sent.is_empty(), "no note for a card already gone");
    assert!(state.deletes.is_empty());
    drop(state);
    assert!(live.cards().is_empty());
}

/// Owner 2026-11-01: default tick 5 s; gate B: open cards x the queue's global spacing past it.
#[tokio::test(start_paused = true)]
async fn tick_is_five_seconds_and_stretches_with_open_cards() {
    let fake = Fake::new();
    assert_eq!(Settings::default().interval, Duration::from_secs(5));
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(SCHEMA).unwrap();
    let queue = bot::out::edit_queue::EditQueue::new(
        out(&fake),
        bot::out::edit_queue::Timing {
            global_interval: Duration::from_millis(250),
            ..timing()
        },
    );
    let live = LiveProgress::new(conn, Settings::default(), queue);
    assert_eq!(live.tick(), Duration::from_secs(5));
    for job in 0..20 {
        live.register_card(&format!("j{job}"), msg(600 + job));
    }
    assert_eq!(live.tick(), Duration::from_secs(5), "20 x 250 ms = 5 s");
    for job in 20..40 {
        live.register_card(&format!("j{job}"), msg(600 + job));
    }
    assert_eq!(live.tick(), Duration::from_secs(10), "40 x 250 ms");
}

#[test]
fn blocked_line_lists_at_most_20_paths_and_counts_the_rest() {
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let line = |n: usize| {
        let paths: Vec<String> = (0..n).map(|i| format!("f{i}.rs")).collect();
        let event = serde_json::json!({"type": "policy_violation", "tool": "write_file",
            "paths": paths, "classes": ["source"], "strike": 1});
        bot::live_progress::parse_harness(&event.to_string())
            .expect("activity")
            .lines
            .join("\n")
    };
    let many = line(30);
    assert!(
        many.contains("f19.rs (+10 more)") && !many.contains("f20.rs"),
        "{many}"
    );
    assert!(line(3).contains("f0.rs, f1.rs, f2.rs (source)"));
}
