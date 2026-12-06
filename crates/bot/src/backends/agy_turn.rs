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
use crate::claude::run::log_preview;
use crate::kill_job::is_error_result;
use crate::model_resolve::{AGY, Pick};
use crate::runner::{RunError, cli_env};
use crate::t;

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
        let saved = if ping { None } else { acp::read_session(&dir) };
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
        let agy = AgySettings::from_settings(&d.settings);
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
            let out = client.prompt(&session.id, text, timeout, &mut |p| feed.push(p));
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
        }
    }

    pub fn push(&mut self, p: &acp::Progress) {
        let step = match p {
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
