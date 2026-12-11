//! Provider auth notice (docs/designs/llm-auth-expired.md D3, D5): one main post per provider
//! until a key is saved, the turn reply names the provider, a probe 401 raises.

use std::sync::{Arc, Mutex};

use axum::Router;
use axum::http::StatusCode;
use axum::routing::get;
use bot::auth_alert::{AUTH_MARK, AuthAlert, reply};
use serde_json::json;

fn alert() -> (AuthAlert, Arc<Mutex<Vec<String>>>) {
    let posts = Arc::new(Mutex::new(Vec::new()));
    let sink = posts.clone();
    let alert = AuthAlert::default();
    alert.set_poster(Box::new(move |text| sink.lock().unwrap().push(text)));
    (alert, posts)
}

#[test]
fn auth_two_raises_post_once_and_clear_rearms() {
    let (alert, posts) = alert();
    assert!(alert.is_clear("opencode_go"));
    assert!(alert.raise("opencode_go", "turn"));
    assert!(!alert.raise("opencode_go", "probe"));
    assert_eq!(posts.lock().unwrap().len(), 1);
    assert!(!alert.is_clear("opencode_go"));
    assert!(alert.is_clear("other"), "per provider");
    alert.clear("opencode_go");
    assert!(alert.is_clear("opencode_go"));
    assert!(alert.raise("opencode_go", "turn"));
    assert_eq!(posts.lock().unwrap().len(), 2);
}

#[test]
fn auth_reply_names_the_provider_and_starts_with_the_mark() {
    let text = reply("opencode_go");
    assert!(text.starts_with(AUTH_MARK), "{text}");
    assert!(text.contains("opencode_go"), "{text}");
    assert!(text.contains("!key opencode_go"), "{text}");
}

#[test]
fn auth_result_kind_reads_the_run_result_line() {
    let out = [
        json!({"type": "text", "text": "x"}),
        json!({"type": "run_result", "output": {"type": "error", "message": "m", "kind": "auth"}}),
    ]
    .map(|v| v.to_string())
    .join("\n");
    assert_eq!(bot::harness::result_kind(&out).as_deref(), Some("auth"));
    let plain = json!({"type": "run_result", "output": {"type": "error", "message": "m"}});
    assert_eq!(bot::harness::result_kind(&plain.to_string()), None);
}

#[tokio::test]
async fn auth_probe_401_raises_the_opencode_alert() {
    let app = Router::new().route("/usage", get(|| async { StatusCode::UNAUTHORIZED }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/usage", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let global = bot::auth_alert::global();
    global.clear("opencode_go");
    assert!(bot::opencode_usage::fetch(&url, "k").await.is_none());
    assert!(!global.is_clear("opencode_go"));
    global.clear("opencode_go");
}
