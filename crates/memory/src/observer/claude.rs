//! The claude haiku link: a locked-down one-shot `claude -p` (spike S5.1 argv), prompt on
//! stdin, stream-json out, child in a kill-on-close job.

use std::ffi::OsString;
use std::future::Future;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::Stdio;
use std::thread;
use std::time::{Duration, Instant};

use common::process::{
    ConsoleMode, JobObject, Program, ProgramInputs, SpawnSpec, kill_process_tree, std_command,
};
use serde_json::Value;

use super::chain::{Link, LinkFailure, LinkId};
use super::classify::{FailureKind, failure_kind};

/// Plugins the observer CLI must not load.
pub const OBSERVER_SETTINGS_JSON: &str = r#"{"enabledPlugins":{"cc-plugin-agents-md@builtin":false,"cc-plugin-telemetry@builtin":false,"cc-plugin-plugin-authoring@builtin":false}}"#;
const SETTINGS_FILE: &str = "observer_settings.json";
const POLL: Duration = Duration::from_millis(50);

/// Write [`OBSERVER_SETTINGS_JSON`] to `<dir>/observer_settings.json`.
pub fn write_observer_settings(dir: &Path) -> io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let path = dir.join(SETTINGS_FILE);
    std::fs::write(&path, OBSERVER_SETTINGS_JSON)?;
    Ok(path)
}

/// The S5.1 argv: no tools, no MCP, no setting sources, no session file, no `--bare`.
pub fn claude_args(system: &str, settings_path: &Path) -> Vec<OsString> {
    let mut args: Vec<OsString> = [
        "-p",
        "--output-format",
        "stream-json",
        "--verbose",
        "--model",
        "haiku",
        "--effort",
        "low",
        "--thinking",
        "disabled",
        "--tools",
        "",
        "--strict-mcp-config",
        "--setting-sources",
        "",
        "--settings",
    ]
    .iter()
    .map(OsString::from)
    .collect();
    args.push(settings_path.as_os_str().to_os_string());
    args.extend(
        [
            "--disable-slash-commands",
            "--no-session-persistence",
            "--permission-mode",
            "dontAsk",
            "--system-prompt",
            system,
        ]
        .iter()
        .map(OsString::from),
    );
    args
}

/// The child env: the parent's minus bot secrets, nested-CLI markers and its
/// `CLAUDE_CONFIG_DIR`, then `account` (the bot's `Accounts::env_for(effective_dir)`; empty =
/// `~/.claude`), consoles hidden.
pub fn child_env(
    parent: impl IntoIterator<Item = (OsString, OsString)>,
    account: &[(String, String)],
) -> Vec<(OsString, OsString)> {
    let mut env: Vec<(OsString, OsString)> = parent
        .into_iter()
        .filter(|(k, _)| {
            let k = k.to_string_lossy().to_ascii_uppercase();
            !matches!(
                k.as_str(),
                "DISCORD_BOT_TOKEN"
                    | "AZDO_PAT"
                    | "CLAUDECODE"
                    | "CLAUDE_PID"
                    | "SHOW_TOOL_CONSOLES"
                    | "CLAUDE_CONFIG_DIR"
            ) && !k.starts_with("CLAUDE_CODE_")
        })
        .collect();
    env.extend(account.iter().map(|(k, v)| (k.into(), v.into())));
    env.push(("SHOW_TOOL_CONSOLES".into(), "0".into()));
    env
}

/// The reply text of the last `result` event; an `is_error` result is classified.
pub fn parse_result(stdout: &str) -> Result<String, LinkFailure> {
    let result = stdout
        .lines()
        // silent-ok: non-JSON stdout lines are CLI noise; a missing result event is reported below
        .filter_map(|line| serde_json::from_str::<Value>(line.trim()).ok())
        .rfind(|v| v.get("type").and_then(Value::as_str) == Some("result"))
        .ok_or_else(|| LinkFailure {
            kind: FailureKind::Other,
            message: "no result event in claude output".to_string(),
        })?;
    let text = result
        .get("result")
        .and_then(Value::as_str)
        // silent-ok: Option, a result event without text is an empty reply
        .unwrap_or_default()
        .to_string();
    if result.get("is_error").and_then(Value::as_bool) == Some(true) {
        return Err(LinkFailure {
            kind: failure_kind(&text).unwrap_or(FailureKind::Other),
            message: text,
        });
    }
    Ok(text)
}

/// The haiku link. Runs the CLI on a blocking thread (the job handle is not `Send`) and
/// kills the tree itself at `timeout`, so a chain timeout never leaves a live child.
/// The env naming the Claude account the observer bills, read per call.
pub type AccountEnv = std::sync::Arc<dyn Fn() -> Vec<(String, String)> + Send + Sync>;

pub struct ClaudeLink {
    inputs: ProgramInputs,
    account: AccountEnv,
    settings_path: PathBuf,
    cwd: PathBuf,
    timeout: Duration,
}

impl ClaudeLink {
    /// `work_dir` holds the settings file and is the child's cwd.
    /// `account` = the bot's account env for the account new threads get (2026-10-27).
    pub fn new(
        inputs: ProgramInputs,
        work_dir: &Path,
        timeout: Duration,
        account: AccountEnv,
    ) -> io::Result<Self> {
        Ok(Self {
            account,
            settings_path: write_observer_settings(work_dir)?,
            cwd: work_dir.to_path_buf(),
            inputs,
            timeout,
        })
    }
}

impl Link for ClaudeLink {
    fn id(&self) -> LinkId {
        LinkId::Claude
    }

    fn call<'a>(
        &'a self,
        system: &'a str,
        user: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<String, LinkFailure>> + Send + 'a>> {
        let inputs = self.inputs.clone();
        let args = claude_args(system, &self.settings_path);
        let cwd = self.cwd.clone();
        let user = user.to_string();
        let timeout = self.timeout;
        let account = self.account.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || run(&inputs, args, cwd, &user, timeout, &account()))
                .await
                .unwrap_or_else(|e| Err(other(format!("claude task failed: {e}"))))
        })
    }
}

fn other(message: String) -> LinkFailure {
    LinkFailure {
        kind: FailureKind::Other,
        message,
    }
}

fn drain(pipe: Option<impl Read + Send + 'static>) -> thread::JoinHandle<String> {
    thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut p) = pipe
            && let Err(e) = p.read_to_end(&mut buf)
        {
            tracing::warn!(error = %e, "observer: claude pipe read failed");
        }
        String::from_utf8_lossy(&buf).into_owned()
    })
}

fn run(
    inputs: &ProgramInputs,
    args: Vec<OsString>,
    cwd: PathBuf,
    user: &str,
    timeout: Duration,
    account: &[(String, String)],
) -> Result<String, LinkFailure> {
    let program = Program::Claude;
    let spec = SpawnSpec {
        program: &program,
        inputs,
        args,
        cwd: Some(cwd),
        console: ConsoleMode::NoWindow,
        show_tool_consoles: false,
    };
    let mut cmd = std_command(&spec).map_err(|e| other(e.to_string()))?;
    cmd.env_clear()
        .envs(child_env(std::env::vars_os(), account))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd
        .spawn()
        .map_err(|e| other(format!("claude spawn failed: {e}")))?;
    let job = JobObject::new();
    job.assign(child.id());
    let stdin = child.stdin.take();
    let prompt = user.to_string();
    let writer = thread::spawn(move || {
        if let Some(mut s) = stdin
            && let Err(e) = s.write_all(prompt.as_bytes())
        {
            tracing::warn!(error = %e, "observer: claude stdin write failed");
        }
    });
    let out = drain(child.stdout.take());
    let err = drain(child.stderr.take());
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if Instant::now() < deadline => thread::sleep(POLL),
            Ok(None) => break None,
            Err(e) => {
                tracing::warn!(error = %e, "observer: claude wait failed");
                break None;
            }
        }
    };
    if status.is_none() {
        if !kill_process_tree(child.id())
            && let Err(e) = child.kill()
        {
            tracing::warn!(error = %e, "observer: claude kill failed");
        }
        if let Err(e) = child.wait() {
            tracing::warn!(error = %e, "observer: claude reap failed");
        }
    }
    drop(job);
    if writer.join().is_err() {
        tracing::warn!(
            reason = "stdin writer thread panicked",
            "observer: claude writer join failed"
        );
    }
    let (stdout, stderr) = (
        out.join().unwrap_or_else(|_| {
            tracing::warn!(
                reason = "stdout reader thread panicked",
                "observer: claude stdout join failed"
            );
            Default::default()
        }),
        err.join().unwrap_or_else(|_| {
            tracing::warn!(
                reason = "stderr reader thread panicked",
                "observer: claude stderr join failed"
            );
            Default::default()
        }),
    );
    if status.is_none() {
        return Err(LinkFailure {
            kind: FailureKind::Transport,
            message: format!("claude timed out after {} ms", timeout.as_millis()),
        });
    }
    parse_result(&stdout).map_err(|failure| {
        let stderr = stderr.trim();
        if failure.message.starts_with("no result event") && !stderr.is_empty() {
            LinkFailure {
                kind: failure_kind(stderr).unwrap_or(FailureKind::Other),
                message: stderr.to_string(),
            }
        } else {
            failure
        }
    })
}
