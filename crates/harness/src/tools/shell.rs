//! Which shell `run_terminal_command` (and background tasks) run in, picked once per process:
//! Git Bash (`common::process::Program::GitBash`, override env [`GIT_BASH_PATH_ENV`]), else the
//! first `bash` then `sh` on PATH (`common::process::program::path_shell`), else on Windows PowerShell
//! (`Program::TerminalShell`: pwsh, else powershell) like Claude Code's PowerShell tool when no
//! bash exists. No env forces a shell kind.
//! Rules: docs/harness.md#shell.

use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::OnceLock;

use base64::Engine as _;
use common::process::{Program, ProgramInputs};

/// Env: path of the bash to use (`bash.exe` / `sh.exe`); a bad path is an error, not a fallback.
pub const GIT_BASH_PATH_ENV: &str = "SAENGHARNESS_GIT_BASH_PATH";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    Bash,
    PowerShell,
}

/// Which lookup found the shell (the `source` field of the `shell: picked` log line).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    GitBash,
    Path,
    PowerShell,
}

impl Source {
    pub fn as_str(self) -> &'static str {
        match self {
            Source::GitBash => "git_bash",
            Source::Path => "path",
            Source::PowerShell => "powershell",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shell {
    pub kind: Kind,
    pub exe: PathBuf,
    pub source: Source,
}

fn pick(kind: Kind, source: Source, exe: PathBuf) -> Shell {
    Shell { kind, source, exe }
}

/// The pick over injected lookups: Git Bash, then the first `bash`/`sh` on PATH, then (Windows
/// only) PowerShell. `windows` gates that last fallback.
pub fn detect(
    var: impl Fn(&str) -> Option<String>,
    windows: bool,
    bash: impl Fn(Option<&str>) -> Result<PathBuf, String>,
    path_shell: impl Fn() -> Option<PathBuf>,
    powershell: impl Fn() -> Result<PathBuf, String>,
) -> Result<Shell, String> {
    let bash_path = var(GIT_BASH_PATH_ENV).filter(|s| !s.trim().is_empty());
    let bash_err = match bash(bash_path.as_deref()) {
        Ok(exe) => return Ok(pick(Kind::Bash, Source::GitBash, exe)),
        // A configured bash that is broken is the owner's error: say so, do not switch shells.
        Err(e) if bash_path.is_some() => return Err(e),
        Err(e) => e,
    };
    if let Some(exe) = path_shell() {
        return Ok(pick(Kind::Bash, Source::Path, exe));
    }
    let causes = format!("{bash_err}; no bash or sh on PATH");
    let hint = format!("Install Git for Windows or set {GIT_BASH_PATH_ENV}");
    if !windows {
        return Err(format!("no shell: {causes}. {hint}"));
    }
    powershell()
        .map(|exe| pick(Kind::PowerShell, Source::PowerShell, exe))
        .map_err(|ps_err| format!("no shell: {causes}; {ps_err}. {hint}"))
}

/// The process's shell (picked on first use).
pub fn current() -> &'static Result<Shell, String> {
    static SHELL: OnceLock<Result<Shell, String>> = OnceLock::new();
    SHELL.get_or_init(|| {
        let picked = detect(
            |k| std::env::var(k).ok(),
            cfg!(windows),
            |path| {
                let inputs = ProgramInputs {
                    git_bash_path: path.map(str::to_string),
                    ..ProgramInputs::default()
                };
                Program::GitBash
                    .resolve(&inputs)
                    .map(|r| r.exe)
                    .map_err(|e| e.to_string())
            },
            common::process::program::path_shell,
            || {
                Program::TerminalShell
                    .resolve(&ProgramInputs::default())
                    .map(|r| r.exe)
                    .map_err(|e| e.to_string())
            },
        );
        super::log(
            crate::log::Level::Info,
            "shell: picked",
            match &picked {
                Ok(s) => serde_json::json!({"kind": format!("{:?}", s.kind), "exe": s.exe.display().to_string(), "source": s.source.as_str()}),
                Err(e) => serde_json::json!({"error": e}),
            },
        );
        picked
    })
}

/// Bash unless the process picked PowerShell (descriptions and the prompt follow it).
pub fn is_powershell() -> bool {
    matches!(
        current(),
        Ok(Shell {
            kind: Kind::PowerShell,
            ..
        })
    )
}

/// PowerShell script around `command`: UTF-8 output, and the exit code a native command or a
/// failed cmdlet left (`-Command` alone reports 0/1).
pub fn powershell_script(command: &str) -> String {
    format!(
        "[Console]::OutputEncoding = [System.Text.Encoding]::UTF8\n$OutputEncoding = [System.Text.Encoding]::UTF8\n$global:LASTEXITCODE = 0\n{command}\nif (-not $?) {{ if ($LASTEXITCODE) {{ exit $LASTEXITCODE }} else {{ exit 1 }} }}\nexit $LASTEXITCODE"
    )
}

/// Args after the shell exe. PowerShell gets `-EncodedCommand` (UTF-16LE base64): no Windows
/// argv quoting can mangle the script.
pub fn args(kind: &Kind, command: &str) -> Vec<OsString> {
    match kind {
        Kind::Bash => vec!["-c".into(), command.into()],
        Kind::PowerShell => {
            let utf16: Vec<u8> = powershell_script(command)
                .encode_utf16()
                .flat_map(u16::to_le_bytes)
                .collect();
            vec![
                "-NoLogo".into(),
                "-NoProfile".into(),
                "-NonInteractive".into(),
                "-ExecutionPolicy".into(),
                "Bypass".into(),
                "-EncodedCommand".into(),
                base64::engine::general_purpose::STANDARD
                    .encode(utf16)
                    .into(),
            ]
        }
    }
}
