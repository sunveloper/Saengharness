//! One gemini (agy) turn.

use std::fs;

use crate::agy::profile::Profile;
use crate::agy::run::{Attempt, DISPLAY_NAME, StallHooks, Turn, run_turn, tool_dirs_from_env};
use crate::agy::watch::default_brain_dir;
use crate::agy::{AgySettings, extra_env, full_prompt, read_conversation_id, stdin_line};
use crate::claude::run::log_preview;
use crate::model_resolve::AGY;
use crate::runner::{RunLimits, cli_env};
use crate::t;

use super::{Backends, is_ping, ping_dir};

/// The error text a Gemini (`agy`) turn returns instead of running (2026-12-02).
pub const DISABLED: &str = "Gemini (agy) is disabled";

impl Backends {
    /// Retired (2026-12-02): Gemini (`agy`) is disabled, so a turn refuses before any spawn. The
    /// code stays compiled so an old stored backend key still resolves and answers this text
    /// instead of a turn.
    pub(super) fn run_agy(&self, _prompt: &str, channel_id: u64, job_id: &str) -> String {
        tracing::error!(
            op = "agy.turn",
            channel = channel_id,
            job = job_id,
            outcome = "refused",
            reason = "Gemini (agy) is disabled",
            next = "switch the thread backend",
            "agy: turn refused"
        );
        DISABLED.to_owned()
    }

    /// Session dir, model flags, stdin line, up to two attempts under the stall watch +
    /// watchdog, follow-up strip. A ping runs in a throwaway dir: no conversation resumed or
    /// saved on the thread.
    ///
    /// Retired (2026-12-02): production reaches only [`Self::run_agy`], which refuses; the body
    /// stays compiled and `pub` so its own tests keep covering the retained code.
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
        let conversation_id = read_conversation_id(&dir);
        let fresh = conversation_id.is_none() && !ping;
        if fresh {
            let synced = d.rules.sync_global_rules(AGY, None);
            tracing::info!(
                channel = channel_id,
                job = job_id,
                synced,
                reason = "new conversation",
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
            session = conversation_id.as_deref().unwrap_or(""),
            resume = conversation_id.is_some(),
            reason = if ping {
                "ping: throwaway dir"
            } else if conversation_id.is_some() {
                "stored conversation id"
            } else {
                "no stored conversation id"
            },
            "agy: turn start"
        );
        // ponytail: no dashboard agy profile store wired; the thread pick alone decides.
        let (flags, badge) = Profile::from_json("{}").cli_flags(
            pick.model.as_deref().unwrap_or(""),
            "",
            pick.effort.as_deref().unwrap_or(""),
        );
        let agy = AgySettings::from_settings(&d.settings);
        let show = self.show_tool_consoles();
        // The recent-lounge prefix; a ping is a liveness check, no context.
        let lounge = if ping {
            Vec::new()
        } else {
            self.lounge_context()
        };
        let turn = Turn {
            session_dir: dir.clone(),
            inputs: self.inputs(),
            cli_path: agy.command.clone().unwrap_or_else(|| "agy".into()),
            timeout_ms: agy.timeout_ms,
            flags,
            // silent-ok: Option badge: none means an empty badge
            badge: badge.unwrap_or_default(),
            stdin: stdin_line(&if fresh {
                // A fresh conversation starts with the memory prefix (context + session block).
                self.session_prefix(&full_prompt(&lounge, prompt), channel_id)
            } else {
                full_prompt(&lounge, prompt)
            }),
            conversation_id,
            env: cli_env(
                std::env::vars(),
                &extra_env(&d.lounge_url),
                &tool_dirs_from_env(),
                show,
            ),
            job_id: (!job_id.is_empty()).then(|| job_id.to_string()),
            show_tool_consoles: show,
            limits: RunLimits::default(),
        };
        let brain = default_brain_dir(&d.home);
        let reply = run_turn(&turn, &mut |_badge| {}, &mut |spec| {
            let mut stall = StallHooks::new(&brain);
            let output = self.spawn_watched(spec, DISPLAY_NAME, job_id, Some(&mut stall))?;
            Ok(Attempt {
                output,
                verdict: stall.verdict,
            })
        });
        if ping && let Err(error) = fs::remove_dir_all(&dir) {
            tracing::warn!(channel = channel_id, path = %dir.display(), %error, "agy: ping dir not removed");
        }
        let text = match reply {
            Ok(r) => {
                tracing::info!(
                    channel = channel_id,
                    job = job_id,
                    outcome = "ok",
                    len = r.text.chars().count(),
                    "agy: turn done"
                );
                if let Some(usage) = &r.usage {
                    self.stash_usage(
                        channel_id,
                        job_id,
                        crate::turn_usage::TurnUsage::from_agy(usage),
                    );
                }
                r.text
            }
            Err(e) => {
                let text = e.to_string();
                tracing::warn!(channel = channel_id, job = job_id, outcome = "error", error = %log_preview(&text), "agy: turn failed");
                text
            }
        };
        self.strip_followups(channel_id, text)
    }
}
