//! One Grok turn over ACP: one `grok agent stdio` process per turn through the shared client
//! (`agy::acp`, `Flavor::Grok`). Mirrors `agy_turn.rs` (design `docs/designs/grok-cli-backend.md`,
//! doc `docs/grok-cli.md#turn-backendsgrok_turnrs`).

use std::fs;
use std::time::Duration;

use crate::agy::acp::{self, AcpClient, AcpError, Failure, Flavor, Launch, TurnOutcome, Watchdog};
use crate::agy::{extra_env, full_prompt};
use crate::claude::run::log_preview;
use crate::grok::login::sign_in_text;
use crate::grok::{DISPLAY_NAME, GrokSettings, feature_env, install_hint, turn_args};
use crate::kill_job::is_error_result;
use crate::model_resolve::{GROK, Pick};
use crate::runner::{RunError, cli_env};
use crate::t;

use super::{Backends, is_ping, ping_dir};

/// Limit on `initialize` + `authenticate` + session open + the pick (the prompt has its own,
/// `GROK_TIMEOUT_MS`): past it the agent is tree-killed.
pub const HANDSHAKE_LIMIT: Duration = Duration::from_secs(120);
/// Wait for `grok agent stdio` to exit by itself once its stdin closed, before the tree kill.
const EXIT_GRACE: Duration = Duration::from_secs(3);

impl Backends {
    /// Session dir, the thread's saved ACP session, the model pick, one `grok agent stdio`
    /// process, follow-up strip. A ping runs in a throwaway dir: no session read or saved.
    pub fn run_grok_turn(&self, prompt: &str, channel_id: u64, job_id: &str) -> String {
        let d = &self.d;
        let ping = is_ping(prompt);
        let dir = if ping {
            let dir = ping_dir(channel_id);
            if let Err(e) = fs::create_dir_all(&dir) {
                tracing::warn!(channel = channel_id, job = job_id, path = %dir.display(), error = %e, "grok: ping dir failed");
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
                    tracing::warn!(channel = channel_id, job = job_id, error = %log_preview(&e), "grok: session dir failed");
                    return e;
                }
            }
        };
        let saved = if ping {
            None
        } else {
            acp::read_flavor_session(&dir, Flavor::Grok)
        };
        let fresh = saved.is_none() && !ping;
        let pick = d.models.resolve(GROK, channel_id, true, None);
        tracing::info!(
            channel = channel_id,
            job = job_id,
            model = pick.model.as_deref().unwrap_or(""),
            effort = pick.effort.as_deref().unwrap_or(""),
            source = pick.source,
            ping,
            session = saved.as_deref().unwrap_or(""),
            resume = saved.is_some(),
            "grok: turn start"
        );
        let grok = GrokSettings::from_settings(&d.settings);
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
        extra.extend(feature_env());
        if !ping {
            extra.extend(self.keep_env(channel_id, &dir));
        }
        let launch = Launch {
            inputs: self.inputs(),
            args: turn_args(&grok.deny),
            cwd: dir.clone(),
            env: cli_env(
                std::env::vars(),
                &extra,
                &crate::agy::run::tool_dirs_from_env(),
                show,
            ),
            show_tool_consoles: show,
            job_id: (!job_id.is_empty()).then(|| job_id.to_string()),
        };
        let started = std::time::Instant::now();
        let reply = self.grok_acp_turn(
            &launch,
            saved.as_deref(),
            &pick,
            &text,
            Duration::from_millis(u64::try_from(grok.timeout_ms).unwrap_or(1000)),
            !ping,
            grok.command.as_deref().unwrap_or("grok"),
        );
        if ping && let Err(error) = fs::remove_dir_all(&dir) {
            tracing::warn!(channel = channel_id, path = %dir.display(), %error, "grok: ping dir not removed");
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
                    "grok: turn done"
                );
                self.stash_usage(channel_id, job_id, outcome.usage.clone());
                reply_text(&outcome)
            }
            Err(text) => {
                tracing::warn!(channel = channel_id, job = job_id, ms = started.elapsed().as_millis() as u64, outcome = "error", error = %log_preview(&text), "grok: turn failed");
                text
            }
        };
        self.strip_followups(channel_id, text)
    }

    /// Spawn `grok agent stdio`, handshake (+ `authenticate`), open or reopen the session (saved
    /// when `keep`), send the pick, one prompt; the process ends with the turn.
    #[allow(clippy::too_many_arguments)]
    fn grok_acp_turn(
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
        let mut conn = match (self.grok_spawn)(launch, &self.d.procs) {
            Ok(conn) => conn,
            Err(e) => {
                tracing::error!(job, cwd = %launch.cwd.display(), error = %e, kind = ?e.kind(), "grok: acp spawn failed");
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
        let mut client = AcpClient::with_flavor(reader, writer, Flavor::Grok);
        let env = launch.env.clone();
        client.env = Box::new(move |k| env.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone()));
        let cwd = launch.cwd.to_string_lossy().into_owned();
        let result = (|| {
            let guard = Watchdog::arm(conn.pid, HANDSHAKE_LIMIT);
            client.initialize()?;
            let session = client.open_session(&cwd, saved)?;
            if keep && !session.reopened {
                match acp::save_flavor_session(&launch.cwd, Flavor::Grok, &session.id) {
                    Ok(()) => tracing::info!(job, session = %session.id, "grok: acp session saved"),
                    Err(e) => tracing::error!(
                        job,
                        session = %session.id,
                        path = %launch.cwd.join(acp::GROK_SESSION_FILE).display(),
                        error = %e,
                        next = "next turn opens a new session (context lost)",
                        "grok: acp session save failed"
                    ),
                }
            }
            if let Some(b) = self.d.models.backend(GROK) {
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
                    tracing::warn!(job, session = %session.id, error = %e, next = "CLI default model", "grok: acp pick failed")
                }
                Ok(()) => {}
            }
            drop(guard);
            client.prompt(&session.id, text, timeout, &mut |_| {})
        })();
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
        tracing::info!(job, code = ?code, stderr_len = stderr.len(), "grok: acp process done");
        result.map_err(|e| failure_text(&e, &stderr, job))
    }
}

/// The reply of a finished prompt: the answer, the empty-answer note, or the CLI's notice marked
/// as an error.
fn reply_text(outcome: &TurnOutcome) -> String {
    if outcome.failure == Some(Failure::EmptyAnswer) {
        return t!(
            th: "⚠️ Grok ไม่ตอบอะไรกลับมา ลองส่งใหม่",
            en: "⚠️ Grok returned no answer; send it again"
        )
        .to_owned();
    }
    let text = outcome.text.trim();
    if text.is_empty() {
        return t!(
            th: format!("⚠️ Grok ไม่ได้ตอบอะไร (stop: {})", outcome.stop_reason),
            en: format!("⚠️ Grok returned no reply (stop: {})", outcome.stop_reason)
        );
    }
    if outcome.failure.is_some() && !is_error_result(text) {
        return format!("⚠️ {text}");
    }
    outcome.text.clone()
}

/// The owner-visible text of a failed ACP turn; `authRequired` names `!grok login`.
fn failure_text(e: &AcpError, stderr: &str, job: &str) -> String {
    match e {
        AcpError::AuthRequired { .. } => {
            tracing::warn!(
                job,
                reason = "auth required",
                next = "!grok login",
                "grok: turn needs sign-in"
            );
            format!(
                "{}\n{}",
                t!(th: "❌ Grok ต้อง sign in ก่อน", en: "❌ Grok needs a sign-in"),
                sign_in_text()
            )
        }
        AcpError::Timeout { ms, .. } => t!(
            th: format!("⏱️ Grok ไม่ตอบภายใน {} วินาที (`GROK_TIMEOUT_MS`) — ส่ง cancel แล้วปิด process", ms / 1000),
            en: format!("⏱️ Grok did not answer within {} s (`GROK_TIMEOUT_MS`) — cancel sent, process ended", ms / 1000)
        ),
        AcpError::Closed | AcpError::Io(_) => {
            let tail = common::text::clip_tail(stderr.trim(), 500);
            let tail = if tail.is_empty() {
                String::new()
            } else {
                format!(":\n{tail}")
            };
            t!(
                th: format!("❌ Grok ปิดไปก่อนตอบ{tail}"),
                en: format!("❌ Grok ended before answering{tail}")
            )
        }
        other => t!(
            th: format!("❌ Grok error: {other}"),
            en: format!("❌ Grok error: {other}")
        ),
    }
}
