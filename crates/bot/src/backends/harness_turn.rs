//! One Anvil turn (`anvil`): the harness turn and CLI run, on the thread's
//! profile (`crate::profiles`). This exe runs again as `saengharness harness run` (a subprocess,
//! never linked).

use common::config::keys::{self, BoolKey, IntKey, StrKey};
use std::fs;
use std::path::Path;

use common::process::{Program, ProgramInputs};

use crate::claude::rollover::{
    Limits, RolloverReason, RolloverState, handoff_prompt, load_state, save_state, should_rollover,
};
use crate::claude::run::{
    ClaudeSettings, SEPARATOR, dedupe_inject, git_diff_stat, log_preview, repo_rules_context_with,
    seed_from, seed_then_prompt, size_notice, with_rollover_notice,
};
use crate::compact_offer::{self, Pre};
use crate::harness::{self, IDLE_RETRY_PROMPT, IDLE_TIMEOUT_MARK, idle_retry_notice};
use crate::kill_job::owner_killed_result;
use crate::model_resolve::ThreadStore as _;
use crate::profiles::{EFFORT_PIN, PROFILE_PIN, Resolved};
use crate::runner::{RunError, RunLimits, RunSpec, cli_env};
use crate::session::LocalCtxProfile;
use crate::session::transcript::render_compacted;
use crate::system_prompts::SYSTEM_PROMPT_PIN;
use crate::t;

use super::{Backends, is_ping, lock, ping_dir};

/// Backend key (`!backend anvil`), shown as **Anvil**; the old key `harness` reads as it
/// ([`crate::harness::OLD_KEY`]).
pub const ANVIL: &str = "anvil";
/// Harness stderr log level; unset = `debug` (the job log is the debug trail).
const LOG_LEVEL_ENV: &str = "HARNESS_LOG_LEVEL";
/// Session size (the last call's input tokens) that rolls the session over (config
/// `[anvil] rollover_tokens`); 0 = 80% of the profile's `context_tokens`
/// ([`harness::rollover_threshold`]), `< 0` disables it. A thread's local_ctx profile overrides it.
const ROLLOVER_TOKENS_KEY: IntKey = keys::ANVIL_ROLLOVER_TOKENS;
/// `[anvil] auto_rollover` (default off): an owner-typed turn rolls over at the threshold on its own.
const AUTO_ROLLOVER_KEY: BoolKey = keys::ANVIL_AUTO_ROLLOVER;
/// `[anvil] vision` (default on; old names `[harness] vision`, `openai_vision` still read): off
/// = the endpoint takes no image parts, `view_image` sends OCR text only. docs/harness.md#view_image.
const VISION_KEY: BoolKey = keys::ANVIL_VISION;
/// The engine's own env for [`VISION_KEY`] (`harness::tools::image::VISION_ENV`): the config
/// key moved to `[anvil]`, the engine's env name stays (owner 2026-11-05).
const VISION_ENV: &str = "HARNESS_VISION";
/// `[anvil] default_profile`: the profile of a thread with no pin.
const DEFAULT_PROFILE_KEY: StrKey = keys::ANVIL_DEFAULT_PROFILE;

/// The resolved profile's env: base URL, key (blank = no header; a provider on the bot's own
/// endpoint (cc-api / agy-api) gets the thread key so the turn bills its account), context window (a
/// thread's local_ctx profile wins over the profile's), effort, output cap, the vision switch.
fn profile_env(
    settings: &common::config::Settings,
    resolved: &Resolved,
    local_ctx: Option<&LocalCtxProfile>,
    channel_id: u64,
    own_api: bool,
) -> Vec<(String, String)> {
    let profile = &resolved.profile;
    let thread_key = own_api.then(|| crate::cc_api::thread_key(channel_id));
    let key = thread_key
        .as_deref()
        .or(Some(resolved.provider.api_key.trim()).filter(|k| !k.is_empty()));
    let window = local_ctx.map(|c| i64::from(c.budget)).or(profile
        .context_tokens
        .map(|n| i64::try_from(n).unwrap_or(i64::MAX)));
    let mut env = harness::profile_env(&resolved.provider.base_url, key, window);
    env.push((
        harness::PROVIDER_ENV.to_string(),
        resolved.provider.name.clone(),
    ));
    env.extend(
        profile
            .effort
            .as_ref()
            .map(|e| (harness::EFFORT_ENV.to_string(), e.clone())),
    );
    env.extend(
        profile
            .max_output_tokens
            .map(|n| (harness::MAX_OUTPUT_TOKENS_ENV.to_string(), n.to_string())),
    );
    env.extend(opencode_headers(resolved, channel_id));
    let vision = settings.bool(VISION_KEY) && !TEXT_ONLY_MODELS.contains(&profile.model.trim());
    env.push((VISION_ENV.to_string(), vision.to_string()));
    env
}

/// Model ids that take no image input whatever `[anvil] vision` says (DeepSeek docs: V4-Pro
/// Vision "Not supported", read 2026-11-05): their `view_image` sends OCR text only.
const TEXT_ONLY_MODELS: [&str; 1] = ["deepseek-v4-pro"];

/// The `SAENGHARNESS_LLM_HEADERS` pair of a provider on the OpenCode host (`[provider_opencode_go]`):
/// the gateway refuses a call without `x-opencode-session`, so every turn of thread `channel_id`
/// carries the identity set [`crate::opencode_go`] mints for it. `None` for every other provider.
fn opencode_headers(resolved: &Resolved, channel_id: u64) -> Option<(String, String)> {
    crate::opencode_go::headers_for(&resolved.provider.base_url, &channel_id.to_string())
        .map(|json| (harness::HEADERS_ENV.to_string(), json))
}

impl Backends {
    /// `!compact` (owner 2026-11-23): runs `saengharness harness compact` on the thread's saved
    /// session (deterministic, no model call, no key in its env) under the thread profile's window
    /// and answers the before/after counts. A compacted session clears the stored size
    /// (`harness_rollover.json` `prefix_tokens`): it measured the old history, so the next turn
    /// would roll over on it. Blocking; the caller holds the channel's turn lock.
    pub fn compact_session(&self, channel_id: u64) -> String {
        if self.d.sessions.get_backend(channel_id) == crate::model_resolve::AGY {
            return self.agy_compact_session(channel_id);
        }
        self.anvil_compact_session(channel_id)
    }

    /// What the turn-end compact button needs for `backend` (`anvil` / `agy`) on `channel_id`;
    /// `None` for any other backend or an unresolved profile.
    pub fn compact_offer_info(
        &self,
        backend: &str,
        channel_id: u64,
    ) -> Option<compact_offer::OfferInfo> {
        let d = &self.d;
        let dir = d.sessions.dir(channel_id);
        if backend == crate::model_resolve::AGY {
            return Some(self.agy_offer_info(dir));
        }
        crate::harness::backend_profile(backend)?;
        let resolved = crate::profiles::profile_for(
            d.settings.config_file(),
            &dir,
            None,
            &d.settings.str(DEFAULT_PROFILE_KEY),
        )
        .inspect_err(|reply| {
            tracing::warn!(op = "compact.button", channel = channel_id, reason = %log_preview(reply), next = "no button", "harness: compact offer profile unresolved");
        })
        .ok()?;
        let threshold = d.sessions.get_local_ctx(channel_id).map_or_else(
            || {
                harness::rollover_threshold(
                    d.settings.int(ROLLOVER_TOKENS_KEY, i64::MIN, i64::MAX),
                    resolved
                        .profile
                        .context_tokens
                        .map(|n| i64::try_from(n).unwrap_or(i64::MAX)),
                )
            },
            |c| i64::from(c.rollover),
        );
        let prefix =
            load_state(&dir.join(crate::claude::rollover::HARNESS_STATE_FILE)).prefix_tokens;
        let reached = threshold > 0 && prefix.is_some_and(|p| p >= threshold);
        Some(compact_offer::OfferInfo {
            dir,
            prefix,
            threshold,
            reached,
            auto: d.settings.bool(AUTO_ROLLOVER_KEY),
        })
    }

    /// The Anvil part of [`Self::compact_session`]; also the armed pre-prompt step of a turn.
    /// A reply starting with `❌` is a failure.
    fn anvil_compact_session(&self, channel_id: u64) -> String {
        let d = &self.d;
        let dir = d.sessions.dir(channel_id);
        let file = dir.join(format!("{}.json", harness::SESSION_ID));
        if !file.is_file() {
            tracing::info!(op = "compact", channel = channel_id, outcome = "skipped", reason = "no saved session", path = %file.display(), "harness: compact");
            return t!(
                th: "ℹ️ เธรดนี้ยังไม่มี session ของ Anvil ให้ compact",
                en: "ℹ️ This thread has no Anvil session to compact yet"
            )
            .to_string();
        }
        // The window only: the compactor makes no call, so no provider env and no key.
        let window = crate::profiles::profile_for(
            d.settings.config_file(),
            &dir,
            None,
            &d.settings.str(DEFAULT_PROFILE_KEY),
        )
        .map(|r| {
            d.sessions
                .get_local_ctx(channel_id)
                .map(|c| i64::from(c.budget))
                .or(r.profile.context_tokens.map(|n| i64::try_from(n).unwrap_or(i64::MAX)))
        })
        .unwrap_or_else(|reply| {
            tracing::warn!(op = "compact", channel = channel_id, reason = %log_preview(&reply), next = "default window", "harness: compact profile unresolved");
            None
        });
        let mut extra: Vec<(String, String)> = window
            .map(|n| (harness::CONTEXT_TOKENS_ENV.to_string(), n.to_string()))
            .into_iter()
            .collect();
        extra.push((LOG_LEVEL_ENV.to_string(), "info".into()));
        let show = self.show_tool_consoles();
        let spec = RunSpec {
            program: Program::SelfExe,
            inputs: ProgramInputs {
                self_exe: (!d.exe.as_os_str().is_empty())
                    .then(|| d.exe.to_string_lossy().into_owned()),
                ..self.inputs()
            },
            args: harness::compact_argv(&dir),
            cwd: dir.clone(),
            env: cli_env(std::env::vars(), &extra, "", show)
                .into_iter()
                .filter(|(k, _)| k != harness::API_KEY_ENV)
                .collect(),
            stdin: None,
            job_id: None,
            log_tag: ".compact".into(),
            display_name: crate::thread_naming::label(ANVIL).to_string(),
            cli_path: "saengharness".into(),
            install_hint: None,
            show_tool_consoles: show,
            kill_on_degenerate: false,
            limits: RunLimits::default(),
        };
        let started = std::time::Instant::now();
        let result = (d.spawn)(spec, &d.procs, &mut crate::runner::NoHooks);
        let ms = started.elapsed().as_millis() as u64;
        let out = match result {
            Ok(out) => out,
            Err(e) => {
                tracing::error!(op = "compact", channel = channel_id, path = %file.display(), error = %e, ms, next = "session untouched, owner told", "harness: compact spawn failed");
                return t!(
                    th: format!("❌ compact ไม่สำเร็จ: {e}"),
                    en: format!("❌ Compaction failed: {e}")
                );
            }
        };
        match harness::compact_result(&out.stdout) {
            Some(r) if out.code == Some(0) => {
                let compacted = r.status == "compacted";
                if compacted {
                    let state_path = dir.join(crate::claude::rollover::HARNESS_STATE_FILE);
                    let mut state = load_state(&state_path);
                    state.prefix_tokens = None;
                    // The summary may have dropped the inject block: the next turn sends it whole.
                    state.inject_hash = None;
                    save_harness_state(&state_path, &state);
                }
                crate::compact_offer::clear(&dir);
                tracing::info!(op = "compact", channel = channel_id, status = %r.status, tokens_before = r.tokens_before, tokens_after = r.tokens_after, messages_before = r.messages_before, messages_after = r.messages_after, window = window.unwrap_or(harness::DEFAULT_CONTEXT_TOKENS), size_cleared = compacted, ms, "harness: compact");
                harness::compact_reply(&r)
            }
            parsed => {
                let detail = out
                    .stderr
                    .lines()
                    .rev()
                    .find(|l| l.starts_with("error:"))
                    .map_or_else(|| log_preview(&out.stdout), |l| l.to_string());
                tracing::error!(op = "compact", channel = channel_id, path = %file.display(), code = ?out.code, parsed = parsed.is_some(), detail = %detail, stderr = %log_preview(&out.stderr), ms, next = "session untouched, owner told", "harness: compact failed");
                t!(
                    th: format!("❌ compact ไม่สำเร็จ (exit {:?}): {detail}", out.code),
                    en: format!("❌ Compaction failed (exit {:?}): {detail}", out.code)
                )
            }
        }
    }

    /// [`harness::agent_profiles_env`] of the config's catalog (no local_ctx override: a
    /// sub-agent runs the profile as configured, each at its own effort), plus
    /// [`harness::AGENT_PARENT_PROFILE_ENV`] = `parent` (the profile this turn runs;
    /// docs/designs/sub-agent-model-selection.md); empty when the catalog does not read.
    fn agent_env(&self, channel_id: u64, parent: &str) -> Vec<(String, String)> {
        let d = &self.d;
        let catalog = match common::config::profiles::read(d.settings.config_file()) {
            Ok(catalog) => catalog,
            Err(e) => {
                tracing::warn!(channel = channel_id, error = %e, "harness: agent profiles skipped");
                return Vec::new();
            }
        };
        let rows: Vec<_> = catalog
            .profiles
            .iter()
            .filter_map(|p| crate::profiles::sub_agent_profile(&catalog, &p.name))
            .map(|r| {
                let env = profile_env(&d.settings, &r, None, channel_id, self.on_own_api(&r));
                harness::ProfileRow::of(&r, env)
            })
            .collect();
        vec![
            harness::agent_profiles_env(&rows),
            (
                harness::AGENT_PARENT_PROFILE_ENV.to_string(),
                parent.to_string(),
            ),
        ]
    }

    /// One feedback ask of a sub-agent (owner 2026-11-27, docs/llm-feedback.md#sub-agents): the
    /// child's own session resumed the way the `agent` tool spawns it (`harness run --headless
    /// --session-id main --session-dir <child dir> --agent <role>`, depth 1, the child's profile
    /// env and the sub-agent rules file) but always `--read-only`: feedback needs no edit and a
    /// merged child's worktree may be gone. Blocking; `Err` = the run could not start or failed.
    pub fn ask_child(
        &self,
        backend: &str,
        channel_id: u64,
        job_id: &str,
        child: &crate::llm_feedback::Child,
        prompt: &str,
    ) -> Result<String, String> {
        let d = &self.d;
        let dir = d.sessions.dir(channel_id);
        let resolved = harness::resolve_child_profile(
            d.settings.config_file(),
            &dir,
            &d.settings.str(DEFAULT_PROFILE_KEY),
            &child.profile,
            child.effort.as_deref(),
        )?;
        let env = profile_env(
            &d.settings,
            &resolved,
            None,
            channel_id,
            self.on_own_api(&resolved),
        );
        let data_dir = common::paths::Paths::new(
            d.settings.config_file(),
            d.settings.get(common::paths::DATA_DIR_KEY).as_deref(),
        )
        .data_dir;
        let pending = d.sessions.load_pending_repo(channel_id);
        let log_level = std::env::var(LOG_LEVEL_ENV).unwrap_or_else(|_| "debug".into());
        let plan = harness::child_ask_plan(
            env,
            &resolved.profile.model,
            child,
            &data_dir,
            &dir,
            pending.as_deref(),
            &log_level,
        );
        let harness::ChildAsk {
            args,
            env: extra,
            cwd,
            model,
        } = plan;
        let display = crate::thread_naming::label(ANVIL).to_string();
        let show = self.show_tool_consoles();
        let spec = RunSpec {
            program: Program::SelfExe,
            inputs: ProgramInputs {
                self_exe: (!d.exe.as_os_str().is_empty())
                    .then(|| d.exe.to_string_lossy().into_owned()),
                ..self.inputs()
            },
            args,
            cwd: dir.clone(),
            env: cli_env(std::env::vars(), &extra, "", show),
            stdin: Some(prompt.to_owned()),
            job_id: (!job_id.is_empty()).then(|| job_id.to_string()),
            log_tag: ".feedback-child".into(),
            display_name: display.clone(),
            cli_path: "saengharness".into(),
            install_hint: None,
            show_tool_consoles: show,
            kill_on_degenerate: false,
            limits: RunLimits::default(),
        };
        tracing::info!(op = "child_ask", backend, channel = channel_id, job = job_id, child = %child.name, role = %child.role, model = %model, cwd = ?cwd, "harness: child feedback ask");
        let out = self
            .spawn_watched(spec, &display, job_id, None)
            .map_err(|e| e.to_string())?;
        if out.code != Some(0) {
            return Err(format!("exit {:?}: {}", out.code, log_preview(&out.stderr)));
        }
        Ok(harness::parse_result(&out.stdout, &out.stderr))
    }

    /// Profile resolve (`profile` = the one an `anvil:<name>` or old key names, else the thread's), session
    /// dir (a ping: throwaway), `--cwd` = the pending repo, one-shot `--force-new`
    /// (`!harnessnew`), tokens-only rollover (handoff + seed), memory prefix on a fresh session,
    /// the run under the watchdog, one idle-timeout retry, session size + ask_user stash, usage
    /// log, follow-up strip.
    pub(super) fn run_harness(
        &self,
        backend: &str,
        profile: Option<&str>,
        prompt: &str,
        channel_id: u64,
        job_id: &str,
    ) -> String {
        let d = &self.d;
        let display = crate::thread_naming::label(ANVIL).to_string();
        let resolved = match crate::profiles::profile_for(
            d.settings.config_file(),
            &d.sessions.dir(channel_id),
            profile,
            &d.settings.str(DEFAULT_PROFILE_KEY),
        ) {
            Ok(resolved) => resolved,
            Err(reply) => {
                tracing::warn!(
                    backend,
                    channel = channel_id,
                    job = job_id,
                    outcome = "skipped",
                    reason = %log_preview(&reply),
                    "harness: turn refused"
                );
                return reply;
            }
        };
        let local_ctx = d.sessions.get_local_ctx(channel_id);
        let ping = is_ping(prompt);
        // The pre-open ping runs on the parent channel: no thread key, so the endpoint bills
        // the default account (for agy-api: the one account; attribution only).
        let thread_key = self.on_own_api(&resolved) && !ping;
        let provider = profile_env(&d.settings, &resolved, local_ctx, channel_id, thread_key);
        let dir = if ping {
            let dir = ping_dir(channel_id);
            if let Err(e) = fs::create_dir_all(&dir) {
                tracing::warn!(channel = channel_id, job = job_id, path = %dir.display(), error = %e, "harness: ping dir failed");
                return t!(
                    th: format!("❌ สร้าง session ชั่วคราวของ ping ไม่ได้: {e}"),
                    en: format!("❌ Could not create the temporary ping session: {e}")
                );
            }
            dir
        } else {
            match d.sessions.prepare(channel_id) {
                Ok(dir) => dir,
                Err(e) => {
                    tracing::warn!(channel = channel_id, job = job_id, error = %log_preview(&e), "harness: session dir failed");
                    return e;
                }
            }
        };
        // A thread keeps what it first ran: an unpinned thread on bare `anvil` pins the
        // default it resolved, so a later dashboard default change reaches new threads only
        // (owner bug 2026-10-27). A gone pin (fallback) is left for the WARN to show.
        if !ping
            && profile.is_none()
            && resolved.source != crate::profiles::Source::Pinned
            && d.sessions.read_pin(channel_id, PROFILE_PIN).is_none()
        {
            let saved = d
                .sessions
                .set_pin(channel_id, PROFILE_PIN, Some(&resolved.profile.name));
            tracing::info!(
                channel = channel_id,
                job = job_id,
                profile = %resolved.profile.name,
                saved,
                "harness: profile pinned to the thread"
            );
        }
        // A thread keeps the system prompt file its first turn resolved (design
        // model-system-prompts D4): a later dashboard pick reaches new threads only. `-` = none.
        if !ping
            && profile.is_none()
            && d.sessions.read_pin(channel_id, SYSTEM_PROMPT_PIN).is_none()
        {
            let pick = crate::system_prompts::new_thread_pick(&d.settings);
            let value = crate::system_prompts::pin_value(pick.as_deref());
            let saved = d
                .sessions
                .set_pin(channel_id, SYSTEM_PROMPT_PIN, Some(value));
            tracing::info!(
                op = "system_prompt.pin",
                channel = channel_id,
                job = job_id,
                file = value,
                saved,
                "system prompts: pinned to the thread"
            );
        }
        // A thread keeps the effort its first turn ran (owner 2026-11-04): a dashboard effort
        // pick reaches new threads only. No usable pin (none, another profile's after `!model`,
        // a level off the ladder) is (re)written with what this turn runs.
        if !ping && profile.is_none() {
            let pin = d.sessions.read_pin(channel_id, EFFORT_PIN);
            if crate::profiles::pinned_effort(&resolved, pin.as_deref()).is_none() {
                let saved = d.sessions.set_pin(
                    channel_id,
                    EFFORT_PIN,
                    Some(&crate::profiles::effort_pin_value(&resolved)),
                );
                tracing::info!(
                    channel = channel_id,
                    job = job_id,
                    profile = %resolved.profile.name,
                    effort = resolved.profile.effort.as_deref().unwrap_or(""),
                    replaced = pin.as_deref().unwrap_or(""),
                    saved,
                    "harness: effort pinned to the thread"
                );
            }
        }
        let repo = (!ping)
            .then(|| d.sessions.load_pending_repo(channel_id))
            .flatten()
            .filter(|r| Path::new(r).is_dir());
        // Consumed before the run (a crashed run must not leave every later turn fresh), but
        // after every refusal above: a turn that spawns nothing keeps the marker.
        let mut force_new = !ping && d.sessions.consume_force_new(channel_id);
        let resumable = dir.join(format!("{}.json", harness::SESSION_ID)).is_file();
        let fresh = force_new || !resumable;
        tracing::info!(
            backend,
            channel = channel_id,
            job = job_id,
            profile = %resolved.profile.name,
            model = %resolved.profile.model,
            effort = resolved.profile.effort.as_deref().unwrap_or(""),
            source = ?resolved.source,
            ping,
            fresh,
            force_new,
            repo = repo.as_deref().unwrap_or(""),
            reason = if ping {
                "ping: throwaway dir"
            } else if force_new {
                "force-new armed"
            } else if fresh {
                "no saved session"
            } else {
                "resume saved session"
            },
            "harness: turn start"
        );
        let show = self.show_tool_consoles();
        let log_level = std::env::var(LOG_LEVEL_ENV).unwrap_or_else(|_| "debug".into());
        let mut extra = provider;
        extra.push((LOG_LEVEL_ENV.to_string(), log_level));
        let rule_context = super::claude_env::rule_hook_context(&d.settings, &dir);
        if !rule_context.is_empty() {
            extra.push((common::rule_hook::ENV.to_string(), rule_context));
        }
        let read_gate_context =
            super::claude_env::read_gate_context(&d.settings, &dir, repo.as_deref().map(Path::new));
        if !read_gate_context.is_empty() {
            extra.push((crate::read_gate::HARNESS_ENV.to_string(), read_gate_context));
        }
        // The in-process memory tools (and the read gate's token); none without the memory API.
        let memory_repo = repo.as_deref().map(Path::new);
        extra.extend(crate::mcp_memory::harness_env(
            crate::memory_api::endpoint(),
            &memory_repo.map_or_else(String::new, |r| r.to_string_lossy().into_owned()),
            &super::claude_env::repo_project(memory_repo),
        ));
        // The in-process `memory` tool: the bot DB, the thread's project, the resolved approval.
        if let Some(ui) = &d.memory {
            let project = crate::memory_ui::project_of(repo.as_deref());
            extra.extend(ui.harness_env(project.as_deref()));
        }
        // The in-process sub-agent tool: the same agy settings as claude's MCP server.
        extra.extend(self.with_subagent(channel_id, |sub| crate::hooks::subagent_env(&dir, sub)));
        // web_search chain: cc-api (this thread's Claude account) when on, then surf (keyless).
        extra.extend(crate::cc_api::search::harness_env(
            &d.settings,
            self.bot_url
                .as_deref()
                .or(crate::memory_api::endpoint().map(|e| e.url.as_str())),
            channel_id,
        ));
        // The `agent` tool's profiles: every `[profile_*]`, each with the env its own turn gets,
        // plus the profile this thread runs (the orchestrator's sub-agent ceiling).
        extra.extend(self.agent_env(channel_id, &resolved.profile.name));
        // The `browser` tool: the allowlist (empty = deny all) and an optional port-file path.
        extra.push((
            harness::BROWSER_ALLOWED_DOMAINS_ENV.to_string(),
            d.settings.str(keys::BROWSER_ALLOWED_DOMAINS).to_string(),
        ));
        let port = d.settings.str(keys::BROWSER_ACTIVE_PORT);
        if !port.trim().is_empty() {
            extra.push((
                harness::BROWSER_ACTIVE_PORT_ENV.to_string(),
                port.to_string(),
            ));
        }
        // `!tool on` bundles (owner 2026-11-06): the harness gives the main agent their tools.
        let unlocked = d.sessions.get_tools(channel_id);
        if !unlocked.is_empty() {
            tracing::info!(channel = channel_id, tools = %unlocked.join(","), "tool: unlocked for turn");
            extra.push((
                crate::session::UNLOCKED_TOOLS_ENV.to_string(),
                unlocked.join(","),
            ));
        }
        // ⏰ Wakeup (owner 2026-11-09): `schedule_wakeup` is a base tool again; every call waits
        // for the owner's confirm card. The env is what creates the tool: no lounge store = none.
        let env =
            crate::wakeup::harness_env(self.lounge.as_ref().and_then(|l| l.path()), channel_id);
        if env.is_empty() {
            tracing::info!(
                channel = channel_id,
                outcome = "no scheduler",
                "wakeup: no scheduler; no tool this turn"
            );
        }
        extra.extend(env);
        // 🎮 Roblox Studio (owner 2026-11-07): the MCP server's argv + direct tools.
        if unlocked.iter().any(|u| u == crate::roblox::BUNDLE) {
            let env = crate::roblox::turn_env(&d.settings, &dir);
            if env.is_empty() {
                tracing::warn!(
                    channel = channel_id,
                    key = keys::ROBLOX_COMMAND.name,
                    "roblox: unlocked but no command; no tool this turn"
                );
            }
            extra.extend(env);
        }
        // 🖥️ Computer Use (owner 2026-11-10): a base tool of every Anvil turn, no `!tool on` and no
        // consent card; cua-driver's argv + catalog path. Blank command = no tool.
        {
            let env = crate::computer::turn_env(&d.settings, &dir);
            if env.is_empty() {
                tracing::warn!(
                    channel = channel_id,
                    key = keys::COMPUTER_COMMAND.name,
                    "computer: no command; no tool this turn"
                );
            }
            extra.extend(env);
        }
        // 🦀 rust-anything (owner 2026-11-18): a base tool of every Anvil turn, like computer use.
        {
            let env = crate::rust_anything::turn_env(&d.settings, &dir);
            if env.is_empty() {
                tracing::info!(
                    channel = channel_id,
                    key = keys::RUST_ANYTHING_COMMAND.name,
                    "rust-anything: no command; no tool this turn"
                );
            }
            extra.extend(env);
        }
        // `[browser] launch`: the tool may start its own Chrome (a bot-owned profile, so Chrome's
        // remote-debugging Allow dialog never appears). Blank keys fall back to the platform
        // search path and `<data>/browser-profile`.
        if d.settings.bool(keys::BROWSER_LAUNCH) {
            extra.push((harness::BROWSER_LAUNCH_ENV.to_string(), "1".to_string()));
        }
        if d.settings.bool(keys::BROWSER_OWN_CHROME) {
            extra.push((harness::BROWSER_OWN_ENV.to_string(), "1".to_string()));
        }
        let chrome = d.settings.str(keys::BROWSER_CHROME_PATH);
        if !chrome.trim().is_empty() {
            extra.push((harness::BROWSER_CHROME_ENV.to_string(), chrome.to_string()));
        }
        let profile = d.settings.str(keys::BROWSER_PROFILE_DIR);
        let profile = if profile.trim().is_empty() {
            common::paths::Paths::new(d.settings.config_file(), None)
                .data_dir
                .join("browser-profile")
        } else {
            std::path::PathBuf::from(profile)
        };
        extra.push((
            harness::BROWSER_PROFILE_ENV.to_string(),
            profile.to_string_lossy().into_owned(),
        ));
        // `[browser] transport` (auto/bsk/cdp) and the bsk executable, when one is configured.
        extra.push((
            harness::BROWSER_TRANSPORT_ENV.to_string(),
            d.settings.str(keys::BROWSER_TRANSPORT).to_string(),
        ));
        extra.push((
            harness::BROWSER_LIGHTPANDA_ENV.to_string(),
            d.settings.str(keys::BROWSER_LIGHTPANDA_COMMAND).to_string(),
        ));
        extra.push((
            harness::BROWSER_LIGHTPANDA_PORT_ENV.to_string(),
            d.settings
                .int(keys::BROWSER_LIGHTPANDA_PORT, 1, 65535)
                .to_string(),
        ));
        if d.settings.bool(keys::BROWSER_HEADLESS_FIRST) {
            extra.push((
                harness::BROWSER_HEADLESS_FIRST_ENV.to_string(),
                "1".to_string(),
            ));
        }
        extra.push((
            harness::BROWSER_MOLI_ENV.to_string(),
            d.settings.str(keys::BROWSER_MOLI_PATH).to_string(),
        ));
        extra.push((
            harness::BROWSER_MOLI_PORT_ENV.to_string(),
            d.settings
                .int(keys::BROWSER_MOLI_PORT, 1, 65535)
                .to_string(),
        ));
        if browser_lite(prompt) {
            extra.push((harness::BROWSER_LITE_ENV.to_string(), "1".to_string()));
        }
        let bsk = d.settings.str(keys::BROWSER_BSK_PATH);
        if !bsk.trim().is_empty() {
            extra.push((harness::BROWSER_BSK_ENV.to_string(), bsk.to_string()));
        }
        if d.settings.bool(keys::BROWSER_BSK_DAEMON) {
            extra.push((harness::BROWSER_BSK_DAEMON_ENV.to_string(), "1".to_string()));
        }
        // `browser_setup install` leaves its request here; `harness_after` turns it into the
        // owner's approval card (docs/browser.md#install). Not for a throwaway ping dir.
        if !ping {
            extra.push((
                crate::bsk_setup::REQUEST_ENV.to_string(),
                dir.join(crate::bsk_setup::REQUEST_FILE)
                    .to_string_lossy()
                    .into_owned(),
            ));
        }
        // Bot skills (`<data>/skills-embedded` bundles, `<data>/skills` extras) in the `skill`
        // tool's list, so the model picks one itself (docs/harness.md#skills).
        if !ping {
            let data_dir = common::paths::Paths::new(
                d.settings.config_file(),
                d.settings.get(common::paths::DATA_DIR_KEY).as_deref(),
            )
            .data_dir;
            match std::env::join_paths(crate::skills::harness_dirs(&data_dir)) {
                Ok(dirs) => extra.push((
                    harness::SKILL_DIRS_ENV.to_string(),
                    dirs.to_string_lossy().into_owned(),
                )),
                Err(error) => {
                    tracing::warn!(dir = %data_dir.display(), %error, "harness: skill dirs not passed")
                }
            }
            // Role rule file overrides (`<data>/roles/<role>.md`; docs/orchestrator.md#roles):
            // a missing dir or file = the embedded text, so the dir is always named.
            extra.push((
                harness::ROLES_DIR_ENV.to_string(),
                data_dir.join("roles").to_string_lossy().into_owned(),
            ));
        }
        // The in-process craft tools: only when the resolved provider has a command.
        if let Some(craft) = d.sessions.craft(&d.settings) {
            extra.extend(craft.env(&dir));
        }
        // In-process tool logs (`craft: called`, ...) go to the bot's file (`log::init_tool`).
        extra.extend(common::log::child_env());
        // `[orchestrator]` strikes, post-diff mode, digest cap (docs/orchestrator.md).
        // The thread's workspace (thread-settings P0): the one resolver the card and the prompt
        // line read too.
        let workspace = self.workspace(channel_id);
        extra.extend(harness::orchestrator_env(
            &d.settings,
            &dir,
            repo.as_deref().map(Path::new),
            workspace,
        ));
        // `[efficiency]` tool-output compaction (docs/efficiency.md#wiring).
        extra.extend(harness::efficiency_env(&d.settings));
        // The thread's mode (O.M7b): the one resolver the dashboard and the job card read too. A
        // ping is a liveness probe: always direct. Resolved before the approval env so both seams
        // read one value (design task-unattended-approvals D1).
        let mode = if ping {
            crate::orchestrator::Mode::Direct
        } else {
            self.agent_mode(backend, channel_id)
        };
        // Owner approval card (docs/designs/anvil-soft-block-and-approval.md Part 2): the grants
        // resolver, the mode per turn kind, the wait and the ask-tier list.
        let grants = if ping {
            Vec::new()
        } else {
            crate::approval_card::turn_grants(&d.sessions, channel_id)
        };
        let kind = (!job_id.is_empty())
            .then(|| d.pending.kind(job_id))
            .flatten();
        // The owner text the job wrote to rule_hook.json (the words that order an action).
        let owner_prompt =
            common::rule_hook::load_context(&dir.join(common::rule_hook::CONTEXT_NAME))
                .map(|c| c.owner_prompt)
                .unwrap_or_default(); // silent-ok: no context file = no ordered kinds
        extra.extend(harness::approval_env(
            &d.settings,
            &grants,
            kind,
            mode,
            &owner_prompt,
        ));
        // The sub-agent rules (`assets/prompts/sub_agent_rules.md`, or its data-dir override)
        // beside the session: a sub-agent never sees the first-message fold that carries the
        // main thread's rules, so every `agent` child inherits this file and fences it into its
        // system prompt (`harness::BACKEND_RULES_FILE_ENV`; docs/harness.md#system-prompt).
        let rules_file = dir.join(crate::session::rules::SUB_AGENT_FILE);
        match d.rules.write_payload(&rules_file) {
            Ok(true) => extra.push((
                harness::BACKEND_RULES_FILE_ENV.to_string(),
                rules_file.to_string_lossy().into_owned(),
            )),
            Ok(false) => tracing::warn!(
                channel = channel_id,
                job = job_id,
                path = %rules_file.display(),
                reason = "payload empty",
                "rules: no sub-agent rules file"
            ),
            Err(error) => tracing::warn!(
                channel = channel_id,
                job = job_id,
                path = %rules_file.display(),
                %error,
                "rules: sub-agent rules file not written"
            ),
        }
        // The pinned model system prompt file, written beside the session (the env cannot carry
        // 32k+ chars on Windows); the harness reads it when it builds a new session template.
        if !ping && let Some(pinned) = d.sessions.read_pin(channel_id, SYSTEM_PROMPT_PIN) {
            let path = dir.join(crate::system_prompts::TURN_FILE);
            if let Some(path) =
                crate::system_prompts::turn_file(crate::system_prompts::embedded(), &pinned, &path)
            {
                extra.push((
                    harness::SYSTEM_PROMPT_FILE_ENV.to_string(),
                    path.to_string_lossy().into_owned(),
                ));
            }
        }
        if !ping {
            extra.extend(self.keep_env(channel_id, &dir));
        }
        let env = cli_env(std::env::vars(), &extra, "", show);
        tracing::info!(
            channel = channel_id,
            job = job_id,
            backend,
            agent = mode.agent(),
            enabled = d.settings.bool(crate::orchestrator::ENABLED_KEY),
            "orchestrator: mode resolved"
        );
        // D1: an orchestrator turn runs in the task's integration worktree when it has one
        // (docs/orchestrator.md#phase); every other mode, and an in-place thread, keeps the repo.
        let cwd = (mode == crate::orchestrator::Mode::Orchestrator)
            .then(|| crate::orchestrator::phase::work_cwd(&dir, workspace))
            .flatten()
            .or_else(|| repo.clone());
        // ponytail: no step-cap auto-resume yet.
        let spec_for = |force_new: bool, stdin: String, log_tag: &str| RunSpec {
            program: Program::SelfExe,
            // `Deps::exe` (boot: `current_exe`; the smoke: the built `saengharness`).
            inputs: ProgramInputs {
                self_exe: (!d.exe.as_os_str().is_empty())
                    .then(|| d.exe.to_string_lossy().into_owned()),
                ..self.inputs()
            },
            args: harness::argv(
                &dir,
                mode.agent(),
                &resolved.profile.model,
                cwd.as_deref().map(Path::new),
                force_new,
            ),
            cwd: dir.clone(),
            env: with_idle_retry_env(&env, !ping && log_tag.is_empty()),
            stdin: Some(stdin),
            job_id: (!job_id.is_empty()).then(|| job_id.to_string()),
            log_tag: log_tag.into(),
            display_name: display.clone(),
            cli_path: "saengharness".into(),
            install_hint: None,
            show_tool_consoles: show,
            kill_on_degenerate: true,
            limits: RunLimits::default(),
        };
        let state_path = dir.join(crate::claude::rollover::HARNESS_STATE_FILE);
        let mut prompt = prompt.to_string();
        let mut notice = None;
        if force_new {
            // `!harnessnew`: a fresh session on purpose, nothing handed off. The size resets once
            // the run is in (below).
        } else if !ping && resumable {
            let max_tokens = local_ctx.map_or_else(
                || {
                    harness::rollover_threshold(
                        d.settings.int(ROLLOVER_TOKENS_KEY, i64::MIN, i64::MAX),
                        resolved
                            .profile
                            .context_tokens
                            .map(|n| i64::try_from(n).unwrap_or(i64::MAX)),
                    )
                },
                |c| i64::from(c.rollover),
            );
            let limits = Limits {
                max_turns: 0,
                max_tokens,
                push_min_tokens: 0,
            };
            let prefix = load_state(&state_path).prefix_tokens;
            let reached = should_rollover(0, prefix, false, &limits);
            // Manual compact (docs/designs/manual-compact.md): auto off = an owner turn does not
            // roll over at the threshold; unattended turns, the hard ceiling and an armed button do.
            let window = local_ctx.map(|c| i64::from(c.budget)).or(resolved
                .profile
                .context_tokens
                .map(|n| i64::try_from(n).unwrap_or(i64::MAX)));
            let turn_kind = kind.unwrap_or(crate::dispatch::TurnKind::Owner);
            let pre = compact_offer::mode(
                d.settings.bool(AUTO_ROLLOVER_KEY),
                turn_kind,
                reached.is_some(),
                prefix,
                limits.max_tokens,
                window,
                compact_offer::load(&dir).armed,
            );
            tracing::info!(
                op = "harness.rollover",
                channel = channel_id,
                job = job_id,
                prefix = prefix.unwrap_or(0),
                threshold = limits.max_tokens,
                reached = reached.is_some(),
                kind = turn_kind.as_str(),
                pre = pre.as_str(),
                "harness: rollover decision"
            );
            if pre == Pre::Armed {
                let line = self.anvil_compact_session(channel_id);
                if line.starts_with('❌') {
                    tracing::warn!(op = "harness.rollover", channel = channel_id, job = job_id, reply = %log_preview(&line), next = "prompt still runs, offer cleared", "harness: armed compact failed");
                }
                // One attempt per click.
                compact_offer::clear(&dir);
                notice = Some(line);
            } else if pre == Pre::None && reached.is_some() {
                tracing::info!(
                    channel = channel_id,
                    job = job_id,
                    reason = "auto_off",
                    "harness: rollover skipped"
                );
            }
            let due = match pre {
                Pre::Auto => reached,
                Pre::HardCeiling => Some(reached.unwrap_or(RolloverReason::Tokens)),
                _ => None,
            };
            if let Some(reason) = due {
                tracing::info!(
                    channel = channel_id,
                    job = job_id,
                    prefix = prefix.unwrap_or(0),
                    threshold = limits.max_tokens,
                    reason = reason.as_str(),
                    "harness: rollover"
                );
                // Owner 2026-11-16 (jobs 948a20f6 / 85c56495): on the bot's cc-api a pinned
                // account at its cap answers every call with `cap_text`, so the handoff would
                // give no summary and the forced-new run would fail too, leaving the transcript
                // fallback as the only record. Answer the cap now, spawn nothing: the size and
                // the saved session stay, and the next turn (after the limit card's pick or the
                // reset) rolls over with a real handoff.
                if thread_key
                    && self.on_cc_api(&resolved)
                    && let Some(hit) = d.models.claude.accounts().cap_hit(channel_id)
                {
                    tracing::warn!(
                        channel = channel_id,
                        job = job_id,
                        account = %crate::claude::account::log_account(&hit.dir),
                        window = hit.window,
                        reset_at = ?hit.reset_at,
                        reason = "pinned account at its cap: no handoff, no forced-new run; the limit card decides",
                        "harness: rollover deferred"
                    );
                    return crate::claude::run::cap_text(&hit, crate::lounge::now());
                }
                let handoff = self.spawn_watched(
                    spec_for(
                        false,
                        handoff_prompt(
                            ClaudeSettings::from_settings(&d.settings).handoff_max_chars,
                        ),
                        ".handoff",
                    ),
                    &display,
                    job_id,
                    None,
                );
                if self.owner_killed(ANVIL, channel_id, job_id, "handoff") {
                    // No seed: the state stays, so the next turn retries the rollover.
                    return owner_killed_result().to_string();
                }
                let summary = match handoff {
                    Ok(out) => harness::handoff_summary(&out.stdout, job_id),
                    Err(e) => {
                        tracing::warn!(channel = channel_id, job = job_id, error = %log_preview(&e.to_string()), "harness: handoff failed");
                        None
                    }
                };
                if summary.is_none() {
                    tracing::warn!(
                        channel = channel_id,
                        job = job_id,
                        fallback = "transcript",
                        "harness: handoff gave no summary"
                    );
                }
                let (seeded, line) = self.harness_seed(
                    backend,
                    &prompt,
                    channel_id,
                    reason,
                    summary.as_deref(),
                    repo.as_deref(),
                );
                prompt = seeded;
                notice = Some(line);
                force_new = true;
                compact_offer::clear(&dir);
            }
        }
        // Feedback theme 8 (+L#54), design prompt-injections step 2: a resumed session that got a
        // static block (marker contracts, owner emails, keeper) in full gets a one-line stub
        // instead (`dedupe_inject`); not after a cache-expiry gap, when the harness may compact
        // the earlier full copy away first.
        let (prompt, inject_hash) = if ping {
            (prompt, None)
        } else {
            let resumed = !(force_new || fresh) && session_warm(&dir);
            let last = load_state(&state_path).inject_hash;
            let blocks = self.turn_inject_blocks(backend, channel_id);
            dedupe_inject(prompt, &blocks, resumed, last.as_deref(), "anvil")
        };
        let stdin = if (force_new || fresh) && !ping {
            self.session_prefix(&prompt, channel_id)
        } else {
            prompt
        };
        // The main turn's stdout is watched for `approval_request` (children never raise one).
        let mut approvals = (!ping)
            .then(|| self.approval_watch(&dir, channel_id))
            .flatten();
        let run = self.spawn_watched(
            spec_for(force_new, stdin, ""),
            &display,
            job_id,
            approvals
                .as_mut()
                .map(|w| w as &mut dyn crate::runner::RunHooks),
        );
        if force_new && run.is_ok() {
            // The new session exists now. A failed run keeps the old size, so the next turn
            // rolls over again instead of resuming the oversized session unmeasured.
            save_harness_state(&state_path, &RolloverState::default());
        } else if force_new {
            tracing::warn!(
                channel = channel_id,
                job = job_id,
                fallback = "old size kept",
                "harness: forced-new run failed; size not reset"
            );
        }
        if ping && let Err(error) = fs::remove_dir_all(&dir) {
            tracing::warn!(channel = channel_id, path = %dir.display(), %error, "harness: ping dir not removed");
        }
        let text = match run {
            Ok(out) if self.owner_killed(ANVIL, channel_id, job_id, "main") => {
                // The partial session size still counts; no idle retry, no degenerate arm.
                if !ping {
                    self.harness_after(channel_id, job_id, &state_path, &out.stdout, &out.stderr);
                }
                return owner_killed_result().to_string();
            }
            Ok(out) => {
                let mut stderr_all = out.stderr.clone();
                let mut last = out;
                let mut text = harness::parse_result(&last.stdout, &last.stderr);
                if harness::result_kind(&last.stdout).as_deref()
                    == Some(crate::auth_alert::KIND_AUTH)
                {
                    let provider = &resolved.profile.provider;
                    tracing::error!(
                        channel = channel_id,
                        job = job_id,
                        provider = %provider,
                        source = "turn",
                        next = format!("!key {provider}"),
                        "auth: provider rejected key"
                    );
                    crate::auth_alert::global().raise(provider, "turn");
                    text = crate::auth_alert::reply(provider);
                }
                if !ping && text.contains(IDLE_TIMEOUT_MARK) {
                    // The same session resumed (never `--force-new` again): only the cut-off
                    // reply is lost. One retry; a second timeout is reported as is.
                    tracing::warn!(
                        channel = channel_id,
                        job = job_id,
                        delay_ms = self.idle_retry_delay.as_millis() as u64,
                        "harness: idle timeout; retrying once"
                    );
                    if self
                        .d
                        .procs
                        .wait_between_runs(job_id, self.idle_retry_delay)
                        || self.owner_killed(ANVIL, channel_id, job_id, "retry wait")
                    {
                        // The cut-off run did finish: its size counts. No retry.
                        self.harness_after(
                            channel_id,
                            job_id,
                            &state_path,
                            &last.stdout,
                            &last.stderr,
                        );
                        return owner_killed_result().to_string();
                    }
                    match self.spawn_watched(
                        spec_for(false, IDLE_RETRY_PROMPT.into(), ".retry"),
                        &display,
                        job_id,
                        approvals
                            .as_mut()
                            .map(|w| w as &mut dyn crate::runner::RunHooks),
                    ) {
                        Ok(retry) => {
                            stderr_all.push_str(&retry.stderr);
                            let result = harness::parse_result(&retry.stdout, &retry.stderr);
                            tracing::info!(
                                channel = channel_id,
                                job = job_id,
                                timed_out_again = result.contains(IDLE_TIMEOUT_MARK),
                                "harness: idle retry done"
                            );
                            text = with_rollover_notice(idle_retry_notice(), &result);
                            last = retry;
                        }
                        Err(e) => {
                            tracing::warn!(channel = channel_id, job = job_id, error = %log_preview(&e.to_string()), "harness: idle retry failed");
                            text = t!(
                                th: format!(
                                    "⚠️ connection ค้าง — retry ล้มเหลว\n{e}\nลองส่งข้อความใหม่อีกครั้ง\nดู log: `saengharness diag job {job_id}`"
                                ),
                                en: format!(
                                    "⚠️ Connection stalled; the retry failed\n{e}\nPlease send your message again\nSee the log: `saengharness diag job {job_id}`"
                                )
                            );
                        }
                    }
                }
                if self.owner_killed(ANVIL, channel_id, job_id, "retry") {
                    // As the main-run kill: the size counts, no degenerate arm, no reply.
                    self.harness_after(channel_id, job_id, &state_path, &last.stdout, &last.stderr);
                    return owner_killed_result().to_string();
                }
                if harness::collapsed(&last.stdout, &text) {
                    return self.recover_degenerate(&display, ping, channel_id, job_id);
                }
                if let Some(n) = harness::compact_notice(&stderr_all) {
                    tracing::info!(channel = channel_id, job = job_id, notice = %n, "harness: context compacted");
                    text = with_rollover_notice(&n, &text);
                }
                if let Some(n) = &notice {
                    text = with_rollover_notice(n, &text);
                }
                // Owner 2026-10-29: a wakeup set this turn is announced, never a silent 3am run.
                if let Some(n) = crate::wakeup::notice(&stderr_all, crate::lounge::now()) {
                    tracing::info!(channel = channel_id, job = job_id, notice = %n, "harness: wakeup requested");
                    text = with_rollover_notice(&n, &text);
                }
                // Owner 2026-11-09: the confirm card goes up after the reply (`jobs`).
                if let Some((task, _, why)) = crate::wakeup::last_marker(&stderr_all)
                    && task > 0
                {
                    lock(&self.wakeup_requests).insert(channel_id, (task, why));
                }
                if !ping {
                    self.harness_after(channel_id, job_id, &state_path, &last.stdout, &last.stderr);
                    let limit = d.settings.int(
                        keys::ORCHESTRATOR_STRIKES_BEFORE_OWNER,
                        i64::from(harness::STRIKE_FLOOR),
                        100,
                    );
                    let seen = crate::orchestrator::TurnViolations::from_stdout(
                        &last.stdout,
                        u32::try_from(limit).unwrap_or(harness::STRIKE_FLOOR), // silent-ok: clamped STRIKE_FLOOR..=100 above
                    );
                    match seen {
                        Some(v) => {
                            tracing::info!(
                                channel = channel_id,
                                job = job_id,
                                count = v.events.len(),
                                hard = v.hard,
                                strike = v.last().strike,
                                of = v.last().of,
                                "orchestrator: violation stashed"
                            );
                            lock(&self.violations).insert(channel_id, v);
                        }
                        None => {
                            lock(&self.violations).remove(&channel_id);
                        }
                    }
                    // A compaction this turn may have summarised the block away: re-send it whole.
                    let compacted = harness::compact_notice(&stderr_all).is_some();
                    save_inject_hash(&state_path, inject_hash.filter(|_| !compacted));
                }
                let usage = harness::usage_totals(&stderr_all);
                self.stash_billed(job_id, crate::budget::harness_billed(&usage));
                self.stash_turn_stats(job_id, harness::turn_stats(&usage));
                self.stash_usage(
                    channel_id,
                    job_id,
                    // The model this turn ran: the price key, even with no dashboard pick.
                    crate::turn_usage::TurnUsage {
                        model: Some(resolved.profile.model.clone()),
                        lines: if self.d.settings.bool(keys::EFFICIENCY_LEDGER) {
                            crate::call_usage::parse(&stderr_all)
                        } else {
                            Default::default()
                        },
                        ..crate::turn_usage::TurnUsage::from_harness(&usage)
                    },
                );
                tracing::info!(
                    channel = channel_id,
                    job = job_id,
                    calls = usage.calls,
                    input = usage.input,
                    output = usage.output,
                    cache_hit = usage.cache_hit,
                    len = text.chars().count(),
                    "harness: turn done"
                );
                text
            }
            Err(RunError::Degenerate) => {
                return self.recover_degenerate(&display, ping, channel_id, job_id);
            }
            Err(e) => {
                let mut text = format!("❌ {display} error: {e}");
                if let Some(n) = &notice {
                    text = with_rollover_notice(n, &text);
                }
                tracing::warn!(channel = channel_id, job = job_id, outcome = "error", error = %log_preview(&text), "harness: turn failed");
                text
            }
        };
        // Design ge-login-assist E: a ge_web route error (404 off, 503 blank url, 401 signed out)
        // reads as the readiness text + the `!ge login` hint, not the raw harness error.
        let text = match self
            .on_ge_web(&resolved)
            .then(|| crate::ge_web::control::friendly_route_error(&text))
            .flatten()
        {
            Some(friendly) => {
                tracing::warn!(op = "ge_web.turn", channel = channel_id, job = job_id, ping, raw = %log_preview(&text), "harness: ge_web route error mapped");
                friendly
            }
            None => text,
        };
        self.strip_followups(channel_id, text)
    }

    /// `_recover_from_degenerate_reply`: arm `--force-new` for the thread's next turn (never for
    /// a ping: its throwaway session is gone already) and say so.
    fn recover_degenerate(
        &self,
        display: &str,
        ping: bool,
        channel_id: u64,
        job_id: &str,
    ) -> String {
        let armed = !ping && self.d.sessions.arm_force_new(channel_id);
        tracing::warn!(
            channel = channel_id,
            job = job_id,
            armed,
            ping,
            "harness: degenerate reply; force-new armed"
        );
        harness::degenerate_notice(display)
    }

    /// The rollover prompt (`[rules ---] [repo rules ---] seed --- prompt`) and the owner
    /// notice (size notice plus the seed digest). Ends the thread's memory session.
    fn harness_seed(
        &self,
        backend: &str,
        prompt: &str,
        channel_id: u64,
        reason: RolloverReason,
        summary: Option<&str>,
        repo: Option<&str>,
    ) -> (String, String) {
        let d = &self.d;
        self.end_memory_session(channel_id, "rollover");
        let transcript = d.sessions.load_transcript(channel_id);
        let claude = ClaudeSettings::from_settings(&d.settings);
        let diff = repo
            .map(|r| git_diff_stat(Path::new(r)))
            // silent-ok: Option: no repo means an empty diff stat in the seed
            .unwrap_or_default();
        let (seed, digest) = seed_from(
            &format!("session too large ({})", reason.as_str()),
            summary,
            transcript.len(),
            &render_compacted(&transcript, claude.cold_verbatim_turns),
            &diff,
            claude.seed_max_chars,
        );
        let (rules, _) = d.rules.rules_section(backend);
        // The forced-new session's system prompt fences the root AGENTS.md (else CLAUDE.md).
        let context = repo_rules_context_with(repo.map(Path::new), true);
        let body = seed_then_prompt(&seed, prompt);
        let full = [rules.as_str(), context.as_str(), body.as_str()]
            .into_iter()
            .filter(|p| !p.is_empty())
            .collect::<Vec<_>>()
            .join(SEPARATOR);
        let mut notice = size_notice(
            reason.as_str(),
            if summary.is_some() {
                "summary"
            } else {
                "transcript"
            },
        );
        if !digest.is_empty() {
            notice = format!("{notice}\n{digest}");
        }
        tracing::info!(
            channel = channel_id,
            summary = summary.is_some(),
            seed_len = seed.chars().count(),
            turns = transcript.len(),
            "harness: rollover seeded"
        );
        (full, notice)
    }

    /// After a turn: the last call's input becomes the session size the next turn checks, and
    /// the reply's ask_user events replace the channel's stash (none = cleared), and the
    /// `send_file` events replace the channel's upload stash (chips come from the reply's
    /// `<suggest_followups>` block via `strip_followups`).
    fn harness_after(
        &self,
        channel_id: u64,
        job_id: &str,
        state_path: &Path,
        stdout: &str,
        stderr: &str,
    ) {
        if let Some(size) = harness::last_call_input(stderr) {
            let mut state = load_state(state_path);
            state.prefix_tokens = Some(size);
            save_harness_state(state_path, &state);
        }
        let asks = harness::ask_events(stdout);
        let mut stash = lock(&self.asks);
        if asks.is_empty() {
            stash.remove(&channel_id);
        } else {
            tracing::info!(
                channel = channel_id,
                job = job_id,
                count = asks.len(),
                "harness: ask_user stashed for the ask card"
            );
            stash.insert(channel_id, asks);
        }
        drop(stash);
        if let Some(dir) = state_path.parent()
            && let Some(reason) = crate::bsk_setup::take_request(dir)
        {
            tracing::info!(
                channel = channel_id,
                job = job_id,
                "harness: bsk install requested"
            );
            lock(&self.bsk_requests).insert(channel_id, reason);
        }
        let files = harness::sent_files(stdout);
        let mut sent = lock(&self.sent_files);
        if files.is_empty() {
            sent.remove(&channel_id);
        } else {
            tracing::info!(
                channel = channel_id,
                job = job_id,
                count = files.len(),
                "harness: send_file stashed"
            );
            sent.insert(channel_id, files);
        }
    }
}

/// The harness's cache-expiry gap (`harness::compact::DEFAULT_CACHE_EXPIRY_MS`, 30 min): past it
/// the next turn's first step may compact the old history.
const INJECT_STUB_MAX_IDLE: std::time::Duration = std::time::Duration::from_secs(30 * 60);

/// The saved session was written less than [`INJECT_STUB_MAX_IDLE`] ago (`main.json` mtime).
fn session_warm(dir: &Path) -> bool {
    let file = dir.join(format!("{}.json", harness::SESSION_ID));
    match fs::metadata(&file).and_then(|m| m.modified()) {
        Ok(at) => at.elapsed().is_ok_and(|age| age < INJECT_STUB_MAX_IDLE),
        Err(error) => {
            tracing::warn!(path = %file.display(), %error, next = "inject block sent whole", "harness: session age unreadable");
            false
        }
    }
}

/// Records the inject block hash the session got in full (`None` = send it whole next turn).
fn save_inject_hash(path: &Path, hash: Option<String>) {
    let mut state = load_state(path);
    if state.inject_hash != hash {
        state.inject_hash = hash;
        save_harness_state(path, &state);
    }
}

fn save_harness_state(path: &Path, state: &RolloverState) {
    if let Err(e) = save_state(path, state) {
        tracing::warn!(path = %path.display(), error = %e, "harness: rollover state save failed");
    }
}

/// Whether this turn is the bot's `!browser` command (read by [`browser_lite`]). The prompt is
/// the only per-job value that reaches a backend, so the command's own prefix is the marker.
/// The action set no longer depends on it (owner 2026-11-15: every turn gets every browser
/// action).
pub(crate) fn browser_turn(prompt: &str) -> bool {
    prompt.starts_with(crate::dispatch::commands::BROWSER_PROMPT_PREFIX)
}

/// Whether this `!browser` turn carries `--lite` ([`crate::dispatch::commands::BROWSER_LITE_NOTE`]).
pub(crate) fn browser_lite(prompt: &str) -> bool {
    browser_turn(prompt) && prompt.contains(crate::dispatch::commands::BROWSER_LITE_NOTE)
}

/// `env` plus [`common::llm::GuardLimits::BOT_IDLE_RETRY_ENV`]`=1` when the bot will retry this run on the
/// idle-timeout text (the first main run, not a ping, handoff or the retry itself): the harness
/// then logs that idle trip WARN instead of ERROR.
fn with_idle_retry_env(env: &[(String, String)], retried: bool) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = env
        .iter()
        .filter(|(k, _)| k != common::llm::GuardLimits::BOT_IDLE_RETRY_ENV)
        .cloned()
        .collect();
    if retried {
        out.push((
            common::llm::GuardLimits::BOT_IDLE_RETRY_ENV.to_string(),
            "1".to_string(),
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::browser_turn;
    use crate::dispatch::commands::BROWSER_PROMPT_PREFIX;

    /// A resolved profile on `base_url` (the fields `opencode_headers` reads only).
    fn resolved(base_url: &str) -> crate::profiles::Resolved {
        crate::profiles::Resolved {
            profile: common::config::profiles::Profile {
                name: "opencode_go".into(),
                display: None,
                provider: crate::opencode_go::PROVIDER.into(),
                model: "deepseek-v4.1-flash".into(),
                effort: None,
                context_tokens: None,
                max_output_tokens: None,
                tier: None,
                orchestrator: true,
            },
            provider: common::config::profiles::Provider {
                name: crate::opencode_go::PROVIDER.into(),
                display: None,
                base_url: base_url.into(),
                api_key: String::new(),
                peak: None,
                efforts: Vec::new(),
                last_profile: None,
            },
            source: crate::profiles::Source::Pinned,
        }
    }

    /// `[provider_opencode_go]`: every turn carries the OpenCode identity headers, one id per
    /// thread; every other provider carries none (`docs/opencode-go.md`).
    #[test]
    fn opencode_providers_get_the_identity_headers() {
        let (name, json) = super::opencode_headers(&resolved("https://opencode.ai/zen/go/v1"), 42)
            .expect("the OpenCode host gets headers");
        assert_eq!(name, "SAENGHARNESS_LLM_HEADERS");
        let value: serde_json::Value = serde_json::from_str(&json).expect("JSON");
        assert_eq!(
            value["x-opencode-session"],
            crate::opencode_go::session_id("42"),
            "one stable session per thread"
        );
        assert_eq!(
            super::opencode_headers(&resolved("https://api.deepseek.com"), 42),
            None
        );
    }

    #[test]
    fn lite_marks_only_a_browser_command_turn() {
        use super::browser_lite;
        use crate::dispatch::commands::BROWSER_LITE_NOTE;
        let plain = format!("{BROWSER_PROMPT_PREFIX}read example.com");
        assert!(!browser_lite(&plain));
        assert!(browser_lite(&format!(
            "{BROWSER_PROMPT_PREFIX}{BROWSER_LITE_NOTE}read it"
        )));
        assert!(!browser_lite(&format!("{BROWSER_LITE_NOTE}read it")));
    }

    #[test]
    fn only_the_browser_command_prompt_is_a_browser_turn() {
        assert!(browser_turn(&format!(
            "{BROWSER_PROMPT_PREFIX}open https://example.com and read it"
        )));
        assert!(!browser_turn("open https://example.com"));
        assert!(!browser_turn("!browser https://example.com"));
        assert!(!browser_turn(""));
    }
}
