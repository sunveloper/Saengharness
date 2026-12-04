//! CLI subprocess runner: spawn, stdin file, stdout tail, finish grace kill, pending record hooks (M3).
//!
//! [`run_cli`] is blocking (call it via `tokio::task::spawn_blocking`). stdin/stdout/stderr are
//! files under the run's cwd (`.job_<id><tag>.stdin|stdout|stderr`), so a CLI outlives a bot
//! crash with its output on disk. Every [`RunLimits::poll`] the loop reads the new stdout and:
//! feeds the [`FinishDetector`] (finish seen = [`JobProcs::mark_turn_finished`]; still alive
//! [`RunLimits::finish_grace`] later = tree kill, answer kept; the grace clock holds while the
//! CLI reports background tasks running, [`FinishDetector::background`]), runs the degenerate check when
//! asked, asks [`RunHooks::on_poll`] (the watchdog / abort-check entry point), and kills a job
//! the owner `!kill`ed. No fixed deadline. See `docs/runner.md`.

mod args;
mod stream;

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use common::process::{
    ConsoleMode, JobObject, Program, ProgramInputs, SpawnSpec, kill_process_tree, std_command,
};

use crate::kill_job::JobProcs;
use crate::t;

pub use args::{
    CMD_SHIM_SUFFIXES, SECRET_ENV_VARS, SHOW_TOOL_CONSOLES_ENV, TOOL_TIMEOUT_CAP_MS,
    TURN_ENV_PREFIX, TURN_ENV_VARS, cli_env, spill_multiline_args, spill_pointer_text,
    tool_timeout_ms,
};
pub use stream::{
    DEGENERATE_DOMINANCE, DEGENERATE_MIN_LEN, DEGENERATE_TAIL_BYTES, FINISH_EVENT_TYPES,
    FinishDetector, looks_degenerate, read_tail, read_text_file, stdout_tail_is_degenerate,
};

/// Error text of a run killed for a collapsed, repeating model stream; the caller maps it to its own notice.
pub const DEGENERATE_STREAM_SENTINEL: &str = "<<degenerate_stream>>";
/// Default poll interval.
pub const POLL_INTERVAL: Duration = Duration::from_secs(2);
/// Default wait for exit after the finish event.
pub const EXIT_GRACE_AFTER_FINISH: Duration = Duration::from_secs(60);
/// How often the loop checks for exit between polls.
const EXIT_CHECK_STEP: Duration = Duration::from_millis(50);

/// Loop timings; tests shorten them.
#[derive(Debug, Clone, Copy)]
pub struct RunLimits {
    /// Poll interval: stdout read, detector, hooks.
    pub poll: Duration,
    /// Alive this long after the finish event = tree kill, answer kept.
    pub finish_grace: Duration,
}

impl Default for RunLimits {
    fn default() -> Self {
        Self {
            poll: POLL_INTERVAL,
            finish_grace: EXIT_GRACE_AFTER_FINISH,
        }
    }
}

/// One CLI call.
pub struct RunSpec {
    /// What to launch (resolved through `common::process`).
    pub program: Program,
    /// Configured program locations.
    pub inputs: ProgramInputs,
    /// Args after the program's own prefix; multi-line ones are spilled for `.cmd`/`.bat`.
    pub args: Vec<String>,
    /// Working directory; the io files live here.
    pub cwd: PathBuf,
    /// The child's full environment (build with [`cli_env`]); nothing else is inherited.
    pub env: Vec<(String, String)>,
    /// Text written to the stdin file; `None` = null stdin.
    pub stdin: Option<String>,
    /// Job id: `!kill` target, finished-turn mark, io file names. `None` = anonymous run.
    pub job_id: Option<String>,
    /// Suffix for the io file names (e.g. `.handoff`) so a second run of a job keeps its own.
    pub log_tag: String,
    /// Backend name for logs and errors (e.g. `Claude`).
    pub display_name: String,
    /// Configured CLI path, quoted in the not-found error.
    pub cli_path: String,
    /// Install instructions for the not-found error.
    pub install_hint: Option<String>,
    /// `SHOW_TOOL_CONSOLES` debug mode: the child gets its own visible console.
    pub show_tool_consoles: bool,
    /// Kill and fail with [`RunError::Degenerate`] on a collapsed stream (local-model backends).
    pub kill_on_degenerate: bool,
    /// Loop timings.
    pub limits: RunLimits,
}

/// One poll's view, handed to [`RunHooks::on_poll`].
pub struct Tick<'a> {
    /// stdout appended since the previous poll.
    pub chunk: &'a str,
    /// The stdout file (read it whole with [`read_text_file`] for an abort check).
    pub stdout_path: &'a Path,
    /// The CLI's finish event was seen.
    pub finished: bool,
    /// Time since spawn.
    pub elapsed: Duration,
}

/// A hook's answer to one poll.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// Keep running.
    Continue,
    /// Tree-kill now; the reason is logged and returned in [`RunEnd::Killed`].
    Kill(String),
}

/// Caller hooks; every method defaults to a no-op.
pub trait RunHooks {
    /// The child spawned: record the pid (pending marker, M3.9). `exe` = the launched binary.
    fn on_spawn(&mut self, _pid: u32, _exe: &Path) {}
    /// Every poll while the child lives: watchdog (M3.3), stream parsers, abort checks.
    fn on_poll(&mut self, _tick: &Tick<'_>) -> Verdict {
        Verdict::Continue
    }
    /// The run ended, io files still on disk: preserve logs / capture traces (M3.9).
    fn before_cleanup(&mut self, _stdout_path: &Path, _stderr_path: &Path) {}
}

/// Hooks that do nothing.
pub struct NoHooks;
impl RunHooks for NoHooks {}

/// How a run that produced output ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunEnd {
    /// The child exited by itself (or was killed from outside, e.g. `!kill`).
    Exited,
    /// Finish event seen, no exit within the grace: killed, output is the normal answer.
    FinishGrace,
    /// Killed by a hook verdict or because the owner killed the job; the reason.
    Killed(String),
}

/// A run's output.
#[derive(Debug, Clone)]
pub struct RunOutput {
    /// Exit code; `None` when killed or unavailable.
    pub code: Option<i32>,
    /// The whole stdout file.
    pub stdout: String,
    /// The whole stderr file.
    pub stderr: String,
    /// How it ended.
    pub end: RunEnd,
}

/// A run that produced no usable output. `Display` is the owner-visible text.
#[derive(Debug, thiserror::Error)]
pub enum RunError {
    /// The stdin file could not be written.
    #[error("{}", input_text(.0))]
    Input(std::io::Error),
    /// The CLI binary was not found.
    #[error("{}", not_found_text(display, path, .hint))]
    NotFound {
        /// Backend display name.
        display: String,
        /// Configured CLI path.
        path: String,
        /// Install instructions.
        hint: Option<String>,
    },
    /// Killed for a collapsed stream ([`DEGENERATE_STREAM_SENTINEL`]).
    #[error("{DEGENERATE_STREAM_SENTINEL}")]
    Degenerate,
    /// Anything else (spawn refused, io file creation failed).
    #[error("{}", other_text(.0))]
    Other(String),
}

fn input_text(error: &std::io::Error) -> String {
    t!(
        th: format!("❌ เกิดข้อผิดพลาดขณะบันทึกไฟล์ input ชั่วคราว: {error}"),
        en: format!("❌ Error while saving the temporary input file: {error}")
    )
}

fn other_text(error: &str) -> String {
    t!(
        th: format!("❌ เกิดข้อผิดพลาด: {error}"),
        en: format!("❌ Error: {error}")
    )
}

fn not_found_text(display: &str, path: &str, hint: &Option<String>) -> String {
    let suffix = match hint.as_deref() {
        Some(h) if !h.is_empty() => t!(
            th: format!("\n\nวิธีติดตั้ง:\n{h}"),
            en: format!("\n\nHow to install:\n{h}")
        ),
        _ => t!(
            th: " — เช็ก path ให้ตรงกับเครื่องคุณ".to_string(),
            en: " — check the path matches your machine".to_string()
        ),
    };
    t!(
        th: format!("❌ หา {display} CLI ไม่เจอที่ path: {path}{suffix}"),
        en: format!("❌ {display} CLI not found at path: {path}{suffix}")
    )
}

/// `.job_<id>.<ext>` under `cwd`.
fn io_path(cwd: &Path, io_id: &str, ext: &str) -> PathBuf {
    cwd.join(format!(".job_{io_id}.{ext}"))
}

/// `<job id or anon><log_tag>`: the io file stem of one run.
fn io_id(spec: &RunSpec) -> String {
    format!(
        "{}{}",
        spec.job_id.clone().unwrap_or_else(anon_id),
        spec.log_tag
    )
}

/// The stdout file `run_cli` writes for `spec`; the job's ⏳ card reads
/// `session::job_io_paths`, so a main run must land on that same path.
pub fn stdout_path(spec: &RunSpec) -> PathBuf {
    io_path(&spec.cwd, &io_id(spec), "stdout")
}

/// A process-unique id for an anonymous run's io files.
fn anon_id() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        // silent-ok: clock before the unix epoch falls back to 0 nanos, id seed only
        .unwrap_or_default();
    format!(
        "{:x}{:x}{:x}",
        std::process::id(),
        nanos,
        NEXT.fetch_add(1, Ordering::Relaxed)
    )
}

/// Run one CLI call to its end. See the module docs.
pub fn run_cli(
    spec: RunSpec,
    procs: &JobProcs,
    hooks: &mut dyn RunHooks,
) -> Result<RunOutput, RunError> {
    let io_id = io_id(&spec);
    let stdout_path = io_path(&spec.cwd, &io_id, "stdout");
    let stderr_path = io_path(&spec.cwd, &io_id, "stderr");
    let stdin_path = spec
        .stdin
        .as_ref()
        .map(|_| io_path(&spec.cwd, &io_id, "stdin"));
    let job = spec.job_id.as_deref().unwrap_or("-");
    if let (Some(path), Some(text)) = (&stdin_path, &spec.stdin) {
        std::fs::write(path, text).map_err(|e| {
            tracing::warn!(job, path = %path.display(), error = %e, "runner: stdin file not written");
            RunError::Input(e)
        })?;
    }
    let result = spawn_and_wait(&spec, procs, hooks, &stdout_path, &stderr_path, &stdin_path);
    if let Err(e) = &result {
        let reason = match e {
            RunError::Input(_) => "input",
            RunError::NotFound { .. } => "not found",
            RunError::Degenerate => "degenerate",
            RunError::Other(_) => "other",
        };
        tracing::warn!(job, backend = %spec.display_name, reason, error = %e, "runner: run failed");
    }
    hooks.before_cleanup(&stdout_path, &stderr_path);
    for path in [Some(&stdout_path), Some(&stderr_path), stdin_path.as_ref()]
        .into_iter()
        .flatten()
    {
        if let Err(e) = std::fs::remove_file(path)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            tracing::debug!(job, path = %path.display(), error = %e, "runner: io file not removed");
        }
    }
    result
}

fn not_found(spec: &RunSpec) -> RunError {
    RunError::NotFound {
        display: spec.display_name.clone(),
        path: spec.cli_path.clone(),
        hint: spec.install_hint.clone(),
    }
}

fn spawn_and_wait(
    spec: &RunSpec,
    procs: &JobProcs,
    hooks: &mut dyn RunHooks,
    stdout_path: &Path,
    stderr_path: &Path,
    stdin_path: &Option<PathBuf>,
) -> Result<RunOutput, RunError> {
    let resolved = spec.program.resolve(&spec.inputs).map_err(|e| match e {
        common::process::ProcessError::NotFound(_) => not_found(spec),
        other => RunError::Other(other.to_string()),
    })?;
    let args = spill_multiline_args(&resolved.exe, spec.args.clone(), &spec.cwd);
    let arg_count = args.len();
    let mut cmd = std_command(&SpawnSpec {
        program: &spec.program,
        inputs: &spec.inputs,
        args: args.into_iter().map(OsString::from).collect(),
        cwd: Some(spec.cwd.clone()),
        console: ConsoleMode::Inherit,
        show_tool_consoles: spec.show_tool_consoles,
    })
    .map_err(|e| RunError::Other(e.to_string()))?;
    let open_err = |e: std::io::Error| RunError::Other(e.to_string());
    let stdin = match stdin_path {
        Some(p) => Stdio::from(std::fs::File::open(p).map_err(open_err)?),
        None => Stdio::null(),
    };
    cmd.env_clear()
        .envs(spec.env.iter().map(|(k, v)| (k, v)))
        .stdin(stdin)
        .stdout(std::fs::File::create(stdout_path).map_err(open_err)?)
        .stderr(std::fs::File::create(stderr_path).map_err(open_err)?);
    let mut child = cmd.spawn().map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            not_found(spec)
        } else {
            tracing::error!(
                job = spec.job_id.as_deref().unwrap_or("-"),
                backend = %spec.display_name,
                program = %resolved.exe.display(),
                error = %e,
                "runner: spawn failed"
            );
            RunError::Other(e.to_string())
        }
    })?;
    // `cmd` holds the parent's copies of the io handles; drop them now.
    drop(cmd);
    let pid = child.id();
    let job = JobObject::new();
    job.assign(pid);
    procs.children.add(pid);
    if let Some(id) = &spec.job_id {
        procs.children.set_job(id, pid);
        // A fresh CLI call starts a fresh turn: a kill before its own finish event is a mid-turn
        // kill (`JobProcs::killed_result`).
        procs.clear_turn_finished(id);
    }
    let job_label = spec.job_id.as_deref().unwrap_or("-");
    tracing::info!(
        job = job_label,
        backend = %spec.display_name,
        program = %resolved.exe.display(),
        pid,
        cwd = %spec.cwd.display(),
        count = arg_count,
        stdin = spec.stdin.is_some(),
        "runner: spawned"
    );
    hooks.on_spawn(pid, &resolved.exe);
    let started = Instant::now();
    let outcome = poll_loop(spec, procs, hooks, &mut child, job, stdout_path);
    let ms = started.elapsed().as_millis() as u64;
    let (code, end) = match &outcome {
        Ok((code, RunEnd::Exited)) => (*code, "exited"),
        Ok((code, RunEnd::FinishGrace)) => (*code, "finish-grace"),
        Ok((code, RunEnd::Killed(_))) => (*code, "killed"),
        Err(_) => (None, "error"),
    };
    tracing::info!(
        job = job_label,
        backend = %spec.display_name,
        pid,
        ms,
        code = ?code,
        outcome = end,
        "runner: exit"
    );
    if let Some(id) = &spec.job_id {
        procs.children.clear_job(id);
    }
    procs.children.discard(pid);
    let (code, end) = outcome?;
    Ok(RunOutput {
        code,
        stdout: read_text_file(stdout_path),
        stderr: read_text_file(stderr_path),
        end,
    })
}

/// Close the run's job (kills the whole tree), tree-kill the pid as a fallback, reap.
fn kill_tree(child: &mut Child, mut job: JobObject) {
    job.kill();
    kill_process_tree(child.id());
    // silent-ok: best-effort reap after the tree kill, nothing left to do on error
    let _ = child.wait();
}

fn poll_loop(
    spec: &RunSpec,
    procs: &JobProcs,
    hooks: &mut dyn RunHooks,
    child: &mut Child,
    job: JobObject,
    stdout_path: &Path,
) -> Result<(Option<i32>, RunEnd), RunError> {
    let started = Instant::now();
    let mut follower = stream::Follower::new(stdout_path);
    let mut detector = FinishDetector::default();
    let mut finished_at: Option<Instant> = None;
    let mut grace_held = false;
    let mut next_poll = started + spec.limits.poll;
    let name = spec.display_name.as_str();
    let job_label = spec.job_id.as_deref().unwrap_or("-");
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if spec
                    .job_id
                    .as_deref()
                    .is_some_and(|id| procs.is_owner_killed(id))
                {
                    // `!kill` took the CLI; its orphans go with the job.
                    drop(job);
                } else {
                    // ponytail: one leaked job handle per normal run, so leftovers a CLI spawned
                    // live until the bot exits (one bot-wide job). Upgrade path: a
                    // bot-wide job owned by the lifecycle module.
                    std::mem::forget(job);
                }
                return Ok((status.code(), RunEnd::Exited));
            }
            Ok(None) => {}
            Err(e) => {
                tracing::error!(job = job_label, backend = name, error = %e, "runner: wait failed, killing");
                kill_tree(child, job);
                return Err(RunError::Other(e.to_string()));
            }
        }
        let now = Instant::now();
        if now < next_poll {
            std::thread::sleep(EXIT_CHECK_STEP.min(next_poll - now));
            continue;
        }
        next_poll = now + spec.limits.poll;
        let chunk = follower.read();
        detector.feed(&chunk);
        if finished_at.is_some() && !detector.seen() {
            // A new `init` after the finish event: the CLI started another turn.
            tracing::info!(
                job = job_label,
                backend = name,
                "runner: turn resumed after finish event"
            );
            finished_at = None;
            if let Some(id) = &spec.job_id {
                procs.clear_turn_finished(id);
            }
        }
        if finished_at.is_some() && detector.background() > 0 {
            // Sub agents / `run_in_background` shells still run: the grace counts from their end.
            if !grace_held {
                tracing::info!(
                    job = job_label,
                    backend = name,
                    tasks = detector.background(),
                    "runner: finish grace held for background tasks"
                );
            }
            grace_held = true;
            finished_at = Some(now);
        } else {
            grace_held = false;
        }
        match finished_at {
            None => {
                if detector.seen() {
                    tracing::info!(
                        job = job_label,
                        backend = name,
                        ms = (now - started).as_millis() as u64,
                        "runner: finish event seen"
                    );
                    finished_at = Some(now);
                    if let Some(id) = &spec.job_id {
                        // The answer is on disk: a kill from here on keeps it.
                        procs.mark_turn_finished(id);
                    }
                }
            }
            Some(at) if now - at >= spec.limits.finish_grace => {
                tracing::warn!(
                    job = job_label,
                    backend = name,
                    ms = (now - at).as_millis() as u64,
                    reason = "alive after finish event",
                    "runner: grace kill, answer kept"
                );
                kill_tree(child, job);
                return Ok((None, RunEnd::FinishGrace));
            }
            Some(_) => {}
        }
        if spec.kill_on_degenerate && stdout_tail_is_degenerate(stdout_path) {
            tracing::warn!(
                job = job_label,
                backend = name,
                ms = (now - started).as_millis() as u64,
                "runner: degenerate tail, killing"
            );
            kill_tree(child, job);
            return Err(RunError::Degenerate);
        }
        let tick = Tick {
            chunk: &chunk,
            stdout_path,
            finished: finished_at.is_some(),
            elapsed: now - started,
        };
        if let Verdict::Kill(reason) = hooks.on_poll(&tick) {
            tracing::warn!(job = job_label, backend = name, reason = %reason, "runner: hook kill");
            kill_tree(child, job);
            return Ok((None, RunEnd::Killed(reason)));
        }
        if spec
            .job_id
            .as_deref()
            .is_some_and(|id| procs.is_owner_killed(id))
        {
            // A CLI call the job started after the owner's `!kill` (retry, follow-up).
            tracing::info!(
                job = job_label,
                backend = name,
                reason = "owner kill",
                "runner: owner kill"
            );
            kill_tree(child, job);
            return Ok((None, RunEnd::Killed("owner kill".to_string())));
        }
    }
}
