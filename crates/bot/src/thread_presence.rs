//! One place that asks Discord whether a thread is there (P11, docs/designs/thread-settings.md):
//! the only caller of [`Out::channel_state`] and [`Out::threads`]; each site maps the state
//! through the helper whose meaning it needs.

use crate::out::{ChannelState, Error, Out, ThreadInfo};
use twilight_model::id::{Id, marker::ChannelMarker};

/// The thread's state; INFO per lookup, WARN on a failed lookup.
pub async fn presence(out: &Out, channel: Id<ChannelMarker>) -> Result<ChannelState, Error> {
    let state = out.channel_state(channel).await;
    match &state {
        Ok(state) => tracing::info!(
            op = "thread_presence.state",
            channel = channel.get(),
            ?state
        ),
        Err(error) => warn(channel, error),
    }
    state
}

/// [`presence`] for hot paths (outbox drain, narration posts): DEBUG per lookup, WARN on error.
pub async fn presence_quiet(out: &Out, channel: Id<ChannelMarker>) -> Result<ChannelState, Error> {
    let state = out.channel_state(channel).await;
    match &state {
        Ok(state) => {
            tracing::debug!(
                op = "thread_presence.state",
                channel = channel.get(),
                ?state
            );
        }
        Err(error) => warn(channel, error),
    }
    state
}

fn warn(channel: Id<ChannelMarker>, error: &Error) {
    tracing::warn!(op = "thread_presence.state", channel = channel.get(), status = ?error.status(), %error, "thread presence lookup failed");
}

/// The threads Discord lists under `parent`.
pub async fn listed(out: &Out, parent: Id<ChannelMarker>) -> Result<Vec<ThreadInfo>, Error> {
    out.threads(parent).await
}

/// Open: a post lands without unarchiving anything.
pub fn accepts_posts(state: ChannelState) -> bool {
    state == ChannelState::Open
}

/// Archived, locked, deleted or out of reach.
pub fn ended(state: ChannelState) -> bool {
    matches!(state, ChannelState::Closed | ChannelState::Gone)
}

/// Deleted or out of reach (an archived thread is not).
pub fn deleted(state: ChannelState) -> bool {
    state == ChannelState::Gone
}
