//! `web_search`: the harness side of Claude Code `WebSearch` (`query`, `allowed_domains`,
//! `blocked_domains`, plus `keywords`). Backends in order, first success wins: the bot's cc-api
//! `POST /v1/web_search` (Anthropic server search on the thread's Claude account, env
//! [`CC_URL_ENV`] + [`CC_KEY_ENV`]), then [`surf`](super::surf) (keyless metasearch + page
//! passages). A cc-api 401/429 skips cc for the rest of the process. Rules:
//! docs/harness.md#web_search.

use std::sync::Mutex;
use std::time::Duration;

use common::llm::ToolDef;
use futures_util::future::BoxFuture;
use reqwest::Url;
use serde_json::{Value, json};

use super::surf::Surf;
use super::{Tool, ToolCtx, ToolError, coerce_to_array, expected, invalid, log};
use crate::log::Level;

const TOOL: &str = "web_search";
/// Env: the bot's cc-api search URL (`http://127.0.0.1:<port>/v1/web_search`); unset = skipped.
pub const CC_URL_ENV: &str = "SAENGHARNESS_WEB_SEARCH_CC_URL";
/// Env: bearer for [`CC_URL_ENV`] (the thread key, so the search bills the thread's account).
pub const CC_KEY_ENV: &str = "SAENGHARNESS_WEB_SEARCH_CC_KEY";
const TIMEOUT: Duration = Duration::from_secs(20);
const DEFAULT_MAX_RESULTS: usize = 10;
const MAX_RESULTS: usize = 20;
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Hit {
    pub title: String,
    pub url: String,
    pub snippet: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SearchArgs {
    pub query: String,
    pub allowed_domains: Vec<String>,
    pub blocked_domains: Vec<String>,
    pub max_results: usize,
    /// Terms a good answer would contain; weigh passage ranking (surf only).
    pub keywords: Vec<String>,
}

/// `host` equals `domain` or is a subdomain of it.
fn host_matches(host: &str, domain: &str) -> bool {
    let domain = domain
        .trim()
        .trim_start_matches("www.")
        .to_ascii_lowercase();
    let host = host.to_ascii_lowercase();
    let host = host.trim_start_matches("www.");
    !domain.is_empty() && (host == domain || host.ends_with(&format!(".{domain}")))
}

/// Keep hits inside `allowed` (when given) and outside `blocked`.
pub fn filter_hits(hits: Vec<Hit>, allowed: &[String], blocked: &[String]) -> Vec<Hit> {
    hits.into_iter()
        .filter(|h| {
            let host = Url::parse(&h.url)
                .ok()
                .and_then(|u| u.host_str().map(str::to_string))
                .unwrap_or_default(); // silent-ok: an unparseable URL has no host and fails `allowed`
            (allowed.is_empty() || allowed.iter().any(|d| host_matches(&host, d)))
                && !blocked.iter().any(|d| host_matches(&host, d))
        })
        .collect()
}

/// The query sent upstream: `site:` operators narrow the search before the local filter.
pub fn upstream_query(args: &SearchArgs) -> String {
    let mut q = args.query.trim().to_string();
    let sites: Vec<String> = args
        .allowed_domains
        .iter()
        .map(|d| format!("site:{}", d.trim()))
        .collect();
    if !sites.is_empty() {
        q.push_str(&format!(" ({})", sites.join(" OR ")));
    }
    for d in &args.blocked_domains {
        q.push_str(&format!(" -site:{}", d.trim()));
    }
    q
}

fn domains(input: &Value, key: &str, issues: &mut Vec<(String, String)>) -> Vec<String> {
    match coerce_to_array(input.get(key).cloned()) {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|v| match v {
                Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_string()),
                Value::String(_) => None,
                other => {
                    issues.push((key.into(), expected("string", Some(other))));
                    None
                }
            })
            .collect(),
        Some(other) => {
            issues.push((key.into(), expected("array", Some(&other))));
            Vec::new()
        }
    }
}

pub fn parse_args(input: &Value) -> Result<SearchArgs, ToolError> {
    let mut issues = Vec::new();
    let query = match input.get("query") {
        Some(Value::String(s)) if s.trim().chars().count() >= 2 => s.trim().to_string(),
        Some(Value::String(_)) => {
            issues.push(("query".into(), "Query must be at least 2 characters".into()));
            String::new()
        }
        other => {
            issues.push(("query".into(), expected("string", other)));
            String::new()
        }
    };
    let allowed_domains = domains(input, "allowed_domains", &mut issues);
    let blocked_domains = domains(input, "blocked_domains", &mut issues);
    let keywords = domains(input, "keywords", &mut issues);
    let max_results = match input.get("max_results") {
        None => DEFAULT_MAX_RESULTS,
        Some(Value::Number(n)) => (n.as_f64().unwrap_or(0.0) as usize).clamp(1, MAX_RESULTS), // silent-ok: serde numbers always convert
        other => {
            issues.push(("max_results".into(), expected("number", other)));
            DEFAULT_MAX_RESULTS
        }
    };
    if !issues.is_empty() {
        return Err(invalid(TOOL, &issues, None));
    }
    Ok(SearchArgs {
        query,
        allowed_domains,
        blocked_domains,
        max_results,
        keywords,
    })
}

/// One search backend.
#[derive(Debug, Clone, PartialEq)]
pub enum Backend {
    /// The bot's cc-api `POST /v1/web_search` (url, bearer).
    Claude { url: String, key: String },
    /// Keyless metasearch + passages ([`Surf`]).
    Surf(Surf),
}

impl Backend {
    fn name(&self) -> &'static str {
        match self {
            Self::Claude { .. } => "claude",
            Self::Surf(_) => "surf",
        }
    }
}

/// The chain the env selects: cc-api when configured, then surf.
pub fn backends_from(var: impl Fn(&str) -> Option<String>) -> Vec<Backend> {
    let set = |name: &str| {
        var(name)
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
    };
    let mut chain = Vec::new();
    if let Some(url) = set(CC_URL_ENV) {
        chain.push(Backend::Claude {
            url,
            key: set(CC_KEY_ENV).unwrap_or_default(), // silent-ok: cc-api bills effective_dir without a key
        });
    }
    chain.push(Backend::Surf(Surf::default()));
    chain
}

/// A cc-api failure: HTTP status when the server answered.
#[derive(Debug)]
struct CcError {
    status: Option<u16>,
    message: String,
}

/// cc-api statuses that stay bad for the run (login gone, account limit): skip cc afterwards.
fn is_dead(status: Option<u16>) -> bool {
    matches!(status, Some(401 | 429))
}

pub struct WebSearch {
    backends: Option<Vec<Backend>>,
    /// Set after a cc-api 401/429: the status; later calls in this process go straight to surf.
    cc_dead: Mutex<Option<u16>>,
}

impl Default for WebSearch {
    /// The chain is read from env per call: the bot sets it per turn.
    fn default() -> Self {
        Self {
            backends: None,
            cc_dead: Mutex::new(None),
        }
    }
}

impl WebSearch {
    pub fn with_backends(backends: Vec<Backend>) -> Self {
        Self {
            backends: Some(backends),
            ..Self::default()
        }
    }

    /// Run one search over the chain; always a JSON result string. Every backend failed =
    /// `errorMessage` naming each failure.
    pub async fn search(&self, args: &SearchArgs) -> String {
        let chain = self
            .backends
            .clone()
            .unwrap_or_else(|| backends_from(|k| std::env::var(k).ok()));
        let client = match reqwest::Client::builder().timeout(TIMEOUT).build() {
            Ok(c) => c,
            Err(e) => {
                return json!({"query": args.query, "errorMessage": format!("Search client failed: {e}")})
                    .to_string();
            }
        };
        let mut errors = Vec::new();
        let mut warnings: Vec<String> = Vec::new();
        for backend in &chain {
            let started = std::time::Instant::now();
            let ms = || started.elapsed().as_millis() as u64;
            match backend {
                Backend::Claude { url, key } => {
                    let dead = *self.cc_dead.lock().unwrap_or_else(|p| p.into_inner());
                    if let Some(status) = dead {
                        warnings.push(format!(
                            "claude skipped (HTTP {status} earlier in this run)"
                        ));
                        continue;
                    }
                    match claude(&client, url, key, args).await {
                        Ok(hits) => {
                            let mut hits =
                                filter_hits(hits, &args.allowed_domains, &args.blocked_domains);
                            hits.truncate(args.max_results);
                            log(
                                Level::Info,
                                "web_search: done",
                                json!({"backend": "claude", "results": hits.len(), "ms": ms()}),
                            );
                            return json!({"query": args.query, "source": "claude", "results": hits})
                                .to_string();
                        }
                        Err(e) => {
                            if is_dead(e.status) {
                                *self.cc_dead.lock().unwrap_or_else(|p| p.into_inner()) = e.status;
                                log(
                                    Level::Info,
                                    "web_search: cc skipped for this run",
                                    json!({"status": e.status}),
                                );
                            }
                            self.failed(backend, &e.message, ms(), &mut errors);
                        }
                    }
                }
                Backend::Surf(surf) => match surf.search(args).await {
                    Ok(found) => {
                        log(
                            Level::Info,
                            "web_search: done",
                            json!({"backend": "surf", "results": found.results.len(),
                                   "passages": found.passages.len(), "tier": found.tier,
                                   "skipped": found.skipped.len(), "ms": ms()}),
                        );
                        let mut v = json!({"query": args.query, "source": "surf"});
                        if let (Some(obj), Ok(Value::Object(extra))) =
                            (v.as_object_mut(), serde_json::to_value(&found))
                        {
                            obj.extend(extra);
                        }
                        if !warnings.is_empty() || !errors.is_empty() {
                            let all: Vec<String> = warnings
                                .iter()
                                .chain(&errors)
                                .cloned()
                                .chain(found.warnings)
                                .collect();
                            v["warnings"] = json!(all);
                        }
                        return v.to_string();
                    }
                    Err(e) => self.failed(backend, &e, ms(), &mut errors),
                },
            }
        }
        json!({"query": args.query, "errorMessage": format!("Every search backend failed ({}). Try again later or open a known URL with read_url.", errors.join("; "))})
            .to_string()
    }

    fn failed(&self, backend: &Backend, e: &str, ms: u64, errors: &mut Vec<String>) {
        log(
            Level::Warn,
            "web_search: backend failed",
            json!({"backend": backend.name(), "error": e, "ms": ms}),
        );
        errors.push(format!("{}: {e}", backend.name()));
    }
}

async fn claude(
    client: &reqwest::Client,
    url: &str,
    key: &str,
    args: &SearchArgs,
) -> Result<Vec<Hit>, CcError> {
    let err = |status: Option<u16>, message: String| CcError { status, message };
    let payload = json!({
        "query": args.query,
        "allowed_domains": args.allowed_domains,
        "blocked_domains": args.blocked_domains,
    });
    let mut req = client
        .post(url)
        .header("content-type", "application/json")
        .body(payload.to_string());
    if !key.is_empty() {
        req = req.bearer_auth(key);
    }
    let response = req
        .send()
        .await
        .map_err(|e| err(None, format!("request failed: {e}")))?;
    let status = response.status();
    let code = status.as_u16();
    let text = response
        .text()
        .await
        .map_err(|e| err(Some(code), format!("HTTP {code}: unreadable body: {e}")))?;
    let body = serde_json::from_str::<Value>(&text);
    if !status.is_success() {
        let message = body
            .as_ref()
            .ok()
            .and_then(|b| b.pointer("/error/message"))
            .and_then(Value::as_str)
            .unwrap_or(""); // silent-ok: the status alone still explains the failure
        return Err(err(
            Some(code),
            format!("HTTP {code}: {}", head(message, 200)),
        ));
    }
    let body = body.map_err(|e| err(Some(code), format!("HTTP {code}: not JSON: {e}")))?;
    serde_json::from_value::<Vec<HitIn>>(body.get("results").cloned().unwrap_or(Value::Null))
        .map(|v| v.into_iter().map(Hit::from).collect())
        .map_err(|e| err(Some(code), format!("bad results: {e}")))
}

#[derive(serde::Deserialize)]
struct HitIn {
    title: String,
    url: String,
    #[serde(default)]
    snippet: String,
}

impl From<HitIn> for Hit {
    fn from(h: HitIn) -> Self {
        Self {
            title: h.title,
            url: h.url,
            snippet: h.snippet,
        }
    }
}

fn head(s: &str, n: usize) -> String {
    common::text::clip_chars(s, n).to_owned()
}

impl Tool for WebSearch {
    fn def(&self) -> ToolDef {
        ToolDef {
            name: TOOL.into(),
            description: Some(DESCRIPTION.into()),
            parameters: json!({
                "type": "object",
                "properties": {
                    "query": {"type": "string", "minLength": 2, "description": "The search query."},
                    "allowed_domains": {"type": "array", "items": {"type": "string"}, "description": "Only return results from these domains (subdomains included), e.g. [\"docs.rs\"]."},
                    "blocked_domains": {"type": "array", "items": {"type": "string"}, "description": "Never return results from these domains."},
                    "keywords": {"type": "array", "items": {"type": "string"}, "description": "Terms a good answer would contain (API names, error codes, versions); they rank the returned passages."},
                    "max_results": {"type": "number", "default": DEFAULT_MAX_RESULTS, "description": "How many results to return (1-20, default 10)."}
                },
                "required": ["query"],
                "additionalProperties": false
            }),
        }
    }

    fn call<'a>(
        &'a self,
        input: Value,
        _ctx: &'a ToolCtx,
    ) -> BoxFuture<'a, Result<String, ToolError>> {
        Box::pin(async move {
            let args = parse_args(&input)?;
            Ok(self.search(&args).await)
        })
    }
}

const DESCRIPTION: &str = "Search the web for current information: library docs, error messages, release notes, anything newer than your training data. Returns up to 20 results as {title, url, snippet} and, when searched locally, `passages` from the top pages that match the query and keywords ({url, heading, text, matched 0-1}). Answer from the passages when they suffice; read a page in full with read_url. Narrow with allowed_domains / blocked_domains. Search with specific terms (exact error text, crate or package name plus version) rather than a whole sentence; give keywords a good answer would contain.";
