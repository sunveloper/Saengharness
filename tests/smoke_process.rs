//! Live smoke (docs/process.md): the module-root helpers of `common::process` on a real child.
//! `process_snapshot` reads the executable name out of a UTF-16 `PROCESSENTRY32W` buffer and
//! lowercases its basename; a real `ping` child must show up as `ping.exe` under its pid and
//! our own pid as its parent, and vanish once killed.
//! Run: `cargo test --test all smoke_process:: -- --ignored --nocapture` (docs/dev-scripts.md#smoke).

use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use common::process::process_snapshot;

#[test]
#[ignore = "live: real child process in a real Win32 snapshot"]
fn a_real_child_shows_in_the_snapshot_as_a_lowercase_basename() {
    let mut child = Command::new("ping")
        .args(["-n", "60", "127.0.0.1"])
        .stdout(Stdio::null())
        .spawn()
        .expect("spawn ping");
    let pid = child.id();

    let until = Instant::now() + Duration::from_secs(10);
    let mut found = None;
    while Instant::now() < until && found.is_none() {
        found = process_snapshot().into_iter().find(|e| e.pid == pid);
        std::thread::sleep(Duration::from_millis(100));
    }
    let entry = found.expect("child in snapshot");
    assert_eq!(entry.image, "ping.exe");
    assert_eq!(entry.ppid, std::process::id());

    child.kill().expect("kill ping");
    child.wait().expect("reap ping");
    assert!(
        process_snapshot().iter().all(|e| e.pid != pid),
        "killed child still listed"
    );
}
#[test]
#[ignore = "live: real PATH lookup and a real cmd.exe shell wrapper"]
fn program_resolve_finds_the_installed_git_and_wraps_a_repo_command_in_cmd() {
    use common::process::{Builtin, Program, ProgramInputs};
    use std::os::windows::process::CommandExt;

    let inputs = ProgramInputs::default();
    let git = Program::Git.resolve(&inputs).expect("git on PATH");
    assert!(git.exe.is_file(), "{:?}", git.exe);
    let out = Command::new(&git.exe)
        .arg("--version")
        .output()
        .expect("run git");
    assert!(String::from_utf8_lossy(&out.stdout).starts_with("git version"));

    let shell = Program::RepoTestCommand("echo \"saengharness-hi\"".into())
        .resolve(&inputs)
        .expect("cmd wrapper");
    let mut cmd = Command::new(&shell.exe);
    cmd.args(&shell.prefix);
    cmd.raw_arg(shell.raw.expect("raw payload"));
    let out = cmd.output().expect("run cmd");
    assert!(String::from_utf8_lossy(&out.stdout).contains("saengharness-hi"));

    let ps = Program::WinBuiltin(Builtin::PowerShell)
        .resolve(&inputs)
        .expect("powershell");
    assert!(ps.exe.is_file(), "{:?}", ps.exe);
}

/// A real takeover end to end: the "other instance" is a copy of `ping.exe` named like our own
/// exe (so the real `live_proc` probe reports our image for it), holding a real lock file.
/// Declining leaves it alive; confirming kills that child's tree and rewrites the lock with our
/// pid and real creation time; dropping the guard removes the file.
#[test]
#[ignore = "live: real lock file, real Win32 liveness probe, real takeover kill of a spawned child"]
fn a_real_lock_takeover_kills_the_holder_child_and_releases_on_drop() {
    use common::process::InstanceLock;
    use common::process::lock::{live_proc, parse_lock};

    let dir = tempfile::tempdir().expect("tempdir");
    let own_exe = std::env::current_exe().expect("current exe");
    let name = own_exe.file_name().expect("exe name").to_os_string();
    let holder_exe = dir.path().join(&name);
    let ping = std::path::PathBuf::from(std::env::var_os("SystemRoot").expect("SystemRoot"))
        .join("System32")
        .join("PING.EXE");
    std::fs::copy(&ping, &holder_exe).expect("copy ping as our image name");
    let mut holder = Command::new(&holder_exe)
        .args(["-n", "60", "127.0.0.1"])
        .stdout(Stdio::null())
        .spawn()
        .expect("spawn holder");
    let hpid = holder.id();
    let probed = live_proc(hpid).expect("holder live");
    assert_eq!(
        probed.image,
        name.to_string_lossy().to_ascii_lowercase(),
        "real probe reads the holder's image"
    );

    let path = dir.path().join("saengharness.lock");
    std::fs::write(
        &path,
        format!("{hpid}\n{}\n{}\n", probed.image, probed.created),
    )
    .expect("write lock");

    let declined = InstanceLock::acquire(&path, live_proc, |_, _| false).expect("acquire");
    assert!(declined.is_none(), "declined takeover must not acquire");
    assert!(holder.try_wait().expect("poll").is_none(), "holder alive");

    let lock = InstanceLock::acquire(&path, live_proc, |pid, _| pid == hpid)
        .expect("acquire")
        .expect("taken over");
    let until = Instant::now() + Duration::from_secs(10);
    while holder.try_wait().expect("poll").is_none() {
        assert!(Instant::now() < until, "holder not killed");
        std::thread::sleep(Duration::from_millis(50));
    }
    let written = parse_lock(&std::fs::read_to_string(&path).expect("read lock"));
    assert_eq!(written.pid, std::process::id());
    assert_eq!(
        written.created,
        live_proc(std::process::id()).unwrap().created
    );
    drop(lock);
    assert!(!path.exists(), "release removes the lock");
}

/// The public hidden-console setup on a real console (docs/process.md#console). The test binary
/// re-runs itself as a helper child that owns a console alone (a new one, or none at all), so the
/// cargo run's own console is never touched. `ensure_hidden_console(false)` must hide that
/// console, `true` must keep it visible, and `start_console_minimizer(true, ..)` must not poll
/// the gate. No window of any other process is acted on.
#[test]
#[ignore = "live: real consoles, hidden through the public Win32 setup"]
fn a_real_helper_console_is_hidden_unless_show_and_the_watchdog_stays_off_in_show_mode() {
    use std::os::windows::process::CommandExt;

    const CREATE_NEW_CONSOLE: u32 = 0x10;
    const DETACHED_PROCESS: u32 = 0x8;
    let run = |mode: &str, flags: u32| -> String {
        let out = Command::new(std::env::current_exe().expect("exe"))
            .args([
                "--exact",
                "smoke_process::console_helper",
                "--nocapture",
                "--test-threads=1",
                "--include-ignored",
            ])
            .env("SAENGHARNESS_SMOKE_CONSOLE", mode)
            .creation_flags(flags)
            .stdin(Stdio::null())
            .output()
            .expect("run helper");
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        assert!(out.status.success(), "helper {mode} failed: {text}");
        text.rsplit_once("RESULT ")
            .map(|(_, rest)| rest.lines().next().unwrap_or("").trim().to_owned())
            .unwrap_or_else(|| panic!("helper {mode} printed no RESULT: {text}"))
    };
    for flags in [CREATE_NEW_CONSOLE, DETACHED_PROCESS] {
        assert_eq!(run("hide", flags), "window=true visible=false");
        assert_eq!(run("show", flags), "window=true visible=true");
    }
    assert_eq!(run("watchdog_show", CREATE_NEW_CONSOLE), "polled=0");
}

/// Child side of the console smoke; does nothing unless the parent set the mode.
#[test]
#[ignore = "helper of a_real_helper_console_is_hidden_unless_show_and_the_watchdog_stays_off_in_show_mode"]
fn console_helper() {
    use common::process::{GateState, ensure_hidden_console, start_console_minimizer};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[link(name = "user32")]
    unsafe extern "system" {
        fn IsWindowVisible(hwnd: *mut core::ffi::c_void) -> i32;
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetConsoleWindow() -> *mut core::ffi::c_void;
    }

    let Some(mode) = std::env::var_os("SAENGHARNESS_SMOKE_CONSOLE") else {
        return;
    };
    if mode == "watchdog_show" {
        let polled = Arc::new(AtomicUsize::new(0));
        let seen = polled.clone();
        start_console_minimizer(true, move || {
            seen.fetch_add(1, Ordering::SeqCst);
            GateState::default()
        });
        std::thread::sleep(Duration::from_millis(500));
        println!("RESULT polled={}", polled.load(Ordering::SeqCst));
        return;
    }
    ensure_hidden_console(mode == "show");
    // SAFETY: reads this helper's own console window.
    let (window, visible) = unsafe {
        let hwnd = GetConsoleWindow();
        (
            !hwnd.is_null(),
            !hwnd.is_null() && IsWindowVisible(hwnd) != 0,
        )
    };
    println!("RESULT window={window} visible={visible}");
}
