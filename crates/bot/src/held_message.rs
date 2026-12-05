//! Held message cards (design: docs/designs/held-message-cards.md, doc: docs/held-message.md).
//! An owner message typed into a thread while a turn runs is kept behind a card with 3 buttons
//! (send now / send in the next turn / cancel queue) instead of starting its own job. This
//! module is the pure core: state, rendering, custom ids, the store on the `cards` table (kind
//! [`KIND`]), queue ranking, the turn-end flush prompt and the boot reset. The dispatcher,
//! router (`router/held.rs`), job finish (`Jobs::flush_held`) and boot call it.

use common::clock::secs_f64 as now;
use common::config::{Settings, keys};
use rusqlite::{OptionalExtension, Transaction};
use serde::{Deserialize, Serialize};
use twilight_model::channel::message::Component;
use twilight_model::channel::message::component::{ActionRow, Button, ButtonStyle};
use twilight_model::id::Id;
use twilight_model::id::marker::{ChannelMarker, MessageMarker};

use crate::cards::{Cards, PREFIX, sql_id};
use crate::out::edit_queue::EditQueue;
use crate::out::{DeleteButton, Edit, Message, MessageRef};
use crate::t;

/// The custom id kind and the `cards.kind` of a held message card.
pub const KIND: &str = "held";
/// A card row is kept this long after its post or last change.
pub const KEEP_DAYS: u64 = 14;
const KEEP_S: f64 = KEEP_DAYS as f64 * 86_400.0;

/// The prefix of the turn-end flush prompt when the finished turn left an open gate or ask.
pub const GATE_NOTE: &str = "[Automatic delivery] These messages were queued by the owner while \
the previous turn ran. They are NOT an answer to the question you asked in the previous turn; \
that question stays undecided. Do not treat anything below as its answer.";

/// `[saengharness] hold_busy_messages`: hold a thread message while a turn runs (default on).
pub fn enabled(settings: &Settings) -> bool {
    settings.bool(keys::SAENGHARNESS_HOLD_BUSY_MESSAGES)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Status {
    Waiting,
    Queued,
    Sent,
}

/// One held message, stored as the `cards.state` JSON.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Held {
    /// 32 lowercase hex chars: the custom id's last part.
    pub id: String,
    pub channel: u64,
    /// `No. X`: per-thread arrival number, stored, never recomputed.
    pub no: u32,
    pub prompt: String,
    /// The owner's message id in `channel` (attachments resolve from it).
    pub message: Option<u64>,
    pub status: Status,
    /// Press order of button 2 while `Queued`.
    pub queued_seq: Option<u64>,
    /// The job running in the thread when the message was held.
    pub turn_job: String,
    /// The card's own message id; set by [`insert`].
    #[serde(default)]
    pub card: u64,
}

impl Held {
    pub fn new(
        channel: Id<ChannelMarker>,
        no: u32,
        prompt: &str,
        message: Option<MessageRef>,
        turn_job: &str,
    ) -> Self {
        Self {
            id: new_id(),
            channel: channel.get(),
            no,
            prompt: prompt.to_owned(),
            message: message.map(|m| m.message.get()),
            status: Status::Waiting,
            queued_seq: None,
            turn_job: turn_job.to_owned(),
            card: 0,
        }
    }

    /// The owner's held message, for attachments and replies.
    pub fn asked(&self) -> Option<MessageRef> {
        Some(MessageRef {
            channel: Id::new_checked(self.channel)?,
            message: Id::new_checked(self.message?)?,
        })
    }
}

/// What the card is rendered against.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    /// `turn_job` still runs in the thread.
    TurnRunning,
    TurnEnded,
    /// The bot restarted since the hold.
    Restarted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Now,
    Next,
    Cancel,
}

impl Action {
    fn as_str(self) -> &'static str {
        match self {
            Self::Now => "now",
            Self::Next => "next",
            Self::Cancel => "cancel",
        }
    }
}

/// `saengharness:held:<now|next|cancel>:<32 hex>`.
pub fn custom_id(action: Action, id: &str) -> String {
    format!("{PREFIX}{KIND}:{}:{id}", action.as_str())
}

/// The action and card id of a held custom id; None for anything malformed (the id comes from a
/// custom id any client can send).
pub fn parse(custom_id: &str) -> Option<(Action, &str)> {
    let rest = custom_id.strip_prefix(PREFIX)?.strip_prefix(KIND)?;
    let (action, id) = rest.strip_prefix(':')?.split_once(':')?;
    let action = match action {
        "now" => Action::Now,
        "next" => Action::Next,
        "cancel" => Action::Cancel,
        _ => return None,
    };
    is_id(id).then_some((action, id))
}

pub fn now_label() -> &'static str {
    t!(th: "ส่งทันที", en: "Send now")
}

pub fn next_label() -> &'static str {
    t!(th: "ส่งใน Turn ถัดไป", en: "Send in next turn")
}

pub fn queue_label(rank: usize) -> String {
    format!("{} #{rank}", t!(th: "คิว", en: "Queue"))
}

pub fn cancel_label() -> &'static str {
    t!(th: "ยกเลิกคิว", en: "Cancel queue")
}

/// The chat line for a button 1 press while a turn runs.
pub fn refused_text() -> &'static str {
    t!(
        th: "⏳ มี turn กำลังทำงาน: รอให้จบแล้วกดใหม่",
        en: "⏳ A turn is running: wait for it to end, then press again"
    )
}

/// The card text: `No. X`, the quoted excerpt and the status line.
pub fn text(held: &Held, view: View) -> String {
    let head = format!(
        "📨 No. {} {}",
        held.no,
        t!(th: "ข้อความรอส่ง", en: "held message")
    );
    let status = match (held.status, view) {
        (Status::Sent, _) => t!(th: "ส่งแล้ว", en: "Sent"),
        (Status::Queued, View::TurnRunning) => {
            t!(th: "เข้าคิวแล้ว: ส่งเมื่อ turn นี้จบ", en: "Queued: sent when this turn ends")
        }
        (_, View::TurnRunning) => {
            t!(th: "รอ turn ปัจจุบันจบ", en: "Waiting for the current turn to end")
        }
        (_, View::TurnEnded | View::Restarted) => {
            t!(th: "ยังไม่ได้ส่ง: กดส่งทันที", en: "Not sent: press Send now")
        }
    };
    format!(
        "{head}\n> {}\n{status}",
        crate::job_hold::excerpt(&held.prompt)
    )
}

/// The card's one row of 3 buttons per the design's state table; `rank` = 1-based queue
/// position ([`rank`]) shown on button 2 while `Queued`.
pub fn components(held: &Held, rank: Option<usize>, view: View) -> Vec<Component> {
    let running = view == View::TurnRunning;
    let queued = held.status == Status::Queued && running;
    let sent = held.status == Status::Sent;
    let now_on = !sent && !running;
    let button = |action: Action, label: String, style: ButtonStyle, enabled: bool| {
        Component::Button(Button {
            id: None,
            custom_id: Some(custom_id(action, &held.id)),
            disabled: !enabled,
            emoji: None,
            label: Some(label),
            style,
            url: None,
            sku_id: None,
        })
    };
    let next = match (queued, rank) {
        (true, Some(rank)) => queue_label(rank),
        _ => next_label().to_owned(),
    };
    vec![Component::ActionRow(ActionRow {
        id: None,
        components: vec![
            button(
                Action::Now,
                now_label().to_owned(),
                if now_on {
                    ButtonStyle::Success
                } else {
                    ButtonStyle::Secondary
                },
                now_on,
            ),
            button(
                Action::Next,
                next,
                ButtonStyle::Primary,
                running && held.status == Status::Waiting,
            ),
            button(
                Action::Cancel,
                cancel_label().to_owned(),
                ButtonStyle::Danger,
                queued,
            ),
        ],
    })]
}

/// The card message: no ✖ (`DeleteButton::Never`).
pub fn message(held: &Held, rank: Option<usize>, view: View) -> Message {
    Message {
        content: text(held, view),
        components: components(held, rank, view),
        delete_button: DeleteButton::Never,
        ..Message::default()
    }
}

/// [`message`] as an edit of the posted card.
pub fn edit(held: &Held, rank: Option<usize>, view: View) -> Edit {
    Edit {
        content: Some(text(held, view)),
        components: Some(components(held, rank, view)),
        delete_button: DeleteButton::Never,
        ..Edit::default()
    }
}

/// The posted card's message; None before [`insert`] set it.
pub fn card_ref(held: &Held) -> Option<MessageRef> {
    Some(MessageRef {
        channel: Id::new_checked(held.channel)?,
        message: Id::new_checked(held.card)?,
    })
}

/// Queues a repaint of every `Queued` card in `all` (one thread) except `skip` with its rank.
pub fn repaint_queued(queue: &EditQueue, all: &[Held], skip: u64) {
    for held in all
        .iter()
        .filter(|h| h.status == Status::Queued && h.card != skip)
    {
        if let Some(target) = card_ref(held) {
            queue.queue_edit(target, edit(held, rank(all, held), View::TurnRunning));
        }
    }
}

/// Boot: [`reset_on_boot`], then every reset card repainted to the restart row. A store error
/// is logged and boot goes on.
pub fn boot_repaint(cards: &Cards, queue: &EditQueue) {
    match reset_on_boot(cards) {
        Ok(reset) => {
            for held in &reset {
                if let Some(target) = card_ref(held) {
                    queue.queue_edit(target, edit(held, None, View::Restarted));
                }
            }
        }
        Err(error) => tracing::error!(
            op = "held_message",
            %error,
            next = "held cards keep their pre-restart buttons",
            "held: restart reset failed"
        ),
    }
}

/// What a button 1 press needs to replay the held text as a typed owner message.
pub struct Replay {
    /// The thread's open gate takes the text as its answer (`gate_card::Replies`); None = no gates.
    pub replies: Option<crate::gate_card::Replies>,
    /// The job queue the dispatcher feeds.
    pub jobs: tokio::sync::mpsc::UnboundedSender<crate::dispatch::Job>,
}

/// 1-based rank of `held` among the `Queued` cards of `all` (one thread) by `queued_seq`.
pub fn rank(all: &[Held], held: &Held) -> Option<usize> {
    let seq = held.queued_seq.filter(|_| held.status == Status::Queued)?;
    Some(
        all.iter()
            .filter(|h| h.status == Status::Queued && h.queued_seq.is_some_and(|s| s < seq))
            .count()
            + 1,
    )
}

/// The one prompt for the queued cards at turn end, in the given (queue) order. 1 card and no
/// gate = its text as is; 2+ get an English wrapper; `gate_open` prepends [`GATE_NOTE`].
pub fn flush_prompt(queued: &[Held], gate_open: bool) -> String {
    let body = match queued {
        [one] => one.prompt.clone(),
        _ => {
            let items: Vec<String> = queued
                .iter()
                .enumerate()
                .map(|(i, h)| format!("{}. (card No. {})\n{}", i + 1, h.no, h.prompt))
                .collect();
            format!(
                "The owner sent these {} messages while the previous turn ran, in queue order:\n\n{}",
                queued.len(),
                items.join("\n\n")
            )
        }
    };
    if gate_open {
        format!("{GATE_NOTE}\n\n{body}")
    } else {
        body
    }
}

/// Hex ids only.
fn is_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn new_id() -> String {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).expect("OS random source");
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn state_json(held: &Held) -> rusqlite::Result<String> {
    serde_json::to_string(held)
        .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))
}

/// Live held rows, of one channel or (None) all; an unreadable state is skipped with a warning.
fn rows(tx: &Transaction<'_>, channel: Option<i64>) -> rusqlite::Result<Vec<Held>> {
    let mut stmt = tx.prepare(
        "SELECT message_id, state FROM cards WHERE kind = ?1
         AND (?2 IS NULL OR channel_id = ?2) AND (expires_at IS NULL OR expires_at > ?3)
         ORDER BY id",
    )?;
    let raw = stmt
        .query_map((KIND, channel, now()), |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(raw
        .into_iter()
        .filter_map(
            |(message_id, state)| match serde_json::from_str::<Held>(&state) {
                Ok(held) => Some(held),
                Err(error) => {
                    tracing::warn!(op = "held_message", message_id, %error, "held: bad state skipped");
                    None
                }
            },
        )
        .collect())
}

fn put(tx: &Transaction<'_>, held: &Held) -> rusqlite::Result<()> {
    tx.execute(
        "UPDATE cards SET state = ?2, expires_at = ?3 WHERE message_id = ?1 AND kind = ?4",
        (sql_id(held.card)?, state_json(held)?, now() + KEEP_S, KIND),
    )?;
    Ok(())
}

/// Stores `held` as the card posted as `card`; sets `held.card`. Drops expired card rows.
pub fn insert(cards: &Cards, card: Id<MessageMarker>, held: &mut Held) -> rusqlite::Result<()> {
    held.card = card.get();
    let channel = sql_id(held.channel)?;
    let message = sql_id(held.card)?;
    let state = state_json(held)?;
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

/// The live card on `card` whose id is `id`; None when gone or the id does not match.
pub fn load(cards: &Cards, card: Id<MessageMarker>, id: &str) -> rusqlite::Result<Option<Held>> {
    let message = sql_id(card.get())?;
    let state: Option<String> = cards
        .conn()
        .query_row(
            "SELECT state FROM cards WHERE message_id = ?1 AND kind = ?2
             AND (expires_at IS NULL OR expires_at > ?3)",
            (message, KIND, now()),
            |row| row.get(0),
        )
        .optional()?;
    Ok(state
        .and_then(|s| serde_json::from_str::<Held>(&s).ok())
        .filter(|held| held.id == id))
}

/// Overwrites the stored state of `held` (by `held.card`) and renews its 14 days.
pub fn save(cards: &Cards, held: &Held) -> rusqlite::Result<()> {
    common::store::write(&mut cards.conn(), |tx| put(tx, held))
}

/// Every live card of `channel`, in post order.
pub fn list(cards: &Cards, channel: Id<ChannelMarker>) -> rusqlite::Result<Vec<Held>> {
    let channel = sql_id(channel.get())?;
    common::store::write(&mut cards.conn(), |tx| rows(tx, Some(channel)))
}

/// The `No.` of the next hold in `channel`: 1 when no card waits or is queued, else one past
/// the highest number the thread used.
pub fn next_no(cards: &Cards, channel: Id<ChannelMarker>) -> rusqlite::Result<u32> {
    let all = list(cards, channel)?;
    if all.iter().all(|h| h.status == Status::Sent) {
        return Ok(1);
    }
    Ok(all.iter().map(|h| h.no).max().unwrap_or(0) + 1)
}

/// Applies `change` to the card `id` on `card` in one transaction; None when gone.
fn update(
    cards: &Cards,
    card: Id<MessageMarker>,
    id: &str,
    mut change: impl FnMut(&mut Held, &[Held]),
) -> rusqlite::Result<Option<Held>> {
    let message = card.get();
    common::store::write(&mut cards.conn(), |tx| {
        let all = rows(tx, None)?;
        let Some(mut held) = all
            .iter()
            .find(|h| h.card == message && h.id == id)
            .cloned()
        else {
            return Ok(None);
        };
        let thread: Vec<Held> = all
            .iter()
            .filter(|h| h.channel == held.channel)
            .cloned()
            .collect();
        let before = held.clone();
        change(&mut held, &thread);
        if held != before {
            put(tx, &held)?;
        }
        Ok(Some(held))
    })
}

/// Button 2: `Queued` with the next press order, only while `Waiting` and `running` (the
/// thread's running job) is the card's `turn_job`. A late press returns the card unchanged
/// (`Waiting`): the caller repaints the ended row. None = gone.
pub fn press_next(
    cards: &Cards,
    card: Id<MessageMarker>,
    id: &str,
    running: Option<&str>,
) -> rusqlite::Result<Option<Held>> {
    update(cards, card, id, |held, thread| {
        if held.status != Status::Waiting || running != Some(held.turn_job.as_str()) {
            return;
        }
        let seq = thread
            .iter()
            .filter_map(|h| h.queued_seq)
            .max()
            .unwrap_or(0)
            + 1;
        held.status = Status::Queued;
        held.queued_seq = Some(seq);
    })
}

/// Button 3: a `Queued` card back to `Waiting`; others unchanged. The caller repaints the
/// thread's other queued cards with their new [`rank`] from [`list`].
pub fn cancel(cards: &Cards, card: Id<MessageMarker>, id: &str) -> rusqlite::Result<Option<Held>> {
    update(cards, card, id, |held, _| {
        if held.status == Status::Queued {
            held.status = Status::Waiting;
            held.queued_seq = None;
        }
    })
}

/// Button 1: `Sent` unless already sent. Returns the card before the change, so `Sent` in the
/// result means it was sent already (nothing to replay). None = gone.
pub fn mark_sent(
    cards: &Cards,
    card: Id<MessageMarker>,
    id: &str,
) -> rusqlite::Result<Option<Held>> {
    let mut before = None;
    update(cards, card, id, |held, _| {
        before = Some(held.clone());
        held.status = Status::Sent;
    })?;
    Ok(before)
}

/// Turn end: every `Queued` card of `channel` held during `turn_job`, in queue order, now
/// marked `Sent` in the store.
pub fn take_queued(
    cards: &Cards,
    channel: Id<ChannelMarker>,
    turn_job: &str,
) -> rusqlite::Result<Vec<Held>> {
    let channel = sql_id(channel.get())?;
    common::store::write(&mut cards.conn(), |tx| {
        let mut queued: Vec<Held> = rows(tx, Some(channel))?
            .into_iter()
            .filter(|h| h.status == Status::Queued && h.turn_job == turn_job)
            .collect();
        queued.sort_by_key(|h| h.queued_seq);
        for held in &mut queued {
            held.status = Status::Sent;
            put(tx, held)?;
        }
        Ok(queued)
    })
}

/// Boot: every live card not `Sent` back to `Waiting` with no queue mark; returns them for the
/// restart repaint.
pub fn reset_on_boot(cards: &Cards) -> rusqlite::Result<Vec<Held>> {
    let reset = common::store::write(&mut cards.conn(), |tx| {
        let mut reset: Vec<Held> = rows(tx, None)?
            .into_iter()
            .filter(|h| h.status != Status::Sent)
            .collect();
        for held in &mut reset {
            held.status = Status::Waiting;
            held.queued_seq = None;
            put(tx, held)?;
        }
        Ok(reset)
    })?;
    tracing::info!(
        op = "held_message",
        count = reset.len(),
        "held: restart reset"
    );
    Ok(reset)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cards() -> (tempfile::TempDir, Cards) {
        let dir = tempfile::tempdir().unwrap();
        let conn = common::store::open(&dir.path().join("bot.db"), &[crate::MIGRATIONS]).unwrap();
        (dir, Cards::new(conn))
    }

    const CH: u64 = 7;

    fn hold(cards: &Cards, card: u64, prompt: &str) -> Held {
        let channel = Id::new(CH);
        let no = next_no(cards, channel).unwrap();
        let mut held = Held::new(channel, no, prompt, None, "job1");
        insert(cards, Id::new(card), &mut held).unwrap();
        held
    }

    fn buttons(components: &[Component]) -> Vec<(ButtonStyle, bool, String)> {
        let [Component::ActionRow(row)] = components else {
            panic!("one row expected: {components:?}")
        };
        row.components
            .iter()
            .map(|c| match c {
                Component::Button(b) => (b.style, b.disabled, b.label.clone().unwrap_or_default()),
                other => panic!("button expected: {other:?}"),
            })
            .collect()
    }

    fn sample(status: Status) -> Held {
        Held {
            status,
            queued_seq: (status == Status::Queued).then_some(1),
            ..Held::new(Id::new(CH), 3, "hello", None, "job1")
        }
    }

    #[test]
    fn rows_follow_the_state_table() {
        use ButtonStyle::*;
        let b = buttons(&components(
            &sample(Status::Waiting),
            None,
            View::TurnRunning,
        ));
        assert_eq!(
            b.iter().map(|x| (x.0, x.1)).collect::<Vec<_>>(),
            [(Secondary, true), (Primary, false), (Danger, true)]
        );
        assert_eq!(b[1].2, next_label());

        let b = buttons(&components(
            &sample(Status::Queued),
            Some(2),
            View::TurnRunning,
        ));
        assert_eq!(
            b.iter().map(|x| (x.0, x.1)).collect::<Vec<_>>(),
            [(Secondary, true), (Primary, true), (Danger, false)]
        );
        assert_eq!(b[1].2, queue_label(2));
        assert!(b[1].2.ends_with(" #2"));

        for view in [View::TurnEnded, View::Restarted] {
            for status in [Status::Waiting, Status::Queued] {
                let b = buttons(&components(&sample(status), Some(1), view));
                assert_eq!(
                    b.iter().map(|x| (x.0, x.1)).collect::<Vec<_>>(),
                    [(Success, false), (Primary, true), (Danger, true)],
                    "{status:?} {view:?}"
                );
            }
        }

        for view in [View::TurnRunning, View::TurnEnded, View::Restarted] {
            let b = buttons(&components(&sample(Status::Sent), None, view));
            assert!(b.iter().all(|x| x.1), "sent: all disabled");
        }

        let m = message(&sample(Status::Waiting), None, View::TurnRunning);
        assert_eq!(m.delete_button, DeleteButton::Never);
        assert_eq!(buttons(&m.components).len(), 3);
        assert!(m.content.contains("No. 3"));
        assert!(m.content.contains("> hello"));
    }

    #[test]
    fn custom_id_round_trips_and_rejects_bad_ids() {
        let id = "0123456789abcdef0123456789abcdef";
        for action in [Action::Now, Action::Next, Action::Cancel] {
            let cid = custom_id(action, id);
            assert!(cid.starts_with("saengharness:held:"));
            assert_eq!(parse(&cid), Some((action, id)));
        }
        for bad in [
            "saengharness:held:next:0123456789ABCDEF0123456789abcdef",
            "saengharness:held:next:0123",
            "saengharness:held:skip:0123456789abcdef0123456789abcdef",
            "saengharness:notice:0123456789abcdef0123456789abcdef",
            "saengharness:held:next",
        ] {
            assert_eq!(parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn next_ranks_by_press_order_and_cancel_reranks() {
        let (_dir, cards) = cards();
        let a = hold(&cards, 101, "a");
        let b = hold(&cards, 102, "b");
        let c = hold(&cards, 103, "c");
        assert_eq!((a.no, b.no, c.no), (1, 2, 3));
        for (card, h) in [(103, &c), (101, &a), (102, &b)] {
            let held = press_next(&cards, Id::new(card), &h.id, Some("job1")).unwrap();
            assert_eq!(held.unwrap().status, Status::Queued);
        }
        let ranks = |cards: &Cards| {
            let all = list(cards, Id::new(CH)).unwrap();
            all.iter().map(|h| rank(&all, h)).collect::<Vec<_>>()
        };
        assert_eq!(ranks(&cards), [Some(2), Some(3), Some(1)]);

        let back = cancel(&cards, Id::new(103), &c.id).unwrap().unwrap();
        assert_eq!((back.status, back.queued_seq), (Status::Waiting, None));
        assert_eq!(ranks(&cards), [Some(1), Some(2), None]);

        // Late press: the card's turn no longer runs.
        let late = press_next(&cards, Id::new(103), &c.id, Some("job2"))
            .unwrap()
            .unwrap();
        assert_eq!(late.status, Status::Waiting);
        // Wrong id on the card = gone.
        assert_eq!(
            press_next(&cards, Id::new(103), &a.id, Some("job1")).unwrap(),
            None
        );
    }

    #[test]
    fn take_queued_returns_press_order_and_marks_sent() {
        let (_dir, cards) = cards();
        let a = hold(&cards, 101, "a");
        let b = hold(&cards, 102, "b");
        let c = hold(&cards, 103, "c");
        press_next(&cards, Id::new(102), &b.id, Some("job1")).unwrap();
        press_next(&cards, Id::new(101), &a.id, Some("job1")).unwrap();
        let taken = take_queued(&cards, Id::new(CH), "job1").unwrap();
        assert_eq!(
            taken.iter().map(|h| h.prompt.as_str()).collect::<Vec<_>>(),
            ["b", "a"]
        );
        let all = list(&cards, Id::new(CH)).unwrap();
        let status = |id: &str| all.iter().find(|h| h.id == id).unwrap().status;
        assert_eq!(
            (status(&a.id), status(&b.id), status(&c.id)),
            (Status::Sent, Status::Sent, Status::Waiting)
        );
        assert!(take_queued(&cards, Id::new(CH), "job1").unwrap().is_empty());
        // c still waits, so numbering continues; once all are sent it restarts at 1.
        assert_eq!(next_no(&cards, Id::new(CH)).unwrap(), 4);
        mark_sent(&cards, Id::new(103), &c.id).unwrap();
        assert_eq!(next_no(&cards, Id::new(CH)).unwrap(), 1);
    }

    #[test]
    fn flush_prompt_single_multi_and_gate_note() {
        let mut a = sample(Status::Sent);
        a.prompt = "first".into();
        a.no = 3;
        let mut b = sample(Status::Sent);
        b.prompt = "second".into();
        b.no = 1;
        assert_eq!(flush_prompt(std::slice::from_ref(&a), false), "first");
        assert_eq!(
            flush_prompt(&[a.clone(), b.clone()], false),
            "The owner sent these 2 messages while the previous turn ran, in queue order:\n\n\
             1. (card No. 3)\nfirst\n\n2. (card No. 1)\nsecond"
        );
        let gated = flush_prompt(std::slice::from_ref(&a), true);
        assert!(gated.starts_with("[Automatic delivery]"));
        assert!(gated.contains("NOT an answer"));
        assert!(gated.contains("stays undecided"));
        assert!(gated.ends_with("\n\nfirst"));
    }

    #[test]
    fn reset_on_boot_clears_queue_marks() {
        let (_dir, cards) = cards();
        let a = hold(&cards, 101, "a");
        let b = hold(&cards, 102, "b");
        let c = hold(&cards, 103, "c");
        press_next(&cards, Id::new(101), &a.id, Some("job1")).unwrap();
        mark_sent(&cards, Id::new(103), &c.id).unwrap();
        let reset = reset_on_boot(&cards).unwrap();
        assert_eq!(
            reset.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(),
            [a.id.as_str(), b.id.as_str()]
        );
        for held in list(&cards, Id::new(CH)).unwrap() {
            let want = if held.id == c.id {
                Status::Sent
            } else {
                Status::Waiting
            };
            assert_eq!(
                (held.status, held.queued_seq.is_none() || held.id == c.id),
                (want, true)
            );
        }
    }
}
