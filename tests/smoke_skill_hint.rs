//! Live smokes S11.290 (claude) / S11.291 (anvil) (docs/smoke-checks.md,
//! docs/skill-hint.md#smoke): the skill hint end to end on both backends without Discord. The
//! turn prompt is built the way `jobs.rs` does it: `skill_hint::for_turn(TurnKind::Owner,
//! owner_text, Library::list(), backend)` over the real embedded library, then
//! `<hint>\n\n<owner text>` goes to a real backend turn.
//! Claude: real `claude -p --model haiku --add-dir <data>/claude-skills` (like S11.115); Anvil:
//! real `saengharness harness run` with `SAENGHARNESS_SKILL_DIRS` = `skills::harness_dirs(data)` (like
//! S11.114). Asserts: the `use skill` ask loads exactly `expo-router`; the `find skill` ask, run
//! [`FIND_RUNS`] times, loads a skill named in the fuzzy hint's list every time (hit count printed).
//! Run: `cargo test --test all smoke_skill_hint:: -- --ignored --nocapture`.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Instant;

use bot::dispatch::TurnKind;
use serde_json::Value;

// lang-ok: the owner's Thai trigger, test input only
const USE_ASK: &str = "ใช้สกิล expo-router\nadd a tabs layout. Write no file; reply with one line.";
// lang-ok: the owner's Thai trigger, test input only
const FIND_ASK: &str = "หาสกิล react performance\nWrite no file; reply with one line.";
const FIND_RUNS: usize = 3;

/// The hinted prompt over a temp data dir with the embedded bundles extracted (the boot path),
/// plus the skill names the hint lists (`- name: ...` lines; empty for an exact hint).
fn hinted(data: &Path, owner: &str, backend: &str) -> (String, Vec<String>) {
    bot::skills::extract_all(&bot::skills::harness_dirs(data)[0]);
    let library = bot::skills::Library::new(Some(data.join("skills")))
        .with_embedded_dir(data.join("skills-embedded"));
    let hint = bot::skill_hint::for_turn(TurnKind::Owner, owner, &library.list(), backend)
        .expect("no skill hint");
    println!("--- hint ({backend}):\n{}", hint.text);
    let listed = hint
        .text
        .lines()
        .filter_map(|l| l.strip_prefix("- ")?.split_once(':'))
        .map(|(name, _)| name.to_owned())
        .collect();
    (format!("{}\n\n{owner}", hint.text), listed)
}

/// Skill names a claude stream-json run loaded: `tool_use` blocks named `Skill`, `input.skill`.
fn claude_skills(stdout: &str) -> Vec<String> {
    stdout
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter_map(|v| v["message"]["content"].as_array().cloned())
        .flatten()
        .filter(|b| b["type"] == "tool_use" && b["name"] == "Skill")
        .filter_map(|b| b["input"]["skill"].as_str().map(str::to_owned))
        .collect()
}

/// Skill names a `harness run --json` loaded: `tool_call` events, `toolName` `skill`, `input.name`.
fn anvil_skills(stdout: &str) -> Vec<String> {
    stdout
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|v| v["type"] == "tool_call" && v["toolName"] == "skill")
        .filter_map(|v| v["input"]["name"].as_str().map(str::to_owned))
        .collect()
}

fn claude_run(data: &Path, cwd: &Path, owner: &str) -> (Vec<String>, Vec<String>) {
    let (prompt, listed) = hinted(data, owner, bot::model_resolve::CLAUDE);
    bot::skills::sync_claude_dir(data).unwrap();
    let started = Instant::now();
    let mut child = Command::new("claude")
        .arg("--add-dir")
        .arg(bot::skills::claude_dir(data))
        .args(["-p", "--model", "haiku"])
        .args(["--output-format", "stream-json", "--verbose"])
        .env_remove("CLAUDE_CONFIG_DIR")
        .current_dir(cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(prompt.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let loaded = claude_skills(&stdout);
    let answer: Vec<String> = stdout
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|v| v["type"] == "result")
        .filter_map(|v| v["result"].as_str().map(|s| s.chars().take(300).collect()))
        .collect();
    println!(
        "--- claude {:.1}s {}\nskills loaded: {loaded:?}\nanswer: {answer:?}",
        started.elapsed().as_secs_f64(),
        out.status
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    (loaded, listed)
}

fn anvil_run(data: &Path, tmp: &Path, owner: &str, id: &str) -> (Vec<String>, Vec<String>) {
    let (prompt, listed) = hinted(data, owner, bot::backends::ANVIL);
    let dirs: Vec<PathBuf> = bot::skills::harness_dirs(data);
    let repo = tmp.join(format!("repo-{id}"));
    let session = tmp.join(format!("session-{id}"));
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::create_dir_all(&session).unwrap();
    let started = Instant::now();
    let out = Command::new(env!("CARGO_BIN_EXE_saengharness"))
        .args(["harness", "run", "--headless", "--session-id", id])
        .args(["--force-new", "--json", "--prompt"])
        .arg(&prompt)
        .arg("--cwd")
        .arg(&repo)
        .arg("--session-dir")
        .arg(&session)
        .env(
            bot::harness::SKILL_DIRS_ENV,
            std::env::join_paths(&dirs).unwrap(),
        )
        .args(["--model", crate::dev_keys::LIVE_MODEL])
        .envs(crate::dev_keys::live_env())
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let loaded = anvil_skills(&stdout);
    let answer: Vec<String> = stdout
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter_map(|v| {
            v["output"]["text"]
                .as_str()
                .map(|s| s.chars().take(300).collect())
        })
        .collect();
    println!(
        "--- anvil {:.1}s {}\nskills loaded: {loaded:?}\nanswer: {answer:?}",
        started.elapsed().as_secs_f64(),
        out.status
    );
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    (loaded, listed)
}

/// Runs the find ask [`FIND_RUNS`] times; a hit = some loaded skill is one the hint listed.
fn assert_find_hits(backend: &str, mut run: impl FnMut(usize) -> (Vec<String>, Vec<String>)) {
    let mut picks = Vec::new();
    for i in 0..FIND_RUNS {
        let (loaded, listed) = run(i);
        assert!(!listed.is_empty(), "find ask gave no fuzzy list");
        let hit = loaded.iter().any(|n| listed.contains(n));
        picks.push((loaded, hit));
    }
    let hits = picks.iter().filter(|(_, hit)| *hit).count();
    println!("RESULT {backend} find hits={hits}/{FIND_RUNS} picks={picks:?}");
    assert_eq!(hits, FIND_RUNS, "{backend} find ask loaded no listed skill");
}

#[test]
#[ignore = "live: real claude CLI turns; run with --ignored"]
fn claude_loads_the_hinted_skill() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let cwd = tmp.path().join("cwd");
    std::fs::create_dir_all(&cwd).unwrap();
    let (used, _) = claude_run(&data, &cwd, USE_ASK);
    println!("RESULT claude use={used:?}");
    assert!(
        used.iter().any(|n| n == "expo-router"),
        "claude never loaded expo-router\n{used:?}"
    );
    assert_find_hits("claude", |_| claude_run(&data, &cwd, FIND_ASK));
}

#[test]
#[ignore = "live: z.ai GLM API"]
fn anvil_loads_the_hinted_skill() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let (used, _) = anvil_run(&data, tmp.path(), USE_ASK, "use");
    println!("RESULT anvil use={used:?}");
    assert!(
        used.iter().any(|n| n == "expo-router"),
        "model never loaded expo-router\n{used:?}"
    );
    assert_find_hits("anvil", |i| {
        anvil_run(&data, tmp.path(), FIND_ASK, &format!("find{i}"))
    });
}
