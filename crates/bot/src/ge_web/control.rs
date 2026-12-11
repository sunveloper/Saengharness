//! Owner commands `!ge login` / `!ge status` (design D5, docs/ge-web.md#owner-commands): start or
//! find the bot's CDP Chrome on the GE url, and show the ge_web state. Never kills a Chrome and
//! never touches the route's tab while a turn runs. Pure planning/rendering here; thin I/O below.

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use serde_json::{Value, json};

use super::cdp::Cdp;
use super::page::{fetch_list, host_of, parse_active_port};
use super::route::{Api, Config, RouteSnapshot};
use super::selectors;
use crate::t;

/// Hosts that mean "signed out" besides [`selectors::LOGIN_HOSTS`].
const GOOGLE_SIGN_IN: &str = "accounts.google.com";
const LAUNCH_WAIT: Duration = Duration::from_secs(15);
/// How long the readiness check waits for the GE tab to settle on a known host.
const LOAD_WAIT: Duration = Duration::from_secs(25);
/// How long it waits for the provider page to react to `Next`.
const FILL_WAIT: Duration = Duration::from_secs(10);
const POLL: Duration = Duration::from_millis(500);

/// What the commands need; installed once at boot ([`install`]).
pub struct Ge {
    /// `None` = `[saengharness] ge_web` off (the route is not mounted).
    pub api: Option<Arc<Api>>,
    pub profile: PathBuf,
    pub config: Config,
    /// `[browser] chrome_path` (blank = platform default).
    pub chrome_path: String,
}

static GE: OnceLock<Arc<Ge>> = OnceLock::new();

/// Wiring: set once; a second call keeps the first.
pub fn install(ge: Arc<Ge>) {
    // silent-ok: OnceLock::set only fails when already set
    let _ = GE.set(ge);
}

pub fn installed() -> Option<Arc<Ge>> {
    GE.get().cloned()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TabState {
    SignedIn,
    SignedOut,
    /// Not a GE or login page.
    Other,
}

/// A tab's state by its URL host only.
pub fn classify_tab(url: &str) -> TabState {
    match host_of(url).as_deref() {
        Some(selectors::APP_HOST) => TabState::SignedIn,
        Some(h) if selectors::LOGIN_HOSTS.contains(&h) || h == GOOGLE_SIGN_IN => {
            TabState::SignedOut
        }
        _ => TabState::Other,
    }
}

/// Best GE-related state over the tabs: signed in wins; `None` = no GE tab.
pub fn best_tab(urls: &[String]) -> Option<TabState> {
    let mut best = None;
    for u in urls {
        match classify_tab(u) {
            TabState::SignedIn => return Some(TabState::SignedIn),
            TabState::SignedOut => best = Some(TabState::SignedOut),
            TabState::Other => {}
        }
    }
    best
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Plan {
    Off,
    BlankUrl,
    /// Chrome live, a GE tab exists.
    Attach {
        port: u16,
        tab: TabState,
    },
    /// Chrome live, no GE tab: open one.
    OpenTab {
        port: u16,
    },
    /// No live Chrome; `remove_stale` = a `DevToolsActivePort` exists whose port does not answer.
    Launch {
        remove_stale: bool,
    },
}

/// `file_port` = the port in `DevToolsActivePort`; `live_port` = the same port when it answers.
pub fn login_plan(
    enabled: bool,
    url: &str,
    file_port: Option<u16>,
    live_port: Option<u16>,
    tabs: &[String],
) -> Plan {
    if !enabled {
        return Plan::Off;
    }
    if url.trim().is_empty() {
        return Plan::BlankUrl;
    }
    match (live_port, best_tab(tabs)) {
        (Some(port), Some(tab)) => Plan::Attach { port, tab },
        (Some(port), None) => Plan::OpenTab { port },
        (None, _) => Plan::Launch {
            remove_stale: file_port.is_some(),
        },
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Off,
    BlankUrl,
    Attached { port: u16, tab: TabState },
    TabOpened { port: u16 },
    Launched { port: u16 },
    Failed { step: &'static str, cause: String },
}

pub fn render_login(o: &Outcome) -> String {
    match o {
        Outcome::Off => t!(
            th: "ge_web ปิดอยู่: ตั้ง `[saengharness] ge_web = true` แล้วรีสตาร์ท".to_owned(),
            en: "ge_web is off: set `[saengharness] ge_web = true` and restart".to_owned(),
        ),
        Outcome::BlankUrl => t!(
            th: "`[ge_web] url` ว่าง: ใส่ URL หน้าแรกของ Gemini Enterprise ก่อน".to_owned(),
            en: "`[ge_web] url` is blank: set the Gemini Enterprise home URL first".to_owned(),
        ),
        Outcome::Attached { port, tab } => {
            let state = tab_word(Some(*tab));
            t!(
                th: format!("Chrome ของบอตทำงานอยู่ที่พอร์ต {port} (ไม่เปิดใหม่): แท็บ GE {state}"),
                en: format!("The bot's Chrome is already running on port {port} (not relaunched): GE tab {state}"),
            )
        }
        Outcome::TabOpened { port } => t!(
            th: format!("Chrome ของบอตทำงานอยู่ที่พอร์ต {port} แต่ไม่มีแท็บ GE: เปิดแท็บใหม่ให้แล้ว ล็อกอินด้วยปุ่ม LINE หรือ Microsoft"),
            en: format!("The bot's Chrome runs on port {port} with no GE tab: opened one. Log in with the LINE or Microsoft button"),
        ),
        Outcome::Launched { port } => t!(
            th: format!("เปิด Chrome แล้ว (พอร์ต {port}): ล็อกอินด้วยปุ่ม LINE หรือ Microsoft (Google ถูกปฏิเสธในหน้าต่างนี้)"),
            en: format!("Chrome launched (port {port}): log in with the LINE or Microsoft button (Google is refused in this window)"),
        ),
        Outcome::Failed { step, cause } => t!(
            th: format!("เปิด Chrome ไม่สำเร็จ ({step}): {cause}"),
            en: format!("Could not start Chrome ({step}): {cause}"),
        ),
    }
}

fn tab_word(tab: Option<TabState>) -> String {
    match tab {
        Some(TabState::SignedIn) => t!(th: "ล็อกอินแล้ว".to_owned(), en: "signed in".to_owned()),
        Some(TabState::SignedOut) => {
            t!(th: "ยังไม่ล็อกอิน".to_owned(), en: "signed out".to_owned())
        }
        _ => t!(th: "ไม่มีแท็บ GE".to_owned(), en: "no GE tab".to_owned()),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    pub enabled: bool,
    pub url_set: bool,
    /// Live Chrome port.
    pub port: Option<u16>,
    /// `None` = no GE tab (or no Chrome).
    pub tab: Option<TabState>,
    /// Model chip text; `None` = not read (not signed in, or a turn is running); `?` = read failed.
    pub model: Option<String>,
    /// `None` = route not mounted.
    pub route: Option<RouteSnapshot>,
}

pub fn render_status(s: &Status) -> String {
    let on = |b: bool| if b { "on" } else { "off" };
    let mut out = vec![
        format!("🌐 ge_web: {}", on(s.enabled)),
        t!(
            th: format!("url: {}", if s.url_set { "ตั้งแล้ว" } else { "ว่าง" }),
            en: format!("url: {}", if s.url_set { "set" } else { "blank" }),
        ),
        match s.port {
            Some(p) => {
                t!(th: format!("Chrome: ทำงานที่พอร์ต {p}"), en: format!("Chrome: running on port {p}"))
            }
            None => t!(
                th: "Chrome: ไม่ได้ทำงาน (ใช้ `!ge login`)".to_owned(),
                en: "Chrome: not running (use `!ge login`)".to_owned(),
            ),
        },
    ];
    if s.port.is_some() {
        out.push(format!("tab: {}", tab_word(s.tab)));
    }
    if let Some(m) = &s.model {
        out.push(format!("model: {m}"));
    }
    out.push(match &s.route {
        None => "route: off".to_owned(),
        Some(r) => {
            let (word, n) = (if r.busy { "busy" } else { "idle" }, r.sessions);
            t!(th: format!("route: {word}, {n} เซสชัน"), en: format!("route: {word}, {n} sessions"))
        }
    });
    out.join("\n")
}

/// Whether Gemini Enterprise can take a turn (design ge-login-assist D2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ready {
    /// `[saengharness] ge_web` off: the `/ge/v1` route is not mounted.
    Off,
    /// `[ge_web] url` blank (`url` empty) or it does not land on a GE / sign-in page.
    UrlInvalid {
        url: String,
    },
    /// Google Cloud refused `[ge_web] provider_name`.
    ProviderInvalid {
        name: String,
    },
    /// Sign-in page reached: the owner logs in by hand in the bot's Chrome.
    NeedsLogin,
    SignedIn,
    Failed {
        step: &'static str,
        cause: String,
    },
}

impl Ready {
    pub fn name(&self) -> &'static str {
        match self {
            Ready::Off => "off",
            Ready::UrlInvalid { .. } => "url_invalid",
            Ready::ProviderInvalid { .. } => "provider_invalid",
            Ready::NeedsLogin => "needs_login",
            Ready::SignedIn => "signed_in",
            Ready::Failed { .. } => "failed",
        }
    }
}

/// The state of the GE tab after the load (and the provider fill, `filled`): `href`/`title` of
/// the page, `provider_form` = the `Provider Sign in` input is still there. Pure.
pub fn classify_ready(
    enabled: bool,
    url: &str,
    provider_name: &str,
    href: &str,
    title: &str,
    provider_form: bool,
    filled: bool,
) -> Ready {
    if !enabled {
        return Ready::Off;
    }
    let invalid_url = || Ready::UrlInvalid {
        url: url.trim().to_owned(),
    };
    if url.trim().is_empty() {
        return invalid_url();
    }
    let Some(host) = host_of(href) else {
        return invalid_url();
    };
    if host == selectors::APP_HOST {
        return Ready::SignedIn;
    }
    if host == selectors::PROVIDER_HOST {
        let refused = title.contains(selectors::PROVIDER_ERROR_TITLE) || (filled && provider_form);
        return if refused {
            Ready::ProviderInvalid {
                name: provider_name.to_owned(),
            }
        } else {
            Ready::NeedsLogin
        };
    }
    if selectors::LOGIN_HOSTS.contains(&host.as_str()) || host == GOOGLE_SIGN_IN {
        return Ready::NeedsLogin;
    }
    invalid_url()
}

pub fn render_ready(r: &Ready) -> String {
    match r {
        Ready::Off => t!(
            th: "ge_web ปิดอยู่ (route `/ge/v1` ไม่ได้เปิด): ตั้ง `[saengharness] ge_web = true`, `[ge_web] url` และ `[ge_web] provider_name` ใน config.toml แล้วรีสตาร์ทบอต".to_owned(),
            en: "ge_web is off (the `/ge/v1` route is not mounted): set `[saengharness] ge_web = true`, `[ge_web] url` and `[ge_web] provider_name` in config.toml, then restart the bot".to_owned(),
        ),
        Ready::UrlInvalid { url } if url.is_empty() => t!(
            th: "`[ge_web] url` ว่าง: ใส่ URL หน้าแรกของ Gemini Enterprise ใน config.toml แล้วรีสตาร์ทบอต".to_owned(),
            en: "`[ge_web] url` is blank: set the Gemini Enterprise home URL in config.toml, then restart the bot".to_owned(),
        ),
        Ready::UrlInvalid { url } => t!(
            th: format!("`[ge_web] url` ไม่ถูกต้อง: `{url}` ไม่ได้เปิดหน้า Gemini Enterprise หรือหน้าล็อกอิน แก้ใน config.toml แล้วรีสตาร์ทบอต"),
            en: format!("`[ge_web] url` is invalid: `{url}` does not open Gemini Enterprise or its sign-in page. Fix it in config.toml, then restart the bot"),
        ),
        Ready::ProviderInvalid { name } => t!(
            th: format!("provider name ไม่ถูกต้อง: Google Cloud ไม่รับ `{name}` (`[ge_web] provider_name`) แก้ใน config.toml แล้วรีสตาร์ทบอต"),
            en: format!("The provider name is invalid: Google Cloud refused `{name}` (`[ge_web] provider_name`). Fix it in config.toml, then restart the bot"),
        ),
        Ready::NeedsLogin => t!(
            th: "Gemini Enterprise ยังไม่ล็อกอิน: ล็อกอินใน Chrome ของบอตด้วยปุ่ม LINE หรือ Microsoft (Google ถูกปฏิเสธในหน้าต่างนี้)".to_owned(),
            en: "Gemini Enterprise is signed out: log in in the bot's Chrome with the LINE or Microsoft button (Google is refused in that window)".to_owned(),
        ),
        Ready::SignedIn => t!(
            th: "Gemini Enterprise ล็อกอินแล้วใน Chrome ของบอต".to_owned(),
            en: "Gemini Enterprise is signed in in the bot's Chrome".to_owned(),
        ),
        Ready::Failed { step, cause } => t!(
            th: format!("ตรวจ Gemini Enterprise ไม่สำเร็จ ({step}): {cause}"),
            en: format!("Could not check Gemini Enterprise ({step}): {cause}"),
        ),
    }
}

/// `!ge login`'s reply: the readiness text plus the Chrome port when one runs.
pub fn render_check(outcome: &Outcome, ready: &Ready) -> String {
    let text = render_ready(ready);
    match outcome {
        Outcome::Attached { port, .. }
        | Outcome::TabOpened { port }
        | Outcome::Launched { port } => {
            format!("{text}\n(Chrome port {port})")
        }
        _ => text,
    }
}

/// A ge_web route error in an Anvil reply (design E): 401 signed out, 503 blank url, 404 route
/// not mounted. `None` = not one of them (or not an error reply). Pure.
pub fn route_error_ready(reply: &str) -> Option<Ready> {
    // A 401 tags the run `auth`: the turn reply is already the key-rejected text for `ge_web`.
    if crate::auth_alert::provider_of(reply) == Some(super::route::PROVIDER) {
        return Some(Ready::NeedsLogin);
    }
    if !crate::kill_job::is_error_result(reply) {
        return None;
    }
    if reply.contains(super::route::SIGNED_OUT) {
        Some(Ready::NeedsLogin)
    } else if reply.contains(super::route::BLANK_URL) {
        Some(Ready::UrlInvalid { url: String::new() })
    } else if reply.contains("Not Found") {
        Some(Ready::Off)
    } else {
        None
    }
}

/// [`route_error_ready`] as the owner-facing reply (stays an error result) + the `!ge login` hint.
pub fn friendly_route_error(reply: &str) -> Option<String> {
    let ready = route_error_ready(reply)?;
    let hint = t!(
        th: "ส่ง `!ge login` เพื่อตรวจและแก้",
        en: "Send `!ge login` to check and fix it"
    );
    Some(format!("⚠️ {}\n{hint}", render_ready(&ready)))
}

/// One Discord reply for `!ge <arg>`.
pub async fn command(arg: &str) -> String {
    let Some(ge) = installed() else {
        return render_ready(&Ready::Off);
    };
    match arg.trim().to_lowercase().as_str() {
        "login" => {
            let (ready, outcome) = check(&ge).await;
            render_check(&outcome, &ready)
        }
        "status" => render_status(&status(&ge).await),
        _ => "`!ge login` | `!ge status`".to_owned(),
    }
}

// ---- I/O ----

fn read_port_file(profile: &Path) -> Option<u16> {
    // silent-ok: a missing port file means no Chrome yet
    let text = std::fs::read_to_string(profile.join("DevToolsActivePort")).ok()?;
    parse_active_port(&text)
}

/// Whether Chrome's DevTools HTTP answers on `port` (a stale port file's port does not).
async fn port_answers(port: u16) -> bool {
    let client = match reqwest::Client::builder()
        .timeout(Duration::from_secs(2))
        .build()
    {
        Ok(c) => c,
        Err(_) => return false, // silent-ok: no client = treat as not answering
    };
    client
        .get(format!("http://127.0.0.1:{port}/json/version"))
        .send()
        .await
        .is_ok_and(|r| r.status().is_success())
}

/// (port in the file, the same port when it answers).
async fn probe(profile: &Path) -> (Option<u16>, Option<u16>) {
    let file = read_port_file(profile);
    match file {
        Some(p) if port_answers(p).await => (file, Some(p)),
        _ => (file, None),
    }
}

/// `(url, webSocketDebuggerUrl)` of every page tab.
async fn list_tabs(port: u16) -> Vec<(String, String)> {
    let list = match fetch_list(port).await {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(op = "ge_web.control", step = "json_list", port, cause = %e);
            return Vec::new();
        }
    };
    list.as_array()
        .into_iter()
        .flatten()
        .filter(|t| t.get("type").and_then(Value::as_str) == Some("page"))
        .map(|t| {
            // silent-ok: Option lookup, a missing field is an empty string
            let s = |k: &str| t.get(k).and_then(Value::as_str).unwrap_or_default();
            (s("url").to_owned(), s("webSocketDebuggerUrl").to_owned())
        })
        .collect()
}

async fn open_tab(port: u16, url: &str) -> Result<(), String> {
    reqwest::Client::new()
        .put(format!("http://127.0.0.1:{port}/json/new?{url}"))
        .timeout(Duration::from_secs(5))
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .map(drop)
        .map_err(|e| e.to_string())
}

/// Starts a visible Chrome that outlives the bot (breaks away from the bot's kill-on-close job).
fn spawn_chrome(chrome: &Path, profile: &Path, url: &str) -> std::io::Result<()> {
    use common::process::{ConsoleMode, Program, plain_command};
    use std::process::Stdio;
    // NoWindow only sets CREATE_NO_WINDOW (no console): Chrome is a GUI app, its window shows.
    let mut command = plain_command(
        &Program::Chrome(chrome.to_path_buf()),
        ConsoleMode::NoWindow,
    )
    .map_err(std::io::Error::other)?;
    command
        .arg("--remote-debugging-port=0")
        .arg(format!("--user-data-dir={}", profile.display()))
        .args(["--no-first-run", "--no-default-browser-check", url])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
        command.creation_flags(CREATE_BREAKAWAY_FROM_JOB);
        match command.spawn() {
            Ok(_) => return Ok(()),
            Err(error) => tracing::warn!(
                op = "ge_web.login", step = "breakaway", cause = %error,
                "ge-web: breakaway refused; retrying inside the job"
            ),
        }
        command.creation_flags(0);
    }
    command.spawn().map(drop)
}

async fn wait_for_port(profile: &Path) -> Option<u16> {
    let deadline = tokio::time::Instant::now() + LAUNCH_WAIT;
    while tokio::time::Instant::now() < deadline {
        if let Some(p) = read_port_file(profile)
            && port_answers(p).await
        {
            return Some(p);
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    None
}

fn failed(step: &'static str, cause: String) -> Outcome {
    tracing::warn!(op = "ge_web.login", step, cause = %cause);
    Outcome::Failed { step, cause }
}

pub async fn login(ge: &Ge) -> Outcome {
    let (file, live) = probe(&ge.profile).await;
    let urls: Vec<String> = match live {
        Some(p) => list_tabs(p).await.into_iter().map(|(u, _)| u).collect(),
        None => Vec::new(),
    };
    let plan = login_plan(ge.config.enabled, &ge.config.url, file, live, &urls);
    match plan {
        Plan::Off => Outcome::Off,
        Plan::BlankUrl => Outcome::BlankUrl,
        Plan::Attach { port, tab } => {
            tracing::info!(op = "ge_web.login", outcome = "attached", port);
            Outcome::Attached { port, tab }
        }
        Plan::OpenTab { port } => match open_tab(port, &ge.config.url).await {
            Ok(()) => {
                tracing::info!(op = "ge_web.login", outcome = "tab_opened", port);
                Outcome::TabOpened { port }
            }
            Err(cause) => failed("open_tab", cause),
        },
        Plan::Launch { remove_stale } => {
            if remove_stale
                && let Err(e) = std::fs::remove_file(ge.profile.join("DevToolsActivePort"))
            {
                tracing::warn!(op = "ge_web.login", step = "remove_stale", cause = %e);
            }
            let Some(chrome) = common::browser_status::find_chrome(&ge.chrome_path) else {
                return failed("find_chrome", "no Chrome executable found".into());
            };
            if let Err(e) = std::fs::create_dir_all(&ge.profile) {
                return failed("profile_dir", e.to_string());
            }
            if let Err(e) = spawn_chrome(&chrome, &ge.profile, &ge.config.url) {
                return failed("spawn", format!("{}: {e}", chrome.display()));
            }
            match wait_for_port(&ge.profile).await {
                Some(port) => {
                    tracing::info!(op = "ge_web.login", outcome = "launched", port);
                    Outcome::Launched { port }
                }
                None => failed(
                    "wait_port",
                    format!("no DevToolsActivePort within {} s", LAUNCH_WAIT.as_secs()),
                ),
            }
        }
    }
}

/// [`check`] on the installed state; nothing installed = [`Ready::Off`].
pub async fn ready_now() -> Ready {
    match installed() {
        Some(ge) => check(&ge).await.0,
        None => Ready::Off,
    }
}

/// The Chrome port a login outcome left running.
fn outcome_port(o: &Outcome) -> Option<u16> {
    match o {
        Outcome::Attached { port, .. }
        | Outcome::TabOpened { port }
        | Outcome::Launched { port } => Some(*port),
        _ => None,
    }
}

/// One `Runtime.evaluate`, value by JSON.
async fn eval(cdp: &mut Cdp, expression: String) -> Result<Value, String> {
    let r = cdp
        .call(
            "Runtime.evaluate",
            json!({"expression": expression, "returnByValue": true}),
            Duration::from_secs(5),
        )
        .await?;
    if let Some(ex) = r.get("exceptionDetails") {
        return Err(format!("script: {ex}"));
    }
    Ok(r.pointer("/result/value").cloned().unwrap_or(Value::Null))
}

/// `(href, title, provider form present, document complete)`; `None` = the page did not answer
/// (mid-navigation).
async fn page_state(cdp: &mut Cdp) -> Option<(String, String, bool, bool)> {
    // silent-ok: a navigation in flight drops the context; the caller polls again
    let v = eval(cdp, selectors::provider_state()).await.ok()?;
    let s = |k: &str| {
        v.get(k)
            .and_then(Value::as_str)
            // silent-ok: Option lookup, a missing field is an empty string
            .unwrap_or_default()
            .to_owned()
    };
    let form = v.get("form").and_then(Value::as_bool).unwrap_or(false);
    Some((s("href"), s("title"), form, s("ready") == "complete"))
}

/// Signed-in evidence of an app-host tab: the GE composer is in the DOM of a loaded document.
/// The url host alone is not enough: a signed-out GE url sits on the app host ~600 ms (longer on
/// a cold Chrome) before its JS redirects to `auth.cloud.google/signin`.
pub fn app_tab_ready(composer: bool, complete: bool) -> bool {
    composer && complete
}

/// `(composer present, document complete)` of an app-host tab; `None` = no answer (connect
/// failed or mid-navigation), the caller polls again.
async fn app_state(ws: &str) -> Option<(bool, bool)> {
    let mut cdp = match Cdp::connect(ws, Duration::from_secs(5)).await {
        Ok(c) => c,
        Err(e) => {
            tracing::info!(op = "ge_web.ready", step = "app_connect", cause = %e, next = "poll");
            return None;
        }
    };
    let v = match eval(&mut cdp, selectors::script(selectors::APP_STATE, "")).await {
        Ok(v) => v,
        Err(e) => {
            tracing::info!(op = "ge_web.ready", step = "app_eval", cause = %e, next = "poll");
            return None;
        }
    };
    let composer = v.get("composer").and_then(Value::as_bool) == Some(true);
    let complete = v.get("ready").and_then(Value::as_str) == Some("complete");
    Some((composer, complete))
}

/// Types `[ge_web] provider_name` into the `Provider Sign in` form and presses `Next`.
async fn fill_provider(cdp: &mut Cdp, name: &str) -> Result<(), String> {
    if eval(cdp, selectors::provider_focus()).await? != Value::Bool(true) {
        return Err("provider input not found".into());
    }
    cdp.call(
        "Input.insertText",
        json!({"text": name}),
        Duration::from_secs(5),
    )
    .await?;
    tokio::time::sleep(Duration::from_millis(300)).await;
    if eval(cdp, selectors::provider_next()).await? != Value::Bool(true) {
        return Err("provider Next button not found".into());
    }
    Ok(())
}

fn ready_failed(step: &'static str, cause: String) -> Ready {
    tracing::warn!(op = "ge_web.ready", step, cause = %cause);
    Ready::Failed { step, cause }
}

/// The readiness check (`!ge login`, the thread-open check, the `Logged in` button): starts or
/// finds the bot's Chrome like [`login`], waits for the GE tab, fills the provider name on the
/// `Provider Sign in` page once, and classifies. DOM over CDP only; never reads cookies.
pub async fn check(ge: &Ge) -> (Ready, Outcome) {
    let cfg = &ge.config;
    if !cfg.enabled {
        return (Ready::Off, Outcome::Off);
    }
    if cfg.url.trim().is_empty() {
        return (Ready::UrlInvalid { url: String::new() }, Outcome::BlankUrl);
    }
    // A turn holds the route: the tab is signed in, never touch it.
    if ge.api.as_ref().is_some_and(|a| a.snapshot().busy) {
        tracing::info!(
            op = "ge_web.ready",
            outcome = "signed_in",
            reason = "route busy"
        );
        let (_, live) = probe(&ge.profile).await;
        let outcome = live.map_or(Outcome::Off, |port| Outcome::Attached {
            port,
            tab: TabState::SignedIn,
        });
        return (Ready::SignedIn, outcome);
    }
    let outcome = login(ge).await;
    let Some(port) = outcome_port(&outcome) else {
        let ready = match &outcome {
            Outcome::Failed { step, cause } => Ready::Failed {
                step,
                cause: cause.clone(),
            },
            _ => Ready::Off,
        };
        return (ready, outcome);
    };
    let ready = settle(ge, port).await;
    (ready, outcome)
}

/// Polls the tabs until a GE or sign-in tab shows up and stays, then classifies it (with the
/// provider fill on the `Provider Sign in` page).
async fn settle(ge: &Ge, port: u16) -> Ready {
    let cfg = &ge.config;
    let deadline = tokio::time::Instant::now() + LOAD_WAIT;
    // "signed in" = the GE composer on a loaded app-host tab ([`app_tab_ready`]); a signed-out
    // GE url redirects to a sign-in host first and is handled by `signed_out_tab` below.
    let mut last_url = String::new();
    loop {
        let tabs = list_tabs(port).await;
        let app_tab = tabs
            .iter()
            .find(|(u, _)| classify_tab(u) == TabState::SignedIn);
        let app = app_tab.is_some();
        if let Some((_, ws)) = app_tab
            && !ws.is_empty()
            && let Some((composer, complete)) = app_state(ws).await
            && app_tab_ready(composer, complete)
        {
            tracing::info!(
                op = "ge_web.ready",
                outcome = "signed_in",
                host = selectors::APP_HOST,
                composer = true,
                filled = false
            );
            return Ready::SignedIn;
        }
        let out = tabs
            .iter()
            .find(|(u, w)| classify_tab(u) == TabState::SignedOut && !w.is_empty());
        if !app && let Some((_, ws)) = out {
            return signed_out_tab(ge, ws, deadline).await;
        }
        if let Some((u, _)) = tabs
            .iter()
            .find(|(u, _)| !u.starts_with("about:") && !u.starts_with("chrome://") && !u.is_empty())
        {
            last_url.clone_from(u);
        }
        if tokio::time::Instant::now() >= deadline {
            if app {
                tracing::warn!(
                    op = "ge_web.ready",
                    step = "app_no_composer",
                    outcome = "needs_login",
                    wait_s = LOAD_WAIT.as_secs(),
                    host = ?host_of(&last_url)
                );
                return Ready::NeedsLogin;
            }
            break;
        }
        tokio::time::sleep(POLL).await;
    }
    // No GE or sign-in tab: the url went elsewhere (or a `chrome-error://` page).
    let ready = classify_ready(
        true,
        &cfg.url,
        &cfg.provider_name,
        &last_url,
        "",
        false,
        false,
    );
    tracing::info!(op = "ge_web.ready", outcome = ready.name(), host = ?host_of(&last_url), filled = false);
    ready
}

/// A tab on a sign-in host: fill the provider name when the form shows, then classify.
async fn signed_out_tab(ge: &Ge, ws: &str, deadline: tokio::time::Instant) -> Ready {
    let cfg = &ge.config;
    let mut cdp = match Cdp::connect(ws, Duration::from_secs(5)).await {
        Ok(c) => c,
        Err(e) => return ready_failed("connect", e),
    };
    let mut state = None;
    while tokio::time::Instant::now() < deadline {
        if let Some(s) = page_state(&mut cdp).await
            && s.3
        {
            state = Some(s);
            break;
        }
        tokio::time::sleep(POLL).await;
    }
    let Some((href, title, form, _)) = state else {
        return ready_failed(
            "load",
            format!("page not loaded within {} s", LOAD_WAIT.as_secs()),
        );
    };
    let on_provider = host_of(&href).as_deref() == Some(selectors::PROVIDER_HOST);
    let name = cfg.provider_name.trim();
    if !(on_provider && form && !name.is_empty()) {
        let ready = classify_ready(true, &cfg.url, name, &href, &title, form, false);
        tracing::info!(op = "ge_web.ready", outcome = ready.name(), host = ?host_of(&href), filled = false);
        return ready;
    }
    if let Err(e) = fill_provider(&mut cdp, name).await {
        return ready_failed("fill_provider", e);
    }
    tracing::info!(
        op = "ge_web.ready",
        step = "provider_filled",
        provider = name
    );
    let fill_deadline = tokio::time::Instant::now() + FILL_WAIT;
    let (mut href, mut title, mut form) = (href, title, form);
    loop {
        tokio::time::sleep(POLL).await;
        if let Some((h, t, f, done)) = page_state(&mut cdp).await {
            let moved = host_of(&h).as_deref() != Some(selectors::PROVIDER_HOST)
                || t.contains(selectors::PROVIDER_ERROR_TITLE)
                || !f;
            (href, title, form) = (h, t, f);
            if moved && done {
                break;
            }
        }
        if tokio::time::Instant::now() >= fill_deadline {
            break;
        }
    }
    let ready = classify_ready(true, &cfg.url, name, &href, &title, form, true);
    tracing::info!(op = "ge_web.ready", outcome = ready.name(), host = ?host_of(&href), filled = true);
    ready
}

async fn read_model(ws_url: &str) -> Option<String> {
    // silent-ok: the model chip is best effort, the caller prints `?`
    let mut cdp = Cdp::connect(ws_url, Duration::from_secs(5)).await.ok()?;
    let r = cdp
        .call(
            "Runtime.evaluate",
            json!({"expression": selectors::script(selectors::READ_MODEL, ""), "returnByValue": true}),
            Duration::from_secs(5),
        )
        .await
        .ok()?; // silent-ok: same, best effort
    r.pointer("/result/value")?.as_str().map(str::to_owned)
}

pub async fn status(ge: &Ge) -> Status {
    let (_, live) = probe(&ge.profile).await;
    let tabs = match live {
        Some(p) => list_tabs(p).await,
        None => Vec::new(),
    };
    let urls: Vec<String> = tabs.iter().map(|(u, _)| u.clone()).collect();
    let tab = best_tab(&urls);
    let route = ge.api.as_ref().map(|a| a.snapshot());
    let mut model = None;
    if tab == Some(TabState::SignedIn) && route.is_some_and(|r| !r.busy) {
        let ws = tabs
            .iter()
            .find(|(u, w)| classify_tab(u) == TabState::SignedIn && !w.is_empty())
            .map(|(_, w)| w.as_str());
        let read = match ws {
            Some(w) => read_model(w).await,
            None => None,
        };
        model = Some(read.unwrap_or_else(|| "?".to_owned()));
    }
    tracing::info!(op = "ge_web.status", port = ?live, tab = ?tab);
    Status {
        enabled: ge.config.enabled,
        url_set: !ge.config.url.trim().is_empty(),
        port: live,
        tab,
        model,
        route,
    }
}
