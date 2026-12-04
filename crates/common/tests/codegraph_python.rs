//! Python parsing edges (`codegraph/python.rs`): the CPython 3.12 rejections tree-sitter lets
//! through, the continuation re-indent retry, parameter shapes, imports and callee reduction.

use std::collections::HashMap;

use common::codegraph::{self, Parsed};

type Flat = HashMap<String, (String, String, Vec<String>)>;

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

fn py(body: &str) -> Option<Parsed> {
    codegraph::parse_source("m.py", body)
}

/// Every source in `srcs` must be accepted (`Some`) or rejected (`None`) as CPython 3.12 would.
fn assert_all(srcs: &[&str], accepted: bool) {
    for src in srcs {
        assert_eq!(py(src).is_some(), accepted, "{src:?}");
    }
}

#[test]
fn py2_literals_and_keyword_names_are_rejected() {
    assert_all(
        &["x = 10L\n", "x = ur'a'\n", "nonlocal = 1\n", "await = 1\n"],
        false,
    );
}

#[test]
fn valid_literal_prefixes_and_numbers_are_accepted() {
    assert_all(
        &[
            "x = rb'a'\n",
            "x = Rb'a' + F'{1}' + U'a'\n",
            "x = 0j\ny = 00j\nz = 0_0\n",
        ],
        true,
    );
}

#[test]
fn call_argument_order_follows_cpython() {
    assert_all(&["f(**k, a)\n", "f(**k, *a)\n"], false);
    assert_all(&["f(*a, **k)\n", "f(a=1, *b)\n", "f(**k, a=1)\n"], true);
}

#[test]
fn parameter_lists_reject_what_cpython_rejects() {
    assert_all(
        &[
            "lambda (a, b): 1\n",
            "lambda a=1, b: 1\n",
            "def f(a, /, b, /):\n    pass\n",
            "def f(/, a):\n    pass\n",
            "def f(*, **k):\n    pass\n",
            "def f(*a, *b):\n    pass\n",
            "def f(*, *a):\n    pass\n",
            "def f(**k, a):\n    pass\n",
            "def f(*):\n    pass\n",
            "def f(a, *, ):\n    pass\n",
            "def f(*a, /):\n    pass\n",
            "def f(a, (b)):\n    pass\n",
        ],
        false,
    );
}

#[test]
fn parameter_lists_accept_what_cpython_accepts() {
    assert_all(
        &[
            "lambda *, b: 1\n",
            "def f(*, b=1):\n    pass\n",
            "def f(*a, b):\n    pass\n",
            "def f(a=1, *b, c):\n    pass\n",
            "def f(a, /, *, b):\n    pass\n",
        ],
        true,
    );
}

#[test]
fn signature_renders_every_parameter_shape() {
    let src = "def f(a: int = 1, *args: str, b: int, **kw: int):\n    pass\n\ndef g(a, /, b):\n    pass\n";
    let out = flat(&py(src).unwrap());
    assert_eq!(out["f"].1, "(a, *args, b, **kw)");
    assert_eq!(out["g"].1, "(a, /, b)");
}

#[test]
fn except_star_clause_needs_a_type() {
    assert_all(&["try:\n    pass\nexcept* A:\n    pass\n"], true);
    assert_all(&["try:\n    pass\nexcept*:\n    pass\n"], false);
}

#[test]
fn comprehension_and_raise_forms() {
    assert_all(&["[x for x in 1, 2]\n", "raise A, b\n"], false);
    assert_all(&["[x for x, y in z]\n", "raise A from b\n"], true);
}

#[test]
fn walrus_is_accepted_only_where_cpython_allows_it() {
    assert_all(
        &[
            "x = (y := 1)\n",
            "while (n := 1):\n    pass\n",
            "if x:\n    pass\nelif y := 1:\n    pass\n",
            "[y := 1, 2]\n",
            "f(y := 1)\n",
            "d[y := 1]\n",
            "{y := 1, 2}\n",
            "(y := 1, 2)\n",
            "@(y := 1)\ndef f():\n    pass\n",
            "@y := 1\ndef f():\n    pass\n",
            "match x:\n    case 1 if y := 2:\n        pass\n",
            "match y := 1:\n    case 1:\n        pass\n",
            "with (a := b, c):\n    pass\n",
            "with (a := b) as c:\n    pass\n",
            "[(y := 1) for a in b]\n",
            "x = [y := 1 for a in b]\n",
        ],
        true,
    );
    assert_all(
        &[
            "with a := b:\n    pass\n",
            "with (a as b, c := d):\n    pass\n",
            "[a for a in b if c := d]\n",
        ],
        false,
    );
}

#[test]
fn fstring_format_spec_newlines() {
    assert_all(&["f'{x:{y}\n}'\n", "f\"{x:\n}\"\n"], false);
    assert_all(&["f'''{x:\n}'''\n", "f'''{x:a}''' + f'{x:a}'\n"], true);
}

#[test]
fn augmented_assignment_targets() {
    assert_all(
        &["(a) += 1\n", "((a)) += 1\n", "a.b += 1\na[0] -= 1\n"],
        true,
    );
    assert_all(&["(a, b) += 1\n", "[a] += 1\n", "f() += 1\n"], false);
}

#[test]
fn delete_targets() {
    assert_all(
        &[
            "del a, b\n",
            "del (a, b)\n",
            "del [a, b]\n",
            "del a.b, c[0]\n",
            "del (a), [b, (c, d)]\n",
        ],
        true,
    );
    assert_all(&["del f()\n", "del (a, f())\n", "del a + b\n"], false);
}

#[test]
fn stray_characters_between_tokens_are_rejected() {
    assert_all(&["x = 'a' $ 1\n", "x = ?\n"], false);
}

#[test]
fn backslash_continuations_parse() {
    assert_all(
        &[
            "x = 1 + \\\n    2\n",
            "x = 1 + \\\n2\n",
            "x = 1 + \\\r\n2\n",
            "x = 1 \\\n+ 2\n",
            "x = \\\n1\n",
            "assert x, \\\n  'm'\n",
            "if a and \\\n   b:\n    pass\n",
            "x = 1 \\\n",
            "x = (1 + \\\n 2)\n",
            "def f():\n    x = 1 + \\\n        2\n",
            "def f():\n    x = 1 + \\\n2\n    return x\n",
            "def f():\n    x = \\\n1\n    y = (\n2)\n",
            "def f():\n    x = '\\\n    '\n",
        ],
        true,
    );
}

#[test]
fn continuation_padding_survives_strings_and_comments() {
    assert_all(
        &[
            "if x:\n    y = '''\nabc\n'''\n    z = (1,\n2)\n",
            "def f():\n    x = [1,\n# c\n\n2]\n",
            "if x:\n    y = f(1,\n\t2)\n",
            "if x:\n    a = f(\n1)\n    b = '\\\nq' # \n",
            "def f():\n    x = ('a\\'b',\n1, # (\n2)\n",
            "def f():\n    x = foo('''a\nb''', \"c\\\"d\",  # c(\n2, [\n1])\n    return x\n",
        ],
        true,
    );
}

#[test]
fn continuation_padding_keeps_the_calls() {
    let src = "class A:\n    def m(self):\n        x = foo('''a\nb''',  # c(\n1, bar(\n2))\n        return x\n";
    let out = flat(&py(src).expect("valid Python"));
    assert_eq!(out["A.m"].2, ["foo", "bar"]);
}

#[test]
fn bracket_depth_limit_is_200() {
    let nest = |n: usize| format!("x = {}{}\n", "[".repeat(n), "]".repeat(n));
    assert!(py(&nest(200)).is_some());
    assert!(py(&nest(201)).is_none());
}

#[test]
fn indentation_rules_follow_the_cpython_tokenizer() {
    assert_all(
        &[
            "if x:\n\tpass\n",
            "if x:\n    pass\n\x0cy = 1\n",
            "x = 1\n    \n",
            "x = 1  # c\n# d\ny = 2\n",
        ],
        true,
    );
    assert_all(
        &[
            "if x:\n    pass\n  y = 1\n",
            "if x:\n        a = 1\n    b = 2\n",
            "if x:\n\tif y:\n\t\tpass\n    z = 1\n",
            "if x:\n  pass\n\ty = 1\n",
        ],
        false,
    );
}

#[test]
fn block_nesting_is_capped_at_100_levels() {
    let nest = |n: usize| {
        let mut s: String = (0..n)
            .map(|i| format!("{}if x:\n", " ".repeat(i)))
            .collect();
        s.push_str(&" ".repeat(n));
        s.push_str("pass\n");
        s
    };
    assert!(py(&nest(50)).is_some());
    assert!(py(&nest(101)).is_none());
}

#[test]
fn print_forms_and_empty_sources() {
    assert_all(
        &["print >>f, 'x'\n", "print\n", "print(1)\n", "", "\n\n"],
        true,
    );
}

#[test]
fn decorated_class_and_async_defs() {
    let src = "@dec(1)\nclass C:\n    pass\n\nasync def f():\n    await g()\n    async with a as b:\n        pass\n";
    let out = flat(&py(src).unwrap()); // A decorator call outside any def/class has no enclosing symbol to belong to.
    assert_eq!(out["C"], ("class".into(), String::new(), vec![]));
    assert_eq!(out["f"], ("function".into(), "()".into(), vec!["g".into()]));
}

#[test]
fn relative_and_aliased_import_forms() {
    let imports = |src: &str| py(src).unwrap().imports;
    assert_eq!(
        imports("from .. import x\n"),
        [(String::new(), "x".into(), 1)]
    );
    assert_eq!(imports("from .a import x\n"), [("a".into(), "x".into(), 1)]);
    assert_eq!(
        imports("from . import (a as b, c)\n"),
        [
            (String::new(), "a".into(), 1),
            (String::new(), "c".into(), 1)
        ]
    );
    assert_eq!(
        imports("import a.b.c as d, e\n"),
        [
            (String::new(), "a.b.c".into(), 1),
            (String::new(), "e".into(), 1)
        ]
    );
}

#[test]
fn type_statement_and_type_subscript_calls() {
    let out = |src: &str| flat(&py(src).unwrap());
    assert!(
        py("type X = int\ntype Y[T] = list[T]\n")
            .unwrap()
            .symbols
            .is_empty()
    );
    assert!(out("def f():\n    type X = int\n")["f"].2.is_empty());
    assert!(out("def f():\n    type = 3\n")["f"].2.is_empty());
    assert_eq!(out("def f():\n    type[int] = 3\n")["f"].2, ["type"]);
    assert_eq!(out("def f():\n    type(x)\n")["f"].2, ["type"]);
    assert!(py("type[int] = 3\n").is_some());
}

#[test]
fn nested_call_chains_and_splat_callees() {
    let out = flat(&py("def f():\n    f()()\n    (*g)()\n    f(*a)\n").unwrap());
    assert_eq!(out["f"].2, ["f", "g", "f"]);
}

#[test]
fn class_end_line_skips_a_trailing_block_comment() {
    let parsed = py("class A:\n    def m(self):\n        pass\n    # c\n").unwrap();
    let ends: Vec<(&str, usize)> = parsed
        .symbols
        .iter()
        .map(|(s, _)| (s.qualname.as_str(), s.end_lineno))
        .collect();
    assert_eq!(ends, [("A.m", 3), ("A", 3)]);
}

#[test]
fn param_defaults_reads_typed_and_nested_functions() {
    let src = "class A:\n    def m(self, a: int, b: int = 2, *args, **kw):\n        def inner(x, y=1):\n            pass\n\nif True:\n    def late(z, w=0):\n        pass\n";
    let got = |q: &str| codegraph::py_param_defaults(src, q);
    let m = got("A.m").unwrap();
    assert_eq!(m.len(), 3);
    assert_eq!((m["self"], m["a"], m["b"]), (false, false, true));
    assert!(!m.contains_key("args") && !m.contains_key("kw"));
    let inner = got("A.m.inner").unwrap();
    assert_eq!((inner["x"], inner["y"]), (false, true));
    let late = got("late").unwrap();
    assert_eq!((late["z"], late["w"]), (false, true));
    assert!(got("A").is_none(), "a class is not a function");
    assert!(got("A.nope").is_none());
}

#[test]
fn param_defaults_ignores_separators_and_splats() {
    let got =
        codegraph::py_param_defaults("def f(a, /, b=1, *, c, **k):\n    pass\n", "f").unwrap();
    let mut keys: Vec<_> = got.iter().map(|(k, v)| (k.as_str(), *v)).collect();
    keys.sort();
    assert_eq!(keys, [("a", false), ("b", true), ("c", false)]);
}
