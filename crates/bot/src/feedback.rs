//! Owner feedback (👍/👎) on the bot's job replies.
//!
//! The owner reacts 👍/👎 on a reply instead of typing a command; the reaction sets that job's
//! `experience` row `verified` (true / false, with `confidence` and `usable_for_instruction`
//! recomputed). Silent: nothing is replied. Two tables in the bot db, written through the memory
//! feed's connection (same file as `experience`): `reply_messages` maps every reply message id
//! to its job (recorded by `jobs` when the answer is posted), `owner_feedback` keeps the owner's
//! value per job plus the verdict it replaced, so removing the reaction restores the verify
//! gate's verdict. Learning (`!learn`, M7.5) reads that `verified` column (ROADMAP §5.4: one verdict source).
//! Doc: docs/feedback.md.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use memory::experience::confidence_for;
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use twilight_gateway::Event;
use twilight_model::channel::message::EmojiReactionType;
use twilight_model::gateway::GatewayReaction;

use crate::memory_feed::Feed;

/// One bot migration step (appended to `crate::MIGRATIONS`).
pub const SCHEMA: &str = "CREATE TABLE reply_messages (
    message_id INTEGER PRIMARY KEY,
    job_id TEXT NOT NULL,
    channel_id INTEGER NOT NULL,
    ts REAL NOT NULL
);
CREATE INDEX reply_messages_job ON reply_messages (job_id);
CREATE TABLE owner_feedback (
    job_id TEXT PRIMARY KEY,
    value TEXT,
    prior_verified INTEGER,
    feedback_at REAL NOT NULL
);";

/// Variation selector U+FE0F and skin tones U+1F3FB..U+1F3FF, stripped before the lookup.
const MODIFIERS: [char; 6] = [
    '\u{fe0f}',
    '\u{1f3fb}',
    '\u{1f3fc}',
    '\u{1f3fd}',
    '\u{1f3fe}',
    '\u{1f3ff}',
];

/// The owner's verdict on one job.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Feedback {
    Up,
    Down,
}

impl Feedback {
    /// `"up"` / `"down"` (the stored value); anything else is `None`.
    pub fn parse(s: &str) -> Option<Feedback> {
        match s {
            "up" => Some(Feedback::Up),
            "down" => Some(Feedback::Down),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Feedback::Up => "up",
            Feedback::Down => "down",
        }
    }

    /// The `experience.verified` value this verdict writes.
    pub fn verified(self) -> bool {
        self == Feedback::Up
    }
}

/// What one reaction changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Set(Feedback),
    Cleared,
}

/// One unicode reaction added or removed (custom emoji are never feedback).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reaction {
    pub user: u64,
    pub message: u64,
    pub emoji: String,
    pub added: bool,
}

impl Reaction {
    /// REACTION_ADD / REACTION_REMOVE with a unicode emoji, else `None`.
    pub fn from_event(event: &Event) -> Option<Reaction> {
        let (r, added): (&GatewayReaction, bool) = match event {
            Event::ReactionAdd(r) => (&r.0, true),
            Event::ReactionRemove(r) => (&r.0, false),
            _ => return None,
        };
        let EmojiReactionType::Unicode { name } = &r.emoji else {
            return None;
        };
        Some(Reaction {
            user: r.user_id.get(),
            message: r.message_id.get(),
            emoji: name.clone(),
            added,
        })
    }
}

fn now_s() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64())
}

/// Up/Down for 👍/👎, also with a variation selector and/or skin tone; else `None`.
pub fn feedback_for_reaction(emoji: &str) -> Option<Feedback> {
    let bare: String = emoji.chars().filter(|c| !MODIFIERS.contains(c)).collect();
    match bare.as_str() {
        "👍" => Some(Feedback::Up),
        "👎" => Some(Feedback::Down),
        _ => None,
    }
}

/// Maps every reply message id to `job_id` (upsert; id 0 skipped). Returns the rows written;
/// a store failure logs WARN and returns 0.
pub fn record_reply_messages(
    conn: &mut Connection,
    job_id: &str,
    channel_id: u64,
    message_ids: &[u64],
    now: f64,
) -> usize {
    let written = common::store::write(conn, |tx| {
        let mut count = 0;
        for &id in message_ids.iter().filter(|&&id| id != 0) {
            count += tx.execute(
                "INSERT INTO reply_messages (message_id, job_id, channel_id, ts)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT (message_id) DO UPDATE SET job_id = excluded.job_id,
                     channel_id = excluded.channel_id, ts = excluded.ts",
                params![id as i64, job_id, channel_id as i64, now],
            )?;
        }
        Ok(count)
    });
    match written {
        Ok(count) => {
            tracing::info!(job = %job_id, channel = channel_id, count, "feedback: reply ids recorded");
            count
        }
        Err(error) => {
            tracing::warn!(job = %job_id, %error, "feedback: reply ids not recorded");
            0
        }
    }
}

/// The job recorded for this reply message, else `None` (a store failure logs WARN).
pub fn job_for_message(conn: &Connection, message_id: u64) -> Option<String> {
    conn.query_row(
        "SELECT job_id FROM reply_messages WHERE message_id = ?1",
        [message_id as i64],
        |r| r.get(0),
    )
    .optional()
    .unwrap_or_else(|error| {
        tracing::warn!(message_id = message_id, %error, "feedback: job lookup failed");
        None
    })
}

/// Writes `verified` (with its confidence / usable flag) on every experience row of the job.
fn write_experience(
    tx: &Transaction<'_>,
    job_id: &str,
    verified: Option<bool>,
) -> rusqlite::Result<usize> {
    let rows: Vec<(i64, String, String)> = {
        let mut stmt =
            tx.prepare("SELECT id, source_type, status FROM experience WHERE job_id = ?1")?;
        stmt.query_map([job_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?
    };
    for (id, source_type, status) in &rows {
        tx.execute(
            "UPDATE experience SET verified = ?1, confidence = ?2, usable_for_instruction = ?3
             WHERE id = ?4",
            params![
                verified,
                confidence_for(source_type, status, verified),
                verified != Some(false),
                id
            ],
        )?;
    }
    Ok(rows.len())
}

/// The newest experience row's `verified` for the job (`None` when none or NULL).
fn experience_verified(tx: &Transaction<'_>, job_id: &str) -> rusqlite::Result<Option<bool>> {
    Ok(tx
        .query_row(
            "SELECT verified FROM experience WHERE job_id = ?1 ORDER BY id DESC LIMIT 1",
            [job_id],
            |r| r.get::<_, Option<bool>>(0),
        )
        .optional()?
        .flatten())
}

/// Sets (`Some`) or clears (`None`) the owner's verdict on `job_id` and mirrors it into the
/// job's experience rows; a clear restores the verdict the first mark replaced. True on success;
/// a store failure logs WARN and returns false.
pub fn set_feedback(
    conn: &mut Connection,
    job_id: &str,
    value: Option<Feedback>,
    now: f64,
) -> bool {
    let outcome = common::store::write(conn, |tx| {
        let prior: Option<Option<bool>> = tx
            .query_row(
                "SELECT prior_verified FROM owner_feedback WHERE job_id = ?1",
                [job_id],
                |r| r.get(0),
            )
            .optional()?;
        let prior = match prior {
            Some(prior) => prior,
            None => experience_verified(tx, job_id)?,
        };
        tx.execute(
            "INSERT INTO owner_feedback (job_id, value, prior_verified, feedback_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (job_id) DO UPDATE SET value = excluded.value,
                 feedback_at = excluded.feedback_at",
            params![job_id, value.map(Feedback::as_str), prior, now],
        )?;
        let verified = value.map_or(prior, |v| Some(v.verified()));
        write_experience(tx, job_id, verified)
    });
    match outcome {
        Ok(rows) => {
            tracing::info!(job = %job_id, value = value.map_or("cleared", Feedback::as_str), rows, "feedback: experience marked");
            true
        }
        Err(error) => {
            tracing::warn!(job = %job_id, %error, "feedback: not stored");
            false
        }
    }
}

/// The job's current owner verdict, else `None`.
pub fn current_feedback(conn: &Connection, job_id: &str) -> Option<Feedback> {
    conn.query_row(
        "SELECT value FROM owner_feedback WHERE job_id = ?1",
        [job_id],
        |r| r.get::<_, Option<String>>(0),
    )
    .optional()
    .unwrap_or_else(|error| {
        tracing::warn!(job = %job_id, %error, "feedback: lookup failed");
        None
    })
    .flatten()
    .and_then(|v| Feedback::parse(&v))
}

/// After the job's experience row lands (`Feed::after_turn`): a verdict the owner gave before
/// it re-applies over the row, and the row's own verdict becomes the prior a clear restores.
/// True when a verdict was applied.
pub fn reapply(conn: &mut Connection, job_id: &str) -> bool {
    let outcome = common::store::write(conn, |tx| {
        let value: Option<Option<String>> = tx
            .query_row(
                "SELECT value FROM owner_feedback WHERE job_id = ?1",
                [job_id],
                |r| r.get(0),
            )
            .optional()?;
        let Some(value) = value.flatten().and_then(|v| Feedback::parse(&v)) else {
            return Ok(false);
        };
        let prior = experience_verified(tx, job_id)?;
        tx.execute(
            "UPDATE owner_feedback SET prior_verified = ?1 WHERE job_id = ?2",
            params![prior, job_id],
        )?;
        write_experience(tx, job_id, Some(value.verified()))?;
        Ok(true)
    });
    match outcome {
        Ok(applied) => {
            if applied {
                tracing::info!(job = %job_id, "feedback: owner verdict re-applied to the new row");
            }
            applied
        }
        Err(error) => {
            tracing::warn!(job = %job_id, %error, "feedback: re-apply failed");
            false
        }
    }
}

/// One reaction: only the owner's 👍/👎 on a recorded reply counts. Added sets the verdict;
/// removed clears it only when it still matches the removed emoji. Never replies.
pub fn apply_reaction(
    conn: &mut Connection,
    user_id: u64,
    message_id: u64,
    emoji: &str,
    added: bool,
    owner: Option<u64>,
) -> Option<Outcome> {
    let value = feedback_for_reaction(emoji)?;
    let owner = owner.filter(|&o| o != 0);
    if owner != Some(user_id) {
        let reason = if owner.is_none() {
            "owner unset"
        } else {
            "not owner"
        };
        tracing::info!(
            user = user_id,
            message_id = message_id,
            reason,
            "feedback: reaction ignored"
        );
        return None;
    }
    let Some(job_id) = job_for_message(conn, message_id) else {
        tracing::info!(
            message_id = message_id,
            reason = "not a job reply",
            "feedback: reaction ignored"
        );
        return None;
    };
    if added {
        if !set_feedback(conn, &job_id, Some(value), now_s()) {
            return None;
        }
        tracing::info!(job = %job_id, message_id = message_id, value = value.as_str(), "feedback: owner verdict set");
        return Some(Outcome::Set(value));
    }
    if current_feedback(conn, &job_id) == Some(value) && set_feedback(conn, &job_id, None, now_s())
    {
        tracing::info!(job = %job_id, message_id = message_id, "feedback: owner verdict cleared");
        return Some(Outcome::Cleared);
    }
    tracing::info!(job = %job_id, message_id = message_id, reason = "verdict differs", "feedback: removal ignored");
    None
}

/// The gateway side: runs [`apply_reaction`] on the feed's connection off the runtime. No feed
/// (memory off) = nothing to mark.
pub async fn handle_reaction(
    feed: Option<Arc<Feed>>,
    owner: Option<u64>,
    reaction: Reaction,
) -> Option<Outcome> {
    feedback_for_reaction(&reaction.emoji)?;
    let Some(feed) = feed else {
        tracing::warn!(
            message_id = reaction.message,
            reason = "memory feed off",
            "feedback: reaction skipped"
        );
        return None;
    };
    let ran = tokio::task::spawn_blocking(move || {
        feed.queue().with(|c| {
            apply_reaction(
                c,
                reaction.user,
                reaction.message,
                &reaction.emoji,
                reaction.added,
                owner,
            )
        })
    })
    .await;
    ran.unwrap_or_else(|error| {
        tracing::error!(%error, "feedback: reaction task failed");
        None
    })
}
