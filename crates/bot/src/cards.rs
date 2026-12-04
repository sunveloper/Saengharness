//! Cards the bot posts and answers: the ActionCard (ask_user question, follow-up chips) and the
//! `cards` table that knows each one by message id.

use common::store::Db;
use std::sync::MutexGuard;
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, OptionalExtension};
use serde_json::{Map, Value, json};
use twilight_model::channel::message::component::{
    ActionRow, Button, ButtonStyle, Container, SelectMenu, SelectMenuOption, SelectMenuType,
    TextDisplay,
};
use twilight_model::channel::message::{Component, Embed, EmojiReactionType};
use twilight_model::id::Id;
use twilight_model::id::marker::{ChannelMarker, MessageMarker};

use crate::out::{
    DELETE_CUSTOM_ID, DeleteButton, Error, Message, Out, chunk_text, text_display_parts,
};
use crate::t;

pub const ASK_ACCENT: u32 = 0xE6_7E_22;
pub const FOLLOWUPS_ACCENT: u32 = 0x58_65_F2;
/// Starts the custom id of every component the bot posts.
pub const PREFIX: &str = "saengharness:";
/// The follow-up card's multi-select: `saengharness:followup:multi`; its values are positions.
pub const MULTI: &str = "multi";
const BUTTON_LIMIT: usize = 12;

/// Opens the ask_user block appended to a plain-text answer.
pub fn ask_block_header() -> &'static str {
    t!(th: "❓ **Anvil ถามกลับ:**", en: "❓ **Anvil asks:**")
}

pub fn followups_header() -> &'static str {
    t!(th: "### 💡 ขั้นต่อไปที่แนะนำ", en: "### 💡 Suggested next steps")
}

/// Last line of the ask card, under its buttons.
pub fn ask_footer() -> &'static str {
    t!(th: "-# กดตัวเลือก หรือพิมพ์ตอบในเธรดนี้", en: "-# Pick an option, or type an answer in this thread")
}

/// Last line of the follow-up card, under its select.
pub fn followups_footer() -> &'static str {
    t!(
        th: "-# กดตัวอักษรเพื่อทำข้อเดียว หรือเลือกหลายข้อในเมนู",
        en: "-# Press a letter for one step, or pick several in the menu"
    )
}

fn ask_title() -> &'static str {
    t!(th: "### ❓ Anvil ถามกลับ", en: "### ❓ Anvil asks")
}

fn answer_hint() -> &'static str {
    t!(
        th: "_ตอบได้ 2 ทาง: กดปุ่มเลือกข้างล่าง หรือพิมพ์คำตอบเองในเธรด — คำตอบจะถูกส่งต่อให้ Anvil ในรอบถัดไป_",
        en: "_Two ways to answer: press an option below, or type your own answer in the thread — it goes to Anvil in the next turn_"
    )
}

fn multi_placeholder() -> &'static str {
    t!(th: "เลือกหลายข้อ แล้วทำต่อกันจนครบ", en: "Pick several to run in one go")
}

/// The turn a multi-pick sends: the picked steps, worked easiest first, each to the end.
/// English: it is a prompt to the backend (owner rule). `commit`: the owner's own pick keeps
/// "commit as the repo rules require"; an `!auto` turn (false) is told to leave commits to the
/// owner, since commit/merge/push are the owner's call there (ROADMAP §3 P2).
pub fn multi_prompt(steps: &[String], commit: bool) -> String {
    let list: Vec<String> = steps
        .iter()
        .enumerate()
        .map(|(i, step)| format!("{}. {step}", i + 1))
        .collect();
    let finish = match commit {
        true => {
            "Finish each task end to end (code, tests, docs, commit as the repo rules require) before starting the next."
        }
        // ROADMAP4 M3 D5 (owner gate A 2026-11-24): the loop's turns run the changed file's own
        // check before "done" (E6: 65 of 74 rule-check notices were a doc edit called done).
        false => {
            "Finish each task end to end (code, tests, docs) before starting the next. Do not commit, merge or push in this turn: the owner does that. Run the changed file's own test or check before you call a task done."
        }
    };
    format!(
        "Do all {} of these tasks in this turn:\n{}\n\nFirst rank them by effort and do the easiest first. {finish} If one is blocked by a question only the owner can answer, set it aside, note why, and go on with the rest; ask about it at the end. Finish with one short status line per task.",
        steps.len(),
        list.join("\n")
    )
}
const ROW_MAX: usize = 5;
pub(crate) const TEXT_MAX: usize = 3800;
/// The card text's UTF-8 size: Discord answers 413 (40005) to V2 components past ~10,000 bytes
/// (S5.24 probe: Thai 9932 bytes posted, 10534 refused); the rest is button headroom.
const TEXT_BYTES_MAX: usize = 9000;
/// Chars of a multi-select option label (12 Thai labels = 1800 bytes of the budget).
const SELECT_LABEL_MAX: usize = 50;
/// A lead message's size: the job reply chunk.
pub(crate) const LEAD_MAX: usize = 1900;
const CHOSEN: &str = "✅";
const NOT_CHOSEN: &str = "❌";
/// How long an ask or follow-up card's row is kept.
const KEEP_S: f64 = 14.0 * 86_400.0;

/// What a card's buttons do; the middle part of their custom ids.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Answers the ask_user question.
    Ask,
    /// Starts a suggested next turn.
    Followup,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ask => "ask",
            Self::Followup => "followup",
        }
    }
}

/// One suggested next step: shown as `label`, sent as `prompt`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chip {
    pub label: String,
    pub prompt: String,
}

/// An ActionCard: accent text, then lettered buttons. Button `i` has custom id
/// `saengharness:<kind>:<i>` and sends `answers[i]` as the next turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Card {
    pub kind: Kind,
    /// Plain messages posted before the card, in order: the head of a text past 3800 chars
    /// (owner rule: text past a Discord limit is split, never cut). Empty for most cards.
    pub lead: Vec<String>,
    /// Markdown, at most 3800 chars: the tail of the text, so the lettered options stay above
    /// their buttons.
    pub text: String,
    /// At most 12.
    pub answers: Vec<String>,
    /// A last line under the buttons.
    pub footer: Option<&'static str>,
    /// Placeholder of a multi-select under the buttons (custom id `saengharness:<kind>:multi`,
    /// one option per answer); `None` = buttons only.
    pub multi: Option<&'static str>,
    pub accent: u32,
}

impl Card {
    /// Components V2: one accent Container holding the text (one TextDisplay per
    /// [`text_display_parts`] part), the button rows and the footer.
    pub fn v2(&self) -> Vec<Component> {
        let mut components: Vec<Component> = text_display_parts(&self.text)
            .iter()
            .map(|part| text_display(part))
            .collect();
        components.extend(self.rows());
        components.extend(self.footer.map(text_display));
        vec![Component::Container(Container {
            id: None,
            accent_color: Some(Some(self.accent)),
            spoiler: None,
            components,
        })]
    }

    /// The classic fallback: text and footer in one accent embed, the button rows under it.
    pub fn classic(&self) -> (Embed, Vec<Component>) {
        let description = match self.footer {
            Some(footer) => format!("{}\n{footer}", self.text),
            None => self.text.clone(),
        };
        let embed = Embed {
            author: None,
            color: Some(self.accent),
            description: Some(description),
            fields: Vec::new(),
            footer: None,
            image: None,
            kind: "rich".to_owned(),
            provider: None,
            thumbnail: None,
            timestamp: None,
            title: None,
            url: None,
            video: None,
        };
        (embed, self.rows())
    }

    fn rows(&self) -> Vec<Component> {
        let buttons: Vec<Component> = (0..self.answers.len())
            .map(|position| {
                Component::Button(Button {
                    id: None,
                    custom_id: Some(format!("{PREFIX}{}:{position}", self.kind.as_str())),
                    disabled: false,
                    emoji: None,
                    label: Some(letter(position).to_string()),
                    style: ButtonStyle::Secondary,
                    url: None,
                    sku_id: None,
                })
            })
            .collect();
        // The select goes first: the ✖ delete button joins the last button row.
        let multi = self
            .multi
            .filter(|_| self.answers.len() > 1)
            .map(|placeholder| self.multi_select(placeholder));
        multi
            .into_iter()
            .chain(buttons.chunks(ROW_MAX).map(|row| {
                Component::ActionRow(ActionRow {
                    id: None,
                    components: row.to_vec(),
                })
            }))
            .collect()
    }

    /// One option per answer: label `A. <answer>` (Discord caps it at 100 chars), value = position.
    fn multi_select(&self, placeholder: &str) -> Component {
        let options: Vec<SelectMenuOption> = self
            .answers
            .iter()
            .enumerate()
            .map(|(position, answer)| {
                let label = select_label(position, answer);
                SelectMenuOption {
                    default: false,
                    description: None,
                    emoji: None,
                    label,
                    value: position.to_string(),
                }
            })
            .collect();
        Component::ActionRow(ActionRow {
            id: None,
            components: vec![Component::SelectMenu(SelectMenu {
                id: None,
                channel_types: None,
                custom_id: format!("{PREFIX}{}:{MULTI}", self.kind.as_str()),
                default_values: None,
                disabled: false,
                kind: SelectMenuType::Text,
                max_values: Some(options.len() as u8),
                min_values: Some(1),
                options: Some(options),
                placeholder: Some(placeholder.to_owned()),
                required: None,
            })],
        })
    }
}

/// A multi-select option label: `A. <answer>` cut to [`SELECT_LABEL_MAX`] chars (Discord allows
/// 100; the labels share the card's byte budget, see [`followups_card`]).
fn select_label(position: usize, answer: &str) -> String {
    format!("{}. {answer}", letter(position))
        .chars()
        .take(SELECT_LABEL_MAX)
        .collect()
}

pub(crate) fn text_display(content: &str) -> Component {
    Component::TextDisplay(TextDisplay {
        id: None,
        content: content.to_owned(),
    })
}

/// The first ask_user question's options as lettered buttons. Every question is listed; later
/// ones, and options past 12, as plain bullets.
pub fn ask_card(events: &[Value]) -> Card {
    let mut lines = vec![ask_title().to_owned()];
    let mut answers = Vec::new();
    for (index, question) in questions(events).enumerate() {
        lines.push(question_line(question));
        for (position, (label, description)) in options(question).enumerate() {
            if index == 0 && position < BUTTON_LIMIT {
                let marker = format!("**{}.** ", letter(position));
                lines.push(option_line(&marker, &label, &description));
                answers.push(label);
            } else {
                lines.push(option_line("  • ", &label, &description));
            }
        }
    }
    lines.push(answer_hint().to_owned());
    let (lead, text) = split(lines.join("\n"));
    Card {
        kind: Kind::Ask,
        lead,
        text,
        answers,
        footer: Some(ask_footer()),
        multi: None,
        accent: ASK_ACCENT,
    }
}

/// Up to 12 follow-up chips as lettered buttons (one click = that step), plus a multi-select
/// when there are two or more (the picks go out as one [`multi_prompt`] turn).
pub fn followups_card(chips: &[Chip]) -> Card {
    let chips = &chips[..chips.len().min(BUTTON_LIMIT)];
    let mut lines = vec![followups_header().to_owned()];
    lines.extend(chips.iter().enumerate().map(|(position, chip)| {
        format!(
            "**{}.** **{}** — {}",
            letter(position),
            chip.label,
            chip.prompt
        )
    }));
    // S5.24 (2026-11-01): the select's labels count against Discord's component bytes too
    // (12 Thai chips: 13044 bytes, 413 / 40005), so the card text gets what they leave.
    let labels: usize = if chips.len() > 1 {
        chips
            .iter()
            .enumerate()
            .map(|(position, chip)| select_label(position, &chip.prompt).len())
            .sum()
    } else {
        0
    };
    let (lead, text) = split_within(lines.join("\n"), TEXT_BYTES_MAX - labels);
    Card {
        kind: Kind::Followup,
        lead,
        text,
        answers: chips.iter().map(|chip| chip.prompt.clone()).collect(),
        footer: (chips.len() > 1).then(followups_footer),
        multi: Some(multi_placeholder()),
        accent: FOLLOWUPS_ACCENT,
    }
}

/// The ask_user events as a text block under a plain answer.
pub fn format_ask_user_block(events: &[Value]) -> String {
    if events.is_empty() {
        return String::new();
    }
    let mut lines = vec![ask_block_header().to_owned()];
    for question in questions(events) {
        lines.push(question_line(question));
        lines.extend(
            options(question).map(|(label, description)| option_line("  • ", &label, &description)),
        );
    }
    lines.push(answer_hint().to_owned());
    lines.join("\n")
}

/// `text` without its ask_user block, once a card shows the question instead. Both languages'
/// headers: the 🌐 pick may change between the answer and the card.
pub fn strip_ask_block(text: &str) -> &str {
    let th = {
        let _th = crate::i18n::scoped(crate::i18n::Lang::Th);
        ask_block_header()
    };
    let en = {
        let _en = crate::i18n::scoped(crate::i18n::Lang::En);
        ask_block_header()
    };
    [th, en]
        .iter()
        .filter_map(|header| text.find(header))
        .min()
        .map_or(text, |start| text[..start].trim_end())
}

/// `components` with every button and select disabled except the ✖ delete button. With
/// `chosen` (custom ids, [`chosen_buttons`]) the chosen buttons get a ✅ and every other one a
/// ❌ (owner 2026-11-01); empty =
/// disabled, unmarked.
pub fn disable_buttons(components: &[Component], chosen: &[String]) -> Vec<Component> {
    components
        .iter()
        .map(|component| disabled(component, chosen))
        .collect()
}

fn disabled(component: &Component, chosen: &[String]) -> Component {
    let mut component = component.clone();
    match &mut component {
        Component::ActionRow(row) => row.components = disable_buttons(&row.components, chosen),
        Component::Container(container) => {
            container.components = disable_buttons(&container.components, chosen);
        }
        Component::Section(section) => *section.accessory = disabled(&section.accessory, chosen),
        Component::Button(button) if button.custom_id.as_deref() != Some(DELETE_CUSTOM_ID) => {
            button.disabled = true;
            if !chosen.is_empty() {
                let picked = button
                    .custom_id
                    .as_deref()
                    .is_some_and(|id| chosen.iter().any(|c| c == id));
                button.emoji = Some(EmojiReactionType::Unicode {
                    name: if picked { CHOSEN } else { NOT_CHOSEN }.to_owned(),
                });
            }
        }
        Component::SelectMenu(select) => select.disabled = true,
        _ => {}
    }
    component
}

/// The stored claim of a click: the button's custom id; the multi-select's is
/// `<custom id>=<positions>` (sorted, deduped, comma-joined) so a later render can mark the
/// picked letters.
pub fn choice_of(custom_id: &str, values: &[String]) -> String {
    if !custom_id.ends_with(&format!(":{MULTI}")) {
        return custom_id.to_owned();
    }
    // silent-ok: `pick` already refused a non-numeric value, so none reaches a stored claim
    let mut positions: Vec<usize> = values.iter().filter_map(|v| v.parse().ok()).collect();
    positions.sort_unstable();
    positions.dedup();
    let joined: Vec<String> = positions.iter().map(usize::to_string).collect();
    format!("{custom_id}={}", joined.join(","))
}

/// The button custom ids a stored claim ([`choice_of`]) chose: one button, or each picked
/// position of a multi-select (`saengharness:followup:multi=0,2` -> `followup:0`, `followup:2`).
/// A multi claim stored before 2026-11-01 (no `=`) names no button.
pub fn chosen_buttons(choice: &str) -> Vec<String> {
    let suffix = format!(":{MULTI}");
    if let Some((id, positions)) = choice.split_once('=')
        && let Some(kind) = id.strip_suffix(&suffix)
    {
        return positions
            .split(',')
            .filter(|p| !p.is_empty())
            .map(|p| format!("{kind}:{p}"))
            .collect();
    }
    if choice.ends_with(&suffix) {
        return Vec::new();
    }
    vec![choice.to_owned()]
}

/// What a click on an ActionCard button does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    /// The first click: send this as the next turn.
    Turn(String),
    /// Answered before, by the button with this custom id.
    Already(String),
    /// Not a card in the table (never ours, or expired), or not one of its buttons.
    Missing,
}

/// The bot database's `cards` table ([`crate::MIGRATIONS`]): every card the bot posted, by
/// message id, with what its buttons send and the first click.
// ponytail: SQLite calls run on the async worker thread, fine for one row per click; move them
// to `spawn_blocking` if cards ever get busy.
pub struct Cards {
    db: Db,
}

impl Cards {
    pub fn new(conn: Connection) -> Self {
        Self { db: Db::new(conn) }
    }

    /// Posts `card.lead` as plain messages, then `card` with the reply ✖ policy: Components V2 first, the classic embed when
    /// Discord refuses V2 with a 400. Once it landed, records it and drops expired rows; a failed
    /// write is logged and the card stays up, its clicks then answer [`Answer::Missing`].
    pub async fn send(
        &self,
        out: &Out,
        channel: Id<ChannelMarker>,
        card: &Card,
    ) -> Result<Id<MessageMarker>, Error> {
        let kind = card.kind.as_str();
        // No card pings: the job's lone `<@owner>` message comes after it (owner 2026-11-03).
        for part in &card.lead {
            let lead = Message {
                content: part.clone(),
                delete_button: DeleteButton::Reply,
                ..Message::default()
            };
            out.send(channel, &lead).await?;
        }
        if !card.lead.is_empty() {
            tracing::info!(
                kind,
                channel = channel.get(),
                parts = card.lead.len(),
                "card: long text, lead sent before the card"
            );
        }
        let v2 = Message {
            components: card.v2(),
            v2: true,
            delete_button: DeleteButton::Reply,
            ..Message::default()
        };
        let message = match out.send(channel, &v2).await {
            Err(error @ Error::Http { status: 400, .. }) => {
                tracing::warn!(
                    kind,
                    channel = channel.get(),
                    %error,
                    status = 400,
                    "card: v2 refused; sending classic"
                );
                let (embed, components) = card.classic();
                let classic = Message {
                    embeds: vec![embed],
                    components,
                    delete_button: DeleteButton::Reply,
                    ..Message::default()
                };
                out.send(channel, &classic).await?
            }
            other => other?,
        };
        tracing::info!(
            kind,
            channel = channel.get(),
            message_id = message.get(),
            "card: sent"
        );
        if let Err(error) = self.insert(channel, message, card) {
            tracing::error!(
                kind,
                message_id = message.get(),
                %error,
                "card: not recorded; its buttons will not answer"
            );
        }
        Ok(message)
    }

    /// Claims a click on button `custom_id` of card `message`: the first click wins and gets what
    /// to send; later ones get the custom id of the first.
    pub fn answer(&self, message: Id<MessageMarker>, custom_id: &str) -> rusqlite::Result<Answer> {
        self.answer_values(message, custom_id, &[])
    }

    /// [`Self::answer`] for a select too: `values` are its picked positions (the multi-select
    /// sends them as one [`multi_prompt`] turn).
    pub fn answer_values(
        &self,
        message: Id<MessageMarker>,
        custom_id: &str,
        values: &[String],
    ) -> rusqlite::Result<Answer> {
        let message = sql_id(message.get())?;
        common::store::write(&mut self.db.conn(), |tx| {
            let row: Option<(String, String, Option<String>)> = tx
                .query_row(
                    "SELECT kind, state, choice FROM cards WHERE message_id = ?1",
                    [message],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .optional()?;
            let Some((kind, state, choice)) = row else {
                return Ok(Answer::Missing);
            };
            if let Some(choice) = choice {
                return Ok(Answer::Already(choice));
            }
            let Some(answer) = pick(&kind, &state, custom_id, values) else {
                return Ok(Answer::Missing);
            };
            tx.execute(
                "UPDATE cards SET choice = ?2 WHERE message_id = ?1",
                (message, choice_of(custom_id, values)),
            )?;
            Ok(Answer::Turn(answer))
        })
    }

    /// Whether `message` is a card in the table: the router's first ownership check.
    pub fn contains(&self, message: Id<MessageMarker>) -> rusqlite::Result<bool> {
        let message = sql_id(message.get())?;
        self.db.conn().query_row(
            "SELECT EXISTS (SELECT 1 FROM cards WHERE message_id = ?1)",
            [message],
            |row| row.get(0),
        )
    }

    fn insert(
        &self,
        channel: Id<ChannelMarker>,
        message: Id<MessageMarker>,
        card: &Card,
    ) -> rusqlite::Result<()> {
        let channel = sql_id(channel.get())?;
        let message = sql_id(message.get())?;
        let state = json!({ "answers": card.answers }).to_string();
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            // silent-ok: duration_since fails only for a clock before 1970; zero is the sane fallback
            .unwrap_or_default()
            .as_secs_f64();
        common::store::write(&mut self.db.conn(), |tx| {
            // A NULL expires_at never compares true: open-ended cards stay.
            tx.execute("DELETE FROM cards WHERE expires_at <= ?1", [now])?;
            tx.execute(
                "INSERT INTO cards (kind, channel_id, message_id, state, created_at, expires_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                (
                    card.kind.as_str(),
                    channel,
                    message,
                    &state,
                    now,
                    now + KEEP_S,
                ),
            )?;
            Ok(())
        })
    }

    /// The bot database this table lives in, for small neighbours (self-repair packets).
    pub fn with_conn<T>(&self, f: impl FnOnce(&Connection) -> T) -> T {
        f(&self.db.conn())
    }

    pub(crate) fn conn(&self) -> MutexGuard<'_, Connection> {
        self.db.conn()
    }
}

/// What button `custom_id` of a `kind` card holding `state` sends, if it is one of its buttons;
/// for the multi-select (`<kind>:multi`), the picked `values` (positions) as one prompt, in
/// card order; an unknown position or no pick = `None`.
fn pick(kind: &str, state: &str, custom_id: &str, values: &[String]) -> Option<String> {
    let rest = custom_id
        .strip_prefix(PREFIX)?
        .strip_prefix(kind)?
        .strip_prefix(':')?;
    let state: Value = serde_json::from_str(state)
        .map_err(|e| tracing::warn!(error = %e, reason = "stored card state unparsable", "card: answer state unreadable"))
        .ok()?;
    let answer = |position: &str| -> Option<String> {
        // silent-ok: a hand-edited id or value is a normal non-match; None is the answer
        let position: usize = position.parse().ok()?;
        state
            .get("answers")?
            .get(position)?
            .as_str()
            .map(str::to_owned)
    };
    if rest != MULTI {
        return answer(rest);
    }
    let mut positions: Vec<usize> = values
        .iter()
        .map(|value| value.parse().ok())
        .collect::<Option<_>>()?;
    positions.sort_unstable();
    positions.dedup();
    let steps: Vec<String> = positions
        .iter()
        .map(|position| answer(&position.to_string()))
        .collect::<Option<_>>()?;
    match steps.as_slice() {
        [] => None,
        [one] => Some(one.clone()),
        _ => Some(multi_prompt(&steps, true)),
    }
}

pub(crate) fn sql_id(id: u64) -> rusqlite::Result<i64> {
    i64::try_from(id).map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))
}

/// Every dict question of every event, in order.
fn questions(events: &[Value]) -> impl Iterator<Item = &Map<String, Value>> {
    events
        .iter()
        .filter_map(|event| event.get("questions")?.as_array())
        .flatten()
        .filter_map(Value::as_object)
}

/// (label, description) of each option: a dict gives both, anything else is the label.
fn options(question: &Map<String, Value>) -> impl Iterator<Item = (String, String)> {
    question
        .get("options")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|option| match option.as_object() {
            Some(option) => (text(option.get("label")), text(option.get("description"))),
            None => (text(Some(option)), String::new()),
        })
}

fn question_line(question: &Map<String, Value>) -> String {
    let asked = text(question.get("question"));
    let header = text(question.get("header"));
    if header.is_empty() {
        format!("**{asked}**")
    } else {
        format!("**{header}** — {asked}")
    }
}

fn option_line(marker: &str, label: &str, description: &str) -> String {
    if description.is_empty() {
        format!("{marker}{label}")
    } else {
        format!("{marker}{label} ({description})")
    }
}

/// A JSON value as text: a string as is, null or missing as "", anything else as JSON.
fn text(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(text)) => text.clone(),
        Some(other) => other.to_string(),
    }
}

/// Button letter, A for the first.
pub(crate) fn letter(position: usize) -> char {
    ('A'..='Z').nth(position).unwrap_or('?')
}

/// `text` split for Discord, never cut (owner rule, docs/out.md): the card keeps the longest
/// tail of whole lines within [`TEXT_MAX`] chars and [`TEXT_BYTES_MAX`] bytes, so the lettered
/// options stay above their buttons; the head goes first as plain messages of at most
/// [`LEAD_MAX`] chars. A last line alone past either limit is split by [`chunk_text`] and the
/// card keeps its last piece.
pub(crate) fn split(text: String) -> (Vec<String>, String) {
    split_within(text, TEXT_BYTES_MAX)
}

/// [`split`] with the card's byte cap `bytes_max` (at most [`TEXT_BYTES_MAX`]).
fn split_within(text: String, bytes_max: usize) -> (Vec<String>, String) {
    if text.chars().count() <= TEXT_MAX && text.len() <= bytes_max {
        return (Vec::new(), text);
    }
    let lines: Vec<&str> = text.split('\n').collect();
    let (mut start, mut chars, mut bytes) = (lines.len(), 0, 0);
    while start > 0 {
        let line = lines[start - 1];
        let newline = usize::from(start < lines.len());
        let (c, b) = (line.chars().count() + newline, line.len() + newline);
        if chars + c > TEXT_MAX || bytes + b > bytes_max {
            break;
        }
        (chars, bytes) = (chars + c, bytes + b);
        start -= 1;
    }
    let (head, tail) = if start < lines.len() {
        (lines[..start].join("\n"), lines[start..].join("\n"))
    } else {
        // ponytail: a char is at most 4 bytes, so these pieces fit both limits; Thai gets 2250
        // chars, not 3000. A byte-cost chunker would fill the card fuller.
        let mut parts = chunk_text(&text, bytes_max / 4);
        // silent-ok: Vec::pop is an Option; chunk_text yields at least one part, tail empty otherwise
        let tail = parts.pop().unwrap_or_default();
        (parts.join("\n"), tail)
    };
    (chunk_text(&head, LEAD_MAX), tail)
}
