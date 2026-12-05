//! agy turn loop on top of the runner (`run_agy` cases):
//! argv/stdin per attempt, conversation id save/resume/forget, badge per attempt, stall verdicts
//! (deliver / retry one effort lower / fail), usage sum, the stall hook, one real spawn.

use bot::agy::run::{
    Attempt, StallHooks, Turn, run_turn, run_turn_cli, tool_dirs, tool_dirs_from_env,
};
use bot::agy::stream::Usage;
use bot::agy::watch::Verdict;
use bot::agy::{CONVERSATION_FILE, read_conversation_id, stdin_line};
use bot::kill_job::JobProcs;
use bot::runner::{RunEnd, RunError, RunHooks, RunLimits, RunOutput, RunSpec, Tick, cli_env};
use common::process::{Program, ProgramInputs};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id as SpanId, Record};
use tracing::{Event, Metadata, Subscriber};

fn s(v: &[&str]) -> Vec<String> {
    v.iter().map(|x| x.to_string()).collect()
}

fn lines(events: &[Value]) -> String {
    events
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n")
}

/// A successful STREAM_OK stream, with this turn's usage on the DONE step.
fn stream_ok() -> String {
    lines(&[
        json!({"event": "init", "conversation_id": "conv-1"}),
        json!({"event": "step_update", "step_update": {"step_index": 2, "state": "DONE",
            "step_type": "agent_response", "text_delta": "สวัสดี",
            "usage": {"input_tokens": 10, "output_tokens": 5, "cache_read_tokens": 100, "total_tokens": 15}}}),
        json!({"event": "result", "result": {"conversation_id": "conv-1", "status": "SUCCESS",
            "response": "สวัสดี\n", "usage": {"input_tokens": 999}}}),
    ])
}

const STREAM_STALLED: &str = r#"{"event":"init","conversation_id":"conv-9"}"#;

fn turn(dir: &Path, flags: &[&str], badge: &str) -> Turn {
    Turn {
        session_dir: dir.to_path_buf(),
        inputs: ProgramInputs::default(),
        cli_path: "agy".into(),
        timeout_ms: 3_600_000,
        flags: s(flags),
        badge: badge.into(),
        stdin: stdin_line("hello"),
        conversation_id: read_conversation_id(dir),
        env: Vec::new(),
        job_id: Some("j1".into()),
        show_tool_consoles: false,
        limits: RunLimits::default(),
    }
}

fn out(stdout: &str) -> RunOutput {
    RunOutput {
        code: Some(0),
        stdout: stdout.into(),
        stderr: String::new(),
        end: RunEnd::Exited,
    }
}

/// A fake runner: records each spec; attempt `i` gets `verdicts[i]` and the stalled stream
/// when that verdict is set, else `ok`.
struct Fake {
    specs: Vec<RunSpec>,
    verdicts: Vec<Option<Verdict>>,
    ok: String,
}

impl Fake {
    fn new(verdicts: Vec<Option<Verdict>>) -> Self {
        Self {
            specs: Vec::new(),
            verdicts,
            ok: stream_ok(),
        }
    }
    fn run(&mut self, spec: RunSpec) -> Result<Attempt, RunError> {
        let verdict = self.verdicts.get(self.specs.len()).cloned().flatten();
        self.specs.push(spec);
        let stdout = if verdict.is_some() {
            STREAM_STALLED
        } else {
            &self.ok
        };
        Ok(Attempt {
            output: out(stdout),
            verdict,
        })
    }
    fn arg(&self, i: usize, name: &str) -> Option<String> {
        let a = &self.specs[i].args;
        a.iter().position(|x| x == name).map(|p| a[p + 1].clone())
    }
}

#[test]
fn streams_and_persists_conversation() {
    let dir = tempfile::tempdir().unwrap();
    let mut fake = Fake::new(vec![]);
    let mut badges = Vec::new();
    let t = turn(
        dir.path(),
        &["--model", "gemini-4-carbon"],
        "Gemini 4 Carbon",
    );
    let reply = run_turn(&t, &mut |b| badges.push(b.to_string()), &mut |sp| {
        fake.run(sp)
    })
    .unwrap();
    assert_eq!(reply.text, "สวัสดี");
    let spec = &fake.specs[0];
    assert_eq!(spec.program, Program::Agy);
    assert!(!spec.args.contains(&"--conversation".to_string()));
    assert_eq!(
        fake.arg(0, "--input-format").as_deref(),
        Some("stream-json")
    );
    assert_eq!(fake.arg(0, "--print-timeout").as_deref(), Some("600s"));
    assert_eq!(fake.arg(0, "--model").as_deref(), Some("gemini-4-carbon"));
    assert_eq!(spec.cwd, dir.path());
    assert_eq!(spec.job_id.as_deref(), Some("j1"));
    assert_eq!(spec.display_name, "Gemini");
    assert!(
        spec.install_hint
            .as_deref()
            .unwrap()
            .contains("AGY_COMMAND")
    );
    let envelope: Value = serde_json::from_str(spec.stdin.as_deref().unwrap()).unwrap();
    assert_eq!(envelope["event"], "user");
    assert_eq!(envelope["message"]["content"], "hello");
    // Usage = this turn's DONE steps, never the cumulative result.usage.
    assert_eq!(reply.usage.unwrap().cache_read_tokens, 100);
    assert_eq!(reply.usage.unwrap().input_tokens, 10);
    assert_eq!(badges, ["Gemini 4 Carbon"]);
    assert_eq!(
        std::fs::read_to_string(dir.path().join(CONVERSATION_FILE)).unwrap(),
        "conv-1"
    );
    assert_eq!(reply.conversation_id.as_deref(), Some("conv-1"));

    // Second turn resumes the saved conversation explicitly.
    let t2 = turn(dir.path(), &["--model", "gemini-4-carbon"], "");
    let mut fake2 = Fake::new(vec![]);
    run_turn(&t2, &mut |_| {}, &mut |sp| fake2.run(sp)).unwrap();
    assert_eq!(fake2.arg(0, "--conversation").as_deref(), Some("conv-1"));
}

#[test]
fn empty_badge_is_not_reported() {
    let dir = tempfile::tempdir().unwrap();
    let mut fake = Fake::new(vec![]);
    let mut badges: Vec<String> = Vec::new();
    run_turn(
        &turn(dir.path(), &[], ""),
        &mut |b| badges.push(b.into()),
        &mut |sp| fake.run(sp),
    )
    .unwrap();
    assert!(badges.is_empty());
}

#[test]
fn clears_bricked_conversation() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join(CONVERSATION_FILE), "conv-dead").unwrap();
    let mut fake = Fake::new(vec![]);
    fake.ok = lines(&[
        json!({"event": "result", "result": {"conversation_id": "conv-dead",
        "status": "ERROR", "response": "", "error": "conversation not found"}}),
    ]);
    let t = turn(dir.path(), &[], "");
    assert_eq!(fake.specs.len(), 0);
    let reply = run_turn(&t, &mut |_| {}, &mut |sp| fake.run(sp)).unwrap();
    assert_eq!(fake.arg(0, "--conversation").as_deref(), Some("conv-dead"));
    assert!(
        !dir.path().join(CONVERSATION_FILE).exists(),
        "next turn starts fresh"
    );
    assert!(reply.text.contains("conversation"), "{}", reply.text);
}

#[test]
fn delivers_transcript_reply_when_result_never_streams() {
    let dir = tempfile::tempdir().unwrap();
    let mut fake = Fake::new(vec![Some(Verdict::Deliver("จาก transcript".into()))]);
    let t = turn(
        dir.path(),
        &["--model", "gemini-4-carbon", "--effort", "high"],
        "b",
    );
    let reply = run_turn(&t, &mut |_| {}, &mut |sp| fake.run(sp)).unwrap();
    assert_eq!(reply.text, "จาก transcript");
    assert_eq!(fake.specs.len(), 1);
    assert_eq!(read_conversation_id(dir.path()).as_deref(), Some("conv-9"));
}

#[test]
fn retries_one_effort_lower_and_badges_it() {
    let dir = tempfile::tempdir().unwrap();
    let mut fake = Fake::new(vec![Some(Verdict::Retry("503 boom".into())), None]);
    let mut badges = Vec::new();
    let t = turn(
        dir.path(),
        &["--model", "gemini-4-carbon", "--effort", "high"],
        "Gemini 4 Carbon·high",
    );
    let reply = run_turn(&t, &mut |b| badges.push(b.to_string()), &mut |sp| {
        fake.run(sp)
    })
    .unwrap();
    assert_eq!(reply.text, "สวัสดี");
    assert_eq!(fake.specs.len(), 2);
    assert_eq!(fake.arg(0, "--effort").as_deref(), Some("high"));
    assert_eq!(fake.arg(1, "--effort").as_deref(), Some("medium"));
    // The retry resumes the conversation the stalled run opened.
    assert_eq!(fake.arg(0, "--conversation"), None);
    assert_eq!(fake.arg(1, "--conversation").as_deref(), Some("conv-9"));
    assert_eq!(badges.len(), 2);
    assert!(badges[1].starts_with("Gemini 4 Carbon·medium") && badges[1].contains("high"));
    assert_eq!(reply.badge, badges[1]);
}

#[test]
fn no_lower_effort_returns_error() {
    let dir = tempfile::tempdir().unwrap();
    let mut fake = Fake::new(vec![Some(Verdict::Retry("503 boom".into()))]);
    let t = turn(
        dir.path(),
        &["--model", "gemini-4-carbon", "--effort", "low"],
        "b",
    );
    let reply = run_turn(&t, &mut |_| {}, &mut |sp| fake.run(sp)).unwrap();
    assert_eq!(fake.specs.len(), 1);
    assert_eq!(reply.text, "⚠️ Gemini error: 503 boom");
}

#[test]
fn retry_that_stalls_again_stops() {
    let dir = tempfile::tempdir().unwrap();
    let mut fake = Fake::new(vec![
        Some(Verdict::Retry("e1".into())),
        Some(Verdict::Retry("e2".into())),
    ]);
    let t = turn(
        dir.path(),
        &["--model", "gemini-4-carbon", "--effort", "high"],
        "b",
    );
    let reply = run_turn(&t, &mut |_| {}, &mut |sp| fake.run(sp)).unwrap();
    assert_eq!(fake.specs.len(), 2, "one retry only");
    assert_eq!(reply.text, "⚠️ Gemini error: e2");
}

#[test]
fn usage_sums_both_attempts() {
    let dir = tempfile::tempdir().unwrap();
    let mut fake = Fake::new(vec![Some(Verdict::Retry("503".into())), None]);
    fake.ok = stream_ok();
    let stalled_with_usage = lines(&[
        json!({"event": "init", "conversation_id": "conv-9"}),
        json!({"event": "step_update", "step_update": {"state": "DONE", "step_type": "tool",
            "usage": {"input_tokens": 7, "total_tokens": 7}}}),
    ]);
    let mut n = 0;
    let t = turn(
        dir.path(),
        &["--model", "gemini-4-carbon", "--effort", "high"],
        "b",
    );
    let reply = run_turn(&t, &mut |_| {}, &mut |sp| {
        let mut a = fake.run(sp)?;
        if n == 0 {
            a.output.stdout = stalled_with_usage.clone();
        }
        n += 1;
        Ok(a)
    })
    .unwrap();
    assert_eq!(
        reply.usage,
        Some(Usage {
            input_tokens: 17,
            output_tokens: 5,
            thinking_tokens: 0,
            cache_read_tokens: 100,
            total_tokens: 22,
        })
    );
}

#[test]
fn run_error_is_returned() {
    let dir = tempfile::tempdir().unwrap();
    let t = turn(dir.path(), &[], "");
    let err = run_turn(&t, &mut |_| {}, &mut |_| {
        Err(RunError::Other("boom".into()))
    })
    .unwrap_err();
    assert_eq!(err.to_string(), "❌ เกิดข้อผิดพลาด: boom");
}

fn write_transcript(brain: &Path, conv: &str, entries: &[Value]) {
    let logs = brain.join(conv).join(".system_generated").join("logs");
    std::fs::create_dir_all(&logs).unwrap();
    std::fs::write(logs.join("transcript_full.jsonl"), lines(entries) + "\n").unwrap();
}

#[test]
fn stall_hook_kills_and_keeps_the_verdict() {
    let dir = tempfile::tempdir().unwrap();
    let brain = dir.path().join("brain");
    write_transcript(
        &brain,
        "conv-9",
        &[
            json!({"type": "USER_INPUT", "content": "hi"}),
            json!({"type": "ERROR_MESSAGE", "error": "503"}),
            json!({"type": "PLANNER_RESPONSE", "content": "ตอบแล้ว"}),
        ],
    );
    let stdout = dir.path().join("out.txt");
    std::fs::write(&stdout, STREAM_STALLED).unwrap();
    let mut hooks = StallHooks::new(&brain);
    let tick = |secs: u64| Tick {
        chunk: "",
        stdout_path: &stdout,
        finished: false,
        elapsed: Duration::from_secs(secs),
    };
    assert_eq!(
        hooks.on_poll(&tick(2)),
        bot::runner::Verdict::Continue,
        "quiet clock starts"
    );
    assert_eq!(hooks.verdict, None);
    assert!(matches!(
        hooks.on_poll(&tick(20)),
        bot::runner::Verdict::Kill(_)
    ));
    assert_eq!(hooks.verdict, Some(Verdict::Deliver("ตอบแล้ว".into())));
}

#[test]
fn tool_dirs_pick_git_usr_bin_and_powershell() {
    let dir = tempfile::tempdir().unwrap();
    let mk = |p: PathBuf, exe: &str| {
        std::fs::create_dir_all(&p).unwrap();
        std::fs::write(p.join(exe), "").unwrap();
        p
    };
    let pf = dir.path().join("pf");
    let pf86 = dir.path().join("pf86");
    let git86 = mk(pf86.join("Git").join("usr").join("bin"), "grep.exe");
    let _git_local = mk(
        dir.path().join("lp").join("Git").join("usr").join("bin"),
        "grep.exe",
    );
    let win = dir.path().join("win");
    let sep = if cfg!(windows) { ";" } else { ":" };
    let roots = [pf.clone(), pf86.clone(), dir.path().join("lp")];
    // First root with grep.exe only; no PowerShell dir yet.
    assert_eq!(tool_dirs(&roots, &win), git86.display().to_string());
    let ps = mk(
        win.join("System32").join("WindowsPowerShell").join("v1.0"),
        "powershell.exe",
    );
    assert_eq!(
        tool_dirs(&roots, &win),
        format!("{}{sep}{}", git86.display(), ps.display())
    );
    assert_eq!(tool_dirs(&[pf], &dir.path().join("none")), "");
}

/// Every event the code under test logs, as `LEVEL message name=value ...`.
#[derive(Clone, Default)]
struct Logs(Arc<Mutex<Vec<String>>>);

struct Line(String);

impl Visit for Line {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        match field.name() {
            "message" => self.0.insert_str(0, &format!("{value:?}")),
            name => self.0 += &format!(" {name}={value:?}"),
        }
    }
}

impl Subscriber for Logs {
    fn enabled(&self, _: &Metadata<'_>) -> bool {
        true
    }
    fn new_span(&self, _: &Attributes<'_>) -> SpanId {
        SpanId::from_u64(1)
    }
    fn record(&self, _: &SpanId, _: &Record<'_>) {}
    fn record_follows_from(&self, _: &SpanId, _: &SpanId) {}
    fn event(&self, event: &Event<'_>) {
        let mut line = Line(String::new());
        event.record(&mut line);
        let level = event.metadata().level();
        self.0.lock().unwrap().push(format!("{level} {}", line.0));
    }
    fn enter(&self, _: &SpanId) {}
    fn exit(&self, _: &SpanId) {}
}

impl Logs {
    /// The captured line holding `needle`; panics with all lines when none does.
    fn find(&self, needle: &str) -> String {
        let all = self.0.lock().unwrap();
        all.iter()
            .find(|l| l.contains(needle))
            .cloned()
            .unwrap_or_else(|| panic!("no log line with {needle:?} in {all:#?}"))
    }
    fn has(&self, needle: &str) -> bool {
        self.0.lock().unwrap().iter().any(|l| l.contains(needle))
    }
}

fn logged<T>(f: impl FnOnce() -> T) -> (T, Logs) {
    // The global sink first: a callsite first hit while no subscriber wants it caches
    // `Interest::never` process-wide, and a later scoped one then misses it (flaky in parallel).
    crate::fake::log_sink();
    let logs = Logs::default();
    let value = tracing::subscriber::with_default(logs.clone(), f);
    (value, logs)
}

#[test]
fn logs_the_whole_retry_turn() {
    let dir = tempfile::tempdir().unwrap();
    let mut fake = Fake::new(vec![Some(Verdict::Retry("503 boom".into())), None]);
    let t = turn(
        dir.path(),
        &["--model", "gemini-4-carbon", "--effort", "high"],
        "b",
    );
    let (reply, logs) = logged(|| run_turn(&t, &mut |_| {}, &mut |sp| fake.run(sp)).unwrap());
    assert_eq!(reply.text, "สวัสดี");
    let start = logs.find("agy: run start");
    assert!(start.starts_with("INFO "), "{start}");
    assert!(start.contains("job=\"j1\""), "{start}");
    assert!(start.contains("model=\"gemini-4-carbon\""), "{start}");
    assert!(start.contains("effort=\"high\""), "{start}");
    assert!(start.contains("conversation=\"new\""), "{start}");
    let attempt = logs.find("agy: attempt start");
    assert!(attempt.contains("--effort high"), "{attempt}");
    assert!(
        !attempt.contains("hello"),
        "prompt stays off argv: {attempt}"
    );
    let stalled = logs.find("verdict=Some(\"retry\")");
    assert!(stalled.contains("agy: attempt done"), "{stalled}");
    let retry = logs.find("agy: retry one effort lower");
    assert!(
        retry.starts_with("WARN ") && retry.contains("effort=\"medium\""),
        "{retry}"
    );
    let done = logs.find("agy: run done");
    assert!(
        done.contains("outcome=\"ok\"") && done.contains("attempts=2"),
        "{done}"
    );
    assert!(
        logs.find("agy: conversation saved")
            .contains("session=conv-9")
    );
}

#[test]
fn logs_a_resumed_conversation_and_a_runner_error() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join(CONVERSATION_FILE), "conv-old").unwrap();
    let t = turn(dir.path(), &[], "");
    let (err, logs) = logged(|| {
        run_turn(&t, &mut |_| {}, &mut |_| {
            Err(RunError::Other("boom".into()))
        })
        .unwrap_err()
    });
    assert_eq!(err.to_string(), "❌ เกิดข้อผิดพลาด: boom");
    let start = logs.find("agy: run start");
    assert!(start.contains("conversation=\"resumed\""), "{start}");
    assert!(start.contains("session=\"conv-old\""), "{start}");
    assert!(
        logs.find("--conversation conv-old")
            .contains("agy: attempt start")
    );
    let failed = logs.find("agy: attempt failed");
    assert!(
        failed.starts_with("WARN ") && failed.contains("outcome=\"error\""),
        "{failed}"
    );
    assert!(failed.contains("boom"), "{failed}");
    assert!(
        !logs.has("agy: run done"),
        "an error ends before the done line"
    );
}

#[test]
fn unwritable_session_dir_logs_the_lost_conversation_and_still_replies() {
    let dir = tempfile::tempdir().unwrap();
    let gone = dir.path().join("no-such-dir");
    let mut fake = Fake::new(vec![]);
    let t = turn(&gone, &[], "");
    let (reply, logs) = logged(|| run_turn(&t, &mut |_| {}, &mut |sp| fake.run(sp)).unwrap());
    assert_eq!(reply.text, "สวัสดี");
    assert_eq!(reply.conversation_id.as_deref(), Some("conv-1"));
    assert!(!gone.exists(), "nothing was written");
    let line = logs.find("agy: conversation save failed");
    assert!(
        line.starts_with("ERROR ") && line.contains("session=conv-1"),
        "{line}"
    );
    assert!(!logs.has("agy: conversation saved"));
}

fn bricked_stream() -> String {
    lines(&[
        json!({"event": "result", "result": {"conversation_id": "conv-dead",
        "status": "ERROR", "response": "", "error": "conversation not found"}}),
    ])
}

#[test]
fn logs_the_dropped_conversation() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join(CONVERSATION_FILE), "conv-dead").unwrap();
    let mut fake = Fake::new(vec![]);
    fake.ok = bricked_stream();
    let t = turn(dir.path(), &[], "");
    let (reply, logs) = logged(|| run_turn(&t, &mut |_| {}, &mut |sp| fake.run(sp)).unwrap());
    assert!(!dir.path().join(CONVERSATION_FILE).exists());
    let line = logs.find("agy: conversation dropped");
    assert!(line.starts_with("WARN "), "{line}");
    assert!(
        line.contains("gemini error about the conversation"),
        "{line}"
    );
    assert!(line.contains("conversation not found"), "{line}");
    assert!(
        logs.find("agy: run done")
            .contains(&format!("len={}", reply.text.len()))
    );
}

#[test]
fn logs_when_the_bricked_conversation_cannot_be_dropped() {
    let dir = tempfile::tempdir().unwrap();
    // A directory where the id file belongs: neither the save nor the removal can work.
    let blocker = dir.path().join(CONVERSATION_FILE);
    std::fs::create_dir(&blocker).unwrap();
    let mut fake = Fake::new(vec![]);
    fake.ok = bricked_stream();
    let mut t = turn(dir.path(), &[], "");
    t.conversation_id = Some("conv-dead".into());
    let (reply, logs) = logged(|| run_turn(&t, &mut |_| {}, &mut |sp| fake.run(sp)).unwrap());
    assert!(reply.text.contains("conversation"), "{}", reply.text);
    assert!(blocker.is_dir(), "the id file stays");
    let line = logs.find("agy: conversation drop failed");
    assert!(line.starts_with("WARN "), "{line}");
    assert!(!logs.has("agy: conversation dropped"));
    assert!(logs.has("agy: conversation save failed"));
}

#[test]
fn logs_a_reply_taken_from_the_transcript_and_a_gave_up_stall() {
    let dir = tempfile::tempdir().unwrap();
    let mut fake = Fake::new(vec![Some(Verdict::Deliver("จาก transcript".into()))]);
    let t = turn(dir.path(), &["--effort", "high"], "b");
    let (reply, logs) = logged(|| run_turn(&t, &mut |_| {}, &mut |sp| fake.run(sp)).unwrap());
    assert_eq!(reply.text, "จาก transcript");
    let line = logs.find("agy: reply taken from transcript");
    assert!(line.contains("agy never streamed the reply"), "{line}");
    assert!(
        line.contains(&format!("len={}", "จาก transcript".len())),
        "{line}"
    );
    assert!(logs.find("agy: run done").contains("outcome=\"delivered\""));

    let mut fake = Fake::new(vec![Some(Verdict::Retry("503 boom".into()))]);
    let t = turn(dir.path(), &["--effort", "low"], "b");
    let (reply, logs) = logged(|| run_turn(&t, &mut |_| {}, &mut |sp| fake.run(sp)).unwrap());
    let line = logs.find("agy: turn gave up after stall");
    assert!(
        line.starts_with("WARN ") && line.contains("503 boom"),
        "{line}"
    );
    assert!(logs.find("agy: run done").contains("outcome=\"error\""));
    assert_eq!(reply.text, "⚠️ Gemini error: 503 boom");
}

#[test]
fn stall_hook_logs_the_tripped_verdict() {
    let dir = tempfile::tempdir().unwrap();
    let brain = dir.path().join("brain");
    write_transcript(
        &brain,
        "conv-9",
        &[
            json!({"type": "USER_INPUT", "content": "hi"}),
            json!({"type": "ERROR_MESSAGE", "error": "503"}),
            json!({"type": "PLANNER_RESPONSE", "content": "ตอบแล้ว"}),
        ],
    );
    let stdout = dir.path().join("out.txt");
    std::fs::write(&stdout, STREAM_STALLED).unwrap();
    let mut hooks = StallHooks::new(&brain);
    let tick = |secs: u64| Tick {
        chunk: "",
        stdout_path: &stdout,
        finished: false,
        elapsed: Duration::from_secs(secs),
    };
    let (killed, logs) = logged(|| {
        hooks.on_poll(&tick(2));
        hooks.on_poll(&tick(20))
    });
    assert!(matches!(killed, bot::runner::Verdict::Kill(ref r) if r.starts_with("agy stall:")));
    let line = logs.find("agy: stall watch tripped");
    assert!(
        line.starts_with("WARN ") && line.contains("verdict=\"deliver\""),
        "{line}"
    );
    assert!(line.contains("ms=20000"), "{line}");
    assert!(matches!(hooks.verdict, Some(Verdict::Deliver(_))));
}

#[test]
fn run_turn_cli_reports_a_missing_agy_exe() {
    let dir = tempfile::tempdir().unwrap();
    let mut t = turn(dir.path(), &[], "");
    t.inputs.agy_command = Some(dir.path().join("no-such-agy.exe").display().to_string());
    t.cli_path = "C:/nowhere/agy.exe".into();
    let err = run_turn_cli(
        &t,
        &JobProcs::default(),
        &dir.path().join("brain"),
        &mut |_| {},
    )
    .unwrap_err();
    assert!(matches!(err, RunError::NotFound { .. }), "{err:?}");
    assert!(!dir.path().join(CONVERSATION_FILE).exists());
}

#[test]
fn tool_dirs_from_env_lists_only_dirs_holding_the_tools() {
    let found = tool_dirs_from_env();
    let sep = if cfg!(windows) { ';' } else { ':' };
    for part in found.split(sep).filter(|p| !p.is_empty()) {
        let dir = Path::new(part);
        assert!(
            dir.join("grep.exe").is_file() || dir.join("powershell.exe").is_file(),
            "{part} holds neither tool"
        );
    }
}

/// Real spawn: `Program::Agy` resolves `AGY_COMMAND` (a fake `.cmd`), the stdin file reaches
/// it, its stream is parsed and the conversation id saved.
#[cfg(windows)]
#[test]
fn real_spawn_through_the_runner() {
    let dir = tempfile::tempdir().unwrap();
    let fake = dir.path().join("agy.cmd");
    std::fs::write(
        &fake,
        "@echo off\r\nmore >nul\r\necho {\"event\":\"init\",\"conversation_id\":\"c-real\"}\r\necho {\"event\":\"result\",\"result\":{\"response\":\"%1 ok\"}}\r\n",
    )
    .unwrap();
    let mut t = turn(dir.path(), &[], "");
    t.inputs.agy_command = Some(fake.display().to_string());
    t.env = cli_env(std::env::vars(), &[], "", false);
    t.limits.poll = Duration::from_millis(100);
    let brain = dir.path().join("brain");
    let reply = run_turn_cli(&t, &JobProcs::default(), &brain, &mut |_| {}).unwrap();
    assert_eq!(reply.text, "--input-format ok");
    assert_eq!(read_conversation_id(dir.path()).as_deref(), Some("c-real"));
}

#[test]
fn acp_card_feed_reaches_the_card_activity() {
    use bot::agy::acp::{Launch, Progress};
    use bot::backends::agy_turn::CardFeed;
    use bot::live_progress::{Parser, activity};
    let dir = tempfile::tempdir().unwrap();
    let launch = Launch {
        inputs: Default::default(),
        args: vec![],
        cwd: dir.path().to_path_buf(),
        env: vec![],
        show_tool_consoles: false,
        job_id: Some("j1".into()),
    };
    let mut feed = CardFeed::open(&launch);
    let tool = |status: &str| Progress::Tool {
        id: "t1".into(),
        title: "view_file".into(),
        status: status.into(),
    };
    feed.push(&Progress::Thought("weighing ".into()));
    feed.push(&Progress::Thought("options".into()));
    feed.push(&tool("pending"));
    feed.push(&tool("completed"));
    feed.push(&Progress::Message("done".into()));
    let (stdout, _) = bot::session::job_io_paths(dir.path(), "j1");
    let act = activity(Some(Parser::Agy), Some(&stdout)).expect("card parses the feed");
    let text = format!("{act:?}");
    assert!(text.contains("🧠 weighing options"), "{text}");
    assert!(text.contains("view_file"), "{text}");
    assert!(text.contains("💬 done"), "{text}");
    assert_eq!(
        text.matches("view_file").count(),
        1,
        "update not repeated: {text}"
    );
}
