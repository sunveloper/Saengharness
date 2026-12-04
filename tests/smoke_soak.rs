//! Live smoke: real `cargo xtask soak` on the installed bot's logs (`%LOCALAPPDATA%\Saengharness\logs`):
//! exit 0, a header naming the dir and one day-log line per kept day (docs/dev-scripts.md#soak).
//! Run: `cargo test --test all smoke_soak::soak_counts_the_installed_logs -- --ignored --nocapture`.

use std::path::Path;
use std::process::Command;

#[test]
#[ignore = "live: real cargo xtask soak on the installed logs"]
fn soak_counts_the_installed_logs() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let out = Command::new(env!("CARGO"))
        .args(["run", "--quiet", "--manifest-path"])
        .arg(root.join("xtask").join("Cargo.toml"))
        .args(["--", "soak"])
        .current_dir(root)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    println!(
        "--- xtask soak: {}\n{text}{}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(out.status.code(), Some(0));
    assert!(text.starts_with("soak: "), "{text}");
    let days: Vec<&str> = text.lines().filter(|l| l.starts_with("- 20")).collect();
    assert!(!days.is_empty(), "no day line: {text}");
    for day in days {
        assert!(
            day.contains(": errors ") && day.contains(", panics ") && day.contains(", restarts "),
            "{day}"
        );
    }
}
