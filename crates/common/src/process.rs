//! Processes: the one place in the workspace that spawns a child.
//!
//! Submodules:
//! - [`program`] resolves a [`Program`] to an executable path + prefix args;
//! - [`spawn`] builds the `std`/`tokio` `Command` with the right console flags;
//! - [`snapshot`] takes a process census and the pure tree/survivor set logic;
//! - [`kill`] the kill-then-verify process-tree kill;
//! - [`job`] a kill-on-close Win32 Job Object;
//! - [`pty`] a ConPTY shell for `!terminal` (spike S7);
//! - [`registry`] the live child-pid / job-id registry;
//! - [`lock`] the single-instance lock + takeover;
//! - [`capture`] bounded captured runs and the one `git` runner;
//! - [`console`] hidden-console setup + the console-window minimizer watchdog.

pub mod capture;
pub mod console;
pub mod job;
pub mod kill;
pub mod lock;
pub mod metrics;
pub mod program;
pub mod pty;
pub mod registry;
pub mod snapshot;
pub mod spawn;

pub use capture::{Captured, GitOpts, git, git_text, run_captured, snapshot_tree};
pub use console::{
    ConsoleAction, GateState, console_action, console_state, ensure_hidden_console,
    start_console_minimizer,
};
pub use job::{JobObject, join_bot_job, release_bot_job};
pub use kill::{KillConfig, kill_process_tree, kill_process_tree_cfg};
pub use lock::InstanceLock;
pub use metrics::{cpu_time_s, rss_mb};
pub use program::{Builtin, Program, ProgramInputs};
pub use registry::ChildRegistry;
pub use snapshot::{ProcEntry, process_snapshot, surviving_pids, tree_pids};
pub use spawn::{ConsoleMode, SpawnSpec, plain_command, std_command, tokio_command};

/// Everything that can go wrong resolving or spawning a program.
#[derive(Debug, thiserror::Error)]
pub enum ProcessError {
    /// A `Program` could not be found on PATH / PATHEXT.
    #[error("program not found on PATH: {0}")]
    NotFound(String),
    /// A fixed location (System32, a Git install, the current exe) was missing.
    #[error("could not locate {what}: {detail}")]
    Resolve {
        /// What we were looking for (e.g. `"git bash"`).
        what: &'static str,
        /// Why it failed.
        detail: String,
    },
    /// The OS refused the spawn.
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

/// A UTF-16, NUL-terminated copy of `s` for the `*W` Win32 APIs.
#[cfg(windows)]
pub(crate) fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// A Rust `String` from a NUL-terminated (or full) UTF-16 buffer.
#[cfg(windows)]
pub(crate) fn wide_to_string(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

/// Lowercased final path component of `path` (handles both separators).
#[cfg(windows)]
pub(crate) fn basename_lower(path: &str) -> String {
    path.rsplit(['\\', '/'])
        .next()
        .unwrap_or(path)
        .to_ascii_lowercase()
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn wide_is_utf16_with_one_trailing_nul() {
        assert_eq!(wide("ab"), vec![0x61, 0x62, 0]);
        assert_eq!(wide(""), vec![0]);
        // A non-BMP char is a surrogate pair, not one unit.
        assert_eq!(wide("\u{1F600}"), vec![0xD83D, 0xDE00, 0]);
    }

    #[test]
    fn wide_to_string_stops_at_the_first_nul() {
        let buf = [0x68, 0x69, 0, 0x78, 0x79];
        assert_eq!(wide_to_string(&buf), "hi");
    }

    #[test]
    fn wide_to_string_takes_a_full_buffer_without_nul() {
        assert_eq!(wide_to_string(&[0x68, 0x69]), "hi");
        assert_eq!(wide_to_string(&[]), "");
        assert_eq!(wide_to_string(&wide("round trip")), "round trip");
    }

    #[test]
    fn basename_lower_takes_the_last_component_of_either_separator() {
        assert_eq!(basename_lower(r"C:\Windows\System32\CMD.EXE"), "cmd.exe");
        assert_eq!(
            basename_lower("C:/Program Files/Git/Bin/Bash.exe"),
            "bash.exe"
        );
        assert_eq!(basename_lower(r"C:\mixed/Sep\Tool.Exe"), "tool.exe");
    }

    #[test]
    fn basename_lower_of_a_bare_name_or_empty_string() {
        assert_eq!(basename_lower("Ping.EXE"), "ping.exe");
        assert_eq!(basename_lower(""), "");
        assert_eq!(basename_lower(r"C:\dir\"), "");
    }
}
