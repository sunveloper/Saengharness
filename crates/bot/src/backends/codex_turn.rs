//! One codex turn: one `codex [-c ..] app-server` process per turn through `codex::app_server`
//! (design `docs/designs/codex-cli-backend.md`, doc `docs/codex-cli.md#turn`). Handshake, model
//! list refresh (hourly), thread resume/start, one `turn/start`, then `account/rateLimits/read`
//! on the same process for the 5h / 7d bars.

use std::fs;
use std::sync::LazyLock;
use std::time::Duration;

use regex::Regex;

use crate::agy::acp::{Launch, Watchdog};
use crate::agy::{extra_env, full_prompt};
use crate::claude::run::log_preview;
use crate::codex::app_server::{
    AppServerClient, CodexError, Failure, RateLimits, ThreadOptions, TurnOutcome, read_thread,
    save_thread,
};
use crate::codex::login::sign_in_text;
use crate::codex::{CodexSettings, DISPLAY_NAME, child_env, install_hint, profile};
use crate::kill_job::is_error_result;
use crate::model_resolve::{CODEX, Pick};
use crate::runner::{RunError, cli_env};
use crate::t;

use super::{Backends, is_ping, ping_dir};

/// Limit on `initialize` + `model/list` + thread open (the turn has its own, `CODEX_TIMEOUT_MS`):
/// past it the process is tree-killed.
pub const HANDSHAKE_LIMIT: Duration = Duration::from_secs(120);
/// Limit on the `account/rateLimits/read` after the turn.
const LIMITS_LIMIT: Duration = Duration::from_secs(15);
/// Wait for `codex app-server` to exit by itself once its stdin closed, before the tree kill.
const EXIT_GRACE: Duration = Duration::from_secs(3);

/// An error text that names a missing or expired sign-in.
static AUTH: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)auth|not logged in|log ?in|sign ?in|unauthori[sz]ed|\b401\b")
        .expect("static auth regex")
});

impl Backends {
    /// Session dir, the thread's saved codex thread, the model pick, one `codex app-server`
    /// process, follow-up strip. A ping runs in a throwaway dir: no thread read or saved.
    pub fn run_codex_turn(&self, prompt: &str, channel_id: u64, job_id: &str) -> String {
        let d = &self.d;
        let ping = is_ping(prompt);
        let dir = if ping {
            let dir = ping_dir(channel_id);
            if let Err(e) = fs::create_dir_all(&dir) {
                tracing::warn!(channel = channel_id, job = job_id, path = %dir.display(), error = %e, "codex: ping dir failed");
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
                    tracing::warn!(channel = channel_id, job = job_id, error = %log_preview(&e), "codex: session dir failed");
                    return e;
                }
            }
        };
        let saved = if ping { None } else { read_thread(&dir) };
        let fresh = saved.is_none() && !ping;
        let pick = d.models.resolve(CODEX, channel_id, true, None);
        tracing::info!(
            channel = channel_id,
            job = job_id,
            model = pick.model.as_deref().unwrap_or(""),
            effort = pick.effort.as_deref().unwrap_or(""),
            source = pick.source,
            ping,
            thread = saved.as_deref().unwrap_or(""),
            resume = saved.is_some(),
            "codex: turn start"
        );
        let codex = CodexSettings::from_settings(&d.settings);
        let show = self.show_tool_consoles();
        let lounge = if ping {
            Vec::new()
        } else {
            self.lounge_context()
        };
        let text = if fresh {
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
            args: crate::codex::config::command_args(&codex.overrides),
            cwd: dir.clone(),
            env: child_env(cli_env(
                std::env::vars(),
                &extra,
                &crate::agy::run::tool_dirs_from_env(),
                show,
            )),
            show_tool_consoles: show,
            job_id: (!job_id.is_empty()).then(|| job_id.to_string()),
        };
        let started = std::time::Instant::now();
        let reply = self.codex_app_turn(&launch, saved.as_deref(), &pick, &text, &codex, !ping);
        if ping && let Err(error) = fs::remove_dir_all(&dir) {
            tracing::warn!(channel = channel_id, path = %dir.display(), %error, "codex: ping dir not removed");
        }
        let text = match reply {
            Ok(outcome) => {
                tracing::info!(
                    channel = channel_id,
                    job = job_id,
                    ms = started.elapsed().as_millis() as u64,
                    outcome = if outcome.failure.is_some() { "cli failure" } else { "ok" },
                    status = %outcome.status,
                    len = outcome.text.chars().count(),
                    "codex: turn done"
                );
                self.stash_usage(channel_id, job_id, outcome.usage.clone());
                reply_text(&outcome, self.codex_rate_limits().as_ref())
            }
            Err(text) => {
                tracing::warn!(channel = channel_id, job = job_id, ms = started.elapsed().as_millis() as u64, outcome = "error", error = %log_preview(&text), "codex: turn failed");
                text
            }
        };
        self.strip_followups(channel_id, text)
    }

    /// Spawn `codex app-server`, handshake, refresh the model list when due, open the thread
    /// (saved when `keep`), one turn, then the rate limits; the process ends with the turn.
    fn codex_app_turn(
        &self,
        launch: &Launch,
        saved: Option<&str>,
        pick: &Pick,
        text: &str,
        codex: &CodexSettings,
        keep: bool,
    ) -> Result<TurnOutcome, String> {
        let job = launch.job_id.as_deref().unwrap_or("-");
        let mut conn = match (self.codex_spawn)(launch, &self.d.procs) {
            Ok(conn) => conn,
            Err(e) => {
                tracing::error!(job, cwd = %launch.cwd.display(), error = %e, kind = ?e.kind(), "codex: app-server spawn failed");
                return Err(if e.kind() == std::io::ErrorKind::NotFound {
                    RunError::NotFound {
                        display: DISPLAY_NAME.into(),
                        path: codex.command.clone().unwrap_or_else(|| "codex".into()),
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
        let mut client = AppServerClient::new(reader, writer);
        client.stderr = Some(conn.stderr.clone());
        let cwd = launch.cwd.to_string_lossy().into_owned();
        let config =
            crate::codex::config::thread_config(&codex.web_search, &codex.disabled_features);
        let timeout = Duration::from_millis(u64::try_from(codex.timeout_ms).unwrap_or(1000));
        let result = (|| {
            let guard = Watchdog::arm(conn.pid, HANDSHAKE_LIMIT);
            client.initialize()?;
            if let Some(b) = self.d.models.backend(CODEX)
                && b.store.refresh_due()
            {
                match client.model_list() {
                    Ok(listed) => {
                        // Registers unknown ids with their ladder before the store reads them.
                        profile::listed_specs(&listed);
                        let offered: Vec<(String, String)> = listed
                            .iter()
                            .map(|m| (m.id.clone(), m.display_name.clone()))
                            .collect();
                        b.store.discovered(&offered);
                    }
                    Err(e @ (CodexError::Exited { .. } | CodexError::Io(_))) => return Err(e),
                    Err(e) => {
                        tracing::warn!(job, error = %e, next = "cached list", "codex: model/list failed")
                    }
                }
            }
            let model = pick.model.as_deref().filter(|m| !m.is_empty());
            let effort = profile::checked_effort(model, pick.effort.as_deref());
            let opts = ThreadOptions {
                cwd: &cwd,
                model,
                sandbox: &codex.sandbox,
                approval_policy: &codex.approval_policy,
                config: &config,
            };
            let thread = client.open_thread(saved, &opts)?;
            if keep && !thread.resumed {
                match save_thread(&launch.cwd, &thread.id) {
                    Ok(()) => tracing::info!(job, thread = %thread.id, "codex: thread saved"),
                    Err(e) => tracing::error!(
                        job,
                        thread = %thread.id,
                        path = %launch.cwd.join(crate::codex::app_server::THREAD_FILE).display(),
                        error = %e,
                        next = "next turn starts a new thread (context lost)",
                        "codex: thread save failed"
                    ),
                }
            }
            drop(guard);
            client.run_turn(
                &thread.id,
                text,
                model,
                effort.as_deref(),
                timeout,
                &mut |_| {},
            )
        })();
        // Same process, before it exits: the 5h / 7d windows (not after a dead process).
        if !matches!(
            result,
            Err(CodexError::Exited { .. } | CodexError::Io(_) | CodexError::Timeout { .. })
        ) {
            let guard = Watchdog::arm(conn.pid, LIMITS_LIMIT);
            match client.rate_limits() {
                Ok(limits) => {
                    tracing::info!(
                        job,
                        five_hour = ?limits.primary.as_ref().map(|w| w.used_percent),
                        seven_day = ?limits.secondary.as_ref().map(|w| w.used_percent),
                        "codex: rate limits read"
                    );
                    *super::lock(&self.codex_limits) = Some(limits);
                }
                Err(e) => {
                    tracing::warn!(job, error = %e, next = "keep the last bars", "codex: rate limits read failed")
                }
            }
            drop(guard);
        }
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
        tracing::info!(job, code = ?code, stderr_len = stderr.len(), "codex: app-server process done");
        result.map_err(|e| failure_text(&e, job, codex.timeout_ms))
    }

    /// The last `account/rateLimits/read` of a codex turn (this bot process).
    pub fn codex_rate_limits(&self) -> Option<RateLimits> {
        super::lock(&self.codex_limits).clone()
    }

    /// The codex bars: `5h` (`primary`) + `📅 7d` (`secondary`), each with its reset, from the
    /// last turn's `account/rateLimits/read`. `None` = not a codex thread or no read yet.
    pub fn codex_limits(&self, backend: &str) -> Option<crate::claude::usage::Limits> {
        if backend != CODEX {
            return None;
        }
        let limits = self.codex_rate_limits()?;
        let pct = |w: &Option<crate::codex::app_server::Window>| {
            w.as_ref()
                .map(|w| w.used_percent.round().clamp(0.0, 100.0) as i64)
        };
        let reset =
            |w: &Option<crate::codex::app_server::Window>| w.as_ref().and_then(|w| w.resets_at);
        let out = crate::claude::usage::Limits {
            five_hour: pct(&limits.primary),
            seven_day: pct(&limits.secondary),
            resets: crate::claude::usage::Resets {
                five_hour: reset(&limits.primary),
                seven_day: reset(&limits.secondary),
                month: None,
            },
            ..Default::default()
        };
        (out.five_hour.is_some() || out.seven_day.is_some()).then_some(out)
    }
}

/// The usage-limit reply, with the nearest reset of a spent window when known.
fn usage_limit_text(limits: Option<&RateLimits>) -> String {
    let reset = limits.and_then(|l| {
        [&l.primary, &l.secondary]
            .into_iter()
            .flatten()
            .filter(|w| w.used_percent >= 100.0)
            .filter_map(|w| w.resets_at)
            .max()
    });
    match reset {
        Some(at) => t!(
            th: format!("❌ ใช้ ChatGPT (Codex CLI) ครบโควตาแล้ว — รีเซ็ต <t:{at}:R>"),
            en: format!("❌ ChatGPT (Codex CLI) usage limit reached — resets <t:{at}:R>")
        ),
        None => t!(
            th: "❌ ใช้ ChatGPT (Codex CLI) ครบโควตาแล้ว — รอรีเซ็ตแล้วลองใหม่",
            en: "❌ ChatGPT (Codex CLI) usage limit reached — retry after the reset"
        )
        .to_owned(),
    }
}

/// The owner-visible text of a finished turn.
fn reply_text(outcome: &TurnOutcome, limits: Option<&RateLimits>) -> String {
    match &outcome.failure {
        Some(Failure::UsageLimit { .. }) => usage_limit_text(limits),
        Some(Failure::Turn { status, message }) => {
            if AUTH.is_match(message) {
                return login_hint(status);
            }
            let text = outcome.text.trim();
            if !text.is_empty() && !is_error_result(text) {
                return format!("⚠️ {text}");
            }
            t!(
                th: format!("❌ ChatGPT error ({status}): {message}"),
                en: format!("❌ ChatGPT error ({status}): {message}")
            )
        }
        None if outcome.text.trim().is_empty() => t!(
            th: "⚠️ ChatGPT ไม่ได้ตอบอะไร ลองส่งใหม่",
            en: "⚠️ ChatGPT returned no reply; send it again"
        )
        .to_owned(),
        None => outcome.text.clone(),
    }
}

fn login_hint(reason: &str) -> String {
    tracing::warn!(reason, next = "!codex login", "codex: turn needs sign-in");
    format!(
        "{}\n{}",
        t!(th: "❌ ChatGPT (Codex CLI) ต้อง sign in ก่อน", en: "❌ ChatGPT (Codex CLI) needs a sign-in"),
        sign_in_text()
    )
}

/// The owner-visible text of a failed turn; an auth error names `!codex login`.
fn failure_text(e: &CodexError, job: &str, timeout_ms: i64) -> String {
    match e {
        CodexError::Rpc { message, .. } if AUTH.is_match(message) => login_hint("rpc auth error"),
        CodexError::Timeout { .. } => t!(
            th: format!("⏱️ ChatGPT ไม่ตอบภายใน {} วินาที (`CODEX_TIMEOUT_MS`) — ส่ง turn/interrupt แล้วปิด process", timeout_ms / 1000),
            en: format!("⏱️ ChatGPT did not answer within {} s (`CODEX_TIMEOUT_MS`) — turn/interrupt sent, process ended", timeout_ms / 1000)
        ),
        CodexError::Exited { stderr } => {
            let tail = common::redact::global().redact(common::text::clip_tail(stderr.trim(), 500));
            tracing::warn!(
                job,
                stderr_len = stderr.len(),
                "codex: app-server ended before the answer"
            );
            if AUTH.is_match(&tail) {
                return login_hint("exit auth error");
            }
            let tail = if tail.is_empty() {
                String::new()
            } else {
                format!(":\n{tail}")
            };
            t!(
                th: format!("❌ ChatGPT (Codex CLI) ปิดไปก่อนตอบ{tail}"),
                en: format!("❌ ChatGPT (Codex CLI) ended before answering{tail}")
            )
        }
        other => t!(
            th: format!("❌ ChatGPT error: {other}"),
            en: format!("❌ ChatGPT error: {other}")
        ),
    }
}
