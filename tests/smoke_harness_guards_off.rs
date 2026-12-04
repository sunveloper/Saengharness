//! Live smoke S11.176 (docs/smoke-checks.md, docs/harness.md#file-guards-owner-2026-11-16-gate-b):
//! the argv the bot builds for every Anvil turn (`bot::harness::argv`, `--read-allow-all`) on
//! the real `saengharness harness run` with a scripted provider. A gitignored file is read, edited,
//! found by `code_search --no-ignore` and listed by `glob`; a `.env` secret stays `[BLOCKED]`
//! and unlisted; a walked 10 MB+ text file is not searched.
//! Run: `cargo test --test all smoke_harness_guards_off:: -- --ignored --nocapture`.

use std::io::Write;
use std::process::{Command, Stdio};

use serde_json::json;

use crate::smoke_harness_background::{call, scripted_provider, tool_result};

#[test]
#[ignore = "live: real saengharness binary; run with --ignored"]
fn the_bot_argv_opens_gitignored_files_and_keeps_env_secrets_blocked() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    assert!(
        Command::new("git")
            .args(["init", "-q"])
            .current_dir(root)
            .status()
            .unwrap()
            .success()
    );
    std::fs::write(root.join(".gitignore"), "dist/\n*.log\n").unwrap();
    std::fs::create_dir_all(root.join("dist")).unwrap();
    std::fs::write(root.join("dist/bundle.js"), "const RATE = 1;\n").unwrap();
    std::fs::write(root.join("run.log"), "needle in a log\n").unwrap();
    std::fs::write(root.join(".env"), "TOKEN=secret_value\n").unwrap();
    std::fs::write(root.join("src.js"), "needle in source\n").unwrap();
    let mut big = std::io::BufWriter::new(std::fs::File::create(root.join("huge.txt")).unwrap());
    let line = [b'x'; 1023];
    for _ in 0..10 * 1024 {
        big.write_all(&line).unwrap();
        big.write_all(b"\n").unwrap();
    }
    big.write_all(b"needle in the huge file\n").unwrap();
    big.flush().unwrap();
    drop(big);

    let (base, bodies) = scripted_provider(vec![
        json!({"tool_calls": [call("r1", "read_files", json!({"paths": ["dist/bundle.js", "run.log", ".env"]}))]}),
        json!({"tool_calls": [call("e1", "str_replace", json!({"path": "dist/bundle.js", "replacements": [{"oldString": "RATE = 1", "newString": "RATE = 2"}]}))]}),
        json!({"tool_calls": [call("s1", "code_search", json!({"pattern": "needle", "flags": "--no-ignore"}))]}),
        json!({"tool_calls": [call("g1", "glob", json!({"pattern": "**/*.{js,log}"}))]}),
        json!({"tool_calls": [call("g2", "glob", json!({"pattern": ".env*"}))]}),
        json!({"content": "GUARDS-OFF-OK"}),
    ]);
    let session = root.join(".s");
    let mut args = bot::harness::argv(&session, bot::harness::AGENT, "x", Some(root), false);
    args.extend([
        "--prompt".to_string(),
        "touch the ignored files".to_string(),
    ]);
    assert!(args.iter().any(|a| a == "--read-allow-all"), "{args:?}");
    let out = Command::new(env!("CARGO_BIN_EXE_saengharness"))
        .args(&args)
        .envs(bot::harness::profile_env(&base, Some("x"), None))
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{stdout}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(stdout.contains("GUARDS-OFF-OK"), "{stdout}");

    let bodies = bodies.lock().unwrap().clone();
    let read = tool_result(&bodies, "r1").to_string();
    assert!(
        read.contains("const RATE = 1;"),
        "gitignored dir unreadable: {read}"
    );
    assert!(
        read.contains("needle in a log"),
        "gitignored glob rule unreadable: {read}"
    );
    assert!(
        read.contains("[BLOCKED]") && !read.contains("secret_value"),
        "env leaked: {read}"
    );
    let edit = tool_result(&bodies, "e1").to_string();
    assert!(edit.contains("applied successfully"), "{edit}");
    assert_eq!(
        std::fs::read_to_string(root.join("dist/bundle.js")).unwrap(),
        "const RATE = 2;\n"
    );
    let search = tool_result(&bodies, "s1").to_string();
    assert!(
        search.contains("run.log") && search.contains("src.js"),
        "{search}"
    );
    assert!(
        !search.contains("huge.txt"),
        "a walked 10 MB+ file was searched: {search}"
    );
    assert!(!search.contains("secret_value"), "{search}");
    let glob = tool_result(&bodies, "g1").to_string();
    assert!(
        glob.contains("dist/bundle.js") && glob.contains("run.log"),
        "{glob}"
    );
    let env_glob = tool_result(&bodies, "g2");
    assert_eq!(env_glob["count"], 0, "{env_glob}");
    println!("read {read}\nedit {edit}\nsearch {search}\nglob {glob}\nenv glob {env_glob}");
}
