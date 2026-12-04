//! Live smoke S5.15 (docs/smoke-checks.md): the in-process sub-agent tool
//! (docs/harness.md#sub-agent-tool). A real DeepSeek turn through `saengharness harness run`, with
//! the env `bot::hooks::subagent_env` gives (what the bot's `harness_turn` sets), calls
//! `gemini-subagent__gemini_subagent`; the real agy CLI answers. Asserts: one ok tool call, the
//! agy reply reached the model, agy's conversation id saved in the session dir, exit 0.
//! Needs `[provider_zai]` in `.dev/config.toml` (`dev_keys::live_env` / `pin_live`) and a signed-in `agy` on PATH.
//! Run: `cargo test --test all smoke_subagent_tool:: -- --ignored --nocapture`.

use std::io::Write;
use std::process::{Command, Stdio};
use std::time::Instant;

use bot::hooks::{Subagent, subagent_env};

const WORD: &str = "ZEBRA-4417";

#[test]
#[ignore = "live: z.ai GLM API + real agy CLI"]
fn the_model_delegates_to_agy_in_process() {
    let tmp = tempfile::tempdir().unwrap();
    let session = tmp.path().join("session");
    std::fs::create_dir_all(&session).unwrap();
    let env = subagent_env(
        &session,
        &Subagent {
            agy_command: "agy",
            model: "",
            timeout_s: 180,
            lounge_url: "",
        },
    );
    let prompt = format!(
        "Call gemini-subagent__gemini_subagent once with prompt \"Reply with exactly the word \
         {WORD} and nothing else.\". Call no other tool. Then reply with the word the sub-agent \
         returned.\n"
    );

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
        .current_dir(tmp.path())
        .args(["--model", crate::dev_keys::LIVE_MODEL])
        .envs(crate::dev_keys::live_env())
        .envs(env)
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
    let called: Vec<&str> = stderr
        .lines()
        .filter(|l| l.contains("subagent tool: called"))
        .collect();
    println!(
        "--- {:.1}s {}\ncalled: {called:?}\nstdout: {stdout}",
        started.elapsed().as_secs_f64(),
        out.status
    );
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    assert_eq!(called.len(), 1, "{stderr}");
    assert!(called[0].contains("\"error\":false"), "{stderr}");
    // The prompt holds the word too: only the tool result proves agy answered.
    assert!(
        stdout
            .lines()
            .any(|l| l.contains("\"tool_result\"") && l.contains(WORD)),
        "no agy reply\n{stderr}"
    );
    let conversation = session.join(bot::mcp_subagent::CONVERSATION_FILE);
    assert!(
        std::fs::read_to_string(&conversation).is_ok_and(|c| !c.trim().is_empty()),
        "agy conversation id not saved"
    );
}
