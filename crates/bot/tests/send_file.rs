//! `<send_file>` for every backend: extraction + checks, stash, cap, LAN link route, F6, prompt line.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

use bot::send_file::{
    Collected, Config, MB, cap_bytes, collect, mint, over_cap_line, prompt_with_line, roots,
    routes, stash_files, tier_cap,
};

struct Dirs {
    _tmp: tempfile::TempDir,
    repo: PathBuf,
    session: PathBuf,
    outside: PathBuf,
}

fn dirs() -> Dirs {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    let session = tmp.path().join("session");
    let outside = tmp.path().join("elsewhere");
    for d in [&repo, &session, &outside] {
        std::fs::create_dir_all(d).unwrap();
    }
    Dirs {
        repo: repo.canonicalize().unwrap(),
        session: session.canonicalize().unwrap(),
        outside: outside.canonicalize().unwrap(),
        _tmp: tmp,
    }
}

fn marker(path: &std::path::Path) -> String {
    format!(
        "Done.\n<send_file>{}</send_file>",
        serde_json::json!({"path": path.to_string_lossy(), "caption": "cap"})
    )
}

fn run(d: &Dirs, text: &str, links: bool) -> Collected {
    let r = roots(Some(d.repo.to_str().unwrap()), &d.session, None);
    collect(text, links, Some(&d.repo), &d.session, &r)
}

#[test]
fn a_file_in_the_repo_is_accepted_and_the_marker_stripped() {
    let d = dirs();
    let file = d.repo.join("out.png");
    std::fs::write(&file, b"png").unwrap();
    let got = run(&d, &marker(&file), false);
    assert_eq!(got.accepted.len(), 1);
    assert_eq!(got.accepted[0].1, "cap");
    assert!(got.refused.is_empty());
    assert_eq!(got.text, "Done.");
}

#[test]
fn a_file_outside_the_folders_and_a_dotenv_are_refused_with_a_line() {
    let d = dirs();
    let other = d.outside.join("a.txt");
    std::fs::write(&other, b"x").unwrap();
    let env = d.repo.join(".env");
    std::fs::write(&env, b"K=1").unwrap();
    let text = format!("{}\n{}", marker(&other), marker(&env));
    let got = run(&d, &text, false);
    assert!(got.accepted.is_empty());
    assert_eq!(got.refused.len(), 2);
    assert!(got.text.contains("a.txt") && got.text.contains("outside the thread's folders"));
    assert!(got.text.contains(".env") && got.text.contains("secret file"));
}

#[test]
fn a_relative_path_resolves_against_the_repo_first() {
    let d = dirs();
    std::fs::create_dir_all(d.repo.join("docs")).unwrap();
    std::fs::write(d.repo.join("docs/a.yaml"), b"x").unwrap();
    let got = run(
        &d,
        "<send_file>{\"path\":\"docs/a.yaml\"}</send_file>",
        false,
    );
    assert_eq!(got.accepted.len(), 1, "{got:?}");
    assert!(got.refused.is_empty(), "{got:?}");
}

#[test]
fn the_scratch_dir_is_a_root() {
    let d = dirs();
    let file = d.outside.join("shot.png");
    std::fs::write(&file, b"x").unwrap();
    let r = roots(None, &d.session, Some(d.outside.clone()));
    let got = collect(&marker(&file), false, None, &d.session, &r);
    assert_eq!(got.accepted.len(), 1);
}

#[test]
fn no_double_stash_when_the_channel_already_has_files() {
    let stash: Mutex<HashMap<u64, Vec<(String, String)>>> = Mutex::default();
    assert!(stash_files(&stash, 1, vec![("a".into(), "".into())]));
    assert!(!stash_files(&stash, 1, vec![("b".into(), "".into())]));
    assert_eq!(stash.lock().unwrap()[&1][0].0, "a");
    assert!(!stash_files(&stash, 2, vec![]));
}

#[test]
fn tier_maps_to_cap_and_the_config_pin_wins() {
    assert_eq!(tier_cap(None), 10 * MB);
    assert_eq!(tier_cap(Some(0)), 10 * MB);
    assert_eq!(tier_cap(Some(1)), 10 * MB);
    assert_eq!(tier_cap(Some(2)), 50 * MB);
    assert_eq!(tier_cap(Some(3)), 100 * MB);
    assert_eq!(cap_bytes(0, Some(2)), 50 * MB);
    assert_eq!(cap_bytes(5, Some(3)), 5 * MB);
}

const LAN: IpAddr = IpAddr::V4(Ipv4Addr::new(192, 168, 1, 7));

fn cfg(lan_password: bool) -> Config {
    Config {
        max_mb: 0,
        ttl: Duration::from_secs(86_400),
        lan_password,
        port: 8766,
    }
}

#[test]
fn over_cap_gives_a_link_with_a_lan_password_and_the_path_without() {
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let d = dirs();
    let file = d.repo.join("app.apk");
    std::fs::write(&file, b"apk").unwrap();
    let with = over_cap_line(&file, 43 * MB, 10 * MB, Some(&cfg(true)), LAN);
    assert!(with.contains("http://192.168.1.7:8766/files/"), "{with}");
    assert!(
        with.contains("expires in 24 h") && with.contains("10 MB"),
        "{with}"
    );
    let without = over_cap_line(&file, 43 * MB, 10 * MB, Some(&cfg(false)), LAN);
    assert!(!without.contains("http://"), "{without}");
    assert!(
        without.contains("app.apk") && without.contains("lan_password"),
        "{without}"
    );
}

async fn serve() -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let _ = axum::serve(listener, routes()).await;
    });
    format!("http://127.0.0.1:{port}")
}

#[tokio::test]
async fn files_route_serves_bytes_and_404s_unknown_and_expired() {
    let d = dirs();
    let file = d.repo.join("big.bin");
    std::fs::write(&file, b"hello bytes").unwrap();
    let base = serve().await;
    let token = mint(&file, Duration::from_secs(60));
    let r = reqwest::get(format!("{base}/files/{token}")).await.unwrap();
    assert_eq!(r.status(), 200);
    let disp = r.headers()["content-disposition"]
        .to_str()
        .unwrap()
        .to_string();
    assert!(
        disp.starts_with("attachment") && disp.contains("big.bin"),
        "{disp}"
    );
    assert_eq!(r.bytes().await.unwrap().as_ref(), b"hello bytes");
    let unknown = reqwest::get(format!("{base}/files/nope")).await.unwrap();
    assert_eq!(unknown.status(), 404);
    let expired = mint(&file, Duration::ZERO);
    let r = reqwest::get(format!("{base}/files/{expired}"))
        .await
        .unwrap();
    assert_eq!(r.status(), 404);
}

#[test]
fn file_links_are_read_only_when_from_links_is_on() {
    let d = dirs();
    let file = d.repo.join("shot.png");
    std::fs::write(&file, b"x").unwrap();
    let url = format!(
        "[shot](file:///{})",
        dunce::simplified(&file)
            .to_string_lossy()
            .trim_start_matches('/')
            .replace('\\', "/")
    );
    let text = format!("Here {url}");
    let off = run(&d, &text, false);
    assert_eq!((off.found, off.accepted.len()), (0, 0));
    let on = run(&d, &text, true);
    assert_eq!(on.accepted.len(), 1, "{on:?}");
}

#[test]
fn the_prompt_line_is_added_for_non_harness_backends_only() {
    for backend in ["agy", "claude", "codex", "grok"] {
        let p = prompt_with_line("hi".into(), backend);
        assert!(p.contains("<send_file>"), "{backend}");
    }
    assert_eq!(prompt_with_line("hi".into(), "anvil"), "hi");
}
