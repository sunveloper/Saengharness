//! `!eval` text subcommands (docs/prompt-eval.md#commands).

use std::path::PathBuf;
use std::sync::Arc;

use serde_json::{Value, json};
use twilight_model::id::Id;
use twilight_model::id::marker::ChannelMarker;

use super::{COMMAND, EvalUi, Reply, backticked, stop_after, text};
use crate::claude::profile::{CLAUDE_MODEL_CHOICES, claude_effort_choices};
use crate::model_pick;
use crate::prompt_eval::run;
use crate::prompt_eval::{EvalState, MODE_CALIBRATION, MODE_SUITE, suite};
use crate::t;

impl EvalUi {
    // ── `!eval` text commands ─────────────────────────────────────

    fn slots_text(&self, s: &EvalState) -> String {
        let m = &self.store.models;
        let target = model_pick::choice_label(
            m,
            &s.target,
            s.target_model.as_deref(),
            s.target_effort.as_deref(),
        );
        let judge = model_pick::choice_label(
            m,
            &s.judge,
            s.judge_model.as_deref(),
            s.judge_effort.as_deref(),
        );
        t!(
            th: format!(
                "🧪 ตัวทดสอบ `{}` ({target}) · ตัวตรวจ `{}` ({judge})",
                s.target, s.judge
            ),
            en: format!(
                "🧪 target `{}` ({target}) · judge `{}` ({judge})",
                s.target, s.judge
            )
        )
    }

    /// Parse `!eval <args>` (the words after the command).
    pub fn command(&self, channel: u64, args: &str) -> Reply {
        let words: Vec<&str> = args.split_whitespace().collect();
        let Some(first) = words.first() else {
            return Reply::Card(self.card(channel));
        };
        let arg = first.to_lowercase();
        tracing::info!(channel, sub = %arg, "eval-ui: command");
        match arg.as_str() {
            "status" | "state" => Reply::Card(self.card(channel)),
            "start" | "run" | "go" => Reply::Start(MODE_SUITE),
            "calibrate" | "calib" | "calibration" => Reply::Start(MODE_CALIBRATION),
            "stop" | "cancel" | "halt" => Reply::Text(
                if run::request_stop(channel) {
                    stop_after()
                } else {
                    t!(
                        th: "ไม่มี eval รันอยู่ในเธรดนี้",
                        en: "No eval is running in this thread"
                    )
                }
                .into(),
            ),
            "promote" | "reference" | "ref" => Reply::Text(self.promote(&words[1..])),
            "arm" => Reply::Text(self.arm(channel, &words[1..])),
            "target" | "judge" | "model" | "effort" => {
                Reply::Text(self.setter(channel, &arg, words.get(1).copied()))
            }
            _ => Reply::Text(t!(
                th: format!(
                    "ใช้: `{COMMAND}` (การ์ด) · `{COMMAND} start|stop|calibrate` · `{COMMAND} promote <run-dir>` · \
                     `{COMMAND} arm <name> [target=..] [judge=..]` · `{COMMAND} target|judge <name>` · \
                     `{COMMAND} model|effort <value>`"
                ),
                en: format!(
                    "Usage: `{COMMAND}` (card) · `{COMMAND} start|stop|calibrate` · `{COMMAND} promote <run-dir>` · \
                     `{COMMAND} arm <name> [target=..] [judge=..]` · `{COMMAND} target|judge <name>` · \
                     `{COMMAND} model|effort <value>`"
                )
            )),
        }
    }

    fn setter(&self, channel: u64, arg: &str, value: Option<&str>) -> String {
        let (label, choices) = match arg {
            "target" => (
                t!(th: "backend ที่จะทดสอบ", en: "backend to test"),
                backticked(crate::dispatch::BACKENDS),
            ),
            "judge" => (
                t!(
                    th: "backend ที่จะตรวจ/ให้คะแนน",
                    en: "backend that judges/scores"
                ),
                backticked(crate::dispatch::BACKENDS),
            ),
            "model" => (
                t!(th: "โมเดลของตัวตรวจ", en: "judge model"),
                backticked(CLAUDE_MODEL_CHOICES.iter().map(|c| c.key)),
            ),
            _ => {
                let model = self
                    .store
                    .get_state(channel)
                    .judge_model
                    // silent-ok: Option judge model; absent shows the default effort choices
                    .unwrap_or_default();
                (
                    t!(th: "effort ของตัวตรวจ", en: "judge effort"),
                    backticked(claude_effort_choices(&model)),
                )
            }
        };
        let Some(value) = value.map(str::trim).filter(|v| !v.is_empty()) else {
            return t!(
                th: format!("ใช้: `{COMMAND} {arg} <value>` — {label}: {choices}"),
                en: format!("Usage: `{COMMAND} {arg} <value>` — {label}: {choices}")
            );
        };
        let written = match arg {
            "target" => self.store.set_target(channel, value),
            "judge" => self.store.set_judge(channel, value),
            "model" => self.store.set_judge_model(channel, value),
            _ => self.store.set_judge_effort(channel, value),
        };
        match written {
            Some(state) => self.slots_text(&state),
            None => t!(
                th: format!("❓ ไม่รู้จัก `{value}` — เลือกจาก: {choices}"),
                en: format!("❓ Unknown `{value}` — pick from: {choices}")
            ),
        }
    }

    fn promote(&self, args: &[&str]) -> String {
        let overwrite = args.contains(&"--overwrite");
        let Some(dir) = args.iter().find(|a| **a != "--overwrite") else {
            return t!(
                th: format!(
                    "ใช้: `{COMMAND} promote <run-dir> [--overwrite]` — เก็บผลงานในโฟลเดอร์นั้นไว้เป็น reference build สำหรับสอบเทียบ"
                ),
                en: format!(
                    "Usage: `{COMMAND} promote <run-dir> [--overwrite]` — keep the output in that folder as the reference build for calibration"
                )
            );
        };
        let path = PathBuf::from(dir);
        let path = if path.is_absolute() {
            path
        } else {
            self.cfg.runs_dir.join(path)
        };
        match suite::install_reference(&path, &self.cfg.suite_dir, overwrite) {
            Ok(dest) => {
                tracing::info!(run_dir = %path.display(), dest = %dest.display(), "eval-ui: reference promoted");
                t!(
                    th: format!(
                        "🎯 เก็บเป็น reference build แล้ว: `{}`\nสอบเทียบด้วย `{COMMAND} calibrate`",
                        dest.display()
                    ),
                    en: format!(
                        "🎯 Kept as the reference build: `{}`\nCalibrate with `{COMMAND} calibrate`",
                        dest.display()
                    )
                )
            }
            Err(e) => {
                tracing::warn!(run_dir = %path.display(), error = %e, "eval-ui: promote refused");
                format!("❌ {e}")
            }
        }
    }

    fn arm(&self, channel: u64, args: &[&str]) -> String {
        let arms = self.store.get_state(channel).arms;
        let usage = format!(
            "`{COMMAND} arm <name> [target=<backend>] [judge=<backend>] [model=<m>] [effort=<e>]`"
        );
        let Some(name) = args.first() else {
            if arms.is_empty() {
                return t!(
                    th: format!(
                        "ยังไม่มี arm — {usage} เพิ่ม/แทนที่ทีละตัว · `{COMMAND} arm clear` ล้างทั้งหมด"
                    ),
                    en: format!(
                        "No arms yet — {usage} adds/replaces one at a time · `{COMMAND} arm clear` clears all"
                    )
                );
            }
            let lines: Vec<String> = arms
                .iter()
                .map(|a| {
                    let pairs: Vec<String> = [
                        ("target", &a.target),
                        ("judge", &a.judge),
                        ("judge_model", &a.judge_model),
                        ("judge_effort", &a.judge_effort),
                    ]
                    .into_iter()
                    .filter_map(|(k, v)| v.as_ref().map(|v| format!("{k}={v}")))
                    .collect();
                    let body = if pairs.is_empty() {
                        t!(
                            th: "(ใช้ค่าตั้งต้นของเธรด)",
                            en: "(uses the thread defaults)"
                        )
                        .to_owned()
                    } else {
                        pairs.join(", ")
                    };
                    format!("• **{}** — {body}", a.name)
                })
                .collect();
            return t!(
                th: format!(
                    "arm ที่ตั้งไว้ (จะวิ่งทีละตัวบนชุด prompt เดิม):\n{}",
                    lines.join("\n")
                ),
                en: format!(
                    "Arms set (run one at a time on the same prompt set):\n{}",
                    lines.join("\n")
                )
            );
        };
        let to_value =
            |arms: &[crate::prompt_eval::Arm]| serde_json::to_value(arms).unwrap_or(json!([]));
        if name.eq_ignore_ascii_case("clear") {
            self.store.set_arms(channel, &json!([]));
            return t!(
                th: "🗑 ล้าง arm แล้ว — รันถัดไปเป็นชุดเดี่ยว",
                en: "🗑 Arms cleared — the next run is a single set"
            )
            .into();
        }
        if args.get(1).is_some_and(|a| a.eq_ignore_ascii_case("del")) {
            if !arms.iter().any(|a| a.name == *name) {
                return t!(
                    th: format!("❓ ไม่มี arm `{name}`"),
                    en: format!("❓ No arm `{name}`")
                );
            }
            let rest: Vec<_> = arms.iter().filter(|a| a.name != *name).cloned().collect();
            self.store.set_arms(channel, &to_value(&rest));
            return t!(
                th: format!("🗑 ลบ arm `{name}` แล้ว"),
                en: format!("🗑 Arm `{name}` removed")
            );
        }
        let mut entry = serde_json::Map::new();
        entry.insert("name".into(), json!(name));
        for token in &args[1..] {
            let (key, value) = token.split_once('=').unwrap_or((token, ""));
            let field = match key.trim().to_lowercase().as_str() {
                "target" => "target",
                "judge" => "judge",
                "model" => "judge_model",
                "effort" => "judge_effort",
                _ => "",
            };
            if field.is_empty() || value.trim().is_empty() {
                return t!(
                    th: format!("ใช้: {usage} — ไม่รู้จัก `{token}`"),
                    en: format!("Usage: {usage} — unknown `{token}`")
                );
            }
            entry.insert(field.into(), json!(value.trim()));
        }
        let entry = Value::Object(entry);
        // silent-ok: Option array; a non-array arms value starts a fresh list
        let mut merged: Vec<Value> = to_value(&arms).as_array().cloned().unwrap_or_default();
        match merged.iter_mut().find(|a| a["name"] == json!(name)) {
            Some(slot) => *slot = entry,
            None => merged.push(entry),
        }
        match self.store.set_arms(channel, &Value::Array(merged)) {
            Some(state) => t!(
                th: format!(
                    "🧪 มี {} arm — `{COMMAND} start` จะวิ่งทีละ arm บนชุด prompt เดิมแล้วสรุปเทียบกันท้ายรอบ",
                    state.arms.len()
                ),
                en: format!(
                    "🧪 {} arm(s) — `{COMMAND} start` runs them one by one on the same prompt set, then compares them at the end",
                    state.arms.len()
                )
            ),
            None => t!(
                th: format!(
                    "❓ ไม่รู้จักค่าใน arm `{name}` — target/judge: {} · model/effort ต้องเป็นตัวที่ backend ของตัวตรวจมีให้",
                    backticked(crate::dispatch::BACKENDS)
                ),
                en: format!(
                    "❓ Unknown value in arm `{name}` — target/judge: {} · model/effort must be one the judge's backend offers",
                    backticked(crate::dispatch::BACKENDS)
                )
            ),
        }
    }

    /// `!eval <args>` end to end: answer, or start a run.
    pub async fn handle_command(self: &Arc<Self>, channel: Id<ChannelMarker>, args: &str) {
        match self.command(channel.get(), args) {
            Reply::Text(t) => self.send(channel, &text(t)).await,
            Reply::Card(card) => self.send(channel, &card).await,
            Reply::Start(mode) => {
                tokio::spawn(self.clone().drive(channel, mode, None));
            }
        }
    }
}
