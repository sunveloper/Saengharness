// From Codebuff (Apache-2.0), translated to Rust and modified; see docs/third-party-notices.md.
//! write_todos (with the to-do loop guard), skill and ask_user (ask_user per the headless
//! override). Rules: docs/harness.md#tools.

use std::collections::VecDeque;
use std::convert::Infallible;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Body;
use axum::extract::State;
use axum::http::header;
use axum::response::Response;
use axum::routing::post;
use common::llm::{ClientConfig, LlmClient, Message, ToolCall};
use futures_util::stream;
use harness::agent::{self, Host, Runner, Turn};
use harness::events::Event;
use harness::run::LlmRunner;
use harness::session::{Output, RunState};
use harness::tools::session_tools::{
    AskUser, FILE_EDIT_TOOLS_UNAVAILABLE_NOTE, SkillTool, TODO_LOOP_RECOVERY_MESSAGE,
    TODO_LOOP_STOP_MESSAGE, WRITE_TODOS_UNCHANGED_MESSAGE, WriteTodos, ask_user_event,
    latest_recorded_todo_list_key, todo_list_key, todo_loop_child_warning,
    todo_loop_recovery_message, trailing_identical_todo_calls, write_todos_unchanged_message,
};
use harness::tools::{Tool, ToolCtx, ToolError};
use serde_json::{Value, json};
use tokio::net::TcpListener;

const ASK_REPLY: &str = "The question was sent to the user through the host. End your turn now and wait — the user will answer in the next message.";

/// The ask_user tool result, fixed key order.
fn ask_out() -> String {
    format!(r#"{{"skipped":true,"message":{}}}"#, Value::from(ASK_REPLY))
}

fn ctx(cwd: &Path, session_dir: &Path) -> ToolCtx {
    ToolCtx {
        cwd: cwd.to_path_buf(),
        session_dir: session_dir.to_path_buf(),
        read_allow: vec![],
        read_allow_all: false,
    }
}

fn invalid(result: Result<String, ToolError>) -> String {
    match result {
        Err(ToolError::Invalid(text)) => text,
        other => panic!("expected Invalid, got {other:?}"),
    }
}

// ---- to-do loop helpers (todo-loop.test.ts) ----

fn todos(task: &str, completed: bool) -> String {
    json!({"todos": [{"task": task, "completed": completed}]}).to_string()
}

fn call(id: &str, name: &str, arguments: &str) -> ToolCall {
    ToolCall {
        id: id.into(),
        name: name.into(),
        arguments: arguments.into(),
    }
}

fn assistant(text: &str, reasoning: &str, calls: Vec<ToolCall>) -> Message {
    Message::Assistant {
        text: text.into(),
        reasoning: reasoning.into(),
        tool_calls: calls,
    }
}

fn result(id: &str) -> Message {
    Message::Tool {
        tool_call_id: id.into(),
        content: "{\"message\":\"Todos written\"}".into(),
    }
}

/// One write_todos call plus its result.
fn exchange(id: &str, arguments: &str) -> Vec<Message> {
    vec![
        assistant("", "", vec![call(id, "write_todos", arguments)]),
        result(id),
    ]
}

fn x() -> String {
    todos("x", false)
}

fn names(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

#[test]
fn todo_list_key_compares_task_and_status_only() {
    assert_eq!(
        todo_list_key(&json!({"todos": [{"completed": false, "task": "x"}]})).as_deref(),
        Some(r#"[["x",false]]"#)
    );
    assert_eq!(
        todo_list_key(&json!({"todos": "[{\"task\":\"x\",\"completed\":false}]"})).as_deref(),
        Some(r#"[["x",false]]"#)
    );
    assert_eq!(todo_list_key(&json!({"todos": [null]})), None);
    assert_eq!(todo_list_key(&json!({})), None);
}

#[test]
fn identical_exchanges_count_through_reasoning_prose_and_recovery() {
    let recovery = format!(
        "<system>{}</system>",
        todo_loop_recovery_message(&names(&["str_replace"]))
    );
    let mut history = vec![Message::User("plan it".into())];
    history.extend(exchange("a", &x()));
    history.push(assistant("", "thinking", vec![]));
    history.extend(exchange("b", &x()));
    history.push(assistant("Working on it.", "", vec![]));
    history.push(Message::User(recovery));
    history.extend(exchange("c", &x()));
    assert_eq!(trailing_identical_todo_calls(&history), 3);
}

#[test]
fn batched_calls_with_results_after_them_count_each() {
    let history = vec![
        Message::User("plan it".into()),
        assistant(
            "",
            "",
            vec![
                call("a", "write_todos", &x()),
                call("b", "write_todos", &x()),
            ],
        ),
        result("a"),
        result("b"),
    ];
    assert_eq!(trailing_identical_todo_calls(&history), 2);
}

#[test]
fn streak_resets_after_progress_or_noise() {
    let read = vec![
        assistant(
            "",
            "",
            vec![call("r", "read_files", r#"{"paths":["a.rs"]}"#)],
        ),
        Message::Tool {
            tool_call_id: "r".into(),
            content: "[]".into(),
        },
    ];
    let breakers: Vec<(&str, Vec<Message>)> = vec![
        ("user steering", vec![Message::User("do y instead".into())]),
        ("another tool", read),
        ("different task", exchange("d", &todos("y", false))),
        ("completion update", exchange("d", &todos("x", true))),
        ("malformed list", exchange("d", r#"{"todos":[null]}"#)),
        (
            "unmatched call",
            vec![assistant("", "", vec![call("d", "write_todos", &x())])],
        ),
    ];
    for (label, breaker) in breakers {
        let mut history = exchange("a", &x());
        history.extend(breaker);
        history.extend(exchange("z", &x()));
        assert_eq!(trailing_identical_todo_calls(&history), 1, "{label}");
    }
}

#[test]
fn latest_recorded_list_crosses_turns_and_skips_orphans() {
    let mut history = exchange("a", &todos("x", true));
    history.push(Message::User("next turn".into()));
    history.push(assistant("", "", vec![call("o", "write_todos", &x())]));
    assert_eq!(
        latest_recorded_todo_list_key(&history).as_deref(),
        Some(r#"[["x",true]]"#)
    );
    assert_eq!(latest_recorded_todo_list_key(&[]), None);
    let reordered = json!({"todos": [{"completed": true, "task": "x"}]});
    assert_eq!(
        latest_recorded_todo_list_key(&history),
        todo_list_key(&reordered)
    );
    assert_ne!(
        latest_recorded_todo_list_key(&history),
        todo_list_key(&json!({"todos": [{"task": "x", "completed": false}]}))
    );
}

#[test]
fn guidance_adds_the_note_only_without_edit_tools() {
    let build = names(&["read_files", "str_replace", "write_todos"]);
    let plan = names(&["read_files", "write_todos", "run_terminal_command"]);
    assert_eq!(
        write_todos_unchanged_message(&build),
        WRITE_TODOS_UNCHANGED_MESSAGE
    );
    assert_eq!(
        todo_loop_recovery_message(&build),
        TODO_LOOP_RECOVERY_MESSAGE
    );
    assert_eq!(
        write_todos_unchanged_message(&plan),
        format!("{WRITE_TODOS_UNCHANGED_MESSAGE} {FILE_EDIT_TOOLS_UNAVAILABLE_NOTE}")
    );
    assert_eq!(
        todo_loop_recovery_message(&plan),
        format!("{TODO_LOOP_RECOVERY_MESSAGE} {FILE_EDIT_TOOLS_UNAVAILABLE_NOTE}")
    );
}

// ---- write_todos tool ----

#[tokio::test]
async fn write_todos_validates_and_coerces() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = ctx(dir.path(), dir.path());
    let def = WriteTodos.def();
    assert_eq!(def.name, "write_todos");
    assert!(
        def.description
            .unwrap()
            .contains("{\"task\": \"Add parser in foo.ts\", \"completed\": true}")
    );
    assert_eq!(def.parameters["required"], json!(["todos"]));

    let ok = WriteTodos
        .call(json!({"todos": [{"task": "a", "completed": false}]}), &ctx)
        .await;
    assert_eq!(ok.unwrap(), r#"{"message":"Todos written"}"#);
    let coerced = WriteTodos
        .call(json!({"todos": {"task": "a", "completed": true}}), &ctx)
        .await;
    assert_eq!(coerced.unwrap(), r#"{"message":"Todos written"}"#);

    assert_eq!(
        invalid(WriteTodos.call(json!({}), &ctx).await),
        "Invalid parameters for write_todos:\n- todos: Invalid input: expected array, received undefined"
    );
    assert_eq!(
        invalid(
            WriteTodos
                .call(json!({"todos": [{"task": 1}, "x"]}), &ctx)
                .await
        ),
        "Invalid parameters for write_todos:\n- todos.0.task: Invalid input: expected string, received number\n- todos.0.completed: Invalid input: expected boolean, received undefined\n- todos.1: Invalid input: expected object, received string"
    );
}

// ---- skill tool (skill.test.ts) ----

fn write_skill(root: &Path, dir: &str, name: &str, extra: &str, body: &str) -> PathBuf {
    let path = root.join(dir).join(name).join("SKILL.md");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, format!("---\nname: {name}\n{extra}---\n{body}\n")).unwrap();
    path
}

async fn load(tool: &SkillTool, cwd: &Path, name: &str) -> Value {
    let out = tool
        .call(json!({ "name": name }), &ctx(cwd, cwd))
        .await
        .unwrap();
    serde_json::from_str(&out).unwrap()
}

#[tokio::test]
async fn skill_from_an_extra_dir_is_listed_and_loads_with_its_dir_resolved() {
    let project = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let owner = data.path().join("skills");
    let embedded = data.path().join("skills-embedded");
    write_skill(
        data.path(),
        "skills-embedded",
        "web-ui",
        "description: Design a web page or UI.\n",
        "Read [Tools](references/tools.md); run ${CLAUDE_SKILL_DIR}/scripts/shoot.mjs.",
    );
    write_skill(
        data.path(),
        "skills",
        "half-done",
        "description: learned draft\nstatus: Draft\n",
        "draft body",
    );
    // The owner's dir comes after the embedded dir: same name = the owner's copy.
    write_skill(
        data.path(),
        "skills",
        "mine",
        "description: owner copy\n",
        "own",
    );
    write_skill(
        data.path(),
        "skills-embedded",
        "mine",
        "description: bot copy\n",
        "bot",
    );
    // A project skill beats every extra dir.
    write_skill(
        project.path(),
        ".agents/skills",
        "web-ui",
        "description: project copy\nstatus: active\n",
        "project body",
    );
    let tool = SkillTool::with_extra(
        project.path(),
        Some(home.path()),
        &[embedded.clone(), owner],
    );
    let description = tool.def().description.unwrap();
    assert!(description.contains("<name>mine</name>"), "{description}");
    assert!(description.contains("<description>owner copy</description>"));
    assert!(description.contains("<description>project copy</description>"));
    assert!(
        !description.contains("half-done"),
        "draft listed: {description}"
    );
    assert_eq!(
        load(&tool, project.path(), "mine").await["content"]
            .as_str()
            .unwrap()
            .trim_end()
            .rsplit('\n')
            .next(),
        Some("own")
    );
    let draft = load(&tool, project.path(), "half-done").await;
    assert!(
        draft["content"].as_str().unwrap().contains("not found"),
        "{draft}"
    );

    // Without the project copy the embedded one loads, its dir resolved.
    std::fs::remove_dir_all(project.path().join(".agents")).unwrap();
    let tool = SkillTool::with_extra(
        project.path(),
        Some(home.path()),
        std::slice::from_ref(&embedded),
    );
    let out = load(&tool, project.path(), "web-ui").await;
    let dir = embedded.join("web-ui").to_string_lossy().replace('\\', "/");
    let content = out["content"].as_str().unwrap();
    assert!(
        content.contains(&format!("run {dir}/scripts/shoot.mjs.")),
        "{content}"
    );
    assert!(
        content.contains(&format!("[Tools]({dir}/references/tools.md)")),
        "{content}"
    );
    assert!(!content.contains("CLAUDE_SKILL_DIR"), "{content}");
}

#[tokio::test]
async fn skill_installed_at_runtime_loads_from_disk() {
    let project = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let tool = SkillTool::new(project.path(), Some(home.path()));
    let path = write_skill(
        project.path(),
        ".agents/skills",
        "fresh",
        "description: installed at runtime\nlicense: MIT\n",
        "Do the fresh thing.",
    );
    let out = load(&tool, project.path(), "fresh").await;
    assert_eq!(
        out,
        json!({
            "name": "fresh",
            "description": "installed at runtime",
            "content": std::fs::read_to_string(path).unwrap(),
            "license": "MIT",
        })
    );
    // Field order matches the result object.
    let raw = tool
        .call(
            json!({"name": "fresh"}),
            &ctx(project.path(), project.path()),
        )
        .await
        .unwrap();
    assert!(
        raw.starts_with(r#"{"name":"fresh","description":"#),
        "{raw}"
    );
}

#[tokio::test]
async fn skill_disk_copy_beats_the_stale_cache_and_cache_is_the_fallback() {
    let project = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let path = write_skill(
        home.path(),
        ".claude/skills",
        "review",
        "description: cached\n",
        "cached body",
    );
    let tool = SkillTool::new(project.path(), Some(home.path()));
    write_skill(
        home.path(),
        ".claude/skills",
        "review",
        "description: updated\n",
        "updated body",
    );
    let out = load(&tool, project.path(), "review").await;
    assert_eq!(out["description"], "updated");
    assert!(out["content"].as_str().unwrap().contains("updated body"));
    assert!(out.get("license").is_none());

    std::fs::remove_file(path).unwrap();
    let out = load(&tool, project.path(), "review").await;
    assert_eq!(out["description"], "cached");
    assert!(out["content"].as_str().unwrap().contains("cached body"));
}

#[tokio::test]
async fn skill_user_only_flag_of_the_highest_precedence_copy_wins() {
    let project = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    write_skill(
        project.path(),
        ".agents/skills",
        "deploy",
        "description: ship it\ndisable-model-invocation: true\n",
        "agents body",
    );
    write_skill(
        project.path(),
        ".claude/skills",
        "deploy",
        "description: ship it\n",
        "claude body",
    );
    let tool = SkillTool::new(project.path(), Some(home.path()));
    let out = load(&tool, project.path(), "deploy").await;
    assert_eq!(out["description"], "");
    let content = out["content"].as_str().unwrap();
    assert!(
        content.starts_with("Error: Skill 'deploy' can only be invoked by the user."),
        "{content}"
    );
    assert!(!content.contains("claude body"));
}

#[tokio::test]
async fn skill_missing_lists_only_model_invocable_cached_skills() {
    let project = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let empty = SkillTool::new(project.path(), Some(home.path()));
    assert_eq!(
        load(&empty, project.path(), "missing").await,
        json!({
            "name": "missing",
            "description": "",
            "content": "Error: Skill 'missing' not found. No skills are currently available. You can load skills created during this session by name.",
        })
    );
    assert!(empty.def().description.unwrap().contains(
        "There are no skills available. Do not use this tool because there are no skills to load."
    ));

    write_skill(
        project.path(),
        ".claude/skills",
        "deploy",
        "description: ship it\ndisable-model-invocation: true\n",
        "",
    );
    write_skill(
        project.path(),
        ".claude/skills",
        "review",
        "description: review <code> & more\n",
        "",
    );
    let tool = SkillTool::new(project.path(), Some(home.path()));
    assert_eq!(
        load(&tool, project.path(), "missing").await["content"],
        "Error: Skill 'missing' not found. No close match (call skill {\"query\": \"...\"} to search)."
    );
    // A traversal name never matches a frontmatter name.
    write_skill(project.path(), ".claude", "evil", "description: x\n", "");
    let out = load(&tool, project.path(), "../evil").await;
    assert!(out["content"].as_str().unwrap().contains("not found"));

    let def = tool.def();
    assert_eq!(def.name, "skill");
    let description = def.description.unwrap();
    assert!(description.contains(
        "<available_skills>\n  <skill>\n    <name>review</name>\n    <description>review &lt;code&gt; &amp; more</description>"
    ));
    assert!(!description.contains("deploy"));
    assert!(!description.contains("{{AVAILABLE_SKILLS}}"));
}

/// ROADMAP D13: embedded role skills list and load with no skill dir on disk; a disk skill of the
/// same name overrides the embedded copy (lowest precedence).
#[tokio::test]
async fn embedded_role_skills_list_and_load_with_no_dir_and_a_disk_copy_wins() {
    let project = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let tool = SkillTool::with_extra(project.path(), Some(home.path()), &[])
        .with_embedded(&["caveman", "ponytail"]);
    let description = tool.def().description.unwrap();
    assert!(
        description.contains("<name>caveman</name>"),
        "{description}"
    );
    assert!(description.contains("<name>ponytail</name>"));
    let out = load(&tool, project.path(), "caveman").await;
    assert_eq!(out["name"], "caveman");
    let content = out["content"].as_str().unwrap();
    assert!(
        content.contains("Respond terse like smart caveman."),
        "{content}"
    );
    assert!(!content.contains('\r'));
    assert!(out.get("license").is_none());
    assert_eq!(
        load(&tool, project.path(), "ponytail").await["license"],
        "MIT"
    );

    write_skill(
        project.path(),
        ".agents/skills",
        "caveman",
        "description: project caveman\n",
        "project body",
    );
    let out = load(&tool, project.path(), "caveman").await;
    assert_eq!(out["description"], "project caveman");
    let tool = SkillTool::with_extra(project.path(), Some(home.path()), &[])
        .with_embedded(&["caveman", "no-such-skill"]);
    let description = tool.def().description.unwrap();
    assert!(description.contains("project caveman"));
    assert!(!description.contains("Ultra-compressed"));
    assert!(!description.contains("no-such-skill"));
}

/// Frontmatter booleans are YAML: `True`/`TRUE` are booleans; a non-boolean value
/// fails `SkillFrontmatterSchema`, so the whole skill is skipped.
#[tokio::test]
async fn skill_user_only_flag_is_a_yaml_boolean_and_a_bad_value_drops_the_skill() {
    let project = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let extra = |flag: &str| format!("description: d\ndisable-model-invocation: {flag}\n");
    write_skill(project.path(), ".claude/skills", "caps", &extra("True"), "");
    write_skill(
        project.path(),
        ".claude/skills",
        "upper",
        &extra("TRUE"),
        "",
    );
    write_skill(project.path(), ".claude/skills", "off", &extra("False"), "");
    write_skill(project.path(), ".claude/skills", "bad", &extra("maybe"), "");
    let tool = SkillTool::new(project.path(), Some(home.path()));
    for name in ["caps", "upper"] {
        assert_eq!(
            load(&tool, project.path(), name).await["content"],
            format!(
                "Error: Skill '{name}' can only be invoked by the user. No close match (call skill {{\"query\": \"...\"}} to search)."
            )
        );
    }
    assert_eq!(load(&tool, project.path(), "off").await["name"], "off");
    let bad = load(&tool, project.path(), "bad").await;
    assert!(
        bad["content"]
            .as_str()
            .unwrap()
            .starts_with("Error: Skill 'bad' not found."),
        "{bad}"
    );
}

#[tokio::test]
async fn skill_rejects_a_bad_name() {
    let dir = tempfile::tempdir().unwrap();
    let tool = SkillTool::new(dir.path(), None);
    let ctx = ctx(dir.path(), dir.path());
    assert_eq!(
        invalid(tool.call(json!({"name": ""}), &ctx).await),
        "Invalid parameters for skill:\n- name: Too small: expected string to have >=1 characters"
    );
    assert_eq!(
        invalid(tool.call(json!({}), &ctx).await),
        "Invalid parameters for skill:\n- name: Invalid input: expected string, received undefined\n- query: Invalid input: expected string, received undefined\n\nPass name to load a skill or query to search them."
    );
    assert_eq!(
        invalid(tool.call(json!({"query": ""}), &ctx).await),
        "Invalid parameters for skill:\n- query: Too small: expected string to have >=1 characters"
    );
}

#[test]
fn skill_rank_exact_name_first_then_weighted_overlap_ties_by_name() {
    let skills: Vec<(String, String)> = [
        ("react-perf", "speed up react apps"),
        ("vue-perf", "react performance tips for vue"),
        ("perf-react", "performance"),
        ("deploy", "ship it"),
        ("react-performance", "x"),
    ]
    .iter()
    .map(|(n, d)| (n.to_string(), d.to_string()))
    .collect();
    // `react performance` folds to the exact name `react-performance`.
    let ranked = harness::skills::rank("React Performance", &skills);
    let names: Vec<&str> = ranked.iter().map(|(n, _)| n.as_str()).collect();
    // exact; perf-react/react-perf: name react x3 = 3 (desc: perf-react `performance` +1 = 4,
    // react-perf `react` +1 = 4); vue-perf: desc react + performance = 2; deploy: 0, dropped.
    assert_eq!(
        names,
        ["react-performance", "perf-react", "react-perf", "vue-perf"]
    );
    assert_eq!(ranked[1].1, 4);
    assert_eq!(ranked[3].1, 2);
    assert!(ranked[0].1 > ranked[1].1);
    // `-`/space folded: "reactperformance" still exact.
    assert_eq!(
        harness::skills::rank("reactperformance", &skills)[0].0,
        "react-performance"
    );
    assert!(harness::skills::rank("kubernetes", &skills).is_empty());
}

#[tokio::test]
async fn skill_query_searches_and_a_miss_names_the_closest() {
    let project = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let long = "a".repeat(300);
    for (name, desc) in [
        ("react-perf", "Speed up React rendering".to_string()),
        ("react-forms", "React form handling".to_string()),
        ("deploy", "Ship the app".to_string()),
        ("long", long.clone()),
    ] {
        write_skill(
            project.path(),
            ".claude/skills",
            name,
            &format!("description: {desc}\n"),
            "",
        );
    }
    write_skill(
        project.path(),
        ".claude/skills",
        "react-hidden",
        "description: react\ndisable-model-invocation: true\n",
        "",
    );
    let tool = SkillTool::new(project.path(), Some(home.path()));
    let ctx = ctx(project.path(), project.path());
    let out = tool
        .call(json!({"query": "react rendering"}), &ctx)
        .await
        .unwrap();
    assert_eq!(
        out,
        "react-perf: Speed up React rendering\nreact-forms: React form handling"
    );
    assert_eq!(
        tool.call(json!({"query": "kubernetes"}), &ctx)
            .await
            .unwrap(),
        "No skill matches 'kubernetes'. Load one by name from the list in the tool description."
    );
    // A full description comes back through query; the listing cuts it to 160 chars.
    let out = tool.call(json!({"query": "long"}), &ctx).await.unwrap();
    assert_eq!(out, format!("long: {long}"));
    let description = tool.def().description.unwrap();
    let cut = format!("<description>{}...</description>", "a".repeat(157));
    assert!(description.contains(&cut), "{description}");
    assert!(description.contains(r#"Search: {"query": "react performance"}"#));
    let params = tool.def().parameters;
    assert!(params["properties"]["query"].is_object());
    assert!(params.get("required").is_none());

    assert_eq!(
        load(&tool, project.path(), "react").await["content"],
        "Error: Skill 'react' not found. Closest: react-forms, react-perf (call skill {\"query\": \"...\"} to search)."
    );
    assert_eq!(
        load(&tool, project.path(), "zzz").await["content"],
        "Error: Skill 'zzz' not found. No close match (call skill {\"query\": \"...\"} to search)."
    );
}

// ---- ask_user ----

fn question() -> Value {
    json!({
        "question": "Which auth?",
        "header": "Auth",
        "options": [{"label": "JWT", "description": "tokens"}, {"label": "Cookies"}],
        "extra": "dropped",
    })
}

#[tokio::test]
async fn ask_user_writes_the_pending_marker_and_tells_the_model_to_stop() {
    let dir = tempfile::tempdir().unwrap();
    let session = dir.path().join("nested").join("session");
    let ctx = ctx(dir.path(), &session);
    let out = AskUser
        .call(json!({ "questions": question() }), &ctx)
        .await
        .unwrap();
    assert_eq!(out, ask_out());
    assert_eq!(
        serde_json::from_str::<Value>(&out).unwrap(),
        json!({"skipped": true, "message": ASK_REPLY})
    );

    let text = std::fs::read_to_string(session.join("pending_ask.json")).unwrap();
    assert!(text.starts_with("{\n  \"id\": \""), "{text}");
    let pending: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(
        pending["questions"],
        json!([{
            "question": "Which auth?",
            "header": "Auth",
            "options": [{"label": "JWT", "description": "tokens"}, {"label": "Cookies"}],
            "multiSelect": false,
        }])
    );
    let id = pending["id"].as_str().unwrap();
    assert_eq!(id.len(), 36);
    assert_eq!(&id[14..15], "4");
    let asked = pending["askedAt"].as_str().unwrap();
    assert!(asked.ends_with('Z') && asked.len() == 24, "{asked}");

    // The event reuses the marker's id.
    match ask_user_event(&session, &json!({ "questions": [question()] })) {
        Some(Event::AskUser {
            id: event_id,
            questions,
        }) => {
            assert_eq!(event_id, id);
            assert_eq!(
                serde_json::to_value(&questions).unwrap(),
                pending["questions"]
            );
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn ask_user_swallows_a_marker_write_failure() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("not-a-dir");
    std::fs::write(&file, "").unwrap();
    let out = AskUser
        .call(
            json!({ "questions": [question()] }),
            &ctx(dir.path(), &file),
        )
        .await;
    assert_eq!(out.unwrap(), ask_out());
    assert!(matches!(
        ask_user_event(&file, &json!({ "questions": [question()] })),
        Some(Event::AskUser { .. })
    ));
}

#[tokio::test]
async fn ask_user_validation_matches_zod() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = ctx(dir.path(), dir.path());
    let check = |input: Value, want: &str| {
        let want = format!("Invalid parameters for ask_user:\n{want}");
        let ctx = ctx.clone();
        async move { assert_eq!(invalid(AskUser.call(input, &ctx).await), want) }
    };
    check(
        json!({}),
        "- questions: Invalid input: expected array, received undefined",
    )
    .await;
    check(
        json!({"questions": []}),
        "- questions: Must provide at least one question",
    )
    .await;
    check(
        json!({"questions": [{"question": "q", "options": [{"label": "a"}]}]}),
        "- questions.0.options: Each question must have at least 2 options",
    )
    .await;
    check(
        json!({"questions": [{"question": "q", "options": "a"}]}),
        "- questions.0.options.0: Invalid input: expected object, received string",
    )
    .await;
    check(
        json!({"questions": [{
            "header": "a header way too long",
            "options": [{"label": "a"}, {"label": "b", "description": 2}],
            "multiSelect": "yes",
            "validation": {"maxLength": "9", "pattern": 1},
        }]}),
        "- questions.0.question: Invalid input: expected string, received undefined\n- questions.0.header: Too big: expected string to have <=18 characters\n- questions.0.options.1.description: Invalid input: expected string, received number\n- questions.0.multiSelect: Invalid input: expected boolean, received string\n- questions.0.validation.maxLength: Invalid input: expected number, received string\n- questions.0.validation.pattern: Invalid input: expected string, received number",
    )
    .await;
    assert!(!dir.path().join("pending_ask.json").exists());
}

// ---- loop wiring (todo-loop-wiring.test.ts) against a mock provider ----

#[derive(Clone, Default)]
struct Mock {
    replies: Arc<Mutex<VecDeque<Vec<String>>>>,
    bodies: Arc<Mutex<Vec<Value>>>,
}

async fn handle(State(mock): State<Mock>, body: String) -> Response {
    mock.bodies
        .lock()
        .unwrap()
        .push(serde_json::from_str(&body).unwrap());
    let frames = mock.replies.lock().unwrap().pop_front().expect("a reply");
    Response::builder()
        .header(header::CONTENT_TYPE, "text/event-stream")
        .body(Body::from_stream(stream::iter(
            frames.into_iter().map(Ok::<_, Infallible>),
        )))
        .unwrap()
}

async fn serve(replies: Vec<Vec<String>>) -> (String, Mock) {
    let mock = Mock::default();
    mock.replies.lock().unwrap().extend(replies);
    let app = Router::new()
        .route("/chat/completions", post(handle))
        .with_state(mock.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (base, mock)
}

fn frame(delta: Value, finish: Option<&str>) -> String {
    let chunk =
        json!({"id": "r1", "choices": [{"index": 0, "delta": delta, "finish_reason": finish}]});
    format!("data: {chunk}\n\n")
}

fn text_reply(text: &str) -> Vec<String> {
    vec![
        frame(json!({"content": text}), None),
        frame(json!({}), Some("stop")),
        "data: [DONE]\n\n".into(),
    ]
}

fn tool_reply(id: &str, name: &str, args: &str) -> Vec<String> {
    let call = json!({"index": 0, "id": id, "type": "function", "function": {"name": name, "arguments": args}});
    vec![
        frame(json!({"tool_calls": [call]}), None),
        frame(json!({}), Some("tool_calls")),
        "data: [DONE]\n\n".into(),
    ]
}

#[derive(Default)]
struct TestHost {
    events: Vec<Event>,
}

impl Host for TestHost {
    fn emit(&mut self, event: &Event) {
        self.events.push(event.clone());
    }
    fn snapshot(&mut self, _state: &RunState) {}
    fn line(&mut self, _text: &str) {}
}

impl TestHost {
    fn results(&self) -> Vec<String> {
        self.events
            .iter()
            .filter_map(|e| match e {
                Event::ToolResult { output, .. } => Some(output.clone()),
                _ => None,
            })
            .collect()
    }
}

fn runner(base: &str) -> LlmRunner {
    let base = base.to_string();
    let connect = Box::new(move |model: &str| {
        let config = ClientConfig::openai_compatible(&base, Some("test-key".into()), model)
            .map_err(|e| e.to_string())?;
        LlmClient::new(config).map_err(|e| e.to_string())
    });
    LlmRunner::new(
        connect,
        vec![Box::new(WriteTodos), Box::new(AskUser)],
        Box::new(|_cwd: &Path, _model: &str| "You are a test agent.".to_string()),
    )
}

async fn turn(
    runner: &mut LlmRunner,
    session_dir: &Path,
    previous: Option<RunState>,
) -> (RunState, TestHost) {
    let agent = agent::resolve("base3", None).unwrap();
    let mut host = TestHost::default();
    let state = runner
        .run(
            Turn {
                agent: &agent,
                prompt: "do it",
                previous,
                cwd: session_dir,
                session_dir,
                read_allow: &[],
                read_allow_all: false,
            },
            &mut host,
        )
        .await
        .unwrap();
    (state, host)
}

fn written() -> String {
    r#"{"message":"Todos written"}"#.to_string()
}

fn unchanged() -> String {
    json!({"message": write_todos_unchanged_message(&names(&["write_todos", "ask_user"]))})
        .to_string()
}

fn user_texts(body: &Value) -> Vec<String> {
    body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["role"] == "user")
        .map(|m| {
            m["content"][0]["text"]
                .as_str()
                .unwrap_or_default()
                .to_owned()
        })
        .collect()
}

#[tokio::test]
async fn repeated_list_is_a_no_op_then_recovers_then_stops() {
    let dir = tempfile::tempdir().unwrap();
    let replies = (1..=6)
        .map(|i| tool_reply(&format!("t{i}"), "write_todos", &x()))
        .chain([text_reply("next turn")])
        .collect();
    let (base, mock) = serve(replies).await;
    let mut runner = runner(&base);
    let (state, host) = turn(&mut runner, dir.path(), None).await;
    let mut want = vec![written()];
    want.extend(std::iter::repeat_n(unchanged(), 5));
    assert_eq!(host.results(), want);
    assert_eq!(
        state.output,
        Output::Error {
            message: TODO_LOOP_STOP_MESSAGE.into(),
            kind: None
        }
    );
    assert_eq!(mock.bodies.lock().unwrap().len(), 6);
    let recovery = format!(
        "<system>{}</system>",
        todo_loop_recovery_message(&names(&["write_todos", "ask_user"]))
    );
    let bodies = mock.bodies.lock().unwrap().clone();
    assert!(!user_texts(&bodies[2]).contains(&recovery));
    assert!(user_texts(&bodies[3]).contains(&recovery));

    // A new prompt resumes normally.
    let (state, _) = turn(&mut runner, dir.path(), Some(state)).await;
    assert_eq!(
        state.output,
        Output::Text {
            text: "next turn".into()
        }
    );
}

#[tokio::test]
async fn a_nested_run_is_warned_from_6_with_the_repeats_left_and_stops_at_12() {
    let dir = tempfile::tempdir().unwrap();
    let replies = (1..=12)
        .map(|i| tool_reply(&format!("t{i}"), "write_todos", &x()))
        .chain([text_reply("never reached")])
        .collect();
    let (base, mock) = serve(replies).await;
    let mut runner = runner(&base);
    runner.nested = true;
    let (state, host) = turn(&mut runner, dir.path(), None).await;
    assert_eq!(host.results().len(), 12);
    assert_eq!(
        state.output,
        Output::Error {
            message: TODO_LOOP_STOP_MESSAGE.into(),
            kind: None
        }
    );
    let bodies = mock.bodies.lock().unwrap().clone();
    assert_eq!(bodies.len(), 12);
    let tools = names(&["write_todos", "ask_user"]);
    let recovery = format!("<system>{}</system>", todo_loop_recovery_message(&tools));
    // Request n+1 follows step n: plain recovery at 3..=5, the counted warning at 6..=11.
    for (body, n) in bodies[3..=5].iter().zip(3..) {
        assert!(user_texts(body).contains(&recovery), "step {n}");
    }
    for (body, n) in bodies[6..=11].iter().zip(6..) {
        let warning = format!(
            "<system>{}</system>",
            todo_loop_child_warning(&tools, 12 - n)
        );
        assert!(user_texts(body).contains(&warning), "step {n}");
    }
    assert!(
        user_texts(&bodies[11])
            .iter()
            .any(|t| t.contains("Repeat 1 more time(s) and this turn ends."))
    );
}

#[tokio::test]
async fn changing_lists_are_never_interrupted_and_a_resent_list_is_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let mut replies: Vec<_> = (1..=7)
        .map(|i| tool_reply(&format!("t{i}"), "write_todos", &todos("x", i % 2 == 0)))
        .collect();
    replies.push(text_reply("done"));
    replies.push(tool_reply("n1", "write_todos", &todos("x", false)));
    replies.push(text_reply("again"));
    let (base, mock) = serve(replies).await;
    let mut runner = runner(&base);
    let (state, host) = turn(&mut runner, dir.path(), None).await;
    assert_eq!(host.results(), vec![written(); 7]);
    assert_eq!(
        state.output,
        Output::Text {
            text: "done".into()
        }
    );
    assert!(mock.bodies.lock().unwrap().iter().all(|b| {
        !user_texts(b)
            .iter()
            .any(|t| t.contains("repeatedly called"))
    }));

    let (state, host) = turn(&mut runner, dir.path(), Some(state)).await;
    assert_eq!(host.results(), vec![unchanged()]);
    assert_eq!(
        state.output,
        Output::Text {
            text: "again".into()
        }
    );
}

#[tokio::test]
async fn ask_user_emits_the_event_with_the_marker_id() {
    let dir = tempfile::tempdir().unwrap();
    let args = json!({ "questions": [question()] }).to_string();
    let (base, _mock) = serve(vec![
        tool_reply("q1", "ask_user", &args),
        text_reply("Waiting for your answer."),
    ])
    .await;
    let mut runner = runner(&base);
    let (_, host) = turn(&mut runner, dir.path(), None).await;
    let pending: Value = serde_json::from_str(
        &std::fs::read_to_string(dir.path().join("pending_ask.json")).unwrap(),
    )
    .unwrap();
    let asks: Vec<_> = host
        .events
        .iter()
        .filter_map(|e| match e {
            Event::AskUser { id, questions } => Some((id.clone(), questions.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(asks.len(), 1);
    assert_eq!(asks[0].0, pending["id"].as_str().unwrap());
    assert_eq!(
        serde_json::to_value(&asks[0].1).unwrap(),
        pending["questions"]
    );
    assert_eq!(host.results(), vec![ask_out()]);
}

/// Owner 2026-10-30 (job 07c2aaa9): `status: false` in place of `completed` reads as `completed`;
/// a non-boolean `status` is still refused.
#[tokio::test]
async fn write_todos_reads_a_boolean_status_as_completed() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = ctx(dir.path(), dir.path());
    let ok = WriteTodos
        .call(
            json!({"todos": [{"task": "a", "completed": true}, {"task": "b", "status": false}]}),
            &ctx,
        )
        .await;
    assert_eq!(ok.unwrap(), r#"{"message":"Todos written"}"#);
    assert_eq!(
        invalid(
            WriteTodos
                .call(json!({"todos": [{"task": "b", "status": "pending"}]}), &ctx)
                .await
        ),
        "Invalid parameters for write_todos:
- todos.0.completed: Invalid input: expected boolean, received undefined"
    );
}
