//! Build the `std` / `tokio` `Command` for a [`Program`], with the right
//! console creation flags. The one sanctioned way to spawn a child.
//!
//! Two console kinds, chosen by the caller per call:
//! - [`ConsoleMode::NoWindow`]: a hidden standalone window for short-lived
//!   helpers (git, schtasks). Win32 `CREATE_NO_WINDOW`; `0` under
//!   `show_tool_consoles`.
//! - [`ConsoleMode::Inherit`]: creation flags `0`, so the whole child tree
//!   inherits the bot's one hidden console (backend CLI jobs, the harness
//!   subprocess, repo test commands, bash). `CREATE_NEW_CONSOLE` under
//!   `show_tool_consoles`. `CREATE_NO_WINDOW` would
//!   cover only the direct child; a grandchild `bash` backgrounds with `&`
//!   gets a fresh *visible* console.
//!
//! `stdin` is null by default; the tokio command is the std one converted
//! (`From`, so args, raw args and flags match) plus `kill_on_drop(true)`.

use std::ffi::{OsStr, OsString};
use std::path::PathBuf;
use std::process::Stdio;

use crate::process::ProcessError;
use crate::process::program::{Program, ProgramInputs};

/// Which console a spawn gets. See the module docs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConsoleMode {
    /// Hidden standalone window (`CREATE_NO_WINDOW`). Short-lived helpers.
    NoWindow,
    /// Inherit the bot's one hidden console (flags `0`). Agent runs.
    Inherit,
}

/// Everything needed to spawn one child.
pub struct SpawnSpec<'a> {
    /// What to launch.
    pub program: &'a Program,
    /// Caller-supplied program locations.
    pub inputs: &'a ProgramInputs,
    /// Args after the program's own prefix args.
    pub args: Vec<OsString>,
    /// Working directory, or inherit when `None`.
    pub cwd: Option<PathBuf>,
    /// Console kind for this spawn.
    pub console: ConsoleMode,
    /// `SHOW_TOOL_CONSOLES` debug mode (caller-supplied; never read from env).
    pub show_tool_consoles: bool,
}

/// Win32 creation flags for a spawn (Windows only; nothing to set elsewhere).
#[cfg(windows)]
fn creation_flags(console: ConsoleMode, show: bool) -> u32 {
    use windows_sys::Win32::System::Threading::{CREATE_NEW_CONSOLE, CREATE_NO_WINDOW};
    match (console, show) {
        (ConsoleMode::NoWindow, false) => CREATE_NO_WINDOW,
        (ConsoleMode::NoWindow, true) => 0,
        (ConsoleMode::Inherit, false) => 0,
        (ConsoleMode::Inherit, true) => CREATE_NEW_CONSOLE,
    }
}

/// A `std::process::Command` for `spec`, ready to `spawn()`.
pub fn std_command(spec: &SpawnSpec) -> Result<std::process::Command, ProcessError> {
    let resolved = spec.program.resolve(spec.inputs).inspect_err(|e| {
        tracing::warn!(program = ?spec.program, error = %e, "process: spawn skipped");
    })?;
    tracing::debug!(program = ?spec.program, exe = %resolved.exe.display(), "process: spawn");
    let mut cmd = std::process::Command::new(resolved.exe);
    cmd.args(resolved.prefix);
    if let Some(raw) = &resolved.raw {
        push_raw(&mut cmd, raw);
    }
    cmd.args(&spec.args).stdin(Stdio::null());
    if let Some(dir) = &spec.cwd {
        cmd.current_dir(dir);
    }
    apply_flags(&mut cmd, spec);
    // The Claude account is the caller's pick (`env_for`, empty for the default dir); an inherited
    // dir (a bot started from a Claude session) would run the default account on the host's dir.
    if matches!(spec.program, Program::Claude) {
        cmd.env_remove("CLAUDE_CONFIG_DIR");
    }
    Ok(cmd)
}

/// [`std_command`] for `program` with default [`ProgramInputs`] (PATH search), no cwd, no args
/// and `show_tool_consoles` off: the short helper spawns (git, bsk, Chrome) chain their own
/// `.args()` / `.current_dir()` / `.env()` on it.
pub fn plain_command(
    program: &Program,
    console: ConsoleMode,
) -> Result<std::process::Command, ProcessError> {
    std_command(&SpawnSpec {
        program,
        inputs: &ProgramInputs::default(),
        args: Vec::new(),
        cwd: None,
        console,
        show_tool_consoles: false,
    })
}

/// A `tokio::process::Command` for `spec`: [`std_command`] converted, plus
/// `kill_on_drop(true)`.
pub fn tokio_command(spec: &SpawnSpec) -> Result<tokio::process::Command, ProcessError> {
    let mut cmd = tokio::process::Command::from(std_command(spec)?);
    cmd.kill_on_drop(true);
    Ok(cmd)
}

/// Append `raw` to the command line unquoted (Windows `raw_arg`).
#[cfg(windows)]
fn push_raw(cmd: &mut std::process::Command, raw: &OsStr) {
    use std::os::windows::process::CommandExt;
    cmd.raw_arg(raw);
}

/// Off Windows there is no raw command line: one plain arg (never reached;
/// [`Program::resolve`] sets `raw` only on Windows).
#[cfg(not(windows))]
fn push_raw(cmd: &mut std::process::Command, raw: &OsStr) {
    cmd.arg(raw);
}

#[cfg(windows)]
fn apply_flags(cmd: &mut std::process::Command, spec: &SpawnSpec) {
    use std::os::windows::process::CommandExt;
    cmd.creation_flags(creation_flags(spec.console, spec.show_tool_consoles));
}

#[cfg(not(windows))]
fn apply_flags(cmd: &mut std::process::Command, spec: &SpawnSpec) {
    let _ = (cmd, spec); // silent-ok: non-Windows no-op; the parameters are unused
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn helper_hides_window_unless_show() {
        use windows_sys::Win32::System::Threading::{CREATE_NEW_CONSOLE, CREATE_NO_WINDOW};
        assert_eq!(
            creation_flags(ConsoleMode::NoWindow, false),
            CREATE_NO_WINDOW
        );
        assert_eq!(creation_flags(ConsoleMode::NoWindow, true), 0);
        // Agent runs inherit the hidden console (flags 0), or a new console in
        // debug mode.
        assert_eq!(creation_flags(ConsoleMode::Inherit, false), 0);
        assert_eq!(
            creation_flags(ConsoleMode::Inherit, true),
            CREATE_NEW_CONSOLE
        );
    }

    #[test]
    fn repo_test_command_passes_quotes_through_cmd() {
        use crate::process::program::{Program, ProgramInputs};
        // `cmd /S` strips exactly the outer quotes, so an embedded-quote
        // command must reach cmd verbatim. Default std arg quoting mangles it.
        let prog = Program::RepoTestCommand(r#"echo "a b""#.to_string());
        let inputs = ProgramInputs::default();
        let spec = SpawnSpec {
            program: &prog,
            inputs: &inputs,
            args: Vec::new(),
            cwd: None,
            console: ConsoleMode::NoWindow,
            show_tool_consoles: false,
        };
        let out = std_command(&spec).unwrap().output().unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert_eq!(stdout.trim_end(), r#""a b""#);
    }

    #[test]
    fn plain_command_hides_the_window_and_runs_the_found_program() {
        use std::os::windows::process::CommandExt as _;
        let cmd_exe = std::path::PathBuf::from(std::env::var_os("ComSpec").unwrap());
        let mut cmd = plain_command(&Program::Bsk(cmd_exe.clone()), ConsoleMode::NoWindow).unwrap();
        assert_eq!(cmd.get_program(), cmd_exe.as_os_str());
        let out = cmd.raw_arg("/D /C echo plain-ok").output().unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "plain-ok");
        let missing = std::env::temp_dir().join("no-such-bsk-xyz.exe");
        assert!(plain_command(&Program::Chrome(missing), ConsoleMode::NoWindow).is_err());
    }

    #[test]
    fn claude_never_inherits_the_account_dir() {
        use crate::process::program::{Program, ProgramInputs};
        let exe = std::env::current_exe().unwrap();
        let inputs = ProgramInputs {
            claude_command: Some(exe.to_string_lossy().into_owned()),
            ..ProgramInputs::default()
        };
        let spec = |program| SpawnSpec {
            program,
            inputs: &inputs,
            args: Vec::new(),
            cwd: None,
            console: ConsoleMode::NoWindow,
            show_tool_consoles: false,
        };
        let removed = |cmd: std::process::Command| {
            cmd.get_envs()
                .any(|(k, v)| k == "CLAUDE_CONFIG_DIR" && v.is_none())
        };
        assert!(removed(std_command(&spec(&Program::Claude)).unwrap()));
        assert!(!removed(std_command(&spec(&Program::Git)).unwrap()));
    }
}
