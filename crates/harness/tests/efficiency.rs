//! Tool-result processing at the `Dispatch::Done` hook (docs/efficiency.md#wiring): elide + stash,
//! Exact tools untouched, the master switch, fail-open, the efficiency line, `Config::from_env`.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use common::llm::Message;
use futures_util::future::BoxFuture;
use harness::compact::{self, Budgets};
use harness::efficiency::{self, Config, ReadLedger};
use harness::events::Event;
use harness::log::Level;
use harness::run::LlmRunner;
use harness::session::RunState;
use harness::tools::edit::{StrReplace, WriteFile};
use harness::tools::files::{ReadFiles, count_tokens};
use harness::tools::{Tool, ToolCtx, ToolError};
use serde_json::{Value, json};

use crate::agent_loop::{TestHost, connect_to, efficiency_lines, serve, text_reply};
use crate::policy_guard::{calls_reply, run_as, tool_output};

/// 3000 distinct build lines with one error line in the middle: far above 4000 tokens.
fn big_log() -> String {
    (0..3000)
        .map(|i| match i {
            1500 => "error[E0308]: mismatched types\n".to_owned(),
            _ => format!("compile step {i:04} ok artifact-{i:04}.rlib\n"),
        })
        .collect()
}

/// A tool of a given name that returns `text`.
struct Canned(&'static str, String);

impl Tool for Canned {
    fn def(&self) -> common::llm::ToolDef {
        common::llm::ToolDef {
            name: self.0.into(),
            description: Some("Canned output.".into()),
            parameters: json!({"type": "object", "properties": {"command": {"type": "string"}}, "additionalProperties": false}),
        }
    }

    fn call<'a>(
        &'a self,
        _input: Value,
        _ctx: &'a ToolCtx,
    ) -> BoxFuture<'a, Result<String, ToolError>> {
        Box::pin(async move { Ok(self.1.clone()) })
    }
}

struct Rig {
    _tmp: tempfile::TempDir,
    cwd: PathBuf,
    session: PathBuf,
}

fn rig() -> Rig {
    let tmp = tempfile::tempdir().unwrap();
    let (cwd, session) = (tmp.path().join("repo"), tmp.path().join("session"));
    std::fs::create_dir_all(&cwd).unwrap();
    std::fs::create_dir_all(&session).unwrap();
    Rig {
        _tmp: tmp,
        cwd,
        session,
    }
}

/// One tool call `c1` then the final answer; returns the state and host of the turn.
async fn one_call(
    rig: &Rig,
    tools: Vec<Box<dyn Tool>>,
    cfg: Option<Config>,
    tool: &str,
    input: Value,
) -> (RunState, TestHost) {
    let (base, _) = serve(vec![
        calls_reply(&[("c1", tool, input)]),
        text_reply("done"),
    ])
    .await;
    let mut runner = LlmRunner::new(
        connect_to(&base),
        tools,
        Box::new(|_: &Path, _: &str| "You are a test agent.".into()),
    );
    if let Some(cfg) = cfg {
        runner.efficiency = cfg;
    }
    run_as(&mut runner, "base3", &rig.cwd, &rig.session).await
}

fn result_event(host: &TestHost) -> String {
    host.events
        .iter()
        .find_map(|e| match e {
            Event::ToolResult { output, .. } => Some(output.clone()),
            _ => None,
        })
        .expect("a tool_result event")
}

/// The stash path the marker names (`full output: <path>.log;`).
fn marker_path(text: &str) -> String {
    let start = text.find("full output: ").expect("a stash marker") + "full output: ".len();
    let end = start + text[start..].find(".log").expect("a .log path") + ".log".len();
    text[start..end].to_owned()
}

#[tokio::test]
async fn a_big_exec_result_is_elided_stashed_byte_for_byte_and_readable() {
    let rig = rig();
    let raw = big_log();
    let tools: Vec<Box<dyn Tool>> = vec![Box::new(Canned("run_terminal_command", raw.clone()))];
    let (state, host) = one_call(
        &rig,
        tools,
        None,
        "run_terminal_command",
        json!({"command": "cargo build"}),
    )
    .await;
    let sent = tool_output(&state, "c1");
    // The event and the history entry hold the same text: what the model sees.
    assert_eq!(result_event(&host), sent);
    assert!(
        sent.contains("[elided "),
        "{}",
        &sent[..sent.len().min(300)]
    );
    assert!(
        sent.contains("error[E0308]: mismatched types"),
        "needle kept"
    );
    assert!(
        sent.len() < raw.len() / 10,
        "{} vs {}",
        sent.len(),
        raw.len()
    );

    let path = marker_path(&sent);
    assert!(!path.contains('\\'), "forward slashes: {path}");
    assert!(Path::new(&path).is_absolute(), "{path}");
    assert!(
        path.starts_with(
            &efficiency::stash_dir(&rig.session)
                .to_string_lossy()
                .replace('\\', "/")
        ),
        "{path}"
    );
    assert_eq!(
        std::fs::read(&path).unwrap(),
        raw.as_bytes(),
        "stash == raw"
    );

    // The model reads it back with read_files, absolute path + window.
    let ctx = ToolCtx {
        cwd: rig.cwd.clone(),
        session_dir: rig.session.clone(),
        read_allow: Vec::new(),
        read_allow_all: false,
    };
    let out = ReadFiles
        .call(
            json!({"paths": [{"path": path, "offset": 1001, "limit": 2}]}),
            &ctx,
        )
        .await
        .unwrap();
    assert!(
        out.contains("compile step 1000 ok artifact-1000.rlib"),
        "{out}"
    );
    assert!(out.contains("compile step 1001 ok"), "{out}");
    assert!(!out.contains("compile step 1002"), "{out}");

    // The efficiency line: class, real numbers, stages, stashed.
    let lines = efficiency_lines(&host);
    assert_eq!(lines.len(), 1, "{:?}", host.lines);
    let line = &lines[0];
    assert_eq!(line["tool"], "run_terminal_command");
    assert_eq!(line["class"], "exec");
    assert_eq!(line["raw"], count_tokens(&raw));
    assert_eq!(line["sent"], count_tokens(&sent));
    assert!(line["sent"].as_u64() < line["raw"].as_u64(), "{line}");
    assert_eq!(line["stages"], json!(["elide"]));
    assert_eq!(line["stashed"], true);
    assert!(
        host.lines.iter().any(|l| l.starts_with(
            r#"SAENGHARNESS_EFFICIENCY {"tool":"run_terminal_command","class":"exec","raw":"#
        )),
        "key order: {:?}",
        host.lines
    );
}

#[tokio::test]
async fn a_stash_path_is_readable_by_a_coder_role_and_a_child_uses_the_thread_dir() {
    let rig = rig();
    let ctx = ToolCtx {
        cwd: rig.cwd.clone(),
        session_dir: rig.session.clone(),
        read_allow: Vec::new(),
        read_allow_all: false,
    };
    let file = efficiency::stash_dir(&rig.session).join("abc.log");
    let path = file.to_string_lossy().replace('\\', "/");
    for role in [common::policy::Role::Coder, common::policy::Role::Scout] {
        assert_eq!(
            harness::policy_guard::read_refusal(role, &ctx, &path),
            None,
            "{role:?}"
        );
    }
    // `<thread>/agents/<name>` stashes in `<thread>/stash`: `agents/` is agent state.
    let child = rig.session.join("agents").join("c1");
    assert_eq!(
        efficiency::stash_dir(&child),
        efficiency::stash_dir(&rig.session)
    );
}

#[tokio::test]
async fn exact_class_results_above_the_threshold_are_unchanged_byte_for_byte() {
    let rig = rig();
    let text = big_log();
    std::fs::write(rig.cwd.join("big.log"), &text).unwrap();
    std::fs::write(rig.cwd.join("a.txt"), "one\ntwo\n").unwrap();
    let tight = Config {
        compact: common::efficiency::Config {
            elide_tokens: 1,
            ..Default::default()
        },
        ..Config::default()
    };
    let ctx = ToolCtx {
        cwd: rig.cwd.clone(),
        session_dir: rig.session.clone(),
        read_allow: Vec::new(),
        read_allow_all: true,
    };
    // read_files: the same call made directly is the expected text.
    let input = json!({"paths": ["big.log"]});
    let direct = ReadFiles.call(input.clone(), &ctx).await.unwrap();
    assert!(count_tokens(&direct) > 4000);
    let tools: Vec<Box<dyn Tool>> = vec![Box::new(ReadFiles)];
    let (state, host) = one_call(&rig, tools, None, "read_files", input.clone()).await;
    assert_eq!(tool_output(&state, "c1"), direct);
    assert_eq!(result_event(&host), direct);
    let tools: Vec<Box<dyn Tool>> = vec![Box::new(ReadFiles)];
    let (state, host) = one_call(&rig, tools, Some(tight.clone()), "read_files", input).await;
    assert_eq!(tool_output(&state, "c1"), direct, "threshold 1 tokens");
    let line = &efficiency_lines(&host)[0];
    assert_eq!(line["class"], "exact");
    assert_eq!((&line["raw"], &line["sent"]), (&line["raw"], &line["raw"]));
    assert_eq!(line["stages"], json!([]));
    assert_eq!(line["stashed"], false);
    assert!(
        !efficiency::stash_dir(&rig.session).exists(),
        "nothing stashed"
    );

    // str_replace (its output is small: a 1-token threshold makes it "above").
    let edit = json!({"path": "a.txt", "replacements": [{"oldString": "one", "newString": "uno"}]});
    let direct = StrReplace.call(edit.clone(), &ctx).await.unwrap();
    std::fs::write(rig.cwd.join("a.txt"), "one\ntwo\n").unwrap();
    let tools: Vec<Box<dyn Tool>> = vec![Box::new(StrReplace)];
    let (state, _) = one_call(&rig, tools, Some(tight), "str_replace", edit).await;
    assert_eq!(tool_output(&state, "c1"), direct);
}

#[tokio::test]
async fn disabled_leaves_every_output_byte_identical_with_raw_equal_sent() {
    let rig = rig();
    let ansi = format!("\x1b[31mred\x1b[0m  \n\n\n\n\nok\n{}", big_log());
    let tools: Vec<Box<dyn Tool>> = vec![Box::new(Canned("run_terminal_command", ansi.clone()))];
    let off = Config {
        enabled: false,
        ..Config::default()
    };
    let (state, host) = one_call(&rig, tools, Some(off), "run_terminal_command", json!({})).await;
    assert_eq!(tool_output(&state, "c1"), ansi);
    assert_eq!(result_event(&host), ansi);
    let line = &efficiency_lines(&host)[0];
    assert_eq!(line["raw"], line["sent"]);
    assert_eq!(line["raw"], count_tokens(&ansi));
    assert_eq!(line["class"], "exec");
    assert_eq!(line["stages"], json!([]));
    assert_eq!(line["stashed"], false);
    assert!(!efficiency::stash_dir(&rig.session).exists());
}

#[tokio::test]
async fn a_small_exec_result_reports_the_normalize_stage_and_is_not_stashed() {
    let rig = rig();
    let tools: Vec<Box<dyn Tool>> = vec![Box::new(Canned(
        "run_terminal_command",
        "\x1b[31mred\x1b[0m  \nok\n".into(),
    ))];
    let (state, host) = one_call(&rig, tools, None, "run_terminal_command", json!({})).await;
    assert_eq!(tool_output(&state, "c1"), "red\nok\n");
    let line = &efficiency_lines(&host)[0];
    assert_eq!(line["stages"], json!(["normalize"]));
    assert_eq!(line["stashed"], false);
    assert!(line["sent"].as_u64() <= line["raw"].as_u64(), "{line}");
}

/// Quote of the failure this pins: without the fallback the marker names `stash/<hash>.log`, a
/// file that was never written.
#[tokio::test]
async fn a_stash_write_failure_sends_the_original_output_and_logs_an_error() {
    let rig = rig();
    // `<session>/stash` is a file: create_dir_all fails.
    std::fs::write(rig.session.join("stash"), "not a dir").unwrap();
    let raw = big_log();
    let tools: Vec<Box<dyn Tool>> = vec![Box::new(Canned("run_terminal_command", raw.clone()))];
    let (state, host) = one_call(&rig, tools, None, "run_terminal_command", json!({})).await;
    assert_eq!(tool_output(&state, "c1"), raw);
    assert_eq!(result_event(&host), raw);
    assert!(
        host.lines.iter().any(|l| l.contains("[harness:error]")
            && l.contains("op=efficiency.stash")
            && l.contains("path=")),
        "{:?}",
        host.lines
            .iter()
            .map(|l| &l[..l.len().min(160)])
            .collect::<Vec<_>>()
    );
    let line = &efficiency_lines(&host)[0];
    assert_eq!(line["raw"], line["sent"]);
    assert_eq!(line["stashed"], false);
}

#[test]
fn a_panic_in_the_pipeline_falls_back_to_the_original_output() {
    let dir = tempfile::tempdir().unwrap();
    let raw = big_log();
    // The first count (raw) works; the pipeline's own counts panic.
    let calls = Cell::new(0);
    let tokens = |t: &str| {
        calls.set(calls.get() + 1);
        assert!(calls.get() == 1, "boom");
        count_tokens(t)
    };
    let mut logged: Vec<(Level, String)> = Vec::new();
    let done = efficiency::process(
        &Config::default(),
        "run_terminal_command",
        &json!({}),
        raw.clone(),
        dir.path(),
        &tokens,
        &mut |level, text| logged.push((level, text)),
    );
    assert_eq!(done.text, raw);
    assert_eq!(done.raw, done.sent);
    assert!(!done.stashed && done.stages.is_empty());
    assert!(!dir.path().join("stash").exists());
    let error = logged
        .iter()
        .find(|(l, _)| *l == Level::Error)
        .expect("an ERROR log");
    assert!(
        error
            .1
            .starts_with("op=efficiency.fallback tool=run_terminal_command err="),
        "{}",
        error.1
    );
}

#[test]
fn an_unknown_server_tool_gets_normalize_only_and_a_kept_stage_is_logged_at_debug() {
    let dir = tempfile::tempdir().unwrap();
    let raw = format!("\x1b[1mhead\x1b[0m\n{}", big_log());
    let mut logged: Vec<(Level, String)> = Vec::new();
    let done = efficiency::process(
        &Config::default(),
        "newserver__dump_logs",
        &json!({}),
        raw.clone(),
        dir.path(),
        &count_tokens,
        &mut |level, text| logged.push((level, text)),
    );
    assert_eq!(efficiency::class_name(done.class), "other");
    assert!(done.text.starts_with("head\n") && !done.text.contains("[elided"));
    assert_eq!(done.stages, ["normalize"]);
    assert!(!done.stashed && !dir.path().join("stash").exists());
    assert_eq!(logged.len(), 1);
    assert_eq!(logged[0].0, Level::Debug);
    assert!(
        logged[0]
            .1
            .starts_with("op=efficiency.stage tool=newserver__dump_logs stage=normalize before="),
        "{}",
        logged[0].1
    );
}

#[test]
fn config_defaults_and_bad_values() {
    let none = |_: &str| None;
    let (cfg, warnings) = Config::parse(&none);
    assert_eq!(cfg, Config::default());
    assert!(warnings.is_empty());
    assert!(cfg.enabled && cfg.compact.normalize && cfg.compact.collapse);
    assert_eq!(
        (
            cfg.compact.elide_tokens,
            cfg.compact.head_lines,
            cfg.compact.tail_lines,
            cfg.compact.needle_lines
        ),
        (4000, 40, 30, 40)
    );

    let set = |k: &str| {
        Some(
            match k {
                efficiency::ENABLED_ENV => "0",
                efficiency::NORMALIZE_ENV => "false",
                efficiency::COLLAPSE_ENV => "1",
                efficiency::ELIDE_TOKENS_ENV => " 123 ",
                efficiency::ELIDE_HEAD_ENV => "7",
                efficiency::ELIDE_TAIL_ENV => "0",
                efficiency::ELIDE_NEEDLE_ENV => "9",
                _ => return None,
            }
            .to_owned(),
        )
    };
    let (cfg, warnings) = Config::parse(&set);
    assert!(warnings.is_empty(), "{warnings:?}");
    assert!(!cfg.enabled && !cfg.compact.normalize && cfg.compact.collapse);
    assert_eq!(
        (
            cfg.compact.elide_tokens,
            cfg.compact.head_lines,
            cfg.compact.tail_lines,
            cfg.compact.needle_lines
        ),
        (123, 7, 0, 9)
    );

    let bad = |k: &str| match k {
        efficiency::ENABLED_ENV | efficiency::ELIDE_TOKENS_ENV | efficiency::ELIDE_HEAD_ENV => {
            Some("lots".to_owned())
        }
        efficiency::ELIDE_TAIL_ENV => Some("-3".to_owned()),
        _ => None,
    };
    let (cfg, warnings) = Config::parse(&bad);
    assert_eq!(cfg, Config::default(), "a bad value reads as the default");
    assert_eq!(warnings.len(), 4, "{warnings:?}");
    assert!(
        warnings
            .iter()
            .all(|w| w.starts_with("op=efficiency.config key=SAENGHARNESS_EFFICIENCY_")),
        "{warnings:?}"
    );
    // The process env is unset in the test binary: from_env = the defaults.
    assert_eq!(Config::from_env(), Config::default());
}

/// The raw Message of a history entry is never rewritten after insertion (C1): two identical
/// calls give the same bytes.
#[tokio::test]
async fn the_same_result_gives_the_same_bytes_and_the_same_stash_file() {
    let rig = rig();
    let raw = big_log();
    let (base, _) = serve(vec![
        calls_reply(&[("c1", "run_terminal_command", json!({}))]),
        calls_reply(&[("c2", "run_terminal_command", json!({}))]),
        text_reply("done"),
    ])
    .await;
    let mut runner = LlmRunner::new(
        connect_to(&base),
        vec![Box::new(Canned("run_terminal_command", raw))],
        Box::new(|_: &Path, _: &str| "You are a test agent.".into()),
    );
    let (state, _) = run_as(&mut runner, "base3", &rig.cwd, &rig.session).await;
    assert_eq!(tool_output(&state, "c1"), tool_output(&state, "c2"));
    let stash = efficiency::stash_dir(&rig.session);
    assert_eq!(
        std::fs::read_dir(stash).unwrap().count(),
        1,
        "same hash, one file"
    );
    let tools = state
        .messages
        .iter()
        .filter(|m| matches!(m, Message::Tool { .. }))
        .count();
    assert_eq!(tools, 2);
}

// ---- P0.3 read dedup (docs/efficiency.md#read-dedup) ---------------------------------------

/// A tool that overwrites a file on disk: an external change, no write tool involved.
struct Rewrite(PathBuf, String);

impl Tool for Rewrite {
    fn def(&self) -> common::llm::ToolDef {
        common::llm::ToolDef {
            name: "external_change".into(),
            description: Some("Test-only.".into()),
            parameters: json!({"type": "object", "properties": {}, "additionalProperties": false}),
        }
    }

    fn call<'a>(
        &'a self,
        _input: Value,
        _ctx: &'a ToolCtx,
    ) -> BoxFuture<'a, Result<String, ToolError>> {
        Box::pin(async move {
            std::fs::write(&self.0, &self.1).unwrap();
            Ok("changed".into())
        })
    }
}

type Call = (&'static str, &'static str, Value);

/// One model step per entry (its calls), then the final answer.
async fn steps(
    rig: &Rig,
    tools: Vec<Box<dyn Tool>>,
    cfg: Option<Config>,
    calls: Vec<Vec<Call>>,
) -> (RunState, TestHost) {
    let mut replies: Vec<_> = calls.iter().map(|c| calls_reply(c)).collect();
    replies.push(text_reply("done"));
    let (base, _) = serve(replies).await;
    let mut runner = LlmRunner::new(
        connect_to(&base),
        tools,
        Box::new(|_: &Path, _: &str| "You are a test agent.".into()),
    );
    if let Some(cfg) = cfg {
        runner.efficiency = cfg;
    }
    run_as(&mut runner, "base3", &rig.cwd, &rig.session).await
}

fn file_tools() -> Vec<Box<dyn Tool>> {
    vec![
        Box::new(ReadFiles),
        Box::new(WriteFile),
        Box::new(StrReplace),
    ]
}

/// ~3000 chars: a stub is far smaller.
fn body(tag: &str) -> String {
    (0..100)
        .map(|i| format!("{tag} line {i:03} of the file\n"))
        .collect()
}

fn event_of(host: &TestHost, id: &str) -> String {
    host.events
        .iter()
        .find_map(|e| match e {
            Event::ToolResult {
                tool_call_id,
                output,
                ..
            } if tool_call_id == id => Some(output.clone()),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no event for {id}"))
}

fn content_of(output: &str, i: usize) -> String {
    let v: Value = serde_json::from_str(output).unwrap();
    v[i]["content"].as_str().unwrap().to_owned()
}

fn read(id: &'static str, input: Value) -> Call {
    (id, "read_files", input)
}

/// Quote of the failure this pins: without the ledger the second read returns the full text,
/// `content` starts `a line 000 of the file`, not `[unchanged since your read in tool call c1`.
#[tokio::test]
async fn a_second_identical_read_is_a_stub_naming_the_first_call() {
    let rig = rig();
    let text = body("a");
    std::fs::write(rig.cwd.join("a.txt"), &text).unwrap();
    let input = json!({"paths": ["a.txt"]});
    let (state, host) = steps(
        &rig,
        file_tools(),
        None,
        vec![
            vec![read("c1", input.clone())],
            vec![read("c2", input.clone())],
        ],
    )
    .await;
    assert_eq!(content_of(&tool_output(&state, "c1"), 0), text);
    let second = tool_output(&state, "c2");
    let stub = content_of(&second, 0);
    assert!(
        stub.starts_with("[unchanged since your read in tool call c1 (sha "),
        "{stub}"
    );
    assert!(
        stub.ends_with("Pass fresh: true to read it again]"),
        "{stub}"
    );
    let sha = harness::policy_guard::sha256_hex(text.as_bytes());
    assert!(stub.contains(&format!("(sha {});", &sha[..8])), "{stub}");
    let v: Value = serde_json::from_str(&second).unwrap();
    assert_eq!(v[0]["path"], "a.txt");
    assert_eq!(v[0]["referencedBy"], json!({}));
    // The event, the history entry and the efficiency line agree (C1).
    assert_eq!(event_of(&host, "c2"), second);
    let lines = efficiency_lines(&host);
    assert_eq!(lines[0]["stages"], json!([]), "a full read has no stage");
    assert_eq!(lines[0]["raw"], lines[0]["sent"]);
    assert_eq!(lines[1]["stages"], json!(["read_dedup"]));
    assert_eq!(lines[1]["class"], "exact");
    assert_eq!(lines[1]["sent"], count_tokens(&second));
    assert!(
        lines[1]["raw"].as_u64() > lines[1]["sent"].as_u64(),
        "{}",
        lines[1]
    );
    // The first message is untouched (C5).
    assert_eq!(event_of(&host, "c1"), tool_output(&state, "c1"));
}

/// The file is put back to its first bytes after the write (an external tool), so only `forget`
/// can make the next read full text.
#[tokio::test]
async fn a_write_or_edit_between_reads_gives_the_full_text() {
    let writes: [Call; 2] = [
        (
            "c2",
            "write_file",
            json!({"path": "a.txt", "content": "fresh start\n"}),
        ),
        (
            "c2",
            "str_replace",
            json!({"path": "./a.txt", "replacements": [{"oldString": "a line 000", "newString": "a LINE 000"}]}),
        ),
    ];
    for write in writes {
        let rig = rig();
        let text = body("a");
        std::fs::write(rig.cwd.join("a.txt"), &text).unwrap();
        let input = json!({"paths": ["a.txt"]});
        let name = write.1;
        let mut tools = file_tools();
        tools.push(Box::new(Rewrite(rig.cwd.join("a.txt"), text.clone())));
        let (state, _) = steps(
            &rig,
            tools,
            None,
            vec![
                vec![read("c1", input.clone())],
                vec![write],
                vec![("c3", "external_change", json!({}))],
                vec![read("c4", input.clone())],
            ],
        )
        .await;
        assert_eq!(content_of(&tool_output(&state, "c4"), 0), text, "{name}");
    }
}

#[tokio::test]
async fn an_external_change_between_reads_gives_the_full_new_text() {
    let rig = rig();
    std::fs::write(rig.cwd.join("a.txt"), body("a")).unwrap();
    let input = json!({"paths": ["a.txt"]});
    let new = body("changed");
    let mut tools = file_tools();
    tools.push(Box::new(Rewrite(rig.cwd.join("a.txt"), new.clone())));
    let (state, _) = steps(
        &rig,
        tools,
        None,
        vec![
            vec![read("c1", input.clone())],
            vec![("c2", "external_change", json!({}))],
            vec![read("c3", input.clone())],
        ],
    )
    .await;
    assert_eq!(content_of(&tool_output(&state, "c3"), 0), new);
}

/// Three 45,000-char files overrun the 100,000-char budget of one call: the third is cut.
#[tokio::test]
async fn a_truncated_read_is_never_stubbed_and_never_recorded() {
    let rig = rig();
    for name in ["a.txt", "b.txt", "c.txt"] {
        std::fs::write(
            rig.cwd.join(name),
            "xxxxxxxxx
"
            .repeat(4_500),
        )
        .unwrap();
    }
    let all = json!({"paths": ["a.txt", "b.txt", "c.txt"]});
    let (state, _) = steps(
        &rig,
        file_tools(),
        None,
        vec![
            vec![read("c1", all.clone())],
            vec![read("c2", all)],
            vec![read("c3", json!({"paths": ["c.txt"]}))],
        ],
    )
    .await;
    let (first, second) = (tool_output(&state, "c1"), tool_output(&state, "c2"));
    let cut = content_of(&first, 2);
    assert!(cut.contains("[FILE_TOO_LARGE]"), "{:.200}", cut);
    assert_eq!(
        content_of(&second, 2),
        cut,
        "the cut entry is sent whole again"
    );
    assert!(
        content_of(&second, 0).starts_with("[unchanged since"),
        "the whole entries still stub"
    );
    // Read alone, c.txt is whole: the cut text never became its record.
    assert!(!content_of(&tool_output(&state, "c3"), 0).starts_with("[unchanged since"));
}

#[tokio::test]
async fn fresh_true_and_read_dedup_off_give_the_full_text() {
    let off = Config {
        read_dedup: false,
        ..Config::default()
    };
    let all_off = Config {
        enabled: false,
        ..Config::default()
    };
    for (cfg, second) in [
        (None, json!({"paths": ["a.txt"], "fresh": true})),
        (Some(off), json!({"paths": ["a.txt"]})),
        (Some(all_off), json!({"paths": ["a.txt"]})),
    ] {
        let rig = rig();
        let text = body("a");
        std::fs::write(rig.cwd.join("a.txt"), &text).unwrap();
        let (state, host) = steps(
            &rig,
            file_tools(),
            cfg,
            vec![
                vec![read("c1", json!({"paths": ["a.txt"]}))],
                vec![read("c2", second.clone())],
            ],
        )
        .await;
        assert_eq!(content_of(&tool_output(&state, "c2"), 0), text, "{second}");
        assert_eq!(efficiency_lines(&host)[1]["stages"], json!([]));
    }
}

#[tokio::test]
async fn a_multi_file_read_stubs_only_the_unchanged_entry() {
    let rig = rig();
    let (a, b) = (body("a"), body("b"));
    std::fs::write(rig.cwd.join("a.txt"), &a).unwrap();
    std::fs::write(rig.cwd.join("b.txt"), &b).unwrap();
    let (state, host) = steps(
        &rig,
        file_tools(),
        None,
        vec![
            vec![read("c1", json!({"paths": ["a.txt"]}))],
            // A window that returns the same bytes as the whole read also matches.
            vec![read(
                "c2",
                json!({"paths": [{"path": "a.txt", "offset": 1, "limit": 500}, "b.txt"]}),
            )],
            vec![read("c3", json!({"paths": ["a.txt", "b.txt"]}))],
        ],
    )
    .await;
    let second = tool_output(&state, "c2");
    assert!(content_of(&second, 0).starts_with("[unchanged since your read in tool call c1 "));
    assert_eq!(content_of(&second, 1), b);
    // b.txt was delivered in full by c2; a.txt's record still points at c1.
    let third = tool_output(&state, "c3");
    assert!(
        content_of(&third, 0).contains("tool call c1 "),
        "{third:.200}"
    );
    assert!(
        content_of(&third, 1).contains("tool call c2 "),
        "{third:.200}"
    );
    assert_eq!(event_of(&host, "c3"), third);
}

/// Unit level: a compaction that removed or summarized the delivering message disables the stub;
/// a history that still holds it intact keeps it.
#[test]
fn a_compaction_of_the_delivering_message_disables_the_stub() {
    let cfg = Config::default();
    let message = json!([{"path": "a.txt", "content": body("a"), "referencedBy": {}}]).to_string();
    let call = common::llm::ToolCall {
        id: "c1".into(),
        name: "read_files".into(),
        arguments: "{}".into(),
    };
    let history = vec![
        Message::User("earlier".into()),
        Message::Assistant {
            text: String::new(),
            reasoning: String::new(),
            tool_calls: vec![call],
        },
        Message::Tool {
            tool_call_id: "c1".into(),
            content: message.clone(),
        },
        Message::User("do it".into()),
    ];
    let mut ledger = ReadLedger::default();
    ledger.record(&cfg, "c1", &message);
    let stub = |history: &[Message]| {
        ledger.stub(
            &cfg,
            &json!({}),
            &message,
            history,
            &count_tokens,
            &mut |_, _| {},
        )
    };
    assert!(stub(&history).is_some(), "intact message stubs");
    // Same id, different text (a rewritten message): no stub.
    let mut changed = history.clone();
    changed[2] = Message::Tool {
        tool_call_id: "c1".into(),
        content: format!("{message} "),
    };
    assert!(stub(&changed).is_none(), "changed message");
    // The real compaction with no verbatim tail drops the tool message.
    let compacted = compact::compact_messages(
        &history,
        Some(3),
        Budgets {
            verbatim_tail: 0,
            ..Budgets::default()
        },
    );
    assert!(
        !compacted
            .messages
            .iter()
            .any(|m| matches!(m, Message::Tool { .. })),
        "{:?}",
        compacted.messages
    );
    assert!(stub(&compacted.messages).is_none(), "compacted away");
    assert!(stub(&[]).is_none(), "empty history");
}

/// Not a file list (error text, a status entry, a non-array): left untouched, never recorded.
#[test]
fn a_result_that_is_not_a_file_list_is_never_stubbed() {
    let cfg = Config::default();
    let mut ledger = ReadLedger::default();
    for out in [
        "Error: tool `read_files` crashed: boom",
        r#"{"path":"a.txt"}"#,
        "[1,2]",
        r#"[{"path":"a.txt","content":"[FILE_DOES_NOT_EXIST]","referencedBy":{}}]"#,
    ] {
        ledger.record(&cfg, "c1", out);
        let h = vec![Message::Tool {
            tool_call_id: "c1".into(),
            content: out.into(),
        }];
        let got = ledger.stub(&cfg, &json!({}), out, &h, &count_tokens, &mut |_, _| {});
        assert!(got.is_none(), "{out}");
    }
}

#[test]
fn read_dedup_config_defaults_on_and_reads_its_env() {
    assert!(Config::default().read_dedup);
    let get =
        |v: &'static str| move |k: &str| (k == efficiency::READ_DEDUP_ENV).then(|| v.to_owned());
    assert!(!Config::parse(&get("0")).0.read_dedup);
    assert!(Config::parse(&get("true")).0.read_dedup);
    let (cfg, warnings) = Config::parse(&get("maybe"));
    assert!(cfg.read_dedup && warnings.len() == 1, "{warnings:?}");
}

// ---- P0.6 loop guard (docs/efficiency.md#loop-guard) ----------------------------------------

/// Counts its runs; the result is `reply`, or the next scripted `exitCode` result when `codes` has
/// one (the shape `run_terminal_command` returns).
struct Probe {
    name: &'static str,
    runs: Arc<AtomicUsize>,
    codes: Vec<i64>,
    reply: &'static str,
}

impl Tool for Probe {
    fn def(&self) -> common::llm::ToolDef {
        common::llm::ToolDef {
            name: self.name.into(),
            description: Some("Counts its runs.".into()),
            parameters: json!({"type": "object"}),
        }
    }

    fn call<'a>(
        &'a self,
        input: Value,
        _ctx: &'a ToolCtx,
    ) -> BoxFuture<'a, Result<String, ToolError>> {
        Box::pin(async move {
            let n = self.runs.fetch_add(1, Ordering::SeqCst);
            Ok(match self.codes.get(n) {
                Some(code) => {
                    json!({"command": input["command"], "stdout": "", "exitCode": code}).to_string()
                }
                None => self.reply.into(),
            })
        })
    }
}

fn probe(name: &'static str, codes: &[i64]) -> (Box<dyn Tool>, Arc<AtomicUsize>) {
    let runs = Arc::new(AtomicUsize::new(0));
    let tool = Probe {
        name,
        runs: runs.clone(),
        codes: codes.to_vec(),
        reply: "ok",
    };
    (Box::new(tool), runs)
}

/// The `<system>` notes of a run, in history order.
fn system_notes(state: &RunState) -> Vec<String> {
    state
        .messages
        .iter()
        .filter_map(|m| match m {
            Message::User(text) if text.starts_with("<system>") => Some(text.clone()),
            _ => None,
        })
        .collect()
}

/// One call per step.
fn one_per_step(calls: Vec<Call>) -> Vec<Vec<Call>> {
    calls.into_iter().map(|c| vec![c]).collect()
}

const IDS: [&str; 10] = ["c1", "c2", "c3", "c4", "c5", "c6", "c7", "c8", "c9", "c10"];

/// `n` calls of `name` with the same input.
fn same(name: &'static str, input: Value, n: usize) -> Vec<Call> {
    IDS[..n]
        .iter()
        .map(|id| (*id, name, input.clone()))
        .collect()
}

/// Quote of the failure this pins: without the guard all 9 calls run (`runs` is 9, not 7) and
/// `c8` is `ok`, not `[NOT_RUN] {"status":"loop_stopped"...`. The key order alternates, so the
/// identity must be canonical; the calls span steps and one step.
#[tokio::test]
async fn the_4th_identical_call_gets_a_note_and_the_8th_is_refused() {
    let rig = rig();
    let (tool, runs) = probe("probe", &[]);
    let call = |i: usize| {
        let input = if i.is_multiple_of(2) {
            json!({"n": 1, "m": 2})
        } else {
            json!({"m": 2, "n": 1})
        };
        (IDS[i], "probe", input)
    };
    let plan = vec![
        vec![call(0), call(1), call(2)],
        vec![call(3), call(4)],
        vec![call(5)],
        vec![call(6)],
        vec![call(7), call(8)],
    ];
    let (state, host) = steps(&rig, vec![tool], None, plan).await;
    assert_eq!(runs.load(Ordering::SeqCst), 7, "calls 8 and 9 do not run");
    for id in &IDS[..7] {
        assert_eq!(tool_output(&state, id), "ok");
    }
    for id in &IDS[7..9] {
        let out = tool_output(&state, id);
        assert!(
            out.starts_with(r#"[NOT_RUN] {"status":"loop_stopped","cause":"#),
            "{out}"
        );
        assert_eq!(event_of(&host, id), out);
    }
    // Runs 4..=7 each add a note, after the step's results; a refusal adds none.
    let notes = system_notes(&state);
    assert_eq!(notes.len(), 4, "{notes:?}");
    assert!(
        notes[0].contains("called probe with the same arguments 4 times in a row."),
        "{}",
        notes[0]
    );
    assert!(notes[3].contains("7 times"), "{}", notes[3]);
    let c5 = state
        .messages
        .iter()
        .position(|m| matches!(m, Message::Tool { tool_call_id, .. } if tool_call_id == "c5"))
        .unwrap();
    assert!(
        matches!(&state.messages[c5 + 1], Message::User(t) if t.contains(" 4 times")),
        "the note follows the step's results: {:?}",
        state.messages[c5 + 1]
    );
    // A refused call prints no efficiency line.
    assert_eq!(efficiency_lines(&host).len(), 7);
}

#[tokio::test]
async fn a_different_argument_or_a_successful_edit_restarts_the_count() {
    let rig = rig();
    std::fs::write(rig.cwd.join("a.txt"), "one\n").unwrap();
    let (tool, runs) = probe("probe", &[]);
    let p = |id: &'static str, n: i64| (id, "probe", json!({"n": n}));
    let edit = (
        "e1",
        "str_replace",
        json!({"path": "a.txt", "replacements": [{"oldString": "one", "newString": "two"}]}),
    );
    let calls = vec![
        p("c1", 1),
        p("c2", 1),
        p("c3", 1),
        p("c4", 2),
        p("c5", 1),
        p("c6", 1),
        p("c7", 1),
        edit,
        p("c8", 1),
        p("c9", 1),
        p("c10", 1),
    ];
    let mut tools = file_tools();
    tools.push(tool);
    let (state, _) = steps(&rig, tools, None, one_per_step(calls)).await;
    assert_eq!(runs.load(Ordering::SeqCst), 10, "nothing was refused");
    assert_eq!(content_of_edit(&state), "ok");
    assert!(
        system_notes(&state).is_empty(),
        "{:?}",
        system_notes(&state)
    );
}

/// The edit really ran (its result is not an error).
fn content_of_edit(state: &RunState) -> &'static str {
    if tool_output(state, "e1").contains("errorMessage") {
        "edit failed"
    } else {
        "ok"
    }
}

#[tokio::test]
async fn loop_warn_zero_or_enabled_false_turns_the_guard_off() {
    let off = Config {
        loop_warn: 0,
        ..Config::default()
    };
    let disabled = Config {
        enabled: false,
        ..Config::default()
    };
    for cfg in [off, disabled] {
        let rig = rig();
        let (tool, runs) = probe("probe", &[]);
        let calls = same("probe", json!({"n": 1}), 9);
        let (state, _) = steps(&rig, vec![tool], Some(cfg), one_per_step(calls)).await;
        assert_eq!(runs.load(Ordering::SeqCst), 9);
        assert!(system_notes(&state).is_empty());
    }
}

#[tokio::test]
async fn loop_stop_zero_never_refuses_and_custom_thresholds_apply() {
    let rig1 = rig();
    let (tool, runs) = probe("probe", &[]);
    let cfg = Config {
        loop_warn: 2,
        loop_stop: 0,
        ..Config::default()
    };
    let calls = same("probe", json!({}), 9);
    let (state, _) = steps(&rig1, vec![tool], Some(cfg), one_per_step(calls)).await;
    assert_eq!(runs.load(Ordering::SeqCst), 9);
    assert_eq!(system_notes(&state).len(), 8, "runs 2..=9");
    let cfg = Config {
        loop_warn: 2,
        loop_stop: 3,
        ..Config::default()
    };
    let rig2 = rig();
    let (tool, runs) = probe("probe", &[]);
    let calls = same("probe", json!({}), 4);
    let (state, _) = steps(&rig2, vec![tool], Some(cfg), one_per_step(calls)).await;
    assert_eq!(runs.load(Ordering::SeqCst), 2);
    assert!(tool_output(&state, "c3").contains("loop_stopped"));
    assert!(tool_output(&state, "c4").contains("loop_stopped"));
}

/// Triage #29 #3: the `loop_stopped` cause names the first non-empty line of the repeated call's
/// last result; a refused call keeps the line it had.
#[tokio::test]
async fn a_loop_stop_refusal_carries_the_last_result_first_line() {
    let rig = rig();
    let runs = Arc::new(AtomicUsize::new(0));
    let tool = Probe {
        name: "probe",
        runs: runs.clone(),
        codes: Vec::new(),
        reply: "\n  first line of the result  \nsecond line\n",
    };
    let cfg = Config {
        loop_warn: 2,
        loop_stop: 3,
        ..Config::default()
    };
    let calls = same("probe", json!({}), 4);
    let (state, _) = steps(&rig, vec![Box::new(tool)], Some(cfg), one_per_step(calls)).await;
    assert_eq!(runs.load(Ordering::SeqCst), 2);
    let out = tool_output(&state, "c3");
    assert!(
        out.contains("; last result: first line of the result\""),
        "{out}"
    );
    let refused_again = tool_output(&state, "c4");
    assert!(
        refused_again.contains("; last result: first line of the result\""),
        "a refused call keeps the line: {refused_again}"
    );
}

/// Triage #29 review: the cause's first line is capped at 200 chars, on a char boundary (a Thai
/// line of 250 chars: chars 1..=200 kept, the 201st not).
#[test]
fn a_loop_stop_cause_caps_the_last_result_line_at_200_chars() {
    let cfg = Config {
        loop_warn: 1,
        loop_stop: 2,
        ..Config::default()
    };
    let mut guard = efficiency::LoopGuard::default();
    let mut emit = |_: Level, _: String| {};
    let line = format!("{}{}", "ก".repeat(200), "X".repeat(50));
    guard.after(&cfg, "probe", &json!({}), &line, &mut emit);
    let refused = (0..2).find_map(|_| match guard.before(&cfg, "probe", "{}", &mut emit) {
        efficiency::Before::Refuse(out) => Some(out),
        efficiency::Before::Run(_) => None,
    });
    let out = refused.expect("the 2nd identical call is refused");
    let body = out
        .strip_prefix("[NOT_RUN] ")
        .unwrap_or_else(|| panic!("{out}"));
    let cause = serde_json::from_str::<Value>(body).unwrap()["cause"].clone();
    assert_eq!(
        cause,
        json!(format!(
            "probe was called with the same arguments 2 times in a row; last result: {}…",
            "ก".repeat(200)
        )),
        "{out}"
    );
}

/// The real terminal tool's marker (`exitCode`): the same command failing with otherwise
/// different arguments each time (`timeout_seconds`), so only the retry guard can fire.
#[tokio::test]
async fn the_same_command_failing_gets_a_note_at_3_and_is_refused_at_5() {
    let rig = rig();
    let calls: Vec<Call> = IDS[..6]
        .iter()
        .enumerate()
        .map(|(i, id)| {
            (
                *id,
                "run_terminal_command",
                json!({"command": "exit 3", "timeout_seconds": 10 + i}),
            )
        })
        .collect();
    let tools: Vec<Box<dyn Tool>> = vec![Box::new(harness::tools::terminal::RunTerminalCommand)];
    let (state, host) = steps(&rig, tools, None, one_per_step(calls)).await;
    for id in &IDS[..4] {
        assert!(tool_output(&state, id).contains(r#""exitCode":3"#), "{id}");
    }
    for id in &IDS[4..6] {
        let out = tool_output(&state, id);
        assert!(
            out.starts_with(r#"[NOT_RUN] {"status":"retry_stopped","cause":"#),
            "{out}"
        );
    }
    let notes = system_notes(&state);
    assert_eq!(
        notes.len(),
        2,
        "after the 3rd and the 4th failure: {notes:?}"
    );
    assert!(notes[0].contains("failed 3 times in a row"), "{}", notes[0]);
    assert!(notes[1].contains("failed 4 times in a row"), "{}", notes[1]);
    assert_eq!(efficiency_lines(&host).len(), 4);
}

#[tokio::test]
async fn a_success_or_a_good_edit_resets_the_failure_streak_but_a_failed_edit_does_not() {
    let cmd = |id: &'static str, n: i64| {
        (
            id,
            "run_terminal_command",
            json!({"command": "make", "n": n}),
        )
    };
    // fail, fail, success, fail, fail: the streak never reaches 3.
    let rig1 = rig();
    let (tool, runs) = probe("run_terminal_command", &[1, 1, 0, 1, 1]);
    let calls = (1..=5).map(|i| cmd(IDS[i - 1], i as i64)).collect();
    let (state, _) = steps(&rig1, vec![tool], None, one_per_step(calls)).await;
    assert_eq!(runs.load(Ordering::SeqCst), 5);
    assert!(
        system_notes(&state).is_empty(),
        "{:?}",
        system_notes(&state)
    );

    let edit = |id: &'static str, old: &str| {
        (
            id,
            "str_replace",
            json!({"path": "a.txt", "replacements": [{"oldString": old, "newString": "x"}]}),
        )
    };
    // fail, fail, GOOD edit, fail, fail: reset, no note.
    let rig2 = rig();
    std::fs::write(rig2.cwd.join("a.txt"), "one\n").unwrap();
    let (tool, _) = probe("run_terminal_command", &[1, 1, 1, 1]);
    let mut tools = file_tools();
    tools.push(tool);
    let calls = vec![
        cmd("c1", 1),
        cmd("c2", 2),
        edit("e1", "one"),
        cmd("c3", 3),
        cmd("c4", 4),
    ];
    let (state, _) = steps(&rig2, tools, None, one_per_step(calls)).await;
    assert!(!tool_output(&state, "e1").contains("errorMessage"));
    assert!(
        system_notes(&state).is_empty(),
        "{:?}",
        system_notes(&state)
    );

    // fail, fail, FAILED edit (text not found), fail: no reset, the 3rd failure notes.
    let rig3 = rig();
    std::fs::write(rig3.cwd.join("a.txt"), "one\n").unwrap();
    let (tool, _) = probe("run_terminal_command", &[1, 1, 1]);
    let mut tools = file_tools();
    tools.push(tool);
    let calls = vec![
        cmd("c1", 1),
        cmd("c2", 2),
        edit("e1", "absent"),
        cmd("c3", 3),
    ];
    let (state, _) = steps(&rig3, tools, None, one_per_step(calls)).await;
    assert!(tool_output(&state, "e1").contains("errorMessage"));
    assert_eq!(system_notes(&state).len(), 1, "{:?}", system_notes(&state));
}

#[test]
fn loop_guard_config_defaults_and_env() {
    let cfg = Config::default();
    assert_eq!((cfg.loop_warn, cfg.loop_stop), (4, 8));
    let get = |k: &str| match k {
        efficiency::LOOP_WARN_ENV => Some("2".to_owned()),
        efficiency::LOOP_STOP_ENV => Some("0".to_owned()),
        _ => None,
    };
    let (cfg, warnings) = Config::parse(&get);
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!((cfg.loop_warn, cfg.loop_stop), (2, 0));
    let bad = |k: &str| (k == efficiency::LOOP_WARN_ENV).then(|| "-1".to_owned());
    let (cfg, warnings) = Config::parse(&bad);
    assert_eq!(cfg.loop_warn, 4);
    assert_eq!(warnings.len(), 1);
}

/// `write_todos` is judged only by its own ladder (recover at 3, stop at 6), even with tight
/// loop thresholds: no `loop_stopped` result, no loop note.
#[tokio::test]
async fn write_todos_repeats_follow_only_the_old_ladder() {
    let rig = rig();
    let cfg = Config {
        loop_warn: 2,
        loop_stop: 3,
        ..Config::default()
    };
    let todos = json!({"todos": [{"task": "x", "completed": false}]});
    let calls = same("write_todos", todos, 6);
    let tools: Vec<Box<dyn Tool>> = vec![Box::new(harness::tools::session_tools::WriteTodos)];
    let (state, host) = steps(&rig, tools, Some(cfg), one_per_step(calls)).await;
    for id in &IDS[..6] {
        assert!(!tool_output(&state, id).contains("loop_stopped"), "{id}");
    }
    assert!(matches!(
        state.output,
        harness::session::Output::Error { .. }
    ));
    let notes = system_notes(&state);
    assert!(
        notes.iter().all(|n| n.contains("write_todos")),
        "only the todo recovery notes: {notes:?}"
    );
    assert_eq!(efficiency_lines(&host).len(), 6);
}

/// A polling tool is identical by design (an orchestrator waiting on a long child calls
/// `task_output` with the same input again and again): never noted, never refused.
#[tokio::test]
async fn identical_task_output_polls_are_never_noted_or_refused() {
    let rig = rig();
    let (tool, runs) = probe(harness::tools::background::TASK_OUTPUT, &[]);
    let calls = same(
        harness::tools::background::TASK_OUTPUT,
        json!({"task_id": "bg-t-1", "wait_seconds": 600}),
        9,
    );
    let (state, _) = steps(&rig, vec![tool], None, one_per_step(calls)).await;
    assert_eq!(runs.load(Ordering::SeqCst), 9, "every poll runs");
    for id in &IDS[..9] {
        assert_eq!(tool_output(&state, id), "ok", "{id}");
    }
    assert!(
        system_notes(&state).is_empty(),
        "{:?}",
        system_notes(&state)
    );
}

/// Polled host bundles: `browser`, `computer_use` and the `computer__*` gateway repeat the same
/// input while a page or desktop settles; none is judged.
#[tokio::test]
async fn identical_browser_and_computer_polls_are_never_noted_or_refused() {
    for name in [
        "browser",
        "computer_use",
        "computer__call",
        "computer__find",
        "computer__schema",
    ] {
        let rig = rig();
        let (tool, runs) = probe(name, &[]);
        let calls = same(name, json!({"action": "capture"}), 9);
        let (state, _) = steps(&rig, vec![tool], None, one_per_step(calls)).await;
        assert_eq!(runs.load(Ordering::SeqCst), 9, "{name}: every poll runs");
        assert!(
            system_notes(&state).is_empty(),
            "{name}: {:?}",
            system_notes(&state)
        );
    }
}

/// Four failures of one command, a child's work in between (`between`), then the same command
/// again. Returns (runs of the command, its 5th result).
async fn verify_after(between: Box<dyn Tool>, between_name: &'static str) -> (usize, String) {
    let rig = rig();
    let (cmd, runs) = probe("run_terminal_command", &[1, 1, 1, 1, 1]);
    let verify = |id: &'static str| (id, "run_terminal_command", json!({"command": "verify"}));
    let calls = vec![
        verify("c1"),
        verify("c2"),
        verify("c3"),
        verify("c4"),
        ("m1", between_name, json!({})),
        verify("c5"),
    ];
    let (state, _) = steps(&rig, vec![cmd, between], None, one_per_step(calls)).await;
    (runs.load(Ordering::SeqCst), tool_output(&state, "c5"))
}

/// Quote of the failure this pins: without the reset the 5th `verify` is not run:
/// `[NOT_RUN] {"status":"retry_stopped",..}`, runs = 4 (not 5).
#[tokio::test]
async fn a_successful_delegation_resets_the_failure_streak() {
    for name in ["agent", "send_message", "merge_branch"] {
        let (tool, _) = probe(name, &[]);
        let (runs, fifth) = verify_after(tool, name).await;
        assert_eq!(runs, 5, "{name}: the 5th verify runs: {fifth}");
        assert!(fifth.contains(r#""exitCode":1"#), "{name}: {fifth}");
    }
}

/// A delegation that answers `{"errorMessage":..}` (the tools' error shape) changed nothing.
#[tokio::test]
async fn a_failed_delegation_does_not_reset_the_failure_streak() {
    for name in ["agent", "send_message", "merge_branch"] {
        let failed = Canned(name_static(name), json!({"errorMessage": "no"}).to_string());
        let (runs, fifth) = verify_after(Box::new(failed), name_static(name)).await;
        assert_eq!(runs, 4, "{name}: the 5th verify is refused");
        assert!(fifth.contains("retry_stopped"), "{name}: {fifth}");
    }
}

fn name_static(name: &str) -> &'static str {
    match name {
        "agent" => "agent",
        "send_message" => "send_message",
        _ => "merge_branch",
    }
}

/// The compact JSON a real exec result is: `{"command":..,"stdout":..,"exitCode":N}` in the key
/// order of `tools/terminal.rs` (`obj`), plus `stderr` when given.
fn real_result(command: &str, stdout: &str, stderr: Option<&str>, code: i64) -> String {
    let mut pairs = vec![("command", json!(command)), ("stdout", json!(stdout))];
    if let Some(e) = stderr {
        pairs.push(("stderr", json!(e)));
    }
    pairs.push(("exitCode", json!(code)));
    let body: Vec<String> = pairs
        .iter()
        .map(|(k, v)| format!("{}:{v}", json!(k)))
        .collect();
    format!("{{{}}}", body.join(","))
}

fn parsed(text: &str) -> serde_json::Map<String, Value> {
    match serde_json::from_str::<Value>(text).unwrap_or_else(|e| panic!("{e}: {text}")) {
        Value::Object(map) => map,
        other => panic!("not an object: {other}"),
    }
}

fn keys(text: &str) -> Vec<String> {
    parsed(text).keys().cloned().collect()
}

/// 3000 distinct lines, one `error[E0308]` in the middle, as the text of a `stdout` field.
fn real_big_stdout() -> String {
    big_log()
}

#[tokio::test]
async fn a_real_shape_exec_result_is_elided_inside_stdout_and_the_stash_holds_the_raw_lines() {
    let rig = rig();
    let raw_stdout = real_big_stdout();
    let raw = real_result("cargo build", &raw_stdout, None, 101);
    let tools: Vec<Box<dyn Tool>> = vec![Box::new(Canned("run_terminal_command", raw.clone()))];
    let (state, host) = one_call(
        &rig,
        tools,
        None,
        "run_terminal_command",
        json!({"command": "cargo build"}),
    )
    .await;
    let sent = tool_output(&state, "c1");
    assert_eq!(result_event(&host), sent);
    // Still the same JSON object: same keys in the same order, command and exitCode untouched.
    assert_eq!(keys(&sent), ["command", "stdout", "exitCode"], "{sent}");
    let map = parsed(&sent);
    assert_eq!(map["command"], "cargo build");
    assert_eq!(map["exitCode"], 101);
    assert!(
        sent.starts_with(r#"{"command":"cargo build","stdout":"#),
        "{sent}"
    );
    assert!(sent.ends_with(r#","exitCode":101}"#), "{sent}");
    let stdout = map["stdout"].as_str().expect("stdout string");
    assert!(
        stdout.contains("[elided "),
        "{}",
        &stdout[..stdout.len().min(300)]
    );
    assert!(
        stdout.contains("error[E0308]: mismatched types"),
        "needle kept"
    );
    assert!(
        sent.len() < raw.len() / 10,
        "{} vs {}",
        sent.len(),
        raw.len()
    );
    // The stash is the raw stdout text (real lines, not the JSON string), paged by line.
    let path = marker_path(stdout);
    assert!(Path::new(&path).is_absolute(), "{path}");
    assert_eq!(std::fs::read(&path).unwrap(), raw_stdout.as_bytes());
    let ctx = ToolCtx {
        cwd: rig.cwd.clone(),
        session_dir: rig.session.clone(),
        read_allow: Vec::new(),
        read_allow_all: false,
    };
    let page = ReadFiles
        .call(
            json!({"paths": [{"path": path, "offset": 1001, "limit": 2}]}),
            &ctx,
        )
        .await
        .unwrap();
    assert!(
        page.contains("compile step 1000 ok artifact-1000.rlib"),
        "{page}"
    );
    // raw / sent are token counts of the whole result string; stages and stashed are reported.
    let lines = efficiency_lines(&host);
    assert_eq!(lines.len(), 1, "{:?}", host.lines);
    assert_eq!(lines[0]["class"], "exec");
    assert_eq!(lines[0]["raw"], count_tokens(&raw));
    assert_eq!(lines[0]["sent"], count_tokens(&sent));
    assert_eq!(lines[0]["stages"], json!(["elide"]));
    assert_eq!(lines[0]["stashed"], true);
}

#[tokio::test]
async fn a_real_shape_stdout_with_ansi_escapes_is_stripped_inside_the_json() {
    let rig = rig();
    let stdout = "\u{1b}[31merror\u{1b}[0m: boom\n\u{1b}[32mok\u{1b}[0m done  \n";
    let raw = real_result("make", stdout, None, 2);
    assert!(
        raw.contains(r"\u001b[31m"),
        "the wire form is a JSON escape: {raw}"
    );
    let tools: Vec<Box<dyn Tool>> = vec![Box::new(Canned("run_terminal_command", raw.clone()))];
    let (state, host) = one_call(
        &rig,
        tools,
        None,
        "run_terminal_command",
        json!({"command": "make"}),
    )
    .await;
    let sent = tool_output(&state, "c1");
    assert_eq!(
        sent,
        r#"{"command":"make","stdout":"error: boom\nok done\n","exitCode":2}"#
    );
    assert_eq!(efficiency_lines(&host)[0]["stages"], json!(["normalize"]));
    assert_eq!(efficiency_lines(&host)[0]["stashed"], false);
}

#[tokio::test]
async fn a_small_clean_real_shape_result_is_byte_identical() {
    let rig = rig();
    let raw = real_result("echo hi", "hi\n", None, 0);
    let tools: Vec<Box<dyn Tool>> = vec![Box::new(Canned("run_terminal_command", raw.clone()))];
    let (state, host) = one_call(
        &rig,
        tools,
        None,
        "run_terminal_command",
        json!({"command": "echo hi"}),
    )
    .await;
    assert_eq!(tool_output(&state, "c1"), raw);
    let line = &efficiency_lines(&host)[0];
    assert_eq!(line["stages"], json!([]));
    assert_eq!(line["raw"], line["sent"]);
    assert_eq!(line["stashed"], false);
    // Non-ASCII text survives the parse and the write back.
    let raw = real_result(
        "echo",
        "\u{e2}\u{82}\u{ac} \u{e17}\u{e14}\u{e2a}\u{e2d}\u{e1a} \u{1f680}\n",
        None,
        0,
    );
    let tools: Vec<Box<dyn Tool>> = vec![Box::new(Canned("run_terminal_command", raw.clone()))];
    let (state, _) = one_call(
        &rig,
        tools,
        None,
        "run_terminal_command",
        json!({"command": "echo"}),
    )
    .await;
    assert_eq!(tool_output(&state, "c1"), raw);
}

#[tokio::test]
async fn a_code_search_stdout_gets_the_prefix_cut_inside_the_json() {
    let rig = rig();
    let mut stdout = String::from("Found 400 matches\n");
    for i in 0..400 {
        stdout.push_str(&format!(
            "src/module_{i:03}.rs:\n  Line {i}: let value_{i} = compute_something_long(&context, {i});\n"
        ));
    }
    let raw = format!(r#"{{"stdout":{}}}"#, json!(stdout));
    let tools: Vec<Box<dyn Tool>> = vec![Box::new(Canned("code_search", raw.clone()))];
    let (state, host) = one_call(
        &rig,
        tools,
        None,
        "code_search",
        json!({"command": "value"}),
    )
    .await;
    let sent = tool_output(&state, "c1");
    assert_eq!(keys(&sent), ["stdout"]);
    let cut = parsed(&sent)["stdout"].as_str().unwrap().to_owned();
    let lines: Vec<&str> = cut.lines().collect();
    assert_eq!(lines.len(), 71, "40 head + 30 tail lines, one marker");
    assert_eq!(lines[0], "Found 400 matches");
    assert!(
        lines[70].starts_with("[elided 731 lines, "),
        "{}",
        lines[70]
    );
    assert_eq!(std::fs::read(marker_path(&cut)).unwrap(), stdout.as_bytes());
    let line = &efficiency_lines(&host)[0];
    assert_eq!(line["class"], "search");
    assert_eq!(line["stages"], json!(["elide"]));
}

#[tokio::test]
async fn stderr_is_compacted_on_its_own_and_stdout_is_left_alone() {
    let rig = rig();
    let stderr = format!("\u{1b}[33mwarning\u{1b}[0m: {}\n", "x".repeat(40))
        + &"retrying connection\n".repeat(30);
    let raw = real_result("make", "all done\n", Some(&stderr), 0);
    let tools: Vec<Box<dyn Tool>> = vec![Box::new(Canned("run_terminal_command", raw.clone()))];
    let (state, host) = one_call(
        &rig,
        tools,
        None,
        "run_terminal_command",
        json!({"command": "make"}),
    )
    .await;
    let sent = tool_output(&state, "c1");
    assert_eq!(
        keys(&sent),
        ["command", "stdout", "stderr", "exitCode"],
        "{sent}"
    );
    let map = parsed(&sent);
    assert_eq!(map["stdout"], "all done\n");
    assert_eq!(map["exitCode"], 0);
    let err = map["stderr"].as_str().unwrap();
    assert!(!err.contains('\u{1b}'), "{err}");
    assert!(
        err.contains("retrying connection\n[x30 identical lines]\n"),
        "{err}"
    );
    assert_eq!(
        efficiency_lines(&host)[0]["stages"],
        json!(["normalize", "collapse"])
    );
}

#[tokio::test]
async fn a_lossy_filter_on_a_real_shape_result_reports_its_stage_and_stashes_the_raw_stdout() {
    let rig = rig();
    let mut stdout = String::from(
        "   Compiling demo v0.1.0 (/work/demo)\n    Finished `test` profile in 1.2s\n     Running unittests src/lib.rs (target/debug/deps/demo-1a2b)\n\nrunning 40 tests\n",
    );
    for i in 0..40 {
        stdout.push_str(&format!("test case_{i} ... ok\n"));
    }
    stdout.push_str("\ntest result: ok. 40 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.02s\n");
    let raw = real_result("cd /work/demo && cargo test", &stdout, None, 0);
    let tools: Vec<Box<dyn Tool>> = vec![Box::new(Canned("run_terminal_command", raw.clone()))];
    let (state, host) = one_call(
        &rig,
        tools,
        None,
        "run_terminal_command",
        json!({"command": "cd /work/demo && cargo test"}),
    )
    .await;
    let sent = tool_output(&state, "c1");
    let out = parsed(&sent)["stdout"].as_str().unwrap().to_owned();
    assert!(out.contains("test result: ok. 40 passed"), "{out}");
    assert!(!out.contains("case_7 ... ok"), "{out}");
    let marker = out.lines().last().unwrap();
    assert!(marker.starts_with("[filter cargo_test: "), "{marker}");
    assert_eq!(
        std::fs::read(marker_path(marker)).unwrap(),
        stdout.as_bytes()
    );
    let line = &efficiency_lines(&host)[0];
    assert_eq!(line["stages"], json!(["filter:cargo_test"]));
    assert_eq!(line["stashed"], true);
    assert!(line["sent"].as_u64() < line["raw"].as_u64(), "{line}");

    // `command_filters = false` through the harness config: no filter stage, the result is unchanged.
    let off = Config {
        compact: common::efficiency::Config {
            filters: false,
            ..Config::default().compact
        },
        ..Config::default()
    };
    let tools: Vec<Box<dyn Tool>> = vec![Box::new(Canned("run_terminal_command", raw.clone()))];
    let (state, host) = one_call(
        &rig,
        tools,
        Some(off),
        "run_terminal_command",
        json!({"command": "cargo test"}),
    )
    .await;
    assert_eq!(tool_output(&state, "c1"), raw);
    assert_eq!(efficiency_lines(&host)[0]["stages"], json!([]));
}

#[tokio::test]
async fn other_json_shapes_and_plain_text_keep_the_whole_text_path() {
    let rig = rig();
    // An error object without stdout and a JSON array are one string for the pipeline: untouched here.
    for raw in [
        r#"{"errorMessage":"boom"}"#.to_owned(),
        r#"["a","b"]"#.to_owned(),
        // `stdout` is not a string: no unwrap.
        r#"{"stdout":7,"exitCode":0}"#.to_owned(),
        // `stderr` alone is not unwrapped either (stdout is the anchor).
        r#"{"stderr":"x","exitCode":0}"#.to_owned(),
    ] {
        let tools: Vec<Box<dyn Tool>> = vec![Box::new(Canned("run_terminal_command", raw.clone()))];
        let (state, _) = one_call(
            &rig,
            tools,
            None,
            "run_terminal_command",
            json!({"command": "x"}),
        )
        .await;
        assert_eq!(tool_output(&state, "c1"), raw);
    }
    // Plain text above the threshold keeps today's path: the whole text is elided and stashed.
    let raw = big_log();
    let tools: Vec<Box<dyn Tool>> = vec![Box::new(Canned("run_terminal_command", raw.clone()))];
    let (state, host) = one_call(
        &rig,
        tools,
        None,
        "run_terminal_command",
        json!({"command": "x"}),
    )
    .await;
    assert!(tool_output(&state, "c1").contains("[elided "));
    assert_eq!(efficiency_lines(&host)[0]["stages"], json!(["elide"]));
}

/// The real tool, not a canned string: a command printing ANSI escapes and a repeated line goes
/// through `RunTerminalCommand`, so the JSON the tool really builds is what `process` unwraps.
#[tokio::test]
async fn the_real_terminal_tool_output_is_compacted_inside_stdout() {
    let rig = rig();
    let command = "printf '\\033[31mred\\033[0m\\n'; i=0; while [ $i -lt 40 ]; do echo same line again; i=$((i+1)); done";
    let tools: Vec<Box<dyn Tool>> = vec![Box::new(harness::tools::terminal::RunTerminalCommand)];
    let (state, host) = one_call(
        &rig,
        tools,
        None,
        "run_terminal_command",
        json!({"command": command}),
    )
    .await;
    let sent = tool_output(&state, "c1");
    let map = parsed(&sent);
    assert_eq!(map["exitCode"], 0, "{sent}");
    let stdout = map["stdout"].as_str().unwrap();
    assert!(!stdout.contains('\u{1b}'), "{stdout:?}");
    assert!(
        stdout.starts_with("red\nsame line again\n[x40 identical lines]"),
        "{stdout:?}"
    );
    let stages = &efficiency_lines(&host)[0]["stages"];
    // The tool already strips the ANSI escapes itself; the repeated line is what the pipeline folds.
    assert_eq!(*stages, json!(["collapse"]), "{sent}");
    assert!(
        efficiency_lines(&host)[0]["sent"].as_u64() < efficiency_lines(&host)[0]["raw"].as_u64()
    );
}

#[test]
fn command_filters_env_reads_as_a_flag() {
    assert!(Config::default().compact.filters);
    let off = |k: &str| (k == efficiency::COMMAND_FILTERS_ENV).then(|| "0".to_owned());
    let (cfg, warnings) = Config::parse(&off);
    assert!(warnings.is_empty(), "{warnings:?}");
    assert!(!cfg.compact.filters && cfg.compact.normalize && cfg.enabled);
    let on = |k: &str| (k == efficiency::COMMAND_FILTERS_ENV).then(|| "true".to_owned());
    assert!(Config::parse(&on).0.compact.filters);
    let bad = |k: &str| (k == efficiency::COMMAND_FILTERS_ENV).then(|| "maybe".to_owned());
    let (cfg, warnings) = Config::parse(&bad);
    assert!(cfg.compact.filters, "a bad value reads as the default");
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(
        warnings[0].starts_with("op=efficiency.config key=SAENGHARNESS_EFFICIENCY_COMMAND_FILTERS"),
        "{warnings:?}"
    );
}

/// A `run_terminal_command` result as `tools/terminal.rs` shapes it (`stdout` + `exitCode`).
fn terminal(stdout: &str, code: i64) -> String {
    json!({"command": "git commit", "stdout": stdout, "exitCode": code}).to_string()
}

/// One `run_terminal_command` call returning `output` for `command`; the turn's notes. The hint
/// reads main-only mode through `shell_guard::main_only()`, so a test that needs it on binds
/// `crate::main_only_seam()` (thread-local) instead of setting the process-wide env.
async fn terminal_notes(command: &str, output: String) -> Vec<String> {
    let rig = rig();
    let tool = Canned("run_terminal_command", output);
    let (state, _) = one_call(
        &rig,
        vec![Box::new(tool)],
        None,
        "run_terminal_command",
        json!({"command": command}),
    )
    .await;
    system_notes(&state)
}

/// D8 (docs/designs/main-only-repos.md): a failed `git commit` whose output names a protected
/// branch plus a hook/branch word gets one note naming `[orchestrator] main_only_repos`.
#[tokio::test]
async fn a_failed_git_commit_whose_hook_names_main_gets_the_main_only_hint() {
    let notes = terminal_notes(
        "git -C repo commit -m x",
        terminal("pre-commit: commits only on main allowed\n", 1),
    )
    .await;
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(
        notes[0].contains(
            "this repo's hook may accept commits only on main/master; the owner can add it to \
             [orchestrator] main_only_repos (docs/orchestrator.md#main-only-repos). A child \
             reports it as blocked."
        ),
        "{}",
        notes[0]
    );
}

/// D2: `main` inside a path or a longer word is not a protected branch, whatever else the output
/// says: neither gets a hint.
#[tokio::test]
async fn a_failed_commit_that_only_names_src_main_rs_gets_no_hint() {
    let notes = terminal_notes(
        "git commit -m x",
        terminal("error: src/main.rs: No such file or directory\n", 1),
    )
    .await;
    assert!(notes.is_empty(), "{notes:?}");
    let notes = terminal_notes(
        "git commit -m x",
        terminal("error: src/main.rs is not allowed to be committed\n", 1),
    )
    .await;
    assert!(notes.is_empty(), "a path is not a branch: {notes:?}");
    let notes = terminal_notes(
        "git commit -m x",
        terminal("error: the mainline branch is protected\n", 1),
    )
    .await;
    assert!(notes.is_empty(), "mainline is not main: {notes:?}");
}

/// The result echoes the command in its `command` key: a message that names `master` and `branch`
/// there is not output, so a plain failure gets no hint.
#[tokio::test]
async fn a_failed_commit_whose_message_names_master_gets_no_hint() {
    let command = "git commit -m 'fix master branch'";
    let out = json!({
        "command": command,
        "stdout": "",
        "stderr": "error: nothing to commit\n",
        "exitCode": 1
    })
    .to_string();
    let notes = terminal_notes(command, out).await;
    assert!(
        notes.is_empty(),
        "the echoed command is not output: {notes:?}"
    );
}

/// The failed `git commit` whose output names no protected branch, the successful run and the
/// non-commit command get no hint.
#[tokio::test]
async fn the_main_only_hint_needs_a_failed_git_commit_whose_output_names_main() {
    let other = terminal("error: pathspec 'x' did not match any file\n", 1);
    let notes = terminal_notes("git commit -m x", other).await;
    assert!(notes.is_empty(), "{notes:?}");
    let hook = terminal("pre-commit hook: commits only on main allowed\n", 0);
    let notes = terminal_notes("git commit -m x", hook).await;
    assert!(notes.is_empty(), "the command succeeded: {notes:?}");
    let hook = terminal("pre-commit hook: commits only on main allowed\n", 1);
    let notes = terminal_notes("git status", hook).await;
    assert!(notes.is_empty(), "not a commit: {notes:?}");
}

/// A repo already marked main-only gets no hint (the note names the fix it already applied).
#[tokio::test]
async fn a_main_only_repo_gets_no_hint() {
    let _mo = crate::main_only_seam();
    let notes = terminal_notes(
        "git commit -m x",
        terminal("pre-commit: commits only on main allowed\n", 1),
    )
    .await;
    assert!(notes.is_empty(), "{notes:?}");
}

/// The retry note still fires and the hint joins it in one note (the 3rd failures note).
#[tokio::test]
async fn the_retry_note_and_the_main_only_hint_join_in_one_note() {
    let rig = rig();
    let tool = Canned(
        "run_terminal_command",
        terminal("pre-commit: commits only on main allowed\n", 1),
    );
    let calls = same(
        "run_terminal_command",
        json!({"command": "git commit -m x"}),
        3,
    );
    let (state, _) = steps(&rig, vec![Box::new(tool)], None, one_per_step(calls)).await;
    let notes = system_notes(&state);
    assert_eq!(notes.len(), 3, "{notes:?}");
    assert!(notes[2].contains("failed 3 times in a row"), "{}", notes[2]);
    assert!(
        notes[2].contains(
            "[orchestrator] main_only_repos (docs/orchestrator.md#main-only-repos). A child \
             reports it as blocked."
        ),
        "{}",
        notes[2]
    );
}
