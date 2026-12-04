//! `bot::ctx::exec::capture`, the child runner under `saengharness ctx run` and `mcp subagent`.
//! What can break: stderr landing in the wrong pipe (merged vs separate), the stdin feed
//! (small, larger than a pipe buffer, a child that never reads it), the deadline (kill, no
//! exit code, "no deadline" for a huge timeout) and a spawn failure surfacing as an `Err`.
//! Commands run through bash (Git Bash on Windows), so they are bash syntax.

use std::io::ErrorKind;
use std::time::{Duration, Instant};

use bot::ctx::exec::capture;
use common::process::{ConsoleMode, Program, ProgramInputs, SpawnSpec, std_command};

fn bash(script: &str) -> std::process::Command {
    std_command(&SpawnSpec {
        program: &Program::GitBash,
        inputs: &ProgramInputs::default(),
        args: vec!["-c".into(), script.into()],
        cwd: None,
        console: ConsoleMode::Inherit,
        show_tool_consoles: false,
    })
    .unwrap()
}

const LONG: Duration = Duration::from_secs(60);

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).replace("\r\n", "\n")
}

#[test]
fn separate_pipes_keep_stdout_and_stderr_apart() {
    let got = capture(bash("echo out; echo err >&2; exit 3"), None, false, LONG).unwrap();
    assert_eq!(got.code, Some(3));
    assert_eq!(text(&got.stdout), "out\n");
    assert_eq!(text(&got.stderr), "err\n");
    assert!(!got.timed_out);
}

#[test]
fn merge_sends_stderr_into_stdout_in_arrival_order() {
    let script = "echo one; echo two >&2; sleep 0.2; echo three";
    let got = capture(bash(script), None, true, LONG).unwrap();
    assert_eq!(got.code, Some(0));
    assert_eq!(text(&got.stdout), "one\ntwo\nthree\n");
    assert!(got.stderr.is_empty());
}

#[test]
fn stdin_bytes_reach_the_child() {
    let got = capture(bash("cat"), Some(b"hello stdin\n".to_vec()), false, LONG).unwrap();
    assert_eq!(got.code, Some(0));
    assert_eq!(text(&got.stdout), "hello stdin\n");
}

#[test]
fn stdin_larger_than_a_pipe_buffer_does_not_deadlock() {
    // The feeder writes on its own thread while the reader drains: 1 MB both ways.
    let input = "0123456789abcdef".repeat(64 * 1024).into_bytes();
    let got = capture(bash("cat"), Some(input.clone()), false, LONG).unwrap();
    assert_eq!(got.code, Some(0));
    assert_eq!(got.stdout.len(), input.len());
    assert_eq!(got.stdout, input);
}

#[test]
fn a_child_that_never_reads_stdin_still_finishes() {
    // The write fails (broken pipe) on the feeder thread: logged, not fatal.
    let input = vec![b'x'; 1 << 20];
    let got = capture(bash("echo done"), Some(input), false, LONG).unwrap();
    assert_eq!(got.code, Some(0));
    assert_eq!(text(&got.stdout), "done\n");
}

#[test]
fn a_timeout_kills_the_child_and_drops_the_exit_code() {
    let start = Instant::now();
    let got = capture(
        bash("echo started; echo oops >&2; sleep 30"),
        None,
        false,
        Duration::from_millis(1500),
    )
    .unwrap();
    assert!(got.timed_out);
    assert_eq!(got.code, None);
    assert!(text(&got.stdout).contains("started"), "{:?}", got.stdout);
    assert!(text(&got.stderr).contains("oops"), "{:?}", got.stderr);
    assert!(
        start.elapsed() < Duration::from_secs(25),
        "{:?}",
        start.elapsed()
    );
}

#[test]
fn a_timeout_too_big_for_an_instant_means_no_deadline() {
    let got = capture(
        bash("sleep 0.3; echo late; exit 5"),
        None,
        true,
        Duration::MAX,
    )
    .unwrap();
    assert!(!got.timed_out);
    assert_eq!(got.code, Some(5));
    assert_eq!(text(&got.stdout), "late\n");
}

#[test]
fn a_child_that_cannot_spawn_is_an_error() {
    let cmd = std::process::Command::new("saengharness-no-such-program-xyz");
    let err = capture(cmd, None, false, LONG).unwrap_err();
    assert_eq!(err.kind(), ErrorKind::NotFound);
    let cmd = std::process::Command::new("saengharness-no-such-program-xyz");
    let err = capture(cmd, Some(b"x".to_vec()), true, LONG).unwrap_err();
    assert_eq!(err.kind(), ErrorKind::NotFound);
}
