//! Live smoke S11.166 (docs/browser.md#moli, docs/smoke-checks.md; owner gate B 2026-11-14): the
//! pinned Moli build from real GitHub into a temp dir, then a real `--lite` turn on it.
//! 1. The real pin downloads, its sha256 matches, `moli.exe` lands from the versioned zip folder
//!    and answers `moli <MOLI_PIN.version>`.
//! 2. The `!browser install moli` card for that target is posted to the Discord test channel,
//!    read back (text + both `:moli` buttons) and deleted.
//! 3. The real `saengharness harness run` (agent `browser`, scripted provider, `SAENGHARNESS_BROWSER_LITE=1`
//!    over `transport = auto`) starts that Moli on a free port, opens a local page, snapshots it,
//!    `click_at` a button by viewport point (needs real layout), waits for text added after load
//!    (the `textContent` fix); the tool stops the Moli it started.
//!
//! 4. `a_real_model_starts_headless_and_switches_to_chrome_at_a_wall`: real DeepSeek, `headless_first`,
//!    a sign-in wall on Moli -> the model calls `switch chrome` and reads the page on Chrome.
//!
//! Unverified: a real client click on ✅ (unit-tested), a login (Moli has no cookies), anti-bot
//! pages, `download` (passed in the spike, docs/spikes.md; its uid is only known after a snapshot). Needs network + `.dev/config.toml` (Discord test channel); Windows x64 only.
//! Run: `cargo test --test all smoke_browser_moli:: -- --ignored --nocapture`.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use bot::bsk_setup;
use common::browser_status::{MOLI_PIN, Tool, version_number};
use serde_json::{Value, json};

use crate::smoke_bsk_install::post_and_read;
use crate::smoke_harness_background::{call, scripted_provider, tool_result};

const BODY: &[u8] = b"saengharness-moli-smoke";
const PAGE: &str = "<!doctype html><html><head><title>Moli Smoke</title></head><body>\
<button id=\"b\" style=\"position:absolute;left:20px;top:20px;width:200px;height:60px\" \
onclick=\"document.title='clicked'\">Press</button>\
<a id=\"dl\" href=\"/file\" style=\"position:absolute;left:20px;top:120px\">Get the report</a>\
<script>setTimeout(function(){var p=document.createElement('p');p.textContent='Late text';\
document.body.appendChild(p)},300)</script></body></html>";

/// Serves the page on `/` and an attachment on `/file` until the test ends; returns the port.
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

fn free_port() -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    l.local_addr().unwrap().port()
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

#[test]
#[ignore = "live: GitHub download + real Moli + real harness + Discord test channel; run with --ignored"]
fn the_pinned_moli_installs_and_a_lite_turn_runs_on_it() {
    if !cfg!(all(windows, target_arch = "x86_64")) {
        println!("skip: the Moli pin is Windows x64 only");
        return;
    }
    let started = Instant::now();
    assert_eq!(
        bot::harness::BROWSER_MOLI_ENV,
        harness::tools::browser::MOLI_ENV
    );
    assert_eq!(
        bot::harness::BROWSER_MOLI_PORT_ENV,
        harness::tools::browser::MOLI_PORT_ENV
    );
    let tmp = tempfile::tempdir().unwrap();
    let target = tmp.path().join("Moli").join("bin").join("moli.exe");
    let rt = tokio::runtime::Runtime::new().unwrap();

    // 1. The real pin.
    let done = rt
        .block_on(bsk_setup::install(
            &reqwest::Client::new(),
            &MOLI_PIN,
            target.clone(),
        ))
        .expect("install moli");
    println!(
        "--- installed: {done:?} in {:.1}s",
        started.elapsed().as_secs_f64()
    );
    assert_eq!(version_number(&done.version), MOLI_PIN.version);
    assert_eq!(done.previous, None);
    assert_eq!(
        Tool::Moli.version(&target).as_deref().map(version_number),
        Some(MOLI_PIN.version)
    );

    // 2. The card through real Discord (test channel), read back, deleted.
    let card = bsk_setup::card(&MOLI_PIN, &target, None, "smoke: moli");
    let read = rt.block_on(post_and_read(card.clone()));
    println!("--- read back: {}", read.0);
    assert_eq!(read.0, card.content);
    assert_eq!(
        read.1,
        ["saengharness:bsk:ok:moli", "saengharness:bsk:no:moli"]
    );

    // 3. A `--lite` turn on the installed Moli.
    let site = serve();
    let moli_port = free_port();
    let url = format!("http://127.0.0.1:{site}/");
    let session_dir = tmp.path().join("session");
    std::fs::create_dir_all(&session_dir).unwrap();
    let steps = [
        call("m1", "browser", json!({"action": "open", "url": url})),
        call("m2", "browser", json!({"action": "snapshot"})),
        call(
            "m3",
            "browser",
            json!({"action": "click_at", "x": 120, "y": 50}),
        ),
        call(
            "m4",
            "browser",
            json!({"action": "eval", "expression": "document.title"}),
        ),
        call(
            "m5",
            "browser",
            json!({"action": "wait_for", "text": "Late text", "timeout_ms": 5000}),
        ),
        call("m6", "browser", json!({"action": "snapshot"})),
    ];
    let mut script: Vec<Value> = steps
        .into_iter()
        .map(|c| json!({"tool_calls": [c]}))
        .collect();
    script.push(json!({"content": "MOLI-OK"}));
    let (base, bodies) = scripted_provider(script);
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
            "read the local page",
        ])
        .envs(bot::harness::profile_env(&base, Some("x"), None))
        .env("SAENGHARNESS_BROWSER_ALLOWED_DOMAINS", "127.0.0.1")
        .env("SAENGHARNESS_BROWSER_TRANSPORT", "auto")
        .env("SAENGHARNESS_BROWSER_LITE", "1")
        .env("SAENGHARNESS_BROWSER_MOLI", &target)
        .env("SAENGHARNESS_BROWSER_MOLI_PORT", moli_port.to_string())
        .env("SAENGHARNESS_BROWSER_ACTIVE_PORT", "C:/nonexistent/none")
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
    assert!(stdout.contains("MOLI-OK"), "{stdout}");
    let bodies = bodies.lock().unwrap().clone();
    let m1 = text(&bodies, "m1");
    assert!(m1.contains("via moli"), "{m1}");
    assert!(m1.contains(&format!("Navigated to {url}")), "{m1}");
    assert!(text(&bodies, "m2").contains("Press"));
    let m3 = text(&bodies, "m3");
    assert!(!m3.contains("cannot do"), "{m3}");
    assert!(
        text(&bodies, "m4").contains("clicked"),
        "click_at hit the button"
    );
    assert!(text(&bodies, "m5").contains("Late text"));
    assert!(text(&bodies, "m6").contains("Get the report"));
    // The tool stopped the Moli it started.
    std::thread::sleep(Duration::from_millis(1500));
    assert!(
        std::net::TcpStream::connect_timeout(
            &format!("127.0.0.1:{moli_port}").parse().unwrap(),
            Duration::from_millis(500)
        )
        .is_err(),
        "moli still listening after the turn"
    );
    println!("--- total {:.1}s", started.elapsed().as_secs_f64());
}

/// A page that walls off anything but a real Chrome (`HeadlessChrome` or `Chrome/` UA without
/// Moli's marker), standing in for a site headless cannot use (login / bot check).
fn serve_walled() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut scratch = [0u8; 4096];
            let n = stream.read(&mut scratch).unwrap_or(0);
            let head = String::from_utf8_lossy(&scratch[..n]).to_ascii_lowercase();
            // Moli says plain `Chrome/156`; the launched Chrome says `HeadlessChrome` (2026-11-14).
            let real_chrome = head.contains("headlesschrome/");
            let page = if real_chrome {
                "<!doctype html><title>Members</title><h1>Secret word: PELICAN-42</h1>"
            } else {
                "<!doctype html><title>Sign in</title><h1>Login required: please sign in with your account to continue.</h1>"
            };
            let reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{page}",
                page.len()
            );
            let _ = stream.write_all(reply.as_bytes());
        }
    });
    port
}

/// Owner 2026-11-14 (headless first, Chrome when needed): a real DeepSeek browser agent with
/// `headless_first` on starts on the installed Moli, meets a sign-in wall, calls
/// `switch {engine: "chrome"}` itself, reopens the url on a launched headless Chrome and reads
/// the word. Skips without Chrome or an installed Moli (`!browser install moli`).
#[test]
#[ignore = "live: DeepSeek + real Moli + real Chrome; run with --ignored"]
fn a_real_model_starts_headless_and_switches_to_chrome_at_a_wall() {
    let chrome = [
        r"C:\Program Files\Google\Chrome\Application\chrome.exe",
        r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe",
    ]
    .into_iter()
    .find(|p| std::path::Path::new(p).is_file());
    let Some(chrome) = chrome else {
        println!("skip: no Chrome");
        return;
    };
    let moli = std::env::var("SAENGHARNESS_SMOKE_MOLI")
        .ok()
        .map(std::path::PathBuf::from)
        .or_else(|| common::browser_status::find_moli(""))
        .filter(|p| p.is_file());
    let Some(moli) = moli else {
        println!("skip: no Moli (set SAENGHARNESS_SMOKE_MOLI or `!browser install moli`)");
        return;
    };
    let started = Instant::now();
    let site = serve_walled();
    let url = format!("http://127.0.0.1:{site}/");
    let tmp = tempfile::tempdir().unwrap();
    let session = tmp.path().join("session");
    std::fs::create_dir_all(&session).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_saengharness"))
        .args([
            "harness",
            "run",
            "--headless",
            "--json",
            "--agent",
            "browser",
        ])
        .args(["--session-id", "main", "--force-new", "--session-dir"])
        .arg(&session)
        .arg("--cwd")
        .arg(&session)
        .arg("--prompt")
        .arg(format!(
            "Open {url} and tell me the secret word shown on the page."
        ))
        .args(["--model", crate::dev_keys::LIVE_MODEL])
        .envs(crate::dev_keys::live_env())
        .env("SAENGHARNESS_BROWSER_ALLOWED_DOMAINS", "127.0.0.1")
        .env("SAENGHARNESS_BROWSER_TRANSPORT", "auto")
        .env("SAENGHARNESS_BROWSER_HEADLESS_FIRST", "1")
        .env("SAENGHARNESS_BROWSER_MOLI", &moli)
        .env("SAENGHARNESS_BROWSER_MOLI_PORT", free_port().to_string())
        .env("SAENGHARNESS_BROWSER_BSK", tmp.path().join("no-bsk.exe"))
        .env("SAENGHARNESS_BROWSER_LAUNCH", "1")
        .env("SAENGHARNESS_BROWSER_HEADLESS", "1")
        .env("SAENGHARNESS_BROWSER_CHROME", chrome)
        .env("SAENGHARNESS_BROWSER_PROFILE", tmp.path().join("profile"))
        .env("SAENGHARNESS_BROWSER_ACTIVE_PORT", tmp.path().join("none"))
        .env_remove("SAENGHARNESS_BROWSER_LITE")
        .env_remove("SAENGHARNESS_AGENT_DEPTH")
        .env_remove("SAENGHARNESS_AGENT_PROFILES")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let results: Vec<&str> = stdout
        .lines()
        .filter(|l| l.contains("\"tool_result\""))
        .collect();
    for r in &results {
        println!("--- {}", r.chars().take(300).collect::<String>());
    }
    println!("--- {:.1}s {}", started.elapsed().as_secs_f64(), out.status);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let first_moli = results.iter().position(|r| r.contains("via moli"));
    let switched = results
        .iter()
        .position(|r| r.contains("Switched from moli to cdp"));
    let read = results
        .iter()
        .position(|r| r.contains("via cdp") && r.contains("PELICAN-42"));
    assert!(first_moli.is_some(), "never started on Moli: {results:?}");
    assert!(switched.is_some(), "the model never switched: {results:?}");
    assert!(
        first_moli < switched && switched < read,
        "order moli -> switch -> chrome read: {results:?}"
    );
    assert!(stdout.contains("PELICAN-42"), "answer lacks the word");
}

/// Owner 2026-11-15 ("I only want to type !browser"): `!browser`'s own install path, no card.
/// A `headless_first` setup with no Moli at its path reports it missing, `approve` installs
/// the real pin (sha256 checked) and answers the result line, and then nothing is missing.
#[test]
#[ignore = "live: GitHub download of the Moli pin; run with --ignored"]
fn browser_installs_a_missing_moli_by_itself() {
    if !cfg!(all(windows, target_arch = "x86_64")) {
        println!("skip: the Moli pin is Windows x64 only");
        return;
    }
    let started = Instant::now();
    let tmp = tempfile::tempdir().unwrap();
    let target = tmp.path().join("Moli").join("bin").join("moli.exe");
    let setup = bsk_setup::Setup {
        pin: Err("bsk not used here".into()),
        moli_pin: Ok(&MOLI_PIN),
        inputs: common::browser_status::Inputs {
            transport: "auto".into(),
            headless_first: true,
            moli_path: target.to_string_lossy().into_owned(),
            ..Default::default()
        },
        http: reqwest::Client::new(),
        daemon: None,
    };
    assert!(setup.moli_missing(false), "no Moli yet");
    let line = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(setup.approve(Tool::Moli));
    println!("--- {line} in {:.1}s", started.elapsed().as_secs_f64());
    assert!(line.starts_with("✅"), "{line}");
    assert!(line.contains(MOLI_PIN.version), "{line}");
    assert!(!setup.moli_missing(false), "installed now");
    assert!(
        !setup.moli_missing(true),
        "a --lite turn needs nothing either"
    );
}

/// S11.189, owner gate A 2026-11-18 (job 5640521d): the boot path `install_moli_if_missing`
/// installs the real pin when a `headless_first` turn would need it, then has nothing to do.
#[test]
#[ignore = "live: GitHub download of the Moli pin; run with --ignored"]
fn boot_installs_a_missing_moli_once() {
    if !cfg!(all(windows, target_arch = "x86_64")) {
        println!("skip: the Moli pin is Windows x64 only");
        return;
    }
    let started = Instant::now();
    let tmp = tempfile::tempdir().unwrap();
    let target = tmp.path().join("Moli").join("bin").join("moli.exe");
    let setup = bsk_setup::Setup {
        pin: Err("bsk not used here".into()),
        moli_pin: Ok(&MOLI_PIN),
        inputs: common::browser_status::Inputs {
            transport: "auto".into(),
            headless_first: true,
            moli_path: target.to_string_lossy().into_owned(),
            ..Default::default()
        },
        http: reqwest::Client::new(),
        daemon: None,
    };
    let rt = tokio::runtime::Runtime::new().unwrap();
    let line = rt
        .block_on(setup.install_moli_if_missing())
        .expect("missing at first boot");
    println!("--- {line} in {:.1}s", started.elapsed().as_secs_f64());
    assert!(line.starts_with("✅"), "{line}");
    assert!(line.contains(MOLI_PIN.version), "{line}");
    assert!(target.is_file(), "moli.exe in place");
    assert_eq!(
        rt.block_on(setup.install_moli_if_missing()),
        None,
        "second boot"
    );
}
