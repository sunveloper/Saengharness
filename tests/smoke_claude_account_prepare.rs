//! Live smoke S9.42 (docs/smoke-checks.md, docs/dev-scripts.md#saengharness-claude-account-prepare):
//! the real `saengharness claude-account prepare <temp dir>` against the real `~/.claude`: real
//! junctions (Windows `mklink /J`) to its shared dirs, a copied `settings.json`, never the
//! credentials; a second run is a no-op. The links are removed with `remove_dir` (the link only,
//! never its target) before the temp dir goes.
//! Run: `cargo test --test all smoke_claude_account_prepare:: -- --ignored --nocapture`.

use std::process::Command;

#[test]
#[ignore = "live: links the real ~/.claude shared dirs into a temp dir"]
fn prepare_links_the_real_claude_dir_into_a_temp_dir() {
    let home = std::env::home_dir().unwrap();
    let source = home.join(".claude");
    assert!(source.is_dir(), "no {}", source.display());
    let tmp = tempfile::tempdir().unwrap();
    let dst = tmp.path().join("claude-smoke");
    let run = || {
        let started = std::time::Instant::now();
        let out = Command::new(env!("CARGO_BIN_EXE_saengharness"))
            .args(["claude-account", "prepare"])
            .arg(&dst)
            .arg("--source")
            .arg(&source)
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        println!(
            "--- prepare {} ms, exit {:?}:\n{text}{}",
            started.elapsed().as_millis(),
            out.status.code(),
            String::from_utf8_lossy(&out.stderr)
        );
        (out.status.success(), text)
    };
    let (ok, first) = run();
    let linked: Vec<_> = bot::claude::account::SHARED_DIRS
        .iter()
        .map(|name| dst.join(name))
        .filter(|path| path.exists())
        .collect();
    for link in &linked {
        let entries = std::fs::read_dir(link).map(|d| d.count()).unwrap_or(0);
        println!("{}: {entries} entries through the link", link.display());
    }
    let (ok2, second) = run();
    let creds_copied = dst.join(".credentials.json").exists() || dst.join(".claude.json").exists();
    for link in &linked {
        std::fs::remove_dir(link).unwrap();
    }
    assert!(ok && ok2, "{first}{second}");
    assert!(
        first.starts_with("mkdir ") && first.contains("/login"),
        "{first}"
    );
    assert!(!linked.is_empty(), "no shared dir linked: {first}");
    assert!(!creds_copied, "credentials must never be copied");
    assert!(
        second.starts_with("nothing to do (already set up)"),
        "{second}"
    );
}
