//! `saengharness ctx|hook|mcp` end to end, run as a real subprocess the way a backend's shell runs
//! it. Covers the three output shapes of `run` (raw /
//! intent match / head+tail), exit-code passthrough, the timeout kill, `--b64`, `file`,
//! `search` and its throttle; plus the hook and MCP subcommands' wiring.
//! Commands run through bash (Git Bash on Windows), so they are bash syntax.

use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE;

const BIG: &str = "for i in $(seq 0 399); do echo \"ok line $i padding padding padding\"; done; \
    echo FAILED test_zebra_unique; for i in $(seq 0 399); do echo \"ok tail $i\"; done";

fn saengharness(dir: &Path, args: &[&str], stdin: &str) -> (i32, String) {
    saengharness_env(dir, args, stdin, &[])
}

/// [`saengharness`] with extra env; [`common::log::LOGS_DIR_ENV`] and the `SAENGHARNESS_MEMORY_*` API
/// env are unset unless `env` sets them.
fn saengharness_env(
    dir: &Path,
    args: &[&str],
    stdin: &str,
    env: &[(&str, &Path)],
) -> (i32, String) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_saengharness"))
        .args(args)
        .env_remove(common::log::LOGS_DIR_ENV)
        // The host (a bot or harness turn) may export the memory API env: a set URL makes
        // `mem_search` succeed and the `mcp: tool failed` line these tests expect never appears.
        .env_remove(bot::mcp_memory::URL_ENV)
        .env_remove(bot::mcp_memory::TOKEN_ENV)
        .env_remove(bot::mcp_memory::PROJECT_ENV)
        .env_remove(bot::mcp_memory::TIMEOUT_ENV)
        .envs(env.iter().copied())
        .current_dir(dir)
        .env("SAENGHARNESS_CTX_DB", dir.join("ctx.db"))
        .env("SAENGHARNESS_CTX_SESSION", "thread-1")
        .env("SAENGHARNESS_CTX_INTENT_BYTES", "2000")
        .env_remove("SAENGHARNESS_CTX_EXE")
        .env_remove("SAENGHARNESS_CONFIG")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(stdin.as_bytes())
        .unwrap();
    let Output { status, stdout, .. } = child.wait_with_output().unwrap();
    (
        status.code().unwrap(),
        String::from_utf8_lossy(&stdout).into_owned(),
    )
}

fn ctx(dir: &Path, args: &[&str]) -> (i32, String) {
    let mut all = vec!["ctx"];
    all.extend(args);
    saengharness(dir, &all, "")
}

#[test]
fn small_output_is_raw_and_exit_code_passes_through() {
    let dir = tempfile::tempdir().unwrap();
    let (code, out) = ctx(dir.path(), &["run", "--", "echo hi; exit 3"]);
    assert_eq!(code, 3);
    assert_eq!(out.trim(), "hi");
}

#[test]
fn stderr_is_merged_into_the_output() {
    let dir = tempfile::tempdir().unwrap();
    let (code, out) = ctx(dir.path(), &["run", "--", "echo to-err 1>&2"]);
    assert_eq!(code, 0);
    assert_eq!(out.trim(), "to-err");
}

#[test]
fn big_output_with_intent_returns_only_the_match() {
    let dir = tempfile::tempdir().unwrap();
    let (code, out) = ctx(dir.path(), &["run", "--intent", "zebra failure", "--", BIG]);
    assert_eq!(code, 0);
    assert!(out.contains("test_zebra_unique"), "{out}");
    assert!(!out.contains("ok line 5 "));
    assert!(out.len() < 4000);
}

#[test]
fn big_output_without_intent_returns_head_tail_and_source() {
    let dir = tempfile::tempdir().unwrap();
    let (_, out) = ctx(dir.path(), &["run", "--", BIG]);
    assert!(
        out.contains("ok line 0 ") && out.contains("ok tail 399"),
        "{out}"
    );
    assert!(out.contains("source #"));
    assert!(out.contains("ctx search \"query\" --source "));
    assert!(out.len() < 4000);
    let (_, found) = ctx(dir.path(), &["search", "zebra"]);
    assert!(found.contains("test_zebra_unique"), "{found}");
}

#[test]
fn an_unmatched_intent_says_so_and_falls_back_to_head_and_tail() {
    let dir = tempfile::tempdir().unwrap();
    let (_, out) = ctx(dir.path(), &["run", "--intent", "qqqq", "--", BIG]);
    assert!(
        out.contains("[ctx] no section matched intent 'qqqq'; head and tail follow"),
        "{out}"
    );
    assert!(out.contains("ok line 0 ") && out.contains("ok tail 399"));
}

#[test]
fn b64_command() {
    let dir = tempfile::tempdir().unwrap();
    let b64 = URL_SAFE.encode("echo decoded");
    let (code, out) = ctx(dir.path(), &["run", "--b64", &b64]);
    assert_eq!((code, out.trim()), (0, "decoded"));
}

#[test]
fn an_empty_command_exits_2() {
    let dir = tempfile::tempdir().unwrap();
    let (code, out) = ctx(dir.path(), &["run", "--", "  "]);
    assert_eq!((code, out.as_str()), (2, "[ctx] run: no command given\n"));
}

#[test]
fn timeout_kills_and_returns_124() {
    let dir = tempfile::tempdir().unwrap();
    let start = std::time::Instant::now();
    let (code, out) = ctx(dir.path(), &["run", "--timeout", "2", "--", "sleep 30"]);
    assert_eq!(code, 124);
    assert!(
        out.contains("[ctx] command timed out after 2s; process tree killed"),
        "{out}"
    );
    assert!(start.elapsed().as_secs() < 20);
}

#[test]
fn file_with_intent() {
    let dir = tempfile::tempdir().unwrap();
    let f = dir.path().join("big.txt");
    let sections: Vec<String> = (0..300)
        .map(|i| format!("# Section {i}\nfiller text {i}"))
        .collect();
    std::fs::write(
        &f,
        format!(
            "{}\n\n# Target\nmagic_marker_value\n",
            sections.join("\n\n")
        ),
    )
    .unwrap();
    let (code, out) = ctx(
        dir.path(),
        &[
            "file",
            f.to_str().unwrap(),
            "--intent",
            "magic_marker_value",
        ],
    );
    assert_eq!(code, 0);
    assert!(out.contains("magic_marker_value"), "{out}");
    assert!(!out.contains("filler text 7\n"));
}

#[test]
fn a_missing_file_exits_1() {
    let dir = tempfile::tempdir().unwrap();
    let (code, out) = ctx(dir.path(), &["file", "nope.txt", "--intent", "x"]);
    assert_eq!(code, 1);
    assert!(out.starts_with("[ctx] file: "), "{out}");
}

#[test]
fn search_is_throttled() {
    let dir = tempfile::tempdir().unwrap();
    for _ in 0..8 {
        assert_eq!(ctx(dir.path(), &["search", "anything"]).0, 0);
    }
    let (code, out) = ctx(dir.path(), &["search", "anything"]);
    assert_eq!(code, 2);
    assert!(out.contains("throttled"), "{out}");
}

#[test]
fn hook_ctx_rewrites_noisy_bash_and_swallows_garbage() {
    let dir = tempfile::tempdir().unwrap();
    let payload = r#"{"tool_name":"Bash","tool_input":{"command":"cargo test"}}"#;
    let (code, out) = saengharness(dir.path(), &["hook", "ctx"], payload);
    assert_eq!(code, 0);
    assert!(
        out.contains("\"updatedInput\"") && out.contains(" ctx run --timeout 115 --b64 "),
        "{out}"
    );
    assert_eq!(
        saengharness(dir.path(), &["hook", "ctx"], "not json"),
        (0, String::new())
    );
}

#[test]
fn m5_hooks_without_context_exit_0_silently() {
    let dir = tempfile::tempdir().unwrap();
    for hook in ["rule", "read-gate"] {
        assert_eq!(
            saengharness(dir.path(), &["hook", hook, "ctx.json"], "{}"),
            (0, String::new())
        );
    }
}

/// A deny rule in the context file blocks a script; a broken rule file fails open.
#[test]
fn hook_rule_denies_through_the_context_file_and_fails_open() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = dir.path().join("rule_hook.json");
    std::fs::write(&ctx, r#"{"owner_prompt":"แก้ bug","repo":""}"#).unwrap();
    let payload = r#"{"tool_name":"Bash","tool_input":{"command":"git reset --hard HEAD~1"}}"#;
    let (code, out) = saengharness(
        dir.path(),
        &["hook", "rule", ctx.to_str().unwrap()],
        payload,
    );
    assert_eq!(code, 0);
    let v: serde_json::Value = serde_json::from_str(&out).expect("deny json");
    assert_eq!(v["hookSpecificOutput"]["permissionDecision"], "deny");
    let reason = v["hookSpecificOutput"]["permissionDecisionReason"]
        .as_str()
        .unwrap();
    assert!(reason.contains("R5"), "{reason}");
    for (stdin, file) in [
        ("not json", ctx.to_str().unwrap()),
        (payload, "missing.json"),
    ] {
        assert_eq!(
            saengharness(dir.path(), &["hook", "rule", file], stdin),
            (0, String::new())
        );
    }
}

#[test]
fn hook_compact_prints_the_context_file() {
    let dir = tempfile::tempdir().unwrap();
    let f = dir.path().join("compact_context.txt");
    std::fs::write(&f, "remember: ภาษาไทย ok").unwrap();
    let (code, out) = saengharness(dir.path(), &["hook", "compact", f.to_str().unwrap()], "");
    assert_eq!((code, out.as_str()), (0, "remember: ภาษาไทย ok"));
    assert_eq!(
        saengharness(dir.path(), &["hook", "compact", "missing.txt"], ""),
        (0, String::new())
    );
}

#[test]
fn mcp_subagent_answers_initialize_and_tools_list_over_stdio() {
    let dir = tempfile::tempdir().unwrap();
    let input = "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{}}\n\
        {\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n\
        not json\n\
        {\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/list\"}\n";
    let (code, out) = saengharness(dir.path(), &["mcp", "subagent"], input);
    assert_eq!(code, 0);
    let lines: Vec<serde_json::Value> = out
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 2, "{out}");
    assert_eq!(lines[0]["result"]["protocolVersion"], "2024-11-05");
    assert_eq!(lines[1]["result"]["tools"][0]["name"], "gemini_subagent");
}

#[test]
fn mcp_memory_logs_to_the_bot_file_only_when_the_env_names_it() {
    let dir = tempfile::tempdir().unwrap();
    let logs = dir.path().join("logs");
    let input = "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{}}
        {\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/call\",        \"params\":{\"name\":\"mem_search\",\"arguments\":{\"query\":\"x\"}}}
";
    let (code, _) = saengharness(dir.path(), &["mcp", "memory"], input);
    assert_eq!(code, 0);
    assert!(!logs.exists(), "no env, no log file");

    let (code, out) = saengharness_env(
        dir.path(),
        &["mcp", "memory"],
        input,
        &[(common::log::LOGS_DIR_ENV, &logs)],
    );
    assert_eq!(code, 0);
    // stdout stays pure JSON-RPC: no log line leaks into the protocol.
    for line in out.lines() {
        serde_json::from_str::<serde_json::Value>(line).unwrap_or_else(|_| panic!("{out}"));
    }
    let log = std::fs::read_to_string(logs.join(common::log::LOG_FILE)).unwrap();
    assert!(log.contains("[INFO] mcp: request"), "{log}");
    assert!(log.contains("[WARNING] mcp: tool failed"), "{log}");
    // Every line carries the shared origin stamp: pid, process kind, call site.
    assert!(log.contains(" src=tool at="), "{log}");
    assert!(log.contains(" pid="), "{log}");
}

#[test]
fn a_tool_subprocess_logs_at_the_level_the_bot_passes() {
    // The bot passes `SAENGHARNESS_LOG_LEVEL` next to the logs dir (`log::child_env`): at "warn"
    // the tool's INFO lines are dropped, its WARNING lines stay.
    let dir = tempfile::tempdir().unwrap();
    let logs = dir.path().join("logs");
    let input = "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/call\",\"params\":{\"name\":\"mem_search\",\"arguments\":{\"query\":\"x\"}}}\n";
    let (code, _) = saengharness_env(
        dir.path(),
        &["mcp", "memory"],
        input,
        &[
            (common::log::LOGS_DIR_ENV, &logs),
            (common::log::LEVEL_ENV, Path::new("warn")),
        ],
    );
    assert_eq!(code, 0);
    let log = std::fs::read_to_string(logs.join(common::log::LOG_FILE)).unwrap();
    assert!(log.contains("[WARNING] mcp: tool failed"), "{log}");
    assert!(!log.contains("[INFO] mcp: request"), "{log}");
}

#[test]
fn the_compact_hook_command_from_settings_runs_through_a_shell() {
    use bot::hooks::{self, Hooks};
    use common::process::{ConsoleMode, Program, ProgramInputs, SpawnSpec, std_command};
    let dir = tempfile::tempdir().unwrap();
    let text = "[Fresh session] The granted repo is C:/repo — re-read it.";
    let exe = Path::new(env!("CARGO_BIN_EXE_saengharness"));
    let h = Hooks {
        compact_context: text,
        ..Hooks::default()
    };
    let args = hooks::claude_settings_args(dir.path(), exe, &h);
    let settings: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&args[1]).unwrap()).unwrap();
    let command = settings["hooks"]["SessionStart"][0]["hooks"][0]["command"]
        .as_str()
        .unwrap()
        .to_string();
    // The CLI runs hook commands through a shell; cmd and sh both accept this quoting.
    let spec = SpawnSpec {
        program: &Program::RepoTestCommand(command),
        inputs: &ProgramInputs::default(),
        args: Vec::new(),
        cwd: None,
        console: ConsoleMode::NoWindow,
        show_tool_consoles: false,
    };
    let out = std_command(&spec).unwrap().output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8(out.stdout).unwrap(), text);
}
