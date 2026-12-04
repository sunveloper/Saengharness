//! Live smoke of the root CLI dispatch (docs/dev-scripts.md "smoke"): the real built exe for
//! `harness --help` and its flag errors, `tray-host` with a real cmd child, and two real boots
//! (the empty-token stop and the broken-config report). These are the non-ignored tests of
//! `tests/root_cli.rs` run for real through the test binary.
//! `tool_subcommands_run_for_real` drives the real exe through every `ctx` / `hook` / `mcp`
//! subcommand (the `tool` dispatch in `src/main.rs`) on temp dirs and checks exit codes + output.
//! Not driven: a live Gemini (`mcp subagent` runs against a missing `agy`), a live craft server and
//! a live memory API (`mcp craft` / `mcp memory` run against stand-ins), and the bot boot / tray.
//! Run: `cargo test --test all smoke_root_cli:: -- --ignored --nocapture`.

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

#[test]
#[ignore = "live: real saengharness harness/tray-host/boot dispatch"]
fn root_cli_dispatch_runs_for_real() {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let status = Command::new(cargo)
        .args([
            "test",
            "-p",
            "saengharness",
            "--test",
            "all",
            "--",
            "--exact",
            "root_cli::harness_help_and_flag_errors_exit_through_the_runner_setup",
            "root_cli::tray_host_runs_a_short_child_and_exits_clean",
            "root_cli::boot_stops_at_an_empty_token_like_a_real_boot",
            "root_cli::boot_names_a_broken_config_and_its_load_events",
        ])
        .status()
        .expect("spawn cargo test");
    assert!(status.success(), "root cli dispatch tests failed: {status}");
}

/// The real exe on `args` with `stdin`, host leaks scrubbed and the ctx env on `dir`.
fn exe(dir: &Path, args: &[&str], stdin: &str, env: &[(&str, &str)]) -> (i32, String, String) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_saengharness"));
    for (name, _) in std::env::vars_os().filter_map(|(k, v)| Some((k.into_string().ok()?, v))) {
        if name.starts_with("SAENGHARNESS") || name.starts_with("HARNESS") {
            command.env_remove(name);
        }
    }
    let mut child = command
        .args(args)
        .env("SAENGHARNESS_CTX_DB", dir.join("ctx.db"))
        .env("SAENGHARNESS_CTX_SESSION", "smoke")
        .env("SAENGHARNESS_CTX_INTENT_BYTES", "2000")
        .envs(env.iter().copied())
        .current_dir(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn saengharness");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(stdin.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
#[ignore = "live: real saengharness ctx/hook/mcp subcommands over temp dirs"]
fn tool_subcommands_run_for_real() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let started = std::time::Instant::now();
    let initialize = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#;

    // ctx run: a real bash child, its exit code passes through.
    let (code, out, _) = exe(dir, &["ctx", "run", "--", "echo hi; exit 3"], "", &[]);
    assert_eq!((code, out.trim()), (3, "hi"));

    // ctx file + ctx search: a big file is indexed, the intent hit comes back, search finds it.
    let big = dir.join("big.txt");
    let body: Vec<String> = (0..300)
        .map(|i| {
            format!(
                "# Section {i}
filler {i}"
            )
        })
        .collect();
    std::fs::write(
        &big,
        format!(
            "{}

# Target
magic_marker_value
",
            body.join(
                "

"
            )
        ),
    )
    .unwrap();
    let big = big.to_str().unwrap();
    let (code, out, _) = exe(
        dir,
        &["ctx", "file", big, "--intent", "magic_marker_value"],
        "",
        &[],
    );
    assert_eq!(code, 0, "{out}");
    assert!(
        out.contains("magic_marker_value")
            && !out.contains(
                "filler 7
"
            ),
        "{out}"
    );
    let (code, out, _) = exe(
        dir,
        &["ctx", "search", "magic_marker_value", "--source", "1"],
        "",
        &[],
    );
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("magic_marker_value"), "{out}");
    let (code, out, _) = exe(dir, &["ctx", "file", "gone.txt", "--intent", "x"], "", &[]);
    assert_eq!(code, 1, "{out}");

    // hook ctx / compact / rule / read-gate.
    let noisy = r#"{"tool_name":"Bash","tool_input":{"command":"cargo test"}}"#;
    let (code, out, _) = exe(dir, &["hook", "ctx"], noisy, &[]);
    assert!(code == 0 && out.contains("updatedInput"), "{code} {out}");
    let note = dir.join("compact.txt");
    std::fs::write(&note, "remember me").unwrap();
    let (code, out, _) = exe(dir, &["hook", "compact", note.to_str().unwrap()], "", &[]);
    assert_eq!((code, out.as_str()), (0, "remember me"));
    let context = dir.join("rule.json");
    std::fs::write(&context, r#"{"owner_prompt":"fix a bug","repo":""}"#).unwrap();
    let reset = r#"{"tool_name":"Bash","tool_input":{"command":"git reset --hard HEAD~1"}}"#;
    let (code, out, _) = exe(
        dir,
        &["hook", "rule", context.to_str().unwrap()],
        reset,
        &[],
    );
    assert!(code == 0 && out.contains("\"deny\""), "{code} {out}");
    let (code, out, _) = exe(dir, &["hook", "read-gate", "gone.json"], "{}", &[]);
    assert_eq!((code, out.as_str()), (0, ""));

    // mcp subagent (missing agy), mcp memory (no API url), mcp craft (no env, then a missing server).
    let call = r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"gemini_subagent","arguments":{"prompt":"hi"}}}"#;
    let (code, out, _) = exe(
        dir,
        &["mcp", "subagent"],
        &format!(
            "{initialize}
{call}
"
        ),
        &[("AGY_COMMAND", "saengharness-no-such-agy-xyz")],
    );
    assert_eq!(code, 0);
    assert!(
        out.contains("saengharness-gemini-subagent") && out.contains("Gemini error"),
        "{out}"
    );
    let list = r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#;
    let (code, out, _) = exe(
        dir,
        &["mcp", "memory"],
        &format!(
            "{initialize}
{list}
"
        ),
        &[],
    );
    assert!(code == 0 && out.contains("mem_search"), "{code} {out}");
    let (code, _, err) = exe(dir, &["mcp", "craft"], "", &[]);
    assert_eq!(code, 2);
    assert!(err.contains("SAENGHARNESS_CRAFT_ARGV"), "{err}");
    let find = r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"craft_find","arguments":{"query":"x"}}}"#;
    let (code, out, _) = exe(
        dir,
        &["mcp", "craft"],
        &format!(
            "{initialize}
{find}
"
        ),
        &[(
            "SAENGHARNESS_CRAFT_ARGV",
            r#"["saengharness-no-such-craft-xyz"]"#,
        )],
    );
    assert!(
        code == 0 && out.contains("\"isError\":true"),
        "{code} {out}"
    );
    println!("tool subcommands: 12 real runs in {:?}", started.elapsed());
}
