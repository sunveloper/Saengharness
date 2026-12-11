//! `!ge login|status` pure pieces and the route snapshot (no Chrome is ever started).

use std::sync::Arc;
use std::time::Duration;

use crate::fake;

use bot::ge_web::control::{Outcome, Plan, Status, TabState, classify_tab, login_plan};
use bot::ge_web::control::{
    Ready, app_tab_ready, classify_ready, friendly_route_error, render_check, render_login,
    render_ready, render_status, route_error_ready,
};
use bot::ge_web::login_card::{self, Gate, PendingOpen};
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
fn app_tab_ready_needs_composer_on_a_loaded_page() {
    // 2026-12-11: the url host alone counted as signed in before the redirect to sign-in.
    assert!(app_tab_ready(true, true));
    assert!(!app_tab_ready(false, true));
    assert!(!app_tab_ready(true, false));
    assert!(!app_tab_ready(false, false));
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

const NAME: &str = "pool/provider";

#[test]
fn ge_web_config_reads_provider_name() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("config.toml");
    std::fs::write(&path, "[ge_web]\nprovider_name = \" pool/provider \"\n").unwrap();
    let settings = common::config::load(&path, |_| None).unwrap();
    assert_eq!(Config::from_settings(&settings).provider_name, NAME);
    let empty = tmp.path().join("empty.toml");
    std::fs::write(&empty, "").unwrap();
    let settings = common::config::load(&empty, |_| None).unwrap();
    assert_eq!(Config::from_settings(&settings).provider_name, "");
}

fn ready(href: &str, title: &str, form: bool, filled: bool) -> Ready {
    classify_ready(true, GE, NAME, href, title, form, filled)
}

#[test]
fn classify_ready_covers_every_state() {
    assert_eq!(
        classify_ready(false, GE, NAME, GE, "", false, false),
        Ready::Off
    );
    assert_eq!(
        classify_ready(true, " ", NAME, GE, "", false, false),
        Ready::UrlInvalid { url: String::new() }
    );
    // A url that lands outside GE and its sign-in hosts, or nowhere.
    let bad = Ready::UrlInvalid { url: GE.into() };
    assert_eq!(ready(OTHER, "", false, false), bad);
    assert_eq!(
        ready("chrome-error://chromewebdata/", "", false, false),
        bad
    );
    assert_eq!(ready("", "", false, false), bad);
    // Wrong provider name: Error 400 page, or still on the form after the fill.
    let invalid = Ready::ProviderInvalid { name: NAME.into() };
    assert_eq!(
        ready(
            "https://auth.cloud.google/signin/bogus",
            "Error 400 (Bad Request)!!1",
            false,
            true
        ),
        invalid
    );
    assert_eq!(
        ready(
            "https://auth.cloud.google/signin?x=1",
            "Provider Sign in",
            true,
            true
        ),
        invalid
    );
    // Provider form not filled (blank provider_name): the owner types it.
    assert_eq!(
        ready(
            "https://auth.cloud.google/signin?x=1",
            "Provider Sign in",
            true,
            false
        ),
        Ready::NeedsLogin
    );
    assert_eq!(ready(OUT, "aipass", false, true), Ready::NeedsLogin);
    assert_eq!(
        ready("https://accounts.google.com/signin", "", false, false),
        Ready::NeedsLogin
    );
    assert_eq!(ready(GE, "Gemini", false, false), Ready::SignedIn);
}

#[test]
fn render_ready_names_the_fix_in_both_languages() {
    let _g = scoped(Lang::En);
    let off = render_ready(&Ready::Off);
    assert!(
        off.contains("[saengharness] ge_web = true") && off.contains("restart"),
        "{off}"
    );
    assert!(
        render_ready(&Ready::UrlInvalid { url: String::new() }).contains("`[ge_web] url` is blank")
    );
    let bad = render_ready(&Ready::UrlInvalid { url: OTHER.into() });
    assert!(bad.contains(OTHER) && bad.contains("invalid"), "{bad}");
    let name = render_ready(&Ready::ProviderInvalid { name: NAME.into() });
    assert!(
        name.contains(NAME) && name.contains("provider_name"),
        "{name}"
    );
    assert!(render_ready(&Ready::NeedsLogin).contains("LINE or Microsoft"));
    assert!(render_ready(&Ready::SignedIn).contains("signed in"));
    let check = render_check(&Outcome::Launched { port: 9 }, &Ready::NeedsLogin);
    assert!(check.contains("Chrome port 9"), "{check}");
    drop(_g);
    let _g = scoped(Lang::Th);
    assert!(render_ready(&Ready::NeedsLogin).contains("LINE"));
}

#[test]
fn ge_web_route_errors_map_to_the_readiness_text() {
    let _g = scoped(Lang::En);
    let raw = "⚠️ Anvil error: Agent run error: Not Found";
    assert_eq!(route_error_ready(raw), Some(Ready::Off));
    let out = format!(
        "⚠️ Anvil error: Agent run error: {}",
        bot::ge_web::route::SIGNED_OUT
    );
    assert_eq!(route_error_ready(&out), Some(Ready::NeedsLogin));
    let blank = format!("⚠️ Anvil error: {}", bot::ge_web::route::BLANK_URL);
    assert_eq!(
        route_error_ready(&blank),
        Some(Ready::UrlInvalid { url: String::new() })
    );
    assert_eq!(
        route_error_ready(&bot::auth_alert::reply(bot::ge_web::route::PROVIDER)),
        Some(Ready::NeedsLogin)
    );
    // Not an error result, or another error: untouched.
    assert_eq!(
        route_error_ready("the page was Not Found, says the answer"),
        None
    );
    assert_eq!(route_error_ready("⚠️ Anvil error: Gateway Timeout"), None);
    let friendly = friendly_route_error(raw).unwrap();
    assert!(
        friendly.starts_with("⚠️"),
        "stays an error result: {friendly}"
    );
    assert!(friendly.contains("[saengharness] ge_web"), "{friendly}");
    assert!(friendly.contains("`!ge login`"), "{friendly}");
    assert!(!friendly.contains("Agent run error"), "{friendly}");
}

#[test]
fn dispatch_login_card_custom_id_round_trips() {
    let id = login_card::custom_id(42);
    assert_eq!(id, "saengharness:ge_login:done:42");
    assert_eq!(login_card::parse_flow(&id), Some(42));
    assert_eq!(login_card::parse_flow("saengharness:ge_login:done:x"), None);
    assert_eq!(
        login_card::parse_flow("saengharness:agy_login:done:1"),
        None
    );
}

fn noop() -> login_card::Resume {
    Box::new(|| Box::pin(async {}))
}

#[test]
fn dispatch_pending_open_put_take_newest_per_channel_wins() {
    let pending = login_card::Pending::default();
    let a = pending.put(PendingOpen {
        channel: 1,
        resume: noop(),
    });
    let b = pending.put(PendingOpen {
        channel: 2,
        resume: noop(),
    });
    let c = pending.put(PendingOpen {
        channel: 1,
        resume: noop(),
    });
    assert!(a != b && b != c && a != c);
    assert!(
        !pending.contains(a),
        "a newer open of channel 1 replaced it"
    );
    assert!(pending.contains(b) && pending.contains(c));
    assert_eq!(pending.take(c).map(|p| p.channel), Some(1));
    assert!(pending.take(c).is_none(), "taken once");
    assert_eq!(pending.take(b).map(|p| p.channel), Some(2));
}

#[tokio::test]
async fn dispatch_ge_gate_holds_on_login_and_refuses_otherwise() {
    let _g = scoped(Lang::En);
    let fake = fake::Fake::new();
    let out = fake::out(&fake);
    let channel = twilight_model::id::Id::new(fake::CHANNEL);
    let ran = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = ran.clone();
    let resume: login_card::Resume = Box::new(move || {
        Box::pin(async move { flag.store(true, std::sync::atomic::Ordering::SeqCst) })
    });
    let gate = login_card::gate_on(&out, channel, Ready::NeedsLogin, resume).await;
    assert!(matches!(gate, Gate::Held));
    let card = fake.lock().sent.last().unwrap().1.clone();
    assert!(
        card.content.contains("LINE or Microsoft"),
        "{}",
        card.content
    );
    let flow = format!("{:?}", card.components);
    let id = flow
        .split('"')
        .find(|s| s.starts_with("saengharness:ge_login:done:"))
        .expect("button custom id")
        .to_owned();
    let open = login_card::pending()
        .take(login_card::parse_flow(&id).unwrap())
        .expect("stored open");
    (open.resume)().await;
    assert!(
        ran.load(std::sync::atomic::Ordering::SeqCst),
        "resume runs the held open"
    );

    assert!(matches!(
        login_card::gate_on(&out, channel, Ready::SignedIn, noop()).await,
        Gate::Go
    ));
    match login_card::gate_on(&out, channel, Ready::Off, noop()).await {
        Gate::Refused(text) => {
            assert!(text.starts_with("❌"), "{text}");
            assert!(text.contains("[saengharness] ge_web = true"), "{text}");
        }
        _ => panic!("Off must refuse"),
    }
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
        provider_name: String::new(),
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
