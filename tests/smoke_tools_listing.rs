//! Live smoke: glob on a real git repo (docs/harness.md#tools).
//! Run: `cargo test --test all smoke_tools_listing:: -- --ignored --nocapture`.

use std::ffi::OsString;
use std::path::Path;

use common::process::program::{Program, ProgramInputs};
use common::process::spawn::{ConsoleMode, SpawnSpec, std_command};
use harness::tools::listing::{self, Glob};
use harness::tools::{Tool, ToolCtx};
use serde_json::{Value, json};

fn write(root: &Path, rel: &str, text: &str) {
    let p = root.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

fn git(root: &Path, args: &[&str]) -> String {
    let inputs = ProgramInputs::default();
    let spec = SpawnSpec {
        program: &Program::Git,
        inputs: &inputs,
        args: args.iter().map(OsString::from).collect(),
        cwd: Some(root.to_path_buf()),
        console: ConsoleMode::NoWindow,
        show_tool_consoles: false,
    };
    let out = std_command(&spec).unwrap().output().unwrap();
    assert!(out.status.success(), "git {args:?} failed");
    String::from_utf8(out.stdout).unwrap()
}

fn call(tool: &dyn Tool, root: &Path, input: Value) -> Value {
    let ctx = ToolCtx {
        cwd: root.to_path_buf(),
        session_dir: root.to_path_buf(),
        read_allow: Vec::new(),
        read_allow_all: false,
    };
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let text = rt.block_on(tool.call(input, &ctx)).unwrap();
    println!("{text}");
    serde_json::from_str(&text).unwrap()
}

/// glob agrees with `git ls-files --others --cached --exclude-standard` on one pattern.
#[test]
#[ignore = "live: real git; run with --ignored"]
fn glob_on_a_real_git_repo() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    git(root, &["init", "-q"]);
    write(root, ".gitignore", "target/\nnode_modules/\n*.log\n");
    write(root, "src/main.rs", "");
    write(root, "src/util/mod.rs", "");
    write(root, "src/util/deep/inner.rs", "");
    write(root, "target/debug/build.rs", "");
    write(root, "node_modules/pkg/index.rs", "");
    write(root, "notes.log", "");
    write(root, "sub/.gitignore", "gen/\n");
    write(root, "sub/gen/out.rs", "");
    write(root, "sub/keep.rs", "");
    write(root, ".config/hidden.rs", "");
    git(root, &["add", "src/main.rs"]);

    let pattern = "**/*.rs";
    let tracked: Vec<String> = git(
        root,
        &["ls-files", "--others", "--cached", "--exclude-standard"],
    )
    .lines()
    .map(str::to_string)
    .collect();
    let mut want = listing::micromatch(&tracked, pattern);
    let r = call(&Glob { home: None }, root, json!({"pattern": pattern}));
    let mut got: Vec<String> = serde_json::from_value(r["files"].clone()).unwrap();
    want.sort();
    got.sort();
    assert_eq!(got, want);
    assert_eq!(
        got,
        [
            "src/main.rs",
            "src/util/deep/inner.rs",
            "src/util/mod.rs",
            "sub/keep.rs"
        ]
    );
}

/// S5.28: glob over this real checkout stays fast on pathological patterns (memoised matcher,
/// brace cap) and still finds real files; the walk runs on a blocking thread (review M5.12r).
#[test]
#[ignore = "live: this repo's real tree; run with --ignored"]
fn glob_survives_pathological_patterns_on_the_real_repo() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let started = std::time::Instant::now();
    let real = call(
        &Glob { home: None },
        root,
        json!({"pattern": "crates/*/src/**/listing.rs"}),
    );
    assert_eq!(
        real["files"],
        json!(["crates/harness/src/tools/listing.rs"]),
        "{real}"
    );
    let stars = format!("**/{}z", "*a".repeat(16));
    let bad = call(&Glob { home: None }, root, json!({"pattern": stars}));
    assert_eq!(bad["count"], 0, "{bad}");
    let braces = "{a,b}".repeat(32);
    let bomb = call(&Glob { home: None }, root, json!({"pattern": braces}));
    assert_eq!(bomb["count"], 0, "{bomb}");
    let ms = started.elapsed().as_millis();
    println!("3 globs over the repo in {ms} ms");
    assert!(ms < 20_000, "{ms} ms");
}
