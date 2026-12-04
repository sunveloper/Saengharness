//! Live smoke S5.46 (docs/smoke-checks.md, docs/watch.md): the long-run ceilings.
//! `shipped_ceilings_and_long_turns`: the shipped `config.example.toml` reads 24 h total, 60 m
//! silent, 120 m tool and 336 h for a `!browser` / goal-loop turn.
//! `sub_agent_heartbeats_keep_a_quiet_run_alive`: a real child through the real `run_cli` poll
//! loop + `WatchHooks` (silent limit 3 s) prints nothing on stdout but appends to
//! `agents/w1/events.jsonl` every ~1 s for ~6 s: it exits by itself (no trip). A second child
//! that stays quiet and writes nothing is killed by the silent trip. Windows only (cmd loop).
//! Sleeps are `ping -n N -w 1000 127.0.0.1` (pinned wait: IPv4 loopback echo times out on the
//! host, docs/agent-lessons.md).
//! Run: `cargo test --test all smoke_watch_long:: -- --ignored --nocapture`.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bot::dispatch::TurnKind;
use bot::kill_job::JobProcs;
use bot::runner::{RunEnd, RunLimits, RunSpec, cli_env, run_cli};
use bot::watch::{Condition, Limits, Snapshots, WatchHooks, epoch_now};
use common::config;
use common::process::{Program, ProgramInputs};

#[test]
#[ignore = "live: the shipped config.example.toml; run with --ignored"]
fn shipped_ceilings_and_long_turns() {
    let shipped = Path::new(env!("CARGO_MANIFEST_DIR")).join("config.example.toml");
    let settings = config::load(&shipped, |_| None).expect("config.example.toml");
    let limits = Limits::from_settings(&settings);
    println!("shipped: {limits:?}");
    assert_eq!(limits.max_total_s, 24.0 * 3600.0);
    assert_eq!(limits.silent_s, 60.0 * 60.0);
    assert_eq!(limits.tool_s, 120.0 * 60.0);
    assert_eq!(limits.long_total_s, 336.0 * 3600.0);
    assert!(TurnKind::Browser.long() && TurnKind::GoalLoop.long());
    assert!(!TurnKind::Owner.long() && !TurnKind::Bot.long());
    assert_eq!(limits.long().max_total_s, 336.0 * 3600.0);
}

fn spec(dir: &Path, line: String, job: &str) -> RunSpec {
    RunSpec {
        program: Program::RepoTestCommand(line),
        inputs: ProgramInputs::default(),
        args: Vec::new(),
        cwd: dir.to_path_buf(),
        env: cli_env(std::env::vars(), &[], "", false),
        stdin: None,
        job_id: Some(job.to_string()),
        log_tag: String::new(),
        display_name: "TestCLI".to_string(),
        cli_path: "test".to_string(),
        install_hint: None,
        show_tool_consoles: false,
        kill_on_degenerate: false,
        limits: RunLimits {
            poll: Duration::from_millis(200),
            finish_grace: Duration::from_secs(60),
        },
    }
}

fn hooks(dir: &Path, job: &str) -> WatchHooks {
    let limits = Limits {
        silent_s: 3.0,
        tool_s: 3.0,
        ..Limits::default()
    };
    WatchHooks::new(
        limits,
        "TestCLI",
        Some(job),
        Arc::new(Snapshots::default()),
        epoch_now(),
    )
    .with_heartbeat_dir(dir.join("agents"))
}

#[cfg(windows)]
#[test]
#[ignore = "live: real child processes through run_cli; run with --ignored"]
fn sub_agent_heartbeats_keep_a_quiet_run_alive() {
    let dir = tempfile::tempdir().unwrap();
    let agent = dir.path().join("agents").join("w1");
    std::fs::create_dir_all(&agent).unwrap();
    std::fs::write(agent.join("events.jsonl"), "").unwrap();

    let writer = r#"for /L %i in (1,1,6) do @(echo {"type":"text","text":"tick"}>> agents\w1\events.jsonl& ping -n 2 -w 1000 127.0.0.1 >nul)"#;
    let mut beating = hooks(dir.path(), "hb-live");
    let started = Instant::now();
    let out = run_cli(
        spec(dir.path(), writer.into(), "hb-live"),
        &JobProcs::default(),
        &mut beating,
    )
    .expect("run");
    let took = started.elapsed();
    let lines = std::fs::read_to_string(agent.join("events.jsonl")).unwrap();
    println!(
        "heartbeat run: {:?} in {took:?}, {} events lines",
        out.end,
        lines.lines().count()
    );
    assert!(matches!(out.end, RunEnd::Exited), "{:?}", out.end);
    assert!(beating.trip().is_none(), "{:?}", beating.trip());
    assert!(
        took > Duration::from_secs(4),
        "ran past the 3 s silent limit: {took:?}"
    );
    assert_eq!(lines.lines().count(), 6);

    let mut quiet = hooks(dir.path(), "hb-quiet");
    let started = Instant::now();
    let out = run_cli(
        spec(
            dir.path(),
            "ping -n 15 -w 1000 127.0.0.1 >nul".into(),
            "hb-quiet",
        ),
        &JobProcs::default(),
        &mut quiet,
    )
    .expect("run");
    println!("quiet run: {:?} in {:?}", out.end, started.elapsed());
    assert!(matches!(out.end, RunEnd::Killed(_)), "{:?}", out.end);
    assert_eq!(quiet.trip().map(|t| t.condition), Some(Condition::Silent));
    assert!(started.elapsed() < Duration::from_secs(10));
}
