//! Live smoke: the harness tools against real git and the real filesystem (docs/harness.md#tools).
//! Run: `cargo test --test all smoke_tools:: -- --ignored --nocapture`.

use std::path::Path;
use std::process::Command;

use harness::tools::ignore;

fn write(root: &Path, rel: &str, text: &str) {
    let p = root.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

fn git_ignores(root: &Path, rel: &str) -> bool {
    Command::new("git")
        .args(["check-ignore", "-q", "--no-index", rel])
        .current_dir(root)
        .status()
        .unwrap()
        .success()
}

/// The ignore chain agrees with `git check-ignore` on project rules (defaults aside).
#[test]
#[ignore = "live: real git; run with --ignored"]
fn ignore_chain_agrees_with_git_check_ignore() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    assert!(
        Command::new("git")
            .args(["init", "-q"])
            .current_dir(root)
            .status()
            .unwrap()
            .success()
    );
    write(root, ".gitignore", "build/\n*.log\n!keep.log\n/top.txt\n");
    write(root, "src/.gitignore", "gen/\n*.tmp\n");
    for rel in [
        "build/out.bin",
        "a/build/x.rs",
        "err.log",
        "keep.log",
        "top.txt",
        "sub/top.txt",
        "src/gen/a.rs",
        "src/x.tmp",
        "x.tmp",
        "src/main.rs",
    ] {
        let ours = ignore::is_file_ignored(root, rel, false);
        let git = git_ignores(root, rel);
        println!("{rel}: ours={ours} git={git}");
        assert_eq!(ours, git, "{rel}");
    }
}
