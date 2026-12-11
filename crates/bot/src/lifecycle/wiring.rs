//! Boot wiring: the real job consumer and `!command` handlers, built once ([`build`]) and handed
//! to [`super::run_with`]. docs/lifecycle.md "Wiring".

use common::config::keys;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock, Weak};

use common::config::Settings;
use common::store;
use memory::curated::CuratedSettings;

use super::Wiring;
use crate::agy::profile::DbStore;
use crate::backends::{self, Backends, Deps, SESSION_ID_FILE, Spawn};
use crate::balance::Balance;
use crate::claude::account::{
    AccountHooks, AccountSettings, Accounts, run_guard_loop, spawn_claude_login,
};
use crate::claude::profile::{BootDefaults, ProfileStore};
use crate::claude::usage::dashboard::{self, UsageDashboard};
use crate::claude::usage::{
    self, LiveWarmup, UsageFetcher, UsageHttp, WarmupSettings, run_warmup_loop,
};
use crate::dispatch::commands::{Commands, UsageBoard};
use crate::memory_feed::{self, Feed};
use crate::memory_ui::MemoryUi;
use crate::model_resolve::{AGY, Backend, Models};
use crate::session::{self, rules::Rules};

/// `Ok` as `Some`; an `Err` logs WARN `$msg` and leaves the feature off (`None`): an optional
/// store never costs the boot.
macro_rules! or_off {
    ($result:expr, $msg:literal) => {
        match $result {
            Ok(value) => Some(value),
            Err(error) => {
                tracing::warn!(%error, $msg);
                None
            }
        }
    };
}

/// What [`build`] reads; production fills it from `Settings` + `Paths` in `main`.
pub struct Env {
    pub settings: Arc<Settings>,
    /// `Paths::db` (bot.db).
    pub db: PathBuf,
    /// `Paths::data_dir` (sessions/, rules).
    pub data_dir: PathBuf,
    pub ctx_db: PathBuf,
    /// This exe.
    pub exe: PathBuf,
    /// The user's home.
    pub home: PathBuf,
    /// Usage endpoint client (production: `usage::ReqwestUsageHttp`).
    pub http: Arc<dyn UsageHttp>,
    /// CLI spawn (production: `backends::real_spawn`).
    pub spawn: Arc<Spawn>,
}

impl Env {
    /// Boot's env: this exe, `USERPROFILE`/`HOME`, the reqwest usage client on `rt`, the real
    /// CLI spawn.
    pub fn production(
        settings: Arc<Settings>,
        paths: &common::paths::Paths,
        rt: tokio::runtime::Handle,
    ) -> Self {
        // `home_dir`: `USERPROFILE` on Windows, `HOME` elsewhere.
        let home = match std::env::home_dir() {
            Some(home) => home,
            None => {
                tracing::warn!(reason = "no home dir", "boot: home dir empty");
                PathBuf::new()
            }
        };
        let exe = match std::env::current_exe() {
            Ok(exe) => exe,
            Err(error) => {
                tracing::warn!(%error, reason = "exe path unknown", "boot: exe path empty");
                PathBuf::new()
            }
        };
        Self {
            settings,
            db: paths.db.clone(),
            data_dir: paths.data_dir.clone(),
            ctx_db: paths.ctx_db.clone(),
            exe,
            home,
            http: Arc::new(usage::ReqwestUsageHttp {
                client: reqwest::Client::new(),
                rt,
                deadline: usage::HTTP_DEADLINE,
            }),
            spawn: backends::real_spawn(),
        }
    }
}

/// Builds accounts, rules, the usage fetcher and the two loops now; models, `Backends` and
/// `Commands` once the bot hands over its `Shared` state.
pub fn build(env: Env) -> Result<Wiring, super::BootError> {
    let Env {
        settings,
        db,
        data_dir,
        ctx_db,
        exe,
        home,
        http,
        spawn,
    } = env;
    let open = || store::open(&db, &[crate::MIGRATIONS]);
    if let Err(e) = crate::i18n::load(&open()?, &settings.str(keys::UI_LANG)) {
        tracing::warn!(error = %e, "i18n: stored pick unreadable; th");
    }
    let balance_http = http.clone();
    let fetcher = Arc::new(UsageFetcher::new(http, open()?, UsageFetcher::monotonic()));
    let turn_fetcher = fetcher.clone();
    let sessions_dir = session::sessions_dir(&data_dir);
    // The profile store needs the accounts and the accounts' summary hook needs the profile.
    let profile_slot: Arc<OnceLock<Weak<ProfileStore>>> = Arc::default();
    let summary_slot = profile_slot.clone();
    let session_dir = sessions_dir.clone();
    // The probe pings through the accounts it is a hook of.
    let accounts_slot: Arc<OnceLock<Weak<Accounts>>> = Arc::default();
    let probe_slot = accounts_slot.clone();
    let probe_inputs = backends::program_inputs(&settings, exe.parent(), Some(&home));
    let login_inputs = probe_inputs.clone();
    let sid_dir = session_dir.clone();
    let hooks = AccountHooks {
        payload: usage::payload_hook(fetcher.clone()),
        session_id: Arc::new(move |cid| {
            let file = sid_dir.join(cid.to_string()).join(SESSION_ID_FILE);
            // silent-ok: no file means the thread has no session yet
            let text = std::fs::read_to_string(file).ok()?;
            Some(text.trim().to_owned()).filter(|s| !s.is_empty())
        }),
        clear_session: Arc::new(move |cid| {
            let file = session_dir.join(cid.to_string()).join(SESSION_ID_FILE);
            if let Err(e) = std::fs::remove_file(&file)
                && e.kind() != std::io::ErrorKind::NotFound
            {
                tracing::warn!(
                    channel = %cid,
                    path = %file.display(),
                    error = %e,
                    "claude-account: session id not cleared"
                );
            }
        }),
        profile_summary: Arc::new(move |dir| {
            summary_slot
                .get()
                .and_then(Weak::upgrade)
                .map(|p| p.claude_profile_summary(Some(dir)))
                // silent-ok: owner dropped means no profile summary; empty string is the display default
                .unwrap_or_default()
        }),
        probe: Arc::new(move |dir| {
            probe_slot
                .get()
                .and_then(Weak::upgrade)
                .map_or((true, String::new()), |acc| {
                    usage::trigger_warmup(&acc, &probe_inputs, dir)
                })
        }),
        login: Arc::new(move |env, cwd| spawn_claude_login(&login_inputs, env, cwd)),
    };
    let accounts = Arc::new(Accounts::new(
        home.clone(),
        AccountSettings::from_settings(&settings),
        open()?,
        hooks,
    ));
    // silent-ok: OnceLock::set only fails when already set; boot wires each slot once
    let _ = accounts_slot.set(Arc::downgrade(&accounts));
    // The bot's own channel and synthetic ids own no thread: their old pins shadow the dashboard.
    accounts.drop_stale_pins(
        super::snowflake::<twilight_model::id::marker::ChannelMarker>(
            &settings.str(super::CHANNEL_KEY),
        )
        .map(|id| id.get()),
    );
    let profile = Arc::new(ProfileStore::new(
        &sessions_dir,
        BootDefaults::from_settings(&settings),
        accounts.clone(),
    ));
    // silent-ok: OnceLock::set only fails when already set; boot wires each slot once
    let _ = profile_slot.set(Arc::downgrade(&profile));
    let rules = Arc::new(
        Rules::new(
            data_dir.clone(),
            home.clone(),
            session::rules::global_rules_sync(&settings),
            session::rules::BACKEND_RULES,
            session::rules::EVAL_RULES,
        )
        .with_sub_agent(session::rules::SUB_AGENT_RULES)
        .with_line(crate::craft::rule_line(&settings)),
    );
    let agy_store = Arc::new(DbStore::new(open()?));
    let grok_store = Arc::new(crate::grok::profile::DbStore::new(
        open()?,
        &settings.str(keys::GROK_EFFORT),
    ));
    let grok_env_default = settings.str(keys::GROK_MODEL).trim().to_owned();
    let codex_store = Arc::new(crate::codex::profile::DbStore::new(
        open()?,
        &settings.str(keys::CODEX_EFFORT),
    ));
    let codex_env_default = settings.str(keys::CODEX_MODEL).trim().to_owned();
    // A bad `[pricing_*]` section never costs the boot: turns are priced from the embedded table.
    let prices = or_off!(
        common::config::pricing::read(settings.config_file()),
        "turn-usage: price overrides ignored"
    )
    // silent-ok: warned above; the default map falls back to the embedded table
    .unwrap_or_default();
    let ledger = Arc::new(crate::turn_usage::Ledger::new(open()?, prices));
    let tokens_ledger = ledger.clone();
    // `!usagedash`: the dashboard core exists only with its channel set.
    let usage_channel = super::snowflake::<twilight_model::id::marker::ChannelMarker>(
        &settings.str(crate::usage_board::CHANNEL_KEY),
    )
    .map(|id| id.get());
    let usage_dash = usage_channel.map(|_| {
        let (fetcher, accounts) = (fetcher.clone(), accounts.clone());
        std::sync::Mutex::new(
            UsageDashboard::new(
                Box::new(move |force| {
                    dashboard::fetch_usage(&fetcher, &accounts.effective_dir(), force)
                }),
                dashboard::wall_clock(),
            )
            .with_ledger(ledger.clone()),
        )
    });
    let usage_board = Arc::new(UsageBoard {
        fetcher: fetcher.clone(),
        dash: usage_dash,
        conn: common::store::Db::new(open()?),
        channel: usage_channel,
    });
    let usage_out: Arc<OnceLock<crate::out::Out>> = Arc::default();
    let usage_out_for_commands = usage_out.clone();
    let warmup = WarmupSettings::from_settings(&settings);
    let live_warmup = Arc::new(LiveWarmup {
        accounts: accounts.clone(),
        fetcher,
        inputs: backends::program_inputs(&settings, exe.parent(), Some(&home)),
        window: warmup.window.clone(),
        clock: UsageFetcher::monotonic(),
    });
    let guard_accounts = accounts.clone();
    // ponytail: the dashboard panel shows no account yet, so a guard switch only logs.
    let guard = async move { run_guard_loop(guard_accounts, || async {}).await };
    let prune = crate::claude::account::run_prune_loop(accounts.clone());
    let warm = async move { run_warmup_loop(warmup.enabled, warmup.interval, live_warmup).await };

    let models_slot: Arc<OnceLock<Arc<Models>>> = Arc::default();
    let models_for_commands = models_slot.clone();
    let accounts_for_commands = accounts.clone();
    let balance = Arc::new(Balance::from_config(
        balance_http,
        settings.config_file().to_path_buf(),
        UsageFetcher::monotonic(),
    ));
    // One curated-memory handle: the job hooks and `!memory` share its turn state.
    let memory = Arc::new(MemoryUi::open(
        &db,
        CuratedSettings::from_settings(&settings),
    )?);
    let memory_for_commands = memory.clone();
    // Memory injection never costs the boot: a db it cannot open means no injection.
    let inject = or_off!(
        crate::memory_inject::MemoryInject::open(&db, settings.clone()),
        "memory-inject: disabled"
    )
    .map(Arc::new);
    let (feed, feed_loops) = open_feed(&settings, &db, &data_dir);
    let gates = Arc::new(crate::gate::GateStore::new(open()?));
    let skills = Arc::new(
        crate::skills::Skills::new(Some(data_dir.join("skills")), open()?)
            .with_embedded_dir(data_dir.join("skills-embedded")),
    );
    // Harness turns list `<data>/skills-embedded` (docs/skills.md#harness-listing): fill it now.
    crate::skills::extract_all(&data_dir.join("skills-embedded"));
    // Learning never costs the boot: a db it cannot open means no drafts, no `!learn`.
    let learning_db = or_off!(
        store::open(&db, &[memory::MIGRATIONS, crate::MIGRATIONS]),
        "learning: disabled"
    );
    let skills_for_learning = skills.clone();
    let learning_dir = data_dir.join("skills");
    let budget = Arc::new(crate::budget::Budget::from_settings(open()?, &settings));
    budget.attach(&gates);
    crate::orchestrator::attach(&gates);
    // Preferences never cost the boot: a db it cannot open means markers stay in the reply.
    let preferences = or_off!(
        crate::preference::Preferences::open(&db),
        "preference: disabled"
    )
    .map(Arc::new);
    // Same for goals: no store = no goal block, markers stay in the reply.
    let goals = or_off!(
        crate::goal::Goals::open_with(&db, &settings),
        "goal: disabled"
    )
    .map(Arc::new);
    let goals_for_commands = goals.clone();
    let browser_for_commands = crate::dispatch::commands::browser_inputs(&settings);
    // `[browser] bsk_daemon`: the bot keeps the bsk daemon running (docs/browser.md#install).
    let bsk_daemon = settings
        .bool(keys::BROWSER_BSK_DAEMON)
        .then(|| crate::bsk_setup::Daemon::new(&browser_for_commands.bsk_path));
    let bsk_for_commands = Arc::new(crate::bsk_setup::Setup {
        pin: common::browser_status::pin_for_this_os(),
        moli_pin: common::browser_status::moli_pin_for_this_os(),
        inputs: browser_for_commands.clone(),
        http: reqwest::Client::new(),
        daemon: bsk_daemon.clone(),
    });
    let forget_places = crate::forget::Places::under(&data_dir, &db, &ctx_db, &home);
    // Blank `AGY_MODEL` = no `--model`: agy's own settings.json decides. A
    // hardcoded label went stale when agy dropped the model (L3, 2026-10-22).
    let env_default = settings.str(keys::AGY_MODEL).trim().to_owned();
    // Post-turn sloppy scan + verify gate (`SAENGHARNESS_VERIFY*`); `verify_green` lives in bot.db.
    let post_check = Arc::new(crate::post_turn::PostTurn::new(&settings, db.clone()));
    let mut loops: Vec<super::BootLoop> = vec![Box::pin(guard), Box::pin(prune), Box::pin(warm)];
    // A turn that would start on Moli with none installed: install the pin once at boot
    // (docs/browser.md#moli-auto-install).
    let moli_setup = bsk_for_commands.clone();
    loops.push(Box::pin(async move {
        moli_setup.install_moli_if_missing().await;
    }));
    if let Some(daemon) = bsk_daemon {
        loops.push(Box::pin(crate::bsk_setup::supervise(daemon)));
    }
    // The memory API serves the memory MCP server and the read gate; down = both inert.
    // Kanban (`docs/kanban.md`): its routes share the memory API socket; the commands closure
    // builds the runner, the loop waits for it. A store that cannot open leaves kanban off.
    let kanban_config = crate::kanban::Config::from_settings(&settings);
    let kanban_store = or_off!(crate::kanban::Kanban::open(&db), "kanban: disabled").map(Arc::new);
    let kanban_hooks: Arc<OnceLock<Arc<dyn crate::kanban_api::Hooks>>> = Arc::default();
    let kanban_slot: Arc<OnceLock<Arc<crate::kanban_runner::Runner>>> = Arc::default();
    let kanban_port = Arc::new(OnceLock::<u16>::new());
    let kanban_main = super::snowflake(&settings.str(super::CHANNEL_KEY));
    let kanban_backend =
        crate::thread_naming::backend_from_label(&settings.str(super::BACKEND_KEY))
            .unwrap_or(super::DEFAULT_BACKEND);
    // Lounge + scheduled tasks (`docs/lounge.md`): same socket and guard; the scheduler loop
    // waits for its host (the job queue) from the commands closure.
    let lounge_store = or_off!(crate::lounge::Lounge::open(&db), "lounge: disabled").map(Arc::new);
    let scheduler_host: Arc<OnceLock<Arc<dyn crate::scheduler::Host>>> = Arc::default();
    // `/work` Taskboard (`docs/work-board.md#http`): same socket and guard; the commands
    // closure builds `BoardSync` and fills this slot, the routes answer 503 until then.
    let work_board: Arc<OnceLock<Arc<crate::work::board_sync::BoardSync>>> = Arc::default();
    let work_board_for_commands = work_board.clone();
    // Claude Code provider API (`docs/cc-api.md`): OpenAI-compatible routes on the same socket,
    // backed by the calling thread's pinned Claude account (`Accounts::thread_dir`). Off unless `SAENGHARNESS_CLAUDE_CODE_API`.
    let cc_api_config = crate::cc_api::Config::from_settings(&settings);
    let cc_api_account: Arc<dyn crate::cc_api::AccountDir> = accounts.clone();
    let cc_api_usage = turn_fetcher.clone();
    let claude_api_config = crate::claude_api::Config::from_settings(&settings);
    // grok-api (`docs/grok.md`): the Grok CLI login behind `/grok/v1/*` on the same socket.
    let grok_api_config = crate::grok_api::Config::from_settings(&settings);
    // ge-web (`docs/ge-web.md`): the signed-in Gemini Enterprise tab of the bot's Chrome behind `/ge/v1/*`.
    let ge_web_config = crate::ge_web::route::Config::from_settings(&settings);
    let ge_web_profile = match settings.str(keys::BROWSER_PROFILE_DIR).trim() {
        "" => data_dir.join("browser-profile"),
        dir => PathBuf::from(dir),
    };
    let ge_web_chrome_path = settings.str(keys::BROWSER_CHROME_PATH);
    // chatgpt-api (`docs/chatgpt.md`): the Codex CLI's ChatGPT login behind `/chatgpt/v1/*`.
    let chatgpt_api_config = crate::chatgpt_api::Config::from_settings(&settings);
    // opencode-api (`docs/opencode-api.md`): the OpenCode Go gateway is itself OpenAI-compatible,
    // so `/opencode/v1/*` forwards the body unchanged with that provider's key and identity.
    let opencode_api_config = crate::opencode_api::Config::from_settings(&settings);
    let opencode_api_provider = common::config::profiles::read(settings.config_file())
        .ok() // silent-ok: an unreadable catalog only leaves the route answering "api_key is empty"
        .and_then(|catalog| {
            catalog
                .providers
                .into_iter()
                .find(|provider| provider.name == crate::opencode_api::PROVIDER)
        });
    // Kept processes (docs/designs/agy-usage.md Part 2): routes on the same socket, a 60 s TTL
    // sweep loop, `stop_all` at shutdown (`lifecycle::run_with`).
    let keep_enabled = settings.bool(keys::KEEP_ENABLED);
    let keeper = Arc::new(crate::keeper::Keeper::new(
        data_dir.clone(),
        crate::keeper::api::limits_from(&settings),
    ));
    // `Env::home` is `USERPROFILE`/`HOME` in production; empty = both unset.
    // A web port that does not bind stops the boot (`BootError::Port`, logged ERROR by main).
    let server = crate::memory_api::start_with(&settings, &db, |port| {
        // silent-ok: OnceLock::set only fails when already set; start_with calls it once
        let _ = kanban_port.set(port);
        let kanban = match &kanban_store {
            Some(store) => crate::kanban_api::routes(Arc::new(crate::kanban_api::KanbanApi {
                store: store.clone(),
                config: kanban_config.clone(),
                port,
                data_dir: data_dir.clone(),
                models: models_slot.clone(),
                hooks: kanban_hooks.clone(),
            })),
            None => axum::Router::new(),
        };
        let kanban = kanban
            .merge(crate::web_docs::routes(port))
            .merge(crate::work_board_api::routes(Arc::new(
                crate::work_board_api::WorkBoardApi {
                    port,
                    secret: kanban_config.api_secret.clone(),
                    data_dir: data_dir.clone(),
                    board: work_board.clone(),
                },
            )));
        let app = match &lounge_store {
            Some(store) => {
                kanban.merge(crate::lounge::routes(Arc::new(crate::lounge::LoungeApi {
                    store: store.clone(),
                    port,
                    secret: kanban_config.api_secret.clone(),
                })))
            }
            None => kanban,
        };
        let app = match (grok_api_config.enabled, home.as_os_str().is_empty()) {
            (true, false) => {
                let auth = crate::grok_api::auth_path(&home);
                tracing::info!(port, auth = %auth.display(), "grok-api: serving /grok/v1/chat/completions");
                app.merge(crate::grok_api::routes(Arc::new(crate::grok_api::Api::new(
                    port,
                    reqwest::Client::new(),
                    auth,
                    &grok_api_config.client_version,
                ))))
            }
            (true, true) => {
                tracing::warn!(reason = "no home dir", "grok-api: off");
                app
            }
            (false, _) => {
                tracing::info!("grok-api: off");
                app
            }
        };
        let ge_api = ge_web_config.enabled.then(|| {
            Arc::new(crate::ge_web::route::Api::new(
                port,
                ge_web_config.clone(),
                Arc::new(crate::ge_web::route::ProfileAttach(ge_web_profile.clone())),
            ))
        });
        // `!ge login|status` (docs/ge-web.md#owner-commands) read the same Api and profile.
        crate::ge_web::control::install(Arc::new(crate::ge_web::control::Ge {
            api: ge_api.clone(),
            profile: ge_web_profile.clone(),
            config: ge_web_config.clone(),
            chrome_path: ge_web_chrome_path.clone(),
        }));
        let app = if let Some(api) = ge_api {
            tracing::info!(port, profile = %ge_web_profile.display(), "ge-web: serving /ge/v1/chat/completions");
            app.merge(crate::ge_web::route::routes(api))
        } else {
            tracing::info!("ge-web: off");
            app
        };
        let app = match (chatgpt_api_config.enabled, home.as_os_str().is_empty()) {
            (true, false) => {
                let auth = crate::chatgpt_api::auth_path(&home);
                tracing::info!(port, auth = %auth.display(), "chatgpt-api: serving /chatgpt/v1/chat/completions");
                app.merge(crate::chatgpt_api::routes(Arc::new(
                    crate::chatgpt_api::Api::new(
                        port,
                        crate::chatgpt_api::http_client(),
                        auth,
                        &chatgpt_api_config.client_version,
                    ),
                )))
            }
            (true, true) => {
                tracing::warn!(reason = "no home dir", "chatgpt-api: off");
                app
            }
            (false, _) => {
                tracing::info!("chatgpt-api: off");
                app
            }
        };
        let app = match (&opencode_api_config.enabled, &opencode_api_provider) {
            (true, Some(provider)) => {
                tracing::info!(port, "opencode-api: serving /opencode/v1/chat/completions");
                app.merge(crate::opencode_api::routes(Arc::new(
                    crate::opencode_api::Api::new(
                        port,
                        provider.base_url.clone(),
                        provider.api_key.clone(),
                        reqwest::Client::new(),
                    ),
                )))
            }
            (true, None) => {
                tracing::warn!(reason = "no [provider_opencode_go]", "opencode-api: off");
                app
            }
            (false, _) => {
                tracing::info!("opencode-api: off");
                app
            }
        };
        // `/files/{token}`: LAN download links of files over Discord's cap (docs/out.md#file-uploads).
        crate::send_file::install(crate::send_file::Config {
            max_mb: settings.int(keys::SEND_FILE_MAX_MB, 0, 1024) as u64,
            ttl: std::time::Duration::from_secs(
                settings.int(keys::SEND_FILE_LINK_TTL_MIN, 1, 10_080) as u64 * 60,
            ),
            lan_password: !settings.str(crate::lan::PASSWORD_KEY).is_empty(),
            port,
        });
        let app = app.merge(crate::send_file::routes());
        let app = if keep_enabled {
            let service = Arc::new(crate::keeper::api::KeepService::new(
                keeper.clone(),
                port,
                true,
            ));
            crate::keeper::api::install(service.clone());
            app.merge(crate::keeper::api::routes(service))
        } else {
            tracing::info!("keeper: off");
            app
        };
        if !cc_api_config.enabled {
            tracing::info!("cc-api: off");
            return app;
        }
        tracing::info!(port, "cc-api: serving /v1/chat/completions");
        let app = app.merge(crate::cc_api::routes(Arc::new(
            crate::cc_api::Api::new(cc_api_account.clone(), port, reqwest::Client::new())
                .with_usage(cc_api_usage.clone()),
        )));
        if !claude_api_config.enabled {
            tracing::info!("claude-api: off");
            return app;
        }
        tracing::info!(port, "claude-api: serving /claude_api/v1/chat/completions");
        app.merge(crate::claude_api::routes(Arc::new(
            crate::claude_api::Api::new(port, reqwest::Client::new()),
        )))
    })
    .map_err(super::BootError::Port)?;
    loops.extend(server);
    if keep_enabled {
        let keeper = keeper.clone();
        loops.push(Box::pin(async move {
            let mut tick = tokio::time::interval(std::time::Duration::from_secs(60));
            loop {
                tick.tick().await;
                let keeper = keeper.clone();
                let swept =
                    tokio::task::spawn_blocking(move || keeper.sweep(std::time::Instant::now()))
                        .await;
                match swept {
                    Ok(0) => {}
                    Ok(n) => tracing::info!(op = "keep.sweep", stopped = n, "keeper: ttl sweep"),
                    Err(error) => {
                        tracing::error!(op = "keep.sweep", %error, next = "retry in 60 s", "keeper: sweep task failed")
                    }
                }
            }
        }));
    }
    let fast_hours = settings.int(keys::AGY_FAST_UPDATE_HOURS, 0, 24 * 365);
    if settings.bool(keys::AGY_FAST_ENABLED)
        && settings.str(keys::AGY_FAST_DIR).trim().is_empty()
        && fast_hours > 0
    {
        let data_dir = data_dir.clone();
        let node = settings.str(keys::AGY_FAST_NODE).trim().to_string();
        loops.push(Box::pin(async move {
            tokio::time::sleep(std::time::Duration::from_secs(300)).await;
            loop {
                crate::agy::fast_update::run_guarded(crate::agy::fast_update::run_once(
                    data_dir.clone(),
                    node.clone(),
                ))
                .await;
                tokio::time::sleep(std::time::Duration::from_secs(fast_hours as u64 * 3600)).await;
            }
        }));
    }
    let cli_hours = settings.int(keys::CLI_UPDATE_HOURS, 0, 24 * 365) as u64;
    if cli_hours > 0 {
        let cfg = crate::cli_update::Config {
            hours: cli_hours,
            retry_min: settings.int(keys::CLI_UPDATE_RETRY_MIN, 1, 24 * 60) as u64,
            timeout_s: settings.int(keys::CLI_UPDATE_TIMEOUT_S, 10, 3600) as u64,
            first_delay_s: settings.int(keys::CLI_UPDATE_FIRST_DELAY_S, 0, 24 * 3600) as u64,
            clis: settings.list(keys::CLI_UPDATE_CLIS),
        };
        crate::cli_update::set_wait_s(cfg.timeout_s);
        loops.push(Box::pin(crate::cli_update::run_loop(
            cfg,
            Arc::new(crate::cli_update::SystemRunner),
        )));
    }
    if let Some(store) = &lounge_store {
        loops.push(Box::pin(crate::scheduler::run_loop(
            store.clone(),
            scheduler_host.clone(),
        )));
    }
    if kanban_config.enabled && kanban_store.is_some() {
        let slot = kanban_slot.clone();
        loops.push(Box::pin(async move {
            let runner = loop {
                if let Some(runner) = slot.get() {
                    break runner.clone();
                }
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            };
            runner.run_loop().await;
        }));
    } else {
        tracing::info!(enabled = kanban_config.enabled, "kanban: loop off");
    }
    let kanban_dir = data_dir.clone();
    loops.extend(feed_loops);
    if usage_channel.is_some() {
        let (board, accounts) = (usage_board.clone(), accounts.clone());
        let owner = super::snowflake::<twilight_model::id::marker::UserMarker>(
            &settings.str(super::OWNER_KEY),
        )
        .map(|id| id.get());
        let main = super::snowflake(&settings.str(super::CHANNEL_KEY));
        let label = move || Some(accounts.account_label(&accounts.effective_dir()));
        loops.push(Box::pin(crate::usage_board::run_loop(
            board, usage_out, label, owner, main,
        )));
    } else {
        tracing::info!(
            reason = "usage_dashboard_channel_id unset",
            "usage-board: loop off"
        );
    }
    // `!eval`: its own store connection; the host and card are built once the consumer exists.
    let eval_db = open()?;
    let eval_config = crate::prompt_eval::Config::from_settings(&settings, &data_dir);
    let rules_for_eval = rules.clone();
    let rules_for_limit = rules.clone();
    let limit_picker = crate::claude::session_limit::picker_enabled(&settings);
    // `!work`: its own store connection; `Work` is built in the commands closure (it needs the
    // consumer and the queue), the poll loop waits for this slot.
    let work_db = open()?;
    // `!work sync` (docs/work-board.md): the Taskboard store's own connection.
    let board_db = open()?;
    let work_config = crate::work::Config::from_settings(&settings);
    let work_main = settings
        .str(super::CHANNEL_KEY)
        .trim()
        .parse::<u64>()
        // silent-ok: unset channel setting is the normal case; None disables the work channel
        .ok();
    let work_slot: Arc<OnceLock<Arc<crate::work::Work>>> = Arc::default();
    loops.push(Box::pin(crate::work::run_loop(work_slot.clone())));
    let profiles = crate::profiles::Profiles::new(
        settings.config_file(),
        &settings.str(common::config::keys::ANVIL_DEFAULT_PROFILE),
    );
    Ok(Wiring {
        backend: Box::new(move |s| {
            let models = Arc::new(Models {
                threads: s.sessions.clone(),
                claude: profile,
                backends: vec![
                    Backend {
                        key: AGY.to_owned(),
                        env_default,
                        store: agy_store,
                    },
                    Backend {
                        key: crate::model_resolve::GROK.to_owned(),
                        env_default: grok_env_default,
                        store: grok_store,
                    },
                    Backend {
                        key: crate::model_resolve::CODEX.to_owned(),
                        env_default: codex_env_default,
                        store: codex_store,
                    },
                ],
                profiles: Some(profiles),
            });
            // silent-ok: OnceLock::set only fails when already set; boot wires each slot once
            let _ = models_slot.set(models.clone());
            crate::orchestrator::phase::attach(&gates, s.sessions.clone());
            let backends = Backends::new(Deps {
                settings,
                sessions: s.sessions.clone(),
                models,
                accounts,
                rules,
                procs: s.procs.clone(),
                phases: s.phases.clone(),
                snapshots: s.snapshots.clone(),
                pending: s.pending.clone(),
                exe,
                home,
                ctx_db,
                // agy and the MCP child post here (docs/lounge.md); "" = no web API.
                lounge_url: crate::memory_api::endpoint()
                    .map(|e| format!("{}/api/lounge", e.url))
                    // silent-ok: no web API endpoint is a normal case; empty URL means no lounge
                    .unwrap_or_default(),
                spawn,
                memory: Some(memory),
                inject,
                feed,
            });
            let mut backends = backends
                .with_gates(gates.clone())
                .with_preferences(preferences)
                .with_goals(goals)
                .with_post_check(post_check)
                .with_budget(budget)
                .with_ledger(ledger)
                .with_rate_limits(turn_fetcher.clone());
            if let Some(lounge) = lounge_store {
                backends = backends.with_lounge(lounge);
            }
            let mut teacher = None;
            if let Some(conn) = learning_db {
                let t = Arc::new(crate::learning::BackendTeacher::new(s.sessions.clone()));
                let learning = Arc::new(crate::learning::Learning::new(
                    learning_dir,
                    conn,
                    t.clone(),
                ));
                skills_for_learning.set_learning(learning.clone());
                backends = backends
                    .with_learning(learning)
                    .with_skills(skills_for_learning.clone());
                teacher = Some(t);
            }
            if !crate::agy::login::install(Arc::new(
                backends.agy_login(crate::agy::login::Waits::default()),
            )) {
                tracing::warn!("agy: login already installed, kept the first");
            }
            if !crate::grok::login::install(Arc::new(backends.grok_login())) {
                tracing::warn!("grok: login already installed, kept the first");
            }
            if !crate::codex::login::install(Arc::new(backends.codex_login())) {
                tracing::warn!("codex: login already installed, kept the first");
            }
            let backends = Arc::new(backends);
            if let Some(teacher) = teacher {
                let weak: Weak<dyn crate::jobs::RunBackend> = Arc::downgrade(&backends) as _;
                teacher.attach(weak);
            }
            backends
        }),
        commands: Some(Box::new(move |p, jobs| {
            let s = &p.shared;
            let models = models_for_commands
                .get()
                .cloned()
                .expect("the backend closure runs first and sets the models");
            let eval_store = Arc::new(crate::prompt_eval::Eval::new(eval_db, models.clone()));
            let eval_host = Arc::new(crate::prompt_eval_ui::host::LiveHost {
                backend: p.backend.clone(),
                sessions: s.sessions.clone(),
                models: models.clone(),
                rules: rules_for_eval,
                procs: s.procs.clone(),
                store: eval_store.clone(),
                http: reqwest::Client::new(),
            });
            let eval = crate::prompt_eval_ui::EvalUi::new(
                eval_store,
                eval_config,
                eval_host,
                p.queue.clone(),
                Some(p.cards.clone()),
            );
            let work = crate::work::Work::new(
                work_config,
                Arc::new(crate::work::Store::new(work_db)),
                Arc::new(crate::work::host::LiveHost {
                    backend: p.backend.clone(),
                    sessions: s.sessions.clone(),
                    procs: s.procs.clone(),
                    jobs: Some(jobs.clone()),
                }),
                p.queue.clone(),
                work_main,
            );
            {
                let cfg = work.config();
                let store = Arc::new(crate::work::board::BoardStore::new(
                    board_db,
                    &cfg.sync_sum_field,
                    &cfg.sync_assignee,
                ));
                let scopes = crate::work::board_sync::parse_scopes(
                    &cfg.sync_scopes,
                    &cfg.azdo.project,
                    &cfg.azdo.team,
                );
                let sync = crate::work::board_sync::BoardSync::new(
                    cfg.azdo.clone(),
                    store,
                    scopes,
                    &cfg.sync_assignee,
                );
                let sync = Arc::new(sync);
                // silent-ok: OnceLock::set only fails when already set; boot wires each slot once
                let _ = work_board_for_commands.set(sync.clone());
                // 0 = the web API did not bind: the Taskboard line still names the store state.
                work.attach_board(sync, kanban_port.get().copied().unwrap_or(0));
            }
            // silent-ok: OnceLock::set only fails when already set; boot wires each slot once
            let _ = work_slot.set(work.clone());
            crate::jobs::set_work(work.clone());
            if let Some(store) = kanban_store {
                let host = Arc::new(crate::kanban_runner::LiveHost {
                    out: p.queue.out().clone(),
                    main: kanban_main,
                    sessions: s.sessions.clone(),
                    jobs: jobs.clone(),
                    procs: s.procs.clone(),
                    guild: OnceLock::new(),
                });
                // 0 = the API did not bind: no page, so card links are dead anyway.
                let port = kanban_port.get().copied().unwrap_or(0);
                let runner = crate::kanban_runner::Runner::new(
                    store,
                    kanban_config,
                    port,
                    kanban_dir,
                    kanban_backend.to_owned(),
                    host,
                );
                // silent-ok: OnceLock::set only fails when already set; boot wires each slot once
                let _ = kanban_hooks.set(runner.clone());
                // silent-ok: OnceLock::set only fails when already set; boot wires each slot once
                let _ = kanban_slot.set(runner.clone());
                crate::kanban_runner::install(runner);
            }
            // silent-ok: OnceLock::set only fails when already set; boot wires each slot once
            let _ = scheduler_host.set(Arc::new(crate::scheduler::LiveHost {
                out: p.queue.out().clone(),
                jobs: jobs.clone(),
            }));
            // silent-ok: OnceLock::set only fails when already set; boot wires each slot once
            let _ = usage_out_for_commands.set(p.queue.out().clone());
            let limit = crate::claude::session_limit::SessionLimit::new(
                Arc::new(crate::claude::limit_live::LiveLimit {
                    models: models.clone(),
                    sessions: s.sessions.clone(),
                    rules: rules_for_limit,
                    jobs: jobs.clone(),
                    queue: p.queue.clone(),
                    rt: tokio::runtime::Handle::current(),
                    cards: Default::default(),
                }),
                limit_picker,
            );
            Arc::new(Commands {
                jobs,
                procs: s.procs.clone(),
                accounts: accounts_for_commands,
                models,
                progress: s.live.clone(),
                limit: Some(limit),
                usage: Some(usage_board),
                memory: Some(memory_for_commands),
                balance,
                skills: Some(skills),
                eval: Some(Arc::new(eval)),
                work: Some(work),
                ledger: Some(tokens_ledger),
                goals: goals_for_commands,
                browser: browser_for_commands,
                bsk: Some(bsk_for_commands),
                forget: Some(forget_places),
                sessions: s.sessions.clone(),
            })
        })),
        loops,
    })
}

/// The memory feed and its loops; a feed that cannot open only logs: turns run without it.
fn open_feed(
    settings: &Settings,
    db: &std::path::Path,
    data_dir: &std::path::Path,
) -> (Option<Arc<Feed>>, Vec<super::BootLoop>) {
    let feed = match Feed::open(
        db,
        &[memory::MIGRATIONS, crate::MIGRATIONS],
        settings,
        data_dir.join("traces"),
    ) {
        Ok(feed) => Arc::new(feed),
        Err(error) => {
            tracing::warn!(%error, "memory-feed: off");
            return (None, Vec::new());
        }
    };
    let loops = memory_feed::loops(&feed, settings);
    (Some(feed), loops)
}
