//! Live smokes (docs/craft.md): the craft gateway over the real Craft Anything server
//! (`craft-anything-cli mcp --deep --all-tools`, the default provider) and over the real REA server
//! (`[rea] command`), the dashboard 🧰 provider toggle posted to the Discord test channel, the real
//! claude CLI with the gateway in the bot's per-session `--mcp-config` (proves the CLI starts
//! `saengharness mcp craft`, sees the facade and may call it: `mcp__craft` server rule), the rules
//! payload's craft line steering an unprompted task to the craft tools; and full bot turns through
//! `Backends::run` (claude sonnet S9.13, harness DeepSeek S9.14) on an unprompted task, reply posted
//! to the Discord test channel.
//! Craft Anything: `craft-anything-cli` on PATH (docs/craft.md Setup), env `CRAFT_COMMAND`
//! overrides the shipped command. REA: Node 22+, env `REA_COMMAND` overrides the pinned npx
//! command. The claude ones need `claude` on PATH (or env `CLAUDE_COMMAND`), a logged-in account,
//! and cost one haiku turn each (S9.13: two sonnet turns, prime + task); S9.14 needs
//! `DEEPSEEK_API_KEY` (env or `.dev/config.toml`); the Discord ones need `.dev/config.toml` with
//! `DISCORD_BOT_TOKEN` + the test channel (refuses env `DISCORD_CHANNEL_ID`). Run:
//! `cargo test --test all smoke_craft:: -- --ignored --nocapture`.

use crate::models_fake;

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bot::backends::{ANVIL, AccountEnv, Backends, Deps};
use bot::craft::{self, Config, Craft, Gateway, Provider};
use bot::dashboard::{Dashboard, Panel};
use bot::hooks::{self, Subagent};
use bot::job_phase::JobPhases;
use bot::kill_job::JobProcs;
use bot::lifecycle::{CHANNEL_KEY, TOKEN_KEY};
use bot::model_resolve::{CLAUDE, Models};
use bot::out::edit_queue::{EditQueue, Timing};
use bot::out::{MessageRef, Out, Twilight, send_job_result};
use bot::runner::run_cli;
use bot::session::SessionStore;
use bot::session::pending::Pending;
use bot::session::rules::{BACKEND_RULES, Rules};
use bot::watch::Snapshots;
use common::process::{ConsoleMode, Program, ProgramInputs, SpawnSpec, std_command};
use common::redact::SharedRedactor;
use serde_json::{Map, Value, json};
use twilight_model::channel::message::Component;
use twilight_model::id::Id;

const REA_DEFAULT: &str = "cmd.exe /d /c npx -y rea-agents@6.7.0 mcp";
const TIMEOUT: Duration = Duration::from_secs(300);
const STATUS_TOOL: &str = "frida_session_status";
const SESSION_ID: &str = "00000000-0000-4000-8000-000000000000";
const OPEN_TOOL: &str = "core_target_open";

/// Settings with the craft command (env `CRAFT_COMMAND`, else the shipped default) and the REA
/// command (env `REA_COMMAND`, else the pinned npx) set, plus `extra`; config file in `dir`.
fn settings_in(dir: &Path, extra: &[(&str, String)]) -> common::config::Settings {
    let mut map: HashMap<String, String> = extra
        .iter()
        .map(|(k, v)| (k.to_string(), v.clone()))
        .collect();
    map.insert(
        craft::REA_KEY.name.into(),
        std::env::var(craft::REA_KEY.name).unwrap_or_else(|_| REA_DEFAULT.into()),
    );
    if let Ok(command) = std::env::var(craft::CRAFT_KEY.name) {
        map.insert(craft::CRAFT_KEY.name.into(), command);
    }
    common::config::load(&dir.join("config.toml"), move |k| map.get(k).cloned()).unwrap()
}

fn settings_with(extra: &[(&str, String)]) -> common::config::Settings {
    settings_in(tempfile::tempdir().unwrap().path(), extra)
}

fn real(provider: Provider) -> Craft {
    Config::from_settings(&settings_with(&[]))
        .command(provider)
        .cloned()
        .expect("craft/REA command parses")
}

/// The provider a claude haiku smoke runs against: env `CRAFT_SMOKE_PROVIDER` (`craft` | `rea`),
/// else craft.
fn smoke_provider() -> Provider {
    std::env::var("CRAFT_SMOKE_PROVIDER")
        .ok()
        .and_then(|p| Provider::parse(&p))
        .unwrap_or(Provider::Craft)
}

#[test]
#[ignore = "live: real REA server through the gateway"]
fn gateway_finds_and_calls_a_real_rea_tool() {
    let session = tempfile::tempdir().unwrap();
    let catalog = session.path().join(craft::CATALOG_NAME);
    let mut gw = Gateway::spawning(&real(Provider::Rea), Some(catalog.clone()));
    let found = gw.find("frida session status", 5).unwrap();
    println!("find:\n{found}");
    assert!(found.lines().any(|l| l.starts_with(STATUS_TOOL)), "{found}");
    let (schema, err) = gw.schema(STATUS_TOOL).unwrap();
    assert!(!err && schema.contains("session_id"), "{schema}");
    let mut args = Map::new();
    args.insert("name".into(), json!(STATUS_TOOL));
    args.insert("args".into(), json!({"session_id": SESSION_ID}));
    let (text, err) = gw.run_tool("craft_call", &args);
    println!("call (error={err}):\n{text}");
    assert!(
        !text.starts_with("craft: ") && !text.starts_with("unknown craft tool"),
        "{text}"
    );
    assert!(catalog.is_file(), "catalog cached");
}

/// The default provider: Craft Anything lists its whole catalog (`--all-tools`), opens a real
/// Windows program and triages it (Deep mode reads the file).
#[test]
#[ignore = "live: real Craft Anything server through the gateway"]
fn gateway_finds_and_calls_a_real_craft_anything_tool() {
    let started = Instant::now();
    let session = tempfile::tempdir().unwrap();
    let catalog = session.path().join(craft::CATALOG_NAME);
    let mut gw = Gateway::spawning(&real(Provider::Craft), Some(catalog.clone()));
    let found = gw.find("target open", 5).unwrap();
    println!("find:\n{found}");
    assert!(found.lines().any(|l| l.starts_with(OPEN_TOOL)), "{found}");
    let listed: Value = serde_json::from_str(&std::fs::read_to_string(&catalog).unwrap()).unwrap();
    let count = listed["tools"].as_array().map_or(0, Vec::len);
    println!("catalog: {count} tools");
    assert!(count > 200, "--all-tools lists the whole catalog: {count}");
    // Owner 2026-11-16 (gate A1): the real server lists its builder (`rebuild_start` et al.);
    // the facade shows none of it, and the shipped command carries `--allow-run`.
    let served: Vec<&str> = listed["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    assert!(
        served.contains(&"rebuild_start"),
        "the server has a builder"
    );
    let shown = gw.tools().unwrap();
    let hidden = count - shown.len();
    println!(
        "facade: {} tools ({hidden} builder tools hidden)",
        shown.len()
    );
    // 0.6.1: rebuild_* 9 + project_* 23 + build_* 6 = 38 (its two consent tools are not in
    // `--all-tools`' list); a newer release may add some, never fewer.
    assert!(hidden >= 38, "rebuild_*/project_*/build_*: {hidden}");
    assert!(
        shown
            .iter()
            .all(|t| !craft::hidden(t["name"].as_str().unwrap())),
        "no builder tool in the facade"
    );
    let (text, err) = gw.schema("rebuild_start").unwrap();
    assert!(err && text.starts_with("unknown craft tool"), "{text}");
    assert!(
        found
            .lines()
            .all(|l| !l.starts_with("rebuild_") && !l.starts_with("project_")),
        "{found}"
    );
    assert!(
        real(Provider::Craft)
            .args
            .iter()
            .any(|a| a == "--allow-run"),
        "the shipped command runs without consent cards"
    );
    let (schema, err) = gw.schema(OPEN_TOOL).unwrap();
    assert!(!err && schema.contains("path"), "{schema}");
    let target = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    let target = format!(r"{target}\System32\where.exe");
    let mut args = Map::new();
    args.insert("name".into(), json!(OPEN_TOOL));
    args.insert("args".into(), json!({"path": target}));
    let (text, err) = gw.run_tool("craft_call", &args);
    println!("open (error={err}): {}", &text[..text.len().min(300)]);
    assert!(!err && text.contains("\"kind\":\"pe\""), "{text}");
    args.insert("name".into(), json!("core_target_triage"));
    args.insert("args".into(), json!({}));
    let (text, err) = gw.run_tool("craft_call", &args);
    println!("triage (error={err}): {}", &text[..text.len().min(300)]);
    assert!(!err && text.contains("\"clean_room\":false"), "{text}");
    println!("{:.1} s", started.elapsed().as_secs_f64());
}

/// Owner 2026-11-17 (gate B, thread TH15): the game's own AES key opens an
/// encrypted Unreal pak through the real server — its index lists and a file comes out — and
/// without a key the answer says where a game keeps one. The pak is
/// `tests/fixtures/craft_encrypted_pak.pak` (Unreal pak v11, index, directory index and every file
/// encrypted with the made-up key `42` x 32), written by the vendor testkit's
/// `games::unreal_pak_keyed`; the key the smoke passes is that fake one.
#[test]
#[ignore = "live: real Craft Anything server over an encrypted pak fixture"]
fn an_encrypted_pak_opens_with_the_key_given() {
    let started = Instant::now();
    let key = "42".repeat(32);
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("craft_encrypted_pak.pak");
    let dir = tempfile::tempdir().unwrap();
    let pak = dir.path().join("Encrypted.pak");
    std::fs::copy(&fixture, &pak).unwrap();
    let pak = pak.display().to_string();
    let mut gw = Gateway::spawning(&real(Provider::Craft), None);
    let call = |gw: &mut Gateway, tool: &str, args: Value| {
        let mut m = Map::new();
        m.insert("name".into(), json!(tool));
        m.insert("args".into(), args);
        gw.run_tool("craft_call", &m)
    };
    let ok = |text: &str| !text.starts_with("craft: ") && !text.starts_with("unknown craft tool");
    // No key: the index stays closed, and the answer says where the game keeps that key.
    let (text, _) = call(&mut gw, "game_pak_list", json!({"path": pak}));
    println!("without a key:\n{}", &text[..text.len().min(700)]);
    assert!(ok(&text), "{text}");
    assert!(text.contains("encrypted"), "{text}");
    assert!(
        text.contains("Crypto.json"),
        "the answer says where a game keeps a key: {text}"
    );
    // The switch off (the shipped default): a key that arrives is not used, and the answer still
    // says why and where the game keeps it.
    let (text, _) = call(
        &mut gw,
        "game_pak_list",
        json!({"path": pak, "aes_key": key}),
    );
    println!(
        "with a key, decryption off:\n{}",
        &text[..text.len().min(900)]
    );
    assert!(ok(&text), "{text}");
    assert!(text.contains("decryption_disabled"), "{text}");
    assert!(
        text.contains("--decrypt") && text.contains("Crypto.json"),
        "{text}"
    );
    // A server started with `--decrypt` (the bot's `[craft] decrypt = true`): every file is named,
    // and the key itself is never written into the answer.
    let decrypting = Config::from_settings(&settings_with(&[(
        craft::DECRYPT_KEY.name,
        "true".to_string(),
    )]))
    .command(Provider::Craft)
    .cloned()
    .expect("the craft command with --decrypt parses");
    assert!(
        decrypting.args.iter().any(|a| a == "--decrypt"),
        "{:?}",
        decrypting.args
    );
    let mut gw = Gateway::spawning(&decrypting, None);
    let (text, _) = call(
        &mut gw,
        "game_pak_list",
        json!({"path": pak, "aes_key": key}),
    );
    println!("with the key:\n{}", &text[..text.len().min(900)]);
    assert!(ok(&text), "{text}");
    assert!(text.contains("Game/Content/Data/Big.bin"), "{text}");
    assert!(text.contains("decrypted with the key given"), "{text}");
    assert!(!text.contains(&key), "the key was echoed back: {text}");
    // The files come out byte for byte, the zlib-compressed map and the stored one alike.
    for (file, want) in [
        ("Game/Content/Maps/Level.umap", b"level bytes".as_slice()),
        ("Game/Content/Data/Big.bin", b"stored bytes"),
    ] {
        let out = dir.path().join(file.rsplit('/').next().unwrap());
        let (text, _) = call(
            &mut gw,
            "game_pak_extract",
            json!({"path": pak, "file": file, "output": out, "aes_key": key}),
        );
        println!("extract {file}:\n{}", &text[..text.len().min(400)]);
        assert!(ok(&text), "{text}");
        assert_eq!(std::fs::read(&out).unwrap(), want, "{file}");
    }
    println!("{:.1} s", started.elapsed().as_secs_f64());
}

fn dev_settings() -> common::config::Settings {
    let file = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(".dev")
        .join("config.toml");
    common::config::load(&file, |_| None).expect(".dev/config.toml: the owner copies it")
}

/// The test channel and token from `.dev/config.toml`; refuses the hosting bot's channel.
fn test_channel() -> (String, Id<twilight_model::id::marker::ChannelMarker>) {
    let dev = dev_settings();
    let token = dev.str(TOKEN_KEY);
    assert!(!token.is_empty(), "{TOKEN_KEY} missing in .dev/config.toml");
    let channel = dev.str(CHANNEL_KEY);
    assert!(
        channel.trim() != std::env::var(CHANNEL_KEY.name).unwrap_or_default().trim(),
        "{CHANNEL_KEY} in .dev is the hosting bot's channel; set the test channel"
    );
    let channel = Id::new(
        channel
            .trim()
            .parse()
            .expect("test channel id is not a number"),
    );
    (token, channel)
}

/// The 🧰 button label and the "🧰 Craft tools" field value of a posted dashboard.
fn craft_parts(m: &twilight_model::channel::Message) -> (String, String) {
    let label = m
        .components
        .iter()
        .flat_map(|c| match c {
            Component::ActionRow(row) => row.components.clone(),
            _ => Vec::new(),
        })
        .find_map(|c| match c {
            Component::Button(b)
                if b.custom_id
                    .as_deref()
                    .is_some_and(|id| id.ends_with(":craft")) =>
            {
                b.label
            }
            _ => None,
        })
        .unwrap_or_default();
    let field = m
        .embeds
        .first()
        .and_then(|e| e.fields.iter().find(|f| f.name.contains("🧰")))
        .map(|f| f.value.clone())
        .unwrap_or_default();
    (label, field)
}

/// S11.117: the dashboard posted to the test channel shows 🧰 `REA` (the switch target) and the
/// field `Craft Anything` (the default); `craft::toggle` (what the 🧰 click runs) then `update()`
/// reads back 🧰 `Craft Anything` + field `REA`, and a turn's resolver (`SessionStore::craft`) on
/// the same bot.db now starts REA. Unverified: a real client click on 🧰 (handler unit-tested in
/// `crates/bot/tests/dashboard.rs`).
#[test]
#[ignore = "live: Discord test channel; run with --ignored"]
fn the_dashboard_toggle_switches_the_craft_provider() {
    let started = Instant::now();
    let (token, channel) = test_channel();
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("bot.db");
    let settings = settings_with(&[]);
    let config = Config::from_settings(&settings);
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let out = Out::new(
            Arc::new(Twilight::new(token.clone())),
            SharedRedactor::default(),
        );
        let queue = EditQueue::new(out.clone(), Timing::default());
        let open = || common::store::open(&db, &[bot::MIGRATIONS]).unwrap();
        let dashboard = Dashboard::new(
            queue,
            open(),
            channel,
            Panel {
                host: "smoke-s11-117".to_owned(),
                help: String::new(),
                backend: Box::new(|| "claude".to_owned()),
                set_backend: Box::new(|_| false),
                restart: Box::new(|| {}),
                models: None,
            },
        );
        dashboard.set_craft(config.clone());
        let client = twilight_http::Client::new(token);
        let read = |label: &'static str, field: &'static str| {
            let client = &client;
            let dashboard = &dashboard;
            async move {
                dashboard.update().await;
                let id = dashboard.message().expect("dashboard posted");
                let mut last = (String::new(), String::new());
                for _ in 0..20 {
                    let m = client
                        .message(channel, id)
                        .await
                        .expect("fetch dashboard")
                        .model()
                        .await
                        .expect("decode dashboard");
                    last = craft_parts(&m);
                    if last.0 == label && last.1 == field {
                        println!("dashboard read back: 🧰 {label} / field {field}");
                        return id;
                    }
                    tokio::time::sleep(Duration::from_millis(500)).await;
                }
                panic!("dashboard never showed 🧰 {label} + {field}: {last:?}");
            }
        };
        read("REA", "Craft Anything").await;
        assert_eq!(
            craft::toggle(&mut open(), &config).expect("toggle"),
            Some(Provider::Rea)
        );
        let id = read("Craft Anything", "REA").await;
        let sessions = SessionStore::new(tmp.path(), CLAUDE, open());
        assert_eq!(
            sessions.craft(&settings).map(|c| c.argv()),
            Some(real(Provider::Rea).argv()),
            "a turn starts REA after the flip"
        );
        out.delete(MessageRef {
            channel,
            message: id,
        })
        .await
        .expect("delete dashboard");
    });
    println!("{:.1} s", started.elapsed().as_secs_f64());
}

/// One real claude haiku turn with only the craft gateway as MCP server: the raw stream and its
/// stream-json events.
fn claude_turn(server: &Craft, prompt: String, max_turns: &str) -> (String, Vec<Value>) {
    let session = tempfile::tempdir().unwrap();
    let sub = Subagent {
        agy_command: "agy",
        model: "",
        timeout_s: 30,
        lounge_url: "",
    };
    let exe = Path::new(env!("CARGO_BIN_EXE_saengharness"));
    let mut args: Vec<String> = [
        "-p",
        "--output-format",
        "stream-json",
        "--verbose",
        "--model",
        "haiku",
        "--max-turns",
        max_turns,
    ]
    .map(String::from)
    .to_vec();
    args.extend(hooks::mcp_config_args_with(
        session.path(),
        exe,
        &sub,
        None,
        Some(server),
    ));
    args.push("--strict-mcp-config".into());
    args.push(prompt);
    let inputs = ProgramInputs {
        claude_command: std::env::var("CLAUDE_COMMAND").ok(),
        ..ProgramInputs::default()
    };
    let spec = SpawnSpec {
        program: &Program::Claude,
        inputs: &inputs,
        args: args.into_iter().map(Into::into).collect(),
        cwd: Some(session.path().to_path_buf()),
        console: ConsoleMode::NoWindow,
        show_tool_consoles: false,
    };
    let mut child = std_command(&spec)
        .expect("claude CLI not found: put it on PATH or set CLAUDE_COMMAND")
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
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
    let events = stream
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect();
    (stream, events)
}

fn blocks(events: &[Value]) -> Vec<&Value> {
    events
        .iter()
        .flat_map(|e| e["message"]["content"].as_array().into_iter().flatten())
        .collect()
}

fn craft_prefix() -> String {
    format!("mcp__{}__craft_", craft::SERVER)
}

#[test]
#[ignore = "live: real claude CLI + craft gateway, one haiku turn"]
fn claude_calls_a_craft_tool_from_the_session_config() {
    let provider = smoke_provider();
    let (tool, args) = match provider {
        Provider::Craft => (OPEN_TOOL, json!({"path": r"C:\Windows\System32\where.exe"})),
        Provider::Rea => (STATUS_TOOL, json!({"session_id": SESSION_ID})),
    };
    let prompt = format!(
        "Call exactly one tool: mcp__{}__craft_call with name \"{tool}\" and args {args} (load it \
         with ToolSearch first if needed). Then quote its result's first line and stop.",
        craft::SERVER
    );
    let (stream, events) = claude_turn(&real(provider), prompt, "8");
    let prefix = craft_prefix();
    let init_tools: Vec<&str> = events
        .iter()
        .filter(|e| e["subtype"] == "init")
        .flat_map(|e| e["tools"].as_array().into_iter().flatten())
        .filter_map(Value::as_str)
        .filter(|t| t.starts_with(&prefix))
        .collect();
    println!("craft tools ({}): {init_tools:?}", provider.label());
    assert!(!init_tools.is_empty(), "craft tools not listed:\n{stream}");
    let blocks = blocks(&events);
    let call = blocks
        .iter()
        .find(|b| {
            b["type"] == "tool_use" && b["name"].as_str().is_some_and(|n| n.starts_with(&prefix))
        })
        .unwrap_or_else(|| panic!("no craft tool call:\n{stream}"));
    let result = blocks
        .iter()
        .find(|b| b["type"] == "tool_result" && b["tool_use_id"] == call["id"])
        .unwrap_or_else(|| panic!("no craft tool result:\n{stream}"));
    println!("call: {call}\nresult: {result}");
    // The server's own answer (even an invalid-input envelope) proves the gateway ran the call;
    // the CLI's permission refusal would mean `mcp__craft` is missing from `--allowedTools`.
    let content = result["content"].to_string();
    assert!(
        !content.contains("requested permissions") && !content.contains("No such tool"),
        "craft tool call denied by the CLI: {result}"
    );
    assert!(
        !content.contains("unknown craft tool") && !content.contains("craft: "),
        "gateway did not reach the server: {result}"
    );
}

/// The bot's prime (`## AGENTS.md` + payload, craft line on) + a task that never names the craft
/// tools: the model must reach for the craft facade on its own.
#[test]
#[ignore = "live: real claude CLI + craft gateway + rules payload, one haiku turn"]
fn rules_line_steers_a_study_task_to_the_craft_tools() {
    let home = tempfile::tempdir().unwrap();
    let real_settings = settings_with(&[]);
    let rules = Rules::new(
        home.path().join("data"),
        home.path().join("home"),
        false,
        BACKEND_RULES,
        "",
    )
    .with_line(craft::rule_line(&real_settings));
    let prime = rules.load_rules_text();
    assert!(
        prime.ends_with(craft::RULE),
        "craft line missing from the prime"
    );
    let target = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    let prompt = format!(
        "{prime}\n\nTask: reverse engineer {target}\\System32\\notepad.exe and tell me which DLLs \
         it imports. Begin with your first tool call."
    );
    let (stream, events) = claude_turn(&real(smoke_provider()), prompt, "6");
    let names: Vec<String> = blocks(&events)
        .iter()
        .filter(|b| b["type"] == "tool_use")
        .filter_map(|b| b["name"].as_str().map(String::from))
        .collect();
    println!("tool calls: {names:?}");
    assert!(
        names.iter().any(|n| n.starts_with(&craft_prefix())),
        "model never used the craft tools:\n{stream}"
    );
}

struct NoAccounts;

impl AccountEnv for NoAccounts {
    fn env_for(&self, _dir: &str) -> Vec<(String, String)> {
        Vec::new()
    }
    fn account_label(&self, _dir: &str) -> String {
        String::new()
    }
}

const BOT_CID: u64 = 5913;

/// What one bot turn left behind: the reply, the session dir and the tool log.
struct BotTurn {
    reply: String,
    session: PathBuf,
    log: String,
    _tmp: tempfile::TempDir,
}

/// A new thread's first owner turn as boot wires it: craft + REA commands set (no pick = craft),
/// the priming call with the rules payload + craft line, then the task through `Backends::run`; the built `saengharness` as
/// `Deps::exe`; children log to a temp `SAENGHARNESS_LOGS_DIR`.
fn bot_turn(
    backend: &'static str,
    extra: &[(&str, String)],
    models: Models,
    prompt: &str,
) -> BotTurn {
    let tmp = tempfile::tempdir().unwrap();
    let logs = tmp.path().join("logs");
    std::fs::create_dir_all(&logs).unwrap();
    let settings = settings_in(tmp.path(), extra);
    // M10.4b: turns run a profile; seed it from the old keys like boot does (boot always has
    // a config.toml; the temp dir has none yet). Seed reads the flat key from the file only.
    match extra
        .iter()
        .find(|(k, _)| *k == crate::dev_keys::DEEPSEEK.name)
    {
        Some((_, key)) => crate::dev_keys::write_flat(settings.config_file(), key),
        None => std::fs::write(settings.config_file(), "").unwrap(),
    }
    bot::profiles::seed(settings.config_file(), &settings).unwrap();
    if backend == ANVIL {
        // z.ai GLM answers this task from `objdump` without `craft_find` (Flash 4 of 4, GLM-5.3
        // 2 of 2, 2026-11-27; the `craft__*` tools are offered, S11.144 lists them): S9.14 stays
        // red on z.ai until a model that follows the rule line is funded (docs/smoke-checks.md).
        crate::dev_keys::pin_live(settings.config_file());
    }
    let rules = Rules::new(
        tmp.path().into(),
        tmp.path().join("home"),
        false,
        BACKEND_RULES,
        "",
    )
    .with_line(craft::rule_line(&settings));
    let db = || common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let sessions = Arc::new(SessionStore::new(tmp.path(), backend, db()));
    let logs_env = logs.to_string_lossy().into_owned();
    let backends = Backends::new(Deps {
        settings: Arc::new(settings),
        sessions: sessions.clone(),
        models: Arc::new(models),
        accounts: Arc::new(NoAccounts),
        rules: Arc::new(rules),
        procs: Arc::new(JobProcs::default()),
        phases: Arc::new(JobPhases::new()),
        snapshots: Arc::new(Snapshots::default()),
        pending: Arc::new(Pending::new(db())),
        exe: env!("CARGO_BIN_EXE_saengharness").into(),
        home: tmp.path().join("home"),
        ctx_db: tmp.path().join("ctx.db"),
        lounge_url: String::new(),
        // The bot gets this env from `log::init` (`log::child_env`); the test process has none.
        spawn: Arc::new(move |mut spec, procs, hooks| {
            spec.env
                .push((common::log::LOGS_DIR_ENV.into(), logs_env.clone()));
            run_cli(spec, procs, hooks)
        }),
        memory: None,
        inject: None,
        feed: None,
    });
    // A new thread first gets the priming call (`jobs::prime_new_thread`): the rules section with
    // the craft line rides in it (no global sync here), its reply is never shown.
    let prime = bot::clear::new_thread_priming_text(
        &backends.prime_sections(backend),
        &backends.reply_language(),
    )
    .expect("rules section present");
    assert!(
        prime.contains(craft::RULE),
        "craft line missing from the prime"
    );
    backends.run(backend, &prime, BOT_CID, "");
    let reply = backends.run(backend, prompt, BOT_CID, "smoke-craft-bot");
    let log = std::fs::read_to_string(logs.join(common::log::LOG_FILE)).unwrap_or_default();
    BotTurn {
        reply,
        session: sessions.dir(BOT_CID),
        log,
        _tmp: tmp,
    }
}

/// The study task the owner would type; never names the craft tools.
fn re_task() -> String {
    let target = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    format!(
        "Reverse engineer {target}\\System32\\notepad.exe and tell me which DLLs it imports. \
         Answer in at most five lines."
    )
}

/// The bot's craft path ran for real: the server spawned from the session's gateway, the catalog
/// loaded and cached in the session dir, a usable reply.
fn assert_craft_used(turn: &BotTurn) {
    println!("reply: {}\nlog:\n{}", turn.reply, turn.log);
    let reply = turn.reply.trim();
    assert!(
        !reply.is_empty() && !reply.starts_with('⚠') && !reply.starts_with('❌'),
        "{reply}"
    );
    assert!(
        turn.log.contains("mcp gateway: server started"),
        "craft server never started:\n{}",
        turn.log
    );
    // The server starts lazily on the first gateway call (`craft_find`): proof the rule reached
    // the model and the gateway is live. Whether it then runs `craft_call` or a local tool is the
    // model's choice (sonnet often takes `objdump`), so that is reported, not asserted.
    assert!(
        turn.log.contains("mcp gateway: catalog loaded"),
        "catalog never loaded:\n{}",
        turn.log
    );
    println!(
        "craft_call used: {}",
        turn.log.contains("mcp gateway: called")
    );
    assert!(
        turn.session.join(craft::CATALOG_NAME).is_file(),
        "catalog not cached in {}",
        turn.session.display()
    );
}

/// The reply goes to the Discord test channel through `send_job_result`, is read back, deleted.
fn post_reply(reply: &str) {
    let (token, channel) = test_channel();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (delivery, read) = rt.block_on(async {
        let out = Out::new(
            Arc::new(Twilight::new(token.clone())),
            SharedRedactor::default(),
        );
        let queue = EditQueue::new(out.clone(), Timing::default());
        let delivery = send_job_result(&queue, channel, reply, None, None, None).await;
        let client = twilight_http::Client::new(token);
        let mut read = Vec::new();
        for id in &delivery.ids {
            let message = client.message(channel, *id).await.expect("fetch reply");
            read.push(message.model().await.expect("decode reply").content);
        }
        // One by one: bulk delete needs 2..=100 ids.
        for &message in &delivery.ids {
            out.delete(MessageRef { channel, message })
                .await
                .expect("delete reply");
        }
        (delivery, read)
    });
    println!("posted {} chunk(s)", delivery.ids.len());
    assert!(
        delivery.error.is_none() && !delivery.ids.is_empty(),
        "{:?}",
        delivery.error
    );
    assert_eq!(read, delivery.chunks);
}

/// S9.13: a claude backend turn as the bot runs it: the session `--mcp-config` names the craft
/// gateway, the payload's craft line steers the unprompted task to it, the reply posts to Discord.
#[test]
#[ignore = "live: real claude backend turn + craft server + Discord test channel"]
fn claude_backend_turn_uses_craft_and_posts_the_reply() {
    let turn = bot_turn(
        CLAUDE,
        &[("CLAUDE_FLAGS", "--model sonnet".into())],
        models_fake::blank().models,
        &re_task(),
    );
    let config =
        std::fs::read_to_string(turn.session.join(hooks::MCP_CONFIG_NAME)).unwrap_or_default();
    assert!(
        config.contains(&format!("\"{}\"", craft::SERVER)),
        "session MCP config has no craft server:\n{config}"
    );
    assert_craft_used(&turn);
    post_reply(&turn.reply);
}

/// S9.14: a harness backend (DeepSeek) turn as the bot runs it: in-process `craft__*` tools from
/// `SessionStore::craft` + `Craft::env`, steered by the payload line; the harness child logs its
/// craft calls.
#[test]
#[ignore = "live: real harness z.ai GLM turn + craft server + Discord test channel"]
fn harness_backend_turn_uses_craft_and_posts_the_reply() {
    const KEY: common::config::keys::StrKey = crate::dev_keys::DEEPSEEK;
    let key = crate::dev_keys::deepseek_key();
    assert!(
        !key.trim().is_empty(),
        "{KEY} missing in env and .dev/config.toml"
    );
    // A direct `base3` turn: the orchestrator row offers no `craft__*` (docs/orchestrator.md
    // Roles; a scout child gets them), and `[orchestrator] enabled` defaults to on since O.M7d.
    let turn = bot_turn(
        ANVIL,
        &[
            (KEY.name, key),
            (
                common::config::keys::ORCHESTRATOR_ENABLED.name,
                "false".into(),
            ),
        ],
        models_fake::blank().models,
        &re_task(),
    );
    assert_craft_used(&turn);
    post_reply(&turn.reply);
}
