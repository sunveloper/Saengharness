//! Live smokes of the installed product (docs/smoke-checks.md):
//! - S9.7: `http://127.0.0.1:8766/kanban` of the running bot answers 200 with the board
//!   page (the row's exact URL, no in-process server - the real one).
//! - S9.8: `~/.claude/CLAUDE.md` holds saengharness's `<!-- PAYLOAD` marker, so the rules sync
//!   wrote the payload into the live Claude config dir.
//! - S9.1: with python, node and bun scrubbed off PATH, S5.1's and S6.4's smoke tests pass
//!   and a real `claude -p` turn answers - the shipped bot needs none of the runtimes.
//!
//! Run: `cargo test -p saengharness --test all smoke_installed:: -- --ignored --nocapture`.

use std::path::Path;
use std::process::Command;

/// The 8766 web port (`lounge_port`; cc-api and agy-api `base_url` pin it) serves the board page.
#[test]
#[ignore = "live: the running test bot's web server"]
fn kanban_page_loads_on_8766() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (status, body) = rt.block_on(async {
        let response = reqwest::get("http://127.0.0.1:8766/kanban")
            .await
            .expect("GET http://127.0.0.1:8766/kanban: is the bot's web server up?");
        let status = response.status().as_u16();
        let body = response.text().await.expect("kanban body");
        (status, body)
    });
    assert_eq!(status, 200, "kanban status");
    assert!(body.contains("Kanban"), "kanban page lost its title");
}

/// The rules sync (`SAENGHARNESS_GLOBAL_RULES_SYNC`) leaves the payload marker in the live file.
#[test]
#[ignore = "live: the real ~/.claude/CLAUDE.md"]
fn claude_md_holds_the_payload_marker() {
    let home = std::env::var("USERPROFILE")
        .or_else(|_| std::env::var("HOME"))
        .expect("no home dir env");
    let file = Path::new(&home).join(".claude").join("CLAUDE.md");
    let text = std::fs::read_to_string(&file)
        .unwrap_or_else(|e| panic!("cannot read {}: {e}", file.display()));
    assert!(
        text.contains("<!-- PAYLOAD"),
        "{} holds no saengharness payload marker",
        file.display()
    );
    // The payload head matches the embedded `backend_rules.md`.
    let head: String = bot::session::rules::BACKEND_RULES
        .trim_start()
        .lines()
        .take(3)
        .collect::<Vec<_>>()
        .join("\n");
    let got: String = text
        .trim_start()
        .lines()
        .take(3)
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(got, head, "{} holds another payload", file.display());
}

/// With the three runtimes off PATH: the two runtime-dependent smokes still pass and a real
/// claude turn answers. Needs a Claude account under its limit (resets 3am Asia/Bangkok).
#[test]
#[ignore = "live: real cargo test + real claude turn, S5.1 + S6.4"]
fn without_runtimes_s5_1_s6_4_and_a_claude_turn_pass() {
    // The exe S5.1 drives (`CARGO_BIN_EXE_saengharness`) is the release one under `--release`.
    println!("exe under test: {}", env!("CARGO_BIN_EXE_saengharness"));
    let scrubbed = scrubbed_path();
    assert_runtimes_gone(&scrubbed);

    // S5.1 (a real harness turn that edits a repo file) + S6.4 (the verify gate's real
    // suites and timeout kill), run under the scrubbed PATH.
    let mut unset: Vec<String> = std::env::vars()
        .map(|(k, _)| k)
        .filter(|k| k.starts_with("SAENGHARNESS_") || k.starts_with("HARNESS_"))
        .collect();
    unset.push("CLAUDE_CONFIG_DIR".to_string());
    let mut cmd = Command::new(cargo());
    cmd.arg("test");
    // `cargo test --release` of this smoke runs S5.1/S6.4 on the release exe too (M9.11: the
    // release build is what ships).
    if !cfg!(debug_assertions) {
        cmd.arg("--release");
    }
    cmd.args([
        "-p",
        "saengharness",
        "--test",
        "all",
        "--",
        "--ignored",
        "--exact",
        "smoke_harness_backend::default_harness_backend_edits_a_repo_file_and_posts_the_reply",
        "smoke_verify_gate::verify_gate_runs_real_suites_and_kills_a_timed_out_tree",
    ])
    .env("PATH", &scrubbed);
    for key in &unset {
        cmd.env_remove(key);
    }
    let status = cmd
        .status()
        .expect("spawn cargo test under the scrubbed PATH");
    assert!(status.success(), "S5.1/S6.4 failed under the scrubbed PATH");

    // A real claude turn without the runtimes on PATH.
    let out = Command::new("claude")
        .args(["-p", "--model", "haiku", "Reply OK"])
        .env("PATH", &scrubbed)
        .output()
        .expect("spawn claude");
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        out.status.success() && text.contains("OK"),
        "claude turn without the runtimes failed: {text}"
    );
}

/// PATH minus the directories the three runtimes actually live in. Name-based filtering is
/// not enough: node also sits in dirs that never say "node" (e.g. `...\AppData\Roaming\npm`).
fn scrubbed_path() -> String {
    let sep = if cfg!(windows) { ';' } else { ':' };
    let where_exe = if cfg!(windows) { "where" } else { "which" };
    let mut runtime_dirs: Vec<String> = Vec::new();
    let norm = |dir: &str| dir.trim_end_matches(['\\', '/']).to_lowercase();
    for runtime in ["python", "node", "bun"] {
        if let Ok(out) = Command::new(where_exe).arg(runtime).output() {
            let text = String::from_utf8_lossy(&out.stdout);
            for line in text.lines() {
                if let Some(dir) = Path::new(line.trim()).parent() {
                    runtime_dirs.push(norm(&dir.to_string_lossy()));
                }
            }
        }
    }
    std::env::var("PATH")
        .expect("PATH set")
        .split(sep)
        .filter(|dir| !runtime_dirs.contains(&norm(dir)))
        .collect::<Vec<_>>()
        .join(&sep.to_string())
}

/// Proves the scrub worked: PATH-based lookup must find none of the three. Spawn-based
/// probing would over-test: CreateProcessW also consults the App Paths registry, and this
/// machine carries a stale `HKLM\...\App Paths\python.exe` -> `C:\Python31\Python.exe`
/// (found live 2026-10-28), which is machine config, not a runtime on PATH.
fn assert_runtimes_gone(path: &str) {
    let where_exe = if cfg!(windows) { "where" } else { "which" };
    for runtime in ["python", "node", "bun"] {
        let out = Command::new(where_exe)
            .arg(runtime)
            .env("PATH", path)
            .output()
            .expect("spawn where under the scrubbed PATH");
        assert!(
            !out.status.success(),
            "{runtime} is still on the scrubbed PATH: {}",
            String::from_utf8_lossy(&out.stdout)
        );
    }
}

fn cargo() -> std::path::PathBuf {
    match std::env::var_os("CARGO") {
        Some(cargo) => cargo.into(),
        None => "cargo".into(),
    }
}
