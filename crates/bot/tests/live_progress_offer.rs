//! The per-thread live-progress preference, `!progress`, the one-time offer card and the
//! post-job auto-off.

use crate::fake;

use std::sync::Arc;
use std::time::Duration;

use bot::live_progress::{
    CLICK_OFF, CLICK_ON, LiveProgress, SCHEMA, Settings, offer_components, offer_text, status_text,
};
use bot::out::Message;
use bot::router::Click;
use fake::*;
use rusqlite::Connection;
use tokio::time::{Instant, sleep};

const CARD: u64 = 111;
const ON_REPLY: &str = "📡 เปิด live progress แล้ว (ค้างไว้ทั้งเธรด) — ปิดด้วย `!progress off`";
const OFF_REPLY: &str = "🚫 ปิด live progress แล้ว — เปิดใหม่ด้วย `!progress on`";
const DECLINED: &str = "🚫 ไม่เปิด live progress — เปิดทีหลังได้ด้วย `!progress on`";

fn settings(default_on: bool) -> Settings {
    Settings {
        default_on,
        offer_after: Duration::from_secs(300),
        auto_off_after: Duration::from_secs(300),
        ..Settings::default()
    }
}

fn live_on(fake: &Arc<Fake>, conn: Connection, settings: Settings) -> Arc<LiveProgress> {
    conn.execute_batch(SCHEMA).unwrap();
    LiveProgress::new(conn, settings, new_queue(fake))
}

fn live(fake: &Arc<Fake>, default_on: bool) -> Arc<LiveProgress> {
    live_on(
        fake,
        Connection::open_in_memory().unwrap(),
        settings(default_on),
    )
}

/// Starts the tick loop for a job in [`channel`] with a renderer that only counts.
fn start(live: &Arc<LiveProgress>, job: &str) -> tokio::task::JoinHandle<()> {
    let render = |_elapsed: f64, _live: &str| embed("tick");
    tokio::spawn(live.clone().run_loop(
        msg(CARD),
        job.to_owned(),
        Some(channel()),
        Instant::now(),
        None,
        render,
    ))
}

fn json(message: &Message) -> String {
    serde_json::to_string(&message.components).unwrap()
}

fn click(custom_id: &str, v2: bool, card: u64) -> Click {
    Click {
        custom_id: custom_id.to_owned(),
        user: None,
        channel: Some(channel()),
        parent: None,
        interaction: interaction(Some(msg(card))),
        components: offer_components(&offer_text(Duration::from_secs(300)), false),
        v2,
        values: Vec::new(),
    }
}

#[test]
fn preference_defaults_persists_and_clears() {
    let fake = Fake::new();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bot.db");
    let first = live_on(&fake, Connection::open(&path).unwrap(), settings(true));
    assert!(first.enabled(channel()), "LIVE_CLI_PROGRESS default is on");
    first.set(channel(), false);
    assert!(!first.enabled(channel()));
    let second = live_on(&fake, Connection::open(&path).unwrap(), settings(true));
    assert!(!second.enabled(channel()), "the choice survives a restart");
    second.clear(channel());
    assert!(second.enabled(channel()), "clear reverts to the default");
    assert!(!live(&fake, false).enabled(channel()));
}

#[tokio::test(start_paused = true)]
async fn progress_command_sets_and_reports() {
    let fake = Fake::new();
    let live = live(&fake, false);
    assert_eq!(
        live.progress_command(channel(), "").await,
        status_text(false)
    );
    assert_eq!(live.progress_command(channel(), " ON ").await, ON_REPLY);
    assert!(live.enabled(channel()));
    assert_eq!(
        live.progress_command(channel(), "").await,
        status_text(true)
    );
    assert_eq!(live.progress_command(channel(), "off").await, OFF_REPLY);
    assert!(!live.enabled(channel()));
    assert!(status_text(true).starts_with("📡 live progress ของเธรดนี้: **เปิด**\n"));
    assert!(status_text(false).starts_with("📡 live progress ของเธรดนี้: **ปิด**\n"));
}

#[tokio::test(start_paused = true)]
async fn long_job_with_progress_off_gets_one_offer_card() {
    let fake = Fake::new();
    let live = live(&fake, false);
    let task = start(&live, "j1");
    sleep(Duration::from_secs(299)).await;
    assert!(
        fake.lock().sent.is_empty(),
        "offered before LIVE_PROGRESS_OFFER_AFTER_S"
    );
    sleep(Duration::from_secs(5)).await;
    {
        let state = fake.lock();
        assert_eq!(state.sent.len(), 1);
        let (to, card) = &state.sent[0];
        assert_eq!(*to, CHANNEL);
        assert!(card.v2);
        assert!(json(card).contains("งานนี้รันนานเกิน 5 นาทีแล้ว"));
        assert!(json(card).contains(CLICK_ON) && json(card).contains(CLICK_OFF));
        assert!(
            state.edits.is_empty(),
            "progress off: the ⏳ card is never repainted"
        );
    }
    // A second long job in the same thread: offered once per thread.
    let again = start(&live, "j2");
    sleep(Duration::from_secs(400)).await;
    assert_eq!(fake.lock().sent.len(), 1);
    task.abort();
    again.abort();
    assert!(offer_text(Duration::from_secs(300)).starts_with("### ⏳ งานนี้รันนานเกิน 5 นาทีแล้ว\n"));
}

#[tokio::test(start_paused = true)]
async fn offer_falls_back_to_classic_when_v2_is_refused() {
    let fake = Fake::new();
    fake.lock().send_fail_v2 = Some(http(400));
    let live = live(&fake, false);
    let task = start(&live, "j1");
    sleep(Duration::from_secs(301)).await;
    task.abort();
    let state = fake.lock();
    assert_eq!(state.sent.len(), 1);
    let card = &state.sent[0].1;
    assert!(!card.v2);
    assert_eq!(
        card.embeds[0].title.as_deref(),
        Some("⏳ งานนี้รันนานเกิน 5 นาทีแล้ว")
    );
    assert!(json(card).contains(CLICK_ON));
}

#[tokio::test(start_paused = true)]
async fn turning_progress_on_mid_job_starts_the_card() {
    let fake = Fake::new();
    let live = live(&fake, false);
    let task = start(&live, "j1");
    sleep(Duration::from_secs(5)).await;
    assert!(fake.lock().edits.is_empty());
    live.set(channel(), true);
    sleep(Duration::from_secs(3)).await;
    task.abort();
    assert!(fake.lock().edits.iter().any(|(id, _)| *id == CARD));
}

#[tokio::test(start_paused = true)]
async fn enable_click_settles_the_v2_card_and_turns_progress_on() {
    let fake = Fake::new();
    let live = live(&fake, false);
    live.click(click(CLICK_ON, true, 1001)).await;
    assert!(live.enabled(channel()));
    let state = fake.lock();
    assert_eq!(state.defers, 1);
    let (id, edit) = state.edits.last().unwrap();
    assert_eq!(*id, 1001);
    assert!(edit.v2);
    let got = serde_json::to_string(&edit.components).unwrap();
    assert!(got.contains(ON_REPLY) && got.contains(CLICK_ON), "{got}");
    assert_eq!(
        got.matches("\"disabled\":true").count(),
        2,
        "both offer buttons disabled"
    );
}

#[tokio::test(start_paused = true)]
async fn decline_click_settles_the_classic_card_and_keeps_progress_off() {
    let fake = Fake::new();
    let live = live(&fake, true);
    live.click(click(CLICK_OFF, false, 1001)).await;
    assert!(
        !live.enabled(channel()),
        "decline stores off even when the default is on"
    );
    let state = fake.lock();
    let (_, edit) = state.edits.last().unwrap();
    assert_eq!(edit.content.as_deref(), Some(DECLINED));
    assert_eq!(edit.embeds.as_deref(), Some(&[][..]));
    let got = serde_json::to_string(&edit.components).unwrap();
    assert_eq!(got.matches("\"disabled\":true").count(), 2, "{got}");
}

/// Offer posted (id 1001), owner turns progress on, the job ends: auto-off arms.
async fn offered_then_enabled(live: &Arc<LiveProgress>) {
    let task = start(live, "j1");
    sleep(Duration::from_secs(301)).await;
    task.abort();
    live.click(click(CLICK_ON, true, 1001)).await;
}

#[tokio::test(start_paused = true)]
async fn auto_off_reverts_to_default_and_deletes_the_offer_card() {
    let fake = Fake::new();
    let live = live(&fake, false);
    offered_then_enabled(&live).await;
    live.schedule_auto_off(channel());
    sleep(Duration::from_secs(299)).await;
    assert!(live.enabled(channel()));
    sleep(Duration::from_secs(2)).await;
    assert!(!live.enabled(channel()));
    assert_eq!(fake.lock().deletes, [1001]);
}

#[tokio::test(start_paused = true)]
async fn new_job_cancels_the_auto_off() {
    let fake = Fake::new();
    let live = live(&fake, false);
    offered_then_enabled(&live).await;
    live.schedule_auto_off(channel());
    sleep(Duration::from_secs(100)).await;
    live.cancel_auto_off(channel());
    sleep(Duration::from_secs(400)).await;
    assert!(live.enabled(channel()));
    assert!(fake.lock().deletes.is_empty());
}

#[tokio::test(start_paused = true)]
async fn auto_off_is_a_no_op_when_the_default_is_on() {
    let fake = Fake::new();
    let live = live(&fake, true);
    live.set(channel(), true);
    live.schedule_auto_off(channel());
    sleep(Duration::from_secs(400)).await;
    // The stored choice is still there: off by hand stays off after clear() would not.
    live.set(channel(), false);
    live.schedule_auto_off(channel());
    sleep(Duration::from_secs(400)).await;
    assert!(
        !live.enabled(channel()),
        "auto-off never clears an explicit off"
    );
}

#[tokio::test(start_paused = true)]
async fn progress_off_deletes_the_offer_card() {
    let fake = Fake::new();
    let live = live(&fake, false);
    offered_then_enabled(&live).await;
    live.progress_command(channel(), "off").await;
    assert_eq!(fake.lock().deletes, [1001]);
}
