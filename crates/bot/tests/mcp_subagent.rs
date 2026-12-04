//! `saengharness mcp subagent` (`bot::mcp_subagent`): JSON-RPC dispatch, the agy stream-json
//! reply parse, the agy argv and the stdio loop. The agy call itself is a closure here, so no real agy runs.

use std::path::PathBuf;

use bot::mcp_subagent::{self, AgyCall};
use serde_json::{Value, json};

type Log = std::sync::Arc<std::sync::Mutex<Vec<String>>>;

/// Event messages of the calling thread, until the returned guard drops. Scoped, not global:
/// other test modules install their own scoped subscribers.
struct Sink(Log);

struct Message<'a>(&'a Log);

impl tracing::field::Visit for Message<'_> {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            self.0.lock().unwrap().push(format!("{value:?}"));
        }
    }
}

impl tracing::Subscriber for Sink {
    fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
        true
    }
    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }
    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
    fn event(&self, event: &tracing::Event<'_>) {
        event.record(&mut Message(&self.0));
    }
    fn enter(&self, _: &tracing::span::Id) {}
    fn exit(&self, _: &tracing::span::Id) {}
}

fn captured() -> (Log, tracing::subscriber::DefaultGuard) {
    // Global sink first, so no callsite caches `Interest::never` (docs/dev-scripts.md).
    crate::fake::log_sink();
    let log = Log::default();
    let guard = tracing::subscriber::set_default(Sink(log.clone()));
    (log, guard)
}

fn handle(request: Value) -> (Option<Value>, Vec<String>) {
    let mut prompts = Vec::new();
    let reply = mcp_subagent::handle(&request, &mut |p: &str| {
        prompts.push(p.to_string());
        if p == "fail" {
            "Gemini error: boom".to_string()
        } else {
            format!("echo {p}")
        }
    });
    (reply, prompts)
}

#[test]
fn initialize_answers_protocol_and_server_info() {
    let (reply, _) = handle(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}));
    let result = &reply.unwrap()["result"];
    assert_eq!(result["protocolVersion"], "2024-11-05");
    assert_eq!(result["capabilities"], json!({"tools": {}}));
    assert_eq!(result["serverInfo"]["name"], "saengharness-gemini-subagent");
}

#[test]
fn notifications_get_no_reply() {
    assert!(
        handle(json!({"jsonrpc":"2.0","method":"notifications/initialized"}))
            .0
            .is_none()
    );
    assert!(
        handle(json!({"jsonrpc":"2.0","method":"anything"}))
            .0
            .is_none()
    );
}

#[test]
fn ping_and_tools_list() {
    let (reply, _) = handle(json!({"jsonrpc":"2.0","id":"a","method":"ping"}));
    assert_eq!(
        reply.unwrap(),
        json!({"jsonrpc":"2.0","id":"a","result":{}})
    );
    let (reply, _) = handle(json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}));
    let tool = &reply.unwrap()["result"]["tools"][0];
    assert_eq!(tool["name"], "gemini_subagent");
    assert_eq!(tool["inputSchema"]["required"], json!(["prompt"]));
}

#[test]
fn tools_call_runs_the_prompt_and_flags_gemini_errors() {
    let call = |prompt: &str| {
        handle(json!({"jsonrpc":"2.0","id":3,"method":"tools/call",
            "params":{"name":"gemini_subagent","arguments":{"prompt":prompt}}}))
    };
    let (reply, prompts) = call("  hello  ");
    assert_eq!(prompts, ["hello"]);
    let result = &reply.unwrap()["result"];
    assert_eq!(
        result["content"][0],
        json!({"type":"text","text":"echo hello"})
    );
    assert_eq!(result["isError"], false);
    let (reply, _) = call("fail");
    assert_eq!(reply.unwrap()["result"]["isError"], true);
}

#[test]
fn tools_call_rejects_unknown_tools_and_empty_prompts() {
    let (reply, prompts) = handle(json!({"jsonrpc":"2.0","id":4,"method":"tools/call",
        "params":{"name":"other","arguments":{"prompt":"x"}}}));
    let error = &reply.unwrap()["error"];
    assert_eq!(error["code"], -32602);
    assert_eq!(error["message"], "Unknown tool 'other'");
    assert!(prompts.is_empty());
    let (reply, prompts) = handle(json!({"jsonrpc":"2.0","id":5,"method":"tools/call",
        "params":{"name":"gemini_subagent","arguments":{"prompt":"   "}}}));
    let result = &reply.unwrap()["result"];
    assert_eq!(result["content"][0]["text"], "prompt is required");
    assert_eq!(result["isError"], true);
    assert!(prompts.is_empty());
}

#[test]
fn unknown_method_is_32601() {
    let (reply, _) = handle(json!({"jsonrpc":"2.0","id":6,"method":"resources/list"}));
    let error = &reply.unwrap()["error"];
    assert_eq!(error["code"], -32601);
    assert_eq!(error["message"], "Method not found: resources/list");
}

#[test]
fn parse_takes_the_result_event_and_conversation_id() {
    let out = "{\"event\":\"init\",\"conversation_id\":\"c1\"}\nnot json\n[1]\n\
        {\"event\":\"result\",\"result\":{\"response\":\" hi \",\"conversation_id\":\"c2\"}}\n";
    assert_eq!(
        mcp_subagent::parse_agy_stream_result(out, "warn"),
        ("hi".to_string(), Some("c2".to_string()))
    );
    let out = "{\"event\":\"init\",\"conversation_id\":\"c1\"}\n\
        {\"event\":\"result\",\"result\":{\"error\":\"quota\"}}\n";
    assert_eq!(
        mcp_subagent::parse_agy_stream_result(out, ""),
        ("Gemini error: quota".to_string(), Some("c1".to_string()))
    );
    let out = "{\"event\":\"result\",\"result\":{}}";
    assert_eq!(
        mcp_subagent::parse_agy_stream_result(out, "").0,
        "(Gemini did not return a reply)"
    );
}

#[test]
fn parse_without_a_result_falls_back_to_stderr_then_stdout() {
    assert_eq!(
        mcp_subagent::parse_agy_stream_result("partial", " bad flag \n"),
        ("Gemini error:\nbad flag".to_string(), None)
    );
    assert_eq!(
        mcp_subagent::parse_agy_stream_result(" partial \n", ""),
        ("partial".to_string(), None)
    );
    assert_eq!(
        mcp_subagent::parse_agy_stream_result("", "").0,
        "(Gemini did not return a reply)"
    );
}

#[test]
fn agy_argv_carries_model_timeout_and_the_saved_conversation() {
    let dir = tempfile::tempdir().unwrap();
    let call = AgyCall {
        agy_command: None,
        model: "gemini-3-pro".into(),
        session_dir: PathBuf::from(dir.path()),
        timeout_s: 180.5,
    };
    let base = [
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--print-timeout",
        "180s",
        "--dangerously-skip-permissions",
        "--model",
        "gemini-3-pro",
    ];
    assert_eq!(call.argv(), base);
    std::fs::write(
        dir.path().join(mcp_subagent::CONVERSATION_FILE),
        " conv-9 \n",
    )
    .unwrap();
    let mut with_conv: Vec<&str> = base.to_vec();
    with_conv.extend(["--conversation", "conv-9"]);
    assert_eq!(call.argv(), with_conv);
    let no_model = AgyCall {
        model: "  ".into(),
        ..call
    };
    assert!(!no_model.argv().contains(&"--model".to_string()));
}

#[test]
fn a_missing_agy_is_a_gemini_error() {
    let dir = tempfile::tempdir().unwrap();
    let call = AgyCall {
        agy_command: Some(dir.path().join("no-agy.exe").to_string_lossy().into_owned()),
        model: String::new(),
        session_dir: dir.path().join("s"),
        timeout_s: 5.0,
    };
    let text = call.call_agy("hi");
    assert!(
        text.starts_with("Gemini error: agy binary not found at '"),
        "{text}"
    );
}

#[test]
fn serve_skips_garbage_and_answers_each_request_on_one_line() {
    let input = "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}\n\n\
        not json\n42\n\
        {\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n\
        {\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/call\",\"params\":{\"name\":\"gemini_subagent\",\"arguments\":{\"prompt\":\"ภาษาไทย\"}}}\n";
    let mut out = Vec::new();
    mcp_subagent::serve(input.as_bytes(), &mut out, &mut |p: &str| {
        format!("got {p}")
    })
    .unwrap();
    let out = String::from_utf8(out).unwrap();
    let lines: Vec<Value> = out
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 2, "{out}");
    assert_eq!(lines[0]["id"], 1);
    assert_eq!(lines[1]["result"]["content"][0]["text"], "got ภาษาไทย");
}

#[test]
fn harness_tool_carries_the_ts_harness_mcp_name_and_schema() {
    let tool = mcp_subagent::harness_tool();
    assert_eq!(tool.name, "gemini-subagent__gemini_subagent");
    assert_eq!(tool.tool, "gemini_subagent");
    let def = &mcp_subagent::tools()[0];
    assert_eq!(tool.parameters, def["inputSchema"]);
    assert_eq!(tool.description, def["description"].as_str().unwrap());
}

#[test]
fn harness_call_returns_the_reply_text_and_ignores_is_error() {
    let mut prompts = Vec::new();
    let mut call = |p: &str| {
        prompts.push(p.to_string());
        if p == "fail" {
            "Gemini error: boom".to_string()
        } else {
            format!("echo {p}")
        }
    };
    assert_eq!(
        mcp_subagent::harness_call(json!({"prompt": "  hi  "}), &mut call),
        json!("echo hi")
    );
    assert_eq!(
        mcp_subagent::harness_call(json!({"prompt": "fail"}), &mut call),
        json!("Gemini error: boom")
    );
    assert_eq!(
        mcp_subagent::harness_call(json!({}), &mut call),
        json!("prompt is required")
    );
    assert_eq!(prompts, ["hi", "fail"]);
}

/// The sub-agent env stays the seam the retained `mcp_subagent` reads; the claude MCP config no
/// longer carries a `gemini-subagent` server (retired 2026-12-02), so nothing spawns agy.
#[test]
fn harness_env_is_the_claude_mcp_server_env() {
    let dir = tempfile::tempdir().unwrap();
    let sub = bot::hooks::Subagent {
        agy_command: "agy",
        model: "gemini-3-pro",
        timeout_s: 90,
        lounge_url: "http://127.0.0.1:8766",
    };
    let env: serde_json::Map<String, Value> = bot::hooks::subagent_env(dir.path(), &sub)
        .into_iter()
        .map(|(k, v)| (k, Value::String(v)))
        .collect();
    assert_eq!(
        env[mcp_subagent::SESSION_DIR_ENV],
        dir.path().to_string_lossy().as_ref()
    );
    assert_eq!(env["AGY_SUBAGENT_TIMEOUT_S"], "90");
    let args = bot::hooks::mcp_config_args(dir.path(), std::path::Path::new("x.exe"), &sub);
    assert!(args.is_empty(), "no server to configure: {args:?}");
    let config = dir.path().join(bot::hooks::MCP_CONFIG_NAME);
    assert!(!config.exists(), "no mcp config written");
}
// ── dispatch edges ───────────────────────────────────────────────────

#[test]
fn unknown_tool_message_shows_the_name_as_json_like_text() {
    let (log, _guard) = captured();
    let message = |params: Value| {
        let (reply, prompts) =
            handle(json!({"jsonrpc":"2.0","id":7,"method":"tools/call","params":params}));
        assert!(prompts.is_empty());
        reply.unwrap()["error"]["message"]
            .as_str()
            .unwrap()
            .to_string()
    };
    assert_eq!(message(json!({"name": null})), "Unknown tool None");
    assert_eq!(message(json!({"arguments": {}})), "Unknown tool None");
    assert_eq!(message(json!({"name": 7})), "Unknown tool 7");
    assert_eq!(message(json!({"name": ["a"]})), "Unknown tool [\"a\"]");
    assert_eq!(message(json!("not an object")), "Unknown tool None");
    assert!(log.lock().unwrap().iter().any(|l| l == "mcp: unknown tool"));
}

#[test]
fn non_string_prompts_are_stringified_and_null_is_empty() {
    let call = |arguments: Value| {
        handle(json!({"jsonrpc":"2.0","id":8,"method":"tools/call",
            "params":{"name":"gemini_subagent","arguments":arguments}}))
    };
    let (reply, prompts) = call(json!({"prompt": 42}));
    assert_eq!(prompts, ["42"]);
    assert_eq!(reply.unwrap()["result"]["content"][0]["text"], "echo 42");
    let (_, prompts) = call(json!({"prompt": {"a": 1}}));
    assert_eq!(prompts, ["{\"a\":1}"]);
    for empty in [json!({"prompt": null}), json!({}), json!(null)] {
        let (reply, prompts) = call(empty);
        assert!(prompts.is_empty());
        assert_eq!(reply.unwrap()["result"]["isError"], true);
    }
}

#[test]
fn a_request_without_a_method_but_with_an_id_is_method_not_found_none() {
    let (log, _guard) = captured();
    let (reply, _) = handle(json!({"jsonrpc":"2.0","id":9}));
    let error = &reply.unwrap()["error"];
    assert_eq!(error["code"], -32601);
    assert_eq!(error["message"], "Method not found: None");
    assert!(
        log.lock()
            .unwrap()
            .iter()
            .any(|l| l == "mcp: method not found")
    );
}

#[test]
fn a_request_without_an_id_gets_no_reply_and_never_runs_the_tool() {
    let (log, _guard) = captured();
    let (reply, prompts) = handle(json!({"jsonrpc":"2.0","method":"tools/call",
        "params":{"name":"gemini_subagent","arguments":{"prompt":"x"}}}));
    assert!(reply.is_none());
    assert!(prompts.is_empty());
    assert!(log.lock().unwrap().iter().any(|l| l == "mcp: no reply"));
}

// ── parse edges ──────────────────────────────────────────────────────

#[test]
fn parse_stringifies_non_string_result_fields() {
    let out = r#"{"event":"result","result":{"response":5}}"#;
    assert_eq!(mcp_subagent::parse_agy_stream_result(out, "").0, "5");
    let out = r#"{"event":"result","result":{"response":null,"error":{"code":1}}}"#;
    assert_eq!(
        mcp_subagent::parse_agy_stream_result(out, "").0,
        "Gemini error: {\"code\":1}"
    );
}

#[test]
fn parse_ignores_empty_ids_other_events_and_non_object_results() {
    let out = "{\"event\":\"init\",\"conversation_id\":\"keep\"}\n\
        {\"event\":\"init\",\"conversation_id\":\"\"}\n\
        {\"event\":\"progress\",\"conversation_id\":\"other\"}\n\
        {\"event\":\"result\",\"result\":\"flat\"}\n";
    // The only result is not an object, so the fallbacks apply; the id stays "keep".
    assert_eq!(
        mcp_subagent::parse_agy_stream_result(out, "oops"),
        ("Gemini error:\noops".to_string(), Some("keep".to_string()))
    );
}

// ── from_env / conversation read ─────────────────────────────────────

static ENV: std::sync::Mutex<()> = std::sync::Mutex::new(());

const ENV_KEYS: [&str; 4] = [
    "AGY_COMMAND",
    "AGY_MODEL",
    "AGY_SUBAGENT_TIMEOUT_S",
    mcp_subagent::SESSION_DIR_ENV,
];

fn from_env_with(vars: &[(&str, &str)]) -> AgyCall {
    let _guard = ENV.lock().unwrap_or_else(|e| e.into_inner());
    // SAFETY: the guard serializes every env writer of these keys in this test binary.
    unsafe {
        for key in ENV_KEYS {
            std::env::remove_var(key);
        }
        for (k, v) in vars {
            std::env::set_var(k, v);
        }
    }
    let call = AgyCall::from_env();
    // SAFETY: as above.
    unsafe {
        for key in ENV_KEYS {
            std::env::remove_var(key);
        }
    }
    call
}

#[test]
fn from_env_trims_every_setting() {
    let call = from_env_with(&[
        ("AGY_COMMAND", "  C:/x/agy.exe "),
        ("AGY_MODEL", " gemini-3-pro "),
        ("AGY_SUBAGENT_TIMEOUT_S", " 42.5 "),
        (mcp_subagent::SESSION_DIR_ENV, " C:/sess/dir "),
    ]);
    assert_eq!(call.agy_command.as_deref(), Some("C:/x/agy.exe"));
    assert_eq!(call.model, "gemini-3-pro");
    assert_eq!(call.timeout_s, 42.5);
    assert_eq!(call.session_dir, PathBuf::from("C:/sess/dir"));
}

#[test]
fn from_env_defaults_when_unset_blank_or_invalid() {
    let default = bot::hooks::SUBAGENT_TIMEOUT_DEFAULT as f64;
    let call = from_env_with(&[]);
    assert_eq!(call.agy_command, None);
    assert_eq!(call.model, "");
    assert_eq!(call.timeout_s, default);
    assert_eq!(call.session_dir, std::env::current_dir().unwrap());
    for bad in ["abc", "0", "-3", "inf", "NaN", ""] {
        let call = from_env_with(&[
            ("AGY_COMMAND", "  "),
            (mcp_subagent::SESSION_DIR_ENV, "  "),
            ("AGY_SUBAGENT_TIMEOUT_S", bad),
        ]);
        assert_eq!(call.timeout_s, default, "timeout {bad:?}");
        assert_eq!(call.agy_command, None, "blank command");
        assert_eq!(call.session_dir, std::env::current_dir().unwrap());
    }
}

#[test]
fn an_unreadable_conversation_file_is_skipped_with_a_warning() {
    let (log, _guard) = captured();
    let dir = tempfile::tempdir().unwrap();
    // A directory where the id file belongs: the read fails with something other than NotFound.
    std::fs::create_dir(dir.path().join(mcp_subagent::CONVERSATION_FILE)).unwrap();
    let call = AgyCall {
        agy_command: None,
        model: String::new(),
        session_dir: dir.path().to_path_buf(),
        timeout_s: 9.0,
    };
    assert!(!call.argv().contains(&"--conversation".to_string()));
    assert!(
        log.lock()
            .unwrap()
            .iter()
            .any(|l| l == "mcp: conversation read failed")
    );
    // A blank file is no conversation either.
    let blank = tempfile::tempdir().unwrap();
    std::fs::write(blank.path().join(mcp_subagent::CONVERSATION_FILE), " \n").unwrap();
    let call = AgyCall {
        session_dir: blank.path().to_path_buf(),
        ..call
    };
    assert!(!call.argv().contains(&"--conversation".to_string()));
}

// ── serve edges ──────────────────────────────────────────────────────

#[test]
fn serve_survives_a_non_utf8_line() {
    let (log, _guard) = captured();
    let mut input = b"\xff\xfe not utf8\n".to_vec();
    input.extend_from_slice(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}\n");
    let mut out = Vec::new();
    mcp_subagent::serve(&input[..], &mut out, &mut |_: &str| String::new()).unwrap();
    let out = String::from_utf8(out).unwrap();
    assert_eq!(out.lines().count(), 1, "{out}");
    assert!(out.contains("\"id\":1"));
    assert!(log.lock().unwrap().iter().any(|l| l == "mcp: line skipped"));
}

struct BrokenPipe;

impl std::io::Write for BrokenPipe {
    fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
        Err(std::io::Error::new(std::io::ErrorKind::BrokenPipe, "gone"))
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn serve_stops_with_the_error_when_the_output_is_gone() {
    let input = "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}\n";
    let err = mcp_subagent::serve(input.as_bytes(), BrokenPipe, &mut |_: &str| String::new())
        .unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::BrokenPipe);
}

struct BrokenInput;

impl std::io::Read for BrokenInput {
    fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
        Err(std::io::Error::other("read failed"))
    }
}

#[test]
fn serve_returns_an_input_read_error() {
    let input = std::io::BufReader::new(BrokenInput);
    let mut out = Vec::new();
    let err = mcp_subagent::serve(input, &mut out, &mut |_: &str| String::new()).unwrap_err();
    assert_eq!(err.to_string(), "read failed");
    assert!(out.is_empty());
}

// ── AgyCall::call through a fake agy.cmd ─────────────────────────────

/// A fake `agy.cmd` whose body is `body`, after it saved its stdin to `stdin.txt` beside it.
#[cfg(windows)]
fn fake_agy(dir: &std::path::Path, body: &str) -> String {
    let fake = dir.join("agy.cmd");
    std::fs::write(
        &fake,
        format!("@echo off\r\nmore >\"%~dp0stdin.txt\"\r\n{body}\r\n"),
    )
    .unwrap();
    fake.display().to_string()
}

#[cfg(windows)]
fn agy_call(dir: &std::path::Path, agy: String) -> AgyCall {
    AgyCall {
        agy_command: Some(agy),
        model: "m1".into(),
        session_dir: dir.join("session"),
        timeout_s: 5.0,
    }
}

#[cfg(windows)]
const OK_BODY: &str = "echo {\"event\":\"init\",\"conversation_id\":\"c-new\"}\r\n\
    echo {\"event\":\"result\",\"result\":{\"response\":\"args: %*\"}}";

#[cfg(windows)]
#[test]
fn call_runs_agy_with_the_prompt_on_stdin_and_saves_the_conversation() {
    let (log, _guard) = captured();
    let dir = tempfile::tempdir().unwrap();
    let call = agy_call(dir.path(), fake_agy(dir.path(), OK_BODY));
    let text = call.call_agy("hello agy");
    assert!(
        text.starts_with("args: --input-format stream-json"),
        "{text}"
    );
    assert!(text.contains("--print-timeout 5s"), "{text}");
    assert!(text.contains("--model m1"), "{text}");
    assert!(!text.contains("--conversation"), "{text}");
    let stdin = std::fs::read_to_string(dir.path().join("stdin.txt")).unwrap();
    assert_eq!(
        stdin.trim(),
        r#"{"event":"user","message":{"content":"hello agy"}}"#
    );
    let saved = call.session_dir.join(mcp_subagent::CONVERSATION_FILE);
    assert_eq!(std::fs::read_to_string(&saved).unwrap(), "c-new");
    {
        let log = log.lock().unwrap();
        assert!(log.iter().any(|l| l == "mcp: subagent call start"));
        assert!(log.iter().any(|l| l == "mcp: subagent call done"));
        assert!(log.iter().any(|l| l == "mcp: conversation saved"));
    }
    // The next call resumes the saved id.
    let again = call.call_agy("again");
    assert!(again.contains("--conversation c-new"), "{again}");
}

#[cfg(windows)]
#[test]
fn call_turns_stderr_only_output_into_a_gemini_error_and_saves_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let call = agy_call(
        dir.path(),
        fake_agy(dir.path(), "echo bad flag 1>&2\r\nexit /b 2"),
    );
    let text = call.call_agy("hi");
    assert!(text.starts_with("Gemini error:\n"), "{text}");
    assert!(text.contains("bad flag"), "{text}");
    assert!(
        !call
            .session_dir
            .join(mcp_subagent::CONVERSATION_FILE)
            .exists()
    );
}

#[cfg(windows)]
#[test]
fn call_reports_a_failed_conversation_save_but_still_returns_the_reply() {
    let (log, _guard) = captured();
    let dir = tempfile::tempdir().unwrap();
    let call = agy_call(dir.path(), fake_agy(dir.path(), OK_BODY));
    // The id file's path is a directory: unreadable for resume, unwritable for save.
    let blocker = call.session_dir.join(mcp_subagent::CONVERSATION_FILE);
    std::fs::create_dir_all(&blocker).unwrap();
    let text = call.call_agy("hi");
    assert!(text.starts_with("args: "), "{text}");
    assert!(blocker.is_dir());
    let log = log.lock().unwrap();
    assert!(log.iter().any(|l| l == "mcp: conversation save failed"));
    assert!(!log.iter().any(|l| l == "mcp: conversation saved"));
}

#[cfg(windows)]
#[test]
fn call_kills_a_hung_agy_at_the_deadline() {
    let (log, _guard) = captured();
    let dir = tempfile::tempdir().unwrap();
    let mut call = agy_call(
        dir.path(),
        fake_agy(dir.path(), "ping -n 30 -w 1000 127.0.0.1 >nul"),
    );
    // The kill margin is 15 s past the timeout: a timeout of -14.9 s leaves 0.1 s.
    call.timeout_s = -(mcp_subagent::KILL_MARGIN_S - 0.1);
    let started = std::time::Instant::now();
    let text = call.call_agy("hang");
    assert_eq!(text, "Gemini error: sub-agent call timed out");
    assert!(started.elapsed() < std::time::Duration::from_secs(10));
    assert!(
        log.lock()
            .unwrap()
            .iter()
            .any(|l| l == "mcp: subagent call timed out")
    );
}

#[cfg(windows)]
#[test]
fn call_with_an_unrunnable_agy_file_is_a_spawn_error_not_not_found() {
    let (log, _guard) = captured();
    let dir = tempfile::tempdir().unwrap();
    let junk = dir.path().join("agy.txt");
    std::fs::write(&junk, "not an executable").unwrap();
    let call = agy_call(dir.path(), junk.display().to_string());
    let text = call.call_agy("hi");
    assert!(text.starts_with("Gemini error: "), "{text}");
    assert!(!text.contains("agy binary not found"), "{text}");
    assert!(
        log.lock()
            .unwrap()
            .iter()
            .any(|l| l == "mcp: subagent spawn failed")
    );
}

#[cfg(windows)]
#[test]
fn call_with_an_uncreatable_session_dir_warns_and_returns_a_gemini_error() {
    let (log, _guard) = captured();
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("plain-file");
    std::fs::write(&file, "x").unwrap();
    let mut call = agy_call(dir.path(), fake_agy(dir.path(), OK_BODY));
    call.session_dir = file.join("sub");
    let text = call.call_agy("hi");
    assert!(text.starts_with("Gemini error"), "{text}");
    assert!(
        log.lock()
            .unwrap()
            .iter()
            .any(|l| l == "mcp: session dir not created")
    );
}
