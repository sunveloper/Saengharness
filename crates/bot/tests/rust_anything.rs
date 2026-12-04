//! rust-anything (owner 2026-11-18, docs/rust-anything.md): config + turn env, the child env
//! allowlist, the gateway three, and each target against a stub server (what the server is asked,
//! an unknown name, a server failure). Live server: `tests/smoke_rust_anything.rs`.

use std::sync::{Arc, Mutex};

use bot::craft::{Gateway, Server};
use bot::roblox::Target;
use bot::rust_anything;
use serde_json::{Map, Value, json};

fn settings(toml: &str) -> common::config::Settings {
    static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("rust-anything-test-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("config.toml");
    std::fs::write(&file, toml).unwrap();
    common::config::load(&file, |_| None).unwrap()
}

#[test]
fn the_command_splits_like_a_shell_and_blank_or_broken_is_off() {
    let s = settings("[rust_anything]\ncommand = \"'C:\\\\x y\\\\ra-xyz.exe' mcp\"\n");
    assert_eq!(
        rust_anything::argv(&s).unwrap(),
        ["C:\\x y\\ra-xyz.exe", "mcp"]
    );
    assert!(rust_anything::argv(&settings("[rust_anything]\ncommand = \"\"\n")).is_none());
    assert!(rust_anything::argv(&settings("[rust_anything]\ncommand = \"'open\"\n")).is_none());
}

#[test]
fn the_turn_env_round_trips_and_is_empty_without_a_command() {
    let s = settings("[rust_anything]\ncommand = \"ra-xyz mcp\"\n");
    let env: std::collections::HashMap<String, String> =
        rust_anything::turn_env(&s, std::path::Path::new("C:\\s"))
            .into_iter()
            .collect();
    assert_eq!(env[rust_anything::ARGV_ENV], r#"["ra-xyz","mcp"]"#);
    assert!(env[rust_anything::CATALOG_ENV].ends_with(rust_anything::CATALOG_NAME));
    assert!(rust_anything::from_env(&|k| env.get(k).cloned()).is_some());
    assert!(rust_anything::from_env(&|_| None).is_none());
    let bad = |v: &'static str| move |k: &str| (k == rust_anything::ARGV_ENV).then(|| v.into());
    assert!(rust_anything::from_env(&bad("nope")).is_none());
    assert!(rust_anything::from_env(&bad("[]")).is_none());
    assert!(
        rust_anything::turn_env(
            &settings("[rust_anything]\ncommand = \"\"\n"),
            std::path::Path::new("C:\\s")
        )
        .is_empty()
    );
}

#[test]
fn the_server_gets_the_allowlist_and_toolchain_homes_but_no_secrets() {
    let pairs = [
        ("PATH", "p"),
        ("CARGO_HOME", "c"),
        ("JAVA_HOME", "j"),
        ("RUST_ANYTHING_MODE", "new"),
        ("RUST_ANYTHING_COMMAND", "x"),
        ("DISCORD_TOKEN", "secret"),
        ("DEEPSEEK_API_KEY", "secret"),
    ];
    let env = rust_anything::child_env(pairs.map(|(k, v)| (k.to_string(), v.to_string())));
    let keys: Vec<&str> = env.iter().map(|(k, _)| k.as_str()).collect();
    assert_eq!(
        keys,
        ["PATH", "CARGO_HOME", "JAVA_HOME", "RUST_ANYTHING_MODE"]
    );
}

#[test]
fn the_model_sees_the_gateway_three() {
    let specs = rust_anything::specs();
    let names: Vec<&str> = specs.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["rust__find", "rust__schema", "rust__call"]);
    assert_eq!(specs[0].parameters["required"], json!(["query"]));
    assert!(specs[0].description.contains("gate"));
}

struct Stub {
    calls: Arc<Mutex<Vec<(String, Value)>>>,
    list_fails: bool,
}

impl Server for Stub {
    fn list(&mut self) -> Result<Vec<Value>, String> {
        if self.list_fails {
            return Err("server exited during tools/list".into());
        }
        Ok(vec![
            json!({"name": "gate", "description": "Done means this passes",
                "inputSchema": {"type": "object", "properties": {"crate": {"type": "string"}}, "required": ["crate"]}}),
            json!({"name": "analyze", "description": "Rank the units of a repo for porting",
                "inputSchema": {"type": "object"}}),
        ])
    }
    fn call(&mut self, _name: &str, _args: Value) -> Result<(String, bool), String> {
        unreachable!("rust-anything uses call_raw")
    }
    fn call_raw(&mut self, name: &str, args: Value) -> Result<Value, String> {
        self.calls.lock().unwrap().push((name.into(), args));
        Ok(json!({"content": [{"type": "text", "text": "gate: 12/12 passed"}], "isError": false}))
    }
}

#[allow(clippy::type_complexity)] // test-only shared call log
fn gateway(list_fails: bool) -> (Gateway, Arc<Mutex<Vec<(String, Value)>>>) {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let c = calls.clone();
    let gw = Gateway::new(
        vec!["ra-stub".into()],
        None,
        Box::new(move || {
            Ok(Box::new(Stub {
                calls: c.clone(),
                list_fails,
            }) as Box<dyn Server>)
        }),
    )
    .with_label(rust_anything::SERVER, rust_anything::FIND);
    (gw, calls)
}

fn args(v: Value) -> Map<String, Value> {
    v.as_object().unwrap().clone()
}

#[test]
fn find_schema_and_call_reach_the_server() {
    let (mut gw, calls) = gateway(false);
    let found = rust_anything::run(&mut gw, &Target::Find, args(json!({"query": "gate"})));
    assert!(!found.is_error);
    assert!(
        found.text.starts_with("gate — Done means"),
        "{}",
        found.text
    );
    let schema = rust_anything::run(&mut gw, &Target::Schema, args(json!({"name": "gate"})));
    assert!(schema.text.contains("\"crate\""), "{}", schema.text);
    let out = rust_anything::run(
        &mut gw,
        &Target::Call,
        args(json!({"name": "gate", "args": {"crate": "C:\\r\\x-rs"}})),
    );
    assert_eq!(out.text, "gate: 12/12 passed");
    assert!(!out.is_error);
    assert_eq!(
        *calls.lock().unwrap(),
        [("gate".to_string(), json!({"crate": "C:\\r\\x-rs"}))]
    );
}

#[test]
fn an_unknown_name_is_an_error_naming_rust_find_and_never_calls_the_server() {
    let (mut gw, calls) = gateway(false);
    let out = rust_anything::run(&mut gw, &Target::Call, args(json!({"name": "zzz"})));
    assert!(out.is_error);
    assert_eq!(out.text, "unknown rust tool \"zzz\"; use rust__find");
    assert!(calls.lock().unwrap().is_empty());
}

#[test]
fn a_dead_server_is_an_error_reply_not_a_panic() {
    let (mut gw, _) = gateway(true);
    let out = rust_anything::run(&mut gw, &Target::Find, args(json!({"query": "gate"})));
    assert!(out.is_error);
    assert!(out.text.starts_with("rust: server exited"), "{}", out.text);
}
