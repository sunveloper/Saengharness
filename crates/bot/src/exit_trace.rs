//! Process exit trace: tells the next boot whether the last run ended under control.
//!
//! Rows in the `loop_runs` table of bot.db: `run:heartbeat` (every [`BEAT`] while running)
//! and `run:clean_exit` (marked when `run_with` returns after `boot: shutdown`). A heartbeat
//! newer than the clean exit at boot means the process died without its shutdown path
//! (killed, crashed, job closed): boot logs `boot: previous run ended unclean`. Windows
//! end-session and console ctrl events are logged as they arrive (docs/logging.md).

use std::sync::Arc;
use std::time::Duration;

use crate::loop_runs::LoopRuns;

pub const HEARTBEAT: &str = "run:heartbeat";
pub const CLEAN_EXIT: &str = "run:clean_exit";
/// Heartbeat interval: an unclean end is dated to within this.
pub const BEAT: Duration = Duration::from_secs(300);
/// Every n-th beat logs `process: alive` (15 min).
const ALIVE_EVERY: u64 = 3;

/// How the previous run ended, from the two rows.
#[derive(Debug, PartialEq, Eq)]
pub enum Previous {
    /// No heartbeat yet: first run with this db.
    First,
    Clean,
    Unclean {
        last_heartbeat: i64,
    },
}

pub fn previous(heartbeat: Option<i64>, clean: Option<i64>) -> Previous {
    match (heartbeat, clean) {
        (None, _) => Previous::First,
        (Some(beat), Some(exit)) if exit >= beat => Previous::Clean,
        (Some(last_heartbeat), _) => Previous::Unclean { last_heartbeat },
    }
}

fn now_s() -> i64 {
    chrono::Utc::now().timestamp()
}

pub struct ExitTrace {
    runs: LoopRuns,
}

impl ExitTrace {
    pub fn new(runs: LoopRuns) -> Self {
        Self { runs }
    }

    /// Boot (after the instance lock): logs the previous run's end, then marks a heartbeat.
    pub fn boot(&self) -> Previous {
        let verdict = previous(self.runs.last(HEARTBEAT), self.runs.last(CLEAN_EXIT));
        match &verdict {
            Previous::First => tracing::info!("boot: previous run unknown (first heartbeat)"),
            Previous::Clean => tracing::info!("boot: previous run ended clean"),
            Previous::Unclean { last_heartbeat } => tracing::warn!(
                last_heartbeat = %local(*last_heartbeat),
                reason = "no clean exit after the last heartbeat; killed, crashed or job closed",
                "boot: previous run ended unclean"
            ),
        }
        self.runs.mark(HEARTBEAT, now_s());
        verdict
    }

    pub fn clean_exit(&self) {
        self.runs.mark(CLEAN_EXIT, now_s());
        tracing::info!("process: clean exit marked");
    }

    /// Heartbeat task: marks [`HEARTBEAT`] every [`BEAT`], logs RSS every [`ALIVE_EVERY`] beats.
    pub fn spawn_heartbeat(self: &Arc<Self>) -> tokio::task::JoinHandle<()> {
        let me = self.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(BEAT);
            tick.tick().await;
            let mut n = 0u64;
            loop {
                n += 1;
                tick.tick().await;
                me.runs.mark(HEARTBEAT, now_s());
                if n.is_multiple_of(ALIVE_EVERY) {
                    tracing::info!(
                        rss_mb = format!("{:.0}", common::process::rss_mb()),
                        "process: alive"
                    );
                }
            }
        })
    }
}

fn local(at: i64) -> String {
    chrono::DateTime::from_timestamp(at, 0).map_or(at.to_string(), |t| {
        t.with_timezone(&chrono::Local)
            .format("%Y-%m-%d %H:%M:%S")
            .to_string()
    })
}

/// Logs console ctrl events (close, logoff, shutdown) before the default handler ends the
/// process. Returns FALSE so the default behavior is unchanged.
pub fn log_console_ctrl() {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Console::SetConsoleCtrlHandler;
        unsafe extern "system" fn handler(event: u32) -> windows_sys::core::BOOL {
            let name = match event {
                0 => "CTRL_C",
                1 => "CTRL_BREAK",
                2 => "CTRL_CLOSE",
                5 => "CTRL_LOGOFF",
                6 => "CTRL_SHUTDOWN",
                _ => "other",
            };
            tracing::warn!(
                event,
                name,
                "process: console ctrl event; default handler ends the process"
            );
            0
        }
        // SAFETY: registers a static handler fn; it only logs.
        if unsafe { SetConsoleCtrlHandler(Some(handler), 1) } == 0 {
            tracing::warn!("process: console ctrl handler not set");
        }
    }
}
