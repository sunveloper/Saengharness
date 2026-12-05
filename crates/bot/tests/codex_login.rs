//! `!codex login` / `!codex logout` against scripted processes only (never a real sign-in): the
//! app-server device flow (URL + code posted, `account/login/completed`, timeout ->
//! `account/login/cancel`) and the `codex login --device-auth` fallback scrape.

use bot::agy::acp::{Conn, Launch, Spawn};
use bot::codex::login::{CLI_LOGIN_ARGS, LOGOUT_ARGS, Login, Waits, prompt_text};
use bot::grok::login::DeviceCode;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

fn launch() -> Launch {
    Launch {
        inputs: Default::default(),
        args: vec!["ignored".into()],
        cwd: PathBuf::from("."),
        env: Vec::new(),
        show_tool_consoles: false,
        job_id: Some("job".into()),
    }
}

fn waits(exit_ms: u64) -> Waits {
    Waits {
        prompt: Duration::from_secs(5),
        exit: Duration::from_millis(exit_ms),
        poll: Duration::from_millis(50),
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    /// `account/login/completed {success: true}` right after the start answer.
    Completes,
    /// Never completes; `account/read` answers no account.
    Hangs,
    /// `account/login/start` is not served (`-32601`).
    NotServed,
}

#[derive(Default)]
struct Seen {
    launches: Vec<Vec<String>>,
    requests: Vec<Value>,
}

/// One spawn: an app-server for `args` ending in `app-server`, else the fallback CLI that prints
/// a device prompt and exits 0.
fn fake(mode: Mode, seen: Arc<Mutex<Seen>>) -> Arc<Spawn> {
    Arc::new(move |launch, _procs| {
        seen.lock().unwrap().launches.push(launch.args.clone());
        let (client_in, mut to_client) = std::io::pipe()?;
        if launch.args.last().map(String::as_str) != Some("app-server") {
            write!(
                to_client,
                "Follow these steps to sign in:\n1. Open https://auth.example.com/codex/device\n2. Enter this one-time code ABCD-1234\n"
            )
            .unwrap();
            let keep = Arc::new(Mutex::new(Some(to_client)));
            let closer = keep.clone();
            return Ok(Conn {
                reader: Box::new(BufReader::new(client_in)),
                writer: Box::new(std::io::sink()),
                pid: None,
                stderr: Arc::new(Mutex::new(String::new())),
                wait: Box::new(|_| Some(0)),
                kill: Box::new(move || {
                    closer.lock().unwrap().take();
                }),
            });
        }
        let (server_in, client_out) = std::io::pipe()?;
        let seen = seen.clone();
        std::thread::spawn(move || {
            let mut send = |v: Value| {
                // silent-ok: the client may have closed already
                let _ = writeln!(to_client, "{v}");
            };
            for line in BufReader::new(server_in).lines() {
                let Ok(line) = line else { return };
                let req: Value = serde_json::from_str(&line).unwrap();
                seen.lock().unwrap().requests.push(req.clone());
                let Some(id) = req.get("id").cloned() else {
                    continue;
                };
                match req["method"].as_str().unwrap() {
                    "initialize" => send(json!({"id": id, "result": {"userAgent": "codex"}})),
                    "account/login/start" if mode == Mode::NotServed => send(
                        json!({"id": id, "error": {"code": -32601, "message": "Method not found"}}),
                    ),
                    "account/login/start" => {
                        send(json!({"id": id, "result": {"type": "chatgptDeviceCode",
                            "loginId": "login-1", "userCode": "WXYZ-9876",
                            "verificationUrl": "https://auth.example.com/codex/device"}}));
                        if mode == Mode::Completes {
                            send(json!({"method": "account/login/completed",
                                "params": {"loginId": "login-1", "success": true, "error": null}}));
                        }
                    }
                    "account/read" => send(
                        json!({"id": id, "result": {"account": null, "requiresOpenaiAuth": true}}),
                    ),
                    "account/login/cancel" => {
                        send(json!({"id": id, "result": {"status": "canceled"}}))
                    }
                    _ => send(json!({"id": id, "error": {"code": -32601, "message": "nope"}})),
                }
            }
        });
        Ok(Conn {
            reader: Box::new(BufReader::new(client_in)),
            writer: Box::new(client_out),
            pid: None,
            stderr: Arc::new(Mutex::new(String::new())),
            wait: Box::new(|_| Some(0)),
            kill: Box::new(|| {}),
        })
    })
}

fn methods(seen: &Arc<Mutex<Seen>>) -> Vec<String> {
    seen.lock()
        .unwrap()
        .requests
        .iter()
        .map(|r| r["method"].as_str().unwrap().to_owned())
        .collect()
}

/// The device code is posted from `account/login/start`; `account/login/completed` is the
/// verdict. `-c` overrides go before `app-server`.
#[test]
fn codex_login_posts_the_device_code_and_completes() {
    let seen = Arc::new(Mutex::new(Seen::default()));
    let login = Login::new(
        launch(),
        vec!["cli_auth_credentials_store=\"file\"".into()],
        fake(Mode::Completes, seen.clone()),
        waits(5_000),
    );
    let (device, verdict) = login.start().unwrap();
    assert_eq!(
        device,
        DeviceCode {
            url: "https://auth.example.com/codex/device".into(),
            code: Some("WXYZ-9876".into()),
        }
    );
    let text = prompt_text(&device);
    assert!(
        text.contains("`WXYZ-9876`") && text.contains("<https://auth.example.com/codex/device>")
    );
    assert_eq!(
        verdict.recv_timeout(Duration::from_secs(5)).unwrap(),
        Ok(())
    );
    let s = seen.lock().unwrap();
    assert_eq!(
        s.launches[0],
        ["-c", "cli_auth_credentials_store=\"file\"", "app-server"]
    );
    let start = s
        .requests
        .iter()
        .find(|r| r["method"] == "account/login/start")
        .unwrap();
    assert_eq!(start["params"]["type"], "chatgptDeviceCode");
}

/// No completion within `CODEX_LOGIN_TIMEOUT_S`: `account/read` was polled, then
/// `account/login/cancel {loginId}`; the verdict names the setting.
#[test]
fn codex_login_timeout_cancels_the_login() {
    let seen = Arc::new(Mutex::new(Seen::default()));
    let login = Login::new(
        launch(),
        Vec::new(),
        fake(Mode::Hangs, seen.clone()),
        waits(300),
    );
    let (_device, verdict) = login.start().unwrap();
    let text = verdict
        .recv_timeout(Duration::from_secs(5))
        .unwrap()
        .unwrap_err();
    assert!(
        text.starts_with("❌") && text.contains("CODEX_LOGIN_TIMEOUT_S"),
        "{text}"
    );
    let m = methods(&seen);
    assert!(m.contains(&"account/read".to_owned()), "{m:?}");
    let cancel = seen
        .lock()
        .unwrap()
        .requests
        .iter()
        .find(|r| r["method"] == "account/login/cancel")
        .cloned()
        .expect("cancel sent");
    assert_eq!(cancel["params"]["loginId"], "login-1");
}

/// A server without `account/login/start` falls back to `codex login --device-auth` and scrapes
/// URL + code from its output; exit 0 = signed in.
#[test]
fn codex_login_falls_back_to_the_cli_and_scrapes_the_code() {
    let seen = Arc::new(Mutex::new(Seen::default()));
    let login = Login::new(
        launch(),
        Vec::new(),
        fake(Mode::NotServed, seen.clone()),
        waits(5_000),
    );
    let (device, verdict) = login.start().unwrap();
    assert_eq!(device.url, "https://auth.example.com/codex/device");
    assert_eq!(device.code.as_deref(), Some("ABCD-1234"));
    assert_eq!(
        verdict.recv_timeout(Duration::from_secs(5)).unwrap(),
        Ok(())
    );
    assert_eq!(seen.lock().unwrap().launches[1], CLI_LOGIN_ARGS);
}

/// `!codex logout` runs `codex logout` (exit 0 = signed out).
#[test]
fn codex_logout_runs_the_cli() {
    let seen = Arc::new(Mutex::new(Seen::default()));
    let login = Login::new(
        launch(),
        Vec::new(),
        fake(Mode::Completes, seen.clone()),
        waits(1_000),
    );
    assert_eq!(login.logout(), Ok(()));
    assert_eq!(seen.lock().unwrap().launches[0], LOGOUT_ARGS);
}
