//! Bounded child runs with captured output, and the one `git` runner built on them
//! (ROADMAP §5.6). Docs: docs/process.md#capture.

use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use super::{
    ConsoleMode, JobObject, Program, ProgramInputs, SpawnSpec, kill_process_tree, std_command,
};

/// Bound on draining the pipes after the run ended or was killed.
const POST_KILL_DRAIN: Duration = Duration::from_secs(10);

/// Keeps two temp index paths in one process apart (parallel worktrees snapshot at once).
static SNAPSHOT_SEQ: AtomicU64 = AtomicU64::new(0);

/// Env vars a git run for another checkout must not inherit (a hook or a parent git sets them).
const GIT_SCRUB: [&str; 3] = ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE"];

/// Raw result of one bounded child run.
pub struct Captured {
    /// `None` = killed at the deadline.
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

/// How [`git`] runs: deadline, env scrub, extra env.
#[derive(Clone, Copy, Default)]
pub struct GitOpts<'a> {
    /// `None` = wait as long as git runs.
    pub timeout: Option<Duration>,
    /// Remove `GIT_DIR`, `GIT_WORK_TREE`, `GIT_INDEX_FILE` from the child's environment.
    pub scrub_env: bool,
    /// Added to the child's environment (after the scrub).
    pub env: &'a [(&'a str, &'a str)],
}

fn drain<R: Read + Send + 'static>(pipe: Option<R>) -> mpsc::Receiver<String> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(mut pipe) = pipe
            && let Err(e) = pipe.read_to_end(&mut bytes)
        {
            tracing::warn!(op = "process_capture", error = %e, reason = "output truncated", "process: pipe read failed");
        }
        let _ = tx.send(String::from_utf8_lossy(&bytes).into_owned()); // silent-ok: receiver gave up after the post-kill drain deadline
    });
    rx
}

/// Runs `program` in `cwd` inside a Job Object; past `timeout` kills the whole tree. Pipes are
/// drained with a bound so a leftover holder can never wedge the caller. `envs` are added to
/// the child's environment (state sync: `GIT_TERMINAL_PROMPT=0`).
pub fn run_captured(
    program: &Program,
    args: &[&str],
    cwd: &Path,
    console: ConsoleMode,
    timeout: Duration,
    envs: &[(&str, &str)],
) -> std::io::Result<Captured> {
    let mut cmd = command(program, args, cwd, console)?;
    cmd.envs(envs.iter().copied());
    run_command(cmd, Some(timeout))
}

fn command(
    program: &Program,
    args: &[&str],
    cwd: &Path,
    console: ConsoleMode,
) -> std::io::Result<Command> {
    let spec = SpawnSpec {
        program,
        inputs: &ProgramInputs::default(),
        args: args.iter().map(Into::into).collect(),
        cwd: Some(cwd.to_path_buf()),
        console,
        show_tool_consoles: false,
    };
    std_command(&spec).map_err(std::io::Error::other)
}

fn run_command(mut cmd: Command, timeout: Option<Duration>) -> std::io::Result<Captured> {
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut job = JobObject::new();
    job.assign(child.id());
    let out = drain(child.stdout.take());
    let err = drain(child.stderr.take());
    let deadline = timeout.and_then(|t| Instant::now().checked_add(t));
    let exit_code = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status.code().unwrap_or(-1)),
            Ok(None) if deadline.is_none_or(|d| Instant::now() < d) => {
                std::thread::sleep(Duration::from_millis(10));
            }
            _ => break None,
        }
    };
    if exit_code.is_none() && !kill_process_tree(child.id()) {
        tracing::warn!(
            op = "process_capture",
            pid = child.id(),
            "process: tree kill fell back to the job"
        );
        let _ = child.kill(); // silent-ok: Err means the child already exited; the job kill below follows
    }
    // The job kills whatever is left (a timed-out tree, or a daemon the child left holding the
    // pipes) so the drain below ends.
    job.kill();
    let _ = child.wait(); // silent-ok: reap after kill, nothing to recover
    let drain_by = Instant::now() + POST_KILL_DRAIN;
    let take = |rx: mpsc::Receiver<String>| {
        rx.recv_timeout(drain_by.saturating_duration_since(Instant::now()))
            .unwrap_or_else(|e| {
                tracing::warn!(op = "process_capture", error = %e, reason = "output dropped", "process: output drain timed out");
                String::new()
            })
    };
    let (stdout, stderr) = (take(out), take(err));
    Ok(Captured {
        exit_code,
        stdout,
        stderr,
    })
}

/// `git <args>` in `dir`, hidden window, output captured, never prompts on stdin.
/// `Err` = git did not start (missing git, missing `dir`); `exit_code: None` = timed out and
/// killed. Callers shape the result (trim, error text) themselves, or use [`git_text`].
pub fn git(dir: &Path, args: &[&str], opts: &GitOpts) -> std::io::Result<Captured> {
    let mut cmd = command(&Program::Git, args, dir, ConsoleMode::NoWindow)?;
    if opts.scrub_env {
        for key in GIT_SCRUB {
            cmd.env_remove(key);
        }
    }
    cmd.envs(opts.env.iter().copied());
    run_command(cmd, opts.timeout)
}

/// [`git`] shaped as `Result`: trimmed stdout on exit 0, else `Err(stderr, or stdout when stderr
/// is empty)`; a spawn failure or a timeout is `Err("git <args>: <why>")`.
pub fn git_text(dir: &Path, args: &[&str], opts: &GitOpts) -> Result<String, String> {
    let run = git(dir, args, opts).map_err(|e| format!("git {}: {e}", args.join(" ")))?;
    let stdout = run.stdout.trim().to_owned();
    match run.exit_code {
        Some(0) => Ok(stdout),
        None => Err(format!("git {}: timed out", args.join(" "))),
        Some(_) => {
            let stderr = run.stderr.trim().to_owned();
            Err(if stderr.is_empty() { stdout } else { stderr })
        }
    }
}

/// Tree sha of the worktree at `dir` as it stands now (tracked edits, untracked files, deletions).
///
/// `git add -A` lands in a temp `GIT_INDEX_FILE` inside the repo's own git dir, so the worktree
/// index, refs and history stay untouched: no commit object is created, no ref moves, no hook
/// runs. Gitignored files are excluded as usual. `Err` carries the failing op, `dir` and git's
/// own message.
pub fn snapshot_tree(dir: &Path) -> Result<String, String> {
    let result = snapshot_with_index(dir);
    if let Err(e) = &result {
        tracing::error!(
            op = "git.snapshot_tree",
            dir = %dir.display(),
            error = %e,
            "git: worktree snapshot failed"
        );
    }
    result
}

fn snapshot_with_index(dir: &Path) -> Result<String, String> {
    // `scrub_env`: the caller may be a hook or a child of git, whose `GIT_DIR`/`GIT_INDEX_FILE`
    // would point elsewhere; `env` is applied after the scrub, so our temp index still wins.
    let plain = GitOpts {
        scrub_env: true,
        ..GitOpts::default()
    };
    let git_dir = git_text(dir, &["rev-parse", "--absolute-git-dir"], &plain)
        .map_err(|e| format!("git rev-parse --absolute-git-dir in {}: {e}", dir.display()))?;
    // A unique name in the repo's own git dir: no other run touches this file, and its absence
    // after the call is checkable without scanning the system temp dir.
    let tmp = Path::new(&git_dir).join(format!(
        "saengharness-snapshot-{}-{}.index",
        std::process::id(),
        SNAPSHOT_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let result = tree_from_index(dir, &tmp, &plain);
    let _ = std::fs::remove_file(&tmp); // silent-ok: best-effort temp index cleanup, also on error
    result
}

fn tree_from_index(dir: &Path, index: &Path, plain: &GitOpts) -> Result<String, String> {
    let index = index.to_string_lossy().into_owned();
    let env = [("GIT_INDEX_FILE", index.as_str())];
    let indexed = GitOpts {
        scrub_env: true,
        env: &env,
        ..GitOpts::default()
    };
    // Seeding from HEAD keeps tracked-but-ignored entries; an unborn HEAD seeds nothing.
    match git(dir, &["rev-parse", "--verify", "HEAD"], plain) {
        Ok(run) if run.exit_code == Some(0) => {
            git_text(dir, &["read-tree", "HEAD"], &indexed)
                .map_err(|e| format!("git read-tree HEAD in {}: {e}", dir.display()))?;
        }
        Ok(_) => {}
        Err(e) => {
            return Err(format!(
                "git rev-parse --verify HEAD in {}: {e}",
                dir.display()
            ));
        }
    }
    git_text(dir, &["add", "-A"], &indexed)
        .map_err(|e| format!("git add -A in {}: {e}", dir.display()))?;
    git_text(dir, &["write-tree"], &indexed)
        .map_err(|e| format!("git write-tree in {}: {e}", dir.display()))
}
