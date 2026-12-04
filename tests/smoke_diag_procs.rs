//! Live smoke S9.41 (docs/smoke-checks.md, docs/dev-scripts.md#saengharness-diag-procs): the real
//! `saengharness diag procs` on a temp data dir while a real child holding that dir's sessions path
//! runs with no bot above it (spawned here, then killed): the census lists it as a leftover
//! (exit 1), and after the kill it is gone. Read-only otherwise; touches no running bot.
//! Run: `cargo test --test all smoke_diag_procs:: -- --ignored --nocapture`.

use std::process::Command;

#[cfg(windows)]
#[test]
#[ignore = "live: real process census (PowerShell Get-CimInstance) + a real spawned child"]
fn diag_procs_lists_a_real_leftover_child() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("config.toml");
    std::fs::write(&cfg, "").unwrap();
    let marker = dir.path().join("sessions").join("smoke-procs");
    let run = || {
        let started = std::time::Instant::now();
        let out = Command::new(env!("CARGO_BIN_EXE_saengharness"))
            .arg("--config")
            .arg(&cfg)
            .args(["diag", "procs"])
            .env_remove("SAENGHARNESS_CONFIG")
            .env_remove("SAENGHARNESS_DATA_DIR")
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        println!(
            "--- diag procs {} ms, exit {:?}:\n{text}",
            started.elapsed().as_millis(),
            out.status.code()
        );
        (out.status.code(), text)
    };
    let mut child = Command::new("cmd")
        .args(["/d", "/c", "ping -n 30 -w 1000 127.0.0.1 >nul & rem"])
        .arg(&marker)
        .spawn()
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(500));
    let (code, text) = run();
    child.kill().unwrap();
    child.wait().unwrap();
    assert_eq!(code, Some(1), "{text}");
    assert!(
        text.contains(&format!("LEFTOVER PID={:<7}", child.id())),
        "{text}"
    );
    assert!(text.contains("== Saengharness main process =="), "{text}");
    let (_, after) = run();
    assert!(
        !after.contains(&format!("PID={:<7}", child.id())),
        "{after}"
    );
}
