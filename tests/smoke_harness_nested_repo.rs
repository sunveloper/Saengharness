//! Live smoke S11.9 (docs/smoke-checks.md, docs/harness.md#tools): the real `saengharness harness
//! run` in a wrapper repo whose `.gitignore` lists its nested repo (the `C:/1/Wrapper` +
//! `Demo Project/` layout, owner bug 2026-10-27). `read_files`, `str_replace` and
//! `code_search` and `glob` from the wrapper root reach a file inside it; the nested repo's own ignore still
//! blocks.
//! Run: `cargo test --test all smoke_harness_nested_repo:: -- --ignored --nocapture`.

use std::process::{Command, Stdio};

use serde_json::json;

use crate::smoke_harness_background::{call, scripted_provider, tool_result};

#[test]
#[ignore = "live: real saengharness binary; run with --ignored"]
fn a_nested_repo_ignored_by_its_wrapper_is_readable_and_editable() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let git = |dir: &std::path::Path| {
        let ok = Command::new("git")
            .args(["init", "-q"])
            .current_dir(dir)
            .status()
            .unwrap()
            .success();
        assert!(ok, "git init {}", dir.display());
    };
    git(root);
    std::fs::write(root.join(".gitignore"), "Demo Project/\n").unwrap();
    let inner = root.join("Demo Project");
    std::fs::create_dir_all(inner.join("src")).unwrap();
    git(&inner);
    std::fs::write(inner.join(".gitignore"), "secret.txt\n").unwrap();
    std::fs::write(inner.join("src/cost.ts"), "export const RATE = 1;\n").unwrap();
    std::fs::write(inner.join("secret.txt"), "TOKEN\n").unwrap();

    let (base, bodies) = scripted_provider(vec![
        json!({"tool_calls": [call("r1", "read_files", json!({"paths": ["Demo Project/src/cost.ts", "Demo Project/secret.txt"]}))]}),
        json!({"tool_calls": [call("e1", "str_replace", json!({"path": "Demo Project/src/cost.ts", "replacements": [{"oldString": "RATE = 1", "newString": "RATE = 2"}]}))]}),
        json!({"tool_calls": [call("s1", "code_search", json!({"pattern": "RATE = 2"}))]}),
        json!({"tool_calls": [call("g1", "glob", json!({"pattern": "**/*.ts"}))]}),
        json!({"content": "NESTED-OK"}),
    ]);
    let dir = root.to_string_lossy().into_owned();
    let out = Command::new(env!("CARGO_BIN_EXE_saengharness"))
        .args([
            "harness",
            "run",
            "--headless",
            "--json",
            "--session-id",
            "nested",
            "--session-dir",
            root.join(".s").to_string_lossy().as_ref(),
            "--cwd",
            dir.as_str(),
            "--prompt",
            "edit the nested repo",
        ])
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
    assert!(stdout.contains("NESTED-OK"), "{stdout}");

    let bodies = bodies.lock().unwrap().clone();
    let read = tool_result(&bodies, "r1").to_string();
    assert!(read.contains("export const RATE = 1;"), "{read}");
    assert!(
        read.contains("[BLOCKED]"),
        "nested repo ignore must still block: {read}"
    );
    assert!(!read.contains("TOKEN"), "{read}");
    let edit = tool_result(&bodies, "e1").to_string();
    assert!(edit.contains("applied successfully"), "{edit}");
    assert_eq!(
        std::fs::read_to_string(inner.join("src/cost.ts")).unwrap(),
        "export const RATE = 2;\n"
    );
    let search = tool_result(&bodies, "s1").to_string();
    assert!(
        search.contains("Demo Project") && search.contains("cost.ts"),
        "{search}"
    );
    let glob = tool_result(&bodies, "g1").to_string();
    assert!(glob.contains("Demo Project/src/cost.ts"), "{glob}");
    println!("read {read}\nedit {edit}\nsearch {search}\nglob {glob}");
}
