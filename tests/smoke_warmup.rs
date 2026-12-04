//! Live smoke (docs/smoke-checks.md, docs/claude-accounts.md#warmup-usagers): the real profile
//! dirs on this machine (`~/.claude` + every `~/.claude-N`). Every dir with an email is labelled
//! `{email} - {folder}`; dirs of one email share one `account_identity`; then one real
//! `Warmup::tick` over the dirs of one multi-dir account: real usage fetches until the first
//! live clone, one real
//! `claude` haiku ping (spends a little quota, opens that account's 5h window), the clones
//! skipped; the next tick pings nothing (shared cooldown).
//!
//! The 5h-idle check is forced (a real fetch that answers reads as idle) so the ping always
//! fires; a dir whose real fetch fails (dead token) is never pinged. Unverified: two dirs logged in separately (different
//! tokens, one email) when this machine has only clones; the unit test covers it.
//! Run: `cargo test --test all -- --ignored --exact smoke_warmup::real_profiles_warm_once_per_account --nocapture`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use bot::claude::account::{AccountHooks, AccountSettings, Accounts};
use bot::claude::usage::{
    LiveWarmup, ReqwestUsageHttp, UsageFetcher, Warmup, WarmupDeps, account_identity,
    parse_warmup_window,
};
use common::config;
use serde_json::{Value, json};

fn home() -> PathBuf {
    PathBuf::from(
        std::env::var("USERPROFILE")
            .or_else(|_| std::env::var("HOME"))
            .expect("USERPROFILE or HOME"),
    )
}

/// Every `~/.claude-<digits>` dir.
fn numbered_dirs(home: &Path) -> Vec<String> {
    let mut dirs: Vec<String> = std::fs::read_dir(home)
        .unwrap()
        .filter_map(|e| {
            let e = e.ok()?;
            let name = e.file_name().to_string_lossy().into_owned();
            let n = name.strip_prefix(".claude-")?;
            (e.path().is_dir() && !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
                .then(|| e.path().to_string_lossy().into_owned())
        })
        .collect();
    dirs.sort();
    dirs
}

/// `LiveWarmup` on a fixed dir list, always in the window, recording fetches and pings; the
/// real fetch runs, then reads as idle.
struct Probe {
    live: LiveWarmup,
    dirs: Vec<String>,
    fetched: Mutex<Vec<Option<Value>>>,
    pings: AtomicUsize,
    triggered: Mutex<Vec<(String, bool, String)>>,
}

impl WarmupDeps for Probe {
    fn in_window(&self) -> bool {
        true
    }
    fn now(&self) -> f64 {
        self.live.now()
    }
    fn dirs(&self) -> Vec<String> {
        self.dirs.clone()
    }
    fn token(&self, dir: &str) -> Option<String> {
        self.live.token(dir)
    }
    fn email(&self, dir: &str) -> Option<String> {
        self.live.email(dir)
    }
    fn fetch(&self, token: &str) -> Option<Value> {
        let real = self.live.fetch(token);
        let ok = real.is_some();
        self.fetched.lock().unwrap().push(real);
        // A dead token stays a failed fetch (never pinged: a ping on it makes the CLI wipe the
        // dir's credentials); a live one reads as idle so the ping fires.
        ok.then(|| json!({"five_hour": {"utilization": 0.0, "resets_at": null}}))
    }
    fn trigger(&self, dir: &str) -> (bool, String) {
        self.pings.fetch_add(1, Ordering::SeqCst);
        let (ok, text) = self.live.trigger(dir);
        self.triggered
            .lock()
            .unwrap()
            .push((dir.to_owned(), ok, text.clone()));
        (ok, text)
    }
}

#[test]
#[ignore = "live: real profile dirs, real usage API, one real claude ping; run with --ignored"]
fn real_profiles_warm_once_per_account() {
    let started = Instant::now();
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let settings =
        config::load(&root.join(".dev").join("config.toml"), |_| None).expect(".dev/config.toml");
    let home = home();
    let tmp = tempfile::tempdir().unwrap();
    let open = || common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let acc = Arc::new(Accounts::new(
        home.clone(),
        AccountSettings {
            config_dirs: numbered_dirs(&home),
            ..AccountSettings::default()
        },
        open(),
        AccountHooks::default(),
    ));
    let dirs = acc.account_dirs();
    assert!(dirs.len() >= 2, "need >= 2 profile dirs, found {dirs:?}");

    // Labels: `{email} - {folder}` whenever an email is known.
    let mut groups: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut emailless = Vec::new();
    for d in &dirs {
        let folder = Path::new(d)
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let label = acc.account_label(d);
        match acc.account_email(d) {
            Some(email) => {
                assert_eq!(label, format!("{email} - {folder}"), "label of {d}");
                let id = account_identity(
                    Some(&email),
                    bot::claude::usage::oauth_token(d).as_deref(),
                    d,
                );
                groups.entry(id).or_default().push(d.clone());
            }
            None => {
                assert_eq!(label, folder, "label of {d}");
                emailless.push(folder);
            }
        }
        println!("{}", bot::claude::account_ui::mask_email(&label));
    }
    println!(
        "{} dirs, {} accounts by email, no email: {emailless:?}",
        dirs.len(),
        groups.len()
    );

    let group = groups
        .values()
        .find(|g| g.len() >= 2)
        .expect("no email has >= 2 profile dirs on this machine")
        .clone();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let probe = Probe {
        live: LiveWarmup {
            accounts: acc.clone(),
            fetcher: Arc::new(UsageFetcher::new(
                Arc::new(ReqwestUsageHttp {
                    client: reqwest::Client::new(),
                    rt: rt.handle().clone(),
                    deadline: bot::claude::usage::HTTP_DEADLINE,
                }),
                open(),
                UsageFetcher::monotonic(),
            )),
            inputs: bot::backends::program_inputs(&settings, None, Some(&home)),
            window: parse_warmup_window("", "", "", "").0,
            clock: UsageFetcher::monotonic(),
        },
        dirs: group.clone(),
        fetched: Mutex::new(Vec::new()),
        pings: AtomicUsize::new(0),
        triggered: Mutex::new(Vec::new()),
    };

    let mut warm = Warmup::default();
    let pinged = warm.tick(true, &probe);
    let triggered = probe.triggered.lock().unwrap().clone();
    let fetched = probe.fetched.lock().unwrap().clone();
    println!(
        "group {} dirs; fetches {} (real data: {}); pings {:?}",
        group.len(),
        fetched.len(),
        fetched.iter().all(Option::is_some),
        triggered
            .iter()
            .map(|(d, ok, t)| format!("{d} ok={ok} {}", t.chars().take(80).collect::<String>()))
            .collect::<Vec<_>>()
    );
    assert_eq!(triggered.len(), 1, "one ping per account, clones skipped");
    assert!(
        fetched.last().is_some_and(Option::is_some)
            && fetched[..fetched.len() - 1].iter().all(Option::is_none),
        "dead clones fall through to the first live one, nothing fetched after it"
    );
    assert!(
        pinged && triggered[0].1,
        "real claude ping failed: {}",
        triggered[0].2
    );
    let fetches = fetched.len();
    assert!(!warm.tick(true, &probe), "shared cooldown: no second ping");
    assert_eq!(probe.pings.load(Ordering::SeqCst), 1);
    assert_eq!(
        probe.fetched.lock().unwrap().len(),
        fetches,
        "cooldown: no fetch either"
    );
    println!("passed in {:.1} s", started.elapsed().as_secs_f64());
}
