//! Answers Discord would not take, kept in SQLite and redelivered oldest first with a late
//! note. Each chunk is removed as it lands, so none is posted twice.

use common::store::Db;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusqlite::Connection;
use serde::Serialize;
use tokio::sync::Notify;
use tokio::time::timeout;
use twilight_model::id::Id;
use twilight_model::id::marker::ChannelMarker;

use super::{DISCORD_MAX, DeleteButton, Error, Message, Out};
use crate::t;

/// Opens the first chunk of an answer redelivered late.
pub fn late_note() -> &'static str {
    t!(
        th: "⚠️ (ส่งช้า — ตอนแรก Discord/เน็ตขัดข้อง)\n",
        en: "⚠️ (sent late — Discord/network was down at first)\n"
    )
}
/// Seconds between passes while redelivery keeps failing; the last repeats.
const BACKOFF_S: [u64; 6] = [5, 15, 30, 60, 120, 300];

/// One undelivered answer.
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub job_id: String,
    pub channel: Id<ChannelMarker>,
    /// What is still to send, in order.
    pub chunks: Vec<String>,
    /// Unix seconds.
    pub queued_at: f64,
    /// The next chunk sent opens with [`late_note`]; cleared once one landed.
    pub late: bool,
}

type Row = (String, i64, String, f64, bool);

/// The bot database's `outbox` table ([`crate::MIGRATIONS`]).
// ponytail: SQLite calls run on the async worker thread, fine for a handful of rows; move them
// to `spawn_blocking` if the outbox ever holds many.
pub struct Outbox {
    db: Db,
    wake: Notify,
}

impl Outbox {
    pub fn new(conn: Connection) -> Self {
        Self {
            db: Db::new(conn),
            wake: Notify::new(),
        }
    }

    /// Keeps `chunks` (empty ones dropped) for redelivery, replacing what `job_id` had, and
    /// wakes [`Self::run_loop`]. Nothing left: nothing written.
    pub fn enqueue(
        &self,
        job_id: &str,
        channel: Id<ChannelMarker>,
        chunks: &[String],
    ) -> rusqlite::Result<()> {
        let chunks: Vec<&String> = chunks.iter().filter(|chunk| !chunk.is_empty()).collect();
        if chunks.is_empty() {
            tracing::debug!(
                job = job_id,
                reason = "no chunks",
                "outbox: enqueue skipped"
            );
            return Ok(());
        }
        let json = encode(&chunks)?;
        let channel_id = i64::try_from(channel.get())
            .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))?;
        let queued_at = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            // silent-ok: duration_since fails only for a clock before 1970; zero queued_at is the sane fallback
            .unwrap_or_default()
            .as_secs_f64();
        common::store::write(&mut self.db.conn(), |tx| {
            tx.execute(
                "INSERT INTO outbox (job_id, channel_id, chunks, queued_at, late)
                 VALUES (?1, ?2, ?3, ?4, 1)
                 ON CONFLICT (job_id) DO UPDATE SET channel_id = excluded.channel_id,
                     chunks = excluded.chunks, queued_at = excluded.queued_at, late = 1",
                (job_id, channel_id, &json, queued_at),
            )
        })?;
        tracing::warn!(
            job = job_id,
            channel = channel.get(),
            count = chunks.len(),
            "outbox: enqueued for redelivery"
        );
        self.wake.notify_one();
        Ok(())
    }

    /// Every undelivered answer, oldest first; an unreadable row is skipped with a warning.
    pub fn pending(&self) -> Vec<Item> {
        let rows = match self.rows() {
            Ok(rows) => rows,
            Err(error) => {
                tracing::error!(%error, "outbox: read failed");
                return Vec::new();
            }
        };
        rows.into_iter()
            .filter_map(|row| {
                decode(row)
                    .inspect_err(|reason| tracing::warn!(%reason, "outbox: unreadable row skipped"))
                    .ok()
            })
            .collect()
    }

    pub fn remove(&self, job_id: &str) -> rusqlite::Result<()> {
        common::store::write(&mut self.db.conn(), |tx| {
            tx.execute("DELETE FROM outbox WHERE job_id = ?1", [job_id])
        })?;
        Ok(())
    }

    /// One pass, oldest first; returns how many answers were fully delivered. An answer stops
    /// at its first failed chunk (order matters) and keeps the rest for the next pass.
    pub async fn drain(&self, out: &Out) -> usize {
        let mut delivered = 0;
        let items = self.pending();
        tracing::info!(count = items.len(), "outbox: flush");
        for item in items {
            let job = &item.job_id;
            match crate::thread_presence::presence_quiet(out, item.channel).await {
                Ok(state) if crate::thread_presence::accepts_posts(state) => {}
                Ok(_) => {
                    // A send would unarchive it, and nobody reads it there.
                    tracing::error!(
                        job = %job,
                        channel = item.channel.get(),
                        reason = "thread deleted, archived or locked",
                        "outbox: job dropped"
                    );
                    self.forget(job);
                    continue;
                }
                Err(error) => {
                    tracing::warn!(
                        job = %job,
                        %error,
                        status = ?error.status(),
                        "outbox: redelivery failed; will retry"
                    );
                    continue;
                }
            }
            match self.deliver(out, &item).await {
                Ok(()) => {
                    self.forget(job);
                    delivered += 1;
                    tracing::info!(job = %job, count = item.chunks.len(), "outbox: delivered");
                }
                Err(error) if error.is_dead() => {
                    tracing::error!(
                        job = %job,
                        %error,
                        reason = "channel gone",
                        "outbox: job dropped"
                    );
                    self.forget(job);
                }
                Err(error) => {
                    tracing::warn!(
                        job = %job,
                        %error,
                        status = ?error.status(),
                        "outbox: redelivery failed; will retry"
                    );
                }
            }
        }
        tracing::info!(count = delivered, outcome = "done", "outbox: flush");
        delivered
    }

    /// Drains now, then whenever [`Self::enqueue`] wakes it, backing off while Discord keeps
    /// refusing. Never returns; spawn it.
    pub async fn run_loop(&self, out: &Out) {
        let mut failures = 0;
        loop {
            let before = self.pending().len();
            if before > 0 {
                self.drain(out).await;
            }
            let left = self.pending().len();
            failures = if left > 0 && left >= before {
                failures + 1
            } else {
                0
            };
            if left == 0 {
                self.wake.notified().await;
            } else {
                let delay = next_delay(failures);
                tracing::warn!(
                    count = left,
                    ms = delay.as_millis() as u64,
                    "outbox: flush retry scheduled"
                );
                // silent-ok: timeout Err is the expected delay expiry, not a failure; the retry warn is logged above
                let _ = timeout(delay, self.wake.notified()).await;
            }
        }
    }

    /// Sends what is left of `item`, saving progress after each chunk: a crash or a failure
    /// never posts a chunk twice.
    async fn deliver(&self, out: &Out, item: &Item) -> Result<(), Error> {
        let mut late = item.late;
        for (index, chunk) in item.chunks.iter().enumerate() {
            let text = if late {
                format!("{}{chunk}", late_note())
            } else {
                chunk.clone()
            };
            let message = Message {
                content: text.chars().take(DISCORD_MAX).collect(),
                delete_button: DeleteButton::Reply,
                // The redelivered answer pings the owner once, like the live one.
                notify: late,
                ..Message::default()
            };
            out.send(item.channel, &message).await?;
            late = false;
            let rest = &item.chunks[index + 1..];
            if !rest.is_empty()
                && let Err(error) = self.keep(&item.job_id, rest)
            {
                tracing::error!(
                    job = %item.job_id,
                    %error,
                    "outbox: progress not saved; a chunk may be sent twice"
                );
            }
        }
        Ok(())
    }

    /// Records that the first chunks of `job_id` landed: `rest` is still to send, with no
    /// late note.
    fn keep(&self, job_id: &str, rest: &[String]) -> rusqlite::Result<()> {
        let json = encode(rest)?;
        common::store::write(&mut self.db.conn(), |tx| {
            tx.execute(
                "UPDATE outbox SET chunks = ?2, late = 0 WHERE job_id = ?1",
                (job_id, &json),
            )
        })?;
        Ok(())
    }

    /// Removes a finished or undeliverable answer.
    fn forget(&self, job_id: &str) {
        if let Err(error) = self.remove(job_id) {
            tracing::error!(
                job = job_id,
                %error,
                "outbox: remove failed; job may be sent twice"
            );
        }
    }

    fn rows(&self) -> rusqlite::Result<Vec<rusqlite::Result<Row>>> {
        let conn = self.db.conn();
        let mut statement = conn.prepare(
            "SELECT job_id, channel_id, chunks, queued_at, late FROM outbox ORDER BY queued_at, rowid",
        )?;
        let rows = statement
            .query_map([], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            })?
            .collect();
        Ok(rows)
    }
}

fn decode(row: rusqlite::Result<Row>) -> Result<Item, String> {
    let (job_id, channel, chunks, queued_at, late) = row.map_err(|error| error.to_string())?;
    let channel = u64::try_from(channel)
        .ok()
        .and_then(Id::new_checked)
        .ok_or_else(|| format!("job {job_id}: channel id {channel}"))?;
    let chunks =
        serde_json::from_str(&chunks).map_err(|error| format!("job {job_id}: chunks ({error})"))?;
    Ok(Item {
        job_id,
        channel,
        chunks,
        queued_at,
        late,
    })
}

fn encode<T: Serialize>(chunks: &[T]) -> rusqlite::Result<String> {
    serde_json::to_string(chunks)
        .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))
}

/// Wait before the next pass after `failures` failed passes in a row.
fn next_delay(failures: usize) -> Duration {
    Duration::from_secs(BACKOFF_S[failures.saturating_sub(1).min(BACKOFF_S.len() - 1)])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_grows_then_caps() {
        assert_eq!(next_delay(0), Duration::from_secs(5));
        assert_eq!(next_delay(1), Duration::from_secs(5));
        assert_eq!(next_delay(2), Duration::from_secs(15));
        assert_eq!(next_delay(7), Duration::from_secs(300));
    }
}
