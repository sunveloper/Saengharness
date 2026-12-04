//! Live smoke: the real `cargo xtask disk` on this repo's target drive. Proves it reads the
//! drive's free space, passes a floor of 0, and with `--dry-run` under an impossible floor fails
//! with the one-line reason while deleting nothing. Run:
//! `cargo test --test all smoke_disk_guard:: -- --ignored --nocapture` (docs/dev-scripts.md#disk).

use std::path::Path;
use std::process::Command;

fn xtask(args: &[&str]) -> (Option<i32>, String) {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("xtask")
        .join("Cargo.toml");
    let out = Command::new(env!("CARGO"))
        .args(["run", "--quiet", "--manifest-path"])
        .arg(&manifest)
        .arg("--")
        .args(args)
        .output()
        .unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    println!("--- xtask {}: {}\n{text}", args.join(" "), out.status);
    (out.status.code(), text)
}

fn deps_files() -> usize {
    let deps = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("target")
        .join("debug")
        .join("deps");
    std::fs::read_dir(deps).map(|d| d.count()).unwrap_or(0)
}

#[test]
#[ignore = "live: real cargo xtask disk on the target drive; run with --ignored"]
fn disk_guard_reads_free_space_and_dry_run_deletes_nothing() {
    let (code, text) = xtask(&["disk", "--floor", "0"]);
    assert_eq!(code, Some(0), "{text}");
    assert!(text.contains("GB free (floor 0 GB)"), "{text}");

    let before = deps_files();
    let (code, text) = xtask(&["disk", "--floor", "1000000", "--dry-run"]);
    assert_eq!(code, Some(2), "{text}");
    assert!(text.contains("disk: would prune"), "{text}");
    assert!(text.contains("after pruning, floor 1000000 GB"), "{text}");
    assert_eq!(deps_files(), before, "dry run deleted files");
}
