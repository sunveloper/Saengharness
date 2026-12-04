//! Edit queue: latest wins, spacing, retries, close and flush.

use crate::fake;

use std::time::Duration;

use bot::out::Error;
use bot::out::edit_queue::{EditQueue, Timing};
use fake::*;
use tokio::time::{sleep, timeout};
use twilight_model::id::Id;

const ID: u64 = 111;

async fn settled(queue: &EditQueue) {
    assert!(
        queue.drain(Some(Duration::from_secs(10))).await,
        "edit queue never drained"
    );
}

fn rate_limited(seconds: f64) -> Error {
    Error::Http {
        status: 429,
        code: None,
        message: "rate limited".to_owned(),
        retry_after: Some(seconds),
    }
}

#[tokio::test(start_paused = true)]
async fn single_edit_lands() {
    let fake = Fake::new();
    let queue = new_queue(&fake);
    queue.queue_edit(msg(ID), text("hello"));
    settled(&queue).await;
    assert_eq!(fake.lock().landed(), [(ID, "hello".to_owned())]);
}

#[tokio::test(start_paused = true)]
async fn queued_edits_coalesce_to_the_latest() {
    let fake = Fake::new();
    let queue = new_queue(&fake);
    for part in 0..10 {
        queue.queue_edit(msg(ID), text(&format!("part {part}")));
    }
    settled(&queue).await;
    assert_eq!(fake.lock().contents(), ["part 9"]);
    assert_eq!(fake.lock().attempts_of(ID), 1);
}

#[tokio::test(start_paused = true)]
async fn messages_queued_together_land_first_queued_first() {
    let fake = Fake::new();
    let queue = new_queue(&fake);
    queue.queue_edit(msg(1), text("A"));
    queue.queue_edit(msg(2), text("B"));
    settled(&queue).await;
    assert_eq!(
        fake.lock().landed(),
        [(1, "A".to_owned()), (2, "B".to_owned())]
    );
}

#[tokio::test(start_paused = true)]
async fn edit_after_a_landed_one_lands_too() {
    let fake = Fake::new();
    let queue = new_queue(&fake);
    queue.queue_edit(msg(ID), text("first"));
    settled(&queue).await;
    sleep(Duration::from_millis(80)).await;
    queue.queue_edit(msg(ID), text("second"));
    settled(&queue).await;
    assert_eq!(fake.lock().contents(), ["first", "second"]);
}

#[tokio::test(start_paused = true)]
async fn edits_keep_per_message_and_global_spacing() {
    let fake = Fake::new();
    let queue = new_queue(&fake);
    queue.queue_edit(msg(1), text("first"));
    queue.queue_edit(msg(2), text("other"));
    settled(&queue).await;
    queue.queue_edit(msg(1), text("second"));
    settled(&queue).await;
    let state = fake.lock();
    assert_eq!(state.contents(), ["first", "other", "second"]);
    let at = &state.landed_at;
    assert!(at[1] - at[0] >= timing().global_interval, "global: {at:?}");
    assert!(at[2] - at[0] >= timing().interval, "per message: {at:?}");
}

#[test]
fn default_timing_values() {
    let timing = Timing::default();
    assert_eq!(timing.interval, Duration::from_secs(1));
    assert_eq!(timing.global_interval, Duration::from_millis(250));
    assert_eq!(timing.http_timeout, Duration::from_secs(30));
    assert_eq!(timing.backoff, [1, 2, 5, 10, 30].map(Duration::from_secs));
    assert_eq!(timing.max_attempts, 25);
}

#[tokio::test(start_paused = true)]
async fn flush_drops_the_queued_payload() {
    let fake = Fake::new();
    let queue = new_queue(&fake);
    queue.queue_edit(msg(ID), text("stale"));
    queue.flush_edit(msg(ID), text("FINAL")).await;
    settled(&queue).await;
    assert_eq!(fake.lock().contents(), ["FINAL"]);
}

#[tokio::test(start_paused = true)]
async fn flush_waits_for_the_edit_in_flight() {
    let fake = Fake::new();
    fake.on_edit(|_, attempt| {
        if attempt == 0 {
            Step::Delay(Duration::from_millis(150))
        } else {
            Step::Ok
        }
    });
    let queue = new_queue(&fake);
    queue.queue_edit(msg(ID), text("stale"));
    sleep(Duration::from_millis(10)).await;
    queue.flush_edit(msg(ID), text("FINAL")).await;
    settled(&queue).await;
    assert_eq!(fake.lock().contents(), ["stale", "FINAL"]);
}

#[tokio::test(start_paused = true)]
async fn rate_limit_waits_retry_after_then_lands() {
    let fake = Fake::new();
    fake.on_edit(|_, attempt| {
        if attempt == 0 {
            Step::Fail(rate_limited(0.05))
        } else {
            Step::Ok
        }
    });
    let queue = new_queue(&fake);
    queue.queue_edit(msg(ID), text("x"));
    settled(&queue).await;
    assert_eq!(fake.lock().attempts_of(ID), 2);
    assert_eq!(fake.lock().contents(), ["x"]);
}

#[tokio::test(start_paused = true)]
async fn deleted_message_is_closed_and_others_still_land() {
    let fake = Fake::new();
    fake.on_edit(|id, _| {
        if id == 1 {
            Step::Fail(http(404))
        } else {
            Step::Ok
        }
    });
    let queue = new_queue(&fake);
    queue.queue_edit(msg(1), text("doomed"));
    queue.queue_edit(msg(2), text("survivor"));
    settled(&queue).await;
    queue.queue_edit(msg(1), text("again"));
    assert!(!queue.is_pending(Id::new(1)));
    settled(&queue).await;
    let state = fake.lock();
    assert_eq!(state.attempts_of(1), 1);
    assert_eq!(state.landed(), [(2, "survivor".to_owned())]);
}

#[tokio::test(start_paused = true)]
async fn failed_edit_does_not_stop_the_worker() {
    let fake = Fake::new();
    fake.on_edit(|id, _| {
        if id == 1 {
            Step::Fail(Error::Other("boom".to_owned()))
        } else {
            Step::Ok
        }
    });
    let queue = new_queue(&fake);
    queue.queue_edit(msg(1), text("x"));
    settled(&queue).await;
    assert!(!queue.is_pending(Id::new(1)));
    queue.queue_edit(msg(2), text("later"));
    settled(&queue).await;
    assert_eq!(fake.lock().landed(), [(2, "later".to_owned())]);
}

#[tokio::test(start_paused = true)]
async fn cancel_pending_drops_the_payload() {
    let fake = Fake::new();
    let queue = new_queue(&fake);
    queue.queue_edit(msg(ID), text("x"));
    queue.cancel_pending(Id::new(ID));
    settled(&queue).await;
    assert!(fake.lock().attempts.is_empty());
}

#[test]
fn retry_after_is_clamped() {
    let wait = |seconds| rate_limited(seconds).retry_after();
    assert_eq!(wait(0.5), Duration::from_millis(500));
    assert_eq!(wait(0.25), Duration::from_millis(250));
    assert_eq!(wait(-1.0), Duration::ZERO);
    assert_eq!(wait(f64::NAN), Duration::from_secs(5));
    assert_eq!(wait(1e12), Duration::from_secs(3600));
    let missing = Error::Http {
        status: 429,
        code: None,
        message: String::new(),
        retry_after: None,
    };
    assert_eq!(missing.retry_after(), Duration::from_secs(5));
}

#[tokio::test(start_paused = true)]
async fn hung_edit_is_retried_without_blocking_other_messages() {
    let fake = Fake::new();
    fake.on_edit(|id, _| if id == 1 { Step::Hang } else { Step::Ok });
    let queue = EditQueue::new(
        out(&fake),
        Timing {
            http_timeout: Duration::from_millis(100),
            ..timing()
        },
    );
    queue.queue_edit(msg(1), text("stuck"));
    timeout(Duration::from_secs(5), async {
        while fake.lock().attempts_of(1) < 2 {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("hung edit never retried");
    queue.queue_edit(msg(2), text("after"));
    sleep(Duration::from_secs(1)).await;
    assert_eq!(fake.lock().landed(), [(2, "after".to_owned())]);
    assert!(queue.is_pending(Id::new(1)));
}

#[tokio::test(start_paused = true)]
async fn flush_onto_a_hung_edit_returns_and_requeues() {
    let fake = Fake::new();
    fake.on_edit(|_, _| Step::Hang);
    let queue = EditQueue::new(
        out(&fake),
        Timing {
            http_timeout: Duration::from_millis(100),
            ..timing()
        },
    );
    timeout(
        Duration::from_secs(5),
        queue.flush_edit(msg(ID), text("final")),
    )
    .await
    .expect("flush never returned");
    assert!(queue.is_pending(Id::new(ID)));
}

#[tokio::test(start_paused = true)]
async fn transient_failures_are_retried_with_backoff() {
    for error in [
        transport("getaddrinfo failed"),
        transport("connection reset by peer"),
        http(503),
    ] {
        let fake = Fake::new();
        fake.on_edit(move |_, attempt| {
            if attempt < 2 {
                Step::Fail(error.clone())
            } else {
                Step::Ok
            }
        });
        let queue = EditQueue::new(
            out(&fake),
            Timing {
                backoff: vec![Duration::from_millis(10), Duration::from_millis(20)],
                ..timing()
            },
        );
        queue.queue_edit(msg(ID), text("keep me"));
        settled(&queue).await;
        assert_eq!(fake.lock().contents(), ["keep me"]);
        assert_eq!(fake.lock().attempts_of(ID), 3);
    }
}

#[tokio::test(start_paused = true)]
async fn failed_flush_is_handed_to_the_worker() {
    let fake = Fake::new();
    fake.on_edit(|_, attempt| {
        if attempt == 0 {
            Step::Fail(transport("connection reset by peer"))
        } else {
            Step::Ok
        }
    });
    let queue = new_queue(&fake);
    queue.flush_edit(msg(ID), text("terminal")).await;
    settled(&queue).await;
    assert_eq!(fake.lock().contents(), ["terminal"]);
}

#[tokio::test(start_paused = true)]
async fn closed_message_ignores_later_edits() {
    let fake = Fake::new();
    let queue = new_queue(&fake);
    queue.queue_edit(msg(ID), text("tick"));
    queue.close(Id::new(ID));
    settled(&queue).await;
    queue.queue_edit(msg(ID), text("late tick"));
    settled(&queue).await;
    assert!(fake.lock().attempts.is_empty());
}

#[tokio::test(start_paused = true)]
async fn flush_lands_on_a_closed_message() {
    let fake = Fake::new();
    let queue = new_queue(&fake);
    queue.close(Id::new(ID));
    queue.flush_edit(msg(ID), text("final")).await;
    assert_eq!(fake.lock().contents(), ["final"]);
}

#[tokio::test(start_paused = true)]
async fn gives_up_after_max_attempts() {
    let fake = Fake::new();
    fake.on_edit(|_, _| Step::Fail(transport("connection reset by peer")));
    let queue = EditQueue::new(
        out(&fake),
        Timing {
            backoff: vec![Duration::from_millis(1)],
            max_attempts: 3,
            ..timing()
        },
    );
    queue.queue_edit(msg(ID), text("x"));
    assert!(queue.drain(Some(Duration::from_secs(2))).await);
    assert!(fake.lock().edits.is_empty());
    assert_eq!(fake.lock().attempts_of(ID), 3);
}

#[tokio::test(start_paused = true)]
async fn flush_drops_a_payload_queued_while_another_flush_is_in_flight() {
    let fake = Fake::new();
    fake.on_edit(|_, attempt| {
        if attempt == 0 {
            Step::Delay(Duration::from_millis(100))
        } else {
            Step::Ok
        }
    });
    let queue = new_queue(&fake);
    let first = {
        let queue = queue.clone();
        tokio::spawn(async move { queue.flush_edit(msg(ID), text("A")).await })
    };
    sleep(Duration::from_millis(10)).await;
    queue.queue_edit(msg(ID), text("stale"));
    // The worker picks "stale" and waits behind "A" for the message's lock.
    sleep(Duration::from_millis(5)).await;
    queue.flush_edit(msg(ID), text("FINAL")).await;
    first.await.expect("first flush panicked");
    settled(&queue).await;
    assert_eq!(fake.lock().contents(), ["A", "FINAL"]);
}

// A `_drop` after a landed edit must not also pop a payload queued while that edit was in
// flight (that would lose it).
#[tokio::test(start_paused = true)]
async fn payload_queued_during_an_edit_in_flight_still_lands() {
    let fake = Fake::new();
    fake.on_edit(|_, _| Step::Delay(Duration::from_millis(50)));
    let queue = new_queue(&fake);
    queue.queue_edit(msg(ID), text("v1"));
    sleep(Duration::from_millis(20)).await;
    queue.queue_edit(msg(ID), text("v2"));
    settled(&queue).await;
    assert_eq!(fake.lock().contents(), ["v1", "v2"]);
}

/// Owner 2026-11-01 gate A: a dashboard repaint queued behind many progress ticks lands first.
#[tokio::test(start_paused = true)]
async fn urgent_edit_lands_before_older_progress_ticks() {
    let fake = Fake::new();
    let queue = new_queue(&fake);
    for card in 1..=5 {
        queue.queue_edit(msg(card), text(&format!("tick {card}")));
    }
    queue.queue_edit_urgent(msg(99), text("dashboard"));
    settled(&queue).await;
    let contents = fake.lock().contents();
    assert_eq!(
        contents.first().map(String::as_str),
        Some("dashboard"),
        "{contents:?}"
    );
    assert_eq!(contents.len(), 6);
}

/// A progress tick replacing a queued urgent payload drops the priority with it.
#[tokio::test(start_paused = true)]
async fn a_later_plain_edit_of_the_message_is_not_urgent() {
    let fake = Fake::new();
    let queue = new_queue(&fake);
    queue.queue_edit(msg(1), text("tick"));
    queue.queue_edit_urgent(msg(2), text("urgent"));
    queue.queue_edit(msg(2), text("plain"));
    settled(&queue).await;
    assert_eq!(fake.lock().contents(), ["tick", "plain"]);
}

/// Owner 2026-11-01: per-minute stats: depth now and max, queued / coalesced counts, and the
/// wait from the first queued payload of a run to its landed edit, per lane.
#[tokio::test(start_paused = true)]
async fn stats_count_depth_coalesces_and_wait_per_lane() {
    let fake = Fake::new();
    let queue = new_queue(&fake);
    assert!(queue.take_stats().is_quiet());
    queue.queue_edit(msg(1), text("a"));
    queue.queue_edit(msg(1), text("a2"));
    queue.queue_edit(msg(2), text("b"));
    queue.queue_edit_urgent(msg(3), text("dash"));
    let pending = queue.take_stats();
    assert_eq!((pending.depth, pending.depth_max), (3, 3));
    assert_eq!((pending.queued, pending.coalesced), (4, 1));
    assert_eq!(pending.urgent.landed + pending.plain.landed, 0);
    settled(&queue).await;
    let s = queue.take_stats();
    assert_eq!((s.depth, s.depth_max, s.queued), (0, 3, 0), "{s:?}");
    assert_eq!(s.urgent.landed, 1);
    assert_eq!(s.plain.landed, 2);
    // Spacing 10 ms global: the urgent one lands first, the plain ones after it.
    assert_eq!(s.urgent.wait_max, s.urgent.wait_avg());
    assert!(s.plain.wait_max > s.urgent.wait_max, "{s:?}");
    assert!(s.plain.wait_max >= timing().global_interval * 2, "{s:?}");
    assert!(queue.take_stats().is_quiet());
}

#[tokio::test(start_paused = true)]
async fn stats_loop_takes_the_window_every_period() {
    crate::fake::log_sink();
    let fake = Fake::new();
    let queue = new_queue(&fake);
    tokio::spawn(queue.clone().stats_loop(Duration::from_secs(60)));
    queue.queue_edit(msg(1), text("a"));
    settled(&queue).await;
    sleep(Duration::from_secs(61)).await;
    // The loop took (and logged) the window: nothing is left to take.
    assert!(queue.take_stats().is_quiet());
}
