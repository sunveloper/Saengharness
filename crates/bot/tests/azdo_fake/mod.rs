//! A local fake Azure DevOps REST server for `!work` tests and the S8.2 smoke: std TCP, one
//! request per connection, every request recorded. Shared by `crates/bot/tests/daily_work.rs`
//! and the root `tests/smoke_work.rs` (`#[path]`).

#![allow(dead_code)]

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex, PoisonError};

use serde_json::{Value, json};

#[derive(Clone, Debug)]
pub struct Request {
    pub method: String,
    /// Path plus query, percent-encoded as sent.
    pub target: String,
    pub authorization: String,
    pub content_type: String,
    pub body: String,
}

impl Request {
    pub fn path(&self) -> &str {
        self.target.split('?').next().unwrap_or("")
    }

    /// One decoded query parameter.
    pub fn query(&self, key: &str) -> Option<String> {
        let query = self.target.split_once('?')?.1;
        form_urlencoded_pairs(query)
            .into_iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v)
    }

    pub fn wiql(&self) -> String {
        serde_json::from_str::<Value>(&self.body)
            .ok()
            .and_then(|v| v["query"].as_str().map(str::to_owned))
            .unwrap_or_default()
    }
}

fn decode(raw: &str) -> String {
    let bytes = raw.replace('+', " ").into_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
            if let Ok(b) = u8::from_str_radix(hex, 16) {
                out.push(b);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn form_urlencoded_pairs(query: &str) -> Vec<(String, String)> {
    query
        .split('&')
        .filter(|p| !p.is_empty())
        .map(|p| {
            let (k, v) = p.split_once('=').unwrap_or((p, ""));
            (decode(k), decode(v))
        })
        .collect()
}

/// `(status, content type, body)`.
pub type Reply = (u16, String, String);
type Handler = dyn Fn(&Request) -> Reply + Send + Sync;

pub struct FakeAzdo {
    pub url: String,
    pub requests: Arc<Mutex<Vec<Request>>>,
}

impl FakeAzdo {
    /// Serves `handler` on 127.0.0.1 (random port) until the process ends.
    pub fn start(handler: impl Fn(&Request) -> Reply + Send + Sync + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind fake azdo");
        let url = format!("http://{}", listener.local_addr().unwrap());
        let requests = Arc::new(Mutex::new(Vec::new()));
        let log = requests.clone();
        let handler: Arc<Handler> = Arc::new(handler);
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (log, handler) = (log.clone(), handler.clone());
                std::thread::spawn(move || serve(stream, &log, &*handler));
            }
        });
        Self { url, requests }
    }

    pub fn requests(&self) -> Vec<Request> {
        self.requests
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

fn serve(stream: TcpStream, log: &Mutex<Vec<Request>>, handler: &Handler) {
    let mut reader = BufReader::new(stream.try_clone().expect("clone stream"));
    let mut line = String::new();
    if reader.read_line(&mut line).is_err() {
        return;
    }
    let mut parts = line.split_whitespace();
    let method = parts.next().unwrap_or("").to_owned();
    let target = parts.next().unwrap_or("").to_owned();
    let (mut length, mut authorization, mut content_type) = (0usize, String::new(), String::new());
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header).unwrap_or(0) == 0 || header.trim().is_empty() {
            break;
        }
        if let Some((name, value)) = header.split_once(':') {
            match name.trim().to_ascii_lowercase().as_str() {
                "content-length" => length = value.trim().parse().unwrap_or(0),
                "authorization" => authorization = value.trim().to_owned(),
                "content-type" => content_type = value.trim().to_owned(),
                _ => {}
            }
        }
    }
    let mut body = vec![0; length];
    let _ = reader.read_exact(&mut body);
    let request = Request {
        method,
        target,
        authorization,
        content_type,
        body: String::from_utf8_lossy(&body).into_owned(),
    };
    log.lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(request.clone());
    let (status, content_type, body) = handler(&request);
    let mut stream = stream;
    let _ = write!(
        stream,
        "HTTP/1.1 {status} X\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.flush();
}

pub fn ok_json(value: Value) -> Reply {
    (
        200,
        "application/json; charset=utf-8".to_owned(),
        value.to_string(),
    )
}

/// One work item payload as the API returns it.
pub fn item_json(id: i64, title: &str, kind: &str, parent: Option<i64>) -> Value {
    let mut fields = json!({
        "System.Title": title,
        "System.State": "Active",
        "System.WorkItemType": kind,
    });
    if let Some(parent) = parent {
        fields["System.Parent"] = json!(parent);
    }
    json!({"id": id, "rev": 1, "fields": fields})
}

/// The Sprint Taskboard endpoints `!work sync` reads (docs/work-board.md). Paths are matched
/// by suffix; a request whose path holds `/<team>/_apis/` for a team in `fail_teams` gets 404.
#[derive(Clone, Default)]
pub struct Taskboard {
    /// Team iteration nodes `{id, name, path, attributes: {startDate, finishDate, timeFrame}}`.
    pub iterations: Vec<Value>,
    /// `(iteration id, ids on its taskboard)`.
    pub sprint_items: Vec<(String, Vec<i64>)>,
    /// `(team, sprint_items)`: that team's taskboards instead of `sprint_items`.
    #[allow(clippy::type_complexity)] // `(team, [(sprint, ids)])`, test fake only
    pub team_sprint_items: Vec<(String, Vec<(String, Vec<i64>)>)>,
    pub columns: Vec<Value>,
    pub working_days: Vec<String>,
    /// Raw `$expand=all` items.
    pub items: Vec<Value>,
    pub types: Vec<Value>,
    /// `None` = the properties reply has no process id.
    pub process_id: Option<String>,
    /// Status of the layout endpoint (200 = `{"pages": []}`).
    pub layout_status: u16,
    /// Comment pages per item; page `n` is served for `continuationToken=n` (none = page 0).
    pub comments: Vec<(i64, Vec<Vec<Value>>)>,
    pub fail_teams: Vec<String>,
}

impl Taskboard {
    pub fn reply(&self, req: &Request) -> Reply {
        let path = req.path();
        if self
            .fail_teams
            .iter()
            .any(|t| path.contains(&format!("/{t}/_apis/")))
        {
            return (404, "application/json".to_owned(), "{}".to_owned());
        }
        if path.ends_with(".svg") {
            return (200, "image/svg+xml".to_owned(), "<svg/>".to_owned());
        }
        if path.ends_with("/workitems") && path.contains("/teamsettings/iterations/") {
            let id = path
                .trim_end_matches("/workitems")
                .rsplit('/')
                .next()
                .unwrap_or("");
            let sprint_items = self
                .team_sprint_items
                .iter()
                .find(|(t, _)| path.contains(&format!("/{t}/_apis/")))
                .map_or(&self.sprint_items, |(_, s)| s);
            let ids = sprint_items
                .iter()
                .find(|(it, _)| it == id)
                .map(|(_, ids)| ids.clone())
                .unwrap_or_default();
            let rel: Vec<Value> = ids
                .iter()
                .map(|i| json!({"rel": null, "source": null, "target": {"id": i}}))
                .collect();
            return ok_json(json!({"workItemRelations": rel}));
        }
        if path.ends_with("/work/teamsettings/iterations") {
            return iterations_reply(req, &self.iterations);
        }
        if path.ends_with("/work/taskboardcolumns") {
            return ok_json(json!({"columns": self.columns}));
        }
        if path.ends_with("/work/teamsettings") {
            return ok_json(json!({"workingDays": self.working_days}));
        }
        if path.ends_with("/_apis/wit/workitems") {
            let wanted: Vec<i64> = req
                .query("ids")
                .unwrap_or_default()
                .split(',')
                .filter_map(|s| s.parse().ok())
                .collect();
            let value: Vec<Value> = self
                .items
                .iter()
                .filter(|v| wanted.contains(&v["id"].as_i64().unwrap_or(0)))
                .cloned()
                .collect();
            return ok_json(json!({"value": value}));
        }
        if path.ends_with("/_apis/wit/workitemtypes") {
            return ok_json(json!({"value": self.types}));
        }
        if path.ends_with("/properties") {
            let value: Vec<Value> = self
                .process_id
                .iter()
                .map(|p| json!({"name": "System.ProcessTemplateType", "value": p}))
                .collect();
            return ok_json(json!({"value": value}));
        }
        if path.ends_with("/layout") {
            if self.layout_status != 200 {
                return (
                    self.layout_status,
                    "application/json".to_owned(),
                    "{}".to_owned(),
                );
            }
            return ok_json(json!({"pages": [{"label": "Details"}]}));
        }
        if path.ends_with("/comments") {
            let id = path
                .trim_end_matches("/comments")
                .rsplit('/')
                .next()
                .and_then(|s| s.parse::<i64>().ok())
                .unwrap_or(0);
            let pages = self
                .comments
                .iter()
                .find(|(i, _)| *i == id)
                .map(|(_, p)| p.clone())
                .unwrap_or_default();
            let page: usize = req
                .query("continuationToken")
                .and_then(|t| t.parse().ok())
                .unwrap_or(0);
            let list = pages.get(page).cloned().unwrap_or_default();
            let mut body = json!({"count": list.len(), "comments": list});
            if page + 1 < pages.len() {
                body["continuationToken"] = json!((page + 1).to_string());
            }
            return ok_json(body);
        }
        (404, "application/json".to_owned(), "{}".to_owned())
    }
}

/// The build endpoints the deploy gate reads (docs/designs/work-deploy-gate.md):
/// `_apis/build/builds` answers `builds` as is, `_apis/build/builds/<id>/timeline` answers the
/// `(id, records)` entry (none = empty records). Any other path: None.
#[derive(Clone, Default)]
pub struct Pipeline {
    /// Raw build rows `{id, status, result, sourceVersion, queueTime[, startTime]}`, newest first.
    pub builds: Vec<Value>,
    pub timelines: Vec<(i64, Vec<Value>)>,
}

impl Pipeline {
    pub fn reply(&self, req: &Request) -> Option<Reply> {
        let path = req.path();
        if path.ends_with("/_apis/build/builds") {
            return Some(ok_json(
                json!({"count": self.builds.len(), "value": self.builds}),
            ));
        }
        if path.ends_with("/timeline") && path.contains("/_apis/build/builds/") {
            let id = path
                .trim_end_matches("/timeline")
                .rsplit('/')
                .next()
                .and_then(|s| s.parse::<i64>().ok())
                .unwrap_or(0);
            let records = self
                .timelines
                .iter()
                .find(|(b, _)| *b == id)
                .map(|(_, r)| r.clone())
                .unwrap_or_default();
            return Some(ok_json(json!({"records": records})));
        }
        None
    }
}

/// The cancel call (`PATCH _apis/build/builds/<id>`, docs/designs/work-deploy-cancel.md) answered
/// with HTTP `status` (`{}` body); any other request: None.
pub fn cancel_reply(req: &Request, status: u16) -> Option<Reply> {
    cancel_id(req).map(|_| (status, "application/json".to_owned(), "{}".to_owned()))
}

/// The build id of a cancel call; None for any other request (a re-run call included).
pub fn cancel_id(req: &Request) -> Option<i64> {
    if req.method != "PATCH" || req.query("retry").is_some() {
        return None;
    }
    let (_, id) = req.path().split_once("/_apis/build/builds/")?;
    id.parse().ok()
}

/// The build ids of every cancel call in `requests`, in order.
pub fn cancels(requests: &[Request]) -> Vec<i64> {
    requests.iter().filter_map(cancel_id).collect()
}

/// The build id of a re-run call (`PATCH _apis/build/builds/<id>?retry=true`,
/// docs/designs/work-deploy-retry.md); None for any other request.
pub fn retry_id(req: &Request) -> Option<i64> {
    if req.method != "PATCH" || req.query("retry").as_deref() != Some("true") {
        return None;
    }
    let (_, id) = req.path().split_once("/_apis/build/builds/")?;
    id.parse().ok()
}

/// The re-run call answered with HTTP `status` (`{}` body); any other request: None.
pub fn retry_reply(req: &Request, status: u16) -> Option<Reply> {
    retry_id(req).map(|_| (status, "application/json".to_owned(), "{}".to_owned()))
}

/// The build ids of every re-run call in `requests`, in order.
pub fn retries(requests: &[Request]) -> Vec<i64> {
    requests.iter().filter_map(retry_id).collect()
}

/// A failed timeline record of run `attempt` with one `error` issue per entry of `errors`.
pub fn failed_record_json(kind: &str, name: &str, attempt: i64, errors: &[&str]) -> Value {
    let issues: Vec<Value> = errors
        .iter()
        .map(|m| json!({"type": "error", "category": "General", "message": m}))
        .collect();
    let mut record = record_json(kind, name, "completed", Some("failed"));
    record["attempt"] = json!(attempt);
    record["issues"] = json!(issues);
    record
}

/// One build row as `_apis/build/builds` returns it.
pub fn build_json(id: i64, status: &str, result: &str, source_version: &str) -> Value {
    json!({
        "id": id,
        "status": status,
        "result": result,
        "sourceVersion": source_version,
        "queueTime": "2026-12-08T03:00:00.000Z",
    })
}

/// `build` with `startTime` set (ISO 8601): the deploy gate's running-time clock.
pub fn started(mut build: Value, start: &str) -> Value {
    build["startTime"] = json!(start);
    build
}

/// One timeline record (`type` `Stage`, `Phase`, `Job` or `Task`).
pub fn record_json(kind: &str, name: &str, state: &str, result: Option<&str>) -> Value {
    json!({"type": kind, "name": name, "identifier": null, "state": state, "result": result})
}

/// `work/teamsettings/iterations`: `$timeframe=<frame>` keeps the nodes whose
/// `attributes.timeFrame` matches; no `$timeframe` = every node.
pub fn iterations_reply(req: &Request, iterations: &[Value]) -> Reply {
    let value: Vec<&Value> = match req.query("$timeframe") {
        Some(frame) => iterations
            .iter()
            .filter(|n| n["attributes"]["timeFrame"].as_str() == Some(frame.as_str()))
            .collect(),
        None => iterations.iter().collect(),
    };
    ok_json(json!({ "value": value }))
}

/// One team iteration node.
pub fn iteration_json(name: &str, path: &str, frame: &str, start: &str, finish: &str) -> Value {
    json!({"id": name, "name": name, "path": path, "attributes": {
        "startDate": format!("{start}T00:00:00Z"),
        "finishDate": format!("{finish}T00:00:00Z"),
        "timeFrame": frame,
    }})
}

/// Team sprints in front of a [`Board`]: answers the iteration list (both forms) and the
/// assigned WIQL per sprint (`UNDER '<path>'`); everything else is `None` (the board answers).
/// `fail_full_list` = the list without `$timeframe` answers 500.
#[derive(Clone, Default)]
pub struct Sprints {
    pub iterations: Vec<Value>,
    /// `(iteration path, assigned ids)`.
    pub assigned: Vec<(String, Vec<i64>)>,
    pub fail_full_list: bool,
}

impl Sprints {
    pub fn reply(&self, req: &Request) -> Option<Reply> {
        let path = req.path();
        if path.ends_with("/work/teamsettings/iterations") {
            if self.fail_full_list && req.query("$timeframe").is_none() {
                return Some((500, "application/json".to_owned(), "{}".to_owned()));
            }
            return Some(iterations_reply(req, &self.iterations));
        }
        let wiql = req.wiql();
        if path.ends_with("/_apis/wit/wiql") && !wiql.contains("[System.Parent] IN") {
            let ids = self
                .assigned
                .iter()
                .find(|(p, _)| wiql.contains(&format!("UNDER '{p}'")))
                .map(|(_, ids)| ids.clone())
                .unwrap_or_default();
            let list: Vec<Value> = ids.iter().map(|id| json!({"id": id})).collect();
            return Some(ok_json(json!({"workItems": list})));
        }
        None
    }
}

/// A board: `assigned` ids come back from the assigned WIQL, `children` from the parent WIQL,
/// and every `items` entry is served by `wit/workitems?ids=`.
#[derive(Clone, Default)]
pub struct Board {
    pub assigned: Vec<i64>,
    pub children: Vec<i64>,
    pub items: Vec<Value>,
    /// `{workItemId, id, text, createdBy}` rows served by the comments endpoint.
    pub comments: Vec<Value>,
}

impl Board {
    pub fn handler(self) -> impl Fn(&Request) -> Reply + Send + Sync + 'static {
        move |req: &Request| {
            let path = req.path();
            if path.ends_with("/_apis/wit/wiql") {
                let ids = if req.wiql().contains("[System.Parent] IN") {
                    &self.children
                } else {
                    &self.assigned
                };
                let list: Vec<Value> = ids.iter().map(|id| json!({"id": id})).collect();
                return ok_json(json!({"workItems": list}));
            }
            if path.ends_with("/comments") {
                let id = path
                    .trim_end_matches("/comments")
                    .rsplit('/')
                    .next()
                    .and_then(|s| s.parse::<i64>().ok())
                    .unwrap_or(0);
                let value: Vec<Value> = self
                    .comments
                    .iter()
                    .filter(|c| c["workItemId"].as_i64() == Some(id))
                    .cloned()
                    .collect();
                return ok_json(json!({"count": value.len(), "comments": value}));
            }
            if req.method == "PATCH" && path.contains("/_apis/wit/workitems/") {
                let id = path.rsplit('/').next().and_then(|s| s.parse::<i64>().ok());
                let item = self
                    .items
                    .iter()
                    .find(|v| v["id"].as_i64() == id)
                    .cloned()
                    .unwrap_or_else(|| json!({"id": id, "rev": 2, "fields": {}}));
                return ok_json(item);
            }
            if path.ends_with("/_apis/wit/workitems") {
                let wanted: Vec<i64> = req
                    .query("ids")
                    .unwrap_or_default()
                    .split(',')
                    .filter_map(|s| s.parse().ok())
                    .collect();
                let value: Vec<Value> = self
                    .items
                    .iter()
                    .filter(|v| wanted.contains(&v["id"].as_i64().unwrap_or(0)))
                    .cloned()
                    .collect();
                return ok_json(json!({"value": value}));
            }
            if path.ends_with("/teamsettings/iterations") {
                return ok_json(json!({"value": [{"path": "Proj\\Sprint 1"}]}));
            }
            (404, "application/json".to_owned(), "{}".to_owned())
        }
    }
}
