//! `bot::tray` (tray icon, exit, restart): docs/tray.md.

use crate::fake;

use std::collections::HashMap;
use std::io;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use bot::lifecycle::{BootSettings, Bot, Spawn};
use bot::tray::{
    ID_EXIT, ID_RESTART, ID_TITLE, ITEMS, TITLE, TOOLTIP, TrayAction, TrayTarget, WINDOW_CLASS,
    attach, host, menu_action, on_action, post_menu_command,
};
use common::config;
use common::process::InstanceLock;
use fake::Fake;
use tempfile::TempDir;

/// No process has this pid: a registered child the kill finds already gone.
const GONE_PID: u32 = 0x7FFF_FFF0;

fn bot(spawn: Spawn) -> (TempDir, Arc<Bot>) {
    let dir = tempfile::tempdir().unwrap();
    let map: HashMap<String, String> = HashMap::new();
    let settings = config::load(&dir.path().join("config.toml"), move |key: &str| {
        map.get(key).cloned()
    })
    .unwrap();
    let fake = Fake::new();
    let (bot, _jobs) = Bot::assemble(
        BootSettings::from_settings(&settings),
        &dir.path().join("bot.db"),
        fake,
        fake::redactor(),
        spawn,
    )
    .unwrap();
    (dir, bot)
}

fn hold_lock(bot: &Bot, dir: &Path) -> std::path::PathBuf {
    let path = dir.join("saengharness.lock");
    let lock = InstanceLock::acquire(&path, |_| None, |_, _| true)
        .unwrap()
        .unwrap();
    bot.hold_lock(lock);
    assert!(path.exists());
    path
}

#[test]
fn the_menu_is_title_restart_exit() {
    let title = format!("Saengharness {} (Running)", bot::VERSION);
    assert_eq!(TITLE, title);
    assert_eq!(TOOLTIP, format!("Saengharness {}", bot::VERSION));
    let labels: Vec<_> = ITEMS.iter().map(|item| item.label).collect();
    assert_eq!(labels, [title.as_str(), "Restart", "Exit"]);
    let actions: Vec<_> = ITEMS.iter().map(|item| menu_action(item.id)).collect();
    assert_eq!(
        actions,
        [None, Some(TrayAction::Restart), Some(TrayAction::Exit)]
    );
    assert_eq!(menu_action(0xFFFF), None);
}

#[derive(Default)]
struct Recorder {
    calls: Mutex<Vec<&'static str>>,
    restart_fails: bool,
}

impl TrayTarget for Recorder {
    fn tray_exit(&self) {
        self.calls.lock().unwrap().push("exit");
    }
    fn tray_restart(&self) -> io::Result<()> {
        self.calls.lock().unwrap().push("restart");
        if self.restart_fails {
            Err(io::Error::other("spawn refused"))
        } else {
            Ok(())
        }
    }
}

/// Exit quits the tray loop at once; Restart waits for the bot to return (its shutdown), and a
/// failed restart keeps the tray up.
#[test]
fn exit_quits_now_and_restart_waits_for_the_bot() {
    fake::log_sink();
    let target = Recorder::default();
    assert!(on_action(TrayAction::Exit, &target));
    assert!(!on_action(TrayAction::Restart, &target));
    let failing = Recorder {
        restart_fails: true,
        ..Recorder::default()
    };
    assert!(!on_action(TrayAction::Restart, &failing));
    assert_eq!(*target.calls.lock().unwrap(), ["exit", "restart"]);
    assert_eq!(*failing.calls.lock().unwrap(), ["restart"]);
}

/// Exit: children killed, lock released, then the process goes.
#[tokio::test]
async fn a_tray_exit_kills_the_children_releases_the_lock_and_stops_the_bot() {
    let refuse: Spawn = Box::new(|_| Err(io::Error::other("exit spawns no successor")));
    let (dir, bot) = bot(refuse);
    let lock = hold_lock(&bot, dir.path());
    bot.shared.procs.children.add(GONE_PID);
    bot.tray_exit();
    assert!(bot.shared.procs.children.active_pids().is_empty());
    assert!(!lock.exists(), "lock file kept");
    tokio::time::timeout(Duration::from_secs(1), bot.stopped())
        .await
        .expect("bot not stopped");
}

/// The restart kills the backend children before the successor.
#[tokio::test]
async fn a_tray_restart_kills_the_children_then_hands_over() {
    let spawned = Arc::new(Mutex::new(0));
    let spawn: Spawn = {
        let spawned = spawned.clone();
        Box::new(move |_| {
            *spawned.lock().unwrap() += 1;
            Ok(())
        })
    };
    let (dir, bot) = bot(spawn);
    let lock = hold_lock(&bot, dir.path());
    bot.shared.procs.children.add(GONE_PID);
    bot.tray_restart().unwrap();
    assert!(
        bot.shared.procs.children.active_pids().is_empty(),
        "children left: {:?}",
        bot.shared.procs.children.active_pids()
    );
    assert_eq!(*spawned.lock().unwrap(), 1);
    assert!(!lock.exists(), "lock file kept");
    tokio::time::timeout(Duration::from_secs(1), bot.stopped())
        .await
        .expect("bot not stopped");
}

/// The tray saves the 256 image with frames 16-256 and loads
/// the 32 frame; a lone 256 frame left Windows to downscale it badly (blocky tray icon).
#[test]
fn the_tray_icon_carries_the_frames_pillow_writes() {
    let ico = std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/Lara2.ico"))
        .unwrap();
    let count = usize::from(u16::from_le_bytes([ico[4], ico[5]]));
    let sizes: Vec<u32> = (0..count)
        .map(|i| match ico[6 + i * 16] {
            0 => 256,
            n => u32::from(n),
        })
        .collect();
    for want in [16, 24, 32, 48, 64, 128, 256] {
        assert!(sizes.contains(&want), "no {want} px frame in {sizes:?}");
    }
}

#[test]
fn only_the_tray_icon_ships_of_the_old_tray_images() {
    let assets = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets");
    assert!(assets.join("Lara2.ico").is_file(), "tray icon missing");
    for retired in ["Lara1.jpg", "Lara2.png"] {
        assert!(!assets.join(retired).exists(), "{retired} ships again");
    }
}
/// Set in the re-run children only: in a normal run the child tests below are no-ops.
const CHILD_ENV: &str = "SAENGHARNESS_TEST_TRAY_CHILD";

fn is_child() -> bool {
    std::env::var_os(CHILD_ENV).is_some()
}

/// Re-runs this test exe on the one test `name` in a process of its own. The tray window class
/// and `bot::tray`'s statics are per process (a second `host` finds the class taken), so each
/// hosted flow gets a fresh process. Every post in the children goes to the child's own pid,
/// never to another tray (the owner's bot has one).
fn rerun(name: &str) {
    let dir = tempfile::tempdir().unwrap();
    let out = std::fs::File::create(dir.path().join("out.txt")).unwrap();
    let err = std::fs::File::create(dir.path().join("err.txt")).unwrap();
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", name, "--nocapture", "--test-threads", "1"])
        .env(CHILD_ENV, "1")
        .stdout(Stdio::from(out))
        .stderr(Stdio::from(err))
        .spawn()
        .unwrap();
    let until = Instant::now() + Duration::from_secs(60);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break Some(status);
        }
        if Instant::now() > until {
            break None;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let read = |file: &str| std::fs::read_to_string(dir.path().join(file)).unwrap_or_default();
    let Some(status) = status else {
        child.kill().unwrap();
        child.wait().unwrap();
        panic!(
            "{name} hung: the tray loop did not quit\n{}",
            read("out.txt")
        );
    };
    assert!(
        status.success(),
        "{name} failed:\n{}\n{}",
        read("out.txt"),
        read("err.txt")
    );
    assert!(
        read("out.txt").contains("1 passed"),
        "{name} did not run:\n{}",
        read("out.txt")
    );
}

/// Posts `message` to the tray window of THIS process (found by class and owner pid, as
/// `post_menu_command` does), for what that API cannot send.
#[cfg(windows)]
fn post_own(message: u32, wparam: usize, lparam: isize) -> bool {
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        FindWindowExW, GetWindowThreadProcessId, PostMessageW,
    };
    let class: Vec<u16> = WINDOW_CLASS.encode_utf16().chain([0]).collect();
    let mut after = null_mut();
    loop {
        // SAFETY: `class` is NUL-terminated and outlives the call.
        after = unsafe { FindWindowExW(null_mut(), after, class.as_ptr(), null()) };
        if after.is_null() {
            return false;
        }
        let mut owner = 0;
        // SAFETY: `owner` is a valid out pointer.
        unsafe { GetWindowThreadProcessId(after, &mut owner) };
        if owner == std::process::id() {
            // SAFETY: posting to a window handle is safe even if it is gone.
            return unsafe { PostMessageW(after, message, wparam, lparam) } != 0;
        }
    }
}

/// The first Restart fails, later ones work.
#[derive(Default)]
struct Flaky {
    calls: Mutex<Vec<&'static str>>,
}

impl TrayTarget for Flaky {
    fn tray_exit(&self) {
        self.calls.lock().unwrap().push("exit");
    }
    fn tray_restart(&self) -> io::Result<()> {
        let mut calls = self.calls.lock().unwrap();
        let first = !calls.contains(&"restart");
        calls.push("restart");
        if first {
            Err(io::Error::other("spawn refused"))
        } else {
            Ok(())
        }
    }
}

/// Without a window `post_menu_command` finds nothing, whatever the id.
#[test]
fn a_menu_command_without_a_tray_window_posts_nothing() {
    assert!(!post_menu_command(std::process::id(), ID_EXIT));
}

/// Own process, hosted, the attached bot already gone: Restart is skipped, Exit quits the loop
/// anyway; a second `host` finds the window class taken and runs its closure inline.
#[test]
fn a_hosted_tray_without_a_live_bot_still_quits_on_exit() {
    rerun("tray::without_a_live_bot_child");
}

#[test]
fn without_a_live_bot_child() {
    if !is_child() {
        return;
    }
    fake::log_sink();
    assert!(!post_menu_command(std::process::id(), ID_RESTART));
    let gone = Arc::new(Flaky::default());
    attach(Arc::downgrade(&gone) as Weak<dyn TrayTarget>);
    drop(gone);
    let ran = host(|| {
        let pid = std::process::id();
        (
            post_menu_command(pid, ID_RESTART),
            post_menu_command(pid, ID_EXIT),
        )
    });
    assert_eq!(ran, Some((true, true)));
    assert_eq!(host(|| 7), Some(7), "second host should run inline");
}

/// Own process, hosted, a fake target attached: the clicks reach it in order (a failed Restart
/// keeps the tray up; the title row and an unknown id do nothing), the OS notices the window
/// handles do not disturb it, and Exit ends the loop with the closure's value.
#[test]
fn a_hosted_tray_drives_the_attached_target_from_menu_commands() {
    rerun("tray::hosted_target_child");
}

#[test]
fn hosted_target_child() {
    if !is_child() {
        return;
    }
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        RegisterWindowMessageW, WM_ENDSESSION, WM_MOUSEMOVE, WM_QUERYENDSESSION,
    };
    fake::log_sink();
    let target = Arc::new(Flaky::default());
    let name: Vec<u16> = "TaskbarCreated".encode_utf16().chain([0]).collect();
    // SAFETY: NUL-terminated and alive for the call.
    let taskbar_created = unsafe { RegisterWindowMessageW(name.as_ptr()) };
    let hold = target.clone();
    let ran = host(move || {
        let pid = std::process::id();
        attach(Arc::downgrade(&hold) as Weak<dyn TrayTarget>);
        vec![
            post_menu_command(pid, ID_TITLE),
            post_menu_command(pid, 0xFFFF),
            post_menu_command(pid, ID_RESTART),
            post_menu_command(pid, ID_RESTART),
            post_own(WM_QUERYENDSESSION, 0, 0),
            post_own(WM_ENDSESSION, 0, 0),
            post_own(taskbar_created, 0, 0),
            post_own(0x8002, 0, WM_MOUSEMOVE as isize),
            post_own(0x9999, 0, 0),
            post_menu_command(pid, ID_EXIT),
        ]
    });
    assert_eq!(ran, Some(vec![true; 10]));
    assert_eq!(
        *target.calls.lock().unwrap(),
        ["restart", "restart", "exit"]
    );
}

/// Own process: a click on the icon opens the popup menu; the loop survives it and a later
/// Exit still ends it.
#[test]
fn a_hosted_tray_opens_its_menu_on_a_click() {
    rerun("tray::menu_click_child");
}

#[test]
fn menu_click_child() {
    if !is_child() {
        return;
    }
    use windows_sys::Win32::UI::WindowsAndMessaging::{WM_CANCELMODE, WM_LBUTTONUP, WM_RBUTTONUP};
    fake::log_sink();
    let target = Arc::new(Flaky::default());
    attach(Arc::downgrade(&target) as Weak<dyn TrayTarget>);
    let ran = host(|| {
        vec![
            post_own(0x8002, 0, WM_RBUTTONUP as isize),
            post_own(WM_CANCELMODE, 0, 0),
            post_own(0x8002, 0, WM_LBUTTONUP as isize),
            post_own(WM_CANCELMODE, 0, 0),
            post_menu_command(std::process::id(), ID_EXIT),
        ]
    });
    assert_eq!(ran, Some(vec![true; 5]));
    assert_eq!(*target.calls.lock().unwrap(), ["exit"]);
}
