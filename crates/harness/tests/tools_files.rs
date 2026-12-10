// From Codebuff (Apache-2.0), translated to Rust and modified; see docs/third-party-notices.md.
//! read_files / write_file / str_replace tests
//! (read-files limiter + window, write-file guard, str-replace matching, edit-files chaining,
//! param validation). Rules: docs/harness.md#tools.

use std::path::Path;

use harness::tools::edit::{StrReplace, WriteFile, clean_markdown_code_block};
use harness::tools::files::{Limiter, ReadFiles, window_file_read};
use harness::tools::{Tool, ToolCtx, ToolError};
use serde_json::{Value, json};

fn ctx(root: &Path) -> ToolCtx {
    ToolCtx {
        cwd: root.to_path_buf(),
        session_dir: root.join(".session"),
        read_allow: Vec::new(),
        read_allow_all: false,
    }
}

fn write(root: &Path, rel: &str, text: &str) {
    let p = root.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

fn read(root: &Path, rel: &str) -> String {
    std::fs::read_to_string(root.join(rel)).unwrap()
}

async fn call(tool: &dyn Tool, input: Value, ctx: &ToolCtx) -> Value {
    let out = tool.call(input, ctx).await.unwrap();
    serde_json::from_str(&out).unwrap()
}

async fn invalid(tool: &dyn Tool, input: Value, ctx: &ToolCtx) -> String {
    match tool.call(input, ctx).await {
        Err(ToolError::Invalid(msg)) => msg,
        other => panic!("expected Invalid, got {other:?}"),
    }
}

// ---- limiter -------------------------------------------------------------------------------

#[test]
fn limiter_leaves_small_files_alone() {
    assert_eq!(Limiter::new().limit("small"), "small");
}

#[test]
fn limiter_cuts_at_the_char_hard_limit() {
    let out = Limiter::new().limit(&"a".repeat(100_001));
    assert!(out.starts_with(&"a".repeat(100_000)));
    assert!(out.contains("character hard limit"));
    assert!(out.contains("This file is 100,001 characters"));
}

#[test]
fn limiter_never_splits_a_surrogate_pair() {
    let prefix = "a".repeat(99_999);
    let out = Limiter::new().limit(&format!("{prefix}😀tail"));
    assert!(out.starts_with(&format!("{prefix}\n\n[FILE_TOO_LARGE]")));
}

#[test]
fn limiter_shares_the_char_budget_across_files() {
    // Token-free counter: real o200k puts 60,000 "b" over the token budget first.
    let mut l = Limiter::with_counter(|_| 0);
    let a = "a".repeat(60_000);
    assert_eq!(l.limit(&a), a);
    let b = l.limit(&"b".repeat(60_000));
    assert!(b.starts_with(&format!("{}\n\n", "b".repeat(40_000))));
    assert!(b.contains("combined read_files output"));
    let c = l.limit("third");
    assert!(c.contains("truncated after 0 characters"));
    assert!(c.starts_with("[FILE_TOO_LARGE]"));
}

/// Feedback theme 24 (L#49, docs/llm-feedback-triage.md): a file the shared budget cuts says the
/// 1-based line it stopped at and the `{path, offset}` call that continues it, so the model needs
/// one call instead of a grep + a window.
#[test]
fn limiter_cut_names_the_line_it_stopped_at_and_the_continue_call() {
    let mut l = Limiter::with_counter(|_| 0);
    let a = "a".repeat(60_000);
    assert_eq!(l.limit_at(&a, "a.txt", Some(1)), a);
    let b = "b\n".repeat(30_000);
    let out = l.limit_at(&b, "docs/b.md", Some(1));
    assert!(out.contains("combined read_files output"), "{out}");
    assert!(
        out.ends_with(
            "Stopped at line 20,001; continue with {path: \"docs/b.md\", offset: 20001}."
        ),
        "{}",
        &out[out.len() - 160..]
    );
    // A window that started at line 101 counts from there.
    let mut l = Limiter::with_counter(|_| 0);
    l.limit_at(&a, "a.txt", Some(1));
    let out = l.limit_at(&b, "docs/b.md", Some(101));
    assert!(
        out.contains("Stopped at line 20,101; continue with {path: \"docs/b.md\", offset: 20101}"),
        "{}",
        &out[out.len() - 160..]
    );
    // A cut inside a line points at that line, so the continue call re-reads it whole.
    let mut l = Limiter::with_counter(|_| 0);
    l.limit_at(&"a".repeat(60_001), "a.txt", Some(1));
    let out = l.limit_at(&b, "docs/b.md", Some(1));
    assert!(
        out.contains("Stopped at line 20,000; continue with {path: \"docs/b.md\", offset: 20000}"),
        "{}",
        &out[out.len() - 160..]
    );
    // No line pointer without a path (the plain `limit`): the old message, unchanged.
    let mut l = Limiter::with_counter(|_| 0);
    l.limit(&a);
    let out = l.limit(&b);
    assert!(
        !out.contains("Stopped at line"),
        "{}",
        &out[out.len() - 160..]
    );
}

#[test]
fn limiter_cuts_at_the_token_budget_in_1024_chunks() {
    let out = Limiter::with_counter(|s| s.len()).limit(&"t".repeat(25_000));
    assert!(out.starts_with(&format!("{}\n\n", "t".repeat(19 * 1024))));
    assert!(out.contains("estimated-token per-file limit"));
    assert!(out.contains("truncated after 19,456 estimated tokens"));
}

#[test]
fn limiter_token_cut_keeps_surrogates_whole() {
    let out = Limiter::with_counter(|s| s.chars().count()).limit(&"😀".repeat(25_000));
    let kept = out.split("\n\n").next().unwrap();
    assert!(kept.chars().all(|c| c == '😀'));
    assert!(out.contains("estimated-token"));
}

#[test]
fn limiter_shares_the_token_budget_across_files() {
    let mut l = Limiter::with_counter(|s| s.len());
    assert_eq!(l.limit(&"a".repeat(12_000)), "a".repeat(12_000));
    let b = l.limit(&"b".repeat(12_000));
    assert!(b.starts_with(&format!("{}\n\n", "b".repeat(7 * 1024))));
    assert!(b.contains("combined read_files output"));
    assert!(b.contains("estimated-token limit"));
    assert_eq!(l.limit(""), "");
}

// ---- window --------------------------------------------------------------------------------

fn lines(n: usize) -> String {
    (1..=n).map(|i| format!("line{i}\n")).collect()
}

#[test]
fn window_returns_short_files_unchanged() {
    assert_eq!(window_file_read("a\nb\nc\n", None, None), "a\nb\nc\n");
    let full = lines(2000);
    assert_eq!(window_file_read(&full, None, None), full);
}

#[test]
fn window_caps_at_2000_lines_with_a_continue_hint() {
    let out = window_file_read(&lines(2500), None, None);
    assert!(out.contains("line2000\n\n[read_files: showing lines 1-2000 of 2500."));
    assert!(out.contains("offset=2001 to continue"));
    assert!(!out.contains("line2001"));
}

#[test]
fn window_offset_limit_and_end() {
    let out = window_file_read(&lines(100), Some(10), Some(5));
    assert!(out.starts_with("line10\nline11\nline12\nline13\nline14\n\n"));
    assert!(out.contains("showing lines 10-14 of 100."));
    assert!(out.contains("offset=15 to continue"));
    let tail = window_file_read(&lines(100), Some(90), Some(20));
    assert!(tail.contains("showing lines 90-100 of 100.]"));
    assert!(!tail.contains("to continue"));
    assert_eq!(
        window_file_read("a\nb\nc", Some(10), None),
        "[read_files: 3 lines total; offset 10 is beyond the end of the file.]"
    );
    let clamped = window_file_read(&lines(3000), Some(1), Some(5000));
    assert!(clamped.contains("showing lines 1-2000 of 3000."));
}

#[test]
fn window_shrinks_under_50k_chars() {
    let text: String = (0..100)
        .map(|_| format!("{}\n", "x".repeat(1000)))
        .collect();
    let out = window_file_read(&text, None, None);
    assert!(out.contains("showing lines 1-49 of 100."));
    assert!(out.contains("shortened to stay under 50,000 characters"));
    assert!(out.contains("offset=50 to continue"));
}

// ---- read_files ----------------------------------------------------------------------------

#[tokio::test]
async fn read_files_statuses() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(root, "a.txt", "alpha\n");
    write(root, ".env", "SECRET=1\n");
    write(root, ".env.example", "KEY=\n");
    write(root, ".gitignore", "build/\n");
    write(root, "build/out.txt", "x");
    write(root, "sub/dir/keep.txt", "k");
    std::fs::write(root.join("bin.dat"), b"ab\0cd").unwrap();
    let outside = tempfile::tempdir().unwrap();
    write(outside.path(), "o.txt", "out");
    let o = outside.path().join("o.txt").to_string_lossy().into_owned();
    let c = ctx(root);
    let got = call(
        &ReadFiles,
        json!({"paths": ["a.txt", "missing.txt", ".env", ".env.example", "build/out.txt", "bin.dat", "sub", o]}),
        &c,
    )
    .await;
    let content = |i: usize| got[i]["content"].as_str().unwrap().to_string();
    assert_eq!(
        got[0],
        json!({"path": "a.txt", "content": "alpha\n", "referencedBy": {}})
    );
    assert_eq!(content(1), "[FILE_DOES_NOT_EXIST]");
    assert_eq!(content(2), "[BLOCKED]");
    assert_eq!(content(3), "[TEMPLATE]\nKEY=\n");
    assert_eq!(content(4), "[BLOCKED]");
    assert_eq!(
        content(5),
        "[FILE_TOO_LARGE] [bin.dat is a binary file (5 bytes). Use run_terminal_command to inspect it."
    );
    assert_eq!(content(6), "[FILE_READ_ERROR]");
    assert_eq!(content(7), "out");
    assert_eq!(got[7]["path"], json!(o));

    let mut allowed = ctx(root);
    allowed.read_allow = vec![root.join("build")];
    let got = call(&ReadFiles, json!({"paths": "build/out.txt"}), &allowed).await;
    assert_eq!(got[0]["content"], "x");
}

#[tokio::test]
async fn read_files_windows_and_dedupe() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "f.txt", &lines(10));
    let c = ctx(dir.path());
    let got = call(
        &ReadFiles,
        json!({"paths": [
            {"path": "f.txt", "offset": 2, "limit": 2},
            {"path": "f.txt", "offset": 5, "limit": 1},
            {"path": "f.txt", "offset": 2, "limit": 2},
        ]}),
        &c,
    )
    .await;
    assert_eq!(got.as_array().unwrap().len(), 1);
    let text = got[0]["content"].as_str().unwrap();
    assert!(text.starts_with("line2\nline3\n\n[read_files: showing lines 2-3 of 10."));
    assert!(text.contains("\n\nline5\n\n[read_files: showing lines 5-5 of 10."));

    let whole = call(
        &ReadFiles,
        json!({"paths": [{"path": "f.txt", "offset": 3}, "f.txt"]}),
        &c,
    )
    .await;
    assert_eq!(whole[0]["content"], json!(lines(10)));
}

#[tokio::test]
async fn read_files_validation() {
    let dir = tempfile::tempdir().unwrap();
    let c = ctx(dir.path());
    assert_eq!(
        invalid(&ReadFiles, json!({}), &c).await,
        "Invalid parameters for read_files:\n- paths: Invalid input: expected array, received undefined"
    );
    assert_eq!(
        invalid(&ReadFiles, json!({"paths": []}), &c).await,
        "Invalid parameters for read_files:\n- paths: Paths cannot be empty"
    );
    assert_eq!(
        invalid(&ReadFiles, json!({"paths": ["", {"path": ""}, {}, {"path": "a", "offset": 0}, {"path": "a", "limit": 0}]}), &c).await,
        "Invalid parameters for read_files:\n- paths.0: Paths cannot be empty\n- paths.1.path: Paths cannot be empty\n- paths.2: Invalid input\n- paths.3.offset: Too small: expected number to be >=1\n- paths.4.limit: Too small: expected number to be >0"
    );
}

// ---- clean markdown ------------------------------------------------------------------------

#[test]
fn clean_markdown_strips_one_fence() {
    assert_eq!(
        clean_markdown_code_block("```typescript\nconst x = 1;\n```"),
        "const x = 1;"
    );
    assert_eq!(clean_markdown_code_block("plain"), "plain");
}

// ---- write_file ----------------------------------------------------------------------------

#[tokio::test]
async fn write_file_create_overwrite_same_and_crlf() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let c = ctx(root);
    let sep = std::path::MAIN_SEPARATOR;
    let got = call(
        &WriteFile,
        json!({"path": "new/x.ts", "content": "\n```ts\nlet a;\n```"}),
        &c,
    )
    .await;
    assert_eq!(
        got,
        json!({"file": format!("new{sep}x.ts"), "message": "Created file successfully."})
    );
    assert_eq!(read(root, "new/x.ts"), "let a;");

    let got = call(
        &WriteFile,
        json!({"path": "new/x.ts", "content": "let b;"}),
        &c,
    )
    .await;
    assert_eq!(got["message"], "String replace applied successfully.");
    assert_eq!(read(root, "new/x.ts"), "let b;");

    let got = call(
        &WriteFile,
        json!({"path": "./new/x.ts", "content": "let b;"}),
        &c,
    )
    .await;
    assert_eq!(
        got,
        json!({"file": "./new/x.ts", "errorMessage": "The new content was the same as the old content, skipping."})
    );

    write(root, "w.txt", "one\r\ntwo\r\n");
    let got = call(
        &WriteFile,
        json!({"path": "w.txt", "content": "one\ntwo\n"}),
        &c,
    )
    .await;
    assert_eq!(
        got["errorMessage"],
        "The new content was the same as the old content, skipping."
    );
    call(
        &WriteFile,
        json!({"path": "w.txt", "content": "one\nthree\n"}),
        &c,
    )
    .await;
    assert_eq!(read(root, "w.txt"), "one\r\nthree\r\n");
}

#[tokio::test]
async fn write_file_refuses_a_cut_off_rewrite() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let old: String = (0..40)
        .map(|i| format!("fn f{i}() {{ body(); }}\n"))
        .collect();
    write(root, "big.rs", &old);
    let got = call(
        &WriteFile,
        json!({"path": "big.rs", "content": "fn a() {\n    if x {\n        call("}),
        &ctx(root),
    )
    .await;
    assert_eq!(
        got["errorMessage"],
        "Refused to write `big.rs`: the new content (3 lines) is far shorter than the current file (41 lines) and ends with 3 unclosed brackets (last line: `call(`), so it looks like a cut-off copy of the file. Nothing was written; the file on disk is unchanged. To change part of this file, use str_replace. If you really mean to replace the whole file, send its complete new content in a single write_file call."
    );
    assert_eq!(read(root, "big.rs"), old);
}

#[tokio::test]
async fn write_file_validation_hint() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(
        invalid(&WriteFile, json!({"path": "a"}), &ctx(dir.path())).await,
        "Invalid parameters for write_file:\n- content: Invalid input: expected string, received undefined\n\nExpected shape: { \"path\": string, \"instructions\"?: string, \"content\": string }. Quote string values and escape newlines/quotes inside content."
    );
}

// ---- str_replace ---------------------------------------------------------------------------

async fn replace(root: &Path, file: &str, reps: Value) -> Value {
    call(
        &StrReplace,
        json!({"path": file, "replacements": reps}),
        &ctx(root),
    )
    .await
}

/// `replacements` sent as a JSON-encoded string (array or single object) is parsed and applied.
#[tokio::test]
async fn str_replace_accepts_replacements_as_a_json_string() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(root, "a.txt", "one\r\ntwo\r\n");
    replace(
        root,
        "a.txt",
        json!(r#"[{"oldString": "one\ntwo", "newString": "1\n2"}]"#),
    )
    .await;
    assert_eq!(read(root, "a.txt"), "1\r\n2\r\n");
    replace(
        root,
        "a.txt",
        json!(r#"{"oldString": "1", "newString": "x"}"#),
    )
    .await;
    assert_eq!(read(root, "a.txt"), "x\r\n2\r\n");
}

#[tokio::test]
async fn str_replace_exact_crlf_and_dollar_literal() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(root, "a.txt", "let a = 1;\r\nlet b = 2;\r\n");
    let got = replace(
        root,
        "a.txt",
        json!([{"oldString": "let a = 1;\nlet b", "newString": "let a = $$1;\nlet c"}]),
    )
    .await;
    assert_eq!(
        got,
        json!({"file": "a.txt", "message": "String replace applied successfully.", "eol": "crlf", "replaced": ["exact at line 1"]})
    );
    assert_eq!(read(root, "a.txt"), "let a = $$1;\r\nlet c = 2;\r\n");
}

/// Feedback item 11: a batch where an entry missed says so first; the matched entry still applies.
#[tokio::test]
async fn str_replace_partial_failure_leads_with_the_not_applied_count() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(root, "a.txt", "one\ntwo\n");
    let got = replace(
        root,
        "a.txt",
        json!([{"oldString": "one", "newString": "1"}, {"oldString": "zzz", "newString": "3"}]),
    )
    .await;
    let msg = got["message"].as_str().unwrap();
    assert!(msg.starts_with("1 of 2 replacements NOT applied"), "{got}");
    assert!(!msg.contains("applied successfully"), "{got}");
    assert_eq!(got["replaced"].as_array().unwrap().len(), 1, "{got}");
    assert_eq!(read(root, "a.txt"), "1\ntwo\n");
}

/// Feedback theme 19 (docs/llm-feedback-triage.md): the result names the strategy that matched
/// and the 1-based line of each replacement, plus the file's EOL; the indentation arm shifts a
/// `newString` written at `oldString`'s own indentation by the same prefix, and keeps one
/// written at another indentation as given.
#[tokio::test]
async fn str_replace_reports_the_match_strategy_line_and_eol_and_reindents_a_relative_new_string() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(
        root,
        "k.py",
        "def f():\n    if a:\n        x = 1\n        y = 2\n    return x\n",
    );
    let got = replace(
        root,
        "k.py",
        json!([{"oldString": "x = 1\ny = 2", "newString": "x = 10\ny = 20"}]),
    )
    .await;
    assert_eq!(got["message"], "String replace applied successfully.");
    assert_eq!(got["eol"], "lf");
    assert_eq!(
        got["replaced"],
        json!(["indented by 8 spaces at line 3 (newString indented the same)"])
    );
    assert_eq!(
        read(root, "k.py"),
        "def f():\n    if a:\n        x = 10\n        y = 20\n    return x\n"
    );

    // The model wrote newString at the file's real depth: taken as given (the pre-change path).
    write(root, "abs.py", "def f():\n    x = 1\n    y = 2\n");
    let got = replace(
        root,
        "abs.py",
        json!([{"oldString": "x = 1\ny = 2", "newString": "    z = 3"}]),
    )
    .await;
    assert_eq!(
        got["replaced"],
        json!(["indented by 4 spaces at line 2 (newString kept as given)"])
    );
    assert_eq!(read(root, "abs.py"), "def f():\n    z = 3\n");

    write(root, "tab.py", "if a:\n\tx = 1\n\ty = 2\n");
    let got = replace(
        root,
        "tab.py",
        json!([{"oldString": "x = 1\ny = 2", "newString": "x = 2"}]),
    )
    .await;
    assert_eq!(
        got["replaced"],
        json!(["indented by 1 tab at line 2 (newString indented the same)"])
    );
    assert_eq!(read(root, "tab.py"), "if a:\n\tx = 2\n");

    write(root, "m.txt", "a\r\nf(x,  y)\nz\n");
    let got = replace(
        root,
        "m.txt",
        json!([{"oldString": "f(x, y)", "newString": "g()"}]),
    )
    .await;
    assert_eq!(got["eol"], "mixed");
    assert_eq!(got["replaced"], json!(["ignoring whitespace at line 2"]));

    write(root, "two.txt", "x\nq\nx\n");
    let got = replace(
        root,
        "two.txt",
        json!([
            {"oldString": "x", "newString": "y", "allowMultiple": true},
            {"oldString": "q", "newString": "r"},
        ]),
    )
    .await;
    assert_eq!(
        got["replaced"],
        json!(["exact at lines 1, 3", "exact at line 2"])
    );
}

#[tokio::test]
async fn str_replace_indent_and_whitespace_fallbacks() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(root, "i.py", "def f():\n    x = 1\n    y = 2\n");
    replace(
        root,
        "i.py",
        json!([{"oldString": "x = 1\ny = 2", "newString": "    z = 3"}]),
    )
    .await;
    assert_eq!(read(root, "i.py"), "def f():\n    z = 3\n");

    write(root, "w.ts", "call(a,  b);\n");
    replace(
        root,
        "w.ts",
        json!([{"oldString": "call(a, b);", "newString": "done();"}]),
    )
    .await;
    assert_eq!(read(root, "w.ts"), "done();\n");
}

#[tokio::test]
async fn str_replace_multiple_partial_and_no_change() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(root, "m.txt", "x x\n");
    let got = replace(root, "m.txt", json!([{"oldString": "x", "newString": "y"}])).await;
    assert_eq!(
        got["errorMessage"],
        "Found 2 occurrences of \"x\" in the file. Please try again with a longer (more specified) old string or set allowMultiple to true.\n\nNo change to the file"
    );
    let got = replace(
        root,
        "m.txt",
        json!([
            {"oldString": "x", "newString": "y", "allowMultiple": true},
            {"oldString": "nope", "newString": "z"},
        ]),
    )
    .await;
    assert_eq!(
        got["message"],
        "1 of 2 replacements NOT applied: The old string \"nope\" was not found in the file, skipping. Please try again with a different old string that matches the file content exactly. File EOL: lf."
    );
    assert_eq!(read(root, "m.txt"), "y y\n");

    let got = replace(
        root,
        "gone.txt",
        json!([{"oldString": "a", "newString": "b"}]),
    )
    .await;
    assert_eq!(
        got,
        json!({"file": "gone.txt", "errorMessage": "The file does not exist, skipping. Please use the write_file tool to create the file."})
    );
}

#[tokio::test]
async fn str_replace_whitespace_only_old_is_not_found_and_file_untouched() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(root, "s.txt", "abc\n");
    let got = replace(
        root,
        "s.txt",
        json!([{"oldString": "   ", "newString": "X"}]),
    )
    .await;
    assert_eq!(
        got["errorMessage"],
        "The old string \"   \" was not found in the file, skipping. Please try again with a different old string that matches the file content exactly. File EOL: lf.\n\nNo change to the file"
    );
    assert_eq!(read(root, "s.txt"), "abc\n");
}

#[tokio::test]
async fn str_replace_not_found_hints_literal_backslash_n_and_names_eol() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(root, "e.txt", "one\ntwo\n");
    let got = replace(
        root,
        "e.txt",
        json!([{"oldString": "one\\ntwo", "newString": "X"}]),
    )
    .await;
    let msg = got["errorMessage"].as_str().unwrap();
    assert!(
        msg.contains("oldString contains literal \\n escapes; send real newlines."),
        "{msg}"
    );
    assert!(msg.contains("File EOL: lf."), "{msg}");
    assert_eq!(read(root, "e.txt"), "one\ntwo\n");

    write(root, "c.txt", "a\r\nb\r\n");
    let got = replace(
        root,
        "c.txt",
        json!([{"oldString": "zzz", "newString": "X"}]),
    )
    .await;
    let msg = got["errorMessage"].as_str().unwrap();
    assert!(msg.contains("File EOL: crlf."), "{msg}");
    assert!(!msg.contains("literal"), "{msg}");
}

#[tokio::test]
async fn str_replace_fallbacks_count_matches_and_respect_allow_multiple() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let twice = "  a\n  b\n  a\n  b\n";
    write(root, "i.txt", twice);
    let got = replace(
        root,
        "i.txt",
        json!([{"oldString": "a\nb", "newString": "c"}]),
    )
    .await;
    assert_eq!(
        got["errorMessage"],
        "Found 2 occurrences of \"a\\nb\" in the file. Please try again with a longer (more specified) old string or set allowMultiple to true.\n\nNo change to the file"
    );
    assert_eq!(read(root, "i.txt"), twice);
    replace(
        root,
        "i.txt",
        json!([{"oldString": "a\nb", "newString": "  c", "allowMultiple": true}]),
    )
    .await;
    assert_eq!(read(root, "i.txt"), "  c\n  c\n");

    write(root, "w.ts", "f(a,  b);\nf(a,   b);\n");
    let got = replace(
        root,
        "w.ts",
        json!([{"oldString": "f(a, b);", "newString": "g();"}]),
    )
    .await;
    assert!(
        got["errorMessage"]
            .as_str()
            .unwrap()
            .starts_with("Found 2 occurrences of \"f(a, b);\""),
        "{got}"
    );
    assert_eq!(read(root, "w.ts"), "f(a,  b);\nf(a,   b);\n");

    write(root, "one.ts", "f(a,  b);\nkeep(f);\n");
    replace(
        root,
        "one.ts",
        json!([{"oldString": "f(a, b);", "newString": "g();"}]),
    )
    .await;
    assert_eq!(read(root, "one.ts"), "g();\nkeep(f);\n");
}

#[tokio::test]
async fn str_replace_keeps_each_line_ending_in_a_mixed_file() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(root, "m.txt", "a\r\nb\nc\nd\r\n");
    replace(
        root,
        "m.txt",
        json!([{"oldString": "b\nc", "newString": "B\nC\nD"}]),
    )
    .await;
    assert_eq!(read(root, "m.txt"), "a\r\nB\nC\nD\nd\r\n");
    replace(
        root,
        "m.txt",
        json!([{"oldString": "a", "newString": "x\ny"}]),
    )
    .await;
    assert_eq!(read(root, "m.txt"), "x\r\ny\r\nB\nC\nD\nd\r\n");
}

#[tokio::test]
async fn str_replace_aliases_flat_shape_and_validation() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let c = ctx(root);
    write(root, "a.txt", "old\n");
    call(
        &StrReplace,
        json!({"path": "a.txt", "old_str": "old", "new_str": "new"}),
        &c,
    )
    .await;
    assert_eq!(read(root, "a.txt"), "new\n");

    assert_eq!(
        invalid(
            &StrReplace,
            json!({"path": "a.txt", "replacements": [{"oldString": "new"}]}),
            &c
        )
        .await,
        "Invalid parameters for str_replace:\nMissing required replacement fields:\n- replacements[0].newString\n\nIf the intent is deletion, set \"newString\": \"\" explicitly.\n\nExpected shape: { \"path\": string, \"replacements\": [{ \"oldString\": string, \"newString\": string, \"allowMultiple\"?: boolean }] }."
    );
    assert_eq!(
        invalid(&StrReplace, json!({"path": "", "replacements": []}), &c).await,
        "Invalid parameters for str_replace:\n- path: Path cannot be empty\n- replacements: Replacements cannot be empty\n\nExpected shape: { \"path\": string, \"replacements\": [{ \"oldString\": string, \"newString\": string, \"allowMultiple\"?: boolean }] }."
    );
}

// ---- registry ------------------------------------------------------------------------------

#[test]
fn all_exposes_the_file_tools() {
    let names: Vec<String> = harness::tools::all(Path::new("."), None)
        .iter()
        .map(|t| t.def().name)
        .collect();
    for n in ["read_files", "write_file", "str_replace"] {
        assert!(names.iter().any(|x| x == n), "{n} missing from {names:?}");
    }
}

#[test]
fn retired_tools_are_not_exposed() {
    let names: Vec<String> = harness::tools::all(Path::new("."), None)
        .iter()
        .map(|t| t.def().name)
        .collect();
    // Dropped 2026-10-27 (owner: fewest tools): each has a replacement in docs/harness.md#tools.
    for n in [
        "gravity_index",
        "render_ui",
        "read_docs",
        "edit_files",
        "list_directory",
        "tree",
        "task_stop",
        "list_agents",
        "suggest_followups",
        "exit_plan_mode",
        "view_image",
        "send_user_file",
    ] {
        assert!(!names.iter().any(|x| x == n), "{n} still in {names:?}");
    }
}

#[test]
fn a_repo_agents_mcp_json_adds_no_tools() {
    let plain = tempfile::tempdir().unwrap();
    let with_mcp = tempfile::tempdir().unwrap();
    std::fs::create_dir(with_mcp.path().join(".agents")).unwrap();
    std::fs::write(
        with_mcp.path().join(".agents").join("mcp.json"),
        r#"{"mcpServers":{"rea":{"command":"npx","args":["rea-agents@6.4.0","mcp"]}}}"#,
    )
    .unwrap();
    let names = |root: &Path| -> Vec<String> {
        harness::tools::all(root, None)
            .iter()
            .map(|t| t.def().name)
            .collect()
    };
    let got = names(with_mcp.path());
    assert_eq!(got, names(plain.path()));
    assert!(
        !got.iter()
            .any(|n| (n.starts_with("rea") && !n.starts_with("read")) || n.contains("mcp")),
        "{got:?}"
    );
}

mod send_file_marker {
    use harness::events::Event;
    use harness::send_file::{MAX_FILE_BYTES, deliver};
    use harness::tools::ToolCtx;

    fn ctx(dir: &std::path::Path) -> ToolCtx {
        ToolCtx {
            cwd: dir.to_path_buf(),
            session_dir: dir.to_path_buf(),
            read_allow: vec![],
            read_allow_all: false,
        }
    }

    fn block(path: &str) -> String {
        format!(r#"<send_file>{{"path": "{path}"}}</send_file>"#)
    }

    #[test]
    fn a_send_file_tag_in_any_case_is_read() {
        // Jobs 3a4746e4 / 069c4e79: deepseek lower-cased the gate tag; send_file gets the same.
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("report.md"), "hello").unwrap();
        let text = "Done.\n<SEND_FILE>{\"path\": \"report.md\"}</Send_File>";

        let (shown, events) = deliver(&ctx(tmp.path()), text);

        assert_eq!(events.len(), 1, "{events:?}");
        assert_eq!(shown, "Done.");
    }

    #[test]
    fn a_send_file_tag_with_attributes_is_read() {
        // Thread TH10 (deepseek-v4.1-flash, 2026-11-13): the model wrote
        // `<send_file path=".." caption=".."></send_file>`; the tag reached Discord as text.
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("a.cmd"), "x").unwrap();
        std::fs::write(tmp.path().join("b.ps1"), "yy").unwrap();
        // Audit 2026-11-13 of every session: the same thread also wrote `caption=` before
        // `path=` (4 turns); no other marker shape was found (bare `SAENGHARNESS_GATE {..}` lines
        // are the documented form).
        let text = "Done.\n<send_file caption=\"run as admin\" path=\"a.cmd\"></send_file>\n\
                    <send_file path='b.ps1' />\n<send_file path=\"nope.txt\">";

        let (shown, events) = deliver(&ctx(tmp.path()), text);

        let got: Vec<(bool, &str, u64)> = events
            .iter()
            .map(|e| match e {
                Event::SendFile {
                    path,
                    caption,
                    bytes,
                } => (path.ends_with("a.cmd"), caption.as_str(), *bytes),
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(got, [(true, "run as admin", 1), (false, "", 2)]);
        assert_eq!(
            shown,
            "Done.\n\n(File not sent: nope.txt: [FILE_DOES_NOT_EXIST])"
        );
    }

    #[test]
    fn only_unreadable_markers_get_feedback() {
        use harness::send_file::{marker_feedback, unreadable_markers};
        // Readable shapes (JSON, attributes, nested array, one object per line): silent.
        for clean in [
            "Done.",
            "Done.\n<send_file>{\"path\": \"a\"}</send_file>\n<send_file path=\"b\" />",
            "<suggest_followups>{\"followups\":[{\"prompt\":\"p\"}]}</suggest_followups>",
            "<followups><followups>[{\"prompt\":\"p\"}]</followups></followups>",
            "<followups>\n{\"prompt\":\"p\"}\n</followups>",
            "<followups></followups>",
        ] {
            assert_eq!(marker_feedback(clean), None, "{clean}");
        }
        // Unreadable: a send_file with no path (bad JSON, attributes without path) and a
        // followups body with no object; the whole block is quoted.
        let text = "Done.\n<send_file>not json</send_file>\n<send_file caption=\"c\"></send_file>\n\
                    <suggest_followups>- step one\n- step two</suggest_followups>";
        let bad = unreadable_markers(text);
        let blocks: Vec<&str> = bad.iter().map(|(b, _)| b.as_str()).collect();
        assert_eq!(
            blocks,
            [
                "<send_file>not json</send_file>",
                "<send_file caption=\"c\"></send_file>",
                "<suggest_followups>- step one\n- step two</suggest_followups>",
            ]
        );
        let note = marker_feedback(text).unwrap();
        assert_eq!(note.matches("- got: ").count(), 3, "{note}");
        assert!(note.contains("expected: <send_file>{"), "{note}");
        assert!(note.contains("expected: <suggest_followups>{"), "{note}");
    }

    #[test]
    fn a_project_file_is_sent_and_bad_ones_are_noted() {
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path();
        std::fs::write(d.join("report.md"), "hello").unwrap();
        std::fs::write(d.join(".env"), "SECRET=1").unwrap();
        std::fs::write(d.join(".gitignore"), "build/\n").unwrap();
        std::fs::create_dir(d.join("build")).unwrap();
        std::fs::write(d.join("build/key.pem"), "x").unwrap();
        std::fs::File::create(d.join("big.bin"))
            .unwrap()
            .set_len(MAX_FILE_BYTES + 1)
            .unwrap();
        let text = format!(
            "Done.\n<send_file>{{\"path\": \"report.md\", \"caption\": \"r\"}}</send_file>\n{}{}{}{}{}<send_file>not json</send_file>",
            block(".env"),
            block("build/key.pem"),
            block("nope.txt"),
            block("build"),
            block("big.bin"),
        );

        let (shown, events) = deliver(&ctx(d), &text);

        assert_eq!(events.len(), 1, "{events:?}");
        let Event::SendFile {
            path,
            caption,
            bytes,
        } = &events[0]
        else {
            panic!("{events:?}");
        };
        assert!(path.ends_with("report.md"), "{path}");
        assert_eq!((caption.as_str(), *bytes), ("r", 5));
        assert!(!shown.contains("<send_file>"), "{shown}");
        assert!(shown.starts_with("Done."), "{shown}");
        for note in [
            "File not sent: .env: [BLOCKED]",
            "File not sent: build/key.pem: [BLOCKED]",
            "File not sent: nope.txt: [FILE_DOES_NOT_EXIST]",
            "File not sent: build: Not a file",
            "at most 104857600 bytes",
            "File not sent: not json: expected {\"path\": \"...\", \"caption\": \"...\"}",
        ] {
            assert!(shown.contains(note), "{note} missing from {shown}");
        }
    }

    /// Owner 2026-11-06 (job 1877e668, gate B): a screenshot under a gitignored `.re/` was
    /// refused `[BLOCKED]`. A gitignored media/document file is sent; other gitignored types
    /// and `.env` secrets stay blocked.
    #[test]
    fn a_gitignored_media_or_document_file_is_sent() {
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path();
        std::fs::write(d.join(".gitignore"), ".re/\n").unwrap();
        std::fs::create_dir_all(d.join(".re/screens")).unwrap();
        for name in [
            "batch-start.png",
            "SHOT.JPG",
            "out.log",
            "id_rsa",
            "db.sqlite",
        ] {
            std::fs::write(d.join(".re/screens").join(name), "x").unwrap();
        }
        let text: String = [
            ".re/screens/batch-start.png",
            ".re/screens/SHOT.JPG",
            ".re/screens/out.log",
            ".re/screens/id_rsa",
            ".re/screens/db.sqlite",
        ]
        .iter()
        .map(|p| block(p))
        .collect();

        let (shown, events) = deliver(&ctx(d), &text);

        let sent: Vec<String> = events
            .iter()
            .map(|e| match e {
                Event::SendFile { path, .. } => path.replace('\\', "/"),
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(sent.len(), 3, "{sent:?} / {shown}");
        for (got, want) in sent.iter().zip(["batch-start.png", "SHOT.JPG", "out.log"]) {
            assert!(got.ends_with(want), "{got}");
        }
        for note in [
            "File not sent: .re/screens/id_rsa: [BLOCKED]",
            "File not sent: .re/screens/db.sqlite: [BLOCKED]",
        ] {
            assert!(shown.contains(note), "{note} missing from {shown}");
        }
    }

    #[test]
    fn text_without_blocks_is_untouched() {
        let tmp = tempfile::tempdir().unwrap();
        let (shown, events) = deliver(&ctx(tmp.path()), "plain <send_file> mention");
        assert_eq!(shown, "plain <send_file> mention");
        assert!(events.is_empty());
    }
}

/// Owner 2026-10-30 (job 6e85d5ba): `read_files` with a `cwd` key read nothing. `cwd` is taken
/// as the folder relative paths resolve against; absolute paths ignore it.
#[tokio::test]
async fn read_files_takes_a_cwd_for_relative_paths() {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "sub/a.txt",
        "inside sub
",
    );
    let c = ctx(dir.path());
    assert!(ReadFiles.aliases().contains(&"cwd"));
    let got = call(&ReadFiles, json!({"cwd": "sub", "paths": ["a.txt"]}), &c).await;
    assert!(got.to_string().contains("inside sub"), "{got}");
    let absolute = dir.path().join("sub").join("a.txt");
    let got = call(
        &ReadFiles,
        json!({"cwd": "elsewhere", "paths": [absolute.to_string_lossy()]}),
        &c,
    )
    .await;
    assert!(got.to_string().contains("inside sub"), "{got}");
}

/// `str_replace` with `write_file`'s `instructions` key: dropped, the edit goes through.
#[tokio::test]
async fn str_replace_ignores_an_instructions_key() {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "f.txt",
        "old
",
    );
    let c = ctx(dir.path());
    assert!(StrReplace.aliases().contains(&"instructions"));
    call(
        &StrReplace,
        json!({"path": "f.txt", "instructions": "swap it",
            "replacements": [{"oldString": "old", "newString": "new"}]}),
        &c,
    )
    .await;
    assert_eq!(
        read(dir.path(), "f.txt"),
        "new
"
    );
}

// ---- recovered tool-call shapes (2026-10-31, real sub-agent event logs) -------------------------

/// Shape 1: `replacements` is a string that starts with leaked `[{"oldString">` markup and the
/// `newString` moved to the top level.
#[tokio::test]
async fn str_replace_recovers_a_leaked_json_prefix_with_a_top_level_new_string() {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "f.rs",
        "struct S {\n    /// old text\n    refuse_backend: Mutex<bool>,\n}\n",
    );
    let got = call(
        &StrReplace,
        json!({
            "path": "f.rs",
            "replacements": "[{\"oldString\">    /// old text\n    refuse_backend: Mutex<bool>,\n}",
            "newString": "    /// new text\n    refuse_backend: Mutex<bool>,\n    extra: u8,\n}"
        }),
        &ctx(dir.path()),
    )
    .await;
    assert_eq!(
        got,
        json!({"file": "f.rs", "message": "String replace applied successfully.", "eol": "lf", "replaced": ["exact at line 2"]})
    );
    assert_eq!(
        read(dir.path(), "f.rs"),
        "struct S {\n    /// new text\n    refuse_backend: Mutex<bool>,\n    extra: u8,\n}\n"
    );
}

/// Shape 2: `replacements` is `<parameter name="oldString">…` markup (after a newline); the
/// old text keeps its trailing newline, the new one comes from the top level.
#[tokio::test]
async fn str_replace_recovers_a_leaked_parameter_tag() {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "t.md",
        "| row | 2026-10-29 |\nafter the worker exits the name is gone; <0.01 s | 2026-10-30\n| tail |\n",
    );
    let c = ctx(dir.path());
    call(
        &StrReplace,
        json!({
            "path": "t.md",
            "replacements": "\n<parameter name=\"oldString\">after the worker exits the name is gone; <0.01 s | 2026-10-30\n",
            "newString": "after the worker exits the name is gone; new row\n"
        }),
        &c,
    )
    .await;
    assert_eq!(
        read(dir.path(), "t.md"),
        "| row | 2026-10-29 |\nafter the worker exits the name is gone; new row\n| tail |\n"
    );
    // The same tag with a newline after it and a closing tag: the one leading newline and the
    // closing tag go, the rest stays as given.
    call(
        &StrReplace,
        json!({
            "path": "t.md",
            "replacements": "<parameter name=\"oldString\">\n| tail |\n</parameter>",
            "new_string": "| end |\n"
        }),
        &c,
    )
    .await;
    assert_eq!(
        read(dir.path(), "t.md"),
        "| row | 2026-10-29 |\nafter the worker exits the name is gone; new row\n| end |\n"
    );
}

/// Shape 3: no top-level `newString`; it sits inside the string, JSON-escaped, behind a broken
/// `","newString":"` seam.
#[tokio::test]
async fn str_replace_recovers_a_new_string_inside_the_broken_string() {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "t.rs",
        "fn t() {\n    assert_eq!(x, json!(\"plain\ntail\n",
    );
    let broken = r##"[{"oldString">    assert_eq!(x, json!(\"plain\n","newString":"    assert_eq!(x, json!(\"plain\"));\n}\n"}]"##;
    call(
        &StrReplace,
        json!({"path": "t.rs", "replacements": broken}),
        &ctx(dir.path()),
    )
    .await;
    assert_eq!(
        read(dir.path(), "t.rs"),
        "fn t() {\n    assert_eq!(x, json!(\"plain\"));\n}\ntail\n"
    );
}

/// Broken JSON in a string `replacements`: the error carries serde's position and a snippet.
#[tokio::test]
async fn str_replace_broken_json_string_names_column_and_snippet() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "f.txt", "keep\n");
    let broken = r#"[{"oldString": "keep", "newString" "x"}]"#;
    let msg = invalid(
        &StrReplace,
        json!({"path": "f.txt", "replacements": broken}),
        &ctx(dir.path()),
    )
    .await;
    assert!(msg.contains("expected `:` at line 1 column "), "{msg}");
    assert!(msg.contains(r#"near `ewString" "x"}]`"#), "{msg}");
    assert!(msg.contains("one tool with the same arguments"), "{msg}");
}

/// Without the marker or without any newString the string is reported as not a JSON array
/// (design cpp-feedback-guards D5, #62); a recovered oldString that is not in the file edits
/// nothing.
#[tokio::test]
async fn str_replace_keeps_the_error_when_it_cannot_recover() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "f.txt", "keep\n");
    let c = ctx(dir.path());
    for input in [
        json!({"path": "f.txt", "replacements": "just some words", "newString": "x"}),
        json!({"path": "f.txt", "replacements": "<parameter name=\"oldString\">keep\n"}),
    ] {
        let msg = invalid(&StrReplace, input, &c).await;
        assert!(
            msg.contains("- replacements: replacements is a string that is not a valid JSON array")
                && msg.contains("send a raw array of {oldString, newString} objects, not a string. Edit and str_replace are one tool with the same arguments."),
            "{msg}"
        );
        assert!(!msg.contains("replacements.0"), "{msg}");
    }
    // Valid JSON that is not an array: no serde part.
    let msg = invalid(
        &StrReplace,
        json!({"path": "f.txt", "replacements": "42"}),
        &c,
    )
    .await;
    assert!(
        !msg.contains("near `") && msg.contains("one tool with the same arguments"),
        "{msg}"
    );
    let got = call(
        &StrReplace,
        json!({"path": "f.txt",
            "replacements": "<parameter name=\"oldString\">absent</parameter>",
            "newString": "x"}),
        &c,
    )
    .await;
    assert!(got["errorMessage"].is_string(), "{got}");
    assert_eq!(read(dir.path(), "f.txt"), "keep\n");
}

// ---- read_files top-level offset / limit (2026-10-31) -----------------------------------------

/// `{"paths": [path], "offset", "limit"}` reads that window; `"cwd": ""` is ignored.
#[tokio::test]
async fn read_files_takes_a_top_level_offset_and_limit_for_one_path() {
    let dir = tempfile::tempdir().unwrap();
    let text: String = (1..=50).map(|n| format!("line {n}\n")).collect();
    write(dir.path(), "a.txt", &text);
    let c = ctx(dir.path());
    for key in ["offset", "limit"] {
        assert!(ReadFiles.aliases().contains(&key), "{key}");
    }
    let got = call(
        &ReadFiles,
        json!({"paths": ["a.txt"], "offset": 10, "limit": 3, "cwd": ""}),
        &c,
    )
    .await;
    let content = got[0]["content"].as_str().unwrap();
    assert!(
        content.contains("line 10") && content.contains("line 12"),
        "{content}"
    );
    assert!(
        !content.contains("line 9\n") && !content.contains("line 13"),
        "{content}"
    );
    // limit alone, and an object entry keeps its own values.
    let got = call(&ReadFiles, json!({"paths": ["a.txt"], "limit": 2}), &c).await;
    let content = got[0]["content"].as_str().unwrap();
    assert!(
        content.contains("line 2") && !content.contains("line 3\n"),
        "{content}"
    );
    let got = call(
        &ReadFiles,
        json!({"paths": [{"path": "a.txt", "offset": 20}], "offset": 5, "limit": 2}),
        &c,
    )
    .await;
    let content = got[0]["content"].as_str().unwrap();
    assert!(
        content.contains("line 20") && content.contains("line 21"),
        "{content}"
    );
    assert!(
        !content.contains("line 5\n") && !content.contains("line 22"),
        "{content}"
    );
}

/// More than one path: the window cannot say which file it is for.
#[tokio::test]
async fn read_files_rejects_a_top_level_window_for_several_paths() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "a.txt", "a\n");
    write(dir.path(), "b.txt", "b\n");
    let msg = invalid(
        &ReadFiles,
        json!({"paths": ["a.txt", "b.txt"], "offset": 1, "limit": 5}),
        &ctx(dir.path()),
    )
    .await;
    assert!(
        msg.contains("offset/limit go inside each paths entry: {path, offset, limit}"),
        "{msg}"
    );
    // The per-entry checks apply to the top-level values too.
    let msg = invalid(
        &ReadFiles,
        json!({"paths": ["a.txt"], "offset": 0, "limit": 0}),
        &ctx(dir.path()),
    )
    .await;
    assert!(
        msg.contains("offset: Too small: expected number to be >=1"),
        "{msg}"
    );
    assert!(
        msg.contains("limit: Too small: expected number to be >0"),
        "{msg}"
    );
}

/// `fresh` is a boolean top-level parameter that passes key validation; the tool itself ignores
/// it (the stub is the loop's, docs/efficiency.md#read-dedup).
#[tokio::test]
async fn read_files_accepts_the_fresh_flag() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "a.txt", "one\n");
    let def = ReadFiles.def();
    assert_eq!(def.parameters["properties"]["fresh"]["type"], "boolean");
    let input = json!({"paths": ["a.txt"], "fresh": true});
    let unknown = harness::tools::unrecognized_keys(
        "read_files",
        &def.parameters,
        ReadFiles.aliases(),
        &input,
    );
    assert!(unknown.is_none(), "{unknown:?}");
    let got = call(&ReadFiles, input, &ctx(dir.path())).await;
    assert_eq!(got[0]["content"], "one\n");
}

fn git_repo_with(root: &Path, rel: &str) {
    write(root, rel, "x\n");
    for args in [vec!["init", "-q"], vec!["add", "."]] {
        let ok = std::process::Command::new("git")
            .args(&args)
            .current_dir(root)
            .status()
            .unwrap()
            .success();
        assert!(ok, "git {args:?}");
    }
}

#[tokio::test]
async fn read_files_missing_path_suggests_tracked_matches() {
    let dir = tempfile::tempdir().unwrap();
    git_repo_with(dir.path(), "src/deep/rollover.rs");
    let got = call(
        &ReadFiles,
        json!({"paths": ["rollover.rs"]}),
        &ctx(dir.path()),
    )
    .await;
    assert_eq!(
        got[0]["content"],
        "[FILE_DOES_NOT_EXIST] Did you mean: src/deep/rollover.rs"
    );
}

#[tokio::test]
async fn read_files_missing_path_in_non_git_dir_is_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "src/deep/rollover.rs", "x\n");
    let got = call(
        &ReadFiles,
        json!({"paths": ["rollover.rs"]}),
        &ctx(dir.path()),
    )
    .await;
    assert_eq!(got[0]["content"], "[FILE_DOES_NOT_EXIST]");
}
