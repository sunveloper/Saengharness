//! Live smoke (docs/browser.md; owner 2026-11-05, thread `TH08`): with
//! `allowed_domains = "*"` (the config default since then) the browser sub-agent opens real public
//! sites it was never told about. A real `saengharness harness run --agent browser` over a scripted
//! provider launches its own headless Chrome (`[browser] launch`) and opens `https://example.com/`
//! then `https://bazaardb.gg/` (the site the thread was refused); each snapshot must hold the page
//! title, and a `file://` url is still refused by the scheme rule.
//! Unverified here: a non-headless window, the owner's own Chrome profile.
//! Needs Chrome + internet. Run: `cargo test --test all smoke_browser_any_domain:: -- --ignored --nocapture`.

use std::path::Path;
use std::process::{Command, Stdio};

use serde_json::{Value, json};

use crate::smoke_harness_background::{call, scripted_provider, tool_result};

fn chrome() -> Option<&'static str> {
    [
        "C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe",
        "C:\\Program Files (x86)\\Google\\Chrome\\Application\\chrome.exe",
    ]
    .into_iter()
    .find(|p| Path::new(p).is_file())
}

fn text(bodies: &[Value], id: &str) -> String {
    match tool_result(bodies, id) {
        Value::String(s) => s,
        other => other.to_string(),
    }
}

#[test]
#[ignore = "live: real Chrome + real public sites; run with --ignored"]
fn a_star_allowlist_opens_any_public_site() {
    if chrome().is_none() {
        println!("skip: no Chrome on this machine");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("session");
    std::fs::create_dir_all(&dir).unwrap();
    let (base, bodies) = scripted_provider(vec![
        json!({"tool_calls": [call("o1", "browser", json!({"action": "open", "url": "https://example.com/"}))]}),
        json!({"tool_calls": [call("s1", "browser", json!({"action": "snapshot"}))]}),
        json!({"tool_calls": [call("o2", "browser", json!({"action": "navigate", "url": "https://bazaardb.gg/"}))]}),
        json!({"tool_calls": [call("s2", "browser", json!({"action": "snapshot"}))]}),
        json!({"tool_calls": [call("f1", "browser", json!({"action": "navigate", "url": "file:///c:/windows/win.ini"}))]}),
        json!({"content": "ANY-DOMAIN-OK"}),
    ]);
    let dir_s = dir.to_string_lossy().into_owned();
    let out = Command::new(env!("CARGO_BIN_EXE_saengharness"))
        .args([
            "harness",
            "run",
            "--headless",
            "--json",
            "--agent",
            "browser",
            "--session-id",
            "main",
            "--session-dir",
            &dir_s,
            "--cwd",
            &dir_s,
            "--model",
            "scripted-model",
            "--prompt",
            "open the sites",
        ])
        .envs(bot::harness::profile_env(&base, Some("x"), None))
        .env("SAENGHARNESS_BROWSER_ALLOWED_DOMAINS", "*")
        .env("SAENGHARNESS_BROWSER_LAUNCH", "1")
        .env("SAENGHARNESS_BROWSER_HEADLESS", "1")
        .env("SAENGHARNESS_BROWSER_PROFILE", tmp.path().join("profile"))
        .env(
            "SAENGHARNESS_BROWSER_ACTIVE_PORT",
            tmp.path().join("no-such-DevToolsActivePort"),
        )
        .env_remove("SAENGHARNESS_AGENT_DEPTH")
        .env_remove("SAENGHARNESS_AGENT_PROFILES")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{stdout}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(stdout.contains("ANY-DOMAIN-OK"), "{stdout}");
    let bodies = bodies.lock().unwrap().clone();
    let (open1, snap1, open2, snap2, file) = (
        text(&bodies, "o1"),
        text(&bodies, "s1"),
        text(&bodies, "o2"),
        text(&bodies, "s2"),
        text(&bodies, "f1"),
    );
    println!("open example: {open1}\nopen bazaardb: {open2}\nfile: {file}");
    println!(
        "bazaardb snapshot head: {}",
        snap2.lines().take(3).collect::<Vec<_>>().join(" | ")
    );
    assert!(!open1.contains("allowlist"), "{open1}");
    assert!(snap1.contains("Example Domain"), "{snap1}");
    assert!(!open2.contains("allowlist"), "{open2}");
    assert!(open2.contains("bazaardb.gg"), "{open2}");
    assert!(snap2.to_lowercase().contains("bazaar"), "{snap2}");
    assert!(file.contains("Only http/https"), "{file}");
}
