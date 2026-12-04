//! Live smoke S11.151 (owner 2026-11-10; docs/computer.md): 🖥️ Computer Use, a base tool of
//! every Anvil thread (no `!tool on`), over the real embedded cua-driver.
//! 1. `the_real_driver_lists_windows_captures_notepad_and_types_into_it`: extracts the embedded
//!    bundle to a temp data dir (`bot::vendored::install`, the first-boot path), reads the
//!    rewritten `[computer] command` through `computer::turn_env`/`from_env` (the env a turn
//!    gets), starts a Notepad, then `computer_use`: `list_windows` names it, `capture app=notepad`
//!    returns numbered elements + one picture and sticks the target, `type` lands in the
//!    document (a second capture in `ax` mode shows the text), `computer__call list_windows`
//!    (gateway) agrees; the Notepad is killed (a `Kill` guard, also when an assert fails).
//! 2. `a_real_turn_has_the_computer_tool_without_any_unlock`: a real DeepSeek harness turn via
//!    `Backends::run` with NOTHING unlocked: the model lists `computer_use` among its tools and
//!    calls `computer_use list_windows`. Needs what `smoke_harness_rollover` needs.
//! 3. `the_real_driver_orders_windows_and_drives_a_launched_character_map` (S11.174, owner
//!    2026-11-15): `list_windows` runs front to back by the driver's own `z_index` and shows no
//!    cloaked/tool window; a Chrome capture names its coverage gap and a cloaked window's raw
//!    snapshot reads as degraded (each only when such a window is open); `launch_app charmap`
//!    moves the target to the new window; `capture text=Select` lists only that button;
//!    `wait text="Search for"` is not seen, a click on `Advanced view` by element, then seen.
//!    Prints counts and fixed Character Map labels only, never the owner's window titles.
//! 4. `the_real_driver_zooms_and_survives_an_ended_session` (S11.185, 2026-11-17, thread
//!    TH16): `zoom region=[x,y,w,h]` on a Notepad returns a picture (the driver
//!    takes x1,y1,x2,y2); `computer__call end_session` ends the session the way the driver's
//!    ~600 s idle TTL does, then `computer_use list_windows` still answers (start_session +
//!    one retry).
//!
//! Unverified: a lost-in-transport input (CU7: stub only); the 600 s idle TTL itself (measured
//! once by a spike, docs/computer.md; the smoke ends the session by hand).
//! Run: `cargo test --test all smoke_tool_computer:: -- --ignored --nocapture`.

use std::collections::HashMap;
use std::process::{Command, Stdio};

use serde_json::{Map, Value, json};

use crate::smoke_harness_rollover::rig_with;

/// A temp data dir with the embedded cua-driver extracted and a config pointing at it.
fn extracted() -> (tempfile::TempDir, common::config::Settings) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("config.toml");
    // `write::set` edits an existing file (boot seeds one from the embedded config first).
    std::fs::write(&file, "[computer]\ncommand = \"cua-driver mcp\"\n").unwrap();
    let changed = bot::vendored::install(dir.path(), &file);
    println!("vendor install: {changed} bundle(s)");
    let settings = common::config::load(&file, |_| None).unwrap();
    let argv = bot::computer::argv(&settings).unwrap();
    println!("argv: {argv:?}");
    assert!(argv[0].ends_with("cua-driver.exe"), "{argv:?}");
    (dir, settings)
}

fn computer(
    settings: &common::config::Settings,
    session: &std::path::Path,
) -> bot::computer::Computer {
    let env: HashMap<String, String> = bot::computer::turn_env(settings, session)
        .into_iter()
        .collect();
    bot::computer::from_env(&|k| env.get(k).cloned()).expect("command set")
}

fn args(v: Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap()
}

#[test]
#[ignore = "live: real cua-driver + a Notepad; run with --ignored"]
fn the_real_driver_lists_windows_captures_notepad_and_types_into_it() {
    let (dir, settings) = extracted();
    let mut c = computer(&settings, dir.path());
    let _notepad = notepad();
    let t = std::time::Instant::now();
    let listed = c.run(
        &bot::computer::Target::Use,
        args(json!({"action": "list_windows"})),
    );
    println!("list_windows {:?}:\n{}", t.elapsed(), listed.text);
    assert!(!listed.is_error, "{}", listed.text);
    assert!(
        listed.text.to_ascii_lowercase().contains("notepad"),
        "{}",
        listed.text
    );
    let t = std::time::Instant::now();
    let shot = c.run(
        &bot::computer::Target::Use,
        args(json!({"action": "capture", "app": "notepad"})),
    );
    println!(
        "capture {:?}: error={} images={:?}\n{}",
        t.elapsed(),
        shot.is_error,
        shot.images
            .iter()
            .map(|(m, d)| (m.as_str(), d.len()))
            .collect::<Vec<_>>(),
        shot.text.lines().take(12).collect::<Vec<_>>().join("\n")
    );
    assert!(!shot.is_error, "{}", shot.text);
    assert_eq!(shot.images.len(), 1, "{}", shot.text);
    assert!(shot.text.contains("[0]"), "{}", shot.text);
    let typed = c.run(
        &bot::computer::Target::Use,
        args(json!({"action": "type", "text": "S11.151 smoke"})),
    );
    println!("type: error={} {}", typed.is_error, typed.text);
    assert!(!typed.is_error, "{}", typed.text);
    let again = c.run(
        &bot::computer::Target::Use,
        args(json!({"action": "capture", "mode": "ax"})),
    );
    println!(
        "capture ax: error={} images={}",
        again.is_error,
        again.images.len()
    );
    assert!(again.images.is_empty());
    assert!(again.text.contains("S11.151 smoke"), "{}", again.text);
    let via = c.run(
        &bot::computer::Target::Call,
        args(json!({"name": "list_windows", "args": {}})),
    );
    assert!(
        !via.is_error && via.text.to_ascii_lowercase().contains("notepad"),
        "{}",
        via.text
    );
}

#[test]
#[ignore = "live: real cua-driver + a Notepad; run with --ignored"]
fn the_real_driver_zooms_and_survives_an_ended_session() {
    use bot::computer::Target;
    let (dir, settings) = extracted();
    let mut c = computer(&settings, dir.path());
    let _notepad = notepad();
    let shot = c.run(
        &Target::Use,
        args(json!({"action": "capture", "app": "notepad", "mode": "ax"})),
    );
    assert!(!shot.is_error, "{}", shot.text);
    let zoom = c.run(
        &Target::Use,
        args(json!({"action": "zoom", "region": [0, 0, 200, 100]})),
    );
    println!("zoom: error={} images={}", zoom.is_error, zoom.images.len());
    assert!(!zoom.is_error, "{}", zoom.text);
    assert_eq!(zoom.images.len(), 1, "{}", zoom.text);
    let ended = c.run(
        &Target::Call,
        args(json!({"name": "end_session", "args": {}})),
    );
    println!("end_session: {}", ended.text);
    assert!(!ended.is_error, "{}", ended.text);
    let listed = c.run(&Target::Use, args(json!({"action": "list_windows"})));
    println!("list_windows after end: error={}", listed.is_error);
    assert!(
        !listed.is_error && listed.text.to_ascii_lowercase().contains("notepad"),
        "{}",
        listed.text
    );
}

/// `pid=.. window_id=<id> ...` lines of a `list_windows` reply -> the window ids, in order.
fn listed_ids(text: &str) -> Vec<u64> {
    text.lines()
        .filter_map(|l| {
            l.split_whitespace()
                .nth(1)?
                .strip_prefix("window_id=")?
                .parse()
                .ok()
        })
        .collect()
}

/// `capture text=<label>` then a click on that element by index (the capture's snapshot).
fn click_label(c: &mut bot::computer::Computer, label: &str) {
    let found = c.run(
        &bot::computer::Target::Use,
        args(json!({"action": "capture", "text": label, "mode": "ax"})),
    );
    let quoted = format!("{label:?}");
    let index: u64 = found
        .text
        .lines()
        .find(|l| l.starts_with('[') && l.contains(&quoted))
        .and_then(|l| l.strip_prefix('[')?.split(']').next()?.parse().ok())
        .unwrap_or_else(|| panic!("no {quoted} element: {}", found.text));
    let clicked = c.run(
        &bot::computer::Target::Use,
        args(json!({"action": "click", "element": index})),
    );
    println!("click [{index}] {quoted}: {}", clicked.text);
    assert!(!clicked.is_error, "{}", clicked.text);
}

/// `wait text=<needle>` for `secs`.
fn wait_text(c: &mut bot::computer::Computer, needle: &str, secs: f64) -> String {
    let t = std::time::Instant::now();
    let r = c.run(
        &bot::computer::Target::Use,
        args(json!({"action": "wait", "text": needle, "seconds": secs})),
    );
    println!("wait {needle:?} {:?}: {}", t.elapsed(), r.text);
    assert!(!r.is_error, "{}", r.text);
    r.text
}

/// Kills a window process the smoke started (Notepad, the launched Character Map) when it goes
/// out of scope, also while a failed assert unwinds; 0 = already killed. A leaked GUI process
/// kept cargo's output pipe open and hung `cargo xtask smoke` (docs/agent-lessons.md).
struct Kill(u64);

/// A Notepad with no inherited stdio (it never holds the test's output pipe), killed on drop.
fn notepad() -> Kill {
    let child = Command::new("notepad.exe")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("notepad");
    let guard = Kill(child.id().into());
    std::thread::sleep(std::time::Duration::from_secs(2));
    guard
}

/// `tasklist` still lists `pid`.
fn running(pid: u64) -> bool {
    let out = Command::new("tasklist")
        .args(["/FI", &format!("PID eq {pid}"), "/NH", "/FO", "CSV"])
        .output()
        .expect("tasklist");
    String::from_utf8_lossy(&out.stdout).contains(&format!("\"{pid}\""))
}

#[test]
#[ignore = "live: a real Notepad; run with --ignored"]
fn a_failed_assert_still_kills_the_notepad() {
    let pid = std::sync::Mutex::new(0);
    let unwound = std::panic::catch_unwind(|| {
        let guard = notepad();
        *pid.lock().unwrap() = guard.0;
        assert!(running(guard.0), "notepad {} not started", guard.0);
        panic!("planted assert failure");
    });
    assert!(unwound.is_err());
    let pid = *pid.lock().unwrap();
    assert_ne!(pid, 0, "no notepad pid recorded");
    let gone = (0..20).any(|_| {
        std::thread::sleep(std::time::Duration::from_millis(100));
        !running(pid)
    });
    println!("notepad {pid} gone after the panic: {gone}");
    assert!(gone, "notepad {pid} outlived the failed assert");
}

impl Drop for Kill {
    fn drop(&mut self) {
        if self.0 != 0 {
            let _ = Command::new("taskkill")
                .args(["/F", "/PID", &self.0.to_string()])
                .output();
        }
    }
}

#[test]
#[ignore = "live: real cua-driver + a Character Map; run with --ignored"]
fn the_real_driver_orders_windows_and_drives_a_launched_character_map() {
    use bot::computer::Target;
    let (dir, settings) = extracted();
    let mut c = computer(&settings, dir.path());

    // 1. Front to back by the driver's z_index, no hidden window (the desktop may move between
    //    the two reads: up to 3 tries).
    let mut ok = false;
    for attempt in 1..=3 {
        let raw = c
            .gateway
            .call_raw("list_windows", json!({"on_screen_only": true}))
            .unwrap();
        let raw = raw["structuredContent"]["windows"]
            .as_array()
            .unwrap()
            .clone();
        let listed = c.run(&Target::Use, args(json!({"action": "list_windows"})));
        assert!(!listed.is_error, "{}", listed.text);
        let ids = listed_ids(&listed.text);
        let z = |id: u64| {
            raw.iter()
                .find(|w| w["window_id"] == id)
                .and_then(|w| w["z_index"].as_i64())
        };
        let zs: Vec<Option<i64>> = ids.iter().map(|&id| z(id)).collect();
        let hidden: Vec<&str> = raw
            .iter()
            .filter(|w| bot::computer::hidden_window(w["window_id"].as_u64().unwrap()))
            .map(|w| w["app_name"].as_str().unwrap_or("?"))
            .collect();
        println!(
            "try {attempt}: raw={} listed={} hidden={hidden:?} z={zs:?}",
            raw.len(),
            ids.len()
        );
        assert!(
            !ids.iter().any(|&id| bot::computer::hidden_window(id)),
            "a hidden window was listed"
        );
        // Option order: Some(z) > None, so unknown z values sort last.
        if zs.windows(2).all(|p| p[0] >= p[1]) {
            ok = true;
            break;
        }
    }
    assert!(ok, "list_windows is not front to back by z_index");

    // 2. What the driver says about a capture reaches the model.
    let chrome = c.run(
        &Target::Use,
        args(json!({"action": "capture", "app": "chrome.exe", "mode": "ax"})),
    );
    if chrome.is_error {
        println!("skip: no Chrome window ({})", chrome.text);
    } else {
        let coverage: Vec<&str> = chrome
            .text
            .lines()
            .filter(|l| l.starts_with("coverage: "))
            .collect();
        println!("chrome: {coverage:?}");
        assert!(
            coverage
                .first()
                .is_some_and(|l| l.contains("browser_chrome not_observable_in_window_scope")),
            "no coverage line for Chrome"
        );
    }
    let all = c
        .gateway
        .call_raw("list_windows", json!({"on_screen_only": true}))
        .unwrap();
    let cloaked = all["structuredContent"]["windows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|w| {
            w["app_name"] == "TextInputHost.exe"
                && bot::computer::hidden_window(w["window_id"].as_u64().unwrap())
        })
        .cloned();
    match cloaked {
        None => println!("skip: no cloaked TextInputHost window"),
        Some(w) => {
            let out = c
                .gateway
                .call_raw(
                    "get_window_state",
                    json!({"pid": w["pid"], "window_id": w["window_id"], "include_screenshot": false}),
                )
                .unwrap();
            let notes = bot::computer::capture_notes(&out["structuredContent"]);
            println!("cloaked TextInputHost: {notes:?}");
            assert!(notes[0].starts_with("degraded: ax_tree_empty"), "{notes:?}");
            assert!(notes[1].starts_with("escalation: px: "), "{notes:?}");
        }
    }

    // 3. launch_app moves the target to the new window (the capture above stuck Chrome).
    let t = std::time::Instant::now();
    let launched = c.run(
        &Target::Use,
        args(json!({"action": "launch_app", "app": "charmap"})),
    );
    println!("launch_app {:?}: {}", t.elapsed(), launched.text);
    assert!(!launched.is_error, "{}", launched.text);
    let target = c.target.clone().expect("launch sets the target");
    let mut kill = Kill(target.pid);
    assert_eq!(target.title, "Character Map");
    assert!(
        launched
            .text
            .contains("target: \"Character Map\" window_id="),
        "{}",
        launched.text
    );

    // 4. capture text= lists only the matches, with their own indices.
    let t = std::time::Instant::now();
    let select = c.run(
        &Target::Use,
        args(json!({"action": "capture", "text": "Select", "mode": "ax"})),
    );
    println!("capture text=Select {:?}:\n{}", t.elapsed(), select.text);
    assert!(select.text.contains("Button \"Select\""), "{}", select.text);
    assert!(!select.text.contains("Advanced view"), "{}", select.text);
    assert!(
        select.text.contains(" of ") && select.text.contains("(text=\"Select\""),
        "{}",
        select.text
    );

    // 5. wait text=: hidden, a click on `Advanced view` by element, then seen. Character Map
    //    may remember the view between runs: when it starts advanced, one click hides it
    //    first; the original view is put back before the kill.
    let was_on = wait_text(&mut c, "Search for", 1.0).starts_with("seen ");
    if was_on {
        click_label(&mut c, "Advanced view");
    }
    let before = wait_text(&mut c, "Search for", 1.0);
    assert!(
        before.starts_with("not seen text=\"Search for\" within 1.0s"),
        "{before}"
    );
    click_label(&mut c, "Advanced view");
    let after = wait_text(&mut c, "Search for", 10.0);
    assert!(
        after.starts_with("seen text=\"Search for\" after ")
            && after.contains("Edit \"Search for :\""),
        "{after}"
    );
    if !was_on {
        click_label(&mut c, "Advanced view");
    }
    let killed = c
        .gateway
        .call_raw("kill_app", json!({"pid": target.pid}))
        .unwrap();
    assert!(killed["isError"] != true, "{killed}");
    kill.0 = 0;
}

const ASK: &str = "If you have a tool named computer_use, call it with action='list_windows' and reply exactly HAVE_COMPUTER followed by the number of windows it listed. If you have no such tool, reply exactly NO_COMPUTER.";

#[test]
#[ignore = "live: real z.ai GLM turn + real cua-driver; run with --ignored"]
fn a_real_turn_has_the_computer_tool_without_any_unlock() {
    let (_dir, settings) = extracted();
    let command = settings.str(common::config::keys::COMPUTER_COMMAND);
    // A direct `base3` turn: the orchestrator row offers no `computer_use` (a reviewer child
    // gets it; docs/orchestrator.md Roles), and `[orchestrator] enabled` defaults to on (O.M7d).
    let rig = rig_with(
        &[
            ("COMPUTER_COMMAND", command.as_str()),
            (common::config::keys::ORCHESTRATOR_ENABLED.name, "false"),
        ],
        &[],
    );
    assert!(
        rig.sessions
            .get_tools(crate::smoke_harness_rollover::CID)
            .is_empty()
    );
    let t = std::time::Instant::now();
    let out = rig.turn("smoke-s11-151", ASK);
    println!("turn {:?}: {out}", t.elapsed());
    assert!(out.contains("HAVE_COMPUTER"), "{out}");
}
