//! `/work` Taskboard HTTP API and page (docs/work-board.md#http, #page; design
//! docs/designs/work-sync-taskboard.md §3-4). Read-only mirror of what `!work sync` stored
//! ([`crate::work::board`]); the only write is `POST /api/work/sync`.
//!
//! Mounted on the memory-API server next to the Kanban routes. Guard =
//! [`crate::kanban_api::local_check`] (Host/Origin loopback or LAN IP literal; `X-Api-Secret` on
//! `/api/work/*` when `SAENGHARNESS_API_SECRET` is set, `/work` + `/work.js` exempt; JSON writes).
//! Every HTML value leaves through [`sanitize_html`] (ammonia); type icon SVGs leave only as
//! `data:image/svg+xml;base64,..` URLs the page puts in `<img src>`, where no SVG script runs.
//! Until the commands closure fills the board slot every API route answers 503
//! `{"error":"work board not ready"}`.

use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use axum::extract::{DefaultBodyLimit, Path as UrlPath, Query, Request, State};
use axum::http::{StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine;
use serde_json::{Map, Value, json};

use crate::work::azdo::quote;
use crate::work::board::{ItemDetail, TypeInfo};
use crate::work::board_sync::BoardSync;

pub const PAGE: &str = include_str!("../../../assets/web/work.html");
pub const SCRIPT: &str = include_str!("../../../assets/web/work.js");
/// The page's `Content-Security-Policy` (design §3): no inline script, images only from this
/// origin, `data:` (type icons) or `blob:` (attachments fetched with `X-Api-Secret`).
pub const CSP: &str = "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; \
                       img-src 'self' data: blob:; connect-src 'self'; frame-ancestors 'none'";
/// An attachment opened on its own renders nothing active.
const ATTACHMENT_CSP: &str = "default-src 'none'; sandbox";
const NOT_READY: &str = "work board not ready";
const PROXY_PREFIX: &str = "/api/work/attachments/";

/// Fields always treated as HTML; a layout's `HtmlFieldControl` ids are added per item.
pub const HTML_FIELDS: [&str; 4] = [
    "System.Description",
    "Microsoft.VSTS.TCM.ReproSteps",
    "Microsoft.VSTS.TCM.SystemInfo",
    "Microsoft.VSTS.Common.AcceptanceCriteria",
];

/// Route state: `port` = the bound web port, `secret` = `SAENGHARNESS_API_SECRET`, `data_dir` =
/// `Paths::data_dir` (attachment cache), `board` = set by the commands closure.
pub struct WorkBoardApi {
    pub port: u16,
    pub secret: String,
    pub data_dir: PathBuf,
    pub board: Arc<OnceLock<Arc<BoardSync>>>,
}

impl WorkBoardApi {
    #[allow(clippy::result_large_err)] // axum early-return shape; one per request
    fn board(&self) -> Result<Arc<BoardSync>, Response> {
        self.board
            .get()
            .cloned()
            .ok_or_else(|| error(StatusCode::SERVICE_UNAVAILABLE, NOT_READY))
    }
}

pub fn routes(api: Arc<WorkBoardApi>) -> Router {
    Router::new()
        .route("/work", get(page))
        .route("/work.js", get(script))
        .route("/api/work/tree", get(tree))
        .route("/api/work/board", get(board))
        .route("/api/work/items/{id}", get(item))
        .route("/api/work/sync", post(sync))
        .route("/api/work/attachments/{guid}", get(attachment))
        .layer(middleware::from_fn_with_state(api.clone(), guard))
        .layer(DefaultBodyLimit::max(crate::memory_api::MAX_BODY_BYTES))
        .with_state(api)
}

async fn guard(State(api): State<Arc<WorkBoardApi>>, req: Request, next: Next) -> Response {
    // The page and its script load before the page can send a secret.
    let page = matches!(req.uri().path(), "/work" | "/work.js");
    let secret = if page { "" } else { api.secret.as_str() };
    if let Err((reason, response)) = crate::kanban_api::local_check(&req, api.port, secret) {
        tracing::warn!(target: "bot::work", path = req.uri().path(), reason, "work-board-api: rejected");
        return response;
    }
    next.run(req).await
}

fn error(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({"error": message}))).into_response()
}

/// Runs blocking store work off the async workers.
#[allow(clippy::result_large_err)] // axum early-return shape; one per request
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, Response> {
    tokio::task::spawn_blocking(work).await.map_err(|e| {
        tracing::error!(target: "bot::work", error = %e, "work-board-api: store task failed");
        error(StatusCode::INTERNAL_SERVER_ERROR, "store failed")
    })
}

async fn page() -> Response {
    (
        [
            (header::CONTENT_SECURITY_POLICY, CSP),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        Html(PAGE),
    )
        .into_response()
}

async fn script() -> Response {
    (
        [
            (
                header::CONTENT_TYPE,
                "application/javascript; charset=utf-8",
            ),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        SCRIPT,
    )
        .into_response()
}

async fn tree(State(api): State<Arc<WorkBoardApi>>) -> Response {
    let sync = match api.board() {
        Ok(sync) => sync,
        Err(response) => return response,
    };
    match blocking(move || sync.store().tree()).await {
        Ok(tree) => Json(tree).into_response(),
        Err(response) => response,
    }
}

/// `data:` URL of a stored icon SVG for `<img src>`; `null` without one.
fn icon_url(svg: &str) -> Value {
    if svg.trim().is_empty() {
        return Value::Null;
    }
    let b64 = base64::engine::general_purpose::STANDARD.encode(svg.as_bytes());
    json!(format!("data:image/svg+xml;base64,{b64}"))
}

fn type_json(t: &TypeInfo) -> Value {
    json!({"ref_name": t.ref_name, "color": t.color, "icon": icon_url(&t.icon_svg), "states": t.states})
}

/// `{org}/{project}/_sprints/taskboard/{team}/{iteration path}` (path segments quoted).
pub fn taskboard_url(org_url: &str, project: &str, team: &str, path: &str) -> String {
    let path: Vec<String> = path.split('\\').map(quote).collect();
    format!(
        "{org_url}/{}/_sprints/taskboard/{}/{}",
        quote(project),
        quote(team),
        path.join("/")
    )
}

async fn board(
    State(api): State<Arc<WorkBoardApi>>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let sync = match api.board() {
        Ok(sync) => sync,
        Err(response) => return response,
    };
    let Some(scope) = query.get("scope").filter(|s| !s.is_empty()).cloned() else {
        return error(StatusCode::BAD_REQUEST, "scope is required");
    };
    let sprint = query.get("sprint").filter(|s| !s.is_empty()).cloned();
    let org = sync.azdo().config().org_url.clone();
    let found = blocking(move || {
        let store = sync.store();
        let node = store.tree().into_iter().find(|n| n.scope == scope)?;
        let sprint = sprint.or_else(|| node.default_sprint.clone())?;
        let board = store.sprint_board(&scope, &sprint)?;
        Some((node, board))
    })
    .await;
    let (node, board) = match found {
        Ok(Some(found)) => found,
        Ok(None) => return error(StatusCode::NOT_FOUND, "not found"),
        Err(response) => return response,
    };
    let types: Map<String, Value> = board
        .types
        .iter()
        .map(|(name, t)| (name.clone(), type_json(t)))
        .collect();
    let mut out = serde_json::to_value(&board).unwrap_or_else(|e| {
        tracing::error!(target: "bot::work", error = %e, "work-board-api: board serialize failed");
        json!({})
    });
    out["types"] = Value::Object(types);
    out["team"] = json!(node.team);
    out["project"] = json!(node.project);
    out["taskboard_url"] = json!(taskboard_url(
        &org,
        &node.project,
        &node.team,
        &board.sprint.path
    ));
    Json(out).into_response()
}

async fn item(State(api): State<Arc<WorkBoardApi>>, UrlPath(id): UrlPath<i64>) -> Response {
    let sync = match api.board() {
        Ok(sync) => sync,
        Err(response) => return response,
    };
    let org = sync.azdo().config().org_url.clone();
    match blocking(move || sync.store().item(id)).await {
        Ok(Some(detail)) => Json(item_json(detail, &org)).into_response(),
        Ok(None) => error(StatusCode::NOT_FOUND, "not found"),
        Err(response) => response,
    }
}

/// Every `HtmlFieldControl` id anywhere in a process layout.
fn html_controls(value: &Value, out: &mut BTreeSet<String>) {
    match value {
        Value::Object(map) => {
            if map.get("controlType").and_then(Value::as_str) == Some("HtmlFieldControl")
                && let Some(id) = map.get("id").and_then(Value::as_str)
            {
                out.insert(id.to_owned());
            }
            map.values().for_each(|v| html_controls(v, out));
        }
        Value::Array(list) => list.iter().for_each(|v| html_controls(v, out)),
        _ => {}
    }
}

fn html_label(id: &str) -> &str {
    match id {
        "System.Description" => "Description",
        "Microsoft.VSTS.TCM.ReproSteps" => "Repro Steps",
        "Microsoft.VSTS.TCM.SystemInfo" => "System Info",
        "Microsoft.VSTS.Common.AcceptanceCriteria" => "Acceptance Criteria",
        other => other.rsplit('.').next().unwrap_or(other),
    }
}

fn has_value(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::String(s) => !s.trim().is_empty(),
        _ => true,
    }
}

/// Design §3 generic layout: HTML fields the item has left, `Details` middle, `Related Work`
/// right. Shaped like an AzDO process layout so the page renders both the same way.
fn generic_layout(fields: &Map<String, Value>, html: &BTreeSet<String>) -> Value {
    let html_group = |id: &str| {
        json!({"label": html_label(id), "controls": [
            {"id": id, "label": html_label(id), "controlType": "HtmlFieldControl"}]})
    };
    let mut left: Vec<Value> = HTML_FIELDS
        .iter()
        .filter(|f| fields.contains_key(**f))
        .map(|f| html_group(f))
        .collect();
    if left.is_empty() {
        left.push(html_group(HTML_FIELDS[0]));
    }
    let fixed = [
        ("Microsoft.VSTS.Common.Priority", "Priority"),
        ("Microsoft.VSTS.Common.Severity", "Severity"),
        ("Microsoft.VSTS.Scheduling.RemainingWork", "Remaining Work"),
        ("Microsoft.VSTS.Scheduling.Effort", "Effort"),
        ("System.Tags", "Tags"),
    ];
    let mut details: Vec<Value> = fixed
        .iter()
        .map(|(id, label)| json!({"id": id, "label": label, "controlType": "FieldControl"}))
        .collect();
    for (key, value) in fields {
        let skip = key.starts_with("System.")
            || html.contains(key)
            || fixed.iter().any(|(id, _)| id == key)
            || !has_value(value);
        if !skip {
            let label = key.rsplit('.').next().unwrap_or(key);
            details.push(json!({"id": key, "label": label, "controlType": "FieldControl"}));
        }
    }
    json!({"generic": true, "pages": [{"label": "Details", "sections": [
        {"id": "Section1", "groups": left},
        {"id": "Section2", "groups": [{"label": "Details", "controls": details}]},
        {"id": "Section3", "groups": [{"label": "Related Work", "controls": [
            {"id": "", "label": "Related Work", "controlType": "LinksControl"}]}]},
    ]}]})
}

/// The item response: HTML fields and comments sanitized, `layout` parsed (or generic),
/// `html_fields` = the reference names the page may render as HTML.
pub fn item_json(detail: ItemDetail, org_url: &str) -> Value {
    let layout = serde_json::from_str::<Value>(&detail.layout)
        .inspect_err(|e| {
            if !detail.layout.is_empty() {
                tracing::warn!(target: "bot::work", id = detail.header.id, error = %e, next = "generic layout", "work-board-api: layout unreadable");
            }
        })
        .ok() // silent-ok: logged above; '' (no process layout) is the normal generic case
        .filter(|l| l["pages"].is_array());
    // `System.History` (latest discussion text) is HTML too, though no layout control shows it.
    let mut html: BTreeSet<String> = HTML_FIELDS
        .iter()
        .chain([&"System.History"])
        .map(|f| (*f).to_owned())
        .collect();
    if let Some(layout) = &layout {
        html_controls(layout, &mut html);
    }
    let mut fields = match detail.fields {
        Value::Object(map) => map,
        _ => Map::new(),
    };
    for key in &html {
        if let Some(raw) = fields.get(key).and_then(Value::as_str).map(str::to_owned) {
            fields.insert(key.clone(), json!(sanitize_html(&raw, org_url)));
        }
    }
    let layout = layout.unwrap_or_else(|| generic_layout(&fields, &html));
    let comments: Vec<Value> = detail
        .comments
        .iter()
        .map(|c| {
            json!({"comment_id": c.comment_id, "author_name": c.author_name,
                   "author_mail": c.author_mail, "created_date": c.created_date,
                   "modified_date": c.modified_date, "html": sanitize_html(&c.html, org_url)})
        })
        .collect();
    json!({
        "header": detail.header,
        "fields": fields,
        "html_fields": html,
        "relations": detail.relations,
        "comments": comments,
        "layout": layout,
        "type_info": detail.type_info.as_ref().map(type_json),
    })
}

/// `xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx`, hex digits.
pub fn valid_guid(raw: &str) -> bool {
    raw.len() == 36
        && raw.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_hexdigit(),
        })
}

/// The proxy path for an image `src` pointing at
/// `{org_url}[/<project>]/_apis/wit/attachments/<guid>[?fileName=..]`; `None` for anything else.
fn attachment_src(src: &str, org_url: &str) -> Option<String> {
    let org = org_url.trim_end_matches('/');
    if org.is_empty() {
        return None;
    }
    let src = src.trim();
    let prefix = format!("{org}/");
    let rest = src
        .get(..prefix.len())
        .filter(|p| p.eq_ignore_ascii_case(&prefix))
        .map(|_| &src[prefix.len()..])?;
    let (path, query) = rest.split_once('?').unwrap_or((rest, ""));
    let (head, guid) = path.rsplit_once('/')?;
    let head = head.to_ascii_lowercase();
    let project_ok = |p: &str| !p.is_empty() && !p.contains('/') && p != "." && p != "..";
    let shaped = head == "_apis/wit/attachments"
        || head
            .strip_suffix("/_apis/wit/attachments")
            .is_some_and(project_ok);
    if !shaped || !valid_guid(guid) {
        return None;
    }
    let mut out = format!("{PROXY_PREFIX}{}", guid.to_ascii_lowercase());
    let name = form_urlencoded::parse(query.as_bytes())
        .find(|(k, _)| k.eq_ignore_ascii_case("fileName"))
        .map(|(_, v)| v.into_owned())
        .filter(|n| !n.is_empty());
    if let Some(name) = name {
        out.push_str("?name=");
        out.extend(form_urlencoded::byte_serialize(name.as_bytes()));
    }
    Some(out)
}

/// Relative URLs survive only as this API's own attachment proxy path.
fn keep_proxy_url(url: &str) -> Option<Cow<'_, str>> {
    let guid = url.strip_prefix(PROXY_PREFIX)?;
    let guid = guid.split_once('?').map_or(guid, |(g, _)| g);
    valid_guid(guid).then_some(Cow::Borrowed(url))
}

/// Design §3: text formatting, lists, tables, headings, `a[href]` (http/https/mailto,
/// `rel="noopener noreferrer"`, `target=_blank`), `img[src|alt|width|height]`, code, pre,
/// blockquote; no script, no `on*`, `style` only `color`/`background-color`/`text-align`/
/// `font-weight`. An `img src` on `{org_url}/.../_apis/wit/attachments/<guid>` becomes
/// `/api/work/attachments/<guid>?name=<fileName>`; every other image source is dropped.
pub fn sanitize_html(raw: &str, org_url: &str) -> String {
    let org = org_url.to_owned();
    let set = |items: &[&'static str]| {
        items
            .iter()
            .copied()
            .collect::<std::collections::HashSet<_>>()
    };
    let cells = ["colspan", "rowspan"];
    let tag_attributes: HashMap<&str, _> = [
        ("a", set(&["href", "title"])),
        ("img", set(&["src", "alt", "width", "height"])),
        ("td", set(&cells)),
        ("th", set(&cells)),
        ("ol", set(&["start"])),
    ]
    .into_iter()
    .collect();
    let mut builder = ammonia::Builder::default();
    builder
        .tags(set(&[
            "a",
            "b",
            "strong",
            "i",
            "em",
            "u",
            "s",
            "strike",
            "del",
            "ins",
            "sub",
            "sup",
            "small",
            "mark",
            "br",
            "p",
            "div",
            "span",
            "hr",
            "h1",
            "h2",
            "h3",
            "h4",
            "h5",
            "h6",
            "ul",
            "ol",
            "li",
            "dl",
            "dt",
            "dd",
            "table",
            "thead",
            "tbody",
            "tfoot",
            "tr",
            "th",
            "td",
            "caption",
            "colgroup",
            "col",
            "code",
            "pre",
            "blockquote",
            "img",
        ]))
        .clean_content_tags(set(&[
            "script", "style", "iframe", "object", "embed", "noscript", "template",
        ]))
        .tag_attributes(tag_attributes)
        .generic_attributes(set(&["style"]))
        .filter_style_properties(set(&[
            "color",
            "background-color",
            "text-align",
            "font-weight",
        ]))
        .url_schemes(set(&["http", "https", "mailto"]))
        .url_relative(ammonia::UrlRelative::Custom(Box::new(keep_proxy_url)))
        .link_rel(Some("noopener noreferrer"))
        .set_tag_attribute_value("a", "target", "_blank")
        .attribute_filter(move |element, attribute, value| {
            if element == "img" && attribute == "src" {
                attachment_src(value, &org).map(Cow::Owned)
            } else {
                Some(value.into())
            }
        });
    builder.clean(raw).to_string()
}

async fn sync(State(api): State<Arc<WorkBoardApi>>) -> Response {
    let sync = match api.board() {
        Ok(sync) => sync,
        Err(response) => return response,
    };
    if let Some(key) = sync.missing() {
        tracing::warn!(target: "bot::work", key, next = "no sync", "work-board-api: sync not configured");
        return error(
            StatusCode::BAD_REQUEST,
            &format!("not configured: {key} is empty"),
        );
    }
    if sync.busy() {
        tracing::info!(target: "bot::work", "work-board-api: sync busy");
        return error(StatusCode::CONFLICT, "sync already running");
    }
    // ponytail: two POSTs in the same instant both pass `busy()`; the second `run` then returns
    // its own busy error (logged below). A shared start token would close it.
    tokio::spawn(async move {
        match sync.run().await {
            Ok(report) => {
                tracing::info!(target: "bot::work", run_id = report.run_id, scopes = report.scopes, failed = report.failed.len(), ms = report.ms as u64, "work-board-api: page sync finished")
            }
            Err(e) => {
                tracing::error!(target: "bot::work", error = %e, next = "the tree shows last_error", "work-board-api: page sync failed")
            }
        }
    });
    tracing::info!(target: "bot::work", "work-board-api: page sync started");
    (StatusCode::ACCEPTED, Json(json!({"status": "started"}))).into_response()
}

/// `image/*` for the image types a browser renders inertly (never SVG or HTML), from the
/// file name, else the leading bytes; `None` = download as octet-stream.
fn image_type(name: Option<&str>, bytes: &[u8]) -> Option<&'static str> {
    let ext = name
        .and_then(|n| n.rsplit_once('.'))
        .map(|(_, e)| e.to_ascii_lowercase());
    let by_name = match ext.as_deref() {
        Some("png") => Some("image/png"),
        Some("jpg" | "jpeg") => Some("image/jpeg"),
        Some("gif") => Some("image/gif"),
        Some("webp") => Some("image/webp"),
        Some("bmp") => Some("image/bmp"),
        _ => None,
    };
    if by_name.is_some() {
        return by_name;
    }
    match bytes {
        [0x89, b'P', b'N', b'G', ..] => Some("image/png"),
        [0xFF, 0xD8, 0xFF, ..] => Some("image/jpeg"),
        [b'G', b'I', b'F', b'8', ..] => Some("image/gif"),
        [
            b'R',
            b'I',
            b'F',
            b'F',
            _,
            _,
            _,
            _,
            b'W',
            b'E',
            b'B',
            b'P',
            ..,
        ] => Some("image/webp"),
        [b'B', b'M', ..] => Some("image/bmp"),
        _ => None,
    }
}

/// `GET /api/work/attachments/{guid}?name=..`: the attachment bytes, from the cache under
/// `<data>/work_board/attachments/<guid>` or `{org_url}/_apis/wit/attachments/<guid>` with the
/// PAT. Org-level, no project segment: items synced from any `sync_scopes` project resolve.
/// The upstream URL is built only from config + a checked UUID (no SSRF).
async fn attachment(
    State(api): State<Arc<WorkBoardApi>>,
    UrlPath(guid): UrlPath<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let sync = match api.board() {
        Ok(sync) => sync,
        Err(response) => return response,
    };
    if !valid_guid(&guid) {
        tracing::warn!(target: "bot::work", guid = %guid, reason = "not a UUID", "work-board-api: attachment refused");
        return error(StatusCode::BAD_REQUEST, "attachment id must be a UUID");
    }
    let guid = guid.to_ascii_lowercase();
    let path = api
        .data_dir
        .join("work_board")
        .join("attachments")
        .join(&guid);
    let read_path = path.clone();
    let cached = match blocking(move || std::fs::read(read_path)).await {
        Ok(read) => read,
        Err(response) => return response,
    };
    // ponytail: whole body in memory, no size cap; stream it if large attachments show up.
    let bytes = match cached {
        Ok(bytes) => bytes,
        Err(e) => {
            if e.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!(target: "bot::work", guid = %guid, error = %e, next = "fetch from AzDO", "work-board-api: attachment cache unreadable");
            }
            let cfg = sync.azdo().config();
            let url = format!(
                "{}/_apis/wit/attachments/{guid}?api-version={}",
                cfg.org_url.trim_end_matches('/'),
                quote(&cfg.api_version)
            );
            let bytes = match sync.azdo().get_bytes(&url, "*/*").await {
                Ok(bytes) => bytes,
                Err(e) => {
                    tracing::error!(target: "bot::work", guid = %guid, error = %e, next = "502 to the page", "work-board: attachment failed");
                    return error(StatusCode::BAD_GATEWAY, "attachment unavailable");
                }
            };
            let (write_path, copy) = (path.clone(), bytes.clone());
            let written = blocking(move || {
                write_path
                    .parent()
                    .map_or(Ok(()), std::fs::create_dir_all)
                    .and_then(|()| std::fs::write(&write_path, copy))
            })
            .await;
            match written {
                Ok(Ok(())) => {
                    tracing::info!(target: "bot::work", guid = %guid, bytes = bytes.len(), "work-board: attachment cached")
                }
                Ok(Err(e)) => {
                    tracing::error!(target: "bot::work", guid = %guid, path = %path.display(), error = %e, next = "served uncached", "work-board: attachment cache write failed")
                }
                Err(response) => return response,
            }
            bytes
        }
    };
    let kind = image_type(query.get("name").map(String::as_str), &bytes);
    let mut response = (
        [
            (
                header::CONTENT_TYPE,
                kind.unwrap_or("application/octet-stream"),
            ),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::CONTENT_SECURITY_POLICY, ATTACHMENT_CSP),
            (header::CACHE_CONTROL, "private, max-age=86400"),
        ],
        bytes,
    )
        .into_response();
    if kind.is_none() {
        response.headers_mut().insert(
            header::CONTENT_DISPOSITION,
            header::HeaderValue::from_static("attachment"),
        );
    }
    response
}
