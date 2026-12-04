//! Live smoke: the real `bot` test binary under a scratch `TEMP`. The fixtures used to drop
//! their `TempDir` before the SQLite connection living inside it (field order), so on Windows
//! every such test left a `%TEMP%\.tmp*` dir with `bot.db` behind: 768 per `cargo test -p bot`
//! on 2026-11-12, 12,223 dirs / 6 GB in a day (docs/agent-lessons.md "TempDir before the
//! connection"). Runs the modules that leaked most with `TMP`/`TEMP` pointed at a fresh dir and
//! counts what survives. Run:
//! `cargo test --test all smoke_tempdir_hygiene:: -- --ignored --nocapture`.

use std::path::{Path, PathBuf};
use std::process::Command;

/// Modules that leaked most before the fix (leftovers per run on 2026-11-12):
/// commands 185, jobs 72, kanban_runner 59, runner 59, claude_main_account 58, dashboard 50,
/// lifecycle 46, lounge 9 (every `server()` call), git_guard 12 (`mem::forget` by design).
const MODULES: &[&str] = &[
    "commands::",
    "kanban_runner::",
    "claude_main_account::",
    "dashboard::",
    "lounge::",
    "git_guard::",
    "daily_work::",
    "prompt_eval::",
];

/// What the same modules leave after the fixes (measured 2026-11-12, three runs: 1, 1, 1 — the
/// one is `kanban_runner::the_first_installed_runner_stays`, whose store is pinned in the
/// process-wide `kanban_runner::install` OnceLock for the binary's life). Field order alone left
/// 23, `scratch::Scratch` on the spawned-holder fixtures 5; before any fix the same list left 403.
/// A fixture whose store outlives the test body uses `scratch::Scratch`
/// (docs/dev-scripts.md#test-layout), which sweeps the dir again when the test thread exits.
const CEILING: usize = 2;

fn scratch() -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "saengharness-tempdir-hygiene-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn leftovers(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.path().is_dir())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with(".tmp"))
        .collect();
    names.sort();
    names
}

#[test]
#[ignore = "live: runs the real bot test binary (~1 min); run with --ignored"]
fn the_bot_tests_leave_no_tempdir_per_test_behind() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let scratch = scratch();
    let mut cmd = Command::new(env!("CARGO"));
    cmd.current_dir(root)
        .args(["test", "--quiet", "-p", "bot", "--test", "all", "--"])
        .args(MODULES)
        .env("TMP", &scratch)
        .env("TEMP", &scratch)
        .env("TMPDIR", &scratch);
    // The host shell's bot env breaks ~100 bot tests (docs/git-hooks-env.md): scrub it.
    for (key, _) in std::env::vars_os() {
        let key = key.to_string_lossy().into_owned();
        if key.starts_with("SAENGHARNESS_")
            || key.starts_with("HARNESS_")
            || key.starts_with("ANVIL_")
            || key == "CLAUDE_CONFIG_DIR"
        {
            cmd.env_remove(&key);
        }
    }
    let out = cmd.output().unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let summary = text
        .lines()
        .find(|l| l.starts_with("test result:"))
        .unwrap_or("(no test result line)")
        .to_owned();
    println!(
        "--- cargo test {}: {}\n{summary}",
        MODULES.join(" "),
        out.status
    );
    assert!(
        out.status.success(),
        "the bot tests must pass first:\n{text}"
    );
    assert!(
        summary.contains(" 0 failed"),
        "the bot tests must pass first: {summary}"
    );

    let left = leftovers(&scratch);
    println!(
        "--- {} .tmp* dir(s) left in {} (ceiling {CEILING})",
        left.len(),
        scratch.display()
    );
    for name in left.iter().take(12) {
        let inside: Vec<String> = std::fs::read_dir(scratch.join(name))
            .map(|d| {
                d.filter_map(|e| e.ok())
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
        println!("    {name}: {}", inside.join(" "));
    }
    // The connections are closed by now: the leftovers go, then the scratch dir itself.
    let _ = std::fs::remove_dir_all(&scratch);
    assert!(
        left.len() <= CEILING,
        "{} temp dirs survived the bot tests (ceiling {CEILING}): a fixture drops its TempDir \
         before the connection inside it, or a spawned holder's fixture lost its scratch::Scratch \n         (docs/agent-lessons.md)",
        left.len()
    );
}
