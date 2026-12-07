//! `lan::layer`: loopback peers pass untouched, LAN peers need `lan_password` (HTTP Basic) and an
//! IP-literal Host, and never reach `/v1/*`, `/api/memory/*` or `/api/keep/*`. Peers faked with `MockConnectInfo`.

use std::net::SocketAddr;

use axum::Router;
use axum::extract::Request;
use axum::extract::connect_info::MockConnectInfo;
use axum::middleware::{self, Next};
use axum::routing::get;
use base64::Engine;
use reqwest::StatusCode;

const LAN_PEER: &str = "192.168.1.5:50000";
const LOOPBACK_PEER: &str = "127.0.0.1:50000";

/// Serves `/x`, `/v1/models`, `/api/memory/x` and `/api/keep/list` behind `local_check` and `lan::layer`, as if
/// every request came from `peer`. Returns the port.
async fn serve(peer: &str, password: &str, secret: &str) -> u16 {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let guard = move |req: Request, next: Next| async move {
        match bot::kanban_api::local_check(&req, port, "") {
            Ok(()) => next.run(req).await,
            Err((_, response)) => response,
        }
    };
    let routes = Router::new()
        .route("/x", get(|| async { "ok" }))
        .route("/v1/models", get(|| async { "models" }))
        .route("/api/memory/x", get(|| async { "memory" }))
        .route("/api/keep/list", get(|| async { "keep" }))
        .layer(middleware::from_fn(guard));
    let app = bot::lan::layer(routes, password.to_owned(), secret.to_owned())
        .layer(MockConnectInfo(peer.parse::<SocketAddr>().unwrap()));
    tokio::spawn(async move { axum::serve(listener, app).await });
    port
}

/// GET `path` with this `host` header and, when given, `auth` (`user:pass`) as HTTP Basic.
async fn get_as(port: u16, path: &str, host: &str, auth: Option<&str>) -> reqwest::Response {
    let mut req = reqwest::Client::new()
        .get(format!("http://127.0.0.1:{port}{path}"))
        .header("host", host);
    if let Some(auth) = auth {
        let basic = base64::engine::general_purpose::STANDARD.encode(auth);
        req = req.header("authorization", format!("Basic {basic}"));
    }
    req.send().await.unwrap()
}

#[tokio::test]
async fn a_lan_peer_needs_the_password_when_one_is_set() {
    let port = serve(LAN_PEER, "pw", "").await;
    let host = format!("192.168.1.10:{port}");
    let none = get_as(port, "/x", &host, None).await;
    assert_eq!(none.status(), StatusCode::UNAUTHORIZED);
    let challenge = none.headers()["www-authenticate"].to_str().unwrap();
    assert!(challenge.starts_with("Basic "), "{challenge:?}");
    let wrong = get_as(port, "/x", &host, Some("owner:nope")).await;
    assert_eq!(wrong.status(), StatusCode::UNAUTHORIZED);
    let right = get_as(port, "/x", &host, Some("anyone:pw")).await;
    assert_eq!(right.status(), StatusCode::OK);
}

#[tokio::test]
async fn an_empty_password_lets_a_lan_peer_in_without_asking() {
    let port = serve(LAN_PEER, "", "").await;
    let r = get_as(port, "/x", &format!("192.168.1.10:{port}"), None).await;
    assert_eq!(r.status(), StatusCode::OK);
}

#[tokio::test]
async fn a_lan_peer_never_reaches_cc_api_memory_or_keep_even_with_the_password() {
    let port = serve(LAN_PEER, "pw", "").await;
    let host = format!("192.168.1.10:{port}");
    for path in ["/v1/models", "/api/memory/x", "/api/keep/list"] {
        let r = get_as(port, path, &host, Some("u:pw")).await;
        assert_eq!(r.status(), StatusCode::FORBIDDEN, "{path}");
    }
}

#[tokio::test]
async fn a_lan_peer_with_a_dns_name_host_is_refused() {
    // DNS rebinding needs a name; an IP-literal Host defeats it.
    let port = serve(LAN_PEER, "pw", "").await;
    let r = get_as(port, "/x", &format!("evil.example:{port}"), Some("u:pw")).await;
    assert_eq!(r.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn a_loopback_peer_needs_no_password_and_keeps_the_loopback_host_rule() {
    let port = serve(LOOPBACK_PEER, "pw", "").await;
    for path in ["/x", "/v1/models", "/api/memory/x", "/api/keep/list"] {
        let r = get_as(port, path, &format!("127.0.0.1:{port}"), None).await;
        assert_eq!(r.status(), StatusCode::OK, "{path}");
    }
    let r = get_as(port, "/x", &format!("192.168.1.10:{port}"), None).await;
    assert_eq!(r.status(), StatusCode::FORBIDDEN);
}

/// GET `path` with this `host` header and the Bearer `secret`.
async fn get_bearer(port: u16, path: &str, host: &str, secret: &str) -> reqwest::Response {
    reqwest::Client::new()
        .get(format!("http://127.0.0.1:{port}{path}"))
        .header("host", host)
        .header("authorization", format!("Bearer {secret}"))
        .send()
        .await
        .unwrap()
}

#[tokio::test]
async fn a_lan_peer_reaches_a_provider_route_with_the_bearer_secret() {
    // An OpenAI-compatible client sends `Authorization: Bearer`, never Basic: the api_secret
    // stands in for the password on the provider routes (owner 2026-11-21).
    let port = serve(LAN_PEER, "pw", "sec").await;
    let host = format!("192.168.1.10:{port}");
    let ok = get_bearer(port, "/x", &host, "sec").await;
    assert_eq!(ok.status(), StatusCode::OK);
    let wrong = get_bearer(port, "/x", &host, "nope").await;
    assert_eq!(wrong.status(), StatusCode::UNAUTHORIZED);
    let memory = get_bearer(port, "/api/memory/x", &host, "sec").await;
    assert_eq!(
        memory.status(),
        StatusCode::FORBIDDEN,
        "a bearer does not open a loopback-only path"
    );
}
