//! The bot's half of the orchestrator kill-switch (ROADMAP M4, docs/orchestrator.md#kill-switch):
//! a harness turn that ends in a policy violation (exit 5, a `policy_violation` event) gets a ⛔
//! notice, then a resume turn ([`crate::dispatch::TurnKind::PolicyResume`]) while the strike is
//! below `[orchestrator] strikes_before_owner`, else an owner gate card ([`GATE_KIND`]).
//!
//! The strike count has ONE source: the line count of `<session dir>/orchestrator/violations.jsonl`
//! ([`strike_count`]), which the harness appends and numbers itself; [`reset_strikes`] archives the
//! file when the owner writes again, so the harness counts from 1 again. Every renderer reads the
//! number from the `policy_violation` event of that turn ([`Violation::strike`]).

pub mod phase;

use std::path::Path;

use serde_json::Value;

use crate::dispatch::TurnKind;
use crate::gate::{Gate, GateStore};
use crate::t;

/// `[orchestrator] enabled` (O.M7b): Anvil threads run the orchestrator role.
pub const ENABLED_KEY: common::config::keys::BoolKey = common::config::keys::ORCHESTRATOR_ENABLED;

/// The agent an Anvil turn runs; [`mode`] resolves it (docs/orchestrator.md#mode).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    /// One agent (`base3`) with every tool and no role guard.
    #[default]
    Direct,
    /// The orchestrator role: plans, briefs role sub-agents, verifies (ROADMAP M7).
    Orchestrator,
}

impl Mode {
    /// The harness `--agent` id (`harness::argv`).
    pub fn agent(self) -> &'static str {
        match self {
            Mode::Direct => crate::harness::AGENT,
            Mode::Orchestrator => "orchestrator",
        }
    }

    /// The label every renderer shows (dashboard mode line, job card model line).
    pub fn label(self) -> &'static str {
        match self {
            Mode::Direct => "Direct",
            Mode::Orchestrator => "Orchestrator",
        }
    }
}

/// The ONE resolver of a thread's mode: the dashboard mode line, the job card, `harness::argv
/// --agent` and the multi-item block all read it. Orchestrator = `[orchestrator] enabled` on an
/// Anvil backend (`anvil`, `anvil:<profile>`; D1: claude/agy stay direct). A card thread (`card_job::bind`) is
/// always Direct: the model edits `repo_path` itself, orchestrator children would work in
/// worktrees of the wrong repo. D2: no per-thread toggle, so the thread's backend is its only
/// other input. `profile_ok` = the thread's profile has no `orchestrator = false`
/// (`common::config::profiles::ORCHESTRATOR_KEY`); false = Direct.
pub fn mode(enabled: bool, backend: &str, card: bool, profile_ok: bool) -> Mode {
    if enabled && !card && profile_ok && crate::harness::backend_profile(backend).is_some() {
        Mode::Orchestrator
    } else {
        Mode::Direct
    }
}

/// The dashboard's `🎼 Mode` line: the default a NEW thread on `backend` gets (no thread yet, no
/// per-thread pick; a thread's own settings card may change it, G-P5); `None` = the backend has
/// no mode (claude, agy).
pub fn dashboard_line(enabled: bool, backend: &str, profile_ok: bool) -> Option<String> {
    crate::harness::backend_profile(backend)?;
    let label = mode(enabled, backend, false, profile_ok).label();
    Some(t!(
        th: format!("🎼 โหมด thread ใหม่: **{label}**"),
        en: format!("🎼 New thread mode: **{label}**"),
    ))
}

/// `gates.kind` of the strike-limit card.
pub const GATE_KIND: &str = "orchestrator_strike";
const VIOLATIONS_DIR: &str = "orchestrator";
const VIOLATIONS_FILE: &str = "violations.jsonl";
// lang-ok: the Thai arms of the two options, also matched against a stored gate answer
const RESUME_TH: &str = "ทำต่อพร้อมคำเตือน";
const RESUME_EN: &str = "Resume with the warning";
// lang-ok: the Thai arm of the stop option, also matched against a stored gate answer
const STOP_TH: &str = "หยุดงานนี้";
const STOP_EN: &str = "Stop the task";

/// What the bot does after a violation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Next {
    /// Queue a `PolicyResume` turn with the warning.
    Resume,
    /// The strike limit: no resume, the gate card asks the owner.
    Owner,
    /// The harness could not restore the denied change: no resume, the gate card asks the owner.
    Quarantine,
}

impl Next {
    /// The `next=` log value.
    pub fn as_str(self) -> &'static str {
        match self {
            Next::Resume => "resume",
            Next::Owner => "owner",
            Next::Quarantine => "quarantine",
        }
    }
}

/// One violation as a turn's output reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Violation {
    pub role: String,
    pub tool: String,
    pub paths: Vec<String>,
    pub classes: Vec<String>,
    pub layer: u8,
    /// Lines in `violations.jsonl`, this one included.
    pub strike: u32,
    /// `[orchestrator] strikes_before_owner`.
    pub of: u32,
    pub restored: bool,
    pub quarantined: bool,
}

fn strings(v: &Value, key: &str) -> Vec<String> {
    v[key]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|s| s.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default() // silent-ok: a missing list reads as empty
}

/// Every violation of one harness turn, and whether the turn was stopped for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnViolations {
    /// The `policy_violation` events in order; never empty.
    pub events: Vec<Violation>,
    /// `run_result` output type `policy_violation`: the harness stopped the turn. `false` = the
    /// refusals were soft and the model recovered in the turn (no resume, no gate).
    pub hard: bool,
}

impl TurnViolations {
    /// The violations in a harness turn's stdout: every `policy_violation` event; a hard stop with
    /// no event (an older harness) reads the `run_result`, its strike from the trailing
    /// `(strike n)`. Hard = the `run_result` is a `policy_violation` or there is no `run_result`
    /// line; a normal `run_result` = soft. `None` = no violation.
    pub fn from_stdout(stdout: &str, of: u32) -> Option<Self> {
        let mut events = Vec::new();
        let mut from_result = None;
        let mut ended = false;
        for line in stdout.lines() {
            // silent-ok: non-JSON lines are plain output, not events
            let Ok(e) = serde_json::from_str::<Value>(line.trim()) else {
                continue;
            };
            match e["type"].as_str() {
                Some("policy_violation") => {
                    let text = |k: &str| e[k].as_str().unwrap_or_default().to_string(); // silent-ok: absent field = empty
                    events.push(Violation {
                        role: text("role"),
                        tool: text("tool"),
                        paths: strings(&e, "paths"),
                        classes: strings(&e, "classes"),
                        layer: e["layer"].as_u64().unwrap_or(2) as u8, // silent-ok: layer 2 = the pre-call guard
                        strike: e["strike"].as_u64().unwrap_or(1).max(1) as u32, // silent-ok: a line was written, so >= 1
                        of,
                        restored: e["restored"].as_bool().unwrap_or(false), // silent-ok: absent = nothing was restored
                        quarantined: e["quarantined"].as_bool().unwrap_or(false), // silent-ok: absent = not quarantined
                    });
                }
                Some("run_result") if e["output"]["type"] != "policy_violation" => ended = true,
                Some("run_result") => {
                    ended = true;
                    let message = e["output"]["message"].as_str().unwrap_or_default(); // silent-ok: absent message = no strike text
                    let strike = message
                        .rsplit_once("(strike ")
                        .and_then(|(_, n)| n.trim_end_matches(')').trim().parse::<u32>().ok())
                        .unwrap_or(1) // silent-ok: no count in the text = the first strike
                        .max(1);
                    from_result = Some(Violation {
                        role: "orchestrator".into(),
                        tool: String::new(),
                        paths: Vec::new(),
                        classes: Vec::new(),
                        layer: 2,
                        strike,
                        of,
                        restored: false,
                        quarantined: false,
                    });
                }
                _ => {}
            }
        }
        // No run_result at all (the harness died or was cut after a refusal): it never recovered.
        let hard = from_result.is_some() || !ended;
        if events.is_empty() {
            events.extend(from_result);
        }
        (!events.is_empty()).then_some(Self { events, hard })
    }

    /// The turn's last violation: its strike is the thread's count.
    pub fn last(&self) -> &Violation {
        self.events
            .last()
            .expect("TurnViolations::events is never empty")
    }

    /// What follows the turn: `None` = soft (recovered, nothing queued); a hard stop follows its
    /// last violation ([`Violation::next`]).
    pub fn next(&self) -> Option<Next> {
        self.hard.then(|| self.last().next())
    }
}

impl Violation {
    /// The last violation of a harness turn's stdout ([`TurnViolations::from_stdout`]).
    pub fn from_stdout(stdout: &str, of: u32) -> Option<Self> {
        TurnViolations::from_stdout(stdout, of).map(|t| t.last().clone())
    }

    /// What follows this violation.
    pub fn next(&self) -> Next {
        if self.quarantined {
            Next::Quarantine
        } else if self.strike >= self.of {
            Next::Owner
        } else {
            Next::Resume
        }
    }

    fn paths_text(&self) -> String {
        if self.paths.is_empty() {
            "-".into()
        } else {
            common::text::cap_list(&self.paths)
        }
    }

    fn classes_text(&self) -> String {
        if self.classes.is_empty() {
            "-".into()
        } else {
            self.classes.join(", ")
        }
    }
}

/// The ⛔ notice posted in the thread (follows the UI language).
pub fn notice(v: &Violation) -> String {
    let (paths, classes) = (v.paths_text(), v.classes_text());
    let (n, of, layer) = (v.strike, v.of, v.layer);
    let (state, next) = (state_text(v), next_text(v));
    t!(
        th: format!("⛔ {} ถูกบล็อก: {} บน {paths} (class: {classes}, layer {layer}) — {state}; strike {n}/{of}\n{next}", v.role, v.tool),
        en: format!("⛔ {} was blocked: {} on {paths} (class: {classes}, layer {layer}) — {state}; strike {n}/{of}\n{next}", v.role, v.tool)
    )
}

/// What happened to the denied change of `v` (UI language).
fn state_text(v: &Violation) -> &'static str {
    if v.quarantined {
        t!(
            th: "restore ไม่สำเร็จ — แก้ไฟล์ค้างอยู่ ต้องให้เจ้าของตรวจ",
            en: "the change could not be restored — files may be left modified, the owner must check"
        )
    } else if v.restored {
        t!(th: "ย้อนการแก้กลับแล้ว", en: "the change was restored")
    } else if v.layer >= 4 {
        t!(
            th: "ยังย้อนการแก้ไม่ครบ — คำสั่งเบื้องหลังยังถือไฟล์อยู่ ระบบจะย้อนให้ตอนจบเทิร์นโดยไม่นับ strike เพิ่ม",
            en: "not restored yet — a background command still holds the files; the turn-end check restores them without a new strike"
        )
    } else {
        t!(th: "ยังไม่มีอะไรถูกเขียน", en: "nothing was written")
    }
}

/// What the bot does after `v` (UI language).
fn next_text(v: &Violation) -> &'static str {
    match v.next() {
        Next::Resume => t!(
            th: "ส่งคำเตือนให้ orchestrator แล้วทำต่อ",
            en: "sending the warning to the orchestrator and resuming"
        ),
        Next::Owner | Next::Quarantine => t!(
            th: "หยุดรอการตัดสินของเจ้าของ (การ์ดด้านล่าง)",
            en: "stopped, waiting for the owner (card below)"
        ),
    }
}

/// The turn's one ⛔ notice: a hard stop with one event posts its [`notice`]; otherwise it lists
/// the refusals, the union of their paths and classes and the last strike, then (hard) the last
/// event's state and next step or (soft) that the model recovered.
pub fn turn_notice(t: &TurnViolations) -> String {
    if t.hard && t.events.len() == 1 {
        return notice(t.last());
    }
    let mut paths: Vec<&str> = Vec::new();
    let mut classes: Vec<&str> = Vec::new();
    for v in &t.events {
        for p in &v.paths {
            if !paths.contains(&p.as_str()) {
                paths.push(p);
            }
        }
        for c in &v.classes {
            if !classes.contains(&c.as_str()) {
                classes.push(c);
            }
        }
    }
    let or_dash = |l: &[&str]| {
        if l.is_empty() {
            "-".to_string()
        } else {
            common::text::cap_list(l)
        }
    };
    let (paths, classes) = (or_dash(&paths), or_dash(&classes));
    let (count, last) = (t.events.len(), t.last());
    let (role, n, of) = (&last.role, last.strike, last.of);
    if t.hard {
        let (state, next) = (state_text(last), next_text(last));
        return t!(
            th: format!("⛔ {role} ถูกบล็อก {count} ครั้งในเทิร์นนี้ บน {paths} (class: {classes}) — ครั้งสุดท้าย: {state}; strike ล่าสุด {n}/{of}\n{next}"),
            en: format!("⛔ {role} hit {count} refusals this turn on {paths} (class: {classes}) — last one: {state}; last strike {n}/{of}\n{next}")
        );
    }
    t!(
        th: format!("⛔ {role} ถูกบล็อก {count} ครั้งในเทิร์นนี้ บน {paths} (class: {classes}); strike ล่าสุด {n}/{of}\nโมเดลแก้ทางเองในเทิร์นแล้ว ไม่ต้องทำต่อให้"),
        en: format!("⛔ {role} hit {count} refusals this turn on {paths} (class: {classes}); last strike {n}/{of}\nthe model recovered in the turn, no resume needed")
    )
}

/// The resume turn's prompt: the English warning (backend prompts never follow the UI language).
pub fn resume_prompt(v: &Violation) -> String {
    let state = if v.restored {
        "the change was restored"
    } else if v.layer >= 4 {
        "not restored yet, a background command still holds the files; the turn-end check restores them without a new strike"
    } else {
        "nothing was written"
    };
    format!(
        "[POLICY VIOLATION — strike {n} of {of}]\n\
         Role: {role}. Blocked: {tool} on {paths} (class: {classes}).\n\
         Detected by: layer {layer}. State: {state}.\n\
         Your turn was stopped by the system and resumed with this note.\n\
         Rule: the orchestrator never changes source, test, script, build, schema or CI files — not with file tools, not through the shell, not through git.\n\
         Do instead: delegate the change to a coder (agent {{agent: \"coder\", cwd: \"new\", brief: {{work_item, kind: \"new\", ...}}}}, or send_message {{to: <the item's coder>, brief: {{kind: \"revision\", ...}}}}), then continue.\n\
         Continue the task from where you were stopped.",
        n = v.strike,
        of = v.of,
        role = v.role,
        tool = v.tool,
        paths = v.paths_text(),
        classes = v.classes_text(),
        layer = v.layer,
    )
}

/// The gate card's resume option (UI language).
pub fn resume_option() -> &'static str {
    t!(th: RESUME_TH, en: RESUME_EN)
}

/// The gate card's stop option (UI language).
pub fn stop_option() -> &'static str {
    t!(th: STOP_TH, en: STOP_EN)
}

/// A stored gate answer as a decision: `Some(true)` resume, `Some(false)` stop, `None` neither.
/// Either language: the card may have been posted before a language switch.
pub fn answer(text: &str) -> Option<bool> {
    let text = text.trim();
    if text == RESUME_TH || text == RESUME_EN {
        Some(true)
    } else if text == STOP_TH || text == STOP_EN {
        Some(false)
    } else {
        None
    }
}

/// The strike card's question.
pub fn gate_question(v: &Violation) -> String {
    let (paths, classes) = (v.paths_text(), v.classes_text());
    let (n, of) = (v.strike, v.of);
    if v.quarantined {
        t!(
            th: format!("⛔ restore การแก้ของ {} ไม่สำเร็จ ({} บน {paths}, class: {classes}) — ตรวจไฟล์ก่อน แล้วเลือก: ทำต่อพร้อมคำเตือน หรือหยุดงานนี้", v.role, v.tool),
            en: format!("⛔ restoring {}'s change failed ({} on {paths}, class: {classes}) — check the files, then choose: resume with the warning or stop the task", v.role, v.tool)
        )
    } else {
        t!(
            th: format!("⛔ {} ละเมิดกฎครบ {n}/{of} ครั้ง ({} บน {paths}, class: {classes}) — งานหยุดอยู่ จะทำต่อพร้อมคำเตือน หรือหยุดงานนี้?", v.role, v.tool),
            en: format!("⛔ {} broke the rules {n}/{of} times ({} on {paths}, class: {classes}) — the task is stopped; resume with the warning or stop it?", v.role, v.tool)
        )
    }
}

/// The gate's `resume_when` (English: it rides the answer's resume block to the model): the
/// warning for a resume answer, a stop order for the other.
pub fn gate_resume_when(v: &Violation) -> String {
    format!(
        "If the owner answered to resume, continue with this warning in mind:\n{}\n\
         If the owner answered to stop, do not continue the task: acknowledge in one line and wait.",
        resume_prompt(v)
    )
}

/// Opens the strike card for `channel` under `repo_key`.
pub fn open_gate(
    gates: &GateStore,
    repo_key: &str,
    channel: u64,
    v: &Violation,
) -> Result<Gate, crate::gate::GateError> {
    gates.open(
        repo_key,
        channel,
        &gate_question(v),
        &[resume_option().to_string(), stop_option().to_string()],
        &gate_resume_when(v),
        GATE_KIND,
    )
}

/// Violation lines in the thread's `violations.jsonl`: the strike the next violation would follow.
pub fn strike_count(session_dir: &Path) -> u32 {
    std::fs::read_to_string(session_dir.join(VIOLATIONS_DIR).join(VIOLATIONS_FILE))
        .map(|t| t.lines().filter(|l| !l.trim().is_empty()).count() as u32)
        .unwrap_or(0) // silent-ok: no file = no strike yet
}

/// Only the owner's own message starts a thread's strikes over: a resume, a loop or a card turn
/// keeps them (an answered strike card runs as an owner turn).
pub fn resets_strikes(kind: TurnKind) -> bool {
    kind == TurnKind::Owner
}

/// Archives `violations.jsonl` as `violations-<unix ms>.jsonl` so the harness counts from 1
/// again; `true` = a file was archived. A failed rename is logged (the count then carries on).
pub fn reset_strikes(session_dir: &Path) -> bool {
    let dir = session_dir.join(VIOLATIONS_DIR);
    let file = dir.join(VIOLATIONS_FILE);
    if !file.is_file() {
        return false;
    }
    let ms = common::clock::secs_i64() * 1000;
    let archive = dir.join(format!("violations-{ms}.jsonl"));
    match std::fs::rename(&file, &archive) {
        Ok(()) => {
            tracing::info!(op = "orchestrator.reset", path = %file.display(), archive = %archive.display(), "orchestrator: strikes reset by the owner's message");
            true
        }
        Err(error) => {
            tracing::error!(op = "orchestrator.reset", path = %file.display(), %error, next = "strikes keep counting", "orchestrator: strikes not reset");
            false
        }
    }
}

/// Logs the owner's answer to a strike card. The answer itself reaches the thread as the owner's
/// next turn (button and typed reply both: `gate_card::press`, `Replies::answer`), which resets
/// the strikes ([`resets_strikes`]); a stop answer reads "Stop the task" to the model.
pub fn attach(gates: &GateStore) {
    gates.set_answer_hook(std::sync::Arc::new(|gate: &Gate| {
        if gate.kind != GATE_KIND {
            return;
        }
        let picked = gate.answer.as_deref().unwrap_or_default(); // silent-ok: a resolved gate always has an answer
        tracing::info!(op = "orchestrator.gate_answer", channel = gate.channel_id, gate = %gate.id, resume = ?answer(picked), "orchestrator: strike gate answered");
    }));
}
