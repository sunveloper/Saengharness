//! Claude warmup: working-hours window, idle check, ping
//! argv, the ping runner (timeout kills the tree), tick cooldown/back-off and the loop.

use std::collections::{BTreeSet, HashMap};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bot::claude::usage::{
    WARMUP_BACKOFF_MAX_S, Warmup, WarmupDeps, WarmupSettings, WarmupWindow, account_identity,
    is_session_idle, is_warmup_window, parse_warmup_window, run_ping, run_warmup_loop, warmup_args,
};
use chrono::{DateTime, Duration as Span, FixedOffset, NaiveTime, TimeZone, Utc};
use common::process::{Program, ProgramInputs};
use serde_json::{Value, json};

fn bkk() -> FixedOffset {
    FixedOffset::east_opt(7 * 3600).unwrap()
}

fn at(tz: FixedOffset, y: i32, mo: u32, d: u32, h: u32, mi: u32) -> DateTime<Utc> {
    tz.with_ymd_and_hms(y, mo, d, h, mi, 0)
        .unwrap()
        .with_timezone(&Utc)
}

fn t(h: u32, m: u32) -> NaiveTime {
    NaiveTime::from_hms_opt(h, m, 0).unwrap()
}

fn default_window() -> WarmupWindow {
    WarmupWindow {
        days: (0..5).collect(),
        start: t(6, 0),
        end: t(18, 30),
        tz: bkk(),
    }
}

#[test]
fn window_default_cases() {
    let utc = FixedOffset::east_opt(0).unwrap();
    let w = default_window();
    for (when, expected) in [
        (at(bkk(), 2026, 10, 5, 6, 0), true),    // Monday, window opens
        (at(bkk(), 2026, 10, 5, 5, 59), false),  // Monday, before open
        (at(bkk(), 2026, 10, 9, 18, 29), true),  // Friday, last minute
        (at(bkk(), 2026, 10, 9, 18, 30), false), // Friday, window closed
        (at(bkk(), 2026, 10, 10, 12, 0), false), // Saturday
        (at(bkk(), 2026, 10, 11, 12, 0), false), // Sunday
        (at(utc, 2026, 10, 4, 23, 0), true),     // Sun 23:00 UTC = Mon 06:00 BKK
        (at(utc, 2026, 10, 9, 11, 30), false),   // Fri 11:30 UTC = Fri 18:30 BKK
    ] {
        assert_eq!(is_warmup_window(when, &w), expected, "{when}");
    }
}

#[test]
fn parse_window_defaults() {
    let (w, warnings) = parse_warmup_window("mon-fri", "06:00", "18:30", "7");
    assert_eq!(w, default_window());
    assert!(warnings.is_empty());
    let (w, warnings) = parse_warmup_window("", "", "", "");
    assert_eq!(w, default_window());
    assert!(warnings.is_empty());
}

#[test]
fn parse_window_custom_values() {
    let (w, _) = parse_warmup_window("Mon, wed,sat-sun", "7:15", "22:00", "5.5");
    assert_eq!(w.days, BTreeSet::from([0, 2, 5, 6]));
    assert_eq!((w.start, w.end), (t(7, 15), t(22, 0)));
    assert_eq!(w.tz, FixedOffset::east_opt(5 * 3600 + 1800).unwrap());
    let (w, _) = parse_warmup_window("fri-mon", "06:00", "18:30", "7");
    assert_eq!(w.days, BTreeSet::from([4, 5, 6, 0]));
}

#[test]
fn parse_window_invalid_falls_back_with_warning() {
    for args in [
        ("funday", "06:00", "18:30", "7"),
        ("mon-fri", "25:00", "18:30", "7"),
        ("mon-fri", "06:00", "abc", "7"),
        ("mon-fri", "19:00", "18:30", "7"), // start not before end
        ("mon-fri", "06:00", "18:30", "15"), // offset out of range
        ("mon-fri", "06:00", "18:30", "x"),
    ] {
        let (w, warnings) = parse_warmup_window(args.0, args.1, args.2, args.3);
        assert_eq!(w, default_window(), "{args:?}");
        assert!(!warnings.is_empty(), "{args:?}");
    }
}

#[test]
fn window_uses_given_window() {
    let (w, _) = parse_warmup_window("sat", "08:00", "09:00", "0");
    let utc = FixedOffset::east_opt(0).unwrap();
    assert!(is_warmup_window(at(utc, 2026, 10, 10, 8, 30), &w));
    assert!(!is_warmup_window(at(utc, 2026, 10, 9, 8, 30), &w));
}

fn iso(delta: Span, aware: bool) -> String {
    let dt = Utc::now() + delta;
    if aware {
        dt.to_rfc3339()
    } else {
        dt.naive_utc().format("%Y-%m-%dT%H:%M:%S%.f").to_string()
    }
}

fn idle() -> Value {
    json!({"five_hour": {"utilization": 0.0, "resets_at": null}})
}

#[test]
fn idle_checks() {
    assert!(is_session_idle(Some(&idle())));
    let future = json!({"five_hour": {"utilization": 0.0, "resets_at": iso(Span::hours(2), true)}});
    assert!(!is_session_idle(Some(&future)));
    assert!(!is_session_idle(Some(
        &json!({"five_hour": {"utilization": 12.5, "resets_at": null}})
    )));
    // Window expired: stale utilization ignored.
    let expired =
        json!({"five_hour": {"utilization": 42.0, "resets_at": iso(Span::minutes(-5), true)}});
    assert!(is_session_idle(Some(&expired)));
    // Naive resets_at read as UTC.
    let naive_past =
        json!({"five_hour": {"utilization": 3.0, "resets_at": iso(Span::hours(-1), false)}});
    let naive_future =
        json!({"five_hour": {"utilization": 0.0, "resets_at": iso(Span::hours(1), false)}});
    assert!(is_session_idle(Some(&naive_past)));
    assert!(!is_session_idle(Some(&naive_future)));
    // Malformed / invalid.
    for bad in [
        json!({"five_hour": {"utilization": 0.0, "resets_at": "not-a-date"}}),
        json!({"five_hour": {"utilization": 0.0, "resets_at": 12345}}),
        json!({}),
        json!({"five_hour": null}),
    ] {
        assert!(!is_session_idle(Some(&bad)), "{bad}");
    }
    assert!(!is_session_idle(None));
}

#[test]
fn warmup_args_isolate_the_ping() {
    let args = warmup_args("haiku", "low");
    assert_eq!(
        args[..6],
        ["-p", "ping", "--model", "haiku", "--effort", "low"]
    );
    for flag in ["--no-session-persistence", "--strict-mcp-config"] {
        assert!(args.iter().any(|a| a == flag));
    }
    let i = args.iter().position(|a| a == "--setting-sources").unwrap();
    assert_eq!(args[i + 1], "project");
}

fn shell(cmd: &str) -> Program {
    Program::RepoTestCommand(cmd.to_string())
}

#[test]
fn run_ping_reports_exit_code() {
    let inputs = ProgramInputs::default();
    let (ok, msg) = run_ping(&shell("exit 0"), &inputs, &[], &[], 30);
    assert!(ok, "{msg}");
    assert_eq!(msg, "warmup triggered");
    let (ok, msg) = run_ping(&shell("exit 3"), &inputs, &[], &[], 30);
    assert!(!ok);
    assert!(msg.starts_with("exit 3"), "{msg}");
}

#[test]
fn run_ping_timeout_kills_tree() {
    let long = if cfg!(windows) {
        "ping -n 30 -w 1000 127.0.0.1 >nul"
    } else {
        "sleep 30"
    };
    let started = std::time::Instant::now();
    let (ok, msg) = run_ping(&shell(long), &ProgramInputs::default(), &[], &[], 1);
    assert!(!ok);
    assert_eq!(msg, "timeout after 1s");
    assert!(started.elapsed() < Duration::from_secs(15));
}

#[test]
fn run_ping_spawn_failure_returns_false() {
    let inputs = ProgramInputs {
        claude_command: Some("definitely-not-a-real-binary-xyz".into()),
        ..ProgramInputs::default()
    };
    let (ok, _) = run_ping(&Program::Claude, &inputs, &[], &[], 5);
    assert!(!ok);
}

// ── tick ─────────────────────────────────────────────────────────────

/// Profiles as `(dir, token)`; usage per token (missing = fetch fails).
struct Deps {
    window: bool,
    now: Mutex<f64>,
    dirs: Vec<(String, Option<String>)>,
    emails: HashMap<String, String>,
    data: HashMap<String, Value>,
    trigger_ok: bool,
    /// Dirs whose ping fails whatever `trigger_ok` says.
    failing: BTreeSet<String>,
    fetches: AtomicUsize,
    triggered: Mutex<Vec<String>>,
}

impl Deps {
    /// One profile `~default` with token `fake_token`; `data` None = its fetch fails.
    fn new(data: Option<Value>, trigger_ok: bool) -> Deps {
        let mut deps = Deps::profiles(&[("~default", Some("fake_token"))], trigger_ok);
        if let Some(data) = data {
            deps.data.insert("fake_token".into(), data);
        }
        deps
    }

    fn profiles(dirs: &[(&str, Option<&str>)], trigger_ok: bool) -> Deps {
        Deps {
            window: true,
            now: Mutex::new(1_000.0),
            dirs: dirs
                .iter()
                .map(|(d, t)| (d.to_string(), t.map(String::from)))
                .collect(),
            emails: HashMap::new(),
            data: HashMap::new(),
            trigger_ok,
            failing: BTreeSet::new(),
            fetches: AtomicUsize::new(0),
            triggered: Mutex::new(Vec::new()),
        }
    }

    fn triggers(&self) -> usize {
        self.triggered.lock().unwrap().len()
    }
}

impl WarmupDeps for Deps {
    fn in_window(&self) -> bool {
        self.window
    }
    fn now(&self) -> f64 {
        *self.now.lock().unwrap()
    }
    fn dirs(&self) -> Vec<String> {
        self.dirs.iter().map(|(d, _)| d.clone()).collect()
    }
    fn token(&self, dir: &str) -> Option<String> {
        self.dirs.iter().find(|(d, _)| d == dir)?.1.clone()
    }
    fn email(&self, dir: &str) -> Option<String> {
        self.emails.get(dir).cloned()
    }
    fn fetch(&self, token: &str) -> Option<Value> {
        self.fetches.fetch_add(1, Ordering::SeqCst);
        self.data.get(token).cloned()
    }
    fn trigger(&self, dir: &str) -> (bool, String) {
        self.triggered.lock().unwrap().push(dir.to_string());
        (self.trigger_ok && !self.failing.contains(dir), "x".into())
    }
}

#[test]
fn tick_disabled_by_config() {
    let deps = Deps::new(Some(idle()), true);
    assert!(!Warmup::default().tick(false, &deps));
    assert_eq!(deps.fetches.load(Ordering::SeqCst), 0);
}

#[test]
fn tick_skips_outside_window() {
    let mut deps = Deps::new(Some(idle()), true);
    deps.window = false;
    assert!(!Warmup::default().tick(true, &deps));
    assert_eq!(deps.fetches.load(Ordering::SeqCst), 0);
    assert_eq!(deps.triggers(), 0);
}

#[test]
fn tick_triggers_when_idle_then_cools_down() {
    let deps = Deps::new(Some(idle()), true);
    let mut w = Warmup::default();
    assert!(w.tick(true, &deps));
    // Usage API lags behind the ping: the next tick must not ping (or even poll) again.
    assert!(!w.tick(true, &deps));
    assert_eq!(deps.triggers(), 1);
    assert_eq!(deps.fetches.load(Ordering::SeqCst), 1);
}

#[test]
fn tick_backs_off_exponentially_on_failure() {
    let deps = Deps::new(Some(idle()), false);
    let mut w = Warmup::default();
    let key = account_identity(None, Some("fake_token"), "~default");
    assert!(!w.tick(true, &deps));
    let first = w.state(&key).not_before - deps.now();
    *deps.now.lock().unwrap() += first;
    assert!(!w.tick(true, &deps));
    let second = w.state(&key).not_before - deps.now();
    assert_eq!(deps.triggers(), 2);
    assert_eq!(second, 2.0 * first);
    assert!(second <= WARMUP_BACKOFF_MAX_S);
}

#[test]
fn tick_backs_off_when_usage_fetch_fails() {
    let deps = Deps::new(None, true);
    let mut w = Warmup::default();
    assert!(!w.tick(true, &deps));
    assert!(!w.tick(true, &deps));
    assert_eq!(deps.fetches.load(Ordering::SeqCst), 1);
}

#[test]
fn tick_without_token_does_nothing() {
    let deps = Deps::profiles(&[("~default", None)], true);
    assert!(!Warmup::default().tick(true, &deps));
    assert_eq!(deps.fetches.load(Ordering::SeqCst), 0);
}

#[test]
fn tick_pings_every_idle_profile_and_each_cools_down() {
    let mut deps = Deps::profiles(&[("~c1", Some("tok-1")), ("~c2", Some("tok-2"))], true);
    deps.data.insert("tok-1".into(), idle());
    deps.data.insert("tok-2".into(), idle());
    let mut w = Warmup::default();
    assert!(w.tick(true, &deps));
    assert_eq!(*deps.triggered.lock().unwrap(), ["~c1", "~c2"]);
    assert_eq!(deps.fetches.load(Ordering::SeqCst), 2);
    assert!(!w.tick(true, &deps));
    assert_eq!(deps.triggers(), 2);
}

#[test]
fn tick_pings_only_idle_profiles() {
    let mut deps = Deps::profiles(&[("~c1", Some("tok-1")), ("~c2", Some("tok-2"))], true);
    deps.data.insert("tok-1".into(), idle());
    deps.data
        .insert("tok-2".into(), json!({"five_hour": {"utilization": 42.0}}));
    assert!(Warmup::default().tick(true, &deps));
    assert_eq!(*deps.triggered.lock().unwrap(), ["~c1"]);
}

#[test]
fn account_identity_is_the_email_then_the_token_never_the_dir() {
    // Cloned `~/.claude-N` dirs share one token = one account/email.
    assert_eq!(
        account_identity(None, Some("tok-A"), "a"),
        account_identity(None, Some("tok-A"), "c")
    );
    assert_ne!(
        account_identity(None, Some("tok-A"), "a"),
        account_identity(None, Some("tok-B"), "b")
    );
    // Separate logins: two tokens, one email (any case) = one account.
    assert_eq!(
        account_identity(Some("Sun@x.com"), Some("tok-A"), "a"),
        account_identity(Some("sun@x.com "), Some("tok-B"), "b")
    );
    assert_eq!(
        account_identity(Some(""), Some("tok-A"), "a"),
        account_identity(None, Some("tok-A"), "a")
    );
    let bare = account_identity(None, None, "x");
    assert!(bare.starts_with("dir:"));
    assert_ne!(bare, account_identity(None, None, "y"));
    assert!(
        !account_identity(None, Some("tok-A"), "a").contains("tok-A"),
        "never the raw token"
    );
}

#[test]
fn tick_dedupes_profiles_sharing_a_token() {
    // 11 dirs share 2 tokens: each account is fetched and pinged once per tick.
    let dirs: Vec<(String, Option<String>)> = (1..12)
        .map(|i| {
            let tok = if i % 2 == 1 { "tok-gmail" } else { "tok-lab" };
            (format!("~claude-{i}"), Some(tok.to_string()))
        })
        .collect();
    let mut deps = Deps::profiles(&[], true);
    deps.dirs = dirs;
    deps.data.insert("tok-gmail".into(), idle());
    deps.data.insert("tok-lab".into(), idle());
    let mut w = Warmup::default();
    assert!(w.tick(true, &deps));
    assert_eq!(*deps.triggered.lock().unwrap(), ["~claude-1", "~claude-2"]);
    assert_eq!(deps.fetches.load(Ordering::SeqCst), 2);
    // Shared cooldown: no clone of either account is pinged on the next tick.
    assert!(!w.tick(true, &deps));
    assert_eq!(deps.triggers(), 2);
}

#[test]
fn tick_dedupes_profiles_logged_in_separately_to_one_email() {
    // Each `claude login` mints its own token: same email, two tokens = still one account.
    let mut deps = Deps::profiles(
        &[("~claude-1", Some("tok-1")), ("~claude-2", Some("tok-2"))],
        true,
    );
    deps.emails
        .insert("~claude-1".into(), "Sun@Example.com".into());
    deps.emails
        .insert("~claude-2".into(), "sun@example.com".into());
    deps.data.insert("tok-1".into(), idle());
    deps.data.insert("tok-2".into(), idle());
    let mut w = Warmup::default();
    assert!(w.tick(true, &deps));
    assert_eq!(*deps.triggered.lock().unwrap(), ["~claude-1"]);
    assert_eq!(deps.fetches.load(Ordering::SeqCst), 1);
}

#[test]
fn tick_tries_the_next_clone_when_one_dir_of_an_account_fails() {
    // `~claude-1` holds a dead token (fetch fails), `~claude-2` a dead ping, `~claude-3` works:
    // one email = one account, warmed through the first dir that works.
    let mut deps = Deps::profiles(
        &[
            ("~claude-1", Some("tok-dead")),
            ("~claude-2", Some("tok-2")),
            ("~claude-3", Some("tok-3")),
        ],
        true,
    );
    for d in ["~claude-1", "~claude-2", "~claude-3"] {
        deps.emails.insert(d.into(), "sun@example.com".into());
    }
    deps.data.insert("tok-2".into(), idle());
    deps.data.insert("tok-3".into(), idle());
    deps.failing.insert("~claude-2".into());
    let mut w = Warmup::default();
    assert!(w.tick(true, &deps));
    assert_eq!(*deps.triggered.lock().unwrap(), ["~claude-2", "~claude-3"]);
    let key = account_identity(Some("sun@example.com"), None, "x");
    assert_eq!(
        w.state(&key).failures,
        0,
        "a working clone resets the back-off"
    );
    assert!(!w.tick(true, &deps), "cooldown covers every clone");
    assert_eq!(deps.triggers(), 2);
}

#[test]
fn tick_backs_off_once_when_every_clone_fails() {
    let mut deps = Deps::profiles(
        &[("~claude-1", Some("t1")), ("~claude-2", Some("t2"))],
        true,
    );
    for d in ["~claude-1", "~claude-2"] {
        deps.emails.insert(d.into(), "sun@example.com".into());
    }
    let mut w = Warmup::default();
    assert!(!w.tick(true, &deps));
    assert_eq!(deps.fetches.load(Ordering::SeqCst), 2);
    let key = account_identity(Some("sun@example.com"), None, "x");
    assert_eq!(w.state(&key).failures, 1);
    assert!(!w.tick(true, &deps));
    assert_eq!(
        deps.fetches.load(Ordering::SeqCst),
        2,
        "back-off covers every clone"
    );
}

// ── loop ─────────────────────────────────────────────────────────────

#[tokio::test]
async fn loop_disabled_returns() {
    let deps = Arc::new(Deps::new(Some(idle()), true));
    run_warmup_loop(false, Duration::from_millis(1), deps.clone()).await;
    assert_eq!(deps.fetches.load(Ordering::SeqCst), 0);
}

/// First fetch panics, later ones work: the loop keeps ticking.
struct Boom(AtomicUsize);

impl WarmupDeps for Boom {
    fn in_window(&self) -> bool {
        true
    }
    fn now(&self) -> f64 {
        0.0
    }
    fn dirs(&self) -> Vec<String> {
        vec!["~default".into()]
    }
    fn token(&self, _dir: &str) -> Option<String> {
        Some("t".into())
    }
    fn email(&self, _dir: &str) -> Option<String> {
        None
    }
    fn fetch(&self, _token: &str) -> Option<Value> {
        if self.0.fetch_add(1, Ordering::SeqCst) == 0 {
            panic!("boom");
        }
        Some(json!({"five_hour": {"utilization": 50}}))
    }
    fn trigger(&self, _dir: &str) -> (bool, String) {
        (true, String::new())
    }
}

#[tokio::test]
async fn loop_survives_a_failing_tick() {
    let deps = Arc::new(Boom(AtomicUsize::new(0)));
    let task = tokio::spawn(run_warmup_loop(
        true,
        Duration::from_millis(5),
        deps.clone(),
    ));
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while deps.0.load(Ordering::SeqCst) < 2 && std::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    task.abort();
    assert!(deps.0.load(Ordering::SeqCst) >= 2);
}

fn settings(pairs: &[(&str, &str)]) -> common::config::Settings {
    let map: std::collections::HashMap<String, String> = pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    let dir = tempfile::tempdir().unwrap();
    common::config::load(&dir.path().join("config.toml"), move |key: &str| {
        map.get(key).cloned()
    })
    .unwrap()
}

#[test]
fn warmup_settings_defaults_and_clamps() {
    let s = WarmupSettings::from_settings(&settings(&[]));
    assert!(s.enabled);
    assert_eq!(s.interval, Duration::from_secs(300));
    // The example sets mon-fri 06:00-18:00 +7; blank keys would give 18:30.
    let example = WarmupWindow {
        end: t(18, 0),
        ..default_window()
    };
    assert_eq!(s.window, example);
    let s = WarmupSettings::from_settings(&settings(&[
        ("CLAUDE_AUTO_WARMUP", "false"),
        ("CLAUDE_AUTO_WARMUP_INTERVAL_MIN", "0"),
        ("CLAUDE_AUTO_WARMUP_DAYS", "sat-sun"),
        ("CLAUDE_AUTO_WARMUP_TZ_OFFSET", "0"),
    ]));
    assert!(!s.enabled);
    assert_eq!(s.interval, Duration::from_secs(60));
    assert_eq!(s.window.days, BTreeSet::from([5, 6]));
    assert_eq!(s.window.tz, FixedOffset::east_opt(0).unwrap());
    let s = WarmupSettings::from_settings(&settings(&[("CLAUDE_AUTO_WARMUP_INTERVAL_MIN", "abc")]));
    assert_eq!(s.interval, Duration::from_secs(300));
}
