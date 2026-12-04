//! Computer use (owner 2026-11-10, docs/computer.md): config + turn env, the child env
//! allowlist + telemetry switch, the four tool specs, and the `computer_use` actions against a
//! stub cua-driver (what the driver is asked, the sticky target, refusals, element cap, image
//! shrink; owner 2026-11-15: z order, hidden windows, degraded captures, `capture text=`,
//! `launch_app` lock, `wait text=`, input lost in transport). Live driver:
//! `tests/smoke_tool_computer.rs`.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine as _;
use bot::computer::{self, Computer, Target};
use bot::craft::{Gateway, Server};
use serde_json::{Map, Value, json};

fn settings(toml: &str) -> common::config::Settings {
    static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("computer-test-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("config.toml");
    std::fs::write(&file, toml).unwrap();
    common::config::load(&file, |_| None).unwrap()
}

#[test]
fn the_command_splits_like_a_shell_and_blank_or_broken_is_off() {
    let s = settings("[computer]\ncommand = \"'C:\\\\x y\\\\cua-driver.exe' mcp\"\n");
    assert_eq!(
        computer::argv(&s).unwrap(),
        ["C:\\x y\\cua-driver.exe", "mcp"]
    );
    assert!(computer::argv(&settings("[computer]\ncommand = \"\"\n")).is_none());
    assert!(computer::argv(&settings("[computer]\ncommand = \"'open\"\n")).is_none());
}

#[test]
fn the_turn_env_round_trips_and_is_empty_without_a_command() {
    let s = settings("[computer]\ncommand = \"cua-driver-xyz mcp\"\n");
    let env: std::collections::HashMap<String, String> =
        computer::turn_env(&s, std::path::Path::new("C:\\s"))
            .into_iter()
            .collect();
    assert_eq!(env[computer::ARGV_ENV], r#"["cua-driver-xyz","mcp"]"#);
    assert!(env[computer::CATALOG_ENV].ends_with(computer::CATALOG_NAME));
    assert!(computer::from_env(&|k| env.get(k).cloned()).is_some());
    assert!(computer::from_env(&|_| None).is_none());
    assert!(computer::from_env(&|k| (k == computer::ARGV_ENV).then(|| "nope".into())).is_none());
    assert!(computer::from_env(&|k| (k == computer::ARGV_ENV).then(|| "[]".into())).is_none());
    assert!(
        computer::turn_env(
            &settings("[computer]\ncommand = \"\"\n"),
            std::path::Path::new("C:\\s")
        )
        .is_empty()
    );
}

#[test]
fn the_server_gets_the_allowlist_and_telemetry_off() {
    let env = computer::child_env([
        ("PATH".to_string(), "p".to_string()),
        ("DISCORD_TOKEN".to_string(), "secret".to_string()),
        (
            "CUA_DRIVER_RS_TELEMETRY_ENABLED".to_string(),
            "1".to_string(),
        ),
    ]);
    assert_eq!(
        env,
        [
            ("PATH".to_string(), "p".to_string()),
            (
                "CUA_DRIVER_RS_TELEMETRY_ENABLED".to_string(),
                "0".to_string()
            )
        ]
    );
}

#[test]
fn the_specs_are_the_compact_tool_then_the_gateway_three() {
    let specs = computer::specs();
    let names: Vec<&str> = specs.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "computer_use",
            "computer__find",
            "computer__schema",
            "computer__call"
        ]
    );
    let schema = specs[0].parameters.to_string();
    assert!(schema.len() < 4_000, "schema is {} bytes", schema.len());
    assert!(schema.contains("\"capture\"") && schema.contains("\"element\""));
    assert!(!schema.contains("delivery_mode") && !schema.contains("window_id"));
}

#[test]
fn key_combos_map_mac_names_to_windows_ones() {
    assert_eq!(computer::key_combo("cmd+shift+T"), ["win", "shift", "t"]);
    assert_eq!(computer::key_combo("return"), ["enter"]);
    assert_eq!(computer::key_combo(" ctrl + s "), ["ctrl", "s"]);
    assert!(computer::key_combo("+").is_empty());
}

/// A fake cua-driver: records every call; answers `list_windows` (a cloaked window in front,
/// one with no z order), `get_window_state` (`elements` elements + a tiny PNG; `query`
/// projected; `degraded` when empty; chrome's coverage gap), `verify_state`, `launch_app`
/// (`charmap` lists its window, `slowpad` shows one on the second poll, `ghost` never,
/// `nope` unknown), input tools and `get_desktop_state`.
struct Stub {
    calls: Arc<Mutex<Vec<(String, Value)>>>,
    elements: usize,
    big_png: bool,
    /// A tool whose call is lost in transport (the request went out, no reply came back).
    fail: Option<&'static str>,
    /// The driver's idle TTL ended its session: every call but `start_session` is refused.
    ended: bool,
}

/// The window id the stub's hidden probe reports as cloaked (`TextInputHost.exe`, frontmost).
const CLOAKED: u64 = 30;

/// A 1x1 PNG (base64) and a noisy 2000x1500 one (> 1 MB base64) when `big`.
fn png(big: bool) -> String {
    let (w, h) = if big { (2000, 1500) } else { (1, 1) };
    let img = image::RgbImage::from_fn(w, h, |x, y| {
        let v = (x.wrapping_mul(2654435761) ^ y.wrapping_mul(40503)) as u8;
        image::Rgb([v, v.wrapping_mul(3), v.wrapping_mul(7)])
    });
    let mut out = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb8(img)
        .write_to(&mut out, image::ImageFormat::Png)
        .unwrap();
    base64::engine::general_purpose::STANDARD.encode(out.get_ref())
}

impl Server for Stub {
    fn list(&mut self) -> Result<Vec<Value>, String> {
        Ok(vec![
            json!({"name": "list_windows", "description": "List every top-level window"}),
            json!({"name": "get_window_state", "description": "Walk a window", "inputSchema": {"type": "object", "properties": {"pid": {"type": "integer"}}}}),
            json!({"name": "get_desktop_state", "description": "Full display"}),
            json!({"name": "click", "description": "Left-click"}),
            json!({"name": "double_click", "description": "Double"}),
            json!({"name": "drag", "description": "Drag"}),
            json!({"name": "scroll", "description": "Scroll"}),
            json!({"name": "type_text", "description": "Type"}),
            json!({"name": "press_key", "description": "Key"}),
            json!({"name": "hotkey", "description": "Combo"}),
            json!({"name": "set_value", "description": "Set"}),
            json!({"name": "bring_to_front", "description": "Front"}),
            json!({"name": "launch_app", "description": "Launch"}),
            json!({"name": "list_apps", "description": "Apps"}),
            json!({"name": "zoom", "description": "Zoom"}),
            json!({"name": "verify_state", "description": "Verify"}),
            json!({"name": "clipboard_read", "description": "Read the clipboard"}),
            json!({"name": "start_session", "description": "Start a session"}),
        ])
    }
    fn call(&mut self, _name: &str, _args: Value) -> Result<(String, bool), String> {
        unreachable!("computer uses call_raw")
    }
    fn call_raw(&mut self, name: &str, args: Value) -> Result<Value, String> {
        let mut calls = self.calls.lock().unwrap();
        calls.push((name.into(), args.clone()));
        if self.fail == Some(name) {
            return Err(format!("timed out after 600s on tools/call {name}"));
        }
        if name == "start_session" {
            self.ended = false;
        } else if self.ended {
            return Ok(json!({"content": [{"type": "text", "text":
                "this session has ended; call start_session explicitly to reuse its label"}],
                "isError": true}));
        }
        let slowpad_polls = calls
            .iter()
            .filter(|(n, a)| n == "list_windows" && a["pid"] == 701)
            .count();
        drop(calls);
        let labels: Vec<String> = (0..self.elements).map(|i| format!("B{i}")).collect();
        Ok(match name {
            "list_windows" => {
                let all = json!([
                    {"app_name": "cua-driver.exe", "title": "Cua.AgentCursorOverlay", "pid": 1, "window_id": 10, "z_index": 0},
                    {"app_name": "explorer.exe", "title": "Program Manager", "pid": 2, "window_id": 20, "z_index": 9},
                    {"app_name": "TextInputHost.exe", "title": "Windows Input Experience", "pid": 3, "window_id": CLOAKED, "z_index": 12},
                    {"app_name": "chrome.exe", "title": "Google Keep - Google Chrome", "pid": 18000, "window_id": 8655108, "z_index": 3},
                    {"app_name": "LINE.exe", "title": "LINE", "pid": 4, "window_id": 40, "z_index": null},
                    {"app_name": "notepad.exe", "title": "Untitled - Notepad", "pid": 500, "window_id": 600, "z_index": 1, "minimized": true}]);
                let windows: Vec<Value> = match args["pid"].as_u64() {
                    None => all.as_array().unwrap().clone(),
                    Some(701) if slowpad_polls >= 2 => vec![
                        json!({"app_name": "slowpad.exe", "title": "Slow Pad", "pid": 701, "window_id": 7010, "z_index": 0}),
                    ],
                    Some(pid) => all
                        .as_array()
                        .unwrap()
                        .iter()
                        .filter(|w| w["pid"] == pid)
                        .cloned()
                        .collect(),
                };
                json!({"content": [{"type": "text", "text": "windows"}],
                    "structuredContent": {"windows": windows}})
            }
            "get_window_state" => {
                let query = args["query"].as_str().map(str::to_lowercase);
                let elements: Vec<Value> = labels
                    .iter()
                    .enumerate()
                    .filter(|(_, l)| query.as_ref().is_none_or(|q| l.to_lowercase().contains(q)))
                    .map(|(i, l)| {
                        json!({"element_index": i, "role": "Button", "label": l,
                        "enabled": i != 1, "frame": {"x": 10, "y": 20, "w": 30, "h": 40}})
                    })
                    .collect();
                let mut sc = json!({"snapshot_id": "s00000007",
                    "total_element_count": labels.len(), "returned_element_count": elements.len(),
                    "elements": elements, "screenshot_width": 1456, "screenshot_height": 782});
                if labels.is_empty() {
                    sc["degraded"] = json!(true);
                    sc["degraded_reason"] =
                        json!("ax_tree_empty: the UIA walk returned no actionable elements.");
                    sc["escalation"] = json!({"recommended": "px",
                        "reason": "non-AX surface — act by pixel (x,y) off the screenshot"});
                }
                if args["pid"] == 18000 {
                    sc["capture_coverage"] = json!({
                        "browser_chrome": {"status": "not_observable_in_window_scope"},
                        "recovery": {"inspect": "get_desktop_state"}});
                }
                json!({"content": [{"type": "text", "text": "tree"},
                    {"type": "image", "mimeType": "image/png", "data": png(self.big_png)}],
                    "structuredContent": sc})
            }
            "verify_state" => {
                let needle = args["expect"][0]["element"]["selector"]["label_contains"]
                    .as_str()
                    .unwrap()
                    .to_lowercase();
                match labels
                    .iter()
                    .position(|l| l.to_lowercase().contains(&needle))
                {
                    Some(i) => json!({"content": [], "structuredContent": {"status": "satisfied",
                        "elapsed_ms": 470, "stable": true, "samples": 2, "predicates": [{"index": 0,
                        "status": "satisfied", "unknown_reason": null, "observed_json":
                        json!({"element_index": i, "role": "Button", "label": labels[i]}).to_string()}]}}),
                    None => json!({"content": [], "structuredContent": {"status": "unknown",
                        "elapsed_ms": args["timeout_ms"], "stable": false, "samples": 4,
                        "predicates": [{"index": 0, "status": "unknown",
                        "unknown_reason": "observation_unavailable"}]}}),
                }
            }
            "launch_app" => {
                let (pid, running, windows) = match args["name"].as_str().unwrap() {
                    "charmap" => (
                        700,
                        true,
                        json!([{"title": "Character Map", "window_id": 7000, "z_index": 0, "is_on_screen": true}]),
                    ),
                    "slowpad" => (701, true, json!([])),
                    "ghost" => (702, true, json!([])),
                    other => {
                        return Ok(json!({"content": [{"type": "text", "text":
                            format!("App \"{other}\" was not found in shell:AppsFolder")}], "isError": true}));
                    }
                };
                json!({"content": [{"type": "text", "text": format!("Launched (pid {pid})")}],
                    "structuredContent": {"pid": pid, "running": running, "windows": windows}})
            }
            "get_desktop_state" => json!({"content": [
                {"type": "image", "mimeType": "image/png", "data": png(false)},
                {"type": "text", "text": "desktop screenshot 1920x1080 px"}]}),
            "clipboard_read" => json!({"content": [{"type": "text", "text": "clip"}]}),
            _ => json!({"content": [{"type": "text", "text": format!("ok {name}")}]}),
        })
    }
}

type Calls = Arc<Mutex<Vec<(String, Value)>>>;

fn computer_with(elements: usize, big_png: bool) -> (Computer, Calls) {
    stub(elements, big_png, None)
}

/// A stub whose `fail` tool is lost in transport.
fn computer_failing(fail: &'static str) -> (Computer, Calls) {
    stub(3, false, Some(fail))
}

fn stub(elements: usize, big_png: bool, fail: Option<&'static str>) -> (Computer, Calls) {
    stub_ended(elements, big_png, fail, false)
}

fn stub_ended(
    elements: usize,
    big_png: bool,
    fail: Option<&'static str>,
    ended: bool,
) -> (Computer, Calls) {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let c = calls.clone();
    let gw = Gateway::new(
        vec!["cua".into()],
        None,
        Box::new(move || {
            Ok(Box::new(Stub {
                calls: c.clone(),
                elements,
                big_png,
                fail,
                ended,
            }) as Box<dyn Server>)
        }),
    )
    .with_label(computer::SERVER, computer::FIND);
    let mut computer = Computer::new(gw);
    computer.hidden = |id| id == CLOAKED;
    (computer, calls)
}

/// cua-driver ends an idle session after ~600 s (thread TH16, 16:25:29 ->
/// 16:35:47); the reply is a driver refusal, not a transport failure, so the server is not
/// restarted. One `start_session` (with the call's own label when it has one) and one retry.
#[test]
fn an_ended_driver_session_is_restarted_and_the_call_retried_once() {
    let (mut c, calls) = stub_ended(3, false, None, true);
    let r = c.run(&Target::Use, args(json!({"action": "list_windows"})));
    assert!(!r.is_error, "{}", r.text);
    assert!(r.text.contains("chrome.exe"), "{}", r.text);
    let names: Vec<String> = calls
        .lock()
        .unwrap()
        .iter()
        .map(|(n, _)| n.clone())
        .collect();
    assert_eq!(names, ["list_windows", "start_session", "list_windows"]);
    assert_eq!(calls.lock().unwrap()[1].1, json!({}));

    let (mut c, calls) = stub_ended(3, false, None, true);
    let r = c.run(
        &Target::Call,
        args(json!({"name": "clipboard_read", "args": {"session": "nox"}})),
    );
    assert!(!r.is_error && r.text == "clip", "{}", r.text);
    assert_eq!(
        last(&calls),
        ("clipboard_read".into(), json!({"session": "nox"}))
    );
    assert_eq!(calls.lock().unwrap()[1].1, json!({"session": "nox"}));
}

fn args(v: Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap()
}

fn last(calls: &Calls) -> (String, Value) {
    calls.lock().unwrap().last().cloned().unwrap()
}

#[test]
fn list_windows_runs_front_to_back_without_the_shell_or_hidden_windows() {
    // cua: a higher z_index is closer to the front, null = unknown (last). The cloaked
    // TextInputHost window (z 12, frontmost by number) is not shown.
    let (mut c, _) = computer_with(0, false);
    let r = c.run(&Target::Use, args(json!({"action": "list_windows"})));
    assert!(!r.is_error, "{}", r.text);
    assert_eq!(
        r.text,
        "pid=18000 window_id=8655108 chrome.exe \"Google Keep - Google Chrome\"\npid=500 window_id=600 notepad.exe \"Untitled - Notepad\" (minimized)\npid=4 window_id=40 LINE.exe \"LINE\""
    );
}

#[test]
fn the_real_hidden_probe_flags_the_shell_window_and_keeps_an_unreadable_one() {
    assert!(!computer::hidden_window(0));
    assert!(!computer::hidden_window(u64::from(u32::MAX)));
    #[cfg(windows)]
    {
        // SAFETY: no arguments; returns the shell's desktop window (Progman) or null.
        let shell = unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetShellWindow() };
        if !shell.is_null() {
            assert!(
                computer::hidden_window(shell as usize as u64),
                "Program Manager is a WS_EX_TOOLWINDOW"
            );
        }
    }
}

#[test]
fn a_capture_lists_elements_sticks_the_target_and_a_click_uses_it() {
    let (mut c, calls) = computer_with(3, false);
    let r = c.run(
        &Target::Use,
        args(json!({"action": "capture", "app": "chrome"})),
    );
    assert!(!r.is_error, "{}", r.text);
    assert!(r.text.starts_with("window \"Google Keep - Google Chrome\" pid=18000 window_id=8655108 screenshot 1456x782\nelements=3"), "{}", r.text);
    assert!(
        r.text.contains("[1] Button \"B1\" (disabled) @10,20 30x40"),
        "{}",
        r.text
    );
    assert_eq!(r.images.len(), 1);
    assert_eq!(r.images[0].0, "image/png");
    let (name, a) = last(&calls);
    assert_eq!(name, "get_window_state");
    assert_eq!(a, json!({"pid": 18000, "window_id": 8655108}));
    assert_eq!(
        c.target.as_ref().unwrap().snapshot_id.as_deref(),
        Some("s00000007")
    );

    // The click goes to the same window with the element + snapshot, no app needed.
    let r = c.run(
        &Target::Use,
        args(json!({"action": "click", "element": 2, "modifiers": ["ctrl"]})),
    );
    assert!(!r.is_error, "{}", r.text);
    assert_eq!(
        last(&calls),
        (
            "click".into(),
            json!({"pid": 18000, "window_id": 8655108, "element_index": 2, "snapshot_id": "s00000007", "button": "left", "modifier": ["ctrl"]})
        )
    );
    let r = c.run(
        &Target::Use,
        args(json!({"action": "right_click", "coordinate": [5, 6]})),
    );
    assert!(!r.is_error);
    assert_eq!(last(&calls).1["button"], "right");
    assert_eq!(last(&calls).1["x"], 5);
    c.run(
        &Target::Use,
        args(json!({"action": "double_click", "element": 0})),
    );
    assert_eq!(last(&calls).0, "double_click");
    assert!(last(&calls).1.get("button").is_none());

    // Other input actions.
    c.run(&Target::Use, args(json!({"action": "type", "text": "hi"})));
    assert_eq!(
        last(&calls),
        (
            "type_text".into(),
            json!({"pid": 18000, "window_id": 8655108, "text": "hi"})
        )
    );
    c.run(
        &Target::Use,
        args(json!({"action": "key", "keys": "ctrl+s"})),
    );
    assert_eq!(
        last(&calls),
        (
            "hotkey".into(),
            json!({"pid": 18000, "window_id": 8655108, "keys": ["ctrl", "s"]})
        )
    );
    c.run(
        &Target::Use,
        args(json!({"action": "key", "keys": "Return"})),
    );
    assert_eq!(
        last(&calls),
        (
            "press_key".into(),
            json!({"pid": 18000, "window_id": 8655108, "key": "enter"})
        )
    );
    c.run(
        &Target::Use,
        args(json!({"action": "scroll", "direction": "down", "amount": 99})),
    );
    assert_eq!(last(&calls).1["amount"], 50);
    c.run(
        &Target::Use,
        args(json!({"action": "drag", "from_coordinate": [1, 2], "to_coordinate": [3, 4]})),
    );
    assert_eq!(
        last(&calls).1,
        json!({"pid": 18000, "window_id": 8655108, "from_x": 1, "from_y": 2, "to_x": 3, "to_y": 4})
    );
    c.run(
        &Target::Use,
        args(json!({"action": "set_value", "element": 1, "value": "Blue"})),
    );
    assert_eq!(last(&calls).1["value"], "Blue");
    c.run(
        &Target::Use,
        args(json!({"action": "zoom", "region": [10, 20, 100, 50]})),
    );
    // cua-driver 0.21 zoom takes corners: [x, y, w, h] -> x1,y1,x2,y2 (thread
    // TH16: x/y/width/height got "Missing required region coordinates").
    assert_eq!(
        last(&calls).1,
        json!({"pid": 18000, "window_id": 8655108, "x1": 10, "y1": 20, "x2": 110, "y2": 70})
    );
    c.run(&Target::Use, args(json!({"action": "focus_app"})));
    assert_eq!(
        last(&calls),
        (
            "bring_to_front".into(),
            json!({"pid": 18000, "window_id": 8655108})
        )
    );
}

#[test]
fn without_a_capture_the_frontmost_window_is_the_target_and_bad_args_are_refused() {
    let (mut c, calls) = computer_with(0, false);
    let r = c.run(
        &Target::Use,
        args(json!({"action": "click", "coordinate": [1, 1]})),
    );
    assert!(!r.is_error, "{}", r.text);
    assert_eq!(
        last(&calls).1["pid"],
        18000,
        "frontmost = highest z_index, the cloaked window skipped"
    );
    for (a, needle) in [
        (json!({"action": "click"}), "element="),
        (json!({"action": "fly"}), "unknown action"),
        (json!({"action": "scroll"}), "direction="),
        (json!({"action": "type"}), "text="),
        (json!({"action": "key", "keys": "+"}), "empty combo"),
        (json!({"action": "set_value", "value": "x"}), "element="),
        (
            json!({"action": "drag", "from_element": 1, "to_element": 2}),
            "from_coordinate",
        ),
        (json!({"action": "zoom", "region": [1, 2]}), "4 integers"),
        (json!({"action": "launch_app"}), "app="),
        (
            json!({"action": "capture", "app": "no-such-app"}),
            "no on-screen window matches",
        ),
    ] {
        let r = c.run(&Target::Use, args(a.clone()));
        assert!(r.is_error && r.text.contains(needle), "{a}: {}", r.text);
    }
}

#[test]
fn capture_modes_screen_and_capture_after() {
    let (mut c, calls) = computer_with(2, false);
    let r = c.run(
        &Target::Use,
        args(json!({"action": "capture", "mode": "ax", "app": "notepad"})),
    );
    assert!(
        r.images.is_empty() && r.text.contains("[0] Button"),
        "{}",
        r.text
    );
    assert_eq!(last(&calls).1["include_screenshot"], false);
    let r = c.run(
        &Target::Use,
        args(json!({"action": "capture", "mode": "vision"})),
    );
    assert!(
        r.images.len() == 1 && !r.text.contains("[0] Button"),
        "{}",
        r.text
    );
    assert_eq!(last(&calls).1["capture_mode"], "vision");
    let r = c.run(
        &Target::Use,
        args(json!({"action": "capture", "app": "screen"})),
    );
    assert_eq!(last(&calls).0, "get_desktop_state");
    assert!(
        r.images.len() == 1 && r.text.contains("desktop screenshot"),
        "{}",
        r.text
    );
    assert_eq!(
        c.target.as_ref().unwrap().pid,
        500,
        "screen capture keeps the sticky target"
    );

    let r = c.run(
        &Target::Use,
        args(json!({"action": "type", "text": "x", "capture_after": true})),
    );
    assert!(
        r.text
            .starts_with("ok type_text\n\n--- capture after ---\nwindow"),
        "{}",
        r.text
    );
    assert_eq!(r.images.len(), 1);
    let names: Vec<String> = calls
        .lock()
        .unwrap()
        .iter()
        .map(|(n, _)| n.clone())
        .collect();
    assert_eq!(&names[names.len() - 2..], ["type_text", "get_window_state"]);
}

#[test]
fn many_elements_are_capped_and_a_big_png_becomes_a_small_jpeg() {
    let (mut c, _) = computer_with(130, true);
    let r = c.run(&Target::Use, args(json!({"action": "capture"})));
    assert!(
        r.text.contains("elements=130")
            && r.text.contains("[99] Button")
            && !r.text.contains("[100] Button"),
        "{}",
        r.text
    );
    assert!(r.text.contains("... 30 more elements"), "{}", r.text);
    assert_eq!(r.images.len(), 1);
    assert_eq!(r.images[0].0, "image/jpeg");
    assert!(r.images[0].1.len() <= computer::MAX_IMAGE_BASE64);
}

#[test]
fn a_degraded_capture_and_a_coverage_gap_reach_the_model() {
    // An empty UIA walk (Discord, a canvas): cua's degraded reason + its pixel escalation.
    let (mut c, _) = computer_with(0, false);
    let r = c.run(
        &Target::Use,
        args(json!({"action": "capture", "app": "notepad"})),
    );
    assert!(!r.is_error, "{}", r.text);
    assert!(
        r.text
            .contains("elements=0 (click by element index)\ndegraded: ax_tree_empty: "),
        "{}",
        r.text
    );
    assert!(
        r.text
            .contains("\nescalation: px: non-AX surface — act by pixel (x,y)"),
        "{}",
        r.text
    );
    // Chromium: the browser's own bubbles are outside a window capture.
    let (mut c, _) = computer_with(2, false);
    let r = c.run(
        &Target::Use,
        args(json!({"action": "capture", "app": "chrome"})),
    );
    assert!(
        r.text.contains("\ncoverage: browser_chrome not_observable_in_window_scope; capture app=screen shows what a window capture misses\n[0] Button"),
        "{}",
        r.text
    );
    assert!(!r.text.contains("degraded"), "{}", r.text);
}

#[test]
fn capture_text_lists_only_the_matches_with_their_own_indices() {
    let (mut c, calls) = computer_with(13, false);
    let r = c.run(
        &Target::Use,
        args(json!({"action": "capture", "app": "chrome", "text": " b1 "})),
    );
    assert!(!r.is_error, "{}", r.text);
    assert_eq!(
        last(&calls),
        (
            "get_window_state".into(),
            json!({"pid": 18000, "window_id": 8655108, "query": "b1"})
        )
    );
    assert!(
        r.text.contains(
            "\nelements=4 of 13 (text=\"b1\": matches + their parents; click by element index)\n"
        ),
        "{}",
        r.text
    );
    assert!(
        r.text.contains("[12] Button \"B12\"") && !r.text.contains("[2] Button"),
        "{}",
        r.text
    );
    c.run(
        &Target::Use,
        args(json!({"action": "click", "element": 12})),
    );
    assert_eq!(last(&calls).1["element_index"], 12);
    assert_eq!(last(&calls).1["snapshot_id"], "s00000007");
    // The cap points at text= now.
    let (mut c, _) = computer_with(130, false);
    let r = c.run(&Target::Use, args(json!({"action": "capture"})));
    assert!(
        r.text
            .contains("... 30 more elements; capture text=<word> lists only the matching ones"),
        "{}",
        r.text
    );
}

#[test]
fn launch_app_waits_for_the_new_window_and_targets_it() {
    let (mut c, calls) = computer_with(0, false);
    c.launch_wait = Duration::from_millis(300);
    // Never a window (a console tool, a launcher that handed off): no target is set.
    let r = c.run(
        &Target::Use,
        args(json!({"action": "launch_app", "app": "ghost"})),
    );
    assert_eq!(
        r.text,
        "launched \"ghost\" pid=702; no window for pid 702 after 0.3s; no target yet; list_windows, then capture app=<name>"
    );
    assert!(!r.is_error && c.target.is_none());
    c.run(
        &Target::Use,
        args(json!({"action": "capture", "app": "chrome"})),
    );
    // The reply already lists the window: no poll, the target moves to it.
    let r = c.run(
        &Target::Use,
        args(json!({"action": "launch_app", "app": "charmap"})),
    );
    assert!(!r.is_error, "{}", r.text);
    assert_eq!(
        r.text,
        "launched \"charmap\" pid=700; target: \"Character Map\" window_id=7000 (actions without app= go here; capture it next)"
    );
    assert_eq!(last(&calls).0, "launch_app");
    c.run(&Target::Use, args(json!({"action": "type", "text": "x"})));
    assert_eq!(
        last(&calls),
        (
            "type_text".into(),
            json!({"pid": 700, "window_id": 7000, "text": "x"})
        )
    );
    // No window in the reply: list_windows of the new pid until one shows (a long wait, so a
    // slow first poll under load cannot end the loop before the second).
    c.launch_wait = Duration::from_secs(5);
    let r = c.run(
        &Target::Use,
        args(json!({"action": "launch_app", "app": "slowpad"})),
    );
    assert!(
        r.text.contains("target: \"Slow Pad\" window_id=7010"),
        "{}",
        r.text
    );
    let polls: Vec<Value> = calls
        .lock()
        .unwrap()
        .iter()
        .filter(|(n, a)| n == "list_windows" && a["pid"] == 701)
        .map(|(_, a)| a.clone())
        .collect();
    assert_eq!(
        polls,
        [
            json!({"on_screen_only": true, "pid": 701}),
            json!({"on_screen_only": true, "pid": 701})
        ]
    );
    // A window that never shows leaves the last target in place.
    c.launch_wait = Duration::from_millis(300);
    let r = c.run(
        &Target::Use,
        args(json!({"action": "launch_app", "app": "ghost"})),
    );
    assert!(
        r.text
            .contains("the target stays \"Slow Pad\"; list_windows, then capture app=<name>"),
        "{}",
        r.text
    );
    assert_eq!(c.target.as_ref().map(|t| t.pid), Some(701));
    let r = c.run(
        &Target::Use,
        args(json!({"action": "launch_app", "app": "nope"})),
    );
    assert!(r.is_error && r.text.contains("was not found"), "{}", r.text);
    let (fresh, _) = computer_with(0, false);
    assert_eq!(fresh.launch_wait, Duration::from_secs(10));
}

#[test]
fn wait_text_asks_the_driver_until_an_element_with_it_shows() {
    let (mut c, calls) = computer_with(3, false);
    let r = c.run(
        &Target::Use,
        args(json!({"action": "wait", "text": "b2", "app": "chrome"})),
    );
    assert!(!r.is_error, "{}", r.text);
    assert_eq!(
        r.text,
        "seen text=\"b2\" after 0.5s: Button \"B2\" (capture before clicking it by element)"
    );
    assert_eq!(
        last(&calls),
        (
            "verify_state".into(),
            json!({"pid": 18000, "window_id": 8655108, "timeout_ms": 10000, "include_screenshot": false,
                "expect": [{"element": {"selector": {"label_contains": "b2"}, "exists": true}}]})
        )
    );
    let r = c.run(
        &Target::Use,
        args(json!({"action": "wait", "text": "zz", "seconds": 2})),
    );
    assert!(!r.is_error, "{}", r.text);
    assert_eq!(
        r.text,
        "not seen text=\"zz\" within 2.0s (verify_state unknown: observation_unavailable); not proof it is absent: capture to look"
    );
    assert_eq!(last(&calls).1["timeout_ms"], 2000);
    c.run(
        &Target::Use,
        args(json!({"action": "wait", "text": "zz", "seconds": 99})),
    );
    assert_eq!(last(&calls).1["timeout_ms"], 10000);
}

#[test]
fn an_input_lost_in_transport_says_it_may_have_landed() {
    for (fail, action, call) in [
        (
            "click",
            "click",
            json!({"action": "click", "element": 1, "app": "chrome"}),
        ),
        (
            "type_text",
            "type",
            json!({"action": "type", "text": "hi", "app": "chrome"}),
        ),
        (
            "launch_app",
            "launch_app",
            json!({"action": "launch_app", "app": "charmap"}),
        ),
        (
            "bring_to_front",
            "focus_app",
            json!({"action": "focus_app", "app": "chrome"}),
        ),
    ] {
        let (mut c, _) = computer_failing(fail);
        let r = c.run(&Target::Use, args(call.clone()));
        assert!(r.is_error, "{call}: {}", r.text);
        assert_eq!(
            r.text,
            format!(
                "computer: timed out after 600s on tools/call {fail}; the {action} may have taken effect anyway: capture (or list_windows) before repeating it"
            )
        );
    }
    // The launch went through but the window lookup failed: the reply says it launched.
    let (mut c, _) = computer_failing("list_windows");
    let r = c.run(
        &Target::Use,
        args(json!({"action": "launch_app", "app": "slowpad"})),
    );
    assert_eq!(
        r.text,
        "computer: launched \"slowpad\" pid=701, then list_windows failed: timed out after 600s on tools/call list_windows"
    );
    // A zoom only reads: no note.
    let (mut c, _) = computer_failing("zoom");
    let r = c.run(
        &Target::Use,
        args(json!({"action": "zoom", "region": [0, 0, 9, 9], "app": "chrome"})),
    );
    assert!(r.is_error && !r.text.contains("may have"), "{}", r.text);
    // A read-only call that fails changed nothing: no such note.
    let (mut c, _) = computer_failing("get_window_state");
    let r = c.run(
        &Target::Use,
        args(json!({"action": "capture", "app": "chrome"})),
    );
    assert!(r.is_error && !r.text.contains("may have"), "{}", r.text);
}

#[test]
fn the_gateway_three_reach_the_raw_driver() {
    let (mut c, calls) = computer_with(0, false);
    let r = c.run(&Target::Find, args(json!({"query": "clipboard"})));
    assert!(r.text.starts_with("clipboard_read"), "{}", r.text);
    let r = c.run(&Target::Schema, args(json!({"name": "get_window_state"})));
    assert!(!r.is_error && r.text.contains("\"pid\""), "{}", r.text);
    let r = c.run(&Target::Schema, args(json!({"name": "nope"})));
    assert!(
        r.is_error && r.text.contains("computer__find"),
        "{}",
        r.text
    );
    let r = c.run(
        &Target::Call,
        args(json!({"name": "clipboard_read", "args": {"text": true}})),
    );
    assert_eq!(r.text, "clip");
    assert_eq!(
        last(&calls),
        ("clipboard_read".into(), json!({"text": true}))
    );
}

#[test]
fn a_dead_server_is_an_error_reply() {
    let gw = Gateway::new(
        vec!["cua-driver-not-on-path-xyz".into()],
        None,
        Box::new(|| Err("program not found on PATH: cua-driver-not-on-path-xyz".into())),
    )
    .with_label(computer::SERVER, computer::FIND);
    let mut c = Computer::new(gw);
    let r = c.run(&Target::Use, args(json!({"action": "list_windows"})));
    assert!(r.is_error && r.text.starts_with("computer: "), "{}", r.text);
    let r = c.run(&Target::Use, args(json!({"action": "wait", "seconds": 0})));
    assert!(!r.is_error && r.text == "waited 0.0s", "{}", r.text);
}
