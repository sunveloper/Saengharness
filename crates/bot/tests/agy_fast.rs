//! `agy::fast`: the agy-fast `mcpServers` entry, its rules text, and that `AcpClient` sends it.

use bot::agy::acp::AcpClient;
use bot::agy::fast::{
    RULES_MD, SERVER_JS, VERSION, materialize, node_on_path, resolve, rules, server,
};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::path::Path;

fn checkout(rules_text: Option<&str>) -> tempfile::TempDir {
    let t = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(t.path().join("dist")).unwrap();
    std::fs::write(t.path().join("dist/mcp-server.mjs"), "").unwrap();
    if let Some(r) = rules_text {
        std::fs::create_dir_all(t.path().join("rules")).unwrap();
        std::fs::write(t.path().join("rules/AGENTS.md"), r).unwrap();
    }
    t
}

#[test]
fn server_json_shape_without_and_with_tools() {
    let t = checkout(None);
    let cache = Path::new("/tmp/cache");
    let s = server(t.path(), "node", &[], cache).unwrap();
    assert_eq!(s["name"], "fast");
    assert_eq!(s["command"], "node");
    assert_eq!(s["args"].as_array().unwrap().len(), 1);
    assert!(s["args"][0].as_str().unwrap().ends_with("mcp-server.mjs"));
    assert_eq!(
        s["env"][0],
        json!({"name": "AGY_FAST_AUTO_UPDATE", "value": "off"})
    );
    assert_eq!(s["env"][1]["name"], "AGY_FAST_CACHE_DIR");
    assert_eq!(s["env"][1]["value"], cache.to_string_lossy().as_ref());
    let tools = vec!["batch_search".to_string(), "read_slices".to_string()];
    let s = server(t.path(), "node", &tools, cache).unwrap();
    assert_eq!(s["args"][1], "--tools");
    assert_eq!(s["args"][2], "batch_search,read_slices");
}

#[test]
fn server_missing_dist_is_an_error() {
    let t = tempfile::tempdir().unwrap();
    let e = server(t.path(), "node", &[], Path::new("c")).unwrap_err();
    assert!(e.to_string().contains("mcp-server.mjs"), "{e}");
}

#[test]
fn rules_prepend_mapping_line_and_none_when_missing() {
    let t = checkout(Some("# rules body"));
    let r = rules(t.path()).unwrap();
    assert!(r.starts_with("[agy-fast MCP server is mounted as \"fast\""));
    assert!(r.contains("mcp_fast_<tool>"));
    assert!(r.ends_with("\n# rules body"));
    assert!(rules(checkout(None).path()).is_none());
}

#[test]
fn materialize_writes_embedded_files_once() {
    let t = tempfile::tempdir().unwrap();
    let dir = materialize(t.path()).unwrap();
    assert_eq!(dir, t.path().join("agy-fast").join(VERSION));
    let js = dir.join("dist/mcp-server.mjs");
    assert_eq!(std::fs::read_to_string(&js).unwrap(), SERVER_JS);
    assert_eq!(
        std::fs::read_to_string(dir.join("rules/AGENTS.md")).unwrap(),
        RULES_MD
    );
    let before = std::fs::metadata(&js).unwrap().modified().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(50));
    materialize(t.path()).unwrap();
    assert_eq!(std::fs::metadata(&js).unwrap().modified().unwrap(), before);
    std::fs::write(&js, "stale").unwrap();
    materialize(t.path()).unwrap();
    assert_eq!(std::fs::read_to_string(&js).unwrap(), SERVER_JS);
    assert!(rules(&dir).is_some());
}

#[test]
fn resolve_disabled_override_default() {
    let t = tempfile::tempdir().unwrap();
    assert!(resolve(false, "x", t.path()).is_none());
    let o = resolve(true, " /my/dir ", t.path()).unwrap().unwrap();
    assert_eq!(o, Path::new("/my/dir"));
    let d = resolve(true, "", t.path()).unwrap().unwrap();
    assert_eq!(d, t.path().join("agy-fast").join(VERSION));
}

#[test]
fn node_on_path_false_for_bogus_and_embedded_text_is_upstream() {
    assert!(!node_on_path("no-such-node-zz9"));
    assert!(!node_on_path(""));
    assert!(SERVER_JS.starts_with("#!/usr/bin/env node"));
    assert!(!RULES_MD.is_empty());
}

/// Drive `open_session` against a scripted agent; returns its second request (after initialize).
fn second_request(init_result: Value, servers: Vec<Value>, saved: Option<&str>) -> Value {
    let (client_in, mut agent_out) = std::io::pipe().unwrap();
    let (agent_in, client_out) = std::io::pipe().unwrap();
    let agent = std::thread::spawn(move || {
        let mut from = BufReader::new(agent_in);
        let mut line = String::new();
        from.read_line(&mut line).unwrap();
        let init: Value = serde_json::from_str(&line).unwrap();
        writeln!(
            agent_out,
            "{}",
            json!({"jsonrpc": "2.0", "id": init["id"], "result": init_result})
        )
        .unwrap();
        line.clear();
        from.read_line(&mut line).unwrap();
        let new: Value = serde_json::from_str(&line).unwrap();
        writeln!(
            agent_out,
            "{}",
            json!({"jsonrpc": "2.0", "id": new["id"], "result": {"sessionId": "s"}})
        )
        .unwrap();
        new
    });
    let mut c = AcpClient::new(BufReader::new(client_in), client_out);
    c.mcp_servers = servers;
    c.initialize().unwrap();
    c.open_session("C:/work", saved).unwrap();
    agent.join().unwrap()
}

fn new_params(servers: Vec<Value>) -> Value {
    let new = second_request(json!({"protocolVersion": 1}), servers, None);
    assert_eq!(new["method"], "session/new");
    new["params"].clone()
}

#[test]
fn reopen_carries_mcp_servers_on_resume_and_load() {
    let s = json!({"name": "fast", "command": "node", "args": ["x.mjs"], "env": []});
    let want = json!({"sessionId": "saved", "cwd": "C:/work", "mcpServers": [s]});
    let resume = json!({"protocolVersion": 1, "agentCapabilities": {
        "loadSession": true, "sessionCapabilities": {"resume": {}}}});
    let r = second_request(resume, vec![s.clone()], Some("saved"));
    assert_eq!(r["method"], "session/resume");
    assert_eq!(r["params"], want);
    let load = json!({"protocolVersion": 1, "agentCapabilities": {"loadSession": true}});
    let r = second_request(load, vec![s], Some("saved"));
    assert_eq!(r["method"], "session/load");
    assert_eq!(r["params"], want);
}

#[test]
fn session_new_carries_mcp_servers_and_empty_by_default() {
    assert_eq!(
        new_params(vec![]),
        json!({"cwd": "C:/work", "mcpServers": []})
    );
    let s = json!({"name": "fast", "command": "node", "args": ["x.mjs"], "env": []});
    assert_eq!(new_params(vec![s.clone()])["mcpServers"], json!([s]));
}
