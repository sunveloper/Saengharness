//! Live smoke: the file tools from `tools::all()` on a real temp project, real o200k
//! tokenizer, real `.gitignore`. Run: `cargo test --test all smoke_tools_files:: -- --ignored`.

use std::path::Path;

use harness::tools::{Tool, ToolCtx, all};
use serde_json::{Value, json};

fn tool(name: &str) -> Box<dyn Tool> {
    all(Path::new("."), None)
        .into_iter()
        .find(|t| t.def().name == name)
        .unwrap_or_else(|| panic!("{name} not registered"))
}

async fn run(name: &str, input: Value, ctx: &ToolCtx) -> Value {
    let out = tool(name).call(input, ctx).await.expect("tool call");
    serde_json::from_str(&out).expect("json result")
}

#[tokio::test]
#[ignore]
async fn smoke_file_tools_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::write(root.join(".gitignore"), "secret.txt\n").unwrap();
    std::fs::write(root.join("secret.txt"), "hidden").unwrap();
    std::fs::write(root.join(".env"), "TOKEN=x").unwrap();
    std::fs::write(root.join("big.txt"), "x ".repeat(150_000)).unwrap();
    let ctx = ToolCtx {
        cwd: root.to_path_buf(),
        session_dir: root.join(".session"),
        read_allow: Vec::new(),
        read_allow_all: false,
    };

    let got = run(
        "write_file",
        json!({"path": "src/main.rs", "content": "fn main() {\n    println!(\"hi\");\n}\n"}),
        &ctx,
    )
    .await;
    assert_eq!(got["message"], "Created file successfully.");

    let got = run(
        "str_replace",
        json!({"path": "src/main.rs", "replacements": [{"oldString": "\"hi\"", "newString": "\"hello\""}]}),
        &ctx,
    )
    .await;
    assert_eq!(got["message"], "String replace applied successfully.");

    std::fs::write(root.join("b.txt"), "one\r\ntwo\r\n").unwrap();
    let got = run(
        "str_replace",
        json!({"path": "b.txt", "replacements": [
            {"oldString": "one", "newString": "uno"},
            {"oldString": "two", "newString": "dos"},
        ]}),
        &ctx,
    )
    .await;
    assert_eq!(got["message"], "String replace applied successfully.");
    let got = run(
        "str_replace",
        json!({"path": "nope.txt", "replacements": [{"oldString": "a", "newString": "b"}]}),
        &ctx,
    )
    .await;
    assert!(got["errorMessage"].is_string(), "{got}");
    assert_eq!(
        std::fs::read_to_string(root.join("b.txt")).unwrap(),
        "uno\r\ndos\r\n"
    );

    let got = run(
        "read_files",
        json!({"paths": ["src/main.rs", "secret.txt", ".env", "big.txt", {"path": "b.txt", "offset": 2, "limit": 1}]}),
        &ctx,
    )
    .await;
    let by_path = |p: &str| {
        got.as_array()
            .unwrap()
            .iter()
            .find(|e| e["path"] == p)
            .unwrap_or_else(|| panic!("{p} missing in {got}"))["content"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let sep = std::path::MAIN_SEPARATOR;
    assert!(by_path(&format!("src{sep}main.rs")).contains("\"hello\""));
    assert_eq!(by_path("secret.txt"), "[BLOCKED]");
    assert_eq!(by_path(".env"), "[BLOCKED]");
    let big = by_path("big.txt");
    assert!(
        big.contains("[FILE_TOO_LARGE]"),
        "real tokenizer must cut 300,000 chars"
    );
    assert!(by_path("b.txt").starts_with("dos\r\n\n[read_files: showing lines 2-2 of 2."));
}

#[tokio::test]
#[ignore]
async fn str_replace_never_corrupts_on_blank_ambiguous_or_mixed_eol_input() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let ctx = ToolCtx {
        cwd: root.to_path_buf(),
        session_dir: root.join(".session"),
        read_allow: Vec::new(),
        read_allow_all: false,
    };
    let started = std::time::Instant::now();
    let edit = |file: &str, old: &str, new: &str| json!({"path": file, "replacements": [{"oldString": old, "newString": new}]});

    std::fs::write(root.join("blank.txt"), "abc\n").unwrap();
    let got = run("str_replace", edit("blank.txt", "   ", "X"), &ctx).await;
    assert!(
        got["errorMessage"]
            .as_str()
            .unwrap()
            .contains("was not found")
    );
    assert_eq!(
        std::fs::read_to_string(root.join("blank.txt")).unwrap(),
        "abc\n"
    );

    std::fs::write(root.join("dup.py"), "    a\n    b\n    a\n    b\n").unwrap();
    let got = run("str_replace", edit("dup.py", "a\nb", "c"), &ctx).await;
    assert!(
        got["errorMessage"]
            .as_str()
            .unwrap()
            .starts_with("Found 2 occurrences")
    );
    assert_eq!(
        std::fs::read_to_string(root.join("dup.py")).unwrap(),
        "    a\n    b\n    a\n    b\n"
    );

    std::fs::write(root.join("mixed.txt"), "head\r\nmid\nlast\n").unwrap();
    let got = run("str_replace", edit("mixed.txt", "mid", "m1\nm2"), &ctx).await;
    assert_eq!(got["message"], "String replace applied successfully.");
    assert_eq!(
        std::fs::read_to_string(root.join("mixed.txt")).unwrap(),
        "head\r\nm1\nm2\nlast\n"
    );
    eprintln!("str_replace smoke: {} ms", started.elapsed().as_millis());
}

/// A canonical (`\\?\C:\...`) project root still sees its own files as inside the project, so
/// `.gitignore` keeps blocking a file passed by its plain absolute path.
#[cfg(windows)]
#[tokio::test]
#[ignore]
async fn smoke_verbatim_root_keeps_ignore_rules() {
    let dir = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(dir.path()).unwrap();
    assert!(root.to_string_lossy().starts_with(r"\\?\"), "{root:?}");
    std::fs::write(root.join(".gitignore"), "secret.txt\n").unwrap();
    std::fs::write(root.join("secret.txt"), "hidden").unwrap();
    let plain = dir.path().join("secret.txt").to_string_lossy().into_owned();
    let ctx = ToolCtx {
        cwd: root.clone(),
        session_dir: root.join(".session"),
        read_allow: Vec::new(),
        read_allow_all: false,
    };
    let started = std::time::Instant::now();
    let got = run("read_files", json!({"paths": [plain]}), &ctx).await;
    assert_eq!(got[0]["content"], "[BLOCKED]", "{got}");
    println!(
        "verbatim root blocked in {} ms",
        started.elapsed().as_millis()
    );
}

/// S11.255 (feedback theme 19 / +L#50, docs/llm-feedback-triage.md): a real Python file edited
/// through `tools::all()`'s `str_replace` with an `oldString` written at its own indentation inside
/// a nested block; the result names the strategy and line, the file's EOL, and the real
/// `python -c compile()` accepts the edited file (the L#1 IndentationError is gone).
#[tokio::test]
#[ignore]
async fn str_replace_reports_strategy_line_and_eol_and_the_reindented_python_still_compiles() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let ctx = ToolCtx {
        cwd: root.to_path_buf(),
        session_dir: root.join(".session"),
        read_allow: Vec::new(),
        read_allow_all: false,
    };
    let started = std::time::Instant::now();
    std::fs::write(
        root.join("deep.py"),
        "def f(a):\r\n    if a:\r\n        x = 1\r\n        y = 2\r\n        return x + y\r\n    return 0\r\n",
    )
    .unwrap();
    let got = run(
        "str_replace",
        json!({"path": "deep.py", "replacements": [{"oldString": "x = 1\ny = 2", "newString": "x = 10\nif a > 1:\n    y = 20\nelse:\n    y = 2"}]}),
        &ctx,
    )
    .await;
    assert_eq!(
        got["message"], "String replace applied successfully.",
        "{got}"
    );
    assert_eq!(got["eol"], "crlf", "{got}");
    assert_eq!(
        got["replaced"],
        json!(["indented by 8 spaces at line 3 (newString indented the same)"]),
        "{got}"
    );
    let text = std::fs::read_to_string(root.join("deep.py")).unwrap();
    assert_eq!(
        text,
        "def f(a):\r\n    if a:\r\n        x = 10\r\n        if a > 1:\r\n            y = 20\r\n        else:\r\n            y = 2\r\n        return x + y\r\n    return 0\r\n"
    );
    let out = std::process::Command::new("python")
        .args(["-c", "import sys; compile(open(sys.argv[1], encoding='utf-8').read(), sys.argv[1], 'exec'); print('compiled')", "deep.py"])
        .current_dir(root)
        .output()
        .expect("python on PATH");
    assert!(
        out.status.success() && String::from_utf8_lossy(&out.stdout).trim() == "compiled",
        "stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    println!(
        "str_replace strategy/eol smoke: {} ms",
        started.elapsed().as_millis()
    );
}

/// S11.259 (feedback theme 24 / L#49, docs/llm-feedback-triage.md): the real `read_files` on
/// this repo's `docs/harness.md` then `docs/orchestrator.md` in one call hits the shared 20,000-token
/// budget on the second file; its cut notice names the 1-based line it stopped at and the
/// `{path, offset}` call, and that call, run for real, starts exactly at that line.
#[tokio::test]
#[ignore = "live: real repo docs; run with --ignored"]
async fn read_files_cut_points_at_the_line_and_the_continue_call_reads_from_it() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let ctx = ToolCtx {
        cwd: root.to_path_buf(),
        session_dir: root.join(".session"),
        read_allow: Vec::new(),
        read_allow_all: false,
    };
    let started = std::time::Instant::now();
    let out = run(
        "read_files",
        json!({"paths": ["docs/harness.md", "docs/orchestrator.md"]}),
        &ctx,
    )
    .await;
    let sep = std::path::MAIN_SEPARATOR;
    let by_path = |got: &Value, p: &str| -> String {
        got.as_array()
            .unwrap()
            .iter()
            .find(|e| e["path"] == p)
            .unwrap_or_else(|| panic!("{p} missing in {got}"))["content"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let second = by_path(&out, &format!("docs{sep}orchestrator.md"));
    let notice_at = second
        .rfind("[FILE_TOO_LARGE]")
        .expect("the second file was cut");
    let notice = &second[notice_at..];
    assert!(notice.contains("combined read_files output"), "{notice}");
    let stopped_at = notice.find("Stopped at line ").expect("line pointer");
    let line: usize = notice[stopped_at + "Stopped at line ".len()..]
        .split(';')
        .next()
        .unwrap()
        .replace(',', "")
        .parse()
        .expect("line number");
    let shown = format!("docs{sep}orchestrator.md");
    assert!(
        notice.contains(&format!(
            "continue with {{path: {}, offset: {line}}}",
            Value::String(shown.clone())
        )),
        "{notice}"
    );
    // The continue call: its first line is the real file's line `line`.
    let cont = run(
        "read_files",
        json!({"paths": [{"path": "docs/orchestrator.md", "offset": line, "limit": 3}]}),
        &ctx,
    )
    .await;
    let text = std::fs::read_to_string(root.join("docs/orchestrator.md")).unwrap();
    let expected = text.lines().nth(line - 1).expect("that line exists");
    let got = by_path(&cont, &shown);
    assert!(
        got.starts_with(expected),
        "expected line {line} first:
{expected}
--- got:
{}",
        &got[..got.len().min(300)]
    );
    // The kept text ends just before that line: its last line is line-1 (or a prefix of `line`).
    let kept = &second[..notice_at];
    let before = text.lines().nth(line - 2).expect("previous line");
    assert!(
        kept.trim_end().ends_with(before.trim_end())
            || expected.starts_with(kept.lines().last().unwrap_or("")),
        "kept text does not end at line {}",
        line - 1
    );
    println!(
        "read_files cut pointer smoke: stopped at line {line} of {}, {} ms",
        text.lines().count(),
        started.elapsed().as_millis()
    );
}
