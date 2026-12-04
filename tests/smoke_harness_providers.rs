//! Live smokes S5.4 + S5.5 (docs/smoke-checks.md, docs/harness.md Providers): real turns of the
//! seeded harness profiles through `Backends::run` with the real spawn (this build's
//! `saengharness harness run`), plus the dashboard model line/select of the boot-wired store.
//! - S5.4: `harness:llamacpp` answers from the llama.cpp server at `LLAMACPP_BASE_URL` (env or
//!   `.dev/config.toml` `[llamacpp] base_url`); fails with the reason when none is set.
//! - S5.5: `harness:openai` answers from z.ai GLM (`[provider_zai]` of `.dev/config.toml`,
//!   see [`zai`]; model `GLM-5.3-Flash`); then the dashboard posted
//!   to the test channel (own test, no z.ai needed) shows `🧮 Model: **GLM-5.3-Flash**` with the select default on it,
//!   and after a store write (what the select click does) `GLM-5.3-FlashX`; read back, deleted.
//! - S10.16: the `config.example.toml` default caps (`context_tokens` + `max_output_tokens`) of
//!   `deepseek` and `openai` are accepted by DeepSeek and z.ai: one real turn each answers.
//! - S10.20: profile `cc` (default model + caps) answers `PONG` through an in-process cc-api
//!   (`docs/cc-api.md`) on a loopback port, spending a real Claude subscription turn.
//! - S10.21: a default `harness:deepseek` turn (`deepseek-flash`) lands in `turn_usage` priced
//!   at the `config.example.toml` `[pricing_deepseekflash]` override.
//!
//! Unverified: a real client click on the select (its handler is unit-tested in
//! `crates/bot/tests/dashboard.rs`). Refuses env `DISCORD_CHANNEL_ID` (the hosting bot's).
//! Run: `cargo test --test all smoke_harness_providers:: -- --ignored --nocapture`.

use crate::models_fake;

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use bot::backends::{AccountEnv, Backends, Deps};
use bot::job_phase::JobPhases;
use bot::kill_job::JobProcs;
use bot::lifecycle::{CHANNEL_KEY, TOKEN_KEY};
use bot::model_resolve::Models;
use bot::out::edit_queue::{EditQueue, Timing};
use bot::out::{MessageRef, Out, Twilight, send_job_result};
use bot::runner::run_cli;
use bot::session::SessionStore;
use bot::session::pending::Pending;
use bot::session::rules::Rules;
use bot::watch::Snapshots;
use common::config;
use common::config::keys::{self, StrKey};
use common::redact::SharedRedactor;
use twilight_model::channel::message::Component;
use twilight_model::id::Id;
use twilight_model::id::marker::ChannelMarker;

const CID: u64 = 5405;
const PROMPT: &str = "Reply with the single word PONG and nothing else. Do not use tools.";

struct NoAccounts;

impl AccountEnv for NoAccounts {
    fn env_for(&self, _dir: &str) -> Vec<(String, String)> {
        Vec::new()
    }
    fn account_label(&self, _dir: &str) -> String {
        String::new()
    }
}

type Spawned = Arc<Mutex<Vec<Vec<String>>>>;

struct Rig {
    backends: Backends,
    models: Arc<Models>,
    spawned: Spawned,
    dev: config::Settings,
    tmp: tempfile::TempDir,
    _models_tmp: crate::scratch::Scratch,
}

fn dev_file() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(".dev")
        .join("config.toml")
}

pub(crate) fn dev_settings() -> config::Settings {
    config::load(&dev_file(), |_| None).expect(".dev/config.toml: the owner copies it")
}

/// Model the z.ai smokes run.
pub(crate) const ZAI_MODEL: &str = "GLM-5.3-Flash";

/// `[provider_zai]` of `.dev/config.toml` (base url, api key): first the same boot steps the
/// test bot runs (`seed`, then `migrate_flat`, which moves the retired `[harness]` z.ai keys
/// there), so an unmigrated `.dev` works. Values are never printed.
pub(crate) fn zai() -> (String, String) {
    let file = dev_file();
    let dev = dev_settings();
    bot::profiles::seed(&file, &dev).unwrap();
    bot::profiles::migrate_flat(&file).unwrap();
    let catalog = config::profiles::read(&file).unwrap();
    let provider = catalog
        .providers
        .into_iter()
        .find(|p| p.name == bot::profiles::ZAI)
        .expect("[provider_zai] missing in .dev/config.toml");
    assert!(
        !provider.base_url.trim().is_empty() && !provider.api_key.trim().is_empty(),
        "[provider_zai] base_url / api_key empty in .dev/config.toml"
    );
    (provider.base_url, provider.api_key)
}

/// Writes profile `openai` (z.ai, [`ZAI_MODEL`]) into a smoke's temp `config_file`; the name
/// stays `openai` so the smokes' `harness:openai` turns keep working.
pub(crate) fn add_zai(config_file: &Path) {
    let (url, key) = zai();
    bot::profiles::add(config_file, "openai", &url, &key, ZAI_MODEL, None).unwrap();
}

/// Env first, then `.dev/config.toml`; the value is never printed. DeepSeek lives in its
/// `[provider_*]` section, not a flat key ([`crate::dev_keys`]).
fn secret(dev: &config::Settings, key: StrKey) -> String {
    if key.name == crate::dev_keys::DEEPSEEK.name {
        return crate::dev_keys::deepseek_key();
    }
    std::env::var(key.name)
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| dev.str(key))
}

/// `pass` = keys copied from env / `.dev` (presence asserted), `extra` = fixed settings.
fn rig(pass: &[StrKey], extra: &[(&str, &str)]) -> Rig {
    let dev = dev_settings();
    let tmp = tempfile::tempdir().unwrap();
    let mut map: HashMap<String, String> = HashMap::new();
    for key in pass {
        let value = secret(&dev, *key);
        assert!(
            !value.trim().is_empty(),
            "{key} missing in env and .dev/config.toml"
        );
        map.insert(key.to_string(), value);
    }
    // These smokes check a profile's direct turn (`--agent base3`): pin the orchestrator switch
    // off, since it defaults to on (O.M7d); an `extra` entry overrides it.
    map.insert(keys::ORCHESTRATOR_ENABLED.name.to_string(), "false".into());
    map.extend(extra.iter().map(|(k, v)| (k.to_string(), v.to_string())));
    let deepseek = map.get(crate::dev_keys::DEEPSEEK.name).cloned();
    let settings = config::load(&tmp.path().join("config.toml"), move |k| {
        map.get(k).cloned()
    })
    .unwrap();
    // M10.4b: turns run a profile; seed it from the old keys like boot does (boot always has
    // a config.toml; the temp dir has none yet). Seed reads the flat key from the file only.
    match &deepseek {
        Some(key) => crate::dev_keys::write_flat(settings.config_file(), key),
        None => std::fs::write(settings.config_file(), "").unwrap(),
    }
    bot::profiles::seed(settings.config_file(), &settings).unwrap();
    let db_path = tmp.path().join("bot.db");
    let db = || common::store::open(&db_path, &[bot::MIGRATIONS]).unwrap();
    let sessions = Arc::new(SessionStore::new(tmp.path(), "anvil", db()));
    // The boot wiring's profile resolver over the seeded config (M10.4e: no model store).
    let e = models_fake::blank();
    let models = Arc::new(Models {
        profiles: Some(bot::profiles::Profiles::new(settings.config_file(), "")),
        ..e.models
    });
    let spawned: Spawned = Arc::default();
    let log = spawned.clone();
    let backends = Backends::new(Deps {
        settings: Arc::new(settings),
        sessions,
        models: models.clone(),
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
            log.lock().unwrap().push(spec.args.clone());
            run_cli(spec, procs, hooks)
        }),
        memory: None,
        inject: None,
        feed: None,
    });
    Rig {
        backends,
        models,
        spawned,
        dev,
        tmp,
        _models_tmp: e.tmp,
    }
}

impl Rig {
    fn turn(&self, backend: &str, job: &str) -> String {
        let started = Instant::now();
        let reply = self.backends.run(backend, PROMPT, CID, job);
        println!(
            "--- {job} ({:.1} s): {reply}",
            started.elapsed().as_secs_f64()
        );
        assert!(
            !reply.starts_with('⚠') && !reply.starts_with('❌'),
            "{reply}"
        );
        assert!(reply.to_uppercase().contains("PONG"), "{reply}");
        reply
    }
    fn args(&self) -> Vec<String> {
        self.spawned
            .lock()
            .unwrap()
            .last()
            .cloned()
            .expect("spawned")
    }
}

fn after<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    let at = args.iter().position(|a| a == flag)?;
    args.get(at + 1).map(String::as_str)
}

pub(crate) fn test_channel(dev: &config::Settings) -> (String, Id<ChannelMarker>) {
    let token = dev.str(TOKEN_KEY);
    assert!(!token.is_empty(), "{TOKEN_KEY} missing in .dev/config.toml");
    let channel = dev.str(CHANNEL_KEY);
    assert!(
        channel.trim() != std::env::var(CHANNEL_KEY.name).unwrap_or_default().trim(),
        "{CHANNEL_KEY} in .dev is the hosting bot's channel; set the test channel"
    );
    let channel = Id::new(
        channel
            .trim()
            .parse()
            .expect("test channel id is not a number"),
    );
    (token, channel)
}

/// Posts `text` to the test channel, reads it back, deletes it; asserts a lossless round trip.
fn post_to_discord(dev: &config::Settings, text: &str) {
    let (token, channel) = test_channel(dev);
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (delivery, read) = rt.block_on(async {
        let out = Out::new(
            Arc::new(Twilight::new(token.clone())),
            SharedRedactor::default(),
        );
        let queue = EditQueue::new(out.clone(), Timing::default());
        let delivery = send_job_result(&queue, channel, text, None, None, None).await;
        let client = twilight_http::Client::new(token);
        let mut read = Vec::new();
        for id in &delivery.ids {
            let message = client.message(channel, *id).await.expect("fetch reply");
            read.push(message.model().await.expect("decode reply").content);
        }
        for &message in &delivery.ids {
            out.delete(MessageRef { channel, message })
                .await
                .expect("delete reply");
        }
        (delivery, read)
    });
    println!("posted {} chunk(s), read back {read:?}", delivery.ids.len());
    assert!(
        delivery.error.is_none() && !delivery.ids.is_empty(),
        "{:?}",
        delivery.error
    );
    assert_eq!(read, delivery.chunks);
}

/// The select's default option values of a read-back message.
pub(crate) fn select_defaults(components: &[Component]) -> Vec<String> {
    components
        .iter()
        .flat_map(|c| match c {
            Component::ActionRow(row) => row.components.clone(),
            _ => Vec::new(),
        })
        .filter_map(|c| match c {
            Component::SelectMenu(menu) => menu.options,
            _ => None,
        })
        .flatten()
        .filter(|o| o.default)
        .map(|o| o.value)
        .collect()
}

#[test]
#[ignore = "live: real llama.cpp server + Discord test channel; run with --ignored"]
fn the_llamacpp_profile_answers_from_the_llamacpp_server() {
    let r = rig(&[keys::LLAMACPP_BASE_URL], &[]);
    let reply = r.turn("anvil:llamacpp", "smoke-s5-4");
    let args = r.args();
    println!("spawned: {args:?}");
    assert_eq!(after(&args, "--agent"), Some("base3"));
    assert_eq!(
        after(&args, "--model"),
        Some("default"),
        "llama serves one model"
    );
    post_to_discord(&r.dev, &reply);
}

#[test]
#[ignore = "live: real z.ai GLM turn + Discord test channel; run with --ignored"]
fn the_openai_profile_answers_from_zai_glm() {
    let r = rig(&[], &[]);
    add_zai(&r.tmp.path().join("config.toml"));
    let reply = r.turn("anvil:openai", "smoke-s5-5");
    let args = r.args();
    println!("spawned: {args:?}");
    assert_eq!(after(&args, "--agent"), Some("base3"));
    assert_eq!(after(&args, "--model"), Some("GLM-5.3-Flash"));
    post_to_discord(&r.dev, &reply);
}

/// The `config.example.toml` caps (`context_tokens`, `max_output_tokens`) of `name`, written
/// into the temp profile; returns them.
fn default_caps(config_file: &Path, name: &str) -> (u64, u64) {
    default_caps_from(config_file, name, name)
}

/// [`default_caps`] of example profile `from`, written into temp profile `name`.
fn default_caps_from(config_file: &Path, name: &str, from: &str) -> (u64, u64) {
    let defaults = config::profiles::defaults().unwrap();
    let p = defaults
        .profiles
        .iter()
        .find(|p| p.name == from)
        .unwrap_or_else(|| panic!("no [profile_{from}] in config.example.toml"));
    let caps = (p.context_tokens.unwrap(), p.max_output_tokens.unwrap());
    let section = format!("profile_{name}");
    for (key, n) in [("context_tokens", caps.0), ("max_output_tokens", caps.1)] {
        config::write::set(config_file, Some(&section), key, n as i64).unwrap();
    }
    caps
}

#[test]
#[ignore = "live: real DeepSeek + z.ai GLM turns; run with --ignored"]
fn the_default_output_caps_are_accepted_by_deepseek_and_zai() {
    let r = rig(&[crate::dev_keys::DEEPSEEK], &[]);
    let file = r.tmp.path().join("config.toml");
    add_zai(&file);
    // The temp z.ai profile is `openai`; its example caps are `glm53flash`'s (renamed default).
    for (name, from, job) in [
        (
            bot::profiles::DEEPSEEK,
            bot::profiles::DEEPSEEK,
            "smoke-s10-14-deepseek",
        ),
        ("openai", bot::profiles::GLM53FLASH, "smoke-s10-14-openai"),
    ] {
        let (context, output) = default_caps_from(&file, name, from);
        println!("{name}: context_tokens {context}, max_output_tokens {output}");
        r.turn(&format!("anvil:{name}"), job);
    }
}

#[test]
#[ignore = "live: real DeepSeek turn; run with --ignored"]
fn the_default_deepseek_turn_is_priced_from_the_example_overrides() {
    use bot::turn_usage::Ledger;
    use common::config::pricing;
    use common::usage::cost::cost_usd;

    let mut r = rig(&[crate::dev_keys::DEEPSEEK], &[]);
    let db = common::store::open(&r.tmp.path().join("usage.db"), &[bot::MIGRATIONS]).unwrap();
    let ledger = Arc::new(Ledger::new(db, pricing::defaults().unwrap()));
    r.backends = r.backends.with_ledger(ledger.clone());
    r.turn("anvil:deepseek", "smoke-s10-21-deepseek");
    let rows = ledger.rows(0);
    let row = rows.last().expect("turn_usage row");
    println!(
        "row: model {:?}, {:?}, cost {:?}",
        row.model, row.tokens, row.cost_usd
    );
    assert_eq!(row.model.as_deref(), Some("deepseek-flash"));
    assert!(row.tokens.output > 0, "{:?}", row.tokens);
    let price = pricing::defaults()
        .unwrap()
        .price("deepseek-flash")
        .unwrap();
    assert_eq!((price.input, price.output), (0.15e-6, 0.6e-6));
    assert_eq!(row.cost_usd, Some(cost_usd(&row.tokens, &price)));
}

#[test]
#[ignore = "live: real Claude subscription turn through cc-api; run with --ignored"]
fn the_cc_profile_answers_ping_through_cc_api() {
    use bot::cc_api::{self, Api};

    use crate::smoke_cc_api::{FixedDir, live_account_dir};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    listener.set_nonblocking(true).unwrap();
    let dir = live_account_dir();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async move {
            let api = Api::new(Arc::new(FixedDir(dir)), port, reqwest::Client::new());
            let listener = tokio::net::TcpListener::from_std(listener).unwrap();
            // silent-ok: serves until the test process exits
            let _ = axum::serve(listener, cc_api::routes(Arc::new(api))).await;
        });
    });
    let r = rig(&[], &[]);
    let file = r.tmp.path().join("config.toml");
    let defaults = config::profiles::defaults().unwrap();
    let model = &defaults
        .profiles
        .iter()
        .find(|p| p.name == "cc")
        .unwrap()
        .model;
    let url = format!("http://127.0.0.1:{port}/v1");
    bot::profiles::add(&file, "cc", &url, "unused", model, None).unwrap();
    let (context, output) = default_caps(&file, "cc");
    println!("cc: {model}, context_tokens {context}, max_output_tokens {output}");
    r.turn("anvil:cc", "smoke-s10-20-cc");
    // S10.26: a cc profile with no `max_output_tokens` sends the harness fallback 131072;
    // cc-api clamps it to Claude's 128000 instead of drawing a 400.
    let unset = config::write::Change::Unset("profile_cc".into(), "max_output_tokens".into());
    config::write::apply(&file, &[unset]).unwrap();
    println!("cc: max_output_tokens unset (harness fallback 131072)");
    r.turn("anvil:cc", "smoke-s10-26-cc-uncapped");
}

/// Records the thread each cc-api request names; bills the live account.
struct SeenThreads(String, std::sync::Mutex<Vec<Option<u64>>>);

impl bot::cc_api::AccountDir for SeenThreads {
    fn dir(&self, thread: Option<u64>) -> Result<String, bot::cc_api::Refusal> {
        self.1.lock().unwrap().push(thread);
        Ok(self.0.clone())
    }
}

/// S10.25 (2026-10-27 incident): the pre-open ping of a harness `cc` thread runs on the parent
/// channel and must reach the cc-api with no thread key (bills `effective_dir`), never as the
/// parent channel's own pinned account.
#[test]
#[ignore = "live: real Claude subscription turn through cc-api; run with --ignored"]
fn the_cc_pre_open_ping_bills_the_new_thread_account() {
    use bot::cc_api::{self, Api};

    use crate::smoke_cc_api::live_account_dir;

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    listener.set_nonblocking(true).unwrap();
    let seen = Arc::new(SeenThreads(live_account_dir(), Default::default()));
    let accounts = seen.clone();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async move {
            let api = Api::new(accounts, port, reqwest::Client::new());
            let listener = tokio::net::TcpListener::from_std(listener).unwrap();
            // silent-ok: serves until the test process exits
            let _ = axum::serve(listener, cc_api::routes(Arc::new(api))).await;
        });
    });
    let r = rig(&[], &[]);
    let file = r.tmp.path().join("config.toml");
    let bot_url = format!("http://127.0.0.1:{port}");
    // The shipped `cc` profile's model (its default output cap fits it), as S10.20.
    let defaults = config::profiles::defaults().unwrap();
    let model = &defaults
        .profiles
        .iter()
        .find(|p| p.name == "cc")
        .unwrap()
        .model;
    bot::profiles::add(&file, "cc", &format!("{bot_url}/v1"), "", model, None).unwrap();
    // The shipped caps (`max_output_tokens` 128000); without them the 131072 guard default is a 400.
    default_caps(&file, "cc");
    let backends = r.backends.with_bot_url(&bot_url);
    let started = Instant::now();
    let reply = backends.ping_new_thread("anvil:cc", CID);
    let threads = seen.1.lock().unwrap().clone();
    println!(
        "--- ping ({:.1} s): {reply}\ncc-api threads: {threads:?}",
        started.elapsed().as_secs_f64()
    );
    assert!(!threads.is_empty(), "the ping reached the cc-api");
    assert!(threads.iter().all(Option::is_none), "{threads:?}");
    assert!(!bot::kill_job::is_error_result(&reply), "{reply}");
}

#[test]
#[ignore = "live: real z.ai GLM turn + Discord test channel; run with --ignored"]
fn the_resolver_names_the_model_the_turn_ran() {
    let r = rig(&[], &[]);
    add_zai(&r.tmp.path().join("config.toml"));
    // A stale `!model` file: the turn ignores it, so the resolver (badge, peak gate) must too.
    r.models.threads.set_thread_model(CID, Some("stale-model"));
    let pick = r.models.resolve("anvil:openai", CID, false, None);
    let reply = r.turn("anvil:openai", "smoke-s5-9");
    let ran = after(&r.args(), "--model").map(str::to_owned);
    println!("resolved {:?} ({}), ran {ran:?}", pick.model, pick.source);
    assert_eq!(pick.model, ran);
    assert_eq!(ran.as_deref(), Some("GLM-5.3-Flash"));
    post_to_discord(
        &r.dev,
        &format!("🧮 {} · {reply}", pick.model.unwrap_or_default()),
    );
}
