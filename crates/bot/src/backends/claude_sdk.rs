//! One claude CLI run over the Agent SDK protocol (`CLAUDE_TRANSPORT = "sdk"`, design
//! `docs/designs/claude-sdk-protocol.md` CS.3): spawn `claude` with `SDK_ARGS` + the turn's flags,
//! `initialize`, the stdin text as one `user` message, read to the `result`, close. Same output
//! shape as the print run ([`RunOutput`]: the stream-json lines, stderr, how it ended), so
//! `claude::run::turn` (resume, rollover, retry, usage, compaction) does not change.
//! Doc: `docs/claude.md#transport`.

use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::agy::acp::Launch;
use crate::claude::permission::Policy;
use crate::claude::sdk::{SdkClient, SdkError};
use crate::runner::{RunEnd, RunError, RunHooks, RunOutput, Tick, Verdict};
use crate::watch::epoch_now;

use super::Backends;

/// Limit on the `initialize` answer.
pub const HANDSHAKE_LIMIT: Duration = Duration::from_secs(120);
/// How often the watchdog hooks run while the CLI is quiet.
pub const TICK: Duration = Duration::from_millis(500);
/// Wait for the CLI to exit by itself once its stdin closed, before the tree kill.
const EXIT_GRACE: Duration = Duration::from_secs(3);
/// Prompt limit when `SAENGHARNESS_WATCH_MAX_HOURS` is 0 (no cap).
const NO_CAP: Duration = Duration::from_secs(3650 * 24 * 3600);

/// `.job_<id><tag>.<ext>` in `cwd`, the runner's io file names: the main run's stdout is the
/// file the job's progress card reads (`session::job_io_paths`).
fn io_path(launch: &Launch, tag: &str, ext: &str) -> PathBuf {
    let id = launch.job_id.as_deref().unwrap_or("anon");
    launch.cwd.join(format!(".job_{id}{tag}.{ext}"))
}

impl Backends {
    /// One SDK-mode run of `claude` (`launch.args` = the whole argv after the exe), `text` as the
    /// prompt. The watchdog, pid marker and trace hooks run as for a print run; a trip, the
    /// watch cap or `!kill` sends `interrupt`, waits [`crate::claude::sdk::INTERRUPT_GRACE`] and
    /// ends the run as `RunEnd::Killed` with the lines so far.
    pub(super) fn run_claude_sdk(
        &self,
        launch: &Launch,
        text: &str,
        tag: &str,
    ) -> Result<RunOutput, RunError> {
        // silent-ok: Option job id: a side turn has none, "" = no job (as `spawn_watched`)
        let job_id = launch.job_id.clone().unwrap_or_default();
        let limits = self.watch_limits(&job_id, epoch_now());
        // Backstop past the watch cap: the watchdog's own trip (stashed for the trip notice)
        // normally stops the turn first, on a tick.
        let timeout = if limits.max_total_s > 0.0 {
            Duration::from_secs_f64(limits.max_total_s) + 2 * TICK
        } else {
            NO_CAP
        };
        self.watched("Claude", &job_id, tag, None, None, |hooks| {
            self.sdk_run(launch, text, tag, timeout, hooks)
        })
    }

    fn sdk_run(
        &self,
        launch: &Launch,
        text: &str,
        tag: &str,
        timeout: Duration,
        hooks: &mut dyn RunHooks,
    ) -> Result<RunOutput, RunError> {
        let job = launch.job_id.as_deref();
        let label = job.unwrap_or("-");
        let cli_path = launch
            .inputs
            .claude_command
            .clone()
            .unwrap_or_else(|| "claude".into());
        let mut conn = (self.claude_sdk_spawn)(launch, &self.d.procs).map_err(|e| {
            tracing::error!(job = label, cwd = %launch.cwd.display(), error = %e, kind = ?e.kind(), "claude: sdk spawn failed");
            if e.kind() == std::io::ErrorKind::NotFound {
                RunError::NotFound {
                    display: "Claude".into(),
                    path: cli_path.clone(),
                    hint: None,
                }
            } else {
                RunError::Other(e.to_string())
            }
        })?;
        if let Some(pid) = conn.pid {
            // silent-ok: an unresolvable exe only weakens the pending marker's image check
            let exe = common::process::Program::Claude
                .resolve(&launch.inputs)
                .map_or_else(|_| PathBuf::from(&cli_path), |r| r.exe);
            hooks.on_spawn(pid, &exe);
        }
        let (stdout_path, stderr_path) = (
            io_path(launch, tag, "stdout"),
            io_path(launch, tag, "stderr"),
        );
        let mut file = File::create(&stdout_path)
            .inspect_err(|e| tracing::warn!(job = label, path = %stdout_path.display(), error = %e, reason = "no live progress this run", "claude: sdk stdout file not created"))
            .ok();
        let reader = std::mem::replace(&mut conn.reader, Box::new(std::io::empty()));
        let writer = std::mem::replace(&mut conn.writer, Box::new(std::io::sink()));
        // Same list as the argv `--disallowedTools`: a call the CLI still asks about is denied.
        let deny = self
            .d
            .settings
            .list(common::config::keys::CLAUDE_DISALLOWED_TOOLS);
        tracing::info!(job = label, count = deny.len(), "claude: sdk deny list set");
        let mut client = SdkClient::new(reader, writer, Policy::deny_list(deny));
        let started = Instant::now();
        let mut lines: Vec<String> = Vec::new();
        let mut killed: Option<String> = None;
        let mut finished = false;
        let result = client
            .initialize(serde_json::json!({}), Some(HANDSHAKE_LIMIT))
            .map(|_| ())
            .and_then(|()| {
                client.prompt_with(text, timeout, Some(TICK), &mut |msg| {
                    let chunk = match msg {
                        Some(m) => {
                            let line = m.to_string();
                            if let Some(f) = file.as_mut()
                                && let Err(e) = writeln!(f, "{line}")
                            {
                                tracing::warn!(job = label, error = %e, reason = "live progress stops", "claude: sdk stdout write failed");
                                file = None;
                            }
                            if m.get("type").and_then(serde_json::Value::as_str) == Some("result") {
                                finished = true;
                                if let Some(id) = job {
                                    self.d.procs.mark_turn_finished(id);
                                }
                            }
                            lines.push(line.clone());
                            format!("{line}\n")
                        }
                        None => String::new(),
                    };
                    if killed.is_some() {
                        return true;
                    }
                    let tick = Tick {
                        chunk: &chunk,
                        stdout_path: &stdout_path,
                        finished,
                        elapsed: started.elapsed(),
                    };
                    if let Verdict::Kill(reason) = hooks.on_poll(&tick) {
                        killed = Some(reason);
                    } else if job.is_some_and(|id| self.d.procs.is_owner_killed(id)) {
                        killed = Some("owner kill".into());
                    }
                    killed.is_some()
                })
            });
        // Closing stdin ends the CLI; the tree kill follows the short grace either way.
        drop(client);
        let code = (conn.wait)(EXIT_GRACE);
        (conn.kill)();
        if let Some(pid) = conn.pid {
            if let Some(id) = job {
                self.d.procs.children.clear_job(id);
            }
            self.d.procs.children.discard(pid);
        }
        let stderr = conn.stderr_text();
        if let Err(e) = std::fs::write(&stderr_path, &stderr) {
            tracing::debug!(job = label, path = %stderr_path.display(), error = %e, "claude: sdk stderr file not written");
        }
        drop(file);
        hooks.before_cleanup(&stdout_path, &stderr_path);
        remove(&stdout_path, label);
        remove(&stderr_path, label);
        let ms = started.elapsed().as_millis() as u64;
        let end = match result {
            Ok(_) => RunEnd::Exited,
            Err(SdkError::Timeout { what, answered, .. }) if what == "prompt" => {
                let reason = killed.unwrap_or_else(|| "timeout".into());
                tracing::warn!(job = label, ms, answered, reason = %reason, "claude: sdk run stopped");
                RunEnd::Killed(reason)
            }
            Err(SdkError::Closed | SdkError::Io(_))
                if job.is_some_and(|id| self.d.procs.is_owner_killed(id)) =>
            {
                RunEnd::Killed("owner kill".into())
            }
            // The CLI ended early (a rejected `--resume`, a crash): the caller reads stderr.
            Err(e @ (SdkError::Closed | SdkError::Io(_))) => {
                tracing::warn!(job = label, ms, code = ?code, error = %e, stderr_len = stderr.len(), "claude: sdk cli ended early");
                RunEnd::Exited
            }
            Err(e) => {
                tracing::warn!(job = label, ms, error = %e, "claude: sdk run failed");
                return Err(RunError::Other(e.to_string()));
            }
        };
        tracing::info!(job = label, tag, ms, code = ?code, count = lines.len(), stderr_len = stderr.len(), "claude: sdk run done");
        Ok(RunOutput {
            code,
            stdout: lines.join("\n"),
            stderr,
            end,
        })
    }
}

fn remove(path: &Path, job: &str) {
    if let Err(e) = std::fs::remove_file(path)
        && e.kind() != std::io::ErrorKind::NotFound
    {
        tracing::debug!(job, path = %path.display(), error = %e, "claude: sdk io file not removed");
    }
}
