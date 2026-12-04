//! Live smoke S11.79 (docs/smoke-checks.md, docs/terminal.md): `common::process::pty` on a real
//! ConPTY, no Discord. Spawns the `!terminal` shell the API picks (`Program::TerminalShell`:
//! pwsh, else Windows PowerShell) in a temp cwd, answers the cursor query, types a command and
//! reads its output back (the marker is built by the shell, so the echo alone cannot match),
//! then closes it and checks the shell is gone.
//!
//! Unverified: a real Discord pager (smoke_terminal covers it).
//! Run: `cargo test --test all smoke_pty:: -- --ignored --nocapture`.

use std::io::Read;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::process::pty::{self, PtySpec};
use common::process::{Program, ProgramInputs, process_snapshot};

#[test]
#[ignore = "live: real ConPTY shell; run with --ignored"]
fn the_terminal_shell_runs_a_typed_command_and_close_ends_it() {
    let started = Instant::now();
    let exe = Program::TerminalShell
        .resolve(&ProgramInputs::default())
        .expect("terminal shell")
        .exe;
    let cwd = tempfile::tempdir().unwrap();
    let spec = PtySpec {
        exe,
        args: vec!["-NoProfile".to_owned()],
        cwd: cwd.path().to_path_buf(),
        rows: 30,
        cols: 120,
        env: vec![("POWERSHELL_UPDATECHECK".to_owned(), "Off".to_owned())],
    };
    let (pty, mut reader) = pty::spawn(&spec).expect("spawn the shell");
    let write = pty.writer();
    let out = Arc::new(Mutex::new(String::new()));
    let (sink, answer) = (out.clone(), write.clone());
    std::thread::spawn(move || {
        let mut buf = [0u8; 4096];
        while let Ok(n) = reader.read(&mut buf) {
            if n == 0 {
                break;
            }
            if buf[..n].windows(4).any(|w| w == b"\x1b[6n") {
                let _ = answer(b"\x1b[1;1R");
            }
            sink.lock()
                .unwrap()
                .push_str(&String::from_utf8_lossy(&buf[..n]));
        }
    });
    // The prompt may need a moment; type until the computed marker shows.
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        write(b"Write-Output (\"saengharness-pty-\" + (6*7))\r").expect("type");
        std::thread::sleep(Duration::from_millis(500));
        if out.lock().unwrap().contains("saengharness-pty-42") {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "no output: {:?}",
            out.lock().unwrap()
        );
    }
    let closing = Instant::now();
    pty.close();
    let close_took = closing.elapsed();
    assert!(
        close_took < Duration::from_secs(5),
        "close took {close_took:?}"
    );
    assert!(
        write(b"x").is_err(),
        "the writer must fail after close (BrokenPipe)"
    );
    let own = std::process::id();
    let leftovers: Vec<_> = process_snapshot()
        .into_iter()
        .filter(|e| e.ppid == own && matches!(e.image.as_str(), "conhost.exe" | "openconsole.exe"))
        .collect();
    assert!(leftovers.is_empty(), "console host left: {leftovers:?}");
    println!(
        "pty smoke: output seen, close took {close_took:?}, no host left, total {:?}",
        started.elapsed()
    );
}
