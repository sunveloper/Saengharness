//! Outbox: undelivered answers kept in SQLite and redelivered with a late note.

use crate::fake;

use bot::out::outbox::{Outbox, late_note};
use bot::out::{ChannelState, send_job_result};
use fake::*;
use tempfile::TempDir;

fn outbox() -> (TempDir, Outbox) {
    let dir = tempfile::tempdir().expect("temp dir");
    let conn =
        common::store::open(&dir.path().join("bot.db"), &[bot::MIGRATIONS]).expect("open bot.db");
    (dir, Outbox::new(conn))
}

fn chunks(texts: &[&str]) -> Vec<String> {
    texts.iter().map(|text| (*text).to_owned()).collect()
}

#[test]
fn enqueue_keeps_the_answer_until_removed() {
    let (_dir, outbox) = outbox();
    outbox
        .enqueue("j1", channel(), &chunks(&["one", "two"]))
        .expect("enqueue");
    let pending = outbox.pending();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].job_id, "j1");
    assert_eq!(pending[0].channel, channel());
    assert_eq!(pending[0].chunks, ["one", "two"]);
    assert!(pending[0].late);
    outbox.remove("j1").expect("remove");
    assert!(outbox.pending().is_empty());
}

#[test]
fn empty_chunks_are_not_queued() {
    let (_dir, outbox) = outbox();
    outbox
        .enqueue("j1", channel(), &chunks(&["", ""]))
        .expect("enqueue");
    assert!(outbox.pending().is_empty());
}

#[tokio::test]
async fn drain_redelivers_with_the_late_note_on_the_first_chunk_only() {
    let (_dir, outbox) = outbox();
    let fake = Fake::new();
    outbox
        .enqueue("j1", channel(), &chunks(&["one", "two"]))
        .expect("enqueue");
    assert_eq!(outbox.drain(&out(&fake)).await, 1);
    let sent = fake.lock().sent_contents();
    assert_eq!(sent.len(), 2);
    assert!(
        sent[0].starts_with(late_note()) && sent[0].ends_with("one"),
        "{:?}",
        sent[0]
    );
    assert_eq!(sent[1], "two");
    assert!(outbox.pending().is_empty());
}

#[tokio::test]
async fn failed_chunk_keeps_the_rest_without_the_late_note() {
    let (_dir, outbox) = outbox();
    let fake = Fake::new();
    fake.lock().send_fail_after = Some((1, transport("connection reset by peer")));
    outbox
        .enqueue("j1", channel(), &chunks(&["one", "two", "three"]))
        .expect("enqueue");
    assert_eq!(outbox.drain(&out(&fake)).await, 0);
    let pending = outbox.pending();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].chunks, ["two", "three"]);
    assert!(!pending[0].late);
}

#[tokio::test]
async fn failed_lookup_keeps_the_answer() {
    let (_dir, outbox) = outbox();
    let fake = Fake::new();
    fake.lock()
        .channels
        .insert(CHANNEL, Err(transport("getaddrinfo failed")));
    outbox
        .enqueue("j1", channel(), &chunks(&["one"]))
        .expect("enqueue");
    assert_eq!(outbox.drain(&out(&fake)).await, 0);
    assert_eq!(outbox.pending().len(), 1);
    assert!(fake.lock().sent.is_empty());
}

#[tokio::test]
async fn gone_channel_drops_the_answer() {
    let (_dir, outbox) = outbox();
    let fake = Fake::new();
    fake.lock().send_fail_after = Some((0, http(404)));
    outbox
        .enqueue("j1", channel(), &chunks(&["one"]))
        .expect("enqueue");
    assert_eq!(outbox.drain(&out(&fake)).await, 0);
    assert!(outbox.pending().is_empty());
}

#[tokio::test]
async fn closed_thread_drops_the_answer_unsent() {
    let (_dir, outbox) = outbox();
    let fake = Fake::new();
    fake.lock()
        .channels
        .insert(CHANNEL, Ok(ChannelState::Closed));
    outbox
        .enqueue("j1", channel(), &chunks(&["one"]))
        .expect("enqueue");
    assert_eq!(outbox.drain(&out(&fake)).await, 0);
    assert!(outbox.pending().is_empty());
    assert!(fake.lock().sent.is_empty());
}

#[test]
fn unreadable_row_is_skipped() {
    let (dir, outbox) = outbox();
    outbox
        .enqueue("j1", channel(), &chunks(&["one"]))
        .expect("enqueue");
    rusqlite::Connection::open(dir.path().join("bot.db"))
        .expect("second connection")
        .execute(
            "INSERT INTO outbox (job_id, channel_id, chunks, queued_at, late) VALUES ('j2', 7, '{nope', 0.0, 1)",
            [],
        )
        .expect("insert damaged row");
    let ids: Vec<String> = outbox
        .pending()
        .into_iter()
        .map(|item| item.job_id)
        .collect();
    assert_eq!(ids, ["j1"]);
}

#[tokio::test(start_paused = true)]
async fn partly_sent_answer_hands_the_rest_to_the_outbox() {
    let (_dir, outbox) = outbox();
    let fake = Fake::new();
    fake.lock().send_fail_after = Some((1, transport("connection reset by peer")));
    let queue = new_queue(&fake);
    let delivery = send_job_result(&queue, channel(), &"a".repeat(3000), None, None, None).await;
    assert_eq!(delivery.sent, 1);
    assert!(delivery.error.is_some());
    assert_eq!(delivery.unsent().len(), 1);
    outbox
        .enqueue("j1", channel(), delivery.unsent())
        .expect("enqueue");
    fake.lock().send_fail_after = None;
    assert_eq!(outbox.drain(&out(&fake)).await, 1);
    let sent = fake.lock().sent_contents();
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[1], format!("{}{}", late_note(), "a".repeat(1100)));
}
