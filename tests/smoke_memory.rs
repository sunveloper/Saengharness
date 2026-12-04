//! Live smoke: the real claude CLI against the memory wiring the bot hands it. Proves what unit
//! tests cannot: the CLI expands `${SAENGHARNESS_MEMORY_TOKEN}` in `--mcp-config`, the read-gate
//! hook inherits the CLI env (token + `SAENGHARNESS_LOGS_DIR`), both log to the bot file, and on a
//! git repo the pre-turn repo map writes `.git/saengharness-codegraph.db` while outline/unfold work.
//! Needs `claude` on PATH (or env `CLAUDE_COMMAND`) and a logged-in account; costs one haiku
//! turn. Run: `cargo test --test all smoke_memory:: -- --ignored --nocapture` (docs/dev-scripts.md#smoke-memory).

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bot::hooks::{self, Hooks, MemoryMcp, Subagent};
use bot::memory_api::Endpoint;
use bot::{mcp_memory, read_gate};
use common::codegraph;
use common::process::{ConsoleMode, Program, ProgramInputs, SpawnSpec, std_command};
use serde_json::{Value, json};

const MARKER: &str = "SMOKE-MARKER-7731";
const TIMEOUT: Duration = Duration::from_secs(300);

/// One request the fake memory API saw: `METHOD path`, and whether its bearer matched.
#[derive(Debug)]
struct Hit {
    line: String,
    authorized: bool,
}

/// Fake memory API on `127.0.0.1:0`: 401 unless `Bearer <token>`; mem-search answers
/// [`MARKER`], by-file answers one note newer than any file.
fn fake_api(token: &str) -> (String, Arc<Mutex<Vec<Hit>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let hits: Arc<Mutex<Vec<Hit>>> = Arc::default();
    let (log, bearer) = (hits.clone(), format!("Bearer {token}"));
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let (log, bearer) = (log.clone(), bearer.clone());
            std::thread::spawn(move || answer(stream, &bearer, &log));
        }
    });
    (url, hits)
}

fn answer(stream: TcpStream, bearer: &str, log: &Mutex<Vec<Hit>>) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    let (mut auth, mut len) = (String::new(), 0usize);
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header).unwrap() == 0 || header.trim().is_empty() {
            break;
        }
        let (name, value) = header.split_once(':').unwrap_or((&header, ""));
        match name.trim().to_ascii_lowercase().as_str() {
            "authorization" => auth = value.trim().to_string(),
            "content-length" => len = value.trim().parse().unwrap_or(0),
            _ => {}
        }
    }
    let mut body = vec![0; len];
    let _ = reader.read_exact(&mut body);
    let authorized = auth == bearer;
    let line = line.trim().to_string();
    let (status, reply) = if !authorized {
        ("401 Unauthorized", json!({"error": "unauthorized"}))
    } else if line.contains("/api/memory/mem-search") {
        let text = format!("{MARKER}: chose tabs over spaces in big.py");
        (
            "200 OK",
            json!({"content": [{"type": "text", "text": text}], "isError": false}),
        )
    } else if line.contains("/api/memory/observations/by-file") {
        let note = json!({"type": "decision", "title": "Smoke note", "created_at_epoch": 4_102_444_800_000i64});
        ("200 OK", json!({"observations": [note], "count": 1}))
    } else {
        ("404 Not Found", json!({}))
    };
    log.lock().unwrap().push(Hit { line, authorized });
    let body = reply.to_string();
    let mut out = stream;
    let _ = write!(
        out,
        "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    );
}

/// A Python file over the gate's 1500-byte floor, with symbols for outline.
fn big_py() -> String {
    let mut src =
        String::from("class Parser:\n    def parse(self, text):\n        return text.split()\n\n");
    for i in 0..40 {
        src.push_str(&format!(
            "def helper_{i}(value):\n    return value * {i} + 1\n\n"
        ));
    }
    src
}

/// Every tool result text in a stream-json transcript, keyed by the tool name that produced it.
fn tool_results(stream: &str) -> Vec<(String, String)> {
    let events: Vec<Value> = stream
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect();
    let content = |e: &Value| {
        e["message"]["content"]
            .as_array()
            .cloned()
            .unwrap_or_default()
    };
    let mut names = std::collections::HashMap::new();
    for block in events
        .iter()
        .filter(|e| e["type"] == "assistant")
        .flat_map(content)
    {
        if block["type"] == "tool_use" {
            names.insert(
                block["id"].as_str().unwrap_or("").to_string(),
                block["name"].as_str().unwrap_or("").to_string(),
            );
        }
    }
    let mut out = Vec::new();
    for block in events
        .iter()
        .filter(|e| e["type"] == "user")
        .flat_map(content)
    {
        if block["type"] == "tool_result" {
            let text = match &block["content"] {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            let name = names
                .get(block["tool_use_id"].as_str().unwrap_or(""))
                .cloned()
                .unwrap_or_default();
            out.push((name, text));
        }
    }
    out
}

fn result_of<'a>(results: &'a [(String, String)], tool: &str) -> Option<&'a str> {
    results
        .iter()
        .find(|(name, _)| name == tool)
        .map(|(_, text)| text.as_str())
}

#[test]
#[ignore = "live: real claude CLI + account; run with --ignored"]
fn claude_cli_reaches_memory_tools_and_read_gate_with_the_env_token() {
    let tmp = tempfile::tempdir().unwrap();
    let (repo, session, logs) = (
        tmp.path().join("repo"),
        tmp.path().join("session"),
        tmp.path().join("logs"),
    );
    for dir in [&repo, &session] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let big = repo.join("big.py");
    std::fs::write(&big, big_py()).unwrap();
    for git in [&["init", "-q"][..], &["add", "big.py"]] {
        let ok = std::process::Command::new("git")
            .args(git)
            .current_dir(&repo)
            .status()
            .expect("git not on PATH")
            .success();
        assert!(ok, "git {git:?} failed");
    }
    // What `memory_inject` runs before a turn on a git repo.
    let map = codegraph::build_repo_map(&repo, "Parser parse", &codegraph::Settings::default());
    assert!(
        repo.join(".git")
            .join("saengharness-codegraph.db")
            .is_file(),
        "repo map wrote no codegraph db; map: {map:?}"
    );
    assert!(map.contains("Parser"), "repo map misses Parser: {map:?}");

    let token = bot::memory_api::new_token();
    let (url, hits) = fake_api(&token);
    let exe = Path::new(env!("CARGO_BIN_EXE_saengharness"));
    let endpoint = Endpoint {
        url: url.clone(),
        token: token.clone(),
    };
    let repo_root = repo.to_string_lossy().into_owned();

    // The same builders `ClaudeEnv` uses: read-gate context + settings, MCP config.
    let gate = read_gate::write_context(&session, Some(&repo), "smoke", Some(&endpoint));
    assert!(!gate.is_empty(), "read_gate.json not written");
    let mut args: Vec<String> = [
        "-p",
        "--output-format",
        "stream-json",
        "--verbose",
        "--model",
        "haiku",
    ]
    .map(String::from)
    .to_vec();
    args.extend(hooks::claude_settings_args(
        &session,
        exe,
        &Hooks {
            read_gate_context: &gate,
            ..Hooks::default()
        },
    ));
    let sub = Subagent {
        agy_command: "agy",
        model: "",
        timeout_s: 30,
        lounge_url: "",
    };
    let memory = MemoryMcp {
        url: &url,
        project: "smoke",
        repo_root: &repo_root,
    };
    args.extend(hooks::mcp_config_args_with(
        &session,
        exe,
        &sub,
        Some(&memory),
        None,
    ));
    args.push("--strict-mcp-config".into());
    let config = std::fs::read_to_string(session.join(hooks::MCP_CONFIG_NAME)).unwrap();
    assert!(
        !config.contains(&token),
        "token must not reach the MCP config file"
    );
    let s = mcp_memory::SERVER_NAME;
    args.push(format!(
        "Do exactly these four tool calls, in order, then stop. \
         1) mcp__{s}__mem_search with query \"smoke\". \
         2) mcp__{s}__outline with path \"big.py\". \
         3) mcp__{s}__unfold with path \"big.py\" and symbol \"Parser.parse\". \
         4) Read on {} with no offset and no limit. \
         Then quote each tool's result verbatim, one line each.",
        big.display()
    ));

    // The CLI env the bot gives a claude run: token + logs dir (`read_gate::hook_env`, `log::child_env`).
    let mut env = read_gate::hook_env(Some(&endpoint));
    env.push((
        common::log::LOGS_DIR_ENV.into(),
        logs.to_string_lossy().into_owned(),
    ));
    let inputs = ProgramInputs {
        claude_command: std::env::var("CLAUDE_COMMAND").ok(),
        ..ProgramInputs::default()
    };
    let spec = SpawnSpec {
        program: &Program::Claude,
        inputs: &inputs,
        args: args.into_iter().map(Into::into).collect(),
        cwd: Some(repo.clone()),
        console: ConsoleMode::NoWindow,
        show_tool_consoles: false,
    };
    let mut child = std_command(&spec)
        .expect("claude CLI not found: put it on PATH or set CLAUDE_COMMAND")
        .envs(env)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdout = child.stdout.take().unwrap();
    let reader = std::thread::spawn(move || {
        let mut text = String::new();
        let _ = stdout.read_to_string(&mut text);
        text
    });
    let start = Instant::now();
    while child.try_wait().unwrap().is_none() {
        if start.elapsed() > TIMEOUT {
            let _ = child.kill();
            panic!("claude did not finish in {TIMEOUT:?}");
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    let stream = reader.join().unwrap();
    let results = tool_results(&stream);
    let hits = hits.lock().unwrap();
    let log = std::fs::read_to_string(logs.join(common::log::LOG_FILE)).unwrap_or_default();
    let report = format!("hits: {hits:#?}\nresults: {results:#?}\nlog:\n{log}");
    println!("{report}");

    let rejected: Vec<&Hit> = hits.iter().filter(|h| !h.authorized).collect();
    assert!(
        rejected.is_empty(),
        "bearer mismatch (401), token not expanded or not inherited:\n{report}"
    );
    assert!(
        hits.iter()
            .any(|h| h.line.contains("/api/memory/mem-search")),
        "MCP never called the API:\n{report}"
    );
    assert!(
        hits.iter()
            .any(|h| h.line.contains("/observations/by-file")),
        "read-gate never called the API:\n{report}"
    );
    let search = result_of(&results, &format!("mcp__{s}__mem_search")).unwrap_or_default();
    assert!(search.contains(MARKER), "mem_search result:\n{report}");
    let outline = result_of(&results, &format!("mcp__{s}__outline")).unwrap_or_default();
    assert!(outline.contains("helper_0"), "outline result:\n{report}");
    let unfold = result_of(&results, &format!("mcp__{s}__unfold")).unwrap_or_default();
    assert!(unfold.contains("text.split()"), "unfold result:\n{report}");
    let read = result_of(&results, "Read").unwrap_or_default();
    assert!(
        read.contains("mem_search"),
        "Read was not denied by the gate:\n{report}"
    );
    assert!(
        log.contains("read-gate: denied"),
        "hook did not log to SAENGHARNESS_LOGS_DIR:\n{report}"
    );
    assert!(
        log.contains("mcp: request"),
        "MCP server did not log to SAENGHARNESS_LOGS_DIR:\n{report}"
    );
}

/// Real git repo + real SQLite: `MemoryInject` puts the repo map and the fresh-session sentinel
/// into a new thread's suffix and reports the dashboard phases in order (no CLI, no account).
#[test]
#[ignore = "live: real git + SQLite + code graph; run with --ignored"]
fn memory_inject_builds_the_new_thread_suffix_on_a_real_git_repo() {
    use std::cell::RefCell;

    use bot::memory_inject::{MemoryInject, PHASE_CARRYOVER, PHASE_MEMORY, PHASE_REPO_MAP, Turn};

    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::write(repo.join("big.py"), big_py()).unwrap();
    for git in [&["init", "-q"][..], &["add", "big.py"]] {
        let ok = std::process::Command::new("git")
            .args(git)
            .current_dir(&repo)
            .status()
            .expect("git not on PATH")
            .success();
        assert!(ok, "git {git:?} failed");
    }
    let settings =
        Arc::new(common::config::load(&tmp.path().join("config.toml"), |_| None).unwrap());
    let inject = MemoryInject::open(&tmp.path().join("memory.db"), settings).unwrap();
    let repo_str = repo.to_string_lossy().into_owned();
    let phases = RefCell::new(Vec::new());
    let suffix = inject.turn_suffix(
        &Turn {
            channel_id: 1,
            prompt: "Parser parse",
            new_thread: true,
            repo: Some(&repo_str),
            muted_at: None,
            unfinished: &[],
            jobs: &[],
            session_block: "",
        },
        &|p| phases.borrow_mut().push(p.to_owned()),
    );
    assert_eq!(
        *phases.borrow(),
        [PHASE_CARRYOVER, PHASE_REPO_MAP, PHASE_MEMORY]
    );
    assert!(suffix.contains("Parser"), "repo map missing: {suffix:?}");
    assert!(
        repo.join(".git")
            .join("saengharness-codegraph.db")
            .is_file(),
        "no codegraph db written"
    );
    let prefix = inject.session_prefix("go", Some(&repo_str), "BLOCK");
    assert!(
        prefix.contains("BLOCK") && prefix.ends_with("go"),
        "{prefix:?}"
    );
}
