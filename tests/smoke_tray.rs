//! Live smoke S8.7 (docs/smoke-checks.md, docs/tray.md):
//! `tray_exit_leaves_no_process_of_the_tree`: the built saengharness in `tray-host` mode (the real
//! `bot::tray::host` window, message loop and menu handler, with a real `cmd` + `ping` child tree
//! in a Job Object) gets the Exit menu command posted to its tray window, exactly as a click on
//! "Exit" posts it; the host process and every process of its tree are gone afterwards. The full
//! bot is not used: it would purge and post to a Discord channel and hold the instance lock while
//! another instance may run on the same token, and a real claude/agy child spends quota.
//! `the_built_exe_reports_the_branch_version` (S8.22): the built saengharness's `--version` and the
//! tray title it carries name `v<branch>` of this checkout (docs/tray.md#version).
//! `the_built_exe_embeds_the_tray_icon`: the built saengharness holds the bytes of
//! `assets/Lara2.ico` (the only shipped tray image).
//! `a_hard_killed_host_takes_its_child_tree`: the same host, killed hard (TerminateProcess, as
//! Task Manager or `taskkill /F`); its child is in no job of its own, so only the bot job the
//! host joined at start (`JobObject::join_self`, docs/process.md) can take the tree down.
//! `tray_restart_failing_keeps_the_host_up_until_exit`: the same host gets Restart posted (its
//! target has no restart: `tray: restart` warn, the tray stays), proves the host and its `ping`
//! are still alive, shows the real icon (attach), then Exit ends it with the tree gone. Every
//! post goes to the spawned host's own pid, never to another tray (the owner's bot has one).
//! A real mouse click on the icon or menu is not verified: the smoke posts the `WM_COMMAND`.
//! Run: `cargo test --test all -- --ignored --exact smoke_tray::tray_exit_leaves_no_process_of_the_tree`.

use std::collections::HashSet;
use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use bot::tray::{ID_EXIT, ID_RESTART, post_menu_command};
use common::process::{process_snapshot, surviving_pids, tree_pids};

fn wait_for(limit: Duration, mut done: impl FnMut() -> bool) -> bool {
    let until = Instant::now() + limit;
    while Instant::now() < until {
        if done() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    done()
}

#[test]
#[ignore = "live: spawns the real tray host and a child tree"]
fn tray_exit_leaves_no_process_of_the_tree() {
    let started = Instant::now();
    let mut host = Command::new(env!("CARGO_BIN_EXE_saengharness"))
        .args(["tray-host", "--child", "ping -n 60 -w 1000 127.0.0.1"])
        .stdout(Stdio::piped())
        .spawn()
        .expect("tray-host spawn");
    let host_pid = host.id();
    let mut line = String::new();
    BufReader::new(host.stdout.take().expect("stdout"))
        .read_line(&mut line)
        .expect("child line");
    assert!(line.starts_with("tray-host: child "), "{line:?}");
    let mut tree = HashSet::new();
    let pinging = wait_for(Duration::from_secs(10), || {
        let snapshot = process_snapshot();
        tree = tree_pids(&snapshot, host_pid);
        snapshot
            .iter()
            .any(|entry| tree.contains(&entry.pid) && entry.image.eq_ignore_ascii_case("PING.EXE"))
    });
    assert!(pinging, "no ping in the tree: {tree:?}");
    assert!(tree.len() >= 3, "host + cmd + ping expected: {tree:?}");
    assert!(
        wait_for(Duration::from_secs(5), || post_menu_command(
            host_pid, ID_EXIT
        )),
        "no tray window for pid {host_pid}"
    );
    let mut status = None;
    assert!(
        wait_for(Duration::from_secs(10), || {
            status = host.try_wait().expect("try_wait");
            status.is_some()
        }),
        "tray-host still running after Exit"
    );
    assert!(status.expect("status").success(), "{status:?}");
    let mut left = HashSet::new();
    let gone = wait_for(Duration::from_secs(5), || {
        left = surviving_pids(&tree, &process_snapshot());
        left.is_empty()
    });
    assert!(gone, "processes left: {left:?}");
    println!(
        "tray exit: tree of {} gone in {:.2} s",
        tree.len(),
        started.elapsed().as_secs_f64()
    );
}

#[test]
#[ignore = "live: spawns the real tray host and a child tree"]
fn tray_restart_failing_keeps_the_host_up_until_exit() {
    let started = Instant::now();
    let mut host = Command::new(env!("CARGO_BIN_EXE_saengharness"))
        .args(["tray-host", "--child", "ping -n 60 -w 1000 127.0.0.1"])
        .stdout(Stdio::piped())
        .spawn()
        .expect("tray-host spawn");
    let host_pid = host.id();
    let mut line = String::new();
    BufReader::new(host.stdout.take().expect("stdout"))
        .read_line(&mut line)
        .expect("child line");
    assert!(line.starts_with("tray-host: child "), "{line:?}");
    let mut tree = HashSet::new();
    let pinging = wait_for(Duration::from_secs(10), || {
        let snapshot = process_snapshot();
        tree = tree_pids(&snapshot, host_pid);
        snapshot
            .iter()
            .any(|entry| tree.contains(&entry.pid) && entry.image.eq_ignore_ascii_case("PING.EXE"))
    });
    assert!(pinging, "no ping in the tree: {tree:?}");
    assert!(
        wait_for(Duration::from_secs(5), || post_menu_command(
            host_pid, ID_RESTART
        )),
        "no tray window for pid {host_pid}"
    );
    // The failed Restart must leave the host running: give the window time to handle it.
    std::thread::sleep(Duration::from_secs(1));
    assert!(
        host.try_wait().expect("try_wait").is_none(),
        "Restart ended the host"
    );
    assert!(
        surviving_pids(&tree, &process_snapshot()).len() == tree.len(),
        "Restart killed part of the tree"
    );
    assert!(post_menu_command(host_pid, ID_EXIT));
    let mut status = None;
    assert!(
        wait_for(Duration::from_secs(10), || {
            status = host.try_wait().expect("try_wait");
            status.is_some()
        }),
        "tray-host still running after Exit"
    );
    assert!(status.expect("status").success(), "{status:?}");
    let mut left = HashSet::new();
    let gone = wait_for(Duration::from_secs(5), || {
        left = surviving_pids(&tree, &process_snapshot());
        left.is_empty()
    });
    assert!(gone, "processes left: {left:?}");
    println!(
        "tray restart refused, then exit: tree of {} gone in {:.2} s",
        tree.len(),
        started.elapsed().as_secs_f64()
    );
}

#[test]
#[ignore = "live: spawns the real tray host and a child tree"]
fn a_hard_killed_host_takes_its_child_tree() {
    let started = Instant::now();
    let mut host = Command::new(env!("CARGO_BIN_EXE_saengharness"))
        .args(["tray-host", "--child", "ping -n 60 -w 1000 127.0.0.1"])
        .stdout(Stdio::piped())
        .spawn()
        .expect("tray-host spawn");
    let host_pid = host.id();
    let mut line = String::new();
    BufReader::new(host.stdout.take().expect("stdout"))
        .read_line(&mut line)
        .expect("child line");
    assert!(line.starts_with("tray-host: child "), "{line:?}");
    let mut tree = HashSet::new();
    let pinging = wait_for(Duration::from_secs(10), || {
        let snapshot = process_snapshot();
        tree = tree_pids(&snapshot, host_pid);
        snapshot
            .iter()
            .any(|entry| tree.contains(&entry.pid) && entry.image.eq_ignore_ascii_case("PING.EXE"))
    });
    assert!(pinging, "no ping in the tree: {tree:?}");
    // TerminateProcess, as Task Manager "End task" or `taskkill /F`: no drop, no Exit handler.
    host.kill().expect("hard kill");
    host.wait().expect("wait");
    let mut left = HashSet::new();
    let gone = wait_for(Duration::from_secs(5), || {
        left = surviving_pids(&tree, &process_snapshot());
        left.is_empty()
    });
    assert!(gone, "processes left after a hard kill: {left:?}");
    println!(
        "hard kill: tree of {} gone in {:.2} s",
        tree.len(),
        started.elapsed().as_secs_f64()
    );
}

#[test]
#[ignore = "live: reads the real built exe"]
fn the_built_exe_embeds_the_tray_icon() {
    let icon =
        std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/Lara2.ico")).expect("icon");
    let exe = std::fs::read(env!("CARGO_BIN_EXE_saengharness")).expect("exe");
    assert!(
        exe.windows(icon.len())
            .any(|window| window == icon.as_slice()),
        "Lara2.ico ({} bytes) not embedded in the exe ({} bytes)",
        icon.len(),
        exe.len()
    );
    println!(
        "tray icon: {} bytes embedded in a {} byte exe",
        icon.len(),
        exe.len()
    );
}

#[test]
#[ignore = "live: runs the real built exe and git"]
fn the_built_exe_reports_the_branch_version() {
    let git = |args: &[&str]| {
        let out = Command::new("git").args(args).output().expect("git");
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    };
    let expected = bot::build_version::derive(
        Some(&git(&["rev-parse", "--abbrev-ref", "HEAD"])),
        Some(&git(&["log", "-1", "--format=%s"])),
        Some(&git(&[
            "log",
            "-1",
            "--format=%cd",
            "--date=format-local:%Y-%m-%d-%H%M%S",
        ])),
    );
    assert!(expected.starts_with("v20"), "checkout version {expected}");
    let out = Command::new(env!("CARGO_BIN_EXE_saengharness"))
        .arg("--version")
        .output()
        .expect("saengharness --version");
    let printed = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    assert_eq!(printed, format!("saengharness {expected}"));
    let title = format!("Saengharness {expected} (Running)");
    let exe = std::fs::read(env!("CARGO_BIN_EXE_saengharness")).expect("exe");
    assert!(
        exe.windows(title.len()).any(|w| w == title.as_bytes()),
        "tray title {title:?} not in the exe"
    );
    println!("version: {printed}; tray title {title:?} embedded");
}
