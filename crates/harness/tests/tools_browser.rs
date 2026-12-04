//! browser tool, step 1: `DevToolsActivePort` -> CDP websocket URL; step 2 (B2): the CDP client
//! against a fake DevTools endpoint. Chrome writes the file in its user-data dir when remote
//! debugging is on: line 1 = port, line 2 = browser target path. Rules: docs/browser.md.

use base64::Engine;
use futures_util::{SinkExt, StreamExt};
use harness::tools::browser::{
    CALL_TIMEOUT, Cdp, active_port_ws_url, dialog_event, key_code, key_spec, snapshot_lines,
    wait_for_js,
};
use serde_json::{Value, json};
use std::path::Path;
use std::time::Duration;
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message;

#[test]
fn a_good_file_gives_the_loopback_websocket_url() {
    let url = active_port_ws_url("9222\n/devtools/browser/4bf6cf47-d753\n").unwrap();
    assert_eq!(url, "ws://127.0.0.1:9222/devtools/browser/4bf6cf47-d753");
}

#[test]
fn crlf_and_blank_lines_are_tolerated() {
    let url = active_port_ws_url("\r\n 9222 \r\n\r\n/devtools/browser/x\r\n").unwrap();
    assert_eq!(url, "ws://127.0.0.1:9222/devtools/browser/x");
}

#[test]
fn a_bad_port_is_rejected_with_the_value() {
    for port in ["0", "65536", "abc", "-1"] {
        let err = active_port_ws_url(&format!("{port}\n/devtools/browser/x")).unwrap_err();
        assert!(err.contains(&format!("'{port}'")), "{port}: {err}");
    }
}

#[test]
fn a_missing_or_relative_path_is_rejected() {
    for text in ["", "9222", "9222\n", "9222\ndevtools/browser/x"] {
        assert!(active_port_ws_url(text).is_err(), "{text:?} should fail");
    }
}

// ── B2: the CDP client against a fake DevTools endpoint ────────────────────

/// Accepts one ws client and answers every command by `method`, recording the methods seen
/// (and every frame sent): `Never.answer` = silence, `Fail.now` = a CDP error,
/// `Target.attachToTarget` = `sess-1`, `Target.createTarget` = `t-2`,
/// `Target.getTargetInfo` = the current page, `Page.navigate` / `Page.reload` = a reply then a
/// load event, `Runtime.callFunctionOn` = `box` for the element-centre script (else no box, and
/// a selected option for the select script), `Runtime.evaluate` = the wait/centre/eval shapes,
/// anything else = `noise` frames first, then `{"id": id, "result": {"echo": method}}`.
async fn fake_cdp(
    noise: Vec<Value>,
    box_point: Option<(f64, f64)>,
) -> (
    String,
    tokio::task::JoinHandle<()>,
    std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    std::sync::Arc<std::sync::Mutex<Vec<Value>>>,
) {
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let sent = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let log = seen.clone();
    let frames = sent.clone();
    let handle = tokio::spawn(async move {
        let mut noise = noise;
        // `Browser.setDownloadBehavior` folder: a click then "downloads" into it.
        let mut download_dir: Option<String> = None;
        // The tool probes the port with a plain TCP connect first, so the listener sees dead
        // connections before the real websocket: accept until one upgrades.
        let mut ws = loop {
            let (stream, _) = listener.accept().await.unwrap();
            if let Ok(ws) = tokio_tungstenite::accept_async(stream).await {
                break ws;
            }
        };
        while let Some(Ok(msg)) = ws.next().await {
            let Ok(text) = msg.into_text() else { continue };
            let Ok(v) = serde_json::from_str::<Value>(&text) else {
                continue;
            };
            let id = v["id"].as_u64().unwrap_or(0);
            let method = v["method"].as_str().unwrap_or_default().to_string();
            log.lock().unwrap().push(method.clone());
            frames.lock().unwrap().push(v.clone());
            let reply = match method.as_str() {
                "Never.answer" => continue,
                "Browser.setDownloadBehavior" => {
                    download_dir = v["params"]["downloadPath"].as_str().map(str::to_string);
                    json!({"id": id, "result": {}})
                }
                // A click while a download folder is set: reply, then write `<dir>/<guid>`
                // (allowAndName) and send the begin + completed frames, like Chrome.
                "Input.dispatchMouseEvent"
                    if download_dir.is_some() && v["params"]["type"] == "mouseReleased" =>
                {
                    ws.send(Message::text(json!({"id": id, "result": {}}).to_string()))
                        .await
                        .unwrap();
                    let dir = download_dir.clone().unwrap();
                    std::fs::write(Path::new(&dir).join("g-1"), b"hello-dl").unwrap();
                    for frame in [
                        json!({"method": "Browser.downloadWillBegin", "params": {"guid": "g-1", "suggestedFilename": "report.bin"}}),
                        json!({"method": "Browser.downloadProgress", "params": {"guid": "g-1", "state": "inProgress", "receivedBytes": 4}}),
                        json!({"method": "Browser.downloadProgress", "params": {"guid": "g-1", "state": "completed", "receivedBytes": 8}}),
                    ] {
                        ws.send(Message::text(frame.to_string())).await.unwrap();
                    }
                    continue;
                }
                "Fail.now" => json!({"id": id, "error": {"code": -32601, "message": "Not found"}}),
                "Target.attachToTarget" => json!({"id": id, "result": {"sessionId": "sess-1"}}),
                "Target.getTargets" => json!({"id": id, "result": {"targetInfos": [
                    {"targetId": "t-1", "type": "page", "url": "about:blank", "title": "Blank"},
                    {"targetId": "t-x", "type": "iframe", "url": "x", "title": ""}
                ]}}),
                "Target.createTarget" => json!({"id": id, "result": {"targetId": "t-2"}}),
                "Target.getTargetInfo" => json!({"id": id, "result": {"targetInfo": {
                    "targetId": "t-2", "type": "page", "url": "https://example.com/", "title": "Example Domain"
                }}}),
                "Target.closeTarget" => json!({"id": id, "result": {"success": true}}),
                "Page.enable"
                | "Page.handleJavaScriptDialog"
                | "Input.insertText"
                | "Input.dispatchKeyEvent"
                | "Input.dispatchMouseEvent" => json!({"id": id, "result": {}}),
                "Page.navigate" | "Page.reload" => {
                    // The reply first, then the load event: `Cdp::call` skips frames until the
                    // reply, so an event sent before it would be dropped.
                    ws.send(Message::text(
                        json!({"id": id, "result": {"frameId": "f"}}).to_string(),
                    ))
                    .await
                    .unwrap();
                    ws.send(Message::text(
                        json!({"method": "Page.loadEventFired", "sessionId": "sess-1"}).to_string(),
                    ))
                    .await
                    .unwrap();
                    continue;
                }
                "Accessibility.getFullAXTree" => json!({"id": id, "result": {"nodes": [
                    {"nodeId": "2", "ignored": false, "role": {"value": "heading"}, "name": {"value": "Example Domain"}, "backendDOMNodeId": 9},
                    {"nodeId": "3", "ignored": false, "role": {"value": "link"}, "name": {"value": "More information"}, "backendDOMNodeId": 12}
                ]}}),
                "DOM.resolveNode" => json!({"id": id, "result": {"object": {"objectId": "obj-1"}}}),
                "Runtime.callFunctionOn" => {
                    let declaration = v["params"]["functionDeclaration"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string();
                    if declaration.contains("options") {
                        json!({"id": id, "result": {"result": {"value": {"ok": true, "chosen": "Two"}}}})
                    } else if let (Some((x, y)), true) =
                        (box_point, declaration.contains("scrollIntoView"))
                    {
                        json!({"id": id, "result": {"result": {"value": {"x": x, "y": y}}}})
                    } else {
                        json!({"id": id, "result": {"result": {"value": null}}})
                    }
                }
                "Runtime.evaluate" => {
                    let expression = v["params"]["expression"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string();
                    // An `alert` frame before the reply: the command that raised it blocks until
                    // the dialog is answered, so `Cdp::call` must answer it mid-wait.
                    if expression.contains("alert") {
                        ws.send(Message::text(
                            json!({"method": "Page.javascriptDialogOpening", "sessionId": "sess-1",
                                   "params": {"type": "alert", "message": "hi"}})
                            .to_string(),
                        ))
                        .await
                        .unwrap();
                    }
                    let value = if expression.contains("Promise") {
                        json!("selector")
                    } else if expression.contains("innerWidth") {
                        json!([400.0, 300.0])
                    } else {
                        json!("eval-ok")
                    };
                    json!({"id": id, "result": {"result": {"value": value}}})
                }
                "Page.captureScreenshot" => {
                    json!({"id": id, "result": {"data": base64::engine::general_purpose::STANDARD.encode("PNG")}})
                }
                _ => {
                    for n in noise.drain(..) {
                        ws.send(Message::text(n.to_string())).await.unwrap();
                    }
                    json!({"id": id, "result": {"echo": method, "params": v["params"]}})
                }
            };
            ws.send(Message::text(reply.to_string())).await.unwrap();
            // After the reply, so the next action's dialog pump sees them (a frame sent
            // before the reply would be skipped by `Cdp::call`).
            if method == "Target.getTargetInfo" {
                for n in noise.drain(..) {
                    ws.send(Message::text(n.to_string())).await.unwrap();
                }
            }
        }
    });
    (
        format!("ws://127.0.0.1:{}", addr.port()),
        handle,
        seen,
        sent,
    )
}

#[tokio::test]
async fn replies_match_ids_and_events_are_skipped() {
    let noise = vec![
        json!({"method": "Page.frameStartedLoading", "params": {}}),
        json!({"id": 999, "result": {}}),
    ];
    let (url, server, _seen, _sent) = fake_cdp(noise, None).await;
    let mut cdp = Cdp::connect(&url).await.unwrap();
    let result = cdp
        .call("Echo.me", json!({"url": "http://x/"}), None, CALL_TIMEOUT)
        .await
        .unwrap();
    assert_eq!(result["echo"], "Echo.me");
    assert_eq!(result["params"]["url"], "http://x/");
    server.abort();
}

#[tokio::test]
async fn a_cdp_error_comes_back_as_an_error_and_a_session_is_attached() {
    let (url, server, _seen, _sent) = fake_cdp(vec![], None).await;
    let mut cdp = Cdp::connect(&url).await.unwrap();
    let err = cdp
        .call("Fail.now", json!({}), None, CALL_TIMEOUT)
        .await
        .unwrap_err();
    assert!(
        err.contains("Fail.now") && err.contains("Not found"),
        "{err}"
    );
    let session = cdp.attach("t-1", CALL_TIMEOUT).await.unwrap();
    assert_eq!(session, "sess-1");
    server.abort();
}

#[tokio::test]
async fn a_silent_method_times_out_naming_it() {
    let (url, server, _seen, _sent) = fake_cdp(vec![], None).await;
    let mut cdp = Cdp::connect(&url).await.unwrap();
    let err = cdp
        .call("Never.answer", json!({}), None, Duration::from_millis(150))
        .await
        .unwrap_err();
    assert!(
        err.contains("Never.answer") && err.contains("no reply"),
        "{err}"
    );
    server.abort();
}

#[tokio::test]
async fn a_stuck_handshake_names_the_chrome_dialog() {
    // A TCP listener that accepts but never speaks: the ws upgrade never completes.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let _ = stream; // hold it open, say nothing
        tokio::time::sleep(Duration::from_secs(5)).await;
    });
    let err = Cdp::connect_timeout(
        &format!("ws://127.0.0.1:{}", addr.port()),
        Duration::from_millis(200),
    )
    .await
    .err()
    .unwrap();
    assert!(err.contains("permission dialog"), "{err}");
}

/// The bot-owned profile: a non-default user-data dir (Chrome's Allow dialog never appears) and a
/// port Chrome picks itself.
#[test]
fn chrome_args_pin_a_bot_owned_profile_and_a_free_port() {
    let _env = ENV_LOCK.blocking_lock();
    unsafe { std::env::remove_var(HEADLESS_ENV) };
    let args = chrome_args(Path::new("/tmp/saengharness-browser"));
    assert_eq!(args[0], "--remote-debugging-port=0");
    assert!(
        args.iter()
            .any(|a| a == "--user-data-dir=/tmp/saengharness-browser")
    );
    assert!(args.iter().any(|a| a == "--no-first-run"));
    assert!(!args.iter().any(|a| a == "--headless=new"));
    assert_eq!(args.last().unwrap(), "about:blank");
    unsafe { std::env::set_var(HEADLESS_ENV, "1") };
    assert!(
        chrome_args(Path::new("/tmp/p"))
            .iter()
            .any(|a| a == "--headless=new")
    );
    unsafe { std::env::remove_var(HEADLESS_ENV) };
}

#[test]
fn chrome_and_profile_come_from_the_env_first() {
    let _env = ENV_LOCK.blocking_lock();
    let tmp = tempfile::tempdir().unwrap();
    let exe = tmp.path().join("chrome.exe");
    std::fs::write(&exe, b"").unwrap();
    unsafe { std::env::set_var(CHROME_ENV, &exe) };
    assert_eq!(chrome_exe(), Some(exe.clone()));
    unsafe { std::env::remove_var(CHROME_ENV) };
    unsafe { std::env::set_var(PROFILE_ENV, tmp.path().join("prof")) };
    assert_eq!(profile_dir(), tmp.path().join("prof"));
    unsafe { std::env::remove_var(PROFILE_ENV) };
    assert!(profile_dir().ends_with("saengharness-browser"));
}

/// `[browser] launch`: an unusable configured port falls back to a Chrome of our own, and the
/// error carries both facts when that launch cannot happen.
#[tokio::test]
async fn launch_falls_back_to_our_own_chrome_and_reports_both_failures() {
    let _env = ENV_LOCK.lock().await;
    let tmp = tempfile::tempdir().unwrap();
    unsafe { std::env::set_var(ACTIVE_PORT_ENV, tmp.path().join("missing-port")) };
    unsafe { std::env::set_var(LAUNCH_ENV, "1") };
    unsafe { std::env::set_var(PROFILE_ENV, tmp.path().join("prof")) };
    unsafe { std::env::set_var(CHROME_ENV, tmp.path().join("no-such-chrome.exe")) };
    let tool = BrowserTool::default();
    let out = call_tool(&tool, tmp.path(), json!({"action": "pages"})).await;
    assert!(
        out.contains("chrome://inspect/#remote-debugging"),
        "the configured-port reason stays: {out}"
    );
    assert!(
        out.contains("starting our own Chrome failed too"),
        "the launch attempt is named: {out}"
    );
    for key in [ACTIVE_PORT_ENV, LAUNCH_ENV, PROFILE_ENV, CHROME_ENV] {
        unsafe { std::env::remove_var(key) };
    }
}

/// `[browser] own_chrome` (owner 2026-11-15, "the Allow dialog every time"): the tool never
/// touches the owner's Chrome port, even a live one; it reuses the bot's Chrome already running
/// on its profile, and with none running it starts one (here: no Chrome exe, so the error).
#[tokio::test]
async fn own_chrome_never_connects_to_the_owners_port() {
    let _env = ENV_LOCK.lock().await;
    let tmp = tempfile::tempdir().unwrap();
    let (owner_url, owner, owner_seen, _owner_sent) = fake_cdp(vec![], None).await;
    point_at(tmp.path(), &owner_url);
    let (bot_url, bot, bot_seen, _bot_sent) = fake_cdp(vec![], None).await;
    let profile = tmp.path().join("prof");
    std::fs::create_dir_all(&profile).unwrap();
    std::fs::write(
        profile.join("DevToolsActivePort"),
        format!(
            "{}\n/devtools/browser/bot\n",
            bot_url.rsplit(':').next().unwrap()
        ),
    )
    .unwrap();
    unsafe { std::env::set_var(OWN_ENV, "1") };
    unsafe { std::env::set_var(PROFILE_ENV, &profile) };
    unsafe { std::env::set_var(CHROME_ENV, tmp.path().join("no-such-chrome.exe")) };
    let out = call_tool(
        &BrowserTool::default(),
        tmp.path(),
        json!({"action": "pages"}),
    )
    .await;
    assert!(out.contains("about:blank"), "{out}");
    assert!(
        bot_seen
            .lock()
            .unwrap()
            .iter()
            .any(|m| m == "Target.getTargets"),
        "the bot's running Chrome answered"
    );
    bot.abort();
    let _ = bot.await;
    // The bot's Chrome is gone: start one, never fall back to the owner's port.
    let out = call_tool(
        &BrowserTool::default(),
        tmp.path(),
        json!({"action": "pages"}),
    )
    .await;
    assert!(
        out.contains("starting the bot's own Chrome failed"),
        "{out}"
    );
    assert!(!out.contains("chrome://inspect"), "{out}");
    assert!(
        owner_seen.lock().unwrap().is_empty(),
        "the owner's Chrome was touched"
    );
    for key in [ACTIVE_PORT_ENV, OWN_ENV, PROFILE_ENV, CHROME_ENV] {
        unsafe { std::env::remove_var(key) };
    }
    owner.abort();
}

// ── The bsk transport's command mapping ────────────────────────────────────

#[test]
fn bsk_args_map_the_base_actions_onto_the_cli() {
    let _env = ENV_LOCK.blocking_lock();
    let cases = [
        (
            json!({"action": "pages"}),
            vec!["tab", "list", "--scope", "agent"],
        ),
        (
            json!({"action": "open", "url": "https://example.com/"}),
            vec!["navigate", "https://example.com/"],
        ),
        (json!({"action": "snapshot"}), vec!["snapshot"]),
        (
            json!({"action": "click", "uid": "@e4"}),
            vec!["click", "@e4"],
        ),
        (
            json!({"action": "type", "uid": "e4", "text": "hi"}),
            vec!["fill", "@e4", "--value", "hi"],
        ),
        (
            json!({"action": "press", "key": "Enter"}),
            vec!["press", "Enter"],
        ),
        (
            json!({"action": "eval", "expression": "1+1"}),
            vec!["evaluate", "1+1"],
        ),
        (json!({"action": "screenshot"}), vec!["screenshot"]),
    ];
    for (input, expected) in cases {
        let args = parse_browser(&input).unwrap();
        let argv = bsk_args(&args, "s1").unwrap();
        let head: Vec<String> = expected.iter().map(|s| s.to_string()).collect();
        assert_eq!(argv[..head.len()], head[..], "{input}");
        assert_eq!(
            argv[head.len()..],
            [
                "--session".to_string(),
                "s1".to_string(),
                "--json".to_string()
            ],
            "{input}"
        );
    }
    let args = parse_browser(&json!({"action": "refresh"})).unwrap();
    let argv = bsk_args(&args, "s1").unwrap();
    assert_eq!(&argv[..3], ["reload", "--wait-until", "load"], "{argv:?}");
}

#[test]
fn bsk_args_map_the_extra_actions_onto_the_cli() {
    let _env = ENV_LOCK.blocking_lock();
    let cases = [
        (
            json!({"action": "wait_for", "selector": "#done"}),
            vec![
                "wait-for-element",
                "--selector",
                "#done",
                "--timeout",
                "10000ms",
            ],
        ),
        (
            json!({"action": "wait_for", "selector": "#done", "timeout_ms": 2500}),
            vec![
                "wait-for-element",
                "--selector",
                "#done",
                "--timeout",
                "2500ms",
            ],
        ),
        (
            json!({"action": "scroll"}),
            vec!["wheel", "--delta-x", "0", "--delta-y", "600"],
        ),
        (
            json!({"action": "scroll", "dx": 40, "dy": 120}),
            vec!["wheel", "--delta-x", "40", "--delta-y", "120"],
        ),
        (
            json!({"action": "hover", "uid": "e7"}),
            vec!["hover", "@e7"],
        ),
        (
            json!({"action": "select_option", "uid": "e2", "text": "two"}),
            vec!["select", "@e2", "--value", "two"],
        ),
        (json!({"action": "close"}), vec!["tab", "close"]),
    ];
    for (input, expected) in cases {
        let args = parse_browser(&input).unwrap();
        let argv = bsk_args(&args, "s1").unwrap();
        let head: Vec<String> = expected.iter().map(|s| s.to_string()).collect();
        assert_eq!(argv[..head.len()], head[..], "{input}");
        assert_eq!(
            argv[head.len()..],
            [
                "--session".to_string(),
                "s1".to_string(),
                "--json".to_string()
            ],
            "{input}"
        );
    }
    // A text wait is a poll loop over evaluate probes, not one bsk command: the caller
    // builds each probe with `bsk_eval_args`.
    let args = parse_browser(&json!({"action": "wait_for", "text": "Loaded"})).unwrap();
    assert!(bsk_args(&args, "s1").is_err());
}

#[test]
fn bsk_helpers_for_the_extra_actions() {
    // click_at dispatches the three mouse events at the viewport point over evaluate.
    let js = click_at_js(12.0, 34.0);
    assert!(
        js.contains("const x = 12, y = 34") && js.contains("elementFromPoint(x, y)"),
        "{js}"
    );
    assert!(
        js.contains("MouseEvent('mousedown'") && js.contains("MouseEvent('click'"),
        "{js}"
    );
    // One evaluate probe argv: expression first, session tail last.
    assert_eq!(
        bsk_eval_args("s1", "1+1"),
        vec!["evaluate", "1+1", "--session", "s1", "--json"]
    );
    // The select fallback resolves an option's text (or bare value) to its value attribute.
    let html = r#"<select><option value="">Pick</option><option value="two">Two</option></select>"#;
    assert_eq!(option_value_by_text(html, "Two").as_deref(), Some("two"));
    assert_eq!(option_value_by_text(html, "two").as_deref(), Some("two"));
    assert_eq!(option_value_by_text(html, "Pick").as_deref(), Some(""));
    assert_eq!(option_value_by_text(html, "Nope"), None);
}

/// A fake bsk CLI: every subcommand answers canned JSON; `select` succeeds only for value
/// `v2` so the option-text fallback (get-html -> resolve -> retry) is exercisable, and
/// `get-html` returns a select whose only valued option is `v2` labelled `Two`.
const BSK_STUB: &str = concat!(
    "@echo off\r\n",
    "if /I \"%~1\"==\"status\" (echo {\"browsers\":[{\"instance_id\":\"x\"}],\"sessions\":[]} & exit /b 0)\r\n",
    "if /I \"%~1\"==\"session\" (echo {\"session_id\":\"s1\"} & exit /b 0)\r\n",
    "if /I \"%~1\"==\"wait-for-element\" (echo {\"satisfied\": true} & exit /b 0)\r\n",
    "if /I \"%~1\"==\"evaluate\" (echo {\"value\": true} & exit /b 0)\r\n",
    "if /I \"%~1\"==\"select\" (if /I \"%~4\"==\"v2\" (echo {\"ok\": true} & exit /b 0) else exit /b 3)\r\n",
    // download @e3 --timeout X --session s1 --json --out <file>: %~9 is the file.
    "if /I \"%~1\"==\"download\" (echo hello-dl> \"%~9\" & echo {\"suggested_filename\": \"report.bin\"} & exit /b 0)\r\n",
    // download @e3 --timeout X --session s1 --json --out <file>: %~9 is the file.
    "if /I \"%~1\"==\"download\" (echo hello-dl> \"%~9\" & echo {\"suggested_filename\": \"report.bin\"} & exit /b 0)\r\n",
    "if /I \"%~1\"==\"get-html\" (echo {\"html\": \"<select><option value=\\\"v2\\\">Two</option></select>\"} & exit /b 0)\r\n",
    "echo {\"tab_id\": 4711} & exit /b 0\r\n",
);

/// The bsk run path end to end against the stub CLI: every extra action answers, and the
/// option-text fallback (native select miss -> get-html -> resolve -> retry) fires.
#[cfg(windows)]
#[tokio::test]
async fn the_bsk_run_path_answers_for_every_extra_action() {
    let _env = ENV_LOCK.lock().await;
    unsafe { std::env::set_var(TRANSPORT_ENV, "bsk") };
    unsafe { std::env::set_var(ALLOWED_DOMAINS_ENV, "127.0.0.1") };
    let tmp = tempfile::tempdir().unwrap();
    let stub = tmp.path().join("bsk-stub.cmd");
    std::fs::write(&stub, BSK_STUB).unwrap();
    unsafe { std::env::set_var(BSK_ENV, &stub) };
    let tool = BrowserTool::default();

    let out = call_tool(
        &tool,
        tmp.path(),
        json!({"action": "open", "url": "http://127.0.0.1:1/"}),
    )
    .await;
    assert!(out.contains("via bsk"), "{out}");

    let out = call_tool(
        &tool,
        tmp.path(),
        json!({"action": "wait_for", "selector": "#pick"}),
    )
    .await;
    assert!(out.contains("Found selector \"#pick\"."), "{out}");
    let out = call_tool(
        &tool,
        tmp.path(),
        json!({"action": "wait_for", "text": "Smoke Page"}),
    )
    .await;
    assert!(out.contains("Found text \"Smoke Page\"."), "{out}");
    let out = call_tool(&tool, tmp.path(), json!({"action": "scroll"})).await;
    assert!(out.contains("Scrolled by (0, 600)."), "{out}");
    let out = call_tool(
        &tool,
        tmp.path(),
        json!({"action": "hover", "uid": "#pick"}),
    )
    .await;
    assert!(out.contains("Hovered #pick (bsk)."), "{out}");
    let out = call_tool(
        &tool,
        tmp.path(),
        json!({"action": "click_at", "x": 10, "y": 10}),
    )
    .await;
    assert!(
        out.contains("Clicked at (10, 10) (synthetic over bsk)."),
        "{out}"
    );

    // Native select hit (the stub accepts value v2 only).
    let out = call_tool(
        &tool,
        tmp.path(),
        json!({"action": "select_option", "uid": "#pick", "text": "v2"}),
    )
    .await;
    assert!(out.contains("Selected \"v2\" on #pick."), "{out}");
    // The option TEXT resolves through get-html and the select retries with the value.
    let out = call_tool(
        &tool,
        tmp.path(),
        json!({"action": "select_option", "uid": "#pick", "text": "Two"}),
    )
    .await;
    assert!(out.contains("Selected \"v2\" on #pick."), "{out}");
    // No option by that text or value: the error names it.
    let out = call_tool(
        &tool,
        tmp.path(),
        json!({"action": "select_option", "uid": "#pick", "text": "Nope"}),
    )
    .await;
    assert!(out.contains("no option with that text or value"), "{out}");

    // download: bsk writes a temp file in the folder, the tool renames it to the page's name.
    let out = call_tool(
        &tool,
        tmp.path(),
        json!({"action": "download", "uid": "@e3", "dir": "dl"}),
    )
    .await;
    let saved = tmp.path().join("dl").join("report.bin");
    assert!(
        out.contains(&format!("Downloaded {}", saved.display())),
        "{out}"
    );
    assert!(saved.is_file(), "{out}");
    assert_eq!(
        std::fs::read_dir(tmp.path().join("dl")).unwrap().count(),
        1,
        "no .part file left"
    );

    let out = call_tool(&tool, tmp.path(), json!({"action": "refresh"})).await;
    assert!(out.contains("Reloaded the page."), "{out}");
    let out = call_tool(&tool, tmp.path(), json!({"action": "close"})).await;
    assert!(out.contains("Closed 4711."), "{out}");
    // The page is gone: a second close refuses instead of guessing.
    let out = call_tool(&tool, tmp.path(), json!({"action": "close"})).await;
    assert!(out.contains("No page open - nothing to close"), "{out}");

    for key in [TRANSPORT_ENV, BSK_ENV, ALLOWED_DOMAINS_ENV] {
        unsafe { std::env::remove_var(key) };
    }
}

#[test]
fn bsk_handle_accepts_refs_numbers_and_selectors() {
    assert_eq!(bsk_handle(Some("@e3")).unwrap(), "@e3");
    assert_eq!(bsk_handle(Some("e3")).unwrap(), "@e3");
    assert_eq!(bsk_handle(Some("12")).unwrap(), "@12");
    assert_eq!(bsk_handle(Some("#main")).unwrap(), "#main");
    assert!(bsk_handle(None).is_err());
}

#[test]
fn browsers_connected_reads_the_status_json() {
    assert!(browsers_connected(
        r#"{"browsers": [{"instance_id": "67ef240d"}], "sessions": []}"#
    ));
    assert!(!browsers_connected(r#"{"browsers": [], "sessions": []}"#));
    assert!(!browsers_connected("not json"));
}

/// The resolver: forced values win, `auto` stays on CDP when bsk is missing or unhealthy.
#[tokio::test]
async fn choose_transport_follows_the_setting_and_falls_back_to_cdp() {
    let _env = ENV_LOCK.lock().await;
    let tmp = tempfile::tempdir().unwrap();
    unsafe { std::env::set_var(TRANSPORT_ENV, "cdp") };
    assert_eq!(choose_transport().await.unwrap(), Transport::Cdp);
    assert_eq!(transport_setting(), "cdp");

    // Force bsk with no CLI: a clear error, never a silent CDP turn.
    unsafe { std::env::remove_var(TRANSPORT_ENV) };
    unsafe { std::env::set_var(TRANSPORT_ENV, "bsk") };
    unsafe { std::env::set_var(BSK_ENV, tmp.path().join("no-such-bsk.exe")) };
    let err = choose_transport().await.unwrap_err();
    assert!(err.contains("no browser is connected"), "{err}");

    // Auto with that same unusable CLI: CDP, no error.
    unsafe { std::env::set_var(TRANSPORT_ENV, "auto") };
    assert_eq!(choose_transport().await.unwrap(), Transport::Cdp);
    for key in [TRANSPORT_ENV, BSK_ENV] {
        unsafe { std::env::remove_var(key) };
    }
}

#[test]
fn port_of_reads_the_loopback_port() {
    assert_eq!(
        port_of("ws://127.0.0.1:9222/devtools/browser/abc"),
        Some(9222)
    );
    assert_eq!(port_of("ws://127.0.0.1:1"), Some(1));
    assert_eq!(port_of("http://127.0.0.1:9222/x"), None);
    assert_eq!(port_of("ws://127.0.0.1/x"), None);
}

#[tokio::test]
async fn port_open_sees_a_listener_and_a_dead_port() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    assert!(port_open(port).await, "a bound port must read as open");
    drop(listener);
    assert!(!port_open(1).await, "port 1 never listens");
}

/// The preflight names what the owner must do instead of a bare read error.
#[tokio::test]
async fn a_missing_port_file_tells_the_owner_to_turn_debugging_on() {
    let _env = ENV_LOCK.lock().await;
    let tmp = tempfile::tempdir().unwrap();
    unsafe {
        std::env::set_var(
            ACTIVE_PORT_ENV,
            tmp.path().join("no-such-DevToolsActivePort"),
        )
    };
    let tool = BrowserTool::default();
    let out = call_tool(&tool, tmp.path(), json!({"action": "pages"})).await;
    assert!(
        out.contains("chrome://inspect/#remote-debugging"),
        "the message must say where to turn it on: {out}"
    );
    assert!(!out.contains("page="), "no page line without a page: {out}");
    unsafe { std::env::remove_var(ACTIVE_PORT_ENV) };
}

/// A stale `DevToolsActivePort` (Chrome closed since) is caught before the handshake wait.
#[tokio::test]
async fn a_stale_port_file_names_the_port_and_chrome() {
    let _env = ENV_LOCK.lock().await;
    let tmp = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    std::fs::write(
        tmp.path().join("DevToolsActivePort"),
        format!("{port}\r\n/devtools/browser/x\r\n"),
    )
    .unwrap();
    unsafe { std::env::set_var(ACTIVE_PORT_ENV, tmp.path().join("DevToolsActivePort")) };
    let tool = BrowserTool::default();
    let out = call_tool(&tool, tmp.path(), json!({"action": "pages"})).await;
    assert!(
        out.contains(&format!("Nothing is listening on 127.0.0.1:{port}")),
        "{out}"
    );
    unsafe { std::env::remove_var(ACTIVE_PORT_ENV) };
}

// ── B3: the snapshot formatter over a recorded AX tree ─────────────────────

#[test]
fn snapshot_lines_number_kept_nodes_and_map_their_backends() {
    // example.com-shaped tree: root generic (no name), a heading, a link, an ignored node, a
    // paragraph whose name is blank, and a node without a backend id.
    let nodes = json!([
        {"nodeId": "1", "ignored": false, "role": {"value": "generic"}},
        {"nodeId": "2", "ignored": false, "role": {"value": "heading"}, "name": {"value": "Example Domain"}, "backendDOMNodeId": 9},
        {"nodeId": "3", "ignored": false, "role": {"value": "link"}, "name": {"value": "More information"}, "backendDOMNodeId": 12},
        {"nodeId": "4", "ignored": true, "role": {"value": "generic"}, "name": {"value": "hidden"}, "backendDOMNodeId": 13},
        {"nodeId": "5", "ignored": false, "role": {"value": "paragraph"}, "name": {"value": "  "}, "backendDOMNodeId": 14},
        {"nodeId": "6", "ignored": false, "role": {"value": "StaticText"}, "name": {"value": "This domain is for use in examples"}}
    ]);
    let (lines, map) = snapshot_lines(nodes.as_array().unwrap());
    assert_eq!(
        lines,
        [
            "uid=1 heading \"Example Domain\"",
            "uid=2 link \"More information\"",
            "uid=3 StaticText \"This domain is for use in examples\"",
        ]
    );
    assert_eq!(map[&1], 9);
    assert_eq!(map[&2], 12);
    assert_eq!(map.len(), 2, "a node without a backend id maps to nothing");
}

// ── B4/B5: the tool over the fake (args, allowlist, one full flow) ─────────

use harness::tools::browser::{
    ACTIONS, ACTIVE_PORT_ENV, ALLOWED_DOMAINS_ENV, BSK_ENV, BrowserTool, CHROME_ENV, DownloadEvent,
    HEADLESS_ENV, LAUNCH_ENV, OWN_ENV, PROFILE_ENV, TRANSPORT_ENV, Transport, browsers_connected,
    bsk_args, bsk_eval_args, bsk_handle, check_url, choose_transport, chrome_args, chrome_exe,
    click_at_js, download_dir, download_event, free_name, option_value_by_text, parse_browser,
    port_of, port_open, profile_dir, safe_file_name, transport_setting, uid_number,
};
use harness::tools::browser::{
    DEFAULT_LIGHTPANDA_COMMAND, HEADLESS_FIRST_ENV, HEADLESS_HINT, LIGHTPANDA_ENV,
    LIGHTPANDA_PORT_ENV, LITE_ENV, MOLI_ENV, MOLI_PORT_ENV, fallback_setting, headless_wanted,
    lightpanda_argv, lightpanda_gate, lightpanda_port, lightpanda_running, moli_args, moli_port,
    moli_ws_from_version, moli_ws_url,
};
use harness::tools::{Tool, ToolCtx};

fn ctx(root: &Path) -> ToolCtx {
    ToolCtx {
        cwd: root.to_path_buf(),
        session_dir: root.join("session"),
        read_allow: vec![root.to_path_buf()],
        read_allow_all: false,
    }
}

#[test]
fn parse_browser_checks_the_action_and_per_action_fields() {
    use harness::tools::ToolError;
    let ok = parse_browser(&json!({"action": "open", "url": "https://example.com/"})).unwrap();
    assert_eq!(
        (ok.action.as_str(), ok.url.as_deref().unwrap()),
        ("open", "https://example.com/")
    );
    let Err(ToolError::Invalid(msg)) = parse_browser(&json!({})) else {
        panic!("no action accepted")
    };
    assert!(msg.contains("- action:"), "{msg}");
    let Err(ToolError::Invalid(msg)) = parse_browser(&json!({"action": "open"})) else {
        panic!("urlless open accepted")
    };
    assert!(msg.contains("- url:"), "{msg}");
    // `uid` is the handle the last snapshot printed: the CDP number or a bsk `@eN` ref, as text.
    for uid in [json!(1), json!("12"), json!("@e3")] {
        let ok = parse_browser(&json!({"action": "click", "uid": uid})).unwrap();
        assert!(!ok.uid.unwrap().is_empty());
    }
    assert_eq!(
        uid_number(Some("uid=7")),
        Some(7),
        "a copied snapshot token still resolves"
    );
    assert_eq!(uid_number(Some("@e3")), None, "a bsk ref is not a CDP uid");
    let Err(ToolError::Invalid(msg)) = parse_browser(&json!({"action": "click", "uid": true}))
    else {
        panic!("non-text uid accepted")
    };
    assert!(msg.contains("- uid:"), "{msg}");
    let Err(ToolError::Invalid(msg)) = parse_browser(&json!({"action": "pages", "nope": 1})) else {
        panic!("unknown key accepted")
    };
    assert!(msg.contains("Unrecognized key"), "{msg}");
}

#[test]
fn parse_browser_requires_the_new_per_action_fields() {
    use harness::tools::ToolError;
    let _env = ENV_LOCK.blocking_lock();
    let ok = parse_browser(&json!({"action": "click_at", "x": 10.5, "y": 20})).unwrap();
    assert_eq!((ok.x, ok.y), (Some(10.5), Some(20.0)));
    let Err(ToolError::Invalid(msg)) = parse_browser(&json!({"action": "click_at", "x": 10}))
    else {
        panic!("click_at without y accepted")
    };
    assert!(msg.contains("- y:"), "{msg}");
    let Err(ToolError::Invalid(msg)) =
        parse_browser(&json!({"action": "click_at", "x": "10", "y": 2}))
    else {
        panic!("string x accepted")
    };
    assert!(msg.contains("- x:") && msg.contains("a number"), "{msg}");
    let Err(ToolError::Invalid(msg)) = parse_browser(&json!({"action": "wait_for"})) else {
        panic!("wait_for without a needle accepted")
    };
    assert!(msg.contains("text or selector"), "{msg}");
    let ok = parse_browser(&json!({"action": "wait_for", "selector": "#x"})).unwrap();
    assert_eq!(ok.selector.as_deref(), Some("#x"));
    let Err(ToolError::Invalid(msg)) = parse_browser(&json!({"action": "select_option", "uid": 1}))
    else {
        panic!("select_option without text accepted")
    };
    assert!(msg.contains("- text:"), "{msg}");
    let ok = parse_browser(&json!({"action": "scroll", "dy": 900})).unwrap();
    assert_eq!(ok.dy, Some(900));
    assert!(parse_browser(&json!({"action": "refresh"})).is_ok());
    assert!(parse_browser(&json!({"action": "close"})).is_ok());
    assert!(parse_browser(&json!({"action": "hover", "uid": 3})).is_ok());
}

/// Owner 2026-11-15 (like the Antigravity `/browser` subagent, one action set): every
/// turn gets every action, `!browser` or not, nested or not, no env gate.
#[test]
fn every_turn_gets_every_browser_action() {
    let _env = ENV_LOCK.blocking_lock();
    unsafe { std::env::remove_var(harness::tools::UNLOCKED_ENV) };
    let tool = BrowserTool::default();
    let def = tool.def();
    let listed = def.parameters["properties"]["action"]["enum"]
        .as_array()
        .unwrap()
        .len();
    assert_eq!(
        listed,
        ACTIONS.len(),
        "the schema lists the whole action set"
    );
    assert!(
        def.parameters["properties"]["action"]["description"]
            .as_str()
            .unwrap()
            .contains("wait_for")
    );
    for action in ["wait_for", "scroll", "refresh"] {
        assert!(
            parse_browser(&json!({"action": action, "text": "x"})).is_ok(),
            "{action} refused outside a !browser turn"
        );
    }
}

#[test]
fn key_spec_reads_modifiers_and_leaves_unknown_parts_alone() {
    assert_eq!(key_spec("Enter"), (0, "Enter".to_string()));
    assert_eq!(key_spec("Ctrl+A"), (2, "A".to_string()));
    assert_eq!(key_spec("ctrl + shift + Tab"), (10, "Tab".to_string()));
    assert_eq!(key_spec("Meta+ArrowDown"), (4, "ArrowDown".to_string()));
    assert_eq!(key_spec("Alt+"), (0, "Alt+".to_string()));
    assert_eq!(key_spec("Hyper+A"), (0, "Hyper+A".to_string()));
}

#[test]
fn key_code_covers_named_keys_and_single_characters() {
    assert_eq!(key_code("Enter"), Some(13));
    assert_eq!(key_code("a"), Some(65));
    assert_eq!(key_code("7"), Some(55));
    assert_eq!(key_code("ab"), None);
    assert_eq!(key_code("F5"), None);
}

#[test]
fn dialog_event_parses_a_dialog_frame_only() {
    let frame = json!({
        "method": "Page.javascriptDialogOpening",
        "sessionId": "sess-1",
        "params": {"type": "confirm", "message": "Sure?"}
    })
    .to_string();
    let (session, note) = dialog_event(&frame).unwrap();
    assert_eq!(session.as_deref(), Some("sess-1"));
    assert_eq!(note, "dialog confirm \"Sure?\" auto-accepted");
    assert!(dialog_event("{\"method\":\"Page.loadEventFired\"}").is_none());
    assert!(dialog_event("not json").is_none());
}

#[test]
fn wait_for_js_embeds_the_needle_as_json() {
    let js = wait_for_js(Some("#a\"b"), None, 1500);
    assert!(js.contains("\"#a\\\"b\""), "{js}");
    assert!(js.contains("1500"), "{js}");
    assert!(js.contains("needle = null"), "{js}");
    let js = wait_for_js(None, Some("done"), 20_000);
    assert!(js.contains("const sel = null"), "{js}");
    assert!(js.contains("\"done\""), "{js}");
}

#[test]
fn check_url_enforces_the_allowlist_and_the_scheme() {
    let allowed = vec!["example.com".to_string()];
    assert_eq!(
        check_url("https://example.com/a", &allowed).unwrap(),
        "example.com"
    );
    assert_eq!(
        check_url("https://www.example.com/", &allowed).unwrap(),
        "www.example.com"
    );
    assert_eq!(
        check_url("http://EXAMPLE.com.", &allowed).unwrap(),
        "example.com"
    );
    let err = check_url("https://evil.com/", &allowed).unwrap_err();
    assert!(
        err.contains("evil.com") && err.contains("example.com"),
        "{err}"
    );
    let err = check_url("file:///c:/x", &allowed).unwrap_err();
    assert!(err.contains("Only http/https"), "{err}");
    let err = check_url("https://example.com/", &[]).unwrap_err();
    assert!(err.contains("(empty)"), "{err}");
    let err = check_url("not a url", &allowed).unwrap_err();
    assert_eq!(err, "Invalid url 'not a url'");
}

/// Owner 2026-11-05: `allowed_domains = "*"` lets every http/https host through; the scheme
/// rule still holds.
#[test]
fn a_star_allowlist_admits_every_host_but_still_checks_the_scheme() {
    let star = vec!["*".to_string()];
    assert_eq!(
        check_url("https://bazaardb.gg/x", &star).unwrap(),
        "bazaardb.gg"
    );
    assert_eq!(
        check_url("http://sub.any-site.org/", &star).unwrap(),
        "sub.any-site.org"
    );
    let err = check_url("file:///c:/x", &star).unwrap_err();
    assert!(err.contains("Only http/https"), "{err}");
}

/// A refused websocket (nothing listens) names the url, not a bare io error.
#[tokio::test]
async fn a_refused_cdp_connection_names_the_url() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://127.0.0.1:{}/x", listener.local_addr().unwrap().port());
    drop(listener);
    let Err(err) = Cdp::connect(&url).await else {
        panic!("a dead port connected")
    };
    assert!(
        err.starts_with(&format!("Cannot connect to {url}: ")),
        "{err}"
    );
}

/// The env (`ACTIVE_PORT_ENV`, `ALLOWED_DOMAINS_ENV`) is process-wide, so the tests that set it
/// run one at a time.
static ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// One action through `tool`; `Err` text = the tool's error result.
async fn call_tool(tool: &BrowserTool, root: &Path, input: Value) -> String {
    let out = tool.call(input, &ctx(root)).await;
    match out {
        Ok(text) => text,
        Err(e) => match e {
            harness::tools::ToolError::Invalid(m) | harness::tools::ToolError::Crash(m) => m,
        },
    }
}

/// One action with a fresh tool (its state does not survive the call).
async fn run(root: &Path, input: Value, allowed: Option<&str>) -> String {
    let tool = BrowserTool::default();
    match allowed {
        // unsafe: a test-only env pick; the other tests set their own
        Some(list) => unsafe { std::env::set_var(ALLOWED_DOMAINS_ENV, list) },
        None => unsafe { std::env::remove_var(ALLOWED_DOMAINS_ENV) },
    }
    let out = tool.call(input, &ctx(root)).await;
    match out {
        Ok(text) => text,
        Err(e) => match e {
            harness::tools::ToolError::Invalid(m) | harness::tools::ToolError::Crash(m) => m,
        },
    }
}

/// Points [`ACTIVE_PORT_ENV`] at a `DevToolsActivePort` file for the fake endpoint.
fn point_at(tmp: &Path, url: &str) {
    std::fs::write(
        tmp.join("DevToolsActivePort"),
        format!(
            "{}\r\n/devtools/browser/x\r\n",
            url.rsplit(':').next().unwrap()
        ),
    )
    .unwrap();
    unsafe { std::env::set_var(ACTIVE_PORT_ENV, tmp.join("DevToolsActivePort")) };
}

/// Every frame the fake received for `method`, as `params` values.
fn params_for(sent: &std::sync::Mutex<Vec<Value>>, method: &str) -> Vec<Value> {
    sent.lock()
        .unwrap()
        .iter()
        .filter(|v| v["method"].as_str() == Some(method))
        .map(|v| v["params"].clone())
        .collect()
}

#[tokio::test]
async fn open_navigate_snapshot_click_and_screenshot_run_over_cdp() {
    let _env = ENV_LOCK.lock().await;
    let tmp = tempfile::tempdir().unwrap();
    let (url, server, seen, _sent) = fake_cdp(vec![], Some((10.0, 20.0))).await;
    point_at(tmp.path(), &url);
    unsafe { std::env::set_var(ALLOWED_DOMAINS_ENV, "example.com") };
    let tool = BrowserTool::default();
    let out = call_tool(
        &tool,
        tmp.path(),
        json!({"action": "open", "url": "https://example.com/"}),
    )
    .await;
    assert!(out.contains("Navigated to https://example.com/"), "{out}");
    assert!(
        out.starts_with("page=t-2 https://example.com/"),
        "every reply names the page: {out}"
    );
    let out = call_tool(&tool, tmp.path(), json!({"action": "snapshot"})).await;
    assert!(
        out.contains("uid=1 heading \"Example Domain\"")
            && out.contains("uid=2 link \"More information\""),
        "{out}"
    );
    let out = call_tool(&tool, tmp.path(), json!({"action": "click", "uid": 2})).await;
    assert!(out.contains("Clicked uid=2 at (10, 20)."), "{out}");
    let out = call_tool(&tool, tmp.path(), json!({"action": "click", "uid": 99})).await;
    assert!(out.contains("Unknown uid 99"), "{out}");
    let out = call_tool(
        &tool,
        tmp.path(),
        json!({"action": "eval", "expression": "1+1"}),
    )
    .await;
    assert!(
        out.ends_with("\"eval-ok\""),
        "eval returns the JSON value: {out}"
    );
    let out = call_tool(&tool, tmp.path(), json!({"action": "pages"})).await;
    assert!(out.contains("t-1") && out.contains("about:blank"), "{out}");
    let out = call_tool(&tool, tmp.path(), json!({"action": "screenshot"})).await;
    assert!(out.contains("Saved"), "{out}");
    assert!(
        tmp.path()
            .join("session")
            .join("browser")
            .join("screenshot-1.png")
            .is_file()
    );
    unsafe { std::env::remove_var(ACTIVE_PORT_ENV) };
    let methods = seen.lock().unwrap().clone();
    for needed in [
        "Target.createTarget",
        "Target.getTargetInfo",
        "Page.navigate",
        "Accessibility.getFullAXTree",
        "DOM.resolveNode",
        "Runtime.callFunctionOn",
        "Input.dispatchMouseEvent",
        "Runtime.evaluate",
        "Page.captureScreenshot",
    ] {
        assert!(
            methods.iter().any(|m| m == needed),
            "{needed} never ran: {methods:?}"
        );
    }
    server.abort();
}

/// Owner 2026-11-15: every run of a browser sub-agent opened one more tab. The session's tab
/// is remembered and reused while the browser still has it; a gone tab gets a new one.
#[tokio::test]
async fn open_reuses_the_sessions_tab_and_replaces_a_gone_one() {
    let _env = ENV_LOCK.lock().await;
    let tmp = tempfile::tempdir().unwrap();
    unsafe { std::env::set_var(ALLOWED_DOMAINS_ENV, "example.com") };
    let tab = tmp.path().join("session").join("browser").join("tab");
    let open = json!({"action": "open", "url": "https://example.com/"});

    // First run: no tab yet -> a new one, remembered.
    let (url, server, seen, sent) = fake_cdp(vec![], None).await;
    point_at(tmp.path(), &url);
    call_tool(&BrowserTool::default(), tmp.path(), open.clone()).await;
    assert!(
        seen.lock()
            .unwrap()
            .iter()
            .any(|m| m == "Target.createTarget")
    );
    assert_eq!(std::fs::read_to_string(&tab).unwrap(), "t-2");
    drop(sent);
    server.abort();

    // A later run whose tab still exists (`t-1` is in the fake's target list): no new tab.
    std::fs::write(&tab, "t-1").unwrap();
    let (url, server, seen, sent) = fake_cdp(vec![], None).await;
    point_at(tmp.path(), &url);
    call_tool(&BrowserTool::default(), tmp.path(), open.clone()).await;
    let methods = seen.lock().unwrap().clone();
    assert!(
        !methods.iter().any(|m| m == "Target.createTarget"),
        "{methods:?}"
    );
    let attached = params_for(&sent, "Target.attachToTarget");
    assert_eq!(attached[0]["targetId"], "t-1", "{attached:?}");
    server.abort();

    // The remembered tab was closed by hand: a new one again.
    std::fs::write(&tab, "t-gone").unwrap();
    let (url, server, seen, _sent) = fake_cdp(vec![], None).await;
    point_at(tmp.path(), &url);
    call_tool(&BrowserTool::default(), tmp.path(), open).await;
    assert!(
        seen.lock()
            .unwrap()
            .iter()
            .any(|m| m == "Target.createTarget")
    );
    assert_eq!(std::fs::read_to_string(&tab).unwrap(), "t-2");
    unsafe { std::env::remove_var(ACTIVE_PORT_ENV) };
    server.abort();
}

#[tokio::test]
async fn click_without_a_box_falls_back_to_the_js_click() {
    let _env = ENV_LOCK.lock().await;
    let tmp = tempfile::tempdir().unwrap();
    let (url, server, seen, _sent) = fake_cdp(vec![], None).await;
    point_at(tmp.path(), &url);
    unsafe { std::env::set_var(ALLOWED_DOMAINS_ENV, "example.com") };
    let tool = BrowserTool::default();
    call_tool(
        &tool,
        tmp.path(),
        json!({"action": "open", "url": "https://example.com/"}),
    )
    .await;
    call_tool(&tool, tmp.path(), json!({"action": "snapshot"})).await;
    let out = call_tool(&tool, tmp.path(), json!({"action": "click", "uid": 1})).await;
    assert!(out.contains("JS click"), "{out}");
    let methods = seen.lock().unwrap().clone();
    assert!(
        !methods.iter().any(|m| m == "Input.dispatchMouseEvent"),
        "a boxless element must not dispatch a mouse event: {methods:?}"
    );
    unsafe { std::env::remove_var(ACTIVE_PORT_ENV) };
    server.abort();
}

#[tokio::test]
async fn type_select_hover_and_press_reach_cdp_with_real_input() {
    let _env = ENV_LOCK.lock().await;
    let tmp = tempfile::tempdir().unwrap();
    let (url, server, _seen, sent) = fake_cdp(vec![], Some((5.0, 6.0))).await;
    point_at(tmp.path(), &url);
    unsafe { std::env::set_var(ALLOWED_DOMAINS_ENV, "example.com") };
    let tool = BrowserTool::default();
    call_tool(
        &tool,
        tmp.path(),
        json!({"action": "open", "url": "https://example.com/"}),
    )
    .await;
    call_tool(&tool, tmp.path(), json!({"action": "snapshot"})).await;

    let out = call_tool(
        &tool,
        tmp.path(),
        json!({"action": "type", "uid": 1, "text": "hi"}),
    )
    .await;
    assert!(
        out.contains("Typed into uid=1") && out.contains("replaced"),
        "{out}"
    );
    let focus = params_for(&sent, "Runtime.callFunctionOn");
    assert!(
        focus.iter().any(|p| p["functionDeclaration"]
            .as_str()
            .unwrap_or_default()
            .contains("select")),
        "type must select the old value first: {focus:?}"
    );

    let out = call_tool(
        &tool,
        tmp.path(),
        json!({"action": "select_option", "uid": 1, "text": "Two"}),
    )
    .await;
    assert!(out.contains("Selected \"Two\" on uid=1."), "{out}");

    let out = call_tool(&tool, tmp.path(), json!({"action": "hover", "uid": 1})).await;
    assert!(out.contains("Hovered uid=1 at (5, 6)."), "{out}");
    let moves = params_for(&sent, "Input.dispatchMouseEvent");
    assert!(
        moves
            .iter()
            .any(|p| p["type"] == "mouseMoved" && p["x"] == 5.0 && p["y"] == 6.0),
        "{moves:?}"
    );

    call_tool(
        &tool,
        tmp.path(),
        json!({"action": "press", "key": "Ctrl+A"}),
    )
    .await;
    let keys = params_for(&sent, "Input.dispatchKeyEvent");
    let down = keys
        .iter()
        .find(|p| p["type"] == "keyDown")
        .expect("no keyDown");
    assert_eq!(down["key"], "A");
    assert_eq!(down["windowsVirtualKeyCode"], 65);
    assert_eq!(down["modifiers"], 2);
    assert!(
        down.get("text").is_none(),
        "a Ctrl chord types no text: {down}"
    );
    let up = keys
        .iter()
        .find(|p| p["type"] == "keyUp")
        .expect("no keyUp");
    assert!(up.get("text").is_none(), "{up}");

    call_tool(
        &tool,
        tmp.path(),
        json!({"action": "press", "key": "Enter"}),
    )
    .await;
    let keys = params_for(&sent, "Input.dispatchKeyEvent");
    assert!(
        keys.iter()
            .any(|p| p["type"] == "keyDown" && p["key"] == "Enter"),
        "{keys:?}"
    );
    unsafe { std::env::remove_var(ACTIVE_PORT_ENV) };
    server.abort();
}

#[tokio::test]
async fn wait_for_scroll_refresh_click_at_and_close_reach_cdp() {
    let _env = ENV_LOCK.lock().await;
    let tmp = tempfile::tempdir().unwrap();
    let (url, server, seen, sent) = fake_cdp(vec![], Some((10.0, 20.0))).await;
    point_at(tmp.path(), &url);
    unsafe { std::env::set_var(ALLOWED_DOMAINS_ENV, "example.com") };
    let tool = BrowserTool::default();
    call_tool(
        &tool,
        tmp.path(),
        json!({"action": "open", "url": "https://example.com/"}),
    )
    .await;

    let out = call_tool(
        &tool,
        tmp.path(),
        json!({"action": "wait_for", "selector": "#app", "timeout_ms": 500}),
    )
    .await;
    assert!(out.contains("Found selector \"#app\"."), "{out}");
    let evals = params_for(&sent, "Runtime.evaluate");
    assert!(
        evals.iter().any(|p| p["awaitPromise"] == true
            && p["expression"]
                .as_str()
                .unwrap_or_default()
                .contains("#app")),
        "{evals:?}"
    );

    let out = call_tool(&tool, tmp.path(), json!({"action": "scroll", "dy": 900})).await;
    assert!(out.contains("Scrolled by (0, 900)."), "{out}");
    let wheels = params_for(&sent, "Input.dispatchMouseEvent");
    assert!(
        wheels
            .iter()
            .any(|p| p["type"] == "mouseWheel" && p["deltaY"] == 900 && p["x"] == 400.0),
        "{wheels:?}"
    );

    let out = call_tool(
        &tool,
        tmp.path(),
        json!({"action": "click_at", "x": 3, "y": 4}),
    )
    .await;
    assert!(out.contains("Clicked at (3, 4)."), "{out}");

    let out = call_tool(&tool, tmp.path(), json!({"action": "refresh"})).await;
    assert!(out.contains("Reloaded the page."), "{out}");

    let out = call_tool(&tool, tmp.path(), json!({"action": "close"})).await;
    assert!(out.contains("Closed t-2."), "{out}");
    let out = call_tool(&tool, tmp.path(), json!({"action": "snapshot"})).await;
    assert!(out.contains("No page open"), "a closed page is gone: {out}");

    let methods = seen.lock().unwrap().clone();
    for needed in ["Page.reload", "Target.closeTarget"] {
        assert!(
            methods.iter().any(|m| m == needed),
            "{needed} never ran: {methods:?}"
        );
    }
    unsafe { std::env::remove_var(ACTIVE_PORT_ENV) };
    server.abort();
}

#[tokio::test]
async fn a_queued_dialog_is_answered_and_reported() {
    let _env = ENV_LOCK.lock().await;
    let tmp = tempfile::tempdir().unwrap();
    // The dialog frame arrives before the next reply, so the pump sees it.
    let noise = vec![json!({
        "method": "Page.javascriptDialogOpening",
        "sessionId": "sess-1",
        "params": {"type": "alert", "message": "hi"}
    })];
    let (url, server, _seen, sent) = fake_cdp(noise, Some((1.0, 2.0))).await;
    point_at(tmp.path(), &url);
    unsafe { std::env::set_var(ALLOWED_DOMAINS_ENV, "example.com") };
    let tool = BrowserTool::default();
    // The dialog rides in on the first frame the tool reads (the connect's first call).
    call_tool(
        &tool,
        tmp.path(),
        json!({"action": "open", "url": "https://example.com/"}),
    )
    .await;
    let out = call_tool(&tool, tmp.path(), json!({"action": "pages"})).await;
    assert!(
        out.contains("dialog alert \"hi\" auto-accepted"),
        "the dialog note rides the next reply: {out}"
    );
    let answered = params_for(&sent, "Page.handleJavaScriptDialog");
    assert_eq!(answered.len(), 1, "{answered:?}");
    assert_eq!(answered[0]["accept"], true);
    unsafe { std::env::remove_var(ACTIVE_PORT_ENV) };
    server.abort();
}

#[tokio::test]
async fn a_dialog_raised_by_the_action_is_answered_mid_call() {
    let _env = ENV_LOCK.lock().await;
    let tmp = tempfile::tempdir().unwrap();
    let (url, server, _seen, sent) = fake_cdp(vec![], None).await;
    point_at(tmp.path(), &url);
    unsafe { std::env::set_var(ALLOWED_DOMAINS_ENV, "example.com") };
    let tool = BrowserTool::default();
    call_tool(
        &tool,
        tmp.path(),
        json!({"action": "open", "url": "https://example.com/"}),
    )
    .await;
    let out = call_tool(
        &tool,
        tmp.path(),
        json!({"action": "eval", "expression": "alert('hi')"}),
    )
    .await;
    assert!(
        out.contains("dialog alert \"hi\" auto-accepted"),
        "the dialog is answered while the command waits: {out}"
    );
    assert!(
        out.ends_with("\"eval-ok\""),
        "the command that raised it still answers: {out}"
    );
    assert_eq!(
        params_for(&sent, "Page.handleJavaScriptDialog").len(),
        1,
        "one accept per dialog"
    );
    unsafe { std::env::remove_var(ACTIVE_PORT_ENV) };
    server.abort();
}

/// A click that starts no download times out with a hint, and Chrome's folder is still reset.
#[tokio::test]
async fn a_click_that_starts_no_download_times_out_and_resets_the_folder() {
    let _env = ENV_LOCK.lock().await;
    let tmp = tempfile::tempdir().unwrap();
    // No box: the click is a JS click, which the fake answers with no download frames.
    let (url, server, _seen, sent) = fake_cdp(vec![], None).await;
    point_at(tmp.path(), &url);
    unsafe { std::env::set_var(ALLOWED_DOMAINS_ENV, "example.com") };
    let tool = BrowserTool::default();
    call_tool(
        &tool,
        tmp.path(),
        json!({"action": "open", "url": "https://example.com/"}),
    )
    .await;
    call_tool(&tool, tmp.path(), json!({"action": "snapshot"})).await;
    let out = call_tool(
        &tool,
        tmp.path(),
        json!({"action": "download", "uid": 2, "dir": "dl", "timeout_ms": 300}),
    )
    .await;
    assert!(out.contains("No download started within 0s"), "{out}");
    let behaviors = params_for(&sent, "Browser.setDownloadBehavior");
    assert_eq!(
        behaviors.last().unwrap()["behavior"],
        "default",
        "{behaviors:?}"
    );
    unsafe { std::env::remove_var(ACTIVE_PORT_ENV) };
    server.abort();
}

/// `download` over CDP: the folder is handed to Chrome (`allowAndName`), the real click runs,
/// the completed file is renamed to its suggested name (never over an existing file), and
/// Chrome gets its own download folder back.
#[tokio::test]
async fn download_saves_into_the_named_folder_over_cdp() {
    let _env = ENV_LOCK.lock().await;
    let tmp = tempfile::tempdir().unwrap();
    let (url, server, _seen, sent) = fake_cdp(vec![], Some((10.0, 20.0))).await;
    point_at(tmp.path(), &url);
    unsafe { std::env::set_var(ALLOWED_DOMAINS_ENV, "example.com") };
    let tool = BrowserTool::default();
    call_tool(
        &tool,
        tmp.path(),
        json!({"action": "open", "url": "https://example.com/"}),
    )
    .await;
    call_tool(&tool, tmp.path(), json!({"action": "snapshot"})).await;
    let games = tmp.path().join("Games");
    std::fs::create_dir_all(&games).unwrap();
    std::fs::write(games.join("report.bin"), b"owner's").unwrap();
    let out = call_tool(
        &tool,
        tmp.path(),
        json!({"action": "download", "uid": 2, "dir": "Games"}),
    )
    .await;
    let want = games.join("report (1).bin");
    assert!(
        out.contains(&format!("Downloaded {} (8 bytes).", want.display())),
        "{out}"
    );
    assert_eq!(std::fs::read(&want).unwrap(), b"hello-dl");
    assert_eq!(
        std::fs::read(games.join("report.bin")).unwrap(),
        b"owner's",
        "an existing file is never overwritten"
    );
    assert!(!games.join("g-1").exists(), "the guid file was renamed");
    let behaviors = params_for(&sent, "Browser.setDownloadBehavior");
    assert_eq!(behaviors.len(), 2, "{behaviors:?}");
    assert_eq!(behaviors[0]["behavior"], "allowAndName");
    assert_eq!(
        behaviors[0]["downloadPath"].as_str().unwrap(),
        games.to_string_lossy()
    );
    assert_eq!(
        behaviors[1]["behavior"], "default",
        "Chrome's folder restored"
    );
    unsafe { std::env::remove_var(ACTIVE_PORT_ENV) };
    server.abort();
}

#[test]
fn download_helpers_keep_the_file_inside_the_folder() {
    assert_eq!(safe_file_name(Some("report.pdf")), "report.pdf");
    assert_eq!(safe_file_name(Some("..\\..\\evil.exe")), "evil.exe");
    assert_eq!(safe_file_name(Some("a/b/c:d?.txt")), "c_d_.txt");
    assert_eq!(safe_file_name(Some("..")), "download");
    assert_eq!(safe_file_name(Some("  ")), "download");
    assert_eq!(safe_file_name(None), "download");

    let tmp = tempfile::tempdir().unwrap();
    assert_eq!(free_name(tmp.path(), "a.zip"), tmp.path().join("a.zip"));
    std::fs::write(tmp.path().join("a.zip"), b"").unwrap();
    std::fs::write(tmp.path().join("a (1).zip"), b"").unwrap();
    assert_eq!(free_name(tmp.path(), "a.zip"), tmp.path().join("a (2).zip"));
    std::fs::write(tmp.path().join("README"), b"").unwrap();
    assert_eq!(
        free_name(tmp.path(), "README"),
        tmp.path().join("README (1)")
    );

    let made = download_dir(tmp.path(), "new/sub").unwrap();
    assert_eq!(made, tmp.path().join("new").join("sub"));
    assert!(made.is_dir());
    let err = download_dir(tmp.path(), "README").unwrap_err();
    assert!(err.contains("is a file, not a folder"), "{err}");
    let err = download_dir(tmp.path(), "README/sub").unwrap_err();
    assert!(err.contains("cannot create download dir"), "{err}");

    assert_eq!(
        download_event(
            r#"{"method":"Browser.downloadWillBegin","params":{"guid":"g","suggestedFilename":"x.bin"}}"#
        ),
        Some(("g".into(), DownloadEvent::Began(Some("x.bin".into()))))
    );
    assert_eq!(
        download_event(
            r#"{"method":"Browser.downloadProgress","params":{"guid":"g","state":"completed","receivedBytes":5}}"#
        ),
        Some(("g".into(), DownloadEvent::Done(5)))
    );
    assert_eq!(
        download_event(
            r#"{"method":"Browser.downloadProgress","params":{"guid":"g","state":"canceled"}}"#
        ),
        Some(("g".into(), DownloadEvent::Canceled))
    );
    assert_eq!(
        download_event(
            r#"{"method":"Browser.downloadProgress","params":{"guid":"g","state":"inProgress"}}"#
        ),
        None
    );
    assert_eq!(download_event(r#"{"method":"Page.loadEventFired"}"#), None);
    assert_eq!(download_event("not json"), None);
}

#[test]
fn download_needs_a_uid_and_a_folder() {
    let Err(e) = parse_browser(&json!({"action": "download"})) else {
        panic!("download without uid/dir parsed");
    };
    let err = format!("{e:?}");
    assert!(err.contains("uid") && err.contains("dir"), "{err}");
    let args =
        parse_browser(&json!({"action": "download", "uid": "@e3", "dir": "C:\\_Games"})).unwrap();
    assert_eq!(args.dir.as_deref(), Some("C:\\_Games"));
    let argv = bsk_args(&args, "s1").unwrap();
    assert_eq!(
        argv,
        [
            "download",
            "@e3",
            "--timeout",
            "120000ms",
            "--session",
            "s1",
            "--json"
        ]
    );
}

#[tokio::test]
async fn a_denied_host_is_refused_before_any_cdp_call() {
    let _env = ENV_LOCK.lock().await;
    let tmp = tempfile::tempdir().unwrap();
    let (_url, server, seen, _sent) = fake_cdp(vec![], None).await;
    let out = run(
        tmp.path(),
        json!({"action": "navigate", "url": "https://evil.com/"}),
        Some("example.com"),
    )
    .await;
    assert!(
        out.contains("evil.com") && out.contains("allowlist"),
        "{out}"
    );
    assert!(
        !seen.lock().unwrap().iter().any(|m| m == "Page.navigate"),
        "a denied url still reached CDP"
    );
    let out = run(
        tmp.path(),
        json!({"action": "open", "url": "https://example.com/"}),
        None,
    )
    .await;
    assert!(out.contains("(empty)"), "{out}");
    server.abort();
}

/// `browser_setup {action: status}` runs the shared read-only check on the turn's env; a bad
/// action or an unknown key is a schema error, not a check.
#[tokio::test]
async fn browser_setup_reports_the_turn_env_and_rejects_other_input() {
    use harness::tools::ToolError;
    use harness::tools::browser::{
        ACTIVE_PORT_ENV, ALLOWED_DOMAINS_ENV, BSK_ENV, BrowserSetupTool, TRANSPORT_ENV,
    };
    let _env = ENV_LOCK.lock().await;
    let tmp = tempfile::tempdir().unwrap();
    let missing = tmp.path().join("none");
    unsafe {
        std::env::set_var(TRANSPORT_ENV, "cdp");
        std::env::set_var(BSK_ENV, missing.join("bsk.exe"));
        std::env::set_var(ACTIVE_PORT_ENV, missing.join("DevToolsActivePort"));
        std::env::set_var(ALLOWED_DOMAINS_ENV, "example.com");
        std::env::remove_var(LAUNCH_ENV);
    }
    let tool = BrowserSetupTool;
    assert_eq!(tool.def().name, "browser_setup");
    let out = tool
        .call(json!({"action": "status"}), &ctx(tmp.path()))
        .await
        .unwrap();
    for name in [TRANSPORT_ENV, BSK_ENV, ACTIVE_PORT_ENV, ALLOWED_DOMAINS_ENV] {
        unsafe { std::env::remove_var(name) };
    }
    assert!(
        out.starts_with(
            "Transport: none (configured cdp)
"
        ),
        "{out}"
    );
    assert!(out.contains("bsk: not found at "), "{out}");
    assert!(out.contains("CDP: no DevToolsActivePort at "), "{out}");
    assert!(out.contains("Allowed domains: example.com"), "{out}");
    let Err(ToolError::Invalid(msg)) = tool
        .call(json!({"action": "remove"}), &ctx(tmp.path()))
        .await
    else {
        panic!("remove accepted")
    };
    assert!(msg.contains("- action:"), "{msg}");
    let Err(ToolError::Invalid(msg)) = tool
        .call(json!({"action": "install", "reason": 3}), &ctx(tmp.path()))
        .await
    else {
        panic!("a numeric reason accepted")
    };
    assert!(msg.contains("- reason:"), "{msg}");
    let Err(ToolError::Invalid(msg)) = tool
        .call(json!({"action": "status", "x": 1}), &ctx(tmp.path()))
        .await
    else {
        panic!("unknown key accepted")
    };
    assert!(msg.contains("Unrecognized key"), "{msg}");
}

/// `browser_setup install` only writes the request file the bot turns into the owner's card
/// (owner gate C, 2026-10-30); with no bot attached (env unset) it says to ask the owner.
#[tokio::test]
async fn browser_setup_install_writes_the_request_and_installs_nothing() {
    use harness::tools::browser::{BrowserSetupTool, INSTALL_REQUEST_ENV};
    let _env = ENV_LOCK.lock().await;
    let tmp = tempfile::tempdir().unwrap();
    let request = tmp.path().join("bsk-install-request.json");
    unsafe { std::env::remove_var(INSTALL_REQUEST_ENV) };
    let out = BrowserSetupTool
        .call(json!({"action": "install"}), &ctx(tmp.path()))
        .await
        .unwrap();
    assert!(out.starts_with("No bot is attached to this run"), "{out}");
    assert!(!request.exists());
    unsafe { std::env::set_var(INSTALL_REQUEST_ENV, &request) };
    let out = BrowserSetupTool
        .call(
            json!({"action": "install", "reason": " bsk missing "}),
            &ctx(tmp.path()),
        )
        .await
        .unwrap();
    let blocked = tmp.path().join("no-dir").join("x.json");
    unsafe { std::env::set_var(INSTALL_REQUEST_ENV, &blocked) };
    let failed = BrowserSetupTool
        .call(json!({"action": "install"}), &ctx(tmp.path()))
        .await
        .unwrap();
    unsafe { std::env::remove_var(INSTALL_REQUEST_ENV) };
    assert!(
        out.starts_with(&format!(
            "Install requested: after this turn the owner gets an approval card for bsk {}",
            common::browser_status::PIN.version
        )),
        "{out}"
    );
    assert_eq!(
        std::fs::read_to_string(&request).unwrap(),
        r#"{"reason":"bsk missing"}"#
    );
    assert!(failed.starts_with("Install request failed ("), "{failed}");
}

// ── Headless engines: opt-in transports (docs/browser.md#moli, #lightpanda) ──

/// `--lite` = Moli whatever the setting (owner gate B 2026-11-14); `moli` / `lightpanda` name
/// theirs; `auto` = Moli only with `headless_first` (owner 2026-11-14); `cdp` / `bsk` / unset never.
#[test]
fn headless_engines_are_opt_in_and_lite_means_moli() {
    assert_eq!(
        headless_wanted("lightpanda", false, false),
        Some(Transport::Lightpanda)
    );
    assert_eq!(headless_wanted("moli", false, false), Some(Transport::Moli));
    for setting in ["", "auto", "cdp", "bsk", "lightpanda", "moli"] {
        for first in [false, true] {
            assert_eq!(
                headless_wanted(setting, true, first),
                Some(Transport::Moli),
                "{setting} + --lite"
            );
        }
    }
    for setting in ["", "auto", "cdp", "bsk"] {
        assert_eq!(headless_wanted(setting, false, false), None, "{setting}");
    }
    assert_eq!(headless_wanted("auto", false, true), Some(Transport::Moli));
    for setting in ["", "cdp", "bsk"] {
        assert_eq!(
            headless_wanted(setting, false, true),
            None,
            "{setting} + first"
        );
    }
    // A failed start falls back to the normal order, never to a headless engine again.
    assert_eq!(fallback_setting("lightpanda"), "auto");
    assert_eq!(fallback_setting("moli"), "auto");
    assert_eq!(fallback_setting("auto"), "auto");
    assert_eq!(fallback_setting("cdp"), "cdp");
    assert_eq!(fallback_setting(""), "");
    assert_eq!(Transport::Lightpanda.label(), "lightpanda");
    assert_eq!(Transport::Moli.label(), "moli");
}

#[test]
fn moli_serves_with_layout_on_its_own_port() {
    assert_eq!(
        moli_args(9340),
        ["serve", "--layout", "--host", "127.0.0.1", "--port", "9340"]
    );
    let _env = ENV_LOCK.blocking_lock();
    unsafe { std::env::remove_var(MOLI_PORT_ENV) };
    assert_eq!(moli_port(), 9340);
    unsafe { std::env::set_var(MOLI_PORT_ENV, "9450") };
    assert_eq!(moli_port(), 9450);
    for bad in ["0", "x", "70000"] {
        unsafe { std::env::set_var(MOLI_PORT_ENV, bad) };
        assert_eq!(moli_port(), 9340, "{bad}");
    }
    unsafe { std::env::remove_var(MOLI_PORT_ENV) };
}

/// Moli answers `/json/version` as `Browser: Chrome/...`: only the `Moli-Version` key tells it
/// apart (spike 2026-11-14); the reply's websocket is the one to connect to.
#[tokio::test]
async fn moli_is_told_from_chrome_by_its_version_key() {
    let moli = r#"{"Browser":"Chrome/156.0.8078.74","Moli-Version":"1.1.24","webSocketDebuggerUrl":"ws://127.0.0.1:9340/devtools/browser/b9f8"}"#;
    assert_eq!(
        moli_ws_from_version(&format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n{moli}"
        ))
        .as_deref(),
        Some("ws://127.0.0.1:9340/devtools/browser/b9f8")
    );
    assert_eq!(
        moli_ws_from_version(r#"{"Browser":"Chrome/155","webSocketDebuggerUrl":"ws://x"}"#),
        None,
        "real Chrome"
    );
    assert_eq!(moli_ws_from_version("HTTP/1.1 404 Not Found\r\n\r\n"), None);
    async fn serve(body: &'static str) -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            loop {
                let Ok((mut s, _)) = listener.accept().await else {
                    return;
                };
                let mut buf = [0u8; 512];
                let _ = tokio::io::AsyncReadExt::read(&mut s, &mut buf).await;
                let reply = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                );
                // Keep the socket open like a keep-alive server: the reader must stop at `}`.
                let _ = tokio::io::AsyncWriteExt::write_all(&mut s, reply.as_bytes()).await;
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
        });
        port
    }
    let started = std::time::Instant::now();
    assert_eq!(
        moli_ws_url(serve(r#"{"Moli-Version":"1.1.24","webSocketDebuggerUrl":"ws://m"}"#).await)
            .await
            .as_deref(),
        Some("ws://m")
    );
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "stopped at the closing brace"
    );
    assert_eq!(
        moli_ws_url(serve(r#"{"Browser": "Chrome/155"}"#).await).await,
        None
    );
    let dead = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = dead.local_addr().unwrap().port();
    drop(dead);
    assert_eq!(moli_ws_url(port).await, None);
}

/// `--lite` with no Moli installed falls back to the normal order (CDP over the fake) and the
/// first reply says why, once; a port held by something else is named.
#[tokio::test]
async fn a_lite_turn_without_moli_falls_back_to_cdp_and_says_why() {
    let _env = ENV_LOCK.lock().await;
    let tmp = tempfile::tempdir().unwrap();
    let (url, server, _seen, _sent) = fake_cdp(vec![], None).await;
    point_at(tmp.path(), &url);
    let free = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = free.local_addr().unwrap().port();
    drop(free);
    unsafe { std::env::set_var(TRANSPORT_ENV, "auto") };
    unsafe { std::env::set_var(LITE_ENV, "1") };
    unsafe { std::env::set_var(MOLI_ENV, tmp.path().join("no-moli.exe")) };
    unsafe { std::env::set_var(MOLI_PORT_ENV, port.to_string()) };
    let tool = BrowserTool::default();
    let out = call_tool(&tool, tmp.path(), json!({"action": "pages"})).await;
    assert!(out.contains("via cdp"), "{out}");
    assert!(
        out.contains("moli unavailable (moli is not installed: `!browser install moli` (owner), or set [browser] moli_path); using the normal order (transport auto)"),
        "{out}"
    );
    let again = call_tool(&tool, tmp.path(), json!({"action": "pages"})).await;
    assert!(!again.contains("moli unavailable"), "said once: {again}");
    // Something that is not Moli on the port: refused with the port named.
    let squatter = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let held = squatter.local_addr().unwrap().port();
    unsafe { std::env::set_var(MOLI_PORT_ENV, held.to_string()) };
    let (url, server2, _seen, _sent) = fake_cdp(vec![], None).await;
    point_at(tmp.path(), &url);
    let out = call_tool(
        &BrowserTool::default(),
        tmp.path(),
        json!({"action": "pages"}),
    )
    .await;
    assert!(
        out.contains(&format!(
            "port {held} is taken by something that is not Moli"
        )),
        "{out}"
    );
    drop(squatter);
    for key in [TRANSPORT_ENV, LITE_ENV, MOLI_ENV, MOLI_PORT_ENV] {
        unsafe { std::env::remove_var(key) };
    }
    server.abort();
    server2.abort();
}

/// A fake Moli: `/json/version` with `Moli-Version` and `ws` as its browser websocket.
async fn fake_moli(ws: String) -> (u16, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let handle = tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = listener.accept().await else {
                return;
            };
            let body = json!({"Browser": "Chrome/156", "Moli-Version": "1.1.24", "webSocketDebuggerUrl": ws}).to_string();
            let mut buf = [0u8; 512];
            let _ = tokio::io::AsyncReadExt::read(&mut s, &mut buf).await;
            let reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = tokio::io::AsyncWriteExt::write_all(&mut s, reply.as_bytes()).await;
        }
    });
    (port, handle)
}

/// headless_first (owner 2026-11-14): an `auto` turn starts on Moli and its first reply says how
/// to get out; `switch chrome` moves to the normal order (CDP here) with page and uids gone; a bad
/// or missing engine is refused; with the key off `auto` goes straight to CDP.
#[tokio::test]
async fn headless_first_starts_on_moli_and_switch_moves_to_chrome() {
    let _env = ENV_LOCK.lock().await;
    let tmp = tempfile::tempdir().unwrap();
    let (moli_ws, moli_cdp, _mseen, _msent) = fake_cdp(vec![], None).await;
    let (moli_port, moli_http) = fake_moli(moli_ws).await;
    let (chrome_ws, chrome_cdp, _cseen, _csent) = fake_cdp(vec![], None).await;
    point_at(tmp.path(), &chrome_ws);
    unsafe { std::env::set_var(TRANSPORT_ENV, "auto") };
    unsafe { std::env::set_var(HEADLESS_FIRST_ENV, "1") };
    unsafe { std::env::set_var(MOLI_PORT_ENV, moli_port.to_string()) };
    unsafe { std::env::remove_var(LITE_ENV) };
    unsafe { std::env::set_var(BSK_ENV, tmp.path().join("no-bsk.exe")) };
    let tool = BrowserTool::default();
    let first = call_tool(&tool, tmp.path(), json!({"action": "pages"})).await;
    assert!(first.contains("via moli"), "{first}");
    assert!(first.ends_with(HEADLESS_HINT), "{first}");
    let again = call_tool(&tool, tmp.path(), json!({"action": "pages"})).await;
    assert!(again.ends_with(HEADLESS_HINT), "every Moli reply: {again}");
    let bad = call_tool(
        &tool,
        tmp.path(),
        json!({"action": "switch", "engine": "firefox"}),
    )
    .await;
    assert!(bad.contains("\"chrome\" or \"headless\""), "{bad}");
    let missing = call_tool(&tool, tmp.path(), json!({"action": "switch"})).await;
    assert!(missing.contains("engine"), "{missing}");
    let sw = call_tool(
        &tool,
        tmp.path(),
        json!({"action": "switch", "engine": "chrome"}),
    )
    .await;
    assert_eq!(
        sw,
        "Switched from moli to cdp.\nNo page is open: call open with the url, then snapshot."
    );
    let after = call_tool(&tool, tmp.path(), json!({"action": "pages"})).await;
    assert!(
        after.contains("via cdp") && !after.contains(HEADLESS_HINT),
        "{after}"
    );
    // Key off: `auto` never probes Moli.
    unsafe { std::env::remove_var(HEADLESS_FIRST_ENV) };
    let (chrome2, chrome_cdp2, _s, _f) = fake_cdp(vec![], None).await;
    point_at(tmp.path(), &chrome2);
    let off = call_tool(
        &BrowserTool::default(),
        tmp.path(),
        json!({"action": "pages"}),
    )
    .await;
    assert!(
        off.contains("via cdp") && !off.contains(HEADLESS_HINT),
        "{off}"
    );
    for key in [TRANSPORT_ENV, MOLI_PORT_ENV, BSK_ENV] {
        unsafe { std::env::remove_var(key) };
    }
    for h in [moli_cdp, moli_http, chrome_cdp, chrome_cdp2] {
        h.abort();
    }
}

/// headless_first with no Moli: the normal order at once, the reason said, no hint; a `--lite`
/// turn may not switch to Chrome.
#[tokio::test]
async fn headless_first_without_moli_falls_back_and_lite_refuses_chrome() {
    let _env = ENV_LOCK.lock().await;
    let tmp = tempfile::tempdir().unwrap();
    let (url, server, _seen, _sent) = fake_cdp(vec![], None).await;
    point_at(tmp.path(), &url);
    let free = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = free.local_addr().unwrap().port();
    drop(free);
    unsafe { std::env::set_var(TRANSPORT_ENV, "auto") };
    unsafe { std::env::set_var(HEADLESS_FIRST_ENV, "1") };
    unsafe { std::env::set_var(MOLI_ENV, tmp.path().join("no-moli.exe")) };
    unsafe { std::env::set_var(MOLI_PORT_ENV, port.to_string()) };
    unsafe { std::env::set_var(BSK_ENV, tmp.path().join("no-bsk.exe")) };
    let out = call_tool(
        &BrowserTool::default(),
        tmp.path(),
        json!({"action": "pages"}),
    )
    .await;
    assert!(out.contains("via cdp"), "{out}");
    assert!(out.contains("moli unavailable"), "{out}");
    assert!(!out.contains(HEADLESS_HINT), "{out}");
    unsafe { std::env::set_var(LITE_ENV, "1") };
    let lite = call_tool(
        &BrowserTool::default(),
        tmp.path(),
        json!({"action": "switch", "engine": "chrome"}),
    )
    .await;
    assert!(lite.contains("--lite turn (headless only)"), "{lite}");
    for key in [
        TRANSPORT_ENV,
        HEADLESS_FIRST_ENV,
        MOLI_ENV,
        MOLI_PORT_ENV,
        BSK_ENV,
        LITE_ENV,
    ] {
        unsafe { std::env::remove_var(key) };
    }
    server.abort();
}

/// The text wait also reads `textContent` (Moli's `innerText` misses nodes added after load).
#[test]
fn the_text_wait_reads_text_content_too() {
    let js = wait_for_js(None, Some("Late text"), 1000);
    assert!(
        js.contains(
            "document.body.innerText.includes(needle) || document.body.textContent.includes(needle)"
        ),
        "{js}"
    );
}

/// What the spike proved broken is refused with a reason; the rest passes.
#[test]
fn lightpanda_refuses_download_and_click_at_only() {
    for action in ["download", "click_at"] {
        let err = lightpanda_gate(action).unwrap_err();
        assert!(err.contains("lightpanda") && err.contains(action), "{err}");
    }
    for action in [
        "pages",
        "open",
        "navigate",
        "snapshot",
        "click",
        "type",
        "press",
        "eval",
        "screenshot",
        "wait_for",
        "scroll",
        "hover",
        "select_option",
        "refresh",
        "close",
    ] {
        assert!(lightpanda_gate(action).is_ok(), "{action}");
    }
}

#[test]
fn lightpanda_command_splits_and_gets_the_serve_flags() {
    let (prog, args) = lightpanda_argv(DEFAULT_LIGHTPANDA_COMMAND, 9339).unwrap();
    assert_eq!(prog, "wsl.exe");
    assert_eq!(
        args,
        [
            "-d",
            "Ubuntu-24.04",
            "--cd",
            "~",
            "-e",
            ".local/bin/lightpanda",
            "serve",
            "--host",
            "127.0.0.1",
            "--port",
            "9339"
        ]
    );
    let (prog, args) = lightpanda_argv("\"C:/my tools/lp.exe\" --x", 1).unwrap();
    assert_eq!(
        (prog.as_str(), args[0].as_str()),
        ("C:/my tools/lp.exe", "--x")
    );
    // Blank = the default launcher.
    assert_eq!(lightpanda_argv("  ", 1).unwrap().0, "wsl.exe");
    assert!(lightpanda_argv("\"unclosed", 1).is_err());
}

#[test]
fn lightpanda_port_reads_the_env_and_defaults() {
    let _env = ENV_LOCK.blocking_lock();
    unsafe { std::env::remove_var(LIGHTPANDA_PORT_ENV) };
    assert_eq!(lightpanda_port(), 9339);
    unsafe { std::env::set_var(LIGHTPANDA_PORT_ENV, "9400") };
    assert_eq!(lightpanda_port(), 9400);
    for bad in ["0", "x", "70000"] {
        unsafe { std::env::set_var(LIGHTPANDA_PORT_ENV, bad) };
        assert_eq!(lightpanda_port(), 9339, "{bad}");
    }
    unsafe { std::env::remove_var(LIGHTPANDA_PORT_ENV) };
}

/// `/json/version` names the server: Lightpanda is recognised, Chrome and a dead port are not.
#[tokio::test]
async fn lightpanda_running_tells_it_from_chrome_and_silence() {
    async fn serve(body: &'static str) -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            loop {
                let Ok((mut s, _)) = listener.accept().await else {
                    return;
                };
                let mut buf = [0u8; 512];
                let _ = tokio::io::AsyncReadExt::read(&mut s, &mut buf).await;
                let reply = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = tokio::io::AsyncWriteExt::write_all(&mut s, reply.as_bytes()).await;
            }
        });
        port
    }
    assert!(lightpanda_running(serve(r#"{"Browser": "Lightpanda/1.0"}"#).await).await);
    assert!(!lightpanda_running(serve(r#"{"Browser": "Chrome/155"}"#).await).await);
    let dead = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = dead.local_addr().unwrap().port();
    drop(dead);
    assert!(!lightpanda_running(port).await);
}

/// A lightpanda that cannot start falls back to the normal order (here CDP over the fake) and
/// the first reply says why.
#[tokio::test]
async fn a_lightpanda_that_cannot_start_falls_back_to_cdp() {
    let _env = ENV_LOCK.lock().await;
    let tmp = tempfile::tempdir().unwrap();
    let (url, server, _seen, _sent) = fake_cdp(vec![], None).await;
    point_at(tmp.path(), &url);
    let free = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = free.local_addr().unwrap().port();
    drop(free);
    unsafe { std::env::set_var(TRANSPORT_ENV, "lightpanda") };
    unsafe { std::env::set_var(LIGHTPANDA_ENV, "saengharness-no-such-lightpanda-xyz") };
    unsafe { std::env::set_var(LIGHTPANDA_PORT_ENV, port.to_string()) };
    let tool = BrowserTool::default();
    let out = call_tool(&tool, tmp.path(), json!({"action": "pages"})).await;
    assert!(out.contains("via cdp"), "{out}");
    assert!(out.contains("lightpanda unavailable"), "{out}");
    let again = call_tool(&tool, tmp.path(), json!({"action": "pages"})).await;
    assert!(
        !again.contains("lightpanda unavailable"),
        "said once: {again}"
    );
    // `--lite` means Moli now (owner gate B, 2026-11-14), even with `transport = "lightpanda"`:
    // no Moli here, so the same fallback, named for moli.
    unsafe { std::env::set_var(LITE_ENV, "1") };
    unsafe { std::env::set_var(MOLI_ENV, tmp.path().join("no-moli.exe")) };
    let (url, server2, _seen, _sent) = fake_cdp(vec![], None).await;
    point_at(tmp.path(), &url);
    let out = call_tool(
        &BrowserTool::default(),
        tmp.path(),
        json!({"action": "pages"}),
    )
    .await;
    assert!(
        out.contains("moli unavailable") && out.contains("via cdp"),
        "{out}"
    );
    for key in [
        MOLI_ENV,
        TRANSPORT_ENV,
        LIGHTPANDA_ENV,
        LIGHTPANDA_PORT_ENV,
        LITE_ENV,
        ACTIVE_PORT_ENV,
    ] {
        unsafe { std::env::remove_var(key) };
    }
    server.abort();
    server2.abort();
}
