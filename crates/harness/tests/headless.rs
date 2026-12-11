// From Codebuff (Apache-2.0), translated to Rust and modified; see docs/third-party-notices.md.
//! Headless CLI: flags, exit codes, session persistence.

use std::path::{Path, PathBuf};

use common::llm::Message;
use harness::agent::{Host, Runner, Turn};
use harness::cli::{self, EXIT_OK, EXIT_RUN_FAILED, EXIT_SESSION_CORRUPT, EXIT_USAGE};
use harness::events::Event;
use harness::session::{self, Output, RunState};

/// What the fake saw, and what it answers.
#[derive(Default)]
struct Fake {
    calls: Vec<Seen>,
    fail: Option<String>,
    output_error: Option<String>,
    reasoning: Vec<String>,
    /// A host status line the runner prints.
    line: Option<String>,
    /// Turn the session file path into a folder, so every save fails.
    block_save: bool,
}

struct Seen {
    agent: String,
    model: String,
    prompt: String,
    previous: Option<RunState>,
    cwd: PathBuf,
    read_allow: Vec<PathBuf>,
}

impl Runner for Fake {
    async fn run(&mut self, turn: Turn<'_>, host: &mut dyn Host) -> Result<RunState, String> {
        self.calls.push(Seen {
            agent: turn.agent.id.clone(),
            model: turn.agent.model.clone(),
            prompt: turn.prompt.to_string(),
            previous: turn.previous.clone(),
            cwd: turn.cwd.to_path_buf(),
            read_allow: turn.read_allow.to_vec(),
        });
        if let Some(message) = &self.fail {
            return Err(message.clone());
        }
        if let Some(text) = &self.line {
            host.line(text);
        }
        if self.block_save {
            std::fs::create_dir_all(turn.session_dir.join("s1.json")).unwrap();
        }
        for chunk in &self.reasoning {
            host.emit(&Event::ReasoningChunk {
                agent_id: "base3".into(),
                chunk: chunk.clone(),
            });
        }
        let mut messages = turn.previous.map(|p| p.messages).unwrap_or_default();
        messages.push(Message::User(turn.prompt.to_string()));
        let reply = format!("reply {}", messages.len() + 1);
        messages.push(Message::Assistant {
            text: reply.clone(),
            reasoning: String::new(),
            tool_calls: Vec::new(),
        });
        let mid = RunState {
            messages: messages.clone(),
            output: Output::Text {
                text: String::new(),
            },
            system: String::new(),
            ended_at: None,
        };
        host.snapshot(&mid);
        host.emit(&Event::Text {
            text: reply.clone(),
        });
        let output = match &self.output_error {
            Some(message) => Output::Error {
                message: message.clone(),
                kind: None,
            },
            None => Output::Text { text: reply },
        };
        Ok(RunState {
            messages,
            output,
            system: String::new(),
            ended_at: None,
        })
    }
}

struct Run {
    code: u8,
    out: String,
    err: String,
}

async fn run(args: &[&str], stdin: &str, fake: &mut Fake) -> Run {
    let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let stdin = stdin.to_string();
    let code = cli::run_headless(&args, move || Ok(stdin), &mut out, &mut err, fake).await;
    Run {
        code,
        out: String::from_utf8(out).unwrap(),
        err: String::from_utf8(err).unwrap(),
    }
}

fn dir_arg(dir: &Path) -> String {
    dir.to_string_lossy().into_owned()
}

/// `run --headless --session-id <id> --session-dir <dir> <extra...>`.
async fn turn(dir: &Path, id: &str, extra: &[&str], fake: &mut Fake) -> Run {
    let dir = dir_arg(dir);
    let mut args = vec![
        "run",
        "--headless",
        "--session-id",
        id,
        "--session-dir",
        &dir,
    ];
    args.extend_from_slice(extra);
    run(&args, "", fake).await
}

#[tokio::test]
async fn fresh_session_runs_saves_and_prints_run_result() {
    let tmp = tempfile::tempdir().unwrap();
    let mut fake = Fake::default();
    let r = turn(tmp.path(), "s1", &["--prompt", "hi", "--json"], &mut fake).await;
    assert_eq!(r.code, EXIT_OK, "{}", r.err);
    let state = session::load(&tmp.path().join("s1.json")).unwrap().unwrap();
    assert_eq!(state.messages.len(), 2);
    let last: serde_json::Value = serde_json::from_str(r.out.lines().last().unwrap()).unwrap();
    assert_eq!(last["type"], "run_result");
    assert_eq!(last["sessionId"], "s1");
    assert_eq!(
        last["output"],
        serde_json::json!({"type": "text", "text": "reply 2"})
    );
    assert!(fake.calls[0].previous.is_none());
}

#[tokio::test]
async fn second_turn_resumes_the_saved_history() {
    let tmp = tempfile::tempdir().unwrap();
    let mut fake = Fake::default();
    turn(tmp.path(), "s1", &["--prompt", "one"], &mut fake).await;
    let r = turn(tmp.path(), "s1", &["--prompt", "two"], &mut fake).await;
    assert_eq!(r.code, EXIT_OK);
    assert_eq!(fake.calls[1].previous.as_ref().unwrap().messages.len(), 2);
    assert_eq!(r.out, "reply 4\n");
}

#[tokio::test]
async fn corrupt_session_exits_3_and_leaves_the_file() {
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("s1.json");
    std::fs::write(&file, "{not json").unwrap();
    let mut fake = Fake::default();
    let r = turn(tmp.path(), "s1", &["--prompt", "hi"], &mut fake).await;
    assert_eq!(r.code, EXIT_SESSION_CORRUPT);
    assert!(r.err.contains("is corrupted (invalid JSON)"), "{}", r.err);
    assert!(r.err.contains("--force-new"));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "{not json");
    assert!(fake.calls.is_empty());
}

#[tokio::test]
async fn valid_json_that_is_not_a_run_state_exits_3() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join("s1.json"), r#"{"output": 5}"#).unwrap();
    let r = turn(tmp.path(), "s1", &["--prompt", "hi"], &mut Fake::default()).await;
    assert_eq!(r.code, EXIT_SESSION_CORRUPT);
    assert!(
        r.err.contains("is corrupted (not a valid RunState)"),
        "{}",
        r.err
    );
}

#[tokio::test]
async fn force_new_discards_an_existing_session() {
    let tmp = tempfile::tempdir().unwrap();
    let mut fake = Fake::default();
    turn(tmp.path(), "s1", &["--prompt", "one"], &mut fake).await;
    let r = turn(
        tmp.path(),
        "s1",
        &["--prompt", "two", "--force-new"],
        &mut fake,
    )
    .await;
    assert_eq!(r.code, EXIT_OK);
    assert!(
        r.err
            .contains("[headless] --force-new: discarding existing session \"s1\"")
    );
    assert!(fake.calls[1].previous.is_none());
    let state = session::load(&tmp.path().join("s1.json")).unwrap().unwrap();
    assert_eq!(state.messages.len(), 2);
}

#[tokio::test]
async fn force_new_recovers_a_corrupt_session() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join("s1.json"), "garbage").unwrap();
    let r = turn(
        tmp.path(),
        "s1",
        &["--prompt", "hi", "--force-new"],
        &mut Fake::default(),
    )
    .await;
    assert_eq!(r.code, EXIT_OK, "{}", r.err);
    assert!(
        session::load(&tmp.path().join("s1.json"))
            .unwrap()
            .is_some()
    );
}

#[tokio::test]
async fn missing_session_id_exits_2() {
    let r = run(
        &["run", "--headless", "--prompt", "hi"],
        "",
        &mut Fake::default(),
    )
    .await;
    assert_eq!(r.code, EXIT_USAGE);
    assert!(
        r.err.starts_with("error: --session-id <id> is required."),
        "{}",
        r.err
    );
}

#[tokio::test]
async fn bare_invocation_prints_usage_and_exits_2() {
    for args in [&[][..], &["run"][..]] {
        let r = run(args, "", &mut Fake::default()).await;
        assert_eq!(r.code, EXIT_USAGE);
        assert!(
            r.err.starts_with("saengharness harness run --headless"),
            "{}",
            r.err
        );
    }
}

#[tokio::test]
async fn help_prints_usage_and_exits_0() {
    let r = run(&["run", "--help"], "", &mut Fake::default()).await;
    assert_eq!(r.code, EXIT_OK);
    assert_eq!(r.out, cli::USAGE);
}

#[tokio::test]
async fn unknown_flag_exits_2() {
    let r = run(&["run", "--headless", "--bogus"], "", &mut Fake::default()).await;
    assert_eq!(r.code, EXIT_USAGE);
    assert!(r.err.contains("--bogus"), "{}", r.err);
}

#[tokio::test]
async fn prompt_comes_from_stdin_trimmed() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = dir_arg(tmp.path());
    let mut fake = Fake::default();
    let args = [
        "run",
        "--headless",
        "--session-id",
        "s1",
        "--session-dir",
        &dir,
    ];
    let r = run(&args, "  from stdin\n", &mut fake).await;
    assert_eq!(r.code, EXIT_OK, "{}", r.err);
    assert_eq!(fake.calls[0].prompt, "from stdin");
}

#[tokio::test]
async fn no_prompt_exits_2() {
    let r = run(
        &["run", "--headless", "--session-id", "s1"],
        " \n",
        &mut Fake::default(),
    )
    .await;
    assert_eq!(r.code, EXIT_USAGE);
    assert_eq!(
        r.err,
        "error: no prompt provided. Pass --prompt <text> or pipe the prompt via stdin.\n"
    );
}

#[tokio::test]
async fn unsafe_session_ids_exit_2() {
    let long = "a".repeat(101);
    for id in ["../x", ".hidden", "a/b", "a b", long.as_str()] {
        let r = run(
            &["run", "--session-id", id, "--prompt", "hi"],
            "",
            &mut Fake::default(),
        )
        .await;
        assert_eq!(r.code, EXIT_USAGE, "{id}");
        assert!(
            r.err.starts_with("error: Invalid --session-id"),
            "{}",
            r.err
        );
    }
    assert!(session::check_id(&"a".repeat(100)).is_ok());
    assert!(session::check_id("A1._-z").is_ok());
}

#[tokio::test]
async fn bad_cwd_exits_2() {
    let tmp = tempfile::tempdir().unwrap();
    let missing = dir_arg(&tmp.path().join("missing"));
    let r = turn(
        tmp.path(),
        "s1",
        &["--prompt", "hi", "--cwd", &missing],
        &mut Fake::default(),
    )
    .await;
    assert_eq!(r.code, EXIT_USAGE);
    assert!(r.err.starts_with("error: cannot use --cwd"), "{}", r.err);
}

#[tokio::test]
async fn a_cwd_that_is_a_file_exits_2() {
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("f.txt");
    std::fs::write(&file, "x").unwrap();
    let file = dir_arg(&file);
    let r = turn(
        tmp.path(),
        "s1",
        &["--prompt", "hi", "--cwd", &file],
        &mut Fake::default(),
    )
    .await;
    assert_eq!(r.code, EXIT_USAGE);
    assert!(r.err.contains("not a directory"), "{}", r.err);
}

#[tokio::test]
async fn an_unreadable_stdin_exits_2() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = dir_arg(tmp.path());
    let args: Vec<String> = [
        "run",
        "--headless",
        "--session-id",
        "s1",
        "--session-dir",
        &dir,
    ]
    .iter()
    .map(|a| a.to_string())
    .collect();
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = cli::run_headless(
        &args,
        || Err(std::io::Error::other("pipe broke")),
        &mut out,
        &mut err,
        &mut Fake::default(),
    )
    .await;
    assert_eq!(code, EXIT_USAGE);
    let err = String::from_utf8(err).unwrap();
    assert!(
        err.starts_with("error: failed to read prompt from stdin: pipe broke"),
        "{err}"
    );
}

#[tokio::test]
async fn the_events_file_gets_every_event_and_an_unopenable_one_only_warns() {
    let tmp = tempfile::tempdir().unwrap();
    let events = tmp.path().join("events.jsonl");
    let path = dir_arg(&events);
    let r = turn(
        tmp.path(),
        "s1",
        &["--prompt", "hi", "--events-file", &path],
        &mut Fake::default(),
    )
    .await;
    assert_eq!(r.code, EXIT_OK, "{}", r.err);
    let text = std::fs::read_to_string(&events).unwrap();
    assert!(text.contains(r#""type":"text""#), "{text}");
    // A folder cannot be opened as the file: the turn still runs.
    let folder = dir_arg(tmp.path());
    let r = turn(
        tmp.path(),
        "s2",
        &["--prompt", "hi", "--events-file", &folder],
        &mut Fake::default(),
    )
    .await;
    assert_eq!(r.code, EXIT_OK, "{}", r.err);
    assert!(r.err.contains("warning: events file "), "{}", r.err);
}

/// A failed run writes its error to the events file (the bot's sub-agent card line reads it
/// there; found live by smoke S11.28: `exit code 4` instead of the reason).
#[tokio::test]
async fn a_failed_run_puts_its_error_in_the_events_file() {
    let tmp = tempfile::tempdir().unwrap();
    let events = tmp.path().join("events.jsonl");
    let path = dir_arg(&events);
    for (id, fake) in [
        (
            "s1",
            Fake {
                output_error: Some("provider down".into()),
                ..Fake::default()
            },
        ),
        (
            "s2",
            Fake {
                fail: Some("boom".into()),
                ..Fake::default()
            },
        ),
    ] {
        let mut fake = fake;
        let r = turn(
            tmp.path(),
            id,
            &["--prompt", "hi", "--events-file", &path],
            &mut fake,
        )
        .await;
        assert_eq!(r.code, EXIT_RUN_FAILED);
        let text = std::fs::read_to_string(&events).unwrap();
        let last: serde_json::Value = serde_json::from_str(text.lines().last().unwrap()).unwrap();
        assert_eq!(last["type"], "error", "{text}");
        let msg = last["message"].as_str().unwrap();
        assert!(msg == "provider down" || msg == "boom", "{text}");
    }
}

#[tokio::test]
async fn a_runner_line_reaches_stderr() {
    let tmp = tempfile::tempdir().unwrap();
    let mut fake = Fake {
        line: Some("[retry] provider busy".into()),
        ..Fake::default()
    };
    let r = turn(tmp.path(), "s1", &["--prompt", "hi"], &mut fake).await;
    assert_eq!(r.code, EXIT_OK, "{}", r.err);
    assert!(r.err.contains("[retry] provider busy"), "{}", r.err);
}

#[tokio::test]
async fn a_session_that_cannot_be_saved_warns_then_fails_the_run() {
    let tmp = tempfile::tempdir().unwrap();
    let mut fake = Fake {
        block_save: true,
        ..Fake::default()
    };
    let r = turn(tmp.path(), "s1", &["--prompt", "hi"], &mut fake).await;
    assert_eq!(r.code, EXIT_RUN_FAILED, "{}", r.err);
    assert!(
        r.err
            .contains("warning: failed to persist session snapshot"),
        "{}",
        r.err
    );
    assert!(
        r.err.contains("error: failed to persist session state to "),
        "{}",
        r.err
    );
}

/// Child half of the test below: runs only with `DIR_PROBE` set (own HOME).
#[tokio::test]
#[ignore]
async fn default_dir_probe_child() {
    if std::env::var_os("DIR_PROBE").is_none() {
        return;
    }
    let r = run(
        &["run", "--headless", "--session-id", "s1", "--prompt", "hi"],
        "",
        &mut Fake::default(),
    )
    .await;
    assert_eq!(r.code, EXIT_OK, "{}", r.err);
}

#[test]
fn no_session_dir_saves_under_the_home_folder() {
    let tmp = tempfile::tempdir().unwrap();
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "headless::default_dir_probe_child",
            "--ignored",
            "--nocapture",
        ])
        .env("DIR_PROBE", "1")
        .env("USERPROFILE", tmp.path())
        .env("HOME", tmp.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
    let file = tmp
        .path()
        .join(".saengharness")
        .join("sessions")
        .join("s1.json");
    assert!(file.is_file(), "{}", file.display());
}

#[test]
fn main_runs_its_own_runtime() {
    let args = vec!["run".to_string(), "--headless".to_string()];
    assert_eq!(cli::main(args, &mut Fake::default()), EXIT_USAGE);
}

#[test]
fn human_mode_prints_each_event_kind_on_stderr() {
    use harness::events::{Emitter, Question};
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let mut emitter = Emitter::new(&mut out, &mut err, false);
    emitter.emit(&Event::Error {
        message: "boom".into(),
        source: None,
    });
    emitter.emit(&Event::ToolCall {
        tool_call_id: "c1".into(),
        tool_name: "read_files".into(),
        input: serde_json::json!({}),
    });
    emitter.emit(&Event::AskUser {
        id: "q".into(),
        questions: vec![Question {
            question: "Which?".into(),
            header: None,
            options: Vec::new(),
            multi_select: false,
            validation: None,
        }],
    });
    emitter.emit(&Event::SendFile {
        path: "a.png".into(),
        caption: String::new(),
        bytes: 1,
    });
    for chunk in ["think", "  more"] {
        emitter.emit(&Event::ReasoningChunk {
            agent_id: "base3".into(),
            chunk: chunk.into(),
        });
    }
    drop(emitter);
    let err = String::from_utf8(err).unwrap();
    for want in [
        "error: boom",
        "[tool] read_files",
        "[ask] Which?",
        "[file] a.png",
        "[thinking] think more",
    ] {
        assert!(err.contains(want), "{want} not in {err}");
    }
    assert!(out.is_empty());
}

#[tokio::test]
async fn cwd_and_read_allow_reach_the_runner() {
    let tmp = tempfile::tempdir().unwrap();
    let cwd = dir_arg(tmp.path());
    let mut fake = Fake::default();
    let extra = [
        "--prompt",
        "hi",
        "--cwd",
        &cwd,
        "--read-allow",
        "x",
        "--read-allow",
        "x",
    ];
    let r = turn(tmp.path(), "s1", &extra, &mut fake).await;
    assert_eq!(r.code, EXIT_OK, "{}", r.err);
    assert_eq!(fake.calls[0].cwd, tmp.path());
    assert_eq!(
        fake.calls[0].read_allow,
        [tmp.path().to_path_buf(), PathBuf::from("x")]
    );
}

#[tokio::test]
async fn run_error_exits_4() {
    let tmp = tempfile::tempdir().unwrap();
    let mut fake = Fake {
        fail: Some("boom".into()),
        ..Fake::default()
    };
    let r = turn(tmp.path(), "s1", &["--prompt", "hi"], &mut fake).await;
    assert_eq!(r.code, EXIT_RUN_FAILED);
    assert_eq!(r.err, "error: agent run failed: boom\n");
}

#[tokio::test]
async fn error_output_saves_state_and_exits_4() {
    let tmp = tempfile::tempdir().unwrap();
    let mut fake = Fake {
        output_error: Some("provider down".into()),
        ..Fake::default()
    };
    let r = turn(tmp.path(), "s1", &["--prompt", "hi", "--json"], &mut fake).await;
    assert_eq!(r.code, EXIT_RUN_FAILED);
    assert!(r.err.contains("error: agent run failed: provider down"));
    assert!(r.out.contains(r#""type":"run_result""#));
    let state = session::load(&tmp.path().join("s1.json")).unwrap().unwrap();
    assert!(matches!(state.output, Output::Error { .. }));
}

#[tokio::test]
async fn default_agent_is_base3_on_deepseek_flash_and_model_overrides() {
    let tmp = tempfile::tempdir().unwrap();
    let mut fake = Fake::default();
    turn(tmp.path(), "s1", &["--prompt", "hi"], &mut fake).await;
    let pro = "deepseek-v4-pro";
    turn(
        tmp.path(),
        "s2",
        &["--prompt", "hi", "--model", pro],
        &mut fake,
    )
    .await;
    assert_eq!(fake.calls[0].agent, "base3");
    assert_eq!(fake.calls[0].model, "deepseek-flash");
    assert_eq!(fake.calls[1].model, pro);
}

#[tokio::test]
async fn unknown_agent_exits_2() {
    let tmp = tempfile::tempdir().unwrap();
    let extra = ["--prompt", "hi", "--agent", "nope", "--model", "x/y"];
    let r = turn(tmp.path(), "s1", &extra, &mut Fake::default()).await;
    assert_eq!(r.code, EXIT_USAGE);
    assert!(
        r.err.starts_with("error: agent \"nope\" not found."),
        "{}",
        r.err
    );
}

#[tokio::test]
async fn reasoning_deltas_are_json_lines_or_one_folded_stderr_line() {
    let tmp = tempfile::tempdir().unwrap();
    let mut fake = Fake {
        reasoning: vec!["think".into(), "ing  hard ".into(), "now".into()],
        ..Fake::default()
    };
    let r = turn(tmp.path(), "s1", &["--prompt", "hi", "--json"], &mut fake).await;
    let first: serde_json::Value = serde_json::from_str(r.out.lines().next().unwrap()).unwrap();
    assert_eq!(
        first,
        serde_json::json!({"type": "reasoning_chunk", "agentId": "base3", "chunk": "think"})
    );
    let r = turn(tmp.path(), "s2", &["--prompt", "hi"], &mut fake).await;
    // A delta ending in a space keeps the word break for the next one.
    assert_eq!(
        r.err,
        "[thinking] think\n[thinking] thinking hard\n[thinking] thinking hard now\n"
    );
    assert_eq!(r.out, "reply 2\n");
}

#[test]
fn save_is_atomic_and_leaves_no_temp_file() {
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("nested").join("s1.json");
    let state = RunState {
        messages: vec![Message::User("hi".into())],
        output: Output::Text { text: "ok".into() },
        system: "frozen {{HARNESS_CURRENT_DATE}}".into(),
        ended_at: None,
    };
    session::save(&file, &state).unwrap();
    session::save(&file, &state).unwrap();
    assert_eq!(session::load(&file).unwrap(), Some(state));
    let names: Vec<_> = std::fs::read_dir(file.parent().unwrap()).unwrap().collect();
    assert_eq!(names.len(), 1);
}

/// `harness compact` (the bot's `!compact`): rewrites the stored session smaller and prints one
/// `compact_result` line; no session = `no_session`, exit 0; corrupt = exit 3; no flags = 2.
#[test]
fn compact_rewrites_the_session_and_reports_the_counts() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = dir_arg(tmp.path());
    let compact = |extra: &[&str]| {
        let mut args: Vec<String> = vec!["compact".into(), "--session-dir".into(), dir.clone()];
        args.extend(extra.iter().map(|a| a.to_string()));
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = cli::run_compact(&args, &mut out, &mut err);
        (
            code,
            String::from_utf8(out).unwrap(),
            String::from_utf8(err).unwrap(),
        )
    };
    let (code, out, _) = compact(&["--session-id", "s1"]);
    assert_eq!(code, EXIT_OK);
    let line: serde_json::Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(line["status"], "no_session");

    let mut messages = Vec::new();
    for i in 0..30 {
        messages.push(Message::User(format!("ask {i} {}", "word ".repeat(300))));
        messages.push(Message::Assistant {
            text: format!("answer {i} {}", "done ".repeat(300)),
            reasoning: String::new(),
            tool_calls: vec![],
        });
    }
    let file = tmp.path().join("s1.json");
    let state = RunState {
        messages,
        output: Output::Text { text: "ok".into() },
        system: String::new(),
        ended_at: None,
    };
    session::save(&file, &state).unwrap();
    let (code, out, err) = compact(&["--session-id", "s1"]);
    assert_eq!(code, EXIT_OK, "{err}");
    let line: serde_json::Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(line["type"], "compact_result");
    assert_eq!(line["status"], "compacted");
    let (before, after) = (
        line["tokens_before"].as_u64().unwrap(),
        line["tokens_after"].as_u64().unwrap(),
    );
    assert!(after < before, "{line}");
    let saved = session::load(&file).unwrap().unwrap();
    assert_eq!(
        saved.messages.len() as u64,
        line["messages_after"].as_u64().unwrap()
    );
    assert_eq!(line["event"]["trigger_reason"], "manual");
    let (code, out, _) = compact(&["--session-id", "s1"]);
    assert_eq!(code, EXIT_OK);
    assert!(
        out.contains("\"status\":\"compacted\"") || out.contains("\"status\":\"unchanged\""),
        "{out}"
    );

    std::fs::write(&file, "{").unwrap();
    assert_eq!(compact(&["--session-id", "s1"]).0, EXIT_SESSION_CORRUPT);
    assert_eq!(compact(&["--session-id", "../x"]).0, EXIT_USAGE);
    assert_eq!(compact(&[]).0, EXIT_USAGE);
}
