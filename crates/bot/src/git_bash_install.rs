//! Headless Git for Windows install at bot boot (design `docs/designs/orchestrator-open-shell.md`
//! D5, W3): on Windows, with `[anvil] auto_install_git_bash` on and no Git Bash resolved, install
//! Git for Windows with winget once in the background, then re-resolve and log the outcome.
//! One attempt per bot process, never inside a turn: a turn keeps the next shell in the order.
//! Rules: docs/harness.md#shell.

use std::ffi::OsString;
use std::process::Stdio;
use std::time::Instant;

use common::process::{ConsoleMode, Program, ProgramInputs, SpawnSpec, std_command};

/// Env of an owner-chosen bash (`harness::tools::shell::GIT_BASH_PATH_ENV`; the harness crate is not
/// a bot dependency). Set = the owner picked a bash, so never install one.
const GIT_BASH_PATH_ENV: &str = "SAENGHARNESS_GIT_BASH_PATH";

/// Whether this boot should install Git for Windows: every cause must hold.
pub fn should_install(
    windows: bool,
    enabled: bool,
    git_bash_found: bool,
    git_bash_path_set: bool,
) -> bool {
    windows && enabled && !git_bash_found && !git_bash_path_set
}

/// The winget arguments: a headless Git for Windows install that answers no prompt.
pub fn winget_args() -> Vec<&'static str> {
    vec![
        "install",
        "-e",
        "--id",
        "Git.Git",
        "--silent",
        "--accept-package-agreements",
        "--accept-source-agreements",
        "--disable-interactivity",
    ]
}

/// Boot: install Git for Windows when Git Bash is missing. Blocking (winget takes minutes), never
/// panics; call once per process from a blocking task.
pub fn ensure_git_bash(enabled: bool) {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| install_if_missing(enabled));
}

fn install_if_missing(enabled: bool) {
    let inputs = ProgramInputs::default();
    let path_set = std::env::var(GIT_BASH_PATH_ENV).is_ok_and(|v| !v.trim().is_empty());
    // silent-ok: a missing Git Bash is the case this function installs for; the cause is logged below
    let found = Program::GitBash.resolve(&inputs).is_ok();
    if !should_install(cfg!(windows), enabled, found, path_set) {
        tracing::info!(
            op = "git_bash.install",
            outcome = "skip",
            windows = cfg!(windows),
            enabled,
            found,
            path_set,
            "git-bash: no install"
        );
        return;
    }
    // `Program` has no winget variant; `McpServer` is the same "a path, else PATH + PATHEXT" lookup.
    // ponytail: reused variant, add `Program::Winget` when common/process grows one.
    let winget = Program::McpServer("winget".to_owned());
    if let Err(cause) = winget.resolve(&inputs) {
        tracing::error!(
            op = "git_bash.install",
            error = "winget not found",
            cause = %cause,
            next = "fallback shell",
            "git-bash: install skipped"
        );
        return;
    }
    tracing::info!(
        op = "git_bash.install",
        outcome = "installing",
        args = ?winget_args(),
        "git-bash: missing, installing Git for Windows"
    );
    let started = Instant::now();
    let spec = SpawnSpec {
        program: &winget,
        inputs: &inputs,
        args: winget_args().into_iter().map(OsString::from).collect(),
        cwd: None,
        console: ConsoleMode::NoWindow,
        show_tool_consoles: false,
    };
    let status = std_command(&spec)
        .map_err(|e| e.to_string())
        .and_then(|mut cmd| {
            cmd.stdout(Stdio::null()).stderr(Stdio::null());
            cmd.status().map_err(|e| e.to_string())
        });
    let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    // Re-resolve over the install dirs (`%ProgramFiles%\Git`, near `git.exe`): no PATH refresh, so a
    // git winget only put on PATH shows up in the next bot process.
    let found = match Program::GitBash.resolve(&inputs) {
        Ok(resolved) => resolved.exe.display().to_string(),
        // silent-ok: "none" is the outcome field; the install failure itself is logged next
        Err(_) => "none".to_owned(),
    };
    match status {
        Ok(status) if status.success() => tracing::info!(
            op = "git_bash.install",
            exit = status.code().unwrap_or(-1),
            found = %found,
            elapsed_ms,
            "git-bash: installed"
        ),
        Ok(status) => tracing::error!(
            op = "git_bash.install",
            exit = status.code().unwrap_or(-1),
            found = %found,
            elapsed_ms,
            next = "fallback shell",
            "git-bash: winget install failed"
        ),
        Err(error) => tracing::error!(
            op = "git_bash.install",
            error = %error,
            found = %found,
            elapsed_ms,
            next = "fallback shell",
            "git-bash: winget spawn failed"
        ),
    }
}
