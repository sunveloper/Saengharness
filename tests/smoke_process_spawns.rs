//! Live smoke S9.46 (docs/smoke-checks.md, docs/process.md, M9.10): the helper spawns moved onto
//! `common::process::plain_command` run the real programs on this machine — `Program::Git` reads
//! this checkout's HEAD, `Program::Bsk` runs `bsk --version` (skips without bsk),
//! `Program::Chrome` starts headless Chrome on a throwaway profile, which writes
//! `DevToolsActivePort`, then is killed. A missing path is `NotFound` naming it.
//! Run: `cargo test --test all smoke_process_spawns:: -- --ignored --nocapture`.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use common::process::{ConsoleMode, Program, plain_command};

fn bsk() -> Option<PathBuf> {
    let home = std::env::var("USERPROFILE").ok()?;
    let p = Path::new(&home).join(".local").join("bin").join("bsk.exe");
    p.is_file().then_some(p)
}

#[test]
#[ignore = "live: real git, bsk and Chrome through common::process"]
fn helper_spawns_run_the_real_programs() {
    let started = Instant::now();
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let out = plain_command(&Program::Git, ConsoleMode::NoWindow)
        .unwrap()
        .args(["rev-parse", "--short", "HEAD"])
        .current_dir(root)
        .output()
        .unwrap();
    let head = String::from_utf8_lossy(&out.stdout).trim().to_string();
    println!("git HEAD {head}");
    assert!(out.status.success() && head.len() >= 7, "{out:?}");

    match bsk() {
        Some(exe) => {
            let out = plain_command(&Program::Bsk(exe), ConsoleMode::NoWindow)
                .unwrap()
                .arg("--version")
                .output()
                .unwrap();
            let v = String::from_utf8_lossy(&out.stdout).trim().to_string();
            println!("bsk {v}");
            assert!(out.status.success() && v.contains('.'), "{out:?}");
        }
        None => println!("skip bsk: no ~/.local/bin/bsk.exe"),
    }

    let chrome = PathBuf::from(r"C:\Program Files\Google\Chrome\Application\chrome.exe");
    assert!(
        chrome.is_file(),
        "Chrome not installed at {}",
        chrome.display()
    );
    let tmp = tempfile::tempdir().unwrap();
    let profile = tmp.path().join("profile");
    let mut child = plain_command(&Program::Chrome(chrome), ConsoleMode::NoWindow)
        .unwrap()
        .args([
            "--headless=new",
            "--remote-debugging-port=0",
            &format!("--user-data-dir={}", profile.display()),
            "--no-first-run",
            "about:blank",
        ])
        .spawn()
        .unwrap();
    let port_file = profile.join("DevToolsActivePort");
    let deadline = Instant::now() + Duration::from_secs(30);
    while !port_file.is_file() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(200));
    }
    let _ = child.kill();
    let _ = child.wait();
    assert!(port_file.is_file(), "Chrome never wrote DevToolsActivePort");

    let gone = tmp.path().join("no-such-chrome.exe");
    let err = plain_command(&Program::Chrome(gone.clone()), ConsoleMode::NoWindow).unwrap_err();
    assert!(err.to_string().contains("no-such-chrome.exe"), "{err}");
    println!("spawns smoke in {:.1} s", started.elapsed().as_secs_f64());
}
