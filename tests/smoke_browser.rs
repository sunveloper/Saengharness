//! Live smoke (docs/browser.md, docs/smoke-checks.md): a real headless Chrome with remote
//! debugging on a throwaway profile (`--remote-debugging-port=0` writes `DevToolsActivePort`).
//! The harness runs agent `browser` (the only agent with the `browser` tool) over a scripted
//! provider against a page served from `127.0.0.1`: snapshot, type into the text box with real
//! key input (old value replaced), pick an option, wait for text, scroll, hover + click with a
//! real mouse event, let the page's `alert` ride the next reply, screenshot, refresh and close.
//! The parent answers `BROWSER-OK`.
//!
//! Unverified here: a visible (non-headless) Chrome window, a canvas/WebGL page (only `click_at`
//! coordinates are exercised, not a real pixel hit-test), and the owner's own Chrome profile
//! (the smoke uses a throwaway one). Every turn gets every action (owner 2026-11-15). Needs Chrome;
//! point `SAENGHARNESS_SMOKE_CHROME` at it when it is not in Program Files.
//! Run: `cargo test --test all smoke_browser:: -- --ignored --nocapture`.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::smoke_harness_background::{call, scripted_provider, tool_result};

const PAGE: &str = "<!doctype html><html><head><title>Smoke Page</title></head><body>\
<h1>Smoke Page</h1>\
<label for=\"name\">Name</label><input id=\"name\" value=\"old\">\
<label for=\"pick\">Pick</label><select id=\"pick\"><option>One</option><option>Two</option></select>\
<button id=\"btn\" onclick=\"document.getElementById('out').textContent='clicked'\">Click me</button>\
<button id=\"alert\" onclick=\"alert('hi')\">Alert</button>\
<p id=\"out\">idle</p></body></html>";

/// Serves [`PAGE`] on a loopback port until the test ends; returns that port.
fn serve() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut scratch = [0u8; 1024];
            let _ = stream.read(&mut scratch);
            let reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{PAGE}",
                PAGE.len()
            );
            let _ = stream.write_all(reply.as_bytes());
        }
    });
    port
}

fn chrome_path() -> Option<String> {
    if let Ok(from_env) = std::env::var("SAENGHARNESS_SMOKE_CHROME")
        && !from_env.trim().is_empty()
    {
        return Some(from_env);
    }
    [
        "C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe",
        "C:\\Program Files (x86)\\Google\\Chrome\\Application\\chrome.exe",
    ]
    .into_iter()
    .find(|p| Path::new(p).is_file())
    .map(str::to_string)
}

fn text(step: &str, bodies: &[Value], id: &str) -> String {
    let result = tool_result(bodies, id);
    // The browser tool returns plain text; the agent tools return a {status, result} report.
    let text = match &result {
        Value::String(s) => s.clone(),
        Value::Object(_) => result["result"].as_str().unwrap_or_default().to_string(),
        other => other.to_string(),
    };
    assert!(!text.is_empty(), "{step} returned nothing: {result}");
    println!("--- {step}\n{text}");
    text
}

#[test]
#[ignore = "live: real harness run + this machine's bsk/Chrome; run with --ignored"]
fn the_browser_agent_runs_browser_setup_status() {
    // S11.19: the real exe, agent `browser`, scripted provider; `browser_setup` probes this
    // machine (real bsk CLI with BSK_AUTO_START=0, real port file path) and must equal the same
    // check run in-process on the same inputs.
    let tmp = tempfile::tempdir().unwrap();
    let session_dir = tmp.path().join("session");
    std::fs::create_dir_all(&session_dir).unwrap();
    let port_file = tmp.path().join("no-such-DevToolsActivePort");
    let (base, bodies) = scripted_provider(vec![
        json!({"tool_calls": [call("s1", "browser_setup", json!({"action": "status"}))]}),
        json!({"content": "SETUP-DONE"}),
    ]);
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
            session_dir.to_string_lossy().as_ref(),
            "--cwd",
            session_dir.to_string_lossy().as_ref(),
            "--model",
            "scripted-model",
            "--prompt",
            "check the browser setup",
        ])
        .envs(bot::harness::profile_env(&base, Some("x"), None))
        .env("SAENGHARNESS_BROWSER_TRANSPORT", "auto")
        .env("SAENGHARNESS_BROWSER_BSK", "")
        .env("SAENGHARNESS_BROWSER_ACTIVE_PORT", &port_file)
        .env("SAENGHARNESS_BROWSER_ALLOWED_DOMAINS", "example.com")
        .env_remove("SAENGHARNESS_BROWSER_LAUNCH")
        .env_remove("SAENGHARNESS_BROWSER_CHROME")
        .env_remove("SAENGHARNESS_AGENT_DEPTH")
        .env_remove("SAENGHARNESS_AGENT_PROFILES")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{stdout}
{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(stdout.contains("SETUP-DONE"), "{stdout}");
    let report = text("browser_setup", &bodies.lock().unwrap().clone(), "s1");
    let local = common::browser_status::probe(&common::browser_status::Inputs {
        transport: "auto".into(),
        active_port: port_file.to_string_lossy().into_owned(),
        allowed_domains: "example.com".into(),
        ..Default::default()
    })
    .render();
    assert_eq!(
        report, local,
        "the tool and `!browser status` share one check"
    );
    assert!(
        report.contains("CDP: no DevToolsActivePort at "),
        "{report}"
    );
}

#[test]
#[ignore = "live: real harness run, no Chrome needed; run with --ignored"]
fn the_preflight_names_the_missing_step() {
    let tmp = tempfile::tempdir().unwrap();
    let session_dir = tmp.path().join("session");
    std::fs::create_dir_all(&session_dir).unwrap();
    let (base, bodies) = scripted_provider(vec![
        json!({"tool_calls": [call("p1", "browser", json!({"action": "pages"}))]}),
        json!({"content": "PREFLIGHT-DONE"}),
    ]);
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
            session_dir.to_string_lossy().as_ref(),
            "--cwd",
            session_dir.to_string_lossy().as_ref(),
            "--model",
            "scripted-model",
            "--prompt",
            "list the pages",
        ])
        .envs(bot::harness::profile_env(&base, Some("x"), None))
        // A path with no DevToolsActivePort: Chrome never exposed CDP here.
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
    assert!(stdout.contains("PREFLIGHT-DONE"), "{stdout}");
    let text = text("preflight", &bodies.lock().unwrap().clone(), "p1");
    assert!(
        text.contains("chrome://inspect/#remote-debugging"),
        "the preflight names the step to turn on: {text}"
    );
}

#[test]
#[ignore = "live: starts a real Chrome of our own; run with --ignored"]
fn the_tool_starts_its_own_chrome_when_no_port_answers() {
    // `[browser] launch`: no usable DevToolsActivePort, so the tool starts a headless Chrome on a
    // throwaway profile and drives it (`--remote-debugging-port=0`, no Allow dialog possible).
    if chrome_path().is_none() {
        println!("skip: no Chrome on this machine");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let session_dir = tmp.path().join("session");
    std::fs::create_dir_all(&session_dir).unwrap();
    let port = serve();
    let url = format!("http://127.0.0.1:{port}/");
    let (base, bodies) = scripted_provider(vec![
        json!({"tool_calls": [call("p1", "browser", json!({"action": "open", "url": url}))]}),
        json!({"tool_calls": [call("p2", "browser", json!({"action": "snapshot"}))]}),
        json!({"content": "LAUNCH-OK"}),
    ]);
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
            session_dir.to_string_lossy().as_ref(),
            "--cwd",
            session_dir.to_string_lossy().as_ref(),
            "--model",
            "scripted-model",
            "--prompt",
            "open the local page",
        ])
        .envs(bot::harness::profile_env(&base, Some("x"), None))
        .env("SAENGHARNESS_BROWSER_ALLOWED_DOMAINS", "127.0.0.1")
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
    assert!(stdout.contains("LAUNCH-OK"), "{stdout}");
    let snap = text("launch", &bodies.lock().unwrap().clone(), "p2");
    assert!(
        snap.contains("Smoke Page"),
        "the launched Chrome did not render the page: {snap}"
    );
}

#[test]
#[ignore = "live: needs the bsk CLI + daemon + extension; run with --ignored"]
fn the_browser_agent_drives_the_owner_browser_over_bsk() {
    // `[browser] transport = "bsk"`: the CLI talks to the extension (no debug port, no Allow click).
    let Some(bsk) = bsk_path() else {
        println!("skip: no bsk CLI on this machine");
        return;
    };
    let status = Command::new(&bsk)
        .args(["status", "--json"])
        .env("BSK_AUTO_START", "0")
        .output();
    let connected = status.is_ok_and(|o| {
        String::from_utf8_lossy(&o.stdout).contains("\"browsers\": [\n")
            || String::from_utf8_lossy(&o.stdout).contains("instance_id")
    });
    if !connected {
        println!(
            "skip: bsk daemon has no connected browser (start `bsk daemon start` + open the extension)"
        );
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let session_dir = tmp.path().join("session");
    std::fs::create_dir_all(&session_dir).unwrap();
    let port = serve();
    let url = format!("http://127.0.0.1:{port}/");
    let (base, bodies) = scripted_provider(vec![
        json!({"tool_calls": [call("b1", "browser", json!({"action": "open", "url": url}))]}),
        json!({"tool_calls": [call("b2", "browser", json!({"action": "snapshot"}))]}),
        json!({"tool_calls": [call("b3", "browser", json!({"action": "wait_for", "selector": "#pick"}))]}),
        json!({"tool_calls": [call("b4", "browser", json!({"action": "wait_for", "text": "Smoke Page"}))]}),
        json!({"tool_calls": [call("b5", "browser", json!({"action": "scroll"}))]}),
        json!({"tool_calls": [call("b6", "browser", json!({"action": "hover", "uid": "#pick"}))]}),
        json!({"tool_calls": [call("b7", "browser", json!({"action": "click_at", "x": 10, "y": 10}))]}),
        json!({"tool_calls": [call("b8", "browser", json!({"action": "select_option", "uid": "#pick", "text": "Two"}))]}),
        json!({"tool_calls": [call("b9", "browser", json!({"action": "refresh"}))]}),
        json!({"tool_calls": [call("b10", "browser", json!({"action": "close"}))]}),
        json!({"content": "BSK-EXTRA-OK"}),
    ]);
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
            session_dir.to_string_lossy().as_ref(),
            "--cwd",
            session_dir.to_string_lossy().as_ref(),
            "--model",
            "scripted-model",
            "--prompt",
            "open the local page",
        ])
        .envs(bot::harness::profile_env(&base, Some("x"), None))
        .env("SAENGHARNESS_BROWSER_TRANSPORT", "bsk")
        .env("SAENGHARNESS_BROWSER_BSK", &bsk)
        .env("SAENGHARNESS_BROWSER_ALLOWED_DOMAINS", "127.0.0.1")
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
    assert!(stdout.contains("BSK-EXTRA-OK"), "{stdout}");
    let open = text("bsk-open", &bodies.lock().unwrap().clone(), "b1");
    assert!(
        open.contains("via bsk"),
        "the reply names the transport: {open}"
    );
    let snap = text("bsk-snapshot", &bodies.lock().unwrap().clone(), "b2");
    assert!(
        snap.contains("Smoke Page"),
        "the owner browser did not render the page: {snap}"
    );
    // The extra actions over bsk: each reply names what ran.
    let replies = bodies.lock().unwrap().clone();
    let want = [
        ("b3", "Found selector \"#pick\"."),
        ("b4", "Found text \"Smoke Page\"."),
        ("b5", "Scrolled by (0, 600)."),
        ("b6", "Hovered #pick (bsk)."),
        ("b7", "Clicked at (10, 10) (synthetic over bsk)."),
        ("b8", "Selected \"Two\" on #pick."),
        ("b9", "Reloaded the page."),
    ];
    for (id, expect) in want {
        let reply = text("bsk-extra", &replies, id);
        assert!(reply.contains(expect), "{id}: {reply}");
    }
    let closed = text("bsk-extra", &replies, "b10");
    assert!(closed.contains("Closed "), "{closed}");
}

/// The bsk CLI: `SAENGHARNESS_SMOKE_BSK`, else `bsk` on PATH, else `~/.local/bin/bsk(.exe)`.
fn bsk_path() -> Option<String> {
    if let Ok(from_env) = std::env::var("SAENGHARNESS_SMOKE_BSK")
        && !from_env.trim().is_empty()
    {
        return Some(from_env);
    }
    let home = std::env::var("USERPROFILE")
        .or_else(|_| std::env::var("HOME"))
        .ok()?;
    for name in ["bsk.exe", "bsk"] {
        let candidate = Path::new(&home).join(".local").join("bin").join(name);
        if candidate.is_file() {
            return Some(candidate.to_string_lossy().into_owned());
        }
    }
    None
}

#[test]
#[ignore = "live: real headless Chrome; run with --ignored"]
fn the_browser_agent_drives_real_chrome_over_cdp() {
    let started = Instant::now();
    let Some(chrome) = chrome_path() else {
        panic!("chrome.exe not found; set SAENGHARNESS_SMOKE_CHROME");
    };
    let port = serve();
    let tmp = tempfile::tempdir().unwrap();
    let profile = tmp.path().join("profile");
    let mut child = Command::new(&chrome)
        .args([
            "--headless=new",
            "--remote-debugging-port=0",
            format!("--user-data-dir={}", profile.display()).as_str(),
            "--no-first-run",
            "--no-default-browser-check",
            "about:blank",
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("Chrome spawn");
    let port_file = profile.join("DevToolsActivePort");
    let mut waited = Duration::ZERO;
    while !port_file.is_file() && waited < Duration::from_secs(30) {
        std::thread::sleep(Duration::from_millis(250));
        waited += Duration::from_millis(250);
    }
    assert!(port_file.is_file(), "Chrome never wrote DevToolsActivePort");
    // A beat for the CDP socket behind the file to accept.
    std::thread::sleep(Duration::from_millis(500));

    let session_dir = tmp.path().join("session");
    std::fs::create_dir_all(&session_dir).unwrap();
    let url = format!("http://127.0.0.1:{port}/");
    let (base, bodies) = scripted_provider(vec![
        json!({"tool_calls": [call("b1", "browser", json!({"action": "open", "url": url}))]}),
        json!({"tool_calls": [call("b2", "browser", json!({"action": "snapshot"}))]}),
        json!({"tool_calls": [call("b3", "browser", json!({"action": "type", "uid": 3, "text": "new value"}))]}),
        json!({"tool_calls": [call("b4", "browser", json!({"action": "select_option", "uid": 4, "text": "Two"}))]}),
        json!({"tool_calls": [call("b5", "browser", json!({"action": "eval", "expression": "document.getElementById('name').value + '|' + document.getElementById('pick').value"}))]}),
        json!({"tool_calls": [call("b6", "browser", json!({"action": "wait_for", "text": "Click me", "timeout_ms": 5000}))]}),
        json!({"tool_calls": [call("b7", "browser", json!({"action": "scroll", "dy": 120}))]}),
        json!({"tool_calls": [call("b8", "browser", json!({"action": "click", "uid": "5"}))]}),
        json!({"tool_calls": [call("b9", "browser", json!({"action": "wait_for", "text": "clicked", "timeout_ms": 5000}))]}),
        json!({"tool_calls": [call("b10", "browser", json!({"action": "eval", "expression": "document.getElementById('alert').click(), 'asked'"}))]}),
        json!({"tool_calls": [call("b11", "browser", json!({"action": "pages"}))]}),
        json!({"tool_calls": [call("b12", "browser", json!({"action": "screenshot"}))]}),
        json!({"tool_calls": [call("b13", "browser", json!({"action": "refresh"}))]}),
        json!({"tool_calls": [call("b14", "browser", json!({"action": "close"}))]}),
        json!({"content": "BROWSER-OK"}),
    ]);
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
            session_dir.to_string_lossy().as_ref(),
            "--cwd",
            session_dir.to_string_lossy().as_ref(),
            "--model",
            "scripted-model",
            "--prompt",
            "browse the smoke page",
        ])
        .envs(bot::harness::profile_env(&base, Some("x"), None))
        .env("SAENGHARNESS_BROWSER_ALLOWED_DOMAINS", "127.0.0.1")
        // No `!browser` marker env: since 2026-11-15 agent `browser` always has wait_for,
        // scroll, click_at, refresh and close.
        .env(
            "SAENGHARNESS_BROWSER_ACTIVE_PORT",
            port_file.to_string_lossy().as_ref(),
        )
        .env_remove("SAENGHARNESS_AGENT_DEPTH")
        .env_remove("SAENGHARNESS_AGENT_PROFILES")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let _ = child.kill();
    let _ = child.wait();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{stdout}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(stdout.contains("BROWSER-OK"), "{stdout}");

    let bodies = bodies.lock().unwrap().clone();
    let open = text("open", &bodies, "b1");
    assert!(open.contains(&format!("Navigated to {url}")), "{open}");
    assert!(open.contains("page=t-") || open.contains("page="), "{open}");
    let snap = text("snapshot", &bodies, "b2");
    assert!(
        snap.contains("Smoke Page") && snap.contains("uid="),
        "{snap}"
    );
    let typed = text("type", &bodies, "b3");
    assert!(typed.contains("replaced"), "{typed}");
    let selected = text("select_option", &bodies, "b4");
    assert!(selected.contains("Selected"), "{selected}");
    let read_back = text("eval", &bodies, "b5");
    assert!(read_back.contains("new value|Two"), "{read_back}");
    let waited = text("wait_for text", &bodies, "b6");
    assert!(waited.contains("Found text"), "{waited}");
    let scrolled = text("scroll", &bodies, "b7");
    assert!(scrolled.contains("Scrolled by (0, 120)."), "{scrolled}");
    let clicked = text("click", &bodies, "b8");
    assert!(clicked.contains("at ("), "a real mouse click: {clicked}");
    let clicked_text = text("wait_for clicked", &bodies, "b9");
    assert!(clicked_text.contains("Found text"), "{clicked_text}");
    let asked = text("eval alert", &bodies, "b10");
    assert!(
        asked.contains("dialog alert \"hi\" auto-accepted"),
        "the alert is accepted while the eval waits: {asked}"
    );
    assert!(
        asked.ends_with("\"asked\""),
        "the eval still answers: {asked}"
    );
    let pages = text("pages", &bodies, "b11");
    assert!(
        pages.contains(&url),
        "the page is still the served one: {pages}"
    );
    let shot = text("screenshot", &bodies, "b12");
    let path = shot
        .split("Saved ")
        .nth(1)
        .and_then(|rest| rest.split(" (").next())
        .unwrap_or_default();
    assert!(Path::new(path).is_file(), "no screenshot at {path}: {shot}");
    let refreshed = text("refresh", &bodies, "b13");
    assert!(refreshed.contains("Reloaded the page."), "{refreshed}");
    let closed = text("close", &bodies, "b14");
    assert!(closed.contains("Closed "), "{closed}");
    println!(
        "browser agent drove real Chrome in {:.1} s",
        started.elapsed().as_secs_f64()
    );
}

/// Owner 2026-11-15 ("the bot opens a new tab every time"): two harness runs of one session
/// against one real headless Chrome; the second `open` lands in the first run's tab, so the
/// browser holds one page target this session opened, not two.
#[test]
#[ignore = "live: real headless Chrome, two harness runs; run with --ignored"]
fn a_second_run_of_one_session_reuses_its_tab() {
    let Some(chrome) = chrome_path() else {
        panic!("chrome.exe not found; set SAENGHARNESS_SMOKE_CHROME");
    };
    let port = serve();
    let tmp = tempfile::tempdir().unwrap();
    let profile = tmp.path().join("profile");
    let mut child = Command::new(&chrome)
        .args([
            "--headless=new",
            "--remote-debugging-port=0",
            format!("--user-data-dir={}", profile.display()).as_str(),
            "--no-first-run",
            "--no-default-browser-check",
            "about:blank",
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("Chrome spawn");
    let port_file = profile.join("DevToolsActivePort");
    let mut waited = Duration::ZERO;
    while !port_file.is_file() && waited < Duration::from_secs(30) {
        std::thread::sleep(Duration::from_millis(250));
        waited += Duration::from_millis(250);
    }
    assert!(port_file.is_file(), "Chrome never wrote DevToolsActivePort");
    std::thread::sleep(Duration::from_millis(500));
    let session_dir = tmp.path().join("session");
    std::fs::create_dir_all(&session_dir).unwrap();
    let url = format!("http://127.0.0.1:{port}/");
    let run = |label: &str| {
        let (base, bodies) = scripted_provider(vec![
            json!({"tool_calls": [call(&format!("o-{label}"), "browser", json!({"action": "open", "url": url}))]}),
            json!({"tool_calls": [call(&format!("p-{label}"), "browser", json!({"action": "pages"}))]}),
            json!({"content": "TAB-OK"}),
        ]);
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
                session_dir.to_string_lossy().as_ref(),
                "--cwd",
                session_dir.to_string_lossy().as_ref(),
                "--model",
                "scripted-model",
                "--prompt",
                label,
            ])
            .envs(bot::harness::profile_env(&base, Some("x"), None))
            .env("SAENGHARNESS_BROWSER_ALLOWED_DOMAINS", "127.0.0.1")
            .env("SAENGHARNESS_BROWSER_TRANSPORT", "cdp")
            .env(
                "SAENGHARNESS_BROWSER_ACTIVE_PORT",
                port_file.to_string_lossy().as_ref(),
            )
            .env_remove("SAENGHARNESS_BROWSER_HEADLESS_FIRST")
            .env_remove("SAENGHARNESS_AGENT_DEPTH")
            .env_remove("SAENGHARNESS_AGENT_PROFILES")
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
        assert_eq!(out.status.code(), Some(0), "{label}: {stdout}");
        let bodies = bodies.lock().unwrap().clone();
        (
            text("open", &bodies, &format!("o-{label}")),
            text("pages", &bodies, &format!("p-{label}")),
        )
    };
    let (first, _) = run("first");
    let (second, pages) = run("second");
    let _ = child.kill();
    let _ = child.wait();
    let page_of = |reply: &str| {
        reply
            .strip_prefix("page=")
            .and_then(|rest| rest.split_whitespace().next())
            .unwrap_or_default()
            .to_string()
    };
    assert!(!page_of(&first).is_empty(), "{first}");
    assert_eq!(page_of(&first), page_of(&second), "{first}\n{second}");
    let served = pages
        .lines()
        .filter(|line| !line.starts_with("page=") && line.contains(&url))
        .count();
    assert_eq!(served, 1, "one tab on the served page: {pages}");
    println!("second run reused tab {}", page_of(&second));
}

/// Owner 2026-11-15 ("the Allow dialog every time; I only want to type !browser"):
/// `[browser] own_chrome`. Two real harness runs through the bot's own runner (`run_cli`, its
/// Win32 job per run, as a bot turn): run 1 starts the bot's Chrome on its own profile (never
/// the owner's port: a decoy port file that nothing may connect to), run 1 exits, the Chrome
/// lives on, run 2 lands on that same Chrome (same port) and the same tab.
#[test]
#[ignore = "live: real Chrome + two harness runs through run_cli; run with --ignored"]
fn own_chrome_outlives_the_turn_and_never_touches_the_owners_chrome() {
    use bot::kill_job::JobProcs;
    use bot::runner::{NoHooks, RunLimits, RunSpec, cli_env, run_cli};
    use common::process::{Program, ProgramInputs};
    let Some(chrome) = chrome_path() else {
        panic!("chrome.exe not found; set SAENGHARNESS_SMOKE_CHROME");
    };
    let port = serve();
    let tmp = tempfile::tempdir().unwrap();
    let profile = tmp.path().join("bot-profile");
    // The owner's Chrome stand-in: a listener that counts connections.
    let decoy = TcpListener::bind("127.0.0.1:0").unwrap();
    let decoy_port = decoy.local_addr().unwrap().port();
    decoy.set_nonblocking(true).unwrap();
    let owner_file = tmp.path().join("DevToolsActivePort");
    std::fs::write(
        &owner_file,
        format!("{decoy_port}\n/devtools/browser/owner\n"),
    )
    .unwrap();
    let session_dir = tmp.path().join("session");
    std::fs::create_dir_all(&session_dir).unwrap();
    let url = format!("http://127.0.0.1:{port}/");
    let run = |label: &str| {
        let (base, bodies) = scripted_provider(vec![
            json!({"tool_calls": [call(&format!("o-{label}"), "browser", json!({"action": "open", "url": url}))]}),
            json!({"tool_calls": [call(&format!("p-{label}"), "browser", json!({"action": "pages"}))]}),
            json!({"content": "OWN-OK"}),
        ]);
        let mut extra = bot::harness::profile_env(&base, Some("x"), None);
        for (k, v) in [
            (
                "SAENGHARNESS_BROWSER_ALLOWED_DOMAINS",
                "127.0.0.1".to_string(),
            ),
            ("SAENGHARNESS_BROWSER_TRANSPORT", "cdp".to_string()),
            ("SAENGHARNESS_BROWSER_OWN", "1".to_string()),
            ("SAENGHARNESS_BROWSER_HEADLESS", "1".to_string()),
            ("SAENGHARNESS_BROWSER_CHROME", chrome.clone()),
            (
                "SAENGHARNESS_BROWSER_PROFILE",
                profile.to_string_lossy().into_owned(),
            ),
            (
                "SAENGHARNESS_BROWSER_ACTIVE_PORT",
                owner_file.to_string_lossy().into_owned(),
            ),
        ] {
            extra.push((k.to_string(), v));
        }
        let base_env = std::env::vars().filter(|(k, _)| {
            !matches!(
                k.as_str(),
                "SAENGHARNESS_BROWSER_HEADLESS_FIRST"
                    | "SAENGHARNESS_AGENT_DEPTH"
                    | "SAENGHARNESS_AGENT_PROFILES"
            )
        });
        let spec = RunSpec {
            program: Program::SelfExe,
            inputs: ProgramInputs {
                self_exe: Some(env!("CARGO_BIN_EXE_saengharness").to_string()),
                ..ProgramInputs::default()
            },
            args: [
                "harness",
                "run",
                "--headless",
                "--json",
                "--agent",
                "browser",
                "--session-id",
                "main",
                "--model",
                "scripted-model",
                "--prompt",
                label,
            ]
            .into_iter()
            .map(String::from)
            .chain([
                "--session-dir".into(),
                session_dir.to_string_lossy().into_owned(),
                "--cwd".into(),
                session_dir.to_string_lossy().into_owned(),
            ])
            .collect(),
            cwd: session_dir.clone(),
            env: cli_env(base_env, &extra, "", false),
            stdin: None,
            job_id: Some(format!("own-{label}")),
            log_tag: format!(".{label}"),
            display_name: "Anvil".into(),
            cli_path: String::new(),
            install_hint: None,
            show_tool_consoles: false,
            kill_on_degenerate: false,
            limits: RunLimits {
                poll: Duration::from_millis(200),
                finish_grace: Duration::from_secs(5),
            },
        };
        let started = Instant::now();
        let out = run_cli(spec, &JobProcs::default(), &mut NoHooks).expect("run");
        assert_eq!(out.code, Some(0), "{label}: {}\n{}", out.stdout, out.stderr);
        let bodies = bodies.lock().unwrap().clone();
        println!("{label}: {} ms", started.elapsed().as_millis());
        (
            text("open", &bodies, &format!("o-{label}")),
            text("pages", &bodies, &format!("p-{label}")),
        )
    };
    let chrome_port = || {
        std::fs::read_to_string(profile.join("DevToolsActivePort"))
            .ok()
            .and_then(|t| t.lines().next().map(str::to_string))
            .unwrap_or_default()
    };
    let (first, _) = run("first");
    let port_one = chrome_port();
    std::thread::sleep(Duration::from_secs(1));
    let alive =
        std::net::TcpStream::connect(("127.0.0.1", port_one.parse::<u16>().unwrap())).is_ok();
    let (second, pages) = run("second");
    let port_two = chrome_port();
    // Close the bot's Chrome the smoke started (the bot leaves it running on purpose).
    let _ = Command::new("powershell")
        .args([
            "-NoProfile",
            "-Command",
            &format!(
                "Get-CimInstance Win32_Process -Filter \"Name='chrome.exe'\" | Where-Object {{ $_.CommandLine -like '*{}*' }} | ForEach-Object {{ Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }}",
                profile.display()
            ),
        ])
        .output();
    let touched = decoy.accept().is_ok();
    let page_of = |reply: &str| {
        reply
            .strip_prefix("page=")
            .and_then(|rest| rest.split_whitespace().next())
            .unwrap_or_default()
            .to_string()
    };
    assert!(alive, "the bot's Chrome died with run 1's job");
    assert!(
        !port_one.is_empty() && port_one == port_two,
        "one Chrome: {port_one} vs {port_two}"
    );
    assert!(!page_of(&first).is_empty(), "{first}");
    assert_eq!(page_of(&first), page_of(&second), "{first}\n{second}");
    assert!(pages.contains(&url), "{pages}");
    assert!(!touched, "the owner's Chrome port was connected to");
    println!(
        "own Chrome on port {port_one} served both runs, tab {}",
        page_of(&second)
    );
}
