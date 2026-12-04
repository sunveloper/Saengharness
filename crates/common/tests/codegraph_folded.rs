//! Folded views of one file (outline, unfold, available symbols).
//! The model reads this output, so these tests pin the exact shape.

use common::codegraph::{self, AVAILABLE_MARKER};

const PY: &str = "import os\nfrom a.b import c as d\n\nclass Foo:\n    \"\"\"A docstring must not appear in the folded view.\"\"\"\n\n    def bar(self, y=1):\n        return y\n\ndef top(a, b):\n    return a\n";

fn outline(path: &str, source: &str) -> String {
    codegraph::render_outline(path, source, 4000).expect("outline")
}

fn unfold(path: &str, source: &str, name: &str) -> String {
    codegraph::render_unfold(path, source, name).expect("unfold")
}

fn lines(text: &str) -> Vec<&str> {
    text.lines().collect()
}

// ── outline ─────────────────────────────────────────────────────────

#[test]
fn outline_lists_definitions_without_bodies() {
    let out = outline("t.py", PY);
    assert_eq!(
        lines(&out)[..5],
        [
            "📁 t.py (python, 11 lines)",
            "",
            "  📦 Imports: 2 statements",
            "    import os",
            "    from a.b import c",
        ]
    );
    assert!(out.contains("  ◆ Foo (L4-8)"));
    assert!(out.contains("    ƒ bar (L7-8)"));
    assert!(out.contains("      (self, y)"));
    assert!(out.contains("  ƒ top (L10-11)"));
    assert!(!out.contains("return y"));
    assert!(!out.contains("docstring"));
}

#[test]
fn outline_collapses_a_one_line_range() {
    assert!(outline("t.py", "def one(x): return x\n").contains("  ƒ one (L1)"));
}

#[test]
fn outline_keeps_the_first_ten_imports_and_counts_the_rest() {
    let source: String = (0..13).map(|i| format!("import m{i}\n")).collect();
    let out = outline("t.py", &source);
    assert!(out.contains("  📦 Imports: 13 statements"));
    assert!(out.contains("    import m9"));
    assert!(!out.contains("import m10"));
    assert!(out.contains("    ... +3 more"));
}

#[test]
fn outline_truncates_at_a_symbol_boundary() {
    let source: String = (0..40)
        .map(|i| format!("def fn{i}(a):\n    pass\n\n"))
        .collect();
    let out = codegraph::render_outline("t.py", &source, 300).unwrap();
    assert!(out.chars().count() <= 400);
    assert!(out.contains("... +") && out.contains("more symbols"));
    for line in out.lines() {
        assert_eq!(
            line.matches('(').count(),
            line.matches(')').count(),
            "{line}"
        );
    }
}

#[test]
fn outline_is_none_when_the_file_cannot_be_parsed() {
    assert!(codegraph::render_outline("notes.md", "# hello", 4000).is_none());
    assert!(codegraph::render_outline("broken.py", "def (:\n", 4000).is_none());
}

#[test]
fn outline_puts_a_parent_above_its_own_children() {
    let out = outline("a.ts", "export class A {\n  m(x: number) {}\n}\n");
    let ls = lines(&out);
    let parent = ls.iter().position(|l| l.contains("◆ A")).unwrap();
    let child = ls.iter().position(|l| l.contains("ƒ m")).unwrap();
    assert!(parent < child);
    assert!(ls[child].starts_with("    "));
}

#[test]
fn outline_is_none_when_the_file_defines_nothing() {
    let body: String = (0..60).map(|i| format!("    \"k{i}\": {i},\n")).collect();
    let source = format!("CONFIG = {{\n{body}}}\n");
    assert!(codegraph::render_outline("cfg.py", &source, 4000).is_none());
}

// ── unfold ──────────────────────────────────────────────────────────

#[test]
fn unfold_by_qualified_name_returns_that_body() {
    assert_eq!(
        lines(&unfold("t.py", PY, "Foo.bar")),
        [
            "// 📍 t.py L7-8",
            "    def bar(self, y=1):",
            "        return y"
        ]
    );
}

#[test]
fn unfold_by_bare_leaf_finds_the_method() {
    assert_eq!(unfold("t.py", PY, "bar"), unfold("t.py", PY, "Foo.bar"));
}

#[test]
fn unfold_carries_the_comment_block_above_the_definition() {
    let source = "import os\n\n\n# why this exists\ndef helper(a):\n    return a\n";
    let out = unfold("t.py", source, "helper");
    assert_eq!(lines(&out)[0], "// 📍 t.py L4-6");
    assert!(out.contains("# why this exists"));
    assert!(!out.contains("import os"));
}

#[test]
fn unfold_miss_and_unparsable_file_are_none() {
    assert!(codegraph::render_unfold("t.py", PY, "nope").is_none());
    assert!(codegraph::render_unfold("notes.md", "# hi", "nope").is_none());
}

#[test]
fn unfold_works_for_a_typescript_file() {
    let out = unfold(
        "a.ts",
        "export function f(a: string) {\n  return a;\n}\n",
        "f",
    );
    assert_eq!(lines(&out)[0], "// 📍 a.ts L1-3");
    assert_eq!(lines(&out)[1], "export function f(a: string) {");
}

// ── available symbols ───────────────────────────────────────────────

#[test]
fn available_symbols_put_the_closest_name_first() {
    let out = codegraph::render_available_symbols("t.py", PY, "Foo.bra", 1024);
    assert_eq!(lines(&out)[0], "  - Foo.bar (method)");
    assert!(lines(&out).contains(&"  - top (function)"));
}

#[test]
fn available_symbols_are_capped_with_a_marker() {
    let source: String = (0..200)
        .map(|i| format!("def fn{i}(a):\n    pass\n\n"))
        .collect();
    let out = codegraph::render_available_symbols("t.py", &source, "nothing-like-it", 1024);
    assert!(out.len() <= 1024);
    assert_eq!(*lines(&out).last().unwrap(), AVAILABLE_MARKER);
}

#[test]
fn available_symbols_are_empty_when_nothing_parses() {
    assert_eq!(
        codegraph::render_available_symbols("notes.md", "# hi", "x", 1024),
        ""
    );
}

#[test]
fn sequence_matcher_ratio_matches_difflib() {
    // difflib.SequenceMatcher(None, a, b).ratio() values from CPython 3.12.
    assert_eq!(codegraph::sequence_ratio("foo.bra", "foo.bar"), 6.0 / 7.0);
    assert_eq!(codegraph::sequence_ratio("abcd", "bcde"), 0.75);
    assert_eq!(codegraph::sequence_ratio("", ""), 1.0);
    assert_eq!(codegraph::sequence_ratio("abc", ""), 0.0);
}

// ── the read-only grammars ──────────────────────────────────────────

const GO: &str = "package m\n\n// Add sums.\nfunc Add(a int, b int) int {\n\treturn a + b\n}\n";
const JAVA: &str = "package m;\n\n// Adds.\npublic class Main {\n  public int add(int a, int b) {\n    return a + b;\n  }\n}\n";
const C: &str = "#include <stdio.h>\n\n/* Adds. */\nint add(int a, int b) {\n  return a + b;\n}\n";
const CPP: &str = "namespace n {\n\n// Doubles.\nint twice(int x) {\n  return x * 2;\n}\n\n}\n";
const CSHARP: &str =
    "namespace N {\n\nclass Main {\n  int Add(int a) {\n    return a;\n  }\n}\n\n}\n";
const RUBY: &str = "# Adds.\ndef add(a, b)\n  a + b\nend\n";

#[test]
fn a_read_only_language_outlines_and_unfolds() {
    let cases = [
        (
            "a.go",
            GO,
            "  ƒ Add (L4-6)",
            "Add",
            "func Add(a int, b int) int {",
        ),
        (
            "a.java",
            JAVA,
            "    ƒ add (L5-7)",
            "Main.add",
            "public int add(int a, int b) {",
        ),
        ("a.c", C, "  ƒ add (L4-6)", "add", "int add(int a, int b) {"),
        (
            "a.cpp",
            CPP,
            "    ƒ twice (L4-6)",
            "n.twice",
            "int twice(int x) {",
        ),
        (
            "a.cs",
            CSHARP,
            "    ◆ Main (L3-7)",
            "Add",
            "int Add(int a) {",
        ),
        ("a.rb", RUBY, "  ƒ add (L2-4)", "add", "def add(a, b)"),
    ];
    for (path, source, line, name, body) in cases {
        let out = outline(path, source);
        assert!(lines(&out).contains(&line), "{path}:\n{out}");
        assert!(unfold(path, source, name).contains(body), "{path}");
    }
}

#[test]
fn a_namespace_is_both_a_symbol_and_a_scope() {
    assert!(lines(&outline("a.cpp", CPP)).contains(&"  ◈ n (L1-8)"));
    assert!(lines(&outline("a.cs", CSHARP)).contains(&"  ◈ N (L1-9)"));
}

#[test]
fn a_ruby_module_is_a_namespace_symbol() {
    let out = outline("u.rb", "module Util\n  def self.go\n    1\n  end\nend\n");
    assert!(lines(&out).contains(&"  ◈ Util (L1-5)"), "{out}");
}

#[test]
fn unfold_does_not_swallow_a_c_preprocessor_line() {
    let out = unfold("a.c", C, "add");
    assert_eq!(lines(&out)[0], "// 📍 a.c L3-6");
    assert!(!out.contains("#include"));
    assert!(out.contains("/* Adds. */"));
}

#[test]
fn unfold_keeps_a_hash_comment_where_hash_is_a_comment() {
    assert_eq!(lines(&unfold("a.rb", RUBY, "add"))[0], "// 📍 a.rb L1-4");
}
