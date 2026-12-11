// From Codebuff (Apache-2.0), translated to Rust and modified; see docs/third-party-notices.md.
//! `saengharness harness run --headless`: one agent turn, session persisted by id.

use std::io::{IsTerminal, Read, Write};
use std::path::{Path, PathBuf};

use clap::Parser;
use clap::error::ErrorKind;

use crate::agent::{self, Host, Runner, Turn};
use crate::events::{Emitter, Event};
use crate::session::{self, Output, RunState};

pub const EXIT_OK: u8 = 0;
pub const EXIT_INTERNAL: u8 = 1;
pub const EXIT_USAGE: u8 = 2;
pub const EXIT_SESSION_CORRUPT: u8 = 3;
pub const EXIT_RUN_FAILED: u8 = 4;
/// The pre-call file guard stopped an orchestrator turn (docs/orchestrator.md#guard-engine).
pub const EXIT_POLICY_VIOLATION: u8 = 5;

/// Shown for `--help` (stdout, exit 0) and a bare invocation (stderr, exit 2).
pub const USAGE: &str = r#"saengharness harness run --headless --session-id <id> [options]

Run one agent turn headlessly and persist/resume a session by id.

Options:
  --session-id <id>    Session id: which persisted session to resume or create (required)
  --prompt <text>      Prompt for this turn (default: read stdin)
  --agent <agent-id>   Agent id to run (default: base3)
  --model <model-id>   Override the agent's model (e.g. deepseek-v4-pro)
  --cwd <path>         Working directory (default: current directory)
  --session-dir <path> Directory for session state files (default: ~/.saengharness/sessions)
  --read-allow <dir>   Directory whose files bypass the read_files gitignore check
                       (repeatable; the session dir is always allowed)
  --read-allow-all     Disable the read_files gitignore check entirely (the .env
                       policy still applies)
  --json               Emit one JSON object per line (events + final run_result)
  --events-file <path> Also write every event as a JSON line to <path> (truncated)
  --force-new          Discard any existing session with this id and start fresh
  -h, --help           Show this help message

Example:
  saengharness harness run --headless --session-id demo --prompt "Fix the login bug" --json

Compact a stored session now (no model call):
  saengharness harness compact --session-id <id> [--session-dir <path>]
"#;

#[derive(Parser, Debug)]
#[command(
    name = "saengharness harness",
    override_help = USAGE,
    disable_version_flag = true
)]
struct Flags {
    /// Accepted for clarity; the mode is the only one.
    #[arg(long)]
    headless: bool,
    #[arg(long)]
    session_id: Option<String>,
    #[arg(long)]
    prompt: Option<String>,
    #[arg(long)]
    agent: Option<String>,
    #[arg(long)]
    model: Option<String>,
    #[arg(long)]
    cwd: Option<PathBuf>,
    #[arg(long)]
    session_dir: Option<PathBuf>,
    #[arg(long)]
    read_allow: Vec<PathBuf>,
    #[arg(long)]
    read_allow_all: bool,
    /// A read-only sub-agent: no `write_file` / `str_replace` (the `agent` tool's `read_only`).
    #[arg(long)]
    read_only: bool,
    #[arg(long)]
    json: bool,
    #[arg(long)]
    events_file: Option<PathBuf>,
    #[arg(long)]
    force_new: bool,
    /// The leading `run` word and any excess words are tolerated and ignored.
    #[arg(hide = true)]
    rest: Vec<String>,
}

impl Flags {
    fn is_bare(&self) -> bool {
        !(self.headless
            || self.session_id.is_some()
            || self.prompt.is_some()
            || self.agent.is_some()
            || self.model.is_some()
            || self.cwd.is_some()
            || self.session_dir.is_some()
            || !self.read_allow.is_empty()
            || self.read_allow_all
            || self.read_only
            || self.json
            || self.force_new)
    }
}

/// Empty string = absent.
fn non_empty(value: Option<String>) -> Option<String> {
    value.filter(|v| !v.is_empty())
}

/// Process entry for `saengharness harness <args>`: real stdin/stdout/stderr, own runtime.
pub fn main(args: Vec<String>, runner: &mut impl Runner) -> u8 {
    if args.first().is_some_and(|a| a == "compact") {
        return run_compact(&args, &mut std::io::stdout(), &mut std::io::stderr());
    }
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(e) => {
            eprintln!("error: cannot start runtime: {e}");
            return EXIT_INTERNAL;
        }
    };
    let stdin = || {
        let mut stdin = std::io::stdin();
        if stdin.is_terminal() {
            return Ok(String::new());
        }
        let mut text = String::new();
        stdin.read_to_string(&mut text).map(|_| text)
    };
    let (mut out, mut err) = (std::io::stdout(), std::io::stderr());
    let code = runtime.block_on(run_headless(&args, stdin, &mut out, &mut err, runner));
    // A killed background task's orphaned grandchild can hold a pipe whose blocking reader would
    // keep a plain runtime drop waiting until that grandchild exits.
    runtime.shutdown_background();
    code
}

/// Run one headless turn; returns the exit code. `args` excludes the program name.
pub async fn run_headless(
    args: &[String],
    stdin: impl FnOnce() -> std::io::Result<String>,
    out: &mut dyn Write,
    err: &mut dyn Write,
    runner: &mut impl Runner,
) -> u8 {
    // 1. Flags.
    let argv = std::iter::once("saengharness harness".to_string()).chain(args.iter().cloned());
    let flags = match Flags::try_parse_from(argv) {
        Ok(flags) => flags,
        Err(e) if e.kind() == ErrorKind::DisplayHelp => {
            let _ = write!(out, "{USAGE}"); // silent-ok: stderr/stdout is the only channel; a failed write to it cannot be reported elsewhere
            return EXIT_OK;
        }
        Err(e) => {
            let _ = write!(err, "{}", e.render()); // silent-ok: stderr/stdout is the only channel; a failed write to it cannot be reported elsewhere
            return EXIT_USAGE;
        }
    };
    if flags.is_bare() {
        let _ = writeln!(err, "{USAGE}"); // silent-ok: stderr/stdout is the only channel; a failed write to it cannot be reported elsewhere
        return EXIT_USAGE;
    }
    let Some(session_id) = non_empty(flags.session_id.clone()) else {
        // silent-ok: stderr/stdout is the only channel; a failed write to it cannot be reported elsewhere
        let _ = writeln!(
            err,
            "error: --session-id <id> is required. Example: saengharness harness run --headless --session-id my-session --prompt \"Fix the login bug\""
        );
        return EXIT_USAGE;
    };

    // 2. Prompt: flag, else stdin.
    let prompt = match non_empty(flags.prompt.clone()) {
        Some(prompt) => prompt,
        None => match stdin() {
            Ok(text) => text.trim().to_string(),
            Err(e) => {
                let _ = writeln!(err, "error: failed to read prompt from stdin: {e}"); // silent-ok: stderr/stdout is the only channel; a failed write to it cannot be reported elsewhere
                return EXIT_USAGE;
            }
        },
    };
    if prompt.trim().is_empty() {
        // silent-ok: stderr/stdout is the only channel; a failed write to it cannot be reported elsewhere
        let _ = writeln!(
            err,
            "error: no prompt provided. Pass --prompt <text> or pipe the prompt via stdin."
        );
        return EXIT_USAGE;
    }

    // 3. Session id.
    if let Err(message) = session::check_id(&session_id) {
        let _ = writeln!(err, "error: {message}"); // silent-ok: stderr/stdout is the only channel; a failed write to it cannot be reported elsewhere
        return EXIT_USAGE;
    }

    // 4. Working directory: checked, never chdir'd (tools take it explicitly).
    let cwd = match &flags.cwd {
        Some(cwd) => match std::fs::metadata(cwd) {
            Ok(meta) if meta.is_dir() => cwd.clone(),
            Ok(_) => {
                // silent-ok: stderr/stdout is the only channel; a failed write to it cannot be reported elsewhere
                let _ = writeln!(
                    err,
                    "error: cannot use --cwd \"{}\": not a directory",
                    cwd.display()
                );
                return EXIT_USAGE;
            }
            Err(e) => {
                let _ = writeln!(err, "error: cannot use --cwd \"{}\": {e}", cwd.display()); // silent-ok: stderr/stdout is the only channel; a failed write to it cannot be reported elsewhere
                return EXIT_USAGE;
            }
        },
        None => match std::env::current_dir() {
            Ok(cwd) => cwd,
            Err(e) => {
                let _ = writeln!(err, "error: cannot read the current directory: {e}"); // silent-ok: stderr/stdout is the only channel; a failed write to it cannot be reported elsewhere
                return EXIT_INTERNAL;
            }
        },
    };

    // 5. Load (or discard) the session.
    let session_dir = flags
        .session_dir
        .clone()
        .unwrap_or_else(default_session_dir);
    let file = session::file_path(&session_dir, &session_id);
    let previous = if flags.force_new {
        if file.exists() {
            // silent-ok: stderr/stdout is the only channel; a failed write to it cannot be reported elsewhere
            let _ = writeln!(
                err,
                "[headless] --force-new: discarding existing session \"{session_id}\" ({})",
                file.display()
            );
        }
        None
    } else {
        match session::load(&file) {
            Ok(previous) => previous,
            Err(message) => {
                let _ = writeln!(err, "error: {message}"); // silent-ok: stderr/stdout is the only channel; a failed write to it cannot be reported elsewhere
                return EXIT_SESSION_CORRUPT;
            }
        }
    };

    // 6. Agent.
    let agent_id = non_empty(flags.agent.clone()).unwrap_or_else(|| agent::DEFAULT_AGENT.into());
    let agent = match agent::resolve(&agent_id, non_empty(flags.model.clone()).as_deref()) {
        Ok(agent) => agent,
        Err(message) => {
            let _ = writeln!(err, "error: {message}"); // silent-ok: stderr/stdout is the only channel; a failed write to it cannot be reported elsewhere
            return EXIT_USAGE;
        }
    };
    // A sub-agent with no profile runs the same agent and model.
    crate::tools::agents::set_parent_for(&agent, &session_dir);
    // Before the tools are built (`tools_for` runs per turn): a read-only child has no edit tools.
    crate::tools::set_read_only(flags.read_only);
    let mut read_allow = vec![session_dir.clone()];
    for dir in flags
        .read_allow
        .iter()
        .filter(|d| !d.as_os_str().is_empty())
    {
        if !read_allow.contains(dir) {
            read_allow.push(dir.clone());
        }
    }

    // 7. Run one turn.
    let mut emitter = Emitter::new(out, err, flags.json);
    if let Some(path) = &flags.events_file {
        match std::fs::File::create(path) {
            Ok(file) => emitter = emitter.with_events_file(file),
            Err(e) => emitter.line(&format!(
                "warning: events file {} not opened: {e}",
                path.display()
            )),
        }
    }
    let mut host = TurnHost {
        emitter,
        file: &file,
    };
    let turn = Turn {
        agent: &agent,
        prompt: &prompt,
        previous,
        cwd: &cwd,
        session_dir: &session_dir,
        read_allow: &read_allow,
        read_allow_all: flags.read_allow_all,
    };
    let state = runner.run(turn, &mut host).await;
    // Background tasks live for one turn: none outlives the harness process.
    crate::tools::background::global().stop_all();
    let state = match state {
        Ok(state) => state,
        Err(message) => {
            host.emitter.fail(&message);
            return EXIT_RUN_FAILED;
        }
    };

    // 8. Final save, result line, exit.
    if let Err(e) = session::save(&file, &state) {
        host.emitter.line(&format!(
            "error: failed to persist session state to {}: {e}",
            file.display()
        ));
        return EXIT_RUN_FAILED;
    }
    if flags.json {
        let result = serde_json::json!({
            "type": "run_result",
            "sessionId": session_id,
            "sessionFile": file,
            "output": state.output,
        });
        let _ = writeln!(host.emitter.out, "{result}"); // silent-ok: stdout closed by the reader; exit code still reports the result
    }
    match &state.output {
        Output::Error { message, .. } => {
            host.emitter.fail(message);
            EXIT_RUN_FAILED
        }
        Output::PolicyViolation { message } => {
            host.emitter
                .line(&format!("error: policy violation: {message}"));
            EXIT_POLICY_VIOLATION
        }
        Output::Text { .. } => EXIT_OK,
    }
}

#[derive(Parser, Debug)]
#[command(name = "saengharness harness compact", disable_version_flag = true)]
struct CompactFlags {
    #[arg(long)]
    session_id: String,
    #[arg(long)]
    session_dir: Option<PathBuf>,
    /// The leading `compact` word.
    #[arg(hide = true)]
    rest: Vec<String>,
}

/// `saengharness harness compact --session-id <id> [--session-dir <dir>]` (the bot's `!compact`):
/// force-compacts the stored session between turns ([`crate::compact::compact_session`], no
/// model call) under the window env `SAENGHARNESS_CONTEXT_TOKENS`, saves it when smaller, prints
/// one JSON line `{type: compact_result, status: compacted|unchanged|empty|no_session, ...}`.
/// Exit 0, 2 (flags / id), 3 (corrupt session), 4 (save failed).
pub fn run_compact(args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> u8 {
    let argv =
        std::iter::once("saengharness harness compact".to_string()).chain(args.iter().cloned());
    let flags = match CompactFlags::try_parse_from(argv) {
        Ok(flags) => flags,
        Err(e) => {
            let _ = write!(err, "{}", e.render()); // silent-ok: stderr is the only channel; a failed write to it cannot be reported elsewhere
            return EXIT_USAGE;
        }
    };
    if let Err(message) = session::check_id(&flags.session_id) {
        let _ = writeln!(err, "error: {message}"); // silent-ok: stderr is the only channel; a failed write to it cannot be reported elsewhere
        return EXIT_USAGE;
    }
    let dir = flags.session_dir.unwrap_or_else(default_session_dir);
    let file = session::file_path(&dir, &flags.session_id);
    let log = crate::log::Logger::from_env();
    let max_context = crate::compact::model_budget(&|k| std::env::var(k).ok()).max_context;
    let mut result = serde_json::json!({
        "type": "compact_result",
        "sessionId": flags.session_id,
        "sessionFile": file,
        "max_context": max_context,
    });
    let state = match session::load(&file) {
        Ok(Some(state)) => state,
        Ok(None) => {
            result["status"] = "no_session".into();
            let _ = writeln!(out, "{result}"); // silent-ok: stdout closed by the reader; the exit code still reports the result
            return EXIT_OK;
        }
        Err(message) => {
            log.stderr(
                crate::log::Level::Error,
                "compact: session unreadable",
                Some(serde_json::json!({ "file": file, "error": message, "next": "exit 3, file untouched" })),
            );
            let _ = writeln!(err, "error: {message}"); // silent-ok: stderr is the only channel; a failed write to it cannot be reported elsewhere
            return EXIT_SESSION_CORRUPT;
        }
    };
    let Some(done) = crate::compact::compact_session(&state, max_context) else {
        result["status"] = "empty".into();
        let _ = writeln!(out, "{result}"); // silent-ok: stdout closed by the reader; the exit code still reports the result
        return EXIT_OK;
    };
    let smaller = done.tokens_after < done.tokens_before;
    if smaller && let Err(e) = session::save(&file, &done.state) {
        log.stderr(
            crate::log::Level::Error,
            "compact: session not saved",
            Some(serde_json::json!({ "file": file, "error": e.to_string(), "next": "exit 4, old session kept" })),
        );
        // silent-ok: stderr is the only channel; a failed write to it cannot be reported elsewhere
        let _ = writeln!(
            err,
            "error: failed to persist session state to {}: {e}",
            file.display()
        );
        return EXIT_RUN_FAILED;
    }
    log.stderr(
        crate::log::Level::Info,
        "Context compaction completed",
        Some(done.event.clone()),
    );
    result["status"] = if smaller { "compacted" } else { "unchanged" }.into();
    result["tokens_before"] = done.tokens_before.into();
    result["tokens_after"] = done.tokens_after.into();
    result["messages_before"] = done.messages_before.into();
    result["messages_after"] = done.messages_after.into();
    result["event"] = done.event;
    let _ = writeln!(out, "{result}"); // silent-ok: stdout closed by the reader; the exit code still reports the result
    EXIT_OK
}

/// `~/.saengharness/sessions`; the bot always passes `--session-dir`.
fn default_session_dir() -> PathBuf {
    let home = std::env::home_dir().unwrap_or_else(|| {
        crate::log::Logger::from_env().stderr(
            crate::log::Level::Warn,
            "session: home dir unknown",
            Some(serde_json::json!({ "reason": "using relative .saengharness/sessions" })),
        );
        PathBuf::new()
    });
    home.join(".saengharness").join("sessions")
}

struct TurnHost<'a> {
    emitter: Emitter<'a>,
    file: &'a Path,
}

impl Host for TurnHost<'_> {
    fn emit(&mut self, event: &Event) {
        self.emitter.emit(event);
    }

    fn snapshot(&mut self, state: &RunState) {
        if let Err(e) = session::save(self.file, state) {
            self.emitter.line(&format!(
                "[headless] warning: failed to persist session snapshot: {e}"
            ));
        }
    }

    fn line(&mut self, text: &str) {
        self.emitter.line(text);
    }
}
