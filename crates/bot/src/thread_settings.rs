//! Per-thread settings card (design `docs/designs/thread-settings.md` D1-D5, D9, phase 2 P0-P10):
//! a new Anvil thread bound to a repo posts a card with the Mode select (Orchestrator | Direct),
//! the Workspace select (In-place | Worktree) and a Start button; its first owner turn waits for
//! Start (`Jobs::settings_hold`). The stored mode feeds the ONE mode resolver [`resolve`]
//! (`Backends::agent_mode`); the stored workspace feeds the ONE workspace resolver
//! [`resolved_workspace`] (a card thread is always Direct and in place, both selects greyed)
//! (harness env `SAENGHARNESS_WORKSPACE`, the per-turn prompt line, the multi-item block, the
//! card). Store: table `thread_settings`, a step of [`crate::MIGRATIONS`]; the parked first turn
//! is a JSON [`Parked`] in its `prompt` column, so a restart keeps it (gap G-P1).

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

/// The custom id kind: `saengharness:tset:<mode|workspace|start|confirm>:<channel>`.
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

/// Phase 2 (P10): the workspace and the confirmed collision choice. Phase-1 rows read `worktree`
/// (their behaviour does not change); a row the bot creates names its workspace itself.
pub const WORKSPACE_SCHEMA: &str =
    "ALTER TABLE thread_settings ADD COLUMN workspace TEXT NOT NULL DEFAULT 'in_place';
ALTER TABLE thread_settings ADD COLUMN collisions_ok INTEGER NOT NULL DEFAULT 0;
UPDATE thread_settings SET workspace = 'worktree';";

/// Workspace switch (design `docs/designs/workspace-switch.md` D2): the branch an in-place thread
/// came from (restored on the way back) and the one-shot prompt flag (`workspace_switch` block,
/// the target workspace; cleared once injected).
pub const SWITCH_SCHEMA: &str = "ALTER TABLE thread_settings ADD COLUMN return_branch TEXT;
ALTER TABLE thread_settings ADD COLUMN switch_note TEXT;";

/// Mode switch (design D5): the one-shot prompt flag of a Mode pick that changed a started
/// thread's resolved mode (`mode_switch` block; the target [`Choice`] text; cleared once injected).
pub const MODE_NOTE_SCHEMA: &str = "ALTER TABLE thread_settings ADD COLUMN mode_note TEXT;";

/// Where a thread's code changes land.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Workspace {
    /// The checked-out branch of the repo itself, no worktree (P0-P9).
    InPlace,
    /// Today's flow: an integration worktree per task, a worktree per coder. A thread with no row
    /// reads it, so older threads keep their behaviour.
    #[default]
    Worktree,
}

impl Workspace {
    /// Stored text, select value and env value (`SAENGHARNESS_WORKSPACE`).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::InPlace => "in_place",
            Self::Worktree => "worktree",
        }
    }

    /// Exact text only; anything else is `None`.
    pub fn parse(text: &str) -> Option<Self> {
        [Self::InPlace, Self::Worktree]
            .into_iter()
            .find(|w| w.as_str() == text)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::InPlace => "In-place",
            Self::Worktree => "Worktree",
        }
    }

    fn description(self) -> &'static str {
        match self {
            Self::InPlace => t!(
                th: "แก้บน branch ที่ checkout อยู่โดยตรง ไม่สร้าง worktree",
                en: "Edits the checked-out branch directly, no worktree"
            ),
            Self::Worktree => t!(
                th: "งานละ worktree และ branch ของตัวเอง",
                en: "Each task in its own worktree and branch"
            ),
        }
    }
}

/// `[thread_settings] workspace`: the default a new thread gets when no earlier thread of its repo
/// exists (P8). A bad value warns once and reads `in_place`.
pub fn config_workspace(settings: &common::config::Settings) -> Workspace {
    let raw = settings.str(common::config::keys::THREAD_SETTINGS_WORKSPACE);
    Workspace::parse(raw.trim()).unwrap_or_else(|| {
        static WARNED: std::sync::Once = std::sync::Once::new();
        WARNED.call_once(|| {
            tracing::warn!(
                op = "thread_settings.config",
                key = "thread_settings.workspace",
                value = %raw,
                used = "in_place",
                "config: bad value, default used"
            )
        });
        Workspace::InPlace
    })
}

/// The other threads Discord lists under this thread's parent that are bound to the same
/// canonical repo path (P8), with their resolved workspace.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Earlier {
    pub threads: Vec<(u64, Workspace)>,
    /// The Discord listing failed: treated as none, the card says the check failed.
    pub failed: bool,
}

impl Earlier {
    /// The threads among them that work in place.
    pub fn in_place(&self) -> Vec<u64> {
        self.threads
            .iter()
            .filter(|(_, w)| *w == Workspace::InPlace)
            .map(|(id, _)| *id)
            .collect()
    }
}

/// P8: a new thread's workspace: `worktree` when an earlier thread of the repo exists, else the
/// config default (a failed listing counts as none).
pub fn default_workspace(config: Workspace, earlier: &Earlier) -> Workspace {
    if earlier.threads.is_empty() {
        config
    } else {
        Workspace::Worktree
    }
}

/// P8 through P11: the threads `thread_presence::listed` returns under `channel`'s parent (active
/// and archived), other than `channel`, whose bound repo (`pending_repo.txt`) is the same
/// canonical path as `channel`'s. Discord is the only source of existence: a thread missing from
/// the listing never counts, whatever the DB holds; a listed thread with no repo row never
/// counts. A failed parent lookup or listing = WARN `outcome=listing_failed`, `failed = true`.
/// `ge(id)` = thread `id` runs on the ge-web route ([`resolved_workspace`]).
pub async fn earlier(
    out: &crate::out::Out,
    sessions: &crate::session::SessionStore,
    channel: u64,
    ge: &(dyn Fn(u64) -> bool + Sync),
) -> Earlier {
    let Some(repo) = sessions.load_pending_repo(channel) else {
        return Earlier::default();
    };
    let Some(ch) = Id::<ChannelMarker>::new_checked(channel) else {
        return Earlier::default();
    };
    let listed = match out.thread_parent(ch).await {
        Ok(Some(parent)) => crate::thread_presence::listed(out, parent)
            .await
            .map(|threads| threads.into_iter().map(|t| t.id.get()).collect::<Vec<_>>()),
        Ok(None) => Ok(Vec::new()),
        Err(error) => Err(error),
    };
    let ids = match listed {
        Ok(ids) => ids,
        Err(error) => {
            tracing::warn!(op = "thread_settings.earlier", channel, repo = %repo, outcome = "listing_failed", %error, next = "treated as none; default in_place, card notes it", "thread settings: earlier threads not checked");
            return Earlier {
                threads: Vec::new(),
                failed: true,
            };
        }
    };
    let key = common::repo_identity::path_key(&repo);
    let threads: Vec<(u64, Workspace)> = ids
        .into_iter()
        .filter(|id| *id != channel)
        .filter(|id| {
            sessions
                .load_pending_repo(*id)
                .is_some_and(|r| common::repo_identity::path_key(&r) == key)
        })
        .map(|id| (id, resolved_workspace(sessions, id, ge(id))))
        .collect();
    tracing::info!(op = "thread_settings.earlier", channel, repo = %repo, threads = ?threads.iter().map(|(id, _)| *id).collect::<Vec<_>>(), in_place = ?threads.iter().filter(|(_, w)| *w == Workspace::InPlace).map(|(id, _)| *id).collect::<Vec<_>>(), "thread settings: earlier threads of the repo");
    Earlier {
        threads,
        failed: false,
    }
}

/// P5: the per-turn line of an in-place thread (English: a prompt to the backend); `None` in a
/// worktree thread. `branch` = the checked-out branch, `shared` = other in-place threads of the
/// repo.
pub fn prompt_line(workspace: Workspace, branch: Option<&str>, shared: &[u64]) -> Option<String> {
    if workspace != Workspace::InPlace {
        return None;
    }
    let on = match branch {
        Some(b) => format!("on branch {b}"),
        None => "on the checked-out branch".to_owned(),
    };
    let mut line = format!(
        "{PROMPT_HEADER} in-place {on}. One editing sub-agent at a time, no cwd, no worktree, no merge_branch/merge_main."
    );
    if !shared.is_empty() {
        let ids: Vec<String> = shared.iter().map(u64::to_string).collect();
        line.push_str(&format!(
            " Shared with thread(s) {}. Other threads may edit this checkout: run git status before editing, never revert or commit changes you did not make, stage only your own paths.",
            ids.join(", ")
        ));
    }
    // repo-branch-rules D1: a protected branch may be one the repo's hooks refuse commits on.
    if let Some(b @ ("main" | "master")) = branch {
        line.push_str(&format!(
            " Edit here first. Before you commit, follow this repo's branch rules and hooks: if they forbid commits on {b}, create the branch they require (git switch -c <name>) and merge it the way they require."
        ));
    }
    line.push(']');
    Some(line)
}

/// The per-turn workspace line's header; `session::transcript::INJECTED_BLOCK_HEADERS` strips it.
pub const PROMPT_HEADER: &str = "[Workspace:";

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
    /// The thread's profile runs on this bot's ge-web route (design ge-direct-format D1-D3):
    /// Direct and in place always.
    GeWeb,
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
            Self::GeWeb => t!(
                th: "Gemini Enterprise (aipass): ใช้ได้แค่ Direct + In-place",
                en: "Gemini Enterprise (aipass): Direct + In-place only"
            ),
        }
    }
}

/// The resolver's lock for an Anvil `backend`; `None` = the owner may pick (or not Anvil).
/// `ge` = the thread's profile runs on this bot's ge-web route.
pub fn lock(enabled: bool, backend: &str, card: bool, profile_ok: bool, ge: bool) -> Option<Lock> {
    crate::harness::backend_profile(backend)?;
    if !enabled {
        Some(Lock::ConfigOff)
    } else if card {
        Some(Lock::CardThread)
    } else if ge {
        Some(Lock::GeWeb)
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
    /// Unknown stored text reads `worktree` (WARN).
    pub workspace: Workspace,
    /// The owner confirmed in-place beside another in-place thread of the repo (P8).
    pub collisions_ok: bool,
    /// The branch the checkout was on before an in-place -> worktree switch.
    pub return_branch: Option<String>,
    /// Pending one-shot prompt flag: the workspace the thread switched to.
    pub switch_note: Option<Workspace>,
}

/// A card control press the router hands the job side.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Press {
    Pick(Choice),
    Workspace(Workspace),
    Start,
    /// "Allow code collisions and start": in-place stored with `collisions_ok`, then Start.
    Confirm,
}

/// Which control a custom id names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Control {
    Mode,
    Workspace,
    Start,
    Confirm,
}

/// `saengharness:tset:<mode|workspace|start|confirm>:<channel>`.
pub fn custom_id(control: Control, channel: u64) -> String {
    let action = match control {
        Control::Mode => "mode",
        Control::Workspace => "workspace",
        Control::Start => "start",
        Control::Confirm => "confirm",
    };
    format!("{PREFIX}{KIND}:{action}:{channel}")
}

/// The control and channel of a custom id; `None` for anything malformed.
pub fn parse(custom_id: &str) -> Option<(Control, u64)> {
    let rest = custom_id.strip_prefix(PREFIX)?.strip_prefix(KIND)?;
    let (action, channel) = rest.strip_prefix(':')?.split_once(':')?;
    let control = match action {
        "mode" => Control::Mode,
        "workspace" => Control::Workspace,
        "start" => Control::Start,
        "confirm" => Control::Confirm,
        _ => return None,
    };
    match channel.parse::<u64>() {
        Ok(channel) if channel != 0 => Some((control, channel)),
        _ => None,
    }
}

/// An extra line on the card after a store failure or a dropped parked turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Note {
    NotSaved,
    Dropped,
    /// P10/D5: a workspace switch while the task phase is not idle.
    Busy,
    /// Workspace switch refused: uncommitted tracked changes in the checkout.
    Dirty,
    /// Another in-place thread shares the repo and the checkout is off `main`/`master`.
    SharedOffMain {
        threads: Vec<u64>,
    },
    /// No `main`/`master` branch to switch the checkout to.
    NoMain,
    /// Switched to in-place with leftovers (open task, dirty checkout, integration worktree with
    /// work, branch not restored): stored; the next turn's `workspace_switch` line lists them.
    Handed,
    /// A git step failed.
    GitFailed {
        error: String,
    },
    /// A Mode or Workspace change on a card thread: refused, it stays Direct and in place.
    CardThread,
    /// A Mode or Workspace change on a ge-web thread: refused, it stays Direct and in place.
    GeWeb,
}

impl Note {
    fn text(&self) -> String {
        match self {
            Self::Dirty => t!(
                th: "❌ เปลี่ยน workspace ไม่ได้: มีไฟล์ที่แก้ไขแล้วยังไม่ commit ใน checkout",
                en: "❌ Workspace not changed: the checkout has uncommitted changes"
            )
            .to_owned(),
            Self::SharedOffMain { threads } => {
                let ids = threads
                    .iter()
                    .map(u64::to_string)
                    .collect::<Vec<_>>()
                    .join(", ");
                t!(
                    th: format!("❌ เปลี่ยน workspace ไม่ได้: thread {ids} ใช้ in-place ร่วมกัน และ checkout ไม่ได้อยู่บน main/master"),
                    en: format!("❌ Workspace not changed: thread(s) {ids} work in place and the checkout is not on main/master")
                )
            }
            Self::NoMain => t!(
                th: "❌ เปลี่ยน workspace ไม่ได้: ไม่พบ branch main หรือ master",
                en: "❌ Workspace not changed: no main or master branch to switch to"
            )
            .to_owned(),
            Self::GitFailed { error } => t!(
                th: format!("❌ เปลี่ยน workspace ไม่ได้: git ล้มเหลว: {error}"),
                en: format!("❌ Workspace not changed: git failed: {error}")
            ),
            other => other.fixed().to_owned(),
        }
    }

    fn fixed(&self) -> &'static str {
        match self {
            Self::NotSaved => t!(
                th: "❌ บันทึกไม่สำเร็จ: turn จะใช้ค่า default",
                en: "❌ Not saved: the turn runs with the defaults"
            ),
            Self::Dropped => t!(
                th: "🛑 ยกเลิก turn ที่รออยู่แล้ว: ข้อความถัดไปจะรอปุ่มเริ่มอีกครั้ง",
                en: "🛑 The waiting turn was dropped: the next message waits for Start again"
            ),
            Self::Busy => t!(
                th: "❌ เปลี่ยน workspace ไม่ได้: มีงานที่ยังไม่จบใน thread นี้",
                en: "❌ Workspace not changed: a task is still open in this thread"
            ),
            Self::Handed => t!(
                th: "✅ เปลี่ยน workspace แล้ว: agent จะจัดการสิ่งที่ค้างอยู่เองใน turn ถัดไป",
                en: "✅ Workspace switched: the agent resolves the leftovers on its next turn"
            ),
            Self::CardThread => t!(
                th: "❌ ไม่ได้เปลี่ยน: thread ของการ์ดงานใช้ Direct และ In-place เสมอ",
                en: "❌ Not changed: a card thread always runs Direct, in place"
            ),
            Self::GeWeb => t!(
                th: "❌ ไม่ได้เปลี่ยน: Gemini Enterprise (aipass) ใช้ได้แค่ Direct + In-place",
                en: "❌ Not changed: Gemini Enterprise (aipass): Direct + In-place only"
            ),
            _ => "",
        }
    }
}

/// The card's workspace part.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Space {
    /// The resolver's answer, or the in-place pick waiting for the collision confirm.
    pub workspace: Workspace,
    pub earlier: Earlier,
    /// Start is swapped for "Allow code collisions and start" (P8).
    pub confirm: bool,
    /// In place on `main`/`master`: a warning line.
    pub on_main: bool,
    /// A card or ge-web thread: the Workspace select is greyed with [`workspace_reason`].
    pub locked: Option<Lock>,
}

impl Space {
    /// `shown` against `earlier`: the confirm shows when in-place meets an in-place earlier
    /// thread that the owner has not confirmed yet.
    pub fn new(
        shown: Workspace,
        earlier: Earlier,
        collisions_ok: bool,
        branch: Option<&str>,
    ) -> Self {
        let in_place = shown == Workspace::InPlace;
        Self {
            confirm: in_place && !collisions_ok && !earlier.in_place().is_empty(),
            on_main: in_place && matches!(branch, Some("main" | "master")),
            workspace: shown,
            earlier,
            locked: None,
        }
    }

    /// A card thread's space: always in place, the select greyed, never the collision confirm.
    pub fn card_locked(self) -> Self {
        self.locked_by(Lock::CardThread)
    }

    /// A space locked in place by `lock` (a card thread, a ge-web thread): the select greyed
    /// with [`workspace_reason`], never the collision confirm.
    pub fn locked_by(self, lock: Lock) -> Self {
        Self {
            workspace: Workspace::InPlace,
            confirm: false,
            locked: Some(lock),
            ..self
        }
    }
}

/// A press a card thread refuses (`card` = `SessionStore::is_card`, or a ge-web thread): a Mode
/// pick, a Workspace pick or the collision confirm; Start and a bare `!settings` pass.
pub fn card_refuses(card: bool, press: Option<Press>) -> bool {
    card && matches!(
        press,
        Some(Press::Pick(_) | Press::Workspace(_) | Press::Confirm)
    )
}

/// Why a card thread's Workspace select is locked to In-place.
pub fn card_workspace_reason() -> &'static str {
    t!(
        th: "thread ของการ์ดงานใช้ In-place เสมอ",
        en: "A card thread always works in place"
    )
}

/// Why the Workspace select is locked to In-place: a card thread's own line, else the lock's.
pub fn workspace_reason(lock: Lock) -> &'static str {
    match lock {
        Lock::CardThread => card_workspace_reason(),
        Lock::GeWeb => t!(
            th: "Gemini Enterprise (aipass) ใช้ In-place เสมอ",
            en: "Gemini Enterprise (aipass) always works in place"
        ),
        other => other.reason(),
    }
}

fn space_lines(space: &Space) -> Vec<String> {
    let label = space.workspace.label();
    let mut lines = vec![t!(
        th: format!("🗂️ Workspace: **{label}**"),
        en: format!("🗂️ Workspace: **{label}**")
    )];
    if let Some(lock) = space.locked {
        lines.push(format!("🔒 {}", workspace_reason(lock)));
    }
    if space.workspace == Workspace::InPlace {
        lines.push(
            t!(
                th: "ℹ️ ถ้าคุณแก้ไฟล์ใน checkout นี้ระหว่างงาน การแก้จะปนกับของ agent",
                en: "ℹ️ Edits you make in this checkout during a task mix with the agent's"
            )
            .to_owned(),
        );
    }
    if space.on_main {
        lines.push(
            t!(
                th: "⚠️ In-place บน `main`: แก้และ commit ลง main โดยตรง",
                en: "⚠️ In-place on `main`: edits and commits land on main directly"
            )
            .to_owned(),
        );
    }
    if !space.earlier.threads.is_empty() {
        let mentions: Vec<String> = space
            .earlier
            .threads
            .iter()
            .map(|(id, _)| format!("<#{id}>"))
            .collect();
        let mentions = mentions.join(" ");
        lines.push(t!(
            th: format!("🧵 thread ก่อนหน้าของ repo นี้: {mentions}"),
            en: format!("🧵 Earlier thread(s) of this repo: {mentions}")
        ));
    }
    if space.earlier.failed {
        lines.push(
            t!(
                th: "⚠️ ตรวจ thread อื่นของ repo นี้ไม่สำเร็จ: ใช้ค่า default",
                en: "⚠️ Could not check other threads of this repo: the default applies"
            )
            .to_owned(),
        );
    }
    if space.confirm {
        lines.push(
            t!(
                th: "⚠️ มี thread ก่อนหน้าทำงาน in-place อยู่: กด **ยอมให้โค้ดชนกันแล้วเริ่ม** เพื่อยืนยัน",
                en: "⚠️ An earlier thread works in place: press **Allow code collisions and start** to confirm"
            )
            .to_owned(),
        );
    }
    lines
}

/// The card: `mode` = the resolver's answer now, `lock` = why the Mode select is greyed; the
/// Workspace select stays enabled in both modes, greyed only for a card or ge-web thread
/// (`space.locked`).
pub fn card(
    channel: u64,
    mode: Mode,
    lock: Option<Lock>,
    started: bool,
    note: Option<Note>,
    space: &Space,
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
    lines.extend(space_lines(space));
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
        lines.push(note.text());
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
    let workspaces = [Workspace::InPlace, Workspace::Worktree]
        .into_iter()
        .map(|w| {
            crate::components::option(
                w.label().to_owned(),
                w.as_str().to_owned(),
                Some(w.description().to_owned()),
                None,
                w == space.workspace,
            )
        })
        .collect();
    let go = if space.confirm {
        crate::components::button(
            custom_id(Control::Confirm, channel),
            t!(th: "ยอมให้โค้ดชนกันแล้วเริ่ม", en: "Allow code collisions and start"),
            Some("⚠️"),
            ButtonStyle::Danger,
            false,
        )
    } else {
        crate::components::button(
            custom_id(Control::Start, channel),
            t!(th: "เริ่ม", en: "Start"),
            Some("▶️"),
            ButtonStyle::Success,
            started,
        )
    };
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
            crate::components::row(vec![crate::components::select(
                custom_id(Control::Workspace, channel),
                "Workspace...".to_owned(),
                workspaces,
                space.locked.is_some(),
            )]),
            crate::components::row(vec![go]),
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

/// The ONE workspace resolver (P10): a card thread (`SessionStore::is_card`: `!work`, kanban) and
/// a ge-web thread (`ge` = `Backends::thread_on_ge_web`, design ge-direct-format D2) are always
/// `in_place`, whatever the row says; else the stored workspace ([`workspace`]). The card, the
/// harness env, the prompt line, the multi-item block and the earlier-thread check read it.
pub fn resolved_workspace(
    sessions: &crate::session::SessionStore,
    channel: u64,
    ge: bool,
) -> Workspace {
    if sessions.is_card(channel) || ge {
        return Workspace::InPlace;
    }
    sessions.with_db(|c| workspace(c, channel))
}

/// The thread's stored workspace; no row (or a read failure) = `worktree`, today's flow. Readers
/// of what a thread runs with use [`resolved_workspace`] (a card thread ignores this).
pub fn workspace(conn: &Connection, channel: u64) -> Workspace {
    load(conn, channel).map(|s| s.workspace).unwrap_or_default() // silent-ok: no row = worktree; `load` logs a read failure
}

/// `channel`'s row; `None` = no row or a read failure (ERROR logged: the defaults apply).
pub fn load(conn: &Connection, channel: u64) -> Option<Stored> {
    let read = sql_id(channel).and_then(|id| {
        conn.query_row(
            "SELECT mode, started, prompt, workspace, collisions_ok, return_branch, switch_note FROM thread_settings WHERE channel = ?1",
            [id],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, i64>(4)?,
                    r.get::<_, Option<String>>(5)?,
                    r.get::<_, Option<String>>(6)?,
                ))
            },
        )
        .optional()
    });
    let (mode, started, prompt, space, collisions_ok, return_branch, switch_note) = match read {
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
    let workspace = Workspace::parse(&space);
    if workspace.is_none() {
        tracing::warn!(op = "thread_settings.load", channel, workspace = %space, next = "worktree", "thread settings: unknown workspace text");
    }
    Some(Stored {
        mode: choice,
        started: started != 0,
        parked: prompt.and_then(|text| parked_of(channel, &text)),
        workspace: workspace.unwrap_or_default(), // silent-ok: WARN above; unknown text = worktree
        collisions_ok: collisions_ok != 0,
        return_branch,
        switch_note: switch_note.and_then(|t| note_of(&t).map(|(to, _)| to)), // silent-ok: an unknown flag text = no line
    })
}

/// D1 (workspace-switch): the row every repo thread gets at bind time, `started = 1`, with the
/// P8 default `workspace`; an existing row is left untouched. `true` = a row was created.
pub fn ensure_row(conn: &Connection, channel: u64, workspace: Workspace) -> rusqlite::Result<bool> {
    let result = sql_id(channel).and_then(|id| {
        conn.execute(
            "INSERT INTO thread_settings (channel, mode, started, prompt, updated_at, workspace)
             VALUES (?1, 'orchestrator', 1, NULL, ?2, ?3) ON CONFLICT(channel) DO NOTHING",
            params![id, common::clock::secs_f64(), workspace.as_str()],
        )
    });
    log_write("thread_settings.ensure_row", channel, &result);
    result.map(|n| n > 0)
}

/// The `switch_note` text: the target workspace on line 1, then one leftover per line (each
/// flattened to one line) for the LLM to resolve.
fn note_text(to: Workspace, leftovers: &[String]) -> String {
    std::iter::once(to.as_str().to_owned())
        .chain(
            leftovers
                .iter()
                .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" ")),
        )
        .collect::<Vec<_>>()
        .join("\n")
}

fn note_of(text: &str) -> Option<(Workspace, Vec<String>)> {
    let mut lines = text.lines();
    let to = Workspace::parse(lines.next()?)?;
    Some((to, lines.map(str::to_owned).collect()))
}

/// A successful workspace switch in ONE write: the workspace, the branch to return to (`None`
/// clears it) and the one-shot prompt flag (the target workspace plus the `leftovers` the LLM
/// must resolve).
pub fn save_switch(
    conn: &Connection,
    channel: u64,
    to: Workspace,
    confirmed: bool,
    return_branch: Option<&str>,
    leftovers: &[String],
) -> rusqlite::Result<()> {
    let note = note_text(to, leftovers);
    let result = sql_id(channel).and_then(|id| {
        conn.execute(
            "INSERT INTO thread_settings (channel, mode, started, prompt, updated_at, workspace, collisions_ok, return_branch, switch_note)
             VALUES (?1, 'orchestrator', 1, NULL, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(channel) DO UPDATE SET workspace = excluded.workspace,
                 collisions_ok = MAX(collisions_ok, excluded.collisions_ok), updated_at = excluded.updated_at,
                 return_branch = excluded.return_branch, switch_note = excluded.switch_note",
            params![id, common::clock::secs_f64(), to.as_str(), i64::from(confirmed), return_branch, note],
        )
        .map(drop)
    });
    log_write("thread_settings.switch", channel, &result);
    if result.is_ok() {
        tracing::info!(
            op = "thread_settings.switch",
            step = "save",
            channel,
            workspace = to.as_str(),
            return_branch = return_branch.unwrap_or(""),
            leftovers = leftovers.len(),
            outcome = "saved",
            "thread settings: workspace switch saved"
        );
    }
    result
}

/// Reads and clears the pending switch flag once (the first turn after a switch): the target
/// workspace and the leftovers for the LLM; `None` = none.
pub fn take_switch_note(conn: &Connection, channel: u64) -> Option<(Workspace, Vec<String>)> {
    let result = (|| {
        let id = sql_id(channel)?;
        let tx = conn.unchecked_transaction()?;
        let note: Option<String> = tx
            .query_row(
                "SELECT switch_note FROM thread_settings WHERE channel = ?1",
                [id],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        if note.is_some() {
            tx.execute(
                "UPDATE thread_settings SET switch_note = NULL WHERE channel = ?1",
                [id],
            )?;
        }
        tx.commit()?;
        Ok::<_, rusqlite::Error>(note)
    })();
    log_write("thread_settings.take_switch_note", channel, &result);
    result.ok().flatten().and_then(|t| note_of(&t)) // silent-ok: `log_write` logged the failure; no note = no line
}

/// D5: stores the one-shot mode-switch flag (`to` = the resolved mode after the pick); the row
/// exists, since [`save`] wrote it first.
pub fn save_mode_note(conn: &Connection, channel: u64, to: Mode) -> rusqlite::Result<()> {
    let result = sql_id(channel).and_then(|id| {
        conn.execute(
            "UPDATE thread_settings SET mode_note = ?2 WHERE channel = ?1",
            params![id, Choice::of(to).as_str()],
        )
        .map(drop)
    });
    log_write("thread_settings.mode_note", channel, &result);
    if result.is_ok() {
        tracing::info!(
            op = "thread_settings.mode_note",
            channel,
            to = to.label(),
            outcome = "saved",
            "thread settings: mode switch flag saved"
        );
    }
    result
}

/// Reads and clears the pending mode-switch flag once (the first turn after the pick): the mode
/// switched to; `None` = none.
pub fn take_mode_note(conn: &Connection, channel: u64) -> Option<Mode> {
    let result = (|| {
        let id = sql_id(channel)?;
        let tx = conn.unchecked_transaction()?;
        let note: Option<String> = tx
            .query_row(
                "SELECT mode_note FROM thread_settings WHERE channel = ?1",
                [id],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        if note.is_some() {
            tx.execute(
                "UPDATE thread_settings SET mode_note = NULL WHERE channel = ?1",
                [id],
            )?;
        }
        tx.commit()?;
        Ok::<_, rusqlite::Error>(note)
    })();
    log_write("thread_settings.take_mode_note", channel, &result);
    // silent-ok: `log_write` logged a failure; an unknown flag text = no line
    match result.ok().flatten().as_deref().and_then(Choice::parse) {
        Some(Choice::Orchestrator) => Some(Mode::Orchestrator),
        Some(Choice::Direct) => Some(Mode::Direct),
        None => None,
    }
}

/// D5: the one-shot `mode_switch` prompt line (English: a prompt to the backend). `cwd` = where a
/// Direct turn works (the repo); `task` = the open (non-idle) orchestrator task as `(phase,
/// integration dir, branch)`, dir and branch empty when it has no worktree yet.
pub fn mode_line(to: Mode, cwd: &str, task: Option<(&str, &str, &str)>) -> String {
    let from = match to {
        Mode::Direct => "orchestrator",
        Mode::Orchestrator => "direct",
    };
    let head = format!(
        "[Mode switched: {from} -> {}.",
        to.label().to_ascii_lowercase()
    );
    let Some((phase, dir, branch)) = task else {
        return match to {
            Mode::Direct => format!("{head} You now work alone in {cwd}.]"),
            Mode::Orchestrator => {
                format!("{head} No orchestrator task is open: this message starts a new task.]")
            }
        };
    };
    let place = if dir.is_empty() {
        String::new()
    } else {
        format!(", integration worktree {dir} on branch {branch}")
    };
    let open = format!("An orchestrator task is open (phase {phase}{place})");
    match to {
        Mode::Direct => {
            let bring = if dir.is_empty() {
                ""
            } else {
                " bring any work from that worktree in yourself, or"
            };
            format!(
                "{head} {open}: you now work alone in {cwd};{bring} switch back to Orchestrator to finish the task.]"
            )
        }
        Mode::Orchestrator => format!("{head} {open}: continue it from its current phase.]"),
    }
}

/// G3: the one-shot `workspace_switch` prompt line (English: a prompt to the backend). `work` =
/// the task's integration `(dir, branch)` when it exists; `leftovers` = what the switch left for
/// the LLM to resolve itself (D5).
pub fn switch_line(
    to: Workspace,
    repo: &str,
    branch: Option<&str>,
    work: Option<(&str, &str)>,
    leftovers: &[String],
) -> String {
    let line = switch_base(to, repo, branch, work);
    if leftovers.is_empty() {
        return line;
    }
    let line = line.trim_end_matches(']');
    format!(
        "{line} Resolve these leftovers yourself: {}.]",
        leftovers.join("; ")
    )
}

fn switch_base(
    to: Workspace,
    repo: &str,
    branch: Option<&str>,
    work: Option<(&str, &str)>,
) -> String {
    match to {
        Workspace::Worktree => {
            let place = match work {
                Some((dir, b)) => format!(" in the integration worktree {dir} on branch {b}"),
                None => String::new(),
            };
            format!(
                "[Workspace switched: in-place -> worktree. This task runs{place}; the checkout {repo} is no longer your working tree: do not edit it.]"
            )
        }
        Workspace::InPlace => {
            let on = branch
                .map(|b| format!(" on branch {b}"))
                .unwrap_or_default(); // silent-ok: no branch known = no " on branch" part
            format!(
                "[Workspace switched: worktree -> in-place. You now edit {repo}{on} directly; earlier worktree paths are gone.]"
            )
        }
    }
}

fn is_main(branch: &str) -> bool {
    matches!(branch, "main" | "master")
}

/// What a stored switch carries out of [`switch_checkout`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Switched {
    /// The branch to store as `return_branch` (`None` clears it).
    pub return_branch: Option<String>,
    /// To in-place only: what the switch left for the LLM to resolve (English prompt text).
    pub leftovers: Vec<String>,
}

/// D3: the git side of a workspace switch (blocking; call from `spawn_blocking`). `Err(note)` =
/// refused, nothing stored (to worktree only). To in-place never refuses (D5): a dirty checkout,
/// a shared checkout off main, an integration worktree holding work or a failed restore is left
/// as is and reported in `leftovers`. A path that is not a git tree switches nothing. `shared` =
/// the other in-place threads of the repo: the checkout's branch is never switched under them.
pub fn switch_checkout(
    repo: &std::path::Path,
    session_dir: &std::path::Path,
    to: Workspace,
    return_branch: Option<&str>,
    shared: &[u64],
) -> Result<Switched, Note> {
    use crate::orchestrator::phase::{git_in, release_integration};
    let (repo_s, to_s) = (repo.display().to_string(), to.as_str());
    let refuse = |reason: &str, note: Note| {
        tracing::info!(op = "thread_settings.switch", repo = %repo_s, to = to_s, outcome = "refused", reason, "thread settings: workspace switch refused");
        note
    };
    let mut leftovers = Vec::new();
    let mut hand = |reason: &str, text: String| {
        tracing::info!(op = "thread_settings.switch", repo = %repo_s, to = to_s, outcome = "handed_to_llm", reason, leftover = %text, "thread settings: leftover handed to the LLM");
        leftovers.push(text);
    };
    let failed = |step: &str, error: String| {
        tracing::error!(op = "thread_settings.switch", step, repo = %repo_s, to = to_s, outcome = "git_failed", %error, next = "card says the switch failed; workspace unchanged", "thread settings: git step failed");
        Note::GitFailed { error }
    };
    let Ok(current) = git_in(repo, &["rev-parse", "--abbrev-ref", "HEAD"]) else {
        tracing::info!(op = "thread_settings.switch", step = "status", repo = %repo_s, to = to_s, outcome = "skipped", reason = "not a git tree with a commit", "thread settings: nothing to switch");
        return Ok(Switched::default());
    };
    let in_place = to == Workspace::InPlace;
    let status = match git_in(repo, &["status", "--porcelain", "--untracked-files=no"]) {
        Ok(s) => s,
        Err(e) if in_place => {
            let error = failed("status", e);
            hand(
                "status failed",
                format!(
                    "git status in {repo_s} failed ({error:?}): check the checkout's state yourself"
                ),
            );
            "?".to_owned()
        }
        Err(e) => return Err(failed("status", e)),
    };
    let dirty = !status.is_empty();
    let off_main_shared = !shared.is_empty() && !is_main(&current);
    if dirty && !in_place {
        return Err(refuse("dirty", Note::Dirty));
    }
    if off_main_shared && !in_place {
        return Err(refuse(
            "shared in-place thread, checkout off main",
            Note::SharedOffMain {
                threads: shared.to_vec(),
            },
        ));
    }
    let switch = |step: &str, branch: &str| {
        git_in(repo, &["switch", branch]).map_err(|e| failed(step, e))?;
        tracing::info!(op = "thread_settings.switch", step, repo = %repo_s, branch, outcome = "switched", "thread settings: checkout switched");
        Ok::<(), Note>(())
    };
    let exists = |branch: &str| {
        git_in(
            repo,
            &[
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("refs/heads/{branch}"),
            ],
        )
        .is_ok()
    };
    match to {
        Workspace::Worktree => {
            if !shared.is_empty() || is_main(&current) {
                return Ok(Switched::default());
            }
            let Some(main) = ["main", "master"].into_iter().find(|b| exists(b)) else {
                return Err(refuse("no main or master", Note::NoMain));
            };
            switch("switch", main)?;
            Ok(Switched {
                return_branch: Some(current).filter(|b| b != "HEAD"),
                leftovers: Vec::new(),
            })
        }
        Workspace::InPlace => {
            if let Err((dir, b)) = release_integration(session_dir) {
                hand(
                    "integration worktree holds work",
                    format!(
                        "the integration worktree {dir} on branch {b} still holds work: bring its changes into {repo_s} yourself, then remove it"
                    ),
                );
            }
            let back = return_branch.filter(|b| *b != current);
            if dirty {
                let pending = back
                    .map(|b| format!("; it was not switched back to branch {b}"))
                    .unwrap_or_default(); // silent-ok: no return branch = nothing skipped
                hand(
                    "dirty",
                    format!(
                        "the checkout {repo_s} on branch {current} has uncommitted changes{pending}: commit, keep or move them as the task needs"
                    ),
                );
            } else if off_main_shared {
                let ids = shared
                    .iter()
                    .map(u64::to_string)
                    .collect::<Vec<_>>()
                    .join(", ");
                hand(
                    "shared in-place thread, checkout off main",
                    format!(
                        "thread(s) {ids} also work in place in {repo_s}, which is on branch {current}, not main/master: coordinate before switching branches"
                    ),
                );
            } else if shared.is_empty()
                && let Some(back) = back
            {
                if !exists(back) {
                    tracing::warn!(op = "thread_settings.switch", step = "restore", repo = %repo_s, branch = back, outcome = "branch_gone", next = "checkout stays on the current branch", "thread settings: return branch missing");
                } else if let Err(note) = switch("restore", back) {
                    hand(
                        "restore failed",
                        format!(
                            "switching {repo_s} back to branch {back} failed ({note:?}); it stays on branch {current}: switch it yourself if the task needs it"
                        ),
                    );
                }
            }
            Ok(Switched {
                return_branch: None,
                leftovers,
            })
        }
    }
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

/// The Workspace select (P10): stores `workspace`; `confirmed` also stores `collisions_ok = 1`
/// (the collision confirm). A thread with no row counts as started, like [`save`].
pub fn save_workspace(
    conn: &Connection,
    channel: u64,
    workspace: Workspace,
    confirmed: bool,
) -> rusqlite::Result<()> {
    let result = sql_id(channel).and_then(|id| {
        conn.execute(
            "INSERT INTO thread_settings (channel, mode, started, prompt, updated_at, workspace, collisions_ok)
             VALUES (?1, 'orchestrator', 1, NULL, ?2, ?3, ?4)
             ON CONFLICT(channel) DO UPDATE SET workspace = excluded.workspace,
                 collisions_ok = MAX(collisions_ok, excluded.collisions_ok), updated_at = excluded.updated_at",
            params![id, common::clock::secs_f64(), workspace.as_str(), i64::from(confirmed)],
        )
        .map(drop)
    });
    log_write("thread_settings.workspace", channel, &result);
    if result.is_ok() {
        tracing::info!(
            op = "thread_settings.workspace",
            channel,
            workspace = workspace.as_str(),
            confirmed,
            "thread settings: workspace saved"
        );
    }
    result
}

/// The Mode select: stores `choice`. A thread with no row counts as started (it never waited:
/// only [`hold`] creates a waiting row), so a pick from `!settings` never parks the next turn; its
/// new row keeps `worktree` (the workspace it ran with).
pub fn save(conn: &Connection, channel: u64, choice: Choice) -> rusqlite::Result<()> {
    let result = sql_id(channel).and_then(|id| {
        conn.execute(
            "INSERT INTO thread_settings (channel, mode, started, prompt, updated_at, workspace)
             VALUES (?1, ?2, 1, NULL, ?3, 'worktree')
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

/// D4: parks `parked` as `channel`'s first turn (row not started; the mode is kept). A new row
/// gets `workspace` (the P8 default the card showed); an existing row keeps its own.
pub fn hold(
    conn: &Connection,
    channel: u64,
    parked: &Parked,
    workspace: Workspace,
) -> rusqlite::Result<()> {
    let result = serde_json::to_string(parked)
        .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))
        .and_then(|json| Ok((sql_id(channel)?, json)))
        .and_then(|(id, json)| {
            conn.execute(
                "INSERT INTO thread_settings (channel, mode, started, prompt, updated_at, workspace)
                 VALUES (?1, 'orchestrator', 0, ?2, ?3, ?4)
                 ON CONFLICT(channel) DO UPDATE SET prompt = excluded.prompt, updated_at = excluded.updated_at",
                params![id, json, common::clock::secs_f64(), workspace.as_str()],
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
            "INSERT INTO thread_settings (channel, mode, started, prompt, updated_at, workspace)
             VALUES (?1, 'orchestrator', 1, NULL, ?2, 'worktree')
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
