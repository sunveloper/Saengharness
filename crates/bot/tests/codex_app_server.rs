//! `codex::app_server` client against a scripted in-memory `codex app-server` (two
//! `std::io::pipe`s and a thread), plus replays of the exchanges recorded from `codex-cli 0.173.0`
//! (`tests/fixtures/codex_app_server/`), and the `codex::config` builders.

use bot::codex::app_server::{
    AppServerClient, CodexError, Failure, METHOD_NOT_FOUND, Progress, ThreadOptions, read_thread,
    save_thread, server_answer,
};
use bot::codex::config::{command_args, thread_config};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, PipeReader, PipeWriter, Write};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// The server side: reads what the client wrote, writes what the script says.
struct Server {
    from_client: BufReader<PipeReader>,
    to_client: PipeWriter,
}

impl Server {
    fn recv(&mut self) -> Value {
        let mut line = String::new();
        self.from_client.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap_or_else(|e| panic!("bad line {line:?}: {e}"))
    }
    fn expect(&mut self, method: &str) -> Value {
        let req = self.recv();
        assert_eq!(req["method"], method, "got {req}");
        req
    }
    fn send(&mut self, v: Value) {
        writeln!(self.to_client, "{v}").unwrap();
    }
    fn reply(&mut self, req: &Value, result: Value) {
        self.send(json!({"id": req["id"], "result": result}));
    }
    fn error(&mut self, req: &Value, code: i64, message: &str) {
        self.send(json!({"id": req["id"], "error": {"code": code, "message": message}}));
    }
    fn notify(&mut self, method: &str, params: Value) {
        self.send(json!({"method": method, "params": params}));
    }
    /// Answer `turn/start` with turn `t-1` on thread `th-1`.
    fn start_turn(&mut self) -> Value {
        let req = self.expect("turn/start");
        self.reply(&req, json!({"turn": {"id": "t-1", "status": "inProgress"}}));
        req
    }
    fn delta(&mut self, item: &str, delta: &str) {
        self.notify(
            "item/agentMessage/delta",
            json!({"threadId": "th-1", "turnId": "t-1", "itemId": item, "delta": delta}),
        );
    }
    fn agent_done(&mut self, item: &str, phase: &str, text: &str) {
        self.notify(
            "item/completed",
            json!({"threadId": "th-1", "turnId": "t-1",
                "item": {"type": "agentMessage", "id": item, "phase": phase, "text": text}}),
        );
    }
    fn completed(&mut self, status: &str, error: Value) {
        self.notify(
            "turn/completed",
            json!({"threadId": "th-1", "turn": {"id": "t-1", "status": status, "items": [], "error": error}}),
        );
    }
}

type Client = AppServerClient<PipeWriter>;

fn connect<F>(script: F) -> (Client, JoinHandle<Vec<Value>>)
where
    F: FnOnce(&mut Server) -> Vec<Value> + Send + 'static,
{
    let (client_in, server_out) = std::io::pipe().unwrap();
    let (server_in, client_out) = std::io::pipe().unwrap();
    let handle = std::thread::spawn(move || {
        let mut s = Server {
            from_client: BufReader::new(server_in),
            to_client: server_out,
        };
        script(&mut s)
    });
    (
        AppServerClient::new(BufReader::new(client_in), client_out),
        handle,
    )
}

fn opts<'a>(config: &'a Value) -> ThreadOptions<'a> {
    ThreadOptions {
        cwd: "C:/example/work",
        model: None,
        sandbox: "read-only",
        approval_policy: "never",
        config,
    }
}

const LONG: Duration = Duration::from_secs(30);

#[test]
fn handshake_sends_client_info_then_initialized() {
    let (mut c, server) = connect(|s| {
        let init = s.expect("initialize");
        s.reply(
            &init,
            json!({"userAgent": "saengharness/0.173.0", "platformOs": "windows"}),
        );
        let note = s.expect("initialized");
        vec![init, note]
    });
    let info = c.initialize().unwrap();
    assert_eq!(info.user_agent, "saengharness/0.173.0");
    let sent = server.join().unwrap();
    let p = &sent[0]["params"];
    assert!(sent[0].get("jsonrpc").is_none());
    assert_eq!(p["clientInfo"]["name"], "saengharness");
    assert_eq!(p["clientInfo"]["title"], "Saengharness");
    assert_eq!(p["clientInfo"]["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(p["capabilities"]["experimentalApi"], true);
    assert!(sent[1].get("id").is_none());
    assert_eq!(sent[1]["params"], json!({}));
}

#[test]
fn reply_joins_items_final_text_replaces_deltas_and_commentary_is_dropped() {
    let (mut c, server) = connect(|s| {
        let req = s.start_turn();
        s.delta("a", "Hel");
        s.delta("a", "lo");
        s.delta("c", "thinking out loud");
        s.agent_done("c", "commentary", "thinking out loud");
        s.delta("b", "draft");
        s.agent_done("b", "final_answer", "Final B");
        // Another thread's message is not part of this turn.
        s.notify(
            "item/agentMessage/delta",
            json!({"threadId": "other", "itemId": "x", "delta": "noise"}),
        );
        s.completed("completed", Value::Null);
        vec![req]
    });
    let out = c
        .run_turn("th-1", "hi", Some("gpt-x"), Some("low"), LONG, &mut |_| {})
        .unwrap();
    assert_eq!(out.text, "Hello\n\nFinal B");
    assert_eq!(out.status, "completed");
    assert_eq!(out.turn_id, "t-1");
    assert_eq!(out.failure, None);
    let req = &server.join().unwrap()[0];
    assert_eq!(
        req["params"],
        json!({"threadId": "th-1", "input": [{"type": "text", "text": "hi"}],
            "model": "gpt-x", "effort": "low"})
    );
}

#[test]
fn usage_maps_last_block_and_progress_reports_tools() {
    let (mut c, server) = connect(|s| {
        s.start_turn();
        s.notify(
            "item/started",
            json!({"threadId": "th-1", "item": {"type": "commandExecution", "id": "e1", "command": "ls"}}),
        );
        let usage = |i: u64, c: u64| {
            json!({"threadId": "th-1", "turnId": "t-1", "tokenUsage": {
                "total": {"inputTokens": 99999, "cachedInputTokens": 0, "outputTokens": 9},
                "last": {"inputTokens": i, "cachedInputTokens": c, "cacheWriteInputTokens": 7,
                         "outputTokens": 5, "reasoningOutputTokens": 3, "totalTokens": i + 5}}})
        };
        s.notify("thread/tokenUsage/updated", usage(100, 10));
        s.notify("thread/tokenUsage/updated", usage(11302, 11008));
        s.completed("completed", Value::Null);
        vec![]
    });
    let mut seen = Vec::new();
    let out = c
        .run_turn("th-1", "hi", None, None, LONG, &mut |p: &Progress| {
            seen.push(p.clone())
        })
        .unwrap();
    server.join().unwrap();
    let t = &out.usage.tokens;
    assert_eq!(
        (t.input, t.cache_read, t.cache_write_5m, t.output),
        (294, 11008, 7, 5)
    );
    assert_eq!((out.usage.reasoning, out.usage.calls), (3, 1));
    assert_eq!(
        seen,
        vec![Progress {
            kind: "commandExecution".into(),
            title: "ls".into(),
            done: false
        }]
    );
}

#[test]
fn server_requests_are_answered_and_unknown_is_refused() {
    let (mut c, server) = connect(|s| {
        s.start_turn();
        let mut answers = Vec::new();
        let reqs = [
            (
                "item/commandExecution/requestApproval",
                json!({"itemId": "e1"}),
            ),
            ("item/fileChange/requestApproval", json!({"itemId": "f1"})),
            (
                "item/permissions/requestApproval",
                json!({"permissions": {"network": {"enabled": true}}}),
            ),
            ("item/permissions/requestApproval", json!({})),
            ("execCommandApproval", json!({})),
            ("applyPatchApproval", json!({})),
            ("item/tool/requestUserInput", json!({})),
        ];
        for (i, (method, params)) in reqs.into_iter().enumerate() {
            s.send(json!({"id": i, "method": method, "params": params}));
            answers.push(s.recv());
        }
        s.completed("completed", Value::Null);
        answers
    });
    c.run_turn("th-1", "hi", None, None, LONG, &mut |_| {})
        .unwrap();
    let a = server.join().unwrap();
    assert_eq!(a[0], json!({"id": 0, "result": {"decision": "accept"}}));
    assert_eq!(a[1]["result"], json!({"decision": "accept"}));
    assert_eq!(
        a[2]["result"],
        json!({"permissions": {"network": {"enabled": true}}, "scope": "turn"})
    );
    assert_eq!(a[3]["result"], json!({"permissions": {}, "scope": "turn"}));
    assert_eq!(a[4]["result"], json!({"decision": "approved"}));
    assert_eq!(a[5]["result"], json!({"decision": "approved"}));
    assert_eq!(a[6]["id"], 6);
    assert_eq!(a[6]["error"]["code"], METHOD_NOT_FOUND);
    assert!(a[6].get("result").is_none());
    assert_eq!(server_answer("anything/else", &json!({})), None);
}

#[test]
fn archived_thread_is_unarchived_and_resumed_once() {
    let (mut c, server) = connect(|s| {
        let r1 = s.expect("thread/resume");
        s.error(
            &r1,
            -32600,
            "session th-9 is archived. Run `codex unarchive th-9` to unarchive it first.",
        );
        let u = s.expect("thread/unarchive");
        s.reply(&u, json!({"thread": {"id": "th-9"}}));
        let r2 = s.expect("thread/resume");
        s.reply(&r2, json!({"thread": {"id": "th-9"}}));
        vec![r1, u, r2]
    });
    let cfg = json!({"web_search": "live"});
    let t = c.open_thread(Some("th-9"), &opts(&cfg)).unwrap();
    assert_eq!((t.id.as_str(), t.resumed), ("th-9", true));
    let sent = server.join().unwrap();
    assert_eq!(
        sent[0]["params"],
        json!({"threadId": "th-9", "cwd": "C:/example/work", "approvalPolicy": "never",
            "sandbox": "read-only", "config": {"web_search": "live"}})
    );
    assert_eq!(sent[1]["params"], json!({"threadId": "th-9"}));
}

#[test]
fn other_resume_error_starts_a_new_thread() {
    let (mut c, server) = connect(|s| {
        let r = s.expect("thread/resume");
        s.error(&r, -32600, "no rollout found for thread id th-9");
        let st = s.expect("thread/start");
        s.reply(&st, json!({"thread": {"id": "th-new"}}));
        vec![st]
    });
    let cfg = json!({});
    let mut o = opts(&cfg);
    o.model = Some("gpt-6-luna");
    let t = c.open_thread(Some("th-9"), &o).unwrap();
    assert_eq!((t.id.as_str(), t.resumed), ("th-new", false));
    let st = &server.join().unwrap()[0];
    assert_eq!(
        st["params"],
        json!({"cwd": "C:/example/work", "model": "gpt-6-luna", "sandbox": "read-only",
            "approvalPolicy": "never", "config": {}})
    );
}

#[test]
fn timeout_sends_interrupt_then_returns_timeout() {
    let (mut c, server) = connect(|s| {
        s.start_turn();
        s.delta("a", "partial");
        let int = s.expect("turn/interrupt");
        s.reply(&int, json!({}));
        s.completed("interrupted", Value::Null);
        vec![int]
    });
    c.interrupt_grace = Duration::from_secs(5);
    let started = Instant::now();
    let err = c
        .run_turn(
            "th-1",
            "hi",
            None,
            None,
            Duration::from_millis(300),
            &mut |_| {},
        )
        .unwrap_err();
    assert!(matches!(err, CodexError::Timeout { .. }), "{err:?}");
    assert!(started.elapsed() < Duration::from_secs(5));
    let int = &server.join().unwrap()[0];
    assert_eq!(int["params"], json!({"threadId": "th-1", "turnId": "t-1"}));
}

#[test]
fn exit_before_turn_completed_fails_with_last_stderr_line() {
    let (mut c, server) = connect(|s| {
        s.start_turn();
        s.delta("a", "half");
        vec![]
    });
    c.stderr = Some(Arc::new(Mutex::new(
        "INFO starting\nERROR model refused the request\n\n".into(),
    )));
    let err = c
        .run_turn("th-1", "hi", None, None, LONG, &mut |_| {})
        .unwrap_err();
    server.join().unwrap();
    assert_eq!(
        err,
        CodexError::Exited {
            stderr: "ERROR model refused the request".into()
        }
    );
}

#[test]
fn usage_limit_error_is_a_typed_failure_and_retry_is_not() {
    let (mut c, server) = connect(|s| {
        s.start_turn();
        s.notify(
            "error",
            json!({"threadId": "th-1", "turnId": "t-1", "willRetry": true,
                "error": {"message": "stream disconnected, retrying", "codexErrorInfo": "other"}}),
        );
        s.notify(
            "error",
            json!({"threadId": "th-1", "turnId": "t-1", "willRetry": false,
                "error": {"message": "You've hit your usage limit.", "codexErrorInfo": "usageLimitExceeded"}}),
        );
        s.completed(
            "failed",
            json!({"message": "You've hit your usage limit.", "codexErrorInfo": "usageLimitExceeded"}),
        );
        vec![]
    });
    let out = c
        .run_turn("th-1", "hi", None, None, LONG, &mut |_| {})
        .unwrap();
    server.join().unwrap();
    assert_eq!(out.status, "failed");
    assert_eq!(
        out.failure,
        Some(Failure::UsageLimit {
            message: "You've hit your usage limit.".into()
        })
    );
}

#[test]
fn failed_turn_carries_its_error_message() {
    let (mut c, server) = connect(|s| {
        s.start_turn();
        s.completed(
            "failed",
            json!({"message": "model not found", "codexErrorInfo": "modelNotFound"}),
        );
        vec![]
    });
    let out = c
        .run_turn("th-1", "hi", None, None, LONG, &mut |_| {})
        .unwrap();
    server.join().unwrap();
    assert_eq!(
        out.failure,
        Some(Failure::Turn {
            status: "failed".into(),
            message: "model not found".into()
        })
    );
}

/// The recorded `model/list {}` answer and `account/rateLimits/read` answer.
fn recorded_answers() -> (Value, Value) {
    let (mut models, mut limits) = (Value::Null, Value::Null);
    let mut last_out = Value::Null;
    for line in fixture("handshake_account_models").lines() {
        let v: Value = serde_json::from_str(line).unwrap();
        if v["dir"] == "out" {
            last_out = v["msg"].clone();
        } else if v["msg"].get("result").is_some() {
            match last_out["method"].as_str() {
                Some("model/list") if last_out["params"] == json!({}) => {
                    models = v["msg"]["result"].clone()
                }
                Some("account/rateLimits/read") => limits = v["msg"]["result"].clone(),
                _ => {}
            }
        }
    }
    (models, limits)
}

#[test]
fn model_list_follows_next_cursor() {
    let (recorded, _) = recorded_answers();
    let (mut c, server) = connect(move |s| {
        let p1 = s.expect("model/list");
        let mut page1 = recorded.clone();
        page1["nextCursor"] = json!("c2");
        s.reply(&p1, page1);
        let p2 = s.expect("model/list");
        s.reply(
            &p2,
            json!({"data": [{"id": "extra", "supportedReasoningEfforts": [], "isDefault": false}], "nextCursor": null}),
        );
        vec![p1, p2]
    });
    let models = c.model_list().unwrap();
    let sent = server.join().unwrap();
    assert_eq!(sent[0]["params"], json!({}));
    assert_eq!(sent[1]["params"], json!({"cursor": "c2"}));
    assert_eq!(models.len(), 9);
    assert_eq!(models[0].id, "gpt-6.2-sol");
    assert!(models[0].is_default);
    assert_eq!(models[0].efforts[0], "low");
    assert_eq!(models[8].id, "extra");
}

#[test]
fn rate_limits_read_primary_and_secondary() {
    let (_, recorded) = recorded_answers();
    let (mut c, server) = connect(move |s| {
        let r = s.expect("account/rateLimits/read");
        s.reply(&r, recorded);
        vec![]
    });
    let rl = c.rate_limits().unwrap();
    server.join().unwrap();
    let p = rl.primary.unwrap();
    let w = rl.secondary.unwrap();
    assert_eq!((p.used_percent, p.window_mins), (0.0, 300));
    assert_eq!(w.window_mins, 10080);
    assert_eq!(p.resets_at, Some(1796468324));
}

#[test]
fn thread_file_round_trips_and_tolerates_bom() {
    let dir = std::env::temp_dir().join(format!("codex-thread-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    assert_eq!(read_thread(&dir), None);
    save_thread(&dir, "th-1").unwrap();
    assert_eq!(read_thread(&dir).as_deref(), Some("th-1"));
    std::fs::write(dir.join("codex_thread.txt"), "\u{feff}th-2\r\n").unwrap();
    assert_eq!(read_thread(&dir).as_deref(), Some("th-2"));
    std::fs::write(dir.join("codex_thread.txt"), "  ").unwrap();
    assert_eq!(read_thread(&dir), None);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn thread_config_nests_defaults_web_search_and_disabled_features() {
    let cfg = thread_config(
        "disabled",
        &["image_generation".to_string(), " ".to_string()],
    );
    assert_eq!(
        cfg,
        json!({
            "features": {"goals": false, "request_permissions_tool": false, "tool_suggest": false,
                         "recommended_plugins": false, "image_generation": false},
            "tools": {"experimental_request_user_input": {"enabled": false}},
            "model_reasoning_summary": "auto",
            "web_search": "disabled",
        })
    );
    assert_eq!(thread_config("", &[])["web_search"], "live");
}

/// TT1 (design cli-tool-trimming T4): the default `CODEX_DISABLED_FEATURES` turns off exactly the
/// five dropped features and leaves the Anvil-twin and non-tool features alone.
#[test]
fn thread_config_from_default_disabled_features_drops_the_five() {
    let default: Vec<String> = common::config::keys::CODEX_DISABLED_FEATURES
        .default
        .iter()
        .map(|f| f.to_string())
        .collect();
    let features = thread_config("live", &default)["features"].clone();
    for name in [
        "image_generation",
        "browser_use",
        "computer_use",
        "apps",
        "sleep_tool",
    ] {
        assert_eq!(features[name], false, "{name} not disabled");
    }
    for kept in [
        "shell_tool",
        "unified_exec",
        "view_image",
        "skill_search",
        "multi_agent",
        "hooks",
        "plugins",
    ] {
        assert!(features.get(kept).is_none(), "{kept} must stay on");
    }
}

#[test]
fn command_args_put_one_c_per_override_before_app_server() {
    assert_eq!(
        command_args(&["model_verbosity=\"low\"".into(), "".into(), "a.b=1".into()]),
        ["-c", "model_verbosity=\"low\"", "-c", "a.b=1", "app-server"]
    );
    assert_eq!(command_args(&[]), ["app-server"]);
}

// ---- replays of recorded exchanges (codex-cli 0.173.0, 2026-12-05) ----

fn fixture(name: &str) -> String {
    let path = format!(
        "{}/../../tests/fixtures/codex_app_server/{name}.jsonl",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read_to_string(path).unwrap()
}

/// Each client line must match the recorded one (initialize: method only; a response: whole
/// line); the recorded server lines after it are sent back, response ids mapped to the client's
/// id. A recorded `thread/archive` step (the spike's own setup) is skipped. `tail` runs after.
fn replay<F>(name: &str, tail: F) -> (Client, JoinHandle<Vec<Value>>)
where
    F: FnOnce(&mut Server) + Send + 'static,
{
    let mut steps: Vec<(Value, Vec<Value>)> = Vec::new();
    for line in fixture(name).lines() {
        let v: Value = serde_json::from_str(line).unwrap();
        if v["dir"] == "out" {
            steps.push((v["msg"].clone(), Vec::new()));
        } else {
            steps.last_mut().unwrap().1.push(v["msg"].clone());
        }
    }
    steps.retain(|(want, _)| want["method"] != "thread/archive");
    connect(move |s| {
        let mut seen = Vec::new();
        for (want, answers) in steps {
            let got = s.recv();
            if want.get("method").is_some() {
                assert_eq!(got["method"], want["method"]);
                if want["method"] != "initialize" {
                    assert_eq!(got["params"], want["params"]);
                }
            } else {
                assert_eq!(got, want);
            }
            for mut a in answers {
                if a.get("method").is_none() && a.get("id").is_some() {
                    a["id"] = got["id"].clone();
                }
                s.send(a);
            }
            seen.push(got);
        }
        tail(s);
        seen
    })
}

const REC_THREAD: &str = "00000000-0000-4000-8000-000000000001";

fn rec_config() -> Value {
    json!({"web_search": "disabled", "features": {"goals": false}})
}

#[test]
fn recorded_new_thread_reply() {
    let (mut c, server) = replay("new_thread_reply", |_| {});
    c.initialize().unwrap();
    let cfg = rec_config();
    let mut o = opts(&cfg);
    o.model = Some("gpt-6-luna");
    let t = c.open_thread(None, &o).unwrap();
    assert_eq!((t.id.as_str(), t.resumed), (REC_THREAD, false));
    let out = c
        .run_turn(
            &t.id,
            "Reply with exactly the word PONG and nothing else.",
            None,
            Some("low"),
            LONG,
            &mut |_| {},
        )
        .unwrap();
    server.join().unwrap();
    assert_eq!(out.text, "PONG");
    assert_eq!(out.status, "completed");
    assert_eq!(out.failure, None);
    let t = &out.usage.tokens;
    assert_eq!((t.input, t.output, t.cache_read), (11852, 6, 0));
}

#[test]
fn recorded_command_approval_turn() {
    let (mut c, server) = replay("command_approval", |_| {});
    c.initialize().unwrap();
    let cfg = rec_config();
    let o = ThreadOptions {
        model: Some("gpt-6-luna"),
        sandbox: "workspace-write",
        approval_policy: "untrusted",
        ..opts(&cfg)
    };
    let t = c.open_thread(None, &o).unwrap();
    let mut seen = Vec::new();
    let out = c
        .run_turn(
            &t.id,
            "Use the shell to create a file named hello.txt containing the word hi, then reply DONE.",
            None,
            Some("low"),
            LONG,
            &mut |p: &Progress| seen.push(p.clone()),
        )
        .unwrap();
    let sent = server.join().unwrap();
    assert!(sent.contains(&json!({"id": 0, "result": {"decision": "accept"}})));
    assert_eq!(out.text, "DONE");
    assert_eq!(out.usage.tokens.cache_read, 11008);
    assert_eq!(out.usage.tokens.input, 11302 - 11008);
    assert!(
        seen.iter()
            .any(|p| p.kind == "commandExecution" && p.done && p.title.contains("pwsh"))
    );
}

#[test]
fn recorded_resume_saved_thread() {
    let (mut c, server) = replay("resume_saved", |_| {});
    c.initialize().unwrap();
    let cfg = rec_config();
    let t = c.open_thread(Some(REC_THREAD), &opts(&cfg)).unwrap();
    assert!(t.resumed);
    let out = c
        .run_turn(
            &t.id,
            "What word did you reply with last time? Answer with that word only.",
            None,
            Some("low"),
            LONG,
            &mut |_| {},
        )
        .unwrap();
    server.join().unwrap();
    assert_eq!(out.text, "PONG");
}

#[test]
fn recorded_resume_unknown_falls_back_to_start() {
    let (mut c, server) = replay("resume_unknown", |s| {
        let st = s.expect("thread/start");
        s.reply(&st, json!({"thread": {"id": "th-new"}}));
    });
    c.initialize().unwrap();
    let cfg = rec_config();
    let t = c
        .open_thread(Some("00000000-0000-4000-8000-0000000000ff"), &opts(&cfg))
        .unwrap();
    server.join().unwrap();
    assert_eq!((t.id.as_str(), t.resumed), ("th-new", false));
}

#[test]
fn recorded_resume_archived_unarchives() {
    let (mut c, server) = replay("resume_archived", |_| {});
    c.initialize().unwrap();
    let cfg = rec_config();
    let t = c.open_thread(Some(REC_THREAD), &opts(&cfg)).unwrap();
    let sent = server.join().unwrap();
    assert!(t.resumed);
    assert!(sent.iter().any(|m| m["method"] == "thread/unarchive"));
}

#[test]
fn recorded_interrupt_on_timeout() {
    let (mut c, server) = replay("interrupt", |_| {});
    c.initialize().unwrap();
    let cfg = rec_config();
    let mut o = opts(&cfg);
    o.model = Some("gpt-6-luna");
    let t = c.open_thread(None, &o).unwrap();
    let err = c
        .run_turn(
            &t.id,
            "Write a 2000-word essay about rivers.",
            None,
            Some("low"),
            Duration::from_millis(500),
            &mut |_| {},
        )
        .unwrap_err();
    let sent = server.join().unwrap();
    assert!(matches!(err, CodexError::Timeout { .. }), "{err:?}");
    let int = sent
        .iter()
        .find(|m| m["method"] == "turn/interrupt")
        .unwrap();
    assert_eq!(int["params"]["threadId"], REC_THREAD);
}
