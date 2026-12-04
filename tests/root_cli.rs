//! The root CLI's own dispatch, as real subprocesses: `saengharness harness <args>` (the runner
//! setup in `main` before the harness's own parser), `saengharness tray-host` (the real tray loop
//! with one short child tree) and the bare boot — `run()`'s `None` arm through `boot()`: config
//! repair, settings load, redaction, error webhook, log file, then the bot, which stops at an
//! empty token before any Discord login. tests/boot.rs boots the same way but `env_clear`s the
//! child, which drops `LLVM_PROFILE_FILE`, so its profile counters never merge; these tests
//! scrub only the host's leaked env and keep the rest, and every child exits normally so its
//! profile flush lands in the merged coverage.

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use harness::cli::USAGE;

/// The env the host (a bot or harness turn) leaks into its children: a set
/// `SAENGHARNESS_LOGS_DIR` would redirect the tool log, the memory API env would turn tools on,
/// a data dir would redirect boot's writes, `CLAUDE_CONFIG_DIR` would redirect the `.claude`
/// lookup. Removed by prefix, so `LLVM_PROFILE_FILE` (none of these) survives: the child still
/// flushes its coverage counters.
fn scrub(command: &mut Command) -> &mut Command {
    let leaked: Vec<std::ffi::OsString> = std::env::vars_os()
        .map(|(name, _)| name)
        .filter(|name| {
            let name = name.to_string_lossy();
            name.starts_with("SAENGHARNESS")
                || name.starts_with("HARNESS")
                || name == "CLAUDE_CONFIG_DIR"
        })
        .collect();
    for name in leaked {
        command.env_remove(&name);
    }
    command
}

/// `saengharness <args>` on a scrubbed env; home points at `home`, autostart off.
fn saengharness(args: &[&str], home: &Path) -> Output {
    scrub(Command::new(env!("CARGO_BIN_EXE_saengharness")).args(args))
        .env("USERPROFILE", home)
        .env("HOME", home)
        .env("SAENGHARNESS_AUTOSTART", "false")
        .output()
        .unwrap()
}

/// A `browser` sub-agent (env `SAENGHARNESS_AGENT_DEPTH=1`, as `agent` spawns it) offers the model
/// `browser` + `browser_setup` and no `agent` tool (owner bug 2026-11-01, thread
/// TH03: the nested run dropped its agent id, so the browser sub-agent had only
/// `read_url`).
#[test]
fn a_nested_browser_sub_agent_offers_the_browser_tool() {
    use crate::smoke_harness_background::scripted_provider;
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("session");
    fs::create_dir_all(&dir).unwrap();
    let (base, bodies) = scripted_provider(vec![serde_json::json!({"content": "DONE"})]);
    let d = dir.to_str().unwrap();
    let out = scrub(Command::new(env!("CARGO_BIN_EXE_saengharness")).args([
        "harness",
        "run",
        "--headless",
        "--agent",
        "browser",
        "--session-id",
        "main",
        "--session-dir",
        d,
        "--cwd",
        d,
        "--model",
        "scripted-model",
        "--prompt",
        "hi",
    ]))
    .envs(bot::harness::profile_env(&base, Some("x"), None))
    .env("SAENGHARNESS_AGENT_DEPTH", "1")
    .stdin(std::process::Stdio::null())
    .output()
    .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let body = bodies.lock().unwrap()[0].clone();
    let names: Vec<&str> = body["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["function"]["name"].as_str())
        .collect();
    assert!(names.contains(&"browser"), "{names:?}");
    assert!(names.contains(&"browser_setup"), "{names:?}");
    assert!(!names.contains(&"agent"), "one level of nesting: {names:?}");
}

/// `claude-account prepare` through the real exe: default source = `~/.claude` under `home`,
/// `--dry-run` writes nothing, the real run links + copies, a missing source exits 1.
#[test]
fn claude_account_prepare_runs_from_home_and_fails_on_a_missing_source() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    fs::create_dir_all(home.join(".claude").join("skills")).unwrap();
    fs::write(home.join(".claude").join("settings.json"), "{}").unwrap();
    let dst = home.join("claude-9");
    let dst_s = dst.to_str().unwrap();
    let dry = saengharness(&["claude-account", "prepare", dst_s, "--dry-run"], home);
    let out = String::from_utf8_lossy(&dry.stdout).into_owned();
    assert!(dry.status.success(), "{out}");
    assert!(out.contains("link ") && out.contains("/login"), "{out}");
    assert!(!dst.exists());
    let real = saengharness(&["claude-account", "prepare", dst_s], home);
    assert!(real.status.success());
    assert!(dst.join("skills").is_dir() && dst.join("settings.json").is_file());
    let bad = saengharness(
        &[
            "claude-account",
            "prepare",
            dst_s,
            "--source",
            home.join("nope").to_str().unwrap(),
        ],
        home,
    );
    let err = String::from_utf8_lossy(&bad.stderr).into_owned();
    assert_eq!(bad.status.code(), Some(1));
    assert!(err.starts_with("error: source dir not found:"), "{err}");
}

/// The boot-style child: `--config cfg` on the scrubbed env, empty token so the bot stops
/// before any Discord login, autostart and error webhook off.
fn boot_child(cfg: &Path, home: &Path) -> Output {
    scrub(&mut Command::new(env!("CARGO_BIN_EXE_saengharness")))
        .arg("--config")
        .arg(cfg)
        .env("DISCORD_BOT_TOKEN", "")
        .env("DISCORD_CHANNEL_ID", "")
        .env("SAENGHARNESS_ERROR_WEBHOOK_URL", "")
        .env("SAENGHARNESS_AUTOSTART", "false")
        .env("USERPROFILE", home)
        .env("HOME", home)
        .output()
        .unwrap()
}

#[test]
fn harness_help_and_flag_errors_exit_through_the_runner_setup() {
    let dir = tempfile::tempdir().unwrap();
    // The runner is built first (init_tool_log, harness_builtins::install, LlmRunner::from_env),
    // then the harness's own parser prints its usage to stdout: exit 0.
    let out = saengharness(&["harness", "--help"], dir.path());
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8(out.stdout).unwrap(), USAGE);

    // A bad flag and a bare command are usage errors through the same setup.
    let out = saengharness(&["harness", "--no-such-flag"], dir.path());
    assert_eq!(out.status.code(), Some(harness::cli::EXIT_USAGE as i32));
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("error:"),
        "no clap error: {out:?}"
    );
    let out = saengharness(&["harness"], dir.path());
    assert_eq!(out.status.code(), Some(harness::cli::EXIT_USAGE as i32));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("--session-id"), "{stderr}");
}

#[test]
fn tray_host_runs_a_short_child_and_exits_clean() {
    let dir = tempfile::tempdir().unwrap();
    // The child is a real cmd tree in the bot job; when it exits on its own, the tray loop
    // quits (WM_DONE) and the process ends with success.
    let out = saengharness(&["tray-host", "--child", "exit 0"], dir.path());
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.starts_with("tray-host: child "), "{stdout}");
}

#[test]
fn boot_stops_at_an_empty_token_like_a_real_boot() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("config.toml");
    let data = dir.path().join("data");
    fs::write(
        &cfg,
        format!("[saengharness]\ndata_dir = '{}'\n", data.display()),
    )
    .unwrap();

    let out = boot_child(&cfg, dir.path());
    // Boot goes on to the bot, which stops at the empty token: never a Discord login.
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("error: DISCORD_BOT_TOKEN is not set in the environment or config.toml."),
        "{stderr}"
    );

    // The boot wiring ran: the log file exists and holds the repair line (redacted — the
    // embedded config's values are redaction sources, which is the boot contract under test).
    let log = fs::read_to_string(data.join("logs").join("saengharness.log")).unwrap();
    assert!(
        log.lines()
            .any(|line| line.contains("] [INFO] config: repaired ") && line.contains(" added=")),
        "{log}"
    );
}

#[test]
fn boot_names_a_broken_config_and_its_load_events() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("config.toml");
    // A table value for the scalar `data_dir`: valid TOML, so repair leaves it alone, but the
    // loader's to_env_string rejects a dict.
    fs::write(&cfg, "[saengharness]\ndata_dir = { x = 1 }\n").unwrap();

    let out = boot_child(&cfg, dir.path());
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let stderr = String::from_utf8_lossy(&out.stderr);
    // No log file yet: the load's events go to stderr ahead of the boot error.
    assert!(stderr.contains("Fix it and start again."), "{stderr}");
    assert!(stderr.contains("data_dir"), "{stderr}");
}
