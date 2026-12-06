//! `agy::fast_update`: SHA256SUMS parse, semver compare, and the update flow against a local fake.

use axum::Router;
use axum::extract::State;
use axum::http::{StatusCode, Uri};
use bot::agy::fast::{self, ENTRY, RULES, VERSION};
use bot::agy::fast_update::{
    Smoke, Source, check, newer, node_smoke, parse_sums, run_guarded, sums_commit,
};
use std::path::Path;
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct Fake {
    tag: String,
    sums: Option<String>,
    server: String,
    rules: String,
    hits: Mutex<Vec<String>>,
}

async fn handle(State(f): State<Arc<Fake>>, uri: Uri) -> (StatusCode, String) {
    let p = uri.path().to_string();
    f.hits.lock().unwrap().push(p.clone());
    if p.ends_with("/releases/latest") {
        return (StatusCode::OK, format!("{{\"tag_name\":\"{}\"}}", f.tag));
    }
    if p.ends_with("/SHA256SUMS.txt") {
        return f
            .sums
            .clone()
            .map_or((StatusCode::NOT_FOUND, String::new()), |s| {
                (StatusCode::OK, s)
            });
    }
    if p.ends_with("mcp-server.mjs") {
        return (StatusCode::OK, f.server.clone());
    }
    if p.ends_with("AGENTS.md") {
        return (StatusCode::OK, f.rules.clone());
    }
    (StatusCode::NOT_FOUND, String::new())
}

fn hex(s: &str) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(s.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn sums_for(server: &str, rules: &str) -> String {
    format!(
        "# tag: v9.0.0\n# commit: abc123\n{}  dist/mcp-server.mjs\n{}  rules/AGENTS.md\n",
        hex(server),
        hex(rules)
    )
}

async fn serve(fake: Fake) -> (Source, Arc<Fake>) {
    let fake = Arc::new(fake);
    let app = Router::new().fallback(handle).with_state(fake.clone());
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(l, app).await });
    (
        Source {
            api: base.clone(),
            raw: base.clone(),
            download: base,
        },
        fake,
    )
}

fn smoke(ok: bool) -> Smoke {
    Arc::new(move |_: &Path| if ok { Ok(()) } else { Err("boom".into()) })
}

fn good(tag: &str) -> Fake {
    Fake {
        tag: tag.into(),
        sums: Some(sums_for("server-js", "rules-md")),
        server: "server-js".into(),
        rules: "rules-md".into(),
        ..Fake::default()
    }
}

async fn run(
    src: &Source,
    dir: &Path,
    smoke: &Smoke,
) -> Result<Option<(String, String)>, bot::agy::fast_update::UpdateError> {
    check(src, &reqwest::Client::new(), dir, smoke).await
}

fn no_staging(dir: &Path) {
    let root = dir.join("agy-fast");
    if let Ok(rd) = std::fs::read_dir(root) {
        for e in rd.flatten() {
            assert!(!e.file_name().to_string_lossy().ends_with(".staging"));
        }
    }
}

#[test]
fn parse_sums_reads_hash_lines_only() {
    let h = "a".repeat(64);
    let text =
        format!("# tag: v1\n# commit: deadbeef\n{h}  dist/x.mjs\nbad  line\n{h} *rules/A.md\n");
    let m = parse_sums(&text);
    assert_eq!(m.len(), 2);
    assert_eq!(m["dist/x.mjs"], h);
    assert_eq!(m["rules/A.md"], h);
    assert_eq!(sums_commit(&text).as_deref(), Some("deadbeef"));
}

#[test]
fn newer_compares_numerically() {
    assert!(newer("v0.10.0", "0.9.9"));
    assert!(newer("v1.0.0", "v0.3.4"));
    assert!(!newer("v0.3.4", "0.3.4"));
    assert!(!newer("v0.3.3", "0.3.4"));
    assert!(!newer("latest", "0.3.4"));
    assert!(!newer("v1.2", "0.3.4"));
}

#[tokio::test]
async fn not_newer_downloads_nothing() {
    let (src, fake) = serve(good(&format!("v{VERSION}"))).await;
    let d = tempfile::tempdir().unwrap();
    assert!(run(&src, d.path(), &smoke(true)).await.unwrap().is_none());
    assert_eq!(fake.hits.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn checksum_mismatch_is_refused_and_staging_removed() {
    let mut f = good("v9.0.0");
    f.server = "tampered".into();
    let (src, _) = serve(f).await;
    let d = tempfile::tempdir().unwrap();
    let e = run(&src, d.path(), &smoke(true)).await.unwrap_err();
    assert_eq!(e.step, "checksum");
    no_staging(d.path());
    assert!(!d.path().join("agy-fast/9.0.0").exists());
}

#[tokio::test]
async fn missing_sums_is_refused() {
    let mut f = good("v9.0.0");
    f.sums = None;
    let (src, fake) = serve(f).await;
    let d = tempfile::tempdir().unwrap();
    let e = run(&src, d.path(), &smoke(true)).await.unwrap_err();
    assert_eq!(e.step, "sums");
    assert!(
        !fake
            .hits
            .lock()
            .unwrap()
            .iter()
            .any(|p| p.ends_with(".mjs"))
    );
}

#[tokio::test]
async fn smoke_failure_is_refused_and_staging_removed() {
    let (src, _) = serve(good("v9.0.0")).await;
    let d = tempfile::tempdir().unwrap();
    let e = run(&src, d.path(), &smoke(false)).await.unwrap_err();
    assert_eq!(e.step, "smoke");
    no_staging(d.path());
    assert!(!d.path().join("agy-fast/current.json").exists());
}

#[tokio::test]
async fn success_switches_writes_current_prunes_and_resolve_picks_it() {
    let (src, _) = serve(good("v9.0.0")).await;
    let d = tempfile::tempdir().unwrap();
    // before: resolve gives the embedded copy
    let emb = fast::resolve(true, "", d.path()).unwrap().unwrap();
    assert!(emb.ends_with(VERSION));
    let old = d.path().join("agy-fast/8.0.0/dist");
    std::fs::create_dir_all(&old).unwrap();

    let r = run(&src, d.path(), &smoke(true)).await.unwrap();
    assert_eq!(r, Some((VERSION.to_string(), "9.0.0".to_string())));
    let new = d.path().join("agy-fast/9.0.0");
    assert_eq!(
        std::fs::read_to_string(new.join(ENTRY)).unwrap(),
        "server-js"
    );
    assert_eq!(
        std::fs::read_to_string(new.join(RULES)).unwrap(),
        "rules-md"
    );
    let cur: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(d.path().join("agy-fast/current.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(cur["version"], "9.0.0");
    assert_eq!(cur["commit"], "abc123");
    assert!(cur["checked_at"].as_u64().unwrap() > 0);
    no_staging(d.path());
    assert!(!d.path().join("agy-fast/8.0.0").exists(), "old dir pruned");
    assert!(
        d.path().join("agy-fast").join(VERSION).exists(),
        "embedded kept"
    );
    assert_eq!(fast::resolve(true, "", d.path()).unwrap().unwrap(), new);

    // a second check sees nothing newer
    assert!(run(&src, d.path(), &smoke(true)).await.unwrap().is_none());
}

#[tokio::test]
async fn second_update_keeps_previous_version_and_prunes_older() {
    let (src, _) = serve(good("v9.0.1")).await;
    let d = tempfile::tempdir().unwrap();
    let root = d.path().join("agy-fast");
    std::fs::create_dir_all(root.join("9.0.0/dist")).unwrap();
    std::fs::create_dir_all(root.join("8.0.0-other/dist")).unwrap();
    std::fs::create_dir_all(root.join(VERSION)).unwrap();
    std::fs::write(root.join("current.json"), "{\"version\":\"9.0.0\"}").unwrap();
    let r = run(&src, d.path(), &smoke(true)).await.unwrap();
    assert_eq!(r, Some(("9.0.0".to_string(), "9.0.1".to_string())));
    assert!(root.join("9.0.1").exists(), "new kept");
    assert!(root.join("9.0.0").exists(), "previous kept");
    assert!(root.join(VERSION).exists(), "embedded kept");
    assert!(!root.join("8.0.0-other").exists(), "older pruned");
}

#[tokio::test]
async fn guarded_runner_returns_after_a_panic() {
    run_guarded(async { panic!("boom in check") }).await;
    run_guarded(async {}).await;
}

#[test]
fn resolve_falls_back_when_current_files_missing() {
    let d = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(d.path().join("agy-fast")).unwrap();
    std::fs::write(
        d.path().join("agy-fast/current.json"),
        "{\"version\":\"9.0.0\"}",
    )
    .unwrap();
    let got = fast::resolve(true, "", d.path()).unwrap().unwrap();
    assert!(got.ends_with(VERSION));
}

#[test]
fn node_smoke_checks_tool_names() {
    if !fast::node_on_path("node") {
        eprintln!("skip node_smoke_checks_tool_names: node not on PATH");
        return;
    }
    let js = |names: &str| {
        format!(
            "process.stdin.on('data',d=>{{for(const l of String(d).split('\\n')){{if(l.includes('tools/list')){{console.log(JSON.stringify({{jsonrpc:'2.0',id:2,result:{{tools:[{names}].map(name=>({{name}}))}}}}))}}}}}});"
        )
    };
    let all = "'batch_search','apply_edits','quick_outline','read_slices','run_checks'";
    let d = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(d.path().join("dist")).unwrap();
    std::fs::write(d.path().join(ENTRY), js(all)).unwrap();
    node_smoke("node", d.path()).unwrap();
    std::fs::write(d.path().join(ENTRY), js("'batch_search'")).unwrap();
    let e = node_smoke("node", d.path()).unwrap_err();
    assert!(e.contains("tools missing"), "{e}");
}
