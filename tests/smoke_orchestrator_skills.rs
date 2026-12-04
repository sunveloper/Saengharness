//! Live smoke S11.267 (docs/smoke-checks.md, docs/orchestrator.md#role-skills, D13/D15/D19,
//! TODO.md O.R1/O.R4): each
//! role's real `saengharness harness run` system message holds its active skills (`# Active skills`,
//! the role's own `role-<id>` method skill first with its own line, caveman at intensity ultra,
//! coder ponytail, reviewer scrutinize), its `# Role rules` block holds no method section, and
//! its `skill` tool lists every active + listed embedded skill with no skill dir on disk.
//! Run: `cargo test --test all smoke_orchestrator_skills:: -- --ignored --nocapture`.

use std::process::{Command, Stdio};
use std::time::Instant;

use serde_json::json;

use crate::smoke_harness_background::scripted_provider;

fn role_cmd(base: &str, dir: &str, agent: &str) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_saengharness"));
    cmd.args([
        "harness",
        "run",
        "--headless",
        "--json",
        "--session-id",
        "skills",
        "--session-dir",
        dir,
        "--cwd",
        dir,
        "--agent",
        agent,
        "--model",
        "scripted-model",
        "--prompt",
        "say ok",
    ])
    .envs(bot::harness::profile_env(base, Some("x"), None))
    .env_remove("SAENGHARNESS_AGENT_DEPTH")
    .env_remove("SAENGHARNESS_AGENT_PROFILES")
    .env_remove("SAENGHARNESS_UNLOCKED_TOOLS")
    .env_remove(harness::skills::EXTRA_DIRS_ENV)
    .env_remove(harness::roles::DIR_ENV)
    .stdin(Stdio::null());
    cmd
}

#[test]
#[ignore = "live: real saengharness binary run once per orchestrator role; run with --ignored"]
fn every_role_prompt_inlines_its_active_skills_and_lists_the_rest() {
    let started = Instant::now();
    for role in harness::roles::Role::ALL {
        let spec = harness::roles::spec(role);
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_string_lossy().into_owned();
        let (base, bodies) = scripted_provider(vec![json!({"content": "ok"})]);
        let mut cmd = role_cmd(&base, &dir, role.id());
        if !role.top_level() {
            cmd.env("SAENGHARNESS_AGENT_DEPTH", "1");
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
        let system = body["messages"][0]["content"].as_str().unwrap_or_default();
        assert!(system.contains("\n# Active skills\n"), "{}", role.id());
        assert!(
            system.contains("Skill `caveman` is active at intensity `ultra`.")
                && system.contains("```skills/caveman/SKILL.md\n"),
            "{}",
            role.id()
        );
        for (name, _) in spec.active {
            assert!(
                system.contains(&format!("```skills/{name}/SKILL.md\n")),
                "{}: {name}",
                role.id()
            );
        }
        // O.R4: rules and method apart; the role's own method skill first under its own line.
        let skills_at = system.find("\n# Active skills\n").unwrap();
        let rules = &system[system.find("# Role rules").unwrap()..skills_at];
        for heading in ["## Workflow", "## Evidence", "## Report"] {
            assert!(!rules.contains(heading), "{}: {heading}", role.id());
        }
        let own = harness::roles::role_skill(role);
        let first = skills_at + system[skills_at..].find("```skills/").unwrap();
        assert!(
            system[first..].starts_with(&format!("```skills/{own}/SKILL.md\n## Workflow")),
            "{}",
            role.id()
        );
        assert!(
            system.contains(&format!(
                "Skill `{own}` is this role's method: follow it step by step"
            )),
            "{}",
            role.id()
        );
        let skill = body["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["function"]["name"] == "skill")
            .expect("skill tool offered");
        let description = skill["function"]["description"].as_str().unwrap();
        for name in spec.skill_names() {
            assert!(
                description.contains(&format!("<name>{name}</name>")),
                "{}: {name}",
                role.id()
            );
        }
        // The block runs from its heading to the next top-level section.
        let at = system.find("\n\n# Active skills\n").unwrap();
        let end = [
            "\n# Working with the user",
            "\n# Saengharness Meta-information",
        ]
        .iter()
        .filter_map(|h| system[at..].find(h))
        .min()
        .unwrap();
        eprintln!(
            "smoke_orchestrator_skills: {} system {} bytes, active-skills block {} bytes, skills {:?}",
            role.id(),
            system.len(),
            end,
            spec.skill_names()
        );
    }
    eprintln!(
        "smoke_orchestrator_skills: 5 roles in {} ms",
        started.elapsed().as_millis()
    );
}
