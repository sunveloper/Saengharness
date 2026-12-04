//! A prompt that names a job id belonging to ANOTHER repo (or an id no record knows) never
//! reaches the backend: the run stops, posts a ✅/❌ card, and the ✅ replays that prompt as a
//! normal turn (owner 2026-11-11). The scope check is [`crate::backends::Backends::held_job`];
//! the ✅ is a row of [`crate::session::SessionStore`]. Doc: `docs/job-hold.md`.

use twilight_model::channel::message::component::{ActionRow, ButtonStyle, Component};
use twilight_model::id::Id;
use twilight_model::id::marker::{ChannelMarker, MessageMarker};

use crate::out::{Error, Message, Out};
use crate::t;

/// The `job_hold` table: one row per held prompt, `approved = 1` once the owner presses ✅.
pub const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS job_hold (
    channel_id INTEGER NOT NULL,
    job_id TEXT NOT NULL,
    prompt TEXT NOT NULL,
    approved INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (channel_id, job_id)
);";

/// Click kind: `saengharness:jobhold:<send|drop>:<channel>:<job id>`. The router's own prefix is
/// what makes a click this bot's (owner 2026-11-11, bug: without it the ✅ was acked and dropped).
pub const KIND: &str = "jobhold";

/// The custom id of one button.
pub fn custom_id(action: &str, channel: u64, job_id: &str) -> String {
    format!("{}{KIND}:{action}:{channel}:{job_id}", crate::cards::PREFIX)
}

/// `(action, channel, job id)` of a click this module owns.
pub fn parse(id: &str) -> Option<(&str, u64, &str)> {
    let rest = id
        .strip_prefix(crate::cards::PREFIX)?
        .strip_prefix(KIND)?
        .strip_prefix(':')?;
    let mut parts = rest.splitn(3, ':');
    let action = parts.next()?;
    // silent-ok: a click id whose channel is not a number is not one of ours (no error to log)
    let channel = parts.next()?.parse().ok()?;
    let job_id = parts.next()?;
    (!job_id.is_empty()).then_some((action, channel, job_id))
}

fn button(label: &str, custom_id: String, style: ButtonStyle) -> Component {
    crate::components::button(custom_id, label, None, style, false)
}

/// Posts the card that stops the turn: which id is out of scope, the owner's own words back,
/// and the two buttons.
pub async fn post(
    out: &Out,
    channel: Id<ChannelMarker>,
    channel_id: u64,
    job_id: &str,
    prompt: &str,
) -> Result<Id<MessageMarker>, Error> {
    let text = t!(
        th: format!(
            "🔒 job `{job_id}` ไม่ใช่ของ repo ของ thread นี้ (หรือไม่มี job นี้อยู่จริง) — ยังไม่ได้ส่งให้ LLM\n> {}",
            excerpt(prompt)
        ),
        en: format!(
            "🔒 job `{job_id}` belongs to another repo (or does not exist) — nothing was sent to the LLM\n> {}",
            excerpt(prompt)
        )
    );
    let message = Message {
        content: text,
        components: components(channel_id, job_id),
        ..Message::default()
    };
    out.send(channel, &message).await
}

/// The card's one action row: the ✅ only. The ✖ every bot message carries already drops the
/// card, so a second "cancel" button says nothing new (owner 2026-11-12).
pub fn components(channel_id: u64, job_id: &str) -> Vec<Component> {
    vec![Component::ActionRow(ActionRow {
        id: None,
        components: vec![button(
            t!(th: "✅ ส่งเลย", en: "✅ Send it"),
            custom_id("send", channel_id, job_id),
            ButtonStyle::Success,
        )],
    })]
}

/// The owner's first 200 characters, on one line, for the card's quote.
pub fn excerpt(prompt: &str) -> String {
    let flat = prompt.split_whitespace().collect::<Vec<_>>().join(" ");
    common::text::clip_with(&flat, 200, "…")
}
