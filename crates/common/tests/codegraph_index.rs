//! Codegraph index, queries, repo map and caller findings (index, languages and the
//! `build_repo_map` cases).

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use common::codegraph::{self, IndexResult, Settings};

const N: usize = 3;

/// A throwaway repo with a real `.git` directory (the graph lives inside it).
fn repo() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    fs::create_dir_all(root.join(".git")).unwrap();
    (dir, root)
}

fn write(root: &Path, rel: &str, body: &str) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, body).unwrap();
}

fn index(root: &Path) -> IndexResult {
    codegraph::index_repo(root, 20, 3000)
}

fn names(root: &Path, wanted: &[&str]) -> Vec<String> {
    codegraph::symbols_for(root, wanted)
        .into_iter()
        .map(|s| s.name)
        .collect()
}

fn map_files(out: &str, suffix: &str) -> Vec<String> {
    out.lines()
        .filter(|l| l.ends_with(suffix))
        .map(String::from)
        .collect()
}

fn findings(root: &Path, path: &str, line: (usize, &str), before: Option<&str>) -> Vec<String> {
    let by_file = vec![(path.to_string(), vec![(line.0, line.1.to_string())])];
    let before: Option<HashMap<String, String>> =
        before.map(|b| HashMap::from([(path.to_string(), b.to_string())]));
    codegraph::changed_symbol_callers(root, &by_file, before.as_ref())
}

#[test]
fn index_collects_symbols_and_calls() {
    let (_d, root) = repo();
    write(
        &root,
        "a.py",
        "\ndef helper(x, y=1):\n    return x + y\n\nclass Thing:\n    def run(self, n):\n        return helper(n)\n",
    );
    write(
        &root,
        "b.py",
        "\nfrom a import helper\n\ndef main():\n    return helper(2)\n",
    );
    let res = index(&root);
    assert!(res.complete, "{}", res.reason);
    assert_eq!(res.parsed, 2);
    let syms = codegraph::symbols_for(&root, &["helper", "Thing", "run", "main"]);
    let by: HashMap<_, _> = syms.iter().map(|s| (s.qualname.as_str(), s)).collect();
    assert_eq!(by["helper"].kind, "function");
    assert_eq!(by["helper"].signature, "(x, y)");
    assert_eq!(by["Thing"].kind, "class");
    assert_eq!(by["Thing.run"].kind, "method");
    let callers: HashSet<String> = codegraph::callers_of(&root, "helper")
        .into_iter()
        .map(|s| s.qualname)
        .collect();
    assert_eq!(callers, HashSet::from(["Thing.run".into(), "main".into()]));
}

#[test]
fn signature_captures_arg_shapes() {
    let (_d, root) = repo();
    write(&root, "s.py", "def f(a, /, b, *args, c, **kw):\n    pass\n");
    index(&root);
    let sym = &codegraph::symbols_for(&root, &["f"])[0];
    assert_eq!(sym.signature, "(a, /, b, *args, c, **kw)");
}

#[test]
fn syntax_error_is_skipped_not_raised() {
    let (_d, root) = repo();
    write(&root, "ok.py", "def good():\n    pass\n");
    write(&root, "bad.py", "def broken(:\n");
    let res = index(&root);
    assert!(res.complete);
    assert_eq!((res.parsed, res.unparsable), (1, 1));
    assert_eq!(names(&root, &["good"]), ["good"]);
}

#[test]
fn reindex_only_reparses_touched_files() {
    let (_d, root) = repo();
    write(&root, "a.py", "def a():\n    pass\n");
    write(&root, "b.py", "def b():\n    pass\n");
    assert_eq!(index(&root).parsed, 2);
    assert_eq!(index(&root).parsed, 0);
    write(&root, "a.py", "def a():\n    pass\n\ndef a2():\n    pass\n");
    assert_eq!(index(&root).parsed, 1);
    let got: HashSet<String> = names(&root, &["a", "a2", "b"]).into_iter().collect();
    assert_eq!(got, HashSet::from(["a".into(), "a2".into(), "b".into()]));
}

#[test]
fn deleted_file_rows_are_removed() {
    let (_d, root) = repo();
    write(&root, "a.py", "def gone():\n    pass\n");
    write(&root, "b.py", "def stays():\n    pass\n");
    index(&root);
    fs::remove_file(root.join("a.py")).unwrap();
    assert_eq!(index(&root).removed, 1);
    assert!(names(&root, &["gone"]).is_empty());
    assert_eq!(names(&root, &["stays"]).len(), 1);
}

#[test]
fn ignored_paths_are_not_indexed() {
    let (_d, root) = repo();
    write(&root, "real.py", "def real():\n    pass\n");
    write(
        &root,
        "node_modules/pkg/mod.py",
        "def vendored():\n    pass\n",
    );
    write(&root, "dist/out.py", "def built():\n    pass\n");
    index(&root);
    assert!(names(&root, &["vendored", "built"]).is_empty());
    assert_eq!(names(&root, &["real"]).len(), 1);
}

#[test]
fn no_graph_without_a_git_dir() {
    let dir = tempfile::tempdir().unwrap();
    let plain = dir.path().join("plain");
    write(&plain, "x.py", "def x():\n    pass\n");
    assert_eq!(codegraph::db_path_for(&plain), None);
    assert!(!index(&plain).complete);
    assert_eq!(codegraph::repo_map(&plain, "", 2000, N), "");
    // A `.git` file (worktree/submodule) gets no graph either.
    write(&plain, ".git", "gitdir: elsewhere");
    assert_eq!(codegraph::db_path_for(&plain), None);
}

#[test]
fn db_lives_in_the_git_dir() {
    let (_d, root) = repo();
    assert_eq!(
        codegraph::db_path_for(&root),
        Some(root.join(".git").join("saengharness-codegraph.db"))
    );
}

#[test]
fn index_budget_reports_incomplete() {
    let (_d, root) = repo();
    for i in 0..30 {
        write(
            &root,
            &format!("m{i}.py"),
            &format!("def f{i}():\n    pass\n"),
        );
    }
    let res = codegraph::index_repo(&root, 0, 3000);
    assert!(!res.complete);
    assert!(res.reason.contains("budget"), "{}", res.reason);
}

#[test]
fn incomplete_index_does_not_prune() {
    let (_d, root) = repo();
    write(&root, "a.py", "def a():\n    pass\n");
    write(&root, "b.py", "def b():\n    pass\n");
    index(&root);
    fs::remove_file(root.join("a.py")).unwrap();
    let res = codegraph::index_repo(&root, 0, 3000);
    assert!(!res.complete);
    assert_eq!(res.removed, 0);
    assert_eq!(names(&root, &["a"]).len(), 1);
}

#[test]
fn file_cap_marks_incomplete_and_does_not_prune() {
    let (_d, root) = repo();
    for i in 0..5 {
        write(
            &root,
            &format!("m{i}.py"),
            &format!("def f{i}():\n    pass\n"),
        );
    }
    assert!(index(&root).complete);
    fs::remove_file(root.join("m0.py")).unwrap();
    let res = codegraph::index_repo(&root, 20, 2);
    assert!(!res.complete);
    assert!(res.reason.contains("cap"), "{}", res.reason);
    assert_eq!(res.removed, 0);
    assert_eq!(names(&root, &["f0"]).len(), 1);
    // Exactly at the cap is complete.
    assert!(codegraph::index_repo(&root, 20, 4).complete);
}

#[test]
fn repo_map_respects_char_cap() {
    let (_d, root) = repo();
    for i in 0..20 {
        let body: Vec<String> = (0..10)
            .map(|j| format!("def fn_{i}_{j}(a, b):\n    pass\n"))
            .collect();
        write(&root, &format!("m{i}.py"), &body.join("\n"));
    }
    index(&root);
    let out = codegraph::repo_map(&root, "", 400, N);
    assert!(!out.is_empty() && out.chars().count() <= 400);
    assert!(out.lines().next().unwrap().starts_with("[Repo map"));
}

#[test]
fn repo_map_ranks_by_prompt_relevance() {
    let (_d, root) = repo();
    write(&root, "irrelevant.py", "def totally_other():\n    pass\n");
    write(&root, "parser.py", "def parse_tokens():\n    pass\n");
    index(&root);
    let out = codegraph::repo_map(&root, "fix parse_tokens in the parser", 4000, N);
    assert_eq!(map_files(&out, ".py")[0], "parser.py");
}

#[test]
fn repo_map_entry_shape_and_methods_left_out() {
    let (_d, root) = repo();
    write(
        &root,
        "m.py",
        "class K:\n    def meth(self):\n        pass\n\ndef top(a, b):\n    pass\n",
    );
    index(&root);
    let out = codegraph::repo_map(&root, "", 2000, N);
    assert_eq!(
        out,
        "[Repo map — auto-generated, deterministic, may be incomplete]\nm.py\n  K L1  top(a, b) L5"
    );
}

#[test]
fn repo_map_empty_when_nothing_indexed() {
    let (_d, root) = repo();
    index(&root);
    assert_eq!(codegraph::repo_map(&root, "anything", 2000, N), "");
}

#[test]
fn signature_change_reports_outside_callers() {
    let (_d, root) = repo();
    let before = "def target(a):\n    pass\n";
    write(&root, "lib.py", before);
    write(
        &root,
        "user.py",
        "from lib import target\n\ndef call_it():\n    return target(1)\n",
    );
    index(&root);
    write(&root, "lib.py", "def target(a, b):\n    pass\n");
    index(&root);
    let out = findings(&root, "lib.py", (1, "def target(a, b):"), Some(before));
    assert_eq!(out.len(), 1);
    assert!(out[0].contains("user.py:3"), "{}", out[0]);
    assert!(out[0].contains("(a) -> (a, b)"), "{}", out[0]);
    assert_eq!(
        out[0],
        "lib.py:1 signature of `target` changed (a) -> (a, b); callers not updated: user.py:3"
    );
}

#[test]
fn body_only_edit_is_not_reported() {
    let (_d, root) = repo();
    let before = "def target(a):\n    return 1\n";
    write(&root, "lib.py", before);
    write(
        &root,
        "user.py",
        "from lib import target\n\ndef call_it():\n    return target(1)\n",
    );
    index(&root);
    write(&root, "lib.py", "def target(a):\n    return 2\n");
    index(&root);
    assert!(findings(&root, "lib.py", (2, "    return 2"), Some(before)).is_empty());
}

#[test]
fn caller_inside_the_changed_file_is_not_reported() {
    let (_d, root) = repo();
    let before = "def target(a):\n    pass\n\ndef local():\n    return target(1)\n";
    write(&root, "lib.py", before);
    index(&root);
    write(
        &root,
        "lib.py",
        "def target(a, b):\n    pass\n\ndef local():\n    return target(1)\n",
    );
    index(&root);
    assert!(findings(&root, "lib.py", (1, "def target(a, b):"), Some(before)).is_empty());
}

#[test]
fn ambiguous_name_is_flagged_not_dropped() {
    let (_d, root) = repo();
    let before = "def target(a):\n    pass\n";
    write(&root, "lib.py", before);
    write(&root, "other.py", "def target(z):\n    pass\n");
    write(&root, "user.py", "def call_it():\n    return target(1)\n");
    index(&root);
    write(&root, "lib.py", "def target(a, b):\n    pass\n");
    index(&root);
    let out = findings(&root, "lib.py", (1, "def target(a, b):"), Some(before));
    assert_eq!(out.len(), 1);
    assert!(out[0].contains("defined more than once"), "{}", out[0]);
}

#[test]
fn appended_parameter_with_default_is_not_reported() {
    let (_d, root) = repo();
    let before = "def target(a):\n    pass\n";
    write(&root, "lib.py", before);
    write(
        &root,
        "user.py",
        "from lib import target\n\ndef call_it():\n    return target(1)\n",
    );
    index(&root);
    write(&root, "lib.py", "def target(a, b=2):\n    pass\n");
    index(&root);
    assert!(findings(&root, "lib.py", (1, "def target(a, b=2):"), Some(before)).is_empty());
}

#[test]
fn method_change_matches_class_callers_not_every_same_named_method() {
    let (_d, root) = repo();
    let before = "class Alpha:\n    def __init__(self, a):\n        self.a = a\n";
    write(&root, "lib.py", before);
    write(
        &root,
        "other.py",
        "class Beta:\n    def __init__(self, a):\n        self.a = a\n",
    );
    write(
        &root,
        "user.py",
        "from lib import Alpha\n\ndef make():\n    return Alpha(1)\n",
    );
    index(&root);
    write(
        &root,
        "lib.py",
        "class Alpha:\n    def __init__(self, a, b):\n        self.a = a\n",
    );
    index(&root);
    let out = findings(
        &root,
        "lib.py",
        (2, "    def __init__(self, a, b):"),
        Some(before),
    );
    assert_eq!(out.len(), 1);
    assert!(out[0].contains("user.py") && !out[0].contains("other.py"));
}

#[test]
fn method_appended_default_parameter_is_not_reported() {
    let (_d, root) = repo();
    let before = "class Alpha:\n    def __init__(self, a):\n        self.a = a\n";
    write(&root, "lib.py", before);
    write(
        &root,
        "other.py",
        "class Beta:\n    def __init__(self, a):\n        self.a = a\n",
    );
    write(
        &root,
        "user.py",
        "from lib import Alpha\n\ndef make():\n    return Alpha(1)\n",
    );
    index(&root);
    write(
        &root,
        "lib.py",
        "class Alpha:\n    def __init__(self, a, b=2):\n        self.a = a\n",
    );
    index(&root);
    let out = findings(
        &root,
        "lib.py",
        (2, "    def __init__(self, a, b=2):"),
        Some(before),
    );
    assert!(out.is_empty(), "{out:?}");
}

#[test]
fn no_before_source_means_no_finding() {
    let (_d, root) = repo();
    write(&root, "lib.py", "def target(a, b):\n    pass\n");
    index(&root);
    assert!(findings(&root, "lib.py", (1, "x"), None).is_empty());
}

#[test]
fn more_than_five_callers_are_counted() {
    let (_d, root) = repo();
    let before = "def target(a):\n    pass\n";
    write(&root, "lib.py", before);
    for i in 0..7 {
        write(
            &root,
            &format!("u{i}.py"),
            "def call_it():\n    return target(1)\n",
        );
    }
    index(&root);
    write(&root, "lib.py", "def target(a, b):\n    pass\n");
    index(&root);
    let out = findings(&root, "lib.py", (1, "def target(a, b):"), Some(before));
    assert!(
        out[0].ends_with("u0.py:1, u1.py:1, u2.py:1, u3.py:1, u4.py:1 (+2 more)"),
        "{}",
        out[0]
    );
}

// ── repos in other languages ──────────────────────

#[test]
fn index_a_typescript_only_repo() {
    let (_d, root) = repo();
    write(
        &root,
        "src/service.ts",
        "export function computeCost(units, rate) { return units * rate; }\n",
    );
    write(
        &root,
        "src/page.tsx",
        "import { computeCost } from './service';\nexport function Page(props) { return computeCost(props.u, props.r); }\n",
    );
    let res = index(&root);
    assert!(res.complete && res.parsed == 2, "{res:?}");
    let got: HashSet<String> = names(&root, &["computeCost", "Page"]).into_iter().collect();
    assert_eq!(got, HashSet::from(["computeCost".into(), "Page".into()]));
    let callers: Vec<String> = codegraph::callers_of(&root, "computeCost")
        .into_iter()
        .map(|s| s.qualname)
        .collect();
    assert_eq!(callers, ["Page"]);
    let out = codegraph::repo_map(&root, "computeCost", 2000, N);
    assert!(out.contains("computeCost(units, rate)"), "{out}");
}

#[test]
fn node_modules_is_never_walked() {
    let (_d, root) = repo();
    write(&root, "src/a.ts", "export function real() {}");
    write(
        &root,
        "node_modules/pkg/index.ts",
        "export function vendored() {}",
    );
    index(&root);
    assert!(names(&root, &["vendored"]).is_empty());
    assert_eq!(names(&root, &["real"]).len(), 1);
}

#[test]
fn files_table_records_the_language() {
    let (_d, root) = repo();
    write(&root, "a.ts", "export function f() {}");
    write(&root, "b.py", "def g():\n    pass\n");
    write(&root, "c.go", "package m\nfunc G() {}\n");
    index(&root);
    let conn = rusqlite::Connection::open(codegraph::db_path_for(&root).unwrap()).unwrap();
    let mut stmt = conn.prepare("SELECT path, lang FROM files").unwrap();
    let langs: HashMap<String, String> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    // Outline-only languages (go) never reach the index.
    assert_eq!(
        langs,
        HashMap::from([
            ("a.ts".into(), "typescript".into()),
            ("b.py".into(), "python".into())
        ])
    );
}

#[test]
fn typescript_signature_change_reports_callers() {
    let (_d, root) = repo();
    let before = "export function target(a) { return 1; }\n";
    write(&root, "lib.ts", before);
    write(
        &root,
        "user.ts",
        "import { target } from './lib';\nexport function callIt() { return target(1); }\n",
    );
    index(&root);
    write(
        &root,
        "lib.ts",
        "export function target(a, b) { return 1; }\n",
    );
    index(&root);
    let out = findings(
        &root,
        "lib.ts",
        (1, "export function target(a, b) {"),
        Some(before),
    );
    assert_eq!(out.len(), 1);
    assert!(out[0].contains("user.ts") && out[0].contains("(a) -> (a, b)"));
}

#[test]
fn repo_with_only_unsupported_files_yields_no_map() {
    let (_d, root) = repo();
    write(&root, "notes.md", "# hello");
    write(&root, "style.css", "body { color: red }");
    let res = index(&root);
    assert!(res.complete && res.parsed == 0);
    assert_eq!(codegraph::repo_map(&root, "anything", 2000, N), "");
}

#[test]
fn test_files_rank_below_the_code_they_test() {
    let (_d, root) = repo();
    write(
        &root,
        "cost_compare.py",
        "def compare_cost(a, b):\n    pass\n",
    );
    write(
        &root,
        "tests/test_cost_compare.py",
        "def test_compare_cost():\n    pass\n",
    );
    index(&root);
    let out = codegraph::repo_map(&root, "fix compare_cost", 4000, N);
    assert_eq!(map_files(&out, ".py")[0], "cost_compare.py");
}

#[test]
fn a_prompt_about_tests_still_surfaces_the_test_file() {
    let (_d, root) = repo();
    write(
        &root,
        "cost_compare.py",
        "def compare_cost(a, b):\n    pass\n",
    );
    write(
        &root,
        "tests/test_cost_compare.py",
        "def test_compare_cost():\n    pass\n",
    );
    index(&root);
    let out = codegraph::repo_map(&root, "the compare_cost test is failing", 4000, N);
    assert_eq!(map_files(&out, ".py")[0], "tests/test_cost_compare.py");
}

// ── build_repo_map (gate cases) ───────────

fn small_repo() -> (tempfile::TempDir, PathBuf) {
    let (d, root) = repo();
    write(&root, "mod.py", "def only_symbol(a, b):\n    pass\n");
    (d, root)
}

#[test]
fn build_repo_map_returns_text_for_a_real_repo() {
    let (_d, root) = small_repo();
    let out = codegraph::build_repo_map(&root, "only_symbol", &Settings::default());
    assert!(
        out.contains("only_symbol") && out.contains("mod.py"),
        "{out}"
    );
}

#[test]
fn build_repo_map_empty_for_non_repo_or_missing_path() {
    let dir = tempfile::tempdir().unwrap();
    let plain = dir.path().join("plain");
    write(&plain, "x.py", "def x():\n    pass\n");
    assert_eq!(
        codegraph::build_repo_map(&plain, "x", &Settings::default()),
        ""
    );
    assert_eq!(
        codegraph::build_repo_map(&dir.path().join("nope"), "x", &Settings::default()),
        ""
    );
}

#[test]
fn build_repo_map_empty_when_index_incomplete() {
    let (_d, root) = small_repo();
    let settings = Settings {
        timeout_s: 0,
        ..Settings::default()
    };
    assert_eq!(
        codegraph::build_repo_map(&root, "only_symbol", &settings),
        ""
    );
}

#[test]
fn build_repo_map_honors_char_cap() {
    let (_d, root) = small_repo();
    for i in 0..50 {
        let body: Vec<String> = (0..10)
            .map(|j| format!("def fn_{i}_{j}(a):\n    pass\n"))
            .collect();
        write(&root, &format!("f{i}.py"), &body.join("\n"));
    }
    let settings = Settings {
        max_chars: 300,
        ..Settings::default()
    };
    let out = codegraph::build_repo_map(&root, "", &settings);
    assert!(!out.is_empty() && out.chars().count() <= 300);
}

#[test]
fn settings_defaults_and_clamps() {
    let s = Settings::default();
    assert_eq!(
        (s.enabled, s.timeout_s, s.max_files, s.max_chars, s.ngram_n),
        (true, 20, 3000, 2000, 3)
    );
}
