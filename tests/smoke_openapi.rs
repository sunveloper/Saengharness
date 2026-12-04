//! Live smoke S11.273 (owner 2026-11-25 gate A, [web-routes](../docs/web-routes.md#openapi)): the
//! real `/openapi.yaml` route behind the real LAN gate (`lan::layer`, `api_secret` set) on
//! `0.0.0.0`, reached over real sockets from loopback and from this machine's LAN address.
//! Checks: loopback gets the embedded spec byte for byte; the LAN without the bearer gets 401; the
//! LAN with `Authorization: Bearer <api_secret>` (the auth the spec documents) gets the spec, and
//! the same call reaches a route the spec describes (`GET /grok/v1/models`, no upstream call, no
//! quota) with the model ids the spec's model list promises.
//! Unverified here: a second machine (same code path: the gate reads only the peer IP) and a
//! Swagger UI rendering the file. Needs a LAN address (default route).
//! Run: `cargo test --test all smoke_openapi:: -- --ignored --nocapture`.

use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::Arc;

use serde_json::Value;

const SECRET: &str = "smoke-openapi-secret";

/// The address the default route leaves from (no packet is sent).
fn lan_ip() -> IpAddr {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).unwrap();
    socket.connect(("192.0.2.1", 80)).unwrap();
    let ip = socket.local_addr().unwrap().ip();
    assert!(
        !ip.is_loopback() && !ip.is_unspecified(),
        "no LAN address: {ip}"
    );
    ip
}

#[tokio::test]
#[ignore = "live: binds 0.0.0.0 and connects over this machine's LAN address"]
async fn the_spec_is_served_to_loopback_and_to_a_lan_peer_with_the_bearer_it_documents() {
    let dir = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind((Ipv4Addr::UNSPECIFIED, 0))
        .await
        .unwrap();
    let port = listener.local_addr().unwrap().port();
    let grok = bot::grok_api::Api::new(
        port,
        reqwest::Client::new(),
        dir.path().join("auth.json"),
        "1.0.88",
    );
    let routes = bot::web_docs::routes(port).merge(bot::grok_api::routes(Arc::new(grok)));
    let app = bot::lan::layer(routes, String::new(), SECRET.to_owned())
        .into_make_service_with_connect_info::<SocketAddr>();
    tokio::spawn(async move {
        // silent-ok: the smoke server dies with the test runtime
        let _ = axum::serve(listener, app).await;
    });
    let lan = lan_ip();
    let client = reqwest::Client::builder().no_proxy().build().unwrap();

    let local = client
        .get(format!("http://127.0.0.1:{port}/openapi.yaml"))
        .send()
        .await
        .unwrap();
    println!(
        "openapi: loopback = {} {:?}",
        local.status(),
        local.headers().get("content-type")
    );
    assert_eq!(local.status(), 200);
    let body = local.text().await.unwrap();
    assert_eq!(body, bot::web_docs::OPENAPI, "the embedded file, unchanged");
    for path in [
        "  /grok/v1/images/generations:",
        "  /grok/v1/images/edits:",
        "  /grok/v1/videos/generations:",
        "  /grok/v1/videos/{id}:",
    ] {
        assert!(body.contains(path), "spec lacks {path}");
    }
    println!(
        "openapi: {} bytes, {} paths",
        body.len(),
        body.lines().filter(|l| l.starts_with("  /")).count()
    );

    let asked = client
        .get(format!("http://{lan}:{port}/openapi.yaml"))
        .send()
        .await
        .unwrap();
    println!("openapi: {lan} no bearer = {}", asked.status());
    assert_eq!(asked.status(), 401);

    let opened = client
        .get(format!("http://{lan}:{port}/openapi.yaml"))
        .bearer_auth(SECRET)
        .send()
        .await
        .unwrap();
    println!("openapi: {lan} with bearer = {}", opened.status());
    assert_eq!(opened.status(), 200);
    assert_eq!(opened.text().await.unwrap(), body);

    let models = client
        .get(format!("http://{lan}:{port}/grok/v1/models"))
        .bearer_auth(SECRET)
        .send()
        .await
        .unwrap();
    println!(
        "openapi: {lan} /grok/v1/models with bearer = {}",
        models.status()
    );
    assert_eq!(models.status(), 200);
    let list: Value = models.json().await.unwrap();
    let ids: Vec<&str> = list["data"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|m| m["id"].as_str())
        .collect();
    println!("openapi: grok models {ids:?}");
    assert!(ids.contains(&"grok-4.7"), "{ids:?}");
    assert!(
        body.contains("grok-4.7-build-fast, grok-4.7, grok-4.6, grok-4.5"),
        "the spec's /grok/v1/models summary names the listed ids"
    );
}
