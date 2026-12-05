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
// Lines `{"dir":"out"|"in","msg"}` as in `tests/fixtures/agy_acp/`. Kept inline: the coder's
// write guard refused `tests/fixtures/grok_acp/` (brief GK1); moving them there is a caller task.
// Noise trimmed: `_x.ai/session/setup`, `_x.ai/models|announcements|settings/update`,
// `_x.ai/queue|sessions/changed`, `available_commands_update`, tool `rawInput`/`content`.

const REC_CWD: &str = "C:/example/work";
const REC_SESSION: &str = "00000000-0000-4000-8000-000000000004";
const OUT_INIT: &str = r#"{"dir":"out","msg":{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":1,"clientInfo":{"name":"saengharness","version":"0.1.0"},"clientCapabilities":{"fs":{"readTextFile":false,"writeTextFile":false},"terminal":false}}}}"#;
const IN_INIT_SIGNED_IN: &str = r#"{"dir":"in","msg":{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":true,"promptCapabilities":{"image":true,"audio":false,"embeddedContext":true},"mcpCapabilities":{"http":true,"sse":true},"sessionCapabilities":{"list":{},"resume":{},"close":{}},"auth":{}},"authMethods":[{"id":"cached_token","name":"cached_token","description":"Cached token from ~/.grok/auth.json"},{"id":"grok.com","name":"Grok","description":"Sign in with Grok"}],"_meta":{"currentWorkingDirectory":"C:/example/work","agentVersion":"1.0.97","agentId":"00000000-0000-4000-8000-000000000001","agentInstanceId":"00000000-0000-4000-8000-000000000002","hostname":"example-host","metadata":null,"grokShell":true,"defaultAuthMethodId":"cached_token","x.ai/mcp/sdk":true,"x.ai/pluginDirs":true,"modelState":{"currentModelId":"grok-4.7","availableModels":[{"modelId":"grok-4.7","name":"Grok 4.7"},{"modelId":"grok-4.7-build-fast","name":"Grok 4.7 Fast"},{"modelId":"grok-4.6","name":"Grok 4.6"},{"modelId":"grok-4.5","name":"Grok 4.5"}]},"mcpServers":[],"mcpApps":false,"cancelRewind":true,"sessionRecap":true,"feedbackTraceOffer":false,"voiceMode":true}}}}"#;
const AUTH_CACHED: &str = r#"{"dir":"out","msg":{"jsonrpc":"2.0","id":2,"method":"authenticate","params":{"methodId":"cached_token"}}}
{"dir":"in","msg":{"jsonrpc":"2.0","id":2,"result":{"_meta":{"email":"user@example.com","auth_mode":"Oidc","team_id":"00000000-0000-4000-8000-000000000003","is_team_principal":false,"is_organization_principal":false,"team_name":null,"is_zdr":false,"team_role":null,"coding_data_retention_opt_out":true,"can_administer_team":null,"coding_data_team":"personal","show_resolved_model":false,"gate":null,"subscription_tier":"SuperGrok Plus","feedback_trace_offer":false,"backend_billed":false}}}}"#;
const CONFIG_OPTIONS: &str = r#"[{"id":"model","name":"Model","category":"model","type":"select","currentValue":"grok-4.7","options":[{"value":"grok-4.7","name":"Grok 4.7"},{"value":"grok-4.7-build-fast","name":"Grok 4.7 Fast"},{"value":"grok-4.6","name":"Grok 4.6"},{"value":"grok-4.5","name":"Grok 4.5"}]},{"id":"reasoning_effort","name":"Reasoning Effort","category":"thought_level","type":"select","currentValue":"xhigh","options":[{"value":"xhigh","name":"Extra High"},{"value":"high","name":"High"},{"value":"medium","name":"Medium"},{"value":"low","name":"Low"}]}]"#;
const MODELS: &str = r#"{"currentModelId":"grok-4.7","availableModels":[{"modelId":"grok-4.7","name":"Grok 4.7","_meta":{"reasoningEfforts":["xhigh","high","medium","low"]}},{"modelId":"grok-4.7-build-fast","name":"Grok 4.7 Fast","_meta":{"reasoningEfforts":["xhigh","high","medium","low"]}},{"modelId":"grok-4.6","name":"Grok 4.6","_meta":{"reasoningEfforts":["xhigh","high","medium","low"]}},{"modelId":"grok-4.5","name":"Grok 4.5","_meta":{"reasoningEfforts":["high","medium","low"]}}]}"#;

/// `signed_in_new_prompt`: initialize, authenticate, session/new, set model, PONG prompt.
fn rec_new_prompt() -> String {
    let rest = r#"{"dir":"out","msg":{"jsonrpc":"2.0","id":3,"method":"session/new","params":{"cwd":"C:/example/work","mcpServers":[]}}}
{"dir":"in","msg":{"jsonrpc":"2.0","method":"_x.ai/mcp/servers_updated","params":{"mcpServers":[]}}}
{"dir":"in","msg":{"jsonrpc":"2.0","method":"_x.ai/mcp_initialized","params":{"sessionId":"00000000-0000-4000-8000-000000000004","mcpToolCount":0,"elapsedMs":0}}}
{"dir":"in","msg":{"jsonrpc":"2.0","id":3,"result":{"sessionId":"00000000-0000-4000-8000-000000000004","models":@MODELS@,"configOptions":@CONFIG@,"_meta":{"currentWorkingDirectory":"C:/example/work","isGitRepo":false,"gitRoot":null,"showNonGitWarning":false,"feedbackEnabled":true,"codebaseIndexed":[],"x.ai/sessionDetail":{"sessionId":"00000000-0000-4000-8000-000000000004","kind":"build","cwd":"C:/example/work","currentModelId":"grok-4.7"},"x.ai/memoryNotesWritable":false}}}}
{"dir":"out","msg":{"jsonrpc":"2.0","id":4,"method":"session/set_config_option","params":{"sessionId":"00000000-0000-4000-8000-000000000004","configId":"model","value":"grok-4.7-build-fast"}}}
{"dir":"in","msg":{"jsonrpc":"2.0","method":"_x.ai/session_notification","params":{"sessionId":"00000000-0000-4000-8000-000000000004","update":{"sessionUpdate":"model_changed","model_id":"grok-4.7-build-fast","reasoning_effort":"xhigh"}}}}
{"dir":"in","msg":{"jsonrpc":"2.0","id":4,"result":{"configOptions":@CONFIG@}}}
{"dir":"out","msg":{"jsonrpc":"2.0","id":5,"method":"session/prompt","params":{"sessionId":"00000000-0000-4000-8000-000000000004","prompt":[{"type":"text","text":"Reply with exactly the word PONG and nothing else."}]}}}
{"dir":"in","msg":{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"00000000-0000-4000-8000-000000000004","update":{"sessionUpdate":"session_info_update","title":"Reply with exactly PONG only"}}}}
{"dir":"in","msg":{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"00000000-0000-4000-8000-000000000004","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"P"}}}}}
{"dir":"in","msg":{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"00000000-0000-4000-8000-000000000004","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"ONG"}}}}}
{"dir":"in","msg":{"jsonrpc":"2.0","method":"_x.ai/session_notification","params":{"sessionId":"00000000-0000-4000-8000-000000000004","update":{"sessionUpdate":"response_completed","usage":{"input_tokens":16877,"output_tokens":32,"cache_read_input_tokens":1664,"cache_creation_input_tokens":0,"reasoning_tokens":30}}}}}
{"dir":"in","msg":{"jsonrpc":"2.0","method":"_x.ai/session_notification","params":{"sessionId":"00000000-0000-4000-8000-000000000004","update":{"sessionUpdate":"turn_completed","prompt_id":"00000000-0000-4000-8000-000000000005","stop_reason":"end_turn","usage":{"inputTokens":18541,"outputTokens":32,"totalTokens":18573,"cachedReadTokens":1664,"cacheCreationTokens":0,"reasoningTokens":30,"modelCalls":1,"apiDurationMs":35590,"costUsdTicks":695560000,"numTurns":1},"elapsed_ms":35727}}}}
{"dir":"in","msg":{"jsonrpc":"2.0","method":"_x.ai/session/prompt_complete","params":{"sessionId":"00000000-0000-4000-8000-000000000004","promptId":"00000000-0000-4000-8000-000000000005","stopReason":"end_turn","agentResult":null}}}
{"dir":"in","msg":{"jsonrpc":"2.0","id":5,"result":{"stopReason":"end_turn","_meta":{"sessionId":"00000000-0000-4000-8000-000000000004","requestId":"00000000-0000-4000-8000-000000000005","promptId":"00000000-0000-4000-8000-000000000005","totalTokens":18582,"modelId":"grok-4.7-build-fast","inputTokens":18541,"outputTokens":32,"cachedReadTokens":1664,"reasoningTokens":30,"usage":{"inputTokens":18541,"outputTokens":32,"totalTokens":18573,"cachedReadTokens":1664,"cacheCreationTokens":0,"reasoningTokens":30,"modelCalls":1,"apiDurationMs":35590,"costUsdTicks":695560000,"numTurns":1}}}}}"#
        .replace("@MODELS@", MODELS)
        .replace("@CONFIG@", CONFIG_OPTIONS);
    [OUT_INIT, IN_INIT_SIGNED_IN, AUTH_CACHED, &rest].join("\n")
}

/// `signed_in_resume_tool`: a second process resumes the session; the prompt writes a file (one
/// `session/request_permission`), then answers DONE. Two model calls.
fn rec_resume_tool() -> String {
    let chunk = |t: &str| {
        format!(
            r#"{{"dir":"in","msg":{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"{REC_SESSION}","update":{{"sessionUpdate":"agent_message_chunk","content":{{"type":"text","text":"{t}"}}}}}}}}}}"#
        )
    };
    let words = [
        "I'll",
        " create",
        " `",
        "hello",
        ".txt",
        "`",
        " with",
        " the",
        " text",
        " `",
        "hi",
        "`",
        " in",
        " the",
        " current",
        " directory",
        ".",
    ];
    let chunks: Vec<String> = words.iter().map(|w| chunk(w)).collect();
    let head = r#"{"dir":"out","msg":{"jsonrpc":"2.0","id":3,"method":"session/resume","params":{"sessionId":"00000000-0000-4000-8000-000000000004","cwd":"C:/example/work","mcpServers":[]}}}
{"dir":"in","msg":{"jsonrpc":"2.0","method":"_x.ai/mcp/servers_updated","params":{"mcpServers":[]}}}
{"dir":"in","msg":{"jsonrpc":"2.0","method":"_x.ai/mcp_initialized","params":{"sessionId":"00000000-0000-4000-8000-000000000004","mcpToolCount":0,"elapsedMs":0}}}
{"dir":"in","msg":{"jsonrpc":"2.0","method":"_x.ai/session_notification","params":{"sessionId":"00000000-0000-4000-8000-000000000004","update":{"sessionUpdate":"model_changed","model_id":"grok-4.7-build-fast","reasoning_effort":"xhigh"}}}}
{"dir":"in","msg":{"jsonrpc":"2.0","id":3,"result":{"models":@MODELS@,"configOptions":@CONFIG@,"_meta":{"sessionId":"00000000-0000-4000-8000-000000000004","codebaseIndexed":[],"x.ai/sessionDetail":{"sessionId":"00000000-0000-4000-8000-000000000004","kind":"build","cwd":"C:/example/work","currentModelId":"grok-4.7-build-fast","title":"Reply with exactly PONG only"},"x.ai/memoryNotesWritable":false,"x.ai/session/turnCount":1}}}}
{"dir":"out","msg":{"jsonrpc":"2.0","id":4,"method":"session/prompt","params":{"sessionId":"00000000-0000-4000-8000-000000000004","prompt":[{"type":"text","text":"Use your file write tool to create a file named hello.txt containing the text hi in the current directory, then reply DONE."}]}}}"#
        .replace("@MODELS@", &MODELS.replace(r#""currentModelId":"grok-4.7""#, r#""currentModelId":"grok-4.7-build-fast""#))
        .replace("@CONFIG@", &CONFIG_OPTIONS.replacen(r#""currentValue":"grok-4.7""#, r#""currentValue":"grok-4.7-build-fast""#, 1));
    let tail = r#"{"dir":"in","msg":{"jsonrpc":"2.0","method":"_x.ai/session_notification","params":{"sessionId":"00000000-0000-4000-8000-000000000004","update":{"sessionUpdate":"response_completed","usage":{"input_tokens":187,"output_tokens":97,"cache_read_input_tokens":18432,"cache_creation_input_tokens":0,"reasoning_tokens":33}}}}}
{"dir":"in","msg":{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"00000000-0000-4000-8000-000000000004","update":{"sessionUpdate":"tool_call","toolCallId":"call-00000000-0000-4000-8000-000000000008-0","title":"write"}}}}
{"dir":"in","msg":{"jsonrpc":"2.0","method":"_x.ai/session_notification","params":{"sessionId":"00000000-0000-4000-8000-000000000004","update":{"sessionUpdate":"pending_interaction","tool_call_id":"call-00000000-0000-4000-8000-000000000008-0","kind":"permission"}}}}
{"dir":"in","msg":{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"00000000-0000-4000-8000-000000000004","update":{"sessionUpdate":"tool_call_update","toolCallId":"call-00000000-0000-4000-8000-000000000008-0","kind":"edit","title":"Write `C:/example/work\\hello.txt`"}}}}
{"dir":"in","msg":{"jsonrpc":"2.0","id":0,"method":"session/request_permission","params":{"sessionId":"00000000-0000-4000-8000-000000000004","toolCall":{"toolCallId":"call-00000000-0000-4000-8000-000000000008-0","kind":"edit","title":"Write `C:/example/work\\hello.txt`"},"options":[{"optionId":"allow-edits-session","name":"Yes, allow edits in work/ and memory for this session","kind":"allow_always"},{"optionId":"allow-once","name":"Yes","kind":"allow_once"},{"optionId":"reject-once","name":"No, and tell Grok what to do differently","kind":"reject_once"}]}}}
{"dir":"out","msg":{"jsonrpc":"2.0","id":0,"result":{"outcome":{"outcome":"selected","optionId":"allow-once"}}}}
{"dir":"in","msg":{"jsonrpc":"2.0","method":"_x.ai/session_notification","params":{"sessionId":"00000000-0000-4000-8000-000000000004","update":{"sessionUpdate":"interaction_resolved","tool_call_id":"call-00000000-0000-4000-8000-000000000008-0"}}}}
{"dir":"in","msg":{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"00000000-0000-4000-8000-000000000004","update":{"sessionUpdate":"tool_call_update","toolCallId":"call-00000000-0000-4000-8000-000000000008-0","status":"completed"}}}}
{"dir":"in","msg":{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"00000000-0000-4000-8000-000000000004","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"DONE"}}}}}
{"dir":"in","msg":{"jsonrpc":"2.0","method":"_x.ai/session_notification","params":{"sessionId":"00000000-0000-4000-8000-000000000004","update":{"sessionUpdate":"response_completed","usage":{"input_tokens":17102,"output_tokens":15,"cache_read_input_tokens":1664,"cache_creation_input_tokens":0,"reasoning_tokens":14}}}}}
{"dir":"in","msg":{"jsonrpc":"2.0","method":"_x.ai/session_notification","params":{"sessionId":"00000000-0000-4000-8000-000000000004","update":{"sessionUpdate":"turn_completed","prompt_id":"00000000-0000-4000-8000-000000000007","stop_reason":"end_turn","usage":{"inputTokens":37385,"outputTokens":112,"totalTokens":37497,"cachedReadTokens":20096,"cacheCreationTokens":0,"reasoningTokens":47,"modelCalls":2,"apiDurationMs":6475,"costUsdTicks":905960000,"numTurns":2},"elapsed_ms":6610}}}}
{"dir":"in","msg":{"jsonrpc":"2.0","method":"_x.ai/session/prompt_complete","params":{"sessionId":"00000000-0000-4000-8000-000000000004","promptId":"00000000-0000-4000-8000-000000000007","stopReason":"end_turn","agentResult":null}}}
{"dir":"in","msg":{"jsonrpc":"2.0","id":4,"result":{"stopReason":"end_turn","_meta":{"sessionId":"00000000-0000-4000-8000-000000000004","requestId":"00000000-0000-4000-8000-000000000007","promptId":"00000000-0000-4000-8000-000000000007","totalTokens":18788,"modelId":"grok-4.7-build-fast","inputTokens":18766,"outputTokens":15,"cachedReadTokens":1664,"reasoningTokens":14,"usage":{"inputTokens":37385,"outputTokens":112,"totalTokens":37497,"cachedReadTokens":20096,"cacheCreationTokens":0,"reasoningTokens":47,"modelCalls":2,"apiDurationMs":6475,"costUsdTicks":905960000,"numTurns":2}}}}}"#;
    [
        OUT_INIT,
        IN_INIT_SIGNED_IN,
        AUTH_CACHED,
        &head,
        &chunks.join("\n"),
        tail,
    ]
    .join("\n")
}

/// `signed_in_resume_gone`: resume of an id the CLI no longer has.
fn rec_resume_gone() -> String {
    let rest = r#"{"dir":"out","msg":{"jsonrpc":"2.0","id":3,"method":"session/resume","params":{"sessionId":"00000000-0000-4000-8000-000000000010","cwd":"C:/example/work","mcpServers":[]}}}
{"dir":"in","msg":{"jsonrpc":"2.0","method":"_x.ai/mcp/servers_updated","params":{"mcpServers":[]}}}
{"dir":"in","msg":{"jsonrpc":"2.0","id":3,"error":{"code":-32603,"message":"Path not found.","data":{"detail":"The system cannot find the path specified. (os error 3)","code":"FS_NOT_FOUND"}}}}"#;
    [OUT_INIT, IN_INIT_SIGNED_IN, AUTH_CACHED, rest].join("\n")
}

/// `auth_required`: `GROK_HOME` = an empty dir; `cached_token` is not advertised.
const REC_AUTH_REQUIRED: &str = r#"{"dir":"out","msg":{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":1,"clientInfo":{"name":"saengharness","version":"0.1.0"},"clientCapabilities":{"fs":{"readTextFile":false,"writeTextFile":false},"terminal":false}}}}
{"dir":"in","msg":{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":true,"promptCapabilities":{"image":true,"audio":false,"embeddedContext":true},"mcpCapabilities":{"http":true,"sse":true},"sessionCapabilities":{"list":{},"resume":{},"close":{}},"auth":{}},"authMethods":[{"id":"grok.com","name":"Grok","description":"Sign in with Grok"}],"_meta":{"currentWorkingDirectory":"C:/example/work","agentVersion":"1.0.97","agentId":"00000000-0000-4000-8000-000000000001","agentInstanceId":"00000000-0000-4000-8000-000000000011","hostname":"example-host","metadata":null,"grokShell":true,"defaultAuthMethodId":null,"x.ai/mcp/sdk":true,"x.ai/pluginDirs":true,"modelState":{"currentModelId":"grok-4.6","availableModels":[{"modelId":"grok-4.6","name":"Grok 4.6"},{"modelId":"grok-4.5","name":"Grok 4.5"}]},"mcpServers":[],"mcpApps":false,"cancelRewind":true,"sessionRecap":true,"feedbackTraceOffer":false,"voiceMode":true}}}}
{"dir":"in","msg":{"jsonrpc":"2.0","method":"_x.ai/mcp/servers_updated","params":{"mcpServers":[]}}}
{"dir":"out","msg":{"jsonrpc":"2.0","id":2,"method":"session/new","params":{"cwd":"C:/example/work","mcpServers":[]}}}
{"dir":"in","msg":{"jsonrpc":"2.0","id":2,"error":{"code":-32000,"message":"Authentication required","data":"no auth method id provided"}}}"#;

/// Replay a recording: each client line must match the recorded request's method and params
/// (initialize: method only); the recorded agent lines up to the next request are sent back.
/// `tail` runs after the recording (scripted continuation).
fn replay_then<F>(rec: &str, tail: F) -> (Client, JoinHandle<Vec<Value>>)
where
    F: FnOnce(&mut Agent, &mut Vec<Value>) + Send + 'static,
{
    let mut steps: Vec<(Value, Vec<Value>)> = Vec::new();
    for line in rec.lines() {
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

fn replay(rec: &str) -> (Client, JoinHandle<Vec<Value>>) {
    replay_then(rec, |_, _| {})
}

#[test]
fn recorded_new_session_pong_reads_usage_from_meta() {
    let (mut c, agent) = replay(&rec_new_prompt());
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
    let (mut c, agent) = replay(&rec_resume_tool());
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
            &mut |p| tools.push(p.clone()),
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
    let (mut c, agent) = replay_then(&rec_resume_gone(), |a, seen| {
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
    let (mut c, agent) = replay(REC_AUTH_REQUIRED);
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

const ALL_OFF: [&str; 4] = [
    "GROK_FEEDBACK_ENABLED",
    "GROK_WORKFLOWS",
    "GROK_TURN_SUMMARY",
    "GROK_CLAUDE_SKILLS_ENABLED",
];

fn vars(out: &[(String, String)]) -> Vec<&str> {
    assert!(out.iter().all(|(_, v)| v == "0"), "{out:?}");
    out.iter().map(|(k, _)| k.as_str()).collect()
}

#[test]
fn features_unset_and_no_layer_turn_all_four_off() {
    let home = tempfile::tempdir().unwrap();
    assert_eq!(vars(&grok_feature_env(&|_| None, home.path())), ALL_OFF);
}

#[test]
fn features_env_set_is_left_alone() {
    let home = tempfile::tempdir().unwrap();
    let env = |k: &str| (k == "GROK_WORKFLOWS").then(|| "1".to_string());
    assert_eq!(
        vars(&grok_feature_env(&env, home.path())),
        [
            "GROK_FEEDBACK_ENABLED",
            "GROK_TURN_SUMMARY",
            "GROK_CLAUDE_SKILLS_ENABLED"
        ]
    );
}

#[test]
fn features_key_in_a_layer_is_left_alone() {
    let home = tempfile::tempdir().unwrap();
    std::fs::write(
        home.path().join("config.toml"),
        "[features]\nfeedback = true\n",
    )
    .unwrap();
    let extra = home.path().join("extra.json");
    std::fs::write(&extra, r#"{"compat": {"claude": {"skills": false}}}"#).unwrap();
    let extra_s = extra.to_string_lossy().to_string();
    let env = move |k: &str| match k {
        "GROK_CONFIG_PATH" => Some(extra_s.clone()),
        "GROK_CONFIG" => Some(r#"{"workflows": {"enabled": true}}"#.to_string()),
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
