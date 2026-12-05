//! Capability registry + health checks: docs/health-report.md.
//!
//! The registry lists what this bot ships; the health checks run at boot (failures posted
//! once) and every [`HEALTH_INTERVAL`] after (only a check that broke or healed is posted).

use std::collections::HashMap;
use std::future::Future;
use std::io;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use common::config::Settings;
use common::paths::Paths;
use common::process::program::Program;

use crate::backends;
use crate::lifecycle::BootSettings;
use crate::t;

/// How often the health loop re-runs the checks.
pub const HEALTH_INTERVAL: Duration = Duration::from_secs(6 * 3600);
/// The disk check fails below this many free bytes on the data dir's volume.
pub const MIN_FREE_BYTES: u64 = 1024 * 1024 * 1024;
const MB: u64 = 1024 * 1024;

/// One shipped feature: where its code and its doc live (repo-relative).
#[derive(Debug, Clone, Copy)]
pub struct Capability {
    pub id: &'static str,
    /// `shipped` or `experimental`.
    pub status: &'static str,
    pub module: &'static str,
    pub doc: &'static str,
}

const fn cap(
    id: &'static str,
    status: &'static str,
    module: &'static str,
    doc: &'static str,
) -> Capability {
    Capability {
        id,
        status,
        module,
        doc,
    }
}

/// The wired features only; an id joins when its feature is wired (quota, receipt, lease).
pub const CAPABILITIES: &[Capability] = &[
    cap("goal", "shipped", "crates/bot/src/goal.rs", "docs/goal.md"),
    cap("gate", "shipped", "crates/bot/src/gate.rs", "docs/gate.md"),
    cap(
        "preference",
        "experimental",
        "crates/bot/src/preference.rs",
        "docs/preferences.md",
    ),
    cap(
        "self_repair",
        "experimental",
        "crates/bot/src/self_repair.rs",
        "docs/self-repair.md",
    ),
    cap(
        "health",
        "experimental",
        "crates/bot/src/capabilities.rs",
        "docs/health-report.md",
    ),
    cap(
        "report",
        "experimental",
        "crates/bot/src/report.rs",
        "docs/health-report.md",
    ),
    cap(
        "outbox",
        "experimental",
        "crates/bot/src/out/outbox.rs",
        "docs/out.md",
    ),
    cap(
        "repetition",
        "experimental",
        "crates/bot/src/repetition.rs",
        "docs/jobs.md",
    ),
    cap(
        "job_phase",
        "experimental",
        "crates/bot/src/job_phase.rs",
        "docs/jobs.md",
    ),
    cap(
        "verify_gate",
        "shipped",
        "crates/bot/src/verify_gate.rs",
        "docs/verify-gate.md",
    ),
    cap(
        "sloppy_guard",
        "shipped",
        "crates/bot/src/sloppy_guard.rs",
        "docs/sloppy-guard.md",
    ),
    cap(
        "experience",
        "shipped",
        "crates/memory/src/experience.rs",
        "docs/experience.md",
    ),
    cap(
        "codegraph",
        "shipped",
        "crates/common/src/codegraph.rs",
        "docs/codegraph.md",
    ),
    cap(
        "continuity",
        "shipped",
        "crates/memory/src/continuity.rs",
        "docs/continuity.md",
    ),
    cap(
        "sessionstore",
        "shipped",
        "crates/bot/src/session.rs",
        "docs/session.md",
    ),
    cap(
        "dashboard",
        "shipped",
        "crates/bot/src/dashboard.rs",
        "docs/dashboard.md",
    ),
    cap(
        "memory_api",
        "shipped",
        "crates/bot/src/memory_api.rs",
        "docs/memory-api.md",
    ),
    cap(
        "curated_memory",
        "shipped",
        "crates/memory/src/curated.rs",
        "docs/curated-memory.md",
    ),
    cap(
        "observer",
        "shipped",
        "crates/memory/src/observer.rs",
        "docs/observer.md",
    ),
    cap("ctx", "shipped", "crates/bot/src/ctx.rs", "docs/ctx.md"),
    cap(
        "skills",
        "shipped",
        "crates/bot/src/skills.rs",
        "docs/skills.md",
    ),
    cap(
        "live_progress",
        "shipped",
        "crates/bot/src/live_progress.rs",
        "docs/progress.md",
    ),
    cap(
        "harness",
        "shipped",
        "crates/harness/src/lib.rs",
        "docs/harness.md",
    ),
    cap(
        "router",
        "shipped",
        "crates/bot/src/router.rs",
        "docs/router.md",
    ),
    cap(
        "error_webhook",
        "shipped",
        "crates/common/src/error_webhook.rs",
        "docs/error-webhook.md",
    ),
];

/// `Warn` = degraded but running (owner unset); `Error` = a feature is broken.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warn,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckResult {
    pub id: String,
    pub ok: bool,
    pub detail: String,
    pub severity: Severity,
}

impl CheckResult {
    pub fn new(id: &str, ok: bool, detail: impl Into<String>) -> Self {
        Self {
            id: id.to_owned(),
            ok,
            detail: detail.into(),
            severity: Severity::Error,
        }
    }
}

pub fn check_token(token: &str) -> CheckResult {
    let ok = !token.trim().is_empty() && token != "PASTE_YOUR_BOT_TOKEN_HERE";
    let detail = if ok {
        ""
    } else {
        "DISCORD_BOT_TOKEN is not set in config.toml"
    };
    CheckResult::new("token", ok, detail)
}

pub fn check_owner(owner_set: bool) -> CheckResult {
    let detail = if owner_set {
        ""
    } else {
        "DISCORD_OWNER_ID is not set: cards are not owner-gated"
    };
    CheckResult {
        severity: Severity::Warn,
        ..CheckResult::new("owner", owner_set, detail)
    }
}

/// Creates each dir, then writes and removes a probe file in it.
pub fn check_writable(dirs: &[PathBuf]) -> CheckResult {
    let failed: Vec<String> = dirs
        .iter()
        .filter_map(|dir| {
            probe_write(dir)
                .err()
                .map(|e| format!("{} ({:?})", dir.display(), e.kind()))
        })
        .collect();
    if failed.is_empty() {
        CheckResult::new("writable", true, "")
    } else {
        CheckResult::new(
            "writable",
            false,
            format!("cannot write: {}", failed.join("; ")),
        )
    }
}

fn probe_write(dir: &Path) -> io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let file = dir.join(format!(".health-{}", std::process::id()));
    std::fs::write(&file, b"ok")?;
    std::fs::remove_file(&file)
}

/// `free` reports the free bytes of `dir`'s volume ([`common::paths::free_bytes`] at boot).
pub fn check_disk(dir: &Path, free: impl Fn(&Path) -> io::Result<u64>) -> io::Result<CheckResult> {
    let bytes = free(dir)?;
    Ok(CheckResult::new(
        "disk",
        bytes >= MIN_FREE_BYTES,
        format!("{} MB free (need ≥ {} MB)", bytes / MB, MIN_FREE_BYTES / MB),
    ))
}

pub fn check_default_backend(backend: &str, cli_found: bool) -> CheckResult {
    let detail = if cli_found {
        String::new()
    } else {
        format!("default backend `{backend}` CLI not found")
    };
    CheckResult::new("default_backend", cli_found, detail)
}

/// Not in [`CHECK_IDS`] until bundled skills are supported (M7).
pub fn check_skills(found: bool) -> CheckResult {
    let detail = if found {
        ""
    } else {
        "bundled skills not found (self-repair missing)"
    };
    CheckResult::new("skills", found, detail)
}

/// A named check; `Err` or a panic becomes a failed result, never an aborted run.
pub type Check<'a> = (
    &'static str,
    Box<dyn Fn() -> Result<CheckResult, String> + 'a>,
);

pub fn run_checks(checks: &[Check<'_>]) -> Vec<CheckResult> {
    checks
        .iter()
        .map(|(id, check)| match catch_unwind(AssertUnwindSafe(check)) {
            Ok(Ok(result)) => result,
            Ok(Err(error)) => CheckResult::new(id, false, format!("check raised: {error}")),
            Err(panic) => {
                let message = panic
                    .downcast_ref::<&str>()
                    .map(|s| (*s).to_owned())
                    .or_else(|| panic.downcast_ref::<String>().cloned())
                    .unwrap_or_else(|| "unknown panic".to_owned());
                CheckResult::new(id, false, format!("check panicked: {message}"))
            }
        })
        .collect()
}

/// The ids [`Probe::run`] checks, in order.
pub const CHECK_IDS: [&str; 5] = ["token", "owner", "writable", "disk", "default_backend"];

/// What the checks read, resolved once at boot.
pub struct Probe {
    pub token: String,
    pub owner_set: bool,
    /// Checked for writability; the first one's volume for free space.
    pub data_dirs: Vec<PathBuf>,
    /// The default backend key ([`BootSettings::backend`]).
    pub backend: String,
    /// True when `backend`'s CLI resolves (built-in backends always do).
    pub cli: Box<dyn Fn(&str) -> bool + Send + Sync>,
    pub free: fn(&Path) -> io::Result<u64>,
}

impl Probe {
    pub fn from_settings(boot: &BootSettings, settings: &Settings, paths: &Paths) -> Self {
        let home = std::env::var_os("USERPROFILE")
            .or_else(|| std::env::var_os("HOME"))
            .map(PathBuf::from);
        let exe = std::env::current_exe()
            .inspect_err(|e| {
                tracing::warn!(error = %e, reason = "exe dir lookup skipped", "capabilities: current exe unknown");
            })
            .ok();
        let inputs = backends::program_inputs(
            settings,
            exe.as_deref().and_then(Path::parent),
            home.as_deref(),
        );
        Self {
            token: boot.token.clone(),
            owner_set: boot.owner.is_some(),
            data_dirs: vec![
                paths.data_dir.clone(),
                crate::session::sessions_dir(&paths.data_dir),
            ],
            backend: boot.backend.to_owned(),
            cli: Box::new(move |backend| match backend {
                "claude" => Program::Claude.resolve(&inputs).is_ok(),
                crate::model_resolve::AGY => Program::Agy.resolve(&inputs).is_ok(),
                crate::model_resolve::GROK => Program::Grok.resolve(&inputs).is_ok(),
                crate::model_resolve::CODEX => Program::Codex.resolve(&inputs).is_ok(),
                _ => true,
            }),
            free: common::paths::free_bytes,
        }
    }

    /// Every check in [`CHECK_IDS`] order. Blocking (file I/O, PATH search).
    pub fn run(&self) -> Vec<CheckResult> {
        let disk_dir = self
            .data_dirs
            .first()
            .cloned()
            .unwrap_or_else(|| PathBuf::from("."));
        let checks: Vec<Check<'_>> = vec![
            ("token", Box::new(|| Ok(check_token(&self.token)))),
            ("owner", Box::new(|| Ok(check_owner(self.owner_set)))),
            ("writable", Box::new(|| Ok(check_writable(&self.data_dirs)))),
            (
                "disk",
                Box::new(move || check_disk(&disk_dir, self.free).map_err(|e| e.to_string())),
            ),
            (
                "default_backend",
                Box::new(|| {
                    Ok(check_default_backend(
                        &self.backend,
                        (self.cli)(&self.backend),
                    ))
                }),
            ),
        ];
        run_checks(&checks)
    }
}

fn line(result: &CheckResult) -> String {
    let icon = match result.severity {
        Severity::Warn => "⚠️",
        Severity::Error => "❌",
    };
    format!("• {icon} `{}`: {}", result.id, result.detail)
}

/// Every failure, or `None` when all pass.
pub fn boot_report(results: &[CheckResult]) -> Option<String> {
    let lines: Vec<String> = results.iter().filter(|r| !r.ok).map(line).collect();
    if lines.is_empty() {
        return None;
    }
    let lines = lines.join("\n");
    Some(t!(
        th: format!("🩺 health check ตอนเปิดบอท — มีปัญหา:\n{lines}"),
        en: format!("🩺 Health check at bot start — problems:\n{lines}")
    ))
}

pub fn states(results: &[CheckResult]) -> HashMap<String, bool> {
    results.iter().map(|r| (r.id.clone(), r.ok)).collect()
}

/// Checks that broke or healed since `previous`; an unseen id counts as healthy before.
pub fn change_report(previous: &HashMap<String, bool>, results: &[CheckResult]) -> Option<String> {
    let was_ok = |id: &str| previous.get(id).copied().unwrap_or(true);
    let mut lines: Vec<String> = results
        .iter()
        .filter(|r| !r.ok && was_ok(&r.id))
        .map(line)
        .collect();
    lines.extend(results.iter().filter(|r| r.ok && !was_ok(&r.id)).map(|r| {
        t!(
            th: format!("• ✅ `{}` กลับมาปกติ", r.id),
            en: format!("• ✅ `{}` is back to normal", r.id)
        )
    }));
    if lines.is_empty() {
        return None;
    }
    let lines = lines.join("\n");
    Some(t!(
        th: format!("🩺 health check — สถานะเปลี่ยน:\n{lines}"),
        en: format!("🩺 Health check — status changed:\n{lines}")
    ))
}

/// Failed checks as `"{id}: {detail}"` (the daily report's health lines).
pub fn failures(results: &[CheckResult]) -> Vec<String> {
    results
        .iter()
        .filter(|r| !r.ok)
        .map(|r| format!("{}: {}", r.id, r.detail))
        .collect()
}

async fn run_off_thread(probe: &Arc<Probe>, phase: &'static str) -> Vec<CheckResult> {
    let task = probe.clone();
    match tokio::task::spawn_blocking(move || task.run()).await {
        Ok(results) => {
            let failed: Vec<&str> = results
                .iter()
                .filter(|r| !r.ok)
                .map(|r| r.id.as_str())
                .collect();
            tracing::info!(phase, failed = ?failed, "health: run");
            results
        }
        Err(error) => {
            tracing::error!(phase, %error, "health: run crashed");
            Vec::new()
        }
    }
}

/// Boot run (failures sent once), then every `interval` (only changes sent). Never returns.
pub async fn health_loop<F, Fut>(probe: Arc<Probe>, interval: Duration, send: F)
where
    F: Fn(String) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = ()> + Send,
{
    let results = run_off_thread(&probe, "boot").await;
    if let Some(text) = boot_report(&results) {
        tracing::warn!(phase = "boot", "health: report sent");
        send(text).await;
    }
    let mut state = states(&results);
    loop {
        tokio::time::sleep(interval).await;
        let results = run_off_thread(&probe, "interval").await;
        if results.is_empty() {
            continue;
        }
        match change_report(&state, &results) {
            Some(text) => {
                tracing::warn!(phase = "interval", "health: report sent");
                send(text).await;
            }
            None => tracing::info!(phase = "interval", "health: no change"),
        }
        state = states(&results);
    }
}
