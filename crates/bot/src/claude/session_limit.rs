//! claude session-limit backend picker (M3). Doc:
//! `docs/claude-accounts.md` ("Session-limit picker").
//!
//! A claude job failing with "You've hit your session limit · resets <time>" gets a card offering
//! another backend. A pick is ping-gated, then the ORIGINAL prompt (plus the cut-off output tail
//! and a handoff block) re-runs on it: success binds the thread to that backend, failure re-offers
//! until the reset. Past reset + [`CONTINUE_DELAY_S`] the bot sends [`CONTINUE_TEXT`] to the
//! limited backend, unless the thread's auto-continue toggle is off (then the card only flips to
//! "past reset" and stays live). A new thread for the same repo cancels the old offer.
//!
//! Sync state machine behind one mutex; every side effect goes through [`LimitDeps`] (Discord
//! card send/edit, ping, job start, thread files). State is in-memory by design: a restart
//! cancels every offer. Each offer has a serial; a deadline timer acts only on its own serial,
//! so a settled offer never needs its task cancelled.

use common::config::keys;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use twilight_model::channel::message::component::{ButtonStyle, SelectMenuOption};
use twilight_model::channel::message::embed::EmbedField;
use twilight_model::channel::message::{Component, Embed, EmojiReactionType};

use crate::claude::profile::Failover;
use crate::claude::run::failover_text;
use crate::kill_job::is_error_result;
use crate::t;

/// Grace after the reset before "continue" goes out (owner: land 1 minute past the reset).
pub const CONTINUE_DELAY_S: f64 = 60.0;
/// Re-check cadence while this offer's own retry job still runs at the deadline.
pub const DEADLINE_POLL_S: f64 = 15.0;
/// Cap on that wait: a retry stuck at "running" must not park the deadline (job 631b2bb1).
pub const DEADLINE_MAX_WAIT_S: f64 = 600.0;
/// Bound for [`LimitDeps::thread_gone`] (an HTTP fetch when uncached); on timeout the thread
/// reads as alive. Enforced by the deps implementation.
pub const THREAD_CHECK_TIMEOUT_S: f64 = 10.0;
/// How much of the failed run's streamed output rides on the retry prompt (the tail).
pub const PARTIAL_TAIL_CHARS: usize = 3000;
pub const CONTINUE_TEXT: &str = "Your previous turn was cut off by the session usage limit; the limit has now reset. Continue the task from where you stopped. Check what is already done first and do not redo finished steps.";
/// What the cards and the log call [`CONTINUE_TEXT`].
pub const CONTINUE_LABEL: &str = "continue";
pub const SELECT_ID: &str = "saengharness:session_limit:backend_select";
pub const TOGGLE_ID: &str = "saengharness:session_limit:continue_toggle";
pub const MODEL_SELECT_ID: &str = "saengharness:session_limit:model_select";
pub const SWITCH_ID: &str = "saengharness:session_limit:switch";

pub fn expired_text() -> &'static str {
    t!(
        th: "การ์ดนี้หมดอายุหรือถูกยกเลิกไปแล้ว",
        en: "This card has expired or was cancelled"
    )
}
pub fn busy_text() -> &'static str {
    t!(
        th: "กำลังทดสอบ/รันงานบน backend ที่เลือกไว้อยู่ — รอผลก่อน",
        en: "Testing/running on the chosen backend — wait for the result"
    )
}
pub fn foreign_model_text() -> &'static str {
    t!(
        th: "ตัวเลือกโมเดลนี้ไม่ตรงกับ backend ที่เลือกอยู่ — เลือก backend ใหม่",
        en: "This model choice does not match the chosen backend — pick the backend again"
    )
}
pub fn not_chosen_text() -> &'static str {
    t!(
        th: "เลือก backend จากเมนูก่อน",
        en: "Pick a backend from the menu first"
    )
}
pub fn thread_gone_text() -> &'static str {
    t!(
        th: "thread นี้ถูกลบหรือปิดใช้งานแล้ว — ยกเลิกการเลือก",
        en: "This thread was deleted or closed — the pick is cancelled"
    )
}
pub fn thread_gone_reason() -> &'static str {
    t!(
        th: "thread ถูกลบหรือปิดใช้งานแล้ว",
        en: "The thread was deleted or closed"
    )
}
pub fn same_repo_reason() -> &'static str {
    t!(
        th: "เปิด thread ใหม่สำหรับ repo/folder เดียวกัน",
        en: "A new thread was opened for the same repo/folder"
    )
}
pub fn toggle_busy_text() -> &'static str {
    t!(
        th: "กำลังรันงานบน backend ที่เลือกอยู่ — สลับโหมดได้หลังผลออก",
        en: "Running on the chosen backend — switch the mode once the result is out"
    )
}
pub fn toggle_off_text() -> &'static str {
    t!(
        th: "✅ ปิดแล้ว — บอทไม่ส่ง \"continue\" เอง เลือก backend ได้จนกว่าจะสำเร็จ",
        en: "✅ Off — the bot will not send \"continue\" itself; pick a backend until one works"
    )
}
pub fn toggle_on_text() -> &'static str {
    t!(
        th: "✅ เปิดแล้ว — ถึงเวลา reset แล้วไม่เลือก บอทจะส่ง \"continue\" เอง",
        en: "✅ On — if nothing is picked by the reset time, the bot sends \"continue\" itself"
    )
}

const ORANGE: u32 = 0xE6_7E_22;
const BLURPLE: u32 = 0x58_65_F2;
const RED: u32 = 0xE7_4C_3C;
const GREEN: u32 = 0x2E_CC_71;
const GREY: u32 = 0x95_A5_A6;

/// A thread's (model, effort) pick; `(None, None)` = the backend's dashboard default.
pub type Pick = (Option<String>, Option<String>);

/// Side effects, injected. Contract: every method except [`thread_gone`](Self::thread_gone) and
/// [`ping`](Self::ping) is called under the state mutex, so it must not block for long and must
/// never call back into [`SessionLimit`]. `edit_card` enqueues a coalesced edit and returns.
pub trait LimitDeps: Send + Sync {
    /// Unix seconds.
    fn now(&self) -> f64;
    fn display_name(&self, backend: &str) -> String;
    fn has_model_choices(&self, backend: &str) -> bool;
    /// `model_pick.parse_choice`; `None` = the value does not belong to `backend`.
    fn parse_choice(&self, backend: &str, value: &str) -> Option<Pick>;
    /// The dashboard backend select options, `limited` excluded.
    fn backend_options(&self, limited: &str) -> Vec<SelectMenuOption>;
    /// The dashboard model·effort options of `backend`, `pick` marked default.
    fn model_options(&self, backend: &str, pick: &Pick) -> Vec<SelectMenuOption>;
    /// Whether `backend` reads the rules from its own global file (claude/gemini).
    fn has_global_rules(&self, backend: &str) -> bool;
    fn rules_text(&self) -> String;
    /// The thread's pending repo instruction (`_load_pending_repo_instruction`).
    fn repo_instruction(&self, channel_id: u64) -> Option<String>;
    /// Deleted, archived or locked. Bounded by [`THREAD_CHECK_TIMEOUT_S`], fail-open (false).
    fn thread_gone(&self, channel_id: u64) -> bool;
    /// `_channel_job_running`.
    fn job_running(&self, channel_id: u64) -> bool;
    fn thread_pick(&self, channel_id: u64) -> Pick;
    fn apply_pick(&self, channel_id: u64, pick: &Pick);
    /// Blocking `run_backend("ping", ...)` on `backend`; the result text.
    fn ping(&self, channel_id: u64, backend: &str) -> String;
    /// `_start_agy_job`; `backend: None` = the thread's own backend. Returns the job id.
    fn start_job(&self, prompt: &str, channel_id: u64, backend: Option<&str>) -> String;
    fn set_thread_backend(&self, channel_id: u64, backend: &str);
    /// Post the offer card; the message id, `None` when the send failed.
    fn send_card(&self, channel_id: u64, embed: Embed, view: LimitView) -> Option<u64>;
    fn edit_card(&self, card: u64, edit: CardEdit);
    /// The Claude accounts the card offers, best first (`Accounts::spares`). Not under the
    /// state mutex: it may probe an expired spare.
    fn spares(&self, _channel_id: u64) -> Vec<String> {
        Vec::new()
    }
    /// The owner picked Claude on `dir`: the thread and its session move there
    /// (`Accounts::move_to`). Not under the state mutex.
    fn move_account(&self, _channel_id: u64, _dir: &str) -> Option<Failover> {
        None
    }
    /// `{email} - {folder}` of a Claude account dir.
    fn account_label(&self, dir: &str) -> String {
        crate::claude::profile::account_tag(dir)
    }
    /// Posts a plain text line in the thread.
    fn notice(&self, _channel_id: u64, _text: &str) {}
}

/// The backend select value of Claude on account `dir` (owner 2026-11-04: the card offers the
/// limited backend again on each spare account).
pub fn claude_at(dir: &str) -> String {
    format!("{CLAUDE_AT}{dir}")
}

const CLAUDE_AT: &str = "claude@";
/// Discord caps a select at 25 options.
const MAX_OPTIONS: usize = 25;

/// The account dir of a [`claude_at`] value.
fn spare_of(value: &str) -> Option<&str> {
    value.strip_prefix(CLAUDE_AT)
}

/// The backend a select value runs: `claude` for a [`claude_at`] value, else the value.
fn backend_of(value: &str) -> &str {
    if spare_of(value).is_some() {
        "claude"
    } else {
        value
    }
}

/// The one name of a select value every card and reply shows: `{backend} · {account}` for
/// Claude on a spare, else the backend's display name.
fn choice_name(deps: &dyn LimitDeps, value: &str) -> String {
    match spare_of(value) {
        Some(dir) => format!(
            "{} · {}",
            deps.display_name("claude"),
            deps.account_label(dir)
        ),
        None => deps.display_name(value),
    }
}

/// The card's components as data; [`LimitView::components`] renders them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LimitView {
    pub limited: String,
    /// The Claude accounts offered first in the backend select, best first.
    pub spares: Vec<String>,
    pub chosen: Option<String>,
    pub pick: Pick,
    pub disabled: bool,
}

impl LimitView {
    /// The live card of `offer`: its staged choice (the default until the owner picks).
    fn of(offer: &Offer) -> Self {
        LimitView {
            limited: offer.limited.clone(),
            spares: offer.spares.clone(),
            chosen: offer.chosen.clone(),
            pick: offer.pick.clone(),
            disabled: false,
        }
    }

    /// `offer`'s card while a switch runs: every control disabled.
    fn busy(offer: &Offer) -> Self {
        LimitView {
            disabled: true,
            ..Self::of(offer)
        }
    }

    pub fn custom_ids(&self) -> Vec<&'static str> {
        let mut ids = vec![SELECT_ID];
        if self.chosen.is_some() {
            ids.extend([MODEL_SELECT_ID, SWITCH_ID]);
        }
        ids.push(TOGGLE_ID);
        ids
    }

    /// Backend select (Claude on each spare first), then (staged backend) model select + ▶️
    /// switch, then the toggle.
    pub fn components(&self, deps: &dyn LimitDeps) -> Vec<Component> {
        let mut options: Vec<SelectMenuOption> = self
            .spares
            .iter()
            .map(|dir| SelectMenuOption {
                default: false,
                description: None,
                emoji: Some(EmojiReactionType::Unicode {
                    name: "🧠".to_owned(),
                }),
                label: choice_name(deps, &claude_at(dir))
                    .chars()
                    .take(100)
                    .collect(),
                value: claude_at(dir),
            })
            .chain(deps.backend_options(&self.limited))
            .take(MAX_OPTIONS)
            .collect();
        for o in &mut options {
            o.default = self.chosen.as_deref() == Some(o.value.as_str());
        }
        let limited_name = deps.display_name(&self.limited);
        let placeholder = t!(
            th: format!("เลือก backend มาทำงานต่อ ({limited_name} ติด limit)"),
            en: format!("Pick a backend to continue ({limited_name} hit its limit)")
        );
        let mut rows = vec![row(select(SELECT_ID, placeholder, options, self.disabled))];
        if let Some(chosen) = &self.chosen {
            let name = choice_name(deps, chosen);
            let models = deps.model_options(backend_of(chosen), &self.pick);
            if !models.is_empty() {
                rows.push(row(select(
                    MODEL_SELECT_ID,
                    t!(
                        th: format!("โมเดล/effort ของ {name}..."),
                        en: format!("Model/effort for {name}...")
                    ),
                    models,
                    self.disabled,
                )));
            }
            rows.push(row(button(
                SWITCH_ID,
                t!(
                    th: format!("สลับไปใช้ {name}"),
                    en: format!("Switch to {name}")
                ),
                Some("▶️"),
                ButtonStyle::Success,
                self.disabled,
            )));
        }
        rows.push(row(button(
            TOGGLE_ID,
            t!(
                th: "ปิด/เปิดส่ง \"continue\" เอง",
                en: "Turn auto \"continue\" on/off"
            )
            .into(),
            None,
            ButtonStyle::Secondary,
            self.disabled,
        )));
        rows
    }
}

fn select(
    id: &str,
    placeholder: String,
    options: Vec<SelectMenuOption>,
    disabled: bool,
) -> Component {
    crate::components::select(id.to_owned(), placeholder, options, disabled)
}

fn button(
    id: &str,
    label: String,
    emoji: Option<&str>,
    style: ButtonStyle,
    disabled: bool,
) -> Component {
    crate::components::button(id.to_owned(), &label, emoji, style, disabled)
}

/// A row of one component (the shared `row` takes several).
fn row(component: Component) -> Component {
    crate::components::row(vec![component])
}

/// One card edit: a full repaint (`view: None` strips the components = terminal card) or a
/// components-only repaint (the embed stays).
#[allow(clippy::large_enum_variant)] // a few per offer; boxing buys nothing
#[derive(Clone, Debug)]
pub enum CardEdit {
    Card {
        embed: Embed,
        view: Option<LimitView>,
    },
    View(LimitView),
}

// ── pure helpers ───────────────────────────────────────────────────────────

/// `[saengharness] session_limit_picker` (default on): the master switch passed to
/// [`SessionLimit::new`].
pub fn picker_enabled(s: &common::config::Settings) -> bool {
    s.bool(keys::SAENGHARNESS_SESSION_LIMIT_PICKER)
}

pub fn is_session_limit_error(text: &str) -> bool {
    text.to_lowercase().contains("session limit")
}

/// English context block appended to the retry prompt: the tail of the cut-off output.
pub fn partial_block(partial_text: Option<&str>) -> String {
    let text = partial_text.unwrap_or("").trim();
    if text.is_empty() {
        return String::new();
    }
    let chars: Vec<char> = text.chars().collect();
    let tail: String = chars[chars.len().saturating_sub(PARTIAL_TAIL_CHARS)..]
        .iter()
        .collect();
    format!(
        "\n\n[Context — the previous backend hit its session limit mid-task. Its last streamed output before the cutoff, verbatim:]\n{tail}"
    )
}

/// Retry-prompt handoff: the repo pointer, plus the rules when the picked backend has no global
/// rules file (`rules: None`).
pub fn handoff_block(repo_path: Option<&str>, rules: Option<&str>) -> String {
    let mut parts = Vec::new();
    if let Some(repo) = repo_path.filter(|r| !r.is_empty()) {
        parts.push(format!(
            "The working repo for this task: `{repo}`. Read its README.md, AGENTS.md and CLAUDE.md (when present) at the repo root first and follow them for the whole session."
        ));
    }
    if let Some(rules) = rules.filter(|r| !r.is_empty()) {
        parts.push(format!("### Project rules\n\n{rules}"));
    }
    parts.join("\n\n")
}

/// `os.path.normcase(os.path.normpath(p))`: separators unified, trailing separator dropped,
/// lowercased on Windows. ponytail: `..` is kept, not collapsed; enough for repo-path equality.
pub fn norm_path(path: Option<&str>) -> Option<String> {
    let path = path.filter(|p| !p.is_empty())?;
    let norm: PathBuf = Path::new(path).components().collect();
    let s = norm.to_string_lossy().into_owned();
    Some(if cfg!(windows) { s.to_lowercase() } else { s })
}

/// Local "%H:%M" of a unix timestamp.
pub fn hhmm(ts: f64) -> String {
    chrono::DateTime::from_timestamp(ts as i64, 0)
        .map(|t| t.with_timezone(&chrono::Local).format("%H:%M").to_string())
        // silent-ok: Option from from_timestamp: out-of-range timestamp renders as empty text
        .unwrap_or_default()
}

// ── embeds (`name` = the backend's display name) ───────────────────────────

fn embed(title: String, description: Option<String>, color: u32, fields: Vec<EmbedField>) -> Embed {
    Embed {
        author: None,
        color: Some(color),
        description,
        fields,
        footer: None,
        image: None,
        kind: "rich".to_owned(),
        provider: None,
        thumbnail: None,
        timestamp: None,
        title: Some(title),
        url: None,
        video: None,
    }
}

fn continue_field(name: &str) -> EmbedField {
    EmbedField {
        inline: false,
        name: t!(
            th: format!("ข้อความ \"{CONTINUE_LABEL}\" {name}"),
            en: format!("\"{CONTINUE_LABEL}\" message {name}")
        ),
        value: CONTINUE_TEXT.to_string(),
    }
}

/// The card's second line: what happens when the reset window closes.
pub fn window_line(reset_at: f64, auto_continue: bool, now: f64) -> String {
    let t = hhmm(reset_at);
    if !auto_continue {
        t!(
            th: format!("บอทไม่ส่ง \"{CONTINUE_LABEL}\" เอง — เลือก backend ได้จนกว่าจะสำเร็จ"),
            en: format!("The bot will not send \"{CONTINUE_LABEL}\" itself — pick a backend until one works")
        )
    } else if now >= reset_at {
        t!(
            th: format!("ผ่าน {t} แล้ว — ถ้าไม่เลือกต่อ บอทจะส่ง \"{CONTINUE_LABEL}\" ให้ backend เดิมเร็ว ๆ นี้"),
            en: format!("Past {t} — if nothing is picked, the bot will send \"{CONTINUE_LABEL}\" to the original backend shortly")
        )
    } else {
        t!(
            th: format!("จนถึง {t} หลังนั้นบอทจะส่ง \"{CONTINUE_LABEL}\" ให้ backend เดิมเอง"),
            en: format!("Until {t}, after that the bot sends \"{CONTINUE_LABEL}\" to the original backend")
        )
    }
}

pub fn offer_embed(name: &str, reset_at: f64, auto_continue: bool, _now: f64) -> Embed {
    let t = hhmm(reset_at);
    let fallback = if auto_continue {
        t!(
            th: format!(
                "ไม่เลือก หรือสลับไม่สำเร็จจนถึง {t} → บอทจะส่ง \"{CONTINUE_LABEL}\" ให้ {name} เองหลัง reset 1 นาที"
            ),
            en: format!(
                "If nothing is picked, or the switch fails, until {t} → the bot sends \"{CONTINUE_LABEL}\" to {name} 1 minute after the reset"
            )
        )
    } else {
        t!(
            th: format!(
                "บอทจะไม่ส่ง \"{CONTINUE_LABEL}\" เอง — เลือก backend ได้จนกว่าจะสำเร็จ (ปุ่มด้านล่างสลับโหมดนี้ได้)"
            ),
            en: format!(
                "The bot will not send \"{CONTINUE_LABEL}\" itself — pick a backend until one works (the button below switches this mode)"
            )
        )
    };
    embed(
        t!(
            th: format!("⚠️ {name} ติด session limit · resets {t}"),
            en: format!("⚠️ {name} hit its session limit · resets {t}")
        ),
        Some(t!(
            th: format!(
                "เลือก backend จากด้านล่างมาทำงานต่อ — สำเร็จแล้ว thread นี้จะใช้ backend ใหม่ไปตลอด\n{fallback}"
            ),
            en: format!(
                "Pick a backend below to continue — once it works, this thread keeps the new backend\n{fallback}"
            )
        )),
        ORANGE,
        if auto_continue {
            vec![continue_field(t!(th: "ที่จะส่ง", en: "to be sent"))]
        } else {
            Vec::new()
        },
    )
}

pub fn testing_embed(name: &str, attempts: u32) -> Embed {
    embed(
        t!(
            th: format!("⏳ กำลังทดสอบ {name}… (ครั้งที่ {})", attempts + 1),
            en: format!("⏳ Testing {name}… (attempt {})", attempts + 1)
        ),
        None,
        BLURPLE,
        Vec::new(),
    )
}

pub fn running_embed(name: &str, reset_at: f64, auto_continue: bool, now: f64) -> Embed {
    embed(
        t!(
            th: format!("⏳ ทดสอบผ่าน — รันงานเดิมบน {name}"),
            en: format!("⏳ Test passed — re-running the task on {name}")
        ),
        Some(t!(
            th: format!(
                "สำเร็จ → thread นี้เปลี่ยนไปใช้ backend นี้ตลอด\nล้มเหลว → เลือก backend ใหม่ได้ — {}",
                window_line(reset_at, auto_continue, now)
            ),
            en: format!(
                "Success → this thread keeps this backend\nFailure → pick another backend — {}",
                window_line(reset_at, auto_continue, now)
            )
        )),
        BLURPLE,
        Vec::new(),
    )
}

fn failed_embed(title: String, reset_at: f64, auto_continue: bool, now: f64) -> Embed {
    embed(
        title,
        Some(t!(
            th: format!(
                "เลือก backend ใหม่ได้ ไม่จำกัดจำนวนครั้ง\n{}",
                window_line(reset_at, auto_continue, now)
            ),
            en: format!(
                "You can pick a backend again, any number of times\n{}",
                window_line(reset_at, auto_continue, now)
            )
        )),
        RED,
        Vec::new(),
    )
}

pub fn ping_failed_embed(name: &str, attempts: u32, reset_at: f64, auto: bool, now: f64) -> Embed {
    failed_embed(
        t!(
            th: format!("❌ {name} เชื่อมต่อไม่ได้ (ครั้งที่ {attempts})"),
            en: format!("❌ Could not connect to {name} (attempt {attempts})")
        ),
        reset_at,
        auto,
        now,
    )
}

pub fn retry_failed_embed(name: &str, attempts: u32, reset_at: f64, auto: bool, now: f64) -> Embed {
    failed_embed(
        t!(
            th: format!("❌ {name} ล้มเหลว (ครั้งที่ {attempts})"),
            en: format!("❌ {name} failed (attempt {attempts})")
        ),
        reset_at,
        auto,
        now,
    )
}

pub fn bound_embed(name: &str) -> Embed {
    embed(
        t!(
            th: format!("✅ สลับไปใช้ {name} แล้ว"),
            en: format!("✅ Switched to {name}")
        ),
        Some(
            t!(
                th: "งานต่อจากนี้ทั้งหมดใน thread นี้ใช้ backend นี้ (เปลี่ยนกลับได้ด้วย `!backend`)",
                en: "All further work in this thread uses this backend (switch back with `!backend`)"
            )
            .into(),
        ),
        GREEN,
        Vec::new(),
    )
}

pub fn continue_embed(name: &str, reset_at: f64) -> Embed {
    embed(
        t!(
            th: format!("⏰ ถึงเวลา reset ({}) แล้ว", hhmm(reset_at)),
            en: format!("⏰ Reset time ({}) reached", hhmm(reset_at))
        ),
        Some(t!(
            th: format!("ส่ง \"{CONTINUE_LABEL}\" ให้ {name} แล้ว — session เดิมทำงานต่อเอง"),
            en: format!("Sent \"{CONTINUE_LABEL}\" to {name} — the original session carries on by itself")
        )),
        GREY,
        vec![continue_field(t!(th: "ที่ส่ง", en: "sent"))],
    )
}

/// Auto-continue off, past the reset: a status card; the select stays live.
pub fn past_reset_embed(name: &str, reset_at: f64) -> Embed {
    embed(
        t!(
            th: format!("⏰ ผ่านเวลา reset ({}) แล้ว", hhmm(reset_at)),
            en: format!("⏰ Reset time ({}) has passed", hhmm(reset_at))
        ),
        Some(t!(
            th: format!(
                "{name} น่าจะใช้ได้แล้ว — เลือก backend มาทำงานต่อได้ หรือพิมพ์ข้อความต่อใน thread ได้เลย\nการ์ดนี้เปิดจนกว่าจะเลือกสำเร็จ (บอทไม่ส่ง \"{CONTINUE_LABEL}\" เอง)"
            ),
            en: format!(
                "{name} should work again — pick a backend to continue, or just type in the thread\nThis card stays open until a pick succeeds (the bot does not send \"{CONTINUE_LABEL}\" itself)"
            )
        )),
        GREY,
        Vec::new(),
    )
}

pub fn cancelled_embed(reason: &str) -> Embed {
    embed(
        t!(
            th: "🚫 ยกเลิกการเลือก backend แล้ว",
            en: "🚫 Backend pick cancelled"
        )
        .into(),
        Some(reason.to_string()),
        GREY,
        Vec::new(),
    )
}

// ── state machine ──────────────────────────────────────────────────────────

/// One pending offer (per channel). Settled = removed from the map.
#[derive(Clone, Debug)]
pub struct Offer {
    pub serial: u64,
    pub reset_at: f64,
    /// Original prompt + [`partial_block`].
    pub prompt: String,
    pub limited: String,
    pub auto_continue: bool,
    pub card: Option<u64>,
    /// [`norm_path`]-normalised.
    pub repo_path: Option<String>,
    pub retry_job_id: Option<String>,
    pub retry_backend: Option<String>,
    /// Staged backend (has models) and its pick.
    pub chosen: Option<String>,
    pub pick: Pick,
    /// The thread's own pick, saved while a switch is in flight.
    pub saved_pick: Option<Pick>,
    pub attempts: u32,
    /// The Claude accounts the card offers, best first (read when the card was posted).
    pub spares: Vec<String>,
    /// The thread's pick when the limit hit: the default staged with Claude on a spare.
    pub own: Pick,
}

impl Offer {
    /// Back to the default staging (owner 2026-11-04): Claude on the best spare with the
    /// thread's own model/effort; nothing staged without a spare.
    fn stage_default(&mut self) {
        self.chosen = self.spares.first().map(|d| claude_at(d));
        self.pick = if self.chosen.is_some() {
            self.own.clone()
        } else {
            (None, None)
        };
    }
}

#[derive(Default)]
struct Inner {
    offers: HashMap<u64, Offer>,
    /// Per-thread auto-continue choice, kept across offers.
    auto_continue: HashMap<u64, bool>,
    serial: u64,
}

/// Deadline timings (the module constants by default; tests shrink them).
#[derive(Clone, Copy, Debug)]
pub struct DeadlineTimes {
    pub continue_delay_s: f64,
    pub poll_s: f64,
    pub max_wait_s: f64,
}

impl Default for DeadlineTimes {
    fn default() -> Self {
        DeadlineTimes {
            continue_delay_s: CONTINUE_DELAY_S,
            poll_s: DEADLINE_POLL_S,
            max_wait_s: DEADLINE_MAX_WAIT_S,
        }
    }
}

pub struct SessionLimit {
    deps: Arc<dyn LimitDeps>,
    /// `[saengharness] session_limit_picker` (master switch).
    enabled: bool,
    inner: Mutex<Inner>,
}

async fn sleep_s(s: f64) {
    if s > 0.0 {
        tokio::time::sleep(Duration::from_secs_f64(s)).await;
    }
}

impl SessionLimit {
    pub fn new(deps: Arc<dyn LimitDeps>, enabled: bool) -> Arc<Self> {
        Arc::new(SessionLimit {
            deps,
            enabled,
            inner: Mutex::new(Inner::default()),
        })
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn name(&self, backend: &str) -> String {
        choice_name(self.deps.as_ref(), backend)
    }

    /// A clone of the live offer, if any.
    pub fn offer_state(&self, channel_id: u64) -> Option<Offer> {
        self.lock().offers.get(&channel_id).cloned()
    }

    /// Mutate the live offer; false when there is none.
    pub fn update(&self, channel_id: u64, f: impl FnOnce(&mut Offer)) -> bool {
        self.lock().offers.get_mut(&channel_id).map(f).is_some()
    }

    /// Called after a session-limit error result was delivered. `reset_at` = the parsed reset
    /// time (`crate::quota::parse_reset_time`; `None` = unparsable, nothing to schedule). Posts the
    /// card once per thread, arms the offer and (inside a tokio runtime) its deadline timer.
    pub fn offer(
        self: &Arc<Self>,
        channel_id: u64,
        limited: &str,
        original_prompt: &str,
        reset_at: Option<f64>,
        partial_text: Option<&str>,
    ) -> bool {
        if !self.enabled {
            tracing::info!(
                channel = channel_id,
                backend = limited,
                reason = "session_limit_picker off",
                "session-limit: picker disabled"
            );
            return false;
        }
        let Some(reset_at) = reset_at else {
            tracing::warn!(
                channel = channel_id,
                backend = limited,
                reason = "reset time unparsable",
                "session-limit: offer skipped"
            );
            return false;
        };
        if self.lock().offers.contains_key(&channel_id) {
            tracing::info!(
                channel = channel_id,
                backend = limited,
                reason = "offer already live",
                "session-limit: offer skipped"
            );
            return false;
        }
        let auto = self
            .lock()
            .auto_continue
            .get(&channel_id)
            .copied()
            .unwrap_or(true);
        let embed = offer_embed(&self.name(limited), reset_at, auto, self.deps.now());
        let mut draft = self.draft(
            channel_id,
            reset_at,
            original_prompt,
            limited,
            None,
            partial_text,
        );
        draft.spares = self.deps.spares(channel_id);
        draft.own = self.deps.thread_pick(channel_id);
        draft.stage_default();
        let Some(card) = self
            .deps
            .send_card(channel_id, embed, LimitView::of(&draft))
        else {
            tracing::warn!(
                channel = channel_id,
                backend = limited,
                "session-limit: card send failed"
            );
            return false;
        };
        draft.card = Some(card);
        let serial = self.insert(channel_id, draft);
        // silent-ok: no runtime is logged in the else branch below
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            rt.spawn(
                self.clone()
                    .run_deadline(channel_id, serial, DeadlineTimes::default()),
            );
        } else {
            tracing::warn!(
                channel = channel_id,
                reason = "no tokio runtime, deadline timer not scheduled",
                "session-limit: deadline not scheduled"
            );
        }
        tracing::info!(
            channel = channel_id,
            backend = limited,
            reset = %hhmm(reset_at),
            auto_continue = auto,
            spares = draft_spares(&self.lock(), channel_id),
            "session-limit: picker shown"
        );
        true
    }

    /// Arm an offer (no card post, no timer, no spare); returns its serial.
    #[allow(clippy::too_many_arguments)]
    pub fn register(
        &self,
        channel_id: u64,
        reset_at: f64,
        original_prompt: &str,
        limited: &str,
        card: Option<u64>,
        repo_path: Option<&str>,
        partial_text: Option<&str>,
    ) -> u64 {
        let mut offer = self.draft(
            channel_id,
            reset_at,
            original_prompt,
            limited,
            repo_path,
            partial_text,
        );
        offer.card = card;
        self.insert(channel_id, offer)
    }

    /// Stores `offer` under a new serial; returns it.
    fn insert(&self, channel_id: u64, mut offer: Offer) -> u64 {
        let mut inner = self.lock();
        inner.serial += 1;
        offer.serial = inner.serial;
        offer.auto_continue = inner
            .auto_continue
            .get(&channel_id)
            .copied()
            .unwrap_or(true);
        inner.offers.insert(channel_id, offer);
        inner.serial
    }

    /// An unstored offer (serial 0, no card, no spare).
    fn draft(
        &self,
        channel_id: u64,
        reset_at: f64,
        original_prompt: &str,
        limited: &str,
        repo_path: Option<&str>,
        partial_text: Option<&str>,
    ) -> Offer {
        let repo_path = norm_path(repo_path)
            .or_else(|| norm_path(self.deps.repo_instruction(channel_id).as_deref()));
        Offer {
            serial: 0,
            reset_at,
            prompt: format!("{original_prompt}{}", partial_block(partial_text)),
            limited: limited.to_string(),
            auto_continue: true,
            card: None,
            repo_path,
            retry_job_id: None,
            retry_backend: None,
            chosen: None,
            pick: (None, None),
            saved_pick: None,
            attempts: 0,
            spares: Vec::new(),
            own: (None, None),
        }
    }

    fn edit(&self, card: Option<u64>, edit: CardEdit) {
        if let Some(card) = card {
            self.deps.edit_card(card, edit);
        }
    }

    /// Terminal state: drop the offer and strip the card's components.
    fn settle(&self, inner: &mut Inner, channel_id: u64, embed: Embed) -> Option<Offer> {
        let offer = inner.offers.remove(&channel_id)?;
        self.edit(offer.card, CardEdit::Card { embed, view: None });
        Some(offer)
    }

    fn restore_pick(&self, channel_id: u64, offer: &mut Offer) {
        if let Some(saved) = offer.saved_pick.take() {
            self.deps.apply_pick(channel_id, &saved);
        }
    }

    /// The backend select: a backend with models is staged (model select + ▶️), any other
    /// backend is picked at once. Returns the refusal text, if any.
    pub fn choose_backend(&self, channel_id: u64, chosen: &str) -> Option<String> {
        if self.deps.has_model_choices(backend_of(chosen)) {
            let mut inner = self.lock();
            if let Some(offer) = inner.offers.get_mut(&channel_id) {
                if offer.retry_job_id.is_some() {
                    tracing::info!(
                        channel = channel_id,
                        backend = chosen,
                        reason = "retry job running",
                        "session-limit: choice refused"
                    );
                    return Some(busy_text().into());
                }
                offer.chosen = Some(chosen.to_string());
                // Claude on a spare keeps the thread's model/effort: only the account differs.
                offer.pick = if spare_of(chosen).is_some() {
                    offer.own.clone()
                } else {
                    (None, None)
                };
                let view = LimitView::of(offer);
                self.edit(offer.card, CardEdit::View(view));
                tracing::info!(
                    channel = channel_id,
                    backend = chosen,
                    "session-limit: backend staged"
                );
                return None;
            }
        }
        self.pick_backend(channel_id, chosen, (None, None))
    }

    /// The model·effort select of the staged backend.
    pub fn set_limit_model(&self, channel_id: u64, value: &str) -> Option<String> {
        let mut inner = self.lock();
        let Some(offer) = inner.offers.get_mut(&channel_id) else {
            tracing::info!(
                channel = channel_id,
                reason = "no live offer",
                "session-limit: model refused"
            );
            return Some(expired_text().into());
        };
        let chosen = offer.chosen.clone().unwrap_or_default();
        let Some(pick) = self.deps.parse_choice(backend_of(&chosen), value) else {
            tracing::info!(channel = channel_id, backend = %chosen, reason = "model not of the staged backend", "session-limit: model refused");
            return Some(foreign_model_text().into());
        };
        tracing::info!(channel = channel_id, backend = %chosen, model = ?pick.0, effort = ?pick.1, "session-limit: model staged");
        offer.pick = pick;
        let view = LimitView::of(offer);
        self.edit(offer.card, CardEdit::View(view));
        None
    }

    /// The ▶️ button: switch to the staged backend with its pick.
    pub fn switch_chosen(&self, channel_id: u64) -> Option<String> {
        let staged = {
            let inner = self.lock();
            inner
                .offers
                .get(&channel_id)
                .map(|o| (o.chosen.clone(), o.pick.clone()))
        };
        match staged {
            Some((None, _)) => {
                tracing::info!(
                    channel = channel_id,
                    reason = "no backend staged",
                    "session-limit: switch refused"
                );
                Some(not_chosen_text().into())
            }
            Some((Some(chosen), pick)) => self.pick_backend(channel_id, &chosen, pick),
            None => self.pick_backend(channel_id, "", (None, None)),
        }
    }

    /// Ping `chosen` with `pick` applied, then re-run the prompt on it. Blocks for the ping (call
    /// from a blocking thread); the state lock is not held over the ping or the thread check.
    pub fn pick_backend(&self, channel_id: u64, chosen: &str, pick: Pick) -> Option<String> {
        tracing::info!(channel = channel_id, backend = chosen, model = ?pick.0, effort = ?pick.1, "session-limit: picked");
        let Some(serial) = self.lock().offers.get(&channel_id).map(|o| o.serial) else {
            tracing::info!(
                channel = channel_id,
                backend = chosen,
                reason = "no live offer",
                "session-limit: pick refused"
            );
            return Some(expired_text().into());
        };
        if self.deps.thread_gone(channel_id) {
            tracing::info!(
                channel = channel_id,
                backend = chosen,
                reason = "thread gone",
                "session-limit: pick refused"
            );
            let mut inner = self.lock();
            if inner
                .offers
                .get(&channel_id)
                .is_some_and(|o| o.serial == serial)
            {
                self.settle(
                    &mut inner,
                    channel_id,
                    cancelled_embed(thread_gone_reason()),
                );
            }
            return Some(thread_gone_text().into());
        }
        let name = self.name(chosen);
        {
            let mut inner = self.lock();
            let Some(offer) = inner
                .offers
                .get_mut(&channel_id)
                .filter(|o| o.serial == serial)
            else {
                tracing::info!(
                    channel = channel_id,
                    backend = chosen,
                    reason = "offer replaced",
                    "session-limit: pick refused"
                );
                return Some(expired_text().into());
            };
            if offer.retry_job_id.is_some() {
                tracing::info!(
                    channel = channel_id,
                    backend = chosen,
                    reason = "retry job running",
                    "session-limit: pick refused"
                );
                return Some(busy_text().into());
            }
            // The thread's model/effort files belong to the limited backend: the switch (ping
            // included) runs on the new pick, a failure puts the old one back.
            if offer.saved_pick.is_none() {
                offer.saved_pick = Some(self.deps.thread_pick(channel_id));
            }
            self.deps.apply_pick(channel_id, &pick);
            let view = LimitView::busy(offer);
            offer.stage_default();
            self.edit(
                offer.card,
                CardEdit::Card {
                    embed: testing_embed(&name, offer.attempts),
                    view: Some(view),
                },
            );
        }
        let started = std::time::Instant::now();
        // Claude on a spare (under its cap): the move is the check, no ping.
        let ping = match spare_of(chosen) {
            Some(dir) => match self.deps.move_account(channel_id, dir) {
                Some(moved) => {
                    self.deps.notice(channel_id, &failover_text(&moved));
                    String::new()
                }
                None => format!("❌ account {dir} refused the move"),
            },
            None => self.deps.ping(channel_id, chosen),
        };
        let ms = started.elapsed().as_millis() as u64;
        let mut inner = self.lock();
        // Settled (deadline, cancel) during the ping: nothing left to retry for.
        let Some(offer) = inner
            .offers
            .get_mut(&channel_id)
            .filter(|o| o.serial == serial)
        else {
            tracing::info!(
                channel = channel_id,
                backend = chosen,
                ms,
                reason = "offer settled during ping",
                "session-limit: pick dropped"
            );
            return None;
        };
        let now = self.deps.now();
        if is_error_result(&ping) {
            offer.attempts += 1;
            tracing::warn!(
                channel = channel_id,
                backend = chosen,
                ms,
                count = offer.attempts,
                len = ping.len(),
                preview = %ping.chars().take(120).collect::<String>(),
                "session-limit: ping failed"
            );
            self.restore_pick(channel_id, offer);
            let embed = ping_failed_embed(
                &name,
                offer.attempts,
                offer.reset_at,
                offer.auto_continue,
                now,
            );
            self.edit(
                offer.card,
                CardEdit::Card {
                    embed,
                    view: Some(LimitView::of(offer)),
                },
            );
            return Some(t!(
                th: format!("❌ {name} เชื่อมต่อไม่ได้ — เลือก backend อื่นได้เลย"),
                en: format!("❌ Could not connect to {name} — pick another backend")
            ));
        }
        offer.retry_backend = Some(chosen.to_string());
        let backend = backend_of(chosen);
        let rules = (!self.deps.has_global_rules(backend)).then(|| self.deps.rules_text());
        let handoff = handoff_block(
            self.deps.repo_instruction(channel_id).as_deref(),
            rules.as_deref(),
        );
        let prompt = if handoff.is_empty() {
            offer.prompt.clone()
        } else {
            format!("{}\n\n{handoff}", offer.prompt)
        };
        // Under the lock on purpose: a fast job's notify waits until its id is stored.
        let job = self.deps.start_job(&prompt, channel_id, Some(backend));
        tracing::info!(
            channel = channel_id,
            backend = chosen,
            job = %job,
            ms,
            len = prompt.len(),
            "session-limit: retry started"
        );
        offer.retry_job_id = Some(job);
        let embed = running_embed(&name, offer.reset_at, offer.auto_continue, now);
        let view = LimitView::busy(offer);
        self.edit(
            offer.card,
            CardEdit::Card {
                embed,
                view: Some(view),
            },
        );
        None
    }

    /// Called after EVERY job result; the one retry job an offer waits on decides bind /
    /// re-offer / "continue".
    pub fn notify_job_result(&self, job_id: &str, is_error: bool) {
        let mut inner = self.lock();
        let Some((&channel_id, _)) = inner
            .offers
            .iter()
            .find(|(_, o)| o.retry_job_id.as_deref() == Some(job_id))
        else {
            return;
        };
        let offer = inner.offers.get_mut(&channel_id).expect("found above");
        offer.retry_job_id = None;
        let Some(chosen) = offer.retry_backend.take() else {
            tracing::warn!(
                channel = channel_id,
                job = job_id,
                reason = "no retry backend recorded",
                "session-limit: retry result ignored"
            );
            return;
        };
        let name = self.name(&chosen);
        if !is_error {
            offer.saved_pick = None; // the new backend keeps its pick
            self.deps
                .set_thread_backend(channel_id, backend_of(&chosen));
            self.settle(&mut inner, channel_id, bound_embed(&name));
            tracing::info!(channel = channel_id, job = job_id, backend = %chosen, outcome = "bound", "session-limit: retry done");
            return;
        }
        offer.attempts += 1;
        self.restore_pick(channel_id, offer);
        let now = self.deps.now();
        if offer.auto_continue && now >= offer.reset_at + CONTINUE_DELAY_S {
            tracing::warn!(
                channel = channel_id,
                job = job_id,
                backend = %chosen,
                count = offer.attempts,
                outcome = "continue",
                reason = "reset passed",
                "session-limit: retry failed"
            );
            // Window closed: no more re-offers, "continue" instead.
            drop(inner);
            self.send_continue(channel_id);
            return;
        }
        tracing::warn!(
            channel = channel_id,
            job = job_id,
            backend = %chosen,
            count = offer.attempts,
            outcome = "re-offer",
            "session-limit: retry failed"
        );
        let embed = retry_failed_embed(
            &name,
            offer.attempts,
            offer.reset_at,
            offer.auto_continue,
            now,
        );
        self.edit(
            offer.card,
            CardEdit::Card {
                embed,
                view: Some(LimitView::of(offer)),
            },
        );
    }

    /// Settle the offer and send [`CONTINUE_TEXT`] to the limited backend (once; a dead thread
    /// settles as cancelled instead).
    pub fn send_continue(&self, channel_id: u64) {
        self.send_continue_for(channel_id, None);
    }

    fn send_continue_for(&self, channel_id: u64, serial: Option<u64>) {
        let Some(serial) = self.live_serial(channel_id, serial) else {
            return;
        };
        let gone = self.deps.thread_gone(channel_id);
        let mut inner = self.lock();
        if self
            .live_serial_in(&inner, channel_id, Some(serial))
            .is_none()
        {
            return; // a concurrent caller won during the thread check
        }
        if gone {
            tracing::info!(
                channel = channel_id,
                reason = "thread deleted, archived or locked",
                "session-limit: continue dropped"
            );
            self.settle(
                &mut inner,
                channel_id,
                cancelled_embed(thread_gone_reason()),
            );
            return;
        }
        let (reset_at, limited) = {
            let o = &inner.offers[&channel_id];
            (o.reset_at, o.limited.clone())
        };
        let name = self.name(&limited);
        self.settle(&mut inner, channel_id, continue_embed(&name, reset_at));
        self.deps.start_job(CONTINUE_TEXT, channel_id, None);
        tracing::info!(channel = channel_id, backend = %limited, "session-limit: continue sent");
    }

    /// Auto-continue off: flip the card to "past reset"; the select stays live.
    pub fn mark_past_reset(&self, channel_id: u64) {
        self.mark_past_reset_for(channel_id, None);
    }

    fn mark_past_reset_for(&self, channel_id: u64, serial: Option<u64>) {
        let Some(serial) = self.live_serial(channel_id, serial) else {
            return;
        };
        let gone = self.deps.thread_gone(channel_id);
        let mut inner = self.lock();
        if self
            .live_serial_in(&inner, channel_id, Some(serial))
            .is_none()
        {
            return;
        }
        if gone {
            tracing::info!(
                channel = channel_id,
                reason = "thread deleted, archived or locked",
                "session-limit: past-reset dropped"
            );
            self.settle(
                &mut inner,
                channel_id,
                cancelled_embed(thread_gone_reason()),
            );
            return;
        }
        let o = &inner.offers[&channel_id];
        let embed = past_reset_embed(&self.name(&o.limited), o.reset_at);
        self.edit(
            o.card,
            CardEdit::Card {
                embed,
                view: Some(LimitView::of(o)),
            },
        );
        tracing::info!(
            channel = channel_id,
            backend = %o.limited,
            reason = "auto-continue off",
            "session-limit: past reset"
        );
    }

    /// The card's toggle button: flip this thread's auto-continue and repaint. Returns the reply.
    pub fn toggle_auto_continue(&self, channel_id: u64) -> String {
        let mut inner = self.lock();
        let Some(offer) = inner.offers.get_mut(&channel_id) else {
            tracing::info!(
                channel = channel_id,
                reason = "no live offer",
                "session-limit: toggle refused"
            );
            return expired_text().into();
        };
        if offer.retry_job_id.is_some() {
            tracing::info!(
                channel = channel_id,
                reason = "retry job running",
                "session-limit: toggle refused"
            );
            return toggle_busy_text().into();
        }
        offer.auto_continue = !offer.auto_continue;
        let view = LimitView::of(offer);
        let (auto, card, reset_at, limited) = (
            offer.auto_continue,
            offer.card,
            offer.reset_at,
            offer.limited.clone(),
        );
        inner.auto_continue.insert(channel_id, auto);
        let now = self.deps.now();
        let name = self.name(&limited);
        let embed = if now >= reset_at && !auto {
            past_reset_embed(&name, reset_at)
        } else {
            offer_embed(&name, reset_at, auto, now)
        };
        self.edit(
            card,
            CardEdit::Card {
                embed,
                view: Some(view),
            },
        );
        tracing::info!(
            channel = channel_id,
            auto_continue = auto,
            "session-limit: auto-continue toggled"
        );
        (if auto {
            toggle_on_text()
        } else {
            toggle_off_text()
        })
        .into()
    }

    /// A thread (re)targeted a repo/folder: any OTHER thread's offer for the same folder is
    /// cancelled (newest thread wins).
    pub fn note_thread_repo(&self, channel_id: u64, repo_path: Option<&str>) {
        let Some(key) = norm_path(repo_path) else {
            return;
        };
        let mut inner = self.lock();
        let others: Vec<u64> = inner
            .offers
            .iter()
            .filter(|(id, o)| **id != channel_id && o.repo_path.as_deref() == Some(key.as_str()))
            .map(|(id, _)| *id)
            .collect();
        for other in others {
            tracing::info!(
                channel = other,
                by = channel_id,
                reason = "same folder opened in another thread",
                "session-limit: offer cancelled"
            );
            self.settle(&mut inner, other, cancelled_embed(same_repo_reason()));
        }
    }

    pub fn cancel(&self, channel_id: u64, reason: &str) {
        let mut inner = self.lock();
        if self
            .settle(&mut inner, channel_id, cancelled_embed(reason))
            .is_some()
        {
            tracing::info!(
                channel = channel_id,
                reason,
                "session-limit: offer cancelled"
            );
        }
    }

    fn live_serial(&self, channel_id: u64, serial: Option<u64>) -> Option<u64> {
        self.live_serial_in(&self.lock(), channel_id, serial)
    }

    fn live_serial_in(&self, inner: &Inner, channel_id: u64, serial: Option<u64>) -> Option<u64> {
        let live = inner.offers.get(&channel_id)?.serial;
        serial.is_none_or(|s| s == live).then_some(live)
    }

    /// The deadline timer of offer `serial`: sleep to the reset, wait (bounded) for this offer's
    /// own retry job, then mark past-reset (auto off) or, after the grace, send "continue".
    /// Ends silently once the offer is settled or replaced.
    pub async fn run_deadline(self: Arc<Self>, channel_id: u64, serial: u64, t: DeadlineTimes) {
        let snapshot = |sl: &Self| {
            let inner = sl.lock();
            inner
                .offers
                .get(&channel_id)
                .filter(|o| o.serial == serial)
                .map(|o| (o.reset_at, o.retry_job_id.is_some(), o.auto_continue))
        };
        let Some((reset_at, _, _)) = snapshot(&self) else {
            return;
        };
        sleep_s(reset_at - self.deps.now()).await;
        if snapshot(&self).is_none() {
            return;
        }
        tracing::info!(channel = channel_id, "session-limit: deadline reached");
        let mut waited = 0.0;
        loop {
            let Some((_, retrying, _)) = snapshot(&self) else {
                return;
            };
            if !retrying || waited >= t.max_wait_s || !self.deps.job_running(channel_id) {
                break;
            }
            if waited == 0.0 {
                tracing::info!(
                    channel = channel_id,
                    max_wait_s = t.max_wait_s,
                    "session-limit: deadline waits for retry"
                );
            }
            sleep_s(t.poll_s).await;
            waited += t.poll_s;
        }
        let Some((_, _, auto)) = snapshot(&self) else {
            return;
        };
        if !auto {
            self.blocking(move |sl| sl.mark_past_reset_for(channel_id, Some(serial)))
                .await;
            return;
        }
        sleep_s(reset_at + t.continue_delay_s - self.deps.now()).await;
        // Settled meanwhile, or the toggle turned continue off: nothing to send.
        if let Some((_, _, true)) = snapshot(&self) {
            self.blocking(move |sl| sl.send_continue_for(channel_id, Some(serial)))
                .await;
        }
    }

    async fn blocking(self: Arc<Self>, f: impl FnOnce(&Self) + Send + 'static) {
        if let Err(e) = tokio::task::spawn_blocking(move || f(&self)).await {
            tracing::warn!(error = %e, "session-limit: deadline step failed");
        }
    }
}

/// The spare count of `channel_id`'s offer, for the log.
fn draft_spares(inner: &Inner, channel_id: u64) -> usize {
    inner.offers.get(&channel_id).map_or(0, |o| o.spares.len())
}
