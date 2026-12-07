//! `GET /docs`: the web server's route table as one HTML page (docs/web-routes.md), and
//! `GET /openapi.yaml`: the OpenAPI 3.1 spec of every route (`docs/openapi.yaml`, embedded).
//! [`ROUTES`] and the spec must list every mounted route; `tests/web_docs.rs` checks both against
//! the sources.

use axum::Router;
use axum::extract::Request;
use axum::http::header;
use axum::middleware::{self, Next};
use axum::response::{Html, IntoResponse};
use axum::routing::get;

pub struct Route {
    /// Space-separated, as mounted: `"GET POST"`.
    pub methods: &'static str,
    pub path: &'static str,
    /// `"page"` (HTML for a browser), `"file"` (a static document) or `"api"` (JSON).
    pub kind: &'static str,
    /// Reachable from a LAN peer ([`crate::lan`]); `false` = loopback only.
    pub lan: bool,
    pub guard: &'static str,
    pub what: &'static str,
}

const HOST: &str = "Host/Origin";
const SECRET: &str = "Host/Origin, SAENGHARNESS_API_SECRET when set, JSON writes";
const BEARER: &str = "loopback Host/Origin, per-launch bearer";
const LOOPBACK: &str = "loopback Host";
const PROXY: &str = "Host: loopback, or a LAN peer's IP literal";
const KEEP: &str = "Host/Origin, per-thread bearer, JSON writes";
const LINK: &str = "LAN gate only; the unguessable expiring token is the credential";

/// `docs/openapi.yaml`, served as `GET /openapi.yaml`.
pub const OPENAPI: &str = include_str!("../../../docs/openapi.yaml");

pub const ROUTES: &[Route] = &[
    Route {
        methods: "GET",
        path: "/docs",
        kind: "page",
        lan: true,
        guard: HOST,
        what: "This route table.",
    },
    Route {
        methods: "GET",
        path: "/openapi.yaml",
        kind: "file",
        lan: true,
        guard: HOST,
        what: "OpenAPI 3.1 spec of every route (for an LLM or a Swagger UI).",
    },
    Route {
        methods: "GET",
        path: "/kanban",
        kind: "page",
        lan: true,
        guard: HOST,
        what: "Kanban board: boards, cards, drag between statuses.",
    },
    Route {
        methods: "GET",
        path: "/api/kanban/fs",
        kind: "api",
        lan: true,
        guard: SECRET,
        what: "Folder picker for a board's repo: {path, parent, dirs}.",
    },
    Route {
        methods: "GET",
        path: "/api/kanban/meta",
        kind: "api",
        lan: true,
        guard: SECRET,
        what: "Statuses, backends and models the board offers.",
    },
    Route {
        methods: "GET POST",
        path: "/api/kanban/boards",
        kind: "api",
        lan: true,
        guard: SECRET,
        what: "List or create boards.",
    },
    Route {
        methods: "PATCH",
        path: "/api/kanban/boards/{id}",
        kind: "api",
        lan: true,
        guard: SECRET,
        what: "Edit a board.",
    },
    Route {
        methods: "GET POST",
        path: "/api/kanban/cards",
        kind: "api",
        lan: true,
        guard: SECRET,
        what: "List or create cards.",
    },
    Route {
        methods: "PATCH DELETE",
        path: "/api/kanban/cards/{id}",
        kind: "api",
        lan: true,
        guard: SECRET,
        what: "Edit or delete a card (an In Progress card's job is killed).",
    },
    Route {
        methods: "POST",
        path: "/api/kanban/cards/{id}/status",
        kind: "api",
        lan: true,
        guard: SECRET,
        what: "Move a card; into Done runs the Done prompt.",
    },
    Route {
        methods: "POST",
        path: "/api/kanban/cards/{id}/start",
        kind: "api",
        lan: true,
        guard: SECRET,
        what: "Start a card's agent run now.",
    },
    Route {
        methods: "GET",
        path: "/api/kanban/cards/{id}/events",
        kind: "api",
        lan: true,
        guard: SECRET,
        what: "A card's event log.",
    },
    Route {
        methods: "GET PUT",
        path: "/api/kanban/prompts/{status}",
        kind: "api",
        lan: true,
        guard: SECRET,
        what: "Read or replace a status prompt.",
    },
    Route {
        methods: "GET POST",
        path: "/api/lounge",
        kind: "api",
        lan: true,
        guard: SECRET,
        what: "AI Lounge: newest 50 notes, or post one.",
    },
    Route {
        methods: "GET POST",
        path: "/api/tasks",
        kind: "api",
        lan: true,
        guard: SECRET,
        what: "Scheduled tasks: list, or add a prompt run every N s.",
    },
    Route {
        methods: "DELETE",
        path: "/api/tasks/{id}",
        kind: "api",
        lan: true,
        guard: SECRET,
        what: "Stop a scheduled task.",
    },
    Route {
        methods: "GET",
        path: "/work",
        kind: "page",
        lan: true,
        guard: HOST,
        what: "Azure Boards Sprint Taskboard mirror (read-only, CSP without inline script).",
    },
    Route {
        methods: "GET",
        path: "/work.js",
        kind: "file",
        lan: true,
        guard: HOST,
        what: "The /work page script.",
    },
    Route {
        methods: "GET",
        path: "/api/work/tree",
        kind: "api",
        lan: true,
        guard: SECRET,
        what: "Synced Team > Project > sprints with synced_at and last_error.",
    },
    Route {
        methods: "GET",
        path: "/api/work/board",
        kind: "api",
        lan: true,
        guard: SECRET,
        what: "One sprint's swimlanes (?scope=&sprint=).",
    },
    Route {
        methods: "GET",
        path: "/api/work/items/{id}",
        kind: "api",
        lan: true,
        guard: SECRET,
        what: "Work item detail, HTML sanitized.",
    },
    Route {
        methods: "POST",
        path: "/api/work/sync",
        kind: "api",
        lan: true,
        guard: SECRET,
        what: "Start a !work sync (202; 409 while one runs).",
    },
    Route {
        methods: "GET",
        path: "/api/work/attachments/{guid}",
        kind: "api",
        lan: true,
        guard: SECRET,
        what: "Azure DevOps attachment via the PAT, cached; UUID only.",
    },
    Route {
        methods: "POST",
        path: "/v1/chat/completions",
        kind: "api",
        lan: false,
        guard: LOOPBACK,
        what: "cc-api: OpenAI chat completions on the Claude account (when enabled).",
    },
    Route {
        methods: "GET",
        path: "/v1/models",
        kind: "api",
        lan: false,
        guard: LOOPBACK,
        what: "cc-api: model list (when enabled).",
    },
    Route {
        methods: "POST",
        path: "/v1/web_search",
        kind: "api",
        lan: false,
        guard: LOOPBACK,
        what: "cc-api: Anthropic web search on the Claude account, for the harness web_search tool (when enabled).",
    },
    Route {
        methods: "POST",
        path: "/api/memory/mem-search",
        kind: "api",
        lan: false,
        guard: BEARER,
        what: "Memory search for the memory MCP server.",
    },
    Route {
        methods: "GET",
        path: "/api/memory/observations/by-file",
        kind: "api",
        lan: false,
        guard: BEARER,
        what: "Observations touching given files (read gate).",
    },
    Route {
        methods: "POST",
        path: "/api/keep/start",
        kind: "api",
        lan: false,
        guard: KEEP,
        what: "Keeper: start a named process that outlives the turn (when [keep] enabled).",
    },
    Route {
        methods: "GET",
        path: "/api/keep/list",
        kind: "api",
        lan: false,
        guard: KEEP,
        what: "Keeper: the thread's kept processes.",
    },
    Route {
        methods: "POST",
        path: "/api/keep/stop",
        kind: "api",
        lan: false,
        guard: KEEP,
        what: "Keeper: stop one of the thread's kept processes.",
    },
    Route {
        methods: "GET",
        path: "/api/keep/log",
        kind: "api",
        lan: false,
        guard: KEEP,
        what: "Keeper: tail of a kept process's log (?name=&lines=).",
    },
    Route {
        methods: "GET",
        path: "/files/{token}",
        kind: "file",
        lan: true,
        guard: LINK,
        what: "Download link of a file over Discord's upload cap (send_file; expires).",
    },
    Route {
        methods: "POST",
        path: "/grok/v1/chat/completions",
        kind: "api",
        lan: true,
        guard: PROXY,
        what: "grok-api: OpenAI chat completions on the Grok CLI login (when enabled).",
    },
    Route {
        methods: "GET",
        path: "/grok/v1/models",
        kind: "api",
        lan: true,
        guard: PROXY,
        what: "grok-api: chat model list.",
    },
    Route {
        methods: "GET",
        path: "/grok/v1/usage",
        kind: "api",
        lan: true,
        guard: PROXY,
        what: "grok-api: the plan's billing/credits, passed through.",
    },
    Route {
        methods: "POST",
        path: "/grok/v1/images/generations",
        kind: "api",
        lan: true,
        guard: PROXY,
        what: "grok-api: text to image on the SuperGrok login.",
    },
    Route {
        methods: "POST",
        path: "/grok/v1/images/edits",
        kind: "api",
        lan: true,
        guard: PROXY,
        what: "grok-api: image(s) + prompt to image.",
    },
    Route {
        methods: "POST",
        path: "/grok/v1/videos/generations",
        kind: "api",
        lan: true,
        guard: PROXY,
        what: "grok-api: start a video job; answers request_id.",
    },
    Route {
        methods: "GET",
        path: "/grok/v1/videos/{id}",
        kind: "api",
        lan: true,
        guard: PROXY,
        what: "grok-api: poll a video job until done.",
    },
    Route {
        methods: "POST",
        path: "/chatgpt/v1/chat/completions",
        kind: "api",
        lan: true,
        guard: PROXY,
        what: "chatgpt-api: OpenAI chat completions on the Codex CLI ChatGPT login (when enabled).",
    },
    Route {
        methods: "GET",
        path: "/chatgpt/v1/models",
        kind: "api",
        lan: true,
        guard: PROXY,
        what: "chatgpt-api: model list.",
    },
    Route {
        methods: "GET",
        path: "/chatgpt/v1/usage",
        kind: "api",
        lan: true,
        guard: PROXY,
        what: "chatgpt-api: 5h/7d usage windows, passed through.",
    },
    Route {
        methods: "POST",
        path: "/opencode/v1/chat/completions",
        kind: "api",
        lan: true,
        guard: PROXY,
        what: "opencode-api: OpenAI chat completions on the OpenCode Go key (when enabled).",
    },
    Route {
        methods: "GET",
        path: "/opencode/v1/models",
        kind: "api",
        lan: true,
        guard: PROXY,
        what: "opencode-api: model list.",
    },
    Route {
        methods: "POST",
        path: "/claude_api/v1/chat/completions",
        kind: "api",
        lan: true,
        guard: PROXY,
        what: "claude-api: OpenAI chat completions on the caller's Anthropic API key (when enabled).",
    },
];

/// `GET /docs` and `GET /openapi.yaml` behind the shared web guard (no secret: neither holds
/// data).
pub fn routes(port: u16) -> Router {
    let guard = move |req: Request, next: Next| async move {
        match crate::kanban_api::local_check(&req, port, "") {
            Ok(()) => next.run(req).await,
            Err((reason, response)) => {
                tracing::warn!(path = req.uri().path(), reason, "web-docs: rejected");
                response
            }
        }
    };
    Router::new()
        .route("/docs", get(|| async { Html(page()).into_response() }))
        .route(
            "/openapi.yaml",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "application/yaml; charset=utf-8")],
                    OPENAPI,
                )
                    .into_response()
            }),
        )
        .layer(middleware::from_fn(guard))
}

/// The HTML table of [`ROUTES`].
pub fn page() -> String {
    let rows: String = ROUTES
        .iter()
        .map(|r| {
            let path = if r.kind != "api" {
                format!("<a href=\"{0}\"><code>{0}</code></a>", r.path)
            } else {
                format!("<code>{}</code>", r.path)
            };
            let lan = if r.lan { "yes" } else { "no (loopback only)" };
            format!(
                "<tr><td>{}</td><td>{path}</td><td>{}</td><td>{lan}</td><td>{}</td><td>{}</td></tr>\n",
                r.methods, r.kind, r.guard, r.what
            )
        })
        .collect();
    format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>Saengharness routes</title>\
         <style>body{{font-family:sans-serif;margin:2em}}table{{border-collapse:collapse}}\
         td,th{{border:1px solid #ccc;padding:4px 8px;text-align:left;vertical-align:top}}</style>\
         </head><body><h1>Saengharness web routes</h1>\
         <p>Loopback (127.0.0.1, localhost): no password. LAN: <code>[saengharness] lan_password</code> \
         as HTTP Basic, or <code>Authorization: Bearer &lt;[saengharness] api_secret&gt;</code>, when set. \
         Machine-readable spec: <a href=\"/openapi.yaml\"><code>/openapi.yaml</code></a>. \
         Details: docs/web-routes.md.</p>\
         <table><tr><th>Method</th><th>Path</th><th>Kind</th><th>LAN</th><th>Guard</th>\
         <th>What</th></tr>\n{rows}</table></body></html>"
    )
}
