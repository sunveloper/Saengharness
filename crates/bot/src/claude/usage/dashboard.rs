//! Usage dashboard: one persistent Discord message, edited in place, showing the Claude
//! subscription's 5-hour and weekly limits (M3).
//! Doc: `docs/claude-accounts.md`.
//!
//! Sync core only. The caller (M3.10) owns the Discord calls: `begin_refresh` says what to
//! edit, `end_refresh` takes the edit result; `post_target` / `posted` bracket `!usagedash
//! post`. Data comes from the shared `UsageFetcher` (never a model); `snapshot` blocks, so the
//! caller runs it off the async workers. The Refresh button calls `begin_refresh(.., true)` and
//! `!usagedash post` renders `snapshot(true)`: force skips both TTL caches (here and the
//! fetcher's), never the 429 back-off. The usage button reads `current_snapshot`.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;
use twilight_model::channel::message::component::{ActionRow, Button, ButtonStyle};
use twilight_model::channel::message::embed::EmbedField;
use twilight_model::channel::message::{Component, Embed};

use super::{Clock, UsageFetcher, oauth_token, parse_iso};
use crate::cards::PREFIX;
use crate::claude::account::{Accounts, log_account};
use crate::t;

pub const REFRESH_INTERVAL_S: u64 = 300;
pub const CACHE_TTL_S: f64 = 60.0;
pub const REFRESH_COOLDOWN_S: f64 = 60.0;
pub const BAR_WIDTH: usize = 20;
pub const REFRESH_ID: &str = "saengharness:usagedash:refresh";
pub const RESET_ID: &str = "saengharness:usagedash:reset";
pub fn no_data() -> &'static str {
    t!(th: "ไม่มีข้อมูล", en: "No data")
}
pub fn not_yet() -> &'static str {
    t!(th: "ยังไม่มีข้อมูล", en: "No data yet")
}
pub const COMMAND: &str = "!usagedash";
const ORANGE: u32 = 0xE6_7E_22;
const BLURPLE: u32 = 0x58_65_F2;

/// `█` per filled cell, `░` for the rest; pct clamped to 0..100, rounded half up.
pub fn progress_bar(pct: f64, width: usize) -> String {
    let pct = pct.clamp(0.0, 100.0);
    let filled = ((pct * width as f64 / 100.0 + 0.5) as usize).min(width);
    "█".repeat(filled) + &"░".repeat(width - filled)
}

/// Token missing, or the usage API / network failed. `stale` = last known payload.
#[derive(Debug, Clone, PartialEq)]
pub struct FetchError {
    pub message: String,
    pub rate_limited: bool,
    pub plan: Option<String>,
    pub stale: Option<Box<Value>>,
    pub stale_at: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Snapshot {
    pub data: Option<Value>,
    pub plan: Option<String>,
    /// Epoch seconds of the last successful fetch.
    pub fetched_at: Option<i64>,
    /// Set when the latest attempt failed; `data` is then stale.
    pub error: Option<String>,
}

fn plan_of(dir: &str) -> Option<String> {
    Some(Accounts::plan_of(dir)).filter(|p| !p.is_empty())
}

/// Blocking: (usage payload, subscription plan) of the account `dir`. `force` skips the
/// fetcher's TTL cache (not its 429 back-off).
pub fn fetch_usage(
    fetcher: &UsageFetcher,
    dir: &str,
    force: bool,
) -> Result<(Value, Option<String>), FetchError> {
    let Some(token) = oauth_token(dir) else {
        tracing::warn!(account = %log_account(dir), reason = "no oauth token", "claude-usage: dashboard fetch skipped");
        return Err(FetchError {
            message: t!(th: "ไม่พบ Claude OAuth token", en: "Claude OAuth token not found").into(),
            rate_limited: false,
            plan: None,
            stale: None,
            stale_at: None,
        });
    };
    match fetcher.fetch_with(&token, force) {
        Ok(data) => Ok((data, plan_of(dir))),
        Err(e) => Err(FetchError {
            message: e.to_string(),
            rate_limited: e.rate_limited(),
            plan: plan_of(dir),
            stale: e.stale.map(Box::new),
            stale_at: e.stale_at,
        }),
    }
}

/// The main dashboard's usage button when no dashboard runs: one fetch, the last
/// known numbers marked stale on failure.
pub fn one_shot_snapshot(fetcher: &UsageFetcher, dir: &str) -> Snapshot {
    tracing::info!(account = %log_account(dir), "claude-usage: one-shot snapshot");
    match fetch_usage(fetcher, dir, false) {
        Ok((data, plan)) => Snapshot {
            data: Some(data),
            plan,
            fetched_at: Some(epoch_now() as i64),
            error: None,
        },
        Err(e) => {
            let stale = e.stale.map(|v| *v).filter(Value::is_object);
            Snapshot {
                plan: stale.as_ref().and(e.plan),
                fetched_at: stale.as_ref().and(e.stale_at).map(|at| at as i64),
                data: stale,
                error: Some(e.message),
            }
        }
    }
}

/// The usage button in `channel_id` (None = no thread): the account that thread
/// runs on (`thread_account`). A pin off the effective account gets a one-shot fetch of the
/// pin; otherwise the running dashboard's snapshot, else a one-shot of `effective_dir`.
pub fn current_snapshot(
    acc: &Accounts,
    fetcher: &UsageFetcher,
    dash: Option<&mut UsageDashboard>,
    channel_id: Option<u64>,
) -> Snapshot {
    let account = acc.thread_account(channel_id);
    let pinned_off = channel_id.is_some() && account != acc.effective_dir();
    let reason = match (pinned_off, dash.is_some()) {
        (true, _) => "thread pinned off the effective account",
        (false, true) => "dashboard snapshot",
        (false, false) => "no dashboard running",
    };
    tracing::info!(channel = ?channel_id, account = %log_account(&account), reason, "claude-usage: snapshot requested");
    if pinned_off {
        return one_shot_snapshot(fetcher, &account);
    }
    match dash {
        Some(dash) => dash.snapshot(false),
        None => one_shot_snapshot(fetcher, &account),
    }
}

// ── render ─────────────────────────────────────────────────────────

fn limit_field(window: Option<&Value>) -> String {
    let Some(util) = window
        .and_then(|w| w.get("utilization"))
        .and_then(Value::as_f64)
    else {
        return no_data().into();
    };
    let used = util.round_ties_even().clamp(0.0, 100.0) as i64;
    format!(
        "`{}`\nUsed {used}% · Remaining {}%",
        progress_bar(used as f64, BAR_WIDTH),
        100 - used
    )
}

fn reset_text(window: Option<&Value>) -> String {
    match window
        .and_then(|w| w.get("resets_at"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .and_then(parse_iso)
    {
        Some(at) => {
            let epoch = at.timestamp();
            format!("<t:{epoch}:f> (<t:{epoch}:R>)")
        }
        None => no_data().into(),
    }
}

fn field(name: &str, value: String) -> EmbedField {
    EmbedField {
        inline: false,
        name: name.into(),
        value,
    }
}

/// The per-model weekly cap field (`📊 <model> Weekly Limit`, same bar + Used/Remaining text as
/// the windows), read from the one [`super::limits`] resolver the job cards read; None when the
/// payload has no active scoped row.
fn scoped_field(data: Option<&Value>) -> Option<EmbedField> {
    let (model, pct) = super::limits(data?)?.scoped?;
    Some(field(
        &format!("📊 {model} Weekly Limit"),
        format!(
            "`{}`\nUsed {pct}% · Remaining {}%",
            progress_bar(pct as f64, BAR_WIDTH),
            100 - pct
        ),
    ))
}

/// The dashboard card. `account` = label of the account the numbers belong to, shown only
/// with several accounts (the caller passes `Some` when `Accounts::multi`).
pub fn render_embed(snap: &Snapshot, account: Option<&str>) -> Embed {
    let plan = snap.plan.as_deref().unwrap_or("unknown");
    let account = account.map_or_else(String::new, |a| format!("\nAccount: {a}"));
    let empty = Value::Null;
    let data = snap.data.as_ref().unwrap_or(&empty);
    let (five, week) = (data.get("five_hour"), data.get("seven_day"));
    let no_five = super::no_five_hour_limit(snap.data.as_ref());
    let (five_text, week_text) = match snap.data {
        None => (not_yet().to_string(), not_yet().to_string()),
        Some(_) if no_five => (super::no_five_hour_text().into(), limit_field(week)),
        Some(_) => (limit_field(five), limit_field(week)),
    };
    let mut updated = snap
        .fetched_at
        .filter(|at| *at != 0)
        .map_or_else(|| not_yet().to_string(), |at| format!("<t:{at}:f>"));
    if let Some(error) = &snap.error {
        updated.push_str(&format!("\n⚠️ stale — {error}"));
    }
    let mut fields = vec![
        field("5-Hour Limit", five_text),
        field("Weekly Limit", week_text),
    ];
    fields.extend(scoped_field(snap.data.as_ref()));
    fields.extend([
        field("Usage Limit Resets", {
            let five = if no_five {
                super::no_five_hour_text().into()
            } else {
                reset_text(five)
            };
            let week = reset_text(week);
            t!(
                th: format!("Credits: ไม่มีข้อมูลยืนยัน\n5-Hour: {five}\nWeekly: {week}"),
                en: format!("Credits: no confirmed data\n5-Hour: {five}\nWeekly: {week}")
            )
        }),
        field("Last Updated", updated),
    ]);
    Embed {
        author: None,
        color: Some(if snap.error.is_some() {
            ORANGE
        } else {
            BLURPLE
        }),
        description: Some(format!(
            "Provider: Claude (Anthropic)\nSubscription Plan: {plan}{account}"
        )),
        fields,
        footer: None,
        image: None,
        kind: "rich".to_owned(),
        provider: None,
        thumbnail: None,
        timestamp: None,
        title: Some("USAGE DASHBOARD".into()),
        url: None,
        video: None,
    }
}

/// Refresh button + the disabled reset button (no API for it).
pub fn components() -> Vec<Component> {
    let button = |id: &str, label: &str, style, disabled| {
        Component::Button(Button {
            id: None,
            custom_id: Some(id.into()),
            disabled,
            emoji: None,
            label: Some(label.into()),
            style,
            url: None,
            sku_id: None,
        })
    };
    debug_assert!(REFRESH_ID.starts_with(PREFIX));
    vec![Component::ActionRow(ActionRow {
        id: None,
        components: vec![
            button(REFRESH_ID, "Refresh", ButtonStyle::Primary, false),
            button(
                RESET_ID,
                t!(
                    th: "Reset Usage Limit (ไม่รองรับ)",
                    en: "Reset Usage Limit (not supported)"
                ),
                ButtonStyle::Secondary,
                true,
            ),
        ],
    })]
}

// ── state (table `usage_dashboard`, one row) ───────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DashState {
    pub channel_id: u64,
    pub message_id: u64,
    pub missing_notified: bool,
}

pub fn load_state(conn: &Connection) -> Option<DashState> {
    conn.query_row(
        "SELECT channel_id, message_id, missing_notified FROM usage_dashboard WHERE id = 1",
        [],
        |r| {
            Ok(DashState {
                channel_id: r.get::<_, i64>(0)? as u64,
                message_id: r.get::<_, i64>(1)? as u64,
                missing_notified: r.get(2)?,
            })
        },
    )
    .optional()
    .unwrap_or_else(|e| {
        tracing::warn!(error = %e, "claude-usage: dashboard state read failed");
        None
    })
}

pub fn save_state(conn: &Connection, state: &DashState) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT OR REPLACE INTO usage_dashboard (id, channel_id, message_id, missing_notified) \
         VALUES (1, ?1, ?2, ?3)",
        params![
            state.channel_id as i64,
            state.message_id as i64,
            state.missing_notified
        ],
    )
    .map(drop)
}

// ── dashboard ──────────────────────────────────────────────────────

/// Takes `force` (pass it to `fetch_usage`).
pub type DashFetch = Box<dyn FnMut(bool) -> Result<(Value, Option<String>), FetchError> + Send>;

/// Log level of a failed fetch: the first plain failure is an error, a repeat or a 429
/// (expected throttling) only a warning, so the error webhook fires once per outage.
pub fn failure_log_level(already_failing: bool, rate_limited: bool) -> tracing::Level {
    if already_failing || rate_limited {
        tracing::Level::WARN
    } else {
        tracing::Level::ERROR
    }
}

/// What the caller does next on a refresh.
#[allow(clippy::large_enum_variant)] // one per refresh cycle; boxing buys nothing
#[derive(Debug, Clone, PartialEq)]
pub enum RefreshStep {
    /// Nothing to send: `unset` | `missing` | `unchanged`.
    Done(&'static str),
    /// Edit this message with `embed` + `components()`, then call `end_refresh`.
    Edit {
        channel_id: u64,
        message_id: u64,
        embed: Embed,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditError {
    /// Discord 404: the message is gone; notify once, never re-post on its own.
    NotFound,
    /// Anything else (403 included): keep the message, retry next cycle.
    Other(String),
}

pub struct UsageDashboard {
    fetch: DashFetch,
    clock: Clock,
    snap: Snapshot,
    attempt_at: Option<f64>,
    failing: bool,
    last_sig: Option<(u64, String)>,
    last_manual: Option<f64>,
    /// Adds the `Tokens` field ([`Self::embed`]); `None` = the card has none.
    ledger: Option<Arc<crate::turn_usage::Ledger>>,
}

fn epoch_now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

/// Epoch-seconds clock (`fetched_at` is rendered as a Discord timestamp).
pub fn wall_clock() -> Clock {
    std::sync::Arc::new(epoch_now)
}

fn signature(message_id: u64, embed: &Embed) -> (u64, String) {
    (message_id, serde_json::to_string(embed).unwrap_or_else(|err| {
            tracing::warn!(message_id, error = %err, reason = "embed not serializable, empty signature", "claude-usage: dashboard signature failed");
            String::new()
        }),
    )
}

impl UsageDashboard {
    pub fn new(fetch: DashFetch, clock: Clock) -> Self {
        UsageDashboard {
            fetch,
            clock,
            snap: Snapshot::default(),
            attempt_at: None,
            failing: false,
            last_sig: None,
            last_manual: None,
            ledger: None,
        }
    }

    /// The `turn_usage` ledger the card's `Tokens` field reads.
    pub fn with_ledger(mut self, ledger: Arc<crate::turn_usage::Ledger>) -> Self {
        self.ledger = Some(ledger);
        self
    }

    /// The card: [`render_embed`] of [`Self::snapshot`] plus, with a ledger, the `Tokens`
    /// field (`usage_report::dashboard_text`) before `Last Updated`. Blocking.
    pub fn embed(&mut self, force: bool, account: Option<&str>) -> Embed {
        let mut embed = render_embed(&self.snapshot(force), account);
        if let Some(ledger) = &self.ledger {
            let now = chrono::Local::now();
            let since = now.timestamp() - crate::usage_report::DEFAULT_DAYS as i64 * 86_400;
            let text = crate::usage_report::dashboard_text(&ledger.rows(since), now);
            let at = embed.fields.len().saturating_sub(1);
            embed.fields.insert(at, field("Tokens", text));
        }
        embed
    }

    /// Latest usage; one fetch per `CACHE_TTL_S` unless `force`, a failure keeps the old data.
    /// Blocking.
    pub fn snapshot(&mut self, force: bool) -> Snapshot {
        let now = (self.clock)();
        if !force && self.attempt_at.is_some_and(|at| now - at < CACHE_TTL_S) {
            tracing::debug!("claude-usage: dashboard snapshot cached");
            return self.snap.clone();
        }
        self.attempt_at = Some(now);
        match (self.fetch)(force) {
            Ok((data, plan)) => {
                if self.failing {
                    tracing::info!(force, "claude-usage: dashboard fetch recovered");
                }
                self.failing = false;
                self.snap = Snapshot {
                    data: Some(data),
                    plan,
                    fetched_at: Some(now as i64),
                    error: None,
                };
            }
            Err(e) => {
                let reason = e.message.clone();
                match failure_log_level(self.failing, e.rate_limited) {
                    tracing::Level::ERROR => {
                        tracing::error!(reason = %reason, force, "claude-usage: dashboard fetch failed")
                    }
                    _ if self.failing => tracing::warn!(
                        reason = %reason,
                        rate_limited = e.rate_limited,
                        force,
                        "claude-usage: dashboard fetch still failing"
                    ),
                    _ => {
                        tracing::warn!(reason = %reason, force, "claude-usage: dashboard fetch rate-limited")
                    }
                }
                self.failing = true;
                match e.stale.map(|v| *v).filter(Value::is_object) {
                    // First fetch of this process failed (a 429 window right after a restart
                    // is the usual case): show the last known numbers, marked stale.
                    Some(stale) if self.snap.data.is_none() => {
                        self.snap = Snapshot {
                            data: Some(stale),
                            plan: self.snap.plan.clone().or(e.plan),
                            fetched_at: e.stale_at.map(|at| at as i64),
                            error: Some(reason),
                        };
                    }
                    _ => self.snap.error = Some(reason),
                }
            }
        }
        self.snap.clone()
    }

    /// 0 and records the click, or the whole seconds left on the cooldown.
    pub fn claim_manual_refresh(&mut self) -> u64 {
        let now = (self.clock)();
        if let Some(last) = self.last_manual
            && now - last < REFRESH_COOLDOWN_S
        {
            let wait = (REFRESH_COOLDOWN_S - (now - last)).ceil() as u64;
            tracing::info!(
                retry_in = wait,
                reason = "cooldown",
                "claude-usage: manual refresh refused"
            );
            return wait;
        }
        tracing::info!("claude-usage: manual refresh claimed");
        self.last_manual = Some(now);
        0
    }

    /// Step 1 of a refresh: the loop every `REFRESH_INTERVAL_S` (`force` false) or the Refresh
    /// button (`force` true).
    pub fn begin_refresh(
        &mut self,
        conn: &Connection,
        account: Option<&str>,
        force: bool,
    ) -> RefreshStep {
        let Some(state) = load_state(conn) else {
            tracing::debug!(
                force,
                outcome = "unset",
                "claude-usage: dashboard refresh skipped"
            );
            return RefreshStep::Done("unset");
        };
        if state.missing_notified {
            tracing::debug!(
                force,
                outcome = "missing",
                "claude-usage: dashboard refresh skipped"
            );
            return RefreshStep::Done("missing");
        }
        let embed = self.embed(force, account);
        if self.last_sig.as_ref() == Some(&signature(state.message_id, &embed)) {
            tracing::debug!(
                force,
                outcome = "unchanged",
                "claude-usage: dashboard refresh skipped"
            );
            return RefreshStep::Done("unchanged");
        }
        tracing::info!(
            channel = state.channel_id,
            message_id = state.message_id,
            account = ?account.map(log_account),
            force,
            "claude-usage: dashboard repaint"
        );
        RefreshStep::Edit {
            channel_id: state.channel_id,
            message_id: state.message_id,
            embed,
        }
    }

    /// Step 2: `edited` | `missing` (caller sends `missing_text`, then `mark_missing_notified`
    /// once that send succeeded) | `error`.
    pub fn end_refresh(
        &mut self,
        message_id: u64,
        embed: &Embed,
        result: Result<(), EditError>,
    ) -> &'static str {
        match result {
            Ok(()) => {
                self.last_sig = Some(signature(message_id, embed));
                tracing::info!(
                    message_id = message_id,
                    outcome = "edited",
                    "claude-usage: dashboard edited"
                );
                "edited"
            }
            Err(EditError::NotFound) => {
                tracing::warn!(
                    message_id = message_id,
                    outcome = "missing",
                    "claude-usage: dashboard message gone"
                );
                "missing"
            }
            Err(EditError::Other(e)) => {
                tracing::error!(message_id = message_id, error = %e, "claude-usage: dashboard edit failed");
                "error"
            }
        }
    }

    pub fn mark_missing_notified(&self, conn: &Connection) -> rusqlite::Result<()> {
        tracing::warn!(
            reason = "waiting for !usagedash post",
            "claude-usage: dashboard missing notified"
        );
        match load_state(conn) {
            Some(state) => save_state(
                conn,
                &DashState {
                    missing_notified: true,
                    ..state
                },
            ),
            None => Ok(()),
        }
    }

    /// `!usagedash post`, step 1: the saved message to check first. Found = reply
    /// `post_exists_text`; 404 = post anew; other error = `post_check_failed_text`.
    pub fn post_target(&self, conn: &Connection) -> Option<(u64, u64)> {
        load_state(conn).map(|s| (s.channel_id, s.message_id))
    }

    /// Step 2, after the caller sent `render_embed(&snapshot)` + `components()`: saves the
    /// message as THE dashboard (missing flag cleared) and returns the reply.
    pub fn posted(
        &mut self,
        conn: &Connection,
        channel_id: u64,
        message_id: u64,
        embed: &Embed,
        url: &str,
    ) -> rusqlite::Result<String> {
        save_state(
            conn,
            &DashState {
                channel_id,
                message_id,
                missing_notified: false,
            },
        )?;
        self.last_sig = Some(signature(message_id, embed));
        tracing::info!(
            channel = channel_id,
            message_id = message_id,
            "claude-usage: dashboard posted"
        );
        Ok(t!(
            th: format!("✅ โพสต์แล้ว: {url}"),
            en: format!("✅ Posted: {url}")
        ))
    }
}

pub fn post_exists_text(url: &str) -> String {
    t!(
        th: format!("มีอยู่แล้ว: {url}"),
        en: format!("Already exists: {url}")
    )
}

pub fn post_check_failed_text(error: &str) -> String {
    t!(
        th: format!("❌ ตรวจข้อความเดิมไม่ได้: {error}"),
        en: format!("❌ Could not check the existing message: {error}")
    )
}

pub fn post_failed_text(error: &str) -> String {
    t!(
        th: format!("❌ โพสต์ไม่ได้: {error}"),
        en: format!("❌ Could not post: {error}")
    )
}

/// The once-only notice when the dashboard message is gone.
pub fn missing_text(owner: Option<u64>, state: &DashState) -> String {
    let mention = owner.map_or_else(String::new, |id| format!("<@{id}> "));
    let (channel, message) = (state.channel_id, state.message_id);
    t!(
        th: format!(
            "{mention}⚠️ ข้อความ usage dashboard หายไป (channel {channel}, message {message}) — บอทจะไม่โพสต์ใหม่เอง ใช้ `{COMMAND} post`"
        ),
        en: format!(
            "{mention}⚠️ The usage dashboard message is gone (channel {channel}, message {message}) — the bot will not repost it by itself; use `{COMMAND} post`"
        )
    )
}

/// Clicks count only in the dashboard channel; unset = every channel.
pub fn click_allowed(dashboard_channel: Option<u64>, channel: u64) -> bool {
    dashboard_channel.is_none_or(|id| id == channel)
}

/// Refresh button gate: `Ok` = run a refresh (then reply `Refresh: {result}`), `Err` = reply.
pub fn refresh_click(
    owner: Option<u64>,
    user: u64,
    dash: Option<&mut UsageDashboard>,
) -> Result<(), String> {
    if owner != Some(user) {
        tracing::info!(
            user,
            reason = "not owner",
            "claude-usage: refresh click refused"
        );
        let owner = owner.map_or_else(|| "None".into(), |id| id.to_string());
        return Err(t!(
            th: format!("⛔ ฟังก์ชันนี้ต้องเป็น Owner ของบอท ({owner}) เท่านั้น"),
            en: format!("⛔ Only the bot's Owner ({owner}) can use this")
        ));
    }
    let Some(dash) = dash else {
        tracing::info!(
            reason = "dashboard not started",
            "claude-usage: refresh click refused"
        );
        return Err(t!(th: "dashboard ยังไม่เริ่ม", en: "The dashboard has not started").into());
    };
    match dash.claim_manual_refresh() {
        0 => Ok(()),
        wait => Err(t!(
            th: format!("⏳ รออีก {wait} วินาที"),
            en: format!("⏳ Wait {wait} more seconds")
        )),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// Run the post flow (`post_target` / send / `posted`).
    Post,
    Reply(String),
}

/// `!usagedash [post]`. `channel_set` = `usage_dashboard_channel_id` set and the dashboard
/// started.
pub fn parse_command(owner: Option<u64>, author: u64, content: &str, channel_set: bool) -> Command {
    if owner != Some(author) {
        tracing::info!(
            user = author,
            reason = "not owner",
            "claude-usage: usagedash refused"
        );
        return Command::Reply(
            t!(
                th: "❌ คำสั่งนี้ใช้ได้แค่เจ้าของบอท",
                en: "❌ Only the bot's owner can use this command"
            )
            .into(),
        );
    }
    let is_post = content
        .split_whitespace()
        .nth(1)
        .is_some_and(|w| w.eq_ignore_ascii_case("post"));
    if !is_post {
        tracing::info!(outcome = "help", "claude-usage: usagedash command");
        return Command::Reply(t!(
            th: format!("`{COMMAND} post` — โพสต์ข้อความ usage dashboard (เมื่อยังไม่มีหรือหายไป)"),
            en: format!("`{COMMAND} post` — post the usage dashboard message (when it is missing or gone)")
        ));
    }
    if !channel_set {
        tracing::info!(
            reason = "dashboard channel unset",
            "claude-usage: usagedash refused"
        );
        return Command::Reply(
            t!(
                th: "ตั้ง `usage_dashboard_channel_id` ใน [saengharness] ก่อน แล้ว restart บอท",
                en: "Set `usage_dashboard_channel_id` in [saengharness] first, then restart the bot"
            )
            .into(),
        );
    }
    tracing::info!(outcome = "post", "claude-usage: usagedash command");
    Command::Post
}
