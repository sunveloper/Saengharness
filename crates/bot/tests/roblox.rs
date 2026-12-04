//! `bot::roblox` (docs/roblox.md): `[roblox] command` parsing, the turn env and its read-back,
//! the env allowlist, the direct + gateway tool specs over a stub server, and result rendering
//! (text cap, image items as pictures, errors as error replies).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bot::craft::{Gateway, Server};
use bot::roblox::{self, Reply, Target};
use serde_json::{Map, Value, json};

fn settings(pairs: &[(&str, &str)]) -> common::config::Settings {
    let map: HashMap<String, String> = pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    let dir = tempfile::tempdir().unwrap();
    common::config::load(&dir.path().join("config.toml"), move |k| {
        map.get(k).cloned()
    })
    .unwrap()
}

#[test]
fn the_example_command_runs_mcp_bat_through_cmd() {
    let argv = roblox::argv(&settings(&[])).expect("default command");
    assert_eq!(
        argv,
        [
            "cmd.exe",
            "/d",
            "/c",
            r"cd /d %LOCALAPPDATA%\Roblox && .\mcp.bat"
        ]
    );
}

#[test]
fn a_blank_or_unbalanced_command_is_off() {
    assert_eq!(roblox::argv(&settings(&[("ROBLOX_COMMAND", "  ")])), None);
    assert_eq!(
        roblox::argv(&settings(&[("ROBLOX_COMMAND", "cmd.exe '/c")])),
        None
    );
    let dir = tempfile::tempdir().unwrap();
    assert!(roblox::turn_env(&settings(&[("ROBLOX_COMMAND", "")]), dir.path()).is_empty());
}

#[test]
fn the_turn_env_reads_back_as_the_gateway_and_direct_names() {
    let dir = tempfile::tempdir().unwrap();
    let env: HashMap<String, String> = roblox::turn_env(
        &settings(&[
            ("ROBLOX_COMMAND", "studio-mcp --stdio"),
            ("ROBLOX_DIRECT", " execute_luau , script_read,"),
        ]),
        dir.path(),
    )
    .into_iter()
    .collect();
    assert_eq!(env[roblox::ARGV_ENV], r#"["studio-mcp","--stdio"]"#);
    assert_eq!(env[roblox::DIRECT_ENV], "execute_luau,script_read");
    assert!(env[roblox::CATALOG_ENV].ends_with(roblox::CATALOG_NAME));
    let (_gw, direct) = roblox::from_env(&|k| env.get(k).cloned()).expect("on");
    assert_eq!(direct, ["execute_luau", "script_read"]);
    assert!(roblox::from_env(&|_| None).is_none());
    assert!(roblox::from_env(&|k| (k == roblox::ARGV_ENV).then(|| "not json".into())).is_none());
    assert!(roblox::from_env(&|k| (k == roblox::ARGV_ENV).then(|| "[]".into())).is_none());
}

#[test]
fn the_server_gets_the_allowlist_only() {
    let env = roblox::child_env([
        ("LocalAppData".to_string(), r"C:\x".to_string()),
        ("PATH".to_string(), "p".to_string()),
        ("DISCORD_TOKEN".to_string(), "secret".to_string()),
        ("DEEPSEEK_API_KEY".to_string(), "secret".to_string()),
    ]);
    let keys: Vec<&str> = env.iter().map(|(k, _)| k.as_str()).collect();
    assert_eq!(keys, ["LocalAppData", "PATH"]);
}

/// A fake Studio server: three tools; `call_raw` answers per name, records the args.
/// `list_roblox_studios` answers `{"studios":[]}` for the first `warming` calls, like the real
/// proxy does for ~2.5-4 s after it starts.
struct Stub {
    calls: Arc<Mutex<Vec<(String, Value)>>>,
    list_fails: bool,
    warming: Arc<Mutex<usize>>,
}

impl Server for Stub {
    fn list(&mut self) -> Result<Vec<Value>, String> {
        if self.list_fails {
            return Err("server exited during tools/list".into());
        }
        Ok(vec![
            json!({"name": "execute_luau", "description": "Run Luau code",
                "inputSchema": {"type": "object", "properties": {"code": {"type": "string"}}}}),
            json!({"name": "screen_capture", "description": "Capture the screen",
                "inputSchema": {"type": "object"}}),
            json!({"name": "generate_mesh", "description": "Generate a mesh from a prompt"}),
            json!({"name": "list_roblox_studios", "description": "Lists the connected studios"}),
        ])
    }
    fn call(&mut self, _name: &str, _args: Value) -> Result<(String, bool), String> {
        unreachable!("roblox uses call_raw")
    }
    fn call_raw(&mut self, name: &str, args: Value) -> Result<Value, String> {
        self.calls.lock().unwrap().push((name.into(), args));
        match name {
            "screen_capture" => Ok(json!({"content": [
                {"type": "image", "mimeType": "image/jpeg", "data": "QUJD"}]})),
            "generate_mesh" => Err("timed out after 600s on tools/call".into()),
            "list_roblox_studios" => {
                let mut warming = self.warming.lock().unwrap();
                let text = if *warming > 0 {
                    *warming -= 1;
                    r#"{"studios":[]}"#
                } else {
                    r#"{"studios":[{"id":"s1","name":"Place1"}]}"#
                };
                Ok(json!({"content": [{"type": "text", "text": text}]}))
            }
            _ => Ok(json!({"content": [{"type": "text", "text": "ran"}], "isError": false})),
        }
    }
}

type Calls = Arc<Mutex<Vec<(String, Value)>>>;

fn gateway(list_fails: bool) -> (Gateway, Calls) {
    warming_gateway(list_fails, 0)
}

fn warming_gateway(list_fails: bool, warming: usize) -> (Gateway, Calls) {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let c = calls.clone();
    let warming = Arc::new(Mutex::new(warming));
    let gw = Gateway::new(
        vec!["studio".into()],
        None,
        Box::new(move || {
            Ok(Box::new(Stub {
                calls: c.clone(),
                list_fails,
                warming: warming.clone(),
            }) as Box<dyn Server>)
        }),
    )
    .with_label(roblox::SERVER, roblox::FIND);
    (gw, calls)
}

fn args(v: Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap()
}

#[test]
fn specs_are_the_direct_tools_then_the_gateway_three() {
    let (mut gw, _) = gateway(false);
    let direct = ["screen_capture", "execute_luau", "not_on_server"].map(String::from);
    let specs = roblox::specs(&mut gw, &direct);
    let names: Vec<&str> = specs.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "roblox__screen_capture",
            "roblox__execute_luau",
            "roblox__find",
            "roblox__schema",
            "roblox__call"
        ]
    );
    assert_eq!(specs[1].target, Target::Direct("execute_luau".into()));
    assert_eq!(specs[1].description, "Run Luau code");
    assert_eq!(specs[1].parameters["properties"]["code"]["type"], "string");
}

#[test]
fn a_server_down_at_start_still_offers_the_gateway_three() {
    let (mut gw, _) = gateway(true);
    let specs = roblox::specs(&mut gw, &["execute_luau".to_string()]);
    let names: Vec<&str> = specs.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["roblox__find", "roblox__schema", "roblox__call"]);
    let reply = roblox::run(&mut gw, &Target::Find, args(json!({"query": "luau"})));
    assert!(
        reply.is_error && reply.text.starts_with("roblox: server exited"),
        "{reply:?}"
    );
}

#[test]
fn a_direct_call_forwards_the_args_and_an_image_comes_back_as_a_picture() {
    let (mut gw, calls) = gateway(false);
    let ran = roblox::run(
        &mut gw,
        &Target::Direct("execute_luau".into()),
        args(json!({"code": "print(1)"})),
    );
    assert_eq!(
        ran,
        Reply {
            text: "ran".into(),
            ..Reply::default()
        }
    );
    let shot = roblox::run(
        &mut gw,
        &Target::Direct("screen_capture".into()),
        Map::new(),
    );
    assert_eq!(
        shot.images,
        [("image/jpeg".to_string(), "QUJD".to_string())]
    );
    assert_eq!(
        calls.lock().unwrap()[0],
        ("execute_luau".to_string(), json!({"code": "print(1)"}))
    );
}

#[test]
fn the_gateway_finds_describes_calls_and_names_close_tools() {
    let (mut gw, calls) = gateway(false);
    let found = roblox::run(&mut gw, &Target::Find, args(json!({"query": "mesh"})));
    assert!(found.text.starts_with("generate_mesh — "), "{found:?}");
    let schema = roblox::run(
        &mut gw,
        &Target::Schema,
        args(json!({"name": "execute_luau"})),
    );
    assert!(schema.text.contains("\"code\""), "{schema:?}");
    let unknown = roblox::run(&mut gw, &Target::Call, args(json!({"name": "zzz"})));
    assert_eq!(
        (unknown.text.as_str(), unknown.is_error),
        (r#"unknown roblox tool "zzz"; use roblox__find"#, true)
    );
    let via = roblox::run(
        &mut gw,
        &Target::Call,
        args(json!({"name": "execute_luau", "args": "not an object"})),
    );
    assert_eq!(via.text, "ran");
    assert_eq!(calls.lock().unwrap()[0].1, json!({}));
    let failed = roblox::run(
        &mut gw,
        &Target::Call,
        args(json!({"name": "generate_mesh"})),
    );
    assert!(
        failed.is_error && failed.text.contains("timed out"),
        "{failed:?}"
    );
}

/// Live 2026-11-07 (S11.145 first run): a fresh proxy listed `{"studios":[]}` for 2.5-4 s with
/// Studio open, so the model would conclude no Studio runs. `list_roblox_studios` (direct or via
/// `roblox__call`) retries an empty list until it fills or the warm-up ends.
#[test]
fn an_empty_studio_list_right_after_start_is_retried_until_studio_answers() {
    let long = Duration::from_secs(5);
    let (mut gw, calls) = warming_gateway(false, 2);
    let direct = roblox::run_with(
        &mut gw,
        &Target::Direct("list_roblox_studios".into()),
        Map::new(),
        long,
        Duration::ZERO,
    );
    assert!(direct.text.contains("Place1"), "{direct:?}");
    assert_eq!(calls.lock().unwrap().len(), 3);
    let (mut gw, _) = warming_gateway(false, 1);
    let via = roblox::run_with(
        &mut gw,
        &Target::Call,
        args(json!({"name": "list_roblox_studios"})),
        long,
        Duration::ZERO,
    );
    assert!(via.text.contains("Place1"), "{via:?}");
    // No Studio at all: the empty list comes back once the window ends.
    let (mut gw, calls) = warming_gateway(false, usize::MAX);
    let none = roblox::run_with(
        &mut gw,
        &Target::Direct("list_roblox_studios".into()),
        Map::new(),
        Duration::from_millis(30),
        Duration::from_millis(5),
    );
    assert_eq!(none.text, r#"{"studios":[]}"#);
    assert!(calls.lock().unwrap().len() >= 2);
    // Other tools are never retried.
    let (mut gw, calls) = warming_gateway(false, 5);
    roblox::run_with(
        &mut gw,
        &Target::Direct("execute_luau".into()),
        Map::new(),
        long,
        Duration::ZERO,
    );
    assert_eq!(calls.lock().unwrap().len(), 1);
}

#[test]
fn render_joins_text_keeps_odd_items_as_json_and_caps_long_output() {
    let r = roblox::render(&json!({"content": [
        {"type": "text", "text": "a"},
        {"type": "resource", "uri": "x"},
        {"type": "image", "data": "no mime"}],
        "isError": true}));
    assert!(r.is_error && r.images.is_empty());
    let lines: Vec<&str> = r.text.lines().collect();
    assert_eq!(lines[0], "a");
    assert!(lines[1].contains("\"resource\"") && lines[2].contains("no mime"));
    let structured = roblox::render(&json!({"structuredContent": {"k": 1}}));
    assert_eq!(structured.text, r#"{"k":1}"#);
    let long = "x".repeat(3 * bot::craft::CAP_BYTES);
    let cut = roblox::render(&json!({"content": [{"type": "text", "text": long}]}));
    assert!(cut.text.contains("middle cut"), "not capped");
}
