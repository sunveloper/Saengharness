//! What to spawn, and where it lives on disk.
//!
//! The module never reads config or env for program *paths* — the caller fills
//! a [`ProgramInputs`] (from the config layer). PATH / PATHEXT / System32 /
//! `%ProgramFiles%` lookups are OS facts, so those it does read.

use std::ffi::{OsStr, OsString};
use std::path::PathBuf;

use crate::process::ProcessError;

/// A Windows built-in that must resolve to a fixed system location, never a
/// PATH lookup (PATH hijacking defence).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Builtin {
    /// `schtasks.exe` (System32).
    Schtasks,
    /// `explorer.exe` (`%WINDIR%`; it does not live in System32).
    Explorer,
    /// Windows PowerShell 5.1 (`System32\WindowsPowerShell\v1.0\powershell.exe`): WinRT OCR.
    PowerShell,
}

/// Something the bot spawns. The only spawn vocabulary in the workspace.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Program {
    /// The Claude CLI (`claude`).
    Claude,
    /// The agy CLI (`agy`).
    Agy,
    /// The Grok Build CLI (`grok`).
    Grok,
    /// The OpenAI Codex CLI (`codex`, run as `codex app-server`).
    Codex,
    /// `git`.
    Git,
    /// Git-for-Windows' bundled `bash.exe`.
    GitBash,
    /// This executable again (`current_exe`).
    SelfExe,
    /// A repo's own test command, run through a shell. The ONLY shell-string
    /// path: `cmd.exe /D /S /C "<string>"` on Windows (the string verbatim,
    /// unescaped: `/S` strips exactly the outer quotes), `sh -c <string>`
    /// else. Pass no extra args: they would land inside the shell string.
    RepoTestCommand(String),
    /// The interactive terminal shell for `!terminal` cards: `pwsh.exe` on PATH,
    /// else `powershell.exe` on PATH, else the System32 Windows PowerShell
    /// (spike S7).
    TerminalShell,
    /// A fixed-location Windows built-in.
    WinBuiltin(Builtin),
    /// An owner-configured stdio MCP server program (`[craft]` / `[rea] command`'s first word): a path, else
    /// a PATH + PATHEXT search. Its args come from the caller.
    McpServer(String),
    /// The BrowserSkill CLI at the path the caller found (`browser_status::find_bsk`).
    Bsk(PathBuf),
    /// Chrome at the path the caller found (`[browser] chrome_path` or the install dirs).
    Chrome(PathBuf),
    /// The Moli headless browser at the path the caller found (`browser_status::find_moli`).
    Moli(PathBuf),
    /// The Lightpanda launcher (`[browser] lightpanda_command`'s first word, e.g. `wsl.exe`): a
    /// path, else a PATH + PATHEXT search. Its args come from the caller.
    Lightpanda(String),
}

/// Caller-supplied program locations (from the config layer). `None` means
/// "search PATH". Never populated from env inside this module.
#[derive(Clone, Debug, Default)]
pub struct ProgramInputs {
    /// Configured `claude` path, else PATH search (`CLAUDE_COMMAND`).
    pub claude_command: Option<String>,
    /// Configured `agy` path, else PATH search (`AGY_COMMAND`).
    pub agy_command: Option<String>,
    /// Configured `grok` path, else PATH search (`GROK_COMMAND`).
    pub grok_command: Option<String>,
    /// Configured `codex` path, else PATH search (`CODEX_COMMAND`).
    pub codex_command: Option<String>,
    /// Configured `git` path, else PATH search.
    pub git_command: Option<String>,
    /// Configured Git Bash (`bash.exe` / `sh.exe` / `bash` / `sh`): wins over every search; a
    /// missing file or another name is an error (Claude Code `CLAUDE_CODE_GIT_BASH_PATH`).
    pub git_bash_path: Option<String>,
    /// This executable's path for [`Program::SelfExe`]; `None` = `current_exe` (the harness turn
    /// passes `Deps::exe`, which a smoke points at the built `saengharness`).
    pub self_exe: Option<String>,
}

/// A resolved program: the executable plus any args that must precede the
/// caller's own args (shell wrapper flags, the repo test string).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Resolved {
    /// Executable to launch.
    pub exe: PathBuf,
    /// Args inserted before the caller's args.
    pub prefix: Vec<OsString>,
    /// Text appended to the Windows command line verbatim (`raw_arg`, no
    /// quoting) after `prefix`: the `cmd /S /C` payload. Always `None` off
    /// Windows.
    pub raw: Option<OsString>,
}

impl Program {
    /// Resolve to an executable path + prefix args, or a [`ProcessError`].
    pub fn resolve(&self, inputs: &ProgramInputs) -> Result<Resolved, ProcessError> {
        match self {
            Program::Claude => bare(resolve_cmd(inputs.claude_command.as_deref(), "claude")?),
            Program::Agy => bare(resolve_cmd(inputs.agy_command.as_deref(), "agy")?),
            Program::Grok => bare(resolve_cmd(inputs.grok_command.as_deref(), "grok")?),
            Program::Codex => bare(resolve_cmd(inputs.codex_command.as_deref(), "codex")?),
            Program::Git => bare(resolve_cmd(inputs.git_command.as_deref(), "git")?),
            Program::GitBash => bare(git_bash(inputs)?),
            Program::SelfExe => match &inputs.self_exe {
                Some(exe) => bare(exe.into()),
                None => bare(std::env::current_exe().map_err(|e| ProcessError::Resolve {
                    what: "current exe",
                    detail: e.to_string(),
                })?),
            },
            Program::RepoTestCommand(s) => Ok(shell_command(s)),
            Program::TerminalShell => bare(terminal_shell()?),
            Program::WinBuiltin(b) => bare(builtin(*b)?),
            Program::McpServer(s) | Program::Lightpanda(s) => bare(resolve_cmd(Some(s), s)?),
            Program::Bsk(p) | Program::Chrome(p) | Program::Moli(p) => match p.is_file() {
                true => bare(p.clone()),
                false => Err(ProcessError::NotFound(p.display().to_string())),
            },
        }
    }
}

fn bare(exe: PathBuf) -> Result<Resolved, ProcessError> {
    Ok(Resolved {
        exe,
        prefix: Vec::new(),
        raw: None,
    })
}

/// Configured path when it exists, else a PATH + PATHEXT search for `name`.
fn resolve_cmd(configured: Option<&str>, name: &str) -> Result<PathBuf, ProcessError> {
    if let Some(p) = configured {
        let path = PathBuf::from(p);
        if path.is_file() {
            return Ok(path);
        }
        // A bare name in config falls through to PATH search; a dead absolute
        // path is an error.
        if path.components().count() > 1 {
            return Err(ProcessError::NotFound(p.to_string()));
        }
    }
    which(configured.unwrap_or(name)).ok_or_else(|| ProcessError::NotFound(name.to_string()))
}

/// Configured `git_bash_path`, else `<git dir>\..\bin\bash.exe`, else `\Git\bin\bash.exe` under
/// `%ProgramFiles%` then `%ProgramFiles(x86)%`.
fn git_bash(inputs: &ProgramInputs) -> Result<PathBuf, ProcessError> {
    // silent-ok: NotFound is the normal case; the next fallback is tried and the final error is returned
    let git = resolve_cmd(inputs.git_command.as_deref(), "git").ok();
    let program_dirs: Vec<PathBuf> = ["ProgramFiles", "ProgramFiles(x86)"]
        .iter()
        .filter_map(std::env::var_os)
        .map(PathBuf::from)
        .collect();
    git_bash_in(inputs.git_bash_path.as_deref(), git, &program_dirs)
}

/// [`git_bash`] over injected facts (testable without a Git install).
pub fn git_bash_in(
    configured: Option<&str>,
    git: Option<PathBuf>,
    program_dirs: &[PathBuf],
) -> Result<PathBuf, ProcessError> {
    if let Some(raw) = configured.map(str::trim).filter(|s| !s.is_empty()) {
        let path = PathBuf::from(raw);
        let name = path
            .file_name()
            .and_then(OsStr::to_str)
            .map(str::to_ascii_lowercase)
            .unwrap_or_default(); // silent-ok: no file name fails the name check below
        if !matches!(name.as_str(), "bash.exe" | "sh.exe" | "bash" | "sh") || !path.is_file() {
            return Err(ProcessError::Resolve {
                what: "git bash",
                detail: format!("configured git bash {raw} is not an existing bash.exe/sh.exe"),
            });
        }
        return Ok(path);
    }
    // .../Git/cmd/git.exe or .../Git/bin/git.exe -> .../Git/bin/bash.exe
    let near_git = git
        .as_deref()
        .and_then(|g| g.parent())
        .and_then(|p| p.parent())
        .map(|root| root.join("bin").join("bash.exe"));
    let installs = program_dirs
        .iter()
        .map(|pf| pf.join("Git").join("bin").join("bash.exe"));
    near_git
        .into_iter()
        .chain(installs)
        .find(|c| c.is_file())
        .ok_or_else(|| ProcessError::Resolve {
            what: "git bash",
            detail: "no bash.exe near git.exe or in %ProgramFiles%\\Git / %ProgramFiles(x86)%\\Git"
                .into(),
        })
}

/// First `bash` then `sh` on PATH, or `None`. On Windows `%SystemRoot%\System32\bash.exe` is
/// skipped: it is the WSL launcher, not a bash a POSIX command line runs in.
pub fn path_shell() -> Option<PathBuf> {
    let path = std::env::var_os("PATH");
    let pathext = std::env::var_os("PATHEXT");
    #[cfg(windows)]
    let skip = Some(windir().join("System32"));
    #[cfg(not(windows))]
    let skip: Option<PathBuf> = None;
    path_shell_in(
        path.as_deref(),
        pathext.as_ref().and_then(|p| p.to_str()),
        skip.as_deref(),
    )
}

/// [`path_shell`] over injected facts: `system32` is the directory whose `bash.exe` is skipped
/// (case-insensitive), `None` off Windows.
pub fn path_shell_in(
    path_var: Option<&OsStr>,
    pathext: Option<&str>,
    system32: Option<&std::path::Path>,
) -> Option<PathBuf> {
    let skip = system32.map(plain);
    let dirs: Vec<PathBuf> = std::env::split_paths(path_var?)
        .filter(|d| Some(plain(d)) != skip)
        .collect();
    // silent-ok: an unjoinable PATH means no PATH shell; the pick's error lists that cause
    let path = std::env::join_paths(dirs).ok()?;
    ["bash", "sh"]
        .into_iter()
        .find_map(|name| which_in(name, Some(path.as_os_str()), pathext))
}

/// A path as a lowercase string without trailing separators, for the System32 comparison.
fn plain(p: &std::path::Path) -> String {
    p.to_string_lossy()
        .trim_end_matches(['\\', '/'])
        .to_ascii_lowercase()
}

/// `cmd.exe /D /S /C "<string>"` (Windows) or `sh -c <string>` (else).
fn shell_command(s: &str) -> Resolved {
    #[cfg(windows)]
    {
        Resolved {
            exe: system32("cmd.exe"),
            prefix: ["/D", "/S", "/C"].iter().map(OsString::from).collect(),
            // Default argv quoting would escape the string's own quotes
            // (`\"`), which cmd does not unescape.
            raw: Some(format!("\"{s}\"").into()),
        }
    }
    #[cfg(not(windows))]
    {
        Resolved {
            exe: PathBuf::from("/bin/sh"),
            prefix: ["-c", s].iter().map(OsString::from).collect(),
            raw: None,
        }
    }
}

fn terminal_shell() -> Result<PathBuf, ProcessError> {
    #[cfg(windows)]
    {
        Ok(which("pwsh.exe")
            .or_else(|| which("powershell.exe"))
            .unwrap_or_else(|| {
                system32("WindowsPowerShell")
                    .join("v1.0")
                    .join("powershell.exe")
            }))
    }
    #[cfg(not(windows))]
    {
        Ok(PathBuf::from("/bin/sh"))
    }
}

fn builtin(b: Builtin) -> Result<PathBuf, ProcessError> {
    #[cfg(windows)]
    {
        Ok(match b {
            Builtin::Schtasks => system32("schtasks.exe"),
            // explorer.exe lives in %WINDIR%, not System32 (deviation from the
            // "always System32" rule — System32\explorer.exe does not exist).
            Builtin::Explorer => windir().join("explorer.exe"),
            Builtin::PowerShell => system32("WindowsPowerShell")
                .join("v1.0")
                .join("powershell.exe"),
        })
    }
    #[cfg(not(windows))]
    {
        let _ = b; // silent-ok: non-Windows no-op; the parameter is unused
        Err(ProcessError::Resolve {
            what: "windows builtin",
            detail: "not available off Windows".into(),
        })
    }
}

/// `%WINDIR%\System32\<name>` (falls back to `C:\Windows`).
#[cfg(windows)]
fn system32(name: &str) -> PathBuf {
    windir().join("System32").join(name)
}

#[cfg(windows)]
fn windir() -> PathBuf {
    std::env::var_os("SystemRoot")
        .or_else(|| std::env::var_os("windir"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"))
}

/// First existing match for `name` across the process PATH / PATHEXT.
fn which(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH");
    let pathext = std::env::var_os("PATHEXT");
    which_in(
        name,
        path.as_deref(),
        pathext.as_ref().and_then(|p| p.to_str()),
    )
}

/// First existing match for `name` across `path_var`, trying each PATHEXT
/// extension on Windows. An absolute/relative path with a separator is
/// returned as-is when it exists. `path_var` / `pathext` are passed in so the
/// lookup is testable without mutating the process environment.
fn which_in(name: &str, path_var: Option<&OsStr>, pathext: Option<&str>) -> Option<PathBuf> {
    let direct = PathBuf::from(name);
    if direct.components().count() > 1 || direct.is_absolute() {
        return direct.is_file().then_some(direct);
    }
    let exts = path_exts(name, pathext);
    for dir in std::env::split_paths(path_var?) {
        for ext in &exts {
            let candidate = dir.join(format!("{name}{ext}"));
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

/// The suffixes to try for `name`. On Windows a name without an extension
/// tries each PATHEXT entry first and the bare name last (`which` order: an extensionless npm sh shim `tool` must
/// not shadow `tool.cmd`). A name with an extension, or any name off Windows,
/// tries only itself (`[""]`).
fn path_exts(name: &str, pathext: Option<&str>) -> Vec<String> {
    #[cfg(windows)]
    {
        if std::path::Path::new(name).extension().is_none() {
            let mut exts: Vec<String> = pathext
                .unwrap_or("")
                .split(';')
                .filter(|e| !e.is_empty())
                .map(str::to_ascii_lowercase)
                .collect();
            exts.push(String::new());
            return exts;
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (name, pathext); // silent-ok: non-Windows no-op; the parameters are unused
    }
    vec![String::new()]
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn which_prefers_pathext_over_extensionless_shim() {
        // Temp dir with an extensionless `tool` (npm sh shim) beside `tool.cmd`.
        let dir = std::env::temp_dir().join(format!("saengharness_which_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("tool"), b"#!/bin/sh\n").unwrap();
        fs::write(dir.join("tool.cmd"), b"@echo off\n").unwrap();

        let path = std::env::join_paths([dir.as_os_str()]).unwrap();
        let pathext = ".COM;.EXE;.BAT;.CMD";

        // A bare name must resolve to the runnable .cmd, never the shim.
        assert_eq!(
            which_in("tool", Some(path.as_os_str()), Some(pathext)),
            Some(dir.join("tool.cmd")),
        );
        // A name that already ends in a PATHEXT extension is used as-is.
        assert_eq!(
            which_in("tool.cmd", Some(path.as_os_str()), Some(pathext)),
            Some(dir.join("tool.cmd")),
        );

        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn git_bash_honours_the_override_then_git_then_both_program_dirs() {
        let tmp = tempfile::tempdir().unwrap();
        let mk = |rel: &str| {
            let p = tmp.path().join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(&p, b"").unwrap();
            p
        };
        let x86_bash = mk("pf86/Git/bin/bash.exe");
        let dirs = [tmp.path().join("pf"), tmp.path().join("pf86")];
        // Only the x86 install exists: found there (the old lookup stopped at %ProgramFiles%).
        assert_eq!(git_bash_in(None, None, &dirs).unwrap(), x86_bash);
        // Git on PATH wins over the installs.
        let near = mk("portable/Git/bin/bash.exe");
        let git = Some(tmp.path().join("portable/Git/cmd/git.exe"));
        assert_eq!(git_bash_in(None, git.clone(), &dirs).unwrap(), near);
        // The override wins over everything; a wrong name or a missing file is an error.
        let custom = mk("msys/usr/bin/sh.exe");
        let s = custom.to_str().unwrap();
        assert_eq!(git_bash_in(Some(s), git.clone(), &dirs).unwrap(), custom);
        let wrong = mk("tools/zsh.exe");
        assert!(git_bash_in(Some(wrong.to_str().unwrap()), git.clone(), &dirs).is_err());
        let gone = tmp.path().join("nope/bash.exe");
        assert!(git_bash_in(Some(gone.to_str().unwrap()), git, &dirs).is_err());
        // Blank override = unset; nothing installed = error.
        assert_eq!(git_bash_in(Some("  "), None, &dirs).unwrap(), x86_bash);
        let err = git_bash_in(None, None, &[tmp.path().join("empty")]).unwrap_err();
        assert!(err.to_string().contains("ProgramFiles(x86)"), "{err}");
    }
    #[test]
    fn path_shell_skips_the_system32_wsl_launcher_and_prefers_bash_over_sh() {
        let tmp = tempfile::tempdir().unwrap();
        let sys = tmp.path().join("Windows/System32");
        let git = tmp.path().join("Git/bin");
        fs::create_dir_all(&sys).unwrap();
        stub(&sys, "bash.exe");
        stub(&git, "bash.exe");
        let ext = ".COM;.EXE;.BAT;.CMD";
        // System32's bash.exe is the WSL launcher: skipped, the next PATH dir's bash wins.
        let both = std::env::join_paths([&sys, &git]).unwrap();
        assert_eq!(
            path_shell_in(Some(&both), Some(ext), Some(&sys)),
            Some(git.join("bash.exe"))
        );
        // The skip compares case-insensitively.
        let upper = tmp.path().join("Windows/SYSTEM32");
        assert_eq!(
            path_shell_in(Some(&both), Some(ext), Some(&upper)),
            Some(git.join("bash.exe"))
        );
        // Only the WSL launcher = nothing found.
        let only_sys = std::env::join_paths([&sys]).unwrap();
        assert_eq!(path_shell_in(Some(&only_sys), Some(ext), Some(&sys)), None);
        // `bash` before `sh`; `sh` when no bash is on PATH.
        let other = tmp.path().join("usr/bin");
        let sh = stub(&other, "sh.exe");
        let with_both = std::env::join_paths([&other, &git]).unwrap();
        assert_eq!(
            path_shell_in(Some(&with_both), Some(ext), Some(&sys)),
            Some(git.join("bash.exe"))
        );
        let only_sh = std::env::join_paths([&other]).unwrap();
        assert_eq!(
            path_shell_in(Some(&only_sh), Some(ext), Some(&sys)),
            Some(sh)
        );
        // No PATH or no match = nothing.
        assert_eq!(path_shell_in(None, Some(ext), Some(&sys)), None);
    }

    fn stub(dir: &std::path::Path, rel: &str) -> PathBuf {
        let p = dir.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, b"").unwrap();
        p
    }

    fn inputs_with(f: impl FnOnce(&mut ProgramInputs)) -> ProgramInputs {
        let mut i = ProgramInputs::default();
        f(&mut i);
        i
    }

    #[test]
    fn configured_cli_paths_resolve_bare_with_no_prefix_or_raw() {
        let tmp = tempfile::tempdir().unwrap();
        let claude = stub(tmp.path(), "bin/claude.cmd");
        let agy = stub(tmp.path(), "bin/agy.cmd");
        let grok = stub(tmp.path(), "bin/grok.exe");
        let codex = stub(tmp.path(), "bin/codex.cmd");
        let git = stub(tmp.path(), "bin/git.exe");
        let inputs = inputs_with(|i| {
            i.claude_command = Some(claude.to_str().unwrap().into());
            i.agy_command = Some(agy.to_str().unwrap().into());
            i.grok_command = Some(grok.to_str().unwrap().into());
            i.codex_command = Some(codex.to_str().unwrap().into());
            i.git_command = Some(git.to_str().unwrap().into());
        });
        for (prog, want) in [
            (Program::Claude, &claude),
            (Program::Agy, &agy),
            (Program::Grok, &grok),
            (Program::Codex, &codex),
            (Program::Git, &git),
        ] {
            let r = prog.resolve(&inputs).unwrap();
            assert_eq!(&r.exe, want, "{prog:?}");
            assert!(r.prefix.is_empty(), "{prog:?}");
            assert_eq!(r.raw, None, "{prog:?}");
        }
    }

    #[test]
    fn a_dead_configured_absolute_path_is_not_found_and_names_the_configured_path() {
        let tmp = tempfile::tempdir().unwrap();
        let gone = tmp.path().join("nope").join("claude.cmd");
        let inputs = inputs_with(|i| i.claude_command = Some(gone.to_str().unwrap().into()));
        let err = Program::Claude.resolve(&inputs).unwrap_err();
        assert!(
            matches!(&err, ProcessError::NotFound(p) if p == gone.to_str().unwrap()),
            "{err:?}"
        );
    }

    #[test]
    fn a_configured_bare_name_falls_through_to_the_path_search() {
        // A name no PATH can hold: the search fails and the error names the configured name.
        let inputs = inputs_with(|i| i.agy_command = Some("saengharness-no-such-tool-xyz".into()));
        let err = Program::Agy.resolve(&inputs).unwrap_err();
        assert!(
            matches!(&err, ProcessError::NotFound(n) if n == "agy"),
            "{err:?}"
        );
    }

    #[test]
    fn mcp_server_resolves_a_path_and_reports_a_missing_one() {
        let tmp = tempfile::tempdir().unwrap();
        let srv = stub(tmp.path(), "mcp/server.exe");
        let r = Program::McpServer(srv.to_str().unwrap().into())
            .resolve(&ProgramInputs::default())
            .unwrap();
        assert_eq!(r.exe, srv);
        let missing = tmp.path().join("mcp").join("other.exe");
        let err = Program::McpServer(missing.to_str().unwrap().into())
            .resolve(&ProgramInputs::default())
            .unwrap_err();
        assert!(matches!(err, ProcessError::NotFound(_)), "{err:?}");
    }

    #[test]
    fn bsk_and_chrome_resolve_the_found_path_and_reject_a_missing_one() {
        let tmp = tempfile::tempdir().unwrap();
        let bsk = stub(tmp.path(), "bin/bsk.exe");
        let chrome = stub(tmp.path(), "Chrome/chrome.exe");
        let none = ProgramInputs::default();
        assert_eq!(Program::Bsk(bsk.clone()).resolve(&none).unwrap().exe, bsk);
        let moli = stub(tmp.path(), "Moli/bin/moli.exe");
        assert_eq!(
            Program::Moli(moli.clone()).resolve(&none).unwrap().exe,
            moli
        );
        let r = Program::Chrome(chrome.clone()).resolve(&none).unwrap();
        assert_eq!((r.exe, r.prefix.len(), r.raw), (chrome, 0, None));
        let gone = tmp.path().join("bin").join("gone.exe");
        let err = Program::Bsk(gone.clone()).resolve(&none).unwrap_err();
        assert!(
            matches!(&err, ProcessError::NotFound(p) if *p == gone.display().to_string()),
            "{err:?}"
        );
        assert!(Program::Chrome(gone).resolve(&none).is_err());
    }

    #[test]
    fn self_exe_uses_the_given_path_else_current_exe() {
        let given = inputs_with(|i| i.self_exe = Some(r"C:\somewhere\saengharness.exe".into()));
        assert_eq!(
            Program::SelfExe.resolve(&given).unwrap().exe,
            PathBuf::from(r"C:\somewhere\saengharness.exe")
        );
        let cur = Program::SelfExe.resolve(&ProgramInputs::default()).unwrap();
        assert_eq!(cur.exe, std::env::current_exe().unwrap());
    }

    #[test]
    fn git_bash_resolves_the_configured_bash_and_rejects_a_bad_one() {
        let tmp = tempfile::tempdir().unwrap();
        let bash = stub(tmp.path(), "msys/bin/bash.exe");
        let inputs = inputs_with(|i| i.git_bash_path = Some(bash.to_str().unwrap().into()));
        let r = Program::GitBash.resolve(&inputs).unwrap();
        assert_eq!(r.exe, bash);
        assert!(r.prefix.is_empty());
        let wrong = stub(tmp.path(), "msys/bin/zsh.exe");
        let bad = inputs_with(|i| i.git_bash_path = Some(wrong.to_str().unwrap().into()));
        let err = Program::GitBash.resolve(&bad).unwrap_err();
        assert!(err.to_string().contains("git bash"), "{err}");
    }

    #[test]
    fn git_bash_without_override_finds_the_bash_beside_the_configured_git() {
        let tmp = tempfile::tempdir().unwrap();
        let git = stub(tmp.path(), "Git/cmd/git.exe");
        let bash = stub(tmp.path(), "Git/bin/bash.exe");
        let inputs = inputs_with(|i| i.git_command = Some(git.to_str().unwrap().into()));
        assert_eq!(Program::GitBash.resolve(&inputs).unwrap().exe, bash);
    }

    #[test]
    fn repo_test_command_wraps_the_string_in_cmd_with_raw_quoting() {
        let r = Program::RepoTestCommand("cargo test \"a b\"".into())
            .resolve(&ProgramInputs::default())
            .unwrap();
        let exe = r.exe.to_string_lossy().to_ascii_lowercase();
        assert!(exe.ends_with(r"system32\cmd.exe"), "{exe}");
        let prefix: Vec<_> = r.prefix.iter().map(|a| a.to_str().unwrap()).collect();
        assert_eq!(prefix, ["/D", "/S", "/C"]);
        assert_eq!(r.raw, Some(OsString::from("\"cargo test \"a b\"\"")));
    }

    #[test]
    fn windows_builtins_resolve_to_fixed_system_locations() {
        let low = |b: Builtin| {
            Program::WinBuiltin(b)
                .resolve(&ProgramInputs::default())
                .unwrap()
                .exe
                .to_string_lossy()
                .to_ascii_lowercase()
        };
        assert!(low(Builtin::Schtasks).ends_with(r"system32\schtasks.exe"));
        let explorer = low(Builtin::Explorer);
        assert!(explorer.ends_with(r"\explorer.exe"), "{explorer}");
        assert!(!explorer.contains("system32"), "{explorer}");
        let ps = low(Builtin::PowerShell);
        assert!(
            ps.ends_with(r"system32\windowspowershell\v1.0\powershell.exe"),
            "{ps}"
        );
    }

    #[test]
    fn terminal_shell_is_a_powershell_flavour() {
        let r = Program::TerminalShell
            .resolve(&ProgramInputs::default())
            .unwrap();
        let name = r
            .exe
            .file_name()
            .unwrap()
            .to_string_lossy()
            .to_ascii_lowercase();
        assert!(name == "pwsh.exe" || name == "powershell.exe", "{name}");
        assert!(r.prefix.is_empty());
    }

    #[test]
    fn which_in_walks_a_fake_path_in_order_with_pathext_and_shims() {
        let tmp = tempfile::tempdir().unwrap();
        let first = tmp.path().join("first");
        let second = tmp.path().join("second");
        fs::create_dir_all(&first).unwrap();
        stub(&second, "tool.ps1");
        let exe = stub(&second, "tool.exe");
        let path = std::env::join_paths([&first, &second]).unwrap();
        let ext = ".PS1;.EXE";
        // PATHEXT order wins within a dir; the empty first dir is skipped.
        assert_eq!(
            which_in("tool", Some(&path), Some(ext)),
            Some(second.join("tool.ps1"))
        );
        assert_eq!(which_in("tool", Some(&path), Some(".EXE")), Some(exe));
        // A name with its own extension tries only itself.
        assert_eq!(
            which_in("tool.ps1", Some(&path), Some(".EXE")),
            Some(second.join("tool.ps1"))
        );
        assert_eq!(which_in("tool.cmd", Some(&path), Some(ext)), None);
        // No PATH, or nothing matching, finds nothing.
        assert_eq!(which_in("tool", None, Some(ext)), None);
        assert_eq!(which_in("ghost", Some(&path), None), None);
        // An extensionless file is found when PATHEXT is absent.
        let bare = stub(&first, "plain");
        assert_eq!(which_in("plain", Some(&path), None), Some(bare));
    }

    #[test]
    fn which_in_returns_a_name_with_a_separator_as_is_only_when_the_file_exists() {
        let tmp = tempfile::tempdir().unwrap();
        let real = stub(tmp.path(), "sub/real.cmd");
        assert_eq!(
            which_in(real.to_str().unwrap(), None, None),
            Some(real.clone())
        );
        let missing = tmp.path().join("sub").join("missing.cmd");
        assert_eq!(which_in(missing.to_str().unwrap(), None, None), None);
        // A directory is not a file.
        assert_eq!(which_in(tmp.path().to_str().unwrap(), None, None), None);
    }
}
