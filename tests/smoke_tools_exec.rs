//! Live smoke: run_terminal_command through real Git Bash (tree kill on timeout and cancel,
//! spill file) and code_search over this repo (docs/harness.md#tools).
//! Run: `cargo test --test all smoke_tools_exec:: -- --ignored --nocapture`.

use std::path::Path;
use std::time::Duration;

use harness::tools::ToolCtx;
use harness::tools::search::{self, SearchArgs, SearchLimits};
use harness::tools::terminal::{self, TerminalArgs};

fn tool_ctx(root: &Path) -> ToolCtx {
    ToolCtx {
        cwd: root.to_path_buf(),
        session_dir: root.to_path_buf(),
        read_allow: Vec::new(),
        read_allow_all: false,
    }
}

fn rt() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap()
}

fn args(command: &str, timeout: Option<f64>) -> TerminalArgs {
    TerminalArgs {
        command: command.into(),
        background: false,
        cwd: None,
        timeout_seconds: timeout,
        stdin: None,
    }
}

/// A backgrounded grandchild that would write `marker.txt` after 3 s.
const LATE_WRITER: &str = "(sleep 3; echo late > marker.txt) & sleep 30";

fn assert_tree_dead(root: &Path) {
    std::thread::sleep(Duration::from_secs(6));
    assert!(
        !root.join("marker.txt").exists(),
        "grandchild survived the tree kill"
    );
}

#[test]
#[ignore = "live: real Git Bash; run with --ignored"]
fn timeout_kills_whole_tree() {
    let dir = tempfile::tempdir().unwrap();
    let out = rt().block_on(terminal::run_terminal_command(
        args(LATE_WRITER, Some(1.0)),
        dir.path(),
    ));
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["errorMessage"], "Command timed out after 1 seconds");
    assert_eq!(v["command"], LATE_WRITER);
    assert_tree_dead(dir.path());
}

#[test]
#[ignore = "live: real Git Bash; run with --ignored"]
fn background_child_and_timeout_keep_the_output() {
    let dir = tempfile::tempdir().unwrap();
    // Timed inside the runtime: dropping it waits for the blocking pipe reader the background
    // child still feeds, which is runtime shutdown, not the tool call.
    let rt = rt();
    let (out, bg_ms) = rt.block_on(async {
        let started = std::time::Instant::now();
        let out =
            terminal::run_terminal_command(args("sleep 8 & echo started", Some(6.0)), dir.path())
                .await;
        (out, started.elapsed().as_millis())
    });
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["stdout"], "started\n", "{out}");
    assert!(v.get("errorMessage").is_none(), "{out}");
    assert!(
        bg_ms < 3000,
        "background child stalled the result: {bg_ms} ms"
    );

    let started = std::time::Instant::now();
    let out = rt.block_on(terminal::run_terminal_command(
        args("echo partial; sleep 30", Some(1.0)),
        dir.path(),
    ));
    let timeout_ms = started.elapsed().as_millis();
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["stdout"], "partial\n", "{out}");
    assert_eq!(v["errorMessage"], "Command timed out after 1 seconds");
    println!("background child {bg_ms} ms, timeout with output {timeout_ms} ms");
}

#[test]
#[ignore = "live: real Git Bash; run with --ignored"]
fn dropped_call_kills_whole_tree() {
    let dir = tempfile::tempdir().unwrap();
    let cancelled = rt().block_on(async {
        tokio::time::timeout(
            Duration::from_secs(1),
            terminal::run_terminal_command(args(LATE_WRITER, Some(-1.0)), dir.path()),
        )
        .await
    });
    assert!(cancelled.is_err());
    assert_tree_dead(dir.path());
}

#[test]
#[ignore = "live: real Git Bash; run with --ignored"]
fn long_output_spills_to_file() {
    let dir = tempfile::tempdir().unwrap();
    let out = rt().block_on(terminal::run_terminal_command(
        args("seq 1 30000", Some(30.0)),
        dir.path(),
    ));
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["exitCode"], 0, "{out}");
    let stdout = v["stdout"].as_str().unwrap();
    let file = stdout
        .split("Full output file: ")
        .nth(1)
        .and_then(|s| s.split(" (page it").next())
        .unwrap_or_else(|| panic!("no spill path: {stdout}"));
    let full = std::fs::read_to_string(file).unwrap();
    assert!(full.starts_with("1\n2\n") && full.ends_with("29999\n30000\n"));
    assert!(stdout.ends_with("30000\n"), "{stdout}");
    println!("spilled {} chars to {file}", full.len());
}

#[test]
#[ignore = "live: real repo tree; run with --ignored"]
fn code_search_over_repo() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let out = rt().block_on(search::code_search(
        &tool_ctx(root),
        SearchArgs {
            pattern: r"fn rewrite_windows_nul_redirects\b".into(),
            flags: Some("-t rust -A 1".into()),
            cwd: Some("crates".into()),
            max_results: 15,
        },
        SearchLimits::default(),
    ));
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    let stdout = v["stdout"].as_str().unwrap();
    assert!(stdout.starts_with("Found 1 matches\n"), "{out}");
    assert!(stdout.contains("terminal.rs:"), "{out}");
    assert_eq!(v["message"], "Exit code: 0");
    println!("{stdout}");
}

#[test]
#[ignore = "live: real git repo + code_search tool; run with --ignored"]
fn code_search_skips_env_secrets_and_ignored_files_in_a_git_repo() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let git = |a: &[&str]| {
        let ok = std::process::Command::new("git")
            .args(a)
            .current_dir(root)
            .output()
            .unwrap()
            .status
            .success();
        assert!(ok, "git {a:?}");
    };
    git(&["init", "-q"]);
    for (rel, text) in [
        (
            ".gitignore",
            "dist/
",
        ),
        (
            ".env",
            "needle=env_secret
",
        ),
        (
            "dist/out.js",
            "needle=built
",
        ),
        (
            "src/a.rs",
            "needle=source
",
        ),
    ] {
        std::fs::create_dir_all(root.join(rel).parent().unwrap()).unwrap();
        std::fs::write(root.join(rel), text).unwrap();
    }
    let started = std::time::Instant::now();
    let tool = harness::tools::all(root, None)
        .into_iter()
        .find(|t| t.def().name == "code_search")
        .unwrap();
    let call = |ctx: ToolCtx| {
        let args = serde_json::json!({"pattern": "needle", "flags": "--no-ignore --hidden"});
        let out = rt().block_on(tool.call(args, &ctx)).unwrap();
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        v["stdout"].as_str().unwrap_or_default().to_string()
    };
    let out = call(tool_ctx(root));
    assert!(
        out.contains("source") && !out.contains("secret") && !out.contains("built"),
        "{out}"
    );
    let mut open = tool_ctx(root);
    open.read_allow_all = true;
    let out = call(open);
    assert!(out.contains("built") && !out.contains("secret"), "{out}");
    println!(
        "code_search policy held in {} ms",
        started.elapsed().as_millis()
    );
}

/// S11.256 (feedback #2 / L#17 / L#51, docs/llm-feedback-triage.md theme 18): through the real
/// tool (`cmd` + `timeout` aliases, real Git Bash), a real `git rebase --continue`-style editor
/// step ends at once because `GIT_EDITOR=true` reaches the child (`git var GIT_EDITOR`), and a
/// real heredoc Python reads a UTF-8 file with a byte cp1252 rejects (`0x9d`) without
/// `UnicodeDecodeError`.
#[test]
#[ignore = "live: real Git Bash, git and python; run with --ignored"]
fn the_shell_child_runs_git_editor_free_and_python_in_utf8_through_the_aliases() {
    use harness::tools::Tool;
    use serde_json::json;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::write(root.join("u.txt"), "caf\u{e9} \u{201d}quoted\u{201d}\n").unwrap();
    let started = std::time::Instant::now();
    let out = rt().block_on(terminal::RunTerminalCommand.call(
        json!({
            "cmd": "git var GIT_EDITOR; python - <<'PY'\nprint(open('u.txt', encoding=None).read().strip())\nPY",
            "timeout": 60
        }),
        &tool_ctx(root),
    ))
    .unwrap();
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["exitCode"], 0, "{v}");
    // Python's own stdout is CRLF on Windows; the bytes are what matter.
    assert_eq!(
        v["stdout"].as_str().unwrap().replace("\r\n", "\n"),
        "true\ncaf\u{e9} \u{201d}quoted\u{201d}\n",
        "{v}"
    );
    assert!(!out.contains("UnicodeDecodeError"), "{out}");
    // Control: the same read with the UTF-8 mode forced off is the L#51 failure on this machine,
    // so the green run above measures the env, not a Python default.
    let control = rt().block_on(terminal::RunTerminalCommand.call(
        json!({
            "command": "PYTHONUTF8=0 PYTHONIOENCODING= python - <<'PY'\nprint(open('u.txt', encoding=None).read().strip())\nPY",
            "timeout_seconds": 60
        }),
        &tool_ctx(root),
    ))
    .unwrap();
    if cfg!(windows) {
        assert!(
            control.contains("UnicodeDecodeError") && control.contains("0x9d"),
            "{control}"
        );
    }
    println!(
        "git editor + python utf8 held in {} ms",
        started.elapsed().as_millis()
    );
}

/// S11.258 (feedback themes 2 / 4 / 6, docs/llm-feedback-triage.md Order step 3): through the
/// real tool and real Git Bash + Python: (2) a `stdin` body with `'`, `\\`, backticks and `"`
/// runs under `python -` byte-for-byte with no shell quoting and the echoed `command` stays the
/// short one; (6) the child's env has no `SAENGHARNESS_*`/`ANVIL_*`/`HARNESS_*` var (this process
/// runs under a harness turn that has them) while `PATH` and `PYTHONUTF8` reach it, and a
/// secret-shaped token the command prints comes back redacted; (4) a BACKGROUND `sleep` reports
/// `elapsed_s` while running and the frozen length after exit; an omitted timeout on a `cargo`
/// command is the 300 s runner default.
#[test]
#[ignore = "live: real Git Bash and python; run with --ignored"]
fn stdin_body_scrubbed_env_and_elapsed_s_through_the_real_shell() {
    use harness::tools::Tool;
    use harness::tools::background::TaskOutput;
    use serde_json::json;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    // One runtime for the whole test: the background task's waiter lives on it.
    let rt = rt();
    let body = concat!(
        "import os, sys\n",
        "print('it''s \\\\ `tick` \"dq\"')\n",
        "print(sorted(k for k in os.environ if k.startswith(('SAENGHARNESS_', 'ANVIL_', 'HARNESS_')) and k != 'SAENGHARNESS_CTX_EXE'))\n",
        "print('PATH' in os.environ, os.environ.get('PYTHONUTF8'))\n",
        "print('token sk-ant-' + 'z' * 30 + ' end')\n",
    );
    let started = std::time::Instant::now();
    let out = rt
        .block_on(terminal::RunTerminalCommand.call(
            json!({"command": "python -", "stdin": body}),
            &tool_ctx(root),
        ))
        .unwrap();
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["exitCode"], 0, "{v}");
    assert_eq!(v["command"], "python -", "{v}");
    assert_eq!(
        v["stdout"].as_str().unwrap().replace("\r\n", "\n"),
        "its \\ `tick` \"dq\"\n[]\nTrue 1\ntoken [redacted:anthropic-key] end\n",
        "{v}"
    );
    assert!(!out.contains("sk-ant-"), "{out}");
    let sync_ms = started.elapsed().as_millis();

    // (4) elapsed_s on a background task, running then exited.
    let out = rt
        .block_on(terminal::RunTerminalCommand.call(
            json!({"command": "echo up; sleep 2; echo done", "process_type": "BACKGROUND"}),
            &tool_ctx(root),
        ))
        .unwrap();
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    let id = v["taskId"].as_str().expect("taskId").to_owned();
    assert!(
        v["message"].as_str().unwrap().contains("do not add `&`"),
        "{v}"
    );
    let poll = |wait: f64| -> serde_json::Value {
        let out = rt
            .block_on(TaskOutput.call(
                json!({"task_id": id, "wait_seconds": wait}),
                &tool_ctx(root),
            ))
            .unwrap();
        serde_json::from_str(&out).unwrap()
    };
    let running = poll(0.5);
    assert_eq!(running["status"], "running", "{running}");
    let e1 = running["elapsed_s"]
        .as_f64()
        .expect("elapsed_s while running");
    assert!((0.3..3.0).contains(&e1), "{running}");
    let done = poll(20.0);
    assert_eq!(done["status"], "exited", "{done}");
    assert_eq!(done["stdout"], "up\ndone\n");
    let e2 = done["elapsed_s"].as_f64().expect("elapsed_s after exit");
    assert!(e2 >= 2.0 && e2 > e1, "{done}");
    // Frozen at the exit: a later read gives the same number.
    std::thread::sleep(Duration::from_millis(600));
    let again = poll(0.0);
    assert_eq!(again["elapsed_s"], done["elapsed_s"], "{again}");
    assert_eq!(
        terminal::parse_args(&json!({"command": "cargo --version"}))
            .unwrap()
            .timeout_seconds,
        Some(terminal::RUNNER_DEFAULT_TIMEOUT_SECONDS)
    );
    println!("sync python {sync_ms} ms; bg running elapsed_s={e1} exited elapsed_s={e2}");
}
