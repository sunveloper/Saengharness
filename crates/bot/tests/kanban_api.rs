//! Kanban REST routes over a real loopback socket; doc `docs/kanban.md`.

use std::sync::{Arc, Mutex, OnceLock};

use bot::kanban::{self, Card, Config, Kanban};
use bot::kanban_api::{self, Hooks, KanbanApi};
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};

#[derive(Default)]
struct FakeHooks {
    done: Mutex<Vec<i64>>,
    killed: Mutex<Vec<String>>,
}

impl Hooks for FakeHooks {
    fn card_done(&self, card: Card) {
        self.done.lock().unwrap().push(card.id);
    }
    fn kill_job(&self, job_id: &str) {
        self.killed.lock().unwrap().push(job_id.to_owned());
    }
    fn thread_url(&self, thread_id: i64) -> Option<String> {
        Some(format!("https://discord.com/channels/1/{thread_id}"))
    }
}

struct Server {
    base: String,
    client: reqwest::Client,
    hooks: Arc<FakeHooks>,
    store: Arc<Kanban>,
    data_dir: std::path::PathBuf,
    _dir: crate::scratch::Scratch,
}

async fn server(secret: &str) -> Server {
    let dir = crate::scratch::Scratch::new();
    let store = Arc::new(Kanban::open(&dir.path().join("bot.db")).unwrap());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let hooks = Arc::new(FakeHooks::default());
    let slot: Arc<OnceLock<Arc<dyn Hooks>>> = Arc::new(OnceLock::new());
    let _ = slot.set(hooks.clone());
    let data_dir = dir.path().join("data");
    let api = Arc::new(KanbanApi {
        store: store.clone(),
        config: Config {
            api_secret: secret.to_owned(),
            ..Config::default()
        },
        port,
        data_dir: data_dir.clone(),
        models: Arc::new(OnceLock::new()),
        hooks: slot,
    });
    tokio::spawn(async move { axum::serve(listener, kanban_api::routes(api)).await });
    Server {
        _dir: dir,
        base: format!("http://127.0.0.1:{port}"),
        client: reqwest::Client::new(),
        hooks,
        store,
        data_dir,
    }
}

impl Server {
    fn repo(&self, name: &str) -> String {
        let path = self._dir.path().join(name);
        std::fs::create_dir_all(&path).unwrap();
        path.to_string_lossy().into_owned()
    }

    async fn call(&self, method: Method, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        let mut request = self
            .client
            .request(method.clone(), format!("{}{path}", self.base));
        if method != Method::GET {
            request = request.header("content-type", "application/json");
        }
        if let Some(body) = body {
            request = request.body(body.to_string());
        }
        let response = request.send().await.unwrap();
        let status = response.status();
        let text = response.text().await.unwrap();
        (status, serde_json::from_str(&text).unwrap_or(Value::Null))
    }

    async fn board(&self) -> i64 {
        let repo = self.repo("repo");
        let (status, board) = self
            .call(
                Method::POST,
                "/api/kanban/boards",
                Some(json!({"repo_path": repo})),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{board}");
        board["id"].as_i64().unwrap()
    }

    async fn card(&self, board: i64) -> Value {
        let (status, card) = self
            .call(
                Method::POST,
                "/api/kanban/cards",
                Some(json!({"board_id": board, "title": "t", "description": "d"})),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{card}");
        card
    }
}

#[tokio::test]
async fn card_json_has_thread_url_and_commit_status() {
    let s = server("").await;
    let board = s.board().await;
    let card = s.card(board).await;
    assert_eq!(card["thread_url"], Value::Null);
    let id = card["id"].as_i64().unwrap();
    let fields = json!({"thread_id": 77, "commit_status": "Pushed"});
    s.store
        .update_card(id, fields.as_object().unwrap())
        .unwrap();
    let (_, cards) = s.call(Method::GET, "/api/kanban/cards", None).await;
    assert_eq!(cards[0]["thread_url"], "https://discord.com/channels/1/77");
    assert_eq!(cards[0]["commit_status"], "Pushed");
}

#[tokio::test]
async fn meta_lists_enums_settings_and_models_per_backend() {
    let s = server("").await;
    let (status, meta) = s.call(Method::GET, "/api/kanban/meta", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(meta["statuses"], json!(kanban::STATUSES));
    assert_eq!(meta["priorities"], json!(kanban::PRIORITIES));
    let mut settings: Vec<&String> = meta["settings"].as_object().unwrap().keys().collect();
    settings.sort();
    assert_eq!(
        settings,
        ["max_parallel", "poll_s", "start_delay_s", "timeout_min"]
    );
    let mut models: Vec<&String> = meta["models"].as_object().unwrap().keys().collect();
    models.sort();
    let backends: Vec<String> = serde_json::from_value(meta["backends"].clone()).unwrap();
    assert_eq!(models, backends.iter().collect::<Vec<_>>());
    assert!(!backends.is_empty());
}

#[tokio::test]
async fn board_create_validates_and_dedups() {
    let s = server("").await;
    let missing = s._dir.path().join("nope").to_string_lossy().into_owned();
    let (status, body) = s
        .call(
            Method::POST,
            "/api/kanban/boards",
            Some(json!({"repo_path": missing})),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body["error"].as_str().unwrap().contains("not a directory"));
    let (status, _) = s
        .call(Method::POST, "/api/kanban/boards", Some(json!({})))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let response = s
        .client
        .post(format!("{}/api/kanban/boards", s.base))
        .header("content-type", "application/json")
        .body("{bad")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);

    let repo = s.repo("myrepo");
    let (first, a) = s
        .call(
            Method::POST,
            "/api/kanban/boards",
            Some(json!({"repo_path": repo})),
        )
        .await;
    let (second, b) = s
        .call(
            Method::POST,
            "/api/kanban/boards",
            Some(json!({"repo_path": repo})),
        )
        .await;
    assert_eq!((first, second), (StatusCode::CREATED, StatusCode::OK));
    assert_eq!(a["id"], b["id"]);
    assert_eq!(a["name"], "myrepo");
}

#[tokio::test]
async fn card_crud_round_trip() {
    let s = server("").await;
    let board = s.board().await;
    let card = s.card(board).await;
    assert_eq!(card["status"], "To Do");
    assert!(card["not_before"].is_number());
    let id = card["id"].as_i64().unwrap();
    let (_, cards) = s
        .call(
            Method::GET,
            &format!("/api/kanban/cards?board_id={board}"),
            None,
        )
        .await;
    assert_eq!(cards.as_array().unwrap().len(), 1);
    let (status, patched) = s
        .call(
            Method::PATCH,
            &format!("/api/kanban/cards/{id}"),
            Some(json!({"priority": 0})),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(patched["priority"], 0);
    let (_, events) = s
        .call(Method::GET, &format!("/api/kanban/cards/{id}/events"), None)
        .await;
    assert_eq!(events, json!([]));
    let (status, _) = s
        .call(Method::DELETE, &format!("/api/kanban/cards/{id}"), None)
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, body) = s
        .call(Method::DELETE, &format!("/api/kanban/cards/{id}"), None)
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body, json!({"error": "not found"}));
}

#[tokio::test]
async fn patch_refuses_status_and_bot_owned_fields() {
    let s = server("").await;
    let board = s.board().await;
    let id = s.card(board).await["id"].as_i64().unwrap();
    let path = format!("/api/kanban/cards/{id}");
    let (status, _) = s
        .call(Method::PATCH, &path, Some(json!({"status": "Done"})))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, body) = s
        .call(Method::PATCH, &path, Some(json!({"last_job_id": "x"})))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "last_job_id is set by the bot");
    let (status, body) = s
        .call(
            Method::POST,
            "/api/kanban/cards",
            Some(json!({"board_id": board, "title": "t", "thread_id": 5})),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "thread_id is set by the bot");
    let (status, _) = s
        .call(
            Method::POST,
            "/api/kanban/cards",
            Some(json!({"board_id": board, "title": "t", "priority": "high"})),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(s.store.get_card(id).unwrap().unwrap().status, "To Do");
}

#[tokio::test]
async fn status_route_records_owner_event() {
    let s = server("").await;
    let board = s.board().await;
    let id = s.card(board).await["id"].as_i64().unwrap();
    let path = format!("/api/kanban/cards/{id}/status");
    let (status, card) = s
        .call(
            Method::POST,
            &path,
            Some(json!({"status": "Blocked", "note": "waiting"})),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(card["note"], "waiting");
    assert_eq!(card["not_before"], Value::Null);
    let events = s.store.list_events(id).unwrap();
    assert_eq!(events.last().unwrap().actor, "owner");
    let (status, _) = s
        .call(Method::POST, &path, Some(json!({"status": "Nope"})))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(s.hooks.done.lock().unwrap().is_empty());
}

#[tokio::test]
async fn done_schedules_finish_once() {
    let s = server("").await;
    let board = s.board().await;
    let id = s.card(board).await["id"].as_i64().unwrap();
    let path = format!("/api/kanban/cards/{id}/status");
    s.call(Method::POST, &path, Some(json!({"status": "Done"})))
        .await;
    s.call(Method::POST, &path, Some(json!({"status": "Done"})))
        .await;
    s.call(Method::POST, &path, Some(json!({"status": "Review"})))
        .await;
    assert_eq!(*s.hooks.done.lock().unwrap(), [id]);
}

#[tokio::test]
async fn start_sets_start_at_now() {
    let s = server("").await;
    let board = s.board().await;
    let id = s.card(board).await["id"].as_i64().unwrap();
    let (status, card) = s
        .call(Method::POST, &format!("/api/kanban/cards/{id}/start"), None)
        .await;
    assert_eq!(status, StatusCode::OK);
    assert!(card["start_at"].is_number());
    assert!(card["not_before"].as_f64().unwrap() <= kanban::now());
    let (status, _) = s
        .call(Method::POST, "/api/kanban/cards/999/start", None)
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn delete_in_progress_kills_job() {
    let s = server("").await;
    let board = s.board().await;
    let id = s.card(board).await["id"].as_i64().unwrap();
    s.store
        .set_status(id, "In Progress", "bot", None, kanban::now())
        .unwrap();
    let fields = json!({"last_job_id": "job9"});
    s.store
        .update_card(id, fields.as_object().unwrap())
        .unwrap();
    let (status, _) = s
        .call(Method::DELETE, &format!("/api/kanban/cards/{id}"), None)
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(*s.hooks.killed.lock().unwrap(), ["job9"]);
    let (status, _) = s.call(Method::DELETE, "/api/kanban/cards/999", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn prompts_round_trip_to_override_file() {
    let s = server("").await;
    let (status, body) = s
        .call(Method::GET, "/api/kanban/prompts/In%20Progress", None)
        .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body["text"].as_str().unwrap().contains("{card_id}"));
    let (status, _) = s
        .call(
            Method::PUT,
            "/api/kanban/prompts/In%20Progress",
            Some(json!({"text": "new {card_id} ✓"})),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let (_, body) = s
        .call(Method::GET, "/api/kanban/prompts/In%20Progress", None)
        .await;
    assert_eq!(body["text"], "new {card_id} ✓");
    let saved = kanban::template_override(&s.data_dir, "In Progress");
    assert_eq!(std::fs::read_to_string(saved).unwrap(), "new {card_id} ✓");
    let (status, _) = s.call(Method::GET, "/api/kanban/prompts/Nope", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = s
        .call(
            Method::PUT,
            "/api/kanban/prompts/Done",
            Some(json!({"text": " "})),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn secret_guards_api_but_not_page() {
    let s = server("x").await;
    let page = s
        .client
        .get(format!("{}/kanban", s.base))
        .send()
        .await
        .unwrap();
    assert_eq!(page.status(), StatusCode::OK);
    assert!(
        page.headers()["content-type"]
            .to_str()
            .unwrap()
            .starts_with("text/html")
    );
    assert!(!page.text().await.unwrap().contains("\"x\""));
    let (status, body) = s.call(Method::GET, "/api/kanban/meta", None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body, json!({"error": "unauthorized"}));
    for (name, value) in [("authorization", "Bearer x"), ("x-api-secret", "x")] {
        let response = s
            .client
            .get(format!("{}/api/kanban/fs", s.base))
            .header(name, value)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{name}");
    }
}

#[tokio::test]
async fn foreign_host_origin_and_content_type_are_refused() {
    let s = server("").await;
    let host = s
        .client
        .get(format!("{}/api/kanban/meta", s.base))
        .header("host", "evil.example:80")
        .send()
        .await
        .unwrap();
    assert_eq!(host.status(), StatusCode::FORBIDDEN);
    let origin = s
        .client
        .get(format!("{}/api/kanban/meta", s.base))
        .header("origin", "http://evil.example")
        .send()
        .await
        .unwrap();
    assert_eq!(origin.status(), StatusCode::FORBIDDEN);
    let plain = s
        .client
        .post(format!("{}/api/kanban/boards", s.base))
        .header("content-type", "text/plain")
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(plain.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
}

#[tokio::test]
async fn fs_lists_dirs_only_and_remembers_last_path() {
    let s = server("").await;
    let root = s.repo("pick");
    std::fs::create_dir_all(std::path::Path::new(&root).join("sub")).unwrap();
    std::fs::write(std::path::Path::new(&root).join("file.txt"), "x").unwrap();
    let url = format!("/api/kanban/fs?path={}", urlencode(&root));
    let (status, body) = s.call(Method::GET, &url, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["dirs"], json!(["sub"]));
    let absolute = std::path::absolute(&root).unwrap();
    assert_eq!(body["path"], absolute.to_string_lossy().as_ref());
    assert_eq!(
        body["parent"],
        absolute.parent().unwrap().to_string_lossy().as_ref()
    );
    let (_, last) = s.call(Method::GET, "/api/kanban/fs", None).await;
    assert_eq!(last["path"], body["path"]);
    let (_, into) = s.call(Method::GET, &format!("{url}&into=sub"), None).await;
    assert_eq!(into["dirs"], json!([]));
    let bad = format!(
        "/api/kanban/fs?path={}",
        urlencode(&format!("{root}/missing"))
    );
    let (status, body) = s.call(Method::GET, &bad, None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body["error"].is_string());
}

fn urlencode(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}
