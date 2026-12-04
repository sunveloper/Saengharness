//! The claude PreToolUse hook (`bot::ctx::hook`, `saengharness hook ctx`) that routes noisy Bash
//! commands through `saengharness ctx run`. What can
//! break: the noisy/quiet classification (the `git log` lookahead is hand-rolled here),
//! double-wrapping, the timeout margin, and garbage input breaking the tool call.

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE;
use bot::ctx::hook::{decide, respond};
use serde_json::{Value, json};

const EXE: &str = r"C:\Program Files\Saengharness\saengharness.exe";

fn bash(cmd: &str, extra: Value) -> Value {
    let mut input = json!({ "command": cmd });
    if let Value::Object(map) = extra {
        input.as_object_mut().unwrap().extend(map);
    }
    json!({ "tool_name": "Bash", "tool_input": input })
}

fn command(result: &Value) -> &str {
    result["hookSpecificOutput"]["updatedInput"]["command"]
        .as_str()
        .unwrap()
}

fn unwrap(result: &Value) -> String {
    let b64 = command(result).rsplit(' ').next().unwrap();
    String::from_utf8(URL_SAFE.decode(b64).unwrap()).unwrap()
}

const NOISY: &[&str] = &[
    "python -m pytest -q",
    "pytest tests/",
    "cd sdk && bun test",
    "npm run build",
    "npm install",
    "cargo build --release",
    "git log",
    "find . -name '*.py'",
    "grep -rn foo src",
    "dotnet test",
    "git status; git log --stat",
    "ls -lR",
    "for f in a b; do make; done",
];

const QUIET: &[&str] = &[
    "ls",
    "git status",
    "git log --oneline -5",
    "git log -n 3",
    "git log --max-count=4",
    "pytest -q | tail -20",
    "cat README.md",
    r#""C:/x/saengharness.exe" ctx run -- pytest"#,
    "echo cargo build",
];

#[test]
fn noisy_commands_are_wrapped_and_round_trip() {
    for cmd in NOISY {
        let result = decide(&bash(cmd, json!({ "timeout": 5000 })), EXE)
            .unwrap_or_else(|| panic!("not wrapped: {cmd}"));
        let out = &result["hookSpecificOutput"];
        assert_eq!(out["hookEventName"], "PreToolUse");
        assert!(command(&result).contains(" ctx run "), "{cmd}");
        assert_eq!(out["updatedInput"]["timeout"], 5000, "{cmd}");
        assert_eq!(unwrap(&result), *cmd);
    }
}

#[test]
fn the_rewrite_quotes_the_slashed_exe_and_keeps_a_timeout_margin() {
    let cases = [
        (json!({ "timeout": 5000 }), 10),
        (json!({ "timeout": 60000 }), 55),
        (json!({}), 115),
    ];
    for (extra, secs) in cases {
        let result = decide(&bash("pytest", extra), EXE).unwrap();
        let want = format!(
            "\"C:/Program Files/Saengharness/saengharness.exe\" ctx run --timeout {secs} --b64 {}",
            URL_SAFE.encode("pytest")
        );
        assert_eq!(command(&result), want);
    }
}

#[test]
fn quiet_or_already_wrapped_commands_pass_through() {
    for cmd in QUIET {
        assert_eq!(decide(&bash(cmd, json!({})), EXE), None, "{cmd}");
    }
}

#[test]
fn other_tools_and_background_runs_pass_through() {
    let read = json!({ "tool_name": "Read", "tool_input": { "file_path": "x" } });
    assert_eq!(decide(&read, EXE), None);
    assert_eq!(
        decide(&bash("pytest", json!({ "run_in_background": true })), EXE),
        None
    );
}

#[test]
fn respond_prints_json_or_nothing_and_never_fails() {
    assert_eq!(respond(&bash("ls", json!({})).to_string(), EXE), "");
    let out: Value =
        serde_json::from_str(&respond(&bash("pytest", json!({})).to_string(), EXE)).unwrap();
    assert!(out["hookSpecificOutput"]["updatedInput"].is_object());
    // Garbage in must never break the backend's tool call.
    assert_eq!(respond("not json", EXE), "");
    assert_eq!(
        respond(
            &bash("pytest", json!({ "timeout": "soon" })).to_string(),
            EXE
        ),
        ""
    );
}
