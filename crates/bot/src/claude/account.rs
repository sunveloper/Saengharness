//! claude accounts: config dirs, main-guard weekly + 5h, overrides, effective account (M3). Doc: `docs/claude-accounts.md`.
//!
//! An account is a `CLAUDE_CONFIG_DIR`. Account 1 is always `<home>/.claude`; `[claude]
//! config_dirs` and dirs added from the panel follow. `effective_dir` is the ONE resolver of
//! "which account a new thread gets"; every renderer reads it, never the stored default.

use crate::t;
use common::config::keys;
use std::collections::HashMap;
use std::fs;
use std::io::{self, BufRead, BufReader, Read};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use common::config::Settings;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

/// Tables of the claude account modules: guard/default state (JSON values), per-thread pins,
/// usage cache (`usage`), the usage dashboard's message (`usage::dashboard`, one row).
pub const SCHEMA: &str = "CREATE TABLE claude_account_state (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
CREATE TABLE claude_account_pin (
    channel_id INTEGER PRIMARY KEY,
    dir TEXT NOT NULL
);
CREATE TABLE claude_usage_cache (
    token_key TEXT PRIMARY KEY,
    data TEXT NOT NULL,
    at REAL NOT NULL
);
CREATE TABLE usage_dashboard (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    channel_id INTEGER NOT NULL,
    message_id INTEGER NOT NULL,
    missing_notified INTEGER NOT NULL DEFAULT 0
);";

pub const SHARED_DIRS: [&str; 4] = ["plugins", "skills", "agents", "commands"];
pub const SHARED_FILES: [&str; 1] = ["settings.json"];
pub const LOGIN_TIMEOUT_S: u64 = 600;
const INVALID_CODE_MARK: &str = "Invalid code";

/// A real `claude` ping on a dir: `(ok, output)`.
type ProbeFn = Arc<dyn Fn(&str) -> (bool, String) + Send + Sync>;

/// `[claude]` guard settings (`CLAUDE_*` keys).
#[derive(Debug, Clone, PartialEq)]
pub struct AccountSettings {
    pub config_dirs: Vec<String>,
    /// 0 turns the guard off (the manual default is used).
    pub weekly_max_pct: i64,
    /// 0 ignores the 5h window.
    pub session_max_pct: i64,
    pub check_interval_s: i64,
    /// `prune_stale`'s age in days; 0 turns pruning off.
    pub prune_stale_days: i64,
}

impl Default for AccountSettings {
    fn default() -> Self {
        AccountSettings {
            config_dirs: Vec::new(),
            weekly_max_pct: 90,
            session_max_pct: 100,
            check_interval_s: 300,
            prune_stale_days: 0,
        }
    }
}

impl AccountSettings {
    pub fn from_settings(s: &Settings) -> Self {
        AccountSettings {
            config_dirs: s.list(keys::CLAUDE_CONFIG_DIRS),
            // `main_guard = false` (default): guard off, no rule shown, switches apply at once.
            weekly_max_pct: if s.bool(keys::CLAUDE_MAIN_GUARD) {
                s.int(keys::CLAUDE_MAIN_WEEKLY_MAX_PCT, 0, 100)
            } else {
                0
            },
            session_max_pct: s.int(keys::CLAUDE_MAIN_SESSION_MAX_PCT, 0, 100),
            check_interval_s: s.int(keys::CLAUDE_MAIN_CHECK_INTERVAL_S, 60, i64::MAX),
            prune_stale_days: s.int(keys::CLAUDE_PRUNE_STALE_DAYS, 0, i64::MAX),
        }
    }
}

pub use crate::claude::profile::{CapHit, Failover};

/// Spare-account rank: (does not fit, 7d unknown, 7d %, 5h unknown, 5h %); lowest wins.
type SpareRank = (bool, bool, f64, bool, f64);

pub type PayloadHook = Arc<dyn Fn(&str) -> Option<Value> + Send + Sync>;
pub type LoginSpawn = Arc<
    dyn Fn(&[(String, String)], Option<&Path>) -> io::Result<Box<dyn LoginChild>> + Send + Sync,
>;

/// What this module needs from its neighbours, injected so it never imports them.
#[derive(Clone)]
pub struct AccountHooks {
    /// The account's usage payload: a fresh fetch, else the last known one
    /// (`usage::payload_hook`).
    pub payload: PayloadHook,
    /// Drops a thread's Claude session id (session store, M3.9).
    pub clear_session: Arc<dyn Fn(u64) + Send + Sync>,
    /// A thread's Claude session id, if any (session store, `SESSION_ID_FILE`).
    pub session_id: Arc<dyn Fn(u64) -> Option<String> + Send + Sync>,
    /// One-line model/effort summary of an account (claude profile, M3.4).
    pub profile_summary: Arc<dyn Fn(&str) -> String + Send + Sync>,
    /// One real `claude` ping (`haiku`, `low`) on a dir: `(ok, output)`; true = the CLI refreshed
    /// the token (or the turn ran), false = it needs a new login (`usage::probe_hook`).
    pub probe: ProbeFn,
    /// Starts `claude auth login` with `(env, cwd)` (`spawn_claude_login` in `wiring`).
    pub login: LoginSpawn,
}

impl Default for AccountHooks {
    fn default() -> Self {
        AccountHooks {
            payload: Arc::new(|_| None),
            clear_session: Arc::new(|_| {}),
            session_id: Arc::new(|_| None),
            profile_summary: Arc::new(|_| String::new()),
            probe: Arc::new(|_| (true, String::new())),
            login: Arc::new(|_, _| Err(io::Error::other("login not wired"))),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum AccountError {
    #[error("unknown Claude account dir: '{0}'")]
    UnknownDir(String),
    #[error("unknown Claude account: '{0}'")]
    Unknown(String),
    #[error("account 1 (~/.claude) cannot be removed")]
    DefaultDir,
    #[error("Claude account '{0}' needs a new login")]
    NeedsLogin(String),
    #[error("this account comes from [claude] config_dirs — remove it in config.toml")]
    FromConfig,
    #[error("an account dir must be a `.claude-N` folder in home (N = digits), e.g. `~/.claude-2`")]
    NotProfile,
    #[error("delete failed: {0}")]
    Io(#[from] io::Error),
    #[error(transparent)]
    Db(#[from] rusqlite::Error),
}

/// Why `choose_default` picked its account.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    Manual,
    Override,
    MainOk,
    MainOver,
    MainOverNoSpare,
}

impl Reason {
    pub fn as_str(self) -> &'static str {
        match self {
            Reason::Manual => "manual",
            Reason::Override => "override",
            Reason::MainOk => "main_ok",
            Reason::MainOver => "main_over",
            Reason::MainOverNoSpare => "main_over_no_spare",
        }
    }

    /// The rule line's "ตอนนี้:" part.
    pub fn text(self) -> &'static str {
        match self {
            Reason::MainOk => t!(th: "ใช้ main", en: "using main"),
            Reason::Override => t!(
                th: "เลือกเอง (override — กลับมา main เมื่อ usage ของ main รีเซ็ต)",
                en: "picked by hand (override — back to main when main's usage resets)"
            ),
            Reason::MainOver => t!(
                th: "main เกินเกณฑ์ → ไป account ที่ยังมี quota มากที่สุด",
                en: "main is over the cap → the account with the most quota left"
            ),
            Reason::MainOverNoSpare => t!(
                th: "main เกินเกณฑ์ และไม่มี account อื่นที่ต่ำกว่าเกณฑ์ — ใช้ main ต่อ",
                en: "main is over the cap and no other account is under it — staying on main"
            ),
            Reason::Manual => t!(th: "เลือกเอง (guard ปิด)", en: "picked by hand (guard off)"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenStatus {
    Ok,
    Expired,
    None,
}

impl TokenStatus {
    pub fn icon(self) -> &'static str {
        match self {
            TokenStatus::Ok => "🟢",
            TokenStatus::Expired => t!(
                th: "🟠 token หมดอายุ (CLI ต่ออายุเองตอนใช้)",
                en: "🟠 token expired (the CLI renews it on use)"
            ),
            TokenStatus::None => t!(th: "⚪ ต้อง login ใหม่", en: "⚪ needs a new login"),
        }
    }
}

/// A guard override: `dir` is used for new threads until main's usage drops below the
/// figures recorded when it was set.
#[derive(Debug, Clone, PartialEq)]
pub struct Override {
    pub dir: String,
    pub main_pct_at: Option<f64>,
    pub session_pct_at: Option<f64>,
}

/// One account as every renderer shows it.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub index: usize,
    pub dir: String,
    pub label: String,
    pub is_main: bool,
    pub is_effective: bool,
    pub plan: String,
    pub weekly: Option<f64>,
    /// 5-hour window %.
    pub session: Option<f64>,
    pub status: TokenStatus,
    pub profile: String,
    /// The account at its real cap (`Accounts::cap_of`): window + reset for the row's ⛔ note
    /// (owner 2026-11-16); None under both caps.
    pub cap: Option<CapHit>,
}

/// A channel id with no Discord thread behind it: learning (`LEARNING_CHANNEL`), synthetic ids
/// (`SUB_CHANNEL_BASE`..), prompt eval (`TARGET_/JUDGE_CHANNEL_BASE`) and work rank
/// (`RANK_CHANNEL_BASE`) all sit at or above `SUB_CHANNEL_BASE`; snowflakes stay far below it.
pub fn synthetic_channel(channel_id: u64) -> bool {
    channel_id == crate::learning::LEARNING_CHANNEL || channel_id >= crate::budget::SUB_CHANNEL_BASE
}

pub struct Accounts {
    home: PathBuf,
    default_dir: String,
    pub settings: AccountSettings,
    conn: Mutex<Connection>,
    hooks: AccountHooks,
    /// dir -> (credentials file fingerprint, probe answer). A new login changes the file, so
    /// the dir is probed again; held during the ping so one dir is never pinged twice.
    probed: Mutex<HashMap<String, (u64, bool)>>,
}

/// `N` of a `.claude-N` profile folder name; `None` unless the suffix is all ASCII digits.
pub fn profile_suffix(name: &str) -> Option<u64> {
    let digits = name.strip_prefix(".claude-")?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

/// Copies the CLI session file `<from>/projects/<slug>/<id>.jsonl` to the same path under `to`,
/// so `--resume <id>` finds it there; false when it is not found or the copy fails.
fn copy_session(from: &str, to: &str, id: &str) -> bool {
    let slugs = match fs::read_dir(Path::new(from).join("projects")) {
        Ok(it) => it,
        Err(err) => {
            tracing::warn!(account = %log_account(from), error = %err, "claude-account: session copy skipped");
            return false;
        }
    };
    let name = format!("{id}.jsonl");
    for slug in slugs.flatten() {
        let src = slug.path().join(&name);
        if !src.is_file() {
            continue;
        }
        let dst_dir = Path::new(to).join("projects").join(slug.file_name());
        let copied =
            fs::create_dir_all(&dst_dir).and_then(|()| fs::copy(&src, dst_dir.join(&name)));
        return match copied {
            Ok(_) => true,
            Err(err) => {
                tracing::warn!(from = %log_account(from), to = %log_account(to), error = %err, "claude-account: session copy failed");
                false
            }
        };
    }
    tracing::warn!(account = %log_account(from), reason = "session file not found", "claude-account: session copy skipped");
    false
}

/// Log-safe account name: the config dir's folder (`.claude-2`), never the email or token.
pub fn log_account(dir: &str) -> String {
    Path::new(dir)
        .file_name()
        .map_or_else(|| dir.to_string(), |n| n.to_string_lossy().into_owned())
}

fn read_json(path: &Path) -> Option<Value> {
    // silent-ok: missing or unreadable file means unknown, callers show a fallback
    let text = fs::read_to_string(path).ok()?;
    serde_json::from_str(&text)
        .map_err(|err| tracing::warn!(path = %path.display(), error = %err, reason = "json unparsable", "claude-account: json read failed"))
        .ok()
}

/// A window whose `resets_at` is past has started a new one: its cached utilization is stale
/// and reads 0% (incident 2026-12-03: a cached 100% kept a reset account "capped").
pub(crate) fn pct_of(data: Option<&Value>, key: &str) -> Option<f64> {
    pct_of_at(data, key, chrono::Utc::now())
}

/// `pct_of` with the clock injected (renderers that take a `now`, tests).
pub(crate) fn pct_of_at(
    data: Option<&Value>,
    key: &str,
    now: chrono::DateTime<chrono::Utc>,
) -> Option<f64> {
    let window = data?.get(key)?;
    let pct = match window.get("utilization")? {
        Value::Number(n) => n.as_f64()?,
        _ => return None,
    };
    let reset = window
        .get("resets_at")
        .and_then(Value::as_str)
        .and_then(super::usage::parse_iso);
    if reset.is_some_and(|t| t <= now) {
        tracing::debug!(key, resets_at = ?reset, pct, "claude-account: stale window read as 0");
        return Some(0.0);
    }
    Some(pct)
}

/// `Accounts::cap_of` on a payload already in hand (the dashboard's cache-only read): the
/// capped window and its `resets_at` epoch. Both windows capped: the later reset frees the
/// account, and that is the window to name (owner 2026-11-16: a 7-day cap read as a 5-hour one).
pub fn cap_from_payload(dir: &str, data: Option<&Value>) -> Option<CapHit> {
    cap_from_payload_at(dir, data, chrono::Utc::now())
}

/// `cap_from_payload` with the clock injected.
pub fn cap_from_payload_at(
    dir: &str,
    data: Option<&Value>,
    now: chrono::DateTime<chrono::Utc>,
) -> Option<CapHit> {
    let capped = ["five_hour", "seven_day"]
        .into_iter()
        .filter(|w| pct_of_at(data, w, now).is_some_and(|p| p >= 100.0))
        .collect::<Vec<_>>();
    let window = *capped.first()?;
    let reset_at = capped
        .iter()
        .filter_map(|w| {
            let at = data?.get(w)?.get("resets_at")?.as_str()?;
            super::usage::parse_iso(at).map(|t| (t.timestamp() as f64, *w))
        })
        .max_by(|a, b| a.0.total_cmp(&b.0));
    Some(CapHit {
        dir: dir.to_owned(),
        window: reset_at.map_or(window, |(_, w)| w),
        reset_at: reset_at.map(|(t, _)| t),
    })
}

impl Accounts {
    pub fn new(
        home: PathBuf,
        settings: AccountSettings,
        conn: Connection,
        hooks: AccountHooks,
    ) -> Self {
        let default_dir = home.join(".claude").to_string_lossy().into_owned();
        Accounts {
            home,
            default_dir,
            settings,
            conn: Mutex::new(conn),
            hooks,
            probed: Mutex::default(),
        }
    }

    pub fn default_dir(&self) -> &str {
        &self.default_dir
    }

    // ── paths ────────────────────────────────────────────────────────

    fn expand(&self, raw: &str) -> String {
        let s = raw.trim();
        if s == "~" {
            return self.home.to_string_lossy().into_owned();
        }
        match s.strip_prefix("~/").or_else(|| s.strip_prefix("~\\")) {
            Some(rest) => self.home.join(rest).to_string_lossy().into_owned(),
            None => s.to_string(),
        }
    }

    /// The registry spelling: `~` expanded, `.`/`..` folded.
    fn spell(&self, raw: &str) -> String {
        let mut out = PathBuf::new();
        for part in Path::new(&self.expand(raw)).components() {
            match part {
                Component::CurDir => {}
                Component::ParentDir => {
                    if !out.pop() {
                        out.push("..");
                    }
                }
                other => out.push(other.as_os_str()),
            }
        }
        let text = out.to_string_lossy().into_owned();
        if text.is_empty() { ".".into() } else { text }
    }

    /// The comparison key: case-folded with backslashes on Windows.
    fn norm(&self, raw: &str) -> String {
        let spelled = self.spell(raw);
        if cfg!(windows) {
            spelled.replace('/', "\\").to_lowercase()
        } else {
            spelled
        }
    }

    fn same(&self, a: &str, b: &str) -> bool {
        self.norm(a) == self.norm(b)
    }

    /// `dir` is `<home>/.claude-N` (N all digits): the only shape an added account may take.
    fn is_profile(&self, dir: &str) -> bool {
        let spelled = PathBuf::from(self.spell(dir));
        let named = spelled
            .file_name()
            .is_some_and(|n| profile_suffix(&n.to_string_lossy()).is_some());
        named
            && spelled
                .parent()
                .is_some_and(|p| self.same(&p.to_string_lossy(), &self.home.to_string_lossy()))
    }

    // ── state table ──────────────────────────────────────────────────

    fn state(&self, key: &str) -> Option<Value> {
        let conn = self.conn.lock().unwrap();
        let raw: Option<String> = conn
            .query_row(
                "SELECT value FROM claude_account_state WHERE key = ?1",
                [key],
                |r| r.get(0),
            )
            .optional()
            .unwrap_or_else(|err| {
                tracing::warn!(key, error = %err, "claude-account: state read failed");
                None
            });
        raw.and_then(|raw| {
            serde_json::from_str(&raw)
                .map_err(|err| {
                    tracing::warn!(key, error = %err, "claude-account: state value unparsable");
                })
                .ok()
        })
    }

    fn set_state(&self, changes: &[(&str, Option<Value>)]) -> Result<(), AccountError> {
        let mut conn = self.conn.lock().unwrap();
        common::store::write(&mut conn, |tx| {
            for (key, value) in changes {
                match value {
                    Some(v) => tx.execute(
                        "INSERT INTO claude_account_state (key, value) VALUES (?1, ?2)
                         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                        params![key, v.to_string()],
                    )?,
                    None => tx.execute("DELETE FROM claude_account_state WHERE key = ?1", [key])?,
                };
            }
            Ok(())
        })?;
        Ok(())
    }

    fn stored_dirs(&self) -> Vec<String> {
        match self.state("dirs") {
            Some(Value::Array(items)) => items
                .iter()
                .filter_map(|d| d.as_str())
                .filter(|d| !d.trim().is_empty())
                .map(String::from)
                .collect(),
            _ => Vec::new(),
        }
    }

    // ── registry + labels ────────────────────────────────────────────

    /// `<home>/.claude-N` folders on disk (N all digits), sorted by N: profiles the disk holds
    /// whether or not the panel registered them.
    pub fn disk_dirs(&self) -> Vec<String> {
        let Ok(entries) = std::fs::read_dir(&self.home) else {
            return Vec::new();
        };
        let mut found: Vec<(u64, String)> = entries
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .filter_map(|e| {
                let n = profile_suffix(&e.file_name().to_string_lossy())?;
                Some((n, e.path().to_string_lossy().into_owned()))
            })
            .collect();
        found.sort();
        found.into_iter().map(|(_, dir)| dir).collect()
    }

    /// `<home>/.claude`, then `<home>/.claude-N` on disk, then `config_dirs`, then panel-added
    /// dirs; duplicates dropped.
    pub fn account_dirs(&self) -> Vec<String> {
        let mut dirs = vec![self.default_dir.clone()];
        let mut seen = vec![self.norm(&self.default_dir)];
        for raw in self
            .disk_dirs()
            .into_iter()
            .chain(self.settings.config_dirs.iter().cloned())
            .chain(self.stored_dirs())
        {
            if raw.trim().is_empty() {
                continue;
            }
            let key = self.norm(&raw);
            if seen.contains(&key) {
                continue;
            }
            seen.push(key);
            dirs.push(self.spell(&raw));
        }
        dirs
    }

    pub fn multi(&self) -> bool {
        self.account_dirs().len() > 1
    }

    /// `{email} - {folder}` (owner 2026-10-22: same-email clones stay tellable apart). Email =
    /// the dir's own profile email, else, for a clone carrying only `.credentials.json`, the
    /// email of the account dir whose OAuth token matches; just the folder without any email.
    pub fn account_label(&self, dir: &str) -> String {
        let spelled = PathBuf::from(self.spell(dir));
        let folder = spelled
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| dir.to_string());
        match self.account_email(dir) {
            Some(email) => format!("{email} - {folder}"),
            None => folder,
        }
    }

    /// The email behind `dir`: its own profile email, else (a clone carrying only
    /// `.credentials.json`) the email of the account dir whose OAuth token matches.
    pub fn account_email(&self, dir: &str) -> Option<String> {
        self.profile_email(dir).or_else(|| {
            let token = crate::claude::usage::oauth_token(dir)?;
            // ponytail: one file scan per account per label (O(n²) for `accounts()`); memoize
            // by token if profile counts grow past a few dozen.
            self.account_dirs().into_iter().find_map(|d| {
                (crate::claude::usage::oauth_token(&d).as_deref() == Some(token.as_str()))
                    .then(|| self.profile_email(&d))
                    .flatten()
            })
        })
    }

    /// The email in the dir's `.claude.json` (the default dir also checks `<home>/.claude.json`,
    /// where the CLI keeps it); None when absent.
    fn profile_email(&self, dir: &str) -> Option<String> {
        let spelled = PathBuf::from(self.spell(dir));
        let mut paths = vec![spelled.join(".claude.json")];
        if self.same(dir, &self.default_dir)
            && let Some(parent) = spelled.parent()
        {
            paths.push(parent.join(".claude.json"));
        }
        for path in paths {
            let email = read_json(&path).and_then(|data| {
                let mail = data.get("oauthAccount")?.get("emailAddress")?.as_str()?;
                Some(mail.trim().to_string())
            });
            if let Some(email) = email.filter(|e| !e.is_empty()) {
                return Some(email);
            }
        }
        None
    }

    /// `(dir, label)` in registry order.
    pub fn accounts(&self) -> Vec<(String, String)> {
        self.account_dirs()
            .into_iter()
            .map(|d| {
                let label = self.account_label(&d);
                (d, label)
            })
            .collect()
    }

    /// The registry's spelling of `dir`, None when it is not an account.
    pub fn find(&self, dir: &str) -> Option<String> {
        let key = self.norm(dir);
        self.account_dirs()
            .into_iter()
            .find(|d| self.norm(d) == key)
    }

    /// 1-based index, an email (case-insensitive, prefix ok) or a dir path.
    pub fn resolve(&self, arg: &str) -> Option<String> {
        let arg = arg.trim();
        if arg.is_empty() {
            return None;
        }
        if arg.chars().all(|c| c.is_ascii_digit()) {
            let dirs = self.account_dirs();
            // silent-ok: user text: non-numeric or overflowing digits parse to None, caller then reports account not found
            let i: usize = arg.parse().ok()?;
            return (1..=dirs.len()).contains(&i).then(|| dirs[i - 1].clone());
        }
        if let Some(found) = self.find(arg) {
            return Some(found);
        }
        let low = arg.to_lowercase();
        self.accounts().into_iter().find_map(|(d, label)| {
            let label = label.to_lowercase();
            (label == low || label.starts_with(&low)).then_some(d)
        })
    }

    /// Registers a `<home>/.claude-N` dir (idempotent); returns the registry's spelling.
    pub fn add_dir(&self, dir: &str) -> Result<String, AccountError> {
        if let Some(found) = self.find(dir) {
            tracing::info!(
                account = %log_account(&found),
                reason = "already registered",
                "claude-account: add skipped"
            );
            return Ok(found);
        }
        if !self.is_profile(dir) {
            tracing::info!(account = %log_account(dir), reason = "not <home>/.claude-N", "claude-account: add refused");
            return Err(AccountError::NotProfile);
        }
        let path = self.spell(dir);
        let mut dirs = self.stored_dirs();
        dirs.push(path.clone());
        self.set_state(&[("dirs", Some(json!(dirs)))])?;
        tracing::info!(account = %log_account(&path), count = dirs.len() + 1, "claude-account: added");
        Ok(path)
    }

    /// Deletes the folder and unregisters it; account 1 and `config_dirs` are refused. A default
    /// on it falls back to account 1.
    pub fn remove_dir(&self, dir: &str) -> Result<String, AccountError> {
        let found = self
            .find(dir)
            .ok_or_else(|| AccountError::UnknownDir(dir.to_string()))?;
        // Also refuses a folder holding `~/.claude` (home, a drive root): deleting it deletes it.
        if self.norm(&self.default_dir).starts_with(&self.norm(&found)) {
            tracing::info!(account = %log_account(&found), reason = "account 1", "claude-account: remove refused");
            return Err(AccountError::DefaultDir);
        }
        if self
            .settings
            .config_dirs
            .iter()
            .any(|c| self.same(c, &found))
        {
            tracing::info!(account = %log_account(&found), reason = "from config_dirs", "claude-account: remove refused");
            return Err(AccountError::FromConfig);
        }
        let deleted = Path::new(&found).exists();
        if deleted {
            fs::remove_dir_all(&found)?;
        }
        let dirs: Vec<String> = self
            .stored_dirs()
            .into_iter()
            .filter(|d| !self.same(d, &found))
            .collect();
        let mut changes = vec![("dirs", Some(json!(dirs)))];
        let default_reset = self.same(&self.get_default_dir(), &found);
        if default_reset {
            changes.push(("dir", Some(json!(self.default_dir))));
        }
        self.set_state(&changes)?;
        tracing::info!(account = %log_account(&found), default_reset, deleted, "claude-account: removed");
        Ok(found)
    }

    /// Removes (`remove_dir`: folder + registry) every `<home>/.claude-N` that needs a login and
    /// whose `.credentials.json` (the folder when it is missing) was last written more than
    /// `days` ago: the CLI rewrites it on every login and refresh. Main and `config_dirs` are
    /// kept; `remove_dir` refuses account 1. Returns the removed dirs; `days <= 0` = off.
    pub fn prune_stale(&self, days: i64) -> Vec<String> {
        if days <= 0 {
            return Vec::new();
        }
        let max_age = Duration::from_secs(days as u64 * 86_400);
        let mut removed = Vec::new();
        for dir in self.disk_dirs() {
            let configured = self.settings.config_dirs.iter().any(|c| self.same(c, &dir));
            if configured || self.is_main(&dir) || !self.needs_login(&dir) {
                continue;
            }
            let creds = Self::credentials_path(&dir);
            let touched = fs::metadata(&creds)
                .or_else(|_| fs::metadata(&dir))
                .and_then(|m| m.modified());
            let age = match touched {
                Ok(at) => at.elapsed().unwrap_or_default(),
                Err(err) => {
                    tracing::error!(op = "prune", account = %log_account(&dir), error = %err, next = "skip", "claude-account: prune mtime unreadable");
                    continue;
                }
            };
            if age <= max_age {
                continue;
            }
            match self.remove_dir(&dir) {
                Ok(found) => {
                    tracing::info!(account = %log_account(&found), idle_days = age.as_secs() / 86_400, max_days = days, reason = "needs login", "claude-account: pruned");
                    removed.push(found);
                }
                Err(err) => {
                    tracing::error!(op = "prune", account = %log_account(&dir), error = %err, next = "skip", "claude-account: prune failed");
                }
            }
        }
        removed
    }

    /// `<home>/.claude-2`, `-3`, ...: the first suffix with nothing on disk.
    /// One real `haiku`/`low` `claude` ping on `dir` through the injected probe hook; the second
    /// half is the CLI's output, shown when the ping fails. Blocks for up to a minute.
    pub fn probe(&self, dir: &str) -> (bool, String) {
        let (ok, output) = (self.hooks.probe)(dir);
        tracing::info!(
            account = %log_account(dir),
            outcome = if ok { "ok" } else { "failed" },
            len = output.chars().count(),
            "claude-account: probed"
        );
        (ok, output)
    }

    /// `claude auth login` for `dir` through the injected `AccountHooks::login`.
    pub fn start_login(&self, dir: &str) -> io::Result<LoginFlow> {
        LoginFlow::start(self, dir, |env, cwd| (self.hooks.login)(env, cwd))
    }

    pub fn next_new_dir(&self) -> PathBuf {
        (2..)
            .map(|n| self.home.join(format!(".claude-{n}")))
            .find(|p| !p.exists())
            .expect("unbounded range")
    }

    // ── manual default + per-thread pin ──────────────────────────────

    /// The stored manual default; account 1 when the saved one is gone.
    pub fn get_default_dir(&self) -> String {
        self.state("dir")
            .and_then(|v| v.as_str().and_then(|d| self.find(d)))
            .unwrap_or_else(|| self.default_dir.clone())
    }

    pub fn set_default_dir(&self, dir: &str) -> Result<String, AccountError> {
        let found = self
            .find(dir)
            .ok_or_else(|| AccountError::UnknownDir(dir.to_string()))?;
        self.set_state(&[("dir", Some(json!(found)))])?;
        tracing::info!(account = %log_account(&found), "claude-account: default set");
        Ok(found)
    }

    /// The thread's account: its pin while that is still an account; a pin whose dir is gone
    /// stays (never re-pinned: `run_turn` refuses the turn); unpinned: what the guard chooses
    /// now, pinned from here on. A [`synthetic_channel`] (no Discord thread) never pins: it
    /// follows the account new threads get on every call.
    pub fn thread_dir(&self, channel_id: u64) -> String {
        if let Some(found) = self.thread_pin(channel_id) {
            return found;
        }
        if let Some(lost) = self.lost_pin(channel_id) {
            return lost;
        }
        let (chosen, reason) = self.choose_default();
        if synthetic_channel(channel_id) {
            return chosen;
        }
        match self.write_pin(channel_id, &chosen) {
            Ok(()) => tracing::info!(
                channel = channel_id,
                account = %log_account(&chosen),
                reason = reason.as_str(),
                "claude-account: thread pinned"
            ),
            Err(err) => tracing::warn!(
                channel = channel_id,
                account = %log_account(&chosen),
                error = %err,
                "claude-account: thread pin failed"
            ),
        }
        chosen
    }

    /// The thread's pinned account if any; never pins.
    pub fn thread_pin(&self, channel_id: u64) -> Option<String> {
        let raw = self.pin_row(channel_id)?;
        let found = self.find(&raw);
        if found.is_none() {
            tracing::warn!(
                channel = channel_id,
                account = %log_account(&raw),
                reason = "pinned dir no longer an account",
                "claude-account: pin lost"
            );
        }
        found
    }

    /// The dir the thread is pinned to when that dir is no longer an account (removed, or its
    /// folder deleted); None for a live pin or no pin.
    pub fn lost_pin(&self, channel_id: u64) -> Option<String> {
        let raw = self.pin_row(channel_id)?;
        self.find(&raw).is_none().then_some(raw)
    }

    fn pin_row(&self, channel_id: u64) -> Option<String> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT dir FROM claude_account_pin WHERE channel_id = ?1",
            [channel_id as i64],
            |r| r.get(0),
        )
        .optional()
        .map_err(|err| {
            tracing::warn!(channel = channel_id, error = %err, "claude-account: pin read failed");
        })
        .ok()
        .flatten()
    }

    /// Pins the thread to `dir`; clears its failback home (a new thread or the owner's pick).
    fn write_pin(&self, channel_id: u64, dir: &str) -> Result<(), AccountError> {
        self.write_pin_home(channel_id, dir, None)
    }

    /// Pins the thread to `dir` with `home` = the account a failover moved it off first.
    fn write_pin_home(
        &self,
        channel_id: u64,
        dir: &str,
        home: Option<&str>,
    ) -> Result<(), AccountError> {
        let mut conn = self.conn.lock().unwrap();
        common::store::write(&mut conn, |tx| {
            tx.execute(
                "INSERT INTO claude_account_pin (channel_id, dir, home) VALUES (?1, ?2, ?3)
                 ON CONFLICT(channel_id) DO UPDATE SET dir = excluded.dir, home = excluded.home",
                params![channel_id as i64, dir, home],
            )
        })?;
        Ok(())
    }

    /// The account the thread ran on before its first failover, while that is still an account.
    pub fn failback_home(&self, channel_id: u64) -> Option<String> {
        let conn = self.conn.lock().unwrap();
        let raw: Option<String> = conn
            .query_row(
                "SELECT home FROM claude_account_pin WHERE channel_id = ?1",
                [channel_id as i64],
                |r| r.get(0),
            )
            .optional()
            .map_err(|err| {
                tracing::warn!(channel = channel_id, error = %err, "claude-account: home read failed");
            })
            .ok()
            .flatten()
            .flatten();
        drop(conn);
        self.find(&raw?)
    }

    /// Boot: drops pins no real thread owns: `main` (the bot's own channel: its runs are
    /// pre-open pings and side turns, never a thread) and every [`synthetic_channel`] (written
    /// before they stopped pinning, 2026-10-27). Returns how many rows went.
    pub fn drop_stale_pins(&self, main: Option<u64>) -> usize {
        let mut conn = self.conn.lock().unwrap();
        let main = main.map_or(-1, |c| c as i64);
        let dropped = common::store::write(&mut conn, |tx| {
            tx.execute(
                "DELETE FROM claude_account_pin
                 WHERE channel_id = ?1 OR channel_id = ?2 OR channel_id >= ?3 OR channel_id < 0",
                params![
                    main,
                    crate::learning::LEARNING_CHANNEL as i64,
                    crate::budget::SUB_CHANNEL_BASE as i64
                ],
            )
        });
        match dropped {
            Ok(n) => {
                if n > 0 {
                    tracing::info!(count = n, "claude-account: stale pins dropped");
                }
                n
            }
            Err(err) => {
                tracing::warn!(error = %err, "claude-account: stale pins not dropped");
                0
            }
        }
    }

    /// Re-pins the thread and drops its session id: the next turn starts fresh there.
    pub fn set_thread_dir(&self, channel_id: u64, dir: &str) -> Result<String, AccountError> {
        let found = self
            .find(dir)
            .ok_or_else(|| AccountError::UnknownDir(dir.to_string()))?;
        self.write_pin(channel_id, &found)?;
        (self.hooks.clear_session)(channel_id);
        tracing::info!(
            channel = channel_id,
            account = %log_account(&found),
            "claude-account: thread pin set"
        );
        Ok(found)
    }

    /// Failback (owner 2026-11-04, gate A): a thread the limit card moved returns to its home
    /// once home is under its real cap (7d and 5h < 100%). None: no pin, no home, or home still
    /// capped / needing a login.
    pub fn failback(&self, channel_id: u64) -> Option<Failover> {
        let from = self.thread_pin(channel_id)?;
        let home = self
            .failback_home(channel_id)
            .filter(|h| !self.same(h, &from))?;
        if self.over_cap(&home) || !self.usable_spare(&home) {
            return None;
        }
        self.move_thread(channel_id, from, home, None)
    }

    /// The thread's pin at its real cap (owner 2026-11-04, gate C: never moved silently; the
    /// caller posts the limit card). `reset_at` = epoch of the capped window's `resets_at`.
    pub fn cap_hit(&self, channel_id: u64) -> Option<CapHit> {
        let dir = self.thread_pin(channel_id)?;
        let hit = self.cap_of(&dir)?;
        tracing::info!(
            channel = channel_id,
            account = %log_account(&dir),
            window = hit.window,
            reset_at = ?hit.reset_at,
            "claude-account: thread at cap"
        );
        Some(hit)
    }

    /// THE cap resolver: `dir` at its real cap (a window at 100%; `over_cap` as a yes/no) with
    /// the window to name and its reset, read from the account's usage payload (the hook may
    /// fetch). Every renderer of a cap reads it: the thread refusal (`cap_hit`), `rows()` for
    /// the 👤 panel and `!account`, and the dashboard 📧 line through `cap_from_payload`.
    pub fn cap_of(&self, dir: &str) -> Option<CapHit> {
        cap_from_payload(dir, (self.hooks.payload)(dir).as_ref())
    }

    /// The accounts the limit card offers the thread: every account but its pin, under its real
    /// cap and logged in, best first (same rank as `choose_default`).
    pub fn spares(&self, channel_id: u64) -> Vec<String> {
        let pin = self.thread_account(Some(channel_id));
        self.ranked_spares(&pin)
            .into_iter()
            .map(|(d, _)| d)
            .filter(|d| !self.over_cap(d) && self.usable_spare(d))
            .collect()
    }

    /// The owner's limit-card pick: moves the pinned thread to `to` (under its cap) with its
    /// session; home stays the first account it left, for the failback. The session `.jsonl` is
    /// copied so the next turn resumes the same id there; no copy: the session id is dropped.
    /// None: no pin, a lost pin, `to` unknown / the pin / capped, or the pin write failed.
    pub fn move_to(&self, channel_id: u64, to: &str) -> Option<Failover> {
        let from = self.thread_pin(channel_id)?;
        let to = self.find(to).filter(|t| !self.same(t, &from));
        let Some(to) = to.filter(|t| !self.over_cap(t)) else {
            tracing::warn!(
                channel = channel_id,
                account = %log_account(&from),
                reason = "target unknown, the pin itself, or at its cap",
                "claude-account: thread move refused"
            );
            return None;
        };
        let home = self
            .failback_home(channel_id)
            .unwrap_or_else(|| from.clone());
        self.move_thread(channel_id, from, to, Some(&home))
    }

    /// Copies the session, re-pins `from` -> `to` with `home` (None: `to` is home, a failback).
    fn move_thread(
        &self,
        channel_id: u64,
        from: String,
        to: String,
        home: Option<&str>,
    ) -> Option<Failover> {
        let back = home.is_none();
        let resumed =
            (self.hooks.session_id)(channel_id).is_some_and(|id| copy_session(&from, &to, &id));
        if let Err(err) = self.write_pin_home(channel_id, &to, home) {
            tracing::warn!(
                channel = channel_id,
                account = %log_account(&to),
                error = %err,
                "claude-account: thread pin failed"
            );
            return None;
        }
        if !resumed {
            (self.hooks.clear_session)(channel_id);
        }
        tracing::info!(
            channel = channel_id,
            from = %log_account(&from),
            to = %log_account(&to),
            resumed,
            back,
            "claude-account: thread moved"
        );
        Some(Failover {
            from,
            to,
            resumed,
            back,
        })
    }

    // ── main account + guard ─────────────────────────────────────────

    /// `dir` is the main account (the panel's ⭐ row).
    pub fn is_main(&self, dir: &str) -> bool {
        self.same(dir, &self.get_main_dir())
    }

    pub fn get_main_dir(&self) -> String {
        self.state("main")
            .and_then(|v| v.as_str().and_then(|d| self.find(d)))
            .unwrap_or_else(|| self.default_dir.clone())
    }

    /// Sets main (index, email or dir) and clears any override.
    pub fn set_main_dir(&self, arg: &str) -> Result<String, AccountError> {
        let found = self
            .resolve(arg)
            .or_else(|| self.find(arg))
            .ok_or_else(|| AccountError::Unknown(arg.to_string()))?;
        self.set_state(&[("main", Some(json!(found))), ("override", None)])?;
        tracing::info!(account = %log_account(&found), "claude-account: main set");
        Ok(found)
    }

    pub fn get_override(&self) -> Option<Override> {
        let raw = self.state("override")?;
        let dir = self.find(raw.get("dir")?.as_str()?)?;
        Some(Override {
            dir,
            main_pct_at: raw.get("main_pct_at").and_then(Value::as_f64),
            session_pct_at: raw.get("session_pct_at").and_then(Value::as_f64),
        })
    }

    /// Uses `dir` for new threads although the rule says otherwise. Picking main clears the
    /// override unless `force_main` (main over its cap and the owner insists).
    pub fn set_override(&self, dir: &str, force_main: bool) -> Result<String, AccountError> {
        let found = self
            .find(dir)
            .ok_or_else(|| AccountError::UnknownDir(dir.to_string()))?;
        let main = self.get_main_dir();
        if self.same(&found, &main) && !force_main {
            self.set_state(&[("override", None)])?;
            tracing::info!(
                account = %log_account(&found),
                reason = "main picked",
                "claude-account: override cleared"
            );
            return Ok(found);
        }
        let (weekly, session) = self.windows(&main);
        let value = json!({"dir": found, "main_pct_at": weekly, "session_pct_at": session});
        self.set_state(&[("override", Some(value))])?;
        tracing::info!(
            account = %log_account(&found),
            force_main,
            weekly_pct = ?weekly,
            five_hour_pct = ?session,
            "claude-account: override set"
        );
        Ok(found)
    }

    pub fn clear_override(&self) -> Result<(), AccountError> {
        self.set_state(&[("override", None)])
    }

    /// `(weekly %, 5h %)` from the account's usage payload; None per missing window.
    pub fn windows(&self, dir: &str) -> (Option<f64>, Option<f64>) {
        let data = (self.hooks.payload)(dir);
        (
            pct_of(data.as_ref(), "seven_day"),
            pct_of(data.as_ref(), "five_hour"),
        )
    }

    /// The job summary's 5h / weekly use ([`super::usage::limits`]) from the account's usage
    /// payload; None without a 5h window. Blocking (the hook may fetch).
    pub fn usage_limits(&self, dir: &str) -> Option<super::usage::Limits> {
        (self.hooks.payload)(dir)
            .as_ref()
            .and_then(super::usage::limits)
    }

    pub fn weekly_pct(&self, dir: &str) -> Option<f64> {
        self.windows(dir).0
    }

    fn fits(&self, weekly: Option<f64>, session: Option<f64>) -> bool {
        under(weekly, self.settings.weekly_max_pct) && under(session, self.settings.session_max_pct)
    }

    /// `(main usable for a new thread, main's weekly %, main's 5h %)`.
    pub fn main_is_fine(&self) -> (bool, Option<f64>, Option<f64>) {
        let (weekly, session) = self.windows(&self.get_main_dir());
        (self.fits(weekly, session), weekly, session)
    }

    fn over_text(&self, weekly: Option<f64>, session: Option<f64>) -> String {
        let (wcap, scap) = (self.settings.weekly_max_pct, self.settings.session_max_pct);
        let mut bits = Vec::new();
        if let Some(w) = weekly.filter(|w| wcap > 0 && *w >= wcap as f64) {
            bits.push(t!(
                th: format!("weekly {w:.0}% (เกิน {wcap}%)"),
                en: format!("weekly {w:.0}% (over {wcap}%)")
            ));
        }
        if let Some(s) = session.filter(|s| scap > 0 && *s >= scap as f64) {
            bits.push(t!(
                th: format!("5 ชม. {s:.0}% (เกิน {scap}%)"),
                en: format!("5h {s:.0}% (over {scap}%)")
            ));
        }
        if bits.is_empty() {
            t!(th: "เกินเกณฑ์", en: "over the cap").into()
        } else {
            bits.join(" + ")
        }
    }

    /// The guard rule as every renderer states it; `None` with the guard off (nothing shown).
    pub fn guard_rule_text(&self) -> Option<String> {
        let (wcap, scap) = (self.settings.weekly_max_pct, self.settings.session_max_pct);
        if wcap <= 0 {
            return None;
        }
        let mut caps = format!("weekly < {wcap}%");
        if scap > 0 {
            caps += &t!(
                th: format!(" และ 5 ชม. < {scap}%"),
                en: format!(" and 5h < {scap}%")
            );
        }
        Some(t!(
            th: format!("main ใช้เสมอขณะ {caps}"),
            en: format!("main is always used while {caps}")
        ))
    }

    /// The dir a new thread should pin now, and why.
    pub fn choose_default(&self) -> (String, Reason) {
        if self.settings.weekly_max_pct <= 0 {
            let dir = self.get_default_dir();
            tracing::debug!(account = %log_account(&dir), reason = Reason::Manual.as_str(), "claude-account: guard decision");
            return (dir, Reason::Manual);
        }
        let main = self.get_main_dir();
        let (fine, pct, session) = self.main_is_fine();
        if let Some(ov) = self.get_override() {
            let dropped = |now: Option<f64>, at: Option<f64>| matches!((now, at), (Some(n), Some(a)) if n < a);
            if dropped(pct, ov.main_pct_at) || dropped(session, ov.session_pct_at) {
                match self.clear_override() {
                    Ok(()) => tracing::info!(
                        account = %log_account(&ov.dir),
                        reason = "main usage reset",
                        weekly_pct = ?pct,
                        five_hour_pct = ?session,
                        "claude-account: override cleared"
                    ),
                    Err(err) => tracing::warn!(
                        account = %log_account(&ov.dir),
                        error = %err,
                        "claude-account: override clear failed"
                    ),
                }
            } else {
                tracing::debug!(account = %log_account(&ov.dir), reason = Reason::Override.as_str(), "claude-account: guard decision");
                return (ov.dir, Reason::Override);
            }
        }
        if fine {
            tracing::debug!(
                account = %log_account(&main),
                reason = Reason::MainOk.as_str(),
                weekly_pct = ?pct,
                five_hour_pct = ?session,
                "claude-account: guard decision"
            );
            return (main, Reason::MainOk);
        }
        // A spare over a cap too is no better than main; a spare that needs a login (wiped, or
        // its probe failed) is skipped.
        let best = self
            .ranked_spares(&main)
            .into_iter()
            .filter(|(_, rank)| !rank.0)
            .map(|(d, _)| d)
            .find(|d| self.usable_spare(d));
        let (dir, reason) = match best {
            Some(dir) => (dir, Reason::MainOver),
            None => (main, Reason::MainOverNoSpare),
        };
        tracing::debug!(
            account = %log_account(&dir),
            reason = reason.as_str(),
            weekly_pct = ?pct,
            five_hour_pct = ?session,
            "claude-account: guard decision"
        );
        (dir, reason)
    }

    /// Every account but `exclude`, best first by `SpareRank`. Stable sort: the first minimum
    /// wins.
    fn ranked_spares(&self, exclude: &str) -> Vec<(String, SpareRank)> {
        let mut spares: Vec<(String, SpareRank)> = self
            .account_dirs()
            .into_iter()
            .filter(|d| !self.same(d, exclude))
            .map(|d| {
                let (w, s) = self.windows(&d);
                let rank = (
                    !self.fits(w, s),
                    w.is_none(),
                    w.unwrap_or(0.0),
                    s.is_none(),
                    s.unwrap_or(0.0),
                );
                (d, rank)
            })
            .collect();
        spares.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
        spares
    }

    /// The account hit a real cap: 7d or 5h at 100% (the CLI refuses turns), not the guard's
    /// thresholds.
    pub fn over_cap(&self, dir: &str) -> bool {
        let (weekly, session) = self.windows(dir);
        [weekly, session].into_iter().flatten().any(|p| p >= 100.0)
    }

    /// THE resolver: the account a new thread gets right now.
    pub fn effective_dir(&self) -> String {
        self.choose_default().0
    }

    /// The account a thread runs on: its pin (a lost one too), else `effective_dir`. Usage readers
    /// (usage button, dashboard, warmup) follow this so they show the account in use. Never pins.
    pub fn thread_account(&self, channel_id: Option<u64>) -> String {
        channel_id
            .and_then(|c| self.thread_pin(c).or_else(|| self.lost_pin(c)))
            .unwrap_or_else(|| self.effective_dir())
    }

    /// The one phrase every reply uses to say which account new threads get.
    pub fn new_thread_account_text(&self) -> String {
        let label = self.account_label(&self.effective_dir());
        t!(
            th: format!("thread ใหม่ใช้ Claude account `{label}`"),
            en: format!("new threads use Claude account `{label}`")
        )
    }

    /// A manual pick for new threads: `(applied, warning)`. Applied at once when the guard is
    /// off, when main is over its cap (a spare picked), or when main is picked and no spare
    /// fits either (the guard stays on main anyway); otherwise the confirm question returns.
    pub fn request_switch(&self, dir: &str) -> Result<(bool, Option<String>), AccountError> {
        let found = self
            .find(dir)
            .ok_or_else(|| AccountError::UnknownDir(dir.to_string()))?;
        tracing::info!(account = %log_account(&found), "claude-account: switch requested");
        if self.needs_login(&found) {
            tracing::info!(account = %log_account(&found), reason = "needs login", "claude-account: switch refused");
            return Err(AccountError::NeedsLogin(self.account_label(&found)));
        }
        let applied = |reason: &str| {
            tracing::info!(
                requested = %log_account(&found),
                account = %log_account(&self.effective_dir()),
                reason,
                "claude-account: switch applied"
            );
        };
        if self.settings.weekly_max_pct <= 0 {
            self.set_default_dir(&found)?;
            applied("guard off");
            return Ok((true, None));
        }
        let main = self.get_main_dir();
        let (fine, pct, session) = self.main_is_fine();
        if self.same(&found, &main) {
            self.clear_override()?;
            self.set_default_dir(&found)?;
            let spare_fits = || {
                self.account_dirs()
                    .iter()
                    .filter(|d| !self.same(d, &main) && !self.needs_login(d))
                    .any(|d| {
                        let (w, s) = self.windows(d);
                        self.fits(w, s)
                    })
            };
            if fine || !spare_fits() {
                applied(if fine {
                    "main picked, main fine"
                } else {
                    "main picked, no spare fits"
                });
                return Ok((true, None));
            }
            tracing::info!(
                account = %log_account(&found),
                reason = "main over cap and a spare fits",
                weekly_pct = ?pct,
                five_hour_pct = ?session,
                "claude-account: switch needs confirm"
            );
            return Ok((
                false,
                Some(t!(
                    th: format!(
                        "⚠️ main account `{}` ใช้ {} — ตามกฎ thread ใหม่จะไป account อื่นจนกว่า usage ของ main จะรีเซ็ต\nจะบังคับใช้ main ต่อเลยไหม? (เสี่ยงชน limit)",
                        self.account_label(&main),
                        self.over_text(pct, session)
                    ),
                    en: format!(
                        "⚠️ main account `{}` is at {} — by the rule new threads go to another account until main's usage resets\nForce main anyway? (risk of hitting the limit)",
                        self.account_label(&main),
                        self.over_text(pct, session)
                    )
                )),
            ));
        }
        if !fine {
            self.set_override(&found, false)?;
            applied("main over cap, override set");
            return Ok((true, None));
        }
        tracing::info!(
            account = %log_account(&found),
            reason = "main still under cap",
            weekly_pct = ?pct,
            five_hour_pct = ?session,
            "claude-account: switch needs confirm"
        );
        let (wcap, scap) = (self.settings.weekly_max_pct, self.settings.session_max_pct);
        let mut shown = match pct {
            Some(p) => format!("weekly {p:.0}% (< {wcap}%)"),
            None => t!(th: "weekly ไม่ทราบ", en: "weekly unknown").into(),
        };
        if scap > 0 {
            shown += &match session {
                Some(s) => t!(
                    th: format!(" · 5 ชม. {s:.0}% (< {scap}%)"),
                    en: format!(" · 5h {s:.0}% (< {scap}%)")
                ),
                None => t!(th: " · 5 ชม. ไม่ทราบ", en: " · 5h unknown").into(),
            };
        }
        Ok((
            false,
            Some(t!(
                th: format!(
                    "⚠️ main account `{}` ยังใช้ได้อยู่ ({shown}) — ยืนยันสลับ thread ใหม่ไป `{}` ไหม? (จะกลับมา main เองเมื่อ usage ของ main รีเซ็ต)",
                    self.account_label(&main),
                    self.account_label(&found)
                ),
                en: format!(
                    "⚠️ main account `{}` is still usable ({shown}) — switch new threads to `{}`? (back to main by itself when main's usage resets)",
                    self.account_label(&main),
                    self.account_label(&found)
                )
            )),
        ))
    }

    // ── what the rest of the bot consumes ────────────────────────────

    /// Env for the `claude` subprocess: empty for account 1.
    pub fn env_for(&self, dir: &str) -> Vec<(String, String)> {
        if self.same(dir, &self.default_dir) {
            Vec::new()
        } else {
            vec![("CLAUDE_CONFIG_DIR".into(), dir.to_string())]
        }
    }

    pub fn credentials_path(dir: &str) -> PathBuf {
        Path::new(dir).join(".credentials.json")
    }

    fn oauth(dir: &str) -> Option<Value> {
        read_json(&Self::credentials_path(dir))?
            .get("claudeAiOauth")
            .cloned()
    }

    /// `subscriptionType` (`max`, `pro`, ...); "" when unknown.
    pub fn plan_of(dir: &str) -> String {
        Self::oauth(dir)
            .and_then(|o| {
                o.get("subscriptionType")?
                    .as_str()
                    .map(|p| p.trim().to_lowercase())
            })
            // silent-ok: Option chain over .credentials.json: absent plan means unknown plan, model_allowed treats empty as not known
            .unwrap_or_default()
    }

    pub fn token_status(dir: &str) -> TokenStatus {
        let Some(oauth) = Self::oauth(dir) else {
            return TokenStatus::None;
        };
        let has_token = oauth
            .get("accessToken")
            .is_some_and(|t| t.as_str().is_some_and(|t| !t.is_empty()));
        if !has_token {
            return TokenStatus::None;
        }
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs_f64())
            .unwrap_or(0.0);
        match oauth.get("expiresAt").and_then(Value::as_f64) {
            Some(ms) if ms / 1000.0 < now => TokenStatus::Expired,
            _ => TokenStatus::Ok,
        }
    }

    fn creds_fingerprint(dir: &str) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        fs::read(Self::credentials_path(dir))
            // silent-ok: missing credentials file hashes as empty bytes; the fingerprint only detects change
            .unwrap_or_default()
            .hash(&mut h);
        h.finish()
    }

    /// THE token resolver every renderer reads: `token_status`, except an expired dir whose
    /// probe failed on these same credentials reads `None` (needs a new login).
    pub fn status(&self, dir: &str) -> TokenStatus {
        let status = Self::token_status(dir);
        if status != TokenStatus::Expired {
            return status;
        }
        let probed = self.probed.lock().unwrap_or_else(|e| e.into_inner());
        match probed.get(dir) {
            Some(&(fp, false)) if fp == Self::creds_fingerprint(dir) => TokenStatus::None,
            _ => status,
        }
    }

    /// Wiped/missing credentials, or an expired token the CLI could not refresh.
    pub fn needs_login(&self, dir: &str) -> bool {
        self.status(dir) == TokenStatus::None
    }

    /// Whether the guard may hand spare `dir` to new threads. An expired token gets one real
    /// ping (the CLI refreshes it, or wipes the file), remembered per credentials file.
    /// ponytail: the ping blocks this caller (up to 60 s) and other callers wait on the lock;
    /// only when main is over its cap and the best spare is expired. Upgrade: probe from the
    /// guard loop only and let renderers read the memo.
    fn usable_spare(&self, dir: &str) -> bool {
        match Self::token_status(dir) {
            TokenStatus::Ok => return true,
            TokenStatus::None => {
                tracing::warn!(account = %log_account(dir), reason = "no token", "claude-account: spare needs login");
                return false;
            }
            TokenStatus::Expired => {}
        }
        let mut probed = self.probed.lock().unwrap_or_else(|e| e.into_inner());
        let before = Self::creds_fingerprint(dir);
        let ok = match probed.get(dir) {
            Some(&(seen, ok)) if seen == before => ok,
            _ => {
                let ok = (self.hooks.probe)(dir).0 && Self::token_status(dir) != TokenStatus::None;
                tracing::info!(
                    account = %log_account(dir),
                    outcome = if ok { "ok" } else { "needs login" },
                    "claude-account: expired spare probed"
                );
                // ok: keyed by the refreshed file, so a later expiry probes again. Failed: keyed
                // by the file as it was, so only a new login (a changed file) reopens the dir.
                let key = if ok {
                    Self::creds_fingerprint(dir)
                } else {
                    before
                };
                probed.insert(dir.to_string(), (key, ok));
                ok
            }
        };
        if !ok {
            tracing::warn!(account = %log_account(dir), reason = "probe failed", "claude-account: spare needs login");
        }
        ok
    }

    /// One row per account for every renderer, plus the rule line (`None` = guard off).
    pub fn rows(&self) -> (Vec<Row>, Option<String>) {
        let (effective, reason) = self.choose_default();
        let main = self.get_main_dir();
        let rows = self
            .accounts()
            .into_iter()
            .enumerate()
            .map(|(i, (dir, label))| {
                let data = (self.hooks.payload)(&dir);
                Row {
                    index: i + 1,
                    is_main: self.same(&dir, &main),
                    is_effective: self.same(&dir, &effective),
                    plan: Self::plan_of(&dir),
                    weekly: pct_of(data.as_ref(), "seven_day"),
                    session: pct_of(data.as_ref(), "five_hour"),
                    status: self.status(&dir),
                    profile: (self.hooks.profile_summary)(&dir),
                    cap: cap_from_payload(&dir, data.as_ref()),
                    label,
                    dir,
                }
            })
            .collect();
        let rule = self
            .guard_rule_text()
            .map(|rule| format!("{rule} · {} {}", t!(th: "ตอนนี้:", en: "now:"), reason.text()));
        (rows, rule)
    }

    /// Text form of `rows()` (dashboard field, `!account`): ✅ = what new threads get now.
    pub fn summary(&self) -> String {
        let (rows, rule) = self.rows();
        tracing::info!(count = rows.len(), "claude-account: listed");
        for r in &rows {
            tracing::info!(
                index = r.index,
                account = %log_account(&r.dir),
                main = r.is_main,
                effective = r.is_effective,
                plan = %r.plan,
                weekly_pct = ?r.weekly,
                five_hour_pct = ?r.session,
                status = ?r.status,
                "claude-account: list row"
            );
        }
        let mut lines: Vec<String> = rows
            .iter()
            .map(|r| {
                let mut line = format!(
                    "{} {}. `{}`",
                    if r.is_effective { "✅" } else { "▫️" },
                    r.index,
                    r.label
                );
                if r.is_main {
                    line += " ⭐ main";
                }
                if !r.plan.is_empty() {
                    line += &format!(" · {}", r.plan);
                }
                if let Some(s) = r.session {
                    line += &format!(" · 5h {s:.0}%");
                }
                if let Some(w) = r.weekly {
                    line += &format!(" · weekly {w:.0}%");
                }
                line += &format!(" · {}", r.status.icon());
                if let Some(cap) = &r.cap {
                    line += &format!(" · {}", cap.note(crate::lounge::now()));
                }
                line
            })
            .collect();
        lines.extend(rule);
        lines.join("\n")
    }
}

fn under(pct: Option<f64>, cap: i64) -> bool {
    cap <= 0 || pct.is_none_or(|p| p < cap as f64)
}

// ── guard loop ──────────────────────────────────────────────────────

/// Remembers the last `choose_default` and words a change.
#[derive(Debug, Default)]
pub struct GuardWatch {
    last: Option<(String, Reason)>,
}

impl GuardWatch {
    pub fn tick(&mut self, accounts: &Accounts, current: (String, Reason)) -> Option<String> {
        let said = match &self.last {
            Some(last) if *last != current => Some(format!(
                "Claude account for new threads: {} ({})",
                accounts.account_label(&current.0),
                current.1.as_str()
            )),
            _ => None,
        };
        self.last = Some(current);
        said
    }
}

/// `prune_stale(prune_stale_days)` at boot, then every 24 h; returns at once when it is 0.
pub async fn run_prune_loop(accounts: Arc<Accounts>) {
    let days = accounts.settings.prune_stale_days;
    if days <= 0 {
        tracing::info!(
            reason = "prune_stale_days = 0",
            "claude-account: prune loop off"
        );
        return;
    }
    tracing::info!(days, "claude-account: prune loop started");
    loop {
        let acc = accounts.clone();
        match tokio::task::spawn_blocking(move || acc.prune_stale(days)).await {
            Ok(removed) => tracing::info!(removed = removed.len(), "claude-account: prune tick"),
            Err(err) => {
                tracing::error!(op = "prune", error = %err, next = "retry in 24h", "claude-account: prune tick failed")
            }
        }
        tokio::time::sleep(Duration::from_secs(86_400)).await;
    }
}

/// Every `check_interval_s`: re-evaluate the guard; when the chosen account or reason changes,
/// log the line and call `repaint` (dashboard shows the new ✅ row). Posts no channel message.
/// Pinned threads never move. Returns at once with the guard off or one account.
pub async fn run_guard_loop<F, Fut>(accounts: Arc<Accounts>, repaint: F)
where
    F: Fn() -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    if accounts.settings.weekly_max_pct <= 0 || !accounts.multi() {
        let reason = if accounts.settings.weekly_max_pct <= 0 {
            "guard disabled"
        } else {
            "single account"
        };
        tracing::info!(reason, "claude-account: guard loop off");
        return;
    }
    let interval = Duration::from_secs(accounts.settings.check_interval_s.max(1) as u64);
    tracing::info!(
        interval_s = interval.as_secs(),
        "claude-account: guard loop started"
    );
    let mut watch = GuardWatch::default();
    loop {
        let acc = accounts.clone();
        match tokio::task::spawn_blocking(move || acc.choose_default()).await {
            Ok(current) => {
                let (dir, reason) = (log_account(&current.0), current.1);
                if watch.tick(&accounts, current).is_some() {
                    tracing::info!(
                        account = %dir,
                        reason = reason.as_str(),
                        "claude-account: guard changed"
                    );
                    repaint().await;
                }
            }
            Err(err) => tracing::warn!(error = %err, "claude-account: guard tick failed"),
        }
        tokio::time::sleep(interval).await;
    }
}

// ── preparing a new config dir ───────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SetupKind {
    Mkdir,
    Link,
    Copy,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetupStep {
    pub kind: SetupKind,
    pub src: PathBuf,
    pub dst: PathBuf,
}

/// Only what `target` misses: link shared dirs, copy shared files. Credentials,
/// `.claude.json` and `projects/` are never touched.
pub fn plan_setup(source: &Path, target: &Path) -> Vec<SetupStep> {
    let mut plan = Vec::new();
    if !target.is_dir() {
        plan.push(SetupStep {
            kind: SetupKind::Mkdir,
            src: PathBuf::new(),
            dst: target.to_path_buf(),
        });
    }
    for name in SHARED_DIRS {
        let (src, dst) = (source.join(name), target.join(name));
        if src.is_dir() && fs::symlink_metadata(&dst).is_err() {
            plan.push(SetupStep {
                kind: SetupKind::Link,
                src,
                dst,
            });
        }
    }
    for name in SHARED_FILES {
        let (src, dst) = (source.join(name), target.join(name));
        if src.is_file() && !dst.exists() {
            plan.push(SetupStep {
                kind: SetupKind::Copy,
                src,
                dst,
            });
        }
    }
    plan
}

pub fn apply_setup(plan: &[SetupStep]) -> io::Result<()> {
    for step in plan {
        match step.kind {
            SetupKind::Mkdir => fs::create_dir_all(&step.dst)?,
            SetupKind::Link => link_dir(&step.src, &step.dst)?,
            SetupKind::Copy => {
                fs::copy(&step.src, &step.dst)?;
            }
        }
    }
    Ok(())
}

/// The shell line that logs `dir` in by hand (PowerShell on Windows, POSIX elsewhere).
pub fn login_command(dir: &Path) -> String {
    if cfg!(windows) {
        format!(
            "$env:CLAUDE_CONFIG_DIR = \"{}\"; claude    # then type /login",
            dir.display()
        )
    } else {
        format!(
            "CLAUDE_CONFIG_DIR=\"{}\" claude    # then type /login",
            dir.display()
        )
    }
}

/// `saengharness claude-account prepare` (docs/dev-scripts.md#saengharness-claude-account-prepare):
/// plan (and unless `dry_run` apply) `target` from `source`; the lines to print, or a one-line
/// error.
pub fn prepare(source: &Path, target: &Path, dry_run: bool) -> Result<Vec<String>, String> {
    if !source.is_dir() {
        return Err(format!("source dir not found: {}", source.display()));
    }
    let plan = plan_setup(source, target);
    let mut lines: Vec<String> = plan
        .iter()
        .map(|step| {
            let kind = match step.kind {
                SetupKind::Mkdir => "mkdir",
                SetupKind::Link => "link ",
                SetupKind::Copy => "copy ",
            };
            match step.kind {
                SetupKind::Mkdir => format!("{kind} {}", step.dst.display()),
                _ => format!("{kind} {}  <- {}", step.dst.display(), step.src.display()),
            }
        })
        .collect();
    if plan.is_empty() {
        lines.push("nothing to do (already set up)".into());
    }
    if !dry_run {
        apply_setup(&plan).map_err(|e| e.to_string())?;
    }
    lines.push("login once, then add the dir to [claude] config_dirs in config.toml:".into());
    lines.push(format!("  {}", login_command(target)));
    Ok(lines)
}

/// `dst` -> `src`: a junction on Windows (no admin rights), a symlink elsewhere.
#[cfg(windows)]
pub(crate) fn link_dir(src: &Path, dst: &Path) -> io::Result<()> {
    use common::process::{ConsoleMode, Program, ProgramInputs, SpawnSpec, std_command};
    // ponytail: a junction through `cmd /c mklink /J` (no admin rights needed); a direct
    // FSCTL_SET_REPARSE_POINT call would drop the cmd spawn.
    let program = Program::RepoTestCommand(format!(
        "mklink /J \"{}\" \"{}\"",
        dst.display(),
        src.display()
    ));
    let spec = SpawnSpec {
        program: &program,
        inputs: &ProgramInputs::default(),
        args: Vec::new(),
        cwd: None,
        console: ConsoleMode::NoWindow,
        show_tool_consoles: false,
    };
    let out = std_command(&spec)
        .map_err(|e| io::Error::other(e.to_string()))?
        .output()?;
    if out.status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "mklink /J failed: {}",
            String::from_utf8_lossy(&out.stdout).trim()
        )))
    }
}

#[cfg(not(windows))]
pub(crate) fn link_dir(src: &Path, dst: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(src, dst)
}

// ── headless login: `claude auth login` prints a URL, then reads the code ──

/// The first `https://...oauth...` URL in `text`, trailing `.,)` trimmed.
pub fn login_url_from(text: &str) -> Option<String> {
    text.split_whitespace()
        .find(|w| w.starts_with("https://") && w["https://".len()..].contains("oauth"))
        .map(|w| w.trim_end_matches(['.', ',', ')']).to_string())
}

/// The `claude auth login` process as `LoginFlow` drives it (fake in tests).
pub trait LoginChild: Send {
    fn pid(&self) -> u32;
    /// Every output stream (stdout, stderr); each is read on its own thread.
    fn take_output(&mut self) -> Vec<Box<dyn Read + Send>>;
    fn write_stdin(&mut self, data: &str) -> io::Result<()>;
    fn try_wait(&mut self) -> io::Result<Option<i32>>;
    /// Kills the process tree.
    fn kill(&mut self);
}

#[derive(Default)]
struct LoginShared {
    output: String,
    url: Option<String>,
    open_streams: usize,
}

/// One `CLAUDE_CONFIG_DIR=<dir> claude auth login`: `wait_url` until the login URL shows,
/// `submit_code` writes the pasted code and waits; success = exit 0 and a token on disk.
/// Probe 2026-10-18 (CLI 2.1.302): prints `visit: https://...oauth...`, then
/// `Paste code here if prompted >`; a wrong code prints `Invalid code` and prompts again.
pub struct LoginFlow {
    pub config_dir: String,
    pub env: Vec<(String, String)>,
    pub finished: bool,
    pub ok: Option<bool>,
    pub invalid_codes: u32,
    child: Box<dyn LoginChild>,
    shared: Arc<(Mutex<LoginShared>, Condvar)>,
}

impl LoginFlow {
    /// `spawn(env, cwd)` starts the process (`spawn_claude_login` for the real CLI).
    pub fn start<S>(accounts: &Accounts, dir: &str, spawn: S) -> io::Result<LoginFlow>
    where
        S: FnOnce(&[(String, String)], Option<&Path>) -> io::Result<Box<dyn LoginChild>>,
    {
        let env = accounts.env_for(dir);
        let cwd = Path::new(dir);
        tracing::info!(account = %log_account(dir), "claude-account: login started");
        let mut child = spawn(&env, cwd.is_dir().then_some(cwd)).inspect_err(|err| {
            tracing::warn!(account = %log_account(dir), error = %err, "claude-account: login spawn failed");
        })?;
        let shared = Arc::new((Mutex::new(LoginShared::default()), Condvar::new()));
        let streams = child.take_output();
        shared.0.lock().unwrap().open_streams = streams.len();
        for stream in streams {
            let shared = shared.clone();
            std::thread::spawn(move || {
                let mut reader = BufReader::new(stream);
                let mut line = Vec::new();
                while reader.read_until(b'\n', &mut line).is_ok_and(|n| n > 0) {
                    let text = String::from_utf8_lossy(&line).into_owned();
                    let mut st = shared.0.lock().unwrap();
                    st.output += &text;
                    if st.url.is_none() {
                        st.url = login_url_from(&text);
                    }
                    shared.1.notify_all();
                    line.clear();
                }
                shared.0.lock().unwrap().open_streams -= 1;
                shared.1.notify_all();
            });
        }
        Ok(LoginFlow {
            config_dir: dir.to_string(),
            env,
            finished: false,
            ok: None,
            invalid_codes: 0,
            child,
            shared,
        })
    }

    /// The login URL once printed; None on timeout or when the output closed without one.
    pub fn wait_url(&self, timeout: Duration) -> Option<String> {
        let (lock, cv) = &*self.shared;
        let st = lock.lock().unwrap();
        let (st, _) = cv
            .wait_timeout_while(st, timeout, |st| st.url.is_none() && st.open_streams > 0)
            .unwrap();
        let account = log_account(&self.config_dir);
        match &st.url {
            Some(_) => tracing::info!(account = %account, "claude-account: login url shown"),
            None => tracing::warn!(
                account = %account,
                reason = if st.open_streams > 0 { "timeout" } else { "output closed" },
                len = st.output.len(),
                "claude-account: login url missing"
            ),
        }
        st.url.clone()
    }

    pub fn output(&self) -> String {
        self.shared.0.lock().unwrap().output.clone()
    }

    /// Writes the code and waits for exit; true when the account now has a token. A wrong
    /// code returns false at once and keeps the process for another paste.
    pub fn submit_code(&mut self, code: &str, timeout: Duration) -> bool {
        let mark = self.shared.0.lock().unwrap().output.len();
        let account = log_account(&self.config_dir);
        tracing::info!(account = %account, "claude-account: login code submitted");
        if let Err(err) = self.child.write_stdin(&format!("{}\n", code.trim())) {
            tracing::warn!(account = %account, error = %err, "claude-account: login code send failed");
        }
        let deadline = Instant::now() + timeout;
        let mut rc = None;
        loop {
            match self.child.try_wait() {
                Ok(Some(code)) => {
                    rc = Some(code);
                    break;
                }
                Ok(None) => {}
                Err(err) => {
                    tracing::warn!(account = %account, error = %err, "claude-account: login wait failed");
                    break;
                }
            }
            let invalid = self.shared.0.lock().unwrap().output[mark..].contains(INVALID_CODE_MARK);
            if invalid {
                self.invalid_codes += 1;
                tracing::info!(
                    account = %account,
                    count = self.invalid_codes,
                    "claude-account: login code invalid"
                );
                return false;
            }
            if Instant::now() >= deadline {
                tracing::warn!(
                    account = %account,
                    ms = timeout.as_millis() as u64,
                    "claude-account: login timed out"
                );
                self.cancel();
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        self.finished = true;
        let ok = rc == Some(0) && Accounts::token_status(&self.config_dir) != TokenStatus::None;
        self.ok = Some(ok);
        if !ok {
            let out = self.output();
            let preview: String = out
                .chars()
                .rev()
                .take(120)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
            tracing::warn!(
                account = %account,
                exit = ?rc,
                len = out.len(),
                preview = %preview,
                "claude-account: login failed"
            );
        } else {
            tracing::info!(account = %account, "claude-account: login ok");
        }
        ok
    }

    pub fn cancel(&mut self) {
        self.finished = true;
        let running = matches!(self.child.try_wait(), Ok(None));
        tracing::info!(account = %log_account(&self.config_dir), running, "claude-account: login cancelled");
        if running {
            self.child.kill();
        }
    }
}

/// The real `claude auth login` child.
pub struct ClaudeLoginChild {
    child: std::process::Child,
    stdin: Option<std::process::ChildStdin>,
    _job: SendJob,
}

/// The job handle travels with the child to the login thread.
struct SendJob(#[allow(dead_code)] common::process::JobObject);
// SAFETY: a Windows job HANDLE is a process-wide kernel handle, valid on any thread; the
// wrapper only keeps it open (closed on drop, which kills the tree) and never shares it.
unsafe impl Send for SendJob {}

impl LoginChild for ClaudeLoginChild {
    fn pid(&self) -> u32 {
        self.child.id()
    }
    fn take_output(&mut self) -> Vec<Box<dyn Read + Send>> {
        let mut out: Vec<Box<dyn Read + Send>> = Vec::new();
        if let Some(s) = self.child.stdout.take() {
            out.push(Box::new(s));
        }
        if let Some(s) = self.child.stderr.take() {
            out.push(Box::new(s));
        }
        out
    }
    fn write_stdin(&mut self, data: &str) -> io::Result<()> {
        use std::io::Write;
        let stdin = self
            .stdin
            .as_mut()
            .ok_or_else(|| io::Error::other("stdin closed"))?;
        stdin.write_all(data.as_bytes())?;
        stdin.flush()
    }
    fn try_wait(&mut self) -> io::Result<Option<i32>> {
        Ok(self.child.try_wait()?.map(|s| s.code().unwrap_or(-1)))
    }
    fn kill(&mut self) {
        if !common::process::kill_process_tree(self.child.id()) {
            tracing::warn!(
                reason = "tree kill failed",
                "claude-account: login kill fallback"
            );
            if let Err(err) = self.child.kill() {
                tracing::warn!(error = %err, "claude-account: login kill failed");
            }
        }
    }
}

/// Spawns the real CLI for `LoginFlow::start`.
pub fn spawn_claude_login(
    inputs: &common::process::ProgramInputs,
    env: &[(String, String)],
    cwd: Option<&Path>,
) -> io::Result<Box<dyn LoginChild>> {
    use common::process::{ConsoleMode, JobObject, Program, SpawnSpec, std_command};
    use std::process::Stdio;
    let spec = SpawnSpec {
        program: &Program::Claude,
        inputs,
        args: vec!["auth".into(), "login".into()],
        cwd: cwd.map(Path::to_path_buf),
        console: ConsoleMode::NoWindow,
        show_tool_consoles: false,
    };
    let mut cmd = std_command(&spec).map_err(|e| io::Error::other(e.to_string()))?;
    cmd.envs(env.iter().map(|(k, v)| (k, v)))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn()?;
    let job = JobObject::new();
    job.assign(child.id());
    let stdin = child.stdin.take();
    Ok(Box::new(ClaudeLoginChild {
        child,
        stdin,
        _job: SendJob(job),
    }))
}

/// The resolver the profile and model pickers read (`profile::AccountSource`).
impl crate::claude::profile::AccountSource for Accounts {
    fn effective_dir(&self) -> String {
        Accounts::effective_dir(self)
    }
    fn default_dir(&self) -> String {
        Accounts::default_dir(self).to_string()
    }
    fn plan_of(&self, dir: &str) -> String {
        Accounts::plan_of(dir)
    }
    fn thread_dir(&self, channel_id: u64) -> String {
        Accounts::thread_dir(self, channel_id)
    }
    fn thread_pin(&self, channel_id: u64) -> Option<String> {
        Accounts::thread_pin(self, channel_id)
    }
    fn lost_pin(&self, channel_id: u64) -> Option<String> {
        Accounts::lost_pin(self, channel_id)
    }
    fn thread_account(&self, channel_id: u64) -> String {
        Accounts::thread_account(self, Some(channel_id))
    }
    fn failback(&self, channel_id: u64) -> Option<Failover> {
        Accounts::failback(self, channel_id)
    }
    fn cap_hit(&self, channel_id: u64) -> Option<CapHit> {
        Accounts::cap_hit(self, channel_id)
    }
    fn spares(&self, channel_id: u64) -> Vec<String> {
        Accounts::spares(self, channel_id)
    }
    fn move_to(&self, channel_id: u64, to: &str) -> Option<Failover> {
        Accounts::move_to(self, channel_id, to)
    }
    fn account_label(&self, dir: &str) -> String {
        Accounts::account_label(self, dir)
    }
}
