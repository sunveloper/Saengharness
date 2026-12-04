// From Codebuff (Apache-2.0), translated to Rust and modified; see docs/third-party-notices.md.
//! glob and the project file tree walk (docs/harness.md#tools): the tree and glob handler tests, on
//! real temp dirs.

use std::path::Path;

use harness::tools::file_tree::{self, FileTreeNode};
use harness::tools::listing::{self, Glob};
use harness::tools::{Tool, ToolCtx, ToolError};
use serde_json::{Value, json};

fn write(root: &Path, rel: &str, text: &str) {
    let p = root.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

fn ctx(root: &Path) -> ToolCtx {
    ToolCtx {
        cwd: root.to_path_buf(),
        session_dir: root.to_path_buf(),
        read_allow: Vec::new(),
        read_allow_all: false,
    }
}

fn files(root: &Path) -> Vec<String> {
    file_tree::flatten(&file_tree::project_file_tree(
        root,
        None,
        file_tree::DEFAULT_MAX_FILES,
    ))
}

fn find<'a>(nodes: &'a [FileTreeNode], path: &str) -> Option<&'a FileTreeNode> {
    for n in nodes {
        if n.path == path {
            return Some(n);
        }
        if let Some(found) = n.children.as_deref().and_then(|c| find(c, path)) {
            return Some(found);
        }
    }
    None
}

async fn run(tool: &dyn Tool, root: &Path, input: Value) -> Result<String, ToolError> {
    tool.call(input, &ctx(root)).await
}

async fn run_json(tool: &dyn Tool, root: &Path, input: Value) -> Value {
    serde_json::from_str(&run(tool, root, input).await.unwrap()).unwrap()
}

// ---- project file tree ----

#[test]
fn home_root_gets_a_shallow_scan_without_dotfiles() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    write(home, "top-level.txt", "");
    write(home, "proj/README.md", "");
    write(home, "proj/docs/guide.md", "");
    write(home, "proj/docs/deep/buried.md", "");
    write(home, ".hidden/secret.txt", "");
    let tree = file_tree::project_file_tree(home, Some(home), file_tree::DEFAULT_MAX_FILES);
    let all = file_tree::flatten(&tree);
    assert!(all.contains(&"top-level.txt".to_string()));
    assert!(all.contains(&"proj/README.md".to_string()));
    assert!(all.contains(&"proj/docs/guide.md".to_string()));
    let deep = find(&tree, "proj/docs/deep").expect("deep dir node");
    assert_eq!(deep.children.as_deref().map(<[_]>::len), Some(0));
    assert!(!all.iter().any(|f| f.contains("buried")));
    assert!(!all.iter().any(|f| f.starts_with(".hidden")));
    assert!(find(&tree, ".hidden").is_none());
}

#[test]
fn project_scan_has_no_depth_limit_and_forward_slashes() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "a/b/c/d/e.txt", "");
    write(dir.path(), "app/src/main/Inventory.kt", "");
    let all = files(dir.path());
    assert!(all.contains(&"a/b/c/d/e.txt".to_string()));
    assert!(all.contains(&"app/src/main/Inventory.kt".to_string()));
}

#[test]
fn nested_gitignore_prunes_its_own_subtree() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(root, "app/.gitignore", "build/\n");
    write(root, "app/build/out.bin", "");
    write(root, "app/src/a.kt", "");
    write(root, "build/kept.txt", "");
    let all = files(root);
    assert!(!all.iter().any(|f| f.starts_with("app/build/")));
    assert!(all.contains(&"app/src/a.kt".to_string()));
    assert!(all.contains(&"build/kept.txt".to_string()));
}

#[test]
fn a_nested_repo_the_wrapper_ignores_is_walked_with_its_own_rules() {
    // `C:/1/Wrapper` + `Demo Project/` (owner, 2026-10-27): glob and tree use this walk.
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::create_dir(root.join(".git")).unwrap();
    write(
        root,
        ".gitignore",
        "inner/
plain/
*.log
",
    );
    write(root, "plain/p.ts", "");
    std::fs::create_dir_all(root.join("inner/.git")).unwrap();
    write(
        root,
        "inner/.gitignore",
        "dist/
",
    );
    write(root, "inner/src/a.ts", "");
    write(root, "inner/run.log", "");
    write(root, "inner/dist/b.js", "");
    write(
        root,
        "inner/deep/.git",
        "gitdir: x
",
    );
    write(root, "inner/deep/d.ts", "");
    let all = files(root);
    for kept in [
        "inner/src/a.ts",
        "inner/run.log",
        "inner/deep/d.ts",
        "inner/.gitignore",
    ] {
        assert!(all.contains(&kept.to_string()), "{kept} missing: {all:?}");
    }
    assert!(
        !all.iter()
            .any(|f| f.starts_with("plain/") || f.starts_with("inner/dist/")),
        "{all:?}"
    );
    assert!(
        !all.iter()
            .any(|f| f.contains("/.git/") || f.ends_with("/.git")),
        "{all:?}"
    );
}

#[tokio::test]
async fn glob_shows_a_nested_repo_the_wrapper_ignores() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(
        root,
        ".gitignore",
        "Demo Project/
",
    );
    std::fs::create_dir_all(root.join("Demo Project/.git")).unwrap();
    write(root, "Demo Project/src/cost.ts", "");
    let g = run(&Glob { home: None }, root, json!({"pattern": "**/*.ts"}))
        .await
        .unwrap();
    assert!(g.contains("Demo Project/src/cost.ts"), "{g}");
}

/// Owner 2026-11-16 (gate B): under `read_allow_all` (every Anvil turn) glob lists what
/// `read_files` can open: gitignored and default-ignored files; `.git` and `.env` secrets stay
/// hidden.
#[tokio::test]
async fn glob_under_read_allow_all_lists_ignored_files_but_not_git_or_env_secrets() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(root, ".gitignore", "build/\n*.log\n");
    write(root, "build/out.js", "");
    write(root, "run.log", "");
    write(root, "node_modules/pkg/index.js", "");
    write(root, "src/a.js", "");
    write(root, ".env", "SECRET=1");
    write(root, ".env.example", "SECRET=");
    write(root, ".git/config", "");
    let closed = run(&Glob { home: None }, root, json!({"pattern": "**/*"}))
        .await
        .unwrap();
    for hidden in ["build/out.js", "run.log", "node_modules/pkg/index.js"] {
        assert!(
            !closed.contains(hidden),
            "{hidden} shown while closed: {closed}"
        );
    }
    let mut open = ctx(root);
    open.read_allow_all = true;
    let listed = |pattern: &'static str| {
        let open = &open;
        async move {
            let shown: Value = serde_json::from_str(
                &Glob { home: None }
                    .call(json!({"pattern": pattern}), open)
                    .await
                    .unwrap(),
            )
            .unwrap();
            shown["files"]
                .as_array()
                .unwrap()
                .iter()
                .map(|f| f.as_str().unwrap().to_string())
                .collect::<Vec<String>>()
        }
    };
    let files = listed("**/*").await;
    for kept in [
        "build/out.js",
        "run.log",
        "node_modules/pkg/index.js",
        "src/a.js",
    ] {
        assert!(files.iter().any(|f| f == kept), "{kept} missing: {files:?}");
    }
    // micromatch needs a literal dot for dotfiles: the env rule is checked by its own pattern.
    assert_eq!(listed(".env*").await, [".env.example"], "env secret listed");
    assert!(listed(".git/*").await.is_empty(), ".git listed");
}

#[test]
fn gitignore_in_a_bracketed_dir_stays_scoped() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(root, "[4K- HDR]/.gitignore", "logs\n");
    write(root, "[4K- HDR]/logs/x.log", "");
    write(root, "[4K- HDR]/movie.mkv", "");
    write(root, "logs/y.log", "");
    let all = files(root);
    assert!(!all.contains(&"[4K- HDR]/logs/x.log".to_string()));
    assert!(all.contains(&"[4K- HDR]/movie.mkv".to_string()));
    assert!(all.contains(&"logs/y.log".to_string()));
}

#[test]
fn anchored_rule_in_a_nested_gitignore_is_relative_to_its_dir() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(root, "pkg/.gitignore", "/dist\n");
    write(root, "pkg/dist/a.js", "");
    write(root, "pkg/src/dist/b.js", "");
    write(root, "dist/c.js", "");
    let all = files(root);
    assert!(!all.contains(&"pkg/dist/a.js".to_string()));
    assert!(all.contains(&"pkg/src/dist/b.js".to_string()));
    assert!(all.contains(&"dist/c.js".to_string()));
}

#[test]
fn nested_negation_cannot_reinclude_under_an_excluded_dir() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(root, ".gitignore", "vendor/\n");
    write(root, "vendor/lib/.gitignore", "!keep.txt\n");
    write(root, "vendor/lib/keep.txt", "");
    assert!(!files(root).iter().any(|f| f.starts_with("vendor/")));
}

#[test]
fn invalid_rule_is_skipped_and_the_rest_kept() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(root, ".gitignore", "[~-a]\nbuild/\n");
    write(root, "build/x.txt", "");
    write(root, "src/y.txt", "");
    let all = files(root);
    assert!(!all.contains(&"build/x.txt".to_string()));
    assert!(all.contains(&"src/y.txt".to_string()));
}

#[test]
fn a_file_root_is_unreadable_and_yields_an_empty_tree() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "plain.txt", "x");
    let tree = file_tree::project_file_tree(
        &dir.path().join("plain.txt"),
        None,
        file_tree::DEFAULT_MAX_FILES,
    );
    assert!(tree.is_empty());
}

#[test]
fn a_missing_root_yields_an_empty_tree() {
    let dir = tempfile::tempdir().unwrap();
    let tree =
        file_tree::project_file_tree(&dir.path().join("nope"), None, file_tree::DEFAULT_MAX_FILES);
    assert!(tree.is_empty());
}

#[test]
fn file_cap_stops_mid_directory_and_keeps_only_that_many_files() {
    let dir = tempfile::tempdir().unwrap();
    for f in 0..5 {
        write(dir.path(), &format!("f{f}.txt"), "");
    }
    write(dir.path(), "sub/deep.txt", "");
    let tree = file_tree::project_file_tree(dir.path(), None, 2);
    let all = file_tree::flatten(&tree);
    assert_eq!(all.len(), 2, "{all:?}");
    assert!(!all.contains(&"sub/deep.txt".to_string()));
}

#[test]
fn a_dangling_symlink_is_skipped_and_the_rest_kept() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(root, "real.txt", "");
    #[cfg(unix)]
    let linked = std::os::unix::fs::symlink("missing-target", root.join("dangling")).is_ok();
    #[cfg(windows)]
    let linked =
        std::os::windows::fs::symlink_file("missing-target", root.join("dangling")).is_ok();
    if !linked {
        // Windows without symlink privilege: the stat-failure branch cannot be built here.
        eprintln!("symlink creation not permitted, skipping");
        return;
    }
    let tree = file_tree::project_file_tree(root, None, file_tree::DEFAULT_MAX_FILES);
    assert_eq!(file_tree::flatten(&tree), vec!["real.txt".to_string()]);
    assert!(find(&tree, "dangling").is_none());
}

// ---- micromatch ----

#[test]
fn micromatch_quirks() {
    let list: Vec<String> = [
        "a.ts",
        "src/b.ts",
        "src/deep/c.ts",
        ".hidden.ts",
        "src/.dot/d.ts",
        "x.js",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    let m = |p: &str| listing::micromatch(&list, p);
    assert_eq!(m("*.ts"), ["a.ts"]);
    assert_eq!(m("**/*.ts"), ["a.ts", "src/b.ts", "src/deep/c.ts"]);
    assert_eq!(m(".*.ts"), [".hidden.ts"]);
    assert_eq!(m("src/**/*.ts"), ["src/b.ts", "src/deep/c.ts"]);
    assert_eq!(
        m("**/*.{ts,js}"),
        ["a.ts", "src/b.ts", "src/deep/c.ts", "x.js"]
    );
    assert_eq!(m("?.ts"), ["a.ts"]);
    assert_eq!(m("[ax].*"), ["a.ts", "x.js"]);
    assert_eq!(m("[!a].*"), ["x.js"]);
    assert_eq!(m("!**/*.ts"), [".hidden.ts", "src/.dot/d.ts", "x.js"]);
    assert_eq!(m("./x.js"), ["x.js"]);
}

/// Runs `micromatch` on a thread; `None` = still running after 2 s (the thread is abandoned).
fn match_within_2s(list: Vec<String>, pattern: String) -> Option<Vec<String>> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(listing::micromatch(&list, &pattern));
    });
    rx.recv_timeout(std::time::Duration::from_secs(2)).ok()
}

#[test]
fn micromatch_stays_fast_on_pathological_patterns() {
    let stars = format!("{}b", "a*".repeat(14));
    let name = vec!["a".repeat(60)];
    assert_eq!(
        match_within_2s(name, stars),
        Some(vec![]),
        "star backtracking"
    );

    let globstars = format!("{}x", "**/".repeat(14));
    let deep = vec![vec!["d"; 60].join("/")];
    assert_eq!(
        match_within_2s(deep, globstars),
        Some(vec![]),
        "** backtracking"
    );

    let braces = "{a,b}".repeat(32);
    let one = vec!["a".repeat(32)];
    assert_eq!(match_within_2s(one, braces), Some(vec![]), "brace blow-up");

    // Still correct where it matters.
    let list = vec!["aXbXc".to_string(), "src/a/b/c.ts".to_string()];
    assert_eq!(
        match_within_2s(list.clone(), "a*b*c".into()).unwrap(),
        ["aXbXc"]
    );
    assert_eq!(
        match_within_2s(list, "**/**/c.ts".into()).unwrap(),
        ["src/a/b/c.ts"]
    );
}

/// The walk + match run off the runtime thread: on a current-thread runtime a 1 ms timer still
/// fires while a glob over a few thousand files is in flight.
#[tokio::test(flavor = "current_thread")]
async fn glob_does_not_block_the_runtime_thread() {
    let dir = tempfile::tempdir().unwrap();
    for c in 0..20 {
        for f in 0..100 {
            write(dir.path(), &format!("d{c}/f{f}.ts"), "");
        }
    }
    let g = Glob { home: None };
    let ctx = ctx(dir.path());
    let call = g.call(json!({"pattern": "**/*.ts"}), &ctx);
    tokio::select! {
        biased;
        _ = tokio::time::sleep(std::time::Duration::from_millis(1)) => {}
        _ = call => panic!("glob ran on the runtime thread and finished before a 1 ms timer"),
    }
}

// ---- glob (SDK level, no window) ----

fn search(root: &Path, pattern: &str, cwd: Option<&str>, max: Option<usize>) -> Value {
    serde_json::from_str(&listing::glob_files(root, None, pattern, cwd, max, false)).unwrap()
}

#[test]
fn glob_warns_when_the_scan_hits_the_file_cap() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for c in 0..105 {
        for f in 0..100 {
            write(root, &format!("app/build/chunk{c}/f{f}.txt"), "");
        }
    }
    write(root, "app/src/main/kotlin/a/b/c/Main.kt", "");
    let r = search(root, "**/*.kt", None, None);
    assert_eq!(r["count"], 0);
    let msg = r["message"].as_str().unwrap();
    assert!(msg.contains("10000-file limit"), "{msg}");
}

#[test]
fn glob_counts_and_messages() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(root, "app/src/main/Inventory.kt", "");
    write(root, "app/src/main/BackendCapabilities.kt", "");
    write(root, "app/src/main/AndroidManifest.xml", "");
    let r = search(root, "**/*.kt", None, None);
    assert_eq!(r["count"], 2);
    let msg = r["message"].as_str().unwrap();
    assert_eq!(msg, "Found 2 file(s) matching pattern \"**/*.kt\"");
    assert_eq!(
        search(root, "**/BackendCapabilities*", None, None)["count"],
        1
    );
    assert_eq!(search(root, "**/*.xml", None, None)["count"], 1);
}

#[test]
fn glob_max_results_caps_the_list_not_the_count() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for i in 0..150 {
        write(root, &format!("src/f{i}.ts"), "");
    }
    let all = search(root, "**/*.ts", None, None);
    assert_eq!(all["files"].as_array().unwrap().len(), 150);
    assert!(
        !all["message"]
            .as_str()
            .unwrap()
            .contains("Showing the first")
    );

    let capped = search(root, "**/*.ts", None, Some(100));
    assert_eq!(capped["count"], 150);
    assert_eq!(capped["files"].as_array().unwrap().len(), 100);
    assert_eq!(
        capped["message"],
        "Found 150 file(s) matching pattern \"**/*.ts\". Showing the first 100; narrow the pattern or set cwd to see the rest."
    );
}

// ---- glob tool ----

fn glob_fixture() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(root, "src/a.ts", "");
    write(root, "src/util/b.ts", "");
    write(root, "src/c.js", "");
    write(root, "test/a.test.ts", "");
    write(root, "README.md", "");
    dir
}

#[tokio::test]
async fn glob_tool_filters_by_cwd_against_full_paths() {
    let dir = glob_fixture();
    let g = Glob { home: None };
    let r = run_json(&g, dir.path(), json!({"pattern": "**/*.ts", "cwd": "src"})).await;
    assert_eq!(r["files"], json!(["src/a.ts", "src/util/b.ts"]));
    assert_eq!(
        r["message"],
        "Found 2 file(s) matching pattern \"**/*.ts\" in directory \"src\""
    );
    // micromatch sees project-relative paths, so a bare `*.ts` under cwd matches nothing.
    let bare = run_json(&g, dir.path(), json!({"pattern": "*.ts", "cwd": "src/"})).await;
    assert_eq!(bare["count"], 0);
    let nested = run_json(
        &g,
        dir.path(),
        json!({"pattern": "src/util/*.ts", "cwd": "src/util"}),
    )
    .await;
    assert_eq!(nested["files"], json!(["src/util/b.ts"]));
}

#[tokio::test]
async fn glob_tool_all_none_braces_and_key_order() {
    let dir = glob_fixture();
    let g = Glob { home: None };
    let all = run_json(&g, dir.path(), json!({"pattern": "**/*"})).await;
    assert_eq!(all["count"], 5);
    let none = run(&g, dir.path(), json!({"pattern": "**/*.rs"}))
        .await
        .unwrap();
    assert_eq!(
        none,
        r#"{"files":[],"count":0,"message":"Found 0 file(s) matching pattern \"**/*.rs\""}"#
    );
    let braces = run_json(&g, dir.path(), json!({"pattern": "src/*.{ts,js}"})).await;
    assert_eq!(braces["files"], json!(["src/a.ts", "src/c.js"]));
}

#[tokio::test]
async fn glob_tool_defaults_max_results_to_the_window() {
    let dir = tempfile::tempdir().unwrap();
    for i in 0..150 {
        write(dir.path(), &format!("f{i}.ts"), "");
    }
    let r = run_json(&Glob { home: None }, dir.path(), json!({"pattern": "*.ts"})).await;
    assert_eq!(r["count"], 150);
    assert_eq!(
        r["files"].as_array().unwrap().len(),
        listing::WINDOWED_GLOB_RESULTS
    );
}

#[tokio::test]
async fn glob_tool_validation_messages() {
    let dir = tempfile::tempdir().unwrap();
    let g = Glob { home: None };
    let err = |input: Value| {
        let g = &g;
        let root = dir.path().to_path_buf();
        async move {
            match run(g, &root, input).await {
                Err(ToolError::Invalid(m)) => m,
                other => panic!("{other:?}"),
            }
        }
    };
    assert_eq!(
        err(json!({})).await,
        "Invalid parameters for glob:\n- pattern: Invalid input: expected string, received undefined"
    );
    assert_eq!(
        err(json!({"pattern": "", "max_results": 0})).await,
        "Invalid parameters for glob:\n- pattern: Pattern cannot be empty\n- max_results: Too small: expected number to be >0"
    );
    assert_eq!(
        err(json!({"pattern": "*", "cwd": null, "max_results": 1.5})).await,
        "Invalid parameters for glob:\n- cwd: Invalid input: expected string, received null\n- max_results: Invalid input: expected int, received number"
    );
}

#[test]
fn defs_have_names_and_required_fields() {
    let g = Glob { home: None }.def();
    assert_eq!(g.name, "glob");
    assert_eq!(g.parameters["required"], json!(["pattern"]));
}

fn git_add_all(root: &Path) {
    for args in [["init", "-q"], ["add", "."]] {
        let ok = std::process::Command::new("git")
            .args(args)
            .current_dir(root)
            .status()
            .unwrap()
            .success();
        assert!(ok, "git {args:?}");
    }
}

#[tokio::test]
async fn code_search_invalid_cwd_suggests_tracked_matches() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "src/deep/rollover.rs", "x\n");
    git_add_all(dir.path());
    let out = harness::tools::search::CodeSearch
        .call(
            json!({"pattern": "x", "cwd": "src/rollover.rs"}),
            &ctx(dir.path()),
        )
        .await
        .unwrap();
    let msg = serde_json::from_str::<Value>(&out).unwrap()["errorMessage"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(msg.starts_with("Invalid cwd:"), "{msg}");
    assert!(msg.ends_with("Did you mean: src/deep/rollover.rs"), "{msg}");
}

#[tokio::test]
async fn code_search_invalid_cwd_in_non_git_dir_is_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "src/deep/rollover.rs", "x\n");
    let out = harness::tools::search::CodeSearch
        .call(
            json!({"pattern": "x", "cwd": "src/rollover.rs"}),
            &ctx(dir.path()),
        )
        .await
        .unwrap();
    assert!(!out.contains("Did you mean"), "{out}");
    assert!(out.contains("Invalid cwd:"), "{out}");
}
