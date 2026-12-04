//! Gateway catch-up (owner 2026-11-02, gate B): Discord does not replay MESSAGE_CREATE missed
//! while the gateway was down (2026-11-02 02:41-02:43: five failed reconnects, the owner's
//! messages lost). The bot keeps, per channel it heard, the newest message id; after a
//! reconnect (READY again, or RESUMED) it reads each channel's messages after that id over REST
//! and feeds them to the normal message path, oldest first. `Seen` in dispatch drops any the
//! gateway did deliver. Doc: docs/lifecycle.md#catch-up.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

use twilight_model::id::Id;
use twilight_model::id::marker::{ChannelMarker, MessageMarker};

/// Messages read per channel per catch-up (one REST page).
pub const PAGE: u16 = 50;

/// Newest message id per channel the bot heard (any author).
#[derive(Debug, Default)]
pub struct Marks(Mutex<HashMap<Id<ChannelMarker>, Id<MessageMarker>>>);

impl Marks {
    /// Records `message` in `channel` when it is newer than the mark.
    pub fn note(&self, channel: Id<ChannelMarker>, message: Id<MessageMarker>) {
        let mut marks = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let mark = marks.entry(channel).or_insert(message);
        if message > *mark {
            *mark = message;
        }
    }

    /// Every (channel, mark), by channel id.
    pub fn all(&self) -> Vec<(Id<ChannelMarker>, Id<MessageMarker>)> {
        let marks = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let mut all: Vec<_> = marks.iter().map(|(c, m)| (*c, *m)).collect();
        all.sort();
        all
    }
}

/// The snowflake of unix millisecond `ms` (a mark for "now" before any message was heard).
pub fn snowflake_at(ms: u64) -> Id<MessageMarker> {
    const DISCORD_EPOCH_MS: u64 = 1_420_070_400_000;
    Id::new((ms.saturating_sub(DISCORD_EPOCH_MS) << 22).max(1))
}
