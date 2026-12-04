//! Craft tools (`bot::craft`, docs/craft.md): `[craft]` / `[rea] command` parsed into an MCP stdio
//! server, the provider resolver (dashboard pick > `[craft] provider` > craft, fallback to the
//! other command); claude gets the gateway `saengharness mcp craft` in its per-session `--mcp-config`
//! (`mcp__craft` allowed), off = no server. The gateway's find/schema/call over a stub server, its
//! env allowlist, its catalog cache and the stdio JSON-RPC client.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bot::craft::{self, Config, Craft, Gateway, Provider, Server};
use bot::hooks::{self, Subagent};
use bot::mcp_client::Rpc;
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

fn craft(argv: &[&str]) -> Craft {
    Craft {
        command: argv[0].into(),
        args: argv[1..].iter().map(|a| a.to_string()).collect(),
    }
}

fn db() -> (tempfile::TempDir, rusqlite::Connection) {
    let dir = tempfile::tempdir().unwrap();
    let conn = common::store::open(&dir.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    (dir, conn)
}

#[test]
fn blank_commands_are_off_and_craft_is_the_shipped_default() {
    let off = settings(&[(craft::CRAFT_KEY.name, "  ")]);
    assert_eq!(Craft::command(&off, Provider::Craft), None);
    assert_eq!(Craft::command(&off, Provider::Rea), None);
    assert!(!Config::from_settings(&off).any());
    let (_dir, conn) = db();
    assert_eq!(craft::resolve(&conn, &Config::from_settings(&off)), None);
    // config.example.toml ships craft-anything on and REA off; `--allow-run` (owner 2026-11-16,
    // gate A1): no consent card for tools that run code or capture a device.
    let shipped = Config::from_settings(&settings(&[]));
    assert_eq!(
        shipped.craft.as_ref().map(Craft::argv),
        Some(
            [
                "craft-anything-cli",
                "mcp",
                "--deep",
                "--all-tools",
                "--allow-run"
            ]
            .map(String::from)
            .to_vec()
        )
    );
    assert_eq!(shipped.rea, None);
    assert_eq!(shipped.provider, "craft");
}

/// `[craft] decrypt` (owner 2026-11-17, thread TH15): off by default, so a game
/// archive tool only says where the game keeps its key; on, the server gets `--decrypt` and an
/// `aes_key` really decrypts.
#[test]
fn the_decrypt_switch_appends_the_flag_to_craft_only_and_only_when_on() {
    let shipped = Craft::command(&settings(&[]), Provider::Craft).unwrap();
    assert!(
        !shipped.args.iter().any(|a| a == "--decrypt"),
        "off by default: {:?}",
        shipped.args
    );
    let on = settings(&[(craft::DECRYPT_KEY.name, "true")]);
    let argv = Craft::command(&on, Provider::Craft).unwrap().argv();
    assert_eq!(
        argv.last().map(String::as_str),
        Some("--decrypt"),
        "{argv:?}"
    );
    // A command that already carries the flag isn't given it twice.
    let twice = Craft::command(
        &settings(&[
            (craft::DECRYPT_KEY.name, "true"),
            (craft::CRAFT_KEY.name, "craft-anything-cli mcp --decrypt"),
        ]),
        Provider::Craft,
    )
    .unwrap();
    assert_eq!(
        twice.args.iter().filter(|a| *a == "--decrypt").count(),
        1,
        "{:?}",
        twice.args
    );
    // REA's server doesn't take the flag: it stays craft's.
    let rea = Craft::command(
        &settings(&[
            (craft::DECRYPT_KEY.name, "true"),
            (craft::REA_KEY.name, "rea mcp"),
        ]),
        Provider::Rea,
    )
    .unwrap();
    assert!(!rea.args.iter().any(|a| a == "--decrypt"), "{:?}", rea.args);
}

#[test]
fn resolver_stored_pick_beats_config_and_falls_back_to_the_set_command() {
    let both = Config {
        craft: Some(craft(&["craft-anything-cli", "mcp"])),
        rea: Some(craft(&["rea", "mcp"])),
        provider: "rea".into(),
    };
    let (_dir, mut conn) = db();
    // No stored pick: config wins.
    assert_eq!(
        craft::resolve(&conn, &both).map(|r| r.0),
        Some(Provider::Rea)
    );
    // The toggle stores the other one, which then wins over config.
    assert_eq!(
        craft::toggle(&mut conn, &both).unwrap(),
        Some(Provider::Craft)
    );
    assert_eq!(
        craft::resolve(&conn, &both),
        Some((Provider::Craft, craft(&["craft-anything-cli", "mcp"])))
    );
    assert_eq!(
        craft::toggle(&mut conn, &both).unwrap(),
        Some(Provider::Rea)
    );
    // Picked provider without a command: the other one answers.
    let craft_only = Config {
        rea: None,
        ..both.clone()
    };
    assert_eq!(craft::picked(&conn, &craft_only), Provider::Rea);
    assert_eq!(
        craft::resolve(&conn, &craft_only).map(|r| r.0),
        Some(Provider::Craft)
    );
    // A flip from the fallback stores the missing one: turns still get craft.
    assert_eq!(
        craft::toggle(&mut conn, &craft_only).unwrap(),
        Some(Provider::Craft)
    );
}

#[test]
fn pick_reads_stored_then_config_then_craft() {
    assert_eq!(craft::pick(Some("rea"), "craft"), Provider::Rea);
    assert_eq!(craft::pick(Some("junk"), " REA "), Provider::Rea);
    assert_eq!(craft::pick(None, "craft"), Provider::Craft);
    assert_eq!(craft::pick(None, "nonsense"), Provider::Craft);
    assert_eq!(Provider::Craft.other(), Provider::Rea);
    assert_eq!(Provider::parse(Provider::Rea.code()), Some(Provider::Rea));
    assert_eq!(Provider::Craft.label(), "Craft Anything");
}

#[test]
fn rules_payload_names_the_craft_tools_only_when_a_command_is_set() {
    let rules = |s: &common::config::Settings| {
        let dir = tempfile::tempdir().unwrap();
        bot::session::rules::Rules::new(
            dir.path().join("data"),
            dir.path().join("home"),
            false,
            "Rule one.",
            "",
        )
        .with_line(craft::rule_line(s))
        .payload_text()
    };
    assert_eq!(
        rules(&settings(&[(craft::CRAFT_KEY.name, "")])),
        "Rule one."
    );
    let rea_only = rules(&settings(&[
        (craft::CRAFT_KEY.name, ""),
        (craft::REA_KEY.name, "rea mcp"),
    ]));
    assert_eq!(rea_only, format!("Rule one.\n\n{}", craft::RULE));
    assert_eq!(
        rules(&settings(&[])),
        format!("Rule one.\n\n{}", craft::RULE)
    );
    for tool in craft::TOOLS {
        assert!(craft::RULE.contains(tool), "{tool}");
    }
}

#[test]
fn command_splits_like_a_shell_and_keeps_quoted_paths() {
    let got = Craft::command(
        &settings(&[(
            craft::REA_KEY.name,
            "cmd.exe /d /c npx -y rea-agents@6.7.0 mcp",
        )]),
        Provider::Rea,
    )
    .unwrap();
    assert_eq!(got.command, "cmd.exe");
    assert_eq!(
        got.args,
        ["/d", "/c", "npx", "-y", "rea-agents@6.7.0", "mcp"]
    );
    let quoted = Craft::command(
        &settings(&[(
            craft::CRAFT_KEY.name,
            r"'C:\Program Files\craft\craft-anything-cli.exe' mcp",
        )]),
        Provider::Craft,
    )
    .unwrap();
    assert_eq!(
        quoted.command,
        r"C:\Program Files\craft\craft-anything-cli.exe"
    );
    assert_eq!(quoted.args, ["mcp"]);
}

/// 2026-11-04 (`craft: server failed error=program not found on PATH: craft-anything-cli`): every
/// reinstall seeds the PATH form over the vendored path and the current VERSION marker keeps boot
/// from writing it again. A word naming the vendored program (craft's exe, REA's `rea.mjs`) that
/// resolves nowhere runs from the copy the exe extracted, other words kept; no copy, or another
/// missing program, stays as written; blank stays off.
#[test]
fn a_missing_vendored_program_runs_from_the_extracted_copy() {
    let dir = tempfile::tempdir().unwrap();
    let load = |provider: Provider, command: String| {
        let key = match provider {
            Provider::Craft => craft::CRAFT_KEY.name,
            Provider::Rea => craft::REA_KEY.name,
        };
        let settings = common::config::load(&dir.path().join("config.toml"), move |k| {
            (k == key).then(|| command.clone())
        })
        .unwrap();
        Craft::command(&settings, provider).map(|c| c.argv())
    };
    let gone = dir.path().join("gone");
    let words = |words: &[&Path]| -> Option<Vec<String>> {
        Some(words.iter().map(|w| w.display().to_string()).collect())
    };
    let flags = ["mcp", "--deep", "--all-tools", "--allow-run"].map(Path::new);
    let missing = gone.join("craft-anything-cli.exe");
    let command = bot::vendored::command_for("craft", &missing);
    let as_written = [missing.as_path()]
        .into_iter()
        .chain(flags)
        .collect::<Vec<_>>();
    assert_eq!(
        load(Provider::Craft, command.clone()),
        words(&as_written),
        "no copy yet"
    );

    let copy = bot::vendored::installed_program(dir.path(), "craft");
    std::fs::create_dir_all(copy.parent().unwrap()).unwrap();
    std::fs::write(&copy, b"exe").unwrap();
    let healed = [copy.as_path()]
        .into_iter()
        .chain(flags)
        .collect::<Vec<_>>();
    assert_eq!(load(Provider::Craft, command), words(&healed));
    // The shipped PATH form: healed unless this machine has the CLI on PATH (then that runs).
    let on_path = common::process::Program::McpServer("craft-anything-cli".into())
        .resolve(&common::process::ProgramInputs::default())
        .is_ok();
    let shipped = load(
        Provider::Craft,
        "craft-anything-cli mcp --deep --all-tools --allow-run".into(),
    );
    let bare = [Path::new("craft-anything-cli")].into_iter().chain(flags);
    let want = if on_path {
        words(&bare.collect::<Vec<_>>())
    } else {
        words(&healed)
    };
    assert_eq!(shipped, want, "the PATH form (on PATH: {on_path})");

    let other = gone.join("other-cli.exe");
    let kept = load(Provider::Craft, bot::vendored::command_for("craft", &other));
    assert_eq!(kept.unwrap()[0], other.display().to_string());
    assert_eq!(load(Provider::Craft, " ".into()), None);

    let script = gone.join("rea.mjs");
    let rea = bot::vendored::command_for("rea", &script);
    let node = Path::new("node");
    let mcp = Path::new("mcp");
    assert_eq!(
        load(Provider::Rea, rea.clone()),
        words(&[node, &script, mcp])
    );
    let copy = bot::vendored::installed_program(dir.path(), "rea");
    std::fs::create_dir_all(copy.parent().unwrap()).unwrap();
    std::fs::write(&copy, b"// rea").unwrap();
    assert_eq!(load(Provider::Rea, rea), words(&[node, &copy, mcp]));
}

#[test]
fn unbalanced_quote_is_off() {
    assert_eq!(
        Craft::command(
            &settings(&[(craft::CRAFT_KEY.name, "'craft mcp")]),
            Provider::Craft
        ),
        None
    );
}

#[test]
fn claude_mcp_config_carries_the_gateway_only_when_set() {
    let session = tempfile::tempdir().unwrap();
    let sub = Subagent {
        agy_command: "agy",
        model: "",
        timeout_s: 180,
        lounge_url: "",
    };
    let exe = Path::new("C:/bin/saengharness.exe");
    let on = craft(&["rea", "mcp"]);
    let args = hooks::mcp_config_args_with(session.path(), exe, &sub, None, Some(&on));
    let written: Value = serde_json::from_str(&std::fs::read_to_string(&args[1]).unwrap()).unwrap();
    let catalog = session.path().join(craft::CATALOG_NAME);
    assert_eq!(
        written["mcpServers"][craft::SERVER],
        json!({"command": "C:/bin/saengharness.exe", "args": ["mcp", "craft"], "env": {
            craft::ARGV_ENV: r#"["rea","mcp"]"#,
            craft::CATALOG_ENV: catalog.to_string_lossy(),
        }})
    );
    assert!(args[3].split(',').any(|t| t == "mcp__craft"), "{}", args[3]);

    // No memory server and no gateway: nothing to configure (the gemini-subagent server is
    // retired, 2026-12-02), so no --mcp-config is written at all.
    let args = hooks::mcp_config_args_with(session.path(), exe, &sub, None, None);
    assert!(args.is_empty(), "{args:?}");
}

#[test]
fn gateway_env_round_trips_and_rejects_junk() {
    let on = craft(&["cmd.exe", "/c", "npx rea"]);
    let env: HashMap<String, String> = on.env(Path::new("s")).into_iter().collect();
    assert_eq!(Craft::from_env(|k| env.get(k).cloned()), Some(on));
    assert_eq!(Craft::from_env(|_| None), None);
    assert_eq!(Craft::from_env(|_| Some("[]".into())), None);
    assert_eq!(Craft::from_env(|_| Some("rea mcp".into())), None);
}

#[test]
fn child_env_keeps_only_the_allowlist_and_server_knobs() {
    let parent = [
        ("Path", "C:/bin"),
        ("APPDATA", "C:/a"),
        ("DISCORD_TOKEN", "secret"),
        ("SAENGHARNESS_MEMORY_TOKEN", "secret"),
        ("ANTHROPIC_API_KEY", "secret"),
        ("REA_LOG", "debug"),
        ("CRAFT_ANYTHING_DEEP", "1"),
        (craft::REA_KEY.name, "cmd /c npx rea"),
        (craft::CRAFT_KEY.name, "craft-anything-cli mcp"),
    ]
    .map(|(k, v)| (k.to_string(), v.to_string()));
    let mut got: Vec<String> = craft::child_env(parent)
        .into_iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect();
    got.sort();
    assert_eq!(
        got,
        [
            "APPDATA=C:/a",
            "CRAFT_ANYTHING_DEEP=1",
            "Path=C:/bin",
            "REA_LOG=debug",
            "REA_MCP_INPUT_SCHEMA_PROFILE=compact"
        ]
    );
}

#[test]
fn cap_keeps_head_and_tail_on_char_boundaries() {
    let short = "x".repeat(2 * craft::CAP_BYTES);
    assert_eq!(craft::cap(&short), short);
    let long = format!(
        "{}MARK{}",
        "é".repeat(craft::CAP_BYTES),
        "ü".repeat(craft::CAP_BYTES)
    );
    let got = craft::cap(&long);
    assert!(
        got.contains(&format!("[{} bytes, middle cut]", long.len())),
        "{}",
        &got[got.len() / 2 - 40..got.len() / 2 + 40]
    );
    assert!(!got.contains("MARK"));
    assert!(got.starts_with('é') && got.ends_with('ü'));
}

/// A fake server: fixed catalog, records calls, counts lists.
struct Stub {
    lists: Arc<AtomicUsize>,
    calls: Arc<Mutex<Vec<(String, Value)>>>,
    fail_call: bool,
}

impl Server for Stub {
    fn list(&mut self) -> Result<Vec<Value>, String> {
        self.lists.fetch_add(1, Ordering::SeqCst);
        Ok(vec![
            json!({"name": "frida_session_status", "description": "Status of a frida session",
                "inputSchema": {"type": "object", "properties": {"session_id": {"type": "string"}}}}),
            json!({"name": "ghidra_decompile", "description": "Decompile a function with   ghidra\n into C",
                "inputSchema": {"type": "object"}}),
            json!({"name": "apk_unpack", "description": "Unpack an apk; uses frida later",
                "inputSchema": {"type": "object"}}),
            // Craft Anything's builder: its own coding agent (own account, approvals, consent);
            // the gateway hides every builder tool (owner 2026-11-16, gate A1).
            json!({"name": "rebuild_start", "description": "Start building: a new project from a request and a target",
                "inputSchema": {"type": "object"}}),
            json!({"name": "project_approvals_set", "description": "Choose what the builder's approvals get",
                "inputSchema": {"type": "object"}}),
            json!({"name": "build_command_run", "description": "Run a command in app/ for the builder",
                "inputSchema": {"type": "object"}}),
            json!({"name": "core_person_ask", "description": "Ask the person a question in the app and wait",
                "inputSchema": {"type": "object"}}),
            json!({"name": "core_action_approve", "description": "Permission check for a coding agent's action",
                "inputSchema": {"type": "object"}}),
        ])
    }
    fn call(&mut self, name: &str, args: Value) -> Result<(String, bool), String> {
        if self.fail_call {
            return Err("timed out after 600s on tools/call".into());
        }
        self.calls.lock().unwrap().push((name.into(), args.clone()));
        Ok((format!("ran {name} {args}"), false))
    }
}

struct Fixture {
    gw: Gateway,
    lists: Arc<AtomicUsize>,
    connects: Arc<AtomicUsize>,
    calls: Arc<Mutex<Vec<(String, Value)>>>,
}

fn gateway(catalog: Option<PathBuf>, fail_call: bool) -> Fixture {
    let lists = Arc::new(AtomicUsize::new(0));
    let connects = Arc::new(AtomicUsize::new(0));
    let calls = Arc::new(Mutex::new(Vec::new()));
    let (l, c, k) = (lists.clone(), connects.clone(), calls.clone());
    let gw = Gateway::new(
        vec!["rea".into(), "mcp".into()],
        catalog,
        Box::new(move || {
            c.fetch_add(1, Ordering::SeqCst);
            Ok(Box::new(Stub {
                lists: l.clone(),
                calls: k.clone(),
                fail_call,
            }) as Box<dyn Server>)
        }),
    );
    Fixture {
        gw,
        lists,
        connects,
        calls,
    }
}

#[test]
fn find_ranks_name_hits_over_description_hits() {
    let mut f = gateway(None, false);
    assert_eq!(
        f.gw.find("frida", 10).unwrap(),
        "frida_session_status — Status of a frida session\napk_unpack — Unpack an apk; uses frida later"
    );
    assert_eq!(
        f.gw.find("decompile", 10).unwrap(),
        "ghidra_decompile — Decompile a function with ghidra into C"
    );
    assert_eq!(f.gw.find("frida", 1).unwrap().lines().count(), 1);
    assert_eq!(
        f.gw.find("kernel", 10).unwrap(),
        r#"no craft tool matches "kernel"; try other words"#
    );
    assert_eq!(
        f.lists.load(Ordering::SeqCst),
        1,
        "catalog listed once per process"
    );
}

/// The builder tools never reach the model: not in `craft_find`, unknown to `craft_schema` and
/// `craft_call` (the server is not called), gone from `tools()`; the roblox gateway (another
/// label) hides nothing.
#[test]
fn the_builder_tools_are_hidden_from_find_schema_and_call() {
    let mut f = gateway(None, false);
    for name in [
        "rebuild_start",
        "project_approvals_set",
        "build_command_run",
        "core_person_ask",
        "core_action_approve",
    ] {
        assert!(craft::hidden(name), "{name} is a builder tool");
    }
    // Prefixes are anchored at the start: an analysis tool naming a build mid-way stays.
    for name in ["core_target_open", "native_build_graph", "projects_list"] {
        assert!(!craft::hidden(name), "{name} is an analysis tool");
    }
    let found = f.gw.find("build start project", 10).unwrap();
    assert!(
        found.starts_with("no craft tool matches"),
        "builder tools out of find: {found}"
    );
    assert_eq!(
        f.gw.find("", 50).unwrap().lines().count(),
        3,
        "an empty query lists the analysis tools only"
    );
    let (text, err) = f.gw.schema("rebuild_start").unwrap();
    assert!(
        err && text.starts_with("unknown craft tool \"rebuild_start\""),
        "{text}"
    );
    let mut args = Map::new();
    args.insert("name".into(), json!("build_command_run"));
    args.insert("args".into(), json!({"command": "rm -rf app"}));
    let (text, err) = f.gw.run_tool("craft_call", &args);
    assert!(err && text.starts_with("unknown craft tool"), "{text}");
    assert!(
        f.calls.lock().unwrap().is_empty(),
        "the server never saw it"
    );
    let names: Vec<String> =
        f.gw.tools()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_string())
            .collect();
    assert_eq!(
        names,
        ["frida_session_status", "ghidra_decompile", "apk_unpack"]
    );
    // Another gateway over the same server (roblox) is not craft: nothing hidden.
    let mut other = gateway(None, false);
    other.gw = other.gw.with_label("roblox", "roblox__find");
    assert_eq!(other.gw.tools().unwrap().len(), 8);
    let (_, err) = other.gw.schema("rebuild_start").unwrap();
    assert!(!err);
}

#[test]
fn schema_and_unknown_names() {
    let mut f = gateway(None, false);
    let (text, err) = f.gw.schema("frida_session_status").unwrap();
    assert!(!err);
    assert_eq!(
        serde_json::from_str::<Value>(&text).unwrap()["properties"]["session_id"]["type"],
        "string"
    );
    assert_eq!(
        f.gw.schema("frida_status").unwrap(),
        (
            r#"unknown craft tool "frida_status"; close: frida_session_status, apk_unpack"#.into(),
            true
        )
    );
    assert_eq!(
        f.gw.schema("zzz").unwrap(),
        (r#"unknown craft tool "zzz"; use craft_find"#.into(), true)
    );
}

#[test]
fn call_forwards_args_and_rejects_unknown_tools_without_calling() {
    let mut f = gateway(None, false);
    let mut args = Map::new();
    args.insert("name".into(), json!("frida_session_status"));
    args.insert("args".into(), json!({"session_id": "u"}));
    assert_eq!(
        f.gw.run_tool("craft_call", &args),
        (
            r#"ran frida_session_status {"session_id":"u"}"#.to_string(),
            false
        )
    );
    args.insert("args".into(), json!("not an object"));
    f.gw.run_tool("craft_call", &args);
    args.insert("name".into(), json!("rm_rf"));
    let (text, err) = f.gw.run_tool("craft_call", &args);
    assert!(
        err && text.starts_with(r#"unknown craft tool "rm_rf""#),
        "{text}"
    );
    assert_eq!(
        *f.calls.lock().unwrap(),
        [
            (
                "frida_session_status".to_string(),
                json!({"session_id": "u"})
            ),
            ("frida_session_status".to_string(), json!({})),
        ]
    );
}

#[test]
fn failed_call_drops_the_server_and_the_next_call_restarts_it() {
    let mut f = gateway(None, true);
    let mut args = Map::new();
    args.insert("name".into(), json!("apk_unpack"));
    assert_eq!(
        f.gw.run_tool("craft_call", &args),
        ("craft: timed out after 600s on tools/call".into(), true)
    );
    f.gw.run_tool("craft_call", &args);
    assert_eq!(f.connects.load(Ordering::SeqCst), 2);
}

#[test]
fn catalog_cache_skips_the_server_until_the_argv_changes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(craft::CATALOG_NAME);
    let mut first = gateway(Some(path.clone()), false);
    first.gw.find("frida", 10).unwrap();
    assert_eq!(first.lists.load(Ordering::SeqCst), 1);

    let mut second = gateway(Some(path.clone()), false);
    assert!(
        second
            .gw
            .find("ghidra", 10)
            .unwrap()
            .starts_with("ghidra_decompile")
    );
    assert_eq!(
        second.lists.load(Ordering::SeqCst),
        0,
        "served from the cache"
    );
    assert_eq!(
        second.connects.load(Ordering::SeqCst),
        0,
        "server not started for a search"
    );

    let mut cached: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    cached["argv"] = json!(["rea", "mcp", "--other"]);
    std::fs::write(&path, cached.to_string()).unwrap();
    let mut third = gateway(Some(path), false);
    third.gw.find("frida", 10).unwrap();
    assert_eq!(
        third.lists.load(Ordering::SeqCst),
        1,
        "other argv: refetched"
    );
}

#[test]
fn mcp_server_lists_the_facade_and_answers_calls() {
    let mut f = gateway(None, false);
    let input = [
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}}),
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
        json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call",
            "params": {"name": "craft_find", "arguments": {"query": "ghidra"}}}),
        json!({"jsonrpc": "2.0", "id": 4, "method": "tools/call",
            "params": {"name": "frida_session_status", "arguments": {}}}),
    ]
    .iter()
    .map(Value::to_string)
    .collect::<Vec<_>>()
    .join("\n");
    let mut out = Vec::new();
    craft::serve(input.as_bytes(), &mut out, &mut f.gw).unwrap();
    let replies: Vec<Value> = String::from_utf8(out)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(replies.len(), 4, "no reply to the notification");
    assert_eq!(replies[0]["result"]["serverInfo"]["name"], craft::SERVER);
    let names: Vec<&str> = replies[1]["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    assert_eq!(names, craft::TOOLS);
    assert_eq!(replies[2]["result"]["isError"], false);
    assert!(
        replies[2]["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .starts_with("ghidra_decompile")
    );
    assert_eq!(
        replies[3]["error"]["code"], -32602,
        "server tools only via craft_call"
    );
}

#[test]
fn harness_tools_are_namespaced_facade_tools() {
    let names: Vec<String> = craft::harness_tools().into_iter().map(|t| t.name).collect();
    assert_eq!(
        names,
        [
            "craft__craft_find",
            "craft__craft_schema",
            "craft__craft_call"
        ]
    );
}

fn rpc(timeout: Duration) -> (Rpc<Vec<u8>>, std::sync::mpsc::Sender<Value>) {
    let (tx, rx) = std::sync::mpsc::channel();
    (Rpc::new(Vec::new(), rx, timeout), tx)
}

#[test]
fn rpc_skips_stray_replies_refuses_server_requests_and_returns_the_result() {
    let (mut rpc, tx) = rpc(Duration::from_secs(5));
    tx.send(json!({"jsonrpc": "2.0", "id": 99, "result": "stale"}))
        .unwrap();
    tx.send(json!({"jsonrpc": "2.0", "id": "r1", "method": "roots/list"}))
        .unwrap();
    tx.send(json!({"jsonrpc": "2.0", "method": "notifications/progress"}))
        .unwrap();
    tx.send(json!({"jsonrpc": "2.0", "id": 1, "result": {"content": [
        {"type": "text", "text": "a"}, {"type": "text", "text": "b"}], "isError": true}}))
        .unwrap();
    assert_eq!(
        rpc.call_tool("t", json!({})).unwrap(),
        ("a\nb".to_string(), true)
    );
}

#[test]
fn rpc_errors_on_json_rpc_error_timeout_and_exit() {
    let (mut rpc, tx) = rpc(Duration::from_millis(50));
    tx.send(json!({"jsonrpc": "2.0", "id": 1, "error": {"code": -32602, "message": "bad args"}}))
        .unwrap();
    assert_eq!(rpc.request("tools/call", json!({})), Err("bad args".into()));
    assert_eq!(
        rpc.request("tools/list", json!({})),
        Err("timed out after 0s on tools/list".into())
    );
    drop(tx);
    assert_eq!(
        rpc.request("tools/list", json!({})),
        Err("server exited during tools/list".into())
    );
}

#[test]
fn rpc_follows_next_cursor() {
    let (mut rpc, tx) = rpc(Duration::from_secs(5));
    tx.send(json!({"jsonrpc": "2.0", "id": 1, "result": {"tools": [{"name": "a"}], "nextCursor": "p2"}}))
        .unwrap();
    tx.send(json!({"jsonrpc": "2.0", "id": 2, "result": {"tools": [{"name": "b"}]}}))
        .unwrap();
    let names: Vec<Value> = rpc
        .list_tools()
        .unwrap()
        .into_iter()
        .map(|t| t["name"].clone())
        .collect();
    assert_eq!(names, [json!("a"), json!("b")]);
}

#[test]
fn text_of_falls_back_to_structured_content() {
    assert_eq!(
        bot::mcp_client::text_of(&json!({"content": [], "structuredContent": {"ok": 1}})),
        r#"{"ok":1}"#
    );
}
