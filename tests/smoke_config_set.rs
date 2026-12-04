//! Live smoke: the real `cargo xtask config-set` on a temp copy of `config.example.toml`. Proves
//! it rewrites only the `goal_continuations` line (every other byte equal), prints no value, a
//! dry run writes nothing, and a key in two tables is refused. Run:
//! `cargo test --test all smoke_config_set:: -- --ignored --nocapture` (docs/dev-scripts.md#config-set).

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

#[test]
#[ignore = "live: real cargo xtask config-set on a temp config copy; run with --ignored"]
fn config_set_rewrites_only_the_named_line() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("config.toml");
    let example = std::fs::read_to_string(root.join("config.example.toml")).unwrap();
    let seeded = example.replace("goal_continuations = 0", "goal_continuations = 30");
    assert_ne!(seeded, example, "example lost its goal_continuations line");
    std::fs::write(&file, &seeded).unwrap();
    let f = file.to_str().unwrap();

    let (code, text) = xtask(&[
        "config-set",
        "goal_continuations",
        "0",
        "--file",
        f,
        "--dry-run",
    ]);
    assert_eq!(code, Some(0), "{text}");
    assert!(
        text.contains("[saengharness] goal_continuations at"),
        "{text}"
    );
    assert!(text.contains("would change"), "{text}");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), seeded);

    let (code, text) = xtask(&["config-set", "goal_continuations", "0", "--file", f]);
    assert_eq!(code, Some(0), "{text}");
    assert!(text.trim_end().ends_with(" changed"), "{text}");
    assert!(!text.contains("30 "), "printed a value: {text}");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), example);

    let (code, text) = xtask(&["config-set", "model", "\"x\"", "--file", f]);
    assert_eq!(code, Some(2), "{text}");
    assert!(text.contains("pick one with --section"), "{text}");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), example);
}
