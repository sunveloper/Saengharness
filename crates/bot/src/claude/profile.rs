//! claude model/effort profile per account (M3). The dashboard
//! pick, stored per Claude config dir in `sessions/_claude_profile.json`; `CLAUDE_MODEL` /
//! `CLAUDE_EFFORT` stay the boot default. Plan gate: a model naming a `plan` runs only on an
//! account whose known plan matches. Account facts come from [`AccountSource`] (M3.5 implements).

use common::config::keys;
use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use common::config::Settings;
use serde_json::{Map, Value, json};

use crate::t;

/// One selectable model (`CLAUDE_MODEL_CHOICES` entry).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModelSpec {
    pub key: &'static str,
    /// Full Anthropic API id (`claude-sonnet-5-5`); cc-api `GET /v1/models` lists these.
    pub api_id: &'static str,
    pub label: &'static str,
    pub emoji: &'static str,
    /// Fixed text of a table that is not translated (the agy table); empty = the built-in claude
    /// row, whose text follows the display language ([`model_description`]).
    pub description: &'static str,
    pub efforts: &'static [&'static str],
    /// `subscriptionType` the account must have; `None` = any plan.
    pub plan: Option<&'static str>,
}

/// Widest effort ladder: every listed model takes it, an unlisted model gets it.
pub const CLAUDE_EFFORTS: &[&str] = &["low", "medium", "high", "xhigh", "max"];

/// Dashboard dropdown order.
pub const CLAUDE_MODEL_CHOICES: [ModelSpec; 4] = [
    ModelSpec {
        key: "fable",
        api_id: "claude-fable-5-1",
        label: "Fable 5.2",
        emoji: "✨",
        description: "",
        efforts: CLAUDE_EFFORTS,
        plan: Some("max"),
    },
    ModelSpec {
        key: "opus",
        api_id: "claude-opus-5-5",
        label: "Opus 5.5",
        emoji: "🧠",
        description: "",
        efforts: CLAUDE_EFFORTS,
        plan: None,
    },
    ModelSpec {
        key: "sonnet",
        api_id: "claude-sonnet-5-5",
        label: "Sonnet 5.5",
        emoji: "🟣",
        description: "",
        efforts: CLAUDE_EFFORTS,
        plan: None,
    },
    ModelSpec {
        key: "haiku",
        api_id: "claude-haiku-5-5",
        label: "Haiku 5.5",
        emoji: "🍃",
        description: "",
        efforts: CLAUDE_EFFORTS,
        plan: None,
    },
];

/// Ids older saved state may hold, mapped to the current id.
pub const LEGACY_CLAUDE_MODELS: [(&str, &str); 1] = [("opus[1m]", "opus")];
pub const DEFAULT_CLAUDE_MODEL: &str = "opus";
pub const DEFAULT_CLAUDE_EFFORT: &str = "medium";
/// (effort, emoji); the description is language-dependent ([`effort_label`]).
pub const EFFORT_LABELS: [(&str, &str); 6] = [
    ("low", "🟢"),
    ("medium", "🟡"),
    ("high", "🟠"),
    ("xhigh", "🔴"),
    ("max", "🟣"),
    // ChatGPT (Subscription) only (owner 2026-11-19); no Claude model offers it.
    ("ultra", "⚫"),
];
/// File name under the sessions dir.
pub const PROFILE_FILE: &str = "_claude_profile.json";

/// The Claude account facts the profile needs. M3.5 implements it.
/// A thread moved off a capped account (`Accounts::failover`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failover {
    pub from: String,
    pub to: String,
    /// The session file was copied: the next turn `--resume`s the same id on `to`.
    pub resumed: bool,
    /// A failback: `to` is the account the thread ran on before its first failover.
    pub back: bool,
}

pub trait AccountSource: Send + Sync {
    /// Config dir new threads get now (`effective_dir`: manual default, or the guard's spare).
    fn effective_dir(&self) -> String;
    /// `~/.claude` (`DEFAULT_DIR`): owner of a legacy single-profile file.
    fn default_dir(&self) -> String;
    /// Lowercased `subscriptionType` of the dir's `.credentials.json`; `""` = unknown.
    fn plan_of(&self, dir: &str) -> String;
    /// The thread's account, pinning [`Self::effective_dir`] on first use (`thread_dir`).
    fn thread_dir(&self, channel_id: u64) -> String;
    /// The thread's pinned account, never writing (`thread_pin`).
    fn thread_pin(&self, channel_id: u64) -> Option<String>;
    /// The dir the thread is pinned to when that dir is no longer an account (`lost_pin`).
    fn lost_pin(&self, _channel_id: u64) -> Option<String> {
        None
    }
    /// The account the thread runs on: its pin (a lost one too), else `effective_dir`. Never pins.
    fn thread_account(&self, channel_id: u64) -> String {
        self.thread_pin(channel_id)
            .or_else(|| self.lost_pin(channel_id))
            .unwrap_or_else(|| self.effective_dir())
    }
    /// Moves a thread the limit card moved back home once home is under its cap
    /// (`Accounts::failback`).
    fn failback(&self, _channel_id: u64) -> Option<Failover> {
        None
    }
    /// The thread's pin at its real cap (`Accounts::cap_hit`); the caller posts the limit card.
    fn cap_hit(&self, _channel_id: u64) -> Option<CapHit> {
        None
    }
    /// The accounts the limit card offers the thread, best first (`Accounts::spares`).
    fn spares(&self, _channel_id: u64) -> Vec<String> {
        Vec::new()
    }
    /// The owner's limit-card pick: the thread and its session move to `to` (`Accounts::move_to`).
    fn move_to(&self, _channel_id: u64, _to: &str) -> Option<Failover> {
        None
    }
    /// `{email} - {folder}` (`Accounts::account_label`).
    fn account_label(&self, dir: &str) -> String {
        account_tag(dir)
    }
}

/// An account at its real cap (`Accounts::cap_of`; a thread's pin through
/// `AccountSource::cap_hit`). The one value every renderer reads: the thread refusal
/// (`run::cap_text`), the 👤 panel row, `!account` and the dashboard 📧 line (`note`).
#[derive(Clone, Debug, PartialEq)]
pub struct CapHit {
    pub dir: String,
    /// Epoch seconds of the capped window's `resets_at`; None when the payload has none.
    pub reset_at: Option<f64>,
    /// The capped window the reply names (owner 2026-11-16: a 7-day cap read as a 5-hour one):
    /// `five_hour` or `seven_day`.
    pub window: &'static str,
}

impl CapHit {
    /// `7 วัน` / `7-day`, `5 ชม.` / `5-hour`: the capped window as the owner reads it.
    pub fn window_text(&self) -> &'static str {
        match self.window {
            "seven_day" => t!(th: "7 วัน", en: "7-day"),
            _ => t!(th: "5 ชม.", en: "5-hour"),
        }
    }

    /// ` · resets HH:MM (YYYY-MM-DD)` in local time; the date only when the reset falls on
    /// another local day than `now` (owner 2026-11-16: a 7-day cap's `resets 02:59` read as
    /// tonight); empty without a `resets_at`.
    pub fn resets_text(&self, now: f64) -> String {
        self.resets_text_at(now, &chrono::Local)
    }

    /// `resets_text` in `tz` (tests inject a fixed zone). The clock is the stamp's own minute,
    /// as `session_limit::hhmm` (what the limit card's `parse_reset_time` reads back).
    pub fn resets_text_at<Tz: chrono::TimeZone>(&self, now: f64, tz: &Tz) -> String
    where
        Tz::Offset: std::fmt::Display,
    {
        let Some(t) = self.reset_at else {
            return String::new(); // silent-ok: no resets_at in the payload is not an error
        };
        let at = |ts: f64, fmt: &str| {
            tz.timestamp_opt(ts as i64, 0)
                .single()
                .map(|d| d.format(fmt).to_string())
        };
        let date = match (at(t, "%Y-%m-%d"), at(now, "%Y-%m-%d")) {
            (Some(reset), Some(today)) if reset != today => format!(" ({reset})"),
            _ => String::new(),
        };
        // silent-ok: an out-of-range stamp renders as an empty clock, as `hhmm` does
        format!(" · resets {}{date}", at(t, "%H:%M").unwrap_or_default())
    }

    /// The account-row note (owner 2026-11-16, task 3: the dashboard shows the reset date of an
    /// account at its 7-day cap): `⛔ ติด cap 7 วัน · resets 02:59 (2026-11-22)`.
    pub fn note(&self, now: f64) -> String {
        self.note_at(now, &chrono::Local)
    }

    /// `note` in `tz`.
    pub fn note_at<Tz: chrono::TimeZone>(&self, now: f64, tz: &Tz) -> String
    where
        Tz::Offset: std::fmt::Display,
    {
        format!(
            "⛔ {} {}{}",
            t!(th: "ติด cap", en: "at its cap"),
            self.window_text(),
            self.resets_text_at(now, tz)
        )
    }
}

pub fn model_spec(model: &str) -> Option<&'static ModelSpec> {
    CLAUDE_MODEL_CHOICES.iter().find(|s| s.key == model)
}

/// (emoji, description) of an effort.
pub fn effort_label(effort: &str) -> Option<(&'static str, &'static str)> {
    let (_, emoji) = EFFORT_LABELS.iter().find(|(e, _)| *e == effort)?;
    let text = match effort {
        "low" => t!(th: "Low — ตอบไว คิดน้อย", en: "Low — quick answers, little thinking"),
        "medium" => t!(th: "Medium — สมดุล (default)", en: "Medium — balanced (default)"),
        "high" => t!(th: "High — คิดเยอะ ช้าลง", en: "High — more thinking, slower"),
        "xhigh" => t!(th: "Extra High — คิดหนัก", en: "Extra High — heavy thinking"),
        "ultra" => {
            t!(th: "Ultra — คิดหนักที่สุด (ChatGPT)", en: "Ultra — the deepest thinking (ChatGPT)")
        }
        _ => t!(th: "Max — คิดหนักสุด ไม่จำกัด", en: "Max — deepest thinking, no limit"),
    };
    Some((*emoji, text))
}

/// The select text of a model row: the table's own `description`, else the built-in claude
/// row's text in the display language.
pub fn model_description(spec: &ModelSpec) -> &'static str {
    if !spec.description.is_empty() {
        return spec.description;
    }
    match spec.key {
        "fable" => t!(
            th: "`fable` — Mythos-class, Max เท่านั้น",
            en: "`fable` — Mythos-class, Max plan only"
        ),
        "opus" => t!(
            th: "`opus` — แรงสุด แพงสุด (default)",
            en: "`opus` — most capable, priciest (default)"
        ),
        "sonnet" => t!(th: "`sonnet` — เร็ว/ประหยัด", en: "`sonnet` — fast / economical"),
        "haiku" => t!(th: "`haiku` — เร็วสุด ถูกสุด", en: "`haiku` — fastest, cheapest"),
        _ => "",
    }
}

/// `claude_model_label`: the label, else the id, else `(ค่า default ของ CLI)` / `(CLI default)`.
pub fn claude_model_label(model: &str) -> String {
    match model_spec(model) {
        Some(spec) => spec.label.to_string(),
        None if model.is_empty() => t!(
            th: "(ค่า default ของ CLI)".to_string(),
            en: "(CLI default)".to_string()
        ),
        None => model.to_string(),
    }
}

/// `claude_effort_choices`: an unlisted model gets the widest ladder.
pub fn claude_effort_choices(model: &str) -> &'static [&'static str] {
    model_spec(model).map_or(CLAUDE_EFFORTS, |s| s.efforts)
}

/// False only when the model needs a plan and `plan` is known
/// and different.
pub fn model_allowed(model: &str, plan: &str) -> bool {
    match model_spec(model).and_then(|s| s.plan) {
        None => true,
        Some(needed) => plan.is_empty() || plan == needed,
    }
}

/// Path comparison key: lexical `.`/`..` folding; on Windows also
/// lowercase and `\` separators.
pub fn account_key(dir: &str) -> String {
    let path = Path::new(dir);
    let mut parts: Vec<Component> = Vec::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => match parts.last() {
                Some(Component::Normal(_)) => {
                    parts.pop();
                }
                Some(Component::RootDir | Component::Prefix(_)) => {}
                _ => parts.push(component),
            },
            other => parts.push(other),
        }
    }
    let joined: PathBuf = parts.iter().collect();
    let text = if joined.as_os_str().is_empty() {
        ".".to_string()
    } else {
        joined.to_string_lossy().into_owned()
    };
    if cfg!(windows) {
        text.replace('/', "\\").to_lowercase()
    } else {
        text
    }
}

/// An account dir as the log field `account`: the folder name only (no home path, no email);
/// `"-"` for none.
pub fn account_tag(dir: &str) -> String {
    let trimmed = dir.trim_end_matches(['/', '\\']);
    match trimmed.rsplit(['/', '\\']).next() {
        Some(leaf) if !leaf.is_empty() => leaf.to_string(),
        _ => "-".to_string(),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Profile {
    model: String,
    efforts: BTreeMap<String, String>,
}

/// Boot defaults: `CLAUDE_MODEL` (verbatim) and `CLAUDE_EFFORT`; unset or `""` =
/// [`DEFAULT_CLAUDE_MODEL`] / [`DEFAULT_CLAUDE_EFFORT`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BootDefaults {
    pub model: String,
    pub effort: String,
}

impl BootDefaults {
    pub fn from_settings(s: &Settings) -> Self {
        Self {
            model: Some(s.str(keys::CLAUDE_MODEL))
                .filter(|model| !model.trim().is_empty())
                .unwrap_or_else(|| DEFAULT_CLAUDE_MODEL.to_string()),
            effort: Some(s.str(keys::CLAUDE_EFFORT))
                .filter(|effort| !effort.trim().is_empty())
                .unwrap_or_else(|| DEFAULT_CLAUDE_EFFORT.to_string()),
        }
    }

    /// `_default_effort_for`.
    fn effort_for(&self, model: &str) -> String {
        let efforts = claude_effort_choices(model);
        let env = self.effort.trim().to_lowercase();
        if efforts.contains(&env.as_str()) {
            env
        } else if efforts.contains(&DEFAULT_CLAUDE_EFFORT) {
            DEFAULT_CLAUDE_EFFORT.to_string()
        } else {
            efforts[0].to_string()
        }
    }

    /// `_default_state`.
    fn profile(&self) -> Profile {
        Profile {
            model: self.model.trim().to_string(),
            efforts: CLAUDE_MODEL_CHOICES
                .iter()
                .map(|s| (s.key.to_string(), self.effort_for(s.key)))
                .collect(),
        }
    }
}

fn legacy(model: &str) -> &str {
    LEGACY_CLAUDE_MODELS
        .iter()
        .find(|(old, _)| *old == model)
        .map_or(model, |(_, new)| new)
}

/// The text of a JSON scalar: null, false, 0 and absent read as ""; `true` reads "True".
fn text_of(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) if n.as_f64() != Some(0.0) => n.to_string(),
        Some(Value::Bool(true)) => "True".to_string(),
        _ => String::new(),
    }
}

/// The dashboard Claude profile, one per account, cached after the first read.
pub struct ProfileStore {
    path: PathBuf,
    boot: BootDefaults,
    accounts: Arc<dyn AccountSource>,
    state: Mutex<Option<BTreeMap<String, Profile>>>,
}

impl ProfileStore {
    pub fn new(sessions_dir: &Path, boot: BootDefaults, accounts: Arc<dyn AccountSource>) -> Self {
        Self {
            path: sessions_dir.join(PROFILE_FILE),
            boot,
            accounts,
            state: Mutex::new(None),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn accounts(&self) -> &Arc<dyn AccountSource> {
        &self.accounts
    }

    /// Drop the cache so the next call re-reads the file (as after a restart).
    pub fn reload(&self) {
        *self.lock() = None;
    }

    fn lock(&self) -> MutexGuard<'_, Option<BTreeMap<String, Profile>>> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn key(&self, account: Option<&str>) -> String {
        match account {
            Some(dir) if !dir.is_empty() => account_key(dir),
            _ => account_key(&self.accounts.effective_dir()),
        }
    }

    /// `_normalize_one`: invalid values fall back to the boot default.
    fn normalize_one(&self, raw: &Value) -> Profile {
        let mut profile = self.boot.profile();
        let Some(obj) = raw.as_object() else {
            return profile;
        };
        let model = text_of(obj.get("model")).trim().to_string();
        let model = legacy(&model);
        if model_spec(model).is_some() {
            profile.model = model.to_string();
        }
        if let Some(stored) = obj.get("efforts").and_then(Value::as_object) {
            let stored: BTreeMap<&str, &Value> =
                stored.iter().map(|(k, v)| (legacy(k), v)).collect();
            for spec in &CLAUDE_MODEL_CHOICES {
                let value = text_of(stored.get(spec.key).copied()).trim().to_lowercase();
                if spec.efforts.contains(&value.as_str()) {
                    profile.efforts.insert(spec.key.to_string(), value);
                }
            }
        }
        profile
    }

    /// `_normalize`: `{"accounts": {key: profile}}`; a legacy top-level single profile belongs to
    /// the default dir.
    fn normalize(&self, raw: Option<Value>) -> BTreeMap<String, Profile> {
        let mut accounts = BTreeMap::new();
        if let Some(Value::Object(obj)) = raw {
            match obj.get("accounts") {
                Some(Value::Object(all)) => {
                    for (key, one) in all {
                        accounts.insert(account_key(key), self.normalize_one(one));
                    }
                }
                _ => {
                    let one = self.normalize_one(&Value::Object(obj));
                    accounts.insert(account_key(&self.accounts.default_dir()), one);
                }
            }
        }
        accounts
    }

    /// This account's profile (a copy); a never-set account gets the boot default.
    fn profile(&self, account: Option<&str>) -> Profile {
        let key = self.key(account);
        let mut state = self.lock();
        let all = state.get_or_insert_with(|| {
            let raw = match std::fs::read_to_string(&self.path) {
                Ok(text) => match serde_json::from_str(text.trim_start_matches('\u{feff}')) {
                    Ok(value) => Some(value),
                    Err(error) => {
                        tracing::warn!(path = %self.path.display(), %error, reason = "invalid JSON; boot defaults used", "claude: profile file unreadable");
                        None
                    }
                },
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    tracing::info!(path = %self.path.display(), "claude: profile file missing; boot defaults used");
                    None
                }
                Err(error) => {
                    tracing::warn!(path = %self.path.display(), %error, reason = "read failed; boot defaults used", "claude: profile file unreadable");
                    None
                }
            };
            self.normalize(raw)
        });
        all.get(&key)
            .cloned()
            .unwrap_or_else(|| self.boot.profile())
    }

    fn save(&self, account: Option<&str>, profile: Profile) {
        self.profile(account); // make sure the file was loaded first
        let key = self.key(account);
        let mut state = self.lock();
        let all = state.get_or_insert_with(BTreeMap::new);
        all.insert(key, profile);
        let accounts: Map<String, Value> = all
            .iter()
            .map(|(k, p)| (k.clone(), json!({"model": p.model, "efforts": p.efforts})))
            .collect();
        let text = serde_json::to_string_pretty(&json!({ "accounts": accounts }))
            .unwrap_or_else(|_| "{}".to_string());
        let written = self
            .path
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| std::fs::write(&self.path, text));
        if let Err(e) = written {
            // In-memory state still applies to this run; only the restart memory is lost.
            tracing::warn!(
                path = %self.path.display(),
                error = %e,
                reason = "in-memory pick still applies; lost on restart",
                "claude: profile save failed"
            );
        }
    }

    fn account_dir(&self, account: Option<&str>) -> String {
        match account {
            Some(dir) if !dir.is_empty() => dir.to_string(),
            _ => self.accounts.effective_dir(),
        }
    }

    /// `allowed_models`: the models this account's plan can run, dashboard order.
    pub fn allowed_models(&self, account: Option<&str>) -> Vec<&'static str> {
        let plan = self.accounts.plan_of(&self.account_dir(account));
        CLAUDE_MODEL_CHOICES
            .iter()
            .filter(|s| model_allowed(s.key, &plan))
            .map(|s| s.key)
            .collect()
    }

    /// `stored_model`: as written, before the plan check.
    pub fn stored_model(&self, account: Option<&str>) -> String {
        self.profile(account).model
    }

    /// `get_claude_model`: the `--model` value, `""` = no flag. A stored pick the plan can no
    /// longer run reads as the first allowed model (nothing rewritten).
    pub fn get_claude_model(&self, account: Option<&str>) -> String {
        let model = self.profile(account).model;
        if model_spec(&model).is_some() {
            let allowed = self.allowed_models(account);
            if !allowed.contains(&model.as_str())
                && let Some(first) = allowed.first()
            {
                return (*first).to_string();
            }
        }
        model
    }

    /// `get_claude_effort`: per model (default: the account's model); an unlisted model keeps the
    /// `CLAUDE_EFFORT` boot value.
    pub fn get_claude_effort(&self, model: Option<&str>, account: Option<&str>) -> String {
        let resolved = model.map_or_else(|| self.get_claude_model(account), str::to_string);
        if model_spec(&resolved).is_none() {
            return self.boot.effort.trim().to_string();
        }
        self.profile(account)
            .efforts
            .get(&resolved)
            .cloned()
            .unwrap_or_else(|| self.boot.effort_for(&resolved))
    }

    /// `set_claude_model`: returns the effort now in force for it.
    pub fn set_claude_model(&self, model: &str, account: Option<&str>) -> Result<String, String> {
        let account_field = account_tag(&self.account_dir(account));
        let Some(spec) = model_spec(model) else {
            tracing::warn!(model, account = %account_field, reason = "unknown model", "claude: model set rejected");
            return Err(format!("unknown Claude model: '{model}'"));
        };
        if !self.allowed_models(account).contains(&model) {
            let plan = spec.plan.map_or("None".to_string(), |p| format!("'{p}'"));
            tracing::warn!(model, account = %account_field, reason = "plan cannot run it", "claude: model set rejected");
            return Err(format!(
                "{model} needs plan {plan} — this account cannot run it"
            ));
        }
        let mut profile = self.profile(account);
        profile.model = model.to_string();
        let effort = profile
            .efforts
            .get(model)
            .cloned()
            .unwrap_or_else(|| self.boot.effort_for(model));
        self.save(account, profile);
        tracing::info!(model, %effort, account = %account_field, "claude: model set");
        Ok(effort)
    }

    /// `set_claude_effort`: `model` default = the account's model.
    pub fn set_claude_effort(
        &self,
        effort: &str,
        model: Option<&str>,
        account: Option<&str>,
    ) -> Result<(), String> {
        let resolved = model.map_or_else(|| self.get_claude_model(account), str::to_string);
        let account_field = account_tag(&self.account_dir(account));
        if model_spec(&resolved).is_none() {
            tracing::warn!(model = %resolved, effort, account = %account_field, reason = "unknown model", "claude: effort set rejected");
            return Err(format!("unknown Claude model: '{resolved}'"));
        }
        if !claude_effort_choices(&resolved).contains(&effort) {
            tracing::warn!(model = %resolved, effort, account = %account_field, reason = "effort not in the model's ladder", "claude: effort set rejected");
            return Err(format!("effort '{effort}' is not valid for {resolved}"));
        }
        let mut profile = self.profile(account);
        profile.efforts.insert(resolved.clone(), effort.to_string());
        self.save(account, profile);
        tracing::info!(model = %resolved, effort, account = %account_field, "claude: effort set");
        Ok(())
    }

    /// `claude_profile_summary`: ``"`{label}` · effort `{effort}`"`` (or just the label).
    pub fn claude_profile_summary(&self, account: Option<&str>) -> String {
        let model = self.get_claude_model(account);
        let effort = self.get_claude_effort(Some(&model), account);
        let label = claude_model_label(&model);
        if effort.is_empty() {
            format!("`{label}`")
        } else {
            format!("`{label}` · effort `{effort}`")
        }
    }
}
