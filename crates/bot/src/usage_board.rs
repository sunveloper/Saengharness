//! The Discord half of the usage dashboard (docs/claude-accounts.md#usage-dashboard):
//! `!usagedash post`, the 5-min edit loop on the one saved message and the edit both it and the
//! Refresh button finish with. The sync core (snapshot, signature, state) is
//! [`crate::claude::usage::dashboard`].

use common::config::keys::{self, StrKey};
use std::sync::{Arc, OnceLock, PoisonError};
use std::time::Duration;

use twilight_model::channel::message::Embed;
use twilight_model::id::Id;
use twilight_model::id::marker::ChannelMarker;

use crate::claude::usage::dashboard::{self, EditError, RefreshStep, load_state};
use crate::dispatch::commands::UsageBoard;
use crate::out::{self, Edit, Message, MessageRef, Out};
use crate::t;

pub const CHANNEL_KEY: StrKey = keys::SAENGHARNESS_USAGE_DASHBOARD_CHANNEL_ID;

fn not_started() -> &'static str {
    t!(th: "dashboard ยังไม่เริ่ม", en: "The dashboard has not started")
}

fn url(channel: u64, message: u64) -> String {
    format!("<#{channel}> (message {message})")
}

fn target(channel: u64, message: u64) -> Option<MessageRef> {
    Some(MessageRef {
        channel: Id::new_checked(channel)?,
        message: Id::new_checked(message)?,
    })
}

/// Runs `f` on the dashboard and its connection off the async thread (the snapshot fetches).
async fn with_dash<T: Send + 'static>(
    board: &Arc<UsageBoard>,
    f: impl FnOnce(&mut dashboard::UsageDashboard, &rusqlite::Connection) -> T + Send + 'static,
) -> Option<T> {
    let board = board.clone();
    let done = tokio::task::spawn_blocking(move || {
        let dash = board.dash.as_ref()?;
        let mut dash = dash.lock().unwrap_or_else(PoisonError::into_inner);
        let conn = board.conn.conn();
        Some(f(&mut dash, &conn))
    })
    .await;
    done.unwrap_or_else(|error| {
        tracing::error!(%error, "usage-board: dashboard task failed");
        None
    })
}

/// `!usagedash post`: the saved card still there = say so; gone (404) or none = send a new card
/// to the dashboard channel and save it. Returns the reply.
pub async fn post(board: &Arc<UsageBoard>, out: &Out, label: Option<String>) -> String {
    let Some(channel) = board.channel.and_then(Id::<ChannelMarker>::new_checked) else {
        tracing::warn!(reason = "no dashboard channel", "usage-board: post skipped");
        return not_started().to_owned();
    };
    let Some(saved) = with_dash(board, |dash, conn| dash.post_target(conn)).await else {
        return not_started().to_owned();
    };
    if let Some((ch, msg)) = saved
        && let Some(saved) = target(ch, msg)
    {
        match out.channel_message(saved).await {
            Ok(()) => {
                tracing::info!(message_id = msg, outcome = "exists", "usage-board: post");
                return dashboard::post_exists_text(&url(ch, msg));
            }
            Err(error) if error.status() == Some(404) => {
                tracing::info!(
                    message_id = msg,
                    reason = "saved card gone",
                    "usage-board: reposting"
                );
            }
            Err(error) => {
                tracing::warn!(%error, outcome = "check failed", "usage-board: post");
                return dashboard::post_check_failed_text(&error.to_string());
            }
        }
    }
    let Some(embed) = with_dash(board, move |dash, _| dash.embed(true, label.as_deref())).await
    else {
        return not_started().to_owned();
    };
    let message = Message {
        embeds: vec![embed.clone()],
        components: dashboard::components(),
        delete_button: out::DeleteButton::Never,
        ..Message::default()
    };
    let id = match out.send(channel, &message).await {
        Ok(id) => id.get(),
        Err(error) => {
            tracing::warn!(%error, outcome = "send failed", "usage-board: post");
            return dashboard::post_failed_text(&error.to_string());
        }
    };
    let ch = channel.get();
    let link = url(ch, id);
    let saved = with_dash(board, move |dash, conn| {
        dash.posted(conn, ch, id, &embed, &link)
    })
    .await;
    match saved {
        Some(Ok(reply)) => reply,
        Some(Err(error)) => {
            tracing::error!(%error, "usage-board: posted card not saved");
            dashboard::post_failed_text(&error.to_string())
        }
        None => not_started().to_owned(),
    }
}

/// One refresh (the loop: `force` false; the Refresh button runs its own claim first):
/// `unset` | `missing` | `unchanged` | `edited` | `error`.
pub async fn refresh(
    board: &Arc<UsageBoard>,
    out: &Out,
    label: Option<String>,
    force: bool,
    owner: Option<u64>,
    main: Option<Id<ChannelMarker>>,
) -> &'static str {
    let step = with_dash(board, move |dash, conn| {
        dash.begin_refresh(conn, label.as_deref(), force)
    })
    .await;
    match step {
        None => "error",
        Some(RefreshStep::Done(result)) => result,
        Some(RefreshStep::Edit {
            channel_id,
            message_id,
            embed,
        }) => finish(board, out, channel_id, message_id, embed, owner, main).await,
    }
}

/// Step 2 of a refresh: edit the card, record the result; a 404 sends the once-only notice to
/// `main` (owner pinged) and, once sent, stops further edits until `!usagedash post`.
pub async fn finish(
    board: &Arc<UsageBoard>,
    out: &Out,
    channel_id: u64,
    message_id: u64,
    embed: Embed,
    owner: Option<u64>,
    main: Option<Id<ChannelMarker>>,
) -> &'static str {
    let Some(card) = target(channel_id, message_id) else {
        tracing::warn!(
            channel_id,
            message_id,
            reason = "zero id",
            "usage-board: edit skipped"
        );
        return "error";
    };
    let edit = Edit {
        embeds: Some(vec![embed.clone()]),
        components: Some(dashboard::components()),
        delete_button: out::DeleteButton::Never,
        ..Edit::default()
    };
    let sent = out
        .edit(card, &edit)
        .await
        .map_err(|error| match error.status() {
            Some(404) => EditError::NotFound,
            _ => EditError::Other(error.to_string()),
        });
    let result = with_dash(board, move |dash, _| {
        dash.end_refresh(message_id, &embed, sent)
    })
    .await
    .unwrap_or("error");
    if result == "missing" {
        notify_missing(board, out, owner, main).await;
    }
    result
}

async fn notify_missing(
    board: &Arc<UsageBoard>,
    out: &Out,
    owner: Option<u64>,
    main: Option<Id<ChannelMarker>>,
) {
    let state = load_state(&board.conn.conn());
    let Some(state) = state.filter(|s| !s.missing_notified) else {
        return;
    };
    if let Some(main) = main {
        let text = dashboard::missing_text(owner, &state);
        for part in out::chunk_text(&text, out::DISCORD_MAX) {
            let message = Message {
                content: part,
                ..Message::default()
            };
            if let Err(error) = out.send(main, &message).await {
                tracing::warn!(%error, "usage-board: missing notice not sent; retry next cycle");
                return;
            }
        }
    } else {
        tracing::warn!(
            reason = "no main channel",
            "usage-board: missing notice skipped"
        );
    }
    if let Some(dash) = &board.dash {
        let dash = dash.lock().unwrap_or_else(PoisonError::into_inner);
        if let Err(error) = dash.mark_missing_notified(&board.conn.conn()) {
            tracing::error!(%error, "usage-board: missing flag not saved");
        }
    }
}

/// The edit loop: refresh every [`dashboard::REFRESH_INTERVAL_S`] once `out` is set (the
/// commands closure fills it). `label` = the resolved account label per cycle.
pub async fn run_loop(
    board: Arc<UsageBoard>,
    out: Arc<OnceLock<Out>>,
    label: impl Fn() -> Option<String> + Send,
    owner: Option<u64>,
    main: Option<Id<ChannelMarker>>,
) {
    let out = loop {
        if let Some(out) = out.get() {
            break out.clone();
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    };
    tracing::info!(
        channel = ?board.channel,
        every_s = dashboard::REFRESH_INTERVAL_S,
        "usage-board: loop on"
    );
    loop {
        let result = refresh(&board, &out, label(), false, owner, main).await;
        tracing::debug!(outcome = result, "usage-board: cycle");
        tokio::time::sleep(Duration::from_secs(dashboard::REFRESH_INTERVAL_S)).await;
    }
}
