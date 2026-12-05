//! `claude::sdk` client against a scripted CLI (two `std::io::pipe`s and a thread) and replays of
//! the recorded CLI 2.1.334 exchanges in `tests/fixtures/claude_sdk/`; plus `claude::permission`.

use bot::claude::permission::{Decision, Policy, Rule};
use bot::claude::sdk::{SdkClient, SdkError};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, PipeReader, PipeWriter, Write};
use std::thread::JoinHandle;
use std::time::Duration;

/// The CLI side: reads what the client wrote, writes what the script says.
struct Cli {
    from_client: BufReader<PipeReader>,
    to_client: PipeWriter,
}

impl Cli {
    fn recv(&mut self) -> Value {
        let mut line = String::new();
        self.from_client.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap_or_else(|e| panic!("bad line {line:?}: {e}"))
    }
    fn send(&mut self, v: Value) {
        writeln!(self.to_client, "{v}").unwrap();
    }
    fn answer(&mut self, req: &Value, response: Value) {
        self.send(
            json!({"type": "control_response", "response": {"subtype": "success",
            "request_id": req["request_id"], "response": response}}),
        );
    }
    /// Read the client's `initialize` and answer it.
    fn handshake(&mut self) -> Value {
        let req = self.recv();
        assert_eq!(req["type"], "control_request");
        assert_eq!(req["request"]["subtype"], "initialize");
        self.answer(
            &req,
            json!({"models": [
                    {"value": "default", "resolvedModel": "claude-opus-5-5", "displayName": "Default (recommended)"},
                    {"value": "sonnet", "displayName": "Sonnet"}],
                "commands": [{"name": "compact"}, {"name": "clear"}],
                "claude_code_version": "2.1.334", "current_permission_mode": "default"}),
        );
        req
    }
    fn system_init(&mut self) {
        self.send(
            json!({"type": "system", "subtype": "init", "session_id": SESSION,
            "model": "claude-opus-5-5", "permissionMode": "default", "tools": ["Bash", "Write"]}),
        );
    }
    fn result(&mut self, text: &str) {
        self.send(
            json!({"type": "result", "subtype": "success", "is_error": false,
            "result": text, "session_id": SESSION, "total_cost_usd": 0.01,
            "usage": {"input_tokens": 3, "output_tokens": 5, "cache_read_input_tokens": 7},
            "modelUsage": {"claude-opus-5-5": {"costUSD": 0.01}}}),
        );
    }
}

const SESSION: &str = "00000000-0000-4000-8000-000000000001";

type Client = SdkClient<PipeWriter>;

fn connect<F>(policy: Policy, script: F) -> (Client, JoinHandle<Vec<Value>>)
where
    F: FnOnce(&mut Cli) -> Vec<Value> + Send + 'static,
{
    let (client_in, cli_out) = std::io::pipe().unwrap();
    let (cli_in, client_out) = std::io::pipe().unwrap();
    let handle = std::thread::spawn(move || {
        let mut cli = Cli {
            from_client: BufReader::new(cli_in),
            to_client: cli_out,
        };
        script(&mut cli)
    });
    (
        SdkClient::new(BufReader::new(client_in), client_out, policy),
        handle,
    )
}

const LIMIT: Duration = Duration::from_secs(10);

fn ignore() -> impl FnMut(&Value) {
    |_| {}
}

#[test]
fn initialize_reads_models_commands_and_version() {
    let (mut c, cli) = connect(Policy::allow_all(), |cli| vec![cli.handshake()]);
    let init = c.initialize(json!({}), Some(LIMIT)).unwrap().clone();
    assert_eq!(init.models.len(), 2);
    assert_eq!(init.models[0].value, "default");
    assert_eq!(
        init.models[0].resolved_model.as_deref(),
        Some("claude-opus-5-5")
    );
    assert_eq!(init.models[1].display_name, "Sonnet");
    assert_eq!(init.commands, ["compact", "clear"]);
    assert_eq!(init.version.as_deref(), Some("2.1.334"));
    assert_eq!(init.permission_mode.as_deref(), Some("default"));
    let seen = cli.join().unwrap();
    assert_eq!(seen[0]["request"]["hooks"], Value::Null);
}

#[test]
fn prompt_returns_reply_session_and_usage() {
    let (mut c, cli) = connect(Policy::allow_all(), |cli| {
        cli.handshake();
        let user = cli.recv();
        cli.system_init();
        cli.send(json!({"type": "assistant", "session_id": SESSION,
            "message": {"content": [{"type": "text", "text": "PONG"}]}}));
        cli.result("PONG");
        vec![user]
    });
    c.initialize(json!({}), Some(LIMIT)).unwrap();
    let mut kinds = Vec::new();
    let out = c
        .prompt("ping", LIMIT, &mut |m| kinds.push(m["type"].clone()))
        .unwrap();
    assert_eq!(out.result.reply, "PONG");
    assert!(out.result.finished);
    assert_eq!(out.result.session_id.as_deref(), Some(SESSION));
    assert_eq!(out.result.usage.as_ref().unwrap()["output_tokens"], 5);
    assert_eq!(out.result.cost_usd, Some(0.01));
    assert_eq!(out.result.model.as_deref(), Some("claude-opus-5-5"));
    assert_eq!(out.subtype, "success");
    let sys = out.system.unwrap();
    assert_eq!((sys.session_id.as_str(), sys.tools.len()), (SESSION, 2));
    assert_eq!(kinds, ["system", "assistant", "result"]);
    let user = &cli.join().unwrap()[0];
    assert_eq!(user["type"], "user");
    assert_eq!(user["message"]["content"][0]["text"], "ping");
}

/// The CLI asks `can_use_tool` twice; the policy allows `Write` (input echoed) and denies
/// `Bash(git push:*)`.
#[test]
fn can_use_tool_is_answered_by_the_policy() {
    let policy = Policy::deny_list(["Bash(git push:*)"]);
    let (mut c, cli) = connect(policy, |cli| {
        cli.handshake();
        cli.recv();
        cli.system_init();
        let mut seen = Vec::new();
        for (id, tool, input) in [
            (
                "p1",
                "Write",
                json!({"file_path": "C:/example/a.txt", "content": "hi"}),
            ),
            ("p2", "Bash", json!({"command": "git push origin main"})),
        ] {
            cli.send(json!({"type": "control_request", "request_id": id,
                "request": {"subtype": "can_use_tool", "tool_name": tool, "input": input}}));
            seen.push(cli.recv());
        }
        cli.result("done");
        seen
    });
    c.initialize(json!({}), Some(LIMIT)).unwrap();
    assert_eq!(
        c.prompt("go", LIMIT, &mut ignore()).unwrap().result.reply,
        "done"
    );
    let seen = cli.join().unwrap();
    let allow = &seen[0]["response"];
    assert_eq!(
        (allow["subtype"].as_str(), allow["request_id"].as_str()),
        (Some("success"), Some("p1"))
    );
    assert_eq!(allow["response"]["behavior"], "allow");
    assert_eq!(allow["response"]["updatedInput"]["content"], "hi");
    let deny = &seen[1]["response"];
    assert_eq!(deny["request_id"], "p2");
    assert_eq!(deny["response"]["behavior"], "deny");
    assert!(
        deny["response"]["message"]
            .as_str()
            .unwrap()
            .contains("Bash(git push:*)")
    );
}

#[test]
fn unknown_cli_request_gets_an_error_response() {
    let (mut c, cli) = connect(Policy::allow_all(), |cli| {
        cli.handshake();
        cli.recv();
        cli.send(json!({"type": "control_request", "request_id": "x1",
            "request": {"subtype": "hook_callback", "callback_id": "h"}}));
        let answer = cli.recv();
        cli.result("ok");
        vec![answer]
    });
    c.initialize(json!({}), Some(LIMIT)).unwrap();
    c.prompt("go", LIMIT, &mut ignore()).unwrap();
    let r = &cli.join().unwrap()[0]["response"];
    assert_eq!(
        (r["subtype"].as_str(), r["request_id"].as_str()),
        (Some("error"), Some("x1"))
    );
    assert!(r["error"].as_str().unwrap().contains("hook_callback"));
}

#[test]
fn control_error_answer_is_an_error() {
    let (mut c, cli) = connect(Policy::allow_all(), |cli| {
        let req = cli.recv();
        cli.send(
            json!({"type": "control_response", "response": {"subtype": "error",
            "request_id": req["request_id"], "error": "nope"}}),
        );
        vec![req]
    });
    let err = c
        .request("set_model", json!({"model": "x"}), Some(LIMIT))
        .unwrap_err();
    assert_eq!(
        err,
        SdkError::Control {
            subtype: "set_model".into(),
            message: "nope".into()
        }
    );
    assert_eq!(cli.join().unwrap()[0]["request"]["model"], "x");
}

/// Timeout: `interrupt` is sent; the CLI's error `result` inside the grace = answered.
#[test]
fn timeout_sends_interrupt_and_waits_for_the_result() {
    let (mut c, cli) = connect(Policy::allow_all(), |cli| {
        cli.handshake();
        cli.recv();
        cli.system_init();
        let int = cli.recv();
        cli.answer(&int, json!({"still_queued": []}));
        cli.send(
            json!({"type": "result", "subtype": "error_during_execution", "is_error": true,
            "session_id": SESSION}),
        );
        vec![int]
    });
    c.initialize(json!({}), Some(LIMIT)).unwrap();
    let err = c
        .prompt("count", Duration::from_millis(200), &mut ignore())
        .unwrap_err();
    assert!(
        matches!(err, SdkError::Timeout { answered: true, ref what, .. } if what == "prompt"),
        "{err:?}"
    );
    assert_eq!(cli.join().unwrap()[0]["request"]["subtype"], "interrupt");
}

#[test]
fn timeout_without_result_in_the_grace_is_unanswered() {
    let (mut c, cli) = connect(Policy::allow_all(), |cli| {
        cli.handshake();
        cli.recv();
        let int = cli.recv();
        // Keep the pipe open past the grace, then end.
        std::thread::sleep(Duration::from_millis(400));
        vec![int]
    });
    c.initialize(json!({}), Some(LIMIT)).unwrap();
    c.interrupt_grace = Duration::from_millis(100);
    let err = c
        .prompt("count", Duration::from_millis(100), &mut ignore())
        .unwrap_err();
    assert!(
        matches!(
            err,
            SdkError::Timeout {
                answered: false,
                ..
            }
        ),
        "{err:?}"
    );
    cli.join().unwrap();
}

#[test]
fn closed_output_is_closed() {
    let (mut c, cli) = connect(Policy::allow_all(), |cli| vec![cli.recv()]);
    assert_eq!(
        c.initialize(json!({}), Some(LIMIT)).unwrap_err(),
        SdkError::Closed
    );
    cli.join().unwrap();
}

#[test]
fn permission_rules_parse_and_match() {
    assert_eq!(
        Rule::parse("Agent(statusline-setup)"),
        Some(Rule {
            tool: "Agent".into(),
            arg: Some("statusline-setup".into())
        })
    );
    assert_eq!(Rule::parse("  "), None);
    assert_eq!(Rule::parse("Bash(git"), None);
    let p = Policy::deny_list([
        "CronCreate",
        "Agent(statusline-setup)",
        "Bash(git push:*)",
        "bad(",
    ]);
    assert_eq!(p.deny.len(), 3);
    let deny = |t: &str, i: Value| matches!(p.decide(t, &i), Decision::Deny { .. });
    assert!(deny("CronCreate", json!({})));
    // The CLI names its sub-agent tool `Task`.
    assert!(deny("Task", json!({"subagent_type": "statusline-setup"})));
    assert!(!deny("Task", json!({"subagent_type": "Explore"})));
    assert!(deny("Bash", json!({"command": "git push -f"})));
    assert!(!deny("Bash", json!({"command": "git status"})));
    assert!(!deny("Read", json!({"file_path": "x"})));
    assert_eq!(
        Policy::allow_all().decide("Bash", &json!({})),
        Decision::Allow
    );
    assert_eq!(
        Decision::Allow.response(&json!({"a": 1})),
        json!({"behavior": "allow", "updatedInput": {"a": 1}})
    );
}

/// CS.4 tool trimming: the default `CLAUDE_DISALLOWED_TOOLS` names only tools, agents and skills
/// the recorded CLI 2.1.334 lists, reaches both transports' argv as one `--disallowedTools`, and
/// the same list denies `can_use_tool` (bare and `Tool(arg)` entries).
#[test]
fn default_disallowed_tools_exist_reach_the_argv_and_are_denied() {
    use bot::claude::run::{ClaudeSettings, claude_args};
    let s = ClaudeSettings::default();
    let path = format!(
        "{}/../../tests/fixtures/claude_sdk/init_tool_allow.jsonl",
        env!("CARGO_MANIFEST_DIR")
    );
    let init: Value = std::fs::read_to_string(&path)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap()["msg"].clone())
        .find(|m| m["type"] == "system" && m["subtype"] == "init")
        .unwrap();
    let listed = |key: &str, name: &str| init[key].as_array().unwrap().iter().any(|v| v == name);
    for rule in Policy::deny_list(&s.disallowed_tools).deny {
        let tool = if rule.tool == "Agent" {
            "Task"
        } else {
            &rule.tool
        };
        assert!(listed("tools", tool), "{rule} not in the recorded tools");
        match (rule.tool.as_str(), rule.arg.as_deref()) {
            ("Agent", Some(a)) => assert!(listed("agents", a), "{rule}"),
            ("Skill", Some(a)) => assert!(listed("skills", a), "{rule}"),
            _ => {}
        }
    }
    for sdk in [true, false] {
        let args = claude_args(&ClaudeSettings { sdk, ..s.clone() }, None, None);
        let i = args.iter().position(|a| a == "--disallowedTools").unwrap();
        assert_eq!(args[i + 1], s.disallowed_tools.join(","));
        assert!(
            args[i + 1].contains("CronCreate") && args[i + 1].contains("Agent(statusline-setup)")
        );
    }
    let none = ClaudeSettings {
        disallowed_tools: Vec::new(),
        ..s.clone()
    };
    assert!(
        !claude_args(&none, None, None)
            .iter()
            .any(|a| a == "--disallowedTools")
    );
    let p = Policy::deny_list(&s.disallowed_tools);
    let deny = |t: &str, i: Value| match p.decide(t, &i) {
        Decision::Deny { message } => Some(message),
        Decision::Allow => None,
    };
    assert_eq!(
        deny("ScheduleWakeup", json!({})).as_deref(),
        Some("The tool ScheduleWakeup is blocked by the host's policy.")
    );
    assert!(deny("Task", json!({"subagent_type": "statusline-setup"})).is_some());
    assert!(deny("Skill", json!({"skill": "schedule"})).is_some());
    assert!(deny("Skill", json!({"skill": "verify"})).is_none());
    assert!(deny("Task", json!({"subagent_type": "Explore"})).is_none());
    assert!(deny("Bash", json!({"command": "ls"})).is_none());
}

/// TT1 (design cli-tool-trimming T1/T3): the default `CLAUDE_TOOLS` reaches both transports' argv
/// as one `--tools` before `CLAUDE_FLAGS`, `[]` gives no flag, and the live init recorded with that
/// list plus a stdio MCP server (CLI 2.1.334) lists exactly the allow-list plus `mcp__*` tools.
#[test]
fn default_tools_reach_the_argv_and_match_the_recorded_init() {
    use bot::claude::run::{ClaudeSettings, claude_args};
    let s = ClaudeSettings::default();
    assert!(s.tools.iter().any(|t| t == "Bash") && s.tools.iter().any(|t| t == "ToolSearch"));
    for sdk in [true, false] {
        let args = claude_args(&ClaudeSettings { sdk, ..s.clone() }, None, None);
        let i = args.iter().position(|a| a == "--tools").unwrap();
        assert_eq!(args[i + 1], s.tools.join(","));
        let flags = args
            .iter()
            .position(|a| a == "--dangerously-skip-permissions");
        assert!(flags.is_none_or(|f| f > i), "--tools after CLAUDE_FLAGS");
    }
    let none = ClaudeSettings {
        tools: Vec::new(),
        ..s.clone()
    };
    assert!(
        !claude_args(&none, None, None)
            .iter()
            .any(|a| a == "--tools")
    );
    let path = format!(
        "{}/../../tests/fixtures/claude_sdk/init_tools_trimmed.jsonl",
        env!("CARGO_MANIFEST_DIR")
    );
    let init: Value = std::fs::read_to_string(&path)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap()["msg"].clone())
        .find(|m| m["type"] == "system" && m["subtype"] == "init")
        .unwrap();
    let mut built_in: Vec<&str> = Vec::new();
    let mut mcp = 0;
    for t in init["tools"].as_array().unwrap() {
        let t = t.as_str().unwrap();
        if t.starts_with("mcp__") {
            mcp += 1;
        } else {
            built_in.push(t);
        }
    }
    assert!(
        mcp > 0,
        "recorded MCP tools missing: --tools must not hide them"
    );
    let mut want: Vec<&str> = s.tools.iter().map(String::as_str).collect();
    want.sort_unstable();
    built_in.sort_unstable();
    assert_eq!(built_in, want);
}

/// Replay a recorded exchange (CLI 2.1.334, 2026-12-05): each client line must match the recorded
/// one's type and subtype (and `behavior` for a permission answer); the recorded CLI lines up to
/// the next client line are sent back, with the client's own request ids swapped in.
fn replay(name: &str, policy: Policy) -> (Client, JoinHandle<Vec<Value>>) {
    let path = format!(
        "{}/../../tests/fixtures/claude_sdk/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    let mut steps: Vec<(Value, Vec<Value>)> = Vec::new();
    for line in std::fs::read_to_string(&path).unwrap().lines() {
        let v: Value = serde_json::from_str(line).unwrap();
        if v["dir"] == "in" {
            steps.push((v["msg"].clone(), Vec::new()));
        } else {
            steps.last_mut().unwrap().1.push(v["msg"].clone());
        }
    }
    connect(policy, move |cli| {
        let mut ids: HashMap<String, Value> = HashMap::new();
        let mut seen = Vec::new();
        for (want, answers) in steps {
            let got = cli.recv();
            assert_eq!(got["type"], want["type"]);
            match want["type"].as_str() {
                Some("control_request") => {
                    assert_eq!(got["request"]["subtype"], want["request"]["subtype"]);
                    ids.insert(
                        want["request_id"].as_str().unwrap().into(),
                        got["request_id"].clone(),
                    );
                }
                Some("control_response") => {
                    assert_eq!(
                        got["response"]["request_id"],
                        want["response"]["request_id"]
                    );
                    assert_eq!(
                        got["response"]["response"]["behavior"],
                        want["response"]["response"]["behavior"]
                    );
                }
                _ => {}
            }
            for mut answer in answers {
                if let Some(mapped) = answer["response"]["request_id"]
                    .as_str()
                    .and_then(|id| ids.get(id))
                {
                    answer["response"]["request_id"] = mapped.clone();
                }
                cli.send(answer);
            }
            seen.push(got);
        }
        seen
    })
}

#[test]
fn recorded_init_and_tool_allow() {
    let (mut c, cli) = replay("init_tool_allow.jsonl", Policy::allow_all());
    let init = c.initialize(json!({}), Some(LIMIT)).unwrap().clone();
    assert_eq!(init.version.as_deref(), Some("2.1.334"));
    assert_eq!(init.models[0].value, "default");
    assert!(init.models.iter().any(|m| m.value == "opus"));
    let out = c.prompt("write", LIMIT, &mut ignore()).unwrap();
    assert_eq!(out.result.reply, "DONE");
    assert_eq!(out.subtype, "success");
    let sys = out.system.unwrap();
    assert!(sys.tools.iter().any(|t| t == "Write"));
    assert_eq!(
        out.result.session_id.as_deref(),
        Some(sys.session_id.as_str())
    );
    let usage = out.result.usage.unwrap();
    assert!(usage["output_tokens"].as_u64().unwrap() > 0);
    assert_eq!(cli.join().unwrap().len(), 3);
}

#[test]
fn recorded_tool_deny() {
    let (mut c, cli) = replay("tool_deny.jsonl", Policy::deny_list(["Write"]));
    c.initialize(json!({}), Some(LIMIT)).unwrap();
    let out = c.prompt("write", LIMIT, &mut ignore()).unwrap();
    assert_eq!(out.result.reply, "REFUSED");
    assert!(out.stdout.contains("permission_denials"));
    cli.join().unwrap();
}

#[test]
fn recorded_unknown_subtype_is_refused_by_the_cli() {
    let (mut c, cli) = replay("unknown_subtype.jsonl", Policy::allow_all());
    c.initialize(json!({}), Some(LIMIT)).unwrap();
    let err = c
        .request("no_such_subtype", json!({}), Some(LIMIT))
        .unwrap_err();
    assert!(
        matches!(&err, SdkError::Control { message, .. } if message.contains("Unsupported control request subtype")),
        "{err:?}"
    );
    assert_eq!(
        c.prompt("pong", LIMIT, &mut ignore()).unwrap().result.reply,
        "PONG"
    );
    cli.join().unwrap();
}

#[test]
fn recorded_interrupt_ends_the_turn() {
    let (mut c, cli) = replay("interrupt.jsonl", Policy::allow_all());
    c.initialize(json!({}), Some(LIMIT)).unwrap();
    let err = c
        .prompt("count", Duration::from_millis(300), &mut ignore())
        .unwrap_err();
    assert!(
        matches!(err, SdkError::Timeout { answered: true, .. }),
        "{err:?}"
    );
    cli.join().unwrap();
}

/// The SDK spawn runs `Program::Claude` (`CLAUDE_COMMAND`) and logs under the claude prefix, so
/// `diag log --grep "claude: "` finds it; the agy spawn keeps `agy: acp`. Driven with this test
/// binary as the "claude" exe (`--list` prints and exits).
#[test]
fn sdk_spawn_runs_the_claude_command_and_logs_under_the_claude_prefix() {
    let log = crate::fake::captured();
    let exe = std::env::current_exe().unwrap();
    let launch = bot::agy::acp::Launch {
        inputs: common::process::ProgramInputs {
            claude_command: Some(exe.to_string_lossy().into_owned()),
            ..Default::default()
        },
        args: vec!["--list".into()],
        cwd: std::env::temp_dir(),
        env: std::env::vars().collect(),
        show_tool_consoles: false,
        job_id: None,
    };
    let procs = bot::kill_job::JobProcs::default();
    let mut conn = (bot::claude::sdk::real_spawn())(&launch, &procs).unwrap();
    assert!(conn.pid.is_some());
    let mut first = String::new();
    conn.reader.read_line(&mut first).unwrap();
    assert!(
        !first.is_empty(),
        "the spawned exe wrote to the piped stdout"
    );
    (conn.kill)();
    let lines = log.borrow().clone();
    for want in ["claude: sdk spawned", "claude: sdk process ended"] {
        assert!(lines.iter().any(|l| l.contains(want)), "{want}: {lines:?}");
    }
    assert!(!lines.iter().any(|l| l.contains("agy: acp")), "{lines:?}");
}

#[test]
fn recorded_resume_keeps_the_session_id() {
    let (mut c, cli) = replay("resume.jsonl", Policy::allow_all());
    c.initialize(json!({}), Some(LIMIT)).unwrap();
    let out = c.prompt("which", LIMIT, &mut ignore()).unwrap();
    assert_eq!(out.result.reply, "note.txt");
    // `--resume` keeps the id of the resumed turn (`init_tool_allow.jsonl`; one redaction map).
    let id = out.result.session_id.unwrap();
    assert_eq!(id, out.system.unwrap().session_id);
    let allow = std::fs::read_to_string(format!(
        "{}/../../tests/fixtures/claude_sdk/init_tool_allow.jsonl",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap();
    assert!(allow.contains(&format!("\"session_id\": \"{id}\"")));
    cli.join().unwrap();
}
