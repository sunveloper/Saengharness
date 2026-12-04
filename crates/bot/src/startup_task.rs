//! Windows logon task: `schtasks /create` an
//! onlogon, highest-privilege task for this exe, then clear its two battery flags so it also
//! starts on battery. Gated by [`AUTOSTART_KEY`], default on since 2026-10-26 (owner, `config.example.toml`); an
//! empty or falsy value turns it off. Owner only: never run by agents or tests (docs/tray.md).

use common::config::keys::{self, BoolKey};
use std::path::Path;
use std::process::Stdio;
use std::time::{Duration, Instant};

use common::config::Settings;
use common::process::{
    Builtin, ConsoleMode, JobObject, Program, ProgramInputs, SpawnSpec, kill_process_tree,
    std_command,
};

/// The scheduled task's name.
pub const TASK_NAME: &str = "Saengharness";
/// `[saengharness] autostart`.
pub const AUTOSTART_KEY: BoolKey = keys::SAENGHARNESS_AUTOSTART;
/// Timeouts: `schtasks` 5 s, PowerShell 30 s.
pub const CREATE_TIMEOUT: Duration = Duration::from_secs(5);
pub const BATTERY_TIMEOUT: Duration = Duration::from_secs(30);

/// One finished (or failed) call: `code` `None` = spawn error or timeout, `output` says why;
/// else stderr, or stdout when stderr is empty.
#[derive(Debug)]
pub struct Ran {
    pub code: Option<i32>,
    pub output: String,
}

/// What [`ensure`] did; the failures carry the warning text it logged.
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Off,
    Created,
    CreateFailed(String),
    BatteryFailed(String),
}

/// `SAENGHARNESS_AUTOSTART`, default on; empty or falsy is off.
pub fn autostart(settings: &Settings) -> bool {
    settings.bool(AUTOSTART_KEY)
}

/// `schtasks` arguments: the exe quoted.
pub fn create_args(exe: &Path) -> Vec<String> {
    let tr = format!("\"{}\"", exe.display());
    [
        "/create", "/tn", TASK_NAME, "/tr", &tr, "/sc", "onlogon", "/rl", "highest", "/f",
    ]
    .map(str::to_owned)
    .to_vec()
}

/// `schtasks /create` has no switch for the battery conditions, which default to "don't start on
/// battery" and "stop on battery"; this PowerShell clears both.
pub fn battery_script() -> String {
    format!(
        "$ErrorActionPreference = 'Stop'; $t = Get-ScheduledTask -TaskName '{TASK_NAME}'; \
         $t.Settings.DisallowStartIfOnBatteries = $false; \
         $t.Settings.StopIfGoingOnBatteries = $false; \
         Set-ScheduledTask -InputObject $t | Out-Null"
    )
}

fn failed(code: Option<i32>, output: &str) -> String {
    let code = code.map_or_else(|| "none".to_owned(), |code| code.to_string());
    let output = output.trim();
    let output = if output.is_empty() {
        "no output"
    } else {
        output
    };
    format!("(exit {code}): {output}")
}

/// Creates the task for `exe`, then clears its battery flags; `run` executes one program. A
/// failed create skips the battery step; a failed battery step only warns.
pub fn ensure(exe: &Path, mut run: impl FnMut(&Program, &[String], Duration) -> Ran) -> Outcome {
    let schtasks = Program::WinBuiltin(Builtin::Schtasks);
    let ran = run(&schtasks, &create_args(exe), CREATE_TIMEOUT);
    if ran.code != Some(0) {
        let why = format!(
            "Failed to set Windows startup task {}",
            failed(ran.code, &ran.output)
        );
        tracing::warn!(task = TASK_NAME, reason = %why, "startup task: create failed");
        return Outcome::CreateFailed(why);
    }
    let powershell = Program::WinBuiltin(Builtin::PowerShell);
    let args = ["-NoProfile", "-NonInteractive", "-Command"]
        .map(str::to_owned)
        .into_iter()
        .chain([battery_script()])
        .collect::<Vec<_>>();
    let ran = run(&powershell, &args, BATTERY_TIMEOUT);
    if ran.code != Some(0) {
        let why = format!(
            "Failed to allow the startup task on battery {}",
            failed(ran.code, &ran.output)
        );
        tracing::warn!(task = TASK_NAME, reason = %why, "startup task: battery step failed");
        return Outcome::BatteryFailed(why);
    }
    tracing::info!(task = TASK_NAME, exe = %exe.display(), "startup task: created");
    Outcome::Created
}

/// Boot, before the lock: [`ensure`] for this exe with the real runner when `on` ([`autostart`]);
/// off Windows, or off, nothing runs.
pub fn ensure_startup(on: bool) -> Outcome {
    if !cfg!(windows) || !on {
        tracing::info!(
            key = AUTOSTART_KEY.name,
            windows = cfg!(windows),
            "startup task: skipped"
        );
        return Outcome::Off;
    }
    match std::env::current_exe() {
        Ok(exe) => ensure(&exe, run_program),
        Err(error) => {
            let why = format!("Failed to set Windows startup task: {error}");
            tracing::warn!(reason = %why, "startup task: create failed");
            Outcome::CreateFailed(why)
        }
    }
}

/// Runs `program` windowless inside a Job Object; past `timeout` the tree is killed.
pub fn run_program(program: &Program, args: &[String], timeout: Duration) -> Ran {
    let spec = SpawnSpec {
        program,
        inputs: &ProgramInputs::default(),
        args: args.iter().map(Into::into).collect(),
        cwd: None,
        console: ConsoleMode::NoWindow,
        show_tool_consoles: false,
    };
    let spawned = std_command(&spec)
        .map_err(|error| error.to_string())
        .and_then(|mut command| {
            command
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .map_err(|error| error.to_string())
        });
    let mut child = match spawned {
        Ok(child) => child,
        Err(output) => return Ran { code: None, output },
    };
    let job = JobObject::new();
    job.assign(child.id());
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
            Ok(None) => {
                kill_process_tree(child.id());
                return Ran {
                    code: None,
                    output: format!("timed out after {} s", timeout.as_secs()),
                };
            }
            Err(error) => {
                return Ran {
                    code: None,
                    output: error.to_string(),
                };
            }
        }
    }
    match child.wait_with_output() {
        Ok(out) => {
            let stderr = String::from_utf8_lossy(&out.stderr);
            let output = if stderr.trim().is_empty() {
                String::from_utf8_lossy(&out.stdout).into_owned()
            } else {
                stderr.into_owned()
            };
            Ran {
                code: out.status.code(),
                output,
            }
        }
        Err(error) => Ran {
            code: None,
            output: error.to_string(),
        },
    }
}
