//! Live smoke (docs/smoke-checks.md, docs/claude-accounts.md#needs-login-guard): the guard's
//! expired-spare probe with the real `claude` CLI. Temp profiles only, the owner's real dirs
//! are never touched: main (fake live token, its usage over the cap), spare `c-dead` (expired
//! fake token + fake refresh token, least used) and spare `c-live` (fake unexpired token).
//! `choose_default` probes `c-dead` with one real `claude` haiku ping (the CLI cannot refresh
//! a fake token, so the ping fails or wipes the file), skips it and picks `c-live`; a second
//! pick does not ping again; the panel row, `!account` summary and the switch select all say
//! `c-dead` needs a login; a switch to it is refused.
//! Unverified: an expired dir whose real refresh token still works (needs a real login the
//! smoke must not consume); the unit test `guard_keeps_an_expired_spare_whose_probe_succeeds`
//! covers it.
//! Run: `cargo test --test all -- --ignored --exact smoke_account_probe::expired_spare_probe_skips_a_dead_dir_with_the_real_cli --nocapture`.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock, Weak};
use std::time::Instant;

use bot::claude::account::{AccountHooks, AccountSettings, Accounts};
use bot::claude::account_ui;
use bot::claude::usage;
use common::config;
use serde_json::json;

fn home() -> PathBuf {
    PathBuf::from(
        std::env::var("USERPROFILE")
            .or_else(|_| std::env::var("HOME"))
            .expect("USERPROFILE or HOME"),
    )
}

fn profile(dir: &Path, mail: &str, oauth: serde_json::Value) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(
        dir.join(".claude.json"),
        json!({"oauthAccount": {"emailAddress": mail}}).to_string(),
    )
    .unwrap();
    std::fs::write(
        dir.join(".credentials.json"),
        json!({"claudeAiOauth": oauth}).to_string(),
    )
    .unwrap();
}

#[test]
#[ignore = "live: one real claude ping on a temp profile with a fake expired token; run with --ignored"]
fn expired_spare_probe_skips_a_dead_dir_with_the_real_cli() {
    let started = Instant::now();
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let settings =
        config::load(&root.join(".dev").join("config.toml"), |_| None).expect(".dev/config.toml");
    let tmp = tempfile::tempdir().unwrap();
    let far = 4_102_444_800_000_u64; // 2100-01-01, ms
    let main = tmp.path().join("home").join(".claude");
    let dead = tmp.path().join("c-dead");
    let live = tmp.path().join("c-live");
    profile(
        &main,
        "main@smoke.test",
        json!({"accessToken": "fake-main", "expiresAt": far}),
    );
    profile(
        &dead,
        "dead@smoke.test",
        json!({"accessToken": "fake-dead", "refreshToken": "fake-dead-refresh", "expiresAt": 1_000}),
    );
    profile(
        &live,
        "live@smoke.test",
        json!({"accessToken": "fake-live", "expiresAt": far}),
    );
    let [main, dead, live] = [&main, &dead, &live].map(|p| p.to_string_lossy().into_owned());

    let slot: Arc<OnceLock<Weak<Accounts>>> = Arc::default();
    let pings = Arc::new(AtomicUsize::new(0));
    let (probe_slot, probe_pings) = (slot.clone(), pings.clone());
    let inputs = bot::backends::program_inputs(&settings, None, Some(&home()));
    let usage_of = {
        let (main, dead) = (main.clone(), dead.clone());
        move |dir: &str| {
            let weekly = if dir == main {
                95.0
            } else if dir == dead {
                5.0
            } else {
                40.0
            };
            Some(json!({"seven_day": {"utilization": weekly}}))
        }
    };
    let hooks = AccountHooks {
        payload: Arc::new(usage_of),
        // What `lifecycle::wiring` installs: one real `usage::trigger_warmup` ping.
        probe: Arc::new(move |dir| {
            probe_pings.fetch_add(1, Ordering::SeqCst);
            let acc = probe_slot
                .get()
                .and_then(Weak::upgrade)
                .expect("accounts alive");
            let (ok, out) = usage::trigger_warmup(&acc, &inputs, dir);
            println!("probe ping ok={ok} output_len={}", out.len());
            (ok, out)
        }),
        ..AccountHooks::default()
    };
    let conn = common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let acc = Arc::new(Accounts::new(
        tmp.path().join("home"),
        AccountSettings {
            config_dirs: vec![dead.clone(), live.clone()],
            ..AccountSettings::default()
        },
        conn,
        hooks,
    ));
    let _ = slot.set(Arc::downgrade(&acc));

    let (dir, reason) = acc.choose_default();
    assert_eq!(
        (dir.as_str(), reason.as_str()),
        (live.as_str(), "main_over")
    );
    assert_eq!(pings.load(Ordering::SeqCst), 1, "one real ping on c-dead");
    assert!(acc.needs_login(&dead));
    assert_eq!(acc.effective_dir(), live);
    assert_eq!(pings.load(Ordering::SeqCst), 1, "second pick must not ping");

    let panel = account_ui::panel_embed(&acc, 0);
    let row = panel
        .fields
        .iter()
        .find(|f| f.name.contains("c-dead"))
        .expect("c-dead panel row");
    assert!(row.value.contains("ต้อง login ใหม่"), "{}", row.value);
    let summary = acc.summary();
    let line = summary.lines().find(|l| l.contains("c-dead")).unwrap();
    assert!(line.contains("ต้อง login ใหม่"), "{line}");
    let options: Vec<String> = account_ui::switch_options(&acc, 0)
        .into_iter()
        .map(|o| o.label)
        .collect();
    assert!(!options.iter().any(|o| o.contains("c-dead")), "{options:?}");
    let err = acc.request_switch(&dead).unwrap_err();
    assert!(account_ui::switch_refused_text(&err).contains("ต้อง login ใหม่"));
    println!(
        "options={options:?} dead_status={:?} {:.1}s",
        acc.status(&dead),
        started.elapsed().as_secs_f64()
    );
}
