//! `/work` HTTP API over a real loopback socket (docs/work-board.md#http): board grouping, the
//! HTML sanitizer, the attachment proxy, the sync trigger, the Kanban guard and the not-ready 503.

use crate::azdo_fake::{FakeAzdo, Request, Taskboard};

use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use bot::work::azdo::AzdoConfig;
use bot::work::board::{
    BoardStore, CommentRow, ItemRow, MINE, PARENT, ScopeWrite, SprintRow, TypeRow,
};
use bot::work::board_sync::BoardSync;
use bot::work_board_api::{self, WorkBoardApi};
use reqwest::StatusCode;
use serde_json::{Value, json};

const ORG: &str = "https://dev.azure.com/org";
const GUID: &str = "0f8fad5b-d9cb-469f-a165-70867728950e";
const SCOPE: &str = "Proj/TeamA";

fn cfg(url: &str) -> AzdoConfig {
    AzdoConfig {
        org_url: url.to_owned(),
        project: "Proj".to_owned(),
        team: "TeamA".to_owned(),
        pat: "pat".to_owned(),
        api_version: "7.1".to_owned(),
        iteration_path: String::new(),
        assignee: String::new(),
        http_timeout: Duration::from_secs(10),
        retry_unit: Duration::ZERO,
    }
}

struct Server {
    base: String,
    port: u16,
    client: reqwest::Client,
    sync: Arc<BoardSync>,
    store: Arc<BoardStore>,
    data_dir: std::path::PathBuf,
    _dir: crate::scratch::Scratch,
}

/// `ready = false` leaves the board slot empty (boot before the commands closure ran).
async fn server(org: &str, secret: &str, ready: bool) -> Server {
    let dir = crate::scratch::Scratch::new();
    let conn = common::store::open(&dir.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let store = Arc::new(BoardStore::new(
        conn,
        "Microsoft.VSTS.Scheduling.RemainingWork",
        "me@x.com",
    ));
    let sync = Arc::new(BoardSync::new(
        cfg(org),
        store.clone(),
        vec![("Proj".to_owned(), "TeamA".to_owned())],
        "me@x.com",
    ));
    let slot: Arc<OnceLock<Arc<BoardSync>>> = Arc::default();
    if ready {
        let _ = slot.set(sync.clone());
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let data_dir = dir.path().join("data");
    let api = Arc::new(WorkBoardApi {
        port,
        secret: secret.to_owned(),
        data_dir: data_dir.clone(),
        board: slot,
    });
    tokio::spawn(async move { axum::serve(listener, work_board_api::routes(api)).await });
    Server {
        base: format!("http://127.0.0.1:{port}"),
        port,
        client: reqwest::Client::new(),
        sync,
        store,
        data_dir,
        _dir: dir,
    }
}

impl Server {
    async fn get(&self, path: &str) -> (StatusCode, String) {
        let response = self
            .client
            .get(format!("{}{path}", self.base))
            .send()
            .await
            .unwrap();
        (response.status(), response.text().await.unwrap())
    }

    async fn get_json(&self, path: &str) -> (StatusCode, Value) {
        let (status, text) = self.get(path).await;
        (status, serde_json::from_str(&text).unwrap_or(Value::Null))
    }

    async fn post_sync(&self, content_type: Option<&str>) -> (StatusCode, Value) {
        let mut request = self
            .client
            .post(format!("{}/api/work/sync", self.base))
            .body("{}");
        if let Some(ct) = content_type {
            request = request.header("content-type", ct);
        }
        let response = request.send().await.unwrap();
        let status = response.status();
        let text = response.text().await.unwrap();
        (status, serde_json::from_str(&text).unwrap_or(Value::Null))
    }
}

fn raw(id: i64, kind: &str, state: &str, parent: Option<i64>, rank: f64, extra: Value) -> Value {
    let mut f = json!({
        "System.Title": format!("item {id}"),
        "System.State": state,
        "System.WorkItemType": kind,
        "System.AssignedTo": {"displayName": "Me Myself", "uniqueName": "me@x.com"},
        "System.AreaPath": "Proj\\Area A",
        "Microsoft.VSTS.Common.BacklogPriority": rank,
    });
    if let Some(p) = parent {
        f["System.Parent"] = json!(p);
    }
    for (k, v) in extra.as_object().unwrap() {
        f[k] = v.clone();
    }
    json!({"id": id, "rev": 1, "fields": f, "relations": []})
}

fn item(raw: Value) -> ItemRow {
    ItemRow::from_raw(&raw, "Proj", ORG).unwrap()
}

/// Sp 1: PBI 100 (parent row) with Task 10 (In Progress, 3.5 h) and Task 11 (Done, 2 h); Bug 12
/// a parentless row of its own. Task carries a process layout with a custom HTML control.
fn seed(store: &BoardStore) {
    let attachment = format!("{ORG}/Proj/_apis/wit/attachments/{GUID}?fileName=shot.png");
    let description = format!(
        "<p onclick=\"steal()\">hi<script>alert(1)</script>\
         <a href=\"javascript:alert(2)\">bad link</a> <a href=\"https://ok.example/x\">good link</a>\
         <img src=\"{attachment}\" onerror=\"alert(3)\">\
         <img src=\"https://evil.example/track.png\"><img src=\"/api/work/attachments/{GUID}\"></p>\
         <span style=\"color: red; position: fixed\">styled</span>"
    );
    let layout = json!({"pages": [{"label": "Details", "sections": [{"id": "Section1", "groups": [
        {"label": "Description", "controls": [{"id": "System.Description", "label": "Description", "controlType": "HtmlFieldControl"}]},
        {"label": "Notes", "controls": [{"id": "Custom.Notes", "label": "Notes", "controlType": "HtmlFieldControl"}]}
    ]}]}]});
    let write = ScopeWrite {
        scope: SCOPE.to_owned(),
        project: "Proj".to_owned(),
        team: "TeamA".to_owned(),
        columns_json: json!([
            {"name": "To Do", "order": 0, "mappings": [{"workItemType": "Task", "state": "New"}, {"workItemType": "Bug", "state": "New"}]},
            {"name": "In Progress", "order": 1, "mappings": [{"workItemType": "Task", "state": "In Progress"}]},
            {"name": "Done", "order": 2, "mappings": [{"workItemType": "Task", "state": "Done"}]},
        ])
        .to_string(),
        working_days: json!(["monday", "tuesday", "wednesday", "thursday", "friday"]).to_string(),
        sprints: vec![SprintRow {
            iteration_id: "it1".to_owned(),
            name: "Sp 1".to_owned(),
            number: 1,
            path: "Proj\\Phase 1\\Sp 1".to_owned(),
            start_date: Some("2026-11-16T00:00:00Z".to_owned()),
            finish_date: Some("2026-11-27T00:00:00Z".to_owned()),
            time_frame: "current".to_owned(),
        }],
        items: vec![
            item(raw(100, "Product Backlog Item", "Committed", None, 1.0, json!({}))),
            item(raw(
                10,
                "Task",
                "In Progress",
                Some(100),
                2.0,
                json!({"Microsoft.VSTS.Scheduling.RemainingWork": 3.5,
                       "System.Description": description,
                       "Custom.Notes": "<b>bold</b><iframe src=\"https://evil.example\"></iframe>",
                       "Custom.Plain": "<b>not html</b>"}),
            )),
            item(raw(
                11,
                "Task",
                "Done",
                Some(100),
                3.0,
                json!({"Microsoft.VSTS.Scheduling.RemainingWork": 2.0}),
            )),
            item(raw(
                12,
                "Bug",
                "New",
                None,
                5.0,
                json!({"Microsoft.VSTS.TCM.ReproSteps": "<ol><li>open</li></ol><script>x()</script>",
                       "Microsoft.VSTS.Common.Severity": "2 - High",
                       "Custom.RootCause": "Config"}),
            )),
        ],
        members: vec![
            ("it1".to_owned(), 100, PARENT),
            ("it1".to_owned(), 10, MINE),
            ("it1".to_owned(), 11, MINE),
            ("it1".to_owned(), 12, MINE),
        ],
        types: vec![
            TypeRow {
                project: "Proj".to_owned(),
                name: "Task".to_owned(),
                ref_name: "Microsoft.VSTS.WorkItemTypes.Task".to_owned(),
                color: "F2CB1D".to_owned(),
                icon_svg: "<svg xmlns=\"http://www.w3.org/2000/svg\" onload=\"alert(9)\"/>".to_owned(),
                states_json: json!([{"name": "In Progress", "color": "007acc", "category": "InProgress"}])
                    .to_string(),
                layout_json: layout.to_string(),
            },
            TypeRow {
                project: "Proj".to_owned(),
                name: "Bug".to_owned(),
                color: "CC293D".to_owned(),
                states_json: "[]".to_owned(),
                ..TypeRow::default()
            },
        ],
        comments: vec![(
            10,
            vec![CommentRow {
                comment_id: 1,
                author_name: "Ann".to_owned(),
                author_mail: "ann@x.com".to_owned(),
                created_date: "2026-11-20T01:00:00Z".to_owned(),
                modified_date: String::new(),
                html: "<img src=x onerror=alert(4)>looks ok<script>alert(5)</script>".to_owned(),
            }],
        )],
    };
    store.write_scope(&write, 1_800_000_000).unwrap();
}

fn ids(cards: &Value) -> Vec<i64> {
    cards
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["id"].as_i64().unwrap())
        .collect()
}

#[tokio::test]
async fn board_endpoint_groups_rows_and_columns() {
    let s = server(ORG, "", true).await;
    seed(&s.store);
    let (status, tree) = s.get_json("/api/work/tree").await;
    assert_eq!(status, StatusCode::OK, "{tree}");
    assert_eq!(tree[0]["scope"], SCOPE);
    assert_eq!(tree[0]["sprints"][0]["label"], "Sp 1");

    let (status, text) = s.get("/api/work/board?scope=Proj%2FTeamA&sprint=it1").await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let board: Value = serde_json::from_str(&text).unwrap();
    let names: Vec<&str> = board["columns"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["To Do", "In Progress", "Done"]);
    let totals: Vec<f64> = board["columns"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["total"].as_f64().unwrap())
        .collect();
    assert_eq!(totals, [0.0, 3.5, 2.0]);
    let rows = board["rows"].as_array().unwrap();
    let row_ids: Vec<i64> = rows
        .iter()
        .map(|r| r["item"]["id"].as_i64().unwrap())
        .collect();
    assert_eq!(row_ids, [100, 12]);
    assert_eq!(rows[0]["item"]["type"], "Product Backlog Item");
    assert_eq!(ids(&rows[0]["cells"][1]), [10]);
    assert_eq!(ids(&rows[0]["cells"][2]), [11]);
    assert_eq!(rows[0]["cells"][1][0]["area_path"], "Proj\\Area A");
    // The type icon is an <img> data URL, never inline SVG markup.
    let icon = board["types"]["Task"]["icon"].as_str().unwrap();
    assert!(icon.starts_with("data:image/svg+xml;base64,"), "{icon}");
    assert!(board["types"]["Task"].get("icon_svg").is_none());
    assert!(!text.contains("onload"), "raw svg leaked: {text}");
    assert_eq!(board["types"]["Bug"]["icon"], Value::Null);
    assert_eq!(
        board["taskboard_url"],
        format!("{ORG}/Proj/_sprints/taskboard/TeamA/Proj/Phase%201/Sp%201")
    );

    // No sprint = the scope's default sprint; unknown ones 404; scope is required.
    let (status, default) = s.get_json("/api/work/board?scope=Proj%2FTeamA").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(default["sprint"]["iteration_id"], "it1");
    let (status, _) = s
        .get("/api/work/board?scope=Proj%2FTeamA&sprint=nope")
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = s.get("/api/work/board").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn item_endpoint_sanitizes_html() {
    let s = server(ORG, "", true).await;
    seed(&s.store);
    let (status, text) = s.get("/api/work/items/10").await;
    assert_eq!(status, StatusCode::OK, "{text}");
    for gone in [
        "<script",
        "alert(1)",
        "onclick",
        "onerror",
        "javascript:",
        "evil.example",
        "position",
        "<iframe",
        "onload",
        "alert(5)",
    ] {
        assert!(!text.contains(gone), "{gone} survived: {text}");
    }
    let detail: Value = serde_json::from_str(&text).unwrap();
    let description = detail["fields"]["System.Description"].as_str().unwrap();
    assert!(
        description.contains(&format!(
            "<img src=\"/api/work/attachments/{GUID}?name=shot.png\">"
        )),
        "attachment not rewritten: {description}"
    );
    // The foreign image and a raw same-origin path lose their src: one src left.
    assert_eq!(description.matches("src=").count(), 1, "{description}");
    assert!(
        description.contains("href=\"https://ok.example/x\""),
        "{description}"
    );
    assert!(
        description.contains("rel=\"noopener noreferrer\""),
        "{description}"
    );
    assert!(description.contains("target=\"_blank\""), "{description}");
    assert!(description.contains("color:red"), "{description}");
    assert_eq!(detail["fields"]["Custom.Notes"], "<b>bold</b>");
    // A field without an HTML control stays a plain string for textContent.
    assert_eq!(detail["fields"]["Custom.Plain"], "<b>not html</b>");
    let html: Vec<&str> = detail["html_fields"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert!(html.contains(&"System.Description") && html.contains(&"Custom.Notes"));
    assert!(!html.contains(&"Custom.Plain"));
    assert_eq!(detail["comments"][0]["html"], "<img>looks ok");
    assert_eq!(detail["layout"]["pages"][0]["label"], "Details");
    assert!(
        detail["type_info"]["icon"]
            .as_str()
            .unwrap()
            .starts_with("data:image/svg+xml;base64,")
    );

    // No process layout: the generic one (Repro Steps left, Details middle, Related Work right).
    let (status, bug) = s.get_json("/api/work/items/12").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(bug["layout"]["generic"], true);
    let sections = &bug["layout"]["pages"][0]["sections"];
    assert_eq!(
        sections[0]["groups"][0]["controls"][0]["id"],
        "Microsoft.VSTS.TCM.ReproSteps"
    );
    let details: Vec<(String, String)> = sections[1]["groups"][0]["controls"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| {
            (
                c["id"].as_str().unwrap().to_owned(),
                c["label"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    assert!(details.contains(&("Microsoft.VSTS.Common.Severity".into(), "Severity".into())));
    assert!(details.contains(&("Custom.RootCause".into(), "RootCause".into())));
    assert_eq!(
        sections[2]["groups"][0]["controls"][0]["controlType"],
        "LinksControl"
    );
    assert_eq!(
        bug["fields"]["Microsoft.VSTS.TCM.ReproSteps"],
        "<ol><li>open</li></ol>"
    );
    let (status, _) = s.get("/api/work/items/999").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[test]
fn sanitize_html_keeps_only_org_attachments() {
    let out = work_board_api::sanitize_html(
        &format!(
            "<img src=\"https://dev.azure.com/other/Proj/_apis/wit/attachments/{GUID}\">\
             <img src=\"{ORG}/Proj/_apis/wit/attachments/not-a-guid\">\
             <img src=\"data:image/png;base64,AAAA\"><img src=\"{ORG}/P/_apis/wit/attachments/{GUID}\">\
             <img src=\"{ORG}/OtherProject/_apis/wit/attachments/{GUID}?fileName=b.png\">\
             <img src=\"{ORG}/_apis/wit/attachments/{GUID}\">"
        ),
        ORG,
    );
    assert_eq!(
        out,
        format!(
            "<img><img><img><img src=\"/api/work/attachments/{GUID}\">\
             <img src=\"/api/work/attachments/{GUID}?name=b.png\">\
             <img src=\"/api/work/attachments/{GUID}\">"
        )
    );
}

#[tokio::test]
async fn attachment_route_rejects_a_non_uuid_and_never_takes_a_url() {
    let fake = FakeAzdo::start(|req: &Request| {
        // Org-level path: an item synced from another project's scope resolves too.
        if req.path() == format!("/_apis/wit/attachments/{GUID}") {
            (200, "image/png".to_owned(), "PNGDATA".to_owned())
        } else {
            (404, "application/json".to_owned(), "{}".to_owned())
        }
    });
    let s = server(&fake.url, "", true).await;
    for bad in [
        "not-a-guid",
        "..%2F..%2Fsecrets",
        "0f8fad5b-d9cb-469f-a165-70867728950e0",
    ] {
        let (status, body) = s.get(&format!("/api/work/attachments/{bad}")).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}: {body}");
    }
    assert!(fake.requests().is_empty(), "a bad guid reached AzDO");
    let path = format!("/api/work/attachments/{GUID}?name=shot.png&url=http://127.0.0.1:9/evil");
    for _ in 0..2 {
        let response = s
            .client
            .get(format!("{}{path}", s.base))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()["content-type"], "image/png");
        assert_eq!(response.headers()["x-content-type-options"], "nosniff");
        assert_eq!(response.text().await.unwrap(), "PNGDATA");
    }
    let requests = fake.requests();
    assert_eq!(requests.len(), 1, "second call must come from the cache");
    assert_eq!(requests[0].path(), format!("/_apis/wit/attachments/{GUID}"));
    assert!(requests[0].authorization.starts_with("Basic "));
    assert!(
        s.data_dir
            .join("work_board")
            .join("attachments")
            .join(GUID)
            .is_file()
    );
    // Upstream failure: 502, nothing cached.
    let other = "11111111-2222-3333-4444-555555555555";
    let (status, _) = s.get(&format!("/api/work/attachments/{other}")).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
}

#[tokio::test]
async fn sync_endpoint_needs_json_and_409s_when_busy() {
    let board = Taskboard::default();
    let fake = FakeAzdo::start(move |req: &Request| {
        if req.path().ends_with("/work/teamsettings/iterations") {
            std::thread::sleep(Duration::from_millis(1500));
        }
        board.reply(req)
    });
    let s = server(&fake.url, "", true).await;
    let (status, _) = s.post_sync(None).await;
    assert_eq!(status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
    let (status, _) = s.post_sync(Some("text/plain")).await;
    assert_eq!(status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
    assert!(fake.requests().is_empty());
    let (status, body) = s.post_sync(Some("application/json")).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    let deadline = Instant::now() + Duration::from_secs(5);
    while !s.sync.busy() {
        assert!(Instant::now() < deadline, "sync never started");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let (status, body) = s.post_sync(Some("application/json")).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    let deadline = Instant::now() + Duration::from_secs(10);
    while s.sync.busy() {
        assert!(Instant::now() < deadline, "sync never finished");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let (_, tree) = s.get_json("/api/work/tree").await;
    assert_eq!(
        tree[0]["scope"], SCOPE,
        "the page's sync ran BoardSync::run"
    );
}

#[tokio::test]
async fn guard_matches_kanban() {
    let s = server(ORG, "s3cret", true).await;
    let foreign = s
        .client
        .get(format!("{}/api/work/tree", s.base))
        .header("host", format!("evil.example:{}", s.port))
        .header("x-api-secret", "s3cret")
        .send()
        .await
        .unwrap();
    assert_eq!(foreign.status(), StatusCode::FORBIDDEN);
    let (status, body) = s.get_json("/api/work/tree").await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body, json!({"error": "unauthorized"}));
    let ok = s
        .client
        .get(format!("{}/api/work/tree", s.base))
        .header("x-api-secret", "s3cret")
        .send()
        .await
        .unwrap();
    assert_eq!(ok.status(), StatusCode::OK);
    // The page and its script are exempt from the secret, not from the Host check.
    for page in ["/work", "/work.js"] {
        let (status, _) = s.get(page).await;
        assert_eq!(status, StatusCode::OK, "{page}");
    }
    let foreign_page = s
        .client
        .get(format!("{}/work", s.base))
        .header("host", format!("evil.example:{}", s.port))
        .send()
        .await
        .unwrap();
    assert_eq!(foreign_page.status(), StatusCode::FORBIDDEN);
    let not_json = s
        .client
        .post(format!("{}/api/work/sync", s.base))
        .header("x-api-secret", "s3cret")
        .header("content-type", "text/plain")
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(not_json.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
}

#[tokio::test]
async fn routes_answer_503_until_the_board_is_ready() {
    let s = server(ORG, "", false).await;
    for path in [
        "/api/work/tree",
        "/api/work/board?scope=Proj%2FTeamA",
        "/api/work/items/10",
        &format!("/api/work/attachments/{GUID}"),
    ] {
        let (status, body) = s.get_json(path).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{path}");
        assert_eq!(body, json!({"error": "work board not ready"}), "{path}");
    }
    let (status, body) = s.post_sync(Some("application/json")).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(body, json!({"error": "work board not ready"}));
    let (status, _) = s.get("/work").await;
    assert_eq!(status, StatusCode::OK);
}
