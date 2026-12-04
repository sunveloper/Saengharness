//! Runtime watchdog: a heartbeat task on the tokio runtime (a timer, so it also stops when no
//! worker drives IO/timers) and a plain std thread that checks it. A heartbeat older than
//! `STALL_S` logs ERROR `watchdog: runtime stalled` once per stall and writes a full minidump to
//! `<data>/dumps/` (the 2026-10-26 hang, docs/claude-accounts.md). Doc:
//! `docs/logging.md#runtime-watchdog`.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// Heartbeat period on the runtime.
pub const BEAT: Duration = Duration::from_secs(5);
/// Watchdog check period (std thread).
pub const CHECK: Duration = Duration::from_secs(10);
/// Seconds without a heartbeat that count as a stall.
pub const STALL_S: f64 = 30.0;
/// Dumps kept in `<data>/dumps/` (full dumps are hundreds of MB).
pub const KEEP_DUMPS: usize = 3;

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Stalled { stalled_s: u64 },
    Recovered { stalled_s: u64 },
}

/// Stall verdicts, one report per stall.
#[derive(Debug, Default)]
pub struct Watch {
    /// Longest heartbeat age seen in the current stall; None = not stalled.
    stall: Option<f64>,
}

impl Watch {
    /// `since_beat` = seconds since the last heartbeat; `overslept` = seconds the watchdog woke
    /// past its own `CHECK` sleep. Machine sleep freezes both, so a check that overslept by
    /// `STALL_S` or more is skipped.
    pub fn check(&mut self, since_beat: f64, overslept: f64) -> Option<Event> {
        if overslept >= STALL_S {
            return None;
        }
        match (self.stall, since_beat >= STALL_S) {
            (None, true) => {
                self.stall = Some(since_beat);
                Some(Event::Stalled {
                    stalled_s: since_beat as u64,
                })
            }
            (Some(worst), true) => {
                self.stall = Some(worst.max(since_beat));
                None
            }
            (Some(worst), false) => {
                self.stall = None;
                Some(Event::Recovered {
                    stalled_s: worst as u64,
                })
            }
            (None, false) => None,
        }
    }
}

/// Starts the heartbeat on the current runtime and the watchdog thread; dumps go to `dumps`.
pub fn spawn(dumps: PathBuf) {
    let start = Instant::now();
    let beat = Arc::new(AtomicU64::new(0));
    let b = beat.clone();
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(BEAT).await;
            b.store(start.elapsed().as_millis() as u64, Ordering::Relaxed);
        }
    });
    let spawned = std::thread::Builder::new()
        .name("runtime-watchdog".into())
        .spawn(move || {
            let mut watch = Watch::default();
            loop {
                let slept = Instant::now();
                std::thread::sleep(CHECK);
                let overslept = slept.elapsed().saturating_sub(CHECK).as_secs_f64();
                let now_ms = start.elapsed().as_millis() as u64;
                let since_beat =
                    now_ms.saturating_sub(beat.load(Ordering::Relaxed)) as f64 / 1000.0;
                report(watch.check(since_beat, overslept), overslept, &dumps);
            }
        });
    match spawned {
        Ok(_) => tracing::info!(stall_s = STALL_S, "watchdog: started"),
        Err(error) => tracing::error!(%error, "watchdog: thread spawn failed"),
    }
}

/// Logs one `Watch::check` verdict; a stall also writes a dump to `dumps`, returned as is.
pub fn report(
    event: Option<Event>,
    overslept: f64,
    dumps: &Path,
) -> Option<std::io::Result<PathBuf>> {
    match event {
        Some(Event::Stalled { stalled_s }) => {
            let dump = write_dump(dumps);
            tracing::error!(
                stalled_s,
                dump = %dump.as_ref().map_or_else(|e| format!("failed: {e}"), |p| p.display().to_string()),
                hint = "no tokio worker drives IO/timers; read the dump stacks (docs/claude-accounts.md hang incident)",
                "watchdog: runtime stalled"
            );
            Some(dump)
        }
        Some(Event::Recovered { stalled_s }) => {
            tracing::warn!(stalled_s, "watchdog: runtime recovered");
            None
        }
        None if overslept >= STALL_S => {
            tracing::info!(
                overslept_s = overslept as u64,
                reason = "machine sleep",
                "watchdog: check skipped"
            );
            None
        }
        None => None,
    }
}

/// Writes a full-memory minidump of this process to `dir` as
/// `saengharness-<pid>-stall-<local time>.dmp`, then keeps the newest `KEEP_DUMPS`. The dump holds
/// tokens: never share it.
pub fn write_dump(dir: &Path) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let name = format!(
        "saengharness-{}-stall-{}.dmp",
        std::process::id(),
        chrono::Local::now().format("%Y%m%d-%H%M%S")
    );
    let path = dir.join(name);
    let file = std::fs::File::create(&path)?;
    minidump(&file)?;
    drop(file);
    prune_dumps(dir);
    Ok(path)
}

#[cfg(windows)]
fn minidump(file: &std::fs::File) -> std::io::Result<()> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::Diagnostics::Debug::{
        MiniDumpWithFullMemory, MiniDumpWithHandleData, MiniDumpWithThreadInfo, MiniDumpWriteDump,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetCurrentProcessId};
    // SAFETY: the process pseudo-handle and an open, writable file handle; null optional params.
    let ok = unsafe {
        MiniDumpWriteDump(
            GetCurrentProcess(),
            GetCurrentProcessId(),
            file.as_raw_handle(),
            MiniDumpWithFullMemory | MiniDumpWithHandleData | MiniDumpWithThreadInfo,
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
        )
    };
    if ok == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(not(windows))]
fn minidump(_file: &std::fs::File) -> std::io::Result<()> {
    Err(std::io::Error::other("minidump is Windows only"))
}

/// Deletes all but the newest `KEEP_DUMPS` `*-stall-*.dmp` files (by modified time).
fn prune_dumps(dir: &Path) {
    let mut dumps: Vec<PathBuf> = match std::fs::read_dir(dir) {
        Ok(entries) => entries
            .filter_map(|e| {
                e.map_err(|err| tracing::warn!(error = %err, "watchdog: dump dir entry unreadable"))
                    .ok()
            })
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.contains("-stall-") && n.ends_with(".dmp"))
            })
            .collect(),
        Err(error) => {
            tracing::warn!(%error, dir = %dir.display(), "watchdog: dump prune skipped");
            return;
        }
    };
    // silent-ok: an unreadable mtime sorts oldest, so that dump goes first
    dumps.sort_by_key(|p| std::fs::metadata(p).and_then(|m| m.modified()).ok());
    let excess = dumps.len().saturating_sub(KEEP_DUMPS);
    for old in &dumps[..excess] {
        if let Err(error) = std::fs::remove_file(old) {
            tracing::warn!(%error, path = %old.display(), "watchdog: old dump not removed");
        }
    }
}
