//! Error webhook report. No network: every layer gets a fake
//! transport that records the JSON body it would have sent; paused tokio time stands in for the
//! fake clock and sleep (a wait shows up as virtual time passed). Reserved event fields (`kind`,
//! `error`, `trace`) stand in for an exception.
//! `location_is_the_app_frame_not_the_stdlib_frame` needs the panic hook: see
//! `error_webhook_panic.rs`.

use std::collections::VecDeque;
use std::future::Future;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use axum::Router;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::post;
use common::error_webhook::{self, Options, ReqwestTransport, Transport, WebhookLayer};
use common::log;
use common::redact::SharedRedactor;
use serde_json::{Value, json};
use tokio::sync::Semaphore;
use tokio::time::Instant;
use tracing::Dispatch;
use tracing::dispatcher::DefaultGuard;
use tracing_subscriber::layer::SubscriberExt;

const URL: &str = "https://discord.com/api/webhooks/123456789/abcdefghijklmnopqrstuvwxyz";
/// Virtual time under `start_paused`: generous, never reached unless the worker hangs.
const FLUSH: Duration = Duration::from_secs(600);

/// Fake transport: answers from `statuses` in order (then 204), records bodies.
#[derive(Clone, Default)]
struct FakePost {
    statuses: Arc<Mutex<VecDeque<(u16, f64)>>>,
    bodies: Arc<Mutex<Vec<Value>>>,
}

impl FakePost {
    fn answering(statuses: &[(u16, f64)]) -> Self {
        let post = Self::default();
        post.statuses.lock().unwrap().extend(statuses);
        post
    }

    fn bodies(&self) -> Vec<Value> {
        self.bodies.lock().unwrap().clone()
    }
}

impl Transport for FakePost {
    fn post(
        &self,
        url: &str,
        body: Vec<u8>,
    ) -> impl Future<Output = Result<(u16, Duration), String>> + Send {
        assert_eq!(url, URL);
        self.bodies
            .lock()
            .unwrap()
            .push(serde_json::from_slice(&body).unwrap());
        let (status, wait) = self
            .statuses
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or((204, 0.0));
        std::future::ready(Ok((status, Duration::from_secs_f64(wait))))
    }
}

fn options() -> Options {
    Options {
        version: "abc123".into(),
        ..Options::new(URL, "TestApp")
    }
}

/// The layer with `post` as the thread's default subscriber. Keep the guard alive.
fn make(options: Options, post: &FakePost) -> (WebhookLayer, DefaultGuard) {
    let layer = error_webhook::spawn(options, post.clone());
    let dispatch = Dispatch::new(tracing_subscriber::registry().with(layer.clone()));
    (layer, tracing::dispatcher::set_default(&dispatch))
}

fn embed(body: &Value) -> &Value {
    &body["embeds"][0]
}

fn description(body: &Value) -> &str {
    embed(body)["description"].as_str().unwrap()
}

/// (human part, agent block body) of the description.
fn split(body: &Value) -> (String, String) {
    let description = description(body);
    let (human, rest) = description
        .split_once("```text\n")
        .unwrap_or_else(|| panic!("no agent block: {description}"));
    let agent = rest
        .strip_suffix("\n```")
        .unwrap_or_else(|| panic!("agent block not closed: {description}"));
    (human.to_owned(), agent.to_owned())
}

/// One call site, so one fingerprint.
fn parsing_settings_failed() {
    let err = serde_json::from_str::<Value>("{not json").unwrap_err();
    tracing::error!(kind = "serde_json::Error", error = %err, "parsing settings failed");
}

fn assert_waited(start: Instant, expected: Duration) {
    let waited = start.elapsed();
    assert!(
        waited >= expected && waited < expected + Duration::from_millis(5),
        "waited {waited:?}, expected {expected:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn human_part_on_top_then_one_copyable_agent_block() {
    // Owner 2026-10-19: a short part to read, then one ```text block that holds everything an
    // agent needs, ready to paste.
    let post = FakePost::default();
    let (layer, _guard) = make(options(), &post);
    tracing::error!(
        kind = "serde_json::Error",
        error = "key must be a string at line 1 column 2",
        trace = "stack backtrace (most recent call last):\n  app::load\n      at src/app.rs:7",
        job_id = "j1",
        backend = "claude",
        "load failed"
    );
    assert!(layer.flush(FLUSH).await);
    let bodies = post.bodies();
    assert!(embed(&bodies[0]).get("fields").is_none());
    assert_eq!(description(&bodies[0]).matches("```").count(), 2);
    let (human, agent) = split(&bodies[0]);
    assert!(human.contains("job_id=j1"), "{human}");
    let lines: Vec<&str> = agent.lines().collect();
    assert!(lines[0].starts_with("Debug this error in TestApp abc123"));
    assert!(
        lines
            .iter()
            .any(|line| line.starts_with("error: serde_json::Error: key must be a string")),
        "{agent}"
    );
    let where_line = lines
        .iter()
        .find(|line| line.starts_with("where: "))
        .unwrap();
    assert!(
        where_line.contains("error_webhook_report.rs:")
            && where_line.contains(&format!(" in {}", module_path!())),
        "{where_line}"
    );
    assert!(
        lines.contains(&"context: job_id=j1 backend=claude"),
        "{agent}"
    );
    assert!(
        lines
            .iter()
            .any(|line| line.starts_with("seen: ") && line.contains("fp "))
    );
    assert!(agent.contains("load failed") && agent.contains("stack backtrace"));
    assert!(!human.contains("stack backtrace"));
}

#[tokio::test(start_paused = true)]
async fn human_part_and_seen_line_carry_the_local_time() {
    // utility v4 (`error_webhook.py:358-371`): `🕒 `YYYY-MM-DD HH:mm:ss`` after the 📍 line, and
    // `seen: <UTC ISO> (local YYYY-MM-DD HH:mm:ss), ...`; one instant behind all three.
    let post = FakePost::default();
    let (layer, _guard) = make(options(), &post);
    tracing::error!(job_id = "j1", "clock check");
    assert!(layer.flush(FLUSH).await);
    let body = &post.bodies()[0];
    let (human, agent) = split(body);
    let lines: Vec<&str> = human.lines().collect();
    assert!(lines[1].starts_with("📍 "), "{human}");
    let clock = lines[2]
        .strip_prefix("🕒 `")
        .and_then(|rest| rest.strip_suffix('`'))
        .unwrap_or_else(|| panic!("no 🕒 line third: {human}"));
    assert!(lines[3].starts_with("🔖 "), "{human}");
    let utc = embed(body)["timestamp"].as_str().unwrap();
    let local = chrono::DateTime::parse_from_rfc3339(utc)
        .unwrap()
        .with_timezone(&chrono::Local)
        .format("%Y-%m-%d %H:%M:%S")
        .to_string();
    assert_eq!(clock, local);
    let seen = agent
        .lines()
        .find(|line| line.starts_with("seen: "))
        .unwrap();
    assert!(
        seen.starts_with(&format!("seen: {utc} (local {local}), host ")),
        "{seen}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_panic_is_dark_red_and_any_other_error_red() {
    // utility v4: COLOR_CRITICAL 9109504 (0x8B0000) for CRITICAL/unhandled, else 0xE74C3C. A
    // panic (`kind = "panic"`, the panic hook) is Rust's unhandled exception.
    let post = FakePost::default();
    let (layer, _guard) = make(options(), &post);
    tracing::error!(
        kind = "panic",
        error = "boom",
        "Unhandled exception in thread main"
    );
    tracing::error!(kind = "io::Error", error = "denied", "write failed");
    tracing::error!("plain failure");
    assert!(layer.flush(FLUSH).await);
    let colors: Vec<Value> = post
        .bodies()
        .iter()
        .map(|body| embed(body)["color"].clone())
        .collect();
    assert_eq!(
        colors,
        [json!(9_109_504), json!(0xE7_4C3C), json!(0xE7_4C3C)]
    );
}

#[tokio::test(start_paused = true)]
async fn backticks_in_the_error_cannot_close_the_agent_block() {
    let post = FakePost::default();
    let (layer, _guard) = make(options(), &post);
    tracing::error!(
        kind = "RuntimeError",
        error = "bad ```fence``` here",
        trace = "panic: bad ```fence``` here",
        "msg with ``` too"
    );
    assert!(layer.flush(FLUSH).await);
    let bodies = post.bodies();
    assert_eq!(description(&bodies[0]).matches("```").count(), 2);
    split(&bodies[0]);
}

#[tokio::test(start_paused = true)]
async fn record_without_exception_uses_the_call_site() {
    let post = FakePost::default();
    let (layer, _guard) = make(options(), &post);
    let line = line!() + 1;
    tracing::error!("disk full");
    assert!(layer.flush(FLUSH).await);
    let bodies = post.bodies();
    assert_eq!(embed(&bodies[0])["title"], "ERROR: disk full");
    let (_, agent) = split(&bodies[0]);
    assert!(
        agent.contains(&format!(
            "error_webhook_report.rs:{line} in {}",
            module_path!()
        )),
        "{agent}"
    );
}

#[tokio::test(start_paused = true)]
async fn below_error_is_never_sent() {
    let post = FakePost::default();
    let (layer, _guard) = make(options(), &post);
    tracing::warn!("just a warning");
    assert!(layer.flush(FLUSH).await);
    assert!(post.bodies().is_empty());
}

#[tokio::test(start_paused = true)]
async fn secrets_url_and_mentions_never_leave() {
    let redactor = SharedRedactor::default();
    redactor.add_value("hunter2hunter2");
    let post = FakePost::default();
    let (layer, _guard) = make(
        Options {
            redactor,
            ..options()
        },
        &post,
    );
    tracing::error!("pw hunter2hunter2 hook {URL} @everyone");
    assert!(layer.flush(FLUSH).await);
    let body = &post.bodies()[0];
    let text = body.to_string();
    assert!(!text.contains("hunter2hunter2"), "{text}");
    assert!(!text.contains("abcdefghijklmnopqrstuvwxyz"), "{text}");
    assert_eq!(body["allowed_mentions"], json!({"parse": []}));
}

#[tokio::test(start_paused = true)]
async fn secret_cut_at_a_limit_never_leaks_its_head() {
    // Redaction runs before the cut, not on the built payload: a secret straddling the 300-char cut
    // lost its tail first, and the head left was no longer a known value.
    let redactor = SharedRedactor::default();
    redactor.add_value("hunter2hunter2hunter2");
    let post = FakePost::default();
    let (layer, _guard) = make(
        Options {
            redactor,
            ..options()
        },
        &post,
    );
    tracing::error!("{}hunter2hunter2hunter2", "x".repeat(286));
    assert!(layer.flush(FLUSH).await);
    let text = post.bodies()[0].to_string();
    assert!(!text.contains("hunter2"), "{text}");
}

#[tokio::test(start_paused = true)]
async fn huge_message_fits_discord_limits() {
    let post = FakePost::default();
    let (layer, _guard) = make(options(), &post);
    tracing::error!("{}", "x".repeat(20000));
    assert!(layer.flush(FLUSH).await);
    let bodies = post.bodies();
    assert!(embed(&bodies[0])["title"].as_str().unwrap().chars().count() <= 256);
    assert!(description(&bodies[0]).chars().count() <= 4096);
    split(&bodies[0]); // the cut never eats the closing fence
}

#[tokio::test(start_paused = true)]
async fn huge_traceback_keeps_its_tail_and_fits() {
    let post = FakePost::default();
    let (layer, _guard) = make(options(), &post);
    let error = format!("{} LAST_LINE", "y".repeat(9000));
    let trace = format!("stack backtrace (most recent call last):\n  app::run\npanic: {error}");
    tracing::error!(kind = "ValueError", error = %error, trace = %trace, "{}", "z".repeat(9000));
    assert!(layer.flush(FLUSH).await);
    let bodies = post.bodies();
    assert!(description(&bodies[0]).chars().count() <= 4096);
    let (_, agent) = split(&bodies[0]);
    assert!(agent.trim_end().ends_with("LAST_LINE"), "{agent}");
}

#[tokio::test(start_paused = true)]
async fn repeats_are_deduped_and_counted() {
    let post = FakePost::default();
    let dedupe = Duration::from_secs(600);
    let (layer, _guard) = make(
        Options {
            dedupe,
            ..options()
        },
        &post,
    );
    for _ in 0..3 {
        parsing_settings_failed();
    }
    assert!(layer.flush(FLUSH).await);
    assert_eq!(post.bodies().len(), 1);
    tokio::time::advance(Duration::from_secs(601)).await;
    parsing_settings_failed();
    assert!(layer.flush(FLUSH).await);
    let bodies = post.bodies();
    assert_eq!(bodies.len(), 2);
    assert!(description(&bodies[1]).contains("repeated 2 more time(s)"));
}

#[tokio::test(start_paused = true)]
async fn rate_cap_drops_and_reports_the_drop() {
    let post = FakePost::default();
    let (layer, _guard) = make(
        Options {
            per_minute: 2,
            ..options()
        },
        &post,
    );
    // Three call sites, so three fingerprints: dedupe stays out of the way.
    tracing::error!("first");
    tracing::error!("second");
    tracing::error!("third");
    assert!(layer.flush(FLUSH).await);
    assert_eq!(post.bodies().len(), 2);
    tokio::time::advance(Duration::from_secs(61)).await;
    tracing::error!("after the minute");
    assert!(layer.flush(FLUSH).await);
    let bodies = post.bodies();
    assert_eq!(bodies.len(), 3);
    assert!(description(&bodies[2]).contains("1 report(s) dropped"));
}

#[tokio::test(start_paused = true)]
async fn http_429_waits_and_retries() {
    let post = FakePost::answering(&[(429, 0.01)]);
    let (layer, _guard) = make(options(), &post);
    tracing::error!("rate limited once");
    assert!(layer.flush(FLUSH).await);
    let bodies = post.bodies();
    assert_eq!(bodies.len(), 2);
    assert_eq!(bodies[0], bodies[1]);
}

#[tokio::test(start_paused = true)]
async fn context_extra_reaches_both_parts() {
    let post = FakePost::default();
    let (layer, _guard) = make(options(), &post);
    tracing::error!(job_id = "j-42", backend = "claude", "job failed");
    assert!(layer.flush(FLUSH).await);
    let (human, agent) = split(&post.bodies()[0]);
    assert!(
        human.contains("job_id=j-42") && human.contains("backend=claude"),
        "{human}"
    );
    assert!(
        agent
            .lines()
            .any(|line| line == "context: job_id=j-42 backend=claude"),
        "{agent}"
    );
}

#[test]
fn install_without_url_is_a_no_op() {
    for url in ["", "   "] {
        let layer =
            error_webhook::install(url, "TestApp", "", SharedRedactor::default(), None).unwrap();
        assert!(layer.is_none());
    }
}

#[tokio::test(start_paused = true)]
async fn dead_webhook_disables_the_handler() {
    let post = FakePost::answering(&[(404, 0.0)]);
    let (layer, _guard) = make(options(), &post);
    tracing::error!("webhook deleted");
    assert!(layer.flush(FLUSH).await);
    tracing::error!("would hit the dead webhook again");
    assert!(layer.flush(FLUSH).await);
    assert_eq!(post.bodies().len(), 1);
}

#[tokio::test(start_paused = true)]
async fn report_lost_to_429_counts_as_dropped() {
    let post = FakePost::answering(&[(429, 0.0); 4]);
    let (layer, _guard) = make(options(), &post);
    tracing::error!("rate limited every time");
    assert!(layer.flush(FLUSH).await);
    tokio::time::advance(Duration::from_secs(61)).await;
    tracing::error!("next one");
    assert!(layer.flush(FLUSH).await);
    let bodies = post.bodies();
    assert_eq!(bodies.len(), 5);
    assert!(description(&bodies[4]).contains("1 report(s) dropped"));
}

#[tokio::test(start_paused = true)]
async fn http_429_retry_wait_is_jittered() {
    // Every app on the shared webhook gets the same retry_after; without jitter they all
    // retry in the same instant and collide again.
    let post = FakePost::answering(&[(429, 2.0)]);
    let (layer, _guard) = make(
        Options {
            jitter: || 0.5,
            ..options()
        },
        &post,
    );
    let start = Instant::now();
    tracing::error!("rate limited once");
    assert!(layer.flush(FLUSH).await);
    assert_waited(start, Duration::from_secs(3));
}

#[tokio::test(start_paused = true)]
async fn lost_report_pauses_posting_for_a_minute() {
    let post = FakePost::answering(&[(429, 0.0); 4]);
    let (layer, _guard) = make(options(), &post);
    tracing::error!("lost to the storm");
    assert!(layer.flush(FLUSH).await);
    tokio::time::advance(Duration::from_secs(30)).await;
    tracing::error!("inside the pause");
    assert!(layer.flush(FLUSH).await);
    assert_eq!(post.bodies().len(), 4);
    tokio::time::advance(Duration::from_secs(31)).await;
    tracing::error!("after the pause");
    assert!(layer.flush(FLUSH).await);
    let bodies = post.bodies();
    assert_eq!(bodies.len(), 5);
    assert!(description(&bodies[4]).contains("2 report(s) dropped"));
}

#[tokio::test(start_paused = true)]
async fn empty_bucket_waits_before_the_next_post() {
    let post = FakePost::answering(&[(204, 1.5)]);
    let (layer, _guard) = make(options(), &post);
    let start = Instant::now();
    tracing::error!("bucket now empty");
    assert!(layer.flush(FLUSH).await);
    assert_waited(start, Duration::from_millis(1500));
}

#[tokio::test]
async fn urllib_post_reads_the_rate_limit_headers() {
    fn headers(pairs: &[(&'static str, &'static str)]) -> HeaderMap {
        pairs
            .iter()
            .map(|(name, value)| (name.parse().unwrap(), value.parse().unwrap()))
            .collect()
    }
    let app = Router::new()
        .route(
            "/empty",
            post(|| async {
                let pairs = [
                    ("X-RateLimit-Remaining", "0"),
                    ("X-RateLimit-Reset-After", "1.5"),
                ];
                (StatusCode::NO_CONTENT, headers(&pairs))
            }),
        )
        .route(
            "/left",
            post(|| async {
                let pairs = [
                    ("X-RateLimit-Remaining", "3"),
                    ("X-RateLimit-Reset-After", "1.5"),
                ];
                (StatusCode::NO_CONTENT, headers(&pairs))
            }),
        )
        .route("/plain", post(|| async { StatusCode::NO_CONTENT }))
        .route(
            "/limited",
            post(|| async { (StatusCode::TOO_MANY_REQUESTS, r#"{"retry_after": 2.5}"#) }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let transport = ReqwestTransport::new().unwrap();
    let cases = [
        ("/empty", (204, Duration::from_millis(1500))),
        ("/left", (204, Duration::ZERO)),
        ("/plain", (204, Duration::ZERO)),
        ("/limited", (429, Duration::from_millis(2500))),
    ];
    for (path, expected) in cases {
        let answer = transport
            .post(&format!("{base}{path}"), b"{}".to_vec())
            .await;
        assert_eq!(answer, Ok(expected), "{path}");
    }
}

/// Transport whose posts hang until the test opens the gate, then answer like [`FakePost`].
#[derive(Clone)]
struct GatedPost {
    inner: FakePost,
    entered: Arc<AtomicUsize>,
    gate: Arc<Semaphore>,
}

impl Transport for GatedPost {
    fn post(
        &self,
        url: &str,
        body: Vec<u8>,
    ) -> impl Future<Output = Result<(u16, Duration), String>> + Send {
        let answer = self.inner.post(url, body);
        let (entered, gate) = (self.entered.clone(), self.gate.clone());
        async move {
            entered.fetch_add(1, Ordering::SeqCst);
            let _open = gate.acquire().await.unwrap();
            answer.await
        }
    }
}

#[tokio::test]
async fn failed_post_never_waits_on_the_handler_lock() {
    // A post is stuck on the network; a logging call on another thread must not wait for it.
    let post = GatedPost {
        inner: FakePost::answering(&[(500, 0.0)]),
        entered: Arc::default(),
        gate: Arc::new(Semaphore::new(0)),
    };
    let layer = error_webhook::spawn(options(), post.clone());
    let dispatch = Dispatch::new(tracing_subscriber::registry().with(layer.clone()));
    let _guard = tracing::dispatcher::set_default(&dispatch);
    tracing::error!("server error during shutdown");
    while post.entered.load(Ordering::SeqCst) == 0 {
        tokio::task::yield_now().await;
    }
    let (done, logged) = mpsc::channel();
    std::thread::spawn(move || {
        tracing::dispatcher::with_default(&dispatch, || tracing::error!("logged while posting"));
        done.send(()).unwrap();
    });
    assert!(
        logged.recv_timeout(Duration::from_secs(5)).is_ok(),
        "the logging call waited on the post"
    );
    post.gate.add_permits(2);
    assert!(layer.flush(Duration::from_secs(5)).await);
    assert_eq!(post.inner.bodies().len(), 2);
}

#[tokio::test(start_paused = true)]
async fn install_also_reports_errors_from_extra_loggers() {
    // The log subscriber carries every target (including extra loggers such as `discord`): a library's ERROR is reported, its WARNING is not.
    let post = FakePost::default();
    let layer = error_webhook::spawn(options(), post.clone());
    let dir = tempfile::tempdir().unwrap();
    let (subscriber, _log) = log::subscriber(
        dir.path(),
        tracing::Level::INFO,
        SharedRedactor::default(),
        Some(layer.clone()),
    )
    .unwrap();
    let _guard = tracing::subscriber::set_default(subscriber);
    tracing::warn!(target: "serenity::gateway", "rate limited");
    tracing::error!(target: "serenity::client", "Ignoring exception in view");
    assert!(layer.flush(FLUSH).await);
    let titles: Vec<Value> = post
        .bodies()
        .iter()
        .map(|body| embed(body)["title"].clone())
        .collect();
    assert_eq!(titles, [json!("ERROR: Ignoring exception in view")]);
}

#[tokio::test(start_paused = true)]
async fn quota_answers_from_any_provider_are_never_posted() {
    // Owner 2026-11-19: `out of` + `credit` or `session` + `limit` (any case) is an account
    // state, not a bug: the grok spending-limit and the Claude 5 h session limit posted alerts.
    let post = FakePost::default();
    let (layer, _guard) = make(options(), &post);
    let grok = r#"{"code":"personal-team-blocked:spending-limit","error":"You have run out of credits or need a Grok subscription."}"#;
    tracing::error!(fields = grok, "Agent execution failed");
    tracing::error!(
        error = "Claude account `.claude` ติด Session Limit (5 ชม.) · resets 20:50",
        "Agent execution failed"
    );
    tracing::error!("OUT OF CREDITS for this key");
    tracing::error!(error = "out of memory", "Agent execution failed");
    assert!(layer.flush(FLUSH).await);
    let bodies = post.bodies();
    assert_eq!(bodies.len(), 1, "{bodies:?}");
    assert!(description(&bodies[0]).contains("out of memory"));
    assert!(error_webhook::is_quota("Session LIMIT reached"));
    assert!(!error_webhook::is_quota("session dir missing"));
    assert!(!error_webhook::is_quota("credit card declined"));
}

/// One call site that logs whatever error text it is given.
fn agent_failed(error: &str) {
    tracing::error!(error, "Agent execution failed");
}

#[tokio::test(start_paused = true)]
async fn the_same_error_from_two_processes_is_posted_once() {
    // Owner 2026-11-19: each harness child had its own dedupe, so one error repeated by
    // several short children posted once per child. A shared dir dedupes across them.
    let dir = tempfile::tempdir().unwrap();
    let shared = Options {
        shared_dir: Some(dir.path().join(error_webhook::SHARED_SUBDIR)),
        ..options()
    };
    let post = FakePost::default();
    {
        let (first, _guard) = make(shared.clone(), &post);
        agent_failed("upstream 403 at 03:39");
        assert!(first.flush(FLUSH).await);
    }
    {
        // A second process: fresh in-memory state, same shared dir.
        let (second, _guard) = make(shared.clone(), &post);
        agent_failed("upstream 403 at 03:41");
        agent_failed("a different failure");
        assert!(second.flush(FLUSH).await);
    }
    let bodies = post.bodies();
    assert_eq!(bodies.len(), 2, "{bodies:?}");
    assert!(description(&bodies[1]).contains("a different failure"));
}

#[test]
fn a_claim_blocks_inside_the_window_and_expires_after_it() {
    let dir = tempfile::tempdir().unwrap();
    let window = Duration::from_millis(300);
    assert!(error_webhook::claim(dir.path(), "k1", window));
    assert!(!error_webhook::claim(dir.path(), "k1", window));
    assert!(error_webhook::claim(dir.path(), "k2", window));
    std::thread::sleep(Duration::from_millis(400));
    assert!(
        error_webhook::claim(dir.path(), "k1", window),
        "expired claim posts again"
    );
    assert!(!dir.path().join("k2").exists(), "expired k2 pruned");
    // Fail open: a dir that cannot be created never hides an error.
    let file = dir.path().join("plain-file");
    std::fs::write(&file, "x").unwrap();
    assert!(error_webhook::claim(&file.join("sub"), "k", window));
}
