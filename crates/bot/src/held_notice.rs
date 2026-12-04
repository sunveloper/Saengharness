//! Post-turn notices folded to one line + a 📄 button (owner 2026-10-19):
//! a long fix prompt or rule report posted at once pushed the backend's answer off
//! screen. [`post`] sends only the headline; the button edits the same message in place to show
//! the body and turns into "ซ่อน". The notice lives in the `cards` table (kind [`KIND`]) for 14
//! days from its last click, so the button works after a restart: the router answers any
//! `saengharness:notice:<32hex>` click through [`click`].
//!
//! Callers (verify gate, rule check) build a [`Notice`] with [`Notice::prompt`] or
//! [`Notice::detail`] and call [`post`] with the bot's `Out` and `Cards`.

use common::clock::secs_f64 as now;

use rusqlite::OptionalExtension;
use serde::{Deserialize, Serialize};
use twilight_model::channel::message::component::{ActionRow, Button, ButtonStyle};
use twilight_model::channel::message::{Component, Embed, EmojiReactionType};
use twilight_model::id::Id;
use twilight_model::id::marker::{ChannelMarker, MessageMarker};

use crate::cards::{Cards, PREFIX, sql_id};
use crate::out::edit_queue::EditQueue;
use crate::out::{
    DISCORD_MAX, Edit, Error, Interaction, Message, MessageRef, Out, chunk_text, embed_parts,
};
use crate::t;

/// The custom id kind and the `cards.kind` of a notice.
pub const KIND: &str = "notice";
pub fn show_prompt() -> &'static str {
    t!(th: "ดู Prompt", en: "Show prompt")
}

pub fn show_detail() -> &'static str {
    t!(th: "ดูรายละเอียด", en: "Show details")
}

pub fn hide() -> &'static str {
    t!(th: "ซ่อน", en: "Hide")
}

/// The reply to a click on a notice no longer stored.
pub fn gone_text() -> &'static str {
    t!(
        th: "ไม่พบรายละเอียดแล้ว (เก็บไว้ 14 วัน)",
        en: "The details are gone (kept for 14 days)"
    )
}
/// A notice is kept this long after its post or last click.
pub const KEEP_DAYS: u64 = 14;
const KEEP_S: f64 = KEEP_DAYS as f64 * 86_400.0;
const SHOWN_EMOJI: &str = "🔼";
const FOLDED_EMOJI: &str = "📄";
const BOX_HEAD: &str = "```text\n";
const BOX_FOOT: &str = "\n```";
/// Discord's embed title limit.
const TITLE_MAX: usize = 256;
/// Below this much room next to the headline the whole body goes in the follow-up messages.
const MIN_FIRST_ROOM: usize = 200;

/// One folded notice and its state, stored as the `cards.state` JSON.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Notice {
    /// 32 lowercase hex chars: the custom id's last part.
    pub id: String,
    pub headline: String,
    pub body: String,
    /// An embed (title = headline, description = body) instead of plain text.
    pub embed: bool,
    /// The button label while folded.
    pub label: String,
    pub color: Option<u32>,
    pub expanded: bool,
    /// Message ids of the body parts past the first, posted while expanded.
    #[serde(default)]
    pub extra: Vec<u64>,
}

impl Notice {
    /// A text notice whose body shows in a copyable ```text box ("ดู Prompt").
    pub fn prompt(headline: &str, body: &str) -> Self {
        Self::new(headline, body, false, show_prompt(), None)
    }

    /// An embed notice whose body is the description ("ดูรายละเอียด").
    pub fn detail(headline: &str, body: &str, color: Option<u32>) -> Self {
        Self::new(headline, body, true, show_detail(), color)
    }

    fn new(headline: &str, body: &str, embed: bool, label: &str, color: Option<u32>) -> Self {
        Self {
            id: new_id(),
            headline: headline.to_owned(),
            body: body.to_owned(),
            embed,
            label: label.to_owned(),
            color,
            expanded: false,
            extra: Vec::new(),
        }
    }

    fn custom_id(&self) -> String {
        format!("{PREFIX}{KIND}:{}", self.id)
    }
}

/// `prompt` in ```text boxes (Discord shows a copy button) of at most `limit` chars each,
/// split by line, never cut. A ``` inside is broken with a zero-width space so it cannot close a
/// box early.
pub fn prompt_boxes(prompt: &str, limit: usize) -> Vec<String> {
    let mut body = prompt.to_owned();
    while body.contains("```") {
        body = body.replace("```", "`\u{200b}``");
    }
    let room = limit.saturating_sub(BOX_HEAD.len() + BOX_FOOT.len()).max(1);
    chunk_text(&body, room)
        .into_iter()
        .map(|part| format!("{BOX_HEAD}{part}{BOX_FOOT}"))
        .collect()
}

/// A notice's current look: the message itself and, when expanded past one message, the rest.
struct View {
    content: String,
    embeds: Vec<Embed>,
    components: Vec<Component>,
    rest: Vec<Message>,
}

fn render(notice: &Notice) -> View {
    let expanded = notice.expanded;
    let button = Component::Button(Button {
        id: None,
        custom_id: Some(notice.custom_id()),
        disabled: false,
        emoji: Some(EmojiReactionType::Unicode {
            name: if expanded { SHOWN_EMOJI } else { FOLDED_EMOJI }.to_owned(),
        }),
        label: Some(if expanded { hide() } else { &notice.label }.to_owned()),
        style: ButtonStyle::Secondary,
        url: None,
        sku_id: None,
    });
    let components = vec![Component::ActionRow(ActionRow {
        id: None,
        components: vec![button],
    })];
    if notice.embed {
        let title: String = notice.headline.chars().take(TITLE_MAX).collect();
        let parts = if expanded {
            embed_parts(&title, &notice.body)
        } else {
            Vec::new()
        };
        let embed = |description: Option<String>| embed(&title, notice.color, description);
        let mut parts = parts.into_iter();
        return View {
            content: String::new(),
            embeds: vec![embed(parts.next())],
            components,
            rest: parts
                .map(|part| Message {
                    embeds: vec![embed(Some(part))],
                    ..Message::default()
                })
                .collect(),
        };
    }
    if !expanded {
        return View {
            content: notice.headline.clone(),
            embeds: Vec::new(),
            components,
            rest: Vec::new(),
        };
    }
    let first_room = DISCORD_MAX.saturating_sub(notice.headline.chars().count() + 1);
    let (content, boxes) = if first_room < MIN_FIRST_ROOM {
        (
            notice.headline.clone(),
            prompt_boxes(&notice.body, DISCORD_MAX),
        )
    } else {
        let mut boxes = prompt_boxes(&notice.body, first_room);
        let first = boxes.remove(0);
        (format!("{}\n{first}", notice.headline), boxes)
    };
    View {
        content,
        embeds: Vec::new(),
        components,
        rest: boxes
            .into_iter()
            .map(|content| Message {
                content,
                ..Message::default()
            })
            .collect(),
    }
}

fn embed(title: &str, color: Option<u32>, description: Option<String>) -> Embed {
    Embed {
        author: None,
        color,
        description,
        fields: Vec::new(),
        footer: None,
        image: None,
        kind: "rich".to_owned(),
        provider: None,
        thumbnail: None,
        timestamp: None,
        title: Some(title.to_owned()),
        url: None,
        video: None,
    }
}

/// Sends `notice` folded to `channel` and stores it; a failed store is logged and the notice
/// stays up, its button then answers [`gone_text`].
pub async fn post(
    out: &Out,
    cards: &Cards,
    channel: Id<ChannelMarker>,
    notice: &Notice,
) -> Result<Id<MessageMarker>, Error> {
    let notice = Notice {
        expanded: false,
        extra: Vec::new(),
        ..notice.clone()
    };
    let view = render(&notice);
    let message = out
        .send(
            channel,
            &Message {
                content: view.content,
                embeds: view.embeds,
                components: view.components,
                ..Message::default()
            },
        )
        .await?;
    tracing::info!(
        id = %notice.id,
        channel = channel.get(),
        message_id = message.get(),
        embed = notice.embed,
        body_chars = notice.body.chars().count(),
        "held notice: posted"
    );
    if let Err(error) = insert(cards, channel, message, &notice) {
        tracing::error!(
            id = %notice.id,
            message_id = message.get(),
            %error,
            "held notice: not recorded; its button will not answer"
        );
    }
    Ok(message)
}

/// A click on a notice button: flips it in place; the body parts past the first message go out
/// as more messages on expand and are deleted on fold. A notice not stored (expired, unknown or
/// malformed id) acks the click and posts [`gone_text`] in the channel.
pub async fn click(
    queue: &EditQueue,
    cards: &Cards,
    interaction: &mut Interaction,
    custom_id: &str,
) {
    let target = interaction.message;
    let id = custom_id
        .strip_prefix(PREFIX)
        .and_then(|rest| rest.strip_prefix(KIND))
        .and_then(|rest| rest.strip_prefix(':'))
        .filter(|id| is_id(id));
    let flipped = match (target, id) {
        (Some(target), Some(id)) => flip(cards, target.message, id),
        _ => Ok(None),
    };
    let mut notice = match flipped {
        Ok(Some(notice)) => notice,
        Ok(None) => return gone(queue.out(), interaction, custom_id).await,
        Err(error) => {
            tracing::error!(%error, custom_id, "held notice: toggle failed");
            ack(queue.out(), interaction).await;
            return;
        }
    };
    let Some(target) = target else { return };
    let stale = std::mem::take(&mut notice.extra);
    let view = render(&notice);
    let edit = Edit {
        content: Some(view.content),
        embeds: Some(view.embeds),
        components: Some(view.components),
        ..Edit::default()
    };
    queue.respond_edit(interaction, edit).await;
    let out = queue.out();
    for id in stale {
        let message = MessageRef {
            channel: target.channel,
            message: Id::new(id),
        };
        if let Err(error) = out.delete(message).await {
            tracing::warn!(%error, status = ?error.status(), message_id = id, "held notice: part delete failed");
        }
    }
    for part in &view.rest {
        match out.send(target.channel, part).await {
            Ok(id) => notice.extra.push(id.get()),
            Err(error) => {
                tracing::warn!(%error, status = ?error.status(), "held notice: part send failed");
                break;
            }
        }
    }
    if let Err(error) = save(cards, target.message, &notice) {
        tracing::error!(%error, id = %notice.id, "held notice: parts not recorded");
    }
    tracing::info!(
        id = %notice.id,
        message_id = target.message.get(),
        expanded = notice.expanded,
        parts = notice.extra.len(),
        "held notice: toggled"
    );
}

async fn gone(out: &Out, interaction: &mut Interaction, custom_id: &str) {
    tracing::warn!(
        custom_id,
        reason = "expired or unknown",
        "held notice: gone"
    );
    ack(out, interaction).await;
    let Some(target) = interaction.message else {
        return;
    };
    let reply = Message {
        content: gone_text().to_owned(),
        ..Message::default()
    };
    if let Err(error) = out.send(target.channel, &reply).await {
        tracing::warn!(%error, status = ?error.status(), "held notice: gone reply not sent");
    }
}

async fn ack(out: &Out, interaction: &mut Interaction) {
    match out.defer_update(interaction).await {
        Ok(()) => interaction.acknowledged = true,
        Err(error) => tracing::debug!(%error, "held notice: click ack failed"),
    }
}

/// Hex ids only: the id comes from a custom id anyone's client can send.
fn is_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn new_id() -> String {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).expect("OS random source");
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn insert(
    cards: &Cards,
    channel: Id<ChannelMarker>,
    message: Id<MessageMarker>,
    notice: &Notice,
) -> rusqlite::Result<()> {
    let channel = sql_id(channel.get())?;
    let message = sql_id(message.get())?;
    let state = state_json(notice)?;
    let now = now();
    common::store::write(&mut cards.conn(), |tx| {
        tx.execute("DELETE FROM cards WHERE expires_at <= ?1", [now])?;
        tx.execute(
            "INSERT INTO cards (kind, channel_id, message_id, state, created_at, expires_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            (KIND, channel, message, &state, now, now + KEEP_S),
        )?;
        Ok(())
    })
}

/// Flips the stored notice `id` on `message` and renews its 14 days; None when there is no
/// such live notice.
fn flip(cards: &Cards, message: Id<MessageMarker>, id: &str) -> rusqlite::Result<Option<Notice>> {
    let message = sql_id(message.get())?;
    let now = now();
    common::store::write(&mut cards.conn(), |tx| {
        let state: Option<String> = tx
            .query_row(
                "SELECT state FROM cards WHERE message_id = ?1 AND kind = ?2
                 AND (expires_at IS NULL OR expires_at > ?3)",
                (message, KIND, now),
                |row| row.get(0),
            )
            .optional()?;
        let Some(mut notice) = state.and_then(|s| serde_json::from_str::<Notice>(&s).ok()) else {
            return Ok(None);
        };
        if notice.id != id {
            return Ok(None);
        }
        notice.expanded = !notice.expanded;
        tx.execute(
            "UPDATE cards SET state = ?2, expires_at = ?3 WHERE message_id = ?1",
            (message, state_json(&notice)?, now + KEEP_S),
        )?;
        Ok(Some(notice))
    })
}

fn save(cards: &Cards, message: Id<MessageMarker>, notice: &Notice) -> rusqlite::Result<()> {
    let message = sql_id(message.get())?;
    let state = state_json(notice)?;
    common::store::write(&mut cards.conn(), |tx| {
        tx.execute(
            "UPDATE cards SET state = ?2 WHERE message_id = ?1 AND kind = ?3",
            (message, &state, KIND),
        )?;
        Ok(())
    })
}

fn state_json(notice: &Notice) -> rusqlite::Result<String> {
    serde_json::to_string(notice)
        .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))
}
