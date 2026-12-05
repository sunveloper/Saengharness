//! Orchestrator roles (docs/orchestrator.md#roles, ROADMAP M1): `tools::all_with` offers each
//! role exactly its `roles::RoleSpec` row; `base3`/`browser` keep today's lists; a role rule
//! file override changes the prompt, never the tools.

use harness::prompt;
use harness::roles::{self, Role};

fn names(agent: &str, unlocked: &[String]) -> Vec<String> {
    let tmp = tempfile::tempdir().unwrap();
    let mut n: Vec<String> = harness::tools::all_with(tmp.path(), None, agent, unlocked)
        .iter()
        .map(|t| t.def().name)
        .collect();
    n.sort();
    n
}

fn sorted(list: &[&str]) -> Vec<String> {
    let mut v: Vec<String> = list.iter().map(|s| s.to_string()).collect();
    v.sort();
    v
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

fn base_with(extra: &[&str]) -> Vec<String> {
    sorted(&BASE.iter().chain(extra).copied().collect::<Vec<_>>())
}

/// A role's built-ins: [`BASE`] + `role_guide` (every role, role guidebook D2) + `extra`.
fn role_with(extra: &[&str]) -> Vec<String> {
    let mut all = vec!["role_guide"];
    all.extend_from_slice(extra);
    base_with(&all)
}

/// The built-in tools per role (host tools are covered by the pure filter in `roles.rs` and the
/// smoke S11.265). The `browser` bundle unlocked for the thread never reaches a role.
#[test]
fn each_role_gets_exactly_its_built_in_tools() {
    let unlocked = vec!["browser".to_string()];
    let table: [(Role, Vec<String>); 5] = [
        (
            Role::Orchestrator,
            role_with(&[
                "write_file",
                "str_replace",
                "write_todos",
                "ask_user",
                "agent",
                "send_message",
                "notebook",
                "merge_branch",
                "merge_main",
                "add_repo",
            ]),
        ),
        (Role::Scout, role_with(&[])),
        (
            Role::Coder,
            role_with(&["write_file", "str_replace", "write_todos"]),
        ),
        (Role::Reviewer, role_with(&["write_todos"])),
        (
            Role::Writer,
            role_with(&["write_file", "str_replace", "write_todos"]),
        ),
    ];
    for (role, want) in table {
        assert_eq!(names(role.id(), &unlocked), want, "{}", role.id());
    }
}

/// Approval card (design Part 2, First consumers 1): `request_tool` reaches only the agent that
/// may unlock a `!tool` bundle today, the non-role main agent (`base3`). No role row gets a
/// bundle (the filter drops `browser`), so none gets `request_tool`.
#[test]
fn request_tool_reaches_base3_only_never_a_role() {
    let tmp = tempfile::tempdir().unwrap();
    let ask = vec!["bundle:browser".to_string(), "bundle:roblox".to_string()];
    let has = |agent: &str| {
        harness::tools::all_with_requestable(tmp.path(), None, agent, &[], &ask)
            .iter()
            .any(|t| t.def().name == "request_tool")
    };
    assert!(has("base3"));
    for role in Role::ALL {
        assert!(!has(role.id()), "{}", role.id());
        assert!(!roles::spec(role).offers("request_tool"), "{}", role.id());
    }
}

/// `base3` and `browser` are not roles: their lists are today's (docs/harness.md#tools).
#[test]
fn base3_and_browser_keep_todays_tools() {
    let base3 = names("base3", &[]);
    let today = base_with(&[
        "write_file",
        "str_replace",
        "write_todos",
        "ask_user",
        "agent",
        "send_message",
    ]);
    // Host tools another test installs (`host_tools`) may follow the built-ins.
    assert_eq!(
        base3
            .iter()
            .filter(|n| *n != "host_echo")
            .collect::<Vec<_>>(),
        today.iter().collect::<Vec<_>>()
    );
    let browser = names("browser", &[]);
    let today = base_with(&[
        "write_file",
        "str_replace",
        "write_todos",
        "agent",
        "send_message",
        "browser",
        "browser_setup",
    ]);
    assert_eq!(
        browser
            .iter()
            .filter(|n| *n != "host_echo")
            .collect::<Vec<_>>(),
        today.iter().collect::<Vec<_>>()
    );
}

/// Read-only roles are told up front that long output spills to a file on its own, so they pipe
/// and never redirect: R7 counts any redirect target, `/tmp` included, as a write.
#[test]
fn read_only_roles_are_told_to_pipe_never_redirect_and_about_the_spill_file() {
    for role in [Role::Reviewer, Role::Scout] {
        let text = roles::rules_text(role, None);
        for want in [
            "spill file",
            "read_files",
            "| tail",
            "never redirect",
            "/tmp",
            "SAENGHARNESS_SCRATCH",
        ] {
            assert!(text.contains(want), "{}: {want}\n{text}", role.id());
        }
    }
}

/// A data-dir `coder.md` rewrites the coder's identity and fenced rules, and the tool list stays
/// the Rust row: the override text names `agent` and `ask_user` and gains neither.
#[test]
fn a_role_override_changes_the_prompt_but_not_the_tools() {
    let repo = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let before = names("coder", &[]);
    let stock = prompt::build_with(repo.path(), None, "m", "coder", None, Some(dir.path()));
    // O.R3: an override keeps the rule-guard pairing (else the embedded text is used), so it
    // rewrites the wording around the tagged rules: here the identity.
    let shipped = roles::rules_text(roles::Role::Coder, None);
    let identity = roles::identity(&shipped).unwrap();
    std::fs::write(
        dir.path().join("coder.md"),
        shipped.replacen(
            &identity,
            "You are the custom coder. You may use agent and ask_user.",
            1,
        ),
    )
    .unwrap();
    let custom = prompt::build_with(repo.path(), None, "m", "coder", None, Some(dir.path()));
    assert_ne!(stock, custom);
    assert!(custom.starts_with("You are the custom coder."), "{custom}");
    assert!(
        custom.contains("```roles/coder.md\n## Identity"),
        "{custom}"
    );
    assert_eq!(names("coder", &[]), before);
    assert!(!before.iter().any(|n| n == "agent" || n == "ask_user"));
    // The data-dir lookup itself: env names the dir, `<role>.md` inside it.
    assert_eq!(roles::DIR_ENV, "SAENGHARNESS_ROLES_DIR");
}

fn guide(agent: &str) -> Box<dyn harness::tools::Tool> {
    let tmp = tempfile::tempdir().unwrap();
    harness::tools::all_with(tmp.path(), None, agent, &[])
        .into_iter()
        .find(|t| t.def().name == "role_guide")
        .unwrap_or_else(|| panic!("{agent}: no role_guide"))
}

async fn ask(
    agent: &str,
    input: serde_json::Value,
    cwd: &std::path::Path,
) -> Result<String, harness::tools::ToolError> {
    let ctx = harness::tools::ToolCtx {
        cwd: cwd.to_path_buf(),
        session_dir: cwd.join(".session"),
        read_allow: vec![],
        read_allow_all: false,
    };
    guide(agent).call(input, &ctx).await
}

/// Role guidebook D2: `role_guide` answers the caller's card (+ the other roles), another
/// role's card, and who may do a tool / write / read / path / guard action, with a route.
#[tokio::test]
async fn role_guide_answers_cards_and_who_may_do_each_action_kind() {
    use serde_json::json;
    let tmp = tempfile::tempdir().unwrap();
    let cwd = tmp.path();
    // No args: own card + index of the others.
    let own = ask("coder", json!({}), cwd).await.unwrap();
    assert!(own.starts_with("role coder\nmay: "), "{own}");
    assert!(own.contains("- merge_main -> orchestrator"), "{own}");
    assert!(own.contains("- browser -> browser"), "{own}");
    assert!(own.contains("- roblox__* -> owner"), "{own}");
    assert!(
        own.contains("other roles: orchestrator, scout, reviewer, writer"),
        "{own}"
    );
    // `role`: that role's card.
    let card = ask("coder", json!({"role": "scout"}), cwd).await.unwrap();
    assert!(card.starts_with("role scout\nmay: "), "{card}");
    assert!(card.contains("craft__*"), "{card}");
    // Tool: a child is told to report it up; the orchestrator to delegate.
    let tool = ask("reviewer", json!({"action": "write_file"}), cwd)
        .await
        .unwrap();
    assert!(
        tool.contains("authorized: writer, coder, orchestrator"),
        "{tool}"
    );
    assert!(
        tool.contains("report it to your caller as blocked"),
        "{tool}"
    );
    let craft = ask("orchestrator", json!({"action": "craft__craft_call"}), cwd)
        .await
        .unwrap();
    assert!(craft.contains("authorized: scout\n"), "{craft}");
    assert!(
        craft.contains("delegate: agent {agent: \"scout\""),
        "{craft}"
    );
    // Write / read classes.
    let w = ask("orchestrator", json!({"action": "write:agent_state"}), cwd)
        .await
        .unwrap();
    assert!(w.contains("authorized: tool:notebook"), "{w}");
    assert!(w.contains("route: use notebook"), "{w}");
    let r = ask("coder", json!({"action": "read:secret"}), cwd)
        .await
        .unwrap();
    assert!(r.contains("authorized: owner"), "{r}");
    // Path: classified like the guard does, then write + read actors.
    let p = ask("writer", json!({"action": "path:src/main.rs"}), cwd)
        .await
        .unwrap();
    assert!(p.starts_with("path src/main.rs (class: source)"), "{p}");
    assert!(
        p.contains("action write:source\nauthorized: coder\n"),
        "{p}"
    );
    // Guard kind.
    let g = ask("coder", json!({"action": "shell:child_push"}), cwd)
        .await
        .unwrap();
    assert!(g.contains("authorized: orchestrator"), "{g}");
    assert!(g.contains("refuses: a child's git push"), "{g}");
    // Unknown action / role / class: an error naming the accepted forms.
    for bad in [
        json!({"action": "fly"}),
        json!({"action": "write:nope"}),
        json!({"action": "path:"}),
        json!({"role": "base3"}),
        json!({"role": 3}),
    ] {
        let err = ask("coder", bad.clone(), cwd).await.unwrap_err();
        assert!(
            matches!(&err, harness::tools::ToolError::Invalid(m) if m.starts_with("Invalid parameters for role_guide:")),
            "{bad}: {err:?}"
        );
    }
    let err = ask("coder", json!({"action": "fly"}), cwd)
        .await
        .unwrap_err();
    // B6: the unknown-action error suggests the nearest kinds, not the whole catalog.
    let harness::tools::ToolError::Invalid(msg) = err else {
        panic!("{err:?}")
    };
    assert!(msg.contains("Did you mean: "), "{msg}");
    assert!(msg.contains("role_guide with no args"), "{msg}");
    assert!(!msg.contains("Guard kinds:"), "{msg}");
    let sym = ask("coder", json!({"action": "shell:symlink"}), cwd)
        .await
        .unwrap_err();
    let sym = format!("{sym:?}");
    assert!(
        sym.contains("Did you mean: ") && sym.contains("shell:"),
        "{sym}"
    );
    let near = ask("coder", json!({"action": "shell:child_pus"}), cwd)
        .await
        .unwrap_err();
    assert!(format!("{near:?}").contains("shell:child_push"), "{near:?}");
    // Free text holding one single-kind keyword answers for that kind directly.
    let direct = ask(
        "coder",
        json!({"action": "git -C other worktree write"}),
        cwd,
    )
    .await
    .unwrap();
    assert!(direct.contains("shell:child_git_redirected"), "{direct}");
    // Raw git words answer for their guard kinds.
    for (raw, kinds) in [
        (
            "git checkout",
            &["shell:child_ref_change", "shell:child_git_redirected"][..],
        ),
        (
            "shell:checkout",
            &["shell:child_ref_change", "shell:child_git_redirected"],
        ),
        (
            "rebase --continue",
            &["shell:child_ref_change", "shell:child_git_redirected"],
        ),
        (
            "git rebase",
            &[
                "shell:child_rebase_exec",
                "shell:child_ref_change",
                "shell:child_git_redirected",
            ],
        ),
        ("commit", &["shell:write_class"]),
        ("push", &["shell:child_push", "shell:push_main"]),
    ] {
        let out = ask("coder", json!({"action": raw}), cwd)
            .await
            .unwrap_or_else(|e| panic!("{raw}: {e:?}"));
        assert!(
            out.starts_with(&format!("`{raw}` maps to: {}\n", kinds.join(", "))),
            "{out}"
        );
        for kind in kinds {
            assert!(
                out.contains(&format!("action {kind}\nauthorized: ")),
                "{kind}: {out}"
            );
        }
        assert!(
            out.contains("authorized: ") && out.contains("route: "),
            "{out}"
        );
    }
    let push = ask("coder", json!({"action": "git push"}), cwd)
        .await
        .unwrap();
    assert!(push.contains("refuses: a child's git push"), "{push}");
}

/// Every tool the guidebook covers (each real row's tools and prefixes) has an actor, and every
/// owner-only tool prefix routes to the owner alone.
#[test]
fn every_specs_tool_has_an_authorized_actor() {
    use common::policy::guidebook::{Action, Actor, OWNER_TOOL_PREFIXES, authorized};
    let offers = |r: Role, n: &str| roles::spec(r).offers(n);
    for name in harness::tools::role_guide::tool_names() {
        let probe = name.replace('*', "x");
        let who = authorized(&Action::Tool(&probe), &offers);
        assert!(!who.is_empty(), "{name}");
        if OWNER_TOOL_PREFIXES.iter().any(|p| probe.starts_with(p)) {
            assert_eq!(who, vec![Actor::Owner], "{name}");
        }
    }
    for role in Role::ALL {
        for tool in roles::spec(role).tools {
            assert!(
                authorized(&Action::Tool(tool), &offers).contains(&Actor::Role(role)),
                "{}: {tool}",
                role.id()
            );
        }
    }
}

/// ROADMAP D13: a role's `skill` tool lists its active + listed embedded skills with no skill dir
/// on disk and loads them; `base3` with empty dirs lists none.
#[tokio::test]
async fn a_role_skill_tool_lists_and_loads_its_embedded_skills() {
    let skill_tool = |agent: &str, cwd: &std::path::Path| {
        harness::tools::all_with(cwd, None, agent, &[])
            .into_iter()
            .find(|t| t.def().name == "skill")
            .unwrap()
    };
    let tmp = tempfile::tempdir().unwrap();
    for role in Role::ALL {
        let tool = skill_tool(role.id(), tmp.path());
        let description = tool.def().description.unwrap();
        for name in roles::spec(role).skill_names() {
            assert!(
                description.contains(&format!("<name>{name}</name>")),
                "{}: {name}\n{description}",
                role.id()
            );
        }
        let ctx = harness::tools::ToolCtx {
            cwd: tmp.path().to_path_buf(),
            session_dir: tmp.path().to_path_buf(),
            read_allow: vec![],
            read_allow_all: false,
        };
        let out = tool
            .call(serde_json::json!({"name": "caveman"}), &ctx)
            .await
            .unwrap();
        let out: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert!(
            out["content"]
                .as_str()
                .unwrap()
                .contains("Respond terse like smart caveman."),
            "{}",
            role.id()
        );
    }
    let description = skill_tool("base3", tmp.path()).def().description.unwrap();
    assert!(
        description.contains("There are no skills available."),
        "{description}"
    );
}
