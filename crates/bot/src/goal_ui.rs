//! The goal card (M6.4): the owner's surface for a repo goal — confirm a proposal, tick
//! acceptance items, discard the goal.
//!
//! Every render reads [`Goals::get`] (the one resolver the per-turn inject block also reads), so
//! the card never drifts from what a marker, another card or a restart wrote. Custom ids are
//! `saengharness:goal:<confirm|discard|tick>:<repo slug>`: stateless, they route for any stored repo
//! after a restart. Doc: `docs/goal.md`.

use twilight_model::channel::message::component::{ButtonStyle, SelectMenuOption};
use twilight_model::channel::message::embed::{EmbedField, EmbedFooter};
use twilight_model::channel::message::{Component, Embed};
use twilight_model::id::Id;
use twilight_model::id::marker::{ChannelMarker, MessageMarker};

use crate::cards::PREFIX;
use crate::goal::{Goal, Goals, Status};
use crate::out::{DeleteButton, Edit, Message, MessageRef, Out};
use crate::t;
/// A goal card click's result: `error` goes to the channel, `card` replaces the card, `start` is
/// the turn the confirm press begins (the loop's first step; the router sends it).
pub struct Click {
    pub error: Option<String>,
    pub card: Message,
    pub start: Option<String>,
    /// The goal's repo key (for [`start_dropped`] when `start` cannot be queued).
    pub key: Option<String>,
}

/// The loop's first turn could not be queued (`!goal go` or the confirm press): turn the loop
/// back off so the card and replies stop saying it runs, and return the notice (ROADMAP §2).
pub fn start_dropped(goals: &Goals, key: &str) -> String {
    match goals.stop_loop(key) {
        Ok(stopped) => {
            tracing::warn!(
                repo = key,
                stopped,
                "goal: first turn dropped, loop stopped"
            );
        }
        Err(error) => {
            tracing::error!(repo = key, %error, "goal: first turn dropped, loop stop failed");
        }
    }
    t!(
        th: "⚠️ เริ่ม turn แรกของ goal ไม่ได้ — ปิด loop แล้ว ลอง `!goal go` อีกครั้ง".to_owned(),
        en: "⚠️ The goal's first turn could not start — the loop is off again; try `!goal go`".to_owned()
    )
}

/// Queue a bot-typed goal turn (`GOAL_START_PROMPT` for the loop, `GOAL_DRAFT_PROMPT` for a
/// draft) through the job side; false = no job side took it (logged). The one route of the
/// confirm press and `!goal go` (ROADMAP §5.2).
pub fn start_turn(
    jobs: Option<&dyn crate::dispatch::commands::JobControl>,
    channel: Id<ChannelMarker>,
    prompt: &str,
) -> bool {
    // A draft turn writes the goal; only the loop's own turns get the loop policy.
    let draft = prompt == crate::goal::GOAL_DRAFT_PROMPT;
    let kind = if draft {
        crate::dispatch::TurnKind::Bot
    } else {
        crate::dispatch::TurnKind::GoalLoop
    };
    let job = crate::dispatch::Job::synthetic(channel, prompt, kind);
    match jobs.and_then(|jobs| jobs.start_watched(job)) {
        Some((id, _rx)) => {
            // The receiver is dropped on purpose: the job flow posts the answer itself.
            tracing::info!(channel = channel.get(), job = %id, draft, "goal: turn queued");
            true
        }
        None => {
            tracing::warn!(
                channel = channel.get(),
                wired = jobs.is_some(),
                reason = "job not started",
                "goal: turn dropped"
            );
            false
        }
    }
}

/// The loop's first turn (the confirm press, `!goal go`): queued, or — when it cannot be — the
/// loop goes back off, the card repaints and the returned notice is for the thread (ROADMAP §2).
pub async fn first_turn(
    jobs: Option<&dyn crate::dispatch::commands::JobControl>,
    goals: &std::sync::Arc<Goals>,
    out: &Out,
    channel: Id<ChannelMarker>,
    key: &str,
) -> Option<String> {
    // ROADMAP §2: the thread that starts the loop owns it.
    let owner = {
        let (goals, key) = (goals.clone(), key.to_owned());
        let cid = channel.get();
        move || goals.set_loop_channel(&key, cid)
    };
    match tokio::task::spawn_blocking(owner).await {
        Ok(Ok(_)) => {}
        Ok(Err(error)) => {
            tracing::error!(channel = channel.get(), repo = key, %error, reason = "first finisher claims it", "goal: loop owner not stored");
        }
        Err(error) => {
            tracing::error!(channel = channel.get(), repo = key, %error, "goal: loop owner task failed");
        }
    }
    if start_turn(jobs, channel, crate::goal::GOAL_START_PROMPT) {
        return None;
    }
    let stop = {
        let (goals, key) = (goals.clone(), key.to_owned());
        move || start_dropped(&goals, &key)
    };
    let notice = tokio::task::spawn_blocking(stop)
        .await
        .unwrap_or_else(|error| {
            tracing::error!(channel = channel.get(), %error, "goal: stop task failed");
            String::new()
        });
    post_card(goals, out, channel, key).await;
    (!notice.is_empty()).then_some(notice)
}

pub const KIND: &str = "goal";
/// Discord limits: embed field value 1024 chars, select option label 100 chars.
const FIELD_MAX: usize = 1024;
const OPTION_LABEL_MAX: usize = 100;
const TITLE: &str = "🎯 Repo goal";
const GOLD: u32 = 0xF1C40F;
const GREEN: u32 = 0x2ECC71;
const BLURPLE: u32 = 0x5865F2;
const DARK_GREY: u32 = 0x607D8B;

fn footer() -> &'static str {
    t!(
        th: "แก้: `!goal edit a1 <ข้อความ>` · `!goal rm a1` · `!goal add <ข้อ>` · `!goal boundary <ขอบเขต>` · \
                `!goal draft` (ให้ backend ร่าง acceptance) · ติ๊ก acceptance จากเมนูด้านล่าง",
        en: "Edit: `!goal edit a1 <text>` · `!goal rm a1` · `!goal add <item>` · `!goal boundary <text>` · \
                `!goal draft` (the backend drafts the items) · tick acceptance items from the menu below"
    )
}

/// Filesystem- and id-safe name for a repo key: runs outside
/// `[a-z0-9._-]` fold to `-`, ends trimmed, at most 60 chars, then `-` + 8 hex of sha1(key) so
/// keys that normalise alike stay apart. At most 69 chars.
pub fn repo_slug(repo_key: &str) -> String {
    let lowered = repo_key.trim().to_lowercase();
    let (mut safe, mut in_run) = (String::new(), false);
    for c in lowered.chars() {
        let ok = c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-');
        if ok {
            safe.push(c);
        } else if !in_run {
            safe.push('-');
        }
        in_run = !ok;
    }
    let safe: String = safe
        .trim_matches(|c| matches!(c, '-' | '.' | ' '))
        .chars()
        .take(60)
        .collect();
    let safe = safe.trim_end_matches(['.', ' ']);
    let digest = sha1_smol::Sha1::from(lowered.as_bytes())
        .digest()
        .to_string();
    let safe = if safe.is_empty() { "repo" } else { safe };
    format!("{safe}-{}", &digest[..8])
}

fn custom_id(action: &str, repo_key: &str) -> String {
    format!("{PREFIX}{KIND}:{action}:{}", repo_slug(repo_key))
}

/// The สถานะ value both the card and the `!goal` reply render (one label per status).
pub fn status_label(status: Status) -> &'static str {
    match status {
        Status::Proposed => t!(th: "🟡 รอยืนยัน", en: "🟡 awaiting confirmation"),
        Status::Active => "🟢 active",
        Status::Done => t!(th: "✅ เสร็จครบ", en: "✅ all done"),
    }
}

/// The 🔁 value the card and the `!goal` reply both render: one label for the loop state.
pub fn loop_label(goal: &Goal) -> String {
    if goal.loop_on {
        crate::t!(
            th: format!("🔁 ต่อเนื่อง {}/{} รอบ", goal.continuations, goal.cap_text()),
            en: format!("🔁 looping {}/{}", goal.continuations, goal.cap_text())
        )
    } else {
        crate::t!(th: "⏹ ปิดอยู่".to_owned(), en: "⏹ off".to_owned())
    }
}

fn field(name: &str, value: String, inline: bool) -> EmbedField {
    EmbedField {
        inline,
        name: name.to_owned(),
        value,
    }
}

/// The card embed; dark grey "no goal" once it was discarded or is gone.
pub fn card_embed(goal: Option<&Goal>) -> Embed {
    let mut embed = Embed {
        author: None,
        color: Some(DARK_GREY),
        description: Some(t!(th: "ไม่มี goal แล้ว (ถูกทิ้ง)", en: "No goal left (discarded)").to_owned()),
        fields: Vec::new(),
        footer: None,
        image: None,
        kind: "rich".to_owned(),
        provider: None,
        thumbnail: None,
        timestamp: None,
        title: Some(TITLE.to_owned()),
        url: None,
        video: None,
    };
    let Some(goal) = goal else {
        return embed;
    };
    embed.color = Some(match goal.status {
        Status::Proposed => GOLD,
        Status::Active => GREEN,
        Status::Done => BLURPLE,
    });
    embed.description = Some(goal.objective.clone());
    embed.fields.push(field(
        t!(th: "สถานะ", en: "Status"),
        status_label(goal.status).to_owned(),
        true,
    ));
    embed.fields.push(field("🔁 loop", loop_label(goal), true));
    if !goal.boundary.is_empty() {
        // Stored boundary is capped at 500 chars, under the field limit.
        embed.fields.push(field(
            t!(th: "ขอบเขต (ห้ามแตะ)", en: "Boundary (do not touch)"),
            goal.boundary.clone(),
            false,
        ));
    }
    if !goal.acceptance.is_empty() {
        let met = goal.acceptance.iter().filter(|a| a.met).count();
        let name = format!("Acceptance ({met}/{})", goal.acceptance.len());
        // Split over fields at line ends, never cut (items are capped at 300 chars each).
        let mut chunks: Vec<String> = vec![String::new()];
        for a in &goal.acceptance {
            let line = item_line(a);
            let last = chunks.last_mut().expect("one chunk");
            if !last.is_empty() && last.chars().count() + 1 + line.chars().count() > FIELD_MAX {
                chunks.push(line);
            } else {
                if !last.is_empty() {
                    last.push('\n');
                }
                last.push_str(&line);
            }
        }
        for (i, chunk) in chunks.into_iter().enumerate() {
            embed
                .fields
                .push(field(if i == 0 { &name } else { "\u{200b}" }, chunk, false));
        }
    }
    embed.footer = Some(EmbedFooter {
        icon_url: None,
        proxy_icon_url: None,
        text: footer().to_owned(),
    });
    embed
}

/// One acceptance line, the same on the card and in the `!goal` reply: tick, id, text, and an
/// open item's last reported progress (owner 2026-11-19).
fn item_line(a: &crate::goal::Item) -> String {
    let mark = if a.met { "☑" } else { "☐" };
    match a.progress.as_deref().filter(|_| !a.met) {
        Some(p) => format!("{mark} `{}` {} — 📈 {p}", a.id, a.text),
        None => format!("{mark} `{}` {}", a.id, a.text),
    }
}

/// The `!goal` reply: the card's resolver render as plain text. No buttons, so the command
/// never stacks a second goal card next to the stored one.
pub fn reply_text(goal: &Goal) -> String {
    let mut lines = vec![
        format!("**{}**", TITLE),
        crate::t!(
            th: format!("สถานะ: {}", status_label(goal.status)),
            en: format!("Status: {}", status_label(goal.status))
        ),
        format!("Loop: {}", loop_label(goal)),
        format!("Objective: {}", goal.objective),
    ];
    if !goal.boundary.is_empty() {
        lines.push(crate::t!(
            th: format!("ขอบเขต (ห้ามแตะ): {}", goal.boundary),
            en: format!("Boundary (do not touch): {}", goal.boundary)
        ));
    }
    if !goal.acceptance.is_empty() {
        let met = goal.acceptance.iter().filter(|a| a.met).count();
        lines.push(format!("Acceptance ({met}/{}):", goal.acceptance.len()));
        lines.extend(goal.acceptance.iter().map(item_line));
    }
    lines.join("\n")
}

fn button(label: &str, emoji: &str, style: ButtonStyle, custom_id: String) -> Component {
    crate::components::button(custom_id, label, Some(emoji), style, false)
}

use crate::components::row;

/// Row 1: confirm (proposals only) + discard; row 2: the tick select (only with items). No goal,
/// no components.
pub fn card_components(goal: Option<&Goal>) -> Vec<Component> {
    let Some(goal) = goal else {
        return Vec::new();
    };
    let key = goal.repo_key.as_str();
    let mut buttons = Vec::new();
    if goal.status == Status::Proposed {
        buttons.push(button(
            t!(th: "ยืนยัน goal", en: "Confirm goal"),
            "✅",
            ButtonStyle::Success,
            custom_id("confirm", key),
        ));
    }
    buttons.push(button(
        t!(th: "ทิ้ง goal", en: "Discard goal"),
        "✖",
        ButtonStyle::Danger,
        custom_id("discard", key),
    ));
    let mut rows = vec![row(buttons)];
    if !goal.acceptance.is_empty() {
        let options = goal
            .acceptance
            .iter()
            .map(|a| SelectMenuOption {
                default: a.met,
                description: None,
                emoji: None,
                // ponytail: Discord's hard 100-char option label; the embed keeps the full text.
                label: format!("{}: {}", a.id, a.text)
                    .chars()
                    .take(OPTION_LABEL_MAX)
                    .collect(),
                value: a.id.clone(),
            })
            .collect();
        rows.push(row(vec![crate::components::multi_select(
            custom_id("tick", key),
            t!(
                th: "ติ๊ก acceptance ที่ผ่านแล้ว...",
                en: "Tick the acceptance items that passed..."
            )
            .to_owned(),
            options,
        )]));
    }
    rows
}

fn render(goal: Option<&Goal>) -> Message {
    Message {
        embeds: vec![card_embed(goal)],
        components: card_components(goal),
        delete_button: DeleteButton::Never,
        ..Message::default()
    }
}

/// The card of `repo_key`'s goal as of now (no ✖ delete: it is an excluded card).
pub fn card(goals: &Goals, repo_key: &str) -> Message {
    render(goals.get(repo_key).as_ref())
}

/// A card click; `None` = not a goal card id. The slug resolves against the stored repos; a
/// slug with no goal left repaints the "no goal" card.
pub fn click(goals: &Goals, custom_id: &str, values: &[String]) -> Option<Click> {
    let rest = custom_id
        .strip_prefix(PREFIX)?
        .strip_prefix(KIND)?
        .strip_prefix(':')?;
    let (action, slug) = rest.split_once(':')?;
    if !matches!(action, "confirm" | "discard" | "tick") {
        return None;
    }
    let Some(key) = goals.repo_keys().into_iter().find(|k| repo_slug(k) == slug) else {
        tracing::info!(action, slug, "goal: card click on a goal that is gone");
        return Some(Click {
            key: None,
            start: None,
            error: None,
            card: render(None),
        });
    };
    let (result, start) = match action {
        "confirm" => {
            // Confirming starts the loop (Antigravity `/goal`): activate, then the first turn.
            let started = goals.activate(&key).and_then(|goal| match goal {
                Some(g) if g.status == Status::Active => goals.start_loop(&key),
                _ => Ok(None),
            });
            let start = started
                .as_ref()
                .ok()
                .and_then(Option::as_ref)
                .map(|_| crate::goal::GOAL_START_PROMPT.to_owned());
            // Confirmed but nothing to verify: say how to add items instead of a silent card.
            let bare = goals
                .get(&key)
                .is_some_and(|g| g.status == Status::Active && g.acceptance.is_empty());
            if bare {
                tracing::info!(
                    repo = key,
                    reason = "no acceptance items",
                    "goal: loop not started"
                );
                return Some(Click {
                    key: Some(key.clone()),
                    start: None,
                    error: Some(crate::goal::loop_needs_items_text()),
                    card: card(goals, &key),
                });
            }
            (started.map(drop), start)
        }
        "discard" => (goals.clear(&key, "discarded").map(drop), None),
        _ => (tick(goals, &key, values), None),
    };
    tracing::info!(repo = key, action, ok = result.is_ok(), "goal: card click");
    Some(Click {
        start,
        error: result.err().map(|e| format!("❌ {e}")),
        card: card(goals, &key),
        key: Some(key),
    })
}

/// The select lists every item, so its values ARE the met set.
fn tick(goals: &Goals, key: &str, values: &[String]) -> rusqlite::Result<()> {
    let Some(goal) = goals.get(key) else {
        return Ok(());
    };
    let (chosen, rest): (Vec<String>, Vec<String>) = goal
        .acceptance
        .into_iter()
        .map(|a| a.id)
        .partition(|id| values.contains(id));
    goals.set_met(key, &chosen, true)?;
    goals.set_met(key, &rest, false)?;
    Ok(())
}

/// Repaints this repo's card in `channel`, or posts a new one. Edits in place only when the
/// stored card lives in this same channel and the edit lands; a card deleted, or in another
/// thread, gets a fresh card here and the reference moves with it. Failures are logged; `false`
/// = no card is showing (no goal, or the send failed).
// ponytail: the SQLite reads/writes run on the async worker, one small row each; move them to
// `spawn_blocking` if a turn ever posts many cards.
pub async fn post_card(
    goals: &Goals,
    out: &Out,
    channel: Id<ChannelMarker>,
    repo_key: &str,
) -> bool {
    let Some(goal) = goals.get(repo_key) else {
        return false;
    };
    let message = render(Some(&goal));
    if let Some(card) = goal.card.filter(|c| c.channel_id == channel.get())
        && let Some(message_id) = Id::<MessageMarker>::new_checked(card.message_id)
    {
        let edit = Edit {
            embeds: Some(message.embeds.clone()),
            components: Some(message.components.clone()),
            delete_button: DeleteButton::Never,
            ..Edit::default()
        };
        let target = MessageRef {
            channel,
            message: message_id,
        };
        match out.edit(target, &edit).await {
            Ok(()) => {
                tracing::info!(
                    repo = repo_key,
                    message_id = card.message_id,
                    "goal: card edited"
                );
                return true;
            }
            Err(error) => {
                tracing::warn!(repo = repo_key, %error, "goal: card edit failed, reposting")
            }
        }
    }
    match out.send(channel, &message).await {
        Ok(sent) => {
            tracing::info!(
                repo = repo_key,
                channel = channel.get(),
                message_id = sent.get(),
                "goal: card sent"
            );
            if let Err(error) = goals.set_card_ref(repo_key, channel.get(), sent.get()) {
                tracing::error!(repo = repo_key, %error, "goal: card ref not stored");
            }
            true
        }
        Err(error) => {
            tracing::warn!(repo = repo_key, %error, "goal: card not sent");
            false
        }
    }
}
