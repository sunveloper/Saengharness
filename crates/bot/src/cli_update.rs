//! Backend CLI auto-update: runs each CLI's own `<cli> update` while no process of it runs.
//! Doc: `docs/cli-update.md`, design `docs/designs/backend-cli-update.md`.

use common::process::{
    ConsoleMode, ProcEntry, Program, ProgramInputs, process_snapshot, run_captured,
};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};
use tokio::sync::{OwnedRwLockReadGuard, OwnedRwLockWriteGuard, RwLock};

/// The four CLIs, in update order. Backend names equal CLI names.
pub const CLIS: [&str; 4] = ["agy", "claude", "codex", "grok"];

/// Bound on a job's wait for a running update (`CLI_UPDATE_TIMEOUT_S`, set at boot).
static WAIT_S: AtomicU64 = AtomicU64::new(300);

pub fn set_wait_s(secs: u64) {
    WAIT_S.store(secs, Ordering::Relaxed);
}

/// Result of one bounded child run. `exit: None` = killed at the deadline.
pub struct Output {
    pub exit: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

/// Everything the loop needs from the OS; tests fake it.
pub trait Runner: Send + Sync + 'static {
    /// The CLI resolves on PATH.
    fn installed(&self, cli: &str) -> bool;
    /// Process census.
    fn snapshot(&self) -> Vec<ProcEntry>;
    /// `<cli> <args>` with a deadline; `Err` = did not start.
    fn run(&self, cli: &str, args: &[&str], timeout: Duration) -> Result<Output, String>;
}

fn program(cli: &str) -> Option<Program> {
    Some(match cli {
        "agy" => Program::Agy,
        "claude" => Program::Claude,
        "codex" => Program::Codex,
        "grok" => Program::Grok,
        _ => return None,
    })
}

/// The real OS runner: argv direct, no window, tree killed on timeout.
pub struct SystemRunner;

impl Runner for SystemRunner {
    fn installed(&self, cli: &str) -> bool {
        program(cli).is_some_and(|p| p.resolve(&ProgramInputs::default()).is_ok())
    }

    fn snapshot(&self) -> Vec<ProcEntry> {
        process_snapshot()
    }

    fn run(&self, cli: &str, args: &[&str], timeout: Duration) -> Result<Output, String> {
        let p = program(cli).ok_or_else(|| format!("unknown cli {cli}"))?;
        let c = run_captured(
            &p,
            args,
            &std::env::temp_dir(),
            ConsoleMode::NoWindow,
            timeout,
            &[("MSYS_NO_PATHCONV", "1")],
        )
        .map_err(|e| e.to_string())?;
        Ok(Output {
            exit: c.exit_code,
            stdout: c.stdout,
            stderr: c.stderr,
        })
    }
}

/// Per-CLI lock: jobs hold the read side for a turn, the updater the write side.
pub struct Leases {
    locks: HashMap<&'static str, Arc<RwLock<()>>>,
}

impl Default for Leases {
    fn default() -> Self {
        Self {
            locks: CLIS.iter().map(|c| (*c, Arc::default())).collect(),
        }
    }
}

static GLOBAL: LazyLock<Leases> = LazyLock::new(Leases::default);

/// The process-wide leases (jobs and the update loop).
pub fn global() -> &'static Leases {
    &GLOBAL
}

impl Leases {
    /// Held while a job of `backend` runs; waits (bounded) for a running update. `None` for a
    /// backend without a CLI, or after the wait timed out (the job goes on).
    pub async fn lease(&self, backend: &str) -> Option<OwnedRwLockReadGuard<()>> {
        let lock = self.locks.get(backend)?.clone();
        if let Ok(g) = lock.clone().try_read_owned() {
            return Some(g);
        }
        let secs = WAIT_S.load(Ordering::Relaxed);
        tracing::info!(
            op = "cli_update.wait",
            cli = backend,
            timeout_s = secs,
            "cli update: job waits for the update"
        );
        let t = Instant::now();
        match tokio::time::timeout(Duration::from_secs(secs), lock.read_owned()).await {
            Ok(g) => {
                tracing::info!(
                    op = "cli_update.wait",
                    cli = backend,
                    ms = t.elapsed().as_millis() as u64,
                    "cli update: wait over"
                );
                Some(g)
            }
            Err(_) => {
                tracing::warn!(
                    op = "cli_update.wait",
                    cli = backend,
                    timeout_s = secs,
                    next = "job starts anyway",
                    "cli update: wait timed out"
                );
                None
            }
        }
    }

    /// Backends with a job holding a lease now.
    pub fn running(&self) -> Vec<String> {
        self.locks
            .iter()
            .filter(|(_, l)| l.try_write().is_err())
            .map(|(c, _)| (*c).to_string())
            .collect()
    }

    fn try_exclusive(&self, cli: &str) -> Option<OwnedRwLockWriteGuard<()>> {
        self.locks.get(cli)?.clone().try_write_owned().ok()
    }
}

/// `cli` has a process in `snapshot` (grok: also `agent.exe`) or a job of that backend runs.
pub fn is_busy(snapshot: &[ProcEntry], cli: &str, running_backends: &[String]) -> bool {
    let exe = format!("{cli}.exe");
    snapshot.iter().any(|p| {
        p.image.eq_ignore_ascii_case(&exe)
            || (cli == "grok" && p.image.eq_ignore_ascii_case("agent.exe"))
    }) || running_backends.iter().any(|b| b == cli)
}

/// Official update command's args (after the CLI itself).
pub fn update_argv(_cli: &str) -> [&'static str; 1] {
    ["update"]
}

/// First semver-looking token (`1.5.25`, `v2.1.3`, `0.173.0-beta`) of `--version` output.
pub fn parse_version(text: &str) -> Option<String> {
    text.split_whitespace().find_map(|w| {
        let w = w.trim_start_matches('v');
        let core = w.split(['-', '+']).next().unwrap_or(w);
        let parts: Vec<&str> = core.split('.').collect();
        (parts.len() == 3
            && parts
                .iter()
                .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit())))
        .then(|| w.to_string())
    })
}

fn tail(s: &str, n: usize) -> String {
    let s = s.trim();
    let skip = s.chars().count().saturating_sub(n);
    s.chars().skip(skip).collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Updated or already current.
    Done,
    /// Not on PATH: nothing to retry.
    NotInstalled,
    /// Retry at the next short interval.
    Busy,
    Failed,
}

impl Outcome {
    fn finished(self) -> bool {
        matches!(self, Self::Done | Self::NotInstalled)
    }
}

fn fail(cli: &str, step: &str, exit: Option<i32>, stderr: &str) -> Outcome {
    tracing::error!(op = "cli_update.fail", cli, step, exit = ?exit, stderr_tail = %tail(stderr, 300), next = "retry next interval", "cli update: failed");
    Outcome::Failed
}

/// One CLI, blocking runner calls; the caller runs it off the async threads.
fn update_blocking(cli: &str, runner: &dyn Runner, leases: &Leases, timeout: Duration) -> Outcome {
    if !runner.installed(cli) {
        tracing::info!(
            op = "cli_update.skip",
            cli,
            reason = "not_installed",
            "cli update: skipped"
        );
        return Outcome::NotInstalled;
    }
    let running = leases.running();
    let busy = is_busy(&runner.snapshot(), cli, &running);
    let guard = if busy {
        None
    } else {
        leases.try_exclusive(cli)
    };
    let Some(_guard) = guard else {
        tracing::info!(
            op = "cli_update.skip",
            cli,
            reason = "busy",
            "cli update: skipped"
        );
        return Outcome::Busy;
    };
    let t = Instant::now();
    let version = |step: &str| -> Result<String, Outcome> {
        match runner.run(cli, &["--version"], timeout) {
            Ok(o) if o.exit == Some(0) => parse_version(&o.stdout).ok_or_else(|| {
                fail(
                    cli,
                    step,
                    o.exit,
                    &format!("no version in: {}", tail(&o.stdout, 100)),
                )
            }),
            Ok(o) => Err(fail(cli, step, o.exit, &o.stderr)),
            Err(e) => Err(fail(cli, step, None, &e)),
        }
    };
    let from = match version("version") {
        Ok(v) => v,
        Err(o) => return o,
    };
    let args = update_argv(cli);
    let out = match runner.run(cli, &args, timeout) {
        Ok(o) => o,
        Err(e) => return fail(cli, "update", None, &e),
    };
    match out.exit {
        None => return fail(cli, "timeout", None, &out.stderr),
        Some(0) => {}
        code => return fail(cli, "update", code, &out.stderr),
    }
    let to = match version("version") {
        Ok(v) => v,
        Err(o) => return o,
    };
    tracing::info!(op = "cli_update.done", cli, from = %from, to = %to, exit = 0, ms = t.elapsed().as_millis() as u64, "cli update: done");
    Outcome::Done
}

/// One CLI on a blocking task; a panic is logged `step=panic` and counts as failed.
pub async fn update_one(
    cli: &str,
    runner: Arc<dyn Runner>,
    leases: &'static Leases,
    timeout: Duration,
) -> Outcome {
    let name = cli.to_string();
    let joined = tokio::task::spawn_blocking(move || {
        update_blocking(&name, runner.as_ref(), leases, timeout)
    })
    .await;
    match joined {
        Ok(o) => o,
        Err(e) => {
            let error = match e.try_into_panic() {
                Ok(p) => p
                    .downcast_ref::<&str>()
                    .map(|s| s.to_string())
                    .or_else(|| p.downcast_ref::<String>().cloned())
                    .unwrap_or_else(|| "non-string panic".into()),
                Err(e) => format!("task cancelled: {e}"),
            };
            tracing::error!(op = "cli_update.fail", cli, step = "panic", %error, next = "retry next interval", "cli update: panicked");
            Outcome::Failed
        }
    }
}

/// One pass over `pending`; returns the CLIs still to retry. One failure never stops the rest.
pub async fn round(
    pending: &[String],
    runner: &Arc<dyn Runner>,
    leases: &'static Leases,
    timeout: Duration,
) -> Vec<String> {
    let mut left = Vec::new();
    for cli in pending {
        if !update_one(cli, runner.clone(), leases, timeout)
            .await
            .finished()
        {
            left.push(cli.clone());
        }
    }
    left
}

/// Loop settings (config keys `CLI_UPDATE_*`).
pub struct Config {
    pub hours: u64,
    pub retry_min: u64,
    pub timeout_s: u64,
    pub first_delay_s: u64,
    pub clis: Vec<String>,
}

/// The wiring loop: first pass after `first_delay_s`, retry the unfinished every `retry_min`,
/// then wait `hours`.
pub async fn run_loop(cfg: Config, runner: Arc<dyn Runner>) {
    for cli in CLIS.iter().filter(|c| !cfg.clis.iter().any(|x| x == *c)) {
        tracing::info!(
            op = "cli_update.skip",
            cli = *cli,
            reason = "disabled",
            "cli update: skipped"
        );
    }
    let order: Vec<String> = CLIS
        .iter()
        .filter(|c| cfg.clis.iter().any(|x| x == *c))
        .map(|c| (*c).to_string())
        .collect();
    tokio::time::sleep(Duration::from_secs(cfg.first_delay_s)).await;
    loop {
        let mut pending = order.clone();
        while !pending.is_empty() {
            pending = round(
                &pending,
                &runner,
                global(),
                Duration::from_secs(cfg.timeout_s),
            )
            .await;
            if !pending.is_empty() {
                tokio::time::sleep(Duration::from_secs(cfg.retry_min * 60)).await;
            }
        }
        tokio::time::sleep(Duration::from_secs(cfg.hours * 3600)).await;
    }
}
