//! Which stage each job is in, for the status card and the "why was job X stuck?" log line.
//! The bot side is a stage label (`phase` guard);
//! the backend side is tracked per call (`backend_started`/`backend_finished`) because the
//! stdout file is deleted when the CLI exits, so its mtime cannot tell "answered" from "not
//! started". A running backend is judged by the watchdog's [`Snapshot`] when one is published.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::live_progress::span;
use crate::t;
use crate::watch::{Snapshot, dur};

/// A stage at least this long is logged as a WARNING; one of a second or more as INFO.
pub const SLOW_STAGE_S: f64 = 10.0;
const LOG_AFTER_S: f64 = 1.0;
/// A running backend without progress for this long is flagged 🟠.
pub const SILENT_S: f64 = 120.0;

/// The bot-side stage of a job.
#[derive(Clone, Debug, PartialEq)]
pub struct Phase {
    pub label: String,
    pub since: f64,
}

#[derive(Clone, Default)]
struct Backend {
    name: String,
    calls: u32,
    busy_s: f64,
    running: bool,
    started: f64,
    ended: f64,
    error: bool,
}

#[derive(Default)]
struct State {
    phases: HashMap<String, Phase>,
    backends: HashMap<String, Backend>,
}

type Clock = Box<dyn Fn() -> f64 + Send + Sync>;

/// Every job's stage and backend state; one per process.
pub struct JobPhases {
    clock: Clock,
    state: Mutex<State>,
}

impl Default for JobPhases {
    fn default() -> Self {
        Self::new()
    }
}

impl JobPhases {
    /// Wall clock (epoch seconds).
    pub fn new() -> Self {
        Self::with_clock(|| {
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0.0, |d| d.as_secs_f64())
        })
    }

    /// `clock` returns epoch seconds; tests inject a fake one.
    pub fn with_clock(clock: impl Fn() -> f64 + Send + Sync + 'static) -> Self {
        Self {
            clock: Box::new(clock),
            state: Mutex::new(State::default()),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn set_phase(&self, job_id: &str, label: &str) {
        let since = (self.clock)();
        let previous = self.lock().phases.insert(
            job_id.to_string(),
            Phase {
                label: label.to_string(),
                since,
            },
        );
        // Once per change: the same label set again (a retry loop) stays quiet.
        if previous.as_ref().is_none_or(|p| p.label != label) {
            tracing::info!(job = job_id, phase = label, "job: phase");
        }
    }

    pub fn get_phase(&self, job_id: &str) -> Option<Phase> {
        self.lock().phases.get(job_id).cloned()
    }

    /// Forgets the stage and the backend state.
    pub fn clear_phase(&self, job_id: &str) {
        let mut state = self.lock();
        let had = state.phases.remove(job_id).is_some();
        state.backends.remove(job_id);
        drop(state);
        if had {
            tracing::debug!(job = job_id, "job: phase cleared");
        }
    }

    /// A backend call began. Empty `job_id`: ignored.
    pub fn backend_started(&self, job_id: &str, name: &str) {
        if job_id.is_empty() {
            return;
        }
        let now = (self.clock)();
        let mut state = self.lock();
        let b = state.backends.entry(job_id.to_string()).or_default();
        b.name = name.to_string();
        b.running = true;
        b.started = now;
        b.error = false;
        b.calls += 1;
    }

    /// The running backend call ended; no running call: no-op.
    pub fn backend_finished(&self, job_id: &str, error: bool) {
        if job_id.is_empty() {
            return;
        }
        let now = (self.clock)();
        let mut state = self.lock();
        if let Some(b) = state.backends.get_mut(job_id)
            && b.running
        {
            b.running = false;
            b.ended = now;
            b.error = error;
            b.busy_s += now - b.started;
        }
    }

    /// Runs a bot-side stage under `label` until the guard drops; the outer stage comes back
    /// after, even on panic, and a slow stage is logged.
    pub fn phase(&self, job_id: &str, label: &str) -> PhaseGuard<'_> {
        let started = (self.clock)();
        let previous = self.lock().phases.insert(
            job_id.to_string(),
            Phase {
                label: label.to_string(),
                since: started,
            },
        );
        PhaseGuard {
            phases: self,
            job_id: job_id.to_string(),
            label: label.to_string(),
            started,
            previous,
        }
    }

    /// Up to two lines, the bot's stage and the backend's state:
    ///
    /// ```text
    /// 🤖 System: verify gate
    /// ✅ backend (Claude): Done 2m17s · busy 4m10s · 1 call
    /// ```
    ///
    /// `snap` = the job's published watchdog snapshot. None when nothing is known.
    pub fn status_line(
        &self,
        job_id: &str,
        output_file: Option<&Path>,
        snap: Option<&Snapshot>,
    ) -> Option<String> {
        let now = (self.clock)();
        let (phase, backend) = {
            let state = self.lock();
            (
                state.phases.get(job_id).cloned(),
                state.backends.get(job_id).cloned(),
            )
        };
        if phase.is_none() && backend.is_none() {
            return None;
        }
        let mut lines = Vec::new();
        if let Some(p) = phase {
            lines.push(
                t!(th: format!("🤖 ระบบ: {}", stage_text(&p.label)), en: format!("🤖 System: {}", p.label)),
            );
        }
        lines.push(backend_line(backend.as_ref(), output_file, now, snap));
        Some(lines.join("\n"))
    }
}

/// Restores the outer stage on drop and logs a slow stage.
pub struct PhaseGuard<'a> {
    phases: &'a JobPhases,
    job_id: String,
    label: String,
    started: f64,
    previous: Option<Phase>,
}

impl Drop for PhaseGuard<'_> {
    fn drop(&mut self) {
        {
            let mut state = self.phases.lock();
            match self.previous.take() {
                Some(p) => state.phases.insert(self.job_id.clone(), p),
                None => state.phases.remove(&self.job_id),
            };
        }
        let took = (self.phases.clock)() - self.started;
        let (id, label) = (self.job_id.as_str(), self.label.as_str());
        let ms = (took * 1000.0).round() as u64;
        if took >= SLOW_STAGE_S {
            tracing::warn!(job = id, stage = label, ms, "job: stage slow");
        } else if took >= LOG_AFTER_S {
            tracing::info!(job = id, stage = label, ms, "job: stage done");
        }
    }
}

/// A stage label in the UI language; the label itself stays English (logs, tests). Unknown
/// labels (a caller's own `phase` guard) pass through.
fn stage_text(label: &str) -> String {
    let find = |part: &str| -> String {
        let known: &str = match part {
            crate::jobs::WAITING_PHASE => t!(th: "รอ backend", en: part),
            "Sending result" => t!(th: "กำลังส่งผลลัพธ์", en: part),
            "new thread setup (default skills + rules)" => {
                t!(th: "ตั้งค่า thread ใหม่ (skill เริ่มต้น + กฎ)", en: part)
            }
            "carry-over from last thread" => t!(th: "สรุปต่อจาก thread ก่อน", en: part),
            _ => part,
        };
        known.to_owned()
    };
    let prepare = t!(th: "เตรียม prompt", en: "Preparing prompt");
    match label.strip_prefix("Preparing prompt") {
        Some("") => prepare.to_owned(),
        Some(rest) => match rest.strip_prefix(": ") {
            Some(detail) => format!("{prepare}: {}", find(detail)),
            None => label.to_owned(),
        },
        None => find(label),
    }
}

fn output_age(output_file: Option<&Path>, now: f64) -> Option<f64> {
    let modified = std::fs::metadata(output_file?).ok()?.modified().ok()?; // silent-ok: missing output file means unknown age, caller treats None as no output
    Some(now - modified.duration_since(UNIX_EPOCH).ok()?.as_secs_f64()) // silent-ok: pre-epoch mtime means unknown age
}

fn watched_line(head: &str, snap: &Snapshot, now: f64) -> String {
    let age = now - snap.last_progress;
    if age >= SILENT_S {
        let why = match snap.tool.as_deref().filter(|t| !t.is_empty()) {
            Some(tool) => {
                t!(th: format!("รอ tool `{tool}`"), en: format!("waiting on tool `{tool}`"))
            }
            None => t!(th: "ไม่มี progress", en: "no progress").to_string(),
        };
        let (age, limit) = (span(age), dur(snap.limit_s));
        return t!(
            th: format!("🟠 {head} · เงียบ {age} ({why} · หยุดที่ {limit})"),
            en: format!("🟠 {head} · Silent {age} ({why} · stops at {limit})"),
        );
    }
    if !snap.progressed {
        return t!(th: format!("🟡 {head} · ยังไม่มี output"), en: format!("🟡 {head} · No output yet"));
    }
    let age = span(age);
    t!(th: format!("🟢 {head} · กำลังทำ {age}"), en: format!("🟢 {head} · In progress {age}"))
}

fn backend_line(
    backend: Option<&Backend>,
    output_file: Option<&Path>,
    now: f64,
    snap: Option<&Snapshot>,
) -> String {
    let age = output_age(output_file, now);
    let Some(b) = backend else {
        return match age {
            Some(age) => {
                let age = span(age);
                t!(th: format!("📄 output ล่าสุด {age}"), en: format!("📄 Last output {age}"))
            }
            None => t!(th: "⏸ backend: ยังไม่เริ่ม", en: "⏸ backend: Not started").to_string(),
        };
    };
    let who = format!("backend ({})", b.name);
    let calls = b.calls;
    if b.running {
        let running = span(now - b.started);
        let head = t!(
            th: format!("{who} ครั้งที่ {calls}: รันมา {running}"),
            en: format!("{who} call {calls}: Running {running}"),
        );
        return match (snap, age) {
            (Some(snap), _) => watched_line(&head, snap, now),
            (None, None) => {
                t!(th: format!("🟡 {head} · ยังไม่มี output"), en: format!("🟡 {head} · No output yet"))
            }
            (None, Some(age)) if age >= SILENT_S => {
                let age = span(age);
                t!(th: format!("🟠 {head} · เงียบ {age}"), en: format!("🟠 {head} · Silent {age}"))
            }
            (None, Some(age)) => {
                let age = span(age);
                t!(th: format!("🟢 {head} · output ล่าสุด {age}"), en: format!("🟢 {head} · Last output {age}"))
            }
        };
    }
    let (ended, busy) = (span(now - b.ended), span(b.busy_s));
    let plural = if calls > 1 { "s" } else { "" };
    let tail = t!(
        th: format!("{ended} · ทำงาน {busy} · {calls} ครั้ง"),
        en: format!("{ended} · busy {busy} · {calls} call{plural}"),
    );
    if b.error {
        t!(th: format!("❌ {who}: ครั้งที่ {calls} error {tail}"), en: format!("❌ {who}: call {calls} error {tail}"))
    } else {
        t!(th: format!("✅ {who}: เสร็จ {tail}"), en: format!("✅ {who}: Done {tail}"))
    }
}
