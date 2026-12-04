//! Live smoke (docs/browser.md#lightpanda, docs/smoke-checks.md S11.102): the `browser` tool on the
//! opt-in `lightpanda` transport. A real Lightpanda (the Linux nightly in WSL2 `Ubuntu-24.04`,
//! started on demand by the tool through `common::process`) opens https://example.com and the
//! snapshot finds "Example Domain"; `download` is refused with the reason; a launcher that
//! cannot start falls back to the normal order. Skips (prints why) when the WSL binary is absent.
//!
//! Unverified here: a login, a page that needs real layout, `--lite` through a Discord message.
//! Run: `cargo test --test all smoke_browser_lightpanda:: -- --ignored --nocapture`.

use std::path::Path;
use std::process::{Command, Stdio};

use serde_json::{Value, json};

use crate::smoke_harness_background::{call, scripted_provider, tool_result};

/// Whether `~/.local/bin/lightpanda` exists in the WSL distro.
fn lightpanda_installed() -> bool {
    Command::new("wsl.exe")
        .args([
            "-d",
            "Ubuntu-24.04",
            "--cd",
            "~",
            "-e",
            ".local/bin/lightpanda",
            "version",
        ])
        .stdin(Stdio::null())
        .output()
        .is_ok_and(|o| o.status.success())
}

fn text(bodies: &[Value], id: &str) -> String {
    let result = tool_result(bodies, id);
    let text = match &result {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    };
    println!("--- {id}\n{text}");
    text
}

/// One `saengharness harness run --agent browser` over the scripted provider with the given env.
fn run_agent(calls: Vec<Value>, dir: &Path, env: &[(&str, &str)]) -> Vec<Value> {
    let session_dir = dir.join("session");
    std::fs::create_dir_all(&session_dir).unwrap();
    let mut script: Vec<Value> = calls
        .into_iter()
        .map(|c| json!({"tool_calls": [c]}))
        .collect();
    script.push(json!({"content": "LITE-OK"}));
    let (base, bodies) = scripted_provider(script);
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_saengharness"));
    cmd.args([
        "harness",
        "run",
        "--headless",
        "--json",
        "--agent",
        "browser",
        "--session-id",
        "main",
        "--session-dir",
        session_dir.to_string_lossy().as_ref(),
        "--cwd",
        session_dir.to_string_lossy().as_ref(),
        "--model",
        "scripted-model",
        "--prompt",
        "open example.com and read it",
    ])
    .envs(bot::harness::profile_env(&base, Some("x"), None))
    .env("SAENGHARNESS_BROWSER_ALLOWED_DOMAINS", "example.com")
    .env_remove("SAENGHARNESS_AGENT_DEPTH")
    .env_remove("SAENGHARNESS_AGENT_PROFILES")
    .stdin(Stdio::null());
    for (k, v) in env {
        cmd.env(k, v);
    }
    let out = cmd.output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{stdout}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(stdout.contains("LITE-OK"), "{stdout}");
    bodies.lock().unwrap().clone()
}

#[test]
#[ignore = "live: real Lightpanda in WSL2; run with --ignored"]
fn lightpanda_opens_example_com_and_the_snapshot_finds_the_title() {
    if !lightpanda_installed() {
        println!(
            "skip: ~/.local/bin/lightpanda missing in WSL Ubuntu-24.04 (docs/browser.md#lightpanda)"
        );
        return;
    }
    let started = std::time::Instant::now();
    let tmp = tempfile::tempdir().unwrap();
    let bodies = run_agent(
        vec![
            call(
                "l1",
                "browser",
                json!({"action": "open", "url": "https://example.com"}),
            ),
            call("l2", "browser", json!({"action": "snapshot"})),
            call(
                "l3",
                "browser",
                json!({"action": "eval", "expression": "document.title"}),
            ),
            call(
                "l4",
                "browser",
                json!({"action": "download", "uid": "1", "dir": tmp.path().to_string_lossy()}),
            ),
        ],
        tmp.path(),
        &[
            ("SAENGHARNESS_BROWSER_TRANSPORT", "lightpanda"),
            ("SAENGHARNESS_BROWSER_LIGHTPANDA_PORT", "9341"),
            ("SAENGHARNESS_BROWSER_ACTIVE_PORT", "C:/nonexistent/none"),
        ],
    );
    let l1 = text(&bodies, "l1");
    assert!(l1.contains("via lightpanda"), "{l1}");
    assert!(l1.contains("Navigated to https://example.com"), "{l1}");
    let l2 = text(&bodies, "l2");
    assert!(l2.contains("Example Domain"), "{l2}");
    assert!(text(&bodies, "l3").contains("Example Domain"));
    let l4 = text(&bodies, "l4");
    assert!(l4.contains("lightpanda cannot do `download`"), "{l4}");
    // The tool stopped the server it started.
    std::thread::sleep(std::time::Duration::from_millis(1500));
    assert!(
        std::net::TcpStream::connect_timeout(
            &"127.0.0.1:9341".parse().unwrap(),
            std::time::Duration::from_millis(500)
        )
        .is_err(),
        "lightpanda still listening after the turn"
    );
    println!("lightpanda smoke: {:?}", started.elapsed());
}

#[test]
#[ignore = "live: real saengharness exe; run with --ignored"]
fn a_lightpanda_that_cannot_start_falls_back_to_a_launched_chrome() {
    let chrome = [
        r"C:\Program Files\Google\Chrome\Application\chrome.exe",
        r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe",
    ]
    .into_iter()
    .find(|p| Path::new(p).is_file());
    let Some(chrome) = chrome else {
        println!("skip: no Chrome to fall back to");
        return;
    };
    let tmp = tempfile::tempdir().unwrap();
    let profile = tmp.path().join("profile");
    let bodies = run_agent(
        vec![
            call(
                "f1",
                "browser",
                json!({"action": "open", "url": "https://example.com"}),
            ),
            call("f2", "browser", json!({"action": "snapshot"})),
        ],
        tmp.path(),
        &[
            ("SAENGHARNESS_BROWSER_TRANSPORT", "lightpanda"),
            (
                "SAENGHARNESS_BROWSER_LIGHTPANDA",
                "saengharness-no-such-lightpanda-xyz",
            ),
            ("SAENGHARNESS_BROWSER_LAUNCH", "1"),
            ("SAENGHARNESS_BROWSER_HEADLESS", "1"),
            ("SAENGHARNESS_BROWSER_CHROME", chrome),
            (
                "SAENGHARNESS_BROWSER_PROFILE",
                profile.to_string_lossy().as_ref(),
            ),
            (
                "SAENGHARNESS_BROWSER_ACTIVE_PORT",
                tmp.path().join("none").to_string_lossy().as_ref(),
            ),
        ],
    );
    let f1 = text(&bodies, "f1");
    assert!(f1.contains("lightpanda unavailable"), "{f1}");
    assert!(f1.contains("via cdp"), "{f1}");
    assert!(text(&bodies, "f2").contains("Example Domain"));
}
