//! Live smoke S5.18 (docs/smoke-checks.md): the curated memory review nudge on harness turns
//! (docs/harness.md#memory-tool). A real DeepSeek turn through `saengharness harness run`, with the
//! env `MemoryUi::harness_env` gives (nudge interval 1, approval off), gets the `[Memory review]`
//! block appended; the model's `memory` replace is then staged as a review proposal, not applied.
//! Asserts: one `review nudge added` line, one `memory tool: called` with `staged:true`, the old
//! entry still live, the new text pending, the saved session prompt carries the tag, exit 0.
//! Needs `[provider_zai]` in `.dev/config.toml` (`dev_keys::live_env` / `pin_live`).
//! Run: `cargo test --test all smoke_memory_nudge:: -- --ignored --nocapture`.

use std::io::Write;
use std::process::{Command, Stdio};
use std::time::Instant;

use bot::memory_tool::harness_call;
use bot::memory_ui::{MemoryUi, Reply};
use memory::curated::{CuratedSettings, ToolTurn};
use serde_json::json;

const REPO: Option<&str> = Some("git:example.com/owner/smoke");

#[test]
#[ignore = "live: z.ai GLM API"]
fn a_nudged_harness_turn_stages_the_models_replace_for_review() {
    let tmp = tempfile::tempdir().unwrap();
    let settings = CuratedSettings {
        nudge_interval: 1,
        ..CuratedSettings::default()
    };
    let ui = MemoryUi::open(&tmp.path().join("saengharness.db"), settings).unwrap();
    let env: std::collections::HashMap<String, String> = ui.harness_env(REPO).into_iter().collect();
    let seeded = harness_call(
        json!({"target": "user", "action": "add", "content": "Owner edits code in vim."}),
        &mut ToolTurn::new(false),
        &|k| env.get(k).cloned(),
    );
    assert_eq!(seeded["success"], json!(true), "{seeded}");
    let session = tmp.path().join("session");
    std::fs::create_dir_all(&session).unwrap();
    let prompt = "I switched editors. Call the memory tool once with target \"user\", action \
                  \"replace\", old_text \"vim\" and content \"Owner edits code in emacs.\". \
                  Call no other tool. Then reply with one short line.\n";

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
        .envs(ui.harness_env(REPO))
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
    let run_s = started.elapsed().as_secs_f64();
    let stderr = String::from_utf8_lossy(&out.stderr);
    let lines = |needle: &str| stderr.lines().filter(|l| l.contains(needle)).count();
    let called: Vec<&str> = stderr
        .lines()
        .filter(|l| l.contains("memory tool: called"))
        .collect();
    println!("--- harness {run_s:.1}s {}\ncalled: {called:?}", out.status);
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    assert_eq!(lines("memory tool: review nudge added"), 1, "{stderr}");
    assert_eq!(called.len(), 1, "{stderr}");
    assert!(called[0].contains("\"staged\":true"), "{stderr}");

    let live = ui.session_block(REPO);
    assert!(live.contains("vim") && !live.contains("emacs"), "{live}");
    let Reply::Card(card) = ui.command(REPO, "pending") else {
        panic!("!memory pending did not answer the card");
    };
    assert!(format!("{card:?}").contains("emacs"), "{card:?}");
    let saved = std::fs::read_to_string(harness::session::file_path(&session, "s1")).unwrap();
    assert!(
        saved.contains("[Memory review]"),
        "nudge not in the saved prompt"
    );
    println!("--- ok {:.1}s", started.elapsed().as_secs_f64());
}
