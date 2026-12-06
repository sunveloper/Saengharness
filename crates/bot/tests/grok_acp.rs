//! `agy::acp` client in the Grok flavor (`grok agent stdio`, design
//! `docs/designs/grok-cli-backend.md`) against a scripted in-memory agent and recorded exchanges
//! (`grok` 1.0.97, 2026-12-05), plus `grok::features::grok_feature_env`.

use bot::agy::acp::{
    AcpClient, AcpError, Failure, Flavor, GROK_AUTH_API_KEY, GROK_AUTH_CACHED, METHOD_NOT_FOUND,
    Progress, grok_auth_method,
};
use bot::grok::features::grok_feature_env;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, PipeReader, PipeWriter, Write};
use std::thread::JoinHandle;
use std::time::Duration;

/// The agent side: reads what the client wrote, writes what the script says.
struct Agent {
    from_client: BufReader<PipeReader>,
    to_client: PipeWriter,
}

impl Agent {
    fn recv(&mut self) -> Value {
        let mut line = String::new();
        self.from_client.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap_or_else(|e| panic!("bad line {line:?}: {e}"))
    }
    fn send(&mut self, v: Value) {
        writeln!(self.to_client, "{v}").unwrap();
    }
    fn reply(&mut self, req: &Value, result: Value) {
        self.send(json!({"jsonrpc": "2.0", "id": req["id"], "result": result}));
    }
    fn error(&mut self, req: &Value, error: Value) {
        self.send(json!({"jsonrpc": "2.0", "id": req["id"], "error": error}));
    }
    fn update(&mut self, session: &str, update: Value) {
        self.send(json!({"jsonrpc": "2.0", "method": "session/update",
            "params": {"sessionId": session, "update": update}}));
    }
    /// Answer `initialize` the way grok 1.0.97 does: no `agentInfo`, version in `_meta`.
    fn handshake(&mut self, auth_methods: &[&str]) {
        let req = self.recv();
        assert_eq!(req["method"], "initialize");
        let methods: Vec<Value> = auth_methods.iter().map(|m| json!({"id": m})).collect();
        self.reply(
            &req,
            json!({"protocolVersion": 1,
                "agentCapabilities": {"loadSession": true,
                    "sessionCapabilities": {"list": {}, "resume": {}, "close": {}}},
                "authMethods": methods,
                "_meta": {"agentVersion": "1.0.97", "hostname": "example-host"}}),
        );
    }
}

type Client = AcpClient<PipeWriter>;

/// Grok-flavor client with no env (no `XAI_API_KEY`) wired to `script` on its own thread.
fn connect<F>(script: F) -> (Client, JoinHandle<Vec<Value>>)
where
    F: FnOnce(&mut Agent) -> Vec<Value> + Send + 'static,
{
    let (client_in, agent_out) = std::io::pipe().unwrap();
    let (agent_in, client_out) = std::io::pipe().unwrap();
    let handle = std::thread::spawn(move || {
        let mut agent = Agent {
            from_client: BufReader::new(agent_in),
            to_client: agent_out,
        };
        script(&mut agent)
    });
    let mut c = AcpClient::with_flavor(BufReader::new(client_in), client_out, Flavor::Grok);
    c.env = Box::new(|_| None);
    (c, handle)
}

fn no_progress() -> impl FnMut(&Progress) {
    |_| {}
}

const PROMPT_TIMEOUT: Duration = Duration::from_secs(10);

// ---- recorded exchanges (grok 1.0.97, signed in, redacted) ----
// `tests/fixtures/grok_acp/*.jsonl`, lines `{"dir":"out"|"in","msg"}` as in `tests/fixtures/agy_acp/`.
// Noise trimmed: `_x.ai/session/setup`, `_x.ai/models|announcements|settings/update`,
// `_x.ai/queue|sessions/changed`, `available_commands_update`, tool `rawInput`/`content`.

const REC_CWD: &str = "C:/example/work";
const REC_SESSION: &str = "00000000-0000-4000-8000-000000000004";
// `signed_in_new_prompt`: initialize, authenticate, session/new, set model, PONG prompt.
// `signed_in_resume_tool`: a second process resumes the session; the prompt writes a file (one
// `session/request_permission`), then answers DONE. Two model calls.
// `signed_in_resume_gone`: resume of an id the CLI no longer has.
// `auth_required`: `GROK_HOME` = an empty dir; `cached_token` is not advertised.

/// Replay `tests/fixtures/grok_acp/<name>`: each client line must match the recorded request's
/// method and params (initialize: method only); the recorded agent lines up to the next request
/// are sent back. `tail` runs after the recording (scripted continuation).
fn replay_then<F>(name: &str, tail: F) -> (Client, JoinHandle<Vec<Value>>)
where
    F: FnOnce(&mut Agent, &mut Vec<Value>) + Send + 'static,
{
    let path = format!(
        "{}/../../tests/fixtures/grok_acp/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    let mut steps: Vec<(Value, Vec<Value>)> = Vec::new();
    for line in std::fs::read_to_string(&path).unwrap().lines() {
        let v: Value =
            serde_json::from_str(line).unwrap_or_else(|e| panic!("bad fixture {line}: {e}"));
        if v["dir"] == "out" {
            steps.push((v["msg"].clone(), Vec::new()));
        } else {
            steps.last_mut().unwrap().1.push(v["msg"].clone());
        }
    }
    connect(move |a| {
        let mut seen = Vec::new();
        for (want, answers) in steps {
            let got = a.recv();
            assert_eq!(got["method"], want["method"], "got {got}");
            if want["method"] != "initialize" {
                assert_eq!(got["params"], want["params"]);
            }
            for answer in answers {
                a.send(answer);
            }
            seen.push(got);
        }
        tail(a, &mut seen);
        seen
    })
}

fn replay(name: &str) -> (Client, JoinHandle<Vec<Value>>) {
    replay_then(name, |_, _| {})
}

#[test]
fn recorded_new_session_pong_reads_usage_from_meta() {
    let (mut c, agent) = replay("signed_in_new_prompt.jsonl");
    let init = c.initialize().unwrap().clone();
    assert!(init.load_session && init.resume);
    assert_eq!(init.auth_methods, [GROK_AUTH_CACHED, "grok.com"]);
    assert_eq!(init.agent_version.as_deref(), Some("1.0.97"));
    let s = c.open_session(REC_CWD, None).unwrap();
    assert_eq!((s.id.as_str(), s.reopened), (REC_SESSION, false));
    assert_eq!(s.current_model.as_deref(), Some("grok-4.7"));
    assert_eq!(s.models.len(), 4);
    assert_eq!(s.effort_config_id.as_deref(), Some("reasoning_effort"));
    assert_eq!(s.efforts, ["xhigh", "high", "medium", "low"]);
    c.apply_pick(&s, Some("grok-4.7-build-fast"), None).unwrap();
    let out = c
        .prompt(
            &s.id,
            "Reply with exactly the word PONG and nothing else.",
            PROMPT_TIMEOUT,
            &mut no_progress(),
        )
        .unwrap();
    assert_eq!(
        (out.text.as_str(), out.stop_reason.as_str()),
        ("PONG", "end_turn")
    );
    assert_eq!(out.failure, None);
    let t = &out.usage.tokens;
    // inputTokens 18541 includes the 1664 cached reads.
    assert_eq!(
        (
            t.input,
            t.output,
            t.cache_read,
            t.cache_write_5m,
            out.usage.reasoning
        ),
        (16877, 32, 1664, 0, 30)
    );
    assert_eq!(out.usage.calls, 1);
    // 695560000 ticks; 1 tick = 1e-10 USD.
    let cost = out.usage.reported_cost.unwrap();
    assert!((cost - 0.069556).abs() < 1e-9, "{cost}");
    agent.join().unwrap();
}

#[test]
fn recorded_resume_tool_turn_answers_permission_and_counts_two_calls() {
    let (mut c, agent) = replay("signed_in_resume_tool.jsonl");
    c.initialize().unwrap();
    let s = c.open_session(REC_CWD, Some(REC_SESSION)).unwrap();
    assert_eq!((s.id.as_str(), s.reopened), (REC_SESSION, true));
    assert_eq!(s.current_model.as_deref(), Some("grok-4.7-build-fast"));
    let mut tools = Vec::new();
    let out = c
        .prompt(
            &s.id,
            "Use your file write tool to create a file named hello.txt containing the text hi in the current directory, then reply DONE.",
            PROMPT_TIMEOUT,
            &mut |p| {
                if matches!(p, Progress::Tool { .. }) {
                    tools.push(p.clone());
                }
            },
        )
        .unwrap();
    assert!(out.text.ends_with(".DONE"), "{}", out.text);
    assert_eq!(out.failure, None);
    assert_eq!(out.usage.calls, 2);
    assert_eq!(out.usage.tokens.input, 37385 - 20096);
    let cost = out.usage.reported_cost.unwrap();
    assert!((cost - 0.090596).abs() < 1e-9, "{cost}");
    assert_eq!(tools.len(), 3, "{tools:?}");
    let seen = agent.join().unwrap();
    assert_eq!(seen[2]["method"], "session/resume");
    // The shared permission_answer prefers allow_always.
    assert_eq!(seen[4]["id"], 0);
    assert_eq!(
        seen[4]["result"]["outcome"]["optionId"],
        "allow-edits-session"
    );
}

#[test]
fn recorded_fs_not_found_reopen_falls_back_to_session_new() {
    let (mut c, agent) = replay_then("signed_in_resume_gone.jsonl", |a, seen| {
        let new = a.recv();
        a.reply(&new, json!({"sessionId": "s-new"}));
        seen.push(new);
    });
    c.initialize().unwrap();
    let s = c
        .open_session(REC_CWD, Some("00000000-0000-4000-8000-000000000010"))
        .unwrap();
    assert_eq!((s.id.as_str(), s.reopened), ("s-new", false));
    let seen = agent.join().unwrap();
    assert_eq!(seen[3]["method"], "session/new");
    assert_eq!(seen[3]["params"], json!({"cwd": REC_CWD, "mcpServers": []}));
}

#[test]
fn recorded_auth_required_skips_authenticate_and_reports_signed_out() {
    let (mut c, agent) = replay("auth_required.jsonl");
    let init = c.initialize().unwrap().clone();
    assert_eq!(init.auth_methods, ["grok.com"]);
    assert_eq!(init.agent_version.as_deref(), Some("1.0.97"));
    let err = c.open_session(REC_CWD, None).unwrap_err();
    assert!(err.is_signed_out(), "{err:?}");
    assert_eq!(agent.join().unwrap()[1]["method"], "session/new");
}

#[test]
fn auth_method_choice() {
    let methods = |ids: &[&str]| ids.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let key = |k: &str| (k == "XAI_API_KEY").then(|| "xai-test".to_string());
    let none = |_: &str| None;
    let blank = |_: &str| Some("  ".to_string());
    let all = methods(&[GROK_AUTH_API_KEY, GROK_AUTH_CACHED, "grok.com"]);
    assert_eq!(grok_auth_method(&all, &key), Some(GROK_AUTH_API_KEY));
    assert_eq!(grok_auth_method(&all, &none), Some(GROK_AUTH_CACHED));
    assert_eq!(grok_auth_method(&all, &blank), Some(GROK_AUTH_CACHED));
    assert_eq!(
        grok_auth_method(&methods(&[GROK_AUTH_CACHED]), &key),
        Some(GROK_AUTH_CACHED)
    );
    assert_eq!(grok_auth_method(&methods(&["grok.com"]), &key), None);
}

#[test]
fn api_key_in_env_authenticates_with_xai_api_key() {
    let (mut c, agent) = connect(|a| {
        a.handshake(&[GROK_AUTH_API_KEY, GROK_AUTH_CACHED]);
        let auth = a.recv();
        a.reply(&auth, json!({}));
        vec![auth]
    });
    c.env = Box::new(|k| (k == "XAI_API_KEY").then(|| "xai-test".into()));
    c.initialize().unwrap();
    let auth = &agent.join().unwrap()[0];
    assert_eq!(auth["method"], "authenticate");
    assert_eq!(auth["params"], json!({"methodId": GROK_AUTH_API_KEY}));
}

#[test]
fn authenticate_auth_required_is_signed_out() {
    let (mut c, agent) = connect(|a| {
        a.handshake(&[GROK_AUTH_CACHED]);
        let auth = a.recv();
        a.error(
            &auth,
            json!({"code": -32000, "message": "Authentication required"}),
        );
        vec![]
    });
    let err = c.initialize().unwrap_err();
    assert!(err.is_signed_out(), "{err:?}");
    agent.join().unwrap();
}

/// Grok sends no `_meta` on session params even when agy's disabled-tools list is set.
#[test]
fn grok_session_params_carry_no_meta() {
    let (mut c, agent) = connect(|a| {
        a.handshake(&[]);
        let new = a.recv();
        a.reply(&new, json!({"sessionId": "s-1"}));
        vec![new]
    });
    c.disabled_tools = vec!["schedule".into()];
    c.initialize().unwrap();
    c.open_session("C:/work", None).unwrap();
    assert_eq!(
        agent.join().unwrap()[0]["params"],
        json!({"cwd": "C:/work", "mcpServers": []})
    );
}

#[test]
fn empty_response_error_is_an_empty_answer() {
    let (mut c, agent) = connect(|a| {
        let req = a.recv();
        a.error(
            &req,
            json!({"code": -32603, "message": "Internal error: empty response from model"}),
        );
        vec![]
    });
    let out = c
        .prompt("s-1", "x", PROMPT_TIMEOUT, &mut no_progress())
        .unwrap();
    assert_eq!(out.failure, Some(Failure::EmptyAnswer));
    assert_eq!(out.text, "");
    agent.join().unwrap();
}

#[test]
fn end_turn_without_text_or_tool_is_an_empty_answer() {
    let (mut c, agent) = connect(|a| {
        let req = a.recv();
        a.reply(&req, json!({"stopReason": "end_turn"}));
        let req = a.recv();
        a.update(
            "s-1",
            json!({"sessionUpdate": "tool_call", "toolCallId": "t1", "title": "write", "status": "completed"}),
        );
        a.reply(&req, json!({"stopReason": "end_turn"}));
        vec![]
    });
    let out = c
        .prompt("s-1", "x", PROMPT_TIMEOUT, &mut no_progress())
        .unwrap();
    assert_eq!(out.failure, Some(Failure::EmptyAnswer));
    let out = c
        .prompt("s-1", "x", PROMPT_TIMEOUT, &mut no_progress())
        .unwrap();
    assert_eq!(out.failure, None, "a tool update is work done");
    agent.join().unwrap();
}

/// Other errors stay errors; the agy flavor keeps an empty end_turn as no failure.
#[test]
fn other_errors_and_agy_flavor_unchanged() {
    let (mut c, agent) = connect(|a| {
        let req = a.recv();
        a.error(&req, json!({"code": -32603, "message": "boom"}));
        vec![]
    });
    let err = c
        .prompt("s-1", "x", PROMPT_TIMEOUT, &mut no_progress())
        .unwrap_err();
    assert!(matches!(err, AcpError::Rpc { code: -32603, .. }), "{err:?}");
    agent.join().unwrap();

    let (client_in, agent_out) = std::io::pipe().unwrap();
    let (agent_in, client_out) = std::io::pipe().unwrap();
    let agent = std::thread::spawn(move || {
        let mut a = Agent {
            from_client: BufReader::new(agent_in),
            to_client: agent_out,
        };
        let req = a.recv();
        a.reply(
            &req,
            json!({"stopReason": "end_turn", "_meta": {"usage": {"inputTokens": 9}}}),
        );
    });
    let mut agy = AcpClient::new(BufReader::new(client_in), client_out);
    assert_eq!(agy.flavor, Flavor::Agy);
    let out = agy
        .prompt("s-1", "x", PROMPT_TIMEOUT, &mut no_progress())
        .unwrap();
    assert_eq!(out.failure, None);
    assert_eq!(out.usage.tokens.input, 0, "agy reads result.usage only");
    agent.join().unwrap();
}

#[test]
fn x_ai_requests_are_refused_and_retry_notice_does_not_break_the_turn() {
    let (mut c, agent) = connect(|a| {
        let req = a.recv();
        a.send(
            json!({"jsonrpc": "2.0", "method": "_x.ai/session_notification",
            "params": {"sessionId": "s-1", "update": {"sessionUpdate": "retry_state",
                "type": "retrying", "attempt": 1, "max_attempts": 3, "error_type": "rate_limit"}}}),
        );
        a.send(
            json!({"jsonrpc": "2.0", "id": 7, "method": "x.ai/ask_user_question",
            "params": {"sessionId": "s-1", "question": "?"}}),
        );
        let refused = a.recv();
        a.update(
            "s-1",
            json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "ok"}}),
        );
        a.reply(
            &req,
            json!({"stopReason": "end_turn", "usage": {"inputTokens": 5, "outputTokens": 1}}),
        );
        vec![refused]
    });
    let out = c
        .prompt("s-1", "x", PROMPT_TIMEOUT, &mut no_progress())
        .unwrap();
    assert_eq!(out.text, "ok");
    // No `_meta.usage`: falls back to `result.usage`.
    assert_eq!((out.usage.tokens.input, out.usage.tokens.output), (5, 1));
    assert_eq!(out.usage.reported_cost, None);
    let refused = &agent.join().unwrap()[0];
    assert_eq!(refused["id"], 7);
    assert_eq!(refused["error"]["code"], METHOD_NOT_FOUND);
}

// ---- grok_feature_env ----

const ALL_OFF: [&str; 6] = [
    "GROK_FEEDBACK_ENABLED",
    "GROK_WORKFLOWS",
    "GROK_TURN_SUMMARY",
    "GROK_CLAUDE_SKILLS_ENABLED",
    "GROK_IMAGE_GEN",
    "GROK_VIDEO_GEN",
];

fn vars(out: &[(String, String)]) -> Vec<&str> {
    assert!(out.iter().all(|(_, v)| v == "0"), "{out:?}");
    out.iter().map(|(k, _)| k.as_str()).collect()
}

#[test]
fn features_unset_and_no_layer_turn_all_six_off() {
    let home = tempfile::tempdir().unwrap();
    assert_eq!(vars(&grok_feature_env(&|_| None, home.path())), ALL_OFF);
}

#[test]
fn features_env_set_is_left_alone() {
    let home = tempfile::tempdir().unwrap();
    let env = |k: &str| matches!(k, "GROK_WORKFLOWS" | "GROK_IMAGE_GEN").then(|| "1".to_string());
    assert_eq!(
        vars(&grok_feature_env(&env, home.path())),
        [
            "GROK_FEEDBACK_ENABLED",
            "GROK_TURN_SUMMARY",
            "GROK_CLAUDE_SKILLS_ENABLED",
            "GROK_VIDEO_GEN"
        ]
    );
}

#[test]
fn features_key_in_a_layer_is_left_alone() {
    let home = tempfile::tempdir().unwrap();
    std::fs::write(
        home.path().join("config.toml"),
        "[features]\nfeedback = true\nimage_gen = true\n",
    )
    .unwrap();
    let extra = home.path().join("extra.json");
    std::fs::write(&extra, r#"{"compat": {"claude": {"skills": false}}}"#).unwrap();
    let extra_s = extra.to_string_lossy().to_string();
    let env = move |k: &str| match k {
        "GROK_CONFIG_PATH" => Some(extra_s.clone()),
        "GROK_CONFIG" => Some(
            r#"{"workflows": {"enabled": true}, "features": {"video_gen": false}}"#.to_string(),
        ),
        _ => None,
    };
    assert_eq!(
        vars(&grok_feature_env(&env, home.path())),
        ["GROK_TURN_SUMMARY"]
    );
}

#[test]
fn features_broken_layer_sets_none() {
    let home = tempfile::tempdir().unwrap();
    std::fs::write(home.path().join("managed_config.toml"), "[[[ not toml").unwrap();
    assert!(grok_feature_env(&|_| None, home.path()).is_empty());
    let home = tempfile::tempdir().unwrap();
    let env = |k: &str| (k == "GROK_CONFIG").then(|| "{not json".to_string());
    assert!(grok_feature_env(&env, home.path()).is_empty());
}
