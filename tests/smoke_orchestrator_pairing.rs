//! Live smoke S11.269 (docs/smoke-checks.md, docs/orchestrator.md#rule-guard-pairing, D9/D10,
//! TODO.md O.R3): rule<->guard
//! pairing through the real `saengharness harness run --headless --json` binary against a local
//! scripted provider. (a) A scout child calls `write_file` (a tool its row lacks): the refusal
//! names `[guard: tools]`, the rule its `## Boundaries` tags with the same id is in its system
//! message, and nothing is written. (b) A `SAENGHARNESS_ROLES_DIR` coder override with no guard tags
//! is refused: the system message carries the embedded rule file, not the override.
//! Run: `cargo test --test all smoke_orchestrator_pairing:: -- --ignored --nocapture`.

use std::process::{Command, Stdio};
use std::time::Instant;

use serde_json::{Value, json};

use crate::smoke_harness_background::{call, scripted_provider};

fn role_cmd(base: &str, dir: &str, agent: &str) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_saengharness"));
    cmd.args([
        "harness",
        "run",
        "--headless",
        "--json",
        "--session-id",
        "pairing",
        "--session-dir",
        dir,
        "--cwd",
        dir,
        "--agent",
        agent,
        "--model",
        "scripted-model",
        "--prompt",
        "do the task",
    ])
    .envs(bot::harness::profile_env(base, Some("x"), None))
    .env("SAENGHARNESS_AGENT_DEPTH", "1")
    .env_remove("SAENGHARNESS_AGENT_PROFILES")
    .env_remove("SAENGHARNESS_UNLOCKED_TOOLS")
    .env_remove(harness::roles::DIR_ENV)
    .stdin(Stdio::null());
    cmd
}

fn system_of(body: &Value) -> String {
    body["messages"][0]["content"]
        .as_str()
        .unwrap_or_default()
        .to_string()
}

#[test]
#[ignore = "live: real saengharness binary, a scout tool refusal and a broken override; run with --ignored"]
fn a_refusal_names_the_guard_its_rule_is_tagged_with_and_an_untagged_override_is_refused() {
    let started = Instant::now();
    // (a) The scout's row has no write_file: provisioning refuses the call, tagged `tools`.
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_string_lossy().into_owned();
    let write = call("c1", "write_file", json!({"path": "x.txt", "content": "x"}));
    let (base, bodies) = scripted_provider(vec![
        json!({"tool_calls": [write]}),
        json!({"content": "PAIRING-OK"}),
    ]);
    let out = role_cmd(&base, &dir, "scout").output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{stdout}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!tmp.path().join("x.txt").exists(), "a scout wrote a file");
    let bodies = bodies.lock().unwrap().clone();
    assert_eq!(bodies.len(), 2, "{bodies:?}");
    let tag = common::policy::guard_tag(common::policy::GUARD_TOOLS);
    let second = bodies[1].to_string();
    assert!(
        second.contains("not currently available") && second.contains(&tag),
        "{second}"
    );
    let system = system_of(&bodies[0]);
    let rule = harness::roles::boundaries(&harness::roles::rules_text(
        harness::roles::Role::Scout,
        None,
    ))
    .into_iter()
    .find(|r| r.contains(&tag))
    .expect("the scout file has a tools rule");
    assert!(
        system.contains(&rule),
        "the paired rule is not in the prompt"
    );
    // Every tag the real prompt carries is a registered guard covering the scout.
    let tags = common::policy::guard_tags(&system);
    assert!(!tags.is_empty(), "no guard tag in the prompt");
    for id in tags {
        let guard = common::policy::guard(id).unwrap_or_else(|| panic!("unknown guard {id}"));
        assert!(guard.roles.contains(&harness::roles::Role::Scout), "{id}");
    }
    let refused_ms = started.elapsed().as_millis();

    // (b) An override that drops every guard tag is refused: the embedded coder text is used.
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_string_lossy().into_owned();
    let roles = tempfile::tempdir().unwrap();
    std::fs::write(
        roles.path().join("coder.md"),
        "## Identity\n\nYou are an UNPAIRED-OVERRIDE coder.\n\n## Boundaries\n\n- Never push.\n",
    )
    .unwrap();
    let (base, bodies) = scripted_provider(vec![json!({"content": "ok"})]);
    let out = role_cmd(&base, &dir, "coder")
        .env(harness::roles::DIR_ENV, roles.path())
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    assert!(
        stderr.contains("roles: override breaks the rule-guard pairing"),
        "{stderr}"
    );
    let system = system_of(&bodies.lock().unwrap()[0]);
    assert!(
        !system.contains("UNPAIRED-OVERRIDE"),
        "the override was used"
    );
    let embedded = harness::roles::rules_text(harness::roles::Role::Coder, None);
    assert!(
        system.starts_with(&harness::roles::identity(&embedded).unwrap()),
        "{system}"
    );
    eprintln!(
        "smoke_orchestrator_pairing: tools refusal {refused_ms} ms, both runs {} ms",
        started.elapsed().as_millis()
    );
}
