//! Live smoke S11.64 (docs/smoke-checks.md): `bot::mcp_client::McpClient` spawning a real stdio
//! MCP server process (the repo's own `saengharness mcp memory`), the way the REA gateway does:
//! `initialize` handshake, `tools/list`, a real `tools/call` the server answers with an error
//! result (it never got the bot env), the drop of the client, and a missing program reported.
//! Unit-level cases: `crates/bot/tests/mcp_client.rs`.
//! Run: `cargo test --test all smoke_mcp_client:: -- --ignored --nocapture`.

use std::time::{Duration, Instant};

use bot::mcp_client::McpClient;
use serde_json::{Value, json};

#[test]
#[ignore = "live: spawns a real saengharness mcp memory server process"]
fn the_client_talks_to_a_real_stdio_server_and_reaps_it() {
    let started = Instant::now();
    let argv = vec![
        env!("CARGO_BIN_EXE_saengharness").to_string(),
        "mcp".into(),
        "memory".into(),
    ];
    // The server's `outline` needs SAENGHARNESS_REPO_ROOT, which the client's cleared env lacks.
    let mut client = McpClient::start(&argv, Vec::new(), None, Duration::from_secs(30)).unwrap();
    let tools = client.rpc.list_tools().unwrap();
    let names: Vec<Value> = tools.iter().map(|t| t["name"].clone()).collect();
    assert_eq!(
        names,
        [json!("mem_search"), json!("outline"), json!("unfold")]
    );
    let (text, is_error) = client
        .rpc
        .call_tool("outline", json!({"path": "Cargo.toml"}))
        .unwrap();
    assert!(is_error, "{text}");
    assert!(text.contains("SAENGHARNESS_REPO_ROOT unset"), "{text}");
    drop(client);

    let err = McpClient::start(
        &["saengharness-no-such-mcp-server-xyz".to_string()],
        Vec::new(),
        None,
        Duration::from_secs(1),
    )
    .err()
    .expect("missing program");
    assert!(err.contains("saengharness-no-such-mcp-server-xyz"), "{err}");
    println!(
        "mcp_client: 3 tools, outline refused without env, missing program reported, {:?}",
        started.elapsed()
    );
}
