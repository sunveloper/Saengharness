//! The agent loop (`harness::run::LlmRunner`) against a mock OpenAI-compatible server: text and
//! tool steps, tool errors, `<think>` routing, stream recovery, give-up, step budget, usage markers.

use std::collections::VecDeque;
use std::convert::Infallible;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Body;
use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::Response;
use axum::routing::post;
use common::llm::{ClientConfig, LlmClient, Message, ToolDef};
use futures_util::future::BoxFuture;
use futures_util::stream;
use harness::agent::{self, Host, Runner, Turn};
use harness::events::Event;
use harness::run::{LlmRunner, STEP_WARNING};
use harness::session::{Output, RunState};
use harness::tools::{Tool, ToolCtx, ToolError};
use serde_json::{Value, json};
use tokio::net::TcpListener;

pub(crate) enum Reply {
    Sse(Vec<String>),
    Status(StatusCode, String),
    /// 429 with `retry-after` seconds and an OpenAI-style error body.
    Limited(String, u64),
    /// 200 + SSE headers, then no byte ever (a stalled provider stream).
    Stall,
}

#[derive(Clone, Default)]
pub(crate) struct Mock {
    replies: Arc<Mutex<VecDeque<Reply>>>,
    bodies: Arc<Mutex<Vec<Value>>>,
}

impl Mock {
    fn body(&self, index: usize) -> Value {
        self.bodies.lock().unwrap()[index].clone()
    }

    pub(crate) fn calls(&self) -> usize {
        self.bodies.lock().unwrap().len()
    }
}

async fn handle(State(mock): State<Mock>, body: String) -> Response {
    mock.bodies
        .lock()
        .unwrap()
        .push(serde_json::from_str(&body).unwrap());
    match mock
        .replies
        .lock()
        .unwrap()
        .pop_front()
        .expect("a scripted reply")
    {
        Reply::Sse(frames) => Response::builder()
            .header(header::CONTENT_TYPE, "text/event-stream")
            .body(Body::from_stream(stream::iter(
                frames.into_iter().map(Ok::<_, Infallible>),
            )))
            .unwrap(),
        Reply::Status(status, body) => Response::builder()
            .status(status)
            .body(Body::from(body))
            .unwrap(),
        Reply::Limited(message, seconds) => Response::builder()
            .status(StatusCode::TOO_MANY_REQUESTS)
            .header(header::RETRY_AFTER, seconds.to_string())
            .body(Body::from(
                json!({"error": {"message": message, "type": "rate_limit_error"}}).to_string(),
            ))
            .unwrap(),
        Reply::Stall => Response::builder()
            .header(header::CONTENT_TYPE, "text/event-stream")
            .body(Body::from_stream(stream::pending::<
                Result<String, Infallible>,
            >()))
            .unwrap(),
    }
}

pub(crate) async fn serve(replies: Vec<Reply>) -> (String, Mock) {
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

pub(crate) fn frame(delta: Value, finish: Option<&str>) -> String {
    let chunk =
        json!({"id": "r1", "choices": [{"index": 0, "delta": delta, "finish_reason": finish}]});
    format!("data: {chunk}\n\n")
}

pub(crate) fn finish(reason: &str) -> Vec<String> {
    vec![
        frame(json!({}), Some(reason)),
        format!(
            "data: {}\n\n",
            json!({"id": "r1", "choices": [], "usage": {"prompt_tokens": 12, "completion_tokens": 3, "prompt_cache_hit_tokens": 8}})
        ),
        "data: [DONE]\n\n".into(),
    ]
}

pub(crate) fn text_reply(text: &str) -> Reply {
    let mut frames = vec![frame(json!({"content": text}), None)];
    frames.extend(finish("stop"));
    Reply::Sse(frames)
}

fn tool_reply(id: &str, name: &str, args: &str) -> Reply {
    let call = json!({"index": 0, "id": id, "type": "function", "function": {"name": name, "arguments": args}});
    let mut frames = vec![frame(json!({"tool_calls": [call]}), None)];
    frames.extend(finish("tool_calls"));
    Reply::Sse(frames)
}

/// Text, then the connection closes with no finish chunk.
fn cut_reply(text: &str) -> Reply {
    Reply::Sse(vec![frame(json!({"content": text}), None)])
}

struct Echo;

impl Tool for Echo {
    fn def(&self) -> ToolDef {
        ToolDef {
            name: "echo".into(),
            description: Some("Echo text back.".into()),
            parameters: json!({"type": "object", "properties": {"text": {"type": "string"}}, "additionalProperties": false}),
        }
    }

    fn call<'a>(
        &'a self,
        input: Value,
        _ctx: &'a ToolCtx,
    ) -> BoxFuture<'a, Result<String, ToolError>> {
        Box::pin(async move {
            match input.get("text").and_then(Value::as_str) {
                Some("boom") => Err(ToolError::Crash("exploded".into())),
                Some(text) => Ok(format!("echo: {text}")),
                None => Err(ToolError::Invalid(
                    "Invalid parameters for echo:\n- text: Required".into(),
                )),
            }
        })
    }
}

#[derive(Default)]
pub(crate) struct TestHost {
    pub(crate) events: Vec<Event>,
    pub(crate) lines: Vec<String>,
    snapshots: Vec<RunState>,
}

impl Host for TestHost {
    fn emit(&mut self, event: &Event) {
        self.events.push(event.clone());
    }
    fn snapshot(&mut self, state: &RunState) {
        self.snapshots.push(state.clone());
    }
    fn line(&mut self, text: &str) {
        self.lines.push(text.to_owned());
    }
}

impl TestHost {
    fn kinds(&self) -> Vec<&'static str> {
        self.events
            .iter()
            .map(|e| match e {
                Event::Start { .. } => "start",
                Event::Text { .. } => "text",
                Event::Error { .. } => "error",
                Event::ToolCall { .. } => "tool_call",
                Event::ToolResult { .. } => "tool_result",
                Event::Finish { .. } => "finish",
                Event::AskUser { .. } => "ask_user",
                Event::SendFile { .. } => "send_file",
                Event::ReasoningChunk { .. } => "reasoning_chunk",
                Event::Usage { .. } => "usage",
                Event::PolicyViolation { .. } => "policy_violation",
            })
            .filter(|k| *k != "reasoning_chunk")
            .collect()
    }

    fn errors(&self) -> Vec<(String, Option<String>)> {
        self.events
            .iter()
            .filter_map(|e| match e {
                Event::Error { message, source } => Some((message.clone(), source.clone())),
                _ => None,
            })
            .collect()
    }
}

pub(crate) fn connect_to(base: &str) -> harness::run::Connect {
    let base = base.to_string();
    Box::new(move |model: &str| {
        let config = ClientConfig::openai_compatible(&base, Some("test-key".into()), model)
            .map_err(|e| e.to_string())?;
        LlmClient::new(config).map_err(|e| e.to_string())
    })
}

fn runner(base: &str) -> LlmRunner {
    LlmRunner::new(
        connect_to(base),
        vec![Box::new(Echo)],
        Box::new(|_cwd: &Path, model: &str| format!("You are a test agent on {model}.")),
    )
}

async fn turn(runner: &mut LlmRunner, previous: Option<RunState>) -> (RunState, TestHost) {
    turn_as(runner, previous, "base3").await
}

async fn turn_as(
    runner: &mut LlmRunner,
    previous: Option<RunState>,
    agent_id: &str,
) -> (RunState, TestHost) {
    let agent = agent::resolve(agent_id, None).unwrap();
    let dir = PathBuf::from(".");
    let mut host = TestHost::default();
    let state = runner
        .run(
            Turn {
                agent: &agent,
                prompt: "do it",
                previous,
                cwd: &dir,
                session_dir: &dir,
                read_allow: &[],
                read_allow_all: false,
            },
            &mut host,
        )
        .await
        .unwrap();
    (state, host)
}

/// Every `SAENGHARNESS_USAGE {json}` line (not the `_LIVE` one) as parsed JSON.
pub(crate) fn usage_lines(host: &TestHost) -> Vec<Value> {
    host.lines
        .iter()
        .filter_map(|l| l.strip_prefix("SAENGHARNESS_USAGE "))
        .map(|json| serde_json::from_str(json).unwrap())
        .collect()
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
async fn text_reply_ends_the_turn() {
    let (base, mock) = serve(vec![text_reply("Done.")]).await;
    let (state, host) = turn(&mut runner(&base), None).await;
    assert_eq!(
        state.output,
        Output::Text {
            text: "Done.".into()
        }
    );
    assert_eq!(host.kinds(), ["start", "usage", "text", "finish"]);
    assert_eq!(state.messages.len(), 2);
    assert!(
        host.events.iter().any(|e| matches!(
            e,
            Event::Usage {
                input: 12,
                output: 3,
                cache_hit: 8,
                ..
            }
        )),
        "{:?}",
        host.events
    );
    let body = mock.body(0);
    assert_eq!(body["model"], "deepseek-flash", "model id sent as is");
    assert_eq!(body["messages"][0]["role"], "system");
    assert_eq!(
        body["messages"][0]["content"],
        "You are a test agent on deepseek-flash."
    );
    assert_eq!(body["tools"][0]["function"]["name"], "echo");
    // Provider counters first, then the harness keys in the documented order; a plain run
    // broke no prefix.
    let line = host
        .lines
        .iter()
        .find(|l| l.starts_with("SAENGHARNESS_USAGE "))
        .unwrap();
    assert!(
        line.starts_with(
            r#"SAENGHARNESS_USAGE {"input":12,"output":3,"cache_hit":8,"schema_tokens":"#
        ),
        "{line}"
    );
    assert!(line.contains(r#","estimate":"#), "{line}");
    assert!(!line.contains("prefix_break"), "{line}");
    let usage = &usage_lines(&host)[0];
    assert!(usage["schema_tokens"].as_u64().unwrap() > 0, "{usage}");
    assert!(
        usage["estimate"].as_u64().unwrap() > usage["schema_tokens"].as_u64().unwrap(),
        "{usage}"
    );
}

#[tokio::test]
async fn a_send_file_block_in_the_answer_becomes_an_event() {
    let (base, _mock) = serve(vec![text_reply(
        "Done.
<send_file>{\"path\": \"Cargo.toml\", \"caption\": \"manifest\"}</send_file>",
    )])
    .await;
    let (state, host) = turn(&mut runner(&base), None).await;
    assert_eq!(
        state.output,
        Output::Text {
            text: "Done.".into()
        }
    );
    assert_eq!(
        host.kinds(),
        ["start", "usage", "text", "send_file", "finish"]
    );
    assert!(
        host.events.iter().any(|e| matches!(e,
            Event::SendFile { path, caption, .. } if path.ends_with("Cargo.toml") && caption == "manifest")),
        "{:?}",
        host.events
    );
}

#[tokio::test]
async fn an_unreadable_marker_leaves_a_system_note_for_the_next_turn() {
    // Owner 2026-11-13 (thread TH10): a marker the parser cannot read must not
    // fail silently; the saved history ends with a `<system>` note naming the block and the
    // expected form, so the next turn's model corrects itself.
    let (base, _mock) = serve(vec![text_reply(
        "Done.\n<send_file>path=Cargo.toml</send_file>\n<followups>- do the thing</followups>",
    )])
    .await;
    let (state, host) = turn(&mut runner(&base), None).await;
    assert_eq!(host.kinds(), ["start", "usage", "text", "finish"]);
    let Some(Message::User(note)) = state.messages.last() else {
        panic!("{:?}", state.messages.last());
    };
    assert!(note.starts_with("<system>"), "{note}");
    assert!(
        note.contains("<send_file>path=Cargo.toml</send_file>")
            && note.contains("<followups>- do the thing</followups>")
            && note.contains(r#"<send_file>{"path": "...", "caption": "..."}</send_file>"#)
            && note.contains(r#"<suggest_followups>{"followups":[{"prompt":"...","label":"..."}]}</suggest_followups>"#),
        "{note}"
    );
    let Output::Text { text } = &state.output else {
        panic!("{:?}", state.output);
    };
    assert!(text.starts_with("Done."), "{text}");
}

#[tokio::test]
async fn tool_call_runs_and_the_loop_continues() {
    let (base, mock) = serve(vec![
        tool_reply("c1", "echo", r#"{"text":"hi"}"#),
        text_reply("All done."),
    ])
    .await;
    let previous = RunState {
        messages: vec![
            Message::User("earlier".into()),
            Message::Assistant {
                text: "ok".into(),
                reasoning: String::new(),
                tool_calls: vec![],
            },
        ],
        output: Output::Text { text: "ok".into() },
        system: String::new(),
        ended_at: None,
    };
    let (state, host) = turn(&mut runner(&base), Some(previous)).await;
    assert_eq!(
        host.kinds(),
        [
            "start",
            "usage",
            "tool_call",
            "tool_result",
            "usage",
            "text",
            "finish"
        ]
    );
    // Run-cumulative snapshots: two calls of the scripted 12/3/8 usage stack to 24/6/16.
    let last = host.events.iter().rev().find_map(|e| match e {
        Event::Usage {
            input,
            output,
            cache_hit,
            ..
        } => Some((*input, *output, *cache_hit)),
        _ => None,
    });
    assert_eq!(last, Some((24, 6, 16)), "{:?}", host.events);
    assert!(matches!(
        &host.events[0],
        Event::Start {
            message_history_length: 2,
            ..
        }
    ));
    assert!(host.events.iter().any(|e| matches!(e,
        Event::ToolResult { tool_call_id, output, .. } if tool_call_id == "c1" && output == "echo: hi")));
    let second = mock.body(1);
    let tool = second["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["role"] == "tool")
        .unwrap();
    assert_eq!(tool["tool_call_id"], "c1");
    assert_eq!(
        state.output,
        Output::Text {
            text: "All done.".into()
        }
    );
    assert_eq!(
        state.messages.len(),
        6,
        "2 old + user + assistant call + tool + assistant"
    );
}

/// Design role-guidebook D3: a role calling a tool outside its row is told who may call it.
#[tokio::test]
async fn an_unoffered_tool_names_the_roles_it_is_offered_to() {
    let tmp = tempfile::tempdir().unwrap();
    let (base, _) = serve(vec![
        tool_reply("c1", "merge_branch", "{}"),
        tool_reply("c2", "nope", "{}"),
        text_reply("ok"),
    ])
    .await;
    let mut r = crate::policy_guard::runner(&base);
    let (_, host) = crate::policy_guard::run_as(&mut r, "coder", tmp.path(), tmp.path()).await;
    let errors = host.errors();
    assert_eq!(
        errors[0].0,
        format!(
            "[BLOCKED] tools: merge_branch is not offered to the coder role; authorized: [orchestrator]; next: {} [guard: tools]",
            harness::policy_guard::REPORT_BLOCKED
        ),
        "{errors:?}"
    );
    // A name no role is offered: the owner only.
    assert!(
        errors[1].0.starts_with("[BLOCKED] tools: nope is not offered to the coder role; authorized: [owner]; next: report_blocked"),
        "{errors:?}"
    );
}

#[tokio::test]
async fn unknown_tool_is_an_error_note_not_a_result() {
    let (base, mock) = serve(vec![tool_reply("c1", "nope", "{}"), text_reply("ok")]).await;
    let (state, host) = turn(&mut runner(&base), None).await;
    let errors = host.errors();
    assert!(
        errors[0]
            .0
            .starts_with("Tool `nope` is not currently available."),
        "{errors:?}"
    );
    assert!(errors[0].0.contains("[guard: tools]"), "{errors:?}");
    let notes = user_texts(&mock.body(1));
    assert!(
        notes
            .last()
            .unwrap()
            .starts_with("<system>Error during tool call: Tool `nope` is not currently available."),
        "{notes:?}"
    );
    assert!(!host.kinds().contains(&"tool_call"));
    assert!(
        state
            .messages
            .iter()
            .all(|m| !matches!(m, Message::Tool { .. }))
    );
}

#[tokio::test]
async fn bad_arguments_and_crashes_are_reported() {
    let (base, mock) = serve(vec![
        tool_reply("c1", "echo", r#"{"text":"#),
        tool_reply("c2", "echo", "{}"),
        tool_reply("c3", "echo", r#"{"text":"boom"}"#),
        text_reply("ok"),
    ])
    .await;
    let (_, host) = turn(&mut runner(&base), None).await;
    let errors = host.errors();
    assert!(errors[0].0.starts_with("Invalid parameters for echo: expected the tool arguments to be an object, but received a string. Parsing as JSON failed:"), "{errors:?}");
    assert_eq!(
        errors[1].0,
        "Invalid parameters for echo:\n- text: Required\n\nOriginal tool call input:\n{}\n\nExample of a valid call: {}"
    );
    assert_eq!(
        errors[2].0,
        "Tool `echo` crashed: exploded. The tool result below records the failure — fix the arguments and retry, or use a different tool."
    );
    let last = mock.body(3);
    let tool = last["messages"]
        .as_array()
        .unwrap()
        .iter()
        .rfind(|m| m["role"] == "tool")
        .unwrap();
    assert_eq!(tool["content"], "Error: tool `echo` crashed: exploded");
}

/// A tool with no parameters called with empty / whitespace arguments runs with `{}`.
struct Ping;

impl Tool for Ping {
    fn def(&self) -> ToolDef {
        ToolDef {
            name: "ping".into(),
            description: Some("No parameters.".into()),
            parameters: json!({"type": "object", "properties": {}}),
        }
    }

    fn call<'a>(
        &'a self,
        input: Value,
        _ctx: &'a ToolCtx,
    ) -> BoxFuture<'a, Result<String, ToolError>> {
        Box::pin(async move { Ok(format!("pong {input}")) })
    }
}

#[tokio::test]
async fn empty_arguments_run_a_no_parameter_tool_with_an_empty_object() {
    let (base, mock) = serve(vec![
        tool_reply("c1", "ping", ""),
        tool_reply("c2", "ping", "  "),
        text_reply("ok"),
    ])
    .await;
    let mut r = LlmRunner::new(
        connect_to(&base),
        vec![Box::new(Ping)],
        Box::new(|_cwd: &Path, model: &str| format!("You are a test agent on {model}.")),
    );
    let (_, host) = turn(&mut r, None).await;
    assert!(host.errors().is_empty(), "{:?}", host.errors());
    let last = mock.body(2);
    let tools: Vec<_> = last["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["role"] == "tool")
        .map(|m| m["content"].clone())
        .collect();
    assert_eq!(tools, vec![json!("pong {}"), json!("pong {}")]);
}

/// Owner 2026-10-30 (job 7b741168): a call whose JSON broke because the reply hit the output
/// cap (`finish_reason: length`) says so and asks for smaller calls; a broken call on a normal
/// finish keeps the plain message.
#[tokio::test]
async fn broken_arguments_at_the_output_cap_ask_for_a_smaller_call() {
    let cut = |id: &str| {
        let call = json!({"index": 0, "id": id, "type": "function",
            "function": {"name": "echo", "arguments": r#"{"text":"a very long"#}});
        let mut frames = vec![frame(json!({"tool_calls": [call]}), None)];
        frames.extend(finish("length"));
        Reply::Sse(frames)
    };
    let (base, _mock) = serve(vec![
        cut("c1"),
        tool_reply("c2", "echo", r#"{"text":"#),
        text_reply("ok"),
    ])
    .await;
    let (_, host) = turn(&mut runner(&base), None).await;
    let errors = host.errors();
    assert!(
        errors[0].0.contains("the reply hit the output token limit"),
        "{errors:?}"
    );
    assert!(errors[0].0.contains("split"), "{errors:?}");
    assert!(
        !errors[1].0.contains("output token limit"),
        "a normal finish keeps the plain message: {errors:?}"
    );
}

#[tokio::test]
async fn an_unrecognized_key_is_rejected_before_the_tool_runs() {
    let (base, mock) = serve(vec![
        tool_reply("c1", "echo", r#"{"text":"hi","txt":"typo"}"#),
        text_reply("ok"),
    ])
    .await;
    let (state, host) = turn(&mut runner(&base), None).await;
    assert_eq!(
        host.errors()[0].0,
        "Invalid parameters for echo:
- (root): Unrecognized key: \"txt\"

Accepted keys: text.

Original tool call input:
{
  \"text\": \"hi\",
  \"txt\": \"typo\"
}\n\nExample of a valid call: {}"
    );
    assert!(!host.kinds().contains(&"tool_result"));
    assert!(
        mock.body(1)["messages"]
            .to_string()
            .contains("Unrecognized key")
    );
    assert!(
        state
            .messages
            .iter()
            .all(|m| !matches!(m, Message::Tool { .. }))
    );
}

#[tokio::test]
async fn think_tags_route_to_reasoning_and_history_keeps_them() {
    let (base, _) = serve(vec![text_reply("<think>plan it</think>The answer.")]).await;
    let (state, host) = turn(&mut runner(&base), None).await;
    let reasoning: String = host
        .events
        .iter()
        .filter_map(|e| match e {
            Event::ReasoningChunk { chunk, .. } => Some(chunk.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(reasoning, "plan it");
    assert!(host.events.contains(&Event::Text {
        text: "The answer.".into()
    }));
    assert_eq!(
        state.output,
        Output::Text {
            text: "The answer.".into()
        }
    );
    assert!(
        matches!(&state.messages[1], Message::Assistant { text, .. } if text.contains("<think>"))
    );
}

#[tokio::test]
async fn interrupted_stream_recovers_then_continues() {
    let (base, mock) = serve(vec![cut_reply("Half"), text_reply("Whole.")]).await;
    let (state, host) = turn(&mut runner(&base), None).await;
    assert_eq!(host.errors()[0].1.as_deref(), Some("stream-interrupted"));
    let notes = user_texts(&mock.body(1));
    assert!(
        notes
            .last()
            .unwrap()
            .starts_with("<system>The connection dropped while the response was streaming")
    );
    assert_eq!(
        state.output,
        Output::Text {
            text: "Whole.".into()
        }
    );
}

#[tokio::test]
async fn repeated_interruptions_give_up_after_three_retries() {
    let (base, mock) = serve((0..4).map(|_| cut_reply("x")).collect()).await;
    let (state, _) = turn(&mut runner(&base), None).await;
    assert_eq!(mock.calls(), 4);
    assert_eq!(
        state.output,
        Output::Error {
            message: "The connection kept dropping mid-response after several retries. Please check your network connection and try again.".into(),
            kind: None
        }
    );
}

/// Reasoning only, then a normal stop: an output-limit step (no text, no tool call).
fn reasoning_only_reply() -> Reply {
    let mut frames = vec![frame(json!({"reasoning_content": "thinking"}), None)];
    frames.extend(finish("stop"));
    Reply::Sse(frames)
}

#[tokio::test]
async fn a_reasoning_only_stream_recovers_once() {
    let (base, mock) = serve(vec![reasoning_only_reply(), text_reply("DONE")]).await;
    let (state, host) = turn(&mut runner(&base), None).await;
    let errors = host.errors();
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].1.as_deref(), Some("output-limit"));
    assert_eq!(mock.calls(), 2);
    assert_eq!(
        state.output,
        Output::Text {
            text: "DONE".into()
        }
    );
}

#[tokio::test]
async fn a_second_reasoning_only_stream_gives_up() {
    let (base, mock) = serve(vec![reasoning_only_reply(), reasoning_only_reply()]).await;
    let (state, _) = turn(&mut runner(&base), None).await;
    assert_eq!(mock.calls(), 2);
    let Output::Error { message, .. } = state.output else {
        panic!("expected an error, got {:?}", state.output);
    };
    assert!(
        message.contains("The model ended after reasoning without producing a response"),
        "{message}"
    );
}

/// Stands in for `agent`: always answers a format error, like a call with no task.
struct FakeAgent;

impl Tool for FakeAgent {
    fn def(&self) -> ToolDef {
        ToolDef {
            name: "agent".into(),
            description: None,
            parameters: json!({"type": "object", "properties": {"description": {"type": "string"}, "work_item": {"type": "string"}, "goal": {"type": "string"}}, "required": ["description"]}),
        }
    }

    fn call<'a>(
        &'a self,
        _input: Value,
        _ctx: &'a ToolCtx,
    ) -> BoxFuture<'a, Result<String, ToolError>> {
        Box::pin(async {
            Err(ToolError::Invalid(
                "Invalid parameters for agent: no task".into(),
            ))
        })
    }
}

fn agent_runner(base: &str) -> LlmRunner {
    LlmRunner::new(
        connect_to(base),
        vec![Box::new(FakeAgent), Box::new(Echo)],
        Box::new(|_cwd: &Path, model: &str| format!("You are a test agent on {model}.")),
    )
}

fn taskless(n: usize) -> Reply {
    tool_reply(
        &format!("a{n}"),
        "agent",
        &format!(r#"{{"description":"d{n}"}}"#),
    )
}

#[tokio::test]
async fn missing_task_four_calls_in_a_row_stop_the_run() {
    let (base, mock) = serve((0..4).map(taskless).collect()).await;
    let (state, _) = turn(&mut agent_runner(&base), None).await;
    assert_eq!(mock.calls(), 4);
    let Output::Error { message, .. } = state.output else {
        panic!("expected an error, got {:?}", state.output);
    };
    assert!(
        message.contains("stopped after 4 `agent` calls in a row without a task"),
        "{message}"
    );
    assert!(
        message.contains("received keys: [description]"),
        "{message}"
    );
}

#[tokio::test]
async fn missing_task_streak_resets_on_another_call() {
    let mut replies: Vec<Reply> = (0..3).map(taskless).collect();
    replies.push(tool_reply("e1", "echo", r#"{"text":"hi"}"#));
    replies.extend((3..6).map(taskless));
    replies.push(text_reply("done"));
    let (base, mock) = serve(replies).await;
    let (state, _) = turn(&mut agent_runner(&base), None).await;
    assert_eq!(mock.calls(), 8);
    assert_eq!(
        state.output,
        Output::Text {
            text: "done".into()
        }
    );
}

/// Flat brief keys are a task: five calls in a row neither trip the missing-task stop nor error
/// on the key check; the run reaches the tool and ends on the model's text.
#[tokio::test]
async fn flat_brief_calls_are_not_missing_a_task() {
    let mut replies: Vec<Reply> = (0..5)
        .map(|n| {
            tool_reply(
                &format!("f{n}"),
                "agent",
                &format!(r#"{{"description":"d{n}","work_item":"W1","goal":"g"}}"#),
            )
        })
        .collect();
    replies.push(text_reply("done"));
    let (base, mock) = serve(replies).await;
    let (state, host) = turn(&mut agent_runner(&base), None).await;
    assert_eq!(mock.calls(), 6);
    assert_eq!(
        state.output,
        Output::Text {
            text: "done".into()
        }
    );
    assert!(
        host.errors()
            .iter()
            .all(|e| !e.0.contains("Unrecognized key")),
        "{:?}",
        host.errors()
    );
}

/// A format error carries a valid-call example; a cut-off call and an unknown tool do not.
#[tokio::test]
async fn example_follows_a_format_error_but_not_a_cut_off_or_unknown_tool() {
    let capped = {
        let call = json!({"index": 0, "id": "c3", "type": "function",
            "function": {"name": "echo", "arguments": r#"{"text":"long"#}});
        let mut frames = vec![frame(json!({"tool_calls": [call]}), None)];
        frames.extend(finish("length"));
        Reply::Sse(frames)
    };
    let (base, _) = serve(vec![
        tool_reply("c1", "echo", r#"{"txt":"typo"}"#),
        tool_reply("c2", "echo", r#"{"text":"#),
        capped,
        tool_reply("c4", "nope", "{}"),
        text_reply("ok"),
    ])
    .await;
    let (_, host) = turn(&mut runner(&base), None).await;
    let errors = host.errors();
    assert!(
        errors[0].0.contains("Example of a valid call: {}"),
        "{errors:?}"
    );
    assert!(
        errors[1].0.contains("Example of a valid call:"),
        "{errors:?}"
    );
    assert!(
        !errors[2].0.contains("Example of a valid call:"),
        "{errors:?}"
    );
    assert!(
        !errors[3].0.contains("Example of a valid call:"),
        "{errors:?}"
    );
}

/// Job 784974bf (2026-11-13): cc-api relayed four 503s in a row, `with_retries` gave up with a
/// `Retry` and the run died with `Agent run error: Failed after 4 attempts`. The exhausted retry
/// is still a provider error: the step recovers and the next call answers.
#[tokio::test]
async fn exhausted_503_retries_recover_as_a_provider_error() {
    let outage = (0..4).map(|_| {
        Reply::Status(
            StatusCode::SERVICE_UNAVAILABLE,
            r#"{"error":{"message":"credential validation failed","type":"api_error"}}"#.into(),
        )
    });
    let (base, mock) = serve(outage.chain([text_reply("Back.")]).collect()).await;
    let (state, host) = turn(&mut runner(&base), None).await;
    assert_eq!(mock.calls(), 5);
    assert_eq!(host.errors()[0].1.as_deref(), Some("provider-error"));
    assert!(
        host.errors()[0].0.contains("credential validation failed"),
        "{:?}",
        host.errors()[0]
    );
    assert_eq!(
        state.output,
        Output::Text {
            text: "Back.".into()
        }
    );
}

#[tokio::test]
async fn non_retryable_provider_error_ends_the_run() {
    let (base, _) = serve(vec![Reply::Status(
        StatusCode::UNAUTHORIZED,
        "bad key".into(),
    )])
    .await;
    let (state, _) = turn(&mut runner(&base), None).await;
    let Output::Error { message, .. } = state.output else {
        panic!("error output")
    };
    assert!(message.starts_with("Agent run error: "), "{message}");
}

/// The profile client: `reasoning_effort: high` rides every body; provider `deepseek`.
fn effort_runner(base: &str) -> LlmRunner {
    let base = base.to_string();
    let mut runner = LlmRunner::new(
        Box::new(move |model: &str| {
            let mut config =
                ClientConfig::openai_compatible(&base, None, model).map_err(|e| e.to_string())?;
            config.extra_body = json!({"reasoning_effort": "high"}).as_object().cloned();
            LlmClient::new(config).map_err(|e| e.to_string())
        }),
        vec![Box::new(Echo)],
        Box::new(|_cwd: &Path, _model: &str| "sys".into()),
    );
    runner.provider = "deepseek".into();
    runner
}

fn bad_request() -> Reply {
    Reply::Status(
        StatusCode::BAD_REQUEST,
        r#"{"error":{"message":"unknown field"}}"#.into(),
    )
}

#[tokio::test]
async fn a_400_on_an_optional_field_warns_and_retries_once_without_it() {
    let (base, mock) = serve(vec![bad_request(), text_reply("Done.")]).await;
    let (state, host) = turn(&mut effort_runner(&base), None).await;
    assert_eq!(
        state.output,
        Output::Text {
            text: "Done.".into()
        }
    );
    assert_eq!(mock.body(0)["reasoning_effort"], "high");
    assert_eq!(mock.body(1).get("reasoning_effort"), None);
    assert_eq!(
        host.errors(),
        vec![(
            "⚠️ deepseek: reasoning_effort not supported (HTTP 400)".to_string(),
            Some("unsupported".to_string())
        )]
    );
}

#[tokio::test]
async fn a_400_on_an_image_drops_images_for_the_rest_of_the_run() {
    let (base, mock) = serve(vec![bad_request(), text_reply("Done.")]).await;
    let previous = RunState {
        messages: vec![
            Message::User("look".into()),
            Message::Image {
                media_type: "image/png".into(),
                data: "aGk=".into(),
            },
            Message::Assistant {
                text: "seen".into(),
                reasoning: String::new(),
                tool_calls: vec![],
            },
        ],
        output: Output::Text {
            text: "seen".into(),
        },
        system: "sys".into(),
        ended_at: None,
    };
    let mut r = runner(&base);
    r.provider = "llamacpp".into();
    let (state, host) = turn(&mut r, Some(previous)).await;
    assert_eq!(
        state.output,
        Output::Text {
            text: "Done.".into()
        }
    );
    let has_image = |body: Value| body.to_string().contains("aGk=");
    assert!(has_image(mock.body(0)));
    assert!(!has_image(mock.body(1)));
    assert_eq!(
        host.errors()[0].0,
        "⚠️ llamacpp: image input not supported (HTTP 400)"
    );
}

#[tokio::test]
async fn a_second_400_ends_the_run_with_the_provider_error() {
    let (base, mock) = serve(vec![bad_request(), bad_request()]).await;
    let (state, _) = turn(&mut effort_runner(&base), None).await;
    let Output::Error { message, .. } = state.output else {
        panic!("error output")
    };
    assert!(message.starts_with("Agent run error: "), "{message}");
    assert_eq!(mock.calls(), 2);
}

/// Owner 2026-11-16: the bot's cc-api answered a capped account with a 400, so a profile with an
/// effort led every such reply with `reasoning_effort not supported (HTTP 400)`. The cap is a 429
/// with a `retry-after` far past a minute: no optional-field guess, no retry, the server's own
/// text is the error.
#[tokio::test]
async fn a_long_rate_limit_is_neither_a_feature_guess_nor_retried() {
    let (base, mock) = serve(vec![Reply::Limited(
        "account at its cap (7-day) · resets 02:59".into(),
        518_400,
    )])
    .await;
    let (state, host) = turn(&mut effort_runner(&base), None).await;
    let Output::Error { message, .. } = state.output else {
        panic!("error output")
    };
    assert_eq!(
        message,
        "Agent run error: account at its cap (7-day) · resets 02:59"
    );
    assert_eq!(host.errors(), vec![], "no unsupported-field warning");
    assert_eq!(mock.calls(), 1);
    assert_eq!(mock.body(0)["reasoning_effort"], "high", "the effort stays");
}

#[tokio::test]
async fn a_400_with_no_optional_field_is_not_retried() {
    let (base, mock) = serve(vec![bad_request()]).await;
    let (state, _) = turn(&mut runner(&base), None).await;
    assert!(matches!(state.output, Output::Error { .. }));
    assert_eq!(mock.calls(), 1);
}

#[tokio::test]
async fn step_budget_ends_the_turn_with_the_warning() {
    let (base, mock) = serve(vec![tool_reply("c1", "echo", r#"{"text":"a"}"#)]).await;
    let mut runner = runner(&base);
    runner.max_steps = 1;
    let (state, host) = turn(&mut runner, None).await;
    assert_eq!(mock.calls(), 1);
    assert_eq!(
        state.output,
        Output::Text {
            text: STEP_WARNING.into()
        }
    );
    assert!(host.events.contains(&Event::Text {
        text: STEP_WARNING.into()
    }));
    assert!(
        matches!(state.messages.last(), Some(Message::User(t)) if t.contains("too many times in a row"))
    );
}

#[tokio::test]
async fn first_snapshot_is_the_interrupted_state() {
    let (base, _) = serve(vec![text_reply("Done.")]).await;
    let (_, host) = turn(&mut runner(&base), None).await;
    let first = &host.snapshots[0];
    assert_eq!(
        first.output,
        Output::Error { message: "The session ended before this response completed. Partial progress has been preserved.".into(), kind: None }
    );
    assert!(matches!(&first.messages[0], Message::User(t) if t == "do it"));
}

/// `!kill` is a hard tree kill (M5.11): the session file is the last snapshot, so every step
/// that changed history must be on disk before the next (possibly long) model call.
#[tokio::test]
async fn every_step_is_snapshotted_before_the_next_model_call() {
    let (base, _) = serve(vec![
        tool_reply("c1", "echo", r#"{"text":"hi"}"#),
        text_reply("Done."),
    ])
    .await;
    let (_, host) = turn(&mut runner(&base), None).await;
    let after_tool = host
        .snapshots
        .iter()
        .find(|s| s.messages.iter().any(|m| matches!(m, Message::Tool { .. })))
        .unwrap_or_else(|| {
            panic!(
                "no snapshot holds the tool step: {} snapshots",
                host.snapshots.len()
            )
        });
    assert!(
        matches!(after_tool.messages.last(), Some(Message::User(t)) if t.contains("The session ended before this response completed")),
        "{:?}",
        after_tool.messages.last()
    );
}

#[tokio::test]
async fn system_prompt_is_built_once_then_frozen_with_a_fresh_date() {
    let (base, mock) = serve(vec![text_reply("one"), text_reply("two")]).await;
    let built = Arc::new(Mutex::new(0));
    let count = built.clone();
    let mut runner = LlmRunner::new(
        connect_to(&base),
        vec![],
        Box::new(move |_cwd: &Path, _model: &str| {
            *count.lock().unwrap() += 1;
            "Date: {{HARNESS_CURRENT_DATE}}.".to_string()
        }),
    );
    let (first, _) = turn(&mut runner, None).await;
    assert_eq!(
        harness::session::split_system(&first.system),
        (Some("base3"), "Date: {{HARNESS_CURRENT_DATE}}.")
    );
    assert!(
        first
            .messages
            .iter()
            .all(|m| !matches!(m, Message::System(_)))
    );
    let first_system = first.system.clone();
    let (second, _) = turn(&mut runner, Some(first)).await;
    assert_eq!(*built.lock().unwrap(), 1);
    assert_eq!(second.system, first_system);
    let today = chrono::Local::now()
        .date_naive()
        .format("%B %-d, %Y")
        .to_string();
    assert_eq!(mock.calls(), 2);
    for i in 0..2 {
        assert_eq!(
            mock.body(i)["messages"][0]["content"],
            format!("Date: {today}.")
        );
    }
}

/// A mode switch changes `--agent` on a live session: the template built for another agent is
/// rebuilt for this one; an untagged template (a file from before the tag) is rebuilt once and
/// tagged; a template tagged for this agent is reused.
#[tokio::test]
async fn system_prompt_is_rebuilt_when_the_agent_changes() {
    let (base, mock) = serve(vec![
        text_reply("one"),
        text_reply("two"),
        text_reply("three"),
        text_reply("four"),
    ])
    .await;
    let built = Arc::new(Mutex::new(0));
    let count = built.clone();
    let mut runner = LlmRunner::new(
        connect_to(&base),
        vec![],
        Box::new(move |_cwd: &Path, _model: &str| {
            let mut n = count.lock().unwrap();
            *n += 1;
            format!("build {n}")
        }),
    );
    let (first, _) = turn_as(&mut runner, None, "orchestrator").await;
    assert_eq!(
        harness::session::split_system(&first.system),
        (Some("orchestrator"), "build 1")
    );
    let (second, _) = turn_as(&mut runner, Some(first), "base3").await;
    assert_eq!(*built.lock().unwrap(), 2);
    assert_eq!(
        harness::session::split_system(&second.system),
        (Some("base3"), "build 2")
    );
    assert_eq!(mock.body(1)["messages"][0]["content"], "build 2");
    // Untagged (old session file): rebuilt once for the turn's agent and tagged.
    let old = RunState {
        system: "old template".into(),
        ..second
    };
    let (third, _) = turn_as(&mut runner, Some(old), "orchestrator").await;
    assert_eq!(*built.lock().unwrap(), 3);
    assert_eq!(
        harness::session::split_system(&third.system),
        (Some("orchestrator"), "build 3")
    );
    assert_eq!(mock.body(2)["messages"][0]["content"], "build 3");
    // Same agent tag: reused, no build, the tag line never reaches the model.
    let third_system = third.system.clone();
    let (fourth, _) = turn_as(&mut runner, Some(third), "orchestrator").await;
    assert_eq!(*built.lock().unwrap(), 3);
    assert_eq!(fourth.system, third_system);
    assert_eq!(mock.body(3)["messages"][0]["content"], "build 3");
}

fn overflow_reply() -> Reply {
    Reply::Status(
        StatusCode::BAD_REQUEST,
        json!({"error": {"message": "This model's maximum context length is 131072 tokens. However, you requested 140000 tokens."}}).to_string(),
    )
}

fn earlier_turn() -> RunState {
    RunState {
        messages: vec![
            Message::User("earlier".into()),
            Message::Assistant {
                text: "ok".into(),
                reasoning: String::new(),
                tool_calls: vec![],
            },
        ],
        output: Output::Text { text: "ok".into() },
        system: String::new(),
        ended_at: None,
    }
}

#[tokio::test]
async fn context_overflow_compacts_and_retries_the_step_once() {
    let (base, mock) = serve(vec![overflow_reply(), text_reply("Fits now.")]).await;
    let (state, host) = turn(&mut runner(&base), Some(earlier_turn())).await;
    assert_eq!(
        state.output,
        Output::Text {
            text: "Fits now.".into()
        }
    );
    assert!(state.ended_at.is_some());
    assert!(host.errors().is_empty(), "{:?}", host.errors());
    assert_eq!(mock.calls(), 2);
    let retried = user_texts(&mock.body(1));
    assert!(
        retried[0].starts_with("<conversation_summary>"),
        "{retried:?}"
    );
    assert_eq!(retried[1], "earlier", "kept in the verbatim tail");
    assert_eq!(retried.last().unwrap(), "do it");
}

#[tokio::test]
async fn second_context_overflow_ends_the_run() {
    let (base, mock) = serve(vec![overflow_reply(), overflow_reply()]).await;
    let (state, _) = turn(&mut runner(&base), Some(earlier_turn())).await;
    let Output::Error { message, .. } = state.output else {
        panic!("error output")
    };
    assert!(message.contains("maximum context length"), "{message}");
    assert_eq!(mock.calls(), 2);
}

#[tokio::test]
async fn prompt_hook_appends_its_block_to_this_turns_prompt() {
    let (base, mock) = serve(vec![text_reply("One."), text_reply("Two.")]).await;
    let mut r = runner(&base);
    type Seen = Arc<Mutex<Vec<(String, usize, Vec<String>)>>>;
    let seen: Seen = Arc::default();
    let log = seen.clone();
    r.prompt_hook = Some(Box::new(
        move |prompt: &str, history: &[Message], tools: &[String]| {
            log.lock()
                .unwrap()
                .push((prompt.to_owned(), history.len(), tools.to_vec()));
            (history.is_empty()).then(|| "[Memory review] look back".to_owned())
        },
    ));
    let (state, _) = turn(&mut r, None).await;
    assert_eq!(
        user_texts(&mock.body(0)),
        ["do it\n\n[Memory review] look back"]
    );
    assert_eq!(
        state.messages[0],
        Message::User("do it\n\n[Memory review] look back".into())
    );
    // No block: the prompt goes out as typed.
    let (_, _) = turn(&mut r, Some(state)).await;
    assert_eq!(user_texts(&mock.body(1)).last().unwrap(), "do it");
    let seen = seen.lock().unwrap();
    assert_eq!(seen[0], ("do it".into(), 0, vec!["echo".to_string()]));
    assert_eq!(seen[1].1, 2);
}

// Media handling: the tool message carries the JSON text part, the picture
// follows all tool results as a user `image_url` message; the event output has no base64.
#[tokio::test]
async fn read_files_image_result_is_text_then_a_user_image_message() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("shot.png");
    // Real PNG bytes: the media type is sniffed from them (M5.12r), not the extension.
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbImage::new(1, 1)
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    let png = png.into_inner();
    std::fs::write(&file, &png).unwrap();
    let b64 = {
        use base64::Engine as _;
        base64::engine::general_purpose::STANDARD.encode(&png)
    };
    let args = json!({ "paths": [file.to_string_lossy()] }).to_string();
    let (base, mock) = serve(vec![
        tool_reply("c1", "read_files", &args),
        text_reply("Seen."),
    ])
    .await;
    let mut runner = LlmRunner::new(
        connect_to(&base),
        vec![Box::new(harness::tools::files::ReadFiles)],
        Box::new(|_cwd: &Path, _model: &str| "sys".into()),
    );
    let (state, host) = turn(&mut runner, None).await;
    let messages = mock.body(1)["messages"].as_array().unwrap().clone();
    let tool_at = messages.iter().position(|m| m["role"] == "tool").unwrap();
    let listed = messages[tool_at]["content"].as_str().unwrap();
    assert!(
        listed.contains("[IMAGE]") && !listed.contains(&b64),
        "{listed}"
    );
    assert_eq!(
        messages[tool_at + 1],
        json!({"role": "user", "content": [{"type": "image_url", "image_url": {"url": format!("data:image/png;base64,{b64}")}}]})
    );
    assert!(host.events.iter().any(|e| matches!(e,
        Event::ToolResult { output, .. } if output.contains("[IMAGE]") && !output.contains(&b64))));
    assert!(state.messages.iter().any(|m| matches!(m,
        Message::Image { media_type, data } if media_type == "image/png" && *data == b64)));
}

/// Job 09bdfabf (2026-11-04): every screenshot rode along in every request until 16 of them
/// (7.9 MB) outgrew the cc-api body cap (`Payload Too Large`). Past 20 pictures the oldest go,
/// down to the newest 10, each replaced in place (the request keeps its length) and the session
/// saved trimmed.
#[tokio::test]
async fn a_history_past_the_picture_limit_sends_only_the_newest_ten() {
    let mut messages = vec![Message::User("earlier".into())];
    messages.extend((0..21).map(|n| Message::Image {
        media_type: "image/png".into(),
        data: format!("PIC{n}"),
    }));
    let previous = RunState {
        messages,
        output: Output::Text { text: "ok".into() },
        system: String::new(),
        ended_at: None,
    };
    let (base, mock) = serve(vec![text_reply("Seen.")]).await;
    let (state, _host) = turn(&mut runner(&base), Some(previous)).await;
    let sent = mock.body(0)["messages"].as_array().unwrap().clone();
    let urls: Vec<&str> = sent
        .iter()
        .filter_map(|m| m["content"][0]["image_url"]["url"].as_str())
        .collect();
    let newest: Vec<String> = (11..21)
        .map(|n| format!("data:image/png;base64,PIC{n}"))
        .collect();
    assert_eq!(urls, newest);
    assert_eq!(sent.len(), 1 + 22 + 1, "system + history + prompt");
    let kept = state
        .messages
        .iter()
        .filter(|m| matches!(m, Message::Image { .. }))
        .count();
    assert_eq!(kept, 10);
}

/// A tool whose result alone pushes the context past the cache-expiry floor (140000 tokens).
struct Blob;

impl Tool for Blob {
    fn def(&self) -> ToolDef {
        ToolDef {
            name: "blob".into(),
            description: Some("Return a large text.".into()),
            parameters: json!({"type": "object", "properties": {}}),
        }
    }

    fn call<'a>(
        &'a self,
        _input: Value,
        _ctx: &'a ToolCtx,
    ) -> BoxFuture<'a, Result<String, ToolError>> {
        Box::pin(async { Ok(" word".repeat(130_000)) })
    }
}

#[tokio::test]
async fn an_old_cache_gap_does_not_compact_a_later_step_of_the_same_turn() {
    let (base, mock) = serve(vec![tool_reply("c1", "blob", "{}"), text_reply("Read it.")]).await;
    let mut runner = LlmRunner::new(
        connect_to(&base),
        vec![Box::new(Blob)],
        Box::new(|_cwd: &Path, model: &str| format!("You are a test agent on {model}.")),
    );
    // The previous turn ended 2 h ago: a cold cache for step 1 only (too small to compact there).
    let previous = RunState {
        ended_at: Some(chrono::Utc::now().timestamp_millis() - 2 * 3_600_000),
        ..earlier_turn()
    };
    let (state, _) = turn(&mut runner, Some(previous)).await;
    assert_eq!(
        state.output,
        Output::Text {
            text: "Read it.".into()
        }
    );
    assert_eq!(mock.calls(), 2);
    // Step 2 runs on the cache step 1 just warmed: no cache-expiry compaction.
    let second = user_texts(&mock.body(1));
    assert_eq!(
        second[0], "earlier",
        "step 2 was compacted: {:.80}",
        second[0]
    );
}

#[tokio::test]
async fn tools_for_builds_the_turns_tools_from_the_turn_cwd() {
    let (base, mock) = serve(vec![text_reply("Done.")]).await;
    let mut r = LlmRunner::new(
        connect_to(&base),
        Vec::new(),
        Box::new(|_cwd: &Path, _model: &str| String::new()),
    );
    let seen = Arc::new(Mutex::new(Vec::<PathBuf>::new()));
    let log = seen.clone();
    r.tools_for = Some(Box::new(move |cwd: &Path| {
        log.lock().unwrap().push(cwd.to_path_buf());
        vec![Box::new(Echo) as Box<dyn Tool>]
    }));
    turn(&mut r, None).await;
    assert_eq!(*seen.lock().unwrap(), [PathBuf::from(".")]);
    assert_eq!(mock.body(0)["tools"][0]["function"]["name"], "echo");
}

#[tokio::test]
async fn a_stalled_stream_ends_with_the_idle_timeout_text_the_bot_retries_on() {
    let (base, mock) = serve(vec![Reply::Stall]).await;
    let connect: harness::run::Connect = Box::new(move |model: &str| {
        let mut config = ClientConfig::openai_compatible(&base, Some("test-key".into()), model)
            .map_err(|e| e.to_string())?;
        config.guards.idle_timeout = std::time::Duration::from_millis(300);
        LlmClient::new(config).map_err(|e| e.to_string())
    });
    let mut r = LlmRunner::new(
        connect,
        vec![Box::new(Echo)],
        Box::new(|_cwd: &Path, _model: &str| String::new()),
    );
    let (state, _) = turn(&mut r, None).await;
    assert_eq!(mock.calls(), 1, "an idle trip is never retried in-process");
    let Output::Error { message, .. } = state.output else {
        panic!("error output")
    };
    // The bot's `harness::IDLE_TIMEOUT_MARK` (the fetch idle-timeout user message).
    assert!(
        message.starts_with("Connection timed out: no data was received"),
        "{message}"
    );
}

/// A host tool that answers a picture parts array (`media()` decides who is split).
struct Snap(bool);

impl Tool for Snap {
    fn def(&self) -> ToolDef {
        ToolDef {
            name: "snap".into(),
            description: Some("Take a picture.".into()),
            parameters: json!({"type": "object"}),
        }
    }

    fn media(&self) -> bool {
        self.0
    }

    fn call<'a>(
        &'a self,
        _input: Value,
        _ctx: &'a ToolCtx,
    ) -> BoxFuture<'a, Result<String, ToolError>> {
        Box::pin(async move {
            Ok(json!([
                {"type": "json", "value": "[IMAGE] shot"},
                {"type": "media", "data": "QUJD", "mediaType": "image/jpeg"},
            ])
            .to_string())
        })
    }
}

/// 2026-11-07 (Roblox `screen_capture`): any tool with `media()` gets the `read_files` split —
/// the json part is the tool message, the picture a user image message; without `media()` the
/// same output stays the plain tool text.
#[tokio::test]
async fn a_media_host_tool_result_is_text_then_a_user_image_message() {
    for media in [true, false] {
        let (base, mock) = serve(vec![tool_reply("c1", "snap", "{}"), text_reply("Seen.")]).await;
        let mut runner = LlmRunner::new(
            connect_to(&base),
            vec![Box::new(Snap(media))],
            Box::new(|_cwd: &Path, _model: &str| "sys".into()),
        );
        turn(&mut runner, None).await;
        let messages = mock.body(1)["messages"].as_array().unwrap().clone();
        let tool_at = messages.iter().position(|m| m["role"] == "tool").unwrap();
        let content = messages[tool_at]["content"].as_str().unwrap();
        if media {
            assert_eq!(content, "[IMAGE] shot");
            assert_eq!(
                messages[tool_at + 1]["content"][0]["image_url"]["url"],
                "data:image/jpeg;base64,QUJD"
            );
        } else {
            assert!(content.contains("\"mediaType\""), "{content}");
            assert_ne!(
                messages.get(tool_at + 1).map(|m| &m["role"]),
                Some(&json!("user"))
            );
        }
    }
}

/// Owner 2026-11-17 (thread TH17: 4 background agents started, the model scheduled
/// a wakeup and answered; the turn end killed all 4 ten seconds in): a final answer while a
/// background sub-agent still runs is held, the model is told who runs and to wait with
/// `task_output` or stop it.
#[tokio::test]
async fn a_final_answer_is_held_while_a_background_agent_runs() {
    let (base, mock) = serve(vec![
        text_reply("started, waking up later"),
        text_reply("all agents reported"),
    ])
    .await;
    let mut runner = runner(&base);
    let polls = Arc::new(Mutex::new(0));
    let seen = polls.clone();
    runner.running_agents = Box::new(move || {
        let mut n = seen.lock().unwrap();
        *n += 1;
        if *n == 1 {
            vec![("g76-hp".into(), "bg-t-1".into())]
        } else {
            vec![]
        }
    });
    let (state, _) = turn(&mut runner, None).await;
    assert_eq!(mock.calls(), 2, "the first answer did not end the turn");
    assert_eq!(
        state.output,
        Output::Text {
            text: "all agents reported".into()
        }
    );
    let note = user_texts(&mock.body(1)).pop().unwrap();
    assert!(note.contains("g76-hp (bg-t-1)"), "{note}");
    assert!(note.contains("task_output"), "{note}");
    assert!(note.contains("stop"), "{note}");
}

/// After 3 holds the 4th answer ends the turn anyway (the agents then die with it).
#[tokio::test]
async fn a_final_answer_ends_the_turn_after_three_holds() {
    let (base, mock) = serve(vec![
        text_reply("a1"),
        text_reply("a2"),
        text_reply("a3"),
        text_reply("a4"),
    ])
    .await;
    let mut runner = runner(&base);
    runner.running_agents = Box::new(|| vec![("g76-hp".into(), "bg-t-1".into())]);
    let (state, _) = turn(&mut runner, None).await;
    assert_eq!(mock.calls(), 4);
    assert_eq!(state.output, Output::Text { text: "a4".into() });
}

/// `SAENGHARNESS_EFFICIENCY {json}` lines as parsed JSON.
pub(crate) fn efficiency_lines(host: &TestHost) -> Vec<Value> {
    host.lines
        .iter()
        .filter_map(|l| l.strip_prefix("SAENGHARNESS_EFFICIENCY "))
        .map(|json| serde_json::from_str(json).unwrap())
        .collect()
}

/// P0.4 (docs/designs/token-efficiency.md, rules C1-C5): without compaction every request is the
/// previous one plus an appended tail; system and tool list never change.
#[tokio::test]
async fn request_prefix_is_stable_across_tool_steps() {
    let (base, mock) = serve(vec![
        tool_reply("c1", "echo", r#"{"text":"one"}"#),
        tool_reply("c2", "echo", r#"{"text":"two"}"#),
        tool_reply("c3", "echo", r#"{"text":"three"}"#),
        text_reply("Done."),
    ])
    .await;
    let (_, host) = turn(&mut runner(&base), Some(earlier_turn())).await;
    assert_eq!(mock.calls(), 4);
    let bodies: Vec<Value> = (0..4).map(|i| mock.body(i)).collect();
    let sent = |body: &Value| -> Vec<String> {
        body["messages"]
            .as_array()
            .unwrap()
            .iter()
            .map(Value::to_string)
            .collect()
    };
    for (n, pair) in bodies.windows(2).enumerate() {
        let (a, b) = (sent(&pair[0]), sent(&pair[1]));
        assert!(b.len() > a.len(), "request {n} -> {}: no growth", n + 1);
        assert_eq!(
            a[..],
            b[..a.len()],
            "request {n} is not a prefix of {}",
            n + 1
        );
        assert_eq!(pair[0]["tools"].to_string(), pair[1]["tools"].to_string());
        assert_eq!(sent(&pair[0])[0], sent(&pair[1])[0], "system message");
    }
    // Nothing broke the prefix: no usage line names a reason.
    let usage = usage_lines(&host);
    assert_eq!(usage.len(), 4);
    assert!(
        usage.iter().all(|u| u.get("prefix_break").is_none()),
        "{usage:?}"
    );
}

#[tokio::test]
async fn each_tool_result_prints_one_efficiency_line_with_raw_equal_sent() {
    let (base, _) = serve(vec![
        tool_reply("c1", "echo", r#"{"text":"one"}"#),
        tool_reply("c2", "echo", r#"{"text":"two"}"#),
        text_reply("Done."),
    ])
    .await;
    let (_, host) = turn(&mut runner(&base), None).await;
    let lines = efficiency_lines(&host);
    assert_eq!(lines.len(), 2, "{:?}", host.lines);
    for line in &lines {
        assert_eq!(line["tool"], "echo");
        assert_eq!(line["class"], "other");
        assert!(line["raw"].as_u64().unwrap() > 0, "{line}");
        assert_eq!(line["raw"], line["sent"], "{line}");
        assert_eq!(line["stages"], json!([]));
        assert_eq!(line["stashed"], false);
    }
    assert!(
        host.lines
            .iter()
            .any(|l| l
                .starts_with(r#"SAENGHARNESS_EFFICIENCY {"tool":"echo","class":"other","raw":"#)),
        "key order: {:?}",
        host.lines
    );
}

#[tokio::test]
async fn a_compaction_sets_prefix_break_on_the_next_usage_line_only() {
    let (base, _) = serve(vec![
        overflow_reply(),
        tool_reply("c1", "echo", r#"{"text":"hi"}"#),
        text_reply("Fits now."),
    ])
    .await;
    let (_, host) = turn(&mut runner(&base), Some(earlier_turn())).await;
    let usage = usage_lines(&host);
    assert_eq!(usage.len(), 2, "{:?}", host.lines);
    assert_eq!(usage[0]["prefix_break"], "compaction:context_limit");
    assert!(
        usage[1].get("prefix_break").is_none(),
        "reported once: {usage:?}"
    );
    // The Info `op=efficiency.prefix_break` log line is behind HARNESS_LOG_LEVEL (global env,
    // private Logger): not asserted here.
}

/// W3 nit (a): the pre-loop drop of a session that ended mid-call is the break the first usage
/// line reports; a clean previous session reports none.
#[tokio::test]
async fn dropping_unanswered_calls_at_turn_start_names_the_break_on_the_first_usage_line() {
    let previous = RunState {
        messages: vec![
            Message::User("earlier".into()),
            Message::Assistant {
                text: String::new(),
                reasoning: String::new(),
                tool_calls: vec![common::llm::ToolCall {
                    id: "old".into(),
                    name: "echo".into(),
                    arguments: r#"{"text":"x"}"#.into(),
                }],
            },
        ],
        ..earlier_turn()
    };
    let (base, mock) = serve(vec![
        tool_reply("c1", "echo", r#"{"text":"one"}"#),
        text_reply("Done."),
    ])
    .await;
    let (_, host) = turn(&mut runner(&base), Some(previous)).await;
    assert_eq!(mock.calls(), 2);
    let usage = usage_lines(&host);
    assert_eq!(usage[0]["prefix_break"], "drop_unanswered", "{usage:?}");
    assert!(
        usage[1].get("prefix_break").is_none(),
        "reported once: {usage:?}"
    );
}

/// W3 nit (b): an approved `request_tool` unlock names `tool_unlock` on the next usage line only
/// (driven like the `request_tool` tests of `approval.rs`).
#[tokio::test]
async fn request_tool_unlock_sets_tool_unlock_on_the_next_usage_line() {
    let tmp = tempfile::tempdir().unwrap();
    let (cwd, session) = (tmp.path().join("repo"), tmp.path().join("session"));
    std::fs::create_dir_all(&cwd).unwrap();
    std::fs::create_dir_all(&session).unwrap();
    let (settings, _events) = crate::approval::settings(&["bundle:browser"]);
    crate::approval::decide_when_asked(&session, common::approval::DecisionKind::Once);
    let ask = crate::policy_guard::calls_reply(&[(
        "c1",
        "request_tool",
        json!({"name": "browser", "reason": "log in"}),
    )]);
    let (base, _) = serve(vec![ask, text_reply("done")]).await;
    let mut runner = LlmRunner::new(
        connect_to(&base),
        vec![Box::new(harness::tools::request_tool::RequestTool {
            bundles: vec!["browser".into()],
        })],
        Box::new(|_: &Path, _: &str| "You are a test agent.".into()),
    );
    runner.approval = settings;
    let (_, host) = crate::policy_guard::run_as(&mut runner, "base3", &cwd, &session).await;
    let usage = usage_lines(&host);
    assert_eq!(usage.len(), 2, "{:?}", host.lines);
    assert!(usage[0].get("prefix_break").is_none(), "{usage:?}");
    assert_eq!(usage[1]["prefix_break"], "tool_unlock", "{usage:?}");
}

#[tokio::test]
async fn trimmed_images_and_the_extra_body_retry_name_their_break() {
    let mut messages = vec![Message::User("earlier".into())];
    messages.extend((0..21).map(|n| Message::Image {
        media_type: "image/png".into(),
        data: format!("PIC{n}"),
    }));
    let previous = RunState {
        messages,
        ..earlier_turn()
    };
    let (base, _) = serve(vec![text_reply("Seen.")]).await;
    let (_, host) = turn(&mut runner(&base), Some(previous)).await;
    assert_eq!(usage_lines(&host)[0]["prefix_break"], "trim_images");

    let (base, _) = serve(vec![bad_request(), text_reply("Done.")]).await;
    let (_, host) = turn(&mut effort_runner(&base), None).await;
    assert_eq!(usage_lines(&host)[0]["prefix_break"], "extra_body_retry");
}

/// U1 (design): the schema cost of the default tool sets, printed with `--nocapture`.
#[test]
fn default_tool_sets_have_a_schema_cost() {
    let dir = tempfile::tempdir().unwrap();
    for agent in ["orchestrator", "coder"] {
        let defs: Vec<ToolDef> = harness::tools::all_for(dir.path(), None, agent)
            .iter()
            .map(|t| t.def())
            .collect();
        let tokens = harness::compact::schema_tokens(&defs);
        println!(
            "U1 agent={agent} tools={} schema_tokens={tokens}",
            defs.len()
        );
        assert!(tokens > 0);
    }
}

/// D2: a child session's compaction (here by context overflow) ends with the evidence block, and a
/// second compaction rebuilds it instead of stacking a second copy.
#[tokio::test]
async fn a_childs_compaction_carries_one_evidence_block() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    harness::brief::issue_evidence(
        dir,
        "cargo test x",
        "/wt",
        Some(0),
        5,
        "noise\ntest result: ok. 3 passed\n",
    );
    let run = |base: String, previous: Option<RunState>| async move {
        let agent = agent::resolve("base3", None).unwrap();
        let mut host = TestHost::default();
        let state = runner(&base)
            .run(
                Turn {
                    agent: &agent,
                    prompt: "do it",
                    previous,
                    cwd: dir,
                    session_dir: dir,
                    read_allow: &[],
                    read_allow_all: false,
                },
                &mut host,
            )
            .await
            .unwrap();
        state
    };
    let (base, mock) = serve(vec![overflow_reply(), text_reply("one")]).await;
    let first = run(base, Some(earlier_turn())).await;
    let sent = user_texts(&mock.body(1));
    let want = "Evidence ids issued so far (cite exactly these):\nE1 exit 0 `cargo test x` — test result: ok. 3 passed";
    assert!(sent[0].contains(want), "{sent:?}");
    let (base, mock) = serve(vec![overflow_reply(), text_reply("two")]).await;
    run(base, Some(first)).await;
    let sent = user_texts(&mock.body(1));
    assert_eq!(
        sent.join("\n")
            .matches("Evidence ids issued so far")
            .count(),
        1,
        "{sent:?}"
    );
}

/// Feedback #31: `task_output` of a running background child shows its tool-call and edit counts.
#[tokio::test]
async fn task_output_of_a_running_agent_shows_tool_call_and_edit_counts() {
    use harness::tools::background::{AgentTask, Registry};
    let tmp = tempfile::tempdir().unwrap();
    let events = tmp.path().join("events.jsonl");
    let call =
        |n: &str| json!({"type": "tool_call", "toolCallId": n, "toolName": "x", "input": {}});
    let res = |n: &str, tool: &str, out: &str| json!({"type": "tool_result", "toolCallId": n, "toolName": tool, "output": out});
    let lines = [
        call("1"),
        res("1", "read_file", "{}"),
        call("2"),
        res("2", "write_file", "{\"ok\":true}"),
        call("3"),
        res("3", "str_replace", "{\"errorMessage\":\"no match\"}"),
    ];
    let body: Vec<String> = lines.iter().map(Value::to_string).collect();
    std::fs::write(&events, body.join("\n")).unwrap();
    let sleeper = if cfg!(windows) {
        let mut c = tokio::process::Command::new("ping");
        c.args(["-n", "30", "127.0.0.1"]);
        c
    } else {
        let mut c = tokio::process::Command::new("sleep");
        c.arg("30");
        c
    }
    .stdout(std::process::Stdio::piped())
    .stderr(std::process::Stdio::piped())
    .spawn()
    .unwrap();
    let task = AgentTask {
        name: "coder-1".into(),
        session_file: tmp.path().join("main.json"),
        events_file: events,
        notebook: None,
        brief: None,
    };
    let reg = Registry::default();
    let id = reg.adopt("agent coder-1", sleeper, Some(task));
    let out = reg.output(&id, std::time::Duration::ZERO).await.unwrap();
    let v: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["status"], "running", "{out}");
    assert_eq!(v["progress"], "tool_calls=3 edits=1", "{out}");
    reg.stop(&id).await;
}

/// Triage item 21: an orchestrator's `task_output` of a role child carries the digest, the full
/// text sits in `agents/<name>/result-R<n>.md`; a result with no report line stays whole.
#[tokio::test]
async fn an_orchestrator_task_output_carries_the_digest() {
    use harness::tools::background::{AgentTask, Registry};
    let tmp = tempfile::tempdir().unwrap();
    let s = tmp.path();
    let dir = s.join("agents").join("coder-1");
    std::fs::create_dir_all(&dir).unwrap();
    let record = harness::brief::BriefRecord {
        brief: harness::brief::parse(
            &json!({"work_item": "W1", "kind": "new", "goal": "g",
                "files": {"write": ["src/**"]},
                "acceptance": [{"id": "A1", "criterion": "c", "verify": "v"}]}),
            "coder",
        )
        .unwrap(),
        role: "coder".into(),
        seq: 1,
        ..Default::default()
    };
    let later = chrono::Utc::now().timestamp_millis() + 60_000;
    let save = |text: &str| {
        harness::session::save(
            &harness::session::file_path(&dir, "main"),
            &RunState {
                messages: Vec::new(),
                output: Output::Text { text: text.into() },
                system: String::new(),
                ended_at: Some(later),
            },
        )
        .unwrap();
    };
    let exit0 = || {
        let mut c = if cfg!(windows) {
            let mut c = tokio::process::Command::new("cmd");
            c.args(["/c", "exit 0"]);
            c
        } else {
            let mut c = tokio::process::Command::new("sh");
            c.args(["-c", "exit 0"]);
            c
        };
        c.stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap()
    };
    let task = || AgentTask {
        name: "coder-1".into(),
        session_file: harness::session::file_path(&dir, "main"),
        events_file: dir.join("events.jsonl"),
        notebook: Some(s.to_path_buf()),
        brief: Some(record.clone()),
    };
    async fn ask(reg: &Registry, id: String) -> Value {
        let out = reg.output(&id, std::time::Duration::from_secs(30)).await;
        serde_json::from_str(&out.unwrap()).unwrap()
    }
    let long = format!(
        "Done.\n\n{}\nSAENGHARNESS_REPORT {{\"work_item\":\"W1\",\"status\":\"done\"}}",
        "word ".repeat(4000)
    );
    save(&long);
    let reg = Registry::default();
    let v = ask(&reg, reg.adopt("agent coder-1", exit0(), Some(task()))).await;
    let result = v["result"].as_str().unwrap();
    assert!(
        result.starts_with("Report W1/R1 (coder): status done"),
        "{result}"
    );
    assert!(result.len() < 1500, "{}", result.len());
    assert_eq!(
        std::fs::read_to_string(dir.join("result-R1.md")).unwrap(),
        long
    );
    // No report line: the whole text.
    let _ = std::fs::remove_file(dir.join("result-R1.md"));
    save("plain answer, no report");
    let v = ask(&reg, reg.adopt("agent coder-1", exit0(), Some(task()))).await;
    assert_eq!(v["result"], "plain answer, no report");
    assert!(!dir.join("result-R1.md").exists());
}

/// docs/designs/llm-auth-expired.md D2: a 401 is final after one attempt and tagged `auth`.
#[tokio::test]
async fn auth_401_ends_the_run_after_one_attempt_with_kind_auth() {
    let body = json!({"error": {"message": "This API key has expired. Create a new API key"}});
    let (base, mock) = serve(vec![Reply::Status(
        StatusCode::UNAUTHORIZED,
        body.to_string(),
    )])
    .await;
    let (state, _) = turn(&mut runner(&base), None).await;
    assert_eq!(mock.calls(), 1);
    let Output::Error { message, kind } = state.output else {
        panic!("expected an error, got {:?}", state.output);
    };
    assert!(message.contains("API key has expired"), "{message}");
    assert_eq!(kind.as_deref(), Some("auth"));
}
