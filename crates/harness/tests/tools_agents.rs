//! `agent` / `send_message` (no `to` = list) (docs/harness.md#sub-agents): argument checks, the
//! child command line, the agent folder rules. A real child run is the live smoke S11.8.

use std::path::Path;

use harness::agent::AgentDef;
use harness::tools::agents::{
    self, AgentArgs, AgentTool, SendMessage, child_args, free_name, list, parse_agent,
    parse_profiles, remap_meta, resolve_meta,
};
use harness::tools::sub_agent_models::{self as sam, Ceiling, Pick};
use harness::tools::{Tool, ToolCtx, ToolError};
use serde_json::{Value, json};

fn ctx(root: &Path) -> ToolCtx {
    ToolCtx {
        cwd: root.join("repo"),
        session_dir: root.join("s"),
        read_allow: vec![root.join("s")],
        read_allow_all: false,
    }
}

fn meta(dir: &Path, name: &str, profile: &str) {
    let d = agents::agents_dir(dir).join(name);
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(
        d.join("agent.json"),
        json!({"description": format!("{name} job"), "profile": profile, "model": "m1", "agent": "base3"}).to_string(),
    )
    .unwrap();
}

#[test]
fn agent_args_need_description_and_prompt_and_a_safe_name() {
    assert_eq!(
        parse_agent(&json!({"description": "d", "prompt": "p", "name": "w1", "profile": "cc", "run_in_background": true})).unwrap(),
        AgentArgs {
            description: "d".into(),
            prompt: "p".into(),
            brief: None,
            name: Some("w1".into()),
            profile: Some("cc".into()),
            agent: None,
            background: true,
            cwd: None,
            read_only: false,
        }
    );
    let Err(ToolError::Invalid(msg)) = parse_agent(&json!({"prompt": " ", "name": "../x"})) else {
        panic!("bad args accepted");
    };
    assert!(msg.contains("- description:"), "{msg}");
    assert!(msg.contains("- prompt:"), "{msg}");
    assert!(msg.contains("- name: use only letters"), "{msg}");
    let Err(ToolError::Invalid(msg)) =
        parse_agent(&json!({"description": "d", "prompt": "p", "run_in_background": "yes"}))
    else {
        panic!("string bool accepted");
    };
    assert!(msg.contains("run_in_background"), "{msg}");
}

/// Triage #29 #1: an `agent` call carrying neither the task text nor `brief` names the keys it did
/// receive, so the next call is not a guess.
#[test]
fn a_missing_task_error_names_the_received_keys() {
    let Err(ToolError::Invalid(msg)) = parse_agent(&json!({"description": "d", "agent": "base3"}))
    else {
        panic!("a call with no task accepted");
    };
    assert!(msg.contains("or send `brief`"), "{msg}");
    assert!(msg.contains("received keys: [agent, description]"), "{msg}");
    assert!(!msg.contains(" ;"), "no space before the semicolon: {msg}");
    let Err(ToolError::Invalid(msg)) = parse_agent(&json!({})) else {
        panic!("an empty call accepted");
    };
    assert!(msg.contains("received keys: none"), "{msg}");
}

#[test]
fn missing_task_is_no_prompt_message_or_brief() {
    assert!(agents::missing_task(
        &json!({"agent": "coder", "cwd": "new", "description": "d"})
    ));
    assert!(agents::missing_task(&json!({"brief": null})));
    assert!(!agents::missing_task(&json!({"brief": {}})));
    assert!(!agents::missing_task(&json!({"prompt": "p"})));
    assert!(!agents::missing_task(&json!({"to": "a", "message": "m"})));
}

/// The brief examples must pass the real brief validation (and stay valid when it changes).
#[test]
fn example_agent_and_send_message_briefs_pass_brief_validation() {
    let ex = agents::OrchestratorAgentTool.example().unwrap();
    assert_eq!(ex["work_item"], "W1");
    let brief = parse_agent(&ex).unwrap().brief.unwrap();
    harness::brief::parse(&brief, "coder").expect("agent example brief is valid");
    let ex = agents::send_message_example(true);
    let brief: Value = ex
        .as_object()
        .unwrap()
        .iter()
        .filter(|(k, _)| *k != "to")
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect::<serde_json::Map<_, _>>()
        .into();
    harness::brief::parse(&brief, "coder").expect("send_message example brief is valid");
    assert!(agents::send_message_example(false).get("message").is_some());
    let plain = AgentTool.example().unwrap();
    assert!(
        plain.get("prompt").is_some() && plain.get("brief").is_none(),
        "{plain}"
    );
}

#[test]
fn top_level_specialty_is_an_alias_of_brief_specialty() {
    let a = parse_agent(
        &json!({"description": "d", "brief": {"work_item": "W"}, "specialty": "backend"}),
    )
    .unwrap();
    assert_eq!(a.brief.unwrap()["specialty"], "backend");
    let a = parse_agent(
        &json!({"description": "d", "brief": {"specialty": "backend"}, "specialty": "backend"}),
    )
    .unwrap();
    assert_eq!(a.brief.unwrap()["specialty"], "backend");
    let Err(ToolError::Invalid(msg)) = parse_agent(
        &json!({"description": "d", "brief": {"specialty": "data"}, "specialty": "backend"}),
    ) else {
        panic!("conflict accepted");
    };
    assert!(
        msg.contains("data") && msg.contains("backend") && msg.contains("specialty"),
        "{msg}"
    );
}

/// The dispatch-level key check (run.rs) must let the alias through, for both tools that read it.
#[test]
fn top_level_specialty_passes_the_dispatch_key_check() {
    let brief = json!({"work_item": "W"});
    let tools: Vec<(Box<dyn Tool>, Value)> = vec![
        (
            Box::new(AgentTool),
            json!({"description": "d", "brief": brief, "specialty": "backend"}),
        ),
        (
            Box::new(SendMessage),
            json!({"to": "a", "brief": brief, "specialty": "backend"}),
        ),
    ];
    for (tool, input) in tools {
        let def = tool.def();
        let err =
            harness::tools::unrecognized_keys(&def.name, &def.parameters, tool.aliases(), &input);
        assert!(err.is_none(), "{}: {err:?}", def.name);
    }
}

#[test]
fn profiles_env_parses_and_bad_json_means_none() {
    let p = parse_profiles(Some(
        r#"{"cc": {"model": "claude-x", "env": {"SAENGHARNESS_LLM_BASE_URL": "http://h/v1"}}}"#,
    ));
    assert_eq!(p["cc"].model, "claude-x");
    assert_eq!(p["cc"].env["SAENGHARNESS_LLM_BASE_URL"], "http://h/v1");
    assert!(parse_profiles(Some("{nope")).is_empty());
    assert!(parse_profiles(Some("  ")).is_empty());
    assert!(parse_profiles(None).is_empty());
}

#[test]
fn free_name_takes_the_lowest_unused_number() {
    let tmp = tempfile::tempdir().unwrap();
    assert_eq!(free_name(tmp.path()), "agent-1");
    meta(tmp.path(), "agent-1", "");
    meta(tmp.path(), "agent-3", "");
    assert_eq!(free_name(tmp.path()), "agent-2");
}

#[test]
fn child_runs_headless_in_its_own_folder_with_the_parents_read_rules() {
    let tmp = tempfile::tempdir().unwrap();
    let c = ToolCtx {
        read_allow_all: true,
        ..ctx(tmp.path())
    };
    let m = agents::Meta {
        description: "d".into(),
        profile: String::new(),
        model: "deepseek-v4-pro".into(),
        agent: "base3".into(),
        cwd: None,
        read_only: false,
        parent_tree: None,
        effort: None,
        ordinal: None,
    };
    let args = child_args(&c, "w1", &m);
    let dir = tmp.path().join("s").join("agents").join("w1");
    let expect: Vec<String> = vec![
        "harness".into(),
        "run".into(),
        "--headless".into(),
        "--session-id".into(),
        "main".into(),
        "--session-dir".into(),
        dir.to_string_lossy().into_owned(),
        "--cwd".into(),
        tmp.path().join("repo").to_string_lossy().into_owned(),
        "--agent".into(),
        "base3".into(),
        "--events-file".into(),
        dir.join("events.jsonl").to_string_lossy().into_owned(),
        "--model".into(),
        "deepseek-v4-pro".into(),
        "--read-allow".into(),
        tmp.path().join("s").to_string_lossy().into_owned(),
        "--read-allow-all".into(),
    ];
    assert_eq!(args, expect);
    let no_model = agents::Meta {
        model: String::new(),
        ..m
    };
    assert!(!child_args(&c, "w1", &no_model).contains(&"--model".to_string()));
}

#[test]
fn list_agents_shows_each_folder_with_meta_in_name_order() {
    let tmp = tempfile::tempdir().unwrap();
    let c = ctx(tmp.path());
    assert_eq!(list(&c.session_dir), Vec::<Value>::new());
    meta(&c.session_dir, "zeta", "cc");
    meta(&c.session_dir, "alpha", "");
    std::fs::create_dir_all(agents::agents_dir(&c.session_dir).join("stray")).unwrap();
    let rows = list(&c.session_dir);
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert_eq!(rows[0]["name"], "alpha");
    assert_eq!(rows[0]["profile"], "(session default)");
    assert_eq!(rows[0]["status"], "idle");
    assert_eq!(rows[1]["name"], "zeta");
    assert_eq!(rows[1]["profile"], "cc");
    assert!(rows[1].get("lastAnswerAt").is_none());
}

#[tokio::test]
async fn agent_refuses_an_existing_name_and_an_unknown_profile() {
    let tmp = tempfile::tempdir().unwrap();
    let c = ctx(tmp.path());
    meta(&c.session_dir, "w1", "");
    let out = AgentTool
        .call(json!({"description": "d", "prompt": "p", "name": "w1"}), &c)
        .await
        .unwrap();
    assert!(out.contains("already exists"), "{out}");
    let out = AgentTool
        .call(
            json!({"description": "d", "prompt": "p", "name": "w2", "profile": "nope"}),
            &c,
        )
        .await
        .unwrap();
    assert!(out.contains("Unknown profile \\\"nope\\\""), "{out}");
    assert!(
        !agents::agents_dir(&c.session_dir).join("w2").exists(),
        "a refused agent left a folder"
    );
}

#[tokio::test]
async fn send_message_needs_an_existing_agent() {
    let tmp = tempfile::tempdir().unwrap();
    let c = ctx(tmp.path());
    let out = SendMessage
        .call(json!({"to": "ghost", "message": "hi"}), &c)
        .await
        .unwrap();
    assert!(out.contains("No agent \\\"ghost\\\""), "{out}");
    assert!(matches!(
        SendMessage
            .call(json!({"to": "a/b", "message": "hi"}), &c)
            .await,
        Err(ToolError::Invalid(_))
    ));
}

// ── spawn resolution: per-call profile, mapping, baseline, bypass ──────────

fn parent() -> AgentDef {
    AgentDef {
        id: "base3".into(),
        model: "parent-m".into(),
    }
}

fn orchestrator() -> AgentDef {
    AgentDef {
        id: "orchestrator".into(),
        model: "parent-m".into(),
    }
}

fn offered() -> std::collections::BTreeMap<String, agents::Profile> {
    parse_profiles(Some(
        r#"{"cc": {"model": "claude-x", "env": {"SAENGHARNESS_LLM_EFFORT": "high"}, "provider": "cc", "tier": 3, "efforts": ["low", "high"]},
            "cc_s": {"model": "sonnet", "env": {}, "provider": "cc", "tier": 2, "efforts": ["low", "high"]},
            "ds": {"model": "ds-m", "env": {}}}"#,
    ))
}

/// Parent `cc` at `high`: 4 options, no bypass.
fn ceiling() -> Ceiling {
    Ceiling::new("cc", Some("high"), offered())
}

fn mapping(role: &str, profile: &str, effort: Option<&str>) -> sam::Store {
    let tmp = tempfile::tempdir().unwrap();
    let mut roles = std::collections::BTreeMap::new();
    roles.insert(
        role.to_string(),
        Pick {
            profile: profile.into(),
            effort: effort.map(String::from),
        },
    );
    sam::merge(tmp.path(), &roles, &[]).unwrap()
}

#[test]
fn a_base3_profile_arg_runs_that_profile_at_its_env_effort_else_the_parent() {
    let none = sam::Store::default();
    let args = parse_agent(&json!({"description": "d", "prompt": "p", "profile": "cc"})).unwrap();
    let (m, note) = resolve_meta(&args, &parent(), &ceiling(), &none).unwrap();
    assert_eq!(
        (m.profile.as_str(), m.model.as_str(), m.effort.as_deref()),
        ("cc", "claude-x", Some("high"))
    );
    assert_eq!(note, None);
    let args = parse_agent(&json!({"description": "d", "prompt": "p", "profile": "ds"})).unwrap();
    let (m, _) = resolve_meta(&args, &parent(), &ceiling(), &none).unwrap();
    assert_eq!((m.profile.as_str(), m.effort), ("ds", None));

    // A base3 parent ignores a stored mapping.
    let args = parse_agent(&json!({"description": "d", "prompt": "p", "agent": "coder"})).unwrap();
    let (m, _) = resolve_meta(
        &args,
        &parent(),
        &ceiling(),
        &mapping("coder", "cc_s", Some("low")),
    )
    .unwrap();
    assert_eq!(
        (m.profile.as_str(), m.model.as_str(), m.effort),
        ("", "parent-m", None)
    );

    let args = parse_agent(&json!({"description": "d", "prompt": "p", "profile": "gone"})).unwrap();
    let err = resolve_meta(&args, &parent(), &ceiling(), &none).unwrap_err();
    assert!(err.contains("Unknown profile \"gone\""), "{err}");
}

#[test]
fn an_orchestrator_child_takes_its_roles_mapping_else_the_baseline() {
    let args = parse_agent(&json!({"description": "d", "prompt": "p", "agent": "coder"})).unwrap();
    let (m, note) = resolve_meta(
        &args,
        &orchestrator(),
        &ceiling(),
        &mapping("coder", "cc_s", Some("low")),
    )
    .unwrap();
    assert_eq!(
        (
            m.profile.as_str(),
            m.model.as_str(),
            m.effort.as_deref(),
            m.agent.as_str()
        ),
        ("cc_s", "sonnet", Some("low"), "coder")
    );
    assert_eq!(note, None);
    // No entry for the role: baseline.
    let (m, _) = resolve_meta(
        &args,
        &orchestrator(),
        &ceiling(),
        &mapping("scout", "cc_s", Some("low")),
    )
    .unwrap();
    assert_eq!(
        (m.profile.as_str(), m.model.as_str(), m.effort),
        ("", "parent-m", None)
    );
    // Bypass beats the mapping (D7): a single option.
    let single = Ceiling::new("ds", Some("high"), offered());
    assert!(single.bypass());
    let (m, _) = resolve_meta(
        &args,
        &orchestrator(),
        &single,
        &mapping("coder", "cc_s", Some("low")),
    )
    .unwrap();
    assert_eq!(m.profile, "");
    // A mapped profile no longer offered: baseline plus a note.
    let (m, note) = resolve_meta(
        &args,
        &orchestrator(),
        &ceiling(),
        &mapping("coder", "gone", None),
    )
    .unwrap();
    assert_eq!(m.profile, "");
    let note = note.unwrap();
    assert!(
        note.contains("`gone`") && note.contains("baseline"),
        "{note}"
    );
}

/// D8 + logging rule: an orchestrator's `profile` arg is not dropped silently; the result line
/// (the note `agent` puts before the child's answer) says the mapping decides.
#[test]
fn an_orchestrator_profile_arg_is_ignored_with_a_result_line() {
    let args =
        parse_agent(&json!({"description": "d", "prompt": "p", "agent": "coder", "profile": "ds"}))
            .unwrap();
    let (m, note) = resolve_meta(
        &args,
        &orchestrator(),
        &ceiling(),
        &mapping("coder", "cc_s", Some("low")),
    )
    .unwrap();
    assert_eq!(m.profile, "cc_s", "the mapping wins");
    assert_eq!(
        note.as_deref(),
        Some(
            "Note: the `profile` argument (`ds`) is ignored for your children: the sub-agent mapping (set_sub_agent_models) decides, else your own model."
        )
    );
    // With a gone mapped profile both lines come back.
    let (_, note) = resolve_meta(
        &args,
        &orchestrator(),
        &ceiling(),
        &mapping("coder", "gone", None),
    )
    .unwrap();
    let note = note.unwrap();
    assert_eq!(note.lines().count(), 2, "{note}");
    assert!(
        note.contains("(`ds`) is ignored") && note.contains("`gone`"),
        "{note}"
    );
    // No profile arg: no ignore line.
    let plain = parse_agent(&json!({"description": "d", "prompt": "p", "agent": "coder"})).unwrap();
    let (_, note) = resolve_meta(
        &plain,
        &orchestrator(),
        &ceiling(),
        &mapping("coder", "cc_s", Some("low")),
    )
    .unwrap();
    assert_eq!(note, None);
}

/// Owner 2026-11-29 gate A: `send_message` re-applies the current mapping to a stored child.
#[test]
fn send_message_reapplies_the_current_mapping_to_a_stored_child() {
    let stored = agents::Meta {
        description: "job".into(),
        profile: "cc".into(),
        model: "claude-x".into(),
        agent: "coder".into(),
        cwd: Some("/w".into()),
        read_only: true,
        parent_tree: Some("/p".into()),
        effort: Some("high".into()),
        ordinal: Some(3),
    };
    // (1) the mapping differs: new profile/model/effort, the rest kept, a note.
    let (m, note) = remap_meta(
        "c1",
        &stored,
        &orchestrator(),
        &ceiling(),
        &mapping("coder", "cc_s", Some("low")),
    );
    assert_eq!(
        (m.profile.as_str(), m.model.as_str(), m.effort.as_deref()),
        ("cc_s", "sonnet", Some("low"))
    );
    assert_eq!(
        (m.description.as_str(), m.agent.as_str(), m.cwd.as_deref()),
        ("job", "coder", Some("/w"))
    );
    assert!(m.read_only && m.parent_tree.as_deref() == Some("/p"));
    assert_eq!(m.ordinal, Some(3), "the rewrite keeps the spawn ordinal");
    assert_eq!(
        note.as_deref(),
        Some("Note: c1 now runs cc_s/low (was cc/high) per the sub-agent mapping.")
    );
    // (2) the same: untouched, no note.
    let (m, note) = remap_meta(
        "c1",
        &stored,
        &orchestrator(),
        &ceiling(),
        &mapping("coder", "cc", Some("high")),
    );
    assert_eq!((m, note), (stored.clone(), None));
    // (3) a non-orchestrator parent: untouched.
    let (m, note) = remap_meta(
        "c1",
        &stored,
        &parent(),
        &ceiling(),
        &mapping("coder", "cc_s", Some("low")),
    );
    assert_eq!((m, note), (stored.clone(), None));
    // (4) the mapped profile is gone: baseline (blank profile, parent model) plus a note.
    let (m, note) = remap_meta(
        "c1",
        &stored,
        &orchestrator(),
        &ceiling(),
        &mapping("coder", "gone", None),
    );
    assert_eq!(
        (m.profile.as_str(), m.model.as_str(), m.effort),
        ("", "parent-m", None)
    );
    assert_eq!(
        note.as_deref(),
        Some("Note: c1 now runs baseline/none (was cc/high) per the sub-agent mapping.")
    );
}

#[test]
fn the_effort_env_is_set_from_meta_or_stripped_for_another_profile() {
    let m = |profile: &str, effort: Option<&str>| agents::Meta {
        description: "d".into(),
        profile: profile.into(),
        model: "m".into(),
        agent: "coder".into(),
        cwd: None,
        read_only: false,
        parent_tree: None,
        effort: effort.map(String::from),
        ordinal: None,
    };
    assert_eq!(
        agents::effort_env(&m("cc_s", Some("low")), "cc"),
        Some(Some("low".into()))
    );
    assert_eq!(agents::effort_env(&m("ds", None), "cc"), Some(None));
    assert_eq!(agents::effort_env(&m("cc", None), "cc"), None);
    assert_eq!(agents::effort_env(&m("", None), "cc"), None);
    // agent.json carries the effort; none = no key.
    let text = serde_json::to_string(&m("cc_s", Some("low"))).unwrap();
    assert!(text.contains(r#""effort":"low""#), "{text}");
    assert!(
        !serde_json::to_string(&m("", None))
            .unwrap()
            .contains("effort")
    );
}

#[test]
fn an_old_profiles_env_without_the_new_fields_parses() {
    let p = parse_profiles(Some(r#"{"cc": {"model": "claude-x", "env": {}}}"#));
    assert_eq!(
        (
            p["cc"].provider.as_str(),
            p["cc"].display.as_str(),
            p["cc"].tier,
            p["cc"].efforts.len()
        ),
        ("", "", None, 0)
    );
}

#[test]
fn the_orchestrator_agent_accepts_the_nested_brief_alias() {
    let tool = agents::OrchestratorAgentTool;
    assert!(tool.aliases().contains(&"brief"), "{:?}", tool.aliases());
    let def = tool.def();
    let input = json!({"agent": "coder", "description": "d", "brief": {"work_item": "W"}});
    let err = harness::tools::unrecognized_keys(&def.name, &def.parameters, tool.aliases(), &input);
    assert!(err.is_none(), "{err:?}");
}

#[test]
fn the_orchestrator_agent_schema_has_no_profile_and_base3_keeps_it() {
    let orch = agents::OrchestratorAgentTool.def();
    assert_eq!(orch.name, "agent");
    assert!(orch.parameters["properties"].get("profile").is_none());
    assert!(orch.parameters["properties"].get("agent").is_some());
    assert!(
        AgentTool.def().parameters["properties"]
            .get("profile")
            .is_some()
    );
    let tmp = tempfile::tempdir().unwrap();
    let has_profile = |agent: &str| {
        harness::tools::all_with(tmp.path(), None, agent, &[])
            .iter()
            .map(|t| t.def())
            .find(|d| d.name == "agent")
            .map(|d| d.parameters["properties"].get("profile").is_some())
    };
    assert_eq!(has_profile("orchestrator"), Some(false));
    assert_eq!(has_profile("base3"), Some(true));
}

#[test]
fn the_turn_offers_the_agent_tools() {
    let tmp = tempfile::tempdir().unwrap();
    let names: Vec<String> = harness::tools::all(tmp.path(), None)
        .iter()
        .map(|t| t.def().name)
        .collect();
    for tool in ["agent", "send_message"] {
        assert!(names.iter().any(|n| n == tool), "{tool} missing: {names:?}");
    }
    assert!(!names.iter().any(|n| n == "list_agents"), "{names:?}");
}

#[tokio::test]
async fn send_message_without_to_lists_the_agents() {
    let tmp = tempfile::tempdir().unwrap();
    let c = ctx(tmp.path());
    meta(&c.session_dir, "w1", "");
    let out: Value = serde_json::from_str(&SendMessage.call(json!({}), &c).await.unwrap()).unwrap();
    assert_eq!(out["agents"][0]["name"], "w1");
}

/// 2026-11-15 session TH13: Gemini sent `{"to": ""}` to list the agents and got
/// `to: Invalid input: expected string, received string`. A blank `to` with no message lists;
/// a blank field otherwise says it is empty.
#[tokio::test]
async fn a_blank_to_without_a_message_lists_and_a_blank_field_says_empty() {
    let tmp = tempfile::tempdir().unwrap();
    let c = ctx(tmp.path());
    meta(&c.session_dir, "w1", "");
    let out: Value =
        serde_json::from_str(&SendMessage.call(json!({"to": ""}), &c).await.unwrap()).unwrap();
    assert_eq!(out["agents"][0]["name"], "w1");
    let Err(ToolError::Invalid(msg)) = SendMessage
        .call(json!({"to": " ", "message": "hi"}), &c)
        .await
    else {
        panic!("blank to accepted");
    };
    assert!(
        msg.contains("- to: Invalid input: expected a non-empty string, received an empty string"),
        "{msg}"
    );
}

// ── B6: the child's agent pick ─────────────────────────────────────────────

#[test]
fn the_agent_arg_picks_the_child_agent_and_unknown_ones_are_refused() {
    use harness::agent::BROWSER_AGENT;
    let args =
        parse_agent(&json!({"description": "d", "prompt": "p", "agent": BROWSER_AGENT})).unwrap();
    assert_eq!(args.agent.as_deref(), Some("browser"));
    let Err(ToolError::Invalid(msg)) =
        parse_agent(&json!({"description": "d", "prompt": "p", "agent": "nope"}))
    else {
        panic!("unknown agent accepted");
    };
    assert!(
        msg.contains("agent \\\"nope\\\" not found") || msg.contains("not found"),
        "{msg}"
    );
}

#[test]
fn resolve_meta_names_the_picked_agent_else_the_parent() {
    let offered = offered();
    let args =
        parse_agent(&json!({"description": "d", "prompt": "p", "agent": "browser"})).unwrap();
    let none = sam::Store::default();
    let c = Ceiling::new("", None, offered);
    let (m, _) = resolve_meta(&args, &parent(), &c, &none).unwrap();
    assert_eq!(m.agent, "browser");
    let args = parse_agent(&json!({"description": "d", "prompt": "p"})).unwrap();
    let (m, _) = resolve_meta(&args, &parent(), &c, &none).unwrap();
    assert_eq!(m.agent, "base3");
}

#[test]
fn the_browser_tool_exists_only_for_agent_browser() {
    let tmp = tempfile::tempdir().unwrap();
    let names: Vec<String> = harness::tools::all_for(tmp.path(), None, "base3")
        .iter()
        .map(|t| t.def().name)
        .collect();
    assert!(
        !names.iter().any(|n| n == "browser" || n == "browser_setup"),
        "{names:?}"
    );
    let names: Vec<String> = harness::tools::all_for(tmp.path(), None, "browser")
        .iter()
        .map(|t| t.def().name)
        .collect();
    assert!(names.iter().any(|n| n == "browser"), "{names:?}");
    assert!(names.iter().any(|n| n == "browser_setup"), "{names:?}");
}

/// Owner 2026-11-15: agent `browser` has no `ask_user`. A child's ask never reaches the owner
/// (the bot reads ask events from the top-level run only), so its question is always its final
/// answer. The main agent keeps `ask_user`, with or without the unlocked `browser` bundle.
#[test]
fn the_browser_agent_has_no_ask_user_and_the_main_agent_keeps_it() {
    let tmp = tempfile::tempdir().unwrap();
    let names = |agent: &str, unlocked: &[&str]| -> Vec<String> {
        let unlocked: Vec<String> = unlocked.iter().map(|s| s.to_string()).collect();
        harness::tools::all_with(tmp.path(), None, agent, &unlocked)
            .iter()
            .map(|t| t.def().name)
            .collect()
    };
    let browser = names("browser", &[]);
    assert!(!browser.iter().any(|n| n == "ask_user"), "{browser:?}");
    assert!(browser.iter().any(|n| n == "browser"), "{browser:?}");
    for main in [names("base3", &[]), names("base3", &["browser"])] {
        assert!(main.iter().any(|n| n == "ask_user"), "{main:?}");
    }
}

/// Owner 2026-11-06 (`!tool on`): the `browser` bundle unlocked for the thread gives the main
/// agent `browser` + `browser_setup`; an unknown bundle name adds nothing.
#[test]
fn an_unlocked_browser_bundle_gives_the_main_agent_the_browser_tools() {
    let tmp = tempfile::tempdir().unwrap();
    let names = |unlocked: &[&str]| -> Vec<String> {
        let unlocked: Vec<String> = unlocked.iter().map(|s| s.to_string()).collect();
        harness::tools::all_with(tmp.path(), None, "base3", &unlocked)
            .iter()
            .map(|t| t.def().name)
            .collect()
    };
    let on = names(&["browser"]);
    assert!(on.iter().any(|n| n == "browser"), "{on:?}");
    assert!(on.iter().any(|n| n == "browser_setup"), "{on:?}");
    assert_eq!(on.iter().filter(|n| *n == "browser").count(), 1);
    for off in [names(&[]), names(&["nope"])] {
        assert!(!off.iter().any(|n| n.starts_with("browser")), "{off:?}");
    }
    let csv = harness::tools::parse_unlocked(" Browser , nope,,");
    assert_eq!(csv, vec!["browser".to_string()]);
}

#[test]
fn the_emitter_copies_every_event_as_a_json_line_to_the_events_file() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("events.jsonl");
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let mut emitter = harness::events::Emitter::new(&mut out, &mut err, false)
        .with_events_file(std::fs::File::create(&path).unwrap());
    emitter.emit(&harness::events::Event::Text { text: "hi".into() });
    emitter.emit(&harness::events::Event::Finish {
        agent_id: "base3".into(),
        total_cost: 0.0,
    });
    drop(emitter);
    let text = std::fs::read_to_string(&path).unwrap();
    let types: Vec<String> = text
        .lines()
        .map(|l| {
            serde_json::from_str::<Value>(l).unwrap()["type"]
                .as_str()
                .unwrap()
                .to_string()
        })
        .collect();
    assert_eq!(types, ["text", "finish"]);
    // Human mode stays human on stdout.
    assert_eq!(
        String::from_utf8(out).unwrap(),
        "hi
"
    );
}

/// Child half of the test below: runs only with `DEF_PROBE` set (own profile env).
#[test]
#[ignore]
fn def_probe_child() {
    if std::env::var_os("DEF_PROBE").is_none() {
        return;
    }
    println!("{}", AgentTool.def().parameters);
}

#[test]
fn the_agent_tool_lists_the_offered_profiles() {
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "tools_agents::def_probe_child",
            "--ignored",
            "--nocapture",
        ])
        .env("DEF_PROBE", "1")
        .env(
            agents::PROFILES_ENV,
            r#"{"cc": {"model": "claude-x", "env": {}}}"#,
        )
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("default: this session's model. Offered: cc (claude-x)"),
        "{stdout}"
    );
}

#[tokio::test]
async fn an_agent_spawns_its_child_and_send_message_runs_it_again() {
    use harness::tools::background::global;
    // The child is this test exe: libtest rejects `--headless` and exits at once.
    let tmp = tempfile::tempdir().unwrap();
    let ctx = ctx(tmp.path());
    std::fs::create_dir_all(&ctx.cwd).unwrap();
    let out = AgentTool
        .call(
            json!({"description": "d", "prompt": "p", "run_in_background": true}),
            &ctx,
        )
        .await
        .unwrap();
    let started: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(started["agent"], "agent-1", "{out}");
    assert_eq!(started["status"], "running", "{out}");
    let rows = list(&ctx.session_dir);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["name"], "agent-1");
    let id = started["taskId"].as_str().unwrap();
    global()
        .output(id, std::time::Duration::from_secs(30))
        .await
        .unwrap();
    let events = agents::agents_dir(&ctx.session_dir)
        .join("agent-1")
        .join(agents::EVENTS_FILE);
    let text = std::fs::read_to_string(&events).unwrap();
    let last: Value = serde_json::from_str(text.lines().last().unwrap()).unwrap();
    assert_eq!(last["type"], "agent_exit", "{text}");
    // Foreground rerun: waits for the child and returns its report.
    let report = SendMessage
        .call(json!({"to": "agent-1", "message": "again"}), &ctx)
        .await
        .unwrap();
    assert!(!report.is_empty());
    let bad = SendMessage
        .call(json!({"to": "../x", "message": "m"}), &ctx)
        .await;
    assert!(bad.is_err());
}

/// Owner 2026-11-17: the turn-end hold lists running agent tasks only, never a shell task, and
/// drops an agent once it is stopped.
#[tokio::test]
async fn running_agents_lists_live_agent_tasks_only() {
    let tmp = tempfile::tempdir().unwrap();
    let registry = harness::tools::background::Registry::default();
    let shell = registry
        .start("sleep 30", tmp.path().to_path_buf(), None)
        .unwrap();
    let (program, args) = if cfg!(windows) {
        ("cmd", ["/c", "ping -n 30 127.0.0.1 >nul"])
    } else {
        ("sh", ["-c", "sleep 30"])
    };
    let child = tokio::process::Command::new(program)
        .args(args)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let id = registry.adopt(
        "agent g76-hp",
        child,
        Some(harness::tools::background::AgentTask {
            name: "g76-hp".into(),
            session_file: tmp.path().join("main.json"),
            events_file: tmp.path().join("events.jsonl"),
            notebook: None,
            brief: None,
        }),
    );
    assert_eq!(
        registry.running_agents(),
        vec![("g76-hp".into(), id.clone())]
    );
    registry.stop(&id).await.unwrap();
    assert_eq!(registry.running_agents(), vec![]);
    registry.stop(&shell).await.unwrap();
}

#[tokio::test]
async fn an_agent_task_appends_its_exit_line_before_it_reports() {
    let tmp = tempfile::tempdir().unwrap();
    let events = tmp.path().join("events.jsonl");
    std::fs::write(
        &events,
        "{\"type\":\"start\"}
",
    )
    .unwrap();
    let mut cmd = if cfg!(windows) {
        let mut c = tokio::process::Command::new("cmd");
        c.args(["/c", "exit 3"]);
        c
    } else {
        let mut c = tokio::process::Command::new("sh");
        c.args(["-c", "exit 3"]);
        c
    };
    let child = cmd
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    // Own registry: a parallel headless run's stop_all kills the global one's tasks.
    let registry = harness::tools::background::Registry::default();
    let id = registry.adopt(
        "agent exit-test",
        child,
        Some(harness::tools::background::AgentTask {
            name: "exit-test".into(),
            session_file: tmp.path().join("main.json"),
            events_file: events.clone(),
            notebook: None,
            brief: None,
        }),
    );
    registry
        .output(&id, std::time::Duration::from_secs(30))
        .await
        .unwrap();
    let text = std::fs::read_to_string(&events).unwrap();
    let last: Value = serde_json::from_str(text.lines().last().unwrap()).unwrap();
    assert_eq!(
        last,
        json!({"type": "agent_exit", "code": 3, "killed": false})
    );
}

/// P1: a coder child with one soft block ends its turn normally; the caller reads `completed`
/// (not `policy_violation`) and the attestation lists the soft block.
#[tokio::test]
async fn a_child_with_one_soft_block_completes_and_its_attestation_lists_it() {
    use crate::agent_loop::{serve, text_reply};
    use crate::policy_guard::{calls_reply, payload, policy_events, run_as, runner, tool_output};
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(repo.join("src")).unwrap();
    let child = tmp.path().join("s").join("agents").join("coder-1");
    std::fs::create_dir_all(&child).unwrap();
    // An older run's soft block is not this run's.
    let stale = harness::policy_guard::soft_file(&child);
    std::fs::create_dir_all(stale.parent().unwrap()).unwrap();
    std::fs::write(&stale, "{\"strike\":9,\"of\":9,\"tool\":\"old\"}\n").unwrap();
    let (base, mock) = serve(vec![
        calls_reply(&[(
            "c1",
            "write_file",
            json!({"path": "src/out.rs", "content": "x"}),
        )]),
        text_reply("Done. SAENGHARNESS_REPORT {\"status\": \"done\"}"),
    ])
    .await;
    let mut r = runner(&base);
    r.scope = Some(common::policy::Scope::parse(r#"{"write": ["src/ok.rs"]}"#).unwrap());
    let (mut state, host) = run_as(&mut r, "coder", &repo, &child).await;
    assert_eq!(mock.calls(), 2);
    let p = payload(&tool_output(&state, "c1"));
    assert_eq!(
        (p["status"].as_str(), p["of"].as_u64()),
        (
            Some("guard_blocked"),
            Some(u64::from(harness::policy_guard::CHILD_STRIKES_DEFAULT))
        )
    );
    assert!(!repo.join("src/out.rs").exists());
    let events = policy_events(&host);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["soft"], true);
    assert_eq!(events[0]["repeat"], 1);
    assert_eq!(events[0]["fingerprint"].as_str().map(str::len), Some(12));
    assert!(matches!(
        state.output,
        harness::session::Output::Text { .. }
    ));
    // The registry reads this run's saved result (ended after the task started).
    state.ended_at = Some(chrono::Utc::now().timestamp_millis() + 60_000);
    let session_file = child.join("main.json");
    harness::session::save(&session_file, &state).unwrap();
    let b = harness::brief::parse(
        &json!({"work_item": "W1", "kind": "new", "goal": "Add the ok module.",
                "files": {"read": [], "write": ["src/ok.rs"]},
                "acceptance": [{"id": "A1", "criterion": "ok", "verify": "git status"}],
                "report": {"required": []}}),
        "coder",
    )
    .unwrap();
    let record = harness::brief::BriefRecord {
        brief: b,
        role: "coder".into(),
        tree: repo.to_string_lossy().into_owned(),
        seq: 1,
        ..Default::default()
    };
    let exit = if cfg!(windows) {
        let mut c = tokio::process::Command::new("cmd");
        c.args(["/c", "exit 0"]);
        c
    } else {
        let mut c = tokio::process::Command::new("sh");
        c.args(["-c", "exit 0"]);
        c
    }
    .stdout(std::process::Stdio::piped())
    .stderr(std::process::Stdio::piped())
    .spawn()
    .unwrap();
    let registry = harness::tools::background::Registry::default();
    let id = registry.adopt(
        "agent coder-1",
        exit,
        Some(harness::tools::background::AgentTask {
            name: "coder-1".into(),
            session_file,
            events_file: child.join("events.jsonl"),
            notebook: None,
            brief: Some(record),
        }),
    );
    let report: Value = serde_json::from_str(
        &registry
            .output(&id, std::time::Duration::from_secs(30))
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(report["status"], "completed", "{report}");
    let block = report["attestation"].as_str().unwrap();
    assert!(
        block.contains(&format!(
            "violations: 1 soft-blocked (strike 1/{} [guard: file_write] write_file on src/out.rs (class: source))",
            harness::policy_guard::CHILD_STRIKES_DEFAULT
        )),
        "{block}"
    );
    // Design role-guidebook D4/D5: the soft block reaches the orchestrator as a routed line,
    // though the child's report has no `blocked` field.
    assert!(
        block.contains(
            "Blocked: write:source on src/out.rs; authorized: [coder]; next: delegate. For new work: agent {agent: \"coder\""
        ),
        "{block}"
    );
}

/// Design role-guidebook D4/D5: a background child stopped by a guard (no report) reads, through
/// `task_output` (the registry report the foreground `agent` result reads too), `blocked` lines
/// routed for the orchestrator from its violation line.
#[tokio::test]
async fn a_guard_stopped_background_child_result_carries_routed_blocked_lines() {
    let tmp = tempfile::tempdir().unwrap();
    let child = tmp.path().join("agents").join("writer-1");
    let file = harness::policy_guard::violations_file(&child);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    let line = json!({"ts": "t", "role": "writer", "agent": "writer", "layer": 2,
        "tool": "write_file", "input": "{}", "paths": ["src/x.rs"], "classes": ["source"],
        "restored": false, "quarantined": false, "strike": 1});
    std::fs::write(
        &file,
        format!(
            "{line}
"
        ),
    )
    .unwrap();
    let session_file = child.join("main.json");
    harness::session::save(
        &session_file,
        &harness::session::RunState {
            messages: Vec::new(),
            output: harness::session::Output::PolicyViolation {
                message: "write_file on src/x.rs (class: source): denied (strike 1)".into(),
            },
            system: String::new(),
            ended_at: Some(chrono::Utc::now().timestamp_millis() + 60_000),
        },
    )
    .unwrap();
    let b = harness::brief::parse(
        &json!({"work_item": "D1", "kind": "new", "goal": "Document x.",
                "files": {"read": [], "write": ["docs/x.md"]},
                "acceptance": [{"id": "A1", "criterion": "x", "verify": "git status"}],
                "report": {"required": []}}),
        "writer",
    )
    .unwrap();
    let record = harness::brief::BriefRecord {
        brief: b,
        role: "writer".into(),
        seq: 1,
        ..Default::default()
    };
    let exit = if cfg!(windows) {
        let mut c = tokio::process::Command::new("cmd");
        c.args(["/c", "exit 5"]);
        c
    } else {
        let mut c = tokio::process::Command::new("sh");
        c.args(["-c", "exit 5"]);
        c
    }
    .stdout(std::process::Stdio::piped())
    .stderr(std::process::Stdio::piped())
    .spawn()
    .unwrap();
    let registry = harness::tools::background::Registry::default();
    let id = registry.adopt(
        "agent writer-1",
        exit,
        Some(harness::tools::background::AgentTask {
            name: "writer-1".into(),
            session_file,
            events_file: child.join("events.jsonl"),
            notebook: None,
            brief: Some(record),
        }),
    );
    let out = registry
        .output(&id, std::time::Duration::from_secs(30))
        .await
        .unwrap();
    let v: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["status"], "policy_violation", "{out}");
    let blocked = v["blocked"].as_str().unwrap_or_else(|| panic!("{out}"));
    assert!(
        blocked
            .starts_with("Blocked: write:source on src/x.rs; authorized: [coder]; next: delegate."),
        "{blocked}"
    );
}

/// Owner 2026-11-15 (Antigravity `/browser` subagent, gate B): the `agent` and `send_message`
/// schemas tell the caller how to brief a browser child, that its question comes back as its
/// answer for the caller to ask with `ask_user`, and that it is reused (same session, same tab),
/// never killed idle.
#[test]
fn the_agent_schemas_carry_the_browser_reuse_rules() {
    let tmp = tempfile::tempdir().unwrap();
    let tools = harness::tools::all(tmp.path(), None);
    let def = |name: &str| {
        tools
            .iter()
            .find(|t| t.def().name == name)
            .unwrap_or_else(|| panic!("{name} missing"))
            .def()
    };
    let agent = def("agent");
    let agent_arg = agent.parameters["properties"]["agent"]["description"]
        .as_str()
        .unwrap()
        .to_string();
    for rule in [
        "browser",
        "clear condition to return on",
        "when its answer is a question, ask the user with ask_user",
        "then send_message that same agent",
    ] {
        assert!(agent_arg.contains(rule), "missing {rule:?}: {agent_arg}");
    }
    // Owner 2026-11-17: the model must know a background child dies with the turn.
    let desc = agent.description.clone().unwrap();
    assert!(
        desc.contains("killed when this turn ends (a scheduled wakeup does not keep it alive)"),
        "{desc}"
    );
    let send = def("send_message").description.unwrap();
    for rule in ["same tab", "costs nothing", "never kill it"] {
        assert!(send.contains(rule), "missing {rule:?}: {send}");
    }
}

/// TODO MM.6: the `brief` param of `agent` and `send_message` lists the allowed
/// `report.required` and `persona` values, read from the validator's own constants.
#[test]
fn the_brief_schema_lists_report_fields_and_personas() {
    let tmp = tempfile::tempdir().unwrap();
    let tools = harness::tools::all(tmp.path(), None);
    for name in ["agent", "send_message"] {
        let def = tools.iter().find(|t| t.def().name == name).unwrap().def();
        let props = &def.parameters["properties"];
        let desc = props["report"]["description"].as_str().unwrap();
        let fields = harness::brief::REPORT_FIELDS.join("|");
        assert!(
            desc.contains(&format!("required[]: {fields}")),
            "{name}: {desc}"
        );
        let personas = harness::brief::PERSONAS.join("|");
        let desc = props["persona"]["description"].as_str().unwrap();
        assert!(
            desc.contains(&format!("persona ({personas})")),
            "{name}: {desc}"
        );
    }
}

// ── the worktree guard (owner 2026-11-16, gate A) ───────────────────────────

fn git(dir: &Path, args: &[&str]) {
    let out = std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// `<root>/repo` on `main` with a commit, `<root>/wt/<branch>` a worktree on a work branch.
fn repo_and_worktree(root: &Path) -> std::path::PathBuf {
    let repo = root.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.email", "t@example.com"]);
    git(&repo, &["config", "user.name", "t"]);
    std::fs::write(repo.join("a.txt"), "a\n").unwrap();
    git(&repo, &["add", "a.txt"]);
    git(&repo, &["commit", "-q", "-m", "init"]);
    let wt = root.join("wt").join("2026-11-16-120000");
    std::fs::create_dir_all(wt.parent().unwrap()).unwrap();
    git(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            &wt.to_string_lossy(),
            "-b",
            "2026-11-16-120000",
            "HEAD",
        ],
    );
    wt
}

/// Design main-only-repos D4: in a main-only repo a `cwd: "new"` worktree is seeded with the
/// integration tree's pending changes (a tracked edit and an untracked file) and the Notebook row
/// records that snapshot as its base tree; outside main-only mode nothing is seeded and no base
/// tree is recorded.
#[tokio::test]
async fn a_main_only_spawn_seeds_the_worktree_and_records_the_base_tree() {
    let tmp = tempfile::tempdir().unwrap();
    let integ = repo_and_worktree(tmp.path());
    // The integration tree's pending changes: one tracked edit and one untracked file.
    std::fs::write(integ.join("a.txt"), "a2\n").unwrap();
    std::fs::write(integ.join("new.txt"), "n\n").unwrap();
    let c = ToolCtx {
        cwd: integ.clone(),
        ..ctx(tmp.path())
    };
    let spawn_one = |name: &'static str| json!({"description": "d", "prompt": "p", "name": name, "run_in_background": true, "cwd": "new"});
    let started = |out: &str| -> Value {
        serde_json::from_str(out).unwrap_or_else(|_| panic!("not json: {out}"))
    };
    harness::shell_guard::main_only_for_test(Some(true));
    let out = AgentTool.call(spawn_one("s1"), &c).await.unwrap();
    let run = started(&out);
    let dir = std::path::PathBuf::from(run["cwd"].as_str().unwrap());
    let base = harness::tools::notebook::agent_base_tree(&c.session_dir, "s1");
    harness::shell_guard::main_only_for_test(None);
    harness::tools::background::global()
        .output(
            run["taskId"].as_str().unwrap(),
            std::time::Duration::from_secs(30),
        )
        .await
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(dir.join("new.txt"))
            .unwrap()
            .trim_end(), // autocrlf may check out CRLF
        "n",
        "the untracked file is seeded: {out}"
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("a.txt"))
            .unwrap()
            .trim_end(), // autocrlf may check out CRLF
        "a2",
        "the tracked edit is seeded: {out}"
    );
    // Seeded, not committed: the worktree is still at the integration HEAD.
    let left = std::process::Command::new("git")
        .args(["status", "--porcelain", "--untracked-files=normal"])
        .current_dir(&dir)
        .env_remove("GIT_DIR")
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&left.stdout).lines().count(),
        2,
        "the seed is uncommitted: {left:?}"
    );
    assert_eq!(
        base.as_deref(),
        Some(common::process::snapshot_tree(&integ).unwrap().as_str()),
        "the row records the integration snapshot"
    );
    // Not main-only: the worktree starts at HEAD and no base tree is recorded.
    harness::shell_guard::main_only_for_test(Some(false));
    let out = AgentTool.call(spawn_one("s2"), &c).await.unwrap();
    let run = started(&out);
    let dir = std::path::PathBuf::from(run["cwd"].as_str().unwrap());
    let base = harness::tools::notebook::agent_base_tree(&c.session_dir, "s2");
    harness::shell_guard::main_only_for_test(None);
    harness::tools::background::global()
        .output(
            run["taskId"].as_str().unwrap(),
            std::time::Duration::from_secs(30),
        )
        .await
        .unwrap();
    assert!(
        !dir.join("new.txt").exists(),
        "no seed outside main-only mode: {out}"
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("a.txt"))
            .unwrap()
            .trim_end(),
        "a",
        "at HEAD: {out}"
    );
    assert_eq!(base, None, "no base tree outside main-only mode");
}

/// Design main-only-repos D4 / W3 D2: a seed that fails refuses the spawn and leaves nothing
/// behind: the half-made worktree dir is gone and its branch (the dir's name) is deleted.
#[tokio::test]
async fn a_failed_main_only_seed_refuses_the_spawn_and_removes_its_worktree_and_branch() {
    let tmp = tempfile::tempdir().unwrap();
    let integ = repo_and_worktree(tmp.path());
    let c = ToolCtx {
        cwd: integ.clone(),
        ..ctx(tmp.path())
    };
    harness::shell_guard::main_only_for_test(Some(true));
    harness::tools::worktree::seed_failure_for_test(Some("disk full (test)"));
    let out = AgentTool
        .call(
            json!({"description": "d", "prompt": "p", "name": "s3", "cwd": "new"}),
            &c,
        )
        .await
        .unwrap();
    harness::tools::worktree::seed_failure_for_test(None);
    harness::shell_guard::main_only_for_test(None);
    let why = serde_json::from_str::<Value>(&out).unwrap_or_else(|_| panic!("not json: {out}"));
    let why = why["errorMessage"].as_str().unwrap_or_default().to_owned();
    assert!(why.contains("seeding the worktree of `s3`"), "{why}");
    assert!(why.contains("disk full (test)"), "{why}");
    assert!(why.ends_with("[guard: worktree]"), "{why}");
    assert!(
        !agents::agents_dir(&c.session_dir).join("s3").exists(),
        "nothing started: {why}"
    );
    // The worktree root holds no dir, and no branch besides main is left in the repo.
    let mut left: Vec<String> = std::fs::read_dir(tmp.path().join("repo-wt"))
        .map(|d| {
            d.filter_map(Result::ok)
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    left.sort();
    assert!(left.is_empty(), "worktree left behind: {left:?} ({why})");
    let listed = std::process::Command::new("git")
        .args(["branch", "--format=%(refname:short)"])
        .current_dir(tmp.path().join("repo"))
        .env_remove("GIT_DIR")
        .output()
        .unwrap();
    let branches: Vec<String> = String::from_utf8_lossy(&listed.stdout)
        .lines()
        .map(str::to_owned)
        .collect();
    // `2026-11-16-120000` is the fixture's integration branch; the child's own branch is gone.
    assert_eq!(
        branches,
        ["2026-11-16-120000", "main"],
        "branch left behind ({why})"
    );
}

#[test]
fn agent_args_take_a_cwd_and_a_read_only_flag() {
    let a = parse_agent(
        &json!({"description": "d", "prompt": "p", "cwd": "../wt/x", "read_only": true}),
    )
    .unwrap();
    assert_eq!(a.cwd.as_deref(), Some("../wt/x"));
    assert!(a.read_only);
    let a = parse_agent(&json!({"description": "d", "prompt": "p", "cwd": ""})).unwrap();
    assert_eq!(a.cwd, None, "a blank cwd is absent");
    assert!(!a.read_only);
    let Err(ToolError::Invalid(msg)) =
        parse_agent(&json!({"description": "d", "prompt": "p", "read_only": "yes", "cwd": 3}))
    else {
        panic!("bad cwd/read_only accepted");
    };
    assert!(msg.contains("- read_only:"), "{msg}");
    assert!(msg.contains("- cwd:"), "{msg}");
}

#[tokio::test]
async fn an_agent_in_a_repo_without_a_cwd_is_refused_with_the_fix_and_leaves_no_folder() {
    let tmp = tempfile::tempdir().unwrap();
    repo_and_worktree(tmp.path());
    let c = ctx(tmp.path()); // cwd = <root>/repo, on main
    let out = AgentTool
        .call(json!({"description": "d", "prompt": "p", "name": "w1"}), &c)
        .await
        .unwrap();
    assert!(out.contains("Refused"), "{out}");
    // JSON-escaped error text.
    assert!(out.contains(r#"`cwd: \"new\"`"#), "{out}");
    assert!(out.contains("read_only"), "{out}");
    assert!(
        !agents::agents_dir(&c.session_dir).join("w1").exists(),
        "a refused agent left a folder"
    );
    // The parent's own tree named as cwd: refused too.
    let out = AgentTool
        .call(
            json!({"description": "d", "prompt": "p", "name": "w1", "cwd": c.cwd.to_string_lossy()}),
            &c,
        )
        .await
        .unwrap();
    assert!(out.contains("same working tree"), "{out}");
    assert!(out.contains(r#"Fix: `cwd: \"new\"`"#), "{out}");
}

/// M7a: the parent `cli` sets is bound to its session dir (`agents::set_parent_for`). An
/// orchestrator parent refuses its base3 child (no role guard) before any folder; the same call
/// in another session reads the default base3 parent and reaches the worktree guard instead.
#[tokio::test]
async fn the_parent_is_read_per_session_and_an_orchestrator_base3_child_is_refused() {
    let tmp = tempfile::tempdir().unwrap();
    repo_and_worktree(tmp.path());
    let mine = ctx(tmp.path());
    let other = ToolCtx {
        session_dir: tmp.path().join("other-session"),
        ..ctx(tmp.path())
    };
    let call = json!({"description": "d", "prompt": "p", "name": "w1"});
    agents::set_parent_for(
        &AgentDef {
            id: "orchestrator".into(),
            model: String::new(),
        },
        &mine.session_dir,
    );
    let refused = AgentTool.call(call.clone(), &mine).await.unwrap();
    let elsewhere = AgentTool.call(call, &other).await.unwrap();
    // Back to every session's default before any assert can panic.
    agents::set_parent(&AgentDef {
        id: "base3".into(),
        model: String::new(),
    });
    assert!(
        refused.contains("[BLOCKED] brief") && refused.contains("not agent `orchestrator`"),
        "{refused}"
    );
    // Design role-guidebook D3: the orchestrator itself owns brief:free_prompt (fix the call).
    assert!(
        refused.contains(
            "authorized: [orchestrator]; next: you are the authorized actor (orchestrator)"
        ),
        "{refused}"
    );
    assert!(!agents::agents_dir(&mine.session_dir).join("w1").exists());
    assert!(
        !elsewhere.contains("[BLOCKED] brief") && elsewhere.contains(r#"`cwd: \"new\"`"#),
        "{elsewhere}"
    );
}

/// Design cpp-feedback-guards D5 (#49): a cwd in another repo's worktree is refused; an
/// orchestrator caller (it has add_repo) is told to register that checkout, a child is not.
#[tokio::test]
async fn another_repos_worktree_refusal_names_add_repo_for_the_orchestrator_only() {
    let tmp = tempfile::tempdir().unwrap();
    repo_and_worktree(tmp.path());
    let other_wt = repo_and_worktree(&tmp.path().join("other"));
    let c = ctx(tmp.path());
    let cwd = other_wt.to_string_lossy().into_owned();
    let brief = json!({"work_item": "W1", "kind": "new", "goal": "Add x.",
        "files": {"read": [], "write": ["src/x.rs"]},
        "acceptance": [{"id": "A1", "criterion": "x", "verify": "git status"}]});
    let as_parent = |id: &str| {
        agents::set_parent_for(
            &AgentDef {
                id: id.into(),
                model: String::new(),
            },
            &c.session_dir,
        )
    };
    as_parent("orchestrator");
    let orch = AgentTool
        .call(
            json!({"description": "d", "agent": "coder", "name": "w1", "cwd": cwd, "brief": brief}),
            &c,
        )
        .await
        .unwrap();
    as_parent("coder");
    let child = AgentTool
        .call(
            json!({"description": "d", "prompt": "p", "name": "w1", "cwd": cwd}),
            &c,
        )
        .await
        .unwrap();
    agents::set_parent(&AgentDef {
        id: "base3".into(),
        model: String::new(),
    });
    let hint = "call add_repo {path: <its root>} first, then pass a worktree of it as cwd.";
    assert!(
        orch.contains("belongs to another repo") && orch.contains(hint),
        "{orch}"
    );
    assert!(
        child.contains("belongs to another repo") && !child.contains("add_repo"),
        "{child}"
    );
    assert!(!agents::agents_dir(&c.session_dir).join("w1").exists());
}

#[test]
fn a_child_in_its_worktree_gets_that_cwd_and_the_parent_tree_env_and_read_only_drops_edits() {
    let tmp = tempfile::tempdir().unwrap();
    let wt = repo_and_worktree(tmp.path());
    let c = ctx(tmp.path());
    let m = agents::Meta {
        description: "d".into(),
        profile: String::new(),
        model: String::new(),
        agent: "base3".into(),
        cwd: Some(wt.to_string_lossy().into_owned()),
        read_only: false,
        parent_tree: Some(tmp.path().join("repo").to_string_lossy().into_owned()),
        effort: None,
        ordinal: None,
    };
    let at = |args: &[String], flag: &str| {
        args.iter()
            .position(|a| a == flag)
            .map(|i| args[i + 1].clone())
    };
    let args = child_args(&c, "w1", &m);
    assert_eq!(
        at(&args, "--cwd").as_deref(),
        Some(wt.to_string_lossy().as_ref())
    );
    assert!(!args.contains(&"--read-only".to_string()));
    let ro = agents::Meta {
        read_only: true,
        cwd: None,
        ..m.clone()
    };
    let args_ro = child_args(&c, "w1", &ro);
    assert_eq!(
        at(&args_ro, "--cwd").as_deref(),
        Some(c.cwd.to_string_lossy().as_ref()),
        "no cwd = the parent's"
    );
    assert!(args_ro.contains(&"--read-only".to_string()), "{args_ro:?}");
    let env = agents::child_env(&m);
    assert_eq!(
        env,
        vec![(
            harness::tools::worktree::PARENT_TREE_ENV.to_string(),
            tmp.path().join("repo").to_string_lossy().into_owned()
        )]
    );
    let no_repo = agents::Meta {
        parent_tree: None,
        ..m
    };
    assert!(agents::child_env(&no_repo).is_empty());
}

/// An old `agent.json` (no `cwd`/`read_only`/`parent_tree`) still loads: the fields default.
#[test]
fn an_old_meta_file_without_the_worktree_fields_still_loads() {
    let m: agents::Meta = serde_json::from_str(
        r#"{"description": "d", "profile": "", "model": "m", "agent": "base3"}"#,
    )
    .unwrap();
    assert_eq!(m.cwd, None);
    assert!(!m.read_only);
    assert_eq!(m.parent_tree, None);
    assert_eq!(m.effort, None);
}

#[tokio::test]
async fn a_spawned_child_reports_its_cwd_and_branch() {
    // The child is this test exe (exits at once); the start result carries cwd + branch.
    let tmp = tempfile::tempdir().unwrap();
    let wt = repo_and_worktree(tmp.path());
    // MM.6: the parent tree's `.worktreeinclude` files land in the child's worktree.
    let repo = tmp.path().join("repo");
    std::fs::write(repo.join(".worktreeinclude"), ".dev/config.toml\n").unwrap();
    std::fs::create_dir_all(repo.join(".dev")).unwrap();
    std::fs::write(repo.join(".dev/config.toml"), "k = 1\n").unwrap();
    let c = ctx(tmp.path());
    let out = AgentTool
        .call(
            json!({"description": "d", "prompt": "p", "run_in_background": true, "cwd": wt.to_string_lossy()}),
            &c,
        )
        .await
        .unwrap();
    let started: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(started["status"], "running", "{out}");
    assert_eq!(
        std::fs::read_to_string(wt.join(".dev/config.toml")).unwrap(),
        "k = 1\n"
    );
    assert_eq!(started["cwd"], wt.to_string_lossy().as_ref(), "{out}");
    assert_eq!(started["branch"], "2026-11-16-120000", "{out}");
    let meta: agents::Meta = serde_json::from_str(
        &std::fs::read_to_string(
            agents::agents_dir(&c.session_dir)
                .join("agent-1")
                .join("agent.json"),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(meta.cwd.as_deref(), Some(wt.to_string_lossy().as_ref()));
    assert!(meta.parent_tree.is_some(), "{meta:?}");
    let id = started["taskId"].as_str().unwrap();
    harness::tools::background::global()
        .output(id, std::time::Duration::from_secs(30))
        .await
        .unwrap();
}

/// Design feedback-1210-fixes D5: a concrete `files.write` path missing under the child's cwd
/// gets one warning line in the spawn result; an existing path and a glob get none.
#[tokio::test]
async fn a_missing_concrete_write_path_warns_in_the_spawn_result() {
    let tmp = tempfile::tempdir().unwrap();
    let wt = repo_and_worktree(tmp.path());
    let c = ctx(tmp.path());
    agents::set_parent_for(
        &AgentDef {
            id: "orchestrator".into(),
            model: String::new(),
        },
        &c.session_dir,
    );
    let out = AgentTool
        .call(
            json!({"agent": "coder", "description": "d", "run_in_background": true,
                "cwd": wt.to_string_lossy(),
                "work_item": "W1", "kind": "new", "goal": "Add x.",
                "files": {"read": [], "write": ["a.txt", "src/nope.rs", "gone/**"]},
                "acceptance": [{"id": "A1", "criterion": "x", "verify": "cargo test x::"}]}),
            &c,
        )
        .await;
    agents::set_parent(&AgentDef {
        id: "base3".into(),
        model: String::new(),
    });
    let out = out.unwrap();
    assert!(
        out.contains("\"status\":\"running\"") || out.contains("running"),
        "{out}"
    );
    assert!(
        out.contains("warning: files.write path src/nope.rs does not exist (fine for a new file; check the name)"),
        "{out}"
    );
    assert!(
        !out.contains("path a.txt") && !out.contains("gone/**"),
        "{out}"
    );
}

/// D-W2: `cwd: "new"` from an integration worktree makes `<main>-wt/<ts>` on a new branch at the
/// caller's HEAD, copies the includes and records that dir/branch; a second spawn in the same
/// second gets the next free name.
#[tokio::test]
async fn cwd_new_makes_the_childs_worktree_under_the_main_wt_root() {
    let tmp = tempfile::tempdir().unwrap();
    let integ = repo_and_worktree(tmp.path());
    std::fs::write(integ.join(".worktreeinclude"), ".dev/config.toml\n").unwrap();
    std::fs::create_dir_all(integ.join(".dev")).unwrap();
    std::fs::write(integ.join(".dev/config.toml"), "k = 1\n").unwrap();
    std::fs::write(integ.join("b.txt"), "b\n").unwrap();
    git(&integ, &["add", "b.txt"]);
    git(&integ, &["commit", "-q", "-m", "b"]);
    let c = ToolCtx {
        cwd: integ.clone(),
        ..ctx(tmp.path())
    };
    assert!(
        !tmp.path().join("repo-wt").exists(),
        "no wt root before the spawn"
    );
    let mut seen = Vec::new();
    for n in ["n1", "n2"] {
        let out = AgentTool
            .call(
                json!({"description": "d", "prompt": "p", "name": n, "run_in_background": true, "cwd": "new"}),
                &c,
            )
            .await
            .unwrap();
        let started: Value = serde_json::from_str(&out).unwrap_or_else(|_| panic!("{out}"));
        assert_eq!(started["status"], "running", "{out}");
        let dir = std::path::PathBuf::from(started["cwd"].as_str().unwrap());
        let branch = started["branch"].as_str().unwrap().to_owned();
        assert_eq!(
            dir.parent().unwrap().canonicalize().unwrap(),
            tmp.path().join("repo-wt").canonicalize().unwrap(),
            "{out}"
        );
        assert_eq!(dir.file_name().unwrap().to_string_lossy(), branch.as_str());
        assert_eq!(branch.len(), "YYYY-MM-DD-HHMMSS".len(), "{branch}");
        assert_eq!(
            std::fs::read_to_string(dir.join("b.txt"))
                .unwrap()
                .trim_end(), // autocrlf may check out CRLF
            "b",
            "at the caller's HEAD"
        );
        assert_eq!(
            std::fs::read_to_string(dir.join(".dev/config.toml")).unwrap(),
            "k = 1\n"
        );
        let meta: agents::Meta = serde_json::from_str(
            &std::fs::read_to_string(
                agents::agents_dir(&c.session_dir)
                    .join(n)
                    .join("agent.json"),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(meta.cwd.as_deref(), Some(dir.to_string_lossy().as_ref()));
        harness::tools::background::global()
            .output(
                started["taskId"].as_str().unwrap(),
                std::time::Duration::from_secs(30),
            )
            .await
            .unwrap();
        seen.push(branch);
    }
    assert_ne!(seen[0], seen[1], "two spawns got one name");
}

#[test]
fn the_next_free_name_skips_a_taken_dir_and_a_taken_branch() {
    let tmp = tempfile::tempdir().unwrap();
    let at = chrono::NaiveDate::from_ymd_opt(2026, 11, 28)
        .unwrap()
        .and_hms_opt(16, 59, 59)
        .unwrap();
    std::fs::create_dir_all(tmp.path().join("2026-11-28-165959")).unwrap();
    let name =
        harness::tools::worktree::next_free_name(tmp.path(), at, |b| b == "2026-11-28-170000");
    assert_eq!(name, "2026-11-28-170001");
}

#[tokio::test]
async fn cwd_new_is_refused_read_only_and_outside_a_git_tree() {
    let tmp = tempfile::tempdir().unwrap();
    repo_and_worktree(tmp.path());
    let c = ctx(tmp.path());
    let out = AgentTool
        .call(
            json!({"description": "d", "prompt": "p", "name": "r1", "cwd": "new", "read_only": true}),
            &c,
        )
        .await
        .unwrap();
    assert!(
        out.contains("a read-only child needs no worktree: drop cwd"),
        "{out}"
    );
    assert!(!agents::agents_dir(&c.session_dir).join("r1").exists());
    let plain = tempfile::tempdir().unwrap();
    let p = ctx(plain.path());
    std::fs::create_dir_all(&p.cwd).unwrap();
    let out = AgentTool
        .call(
            json!({"description": "d", "prompt": "p", "name": "r2", "cwd": "new"}),
            &p,
        )
        .await
        .unwrap();
    assert!(out.contains("needs a git work tree"), "{out}");
    assert!(!agents::agents_dir(&p.session_dir).join("r2").exists());
}

/// MM.6: an include copy that cannot land (the worktree's `.dev` is a file) never refuses the child.
#[tokio::test]
async fn a_failed_include_copy_still_starts_the_child() {
    let tmp = tempfile::tempdir().unwrap();
    let wt = repo_and_worktree(tmp.path());
    let repo = tmp.path().join("repo");
    // `other.txt` lands first, then `.dev/config.toml` fails: the copy ran and the child starts.
    std::fs::write(
        repo.join(".worktreeinclude"),
        "other.txt\n.dev/config.toml\n",
    )
    .unwrap();
    std::fs::write(repo.join("other.txt"), "o\n").unwrap();
    std::fs::create_dir_all(repo.join(".dev")).unwrap();
    std::fs::write(repo.join(".dev/config.toml"), "k = 1\n").unwrap();
    std::fs::write(wt.join(".dev"), "a file where the dir goes").unwrap();
    let c = ctx(tmp.path());
    let out = AgentTool
        .call(
            json!({"description": "d", "prompt": "p", "run_in_background": true, "cwd": wt.to_string_lossy()}),
            &c,
        )
        .await
        .unwrap();
    let started: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(started["status"], "running", "{out}");
    assert_eq!(
        std::fs::read_to_string(wt.join("other.txt")).unwrap(),
        "o\n",
        "the include copy ran"
    );
    assert_eq!(
        std::fs::read_to_string(wt.join(".dev")).unwrap(),
        "a file where the dir goes",
        "the blocking file is untouched"
    );
    harness::tools::background::global()
        .output(
            started["taskId"].as_str().unwrap(),
            std::time::Duration::from_secs(30),
        )
        .await
        .unwrap();
}

#[test]
fn the_agent_schema_names_the_worktree_rule() {
    let def = AgentTool.def();
    let desc = def.description.unwrap();
    assert!(desc.contains("worktree"), "{desc}");
    assert!(!desc.contains("same tools and cwd"), "{desc}");
    let cwd = def.parameters["properties"]["cwd"]["description"]
        .as_str()
        .unwrap();
    assert!(cwd.contains("git worktree add"), "{cwd}");
    assert!(
        cwd.contains("`\"new\"` = the harness makes a worktree"),
        "{cwd}"
    );
    let ro = def.parameters["properties"]["read_only"]["description"]
        .as_str()
        .unwrap();
    assert!(
        ro.contains("no edit tools") || ro.contains("no write_file"),
        "{ro}"
    );
}

/// Owner 2026-11-21: a child told to work in a repository reads that repository's own rules
/// first (its `README.md`, `AGENTS.md`, `CLAUDE.md`), like every other backend agent.
#[test]
fn the_agent_schema_tells_the_child_to_read_the_repos_docs_first() {
    let desc = AgentTool.def().description.unwrap();
    for doc in ["README.md", "AGENTS.md", "CLAUDE.md"] {
        assert!(desc.contains(doc), "missing {doc}: {desc}");
    }
    assert!(
        desc.contains("before any edit") && desc.contains("follows them"),
        "{desc}"
    );
}

/// Owner 2026-11-21: the bot writes the sub-agent rules payload (`sub_agent_rules.md`) beside the
/// session and names it in [`harness::prompt::RULES_FILE_ENV`]; every child of the turn gets the
/// var set explicitly, so its system prompt can fence the payload (a child never sees the
/// thread's first-message rules).
#[test]
fn a_child_carries_the_owner_rules_file_env() {
    // No var: a plain harness run passes nothing (a suite run from inside a bot turn already
    // carries the var, so this half only holds when it is unset).
    if std::env::var_os(harness::prompt::RULES_FILE_ENV).is_none() {
        assert!(
            agents::rules_file_env()
                .iter()
                .all(|(k, _)| k != harness::prompt::RULES_FILE_ENV)
        );
    }
    // SAFETY: the test process sets and clears this var itself; only `spawn` and this test read it.
    unsafe {
        std::env::set_var(harness::prompt::RULES_FILE_ENV, r"s\77\sub_agent_rules.md");
    }
    let env = agents::rules_file_env();
    unsafe { std::env::remove_var(harness::prompt::RULES_FILE_ENV) };
    assert_eq!(
        env,
        vec![(
            harness::prompt::RULES_FILE_ENV.to_string(),
            r"s\77\sub_agent_rules.md".to_string()
        )]
    );
}

#[tokio::test]
async fn agent_refuses_kind_resume() {
    let tmp = tempfile::tempdir().unwrap();
    let c = ctx(tmp.path());
    let brief = json!({"work_item": "W1", "kind": "resume"});
    let out = agents::check_brief(
        &c.session_dir,
        &c.cwd,
        "orchestrator",
        None,
        "coder",
        Some(&brief),
    )
    .expect_err("refused");
    assert!(
        out.contains("kind resume goes to the agent that holds the item"),
        "{out}"
    );
    assert!(!agents::agents_dir(&c.session_dir).join("coder-1").exists());
}

/// Design cpp-feedback-guards D5: a revision/resume to the agent holding the item keeps the
/// stored write scope (union, stored first); another item's record is ignored.
#[tokio::test]
async fn a_revision_to_the_holder_keeps_the_stored_write_scope() {
    use harness::brief;
    let tmp = tempfile::tempdir().unwrap();
    let c = ctx(tmp.path());
    let s = &c.session_dir;
    let first = json!({"work_item": "W1", "kind": "new", "goal": "Add x.",
        "files": {"read": [], "write": ["src/x/**", "tests/x.rs"]},
        "acceptance": [{"id": "A1", "criterion": "x", "verify": "cargo test x::"}]});
    let first = brief::parse(&first, "coder").unwrap();
    harness::tools::notebook::on_brief(s, "orchestrator", "coder-1", "coder", &first);
    let record = |b: &brief::Brief| {
        brief::write_record(
            &agents::agents_dir(s).join("coder-1"),
            &brief::BriefRecord {
                brief: b.clone(),
                role: "coder".into(),
                seq: 1,
                ..brief::BriefRecord::default()
            },
        )
    };
    record(&first);
    let revision = json!({"work_item": "W1", "kind": "revision", "goal": "Commit.",
        "files": {"read": [], "write": ["tests/x.rs"]},
        "acceptance": [{"id": "A1", "criterion": "x", "verify": "cargo test x::"}],
        "revision": {"of_report": "R1", "defects": [
            {"id": "D1", "where": "src/x/mod.rs:1", "what": "uncommitted", "evidence": "E1"}]}});
    let check = |v: &Value| {
        agents::check_brief(s, &c.cwd, "orchestrator", Some("coder-1"), "coder", Some(v))
            .unwrap_or_else(|e| panic!("{e}"))
            .expect("a brief")
    };
    assert_eq!(check(&revision).files.write, ["src/x/**", "tests/x.rs"]);
    let mut resume = revision.clone();
    resume["kind"] = json!("resume");
    resume["files"] = json!({"read": [], "write": ["docs/x.md"]});
    assert_eq!(
        check(&resume).files.write,
        ["src/x/**", "tests/x.rs", "docs/x.md"]
    );
    // A record of another item adds nothing.
    let mut other = first.clone();
    other.work_item = "W9".into();
    record(&other);
    assert_eq!(check(&revision).files.write, ["tests/x.rs"]);
}

/// Independent brief defects (scope overlap + missing cargo test target) are refused once,
/// numbered; the single-defect text stays as is.
#[tokio::test]
async fn independent_brief_defects_are_refused_together() {
    use harness::brief;
    let tmp = tempfile::tempdir().unwrap();
    let c = ctx(tmp.path());
    let s = &c.session_dir;
    let tree = tmp.path().join("wt");
    std::fs::create_dir_all(tree.join("src")).unwrap();
    std::fs::write(
        tree.join("Cargo.toml"),
        "[package]\nname = \"pk\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    std::fs::write(tree.join("src/lib.rs"), "").unwrap();
    let mk = |item: &str, verify: &str| {
        json!({"work_item": item, "kind": "new", "goal": "Add x.",
            "files": {"read": [], "write": ["src/x/**"]},
            "acceptance": [{"id": "A1", "criterion": "x", "verify": verify}]})
    };
    let first = brief::parse(&mk("W1", "cargo test x::"), "coder").unwrap();
    harness::tools::notebook::on_spawn(
        s,
        "orchestrator",
        &harness::tools::notebook::Spawn {
            name: "coder-1".into(),
            role: "coder".into(),
            ..Default::default()
        },
    );
    harness::tools::notebook::on_brief(s, "orchestrator", "coder-1", "coder", &first);
    let call = |v: &Value| {
        agents::check_brief(s, &tree, "orchestrator", None, "coder", Some(v)).map(|_| ())
    };
    let text = |e: String| -> String {
        serde_json::from_str::<Value>(&e).unwrap()["errorMessage"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let both = text(call(&mk("W2", "cargo test --test nope")).unwrap_err());
    assert!(
        both.contains("1. ") && both.contains("2. ") && both.contains("overlaps W1"),
        "{both}"
    );
    assert!(both.contains("has no test target nope"), "{both}");
    let mut other = mk("W2", "cargo test --test nope");
    other["files"]["write"] = json!(["docs/w2/**"]);
    let single = text(call(&other).unwrap_err());
    assert!(single.contains("has no test target nope"), "{single}");
    assert!(!single.contains("1. "), "{single}");
}

/// The Nth child of a role gets ordinal N whatever its folder name; a non-role agent gets none.
#[tokio::test]
async fn spawn_records_a_per_role_ordinal_in_agent_json() {
    let tmp = tempfile::tempdir().unwrap();
    let ctx = ctx(tmp.path());
    std::fs::create_dir_all(&ctx.cwd).unwrap();
    for (name, role) in [("coder-W1", "coder"), ("w2-x", "coder"), ("s", "scout")] {
        let out = AgentTool
            .call(
                json!({"description": "d", "prompt": "p", "name": name, "agent": role, "run_in_background": true}),
                &ctx,
            )
            .await
            .unwrap();
        assert!(out.contains("running"), "{out}");
    }
    let ordinal = |name: &str| -> Value {
        let text =
            std::fs::read_to_string(ctx.session_dir.join("agents").join(name).join("agent.json"))
                .unwrap();
        serde_json::from_str::<Value>(&text).unwrap()["ordinal"].clone()
    };
    assert_eq!(ordinal("coder-W1"), 1);
    assert_eq!(ordinal("w2-x"), 2);
    assert_eq!(ordinal("s"), 1);
    assert_eq!(agents::next_ordinal(&ctx.session_dir, "base3"), None);
}

#[test]
fn concurrent_spawns_of_one_role_get_distinct_ordinals() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_path_buf();
    let n = 8u32;
    let handles: Vec<_> = (0..n)
        .map(|i| {
            let dir = dir.clone();
            std::thread::spawn(move || {
                let mut m = agents::Meta {
                    description: "d".into(),
                    profile: String::new(),
                    model: "m".into(),
                    agent: "coder".into(),
                    cwd: None,
                    read_only: false,
                    parent_tree: None,
                    effort: None,
                    ordinal: None,
                };
                agents::reserve_and_write_meta(&dir, &format!("c{i}"), &mut m).unwrap();
                m.ordinal.unwrap()
            })
        })
        .collect();
    let mut got: Vec<u32> = handles.into_iter().map(|h| h.join().unwrap()).collect();
    got.sort();
    assert_eq!(got, (1..=n).collect::<Vec<_>>());
}

/// Serialized `agent` + `send_message` parameters: 3459 bytes on the base commit (before flat keys).
#[test]
fn agent_schema_size_stays_in_budget() {
    let tmp = tempfile::tempdir().unwrap();
    let tools = harness::tools::all(tmp.path(), None);
    let n: usize = ["agent", "send_message"]
        .iter()
        .map(|name| {
            let def = tools.iter().find(|t| t.def().name == *name).unwrap().def();
            def.parameters.to_string().len()
        })
        .sum();
    assert!(
        n <= 3459 + 300,
        "agent + send_message schemas are {n} bytes"
    );
}

fn flat() -> Value {
    json!({"work_item": "W1", "kind": "new", "goal": "g", "specialty": "backend"})
}

#[test]
fn flat_brief_keys_fold_into_the_brief() {
    let mut flat_in = json!({"description": "d"});
    flat_in
        .as_object_mut()
        .unwrap()
        .extend(flat().as_object().unwrap().clone());
    let a = parse_agent(&flat_in).unwrap();
    let nested = parse_agent(&json!({"description": "d", "brief": flat()})).unwrap();
    assert_eq!(a.brief, nested.brief);
    assert_eq!(a.brief.unwrap()["work_item"], "W1");
}

#[test]
fn flat_and_nested_brief_together_are_refused() {
    let Err(ToolError::Invalid(msg)) =
        parse_agent(&json!({"description": "d", "goal": "g", "brief": {"work_item": "W"}}))
    else {
        panic!("flat + nested accepted");
    };
    assert!(msg.contains("top level or inside brief, not both"), "{msg}");
}

#[test]
fn flat_brief_with_prompt_is_refused() {
    let Err(ToolError::Invalid(msg)) =
        parse_agent(&json!({"description": "d", "goal": "g", "prompt": "p"}))
    else {
        panic!("flat + prompt accepted");
    };
    assert!(msg.contains("`prompt` or `brief`, not both"), "{msg}");
}

#[test]
fn missing_task_is_false_for_a_flat_brief() {
    assert!(!agents::missing_task(
        &json!({"description": "d", "goal": "g"})
    ));
    assert!(agents::missing_task(
        &json!({"description": "d", "goal": null})
    ));
}

#[test]
fn brief_keys_are_schema_properties_and_nested_brief_is_an_alias() {
    let tmp = tempfile::tempdir().unwrap();
    for t in harness::tools::all(tmp.path(), None) {
        let def = t.def();
        if def.name != "agent" && def.name != "send_message" {
            continue;
        }
        let props = def.parameters["properties"].as_object().unwrap();
        assert!(props.get("brief").is_none(), "{}", def.name);
        for k in [
            "work_item",
            "kind",
            "goal",
            "context",
            "files",
            "acceptance",
            "constraints",
            "report",
            "revision",
            "persona",
            "specialty",
        ] {
            assert!(props.contains_key(k), "{}: {k}", def.name);
        }
        assert!(t.aliases().contains(&"brief"));
    }
}

/// A coder `coder-1` owns W1 in worktree `wt` (base `abc1234`); returns the review brief of W1.
fn review_setup(c: &ToolCtx, wt: &str) -> harness::brief::Brief {
    use harness::brief;
    let s = &c.session_dir;
    let d = agents::agents_dir(s).join("coder-1");
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(
        d.join("agent.json"),
        json!({"description": "d", "model": "m1", "agent": "coder", "cwd": wt}).to_string(),
    )
    .unwrap();
    let mut owned = brief::parse(
        &json!({"work_item": "W1", "kind": "new", "goal": "Add x."}),
        "coder",
    )
    .unwrap();
    owned.work_item = "W1".into();
    brief::write_record(
        &d,
        &brief::BriefRecord {
            brief: owned,
            role: "coder".into(),
            base: "abc1234".into(),
            seq: 1,
            ..brief::BriefRecord::default()
        },
    );
    brief::parse(
        &json!({"work_item": "W1", "kind": "review", "goal": "Review W1."}),
        "reviewer",
    )
    .unwrap()
}

#[test]
fn review_brief_without_cwd_gets_the_coders_worktree_and_diff() {
    let tmp = tempfile::tempdir().unwrap();
    let c = ctx(tmp.path());
    let mut b = review_setup(&c, "/wt/w1");
    let got = agents::review_cwd(
        &c.session_dir,
        &c.cwd,
        "orchestrator",
        true,
        None,
        Some(&mut b),
    );
    assert_eq!(got, Ok(Some("/wt/w1".to_string())));
    assert!(
        b.context
            .contains(&"Run every command with cwd = /wt/w1".to_string()),
        "{:?}",
        b.context
    );
    assert!(
        b.context
            .contains(&"Diff to review: `git diff abc1234..HEAD`".to_string()),
        "{:?}",
        b.context
    );
}

#[test]
fn review_brief_does_not_duplicate_context_lines() {
    let tmp = tempfile::tempdir().unwrap();
    let c = ctx(tmp.path());
    let mut b = review_setup(&c, "/wt/w1");
    for _ in 0..2 {
        agents::review_cwd(
            &c.session_dir,
            &c.cwd,
            "orchestrator",
            true,
            None,
            Some(&mut b),
        )
        .unwrap();
    }
    assert_eq!(b.context.len(), 2, "{:?}", b.context);
}

#[test]
fn review_brief_diff_base_is_the_merge_base_not_the_previous_report_head() {
    let tmp = tempfile::tempdir().unwrap();
    let git = |dir: &Path, args: &[&str]| {
        let o = std::process::Command::new("git")
            .current_dir(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
            .args(args)
            .output()
            .unwrap();
        assert!(
            o.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&o.stderr)
        );
        String::from_utf8_lossy(&o.stdout).trim().to_string()
    };
    let parent = tmp.path().join("repo");
    std::fs::create_dir_all(&parent).unwrap();
    git(&parent, &["init", "-q"]);
    git(&parent, &["commit", "-q", "--allow-empty", "-m", "a"]);
    let first = git(&parent, &["rev-parse", "HEAD"]);
    let wt = tmp.path().join("wt");
    git(
        tmp.path(),
        &[
            "clone",
            "-q",
            parent.to_str().unwrap(),
            wt.to_str().unwrap(),
        ],
    );
    git(&wt, &["commit", "-q", "--allow-empty", "-m", "b"]);
    let c = ctx(tmp.path());
    // the record's base stands for a previous report_head after a revision
    let mut b = review_setup(&c, wt.to_str().unwrap());
    let rec_dir = agents::agents_dir(&c.session_dir).join("coder-1");
    let mut rec = harness::brief::read_record(&rec_dir).unwrap();
    rec.base = git(&wt, &["rev-parse", "HEAD"]);
    harness::brief::write_record(&rec_dir, &rec);
    agents::review_cwd(
        &c.session_dir,
        &parent,
        "orchestrator",
        true,
        None,
        Some(&mut b),
    )
    .unwrap();
    assert!(
        b.context
            .contains(&format!("Diff to review: `git diff {first}..HEAD`")),
        "{:?}",
        b.context
    );
}

#[test]
fn review_brief_with_another_cwd_is_refused_naming_the_right_path() {
    let tmp = tempfile::tempdir().unwrap();
    let c = ctx(tmp.path());
    let mut b = review_setup(&c, "/wt/w1");
    let err = agents::review_cwd(
        &c.session_dir,
        &c.cwd,
        "orchestrator",
        true,
        Some("/wt/other"),
        Some(&mut b),
    )
    .unwrap_err();
    assert!(err.contains("/wt/w1"), "{err}");
    // A non-review brief is left alone.
    let mut other = b.clone();
    other.kind = "new".into();
    let got = agents::review_cwd(
        &c.session_dir,
        &c.cwd,
        "orchestrator",
        true,
        Some("/wt/other"),
        Some(&mut other),
    );
    assert_eq!(got, Ok(None));
}

fn error_text(out: &str) -> String {
    serde_json::from_str::<Value>(out).unwrap_or_else(|_| panic!("not json: {out}"))["errorMessage"]
        .as_str()
        .unwrap_or_else(|| panic!("not an error: {out}"))
        .to_owned()
}

/// Waits for a background agent result of `out` (a `{taskId}` JSON).
async fn wait_task(out: &str) {
    let run: Value = serde_json::from_str(out).unwrap_or_else(|_| panic!("not json: {out}"));
    let id = run["taskId"]
        .as_str()
        .unwrap_or_else(|| panic!("no task: {out}"));
    harness::tools::background::global()
        .output(id, std::time::Duration::from_secs(30))
        .await
        .unwrap();
}

/// Design thread-settings P6: in place a bare editing child runs in the parent's tree (even on
/// `main`), and `cwd: "new"` or any dir is refused `[guard: workspace]` with nothing started.
#[tokio::test]
async fn in_place_bare_editing_child_is_allowed_and_cwd_new_is_refused() {
    let tmp = tempfile::tempdir().unwrap();
    repo_and_worktree(tmp.path());
    let c = ctx(tmp.path());
    let _ip = crate::in_place_seam();
    for cwd in ["new", "wt/2026-11-16-120000"] {
        let out = AgentTool
            .call(
                json!({"description": "d", "prompt": "p", "name": "ip-cwd", "cwd": cwd}),
                &c,
            )
            .await
            .unwrap();
        let why = error_text(&out);
        assert!(why.contains("works in place"), "{why}");
        assert!(why.ends_with("[guard: workspace]"), "{why}");
        assert!(!agents::agents_dir(&c.session_dir).join("ip-cwd").exists());
    }
    let out = AgentTool
        .call(
            json!({"description": "d", "prompt": "p", "name": "ip-bare", "run_in_background": true}),
            &c,
        )
        .await
        .unwrap();
    let run: Value = serde_json::from_str(&out).unwrap_or_else(|_| panic!("not json: {out}"));
    assert_eq!(
        std::fs::canonicalize(run["cwd"].as_str().unwrap()).unwrap(),
        std::fs::canonicalize(&c.cwd).unwrap(),
        "{out}"
    );
    // The spawn snapshot is the child's base tree.
    assert!(
        harness::tools::notebook::agent_base_tree(&c.session_dir, "ip-bare").is_some(),
        "{out}"
    );
    wait_task(&out).await;
    // The finished child no longer holds the lock.
    assert_eq!(harness::tools::editor_lock::holder(&c.session_dir), None);
}

/// Design feedback-1210b D5: in place a revision (`send_message`) takes a fresh tree snapshot as
/// the child's base, so paths another item changed since the first spawn are not its diff.
#[tokio::test]
async fn in_place_revision_refreshes_the_childs_base_tree() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = repo_and_worktree(tmp.path());
    let _ = repo;
    let c = ctx(tmp.path());
    let _ip = crate::in_place_seam();
    meta(&c.session_dir, "ip-rev", "");
    harness::tools::notebook::on_spawn(
        &c.session_dir,
        "orchestrator",
        &harness::tools::notebook::Spawn {
            name: "ip-rev".into(),
            role: "coder".into(),
            ..Default::default()
        },
    );
    let old = common::process::snapshot_tree(&c.cwd).unwrap();
    harness::tools::notebook::set_base_tree(&c.session_dir, "ip-rev", &old);
    // Another item's change lands (staged) between the spawn and the revision.
    std::fs::write(c.cwd.join("other.txt"), "o\n").unwrap();
    git(&c.cwd, &["add", "other.txt"]);
    let out = SendMessage
        .call(
            json!({"to": "ip-rev", "message": "again", "run_in_background": true}),
            &c,
        )
        .await
        .unwrap();
    wait_task(&out).await;
    let now = harness::tools::notebook::agent_base_tree(&c.session_dir, "ip-rev").unwrap();
    assert_ne!(now, old, "base kept the first spawn's snapshot: {out}");
}

/// P4: while an editor holds the lock a second editing child is refused in the foreground and
/// the background, naming the holder; a read-only child still starts.
#[tokio::test]
async fn editor_lock_refuses_a_second_editor_fg_and_bg_but_not_a_reader() {
    let tmp = tempfile::tempdir().unwrap();
    repo_and_worktree(tmp.path());
    let c = ctx(tmp.path());
    let _ip = crate::in_place_seam();
    let held = harness::tools::editor_lock::take(&c.session_dir, &c.cwd, "coder-1").unwrap();
    for bg in [false, true] {
        let out = AgentTool
            .call(
                json!({"description": "d", "prompt": "p", "name": "el-two", "run_in_background": bg}),
                &c,
            )
            .await
            .unwrap();
        let why = error_text(&out);
        assert!(why.contains("editor `coder-1`"), "{why}");
        assert!(why.contains("wait with task_output"), "{why}");
        assert!(why.ends_with("[guard: workspace]"), "{why}");
        assert!(!agents::agents_dir(&c.session_dir).join("el-two").exists());
    }
    let out = AgentTool
        .call(
            json!({"description": "d", "prompt": "p", "name": "el-reader", "read_only": true, "run_in_background": true}),
            &c,
        )
        .await
        .unwrap();
    assert!(out.contains("taskId"), "a reader starts: {out}");
    wait_task(&out).await;
    assert_eq!(
        harness::tools::editor_lock::holder(&c.session_dir).as_deref(),
        Some("coder-1"),
        "a reader never takes the lock"
    );
    drop(held);
    assert_eq!(harness::tools::editor_lock::holder(&c.session_dir), None);
}

/// P4: a killed editor's task frees the lock at once, before its guard drops.
#[tokio::test]
async fn editor_lock_is_released_after_kill() {
    let tmp = tempfile::tempdir().unwrap();
    repo_and_worktree(tmp.path());
    let c = ctx(tmp.path());
    let guard = harness::tools::editor_lock::take(&c.session_dir, &c.cwd, "el-killed").unwrap();
    let (program, args) = if cfg!(windows) {
        (
            "powershell",
            ["-NoProfile", "-Command", "Start-Sleep 30"].as_slice(),
        )
    } else {
        ("sh", ["-c", "sleep 30"].as_slice())
    };
    let child = tokio::process::Command::new(program)
        .args(args)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let registry = harness::tools::background::global();
    let id = registry.adopt(
        "agent el-killed",
        child,
        Some(harness::tools::background::AgentTask {
            name: "el-killed".into(),
            session_file: tmp.path().join("main.json"),
            events_file: tmp.path().join("events.jsonl"),
            notebook: None,
            brief: None,
        }),
    );
    guard.started();
    assert_eq!(
        harness::tools::editor_lock::holder(&c.session_dir).as_deref(),
        Some("el-killed")
    );
    registry.stop(&id).await.unwrap();
    assert_eq!(
        harness::tools::editor_lock::holder(&c.session_dir),
        None,
        "killed: free"
    );
    drop(guard);
    assert!(
        harness::tools::editor_lock::take(&c.session_dir, &c.cwd, "next").is_ok(),
        "a new editor may start"
    );
}

/// P4: the advisory file drops rows whose pid is gone, names live editors of other threads and
/// never refuses; the release removes this editor's row.
#[tokio::test]
async fn editor_lock_advisory_file_drops_stale_rows_and_never_refuses() {
    use harness::tools::editor_lock::{self, Row};
    let tmp = tempfile::tempdir().unwrap();
    repo_and_worktree(tmp.path());
    let c = ctx(tmp.path());
    let path = editor_lock::advisory_path(&c.cwd).unwrap();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let row = |session: &str, pid: u32| Row {
        thread: "t".into(),
        session: session.into(),
        agent: "other".into(),
        pid,
        since: "2026-12-07T00:00:00Z".into(),
    };
    // A dead pid (no process has an id this high) and a live editor of another thread.
    let stale = row("/s/stale", 0x7fff_fff0);
    let live = row("/s/other", std::process::id());
    std::fs::write(
        &path,
        serde_json::to_vec(&vec![stale.clone(), live.clone()]).unwrap(),
    )
    .unwrap();
    let guard = editor_lock::take(&c.session_dir, &c.cwd, "coder-9").expect("never refuses");
    let rows = editor_lock::live_rows(&path);
    assert!(rows.contains(&live), "{rows:?}");
    assert!(rows.iter().any(|r| r.agent == "coder-9"), "{rows:?}");
    if cfg!(windows) {
        let raw: Vec<Row> = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert!(!raw.contains(&stale), "stale row dropped: {raw:?}");
    }
    drop(guard);
    let rows = editor_lock::live_rows(&path);
    assert!(!rows.iter().any(|r| r.agent == "coder-9"), "{rows:?}");
    assert!(rows.contains(&live), "{rows:?}");
    // An unreadable advisory path (a dir) is logged, the lock still taken.
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir_all(&path).unwrap();
    assert!(editor_lock::take(&c.session_dir, &c.cwd, "coder-10").is_ok());
}

/// P4/P8: an in-place editing spawn names live editors of other sessions from the advisory file
/// in a one-line notice; a row of this session or of a dead pid adds none; nothing is refused.
#[tokio::test]
async fn in_place_spawn_notice_names_other_live_editors() {
    use harness::tools::editor_lock::{self, Row};
    let tmp = tempfile::tempdir().unwrap();
    repo_and_worktree(tmp.path());
    let c = ctx(tmp.path());
    let _ip = crate::in_place_seam();
    let path = editor_lock::advisory_path(&c.cwd).unwrap();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let row = |session: String, agent: &str, pid: u32| Row {
        thread: "TH02".into(),
        session,
        agent: agent.into(),
        pid,
        since: "2026-12-07T00:00:00Z".into(),
    };
    let own = c.session_dir.display().to_string();
    let mut rows = vec![row(own, "mine", std::process::id())];
    if cfg!(windows) {
        // Pid liveness is only checked where a process census exists.
        rows.push(row("/s/dead".into(), "ghost", 0x7fff_fff0));
    }
    std::fs::write(&path, serde_json::to_vec(&rows).unwrap()).unwrap();
    let spawn = |name: &'static str| {
        let c = &c;
        async move {
            let out = AgentTool
                .call(
                    json!({"description": "d", "prompt": "p", "name": name, "run_in_background": true}),
                    c,
                )
                .await
                .unwrap();
            let task = out.split("\nOther live editors").next().unwrap().to_owned();
            wait_task(&task).await;
            out
        }
    };
    let out = spawn("ip-n1").await;
    assert!(!out.contains("Other live editors"), "{out}");
    rows.push(row("/s/other".into(), "coder-7", std::process::id()));
    std::fs::write(&path, serde_json::to_vec(&rows).unwrap()).unwrap();
    let out = spawn("ip-n2").await;
    assert!(
        out.contains("Other live editors on this checkout: coder-7 (thread TH02, since 2026-12-07T00:00:00Z). They may change files you touch: check git status before and after."),
        "{out}"
    );
    assert!(!out.contains("ghost") && !out.contains("mine"), "{out}");
}

/// P1: in place the parent's own file write is refused while an editor runs, and allowed after.
#[tokio::test]
async fn in_place_parent_file_write_is_refused_while_an_editor_runs() {
    use harness::tools::edit::WriteFile;
    let tmp = tempfile::tempdir().unwrap();
    repo_and_worktree(tmp.path());
    let c = ctx(tmp.path());
    let _ip = crate::in_place_seam();
    let guard = harness::tools::editor_lock::take(&c.session_dir, &c.cwd, "coder-1").unwrap();
    let out = WriteFile
        .call(json!({"path": "notes.md", "content": "x"}), &c)
        .await
        .unwrap();
    assert!(out.contains("[guard: workspace]"), "{out}");
    assert!(out.contains("editor `coder-1`"), "{out}");
    assert!(!c.cwd.join("notes.md").exists());
    drop(guard);
    let out = WriteFile
        .call(json!({"path": "notes.md", "content": "x"}), &c)
        .await
        .unwrap();
    assert!(!out.contains("errorMessage"), "{out}");
    assert!(c.cwd.join("notes.md").exists());
}

/// P3: in place a review brief runs in the parent's tree and diffs the coder's spawn snapshot.
#[test]
fn in_place_review_brief_carries_the_tree_base() {
    let tmp = tempfile::tempdir().unwrap();
    let c = ctx(tmp.path());
    let mut b = review_setup(&c, "");
    harness::tools::notebook::set_base_tree(&c.session_dir, "coder-1", "feedc0de");
    let _ip = crate::in_place_seam();
    let got = agents::review_cwd(
        &c.session_dir,
        &c.cwd,
        "orchestrator",
        true,
        None,
        Some(&mut b),
    );
    let cwd = c.cwd.to_string_lossy().into_owned();
    assert_eq!(got, Ok(Some(cwd.clone())));
    assert!(
        b.context
            .contains(&format!("Run every command with cwd = {cwd}")),
        "{:?}",
        b.context
    );
    assert!(
        b.context
            .iter()
            .any(|l| l.starts_with("Diff to review: `git diff feedc0de`")),
        "{:?}",
        b.context
    );
}
