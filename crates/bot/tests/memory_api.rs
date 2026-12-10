//! `/api/memory/*`: bearer, Host/Origin and content-type guards, mem-search, by-file.

use std::sync::Arc;

use bot::memory_api::{
    ApiState, MAX_BODY_BYTES, MAX_PATH_BYTES, MAX_PATHS, MAX_PROJECT_BYTES, MAX_PROJECTS,
    bind_listener, endpoint, new_token, serve, start,
};
use memory::store::{NewObservation, insert_observation};
use reqwest::{Client, StatusCode};
use serde_json::{Value, json};

const TOKEN: &str = "test-token";
const PROJECT: &str = "git:h/o/r";

struct Api {
    base: String,
    port: u16,
    _dir: crate::scratch::Scratch,
}

async fn api() -> Api {
    let dir = crate::scratch::Scratch::new();
    let mut conn =
        common::store::open(&dir.path().join("saengharness.db"), &[memory::MIGRATIONS]).unwrap();
    for (title, project, epoch) in [
        ("Rollover floor stays at five percent", PROJECT, 1_000),
        ("Rollover floor first draft", PROJECT, 500),
        ("Rollover floor in another repo", "git:h/o/other", 2_000),
    ] {
        insert_observation(
            &mut conn,
            &NewObservation {
                memory_session_id: format!("s-{project}-{epoch}"),
                project: project.into(),
                obs_type: "decision".into(),
                title: title.into(),
                narrative: Some("hidden narrative".into()),
                files_modified: vec![r"C:\repo\src\lib.rs".into()],
                created_at_epoch: Some(epoch),
                ..Default::default()
            },
        )
        .unwrap();
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(serve(
        listener,
        Arc::new(ApiState::new(conn, port, TOKEN.into())),
    ));
    Api {
        _dir: dir,
        base: format!("http://127.0.0.1:{port}"),
        port,
    }
}

fn search_body() -> String {
    json!({"query": "rollover floor", "project": PROJECT}).to_string()
}

#[tokio::test]
async fn a_missing_or_wrong_bearer_is_401() {
    let a = api().await;
    let client = Client::new();
    let url = format!("{}/api/memory/mem-search", a.base);
    for auth in [None, Some("Bearer nope"), Some(TOKEN)] {
        let mut req = client
            .post(&url)
            .header("content-type", "application/json")
            .body(search_body());
        if let Some(auth) = auth {
            req = req.header("authorization", auth);
        }
        assert_eq!(
            req.send().await.unwrap().status(),
            StatusCode::UNAUTHORIZED,
            "{auth:?}"
        );
    }
}

#[tokio::test]
async fn a_foreign_host_or_origin_is_403() {
    let a = api().await;
    let client = Client::new();
    let url = format!("{}/api/memory/mem-search", a.base);
    let post = || {
        client
            .post(&url)
            .bearer_auth(TOKEN)
            .header("content-type", "application/json")
            .body(search_body())
    };
    let rebound = post()
        .header("host", format!("evil.example:{}", a.port))
        .send()
        .await
        .unwrap();
    assert_eq!(rebound.status(), StatusCode::FORBIDDEN);
    let origin = post()
        .header("origin", "https://evil.example")
        .send()
        .await
        .unwrap();
    assert_eq!(origin.status(), StatusCode::FORBIDDEN);
    let same = post()
        .header("origin", format!("http://localhost:{}", a.port))
        .send()
        .await
        .unwrap();
    assert_eq!(same.status(), StatusCode::OK);
}

#[tokio::test]
async fn a_post_that_is_not_json_is_415() {
    let a = api().await;
    let resp = Client::new()
        .post(format!("{}/api/memory/mem-search", a.base))
        .bearer_auth(TOKEN)
        .header("content-type", "text/plain")
        .body(search_body())
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
}

async fn mem_search(a: &Api, body: Value) -> Value {
    let resp = Client::new()
        .post(format!("{}/api/memory/mem-search", a.base))
        .bearer_auth(TOKEN)
        .header("content-type", "application/json")
        .body(body.to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    serde_json::from_str(&resp.text().await.unwrap()).unwrap()
}

#[tokio::test]
async fn mem_search_answers_tool_content_and_contract_errors_as_200() {
    let a = api().await;
    let reply = mem_search(&a, json!({"query": "rollover floor", "project": PROJECT})).await;
    let text = reply["content"][0]["text"].as_str().unwrap();
    assert_eq!(reply["content"][0]["type"], "text");
    assert!(
        text.contains("Rollover floor stays at five percent"),
        "{text}"
    );
    assert!(!text.contains("another repo"), "project filter: {text}");
    assert!(
        !text.contains("hidden narrative"),
        "step 1 discloses no narrative"
    );
    assert_ne!(reply["isError"], true);

    let bad = mem_search(&a, json!({"continuation": "ms_forged"})).await;
    assert_eq!(bad["isError"], true);
    assert!(
        bad["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("could not continue"),
        "{bad}"
    );
}

#[tokio::test]
async fn by_file_lists_observations_for_any_path_spelling_newest_first() {
    let a = api().await;
    let resp = Client::new()
        .get(format!(
            "{}/api/memory/observations/by-file?path=C%3A%2Frepo%2Fsrc%2Flib.rs&path=src%2Flib.rs&projects={}&limit=5",
            a.base, "git%3Ah%2Fo%2Fr"
        ))
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body: Value = serde_json::from_str(&resp.text().await.unwrap()).unwrap();
    let titles: Vec<&str> = body["observations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|o| o["title"].as_str().unwrap())
        .collect();
    assert_eq!(
        titles,
        [
            "Rollover floor stays at five percent",
            "Rollover floor first draft"
        ]
    );
    assert_eq!(body["observations"][0]["created_at_epoch"], 1_000);
}

async fn by_file_status(a: &Api, query: &str) -> StatusCode {
    Client::new()
        .get(format!(
            "{}/api/memory/observations/by-file?{query}",
            a.base
        ))
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap()
        .status()
}

#[tokio::test]
async fn by_file_rejects_oversized_path_and_projects_with_400() {
    let a = api().await;
    let ok_path = "a".repeat(MAX_PATH_BYTES);
    assert_eq!(
        by_file_status(&a, &format!("path={ok_path}")).await,
        StatusCode::OK
    );
    let long_path = "a".repeat(MAX_PATH_BYTES + 1);
    assert_eq!(
        by_file_status(&a, &format!("path={long_path}")).await,
        StatusCode::BAD_REQUEST,
        "path length"
    );
    let many_paths = vec!["path=x"; MAX_PATHS + 1].join("&");
    assert_eq!(
        by_file_status(&a, &many_paths).await,
        StatusCode::BAD_REQUEST,
        "path count"
    );
    let many_projects = vec!["p"; MAX_PROJECTS + 1].join(",");
    assert_eq!(
        by_file_status(&a, &format!("path=x&projects={many_projects}")).await,
        StatusCode::BAD_REQUEST,
        "projects count"
    );
    let long_project = "p".repeat(MAX_PROJECT_BYTES + 1);
    assert_eq!(
        by_file_status(&a, &format!("path=x&projects={long_project}")).await,
        StatusCode::BAD_REQUEST,
        "project length"
    );
}

#[tokio::test]
async fn an_oversized_body_is_413() {
    let a = api().await;
    let query = "q".repeat(MAX_BODY_BYTES);
    let resp = Client::new()
        .post(format!("{}/api/memory/mem-search", a.base))
        .bearer_auth(TOKEN)
        .header("content-type", "application/json")
        .body(json!({ "query": query }).to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::PAYLOAD_TOO_LARGE);
}

fn settings(pairs: &[(&str, &str)]) -> common::config::Settings {
    let map: std::collections::HashMap<String, String> = pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    let dir = tempfile::tempdir().unwrap();
    common::config::load(&dir.path().join("config.toml"), move |k| {
        map.get(k).cloned()
    })
    .unwrap()
}

#[test]
fn an_empty_port_setting_binds_an_os_picked_port() {
    let listener = bind_listener(&settings(&[])).unwrap();
    let addr = listener.local_addr().unwrap();
    assert!(addr.ip().is_unspecified(), "binds 0.0.0.0 for LAN: {addr}");
    let port = addr.port();
    assert_ne!(port, 0);
    assert_ne!(
        port, 8766,
        "empty setting = OS-picked port, not the old default"
    );
}

#[test]
fn a_busy_set_port_is_a_bind_error_not_an_os_picked_port() {
    let busy = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let busy_port = busy.local_addr().unwrap().port().to_string();
    let bound = bind_listener(&settings(&[("SAENGHARNESS_LOUNGE_PORT", &busy_port)]))
        .map(|l| l.local_addr().unwrap().port());
    assert!(
        bound.is_err(),
        "busy port {busy_port} fell back to {bound:?}"
    );
}

#[test]
fn a_busy_port_fails_the_start_and_an_empty_one_publishes_the_bound_port() {
    // Only test in this binary that calls `start` (the endpoint is a process-global OnceLock).
    let busy = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let busy_port = busy.local_addr().unwrap().port().to_string();
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("saengharness.db");
    let err = match start(&settings(&[("SAENGHARNESS_LOUNGE_PORT", &busy_port)]), &db) {
        Err(err) => err,
        Ok(_) => panic!("a busy set port must fail the start, never fall back"),
    };
    assert!(err.to_string().contains(&busy_port), "{err}");
    assert!(endpoint().is_none(), "a failed bind publishes nothing");
    let boot = start(&settings(&[]), &db).expect("empty port binds");
    assert!(boot.is_some());
    let url = &endpoint().expect("endpoint published").url;
    let port: u16 = url.rsplit(':').next().unwrap().parse().unwrap();
    assert_ne!(port, 0);
    std::net::TcpStream::connect(("127.0.0.1", port)).expect("endpoint port is the bound one");
}

#[test]
fn tokens_are_fresh_64_hex_chars() {
    let (a, b) = (new_token(), new_token());
    assert_eq!(a.len(), 64);
    assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
    assert_ne!(a, b);
}
