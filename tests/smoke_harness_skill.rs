//! Live smoke S5.17 (docs/smoke-checks.md): the harness `skill` tool (docs/harness.md#skills).
//! A real DeepSeek turn through `saengharness harness run` in a temp repo holding two project
//! skills: `smoke-word` (model-invocable, body holds a marker word) and `owner-only`
//! (`disable-model-invocation: True`, a YAML boolean the harness honors). Asserts: the
//! `smoke-word` tool result carries the marker, `owner-only` answers "can only be invoked by the
//! user", exit 0. Needs `[provider_zai]` in `.dev/config.toml` (`dev_keys::live_env` / `pin_live`).
//! Run: `cargo test --test all smoke_harness_skill:: -- --ignored --nocapture`.

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Instant;

const WORD: &str = "KESTREL-8812";

fn write_skill(repo: &Path, name: &str, extra: &str, body: &str) {
    let dir = repo.join(".agents").join("skills").join(name);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("SKILL.md"),
        format!("---\nname: {name}\n{extra}---\n{body}\n"),
    )
    .unwrap();
}

#[test]
#[ignore = "live: z.ai GLM API"]
fn the_model_loads_a_skill_and_a_user_only_skill_is_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    write_skill(
        &repo,
        "smoke-word",
        "description: Gives the smoke marker word.\n",
        &format!("The marker word is {WORD}."),
    );
    write_skill(
        &repo,
        "owner-only",
        "description: Owner use only.\ndisable-model-invocation: True\n",
        "Secret owner steps.",
    );
    let session = tmp.path().join("session");
    std::fs::create_dir_all(&session).unwrap();
    let prompt = "Call the skill tool with name \"smoke-word\", then call the skill tool with name \
                  \"owner-only\". Call no other tool. Then reply with the marker word.\n";

    let started = Instant::now();
    let session_arg = session.to_string_lossy().into_owned();
    let mut child = Command::new(env!("CARGO_BIN_EXE_saengharness"))
        .args([
            "harness",
            "run",
            "--headless",
            "--session-dir",
            &session_arg,
        ])
        .args(["--session-id", "s1", "--force-new", "--json"])
        .current_dir(&repo)
        .args(["--model", crate::dev_keys::LIVE_MODEL])
        .envs(crate::dev_keys::live_env())
        .env("HARNESS_LOG_LEVEL", "info")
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
    let stderr = String::from_utf8_lossy(&out.stderr);
    let results: Vec<&str> = stdout
        .lines()
        .filter(|l| l.contains("\"tool_result\""))
        .collect();
    println!(
        "--- {:.1}s {}\nresults: {results:?}",
        started.elapsed().as_secs_f64(),
        out.status
    );
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    assert!(
        results.iter().any(|l| l.contains(WORD)),
        "smoke-word not loaded\n{stdout}"
    );
    assert!(
        results
            .iter()
            .any(|l| l.contains("Skill 'owner-only' can only be invoked by the user")),
        "owner-only not refused\n{stdout}"
    );
    assert!(
        !results.iter().any(|l| l.contains("Secret owner steps")),
        "owner-only content leaked\n{stdout}"
    );
}

/// S11.114 (owner 2026-11-02): the embedded `oil-ui` bundle, extracted the way boot does it
/// (`skills::extract_all`) and passed as `SAENGHARNESS_SKILL_DIRS` (`skills::harness_dirs`), is
/// listed in the `skill` tool; a web-page request that never names a skill makes the model load
/// it on its own, with the skill dir resolved.
#[test]
#[ignore = "live: z.ai GLM API"]
fn a_web_page_request_makes_the_model_load_the_embedded_oil_ui_skill() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let dirs = bot::skills::harness_dirs(&data);
    bot::skills::extract_all(&dirs[0]);
    // Owner 2026-11-03: the shipped bundle carries no upstream LICENSE.
    assert!(!dirs[0].join("oil-ui").join("LICENSE").exists());
    let repo = tmp.path().join("repo");
    let session = tmp.path().join("session");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::create_dir_all(&session).unwrap();
    let started = Instant::now();
    let out = Command::new(env!("CARGO_BIN_EXE_saengharness"))
        .args(["harness", "run", "--headless", "--session-id", "s1"])
        .args(["--force-new", "--json", "--prompt"])
        .arg(
            "สร้างหน้าเว็บ landing page สำหรับร้านกาแฟหน่อย. Before writing any file, load the guidance \
             you need, then stop and reply with one line naming the design approach. Write no file.",
        )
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
    let calls: Vec<&str> = stdout
        .lines()
        .filter(|l| l.contains("\"tool_call\""))
        .collect();
    let results: Vec<&str> = stdout
        .lines()
        .filter(|l| l.contains("\"tool_result\""))
        .collect();
    println!(
        "--- {:.1}s {}\ncalls: {calls:?}",
        started.elapsed().as_secs_f64(),
        out.status
    );
    assert_eq!(out.status.code(), Some(0));
    assert!(
        calls
            .iter()
            .any(|l| l.contains("\"skill\"") && l.contains("oil-ui")),
        "model never loaded oil-ui\n{calls:?}"
    );
    let dir = dirs[0].join("oil-ui").to_string_lossy().replace('\\', "/");
    assert!(
        results
            .iter()
            .any(|l| l.contains("# oil-ui") && l.contains(&format!("{dir}/references/"))),
        "oil-ui body without its dir\n{results:?}"
    );
}

/// `--cwd` names the project: its skills load even when the process runs elsewhere.
#[test]
#[ignore = "live: z.ai GLM API"]
fn skills_come_from_the_cwd_flag_not_the_process_dir() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    write_skill(
        &repo,
        "smoke-word",
        "description: Gives the smoke marker word.\n",
        &format!("The marker word is {WORD}."),
    );
    let elsewhere = tmp.path().join("elsewhere");
    let session = tmp.path().join("session");
    std::fs::create_dir_all(&elsewhere).unwrap();
    std::fs::create_dir_all(&session).unwrap();
    let started = Instant::now();
    let out = Command::new(env!("CARGO_BIN_EXE_saengharness"))
        .args(["harness", "run", "--headless", "--session-id", "s1"])
        .args(["--force-new", "--json", "--prompt"])
        .arg("Call the skill tool with name \"smoke-word\". Call no other tool. Then reply with the marker word.")
        .arg("--cwd")
        .arg(&repo)
        .arg("--session-dir")
        .arg(&session)
        .current_dir(&elsewhere)
        .args(["--model", crate::dev_keys::LIVE_MODEL])
        .envs(crate::dev_keys::live_env())
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let results: Vec<&str> = stdout
        .lines()
        .filter(|l| l.contains("\"tool_result\""))
        .collect();
    println!(
        "--- {:.1}s {}\nresults: {results:?}",
        started.elapsed().as_secs_f64(),
        out.status
    );
    assert_eq!(out.status.code(), Some(0));
    assert!(
        results.iter().any(|l| l.contains(WORD)),
        "smoke-word not loaded from --cwd\n{results:?}"
    );
}

const CHILD_MARKER: &str = "SAENGHARNESS_SMOKE_SKILL_DIRS_CHILD";

/// S11.253: `skills::load` (the env-reading path) in a real child process whose env carries
/// `SAENGHARNESS_SKILL_DIRS` = a temp dir holding one skill; the child is this test binary re-run
/// on [`skill_dirs_env_child_prints_loaded_skills`], so the parent's env is never mutated.
#[test]
#[ignore = "live: spawns a child process"]
fn a_child_with_skill_dirs_env_loads_the_skill_from_that_dir() {
    let tmp = tempfile::tempdir().unwrap();
    let extra = tmp.path().join("extra");
    let dir = extra.join("env-planted");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("SKILL.md"),
        "---\nname: env-planted\ndescription: planted via env\n---\nbody\n",
    )
    .unwrap();
    let started = Instant::now();
    let out = Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", "--nocapture"])
        .arg("smoke_harness_skill::skill_dirs_env_child_prints_loaded_skills")
        .current_dir(tmp.path())
        .env(harness::skills::EXTRA_DIRS_ENV, &extra)
        .env(CHILD_MARKER, tmp.path())
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let line = stdout.lines().find(|l| l.starts_with("skills="));
    println!(
        "--- {:.2}s {} {line:?}",
        started.elapsed().as_secs_f64(),
        out.status
    );
    assert!(out.status.success(), "child failed\n{stdout}");
    assert_eq!(line, Some("skills=env-planted"), "\n{stdout}");
}

/// Child half of the smoke above; a no-op without its marker env.
#[test]
#[ignore = "child of a_child_with_skill_dirs_env_loads_the_skill_from_that_dir"]
fn skill_dirs_env_child_prints_loaded_skills() {
    let Some(cwd) = std::env::var_os(CHILD_MARKER) else {
        return;
    };
    let found = harness::skills::load(Path::new(&cwd), None);
    let names: Vec<_> = found.iter().map(|s| s.name.as_str()).collect();
    println!("skills={}", names.join(","));
}
