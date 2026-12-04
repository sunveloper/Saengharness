//! Live smoke S11.251 (docs/smoke-checks.md, docs/runner.md): the env block a real CLI child
//! gets from `run_cli` + `cli_env(std::env::vars(), ..)`. This process plants a host thread's
//! `SAENGHARNESS_READ_GATE` / `SAENGHARNESS_RULE_HOOK` (what an agent or a bot started from a
//! Saengharness-hosted session inherits), runs a real shell child that prints its environment, and
//! asserts neither reached it while a marker var did and `extra`'s own read-gate path did.
//! Run: `cargo test --test all smoke_cli_env:: -- --ignored --nocapture`.

use std::time::Duration;

use bot::kill_job::JobProcs;
use bot::runner::{RunEnd, RunLimits, RunSpec, TURN_ENV_VARS, cli_env, run_cli};
use bot::watch::{Limits, Snapshots, WatchHooks, epoch_now};
use common::process::{Program, ProgramInputs};

#[test]
#[ignore = "live: a real shell child through run_cli; run with --ignored"]
fn a_real_child_never_sees_the_hosts_turn_hook_paths() {
    let marker = format!("SAENGHARNESS_SMOKE_CLI_ENV_{}", std::process::id());
    let host: Vec<(String, String)> = TURN_ENV_VARS
        .iter()
        .map(|k| (k.to_string(), "HOST-CTX-MUST-NOT-LEAK".to_string()))
        .chain([(marker.clone(), "kept".to_string())])
        .collect();
    let mine = (
        bot::read_gate::HARNESS_ENV.to_string(),
        "MINE-FROM-EXTRA".to_string(),
    );
    let base = std::env::vars().chain(host);
    let env = cli_env(base, std::slice::from_ref(&mine), "", false);
    let dir = tempfile::tempdir().unwrap();
    let line = if cfg!(windows) { "set" } else { "env" };
    let spec = RunSpec {
        program: Program::RepoTestCommand(line.to_string()),
        inputs: ProgramInputs::default(),
        args: Vec::new(),
        cwd: dir.path().to_path_buf(),
        env,
        stdin: None,
        job_id: Some("smoke-cli-env".to_string()),
        log_tag: String::new(),
        display_name: "env".to_string(),
        cli_path: line.to_string(),
        install_hint: None,
        show_tool_consoles: false,
        kill_on_degenerate: false,
        limits: RunLimits {
            poll: Duration::from_millis(100),
            finish_grace: Duration::from_secs(20),
        },
    };
    let board = std::sync::Arc::new(Snapshots::default());
    let mut hooks = WatchHooks::new(
        Limits::default(),
        "env",
        Some("smoke-cli-env"),
        board,
        epoch_now(),
    );
    let out = run_cli(spec, &JobProcs::default(), &mut hooks).expect("run");
    assert!(matches!(out.end, RunEnd::Exited), "{:?}", out.end);
    let lines: Vec<&str> = out
        .stdout
        .lines()
        .filter(|l| l.contains("SAENGHARNESS_"))
        .collect();
    // Never print the block itself: the host env holds API keys and tokens.
    let decisive: Vec<&str> = lines
        .iter()
        .copied()
        .filter(|l| {
            l.starts_with(&marker)
                || TURN_ENV_VARS
                    .iter()
                    .any(|k| l.starts_with(&format!("{k}=")))
        })
        .collect();
    println!(
        "child SAENGHARNESS_* vars: {}; decisive: {decisive:?}",
        lines.len()
    );
    assert!(
        lines
            .iter()
            .any(|l| l.starts_with(&format!("{marker}=kept"))),
        "the marker proves the env block reached the child"
    );
    assert!(
        !out.stdout.contains("HOST-CTX-MUST-NOT-LEAK"),
        "a host turn's hook path leaked: {decisive:?}"
    );
    assert!(
        !lines
            .iter()
            .any(|l| l.starts_with(&format!("{}=", common::rule_hook::ENV))),
        "{decisive:?}"
    );
    assert!(
        !lines
            .iter()
            .any(|l| l.starts_with(bot::runner::TURN_ENV_PREFIX)),
        "the host's SAENGHARNESS_MEMORY_* reached the child: {decisive:?}"
    );
    assert!(
        lines
            .iter()
            .any(|l| *l == format!("{}=MINE-FROM-EXTRA", bot::read_gate::HARNESS_ENV)),
        "extra's own read-gate path is the one the child sees: {decisive:?}"
    );
}
