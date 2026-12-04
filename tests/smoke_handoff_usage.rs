//! Live smoke S9.33 (docs/smoke-checks.md, docs/claude.md#handoff-usage): the built
//! `saengharness diag handoff-usage --rows` on the owner's real Claude transcripts
//! (`~/.claude/projects` + every `~/.claude-N/projects`): succeeds and prints the summary lines.
//! Read only: nothing is written.
//! Run: `cargo test --test all smoke_handoff_usage:: -- --ignored --nocapture`.

use std::process::{Command, Output};
use std::time::Instant;

fn saengharness(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_saengharness"))
        .args(["diag", "handoff-usage"])
        .args(args)
        .output()
        .unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).replace("\r\n", "\n")
}

/// Summary lines only (`handoffs:` / `idle `).
fn summary(stdout: &str) -> Vec<&str> {
    stdout
        .lines()
        .filter(|l| l.starts_with("handoffs:") || l.starts_with("idle "))
        .collect()
}

#[test]
#[ignore = "live: reads the owner's real Claude transcripts; run with --ignored"]
fn diag_handoff_usage_reads_real_transcripts() {
    let started = Instant::now();
    let out = saengharness(&["--rows"]);
    let all = text(&out.stdout);
    println!("all profiles:\n{all}{}", text(&out.stderr));
    assert!(out.status.success(), "no handoff in any profile: {out:?}");
    assert!(
        all.lines().any(|l| l.contains(" idle=")),
        "--rows printed rows"
    );
    assert!(summary(&all)[0].starts_with("handoffs: "));
    println!("{} ms", started.elapsed().as_millis());
}
