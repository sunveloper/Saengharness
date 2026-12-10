// From Codebuff (Apache-2.0), translated to Rust and modified; see docs/third-party-notices.md.
//! run_terminal_command and code_search: tests of the terminal and code_search tools plus real runs
//! (Git Bash on Windows, in-process search on a temp tree). docs/harness.md#tools.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use harness::tools::background::{self, Registry, TaskOutput};
use harness::tools::search::{
    self, CodeSearch, SearchArgs, SearchLimits, format_code_search_output, split_flags,
};
use harness::tools::terminal::{
    self, BoundedOutputBuffer, SpillOptions, TRUNCATION_MARKER, clamp_timeout,
    command_output_limit, rewrite_windows_nul_redirects,
};
use harness::tools::{Tool, ToolCtx, ToolError, all};
use serde_json::{Value, json};

fn ctx(root: &Path) -> ToolCtx {
    ToolCtx {
        cwd: root.to_path_buf(),
        session_dir: root.to_path_buf(),
        read_allow: Vec::new(),
        read_allow_all: false,
    }
}

fn parse(out: &str) -> Value {
    serde_json::from_str(out).unwrap()
}

fn write(root: &Path, rel: &str, text: &str) {
    let p = root.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

#[test]
fn both_tools_registered() {
    let names: Vec<String> = all(Path::new("."), None)
        .iter()
        .map(|t| t.def().name)
        .collect();
    assert!(names.contains(&"run_terminal_command".to_string()));
    assert!(names.contains(&"code_search".to_string()));
    assert!(names.contains(&"task_output".to_string()));
    assert!(
        !names.contains(&"task_stop".to_string()),
        "task_stop folded into task_output"
    );
}

#[test]
fn clamp_matches_ts() {
    for s in [3000.0, 1800.0, 601.0, f64::NAN, f64::INFINITY] {
        assert_eq!(clamp_timeout(Some(s)), Some(600.0), "{s}");
    }
    for s in [30.0, 180.0, 600.0] {
        assert_eq!(clamp_timeout(Some(s)), Some(s));
    }
    assert_eq!(clamp_timeout(Some(-1.0)), Some(-1.0));
    assert_eq!(clamp_timeout(None), None);
    assert_eq!(clamp_timeout(Some(0.0)), Some(30.0));
    assert_eq!(clamp_timeout(Some(-5.0)), Some(30.0));
}

#[test]
fn nul_redirects_rewritten() {
    for (input, want) in [
        ("tsc --noEmit > nul 2>&1", "tsc --noEmit > /dev/null 2>&1"),
        ("npm test >nul 2>nul", "npm test >/dev/null 2>/dev/null"),
        ("some-tool >> NUL", "some-tool >> /dev/null"),
        ("ssh host cmd < nul", "ssh host cmd < /dev/null"),
        ("cat nul.txt > out.log", "cat nul.txt > out.log"),
        ("echo nul", "echo nul"),
        ("grep foo > nullable.ts", "grep foo > nullable.ts"),
    ] {
        assert_eq!(rewrite_windows_nul_redirects(input), want);
    }
}

#[test]
fn output_limit_from_env_value() {
    assert_eq!(command_output_limit(None), 50_000);
    assert_eq!(command_output_limit(Some("8000")), 8_000);
    assert_eq!(command_output_limit(Some("junk")), 50_000);
    assert_eq!(command_output_limit(Some("10")), 50_000);
}

#[test]
fn buffer_strips_split_color_sequence() {
    let mut b = BoundedOutputBuffer::new(100, None);
    b.append("\u{1b}[31");
    b.append("mhello\u{1b}[0m world");
    assert_eq!(b.format(), "hello world");
}

#[test]
fn buffer_keeps_head_and_tail() {
    let mut b = BoundedOutputBuffer::new(100, None);
    b.append(&format!("start-{}-end", "x".repeat(200)));
    let out = b.format();
    assert_eq!(out.chars().count(), 100);
    assert!(out.starts_with("start-") && out.ends_with("-end"));
    assert!(out.contains(TRUNCATION_MARKER));

    let mut b = BoundedOutputBuffer::new(100, None);
    b.append(&format!("start-{}-end", "\u{1b}[31mx\u{1b}[0m".repeat(200)));
    let out = b.format();
    assert_eq!(out.chars().count(), 100);
    assert!(!out.contains("\u{1b}["));
}

#[test]
fn buffer_many_chunks_bounded() {
    let mut b = BoundedOutputBuffer::new(100, None);
    for i in 0..1000 {
        b.append(&format!("chunk-{i:04}"));
    }
    let out = b.format();
    assert!(out.chars().count() <= 100);
    assert!(out.starts_with("chunk-0000") && out.ends_with("chunk-0999"));
    assert!(b.retained_len() <= 100);
}

fn spill_to(path: PathBuf, cap: usize, ctx_exe: Option<&str>) -> Option<SpillOptions> {
    Some(SpillOptions {
        path: Box::new(move || path),
        cap_bytes: cap,
        ctx_exe: ctx_exe.map(str::to_string),
    })
}

#[test]
fn spill_small_output_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("out.log");
    let mut b = BoundedOutputBuffer::new(50_000, spill_to(file.clone(), 10_000_000, None));
    b.append("small output");
    assert_eq!(b.format(), "small output");
    assert!(!file.exists());
}

fn long_colored() -> Vec<String> {
    let text = format!(
        "{}\u{1b}[31m{}\u{1b}[0m{}",
        "H".repeat(1000),
        "M".repeat(60_000),
        "T".repeat(4000)
    );
    let chars: Vec<char> = text.chars().collect();
    chars
        .chunks(7000)
        .map(|c| c.iter().collect::<String>())
        .collect()
}

#[test]
fn spill_writes_full_text_and_previews() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("spill").join("out.log");
    let mut b = BoundedOutputBuffer::new(50_000, spill_to(file.clone(), 10_000_000, None));
    for chunk in long_colored() {
        b.append(&chunk);
    }
    let want = format!(
        "{}{}{}",
        "H".repeat(1000),
        "M".repeat(60_000),
        "T".repeat(4000)
    );
    assert_eq!(std::fs::read_to_string(&file).unwrap(), want);
    let out = b.format();
    assert!(out.starts_with(&format!("{}\n", "H".repeat(1000))));
    assert!(out.ends_with(&format!("\n{}", "T".repeat(2000))));
    assert!(out.contains(&format!("Full output file: {}", file.display())));
    assert!(out.contains("65,000 chars total"));
    assert!(!out.contains("MMMM"));
    assert!(!out.contains("ctx file"));
    assert!(out.chars().count() < 3500, "{}", out.chars().count());
}

#[test]
fn spill_offers_ctx_when_exe_known() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("out.log");
    let mut b = BoundedOutputBuffer::new(
        50_000,
        spill_to(file.clone(), 10_000_000, Some("C:/bin/saengharness.exe")),
    );
    for chunk in long_colored() {
        b.append(&chunk);
    }
    assert!(b.format().contains(&format!(
        "\"C:/bin/saengharness.exe\" ctx file {} --intent",
        file.display()
    )));
}

#[test]
fn spill_write_failure_falls_back_to_preview() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("blocker"), "file").unwrap();
    let file = dir.path().join("blocker").join("out.log");
    let mut b = BoundedOutputBuffer::new(50_000, spill_to(file, 10_000_000, None));
    b.append(&format!("start-{}-end", "x".repeat(60_000)));
    let out = b.format();
    assert!(out.contains("Full output file: none"));
    assert!(out.starts_with("start-") && out.ends_with("-end"));
}

#[test]
fn spill_capped() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("out.log");
    let mut b = BoundedOutputBuffer::new(50_000, spill_to(file.clone(), 80_000, None));
    for _ in 0..20 {
        b.append(&"y".repeat(10_000));
    }
    assert_eq!(std::fs::metadata(&file).unwrap().len(), 80_000);
    let out = b.format();
    assert!(out.contains("first 80,000 bytes only"));
    assert!(out.contains("200,000 chars total"));
}

#[test]
fn spill_path_shape() {
    let p = terminal::terminal_output_spill_path("stdout");
    assert!(p.starts_with(std::env::temp_dir().join("saengharness-terminal-output")));
    let name = p.file_name().unwrap().to_string_lossy().into_owned();
    assert!(name.ends_with("-stdout.log"), "{name}");
    assert!(name.contains(&format!("-{}-", std::process::id())));
}

#[test]
fn terminal_input_validation() {
    let err = terminal::parse_args(&json!({"command": ""})).unwrap_err();
    assert_eq!(
        err,
        ToolError::Invalid(
            "Invalid parameters for run_terminal_command:\n- command: Command cannot be empty"
                .into()
        )
    );
    let args = terminal::parse_args(&json!({"command": "ls"})).unwrap();
    assert_eq!(args.timeout_seconds, Some(30.0));
    let args = terminal::parse_args(&json!({"command": "ls", "timeout_seconds": 9999})).unwrap();
    assert_eq!(args.timeout_seconds, Some(600.0));
    assert!(terminal::parse_args(&json!({"command": "ls", "process_type": "LATER"})).is_err());
}

/// Feedback theme 20's S line (docs/llm-feedback-triage.md): the BACKGROUND start message names
/// the one escape for a run longer than the turn (the keeper), since detached children die too.
#[test]
fn the_background_start_message_names_the_keep_escape() {
    let m = terminal::BACKGROUND_STARTED;
    assert!(
        m.contains("Background tasks end when this turn ends"),
        "{m}"
    );
    assert!(m.contains("detached children included"), "{m}");
    assert!(
        m.contains("keep start <name> -- <cmd>") && m.contains("keep log <name>"),
        "{m}"
    );
    assert!(!m.contains("schtasks"), "{m}");
}

/// Feedback L#17 (docs/llm-feedback-triage.md theme 18): `timeout` and `cmd` are read as
/// `timeout_seconds` and `command` (the real key wins), and the strict-key check lets them through.
#[test]
fn terminal_takes_timeout_and_cmd_as_aliases() {
    let args = terminal::parse_args(&json!({"cmd": "ls", "timeout": 90})).unwrap();
    assert_eq!(args.command, "ls");
    assert_eq!(args.timeout_seconds, Some(90.0));
    let args = terminal::parse_args(
        &json!({"command": "pwd", "cmd": "ls", "timeout": 90, "timeout_seconds": 5}),
    )
    .unwrap();
    assert_eq!(args.command, "pwd");
    assert_eq!(args.timeout_seconds, Some(5.0));
    let tool = terminal::RunTerminalCommand;
    assert_eq!(tool.aliases(), &["cmd", "timeout"]);
    assert!(
        harness::tools::unrecognized_keys(
            "run_terminal_command",
            &tool.def().parameters,
            tool.aliases(),
            &json!({"cmd": "ls", "timeout": 1})
        )
        .is_none()
    );
}

/// Feedback theme 2 (docs/llm-feedback-triage.md): an optional `stdin` string reaches the
/// process verbatim, so a script body needs no shell quoting; a long echoed `command` is cut.
#[test]
fn terminal_parses_stdin_and_cuts_a_long_echoed_command() {
    let args =
        terminal::parse_args(&json!({"command": "python -", "stdin": "print('a')\n"})).unwrap();
    assert_eq!(args.stdin.as_deref(), Some("print('a')\n"));
    assert_eq!(
        terminal::parse_args(&json!({"command": "ls"}))
            .unwrap()
            .stdin,
        None
    );
    let err = terminal::parse_args(&json!({"command": "ls", "stdin": 5})).unwrap_err();
    assert!(
        matches!(&err, ToolError::Invalid(m) if m.contains("- stdin: Invalid input: expected string, received number")),
        "{err:?}"
    );
    let short = "echo hi";
    assert_eq!(terminal::echoed_command(short), short);
    let long = "x".repeat(500);
    let echoed = terminal::echoed_command(&long);
    assert!(echoed.starts_with(&"x".repeat(200)), "{echoed}");
    assert!(echoed.ends_with("… (500 chars)"), "{echoed}");
    assert!(echoed.chars().count() < 230, "{echoed}");
}

/// Feedback theme 4 (#1, docs/llm-feedback-triage.md): an omitted `timeout_seconds` is 30 s
/// except for a build/test runner, whose default is the 300 s heuristic; an explicit value wins.
#[test]
fn terminal_default_timeout_is_longer_for_build_and_test_runners() {
    for cmd in [
        "cargo test -p bot",
        "npm test",
        "pnpm run build",
        "npx tsc --noEmit",
        "RUST_LOG=info cargo build",
        "\"$USERPROFILE/.cargo/bin/cargo.exe\" xtask check-fmt",
        "cd crates && cargo check",
        "pytest -q",
        "git commit -m x",
        "git -C d merge b",
        "git -c core.x=1 push",
        "git rebase main",
    ] {
        let args = terminal::parse_args(&json!({"command": cmd})).unwrap();
        assert_eq!(
            args.timeout_seconds,
            Some(terminal::RUNNER_DEFAULT_TIMEOUT_SECONDS),
            "{cmd}"
        );
    }
    for cmd in [
        "ls",
        "git status",
        "git diff",
        "git -C d log",
        "echo cargo",
        "python x.py",
    ] {
        let args = terminal::parse_args(&json!({"command": cmd})).unwrap();
        assert_eq!(args.timeout_seconds, Some(30.0), "{cmd}");
    }
    let args =
        terminal::parse_args(&json!({"command": "cargo test", "timeout_seconds": 5})).unwrap();
    assert_eq!(args.timeout_seconds, Some(5.0));
    assert!(
        terminal::BACKGROUND_STARTED.contains("do not add `&`"),
        "{}",
        terminal::BACKGROUND_STARTED
    );
}

/// Feedback theme 6 (#16 #34, docs/llm-feedback-triage.md): the shell child's env has none of
/// the bot's own namespace or secret-named vars, but keeps what the harness tools themselves
/// need there and every ordinary var; tool stdout has secret shapes redacted.
#[test]
fn terminal_scrubs_the_bots_namespace_and_secrets_from_the_child_env() {
    let base = [
        ("PATH", "/usr/bin"),
        ("HOME", "/home/me"),
        ("SAENGHARNESS_LLM_HEADERS", "x"),
        ("SAENGHARNESS_MEMORY_DB", "db"),
        ("ANVIL_DEFAULT_PROFILE", "p"),
        ("HARNESS_LOG_LEVEL", "debug"),
        ("DEEPSEEK_API_KEY", "sk-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"),
        ("DISCORD_BOT_TOKEN", "t"),
        ("AZDO_PAT", "p"),
        ("MY_PASSWORD", "p"),
        ("CLAUDE_CONFIG_DIR", "/acct"),
        ("SAENGHARNESS_CTX_EXE", "ctx.exe"),
        ("RUST_LOG", "info"),
        ("PATHEXT", ".EXE"),
    ];
    let (kept, dropped) =
        terminal::scrub_env(base.iter().map(|(k, v)| (k.to_string(), v.to_string())));
    let kept: Vec<&str> = kept.iter().map(|(k, _)| k.as_str()).collect();
    assert_eq!(
        kept,
        [
            "PATH",
            "HOME",
            "SAENGHARNESS_CTX_EXE",
            "RUST_LOG",
            "PATHEXT"
        ],
        "{kept:?}"
    );
    assert_eq!(dropped, 9);
    // Case-insensitive on Windows: `saengharness_x` is the same var.
    let (kept, _) = terminal::scrub_env([("saengharness_x".to_string(), "1".to_string())]);
    assert_eq!(kept.len(), usize::from(!cfg!(windows)));

    let mut buf = BoundedOutputBuffer::new(1_000, None);
    buf.append("token sk-ant-abcdefghijklmnopqrstuvwxyz0123 and GITHUB_TOKEN=ghp_000000000000000000000000000000000000 end\n");
    let out = buf.format();
    assert!(out.contains("[redacted:anthropic-key]"), "{out}");
    assert!(
        !out.contains("sk-ant-") && !out.contains("ghp_0000"),
        "{out}"
    );
    assert!(out.ends_with(" end\n"), "{out}");
}

#[tokio::test]
async fn task_tools_report_an_unknown_task_and_need_an_id() {
    let dir = tempfile::tempdir().unwrap();
    for input in [
        json!({"task_id": "bg-none"}),
        json!({"task_id": "bg-none", "stop": true}),
    ] {
        let tool = &TaskOutput;
        let out = tool.call(input, &ctx(dir.path())).await.unwrap();
        assert_eq!(out, r#"{"errorMessage":"No background task \"bg-none\""}"#);
        let err = tool.call(json!({}), &ctx(dir.path())).await.unwrap_err();
        assert!(
            matches!(&err, ToolError::Invalid(m) if m.contains("- task_id: Invalid input: expected string, received undefined")),
            "{err:?}"
        );
    }
}

/// Triage item 2 (W1-A4): the dir a command runs in when the turn's cwd was removed.
#[test]
fn a_removed_root_falls_back_to_a_live_dir() {
    let tmp = tempfile::tempdir().unwrap();
    let t = tmp.path();
    for d in ["repo", "repo-wt", "plain", "gitted/sub"] {
        std::fs::create_dir_all(t.join(d)).unwrap();
    }
    std::fs::create_dir(t.join("gitted/.git")).unwrap();
    let fb = |root: PathBuf, arg: Option<&str>| terminal::cwd_fallback(&root, arg).map(|f| f.0);
    // main-checkout layout `<main>-wt/<branch>`
    assert_eq!(fb(t.join("repo-wt/gone"), None), Some(t.join("repo")));
    // nearest existing ancestor
    assert_eq!(fb(t.join("plain/gone/deeper"), None), Some(t.join("plain")));
    // inside a git work tree the ancestor wins
    assert_eq!(
        fb(t.join("gitted/sub/gone"), None),
        Some(t.join("gitted/sub"))
    );
    // an existing root, an absolute cwd argument: no fallback
    assert_eq!(fb(t.join("plain"), None), None);
    let abs = t.join("nowhere");
    assert_eq!(fb(t.join("plain/gone"), abs.to_str()), None);
    assert_eq!(fb(t.join("plain/gone"), Some("sub")), Some(t.join("plain")));
}

#[cfg(windows)]
mod bash {
    use super::*;

    async fn run(root: &Path, input: Value) -> String {
        terminal::RunTerminalCommand
            .call(input, &ctx(root))
            .await
            .unwrap()
    }

    async fn start(root: &Path, command: &str) -> String {
        let v = parse(
            &run(
                root,
                json!({"command": command, "process_type": "BACKGROUND"}),
            )
            .await,
        );
        assert_eq!(v["command"], command);
        v["taskId"].as_str().expect("taskId").to_string()
    }

    async fn output(root: &Path, id: &str, wait: f64) -> Value {
        parse(
            &TaskOutput
                .call(json!({"task_id": id, "wait_seconds": wait}), &ctx(root))
                .await
                .unwrap(),
        )
    }

    #[tokio::test]
    async fn a_finished_task_output_carries_one_evidence_id() {
        let dir = tempfile::tempdir().unwrap();
        let child = dir.path().join("agents").join("coder-1");
        std::fs::create_dir_all(&child).unwrap();
        let cctx = ToolCtx {
            session_dir: child.clone(),
            ..ctx(dir.path())
        };
        let started = terminal::RunTerminalCommand
            .call(
                json!({"command": "echo hi; echo last", "process_type": "BACKGROUND"}),
                &cctx,
            )
            .await
            .unwrap();
        let id = parse(&started)["taskId"].as_str().unwrap().to_string();
        let call = json!({"task_id": id, "wait_seconds": 20});
        let first = parse(&TaskOutput.call(call.clone(), &cctx).await.unwrap());
        assert_eq!(first["status"], "exited");
        assert_eq!(first["evidenceId"], "E1", "{first}");
        let again = parse(&TaskOutput.call(call, &cctx).await.unwrap());
        assert_eq!(again["evidenceId"], "E1", "{again}");
        let rows = harness::brief::read_evidence(&child);
        assert_eq!(rows.len(), 1);
        assert_eq!(
            (rows[0].exit, rows[0].last_line.as_str()),
            (Some(0), "last")
        );
        // A top-level session gets no id.
        let top = parse(
            &TaskOutput
                .call(json!({"task_id": id}), &ctx(dir.path()))
                .await
                .unwrap(),
        );
        assert!(top.get("evidenceId").is_none(), "{top}");
    }

    #[tokio::test]
    async fn background_returns_at_once_and_task_output_waits_for_exit() {
        let dir = tempfile::tempdir().unwrap();
        let t = std::time::Instant::now();
        let id = start(dir.path(), "echo start; sleep 2; echo end").await;
        assert!(
            t.elapsed() < Duration::from_millis(1500),
            "{:?}",
            t.elapsed()
        );
        let running = output(dir.path(), &id, 0.0).await;
        assert_eq!(running["status"], "running");
        // Feedback theme 4 (L#8): a running report says how long it has run, so slow and hung
        // are distinguishable without a stopwatch.
        let elapsed = running["elapsed_s"].as_f64().expect("elapsed_s");
        assert!((0.0..5.0).contains(&elapsed), "{running}");
        let v = output(dir.path(), &id, 20.0).await;
        assert_eq!(v["taskId"], id.as_str());
        assert_eq!(v["status"], "exited");
        assert_eq!(v["exitCode"], 0);
        assert_eq!(v["stdout"], "start\nend\n");
        assert!(v["elapsed_s"].as_f64().is_some_and(|e| e >= 2.0), "{v}");
    }

    /// Feedback theme 2: the `stdin` body reaches `python -` verbatim, quotes and backslashes
    /// included, and the echoed `command` is the short one.
    #[tokio::test]
    async fn stdin_feeds_the_process_body_without_shell_quoting() {
        let dir = tempfile::tempdir().unwrap();
        let body = "import sys\nprint('it''s \\\\ `tick` \"dq\"', len(sys.argv))\n";
        let v = parse(
            &run(
                dir.path(),
                json!({"command": "python -", "stdin": body, "timeout_seconds": 60}),
            )
            .await,
        );
        assert_eq!(v["exitCode"], 0, "{v}");
        assert_eq!(
            v["stdout"].as_str().unwrap().replace("\r\n", "\n"),
            "its \\ `tick` \"dq\" 1\n",
            "{v}"
        );
        assert_eq!(v["command"], "python -");
        // Theme 6: the child sees no bot namespace even when the host (this test process, under
        // a harness turn) has it; the command's own export is the one `SAENGHARNESS_` var left, and
        // the kept exceptions (mirror of the private `KEPT_ENV_VARS` in src/tools/terminal.rs:
        // `SAENGHARNESS_CTX_EXE`, `SAENGHARNESS_KEEP_URL|TOKEN|EXE`; keep in sync) and
        // `SAENGHARNESS_SCRATCH` (the one the tool sets) are excluded from the count.
        let v = parse(
            &run(
                dir.path(),
                json!({"command": "export SAENGHARNESS_PROBE=1; env | grep '^SAENGHARNESS_' | grep -vc '^SAENGHARNESS_CTX_EXE=\\|^SAENGHARNESS_KEEP_URL=\\|^SAENGHARNESS_KEEP_TOKEN=\\|^SAENGHARNESS_KEEP_EXE=\\|^SAENGHARNESS_HOOK_IN_PLACE=\\|^SAENGHARNESS_SCRATCH='; env | grep -c '^ANVIL_\\|^HARNESS_\\|^DISCORD_BOT_TOKEN='"}),
            )
            .await,
        );
        assert_eq!(
            v["stdout"].as_str().unwrap().replace("\r\n", "\n"),
            "1\n0\n",
            "{v}"
        );
    }

    #[tokio::test]
    async fn task_output_stop_kills_a_running_task_and_keeps_its_output() {
        let dir = tempfile::tempdir().unwrap();
        let id = start(dir.path(), "echo up; sleep 30").await;
        tokio::time::sleep(Duration::from_millis(800)).await;
        let v = parse(
            &TaskOutput
                .call(json!({"task_id": id, "stop": true}), &ctx(dir.path()))
                .await
                .unwrap(),
        );
        assert_eq!(v["status"], "killed");
        assert_eq!(v["stdout"], "up\n");
        assert_eq!(output(dir.path(), &id, 5.0).await["status"], "killed");
        let again = parse(
            &TaskOutput
                .call(json!({"task_id": id, "stop": true}), &ctx(dir.path()))
                .await
                .unwrap(),
        );
        assert_eq!(again["message"], "Task already finished");
    }

    /// Feedback #2 / L#51 (docs/llm-feedback-triage.md theme 18): the shell child gets
    /// `GIT_EDITOR=true` (an interactive git step cannot hang on an editor) and, on Windows,
    /// `PYTHONUTF8=1` + `PYTHONIOENCODING=utf-8` (a heredoc Python script reads UTF-8, not cp1252).
    #[tokio::test]
    async fn the_shell_child_gets_git_editor_and_python_utf8() {
        let dir = tempfile::tempdir().unwrap();
        let v = parse(
            &run(
                dir.path(),
                json!({"command": "echo GIT_EDITOR=$GIT_EDITOR PYTHONUTF8=$PYTHONUTF8 PYTHONIOENCODING=$PYTHONIOENCODING"}),
            )
            .await,
        );
        assert_eq!(
            v["stdout"],
            "GIT_EDITOR=true PYTHONUTF8=1 PYTHONIOENCODING=utf-8\n"
        );
    }

    /// Triage item 5: every shell gets `SAENGHARNESS_SCRATCH`, a per-session dir that exists and
    /// lies outside the tree; two sessions get two dirs; a BACKGROUND shell sees it too.
    #[tokio::test]
    async fn the_shell_child_gets_a_per_session_scratch_dir_outside_the_tree() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("s1"), dir.path().join("s2"));
        let scratch_of = |session: &Path| {
            let c = ToolCtx {
                session_dir: session.to_path_buf(),
                ..ctx(dir.path())
            };
            async move {
                let out = terminal::RunTerminalCommand
                    .call(json!({"command": "echo \"$SAENGHARNESS_SCRATCH\""}), &c)
                    .await
                    .unwrap();
                PathBuf::from(parse(&out)["stdout"].as_str().unwrap().trim())
            }
        };
        let (da, db) = (scratch_of(&a).await, scratch_of(&b).await);
        assert!(da.is_dir() && db.is_dir(), "{da:?} {db:?}");
        assert_ne!(da, db);
        assert!(!da.starts_with(dir.path()), "{da:?} is inside the tree");
        assert_eq!(da, scratch_of(&a).await, "stable per session");
        assert_eq!(
            terminal::scratch_dir(&a)
                .to_string_lossy()
                .replace('\\', "/"),
            da.to_string_lossy().replace('\\', "/")
        );
        let _ = std::fs::remove_dir_all(&da);
        let _ = std::fs::remove_dir_all(&db);
    }

    #[tokio::test]
    async fn stop_all_kills_every_running_task_of_its_registry() {
        let dir = tempfile::tempdir().unwrap();
        let reg = Registry::default();
        let id = reg
            .start("sleep 30", dir.path().to_path_buf(), None)
            .unwrap();
        assert_eq!(reg.stop_all(), 1);
        let v = parse(&reg.output(&id, Duration::from_secs(5)).await.unwrap());
        assert_eq!(v["status"], "killed");
        assert_eq!(reg.stop_all(), 0);
        let _ = background::global();
    }

    /// Feedback item 10: an unquoted `|` pipe without pipefail reports the exit-code caveat.
    #[tokio::test]
    async fn pipe_without_pipefail_gets_an_exit_code_note() {
        let dir = tempfile::tempdir().unwrap();
        let note = |cmd: &'static str| {
            let p = dir.path().to_path_buf();
            async move {
                parse(&run(&p, json!({"command": cmd})).await)
                    .get("exitCode_note")
                    .cloned()
            }
        };
        assert!(note("echo hi | cat").await.is_some());
        assert!(note("set -o pipefail; echo hi | cat").await.is_none());
        assert!(note("false || echo b").await.is_none());
        assert!(note("echo 'a|b'").await.is_none());
    }

    #[tokio::test]
    async fn echo_returns_ordered_result() {
        let dir = tempfile::tempdir().unwrap();
        let out = run(dir.path(), json!({"command": "echo hello"})).await;
        assert_eq!(
            out,
            r#"{"command":"echo hello","stdout":"hello\n","exitCode":0}"#
        );
    }

    #[tokio::test]
    async fn a_removed_root_runs_in_the_fallback_dir_and_says_so() {
        let tmp = tempfile::tempdir().unwrap();
        let t = tmp.path();
        std::fs::create_dir_all(t.join("repo-wt")).unwrap();
        std::fs::create_dir_all(t.join("repo")).unwrap();
        std::fs::create_dir_all(t.join("plain")).unwrap();
        write(t, "repo/marker-main", "");
        write(t, "plain/marker-plain", "");
        let cmd = json!({"command": "ls"});
        let v = parse(&run(&t.join("repo-wt/gone"), cmd.clone()).await);
        assert!(v["stdout"].as_str().unwrap().contains("marker-main"), "{v}");
        assert_eq!(v["cwd_fallback"], t.join("repo").display().to_string());
        let v = parse(&run(&t.join("plain/gone"), cmd.clone()).await);
        assert!(
            v["stdout"].as_str().unwrap().contains("marker-plain"),
            "{v}"
        );
        assert_eq!(v["cwd_fallback"], t.join("plain").display().to_string());
        // a live root: no key; a missing absolute cwd: spawn fails as before
        let v = parse(&run(&t.join("plain"), cmd).await);
        assert!(v.get("cwd_fallback").is_none(), "{v}");
        let gone = t.join("nowhere").display().to_string();
        let v = parse(&run(&t.join("plain/gone"), json!({"command": "ls", "cwd": gone})).await);
        assert!(v.get("cwd_fallback").is_none(), "{v}");
        assert!(v.to_string().contains("Failed to spawn"), "{v}");
    }

    #[tokio::test]
    async fn stderr_and_exit_code() {
        let dir = tempfile::tempdir().unwrap();
        let v = parse(&run(dir.path(), json!({"command": "echo oops >&2; exit 3"})).await);
        assert_eq!(v["stdout"], "");
        assert_eq!(v["stderr"], "oops\n");
        assert_eq!(v["exitCode"], 3);
    }

    #[tokio::test]
    async fn cwd_relative_to_root_and_nul_rewritten() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("sub")).unwrap();
        let v = parse(
            &run(
                dir.path(),
                json!({"command": "basename \"$PWD\" > nul; basename \"$PWD\"", "cwd": "sub"}),
            )
            .await,
        );
        assert_eq!(v["stdout"], "sub\n");
        assert_eq!(
            v["command"],
            "basename \"$PWD\" > /dev/null; basename \"$PWD\""
        );
        assert!(!dir.path().join("sub").join("nul").exists());
    }

    #[tokio::test]
    async fn timeout_reports_and_returns_fast() {
        let dir = tempfile::tempdir().unwrap();
        let started = std::time::Instant::now();
        let out = run(
            dir.path(),
            json!({"command": "sleep 30", "timeout_seconds": 1}),
        )
        .await;
        assert_eq!(
            out,
            r#"{"command":"sleep 30","stdout":"","errorMessage":"Command timed out after 1 seconds"}"#
        );
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[tokio::test]
    async fn timeout_keeps_the_output_collected_so_far() {
        let dir = tempfile::tempdir().unwrap();
        let v = parse(
            &run(
                dir.path(),
                json!({"command": "echo partial; echo warn >&2; sleep 30", "timeout_seconds": 2}),
            )
            .await,
        );
        assert_eq!(v["errorMessage"], "Command timed out after 2 seconds");
        assert_eq!(v["stdout"], "partial\n");
        assert_eq!(v["stderr"], "warn\n");
    }

    #[tokio::test]
    async fn a_background_child_holding_the_pipe_does_not_stall_the_result() {
        let dir = tempfile::tempdir().unwrap();
        let started = std::time::Instant::now();
        let v = parse(
            &run(
                dir.path(),
                json!({"command": "sleep 6 & echo started", "timeout_seconds": 4}),
            )
            .await,
        );
        assert_eq!(v["stdout"], "started\n", "{v}");
        assert_eq!(v["exitCode"], 0);
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "{:?}",
            started.elapsed()
        );
    }

    /// Child half of `logs_never_carry_the_command_text`: runs one command with debug logs on.
    #[tokio::test]
    #[ignore]
    async fn log_probe_child() {
        if std::env::var("LOG_PROBE").is_err() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        run(
            dir.path(),
            json!({"command": "echo -H 'Authorization: Bearer probe-sekrit-7731' >/dev/null"}),
        )
        .await;
    }

    #[test]
    fn logs_never_carry_the_command_text() {
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "tools_exec::bash::log_probe_child",
                "--ignored",
                "--nocapture",
            ])
            .env("LOG_PROBE", "1")
            .env("HARNESS_LOG_LEVEL", "debug")
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("run_terminal_command: start"),
            "probe did not run: {stderr}"
        );
        assert!(!stderr.contains("probe-sekrit-7731"), "{stderr}");
        assert!(stderr.contains(r#""program":"echo""#), "{stderr}");
    }
}

#[test]
fn format_groups_by_file() {
    let raw = "src/a.ts:12:const alpha = true\nsrc/a.ts:18:return alpha\nsrc/b.ts:3:export const beta = false";
    assert_eq!(
        format_code_search_output(raw, Some(3)),
        "Found 3 matches\nsrc/a.ts:\n  Line 12: const alpha = true\n  Line 18: return alpha\n\nsrc/b.ts:\n  Line 3: export const beta = false"
    );
    assert!(format_code_search_output(raw, Some(1)).starts_with("Found 1 matches\n"));
    assert!(
        format_code_search_output("file:1:hit\nfile-10-text", None)
            .starts_with("Found 1 matches\n")
    );
    assert_eq!(format_code_search_output("", None), "Found 0 matches");
    assert_eq!(
        format_code_search_output("my-file_v2.ts:4:a:5:b\n--\nno separator", None),
        "Found 1 matches\nmy-file_v2.ts:\n  Line 4: a:5:b\nno separator"
    );
}

#[test]
fn flags_split_like_ts() {
    assert_eq!(
        split_flags("-g '*.ts'  -g \"!*.test.ts\" -i"),
        vec!["-g", "*.ts", "-g", "!*.test.ts", "-i"]
    );
}

fn tree() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(
        root,
        "src/a.ts",
        "import foo from \"bar\"\nconst x = 1\nfoo()\nfoo()\nfoo()\n",
    );
    write(root, "src/b.py", "foo = 2\n");
    write(root, "src/note.ts", "note foo\n");
    write(root, "build/out.ts", "foo built\n");
    write(root, ".gitignore", "build/\n");
    std::fs::create_dir(root.join(".git")).unwrap();
    write(root, ".github/ci.yml", "foo: ci\n");
    write(root, ".hidden/x.ts", "foo hidden\n");
    dir
}

async fn search(root: &Path, input: Value) -> Value {
    parse(&CodeSearch.call(input, &ctx(root)).await.unwrap())
}

fn sep(p: &str) -> String {
    p.replace('/', std::path::MAIN_SEPARATOR_STR)
}

#[tokio::test]
async fn search_respects_gitignore_and_hidden() {
    let dir = tree();
    let v = search(dir.path(), json!({"pattern": "foo"})).await;
    let out = v["stdout"].as_str().unwrap();
    assert!(out.starts_with("Found 7 matches\n"), "{out}");
    assert!(out.contains(&format!(
        "{}:\n  Line 1: import foo from \"bar\"",
        sep("./src/a.ts")
    )));
    assert!(out.contains(&sep(".github/ci.yml")), "{out}");
    assert!(!out.contains("built") && !out.contains("hidden"), "{out}");
    assert_eq!(v["message"], "Exit code: 0");
    assert!(v.get("stderr").is_none());
}

#[tokio::test]
async fn search_from_a_wrapper_root_enters_the_nested_repos_it_ignores() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    // `C:/1/Wrapper` + `Demo Project/` (owner, 2026-10-27).
    std::fs::create_dir(root.join(".git")).unwrap();
    write(
        root,
        ".gitignore",
        "inner/
plain/
",
    );
    write(
        root, "top.ts", "foo top
",
    );
    write(
        root,
        "plain/p.ts",
        "foo plain
",
    );
    std::fs::create_dir_all(root.join("inner/.git")).unwrap();
    write(
        root,
        "inner/.gitignore",
        "dist/
",
    );
    write(
        root,
        "inner/src/a.ts",
        "foo inner
",
    );
    write(
        root,
        "inner/dist/b.js",
        "foo dist
",
    );
    write(
        root,
        "inner/node_modules/m/c.js",
        "foo module
",
    );
    write(
        root,
        "inner/deep/.git",
        "gitdir: ../../.git/modules/deep
",
    );
    write(
        root,
        "inner/deep/d.ts",
        "foo deep
",
    );
    let v = search(root, json!({"pattern": "foo"})).await;
    let out = v["stdout"].as_str().unwrap();
    assert!(out.contains(&sep("inner/src/a.ts")), "{out}");
    assert!(out.contains(&sep("inner/deep/d.ts")), "{out}");
    assert!(out.contains("top.ts"), "{out}");
    for hidden in ["plain", "dist", "module"] {
        assert!(
            !out.contains(&format!("foo {hidden}")),
            "{hidden} leaked: {out}"
        );
    }
    assert!(
        out.starts_with(
            "Found 3 matches
"
        ),
        "{out}"
    );
    // A path inside the nested repo searches it as before.
    let v = search(root, json!({"pattern": "foo", "cwd": "inner"})).await;
    let out = v["stdout"].as_str().unwrap();
    assert!(
        out.starts_with(
            "Found 2 matches
"
        ),
        "{out}"
    );
}

#[tokio::test]
async fn search_never_returns_env_secrets_or_ignored_files_unless_read_allowed() {
    let dir = tree();
    let root = dir.path();
    write(root, ".env", "foo=secret_token\n");
    write(root, "src/.env.local", "foo=local_secret\n");
    write(root, ".env.example", "foo=placeholder\n");
    let bypass = json!({"pattern": "foo", "flags": "--no-ignore --hidden"});
    let v = search(root, bypass.clone()).await;
    let out = v["stdout"].as_str().unwrap();
    assert!(!out.contains("secret"), "env secret leaked: {out}");
    assert!(!out.contains("built"), "gitignored file leaked: {out}");
    assert!(
        out.contains("hidden"),
        "a plain hidden file stays searchable: {out}"
    );
    let v = search(root, json!({"pattern": "foo", "cwd": ".env"})).await;
    assert!(
        !v.to_string().contains("secret"),
        "explicit .env leaked: {v}"
    );
    // The read allow-list opens ignored files, never `.env` secrets.
    let mut open = ctx(root);
    open.read_allow_all = true;
    let v = parse(&CodeSearch.call(bypass.clone(), &open).await.unwrap());
    let out = v["stdout"].as_str().unwrap();
    assert!(out.contains("built") && !out.contains("secret"), "{out}");
    let mut build_only = ctx(root);
    build_only.read_allow = vec![root.join("build")];
    let v = parse(&CodeSearch.call(bypass, &build_only).await.unwrap());
    let out = v["stdout"].as_str().unwrap();
    assert!(out.contains("built") && !out.contains("secret"), "{out}");
}

#[tokio::test]
async fn search_context_and_per_file_limit() {
    let dir = tree();
    let v = search(
        dir.path(),
        json!({"pattern": "foo\\(", "flags": "-B 1", "maxResults": 2, "cwd": "src"}),
    )
    .await;
    let out = v["stdout"].as_str().unwrap();
    assert!(out.starts_with("Found 2 matches\n"), "{out}");
    assert!(
        out.contains("  Line 2: const x = 1\n  Line 3: foo()\n  Line 4: foo()"),
        "{out}"
    );
    assert!(
        out.contains(&format!(
            "[Results limited to 2 per file. Truncated files:\n{}: limited to 2 results per file]",
            sep("./a.ts")
        )),
        "{out}"
    );
}

#[tokio::test]
async fn search_flags_glob_type_case() {
    let dir = tree();
    let v = search(dir.path(), json!({"pattern": "FOO", "flags": "-i -g *.py"})).await;
    assert!(
        v["stdout"]
            .as_str()
            .unwrap()
            .starts_with("Found 1 matches\n")
    );
    let v = search(
        dir.path(),
        json!({"pattern": "foo", "flags": "--type-not ts -T yaml"}),
    )
    .await;
    assert!(v["stdout"].as_str().unwrap().contains("b.py"), "{v}");
    assert!(!v["stdout"].as_str().unwrap().contains("a.ts"), "{v}");
    let v = search(
        dir.path(),
        json!({"pattern": "foo", "flags": "-l", "cwd": "src"}),
    )
    .await;
    assert!(
        v["stdout"].as_str().unwrap().contains(&sep("./note.ts")),
        "{v}"
    );
}

#[tokio::test]
async fn search_file_cwd_and_no_match() {
    let dir = tree();
    let v = search(dir.path(), json!({"pattern": "foo", "cwd": "src/note.ts"})).await;
    assert_eq!(v["stdout"], "Found 1 matches\nnote.ts:\n  Line 1: note foo");
    let v = search(dir.path(), json!({"pattern": "zzz_nothing"})).await;
    assert_eq!(v["stdout"], "Found 0 matches");
    assert_eq!(v["message"], "Exit code: 1");
}

#[tokio::test]
async fn search_invalid_cwd() {
    let dir = tree();
    let v = search(
        dir.path(),
        json!({"pattern": "foo", "cwd": "src/no-such-dir"}),
    )
    .await;
    let msg = v["errorMessage"].as_str().unwrap();
    assert!(msg.contains("no-such-dir") && msg.contains("is not an existing directory"));
    assert!(!msg.contains("rg.exe") && !msg.contains("ripgrep"));
}

#[tokio::test]
async fn code_search_recursive_flag_is_noop_and_only_matching_rejected() {
    let dir = tree();
    let plain = search(dir.path(), json!({"pattern": "foo"})).await;
    for f in ["-r", "--recursive"] {
        let v = search(dir.path(), json!({"pattern": "foo", "flags": f})).await;
        assert_eq!(v["stdout"], plain["stdout"], "flag {f}");
        assert_eq!(v["message"], plain["message"], "flag {f}");
    }
    for f in ["-o", "--only-matching"] {
        let v = search(dir.path(), json!({"pattern": "foo", "flags": f})).await;
        assert_eq!(
            v["stderr"],
            "rg: -o (only-matching) is not supported; matches return whole lines\n"
        );
        assert_eq!(v["message"], "Exit code: 2");
    }
}

#[tokio::test]
async fn search_bad_flag_and_regex_exit_2() {
    let dir = tree();
    let v = search(dir.path(), json!({"pattern": "foo", "flags": "--bogus"})).await;
    assert_eq!(v["stderr"], "rg: unrecognized flag --bogus\n");
    assert_eq!(v["message"], "Exit code: 2");
    let v = search(dir.path(), json!({"pattern": "foo(", "flags": ""})).await;
    assert_eq!(v["message"], "Exit code: 2");
    let v = search(dir.path(), json!({"pattern": "-foo"})).await;
    assert_eq!(v["message"], "Exit code: 1");
}

#[tokio::test]
async fn search_global_limit_stops_early() {
    let dir = tree();
    let args = SearchArgs {
        pattern: "foo".into(),
        flags: None,
        cwd: None,
        max_results: 15,
    };
    let limits = SearchLimits {
        global_max_results: 3,
        ..SearchLimits::default()
    };
    let v = parse(&search::code_search(&ctx(dir.path()), args, limits).await);
    let out = v["stdout"].as_str().unwrap();
    assert!(out.starts_with("Found 3 matches\n"), "{out}");
    assert!(
        out.ends_with("\n\n[Global limit of 3 results reached.]"),
        "{out}"
    );
    assert_eq!(v["message"], "Stopped early after 3 match(es).");
}

#[test]
fn search_input_validation() {
    let err = search::parse_args(&json!({"pattern": ""})).unwrap_err();
    assert_eq!(
        err,
        ToolError::Invalid(
            "Invalid parameters for code_search:\n- pattern: Pattern cannot be empty".into()
        )
    );
    assert!(search::parse_args(&json!({"pattern": "x", "maxResults": 0})).is_err());
    assert!(search::parse_args(&json!({"pattern": "x", "maxResults": 1.5})).is_err());
    assert_eq!(
        search::parse_args(&json!({"pattern": "x"}))
            .unwrap()
            .max_results,
        15
    );
}

/// The owner's rules: no attribution trailer unless the repo gives one (was a placeholder).
#[test]
fn terminal_description_has_no_attribution_trailer() {
    let def = terminal::RunTerminalCommand.def();
    let desc = def.description.unwrap();
    assert!(
        !desc.contains("Co-Authored-By:"),
        "trailer still in description"
    );
    assert!(desc.contains("no attribution trailer"));
}

/// Owner 2026-11-16 (gate B): the file guards are off, so the description no longer tells the
/// model to treat everything outside the project as read-only; the git/install/deploy line stays.
#[test]
fn terminal_description_no_longer_calls_the_outside_of_the_project_read_only() {
    let desc = terminal::RunTerminalCommand.def().description.unwrap();
    assert!(!desc.contains("outside the project"), "{desc}");
    assert!(!desc.contains("read-only"), "{desc}");
    assert!(desc.contains("Never without explicit permission: install globally"));
    assert!(desc.contains("`git push`"));
}

/// Owner 2026-11-16 (gate B, with the guards off): a walked file over the `read_files` cap
/// (10 MB) is skipped, so a GB-sized text file never eats the search budget; the file the model
/// names as `cwd` is still searched whatever its size (rg's `--max-filesize` semantics).
#[tokio::test]
async fn a_walked_file_over_the_read_cap_is_skipped_but_an_explicit_one_is_searched() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(root, "small.txt", "needle here\n");
    // Text (no NUL: binary detection must not be what skips it), one byte over the cap.
    let mut f = std::io::BufWriter::new(std::fs::File::create(root.join("big.txt")).unwrap());
    let line = [b'x'; 1023];
    for _ in 0..10 * 1024 {
        f.write_all(&line).unwrap();
        f.write_all(b"\n").unwrap();
    }
    f.write_all(b"needle in the big file\n").unwrap();
    f.flush().unwrap();
    drop(f);
    let v = search(root, json!({"pattern": "needle"})).await;
    let out = v["stdout"].as_str().unwrap();
    assert!(out.contains("small.txt"), "{out}");
    assert!(!out.contains("big.txt"), "walked big file searched: {out}");
    let v = search(root, json!({"pattern": "needle", "cwd": "big.txt"})).await;
    let out = v["stdout"].as_str().unwrap();
    assert!(out.contains("needle in the big file"), "{out}");
}

mod shell_pick {
    use std::path::PathBuf;

    use harness::tools::shell::{self, GIT_BASH_PATH_ENV, Kind, Shell, Source, detect};

    fn env(pairs: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<String> {
        move |k: &str| {
            pairs
                .iter()
                .find(|(n, _)| *n == k)
                .map(|(_, v)| v.to_string())
        }
    }
    fn found(p: &str) -> impl Fn(Option<&str>) -> Result<PathBuf, String> + '_ {
        move |configured| Ok(PathBuf::from(configured.unwrap_or(p)))
    }
    fn missing(_: Option<&str>) -> Result<PathBuf, String> {
        Err("no bash".into())
    }
    fn on_path(p: &str) -> impl Fn() -> Option<PathBuf> + '_ {
        move || Some(PathBuf::from(p))
    }
    fn no_path_shell() -> Option<PathBuf> {
        None
    }
    fn ps() -> Result<PathBuf, String> {
        Ok(PathBuf::from("pwsh.exe"))
    }
    fn no_ps() -> Result<PathBuf, String> {
        Err("no powershell".into())
    }
    fn shell(kind: Kind, source: Source, exe: &str) -> Shell {
        Shell {
            kind,
            source,
            exe: exe.into(),
        }
    }

    #[test]
    fn git_bash_then_a_path_bash_then_powershell_only_on_windows() {
        // Git Bash wins over a PATH bash and over PowerShell.
        assert_eq!(
            detect(
                env(&[]),
                true,
                found("gitbash.exe"),
                on_path("path.exe"),
                ps
            ),
            Ok(shell(Kind::Bash, Source::GitBash, "gitbash.exe"))
        );
        // No Git Bash: the bash found on PATH, still a Bash.
        assert_eq!(
            detect(env(&[]), true, missing, on_path("path.exe"), ps),
            Ok(shell(Kind::Bash, Source::Path, "path.exe"))
        );
        // Neither: PowerShell on Windows.
        assert_eq!(
            detect(env(&[]), true, missing, no_path_shell, ps),
            Ok(shell(Kind::PowerShell, Source::PowerShell, "pwsh.exe"))
        );
        // Off Windows there is no PowerShell fallback; every cause is listed.
        let none = detect(env(&[]), false, missing, no_path_shell, ps).unwrap_err();
        assert!(
            none.contains("no shell: no bash; no bash or sh on PATH")
                && none.contains(GIT_BASH_PATH_ENV),
            "{none}"
        );
        // Windows with nothing at all names each cause.
        let both = detect(env(&[]), true, missing, no_path_shell, no_ps).unwrap_err();
        assert!(
            both.contains("no bash; no bash or sh on PATH; no powershell")
                && both.contains(GIT_BASH_PATH_ENV),
            "{both}"
        );
    }

    #[test]
    fn a_broken_configured_git_bash_is_an_error_not_a_fallback() {
        // The configured bash wins, even when PATH holds one.
        assert_eq!(
            detect(
                env(&[(GIT_BASH_PATH_ENV, r"D:\msys\bash.exe")]),
                true,
                found("x"),
                on_path("path.exe"),
                ps
            ),
            Ok(shell(Kind::Bash, Source::GitBash, r"D:\msys\bash.exe"))
        );
        // A broken configured bash never falls back to PATH or PowerShell.
        let broken = detect(
            env(&[(GIT_BASH_PATH_ENV, r"D:\gone\bash.exe")]),
            true,
            missing,
            on_path("path.exe"),
            ps,
        );
        assert_eq!(broken, Err("no bash".into()));
    }

    #[test]
    fn powershell_args_carry_the_script_as_utf16_base64() {
        use base64::Engine as _;
        let args = shell::args(&Kind::PowerShell, "Write-Output 'สวัสดี \"q\"'");
        assert_eq!(
            args[..6],
            [
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-ExecutionPolicy",
                "Bypass",
                "-EncodedCommand"
            ]
        );
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(args[6].to_str().unwrap())
            .unwrap();
        let units: Vec<u16> = bytes
            .chunks(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        let script = String::from_utf16(&units).unwrap();
        assert_eq!(
            script,
            shell::powershell_script("Write-Output 'สวัสดี \"q\"'")
        );
        assert!(
            script.contains("\nWrite-Output 'สวัสดี \"q\"'\n")
                && script.ends_with("exit $LASTEXITCODE")
        );
        assert_eq!(shell::args(&Kind::Bash, "ls"), ["-c", "ls"]);
    }

    #[test]
    fn the_powershell_description_drops_bash_advice() {
        let ps = harness::tools::terminal::description(true);
        let bash = harness::tools::terminal::description(false);
        assert!(bash.contains("commands run in bash on every OS"));
        assert!(
            !ps.contains("run in bash") && !ps.contains("<<'EOF'"),
            "{ps}"
        );
        assert!(
            ps.contains("Move-Item") && ps.contains("git commit -m @'"),
            "{ps}"
        );
        let info = harness::prompt::system_info_for(true);
        assert!(
            info.ends_with("Shell: powershell") && info.contains("no Git Bash"),
            "{info}"
        );
    }

    /// Real PowerShell on this machine: the script wrapper keeps stdout UTF-8 and the exit code.
    #[cfg(windows)]
    #[test]
    fn real_powershell_runs_the_encoded_script_with_its_exit_code() {
        let exe = common::process::Program::TerminalShell
            .resolve(&Default::default())
            .unwrap()
            .exe;
        let out = std::process::Command::new(&exe)
            .args(shell::args(
                &Kind::PowerShell,
                "Write-Output 'ok สวัสดี'; cmd /c exit 7",
            ))
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "ok สวัสดี");
        assert_eq!(
            out.status.code(),
            Some(7),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let failed = std::process::Command::new(&exe)
            .args(shell::args(
                &Kind::PowerShell,
                "Get-Item C:/definitely/not/here",
            ))
            .output()
            .unwrap();
        assert_eq!(failed.status.code(), Some(1));
    }
}

/// Owner 2026-10-30: `taskId` (the terminal reply's own key) reads as `task_id`.
#[tokio::test]
async fn task_output_takes_task_id_spelled_task_id_or_task_id_camel() {
    let dir = tempfile::tempdir().unwrap();
    assert!(TaskOutput.aliases().contains(&"taskId"));
    let out = TaskOutput
        .call(json!({"taskId": "bg-none"}), &ctx(dir.path()))
        .await
        .unwrap();
    assert_eq!(out, r#"{"errorMessage":"No background task \"bg-none\""}"#);
}

/// Owner 2026-10-30: `code_search` takes `flag` as `flags`, `context: N` as `-C N`, and `path`
/// as the search root (a folder) or the one file searched.
#[test]
fn code_search_reads_flag_context_and_path_aliases() {
    for key in ["flag", "context", "path"] {
        assert!(CodeSearch.aliases().contains(&key), "{key}");
    }
    let args = search::parse_args(&json!({"pattern": "x", "flag": "-i", "context": 2})).unwrap();
    assert_eq!(args.flags.as_deref(), Some("-i -C 2"));
    let args = search::parse_args(&json!({"pattern": "x", "path": "src"})).unwrap();
    assert_eq!(args.cwd.as_deref(), Some("src"));
    let both = search::parse_args(&json!({"pattern": "x", "flags": "-n", "flag": "-i"})).unwrap();
    assert_eq!(both.flags.as_deref(), Some("-n"), "the real key wins");
}

#[tokio::test]
async fn code_search_path_naming_a_file_searches_only_that_file() {
    let dir = tempfile::tempdir().unwrap();
    for (name, text) in [
        (
            "a.md",
            "needle a
",
        ),
        (
            "b.md",
            "needle b
",
        ),
    ] {
        std::fs::write(dir.path().join(name), text).unwrap();
    }
    let out = CodeSearch
        .call(
            json!({"pattern": "needle", "path": "a.md", "context": 1}),
            &ctx(dir.path()),
        )
        .await
        .unwrap();
    assert!(out.contains("needle a"), "{out}");
    assert!(!out.contains("needle b"), "{out}");
}

/// A context count that is not a number (short or long form) is an rg flag error, not a crash.
#[tokio::test]
async fn code_search_rejects_a_non_numeric_context_count() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("a.md"),
        "needle
",
    )
    .unwrap();
    for flags in ["-C x", "--max-count=y"] {
        let out = CodeSearch
            .call(
                json!({"pattern": "needle", "flags": flags}),
                &ctx(dir.path()),
            )
            .await
            .unwrap();
        assert!(out.contains("expected a number"), "{flags}: {out}");
    }
}

/// The shell child never sees `SAENGHARNESS_WORKSPACE`; an in-place parent yields the
/// hook-only `SAENGHARNESS_HOOK_IN_PLACE=1` for check-branch.
#[test]
fn scrub_env_drops_workspace_and_sets_hook_marker_when_in_place() {
    let run = |base: &[(&str, &str)]| {
        terminal::scrub_env(base.iter().map(|(k, v)| (k.to_string(), v.to_string()))).0
    };
    let kept = run(&[
        ("SAENGHARNESS_WORKSPACE", "in_place"),
        ("SAENGHARNESS_FOO", "x"),
    ]);
    assert_eq!(
        kept,
        vec![("SAENGHARNESS_HOOK_IN_PLACE".to_string(), "1".to_string())]
    );
    assert!(run(&[("SAENGHARNESS_WORKSPACE", "worktree")]).is_empty());
    assert!(run(&[("SAENGHARNESS_FOO", "x")]).is_empty());
}
