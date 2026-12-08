//! `agy::acp` client against a scripted in-memory agent (two `std::io::pipe`s and a thread):
//! handshake, session open / reopen fallback, one prompt turn with updates, agent-side requests,
//! timeout cancel, `authRequired`, and the CLI failure-text classifiers.

use bot::agy::acp::{
    AUTH_REQUIRED, AcpClient, AcpError, Failure, METHOD_NOT_FOUND, Progress,
    auth_required_maybe_network, classify_answer, classify_failure,
};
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
    fn update(&mut self, session: &str, update: Value) {
        self.send(json!({"jsonrpc": "2.0", "method": "session/update",
            "params": {"sessionId": session, "update": update}}));
    }
    /// Answer `initialize` with the given capabilities.
    fn handshake(&mut self, load: bool, resume: bool) -> Value {
        let req = self.recv();
        assert_eq!(req["method"], "initialize");
        let mut session_caps = json!({});
        if resume {
            session_caps["resume"] = json!({});
        }
        self.reply(
            &req,
            json!({"protocolVersion": 1,
                "agentCapabilities": {"loadSession": load, "sessionCapabilities": session_caps},
                "agentInfo": {"name": "Antigravity ACP Server", "version": "1.5.24"},
                "authMethods": [{"id": "oauth-personal", "name": "Log in with Google"}]}),
        );
        req
    }
}

type Client = AcpClient<PipeWriter>;

/// Client wired to a scripted agent running `script` on its own thread; the thread returns
/// every message the agent read.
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
    (
        AcpClient::new(BufReader::new(client_in), client_out),
        handle,
    )
}

fn no_progress() -> impl FnMut(&Progress) {
    |_| {}
}

#[test]
fn handshake_sends_client_info_and_reads_capabilities() {
    let (mut c, agent) = connect(|a| vec![a.handshake(true, true)]);
    let init = c.initialize().unwrap().clone();
    assert!(init.load_session && init.resume);
    assert_eq!(init.auth_methods, vec!["oauth-personal"]);
    assert_eq!(init.agent_version.as_deref(), Some("1.5.24"));
    let sent = &agent.join().unwrap()[0];
    assert_eq!(sent["jsonrpc"], "2.0");
    assert_eq!(sent["params"]["protocolVersion"], 1);
    assert_eq!(sent["params"]["clientInfo"]["name"], "saengharness");
    assert_eq!(sent["params"]["clientCapabilities"]["terminal"], false);
    assert_eq!(
        sent["params"]["clientCapabilities"]["fs"]["readTextFile"],
        false
    );
}

#[test]
fn new_session_reads_models_in_cli_order() {
    let (mut c, agent) = connect(|a| {
        a.handshake(true, false);
        let req = a.recv();
        a.reply(
            &req,
            json!({"sessionId": "s-1", "models": {"currentModelId": "argon",
                "availableModels": [{"modelId": "argon", "name": "Gemini 4 Argon"},
                                    {"modelId": "flash", "name": "Gemini 3.8 Flash"},
                                    {"modelId": "opus"}]}}),
        );
        vec![req]
    });
    c.initialize().unwrap();
    let s = c.open_session("C:/work", None).unwrap();
    assert_eq!(s.id, "s-1");
    assert!(!s.reopened);
    let ids: Vec<_> = s.models.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, ["argon", "flash", "opus"]);
    assert_eq!(s.models[2].name, "opus");
    assert_eq!(s.current_model.as_deref(), Some("argon"));
    assert_eq!(s.model_config_id, None);
    let req = &agent.join().unwrap()[0];
    assert_eq!(req["method"], "session/new");
    assert_eq!(req["params"], json!({"cwd": "C:/work", "mcpServers": []}));
}

/// CS.4: `disabled_tools` rides on `session/new` (and a reopen) as
/// `_meta.antigravity.disabledTools`; empty sends no `_meta` (asserted above).
#[test]
fn disabled_tools_ride_on_session_open_as_antigravity_meta() {
    let (mut c, agent) = connect(|a| {
        a.handshake(false, true);
        let resume = a.recv();
        a.send(json!({"jsonrpc": "2.0", "id": resume["id"], "error": {"code": -32602, "message": "gone"}}));
        let new = a.recv();
        a.reply(&new, json!({"sessionId": "s-9"}));
        vec![resume, new]
    });
    c.disabled_tools = vec!["schedule".into(), "run_workflow".into()];
    c.initialize().unwrap();
    assert_eq!(c.open_session("C:/work", Some("old")).unwrap().id, "s-9");
    let seen = agent.join().unwrap();
    let meta = json!({"antigravity": {"disabledTools": ["schedule", "run_workflow"]}});
    assert_eq!(seen[0]["method"], "session/resume");
    assert_eq!(seen[0]["params"]["_meta"], meta);
    assert_eq!(seen[1]["method"], "session/new");
    assert_eq!(
        seen[1]["params"],
        json!({"cwd": "C:/work", "mcpServers": [], "_meta": meta})
    );
}

#[test]
fn model_config_option_wins_over_models_block() {
    let (mut c, agent) = connect(|a| {
        a.handshake(false, false);
        let req = a.recv();
        a.reply(
            &req,
            json!({"sessionId": "s-2", "configOptions": [{"id": "model", "category": "model",
                "currentValue": "flash", "options": [{"value": "flash", "name": "Flash"}]}],
                "models": {"availableModels": [{"modelId": "other"}]}}),
        );
        vec![]
    });
    c.initialize().unwrap();
    let s = c.open_session("C:/work", Some("old")).unwrap();
    assert_eq!(s.models[0].id, "flash");
    assert_eq!(s.model_config_id.as_deref(), Some("model"));
    assert_eq!(s.current_model.as_deref(), Some("flash"));
    agent.join().unwrap();
}

/// The pick reaches the CLI by the method the session offers: a `configOptions` model select
/// takes `session/set_config_option`, the `thought_level` select the effort.
#[test]
fn pick_goes_through_the_offered_config_options() {
    let (mut c, agent) = connect(|a| {
        a.handshake(false, false);
        let new = a.recv();
        a.reply(
            &new,
            json!({"sessionId": "s-3", "configOptions": [
                {"id": "model", "category": "model", "currentValue": "flash",
                 "options": [{"value": "flash"}, {"value": "argon"}]},
                {"id": "effort", "category": "thought_level", "currentValue": "medium",
                 "options": [{"value": "low"}, {"value": "medium"}, {"value": "high"}]}]}),
        );
        let model = a.recv();
        a.reply(&model, json!({}));
        let effort = a.recv();
        a.reply(&effort, json!({}));
        vec![model, effort]
    });
    c.initialize().unwrap();
    let s = c.open_session("C:/work", None).unwrap();
    assert_eq!(s.efforts, ["low", "medium", "high"]);
    assert_eq!(s.effort_config_id.as_deref(), Some("effort"));
    c.apply_pick(&s, Some("argon"), Some("high")).unwrap();
    let seen = agent.join().unwrap();
    assert_eq!(seen[0]["method"], "session/set_config_option");
    assert_eq!(
        seen[0]["params"],
        json!({"sessionId": "s-3", "configId": "model", "value": "argon"})
    );
    assert_eq!(
        seen[1]["params"],
        json!({"sessionId": "s-3", "configId": "effort", "value": "high"})
    );
}

/// The `models` block shape: `session/set_model`; the current model and an unoffered effort send
/// nothing.
#[test]
fn pick_falls_back_to_set_model_and_skips_what_needs_no_call() {
    let (mut c, agent) = connect(|a| {
        a.handshake(false, false);
        let new = a.recv();
        a.reply(
            &new,
            json!({"sessionId": "s-4", "models": {"currentModelId": "flash",
                "availableModels": [{"modelId": "flash"}, {"modelId": "argon"}]}}),
        );
        let set = a.recv();
        a.reply(&set, json!({}));
        vec![set]
    });
    c.initialize().unwrap();
    let s = c.open_session("C:/work", None).unwrap();
    c.apply_pick(&s, Some("flash"), Some("high")).unwrap();
    c.apply_pick(&s, Some("not-listed"), None).unwrap();
    c.apply_pick(&s, Some("argon"), None).unwrap();
    let seen = agent.join().unwrap();
    assert_eq!(seen.len(), 1, "only the argon switch: {seen:?}");
    assert_eq!(seen[0]["method"], "session/set_model");
    assert_eq!(
        seen[0]["params"],
        json!({"sessionId": "s-4", "modelId": "argon"})
    );
}

#[test]
fn reopen_prefers_resume_and_keeps_the_id() {
    let (mut c, agent) = connect(|a| {
        a.handshake(true, true);
        let req = a.recv();
        a.reply(&req, json!({}));
        vec![req]
    });
    c.initialize().unwrap();
    let s = c.open_session("C:/work", Some("s-old")).unwrap();
    assert!(s.reopened);
    assert_eq!(s.id, "s-old");
    let req = &agent.join().unwrap()[0];
    assert_eq!(req["method"], "session/resume");
    assert_eq!(req["params"]["sessionId"], "s-old");
}

#[test]
fn reopen_error_falls_back_to_a_new_session() {
    let (mut c, agent) = connect(|a| {
        a.handshake(true, false);
        let load = a.recv();
        a.send(json!({"jsonrpc": "2.0", "id": load["id"],
            "error": {"code": -32602, "message": "Session not found: s-old"}}));
        let new = a.recv();
        a.reply(&new, json!({"sessionId": "s-new"}));
        vec![load, new]
    });
    c.initialize().unwrap();
    let s = c.open_session("C:/work", Some("s-old")).unwrap();
    assert_eq!((s.id.as_str(), s.reopened), ("s-new", false));
    let seen = agent.join().unwrap();
    assert_eq!(seen[0]["method"], "session/load");
    assert_eq!(seen[1]["method"], "session/new");
}

#[test]
fn auth_required_maps_to_signed_out_and_is_not_retried_as_new() {
    let (mut c, agent) = connect(|a| {
        a.handshake(true, false);
        let load = a.recv();
        a.send(json!({"jsonrpc": "2.0", "id": load["id"],
            "error": {"code": AUTH_REQUIRED, "message": "Authentication required"}}));
        vec![load]
    });
    c.initialize().unwrap();
    let err = c.open_session("C:/work", Some("s-old")).unwrap_err();
    assert!(err.is_signed_out(), "{err:?}");
    assert_eq!(agent.join().unwrap().len(), 1);
}

#[test]
fn recorded_fixture_auth_required_on_session_new() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/fixtures/agy_acp/init_auth_required.jsonl"
    );
    let answers: Vec<Value> = std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap())
        .filter(|v| v["dir"] == "in")
        .map(|v| v["msg"].clone())
        .collect();
    let (mut c, agent) = connect(move |a| {
        for answer in answers {
            a.recv();
            a.send(answer);
        }
        vec![]
    });
    let init = c.initialize().unwrap().clone();
    assert!(init.load_session && init.resume);
    assert_eq!(init.agent_version.as_deref(), Some("1.5.24"));
    let err = c.open_session("C:/work", None).unwrap_err();
    assert_eq!(
        err,
        AcpError::AuthRequired {
            message: "Authentication required".into()
        }
    );
    agent.join().unwrap();
}

/// Replay a recorded signed-in exchange (`agy` 1.5.24, 2026-12-05): each client line must match
/// the recorded request's method and params (initialize: method only); the recorded agent lines
/// up to the next request are sent back.
fn replay(name: &str) -> (Client, JoinHandle<Vec<Value>>) {
    let path = format!(
        "{}/../../tests/fixtures/agy_acp/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    let mut steps: Vec<(Value, Vec<Value>)> = Vec::new();
    for line in std::fs::read_to_string(&path).unwrap().lines() {
        let v: Value = serde_json::from_str(line).unwrap();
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
            assert_eq!(got["method"], want["method"]);
            if want["method"] != "initialize" {
                assert_eq!(got["params"], want["params"]);
            }
            for answer in answers {
                a.send(answer);
            }
            seen.push(got);
        }
        seen
    })
}

const REC_CWD: &str = "C:/example/work";
const REC_SESSION: &str = "00000000-0000-4000-8000-000000000001";

#[test]
fn recorded_signed_in_new_session_and_pong_prompt() {
    let (mut c, agent) = replay("signed_in_new_prompt.jsonl");
    let init = c.initialize().unwrap().clone();
    assert!(init.load_session && init.resume);
    let s = c.open_session(REC_CWD, None).unwrap();
    assert_eq!((s.id.as_str(), s.reopened), (REC_SESSION, false));
    // configOptions model select wins over the per-effort `models.availableModels` block.
    assert_eq!(s.model_config_id.as_deref(), Some("model"));
    assert_eq!(s.current_model.as_deref(), Some("gemini-4-neon"));
    assert_eq!(s.models.len(), 8);
    assert_eq!(s.models[0].name, "Gemini 4 Neon");
    assert_eq!(s.effort_config_id.as_deref(), Some("thought_level"));
    assert_eq!(s.efforts, vec!["low", "medium", "high", "xhigh"]);
    let mut seen = Vec::new();
    let out = c
        .prompt(
            &s.id,
            "Reply with exactly the word PONG and nothing else.",
            Duration::from_secs(10),
            &mut |p| seen.push(p.clone()),
        )
        .unwrap();
    assert_eq!(
        (out.text.as_str(), out.stop_reason.as_str()),
        ("PONG", "end_turn")
    );
    assert_eq!(out.failure, None);
    assert_eq!(
        (
            out.usage.tokens.input,
            out.usage.tokens.output,
            out.usage.reasoning
        ),
        (9228, 29, 26)
    );
    assert_eq!(out.usage.reported_cost, None);
    assert_eq!(
        seen.last(),
        Some(&Progress::Context {
            used: 9257,
            size: 1048576
        })
    );
    agent.join().unwrap();
}

#[test]
fn recorded_signed_in_reopen_uses_session_resume() {
    let (mut c, agent) = replay("signed_in_reopen.jsonl");
    c.initialize().unwrap();
    let s = c.open_session(REC_CWD, Some(REC_SESSION)).unwrap();
    assert_eq!((s.id.as_str(), s.reopened), (REC_SESSION, true));
    assert_eq!(s.current_model.as_deref(), Some("gemini-4-neon"));
    assert_eq!(s.efforts.len(), 4);
    assert_eq!(agent.join().unwrap()[1]["method"], "session/resume");
}

#[test]
fn recorded_signed_in_session_load_replays_history_before_its_answer() {
    let (mut c, agent) = replay("signed_in_load.jsonl");
    c.initialize().unwrap();
    let r = c
        .request(
            "session/load",
            json!({"sessionId": REC_SESSION, "cwd": REC_CWD, "mcpServers": []}),
        )
        .unwrap();
    assert_eq!(r["sessionId"], REC_SESSION);
    agent.join().unwrap();
}

#[test]
fn recorded_signed_in_pick_sets_model_and_effort_by_config_option() {
    let (mut c, agent) = replay("signed_in_set_option.jsonl");
    c.initialize().unwrap();
    let s = c.open_session(REC_CWD, None).unwrap();
    c.apply_pick(&s, Some("gemini-4-carbon"), Some("low"))
        .unwrap();
    let sent = agent.join().unwrap();
    assert_eq!(sent[2]["params"]["configId"], "model");
    assert_eq!(sent[3]["params"]["configId"], "thought_level");
}

#[test]
fn prompt_collects_text_tools_usage_and_answers_agent_requests() {
    let (mut c, agent) = connect(|a| {
        let req = a.recv();
        assert_eq!(req["method"], "session/prompt");
        a.update(
            "s-1",
            json!({"sessionUpdate": "agent_thought_chunk",
            "content": {"type": "text", "text": "pondering"}}),
        );
        a.update(
            "s-1",
            json!({"sessionUpdate": "tool_call", "toolCallId": "t1",
            "title": "Read file", "status": "pending"}),
        );
        a.send(
            json!({"jsonrpc": "2.0", "id": 900, "method": "session/request_permission",
            "params": {"sessionId": "s-1", "toolCall": {"toolCallId": "t1"}, "options": [
                {"optionId": "once", "kind": "allow_once", "name": "Allow"},
                {"optionId": "always", "kind": "allow_always", "name": "Always"},
                {"optionId": "no", "kind": "reject_once", "name": "Reject"}]}}),
        );
        let perm = a.recv();
        a.send(
            json!({"jsonrpc": "2.0", "id": "x-1", "method": "fs/read_text_file",
            "params": {"path": "a"}}),
        );
        let unknown = a.recv();
        a.update(
            "s-1",
            json!({"sessionUpdate": "tool_call_update", "toolCallId": "t1",
            "status": "completed"}),
        );
        a.update(
            "other",
            json!({"sessionUpdate": "agent_message_chunk",
            "content": {"type": "text", "text": "WRONG"}}),
        );
        a.update(
            "s-1",
            json!({"sessionUpdate": "agent_message_chunk",
            "content": {"type": "text", "text": "PO"}}),
        );
        a.update(
            "s-1",
            json!({"sessionUpdate": "agent_message_chunk",
            "content": {"type": "text", "text": "NG"}}),
        );
        a.update(
            "s-1",
            json!({"sessionUpdate": "usage_update", "used": 1200, "size": 1000000,
            "cost": {"amount": 0.25, "currency": "USD"}}),
        );
        a.reply(
            &req,
            json!({"stopReason": "end_turn",
            "usage": {"inputTokens": 100, "outputTokens": 7, "cachedReadTokens": 40,
                      "thoughtTokens": 3, "totalTokens": 150}}),
        );
        vec![req, perm, unknown]
    });
    let mut progress = Vec::new();
    let out = c
        .prompt("s-1", "say PONG", Duration::from_secs(10), &mut |p| {
            progress.push(p.clone())
        })
        .unwrap();
    assert_eq!(out.text, "PONG");
    assert_eq!(out.stop_reason, "end_turn");
    assert_eq!(out.failure, None);
    assert_eq!(out.usage.tokens.input, 100);
    assert_eq!(out.usage.tokens.output, 7);
    assert_eq!(out.usage.tokens.cache_read, 40);
    assert_eq!(out.usage.reasoning, 3);
    assert_eq!(out.usage.calls, 1);
    assert_eq!(out.usage.reported_cost, Some(0.25));
    assert_eq!(
        progress,
        vec![
            Progress::Thought("pondering".into()),
            Progress::Tool {
                id: "t1".into(),
                title: "Read file".into(),
                status: "pending".into()
            },
            Progress::Tool {
                id: "t1".into(),
                title: String::new(),
                status: "completed".into()
            },
            Progress::Message("PO".into()),
            Progress::Message("NG".into()),
            Progress::Context {
                used: 1200,
                size: 1_000_000
            },
        ]
    );
    let seen = agent.join().unwrap();
    assert_eq!(
        seen[0]["params"],
        json!({"sessionId": "s-1", "prompt": [{"type": "text", "text": "say PONG"}]})
    );
    assert_eq!(seen[1]["id"], 900);
    assert_eq!(
        seen[1]["result"],
        json!({"outcome": {"outcome": "selected", "optionId": "always"}})
    );
    assert_eq!(seen[2]["id"], "x-1");
    assert_eq!(seen[2]["error"]["code"], METHOD_NOT_FOUND);
}

#[test]
fn permission_without_allow_always_takes_allow_once() {
    let (mut c, agent) = connect(|a| {
        let req = a.recv();
        a.send(
            json!({"jsonrpc": "2.0", "id": 1, "method": "session/request_permission",
            "params": {"sessionId": "s-1", "options": [
                {"optionId": "no", "kind": "reject_once"},
                {"optionId": "once", "kind": "allow_once"}]}}),
        );
        let perm = a.recv();
        a.reply(&req, json!({"stopReason": "end_turn"}));
        vec![perm]
    });
    c.prompt("s-1", "x", Duration::from_secs(10), &mut no_progress())
        .unwrap();
    assert_eq!(
        agent.join().unwrap()[0]["result"]["outcome"]["optionId"],
        "once"
    );
}

#[test]
fn commands_captured_and_empty_compact_turn_is_not_a_failure() {
    let (mut c, agent) = connect(|a| {
        let req = a.recv();
        a.update(
            "s-1",
            json!({"sessionUpdate": "available_commands_update",
                "availableCommands": [{"name": "goal"}, {"name": "compact"}]}),
        );
        a.update(
            "s-1",
            json!({"sessionUpdate": "usage_update", "used": 20000, "size": 1048576}),
        );
        a.reply(&req, json!({"stopReason": "end_turn"}));
        vec![req]
    });
    assert_eq!(c.commands, None);
    let out = c
        .prompt(
            "s-1",
            "/compact",
            Duration::from_secs(5),
            &mut no_progress(),
        )
        .unwrap();
    assert_eq!((out.text.as_str(), out.failure), ("", None));
    assert_eq!(
        c.commands,
        Some(vec!["goal".to_string(), "compact".to_string()])
    );
    agent.join().unwrap();
}

#[test]
fn clear_session_deletes_both_files() {
    let dir = std::env::temp_dir().join(format!("agy-clear-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(bot::agy::acp::SESSION_FILE), "s").unwrap();
    std::fs::write(dir.join(bot::agy::acp::AGY_STATE_FILE), "{}").unwrap();
    assert!(bot::agy::acp::clear_session(&dir));
    assert!(!dir.join(bot::agy::acp::SESSION_FILE).exists());
    assert!(!dir.join(bot::agy::acp::AGY_STATE_FILE).exists());
    assert!(bot::agy::acp::clear_session(&dir), "missing files are fine");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn timeout_sends_session_cancel() {
    let (mut c, agent) = connect(|a| {
        let req = a.recv();
        let cancel = a.recv();
        a.reply(&req, json!({"stopReason": "cancelled"}));
        vec![req, cancel]
    });
    c.cancel_grace = Duration::from_secs(5);
    let err = c
        .prompt("s-1", "x", Duration::from_millis(100), &mut no_progress())
        .unwrap_err();
    assert!(
        matches!(&err, AcpError::Timeout { method, .. } if method == "session/prompt"),
        "{err:?}"
    );
    let seen = agent.join().unwrap();
    assert_eq!(seen[1]["method"], "session/cancel");
    assert_eq!(seen[1]["params"]["sessionId"], "s-1");
    assert!(seen[1].get("id").is_none(), "cancel is a notification");
}

#[test]
fn prompt_auth_required_is_signed_out_and_closed_pipe_is_closed() {
    let (mut c, agent) = connect(|a| {
        let req = a.recv();
        a.send(json!({"jsonrpc": "2.0", "id": req["id"],
            "error": {"code": -32000, "message": "Authentication required"}}));
        vec![]
    });
    let err = c
        .prompt("s-1", "x", Duration::from_secs(10), &mut no_progress())
        .unwrap_err();
    assert!(err.is_signed_out());
    agent.join().unwrap();
    // The agent thread ended and dropped both pipe ends: the write or the read fails, no hang.
    let err = c.request("session/new", json!({})).unwrap_err();
    assert!(matches!(err, AcpError::Closed | AcpError::Io(_)), "{err:?}");
}

#[test]
fn quota_answer_text_is_classified() {
    let (mut c, agent) = connect(|a| {
        let req = a.recv();
        a.update("s-1", json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text",
            "text": "\u{26A0} Usage Limit Reached\n\nYou have reached the quota. Resets on Monday."}}));
        a.reply(&req, json!({"stopReason": "end_turn"}));
        vec![]
    });
    let out = c
        .prompt("s-1", "x", Duration::from_secs(10), &mut no_progress())
        .unwrap();
    assert_eq!(out.failure, Some(Failure::QuotaReached));
    agent.join().unwrap();
}

#[test]
fn failure_classifiers() {
    assert_eq!(
        classify_answer(
            "Usage Limit Reached\n\nIndividual quota reached for this model, resets in 3h"
        ),
        Some(Failure::QuotaLocked)
    );
    assert_eq!(
        classify_answer("\u{26A0}\u{FE0F} Verification Required\nOpen the link"),
        Some(Failure::Verification)
    );
    assert_eq!(
        classify_answer(
            "\u{26A0} The MCP server 'notes' failed to initialize: boom. Fix the MCP server and retry"
        ),
        Some(Failure::McpLoadFailed("notes".into()))
    );
    assert_eq!(
        classify_answer("Agent execution error: RESOURCE_EXHAUSTED"),
        Some(Failure::RateLimited)
    );
    assert_eq!(classify_answer("Rate limits are a server concept."), None);
    assert_eq!(classify_answer("PONG"), None);
    assert_eq!(
        classify_failure("Please verify your account in your browser to continue"),
        Some(Failure::Verification)
    );
    assert_eq!(
        classify_failure("HTTP 429 Too Many Requests"),
        Some(Failure::RateLimited)
    );
    assert_eq!(
        classify_failure("MODEL_CAPACITY_EXHAUSTED"),
        Some(Failure::ModelAtCapacity)
    );
    assert_eq!(
        classify_failure("models/gemini-x is not found"),
        Some(Failure::ModelUnavailable)
    );
    assert_eq!(
        classify_failure("status: 503"),
        Some(Failure::ServiceFailure)
    );
    assert_eq!(
        classify_failure("read tcp: connection reset by peer"),
        Some(Failure::Network)
    );
    assert_eq!(classify_failure("something odd"), None);
    assert!(auth_required_maybe_network(
        "refresh failed, token may still be valid"
    ));
    assert!(!auth_required_maybe_network("no credentials"));
}
