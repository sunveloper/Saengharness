//! `bot::startup_task` (Windows startup task, battery cases): docs/tray.md.

use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

use bot::startup_task::{Outcome, Ran, TASK_NAME, autostart, battery_script, ensure};
use common::config::{self, Settings};
use common::process::{Builtin, Program};

const EXE: &str = r"C:\Apps\Saengharness\saengharness.exe";

fn settings(pairs: &[(&str, &str)]) -> Settings {
    let map: HashMap<String, String> = pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    let dir = tempfile::tempdir().unwrap();
    config::load(&dir.path().join("config.toml"), move |key: &str| {
        map.get(key).cloned()
    })
    .unwrap()
}

/// Runs `ensure` with `codes` as the exit code of each call in turn; returns the calls made.
fn run(codes: &[Option<i32>], output: &str) -> (Outcome, Vec<(Program, Vec<String>, Duration)>) {
    let mut calls = Vec::new();
    let outcome = ensure(Path::new(EXE), |program, args, timeout| {
        calls.push((program.clone(), args.to_vec(), timeout));
        Ran {
            code: codes.get(calls.len() - 1).copied().flatten(),
            output: output.to_owned(),
        }
    });
    (outcome, calls)
}

#[test]
fn create_then_clear_battery_flags() {
    let (outcome, calls) = run(&[Some(0), Some(0)], "");
    assert_eq!(outcome, Outcome::Created);
    assert_eq!(calls.len(), 2, "{calls:?}");
    let (program, args, _) = &calls[0];
    assert_eq!(program, &Program::WinBuiltin(Builtin::Schtasks));
    assert_eq!(
        args,
        &[
            "/create",
            "/tn",
            TASK_NAME,
            "/tr",
            &format!("\"{EXE}\""),
            "/sc",
            "onlogon",
            "/rl",
            "highest",
            "/f",
        ]
    );
    let (program, args, _) = &calls[1];
    assert_eq!(program, &Program::WinBuiltin(Builtin::PowerShell));
    assert_eq!(&args[..3], ["-NoProfile", "-NonInteractive", "-Command"]);
    let script = args.last().unwrap();
    assert_eq!(script, &battery_script());
    assert!(script.contains(TASK_NAME), "{script}");
    assert!(
        script.contains("DisallowStartIfOnBatteries = $false"),
        "{script}"
    );
    assert!(
        script.contains("StopIfGoingOnBatteries = $false"),
        "{script}"
    );
    assert!(script.contains("Set-ScheduledTask"), "{script}");
}

#[test]
fn no_battery_step_when_create_fails() {
    let (outcome, calls) = run(&[Some(1)], "Access is denied.");
    assert_eq!(calls.len(), 1, "{calls:?}");
    match outcome {
        Outcome::CreateFailed(why) => assert!(why.contains("exit 1"), "{why}"),
        other => panic!("expected CreateFailed, got {other:?}"),
    }
}

#[test]
fn battery_step_failure_only_warns() {
    let (outcome, calls) = run(&[Some(0), Some(1)], "Access is denied.");
    assert_eq!(calls.len(), 2, "{calls:?}");
    match outcome {
        Outcome::BatteryFailed(why) => {
            assert!(why.contains("battery"), "{why}");
            assert!(why.contains("Access is denied."), "{why}");
        }
        other => panic!("expected BatteryFailed, got {other:?}"),
    }
}

/// Default on since 2026-10-26 (owner, `config.example.toml`); an empty or falsy
/// `SAENGHARNESS_AUTOSTART` turns it off.
#[test]
fn autostart_is_on_unless_saengharness_autostart_is_off() {
    assert!(autostart(&settings(&[])));
    assert!(!autostart(&settings(&[(
        "SAENGHARNESS_AUTOSTART",
        "false"
    )])));
    assert!(!autostart(&settings(&[("SAENGHARNESS_AUTOSTART", "")])));
    assert!(autostart(&settings(&[("SAENGHARNESS_AUTOSTART", "true")])));
}
