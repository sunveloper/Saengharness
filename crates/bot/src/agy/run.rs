//! agy turn loop on top of `runner::run_cli`. The caller resolves model/effort into `Turn::flags` and
//! `Turn::badge`, reads the conversation id, and on a new conversation syncs the global rules
//! and adds session memory before building `Turn::stdin`. Doc: `docs/agy.md`.

use super::stream::{Usage, parse_stream_result};
use super::watch::{StallWatch, Verdict};
use super::{
    AfterRun, MAX_ATTEMPTS, after_run, build_args, forget_conversation, save_conversation_id,
    should_forget_conversation,
};
use crate::kill_job::JobProcs;
use crate::runner::{
    RunError, RunHooks, RunLimits, RunOutput, RunSpec, Tick, read_text_file, run_cli,
};
use crate::t;
use common::process::{Program, ProgramInputs};
use std::path::{Path, PathBuf};
use std::time::Instant;

/// Owner-visible backend name in runner errors.
pub const DISPLAY_NAME: &str = "Gemini";
/// `RunError::NotFound` hint (points at `config.toml`).
pub fn install_hint() -> &'static str {
    t!(
        th: "1. ติดตั้ง Google Antigravity CLI (agy) — ตัวเดียวกับที่ Antigravity IDE ใช้ \n\
    2. ตั้ง `AGY_COMMAND` ใน `config.toml` ให้ชี้ไปที่ `agy.exe` (ปกติอยู่ที่ `%LOCALAPPDATA%\\agy\\bin\\agy.exe`) \n\
    3. ถ้าไม่ตั้ง บอทจะหาเองที่ `%LOCALAPPDATA%\\agy\\bin\\agy.exe` หรือข้าง exe — backend นี้ถึงใช้ได้",
        en: "1. Install the Google Antigravity CLI (agy) — the same one the Antigravity IDE uses \n\
    2. Set `AGY_COMMAND` in `config.toml` to point at `agy.exe` (usually `%LOCALAPPDATA%\\agy\\bin\\agy.exe`) \n\
    3. If unset, the bot looks in `%LOCALAPPDATA%\\agy\\bin\\agy.exe` or next to the exe — only then does this backend work"
    )
}

/// One agy turn's inputs.
#[derive(Debug, Clone)]
pub struct Turn {
    /// Thread session dir: run cwd and home of `CONVERSATION_FILE`.
    pub session_dir: PathBuf,
    /// `agy_command` = `resolve_agy_command(..)`.
    pub inputs: ProgramInputs,
    /// Configured path shown in `RunError::NotFound`.
    pub cli_path: String,
    /// `AgySettings::timeout_ms` (feeds `--print-timeout`).
    pub timeout_ms: i64,
    /// `profile::Profile::cli_flags` flags of the resolved model/effort.
    pub flags: Vec<String>,
    /// Job profile badge; "" = none.
    pub badge: String,
    /// `stdin_line(full_prompt(..))`.
    pub stdin: String,
    /// `read_conversation_id(session_dir)`; None = new conversation.
    pub conversation_id: Option<String>,
    /// `cli_env(vars, &extra_env(lounge_url), extra_path, show)`.
    pub env: Vec<(String, String)>,
    pub job_id: Option<String>,
    pub show_tool_consoles: bool,
    pub limits: RunLimits,
}

/// One run's output plus the stall verdict that ended it, if any.
#[derive(Debug, Clone)]
pub struct Attempt {
    pub output: RunOutput,
    pub verdict: Option<Verdict>,
}

/// A finished turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reply {
    /// Reply text (error replies start with `stream::ERROR_PREFIX`).
    pub text: String,
    /// DONE-step usage summed over every attempt; None when no step carried usage.
    pub usage: Option<Usage>,
    /// Badge of the last attempt.
    pub badge: String,
    /// Conversation id of the last attempt (saved to `CONVERSATION_FILE`).
    pub conversation_id: Option<String>,
}

/// `RunSpec` for one attempt.
pub fn run_spec(turn: &Turn, flags: &[String], conversation_id: Option<&str>) -> RunSpec {
    RunSpec {
        program: Program::Agy,
        inputs: turn.inputs.clone(),
        args: build_args(turn.timeout_ms, flags, conversation_id),
        cwd: turn.session_dir.clone(),
        env: turn.env.clone(),
        stdin: Some(turn.stdin.clone()),
        job_id: turn.job_id.clone(),
        log_tag: String::new(),
        display_name: DISPLAY_NAME.into(),
        cli_path: turn.cli_path.clone(),
        install_hint: Some(install_hint().into()),
        show_tool_consoles: turn.show_tool_consoles,
        kill_on_degenerate: false,
        limits: turn.limits,
    }
}

fn add_usage(total: &mut Option<Usage>, u: Option<Usage>) {
    let Some(u) = u else { return };
    let t = total.get_or_insert_with(Usage::default);
    t.input_tokens += u.input_tokens;
    t.output_tokens += u.output_tokens;
    t.thinking_tokens += u.thinking_tokens;
    t.cache_read_tokens += u.cache_read_tokens;
    t.total_tokens += u.total_tokens;
}

/// The turn loop with an injectable runner (`run_turn_cli` passes `run_cli` + `StallHooks`).
/// Per attempt: `on_badge(badge)` when non-empty, run, parse, save a seen conversation id.
/// Verdict handling is `after_run`; a final Gemini error about the conversation forgets the id.
pub fn run_turn(
    turn: &Turn,
    on_badge: &mut dyn FnMut(&str),
    run: &mut dyn FnMut(RunSpec) -> Result<Attempt, RunError>,
) -> Result<Reply, RunError> {
    let mut flags = turn.flags.clone();
    let mut badge = turn.badge.clone();
    let mut conversation_id = turn.conversation_id.clone();
    let mut usage = None;
    let mut attempt = 0;
    let job = turn.job_id.as_deref().unwrap_or("");
    let path = turn.session_dir.display();
    let started = Instant::now();
    tracing::info!(
        job,
        path = %path,
        model = flag_value(&flags, "--model").unwrap_or(""),
        effort = flag_value(&flags, "--effort").unwrap_or(""),
        conversation = if conversation_id.is_some() { "resumed" } else { "new" },
        session = conversation_id.as_deref().unwrap_or(""),
        len = turn.stdin.len(),
        "agy: run start"
    );
    loop {
        if !badge.is_empty() {
            on_badge(&badge);
        }
        let spec = run_spec(turn, &flags, conversation_id.as_deref());
        // argv holds flags and the conversation id only; the prompt goes on stdin.
        tracing::info!(job, attempt, argv = %spec.args.join(" "), "agy: attempt start");
        let attempt_started = Instant::now();
        let Attempt { output, verdict } = match run(spec) {
            Ok(a) => a,
            Err(e) => {
                tracing::warn!(
                    job,
                    attempt,
                    ms = elapsed_ms(attempt_started),
                    outcome = "error",
                    error = %e,
                    "agy: attempt failed"
                );
                return Err(e);
            }
        };
        let parsed = parse_stream_result(&output.stdout, &output.stderr);
        tracing::info!(
            job,
            attempt,
            ms = elapsed_ms(attempt_started),
            code = ?output.code,
            end = ?output.end,
            verdict = ?verdict.as_ref().map(verdict_kind),
            len = parsed.text.len(),
            "agy: attempt done"
        );
        if let Some(id) = &parsed.conversation_id {
            match save_conversation_id(&turn.session_dir, id) {
                Ok(()) => {
                    tracing::info!(job, session = %id, path = %path, "agy: conversation saved")
                }
                // Lost state: the next turn starts a fresh conversation.
                Err(e) => {
                    tracing::error!(job, session = %id, path = %path, error = %e, "agy: conversation save failed")
                }
            }
            conversation_id = Some(id.clone());
        }
        add_usage(&mut usage, parsed.usage);
        let reply = |text: String, badge: String| Reply {
            text,
            usage,
            badge,
            conversation_id: conversation_id.clone(),
        };
        let done = |outcome: &str, len: usize| {
            tracing::info!(
                job,
                ms = elapsed_ms(started),
                outcome,
                len,
                attempts = attempt + 1,
                "agy: run done"
            );
        };
        match after_run(verdict.as_ref(), attempt, &flags) {
            AfterRun::Done => {
                if should_forget_conversation(&parsed.text, parsed.conversation_id.as_deref()) {
                    match forget_conversation(&turn.session_dir) {
                        Ok(()) => tracing::warn!(
                            job,
                            reason = "gemini error about the conversation",
                            preview = %crate::log_preview(&parsed.text),
                            "agy: conversation dropped"
                        ),
                        Err(e) => {
                            tracing::warn!(job, path = %path, error = %e, "agy: conversation drop failed")
                        }
                    }
                }
                done("ok", parsed.text.len());
                return Ok(reply(parsed.text, badge));
            }
            AfterRun::Deliver(text) => {
                tracing::warn!(
                    job,
                    reason = "agy never streamed the reply",
                    len = text.len(),
                    "agy: reply taken from transcript"
                );
                done("delivered", text.len());
                return Ok(reply(text, badge));
            }
            AfterRun::Fail(text) => {
                tracing::warn!(
                    job,
                    attempt,
                    preview = %crate::log_preview(&text),
                    "agy: turn gave up after stall"
                );
                done("error", text.len());
                return Ok(reply(text, badge));
            }
            AfterRun::Retry {
                flags: lower,
                badge: lower_badge,
            } => {
                tracing::warn!(
                    job,
                    attempt,
                    reason = "stuck on errors",
                    effort = flag_value(&lower, "--effort").unwrap_or(""),
                    "agy: retry one effort lower"
                );
                flags = lower;
                badge = lower_badge;
            }
        }
        attempt += 1;
        debug_assert!(attempt < MAX_ATTEMPTS, "after_run caps the retries");
    }
}

fn elapsed_ms(since: Instant) -> u64 {
    u64::try_from(since.elapsed().as_millis()).unwrap_or(u64::MAX)
}

fn flag_value<'a>(flags: &'a [String], name: &str) -> Option<&'a str> {
    let i = flags.iter().position(|f| f == name)?;
    flags.get(i + 1).map(String::as_str)
}

fn verdict_kind(v: &Verdict) -> &'static str {
    match v {
        Verdict::Deliver(_) => "deliver",
        Verdict::Retry(_) => "retry",
    }
}

/// Run hook: feeds the whole stdout to a `StallWatch` each poll; a verdict kills the tree and
/// stays in `verdict`.
pub struct StallHooks {
    pub watch: StallWatch,
    pub verdict: Option<Verdict>,
}

impl StallHooks {
    pub fn new(brain_dir: &Path) -> Self {
        Self {
            watch: StallWatch::new(brain_dir),
            verdict: None,
        }
    }
}

impl RunHooks for StallHooks {
    fn on_poll(&mut self, tick: &Tick<'_>) -> crate::runner::Verdict {
        let stdout = read_text_file(tick.stdout_path);
        match self.watch.observe(&stdout, tick.elapsed.as_secs_f64()) {
            None => crate::runner::Verdict::Continue,
            Some(v) => {
                let detail = match &v {
                    Verdict::Deliver(t) | Verdict::Retry(t) => crate::log_preview(t),
                };
                tracing::warn!(
                    verdict = verdict_kind(&v),
                    ms = u64::try_from(tick.elapsed.as_millis()).unwrap_or(u64::MAX),
                    preview = %detail,
                    "agy: stall watch tripped"
                );
                let reason = format!("agy stall: {v:?}");
                self.verdict = Some(v);
                crate::runner::Verdict::Kill(reason)
            }
        }
    }
}

/// `run_turn` through the real runner. Blocking: call via `spawn_blocking`. `brain_dir` =
/// `watch::default_brain_dir(home)`.
pub fn run_turn_cli(
    turn: &Turn,
    procs: &JobProcs,
    brain_dir: &Path,
    on_badge: &mut dyn FnMut(&str),
) -> Result<Reply, RunError> {
    run_turn(turn, on_badge, &mut |spec| {
        let mut hooks = StallHooks::new(brain_dir);
        let output = run_cli(spec, procs, &mut hooks)?;
        Ok(Attempt {
            output,
            verdict: hooks.verdict,
        })
    })
}

/// Dirs agy shells out to that a shortcut-launched exe's PATH lacks: the first
/// `<root>\Git\usr\bin` holding `grep.exe`, then `<windows_dir>\System32\WindowsPowerShell\v1.0`
/// when it holds `powershell.exe`; joined with the PATH separator, "" when none. Roots:
/// `%ProgramFiles%`, `%ProgramFiles(x86)%`, `%LOCALAPPDATA%\Programs` (`tool_dirs_from_env`).
pub fn tool_dirs(roots: &[PathBuf], windows_dir: &Path) -> String {
    let git = roots
        .iter()
        .map(|r| r.join("Git").join("usr").join("bin"))
        .find(|d| d.join("grep.exe").is_file());
    let ps = windows_dir
        .join("System32")
        .join("WindowsPowerShell")
        .join("v1.0");
    let ps = ps.join("powershell.exe").is_file().then_some(ps);
    let sep = if cfg!(windows) { ";" } else { ":" };
    git.into_iter()
        .chain(ps)
        .map(|d| d.display().to_string())
        .collect::<Vec<_>>()
        .join(sep)
}

/// `tool_dirs` with roots from the environment (defaults when unset).
pub fn tool_dirs_from_env() -> String {
    let var =
        |k: &str, d: &str| std::env::var_os(k).map_or_else(|| PathBuf::from(d), PathBuf::from);
    let roots = [
        var("ProgramFiles", r"C:\Program Files"),
        var("ProgramFiles(x86)", r"C:\Program Files (x86)"),
        var("LOCALAPPDATA", "").join("Programs"),
    ];
    tool_dirs(&roots, &var("SystemRoot", r"C:\Windows"))
}
