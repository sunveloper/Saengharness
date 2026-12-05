//! Keeper wiring (docs/designs/agy-usage.md Part 2, K1/K2/K4/K8): the loopback HTTP route
//! `/api/keep/*` on the web server, the per-thread token map, the turn env and the CLI client
//! behind `saengharness keep ...`.
//!
//! Auth: `Authorization: Bearer <thread token>`. A token is minted per thread (in memory only,
//! never logged) and maps to exactly one thread id, so a thread sees and stops only its own
//! processes (another thread's name answers 404).
//! ponytail: a kept process gets the bot's sanitized env (`cli_env`), not the turn's per-backend
//! extras; add them when a kept process needs the memory/ctx vars.
//! ponytail: the command check is `common::rule_hook::command_hits` (R4-R5, no turn context) plus
//! a `deploy` word; the harness shell guard needs a turn context and is not callable here.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use axum::Router;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Extension, Query, Request, State};
use axum::http::{StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use common::config::{Settings, keys};
use serde::Deserialize;
use serde_json::{Value, json};
use subtle::ConstantTimeEq;

use super::{KeepError, Keeper, KeeperLimits, KeptState};

/// Route base path.
pub const BASE: &str = "/api/keep";
/// Turn env: the API base URL.
pub const URL_ENV: &str = "SAENGHARNESS_KEEP_URL";
/// Turn env: this thread's bearer token.
pub const TOKEN_ENV: &str = "SAENGHARNESS_KEEP_TOKEN";
/// Turn env: the bot exe (`<exe> keep ...`), slashed.
pub const EXE_ENV: &str = "SAENGHARNESS_KEEP_EXE";
/// Turn-prompt hint (K7); English only, prompts to backends never follow the UI language.
pub const PROMPT_LINE: &str = "[Processes you start end with this turn. To keep one running (dev server, watcher), run \"$SAENGHARNESS_KEEP_EXE\" keep start <name> -- <cmd>; read its output with keep log <name>; stop it with keep stop <name> when done.]";
const MAX_BODY_BYTES: usize = 64 * 1024;
const LOG_LINES_DEFAULT: usize = 50;
const LOG_LINES_MAX: usize = 1000;
const CLI_TIMEOUT: Duration = Duration::from_secs(30);

/// The turn-prompt line when the keeper is on.
pub fn prompt_line(enabled: bool) -> Option<&'static str> {
    enabled.then_some(PROMPT_LINE)
}

/// The limits the `KEEP_*` settings give.
pub fn limits_from(settings: &Settings) -> KeeperLimits {
    KeeperLimits {
        max_per_thread: settings.int(keys::KEEP_MAX_PER_THREAD, 1, 100) as usize,
        max_total: settings.int(keys::KEEP_MAX_TOTAL, 1, 1000) as usize,
        idle_ttl: Duration::from_secs(settings.int(keys::KEEP_IDLE_TTL_MIN, 1, 10_080) as u64 * 60),
        log_max_bytes: settings.int(keys::KEEP_LOG_MAX_MB, 1, 1024) as u64 * 1024 * 1024,
    }
}

struct ThreadCtx {
    token: String,
    /// Default cwd of a start: the thread's turn cwd.
    cwd: PathBuf,
    /// A start's cwd must sit inside one of these.
    roots: Vec<PathBuf>,
}

/// The keeper plus its thread tokens; shared by the route, the turn env and shutdown.
pub struct KeepService {
    /// The registry.
    pub keeper: Arc<Keeper>,
    port: u16,
    enabled: bool,
    threads: Mutex<HashMap<u64, ThreadCtx>>,
}

// ponytail: process-global like `memory_api::ENDPOINT` so `Deps` needs no new field; one web
// server per process. Upgrade: a field on `Deps` once its test constructors share a builder.
static SERVICE: OnceLock<Arc<KeepService>> = OnceLock::new();

/// Publish the running service (first call wins).
pub fn install(service: Arc<KeepService>) {
    // silent-ok: OnceLock::set only fails when already set; one server per process
    let _ = SERVICE.set(service);
}

/// The running service, `None` when the keeper is off or the web server is not up.
pub fn service() -> Option<&'static Arc<KeepService>> {
    SERVICE.get()
}

/// Turn env for `thread` from the running service; empty when none. Also touches the thread.
pub fn turn_env(thread: u64, cwd: &Path, repo: Option<&Path>, exe: &Path) -> Vec<(String, String)> {
    service().map_or_else(Vec::new, |s| s.turn_env(thread, cwd, repo, exe))
}

/// Stop every kept process (bot shutdown).
pub fn stop_all_on_shutdown() {
    if let Some(s) = service() {
        let n = s.keeper.stop_all("shutdown");
        tracing::info!(op = "keep.shutdown", stopped = n, "keeper: shutdown sweep");
    }
}

impl KeepService {
    /// `port` = the bound web port; `enabled` false = no env, every call refused.
    pub fn new(keeper: Arc<Keeper>, port: u16, enabled: bool) -> Self {
        Self {
            keeper,
            port,
            enabled,
            threads: Mutex::new(HashMap::new()),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<u64, ThreadCtx>> {
        self.threads.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `SAENGHARNESS_KEEP_URL|TOKEN|EXE` for a turn of `thread` (empty when disabled). Records
    /// the thread's cwd and allowed roots (its turn cwd, repo and `<repo>-wt` worktrees) and
    /// resets its idle clock.
    pub fn turn_env(
        &self,
        thread: u64,
        cwd: &Path,
        repo: Option<&Path>,
        exe: &Path,
    ) -> Vec<(String, String)> {
        if !self.enabled {
            return Vec::new();
        }
        let mut roots = vec![cwd.to_path_buf()];
        if let Some(repo) = repo {
            roots.push(repo.to_path_buf());
            if let (Some(parent), Some(name)) = (repo.parent(), repo.file_name()) {
                roots.push(parent.join(format!("{}-wt", name.to_string_lossy())));
            }
        }
        let token = {
            let mut threads = self.lock();
            let ctx = threads.entry(thread).or_insert_with(|| ThreadCtx {
                token: crate::memory_api::new_token(),
                cwd: PathBuf::new(),
                roots: Vec::new(),
            });
            ctx.cwd = cwd.to_path_buf();
            ctx.roots = roots;
            ctx.token.clone()
        };
        self.keeper.touch(thread);
        tracing::info!(op = "keep.env", thread, "keeper: turn env built");
        vec![
            (URL_ENV.into(), format!("http://127.0.0.1:{}", self.port)),
            (TOKEN_ENV.into(), token),
            (EXE_ENV.into(), crate::ctx::slashed(&exe.to_string_lossy())),
        ]
    }

    /// The thread owning `bearer`; compares every token in constant time.
    fn thread_of(&self, bearer: &str) -> Option<u64> {
        let mut found = None;
        for (thread, ctx) in self.lock().iter() {
            if bool::from(bearer.as_bytes().ct_eq(ctx.token.as_bytes())) {
                found = Some(*thread);
            }
        }
        found
    }

    fn start_ctx(&self, thread: u64) -> Option<(PathBuf, Vec<PathBuf>)> {
        self.lock()
            .get(&thread)
            .map(|c| (c.cwd.clone(), c.roots.clone()))
    }
}

#[derive(Clone, Copy)]
struct Thread(u64);

/// The routes, mounted on the web server by `lifecycle::wiring`.
pub fn routes(service: Arc<KeepService>) -> Router {
    Router::new()
        .route(&format!("{BASE}/start"), post(start))
        .route(&format!("{BASE}/list"), get(list))
        .route(&format!("{BASE}/stop"), post(stop))
        .route(&format!("{BASE}/log"), get(log))
        .layer(middleware::from_fn_with_state(service.clone(), guard))
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
        .with_state(service)
}

fn error(status: StatusCode, message: &str) -> Response {
    (status, axum::Json(json!({"error": message}))).into_response()
}

/// Host/Origin/content-type check, then the thread token (401 without a valid one).
async fn guard(State(svc): State<Arc<KeepService>>, mut req: Request, next: Next) -> Response {
    if let Err((reason, response)) = crate::kanban_api::local_check(&req, svc.port, "") {
        tracing::warn!(path = req.uri().path(), reason, "keep-api: rejected");
        return response;
    }
    let bearer = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|a| a.strip_prefix("Bearer "))
        .unwrap_or("");
    let Some(thread) = svc.enabled.then(|| svc.thread_of(bearer)).flatten() else {
        tracing::warn!(
            path = req.uri().path(),
            reason = "bearer",
            "keep-api: rejected"
        );
        return error(StatusCode::UNAUTHORIZED, "unauthorized");
    };
    svc.keeper.touch(thread);
    req.extensions_mut().insert(Thread(thread));
    next.run(req).await
}

fn status_of(err: &KeepError) -> StatusCode {
    match err {
        KeepError::NotFound(_) => StatusCode::NOT_FOUND,
        KeepError::Duplicate { .. } => StatusCode::CONFLICT,
        KeepError::Spawn(_) => StatusCode::INTERNAL_SERVER_ERROR,
        _ => StatusCode::BAD_REQUEST,
    }
}

fn keep_error(err: &KeepError) -> Response {
    error(status_of(err), &err.to_string())
}

/// Why `program args` may not be kept, `None` = allowed (K4).
pub fn refused_command(program: &str, args: &[String]) -> Option<String> {
    let parts = std::iter::once(program).chain(args.iter().map(String::as_str));
    let line =
        shlex::try_join(parts.clone()).unwrap_or_else(|_| parts.collect::<Vec<_>>().join(" "));
    // R6 (full suite / build) is a per-turn owner-prompt rule: a dev server may build.
    let hits = common::rule_hook::command_hits(&[&line], "", "", false, &[]);
    if let Some((rule, found)) = hits.iter().find(|(rule, _)| *rule != "R6") {
        return Some(format!("{rule} ({})", found.join(", ")));
    }
    line.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .any(|w| w == "deploy")
        .then(|| "deploy word".to_string())
}

#[derive(Deserialize)]
struct StartReq {
    name: String,
    cwd: Option<String>,
    program: String,
    #[serde(default)]
    args: Vec<String>,
}

async fn start(
    State(svc): State<Arc<KeepService>>,
    Extension(Thread(thread)): Extension<Thread>,
    body: Bytes,
) -> Response {
    let req: StartReq = match serde_json::from_slice(&body) {
        Ok(req) => req,
        Err(e) => return error(StatusCode::BAD_REQUEST, &format!("invalid JSON: {e}")),
    };
    if req.program.trim().is_empty() {
        return error(StatusCode::BAD_REQUEST, "program is empty");
    }
    if let Some(rule) = refused_command(&req.program, &req.args) {
        tracing::error!(
            op = "keep.start", outcome = "refused", reason = "command", thread, name = %req.name,
            rule = %rule, "keeper: start refused"
        );
        return error(
            StatusCode::FORBIDDEN,
            &format!("command refused by the owner's rules: {rule}"),
        );
    }
    let Some((turn_cwd, roots)) = svc.start_ctx(thread) else {
        return error(StatusCode::UNAUTHORIZED, "unauthorized");
    };
    let cwd = match req.cwd.as_deref().filter(|c| !c.trim().is_empty()) {
        Some(c) => turn_cwd.join(c), // an absolute `c` replaces the base
        None => turn_cwd,
    };
    let env = crate::runner::cli_env(std::env::vars(), &[], "", false);
    let done = tokio::task::spawn_blocking(move || {
        svc.keeper.start(
            thread,
            &req.name,
            &cwd,
            &req.program,
            &req.args,
            &env,
            &roots,
        )
    })
    .await;
    match done {
        Ok(Ok(kept)) => axum::Json(json!({
            "name": kept.name, "pid": kept.pid, "log": kept.log.to_string_lossy(),
        }))
        .into_response(),
        Ok(Err(err)) => keep_error(&err),
        Err(e) => {
            tracing::error!(op = "keep.start", thread, error = %e, "keeper: start task failed");
            error(StatusCode::INTERNAL_SERVER_ERROR, "start failed")
        }
    }
}

async fn list(
    State(svc): State<Arc<KeepService>>,
    Extension(Thread(thread)): Extension<Thread>,
) -> Response {
    let rows = tokio::task::spawn_blocking(move || svc.keeper.list(thread))
        .await
        .unwrap_or_default(); // silent-ok: a panicked list shows nothing; the panic is in the log
    let rows: Vec<Value> = rows
        .iter()
        .map(|i| {
            let state = match i.state {
                KeptState::Running => "running".to_string(),
                KeptState::Exited(Some(code)) => format!("exited code={code}"),
                KeptState::Exited(None) => "exited".to_string(),
            };
            let up = i.started.elapsed().map_or(0, |d| d.as_secs());
            json!({
                "name": i.name, "pid": i.pid, "state": state, "uptime_s": up,
                "log": i.log.to_string_lossy(),
            })
        })
        .collect();
    axum::Json(json!({"processes": rows})).into_response()
}

#[derive(Deserialize)]
struct StopReq {
    name: String,
}

async fn stop(
    State(svc): State<Arc<KeepService>>,
    Extension(Thread(thread)): Extension<Thread>,
    body: Bytes,
) -> Response {
    let req: StopReq = match serde_json::from_slice(&body) {
        Ok(req) => req,
        Err(e) => return error(StatusCode::BAD_REQUEST, &format!("invalid JSON: {e}")),
    };
    let done =
        tokio::task::spawn_blocking(move || svc.keeper.stop(thread, &req.name, "stop")).await;
    match done {
        Ok(Ok(info)) => axum::Json(json!({"name": info.name, "pid": info.pid})).into_response(),
        Ok(Err(err)) => keep_error(&err),
        Err(e) => {
            tracing::error!(op = "keep.stop", thread, error = %e, "keeper: stop task failed");
            error(StatusCode::INTERNAL_SERVER_ERROR, "stop failed")
        }
    }
}

async fn log(
    State(svc): State<Arc<KeepService>>,
    Extension(Thread(thread)): Extension<Thread>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let Some(name) = query.get("name").cloned() else {
        return error(StatusCode::BAD_REQUEST, "name is required");
    };
    let lines = query
        .get("lines")
        .and_then(|l| l.parse().ok())
        .unwrap_or(LOG_LINES_DEFAULT)
        .clamp(1, LOG_LINES_MAX);
    let done = tokio::task::spawn_blocking(move || svc.keeper.log_tail(thread, &name, lines)).await;
    match done {
        Ok(Ok(text)) => axum::Json(json!({"text": text})).into_response(),
        Ok(Err(err)) => keep_error(&err),
        Err(e) => {
            tracing::error!(op = "keep.log", thread, error = %e, "keeper: log task failed");
            error(StatusCode::INTERNAL_SERVER_ERROR, "log failed")
        }
    }
}

/// One `saengharness keep` call.
#[derive(Clone, Debug)]
pub enum CliOp {
    /// `keep start <name> [--cwd d] -- <program> [args...]`.
    Start {
        name: String,
        cwd: Option<String>,
        command: Vec<String>,
    },
    /// `keep list`.
    List,
    /// `keep stop <name>`.
    Stop(String),
    /// `keep log <name> [--tail N]`.
    Log { name: String, tail: usize },
}

/// Run `op` against the API named by the env (`lookup`: var name to value). Returns the exit code
/// and the text to print; blocking, never call it on a tokio worker thread.
pub fn cli(lookup: &dyn Fn(&str) -> Option<String>, op: &CliOp) -> (i32, String) {
    let var = |k: &str| lookup(k).filter(|v| !v.trim().is_empty());
    let (Some(url), Some(token)) = (var(URL_ENV), var(TOKEN_ENV)) else {
        tracing::error!(op = "keep.cli", outcome = "no_env", "keep: env missing");
        return (
            2,
            format!(
                "keep: {URL_ENV} or {TOKEN_ENV} not set (keeper off, or not run from a bot turn)"
            ),
        );
    };
    let auth = format!("Bearer {}", token.trim());
    let base = format!("{}{BASE}", url.trim().trim_end_matches('/'));
    let (path, body): (String, Option<Value>) = match op {
        CliOp::Start { name, cwd, command } => {
            let Some((program, args)) = command.split_first() else {
                return (
                    2,
                    "keep start: no program given (use `-- <program> [args]`)".into(),
                );
            };
            (
                format!("{base}/start"),
                Some(json!({"name": name, "cwd": cwd, "program": program, "args": args})),
            )
        }
        CliOp::List => (format!("{base}/list"), None),
        CliOp::Stop(name) => (format!("{base}/stop"), Some(json!({"name": name}))),
        CliOp::Log { name, tail } => {
            let query = form_urlencoded::Serializer::new(String::new())
                .append_pair("name", name)
                .append_pair("lines", &tail.to_string())
                .finish();
            (format!("{base}/log?{query}"), None)
        }
    };
    let (status, text) = match crate::memory_api::http(&path, &auth, body.as_ref(), CLI_TIMEOUT) {
        Ok(got) => got,
        Err(e) => {
            tracing::error!(op = "keep.cli", outcome = "transport", error = %e, "keep: request failed");
            return (1, format!("keep: bot API unreachable: {e}"));
        }
    };
    let json: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    if status != 200 {
        let reason = json
            .get("error")
            .and_then(Value::as_str)
            .map_or_else(|| format!("HTTP {status}"), str::to_owned);
        tracing::error!(op = "keep.cli", outcome = "refused", status, reason = %reason, "keep: refused");
        return (1, format!("keep: {reason}"));
    }
    let field = |k: &str| {
        json.get(k)
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    };
    let num = |v: &Value, k: &str| v.get(k).and_then(Value::as_u64).unwrap_or(0);
    let out = match op {
        CliOp::Start { .. } => format!(
            "kept {} pid={} log={}",
            field("name"),
            num(&json, "pid"),
            field("log")
        ),
        CliOp::Stop(name) => format!("stopped {name}"),
        CliOp::Log { .. } => field("text"),
        CliOp::List => {
            let rows = json.get("processes").and_then(Value::as_array);
            match rows.filter(|r| !r.is_empty()) {
                None => "no kept processes".to_string(),
                Some(rows) => rows
                    .iter()
                    .map(|r| {
                        let s = |k: &str| r.get(k).and_then(Value::as_str).unwrap_or("");
                        format!(
                            "{} pid={} state={} uptime={}s log={}",
                            s("name"),
                            num(r, "pid"),
                            s("state"),
                            num(r, "uptime_s"),
                            s("log")
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n"),
            }
        }
    };
    (0, out)
}
