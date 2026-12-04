//! OpenAI-compatible front end for the OpenCode Go gateway (docs/opencode-api.md).
//!
//! `POST /opencode/v1/chat/completions` and `GET /opencode/v1/models` on the memory-API socket:
//! the chat body is forwarded **unchanged** to `[provider_opencode_go] base_url` with that
//! provider's key and the client identity the gateway demands (`crate::opencode_go`), and the
//! answer comes back as it arrived (streaming SSE or one JSON body). No translation step exists
//! because the gateway already speaks OpenAI — the identity headers are the whole difference.
//!
//! A caller outside loopback reaches these routes with `Authorization: Bearer
//! <[saengharness] api_secret>` ([`crate::lan`]); the routes themselves accept any Host the LAN gate
//! admitted ([`crate::lan::host_ok`]). Off by default (`[saengharness] opencode_api`).

use std::sync::Arc;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use common::config::Settings;
use common::config::keys;
use serde_json::{Value, json};

/// The provider this front end serves (`[provider_opencode_go]`).
pub const PROVIDER: &str = "opencode_go";
/// How long the answer's first byte may take (the stream then ends on its own idle).
pub const UPSTREAM_IDLE: std::time::Duration = std::time::Duration::from_secs(300);
/// Seed of the identity headers: every external caller shares one OpenCode session, so the
/// gateway's prompt-cache affinity holds across calls. A caller cannot choose its own id.
pub const SESSION_SEED: &str = "saengharness-opencode-api";

/// `[saengharness] opencode_api`.
pub struct Config {
    pub enabled: bool,
}

impl Config {
    pub fn from_settings(settings: &Settings) -> Self {
        Self {
            enabled: settings.bool(keys::SAENGHARNESS_OPENCODE_API),
        }
    }
}

pub struct Api {
    port: u16,
    base_url: String,
    api_key: String,
    http: reqwest::Client,
    /// [`UPSTREAM_IDLE`]; tests shorten it.
    idle: std::time::Duration,
}

impl Api {
    pub fn new(port: u16, base_url: String, api_key: String, http: reqwest::Client) -> Self {
        Self {
            port,
            base_url: base_url.trim().trim_end_matches('/').to_owned(),
            api_key: api_key.trim().to_owned(),
            http,
            idle: UPSTREAM_IDLE,
        }
    }

    #[cfg(test)]
    fn with_idle(mut self, idle: std::time::Duration) -> Self {
        self.idle = idle;
        self
    }
}

/// Accepts the Host the LAN gate admitted: loopback, or an IP literal on `port` for a LAN peer
/// (docs/web-routes.md#lan, [`crate::lan::loopback_guard`]). The credential itself is checked
/// once, by [`crate::lan::layer`].
pub fn routes(api: Arc<Api>) -> Router {
    let guard = crate::lan::ProxyGuard {
        port: api.port,
        lan: true,
        message: "host or origin",
        op: "opencode_api.guard",
    };
    let router = Router::new()
        .route("/opencode/v1/chat/completions", post(chat))
        .route("/opencode/v1/models", get(models));
    crate::api_proxy::guarded(router, guard).with_state(api)
}

use crate::api_proxy::error_body;

/// `GET /opencode/v1/models`: the taxonomy's Go models, in the names every renderer shows.
async fn models() -> Response {
    let data: Vec<Value> = crate::backend_taxonomy::ANVIL_PROVIDERS
        .iter()
        .filter(|provider| provider.key == PROVIDER)
        .flat_map(|provider| provider.models.iter())
        .map(|model| {
            json!({
                "id": model.id,
                "object": "model",
                "owned_by": "opencode",
                "name": model.display,
            })
        })
        .collect();
    axum::Json(json!({"object": "list", "data": data})).into_response()
}

/// The body's `model` (required by the OpenAI shape) and its `stream` flag; `Err` = the 400 text.
fn prepare(body: &[u8]) -> Result<(String, bool), String> {
    let openai: Value = serde_json::from_slice(body).map_err(|err| format!("body: {err}"))?;
    let model = openai["model"]
        .as_str()
        .map(str::to_owned)
        .filter(|model| !model.trim().is_empty())
        .ok_or_else(|| "body: model is required".to_string())?;
    Ok((model, openai["stream"].as_bool().unwrap_or(false)))
}

/// The identity headers of the gateway, `(name, value)` pairs. Unconditional: these routes exist
/// only for the Go gateway, so the headers ride every call, whatever host the operator pointed
/// `[provider_opencode_go] base_url` at (a relay in front of it ignores them).
fn identity() -> Vec<(String, String)> {
    match serde_json::from_str::<Value>(&crate::opencode_go::headers_json(SESSION_SEED)) {
        // silent-ok: a shape this crate minted itself; an unreadable one only drops the headers
        Ok(Value::Object(map)) => map
            .into_iter()
            .filter_map(|(name, value)| Some((name, value.as_str()?.to_owned())))
            .collect(),
        _ => Vec::new(),
    }
}

async fn chat(State(api): State<Arc<Api>>, body: Bytes) -> Response {
    let (model, stream) = match prepare(&body) {
        Ok(prepared) => prepared,
        Err(reason) => return error_body(StatusCode::BAD_REQUEST, reason, "invalid_request_error"),
    };
    if api.api_key.is_empty() {
        tracing::warn!(
            op = "opencode_api.chat",
            model = %model,
            "opencode-api: no [provider_opencode_go] api_key"
        );
        return error_body(
            StatusCode::BAD_REQUEST,
            "[provider_opencode_go] api_key is empty",
            "invalid_request_error",
        );
    }
    let url = format!("{}/chat/completions", api.base_url);
    let identity = identity();
    let mut request = api
        .http
        .post(&url)
        .header(header::AUTHORIZATION, format!("Bearer {}", api.api_key))
        .header(header::CONTENT_TYPE, "application/json")
        .body(body.to_vec());
    if !stream {
        request = request.timeout(crate::cc_api::NONSTREAM_TIMEOUT);
    }
    for (name, value) in &identity {
        request = request.header(name, value);
    }
    let started = std::time::Instant::now();
    let sent = match tokio::time::timeout(api.idle, request.send()).await {
        Ok(sent) => sent,
        // silent-ok: the elapsed timer becomes the 504 the caller gets
        Err(_) => {
            tracing::warn!(
                op = "opencode_api.chat",
                model = %model,
                url = %url,
                idle_s = api.idle.as_secs(),
                "opencode-api: upstream sent no headers in time"
            );
            return error_body(
                StatusCode::GATEWAY_TIMEOUT,
                format!("upstream: no answer headers for {} s", api.idle.as_secs()),
                "upstream_error",
            );
        }
    };
    let response = match sent {
        Ok(response) => response,
        Err(err) => {
            tracing::warn!(
                op = "opencode_api.chat",
                model = %model,
                url = %url,
                error = %err,
                "opencode-api: upstream unreachable"
            );
            return error_body(
                StatusCode::BAD_GATEWAY,
                format!("upstream: {err}"),
                "upstream_error",
            );
        }
    };
    let status = response.status();
    if !status.is_success() {
        let retry_after = response.headers().get(header::RETRY_AFTER).cloned();
        let text = response.text().await.unwrap_or_else(|err| {
            tracing::warn!(op = "opencode_api.chat", error = %err, "opencode-api: error body unreadable");
            String::new()
        });
        let message: String = text.chars().take(2000).collect();
        tracing::warn!(
            op = "opencode_api.chat",
            model = %model,
            status = status.as_u16(),
            headers = identity.len(),
            ms = started.elapsed().as_millis() as u64,
            "opencode-api: upstream refused the turn"
        );
        let mut reply = error_body(
            StatusCode::from_u16(status.as_u16()).unwrap_or(StatusCode::BAD_GATEWAY),
            message,
            "api_error",
        );
        if let Some(value) = retry_after {
            reply.headers_mut().insert(header::RETRY_AFTER, value);
        }
        return reply;
    }
    tracing::info!(
        op = "opencode_api.chat",
        model = %model,
        stream,
        identity_headers = identity.len(),
        ms = started.elapsed().as_millis() as u64,
        "opencode-api: turn opened"
    );
    if !stream {
        return match response.bytes().await {
            Ok(bytes) => Response::builder()
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(bytes))
                .unwrap_or_else(|_| {
                    error_body(StatusCode::BAD_GATEWAY, "response body", "api_error")
                }),
            Err(err) => error_body(
                StatusCode::BAD_GATEWAY,
                format!("upstream body: {err}"),
                "upstream_error",
            ),
        };
    }
    crate::api_proxy::relay_sse(
        response.bytes_stream(),
        api.idle,
        "opencode_api.chat",
        crate::api_proxy::relay::Passthrough,
        StatusCode::BAD_GATEWAY,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// What the stub upstream saw.
    #[derive(Default)]
    struct Seen {
        authorization: Mutex<String>,
        session: Mutex<String>,
        body: Mutex<Value>,
    }

    /// A stub gateway on `127.0.0.1`: `/v1/chat/completions` records the request and answers a
    /// canned SSE stream, `/v1/models` is never called (the route serves the taxonomy).
    async fn stub() -> (u16, Arc<Seen>) {
        let seen = Arc::new(Seen::default());
        let app = Router::new()
            .route(
                "/v1/chat/completions",
                post(
                    |State(state): State<Arc<Seen>>, headers: axum::http::HeaderMap, body: Bytes| async move {
                        // silent-ok: a test stub; an unparsable body is asserted below
                        let _ = state.authorization.lock().map(|mut slot| {
                            *slot = headers
                                .get(header::AUTHORIZATION)
                                .and_then(|v| v.to_str().ok())
                                .unwrap_or("")
                                .to_owned();
                        });
                        let _ = state.session.lock().map(|mut slot| {
                            *slot = headers
                                .get("x-opencode-session")
                                .and_then(|v| v.to_str().ok())
                                .unwrap_or("")
                                .to_owned();
                        });
                        let _ = state.body.lock().map(|mut slot| {
                            *slot = serde_json::from_slice(&body).unwrap_or(Value::Null);
                        });
                        Response::builder()
                            .header(header::CONTENT_TYPE, "text/event-stream")
                            .body(Body::from(
                                "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\ndata: [DONE]\n\n",
                            ))
                            .expect("stub body")
                    },
                ),
            )
            .with_state(seen.clone());
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .expect("bind");
        let port = listener.local_addr().expect("addr").port();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (port, seen)
    }

    /// Our own routes on a port, with an idle short enough for tests.
    async fn serve(upstream: u16, api_key: &str) -> u16 {
        let api = Api::new(
            0,
            format!("http://127.0.0.1:{upstream}/v1"),
            api_key.to_owned(),
            reqwest::Client::new(),
        );
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let api = Arc::new(Api { port, ..api }.with_idle(std::time::Duration::from_secs(5)));
        let app = routes(api);
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        port
    }

    #[tokio::test]
    async fn chat_forwards_the_body_with_the_gateway_identity() {
        let (upstream, seen) = stub().await;
        let port = serve(upstream, "sk-test").await;
        let body = json!({
            "model": "deepseek-v4.1-flash",
            "stream": true,
            "messages": [{"role": "user", "content": "ping"}],
            "tools": [{"type": "function", "function": {"name": "lookup"}}]
        });
        let response = reqwest::Client::new()
            .post(format!(
                "http://127.0.0.1:{port}/opencode/v1/chat/completions"
            ))
            .header(header::HOST, format!("127.0.0.1:{port}"))
            .json(&body)
            .send()
            .await
            .expect("request");
        assert_eq!(response.status().as_u16(), 200);
        assert_eq!(
            response
                .headers()
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok()),
            Some("text/event-stream")
        );
        let text = response.text().await.expect("body");
        assert!(
            text.contains("data: [DONE]"),
            "the stream is passed through: {text}"
        );
        assert_eq!(
            seen.authorization.lock().expect("lock").as_str(),
            "Bearer sk-test"
        );
        assert!(
            seen.session.lock().expect("lock").starts_with("ses_"),
            "the gateway identity header is minted"
        );
        assert_eq!(
            seen.body.lock().expect("lock").clone(),
            body,
            "the body is not rewritten"
        );
    }

    #[tokio::test]
    async fn chat_refuses_locally_without_a_provider_key() {
        let (upstream, _seen) = stub().await;
        let port = serve(upstream, "").await;
        let response = reqwest::Client::new()
            .post(format!(
                "http://127.0.0.1:{port}/opencode/v1/chat/completions"
            ))
            .header(header::HOST, format!("127.0.0.1:{port}"))
            .json(&json!({"model": "deepseek-v4.1-flash", "messages": []}))
            .send()
            .await
            .expect("request");
        assert_eq!(response.status().as_u16(), 400);
        assert!(
            response
                .text()
                .await
                .expect("body")
                .contains("api_key is empty")
        );
    }

    #[tokio::test]
    async fn chat_rejects_a_body_without_a_model() {
        let (upstream, _seen) = stub().await;
        let port = serve(upstream, "sk-test").await;
        let response = reqwest::Client::new()
            .post(format!(
                "http://127.0.0.1:{port}/opencode/v1/chat/completions"
            ))
            .header(header::HOST, format!("127.0.0.1:{port}"))
            .json(&json!({"messages": []}))
            .send()
            .await
            .expect("request");
        assert_eq!(response.status().as_u16(), 400);
    }

    #[tokio::test]
    async fn models_lists_every_go_model() {
        let (upstream, _seen) = stub().await;
        let port = serve(upstream, "sk-test").await;
        let body: Value = reqwest::Client::new()
            .get(format!("http://127.0.0.1:{port}/opencode/v1/models"))
            .header(header::HOST, format!("127.0.0.1:{port}"))
            .send()
            .await
            .expect("request")
            .json()
            .await
            .expect("json");
        let ids: Vec<&str> = body["data"]
            .as_array()
            .expect("data")
            .iter()
            .filter_map(|model| model["id"].as_str())
            .collect();
        assert!(ids.contains(&"deepseek-v4.1-flash"), "{ids:?}");
        assert_eq!(body["object"], "list");
    }

    #[tokio::test]
    async fn an_unknown_host_is_refused() {
        let (upstream, _seen) = stub().await;
        let port = serve(upstream, "sk-test").await;
        let response = reqwest::Client::new()
            .get(format!("http://127.0.0.1:{port}/opencode/v1/models"))
            .header(header::HOST, "evil.example")
            .send()
            .await
            .expect("request");
        assert_eq!(response.status().as_u16(), 403);
    }
}
