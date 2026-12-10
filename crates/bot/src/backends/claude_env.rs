//! The production claude [`TurnEnv`] (the side effects of a claude run).

use common::config::keys::{self, BoolKey};
use std::fs;
use std::path::{Path, PathBuf};

use common::process::Program;

use crate::agy::acp::Launch;
use crate::claude::run::{ClaudeSettings, CliOutput, TurnEnv, git_diff_stat, run_turn};
use crate::ctx::{CtxSettings, ctx_env};
use crate::hooks::{self, Hooks, MemoryMcp, Subagent};
use crate::memory_api;
use crate::model_resolve::CLAUDE;
use crate::read_gate;
use crate::runner::{RunLimits, RunSpec, cli_env};
use crate::session::transcript::render_compacted;
use crate::t;

use super::{Backends, is_ping, lock, ping_dir};

/// `claude_session_id.txt` in the session dir: the stored claude session id.
pub const SESSION_ID_FILE: &str = "claude_session_id.txt";

impl Backends {
    /// One claude turn; `account` Some forces that account dir (the pre-open ping). A ping runs
    /// in a throwaway dir, on the thread's account unless forced: never resumes, never saves.
    pub(super) fn run_claude(
        &self,
        prompt: &str,
        channel_id: u64,
        job_id: &str,
        account: Option<&str>,
    ) -> String {
        let ping = is_ping(prompt).then(|| ping_dir(channel_id));
        if ping.is_some() {
            tracing::info!(
                channel = channel_id,
                job = job_id,
                account = %account.map_or_else(|| "-".to_string(), crate::claude::profile::account_tag),
                reason = "throwaway dir: never resumes, never saves",
                "claude: ping"
            );
        }
        let settings = ClaudeSettings::from_settings(&self.d.settings);
        let mut env = ClaudeEnv {
            b: self,
            channel_id,
            job_id,
            ping: ping.clone(),
            cwd: PathBuf::new(),
            account: String::new(),
            sdk: settings.sdk,
        };
        let out = run_turn(
            &self.d.models,
            &settings,
            &mut env,
            channel_id,
            prompt,
            account,
        );
        if let Some(dir) = ping
            && let Err(error) = fs::remove_dir_all(&dir)
        {
            tracing::warn!(channel = channel_id, path = %dir.display(), %error, "claude: ping dir not removed");
        }
        if let (Some(fetcher), Some(windows)) = (&self.rate_limits, &out.result.rate_limits)
            && let Some(token) = crate::claude::usage::oauth_token(&env.account)
        {
            fetcher.record_turn(&token, windows, crate::claude::usage::epoch_now());
        }
        if let Some(usage) = &out.result.usage {
            self.stash_billed(job_id, crate::budget::billed_tokens(usage));
        }
        self.stash_usage(
            channel_id,
            job_id,
            crate::turn_usage::TurnUsage::from_claude(&out.result),
        );
        self.stash_chips(channel_id, out.result.chips);
        self.extract_files(channel_id, out.result.reply, None)
    }
}

impl Backends {
    /// This thread's sub-agent settings (agy command, the thread's agy model, timeout, lounge
    /// URL): the claude MCP server and the harness turn read the same.
    pub(super) fn with_subagent<R>(&self, _channel_id: u64, f: impl FnOnce(&Subagent) -> R) -> R {
        let agy_command = self.inputs().agy_command.unwrap_or_else(|| "agy".into());
        f(&Subagent {
            agy_command: &agy_command,
            // Agy retired 2026-12-02, no call reaches it: "" = agy's own default, no resolve.
            model: "",
            timeout_s: hooks::subagent_timeout_s(&self.d.settings),
            lounge_url: &self.d.lounge_url,
        })
    }
}

struct ClaudeEnv<'a> {
    b: &'a Backends,
    channel_id: u64,
    job_id: &'a str,
    /// Some = ping scratch dir.
    ping: Option<PathBuf>,
    /// The session dir handed out by `session_dir` (the run cwd).
    cwd: PathBuf,
    /// The account dir of this turn (`use_account`).
    account: String,
    /// `CLAUDE_TRANSPORT = "sdk"`: each run is an SDK-mode process (`claude_sdk.rs`).
    sdk: bool,
}

impl ClaudeEnv<'_> {
    fn id_file(&self) -> Option<PathBuf> {
        self.ping
            .is_none()
            .then(|| self.b.d.sessions.dir(self.channel_id).join(SESSION_ID_FILE))
    }
}

impl TurnEnv for ClaudeEnv<'_> {
    fn session_dir(&mut self) -> Result<PathBuf, String> {
        let dir = match &self.ping {
            Some(p) => fs::create_dir_all(p).map(|()| p.clone()).map_err(|e| {
                t!(
                    th: format!("❌ สร้าง session ชั่วคราวของ ping ไม่ได้: {e}"),
                    en: format!("❌ Could not create the temporary ping session: {e}")
                )
            })?,
            None => self.b.d.sessions.prepare(self.channel_id)?,
        };
        self.cwd = dir.clone();
        Ok(dir)
    }

    fn use_account(&mut self, account: Option<&str>) {
        self.account = account
            .map(String::from)
            .unwrap_or_else(|| self.b.d.models.claude.accounts().effective_dir());
        tracing::info!(
            channel = self.channel_id,
            job = self.job_id,
            account = %crate::claude::profile::account_tag(&self.account),
            source = if account.is_some() { "pick" } else { "effective_dir" },
            "claude: account chosen"
        );
        self.b
            .d
            .rules
            .sync_global_rules(CLAUDE, Some(Path::new(&self.account)));
    }

    fn account_label(&self, dir: &str) -> String {
        self.b.d.accounts.account_label(dir)
    }

    fn session_id(&self) -> Option<String> {
        // silent-ok: session id file absent on a fresh thread, Option result is the normal first-turn case
        let text = fs::read_to_string(self.id_file()?).ok()?;
        let id = text.trim();
        (!id.is_empty()).then(|| id.to_string())
    }

    fn save_session_id(&mut self, id: &str) {
        let Some(path) = self.id_file() else {
            tracing::info!(
                channel = self.channel_id,
                session = id,
                reason = "ping: never saved",
                "claude: session save skipped"
            );
            return;
        };
        match fs::write(&path, id) {
            // Lost data: the next turn cannot resume this session.
            Err(e) => {
                tracing::error!(channel = self.channel_id, session = id, path = %path.display(), error = %e, "claude: session save failed")
            }
            Ok(()) => tracing::info!(
                channel = self.channel_id,
                session = id,
                "claude: session saved"
            ),
        }
    }

    fn drop_session_id(&mut self) {
        if let Some(path) = self.id_file() {
            if let Err(error) = fs::remove_file(&path)
                && error.kind() != std::io::ErrorKind::NotFound
            {
                tracing::warn!(channel = self.channel_id, path = %path.display(), %error, "claude: session id file not removed");
            }
            lock(&self.b.invalidated).insert(self.channel_id);
            tracing::info!(
                channel = self.channel_id,
                reason = "turn starts fresh; thread name follows the new id",
                "claude: session dropped"
            );
        }
    }

    fn last_turn_age_s(&self) -> Option<f64> {
        self.ping
            .is_none()
            .then(|| self.b.d.sessions.last_turn_age_s(self.channel_id))?
    }

    fn transcript_len(&self) -> usize {
        self.b.d.sessions.load_transcript(self.channel_id).len()
    }

    fn transcript_compacted(&self, verbatim_turns: usize) -> String {
        render_compacted(
            &self.b.d.sessions.load_transcript(self.channel_id),
            verbatim_turns,
        )
    }

    fn granted_repo(&self) -> Option<PathBuf> {
        self.b
            .d
            .sessions
            .load_pending_repo(self.channel_id)
            .map(PathBuf::from)
    }

    // Every fresh session (no id, rollover, cold cache, stale resume) gets the memory prefix;
    // a ping (throwaway dir) does not.
    fn with_session_memory(&mut self, prompt: &str) -> String {
        if self.ping.is_some() {
            return prompt.to_string();
        }
        self.b.session_prefix(prompt, self.channel_id)
    }

    fn end_memory_session(&mut self) {
        self.b.end_memory_session(self.channel_id, "rollover");
    }

    // The static blocks `Jobs` appended (feedback theme 8, design prompt-injections step 2):
    // `run_turn` stubs each on a resumed session that already got it unchanged. A ping carries none.
    fn inject_blocks(&self, _repo: Option<&Path>) -> Vec<(&'static str, String)> {
        if self.ping.is_some() {
            return Vec::new();
        }
        self.b
            .turn_inject_blocks(crate::model_resolve::CLAUDE, self.channel_id)
    }

    fn git_diff_stat(&self, repo: &Path) -> String {
        git_diff_stat(repo)
    }

    fn mcp_args(&mut self, session_dir: &Path) -> Vec<String> {
        let d = &self.b.d;
        let repo = self.granted_repo().filter(|r| r.is_dir());
        let repo_root = repo
            .as_deref()
            .map(|r| r.to_string_lossy().into_owned())
            // silent-ok: Option: no granted repo means an empty repo root
            .unwrap_or_default();
        let project = repo_project(repo.as_deref());
        let memory = memory_api::endpoint().map(|e| MemoryMcp {
            url: &e.url,
            project: &project,
            repo_root: &repo_root,
        });
        let craft = d.sessions.craft(&d.settings);
        self.b.with_subagent(self.channel_id, |sub| {
            hooks::mcp_config_args_with(session_dir, &d.exe, sub, memory.as_ref(), craft.as_ref())
        })
    }

    fn skill_dirs(&mut self) -> Vec<PathBuf> {
        let settings = &self.b.d.settings;
        let data_dir = common::paths::Paths::new(
            settings.config_file(),
            settings.get(common::paths::DATA_DIR_KEY).as_deref(),
        )
        .data_dir;
        match crate::skills::sync_claude_dir(&data_dir) {
            Ok(names) => {
                tracing::debug!(
                    channel = self.channel_id,
                    skills = names.len(),
                    "claude: skill dir synced"
                );
                vec![crate::skills::claude_dir(&data_dir)]
            }
            Err(error) => {
                tracing::warn!(channel = self.channel_id, dir = %data_dir.display(), %error, reason = "bot skills not listed this turn", "claude: skill dir not synced");
                Vec::new()
            }
        }
    }

    fn settings_args(
        &mut self,
        session_dir: &Path,
        repo: Option<&Path>,
        compact_context: &str,
    ) -> Vec<String> {
        let read_gate_context = read_gate_context(&self.b.d.settings, session_dir, repo);
        hooks::claude_settings_args(
            session_dir,
            &self.b.d.exe,
            &Hooks {
                ctx: CtxSettings::from_settings(&self.b.d.settings).enabled,
                compact_context,
                rule_context: &rule_hook_context(&self.b.d.settings, session_dir),
                read_gate_context: &read_gate_context,
            },
        )
    }

    fn run(&mut self, args: Vec<String>, stdin: String, tag: &str) -> Result<CliOutput, String> {
        let d = &self.b.d;
        let show = self.b.show_tool_consoles();
        let mut extra = d.accounts.env_for(&self.account);
        extra.extend(ctx_env(
            &CtxSettings::from_settings(&d.settings),
            &d.ctx_db,
            &self.channel_id.to_string(),
            &d.exe,
        ));
        if self.ping.is_none() {
            extra.extend(self.b.keep_env(self.channel_id, &self.cwd));
        }
        // Token only in the CLI env: the read-gate hook inherits it, the MCP config expands it.
        extra.extend(read_gate::hook_env(memory_api::endpoint()));
        // Hook and MCP children log to the bot's file (`log::init_tool`).
        extra.extend(common::log::child_env());
        let env = cli_env(std::env::vars(), &extra, "", show);
        if self.sdk {
            let launch = Launch {
                inputs: self.b.inputs(),
                args,
                cwd: self.cwd.clone(),
                env,
                show_tool_consoles: show,
                job_id: (!self.job_id.is_empty()).then(|| self.job_id.to_string()),
            };
            return self
                .b
                .run_claude_sdk(&launch, &stdin, tag)
                .map(|out| CliOutput {
                    stdout: out.stdout,
                    stderr: out.stderr,
                })
                .map_err(|e| e.to_string());
        }
        let spec = RunSpec {
            program: Program::Claude,
            inputs: self.b.inputs(),
            args,
            cwd: self.cwd.clone(),
            env,
            stdin: Some(stdin),
            job_id: (!self.job_id.is_empty()).then(|| self.job_id.to_string()),
            // Main run: `""`, so stdout is `job_io_paths`' file the ⏳ card reads.
            log_tag: tag.into(),
            display_name: "Claude".into(),
            cli_path: super::claude_command(&d.settings).unwrap_or_else(|| "claude".into()),
            install_hint: None,
            show_tool_consoles: show,
            kill_on_degenerate: false,
            limits: RunLimits::default(),
        };
        self.b
            .spawn_watched(spec, "Claude", self.job_id, None)
            .map(|out| CliOutput {
                stdout: out.stdout,
                stderr: out.stderr,
            })
            .map_err(|e| e.to_string())
    }
    fn owner_killed(&self, stage: &str) -> bool {
        self.b
            .owner_killed("claude", self.channel_id, self.job_id, stage)
    }
}

/// Setting: gate whole-file reads of big files that repo memory has newer notes about.
pub const READ_GATE_KEY: BoolKey = keys::MEMORY_READ_GATE;
/// Setting: the in-turn rule hook (R4-R6 deny before a command runs).
pub const RULE_CHECK_KEY: BoolKey = keys::SAENGHARNESS_RULE_CHECK;

/// This turn's rule-hook context file (written by the job), or `""` when the check is off or
/// nothing was written: the hook then never installs.
pub fn rule_hook_context(settings: &common::config::Settings, session_dir: &Path) -> String {
    let path = session_dir.join(common::rule_hook::CONTEXT_NAME);
    if settings.bool(RULE_CHECK_KEY) && path.is_file() {
        path.to_string_lossy().into_owned()
    } else {
        String::new()
    }
}

/// Writes this turn's read-gate context (claude hook and harness `read_files` alike); `""` when
/// the setting is off or there is no repo dir.
pub fn read_gate_context(
    settings: &common::config::Settings,
    session_dir: &Path,
    repo: Option<&Path>,
) -> String {
    if !settings.bool(READ_GATE_KEY) {
        return String::new();
    }
    let project = repo_project(repo);
    if read_gate::excluded(settings, &project, repo) {
        return String::new();
    }
    read_gate::write_context_with(
        session_dir,
        repo,
        &project,
        memory_api::endpoint(),
        read_gate::min_bytes_setting(settings),
    )
}

/// The repo's memory project key (`git:host/owner/repo` or a path key); `""` = no repo.
pub(super) fn repo_project(repo: Option<&Path>) -> String {
    repo.map(|r| {
        common::repo_identity::global()
            .resolve(&r.to_string_lossy())
            .repo_key
    })
    // silent-ok: Option: no repo means an empty project key
    .unwrap_or_default()
}
