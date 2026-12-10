//! Read gate (PreToolUse `Read`): read-gate cases. The outline renderer
//! is a fake [`Folds`]; the memory API is a fake HTTP server on a background thread.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bot::mcp_memory::Folds;
use bot::memory_api::Endpoint;
use bot::read_gate::{
    self, CONTEXT_NAME, Context, decide, decide_many, inside, respond, write_context,
};
use serde_json::{Value, json};

const BIG: &str = "class Foo:\n    def add(self, a, b):\n        return a + b\n";
/// 2100-01-01: newer than any test file.
const FRESH_MS: i64 = 4_102_444_800_000;

#[test]
fn an_excluded_repo_gets_no_read_gate() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("config.toml");
    std::fs::write(&cfg, "[memory]\nexclude_projects = [\"*secret-repo*\"]\n").unwrap();
    let s = common::config::load(&cfg, |_| None).unwrap();
    let repo = dir.path().join("Secret-Repo");
    assert!(read_gate::excluded(&s, "git:x/secret-repo", Some(&repo)));
    assert!(read_gate::excluded(&s, "", Some(&repo)), "path match");
    assert!(!read_gate::excluded(&s, "git:x/open", Some(dir.path())));
}

/// Outlines `.py` files that define something; `max_chars < 60` cuts to "more symbols".
struct FakeFolds;

impl Folds for FakeFolds {
    fn outline(&self, rel: &str, source: &str, max_chars: usize) -> Option<String> {
        if !rel.ends_with(".py") || !source.contains("def ") {
            return None;
        }
        Some(if max_chars < 60 {
            format!("📁 {rel} (python, 1 symbols)\n… more symbols")
        } else {
            format!("📁 {rel} (python, 2 symbols)\n◆ Foo\nƒ top (L13-14)")
        })
    }
}

struct Crash;

impl Folds for Crash {
    fn outline(&self, _: &str, _: &str, _: usize) -> Option<String> {
        panic!("parser bug")
    }
}

struct Seen {
    uri: String,
    auth: Option<String>,
}

struct Fake {
    url: String,
    seen: Arc<Mutex<Vec<Seen>>>,
}

/// GET anything: `{"observations": rows}`.
fn worker(rows: Vec<Value>) -> Fake {
    worker_with(rows, Duration::ZERO)
}

/// [`worker`] answering each request after `delay`.
fn worker_with(rows: Vec<Value>, delay: Duration) -> Fake {
    let seen: Arc<Mutex<Vec<Seen>>> = Arc::default();
    let log = seen.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async move {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            tx.send(listener.local_addr().unwrap().port()).unwrap();
            let app = axum::Router::new().fallback(move |req: axum::extract::Request| {
                let log = log.clone();
                let rows = rows.clone();
                async move {
                    tokio::time::sleep(delay).await;
                    log.lock().unwrap().push(Seen {
                        uri: req.uri().to_string(),
                        auth: req
                            .headers()
                            .get("authorization")
                            .map(|v| v.to_str().unwrap().to_string()),
                    });
                    axum::Json(json!({ "observations": rows, "count": rows.len() }))
                }
            });
            axum::serve(listener, app).await.unwrap();
        });
    });
    Fake {
        url: format!("http://127.0.0.1:{}", rx.recv().unwrap()),
        seen,
    }
}

fn note(epoch_ms: i64) -> Value {
    json!({"type": "decision", "title": "Chose Foo for the parse step", "created_at_epoch": epoch_ms})
}

struct Repo {
    root: PathBuf,
    outside: PathBuf,
    _dir: tempfile::TempDir,
}

fn repo() -> Repo {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("big.py"), BIG.repeat(60)).unwrap();
    std::fs::write(root.join("small.py"), "x = 1\n").unwrap();
    std::fs::write(
        root.join("notes.md"),
        format!("# title\n{}", "filler\n".repeat(400)),
    )
    .unwrap();
    let outside = dir.path().join("outside.py");
    std::fs::write(&outside, BIG.repeat(60)).unwrap();
    Repo {
        _dir: dir,
        root,
        outside,
    }
}

fn ctx(root: &Path, url: &str) -> Context {
    Context {
        repo_root: root.to_string_lossy().into_owned(),
        worker_url: url.to_string(),
        ..Context::default()
    }
}

fn read(path: &Path) -> Value {
    json!({"tool_name": "Read", "tool_input": {"file_path": path.to_string_lossy()}})
}

fn batch(paths: &[&Path]) -> Value {
    let paths: Vec<String> = paths
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    json!({"tool_name": "Read", "tool_input": {"file_paths": paths}})
}

fn deny(decision: Option<Value>) -> String {
    let decision = decision.expect("the read should have been gated");
    let out = &decision["hookSpecificOutput"];
    assert_eq!(out["hookEventName"], "PreToolUse");
    assert_eq!(out["permissionDecision"], "deny");
    out["permissionDecisionReason"]
        .as_str()
        .unwrap()
        .to_string()
}

#[test]
fn whole_file_read_is_denied_with_the_outline() {
    let r = repo();
    let w = worker(vec![note(FRESH_MS)]);
    let reason = deny(decide(
        &read(&r.root.join("big.py")),
        &ctx(&r.root, &w.url),
        &FakeFolds,
    ));
    assert!(reason.contains("📁 big.py (python,"), "{reason}");
    assert!(reason.contains("ƒ top (L13-14)"));
    assert!(reason.contains("offset/limit"));
    assert!(!reason.contains("return a + b"));
}

#[test]
fn reads_the_gate_cannot_improve_pass() {
    let r = repo();
    let w = worker(vec![note(FRESH_MS)]);
    let c = ctx(&r.root, &w.url);
    let big = r.root.join("big.py");
    assert_eq!(
        decide(&read(&r.root.join("small.py")), &c, &FakeFolds),
        None,
        "small"
    );
    for extra in [json!({"offset": 2}), json!({"limit": 100})] {
        let mut payload = read(&big);
        payload["tool_input"]
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        assert_eq!(decide(&payload, &c, &FakeFolds), None, "ranged");
    }
    assert_eq!(decide(&read(&r.outside), &c, &FakeFolds), None, "outside");
    let bash = json!({"tool_name": "Bash", "tool_input": {"command": "cat big.py"}});
    assert_eq!(decide(&bash, &c, &FakeFolds), None, "other tool");
    assert_eq!(
        decide(&read(&r.root.join("notes.md")), &c, &FakeFolds),
        None,
        "unparsable"
    );
    assert_eq!(
        decide(&read(&r.root.join("gone.py")), &c, &FakeFolds),
        None,
        "missing"
    );
    assert_eq!(decide(&read(&r.root), &c, &FakeFolds), None, "directory");
}

#[test]
fn no_parser_or_a_parser_crash_never_blocks_a_read() {
    let r = repo();
    let w = worker(vec![note(FRESH_MS)]);
    let c = ctx(&r.root, &w.url);
    assert_eq!(
        decide(&read(&r.root.join("big.py")), &c, &bot::mcp_memory::NoFolds),
        None
    );
    assert_eq!(decide(&read(&r.root.join("big.py")), &c, &Crash), None);
}

#[test]
fn min_bytes_and_max_outline_chars_come_from_the_context() {
    let r = repo();
    let w = worker(vec![note(FRESH_MS)]);
    let big = read(&r.root.join("big.py"));
    let c = Context {
        min_bytes: 100_000,
        ..ctx(&r.root, &w.url)
    };
    assert_eq!(decide(&big, &c, &FakeFolds), None);
    let c = Context {
        max_outline_chars: 40,
        ..ctx(&r.root, &w.url)
    };
    let reason = deny(decide(&big, &c, &FakeFolds));
    assert!(reason.contains("more symbols"));
    assert!(!reason.contains("ƒ top"));
}

#[test]
fn a_note_newer_than_the_file_rides_along() {
    let r = repo();
    let w = worker(vec![note(FRESH_MS)]);
    let c = Context {
        authorization: "Bearer tok".into(),
        project: "git:h/o/r".into(),
        ..ctx(&r.root, &w.url)
    };
    let reason = deny(decide(&read(&r.root.join("big.py")), &c, &FakeFolds));
    assert!(reason.contains("Repo memory has 1 note(s)"), "{reason}");
    assert!(reason.contains("[decision] Chose Foo for the parse step"));
    let seen = w.seen.lock().unwrap();
    assert!(
        seen[0].uri.starts_with("/api/memory/observations/by-file?"),
        "{}",
        seen[0].uri
    );
    assert!(seen[0].uri.contains("projects=git"));
    assert_eq!(seen[0].auth.as_deref(), Some("Bearer tok"));
}

#[test]
fn old_notes_no_notes_or_no_worker_mean_the_read_passes() {
    let r = repo();
    let big = r.root.join("big.py");
    let mtime_ms = std::fs::metadata(&big)
        .unwrap()
        .modified()
        .unwrap()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    let old = worker(vec![note(mtime_ms - 3_600_000)]);
    assert_eq!(
        decide(&read(&big), &ctx(&r.root, &old.url), &FakeFolds),
        None,
        "old"
    );
    let none = worker(vec![]);
    assert_eq!(
        decide(&read(&big), &ctx(&r.root, &none.url), &FakeFolds),
        None,
        "none"
    );
    assert_eq!(
        decide_many(&batch(&[&big]), &ctx(&r.root, &none.url), &FakeFolds),
        None
    );
    assert_eq!(
        decide(&read(&big), &ctx(&r.root, "http://127.0.0.1:1"), &FakeFolds),
        None
    );
    assert_eq!(
        decide(&read(&big), &ctx(&r.root, ""), &FakeFolds),
        None,
        "no worker"
    );
}

#[test]
fn notes_ask_for_every_path_spelling_the_store_may_hold() {
    let r = repo();
    let w = worker(vec![note(FRESH_MS)]);
    let big = r.root.join("big.py");
    decide(&read(&big), &ctx(&r.root, &w.url), &FakeFolds);
    let uri = w.seen.lock().unwrap()[0].uri.clone();
    let query = uri.split_once('?').unwrap().1;
    let sent: Vec<String> = form_urlencoded::parse(query.as_bytes())
        .filter(|(k, _)| k == "path")
        .map(|(_, v)| v.into_owned())
        .collect();
    let absolute = std::path::absolute(&big)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    assert!(sent.contains(&absolute), "{sent:?}");
    assert!(sent.contains(&absolute.replace('\\', "/")));
    assert!(sent.contains(&"big.py".to_string()));
}

#[test]
fn respond_fails_open_and_prints_one_json_line() {
    let r = repo();
    let w = worker(vec![note(FRESH_MS)]);
    let ctx_path = r.root.parent().unwrap().join(CONTEXT_NAME);
    std::fs::write(
        &ctx_path,
        json!({"repo_root": r.root.to_string_lossy(), "worker_url": w.url}).to_string(),
    )
    .unwrap();
    assert_eq!(respond("not json", &ctx_path, "", &FakeFolds), "");
    assert_eq!(respond("{}", &ctx_path, "", &FakeFolds), "");
    let missing = r.root.join("none.json");
    assert_eq!(
        respond(
            &read(&r.root.join("big.py")).to_string(),
            &missing,
            "",
            &FakeFolds
        ),
        ""
    );
    let out = respond(
        &read(&r.root.join("big.py")).to_string(),
        &ctx_path,
        "",
        &FakeFolds,
    );
    assert!(deny(Some(serde_json::from_str(&out).unwrap())).contains("📁 big.py"));
    // Non-ASCII path, raw UTF-8 on stdin (Node writes no JSON escapes).
    let thai = r.root.join("ไฟล์.py");
    std::fs::write(&thai, BIG.repeat(60)).unwrap();
    let raw = format!(
        "{{\"tool_name\":\"Read\",\"tool_input\":{{\"file_path\":{}}}}}",
        serde_json::to_string(&thai.to_string_lossy()).unwrap()
    );
    assert!(respond(&raw, &ctx_path, "", &FakeFolds).contains("permissionDecision"));
    // Batch payload: notes keyed by absolute path.
    let out = respond(
        &batch(&[&r.root.join("big.py"), &r.root.join("small.py")]).to_string(),
        &ctx_path,
        "",
        &FakeFolds,
    );
    let notes: Value = serde_json::from_str(&out).unwrap();
    let keys: Vec<&String> = notes["notes"].as_object().unwrap().keys().collect();
    assert_eq!(keys.len(), 1);
    assert!(keys[0].ends_with("big.py"));
}

#[test]
fn batch_mode_notes_every_foldable_file() {
    let r = repo();
    let w = worker(vec![note(FRESH_MS)]);
    let c = ctx(&r.root, &w.url);
    let big = r.root.join("big.py");
    let notes = decide_many(
        &batch(&[&big, &r.root.join("small.py"), &r.outside]),
        &c,
        &FakeFolds,
    )
    .unwrap();
    let map = notes["notes"].as_object().unwrap();
    let key = std::path::absolute(&big)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    assert_eq!(map.keys().collect::<Vec<_>>(), [&key]);
    assert!(map[&key].as_str().unwrap().contains("📁 big.py"));
    let silent = [
        batch(&[&r.root.join("small.py"), &r.root.join("notes.md")]),
        json!({"tool_input": {}}),
        json!({"tool_input": {"file_paths": "x"}}),
        json!({"tool_input": {"file_paths": [""]}}),
    ];
    for payload in silent {
        assert_eq!(decide_many(&payload, &c, &FakeFolds), None, "{payload}");
    }
}

#[cfg(windows)]
#[test]
fn inside_ignores_drive_letter_case() {
    let r = repo();
    let path = r.root.join("big.py").to_string_lossy().into_owned();
    let mut chars: Vec<char> = path.chars().collect();
    chars[0] = if chars[0].is_ascii_uppercase() {
        chars[0].to_ascii_lowercase()
    } else {
        chars[0].to_ascii_uppercase()
    };
    let other: String = chars.into_iter().collect();
    assert!(inside(Path::new(&other), &r.root));
    let w = worker(vec![note(FRESH_MS)]);
    assert!(decide(&read(Path::new(&other)), &ctx(&r.root, &w.url), &FakeFolds).is_some());
}

#[test]
fn the_context_file_carries_the_repo_and_url_but_never_the_token() {
    let r = repo();
    let session = tempfile::tempdir().unwrap();
    let endpoint = Endpoint {
        url: "http://127.0.0.1:9".into(),
        token: "s3cret-token".into(),
    };
    let path = write_context(session.path(), Some(&r.root), "git:h/o/r", Some(&endpoint));
    assert_eq!(PathBuf::from(&path), session.path().join(CONTEXT_NAME));
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(!text.contains("s3cret-token"), "token persisted: {text}");
    let written: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(written["repo_root"], r.root.to_string_lossy().as_ref());
    assert_eq!(written["project"], "git:h/o/r");
    assert_eq!(written["worker_url"], "http://127.0.0.1:9");
    assert_eq!(written.get("authorization"), None);
    let loaded = read_gate::Context::load(Path::new(&path));
    assert_eq!(loaded.worker_url, "http://127.0.0.1:9");

    let path = write_context(session.path(), Some(&r.root), "git:h/o/r", None);
    let written: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(
        written,
        json!({"repo_root": r.root.to_string_lossy(), "project": "git:h/o/r"})
    );
}

fn ranged(path: &Path, extra: Value) -> Value {
    let mut payload = read(path);
    payload["tool_input"]
        .as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    payload
}

#[test]
fn a_ranged_read_covering_the_whole_file_is_gated_a_real_range_passes() {
    let r = repo();
    let w = worker(vec![note(FRESH_MS)]);
    let c = ctx(&r.root, &w.url);
    let big = r.root.join("big.py"); // 60 * 3 lines
    for extra in [
        json!({"offset": 0, "limit": 99999}),
        json!({"offset": 1}),
        json!({"limit": 180}),
        json!({"offset": null, "limit": null}),
    ] {
        deny(decide(&ranged(&big, extra), &c, &FakeFolds));
    }
    for extra in [
        json!({"offset": 50, "limit": 10}),
        json!({"offset": 2}),
        json!({"limit": 179}),
        json!({"limit": "x"}),
    ] {
        let p = ranged(&big, extra.clone());
        assert_eq!(decide(&p, &c, &FakeFolds), None, "{extra}");
    }
}

#[test]
fn a_last_line_without_newline_counts_for_the_line_total() {
    let r = repo();
    let w = worker(vec![note(FRESH_MS)]);
    let c = ctx(&r.root, &w.url);
    let f = r.root.join("nonl.py");
    std::fs::write(&f, format!("{}x = 1", BIG.repeat(60))).unwrap(); // 181 lines
    assert_eq!(
        decide(&ranged(&f, json!({"limit": 180})), &c, &FakeFolds),
        None
    );
    deny(decide(&ranged(&f, json!({"limit": 181})), &c, &FakeFolds));
}

#[test]
fn data_and_doc_extensions_are_never_gated() {
    let r = repo();
    let w = worker(vec![note(FRESH_MS)]);
    let c = ctx(&r.root, &w.url);
    for name in ["a.md", "a.TOML", "a.yaml", "a.yml", "a.json"] {
        let f = r.root.join(name);
        std::fs::write(&f, BIG.repeat(60)).unwrap();
        assert_eq!(decide(&read(&f), &c, &FakeFolds), None, "{name}");
    }
}

#[test]
fn the_config_key_feeds_min_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("config.toml");
    let load = |body: &str| {
        std::fs::write(&cfg, body).unwrap();
        common::config::load(&cfg, |_| None).unwrap()
    };
    assert_eq!(read_gate::min_bytes_setting(&load("")), 32768);
    let tuned = load("[memory]\nread_gate_min_bytes = 1500\n");
    assert_eq!(read_gate::min_bytes_setting(&tuned), 1500);
    assert_eq!(
        read_gate::min_bytes_setting(&load("[memory]\nread_gate_min_bytes = 0\n")),
        0
    );
    // a 20 KB file: not gated at the default, gated at 1500
    let r = repo();
    let f = r.root.join("mid.py");
    std::fs::write(&f, BIG.repeat(450)).unwrap();
    let w = worker(vec![note(FRESH_MS)]);
    let endpoint = Endpoint {
        url: w.url.clone(),
        token: String::new(),
    };
    let session = tempfile::tempdir().unwrap();
    for (settings, gated) in [(&load(""), false), (&tuned, true)] {
        let path = read_gate::write_context_with(
            session.path(),
            Some(&r.root),
            "p",
            Some(&endpoint),
            read_gate::min_bytes_setting(settings),
        );
        let c = Context::load(Path::new(&path));
        assert_eq!(decide(&read(&f), &c, &FakeFolds).is_some(), gated);
    }
}

#[test]
fn the_token_reaches_the_hook_through_the_cli_env() {
    let endpoint = Endpoint {
        url: "http://127.0.0.1:9".into(),
        token: "tok".into(),
    };
    assert_eq!(
        read_gate::hook_env(Some(&endpoint)),
        [(bot::mcp_memory::TOKEN_ENV.to_string(), "tok".to_string())]
    );
    assert!(read_gate::hook_env(None).is_empty());
    let r = repo();
    let w = worker(vec![note(FRESH_MS)]);
    let ctx_path = r.root.parent().unwrap().join(CONTEXT_NAME);
    std::fs::write(
        &ctx_path,
        json!({"repo_root": r.root.to_string_lossy(), "worker_url": w.url}).to_string(),
    )
    .unwrap();
    let out = respond(
        &read(&r.root.join("big.py")).to_string(),
        &ctx_path,
        "tok",
        &FakeFolds,
    );
    assert!(out.contains("permissionDecision"), "{out}");
    assert_eq!(
        w.seen.lock().unwrap()[0].auth.as_deref(),
        Some("Bearer tok")
    );
}

#[test]
fn no_repo_means_no_context_file() {
    let session = tempfile::tempdir().unwrap();
    assert_eq!(write_context(session.path(), None, "p", None), "");
    let gone = session.path().join("gone");
    assert_eq!(write_context(session.path(), Some(&gone), "p", None), "");
    assert!(!session.path().join(CONTEXT_NAME).exists());
}

#[test]
fn a_batch_waits_once_not_once_per_path() {
    let r = repo();
    let paths: Vec<PathBuf> = (0..4).map(|i| r.root.join(format!("b{i}.py"))).collect();
    for p in &paths {
        std::fs::write(p, BIG.repeat(60)).unwrap();
    }
    let refs: Vec<&Path> = paths.iter().map(PathBuf::as_path).collect();
    // A hung API: one shared deadline (~3 s), not 3 s per path (12 s).
    let hung = worker_with(vec![note(FRESH_MS)], Duration::from_secs(10));
    let t = Instant::now();
    assert_eq!(
        decide_many(&batch(&refs), &ctx(&r.root, &hung.url), &FakeFolds),
        None
    );
    assert!(
        t.elapsed() < Duration::from_secs(6),
        "hung: {:?}",
        t.elapsed()
    );
    // A slow API: lookups overlap (~1 s), not 1 s per path (4 s).
    let slow = worker_with(vec![note(FRESH_MS)], Duration::from_secs(1));
    let t = Instant::now();
    let notes = decide_many(&batch(&refs), &ctx(&r.root, &slow.url), &FakeFolds).unwrap();
    assert!(
        t.elapsed() < Duration::from_millis(2500),
        "slow: {:?}",
        t.elapsed()
    );
    assert_eq!(notes["notes"].as_object().unwrap().len(), 4);
}

/// A directory link at `link` to `target`; `false` when the OS refuses (no privilege).
fn link_dir(target: &Path, link: &Path) -> bool {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link).is_ok()
    }
    #[cfg(windows)]
    {
        std::os::windows::fs::symlink_dir(target, link).is_ok()
            || std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(link)
                .arg(target)
                .output()
                .is_ok_and(|o| o.status.success())
    }
}

#[test]
fn a_link_inside_the_repo_to_outside_is_outside() {
    let r = repo();
    let away = r.root.parent().unwrap().join("away");
    std::fs::create_dir(&away).unwrap();
    std::fs::write(away.join("big.py"), BIG.repeat(60)).unwrap();
    let link = r.root.join("link");
    if !link_dir(&away, &link) {
        eprintln!("skipped: directory link creation not permitted");
        return;
    }
    let escaped = link.join("big.py");
    assert!(escaped.is_file());
    assert!(!inside(&escaped, &r.root), "link escaped the repo");
    let w = worker(vec![note(FRESH_MS)]);
    assert_eq!(
        decide(&read(&escaped), &ctx(&r.root, &w.url), &FakeFolds),
        None
    );
    // Not yet on disk: resolved through its deepest existing ancestor.
    assert!(inside(&r.root.join("new").join("x.py"), &r.root));
    assert!(!inside(&link.join("new.py"), &r.root));
}

/// The harness adapter: called from inside the agent's tokio runtime (the gate builds its own
/// runtime, so it must hop to a plain thread), notes keyed by absolute path; fails open.
#[tokio::test]
async fn harness_notes_work_inside_a_runtime_and_fail_open() {
    let r = repo();
    let w = worker(vec![note(FRESH_MS)]);
    let ctx_path = r.root.parent().unwrap().join(CONTEXT_NAME);
    std::fs::write(
        &ctx_path,
        json!({"repo_root": r.root.to_string_lossy(), "worker_url": w.url}).to_string(),
    )
    .unwrap();
    let big = r.root.join("big.py").to_string_lossy().into_owned();
    let small = r.root.join("small.py").to_string_lossy().into_owned();
    let asked = [big.clone(), small];
    let notes = read_gate::harness_notes(&asked, &ctx_path, "", &FakeFolds);
    assert_eq!(notes.keys().collect::<Vec<_>>(), [&big]);
    assert!(notes[&big].contains("📁 big.py"), "{}", notes[&big]);

    let missing = r.root.join("none.json");
    assert!(read_gate::harness_notes(&asked, &missing, "", &FakeFolds).is_empty());
    std::fs::write(&ctx_path, "junk").unwrap();
    assert!(read_gate::harness_notes(&asked, &ctx_path, "", &FakeFolds).is_empty());
    assert!(read_gate::harness_notes(&[], &ctx_path, "", &FakeFolds).is_empty());
}
