#![cfg(windows)]
//! Real Windows process-tree kill. Spawns `cmd.exe /D /S /C "ping -n 30
//! 127.0.0.1"` through the sanctioned spawn API, waits (bounded) for the
//! shell's `ping.exe` child (matched by image: its `conhost.exe` sibling would
//! not prove a descendant kill), kills the tree, and asserts both pids are
//! gone within the 2 s deadline.
//!
//! PID-reuse note: `pid_alive` is pid-based, so a pid reused right after the
//! kill reads as alive — a false failure, never a false pass.

use std::time::{Duration, Instant};

use common::process::{
    ConsoleMode, KillConfig, Program, ProgramInputs, SpawnSpec, kill_process_tree_cfg,
    process_snapshot, std_command, tree_pids,
};

fn pid_alive(pid: u32) -> bool {
    process_snapshot().iter().any(|e| e.pid == pid)
}

#[test]
fn kill_process_tree_kills_a_real_cmd_ping_tree() {
    let inputs = ProgramInputs::default();
    let program = Program::RepoTestCommand("ping -n 30 -w 1000 127.0.0.1".into());
    let spec = SpawnSpec {
        program: &program,
        inputs: &inputs,
        args: Vec::new(),
        cwd: None,
        console: ConsoleMode::NoWindow,
        show_tool_consoles: false,
    };

    let mut child = std_command(&spec)
        .expect("resolve cmd.exe")
        .spawn()
        .expect("spawn cmd /C ping");
    let root = child.id();

    // Bounded wait for the `ping.exe` child (by image: the shell's other
    // child, its `conhost.exe`, would not prove a descendant kill).
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut ping_pid = None;
    while Instant::now() < deadline {
        let snap = process_snapshot();
        let tree = tree_pids(&snap, root);
        if let Some(e) = snap
            .iter()
            .find(|e| e.pid != root && e.image == "ping.exe" && tree.contains(&e.pid))
        {
            ping_pid = Some(e.pid);
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let ping_pid = ping_pid.expect("cmd.exe should spawn a ping.exe child");

    let start = Instant::now();
    let ok = kill_process_tree_cfg(
        root,
        KillConfig {
            deadline_s: 2.0,
            poll_s: 0.1,
        },
    );
    let elapsed = start.elapsed();

    // Reap the shell handle no matter what the assertions find.
    let _ = child.wait();

    assert!(ok, "kill_process_tree_cfg reported surviving pids");
    assert!(
        elapsed < Duration::from_secs(2),
        "kill took {elapsed:?}, expected under the 2 s deadline"
    );
    assert!(!pid_alive(root), "shell pid {root} still alive after kill");
    assert!(
        !pid_alive(ping_pid),
        "ping pid {ping_pid} still alive after kill"
    );
}
