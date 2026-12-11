//! `!ge login|status` pure pieces and the route snapshot (no Chrome is ever started).

use std::sync::Arc;
use std::time::Duration;

use bot::ge_web::control::{Outcome, Plan, Status, TabState, classify_tab, login_plan};
use bot::ge_web::control::{render_login, render_status};
use bot::ge_web::page::PageError;
use bot::ge_web::route::{Api, Attach, Config, Driver, Fut, RouteSnapshot, routes};
use bot::i18n::{Lang, scoped};

const GE: &str = "https://vertexaisearch.cloud.google/home/cid/abc";
const OUT: &str = "https://de.aipass.net/sign-in";
const OTHER: &str = "https://example.com/";

fn tabs(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

#[test]
fn plan_off_and_blank_url_never_launch() {
    assert_eq!(login_plan(false, GE, None, None, &[]), Plan::Off);
    assert_eq!(login_plan(true, "  ", None, None, &[]), Plan::BlankUrl);
}

#[test]
fn plan_live_chrome_attaches_or_opens_a_tab() {
    assert_eq!(
        login_plan(true, GE, Some(9), Some(9), &tabs(&[OTHER, GE])),
        Plan::Attach {
            port: 9,
            tab: TabState::SignedIn
        }
    );
    assert_eq!(
        login_plan(true, GE, Some(9), Some(9), &tabs(&[OUT])),
        Plan::Attach {
            port: 9,
            tab: TabState::SignedOut
        }
    );
    assert_eq!(
        login_plan(true, GE, Some(9), Some(9), &tabs(&[OTHER])),
        Plan::OpenTab { port: 9 }
    );
}

#[test]
fn plan_no_chrome_launches_and_marks_a_stale_port_file() {
    assert_eq!(
        login_plan(true, GE, None, None, &[]),
        Plan::Launch {
            remove_stale: false
        }
    );
    assert_eq!(
        login_plan(true, GE, Some(9), None, &[]),
        Plan::Launch { remove_stale: true }
    );
}

#[test]
fn classify_tab_by_host() {
    assert_eq!(classify_tab(GE), TabState::SignedIn);
    assert_eq!(
        classify_tab("https://auth.cloud.google/x"),
        TabState::SignedOut
    );
    assert_eq!(classify_tab(OUT), TabState::SignedOut);
    assert_eq!(
        classify_tab("https://accounts.google.com/signin"),
        TabState::SignedOut
    );
    assert_eq!(classify_tab(OTHER), TabState::Other);
    assert_eq!(classify_tab("about:blank"), TabState::Other);
}

fn status(busy: bool) -> Status {
    Status {
        enabled: true,
        url_set: true,
        port: Some(9222),
        tab: Some(TabState::SignedIn),
        model: if busy {
            None
        } else {
            Some("Gemini 4 Neon".into())
        },
        route: Some(RouteSnapshot { busy, sessions: 3 }),
    }
}

#[test]
fn render_status_idle_and_busy_in_both_languages() {
    let _g = scoped(Lang::En);
    let idle = render_status(&status(false));
    assert!(idle.contains("running on port 9222"), "{idle}");
    assert!(idle.contains("tab: signed in"), "{idle}");
    assert!(idle.contains("model: Gemini 4 Neon"), "{idle}");
    assert!(idle.contains("route: idle, 3 sessions"), "{idle}");
    let busy = render_status(&status(true));
    assert!(busy.contains("route: busy"), "{busy}");
    assert!(!busy.contains("model:"), "{busy}");
    let mut down = status(false);
    down.port = None;
    down.tab = None;
    let down = render_status(&down);
    assert!(down.contains("not running (use `!ge login`)"), "{down}");
    assert!(!down.contains("tab:"), "{down}");
    drop(_g);
    let _g = scoped(Lang::Th);
    assert!(render_status(&status(true)).contains("route: busy, 3 เซสชัน"));
}

#[test]
fn render_login_names_the_key_and_the_login_buttons() {
    let _g = scoped(Lang::En);
    assert!(render_login(&Outcome::Off).contains("[saengharness] ge_web"));
    assert!(render_login(&Outcome::BlankUrl).contains("[ge_web] url"));
    assert!(render_login(&Outcome::Launched { port: 5 }).contains("LINE or Microsoft"));
    let failed = Outcome::Failed {
        step: "spawn",
        cause: "boom".into(),
    };
    assert!(render_login(&failed).contains("boom"));
}

struct Slow(Arc<tokio::sync::Notify>);

impl Driver for Slow {
    fn ensure_model<'a>(&'a mut self, _l: &'a str) -> Fut<'a, Result<(), PageError>> {
        Box::pin(async { Ok(()) })
    }
    fn new_chat(&mut self) -> Fut<'_, Result<(), PageError>> {
        Box::pin(async { Ok(()) })
    }
    fn send<'a>(&'a mut self, _t: &'a str, _d: Duration) -> Fut<'a, Result<String, PageError>> {
        let n = self.0.clone();
        Box::pin(async move {
            n.notified().await;
            Ok("done".to_owned())
        })
    }
}

struct SlowAttach(Arc<tokio::sync::Notify>);

impl Attach for SlowAttach {
    fn attach(&self) -> Fut<'_, Result<Box<dyn Driver>, PageError>> {
        let n = self.0.clone();
        Box::pin(async move { Ok(Box::new(Slow(n)) as Box<dyn Driver>) })
    }
}

#[tokio::test]
async fn snapshot_is_busy_while_a_turn_holds_the_route() {
    let release = Arc::new(tokio::sync::Notify::new());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let cfg = Config {
        enabled: true,
        url: GE.into(),
        model_label: "m".into(),
        answer_timeout_s: 5,
        min_gap_ms: 0,
        max_result_chars: 1000,
    };
    let api = Arc::new(Api::new(port, cfg, Arc::new(SlowAttach(release.clone()))));
    assert_eq!(
        api.snapshot(),
        RouteSnapshot {
            busy: false,
            sessions: 0
        }
    );
    let app = routes(api.clone());
    tokio::spawn(async move {
        // silent-ok: the server dies with the test runtime
        let _ = axum::serve(listener, app).await;
    });
    let req = tokio::spawn(async move {
        reqwest::Client::new()
            .post(format!("http://127.0.0.1:{port}/ge/v1/chat/completions"))
            .json(&serde_json::json!({"messages": [{"role": "user", "content": "hi"}]}))
            .send()
            .await
            .unwrap()
    });
    let mut busy = false;
    for _ in 0..100 {
        if api.snapshot().busy {
            busy = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(busy, "route never reported busy");
    release.notify_one();
    assert!(req.await.unwrap().status().is_success());
    assert_eq!(
        api.snapshot(),
        RouteSnapshot {
            busy: false,
            sessions: 1
        }
    );
}
