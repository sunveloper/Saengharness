//! Prompt-eval benchmark (docs/prompt-eval.md): a target backend builds each suite prompt in
//! its own run folder, a judge backend scores the artifacts (sent as text) out of 100.

pub mod embeds;
pub mod judge;
pub mod report;
pub mod run;
pub mod suite;

use common::config::keys::{self, FloatKey, IntKey, StrKey};
use common::store::Db;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::claude::profile::{CLAUDE_EFFORTS, CLAUDE_MODEL_CHOICES, claude_effort_choices};
use crate::model_pick;
use crate::model_resolve::Models;
use common::config::Settings;

pub const SCHEMA: &str = "CREATE TABLE eval_state (
    channel_id INTEGER PRIMARY KEY,
    body TEXT NOT NULL
);
CREATE TABLE eval_runs (
    run_dir TEXT PRIMARY KEY,
    prompt TEXT NOT NULL,
    body TEXT NOT NULL,
    created_at REAL NOT NULL
);";

pub const CLAUDE: &str = "claude";
/// The default profile (M10.4d); `anvil:<profile>` names another.
pub const DEFAULT_TARGET: &str = crate::backends::ANVIL;
pub const DEFAULT_JUDGE: &str = crate::model_resolve::AGY;
pub const DEFAULT_JUDGE_MODEL: &str = "opus";
pub const DEFAULT_JUDGE_EFFORT: &str = "medium";
pub const DEFAULT_LOCAL_CTX: &str = "128K";

/// Derived session channels: far above any Discord snowflake, so never a real thread.
pub const TARGET_CHANNEL_BASE: u64 = 8_100_000_000_000_000_000;
pub const JUDGE_CHANNEL_BASE: u64 = 8_200_000_000_000_000_000;

pub const STATUS_OK: &str = "ok";
pub const STATUS_ERROR: &str = "error";
pub const STATUS_TIMEOUT: &str = "timeout";
pub const STATUS_STOPPED: &str = "stopped";
pub const STATUS_JUDGE_TAMPERED: &str = "judge_tampered";
pub const MODE_SUITE: &str = "suite";
pub const MODE_CALIBRATION: &str = "calibration";

/// Settings (section `[saengharness]`, env `SAENGHARNESS_EVAL_*`; docs/setup.md).
pub const KEY_ARTIFACT_CAP: IntKey = keys::SAENGHARNESS_EVAL_ARTIFACT_CAP;
pub const KEY_CALIBRATION_MIN: IntKey = keys::SAENGHARNESS_EVAL_CALIBRATION_MIN;
pub const KEY_JUDGE_TIMEOUT: FloatKey = keys::SAENGHARNESS_EVAL_JUDGE_TIMEOUT_S;
pub const KEY_SUITE_DIR: StrKey = keys::SAENGHARNESS_EVAL_SUITE_DIR;
pub const KEY_TARGET_TIMEOUT: FloatKey = keys::SAENGHARNESS_EVAL_TARGET_TIMEOUT_S;
pub const KEY_TOTAL_CAP: IntKey = keys::SAENGHARNESS_EVAL_ARTIFACT_TOTAL_CAP;
pub const KEY_RUNS_KEEP_DAYS: IntKey = keys::STORAGE_EVAL_RUNS_KEEP_DAYS;

#[derive(Debug, thiserror::Error, Clone, PartialEq)]
#[error("{0}")]
pub struct EvalError(pub String);

/// Paths and ceilings one run reads.
#[derive(Clone, Debug)]
pub struct Config {
    pub suite_dir: PathBuf,
    pub runs_dir: PathBuf,
    pub target_timeout: Duration,
    pub judge_timeout: Duration,
    pub artifact_cap: usize,
    pub total_cap: usize,
    pub calibration_min: i64,
}

impl Config {
    pub fn new(suite_dir: &Path, runs_dir: &Path) -> Self {
        Self {
            suite_dir: suite_dir.to_path_buf(),
            runs_dir: runs_dir.to_path_buf(),
            target_timeout: Duration::from_secs(10_800),
            judge_timeout: Duration::from_secs(900),
            artifact_cap: 200_000,
            total_cap: 400_000,
            calibration_min: 90,
        }
    }

    /// `<data>/eval-runs` for runs; the suite from [`suite::resolve_suite_dir`].
    pub fn from_settings(settings: &Settings, data_dir: &Path) -> Self {
        let suite = suite::resolve_suite_dir(settings, data_dir);
        let mut cfg = Self::new(&suite, &data_dir.join("eval-runs"));
        cfg.target_timeout = Duration::from_secs_f64(settings.float(KEY_TARGET_TIMEOUT, 60.0));
        cfg.judge_timeout = Duration::from_secs_f64(settings.float(KEY_JUDGE_TIMEOUT, 60.0));
        cfg.artifact_cap = settings.int(KEY_ARTIFACT_CAP, 1_000, i64::MAX) as usize;
        cfg.total_cap = settings.int(KEY_TOTAL_CAP, 1_000, i64::MAX) as usize;
        cfg.calibration_min = settings.int(KEY_CALIBRATION_MIN, 0, 100);
        cfg
    }
}

/// One named settings override in a multi-arm comparison.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Arm {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub target: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub judge: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub judge_model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub judge_effort: Option<String>,
}

/// One thread's eval settings, always complete (damaged fields fall back to defaults).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EvalState {
    pub target: String,
    pub judge: String,
    pub target_model: Option<String>,
    pub target_effort: Option<String>,
    pub judge_model: Option<String>,
    pub judge_effort: Option<String>,
    /// Empty = every prompt.
    pub selected_prompts: Vec<String>,
    pub local_ctx: String,
    pub arms: Vec<Arm>,
}

impl Default for EvalState {
    fn default() -> Self {
        let (judge_model, judge_effort) = judge_default_pick(DEFAULT_JUDGE);
        Self {
            target: DEFAULT_TARGET.into(),
            judge: DEFAULT_JUDGE.into(),
            target_model: None,
            target_effort: None,
            judge_model,
            judge_effort,
            selected_prompts: Vec::new(),
            local_ctx: DEFAULT_LOCAL_CTX.into(),
            arms: Vec::new(),
        }
    }
}

impl EvalState {
    /// This state with `arm`'s overrides applied.
    pub fn with_arm(&self, arm: &Arm) -> Self {
        let mut s = self.clone();
        if let Some(t) = &arm.target {
            if *t != s.target {
                s.target_model = None;
                s.target_effort = None;
            }
            s.target = t.clone();
        }
        if let Some(j) = &arm.judge {
            s.judge = j.clone();
        }
        if arm.judge_model.is_some() {
            s.judge_model = arm.judge_model.clone();
        }
        if arm.judge_effort.is_some() {
            s.judge_effort = arm.judge_effort.clone();
        }
        s
    }
}

/// A Claude judge starts on the pinned strong pair; any other judge on no pick.
pub fn judge_default_pick(judge: &str) -> (Option<String>, Option<String>) {
    if judge == CLAUDE {
        (
            Some(DEFAULT_JUDGE_MODEL.into()),
            Some(DEFAULT_JUDGE_EFFORT.into()),
        )
    } else {
        (None, None)
    }
}

/// The live backend key `name` names (case-insensitive), else `None`: `anvil` / `anvil:<profile>`
/// as is, the old `harness` / `harness:<profile>` as their `anvil` keys and the old `gemini` as
/// `agy` (Anvil spec steps 1-2). `agy` itself resolves too though no list offers it (Gemini
/// retired 2026-12-02), so a stored slot or judge on it still loads.
pub fn canonical_backend(name: &str) -> Option<String> {
    let name = name.trim();
    let lower = name.to_lowercase();
    if let Some(b) = crate::dispatch::BACKENDS.into_iter().find(|b| *b == lower) {
        return Some(b.into());
    }
    if lower == crate::agy::OLD_KEY || lower == crate::model_resolve::AGY {
        return Some(crate::model_resolve::AGY.into());
    }
    let profile = crate::harness::backend_profile(name)
        .or_else(|| crate::harness::backend_profile(&lower))?;
    Some(profile.map_or_else(
        || crate::backends::ANVIL.to_string(),
        crate::harness::profile_backend,
    ))
}

pub fn target_channel_id(owner: u64) -> u64 {
    TARGET_CHANNEL_BASE + owner % 1_000_000_000_000
}

pub fn judge_channel_id(owner: u64) -> u64 {
    JUDGE_CHANNEL_BASE + owner % 1_000_000_000_000
}

pub fn is_eval_channel(channel: u64) -> bool {
    channel >= TARGET_CHANNEL_BASE
}

/// An eval turn's job id: its stdout/stderr are kept for the run folder.
pub fn is_eval_job(job: &str) -> bool {
    job.starts_with("eval") || job.starts_with("calib")
}

/// The context profile a thread is pinned to: only a `local` backend takes one.
pub fn pick_local_ctx(local: bool, local_ctx: Option<&str>) -> Option<&str> {
    local_ctx.filter(|_| local)
}

/// Pin a slot's model/effort on its eval thread (never globally); a pair `backend` does not
/// offer clears instead of handing one backend another's model id.
pub fn apply_pick(
    models: &Models,
    channel: u64,
    backend: &str,
    model: Option<&str>,
    effort: Option<&str>,
) {
    let offered = model_pick::is_offered(models, backend, model, effort);
    if !offered {
        tracing::warn!(
            channel,
            backend,
            model = model.unwrap_or(""),
            effort = effort.unwrap_or(""),
            "eval: pick not offered, cleared"
        );
    }
    let (model, effort) = if offered {
        (model, effort)
    } else {
        (None, None)
    };
    model_pick::apply_to_thread(models, channel, model, effort);
}

/// Every effort `backend` offers for some model (claude: the widest ladder).
fn backend_efforts(models: &Models, backend: &str) -> Vec<String> {
    if backend == CLAUDE {
        return CLAUDE_EFFORTS.iter().map(|e| e.to_string()).collect();
    }
    model_pick::model_choices(models, backend)
        .into_iter()
        .filter_map(|c| c.effort)
        .collect()
}

fn backend_has_model(models: &Models, backend: &str, model: &str) -> bool {
    if backend == CLAUDE {
        return CLAUDE_MODEL_CHOICES.iter().any(|s| s.key == model);
    }
    model_pick::model_choices(models, backend)
        .iter()
        .any(|c| c.model == model)
}

/// `opus[1m]` and other retired ids read as their current key.
fn legacy_model(model: &str) -> &str {
    crate::claude::profile::LEGACY_CLAUDE_MODELS
        .iter()
        .find(|(old, _)| *old == model)
        .map_or(model, |(_, new)| new)
}

/// `[storage] eval_runs_keep_days` (default 14, 1-3650).
pub fn keep_days(settings: &Settings) -> i64 {
    settings.int(KEY_RUNS_KEEP_DAYS, 1, 3650)
}

fn str_field(stored: &Map<String, Value>, key: &str) -> Option<String> {
    stored.get(key).and_then(Value::as_str).map(str::to_string)
}

/// Whatever survives of a stored arms list; a damaged field reads as no arms.
fn clean_arms(raw: Option<&Value>) -> Vec<Arm> {
    let Some(Value::Array(items)) = raw else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            let obj = item.as_object()?;
            let name = obj.get("name")?.as_str()?.trim();
            if name.is_empty() {
                return None;
            }
            let get = |k: &str| {
                obj.get(k)
                    .and_then(Value::as_str)
                    .filter(|v| !v.is_empty())
                    .map(str::to_string)
            };
            Some(Arm {
                name: name.into(),
                target: get("target"),
                judge: get("judge"),
                judge_model: get("judge_model"),
                judge_effort: get("judge_effort"),
            })
        })
        .collect()
}

pub fn now_s() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64())
}

/// The eval store: per-thread settings (`eval_state`) and every finished prompt (`eval_runs`).
pub struct Eval {
    db: Db,
    pub models: Arc<Models>,
}

impl Eval {
    pub fn new(conn: Connection, models: Arc<Models>) -> Self {
        Self {
            db: Db::new(conn),
            models,
        }
    }

    fn load_raw(&self, channel: u64) -> Option<Value> {
        let conn = self.db.conn();
        let body: Option<String> = conn
            .query_row(
                "SELECT body FROM eval_state WHERE channel_id = ?1",
                params![channel as i64],
                |r| r.get(0),
            )
            .optional()
            .unwrap_or_else(|e| {
                tracing::warn!(channel, error = %e, "eval: state read failed, defaults used");
                None
            });
        body.and_then(|b| serde_json::from_str(&b).ok())
    }

    fn save(&self, channel: u64, state: &EvalState) {
        let body = serde_json::to_string(state)
            .inspect_err(|e| tracing::warn!(channel, error = %e, reason = "serialise failed, empty body stored", "eval: state serialise failed"))
            .unwrap_or_default();
        let conn = self.db.conn();
        if let Err(e) = conn.execute(
            "INSERT INTO eval_state (channel_id, body) VALUES (?1, ?2)
             ON CONFLICT(channel_id) DO UPDATE SET body = excluded.body",
            params![channel as i64, body],
        ) {
            tracing::error!(channel, error = %e, "eval: state write failed");
        }
    }

    /// Raw body write, for tests of a damaged row.
    pub fn put_raw_state(&self, channel: u64, body: &str) {
        let conn = self.db.conn();
        if let Err(e) = conn.execute(
            "INSERT OR REPLACE INTO eval_state (channel_id, body) VALUES (?1, ?2)",
            params![channel as i64, body],
        ) {
            tracing::warn!(channel, error = %e, reason = "raw state write failed", "eval: state write failed");
        }
    }

    /// This thread's settings; every damaged or stale field falls back to its default.
    pub fn get_state(&self, channel: u64) -> EvalState {
        let mut state = EvalState::default();
        let Some(Value::Object(stored)) = self.load_raw(channel) else {
            return state;
        };
        if let Some(b) = str_field(&stored, "target").and_then(|v| canonical_backend(&v)) {
            state.target = b;
        }
        if let Some(b) = str_field(&stored, "judge").and_then(|v| canonical_backend(&v)) {
            state.judge = b;
        }
        (state.judge_model, state.judge_effort) = judge_default_pick(&state.judge);
        for slot in ["target", "judge"] {
            let backend = if slot == "target" {
                state.target.clone()
            } else {
                state.judge.clone()
            };
            let model_key = format!("{slot}_model");
            let model = str_field(&stored, &model_key).map(|m| legacy_model(&m).to_string());
            let effort = str_field(&stored, &format!("{slot}_effort"));
            let pick = if model.is_some()
                && model_pick::is_offered(
                    &self.models,
                    &backend,
                    model.as_deref(),
                    effort.as_deref(),
                ) {
                Some((model, effort))
            } else if stored.get(&model_key).is_some_and(Value::is_null) {
                Some((None, None))
            } else {
                None
            };
            if let Some((m, e)) = pick {
                if slot == "target" {
                    (state.target_model, state.target_effort) = (m, e);
                } else {
                    (state.judge_model, state.judge_effort) = (m, e);
                }
            }
        }
        if let Some(Value::Array(items)) = stored.get("selected_prompts")
            && items.iter().all(Value::is_string)
        {
            state.selected_prompts = items
                .iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect();
        }
        state.arms = clean_arms(stored.get("arms"));
        if let Some(ctx) = str_field(&stored, "local_ctx")
            && crate::session::local_ctx_profile(&ctx).is_some()
        {
            state.local_ctx = ctx;
        }
        state
    }

    fn write(&self, channel: u64, state: EvalState) -> EvalState {
        self.save(channel, &state);
        state
    }

    pub fn set_target(&self, channel: u64, backend: &str) -> Option<EvalState> {
        let backend = canonical_backend(backend)?;
        let mut s = self.get_state(channel);
        if s.target != backend {
            s.target = backend;
            s.target_model = None;
            s.target_effort = None;
        }
        Some(self.write(channel, s))
    }

    pub fn set_judge(&self, channel: u64, backend: &str) -> Option<EvalState> {
        let backend = canonical_backend(backend)?;
        let mut s = self.get_state(channel);
        if s.judge != backend {
            (s.judge_model, s.judge_effort) = judge_default_pick(&backend);
            s.judge = backend;
        }
        Some(self.write(channel, s))
    }

    /// Store a slot's model_pick select value; `None` = the slot's backend does not offer it.
    pub fn set_target_pick(&self, channel: u64, value: &str) -> Option<EvalState> {
        let mut s = self.get_state(channel);
        (s.target_model, s.target_effort) =
            // silent-ok: None tells the caller the pick was rejected; it replies with the choices
            model_pick::parse_choice(&self.models, &s.target, value).ok()?;
        Some(self.write(channel, s))
    }

    pub fn set_judge_pick(&self, channel: u64, value: &str) -> Option<EvalState> {
        let mut s = self.get_state(channel);
        (s.judge_model, s.judge_effort) =
            // silent-ok: None tells the caller the pick was rejected; it replies with the choices
            model_pick::parse_choice(&self.models, &s.judge, value).ok()?;
        Some(self.write(channel, s))
    }

    /// `!eval model` (Claude judge only); an effort the new model lacks moves to its top rung.
    pub fn set_judge_model(&self, channel: u64, model: &str) -> Option<EvalState> {
        let mut s = self.get_state(channel);
        if s.judge != CLAUDE || !CLAUDE_MODEL_CHOICES.iter().any(|c| c.key == model) {
            return None;
        }
        s.judge_model = Some(model.into());
        let ladder = claude_effort_choices(model);
        if !s
            .judge_effort
            .as_deref()
            .is_some_and(|e| ladder.contains(&e))
        {
            s.judge_effort = ladder.last().map(|e| e.to_string());
        }
        Some(self.write(channel, s))
    }

    pub fn set_judge_effort(&self, channel: u64, effort: &str) -> Option<EvalState> {
        let mut s = self.get_state(channel);
        // silent-ok: Option model name; absent model fails the effort check below and returns None
        let model = s.judge_model.clone().unwrap_or_default();
        if s.judge != CLAUDE || !claude_effort_choices(&model).contains(&effort) {
            return None;
        }
        s.judge_effort = Some(effort.into());
        Some(self.write(channel, s))
    }

    pub fn toggle_local_ctx(&self, channel: u64) -> EvalState {
        let mut s = self.get_state(channel);
        let [first, second] = crate::session::LOCAL_CTX_PROFILES;
        s.local_ctx = if s.local_ctx == first.name {
            second.name.into()
        } else {
            first.name.into()
        };
        self.write(channel, s)
    }

    /// Replace (never merge) the ticked prompt list; empty = every prompt.
    pub fn set_selected_prompts(&self, channel: u64, stems: &[String]) -> EvalState {
        let mut s = self.get_state(channel);
        s.selected_prompts = stems.to_vec();
        self.write(channel, s)
    }

    /// Validate and store the whole arm list (a duplicate name keeps the last); `None` = any
    /// entry invalid, nothing written. `judge_model`/`judge_effort` are checked against the
    /// arm's own judge backend via model_pick.
    pub fn set_arms(&self, channel: u64, arms: &Value) -> Option<EvalState> {
        let items = arms.as_array()?;
        let mut s = self.get_state(channel);
        let mut out: Vec<Arm> = Vec::new();
        for item in items {
            let obj = item.as_object()?;
            let name = obj.get("name")?.as_str()?.trim();
            if name.is_empty() {
                return None;
            }
            const FIELDS: [&str; 5] = ["name", "target", "judge", "judge_model", "judge_effort"];
            if obj.keys().any(|k| !FIELDS.contains(&k.as_str())) {
                return None;
            }
            let mut arm = Arm {
                name: name.into(),
                ..Arm::default()
            };
            for key in ["target", "judge"] {
                if let Some(v) = obj.get(key) {
                    let backend = canonical_backend(v.as_str()?)?;
                    if key == "target" {
                        arm.target = Some(backend);
                    } else {
                        arm.judge = Some(backend);
                    }
                }
            }
            let judge = arm.judge.clone().unwrap_or_else(|| s.judge.clone());
            if let Some(v) = obj.get("judge_model") {
                let model = v.as_str()?;
                if !backend_has_model(&self.models, &judge, model) {
                    return None;
                }
                arm.judge_model = Some(model.into());
            }
            if let Some(v) = obj.get("judge_effort") {
                let effort = v.as_str()?;
                let model = arm.judge_model.clone().or_else(|| {
                    (arm.judge.is_none())
                        .then(|| s.judge_model.clone())
                        .flatten()
                });
                let ok = match model.as_deref() {
                    Some(m) if judge == CLAUDE => claude_effort_choices(m).contains(&effort),
                    Some(m) => model_pick::is_offered(&self.models, &judge, Some(m), Some(effort)),
                    None => backend_efforts(&self.models, &judge)
                        .iter()
                        .any(|e| e == effort),
                };
                if !ok {
                    return None;
                }
                arm.judge_effort = Some(effort.into());
            }
            out.retain(|a| a.name != arm.name);
            out.push(arm);
        }
        s.arms = out;
        Some(self.write(channel, s))
    }

    /// Persist one finished prompt, keyed by its unique run folder.
    pub fn store_run(&self, record: &Value) -> Result<(), String> {
        let run_dir = record
            .get("run_dir")
            .and_then(Value::as_str)
            .ok_or("record has no run_dir")?;
        let prompt = record.get("prompt").and_then(Value::as_str).unwrap_or("");
        let conn = self.db.conn();
        conn.execute(
            "INSERT OR REPLACE INTO eval_runs (run_dir, prompt, body, created_at)
             VALUES (?1, ?2, ?3, ?4)",
            params![run_dir, prompt, record.to_string(), now_s()],
        )
        .map(|_| ())
        .map_err(|e| e.to_string())
    }

    /// Every stored run row, newest first, as (run_dir, body).
    pub fn runs(&self) -> Vec<(String, Value)> {
        let conn = self.db.conn();
        let Ok(mut stmt) =
            conn.prepare("SELECT run_dir, body FROM eval_runs ORDER BY created_at DESC")
        else {
            return Vec::new();
        };
        stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
            .map(|rows| {
                rows.flatten()
                    .map(|(d, b)| (d, serde_json::from_str(&b).unwrap_or(json!({}))))
                    .collect()
            })
            .inspect_err(|e| tracing::warn!(error = %e, reason = "run rows query failed, empty list returned", "eval: run rows read failed"))
            .unwrap_or_default()
    }

    /// Delete run folders under `runs_dir` older than `keep_days` (by mtime) and their
    /// `eval_runs` rows. Returns how many folders went.
    pub fn prune_runs(&self, runs_dir: &Path, keep_days: i64, now: f64) -> usize {
        let conn = self.db.conn();
        prune_runs_in(&conn, runs_dir, keep_days, now)
    }
}

/// [`Eval::prune_runs`] on a bare connection (the storage-cleanup loop): delete run folders
/// under `runs_dir` older than `keep_days` and their `eval_runs` rows; returns the folder count.
pub fn prune_runs_in(conn: &Connection, runs_dir: &Path, keep_days: i64, now: f64) -> usize {
    let pruned = suite::prune_run_dirs(runs_dir, keep_days, now);
    if pruned.is_empty() {
        return 0;
    }
    for dir in &pruned {
        let text = dir.display().to_string();
        if let Err(e) = conn.execute("DELETE FROM eval_runs WHERE run_dir = ?1", params![text]) {
            tracing::warn!(run_dir = %text, error = %e, "eval: run row delete failed");
        }
    }
    tracing::info!(
        count = pruned.len(),
        keep_days,
        "eval: pruned old run folders"
    );
    pruned.len()
}

/// What the runner needs from the bot; the real one is `dispatch::eval_host`, tests fake it.
pub trait EvalHost: Send + Sync {
    /// One blocking backend turn; `Err` = it raised (not an error reply).
    fn run(&self, backend: &str, prompt: &str, channel: u64, job: &str) -> Result<String, String>;
    /// Recreate `channel`'s (already wiped) session; returns its dir.
    fn prepare_session(&self, channel: u64) -> Result<PathBuf, String>;
    fn session_dir(&self, channel: u64) -> PathBuf;
    /// Thread model/effort pick plus the local context pin.
    fn apply_pick(
        &self,
        channel: u64,
        backend: &str,
        model: Option<&str>,
        effort: Option<&str>,
        local_ctx: Option<&str>,
    );
    /// The run folder becomes the thread's working directory.
    fn set_repo(&self, channel: u64, dir: &Path);
    /// (`### Evaluation rules` section, rules_via, rules_sha1).
    fn rules_section(&self, backend: &str) -> (String, Option<String>, Option<String>);
    fn kill_job(&self, job: &str);
    /// The turn's raw (stdout, stderr), taken once.
    fn take_job_logs(&self, job: &str) -> Option<(String, String)>;
    /// `GET <llama>/v1/models`; `None` = no URL or no answer.
    /// The local server `backend` runs on ([`crate::model_resolve::Models::local_url`]), else `None`.
    fn local_url(&self, backend: &str) -> Option<String>;
    /// `GET <base_url>/models` of a local server, for the run record.
    fn llamacpp_models(&self, base_url: &str) -> Option<Value>;
    fn store_run(&self, record: &Value) -> Result<(), String>;
}

/// Wipe an eval thread's session dir and start it fresh; a real thread is refused.
pub fn reset_eval_session(host: &dyn EvalHost, channel: u64) -> Result<PathBuf, EvalError> {
    if !is_eval_channel(channel) {
        return Err(EvalError(format!(
            "refusing to reset non-eval session dir for channel {channel}"
        )));
    }
    let dir = host.session_dir(channel);
    if dir.exists()
        && let Err(e) = std::fs::remove_dir_all(&dir)
    {
        tracing::warn!(channel, dir = %dir.display(), error = %e, "eval: session dir wipe failed");
    }
    host.prepare_session(channel).map_err(EvalError)
}
