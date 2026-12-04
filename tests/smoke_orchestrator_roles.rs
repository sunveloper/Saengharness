//! Live smoke S11.264 (docs/smoke-checks.md, docs/orchestrator.md#roles): the real
//! `saengharness harness run`
//! binary with `--agent <role>` against a local scripted OpenAI-compatible provider. Every
//! orchestrator role id (`common::policy::Role`, re-exported as `harness::roles::Role`) resolves (exit 0, the scripted answer reaches stdout); an unknown id
//! still exits 2 and names the roles among the known agents. S11.265 (ROADMAP M1): with every
//! host tool's env set, each role's request offers exactly its `roles::RoleSpec` row and its
//! system message carries the rule file's `## Identity`; a child role has no git-log block.
//! Run: `cargo test --test all smoke_orchestrator_roles:: -- --ignored --nocapture`.

use std::process::{Command, Stdio};
use std::time::Instant;

use serde_json::json;

use crate::smoke_harness_background::scripted_provider;

fn role_run(base: &str, dir: &str, agent: &str) -> std::process::Output {
    role_cmd(base, dir, agent).output().unwrap()
}

fn role_cmd(base: &str, dir: &str, agent: &str) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_saengharness"));
    cmd.args([
        "harness",
        "run",
        "--headless",
        "--json",
        "--session-id",
        "role",
        "--session-dir",
        dir,
        "--cwd",
        dir,
        "--agent",
        agent,
        "--model",
        "scripted-model",
        "--prompt",
        "say the code word",
    ])
    .envs(bot::harness::profile_env(base, Some("x"), None))
    .env_remove("SAENGHARNESS_AGENT_DEPTH")
    .env_remove("SAENGHARNESS_AGENT_PROFILES")
    .env_remove("SAENGHARNESS_UNLOCKED_TOOLS")
    .env_remove(harness::roles::DIR_ENV)
    .stdin(Stdio::null());
    cmd
}

#[test]
#[ignore = "live: real saengharness binary run once per orchestrator role; run with --ignored"]
fn every_orchestrator_role_id_runs_a_real_turn() {
    let started = Instant::now();
    for role in harness::roles::Role::ALL {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_string_lossy().into_owned();
        let word = format!("ROLE-{}-OK", role.id().to_uppercase());
        let (base, bodies) = scripted_provider(vec![json!({"content": word})]);
        let out = role_run(&base, &dir, role.id());
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert_eq!(
            out.status.code(),
            Some(0),
            "{}: {stdout}\n{}",
            role.id(),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(stdout.contains(&word), "{}: {stdout}", role.id());
        assert_eq!(bodies.lock().unwrap().len(), 1, "{}", role.id());
    }
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_string_lossy().into_owned();
    let (base, _) = scripted_provider(vec![]);
    let out = role_run(&base, &dir, "other");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "{stderr}");
    assert!(
        stderr.contains("Known agents")
            && stderr.contains("orchestrator")
            && stderr.contains("writer"),
        "{stderr}"
    );
    eprintln!(
        "smoke_orchestrator_roles: 5 roles + 1 unknown in {} ms",
        started.elapsed().as_millis()
    );
}

const BASE: [&str; 8] = [
    "read_files",
    "glob",
    "skill",
    "run_terminal_command",
    "task_output",
    "code_search",
    "web_search",
    "read_url",
];

fn sorted(extra: &[&str]) -> Vec<String> {
    let mut v: Vec<String> = BASE.iter().chain(extra).map(|s| s.to_string()).collect();
    v.sort();
    v
}

#[test]
#[ignore = "live: real saengharness binary per role with every host tool env set; run with --ignored"]
fn every_role_offers_exactly_its_tools_and_its_rule_file_identity() {
    use harness::roles::Role;
    let started = Instant::now();
    let table: [(Role, Vec<String>); 5] = [
        (
            Role::Orchestrator,
            sorted(&[
                "write_file",
                "str_replace",
                "write_todos",
                "ask_user",
                "agent",
                "send_message",
                "memory",
                "repo-memory__mem_search",
                "repo-memory__outline",
                "repo-memory__unfold",
                "schedule_wakeup",
                "notebook",
                // O.M7d integration tools.
                "merge_branch",
                "add_repo",
            ]),
        ),
        (
            Role::Scout,
            sorted(&[
                "craft__craft_find",
                "craft__craft_schema",
                "craft__craft_call",
            ]),
        ),
        (
            Role::Coder,
            sorted(&[
                "write_file",
                "str_replace",
                "write_todos",
                "rust__find",
                "rust__schema",
                "rust__call",
            ]),
        ),
        (
            Role::Reviewer,
            sorted(&[
                "write_todos",
                "computer_use",
                "computer__find",
                "computer__schema",
                "computer__call",
            ]),
        ),
        (
            Role::Writer,
            sorted(&["write_file", "str_replace", "write_todos"]),
        ),
    ];
    for (role, want) in table {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_string_lossy().into_owned();
        let db = tmp.path().join("bot.db").to_string_lossy().into_owned();
        let rules = tmp.path().join("sub_agent_rules.md");
        std::fs::write(
            &rules,
            "## Safety
- smoke payload
",
        )
        .unwrap();
        let (base, bodies) = scripted_provider(vec![json!({"content": "ok"})]);
        let mut cmd = role_cmd(&base, &dir, role.id());
        // Every host tool's env: the role filter, not a missing env, decides what is offered.
        cmd.env(bot::mcp_subagent::SESSION_DIR_ENV, &dir)
            .env(bot::memory_tool::DB_ENV, &db)
            .env(bot::mcp_memory::URL_ENV, "http://127.0.0.1:1")
            .env(bot::wakeup::DB_ENV, &db)
            .env(bot::craft::ARGV_ENV, r#"["craft-not-on-path-xyz"]"#)
            .env(
                bot::rust_anything::ARGV_ENV,
                r#"["rust-anything-not-on-path-xyz","mcp"]"#,
            )
            .env(
                bot::computer::ARGV_ENV,
                r#"["cua-driver-not-on-path-xyz","mcp"]"#,
            )
            .env("SAENGHARNESS_UNLOCKED_TOOLS", "browser");
        if !role.top_level() {
            cmd.env("SAENGHARNESS_AGENT_DEPTH", "1")
                .env(harness::prompt::RULES_FILE_ENV, &rules);
        }
        let out = cmd.output().unwrap();
        assert_eq!(
            out.status.code(),
            Some(0),
            "{}: {}",
            role.id(),
            String::from_utf8_lossy(&out.stderr)
        );
        let body = bodies.lock().unwrap()[0].clone();
        let mut names: Vec<String> = body["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t["function"]["name"].as_str().map(String::from))
            .collect();
        names.sort();
        assert_eq!(names, want, "{}", role.id());
        let system = body["messages"][0]["content"].as_str().unwrap_or_default();
        let identity = harness::roles::identity(&harness::roles::rules_text(role, None)).unwrap();
        assert!(system.starts_with(&identity), "{}: {system}", role.id());
        assert!(
            system.contains(&format!("```roles/{}.md", role.id())),
            "{}",
            role.id()
        );
        assert_eq!(
            system.contains("# Initial Git Changes"),
            role.top_level(),
            "{}",
            role.id()
        );
        assert_eq!(
            system.contains("# Working with the user"),
            role.top_level(),
            "{}",
            role.id()
        );
        if !role.top_level() {
            assert!(system.contains("- smoke payload"), "{}", role.id());
        }
    }
    eprintln!(
        "smoke_orchestrator_roles: 5 role tool lists + prompts in {} ms",
        started.elapsed().as_millis()
    );
}
