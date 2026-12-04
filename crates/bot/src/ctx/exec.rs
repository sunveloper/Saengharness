//! Run one child to its end with a deadline and capture its output: the shared core of
//! `saengharness ctx run` (stdout + stderr merged into one pipe) and `saengharness mcp subagent`
//! (separate pipes, prompt on stdin). Synchronous: both callers are short-lived CLI processes.

use std::io::{self, Read, Write};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

/// Poll interval while waiting for the child.
const POLL: Duration = Duration::from_millis(50);

/// What [`capture`] got back.
#[derive(Debug, Default)]
pub struct Captured {
    /// Exit code; `None` when killed by a signal (non-Windows) or after a timeout.
    pub code: Option<i32>,
    pub stdout: Vec<u8>,
    /// Empty when `merge` was set (stderr went into `stdout`).
    pub stderr: Vec<u8>,
    /// The deadline passed and the process tree was killed.
    pub timed_out: bool,
}

fn drain(mut reader: io::PipeReader) -> thread::JoinHandle<Vec<u8>> {
    thread::spawn(move || {
        let mut buf = Vec::new();
        if let Err(e) = reader.read_to_end(&mut buf) {
            tracing::warn!(error = %e, len = buf.len(), "ctx: pipe read failed");
        }
        buf
    })
}

/// Spawn `cmd` (already built by `common::process::std_command`), feed `stdin` when given,
/// wait up to `timeout`, then kill the whole tree. `merge` sends stderr into the stdout pipe
/// in arrival order. Reads to EOF: a background
/// grandchild that keeps the pipe open keeps this waiting.
pub fn capture(
    mut cmd: Command,
    stdin: Option<Vec<u8>>,
    merge: bool,
    timeout: Duration,
) -> io::Result<Captured> {
    let (out_r, out_w) = io::pipe()?;
    let err_r = if merge {
        cmd.stderr(out_w.try_clone()?);
        None
    } else {
        let (r, w) = io::pipe()?;
        cmd.stderr(w);
        Some(r)
    };
    cmd.stdout(out_w);
    if stdin.is_some() {
        cmd.stdin(Stdio::piped());
    }
    let mut child = cmd.spawn()?;
    // The Command holds the parent's copies of the write ends: drop them, or EOF never comes.
    drop(cmd);
    let feeder = match (child.stdin.take(), stdin) {
        (Some(mut pipe), Some(bytes)) => Some(thread::spawn(move || {
            if let Err(e) = pipe.write_all(&bytes) {
                tracing::warn!(error = %e, len = bytes.len(), "ctx: stdin write failed");
            }
        })),
        _ => None,
    };
    let out = drain(out_r);
    let err = err_r.map(drain);
    // A timeout too big for an Instant means no deadline.
    let deadline = Instant::now().checked_add(timeout);
    let mut timed_out = false;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if deadline.is_some_and(|d| Instant::now() >= d) {
            timed_out = true;
            tracing::warn!(
                ms = timeout.as_millis() as u64,
                outcome = "killed",
                "ctx: child timed out"
            );
            common::process::kill_process_tree(child.id());
            // Non-Windows tree kill is a no-op: at least the direct child dies. Already gone
            // after the tree kill is the usual error: not worth a line.
            // silent-ok: already-exited child is the usual error after the tree kill
            let _ = child.kill();
            break child.wait()?;
        }
        thread::sleep(POLL);
    };
    let joined = |h: thread::JoinHandle<Vec<u8>>| {
        h.join().unwrap_or_else(|_| {
            tracing::warn!(reason = "reader thread panicked", "ctx: output lost");
            Vec::new()
        })
    };
    if let Some(feeder) = feeder
        && feeder.join().is_err()
    {
        tracing::warn!(reason = "stdin thread panicked", "ctx: stdin feed lost");
    }
    let stdout = joined(out);
    let stderr = err.map(joined).unwrap_or_default(); // silent-ok: no stderr reader means empty stderr
    Ok(Captured {
        code: if timed_out { None } else { status.code() },
        stdout,
        stderr,
        timed_out,
    })
}
