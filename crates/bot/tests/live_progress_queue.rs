//! The ⏳ loop writes only through the
//! edit queue: ticks coalesce latest-wins, a terminal flush lands last, a closed card stays put.

use crate::fake;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use bot::live_progress::{LiveProgress, SCHEMA, Settings, finishing_embed};
use bot::out::Edit;
use bot::out::edit_queue::{EditQueue, Timing};
use fake::*;
use rusqlite::Connection;
use tokio::time::{Instant, sleep};

const CARD: u64 = 111;

fn live(_fake: &Arc<Fake>, queue: EditQueue) -> Arc<LiveProgress> {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(SCHEMA).unwrap();
    let settings = Settings {
        interval: Duration::from_millis(20),
        ..Settings::default()
    };
    LiveProgress::new(conn, settings, queue)
}

/// Starts the real loop with a scripted renderer; returns the loop and the titles it built.
fn start(
    live: &Arc<LiveProgress>,
    job: &str,
) -> (tokio::task::JoinHandle<()>, Arc<Mutex<Vec<String>>>) {
    let used = Arc::new(Mutex::new(Vec::new()));
    let seen = used.clone();
    let render = move |_elapsed: f64, _live: &str| {
        let mut seen = seen.lock().unwrap();
        let title = format!("tick {}", seen.len());
        seen.push(title.clone());
        let mut card = embed("");
        card.title = Some(title);
        card
    };
    let task = tokio::spawn(live.clone().run_loop(
        msg(CARD),
        job.to_owned(),
        None,
        Instant::now(),
        None,
        render,
    ));
    (task, used)
}

fn titles(edits: &[(u64, Edit)]) -> Vec<String> {
    edits
        .iter()
        .filter_map(|(_, edit)| edit.embeds.as_ref()?.first()?.title.clone())
        .collect()
}

#[tokio::test(start_paused = true)]
async fn rapid_ticks_collapse_into_one_latest_edit() {
    let fake = Fake::new();
    // A long per-message spacing: every tick after the first lands while one is pending.
    let queue = EditQueue::new(
        out(&fake),
        Timing {
            interval: Duration::from_secs(10),
            ..timing()
        },
    );
    let live = live(&fake, queue.clone());
    let (task, used) = start(&live, "lpq-coalesce");
    sleep(Duration::from_millis(210)).await;
    task.abort();
    assert!(queue.drain(Some(Duration::from_secs(30))).await);
    let built = used.lock().unwrap().clone();
    assert!(built.len() >= 5, "{built:?}");
    let edits = fake.lock().edits.clone();
    assert!(
        edits.len() <= 2,
        "ticks did not coalesce: {:?}",
        titles(&edits)
    );
    assert_eq!(titles(&edits).last(), built.last(), "latest card must win");
    // The tick clears the connecting text and replaces the embed.
    assert!(
        edits
            .iter()
            .all(|(id, edit)| *id == CARD && edit.content.as_deref() == Some(""))
    );
}

#[tokio::test(start_paused = true)]
async fn heartbeat_tick_enqueues_not_direct_edit() {
    let fake = Fake::new();
    fake.on_edit(|_, _| Step::Hang);
    let queue = new_queue(&fake);
    let live = live(&fake, queue.clone());
    let (task, used) = start(&live, "lpq-enqueue");
    sleep(Duration::from_millis(100)).await;
    task.abort();
    // One hung edit at most went out; the other ticks wait in the queue.
    assert!(used.lock().unwrap().len() >= 3);
    assert!(fake.lock().attempts_of(CARD) <= 1);
    assert!(queue.is_pending(Id(CARD)));
}

#[allow(non_snake_case)]
fn Id(raw: u64) -> twilight_model::id::Id<twilight_model::id::marker::MessageMarker> {
    twilight_model::id::Id::new(raw)
}

#[tokio::test(start_paused = true)]
async fn terminal_flush_lands_last_and_closed_card_stays() {
    let fake = Fake::new();
    let queue = new_queue(&fake);
    let live = live(&fake, queue.clone());
    let (task, used) = start(&live, "lpq-final");
    sleep(Duration::from_millis(100)).await;
    // Job end: close first, then the terminal write; the loop is still ticking.
    live.forget("lpq-final");
    let finishing = Edit {
        content: Some(String::new()),
        embeds: Some(vec![finishing_embed("lpq-final")]),
        ..Edit::default()
    };
    queue.flush_edit(msg(CARD), finishing).await;
    let before = used.lock().unwrap().len();
    sleep(Duration::from_millis(200)).await;
    assert!(used.lock().unwrap().len() > before, "loop kept ticking");
    task.abort();
    assert!(queue.drain(Some(Duration::from_secs(5))).await);
    let edits = fake.lock().edits.clone();
    let last = edits.last().unwrap().1.embeds.as_ref().unwrap()[0]
        .title
        .clone();
    assert_eq!(
        last.as_deref(),
        Some("⏳ job `lpq-final`"),
        "{:?}",
        titles(&edits)
    );
    assert!(live.cards().is_empty());
}

#[tokio::test(start_paused = true)]
async fn tick_after_close_enqueues_nothing() {
    let fake = Fake::new();
    // The first tick lands at once; every later one waits 10 s in the queue.
    let queue = EditQueue::new(
        out(&fake),
        Timing {
            interval: Duration::from_secs(10),
            ..timing()
        },
    );
    let live = live(&fake, queue.clone());
    let (task, used) = start(&live, "lpq-done");
    sleep(Duration::from_millis(100)).await;
    assert!(queue.is_pending(Id(CARD)), "no tick waits in the queue");
    // The job finished: the card is closed before the answer posts.
    queue.close(Id(CARD));
    let before = used.lock().unwrap().len();
    sleep(Duration::from_secs(30)).await;
    assert!(used.lock().unwrap().len() > before, "loop kept ticking");
    task.abort();
    assert!(!queue.is_pending(Id(CARD)));
    assert_eq!(
        fake.lock().edits.len(),
        1,
        "a closed card took a later tick"
    );
    live.forget("lpq-done");
}
