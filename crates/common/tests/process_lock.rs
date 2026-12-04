#![cfg(windows)]
//! Single-instance lock (`common::process::lock`): acquire / decline / takeover / release over
//! real files in a temp dir unique per test, the real Win32 liveness probe, and the real
//! takeover message box. Nothing here signals a process other than children the test spawned:
//! the "other instance" is a `ping` child that a faked liveness probe dresses up as our image.

use std::os::windows::fs::OpenOptionsExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use common::process::InstanceLock;
use common::process::lock::{
    LiveProc, LockFile, confirm_takeover, live_proc, lock_held_by_other, parse_lock,
};

/// Our exe basename, lowercased: the image a "live other instance" must report to count as ours.
fn own_image() -> String {
    std::env::current_exe()
        .unwrap()
        .file_name()
        .unwrap()
        .to_string_lossy()
        .to_ascii_lowercase()
}

fn spawn_ping() -> Child {
    Command::new("ping")
        .args(["-n", "60", "127.0.0.1"])
        .stdout(Stdio::null())
        .spawn()
        .expect("spawn ping")
}

/// Wait (bounded) until `child` has exited.
fn exited_within(child: &mut Child, secs: u64) -> bool {
    let until = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < until {
        if child.try_wait().unwrap().is_some() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

fn read(path: &Path) -> LockFile {
    parse_lock(&std::fs::read_to_string(path).unwrap())
}

#[test]
fn takeover_kills_only_the_holder_child_and_rewrites_the_lock() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("saengharness.lock");
    let mut child = spawn_ping();
    let cpid = child.id();
    std::fs::write(&path, format!("{cpid}\n{}\n0\n", own_image())).unwrap();
    let own = own_image();
    let me = std::process::id();

    let asked = std::cell::RefCell::new(Vec::new());
    let lock = InstanceLock::acquire(
        &path,
        |pid| {
            let image = if pid == cpid || pid == me {
                own.clone()
            } else {
                "other.exe".into()
            };
            let created = if pid == me { 77 } else { 0 };
            Some(LiveProc { image, created })
        },
        |pid, image| {
            asked.borrow_mut().push((pid, image.to_string()));
            true
        },
    )
    .unwrap()
    .expect("taken over");

    assert_eq!(*asked.borrow(), vec![(cpid, own_image())]);
    assert!(exited_within(&mut child, 10), "holder child must be killed");
    assert_eq!(lock.pid(), me);
    assert_eq!(
        read(&path),
        LockFile {
            pid: me,
            image: own_image(),
            created: 77
        }
    );
    drop(lock);
    assert!(!path.exists(), "release removes our own lock");
}

#[test]
fn takeover_of_a_pid_only_lock_still_kills_the_holder() {
    // Legacy lock: just a pid, no image line -> logged as "?" and still taken over.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("saengharness.lock");
    let mut child = spawn_ping();
    let cpid = child.id();
    std::fs::write(&path, format!("{cpid}\n")).unwrap();
    let own = own_image();
    let seen = std::cell::Cell::new(None);

    let lock = InstanceLock::acquire(
        &path,
        |pid| {
            (pid == cpid).then(|| LiveProc {
                image: own.clone(),
                created: 0,
            })
        },
        |pid, image| {
            seen.set(Some((pid, image.is_empty())));
            true
        },
    )
    .unwrap()
    .expect("taken over");

    assert_eq!(seen.get(), Some((cpid, true)));
    assert!(exited_within(&mut child, 10));
    // Own liveness unknown -> created recorded as 0.
    assert_eq!(read(&path).created, 0);
    drop(lock);
    let _ = child.kill();
}

#[test]
fn declined_takeover_leaves_the_holder_running_and_the_lock_intact() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("saengharness.lock");
    let mut child = spawn_ping();
    let cpid = child.id();
    let body = format!("{cpid}\n{}\n0\n", own_image());
    std::fs::write(&path, &body).unwrap();
    let own = own_image();

    let got = InstanceLock::acquire(
        &path,
        |pid| {
            (pid == cpid).then(|| LiveProc {
                image: own.clone(),
                created: 0,
            })
        },
        |_, _| false,
    )
    .unwrap();

    assert!(got.is_none());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), body);
    assert!(child.try_wait().unwrap().is_none(), "holder must survive");
    child.kill().unwrap();
    child.wait().unwrap();
}

#[test]
fn stale_locks_are_replaced_without_asking() {
    let own = own_image();
    let me = std::process::id();
    // dead pid / a different program on the pid / empty garbage / our own pid
    type Probe = Box<dyn Fn(u32) -> Option<LiveProc>>;
    let cases: Vec<(String, Probe)> = vec![
        ("4000000\nsaengharness.exe\n0\n".into(), Box::new(|_| None)),
        (
            "4000001\nsaengharness.exe\n0\n".into(),
            Box::new(|pid| {
                (pid != std::process::id()).then(|| LiveProc {
                    image: "chrome.exe".into(),
                    created: 0,
                })
            }),
        ),
        ("garbage\n".into(), Box::new(|_| None)),
        (format!("{me}\n{own}\n0\n"), Box::new(|_| None)),
    ];
    for (i, (body, live)) in cases.into_iter().enumerate() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("saengharness.lock");
        std::fs::write(&path, body).unwrap();
        let lock = InstanceLock::acquire(&path, live, |_, _| panic!("case {i}: must not ask"))
            .unwrap()
            .unwrap_or_else(|| panic!("case {i}: acquired"));
        assert_eq!(read(&path).pid, me, "case {i}");
        drop(lock);
        assert!(!path.exists(), "case {i}");
    }
}

#[test]
fn an_unreadable_lock_path_is_an_error() {
    // A directory where the lock file should be: reading it fails with something other than NotFound.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("saengharness.lock");
    std::fs::create_dir(&path).unwrap();
    let err = InstanceLock::acquire(&path, |_| None, |_, _| panic!("no ask"))
        .err()
        .expect("read error");
    assert_ne!(err.kind(), std::io::ErrorKind::NotFound);
}

#[test]
fn an_unwritable_lock_path_still_yields_a_guard_that_removes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("missing_dir").join("saengharness.lock");
    let lock = InstanceLock::acquire(&path, |_| None, |_, _| false)
        .unwrap()
        .expect("guard even when the write fails");
    assert_eq!(lock.pid(), std::process::id());
    assert!(!path.exists());
    drop(lock); // nothing to remove: no panic
}

#[test]
fn drop_keeps_a_lock_that_now_records_another_pid_or_is_gone() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("saengharness.lock");
    let lock = InstanceLock::acquire(&path, |_| None, |_, _| false)
        .unwrap()
        .unwrap();
    // Another instance took the file over after us.
    let other = format!("{}\n{}\n0\n", std::process::id() + 1, own_image());
    std::fs::write(&path, &other).unwrap();
    drop(lock);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), other);

    // File already gone at release: fine.
    let lock = InstanceLock::acquire(&path, |_| None, |_, _| false)
        .unwrap()
        .unwrap();
    std::fs::remove_file(&path).unwrap();
    drop(lock);
    assert!(!path.exists());
}

#[test]
fn drop_survives_a_lock_file_that_cannot_be_removed() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("saengharness.lock");
    let lock = InstanceLock::acquire(&path, |_| None, |_, _| false)
        .unwrap()
        .unwrap();
    // An open handle that does not share DELETE makes the removal fail with a sharing violation.
    let held = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(1) // FILE_SHARE_READ only
        .open(&path)
        .unwrap();
    drop(lock); // remove fails: logged, not a panic
    assert!(path.exists(), "the stale lock stays for the pid check");
    drop(held);
}

#[test]
fn live_proc_reports_our_own_image_and_creation_time_and_none_for_a_dead_pid() {
    let me = live_proc(std::process::id()).expect("own process is live");
    assert_eq!(me.image, own_image());
    assert_ne!(me.created, 0);

    let mut child = spawn_ping();
    let c = live_proc(child.id()).expect("child is live");
    assert_eq!(c.image, "ping.exe");
    assert!(c.created > 0);
    child.kill().unwrap();
    child.wait().unwrap();

    assert_eq!(live_proc(4_000_000), None);
}

#[test]
fn real_probe_records_the_creation_time_and_never_holds_another_program() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("saengharness.lock");
    // A lock naming a live ping child: the real probe sees ping.exe, not our image -> stale.
    let mut child = spawn_ping();
    std::fs::write(&path, format!("{}\nsaengharness.exe\n0\n", child.id())).unwrap();
    let lock = InstanceLock::acquire(&path, live_proc, |_, _| panic!("no ask"))
        .unwrap()
        .unwrap();
    assert!(
        child.try_wait().unwrap().is_none(),
        "unrelated program survives"
    );
    let written = read(&path);
    assert_eq!(written.pid, std::process::id());
    assert_eq!(
        written.created,
        live_proc(std::process::id()).unwrap().created
    );
    drop(lock);
    child.kill().unwrap();
    child.wait().unwrap();
}

#[test]
fn held_decision_matches_the_probe_for_a_real_live_pid() {
    let me = std::process::id();
    let live = live_proc(me).unwrap();
    let f = LockFile {
        pid: me + 1,
        image: own_image(),
        created: live.created,
    };
    assert!(lock_held_by_other(&f, me, Some(&live), &own_image()));
    assert!(!lock_held_by_other(
        &LockFile {
            created: live.created + 1,
            ..f
        },
        me,
        Some(&live),
        &own_image()
    ));
}

// ---- the real takeover message box -------------------------------------------------------

mod boxes {
    use windows_sys::Win32::Foundation::{HWND, LPARAM};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetDlgItemTextW, GetWindowTextW, GetWindowThreadProcessId, IDNO, IDYES,
        PostMessageW, WM_COMMAND,
    };

    struct Search {
        pid: u32,
        found: HWND,
    }

    unsafe extern "system" fn visit(hwnd: HWND, lparam: LPARAM) -> i32 {
        // SAFETY: `lparam` is the `&mut Search` passed by `find` below, alive for the call.
        let s = unsafe { &mut *(lparam as *mut Search) };
        let mut pid = 0u32;
        let mut buf = [0u16; 64];
        // SAFETY: valid out-pointers of the stated sizes.
        let (n, _) = unsafe {
            GetWindowThreadProcessId(hwnd, &mut pid);
            (GetWindowTextW(hwnd, buf.as_mut_ptr(), 64), ())
        };
        if pid == s.pid && String::from_utf16_lossy(&buf[..n as usize]) == "Saengharness Bot" {
            s.found = hwnd;
            return 0;
        }
        1
    }

    /// Our own process's takeover box, if one is open (other processes' boxes are never touched).
    pub fn find() -> Option<HWND> {
        let mut s = Search {
            pid: std::process::id(),
            found: core::ptr::null_mut(),
        };
        // SAFETY: the callback only dereferences the `Search` we pass.
        unsafe { EnumWindows(Some(visit), &mut s as *mut Search as LPARAM) };
        (!s.found.is_null()).then_some(s.found)
    }

    pub fn text(hwnd: HWND) -> String {
        let mut buf = [0u16; 512];
        // SAFETY: valid buffer of the stated size; 0xFFFF is the message text's control id.
        let n = unsafe { GetDlgItemTextW(hwnd, 0xFFFF, buf.as_mut_ptr(), 512) };
        String::from_utf16_lossy(&buf[..n as usize])
    }

    pub fn press(hwnd: HWND, yes: bool) {
        let id = if yes { IDYES } else { IDNO };
        // SAFETY: posting a command to our own message box.
        unsafe { PostMessageW(hwnd, WM_COMMAND, id as usize, 0) };
    }
}

/// Run `confirm_takeover` on a thread, wait for its box, check its text, press a button.
fn drive_box(pid: u32, image: &str, yes: bool, expect: &[&str]) -> bool {
    let img = image.to_string();
    let t = std::thread::spawn(move || confirm_takeover(pid, &img));
    let until = Instant::now() + Duration::from_secs(10);
    let hwnd = loop {
        if let Some(h) = boxes::find() {
            break h;
        }
        assert!(Instant::now() < until, "takeover box never appeared");
        std::thread::sleep(Duration::from_millis(50));
    };
    let text = boxes::text(hwnd);
    for want in expect {
        assert!(text.contains(want), "box text {text:?} lacks {want:?}");
    }
    boxes::press(hwnd, yes);
    t.join().unwrap()
}

#[test]
fn takeover_box_names_the_holder_and_returns_the_button_pressed() {
    assert!(drive_box(
        4321,
        "saengharness.exe",
        true,
        &["PID 4321 (saengharness.exe)", "Yes = kill"]
    ));
    assert!(!drive_box(4322, "", false, &["PID 4322", "No = keep"]));
}
