//! LAN access to the web server (docs/web-routes.md#lan). The server binds `0.0.0.0`; [`layer`]
//! wraps every route: a loopback peer passes untouched, any other peer is refused on
//! [`LOOPBACK_ONLY`] paths (403), must present a credential when one is configured — the HTTP
//! Basic `[saengharness] lan_password` or the Bearer `[saengharness] api_secret` (401 +
//! `WWW-Authenticate`) — and is marked [`LanPeer`] so [`host_ok`] accepts its IP-literal Host.

use std::net::SocketAddr;
use std::sync::Arc;

use axum::Router;
use axum::extract::connect_info::MockConnectInfo;
use axum::extract::{ConnectInfo, Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use base64::Engine;
use common::config::keys::{self, StrKey};
use subtle::ConstantTimeEq;

pub const PASSWORD_KEY: StrKey = keys::SAENGHARNESS_LAN_PASSWORD;
/// `[saengharness] api_secret`: the Bearer a non-loopback caller may present instead of the Basic
/// password, so an OpenAI-compatible client (no Basic support) reaches the provider routes.
pub const SECRET_KEY: StrKey = keys::SAENGHARNESS_API_SECRET;
/// Path prefixes a LAN peer never reaches: the Claude subscription proxy, the memory API and the
/// keeper API (its only client is the backend child on this machine, `SAENGHARNESS_KEEP_URL`).
pub const LOOPBACK_ONLY: [&str; 3] = ["/v1", "/api/memory", "/api/keep"];

/// Request extension: a non-loopback peer that passed [`layer`].
#[derive(Clone, Copy, Debug)]
pub struct LanPeer;

/// The credentials a LAN peer may present. Either empty = that scheme is not offered; both empty
/// = LAN peers are not asked at all.
#[derive(Debug, Default)]
struct Gate {
    password: String,
    secret: String,
}

/// `router` behind the LAN gate.
pub fn layer(router: Router, password: String, secret: String) -> Router {
    router.layer(middleware::from_fn_with_state(
        Arc::new(Gate { password, secret }),
        check,
    ))
}

async fn check(State(gate): State<Arc<Gate>>, mut req: Request, next: Next) -> Response {
    // No ConnectInfo = unknown peer: treated as LAN (fail closed). MockConnectInfo = tests.
    let ext = req.extensions();
    let peer = ext
        .get::<ConnectInfo<SocketAddr>>()
        .map(|c| c.0.ip())
        .or_else(|| ext.get::<MockConnectInfo<SocketAddr>>().map(|m| m.0.ip()));
    if peer.is_some_and(|ip| ip.is_loopback()) {
        return next.run(req).await;
    }
    let path = req.uri().path();
    let loopback_only = LOOPBACK_ONLY.iter().any(|p| {
        path == *p
            || path
                .strip_prefix(p)
                .is_some_and(|rest| rest.starts_with('/'))
    });
    if loopback_only {
        tracing::warn!(path, ?peer, reason = "loopback only", "lan: rejected");
        return StatusCode::FORBIDDEN.into_response();
    }
    let guarded = !gate.password.is_empty() || !gate.secret.is_empty();
    if guarded && !allowed(req.headers(), &gate) {
        let scheme = if gate.password.is_empty() {
            "bearer"
        } else {
            "password"
        };
        tracing::warn!(path, ?peer, reason = scheme, "lan: rejected");
        let mut response = StatusCode::UNAUTHORIZED.into_response();
        response.headers_mut().insert(
            header::WWW_AUTHENTICATE,
            header::HeaderValue::from_static("Basic realm=\"Saengharness\", charset=\"UTF-8\""),
        );
        return response;
    }
    req.extensions_mut().insert(LanPeer);
    next.run(req).await
}

/// `Authorization: Basic base64(user:password)` or `Authorization: Bearer <api_secret>`; the Basic
/// user name is ignored, and an empty configured value never matches.
fn allowed(headers: &HeaderMap, gate: &Gate) -> bool {
    (!gate.password.is_empty() && basic_ok(headers, &gate.password))
        || (!gate.secret.is_empty() && bearer_ok(headers, &gate.secret))
}

fn basic_ok(headers: &HeaderMap, password: &str) -> bool {
    let given = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|a| a.strip_prefix("Basic "))
        .and_then(|b| {
            base64::engine::general_purpose::STANDARD
                .decode(b.trim())
                .ok()
        })
        .and_then(|raw| String::from_utf8(raw).ok());
    let given = given
        .as_deref()
        .and_then(|pair| pair.split_once(':'))
        .map_or("", |(_, pass)| pass);
    bool::from(given.as_bytes().ct_eq(password.as_bytes()))
}

fn bearer_ok(headers: &HeaderMap, secret: &str) -> bool {
    let given = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|a| a.strip_prefix("Bearer "))
        .unwrap_or("")
        .trim();
    bool::from(given.as_bytes().ct_eq(secret.as_bytes()))
}

/// Host (or Origin minus `http://`) the route guards accept: `127.0.0.1:<port>` or
/// `localhost:<port>`, and for a [`LanPeer`] any IP literal on `port` (a DNS name could be a
/// rebinding attack; an IP literal cannot).
pub fn host_ok(req: &Request, host: &str, port: u16) -> bool {
    if loopback_host(host, port) {
        return true;
    }
    req.extensions().get::<LanPeer>().is_some()
        && host
            .parse::<SocketAddr>()
            .is_ok_and(|addr| addr.port() == port)
}

/// `127.0.0.1:<port>` or `localhost:<port>`.
pub fn loopback_host(host: &str, port: u16) -> bool {
    host == format!("127.0.0.1:{port}") || host == format!("localhost:{port}")
}

/// The Host rule of one API proxy route set ([`loopback_guard`]).
#[derive(Debug, Clone, Copy)]
pub struct ProxyGuard {
    pub port: u16,
    /// `true` = also a [`LanPeer`]'s IP literal ([`host_ok`]); `false` = loopback names only.
    pub lan: bool,
    /// The 403 body's message (`host or origin`; cc-api's own `loopback only`).
    pub message: &'static str,
    /// Names the proxy in the rejection log.
    pub op: &'static str,
}

/// The API proxies' Host guard (DNS rebinding): a Host outside [`ProxyGuard`]'s rule gets 403
/// `{"error": {"message", "type": "forbidden"}}`. A missing or non-UTF-8 Host is refused.
pub async fn loopback_guard(State(guard): State<ProxyGuard>, req: Request, next: Next) -> Response {
    let host = req
        .headers()
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("");
    let ok = if guard.lan {
        host_ok(&req, host, guard.port)
    } else {
        loopback_host(host, guard.port)
    };
    if !ok {
        tracing::warn!(
            op = guard.op,
            host,
            port = guard.port,
            lan = guard.lan,
            path = req.uri().path(),
            "api-proxy: refused an unknown host"
        );
        return crate::api_proxy::error_body(StatusCode::FORBIDDEN, guard.message, "forbidden");
    }
    next.run(req).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::routing::get;

    /// The provider routes behind [`layer`], with the peer faked as `peer`: served without real
    /// ConnectInfo, so the gate reads [`MockConnectInfo`].
    fn with_gate(password: &str, secret: &str, peer: [u8; 4]) -> Router {
        let routes = Router::new()
            .route("/provider/v1/models", get(|| async { "models" }))
            .route("/v1/chat/completions", get(|| async { "cc" }));
        layer(routes, password.to_owned(), secret.to_owned())
            .layer(MockConnectInfo(SocketAddr::from((peer, 4321))))
    }

    async fn status(
        password: &str,
        secret: &str,
        peer: [u8; 4],
        path: &str,
        authorization: Option<&str>,
    ) -> u16 {
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let app = with_gate(password, secret, peer);
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let mut request = reqwest::Client::new()
            .get(format!("http://127.0.0.1:{port}{path}"))
            .header(header::HOST, format!("192.168.1.50:{port}"));
        if let Some(value) = authorization {
            request = request.header(header::AUTHORIZATION, value);
        }
        request.send().await.expect("request").status().as_u16()
    }

    #[tokio::test]
    async fn a_loopback_peer_needs_no_credential() {
        assert_eq!(
            status("pw", "sec", [127, 0, 0, 1], "/provider/v1/models", None).await,
            200
        );
    }

    #[tokio::test]
    async fn a_lan_peer_reaches_a_provider_route_with_the_bearer_secret() {
        assert_eq!(
            status(
                "pw",
                "sec",
                [192, 168, 1, 50],
                "/provider/v1/models",
                Some("Bearer sec")
            )
            .await,
            200
        );
    }

    #[tokio::test]
    async fn a_lan_peer_reaches_a_provider_route_with_the_basic_password() {
        let base64 = base64::engine::general_purpose::STANDARD.encode("any:pw");
        assert_eq!(
            status(
                "pw",
                "sec",
                [192, 168, 1, 50],
                "/provider/v1/models",
                Some(&format!("Basic {base64}"))
            )
            .await,
            200
        );
    }

    #[tokio::test]
    async fn a_lan_peer_without_or_with_a_wrong_credential_is_refused() {
        assert_eq!(
            status("pw", "sec", [192, 168, 1, 50], "/provider/v1/models", None).await,
            401
        );
        assert_eq!(
            status(
                "pw",
                "sec",
                [192, 168, 1, 50],
                "/provider/v1/models",
                Some("Bearer nope")
            )
            .await,
            401
        );
    }

    #[tokio::test]
    async fn no_configured_credential_leaves_lan_peers_unasked() {
        assert_eq!(
            status("", "", [192, 168, 1, 50], "/provider/v1/models", None).await,
            200
        );
    }

    #[tokio::test]
    async fn a_loopback_only_path_stays_closed_to_a_lan_peer_even_with_the_secret() {
        assert_eq!(
            status(
                "pw",
                "sec",
                [192, 168, 1, 50],
                "/v1/chat/completions",
                Some("Bearer sec")
            )
            .await,
            403
        );
    }

    fn request_marked(lan_peer: bool) -> Request {
        let mut req = Request::builder()
            .uri("/x")
            .body(axum::body::Body::empty())
            .expect("request");
        if lan_peer {
            req.extensions_mut().insert(LanPeer);
        }
        req
    }

    #[test]
    fn host_ok_accepts_an_ip_literal_only_for_a_lan_peer() {
        let loopback = request_marked(false);
        assert!(host_ok(&loopback, "127.0.0.1:8766", 8766));
        assert!(host_ok(&loopback, "localhost:8766", 8766));
        assert!(!host_ok(&loopback, "192.168.1.101:8766", 8766));
        let lan = request_marked(true);
        assert!(host_ok(&lan, "192.168.1.101:8766", 8766));
        assert!(!host_ok(&lan, "evil.example:8766", 8766));
        assert!(!host_ok(&lan, "192.168.1.101:9999", 8766));
    }

    /// `loopback_guard` on port 8766 in front of a route served for real; `lan_peer` marks the
    /// request as the LAN gate does. `host` replaces the Host header.
    async fn guarded(lan: bool, lan_peer: bool, host: &str) -> (u16, String) {
        let guard = ProxyGuard {
            port: 8766,
            lan,
            message: "host or origin",
            op: "test",
        };
        let mark = middleware::from_fn(move |mut req: Request, next: Next| async move {
            if lan_peer {
                req.extensions_mut().insert(LanPeer);
            }
            next.run(req).await
        });
        let app = Router::new()
            .route("/x", get(|| async { "ok" }))
            .layer(middleware::from_fn_with_state(guard, loopback_guard))
            .layer(mark);
        let base = crate::api_proxy::testkit::serve(app).await;
        let response = reqwest::Client::new()
            .get(format!("{base}/x"))
            .header(header::HOST, host)
            .send()
            .await
            .unwrap();
        (response.status().as_u16(), response.text().await.unwrap())
    }

    #[tokio::test]
    async fn loopback_guard_accepts_loopback_names_and_a_lan_ip_only_when_lan() {
        assert_eq!(guarded(false, false, "127.0.0.1:8766").await.0, 200);
        assert_eq!(guarded(false, false, "localhost:8766").await.0, 200);
        assert_eq!(guarded(true, true, "192.168.1.101:8766").await.0, 200);
        let (status, body) = guarded(false, true, "192.168.1.101:8766").await;
        assert_eq!(status, 403, "a loopback-only guard ignores the LAN mark");
        assert_eq!(
            body,
            r#"{"error":{"message":"host or origin","type":"forbidden"}}"#
        );
        assert_eq!(guarded(true, false, "192.168.1.101:8766").await.0, 403);
        assert_eq!(guarded(true, true, "evil.example:8766").await.0, 403);
        assert_eq!(guarded(false, false, "127.0.0.1:9999").await.0, 403);
        assert_eq!(guarded(false, false, "").await.0, 403, "empty Host");
    }
}
