//! Live smoke S11.115 (docs/smoke-checks.md, docs/skills.md#claude-listing; owner 2026-11-02):
//! the bot's skills reach the claude CLI. The embedded bundles are extracted into a temp
//! `<data>/skills-embedded` (`skills::extract_all`, the boot path), `skills::sync_claude_dir`
//! links them under `<data>/claude-skills/.claude/skills/` (junctions on Windows), and a real
//! `claude -p --model haiku --add-dir <data>/claude-skills` turn on a web-page request that
//! names no skill lists `oil-ui` in its init event and calls the `Skill` tool with it.
//! Uses the owner's default login (`CLAUDE_CONFIG_DIR` removed).
//! Run: `cargo test --test all smoke_claude_skills:: -- --ignored --nocapture`.

use std::io::Write;
use std::process::{Command, Stdio};
use std::time::Instant;

#[test]
#[ignore = "live: real claude CLI turn; run with --ignored"]
fn a_web_page_request_makes_claude_load_the_bots_oil_ui_skill() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    bot::skills::extract_all(&bot::skills::harness_dirs(&data)[0]);
    let names = bot::skills::sync_claude_dir(&data).unwrap();
    assert!(names.iter().any(|n| n == "oil-ui"), "{names:?}");
    let cwd = tmp.path().join("cwd");
    std::fs::create_dir_all(&cwd).unwrap();
    let started = Instant::now();
    // Prompt on stdin like the bot (`--add-dir` takes several values and would eat a trailing
    // positional prompt).
    let mut child = Command::new("claude")
        .arg("--add-dir")
        .arg(bot::skills::claude_dir(&data))
        .args([
            "-p",
            "--model",
            "haiku",
            "--output-format",
            "stream-json",
            "--verbose",
        ])
        .env_remove("CLAUDE_CONFIG_DIR")
        .current_dir(&cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(
            b"Build a landing page for a small coffee shop. Before writing anything, load the \
              guidance that fits this task, then reply with one line naming the design approach. \
              Write no file.",
        )
        .unwrap();
    let out = child.wait_with_output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let init = stdout
        .lines()
        .find(|l| l.contains("\"subtype\":\"init\""))
        .unwrap_or_default();
    let skill_calls: Vec<&str> = stdout
        .lines()
        .filter(|l| l.contains("\"name\":\"Skill\""))
        .collect();
    println!(
        "--- {:.1}s {}\nskill calls: {skill_calls:?}",
        started.elapsed().as_secs_f64(),
        out.status
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(init.contains("\"oil-ui\""), "oil-ui not listed\n{init}");
    assert!(
        skill_calls.iter().any(|l| l.contains("oil-ui")),
        "claude never loaded oil-ui\n{stdout}"
    );
}
