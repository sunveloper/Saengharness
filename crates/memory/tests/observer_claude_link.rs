//! `ClaudeLink::call` against a scripted stand-in `claude.cmd` (never the real CLI): the prompt
//! reaches stdin, the argv/env/cwd are the observer's, replies and failures are classified,
//! and a hung child is killed at the timeout.

#![cfg(windows)]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use common::process::ProgramInputs;
use memory::observer::{AccountEnv, ClaudeLink, FailureKind, Link, LinkId};

const RESULT_OK: &str =
    r#"echo {"type":"result","subtype":"success","is_error":false,"result":"hello from stub"}"#;
/// Drain stdin into a file so the writer never sees a broken pipe.
const READ_STDIN: &str = r#"more > "%~dp0stdin.txt""#;

/// Write `<dir>/bin/claude.cmd` with `body` (CRLF lines after `@echo off`).
fn stub(dir: &Path, body: &[&str]) -> PathBuf {
    let bin = dir.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let path = bin.join("claude.cmd");
    let mut text = String::from("@echo off\r\n");
    for line in body {
        text.push_str(line);
        text.push_str("\r\n");
    }
    std::fs::write(&path, text).unwrap();
    path
}

fn inputs(exe: &Path) -> ProgramInputs {
    ProgramInputs {
        claude_command: Some(exe.display().to_string()),
        ..ProgramInputs::default()
    }
}

fn no_account() -> AccountEnv {
    Arc::new(Vec::new)
}

fn link(dir: &Path, exe: &Path, timeout: Duration, account: AccountEnv) -> ClaudeLink {
    ClaudeLink::new(inputs(exe), &dir.join("work"), timeout, account).unwrap()
}

#[tokio::test]
async fn success_feeds_the_prompt_on_stdin_and_runs_in_the_work_dir() {
    let dir = tempfile::tempdir().unwrap();
    let exe = stub(
        dir.path(),
        &[
            READ_STDIN,
            r#"cd > "%~dp0cwd.txt""#,
            r#"set > "%~dp0env.txt""#,
            r#"echo %* > "%~dp0argv.txt""#,
            RESULT_OK,
        ],
    );
    let account: AccountEnv = Arc::new(|| {
        vec![(
            "CLAUDE_CONFIG_DIR".to_string(),
            "C:/stub-account".to_string(),
        )]
    });
    let l = link(dir.path(), &exe, Duration::from_secs(20), account);
    assert_eq!(l.id(), LinkId::Claude);
    let reply = l.call("SYS", "the user turn").await.unwrap();
    assert_eq!(reply, "hello from stub");

    let bin = dir.path().join("bin");
    let stdin = std::fs::read_to_string(bin.join("stdin.txt")).unwrap();
    assert!(stdin.contains("the user turn"), "stdin: {stdin:?}");
    let cwd = std::fs::read_to_string(bin.join("cwd.txt")).unwrap();
    assert!(cwd.trim().ends_with("work"), "cwd: {cwd:?}");
    let env = std::fs::read_to_string(bin.join("env.txt")).unwrap();
    assert!(env.contains("CLAUDE_CONFIG_DIR=C:/stub-account"), "{env}");
    assert!(env.contains("SHOW_TOOL_CONSOLES=0"), "{env}");
    let argv = std::fs::read_to_string(bin.join("argv.txt")).unwrap();
    assert!(argv.contains("--model haiku"), "{argv}");
    assert!(argv.contains("observer_settings.json"), "{argv}");
    assert!(argv.contains("--system-prompt SYS"), "{argv}");
}

#[tokio::test]
async fn an_error_result_is_classified() {
    let dir = tempfile::tempdir().unwrap();
    let exe = stub(
        dir.path(),
        &[
            READ_STDIN,
            r#"echo {"type":"result","is_error":true,"result":"Not logged in"}"#,
        ],
    );
    let l = link(dir.path(), &exe, Duration::from_secs(20), no_account());
    let e = l.call("s", "u").await.unwrap_err();
    assert_eq!(e.kind, FailureKind::Auth, "{e:?}");
    assert_eq!(e.message, "Not logged in");
}

#[tokio::test]
async fn no_result_event_with_stderr_reports_the_classified_stderr() {
    let dir = tempfile::tempdir().unwrap();
    let exe = stub(
        dir.path(),
        &[READ_STDIN, "echo Failed to authenticate 1>&2", "exit /b 1"],
    );
    let l = link(dir.path(), &exe, Duration::from_secs(20), no_account());
    let e = l.call("s", "u").await.unwrap_err();
    assert_eq!(e.kind, FailureKind::Auth, "{e:?}");
    assert_eq!(e.message, "Failed to authenticate");
}

#[tokio::test]
async fn no_result_event_with_unclassified_stderr_is_other_with_the_stderr() {
    let dir = tempfile::tempdir().unwrap();
    let exe = stub(
        dir.path(),
        &[READ_STDIN, "echo kaboom in the stub 1>&2", "exit /b 3"],
    );
    let l = link(dir.path(), &exe, Duration::from_secs(20), no_account());
    let e = l.call("s", "u").await.unwrap_err();
    assert_eq!(e.kind, FailureKind::Other);
    assert_eq!(e.message, "kaboom in the stub");
}

#[tokio::test]
async fn no_result_event_and_empty_stderr_keeps_the_parse_failure() {
    let dir = tempfile::tempdir().unwrap();
    let exe = stub(dir.path(), &[READ_STDIN, "echo not json at all"]);
    let l = link(dir.path(), &exe, Duration::from_secs(20), no_account());
    let e = l.call("s", "u").await.unwrap_err();
    assert_eq!(e.kind, FailureKind::Other);
    assert_eq!(e.message, "no result event in claude output");
}

#[tokio::test]
async fn a_child_that_never_reads_stdin_still_yields_its_reply() {
    let dir = tempfile::tempdir().unwrap();
    let exe = stub(dir.path(), &[RESULT_OK]);
    let l = link(dir.path(), &exe, Duration::from_secs(20), no_account());
    // Far over the pipe buffer: the writer hits a broken pipe once the child exits.
    let big = "x".repeat(4 << 20);
    assert_eq!(l.call("s", &big).await.unwrap(), "hello from stub");
}

#[tokio::test]
async fn a_hung_child_is_killed_at_the_timeout() {
    let dir = tempfile::tempdir().unwrap();
    let marker = dir.path().join("bin").join("started.txt");
    let exe = stub(
        dir.path(),
        &[
            r#"echo up > "%~dp0started.txt""#,
            r#"ping -n 60 -w 1000 127.0.0.1 > "%~dp0ping.txt""#,
            RESULT_OK,
        ],
    );
    let l = link(dir.path(), &exe, Duration::from_millis(1500), no_account());
    let t = Instant::now();
    let e = l.call("s", "u").await.unwrap_err();
    assert_eq!(e.kind, FailureKind::Transport);
    assert_eq!(e.message, "claude timed out after 1500 ms");
    assert!(t.elapsed() < Duration::from_secs(30), "{:?}", t.elapsed());
    assert!(marker.is_file(), "the stub ran before it was killed");
}

#[tokio::test]
async fn a_missing_claude_is_a_resolve_failure() {
    let dir = tempfile::tempdir().unwrap();
    let gone = dir.path().join("nope").join("claude.cmd");
    let l = link(dir.path(), &gone, Duration::from_secs(5), no_account());
    let e = l.call("s", "u").await.unwrap_err();
    assert_eq!(e.kind, FailureKind::Other);
    assert!(e.message.contains("claude.cmd"), "{}", e.message);
}

#[tokio::test]
async fn an_unlaunchable_file_is_a_spawn_failure() {
    let dir = tempfile::tempdir().unwrap();
    let junk = dir.path().join("claude.exe");
    std::fs::write(&junk, "this is not a program").unwrap();
    let l = link(dir.path(), &junk, Duration::from_secs(5), no_account());
    let e = l.call("s", "u").await.unwrap_err();
    assert_eq!(e.kind, FailureKind::Other);
    assert!(
        e.message.starts_with("claude spawn failed: "),
        "{}",
        e.message
    );
}

#[tokio::test]
async fn a_panicking_account_env_is_reported_not_propagated() {
    let dir = tempfile::tempdir().unwrap();
    let exe = stub(dir.path(), &[RESULT_OK]);
    let account: AccountEnv = Arc::new(|| panic!("account env exploded"));
    let l = link(dir.path(), &exe, Duration::from_secs(5), account);
    let e = l.call("s", "u").await.unwrap_err();
    assert_eq!(e.kind, FailureKind::Other);
    assert!(
        e.message.starts_with("claude task failed: "),
        "{}",
        e.message
    );
}

#[test]
fn new_fails_when_the_work_dir_is_a_file() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("occupied");
    std::fs::write(&file, "x").unwrap();
    let exe = dir.path().join("claude.cmd");
    let made = ClaudeLink::new(inputs(&exe), &file, Duration::from_secs(1), no_account());
    assert!(made.is_err());
}
