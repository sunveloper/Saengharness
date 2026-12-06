//! Per-thread settings card, phase 1 (design `docs/designs/thread-settings.md` D1-D5, D9): a new
//! Anvil thread bound to a repo posts a card with the Mode select (Orchestrator | Direct) and a
//! Start button; its first owner turn waits for Start (`Jobs::settings_hold`). The stored mode
//! feeds the ONE mode resolver [`resolve`] (`Backends::agent_mode`), so `harness::argv --agent`,
//! the job card and the multi-item block follow it. No Workspace select (phase 2).
//! Store: table `thread_settings`, a step of [`crate::MIGRATIONS`]; the parked first turn is a
//! JSON [`Parked`] in its `prompt` column, so a restart keeps it (gap G-P1).

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use twilight_model::channel::message::component::ButtonStyle;
use twilight_model::channel::message::embed::Embed;
use twilight_model::id::Id;
use twilight_model::id::marker::ChannelMarker;

use crate::cards::{PREFIX, sql_id};
use crate::dispatch::{Job, TurnKind};
use crate::orchestrator::Mode;
use crate::out::{DeleteButton, Message, MessageRef};
use crate::t;

/// The custom id kind: `saengharness:tset:<mode|start>:<channel>`.
pub const KIND: &str = "tset";
const BLURPLE: u32 = 0x5865F2;
const GREEN: u32 = 0x2ECC71;

/// One row per thread; `started` = Start pressed (or the thread never waited); `prompt` = the
/// parked first turn ([`Parked`] JSON), NULL when none waits.
pub const SCHEMA: &str = "CREATE TABLE thread_settings (
    channel INTEGER PRIMARY KEY,
    mode TEXT NOT NULL,
    started INTEGER NOT NULL DEFAULT 0,
    prompt TEXT,
    updated_at REAL
);";

/// The stored Mode pick.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    Orchestrator,
    Direct,
}

impl Choice {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Orchestrator => "orchestrator",
            Self::Direct => "direct",
        }
    }

    /// Exact text only (a select value any client can send); anything else is `None`.
    pub fn parse(text: &str) -> Option<Self> {
        [Self::Orchestrator, Self::Direct]
            .into_iter()
            .find(|c| c.as_str() == text)
    }

    fn of(mode: Mode) -> Self {
        match mode {
            Mode::Orchestrator => Self::Orchestrator,
            Mode::Direct => Self::Direct,
        }
    }

    fn description(self) -> &'static str {
        match self {
            Self::Orchestrator => t!(
                th: "วางแผน แบ่งงานให้ sub-agent ตามบทบาท แล้วตรวจผล",
                en: "Plans, briefs role sub-agents, verifies"
            ),
            Self::Direct => t!(th: "agent เดียวทำงานเองทั้งหมด", en: "One agent does the work itself"),
        }
    }
}

/// Why the Mode select is locked to Direct (the card shows it greyed with the reason).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lock {
    /// `[orchestrator] enabled = false`.
    ConfigOff,
    /// A card thread (`SessionStore::is_card`) always runs Direct.
    CardThread,
    /// The thread's Anvil profile has `orchestrator = false`.
    ProfileOptOut,
}

impl Lock {
    pub fn reason(self) -> &'static str {
        match self {
            Self::ConfigOff => t!(
                th: "`[orchestrator] enabled = false` ใน config: ใช้ได้แค่ Direct",
                en: "`[orchestrator] enabled = false` in config: Direct only"
            ),
            Self::CardThread => t!(
                th: "thread ของการ์ดงานใช้ Direct เสมอ",
                en: "A card thread always runs Direct"
            ),
            Self::ProfileOptOut => t!(
                th: "profile ของ thread นี้ตั้ง `orchestrator = false`: ใช้ได้แค่ Direct",
                en: "This thread's profile sets `orchestrator = false`: Direct only"
            ),
        }
    }
}

/// The resolver's lock for an Anvil `backend`; `None` = the owner may pick (or not Anvil).
pub fn lock(enabled: bool, backend: &str, card: bool, profile_ok: bool) -> Option<Lock> {
    crate::harness::backend_profile(backend)?;
    if !enabled {
        Some(Lock::ConfigOff)
    } else if card {
        Some(Lock::CardThread)
    } else if !profile_ok {
        Some(Lock::ProfileOptOut)
    } else {
        None
    }
}

/// D2, the ONE mode resolver: stored `direct` = Direct; stored `orchestrator` or none = today's
/// [`crate::orchestrator::mode`] (config kill-switch, card thread and an opted-out profile still
/// force Direct).
pub fn resolve(
    stored: Option<Choice>,
    enabled: bool,
    backend: &str,
    card: bool,
    profile_ok: bool,
) -> Mode {
    match stored {
        Some(Choice::Direct) => Mode::Direct,
        _ => crate::orchestrator::mode(enabled, backend, card, profile_ok),
    }
}

/// G-P4: only an owner turn ever waits for Start; goal loop, scheduler/bot turns, retries,
/// feedback asks and `!browser` run with the stored or default settings.
pub fn parks(kind: TurnKind) -> bool {
    kind == TurnKind::Owner
}

/// The parked first turn, as stored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Parked {
    pub prompt: String,
    /// The owner's message id (attachments resolve from it while the process lives).
    pub message: Option<u64>,
    pub new_thread: bool,
    /// The settings card's message id.
    pub card: Option<u64>,
}

impl Parked {
    pub fn of(job: &Job, card: Option<u64>) -> Self {
        Self {
            prompt: job.prompt.clone(),
            message: job.message.map(|m| m.message.get()),
            new_thread: job.new_thread,
            card,
        }
    }

    /// The owner turn Start re-queues. The repo is already bound (`pending_repo.txt`), so the
    /// job carries none (no second owner-emails ask); a one-turn backend override is not kept.
    pub fn into_job(self, channel: Id<ChannelMarker>) -> Job {
        Job {
            message: self
                .message
                .and_then(Id::new_checked)
                .map(|message| MessageRef { channel, message }),
            new_thread: self.new_thread,
            ..Job::synthetic(channel, self.prompt, TurnKind::Owner)
        }
    }

    pub fn card_ref(&self, channel: Id<ChannelMarker>) -> Option<MessageRef> {
        Some(MessageRef {
            channel,
            message: Id::new_checked(self.card?)?,
        })
    }
}

/// One thread's row.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Stored {
    /// `None` = unknown stored text, read as the default (WARN).
    pub mode: Option<Choice>,
    pub started: bool,
    pub parked: Option<Parked>,
}

/// A card control press the router hands the job side.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Press {
    Pick(Choice),
    Start,
}

/// Which control a custom id names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Control {
    Mode,
    Start,
}

/// `saengharness:tset:<mode|start>:<channel>`.
pub fn custom_id(control: Control, channel: u64) -> String {
    let action = match control {
        Control::Mode => "mode",
        Control::Start => "start",
    };
    format!("{PREFIX}{KIND}:{action}:{channel}")
}

/// The control and channel of a custom id; `None` for anything malformed.
pub fn parse(custom_id: &str) -> Option<(Control, u64)> {
    let rest = custom_id.strip_prefix(PREFIX)?.strip_prefix(KIND)?;
    let (action, channel) = rest.strip_prefix(':')?.split_once(':')?;
    let control = match action {
        "mode" => Control::Mode,
        "start" => Control::Start,
        _ => return None,
    };
    match channel.parse::<u64>() {
        Ok(channel) if channel != 0 => Some((control, channel)),
        _ => None,
    }
}

/// An extra line on the card after a store failure or a dropped parked turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Note {
    NotSaved,
    Dropped,
}

impl Note {
    fn text(self) -> &'static str {
        match self {
            Self::NotSaved => t!(
                th: "❌ บันทึกไม่สำเร็จ: turn จะใช้ค่า default",
                en: "❌ Not saved: the turn runs with the defaults"
            ),
            Self::Dropped => t!(
                th: "🛑 ยกเลิก turn ที่รออยู่แล้ว: ข้อความถัดไปจะรอปุ่มเริ่มอีกครั้ง",
                en: "🛑 The waiting turn was dropped: the next message waits for Start again"
            ),
        }
    }
}

/// The card: `mode` = the resolver's answer now, `lock` = why the select is greyed.
pub fn card(
    channel: u64,
    mode: Mode,
    lock: Option<Lock>,
    started: bool,
    note: Option<Note>,
) -> Message {
    let label = mode.label();
    let mut lines = vec![
        t!(
            th: "เลือกโหมดของ thread นี้ แล้วกด **เริ่ม**: turn แรกจะรอจนกว่าจะกด",
            en: "Pick this thread's mode, then press **Start**: the first turn waits for it"
        )
        .to_owned(),
        t!(
            th: format!("🎼 โหมด: **{label}**"),
            en: format!("🎼 Mode: **{label}**")
        ),
    ];
    if let Some(lock) = lock {
        lines.push(format!("🔒 {}", lock.reason()));
    }
    if started {
        lines.push(
            t!(
                th: "▶️ เริ่มแล้ว: เปลี่ยนโหมดมีผลตั้งแต่ turn ถัดไป",
                en: "▶️ Started: a mode change applies from the next turn"
            )
            .to_owned(),
        );
    }
    if let Some(note) = note {
        lines.push(note.text().to_owned());
    }
    let shown = Choice::of(mode);
    let options = [Choice::Orchestrator, Choice::Direct]
        .into_iter()
        .map(|c| {
            crate::components::option(
                Mode::label(match c {
                    Choice::Orchestrator => Mode::Orchestrator,
                    Choice::Direct => Mode::Direct,
                })
                .to_owned(),
                c.as_str().to_owned(),
                Some(c.description().to_owned()),
                None,
                c == shown,
            )
        })
        .collect();
    Message {
        embeds: vec![Embed {
            author: None,
            color: Some(if started { GREEN } else { BLURPLE }),
            description: Some(lines.join("\n")),
            fields: Vec::new(),
            footer: None,
            image: None,
            kind: "rich".to_owned(),
            provider: None,
            thumbnail: None,
            timestamp: None,
            title: Some(t!(th: "⚙️ ตั้งค่า thread", en: "⚙️ Thread settings").to_owned()),
            url: None,
            video: None,
        }],
        components: vec![
            crate::components::row(vec![crate::components::select(
                custom_id(Control::Mode, channel),
                t!(th: "โหมด...", en: "Mode...").to_owned(),
                options,
                lock.is_some(),
            )]),
            crate::components::row(vec![crate::components::button(
                custom_id(Control::Start, channel),
                t!(th: "เริ่ม", en: "Start"),
                Some("▶️"),
                ButtonStyle::Success,
                started,
            )]),
        ],
        delete_button: DeleteButton::Never,
        ..Message::default()
    }
}

/// G-P2: the reply to an owner message while the first turn waits for Start.
pub fn press_start_text() -> &'static str {
    t!(
        th: "⚙️ กด **เริ่ม** บนการ์ดตั้งค่า thread ก่อน: ข้อความนี้ยังไม่ถูกส่ง",
        en: "⚙️ Press **Start** on the thread settings card first: this message was not sent"
    )
}

/// `!settings` outside an Anvil thread bound to a repo.
pub fn needs_repo_text() -> &'static str {
    t!(
        th: "❌ `!settings` ใช้ใน thread Anvil ที่ผูก repo ไว้เท่านั้น",
        en: "❌ `!settings` works in an Anvil thread bound to a repo"
    )
}

/// The `!kill` label of a dropped parked turn (G-P3).
pub fn dropped_label() -> String {
    "parked first turn (thread settings)".to_owned()
}

/// `channel`'s row; `None` = no row or a read failure (ERROR logged: the defaults apply).
pub fn load(conn: &Connection, channel: u64) -> Option<Stored> {
    let read = sql_id(channel).and_then(|id| {
        conn.query_row(
            "SELECT mode, started, prompt FROM thread_settings WHERE channel = ?1",
            [id],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, Option<String>>(2)?,
                ))
            },
        )
        .optional()
    });
    let (mode, started, prompt) = match read {
        Ok(row) => row?,
        Err(error) => {
            tracing::error!(op = "thread_settings.load", channel, %error, next = "defaults", "thread settings: not read");
            return None;
        }
    };
    let choice = Choice::parse(&mode);
    if choice.is_none() {
        tracing::warn!(op = "thread_settings.load", channel, mode = %mode, next = "default mode", "thread settings: unknown mode text");
    }
    Some(Stored {
        mode: choice,
        started: started != 0,
        parked: prompt.and_then(|text| parked_of(channel, &text)),
    })
}

fn parked_of(channel: u64, text: &str) -> Option<Parked> {
    match serde_json::from_str(text) {
        Ok(parked) => Some(parked),
        Err(error) => {
            tracing::warn!(op = "thread_settings.load", channel, %error, next = "no parked turn", "thread settings: parked turn unreadable");
            None
        }
    }
}

fn log_write<T>(op: &str, channel: u64, result: &rusqlite::Result<T>) {
    if let Err(error) = result {
        tracing::error!(
            op,
            channel,
            %error,
            next = "card says not saved; the turn runs with the defaults",
            "thread settings: store write failed"
        );
    }
}

/// The Mode select: stores `choice`. A thread with no row counts as started (it never waited:
/// only [`hold`] creates a waiting row), so a pick from `!settings` never parks the next turn.
pub fn save(conn: &Connection, channel: u64, choice: Choice) -> rusqlite::Result<()> {
    let result = sql_id(channel).and_then(|id| {
        conn.execute(
            "INSERT INTO thread_settings (channel, mode, started, prompt, updated_at)
             VALUES (?1, ?2, 1, NULL, ?3)
             ON CONFLICT(channel) DO UPDATE SET mode = excluded.mode, updated_at = excluded.updated_at",
            params![id, choice.as_str(), common::clock::secs_f64()],
        )
        .map(drop)
    });
    log_write("thread_settings.save", channel, &result);
    if result.is_ok() {
        tracing::info!(
            op = "thread_settings.save",
            channel,
            mode = choice.as_str(),
            "thread settings: mode saved"
        );
    }
    result
}

/// D4: parks `parked` as `channel`'s first turn (row not started; the mode is kept).
pub fn hold(conn: &Connection, channel: u64, parked: &Parked) -> rusqlite::Result<()> {
    let result = serde_json::to_string(parked)
        .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))
        .and_then(|json| Ok((sql_id(channel)?, json)))
        .and_then(|(id, json)| {
            conn.execute(
                "INSERT INTO thread_settings (channel, mode, started, prompt, updated_at)
                 VALUES (?1, 'orchestrator', 0, ?2, ?3)
                 ON CONFLICT(channel) DO UPDATE SET prompt = excluded.prompt, updated_at = excluded.updated_at",
                params![id, json, common::clock::secs_f64()],
            )
            .map(drop)
        });
    log_write("thread_settings.hold", channel, &result);
    result
}

/// Start: `started = 1` and the parked turn taken (cleared), in one transaction, so a second
/// press re-queues nothing. `None` = no turn was waiting.
pub fn start(conn: &Connection, channel: u64) -> rusqlite::Result<Option<Parked>> {
    let result = (|| {
        let id = sql_id(channel)?;
        let tx = conn.unchecked_transaction()?;
        let prompt: Option<String> = tx
            .query_row(
                "SELECT prompt FROM thread_settings WHERE channel = ?1 AND started = 0",
                [id],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        tx.execute(
            "INSERT INTO thread_settings (channel, mode, started, prompt, updated_at)
             VALUES (?1, 'orchestrator', 1, NULL, ?2)
             ON CONFLICT(channel) DO UPDATE SET started = 1, prompt = NULL, updated_at = excluded.updated_at",
            params![id, common::clock::secs_f64()],
        )?;
        tx.commit()?;
        Ok(prompt)
    })();
    log_write("thread_settings.start", channel, &result);
    Ok(result?.and_then(|text| parked_of(channel, &text)))
}

/// G-P3 (`!kill`): takes the parked turn away without starting the thread. `None` = none waited.
pub fn take_parked(conn: &Connection, channel: u64) -> rusqlite::Result<Option<Parked>> {
    let result = (|| {
        let id = sql_id(channel)?;
        let tx = conn.unchecked_transaction()?;
        let prompt: Option<String> = tx
            .query_row(
                "SELECT prompt FROM thread_settings WHERE channel = ?1 AND started = 0",
                [id],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        tx.execute(
            "UPDATE thread_settings SET prompt = NULL, updated_at = ?2 WHERE channel = ?1",
            params![id, common::clock::secs_f64()],
        )?;
        tx.commit()?;
        Ok(prompt)
    })();
    log_write("thread_settings.drop", channel, &result);
    let parked = result?.and_then(|text| parked_of(channel, &text));
    if parked.is_some() {
        tracing::info!(
            op = "thread_settings.drop",
            channel,
            "thread settings: parked turn dropped"
        );
    }
    Ok(parked)
}
