//! `bot::mcp_client`: the JSON-RPC request/reply half over a hand-fed inbox and a recording
//! (or failing) writer, and `McpClient::start` against a scripted stand-in server (a `.cmd`
//! in a temp dir speaking newline-delimited JSON-RPC on stdio; no real MCP server runs).

use std::io::Write;
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bot::mcp_client::{PROTOCOL_VERSION, Rpc, text_of};
use serde_json::{Value, json};

/// A writer whose bytes the test reads back.
#[derive(Clone, Default)]
struct Shared(Arc<Mutex<Vec<u8>>>);

impl Write for Shared {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Shared {
    fn lines(&self) -> Vec<Value> {
        String::from_utf8(self.0.lock().unwrap().clone())
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }
}

/// Fails at `write` or, when `write_ok`, at `flush`.
struct Broken {
    write_ok: bool,
}

impl Write for Broken {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if self.write_ok {
            Ok(buf.len())
        } else {
            Err(std::io::Error::other("pipe gone"))
        }
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Err(std::io::Error::other("flush gone"))
    }
}

fn rpc_over<W: Write>(out: W, timeout: Duration) -> (Rpc<W>, Sender<Value>) {
    let (tx, rx) = channel();
    (Rpc::new(out, rx, timeout), tx)
}

#[test]
fn notify_writes_one_method_only_frame() {
    let out = Shared::default();
    let (mut rpc, _tx) = rpc_over(out.clone(), Duration::from_secs(1));
    rpc.notify("notifications/ping").unwrap();
    assert_eq!(
        out.lines(),
        [json!({"jsonrpc": "2.0", "method": "notifications/ping"})]
    );
}

#[test]
fn a_write_or_flush_failure_is_reported_as_a_closed_stdin() {
    let (mut rpc, _tx) = rpc_over(Broken { write_ok: false }, Duration::from_secs(1));
    assert_eq!(
        rpc.notify("x"),
        Err("server stdin closed: pipe gone".into())
    );
    assert_eq!(
        rpc.request("tools/list", json!({})),
        Err("server stdin closed: pipe gone".into())
    );
    let (mut rpc, _tx) = rpc_over(Broken { write_ok: true }, Duration::from_secs(1));
    assert_eq!(
        rpc.notify("x"),
        Err("server stdin closed: flush gone".into())
    );
}

#[test]
fn a_refusal_that_cannot_be_written_fails_the_request() {
    // The first write (the request) goes through; the refusal of the server's own request fails.
    struct FailSecond(u8);
    impl Write for FailSecond {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0 += 1;
            if self.0 > 2 {
                Err(std::io::Error::other("late break"))
            } else {
                Ok(buf.len())
            }
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let (mut rpc, tx) = rpc_over(FailSecond(0), Duration::from_secs(1));
    tx.send(json!({"jsonrpc": "2.0", "id": 7, "method": "sampling/createMessage"}))
        .unwrap();
    assert_eq!(
        rpc.request("tools/list", json!({})),
        Err("server stdin closed: late break".into())
    );
}

#[test]
fn server_requests_get_a_not_supported_error_with_their_own_id() {
    let out = Shared::default();
    let (mut rpc, tx) = rpc_over(out.clone(), Duration::from_secs(1));
    tx.send(json!({"jsonrpc": "2.0", "id": "r9", "method": "roots/list"}))
        .unwrap();
    tx.send(json!({"jsonrpc": "2.0", "id": 1, "result": {"ok": true}}))
        .unwrap();
    assert_eq!(rpc.request("ping", json!({})).unwrap(), json!({"ok": true}));
    let sent = out.lines();
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0]["method"], "ping");
    assert_eq!(sent[0]["id"], 1);
    assert_eq!(
        sent[1],
        json!({"jsonrpc": "2.0", "id": "r9",
            "error": {"code": -32601, "message": "not supported"}})
    );
}

#[test]
fn ids_count_up_per_request() {
    let out = Shared::default();
    let (mut rpc, tx) = rpc_over(out.clone(), Duration::from_secs(1));
    for id in 1..=2 {
        tx.send(json!({"jsonrpc": "2.0", "id": id, "result": id}))
            .unwrap();
    }
    assert_eq!(rpc.request("a", json!(null)).unwrap(), json!(1));
    assert_eq!(rpc.request("b", json!(null)).unwrap(), json!(2));
    let ids: Vec<Value> = out.lines().iter().map(|m| m["id"].clone()).collect();
    assert_eq!(ids, [json!(1), json!(2)]);
}

#[test]
fn an_error_without_a_message_is_returned_as_json_and_a_missing_result_is_null() {
    let (mut rpc, tx) = rpc_over(Vec::new(), Duration::from_secs(1));
    tx.send(json!({"jsonrpc": "2.0", "id": 1, "error": {"code": -1}}))
        .unwrap();
    assert_eq!(rpc.request("x", json!({})), Err(r#"{"code":-1}"#.into()));
    tx.send(json!({"jsonrpc": "2.0", "id": 2})).unwrap();
    assert_eq!(rpc.request("x", json!({})), Ok(Value::Null));
}

#[test]
fn initialize_sends_the_handshake_then_the_initialized_notification() {
    let out = Shared::default();
    let (mut rpc, tx) = rpc_over(out.clone(), Duration::from_secs(1));
    tx.send(json!({"jsonrpc": "2.0", "id": 1, "result": {"capabilities": {}}}))
        .unwrap();
    rpc.initialize().unwrap();
    let sent = out.lines();
    assert_eq!(sent[0]["method"], "initialize");
    assert_eq!(sent[0]["params"]["protocolVersion"], PROTOCOL_VERSION);
    assert_eq!(sent[0]["params"]["clientInfo"]["name"], "saengharness");
    assert_eq!(
        sent[0]["params"]["clientInfo"]["version"],
        env!("CARGO_PKG_VERSION")
    );
    assert_eq!(
        sent[1],
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"})
    );
}

#[test]
fn initialize_stops_when_the_server_rejects_it() {
    let out = Shared::default();
    let (mut rpc, tx) = rpc_over(out.clone(), Duration::from_secs(1));
    tx.send(json!({"jsonrpc": "2.0", "id": 1, "error": {"message": "unsupported version"}}))
        .unwrap();
    assert_eq!(rpc.initialize(), Err("unsupported version".into()));
    assert_eq!(
        out.lines().len(),
        1,
        "no initialized notification after a rejection"
    );
}

#[test]
fn list_tools_sends_the_cursor_and_ignores_an_empty_one() {
    let out = Shared::default();
    let (mut rpc, tx) = rpc_over(out.clone(), Duration::from_secs(1));
    tx.send(json!({"jsonrpc": "2.0", "id": 1, "result": {"tools": [{"name": "a"}], "nextCursor": "c2"}}))
        .unwrap();
    tx.send(json!({"jsonrpc": "2.0", "id": 2, "result": {"nextCursor": ""}}))
        .unwrap();
    let tools = rpc.list_tools().unwrap();
    assert_eq!(tools, [json!({"name": "a"})]);
    let sent = out.lines();
    assert_eq!(sent[0]["params"], json!({}));
    assert_eq!(sent[1]["params"], json!({"cursor": "c2"}));
    assert_eq!(sent.len(), 2);
}

#[test]
fn list_tools_propagates_a_failure_on_a_later_page() {
    let (mut rpc, tx) = rpc_over(Vec::new(), Duration::from_secs(1));
    tx.send(json!({"jsonrpc": "2.0", "id": 1, "result": {"tools": [{"name": "a"}], "nextCursor": "c2"}}))
        .unwrap();
    tx.send(json!({"jsonrpc": "2.0", "id": 2, "error": {"message": "page gone"}}))
        .unwrap();
    assert_eq!(rpc.list_tools(), Err("page gone".into()));
}

#[test]
fn call_tool_sends_name_and_arguments_and_reads_is_error() {
    let out = Shared::default();
    let (mut rpc, tx) = rpc_over(out.clone(), Duration::from_secs(1));
    tx.send(json!({"jsonrpc": "2.0", "id": 1, "result": {"content": [{"type": "text", "text": "fine"}]}}))
        .unwrap();
    assert_eq!(
        rpc.call_tool("echo", json!({"q": 1})).unwrap(),
        ("fine".to_string(), false)
    );
    assert_eq!(out.lines()[0]["method"], "tools/call");
    assert_eq!(
        out.lines()[0]["params"],
        json!({"name": "echo", "arguments": {"q": 1}})
    );
}

#[test]
fn text_of_keeps_non_text_items_as_json_and_is_empty_without_content() {
    let mixed = json!({"content": [
        {"type": "text", "text": "a"},
        {"type": "image", "data": "zz"},
        {"type": "text"}]});
    assert_eq!(
        text_of(&mixed),
        "a\n{\"type\":\"image\",\"data\":\"zz\"}\n{\"type\":\"text\"}"
    );
    assert_eq!(text_of(&json!({})), "");
    assert_eq!(text_of(&json!({"content": "not an array"})), "");
}

// ── McpClient::start against a scripted stand-in server ──────────────

#[cfg(windows)]
mod client {
    use std::path::Path;
    use std::time::{Duration, Instant};

    use bot::mcp_client::McpClient;
    use serde_json::json;

    /// A stand-in server: `body` first (its `echo` lines are the replies), then it records the
    /// first `reads` lines the client wrote into `stdin.txt` beside it, then holds until its stdin closes.
    fn server(dir: &Path, body: &str, reads: u8) -> Vec<String> {
        let script = dir.join("server.cmd");
        std::fs::write(
            &script,
            format!(
                "@echo off\r\nsetlocal enabledelayedexpansion\r\n{body}\r\n\
                 for /l %%N in (1,1,{reads}) do (\r\nset /p A=\r\n>>\"%~dp0stdin.txt\" echo !A!\r\n)\r\n\
                 more >\"%~dp0hold.txt\"\r\n"
            ),
        )
        .unwrap();
        vec![script.display().to_string()]
    }

    fn recorded(dir: &Path, want: usize) -> Vec<serde_json::Value> {
        let file = dir.join("stdin.txt");
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let text = std::fs::read_to_string(&file).unwrap_or_default();
            let lines: Vec<_> = text
                .lines()
                .filter(|l| !l.trim().is_empty())
                .map(|l| serde_json::from_str(l).unwrap())
                .collect();
            if lines.len() >= want || Instant::now() > deadline {
                return lines;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    const INIT_OK: &str = r#"echo {"jsonrpc":"2.0","id":1,"result":{"capabilities":{}}}"#;

    #[test]
    fn start_rejects_an_empty_command() {
        let err = McpClient::start(&[], Vec::new(), None, Duration::from_secs(1))
            .err()
            .expect("empty argv");
        assert_eq!(err, "empty command");
    }

    #[test]
    fn start_reports_a_program_that_does_not_exist() {
        let argv = vec!["saengharness-no-such-mcp-server-xyz".to_string()];
        let err = McpClient::start(&argv, Vec::new(), None, Duration::from_secs(1))
            .err()
            .expect("no such program");
        assert!(err.contains("saengharness-no-such-mcp-server-xyz"), "{err}");
    }

    #[test]
    fn start_skips_stray_output_refuses_server_requests_and_sends_initialized() {
        let dir = tempfile::tempdir().unwrap();
        let body = format!(
            "echo npm notice a stray line\r\necho 42\r\necho [1]\r\necho {{broken json\r\n\
             echo {{\"jsonrpc\":\"2.0\",\"id\":\"r1\",\"method\":\"roots/list\"}}\r\n\
             echo {{\"jsonrpc\":\"2.0\",\"method\":\"notifications/progress\"}}\r\n{INIT_OK}"
        );
        let argv = server(dir.path(), &body, 3);
        let client = McpClient::start(&argv, Vec::new(), None, Duration::from_secs(10)).unwrap();
        let seen = recorded(dir.path(), 3);
        drop(client);
        assert_eq!(seen.len(), 3, "{seen:?}");
        assert_eq!(seen[0]["method"], "initialize");
        assert_eq!(
            seen[1],
            json!({"jsonrpc": "2.0", "id": "r1",
                "error": {"code": -32601, "message": "not supported"}})
        );
        assert_eq!(seen[2]["method"], "notifications/initialized");
    }

    #[test]
    fn a_started_client_pages_tools_and_calls_one() {
        let dir = tempfile::tempdir().unwrap();
        let body = format!(
            "{INIT_OK}\r\n\
             echo {{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{{\"tools\":[{{\"name\":\"one\"}}],\"nextCursor\":\"p2\"}}}}\r\n\
             echo {{\"jsonrpc\":\"2.0\",\"id\":3,\"result\":{{\"tools\":[{{\"name\":\"two\"}}]}}}}\r\n\
             echo {{\"jsonrpc\":\"2.0\",\"id\":4,\"result\":{{\"content\":[{{\"type\":\"text\",\"text\":\"boom\"}}],\"isError\":true}}}}"
        );
        let argv = server(dir.path(), &body, 3);
        let mut client =
            McpClient::start(&argv, Vec::new(), None, Duration::from_secs(10)).unwrap();
        let names: Vec<_> = client
            .rpc
            .list_tools()
            .unwrap()
            .into_iter()
            .map(|t| t["name"].clone())
            .collect();
        assert_eq!(names, [json!("one"), json!("two")]);
        assert_eq!(
            client.rpc.call_tool("one", json!({})).unwrap(),
            ("boom".to_string(), true)
        );
    }

    #[test]
    fn start_gives_the_child_exactly_the_env_and_cwd_it_was_passed() {
        let dir = tempfile::tempdir().unwrap();
        let work = dir.path().join("work");
        std::fs::create_dir(&work).unwrap();
        let body = format!(
            "echo [%MCP_T%][%USERPROFILE%]>\"%~dp0env.txt\"\r\ncd>\"%~dp0cwd.txt\"\r\n{INIT_OK}"
        );
        let argv = server(dir.path(), &body, 2);
        let env = vec![("MCP_T".to_string(), "given".to_string())];
        let client =
            McpClient::start(&argv, env, Some(work.clone()), Duration::from_secs(10)).unwrap();
        drop(client);
        let env_seen = std::fs::read_to_string(dir.path().join("env.txt")).unwrap();
        assert_eq!(env_seen.trim(), "[given][]", "env is cleared first");
        let cwd_seen = std::fs::read_to_string(dir.path().join("cwd.txt")).unwrap();
        assert!(cwd_seen.trim().ends_with("work"), "{cwd_seen}");
    }

    #[test]
    fn start_times_out_when_the_server_never_answers_initialize() {
        let dir = tempfile::tempdir().unwrap();
        // Reads (and records) the initialize request, never answers it.
        let argv = server(dir.path(), "rem silent", 5);
        let started = Instant::now();
        let err = McpClient::start(&argv, Vec::new(), None, Duration::from_millis(300))
            .err()
            .expect("no reply");
        assert_eq!(err, "timed out after 0s on initialize");
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn start_returns_the_servers_initialize_error() {
        let dir = tempfile::tempdir().unwrap();
        let body = r#"echo {"jsonrpc":"2.0","id":1,"error":{"code":-32000,"message":"no thanks"}}"#;
        let argv = server(dir.path(), body, 0);
        let err = McpClient::start(&argv, Vec::new(), None, Duration::from_secs(10))
            .err()
            .expect("rejected");
        assert_eq!(err, "no thanks");
    }

    #[test]
    fn a_server_that_exits_after_initialize_makes_the_next_request_fail() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("short.cmd");
        std::fs::write(&script, format!("@echo off\r\n{INIT_OK}\r\nexit /b 0\r\n")).unwrap();
        let argv = vec![script.display().to_string()];
        let mut client =
            McpClient::start(&argv, Vec::new(), None, Duration::from_secs(10)).unwrap();
        // Depending on who loses the race: the reader saw EOF, or the write hit the dead pipe.
        let mut last = String::new();
        for _ in 0..50 {
            last = client.rpc.list_tools().unwrap_err();
            if last.starts_with("server exited during") || last.starts_with("server stdin closed") {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(
            last.starts_with("server exited during tools/list")
                || last.starts_with("server stdin closed"),
            "{last}"
        );
        drop(client); // the child already exited: nothing to kill
    }
}
