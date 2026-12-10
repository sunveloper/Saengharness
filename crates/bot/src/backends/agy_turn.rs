//! One Gemini (agy) turn over ACP: one `agy acp` process per turn (design
//! `docs/designs/agy-acp-backend.md`, doc `docs/agy.md#wiring-backendsagy_turnrs`).

use std::fs;
use std::time::Duration;

use crate::agy::acp::{
    self, AcpClient, AcpError, Launch, TurnOutcome, Watchdog, auth_required_maybe_network,
};
use crate::agy::login::{network_text, sign_in_text};
use crate::agy::run::{DISPLAY_NAME, install_hint, tool_dirs_from_env};
use crate::agy::{AgySettings, extra_env, full_prompt};
use crate::claude::rollover::{Limits, RolloverState, load_state, should_rollover};
use crate::claude::run::log_preview;
use crate::compact_offer::{self, Pre};
use crate::dispatch::TurnKind;
use crate::kill_job::is_error_result;
use crate::model_resolve::{AGY, Pick};
use crate::runner::{RunError, cli_env};
use crate::t;
use crate::turn_usage::TurnUsage;

use super::{Backends, is_ping, ping_dir};

/// Limit on `initialize` + session open + the model pick (the prompt has its own,
/// `AGY_TIMEOUT_MS`): past it the agent is tree-killed.
pub const HANDSHAKE_LIMIT: Duration = Duration::from_secs(120);
/// Wait for `agy acp` to exit by itself once its stdin closed, before the tree kill.
const EXIT_GRACE: Duration = Duration::from_secs(3);

impl Backends {
    pub(super) fn run_agy(&self, prompt: &str, channel_id: u64, job_id: &str) -> String {
        self.run_agy_turn(prompt, channel_id, job_id)
    }

    /// Session dir, the thread's saved ACP session, the model pick, one `agy acp` process,
    /// follow-up strip. A ping runs in a throwaway dir: no session read or saved on the thread.
    pub fn run_agy_turn(&self, prompt: &str, channel_id: u64, job_id: &str) -> String {
        let d = &self.d;
        let ping = is_ping(prompt);
        let dir = if ping {
            let dir = ping_dir(channel_id);
            if let Err(e) = fs::create_dir_all(&dir) {
                tracing::warn!(channel = channel_id, job = job_id, path = %dir.display(), error = %e, "agy: ping dir failed");
                return t!(
                    th: format!("❌ สร้าง session ชั่วคราวของ ping ไม่ได้: {e}"),
                    en: format!("❌ Cannot create the temporary ping session: {e}")
                );
            }
            dir
        } else {
            match d.sessions.prepare(channel_id) {
                Ok(dir) => dir,
                Err(e) => {
                    tracing::warn!(channel = channel_id, job = job_id, error = %log_preview(&e), "agy: session dir failed");
                    return e;
                }
            }
        };
        let agy = AgySettings::from_settings(&d.settings);
        let mut saved = if ping { None } else { acp::read_session(&dir) };
        // The job's pending marker carries the turn kind (the same seam as `watch_limits`); a
        // side turn has none and counts as the owner's.
        let kind = (!job_id.is_empty())
            .then(|| d.pending.kind(job_id))
            .flatten()
            .unwrap_or(TurnKind::Owner);
        let compact = if saved.is_some() {
            rollover_decision(&agy, kind, &dir, channel_id, job_id, &mut saved)
        } else {
            None
        };
        let fresh = saved.is_none() && !ping;
        if fresh {
            let synced = d.rules.sync_global_rules(AGY, None);
            tracing::info!(
                channel = channel_id,
                job = job_id,
                synced,
                reason = "new session",
                "agy: global rules sync"
            );
        }
        let pick = d.models.resolve(AGY, channel_id, true, None);
        tracing::info!(
            channel = channel_id,
            job = job_id,
            model = pick.model.as_deref().unwrap_or(""),
            effort = pick.effort.as_deref().unwrap_or(""),
            source = pick.source,
            ping,
            session = saved.as_deref().unwrap_or(""),
            resume = saved.is_some(),
            reason = if ping {
                "ping: throwaway dir"
            } else if saved.is_some() {
                "stored acp session"
            } else {
                "no stored acp session"
            },
            "agy: turn start"
        );
        let show = self.show_tool_consoles();
        // The recent-lounge prefix; a ping is a liveness check, no context.
        let lounge = if ping {
            Vec::new()
        } else {
            self.lounge_context()
        };
        let text = if fresh {
            // A new session starts with the memory prefix (context + session block).
            self.session_prefix(&full_prompt(&lounge, prompt), channel_id)
        } else {
            full_prompt(&lounge, prompt)
        };
        let mut extra = extra_env(&d.lounge_url);
        if !ping {
            extra.extend(self.keep_env(channel_id, &dir));
        }
        let launch = Launch {
            inputs: self.inputs(),
            args: acp::ARGS.iter().map(|a| (*a).to_owned()).collect(),
            cwd: dir.clone(),
            env: cli_env(std::env::vars(), &extra, &tool_dirs_from_env(), show),
            show_tool_consoles: show,
            job_id: (!job_id.is_empty()).then(|| job_id.to_string()),
        };
        let started = std::time::Instant::now();
        let reply = self.acp_turn(
            &launch,
            saved.as_deref(),
            &pick,
            &text,
            Duration::from_millis(u64::try_from(agy.timeout_ms).unwrap_or(1000)),
            !ping,
            agy.command.as_deref().unwrap_or("agy"),
            compact,
            channel_id,
        );
        if ping && let Err(error) = fs::remove_dir_all(&dir) {
            tracing::warn!(channel = channel_id, path = %dir.display(), %error, "agy: ping dir not removed");
        }
        let text = match reply {
            Ok(outcome) => {
                tracing::info!(
                    channel = channel_id,
                    job = job_id,
                    ms = started.elapsed().as_millis() as u64,
                    outcome = if outcome.failure.is_some() { "cli failure" } else { "ok" },
                    stop = %outcome.stop_reason,
                    len = outcome.text.chars().count(),
                    "agy: turn done"
                );
                self.stash_usage(channel_id, job_id, outcome.usage.clone());
                reply_text(&outcome)
            }
            Err(text) => {
                tracing::warn!(channel = channel_id, job = job_id, ms = started.elapsed().as_millis() as u64, outcome = "error", error = %log_preview(&text), "agy: turn failed");
                text
            }
        };
        let brain = crate::agy::watch::default_brain_dir(&d.home);
        self.strip_followups_in(channel_id, text, Some(brain))
    }

    /// The turn-end compact button inputs of a Gemini thread (same trigger as `rollover_decision`).
    pub(super) fn agy_offer_info(&self, dir: std::path::PathBuf) -> compact_offer::OfferInfo {
        let agy = AgySettings::from_settings(&self.d.settings);
        let (state, _) = load_agy_state(&dir.join(acp::AGY_STATE_FILE));
        let limits = Limits {
            max_turns: agy.rollover_turns,
            max_tokens: agy.rollover_tokens,
            push_min_tokens: 0,
        };
        let reached =
            should_rollover(state.turn_base, state.prefix_tokens, false, &limits).is_some();
        compact_offer::OfferInfo {
            dir,
            prefix: state.prefix_tokens,
            threshold: agy.rollover_tokens,
            reached,
            auto: agy.auto_compact,
        }
    }

    /// `!compact` on a Gemini thread: `/compact` on the saved ACP session, the same step as the
    /// pre-prompt path ([`compact_step`]). Blocking; the caller holds the channel's turn lock.
    /// A failure keeps the session (no clear) and answers the error.
    pub fn agy_compact_session(&self, channel: u64) -> String {
        let d = &self.d;
        let dir = d.sessions.dir(channel);
        let Some(saved) = acp::read_session(&dir) else {
            tracing::info!(
                op = "compact",
                backend = "agy",
                channel,
                outcome = "skipped",
                reason = "no saved session",
                "agy: compact"
            );
            return t!(
                th: "ℹ️ เธรดนี้ยังไม่มี session ของ Gemini ให้ compact",
                en: "ℹ️ This thread has no Gemini session to compact yet"
            )
            .to_string();
        };
        let state_path = dir.join(acp::AGY_STATE_FILE);
        let (mut state, mut extra) = load_agy_state(&state_path);
        if extra
            .commands
            .as_ref()
            .is_some_and(|c| !c.iter().any(|n| n == "compact"))
        {
            tracing::info!(
                op = "compact",
                backend = "agy",
                channel,
                outcome = "skipped",
                reason = "compact not advertised",
                next = "!clear",
                "agy: compact"
            );
            return t!(
                th: "ℹ️ session ของ Gemini นี้ไม่มีคำสั่ง `/compact` — ใช้ `!clear` เพื่อเริ่มใหม่",
                en: "ℹ️ This Gemini session has no `/compact` command — use `!clear` to start over"
            )
            .to_string();
        }
        let agy = AgySettings::from_settings(&d.settings);
        let launch = Launch {
            inputs: self.inputs(),
            args: acp::ARGS.iter().map(|a| (*a).to_owned()).collect(),
            cwd: dir.clone(),
            env: cli_env(
                std::env::vars(),
                &extra_env(&d.lounge_url),
                &tool_dirs_from_env(),
                self.show_tool_consoles(),
            ),
            show_tool_consoles: self.show_tool_consoles(),
            job_id: None,
        };
        let fail = |error: String| {
            tracing::error!(op = "compact", backend = "agy", channel, session = %saved, error = %error, next = "session kept, owner told", "agy: compact failed");
            t!(
                th: format!("❌ compact ไม่สำเร็จ: {error}"),
                en: format!("❌ Compaction failed: {error}")
            )
        };
        let mut conn = match (self.acp_spawn)(&launch, &d.procs) {
            Ok(conn) => conn,
            Err(e) => return fail(e.to_string()),
        };
        let reader = std::mem::replace(&mut conn.reader, Box::new(std::io::empty()));
        let writer = std::mem::replace(&mut conn.writer, Box::new(std::io::sink()));
        let mut client = AcpClient::new(reader, writer);
        let cwd = dir.to_string_lossy().into_owned();
        let limit = Duration::from_millis(u64::try_from(agy.compact_timeout_ms).unwrap_or(300_000));
        let before = state.prefix_tokens;
        let result: Result<Result<Option<u64>, String>, AcpError> = (|| {
            let guard = Watchdog::arm(conn.pid, HANDSHAKE_LIMIT);
            client.initialize()?;
            let session = client.open_session(&cwd, Some(&saved))?;
            drop(guard);
            if !session.reopened {
                return Ok(Err("the saved session could not be reopened".to_string()));
            }
            let mut feed = CardFeed::open(&launch);
            let step = compact_step(
                &mut client,
                &mut feed,
                &session.id,
                limit,
                "-",
                &mut state,
                &mut extra,
            )?;
            Ok(step.map(|_| {
                if client.commands.is_some() {
                    extra.commands = client.commands.clone();
                }
                feed.last_used
            }))
        })();
        drop(client);
        let code = (conn.wait)(EXIT_GRACE);
        (conn.kill)();
        if let Some(pid) = conn.pid {
            d.procs.children.discard(pid);
        }
        let stderr = conn.stderr_text();
        tracing::info!(op = "compact", backend = "agy", channel, code = ?code, stderr_len = stderr.len(), "agy: acp process done");
        match result {
            Err(e) => {
                let text = failure_text(&e, &stderr, "-");
                tracing::error!(op = "compact", backend = "agy", channel, error = %e, next = "session kept, owner told", "agy: compact failed");
                text
            }
            Ok(Err(error)) => fail(error),
            Ok(Ok(after)) => {
                save_agy_state(&state_path, &state, &extra, "-");
                compact_offer::clear(&dir);
                tracing::info!(op = "compact", backend = "agy", channel, outcome = "compacted", before = ?before, after = ?after, "agy: compact");
                let n = |v: Option<i64>| v.map_or("?".to_string(), |v| v.to_string());
                let (b, a) = (n(before), n(after.map(|u| u as i64)));
                t!(
                    th: format!("🗜️ compact แล้ว: ~{b} → ~{a} tokens"),
                    en: format!("🗜️ Compacted: ~{b} → ~{a} tokens")
                )
            }
        }
    }

    /// A repo goal reached `done` (`AGY_CLEAR_ON_GOAL_DONE`): clear the agy session of every
    /// agy thread bound to `repo_key`, so the next task starts with a fresh context. Returns the
    /// channels cleared.
    pub fn clear_agy_for_repo(&self, repo_key: &str) -> Vec<u64> {
        use common::config::keys;
        let d = &self.d;
        if !d.settings.bool(keys::AGY_CLEAR_ON_GOAL_DONE) {
            return Vec::new();
        }
        let Some(root) = d.sessions.dir(0).parent().map(std::path::Path::to_path_buf) else {
            return Vec::new();
        };
        let entries = match fs::read_dir(&root) {
            Ok(e) => e,
            Err(error) => {
                if error.kind() != std::io::ErrorKind::NotFound {
                    tracing::error!(op = "agy.rollover", event = "clear_failed", trigger = "goal_done", repo = repo_key, path = %root.display(), error = %error, next = "agy sessions kept", "agy: sessions dir unreadable");
                }
                return Vec::new();
            }
        };
        let mut cleared = Vec::new();
        for entry in entries.flatten() {
            let Some(channel) = entry
                .file_name()
                .to_str()
                .and_then(|n| n.parse::<u64>().ok())
            else {
                continue;
            };
            if d.sessions.get_backend(channel) != AGY {
                continue;
            }
            let bound =
                crate::memory_ui::project_of(d.sessions.load_pending_repo(channel).as_deref());
            if bound.as_deref() != Some(repo_key) {
                continue;
            }
            if acp::clear_session(&d.sessions.dir(channel)) {
                compact_offer::clear(&d.sessions.dir(channel));
                tracing::info!(
                    op = "agy.rollover",
                    event = "cleared",
                    trigger = "goal_done",
                    channel,
                    repo = repo_key,
                    "agy: session cleared"
                );
                cleared.push(channel);
            }
        }
        cleared
    }

    /// `AGY_FAST_ENABLED`: put the agy-fast MCP server on `client` and return its rules text.
    /// A failure logs and leaves the turn without agy-fast.
    fn mount_fast<W: std::io::Write>(
        &self,
        client: &mut AcpClient<W>,
        session_dir: &std::path::Path,
        job: &str,
    ) -> Option<String> {
        use common::config::keys;
        let node = self.d.settings.str(keys::AGY_FAST_NODE);
        let node = node.trim(); // default "node" comes from config.example.toml
        let enabled = self.d.settings.bool(keys::AGY_FAST_ENABLED);
        if enabled && !crate::agy::fast::node_on_path(node) {
            static LOGGED: std::sync::atomic::AtomicBool =
                std::sync::atomic::AtomicBool::new(false);
            if !LOGGED.swap(true, std::sync::atomic::Ordering::Relaxed) {
                tracing::info!(
                    op = "agy_fast.skip",
                    reason = "node_missing",
                    node,
                    next = "turns run without agy-fast",
                    "agy: agy-fast skipped"
                );
            }
            return None;
        }
        let data_dir = common::paths::Paths::new(
            self.d.settings.config_file(),
            self.d.settings.get(common::paths::DATA_DIR_KEY).as_deref(),
        )
        .data_dir;
        let dir = self.d.settings.str(keys::AGY_FAST_DIR);
        let dir = match crate::agy::fast::resolve(enabled, &dir, &data_dir)? {
            Ok(dir) => dir,
            Err(error) => {
                tracing::error!(op = "agy_fast.materialize", job, data_dir = %data_dir.display(), error = %error, next = "turn runs without agy-fast", "agy: agy-fast embedded copy failed");
                return None;
            }
        };
        let tools = self.d.settings.list(keys::AGY_FAST_TOOLS);
        let dir = dir.as_path();
        match crate::agy::fast::server(dir, node, &tools, &session_dir.join("agy-fast-cache")) {
            Ok(server) => {
                tracing::info!(op = "agy_fast.mount", job, tools = %if tools.is_empty() { "all".to_string() } else { tools.join(",") }, "agy: agy-fast mounted");
                client.mcp_servers = vec![server];
                crate::agy::fast::rules(dir)
            }
            Err(error) => {
                tracing::error!(op = "agy_fast.server", job, dir = %dir.display(), error = %error, next = "turn runs without agy-fast", "agy: agy-fast server failed");
                None
            }
        }
    }

    /// Spawn `agy acp`, handshake, open or reopen the session (saved when `keep`), send the pick,
    /// one prompt; the process ends with the turn. `Err` = the owner-visible failure text.
    #[allow(clippy::too_many_arguments)]
    fn acp_turn(
        &self,
        launch: &Launch,
        saved: Option<&str>,
        pick: &Pick,
        text: &str,
        timeout: Duration,
        keep: bool,
        cli_path: &str,
        compact: Option<(Duration, Pre)>,
        channel: u64,
    ) -> Result<TurnOutcome, String> {
        let job = launch.job_id.as_deref().unwrap_or("-");
        let mut conn = match (self.acp_spawn)(launch, &self.d.procs) {
            Ok(conn) => conn,
            Err(e) => {
                tracing::error!(job, cwd = %launch.cwd.display(), error = %e, kind = ?e.kind(), "agy: acp spawn failed");
                return Err(if e.kind() == std::io::ErrorKind::NotFound {
                    RunError::NotFound {
                        display: DISPLAY_NAME.into(),
                        path: cli_path.into(),
                        hint: Some(install_hint().into()),
                    }
                    .to_string()
                } else {
                    RunError::Other(e.to_string()).to_string()
                });
            }
        };
        let reader = std::mem::replace(&mut conn.reader, Box::new(std::io::empty()));
        let writer = std::mem::replace(&mut conn.writer, Box::new(std::io::sink()));
        let mut client = AcpClient::new(reader, writer);
        client.disabled_tools = self
            .d
            .settings
            .list(common::config::keys::AGY_DISABLED_TOOLS);
        let fast_rules = self.mount_fast(&mut client, &launch.cwd, job);
        let text = &match fast_rules {
            Some(rules) => format!("{rules}\n\n{text}"),
            None => text.to_string(),
        };
        let cwd = launch.cwd.to_string_lossy().into_owned();
        let result = (|| {
            let guard = Watchdog::arm(conn.pid, HANDSHAKE_LIMIT);
            client.initialize()?;
            let session = client.open_session(&cwd, saved)?;
            if keep && !session.reopened {
                match acp::save_session(&launch.cwd, &session.id) {
                    Ok(()) => tracing::info!(job, session = %session.id, "agy: acp session saved"),
                    Err(e) => tracing::error!(
                        job,
                        session = %session.id,
                        path = %launch.cwd.join(acp::SESSION_FILE).display(),
                        error = %e,
                        next = "next turn opens a new session (context lost)",
                        "agy: acp session save failed"
                    ),
                }
            }
            if let Some(b) = self.d.models.backend(AGY) {
                let offered: Vec<(String, String)> = session
                    .models
                    .iter()
                    .map(|m| (m.id.clone(), m.name.clone()))
                    .collect();
                b.store.discovered(&offered);
            }
            match client.apply_pick(&session, pick.model.as_deref(), pick.effort.as_deref()) {
                Err(e @ AcpError::AuthRequired { .. }) => return Err(e),
                Err(e) => {
                    tracing::warn!(job, session = %session.id, error = %e, next = "CLI default model", "agy: acp pick failed")
                }
                Ok(()) => {}
            }
            drop(guard);
            let mut feed = CardFeed::open(launch);
            let state_path = launch.cwd.join(acp::AGY_STATE_FILE);
            // A new session starts the counters over.
            let (mut state, mut extra) = if keep && session.reopened {
                load_agy_state(&state_path)
            } else {
                Default::default()
            };
            let mut compact_usage = None;
            let mut cleared = false;
            if let (true, Some((limit, pre))) = (keep && session.reopened, compact) {
                let step = compact_step(
                    &mut client,
                    &mut feed,
                    &session.id,
                    limit,
                    job,
                    &mut state,
                    &mut extra,
                )?;
                match step {
                    Ok(usage) => compact_usage = Some(usage),
                    Err(error) => {
                        extra.compact_failures += 1;
                        // Only the automatic path clears; an owner click or the ceiling keeps the session.
                        cleared = pre == Pre::Auto && extra.compact_failures >= 2;
                        tracing::warn!(op = "agy.rollover", event = "compact_failed", job, session = %session.id, error = %error, attempt = extra.compact_failures, pre = pre.as_str(), next = if cleared { "clear" } else { "continue" }, "agy: compact failed");
                        if cleared {
                            acp::clear_session(&launch.cwd);
                            tracing::info!(
                                op = "agy.rollover",
                                event = "cleared",
                                channel,
                                job,
                                trigger = "fallback",
                                "agy: session cleared"
                            );
                        }
                    }
                }
                // One attempt per click; a compact or clear starts the offer over.
                if cleared || pre == Pre::Armed || compact_usage.is_some() {
                    compact_offer::clear(&launch.cwd);
                }
                feed.last_used = None;
            }
            let mut out = client.prompt(&session.id, text, timeout, &mut |p| feed.push(p));
            // silent-ok: an Err is returned as `out` and handled by the caller
            if let Ok(o) = &mut out {
                if let Some(c) = compact_usage {
                    add_usage(&mut o.usage, &c);
                }
                if keep && !cleared && o.failure.is_none() {
                    state.turn_base += 1;
                    state.prefix_tokens = match feed.last_used {
                        Some(u) => Some(u as i64),
                        None => Some((o.usage.tokens.input + o.usage.tokens.cache_read) as i64),
                    };
                    if client.commands.is_some() {
                        extra.commands = client.commands.clone();
                    }
                    save_agy_state(&state_path, &state, &extra, job);
                }
            }
            tracing::info!(
                job,
                events = feed.events,
                thoughts = feed.thoughts,
                tools = feed.seen.len(),
                failed = feed.failed,
                "agy: card feed done"
            );
            out
        })();
        // Closing stdin ends `agy acp`; the tree kill follows the short grace either way.
        drop(client);
        let code = (conn.wait)(EXIT_GRACE);
        (conn.kill)();
        if let Some(pid) = conn.pid {
            if let Some(id) = &launch.job_id {
                self.d.procs.children.clear_job(id);
            }
            self.d.procs.children.discard(pid);
        }
        let stderr = conn.stderr_text();
        tracing::info!(job, code = ?code, stderr_len = stderr.len(), "agy: acp process done");
        result.map_err(|e| failure_text(&e, &stderr, job))
    }
}

/// Appends the turn's progress to the job's `.job_<id>.stdout` as agy `step_update` NDJSON, the
/// file the progress card tails ([`crate::live_progress::parse_agy`]); the ACP process has no
/// stdout of its own to give it. No job id (side turn, ping) = no file, no card.
pub struct CardFeed {
    file: Option<fs::File>,
    path: std::path::PathBuf,
    /// Tool call ids already written (an update repeats the call; the card shows it once).
    seen: std::collections::HashSet<String>,
    events: usize,
    thoughts: usize,
    failed: bool,
    /// `used` of the last `usage_update` (the session's prompt tokens).
    pub last_used: Option<u64>,
}

impl CardFeed {
    pub fn open(launch: &Launch) -> Self {
        let path = match &launch.job_id {
            Some(id) => crate::session::job_io_paths(&launch.cwd, id).0,
            None => std::path::PathBuf::new(),
        };
        let file = launch.job_id.as_ref().and_then(|id| {
            match fs::OpenOptions::new().create(true).append(true).open(&path) {
                Ok(f) => Some(f),
                Err(e) => {
                    tracing::warn!(job = %id, path = %path.display(), error = %e, next = "card shows no progress", "agy: card feed not opened");
                    None
                }
            }
        });
        Self {
            file,
            path,
            seen: Default::default(),
            events: 0,
            thoughts: 0,
            failed: false,
            last_used: None,
        }
    }

    pub fn push(&mut self, p: &acp::Progress) {
        let step = match p {
            acp::Progress::Context { used, .. } => {
                self.last_used = Some(*used);
                return;
            }
            acp::Progress::Message(t) => {
                serde_json::json!({"step_type": "agent_response", "text_delta": t})
            }
            acp::Progress::Thought(t) => {
                self.thoughts += 1;
                serde_json::json!({"step_type": "thought", "text_delta": t})
            }
            acp::Progress::Tool { id, title, .. } if self.seen.insert(id.clone()) => {
                serde_json::json!({"step_type": "tool", "state": "ACTIVE", "tool_name": title})
            }
            _ => return,
        };
        let Some(file) = self.file.as_mut() else {
            return;
        };
        use std::io::Write;
        let line = serde_json::json!({"event": "step_update", "step_update": step});
        if let Err(e) = writeln!(file, "{line}") {
            tracing::error!(path = %self.path.display(), error = %e, next = "card feed stops for this turn", "agy: card feed write failed");
            self.file = None;
            self.failed = true;
            return;
        }
        self.events += 1;
    }
}

/// Non-state fields of `agy_rollover.json`, next to the shared [`RolloverState`] ones.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AgyExtra {
    /// Command names the session advertised; `None` = unknown (assume `compact` is there).
    pub commands: Option<Vec<String>>,
    /// Consecutive failed `/compact` calls.
    pub compact_failures: u32,
}

pub fn load_agy_state(path: &std::path::Path) -> (RolloverState, AgyExtra) {
    let state = load_state(path);
    let mut extra = AgyExtra::default();
    let raw = match fs::read_to_string(path) {
        Ok(raw) => raw,
        Err(error) => {
            if error.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!(op = "agy.rollover", event = "state_read_failed", path = %path.display(), error = %error, next = "defaults used", "agy: rollover state unreadable");
            }
            return (state, extra);
        }
    };
    // silent-ok: corrupt JSON = defaults, the state is rewritten after this turn
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) {
        extra.commands = v.get("commands").and_then(|c| c.as_array()).map(|a| {
            a.iter()
                .filter_map(|n| n.as_str().map(str::to_string))
                .collect()
        });
        extra.compact_failures = v
            .get("compact_failures")
            .and_then(|n| n.as_u64())
            .unwrap_or(0) as u32;
    }
    (state, extra)
}

/// Atomic write (`.tmp` + rename); a failure logs ERROR and the counters restart next turn.
fn save_agy_state(path: &std::path::Path, s: &RolloverState, e: &AgyExtra, job: &str) {
    let body = serde_json::json!({
        "turn_base": s.turn_base,
        "prefix_tokens": s.prefix_tokens,
        "commands": e.commands,
        "compact_failures": e.compact_failures,
    })
    .to_string();
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    if let Err(error) = fs::write(&tmp, body).and_then(|()| fs::rename(&tmp, path)) {
        tracing::error!(op = "agy.rollover", event = "state_write_failed", job, path = %path.display(), error = %error, next = "counters reset next turn", "agy: rollover state write failed");
    }
}

fn add_usage(a: &mut TurnUsage, b: &TurnUsage) {
    a.tokens.input += b.tokens.input;
    a.tokens.output += b.tokens.output;
    a.tokens.cache_read += b.tokens.cache_read;
    a.tokens.cache_write_5m += b.tokens.cache_write_5m;
    a.tokens.cache_write_1h += b.tokens.cache_write_1h;
    a.reasoning += b.reasoning;
    a.calls += b.calls;
    a.reported_cost = match (a.reported_cost, b.reported_cost) {
        (Some(x), Some(y)) => Some(x + y),
        (x, y) => x.or(y),
    };
}

/// The `/compact` prompt on an open ACP session, shared by the pre-prompt path and `!compact`:
/// progress note, the prompt, then on success the counters restart at the new size
/// (`state`, `extra.compact_failures`). `Err(AcpError)` = sign-in needed (the caller aborts);
/// `Ok(Err(text))` = the compact failed (the caller counts it); `Ok(Ok(usage))` = compacted.
fn compact_step<W: std::io::Write>(
    client: &mut AcpClient<W>,
    feed: &mut CardFeed,
    session: &str,
    limit: Duration,
    job: &str,
    state: &mut RolloverState,
    extra: &mut AgyExtra,
) -> Result<Result<TurnUsage, String>, AcpError> {
    feed.push(&acp::Progress::Message(t!(
        th: "กำลังบีบอัด session (compact)\n".to_string(),
        en: "Compacting session\n".to_string()
    )));
    feed.last_used = None;
    let began = std::time::Instant::now();
    let used_before = state.prefix_tokens;
    let res = client.prompt(session, "/compact", limit, &mut |p| feed.push(p));
    match res {
        Err(e @ AcpError::AuthRequired { .. }) => Err(e),
        Err(e) => Ok(Err(e.to_string())),
        Ok(o) if o.failure.is_some() => Ok(Err(format!("failure {:?}", o.failure))),
        Ok(o) => {
            tracing::info!(op = "agy.rollover", event = "compacted", job, session, ms = began.elapsed().as_millis() as u64, used_before = ?used_before, used_after = ?feed.last_used, output_tokens = o.usage.tokens.output, "agy: session compacted");
            *state = RolloverState {
                turn_base: 0,
                prefix_tokens: feed.last_used.map(|u| u as i64),
                ..Default::default()
            };
            extra.compact_failures = 0;
            Ok(Ok(o.usage))
        }
    }
}

/// Before the owner's prompt of a reopened session: decide compact / clear / nothing from the
/// state file and [`compact_offer::mode`]. Clear (auto path, compact not advertised) drops
/// `saved`, so the turn opens `session/new`. `Some((timeout, pre))` = the turn sends `/compact`
/// first.
fn rollover_decision(
    agy: &AgySettings,
    kind: TurnKind,
    dir: &std::path::Path,
    channel: u64,
    job: &str,
    saved: &mut Option<String>,
) -> Option<(Duration, Pre)> {
    let (state, extra) = load_agy_state(&dir.join(acp::AGY_STATE_FILE));
    let limits = Limits {
        max_turns: agy.rollover_turns,
        max_tokens: agy.rollover_tokens,
        push_min_tokens: 0,
    };
    let reason = should_rollover(state.turn_base, state.prefix_tokens, false, &limits);
    let offer = compact_offer::load(dir);
    let pre = compact_offer::mode(
        agy.auto_compact,
        kind,
        reason.is_some(),
        state.prefix_tokens,
        agy.rollover_tokens,
        None,
        offer.armed,
    );
    let advertised = extra
        .commands
        .as_ref()
        .is_none_or(|c| c.iter().any(|n| n == "compact"));
    let action = match (pre, advertised) {
        (Pre::None, _) => "none",
        (Pre::Auto, false) => "clear",
        (_, true) => "compact",
        // Armed / ceiling without the command: nothing to send, the session stays.
        (_, false) => "none",
    };
    let why = if pre == Pre::None && reason.is_some() {
        "auto_off"
    } else {
        pre.as_str()
    };
    tracing::info!(op = "agy.rollover", event = "decision", channel, job, session = saved.as_deref().unwrap_or(""), turns = state.turn_base, prefix_tokens = ?state.prefix_tokens, reason = reason.map_or("none", |r| r.as_str()), kind = kind.as_str(), auto = agy.auto_compact, pre = why, advertised, action, "agy: rollover decision");
    match action {
        "compact" => Some((
            Duration::from_millis(u64::try_from(agy.compact_timeout_ms).unwrap_or(300_000)),
            pre,
        )),
        "clear" => {
            acp::clear_session(dir);
            *saved = None;
            tracing::info!(
                op = "agy.rollover",
                event = "cleared",
                channel,
                job,
                trigger = "fallback",
                "agy: session cleared"
            );
            compact_offer::clear(dir);
            None
        }
        _ => None,
    }
}

/// The reply of a finished prompt: the answer, or the CLI's own notice marked as an error.
fn reply_text(outcome: &TurnOutcome) -> String {
    let text = outcome.text.trim();
    if text.is_empty() {
        return t!(
            th: format!("⚠️ Gemini (agy) ไม่ได้ตอบอะไร (stop: {})", outcome.stop_reason),
            en: format!("⚠️ Gemini (agy) returned no reply (stop: {})", outcome.stop_reason)
        );
    }
    if outcome.failure.is_some() && !is_error_result(text) {
        return format!("⚠️ {text}");
    }
    outcome.text.clone()
}

/// The owner-visible text of a failed ACP turn; `authRequired` names the sign-in, or the network
/// when the CLI's log says the token may still be valid.
fn failure_text(e: &AcpError, stderr: &str, job: &str) -> String {
    match e {
        AcpError::AuthRequired { .. } if auth_required_maybe_network(stderr) => {
            tracing::warn!(
                job,
                reason = "auth required, CLI log says network",
                "agy: turn needs network"
            );
            network_text()
        }
        AcpError::AuthRequired { .. } => {
            tracing::warn!(
                job,
                reason = "auth required",
                next = "!agy login",
                "agy: turn needs sign-in"
            );
            format!(
                "{}\n{}",
                t!(th: "❌ Gemini (agy) ต้อง sign in ก่อน", en: "❌ Gemini (agy) needs a sign-in"),
                sign_in_text()
            )
        }
        AcpError::Timeout { ms, .. } => t!(
            th: format!("⏱️ Gemini (agy) ไม่ตอบภายใน {} วินาที (`AGY_TIMEOUT_MS`) — ส่ง cancel แล้วปิด process", ms / 1000),
            en: format!("⏱️ Gemini (agy) did not answer within {} s (`AGY_TIMEOUT_MS`) — cancel sent, process ended", ms / 1000)
        ),
        AcpError::Closed | AcpError::Io(_) => {
            let tail = common::text::clip_tail(stderr.trim(), 500);
            t!(
                th: format!("❌ Gemini (agy) ปิดไปก่อนตอบ{}", if tail.is_empty() { String::new() } else { format!(":\n{tail}") }),
                en: format!("❌ Gemini (agy) ended before answering{}", if tail.is_empty() { String::new() } else { format!(":\n{tail}") })
            )
        }
        other => t!(
            th: format!("❌ Gemini (agy) error: {other}"),
            en: format!("❌ Gemini (agy) error: {other}")
        ),
    }
}
