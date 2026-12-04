//! Live smoke S9.40 (docs/smoke-checks.md, docs/dev-scripts.md#saengharness-diag-smoke): the real
//! `saengharness diag smoke` against the real CLIs, cheapest combo each: `claude --model haiku
//! --effort low` (the CLI's default account), `agy --model gemini-3.8-flash --effort low`, and
//! `usage` (every account the bot sees: at least one real fetch answers, the within-TTL re-read
//! makes 0 HTTP calls). Costs 2 real pings + one usage fetch per account. Needs `claude` and `agy`
//! installed and a logged-in Claude account. Env `CLAUDE_CONFIG_DIR` removed (the default account).
//! Run: `cargo test --test all smoke_diag_smoke:: -- --ignored --nocapture`.

use std::process::Command;

fn diag_smoke(args: &[&str]) -> (bool, String) {
    let config = tempfile::tempdir().unwrap();
    let file = config.path().join("config.toml");
    std::fs::write(&file, "").unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_saengharness"))
        .arg("--config")
        .arg(&file)
        .args(["diag", "smoke"])
        .args(args)
        .env_remove("CLAUDE_CONFIG_DIR")
        .output()
        .expect("run saengharness");
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    println!("--- diag smoke {}:\n{text}", args.join(" "));
    (out.status.success(), text)
}

#[test]
#[ignore = "live: real claude + agy CLIs and the usage API; run with --ignored"]
fn diag_smoke_pings_each_cli_and_reads_usage() {
    let (ok, text) = diag_smoke(&["claude", "--model", "haiku", "--effort", "low"]);
    assert!(ok, "{text}");
    assert!(text.contains("OK   haiku            low     "), "{text}");
    assert!(
        text.contains("[claude-haiku-5-5]") && text.contains("1/1 ok"),
        "{text}"
    );

    let (ok, text) = diag_smoke(&["agy", "--model", "gemini-3.8-flash", "--effort", "low"]);
    assert!(ok, "{text}");
    assert!(
        text.contains("[gemini-3.8-flash]") && text.contains("1/1 ok"),
        "{text}"
    );

    // An account with an expired or missing token fails its own line; the smoke needs one real
    // answer and the cache verdict.
    let (_, text) = diag_smoke(&["usage"]);
    assert!(
        text.lines()
            .any(|l| l.starts_with("✓ ") && l.contains("weekly=")),
        "{text}"
    );
    assert!(
        text.contains("✓ cache: re-read within TTL made 0 HTTP calls"),
        "{text}"
    );
}
