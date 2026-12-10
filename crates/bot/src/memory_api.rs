//! Memory HTTP API on `0.0.0.0:<SAENGHARNESS_LOUNGE_PORT>` (loopback peers only: [`crate::lan`]):
//! `/api/memory/*` for the memory MCP server and the read gate (child processes). Bearer token
//! fresh per launch. docs/memory-api.md.

use common::config::keys::{self, IntKey};
use common::store::Db;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::Path;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use axum::Router;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, RawQuery, Request, State};
use axum::http::{Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use common::config::Settings;
use memory::lookup::{SqliteBackend, observation_json, observations_by_file};
use memory::mem_search::MemSearch;
use rusqlite::Connection;
use serde_json::{Value, json};
use subtle::ConstantTimeEq;

use crate::lifecycle::BootLoop;

/// Port setting; the lounge and kanban routes share this server. Empty = the OS picks a free
/// port; set but busy = the boot fails (docs/memory-api.md). Readers use [`endpoint`], never this key.
pub const PORT_KEY: IntKey = keys::SAENGHARNESS_LOUNGE_PORT;
/// mem-search continuation scope: one bearer per launch, so one scope.
const SEARCH_SCOPE: &str = "api/global";
const BY_FILE_LIMIT_DEFAULT: usize = 20;
const BY_FILE_LIMIT_MAX: usize = 100;
/// Request caps: past any of them the API answers 400 (413 for the body).
pub const MAX_BODY_BYTES: usize = 64 * 1024;
pub const MAX_PATH_BYTES: usize = 4096;
pub const MAX_PATHS: usize = 64;
pub const MAX_PROJECTS: usize = 64;
pub const MAX_PROJECT_BYTES: usize = 512;

/// Where children reach the API: `url` = `http://127.0.0.1:<port>`, `token` = the bearer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Endpoint {
    pub url: String,
    pub token: String,
}

// ponytail: process-global so `Deps` (built in many tests) needs no new field; one API per
// process. Upgrade: an `Option<Endpoint>` on `Deps` once its test constructors share a builder.
static ENDPOINT: OnceLock<Endpoint> = OnceLock::new();

/// The running API, or `None` before [`start`] bound its port (or when it failed).
pub fn endpoint() -> Option<&'static Endpoint> {
    ENDPOINT.get()
}

/// 32 random bytes as 64 hex chars.
pub fn new_token() -> String {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).expect("OS random source");
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub struct ApiState {
    token: String,
    port: u16,
    db: Db,
    search: MemSearch,
}

impl ApiState {
    /// `conn` opened with `memory::MIGRATIONS`; `port` = the bound port (Host/Origin checks).
    pub fn new(conn: Connection, port: u16, token: String) -> Self {
        Self {
            token,
            port,
            db: Db::new(conn),
            search: MemSearch::random(),
        }
    }

    /// Globs from `[memory] exclude_projects`: mem_search never returns matching rows.
    pub fn with_exclude(mut self, globs: Vec<String>) -> Self {
        self.search = self.search.with_exclude(globs);
        self
    }

    fn local_host(&self, host: &str) -> bool {
        crate::lan::loopback_host(host, self.port)
    }
}

pub fn router(state: Arc<ApiState>) -> Router {
    Router::new()
        .route("/api/memory/mem-search", post(mem_search))
        .route("/api/memory/observations/by-file", get(by_file))
        .layer(middleware::from_fn_with_state(state.clone(), guard))
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
        .with_state(state)
}

/// Serves until the listener fails; LAN peers get no password prompt (tests).
pub async fn serve(listener: tokio::net::TcpListener, state: Arc<ApiState>) {
    serve_with(listener, state, Router::new(), String::new(), String::new()).await;
}

/// [`serve`] plus `extra` routes (each with its own guard), e.g. the kanban board; everything
/// behind [`crate::lan::layer`] with `lan_password` (HTTP Basic) and `api_secret` (Bearer).
pub async fn serve_with(
    listener: tokio::net::TcpListener,
    state: Arc<ApiState>,
    extra: Router,
    lan_password: String,
    api_secret: String,
) {
    let app = crate::lan::layer(router(state).merge(extra), lan_password, api_secret)
        .into_make_service_with_connect_info::<SocketAddr>();
    if let Err(err) = axum::serve(listener, app).await {
        tracing::warn!(error = %err, "memory-api: server stopped");
    }
}

/// Binds `0.0.0.0:<PORT_KEY>` (loopback and LAN; [`crate::lan`]); empty (or 0) = port 0 (OS-picked free port). A set port that
/// fails to bind is an `Err` naming the port: the web API's clients (lounge, kanban page,
/// scheduled tasks) know that port, so an OS-picked one would strand them. A set port is first
/// probed on `127.0.0.1`: Windows lets `0.0.0.0:N` bind beside another process's `127.0.0.1:N`,
/// which would then keep every loopback client.
pub fn bind_listener(settings: &Settings) -> std::io::Result<std::net::TcpListener> {
    let wanted = settings.int(PORT_KEY, 0, 65_535) as u16;
    let probe = match wanted {
        0 => Ok(()),
        _ => std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, wanted)).map(drop),
    };
    probe
        .and_then(|()| std::net::TcpListener::bind((Ipv4Addr::UNSPECIFIED, wanted)))
        .map_err(|err| {
            std::io::Error::new(err.kind(), format!("0.0.0.0:{wanted} ({PORT_KEY}): {err}"))
        })
}

/// Opens the memory DB, binds the port, publishes [`endpoint`]; the returned loop serves.
/// `Ok(None)` (logged) when the DB is unavailable: memory tools then report it. `Err` when the
/// port does not bind: the boot stops (docs/memory-api.md).
pub fn start(settings: &Settings, db: &Path) -> std::io::Result<Option<BootLoop>> {
    start_with(settings, db, |_| Router::new())
}

/// [`start`] plus routes built from the bound port (`extra(port)`), served on the same socket.
pub fn start_with(
    settings: &Settings,
    db: &Path,
    extra: impl FnOnce(u16) -> Router,
) -> std::io::Result<Option<BootLoop>> {
    let mut conn = match common::store::open(db, &[memory::MIGRATIONS]) {
        Ok(conn) => conn,
        Err(err) => {
            tracing::warn!(error = %err, path = %db.display(), "memory-api: db open failed");
            return Ok(None);
        }
    };
    if let Err(err) = memory::search::ensure_segmenter_version(&mut conn) {
        tracing::warn!(error = %err, "memory-api: segmenter rebuild failed");
    }
    let bound = bind_listener(settings).and_then(|l| {
        l.set_nonblocking(true)?;
        let port = l.local_addr()?.port();
        Ok((l, port))
    });
    let (std_listener, port) = match bound {
        Ok(bound) => bound,
        Err(err) => {
            tracing::error!(error = %err, outcome = "boot stops", "memory-api: bind failed");
            return Err(err);
        }
    };
    let token = new_token();
    let _ = ENDPOINT.set(Endpoint {
        url: format!("http://127.0.0.1:{port}"),
        token: token.clone(),
    });
    tracing::info!(port, "memory-api: listening");
    let state = Arc::new(
        ApiState::new(conn, port, token).with_exclude(settings.list(keys::MEMORY_EXCLUDE_PROJECTS)),
    );
    let extra = extra(port);
    let lan_password = settings.str(crate::lan::PASSWORD_KEY);
    let api_secret = settings.str(crate::lan::SECRET_KEY);
    tracing::info!(
        port,
        password = !lan_password.is_empty(),
        bearer = !api_secret.is_empty(),
        "lan: open on 0.0.0.0"
    );
    Ok(Some(Box::pin(async move {
        match tokio::net::TcpListener::from_std(std_listener) {
            Ok(listener) => serve_with(listener, state, extra, lan_password, api_secret).await,
            Err(err) => tracing::error!(error = %err, "memory-api: bind failed"),
        }
    })))
}

/// Host and Origin must be this loopback port (DNS rebinding), then the bearer, then JSON bodies.
async fn guard(State(state): State<Arc<ApiState>>, req: Request, next: Next) -> Response {
    let headers = req.headers();
    let text = |name| headers.get(name).and_then(|v| v.to_str().ok());
    let host_ok = text(header::HOST).is_some_and(|h| state.local_host(h));
    let origin_ok = text(header::ORIGIN).is_none_or(|o| {
        o.strip_prefix("http://")
            .is_some_and(|h| state.local_host(h))
    });
    if !host_ok || !origin_ok {
        tracing::warn!(
            path = req.uri().path(),
            reason = "host or origin",
            "memory-api: rejected"
        );
        return StatusCode::FORBIDDEN.into_response();
    }
    let bearer = text(header::AUTHORIZATION)
        .and_then(|a| a.strip_prefix("Bearer "))
        .unwrap_or("");
    if !bool::from(bearer.as_bytes().ct_eq(state.token.as_bytes())) {
        tracing::warn!(
            path = req.uri().path(),
            reason = "bearer",
            "memory-api: rejected"
        );
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let json_body = text(header::CONTENT_TYPE)
        .is_some_and(|c| c.to_ascii_lowercase().starts_with("application/json"));
    if req.method() == Method::POST && !json_body {
        return StatusCode::UNSUPPORTED_MEDIA_TYPE.into_response();
    }
    next.run(req).await
}

/// Runs `work` on the DB off the async workers; `None` = it panicked (logged).
async fn with_db<T: Send + 'static>(
    state: Arc<ApiState>,
    work: impl FnOnce(&ApiState, &Connection) -> T + Send + 'static,
) -> Option<T> {
    tokio::task::spawn_blocking(move || {
        let conn = state.db.conn();
        work(&state, &conn)
    })
    .await
    .map_err(|err| tracing::warn!(error = %err, "memory-api: handler failed"))
    .ok()
}

/// Body = the mem_search tool input; always 200 with MCP tool content (`isError` on a
/// contract or backend error).
async fn mem_search(State(state): State<Arc<ApiState>>, body: Bytes) -> Response {
    let input: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let result = with_db(state, move |s, conn| {
        s.search
            .tool_result(&SqliteBackend { conn }, SEARCH_SCOPE, &input)
    })
    .await;
    match result {
        Some((text, is_error)) => {
            axum::Json(json!({"content": [{"type": "text", "text": text}], "isError": is_error}))
                .into_response()
        }
        None => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

/// `?path=..&path=..&projects=..&limit=N`: `{"observations": [...]}`, newest first.
async fn by_file(State(state): State<Arc<ApiState>>, RawQuery(query): RawQuery) -> Response {
    let (mut paths, mut projects, mut limit) = (Vec::new(), Vec::new(), BY_FILE_LIMIT_DEFAULT);
    // silent-ok: absent query string is empty, Option
    for (key, value) in form_urlencoded::parse(query.unwrap_or_default().as_bytes()) {
        match key.as_ref() {
            "path" => paths.push(value.into_owned()),
            "projects" => projects.extend(
                value
                    .split(',')
                    .map(str::trim)
                    .filter(|p| !p.is_empty())
                    .map(str::to_string),
            ),
            "limit" => {
                limit = value
                    .parse()
                    .unwrap_or(BY_FILE_LIMIT_DEFAULT)
                    .clamp(1, BY_FILE_LIMIT_MAX)
            }
            _ => {}
        }
    }
    if let Some(reason) = over_cap(&paths, &projects) {
        tracing::warn!(
            reason,
            paths = paths.len(),
            projects = projects.len(),
            "memory-api: request too large"
        );
        return (StatusCode::BAD_REQUEST, reason).into_response();
    }
    let result = with_db(state, move |_, conn| {
        observations_by_file(conn, &paths, &projects, limit)
    })
    .await;
    match result {
        Some(Ok(rows)) => {
            let rows: Vec<Value> = rows.iter().map(observation_json).collect();
            axum::Json(json!({"count": rows.len(), "observations": rows})).into_response()
        }
        Some(Err(err)) => {
            tracing::warn!(error = %err, "memory-api: by-file failed");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
        None => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

/// Blocking HTTP for child processes (MCP server, read gate): GET, or POST `body` as JSON.
/// First by-file cap the request breaks, as the 400 reason; `None` = within every cap.
fn over_cap(paths: &[String], projects: &[String]) -> Option<&'static str> {
    if paths.len() > MAX_PATHS {
        Some("too many paths")
    } else if paths.iter().any(|p| p.len() > MAX_PATH_BYTES) {
        Some("path too long")
    } else if projects.len() > MAX_PROJECTS {
        Some("too many projects")
    } else if projects.iter().any(|p| p.len() > MAX_PROJECT_BYTES) {
        Some("project too long")
    } else {
        None
    }
}

/// `Ok((status, text))` for any HTTP answer; `Err` = transport failure. Never call it on a
/// tokio worker thread.
pub fn http(
    url: &str,
    authorization: &str,
    body: Option<&Value>,
    timeout: Duration,
) -> Result<(u16, String), String> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    rt.block_on(async {
        let client = client(timeout)?;
        send(&client, url, authorization, body).await
    })
}

/// The client [`http`] uses: per-request `timeout`, no proxy (the API is on 127.0.0.1).
pub fn client(timeout: Duration) -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .timeout(timeout)
        .no_proxy()
        .build()
        .map_err(|e| e.to_string())
}

/// One request on `client`; same contract as [`http`].
pub async fn send(
    client: &reqwest::Client,
    url: &str,
    authorization: &str,
    body: Option<&Value>,
) -> Result<(u16, String), String> {
    let mut req = match body {
        Some(body) => client
            .post(url)
            .header("content-type", "application/json")
            .body(body.to_string()),
        None => client.get(url),
    };
    if !authorization.is_empty() {
        req = req.header("authorization", authorization);
    }
    let resp = req.send().await.map_err(|e| e.to_string())?;
    let status = resp.status().as_u16();
    let text = resp.text().await.map_err(|e| e.to_string())?;
    Ok((status, text))
}
