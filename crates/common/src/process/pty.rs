//! A ConPTY shell for `!terminal` (spike S7, docs/spikes.md): `portable-pty` under four rules.
//!
//! 1. Ctrl+C reaches the child: [`spawn`] clears the inherited "ignore Ctrl+C" flag once
//!    (`SetConsoleCtrlHandler(NULL, FALSE)`) before the first shell.
//! 2. The DSR reply is the caller's (the vt100 screen knows the cursor).
//! 3. One [`JobObject`] holds the shell and the ConPTY host (`conhost.exe`/`OpenConsole.exe`),
//!    found by diffing this process's host children around `openpty`.
//! 4. [`Pty::close`] is bounded: kill the shell, drop the writer, drop the master on a thread
//!    and wait at most 5 s, else terminate the host; drop the job last.

use std::collections::HashSet;
use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, Once, PoisonError};
use std::time::Duration;

use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};

use crate::process::job::JobObject;
use crate::process::snapshot::process_snapshot;

/// What to start: `exe args...` in `cwd` on a `rows` x `cols` screen, plus `env`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PtySpec {
    pub exe: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub rows: u16,
    pub cols: u16,
    pub env: Vec<(String, String)>,
}

/// Writes bytes to the shell; fails once the shell is closed.
pub type PtyWriter = Arc<dyn Fn(&[u8]) -> io::Result<()> + Send + Sync>;

/// The job handle is not `Send`; it is only ever touched by the owning [`Pty`].
struct SendJob(#[expect(dead_code, reason = "held for its Drop")] JobObject);
// SAFETY: the job handle is a plain kernel handle; one owner uses it, never concurrently.
unsafe impl Send for SendJob {}

/// One live shell on a pseudo console.
pub struct Pty {
    child: Box<dyn Child + Send + Sync>,
    master: Option<Box<dyn MasterPty + Send>>,
    writer: Arc<Mutex<Option<Box<dyn Write + Send>>>>,
    host: Option<u32>,
    job: Option<SendJob>,
}

const HOSTS: [&str; 2] = ["conhost.exe", "openconsole.exe"];

fn host_children() -> HashSet<u32> {
    let own = std::process::id();
    process_snapshot()
        .into_iter()
        .filter(|entry| entry.ppid == own && HOSTS.contains(&entry.image.as_str()))
        .map(|entry| entry.pid)
        .collect()
}

// ponytail: one global lock serializes every openpty so the host diff sees only our new host;
// a parallel open waits ~100 ms. Upgrade: ask the ConPTY for its host pid if an API appears.
static OPEN: Mutex<()> = Mutex::new(());

/// Starts `spec` on a new pseudo console; returns the shell and its output stream.
pub fn spawn(spec: &PtySpec) -> io::Result<(Pty, Box<dyn Read + Send>)> {
    static CTRL_C: Once = Once::new();
    CTRL_C.call_once(enable_ctrl_c);
    let size = PtySize {
        rows: spec.rows,
        cols: spec.cols,
        pixel_width: 0,
        pixel_height: 0,
    };
    let (pair, host) = {
        let _guard = OPEN.lock().unwrap_or_else(PoisonError::into_inner);
        let before = host_children();
        let pair = std::panic::catch_unwind(|| native_pty_system().openpty(size))
            .map_err(|_| io::Error::other("openpty panicked"))?
            .map_err(|error| io::Error::other(format!("openpty: {error}")))?;
        let host = host_children().difference(&before).copied().next();
        (pair, host)
    };
    if host.is_none() {
        tracing::warn!("pty: host process not found; close relies on the master drop");
    }
    let mut command = CommandBuilder::new(&spec.exe);
    command.args(&spec.args);
    command.cwd(&spec.cwd);
    for (key, value) in &spec.env {
        command.env(key, value);
    }
    let child = pair
        .slave
        .spawn_command(command)
        .map_err(|error| io::Error::other(format!("spawn: {error}")))?;
    drop(pair.slave);
    let job = JobObject::new();
    if let Some(pid) = child.process_id() {
        job.assign(pid);
    }
    if let Some(pid) = host {
        job.assign(pid);
    }
    let reader = pair
        .master
        .try_clone_reader()
        .map_err(|error| io::Error::other(format!("reader: {error}")))?;
    let writer = pair
        .master
        .take_writer()
        .map_err(|error| io::Error::other(format!("writer: {error}")))?;
    tracing::info!(
        exe = %spec.exe.display(),
        pid = ?child.process_id(),
        host = ?host,
        rows = spec.rows,
        cols = spec.cols,
        "pty: shell started"
    );
    Ok((
        Pty {
            child,
            master: Some(pair.master),
            writer: Arc::new(Mutex::new(Some(writer))),
            host,
            job: Some(SendJob(job)),
        },
        reader,
    ))
}

impl Pty {
    /// A writer handle; it fails with `BrokenPipe` after [`Self::close`].
    pub fn writer(&self) -> PtyWriter {
        let writer = self.writer.clone();
        Arc::new(move |bytes: &[u8]| {
            let mut guard = writer.lock().unwrap_or_else(PoisonError::into_inner);
            let Some(writer) = guard.as_mut() else {
                return Err(io::Error::new(io::ErrorKind::BrokenPipe, "pty closed"));
            };
            writer.write_all(bytes)?;
            writer.flush()
        })
    }

    /// The shell exited by itself.
    pub fn exited(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(Some(_)))
    }

    /// Bounded teardown (rule 4); blocks at most ~5 s.
    pub fn close(mut self) {
        if let Err(error) = self.child.kill()
            && error.raw_os_error() != Some(6)
        {
            tracing::debug!(%error, "pty: shell kill failed");
        }
        self.writer
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(master) = self.master.take() {
            let (done, wait) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                drop(master);
                let _ = done.send(());
            });
            if wait.recv_timeout(Duration::from_secs(5)).is_err() {
                tracing::warn!(host = ?self.host, "pty: master drop hung; terminating host");
                if let Some(pid) = self.host {
                    terminate(pid);
                }
            }
        }
        drop(self.job.take());
        tracing::info!("pty: shell closed");
    }
}

#[cfg(windows)]
fn enable_ctrl_c() {
    // SAFETY: a NULL handler with FALSE only clears this process's "ignore Ctrl+C" flag.
    let ok = unsafe { windows_sys::Win32::System::Console::SetConsoleCtrlHandler(None, 0) };
    if ok == 0 {
        tracing::warn!("pty: SetConsoleCtrlHandler failed; Ctrl+C may not reach the shell");
    }
}

#[cfg(not(windows))]
fn enable_ctrl_c() {}

#[cfg(windows)]
fn terminate(pid: u32) {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_TERMINATE, TerminateProcess};
    // SAFETY: the handle is null-checked and closed after use.
    unsafe {
        let handle = OpenProcess(PROCESS_TERMINATE, 0, pid);
        if handle.is_null() {
            return;
        }
        TerminateProcess(handle, 1);
        CloseHandle(handle);
    }
}

#[cfg(not(windows))]
fn terminate(_pid: u32) {}

#[cfg(all(test, windows))]
mod tests {
    use super::terminate;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    #[test]
    fn terminate_ends_the_process_with_that_pid() {
        // A `ping` this test starts itself: 60 s of replies unless terminated.
        let mut child = Command::new("ping")
            .args(["-n", "60", "127.0.0.1"])
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        assert!(child.try_wait().unwrap().is_none(), "ping is running");
        terminate(child.id());
        let deadline = Instant::now() + Duration::from_secs(3);
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            if Instant::now() >= deadline {
                child.kill().unwrap(); // the leftover ping must not outlive the test
                panic!("terminate left ping running");
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        assert_eq!(status.code(), Some(1), "TerminateProcess exit code");
    }

    #[test]
    fn terminate_of_a_pid_that_does_not_exist_is_a_no_op() {
        // Pid 0 is the idle process: OpenProcess is refused, and terminate must just return.
        terminate(0);
    }
}
