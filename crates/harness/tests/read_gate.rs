// From Codebuff (Apache-2.0), translated to Rust and modified; see docs/third-party-notices.md.
//! In-process read gate (docs/harness.md#read-gate): one gate call per read_files call with every whole-file read's absolute
//! path; a returned note replaces that file's text; windowed reads and edit callers are never
//! gated. The gate is process-global, so the tests share one closure and run serially.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Mutex, MutexGuard, OnceLock};

use harness::tools::edit::StrReplace;
use harness::tools::files::{ReadFiles, set_read_gate};
use harness::tools::{Tool, ToolCtx};
use serde_json::{Value, json};

#[derive(Default)]
struct State {
    /// The running test's repo: a read from any other cwd is another test of this binary
    /// (the gate is process-global) and is neither recorded nor noted.
    root: std::path::PathBuf,
    calls: Vec<Vec<String>>,
    notes: HashMap<String, String>,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);
static SERIAL: Mutex<()> = Mutex::new(());

/// Install the shared gate once; reset its state; hold the serial lock for the test.
fn gate(root: &Path, notes: &[(&Path, &str)]) -> MutexGuard<'static, ()> {
    static INSTALLED: OnceLock<()> = OnceLock::new();
    INSTALLED.get_or_init(|| {
        assert!(set_read_gate(Box::new(|paths: &[String], cwd: &Path| {
            let mut state = STATE.lock().unwrap();
            let state = state.get_or_insert_with(State::default);
            if cwd != state.root {
                return HashMap::new();
            }
            state.calls.push(paths.to_vec());
            state.notes.clone()
        })));
    });
    let guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    *STATE.lock().unwrap() = Some(State {
        root: root.to_path_buf(),
        calls: Vec::new(),
        notes: notes
            .iter()
            .map(|(p, n)| (p.to_string_lossy().into_owned(), (*n).to_string()))
            .collect(),
    });
    guard
}

fn calls() -> Vec<Vec<String>> {
    STATE.lock().unwrap().as_ref().unwrap().calls.clone()
}

fn ctx(root: &Path) -> ToolCtx {
    ToolCtx {
        cwd: root.to_path_buf(),
        session_dir: root.join(".session"),
        read_allow: Vec::new(),
        read_allow_all: false,
    }
}

fn repo() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("big.py"), "def big():\n    return 1\n").unwrap();
    std::fs::write(dir.path().join("small.py"), "x = 1\n").unwrap();
    dir
}

/// Plain `#[test]`s: the serial guard must not be held across an await.
fn call(tool: &dyn Tool, input: Value, root: &Path) -> String {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap()
        .block_on(tool.call(input, &ctx(root)))
        .unwrap()
}

fn read(root: &Path, paths: Value) -> HashMap<String, String> {
    let out = call(&ReadFiles, json!({ "paths": paths }), root);
    let items: Vec<Value> = serde_json::from_str(&out).unwrap();
    items
        .into_iter()
        .map(|i| {
            (
                i["path"].as_str().unwrap().to_string(),
                i["content"].as_str().unwrap().to_string(),
            )
        })
        .collect()
}

#[test]
fn a_whole_file_read_returns_the_note_instead_of_the_text() {
    let dir = repo();
    let big = dir.path().join("big.py");
    let _g = gate(dir.path(), &[(&big, "OUTLINE of big.py")]);
    let got = read(dir.path(), json!(["big.py", "small.py", "big.py"]));
    assert_eq!(got["big.py"], "OUTLINE of big.py");
    assert_eq!(got["small.py"], "x = 1\n");
    let calls = calls();
    assert_eq!(calls.len(), 1, "one gate call per read_files call");
    let expect: Vec<String> = ["big.py", "small.py"]
        .iter()
        .map(|f| dir.path().join(f).to_string_lossy().into_owned())
        .collect();
    assert_eq!(calls[0], expect, "every whole-file path, absolute, deduped");
}

#[cfg(windows)]
#[test]
fn note_keys_match_case_insensitively_on_windows() {
    let dir = repo();
    let upper = dir.path().join("BIG.PY");
    let _g = gate(dir.path(), &[(&upper, "OUTLINE")]);
    let got = read(dir.path(), json!(["big.py"]));
    assert_eq!(got["big.py"], "OUTLINE");
}

#[test]
fn a_windowed_read_is_left_alone_and_never_asks_the_gate() {
    let dir = repo();
    let big = dir.path().join("big.py");
    let _g = gate(dir.path(), &[(&big, "OUTLINE")]);
    let got = read(
        dir.path(),
        json!([{"path": "big.py", "offset": 1, "limit": 1}]),
    );
    assert!(got["big.py"].starts_with("def big():"), "{}", got["big.py"]);
    assert!(calls().is_empty(), "nothing to gate, no call");
}

#[test]
fn a_note_filed_under_another_key_changes_nothing() {
    let dir = repo();
    let other = dir.path().join("other.py");
    let _g = gate(dir.path(), &[(&other, "OUTLINE")]);
    let got = read(dir.path(), json!(["big.py"]));
    assert_eq!(got["big.py"], "def big():\n    return 1\n");
    assert_eq!(calls().len(), 1);
}

#[test]
fn a_missing_or_ignored_file_keeps_its_status_over_a_note() {
    let dir = repo();
    let gone = dir.path().join("gone.py");
    let _g = gate(dir.path(), &[(&gone, "OUTLINE")]);
    let got = read(dir.path(), json!(["gone.py"]));
    assert!(
        got["gone.py"].contains("FILE_DOES_NOT_EXIST"),
        "{}",
        got["gone.py"]
    );
}

#[test]
fn edit_callers_read_the_whole_text_ungated() {
    let dir = repo();
    let big = dir.path().join("big.py");
    let _g = gate(dir.path(), &[(&big, "OUTLINE")]);
    let out = call(
        &StrReplace,
        json!({"path": "big.py", "replacements": [{"oldString": "return 1", "newString": "return 2"}]}),
        dir.path(),
    );
    assert!(!out.contains("OUTLINE"), "{out}");
    assert_eq!(
        std::fs::read_to_string(&big).unwrap(),
        "def big():\n    return 2\n"
    );
    assert!(calls().is_empty(), "edit callers never ask the gate");
}
