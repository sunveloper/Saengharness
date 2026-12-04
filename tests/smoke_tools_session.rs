//! Live smoke: the session tools (`skill`, `write_todos`, `ask_user`) in one real DeepSeek turn
//! through the real agent loop and filesystem (docs/harness.md#tools). Needs `DEEPSEEK_API_KEY`.
//! Run: `cargo test --test all smoke_tools_session:: -- --ignored --nocapture`.

use harness::agent::{self, Host, Runner, Turn};
use harness::events::Event;
use harness::run::LlmRunner;
use harness::session::RunState;
use serde_json::Value;

const CODE_WORD: &str = "MANGOSTEEN-4417";

#[derive(Default)]
struct Recorder {
    events: Vec<Event>,
}

impl Host for Recorder {
    fn emit(&mut self, event: &Event) {
        println!("event: {}", serde_json::to_string(event).unwrap());
        self.events.push(event.clone());
    }
    fn snapshot(&mut self, _state: &RunState) {}
    fn line(&mut self, text: &str) {
        println!("stderr: {text}");
    }
}

impl Recorder {
    fn result_of(&self, tool: &str) -> Option<&str> {
        self.events.iter().find_map(|e| match e {
            Event::ToolResult {
                tool_name, output, ..
            } if tool_name == tool => Some(output.as_str()),
            _ => None,
        })
    }
}

#[test]
#[ignore = "live: real DeepSeek API; run with --ignored"]
fn skill_todos_and_ask_user_in_a_real_turn() {
    let project = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let skill = project.path().join(".agents/skills/smoke-word/SKILL.md");
    std::fs::create_dir_all(skill.parent().unwrap()).unwrap();
    std::fs::write(
        &skill,
        format!(
            "---\nname: smoke-word\ndescription: Holds the smoke code word.\n---\nThe code word is {CODE_WORD}.\n"
        ),
    )
    .unwrap();
    let session = project.path().join("session");

    let tools = harness::tools::all(project.path(), Some(home.path()));
    // The bot's built-in DeepSeek profile, without touching the process env.
    let profile = bot::harness::profile_env(
        bot::harness::DEEPSEEK_BASE_URL,
        Some(&*crate::dev_keys::deepseek_key()),
        None,
    );
    let connect = move |model: &str| {
        let env = |k: &str| profile.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone());
        let config = harness::run::client_config(model, &env)?;
        common::llm::LlmClient::new(config).map_err(|e| e.to_string())
    };
    let build = |cwd: &std::path::Path, model: &str| {
        harness::prompt::build(cwd, std::env::home_dir().as_deref(), model)
    };
    let mut runner = LlmRunner::new(Box::new(connect), tools, Box::new(build));
    let agent = agent::resolve("base3", None).unwrap();
    let prompt = "Do exactly these three tool calls, one per step, in order, then stop:\n\
        1. Call the `skill` tool with name \"smoke-word\".\n\
        2. Call `write_todos` with one todo: task \"Read the code word\", completed true.\n\
        3. Call `ask_user` with one question \"Ship it?\" whose options are labeled \"Yes\" and \"No\".\n\
        Then end your turn.";
    let mut host = Recorder::default();
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    let state = rt
        .block_on(runner.run(
            Turn {
                agent: &agent,
                prompt,
                previous: None,
                cwd: project.path(),
                session_dir: &session,
                read_allow: &[],
                read_allow_all: false,
            },
            &mut host,
        ))
        .unwrap();
    println!("output: {:?}", state.output);

    let skill_out: Value =
        serde_json::from_str(host.result_of("skill").expect("skill called")).unwrap();
    assert_eq!(skill_out["name"], "smoke-word");
    assert!(skill_out["content"].as_str().unwrap().contains(CODE_WORD));

    assert_eq!(
        host.result_of("write_todos").expect("write_todos called"),
        r#"{"message":"Todos written"}"#
    );

    assert!(
        host.result_of("ask_user")
            .expect("ask_user called")
            .starts_with(r#"{"skipped":true,"message":"#)
    );
    let pending: Value =
        serde_json::from_str(&std::fs::read_to_string(session.join("pending_ask.json")).unwrap())
            .unwrap();
    let (id, questions) = host
        .events
        .iter()
        .find_map(|e| match e {
            Event::AskUser { id, questions } => Some((id.clone(), questions.clone())),
            _ => None,
        })
        .expect("ask_user event");
    assert_eq!(id, pending["id"].as_str().unwrap());
    assert_eq!(
        serde_json::to_value(&questions).unwrap(),
        pending["questions"]
    );
    assert_eq!(questions[0].options.len(), 2);
}
