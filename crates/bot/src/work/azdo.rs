//! Azure DevOps REST client for `!work` (docs/daily-work.md): Basic PAT auth, WIQL queries, work
//! item details, the parent/sibling work plan, comments, and the two writes of the auto loop
//! (`System.State`, a `Related Work` hyperlink).

use std::collections::HashSet;
use std::sync::LazyLock;
use std::time::Duration;

use base64::Engine;
use regex::Regex;
use reqwest::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, RETRY_AFTER};
use reqwest::{Client, Method};
use serde_json::{Value, json};

/// States that never come back from the assigned query.
pub const EXCLUDED_STATES: [&str; 5] = ["Closed", "Done", "Removed", "Resolved", "Ready to test"];

/// Fields requested for every work item.
pub const FIELDS: [&str; 16] = [
    "System.Id",
    "System.Rev",
    "System.Title",
    "System.State",
    "System.WorkItemType",
    "System.Tags",
    "System.IterationPath",
    "System.AssignedTo",
    "System.Description",
    "Microsoft.VSTS.Common.AcceptanceCriteria",
    "Microsoft.VSTS.TCM.ReproSteps",
    "System.Parent",
    "Microsoft.VSTS.Common.Priority",
    "Microsoft.VSTS.Common.StackRank",
    "Microsoft.VSTS.TCM.SystemInfo",
    "System.CreatedBy",
];

/// `Content-Type` of a JSON Patch body (the work item write API rejects plain JSON).
pub const JSON_PATCH: &str = "application/json-patch+json";

/// How much of an error response body the WARN line and the error carry.
const ERROR_BODY_CHARS: usize = 300;

/// The `api-version` of the comments endpoint: the configured one, or its newest preview when it
/// is a GA version (owner 2026-11-20: `7.1` 400s — comments only ships as `7.1-preview.4`).
pub fn comments_version(api_version: &str) -> String {
    let version = api_version.trim();
    if version.is_empty() {
        return "7.1-preview.4".to_owned();
    }
    if version.contains("-preview") {
        return version.to_owned();
    }
    format!("{version}-preview.4")
}

const RETRY_STATUSES: [u16; 5] = [429, 500, 502, 503, 504];
const MAX_ATTEMPTS: u32 = 3;
const BATCH: usize = 200;

#[derive(Clone, Debug)]
pub struct AzdoConfig {
    pub org_url: String,
    pub project: String,
    pub team: String,
    pub pat: String,
    pub api_version: String,
    pub iteration_path: String,
    pub assignee: String,
    pub http_timeout: Duration,
    /// One backoff second; tests set it to zero.
    pub retry_unit: Duration,
}

impl AzdoConfig {
    pub fn configured(&self) -> bool {
        !self.org_url.is_empty() && !self.project.is_empty() && !self.pat.is_empty()
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct WorkItem {
    pub id: i64,
    pub rev: i64,
    pub title: String,
    pub state: String,
    pub work_item_type: String,
    pub tags: String,
    pub iteration_path: String,
    pub assigned_to: String,
    pub description: String,
    pub acceptance_criteria: String,
    pub repro_steps: String,
    pub web_url: String,
    pub parent_id: Option<i64>,
    pub priority: Option<i64>,
    pub stack_rank: Option<f64>,
    pub system_info: String,
    /// Display name of whoever created the card.
    pub created_by: String,
    /// `uniqueName` of the creator (the e-mail the auto loop filters on).
    pub created_by_mail: String,
}

/// One comment of a work item.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Comment {
    pub id: i64,
    pub author: String,
    pub text: String,
}

/// My cards under one parent (`None` = parentless or parent not readable), plus the parent's
/// other children and the children of my own cards.
#[derive(Clone, Debug, Default)]
pub struct WorkPlanGroup {
    pub parent: Option<WorkItem>,
    pub mine: Vec<WorkItem>,
    pub siblings: Vec<WorkItem>,
    /// Children of this group's own `mine` cards: the card a heading card is worked on
    /// (owner 2026-11-20).
    pub children: Vec<WorkItem>,
}

/// One team iteration: `name` (e.g. `Sp 8`), full `path`, and the raw `startDate`/`finishDate`
/// strings (empty when the iteration is pinned in config or AzDO has no dates).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Sprint {
    pub name: String,
    pub path: String,
    pub start: String,
    pub finish: String,
}

impl Sprint {
    /// A pinned `AZDO_ITERATION_PATH`: its last segment is the name, no dates.
    fn pinned(path: &str) -> Self {
        Self {
            name: path.rsplit('\\').next().unwrap_or(path).to_owned(),
            path: path.to_owned(),
            ..Self::default()
        }
    }

    /// A `work/teamsettings/iterations` node; None without a path.
    fn from_node(node: &Value) -> Option<Self> {
        let path = node["path"].as_str().filter(|p| !p.is_empty())?;
        // silent-ok: a missing date only drops the date range from the card's sprint line
        let text = |v: &Value| v.as_str().unwrap_or_default().to_owned();
        Some(Self {
            name: node["name"]
                .as_str()
                .filter(|n| !n.is_empty())
                .map_or_else(|| Self::pinned(path).name, str::to_owned),
            path: path.to_owned(),
            start: text(&node["attributes"]["startDate"]),
            finish: text(&node["attributes"]["finishDate"]),
        })
    }
}

#[derive(Debug, thiserror::Error)]
pub enum AzdoError {
    /// Bad or expired PAT.
    #[error("{0}")]
    Auth(String),
    #[error("{0}")]
    Other(String),
}

fn other(message: impl Into<String>) -> AzdoError {
    AzdoError::Other(message.into())
}

/// Percent-encodes everything but RFC 3986 unreserved characters.
pub fn quote(raw: &str) -> String {
    let mut out = String::new();
    for b in raw.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn query(pairs: &[(&str, &str)]) -> String {
    pairs
        .iter()
        .map(|(k, v)| format!("{}={}", quote(k), quote(v)))
        .collect::<Vec<_>>()
        .join("&")
}

/// A WIQL string literal: single quotes doubled.
pub fn wiql_literal(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

pub fn build_wiql(cfg: &AzdoConfig, iteration: &str) -> String {
    let assignee = if cfg.assignee.is_empty() {
        "@Me".to_owned()
    } else {
        wiql_literal(&cfg.assignee)
    };
    let states = EXCLUDED_STATES
        .iter()
        .map(|s| wiql_literal(s))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "SELECT [System.Id] FROM WorkItems WHERE [System.TeamProject] = @project \
         AND [System.IterationPath] UNDER {} AND [System.AssignedTo] = {assignee} \
         AND [System.State] NOT IN ({states}) ORDER BY [System.ChangedDate] DESC",
        wiql_literal(iteration)
    )
}

static LIST_ITEM: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)<\s*li(\s[^>]*)?>").expect("li regex"));
static BREAK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)<\s*/?\s*(br|p|div|tr|ul|ol|table|blockquote|h[1-6])(\s[^>]*)?/?\s*>")
        .expect("break regex")
});
static TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<[^>]+>").expect("tag regex"));
static ENTITY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"&(#x[0-9a-fA-F]+|#\d+|[a-zA-Z]+);").expect("entity regex"));
static BLANK_RUN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\n{3,}").expect("blank regex"));

fn unescape(text: &str) -> String {
    ENTITY
        .replace_all(text, |c: &regex::Captures<'_>| {
            let name = &c[1];
            let code = if let Some(hex) = name.strip_prefix("#x").or(name.strip_prefix("#X")) {
                u32::from_str_radix(hex, 16).ok()
            } else if let Some(dec) = name.strip_prefix('#') {
                dec.parse().ok()
            } else {
                match name {
                    "amp" => Some(38),
                    "lt" => Some(60),
                    "gt" => Some(62),
                    "quot" => Some(34),
                    "apos" => Some(39),
                    "nbsp" => Some(0xa0),
                    _ => None,
                }
            };
            code.and_then(char::from_u32)
                .map_or_else(|| c[0].to_owned(), String::from)
        })
        .into_owned()
}

/// An Azure DevOps rich-text field as plain text: block tags become line breaks, list items
/// become "- ", other tags are dropped.
pub fn html_to_text(raw: &str) -> String {
    if raw.is_empty() {
        return String::new();
    }
    let text = LIST_ITEM.replace_all(raw, "\n- ");
    let text = BREAK.replace_all(&text, "\n");
    let text = TAG.replace_all(&text, "");
    let text = unescape(&text)
        .replace('\u{a0}', " ")
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    let lines: Vec<&str> = text.split('\n').map(str::trim_end).collect();
    BLANK_RUN
        .replace_all(&lines.join("\n"), "\n\n")
        .trim()
        .to_owned()
}

pub fn opt_int(value: &Value) -> Option<i64> {
    match value {
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

pub fn opt_float(value: &Value) -> Option<f64> {
    match value {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

/// An identity field's e-mail (`uniqueName`), falling back to the display name.
pub fn identity_mail(value: &Value) -> String {
    let raw = |k: &str| value[k].as_str().unwrap_or("").trim().to_owned();
    let mail = raw("uniqueName");
    if !mail.is_empty() {
        return mail;
    }
    let display = raw("displayName");
    if !display.is_empty() {
        return display;
    }
    match value {
        Value::String(s) => s.trim().to_owned(),
        _ => String::new(),
    }
}

/// An identity field: `{displayName, uniqueName}` or a bare string.
pub fn identity_name(value: &Value) -> String {
    match value {
        Value::Object(_) => ["displayName", "uniqueName"]
            .iter()
            .filter_map(|k| value[*k].as_str())
            .map(str::trim)
            .find(|s| !s.is_empty())
            .unwrap_or("")
            .to_owned(),
        Value::String(s) => s.trim().to_owned(),
        _ => String::new(),
    }
}

/// One API work item; `None` without an id.
pub fn to_work_item(raw: &Value) -> Option<WorkItem> {
    let id = opt_int(&raw["id"])?;
    let f = &raw["fields"];
    let text = |key: &str| f[key].as_str().unwrap_or("").to_owned();
    Some(WorkItem {
        id,
        rev: opt_int(&raw["rev"])
            .or_else(|| opt_int(&f["System.Rev"]))
            .unwrap_or(0),
        title: text("System.Title").trim().to_owned(),
        state: text("System.State"),
        work_item_type: text("System.WorkItemType"),
        tags: text("System.Tags"),
        iteration_path: text("System.IterationPath"),
        assigned_to: identity_name(&f["System.AssignedTo"]),
        description: html_to_text(&text("System.Description")),
        acceptance_criteria: html_to_text(&text("Microsoft.VSTS.Common.AcceptanceCriteria")),
        repro_steps: html_to_text(&text("Microsoft.VSTS.TCM.ReproSteps")),
        web_url: String::new(),
        parent_id: opt_int(&f["System.Parent"]),
        priority: opt_int(&f["Microsoft.VSTS.Common.Priority"]),
        stack_rank: opt_float(&f["Microsoft.VSTS.Common.StackRank"]),
        system_info: html_to_text(&text("Microsoft.VSTS.TCM.SystemInfo")),
        created_by: identity_name(&f["System.CreatedBy"]),
        created_by_mail: identity_mail(&f["System.CreatedBy"]),
    })
}

/// Positive ids, deduplicated in first-seen order.
fn clean_ids(ids: &[i64]) -> Vec<i64> {
    let mut seen = HashSet::new();
    ids.iter()
        .copied()
        .filter(|id| *id > 0 && seen.insert(*id))
        .collect()
}

/// Groups `mine` by parent in first-seen order; parentless cards and cards whose parent is not
/// in `parents` form the last group.
pub fn group_by_parent(mine: &[WorkItem], parents: &[WorkItem]) -> Vec<WorkPlanGroup> {
    let mut groups: Vec<WorkPlanGroup> = Vec::new();
    let mut loose = Vec::new();
    for item in mine {
        let parent = item
            .parent_id
            .and_then(|pid| parents.iter().find(|p| p.id == pid));
        let Some(parent) = parent else {
            loose.push(item.clone());
            continue;
        };
        match groups
            .iter_mut()
            .find(|g| g.parent.as_ref().is_some_and(|p| p.id == parent.id))
        {
            Some(group) => group.mine.push(item.clone()),
            None => groups.push(WorkPlanGroup {
                parent: Some(parent.clone()),
                mine: vec![item.clone()],
                siblings: Vec::new(),
                children: Vec::new(),
            }),
        }
    }
    if !loose.is_empty() {
        groups.push(WorkPlanGroup {
            parent: None,
            mine: loose,
            siblings: Vec::new(),
            children: Vec::new(),
        });
    }
    groups
}

/// The `comments` payload of one work item; unparsable rows are skipped.
pub fn to_comments(reply: &Value) -> Vec<Comment> {
    reply["comments"]
        .as_array()
        .or_else(|| reply["value"].as_array())
        .map(|list| {
            list.iter()
                .filter_map(|raw| {
                    Some(Comment {
                        id: opt_int(&raw["id"])?,
                        author: identity_name(&raw["createdBy"]),
                        text: html_to_text(raw["text"].as_str().unwrap_or("")),
                    })
                })
                .collect()
        })
        .unwrap_or_default() // silent-ok: Option, a body without a comment list means none
}

/// One build of the deploy pipeline (`_apis/build/builds`, docs/designs/work-deploy-gate.md).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Build {
    pub id: i64,
    /// `notStarted` / `inProgress` / `completed` ...
    pub status: String,
    /// `succeeded` / `failed` / `canceled` / `partiallySucceeded`; empty while running.
    pub result: String,
    /// The commit the build ran on (full sha).
    pub source_version: String,
    pub queue_time: String,
    /// ISO 8601; empty while queued (the deploy gate's running-time clock).
    pub start_time: String,
}

/// The configured stage's timeline record: `state` `pending|inProgress|completed`, `result`
/// `succeeded|failed|canceled|skipped|..` (empty until completed).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StageState {
    pub state: String,
    pub result: String,
}

impl StageState {
    pub fn completed(&self) -> bool {
        self.state.eq_ignore_ascii_case("completed")
    }

    pub fn succeeded(&self) -> bool {
        self.completed() && self.result.eq_ignore_ascii_case("succeeded")
    }
}

/// One timeline record whose `result` is `failed` (docs/designs/work-deploy-retry.md).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FailedRecord {
    pub name: String,
    /// `Stage` / `Phase` / `Job` / `Task`.
    pub kind: String,
    /// AzDO's run number of the record: 1 = first run, 2 = first re-run (absent = 1).
    pub attempt: i64,
    /// The `message` of every `issues[]` entry of type `error`, non-empty, in order.
    pub errors: Vec<String>,
}

/// What the deploy gate reads from one build timeline ([`Azdo::build_stage`]).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Timeline {
    /// The configured stage's record ([`stage_from_timeline`]); None = no such record (yet).
    pub stage: Option<StageState>,
    /// Every failed record ([`failed_records`]).
    pub failed: Vec<FailedRecord>,
    /// [`timeline_names`]: the not-found hint.
    pub names: String,
}

/// Every record of a build timeline whose `result` is `failed` (any case), in record order.
pub fn failed_records(reply: &Value) -> Vec<FailedRecord> {
    let text = |v: &Value| v.as_str().unwrap_or("").trim().to_owned();
    values(reply, "records")
        .iter()
        .filter(|r| {
            r["result"]
                .as_str()
                .is_some_and(|s| s.trim().eq_ignore_ascii_case("failed"))
        })
        .map(|r| FailedRecord {
            name: text(&r["name"]),
            kind: text(&r["type"]),
            attempt: opt_int(&r["attempt"]).unwrap_or(1), // silent-ok: AzDO omits it on a first run
            errors: values(r, "issues")
                .iter()
                .filter(|i| {
                    i["type"]
                        .as_str()
                        .is_some_and(|t| t.trim().eq_ignore_ascii_case("error"))
                })
                .map(|i| text(&i["message"]))
                .filter(|m| !m.is_empty())
                .collect(),
        })
        .collect()
}

/// The `value` list of a builds reply, in the API's order; a row without an id is skipped.
pub fn to_builds(reply: &Value) -> Vec<Build> {
    let text = |v: &Value| v.as_str().unwrap_or("").trim().to_owned();
    values(reply, "value")
        .iter()
        .filter_map(|raw| {
            Some(Build {
                id: opt_int(&raw["id"])?,
                status: text(&raw["status"]),
                result: text(&raw["result"]),
                source_version: text(&raw["sourceVersion"]),
                queue_time: text(&raw["queueTime"]),
                start_time: text(&raw["startTime"]),
            })
        })
        .collect()
}

/// The record named `stage` (its `name` or `identifier`, trimmed, any case) in a build
/// timeline, by record type in order `Stage`, `Phase`, `Job`, `Task`: the first type with a match
/// wins (a YAML stage, a classic phase/job, or a single CD step such as a deploy task).
pub fn stage_from_timeline(reply: &Value, stage: &str) -> Option<StageState> {
    let records = values(reply, "records");
    let named = |raw: &&Value| {
        ["name", "identifier"].iter().any(|k| {
            raw[*k]
                .as_str()
                .is_some_and(|n| n.trim().eq_ignore_ascii_case(stage.trim()))
        })
    };
    let of_type = |kind: &str| {
        records
            .iter()
            .filter(|r| {
                r["type"]
                    .as_str()
                    .is_some_and(|t| t.eq_ignore_ascii_case(kind))
            })
            .find(named)
    };
    let raw = ["Stage", "Phase", "Job", "Task"]
        .iter()
        .find_map(|kind| of_type(kind))?;
    let text = |k: &str| raw[k].as_str().unwrap_or("").trim().to_owned();
    Some(StageState {
        state: text("state"),
        result: text("result"),
    })
}

/// The distinct `type:name` pairs of a build timeline, in record order, cut to ~600 chars: the
/// `work: deploy stage not found` hint of what the configured stage could be named.
pub fn timeline_names(reply: &Value) -> String {
    let mut seen: Vec<String> = Vec::new();
    for raw in values(reply, "records") {
        let pair = format!(
            "{}:{}",
            raw["type"].as_str().unwrap_or("?").trim(),
            raw["name"].as_str().unwrap_or("?").trim()
        );
        if !seen.contains(&pair) {
            seen.push(pair);
        }
    }
    let all = seen.join(",");
    match all.char_indices().nth(600) {
        Some((cut, _)) => format!("{}...", &all[..cut]),
        None => all,
    }
}

/// The array under `key` (cloned); a reply without it reads as empty.
fn values(reply: &Value, key: &str) -> Vec<Value> {
    reply[key].as_array().cloned().unwrap_or_default() // silent-ok: Option, a body without the list means none
}

/// `7.1` -> `7.1-preview.1` (the project properties endpoint ships only as a preview).
fn preview_one(api_version: &str) -> String {
    match api_version.trim() {
        "" => "7.1-preview.1".to_owned(),
        v if v.contains("-preview") => v.to_owned(),
        v => format!("{v}-preview.1"),
    }
}

pub struct Azdo {
    cfg: AzdoConfig,
    http: Client,
}

impl Azdo {
    pub fn new(cfg: AzdoConfig) -> Self {
        let http = Client::builder()
            .timeout(cfg.http_timeout)
            .build()
            .unwrap_or_else(|e| {
                tracing::warn!(error = %e, reason = "client build failed, default client without timeout", "work: http client fallback");
                Client::default()
            });
        Self { cfg, http }
    }

    pub fn config(&self) -> &AzdoConfig {
        &self.cfg
    }

    fn require(&self) -> Result<(), AzdoError> {
        if self.cfg.configured() {
            Ok(())
        } else {
            Err(other(
                "Azure DevOps is not configured — set AZDO_ORG_URL, AZDO_PROJECT and AZDO_PAT",
            ))
        }
    }

    fn api_url(&self, team: bool, path: &str) -> String {
        let team = if team && !self.cfg.team.is_empty() {
            format!("/{}", quote(&self.cfg.team))
        } else {
            String::new()
        };
        format!(
            "{}/{}{team}/_apis/{path}",
            self.cfg.org_url,
            quote(&self.cfg.project)
        )
    }

    fn delay(&self, retry_after: Option<&str>, attempt: u32) -> Duration {
        let secs = retry_after
            .and_then(|r| r.trim().parse::<f64>().ok())
            .map_or(f64::from(2u32.pow(attempt)), |s| s.clamp(1.0, 60.0));
        self.cfg.retry_unit.mul_f64(secs)
    }

    /// One call with retries; the decoded JSON body.
    async fn call(
        &self,
        method: Method,
        url: &str,
        body: Option<&Value>,
    ) -> Result<Value, AzdoError> {
        self.send_json(method, url, "application/json", body).await
    }

    /// [`Self::call`] with an explicit `Content-Type` (the write API takes JSON Patch).
    async fn send_json(
        &self,
        method: Method,
        url: &str,
        content_type: &str,
        body: Option<&Value>,
    ) -> Result<Value, AzdoError> {
        let auth = format!(
            "Basic {}",
            base64::engine::general_purpose::STANDARD.encode(format!(":{}", self.cfg.pat))
        );
        for attempt in 1..=MAX_ATTEMPTS {
            let mut request = self
                .http
                .request(method.clone(), url)
                .header(AUTHORIZATION, &auth)
                .header(ACCEPT, "application/json");
            if let Some(body) = body {
                request = request
                    .header(CONTENT_TYPE, content_type)
                    .body(body.to_string());
            }
            let response = match request.send().await {
                Ok(response) => response,
                Err(error) => {
                    if attempt >= MAX_ATTEMPTS {
                        return Err(other(format!(
                            "Azure DevOps call failed after {attempt} attempts: {error}"
                        )));
                    }
                    tracing::warn!(%method, attempt, %error, "work: azdo transport error, retrying");
                    tokio::time::sleep(self.delay(None, attempt)).await;
                    continue;
                }
            };
            let status = response.status().as_u16();
            if status == 401 || status == 403 {
                return Err(AzdoError::Auth(format!(
                    "Azure DevOps rejected the PAT (HTTP {status}) — check that AZDO_PAT is \
                     current and has the 'Work Items (Read)' scope ('Build (Read)' too when the deploy gate is on)"
                )));
            }
            if RETRY_STATUSES.contains(&status) {
                if attempt >= MAX_ATTEMPTS {
                    return Err(other(format!(
                        "Azure DevOps call failed after {attempt} attempts: HTTP {status}"
                    )));
                }
                let retry_after = response
                    .headers()
                    .get(RETRY_AFTER)
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_owned);
                tracing::warn!(%method, attempt, status, "work: azdo retryable status, retrying");
                tokio::time::sleep(self.delay(retry_after.as_deref(), attempt)).await;
                continue;
            }
            if status >= 400 {
                // The body says which parameter or version Azure DevOps rejected; without it a
                // 400 is untraceable (2026-11-20: the comments endpoint 400'd on every card).
                let body = response.text().await.unwrap_or_default();
                let body: String = body.trim().chars().take(ERROR_BODY_CHARS).collect();
                tracing::warn!(%method, status, body = %body, "work: azdo error body");
                return Err(other(format!(
                    "Azure DevOps call failed: HTTP {status} {body}"
                )));
            }
            let content_type = response
                .headers()
                .get(CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_owned();
            let non_json = || {
                AzdoError::Auth(format!(
                    "Azure DevOps returned a non-JSON response ({}) — the PAT is most likely \
                     expired or revoked",
                    if content_type.is_empty() {
                        "unknown content type"
                    } else {
                        &content_type
                    }
                ))
            };
            if !content_type.to_lowercase().contains("json") {
                return Err(non_json());
            }
            let text = response
                .text()
                .await
                .map_err(|e| other(format!("Azure DevOps call failed: {e}")))?;
            return serde_json::from_str(&text).map_err(|error| {
                tracing::warn!(%method, %error, bytes = text.len(), "work: azdo JSON body not parsed");
                non_json()
            });
        }
        Err(other("Azure DevOps call failed: unknown error"))
    }

    // ── Board sync reads (docs/work-board.md) ─────────────────────

    /// `{org}/{project}[/{team}]/_apis/{path}?api-version=..` for an explicit project/team (the
    /// board sync's scopes); [`Self::api_url`] reads the configured pair.
    fn api_url_in(&self, project: &str, team: &str, path: &str, version: &str) -> String {
        let team = if team.is_empty() {
            String::new()
        } else {
            format!("/{}", quote(team))
        };
        format!(
            "{}/{}{team}/_apis/{path}?{}",
            self.cfg.org_url,
            quote(project),
            query(&[("api-version", version)])
        )
    }

    async fn get(&self, url: &str) -> Result<Value, AzdoError> {
        self.require()?;
        self.call(Method::GET, url, None).await
    }

    /// The team's iteration nodes (`value`): `{id, name, path, attributes}`.
    pub async fn team_iterations(
        &self,
        project: &str,
        team: &str,
    ) -> Result<Vec<Value>, AzdoError> {
        let url = self.api_url_in(
            project,
            team,
            "work/teamsettings/iterations",
            &self.cfg.api_version,
        );
        Ok(values(&self.get(&url).await?, "value"))
    }

    /// The team's taskboard columns: `{id, name, order, mappings: [{workItemType, state}]}`.
    pub async fn taskboard_columns(
        &self,
        project: &str,
        team: &str,
    ) -> Result<Vec<Value>, AzdoError> {
        let url = self.api_url_in(
            project,
            team,
            "work/taskboardcolumns",
            &self.cfg.api_version,
        );
        Ok(values(&self.get(&url).await?, "columns"))
    }

    /// The team settings body (`workingDays`, ...).
    pub async fn team_settings(&self, project: &str, team: &str) -> Result<Value, AzdoError> {
        let url = self.api_url_in(project, team, "work/teamsettings", &self.cfg.api_version);
        self.get(&url).await
    }

    /// Every work item id on one sprint's taskboard (targets and sources of
    /// `workItemRelations`; the endpoint applies the team's area paths).
    pub async fn iteration_item_ids(
        &self,
        project: &str,
        team: &str,
        iteration_id: &str,
    ) -> Result<Vec<i64>, AzdoError> {
        let path = format!(
            "work/teamsettings/iterations/{}/workitems",
            quote(iteration_id)
        );
        let url = self.api_url_in(project, team, &path, &self.cfg.api_version);
        let reply = self.get(&url).await?;
        let ids: Vec<i64> = values(&reply, "workItemRelations")
            .iter()
            .flat_map(|r| [opt_int(&r["source"]["id"]), opt_int(&r["target"]["id"])])
            .flatten()
            .collect();
        Ok(clean_ids(&ids))
    }

    /// Raw work items with every field and relation (`$expand=all`, which cannot be combined
    /// with `fields`), in batches of [`BATCH`]; unreadable ids are omitted.
    pub async fn fetch_raw(&self, project: &str, ids: &[i64]) -> Result<Vec<Value>, AzdoError> {
        let ids = clean_ids(ids);
        let mut items = Vec::new();
        for batch in ids.chunks(BATCH) {
            let list = batch
                .iter()
                .map(i64::to_string)
                .collect::<Vec<_>>()
                .join(",");
            let url = format!(
                "{}&{}",
                self.api_url_in(project, "", "wit/workitems", &self.cfg.api_version),
                query(&[("ids", &list), ("$expand", "all"), ("errorPolicy", "omit")])
            );
            let reply = self.get(&url).await?;
            items.extend(
                values(&reply, "value")
                    .into_iter()
                    .filter(|v| opt_int(&v["id"]).is_some()),
            );
        }
        Ok(items)
    }

    /// The project's work item types: `{name, referenceName, color, icon: {url}, states}`.
    pub async fn work_item_types(&self, project: &str) -> Result<Vec<Value>, AzdoError> {
        let url = self.api_url_in(project, "", "wit/workitemtypes", &self.cfg.api_version);
        Ok(values(&self.get(&url).await?, "value"))
    }

    /// The project's process id (`System.ProcessTemplateType`); `None` when the reply has none.
    pub async fn process_id(&self, project: &str) -> Result<Option<String>, AzdoError> {
        let url = format!(
            "{}/_apis/projects/{}/properties?{}",
            self.cfg.org_url,
            quote(project),
            query(&[
                ("keys", "System.ProcessTemplateType"),
                ("api-version", &preview_one(&self.cfg.api_version)),
            ])
        );
        let reply = self.get(&url).await?;
        Ok(values(&reply, "value")
            .iter()
            .find(|p| p["name"] == "System.ProcessTemplateType")
            .and_then(|p| p["value"].as_str())
            .filter(|v| !v.is_empty())
            .map(str::to_owned))
    }

    /// One work item type's form layout in a process.
    pub async fn type_layout(&self, process_id: &str, ref_name: &str) -> Result<Value, AzdoError> {
        let url = format!(
            "{}/_apis/work/processes/{}/workItemTypes/{}/layout?{}",
            self.cfg.org_url,
            quote(process_id),
            quote(ref_name),
            query(&[("api-version", &self.cfg.api_version)])
        );
        self.get(&url).await
    }

    /// Every comment of one item as AzDO returns it (HTML raw), oldest first, following
    /// `continuationToken` until absent.
    pub async fn comments_raw(&self, project: &str, id: i64) -> Result<Vec<Value>, AzdoError> {
        let version = comments_version(&self.cfg.api_version);
        let base = format!(
            "{}&{}",
            self.api_url_in(
                project,
                "",
                &format!("wit/workItems/{id}/comments"),
                &version
            ),
            query(&[("order", "asc"), ("$top", "200")])
        );
        let mut out = Vec::new();
        let mut token: Option<String> = None;
        loop {
            let url = match &token {
                Some(t) => format!("{base}&{}", query(&[("continuationToken", t)])),
                None => base.clone(),
            };
            let reply = self.get(&url).await?;
            out.extend(values(&reply, "comments"));
            match reply["continuationToken"]
                .as_str()
                .filter(|t| !t.is_empty())
            {
                Some(next) if token.as_deref() != Some(next) => token = Some(next.to_owned()),
                _ => return Ok(out),
            }
        }
    }

    /// The bytes behind `url` (a type icon) with the PAT; only URLs under `org_url`, so the PAT
    /// never leaves the org. ponytail: one attempt, no retry; an icon is cosmetic.
    pub async fn get_bytes(&self, url: &str, accept: &str) -> Result<Vec<u8>, AzdoError> {
        self.require()?;
        if !url.starts_with(&format!("{}/", self.cfg.org_url)) {
            return Err(other(format!("refused a URL outside org_url: {url}")));
        }
        let auth = format!(
            "Basic {}",
            base64::engine::general_purpose::STANDARD.encode(format!(":{}", self.cfg.pat))
        );
        let response = self
            .http
            .get(url)
            .header(AUTHORIZATION, auth)
            .header(ACCEPT, accept)
            .send()
            .await
            .map_err(|e| other(format!("Azure DevOps call failed: {e}")))?;
        let status = response.status().as_u16();
        if status >= 400 {
            return Err(other(format!("Azure DevOps call failed: HTTP {status}")));
        }
        response
            .bytes()
            .await
            .map(|b| b.to_vec())
            .map_err(|e| other(format!("Azure DevOps call failed: {e}")))
    }

    async fn wiql_ids(&self, team: bool, wiql: &str) -> Result<Vec<i64>, AzdoError> {
        let url = format!(
            "{}?{}",
            self.api_url(team, "wit/wiql"),
            query(&[("api-version", &self.cfg.api_version)])
        );
        let reply = self
            .call(Method::POST, &url, Some(&json!({ "query": wiql })))
            .await?;
        Ok(reply["workItems"]
            .as_array()
            .map(|list| list.iter().filter_map(|w| opt_int(&w["id"])).collect())
            .unwrap_or_default()) // silent-ok: Option, reply without workItems array means no results
    }

    /// Details for `ids` (positive, deduplicated, first-seen order), in the API's order.
    pub async fn fetch_by_ids(&self, ids: &[i64]) -> Result<Vec<WorkItem>, AzdoError> {
        self.require()?;
        let ids = clean_ids(ids);
        let mut items = Vec::new();
        for batch in ids.chunks(BATCH) {
            let list = batch
                .iter()
                .map(i64::to_string)
                .collect::<Vec<_>>()
                .join(",");
            let url = format!(
                "{}?{}",
                self.api_url(false, "wit/workitems"),
                query(&[
                    ("ids", &list),
                    ("fields", &FIELDS.join(",")),
                    ("errorPolicy", "omit"),
                    ("api-version", &self.cfg.api_version),
                ])
            );
            let reply = self.call(Method::GET, &url, None).await?;
            for raw in reply["value"].as_array().into_iter().flatten() {
                if let Some(mut item) = to_work_item(raw) {
                    item.web_url = format!(
                        "{}/{}/_workitems/edit/{}",
                        self.cfg.org_url,
                        quote(&self.cfg.project),
                        item.id
                    );
                    items.push(item);
                }
            }
        }
        Ok(items)
    }

    /// Every child of `parents`.
    pub async fn fetch_children(&self, parents: &[i64]) -> Result<Vec<WorkItem>, AzdoError> {
        let parents = clean_ids(parents);
        if parents.is_empty() {
            return Ok(Vec::new());
        }
        self.require()?;
        let list = parents
            .iter()
            .map(i64::to_string)
            .collect::<Vec<_>>()
            .join(", ");
        let wiql = format!("SELECT [System.Id] FROM WorkItems WHERE [System.Parent] IN ({list})");
        let ids = self.wiql_ids(false, &wiql).await?;
        self.fetch_by_ids(&ids).await
    }

    /// One work item URL with the api version.
    fn item_url(&self, id: i64, suffix: &str) -> String {
        format!(
            "{}?{}",
            self.api_url(false, &format!("wit/workitems/{id}{suffix}")),
            query(&[("api-version", &self.cfg.api_version)])
        )
    }

    /// Every comment of one card, oldest first (the API order).
    pub async fn comments(&self, id: i64) -> Result<Vec<Comment>, AzdoError> {
        self.require()?;
        let version = comments_version(&self.cfg.api_version);
        let url = format!(
            "{}?{}",
            self.api_url(false, &format!("wit/workItems/{id}/comments")),
            query(&[("api-version", &version), ("order", "asc"), ("$top", "200"),])
        );
        let reply = self.call(Method::GET, &url, None).await?;
        Ok(to_comments(&reply))
    }

    /// `fields/System.State` = `state`; the write the auto loop makes before and after a card.
    pub async fn set_state(&self, id: i64, state: &str) -> Result<(), AzdoError> {
        self.set_review(id, state, &[]).await
    }

    /// `System.State` = `state` plus every `(field ref name, value)` of `fields`, in ONE PATCH
    /// (the deploy gate's review write; empty `fields` = the plain state write).
    pub async fn set_review(
        &self,
        id: i64,
        state: &str,
        fields: &[(String, String)],
    ) -> Result<(), AzdoError> {
        self.require()?;
        let mut ops = vec![json!({
            "op": "add",
            "path": "/fields/System.State",
            "value": state,
        })];
        ops.extend(fields.iter().map(
            |(name, value)| json!({"op": "add", "path": format!("/fields/{name}"), "value": value}),
        ));
        self.write(id, &Value::Array(ops)).await
    }

    /// Builds of pipeline `definition` on `refs/heads/<branch>` queued at or after `min_time`
    /// (ISO 8601), newest first, at most 50 (a long batch keeps its oldest, own build in the
    /// list). Read-only.
    pub async fn builds_for(
        &self,
        definition: i64,
        branch: &str,
        min_time: &str,
    ) -> Result<Vec<Build>, AzdoError> {
        self.require()?;
        let url = format!(
            "{}?{}",
            self.api_url(false, "build/builds"),
            query(&[
                ("definitions", &definition.to_string()),
                ("branchName", &format!("refs/heads/{branch}")),
                ("minTime", min_time),
                ("queryOrder", "queueTimeDescending"),
                ("$top", "50"),
                ("api-version", &self.cfg.api_version),
            ])
        );
        let reply = self.call(Method::GET, &url, None).await?;
        Ok(to_builds(&reply))
    }

    /// Build `build_id`'s timeline: the `stage` record, the failed records and the record names
    /// ([`Timeline`]), from one read.
    pub async fn build_stage(&self, build_id: i64, stage: &str) -> Result<Timeline, AzdoError> {
        self.require()?;
        let url = format!(
            "{}?{}",
            self.api_url(false, &format!("build/builds/{build_id}/timeline")),
            query(&[("api-version", &self.cfg.api_version)])
        );
        let reply = self.call(Method::GET, &url, None).await?;
        Ok(Timeline {
            stage: stage_from_timeline(&reply, stage),
            failed: failed_records(&reply),
            names: timeline_names(&reply),
        })
    }

    /// Re-runs the failed jobs of build `build_id` (`PATCH ?retry=true`, body `{}`; the build
    /// keeps its id; needs PAT scope `Build (Read & execute)`, docs/designs/work-deploy-retry.md).
    pub async fn retry_build(&self, build_id: i64) -> Result<(), AzdoError> {
        self.require()?;
        let url = format!(
            "{}?{}",
            self.api_url(false, &format!("build/builds/{build_id}")),
            query(&[("retry", "true"), ("api-version", &self.cfg.api_version)])
        );
        self.call(Method::PATCH, &url, Some(&json!({})))
            .await
            .map(|_| ())
    }

    /// Cancels build `build_id` (`PATCH {"status":"cancelling"}`; needs PAT scope
    /// `Build (Read & execute)`, docs/designs/work-deploy-cancel.md).
    pub async fn cancel_build(&self, build_id: i64) -> Result<(), AzdoError> {
        self.require()?;
        let url = format!(
            "{}?{}",
            self.api_url(false, &format!("build/builds/{build_id}")),
            query(&[("api-version", &self.cfg.api_version)])
        );
        self.call(
            Method::PATCH,
            &url,
            Some(&json!({ "status": "cancelling" })),
        )
        .await
        .map(|_| ())
    }

    /// The build's results page (the thread line of a failed deploy gate).
    pub fn build_url(&self, build_id: i64) -> String {
        format!(
            "{}/{}/_build/results?buildId={build_id}",
            self.cfg.org_url,
            quote(&self.cfg.project)
        )
    }

    /// Posts one discussion comment on the card (`text` is the comment body, HTML allowed).
    pub async fn add_comment(&self, id: i64, text: &str) -> Result<(), AzdoError> {
        self.require()?;
        let version = comments_version(&self.cfg.api_version);
        let url = format!(
            "{}?{}",
            self.api_url(false, &format!("wit/workItems/{id}/comments")),
            query(&[("api-version", &version)])
        );
        self.call(Method::POST, &url, Some(&json!({ "text": text })))
            .await
            .map(|_| ())
    }

    /// Adds a `Related Work` hyperlink (`rel: Hyperlink`) with `comment` as its label.
    pub async fn add_link(&self, id: i64, url: &str, comment: &str) -> Result<(), AzdoError> {
        self.require()?;
        self.write(
            id,
            &json!([{
                "op": "add",
                "path": "/relations/-",
                "value": {
                    "rel": "Hyperlink",
                    "url": url,
                    "attributes": { "comment": comment },
                },
            }]),
        )
        .await
    }

    /// `(repository id, project id)` of the Azure Repos repository `name`
    /// (docs/designs/work-parent-link.md B).
    pub async fn repository(&self, name: &str) -> Result<(String, String), AzdoError> {
        self.require()?;
        let url = format!(
            "{}?{}",
            self.api_url(false, &format!("git/repositories/{}", quote(name))),
            query(&[("api-version", &self.cfg.api_version)])
        );
        let reply = self.call(Method::GET, &url, None).await?;
        match (reply["id"].as_str(), reply["project"]["id"].as_str()) {
            (Some(repo), Some(project)) if !repo.is_empty() && !project.is_empty() => {
                Ok((repo.to_owned(), project.to_owned()))
            }
            _ => Err(other(format!(
                "Azure DevOps repository {name} has no id or project.id in its reply"
            ))),
        }
    }

    /// Adds an `ArtifactLink` to commit `sha` (full) of the repository (`Fixed in Commit`, shown
    /// under Development).
    pub async fn add_commit_link(
        &self,
        id: i64,
        project_id: &str,
        repo_id: &str,
        sha: &str,
    ) -> Result<(), AzdoError> {
        self.require()?;
        self.write(
            id,
            &json!([{
                "op": "add",
                "path": "/relations/-",
                "value": {
                    "rel": "ArtifactLink",
                    "url": format!("vstfs:///Git/Commit/{project_id}%2F{repo_id}%2F{sha}"),
                    "attributes": { "name": "Fixed in Commit" },
                },
            }]),
        )
        .await
    }

    async fn write(&self, id: i64, patch: &Value) -> Result<(), AzdoError> {
        self.send_json(
            Method::PATCH,
            &self.item_url(id, ""),
            JSON_PATCH,
            Some(patch),
        )
        .await
        .map(|_| ())
    }

    async fn current_sprint(&self) -> Result<Sprint, AzdoError> {
        if !self.cfg.iteration_path.is_empty() {
            return Ok(Sprint::pinned(&self.cfg.iteration_path));
        }
        if self.cfg.team.is_empty() {
            return Err(other("AZDO_TEAM is required for this call but is empty"));
        }
        let url = format!(
            "{}?{}",
            self.api_url(true, "work/teamsettings/iterations"),
            query(&[
                ("$timeframe", "current"),
                ("api-version", &self.cfg.api_version)
            ])
        );
        let reply = self.call(Method::GET, &url, None).await?;
        reply["value"]
            .as_array()
            .and_then(|v| v.first())
            .and_then(Sprint::from_node)
            .ok_or_else(|| {
                other(format!(
                    "No current iteration for team {} — set AZDO_ITERATION_PATH to pin one",
                    if self.cfg.team.is_empty() {
                        "(unset)"
                    } else {
                        &self.cfg.team
                    }
                ))
            })
    }

    /// The team's first `future` iteration by `startDate` (the full iteration list, no
    /// `$timeframe`); None when there is none.
    async fn next_sprint(&self) -> Result<Option<Sprint>, AzdoError> {
        let url = format!(
            "{}?{}",
            self.api_url(true, "work/teamsettings/iterations"),
            query(&[("api-version", &self.cfg.api_version)])
        );
        let reply = self.call(Method::GET, &url, None).await?;
        let future = reply["value"].as_array().into_iter().flatten().filter(|n| {
            n["attributes"]["timeFrame"]
                .as_str()
                .is_some_and(|f| f.eq_ignore_ascii_case("future"))
        });
        // ISO-8601 dates of one API sort as text.
        Ok(future
            .filter_map(Sprint::from_node)
            .min_by(|a, b| a.start.cmp(&b.start)))
    }

    /// My open cards in the current (or pinned) iteration.
    pub async fn fetch_assigned(&self) -> Result<Vec<WorkItem>, AzdoError> {
        self.require()?;
        let sprint = self.current_sprint().await?;
        self.fetch_assigned_in(&sprint.path).await
    }

    async fn fetch_assigned_in(&self, iteration: &str) -> Result<Vec<WorkItem>, AzdoError> {
        let ids = self
            .wiql_ids(true, &build_wiql(&self.cfg, iteration))
            .await?;
        self.fetch_by_ids(&ids).await
    }

    /// `!work now`: the work plan of the current sprint, then of the next one. A pinned
    /// `AZDO_ITERATION_PATH` = that sprint only. A next-sprint read failure logs WARN and leaves
    /// it out; a current-sprint failure is the error.
    pub async fn fetch_sprint_plans(&self) -> Result<Vec<(Sprint, Vec<WorkPlanGroup>)>, AzdoError> {
        self.require()?;
        let current = self.current_sprint().await?;
        let mine = self.fetch_assigned_in(&current.path).await?;
        let mut plans = vec![(current.clone(), self.plan_of(mine).await?)];
        let next = if self.cfg.iteration_path.is_empty() {
            match self.next_sprint().await {
                Ok(next) => next,
                Err(e) => {
                    tracing::warn!(error = %e, current = %current.path, next = "current sprint only", "work: next sprint unreadable");
                    None
                }
            }
        } else {
            None
        };
        tracing::info!(
            current = %current.path,
            next = next.as_ref().map_or("none", |s| s.path.as_str()),
            "work: sprints resolved"
        );
        if let Some(next) = next {
            let read = match self.fetch_assigned_in(&next.path).await {
                Ok(mine) => self.plan_of(mine).await,
                Err(e) => Err(e),
            };
            match read {
                Ok(groups) => plans.push((next, groups)),
                Err(e) => {
                    tracing::warn!(error = %e, sprint = %next.path, next = "current sprint only", "work: next sprint cards unreadable");
                }
            }
        }
        Ok(plans)
    }

    /// My cards grouped by parent, each group with the parent's other children and the children
    /// of my own cards (one WIQL for all of them).
    pub async fn fetch_work_plan(&self) -> Result<Vec<WorkPlanGroup>, AzdoError> {
        let mine = self.fetch_assigned().await?;
        self.plan_of(mine).await
    }

    async fn plan_of(&self, mine: Vec<WorkItem>) -> Result<Vec<WorkPlanGroup>, AzdoError> {
        if mine.is_empty() {
            return Ok(Vec::new());
        }
        let pids = clean_ids(&mine.iter().filter_map(|i| i.parent_id).collect::<Vec<_>>());
        let parents = if pids.is_empty() {
            Vec::new()
        } else {
            self.fetch_by_ids(&pids).await?
        };
        let asked = clean_ids(
            &pids
                .iter()
                .chain(mine.iter().map(|i| &i.id))
                .copied()
                .collect::<Vec<_>>(),
        );
        let children = self.fetch_children(&asked).await?;
        let mut groups = group_by_parent(&mine, &parents);
        for group in &mut groups {
            let own: HashSet<i64> = group.mine.iter().map(|i| i.id).collect();
            if let Some(pid) = group.parent.as_ref().map(|p| p.id) {
                group.siblings = children
                    .iter()
                    .filter(|c| c.parent_id == Some(pid) && !own.contains(&c.id))
                    .cloned()
                    .collect();
            }
            group.children = children
                .iter()
                .filter(|c| c.parent_id.is_some_and(|pid| own.contains(&pid)))
                .cloned()
                .collect();
        }
        Ok(groups)
    }
}
