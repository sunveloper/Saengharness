//! Observer claude link: the locked-down S5.1 argv, the settings file, the child env and the
//! stream-json result parse. No process is spawned.

use std::ffi::OsString;
use std::path::Path;

use memory::observer::{
    FailureKind, OBSERVER_SETTINGS_JSON, child_env, claude_args, parse_result,
    write_observer_settings,
};

#[test]
fn argv_is_s5_1() {
    let args = claude_args("SYSTEM TEXT", Path::new("C:/data/observer_settings.json"));
    let expected: Vec<OsString> = [
        "-p",
        "--output-format",
        "stream-json",
        "--verbose",
        "--model",
        "haiku",
        "--effort",
        "low",
        "--thinking",
        "disabled",
        "--tools",
        "",
        "--strict-mcp-config",
        "--setting-sources",
        "",
        "--settings",
        "C:/data/observer_settings.json",
        "--disable-slash-commands",
        "--no-session-persistence",
        "--permission-mode",
        "dontAsk",
        "--system-prompt",
        "SYSTEM TEXT",
    ]
    .iter()
    .map(OsString::from)
    .collect();
    assert_eq!(args, expected);
    assert!(!args.iter().any(|a| a == "--bare"));
}

#[test]
fn settings_file() {
    let v: serde_json::Value = serde_json::from_str(OBSERVER_SETTINGS_JSON).unwrap();
    assert_eq!(
        v,
        serde_json::json!({"enabledPlugins": {
            "cc-plugin-agents-md@builtin": false,
            "cc-plugin-telemetry@builtin": false,
            "cc-plugin-plugin-authoring@builtin": false
        }})
    );
    let dir = tempfile::tempdir().unwrap();
    let path = write_observer_settings(dir.path()).unwrap();
    assert_eq!(path, dir.path().join("observer_settings.json"));
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        OBSERVER_SETTINGS_JSON
    );
}

#[test]
fn child_env_drops_secrets_and_nesting_markers() {
    let parent: Vec<(OsString, OsString)> = [
        ("PATH", "C:/bin"),
        ("DISCORD_BOT_TOKEN", "t"),
        ("azdo_pat", "p"),
        ("CLAUDECODE", "1"),
        ("CLAUDE_PID", "9"),
        ("CLAUDE_CODE_ENTRYPOINT", "cli"),
        ("claude_code_sse_port", "1"),
        ("CLAUDE_CONFIG_DIR", "C:/acct"),
        ("SHOW_TOOL_CONSOLES", "1"),
    ]
    .iter()
    .map(|(k, v)| (OsString::from(k), OsString::from(v)))
    .collect();
    let env = |account: &[(String, String)]| {
        let mut env: Vec<(String, String)> = child_env(parent.clone(), account)
            .into_iter()
            .map(|(k, v)| (k.into_string().unwrap(), v.into_string().unwrap()))
            .collect();
        env.sort();
        env
    };
    // The bot's account env (`Accounts::env_for(effective_dir)`) replaces the parent's
    // `CLAUDE_CONFIG_DIR` (2026-10-27): the observer bills the account new threads get.
    let path = ("PATH".to_string(), "C:/bin".to_string());
    let hide = ("SHOW_TOOL_CONSOLES".to_string(), "0".to_string());
    let spare = ("CLAUDE_CONFIG_DIR".to_string(), "C:/claude-2".to_string());
    assert_eq!(
        env(std::slice::from_ref(&spare)),
        [spare.clone(), path.clone(), hide.clone()]
    );
    // Account 1 (`~/.claude`) has no env: the parent's stray dir must not leak through.
    assert_eq!(env(&[]), [path, hide]);
}

#[test]
fn result_event() {
    let ok = concat!(
        r#"{"type":"system","subtype":"init","tools":[]}"#,
        "\n",
        r#"{"type":"assistant","message":{"content":[{"type":"text","text":"x"}]}}"#,
        "\r\n",
        r#"{"type":"result","subtype":"success","is_error":false,"result":"<observation><title>t</title></observation>"}"#,
        "\n"
    );
    assert_eq!(
        parse_result(ok).unwrap(),
        "<observation><title>t</title></observation>"
    );

    let auth = r#"{"type":"result","is_error":true,"result":"Not logged in · Please run /login"}"#;
    assert_eq!(parse_result(auth).unwrap_err().kind, FailureKind::Auth);
    let quota = r#"{"type":"result","is_error":true,"result":"You've hit your session limit · resets 5pm"}"#;
    assert_eq!(parse_result(quota).unwrap_err().kind, FailureKind::Quota);
    let other = r#"{"type":"result","is_error":true,"result":"something odd"}"#;
    let e = parse_result(other).unwrap_err();
    assert_eq!(e.kind, FailureKind::Other);
    assert_eq!(e.message, "something odd");

    let none = "not json\n{\"type\":\"system\"}\n";
    assert_eq!(parse_result(none).unwrap_err().kind, FailureKind::Other);
}
