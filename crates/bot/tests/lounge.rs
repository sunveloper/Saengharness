//! AI Lounge + scheduled-task REST routes over a real loopback socket, and the scheduler tick
//! with a fake host. //! Doc `docs/lounge.md`.

use std::sync::{Arc, Mutex};

use bot::lounge::{self, Lounge, LoungeApi, MAX_ENTRIES};
use bot::out::ChannelState;
use bot::scheduler::{self, Host, HostFut};
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};

struct Server {
    base: String,
    port: u16,
    client: reqwest::Client,
    store: Arc<Lounge>,
    secret: String,
    _dir: crate::scratch::Scratch,
}

async fn server(secret: &str) -> Server {
    let dir = crate::scratch::Scratch::new();
    let store = Arc::new(Lounge::open(&dir.path().join("bot.db")).unwrap());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let api = Arc::new(LoungeApi {
        store: store.clone(),
        port,
        secret: secret.to_owned(),
    });
    tokio::spawn(async move { axum::serve(listener, lounge::routes(api)).await });
    Server {
        _dir: dir,
        base: format!("http://127.0.0.1:{port}"),
        port,
        client: reqwest::Client::new(),
        store,
        secret: secret.to_owned(),
    }
}

impl Server {
    async fn raw(&self, method: Method, path: &str, body: Option<&str>) -> (StatusCode, Value) {
        let mut request = self
            .client
            .request(method.clone(), format!("{}{path}", self.base));
        if method != Method::GET {
            request = request.header("content-type", "application/json");
        }
        if !self.secret.is_empty() {
            request = request.header("X-Api-Secret", &self.secret);
        }
        if let Some(body) = body {
            request = request.body(body.to_owned());
        }
        let response = request.send().await.unwrap();
        let status = response.status();
        let text = response.text().await.unwrap();
        (status, serde_json::from_str(&text).unwrap_or(Value::Null))
    }

    async fn call(&self, method: Method, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        let body = body.map(|b| b.to_string());
        self.raw(method, path, body.as_deref()).await
    }
}

// ── lounge ──

#[tokio::test]
async fn a_post_is_returned_201_and_listed_with_both_key_spellings() {
    let s = server("").await;
    let (status, body) = s
        .call(
            Method::POST,
            "/api/lounge",
            Some(json!({"label": "claude", "message": " hi ", "channel_id": 42})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["status"], "ok");
    let entry = &body["entry"];
    assert_eq!(
        (
            &entry["agent"],
            &entry["label"],
            &entry["msg"],
            &entry["message"]
        ),
        (
            &json!("claude"),
            &json!("claude"),
            &json!("hi"),
            &json!("hi")
        )
    );
    assert_eq!(entry["channel_id"], 42);
    assert!(entry["ts"].as_f64().unwrap() > 1.0e9);
    let (status, list) = s.call(Method::GET, "/api/lounge", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(list.as_array().unwrap(), &vec![entry.clone()]);
}

#[tokio::test]
async fn agent_defaults_to_agy_and_channel_id_may_be_absent() {
    let s = server("").await;
    let (_, body) = s
        .call(
            Method::POST,
            "/api/lounge",
            Some(json!({"msg": "x", "agent": "  "})),
        )
        .await;
    assert_eq!(body["entry"]["agent"], "agy");
    assert_eq!(body["entry"]["channel_id"], Value::Null);
}

#[tokio::test]
async fn the_lounge_keeps_the_last_fifty_entries() {
    let s = server("").await;
    for i in 0..MAX_ENTRIES + 5 {
        let (status, _) = s
            .call(
                Method::POST,
                "/api/lounge",
                Some(json!({"msg": format!("m{i}")})),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED);
    }
    let (_, list) = s.call(Method::GET, "/api/lounge", None).await;
    let list = list.as_array().unwrap();
    assert_eq!(list.len(), 50);
    assert_eq!(list[0]["msg"], "m5", "oldest first, the first five trimmed");
    assert_eq!(list[49]["msg"], "m54");
    let recent = s.store.recent(10);
    assert_eq!(recent.len(), 10);
    assert_eq!(recent[9]["message"], "m54");
}

#[tokio::test]
async fn bad_lounge_bodies_get_400() {
    let s = server("").await;
    let (status, body) = s.raw(Method::POST, "/api/lounge", Some("{nope")).await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::BAD_REQUEST, Some("invalid JSON body"))
    );
    let (status, body) = s.raw(Method::POST, "/api/lounge", Some("[1,2]")).await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::BAD_REQUEST, Some("body must be a JSON object"))
    );
    let (status, body) = s
        .call(Method::POST, "/api/lounge", Some(json!({"msg": "  "})))
        .await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::BAD_REQUEST, Some("msg field is required"))
    );
    let (status, _) = s
        .call(
            Method::POST,
            "/api/lounge",
            Some(json!({"msg": "x", "channel_id": [1]})),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

// ── HTTP security ──

#[tokio::test]
async fn the_secret_guards_lounge_and_tasks_when_set() {
    let s = server("s3cret").await;
    for path in ["/api/lounge", "/api/tasks"] {
        let bare = s
            .client
            .get(format!("{}{path}", s.base))
            .send()
            .await
            .unwrap();
        assert_eq!(bare.status(), StatusCode::UNAUTHORIZED, "{path}");
        let body: Value = bare.json().await.unwrap();
        assert_eq!(body["error"], "unauthorized");
        let bearer = s
            .client
            .get(format!("{}{path}", s.base))
            .header("Authorization", "Bearer s3cret")
            .send()
            .await
            .unwrap();
        assert_eq!(bearer.status(), StatusCode::OK, "{path}");
    }
    let (status, _) = s.call(Method::GET, "/api/lounge", None).await;
    assert_eq!(status, StatusCode::OK, "X-Api-Secret works too");
}

#[tokio::test]
async fn a_foreign_host_or_origin_gets_403_and_a_non_json_write_415() {
    let s = server("").await;
    let foreign = s
        .client
        .get(format!("{}/api/lounge", s.base))
        .header("Host", "evil.example")
        .send()
        .await
        .unwrap();
    assert_eq!(foreign.status(), StatusCode::FORBIDDEN);
    let origin = s
        .client
        .get(format!("{}/api/tasks", s.base))
        .header("Origin", "http://evil.example")
        .send()
        .await
        .unwrap();
    assert_eq!(origin.status(), StatusCode::FORBIDDEN);
    let local = s
        .client
        .get(format!("{}/api/tasks", s.base))
        .header("Origin", format!("http://localhost:{}", s.port))
        .send()
        .await
        .unwrap();
    assert_eq!(local.status(), StatusCode::OK);
    let form = s
        .client
        .post(format!("{}/api/lounge", s.base))
        .header("content-type", "text/plain")
        .body("msg=x")
        .send()
        .await
        .unwrap();
    assert_eq!(form.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
}

// ── tasks ──

#[tokio::test]
async fn a_task_is_created_listed_and_deleted() {
    let s = server("").await;
    let (status, task) = s
        .call(
            Method::POST,
            "/api/tasks",
            Some(json!({"channel_id": 7, "prompt": " ping ", "interval_seconds": 60})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{task}");
    assert_eq!(
        (
            &task["channel_id"],
            &task["prompt"],
            &task["interval_seconds"],
            &task["active"]
        ),
        (&json!(7), &json!("ping"), &json!(60), &json!(1))
    );
    let next = task["next_run_at"].as_f64().unwrap();
    let created = task["created_at"].as_f64().unwrap();
    assert!((next - created - 60.0).abs() < 1e-6);
    let id = task["id"].as_i64().unwrap();
    let (_, list) = s.call(Method::GET, "/api/tasks", None).await;
    assert_eq!(list.as_array().unwrap(), &vec![task.clone()]);

    let (status, body) = s
        .call(Method::DELETE, &format!("/api/tasks/{id}"), None)
        .await;
    assert_eq!(
        (status, &body),
        (StatusCode::OK, &json!({"status": "deactivated"}))
    );
    let (_, list) = s.call(Method::GET, "/api/tasks", None).await;
    assert_eq!(list, json!([]));
    assert!(
        s.store.task(id).unwrap().is_none(),
        "closed task row deleted"
    );
    let (status, body) = s
        .call(Method::DELETE, &format!("/api/tasks/{id}"), None)
        .await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::NOT_FOUND, Some("task not found"))
    );
    let (status, body) = s.call(Method::DELETE, "/api/tasks/abc", None).await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::BAD_REQUEST, Some("task_id must be an integer"))
    );
}

#[tokio::test]
async fn bad_task_bodies_get_400_with_the_documented_messages() {
    let s = server("").await;
    let cases = [
        (
            json!({"channel_id": -1, "prompt": "p", "interval_seconds": 60}),
            "channel_id must be a non-negative integer",
        ),
        (
            json!({"channel_id": true, "prompt": "p", "interval_seconds": 60}),
            "channel_id must be a non-negative integer",
        ),
        (
            json!({"channel_id": "7", "prompt": "p", "interval_seconds": 60}),
            "channel_id must be a non-negative integer",
        ),
        (
            json!({"channel_id": 7, "prompt": " ", "interval_seconds": 60}),
            "prompt is required",
        ),
        (
            json!({"channel_id": 7, "prompt": "p", "interval_seconds": 59}),
            "interval_seconds must be an integer >= 60",
        ),
        (
            json!({"channel_id": 7, "prompt": "p", "interval_seconds": 60.5}),
            "interval_seconds must be an integer >= 60",
        ),
        (
            json!({"channel_id": 7, "prompt": "p"}),
            "interval_seconds must be an integer >= 60",
        ),
        (json!([1]), "body must be a JSON object"),
        (json!("text"), "body must be a JSON object"),
    ];
    for (body, message) in cases {
        let (status, reply) = s.call(Method::POST, "/api/tasks", Some(body.clone())).await;
        assert_eq!(
            (status, reply["error"].as_str()),
            (StatusCode::BAD_REQUEST, Some(message)),
            "{body}"
        );
    }
    let (status, reply) = s.raw(Method::POST, "/api/tasks", Some("{")).await;
    assert_eq!(
        (status, reply["error"].as_str()),
        (StatusCode::BAD_REQUEST, Some("invalid JSON body"))
    );
    assert!(s.store.tasks().unwrap().is_empty());
}

// ── scheduler ──

#[test]
fn the_next_run_keeps_the_grid_and_skips_missed_runs() {
    assert_eq!(scheduler::next_run(100.0, 60, 100.0), 160.0);
    assert_eq!(
        scheduler::next_run(100.0, 60, 130.0),
        160.0,
        "late tick: no drift"
    );
    assert_eq!(
        scheduler::next_run(100.0, 60, 160.0),
        220.0,
        "strictly after now"
    );
    assert_eq!(
        scheduler::next_run(100.0, 60, 400.0),
        460.0,
        "missed runs skipped, no burst"
    );
}

#[derive(Default)]
struct FakeHost {
    states: Mutex<Vec<(i64, Option<ChannelState>)>>,
    started: Mutex<Vec<(i64, String)>>,
}

impl FakeHost {
    fn with(states: &[(i64, Option<ChannelState>)]) -> Self {
        Self {
            states: Mutex::new(states.to_vec()),
            ..Self::default()
        }
    }
}

impl Host for FakeHost {
    fn state(&self, channel: i64) -> HostFut<'_, Option<ChannelState>> {
        let state = self
            .states
            .lock()
            .unwrap()
            .iter()
            .find(|(c, _)| *c == channel)
            .map_or(Some(ChannelState::Open), |(_, s)| *s);
        Box::pin(async move { state })
    }
    fn start(&self, channel: i64, prompt: String) -> bool {
        self.started.lock().unwrap().push((channel, prompt));
        true
    }
}

fn store() -> (tempfile::TempDir, Lounge) {
    let dir = tempfile::tempdir().unwrap();
    let store = Lounge::open(&dir.path().join("bot.db")).unwrap();
    (dir, store)
}

#[tokio::test]
async fn due_tasks_fire_in_id_order_even_on_one_busy_thread_and_reschedule_on_the_grid() {
    let (_dir, store) = store();
    let a = store.create_task(5, "first", 60, 1000.0).unwrap();
    let b = store.create_task(5, "second", 120, 1000.0).unwrap();
    let later = store.create_task(6, "later", 600, 1000.0).unwrap();
    let host = FakeHost::default();
    // a due at 1060, b at 1120; the tick lands late at 1130.
    let fired = scheduler::run_due(&store, &host, 1130.0).await;
    assert_eq!(fired, 2);
    assert_eq!(
        *host.started.lock().unwrap(),
        vec![(5, "first".to_owned()), (5, "second".to_owned())],
        "same thread: both handed to the job queue, oldest task first"
    );
    assert_eq!(store.task(a.id).unwrap().unwrap().next_run_at, 1180.0);
    assert_eq!(store.task(b.id).unwrap().unwrap().next_run_at, 1240.0);
    assert_eq!(store.task(later.id).unwrap().unwrap().next_run_at, 1600.0);
    assert_eq!(
        scheduler::run_due(&store, &host, 1131.0).await,
        0,
        "nothing due"
    );
}

#[tokio::test]
async fn a_vanished_thread_closes_its_task_and_a_closed_one_skips_the_run() {
    let (_dir, store) = store();
    let gone = store.create_task(1, "gone", 60, 0.0).unwrap();
    let closed = store.create_task(2, "closed", 60, 0.0).unwrap();
    let unknown = store.create_task(3, "lookup failed", 60, 0.0).unwrap();
    let host = FakeHost::with(&[
        (1, Some(ChannelState::Gone)),
        (2, Some(ChannelState::Closed)),
        (3, None),
    ]);
    let fired = scheduler::run_due(&store, &host, 61.0).await;
    assert_eq!(fired, 1);
    assert!(
        store.task(gone.id).unwrap().is_none(),
        "gone thread: task deleted"
    );
    let kept = store
        .task(closed.id)
        .unwrap()
        .expect("archived thread keeps its task");
    assert_eq!(kept.next_run_at, 120.0);
    assert_eq!(store.task(unknown.id).unwrap().unwrap().next_run_at, 120.0);
    assert_eq!(
        *host.started.lock().unwrap(),
        vec![(3, "lookup failed".to_owned())],
        "a failed lookup still fires: the job path reports a dead channel itself"
    );
}

#[tokio::test]
async fn the_dropped_codegraph_route_is_404() {
    let s = server("").await;
    for method in [Method::GET, Method::POST] {
        let (status, _) = s.raw(method, "/api/codegraph", Some("{}")).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }
}

// ── schedule_wakeup (M11 T5) ─────────────────────────────────────────

fn wakeup_env(db: &std::path::Path, channel: &str) -> impl Fn(&str) -> Option<String> {
    let db = db.to_string_lossy().into_owned();
    let channel = channel.to_string();
    move |k: &str| match k {
        bot::wakeup::DB_ENV => Some(db.clone()),
        bot::wakeup::CHANNEL_ENV => Some(channel.clone()),
        _ => None,
    }
}

#[test]
fn a_wakeup_is_one_task_per_thread_and_bad_input_is_an_error_result() {
    let (dir, store) = store();
    let db = dir.path().join("bot.db");
    let env = wakeup_env(&db, "42");
    let first = bot::wakeup::call(
        &json!({"delay_seconds": 120, "prompt": " check CI "}),
        &env,
        1000.0,
    );
    assert_eq!(first["runsAt"], 1120.0, "{first}");
    let second = bot::wakeup::call(
        &json!({"delay_seconds": 300, "prompt": "check again"}),
        &env,
        1000.0,
    );
    store.create_task(42, "every hour", 3600, 1000.0).unwrap();
    let tasks = store.tasks().unwrap();
    let wakeups: Vec<_> = tasks.iter().filter(|t| t.once).collect();
    assert_eq!(wakeups.len(), 1, "{tasks:?}");
    assert_eq!(
        (wakeups[0].id, wakeups[0].prompt.as_str()),
        (second["taskId"].as_i64().unwrap(), "check again")
    );
    assert_eq!(
        tasks.iter().filter(|t| !t.once).count(),
        1,
        "a repeating task stays"
    );
    let err = |input: serde_json::Value| {
        bot::wakeup::call(&input, &env, 0.0)["errorMessage"]
            .as_str()
            .unwrap()
            .to_string()
    };
    assert_eq!(
        err(json!({"delay_seconds": 59, "prompt": "x"})),
        "delay_seconds must be between 60 and 604800"
    );
    assert_eq!(
        err(json!({"delay_seconds": 60, "prompt": "  "})),
        "prompt is required"
    );
    assert_eq!(
        err(json!({"prompt": "x"})),
        "delay_seconds must be an integer"
    );
    let none = |_: &str| None;
    assert!(
        bot::wakeup::call(&json!({"delay_seconds": 60, "prompt": "x"}), &none, 0.0)["errorMessage"]
            .as_str()
            .unwrap()
            .contains("no scheduler")
    );
    assert!(bot::wakeup::harness_env(None, 42).is_empty());
    assert_eq!(
        bot::wakeup::harness_env(Some(&db), 42)[1],
        (bot::wakeup::CHANNEL_ENV.to_string(), "42".to_string())
    );
}

/// Owner 2026-10-29 (job 28bf00ca woke the thread at 03:06 unannounced): every scheduled wakeup
/// shows on the turn's reply with its run time and why; the newest wins (it replaces the rest).
#[test]
fn a_scheduled_wakeup_leaves_a_marker_the_reply_notice_reads() {
    let input =
        json!({"delay_seconds": 3600, "prompt": "rerun smokes", "reason": "limit resets at 3am"});
    let out = json!({"taskId": 1, "runsAt": 4600.0, "inSeconds": 3600});
    let early = bot::wakeup::marker(
        &json!({"delay_seconds": 60, "prompt": "x"}),
        &json!({"taskId": 0, "runsAt": 1060.0}),
    )
    .unwrap();
    let late = bot::wakeup::marker(&input, &out).unwrap();
    assert!(late.starts_with(bot::wakeup::MARK), "{late}");
    let stderr = format!("[harness:info] noise\n{early}\nother\n{late}\n");
    let notice = bot::wakeup::notice(&stderr, 1000.0).expect("notice");
    assert!(notice.starts_with('⏰'), "{notice}");
    assert!(
        notice.contains(&bot::live_progress::clock(4600.0)),
        "{notice}"
    );
    assert!(notice.contains("1h0m0s"), "span to the run: {notice}");
    assert!(notice.contains("limit resets at 3am"), "{notice}");
    // No reason: the prompt says what will run.
    let bare = bot::wakeup::notice(&early, 1000.0).unwrap();
    assert!(bare.contains("1m0s") && bare.ends_with('x'), "{bare}");
    // A failed call schedules nothing: no marker, no notice.
    assert!(bot::wakeup::marker(&input, &json!({"errorMessage": "no thread"})).is_none());
    assert!(bot::wakeup::notice("[harness:info] nothing", 0.0).is_none());
}

#[tokio::test]
async fn a_wakeup_fires_once_then_is_gone() {
    let (_dir, store) = store();
    let wake = store.create_wakeup(9, "look again", 60, 1000.0).unwrap();
    assert_eq!(wake.state, bot::lounge::WAKE_ASKED);
    store
        .confirm_wakeup(wake.id, 1000.0)
        .unwrap()
        .expect("armed");
    let repeat = store.create_task(9, "hourly", 3600, 1000.0).unwrap();
    let host = FakeHost::default();
    assert_eq!(scheduler::run_due(&store, &host, 1059.0).await, 0);
    assert_eq!(scheduler::run_due(&store, &host, 1061.0).await, 1);
    assert_eq!(
        *host.started.lock().unwrap(),
        vec![(9, "look again".to_owned())]
    );
    assert!(
        store.task(wake.id).unwrap().is_none(),
        "one-shot deleted after firing"
    );
    assert_eq!(
        scheduler::run_due(&store, &host, 1200.0).await,
        0,
        "never fires twice"
    );
    assert!(store.task(repeat.id).unwrap().is_some());
}

/// Owner 2026-11-09: an unconfirmed wakeup never runs; past its time it expires into a note the
/// owner's next message carries, once.
#[tokio::test]
async fn an_unconfirmed_wakeup_expires_instead_of_firing() {
    let (_dir, store) = store();
    let wake = store.create_wakeup(9, "look again", 60, 1000.0).unwrap();
    let host = FakeHost::default();
    assert_eq!(scheduler::run_due(&store, &host, 1061.0).await, 0);
    assert!(host.started.lock().unwrap().is_empty());
    assert_eq!(
        store.task(wake.id).unwrap().unwrap().state,
        bot::lounge::WAKE_EXPIRED
    );
    assert!(store.tasks().unwrap().is_empty(), "a note is no live task");
    assert!(
        store.confirm_wakeup(wake.id, 1061.0).unwrap().is_none(),
        "too late to confirm"
    );
    let notes = store.take_wakeup_notes(9).unwrap();
    assert_eq!(notes.iter().map(|t| t.id).collect::<Vec<_>>(), [wake.id]);
    assert!(store.take_wakeup_notes(9).unwrap().is_empty(), "taken once");
    assert!(store.task(wake.id).unwrap().is_none());
    // A confirm after the run time expires the row on the spot.
    let late = store.create_wakeup(9, "late", 60, 2000.0).unwrap();
    assert!(store.confirm_wakeup(late.id, 2060.0).unwrap().is_none());
    assert_eq!(
        store.task(late.id).unwrap().unwrap().state,
        bot::lounge::WAKE_EXPIRED
    );
}

/// One armed wakeup per thread: a new request waits beside the armed one and replaces it only
/// on ✅; a second request replaces the first unconfirmed one. ❌ and cancel keep a note.
#[test]
fn confirm_replaces_the_armed_wakeup_and_stops_keep_notes() {
    let (_dir, store) = store();
    let first = store.create_wakeup(9, "first", 600, 1000.0).unwrap();
    store
        .confirm_wakeup(first.id, 1000.0)
        .unwrap()
        .expect("armed");
    let asked = store.create_wakeup(9, "second", 600, 1000.0).unwrap();
    let again = store.create_wakeup(9, "third", 600, 1000.0).unwrap();
    assert!(
        store.task(asked.id).unwrap().is_none(),
        "unconfirmed one replaced"
    );
    let live: Vec<i64> = store
        .live_wakeups(Some(9))
        .unwrap()
        .iter()
        .map(|t| t.id)
        .collect();
    assert_eq!(live, [first.id, again.id]);
    let armed = store
        .confirm_wakeup(again.id, 1000.0)
        .unwrap()
        .expect("armed");
    assert_eq!(armed.state, bot::lounge::WAKE_ARMED);
    assert!(
        store.task(first.id).unwrap().is_none(),
        "older armed one replaced"
    );
    assert!(
        store.confirm_wakeup(again.id, 1000.0).unwrap().is_none(),
        "answered once"
    );
    let other = store
        .create_wakeup(10, "other thread", 600, 1000.0)
        .unwrap();
    assert_eq!(store.live_wakeups(None).unwrap().len(), 2);
    let cancelled = store
        .stop_wakeup(again.id, bot::lounge::WAKE_CANCELLED)
        .unwrap();
    assert_eq!(
        cancelled.map(|t| t.state),
        Some(bot::lounge::WAKE_CANCELLED)
    );
    assert!(
        store
            .stop_wakeup(again.id, bot::lounge::WAKE_CANCELLED)
            .unwrap()
            .is_none()
    );
    let rejected = store
        .stop_wakeup(other.id, bot::lounge::WAKE_REJECTED)
        .unwrap();
    assert_eq!(rejected.map(|t| t.state), Some(bot::lounge::WAKE_REJECTED));
    assert!(store.live_wakeups(None).unwrap().is_empty());
    assert_eq!(store.take_wakeup_notes(9).unwrap().len(), 1);
    assert_eq!(store.take_wakeup_notes(10).unwrap().len(), 1);
    // A repeating task is never a wakeup note nor stoppable as one.
    let repeat = store.create_task(9, "hourly", 3600, 1000.0).unwrap();
    assert!(
        store
            .stop_wakeup(repeat.id, bot::lounge::WAKE_CANCELLED)
            .unwrap()
            .is_none()
    );
    assert!(!store.expire_wakeup(repeat.id).unwrap());
}
