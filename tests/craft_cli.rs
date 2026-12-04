//! `saengharness mcp craft` end to end (docs/craft.md): the gateway spawns a real stdio MCP server
//! (`saengharness mcp memory` stands in for the craft server: 3 known tools, no network) through
//! `bot::mcp_client`, then answers `craft_find` / `craft_schema` / `craft_call` over its own stdio, passing on no bot env.

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use bot::craft;
use bot::mcp_client::McpClient;
use serde_json::{Value, json};

fn fake_craft_argv() -> Vec<String> {
    vec![
        env!("CARGO_BIN_EXE_saengharness").into(),
        "mcp".into(),
        "memory".into(),
    ]
}

#[test]
fn client_lists_a_real_servers_tools_with_the_allowlisted_env() {
    let mut client = McpClient::start(
        &fake_craft_argv(),
        craft::child_env(std::env::vars()),
        None,
        Duration::from_secs(30),
    )
    .unwrap();
    let names: Vec<Value> = client
        .rpc
        .list_tools()
        .unwrap()
        .into_iter()
        .map(|t| t["name"].clone())
        .collect();
    assert_eq!(
        names,
        [json!("mem_search"), json!("outline"), json!("unfold")]
    );
}

#[test]
fn client_reports_a_missing_program() {
    let argv = vec!["saengharness-no-such-server-xyz".to_string()];
    let err = McpClient::start(&argv, Vec::new(), None, Duration::from_secs(5))
        .err()
        .expect("no such program");
    assert!(!err.is_empty());
}

#[test]
fn gateway_serves_the_facade_over_a_real_server() {
    let session = tempfile::tempdir().unwrap();
    let catalog = session.path().join(craft::CATALOG_NAME);
    let mut child = Command::new(env!("CARGO_BIN_EXE_saengharness"))
        .args(["mcp", "craft"])
        .env(craft::ARGV_ENV, json!(fake_craft_argv()).to_string())
        .env(craft::CATALOG_ENV, &catalog)
        // Bot env the gateway must not pass on: the stand-in server needs it for `outline`.
        .env("SAENGHARNESS_REPO_ROOT", env!("CARGO_MANIFEST_DIR"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut ask = |id: u64, method: &str, params: Value| -> Value {
        let request = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        writeln!(stdin, "{request}").unwrap();
        stdin.flush().unwrap();
        serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap()
    };
    let call = |name: &str, arguments: Value| json!({"name": name, "arguments": arguments});
    let text = |reply: &Value| {
        reply["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .to_string()
    };

    assert_eq!(
        ask(1, "initialize", json!({}))["result"]["serverInfo"]["name"],
        craft::SERVER
    );
    let found = ask(
        2,
        "tools/call",
        call("craft_find", json!({"query": "outline"})),
    );
    assert!(
        text(&found).starts_with("outline — Folded outline"),
        "{found}"
    );
    let schema = ask(
        3,
        "tools/call",
        call("craft_schema", json!({"name": "outline"})),
    );
    let schema: Value = serde_json::from_str(&text(&schema)).unwrap();
    assert_eq!(schema["required"], json!(["path"]));
    let source = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("craft_cli.rs");
    let called = ask(
        4,
        "tools/call",
        call(
            "craft_call",
            json!({"name": "outline", "args": {"path": source.to_string_lossy()}}),
        ),
    );
    // Forwarded and answered by the server, which never saw the bot's env.
    assert_eq!(called["result"]["isError"], true, "{called}");
    assert!(
        text(&called).contains("SAENGHARNESS_REPO_ROOT unset"),
        "{called}"
    );
    let cached: Value = serde_json::from_str(&std::fs::read_to_string(&catalog).unwrap()).unwrap();
    assert_eq!(cached["argv"], json!(fake_craft_argv()));
    assert_eq!(cached["tools"].as_array().unwrap().len(), 3);

    drop(stdin);
    assert!(child.wait().unwrap().success());
}

#[test]
fn gateway_without_its_env_exits_2() {
    let out = Command::new(env!("CARGO_BIN_EXE_saengharness"))
        .args(["mcp", "craft"])
        .env_remove(craft::ARGV_ENV)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains(craft::ARGV_ENV));
}
