//! The `!commands`: `!model`, `!account`, `!usagedash`, `!kill`, `!progress`, `!clear`,
//! `!continue`, `!memory`, plus the `usage` / `progress` shorthands. Doc: `docs/dispatch.md`.
//!
//! Every dependency comes through [`Commands`]; the job side (what runs, the continue mode, the
//! backend reset) through [`JobControl`], which the job consumer implements.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use twilight_model::channel::message::component::{Button, ButtonStyle};
use twilight_model::channel::message::{Component, EmojiReactionType};
use twilight_model::id::Id;
use twilight_model::id::marker::ChannelMarker;

use super::{Dispatcher, Incoming, Job};
use crate::balance::Balance;
use crate::claude::account::{Accounts, TokenStatus, log_account};
use crate::claude::account_ui;
use crate::claude::session_limit::SessionLimit;
use crate::claude::usage::UsageFetcher;
use crate::claude::usage::dashboard::{self, Command, UsageDashboard};
use crate::clear;
use crate::kill_job::{JobProcs, kill_jobs_async, kill_reply_text};
use crate::live_progress::{LiveProgress, status_text};
use crate::llm_feedback;
use crate::memory_ui::{self, MemoryUi, Reply};
use crate::model_resolve::Models;
use crate::out::{DISCORD_CHUNK_SIZE, Message, MessageRef, chunk_text};
use crate::output_schema::schema_value;
use crate::t;
use crate::{retired, usage_report};

pub const CONTINUE_DEFAULT_N: u32 = 5;
pub const CONTINUE_MAX_N: u32 = 20;
/// The turn `!continue` types for the owner.
pub const CONTINUE_NUDGE_PROMPT: &str = "Keep working on the current task: pick up where your last reply stopped and do the next step. Do not redo finished steps. If everything is already done, say so in one line and stop.";
/// The turn `!browser <task>` queues: the main agent runs the browser sub-agent (agent
/// `browser`, the only one with the `browser` tool) and reports its answer. The rules after the
/// first line are the Antigravity `/browser` task prompt's (owner 2026-11-15): a clear return
/// condition, no invented preferences, pause -> ask the owner -> `send_message` the same child.
/// The child returns its question as its answer (its own `ask_user` never reaches the owner:
/// the bot reads ask events from the top-level run only), so the main agent asks here.
/// `harness_turn::browser_turn` matches the whole constant as a prefix, so the task comes last.
pub const BROWSER_PROMPT_PREFIX: &str = "Use the agent tool to run the browser sub-agent (agent: \"browser\") for this task and report its answer. \
Give it the task with a clear condition to return on. Do not invent unspecified user preferences (product variant, size, colour, tier, delivery option) when delegating. \
When its answer is a question (a choice to make, a login or a clarification it needs), ask the owner with ask_user, then send_message that same agent the answer so it resumes in the same open tab; never start a second browser agent for the same task. \
An idle browser agent costs nothing: never kill it, and send a follow-up on the same site to it through send_message.\nTask:\n";
/// Added after [`BROWSER_PROMPT_PREFIX`] by `!browser --lite <task>`: the marker the turn builder
/// reads (`harness_turn::browser_lite`) and a line for the model (English: a backend prompt).
pub const BROWSER_LITE_NOTE: &str = "(Lite mode: the browser tool runs on Moli, a headless browser without logins: no cookies or signed-in sessions.)
";
/// The 💀 button on the ⏳ card; the router answers it like `!kill`.
pub const KILL_ID: &str = "saengharness:kill";

/// The job side the commands read and steer; the job consumer implements it. Every method
/// returns quickly (no waiting on a run).
pub trait JobControl: Send + Sync {
    /// Labels of the runs live in `channel` (the kill targets).
    fn running(&self, channel: u64) -> Vec<String>;
    /// Cancels what has no process yet (backoff retries, background checks); their labels.
    fn cancel_pending(&self, channel: u64) -> Vec<String>;
    /// The wakeup store (`!wakeup`, the confirm card, the notes on the next message); `None` =
    /// no scheduler (test fakes).
    fn wakeups(&self) -> Option<Arc<crate::lounge::Lounge>> {
        None
    }
    /// The owner wrote in `channel`: stop the follow-up chain and the continue mode. Returns
    /// whether the continue mode was on.
    fn owner_spoke(&self, channel: u64) -> bool;
    /// Turns the continue mode on for `rounds` nudges.
    fn continue_on(&self, channel: u64, rounds: u32);
    /// Spends one nudge; `false` = the mode is off or used up.
    fn continue_take(&self, channel: u64) -> bool;
    /// The backend key `channel` runs on.
    fn backend(&self, channel: u64) -> String;
    /// Stores `backend` (a [`super::BACKENDS`] key) as `channel`'s; `false` = not a backend.
    fn set_backend(&self, channel: u64, backend: &str) -> bool;
    fn display_name(&self, backend: &str) -> String;
    /// `!clear`'s reset before the thread is deleted: ends the memory session; nothing is sent
    /// to the backend (owner 2026-11-18).
    fn clear_reset(&self, channel: u64);
    /// The repo `channel` is bound to.
    fn repo(&self, channel: u64) -> Option<String>;
    /// `!feedback list`'s text: this repo's newest stored feedback rows and its total
    /// (`llm_feedback`); `None` = no bot db (test fakes).
    fn feedback_list(&self, repo: &str) -> Option<String> {
        // silent-ok: default no-op for test fakes discards its argument; no error exists
        let _ = repo;
        None
    }
    /// `!feedback clear`'s text: this machine's whole `llm_feedback` table wiped, every repo
    /// (`llm_feedback::clear_text`); `None` = no bot db (test fakes).
    fn feedback_clear(&self) -> Option<String> {
        None
    }
    /// `!feedback export`'s files: `repo` = that repo's rows, `None` = every repo's
    /// (`llm_feedback::export_files`); `None` = no bot db or unreadable (test fakes).
    fn feedback_export(&self, repo: Option<&str>) -> Option<Vec<llm_feedback::ExportFile>> {
        // silent-ok: default no-op for test fakes discards its argument; no error exists
        let _ = repo;
        None
    }
    /// `!auto`'s state for `channel` (`auto_chip::state`); `None` = no bot db (test fakes),
    /// `Some(Err)` = the store could not be read (the cause).
    fn auto_chip_get(&self, channel: u64) -> Option<Result<bool, String>> {
        // silent-ok: default no-op for test fakes discards its argument; no error exists
        let _ = channel;
        None
    }
    /// Turns the `!auto` loop on or off for `channel`; `false` = not stored.
    fn auto_chip_set(&self, channel: u64, on: bool) -> bool {
        // silent-ok: default no-op for test fakes discards its argument; no error exists
        let _ = (channel, on);
        false
    }
    /// Stops carry-over briefs for `repo`; `false` = failed.
    fn mute_carryover(&self, repo: &str) -> bool;
    /// `!harnessnew`: deletes `channel`'s approved sub-agent model mapping (only this command does).
    fn forget_sub_agent_models(&self, channel: u64) {
        // silent-ok: default no-op for test fakes discards its argument; no error exists
        let _ = channel;
    }
    /// `!harnessnew`: the next harness turn of `channel` starts `--force-new`; `false` = the
    /// marker could not be written.
    fn arm_force_new(&self, channel: u64) -> bool {
        // silent-ok: default no-op for test fakes discards its argument; no error exists
        let _ = channel;
        false
    }
    /// `!compact`: force-compacts `channel`'s Anvil session under its turn lock; the reply text.
    /// Default: no job side (test fakes) = `""`.
    fn compact_session(
        &self,
        channel: u64,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = String> + Send>> {
        // silent-ok: default no-op for test fakes discards its argument; no error exists
        let _ = channel;
        Box::pin(async { String::new() })
    }
    /// The parked notice's ✅ (`update::KIND`): queue row `row` runs on this exe now; `false` =
    /// nothing waits under that row.
    fn run_parked(&self, row: i64) -> bool {
        // silent-ok: default no-op for test fakes discards its argument; no error exists
        let _ = row;
        false
    }
    /// The parked notice's ❌ (`update::DROP_KIND`): queue row `row` is dropped, never run; the
    /// dropped job, `None` = nothing waits under that row.
    fn drop_parked(&self, row: i64) -> Option<Job> {
        // silent-ok: default no-op for test fakes discards its argument; no error exists
        let _ = row;
        None
    }
    /// The pre-open ping of `backend` before a thread opens off `channel`; an error result
    /// (`kill_job::is_error_result`) = no thread. Blocking. Default: no ping (`""`).
    fn ping_new_thread(&self, backend: &str, channel: u64) -> String {
        // silent-ok: default no-op for test fakes discards its arguments; no error exists
        let _ = (backend, channel);
        String::new()
    }
    /// Whether a new thread off `channel` on `backend` runs on the bot's ge_web provider: the
    /// open runs the GE readiness check first (docs/ge-web.md#thread-open-check). Default: no.
    fn new_thread_on_ge_web(&self, backend: &str, channel: u64) -> bool {
        // silent-ok: default no-op for test fakes discards its arguments; no error exists
        let _ = (backend, channel);
        false
    }
    /// Starts `job` now; its id and a receiver of `(is_error, result)` (closes without a value
    /// when the job ends early). Default: `None` (test fakes).
    fn start_watched(
        &self,
        job: crate::dispatch::Job,
    ) -> Option<(String, tokio::sync::oneshot::Receiver<(bool, String)>)> {
        // silent-ok: default no-op for test fakes discards its argument; no error exists
        let _ = job;
        None
    }
    /// The thread settings card (`thread_settings`, design D3/D5): `press` = a card control the
    /// owner pressed (saved, Start re-queues the parked first turn once), `None` = `!settings`.
    /// The card to show, read from the resolver after any write; `None` = not an Anvil thread
    /// bound to a repo (or no job side: test fakes). Async: the card asks Discord for the repo's
    /// earlier threads (P8).
    fn thread_settings(
        &self,
        channel: u64,
        press: Option<crate::thread_settings::Press>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Option<Message>> + Send + '_>> {
        // silent-ok: default no-op for test fakes discards its arguments; no error exists
        let _ = (channel, press);
        Box::pin(async { None })
    }
    /// Workspace-switch D1: the bind-time `thread_settings` row (P8 default) of a thread with no
    /// job at hand (`!work`); an existing row is kept. Default: nothing (test fakes).
    fn ensure_thread_row(
        &self,
        channel: u64,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + '_>> {
        // silent-ok: default no-op for test fakes discards its argument; no error exists
        let _ = channel;
        Box::pin(async {})
    }
    /// One backend turn on `channel`'s session for `!skill on|off`, after its running job
    /// (holds the channel lock); the reply text, `""` = failed. Default: no turn (`""`).
    fn side_turn(
        &self,
        channel: u64,
        prompt: String,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = String> + Send>> {
        // silent-ok: default no-op for test fakes discards its arguments; no error exists
        let _ = (channel, prompt);
        Box::pin(async { String::new() })
    }
}

/// The usage dashboard the Refresh button reads.
pub struct UsageBoard {
    pub fetcher: Arc<UsageFetcher>,
    /// `None` until the dashboard loop started.
    pub dash: Option<Mutex<UsageDashboard>>,
    pub conn: common::store::Db,
    /// `usage_dashboard_channel_id`.
    pub channel: Option<u64>,
}

/// Everything the commands and their router arms need; public fields so tests build one.
pub struct Commands {
    pub jobs: Arc<dyn JobControl>,
    pub procs: Arc<JobProcs>,
    pub accounts: Arc<Accounts>,
    pub models: Arc<Models>,
    pub progress: Arc<LiveProgress>,
    pub limit: Option<Arc<SessionLimit>>,
    pub usage: Option<Arc<UsageBoard>>,
    /// `!memory` and its pending card; `None` = memory not wired (the command falls through).
    pub memory: Option<Arc<MemoryUi>>,
    /// `!balance`.
    pub balance: Arc<Balance>,
    /// `!skill` / `!skills`; `None` = not wired (the command falls through).
    pub skills: Option<Arc<crate::skills::Skills>>,
    /// `!eval` / `!evaluate`, its card and clicks; `None` = not wired.
    pub eval: Option<Arc<crate::prompt_eval_ui::EvalUi>>,
    /// `!work` (Azure DevOps daily work) and its card clicks; `None` = not wired.
    pub work: Option<Arc<crate::work::Work>>,
    /// `!tokens`; `None` = no ledger (the command says so).
    pub ledger: Option<Arc<crate::turn_usage::Ledger>>,
    /// `!goal`; `None` = goals not wired (the command falls through).
    pub goals: Option<Arc<crate::goal::Goals>>,
    /// `!browser status`: the `[browser]` values at boot ([`browser_inputs`]).
    pub browser: common::browser_status::Inputs,
    /// `!browser install [moli]` + its card's ✅/❌ ([`crate::bsk_setup`]); `None` = not wired.
    pub bsk: Option<Arc<crate::bsk_setup::Setup>>,
    /// `!clear` in a thread bound to a repo forgets the repo ([`crate::forget`]); `None` =
    /// only the thread reset.
    pub forget: Option<crate::forget::Places>,
    /// `!tool on/off`: the thread's unlocked tool bundles (`SessionStore::get_tools`).
    pub sessions: Arc<crate::session::SessionStore>,
}

/// `!browser install` -> bsk, `!browser install moli` -> Moli; anything else -> `None`.
pub fn install_tool(arg: &str) -> Option<common::browser_status::Tool> {
    let mut words = arg.split_whitespace();
    if !words.next()?.eq_ignore_ascii_case("install") {
        return None;
    }
    match (words.next(), words.next()) {
        (None, _) => Some(common::browser_status::Tool::Bsk),
        (Some(w), None) if w.eq_ignore_ascii_case("moli") => {
            Some(common::browser_status::Tool::Moli)
        }
        _ => None,
    }
}

/// `!browser --lite <task>` -> (true, task); anything else -> (false, the whole argument).
pub fn split_lite(arg: &str) -> (bool, &str) {
    let arg = arg.trim();
    match arg.strip_prefix("--lite") {
        Some(rest) if rest.is_empty() || rest.starts_with(char::is_whitespace) => {
            (true, rest.trim())
        }
        _ => (false, arg),
    }
}

/// The `[browser]` config as the shared setup check reads it (`common::browser_status`); the
/// same values `Backends::run_harness` hands a harness turn.
pub fn browser_inputs(settings: &common::config::Settings) -> common::browser_status::Inputs {
    use common::config::keys;
    common::browser_status::Inputs {
        transport: settings.str(keys::BROWSER_TRANSPORT),
        bsk_path: settings.str(keys::BROWSER_BSK_PATH),
        active_port: settings.str(keys::BROWSER_ACTIVE_PORT),
        launch: settings.bool(keys::BROWSER_LAUNCH),
        chrome_path: settings.str(keys::BROWSER_CHROME_PATH),
        allowed_domains: settings.str(keys::BROWSER_ALLOWED_DOMAINS),
        bsk_daemon: settings.bool(keys::BROWSER_BSK_DAEMON),
        moli_path: settings.str(keys::BROWSER_MOLI_PATH),
        headless_first: settings.bool(keys::BROWSER_HEADLESS_FIRST),
        own_chrome: settings.bool(keys::BROWSER_OWN_CHROME),
    }
}

/// 💀 Kill for the ⏳ card.
pub fn kill_button() -> Component {
    Component::Button(Button {
        id: None,
        custom_id: Some(KILL_ID.to_owned()),
        disabled: false,
        emoji: Some(EmojiReactionType::Unicode {
            name: "💀".to_owned(),
        }),
        label: Some("Kill".to_owned()),
        style: ButtonStyle::Danger,
        url: None,
        sku_id: None,
    })
}

impl Commands {
    /// `!sync-docs` and the post-turn sync-docs button: the thread's sync point moves to now
    /// (its repo HEAD), docs/sync-docs.md.
    pub fn mark_synced(&self, channel: u64) {
        let path = self
            .sessions
            .dir(channel)
            .join(common::rule_hook::sync_docs::STATE_NAME);
        common::rule_hook::sync_docs::mark_synced(&path, self.jobs.repo(channel).as_deref());
    }

    /// `!kill` and 💀: kill the live runs, cancel the pending ones; the one reply text.
    pub async fn kill(&self, channel: u64) -> String {
        let running = self.jobs.running(channel);
        let cancelled = self.jobs.cancel_pending(channel);
        tracing::info!(
            channel,
            count = running.len(),
            cancelled = cancelled.len(),
            "cmd: kill"
        );
        kill_reply_text(&kill_jobs_async(self.procs.clone(), running, cancelled).await)
    }
}
/// `!goal` replies; new owner-facing text goes through `t!` ([i18n](i18n.md)).
fn goal_usage() -> &'static str {
    crate::t!(
        th: "ใช้: `!goal` (ดู goal ของ repo นี้)\n\
             `!goal set <เป้าหมาย>` — ไม่ใส่ข้อ acceptance = backend ร่างให้ ใส่ได้ในข้อความเดียว:\n\
             ```\n!goal set ทำ X ให้เสร็จ\n- เทสผ่าน\n- docs อัปเดต\nboundary: ห้ามแตะ crates/harness\n```\n\
             `!goal set! …` (ตั้ง + ยืนยัน + เริ่ม loop ทันที) · `!goal draft` · `!goal add <ข้อ>` · \
             `!goal edit a1 <ข้อความ>` · `!goal rm a1` · `!goal boundary <ขอบเขต>` · `!goal go [--cap N] [--hours H]` (เริ่ม loop) · \
             `!goal stop` · `!goal clear`",
        en: "Usage: `!goal` (this repo's goal)\n\
             `!goal set <objective>` — no acceptance items = the backend drafts them; or give all in one message:\n\
             ```\n!goal set Ship X\n- tests pass\n- docs updated\nboundary: do not touch crates/harness\n```\n\
             `!goal set! …` (set + confirm + start the loop) · `!goal draft` · `!goal add <item>` · \
             `!goal edit a1 <text>` · `!goal rm a1` · `!goal boundary <text>` · `!goal go [--cap N] [--hours H]` (start the loop) · \
             `!goal stop` · `!goal clear`"
    )
}
/// A refused `!goal go` argument (`--cap N` / `--hours H` only, positive integers).
fn goal_go_refused(bad: &str) -> String {
    crate::t!(
        th: format!("❌ `!goal go` ไม่รู้จัก `{bad}` — ใช้ `!goal go --cap 100 --hours 24` (เลข 0 ขึ้นไป, 0 = ไม่จำกัด, ใส่อย่างใดอย่างหนึ่งก็ได้)"),
        en: format!("❌ `!goal go` does not know `{bad}` — use `!goal go --cap 100 --hours 24` (numbers from 0, 0 = unlimited, either one is fine)")
    )
}
/// A refused `!goal set`: the problem, then the format with an example (owner 2026-11-18).
fn goal_set_refused(problem: crate::goal::SetProblem) -> String {
    use crate::goal::{
        ACCEPTANCE_MAX_CHARS as ITEM, ACCEPTANCE_MAX_ITEMS as ITEMS, BOUNDARY_MAX_CHARS as BOUND,
        OBJECTIVE_MAX_CHARS as OBJ, SetProblem as P,
    };
    let why = match problem {
        P::NoObjective => crate::t!(
            th: "ไม่มีเป้าหมาย — บรรทัดแรกหลัง `!goal set` ต้องเป็นเป้าหมาย ไม่ใช่ข้อ acceptance (`- ...`)".to_owned(),
            en: "No objective — the first line after `!goal set` is the objective, not an acceptance item (`- ...`)".to_owned()
        ),
        P::ObjectiveTooLong => crate::t!(
            th: format!("เป้าหมายยาวเกิน {OBJ} ตัวอักษร — ย้ายรายละเอียดไปเป็นข้อ acceptance"),
            en: format!("Objective over {OBJ} characters — move the details into acceptance items")
        ),
        P::TooManyItems(n) => crate::t!(
            th: format!("acceptance {n} ข้อ — ได้ไม่เกิน {ITEMS} ข้อ"),
            en: format!("{n} acceptance items — at most {ITEMS}")
        ),
        P::ItemTooLong(n) => crate::t!(
            th: format!("acceptance ข้อที่ {n} ยาวเกิน {ITEM} ตัวอักษร"),
            en: format!("Acceptance item {n} is over {ITEM} characters")
        ),
        P::BoundaryTooLong => crate::t!(
            th: format!("ขอบเขตยาวเกิน {BOUND} ตัวอักษร"),
            en: format!("Boundary over {BOUND} characters")
        ),
    };
    crate::t!(
        th: format!(
            "❌ ตั้ง goal ไม่ได้: {why}\nรูปแบบ (บรรทัดแรก = เป้าหมาย, `- ` = ข้อ acceptance ไม่ใส่ก็ได้, `boundary:` = ขอบเขต ไม่ใส่ก็ได้):\n\
             ```\n!goal set ทำ X ให้เสร็จ\n- เทสผ่าน\n- docs อัปเดต\nboundary: ห้ามแตะ crates/harness\n```"
        ),
        en: format!(
            "❌ Goal not set: {why}\nFormat (first line = objective, `- ` = acceptance item, optional; `boundary:` = boundary, optional):\n\
             ```\n!goal set Ship X\n- tests pass\n- docs updated\nboundary: do not touch crates/harness\n```"
        )
    )
}
/// A boxed goal store call for [`Dispatcher::goal_write`].
type GoalOp = Box<dyn FnOnce() -> rusqlite::Result<Option<crate::goal::Goal>> + Send>;
fn goal_drafting() -> &'static str {
    crate::t!(
        th: "🟡 เสนอ goal แล้ว — backend กำลังร่าง acceptance บนการ์ด ตรวจ/แก้แล้วกด **ยืนยัน goal**",
        en: "🟡 Goal proposed — the backend is drafting acceptance items on the card; review/edit, then press **Confirm goal**"
    )
}
fn goal_draft_confirmed() -> &'static str {
    crate::t!(
        th: "ℹ️ goal ยืนยันแล้ว — ร่างใหม่ไม่ได้ แก้ด้วย `!goal edit` / `!goal rm` / `!goal add`",
        en: "ℹ️ The goal is already confirmed — no new draft; edit with `!goal edit` / `!goal rm` / `!goal add`"
    )
}
/// The one-line reply after an owner edit; the card shows the whole goal.
fn goal_edited(verb: &str, rest: &str, goal: &crate::goal::Goal) -> String {
    // silent-ok: rm/edit name an id; an empty id only reaches here on a store-accepted write
    let id = rest.split_whitespace().next().unwrap_or_default();
    match verb {
        "add" => {
            let item = goal.acceptance.last();
            let (id, text) = item.map_or(("", ""), |a| (a.id.as_str(), a.text.as_str()));
            crate::t!(th: format!("➕ เพิ่ม `{id}` {text}"), en: format!("➕ Added `{id}` {text}"))
        }
        "rm" => crate::t!(th: format!("➖ ลบ `{id}` แล้ว"), en: format!("➖ Removed `{id}`")),
        "edit" => crate::t!(
            th: format!("✏️ แก้ `{id}` แล้ว (ยกเลิกติ๊ก)"),
            en: format!("✏️ Edited `{id}` (unticked)")
        ),
        _ if goal.boundary.is_empty() => {
            crate::t!(th: "🧱 ล้างขอบเขตแล้ว".to_owned(), en: "🧱 Boundary cleared".to_owned())
        }
        _ => crate::t!(th: "🧱 ตั้งขอบเขตแล้ว".to_owned(), en: "🧱 Boundary set".to_owned()),
    }
}
fn goal_edit_refused(rest: &str) -> String {
    crate::t!(
        th: format!("ℹ️ แก้ไม่ได้ — ไม่พบข้อ `{rest}` หรือไม่มีข้อความ (ใช้ `!goal rm a1` / `!goal edit a1 <ข้อความ>`)"),
        en: format!("ℹ️ Not changed — no item `{rest}` or no text (use `!goal rm a1` / `!goal edit a1 <text>`)")
    )
}
fn goal_needs_repo() -> &'static str {
    crate::t!(
        th: "❌ `!goal` ใช้ใน thread ที่ผูก repo ไว้เท่านั้น (ส่ง path ของ repo เป็นข้อความเดียวเพื่อผูกก่อน)",
        en: "❌ `!goal` works in a thread bound to a repo (send the repo path as a single message to bind one first)"
    )
}
fn emails_needs_repo() -> &'static str {
    crate::t!(
        th: "❌ `!emails` ใช้ใน thread ที่ผูก repo ไว้เท่านั้น",
        en: "❌ `!emails` works in a thread bound to a repo"
    )
}
fn goal_none() -> &'static str {
    crate::t!(
        th: "ℹ️ ยังไม่มี goal สำหรับ repo นี้ — ตั้งด้วย `!goal set <เป้าหมาย>`",
        en: "ℹ️ No goal for this repo yet — set one with `!goal set <objective>`"
    )
}
fn goal_cleared() -> &'static str {
    crate::t!(th: "🗑 ทิ้ง goal แล้ว (เก็บลง history แล้ว)", en: "🗑 Goal cleared (archived to history)")
}
fn goal_loop_started() -> &'static str {
    crate::t!(
        th: "▶️ เริ่ม loop ของ goal แล้ว — บอทจะทำต่อเนื่องจนครบ acceptance (หยุดด้วย `!goal stop`)",
        en: "▶️ Goal loop started — the bot keeps working until every acceptance item is met (stop with `!goal stop`)"
    )
}
fn goal_loop_stopped() -> &'static str {
    crate::t!(
        th: "⏹ หยุด loop แล้ว (goal ยังอยู่)",
        en: "⏹ Goal loop stopped (the goal stays)"
    )
}
fn goal_loop_off() -> &'static str {
    crate::t!(
        th: "ℹ️ loop ไม่ได้เปิดอยู่ — เริ่มด้วย `!goal go` หรือกดยืนยันบนการ์ด",
        en: "ℹ️ The loop is not running — start it with `!goal go` or the card's confirm button"
    )
}
fn goal_add_refused() -> &'static str {
    crate::t!(
        th: "ℹ️ เพิ่มไม่ได้ — ต้องมี goal ก่อน (`!goal set`), ใส่ข้อความหลัง `!goal add` และไม่เกิน 12 ข้อ",
        en: "ℹ️ Not added — set a goal first (`!goal set`), give the item text after `!goal add`, at most 12 items"
    )
}
fn goal_loop_none() -> &'static str {
    crate::t!(
        th: "ℹ️ ไม่มี goal ที่เริ่ม loop ได้ (ยังไม่มี goal หรือปิดครบแล้ว) — `!goal set <เป้าหมาย>` ก่อน",
        en: "ℹ️ No goal to run a loop on (none yet, or every item is met) — set one with `!goal set <objective>`"
    )
}

/// The text after the command word, trimmed.
/// `!agy login` starts the CLI sign-in and returns its link with the 📋 code button;
/// `!agy login <code>` hands the code over and returns the verdict. Blocking CLI work runs off
/// the async runtime.
pub async fn agy_login_command(login: Option<Arc<crate::agy::login::Login>>, arg: &str) -> Message {
    let text = |content: String| Message {
        content,
        ..Message::default()
    };
    let Some(login) = login else {
        return text(
            crate::t!(
                th: "❌ sign in Gemini (agy) ยังไม่ได้ต่อสาย",
                en: "❌ Gemini (agy) sign-in is not wired"
            )
            .to_owned(),
        );
    };
    let code = arg.trim().to_owned();
    if !code.is_empty() {
        return text(agy_login_submit(login, code).await);
    }
    match tokio::task::spawn_blocking(move || login.start()).await {
        Ok(Ok(link)) => Message {
            content: crate::t!(
                th: format!("🔑 เปิดลิงก์นี้แล้ว sign in ด้วยบัญชี Google:\n<{link}>\nได้ code แล้วกด 📋 วางโค้ด (หรือส่ง `!agy login <code>`)"),
                en: format!("🔑 Open this link and sign in with the Google account:\n<{link}>\nThen press 📋 Paste code (or send `!agy login <code>`) with the code you get")
            ),
            components: crate::agy::login::components(),
            ..Message::default()
        },
        Ok(Err(e)) => text(e),
        Err(e) => {
            tracing::error!(error = %e, op = "start", "agy: login task failed");
            text(format!("❌ {e}"))
        }
    }
}

/// Hands `code` to the running agy sign-in (`!agy login <code>` and the 📋 modal) and returns
/// the verdict text. Blocking CLI work runs off the async runtime.
pub async fn agy_login_submit(login: Arc<crate::agy::login::Login>, code: String) -> String {
    match tokio::task::spawn_blocking(move || login.submit(&code)).await {
        Ok(Ok(())) => crate::agy::login::signed_in_text().to_owned(),
        Ok(Err(text)) => text,
        Err(e) => {
            tracing::error!(error = %e, op = "submit", "agy: login task failed");
            format!("❌ {e}")
        }
    }
}

/// `!grok login`: starts the Grok CLI device sign-in. `Ok` = the URL + code reply and the CLI's
/// verdict to await ([`grok_login_verdict`]); `Err` = the reply. Blocking CLI work runs off the
/// async runtime.
pub async fn grok_login_start(
    login: Option<Arc<crate::grok::login::Login>>,
) -> Result<(String, crate::grok::login::Verdict), String> {
    let Some(login) = login else {
        return Err(grok_not_wired().to_owned());
    };
    match tokio::task::spawn_blocking(move || login.start()).await {
        Ok(Ok((device, verdict))) => Ok((crate::grok::login::prompt_text(&device), verdict)),
        Ok(Err(text)) => Err(text),
        Err(e) => {
            tracing::error!(error = %e, op = "start", "grok: login task failed");
            Err(format!("❌ {e}"))
        }
    }
}

/// The reply once the sign-in CLI exited (or timed out).
pub async fn grok_login_verdict(verdict: crate::grok::login::Verdict) -> String {
    match tokio::task::spawn_blocking(move || verdict.recv()).await {
        Ok(Ok(Ok(()))) => crate::grok::login::signed_in_text().to_owned(),
        Ok(Ok(Err(text))) => text,
        Ok(Err(e)) => {
            tracing::error!(error = %e, op = "verdict wait", "grok: login failed");
            crate::grok::login::failed_text("no verdict from the sign-in")
        }
        Err(e) => {
            tracing::error!(error = %e, op = "verdict", "grok: login task failed");
            format!("❌ {e}")
        }
    }
}

/// `!grok logout`: the CLI's own sign-out; returns the verdict text.
pub async fn grok_logout_command(login: Option<Arc<crate::grok::login::Login>>) -> String {
    let Some(login) = login else {
        return grok_not_wired().to_owned();
    };
    match tokio::task::spawn_blocking(move || login.logout()).await {
        Ok(Ok(())) => crate::grok::login::signed_out_text().to_owned(),
        Ok(Err(text)) => text,
        Err(e) => {
            tracing::error!(error = %e, op = "logout", "grok: logout task failed");
            format!("❌ {e}")
        }
    }
}

/// `!codex login`: starts the Codex CLI device sign-in. `Ok` = the URL + code reply and the
/// verdict to await ([`codex_login_verdict`]); `Err` = the reply.
pub async fn codex_login_start(
    login: Option<Arc<crate::codex::login::Login>>,
) -> Result<(String, crate::codex::login::Verdict), String> {
    let Some(login) = login else {
        return Err(codex_not_wired().to_owned());
    };
    match tokio::task::spawn_blocking(move || login.start()).await {
        Ok(Ok((device, verdict))) => Ok((crate::codex::login::prompt_text(&device), verdict)),
        Ok(Err(text)) => Err(text),
        Err(e) => {
            tracing::error!(error = %e, op = "start", "codex: login task failed");
            Err(format!("❌ {e}"))
        }
    }
}

/// The reply once the sign-in finished (or timed out).
pub async fn codex_login_verdict(verdict: crate::codex::login::Verdict) -> String {
    match tokio::task::spawn_blocking(move || verdict.recv()).await {
        Ok(Ok(Ok(()))) => crate::codex::login::signed_in_text().to_owned(),
        Ok(Ok(Err(text))) => text,
        Ok(Err(e)) => {
            tracing::error!(error = %e, op = "verdict wait", "codex: login failed");
            crate::codex::login::failed_text("no verdict from the sign-in")
        }
        Err(e) => {
            tracing::error!(error = %e, op = "verdict", "codex: login task failed");
            format!("❌ {e}")
        }
    }
}

/// `!codex logout`: the CLI's own `codex logout`; returns the verdict text.
pub async fn codex_logout_command(login: Option<Arc<crate::codex::login::Login>>) -> String {
    let Some(login) = login else {
        return codex_not_wired().to_owned();
    };
    match tokio::task::spawn_blocking(move || login.logout()).await {
        Ok(Ok(())) => crate::codex::login::signed_out_text().to_owned(),
        Ok(Err(text)) => text,
        Err(e) => {
            tracing::error!(error = %e, op = "logout", "codex: logout task failed");
            format!("❌ {e}")
        }
    }
}

fn codex_not_wired() -> &'static str {
    crate::t!(
        th: "❌ sign in ChatGPT (Codex CLI) ยังไม่ได้ต่อสาย",
        en: "❌ ChatGPT (Codex CLI) sign-in is not wired"
    )
}

fn grok_not_wired() -> &'static str {
    crate::t!(
        th: "❌ sign in Grok ยังไม่ได้ต่อสาย",
        en: "❌ Grok sign-in is not wired"
    )
}

fn arg_of<'a>(content: &'a str, command: &str) -> &'a str {
    content
        .trim()
        .get(command.len()..)
        // silent-ok: command word longer than content is an Option miss; empty argument is the answer
        .unwrap_or_default()
        .trim()
}

/// `~` expanded, quotes stripped (`os.path.expanduser(arg.strip('"'))`).
fn expand_user(raw: &str) -> PathBuf {
    let raw = raw.trim().trim_matches('"');
    match raw.strip_prefix('~') {
        Some(rest) => {
            let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"));
            match home {
                Some(home) => PathBuf::from(home).join(rest.trim_start_matches(['/', '\\'])),
                None => PathBuf::from(raw),
            }
        }
        None => PathBuf::from(raw),
    }
}

/// `!backend`'s usage line over the live keys.
fn backend_usage(current: &str) -> String {
    let keys: Vec<String> = super::BACKENDS
        .iter()
        .map(|key| {
            format!(
                "`!backend {key}`{}",
                crate::backend_taxonomy::recommend(key)
            )
        })
        .collect();
    let keys = keys.join(", ");
    t!(
        th: format!("ใช้: {keys} (ตอนนี้ใช้ `{current}`)"),
        en: format!("Usage: {keys} (currently `{current}`)")
    )
}

impl Dispatcher {
    /// Answers a command; `false` = not one of them. `continue_was_on`: what
    /// [`JobControl::owner_spoke`] returned for this message.
    pub(super) async fn run_command(
        &self,
        cmds: &Arc<Commands>,
        command: &str,
        message: &Incoming,
        continue_was_on: bool,
    ) -> bool {
        let channel = message.channel;
        let content = message.content.trim();
        let arg = arg_of(content, command);
        let cid = channel.get();
        match command {
            "!model" => {
                tracing::info!(channel = cid, arg, "cmd: model");
                let reply = model_command(cmds, cid, arg);
                self.say(channel, &reply).await;
            }
            "!account" => {
                tracing::info!(channel = cid, arg, "cmd: account");
                self.account(cmds, message, arg).await
            }
            "!login" => {
                tracing::info!(channel = cid, arg, "cmd: login");
                self.login(cmds, channel, arg).await
            }
            "!agy login" => {
                // The code is a secret: log only that one came.
                tracing::info!(channel = cid, has_code = !arg.is_empty(), "cmd: agy login");
                let reply = agy_login_command(crate::agy::login::installed(), arg).await;
                self.post(channel, &reply).await;
            }
            "!grok login" => {
                tracing::info!(channel = cid, "cmd: grok login");
                match grok_login_start(crate::grok::login::installed()).await {
                    Ok((prompt, verdict)) => {
                        self.say(channel, &prompt).await;
                        // The device flow may take minutes: the verdict posts on its own task.
                        let out = self.out.clone();
                        tokio::spawn(async move {
                            let reply = Message {
                                content: grok_login_verdict(verdict).await,
                                ..Message::default()
                            };
                            if let Err(error) = out.send(channel, &reply).await {
                                tracing::warn!(channel = channel.get(), %error, "grok: login verdict not sent");
                            }
                        });
                    }
                    Err(reply) => self.say(channel, &reply).await,
                }
            }
            "!grok logout" => {
                tracing::info!(channel = cid, "cmd: grok logout");
                let reply = grok_logout_command(crate::grok::login::installed()).await;
                self.say(channel, &reply).await;
            }
            "!codex login" => {
                tracing::info!(channel = cid, "cmd: codex login");
                match codex_login_start(crate::codex::login::installed()).await {
                    Ok((prompt, verdict)) => {
                        self.say(channel, &prompt).await;
                        // The device flow may take minutes: the verdict posts on its own task.
                        let out = self.out.clone();
                        tokio::spawn(async move {
                            let reply = Message {
                                content: codex_login_verdict(verdict).await,
                                ..Message::default()
                            };
                            if let Err(error) = out.send(channel, &reply).await {
                                tracing::warn!(channel = channel.get(), %error, "codex: login verdict not sent");
                            }
                        });
                    }
                    Err(reply) => self.say(channel, &reply).await,
                }
            }
            "!codex logout" => {
                tracing::info!(channel = cid, "cmd: codex logout");
                let reply = codex_logout_command(crate::codex::login::installed()).await;
                self.say(channel, &reply).await;
            }
            "!backend" => {
                tracing::info!(channel = cid, arg, "cmd: backend");
                self.backend(cmds, message, arg).await
            }
            "!progress" => {
                tracing::info!(channel = cid, arg, "cmd: progress");
                let reply = cmds.progress.progress_command(channel, arg).await;
                self.say(channel, &reply).await;
            }
            "!kill" => {
                let reply = cmds.kill(channel.get()).await;
                self.say(channel, &reply).await;
            }
            "!continue" => {
                tracing::info!(channel = cid, arg, continue_was_on, "cmd: continue");
                self.continue_command(cmds, channel, arg, continue_was_on)
                    .await
            }
            "!clear" => {
                tracing::info!(
                    channel = cid,
                    thread = message.parent.is_some(),
                    "cmd: clear"
                );
                self.clear(cmds, message).await
            }
            "!memory" if cmds.memory.is_some() => {
                tracing::info!(channel = cid, arg, "cmd: memory");
                self.memory(cmds, channel, arg).await
            }
            "!goal" if cmds.goals.is_some() => {
                tracing::info!(channel = cid, arg, "cmd: goal");
                self.goal_cmd(cmds, channel, arg).await
            }
            "!emails" => {
                tracing::info!(channel = cid, "cmd: emails");
                match cmds.jobs.repo(cid).filter(|r| !r.trim().is_empty()) {
                    None => self.say(channel, emails_needs_repo()).await,
                    Some(repo) => {
                        match crate::owner_emails::ask(
                            &cmds.sessions,
                            &self.out,
                            channel,
                            &repo,
                            true,
                        )
                        .await
                        {
                            crate::owner_emails::Asked::TooMany(n) => {
                                self.say(channel, &crate::owner_emails::too_many_text(n))
                                    .await
                            }
                            crate::owner_emails::Asked::NotNeeded => {
                                self.say(channel, crate::owner_emails::single_author_text())
                                    .await
                            }
                            _ => {}
                        }
                    }
                }
            }
            "!settings" => {
                tracing::info!(channel = cid, "cmd: settings");
                match cmds.jobs.thread_settings(cid, None).await {
                    Some(card) => {
                        if let Err(error) = self.out.send(channel, &card).await {
                            tracing::error!(op = "thread_settings.card", channel = cid, %error, "cmd: settings card not sent");
                        }
                    }
                    None => {
                        self.say(channel, crate::thread_settings::needs_repo_text())
                            .await
                    }
                }
            }
            "!kept" => {
                tracing::info!(channel = cid, "cmd: kept");
                match crate::keeper::ui::list_card(cid) {
                    Some(card) => {
                        if let Err(error) = self.out.send(channel, &card).await {
                            tracing::error!(channel = cid, %error, "cmd: kept card not sent");
                        }
                    }
                    None => {
                        self.say(
                            channel,
                            t!(th: "ℹ️ keeper ปิดอยู่", en: "ℹ️ The keeper is off"),
                        )
                        .await
                    }
                }
            }
            "!skill" | "!skills" if cmds.skills.is_some() => self.skill(cmds, message).await,
            "!learn" if cmds.skills.as_ref().is_some_and(|s| s.learning().is_some()) => {
                self.learn(cmds, message).await
            }
            "!eval" | "!evaluate" if cmds.eval.is_some() => self.eval(cmds, channel, arg).await,
            "!work" if cmds.work.is_some() => {
                if let Some(work) = cmds.work.clone() {
                    tracing::info!(channel = channel.get(), arg, "cmd: work");
                    work.handle_command(channel, arg).await;
                }
            }
            "!kanban" if crate::kanban_runner::installed().is_some() => {
                if let Some(runner) = crate::kanban_runner::installed() {
                    let reply = runner.command(content).await;
                    for chunk in crate::out::chunk_text(&reply, crate::out::DISCORD_CHUNK_SIZE) {
                        self.say(channel, &chunk).await;
                    }
                }
            }
            "!usagedash" => {
                let started = cmds
                    .usage
                    .as_ref()
                    .is_some_and(|u| u.channel.is_some() && u.dash.is_some());
                let owner = self.owner.map(Id::get);
                tracing::info!(channel = cid, started, "cmd: usagedash");
                match dashboard::parse_command(owner, message.author.get(), content, started) {
                    Command::Reply(text) => self.say(channel, &text).await,
                    Command::Post => {
                        let Some(board) = &cmds.usage else {
                            return true;
                        };
                        let acc = &cmds.accounts;
                        let label = Some(acc.account_label(&acc.effective_dir()));
                        let reply = crate::usage_board::post(board, &self.out, label).await;
                        self.say(channel, &reply).await;
                    }
                }
            }
            "!tokens" | "!token" => {
                tracing::info!(channel = cid, arg, "cmd: tokens");
                self.tokens(cmds, channel, arg).await
            }
            "!browser" => {
                tracing::info!(channel = cid, len = arg.len(), "cmd: browser");
                self.browser(cmds, channel, arg).await
            }
            "!ge" => {
                let sub = arg.split_whitespace().next().unwrap_or_default();
                tracing::info!(channel = cid, sub, "cmd: ge");
                let reply = crate::ge_web::control::command(sub).await;
                self.say(channel, &reply).await;
            }
            "!tool" => {
                tracing::info!(channel = cid, arg, "cmd: tool");
                self.tool(cmds, channel, arg).await
            }
            "!wakeup" => {
                tracing::info!(channel = cid, arg, "cmd: wakeup");
                let reply = wakeup_command(cmds, cid, arg).await;
                self.say(channel, &reply).await;
            }
            "!feedback" => {
                tracing::info!(channel = cid, arg, "cmd: feedback");
                self.feedback(cmds, channel, arg).await
            }
            "!sync-docs" | "!sync-doc" | "!syncdocs" | "!syncdoc" => {
                tracing::info!(op = "sync_docs.manual", channel = cid, "cmd: sync-docs");
                self.sync_docs(cmds, channel)
            }
            "!compact" => {
                tracing::info!(op = "compact", channel = cid, "cmd: compact");
                let reply = compact(cmds.jobs.as_ref(), cid).await;
                self.say(channel, &reply).await;
            }
            "!auto" => {
                tracing::info!(channel = cid, arg, "cmd: auto");
                self.auto_toggle(cmds, channel, arg).await
            }
            "!output-schema" => {
                tracing::info!(channel = cid, arg, "cmd: output-schema");
                self.output_schema(cmds, channel, arg).await
            }
            _ => return false,
        }
        true
    }

    /// Answers a shorthand; `false` = not one of them. A backend key is `!backend <key>`.
    pub(super) async fn run_shorthand(
        &self,
        cmds: &Arc<Commands>,
        key: &str,
        message: &Incoming,
    ) -> bool {
        let channel = message.channel;
        match key {
            key if super::BACKENDS.contains(&key) => {
                tracing::info!(channel = channel.get(), key, "cmd: backend shorthand");
                self.backend(cmds, message, key).await
            }
            "progress" => {
                tracing::info!(channel = channel.get(), "cmd: progress status");
                let text = status_text(cmds.progress.enabled(channel));
                self.say(channel, &text).await;
            }
            "usage" => {
                tracing::info!(channel = channel.get(), "cmd: usage retired");
                self.say(channel, retired::usage()).await;
            }
            "balance" => {
                tracing::info!(channel = channel.get(), "cmd: balance");
                let balance = cmds.balance.clone();
                match tokio::task::spawn_blocking(move || balance.report()).await {
                    Ok(text) => self.say(channel, &text).await,
                    Err(error) => {
                        tracing::error!(channel = channel.get(), %error, "cmd: balance failed")
                    }
                }
            }
            "eval" | "evaluate" if cmds.eval.is_some() => self.eval(cmds, channel, "").await,
            "harnessnew" => {
                let text = harnessnew(cmds.jobs.as_ref(), channel.get());
                self.say(channel, &text).await;
            }
            _ => return false,
        }
        true
    }

    /// `!memory <args>`: the SQLite work runs off the event loop; `pending` posts the card.
    async fn memory(&self, cmds: &Arc<Commands>, channel: Id<ChannelMarker>, arg: &str) {
        let Some(ui) = cmds.memory.clone() else {
            return;
        };
        let (jobs, arg, cid) = (cmds.jobs.clone(), arg.to_owned(), channel.get());
        let reply = tokio::task::spawn_blocking(move || {
            let project = memory_ui::project_of(jobs.repo(cid).as_deref());
            ui.command(project.as_deref(), &arg)
        })
        .await;
        match reply {
            Ok(Reply::Text(text)) => self.say(channel, &text).await,
            Ok(Reply::Card(card)) => self.post(channel, &card).await,
            Err(error) => tracing::error!(channel = cid, %error, "cmd: memory failed"),
        }
    }

    /// A bot-typed goal turn; false = no job side took it (logged). [`crate::goal_ui::start_turn`].
    fn goal_turn(&self, cmds: &Arc<Commands>, channel: Id<ChannelMarker>, prompt: &str) -> bool {
        crate::goal_ui::start_turn(Some(cmds.jobs.as_ref()), channel, prompt)
    }

    /// One goal store call off the runtime; `None` = it failed (logged; a store error is also
    /// said in the thread as `❌`).
    async fn goal_write(
        &self,
        channel: Id<ChannelMarker>,
        op: &'static str,
        run: GoalOp,
    ) -> Option<Option<crate::goal::Goal>> {
        match tokio::task::spawn_blocking(run).await {
            Ok(Ok(goal)) => Some(goal),
            Ok(Err(error)) => {
                tracing::warn!(channel = channel.get(), op, %error, "cmd: goal write failed");
                self.say(channel, &format!("❌ {error}")).await;
                None
            }
            Err(error) => {
                tracing::error!(channel = channel.get(), op, %error, "cmd: goal task failed");
                None
            }
        }
    }

    /// After a goal write: repaint the card and say `line`; when the card cannot be posted, the
    /// line carries the full `reply_text` instead (owner 2026-11-18: short replies, card first).
    async fn goal_card_and_line(
        &self,
        goals: &Arc<crate::goal::Goals>,
        channel: Id<ChannelMarker>,
        key: &str,
        goal: &crate::goal::Goal,
        line: &str,
    ) {
        if crate::goal_ui::post_card(goals, &self.out, channel, key).await {
            self.say(channel, line).await;
        } else {
            tracing::warn!(
                channel = channel.get(),
                repo = key,
                "cmd: goal card not posted, full text sent"
            );
            self.say(
                channel,
                &format!("{line}\n{}", crate::goal_ui::reply_text(goal)),
            )
            .await;
        }
    }

    /// `!goal go` / `!goal set!`: the card's confirm button from the command line — activate,
    /// start the loop, repaint, then the loop's first turn.
    async fn goal_go(
        &self,
        cmds: &Arc<Commands>,
        channel: Id<ChannelMarker>,
        goals: &Arc<crate::goal::Goals>,
        key: &str,
        limits: crate::goal::LoopLimits,
    ) {
        let cid = channel.get();
        let run = {
            let (goals, key) = (goals.clone(), key.to_owned());
            move || {
                goals.activate(&key).and_then(|goal| match goal {
                    Some(g) if g.status == crate::goal::Status::Active => {
                        goals.start_loop_with(&key, limits)
                    }
                    _ => Ok(None),
                })
            }
        };
        match self.goal_write(channel, "go", Box::new(run)).await {
            Some(Some(_)) => {
                crate::goal_ui::post_card(goals, &self.out, channel, key).await;
                // The applied reply reads the resolver after the write (loop included).
                let read = {
                    let (goals, key) = (goals.clone(), key.to_owned());
                    move || goals.get(&key).map(|g| crate::goal_ui::reply_text(&g))
                };
                let text = tokio::task::spawn_blocking(read)
                    .await
                    .unwrap_or_else(|error| {
                        tracing::warn!(channel = cid, %error, "cmd: goal read failed");
                        None
                    });
                match text {
                    Some(text) => {
                        self.say(channel, &format!("{}\n{text}", goal_loop_started()))
                            .await;
                    }
                    None => self.say(channel, goal_loop_started()).await,
                }
                // ROADMAP §2/§5.2: the confirm press's own path — no first turn = no loop.
                if let Some(notice) = crate::goal_ui::first_turn(
                    Some(cmds.jobs.as_ref()),
                    goals,
                    &self.out,
                    channel,
                    key,
                )
                .await
                {
                    self.say(channel, &notice).await;
                }
            }
            Some(None) => {
                let bare = {
                    let (goals, key) = (goals.clone(), key.to_owned());
                    move || {
                        goals.get(&key).is_some_and(|g| {
                            g.status != crate::goal::Status::Done && g.acceptance.is_empty()
                        })
                    }
                };
                if tokio::task::spawn_blocking(bare)
                    .await
                    .unwrap_or_else(|error| {
                        tracing::warn!(channel = cid, %error, "cmd: goal read failed");
                        false
                    })
                {
                    crate::goal_ui::post_card(goals, &self.out, channel, key).await;
                    self.say(channel, &crate::goal::loop_needs_items_text())
                        .await;
                } else {
                    self.say(channel, goal_loop_none()).await;
                }
            }
            None => {}
        }
    }

    /// `!goal stop` / `!goal clear`: drops the scheduled loop retry (a failed loop turn's
    /// one-shot task) of this thread AND of the thread that owns the loop (ROADMAP §2: the retry
    /// sits in the owner's channel, which may not be the one the owner typed in), so a stopped
    /// loop does not run once more. Read the owner before a clear deletes the row.
    async fn drop_goal_retries(
        &self,
        cmds: &Arc<Commands>,
        goals: &Arc<crate::goal::Goals>,
        key: &str,
        cid: u64,
    ) {
        let Some(store) = cmds.jobs.wakeups() else {
            return;
        };
        let (goals, key) = (goals.clone(), key.to_owned());
        let run = move || {
            let mut channels = vec![cid];
            channels.extend(
                goals
                    .get(&key)
                    .and_then(|g| g.loop_channel)
                    .filter(|owner| *owner != cid),
            );
            channels
                .into_iter()
                .map(|channel| {
                    store
                        .delete_once(channel as i64, crate::goal::GOAL_LOOP_PROMPT)
                        .map(|count| (channel, count))
                })
                .collect::<Vec<_>>()
        };
        match tokio::task::spawn_blocking(run).await {
            Ok(results) => {
                for result in results {
                    match result {
                        Ok((_, 0)) => {}
                        Ok((channel, count)) => {
                            tracing::info!(channel, count, "cmd: goal retry cancelled")
                        }
                        Err(error) => {
                            tracing::warn!(channel = cid, %error, "cmd: goal retry not cancelled")
                        }
                    }
                }
            }
            Err(error) => tracing::error!(channel = cid, %error, "cmd: goal task failed"),
        }
    }

    /// `!goal` / `!goal set <objective>` / `!goal add <item>` / `!goal go` / `!goal stop` / `!goal clear`: the thread
    /// repo's durable goal. The
    /// reply and the card both render `Goals::get` — the resolver that settles status on read —
    /// so the command never shows a stored status the card contradicts.
    async fn goal_cmd(&self, cmds: &Arc<Commands>, channel: Id<ChannelMarker>, arg: &str) {
        let Some(goals) = cmds.goals.clone() else {
            return;
        };
        let cid = channel.get();
        let key = {
            let jobs = cmds.jobs.clone();
            tokio::task::spawn_blocking(move || {
                crate::memory_ui::project_of(jobs.repo(cid).as_deref()).filter(|k| !k.is_empty())
            })
            .await
            // silent-ok: a JoinError means the runtime is gone; no reply would be sent either way
            .unwrap_or_default()
        };
        let Some(key) = key else {
            self.say(channel, goal_needs_repo()).await;
            return;
        };
        // Split at the first whitespace, newline included: `!goal set Ship\n- item` is one message.
        let arg = arg.trim();
        let (verb, rest) = match arg.find(char::is_whitespace) {
            Some(at) => (&arg[..at], arg[at..].trim()),
            None => (arg, ""),
        };
        match verb {
            "set" | "set!" => {
                // One message holds objective, items and boundary (owner 2026-11-18, design A).
                let draft = crate::goal::parse_goal_set(rest);
                if let Err(problem) = crate::goal::check_goal_set(&draft) {
                    tracing::warn!(channel = cid, repo = %key, ?problem, chars = rest.chars().count(), "cmd: goal set refused");
                    self.say(channel, &goal_set_refused(problem)).await;
                    return;
                }
                let items = draft.acceptance.len();
                let run = {
                    let (goals, key) = (goals.clone(), key.clone());
                    move || {
                        goals.propose(
                            &key,
                            &draft.objective,
                            &draft.acceptance,
                            &draft.boundary,
                            Some(cid),
                        )
                    }
                };
                let goal = match tokio::task::spawn_blocking(run).await {
                    Ok(Ok(goal)) => goal,
                    Ok(Err(error)) => {
                        tracing::warn!(channel = cid, %error, "cmd: goal not proposed");
                        self.say(channel, &format!("❌ {error}")).await;
                        return;
                    }
                    Err(error) => {
                        tracing::error!(channel = cid, %error, "cmd: goal task failed");
                        return;
                    }
                };
                tracing::info!(channel = cid, repo = %key, items, now = verb == "set!", "cmd: goal set");
                if verb == "set!" {
                    return self
                        .goal_go(cmds, channel, &goals, &key, Default::default())
                        .await;
                }
                // No items: the backend drafts them for the owner to confirm (gate E).
                let drafting =
                    items == 0 && self.goal_turn(cmds, channel, crate::goal::GOAL_DRAFT_PROMPT);
                let line = if drafting {
                    goal_drafting()
                } else {
                    crate::t!(
                        th: "🟡 เสนอ goal แล้ว — ตรวจแล้วกด **ยืนยัน goal** บนการ์ด",
                        en: "🟡 Goal proposed — check it and press **Confirm goal** on the card"
                    )
                };
                self.goal_card_and_line(&goals, channel, &key, &goal, line)
                    .await;
            }
            "draft" => {
                let proposed = {
                    let (goals, key) = (goals.clone(), key.clone());
                    move || {
                        goals
                            .get(&key)
                            .map(|g| g.status == crate::goal::Status::Proposed)
                    }
                };
                match tokio::task::spawn_blocking(proposed).await {
                    Ok(Some(true)) => {
                        if self.goal_turn(cmds, channel, crate::goal::GOAL_DRAFT_PROMPT) {
                            self.say(channel, goal_drafting()).await;
                        }
                    }
                    Ok(Some(false)) => self.say(channel, goal_draft_confirmed()).await,
                    Ok(None) => self.say(channel, goal_none()).await,
                    Err(error) => {
                        tracing::error!(channel = cid, %error, "cmd: goal task failed")
                    }
                }
            }
            "go" => match crate::goal::parse_go_args(rest) {
                Ok(limits) => {
                    tracing::info!(channel = cid, repo = %key, cap = ?limits.cap, hours = ?limits.hours, "cmd: goal go");
                    self.goal_go(cmds, channel, &goals, &key, limits).await
                }
                Err(bad) => {
                    tracing::warn!(channel = cid, repo = %key, bad = %bad, "cmd: goal go refused");
                    self.say(channel, &goal_go_refused(&bad)).await;
                }
            },
            "stop" => {
                let run = {
                    let (goals, key) = (goals.clone(), key.clone());
                    move || goals.stop_loop(&key)
                };
                match tokio::task::spawn_blocking(run).await {
                    Ok(Ok(true)) => {
                        self.drop_goal_retries(cmds, &goals, &key, cid).await;
                        crate::goal_ui::post_card(&goals, &self.out, channel, &key).await;
                        self.say(channel, goal_loop_stopped()).await;
                    }
                    Ok(Ok(false)) => self.say(channel, goal_loop_off()).await,
                    Ok(Err(error)) => {
                        tracing::warn!(channel = cid, %error, "cmd: goal loop not stopped");
                        self.say(channel, &format!("❌ {error}")).await;
                    }
                    Err(error) => {
                        tracing::error!(channel = cid, %error, "cmd: goal task failed")
                    }
                }
            }
            "add" | "rm" | "edit" | "boundary" => {
                // Owner-only edits (a backend never does: owner 2026-10-29); one-line replies.
                let (id, text) = match rest.find(char::is_whitespace) {
                    Some(at) => (rest[..at].to_owned(), rest[at..].trim().to_owned()),
                    None => (rest.to_owned(), String::new()),
                };
                let (op, run): (&'static str, GoalOp) = {
                    let (goals, key, rest) = (goals.clone(), key.clone(), rest.to_owned());
                    match verb {
                        "add" => (
                            "add",
                            Box::new(move || goals.append_acceptance(&key, &rest)),
                        ),
                        "rm" => ("rm", Box::new(move || goals.remove_item(&key, &id))),
                        "edit" => ("edit", Box::new(move || goals.edit_item(&key, &id, &text))),
                        _ => (
                            "boundary",
                            Box::new(move || goals.set_boundary(&key, &rest)),
                        ),
                    }
                };
                let Some(goal) = self.goal_write(channel, op, run).await else {
                    return;
                };
                let Some(mut goal) = goal else {
                    // Refused: no goal, unknown id, blank text or the item cap.
                    let has_goal = {
                        let (goals, key) = (goals.clone(), key.clone());
                        move || goals.get(&key).is_some()
                    };
                    let has_goal = match tokio::task::spawn_blocking(has_goal).await {
                        Ok(has) => has,
                        Err(error) => {
                            tracing::error!(channel = cid, %error, "cmd: goal task failed");
                            false
                        }
                    };
                    let text = match (has_goal, verb) {
                        (false, _) => goal_none().to_owned(),
                        (true, "add") => goal_add_refused().to_owned(),
                        (true, _) => goal_edit_refused(rest),
                    };
                    tracing::info!(channel = cid, repo = %key, op = verb, has_goal, "cmd: goal edit refused");
                    return self.say(channel, &text).await;
                };
                tracing::info!(channel = cid, repo = %key, op = verb, count = goal.acceptance.len(), "cmd: goal edited");
                let mut line = goal_edited(verb, rest, &goal);
                // ROADMAP §2 P3: the last item went while the loop ran: nothing is left to verify,
                // so the loop stops and says so (before it stayed on and went silent).
                if verb == "rm" && goal.acceptance.is_empty() && goal.loop_on {
                    let run = {
                        let (goals, key) = (goals.clone(), key.clone());
                        move || goals.stop_loop(&key)
                    };
                    match tokio::task::spawn_blocking(run).await {
                        Ok(Ok(_)) => {
                            tracing::info!(channel = cid, repo = %key, reason = "no items left", "cmd: goal loop stopped");
                            goal.loop_on = false;
                            self.drop_goal_retries(cmds, &goals, &key, cid).await;
                        }
                        Ok(Err(error)) => {
                            tracing::error!(channel = cid, repo = %key, %error, next = "loop stays on, idle", "cmd: goal loop not stopped")
                        }
                        Err(error) => {
                            tracing::error!(channel = cid, %error, "cmd: goal task failed")
                        }
                    }
                    line = format!("{line}\n{}", crate::goal::loop_needs_items_text());
                }
                self.goal_card_and_line(&goals, channel, &key, &goal, &line)
                    .await;
            }
            "clear" => {
                self.drop_goal_retries(cmds, &goals, &key, cid).await;
                let run = {
                    let (goals, key) = (goals.clone(), key.clone());
                    move || goals.clear(&key, "cleared by !goal")
                };
                match tokio::task::spawn_blocking(run).await {
                    Ok(Ok(true)) => self.say(channel, goal_cleared()).await,
                    Ok(Ok(false)) => self.say(channel, goal_none()).await,
                    Ok(Err(error)) => {
                        tracing::warn!(channel = cid, %error, "cmd: goal not cleared");
                        self.say(channel, &format!("❌ {error}")).await;
                    }
                    Err(error) => {
                        tracing::error!(channel = cid, %error, "cmd: goal task failed")
                    }
                }
            }
            "" => {
                let read = {
                    let (goals, key) = (goals.clone(), key);
                    move || goals.get(&key).map(|g| crate::goal_ui::reply_text(&g))
                };
                match tokio::task::spawn_blocking(read).await {
                    Ok(Some(text)) => self.say(channel, &text).await,
                    Ok(None) => self.say(channel, goal_none()).await,
                    Err(error) => {
                        tracing::error!(channel = cid, %error, "cmd: goal task failed")
                    }
                }
            }
            _ => self.say(channel, goal_usage()).await,
        }
    }

    /// `!tokens [flags]` / `!token`: the `turn_usage` ledger through `usage_report`; `here` =
    /// this thread, plus its all-time harness total (`Ledger::thread_cost`, the header's
    /// `$thread`). Otherwise the same text as `saengharness diag tokens`, in code blocks.
    async fn tokens(&self, cmds: &Arc<Commands>, channel: Id<ChannelMarker>, arg: &str) {
        let Some(ledger) = cmds.ledger.clone() else {
            self.say(
                channel,
                t!(
                    th: "ℹ️ token ledger ไม่ได้เปิดใช้",
                    en: "ℹ️ The token ledger is not enabled"
                ),
            )
            .await;
            return;
        };
        let (cid, arg) = (channel.get(), arg.to_owned());
        let text = tokio::task::spawn_blocking(move || {
            let q = usage_report::parse(&arg, chrono::Local::now(), Some(cid))?;
            let mut text =
                usage_report::render(&usage_report::report(&ledger.rows(q.since), &q), &q);
            if let Some(thread) = q.thread {
                text.push_str(&usage_report::thread_total_line(ledger.thread_cost(thread)));
            }
            Ok::<_, String>(text)
        })
        .await;
        match text {
            Ok(Ok(text)) => {
                // 8 = the ``` fences and their newlines around each chunk.
                for chunk in chunk_text(&text, DISCORD_CHUNK_SIZE - 8) {
                    self.say(
                        channel,
                        &format!(
                            "```
{chunk}
```"
                        ),
                    )
                    .await;
                }
            }
            Ok(Err(error)) => self.say(channel, &format!("❌ {error}")).await,
            Err(error) => tracing::error!(channel = cid, %error, "cmd: tokens task failed"),
        }
    }

    /// `!account`: list, `main X`, `add <dir>`, or a pick. In the
    /// main channel a pick is for new threads (through the guard); in a thread it pins that
    /// thread.
    /// `!backend <key>`: a thread keeps the
    /// backend its name binds; the main channel switches silently and repaints the dashboard.
    async fn backend(&self, cmds: &Commands, message: &Incoming, arg: &str) {
        let channel = message.channel;
        let current = cmds.jobs.backend(channel.get());
        let shown = cmds.jobs.display_name(&current);
        // `!backend harness` / `!backend gemini` (the keys before the Anvil spec renames) still
        // switch to `anvil` / `agy`.
        let requested = crate::harness::canonical_key(&arg.to_lowercase());
        let log = |outcome: &str| {
            tracing::info!(
                channel = channel.get(),
                current = %current,
                requested = %requested,
                outcome,
                "cmd: backend result"
            )
        };
        let reply = if !super::BACKENDS.contains(&requested.as_str()) {
            log("usage");
            backend_usage(&shown)
        } else if message.parent.is_some() {
            log("thread_bound");
            t!(
                th: format!(
                    "ℹ️ Thread นี้ผูกกับ `{shown}` ไว้แล้ว คำสั่งเปลี่ยน backend มีผลเฉพาะช่องหลัก ไม่มีผลใน thread"
                ),
                en: format!(
                    "ℹ️ This thread is bound to `{shown}`; the backend command only applies to the main channel, not to threads"
                )
            )
        } else if requested == current {
            log("unchanged");
            t!(
                th: format!("ℹ️ ช่องนี้ใช้ `{shown}` อยู่แล้ว"),
                en: format!("ℹ️ This channel already uses `{shown}`")
            )
        } else {
            if cmds.jobs.set_backend(channel.get(), &requested) {
                log("switched");
            } else {
                tracing::warn!(
                    channel = channel.get(),
                    requested = %requested,
                    reason = "store refused the key",
                    "cmd: backend not stored"
                );
            }
            if Some(channel) == self.main {
                tracing::info!(
                    channel = channel.get(),
                    dashboard = self.dashboard.is_some(),
                    reason = "main channel switches silently",
                    "cmd: backend dashboard repaint"
                );
                if let Some(dashboard) = &self.dashboard {
                    dashboard.update().await;
                }
                return;
            }
            let name = cmds.jobs.display_name(&requested);
            t!(
                th: format!(
                    "✅ เปลี่ยน backend ของช่องนี้เป็น `{name}` แล้ว\nเธรดใหม่จะใช้ backend นี้ — เธรดที่เปิดไว้แล้วยังใช้ของเดิม"
                ),
                en: format!(
                    "✅ This channel's backend is now `{name}`\nNew threads use this backend; threads already open keep theirs"
                )
            )
        };
        self.say(channel, &reply).await;
    }

    /// `!login [account]`: the login without the dashboard panel. No arg posts the pick card;
    /// with one, that account's own card. Both carry the panel's own verbs (`relogin*`), so the
    /// CLI, the login link, the code modal and the ping live in one place (`router/login.rs`).
    async fn login(&self, cmds: &Commands, channel: Id<ChannelMarker>, arg: &str) {
        let acc = &cmds.accounts;
        let card = match arg.trim() {
            "" => Message {
                content: account_ui::relogin_pick_text().to_owned(),
                components: account_ui::relogin_select(acc),
                ..Message::default()
            },
            name => match acc.resolve(name) {
                Some(dir) => {
                    tracing::info!(
                        channel = channel.get(),
                        account = %log_account(&dir),
                        "cmd: login result"
                    );
                    Message {
                        content: account_ui::login_offer_text(acc, &dir),
                        components: account_ui::login_offer_components(acc, &dir),
                        ..Message::default()
                    }
                }
                None => {
                    tracing::info!(
                        channel = channel.get(),
                        outcome = "unknown",
                        reason = "no account matches",
                        "cmd: login result"
                    );
                    let summary = acc.summary();
                    let reply = t!(
                        th: format!("❌ ไม่รู้จัก account `{name}`\n{summary}"),
                        en: format!("❌ Unknown account `{name}`\n{summary}")
                    );
                    return self.say(channel, &reply).await;
                }
            },
        };
        self.post(channel, &card).await;
    }

    async fn account(&self, cmds: &Commands, message: &Incoming, arg: &str) {
        let acc = &cmds.accounts;
        let channel = message.channel;
        let in_main = message.parent.is_none();
        let words: Vec<&str> = arg.splitn(2, char::is_whitespace).collect();
        let first = words.first().map(|w| w.to_lowercase()).unwrap_or_default();
        let rest = words.get(1).map_or("", |r| r.trim());
        let unknown = |name: &str| {
            tracing::info!(
                channel = channel.get(),
                outcome = "unknown",
                reason = "no account matches",
                "cmd: account result"
            );
            let summary = acc.summary();
            t!(
                th: format!("❌ ไม่รู้จัก account `{name}`\n{summary}"),
                en: format!("❌ Unknown account `{name}`\n{summary}")
            )
        };
        let done = |action: &str, outcome: &str| {
            tracing::info!(
                channel = channel.get(),
                action,
                outcome,
                in_main,
                "cmd: account result"
            )
        };
        let reply = if arg.is_empty() {
            done("list", "ok");
            let mut lines = vec![
                t!(
                    th: "📧 **Claude accounts** (✅ = default ของ thread ใหม่)",
                    en: "📧 **Claude accounts** (✅ = default for new threads)"
                )
                .to_owned(),
                acc.summary(),
            ];
            if !in_main {
                lines.push(match acc.thread_pin(channel.get()) {
                    Some(pin) => {
                        let label = acc.account_label(&pin);
                        t!(
                            th: format!("thread นี้: `{label}`"),
                            en: format!("This thread: `{label}`")
                        )
                    }
                    None => t!(
                        th: "thread นี้: ยังไม่ pin (เทิร์น Claude แรกจะใช้ default)",
                        en: "This thread: not pinned yet (the first Claude turn uses the default)"
                    )
                    .to_owned(),
                });
            }
            if !acc.multi() {
                lines.push(
                    t!(
                        th: "ตั้ง `[claude] config_dirs` ใน `config.toml` เพื่อเพิ่ม account (docs/backends.md)",
                        en: "Set `[claude] config_dirs` in `config.toml` to add accounts (docs/backends.md)"
                    )
                    .to_owned(),
                );
            }
            lines.push(
                t!(
                    th: "สลับ: `!account <เลข|email>` · main: `!account main <เลข|email>` · เพิ่ม dir เดิม: `!account add <dir>`",
                    en: "Switch: `!account <number|email>` · main: `!account main <number|email>` · add an existing dir: `!account add <dir>`"
                )
                .to_owned(),
            );
            lines.join("\n")
        } else if first == "main" && !rest.is_empty() {
            match acc.set_main_dir(rest) {
                Ok(dir) => {
                    done("main", "ok");
                    let (label, rule) = (acc.account_label(&dir), acc.new_thread_account_text());
                    t!(
                        th: format!("⭐ main account = `{label}` — {rule}"),
                        en: format!("⭐ Main account = `{label}` — {rule}")
                    )
                }
                // silent-ok: unknown account name is shown to the user by unknown(rest)
                Err(_) => unknown(rest),
            }
        } else if first == "add" && !rest.is_empty() {
            let path = expand_user(rest);
            if !path.is_dir() {
                tracing::info!(
                    channel = channel.get(),
                    action = "add",
                    outcome = "refused",
                    path = %path.display(),
                    reason = "not a folder",
                    "cmd: account result"
                );
                t!(
                    th: format!("❌ ไม่พบโฟลเดอร์ `{}`", path.display()),
                    en: format!("❌ Folder not found: `{}`", path.display())
                )
            } else {
                match acc.add_dir(&path.to_string_lossy()) {
                    Ok(dir) => {
                        let label = acc.account_label(&dir);
                        let mut text = t!(
                            th: format!("✅ เพิ่ม `{label}` แล้ว"),
                            en: format!("✅ Added `{label}`")
                        );
                        let token = Accounts::token_status(&dir) == TokenStatus::Ok;
                        tracing::info!(
                            channel = channel.get(),
                            action = "add",
                            outcome = "ok",
                            token,
                            "cmd: account result"
                        );
                        if !token {
                            text.push_str(t!(
                                th: " — ยังไม่มี token ใช้ได้: กด 🔑 Login ใหม่ บน dashboard",
                                en: " — no usable token yet: press 🔑 Login again on the dashboard"
                            ));
                        }
                        text
                    }
                    Err(error) => {
                        tracing::info!(
                            channel = channel.get(),
                            action = "add",
                            outcome = "error",
                            %error,
                            "cmd: account result"
                        );
                        format!("❌ {error}")
                    }
                }
            }
        } else if let Some(dir) = acc.resolve(arg) {
            if in_main {
                match account_ui::pick_default(acc, &dir) {
                    Ok(account_ui::Pick::Applied(_)) => {
                        done("pick", "applied");
                        let rule = acc.new_thread_account_text();
                        t!(
                            th: format!("✅ {rule}; thread เดิมไม่เปลี่ยน"),
                            en: format!("✅ {rule}; existing threads are unchanged")
                        )
                    }
                    Ok(account_ui::Pick::Confirm { text, view }) => {
                        done("pick", "confirm_asked");
                        let ask = Message {
                            content: text,
                            components: view.components(),
                            ..Message::default()
                        };
                        self.post(channel, &ask).await;
                        return;
                    }
                    Err(error) => {
                        tracing::info!(
                            channel = channel.get(),
                            action = "pick",
                            outcome = "error",
                            %error,
                            "cmd: account result"
                        );
                        account_ui::switch_refused_text(&error)
                    }
                }
            } else {
                match acc.set_thread_dir(channel.get(), &dir) {
                    Ok(dir) => {
                        done("thread_pin", "ok");
                        let label = acc.account_label(&dir);
                        t!(
                            th: format!(
                                "✅ thread นี้ใช้ Claude account `{label}` — เทิร์นหน้าเริ่ม session ใหม่บน account นี้ (ประวัติเดิมส่งต่อผ่าน carry-over brief)"
                            ),
                            en: format!(
                                "✅ This thread uses Claude account `{label}` — the next turn starts a new session on this account (history carries over through the carry-over brief)"
                            )
                        )
                    }
                    Err(error) => {
                        tracing::info!(
                            channel = channel.get(),
                            action = "thread_pin",
                            outcome = "error",
                            %error,
                            "cmd: account result"
                        );
                        format!("❌ {error}")
                    }
                }
            }
        } else {
            unknown(arg)
        };
        self.say(channel, &reply).await;
    }

    /// `!browser <task>`: one harness turn whose prompt runs the browser sub-agent (the normal
    /// job flow replies). Only the harness backend has the `agent` tool; anything else refuses
    /// before a job is queued.
    async fn browser(&self, cmds: &Arc<Commands>, channel: Id<ChannelMarker>, arg: &str) {
        // `!browser status`: read-only, no backend turn, any backend (docs/browser.md#setup-status).
        if arg.trim().eq_ignore_ascii_case("status") {
            let inputs = cmds.browser.clone();
            let report = tokio::task::spawn_blocking(move || {
                common::browser_status::probe(&inputs).render()
            })
            .await
            .unwrap_or_else(|error| format!("browser status failed: {error}"));
            tracing::info!(
                channel = channel.get(),
                len = report.len(),
                "cmd: browser status"
            );
            self.say(
                channel,
                &format!(
                    "🧭 **browser status**
```text
{report}
```"
                ),
            )
            .await;
            return;
        }
        // `!browser install [moli]`: the approval card only; the ✅ installs
        // (docs/browser.md#install).
        if let Some(tool) = install_tool(arg) {
            let Some(setup) = cmds.bsk.clone() else {
                tracing::warn!(
                    channel = channel.get(),
                    reason = "not wired",
                    "cmd: browser install"
                );
                return;
            };
            let card = tokio::task::spawn_blocking(move || setup.card(tool, ""))
                .await
                .unwrap_or_else(|e| Err(format!("card task failed: {e}")));
            tracing::info!(
                channel = channel.get(),
                tool = tool.label(),
                offered = card.is_ok(),
                "cmd: browser install"
            );
            match card {
                Ok(card) => self.post(channel, &card).await,
                Err(why) => {
                    self.say(channel, &format!("❌ {} install: {why}", tool.label()))
                        .await
                }
            }
            return;
        }
        let backend = cmds.jobs.backend(channel.get());
        if crate::harness::backend_profile(&backend).is_none() {
            tracing::info!(
                channel = channel.get(),
                backend,
                outcome = "refused",
                "cmd: browser"
            );
            self.say(
                channel,
                t!(
                    th: "❌ `!browser` ใช้ได้เมื่อเธรดนี้วิ่งบน Anvil เท่านั้น",
                    en: "❌ `!browser` needs this thread on the Anvil backend",
                ),
            )
            .await;
            return;
        }
        if arg.trim().is_empty() {
            self.say(
                channel,
                t!(
                    th: "ใช้: `!browser <task>` · `!browser --lite <task>` · `!browser status` · `!browser install [moli]`",
                    en: "Usage: `!browser <task>` · `!browser --lite <task>` · `!browser status` · `!browser install [moli]`",
                ),
            )
            .await;
            return;
        }
        // `--lite`: Moli for this one task (docs/browser.md#moli).
        let (lite, task) = split_lite(arg);
        if task.is_empty() {
            self.say(
                channel,
                t!(
                    th: "ใช้: `!browser --lite <task>`",
                    en: "Usage: `!browser --lite <task>`",
                ),
            )
            .await;
            return;
        }
        // A turn that starts on Moli with no Moli installed: install the pinned build first
        // (sha256-checked, no card); a failure is said and the turn falls back to Chrome.
        if let Some(setup) = cmds.bsk.clone() {
            let probe = setup.clone();
            let missing = tokio::task::spawn_blocking(move || probe.moli_missing(lite))
                .await
                .unwrap_or(false); // silent-ok: a failed stat task skips the install; the turn falls back by itself
            if missing {
                tracing::info!(
                    channel = channel.get(),
                    op = "browser.moli.auto_install",
                    "cmd: browser installs moli"
                );
                self.say(
                    channel,
                    t!(
                        th: "⏳ ติดตั้ง Moli (headless browser) ก่อนเริ่มงาน…",
                        en: "⏳ Installing Moli (headless browser) before the task…",
                    ),
                )
                .await;
                let outcome = setup.approve(common::browser_status::Tool::Moli).await;
                self.say(channel, &outcome).await;
            }
        }
        let note = if lite { BROWSER_LITE_NOTE } else { "" };
        let job = crate::dispatch::Job::synthetic(
            channel,
            format!("{BROWSER_PROMPT_PREFIX}{note}{task}"),
            crate::dispatch::TurnKind::Browser,
        );
        match cmds.jobs.start_watched(job) {
            Some((id, _rx)) => {
                // The receiver is dropped on purpose: the job flow posts the answer itself.
                tracing::info!(channel = channel.get(), job = %id, "cmd: browser queued");
                let queued = t!(
                    th: format!("🧭 ส่งงาน browser sub-agent แล้ว: {arg}"),
                    en: format!("🧭 Browser sub-agent queued: {arg}"),
                )
                .to_owned();
                self.say(channel, &queued).await;
            }
            None => tracing::debug!(
                channel = channel.get(),
                "cmd: browser not queued (no job side)"
            ),
        }
    }

    /// `!continue [n]` / `!continue off` Every message cancels the mode before parsing, so
    /// `off` would always say "not on"; `continue_was_on` (read before that cancel) fixes it.
    async fn continue_command(
        &self,
        cmds: &Commands,
        channel: Id<ChannelMarker>,
        arg: &str,
        continue_was_on: bool,
    ) {
        let arg = arg.to_lowercase();
        if arg == "off" {
            tracing::info!(
                channel = channel.get(),
                outcome = if continue_was_on { "off" } else { "was_off" },
                "cmd: continue result"
            );
            let reply = if continue_was_on {
                t!(th: "⏹ ปิด `!continue` แล้ว", en: "⏹ `!continue` is off")
            } else {
                t!(
                    th: "ℹ️ `!continue` ยังไม่ได้เปิดอยู่",
                    en: "ℹ️ `!continue` is not on"
                )
            };
            self.say(channel, reply).await;
            return;
        }
        let rounds = if arg.is_empty() {
            CONTINUE_DEFAULT_N
        } else if arg.chars().all(|c| c.is_ascii_digit()) {
            arg.parse::<u32>()
                .unwrap_or(CONTINUE_MAX_N)
                .clamp(1, CONTINUE_MAX_N)
        } else {
            tracing::info!(
                channel = channel.get(),
                outcome = "usage",
                reason = "arg not a number",
                "cmd: continue result"
            );
            self.say(
                channel,
                t!(
                    th: "ใช้: `!continue [n]` หรือ `!continue off`",
                    en: "Usage: `!continue [n]` or `!continue off`"
                ),
            )
            .await;
            return;
        };
        let cid = channel.get();
        cmds.jobs.continue_on(cid, rounds);
        tracing::info!(
            channel = cid,
            count = rounds,
            outcome = "on",
            "cmd: continue result"
        );
        let reply = t!(
            th: format!(
                "▶️ เปิด `!continue` แล้ว — จะพิมพ์ \"continue\" ต่ออัตโนมัติสูงสุด {rounds} รอบ ให้ครบ {rounds} รอบเสมอ (พิมพ์ `!continue off` เพื่อยกเลิก)"
            ),
            en: format!(
                "▶️ `!continue` is on — it types \"continue\" for you automatically, up to {rounds} rounds, always the full {rounds} rounds (type `!continue off` to cancel)"
            )
        );
        self.say(channel, &reply).await;
        let idle = cmds.jobs.running(cid).is_empty();
        if idle && cmds.jobs.continue_take(cid) {
            tracing::info!(channel = cid, "cmd: continue first nudge");
            self.start(Job::synthetic(
                channel,
                CONTINUE_NUDGE_PROMPT,
                crate::dispatch::TurnKind::Bot,
            ));
        } else {
            tracing::info!(
                channel = cid,
                idle,
                reason = if idle {
                    "no nudge left"
                } else {
                    "a job is running; nudge after it"
                },
                "cmd: continue first nudge skipped"
            );
        }
    }

    /// `!auto`: the unattended follow-up chip loop of this thread (`auto_chip`, owner
    /// 2026-11-22). Bare = toggle, `on` / `off` set it; the answer is the state it is in now.
    async fn auto_toggle(&self, cmds: &Arc<Commands>, channel: Id<ChannelMarker>, arg: &str) {
        let cid = channel.get();
        let want = match arg.trim().to_ascii_lowercase().as_str() {
            "" => None,
            "on" => Some(true),
            "off" => Some(false),
            _ => {
                tracing::info!(channel = cid, outcome = "usage", "cmd: auto result");
                self.say(channel, &crate::auto_chip::usage()).await;
                return;
            }
        };
        let current = match cmds.jobs.auto_chip_get(cid) {
            None => {
                tracing::warn!(channel = cid, reason = "no bot db", "cmd: auto result");
                self.say(channel, &crate::auto_chip::no_db()).await;
                return;
            }
            // ROADMAP §3 P3: an unreadable state is not "off": a bare toggle would turn the loop
            // on blindly. `on` / `off` need no read, so they still go through.
            Some(Err(error)) if want.is_none() => {
                tracing::error!(
                    channel = cid,
                    %error,
                    next = "nothing changed; the owner is told",
                    "cmd: auto state not read"
                );
                self.say(channel, &crate::auto_chip::read_failed(&error))
                    .await;
                return;
            }
            Some(Err(error)) => {
                tracing::warn!(channel = cid, %error, want = ?want, "cmd: auto state not read, explicit set");
                false
            }
            Some(Ok(on)) => on,
        };
        let on = want.unwrap_or(!current);
        if !cmds.jobs.auto_chip_set(cid, on) {
            tracing::warn!(channel = cid, on, reason = "not stored", "cmd: auto result");
            self.say(channel, &crate::auto_chip::no_db()).await;
            return;
        }
        tracing::info!(channel = cid, on, "cmd: auto result");
        self.say(channel, &crate::auto_chip::status_line(on)).await;
    }

    /// `!feedback`: bare = the command list (`llm_feedback::help_text`). `!feedback req` /
    /// `request` / `ask`: ask the model now for feedback on this task (the same prompt the
    /// card's button sends, so the model is asked once and the answer stores itself). `!feedback list`
    /// shows this repo's last stored entries plus their total. `!feedback clear` (`clean` /
    /// `remove` / `rm`) wipes this machine's whole table, every repo (owner 2026-11-24: a reset
    /// of the installed bot's feedback).
    async fn feedback(&self, cmds: &Arc<Commands>, channel: Id<ChannelMarker>, arg: &str) {
        let cid = channel.get();
        if ["clear", "clean", "remove", "rm"]
            .iter()
            .any(|word| arg.eq_ignore_ascii_case(word))
        {
            let reply = match cmds.jobs.feedback_clear() {
                Some(text) => text,
                None => {
                    tracing::warn!(
                        channel = cid,
                        reason = "no bot db",
                        "cmd: feedback clear not run"
                    );
                    llm_feedback::clear_failed()
                }
            };
            tracing::info!(channel = cid, arg, len = reply.len(), "cmd: feedback clear");
            self.say(channel, &reply).await;
            return;
        }
        if arg.eq_ignore_ascii_case("list") {
            let repo = match cmds.jobs.repo(cid) {
                Some(repo) => repo,
                None => {
                    tracing::info!(
                        channel = cid,
                        reason = "no repo bound",
                        "cmd: feedback list"
                    );
                    String::new()
                }
            };
            let reply = match cmds.jobs.feedback_list(&repo) {
                Some(text) => text,
                None => {
                    tracing::warn!(
                        channel = cid,
                        reason = "no bot db",
                        "cmd: feedback list not read"
                    );
                    llm_feedback::unreadable_list()
                }
            };
            tracing::info!(
                channel = cid,
                path = repo,
                len = reply.len(),
                "cmd: feedback list"
            );
            for chunk in chunk_text(&reply, DISCORD_CHUNK_SIZE) {
                self.say(channel, &chunk).await;
            }
            return;
        }
        if arg.is_empty() {
            tracing::info!(channel = cid, outcome = "help", "cmd: feedback result");
            self.say(channel, &llm_feedback::help_text()).await;
            return;
        }
        let words = arg.split_whitespace().collect::<Vec<_>>().join(" ");
        if words.eq_ignore_ascii_case("export") || words.eq_ignore_ascii_case("export all") {
            self.feedback_export(cmds, channel, words.len() > "export".len())
                .await;
            return;
        }
        if !["req", "request", "ask"]
            .iter()
            .any(|word| arg.eq_ignore_ascii_case(word))
        {
            tracing::info!(channel = cid, outcome = "usage", "cmd: feedback result");
            self.say(channel, &llm_feedback::usage_line()).await;
            return;
        }
        tracing::info!(channel = cid, outcome = "ask", "cmd: feedback result");
        self.start(Job::synthetic(
            channel,
            llm_feedback::ASK_PROMPT,
            crate::dispatch::TurnKind::FeedbackAsk,
        ));
    }

    /// `!sync-docs` (+ typo aliases, docs/sync-docs.md): the sync point moves to now (thread repo
    /// HEAD), then a turn with `sync_docs::PROMPT` starts.
    fn sync_docs(&self, cmds: &Arc<Commands>, channel: Id<ChannelMarker>) {
        cmds.mark_synced(channel.get());
        self.start(Job::synthetic(
            channel,
            common::rule_hook::sync_docs::PROMPT,
            crate::dispatch::TurnKind::Bot,
        ));
    }

    /// `!feedback export` / `export all` (owner 2026-11-27): the thread repo's rows (`all` =
    /// every repo's) posted as Markdown file(s), oldest first; no rows = a text line.
    async fn feedback_export(&self, cmds: &Arc<Commands>, channel: Id<ChannelMarker>, all: bool) {
        let cid = channel.get();
        let scope = if all {
            None
        } else {
            Some(cmds.jobs.repo(cid).unwrap_or_default())
        };
        let label = scope.as_deref().unwrap_or("all");
        let Some(files) = cmds.jobs.feedback_export(scope.as_deref()) else {
            tracing::warn!(
                channel = cid,
                op = "feedback export",
                scope = label,
                reason = "no bot db or unreadable",
                next = "nothing posted",
                "cmd: feedback export not read"
            );
            self.say(channel, &llm_feedback::export_failed()).await;
            return;
        };
        if files.is_empty() {
            tracing::info!(
                channel = cid,
                scope = label,
                rows = 0,
                "cmd: feedback export"
            );
            self.say(channel, &llm_feedback::export_empty(scope.as_deref()))
                .await;
            return;
        }
        for file in files {
            tracing::info!(
                channel = cid,
                scope = label,
                file = %file.name,
                bytes = file.content.len(),
                "cmd: feedback export"
            );
            let message = Message {
                files: vec![crate::out::File {
                    name: file.name,
                    bytes: file.content.into_bytes(),
                }],
                ..Message::default()
            };
            self.post(channel, &message).await;
        }
    }

    /// `!clear` (threads only) / `!clear carryover`. In a thread bound to a repo
    /// it first forgets the repo (owner, 2026-10-29: as if the folder was never read,
    /// [`crate::forget`]). Then (owner 2026-11-18) the thread's session dir is removed and the
    /// thread deleted; nothing is sent to the backend. A thread that will not go = WARN, purge,
    /// reply.
    async fn clear(&self, cmds: &Commands, message: &Incoming) {
        let channel = message.channel;
        if self.main == Some(channel) || message.parent.is_none() {
            tracing::info!(
                channel = channel.get(),
                outcome = "skipped",
                reason = "not a thread",
                "clear: refused"
            );
            return;
        }
        let cid = channel.get();
        if clear::is_carryover(&message.content) {
            let repo = cmds.jobs.repo(cid);
            let muted = repo
                .as_deref()
                .is_some_and(|repo| cmds.jobs.mute_carryover(repo));
            let outcome = match (&repo, muted) {
                (None, _) => "no_repo",
                (Some(_), true) => "ok",
                (Some(_), false) => "error",
            };
            if outcome == "error" {
                tracing::warn!(
                    channel = cid,
                    path = repo.as_deref().unwrap_or_default(),
                    outcome,
                    reason = "mute not stored",
                    "clear: carryover mute"
                );
            } else {
                tracing::info!(
                    channel = cid,
                    path = repo.as_deref().unwrap_or_default(),
                    outcome,
                    "clear: carryover mute"
                );
            }
            self.say(channel, &clear::carryover_text(repo.as_deref(), muted))
                .await;
            return;
        }
        let backend = cmds.jobs.backend(cid);
        let asked = MessageRef {
            channel,
            message: message.id,
        };
        // Owner 2026-11-02: answer at once; the forget below can hold for a minute. Newer than
        // the command, so the purge keeps it; the final reply edits it.
        let working = self.say_ref(channel, clear::working_text()).await;
        let mut forgot = None;
        let mut others_deleted = 0usize;
        if let (Some(places), Some(repo)) = (cmds.forget.clone(), cmds.jobs.repo(cid)) {
            let jobs = cmds.jobs.clone();
            let shown = repo.clone();
            let all = clear::is_all(&message.content);
            let wiped = tokio::task::spawn_blocking(move || {
                let busy = |c| !jobs.running(c).is_empty();
                if all {
                    crate::forget::forget(&places, &repo, cid, busy)
                } else {
                    crate::forget::forget_thread(&places, &repo, cid, busy)
                }
            })
            .await
            .unwrap_or_else(|error| Err(crate::forget::Refused::Store(error.to_string())));
            match wiped {
                Ok(report) => {
                    if all {
                        others_deleted = self
                            .delete_other_threads(cmds, cid, &report.thread_ids)
                            .await;
                    }
                    forgot = Some(if all {
                        crate::forget::report_text(&shown, &report)
                    } else {
                        crate::forget::thread_report_text(&report)
                    })
                }
                Err(refused) => {
                    tracing::warn!(channel = cid, repo = %shown, ?refused, "clear: repo not forgotten");
                    self.say_or_edit(channel, working, &crate::forget::refused_text(&refused))
                        .await;
                    return;
                }
            }
        }
        // A bound thread was checked by the forget; an unbound one is checked here.
        let running = cmds.jobs.running(cid);
        if !running.is_empty() {
            tracing::warn!(channel = cid, jobs = ?running, outcome = "refused", reason = "job running", "clear: refused");
            self.say_or_edit(channel, working, clear::busy_text()).await;
            return;
        }
        // Owner 2026-11-20: a `!work` thread also forgets its card, so the next poll reads it as
        // new and opens a fresh thread instead of editing a row that points at a dead thread.
        let dropped = match cmds.work.clone() {
            Some(work) => {
                tokio::task::spawn_blocking(move || work.reset_thread(cid))
                    .await
                    // silent-ok: reset_thread logs its own db errors; a JoinError loses nothing
                    .unwrap_or_default()
            }
            None => Vec::new(),
        };
        if !dropped.is_empty() {
            tracing::info!(channel = cid, cards = ?dropped, "clear: work card forgotten");
        }
        // Owner 2026-11-18: no `/clear` job and no rules re-prime; the thread is done with.
        cmds.jobs.clear_reset(cid);
        let dir = cmds.sessions.dir(cid);
        let removed = tokio::task::spawn_blocking(move || clear::remove_session_dir(&dir))
            .await
            // silent-ok: a JoinError means the runtime is gone; remove_session_dir logs its own errors
            .unwrap_or(false);
        tracing::info!(channel = cid, backend = %backend, session_dir_removed = removed, "clear: start");
        match self.out.delete_channel(channel).await {
            Ok(()) => {
                tracing::info!(channel = cid, outcome = "thread deleted", "clear: done");
                return;
            }
            Err(error) => tracing::warn!(
                channel = cid,
                %error,
                next = "purge the thread and reply",
                "clear: thread not deleted"
            ),
        }
        let deleted = clear::purge_messages_before(&self.out, asked).await;
        tracing::info!(
            channel = cid,
            count = deleted,
            outcome = "thread kept",
            "clear: done"
        );
        let mut reply = clear::confirmation_text(&cmds.jobs.display_name(&backend), deleted);
        if !dropped.is_empty() {
            reply = format!("{reply}\n{}", clear::card_forgotten_text(&dropped));
        }
        if others_deleted > 0 {
            reply = format!(
                "{reply}\n{}",
                crate::t!(
                    th: format!("🗑️ ลบ thread อื่นของ repo แล้ว {others_deleted} thread"),
                    en: format!("🗑️ Deleted {others_deleted} other repo threads"),
                )
            );
        }
        if let Some(forgot) = forgot {
            reply = format!(
                "{reply}
{forgot}"
            );
        }
        self.say_or_edit(channel, working, &reply).await;
    }

    /// `!clear all`: deletes every repo thread in `ids` except `asking` and main; a channel that
    /// is not a thread is skipped, a failure is logged and skipped. Returns the deleted count.
    async fn delete_other_threads(&self, cmds: &Commands, asking: u64, ids: &[u64]) -> usize {
        let (mut deleted, mut skipped, mut failed) = (0usize, 0usize, 0usize);
        for &id in ids {
            if id == asking || self.main.map(|m| m.get()) == Some(id) {
                continue;
            }
            let channel = Id::new(id);
            match self.out.thread_parent(channel).await {
                Ok(Some(_)) => {}
                other => {
                    skipped += 1;
                    let reason = match other {
                        Ok(_) => "not a thread".to_owned(),
                        Err(error) => format!("parent lookup failed: {error}"),
                    };
                    tracing::info!(
                        op = "clear_all",
                        channel = id,
                        reason,
                        "clear_all skip channel"
                    );
                    continue;
                }
            }
            if let Some(work) = cmds.work.clone() {
                // silent-ok: reset_thread logs its own db errors; a JoinError loses nothing
                let _ = tokio::task::spawn_blocking(move || work.reset_thread(id)).await;
            }
            cmds.jobs.clear_reset(id);
            let dir = cmds.sessions.dir(id);
            // silent-ok: remove_session_dir logs its own errors
            let _ = tokio::task::spawn_blocking(move || clear::remove_session_dir(&dir)).await;
            match self.out.delete_channel(channel).await {
                Ok(()) => deleted += 1,
                Err(error) => {
                    failed += 1;
                    tracing::warn!(op = "clear_all", channel = id, %error, "clear_all: thread not deleted");
                }
            }
        }
        tracing::info!(
            op = "clear_all",
            threads_deleted = deleted,
            skipped,
            failed,
            "clear_all: other threads done"
        );
        deleted
    }

    /// `!eval [args]`: no args = the card; a run starts off the event loop (`EvalUi::drive`).
    async fn eval(&self, cmds: &Commands, channel: Id<ChannelMarker>, arg: &str) {
        let Some(ui) = cmds.eval.clone() else { return };
        tracing::info!(channel = channel.get(), arg, "cmd: eval");
        ui.handle_command(channel, arg).await;
    }

    /// `!tool on` posts the bundle card, `!tool off` clears the thread's bundles; Anvil only
    /// (owner 2026-11-06, docs/dispatch.md#tool).
    async fn tool(&self, cmds: &Commands, channel: Id<ChannelMarker>, arg: &str) {
        let cid = channel.get();
        let backend = cmds.jobs.backend(cid);
        if backend != crate::backends::ANVIL {
            tracing::info!(channel = cid, backend = %backend, outcome = "refused", reason = "not anvil", "cmd: tool result");
            let name = cmds.jobs.display_name(&backend);
            self.say(
                channel,
                &t!(
                    th: format!("❌ `!tool` ใช้ได้กับ backend Anvil เท่านั้น (เธรดนี้ใช้ {name})"),
                    en: format!("❌ `!tool` works on the Anvil backend only (this thread runs {name})")
                ),
            )
            .await;
            return;
        }
        match arg.trim().to_ascii_lowercase().as_str() {
            "on" => {
                let picked = cmds.sessions.get_tools(cid);
                tracing::info!(channel = cid, tools = %picked.join(","), outcome = "card", "cmd: tool result");
                self.post(channel, &crate::tool_ui::card(cid, &picked))
                    .await;
            }
            "off" => {
                let saved = cmds.sessions.set_tools(cid, &[]);
                tracing::info!(channel = cid, saved, outcome = "off", "cmd: tool result");
                let reply = if saved {
                    format!(
                        "🧰 {} — {}",
                        crate::tool_ui::status_line(&cmds.sessions.get_tools(cid)),
                        t!(th: "มีผลตั้งแต่ turn ถัดไป", en: "applies from the next turn")
                    )
                } else {
                    t!(th: "❌ ปิด tool ไม่สำเร็จ (ดู log)", en: "❌ Could not turn the tools off (see the log)").to_owned()
                };
                self.say(channel, &reply).await;
            }
            _ => {
                tracing::info!(channel = cid, outcome = "usage", "cmd: tool result");
                self.say(
                    channel,
                    t!(th: "ใช้: `!tool on` (เลือก tool) หรือ `!tool off`", en: "Usage: `!tool on` (pick tools) or `!tool off`"),
                )
                .await;
            }
        }
    }

    /// `!output-schema` (t3-3, docs/output-schema.md): set / show / clear the thread's
    /// structured output schema (`<session-dir>/output_schema.json`).
    async fn output_schema(&self, cmds: &Commands, channel: Id<ChannelMarker>, arg: &str) {
        let cid = channel.get();
        let (arg, dir) = (arg.trim().to_owned(), cmds.sessions.dir(cid));
        let reply = tokio::task::spawn_blocking(move || match arg.to_ascii_lowercase().as_str() {
            "clear" => {
                let removed = crate::output_schema::clear_schema(&dir);
                tracing::info!(
                    channel = cid,
                    outcome = if removed { "cleared" } else { "nothing" },
                    "cmd: output-schema result"
                );
                if removed {
                    t!(
                        th: "🗑️ ลบ output schema ของเธรดนี้แล้ว",
                        en: "🗑️ Cleared this thread's output schema"
                    )
                    .to_owned()
                } else {
                    t!(
                        th: "ไม่มี output schema ในเธรดนี้",
                        en: "This thread has no output schema"
                    )
                    .to_owned()
                }
            }
            "" => match crate::output_schema::load_schema(&dir) {
                Some(schema) => format!("📋 {}", schema_value(&schema)),
                None => t!(
                    th: "ไม่มี output schema — ตั้งด้วย `!output-schema {\"key\": \"type\"}`",
                    en: "No output schema — set one with `!output-schema {\"key\": \"type\"}`"
                )
                .to_owned(),
            },
            json => match crate::output_schema::parse_schema(json) {
                Ok(schema) => match crate::output_schema::store_schema(&dir, &schema) {
                    Ok(()) => {
                        tracing::info!(
                            channel = cid,
                            keys = schema.len(),
                            outcome = "stored",
                            "cmd: output-schema result"
                        );
                        format!("📋 {}", schema_value(&schema))
                    }
                    Err(error) => {
                        tracing::warn!(channel = cid, %error, "cmd: output-schema write failed");
                        t!(
                            th: "❌ บันทึก output schema ไม่สำเร็จ (ดู log)",
                            en: "❌ Could not save the output schema (see the log)"
                        )
                        .to_owned()
                    }
                },
                Err(problem) => {
                    tracing::info!(
                        channel = cid,
                        problem,
                        outcome = "refused",
                        "cmd: output-schema result"
                    );
                    format!(
                        "{} ({problem})",
                        t!(
                            th: "❌ รูปแบบไม่ถูกต้อง — ใช้ `!output-schema {\"key\": \"string|number|boolean|array|object|any\"}` (≤32 keys), `!output-schema clear` หรือไม่มีอาร์กิวเมนต์",
                            en: "❌ Invalid input — use `!output-schema {\"key\": \"string|number|boolean|array|object|any\"}` (≤32 keys), `!output-schema clear`, or no argument"
                        )
                    )
                }
            },
        })
        .await
        .unwrap_or_else(|error| {
            tracing::warn!(channel = cid, %error, "cmd: output-schema task failed");
            t!(
                th: "❌ เกิดข้อผิดพลาดขณะจัดการ output schema (ดู log)",
                en: "❌ Error while handling the output schema (see the log)"
            )
            .to_owned()
        });
        self.say(channel, &reply).await;
    }

    async fn post(&self, channel: Id<ChannelMarker>, message: &Message) {
        if let Err(error) = self.out.send(channel, message).await {
            tracing::warn!(channel = channel.get(), %error, "dispatch: reply not sent");
        }
    }
}

/// `!wakeup` lists the thread's wakeups; `!wakeup cancel w<id>` stops one (its note rides the
/// owner's next message to the model). Owner 2026-11-09, docs/harness.md#schedule_wakeup.
async fn wakeup_command(cmds: &Commands, cid: u64, arg: &str) -> String {
    let Some(store) = cmds.jobs.wakeups() else {
        tracing::warn!(channel = cid, reason = "no scheduler", "cmd: wakeup result");
        return t!(th: "❌ ไม่มีตัวตั้งเวลาในรอบนี้", en: "❌ No scheduler this boot").to_owned();
    };
    let arg = arg.trim().to_owned();
    let channel = cid as i64;
    let lower = arg.to_ascii_lowercase();
    let cancel = lower == "cancel" || lower.starts_with("cancel ");
    let id_text = if cancel {
        arg.get("cancel".len()..)
            // silent-ok: `cancel` is ASCII and was matched, so the slice exists; empty = no id
            .unwrap_or_default()
            .trim()
            .to_owned()
    } else {
        String::new()
    };
    let id = crate::wakeup::parse_id(&id_text);
    // The store work runs off the runtime; the text is built here, where the UI language scope is.
    type Done = rusqlite::Result<Result<Vec<crate::lounge::Task>, Option<crate::lounge::Task>>>;
    let done = tokio::task::spawn_blocking(move || -> Done {
        if !cancel {
            return Ok(Ok(store.live_wakeups(Some(channel))?));
        }
        let ours = match id {
            Some(id) => store
                .task(id)?
                .filter(|t| t.channel_id == channel && t.once),
            None => None,
        };
        let stopped = match ours {
            Some(task) => store.stop_wakeup(task.id, crate::lounge::WAKE_CANCELLED)?,
            None => None,
        };
        tracing::info!(channel, id = ?id, cancelled = stopped.is_some(), "cmd: wakeup cancel");
        Ok(Err(stopped))
    })
    .await;
    match done {
        Ok(Ok(Ok(live))) => crate::wakeup::list_text(&live, crate::lounge::now()),
        Ok(Ok(Err(stopped))) => crate::wakeup::cancel_text(&id_text, stopped.as_ref()),
        Ok(Err(error)) => {
            tracing::error!(channel = cid, %error, "cmd: wakeup store failed");
            t!(th: format!("❌ wakeup: {error}"), en: format!("❌ wakeup: {error}"))
        }
        Err(error) => {
            tracing::error!(channel = cid, %error, "cmd: wakeup task failed");
            t!(th: format!("❌ wakeup: {error}"), en: format!("❌ wakeup: {error}"))
        }
    }
}

/// `!model [name|off]`: the thread's model override.
fn model_command(cmds: &Commands, cid: u64, arg: &str) -> String {
    let backend = cmds.jobs.backend(cid);
    let name = cmds.jobs.display_name(&backend);
    let threads = &cmds.models.threads;
    let off = matches!(
        arg.to_lowercase().as_str(),
        "off" | "reset" | "default" | "-"
    );
    if backend == crate::backends::ANVIL
        && let Some(reply) = profile_command(&cmds.models, cid, arg, off)
    {
        return reply;
    }
    if arg.is_empty() {
        tracing::info!(channel = cid, backend = %backend, outcome = "show", "cmd: model result");
        return match threads.thread_model(cid) {
            Some(current) => t!(
                th: format!("🧠 โมเดลของเธรดนี้ (`{name}`): **{current}** — ล้างด้วย `!model off`"),
                en: format!("🧠 This thread's model (`{name}`): **{current}** — clear it with `!model off`")
            ),
            None => t!(
                th: format!("🧠 เธรดนี้ใช้ค่า default ของ `{name}` — ตั้ง override ด้วย `!model <ชื่อโมเดล>`"),
                en: format!("🧠 This thread uses the default of `{name}` — set an override with `!model <model name>`")
            ),
        };
    }
    if off {
        threads.set_thread_model(cid, None);
        tracing::info!(channel = cid, backend = %backend, outcome = "cleared", "cmd: model result");
        return t!(
            th: format!("🧠 ล้าง override แล้ว — `{name}` กลับไปใช้ค่า default"),
            en: format!("🧠 Override cleared — `{name}` is back on its default")
        );
    }
    threads.set_thread_model(cid, Some(arg));
    tracing::info!(
        channel = cid,
        backend = %backend,
        model = arg,
        outcome = "set",
        "cmd: model result"
    );
    t!(
        th: format!(
            "🧠 ตั้งโมเดลของเธรดนี้ (`{name}`) เป็น **{arg}** แล้ว — มีผลกับเทิร์นถัดไป (backend ที่รองรับการสลับโมเดล)"
        ),
        en: format!(
            "🧠 This thread's model (`{name}`) is now **{arg}** — applies from the next turn (on backends that support switching models)"
        )
    )
}

/// `!model [profile|off]` in a harness thread with a profile file wired: show, pin or clear the
/// thread's profile (`profile.txt`); every reply reads the resolver after the write. `None` = no
/// profile file (the plain `!model` override applies).
fn profile_command(
    models: &crate::model_resolve::Models,
    cid: u64,
    arg: &str,
    off: bool,
) -> Option<String> {
    use crate::profiles::{Source, label};
    let (outcome, written) = match (arg.is_empty(), off) {
        (true, _) => ("show", Ok(())),
        (_, true) => ("cleared", models.set_thread_profile(cid, None)),
        _ => ("set", models.set_thread_profile(cid, Some(arg))),
    };
    let picked = models.harness_profile(Some(cid))?;
    let (catalog, r) = match written.and(picked) {
        Ok(found) => found,
        Err(reply) => {
            tracing::info!(channel = cid, picked = arg, outcome = "refused", reason = %reply, "cmd: model profile result");
            return Some(reply);
        }
    };
    tracing::info!(channel = cid, picked = arg, profile = %r.profile.name, outcome, "cmd: model profile result");
    let from = match r.source {
        Source::Pinned => t!(th: "ตั้งไว้ในเธรดนี้", en: "pinned in this thread"),
        Source::Default => t!(th: "default ของ dashboard", en: "the dashboard default"),
        Source::First => t!(th: "profile แรกใน config", en: "the first profile in config"),
    };
    let names: Vec<String> = catalog
        .profiles
        .iter()
        .map(|p| format!("`{}`", p.name))
        .collect();
    let head = match outcome {
        "set" => t!(th: "✅ ตั้ง profile แล้ว — ", en: "✅ Profile set — "),
        "cleared" => t!(
            th: "✅ ล้าง profile ของเธรดแล้ว — ",
            en: "✅ Thread profile cleared — "
        ),
        _ => "",
    };
    let (shown, names) = (label(&r), names.join(", "));
    Some(t!(
        th: format!(
            "🧠 {head}เธรดนี้ใช้ **{shown}** ({from}) — มี: {names} · เปลี่ยนด้วย `!model <profile>`, ล้างด้วย `!model off`"
        ),
        en: format!(
            "🧠 {head}This thread uses **{shown}** ({from}) — available: {names} · change with `!model <profile>`, clear with `!model off`"
        )
    ))
}

/// `!compact` (owner 2026-11-23; Gemini 2026-12-10): Anvil or Gemini only, no turn running; then
/// [`JobControl::compact_session`]'s reply (`""` = the job side is gone: a failure line).
async fn compact(jobs: &dyn JobControl, channel: u64) -> String {
    use crate::backends::ANVIL;
    use crate::model_resolve::AGY;
    let backend = jobs.backend(channel);
    if backend != ANVIL && backend != AGY {
        tracing::info!(op = "compact", channel, %backend, outcome = "skipped", reason = "not the anvil or agy backend", "cmd: compact result");
        let (anvil, gemini, now) = (
            jobs.display_name(ANVIL),
            jobs.display_name(AGY),
            jobs.display_name(&backend),
        );
        return t!(
            th: format!("ℹ️ `!compact` ใช้ได้เฉพาะเธรดที่ใช้ `{anvil}` หรือ `{gemini}` (เธรดนี้ใช้ `{now}`)"),
            en: format!("ℹ️ `!compact` only works on `{anvil}` or `{gemini}` (this thread runs `{now}`)")
        );
    }
    let running = jobs.running(channel);
    if !running.is_empty() {
        let labels = running.join(", ");
        tracing::info!(op = "compact", channel, running = %labels, outcome = "skipped", reason = "turn running", "cmd: compact result");
        return t!(
            th: format!("⏳ มี turn กำลังทำงาน ({labels}): รอให้จบก่อนค่อย `!compact`"),
            en: format!("⏳ A turn is running ({labels}): `!compact` waits until it ends")
        );
    }
    let reply = jobs.compact_session(channel).await;
    if reply.is_empty() {
        tracing::error!(
            op = "compact",
            channel,
            reason = "no reply from the job side",
            next = "owner told",
            "cmd: compact result"
        );
        return t!(
            th: "❌ compact ไม่สำเร็จ — ไม่มีตัวรัน job",
            en: "❌ Compaction failed: the job runner is not available"
        )
        .to_string();
    }
    tracing::info!(
        op = "compact",
        channel,
        outcome = "replied",
        "cmd: compact result"
    );
    reply
}

/// `!harnessnew` (the force-new shorthand): arms the channel's one-shot
/// `--force-new`; refused off the harness backend.
fn harnessnew(jobs: &dyn JobControl, channel: u64) -> String {
    use crate::backends::ANVIL;
    let backend = jobs.backend(channel);
    let harness = jobs.display_name(ANVIL);
    if backend != ANVIL {
        tracing::info!(channel, %backend, outcome = "skipped", reason = "not the harness backend", "cmd: harnessnew");
        let now = jobs.display_name(&backend);
        return t!(
            th: format!("ℹ️ `!harnessnew` ใช้ได้เฉพาะตอนใช้ `{harness}` (ตอนนี้ใช้ `{now}`)"),
            en: format!("ℹ️ `!harnessnew` only works while on `{harness}` (currently `{now}`)")
        );
    }
    if jobs.arm_force_new(channel) {
        jobs.forget_sub_agent_models(channel);
        tracing::info!(channel, outcome = "armed", "cmd: harnessnew");
        t!(
            th: format!("🔄 ข้อความถัดไปจะเริ่ม session ใหม่ของ `{harness}` (บทสนทนาเดิมกับ backend จะไม่ถูกอ่านต่อ)"),
            en: format!("🔄 The next message starts a fresh `{harness}` session (the earlier backend conversation is not read again)")
        )
    } else {
        tracing::warn!(
            channel,
            outcome = "error",
            reason = "force-new marker not written",
            "cmd: harnessnew"
        );
        t!(
            th: "❌ ตั้งค่า reset ไม่สำเร็จ — เขียนไฟล์ในโฟลเดอร์ session ไม่ได้",
            en: "❌ Could not arm the reset — cannot write a file in the session folder"
        )
        .to_string()
    }
}
