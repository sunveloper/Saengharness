//! The gate card: an open gate as a Components
//! V2 card, one lettered button per option. A press ([`press`], routed by `router`) or a typed
//! reply in the thread ([`Replies`], called by `dispatch`) resolves the gate and resumes the
//! turn; the card is repainted answered. [`remind_loop`] pings the main channel once about a gate
//! left open past `SAENGHARNESS_GATE_REMIND_HOURS`. Doc: docs/gate.md.

use common::config::keys::{self, IntKey};
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use common::clock::secs_i64 as now;

use twilight_model::channel::message::component::{ActionRow, Button, ButtonStyle, Container};
use twilight_model::channel::message::{Component, Embed};
use twilight_model::id::Id;
use twilight_model::id::marker::{ChannelMarker, MessageMarker};

use crate::cards::{ASK_ACCENT, LEAD_MAX, PREFIX, letter, split, text_display};
use crate::gate::{self, Gate, GateStore, Status};
use crate::loop_runs::LoopRuns;
use crate::out::{
    DeleteButton, Edit, Error, Message, MessageRef, Out, chunk_text, text_display_parts,
};
use crate::t;

/// The middle part of the card's custom ids.
pub const KIND: &str = "gate";
/// Last line of an open card, under its buttons.
pub fn footer_text() -> &'static str {
    t!(
        th: "-# กดตัวเลือก หรือพิมพ์ตอบในเธรดนี้ — งานไม่เดินจนกว่าจะตอบ (ไม่มี timeout)",
        en: "-# Press an option or type your answer in this thread — the work waits until you answer (no timeout)"
    )
}
/// The reply to a press on a gate already answered.
pub fn already() -> &'static str {
    t!(
        th: "คำถามนี้ตอบไปแล้ว — ไม่ได้เริ่มงานซ้ำ",
        en: "This question was already answered — the work was not started again"
    )
}
pub const REMIND_HOURS_KEY: IntKey = keys::SAENGHARNESS_GATE_REMIND_HOURS;
/// How often the remind loop looks for stale gates.
pub const REMIND_CHECK_S: i64 = 1800;
/// The remind loop's row in `loop_runs`.
pub const REMIND_LOOP: &str = "gate_remind";
fn open_head() -> &'static str {
    t!(th: "### ⏸ รอ owner ตอบ", en: "### ⏸ Waiting for the owner's answer")
}
fn answered_head() -> &'static str {
    t!(th: "### ▶ ตอบแล้ว", en: "### ▶ Answered")
}
const CLOSED_ACCENT: u32 = 0x60_7D_8B;
const ROW_MAX: usize = 5;
/// An option line's size: a lead message holds one whole, mark and letter included.
const LINE_MAX: usize = LEAD_MAX - 20;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Shape {
    /// As the gate stands.
    Actual,
    /// Open, unmarked: what the lead messages show, posted once and never repainted.
    Open,
    /// The largest of every state, so a repaint never moves the lead/card boundary.
    Widest,
}

/// `key` as a custom-id-safe part: readable, at most 69 chars, distinct per key by its sha1
/// `""` for an empty key.
pub fn repo_slug(key: &str) -> String {
    if key.is_empty() {
        return String::new();
    }
    let lowered = key.trim().to_lowercase();
    // `re.sub("[^a-z0-9._-]+", "-", lowered)`: each run of other chars becomes one "-".
    let (mut safe, mut run) = (String::new(), false);
    for c in lowered.chars() {
        let ok = c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-');
        if ok {
            safe.push(c);
        } else if !run {
            safe.push('-');
        }
        run = !ok;
    }
    let safe: String = safe
        .trim_matches(['-', '.', ' '])
        .chars()
        .take(60)
        .collect();
    let safe = safe.trim_end_matches(['.', ' ']);
    let hash = sha1_smol::Sha1::from(&lowered).digest().to_string();
    let safe = if safe.is_empty() { "repo" } else { safe };
    format!("{safe}-{}", &hash[..8])
}

/// Button `i`'s custom id: `saengharness:gate:<gate id>:<i>:<repo slug>`.
pub fn custom_id(gate: &Gate, i: usize) -> String {
    format!(
        "{PREFIX}{KIND}:{}:{i}:{}",
        gate.id,
        repo_slug(&gate.repo_key)
    )
}

fn lines(gate: &Gate, shape: Shape) -> Vec<String> {
    let open = shape == Shape::Open || gate.status == Status::Open;
    let head = if shape == Shape::Widest || open {
        open_head()
    } else {
        answered_head()
    };
    let question = if gate.question.is_empty() {
        t!(th: "(ไม่พบคำถาม)", en: "(question not found)")
    } else {
        &gate.question
    };
    let mut lines = vec![head.to_owned()];
    lines.extend(question.split('\n').map(str::to_owned));
    if !gate.options.is_empty() {
        lines.push(String::new());
    }
    for (i, option) in gate.options.iter().enumerate() {
        let mark = match shape {
            Shape::Widest => "❌ ",
            _ if open => "",
            _ if gate.answer.as_deref() == Some(option.as_str()) => "✅ ",
            _ => "❌ ",
        };
        for (n, piece) in chunk_text(gate::option_text(i, option), LINE_MAX)
            .into_iter()
            .enumerate()
        {
            let piece = if n == 0 {
                format!("{mark}**{}.** {piece}", letter(i))
            } else {
                piece
            };
            lines.extend(piece.split('\n').map(str::to_owned));
        }
    }
    if !gate.resume_when.is_empty() {
        lines.push(String::new());
        lines.push(t!(
            th: format!("**ตอบแล้วจะทำต่อ:** {}", gate.resume_when),
            en: format!("**Resumes once answered:** {}", gate.resume_when)
        ));
    }
    lines
}

/// The whole card text, unsplit. An answered card ticks the
/// chosen option and crosses the rest; a typed answer crosses every option and is not shown.
pub fn card_text(gate: &Gate) -> String {
    lines(gate, Shape::Actual).join("\n")
}

/// (lead, card): plain messages posted before the card, and the card text. The head goes first
/// as plain messages (owner rule: split, never cut). The boundary is set on the widest state,
/// and the lead is always the open text, so a repaint edits only the card and its text still fits.
pub fn layout(gate: &Gate) -> (Vec<String>, String) {
    let (lead, tail) = split(lines(gate, Shape::Widest).join("\n"));
    let actual = lines(gate, Shape::Actual);
    if lead.is_empty() {
        return (Vec::new(), actual.join("\n"));
    }
    // Every line is under LEAD_MAX, so `split` kept whole lines.
    let cut = actual.len() - tail.split('\n').count();
    let open = lines(gate, Shape::Open);
    (
        chunk_text(&open[..cut].join("\n"), LEAD_MAX),
        actual[cut..].join("\n"),
    )
}

fn accent(gate: &Gate) -> u32 {
    if gate.status == Status::Open {
        ASK_ACCENT
    } else {
        CLOSED_ACCENT
    }
}

fn rows(gate: &Gate) -> Vec<Component> {
    let buttons: Vec<Component> = (0..gate.options.len())
        .map(|i| {
            Component::Button(Button {
                id: None,
                custom_id: Some(custom_id(gate, i)),
                disabled: gate.status != Status::Open,
                emoji: None,
                label: Some(letter(i).to_string()),
                style: ButtonStyle::Secondary,
                url: None,
                sku_id: None,
            })
        })
        .collect();
    buttons
        .chunks(ROW_MAX)
        .map(|row| {
            Component::ActionRow(ActionRow {
                id: None,
                components: row.to_vec(),
            })
        })
        .collect()
}

fn footer(gate: &Gate) -> Option<&'static str> {
    (gate.status == Status::Open).then(footer_text)
}

fn v2(gate: &Gate, text: &str) -> Vec<Component> {
    let mut components: Vec<Component> = text_display_parts(text)
        .iter()
        .map(|part| text_display(part))
        .collect();
    components.extend(rows(gate));
    components.extend(footer(gate).map(text_display));
    vec![Component::Container(Container {
        id: None,
        accent_color: Some(Some(accent(gate))),
        spoiler: None,
        components,
    })]
}

/// The card as Components V2: one Container with the card text, the button rows (disabled once
/// answered) and, while open, [`FOOTER`].
pub fn view(gate: &Gate) -> Vec<Component> {
    v2(gate, &layout(gate).1)
}

/// The classic fallback: the card text and footer in one embed, the button rows under it.
pub fn classic(gate: &Gate) -> (Embed, Vec<Component>) {
    let text = layout(gate).1;
    let description = match footer(gate) {
        Some(footer) => format!("{text}\n{footer}"),
        None => text,
    };
    let embed = Embed {
        author: None,
        color: Some(accent(gate)),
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
    (embed, rows(gate))
}

/// Posts `gate`'s card in `channel` (lead first, V2, classic on 400) and records its message id
/// for the repaint. Never pings: the turn's answer above it already did (owner 2026-11-02).
pub async fn post(
    out: &Out,
    store: &GateStore,
    channel: Id<ChannelMarker>,
    gate: &Gate,
) -> Result<Id<MessageMarker>, Error> {
    let (lead, text) = layout(gate);
    for part in lead {
        let message = Message {
            content: part,
            delete_button: DeleteButton::Reply,
            ..Message::default()
        };
        out.send(channel, &message).await?;
    }
    let card = Message {
        components: v2(gate, &text),
        v2: true,
        delete_button: DeleteButton::Reply,
        ..Message::default()
    };
    let message = match out.send(channel, &card).await {
        Err(error @ Error::Http { status: 400, .. }) => {
            tracing::warn!(gate = %gate.id, channel = channel.get(), %error, "gate card: v2 refused; sending classic");
            let (embed, components) = classic(gate);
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
    store.set_message(&gate.repo_key, &gate.id, message.get());
    tracing::info!(gate = %gate.id, repo = %gate.repo_key, channel = channel.get(), message_id = message.get(), "gate card: posted");
    Ok(message)
}

/// [`post`], else the plain [`gate::gate_notice`] text so the owner still sees the question.
pub async fn post_or_notice(out: &Out, store: &GateStore, channel: Id<ChannelMarker>, gate: &Gate) {
    let Err(error) = post(out, store, channel, gate).await else {
        return;
    };
    tracing::warn!(gate = %gate.id, channel = channel.get(), %error, "gate card: not posted; sending the notice");
    let parts = chunk_text(&gate::gate_notice(Some(gate)).unwrap_or_default(), LEAD_MAX);
    for part in parts {
        let message = Message {
            content: part,
            ..Message::default()
        };
        if let Err(error) = out.send(channel, &message).await {
            tracing::warn!(gate = %gate.id, %error, "gate card: notice not sent");
        }
    }
}

/// Repaints the posted card of answered `gate`; nothing when it was never posted.
pub async fn repaint(out: &Out, gate: &Gate) {
    let Some(message) = gate.message_id else {
        return;
    };
    let target = MessageRef {
        channel: Id::new(gate.channel_id),
        message: Id::new(message),
    };
    let edit = Edit {
        components: Some(view(gate)),
        v2: true,
        delete_button: DeleteButton::Reply,
        ..Edit::default()
    };
    let result = match out.edit(target, &edit).await {
        Err(Error::Http { status: 400, .. }) => {
            let (embed, components) = classic(gate);
            let edit = Edit {
                embeds: Some(vec![embed]),
                components: Some(components),
                delete_button: DeleteButton::Reply,
                ..Edit::default()
            };
            out.edit(target, &edit).await
        }
        other => other,
    };
    if let Err(error) = result {
        tracing::warn!(gate = %gate.id, message_id = message, %error, "gate card: repaint failed");
    }
}

/// What a card button press does.
#[derive(Debug, PartialEq)]
pub enum Pressed {
    /// Resolved now: start `prompt` in `gate.channel_id`.
    Turn { gate: Box<Gate>, prompt: String },
    /// Answered before (a second press, a typed reply first).
    Already,
    /// Unknown gate, repo, option or custom id.
    Missing,
}

/// Resolves the gate behind `custom_id` with its option's full text.
pub fn press(store: &GateStore, custom_id: &str) -> Pressed {
    let parts = custom_id
        .strip_prefix(PREFIX)
        .and_then(|rest| rest.strip_prefix(KIND))
        .and_then(|rest| rest.strip_prefix(':'))
        .map(|rest| rest.splitn(3, ':').collect::<Vec<_>>());
    let Some([id, i, slug]) = parts.as_deref() else {
        return Pressed::Missing;
    };
    let Ok(i) = i.parse::<usize>() else {
        return Pressed::Missing;
    };
    let Some(gate) = store
        .with_id(id)
        .into_iter()
        .find(|g| repo_slug(&g.repo_key) == *slug)
    else {
        return Pressed::Missing;
    };
    let Some(option) = gate.options.get(i) else {
        return Pressed::Missing;
    };
    if gate.status != Status::Open {
        return Pressed::Already;
    }
    let Some(prompt) = store.resolve_and_prompt(&gate.repo_key, &gate.id, option) else {
        return Pressed::Already;
    };
    match store.find(&gate.repo_key, &gate.id) {
        Some(gate) => Pressed::Turn {
            gate: Box::new(gate),
            prompt,
        },
        None => Pressed::Already,
    }
}

/// The repo key a thread's next turn runs in.
pub type RepoOf = Arc<dyn Fn(u64) -> String + Send + Sync>;

/// Typed answers: an owner message in a parked thread resolves its gate.
pub struct Replies {
    store: Arc<GateStore>,
    repo_of: RepoOf,
}

impl Replies {
    pub fn new(store: Arc<GateStore>, repo_of: RepoOf) -> Self {
        Self { store, repo_of }
    }

    /// `text` as the next turn's prompt: with the resume block when it answered the open gate
    /// in `channel` (the card is repainted), else unchanged.
    pub async fn answer(&self, out: &Out, channel: u64, text: String) -> String {
        let key = (self.repo_of)(channel);
        let Some(open) = self.store.get_open(&key, channel) else {
            return text;
        };
        let prompt = self.store.resume_prompt_for_reply(&key, channel, &text);
        if let Some(done) = self.store.find(&key, &open.id)
            && done.status != Status::Open
        {
            tracing::info!(gate = %done.id, repo = %key, channel, "gate: answered by reply");
            repaint(out, &done).await;
        }
        prompt
    }
}

/// One remind step: one `send` for every gate open past `hours`; they are marked only once it
/// returned true, so a failed send retries next step. Returns how many were marked.
pub async fn remind_once<F, Fut>(store: &GateStore, hours: i64, now: i64, mut send: F) -> usize
where
    F: FnMut(String) -> Fut,
    Fut: Future<Output = bool>,
{
    let due = store.due_reminders(hours, now);
    let Some(text) = gate::remind_text(&due, now) else {
        return 0;
    };
    if !send(text).await {
        tracing::warn!(
            gates = due.len(),
            "gate: reminder not sent; retry next check"
        );
        return 0;
    }
    let marked = due
        .iter()
        .filter(|g| store.mark_reminded(&g.repo_key, &g.id, now))
        .count();
    tracing::info!(gates = marked, "gate: reminder sent");
    marked
}

/// Every [`REMIND_CHECK_S`]: [`remind_once`]. The due time lives in `loop_runs`, so a restart
/// neither re-checks early nor resets the wait. Never returns.
pub async fn remind_loop<F, Fut>(store: Arc<GateStore>, runs: LoopRuns, hours: i64, mut send: F)
where
    F: FnMut(String) -> Fut,
    Fut: Future<Output = bool>,
{
    loop {
        let wait = runs.wait_s(REMIND_LOOP, REMIND_CHECK_S, now());
        tokio::time::sleep(Duration::from_secs(wait.unsigned_abs())).await;
        remind_once(&store, hours, now(), &mut send).await;
        runs.mark(REMIND_LOOP, now());
    }
}
