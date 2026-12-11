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

/// One Discord reply for `!ge <arg>`.
pub async fn command(arg: &str) -> String {
    let Some(ge) = installed() else {
        return render_login(&Outcome::Off);
    };
    match arg.trim().to_lowercase().as_str() {
        "login" => render_login(&login(&ge).await),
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
