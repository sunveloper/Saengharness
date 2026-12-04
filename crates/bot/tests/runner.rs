//! CLI runner (idle kill, kill command and partial-output cases). Real children are short `cmd.exe` one-liners
//! through `Program::RepoTestCommand`; the silent-watchdog case drives the hook kill entry point
//! (the watchdog itself is M3.3).

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use bot::kill_job::{JobProcs, kill_jobs, owner_killed_answered_result};
use bot::runner::{
    FinishDetector, NoHooks, RunEnd, RunError, RunHooks, RunLimits, RunSpec, Tick, Verdict,
    cli_env, looks_degenerate, run_cli, spill_multiline_args, spill_pointer_text,
    stdout_tail_is_degenerate, tool_timeout_ms,
};
use common::process::{
    Program, ProgramInputs, kill_process_tree, process_snapshot, surviving_pids, tree_pids,
};

const JOB: &str = "jobrun1";

fn spec(cwd: &Path, line: &str) -> RunSpec {
    RunSpec {
        program: Program::RepoTestCommand(line.to_string()),
        inputs: ProgramInputs::default(),
        args: Vec::new(),
        cwd: cwd.to_path_buf(),
        env: cli_env(std::env::vars(), &[], "", false),
        stdin: None,
        job_id: Some(JOB.to_string()),
        log_tag: String::new(),
        display_name: "TestCLI".to_string(),
        cli_path: "test".to_string(),
        install_hint: None,
        show_tool_consoles: false,
        kill_on_degenerate: false,
        limits: RunLimits {
            poll: Duration::from_millis(100),
            finish_grace: Duration::from_secs(60),
        },
    }
}

/// A child that prints `first`, then stays alive ~30 s unless killed.
fn print_then_hang(first: &str) -> String {
    format!("echo {first}& ping -n 30 -w 1000 127.0.0.1 >nul")
}

fn job_files(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| {
            p.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with(".job_")
        })
        .collect()
}

#[cfg(windows)]
#[test]
fn fast_child_finishes_normally() {
    let dir = tempfile::tempdir().unwrap();
    let out = run_cli(
        spec(dir.path(), "echo done"),
        &JobProcs::default(),
        &mut NoHooks,
    )
    .unwrap();
    assert_eq!(out.end, RunEnd::Exited);
    assert_eq!(out.code, Some(0));
    assert!(out.stdout.contains("done"), "{}", out.stdout);
    assert!(job_files(dir.path()).is_empty(), "io files left behind");
}

#[cfg(windows)]
#[test]
fn stdin_file_reaches_the_child() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = spec(dir.path(), "findstr .");
    s.stdin = Some("สวัสดี stdin\n".to_string());
    let out = run_cli(s, &JobProcs::default(), &mut NoHooks).unwrap();
    assert!(out.stdout.contains("stdin"), "{:?}", out.stdout);
}

struct KillOn(&'static str);
impl RunHooks for KillOn {
    fn on_poll(&mut self, tick: &Tick<'_>) -> Verdict {
        if tick.chunk.contains(self.0) {
            Verdict::Kill("silent".to_string())
        } else {
            Verdict::Continue
        }
    }
}

#[cfg(windows)]
#[test]
fn hook_kill_ends_a_hanging_child_and_keeps_its_output() {
    // A silent child is killed and its output delivered: the watchdog's verdict.
    let dir = tempfile::tempdir().unwrap();
    let started = Instant::now();
    let out = run_cli(
        spec(dir.path(), &print_then_hang("hello")),
        &JobProcs::default(),
        &mut KillOn("hello"),
    )
    .unwrap();
    assert_eq!(out.end, RunEnd::Killed("silent".to_string()));
    assert!(out.stdout.contains("hello"));
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "{:?}",
        started.elapsed()
    );
}

/// Records the child's tree each poll so the test can check nothing survived.
#[derive(Default)]
struct TreeRecorder {
    pid: u32,
    tree: HashSet<u32>,
}
impl RunHooks for TreeRecorder {
    fn on_spawn(&mut self, pid: u32, _exe: &Path) {
        self.pid = pid;
    }
    fn on_poll(&mut self, _tick: &Tick<'_>) -> Verdict {
        self.tree = tree_pids(&process_snapshot(), self.pid);
        Verdict::Continue
    }
}

#[cfg(windows)]
#[test]
fn child_that_hangs_after_its_finish_event_is_dropped_with_its_answer() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = spec(
        dir.path(),
        &print_then_hang(r#"{"type":"run_result","output":{}}"#),
    );
    s.limits.finish_grace = Duration::from_millis(300);
    let procs = JobProcs::default();
    let mut rec = TreeRecorder::default();
    let started = Instant::now();
    let out = run_cli(s, &procs, &mut rec).unwrap();
    assert_eq!(out.end, RunEnd::FinishGrace);
    assert!(out.stdout.contains("run_result"));
    // Without the grace the child would sleep ~30 s.
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "{:?}",
        started.elapsed()
    );
    assert!(
        rec.tree.len() >= 2,
        "ping grandchild not seen: {:?}",
        rec.tree
    );
    assert!(surviving_pids(&rec.tree, &process_snapshot()).is_empty());
    assert!(
        procs.turn_finished(JOB),
        "finish event did not mark the turn"
    );
}

#[cfg(windows)]
#[test]
fn a_new_init_after_a_finish_event_cancels_the_grace_kill() {
    // Claude CLI resuming a session with a stopped background task: a `result` (num_turns 0)
    // before the real turn's `init`. The grace must not kill the real turn (job 234cd7e4).
    let dir = tempfile::tempdir().unwrap();
    let line = r#"echo {"type":"result","num_turns":0}& ping -n 2 -w 500 127.0.0.1 >nul& echo {"type":"system","subtype":"init"}& ping -n 4 -w 750 127.0.0.1 >nul& echo {"type":"result","result":"real answer"}"#;
    let mut s = spec(dir.path(), line);
    s.limits.finish_grace = Duration::from_millis(2000);
    let procs = JobProcs::default();
    let out = run_cli(s, &procs, &mut NoHooks).unwrap();
    assert_eq!(out.end, RunEnd::Exited, "{}", out.stdout);
    assert!(out.stdout.contains("real answer"), "{}", out.stdout);
}

#[cfg(windows)]
#[test]
fn quoted_finish_event_does_not_mark_the_turn() {
    let dir = tempfile::tempdir().unwrap();
    let procs = JobProcs::default();
    let line =
        r#"echo {"type":"text","text":"{\"type\":\"result\"}"}& ping -n 3 -w 1000 127.0.0.1 >nul"#;
    run_cli(spec(dir.path(), line), &procs, &mut NoHooks).unwrap();
    assert!(!procs.turn_finished(JOB));
}

#[cfg(windows)]
#[test]
fn a_new_spawn_clears_the_finished_mark() {
    let dir = tempfile::tempdir().unwrap();
    let procs = JobProcs::default();
    procs.mark_turn_finished(JOB);
    run_cli(spec(dir.path(), "echo done"), &procs, &mut NoHooks).unwrap();
    assert!(!procs.turn_finished(JOB));
}

#[cfg(windows)]
#[test]
fn owner_kill_after_the_finish_event_keeps_the_answer() {
    // The CLI wrote its result and hung in shutdown; the owner presses !kill before the grace.
    let dir = tempfile::tempdir().unwrap();
    let procs = JobProcs::default();
    let started = Instant::now();
    let (out, report) = std::thread::scope(|scope| {
        let killer = scope.spawn(|| {
            while !procs.turn_finished(JOB) {
                assert!(
                    started.elapsed() < Duration::from_secs(20),
                    "turn never finished"
                );
                std::thread::sleep(Duration::from_millis(20));
            }
            kill_jobs(&procs, &[JOB.to_string()], Vec::new(), kill_process_tree)
        });
        let out = run_cli(
            spec(
                dir.path(),
                &print_then_hang(r#"{"type":"result","result":"36 passed"}"#),
            ),
            &procs,
            &mut NoHooks,
        )
        .unwrap();
        (out, killer.join().unwrap())
    });
    assert!(started.elapsed() < Duration::from_secs(20));
    assert_eq!(report.killed.len(), 1, "{report:?}");
    assert!(procs.pop_owner_killed(JOB));
    let text = procs.killed_result(JOB, "36 passed");
    assert!(text.starts_with(owner_killed_answered_result()), "{text}");
    assert!(out.stdout.contains("36 passed"));
    assert_eq!(procs.children.job_pid(JOB), None, "job pid not cleared");
}

#[cfg(windows)]
#[test]
fn degenerate_stream_is_killed_with_the_sentinel() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = spec(
        dir.path(),
        &print_then_hang(r#"{"type":"text","text":"aaaaaaaaaaaaaaaaaaaaaaaa"}"#),
    );
    s.kill_on_degenerate = true;
    let started = Instant::now();
    let err = run_cli(s, &JobProcs::default(), &mut NoHooks).unwrap_err();
    assert!(matches!(err, RunError::Degenerate));
    assert_eq!(err.to_string(), "<<degenerate_stream>>");
    assert!(started.elapsed() < Duration::from_secs(10));
}

#[test]
fn missing_cli_reports_the_path_and_hint() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("nope").join("claude.exe");
    let mut s = spec(dir.path(), "");
    s.program = Program::Claude;
    s.inputs.claude_command = Some(missing.to_string_lossy().into_owned());
    s.cli_path = "C:/nope/claude.exe".to_string();
    s.display_name = "Claude".to_string();
    let err = run_cli(s, &JobProcs::default(), &mut NoHooks).unwrap_err();
    assert_eq!(
        err.to_string(),
        "❌ หา Claude CLI ไม่เจอที่ path: C:/nope/claude.exe — เช็ก path ให้ตรงกับเครื่องคุณ"
    );
    let err = RunError::NotFound {
        display: "Claude".into(),
        path: "p".into(),
        hint: Some("npm i".into()),
    };
    assert_eq!(
        err.to_string(),
        "❌ หา Claude CLI ไม่เจอที่ path: p\n\nวิธีติดตั้ง:\nnpm i"
    );
}

#[test]
fn unwritable_stdin_file_is_an_input_error() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = spec(&dir.path().join("missing-dir"), "echo x");
    s.stdin = Some("x".into());
    let err = run_cli(s, &JobProcs::default(), &mut NoHooks).unwrap_err();
    assert!(
        err.to_string()
            .starts_with("❌ เกิดข้อผิดพลาดขณะบันทึกไฟล์ input ชั่วคราว: "),
        "{err}"
    );
}

#[test]
fn finish_detector_ignores_a_finish_event_quoted_in_the_reply() {
    let mut det = FinishDetector::default();
    det.feed("{\"type\": \"text\", \"text\": \"{\\\"type\\\": \\\"run_result\\\"}\"}\n");
    assert!(!det.seen());
    det.feed("{\"type\": \"run_result\", \"output\": {}}\n");
    assert!(det.seen());
}

#[test]
fn finish_detector_resets_on_a_later_init_only() {
    let mut det = FinishDetector::default();
    det.feed("{\"type\":\"result\",\"num_turns\":0}\n");
    assert!(det.seen());
    det.feed("{\"type\":\"system\",\"subtype\":\"hook_response\"}\n");
    assert!(det.seen(), "other events after the finish keep it");
    det.feed("{\"type\":\"system\",\"subtype\":\"init\"}\n{\"type\":\"assistant\"}\n");
    assert!(!det.seen(), "a new init starts a new turn");
    det.feed("{\"type\":\"result\",\"result\":\"ok\"}\n");
    assert!(det.seen());
}

#[test]
fn finish_detector_counts_the_latest_background_task_set() {
    let mut det = FinishDetector::default();
    assert_eq!(det.background(), 0);
    det.feed("{\"type\":\"system\",\"subtype\":\"background_tasks_changed\",\"tasks\":[{\"task_id\":\"b1\"},{\"task_id\":\"a2\"}]}\n");
    assert_eq!(det.background(), 2);
    det.feed("{\"type\":\"result\"}\n{\"type\":\"system\",\"subtype\":\"init\"}\n");
    assert_eq!(
        det.background(),
        2,
        "a turn boundary keeps the running tasks"
    );
    det.feed("{\"type\":\"system\",\"subtype\":\"background_tasks_changed\",\"tasks\":[]}\n");
    assert_eq!(det.background(), 0);
}

#[cfg(windows)]
#[test]
fn a_running_background_task_holds_the_grace_kill_until_it_ends() {
    // Claude CLI sends `result`, then stays alive for its background tasks (sub agents,
    // `run_in_background` shells); the grace kill took them all (2026-10-29 wave 1).
    let dir = tempfile::tempdir().unwrap();
    let line = r#"echo {"type":"system","subtype":"background_tasks_changed","tasks":[{"task_id":"b1"}]}& echo {"type":"result","result":"answer"}& ping -n 5 -w 1000 127.0.0.1 >nul& echo {"type":"system","subtype":"background_tasks_changed","tasks":[]}& ping -n 30 -w 1000 127.0.0.1 >nul"#;
    let mut s = spec(dir.path(), line);
    s.limits.finish_grace = Duration::from_millis(1000);
    let procs = JobProcs::default();
    let started = Instant::now();
    let out = run_cli(s, &procs, &mut NoHooks).unwrap();
    assert_eq!(out.end, RunEnd::FinishGrace, "{}", out.stdout);
    let took = started.elapsed();
    assert!(
        took >= Duration::from_secs(4),
        "killed while the task ran: {took:?}"
    );
    assert!(took < Duration::from_secs(15), "grace never ran: {took:?}");
}

#[test]
fn finish_detector_waits_for_a_line_split_across_polls() {
    let mut det = FinishDetector::default();
    det.feed("{\"type\": \"run_");
    assert!(!det.seen());
    det.feed("result\"}\n");
    assert!(det.seen());
}

#[test]
fn finish_detector_accepts_event_result_and_skips_error_lines() {
    let mut det = FinishDetector::default();
    det.feed("not json\n{\"type\":\"error\"}\n");
    assert!(!det.seen());
    det.feed("{\"event\":\"result\"}\r\n");
    assert!(det.seen());
}

#[test]
fn spill_only_for_cmd_shims_with_multiline_args() {
    let dir = tempfile::tempdir().unwrap();
    let args = vec![
        "-p".to_string(),
        "line1\nline2".to_string(),
        "b\r\nc".to_string(),
    ];
    assert_eq!(
        spill_multiline_args(Path::new("C:/x/claude.exe"), args.clone(), dir.path()),
        args
    );
    let single = vec!["-p".to_string(), "one line".to_string()];
    assert_eq!(
        spill_multiline_args(Path::new("C:/x/tool.CMD"), single.clone(), dir.path()),
        single
    );
    let out = spill_multiline_args(Path::new("C:/x/tool.CMD"), args, dir.path());
    let first = dir.path().join("prompt_full.txt");
    let second = dir.path().join("prompt_full_2.txt");
    assert_eq!(
        out,
        vec![
            "-p".to_string(),
            spill_pointer_text(&first),
            spill_pointer_text(&second)
        ]
    );
    assert_eq!(std::fs::read_to_string(&first).unwrap(), "line1\nline2");
    assert_eq!(std::fs::read_to_string(&second).unwrap(), "b\r\nc");
    assert!(out[1].starts_with("The user's message is multi-line"));
}

#[test]
fn cli_env_strips_secrets_and_prepends_path() {
    let base = vec![
        ("DISCORD_BOT_TOKEN".to_string(), "t".to_string()),
        ("AZDO_PAT".to_string(), "p".to_string()),
        ("PATH".to_string(), "orig".to_string()),
        ("KEEP".to_string(), "1".to_string()),
    ];
    let env = cli_env(base, &[("KEEP".into(), "2".into())], "extra", true);
    let get = |k: &str| env.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
    assert_eq!(get("DISCORD_BOT_TOKEN"), None);
    assert_eq!(get("AZDO_PAT"), None);
    assert_eq!(get("KEEP"), Some("2"));
    let sep = if cfg!(windows) { ';' } else { ':' };
    assert_eq!(get("PATH"), Some(format!("extra{sep}orig").as_str()));
    assert_eq!(get("SHOW_TOOL_CONSOLES"), Some("1"));
    // The account is the bot's pick: an inherited dir never reaches the CLI, `extra`'s does.
    let inherited = vec![("CLAUDE_CONFIG_DIR".to_string(), "host".to_string())];
    let env = cli_env(inherited.clone(), &[], "", false);
    assert!(!env.iter().any(|(k, _)| k == "CLAUDE_CONFIG_DIR"));
    let env = cli_env(
        inherited,
        &[("CLAUDE_CONFIG_DIR".into(), "d2".into())],
        "",
        false,
    );
    let get = |k: &str| env.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
    assert_eq!(get("CLAUDE_CONFIG_DIR"), Some("d2"));
    // Per-turn hook paths (read gate, rule hook) are this turn's or nothing: a host session's
    // inherited values never reach the child; `extra`'s do.
    let host: Vec<(String, String)> = bot::runner::TURN_ENV_VARS
        .iter()
        .map(|k| (k.to_string(), "host-ctx".to_string()))
        .chain([
            (bot::memory_tool::DB_ENV.to_string(), "host-ctx".to_string()),
            (
                "saengharness_memory_write_approval".to_string(),
                "host-ctx".to_string(),
            ),
        ])
        .collect();
    let env = cli_env(host.clone(), &[], "", false);
    assert_eq!(
        env,
        vec![("SHOW_TOOL_CONSOLES".to_string(), "0".to_string())],
        "{env:?}"
    );
    let mine = (bot::read_gate::HARNESS_ENV.to_string(), "mine".to_string());
    let db = (bot::memory_tool::DB_ENV.to_string(), "mine.db".to_string());
    let env = cli_env(host, &[mine.clone(), db.clone()], "", false);
    assert!(env.contains(&mine) && env.contains(&db), "{env:?}");
    assert!(
        !env.iter()
            .any(|(k, v)| k == common::rule_hook::ENV || v == "host-ctx"),
        "{env:?}"
    );
    let env = cli_env(Vec::new(), &[], "", false);
    assert_eq!(
        env,
        vec![("SHOW_TOOL_CONSOLES".to_string(), "0".to_string())]
    );
}

#[test]
fn degenerate_checks() {
    assert!(!looks_degenerate("aaaaaaaaaaaaaa")); // 14 < 15
    assert!(looks_degenerate("aaaaaaaaaaaaaaa"));
    assert!(!looks_degenerate("the quick brown fox jumps"));
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("out");
    std::fs::write(
        &p,
        "{\"type\":\"reasoning_chunk\",\"chunk\":\"zzzzzzzz\"}\nnoise\n{\"type\":\"text\",\"text\":\"zzzzzzzz\"}\n",
    )
    .unwrap();
    assert!(stdout_tail_is_degenerate(&p));
    assert!(!stdout_tail_is_degenerate(&dir.path().join("absent")));
}

#[test]
fn tool_timeout_is_capped() {
    assert_eq!(tool_timeout_ms(3_600_000), 600_000);
    assert_eq!(tool_timeout_ms(120_000), 120_000);
}
