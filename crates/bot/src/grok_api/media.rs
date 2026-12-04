//! Images and videos on the Grok CLI login (owner 2026-11-25, docs/grok.md#media-routes).
//!
//! The CLI chat proxy serves xAI's media routes for a SuperGrok login (probed 2026-11-25:
//! `POST /v1/images/generations {}` = 400 `Prompt cannot be empty`, `GET /v1/videos/probe-0` =
//! 400 `Malformed request ID`). Each bot route forwards the caller's body and `Content-Type`
//! unchanged with the login's bearer + `x-grok-client-version` (the chat route's
//! [`super::with_login`]: refresh, one retry on 401); a 2xx answer comes back as is, a refusal
//! in the OpenAI error shape ([`super::refusal`]). A video is async: `POST videos/generations`
//! answers `{"request_id"}`, `GET videos/{id}` polls it.

use std::sync::Arc;

use axum::body::{Body, Bytes};
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::Response;

use super::{Api, error_body, thread_of, upstream_headers, with_login};

/// How long a status poll may take; generation calls get `cc_api::NONSTREAM_TIMEOUT`.
const POLL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);
/// Longest request id a poll forwards (xAI's are UUIDs, 36 chars).
const MAX_ID: usize = 128;

pub(super) async fn images_generations(
    State(api): State<Arc<Api>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    forward(&api, &headers, "images/generations", Some(body)).await
}

pub(super) async fn images_edits(
    State(api): State<Arc<Api>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    forward(&api, &headers, "images/edits", Some(body)).await
}

pub(super) async fn videos_generations(
    State(api): State<Arc<Api>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    forward(&api, &headers, "videos/generations", Some(body)).await
}

pub(super) async fn video(
    State(api): State<Arc<Api>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    if !safe_id(&id) {
        let shown: String = id.chars().take(40).collect();
        tracing::warn!(op = "grok_api.media", route = "videos/{id}", id = %shown, "grok-api: video id refused");
        return error_body(
            StatusCode::BAD_REQUEST,
            format!("video id must be 1-{MAX_ID} of A-Z a-z 0-9 _ -"),
            "invalid_request_error",
        );
    }
    forward(&api, &headers, &format!("videos/{id}"), None).await
}

/// A request id a poll may put in the upstream path: nothing that could leave `/v1/videos/`.
fn safe_id(id: &str) -> bool {
    (1..=MAX_ID).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// `POST <proxy>/<route>` with `body` (or `GET` without one) on the login.
async fn forward(api: &Api, headers: &HeaderMap, route: &str, body: Option<Bytes>) -> Response {
    let thread = thread_of(headers);
    let started = std::time::Instant::now();
    let url = format!("{}/{route}", api.upstream);
    let kind = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("application/json")
        .to_owned();
    let bytes = body.as_ref().map_or(0, Bytes::len);
    let build = |token: &str| {
        let mut request = match &body {
            Some(body) => api
                .http
                .post(&url)
                .timeout(crate::cc_api::NONSTREAM_TIMEOUT)
                .header(header::CONTENT_TYPE, kind.as_str())
                .body(body.clone()),
            None => api.http.get(&url).timeout(POLL_TIMEOUT),
        };
        for (name, value) in upstream_headers(token, &api.version) {
            if !name.eq_ignore_ascii_case("content-type") {
                request = request.header(name, value);
            }
        }
        request
    };
    let response = match with_login(api, "grok_api.media", route, &build).await {
        Ok(response) => response,
        Err(reply) => return *reply,
    };
    let status = response.status();
    let ms = started.elapsed().as_millis() as u64;
    if !status.is_success() {
        tracing::warn!(op = "grok_api.media", route, thread = ?thread, status = status.as_u16(), bytes, ms, "grok-api: upstream refused the media call");
        return super::refusal(response, "grok_api.media").await;
    }
    let answer_kind = response
        .headers()
        .get(header::CONTENT_TYPE)
        .cloned()
        .unwrap_or_else(|| header::HeaderValue::from_static("application/json"));
    match response.bytes().await {
        Ok(answer) => {
            tracing::info!(op = "grok_api.media", route, thread = ?thread, status = status.as_u16(), bytes, answer_bytes = answer.len(), ms, "grok-api: media call answered");
            Response::builder()
                .status(status.as_u16())
                .header(header::CONTENT_TYPE, answer_kind)
                .body(Body::from(answer))
                .unwrap_or_else(|_| {
                    error_body(StatusCode::BAD_GATEWAY, "response body", "api_error")
                })
        }
        Err(err) => {
            tracing::warn!(op = "grok_api.media", route, thread = ?thread, error = %err, "grok-api: media answer unreadable");
            error_body(
                StatusCode::BAD_GATEWAY,
                format!("upstream body: {err}"),
                "upstream_error",
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{auth_file, serve};
    use super::super::{VERSION_HEADER, token};
    use super::*;
    use axum::Router;
    use axum::http::Uri;
    use axum::response::IntoResponse;
    use axum::routing::{get, post};
    use serde_json::{Value, json};
    use std::sync::Mutex;

    /// One request the stub proxy saw.
    #[derive(Debug, Clone, Default)]
    struct Call {
        path: String,
        auth: String,
        content_types: Vec<String>,
        version: String,
        body: Vec<u8>,
    }

    /// A stub proxy + issuer. Media paths answer canned bodies; `Bearer eyJ.old` gets 401 when
    /// `reject_old`; `/v1/videos/busy` = 429 + `retry-after: 7`, `/v1/videos/old-cli` = 426.
    async fn stub(calls: Arc<Mutex<Vec<Call>>>, reject_old: bool) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let issuer = base.clone();
        let app = Router::new()
            .route(
                "/.well-known/openid-configuration",
                get(move || {
                    let issuer = issuer.clone();
                    async move { axum::Json(json!({"token_endpoint": format!("{issuer}/oauth2/token")})) }
                }),
            )
            .route(
                "/oauth2/token",
                post(|| async {
                    axum::Json(json!({"access_token": "eyJ.new", "refresh_token": "rt-new", "expires_in": 21600}))
                }),
            )
            .fallback(move |uri: Uri, headers: HeaderMap, body: Bytes| {
                let calls = calls.clone();
                async move {
                    let text = |name: &str| {
                        headers
                            .get(name)
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or_default()
                            .to_owned()
                    };
                    let call = Call {
                        path: uri.path().to_owned(),
                        auth: text("authorization"),
                        content_types: headers
                            .get_all(header::CONTENT_TYPE)
                            .iter()
                            .map(|v| v.to_str().unwrap().to_owned())
                            .collect(),
                        version: text(VERSION_HEADER),
                        body: body.to_vec(),
                    };
                    calls.lock().unwrap().push(call.clone());
                    if reject_old && call.auth == "Bearer eyJ.old" {
                        return (StatusCode::UNAUTHORIZED, "{\"error\":\"expired\"}").into_response();
                    }
                    match call.path.as_str() {
                        "/v1/images/generations" | "/v1/images/edits" => {
                            axum::Json(json!({"data": [{"url": "https://img.test/1.jpg"}]}))
                                .into_response()
                        }
                        "/v1/videos/generations" => {
                            axum::Json(json!({"request_id": "req-1"})).into_response()
                        }
                        "/v1/videos/req-1" => axum::Json(
                            json!({"status": "done", "video": {"url": "https://vid.test/1.mp4"}}),
                        )
                        .into_response(),
                        "/v1/videos/busy" => (
                            StatusCode::TOO_MANY_REQUESTS,
                            [(header::RETRY_AFTER, "7")],
                            "{\"code\":\"resource-exhausted\",\"error\":\"slow down\"}",
                        )
                            .into_response(),
                        "/v1/videos/old-cli" => {
                            (StatusCode::UPGRADE_REQUIRED, "{\"error\":\"outdated\"}")
                                .into_response()
                        }
                        _ => StatusCode::NOT_FOUND.into_response(),
                    }
                }
            });
        tokio::spawn(async move {
            // silent-ok: the stub dies with the test runtime
            let _ = axum::serve(listener, app).await;
        });
        base
    }

    /// The bot's routes on a fresh login in front of [`stub`]. `TempDir` last: it must outlive
    /// the server that reads `auth.json`.
    struct Rig {
        port: u16,
        calls: Arc<Mutex<Vec<Call>>>,
        path: std::path::PathBuf,
        dir: tempfile::TempDir,
    }

    async fn rig(reject_old: bool) -> Rig {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let base = stub(calls.clone(), reject_old).await;
        let dir = tempfile::tempdir().unwrap();
        let path = auth_file(dir.path(), &base, "2099-01-01T00:00:00Z");
        let port = serve(|port| {
            Api::new(port, reqwest::Client::new(), path.clone(), "1.0.88")
                .with_upstream(format!("{base}/v1"))
        })
        .await;
        Rig {
            port,
            calls,
            path,
            dir,
        }
    }

    fn url(port: u16, route: &str) -> String {
        format!("http://127.0.0.1:{port}/grok/v1/{route}")
    }

    async fn post_to(port: u16, route: &str, kind: &str, body: &[u8]) -> reqwest::Response {
        reqwest::Client::new()
            .post(url(port, route))
            .bearer_auth("saengharness-thread-42")
            .header(header::CONTENT_TYPE, kind)
            .body(body.to_vec())
            .send()
            .await
            .unwrap()
    }

    fn seen(rig: &Rig) -> Vec<Call> {
        rig.calls.lock().unwrap().clone()
    }

    #[tokio::test]
    async fn an_image_goes_up_on_the_login_with_the_body_untouched_and_comes_back_as_is() {
        let rig = rig(false).await;
        let body = br#"{"model":"grok-imagine-image-quality","prompt":"a red cube","n":1,"aspect_ratio":"1:1"}"#;
        let response = post_to(rig.port, "images/generations", "application/json", body).await;
        assert_eq!(response.status(), 200);
        let answer: Value = response.json().await.unwrap();
        assert_eq!(answer["data"][0]["url"], "https://img.test/1.jpg");
        let calls = seen(&rig);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].path, "/v1/images/generations");
        assert_eq!(
            calls[0].auth, "Bearer eyJ.old",
            "the login, never the caller's key"
        );
        assert_eq!(calls[0].version, "1.0.88");
        assert_eq!(calls[0].content_types, ["application/json"]);
        assert_eq!(calls[0].body, body);
    }

    #[tokio::test]
    async fn an_edit_keeps_the_callers_content_type_and_bytes() {
        let rig = rig(false).await;
        let body = b"--b\r\nContent-Disposition: form-data; name=\"prompt\"\r\n\r\nmake it blue\r\n--b--\r\n";
        let kind = "multipart/form-data; boundary=b";
        let response = post_to(rig.port, "images/edits", kind, body).await;
        assert_eq!(response.status(), 200);
        let calls = seen(&rig);
        assert_eq!(calls[0].path, "/v1/images/edits");
        assert_eq!(
            calls[0].content_types,
            [kind],
            "one content type, the caller's"
        );
        assert_eq!(calls[0].body, body);
    }

    #[tokio::test]
    async fn a_video_request_id_polls_through_to_the_proxy() {
        let rig = rig(false).await;
        let body = br#"{"model":"grok-imagine-video-1.5","prompt":"waves","duration":1}"#;
        let response = post_to(rig.port, "videos/generations", "application/json", body).await;
        assert_eq!(response.status(), 200);
        let started: Value = response.json().await.unwrap();
        let id = started["request_id"].as_str().unwrap();
        let polled = reqwest::get(url(rig.port, &format!("videos/{id}")))
            .await
            .unwrap();
        assert_eq!(polled.status(), 200);
        let done: Value = polled.json().await.unwrap();
        assert_eq!(done["status"], "done");
        assert_eq!(done["video"]["url"], "https://vid.test/1.mp4");
        let calls = seen(&rig);
        let paths: Vec<_> = calls.iter().map(|c| c.path.as_str()).collect();
        assert_eq!(paths, ["/v1/videos/generations", "/v1/videos/req-1"]);
        assert_eq!(calls[1].auth, "Bearer eyJ.old");
        assert!(calls[1].body.is_empty());
    }

    #[tokio::test]
    async fn an_unsafe_video_id_is_refused_before_the_proxy() {
        let rig = rig(false).await;
        let long = "x".repeat(129);
        for id in ["a.b", "..%2Fbilling", "a%20b", long.as_str()] {
            let response = reqwest::get(url(rig.port, &format!("videos/{id}")))
                .await
                .unwrap();
            assert_eq!(response.status(), 400, "{id}");
            let error: Value = response.json().await.unwrap();
            assert_eq!(error["error"]["type"], "invalid_request_error", "{id}");
        }
        assert!(seen(&rig).is_empty(), "nothing went upstream");
        assert!(safe_id("d97415a1-5796-b7ec-379f-4e6819e08fdf"));
        assert!(safe_id(&"x".repeat(128)));
        assert!(!safe_id(""));
    }

    #[tokio::test]
    async fn a_401_refreshes_the_login_once_and_retries() {
        let rig = rig(true).await;
        let body = br#"{"prompt":"a cat"}"#;
        let response = post_to(rig.port, "images/generations", "application/json", body).await;
        assert_eq!(response.status(), 200);
        let auths: Vec<_> = seen(&rig).into_iter().map(|c| c.auth).collect();
        assert_eq!(auths, ["Bearer eyJ.old", "Bearer eyJ.new"]);
        assert_eq!(token::read(&rig.path).unwrap().access_token, "eyJ.new");
    }

    #[tokio::test]
    async fn refusals_keep_status_and_retry_after_in_the_openai_shape() {
        let rig = rig(false).await;
        let busy = reqwest::get(url(rig.port, "videos/busy")).await.unwrap();
        assert_eq!(busy.status(), 429);
        assert_eq!(busy.headers()[header::RETRY_AFTER], "7");
        let error: Value = busy.json().await.unwrap();
        assert_eq!(error["error"]["type"], "api_error");
        assert!(
            error["error"]["message"]
                .as_str()
                .unwrap()
                .contains("slow down")
        );
        let old = reqwest::get(url(rig.port, "videos/old-cli")).await.unwrap();
        assert_eq!(old.status(), 426);
        assert!(old.text().await.unwrap().contains("grok_client_version"));
        // No login on disk: 401 naming `grok login`, nothing upstream.
        let before = seen(&rig).len();
        let missing = rig.dir.path().join("none.json");
        let port = serve(|port| Api::new(port, reqwest::Client::new(), missing, "1.0.88")).await;
        let response = post_to(port, "images/generations", "application/json", b"{}").await;
        assert_eq!(response.status(), 401);
        assert!(response.text().await.unwrap().contains("grok login"));
        assert_eq!(seen(&rig).len(), before);
        // A dead proxy: 502 upstream_error.
        let path = rig.path.clone();
        let port = serve(|port| {
            Api::new(port, reqwest::Client::new(), path, "1.0.88")
                .with_upstream("http://127.0.0.1:9/v1")
        })
        .await;
        let response = post_to(port, "videos/generations", "application/json", b"{}").await;
        assert_eq!(response.status(), 502);
        assert!(response.text().await.unwrap().contains("upstream_error"));
    }
}
