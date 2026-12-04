//! Idle self-restart + RAM/CPU monitor (docs/idle-restart.md).
//! [`IdleMonitor::tick`] is the pure decision; [`busy_reasons`] what counts as
//! busy; [`Ledger`] keeps the last activity and the last restart in bot.db (`loop_runs`) so a
//! restart fires once per idle period, not once per process.

use common::config::Settings as Config;
use common::config::keys::{self, IntKey, StrKey};

use crate::loop_runs::LoopRuns;
use crate::t;

pub const IDLE_RESTART_MIN_KEY: IntKey = keys::SAENGHARNESS_IDLE_RESTART_MIN;
pub const RAM_ALERT_MB_KEY: IntKey = keys::SAENGHARNESS_RAM_ALERT_MB;
pub const RAM_ALERT_ACTION_KEY: StrKey = keys::SAENGHARNESS_RAM_ALERT_ACTION;
pub const RAM_RESTART_IDLE_MIN_KEY: IntKey = keys::SAENGHARNESS_RAM_RESTART_IDLE_MIN;

/// Seconds between ticks.
pub const TICK_S: u64 = 60;
/// The RAM baseline is the rss this long after start (boot allocations settled).
pub const BASELINE_DELAY_S: f64 = 120.0;
pub const RAM_LOG_INTERVAL_S: f64 = 15.0 * 60.0;
pub const CPU_LOG_INTERVAL_S: f64 = 10.0 * 60.0;
/// Idle CPU at or over this percent is logged.
pub const CPU_HOT_PCT: f64 = 50.0;

const ACTIVITY_ROW: &str = "idle:activity";
const RESTART_ROW: &str = "idle:restart";

/// What a RAM alert does past the log line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RamAction {
    Log,
    Warn,
    Restart,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    /// Restart after this many idle minutes; 0 = off.
    pub idle_restart_min: i64,
    /// Alert when rss grows this many MB over the baseline; 0 = off.
    pub ram_alert_mb: i64,
    pub ram_action: RamAction,
    /// `Restart` action waits for this many idle minutes.
    pub ram_restart_idle_min: i64,
}

impl Settings {
    pub fn from_settings(settings: &Config) -> Self {
        let ram_action = match settings
            .str(RAM_ALERT_ACTION_KEY)
            .trim()
            .to_lowercase()
            .as_str()
        {
            "log" => RamAction::Log,
            "restart" => RamAction::Restart,
            "warn" | "" => RamAction::Warn,
            other => {
                tracing::warn!(
                    value = other,
                    "idle_restart: unknown ram_alert_action; warn"
                );
                RamAction::Warn
            }
        };
        Self {
            idle_restart_min: settings.int(IDLE_RESTART_MIN_KEY, 0, 100_000),
            ram_alert_mb: settings.int(RAM_ALERT_MB_KEY, 0, 1_000_000),
            ram_action,
            ram_restart_idle_min: settings.int(RAM_RESTART_IDLE_MIN_KEY, 0, 100_000),
        }
    }
}

/// One tick's decisions; a restart decision is final.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    RestartIdle,
    RamLog,
    RamWarn,
    RamRestart,
    CpuLog,
}

pub struct IdleMonitor {
    idle_restart_s: f64,
    ram_alert_mb: f64,
    ram_action: RamAction,
    ram_restart_idle_s: f64,
    started: f64,
    last_busy: f64,
    last_activity: Option<f64>,
    last_restart: Option<f64>,
    baseline: Option<f64>,
    ram_logged_at: f64,
    ram_warned: bool,
    cpu_logged_at: f64,
}

impl IdleMonitor {
    /// `last_activity` / `last_restart` come from the [`Ledger`] (earlier processes).
    pub fn new(
        settings: &Settings,
        started: f64,
        last_activity: Option<f64>,
        last_restart: Option<f64>,
    ) -> Self {
        Self {
            idle_restart_s: settings.idle_restart_min.max(0) as f64 * 60.0,
            ram_alert_mb: settings.ram_alert_mb.max(0) as f64,
            ram_action: settings.ram_action,
            ram_restart_idle_s: settings.ram_restart_idle_min.max(0) as f64 * 60.0,
            started,
            last_busy: started,
            last_activity,
            last_restart,
            baseline: None,
            ram_logged_at: f64::NEG_INFINITY,
            ram_warned: false,
            cpu_logged_at: f64::NEG_INFINITY,
        }
    }

    pub fn baseline_mb(&self) -> Option<f64> {
        self.baseline
    }

    /// No restart since the last activity (none recorded yet: the first one may fire).
    fn period_open(&self) -> bool {
        match (self.last_restart, self.last_activity) {
            (None, _) => true,
            (Some(restart), Some(activity)) => restart < activity,
            (Some(_), None) => false,
        }
    }

    pub fn tick(&mut self, now: f64, busy: bool, rss_mb: f64, cpu_pct: f64) -> Vec<Decision> {
        if self.baseline.is_none() && now - self.started >= BASELINE_DELAY_S {
            self.baseline = Some(rss_mb);
        }
        if busy {
            self.last_busy = now;
            self.last_activity = Some(now);
            return Vec::new();
        }
        let idle_s = now - self.last_busy;
        let mut out = Vec::new();
        if cpu_pct >= CPU_HOT_PCT && now - self.cpu_logged_at >= CPU_LOG_INTERVAL_S {
            self.cpu_logged_at = now;
            out.push(Decision::CpuLog);
        }
        if let Some(baseline) = self.baseline
            && self.ram_alert_mb > 0.0
            && rss_mb >= baseline + self.ram_alert_mb
        {
            if now - self.ram_logged_at >= RAM_LOG_INTERVAL_S {
                self.ram_logged_at = now;
                out.push(Decision::RamLog);
            }
            if self.ram_action == RamAction::Warn && !self.ram_warned {
                self.ram_warned = true;
                out.push(Decision::RamWarn);
            }
            if self.ram_action == RamAction::Restart && idle_s >= self.ram_restart_idle_s {
                out.push(Decision::RamRestart);
                return out;
            }
        }
        if self.idle_restart_s > 0.0 && idle_s >= self.idle_restart_s && self.period_open() {
            self.last_restart = Some(now);
            out.push(Decision::RestartIdle);
        }
        out
    }
}

/// What the loop samples each tick; [`busy_reasons`] names the busy ones.
#[derive(Clone, Debug, Default)]
pub struct BusyInputs {
    pub jobs_running: usize,
    /// A job started since the last tick (it may have ended already).
    pub job_started: bool,
    pub child_pids: usize,
    pub bg_checks: usize,
    pub outbox_pending: usize,
    pub edit_queue_busy: bool,
    /// [`common::busy::active`]: sync, consolidate, codegraph, warmup.
    pub tasks: Vec<&'static str>,
}

/// Why the bot is busy now; empty = idle.
pub fn busy_reasons(inputs: &BusyInputs) -> Vec<&'static str> {
    let flags = [
        (inputs.jobs_running > 0, "job"),
        (inputs.job_started, "job-started"),
        (inputs.child_pids > 0, "child"),
        (inputs.bg_checks > 0, "bg-check"),
        (inputs.outbox_pending > 0, "outbox"),
        (inputs.edit_queue_busy, "edit-queue"),
    ];
    let mut out: Vec<_> = flags
        .into_iter()
        .filter(|(on, _)| *on)
        .map(|(_, n)| n)
        .collect();
    out.extend(inputs.tasks.iter().copied());
    out
}

/// The last activity and last idle restart, in `loop_runs` (whole seconds).
pub struct Ledger {
    runs: LoopRuns,
}

impl Ledger {
    pub fn new(runs: LoopRuns) -> Self {
        Self { runs }
    }

    pub fn last_activity(&self) -> Option<f64> {
        self.runs.last(ACTIVITY_ROW).map(|t| t as f64)
    }

    pub fn last_restart(&self) -> Option<f64> {
        self.runs.last(RESTART_ROW).map(|t| t as f64)
    }

    pub fn activity(&self, now: f64) {
        self.runs.mark(ACTIVITY_ROW, now as i64);
    }

    pub fn restarted(&self, now: f64) {
        self.runs.mark(RESTART_ROW, now as i64);
    }
}

/// The main-channel RAM warning (`Warn` action), once per process.
pub fn ram_warn_text(rss: f64, baseline: f64) -> String {
    let delta = rss - baseline;
    t!(
        th: format!(
            "⚠️ RAM ของบอทสูงผิดปกติตอน idle: {rss:.0} MB (baseline {baseline:.0} MB, +{delta:.0} MB) — \
         กด 🔁 Restart บน dashboard ถ้าต้องการ หรือตั้ง `ram_alert_action = \"restart\"` ให้ restart เอง"
        ),
        en: format!(
            "⚠️ The bot's RAM is unusually high while idle: {rss:.0} MB (baseline {baseline:.0} MB, +{delta:.0} MB) — \
         press 🔁 Restart on the dashboard if you want, or set `ram_alert_action = \"restart\"` to restart by itself"
        )
    )
}

/// Process CPU percent between two samples (one core = 100).
pub struct CpuSampler {
    cpu: f64,
    wall: std::time::Instant,
}

impl Default for CpuSampler {
    fn default() -> Self {
        Self {
            cpu: common::process::cpu_time_s(),
            wall: std::time::Instant::now(),
        }
    }
}

impl CpuSampler {
    pub fn sample(&mut self) -> f64 {
        let (cpu, wall) = (common::process::cpu_time_s(), std::time::Instant::now());
        let pct = 100.0 * (cpu - self.cpu) / wall.duration_since(self.wall).as_secs_f64().max(1e-6);
        (self.cpu, self.wall) = (cpu, wall);
        pct
    }
}
