//! Live smoke S11.8 (docs/smoke-checks.md, docs/harness.md#sub-agents): the real
//! `saengharness harness run` binary against a local scripted OpenAI-compatible provider. The parent
//! starts agent `w1` (foreground: a real child harness on the same provider answers `CHILD-1`),
//! sends it a follow-up (`send_message` resumes the child's session: `CHILD-2`), lists agents,
//! then answers. The child's `--events-file` feed (`agents/w1/events.jsonl`) ends in the
//! parent's `agent_exit` line, which the bot's sub-agent card scan reads as done
//! (docs/progress.md#sub-agent-cards). A second run sets `SAENGHARNESS_AGENT_PROFILES` +
//! `SAENGHARNESS_AGENT_PARENT_PROFILE`: a child naming `profile: "cc"` runs that profile. Requests
//! arrive in order because a foreground child blocks the parent.
//! Run: `cargo test --test all smoke_harness_agents:: -- --ignored --nocapture`.

use std::process::{Command, Stdio};
use std::time::Instant;

use serde_json::{Value, json};

use crate::smoke_harness_background::{call, scripted_provider, tool_result};

fn tool_names(body: &Value) -> Vec<String> {
    body["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["function"]["name"].as_str().map(str::to_string))
        .collect()
}

/// The system message a request carried.
fn system_text(body: &Value) -> String {
    body["messages"][0]["content"]
        .as_str()
        .unwrap_or_default()
        .to_string()
}

/// One tool's JSON schema in a request.
fn tool_schema(body: &Value, name: &str) -> Value {
    body["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["function"]["name"] == name)
        .map(|t| t["function"].clone())
        .unwrap_or_else(|| panic!("no {name} tool in {body}"))
}

/// `saengharness harness run --json` of a parent turn on `base` in `dir` (no `!browser` marker env).
fn parent_run(base: &str, dir: &str, prompt: &str) -> std::process::Output {
    parent_run_with(base, dir, prompt, &[])
}

/// [`parent_run`] with extra env: what the bot's `harness_turn` sets on a real turn.
fn parent_run_with(
    base: &str,
    dir: &str,
    prompt: &str,
    extra: &[(&str, String)],
) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_saengharness"))
        .args([
            "harness",
            "run",
            "--headless",
            "--json",
            "--session-id",
            "lead",
            "--session-dir",
            dir,
            "--cwd",
            dir,
            "--model",
            "scripted-model",
            "--prompt",
            prompt,
        ])
        .envs(bot::harness::profile_env(base, Some("x"), None))
        .envs(extra.iter().map(|(k, v)| (k.to_string(), v.clone())))
        .env_remove("SAENGHARNESS_AGENT_DEPTH")
        .env_remove("SAENGHARNESS_AGENT_PROFILES")
        .env_remove("SAENGHARNESS_UNLOCKED_TOOLS")
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

#[test]
#[ignore = "live: real saengharness binary spawning a child harness; run with --ignored"]
fn a_parent_turn_runs_and_messages_a_sub_agent() {
    let tmp = tempfile::tempdir().unwrap();
    let (base, bodies) = scripted_provider(vec![
        json!({"tool_calls": [call("p1", "agent", json!({"description": "say hi", "prompt": "Reply CHILD-1", "name": "w1"}))]}),
        json!({"content": "CHILD-1"}),
        json!({"tool_calls": [call("p2", "send_message", json!({"to": "w1", "message": "Reply CHILD-2"}))]}),
        json!({"content": "CHILD-2"}),
        // 2026-11-15: Gemini's list request `{"to": ""}` lists instead of `expected string, received string`.
        json!({"tool_calls": [call("p3", "send_message", json!({"to": ""}))]}),
        json!({"content": "AGENTS-OK"}),
    ]);
    let dir = tmp.path().to_string_lossy().into_owned();
    let started = Instant::now();
    let out = Command::new(env!("CARGO_BIN_EXE_saengharness"))
        .args([
            "harness",
            "run",
            "--headless",
            "--json",
            "--session-id",
            "lead",
            "--session-dir",
            dir.as_str(),
            "--cwd",
            dir.as_str(),
            "--model",
            "scripted-model",
            "--prompt",
            "use a sub-agent",
        ])
        .envs(bot::harness::profile_env(&base, Some("x"), None))
        .env_remove("SAENGHARNESS_AGENT_DEPTH")
        .env_remove("SAENGHARNESS_AGENT_PROFILES")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let ms = started.elapsed().as_millis();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{stdout}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(stdout.contains("AGENTS-OK"), "{stdout}");

    let bodies = bodies.lock().unwrap().clone();
    assert_eq!(bodies.len(), 6, "{bodies:#?}");
    let listed = tool_result(&bodies, "p3");
    assert_eq!(listed["agents"][0]["name"], "w1", "{listed}");
    let first = tool_result(&bodies, "p1");
    assert_eq!(first["status"], "completed", "{first}");
    assert_eq!(first["result"], "CHILD-1");
    let second = tool_result(&bodies, "p2");
    assert_eq!(second["result"], "CHILD-2", "{second}");

    // The parent offers the agent tools; the child (request 2) gets none of them.
    assert!(tool_names(&bodies[0]).contains(&"agent".to_string()));
    let child_tools = tool_names(&bodies[1]);
    assert!(
        !child_tools
            .iter()
            .any(|n| n == "agent" || n == "send_message"),
        "{child_tools:?}"
    );
    assert_eq!(bodies[1]["model"], "scripted-model");
    // send_message resumed the child's session: request 4 carries the first exchange.
    let resumed = bodies[3]["messages"].to_string();
    assert!(
        resumed.contains("Reply CHILD-1") && resumed.contains("CHILD-1"),
        "{resumed}"
    );
    let session = tmp.path().join("agents").join("w1").join("main.json");
    assert!(
        session.is_file(),
        "no child session at {}",
        session.display()
    );
    // The --events-file feed: the second (send_message) run's events, closed by the parent.
    let events =
        std::fs::read_to_string(tmp.path().join("agents").join("w1").join("events.jsonl")).unwrap();
    assert!(events.contains(r#""type":"start""#), "{events}");
    assert_eq!(
        events.lines().last(),
        Some(r#"{"type":"agent_exit","code":0,"killed":false}"#),
        "{events}"
    );
    let scans = bot::live_progress::sub_agents::scan(&tmp.path().join("agents"));
    assert_eq!(scans.len(), 1, "{scans:?}");
    assert_eq!(scans[0].name, "w1");
    assert_eq!(
        scans[0].outcome,
        Some(bot::live_progress::sub_agents::Outcome::Done)
    );

    // A base3 (non-orchestrator) parent names `profile: "cc"`: the child runs that offered
    // profile (SAENGHARNESS_AGENT_PROFILES) at its model and env, beside the parent profile
    // (SAENGHARNESS_AGENT_PARENT_PROFILE); the parent's own requests keep the parent model. A call
    // with no `profile` runs the baseline (the parent's model) since W2.
    // A fresh session dir: the w1 folder from run 1 must not refuse the call.
    let tmp2 = tempfile::tempdir().unwrap();
    let (base2, bodies2) = scripted_provider(vec![
        json!({"tool_calls": [call("p1", "agent", json!({"description": "say hi", "prompt": "Reply CHILD-1", "name": "w1", "profile": "cc"}))]}),
        json!({"content": "CHILD-1"}),
        json!({"tool_calls": [call("p2", "send_message", json!({"to": "w1", "message": "Reply CHILD-2"}))]}),
        json!({"content": "CHILD-2"}),
        json!({"content": "AGENTS-OK"}),
    ]);
    let profiles = bot::harness::agent_profiles_env(&[bot::harness::ProfileRow {
        name: "cc".to_string(),
        model: "cc-model".to_string(),
        env: bot::harness::profile_env(&base2, Some("x"), None),
        provider: "cc".to_string(),
        display: "cc-model".to_string(),
        tier: None,
        efforts: Vec::new(),
    }]);
    let dir2 = tmp2.path().to_string_lossy().into_owned();
    let out = Command::new(env!("CARGO_BIN_EXE_saengharness"))
        .args([
            "harness",
            "run",
            "--headless",
            "--json",
            "--session-id",
            "lead",
            "--session-dir",
            dir2.as_str(),
            "--cwd",
            dir2.as_str(),
            "--model",
            "scripted-model",
            "--prompt",
            "use a sub-agent",
        ])
        .envs(bot::harness::profile_env(&base2, Some("x"), None))
        .env(bot::harness::AGENT_PROFILES_ENV, profiles.1)
        .env(bot::harness::AGENT_PARENT_PROFILE_ENV, "cc")
        .env_remove("SAENGHARNESS_AGENT_DEPTH")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{stdout}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let bodies2 = bodies2.lock().unwrap().clone();
    assert_eq!(bodies2.len(), 5, "{bodies2:#?}");
    assert_eq!(bodies2[0]["model"], "scripted-model");
    assert_eq!(
        bodies2[1]["model"], "cc-model",
        "the child runs the named offered profile"
    );
    assert_eq!(bodies2[3]["model"], "cc-model", "the resume keeps it");
    assert_eq!(tool_result(&bodies2, "p1")["result"], "CHILD-1");
    println!("parent turn with 2 child runs + the named-profile run: {ms} ms",);
}

/// S11.94 (owner bug 2026-11-01, thread TH03): the real parent harness calls
/// `agent {agent: "browser"}` (what `!browser` asks for); the spawned child (depth 1, as in
/// production) must offer the model `browser` + `browser_setup`, not only `read_url`.
/// Owner 2026-11-15 (gate B, Antigravity `/browser`): that child, spawned on the main
/// agent's own (no `!browser` marker env), runs the browser-agent system prompt and offers every
/// browser action; the parent's own tool set stays without `browser`.
#[test]
#[ignore = "live: real saengharness binary spawning a browser sub-agent; run with --ignored"]
fn a_browser_sub_agent_spawned_by_the_parent_gets_the_browser_tool() {
    let tmp = tempfile::tempdir().unwrap();
    let (base, bodies) = scripted_provider(vec![
        json!({"tool_calls": [call("p1", "agent", json!({"description": "browse", "prompt": "Reply BROWSER-1", "agent": "browser"}))]}),
        json!({"content": "BROWSER-1"}),
        json!({"content": "PARENT-OK"}),
    ]);
    let dir = tmp.path().to_string_lossy().into_owned();
    let started = Instant::now();
    let out = parent_run(&base, &dir, "use the browser agent");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{stdout}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(stdout.contains("PARENT-OK"), "{stdout}");
    let bodies = bodies.lock().unwrap().clone();
    assert_eq!(bodies.len(), 3, "{bodies:#?}");
    let parent_tools = tool_names(&bodies[0]);
    let child_tools = tool_names(&bodies[1]);
    println!(
        "--- {} ms\nparent: {parent_tools:?}\nchild: {child_tools:?}",
        started.elapsed().as_millis()
    );
    assert!(
        !parent_tools.contains(&"browser".to_string()),
        "{parent_tools:?}"
    );
    assert!(
        child_tools.contains(&"browser".to_string()),
        "{child_tools:?}"
    );
    assert!(
        child_tools.contains(&"browser_setup".to_string()),
        "{child_tools:?}"
    );
    assert!(
        !child_tools.contains(&"agent".to_string()),
        "{child_tools:?}"
    );
    // Owner 2026-11-15: no ask_user in the browser child (its question is its final answer);
    // the parent keeps it.
    assert!(
        !child_tools.contains(&"ask_user".to_string()),
        "{child_tools:?}"
    );
    assert!(
        parent_tools.contains(&"ask_user".to_string()),
        "{parent_tools:?}"
    );
    assert_eq!(tool_result(&bodies, "p1")["result"], "BROWSER-1");

    // The prompts each side got: the coding agent recommends the owner's commands; the browser
    // child is a browser agent that returns its questions instead of calling ask_user.
    let parent_system = system_text(&bodies[0]);
    let child_system = system_text(&bodies[1]);
    // Owner 2026-11-21: the followups bullet asks for steps that can run in parallel and names
    // the `agent` tool; the real parent prompt must carry both (wording since `64118a1`,
    // 2026-11-24: "each must start without the others ... one `agent` tool sub-agent").
    assert!(
        parent_system.contains("each must start without the others")
            && parent_system.contains("`agent` tool"),
        "followups bullet lost its parallel guidance: {parent_system}"
    );
    assert!(
        parent_system.starts_with("You are the coding agent behind Saengharness.")
            && parent_system.contains("`!goal set <objective>`")
            && parent_system.contains("`!browser <task>`"),
        "{parent_system}"
    );
    assert!(
        child_system.starts_with("You are a browser agent")
            && child_system.contains("stop and make the question your final answer")
            && !child_system.contains("ask_user")
            && !child_system.contains("# Working with the user")
            && !child_system.contains("`!goal set"),
        "{child_system}"
    );
    // Every action without SAENGHARNESS_BROWSER_FULL (the gate is gone).
    let actions =
        tool_schema(&bodies[1], "browser")["parameters"]["properties"]["action"]["enum"].clone();
    for action in [
        "open", "snapshot", "click", "wait_for", "scroll", "click_at", "refresh", "close",
    ] {
        assert!(
            actions.as_array().unwrap().iter().any(|a| a == action),
            "{action} missing: {actions}"
        );
    }
    // The parent's agent tool carries the delegation rules.
    let agent_arg =
        tool_schema(&bodies[0], "agent")["parameters"]["properties"]["agent"]["description"]
            .as_str()
            .unwrap()
            .to_string();
    assert!(
        agent_arg.contains("when its answer is a question, ask the user with ask_user"),
        "{agent_arg}"
    );
    println!(
        "child system prompt {} chars, {} browser actions, child tools {}, parent tools {}",
        child_system.len(),
        actions.as_array().unwrap().len(),
        child_tools.len(),
        parent_tools.len()
    );
}

/// S11.173 (owner 2026-11-15, gate B: a browser child's question reaches the owner, prompt rules
/// only): a real parent `harness run` on a scripted provider starts agent `browser`; the child
/// returns its question as its final answer (no ask_user in the child); the parent calls
/// `ask_user` itself, and that event is on the TOP-LEVEL stdout, where the bot reads ask events
/// for the owner's card (`harness_turn::harness_after`). The owner's answer arrives as the next
/// parent turn (a second run of the same session), whose `send_message` resumes the same child:
/// same folder, its first exchange in the resumed request, and no second browser agent.
#[test]
#[ignore = "live: real saengharness binary, a browser sub-agent paused and resumed; run with --ignored"]
fn a_paused_browser_agent_question_reaches_the_owner_and_resumes_the_same_agent() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_string_lossy().into_owned();
    let question =
        "NEED-CHOICE: the page offers size S, M or L and the task named none. Which size?";
    let started = Instant::now();
    let (base, bodies) = scripted_provider(vec![
        json!({"tool_calls": [call("p1", "agent", json!({"description": "shop", "prompt": "Add the shirt to the cart; return once it is in the cart", "agent": "browser", "name": "shop"}))]}),
        json!({"content": question}),
        json!({"tool_calls": [call("p2", "ask_user", json!({"questions": [{"question": "Which shirt size?", "header": "Size", "options": [{"label": "S"}, {"label": "M"}, {"label": "L"}]}]}))]}),
        json!({"content": "Asked the owner which size."}),
    ]);
    let out = parent_run(
        &base,
        &dir,
        "!browser-style task: add the shirt to the cart",
    );
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    assert_eq!(
        out.status.code(),
        Some(0),
        "{stdout}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let bodies = bodies.lock().unwrap().clone();
    assert_eq!(bodies.len(), 4, "{bodies:#?}");
    // The child's answer is its question, handed back as the agent tool's result.
    let first = tool_result(&bodies, "p1");
    assert_eq!(first["status"], "completed", "{first}");
    assert_eq!(first["result"], question);
    // The child ran as a browser agent and never offered the owner-facing appendix.
    assert!(
        system_text(&bodies[1]).starts_with("You are a browser agent"),
        "{}",
        system_text(&bodies[1])
    );
    // The parent's ask is on the top-level stdout: what the bot turns into the owner's card.
    let asks = bot::harness::ask_events(&stdout);
    assert_eq!(asks.len(), 1, "{stdout}");
    assert_eq!(asks[0]["questions"][0]["question"], "Which shirt size?");
    // The child's own events hold no ask (it returned the question instead).
    let child_events =
        std::fs::read_to_string(tmp.path().join("agents").join("shop").join("events.jsonl"))
            .unwrap();
    assert!(!child_events.contains("\"ask_user\""), "{child_events}");

    // The owner's answer is the next parent turn: send_message resumes the same child.
    let (base2, bodies2) = scripted_provider(vec![
        json!({"tool_calls": [call("q1", "send_message", json!({"to": "shop", "message": "The owner picked size M."}))]}),
        json!({"content": "ADDED size M to the cart."}),
        json!({"tool_calls": [call("q2", "send_message", json!({}))]}),
        json!({"content": "PARENT-DONE"}),
    ]);
    let out = parent_run(&base2, &dir, "M");
    let stdout2 = String::from_utf8_lossy(&out.stdout).into_owned();
    assert_eq!(
        out.status.code(),
        Some(0),
        "{stdout2}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(stdout2.contains("PARENT-DONE"), "{stdout2}");
    let bodies2 = bodies2.lock().unwrap().clone();
    assert_eq!(bodies2.len(), 4, "{bodies2:#?}");
    let resumed = tool_result(&bodies2, "q1");
    assert_eq!(resumed["result"], "ADDED size M to the cart.", "{resumed}");
    // The resumed child request carries its first exchange: same session, same agent.
    let history = bodies2[1]["messages"].to_string();
    assert!(
        history.contains("Add the shirt to the cart")
            && history.contains("NEED-CHOICE")
            && history.contains("The owner picked size M."),
        "{history}"
    );
    let listed = tool_result(&bodies2, "q2");
    let agents = listed["agents"].as_array().unwrap();
    assert_eq!(agents.len(), 1, "one browser agent, not a second: {listed}");
    assert_eq!(agents[0]["name"], "shop");
    println!(
        "pause -> owner ask -> resume of the same agent: {} ms",
        started.elapsed().as_millis()
    );
}

/// S11.201 (owner 2026-11-21): the owner rules reach a sub-agent. The turn writes them beside
/// the session (`Rules::write_payload`, the bot's own code) and names that file in
/// `SAENGHARNESS_BACKEND_RULES_FILE`, exactly as `harness_turn` does; a real parent `harness run`
/// starts a child, and the child's request carries the payload in its SYSTEM prompt (its first
/// message is the task only) plus the docs-first rule. The parent's prompt stays as it was: its
/// rules arrive in the thread's first message, never per turn. Owner 2026-11-23: the payload is
/// the sub-agent's own `sub_agent_rules.md`; a line only the main thread's file holds must not
/// reach the child.
#[test]
#[ignore = "live: real saengharness binary spawning a child harness; run with --ignored"]
fn the_owner_rules_reach_the_childs_system_prompt() {
    use bot::session::rules::{BACKEND_RULES, Rules, SUB_AGENT_FILE, SUB_AGENT_RULES};

    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_string_lossy().into_owned();
    let rules = Rules::new(
        tmp.path().to_path_buf(),
        tmp.path().join("home"),
        false,
        BACKEND_RULES,
        "",
    )
    .with_sub_agent(SUB_AGENT_RULES);
    let rules_file = tmp.path().join(SUB_AGENT_FILE);
    assert!(
        rules.write_payload(&rules_file).expect("write the payload"),
        "the shipped payload is empty"
    );
    let (base, bodies) = scripted_provider(vec![
        json!({"tool_calls": [call("p1", "agent", json!({"description": "say hi", "prompt": "Reply CHILD-1", "name": "w1"}))]}),
        json!({"content": "CHILD-1"}),
        json!({"content": "PARENT-OK"}),
    ]);
    let env = [(
        bot::harness::BACKEND_RULES_FILE_ENV,
        rules_file.to_string_lossy().into_owned(),
    )];
    let started = Instant::now();
    let out = parent_run_with(&base, &dir, "use a sub-agent", &env);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{stdout}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(stdout.contains("PARENT-OK"), "{stdout}");
    let bodies = bodies.lock().unwrap().clone();
    assert_eq!(bodies.len(), 3, "{bodies:#?}");
    assert_eq!(tool_result(&bodies, "p1")["result"], "CHILD-1");
    let parent = system_text(&bodies[0]);
    let child = system_text(&bodies[1]);
    // A line only the shipped sub-agent payload holds, its fence label, and the docs-first rule.
    for expected in [
        "Never bypass a hook",
        "## Report to your caller",
        "```sub_agent_rules.md",
        "Before you edit a file in a repository, read that repository's root `README.md`, `AGENTS.md` and `CLAUDE.md`",
    ] {
        assert!(
            child.contains(expected),
            "child prompt lost {expected:?}:\n{child}"
        );
    }
    // The payload sits in the child's SYSTEM message only (messages[0], as every backend
    // gets the prompt): the task it was handed holds no copy, so it never repeats per message.
    assert_eq!(
        bodies[1].to_string().matches("Never bypass a hook").count(),
        1,
        "{}",
        bodies[1]
    );
    // Main-thread-only text (`backend_rules.md`) never reaches the child.
    for leaked in ["Multi-item requests", "DEFAULT_SKILLS", "always Thai"] {
        assert!(
            !child.contains(leaked),
            "main payload leaked {leaked:?}:\n{child}"
        );
    }
    let messages = bodies[1]["messages"].as_array().unwrap();
    let task = messages.last().unwrap()["content"].to_string();
    assert!(task.contains("Reply CHILD-1"), "{task}");
    assert!(!task.contains("Never bypass a hook"), "{task}");
    assert!(!parent.contains("Never bypass a hook"), "{parent}");
    assert!(
        !parent.contains("Before you edit a file in a repository"),
        "{parent}"
    );
    println!(
        "--- {} ms: child prompt {} chars with the owner payload + docs-first, parent {} chars without\n",
        started.elapsed().as_millis(),
        child.len(),
        parent.len()
    );
}
