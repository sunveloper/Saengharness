//! Kanban REST routes and the board page (M8.2).
//! Doc: `docs/kanban.md`.
//!
//! Mounted on the memory-API server (`SAENGHARNESS_LOUNGE_PORT`) by
//! [`crate::memory_api::start_with`]; base path `/api/kanban`, page `/kanban`. Own guard
//! (it does not use the memory bearer): Host and Origin must be this loopback port, writes need
//! `application/json` (415), and when `SAENGHARNESS_API_SECRET` is set every route except `/kanban`
//! needs it as `Authorization: Bearer <s>` or `X-Api-Secret: <s>` (401 `{"error":"unauthorized"}`).
//! Errors: unknown id 404 `{"error":"not found"}`, bad input 400 `{"error":"<text>"}`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use axum::Router;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path as UrlPath, Query, Request, State};
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, patch, post};
use serde_json::{Map, Value, json};
use subtle::ConstantTimeEq;

use crate::kanban::{
    self, CARD_FIELDS, Card, Config, Kanban, KanbanError, OWNER_CARD_KEYS, STATUS_DONE,
    STATUS_IN_PROGRESS, STATUS_REWORK, STATUS_TODO,
};
use crate::model_resolve::Models;

pub const BASE: &str = "/api/kanban";
pub const PAGE: &str = include_str!("../../../assets/web/kanban.html");
const MAX_BODY_BYTES: usize = 256 * 1024;

/// What the API needs from the runner (set once the Discord side is up; tests use a fake).
pub trait Hooks: Send + Sync {
    /// The owner moved `card` into Done from another status: run the Done prompt.
    fn card_done(&self, card: Card);
    /// A deleted card was In Progress: stop its job.
    fn kill_job(&self, job_id: &str);
    /// `https://discord.com/channels/<guild>/<thread>`; `None` while the guild is unknown.
    fn thread_url(&self, thread_id: i64) -> Option<String>;
}

pub struct KanbanApi {
    pub store: Arc<Kanban>,
    pub config: Config,
    pub port: u16,
    pub data_dir: PathBuf,
    pub models: Arc<OnceLock<Arc<Models>>>,
    pub hooks: Arc<OnceLock<Arc<dyn Hooks>>>,
}

impl KanbanApi {
    fn hooks(&self) -> Option<&Arc<dyn Hooks>> {
        self.hooks.get()
    }

    /// All columns plus `not_before` (To Do/Rework only) and `thread_url`.
    pub fn card_json(&self, card: &Card) -> Value {
        let mut out = serde_json::to_value(card).unwrap_or_else(|_| json!({}));
        let waiting = card.status == STATUS_TODO || card.status == STATUS_REWORK;
        out["not_before"] = if waiting {
            json!(kanban::not_before(card, self.config.start_delay_s))
        } else {
            Value::Null
        };
        out["thread_url"] = json!(
            card.thread_id
                .and_then(|id| self.hooks().and_then(|h| h.thread_url(id)))
        );
        out
    }
}

pub fn routes(api: Arc<KanbanApi>) -> Router {
    Router::new()
        .route("/kanban", get(page))
        .route(&format!("{BASE}/fs"), get(fs))
        .route(&format!("{BASE}/meta"), get(meta))
        .route(
            &format!("{BASE}/boards"),
            get(boards_list).post(boards_create),
        )
        .route(&format!("{BASE}/boards/{{id}}"), patch(boards_patch))
        .route(&format!("{BASE}/cards"), get(cards_list).post(cards_create))
        .route(
            &format!("{BASE}/cards/{{id}}"),
            patch(cards_patch).delete(cards_delete),
        )
        .route(&format!("{BASE}/cards/{{id}}/status"), post(cards_status))
        .route(&format!("{BASE}/cards/{{id}}/start"), post(cards_start))
        .route(&format!("{BASE}/cards/{{id}}/events"), get(cards_events))
        .route(
            &format!("{BASE}/prompts/{{status}}"),
            get(prompt_get).put(prompt_put),
        )
        .layer(middleware::from_fn_with_state(api.clone(), guard))
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
        .with_state(api)
}

fn unauthorized() -> Response {
    (
        StatusCode::UNAUTHORIZED,
        axum::Json(json!({"error": "unauthorized"})),
    )
        .into_response()
}

fn secret_ok(headers: &HeaderMap, secret: &str) -> bool {
    let text = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());
    let given = text(header::AUTHORIZATION.as_str())
        .and_then(|a| a.strip_prefix("Bearer "))
        .or_else(|| text("x-api-secret"))
        .unwrap_or("");
    bool::from(given.trim().as_bytes().ct_eq(secret.as_bytes()))
}

/// The shared web-API check (docs/architecture.md "HTTP security"), also used by the lounge
/// routes: Host and Origin must be this loopback `port` (or, for a LAN peer, an IP literal on it:
/// [`crate::lan::host_ok`]); a set `secret` guards every path but
/// `/kanban`; writes need `application/json`. `Err((reason, response))` for the caller to log.
#[allow(clippy::result_large_err)] // axum early-return shape; one per request
pub fn local_check(req: &Request, port: u16, secret: &str) -> Result<(), (&'static str, Response)> {
    let local = |host: &str| crate::lan::host_ok(req, host, port);
    let headers = req.headers();
    let text = |name| headers.get(name).and_then(|v| v.to_str().ok());
    let host_ok = text(header::HOST).is_some_and(local);
    let origin_ok =
        text(header::ORIGIN).is_none_or(|o| o.strip_prefix("http://").is_some_and(local));
    if !host_ok || !origin_ok {
        return Err(("host or origin", StatusCode::FORBIDDEN.into_response()));
    }
    if req.uri().path() != "/kanban" && !secret.is_empty() && !secret_ok(headers, secret) {
        return Err(("secret", unauthorized()));
    }
    let write = matches!(
        *req.method(),
        Method::POST | Method::PUT | Method::PATCH | Method::DELETE
    );
    let json_body = text(header::CONTENT_TYPE)
        .is_some_and(|c| c.to_ascii_lowercase().starts_with("application/json"));
    if write && !json_body {
        return Err((
            "content-type",
            StatusCode::UNSUPPORTED_MEDIA_TYPE.into_response(),
        ));
    }
    Ok(())
}

async fn guard(State(api): State<Arc<KanbanApi>>, req: Request, next: Next) -> Response {
    if let Err((reason, response)) = local_check(&req, api.port, &api.config.api_secret) {
        tracing::warn!(path = req.uri().path(), reason, "kanban-api: rejected");
        return response;
    }
    next.run(req).await
}

fn error(status: StatusCode, message: &str) -> Response {
    (status, axum::Json(json!({"error": message}))).into_response()
}

fn reply(result: Result<Response, KanbanError>) -> Response {
    match result {
        Ok(response) => response,
        Err(KanbanError::Missing) => error(StatusCode::NOT_FOUND, "not found"),
        Err(KanbanError::Invalid(message)) => error(StatusCode::BAD_REQUEST, &message),
        Err(KanbanError::Db(message)) => {
            tracing::error!(error = %message, "kanban-api: store failed");
            error(StatusCode::INTERNAL_SERVER_ERROR, "store failed")
        }
    }
}

fn ok(value: Value) -> Result<Response, KanbanError> {
    Ok(axum::Json(value).into_response())
}

fn created(value: Value) -> Result<Response, KanbanError> {
    Ok((StatusCode::CREATED, axum::Json(value)).into_response())
}

fn invalid(message: impl Into<String>) -> KanbanError {
    KanbanError::Invalid(message.into())
}

fn body_object(body: &Bytes) -> Result<Map<String, Value>, KanbanError> {
    match serde_json::from_slice::<Value>(body) {
        Ok(Value::Object(map)) => Ok(map),
        Ok(_) => Err(invalid("body must be a JSON object")),
        Err(err) => Err(invalid(format!("invalid JSON: {err}"))),
    }
}

/// Runs blocking store work off the async workers.
async fn blocking<T: Send + 'static>(
    api: &Arc<KanbanApi>,
    work: impl FnOnce(&KanbanApi) -> Result<T, KanbanError> + Send + 'static,
) -> Result<T, KanbanError> {
    let api = api.clone();
    tokio::task::spawn_blocking(move || work(&api))
        .await
        .unwrap_or_else(|err| Err(KanbanError::Db(err.to_string())))
}

fn need_card(api: &KanbanApi, id: i64) -> Result<Card, KanbanError> {
    api.store.get_card(id)?.ok_or(KanbanError::Missing)
}

/// Owner bodies may only carry the page's `CARD_KEYS`; bot-owned columns are refused by name.
fn reject_bot_owned(body: &Map<String, Value>) -> Result<(), KanbanError> {
    if body.contains_key("status") {
        return Err(invalid(
            "status changes only via POST /api/kanban/cards/{id}/status",
        ));
    }
    let mut owned: Vec<&str> = body
        .keys()
        .map(String::as_str)
        .filter(|k| CARD_FIELDS.contains(k) && !OWNER_CARD_KEYS.contains(k))
        .collect();
    owned.sort_unstable();
    match owned.first() {
        Some(key) => Err(invalid(format!("{key} is set by the bot"))),
        None => Ok(()),
    }
}

async fn page() -> Response {
    Html(PAGE).into_response()
}

async fn meta(State(api): State<Arc<KanbanApi>>) -> Response {
    let mut backends: Vec<String> = crate::dispatch::BACKENDS.map(str::to_owned).to_vec();
    backends.sort_unstable();
    // One `anvil:<profile>` per profile, after the bare keys.
    backends.extend(
        api.models
            .get()
            .map(|m| m.profile_backends())
            // silent-ok: Option, model list not loaded yet means no profiles
            .unwrap_or_default(),
    );
    let models: Map<String, Value> = backends
        .iter()
        .map(|backend| {
            let choices = api
                .models
                .get()
                .map(|models| crate::model_pick::model_choices(models, backend))
                .unwrap_or_default() // silent-ok: Option, model list not loaded yet means no choices
                .into_iter()
                .map(|c| {
                    json!({
                        "value": c.value, "model": c.model, "effort": c.effort,
                        "label": c.label, "emoji": c.emoji, "description": c.description,
                    })
                })
                .collect();
            (backend.clone(), Value::Array(choices))
        })
        .collect();
    axum::Json(json!({
        "statuses": kanban::STATUSES,
        "priorities": kanban::PRIORITIES,
        "commit_policies": kanban::COMMIT_POLICIES,
        "modes": kanban::MODES,
        "backends": backends,
        "models": models,
        "settings": {
            "start_delay_s": api.config.start_delay_s,
            "max_parallel": api.config.max_parallel,
            "poll_s": api.config.poll_s,
            "timeout_min": api.config.timeout_min,
        },
    }))
    .into_response()
}

async fn boards_list(State(api): State<Arc<KanbanApi>>) -> Response {
    reply(
        blocking(&api, |api| api.store.list_boards())
            .await
            .and_then(|b| ok(json!(b))),
    )
}

async fn boards_create(State(api): State<Arc<KanbanApi>>, body: Bytes) -> Response {
    reply(
        blocking(&api, move |api| {
            let mut body = body_object(&body)?;
            let raw = match body.remove("repo_path") {
                Some(Value::String(raw)) if !raw.trim().is_empty() => raw,
                _ => return Err(invalid("repo_path is required")),
            };
            let repo = dunce::canonicalize(raw.trim()).unwrap_or_else(|_| raw.trim().into());
            if !repo.is_dir() {
                return Err(invalid("repo_path is not a directory"));
            }
            let repo_text = repo.to_string_lossy().into_owned();
            if let Some(existing) = api.store.board_for_repo(&repo_text)? {
                return ok(json!(existing));
            }
            let name = match body.remove("name") {
                Some(Value::String(name)) if !name.trim().is_empty() => name,
                _ => repo
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| repo_text.clone()),
            };
            body.entry("default_timeout_min")
                .or_insert(json!(api.config.timeout_min));
            created(json!(api.store.create_board(&repo_text, &name, &body)?))
        })
        .await,
    )
}

async fn boards_patch(
    State(api): State<Arc<KanbanApi>>,
    UrlPath(id): UrlPath<i64>,
    body: Bytes,
) -> Response {
    reply(
        blocking(&api, move |api| {
            api.store.get_board(id)?.ok_or(KanbanError::Missing)?;
            ok(json!(api.store.update_board(id, &body_object(&body)?)?))
        })
        .await,
    )
}

async fn cards_list(
    State(api): State<Arc<KanbanApi>>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    reply(
        blocking(&api, move |api| {
            let board_id = match query.get("board_id").filter(|v| !v.is_empty()) {
                Some(raw) => Some(
                    raw.parse::<i64>()
                        .map_err(|_| invalid("board_id must be an integer"))?,
                ),
                None => None,
            };
            let status = query.get("status").filter(|v| !v.is_empty());
            let cards = api.store.list_cards(board_id, status.map(String::as_str))?;
            ok(Value::Array(
                cards.iter().map(|c| api.card_json(c)).collect(),
            ))
        })
        .await,
    )
}

fn take_text(body: &mut Map<String, Value>, key: &str) -> String {
    match body.remove(key) {
        Some(Value::String(text)) => text,
        _ => String::new(),
    }
}

async fn cards_create(State(api): State<Arc<KanbanApi>>, body: Bytes) -> Response {
    reply(
        blocking(&api, move |api| {
            let mut body = body_object(&body)?;
            let board_id = match body.remove("board_id") {
                None => return Err(invalid("board_id is required")),
                Some(value) => value
                    .as_i64()
                    .ok_or_else(|| invalid("board_id must be an integer"))?,
            };
            api.store.get_board(board_id)?.ok_or(KanbanError::Missing)?;
            reject_bot_owned(&body)?;
            let title = take_text(&mut body, "title");
            let description = take_text(&mut body, "description");
            let card = api
                .store
                .create_card(board_id, &title, &description, &body)?;
            created(api.card_json(&card))
        })
        .await,
    )
}

async fn cards_patch(
    State(api): State<Arc<KanbanApi>>,
    UrlPath(id): UrlPath<i64>,
    body: Bytes,
) -> Response {
    reply(
        blocking(&api, move |api| {
            let body = body_object(&body)?;
            reject_bot_owned(&body)?;
            need_card(api, id)?;
            ok(api.card_json(&api.store.update_card(id, &body)?))
        })
        .await,
    )
}

async fn cards_delete(State(api): State<Arc<KanbanApi>>, UrlPath(id): UrlPath<i64>) -> Response {
    reply(
        blocking(&api, move |api| {
            let card = need_card(api, id)?;
            if !api.store.delete_card(id)? {
                return Err(KanbanError::Missing);
            }
            tracing::info!(card = id, status = %card.status, "kanban-api: card deleted");
            if card.status == STATUS_IN_PROGRESS
                && let Some(job) = card.last_job_id.as_deref()
            {
                match api.hooks() {
                    Some(hooks) => hooks.kill_job(job),
                    None => tracing::warn!(card = id, job, "kanban-api: no runner to kill job"),
                }
            }
            Ok(StatusCode::NO_CONTENT.into_response())
        })
        .await,
    )
}

async fn cards_status(
    State(api): State<Arc<KanbanApi>>,
    UrlPath(id): UrlPath<i64>,
    body: Bytes,
) -> Response {
    reply(
        blocking(&api, move |api| {
            let before = need_card(api, id)?;
            let body = body_object(&body)?;
            let status = body.get("status").and_then(Value::as_str).unwrap_or("");
            let note = body.get("note").and_then(Value::as_str);
            let card = api
                .store
                .set_status(id, status, "owner", note, kanban::now())?;
            if card.status == STATUS_DONE && before.status != STATUS_DONE {
                match api.hooks() {
                    Some(hooks) => hooks.card_done(card.clone()),
                    None => tracing::warn!(card = id, "kanban-api: no runner, Done not finalised"),
                }
            }
            ok(api.card_json(&card))
        })
        .await,
    )
}

async fn cards_start(State(api): State<Arc<KanbanApi>>, UrlPath(id): UrlPath<i64>) -> Response {
    reply(
        blocking(&api, move |api| {
            need_card(api, id)?;
            let mut fields = Map::new();
            fields.insert("start_at".into(), json!(kanban::now()));
            ok(api.card_json(&api.store.update_card(id, &fields)?))
        })
        .await,
    )
}

async fn cards_events(State(api): State<Arc<KanbanApi>>, UrlPath(id): UrlPath<i64>) -> Response {
    reply(
        blocking(&api, move |api| {
            need_card(api, id)?;
            ok(json!(api.store.list_events(id)?))
        })
        .await,
    )
}

fn prompt_status(status: &str) -> Result<&'static str, KanbanError> {
    kanban::STATUSES
        .into_iter()
        .find(|s| *s == status)
        .ok_or(KanbanError::Missing)
}

async fn prompt_get(
    State(api): State<Arc<KanbanApi>>,
    UrlPath(status): UrlPath<String>,
) -> Response {
    reply(prompt_status(&status).and_then(|status| {
        let text = kanban::template(&api.data_dir, status).ok_or(KanbanError::Missing)?;
        ok(json!({"status": status, "text": text}))
    }))
}

async fn prompt_put(
    State(api): State<Arc<KanbanApi>>,
    UrlPath(status): UrlPath<String>,
    body: Bytes,
) -> Response {
    reply(prompt_status(&status).and_then(|status| {
        let body = body_object(&body)?;
        let text = match body.get("text") {
            Some(Value::String(text)) if !text.trim().is_empty() => text.clone(),
            _ => return Err(invalid("text must be a non-empty string")),
        };
        let path = kanban::template_override(&api.data_dir, status);
        let written = path
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| std::fs::write(&path, &text));
        if let Err(err) = written {
            tracing::error!(path = %path.display(), error = %err, "kanban-api: template write failed");
            return Err(invalid(format!("write failed: {err}")));
        }
        tracing::info!(status, path = %path.display(), "kanban-api: template saved");
        ok(json!({"status": status, "text": text}))
    }))
}

fn home() -> String {
    std::env::home_dir()
        .map(|h| h.to_string_lossy().into_owned())
        .unwrap_or_else(|| "/".into())
}

/// `("", drives)` for the empty path on Windows (`/` elsewhere); else the absolute path and its
/// sub-folder names, sorted case-insensitively.
pub fn list_dirs(path: &str) -> std::io::Result<(String, Vec<String>)> {
    if path.is_empty() && cfg!(windows) {
        let drives = (b'A'..=b'Z')
            .map(|letter| format!("{}:\\", letter as char))
            .filter(|drive| Path::new(drive).is_dir())
            .collect();
        return Ok((String::new(), drives));
    }
    let path = if path.is_empty() { "/" } else { path };
    let absolute = std::path::absolute(path)?;
    let mut dirs: Vec<String> = std::fs::read_dir(&absolute)?
        .filter_map(|entry| {
            entry
                .inspect_err(|e| tracing::warn!(error = %e, path = %absolute.display(), reason = "unreadable entry skipped", "kanban: fs browse entry failed"))
                .ok()
        })
        .filter(|entry| entry.path().is_dir())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    dirs.sort_by_key(|name| name.to_lowercase());
    Ok((absolute.to_string_lossy().into_owned(), dirs))
}

/// Folder picker. No `path` = last browsed folder (default home); `path=` (empty) = drive list;
/// `into=<name>` joins a child. Returns `{path, parent, dirs}`; `parent` is `""` at a drive
/// root and `null` for the drive list.
async fn fs(
    State(api): State<Arc<KanbanApi>>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    reply(
        blocking(&api, move |api| {
            let mut path = match query.get("path") {
                Some(path) => path.clone(),
                None => api
                    .store
                    .state_get(kanban::STATE_FS_LAST_PATH)?
                    .unwrap_or_else(home),
            };
            if let Some(into) = query.get("into").filter(|v| !v.is_empty()) {
                path = Path::new(&path).join(into).to_string_lossy().into_owned();
            }
            let (absolute, dirs) = match list_dirs(&path) {
                Ok(listed) => listed,
                Err(err) => return Err(invalid(err.to_string())),
            };
            let parent = if absolute.is_empty() {
                Value::Null
            } else {
                api.store.state_set(kanban::STATE_FS_LAST_PATH, &absolute)?;
                json!(
                    Path::new(&absolute)
                        .parent()
                        .map(|p| p.to_string_lossy().into_owned())
                        .unwrap_or_default() // silent-ok: Option, a root path has no parent
                )
            };
            ok(json!({"path": absolute, "parent": parent, "dirs": dirs}))
        })
        .await,
    )
}
