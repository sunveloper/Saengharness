//! Live smoke (M10.4a): a real boot of the built `saengharness` on a config with no `[profile_*]`:
//! repair adds the three default pairs of `config.example.toml` (never the embedded config's
//! own), `seed` fills the old keys into them (the retired top-level `DEEPSEEK_API_KEY` line of
//! the file moves into `[provider_deepseek] api_key` and is removed; llamacpp url from env), then the
//! retired `[harness]` z.ai keys (fake values in the file) fill provider `zai` + profile `glm53flash` and are removed,
//! `openai_vision` still reads as `[anvil] vision`; the resolver picks the first. The bot stops at the empty token (never a
//! Discord login). S11.132 (Anvil rename, owner 2026-11-05): the same boot renames the file's old
//! `[harness]` table to `[anvil]` (log `config: renamed`), keeping the values it holds.
//! Run: `cargo test --test all smoke_profiles::boot_seeds -- --ignored --nocapture`.
//! S10.7 (M10.4b): a thread on backend `harness` with `profile.txt` = `flash`
//! runs a real DeepSeek turn through `Backends::run` on that profile (not the first one, whose
//! provider is dead): `backend.txt` stays `harness`, the spawn gets `--session-id main`,
//! `--model deepseek-v4-flash` and the profile's effort env. Needs a DeepSeek key
//! (`tests/dev_keys.rs`: env `DEEPSEEK_API_KEY` or `.dev` `[provider_deepseek]`).
//! S10.8 (M10.4c; two messages 2026-10-26): the dashboard in profile mode, posted to the real
//! Discord test channel: the panel (message 1) carries no select; on the backend message (2) the
//! embed line and the select default both read the resolver (a stale file default falls to the
//! first profile, not the boot value), and after the pick's write (`Profiles::set_default`) both follow it.
//! The ⚡ select follows `Profiles::set_effort` on the picked profile (`__default__` = no key). A real
//! client click on the select is not driven (the router path is the unit test's).
//! Run: `cargo test --test all smoke_profiles:: -- --ignored --nocapture` (docs/dev-scripts.md#smoke).

use crate::models_fake;

use std::fs;
use std::process::Command;
use std::sync::{Arc, Mutex};

use bot::backends::{AccountEnv, Backends, Deps};
use bot::job_phase::JobPhases;
use bot::kill_job::JobProcs;
use bot::runner::run_cli;
use bot::session::SessionStore;
use bot::session::pending::Pending;
use bot::session::rules::Rules;
use bot::watch::Snapshots;
use common::config::{self, keys, profiles};

/// The only inherited env: the host process may name the main channel.
const KEEP: [&str; 4] = ["SYSTEMROOT", "WINDIR", "TEMP", "TMP"];

#[test]
#[ignore = "live: real boot of the built exe; run with --ignored"]
fn boot_seeds_profiles_from_the_old_harness_keys() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("config.toml");
    let data = dir.path().join("data");
    // Retired z.ai keys (fake values) and the old vision name, as an unmigrated file has them.
    let retired: String = config::legacy::RETIRED
        .iter()
        .zip(["http://127.0.0.1:9/zai", "zk-smoke", "GLM-smoke"])
        .map(|(name, v)| {
            let key = name.split_once('_').unwrap().1.to_lowercase();
            format!("{key} = '{v}'\n")
        })
        .collect();
    let vision_old = config::legacy::NAMES[0].0.split_once('_').unwrap().1;
    fs::write(
        &cfg,
        format!(
            "{} = 'sk-smoke'\n\n[saengharness]\ndata_dir = '{}'\n\n[harness]\n{retired}{} = false\n",
            crate::dev_keys::DEEPSEEK.name,
            data.display(),
            vision_old.to_lowercase()
        ),
    )
    .unwrap();

    let started = std::time::Instant::now();
    let out = Command::new(env!("CARGO_BIN_EXE_saengharness"))
        .arg("--config")
        .arg(&cfg)
        .env_clear()
        .envs(std::env::vars_os().filter(|(name, _)| {
            KEEP.contains(&name.to_string_lossy().to_ascii_uppercase().as_str())
        }))
        .env("DISCORD_BOT_TOKEN", "")
        // Default on: never register this test exe as the logon task.
        .env("SAENGHARNESS_AUTOSTART", "false")
        .env("DISCORD_CHANNEL_ID", "")
        .env("SAENGHARNESS_ERROR_WEBHOOK_URL", "")
        .env_remove(crate::dev_keys::DEEPSEEK.name)
        .env(keys::ANVIL_MODEL.name, "")
        .env(keys::LLAMACPP_BASE_URL.name, "http://127.0.0.1:9")
        .output()
        .unwrap();
    assert!(!out.status.success(), "exit {:?}", out.status);
    let log = fs::read_to_string(data.join("logs").join("saengharness.log")).unwrap();
    assert!(
        log.contains("profiles: seeded from old harness keys"),
        "boot never seeded"
    );
    // S11.132: the old table is renamed in the file, logged once; the old header is gone.
    let renamed = log
        .lines()
        .find(|l| l.contains("config: renamed "))
        .expect("boot never renamed [harness]");
    assert!(
        renamed.contains("renamed=[harness] -> [anvil]") && renamed.contains("count=1"),
        "{renamed}"
    );
    let headers: Vec<String> = fs::read_to_string(&cfg)
        .unwrap()
        .lines()
        .filter(|l| l.trim_start().starts_with('['))
        .map(|l| l.trim().to_owned())
        .collect();
    assert!(headers.contains(&"[anvil]".to_owned()), "{headers:?}");
    assert!(!headers.contains(&"[harness]".to_owned()), "{headers:?}");
    println!("renamed on boot: {}", renamed.trim());

    // Repair copied embedded keys (secrets) into the temp config: never print it.
    let catalog = profiles::read(&cfg).unwrap();
    let names: Vec<_> = catalog
        .profiles
        .iter()
        .map(|p| (p.name.as_str(), p.model.as_str()))
        .collect();
    assert_eq!(
        names,
        [
            ("deepseek", "deepseek-flash"),
            ("deepseek_pro", "deepseek-v4-pro"),
            ("llamacpp", "default"),
            ("glm53", "GLM-5.3"),
            ("glm53flash", "GLM-smoke"),
            ("glm53flashx", "GLM-5.3-FlashX"),
            ("opencode_go", "deepseek-v4.1-flash"),
            ("agy", "gemini-3.8-flash"),
            ("cc", "claude-opus-5-5"),
            ("cc_fable", "claude-fable-5-1"),
            ("cc_sonnet", "claude-sonnet-5-5"),
            ("cc_haiku", "claude-haiku-5-5")
        ]
    );
    let deepseek = &catalog.providers[0];
    assert_eq!(deepseek.base_url, bot::profiles::DEEPSEEK_BASE_URL);
    assert!(
        deepseek.api_key == "sk-smoke",
        "flat deepseek key not moved"
    );
    assert!(
        config::file::load(&cfg)
            .unwrap()
            .iter()
            .all(|e| e.name != crate::dev_keys::DEEPSEEK.name),
        "flat deepseek line left"
    );
    assert_eq!(catalog.providers[1].base_url, "http://127.0.0.1:9");
    assert_eq!(catalog.providers[2].base_url, "http://127.0.0.1:9/zai");
    assert!(
        catalog.providers[2].api_key == "zk-smoke",
        "zai key not moved"
    );
    assert!(
        log.contains("profiles: retired harness keys migrated"),
        "boot never migrated"
    );
    let left: Vec<String> = config::file::load(&cfg)
        .unwrap()
        .into_iter()
        .map(|e| e.name)
        .filter(|name| config::legacy::retired(name))
        .collect();
    assert!(left.is_empty(), "retired keys left: {left:?}");
    let settings = config::load(&cfg, |_| None).unwrap();
    assert!(!settings.bool(keys::ANVIL_VISION), "openai_vision not read");
    let first = bot::profiles::profile_for(&cfg, dir.path(), None, "").unwrap();
    assert_eq!(first.profile.name, "deepseek");
    println!(
        "12 default profiles present (2 seeded + glm53flash migrated) in {:?}",
        started.elapsed()
    );
}

/// One spawn's args and env.
type Spawn = (Vec<String>, Vec<(String, String)>);

struct NoAccounts;

impl AccountEnv for NoAccounts {
    fn env_for(&self, _dir: &str) -> Vec<(String, String)> {
        Vec::new()
    }
    fn account_label(&self, _dir: &str) -> String {
        String::new()
    }
}

#[test]
#[ignore = "live: real z.ai GLM turn; run with --ignored"]
fn a_harness_thread_runs_its_pinned_profile_for_real() {
    const CID: u64 = 10_007;
    // z.ai, not DeepSeek (the `.dev` DeepSeek balance ran out 2026-11-24).
    let (url, key) = crate::smoke_harness_providers::zai();
    let model = crate::dev_keys::LIVE_MODEL;

    let tmp = tempfile::tempdir().unwrap();
    let cfg = tmp.path().join("config.toml");
    // The first profile's provider refuses connections: only the pin makes the turn answer.
    fs::write(
        &cfg,
        format!(
            "[provider_dead]
base_url = 'http://127.0.0.1:9'

             [provider_live]
base_url = '{url}'
api_key = '{key}'

             [profile_dead]
provider = 'dead'
model = 'none'

             [profile_flash]
provider = 'live'
model = '{model}'
effort = 'high'
"
        ),
    )
    .unwrap();
    let settings = config::load(&cfg, |_| None).unwrap();
    let db = || common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let sessions = Arc::new(SessionStore::new(tmp.path(), "claude", db()));
    let dir = sessions.dir(CID);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("backend.txt"), "anvil").unwrap();
    fs::write(dir.join(bot::profiles::PROFILE_FILE), "flash").unwrap();
    let seen: Arc<Mutex<Vec<Spawn>>> = Arc::default();
    let log = seen.clone();
    let e = models_fake::blank();
    let backends = Backends::new(Deps {
        settings: Arc::new(settings),
        sessions: sessions.clone(),
        models: Arc::new(e.models),
        accounts: Arc::new(NoAccounts),
        rules: Arc::new(Rules::new(
            tmp.path().into(),
            tmp.path().join("home"),
            false,
            "",
            "",
        )),
        procs: Arc::new(JobProcs::default()),
        phases: Arc::new(JobPhases::new()),
        snapshots: Arc::new(Snapshots::default()),
        pending: Arc::new(Pending::new(db())),
        exe: env!("CARGO_BIN_EXE_saengharness").into(),
        home: tmp.path().join("home"),
        ctx_db: tmp.path().join("ctx.db"),
        lounge_url: String::new(),
        spawn: Arc::new(move |spec, procs, hooks| {
            log.lock()
                .unwrap()
                .push((spec.args.clone(), spec.env.clone()));
            run_cli(spec, procs, hooks)
        }),
        memory: None,
        inject: None,
        feed: None,
    });

    let started = std::time::Instant::now();
    let backend = sessions.get_backend(CID);
    let reply = backends.run(
        backend,
        "Reply with the single word PONG and nothing else. Do not use tools.",
        CID,
        "smoke-s10-7",
    );
    println!(
        "--- smoke-s10-7 ({:.1} s): {reply}",
        started.elapsed().as_secs_f64()
    );
    assert_eq!(backend, "anvil");
    assert_eq!(
        fs::read_to_string(dir.join("backend.txt")).unwrap(),
        "anvil"
    );
    assert!(reply.to_uppercase().contains("PONG"), "{reply}");
    let seen = seen.lock().unwrap();
    let (args, env) = seen.last().expect("spawned");
    let after = |flag: &str| {
        let at = args.iter().position(|a| a == flag)?;
        args.get(at + 1).map(String::as_str)
    };
    assert_eq!(after("--session-id"), Some("main"));
    assert_eq!(after("--model"), Some(model));
    let effort = env.iter().find(|(k, _)| k == bot::harness::EFFORT_ENV);
    assert_eq!(effort.map(|(_, v)| v.as_str()), Some("high"));
}

#[test]
#[ignore = "live: Discord test channel; run with --ignored"]
fn the_profile_dashboard_reads_the_resolver_and_follows_a_pick() {
    use crate::smoke_harness_providers::{dev_settings, select_defaults, test_channel};
    use bot::dashboard::{Dashboard, Panel};
    use bot::out::edit_queue::{EditQueue, Timing};
    use bot::out::{MessageRef, Out, Twilight};
    use common::redact::SharedRedactor;

    let dev = dev_settings();
    let (token, channel) = test_channel(&dev);
    let mut env = models_fake::blank();
    // Provider p: two models, no efforts; provider q: one model with an effort ladder.
    let file = models_fake::with_config(
        &mut env,
        "[anvil]\ndefault_profile = \"gone\"\n\
         [provider_p]\nbase_url = \"http://h\"\n\
         [provider_q]\nbase_url = \"http://q\"\nefforts = \"low,high\"\n\
         [profile_a]\nprovider = \"p\"\nmodel = \"m-a\"\n\
         [profile_b]\nprovider = \"p\"\nmodel = \"m-b\"\n\
         [profile_c]\nprovider = \"q\"\nmodel = \"m-c\"\n",
        "b",
    );
    let models = Arc::new(env.models);
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let out = Out::new(
            Arc::new(Twilight::new(token.clone())),
            SharedRedactor::default(),
        );
        let queue = EditQueue::new(out.clone(), Timing::default());
        let db = env.tmp.path().join("bot.db");
        let conn = common::store::open(&db, &[bot::MIGRATIONS]).unwrap();
        let dashboard = Dashboard::new(
            queue,
            conn,
            channel,
            Panel {
                host: "smoke-s10-8".to_owned(),
                help: String::new(),
                backend: Box::new(|| "anvil".to_owned()),
                set_backend: Box::new(|_| false),
                restart: Box::new(|| {}),
                models: Some(models.clone()),
            },
        );
        let client = twilight_http::Client::new(token);
        let read = |expect: &'static str, want: &'static [&'static str]| {
            let (client, dashboard) = (&client, &dashboard);
            async move {
                dashboard.update().await;
                let panel = dashboard.message().expect("panel posted");
                let id = dashboard.backend_message().expect("backend message posted");
                assert!(panel < id, "backend message posts below the panel");
                let panel = client
                    .message(channel, panel)
                    .await
                    .expect("fetch panel")
                    .model()
                    .await
                    .expect("decode panel");
                assert!(
                    select_defaults(&panel.components).is_empty(),
                    "panel holds no select"
                );
                let mut last = String::new();
                // The edit queue flushes asynchronously; poll the read-back briefly.
                for _ in 0..20 {
                    let m = client
                        .message(channel, id)
                        .await
                        .expect("fetch dashboard")
                        .model()
                        .await
                        .expect("decode dashboard");
                    last = m
                        .embeds
                        .first()
                        .and_then(|e| e.description.clone())
                        .unwrap_or_default();
                    let defaults = select_defaults(&m.components);
                    // The embed line does not show effort: wait for both.
                    if last.contains(expect) && defaults == want {
                        println!("dashboard read back: {expect} / select defaults {want:?}");
                        return (panel.id, id);
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                }
                panic!("dashboard never showed {expect} / {want:?}: {last}");
            }
        };
        read("🧮 Model: **p · m-a**", &["anvil", "p", "a"]).await;
        let picked = models.profiles.as_ref().expect("profiles wired");
        picked.set_default(Some("b")).expect("file write");
        let written = profiles::read(&file).expect("reread");
        assert_eq!(written.default_profile.as_deref(), Some("b"));
        assert_eq!(written.providers[0].last_profile.as_deref(), Some("b"));
        read("🧮 Model: **p · m-b**", &["anvil", "p", "b"]).await;
        assert_eq!(picked.set_provider("q").expect("provider pick"), "c");
        read("🧮 Model: **q · m-c**", &["anvil", "q", "c", "__default__"]).await;
        picked.set_effort("c", Some("high")).expect("effort write");
        let written = profiles::read(&file).expect("reread").profiles;
        let c = written.iter().find(|p| p.name == "c").expect("profile c");
        assert_eq!(c.effort.as_deref(), Some("high"));
        read("🧮 Model: **q · m-c**", &["anvil", "q", "c", "high"]).await;
        assert_eq!(picked.set_provider("p").expect("provider pick"), "b");
        let (panel, backend) = read("🧮 Model: **p · m-b**", &["anvil", "p", "b"]).await;
        for message in [backend, panel] {
            out.delete(MessageRef { channel, message })
                .await
                .expect("delete dashboard");
        }
    });
}
