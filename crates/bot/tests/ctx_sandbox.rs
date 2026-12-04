//! The bot's side of the context sandbox (`bot::ctx` env, `bot::hooks`): the env every backend
//! gets, the claude `--settings` hooks file and the `--mcp-config` sub-agent file. Hook commands
//! are `"<exe>" hook ...`, so there are no "no interpreter" cases.

use std::collections::HashMap;
use std::path::Path;

use bot::ctx::{self, CtxSettings};
use bot::hooks::{self, Hooks, Subagent};
use common::config::{self, Settings};
use serde_json::Value;

const EXE: &str = r"C:\Program Files\Saengharness\saengharness.exe";

fn settings(pairs: &[(&str, &str)]) -> Settings {
    let map: HashMap<String, String> = pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    let dir = tempfile::tempdir().unwrap();
    config::load(&dir.path().join("config.toml"), move |key: &str| {
        map.get(key).cloned()
    })
    .unwrap()
}

fn on() -> CtxSettings {
    CtxSettings {
        enabled: true,
        intent_bytes: 5000,
    }
}

fn read_json(path: &str) -> Value {
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn hooks_of(args: &[String]) -> Value {
    assert_eq!(args[0], "--settings");
    read_json(&args[1])["hooks"].clone()
}

fn pre_tool_use(dir: &Path, h: &Hooks) -> Vec<Value> {
    let args = hooks::claude_settings_args(dir, Path::new(EXE), h);
    hooks_of(&args)["PreToolUse"].as_array().unwrap().clone()
}

fn command(entry: &Value) -> &str {
    entry["hooks"][0]["command"].as_str().unwrap()
}

#[test]
fn settings_default_on_and_clamp_intent_bytes() {
    let cfg = CtxSettings::from_settings(&settings(&[]));
    assert!(cfg.enabled);
    assert_eq!(cfg.intent_bytes, 5000);
    let cfg = CtxSettings::from_settings(&settings(&[
        ("SAENGHARNESS_CTX", "false"),
        ("SAENGHARNESS_CTX_INTENT_BYTES", "10"),
    ]));
    assert!(!cfg.enabled);
    assert_eq!(cfg.intent_bytes, 500);
}

#[test]
fn env_points_backends_at_the_shared_index() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("ctx.db");
    let env: HashMap<String, String> = ctx::ctx_env(&on(), &db, "1234", Path::new(EXE))
        .into_iter()
        .collect();
    assert_eq!(env["SAENGHARNESS_CTX_DB"], db.to_string_lossy());
    assert_eq!(env["SAENGHARNESS_CTX_SESSION"], "1234");
    assert_eq!(
        env["SAENGHARNESS_CTX_EXE"],
        "C:/Program Files/Saengharness/saengharness.exe"
    );
    assert_eq!(env["SAENGHARNESS_CTX_INTENT_BYTES"], "5000");
}

#[test]
fn claude_settings_install_the_bash_hook() {
    let dir = tempfile::tempdir().unwrap();
    let entries = pre_tool_use(
        dir.path(),
        &Hooks {
            ctx: true,
            ..Hooks::default()
        },
    );
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0]["matcher"], "Bash");
    assert_eq!(
        command(&entries[0]),
        r#""C:/Program Files/Saengharness/saengharness.exe" hook ctx"#
    );
}

#[test]
fn compact_hook_installs_even_with_the_sandbox_off() {
    let dir = tempfile::tempdir().unwrap();
    let text = "[Fresh session] The granted repo is C:/repo — re-read it.";
    let h = Hooks {
        compact_context: text,
        ..Hooks::default()
    };
    let hooks = hooks_of(&hooks::claude_settings_args(dir.path(), Path::new(EXE), &h));
    assert!(hooks.get("PreToolUse").is_none());
    let entry = &hooks["SessionStart"][0];
    assert_eq!(entry["matcher"], "compact");
    let file = dir.path().join(hooks::COMPACT_CONTEXT_NAME);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
    let slashed = file.to_string_lossy().replace('\\', "/");
    assert_eq!(
        command(entry),
        format!(r#""C:/Program Files/Saengharness/saengharness.exe" hook compact "{slashed}""#)
    );
}

#[test]
fn both_hooks_when_sandbox_on_and_context_given() {
    let dir = tempfile::tempdir().unwrap();
    let h = Hooks {
        ctx: true,
        compact_context: "x",
        ..Hooks::default()
    };
    let hooks = hooks_of(&hooks::claude_settings_args(dir.path(), Path::new(EXE), &h));
    let mut keys: Vec<&String> = hooks.as_object().unwrap().keys().collect();
    keys.sort();
    assert_eq!(keys, ["PreToolUse", "SessionStart"]);
}

#[test]
fn everything_off_when_disabled() {
    let dir = tempfile::tempdir().unwrap();
    let off = CtxSettings {
        enabled: false,
        intent_bytes: 5000,
    };
    assert!(ctx::ctx_env(&off, &dir.path().join("ctx.db"), "1", Path::new(EXE)).is_empty());
    assert!(hooks::claude_settings_args(dir.path(), Path::new(EXE), &Hooks::default()).is_empty());
    assert!(!dir.path().join(hooks::SETTINGS_NAME).exists());
}

#[test]
fn rule_hook_installs_even_with_the_sandbox_off() {
    let dir = tempfile::tempdir().unwrap();
    let rule = dir.path().join("rule_hook.json");
    let rule = rule.to_str().unwrap();
    let entries = pre_tool_use(
        dir.path(),
        &Hooks {
            rule_context: rule,
            ..Hooks::default()
        },
    );
    let matchers: Vec<&Value> = entries.iter().map(|e| &e["matcher"]).collect();
    assert_eq!(matchers, ["Bash"]);
    let slashed = rule.replace('\\', "/");
    assert!(command(&entries[0]).ends_with(&format!(r#" hook rule "{slashed}""#)));
}

#[test]
fn ctx_and_rule_hooks_both_run_on_bash() {
    let dir = tempfile::tempdir().unwrap();
    let h = Hooks {
        ctx: true,
        rule_context: "r.json",
        ..Hooks::default()
    };
    let commands: Vec<String> = pre_tool_use(dir.path(), &h)
        .iter()
        .map(|e| command(e).to_string())
        .collect();
    assert!(commands.iter().any(|c| c.ends_with(" hook ctx")));
    assert!(
        commands
            .iter()
            .any(|c| c.ends_with(r#" hook rule "r.json""#))
    );
}

#[test]
fn read_gate_installs_a_read_matcher_even_with_the_sandbox_off() {
    let dir = tempfile::tempdir().unwrap();
    let h = Hooks {
        read_gate_context: r"C:\s\read_gate.json",
        ..Hooks::default()
    };
    let entries = pre_tool_use(dir.path(), &h);
    let matchers: Vec<&Value> = entries.iter().map(|e| &e["matcher"]).collect();
    assert_eq!(matchers, ["Read"]);
    assert!(command(&entries[0]).ends_with(r#" hook read-gate "C:/s/read_gate.json""#));
}

#[test]
fn the_read_gate_keeps_its_own_matcher_among_the_bash_hooks() {
    let dir = tempfile::tempdir().unwrap();
    let h = Hooks {
        ctx: true,
        compact_context: "",
        rule_context: "r.json",
        read_gate_context: "g.json",
    };
    let entries = pre_tool_use(dir.path(), &h);
    let matchers: Vec<&Value> = entries.iter().map(|e| &e["matcher"]).collect();
    assert_eq!(matchers, ["Bash", "Bash", "Read"]);
}

#[test]
fn an_unwritable_session_dir_means_no_settings() {
    let dir = tempfile::tempdir().unwrap();
    let not_a_dir = dir.path().join("file");
    std::fs::write(&not_a_dir, "").unwrap();
    let h = Hooks {
        ctx: true,
        ..Hooks::default()
    };
    assert!(hooks::claude_settings_args(&not_a_dir, Path::new(EXE), &h).is_empty());
}

#[test]
fn mcp_config_wires_no_gemini_subagent() {
    // Retired 2026-12-02: the gemini-subagent server spawned `Program::Agy`, so it is no longer
    // written; with neither a memory server nor a craft gateway there is nothing to configure.
    let dir = tempfile::tempdir().unwrap();
    let sub = Subagent {
        agy_command: "agy",
        model: "gemini-3-pro",
        timeout_s: 180,
        lounge_url: "http://127.0.0.1:8766",
    };
    let args = hooks::mcp_config_args(dir.path(), Path::new(EXE), &sub);
    assert!(args.is_empty(), "{args:?}");
    let config = dir.path().join(hooks::MCP_CONFIG_NAME);
    assert!(!config.exists(), "no mcp config written");
}

#[test]
fn mcp_config_is_skipped_when_unwritable() {
    let dir = tempfile::tempdir().unwrap();
    let not_a_dir = dir.path().join("file");
    std::fs::write(&not_a_dir, "").unwrap();
    let sub = Subagent {
        agy_command: "agy",
        model: "",
        timeout_s: 180,
        lounge_url: "",
    };
    assert!(hooks::mcp_config_args(&not_a_dir, Path::new(EXE), &sub).is_empty());
}

#[test]
fn subagent_timeout_setting() {
    assert_eq!(hooks::subagent_timeout_s(&settings(&[])), 180);
    assert_eq!(
        hooks::subagent_timeout_s(&settings(&[("AGY_SUBAGENT_TIMEOUT_S", "60")])),
        60
    );
}
