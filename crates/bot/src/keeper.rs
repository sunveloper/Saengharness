//! Keeper: named long-lived processes per thread that the bot spawns itself, outside any turn
//! job (docs/designs/agy-usage.md Part 2, K3-K5, K9). They die on `stop`, idle TTL, thread close
//! and bot shutdown; nothing else kills them. Output goes to `<data_dir>/kept/<thread>/<name>.log`.
//!
//! Each process has its own [`JobObject`] (tree kill on stop). On Windows it also stays in the
//! bot job it inherited, so a bot exit kills it.
//! ponytail: Linux has no process group / `PR_SET_PDEATHSIG` helper in this codebase and
//! `common::process::kill_process_tree` is a no-op there, so stop only kills the leader; add a
//! `libc` setpgid + killpg when the keeper ships on Linux.
//! ponytail: an exit is noticed when the registry is next read (`list`, `start`, `stop`, `sweep`),
//! not by a waiter thread, so `op=keep.exit` is logged late.

pub mod api;
pub mod ui;

use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use common::process::{
    ConsoleMode, JobObject, Program, ProgramInputs, SpawnSpec, kill_process_tree, std_command,
};

/// Caps and TTL the caller passes in (config keys come later).
#[derive(Clone, Debug)]
pub struct KeeperLimits {
    /// Running processes per thread.
    pub max_per_thread: usize,
    /// Running processes in the whole bot.
    pub max_total: usize,
    /// A thread with no `touch` for this long loses its processes on `sweep`.
    pub idle_ttl: Duration,
    /// A log over this many bytes drops its oldest half.
    pub log_max_bytes: u64,
}

/// Why a keeper call was refused or failed.
#[derive(Debug, thiserror::Error)]
pub enum KeepError {
    /// Name outside `[A-Za-z0-9._-]{1,40}`.
    #[error("bad name {0:?}: use 1-40 chars of A-Z a-z 0-9 . _ -")]
    BadName(String),
    /// cwd missing or not resolvable.
    #[error("cwd {0} cannot be resolved: {1}")]
    CwdMissing(PathBuf, String),
    /// cwd resolves outside every allowed root.
    #[error("cwd {0} is outside the allowed roots")]
    CwdOutside(PathBuf),
    /// Same name still running.
    #[error("{name} is already running (pid {pid}); stop it first")]
    Duplicate {
        /// The name asked for.
        name: String,
        /// Pid of the running one.
        pid: u32,
    },
    /// Per-thread cap reached.
    #[error("thread already keeps {0} running processes (cap)")]
    ThreadCap(usize),
    /// Bot-wide cap reached.
    #[error("bot already keeps {0} running processes (cap)")]
    TotalCap(usize),
    /// No such name in this thread.
    #[error("no kept process named {0}")]
    NotFound(String),
    /// Log or spawn failure.
    #[error("{0}")]
    Spawn(String),
}

/// Result of a successful `start`.
#[derive(Clone, Debug)]
pub struct Kept {
    /// Name given.
    pub name: String,
    /// OS pid.
    pub pid: u32,
    /// Log file path.
    pub log: PathBuf,
}

/// Run state of a kept process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeptState {
    /// Still running.
    Running,
    /// Ended by itself; `None` when the OS gave no code (signal).
    Exited(Option<i32>),
}

/// One row of `list`.
#[derive(Clone, Debug)]
pub struct KeptInfo {
    /// Name given.
    pub name: String,
    /// OS pid.
    pub pid: u32,
    /// Running or exited.
    pub state: KeptState,
    /// Wall-clock start.
    pub started: SystemTime,
    /// Log file path.
    pub log: PathBuf,
}

/// Log file that drops its oldest half when a write would pass `max` bytes.
pub struct LogSink {
    file: std::fs::File,
    size: u64,
    max: u64,
}

impl LogSink {
    /// Create (truncate) `path`, making its parent dir.
    pub fn new(path: &Path, max: u64) -> std::io::Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(path)?;
        Ok(Self { file, size: 0, max })
    }

    /// Append `data`; over the cap, first drop the oldest half (cut after a newline if any).
    pub fn write(&mut self, data: &[u8]) -> std::io::Result<()> {
        let data = &data[data.len().saturating_sub(self.max as usize)..];
        if self.size + data.len() as u64 > self.max {
            let mut buf = Vec::new();
            self.file.seek(SeekFrom::Start(0))?;
            self.file.read_to_end(&mut buf)?;
            let mut cut = buf.len() / 2;
            if let Some(nl) = buf[cut..].iter().position(|&b| b == b'\n') {
                cut += nl + 1;
            }
            self.file.set_len(0)?;
            self.file.seek(SeekFrom::Start(0))?;
            self.file.write_all(&buf[cut..])?;
            self.size = (buf.len() - cut) as u64;
        }
        self.file.seek(SeekFrom::End(0))?;
        self.file.write_all(data)?;
        self.size += data.len() as u64;
        Ok(())
    }
}

struct Entry {
    name: String,
    pid: u32,
    child: Child,
    job: JobObject,
    started: SystemTime,
    log: PathBuf,
    exit: Option<Option<i32>>,
}

// SAFETY: the only non-Send field is the `JobObject`'s Windows HANDLE, a process-wide kernel
// handle that any thread may use; `Entry` values live behind the `Keeper` mutex.
unsafe impl Send for Entry {}

impl Entry {
    fn info(&self) -> KeptInfo {
        KeptInfo {
            name: self.name.clone(),
            pid: self.pid,
            state: match self.exit {
                None => KeptState::Running,
                Some(code) => KeptState::Exited(code),
            },
            started: self.started,
            log: self.log.clone(),
        }
    }
}

#[derive(Default)]
struct Inner {
    procs: HashMap<u64, Vec<Entry>>,
    activity: HashMap<u64, Instant>,
}

/// Registry of kept processes. Share it behind an `Arc`.
pub struct Keeper {
    data_dir: PathBuf,
    limits: KeeperLimits,
    inner: Mutex<Inner>,
}

fn valid_name(name: &str) -> bool {
    (1..=40).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// Record exits of children that ended by themselves.
fn refresh(thread: u64, entries: &mut [Entry]) {
    for e in entries.iter_mut().filter(|e| e.exit.is_none()) {
        match e.child.try_wait() {
            Ok(Some(status)) => {
                e.exit = Some(status.code());
                tracing::info!(
                    op = "keep.exit", thread, name = %e.name, pid = e.pid, code = ?status.code(),
                    "keeper: process exited"
                );
            }
            Ok(None) => {}
            Err(err) => tracing::error!(
                op = "keep.exit", thread, name = %e.name, pid = e.pid, error = %err,
                "keeper: try_wait failed"
            ),
        }
    }
}

/// Kill the whole tree and reap.
fn kill_entry(e: &mut Entry) {
    e.job.kill();
    kill_process_tree(e.pid);
    // silent-ok: leader may already be gone; the wait below reaps it either way
    let _ = e.child.kill();
    // silent-ok: best-effort reap after the tree kill, nothing left to do on error
    let _ = e.child.wait();
}

fn drain(mut stream: impl Read + Send + 'static, sink: Arc<Mutex<LogSink>>, label: String) {
    let spawned = std::thread::Builder::new().name("keeper-log".into()).spawn(move || {
        let mut buf = [0u8; 8192];
        while let Ok(n) = stream.read(&mut buf) {
            if n == 0 {
                break;
            }
            let mut sink = sink.lock().unwrap_or_else(PoisonError::into_inner);
            if let Err(e) = sink.write(&buf[..n]) {
                tracing::error!(op = "keep.log", name = %label, error = %e, "keeper: log write failed; output dropped");
                break;
            }
        }
    });
    if let Err(e) = spawned {
        tracing::error!(op = "keep.log", error = %e, "keeper: log thread spawn failed");
    }
}

impl Keeper {
    /// A keeper writing logs under `data_dir/kept`.
    pub fn new(data_dir: impl Into<PathBuf>, limits: KeeperLimits) -> Self {
        Self {
            data_dir: data_dir.into(),
            limits,
            inner: Mutex::new(Inner::default()),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Spawn `program args` in `cwd` (must sit inside `allowed_roots`) as `name` for `thread`.
    /// `env` is the whole child environment (the caller strips what must not leak).
    #[allow(clippy::too_many_arguments)]
    pub fn start(
        &self,
        thread: u64,
        name: &str,
        cwd: &Path,
        program: &str,
        args: &[String],
        env: &[(String, String)],
        allowed_roots: &[PathBuf],
    ) -> Result<Kept, KeepError> {
        let refuse = |reason: &str, err: KeepError| {
            tracing::error!(
                op = "keep.start", outcome = "refused", reason, thread, name, error = %err,
                "keeper: start refused"
            );
            err
        };
        if !valid_name(name) {
            return Err(refuse("name", KeepError::BadName(name.to_string())));
        }
        let canon = dunce::canonicalize(cwd).map_err(|e| {
            refuse(
                "cwd",
                KeepError::CwdMissing(cwd.to_path_buf(), e.to_string()),
            )
        })?;
        let inside = allowed_roots
            .iter()
            // silent-ok: an unresolvable root cannot contain the cwd; it just never matches
            .filter_map(|r| dunce::canonicalize(r).ok())
            .any(|r| canon.starts_with(r));
        if !inside {
            return Err(refuse("cwd_outside", KeepError::CwdOutside(canon)));
        }

        let mut inner = self.lock();
        let entries = inner.procs.entry(thread).or_default();
        refresh(thread, entries);
        if let Some(e) = entries.iter().find(|e| e.name == name && e.exit.is_none()) {
            return Err(refuse(
                "duplicate",
                KeepError::Duplicate {
                    name: name.to_string(),
                    pid: e.pid,
                },
            ));
        }
        let running = entries.iter().filter(|e| e.exit.is_none()).count();
        if running >= self.limits.max_per_thread {
            return Err(refuse(
                "thread_cap",
                KeepError::ThreadCap(self.limits.max_per_thread),
            ));
        }
        let total: usize = inner
            .procs
            .values()
            .flatten()
            .filter(|e| e.exit.is_none())
            .count();
        if total >= self.limits.max_total {
            return Err(refuse(
                "total_cap",
                KeepError::TotalCap(self.limits.max_total),
            ));
        }

        let log = self
            .data_dir
            .join("kept")
            .join(thread.to_string())
            .join(format!("{name}.log"));
        let fail = |what: &str, err: String| {
            tracing::error!(
                op = "keep.start", outcome = "failed", thread, name, program, what, error = %err,
                "keeper: spawn failed"
            );
            KeepError::Spawn(format!("{what}: {err}"))
        };
        let sink = LogSink::new(&log, self.limits.log_max_bytes)
            .map_err(|e| fail("log", e.to_string()))?;
        let prog = Program::McpServer(program.to_string()); // generic path / PATH+PATHEXT lookup
        let inputs = ProgramInputs::default();
        let mut cmd = std_command(&SpawnSpec {
            program: &prog,
            inputs: &inputs,
            args: args.iter().map(Into::into).collect(),
            cwd: Some(canon.clone()),
            console: ConsoleMode::Inherit,
            show_tool_consoles: false,
        })
        .map_err(|e| fail("resolve", e.to_string()))?;
        cmd.env_clear()
            .envs(env.iter().map(|(k, v)| (k, v)))
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = cmd.spawn().map_err(|e| fail("spawn", e.to_string()))?;
        let pid = child.id();
        let job = JobObject::new();
        job.assign(pid);
        let sink = Arc::new(Mutex::new(sink));
        if let Some(out) = child.stdout.take() {
            drain(out, sink.clone(), name.to_string());
        }
        if let Some(err) = child.stderr.take() {
            drain(err, sink, name.to_string());
        }
        // An exited entry of the same name is replaced.
        let entries = inner.procs.entry(thread).or_default();
        entries.retain(|e| e.name != name);
        entries.push(Entry {
            name: name.to_string(),
            pid,
            child,
            job,
            started: SystemTime::now(),
            log: log.clone(),
            exit: None,
        });
        inner.activity.insert(thread, Instant::now());
        tracing::info!(
            op = "keep.start", thread, name, pid, program, cwd = %canon.display(),
            "keeper: started"
        );
        Ok(Kept {
            name: name.to_string(),
            pid,
            log,
        })
    }

    /// The thread's kept processes, running and exited.
    pub fn list(&self, thread: u64) -> Vec<KeptInfo> {
        let mut inner = self.lock();
        let Some(entries) = inner.procs.get_mut(&thread) else {
            return Vec::new();
        };
        refresh(thread, entries);
        entries.iter().map(Entry::info).collect()
    }

    /// Stop `name` (kill tree if running) and forget it; returns its last info.
    pub fn stop(&self, thread: u64, name: &str, reason: &str) -> Result<KeptInfo, KeepError> {
        let mut inner = self.lock();
        let entries = inner.procs.entry(thread).or_default();
        refresh(thread, entries);
        let Some(i) = entries.iter().position(|e| e.name == name) else {
            tracing::error!(
                op = "keep.stop",
                outcome = "refused",
                reason = "not_found",
                thread,
                name,
                "keeper: stop refused"
            );
            return Err(KeepError::NotFound(name.to_string()));
        };
        let mut e = entries.remove(i);
        Ok(Self::finish(thread, &mut e, reason))
    }

    fn finish(thread: u64, e: &mut Entry, reason: &str) -> KeptInfo {
        if e.exit.is_none() {
            kill_entry(e);
        }
        tracing::info!(
            op = "keep.stop", thread, name = %e.name, pid = e.pid, reason,
            was_running = e.exit.is_none(), "keeper: stopped"
        );
        e.info()
    }

    /// Last `lines` lines of the process's log.
    pub fn log_tail(&self, thread: u64, name: &str, lines: usize) -> Result<String, KeepError> {
        let log = self
            .list(thread)
            .into_iter()
            .find(|i| i.name == name)
            .map(|i| i.log)
            .ok_or_else(|| KeepError::NotFound(name.to_string()))?;
        let bytes = std::fs::read(&log).map_err(|e| {
            tracing::error!(op = "keep.log", thread, name, error = %e, "keeper: log read failed");
            KeepError::Spawn(format!("log: {e}"))
        })?;
        let text = String::from_utf8_lossy(&bytes);
        let all: Vec<&str> = text.lines().collect();
        Ok(all[all.len().saturating_sub(lines)..].join("\n"))
    }

    /// Mark the thread active now (resets its idle clock).
    pub fn touch(&self, thread: u64) {
        self.lock().activity.insert(thread, Instant::now());
    }

    /// Stop every process of threads idle for `idle_ttl` as of `now`; returns the count stopped.
    pub fn sweep(&self, now: Instant) -> usize {
        let mut inner = self.lock();
        let idle: Vec<u64> = inner
            .procs
            .keys()
            .copied()
            .filter(|t| {
                inner
                    .activity
                    .get(t)
                    .is_none_or(|a| now.saturating_duration_since(*a) >= self.limits.idle_ttl)
            })
            .collect();
        idle.into_iter()
            .map(|t| Self::stop_in(&mut inner, t, "ttl"))
            .sum()
    }

    /// Stop every process of `thread`; returns the count stopped.
    pub fn stop_thread(&self, thread: u64, reason: &str) -> usize {
        Self::stop_in(&mut self.lock(), thread, reason)
    }

    /// Stop everything (bot shutdown).
    pub fn stop_all(&self, reason: &str) -> usize {
        let mut inner = self.lock();
        let threads: Vec<u64> = inner.procs.keys().copied().collect();
        threads
            .into_iter()
            .map(|t| Self::stop_in(&mut inner, t, reason))
            .sum()
    }

    fn stop_in(inner: &mut Inner, thread: u64, reason: &str) -> usize {
        inner.activity.remove(&thread);
        let Some(mut entries) = inner.procs.remove(&thread) else {
            return 0;
        };
        refresh(thread, &mut entries);
        entries
            .iter_mut()
            .map(|e| Self::finish(thread, e, reason))
            .count()
    }
}
