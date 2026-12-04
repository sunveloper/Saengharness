//! Per-file parsing (the parse half of the language tests, plus
//! the tree-sitter-python acceptance rules recorded in `docs/spikes.md` S6).

use std::collections::HashMap;

use common::codegraph::{self, Parsed};

type Flat = HashMap<String, (String, String, Vec<String>)>;

/// `{qualname: (kind, signature, [callee, ...])}`.
fn flat(parsed: &Parsed) -> Flat {
    parsed
        .symbols
        .iter()
        .map(|(s, calls)| {
            (
                s.qualname.clone(),
                (
                    s.kind.clone(),
                    s.signature.clone(),
                    calls.iter().map(|c| c.0.clone()).collect(),
                ),
            )
        })
        .collect()
}

fn parse(path: &str, body: &str) -> Flat {
    flat(&codegraph::parse_source(path, body).expect("parses"))
}

fn entry(kind: &str, sig: &str, calls: &[&str]) -> (String, String, Vec<String>) {
    (
        kind.into(),
        sig.into(),
        calls.iter().map(|c| c.to_string()).collect(),
    )
}

// ── registry ────────────────────────────────────────────────────────

#[test]
fn python_is_always_indexable() {
    assert!(codegraph::indexable_suffixes().contains(&".py"));
    assert_eq!(codegraph::language_for(".py"), "python");
    assert_eq!(codegraph::language_for(".TSX"), "tsx");
    assert_eq!(codegraph::language_for(".cs"), "c_sharp");
}

#[test]
fn outline_only_languages_never_reach_the_index() {
    let index = codegraph::indexable_suffixes();
    let read = codegraph::read_suffixes();
    for s in [".go", ".java", ".c", ".cpp", ".cs", ".rb"] {
        assert!(!index.contains(&s) && read.contains(&s), "{s}");
    }
    for s in &index {
        assert!(read.contains(s), "{s}");
    }
    assert!(codegraph::parse_source("a.go", "package m\nfunc F() {}\n").is_none());
    assert!(codegraph::parse_for_outline("a.go", "package m\nfunc F() {}\n").is_some());
}

#[test]
fn unknown_suffix_is_not_parsed() {
    assert!(codegraph::parse_source("notes.md", "# hello").is_none());
    assert_eq!(codegraph::language_for(".md"), "");
}

// ── TypeScript / TSX / JS ───────────────────────────────────────────

#[test]
fn typescript_functions_classes_and_calls() {
    let out = parse(
        "a.ts",
        "\nimport { helper } from './lib';\n\nexport function topLevel(a: number, b: string = \"x\"): void {\n  helper(a);\n}\n\nexport class Widget {\n  render(props, ...rest) { return topLevel(props); }\n}\n",
    );
    assert_eq!(out["topLevel"], entry("function", "(a, b)", &["helper"]));
    assert_eq!(out["Widget"].0, "class");
    assert_eq!(
        out["Widget.render"],
        entry("method", "(props, ...rest)", &["topLevel"])
    );
}

#[test]
fn typescript_imports_strip_quotes() {
    let parsed = codegraph::parse_source("a.ts", "import { helper } from './lib';\n").unwrap();
    assert_eq!(parsed.imports, vec![(String::new(), "./lib".into(), 1)]);
}

#[test]
fn arrow_function_assigned_to_a_const_is_a_definition() {
    let out = parse(
        "a.ts",
        "export const doWork = async (x, {y, z}) => { return other(x); };\n",
    );
    assert_eq!(out["doWork"], entry("function", "(x, {...})", &["other"]));
}

#[test]
fn type_annotations_do_not_appear_in_the_signature() {
    let a = parse("a.ts", "export function f(x: number, y: Foo): void {}");
    let b = parse("a.ts", "export function f(x: string, y: Bar): number {}");
    assert_eq!(a["f"].1, "(x, y)");
    assert_eq!(b["f"].1, "(x, y)");
}

#[test]
fn interfaces_types_and_enums_have_no_invented_signature() {
    let out = parse(
        "a.ts",
        "interface Shape { area(): number }\ntype Alias = string;\nenum Color { Red }\n",
    );
    assert_eq!(out["Shape"], entry("interface", "", &[]));
    assert_eq!(out["Alias"], entry("type", "", &[]));
    assert_eq!(out["Color"], entry("enum", "", &[]));
}

#[test]
fn tsx_component_usage_counts_as_a_call() {
    let out = parse(
        "a.tsx",
        "export const Button = ({label}) => <button>{label}</button>;\nexport function Panel(p) { return <Button label={p.t} />; }\n",
    );
    assert_eq!(out["Panel"].2, ["Button"]);
}

#[test]
fn lowercase_jsx_tags_are_not_calls() {
    let out = parse(
        "a.tsx",
        "export function P() { return <div><span/></div>; }",
    );
    assert!(out["P"].2.is_empty());
}

#[test]
fn javascript_class_and_arrow() {
    let out = parse(
        "b.js",
        "class Store { add(item) { return save(item); } }\nconst save = (x) => persist(x);\nfunction persist(y) {}\n",
    );
    assert_eq!(out["Store.add"], entry("method", "(item)", &["save"]));
    assert_eq!(out["save"], entry("function", "(x)", &["persist"]));
}

#[test]
fn unparsable_typescript_is_skipped() {
    assert!(codegraph::parse_source("broken.ts", "export function oops( { { {").is_none());
}

// ── Rust ────────────────────────────────────────────────────────────

#[test]
fn rust_impl_methods_are_scoped_and_named_methods() {
    let out = parse(
        "c.rs",
        "pub struct Point { x: i32 }\n\nimpl Point {\n    pub fn new(x: i32) -> Self { helper(x) }\n}\n\ntrait Draw { fn draw(&self); }\n\nfn helper(v: i32) -> i32 { v }\n",
    );
    assert_eq!(out["Point"].0, "class");
    assert_eq!(out["Point.new"], entry("method", "(x)", &["helper"]));
    assert_eq!(out["Draw"].0, "interface");
    assert_eq!(out["Draw.draw"].0, "method");
    assert_eq!(out["helper"].0, "function");
}

#[test]
fn rust_macro_invocation_is_a_call() {
    let out = parse("c.rs", "fn f() { println!(\"hi\"); }");
    assert_eq!(out["f"].2, ["println!"]);
}

// ── Python (S6 acceptance rules) ────────────────────────────────────────

fn py(body: &str) -> Option<Parsed> {
    codegraph::parse_source("m.py", body)
}

#[test]
fn python_symbols_are_post_order_with_kinds_and_lines() {
    let parsed = py("class A:\n    def m(self):\n        def inner():\n            pass\n        return inner()\n\nasync def top(a, *, b, **kw):\n    pass\n").unwrap();
    let got: Vec<(&str, &str, usize, usize, &str)> = parsed
        .symbols
        .iter()
        .map(|(s, _)| {
            (
                s.qualname.as_str(),
                s.kind.as_str(),
                s.lineno,
                s.end_lineno,
                s.signature.as_str(),
            )
        })
        .collect();
    assert_eq!(
        got,
        [
            ("A.m.inner", "method", 3, 4, "()"),
            ("A.m", "method", 2, 5, "(self)"),
            ("A", "class", 1, 5, ""),
            ("top", "function", 7, 8, "(a, *, b, **kw)"),
        ]
    );
}

#[test]
fn python_imports_follow_ast() {
    let parsed = py("import os, a.b as c\nfrom ..pkg.mod import x as y, z\nfrom . import w\nfrom m import *\nfrom __future__ import annotations\ndef f():\n    import inner\n").unwrap();
    let want: Vec<(String, String, usize)> = [
        ("", "os", 1),
        ("", "a.b", 1),
        ("pkg.mod", "x", 2),
        ("pkg.mod", "z", 2),
        ("", "w", 3),
        ("m", "*", 4),
        ("__future__", "annotations", 5),
        ("", "inner", 7),
    ]
    .iter()
    .map(|(m, n, l)| (m.to_string(), n.to_string(), *l))
    .collect();
    assert_eq!(parsed.imports, want);
}

#[test]
fn python_decorator_calls_go_to_the_enclosing_symbol() {
    let out = flat(&py("class K:\n    @wrap(1)\n    def m(self):\n        return go()\n").unwrap());
    assert_eq!(out["K.m"].2, ["go"]);
    assert_eq!(out["K"].2, ["wrap"]);
}

#[test]
fn python_callee_reduction() {
    let out =
        flat(&py("def f():\n    a.b.c()\n    (g)()\n    x[0]()\n    print(f'{h()}')\n").unwrap());
    assert_eq!(out["f"].2, ["c", "g", "print", "h"]);
}

#[test]
fn python_fstring_format_spec_is_not_a_walrus() {
    let out = flat(
        &py("def f(t, x):\n    a = f'{t:=^40}'\n    b = f'{x:=g()}'\n    return f'{(j := k())}'\n")
            .unwrap(),
    );
    assert_eq!(out["f"].2, ["k"]);
}

#[test]
fn python_end_line_skips_a_trailing_comment() {
    let parsed = py("def f():\n    return 1\n    # trailing\n\nx = 1\n").unwrap();
    assert_eq!(parsed.symbols[0].0.end_lineno, 2);
}

#[test]
fn python_continuation_left_of_the_block_indent_parses() {
    let src = "def f():\n    x = foo(1,\n2)\n    return x\n";
    let out = flat(&py(src).expect("valid Python"));
    assert_eq!(out["f"].2, ["foo"]);
}

#[test]
fn python_non_ascii_names_are_nfkc() {
    let out = flat(&py("def \u{FB01}x():\n    pass\n").unwrap());
    assert!(out.contains_key("fix"), "{out:?}");
}

#[test]
fn python2_and_cpython_rejected_code_is_unparsable() {
    for src in [
        "print 'x'\n",
        "exec 'x'\n",
        "x = 0777\n",
        "x = `y`\n",
        "def f((a, b)):\n    pass\n",
        "def f(a=1, b):\n    pass\n",
        "f(**k, *a)\n",
        "f(a=1, b)\n",
        "x := 1\n",
        "try:\n    pass\nexcept A, e:\n    pass\n",
        "if x:\n\tif y:\n        pass\n",
        "def f():\n  x = 1\n    y = 2\n",
        "async = 1\n",
        "a + b += 1\n",
        "\u{FEFF}x = 1\n",
        "x = 1\0\n",
        "def broken(:\n",
    ] {
        assert!(py(src).is_none(), "accepted: {src:?}");
    }
}

#[test]
fn python_accepted_edge_cases_parse() {
    for src in [
        "if (n := 10) > 5:\n    pass\n",
        "with (a := b):\n    pass\n",
        "f(**k, a=1)\n",
        "def f(a, /, b=1, *, c):\n    pass\n",
        "x = 1 if y else 2\r\n",
        "x = 1\rdef g():\r    pass\r",
        "x = 0\ny = 00\nz = 1_000\n",
    ] {
        assert!(py(src).is_some(), "rejected: {src:?}");
    }
}

#[test]
fn python_deep_nesting_does_not_crash() {
    let deep = format!("def f():\n    return {}1\n", "-".repeat(7000));
    // Either indexed or unparsable; never a stack overflow.
    let _ = py(&deep);
    let binop = format!("def f():\n    return {}\n", vec!["1"; 600].join(" + "));
    assert!(py(&binop).is_some());
}

#[test]
fn py_param_defaults_first_match_wins() {
    let src = "class A:\n    def m(self, a, b=1, *c, d, e=2, **f):\n        pass\n";
    let got = codegraph::py_param_defaults(src, "A.m").unwrap();
    let want: HashMap<String, bool> = [
        ("self", false),
        ("a", false),
        ("b", true),
        ("d", false),
        ("e", true),
    ]
    .iter()
    .map(|(k, v)| (k.to_string(), *v))
    .collect();
    assert_eq!(got, want);
    assert!(codegraph::py_param_defaults(src, "m").is_none());
    assert!(codegraph::py_param_defaults("def (:", "f").is_none());
}
