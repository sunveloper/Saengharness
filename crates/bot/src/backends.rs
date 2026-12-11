//! One backend turn for the job consumer (claude + gemini + harness). See docs/runner.md "Backends".
//!
//! [`Backends::run`] is blocking (call it via `spawn_blocking`). It answers retired / unknown /
//! unsupported keys itself, marks the job phase, runs the CLI through the injected
//! [`Spawn`] with the watchdog (+ agy stall watch), appends the auth hint and strips follow-up
//! chips. Chips, watchdog trips and dropped claude sessions are stashed for the consumer
//! ([`Backends::take_followups`], [`Backends::take_trip`], [`Backends::take_invalidated`]).

/// Gemini (`agy`) turn over ACP (`agy acp`, one process per turn).
pub mod agy_turn;
mod claude_env;
mod claude_sdk;
/// ChatGPT (`codex`) turn over `codex app-server` (one process per turn).
pub mod codex_turn;
pub mod grok_turn;
mod harness_turn;
pub use claude_env::SESSION_ID_FILE;
pub use harness_turn::ANVIL;

use common::config::keys;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};

use common::config::Settings;
use common::process::ProgramInputs;
use regex::Regex;

use crate::agy::{AgySettings, resolve_agy_command};
use crate::claude::account::Accounts;
use crate::claude::run::log_preview;
use crate::claude::stream::{FollowupChip, strip_and_extract_followups};
use crate::dispatch::BACKENDS;
use crate::job_phase::JobPhases;
use crate::kill_job::{JobProcs, is_error_result};
use crate::lifecycle::SHOW_TOOL_CONSOLES_KEY;
use crate::memory_feed::{Feed, TraceCapture};
use crate::memory_inject::{self, MemoryInject};
use crate::memory_ui::MemoryUi;
use crate::model_resolve::Models;
use crate::runner::{RunError, RunHooks, RunOutput, RunSpec, Tick, Verdict, run_cli};
use crate::session::pending::Pending;
use crate::session::rules::Rules;
use crate::session::{SessionStore, expected_child_image};
use crate::t;
use crate::thread_naming::label;
use crate::watch::{self, Snapshots, WatchHooks, epoch_now};

/// The CLI spawn: production = [`real_spawn`] (`runner::run_cli`); tests pass a fake.
pub type Spawn =
    dyn Fn(RunSpec, &JobProcs, &mut dyn RunHooks) -> Result<RunOutput, RunError> + Send + Sync;

/// `runner::run_cli` as a [`Spawn`].
pub fn real_spawn() -> Arc<Spawn> {
    Arc::new(|spec, procs, hooks| run_cli(spec, procs, hooks))
}

/// What a claude run needs from the account layer (production: [`Accounts`]).
pub trait AccountEnv: Send + Sync {
    /// Extra env for a run on `dir` (`CLAUDE_CONFIG_DIR`, empty for the default dir).
    fn env_for(&self, dir: &str) -> Vec<(String, String)>;
    /// Owner-facing name of `dir`.
    fn account_label(&self, dir: &str) -> String;
    /// 5h / weekly use of `dir` ([`Accounts::usage_limits`]); `None` = no limit lines.
    fn usage_limits(&self, dir: &str) -> Option<crate::claude::usage::Limits> {
        // silent-ok: unused default-method parameter, not an error
        let _ = dir;
        None
    }
    /// The line a failed thread open appends when `dir` needs a login (`""` = its token is
    /// fine, or a test stand-in has no account store).
    fn login_hint(&self, dir: &str) -> String {
        // silent-ok: unused default-method parameter, not an error
        let _ = dir;
        String::new()
    }
}

impl AccountEnv for Accounts {
    fn env_for(&self, dir: &str) -> Vec<(String, String)> {
        Accounts::env_for(self, dir)
    }
    fn account_label(&self, dir: &str) -> String {
        Accounts::account_label(self, dir)
    }
    fn usage_limits(&self, dir: &str) -> Option<crate::claude::usage::Limits> {
        Accounts::usage_limits(self, dir)
    }
    fn login_hint(&self, dir: &str) -> String {
        crate::claude::account_ui::login_hint(self, dir)
    }
}

/// How long an OpenCode Go `/usage` answer is reused (the card reads it every tick).
const OPENCODE_PROBE_TTL: std::time::Duration = std::time::Duration::from_secs(60);

/// Everything boot hands [`Backends::new`].
pub struct Deps {
    pub settings: Arc<Settings>,
    pub sessions: Arc<SessionStore>,
    pub models: Arc<Models>,
    pub accounts: Arc<dyn AccountEnv>,
    pub rules: Arc<Rules>,
    pub procs: Arc<JobProcs>,
    pub phases: Arc<JobPhases>,
    pub snapshots: Arc<Snapshots>,
    /// Pending markers: a job's CLI pid + image land here on spawn (boot recovery waits on it).
    pub pending: Arc<Pending>,
    /// This exe: MCP subagent / hook command, `<exe dir>\agy.exe` lookup.
    pub exe: PathBuf,
    /// The user's home (agy lookup, agy brain dir).
    pub home: PathBuf,
    /// `Paths::ctx_db` (claude sandbox env).
    pub ctx_db: PathBuf,
    /// Lounge API URL handed to agy and the MCP subagent.
    pub lounge_url: String,
    pub spawn: Arc<Spawn>,
    /// Curated memory turn hooks (`memory_ui`); `None` = off.
    pub memory: Option<Arc<MemoryUi>>,
    /// Memory injection into run prompts (`memory_inject`); `None` = nothing injected.
    pub inject: Option<Arc<MemoryInject>>,
    /// Experience + observer queue feed (`memory_feed`); `None` = off.
    pub feed: Option<Arc<Feed>>,
}

/// The backend runner the job consumer calls.
pub struct Backends {
    d: Deps,
    chips: Mutex<HashMap<u64, Vec<FollowupChip>>>,
    trips: crate::self_repair::Trips,
    invalidated: Mutex<HashSet<u64>>,
    /// ask_user events of each channel's last harness reply, for the ask card.
    asks: Mutex<HashMap<u64, Vec<serde_json::Value>>>,
    /// `send_file` uploads of each channel's last harness reply: (path, caption).
    sent_files: Mutex<HashMap<u64, Vec<(String, String)>>>,
    /// `browser_setup install` requests of each channel's last harness reply: the reason.
    bsk_requests: Mutex<HashMap<u64, String>>,
    /// `schedule_wakeup` requests of each channel's last harness reply: (task id, why).
    wakeup_requests: Mutex<HashMap<u64, (i64, String)>>,
    /// The orchestrator policy violation of each channel's last harness reply (O.M4).
    violations: Mutex<HashMap<u64, crate::orchestrator::TurnViolations>>,
    /// Wait before the harness idle-timeout retry.
    idle_retry_delay: std::time::Duration,
    gates: Option<Arc<crate::gate::GateStore>>,
    /// Owner preferences (`SAENGHARNESS_PREFERENCE`); `None` = off.
    preferences: Option<Arc<crate::preference::Preferences>>,
    /// Repo goals (`SAENGHARNESS_GOAL`, the goal card); `None` = off.
    goals: Option<Arc<crate::goal::Goals>>,
    /// Post-turn sloppy scan + verify gate (`crate::post_turn`); `None` = the job consumer's
    /// verify-off fallback.
    post_check: Option<Arc<crate::post_turn::PostTurn>>,
    /// Per-thread token cap (`SAENGHARNESS_THREAD_TOKEN_CAP`); `None` = off.
    budget: Option<Arc<crate::budget::Budget>>,
    /// Billed tokens the job's last call reported, taken by `run_on` after the call.
    billed: Mutex<HashMap<String, i64>>,
    /// Per-turn usage rows (`docs/token-usage.md`); `None` = off.
    ledger: Option<Arc<crate::turn_usage::Ledger>>,
    /// The usage the (channel, job)'s last call reported, taken by `run_on` for the ledger.
    usage: Mutex<HashMap<(u64, String), crate::turn_usage::TurnUsage>>,
    /// The job's last ledger row as a `tokens` record, taken by the experience row.
    turn_tokens: Mutex<HashMap<String, serde_json::Value>>,
    /// The job's harness tokens + cost, taken by the job summary card.
    turn_stats: Mutex<HashMap<String, crate::turn_usage::TurnStats>>,
    /// The bot's own `http://127.0.0.1:<port>` (cc-api); `None` = `memory_api::endpoint()`.
    bot_url: Option<String>,
    /// Auto-learning after each turn's experience row; `None` = off.
    learning: Option<Arc<crate::learning::Learning>>,
    /// The skill library + per-thread pins, read for each experience row (v2 auto-improve).
    skills: Option<Arc<crate::skills::Skills>>,
    /// AI Lounge entries prefixed to agy prompts (`crate::lounge`); `None` = no prefix.
    lounge: Option<Arc<crate::lounge::Lounge>>,
    /// Raw (stdout, stderr) of `!eval` jobs (ids `eval…` / `calib…`), taken by
    /// [`Backends::take_job_logs`]: eval stats and the run-folder logs read them.
    job_logs: Mutex<HashMap<String, (String, String)>>,
    /// Takes each claude turn's rate-limit windows as the account's 5h/weekly usage
    /// (`UsageFetcher::record_turn`); `None` = off.
    rate_limits: Option<Arc<crate::claude::usage::UsageFetcher>>,
    /// The last OpenCode Go windows and when they were read (`opencode_usage`, a minute's cache).
    opencode_windows: Mutex<Option<(std::time::Instant, crate::opencode_usage::Windows)>>,
    /// The last Grok weekly window and when it was read (`grok_api::fetch_weekly`, a minute's
    /// cache; `None` inside = the billing answer had no weekly window).
    grok_weekly: Mutex<Option<(std::time::Instant, Option<crate::grok_api::Weekly>)>>,
    /// The last ChatGPT 5h/7d windows and when they were read (`chatgpt_api::fetch_limits`, a
    /// minute's cache; `None` inside = no usable answer).
    chatgpt_limits: Mutex<Option<(std::time::Instant, Option<crate::claude::usage::Limits>)>>,
    /// The last agy `/usage` answer per quota group (key = Claude/GPT group) and when it was
    /// read (`agy::usage::probe`, a minute's cache; `None` inside = no usable answer).
    agy_limits: Mutex<HashMap<bool, (std::time::Instant, Option<crate::claude::usage::Limits>)>>,
    /// Where the main harness turn's `approval_request` lines go (`approval_card::run_loop`);
    /// unset = no card, the harness times the request out.
    approvals:
        std::sync::OnceLock<tokio::sync::mpsc::UnboundedSender<crate::approval_card::Posting>>,
    /// Starts `agy acp` for a Gemini turn (production: [`crate::agy::acp::real_spawn`]).
    acp_spawn: Arc<crate::agy::acp::Spawn>,
    /// Starts `grok` for a Grok turn, `!grok login` and `!grok logout` (production:
    /// `spawn_program(Program::Grok)`).
    grok_spawn: Arc<crate::agy::acp::Spawn>,
    /// Starts `codex` for a ChatGPT turn, `!codex login` and `!codex logout` (production:
    /// `spawn_program(Program::Codex)`).
    codex_spawn: Arc<crate::agy::acp::Spawn>,
    /// The last `account/rateLimits/read` of a codex turn (the 5h / 7d bars of backend `codex`).
    codex_limits: Mutex<Option<crate::codex::app_server::RateLimits>>,
    /// Starts `claude` in SDK mode (`CLAUDE_TRANSPORT = "sdk"`; production:
    /// [`crate::claude::sdk::real_spawn`]).
    claude_sdk_spawn: Arc<crate::agy::acp::Spawn>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Backends {
    /// `SAENGHARNESS_KEEP_*` for a turn of `channel_id` running in `cwd` ([`crate::keeper::api`]);
    /// empty when the keeper is off. The thread's repo (pending repo) and its worktrees bound
    /// where a kept process may start.
    pub(crate) fn keep_env(&self, channel_id: u64, cwd: &Path) -> Vec<(String, String)> {
        let repo = self.d.sessions.load_pending_repo(channel_id);
        crate::keeper::api::turn_env(channel_id, cwd, repo.as_deref().map(Path::new), &self.d.exe)
    }

    pub fn new(deps: Deps) -> Self {
        Self {
            d: deps,
            chips: Mutex::default(),
            trips: Default::default(),
            invalidated: Mutex::default(),
            asks: Mutex::default(),
            sent_files: Mutex::default(),
            bsk_requests: Mutex::default(),
            wakeup_requests: Mutex::default(),
            violations: Mutex::default(),
            idle_retry_delay: crate::harness::IDLE_RETRY_DELAY,
            gates: None,
            preferences: None,
            goals: None,
            post_check: None,
            budget: None,
            billed: Mutex::default(),
            ledger: None,
            usage: Mutex::default(),
            turn_tokens: Mutex::default(),
            turn_stats: Mutex::default(),
            bot_url: None,
            learning: None,
            skills: None,
            lounge: None,
            job_logs: Mutex::default(),
            rate_limits: None,
            opencode_windows: Mutex::default(),
            grok_weekly: Mutex::default(),
            chatgpt_limits: Mutex::default(),
            agy_limits: Mutex::default(),
            approvals: std::sync::OnceLock::new(),
            acp_spawn: crate::agy::acp::real_spawn(),
            grok_spawn: crate::agy::acp::spawn_program(common::process::Program::Grok),
            codex_spawn: crate::agy::acp::spawn_program(common::process::Program::Codex),
            codex_limits: Mutex::default(),
            claude_sdk_spawn: crate::claude::sdk::real_spawn(),
        }
    }

    /// Replaces the `claude` SDK-mode spawn (tests drive a scripted CLI).
    pub fn with_claude_sdk_spawn(mut self, spawn: Arc<crate::agy::acp::Spawn>) -> Self {
        self.claude_sdk_spawn = spawn;
        self
    }

    /// Replaces the `agy acp` spawn (tests drive a scripted agent).
    pub fn with_acp_spawn(mut self, spawn: Arc<crate::agy::acp::Spawn>) -> Self {
        self.acp_spawn = spawn;
        self
    }

    /// Replaces the `grok` spawn (tests drive a scripted agent / CLI).
    pub fn with_grok_spawn(mut self, spawn: Arc<crate::agy::acp::Spawn>) -> Self {
        self.grok_spawn = spawn;
        self
    }

    /// Replaces the `codex` spawn (tests drive a scripted app-server / CLI).
    pub fn with_codex_spawn(mut self, spawn: Arc<crate::agy::acp::Spawn>) -> Self {
        self.codex_spawn = spawn;
        self
    }

    /// What `!codex login` / `!codex logout` launch: the same exe, `-c` overrides and env as a
    /// turn, cwd = home.
    pub fn codex_login(&self) -> crate::codex::login::Login {
        let codex = crate::codex::CodexSettings::from_settings(&self.d.settings);
        let launch = crate::agy::acp::Launch {
            inputs: self.inputs(),
            args: Vec::new(),
            cwd: self.d.home.clone(),
            env: crate::codex::child_env(crate::runner::cli_env(
                std::env::vars(),
                &[],
                &crate::agy::run::tool_dirs_from_env(),
                self.show_tool_consoles(),
            )),
            show_tool_consoles: self.show_tool_consoles(),
            job_id: None,
        };
        crate::codex::login::Login::new(
            launch,
            codex.overrides,
            self.codex_spawn.clone(),
            crate::codex::login::Waits::new(codex.login_timeout_s),
        )
    }

    /// What `!grok login` / `!grok logout` launch: the same exe and env as a turn, cwd = home.
    pub fn grok_login(&self) -> crate::grok::login::Login {
        let grok = crate::grok::GrokSettings::from_settings(&self.d.settings);
        let launch = crate::agy::acp::Launch {
            inputs: self.inputs(),
            args: Vec::new(),
            cwd: self.d.home.clone(),
            env: crate::runner::cli_env(
                std::env::vars(),
                &[],
                &crate::agy::run::tool_dirs_from_env(),
                self.show_tool_consoles(),
            ),
            show_tool_consoles: self.show_tool_consoles(),
            job_id: None,
        };
        crate::grok::login::Login::new(
            launch,
            self.grok_spawn.clone(),
            crate::grok::login::Waits::new(grok.login_timeout_s),
        )
    }

    /// What `!agy login` launches: the same exe, env and cwd root as a turn.
    pub fn agy_login(&self, waits: crate::agy::login::Waits) -> crate::agy::login::Login {
        let launch = crate::agy::acp::Launch {
            inputs: self.inputs(),
            args: Vec::new(),
            cwd: self.d.home.clone(),
            env: crate::runner::cli_env(
                std::env::vars(),
                &[],
                &crate::agy::run::tool_dirs_from_env(),
                self.show_tool_consoles(),
            ),
            show_tool_consoles: self.show_tool_consoles(),
            job_id: None,
        };
        crate::agy::login::Login::new(launch, self.acp_spawn.clone(), waits)
    }

    /// The approval card poster's sink (boot sets it once).
    pub fn set_approval_sink(
        &self,
        sink: tokio::sync::mpsc::UnboundedSender<crate::approval_card::Posting>,
    ) {
        if self.approvals.set(sink).is_err() {
            tracing::warn!(reason = "already set", "approval: sink not replaced");
        }
    }

    /// A run hook for the main turn of thread `channel_id` in `session`; `None` = no sink.
    fn approval_watch(
        &self,
        session: &Path,
        channel_id: u64,
    ) -> Option<crate::approval_card::Watch> {
        let sink = self.approvals.get()?.clone();
        Some(crate::approval_card::Watch::new(
            session.to_path_buf(),
            channel_id,
            sink,
        ))
    }

    /// Records each claude turn's 5h/weekly usage into the shared usage cache.
    pub fn with_rate_limits(mut self, fetcher: Arc<crate::claude::usage::UsageFetcher>) -> Self {
        self.rate_limits = Some(fetcher);
        self
    }

    /// Drafts skills from repeated failures/wins after each turn (`docs/learning.md`).
    pub fn with_learning(mut self, learning: Arc<crate::learning::Learning>) -> Self {
        self.learning = Some(learning);
        self
    }

    pub fn learning(&self) -> Option<Arc<crate::learning::Learning>> {
        self.learning.clone()
    }

    /// The skill store whose per-thread pins each experience row records (ROADMAP §4 v2).
    pub fn with_skills(mut self, skills: Arc<crate::skills::Skills>) -> Self {
        self.skills = Some(skills);
        self
    }

    /// `channel`'s pinned skills (`Skills::active`); `None` = no skill store wired. Blocking.
    pub fn active_skills(&self, channel: u64) -> Option<Vec<String>> {
        self.skills.as_ref().map(|s| s.active(channel))
    }

    /// The skill list the skill hint ranks (`Library::list`, docs/skill-hint.md); `None` = hint
    /// off (`[saengharness] skill_hint`) or no skill store wired. Blocking (reads `<data>/skills`).
    pub fn skill_hint_skills(&self) -> Option<Vec<(String, String)>> {
        let setting = self.d.settings.str(keys::SAENGHARNESS_SKILL_HINT);
        if common::config::FALSY.contains(&setting.trim().to_lowercase().as_str()) {
            return None;
        }
        self.skills.as_ref().map(|s| s.library.list())
    }

    /// Overrides the bot URL a cc-api provider is matched against (tests: no memory API runs).
    pub fn with_bot_url(mut self, url: &str) -> Self {
        self.bot_url = Some(url.to_string());
        self
    }

    /// Whether the resolved harness provider is this bot's cc-api (the turn bills a Claude
    /// account): the one test the turn's thread key and the badge's account part share.
    fn on_cc_api(&self, resolved: &crate::profiles::Resolved) -> bool {
        self.bot_url
            .as_deref()
            .or(crate::memory_api::endpoint().map(|e| e.url.as_str()))
            .is_some_and(|url| crate::cc_api::serves(&resolved.provider.base_url, url))
    }

    /// Whether the resolved harness provider is this bot's grok-api (the one Grok CLI login; the
    /// thread key is attribution only, as on agy-api).
    fn on_grok_api(&self, resolved: &crate::profiles::Resolved) -> bool {
        self.bot_url
            .as_deref()
            .or(crate::memory_api::endpoint().map(|e| e.url.as_str()))
            .is_some_and(|url| crate::grok_api::serves(&resolved.provider.base_url, url))
    }

    /// Whether the resolved harness provider is this bot's chatgpt-api (the one Codex CLI login;
    /// the thread key is the upstream prompt-cache key and the log's attribution).
    fn on_chatgpt_api(&self, resolved: &crate::profiles::Resolved) -> bool {
        self.bot_url
            .as_deref()
            .or(crate::memory_api::endpoint().map(|e| e.url.as_str()))
            .is_some_and(|url| crate::chatgpt_api::serves(&resolved.provider.base_url, url))
    }

    /// Whether the resolved harness provider is this bot's ge-web route (the signed-in GE tab;
    /// the thread key is attribution only).
    fn on_ge_web(&self, resolved: &crate::profiles::Resolved) -> bool {
        self.bot_url
            .as_deref()
            .or(crate::memory_api::endpoint().map(|e| e.url.as_str()))
            .is_some_and(|url| crate::ge_web::route::serves(&resolved.provider.base_url, url))
    }

    /// Whether a new thread off `channel_id` on `backend` resolves to the ge-web provider (the
    /// thread-open readiness check, docs/ge-web.md#thread-open-check).
    pub fn new_thread_on_ge_web(&self, backend: &str, channel_id: u64) -> bool {
        match self.d.models.backend_profile(backend, None) {
            Some(Ok(r)) => self.on_ge_web(&r),
            Some(Err(error)) => {
                tracing::warn!(op = "ge_web.ready", channel = channel_id, backend, %error, next = "no GE check", "backend: new thread profile unresolved");
                false
            }
            None => false,
        }
    }

    /// Whether the turn reaches a local endpoint: it gets the thread key (`profile_env`).
    fn on_own_api(&self, resolved: &crate::profiles::Resolved) -> bool {
        self.on_cc_api(resolved)
            || self.on_grok_api(resolved)
            || self.on_chatgpt_api(resolved)
            || self.on_ge_web(resolved)
    }

    /// The Claude account a harness cc turn on `channel_id` bills (the cc-api's `thread_dir`
    /// without pinning: the pin, else what a first request would pin); `None` = not on cc-api.
    fn cc_account(&self, backend: &str, channel_id: u64) -> Option<String> {
        match self.d.models.backend_profile(backend, Some(channel_id)) {
            Some(Ok(r)) if self.on_cc_api(&r) => {
                Some(self.d.models.claude.accounts().thread_account(channel_id))
            }
            _ => None,
        }
    }

    // ponytail: a run whose job never posts a header (kanban, eval) leaves its entry,
    // ~60 B each, as `turn_tokens` does; evict by age if it grows.
    fn stash_turn_stats(&self, job_id: &str, stats: Option<crate::turn_usage::TurnStats>) {
        if let Some(stats) = stats.filter(|_| !job_id.is_empty()) {
            lock(&self.turn_stats).insert(job_id.to_string(), stats);
        }
    }

    /// The job's tokens + cost (emptied); `None` = not a harness turn or no usage.
    pub fn take_turn_stats(&self, job_id: &str) -> Option<crate::turn_usage::TurnStats> {
        lock(&self.turn_stats).remove(job_id)
    }

    /// Checks the per-thread token cap before every turn and adds the turn's billed tokens.
    pub fn with_budget(mut self, budget: Arc<crate::budget::Budget>) -> Self {
        self.budget = Some(budget);
        self
    }

    /// Writes one `turn_usage` row per turn that ran.
    pub fn with_ledger(mut self, ledger: Arc<crate::turn_usage::Ledger>) -> Self {
        self.ledger = Some(ledger);
        self
    }

    /// The turn-usage ledger, when wired (tests run without): the progress card prices its
    /// live usage with the same table the header badge costs at.
    pub fn ledger(&self) -> Option<Arc<crate::turn_usage::Ledger>> {
        self.ledger.clone()
    }

    /// The owner gate store the job consumer applies `SAENGHARNESS_GATE` markers to.
    pub fn with_gates(mut self, gates: Arc<crate::gate::GateStore>) -> Self {
        self.gates = Some(gates);
        self
    }

    pub fn gates(&self) -> Option<Arc<crate::gate::GateStore>> {
        self.gates.clone()
    }

    /// Stores `SAENGHARNESS_PREFERENCE` markers in `prefs` and posts their cards.
    pub fn with_preferences(mut self, prefs: Option<Arc<crate::preference::Preferences>>) -> Self {
        self.preferences = prefs;
        self
    }

    /// The owner preference store, when wired.
    pub fn preferences(&self) -> Option<Arc<crate::preference::Preferences>> {
        self.preferences.clone()
    }

    /// Injects the repo goal block each turn, applies `SAENGHARNESS_GOAL` markers, posts the card.
    pub fn with_goals(mut self, goals: Option<Arc<crate::goal::Goals>>) -> Self {
        self.goals = goals;
        self
    }

    /// agy prompts open with the recent lounge entries (docs/lounge.md).
    pub fn with_lounge(mut self, lounge: Arc<crate::lounge::Lounge>) -> Self {
        self.lounge = Some(lounge);
        self
    }

    /// The lounge / scheduled-task store; `None` = off.
    pub fn lounge(&self) -> Option<Arc<crate::lounge::Lounge>> {
        self.lounge.clone()
    }

    /// The agy prompt's lounge context: the last [`crate::agy::LOUNGE_CONTEXT_LIMIT`] entries.
    pub(crate) fn lounge_context(&self) -> Vec<serde_json::Value> {
        self.lounge
            .as_ref()
            .map(|l| l.recent(crate::agy::LOUNGE_CONTEXT_LIMIT))
            // silent-ok: Option: no lounge wired means no context
            .unwrap_or_default()
    }

    /// The repo goal store, when wired.
    pub fn goals(&self) -> Option<Arc<crate::goal::Goals>> {
        self.goals.clone()
    }

    /// The static blocks `Jobs` appended to this channel's turn, `(name, text)` (design
    /// prompt-injections step 2): the marker contracts of `Goals::turn_parts` (never the goal
    /// state), the owner-email line, the keeper hint and, off Anvil, the `<send_file>` hint.
    /// Rebuilt the way `jobs.rs` `run_job` builds them; one absent from the prompt is skipped
    /// by `dedupe_inject`. Blocking (git for the repo key, the DB).
    pub(crate) fn turn_inject_blocks(
        &self,
        backend: &str,
        channel_id: u64,
    ) -> Vec<(&'static str, String)> {
        let repo = self.d.sessions.load_pending_repo(channel_id);
        let mut blocks = Vec::new();
        if let Some(goals) = &self.goals {
            let key = crate::memory_ui::project_of(repo.as_deref());
            let (_, contracts) = goals.turn_parts(
                key.as_deref(),
                channel_id,
                self.gates.as_deref(),
                self.preferences.as_deref(),
            );
            blocks.push(("goal_contracts", contracts));
        }
        if let Some(repo) = &repo {
            let owner = self
                .d
                .sessions
                .with_db(|c| crate::owner_emails::load(c, repo));
            if let Some(line) = crate::owner_emails::prompt_line(&owner) {
                blocks.push(("owner_emails", line));
            }
        }
        if let Some(line) = crate::keeper::api::prompt_line(crate::keeper::api::service().is_some())
        {
            blocks.push(("keeper", line.to_owned()));
        }
        if crate::harness::backend_profile(backend).is_none() {
            blocks.push(("send_file", common::send_file::PROMPT_LINE.to_owned()));
        }
        blocks
    }

    /// The post-turn check the job consumer starts after a done turn in a repo.
    pub fn with_post_check(mut self, post: Arc<crate::post_turn::PostTurn>) -> Self {
        self.post_check = Some(post);
        self
    }

    pub fn post_check(&self) -> Option<Arc<crate::post_turn::PostTurn>> {
        self.post_check.clone()
    }

    /// The harness idle-timeout retry waits `delay` instead of [`crate::harness::IDLE_RETRY_DELAY`]
    /// (tests: zero).
    pub fn with_idle_retry_delay(mut self, delay: std::time::Duration) -> Self {
        self.idle_retry_delay = delay;
        self
    }

    /// The ask_user events of the channel's last harness reply (emptied).
    pub fn take_asks(&self, channel_id: u64) -> Vec<serde_json::Value> {
        // silent-ok: HashMap remove: no entry means no asks
        lock(&self.asks).remove(&channel_id).unwrap_or_default()
    }

    /// One turn of `backend` for `channel_id`; returns the reply text (errors included).
    /// `job_id` "" = no job phase / snapshot / trip.
    pub fn run(&self, backend: &str, prompt: &str, channel_id: u64, job_id: &str) -> String {
        self.run_on(backend, prompt, channel_id, job_id, None)
    }

    /// [`Self::run`]; `account` Some = claude runs on that account dir, not the thread's.
    fn run_on(
        &self,
        backend: &str,
        prompt: &str,
        channel_id: u64,
        job_id: &str,
        account: Option<&str>,
    ) -> String {
        tracing::info!(
            backend,
            channel = channel_id,
            job = job_id,
            forced_account = %account.map_or_else(|| "-".to_string(), crate::claude::profile::account_tag),
            len = prompt.chars().count(),
            preview = %log_preview(prompt),
            "backend: run start"
        );
        // A caller holding an old `harness` key (a row the backfill missed) runs as `anvil`.
        let canonical = crate::harness::canonical_key(backend);
        let backend = canonical.as_str();
        if !BACKENDS.contains(&backend) && crate::harness::backend_profile(backend).is_none() {
            tracing::warn!(
                backend,
                channel = channel_id,
                job = job_id,
                outcome = "skipped",
                reason = "retired or unknown backend key",
                "backend: run refused"
            );
            let left = crate::backend_taxonomy::keys_line();
            return t!(
                th: format!(
                    "❌ backend `{backend}` ถูกถอดออกจาก Saengharness แล้ว — เหลือ {left}; พิมพ์ `!backend <ชื่อ>` เลือกใหม่"
                ),
                en: format!(
                    "❌ backend `{backend}` was removed from Saengharness — left: {left}; type `!backend <name>` to pick again"
                )
            );
        }
        if let Some(refusal) = self.budget.as_ref().and_then(|b| b.check(channel_id)) {
            tracing::info!(
                backend,
                channel = channel_id,
                job = job_id,
                outcome = "skipped",
                reason = "thread at its token cap",
                "backend: run refused"
            );
            return refusal;
        }
        lock(&self.billed).remove(job_id);
        lock(&self.usage).remove(&(channel_id, job_id.to_string()));
        let started = std::time::Instant::now();
        self.d.phases.backend_started(job_id, label(backend));
        let raw = if backend == crate::model_resolve::CLAUDE {
            let raw = self.run_claude(prompt, channel_id, job_id, account);
            // `/clear` starts a new session on purpose: the thread name must follow it, or the
            // sync pins the old id back and the next turn resumes the dropped context (L3.7).
            if prompt.trim() == "/clear" {
                tracing::info!(
                    channel = channel_id,
                    job = job_id,
                    reason = "/clear ran; the thread name follows the new id",
                    "claude: session invalidated"
                );
                lock(&self.invalidated).insert(channel_id);
            }
            raw
        } else if let Some(profile) = crate::harness::backend_profile(backend) {
            self.run_harness(backend, profile, prompt, channel_id, job_id)
        } else if backend == crate::model_resolve::GROK {
            self.run_grok_turn(prompt, channel_id, job_id)
        } else if backend == crate::model_resolve::CODEX {
            self.run_codex_turn(prompt, channel_id, job_id)
        } else {
            self.run_agy(prompt, channel_id, job_id)
        };
        if let Some(b) = &self.budget
            && let Some(billed) = lock(&self.billed).remove(job_id)
            && !job_id.is_empty()
        {
            b.account(channel_id, billed);
        }
        let result = auth_hint(&raw, backend);
        if result.len() != raw.len() {
            tracing::info!(
                backend,
                channel = channel_id,
                job = job_id,
                reason = "error result looks like a login / API key failure",
                "backend: auth hint added"
            );
        }
        let error = is_error_result(&result);
        self.record_usage(backend, channel_id, job_id, started.elapsed(), error);
        self.d.phases.backend_finished(job_id, error);
        tracing::info!(
            backend,
            channel = channel_id,
            job = job_id,
            ms = started.elapsed().as_millis() as u64,
            outcome = if error { "error" } else { "ok" },
            len = result.chars().count(),
            preview = %if error { log_preview(&result) } else { String::new() },
            "backend: run done"
        );
        result
    }

    /// Remember the billed tokens the job's call reported (budget on, job set).
    fn stash_billed(&self, job_id: &str, billed: i64) {
        if self.budget.is_some() && !job_id.is_empty() && billed > 0 {
            lock(&self.billed).insert(job_id.to_string(), billed);
        }
    }

    /// Remember the usage the (channel, job)'s call reported (ledger on).
    fn stash_usage(&self, channel_id: u64, job_id: &str, usage: crate::turn_usage::TurnUsage) {
        if self.ledger.is_some() {
            lock(&self.usage).insert((channel_id, job_id.to_string()), usage);
        }
    }

    /// The turn's `turn_usage` row: the stashed usage (none = zero tokens), the model the
    /// backend reported else the thread's pick (harness: the profile's model id, the price key).
    fn record_usage(
        &self,
        backend: &str,
        channel_id: u64,
        job_id: &str,
        elapsed: std::time::Duration,
        error: bool,
    ) {
        let Some(ledger) = &self.ledger else {
            return;
        };
        let usage = lock(&self.usage)
            .remove(&(channel_id, job_id.to_string()))
            // silent-ok: HashMap remove: a backend that reported no usage counts zero tokens
            .unwrap_or_default();
        let (pick, effort, account, provider) =
            match self.d.models.backend_profile(backend, Some(channel_id)) {
                Some(Ok(r)) => (
                    Some(r.profile.model),
                    r.profile.effort,
                    None,
                    Some(r.profile.provider),
                ),
                _ => {
                    let (model, effort, account) = self.badge_pick(backend, channel_id);
                    (model, effort, account, None)
                }
            };
        let model = usage.model.clone().or(pick);
        let repo = self
            .d
            .sessions
            .load_pending_repo(channel_id)
            .map(|r| claude_env::repo_project(Some(std::path::Path::new(&r))))
            .filter(|key| !key.is_empty());
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs() as i64);
        let row = crate::turn_usage::Row {
            ts,
            channel_id,
            job_id: job_id.to_string(),
            backend: backend.to_string(),
            cost_usd: usage.cost(ledger.prices(), provider.as_deref(), model.as_deref()),
            model,
            effort,
            account,
            repo,
            tokens: usage.tokens,
            reasoning: usage.reasoning,
            calls: usage.calls,
            ms: elapsed.as_millis() as u64,
            status: if error { "error" } else { "ok" }.to_string(),
        };
        ledger.record(&row);
        ledger.record_lines(ts, channel_id, job_id, &usage.lines);
        if !job_id.is_empty() {
            lock(&self.turn_tokens).insert(job_id.to_string(), row.token_record());
        }
        // Harness: turn + thread USD for the summary card; unpriced model = no cost line.
        if let (Some(cost), Some(stats)) = (row.cost_usd, lock(&self.turn_stats).get_mut(job_id)) {
            stats.cost = Some((cost, ledger.thread_cost(channel_id)));
        }
    }

    /// The job's last turn as a `tokens` record (emptied); `Null` = no ledger or no turn.
    pub fn take_turn_tokens(&self, job_id: &str) -> serde_json::Value {
        // silent-ok: HashMap remove: no ledger row means no token record
        lock(&self.turn_tokens).remove(job_id).unwrap_or_default()
    }

    /// The `send_file` uploads of the channel's last reply (emptied).
    pub fn take_sent_files(&self, channel_id: u64) -> Vec<(String, String)> {
        lock(&self.sent_files)
            .remove(&channel_id)
            .unwrap_or_default() // silent-ok: HashMap remove: no entry means no files
    }

    /// The follow-up chips of the channel's last reply (emptied).
    pub fn take_followups(&self, channel_id: u64) -> Vec<FollowupChip> {
        // silent-ok: HashMap remove: no entry means no chips
        lock(&self.chips).remove(&channel_id).unwrap_or_default()
    }

    /// The watchdog trip that ended the job's run, with the run's tails; post
    /// `watch::trip_notice` and the self-repair card with it.
    pub fn take_trip(&self, job_id: &str) -> Option<crate::self_repair::Tripped> {
        self.trips.pop(job_id)
    }

    /// The (model, effort, masked account label) this thread's next run on `backend` gets, read
    /// without pinning; the job badge shows it. Account = claude, or harness on the cc-api: the
    /// Claude account the turn bills.
    pub fn badge_pick(
        &self,
        backend: &str,
        channel_id: u64,
    ) -> (Option<String>, Option<String>, Option<String>) {
        // A harness thread shows its profile (the turn's resolver), as `!model` does.
        if let Some(Ok(r)) = self.d.models.backend_profile(backend, Some(channel_id)) {
            return self.profile_pick(&r, channel_id);
        }
        let pick = self.d.models.resolve(backend, channel_id, false, None);
        let account = pick
            .account
            .filter(|_| backend == crate::model_resolve::CLAUDE)
            .map(|dir| self.masked_account(&dir));
        (pick.model, pick.effort, account)
    }

    /// The badge parts of a resolved harness profile on `channel_id`: its label, effort and, on
    /// the cc endpoint, the masked account the thread bills.
    fn profile_pick(
        &self,
        r: &crate::profiles::Resolved,
        channel_id: u64,
    ) -> (Option<String>, Option<String>, Option<String>) {
        let account = self.on_cc_api(r).then(|| {
            self.masked_account(&self.d.models.claude.accounts().thread_account(channel_id))
        });
        (
            Some(crate::profiles::label(r)),
            r.profile.effort.clone(),
            account,
        )
    }

    fn masked_account(&self, dir: &str) -> String {
        crate::claude::account_ui::mask_email(&self.d.accounts.account_label(dir))
    }

    /// The ⏳ card head of a harness sub agent on profile `name` in `channel_id` (owner
    /// 2026-11-24): the profile as the child runs it ([`crate::profiles::sub_agent_profile`] at
    /// `effort`, its `agent.json` `effort`, when present; else the profile's own), its badge parts
    /// and its meter ([`Self::card_meter`] of `anvil:<name>`). `None` = no such profile or an
    /// unreadable file. Blocking (the Go probe).
    pub fn sub_agent_head(
        &self,
        name: &str,
        effort: Option<&str>,
        channel_id: u64,
    ) -> Option<crate::live_progress::sub_agents::Head> {
        let catalog = match common::config::profiles::read(self.d.settings.config_file()) {
            Ok(catalog) => catalog,
            Err(error) => {
                tracing::warn!(
                    channel = channel_id,
                    profile = name,
                    %error,
                    fallback = "the run's model id",
                    "progress: sub-agent profile unreadable"
                );
                return None;
            }
        };
        let r = crate::profiles::sub_agent_profile(&catalog, name)
            .map(|r| crate::profiles::with_effort(r, effort))?;
        let (model, effort, account) = self.profile_pick(&r, channel_id);
        Some(crate::live_progress::sub_agents::Head {
            summary: crate::jobs::summary::Summary {
                backend: ANVIL.to_owned(),
                model,
                effort,
                account,
                ..Default::default()
            },
            meter: Some(self.card_meter(&format!("{ANVIL}:{name}"), channel_id)),
        })
    }

    /// The ⏳ card's meter for a harness turn on `channel_id` (owner, 2026-10-30): priced by the
    /// profile's model id (the ledger's price key; the badge label `Claude · Opus 5.5` matches
    /// no exact-only row), the thread's recorded total, and on the cc endpoint the billed
    /// account's 5h/7d from the shared usage cache (never fetched here: the cc endpoint records
    /// each response's rate-limit headers into it). An OpenCode Go thread's bars are its
    /// 5h/7d/1m windows read once here ([`Self::opencode_windows`], owner 2026-11-12 answer A: a
    /// snapshot at job start, the summary card re-reads at the end). Blocking: the Go probe
    /// waits up to 5 s, so a job calls this off the reactor.
    pub fn card_meter(&self, backend: &str, channel_id: u64) -> crate::live_progress::CardMeter {
        let (provider, model) = match self.d.models.backend_profile(backend, Some(channel_id)) {
            Some(Ok(r)) => (Some(r.profile.provider), Some(r.profile.model)),
            _ => (None, self.badge_pick(backend, channel_id).0),
        };
        let ledger = self.ledger.clone();
        let thread_before = ledger.as_ref().map_or(0.0, |l| l.thread_cost(channel_id));
        let cost: Arc<crate::live_progress::CardCost> =
            Arc::new(move |u: &crate::live_progress::CardUsage| {
                let pricing = ledger
                    .as_ref()?
                    .prices()
                    .price_for(provider.as_deref(), model.as_deref()?)?;
                Some(common::usage::cost::cost_usd(
                    &common::usage::cost::Tokens {
                        input: u.input,
                        output: u.output,
                        cache_read: u.cache_read,
                        cache_write_5m: u.cache_write,
                        ..common::usage::cost::Tokens::default()
                    },
                    &pricing,
                ))
            });
        let (fetcher, dir) = (
            self.rate_limits.clone(),
            self.cc_account(backend, channel_id),
        );
        let opencode = self
            .opencode_limits(backend, channel_id)
            .or_else(|| self.grok_limits(backend, channel_id))
            .or_else(|| self.chatgpt_limits(backend, channel_id))
            .or_else(|| self.agy_limits(backend, channel_id))
            .or_else(|| self.codex_limits(backend));
        let usage: Arc<dyn Fn() -> Option<crate::claude::usage::Limits> + Send + Sync> =
            Arc::new(move || {
                if opencode.is_some() {
                    return opencode.clone();
                }
                let token = crate::claude::usage::oauth_token(dir.as_deref()?)?;
                let data = fetcher.as_ref()?.last_known(&token).0?;
                crate::claude::usage::limits(&data)
            });
        crate::live_progress::CardMeter {
            cost,
            thread_before,
            usage,
        }
    }

    /// 5h / weekly use of the Claude account the thread's turn billed (claude, or harness on the
    /// cc-api), read after the turn; None for other backends or without usage data. Blocking.
    /// The OpenCode Go windows of `backend`'s profile: the gateway's `GET <base>/usage` first
    /// (a `404` or junk falls through), else this bot's ledger over
    /// `[saengharness] opencode_allowance_usd`. `None` = not an OpenCode Go thread. Blocking, cached
    /// for a minute: the progress card reads it on every tick.
    pub fn opencode_windows(
        &self,
        backend: &str,
        channel_id: u64,
    ) -> Option<crate::opencode_usage::Windows> {
        let resolved = match self.d.models.backend_profile(backend, Some(channel_id))? {
            Ok(resolved) => resolved,
            Err(error) => {
                // silent-ok: an unreadable profile is already logged by the model resolver
                let _ = error;
                return None;
            }
        };
        if resolved.provider.name != crate::opencode_go::PROVIDER {
            return None;
        }
        {
            let cache = lock(&self.opencode_windows);
            if let Some((at, windows)) = *cache
                && at.elapsed() < OPENCODE_PROBE_TTL
            {
                return Some(windows);
            }
        }
        let windows = crate::opencode_usage::merge(
            crate::opencode_usage::endpoint(&resolved.provider.base_url)
                .and_then(|url| self.opencode_probe(&url, &resolved.provider.api_key)),
            self.opencode_ledger(&resolved.profile.model),
        );
        if let Some(windows) = windows {
            tracing::info!(
                backend,
                channel = channel_id,
                five_hour = windows.five_hour,
                seven_day = windows.seven_day,
                month = windows.month,
                resets = ?windows.resets,
                "opencode-usage: windows resolved"
            );
            *lock(&self.opencode_windows) = Some((std::time::Instant::now(), windows));
        }
        windows
    }

    /// [`Self::opencode_windows`] as the card's [`crate::claude::usage::Limits`]: what the ⏳
    /// card's meter and the summary card's `usage_limits` both render.
    fn opencode_limits(
        &self,
        backend: &str,
        channel_id: u64,
    ) -> Option<crate::claude::usage::Limits> {
        let windows = self.opencode_windows(backend, channel_id)?;
        Some(crate::claude::usage::Limits {
            five_hour: windows.five_hour,
            seven_day: windows.seven_day,
            month: windows.month,
            scoped: None,
            resets: windows.resets,
        })
    }

    /// `GET <url>` on a plain thread: [`crate::opencode_usage::fetch`] needs the async client,
    /// and this path already runs off the reactor.
    fn opencode_probe(&self, url: &str, key: &str) -> Option<crate::opencode_usage::Windows> {
        let handle = match tokio::runtime::Handle::try_current() {
            Ok(handle) => handle,
            Err(error) => {
                tracing::info!(%error, "opencode-usage: no async runtime, ledger bars only");
                return None;
            }
        };
        let (url, key) = (url.to_owned(), key.to_owned());
        std::thread::spawn(move || handle.block_on(crate::opencode_usage::fetch(&url, &key)))
            .join()
            .ok()
            .flatten()
    }

    /// The Grok (Subscription) bars of `backend`'s profile: `📅 7d` + its reset from the bot's
    /// `GET /grok/v1/usage` (owner 2026-11-19: the plan reports a weekly window only, so no 5h
    /// and no 1m bar). `None` = not a grok-api thread or no weekly answer. Blocking, cached for
    /// [`OPENCODE_PROBE_TTL`].
    pub fn grok_limits(
        &self,
        backend: &str,
        channel_id: u64,
    ) -> Option<crate::claude::usage::Limits> {
        let resolved = match self.d.models.backend_profile(backend, Some(channel_id))? {
            Ok(resolved) => resolved,
            Err(error) => {
                // silent-ok: an unreadable profile is already logged by the model resolver
                let _ = error;
                return None;
            }
        };
        if !self.on_grok_api(&resolved) {
            return None;
        }
        let cached = *lock(&self.grok_weekly);
        let weekly = match cached {
            Some((at, weekly)) if at.elapsed() < OPENCODE_PROBE_TTL => weekly,
            _ => {
                let weekly = Self::grok_probe(&resolved.provider.base_url);
                tracing::info!(
                    backend,
                    channel = channel_id,
                    weekly = ?weekly,
                    "grok-usage: weekly window resolved"
                );
                *lock(&self.grok_weekly) = Some((std::time::Instant::now(), weekly));
                weekly
            }
        }?;
        Some(crate::claude::usage::Limits {
            seven_day: Some(weekly.percent),
            resets: crate::claude::usage::Resets {
                seven_day: weekly.reset,
                ..Default::default()
            },
            ..Default::default()
        })
    }

    /// [`crate::grok_api::fetch_weekly`] on a plain thread, as [`Self::opencode_probe`] does.
    fn grok_probe(base_url: &str) -> Option<crate::grok_api::Weekly> {
        let handle = match tokio::runtime::Handle::try_current() {
            Ok(handle) => handle,
            Err(error) => {
                tracing::info!(%error, "grok-usage: no async runtime, no weekly bar");
                return None;
            }
        };
        let url = base_url.to_owned();
        std::thread::spawn(move || handle.block_on(crate::grok_api::fetch_weekly(&url)))
            .join()
            .ok()
            .flatten()
    }

    /// The ChatGPT (Subscription) bars of `backend`'s profile: `5h` + `📅 7d`, each with its
    /// reset, from the bot's `GET /chatgpt/v1/usage` (upstream `wham/usage`, owner 2026-11-19).
    /// `None` = not a chatgpt-api thread or no usable answer. Blocking, cached for
    /// [`OPENCODE_PROBE_TTL`].
    pub fn chatgpt_limits(
        &self,
        backend: &str,
        channel_id: u64,
    ) -> Option<crate::claude::usage::Limits> {
        let resolved = match self.d.models.backend_profile(backend, Some(channel_id))? {
            Ok(resolved) => resolved,
            Err(error) => {
                // silent-ok: an unreadable profile is already logged by the model resolver
                let _ = error;
                return None;
            }
        };
        if !self.on_chatgpt_api(&resolved) {
            return None;
        }
        let cached = lock(&self.chatgpt_limits).clone();
        match cached {
            Some((at, limits)) if at.elapsed() < OPENCODE_PROBE_TTL => limits,
            _ => {
                let url = resolved.provider.base_url.clone();
                let limits = Self::off_reactor("chatgpt-usage", move |handle| {
                    handle.block_on(crate::chatgpt_api::fetch_limits(&url))
                });
                tracing::info!(
                    backend,
                    channel = channel_id,
                    limits = ?limits,
                    "chatgpt-usage: windows resolved"
                );
                *lock(&self.chatgpt_limits) = Some((std::time::Instant::now(), limits.clone()));
                limits
            }
        }
    }

    /// The agy thread's 5h / 7d bars from `agy -p /usage` ([`crate::agy::usage`]). `None` = not
    /// an agy thread, probing stopped, or no usable answer. Blocking (the probe waits up to 30 s),
    /// cached for [`OPENCODE_PROBE_TTL`]; never runs for another backend.
    pub fn agy_limits(
        &self,
        backend: &str,
        channel_id: u64,
    ) -> Option<crate::claude::usage::Limits> {
        if backend != crate::model_resolve::AGY {
            return None;
        }
        let model = self
            .d
            .models
            .resolve(backend, channel_id, false, None)
            .model;
        let third_party = crate::agy::usage::is_third_party(model.as_deref());
        if let Some((at, limits)) = lock(&self.agy_limits).get(&third_party)
            && at.elapsed() < OPENCODE_PROBE_TTL
        {
            return limits.clone();
        }
        let command = self.inputs().agy_command.unwrap_or_else(|| "agy".into());
        let limits = crate::agy::usage::probe(std::path::Path::new(&command), third_party);
        lock(&self.agy_limits).insert(third_party, (std::time::Instant::now(), limits.clone()));
        limits
    }

    /// `work` on a plain thread with the current runtime's handle (the async usage fetchers need
    /// the reactor and this path already runs off it). No runtime = `None` with an INFO line.
    fn off_reactor<T: Send + 'static>(
        what: &'static str,
        work: impl FnOnce(tokio::runtime::Handle) -> Option<T> + Send + 'static,
    ) -> Option<T> {
        let handle = match tokio::runtime::Handle::try_current() {
            Ok(handle) => handle,
            Err(error) => {
                tracing::info!(%error, what, "usage: no async runtime, no bars");
                return None;
            }
        };
        std::thread::spawn(move || work(handle))
            .join()
            .ok()
            .flatten()
    }

    /// The ledger fallback: what this model's turns cost inside each window.
    fn opencode_ledger(&self, model: &str) -> Option<crate::opencode_usage::Windows> {
        let ledger = self.ledger.as_ref()?;
        let now = chrono::Utc::now().timestamp();
        let rows: Vec<(i64, f64)> = ledger
            .rows(now - 30 * 86_400)
            .into_iter()
            .filter(|row| row.status == "ok" && row.model.as_deref() == Some(model))
            .filter_map(|row| row.cost_usd.map(|usd| (row.ts, usd)))
            .collect();
        let allowance = self
            .d
            .settings
            .float(keys::SAENGHARNESS_OPENCODE_ALLOWANCE_USD, 0.0);
        crate::opencode_usage::from_ledger(&rows, now, allowance)
    }

    pub fn usage_limits(
        &self,
        backend: &str,
        channel_id: u64,
    ) -> Option<crate::claude::usage::Limits> {
        // An OpenCode Go thread bills a subscription, not a Claude account: its three windows
        // come from the gateway's `/usage` or the ledger fallback (`opencode_usage`).
        if let Some(limits) = self.opencode_limits(backend, channel_id) {
            return Some(limits);
        }
        // A Grok (Subscription) thread: the plan's weekly window only (owner 2026-11-19).
        if let Some(limits) = self.grok_limits(backend, channel_id) {
            return Some(limits);
        }
        // A ChatGPT (Subscription) thread: the plan's 5h + 7d windows (owner 2026-11-19).
        if let Some(limits) = self.chatgpt_limits(backend, channel_id) {
            return Some(limits);
        }
        // An agy thread: the CLI's own `/usage` quota (docs/agy.md).
        if let Some(limits) = self.agy_limits(backend, channel_id) {
            return Some(limits);
        }
        // A ChatGPT (`codex` backend) thread: the CLI's last `account/rateLimits/read`.
        if let Some(limits) = self.codex_limits(backend) {
            return Some(limits);
        }
        let dir = if backend == crate::model_resolve::CLAUDE {
            self.d
                .models
                .resolve(backend, channel_id, false, None)
                .account?
        } else {
            self.cc_account(backend, channel_id)?
        };
        let limits = self.d.accounts.usage_limits(&dir);
        if limits.is_none() {
            tracing::info!(
                channel = channel_id,
                reason = "no usage data",
                "job: usage limits skipped"
            );
        }
        limits
    }

    /// The ping before a thread opens off `channel_id`.
    /// claude pings the account new threads get (`effective_dir`), not the channel's pin.
    pub fn ping_new_thread(&self, backend: &str, channel_id: u64) -> String {
        let account = (backend == crate::model_resolve::CLAUDE)
            .then(|| self.d.models.claude.accounts().effective_dir());
        tracing::info!(
            backend,
            channel = channel_id,
            account = %account.as_deref().map_or_else(|| "-".to_string(), crate::claude::profile::account_tag),
            reason = "pre-open ping on the account new threads get",
            "backend: ping new thread"
        );
        let reply = self.run_on(backend, "ping", channel_id, "", account.as_deref());
        // A dead token is the one ping failure the owner can fix from Discord: name the account and
        // the command, so every failed thread open (explorer card, message path) carries the way
        // out.
        let hint = account.as_deref().map_or_else(String::new, |dir| {
            if !crate::kill_job::is_error_result(&reply) {
                return String::new();
            }
            let hint = self.d.accounts.login_hint(dir);
            if !hint.is_empty() {
                tracing::warn!(
                    backend,
                    account = %crate::claude::profile::account_tag(dir),
                    reason = "account needs a login",
                    "backend: ping new thread"
                );
            }
            hint
        });
        reply + &hint
    }
    /// A new thread's priming sections: the rules section unless the global sync delivered it
    /// (`Rules::rules_section`). Skills are not primed, so no skill sections.
    pub fn prime_sections(&self, backend: &str) -> Vec<String> {
        let (section, via) = self.d.rules.rules_section(backend);
        tracing::info!(
            backend,
            via = via.unwrap_or("none"),
            len = section.chars().count(),
            "rules: new-thread section"
        );
        Vec::from_iter((!section.is_empty()).then_some(section))
    }

    /// The curated memory turn hooks, when wired.
    pub fn memory(&self) -> Option<Arc<MemoryUi>> {
        self.d.memory.clone()
    }

    /// The thread's curated session block (`""` without the memory UI).
    fn session_block(&self, repo: Option<&str>) -> String {
        self.d.memory.as_ref().map_or_else(String::new, |ui| {
            ui.session_block(crate::memory_ui::project_of(repo).as_deref())
        })
    }

    /// The running jobs' markers as [`PendingJob`]s: the carry-over brief's "Unfinished jobs"
    /// section and the job-id scope check both read them.
    fn unfinished_jobs(&self) -> Vec<memory::continuity::PendingJob> {
        self.d
            .pending
            .load_all()
            .into_iter()
            .map(|m| memory::continuity::PendingJob {
                job_id: m.job_id,
                repo_path: self.d.sessions.load_pending_repo(m.channel_id),
                channel_id: m.channel_id,
                backend: m.backend,
                prompt: m.prompt,
                started_at: m.started_at,
            })
            .collect()
    }

    /// The first job id `prompt` names that must not reach the backend before the owner's ✅:
    /// another repo's job, or an id no record knows (`job_hold`, owner 2026-11-11). Every named
    /// id is checked in order (owner 2026-11-15); an approved id passes, and the approvals are
    /// spent only when every id passed, so one card per foreign id and one run per ✅ set.
    /// `None` = nothing to hold.
    pub fn held_job(&self, prompt: &str, channel_id: u64) -> Option<String> {
        let inject = self.d.inject.as_ref()?;
        let ids = memory::job_memory::job_refs(prompt);
        if ids.is_empty() {
            return None;
        }
        let repo = self.d.sessions.load_pending_repo(channel_id);
        let key = crate::memory_ui::project_of(repo.as_deref());
        let unfinished = self.unfinished_jobs();
        let mut approved = Vec::new();
        for id in ids {
            if inject.job_in_scope(&id, key.as_deref(), &unfinished) {
                continue;
            }
            if !self.d.sessions.held_approved(channel_id, &id) {
                return Some(id);
            }
            approved.push(id);
        }
        for id in approved {
            self.d.sessions.take_approval(channel_id, &id);
            tracing::info!(job = %id, channel = channel_id, "job-hold: owner approved this id");
        }
        None
    }

    /// The turn's memory suffix ([`MemoryInject::turn_suffix`]); `""` when not wired.
    pub fn memory_suffix(
        &self,
        prompt: &str,
        channel_id: u64,
        new_thread: bool,
        job_id: &str,
    ) -> String {
        let Some(inject) = &self.d.inject else {
            return String::new();
        };
        let repo = self.d.sessions.load_pending_repo(channel_id);
        let repo = repo.as_deref();
        // The owner can name jobs from earlier threads: a marker is what a job that never
        // finished has (no `registry_turns` row), so the markers load for that turn too.
        let jobs = memory::job_memory::job_refs(prompt);
        let unfinished: Vec<memory::continuity::PendingJob> = if new_thread || !jobs.is_empty() {
            self.unfinished_jobs()
        } else {
            Vec::new()
        };
        let muted_at = if new_thread {
            repo.and_then(|r| self.d.sessions.carryover_muted_at(r))
        } else {
            None
        };
        let session_block = if new_thread {
            self.session_block(repo)
        } else {
            String::new()
        };
        let turn = memory_inject::Turn {
            channel_id,
            prompt,
            new_thread,
            repo,
            muted_at,
            unfinished: &unfinished,
            jobs: &jobs,
            session_block: &session_block,
        };
        inject.turn_suffix(&turn, &|label| self.d.phases.set_phase(job_id, label))
    }

    /// A fresh CLI session's prompt ([`MemoryInject::session_prefix`]); `prompt` unchanged
    /// when not wired.
    fn session_prefix(&self, prompt: &str, channel_id: u64) -> String {
        let Some(inject) = &self.d.inject else {
            return prompt.to_string();
        };
        let repo = self.d.sessions.load_pending_repo(channel_id);
        let block = self.session_block(repo.as_deref());
        inject.session_prefix(prompt, repo.as_deref(), &block)
    }

    /// The memory feed, when wired.
    pub fn feed(&self) -> Option<Arc<Feed>> {
        self.d.feed.clone()
    }

    /// Ends the channel's memory session (claude rollover); no feed = nothing.
    pub fn end_memory_session(&self, channel: u64, reason: &str) {
        if let Some(feed) = &self.d.feed {
            feed.end_channel(channel, reason);
        }
    }

    /// Post-turn rule check (`SAENGHARNESS_RULE_CHECK`, on by default): `Some(R3 trailer)` when
    /// on (`SAENGHARNESS_RULE_CHECK_TRAILER`, blank = R3 off), `None` when off.
    pub fn rule_check_trailer(&self) -> Option<String> {
        let s = &self.d.settings;
        s.bool(claude_env::RULE_CHECK_KEY)
            // silent-ok: Option setting: unset trailer key means blank, R3 off
            .then(|| s.get(crate::rule_check::TRAILER_KEY).unwrap_or_default())
    }

    /// `AUTO_FOLLOWUP`: offer the auto follow-up chain.
    pub fn auto_followup(&self) -> bool {
        self.d.settings.bool(keys::AUTO_FOLLOWUP)
    }

    /// `[saengharness] auto_chip_max_turns|hours`: the `!auto` chain's caps, clamped like the goal
    /// loop's (`auto_chip::Limits::new`); 0 = no cap.
    pub fn auto_chip_limits(&self) -> crate::auto_chip::Limits {
        let s = &self.d.settings;
        let read = |key, max: u32| u32::try_from(s.int(key, 0, i64::from(max))).unwrap_or(max);
        crate::auto_chip::Limits::new(
            read(
                keys::SAENGHARNESS_AUTO_CHIP_MAX_TURNS,
                crate::goal::LOOP_CAP_MAX,
            ),
            read(
                keys::SAENGHARNESS_AUTO_CHIP_MAX_HOURS,
                crate::goal::LOOP_HOURS_MAX,
            ),
        )
    }

    /// `[saengharness] multi_item_plan`: append the planning block to an enumerated multi-item
    /// prompt (`multi_item::maybe_inject`).
    pub fn multi_item_plan(&self) -> bool {
        self.d.settings.bool(crate::multi_item::KEY)
    }

    /// The thread's mode ([`crate::thread_settings::resolve`], the one resolver): the thread's
    /// stored pick (settings card), then `[orchestrator] enabled`, the backend, the card marker
    /// and the profile's `orchestrator` flag.
    pub fn agent_mode(&self, backend: &str, channel_id: u64) -> crate::orchestrator::Mode {
        let (enabled, card, profile_ok, _) = self.mode_inputs(backend, channel_id);
        let stored = self
            .d
            .sessions
            .with_db(|c| crate::thread_settings::load(c, channel_id))
            .and_then(|s| s.mode);
        crate::thread_settings::resolve(stored, enabled, backend, card, profile_ok)
    }

    /// Why the settings card's Mode select is locked to Direct; `None` = the owner may pick.
    pub fn mode_lock(
        &self,
        backend: &str,
        channel_id: u64,
    ) -> Option<crate::thread_settings::Lock> {
        let (enabled, card, profile_ok, ge) = self.mode_inputs(backend, channel_id);
        crate::thread_settings::lock(enabled, backend, card, profile_ok, ge)
    }

    /// `[thread_settings] enabled`: a new Anvil thread's first turn waits for the settings card.
    pub fn thread_settings_enabled(&self) -> bool {
        self.d.settings.bool(keys::THREAD_SETTINGS_ENABLED)
    }

    /// `[thread_settings] workspace`: a new thread's workspace when no earlier thread of its repo
    /// exists (thread-settings P8).
    pub fn workspace_default(&self) -> crate::thread_settings::Workspace {
        crate::thread_settings::config_workspace(&self.d.settings)
    }

    /// The thread's workspace ([`crate::thread_settings::resolved_workspace`], the one resolver;
    /// a card thread and a ge-web thread are always in place).
    pub fn workspace(&self, channel_id: u64) -> crate::thread_settings::Workspace {
        crate::thread_settings::resolved_workspace(
            &self.d.sessions,
            channel_id,
            self.thread_on_ge_web(channel_id),
        )
    }

    /// Whether thread `channel_id`'s resolved profile (its stored backend, the pin, the default)
    /// runs on this bot's ge-web route (design ge-direct-format D1-D3: Direct + in place).
    pub fn thread_on_ge_web(&self, channel_id: u64) -> bool {
        let backend = self.d.sessions.get_backend(channel_id);
        match self.thread_profile(backend, channel_id) {
            Some(Ok(r)) => self.on_ge_web(&r),
            Some(Err(error)) => {
                tracing::warn!(
                    op = "ge_web.workspace",
                    channel = channel_id,
                    backend,
                    %error,
                    next = "not GE, stored workspace",
                    "backend: thread profile unresolved"
                );
                false
            }
            None => false,
        }
    }

    /// The profile a harness turn of `backend` on `channel_id` resolves (the call `run_harness`
    /// makes); `None` = not an Anvil backend.
    fn thread_profile(
        &self,
        backend: &str,
        channel_id: u64,
    ) -> Option<Result<crate::profiles::Resolved, String>> {
        crate::harness::backend_profile(backend).map(|explicit| {
            crate::profiles::profile_for(
                self.d.settings.config_file(),
                &self.d.sessions.dir(channel_id),
                explicit,
                &self.d.settings.str(keys::ANVIL_DEFAULT_PROFILE),
            )
        })
    }

    /// (`[orchestrator] enabled`, card thread, profile allows the orchestrator, profile on the
    /// ge-web route).
    fn mode_inputs(&self, backend: &str, channel_id: u64) -> (bool, bool, bool, bool) {
        let enabled = self.d.settings.bool(crate::orchestrator::ENABLED_KEY);
        let card = self.d.sessions.is_card(channel_id);
        if enabled && card {
            tracing::info!(
                op = "agent_mode",
                reason = "card_thread",
                channel = channel_id,
                backend,
                "orchestrator: mode forced direct"
            );
        }
        // Same call the turn makes (`run_harness`); a bare `anvil` thread has no explicit profile.
        let resolved = self.thread_profile(backend, channel_id);
        // D1: GE has one tab and no parallel chats, so a ge-web thread runs Direct whatever the
        // profile's `orchestrator` flag says.
        let ge = matches!(&resolved, Some(Ok(r)) if self.on_ge_web(r));
        if ge {
            if enabled {
                tracing::info!(
                    op = "agent_mode",
                    reason = "ge_web",
                    channel = channel_id,
                    backend,
                    "orchestrator: mode forced direct"
                );
            }
            return (enabled, card, false, true);
        }
        let profile_ok = match resolved {
            None => true, // not an Anvil backend: no profile, mode() says Direct anyway
            Some(resolved) => match resolved {
                Ok(r) if !r.profile.orchestrator => {
                    if enabled {
                        tracing::info!(
                            op = "agent_mode",
                            reason = "profile_opt_out",
                            profile = %r.profile.name,
                            channel = channel_id,
                            backend,
                            "orchestrator: mode forced direct"
                        );
                    }
                    false
                }
                Ok(_) => true,
                Err(error) => {
                    tracing::warn!(
                        op = "agent_mode",
                        reason = "profile_unresolved",
                        channel = channel_id,
                        backend,
                        error = %error,
                        "orchestrator: profile unresolved, mode unchanged"
                    );
                    true
                }
            },
        };
        (enabled, card, profile_ok, false)
    }

    /// `REPLY_LANGUAGE`, resolved (blank = Thai).
    pub fn reply_language(&self) -> String {
        crate::clear::resolve_reply_language(
            self.d
                .settings
                .get(crate::clear::REPLY_LANGUAGE_KEY)
                .as_deref(),
        )
    }

    /// The rules payload a `!clear` re-primes with (`Rules::load_rules_text`); `""` = none.
    pub fn rules_text(&self) -> String {
        self.d.rules.load_rules_text()
    }

    /// The `browser_setup install` request of the channel's last reply (emptied): (the reason,
    /// `[browser] bsk_path`, the card's target).
    pub fn take_bsk_request(&self, channel_id: u64) -> Option<(String, String)> {
        let reason = lock(&self.bsk_requests).remove(&channel_id)?;
        Some((
            reason,
            self.d.settings.str(common::config::keys::BROWSER_BSK_PATH),
        ))
    }

    /// The `schedule_wakeup` request of the channel's last reply (emptied): (task id, why).
    pub fn take_wakeup_request(&self, channel_id: u64) -> Option<(i64, String)> {
        lock(&self.wakeup_requests).remove(&channel_id)
    }

    /// The orchestrator policy violation of the channel's last harness reply (emptied).
    pub fn take_violation(&self, channel_id: u64) -> Option<crate::orchestrator::TurnViolations> {
        lock(&self.violations).remove(&channel_id)
    }

    /// The claude session id was dropped on purpose this turn (thread naming follows the new id).
    pub fn take_invalidated(&self, channel_id: u64) -> bool {
        lock(&self.invalidated).remove(&channel_id)
    }

    fn show_tool_consoles(&self) -> bool {
        self.d.settings.bool(SHOW_TOOL_CONSOLES_KEY)
    }

    fn inputs(&self) -> ProgramInputs {
        program_inputs(&self.d.settings, self.d.exe.parent(), Some(&self.d.home))
    }

    /// Whether the owner killed `job_id` (`!kill` / 💀) during the `stage` run of a `backend`
    /// turn: the turn spawns nothing more (no seeded run, no retry; the job pipeline posts the
    /// kill result). One check for every backend with a multi-run turn (harness, claude).
    fn owner_killed(&self, backend: &str, channel_id: u64, job_id: &str, stage: &str) -> bool {
        let killed = !job_id.is_empty() && self.d.procs.is_owner_killed(job_id);
        if killed {
            tracing::info!(
                backend,
                channel = channel_id,
                job = job_id,
                stage,
                "job: owner kill, turn stopped"
            );
        }
        killed
    }

    /// The watchdog limits of one run of `job_id` started at `started` (epoch s). The job's
    /// pending marker carries its kind (`TurnKind::long`: `!browser`, the goal loop); a side turn
    /// (`job_id` "") has no marker and gets the normal caps. A `GoalLoop` turn's long cap ends at
    /// its repo goal's loop deadline (owner 2026-11-24, [`crate::goal::turn_deadline_cap`]).
    pub fn watch_limits(&self, job_id: &str, started: f64) -> watch::Limits {
        use crate::dispatch::TurnKind;
        let limits = watch::Limits::from_settings(&self.d.settings);
        let kind = (!job_id.is_empty())
            .then(|| self.d.pending.kind(job_id))
            .flatten();
        if !kind.is_some_and(TurnKind::long) {
            return limits;
        }
        let limits = limits.long();
        if kind != Some(TurnKind::GoalLoop) {
            return limits;
        }
        let Some(channel) = self.d.pending.channel(job_id) else {
            return limits;
        };
        let repo = self.d.sessions.load_pending_repo(channel);
        let goal = self
            .goals
            .as_ref()
            .zip(crate::memory_ui::project_of(repo.as_deref()))
            .and_then(|(goals, key)| goals.get(&key));
        crate::goal::cap_turn_at_deadline(limits, goal.as_ref(), started, job_id, channel)
    }

    /// Spawn with the watchdog (plus `extra`, the agy stall watch); a trip is kept for
    /// [`Backends::take_trip`].
    fn spawn_watched(
        &self,
        spec: RunSpec,
        name: &str,
        job_id: &str,
        extra: Option<&mut dyn RunHooks>,
    ) -> Result<RunOutput, RunError> {
        // A harness turn (the self exe, cwd = session dir) has sub agents writing
        // `agents/<name>/events.jsonl`: their growth is progress for the quietly waiting parent.
        let heartbeat = matches!(spec.program, common::process::Program::SelfExe)
            .then(|| spec.cwd.join(crate::live_progress::sub_agents::AGENTS_DIR));
        let tag = spec.log_tag.clone();
        let (spawn, procs) = (&self.d.spawn, &self.d.procs);
        self.watched(name, job_id, &tag, heartbeat, extra, |hooks| {
            spawn(spec, procs, hooks)
        })
    }

    /// One CLI run through `run` with the watchdog, pid marker and trace capture hooks (plus
    /// `extra`); logs `backend: cli exit`, keeps a trip for [`Backends::take_trip`] and an eval
    /// job's logs. `heartbeat` = harness sub-agent events dir.
    fn watched(
        &self,
        name: &str,
        job_id: &str,
        tag: &str,
        heartbeat: Option<PathBuf>,
        extra: Option<&mut dyn RunHooks>,
        run: impl FnOnce(&mut dyn RunHooks) -> Result<RunOutput, RunError>,
    ) -> Result<RunOutput, RunError> {
        let job = (!job_id.is_empty()).then_some(job_id);
        let limits = self.watch_limits(job_id, epoch_now());
        let mut watch = WatchHooks::new(limits, name, job, self.d.snapshots.clone(), epoch_now());
        if let Some(dir) = heartbeat {
            watch = watch.with_heartbeat_dir(dir);
        }
        let mut pid = PidMarker {
            pending: &self.d.pending,
            job,
        };
        let mut trace = TraceCapture {
            traces_dir: self.d.feed.as_deref().map(Feed::traces_dir),
            job,
        };
        let mut watched = Both(&mut pid, &mut watch);
        let mut base = Both(&mut trace, &mut watched);
        let started = std::time::Instant::now();
        let out = match extra {
            Some(h) => run(&mut Both(h, &mut base)),
            None => run(&mut base),
        };
        let ms = started.elapsed().as_millis() as u64;
        match &out {
            Ok(o) => tracing::info!(
                backend = name,
                job = job_id,
                tag = %tag,
                ms,
                code = o.code.map_or_else(|| "none".to_string(), |c| c.to_string()),
                outcome = match &o.end {
                    crate::runner::RunEnd::Exited => "exited",
                    crate::runner::RunEnd::FinishGrace => "finish-grace-killed",
                    crate::runner::RunEnd::Killed(_) => "killed",
                },
                reason = match &o.end {
                    crate::runner::RunEnd::Killed(r) => r.as_str(),
                    _ => "",
                },
                len = o.stdout.len(),
                stderr_len = o.stderr.len(),
                "backend: cli exit"
            ),
            Err(e) => tracing::warn!(
                backend = name,
                job = job_id,
                tag = %tag,
                ms,
                outcome = "error",
                error = %log_preview(&e.to_string()),
                "backend: cli failed"
            ),
        }
        if let (Some(job), Some(trip)) = (job, watch.trip()) {
            tracing::warn!(backend = name, job, trip = ?trip, "backend: watchdog trip stashed");
            let (stdout, stderr) = out.as_ref().map_or(("", ""), |o| (&*o.stdout, &*o.stderr));
            self.trips.mark(
                job,
                crate::self_repair::Tripped {
                    backend: name.to_string(),
                    trip: trip.clone(),
                    stdout_tail: crate::self_repair::clean(stdout),
                    stderr_tail: crate::self_repair::clean(stderr),
                },
            );
        }
        if let (Some(job), Ok(o)) = (job, &out)
            && crate::prompt_eval::is_eval_job(job)
        {
            let mut logs = lock(&self.job_logs);
            let entry = logs.entry(job.to_string()).or_default();
            entry.0.push_str(&o.stdout);
            entry.1.push_str(&o.stderr);
        }
        out
    }

    /// The raw (stdout, stderr) an `!eval` job's CLI runs wrote (emptied); `None` = not an
    /// eval job or nothing ran.
    pub fn take_job_logs(&self, job_id: &str) -> Option<(String, String)> {
        lock(&self.job_logs).remove(job_id)
    }

    fn stash_chips(&self, channel_id: u64, chips: Vec<FollowupChip>) {
        if !chips.is_empty() {
            tracing::info!(
                channel = channel_id,
                count = chips.len(),
                "backend: chips stashed"
            );
            lock(&self.chips).insert(channel_id, chips);
        }
    }

    /// Non-harness `<send_file>` markers (design send-file-all-backends F1/F3): the checked files
    /// go to the `sent_files` stash `Jobs::post_sent_files` uploads; a refused one becomes a line
    /// of the returned text. A channel the harness already stashed for is left alone.
    pub(crate) fn extract_files(
        &self,
        channel_id: u64,
        text: String,
        scratch: Option<PathBuf>,
    ) -> String {
        let from_links = self.d.settings.bool(keys::SEND_FILE_FROM_LINKS);
        if !text.contains("<send_file") && !(from_links && text.contains("](file:///")) {
            return text;
        }
        if lock(&self.sent_files).contains_key(&channel_id) {
            return text;
        }
        let session = self.d.sessions.dir(channel_id);
        let repo = self.d.sessions.load_pending_repo(channel_id);
        let roots = crate::send_file::roots(repo.as_deref(), &session, scratch);
        let found = crate::send_file::collect(
            &text,
            from_links,
            repo.as_deref().map(std::path::Path::new),
            &session,
            &roots,
        );
        tracing::info!(
            op = "send_file.parse",
            channel = channel_id,
            count = found.found,
            accepted = found.accepted.len(),
            refused = found.refused.len(),
            "send_file: markers read"
        );
        for (name, reason, path) in &found.refused {
            tracing::warn!(op = "send_file.refused", channel = channel_id, name = %name, path = %path, reason = %reason, next = "line shown in the reply", "send_file: file refused");
        }
        crate::send_file::stash_files(&self.sent_files, channel_id, found.accepted);
        if found.found == 0 { text } else { found.text }
    }

    /// Stripped text, else the raw text unless chips
    /// are waiting (a reply that is only the block posts the chips alone).
    fn strip_followups(&self, channel_id: u64, text: String) -> String {
        self.strip_followups_in(channel_id, text, None)
    }

    /// [`Self::strip_followups`] after the `<send_file>` markers; `scratch` = the backend's own
    /// scratch dir a file may come from (agy brain dir).
    fn strip_followups_in(
        &self,
        channel_id: u64,
        text: String,
        scratch: Option<PathBuf>,
    ) -> String {
        let text = self.extract_files(channel_id, text, scratch);
        let (stripped, chips) = strip_and_extract_followups(&text);
        if chips.is_empty() && BLOCK_LIKE.is_match(&stripped) {
            let snippet: String = stripped
                .chars()
                .take(200)
                .map(|c| if c.is_control() { ' ' } else { c })
                .collect();
            tracing::warn!(
                channel = channel_id,
                snippet = %snippet,
                "followups: block not read"
            );
        }
        self.stash_chips(channel_id, chips);
        if !stripped.trim().is_empty() || lock(&self.chips).contains_key(&channel_id) {
            stripped
        } else {
            text
        }
    }
}

/// A fresh per-run scratch dir for a ping (removed by the caller).
fn ping_dir(channel_id: u64) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    std::env::temp_dir().join(format!("saengharness-ping-{channel_id}-{nanos}"))
}

fn is_ping(prompt: &str) -> bool {
    prompt.trim() == "ping"
}

/// Text that still looks like a follow-up block after parsing (a tag naming `follow`, or the
/// `"followups"` key): the parser missed a spelling.
static BLOCK_LIKE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?i)<[^>]*follow|"followups""#).unwrap());

const AUTH_HINT_MARKER: &str = "🔑";

static AUTH_ERROR: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)not logged in|please run /login|invalid api key|invalid_api_key|authentication_error|authentication failed|unauthorized|oauth token has expired|api key not found|missing api key|403 forbidden|\b401\b",
    )
    .unwrap()
});

/// An error result that looks like a login / key failure
/// gets one line saying a retry will not help. Never added twice.
pub fn auth_hint(result: &str, backend: &str) -> String {
    if !is_error_result(result) || result.contains(AUTH_HINT_MARKER) || !AUTH_ERROR.is_match(result)
    {
        return result.to_string();
    }
    let (result, name) = (result.trim_end(), label(backend));
    t!(
        th: format!(
            "{result}\n{AUTH_HINT_MARKER} {name} ดูเหมือนยังไม่ได้ login หรือ API key ไม่ถูกต้อง — login ใน CLI นั้นใหม่ หรือแก้ key ใน `config.toml` แล้วค่อยลองอีกครั้ง (retry เองไม่ช่วย)"
        ),
        en: format!(
            "{result}\n{AUTH_HINT_MARKER} {name} looks not logged in, or the API key is wrong — log in to that CLI again, or fix the key in `config.toml`, then retry (retrying alone will not help)"
        )
    )
}

/// `CLAUDE_COMMAND`, trimmed; None when unset or blank (PATH search).
pub fn claude_command(settings: &Settings) -> Option<String> {
    let c = settings.str(keys::CLAUDE_COMMAND).trim().to_string();
    (!c.is_empty()).then_some(c)
}

/// Program locations for every spawn: `CLAUDE_COMMAND`, `resolve_agy_command`, `GROK_COMMAND`,
/// `CODEX_COMMAND`, git on PATH.
pub fn program_inputs(
    settings: &Settings,
    exe_dir: Option<&Path>,
    home: Option<&Path>,
) -> ProgramInputs {
    let agy = AgySettings::from_settings(settings);
    ProgramInputs {
        claude_command: claude_command(settings),
        agy_command: resolve_agy_command(agy.command.as_deref(), exe_dir, home),
        grok_command: crate::grok::GrokSettings::from_settings(settings).command,
        codex_command: crate::codex::CodexSettings::from_settings(settings).command,
        git_command: None,
        git_bash_path: None,
        self_exe: None,
    }
}

/// The spawned CLI's pid + expected image go on
/// the job's pending marker (boot recovery waits on them). No job = nothing to record.
struct PidMarker<'a> {
    pending: &'a Pending,
    job: Option<&'a str>,
}

impl RunHooks for PidMarker<'_> {
    fn on_spawn(&mut self, pid: u32, exe: &Path) {
        let Some(job) = self.job else { return };
        let image = expected_child_image(&exe.to_string_lossy());
        if let Err(e) = self.pending.update_pid(job, pid, &image) {
            tracing::warn!(job, pid, error = %e, reason = "boot recovery cannot wait on this pid", "job: pending marker pid not recorded");
        }
    }
}

/// Two run hooks as one: every call reaches both; the first `Kill` wins.
pub struct Both<'a>(pub &'a mut dyn RunHooks, pub &'a mut dyn RunHooks);

impl RunHooks for Both<'_> {
    fn on_spawn(&mut self, pid: u32, exe: &Path) {
        self.0.on_spawn(pid, exe);
        self.1.on_spawn(pid, exe);
    }

    fn on_poll(&mut self, tick: &Tick<'_>) -> Verdict {
        let a = self.0.on_poll(tick);
        let b = self.1.on_poll(tick);
        match a {
            Verdict::Continue => b,
            kill => kill,
        }
    }

    fn before_cleanup(&mut self, stdout_path: &Path, stderr_path: &Path) {
        self.0.before_cleanup(stdout_path, stderr_path);
        self.1.before_cleanup(stdout_path, stderr_path);
    }
}
