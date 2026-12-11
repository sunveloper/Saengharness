//! Boot, gateway loop, instance lock, breakaway restart, start purge, idle thread delete
//! docs/lifecycle.md.

use common::config::keys::{self, BoolKey, IntKey, StrKey};
use std::collections::HashMap;
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak};
use std::time::{Duration, Instant};

use common::config::Settings;
use common::paths::Paths;
use common::process::console::{self, GateState};
use common::process::lock::live_proc;
use common::process::{ConsoleMode, InstanceLock, Program, ProgramInputs, SpawnSpec, std_command};
use common::redact::SharedRedactor;
use common::store::{self, StoreError};
use rusqlite::{Connection, OptionalExtension};
use serde_json::{Value, json};
use tokio::sync::Notify;
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};
use twilight_gateway::{Event, EventTypeFlags, Intents, Shard, ShardId, StreamExt as _};
use twilight_model::channel::Message;
use twilight_model::id::Id;
use twilight_model::id::marker::{ChannelMarker, MessageMarker, UserMarker};

use crate::attachments::{self, Attachment};
use crate::capabilities::{self, Probe};
use crate::cards::Cards;
use crate::dashboard::{Dashboard, Panel};
use crate::dispatch::commands::{Commands, JobControl};
use crate::dispatch::{self, Dispatcher, Incoming, Input, Job, Namer};
use crate::job_phase::JobPhases;
use crate::jobs::{Jobs, Parts, RunBackend, Shared};
use crate::kill_job::JobProcs;
use crate::live_progress::{self, LiveProgress};
use crate::out::edit_queue::{EditQueue, Timing};
use crate::out::outbox::Outbox;
use crate::out::{Discord, MessageRef, Out, ThreadInfo, Twilight};
use crate::report::{self, Daily};
use crate::router::{Click, Router, Turn};
use crate::session::SessionStore;
use crate::session::pending::Pending;
use crate::t;
use crate::thread_naming;
use crate::watch::{self, Snapshots};

pub mod wiring;

pub const TOKEN_KEY: StrKey = keys::DISCORD_BOT_TOKEN;
pub const BACKEND_KEY: StrKey = keys::SAENGHARNESS_BACKEND;
/// `SAENGHARNESS_BACKEND` unset or unknown (owner, 2026-10-24).
pub const DEFAULT_BACKEND: &str = "claude";
pub const CHANNEL_KEY: StrKey = keys::DISCORD_CHANNEL_ID;
pub const OWNER_KEY: StrKey = keys::DISCORD_OWNER_ID;
/// `[saengharness] reply_delete_button`: whether backend replies get the owner ✖ (default off).
pub const REPLY_DELETE_BUTTON_KEY: BoolKey = keys::SAENGHARNESS_REPLY_DELETE_BUTTON;
pub const CLEAR_ON_START_KEY: BoolKey = keys::CLEAR_MAIN_CHANNEL_ON_START;
pub const IDLE_DAYS_KEY: IntKey = keys::THREAD_IDLE_DELETE_DAYS;
pub const SHOW_TOOL_CONSOLES_KEY: BoolKey = keys::SHOW_TOOL_CONSOLES;
/// Hidden argument of a restart's successor: the old pid, waited out before the lock.
pub const WAIT_PID_ARG: &str = "--wait-pid";
/// How long a successor waits for the old pid before it starts anyway.
pub const WAIT_FOR_OLD_PID: Duration = Duration::from_secs(30);
/// An older restart marker counts as none.
pub const MARKER_MAX_AGE_S: f64 = 600.0;
/// Idle thread cleanup period.
pub const IDLE_CLEANUP_EVERY: Duration = Duration::from_secs(24 * 3600);
/// Edit-queue stats log period (owner 2026-11-01: every minute).
pub const EDIT_STATS_EVERY: Duration = Duration::from_secs(60);
const DISCORD_EPOCH_MS: u64 = 1_420_070_400_000;
/// Discord bulk delete takes only messages younger than 14 days.
const BULK_MAX_AGE_MS: u64 = 14 * 86_400_000;
/// Discord's page size for history and bulk delete.
const PAGE: u16 = 100;

/// What boot reads from the settings. No `Debug`: it holds the token.
#[derive(Clone)]
pub struct BootSettings {
    pub token: String,
    pub channel: Option<Id<ChannelMarker>>,
    pub owner: Option<Id<UserMarker>>,
    pub reply_delete_button: bool,
    pub timing: Timing,
    /// Start purge of the own channel (default on).
    pub clear_on_start: bool,
    /// Threads idle this many days are deleted (default 3, 1..=365).
    pub idle_days: i64,
    /// Debug mode (default off): consoles stay shown, no console watchdog.
    pub show_tool_consoles: bool,
    /// The backend a new thread in the own channel gets, the one resolver its name and the
    /// dashboard read: a key or label in any
    /// case; unset or unknown = [`DEFAULT_BACKEND`].
    pub backend: &'static str,
    pub live: live_progress::Settings,
    pub limits: watch::Limits,
    /// `[anvil] peak_confirm` (default on): the peak gate asks for `!ok` in a provider's peak hours.
    pub peak_confirm: bool,
    /// `SAENGHARNESS_GATE_REMIND_HOURS` (24, 0 = off): an open gate this old gets one main-channel
    /// ping (`gate_card::remind_loop`).
    pub gate_remind_hours: i64,
    /// `SAENGHARNESS_SYNC_*`: bot.db pushed as scrubbed JSONL (`state_sync`); empty repo = off.
    pub sync: crate::state_sync::Settings,
    /// `SAENGHARNESS_GUARD_*`: the git-bypass watchdog (`git_guard`); empty repo = off.
    pub guard: crate::git_guard::Settings,
    /// `TERMINAL_*`: the `!terminal` sessions (`terminal::Settings`).
    pub terminal: crate::terminal::Settings,
    /// Idle self-restart + RAM/CPU monitor (`crate::idle_restart`).
    pub idle: crate::idle_restart::Settings,
    /// Storage pruning keep-days; `data_dir` is filled from the db path at each run.
    pub storage: crate::storage_cleanup::Plan,
    /// The config file `!key` writes (`key_entry`).
    pub config_file: std::path::PathBuf,
    /// `[anvil] key_link_port`: the `!key` LAN link listener (`0.0.0.0:<port>`).
    pub key_link: std::net::SocketAddr,
    /// `[craft]` / `[rea]` commands + pick: the dashboard 🧰 button (`crate::craft`).
    pub craft: crate::craft::Config,
    /// `[orchestrator] enabled`: the dashboard "🎼 Mode" line (`crate::orchestrator::mode`).
    pub orchestrator: bool,
    /// `[orchestrator] worktree_cleanup`: the bot's own integration-worktree removals
    /// (`orchestrator::phase::set_cleanup`). ponytail: read at boot, a change needs a restart.
    pub worktree_cleanup: bool,
    /// `[saengharness] hold_busy_messages` (`held_message::enabled`): a busy thread's message is
    /// held behind a card. ponytail: read at boot, a change needs a restart.
    pub hold_busy_messages: bool,
}

/// What the job consumer runs on, built from its [`Shared`] state once the bot has it (boot
/// passes the real backends and commands; tests a fake).
pub struct Wiring {
    pub backend: BuildBackend,
    /// The `!command` handlers, given the consumer as their job control.
    pub commands: Option<BuildCommands>,
    /// Background loops [`run_with`] spawns once the bot holds the lock (account guard, warmup).
    pub loops: Vec<BootLoop>,
}

pub type BootLoop = std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>;

pub type BuildBackend = Box<dyn FnOnce(&Shared) -> Arc<dyn RunBackend> + Send>;
/// Given the consumer's [`Parts`] (shared state, backend, queue, cards) and the consumer itself.
pub type BuildCommands = Box<dyn FnOnce(&Parts, Arc<dyn JobControl>) -> Arc<Commands> + Send>;
/// Builds the [`Wiring`] (opens bot.db stores); [`run_with`] calls it only after the instance
/// lock and the token check pass.
pub type BuildWiring = Box<dyn FnOnce() -> Result<Wiring, BootError> + Send>;

/// Attachment downloads give up after this long.
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(60);

impl BootSettings {
    pub fn from_settings(settings: &Settings) -> Self {
        Self {
            token: settings.str(TOKEN_KEY),
            channel: snowflake(&settings.str(CHANNEL_KEY)),
            owner: snowflake(&settings.str(OWNER_KEY)),
            reply_delete_button: settings.bool(REPLY_DELETE_BUTTON_KEY),
            timing: Timing::from_settings(settings),
            clear_on_start: settings.bool(CLEAR_ON_START_KEY),
            idle_days: settings.int(IDLE_DAYS_KEY, 1, 365),
            show_tool_consoles: settings.bool(SHOW_TOOL_CONSOLES_KEY),
            backend: thread_naming::backend_from_label(&settings.str(BACKEND_KEY))
                .unwrap_or(DEFAULT_BACKEND),
            live: live_progress::Settings::from_settings(settings),
            limits: watch::Limits::from_settings(settings),
            peak_confirm: settings.bool(crate::peak::SETTING),
            gate_remind_hours: settings.int(crate::gate_card::REMIND_HOURS_KEY, 0, 8760),
            sync: crate::state_sync::Settings::from_settings(settings),
            guard: crate::git_guard::Settings::from_settings(settings),
            terminal: crate::terminal::Settings::from_settings(settings),
            idle: crate::idle_restart::Settings::from_settings(settings),
            storage: crate::storage_cleanup::Plan::from_settings(
                settings,
                Path::new(""),
                settings.int(IDLE_DAYS_KEY, 1, 365),
            ),
            config_file: settings.config_file().to_path_buf(),
            key_link: std::net::SocketAddr::from((
                std::net::Ipv4Addr::UNSPECIFIED,
                settings.int(common::config::keys::ANVIL_KEY_LINK_PORT, 1, 65535) as u16,
            )),
            craft: crate::craft::Config::from_settings(settings),
            orchestrator: settings.bool(crate::orchestrator::ENABLED_KEY),
            worktree_cleanup: settings.bool(keys::ORCHESTRATOR_WORKTREE_CLEANUP),
            hold_busy_messages: crate::held_message::enabled(settings),
        }
    }
}

/// ASCII digits only, so no
/// sign or whitespace; 0 is no valid id either.
pub fn snowflake<T>(raw: &str) -> Option<Id<T>> {
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    raw.parse().ok().and_then(Id::new_checked)
}

#[derive(Debug, thiserror::Error)]
pub enum BootError {
    /// The instance lock was declined.
    #[error("Saengharness is already running; startup cancelled (existing instance was kept).")]
    AlreadyRunning,
    #[error("DISCORD_BOT_TOKEN is not set in the environment or config.toml.")]
    NoToken,
    #[error("bot database: {0}")]
    Store(#[from] StoreError),
    #[error("instance lock: {0}")]
    Lock(#[from] io::Error),
    /// The web API port (`SAENGHARNESS_LOUNGE_PORT`) did not bind: the boot stops.
    #[error("web API port: {0}")]
    Port(io::Error),
}

/// The default command (no subcommand): docs/lifecycle.md "Boot (`run`)". Returns once the
/// gateway closed or a restart handed over.
pub async fn run(
    settings: &Settings,
    paths: &Paths,
    wait_pid: Option<u32>,
) -> Result<(), BootError> {
    run_with(settings, paths, wait_pid, None).await
}

/// [`run`] with the job consumer wired; `None` drops every job with a warning. `wiring` runs
/// after the lock + token check, so a second instance or a missing token opens no store.
pub async fn run_with(
    settings: &Settings,
    paths: &Paths,
    wait_pid: Option<u32>,
    wiring: Option<BuildWiring>,
) -> Result<(), BootError> {
    let boot = BootSettings::from_settings(settings);
    tracing::info!(
        version = crate::VERSION,
        wait_pid = ?wait_pid,
        wired = wiring.is_some(),
        channel = ?boot.channel.map(Id::get),
        owner_set = boot.owner.is_some(),
        backend = boot.backend,
        "boot: start"
    );
    if let Some(pid) = wait_pid {
        let started = Instant::now();
        let image = own_image();
        let alive = |pid| live_proc(pid).is_some_and(|found| Some(found.image) == image);
        if wait_for_exit(pid, alive, WAIT_FOR_OLD_PID, Duration::from_millis(100)).await {
            tracing::info!(
                pid,
                outcome = "exited",
                ms = ms(started),
                "boot: wait old pid"
            );
        } else {
            tracing::warn!(
                pid,
                outcome = "timeout",
                ms = ms(started),
                reason = "previous instance still running; starting anyway",
                "boot: wait old pid"
            );
        }
    }
    // The logon task, before the lock.
    let autostart = crate::startup_task::autostart(settings);
    let _ =
        tokio::task::spawn_blocking(move || crate::startup_task::ensure_startup(autostart)).await;
    // Lock, token, then the console goes hidden.
    let started = Instant::now();
    let lock_path = paths.lock.clone();
    let lock = tokio::task::spawn_blocking(move || InstanceLock::acquire_interactive(&lock_path))
        .await
        .map_err(io::Error::other)
        .and_then(|acquired| acquired);
    let lock = match lock {
        Ok(Some(lock)) => {
            tracing::info!(outcome = "ok", ms = ms(started), "boot: instance lock");
            lock
        }
        Ok(None) => {
            tracing::warn!(
                outcome = "skipped",
                reason = "already running",
                ms = ms(started),
                "boot: instance lock"
            );
            return Err(BootError::AlreadyRunning);
        }
        Err(error) => {
            tracing::warn!(outcome = "error", %error, ms = ms(started), "boot: instance lock");
            return Err(error.into());
        }
    };
    if let Err(error) = check_token(&boot.token) {
        tracing::warn!(
            outcome = "error",
            reason = "token unset",
            "boot: token check"
        );
        return Err(error);
    }
    tracing::info!(outcome = "ok", "boot: token check");
    let started = Instant::now();
    console::ensure_hidden_console(boot.show_tool_consoles);
    // M3: the gate reports live backend jobs and terminal shells.
    console::start_console_minimizer(boot.show_tool_consoles, GateState::default);
    tracing::info!(
        show_tool_consoles = boot.show_tool_consoles,
        ms = ms(started),
        "boot: console"
    );
    let token = boot.token.clone();
    let discord = Arc::new(Twilight::new(token.clone()));
    let redactor = common::redact::global().clone();
    let spawn: Spawn = Box::new(spawn_successor);
    let started = Instant::now();
    let mut wiring = match wiring.map(|build| build()).transpose() {
        Ok(wiring) => {
            let outcome = if wiring.is_some() { "ok" } else { "skipped" };
            tracing::info!(outcome, ms = ms(started), "boot: wiring");
            wiring
        }
        Err(error) => {
            tracing::warn!(outcome = "error", %error, ms = ms(started), "boot: wiring");
            return Err(error);
        }
    };
    let loops = wiring
        .as_mut()
        .map(|w| std::mem::take(&mut w.loops))
        // silent-ok: no wiring means no extra loops; empty Vec is the default
        .unwrap_or_default();
    // Built before `assemble_with` takes `boot`.
    let probe = Arc::new(Probe::from_settings(&boot, settings, paths));
    let started = Instant::now();
    let (bot, mut queued) =
        match Bot::assemble_with(boot, &paths.db, discord, redactor, spawn, wiring) {
            Ok(assembled) => {
                tracing::info!(outcome = "ok", ms = ms(started), "boot: assemble");
                assembled
            }
            Err(error) => {
                tracing::warn!(outcome = "error", %error, ms = ms(started), "boot: assemble");
                return Err(error.into());
            }
        };
    bot.hold_lock(lock);
    crate::exit_trace::log_console_ctrl();
    let exit_trace = match store::open(&paths.db, &[crate::MIGRATIONS]) {
        Ok(conn) => {
            let trace = Arc::new(crate::exit_trace::ExitTrace::new(
                crate::loop_runs::LoopRuns::new(conn),
            ));
            trace.boot();
            Some((trace.spawn_heartbeat(), trace))
        }
        Err(error) => {
            tracing::warn!(%error, reason = "db unreadable", "boot: exit trace off");
            None
        }
    };
    crate::runtime_watchdog::spawn(paths.data_dir.join("dumps"));
    // Git Bash missing on Windows: install Git for Windows headless once, detached (an install
    // takes minutes); boot and turns keep the next shell in the order until it lands
    // (docs/harness.md#shell).
    let auto_install_git_bash = settings.bool(keys::ANVIL_AUTO_INSTALL_GIT_BASH);
    tokio::spawn(async move {
        let joined = tokio::task::spawn_blocking(move || {
            crate::git_bash_install::ensure_git_bash(auto_install_git_bash)
        })
        .await;
        if let Err(error) = joined {
            tracing::error!(
                op = "git_bash.install",
                %error,
                next = "fallback shell",
                "git-bash: install task failed"
            );
        }
    });
    crate::tray::attach(Arc::downgrade(&bot) as Weak<dyn crate::tray::TrayTarget>);
    bot.wire_health_report(probe, &paths.db);
    tracing::info!(count = loops.len(), "boot: loops spawned");
    for boot_loop in loops {
        tokio::spawn(boot_loop);
    }
    match bot.jobs.clone() {
        Some(jobs) => {
            tracing::info!(outcome = "ok", "boot: job consumer");
            tokio::spawn(jobs.run_loop(queued));
        }
        None => {
            tracing::warn!(
                outcome = "skipped",
                reason = "no backend wired",
                "boot: job consumer"
            );
            tokio::spawn(async move {
                while let Some(job) = queued.recv().await {
                    tracing::warn!(
                        channel = %job.channel,
                        reason = "no backend wired",
                        "boot: job dropped"
                    );
                }
            });
        }
    }
    let gateway = tokio::spawn(gateway(bot.clone(), token));
    bot.shutdown.notified().await;
    tracing::info!("boot: shutdown");
    gateway.abort();
    // Kept processes die with the bot (K5); blocking kill off the reactor.
    if let Err(error) = tokio::task::spawn_blocking(crate::keeper::api::stop_all_on_shutdown).await
    {
        tracing::error!(op = "keep.shutdown", %error, "keeper: shutdown sweep failed");
    }
    if let Some((heartbeat, trace)) = exit_trace {
        heartbeat.abort();
        trace.clean_exit();
    }
    Ok(())
}

/// Whole milliseconds since `started`, for the `ms` log field.
fn ms(started: Instant) -> u64 {
    u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)
}

async fn gateway(bot: Arc<Bot>, token: String) {
    let mut shard = Shard::new(ShardId::ONE, token, intents());
    let wanted = wanted_events();
    tracing::info!("gateway: connect");
    while let Some(item) = shard.next_event(wanted).await {
        match item {
            Ok(event) => {
                match &event {
                    Event::GatewayClose(frame) => tracing::warn!(
                        code = ?frame.as_ref().map(|f| f.code),
                        reason = ?frame.as_ref().map(|f| f.reason.to_string()),
                        "gateway: closed by discord; reconnecting"
                    ),
                    Event::GatewayReconnect => tracing::info!("gateway: reconnect requested"),
                    Event::GatewayInvalidateSession(resumable) => {
                        tracing::warn!(resumable, "gateway: session invalidated");
                    }
                    Event::Resumed => tracing::info!("gateway: resumed"),
                    _ => {}
                }
                bot.handle(event);
            }
            // The source chain says why (DNS, TLS, timeout): `failed to reconnect` alone does not
            // (2026-11-02 02:41-02:43).
            Err(error) => tracing::warn!(
                error = %crate::out::chain(&error),
                "gateway: receive error"
            ),
        }
    }
    tracing::error!("gateway: stream ended; the bot stops");
    bot.shutdown.notify_one();
}

/// The gateway events the bot reads. The GATEWAY_* and RESUMED events only feed the
/// connect/reconnect log lines; REACTION_* carry owner 👍/👎 feedback (`feedback`).
pub fn wanted_events() -> EventTypeFlags {
    EventTypeFlags::READY
        | EventTypeFlags::INTERACTION_CREATE
        | EventTypeFlags::MESSAGE_CREATE
        | EventTypeFlags::THREAD_CREATE
        | EventTypeFlags::THREAD_UPDATE
        | EventTypeFlags::RESUMED
        | EventTypeFlags::GATEWAY_RECONNECT
        | EventTypeFlags::GATEWAY_INVALIDATE_SESSION
        | EventTypeFlags::REACTION_ADD
        | EventTypeFlags::REACTION_REMOVE
}

/// Every intent except members and presences.
pub fn intents() -> Intents {
    Intents::all().difference(Intents::GUILD_MEMBERS | Intents::GUILD_PRESENCES)
}

/// An unset or placeholder token stops boot.
pub fn check_token(token: &str) -> Result<(), BootError> {
    if token.is_empty() || token == "PASTE_YOUR_BOT_TOKEN_HERE" {
        return Err(BootError::NoToken);
    }
    Ok(())
}

/// Launches a restart's successor, given `SHOW_TOOL_CONSOLES`: boot passes the detached
/// relaunch, tests a stand-in.
pub type Spawn = Box<dyn Fn(bool) -> io::Result<()> + Send + Sync>;

/// The running bot: what boot wires, what the gateway loop feeds.
pub struct Bot {
    pub settings: BootSettings,
    pub out: Out,
    pub queue: EditQueue,
    pub outbox: Arc<Outbox>,
    pub cards: Arc<Cards>,
    pub router: Router,
    /// Sessions, live cards and process state the jobs and commands share.
    pub shared: Shared,
    /// The job consumer; `None` until a backend is wired.
    pub jobs: Option<Arc<Jobs>>,
    /// `!terminal` sessions; closed when their thread dies.
    pub terminal: Option<Arc<crate::terminal::Terminal>>,
    dispatcher: Dispatcher,
    /// The own channel's dashboard; `None` without `DISCORD_CHANNEL_ID`.
    dashboard: Option<Arc<Dashboard>>,
    spawn: Spawn,
    db: PathBuf,
    lock: Mutex<Option<InstanceLock>>,
    ready: AtomicBool,
    shutdown: Notify,
    /// The bot's user, from READY.
    me: OnceLock<Id<UserMarker>>,
    /// Health checks the first READY starts looping; unset in tests (no boot).
    health: OnceLock<Arc<Probe>>,
    /// Thread to parent; `None` for a channel that is no thread.
    /// ponytail: one entry per channel heard, never dropped; evict deleted threads if it grows.
    parents: Mutex<HashMap<Id<ChannelMarker>, Option<Id<ChannelMarker>>>>,
    /// The router's turns, until the first READY starts their pump.
    turns: Mutex<Option<UnboundedReceiver<Turn>>>,
    /// Newest message id per channel heard: the gateway catch-up reads after it.
    marks: crate::catch_up::Marks,
}

impl Bot {
    /// Boot: keeps the health probe for READY and wires the dashboard's daily report button
    /// A report store that cannot open only logs.
    pub fn wire_health_report(&self, probe: Arc<Probe>, db: &Path) {
        // silent-ok: OnceLock::set only fails when already set; boot wires the probe once
        let _ = self.health.set(probe.clone());
        let Some(dashboard) = &self.dashboard else {
            return;
        };
        let opened = store::open(db, &[crate::MIGRATIONS])
            .and_then(|conn| store::open(db, &[memory::MIGRATIONS]).map(|turns| (conn, turns)));
        let (conn, turns) = match opened {
            Ok(opened) => opened,
            Err(error) => {
                tracing::error!(%error, "report: store unreadable, button off");
                return;
            }
        };
        let turns = Mutex::new(turns);
        let sources = report::Sources {
            // M6.3 wires this (the goal's acceptance per repo).
            goal: Box::new(|_| Vec::new()),
            // M6.1 wires this (the gate's open verdicts per repo).
            gates: Box::new(|_| Vec::new()),
            health: Box::new(move || capabilities::failures(&probe.run())),
        };
        let collect: report::Collect = Box::new(move |since, until| {
            let turns = turns.lock().unwrap_or_else(PoisonError::into_inner);
            report::collect(&turns, &sources, since, until).map_err(|error| error.to_string())
        });
        dashboard.set_report(Arc::new(Daily::new(conn, collect)));
        tracing::info!("report: wired");
    }

    /// First READY: the 6-hourly health loop posts boot failures then changes to the own
    /// channel; the 06:00 reset re-renders the dashboard so the report button comes back.
    fn start_health_report(&self) {
        let Some(channel) = self.settings.channel else {
            return;
        };
        if let Some(probe) = self.health.get().cloned() {
            let out = self.out.clone();
            tokio::spawn(capabilities::health_loop(
                probe,
                capabilities::HEALTH_INTERVAL,
                notice(out, Some(channel), "health"),
            ));
        }
        if let Some(dashboard) = self.dashboard.clone() {
            let board = dashboard.clone();
            tokio::spawn(report::reset_loop(move || {
                let dashboard = dashboard.clone();
                async move { dashboard.update().await }
            }));
            // 📧 5h/weekly % follow the usage cache (claude turns, fetches): redraw on change.
            // ponytail: 60 s poll of a cache read; push from `record_turn` if it must be instant.
            tokio::spawn(async move {
                let mut tick = tokio::time::interval(std::time::Duration::from_secs(60));
                loop {
                    tick.tick().await;
                    board.update_if_accounts_changed().await;
                }
            });
        }
    }

    /// First READY: requests a previous run left pending (no live job in their thread) are
    /// answered `unavailable` by `boot` and their cards edited; then the approval card poster
    /// starts and the harness turns get its sink (docs/designs/anvil-soft-block-and-approval.md).
    fn start_approvals(&self) {
        let Some(jobs) = self.jobs.clone() else {
            return;
        };
        let root = self.shared.sessions.dir(0);
        let root = root.parent().map(Path::to_path_buf).unwrap_or(root);
        let pending = self.shared.pending.clone();
        let out = self.out.clone();
        tokio::spawn(async move {
            let expired = tokio::task::spawn_blocking(move || {
                let live = pending.load_all().into_iter().map(|m| m.channel_id).collect();
                crate::approval_card::expire_at_boot(&root, &live)
            })
            .await
            .unwrap_or_else(|error| {
                tracing::error!(%error, next = "leftovers time out in the harness", "approval: boot expiry task failed");
                Vec::new()
            });
            crate::approval_card::edit_expired(&out, &expired).await;
        });
        let (sink, postings) = tokio::sync::mpsc::unbounded_channel();
        jobs.parts().backend.set_approval_sink(sink);
        tokio::spawn(crate::approval_card::run_loop(
            self.out.clone(),
            self.settings.owner.is_some(),
            self.settings.config_file.clone(),
            postings,
        ));
        tracing::info!(
            owner_set = self.settings.owner.is_some(),
            "approval: card poster started"
        );
    }

    /// Boot: the stale-gate reminder, on the main channel; off without a channel, gates or
    /// `SAENGHARNESS_GATE_REMIND_HOURS`.
    fn start_gate_remind(&self) {
        let hours = self.settings.gate_remind_hours;
        let (Some(channel), Some(store)) = (
            self.settings.channel,
            self.jobs.as_ref().and_then(|jobs| jobs.gates()),
        ) else {
            return;
        };
        if hours <= 0 {
            return;
        }
        let runs = match store::open(&self.db, &[crate::MIGRATIONS]) {
            Ok(conn) => crate::loop_runs::LoopRuns::new(conn),
            Err(error) => {
                tracing::error!(%error, "gate: remind loop not started");
                return;
            }
        };
        let out = self.out.clone();
        tokio::spawn(crate::gate_card::remind_loop(
            store,
            runs,
            hours,
            move |text| {
                let out = out.clone();
                async move { say(&out, Some(channel), &text, "gate reminder").await }
            },
        ));
    }

    /// Boot: state sync (`state_sync::run_loop`); off without `SAENGHARNESS_SYNC_REPO`. Divergence
    /// notices go to the main channel.
    fn start_state_sync(&self) {
        let settings = self.settings.sync.clone();
        if settings.repo.is_empty() {
            tracing::info!("state_sync: off");
            return;
        }
        let runs = match store::open(&self.db, &[crate::MIGRATIONS]) {
            Ok(conn) => crate::loop_runs::LoopRuns::new(conn),
            Err(error) => {
                tracing::error!(%error, "state_sync: loop not started");
                return;
            }
        };
        let mut guard_dirs: Vec<PathBuf> = self
            .db
            .parent()
            .map(Path::to_path_buf)
            .into_iter()
            .collect();
        guard_dirs.extend(
            std::env::current_exe()
                .ok()
                .and_then(|exe| exe.parent().map(Path::to_path_buf)),
        );
        let handle = tokio::runtime::Handle::current();
        let client = reqwest::Client::new();
        let probe: crate::state_sync::Probe = Arc::new(move |url: &str| {
            handle.block_on(crate::state_sync::remote_is_public(&client, url))
        });
        let sync = Arc::new(crate::state_sync::StateSync::new(
            settings,
            self.db.clone(),
            guard_dirs,
            runs,
            probe,
        ));
        let (out, channel) = (self.out.clone(), self.settings.channel);
        tokio::spawn(crate::state_sync::run_loop(
            sync,
            notice(out, channel, "state_sync"),
        ));
    }

    /// Boot: the provider-auth notice goes to the main channel (`auth_alert`).
    fn start_auth_alert(&self) {
        let (out, channel) = (self.out.clone(), self.settings.channel);
        crate::auth_alert::global().set_poster(Box::new(move |text| {
            let out = out.clone();
            tokio::spawn(async move {
                say(&out, channel, &text, "auth_alert").await;
            });
        }));
    }

    /// Boot: git-bypass watchdog (`git_guard::run_loop`); off without `guard_repo`. Alerts go
    /// to the main channel, like the state-sync divergence notice.
    fn start_git_guard(&self) {
        let settings = self.settings.guard.clone();
        if settings.repo.is_empty() {
            tracing::info!("git_guard: off");
            return;
        }
        let runs = match store::open(&self.db, &[crate::MIGRATIONS]) {
            Ok(conn) => crate::loop_runs::LoopRuns::new(conn),
            Err(error) => {
                tracing::error!(%error, "git_guard: loop not started");
                return;
            }
        };
        let data_dir = self
            .db
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        let guard = Arc::new(crate::git_guard::GitGuard::new(settings, &data_dir, runs));
        let (out, channel) = (self.out.clone(), self.settings.channel);
        tokio::spawn(crate::git_guard::run_loop(
            guard,
            notice(out, channel, "git_guard"),
        ));
    }

    /// Wires the bot on `db` (bot migrations) behind `discord`; `spawn` launches a restart's
    /// successor. The receiver gets every job dispatch starts (M3: the backends run them).
    pub fn assemble(
        settings: BootSettings,
        db: &Path,
        discord: Arc<dyn Discord>,
        redactor: SharedRedactor,
        spawn: Spawn,
    ) -> Result<(Arc<Self>, UnboundedReceiver<Job>), StoreError> {
        Self::assemble_with(settings, db, discord, redactor, spawn, None)
    }

    /// [`Bot::assemble`] plus the job consumer and the `!command` handlers `wiring` builds;
    /// the receiver is for [`Jobs::run_loop`]. Sessions live next to `db`.
    pub fn assemble_with(
        settings: BootSettings,
        db: &Path,
        discord: Arc<dyn Discord>,
        redactor: SharedRedactor,
        spawn: Spawn,
        wiring: Option<Wiring>,
    ) -> Result<(Arc<Self>, UnboundedReceiver<Job>), StoreError> {
        let open = || store::open(db, &[crate::MIGRATIONS]);
        crate::orchestrator::phase::set_cleanup(settings.worktree_cleanup);
        let out = Out::new(discord, redactor)
            .with_reply_delete_button(settings.reply_delete_button)
            .with_owner(settings.owner);
        let queue = EditQueue::new(out.clone(), settings.timing.clone());
        let outbox = Arc::new(Outbox::new(open()?));
        let cards = Arc::new(Cards::new(open()?));
        let data_dir = db.parent().unwrap_or(Path::new("."));
        let shared = Shared {
            procs: Arc::new(JobProcs::default()),
            phases: Arc::new(JobPhases::new()),
            sessions: Arc::new(SessionStore::new(data_dir, settings.backend, open()?)),
            live: LiveProgress::new(open()?, settings.live.clone(), queue.clone()),
            snapshots: Arc::new(Snapshots::default()),
            pending: Arc::new(Pending::new(open()?)),
        };
        let mut commands = None;
        let mut preferences = None;
        let mut goals = None;
        let jobs = match wiring {
            None => None,
            Some(wiring) => {
                let download = reqwest::Client::builder()
                    .timeout(DOWNLOAD_TIMEOUT)
                    .build()
                    .unwrap_or_else(|error| {
                        tracing::warn!(
                            %error,
                            reason = "default client, no download timeout",
                            "boot: download client fallback"
                        );
                        reqwest::Client::default()
                    });
                let backend = (wiring.backend)(&shared);
                preferences = backend.preferences();
                goals = backend.goals();
                let jobs = Jobs::new(Parts {
                    shared: shared.clone(),
                    backend,
                    queue: queue.clone(),
                    outbox: outbox.clone(),
                    cards: cards.clone(),
                    download: Arc::new(attachments::Http(download)),
                    limits: settings.limits.clone(),
                });
                commands = wiring
                    .commands
                    .map(|build| build(jobs.parts(), jobs.clone()));
                if let Some(limit) = commands.as_ref().and_then(|c| c.limit.clone()) {
                    jobs.set_session_limit(limit);
                }
                Some(jobs)
            }
        };
        let dashboard_conn = settings
            .channel
            .map(|_| store::open(db, &[crate::MIGRATIONS]))
            .transpose()?;
        let (turns, received) = unbounded_channel();
        let (jobs_tx, queued) = unbounded_channel();
        // `[title][Display]`, no session or model yet; the backend
        // is the parent channel's stored one (`!backend`), else `settings.backend`.
        let sessions = shared.sessions.clone();
        let namer: Namer = Box::new(move |channel, title| {
            thread_naming::format_thread_name(sessions.get_backend(channel), title, None, None)
        });
        let terminal = Arc::new(crate::terminal::Terminal::new(
            queue.clone(),
            settings.owner,
            settings.terminal.clone(),
            crate::terminal::real_spawner(),
        ));
        let explorer_sessions = shared.sessions.clone();
        let explorer = Arc::new(crate::explorer::Explorer::new(
            queue.clone(),
            cards.clone(),
            settings.owner,
            jobs.clone().map(|jobs| jobs as Arc<dyn JobControl>),
            jobs_tx.clone(),
            Box::new(move |channel, title| {
                thread_naming::format_thread_name(
                    explorer_sessions.get_backend(channel),
                    title,
                    None,
                    None,
                )
            }),
        ));
        let key_entry = Arc::new(crate::key_entry::KeyEntry::new(
            queue.clone(),
            settings.config_file.clone(),
            settings.owner,
            settings.key_link,
        ));
        let held_jobs = jobs_tx.clone();
        let mut dispatcher = Dispatcher::new(
            out.clone(),
            settings.channel,
            settings.owner,
            namer,
            jobs_tx,
        )
        .with_terminal(terminal.clone())
        .with_explorer(explorer.clone())
        .with_key_entry(key_entry.clone());
        if let Some(commands) = &commands {
            dispatcher = dispatcher.with_commands(commands.clone());
        }
        if settings.hold_busy_messages
            && let Some(jobs) = &jobs
        {
            dispatcher = dispatcher.with_held(cards.clone(), jobs.clone() as Arc<dyn JobControl>);
        }
        dispatcher = dispatcher.with_peak(Arc::new(crate::peak::PeakGate::new(
            settings.peak_confirm,
            Arc::new(chrono::Utc::now),
            crate::peak::TIMEOUT,
        )));
        let gates = jobs.as_ref().and_then(|jobs| jobs.gates());
        let mut held_replay = crate::held_message::Replay {
            replies: None,
            jobs: held_jobs,
        };
        if let Some(store) = &gates {
            // The key the thread's turn parks its gate under (`jobs` gate step).
            let sessions = shared.sessions.clone();
            let repo_of: crate::gate_card::RepoOf = Arc::new(move |channel| {
                crate::gate::repo_key(sessions.load_pending_repo(channel).as_deref())
            });
            held_replay.replies = Some(crate::gate_card::Replies::new(
                store.clone(),
                repo_of.clone(),
            ));
            dispatcher = dispatcher
                .with_gate_replies(crate::gate_card::Replies::new(store.clone(), repo_of));
        }
        let panel_models = commands.as_ref().map(|c| c.models.clone());
        let bot = Arc::new_cyclic(|me: &Weak<Self>| {
            let dashboard = settings.channel.zip(dashboard_conn).map(|(channel, conn)| {
                let me = me.clone();
                let sessions = shared.sessions.clone();
                let store = shared.sessions.clone();
                let panel = Panel {
                    host: common::error_webhook::host_name(),
                    help: dispatch::help_text(true),
                    backend: Box::new(move || sessions.get_backend(channel.get()).to_owned()),
                    set_backend: Box::new(move |key| store.set_backend(channel.get(), key)),
                    // Dashboard confirm: the restart with the channel not kept.
                    restart: Box::new(move || {
                        if let Some(bot) = me.upgrade() {
                            // A failed spawn keeps this instance running; `restart_now` logs it.
                            let _ = bot.restart_now(false, None, "dashboard");
                        } else {
                            tracing::warn!(
                                reason = "bot already dropped",
                                "lifecycle: restart skipped"
                            );
                        }
                    }),
                    models: panel_models,
                };
                let dashboard = Arc::new(Dashboard::new(queue.clone(), conn, channel, panel));
                dashboard.set_explorer(explorer.clone());
                dashboard.set_orchestrator(settings.orchestrator);
                if settings.craft.any() {
                    dashboard.set_craft(settings.craft.clone());
                }
                if settings.idle.idle_restart_min > 0 {
                    match store::open(db, &[crate::MIGRATIONS]) {
                        Ok(conn) => {
                            let ledger = crate::idle_restart::Ledger::new(
                                crate::loop_runs::LoopRuns::new(conn),
                            );
                            dashboard.set_last_restart(Box::new(move || {
                                ledger.last_restart().map(|t| t as i64)
                            }));
                        }
                        Err(error) => tracing::warn!(
                            %error,
                            reason = "db unreadable",
                            "dashboard: idle restart field off"
                        ),
                    }
                }
                dashboard
            });
            let mut router = Router::new(
                queue.clone(),
                cards.clone(),
                settings.channel,
                settings.owner,
                turns,
            )
            .with_preferences(preferences)
            .with_gates(gates)
            .with_goals(goals)
            .with_jobs(jobs.clone().map(|jobs| jobs as Arc<dyn JobControl>))
            .with_terminal(terminal.clone())
            .with_explorer(explorer)
            .with_key_entry(key_entry)
            .with_approvals(Some(shared.sessions.clone()))
            .with_held(held_replay);
            if let Some(dashboard) = &dashboard {
                // 📧 field + 👤 panel; the field reads the usage cache only (no fetch per paint).
                if let Some(c) = &commands
                    && let Some(board) = &c.usage
                {
                    let fetcher = board.fetcher.clone();
                    dashboard.set_accounts(
                        c.accounts.clone(),
                        Arc::new(move |dir: &str| {
                            crate::claude::usage::oauth_token(dir)
                                .and_then(|token| fetcher.last_known(&token).0)
                        }),
                    );
                }
                router = router.with_dashboard(dashboard.clone());
                dispatcher = dispatcher.with_dashboard(dashboard.clone());
            }
            if let Some(commands) = commands {
                router = router.with_commands(commands);
            }
            // The GE `Logged in` card re-runs the message it held (docs/ge-web.md#thread-open-check).
            let reopen_me = me.clone();
            dispatcher = dispatcher.with_reopen(Arc::new(move |message| {
                let me = reopen_me.clone();
                Box::pin(async move {
                    match me.upgrade() {
                        Some(bot) => bot.dispatcher.reopen(message).await,
                        None => tracing::warn!(
                            op = "ge_web.open_check",
                            reason = "bot gone",
                            "gateway: held message dropped"
                        ),
                    }
                })
            }));
            Self {
                settings,
                out,
                queue,
                outbox,
                cards,
                router,
                shared,
                jobs,
                terminal: Some(terminal),
                dispatcher,
                dashboard,
                spawn,
                db: db.to_owned(),
                lock: Mutex::new(None),
                ready: AtomicBool::new(false),
                shutdown: Notify::new(),
                me: OnceLock::new(),
                health: OnceLock::new(),
                parents: Mutex::default(),
                turns: Mutex::new(Some(received)),
                marks: crate::catch_up::Marks::default(),
            }
        });
        Ok((bot, queued))
    }

    /// A thread's name, for the job consumer's backend binding and renames.
    fn note_name(&self, thread: &twilight_model::channel::Channel) {
        if let (Some(jobs), Some(name)) = (&self.jobs, &thread.name) {
            jobs.note_thread_name(thread.id.get(), name);
        }
    }

    /// A deleted thread (event or catch-up 404 `Unknown Channel`) closes its orchestrator task:
    /// `orchestrator::phase::on_thread_gone` (an idle task = no-op).
    fn close_task(&self, channel: u64, reason: &'static str) {
        let dir = self.shared.sessions.dir(channel);
        tokio::spawn(async move {
            let joined = tokio::task::spawn_blocking(move || {
                crate::orchestrator::phase::on_thread_gone(&dir)
            })
            .await;
            match joined {
                Ok(closed) => {
                    tracing::info!(
                        channel,
                        reason,
                        closed = closed.is_some(),
                        kept = closed.map_or(0, |k| k.len()),
                        "orchestrator: thread gone checked"
                    );
                }
                Err(error) => {
                    tracing::error!(channel, reason, %error, next = "task stays open", "orchestrator: thread gone not handled");
                }
            }
        });
    }

    /// A thread that is gone (deleted, archived, locked) closes its open gates.
    fn close_gates(&self, channel: u64, reason: &str) {
        crate::keeper::ui::stop_on_close(channel, reason);
        if let Some(jobs) = &self.jobs {
            let closed = jobs.close_gates_for_thread(channel);
            tracing::info!(channel, closed, reason, "gate: thread gone");
        }
        if let Some(terminal) = self.terminal.clone()
            && terminal.has(channel)
        {
            let why = if reason == "deleted" {
                t!(th: "thread ถูกลบ", en: "thread was deleted")
            } else {
                t!(th: "thread ถูก archive/lock", en: "thread was archived/locked")
            };
            tokio::spawn(async move { terminal.close(channel, why).await });
        }
    }

    /// Keeps the instance lock until a restart hands over or the bot exits.
    pub fn hold_lock(&self, lock: InstanceLock) {
        *self.lock.lock().unwrap_or_else(PoisonError::into_inner) = Some(lock);
    }

    /// Resolves once the bot is told to stop (restart handed over, tray Exit).
    pub async fn stopped(&self) {
        self.shutdown.notified().await;
    }

    /// One gateway event: READY starts the background work, clicks go to the router, messages
    /// to dispatch; a new thread is remembered and, under the own channel, runs the idle cleanup.
    pub fn handle(self: &Arc<Self>, event: Event) {
        match event {
            Event::Ready(ready) => {
                if !self.on_ready(ready.user.id) {
                    self.catch_up("ready");
                }
            }
            Event::Resumed => self.catch_up("resumed"),
            Event::InteractionCreate(interaction) => {
                let Some(click) = Click::from_interaction(&interaction.0) else {
                    tracing::info!(
                        kind = ?interaction.0.kind,
                        channel = ?interaction.0.channel.as_ref().map(|c| c.id.get()),
                        reason = "not a component click or modal submit",
                        "gateway: interaction skipped"
                    );
                    return;
                };
                let bot = self.clone();
                tokio::spawn(async move {
                    let owner = bot.settings.owner.is_none_or(|o| click.user == Some(o));
                    tracing::info!(
                        custom_id = %click.custom_id,
                        channel = ?click.channel.map(Id::get),
                        owner,
                        "gateway: interaction received"
                    );
                    let jobs = bot.jobs.as_ref().filter(|_| owner);
                    let handled = match jobs {
                        Some(jobs) => jobs.click(&click).await,
                        None => false,
                    };
                    let reason = match (handled, owner, bot.jobs.is_some()) {
                        (true, _, _) => "job click",
                        (false, false, _) => "not owner; jobs skipped",
                        (false, true, false) => "no job consumer",
                        (false, true, true) => "not a job click",
                    };
                    tracing::info!(
                        custom_id = %click.custom_id,
                        to = if handled { "jobs" } else { "router" },
                        reason,
                        "router: click routed"
                    );
                    if !handled {
                        bot.router.click(click).await;
                    }
                });
            }
            Event::ReactionAdd(_) | Event::ReactionRemove(_) => {
                let Some(reaction) = crate::feedback::Reaction::from_event(&event) else {
                    return;
                };
                let feed = self.jobs.as_ref().and_then(|jobs| jobs.feed());
                let owner = self.settings.owner.map(Id::get);
                tokio::spawn(crate::feedback::handle_reaction(feed, owner, reaction));
            }
            Event::MessageCreate(message) => {
                let bot = self.clone();
                tokio::spawn(async move { bot.on_message(message.0).await });
            }
            Event::ThreadUpdate(thread) => {
                tracing::debug!(channel = %thread.0.id, "gateway: thread updated");
                self.note_name(&thread.0);
                if thread
                    .0
                    .thread_metadata
                    .as_ref()
                    .is_some_and(|m| m.archived || m.locked)
                {
                    self.close_gates(thread.0.id.get(), "archived or locked");
                }
            }
            Event::ThreadDelete(thread) => {
                self.close_gates(thread.id.get(), "deleted");
                self.close_task(thread.id.get(), "deleted");
            }
            Event::ThreadCreate(thread) => {
                self.note_name(&thread.0);
                self.parents().insert(thread.0.id, thread.0.parent_id);
                let idle_cleanup = self
                    .settings
                    .channel
                    .is_some_and(|channel| thread.0.parent_id == Some(channel));
                tracing::info!(
                    channel = %thread.0.id,
                    parent = ?thread.0.parent_id.map(Id::get),
                    idle_cleanup,
                    "gateway: thread created"
                );
                if let Some(channel) = self.settings.channel
                    && idle_cleanup
                {
                    let bot = self.clone();
                    tokio::spawn(async move { bot.clean_idle_threads(channel).await });
                }
            }
            _ => {}
        }
    }

    /// First READY (guarded to run once): the
    /// idle cleanup loop, the start purge (or the restart marker) then the dashboard, outbox
    /// redelivery and the card turn pump, each its own task. `me` is the bot's
    /// user. A later READY (reconnect) does nothing and returns false.
    pub fn on_ready(self: &Arc<Self>, me: Id<UserMarker>) -> bool {
        // A reconnect's READY carries the same user: the set fails harmlessly.
        let _ = self.me.set(me);
        if self.ready.swap(true, Ordering::SeqCst) {
            tracing::info!(first = false, reason = "reconnect", "gateway: ready");
            return false;
        }
        tracing::info!(
            first = true,
            idle_cleanup = self.settings.channel.is_some(),
            dashboard = self.dashboard.is_some(),
            jobs = self.jobs.is_some(),
            "gateway: ready"
        );
        // The own channel is caught up from boot on, even before its first message.
        if let Some(channel) = self.settings.channel {
            self.marks
                .note(channel, crate::catch_up::snowflake_at(now_ms()));
        }
        if let Some(channel) = self.settings.channel {
            let bot = self.clone();
            tokio::spawn(async move {
                loop {
                    bot.clean_idle_threads(channel).await;
                    tokio::time::sleep(IDLE_CLEANUP_EVERY).await;
                }
            });
        }
        let bot = self.clone();
        tokio::spawn(async move {
            // A kept channel's dashboard (the marker's id) is the stored row `update` edits.
            bot.clear_main_channel().await;
            if let Some(dashboard) = &bot.dashboard {
                dashboard.update().await;
            }
        });
        if self.jobs.is_some() {
            // Held cards: not-sent rows back to Waiting, repainted to the restart row.
            let (cards, queue) = (self.cards.clone(), self.queue.clone());
            tokio::spawn(async move {
                let task = tokio::task::spawn_blocking(move || {
                    crate::held_message::boot_repaint(&cards, &queue)
                });
                if let Err(error) = task.await {
                    tracing::error!(op = "held_message", %error, next = "boot goes on", "held: restart reset task failed");
                }
            });
        }
        self.start_approvals();
        self.start_health_report();
        self.start_gate_remind();
        self.start_state_sync();
        self.start_auth_alert();
        self.start_git_guard();
        self.start_idle_restart();
        self.start_update_loop();
        tokio::spawn(self.queue.clone().stats_loop(EDIT_STATS_EVERY));
        let bot = self.clone();
        tokio::spawn(async move { bot.outbox.run_loop(&bot.out).await });
        let live = self.shared.live.clone();
        tokio::spawn(async move { live.sweep().await });
        if let Some(jobs) = self.jobs.clone() {
            tokio::spawn(async move {
                jobs.sweep_gates().await;
                let recovered = jobs.recover_pending().await;
                // ROADMAP §2: a goal loop a restart left ON and idle starts again.
                jobs.resume_goal_loops().await;
                recovered
            });
        }
        let turns = self
            .turns
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(mut turns) = turns {
            let bot = self.clone();
            tokio::spawn(async move {
                while let Some(turn) = turns.recv().await {
                    bot.dispatcher.handle(Input::Turn(turn)).await;
                }
            });
        }
        true
    }

    /// One gateway message to dispatch (dispatch filters it there).
    /// After a reconnect: every channel heard is read after its mark over REST and each message
    /// goes through [`Self::on_message`], oldest first (`crate::catch_up`). The gateway's own
    /// copies are dropped by dispatch's `Seen`.
    pub fn catch_up(self: &Arc<Self>, reason: &'static str) {
        let bot = self.clone();
        tokio::spawn(async move { bot.run_catch_up(reason).await });
    }

    /// [`Self::catch_up`], awaited; returns how many messages it fed in.
    pub async fn run_catch_up(&self, reason: &'static str) -> usize {
        let marks = self.marks.all();
        let mut fed = 0;
        for (channel, after) in &marks {
            let mut found = match self
                .out
                .messages_after(*channel, *after, crate::catch_up::PAGE)
                .await
            {
                Ok(found) => found,
                Err(error) => {
                    tracing::warn!(%channel, %error, reason, "gateway: catch-up read failed");
                    // 404 `Unknown Channel` (10003): the thread was deleted while the bot was down.
                    if matches!(
                        &error,
                        crate::out::Error::Http {
                            status: 404,
                            code: Some(10003),
                            ..
                        }
                    ) {
                        self.close_task(channel.get(), "catch-up 404");
                    }
                    continue;
                }
            };
            found.retain(|m| m.id > *after);
            found.sort_by_key(|m| m.id);
            for message in found {
                let mine = self.me.get() == Some(&message.author.id);
                self.marks.note(message.channel_id, message.id);
                if mine {
                    continue;
                }
                tracing::info!(
                    channel = %message.channel_id,
                    message_id = message.id.get(),
                    reason,
                    "gateway: missed message caught up"
                );
                fed += 1;
                self.on_message(message).await;
            }
        }
        tracing::info!(
            reason,
            channels = marks.len(),
            count = fed,
            "gateway: catch-up done"
        );
        fed
    }

    async fn on_message(&self, message: Message) {
        self.marks.note(message.channel_id, message.id);
        let own: Vec<Attachment> = message.attachments.iter().map(Attachment::from).collect();
        let forwarded = attachments::forwarded(&message);
        let material = !own.is_empty() || !forwarded.is_empty();
        let from_me = self.me.get() == Some(&message.author.id);
        let owner = self.settings.owner == Some(message.author.id);
        if from_me {
            // Every bot reply echoes back here: per-message noise.
            tracing::debug!(
                channel = %message.channel_id,
                len = message.content.len(),
                "gateway: own message received"
            );
        } else {
            tracing::info!(
                channel = %message.channel_id,
                owner,
                len = message.content.len(),
                preview = %crate::log_preview(&message.content),
                attachments = own.len(),
                forwarded = forwarded.len(),
                "gateway: message received"
            );
        }
        if let Some(jobs) = &self.jobs {
            jobs.stash_material(message.id.get(), own.clone(), forwarded.clone());
        }
        let incoming = Incoming {
            id: message.id,
            channel: message.channel_id,
            parent: self.parent(message.channel_id).await,
            author: message.author.id,
            own: from_me,
            content: message.content,
            material,
            // Dispatch puts the caption first.
            title: material.then(|| attachments::title_fallback("", &own, &forwarded)),
        };
        self.dispatcher.handle(Input::Message(incoming)).await;
    }

    /// `channel`'s parent when it is a thread: none for the own channel, else what THREAD_CREATE
    /// or one lookup taught. A failed lookup counts as none and is retried next message.
    async fn parent(&self, channel: Id<ChannelMarker>) -> Option<Id<ChannelMarker>> {
        if self.settings.channel == Some(channel) {
            return None;
        }
        let known = self.parents().get(&channel).copied();
        if let Some(parent) = known {
            return parent;
        }
        match self.out.thread_parent(channel).await {
            Ok(parent) => {
                self.parents().insert(channel, parent);
                parent
            }
            Err(error) => {
                tracing::warn!(
                    %channel,
                    %error,
                    reason = "treated as no thread; retried next message",
                    "gateway: thread parent lookup failed"
                );
                None
            }
        }
    }

    fn parents(&self) -> MutexGuard<'_, HashMap<Id<ChannelMarker>, Option<Id<ChannelMarker>>>> {
        self.parents.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A fresh restart marker keeps the own channel
    /// and hands back its dashboard message; else the channel is purged when
    /// `CLEAR_MAIN_CHANNEL_ON_START` is on. The marker is consumed either way.
    pub async fn clear_main_channel(&self) -> Option<Id<MessageMarker>> {
        let marker = match store::open(&self.db, &[crate::MIGRATIONS]) {
            Ok(mut conn) => consume_marker(&mut conn, now_s()),
            Err(error) => {
                tracing::warn!(
                    %error,
                    reason = "db not opened; purge decides alone",
                    "boot: restart marker not read"
                );
                None
            }
        };
        if let Some(marker) = marker {
            tracing::info!(
                outcome = "kept",
                reason = %marker.reason,
                dashboard = ?marker.dashboard_message.map(Id::get),
                "boot: start purge"
            );
            return marker.dashboard_message;
        }
        match self.settings.channel {
            Some(channel) if self.settings.clear_on_start => {
                self.purge(channel).await;
            }
            channel => tracing::info!(
                outcome = "skipped",
                reason = if channel.is_none() {
                    "no own channel"
                } else {
                    "CLEAR_MAIN_CHANNEL_ON_START off"
                },
                "boot: start purge"
            ),
        }
        None
    }

    /// The boot's start purge: [`purge_channel`] on this bot's out.
    pub async fn purge(&self, channel: Id<ChannelMarker>) -> usize {
        purge_channel(&self.out, channel).await
    }

    /// Idle thread cleanup (thread half): deletes
    /// every thread under `channel` idle for `THREAD_IDLE_DELETE_DAYS`. Returns (deleted,
    /// failed); None when the listing failed.
    pub async fn clean_idle_threads(&self, channel: Id<ChannelMarker>) -> Option<(usize, usize)> {
        let threads = match crate::thread_presence::listed(&self.out, channel).await {
            Ok(threads) => threads,
            Err(error) => {
                tracing::warn!(
                    %channel,
                    %error,
                    outcome = "skipped",
                    reason = "thread listing failed",
                    "lifecycle: idle cleanup"
                );
                return None;
            }
        };
        let (mut deleted, mut failed) = (0, 0);
        let mut gone = std::collections::HashSet::new();
        let idle = idle_threads(&threads, now_ms(), self.settings.idle_days);
        let running =
            |t: &Id<ChannelMarker>| self.jobs.as_ref().is_some_and(|j| j.is_running(t.get()));
        for thread in idle {
            if running(&thread) {
                tracing::info!(
                    channel = %thread,
                    outcome = "skipped",
                    reason = "job running",
                    "lifecycle: idle thread"
                );
                continue;
            }
            match self.out.delete_channel(thread).await {
                Ok(()) => {
                    deleted += 1;
                    gone.insert(thread.get());
                    tracing::info!(channel = %thread, outcome = "deleted", "lifecycle: idle thread");
                    if let Some(jobs) = &self.jobs {
                        jobs.end_memory_session(thread.get(), "thread deleted");
                    }
                }
                Err(error) => {
                    failed += 1;
                    tracing::warn!(
                        channel = %thread,
                        %error,
                        outcome = "error",
                        "lifecycle: idle thread"
                    );
                }
            }
        }
        tracing::info!(
            %channel,
            threads = threads.len(),
            days = self.settings.idle_days,
            deleted,
            failed,
            "lifecycle: idle cleanup"
        );
        // Session dirs of threads that still exist, the channel and running jobs stay.
        let mut keep: std::collections::HashSet<u64> = threads
            .iter()
            .map(|t| t.id.get())
            .filter(|id| !gone.contains(id))
            .collect();
        keep.insert(channel.get());
        keep.extend(self.jobs.iter().flat_map(|jobs| jobs.running_channels()));
        self.prune_storage(keep).await;
        Some((deleted, failed))
    }

    /// The storage half of the daily cleanup (`crate::storage_cleanup`), off the async thread.
    async fn prune_storage(&self, keep: std::collections::HashSet<u64>) {
        let Some(data_dir) = self.db.parent().map(Path::to_path_buf) else {
            tracing::warn!(reason = "no data dir", "storage-cleanup: skipped");
            return;
        };
        let plan = crate::storage_cleanup::Plan {
            data_dir,
            ..self.settings.storage.clone()
        };
        let db = self.db.clone();
        let pruned = tokio::task::spawn_blocking(move || {
            let conn = store::open(&db, &[crate::MIGRATIONS])?;
            Ok::<_, StoreError>(crate::storage_cleanup::prune_storage(
                &conn,
                &keep,
                &plan,
                now_s(),
            ))
        })
        .await;
        match pruned {
            Ok(Ok(_)) => {}
            Ok(Err(error)) => tracing::error!(%error, "storage-cleanup: store unreadable"),
            Err(error) => tracing::error!(%error, "storage-cleanup: task failed"),
        }
    }

    /// Boot: the idle self-restart + RAM/CPU monitor (`crate::idle_restart`), one tick a
    /// minute; off when both `idle_restart_min` and `ram_alert_mb` are 0.
    fn start_idle_restart(self: &Arc<Self>) {
        let s = self.settings.idle.clone();
        if s.idle_restart_min <= 0 && s.ram_alert_mb <= 0 {
            tracing::info!(
                reason = "idle_restart_min=0, ram_alert_mb=0",
                "idle_restart: off"
            );
            return;
        }
        let ledger = match store::open(&self.db, &[crate::MIGRATIONS]) {
            Ok(conn) => crate::idle_restart::Ledger::new(crate::loop_runs::LoopRuns::new(conn)),
            Err(error) => {
                tracing::error!(%error, "idle_restart: not started");
                return;
            }
        };
        tracing::info!(
            idle_restart_min = s.idle_restart_min,
            ram_alert_mb = s.ram_alert_mb,
            ram_action = ?s.ram_action,
            ram_restart_idle_min = s.ram_restart_idle_min,
            "idle_restart: on"
        );
        let bot = self.clone();
        tokio::spawn(async move { bot.idle_loop(s, ledger).await });
    }

    /// What counts as busy now (`crate::idle_restart::busy_reasons`); `started` = the jobs'
    /// started total at the last tick.
    fn busy_inputs(&self, started: &mut u64) -> crate::idle_restart::BusyInputs {
        let jobs = self.jobs.as_deref();
        let total = jobs.map_or(0, |j| j.started_total());
        let job_started = total != *started;
        *started = total;
        crate::idle_restart::BusyInputs {
            jobs_running: jobs.map_or(0, |j| j.running_channels().len()),
            job_started,
            child_pids: self.shared.procs.children.active_pids().len(),
            bg_checks: jobs.map_or(0, |j| j.bg_checks()),
            outbox_pending: self.outbox.pending().len(),
            edit_queue_busy: !self.queue.is_idle(),
            tasks: common::busy::active(),
        }
    }

    async fn idle_loop(
        &self,
        s: crate::idle_restart::Settings,
        ledger: crate::idle_restart::Ledger,
    ) {
        use crate::idle_restart::{CpuSampler, Decision, IdleMonitor, TICK_S, busy_reasons};
        let mut monitor =
            IdleMonitor::new(&s, now_s(), ledger.last_activity(), ledger.last_restart());
        let mut cpu = CpuSampler::default();
        let mut started = self.jobs.as_ref().map_or(0, |j| j.started_total());
        loop {
            tokio::time::sleep(Duration::from_secs(TICK_S)).await;
            let reasons = busy_reasons(&self.busy_inputs(&mut started));
            let (now, rss, cpu_pct) = (now_s(), common::process::rss_mb(), cpu.sample());
            if !reasons.is_empty() {
                ledger.activity(now);
                tracing::debug!(reasons = ?reasons, "idle_restart: busy");
            }
            let decisions = monitor.tick(now, !reasons.is_empty(), rss, cpu_pct);
            let baseline = monitor.baseline_mb().unwrap_or(rss);
            if decisions.contains(&Decision::CpuLog) {
                tracing::warn!(
                    cpu_pct = cpu_pct.round(),
                    rss_mb = rss.round(),
                    "idle_restart: idle but CPU hot"
                );
            }
            if decisions.contains(&Decision::RamLog) {
                tracing::warn!(
                    rss_mb = rss.round(),
                    baseline_mb = baseline.round(),
                    over_mb = (rss - baseline).round(),
                    "idle_restart: idle RAM over baseline"
                );
            }
            if decisions.contains(&Decision::RamWarn) {
                self.say_main(&crate::idle_restart::ram_warn_text(rss, baseline))
                    .await;
            }
            let reason = if decisions.contains(&Decision::RamRestart) {
                format!(
                    "ram {rss:.0}MB > baseline {baseline:.0}MB + {}MB",
                    s.ram_alert_mb
                )
            } else if decisions.contains(&Decision::RestartIdle) {
                format!("idle {} min", s.idle_restart_min)
            } else {
                continue;
            };
            tracing::warn!(
                reason = %reason,
                rss_mb = rss.round(),
                cpu_pct = cpu_pct.round(),
                "idle_restart: self-restart"
            );
            ledger.restarted(now);
            let dashboard = self.dashboard.as_ref().and_then(|d| d.message());
            match self.restart_now(true, dashboard, &reason) {
                Ok(()) => return,
                Err(error) => tracing::error!(%error, "idle_restart: restart failed"),
            }
        }
    }

    /// Boot (first READY): `.old` from the last swap deleted, jobs parked for it replayed, then
    /// the drain-then-swap loop (`crate::update`, docs/update.md), one tick per 10 s.
    fn start_update_loop(self: &Arc<Self>) {
        let Some(jobs) = self.jobs.clone() else {
            return;
        };
        let exe = match std::env::current_exe() {
            Ok(exe) => exe,
            Err(error) => {
                tracing::error!(%error, "update: own exe unknown; loop not started");
                return;
            }
        };
        let queue = match store::open(&self.db, &[crate::MIGRATIONS]) {
            Ok(conn) => Arc::new(crate::update::Queue::new(conn)),
            Err(error) => {
                tracing::error!(%error, "update: store unreadable; loop not started");
                return;
            }
        };
        crate::update::remove_old(&exe);
        jobs.replay(&queue);
        tracing::info!(exe = %exe.display(), tick_s = crate::update::TICK_S, "update: loop on");
        let bot = self.clone();
        tokio::spawn(async move {
            bot.announce_update(&queue, crate::VERSION).await;
            bot.update_loop(exe, queue, jobs).await
        });
    }

    /// Successor boot (owner 2026-11-18): the predecessor's draining notice is deleted and
    /// replaced by "updated to `version`". Nothing stored = no update happened, nothing said.
    pub async fn announce_update(&self, queue: &crate::update::Queue, version: &str) {
        let notice = match queue.take_notice() {
            Ok(Some(notice)) => notice,
            Ok(None) => return,
            Err(error) => {
                tracing::warn!(%error, next = "no updated notice", "update: draining notice unreadable");
                return;
            }
        };
        if let Err(error) = self.out.delete(notice.message).await {
            tracing::warn!(channel = notice.message.channel.get(), message_id = notice.message.message.get(), %error, next = "updated notice still sent", "update: draining notice not deleted");
        }
        let text = crate::update::updated_notice(&notice.from, version);
        let sent = self
            .out
            .send(
                notice.message.channel,
                &crate::out::Message {
                    content: text,
                    ..crate::out::Message::default()
                },
            )
            .await;
        match sent {
            Ok(id) => {
                tracing::info!(from = %notice.from, to = version, staged = %notice.to, message_id = id.get(), "update: updated notice sent")
            }
            Err(error) => {
                tracing::warn!(%error, from = %notice.from, to = version, "update: updated notice not sent")
            }
        }
    }

    async fn update_loop(&self, exe: PathBuf, queue: Arc<crate::update::Queue>, jobs: Arc<Jobs>) {
        let mut tick = crate::update::Tick::new(jobs.started_total());
        loop {
            tokio::time::sleep(Duration::from_secs(crate::update::TICK_S)).await;
            if self
                .update_tick(&exe, &queue, &jobs, &mut tick, now_s())
                .await
            {
                return;
            }
        }
    }

    /// One update-loop tick for `exe` (docs/update.md); true = the restart was handed over and
    /// this instance stops.
    pub async fn update_tick(
        &self,
        exe: &Path,
        queue: &Arc<crate::update::Queue>,
        jobs: &Arc<Jobs>,
        tick: &mut crate::update::Tick,
        now: f64,
    ) -> bool {
        use crate::update::{Action, Phase, decide};
        let at = crate::update::staged_at(exe);
        let staged = at.is_some() && at != tick.failed;
        let reasons = crate::idle_restart::busy_reasons(&self.busy_inputs(&mut tick.started));
        match decide(tick.phase, staged, !reasons.is_empty(), now) {
            Action::None => {}
            Action::BeginDrain => {
                tracing::info!(staged = %crate::update::staged(exe).display(), busy = ?reasons, "update: staged; draining");
                jobs.begin_drain(queue.clone());
                tick.phase = Phase::Draining {
                    since: now,
                    warned: now,
                };
                let staged_exe = exe.to_path_buf();
                let to =
                    tokio::task::spawn_blocking(move || crate::update::staged_version(&staged_exe))
                        .await
                        .ok()
                        .flatten()
                        .unwrap_or_else(|| "?".to_owned());
                tracing::info!(from = crate::VERSION, to = %to, "update: versions");
                self.post_draining_notice(queue, &reasons, &to).await;
            }
            Action::Wait { warn } => {
                if let (true, Phase::Draining { since, .. }) = (warn, tick.phase) {
                    tracing::warn!(busy = ?reasons, draining_min = ((now - since) / 60.0).round(), "update: still draining");
                    tick.phase = Phase::Draining { since, warned: now };
                }
            }
            Action::Cancel => {
                tracing::info!(reason = "staged build gone", "update: drain cancelled");
                tick.phase = Phase::Normal;
                // silent-ok: the notice is dropped; a store error only means the successor may say "updated"
                let _ = queue.take_notice();
                jobs.end_drain();
            }
            Action::Swap => {
                tick.phase = Phase::Normal;
                if let Err(error) = crate::update::swap(exe) {
                    tracing::error!(%error, exe = %exe.display(), next = "old exe kept, parked jobs start", "update: swap failed");
                    tick.failed = at;
                    // silent-ok: no swap happened, so no "updated" notice at the next boot
                    let _ = queue.take_notice();
                    jobs.end_drain();
                    self.say_main(&crate::update::failed_notice(&error.to_string()))
                        .await;
                    return false;
                }
                let dashboard = self.dashboard.as_ref().and_then(|d| d.message());
                if self.restart_now(true, dashboard, "update").is_ok() {
                    return true;
                }
                // `restart_now` logged it; the swapped-in exe boots at the next restart.
                jobs.end_drain();
            }
        }
        false
    }

    /// The draining notice in the main channel, its id stored for the successor
    /// ([`Bot::announce_update`]).
    async fn post_draining_notice(&self, queue: &crate::update::Queue, busy: &[&str], to: &str) {
        let Some(channel) = self.settings.channel else {
            tracing::warn!(
                reason = "no main channel",
                "update: draining notice skipped"
            );
            return;
        };
        let message = crate::out::Message {
            content: crate::update::draining_notice(busy, crate::VERSION, to),
            ..crate::out::Message::default()
        };
        let id = match self.out.send(channel, &message).await {
            Ok(id) => id,
            Err(error) => {
                tracing::warn!(%error, "update: draining notice not sent");
                return;
            }
        };
        let notice = crate::update::Notice {
            message: crate::out::MessageRef {
                channel,
                message: id,
            },
            from: crate::VERSION.to_owned(),
            to: to.to_owned(),
        };
        if let Err(error) = queue.save_notice(&notice) {
            tracing::warn!(%error, next = "successor says nothing", "update: draining notice not stored");
        }
    }

    /// A plain message to the main channel (chunked); a failure only warns.
    async fn say_main(&self, text: &str) {
        say(&self.out, self.settings.channel, text, "idle_restart").await;
    }

    /// Breakaway self-restart then [`run`] returns.
    /// `keep_main_channel` writes the marker (with `dashboard`): the successor skips the start
    /// purge. A failed spawn keeps this instance running and returns the error.
    pub fn restart_now(
        &self,
        keep_main_channel: bool,
        dashboard: Option<Id<MessageMarker>>,
        reason: &str,
    ) -> io::Result<()> {
        tracing::info!(
            reason,
            keep_main_channel,
            dashboard = ?dashboard.map(Id::get),
            "lifecycle: restart"
        );
        // Any restart takes a staged build (dashboard 🔁 while draining = swap now; docs/update.md).
        if let Ok(exe) = std::env::current_exe()
            && crate::update::staged_at(&exe).is_some()
            && let Err(error) = crate::update::swap(&exe)
        {
            tracing::error!(%error, next = "restart on the old exe", "update: swap failed");
        }
        let result = restart(&mut LiveRestart(self), keep_main_channel, dashboard, reason);
        match &result {
            Ok(()) => {
                tracing::info!(outcome = "ok", reason, "lifecycle: restart handed over");
                self.shutdown.notify_one();
            }
            Err(error) => tracing::error!(
                outcome = "error",
                %error,
                reason,
                "lifecycle: restart failed; this instance keeps running"
            ),
        }
        result
    }
}

/// Channel purge, unlimited and bulk: newest first, messages younger than
/// 14 days in bulk, older ones one by one, 1 s between pages. The first failure stops it.
/// Returns how many went. Callers: the boot purge ([`Bot::purge`]) and the dashboard 🔄
/// (`crate::dashboard`; owner 2026-11-20: refresh clears the channel like a restart does).
pub async fn purge_channel(out: &Out, channel: Id<ChannelMarker>) -> usize {
    let started = Instant::now();
    let mut deleted = 0;
    let mut before = None;
    loop {
        let page = match out.message_ids(channel, before, PAGE).await {
            Ok(page) => page,
            Err(error) => {
                tracing::warn!(
                    %channel,
                    %error,
                    count = deleted,
                    ms = ms(started),
                    reason = "history page failed; purge stopped",
                    "purge: failed"
                );
                return deleted;
            }
        };
        for step in plan_purge(&page, now_ms()) {
            let result = match &step {
                PurgeStep::Bulk(messages) => out.delete_messages(channel, messages).await,
                PurgeStep::Single(message) => {
                    let target = MessageRef {
                        channel,
                        message: *message,
                    };
                    out.delete(target).await
                }
            };
            if let Err(error) = result {
                tracing::warn!(
                    %channel,
                    %error,
                    count = deleted,
                    ms = ms(started),
                    reason = "delete failed; purge stopped",
                    "purge: failed"
                );
                return deleted;
            }
            deleted += step.len();
        }
        if page.len() < usize::from(PAGE) {
            break;
        }
        before = page.last().copied();
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    tracing::info!(
        %channel,
        outcome = "ok",
        count = deleted,
        ms = ms(started),
        "purge: done"
    );
    deleted
}

/// One delete call of a purge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PurgeStep {
    /// 2..=100 messages younger than 14 days.
    Bulk(Vec<Id<MessageMarker>>),
    Single(Id<MessageMarker>),
}

impl PurgeStep {
    fn len(&self) -> usize {
        match self {
            Self::Bulk(messages) => messages.len(),
            Self::Single(_) => 1,
        }
    }
}

/// The delete calls for one history page (newest first): the young prefix
/// in bulk (one alone singly), every older message singly.
pub fn plan_purge(page: &[Id<MessageMarker>], now_ms: u64) -> Vec<PurgeStep> {
    let floor = now_ms
        .saturating_sub(BULK_MAX_AGE_MS)
        .saturating_sub(DISCORD_EPOCH_MS)
        << 22;
    let young = page.iter().take_while(|id| id.get() >= floor).count();
    let mut steps = match young {
        0 => Vec::new(),
        1 => vec![PurgeStep::Single(page[0])],
        _ => vec![PurgeStep::Bulk(page[..young].to_vec())],
    };
    steps.extend(page[young..].iter().copied().map(PurgeStep::Single));
    steps
}

/// Threads whose last message (none yet: their
/// creation) is strictly older than `days`, in input order.
pub fn idle_threads(threads: &[ThreadInfo], now_ms: u64, days: i64) -> Vec<Id<ChannelMarker>> {
    let window = u64::try_from(days).unwrap_or(0).saturating_mul(86_400_000);
    let cutoff = now_ms.saturating_sub(window);
    threads
        .iter()
        .filter(|thread| {
            snowflake_ms(thread.last_message.map_or(thread.id.get(), Id::get)) < cutoff
        })
        .map(|thread| thread.id)
        .collect()
}

/// The restart marker (one row).
#[derive(Debug, Clone, PartialEq)]
pub struct Marker {
    pub dashboard_message: Option<Id<MessageMarker>>,
    pub reason: String,
    /// Unix seconds when it was written.
    pub at: f64,
}

/// Replaces any earlier marker.
pub fn write_marker(
    conn: &mut Connection,
    dashboard: Option<Id<MessageMarker>>,
    reason: &str,
    now: f64,
) -> rusqlite::Result<()> {
    let body = json!({
        "dashboard_message_id": dashboard.map(Id::get),
        "reason": reason,
        "at": now,
    })
    .to_string();
    store::write(conn, |tx| {
        tx.execute(
            "INSERT OR REPLACE INTO restart_marker (id, body) VALUES (1, ?1)",
            rusqlite::params![body],
        )
        .map(drop)
    })
}

/// Read once, then gone. Older than
/// [`MARKER_MAX_AGE_S`] or unreadable: none.
pub fn consume_marker(conn: &mut Connection, now: f64) -> Option<Marker> {
    let read = store::write(conn, |tx| {
        let body = tx
            .query_row("SELECT body FROM restart_marker", [], |row| {
                row.get::<_, String>(0)
            })
            .optional()?;
        tx.execute("DELETE FROM restart_marker", [])?;
        Ok(body)
    });
    let body = match read {
        Ok(body) => body?,
        Err(error) => {
            tracing::warn!(%error, reason = "counted as none", "boot: restart marker not read");
            return None;
        }
    };
    let parsed = serde_json::from_str::<Value>(&body).ok().and_then(|value| {
        let at = value.get("at").and_then(Value::as_f64)?;
        Some((value, at))
    });
    let Some((value, at)) = parsed else {
        tracing::warn!(
            len = body.len(),
            reason = "unparsable; counted as none",
            "boot: restart marker not read"
        );
        return None;
    };
    if now - at > MARKER_MAX_AGE_S {
        tracing::info!(
            age_s = now - at,
            reason = "older than MARKER_MAX_AGE_S; counted as none",
            "boot: restart marker stale"
        );
        return None;
    }
    Some(Marker {
        dashboard_message: value
            .get("dashboard_message_id")
            .and_then(Value::as_u64)
            .and_then(Id::new_checked),
        reason: value
            .get("reason")
            .and_then(Value::as_str)
            // silent-ok: optional marker field; absent reason is an empty string
            .unwrap_or_default()
            .to_owned(),
        at,
    })
}

/// The steps of a restart; [`restart`] runs them in order. Tests fake them.
pub trait RestartOps {
    fn write_marker(
        &mut self,
        dashboard: Option<Id<MessageMarker>>,
        reason: &str,
    ) -> Result<(), String>;
    fn kill_children(&mut self);
    fn spawn(&mut self) -> io::Result<()>;
    fn release_lock(&mut self);
}

/// The restart: marker (only when the channel is kept; a lost
/// marker costs a purge, never the restart), children killed, successor spawned, lock
/// released. A failed spawn returns before the lock goes, so this instance keeps running.
pub fn restart(
    ops: &mut impl RestartOps,
    keep_main_channel: bool,
    dashboard: Option<Id<MessageMarker>>,
    reason: &str,
) -> io::Result<()> {
    if keep_main_channel && let Err(error) = ops.write_marker(dashboard, reason) {
        tracing::warn!(
            %error,
            reason = "successor will purge the main channel",
            "lifecycle: restart marker not written"
        );
    }
    ops.kill_children();
    if let Err(error) = ops.spawn() {
        tracing::warn!(%error, outcome = "error", "lifecycle: successor spawn");
        return Err(error);
    }
    tracing::info!(outcome = "ok", "lifecycle: successor spawn");
    ops.release_lock();
    Ok(())
}

struct LiveRestart<'a>(&'a Bot);

impl RestartOps for LiveRestart<'_> {
    fn write_marker(
        &mut self,
        dashboard: Option<Id<MessageMarker>>,
        reason: &str,
    ) -> Result<(), String> {
        let mut conn =
            store::open(&self.0.db, &[crate::MIGRATIONS]).map_err(|err| err.to_string())?;
        write_marker(&mut conn, dashboard, reason, now_s()).map_err(|err| err.to_string())
    }

    /// Every registered backend child tree, then every
    /// other process of the bot job, which stops killing on close so the successor outlives us.
    fn kill_children(&mut self) {
        self.0.shared.procs.children.kill_all_active();
        common::process::release_bot_job();
    }

    fn spawn(&mut self) -> io::Result<()> {
        (self.0.spawn)(self.0.settings.show_tool_consoles)
    }

    fn release_lock(&mut self) {
        drop(
            self.0
                .lock
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take(),
        );
    }
}

/// The tray menu (docs/tray.md).
impl crate::tray::TrayTarget for Bot {
    /// Kill the backend children, release the lock, stop the bot. The
    /// tray then quits and the process exits.
    fn tray_exit(&self) {
        let killed = self.shared.procs.children.active_pids().len();
        tracing::info!(children = killed, "tray: exit");
        self.shared.procs.children.kill_all_active();
        drop(
            self.lock
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take(),
        );
        self.shutdown.notify_one();
    }

    fn tray_restart(&self) -> io::Result<()> {
        self.restart_now(false, None, "tray")
    }
}

/// Hidden flag of the windowless relaunch (M9.8, docs/lifecycle.md#hidden-start): the child
/// never relaunches again.
pub const HIDDEN_ARG: &str = "--hidden-relaunch";

/// True when the bot started in a visible console it owns alone (logon task, Explorer
/// double-click): Windows Terminal hosts that console as a tab `SW_HIDE` cannot reach (Open 24),
/// so the bot starts itself again windowless and exits. A console shared with the owner's
/// terminal (`attached` > 1), an unknown count (0), a `CREATE_NO_WINDOW` console (no window),
/// `show_tool_consoles` and an already relaunched run all stay.
pub fn needs_hidden_relaunch(
    has_window: bool,
    attached: u32,
    show_tool_consoles: bool,
    relaunched: bool,
) -> bool {
    has_window && attached == 1 && !show_tool_consoles && !relaunched
}

/// The relaunch's arguments: this run's own plus [`HIDDEN_ARG`] once.
pub fn hidden_relaunch_args(args: impl IntoIterator<Item = OsString>) -> Vec<OsString> {
    let mut kept: Vec<OsString> = args.into_iter().filter(|arg| arg != HIDDEN_ARG).collect();
    kept.push(OsString::from(HIDDEN_ARG));
    kept
}

/// Called by `main` before the lock: when [`needs_hidden_relaunch`] holds, start this exe
/// windowless ([`successor_flags`]`(false)`, out of the job) and return true (the caller exits
/// 0); a failed spawn logs and returns false, so the bot runs on in the visible console.
pub fn relaunch_hidden_if_shown(show_tool_consoles: bool, relaunched: bool) -> bool {
    relaunch_hidden_with(
        console::console_state(),
        show_tool_consoles,
        relaunched,
        std::env::args_os().skip(1).collect(),
        &mut |args| spawn_self(args, false),
    )
}

/// [`relaunch_hidden_if_shown`] over an injected console state, args and spawn (test seam).
pub fn relaunch_hidden_with(
    (has_window, attached): (bool, u32),
    show_tool_consoles: bool,
    relaunched: bool,
    args: Vec<OsString>,
    spawn: &mut dyn FnMut(Vec<OsString>) -> io::Result<()>,
) -> bool {
    if !needs_hidden_relaunch(has_window, attached, show_tool_consoles, relaunched) {
        tracing::info!(
            has_window,
            attached,
            relaunched,
            "boot: hidden relaunch skipped"
        );
        return false;
    }
    match spawn(hidden_relaunch_args(args)) {
        Ok(()) => {
            tracing::info!(
                attached,
                "boot: hidden relaunch started; this console exits"
            );
            true
        }
        Err(error) => {
            tracing::warn!(%error, reason = "spawn failed; running in the visible console", "boot: hidden relaunch failed");
            false
        }
    }
}

/// Spawn the relaunch: this exe with [`relaunch_args`] and
/// [`successor_flags`], out of this process's Job Object when the job allows it.
fn spawn_successor(show_tool_consoles: bool) -> io::Result<()> {
    let args = relaunch_args(std::env::args_os().skip(1), std::process::id());
    spawn_self(args, show_tool_consoles)
}

/// This exe with `args` and [`successor_flags`], breaking out of the job when allowed.
fn spawn_self(args: Vec<OsString>, show_tool_consoles: bool) -> io::Result<()> {
    let inputs = ProgramInputs::default();
    let spec = SpawnSpec {
        program: &Program::SelfExe,
        inputs: &inputs,
        args,
        cwd: None,
        console: ConsoleMode::NoWindow,
        show_tool_consoles,
    };
    let mut command = std_command(&spec).map_err(|err| io::Error::other(err.to_string()))?;
    command.stdout(Stdio::null()).stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
        let flags = successor_flags(show_tool_consoles);
        command.creation_flags(flags | CREATE_BREAKAWAY_FROM_JOB);
        match command.spawn() {
            Ok(_) => return Ok(()),
            Err(error) => tracing::warn!(
                %error,
                reason = "breakaway refused; retrying inside the job",
                "lifecycle: successor spawn retry"
            ),
        }
        command.creation_flags(flags);
    }
    command.spawn().map(drop)
}

/// The successor's Win32 creation flags, before `CREATE_BREAKAWAY_FROM_JOB`: own process group
/// and own console, windowless unless `show_tool_consoles`. Never `DETACHED_PROCESS`: it voids `CREATE_NO_WINDOW`, and the console the successor then allocates
/// opens in Windows Terminal, which no hide reaches (live L2.7; docs/architecture.md#lifecycle).
pub fn successor_flags(show_tool_consoles: bool) -> u32 {
    const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let console = if show_tool_consoles {
        CREATE_NEW_CONSOLE
    } else {
        CREATE_NO_WINDOW
    };
    CREATE_NEW_PROCESS_GROUP | console
}

/// The successor's arguments: this instance's own minus any `--wait-pid`, plus
/// `--wait-pid <pid>`.
pub fn relaunch_args(args: impl IntoIterator<Item = OsString>, pid: u32) -> Vec<OsString> {
    let inline = format!("{WAIT_PID_ARG}=");
    let mut kept = Vec::new();
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        if arg == WAIT_PID_ARG {
            args.next();
        } else if !arg.to_str().is_some_and(|arg| arg.starts_with(&inline)) {
            kept.push(arg);
        }
    }
    kept.extend([
        OsString::from(WAIT_PID_ARG),
        OsString::from(pid.to_string()),
    ]);
    kept
}

/// Polls `alive(pid)` every `poll` until it is false (true) or `timeout` passed (false).
pub async fn wait_for_exit(
    pid: u32,
    alive: impl Fn(u32) -> bool,
    timeout: Duration,
    poll: Duration,
) -> bool {
    let deadline = tokio::time::Instant::now() + timeout;
    while alive(pid) {
        if tokio::time::Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(poll).await;
    }
    true
}

/// This exe's lowercased file name, as [`live_proc`] reports images.
fn own_image() -> Option<String> {
    let exe = std::env::current_exe()
        .map_err(|e| {
            tracing::warn!(error = %e, reason = "own image unknown", "lifecycle: current exe unavailable");
        })
        .ok()?;
    Some(exe.file_name()?.to_string_lossy().to_lowercase())
}

/// A plain message to `channel` (the main channel), chunked; `what` names the sender in the
/// log. False when there is no channel or a send fails (warned; the rest is not sent).
async fn say(
    out: &Out,
    channel: Option<Id<ChannelMarker>>,
    text: &str,
    what: &'static str,
) -> bool {
    let Some(channel) = channel else {
        tracing::warn!(
            what,
            reason = "no main channel",
            "lifecycle: main message skipped"
        );
        return false;
    };
    for part in crate::out::chunk_text(text, crate::out::DISCORD_MAX) {
        let message = crate::out::Message {
            content: part,
            ..crate::out::Message::default()
        };
        if let Err(error) = out.send(channel, &message).await {
            tracing::warn!(%error, what, "lifecycle: main message not sent");
            return false;
        }
    }
    true
}

/// A boot loop's `send` (health, state sync, git guard): [`say`] from its own copy of `out`.
fn notice(
    out: Out,
    channel: Option<Id<ChannelMarker>>,
    what: &'static str,
) -> impl Fn(String) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>
+ Send
+ Sync
+ 'static {
    move |text| {
        let out = out.clone();
        Box::pin(async move {
            say(&out, channel, &text, what).await;
        })
    }
}

fn snowflake_ms(id: u64) -> u64 {
    (id >> 22) + DISCORD_EPOCH_MS
}

fn now_ms() -> u64 {
    common::clock::millis_i64().unsigned_abs()
}

use common::clock::secs_f64 as now_s;
