//! Live smoke (docs/browser.md#download, docs/smoke-checks.md S11.95/S11.96): the `browser` tool's
//! `download` action saves a real file into a folder the caller names, under the page's own
//! file name, never over an existing file.
//! - CDP: a real headless Chrome (throwaway profile) clicks a link served from `127.0.0.1` whose
//!   reply is `Content-Disposition: attachment; filename="report.bin"`.
//! - bsk: the same page in the owner's real Chrome over the bsk CLI + daemon + extension; skips
//!   (prints why) when no browser is connected.
//!
//! Unverified here: a cross-origin or JS-generated download, and a download that needs a login.
//! Run: `cargo test --test all smoke_browser_download:: -- --ignored --nocapture`.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::smoke_harness_background::{call, scripted_provider, tool_result};

const BODY: &[u8] = b"saengharness-download-smoke";
const PAGE: &str = "<!doctype html><html><head><title>Download Page</title></head><body>\
<a id=\"dl\" href=\"/file\">Get the report</a></body></html>";

/// Serves the page on `/` and the attachment on `/file` until the test ends; returns the port.
fn serve() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut scratch = [0u8; 2048];
            let n = stream.read(&mut scratch).unwrap_or(0);
            let head = String::from_utf8_lossy(&scratch[..n]);
            let reply: Vec<u8> = if head.starts_with("GET /file") {
                let mut r = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Disposition: attachment; filename=\"report.bin\"\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    BODY.len()
                )
                .into_bytes();
                r.extend_from_slice(BODY);
                r
            } else {
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{PAGE}",
                    PAGE.len()
                )
                .into_bytes()
            };
            let _ = stream.write_all(&reply);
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

fn bsk_path() -> Option<String> {
    let home = std::env::var("USERPROFILE")
        .or_else(|_| std::env::var("HOME"))
        .ok()?;
    ["bsk.exe", "bsk"]
        .iter()
        .map(|n| Path::new(&home).join(".local").join("bin").join(n))
        .find(|p| p.is_file())
        .map(|p| p.to_string_lossy().into_owned())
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

/// Runs agent `browser` over the scripted provider: open, snapshot, download `uid` into `dir`
/// twice (the second lands as `report (1).bin`). Returns the tool replies.
fn run_agent(url: &str, uid: &str, dir: &Path, env: &[(&str, String)]) -> Vec<Value> {
    let session_dir = dir.parent().unwrap().join("session");
    std::fs::create_dir_all(&session_dir).unwrap();
    let dl = json!({"action": "download", "uid": uid, "dir": dir.to_string_lossy()});
    let (base, bodies) = scripted_provider(vec![
        json!({"tool_calls": [call("d1", "browser", json!({"action": "open", "url": url}))]}),
        json!({"tool_calls": [call("d2", "browser", json!({"action": "snapshot"}))]}),
        json!({"tool_calls": [call("d3", "browser", dl.clone())]}),
        json!({"tool_calls": [call("d4", "browser", dl)]}),
        json!({"content": "DOWNLOAD-OK"}),
    ]);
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
        "download the report into the folder",
    ])
    .envs(bot::harness::profile_env(&base, Some("x"), None))
    .env("SAENGHARNESS_BROWSER_ALLOWED_DOMAINS", "127.0.0.1")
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
    assert!(stdout.contains("DOWNLOAD-OK"), "{stdout}");
    bodies.lock().unwrap().clone()
}

/// The two downloads landed in `dir` as `report.bin` and `report (1).bin`, nothing else.
fn assert_saved(bodies: &[Value], dir: &Path) {
    let first = dir.join("report.bin");
    let second = dir.join("report (1).bin");
    let d3 = text(bodies, "d3");
    assert!(
        d3.contains(&format!("Downloaded {}", first.display())),
        "{d3}"
    );
    let d4 = text(bodies, "d4");
    assert!(
        d4.contains(&format!("Downloaded {}", second.display())),
        "{d4}"
    );
    assert_eq!(std::fs::read(&first).unwrap(), BODY);
    assert_eq!(std::fs::read(&second).unwrap(), BODY);
    let names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names.len(), 2, "only the two files: {names:?}");
}

#[test]
#[ignore = "live: real headless Chrome; run with --ignored"]
fn download_saves_into_the_named_folder_over_cdp() {
    let started = Instant::now();
    let chrome = chrome_path().expect("chrome.exe not found; set SAENGHARNESS_SMOKE_CHROME");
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
    let deadline = Instant::now() + Duration::from_secs(30);
    while !port_file.is_file() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(250));
    }
    assert!(port_file.is_file(), "Chrome never wrote DevToolsActivePort");
    std::thread::sleep(Duration::from_millis(500));

    // A folder that does not exist yet, with a space: the tool creates it.
    let dir = tmp.path().join("My Games");
    let url = format!("http://127.0.0.1:{port}/");
    // uid 2 = the link (uid 1 = the root web area named "Download Page").
    let bodies = run_agent(
        &url,
        "2",
        &dir,
        &[
            ("SAENGHARNESS_BROWSER_TRANSPORT", "cdp".into()),
            (
                "SAENGHARNESS_BROWSER_ACTIVE_PORT",
                port_file.to_string_lossy().into_owned(),
            ),
        ],
    );
    let _ = child.kill();
    let _ = child.wait();
    let snap = text(&bodies, "d2");
    assert!(snap.contains("uid=2 link \"Get the report\""), "{snap}");
    assert_saved(&bodies, &dir);
    println!(
        "cdp download smoke in {:.1} s",
        started.elapsed().as_secs_f64()
    );
}

#[test]
#[ignore = "live: needs the bsk CLI + daemon + extension; run with --ignored"]
fn download_saves_into_the_named_folder_over_bsk() {
    let started = Instant::now();
    let Some(bsk) = bsk_path() else {
        println!("skip: no bsk CLI on this machine");
        return;
    };
    let status = Command::new(&bsk)
        .args(["status", "--json"])
        .env("BSK_AUTO_START", "0")
        .output();
    if !status.is_ok_and(|o| String::from_utf8_lossy(&o.stdout).contains("instance_id")) {
        println!("skip: bsk daemon has no connected browser (`bsk daemon start` + the extension)");
        return;
    }
    let port = serve();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("My Games");
    let url = format!("http://127.0.0.1:{port}/");
    let bodies = run_agent(
        &url,
        "#dl",
        &dir,
        &[
            ("SAENGHARNESS_BROWSER_TRANSPORT", "bsk".into()),
            ("SAENGHARNESS_BROWSER_BSK", bsk),
        ],
    );
    assert_saved(&bodies, &dir);
    println!(
        "bsk download smoke in {:.1} s",
        started.elapsed().as_secs_f64()
    );
}
