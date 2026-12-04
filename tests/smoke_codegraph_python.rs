//! Live smoke: the Python half of the codegraph on a real temp repo walk (`codegraph/python.rs`).
//! A repo with a real `.git` dir and several `.py` files (nested classes and defs, decorators,
//! imports, a backslash/bracket continuation left of the block indent, an f-string with a format
//! spec, a Python 2 file CPython would reject) is indexed for real into the sqlite graph; the
//! symbols, callers and imports come back from the db and the rejected file is counted unparsable.
//! `py_param_defaults` is then read from the same on-disk source. No network, no Discord.
//! Run: `cargo test --test all smoke_codegraph_python:: -- --ignored --nocapture`.

use std::fs;
use std::path::Path;
use std::time::Instant;

use common::codegraph;

fn write(root: &Path, rel: &str, body: &str) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, body).unwrap();
}

#[test]
#[ignore = "live: indexes a real temp repo through sqlite; run with --ignored"]
fn python_files_are_indexed_into_the_graph() {
    let started = Instant::now();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    fs::create_dir_all(root.join(".git")).unwrap();
    write(
        &root,
        "pkg/core.py",
        "import os, json as j\nfrom .util import helper as h, other\nfrom . import sibling\n\n\nclass Engine:\n    @staticmethod\n    def run(a, b=1, *rest, key, **kw):\n        def inner():\n            return helper(a)\n        return inner()\n\n\nasync def serve(port: int = 80):\n    label = f'{port:=^10}'\n    return await handle(label)\n",
    );
    write(
        &root,
        "pkg/util.py",
        "def helper(x):\n    total = compute(1,\n2)\n    return total\n\n\ndef compute(n, m):\n    return n + m\n",
    );
    write(&root, "pkg/legacy.py", "print 'python two'\n");

    let res = codegraph::index_repo(&root, 60, 100);
    println!("index: {res:?}");
    assert!(res.complete, "{res:?}");
    assert_eq!(res.parsed, 2, "{res:?}");
    assert_eq!(res.unparsable, 1, "the Python 2 file is rejected: {res:?}");

    let quals = |names: &[&str]| -> Vec<(String, String, String)> {
        codegraph::symbols_for(&root, names)
            .into_iter()
            .map(|s| (s.path, s.qualname, s.signature))
            .collect()
    };
    assert_eq!(
        quals(&["run", "inner", "serve", "helper"]),
        [
            (
                "pkg/core.py".into(),
                "Engine.run".into(),
                "(a, b, *rest, key, **kw)".into()
            ),
            ("pkg/core.py".into(), "Engine.run.inner".into(), "()".into()),
            ("pkg/core.py".into(), "serve".into(), "(port)".into()),
            ("pkg/util.py".into(), "helper".into(), "(x)".into()),
        ]
    );
    assert_eq!(
        quals(&["Engine"]),
        [("pkg/core.py".into(), "Engine".into(), String::new())]
    );

    let callers = |name: &str| -> Vec<String> {
        codegraph::callers_of(&root, name)
            .into_iter()
            .map(|s| s.qualname)
            .collect()
    };
    assert_eq!(callers("helper"), ["Engine.run.inner"]);
    assert_eq!(callers("compute"), ["helper"]);
    assert_eq!(callers("handle"), ["serve"]);

    let src = fs::read_to_string(root.join("pkg/core.py")).unwrap();
    let defaults = codegraph::py_param_defaults(&src, "Engine.run").unwrap();
    assert_eq!(
        (defaults["a"], defaults["b"], defaults["key"]),
        (false, true, false)
    );
    assert!(!defaults.contains_key("rest") && !defaults.contains_key("kw"));

    println!(
        "ok: 2 files parsed, 1 py2 file unparsable, symbols/callers/param defaults read back ({:.1}s)",
        started.elapsed().as_secs_f64()
    );
}
