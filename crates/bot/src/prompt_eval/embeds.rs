//! Prompt-eval embeds: the live progress card, the per-prompt list, live token stats and the
//! result cards (summary, calibration, multi-arm comparison). Pure renders over a payload, the
//! thread's [`EvalState`] and the registry's [`Active`] snapshot. Doc: `docs/prompt-eval.md`.

use serde_json::Value;
use twilight_model::channel::message::Embed;
use twilight_model::channel::message::embed::{EmbedField, EmbedFooter};

use super::report::{self, ArmOutcome};
use super::run::Active;
use super::{EvalState, MODE_CALIBRATION, STATUS_JUDGE_TAMPERED, STATUS_OK, suite};
use crate::live_progress::{self, Activity, Parser};
use crate::model_resolve::{AGY, CLAUDE};
use crate::t;

pub const BLURPLE: u32 = 0x0058_65F2;
pub const GREEN: u32 = 0x002E_CC71;
pub const RED: u32 = 0x00E7_4C3C;
pub const ORANGE: u32 = 0x00E6_7E22;
pub const DARK_GREY: u32 = 0x0060_7D8B;
/// Discord rejects an embed over 6000; twilight counts UTF-8 bytes, so stay under with margin.
pub const EMBED_BUDGET: usize = 5900;
pub const FIELD_MAX: usize = 1024;
fn running_title() -> &'static str {
    t!(th: "🧪 Prompt eval — กำลังรัน", en: "🧪 Prompt eval — running")
}
fn calibrating_title() -> &'static str {
    t!(th: "🎯 Prompt eval — สอบเทียบเกณฑ์", en: "🎯 Prompt eval — calibrating the rubric")
}

fn chars(s: &str) -> usize {
    s.chars().count()
}

pub fn field(name: &str, value: String, inline: bool) -> EmbedField {
    EmbedField {
        inline,
        name: name.to_owned(),
        value,
    }
}

pub fn footer(text: String) -> Option<EmbedFooter> {
    Some(EmbedFooter {
        icon_url: None,
        proxy_icon_url: None,
        text,
    })
}

pub fn embed(title: &str, description: Option<String>, color: u32) -> Embed {
    Embed {
        author: None,
        color: Some(color),
        description,
        fields: Vec::new(),
        footer: None,
        image: None,
        kind: "rich".to_owned(),
        provider: None,
        thumbnail: None,
        timestamp: None,
        title: Some(title.to_owned()),
        url: None,
        video: None,
    }
}

/// The live-activity parser for a backend's stdout (same mapping as the job card).
pub fn parser(backend: &str) -> Option<Parser> {
    match backend {
        CLAUDE => Some(Parser::Claude),
        AGY => Some(Parser::Agy),
        crate::backends::ANVIL => Some(Parser::Harness),
        _ => None,
    }
}

pub fn phase_text(event: &str) -> Option<&'static str> {
    match event {
        "prime" => Some(t!(th: "📁 บอกที่อยู่โฟลเดอร์", en: "📁 Telling it the folder")),
        "task" => Some(t!(th: "⏳ กำลังทำงานตาม prompt", en: "⏳ Working on the prompt")),
        "judge" => Some(t!(th: "⚖️ ตัวตรวจกำลังให้คะแนน", en: "⚖️ The judge is scoring")),
        "calibrate" => Some(t!(
            th: "🎯 ตรวจ reference build (สอบเทียบเกณฑ์)",
            en: "🎯 Judging the reference build (calibrating)"
        )),
        _ => None,
    }
}

/// `1. ✅ `stem` — 87/100` per finished prompt, `🔄` + phase for the one in flight, `⏳` pending.
pub fn prompt_list_lines(run: &Active) -> Vec<String> {
    run.prompts
        .iter()
        .enumerate()
        .map(|(i, stem)| {
            let n = i + 1;
            if let Some(result) = run.results.get(i) {
                let score = result.get("score").and_then(Value::as_i64);
                let ok = result.get("status").and_then(Value::as_str) == Some(STATUS_OK)
                    && score.is_some();
                let detail = score.map_or_else(
                    || match result.get("status") {
                        Some(Value::String(s)) => s.clone(),
                        Some(other) => other.to_string(),
                        None => "None".into(),
                    },
                    |s| format!("{s}/100"),
                );
                format!("{n}. {} `{stem}` — {detail}", if ok { "✅" } else { "❌" })
            } else if run.prompt.as_deref() == Some(stem.as_str()) {
                // silent-ok: phase is Option<&str>; absent = no phase yet
                let phase = run.phase.as_deref().unwrap_or_default();
                format!("{n}. 🔄 `{stem}` — {}", phase_text(phase).unwrap_or(phase))
            } else {
                format!("{n}. ⏳ `{stem}`")
            }
        })
        .collect()
}

/// `lines` fit into one field: a window of whole lines grown out from `focus`, with
/// `…ก่อนหน้า N ข้อ` / `…อีก N ข้อ` (en: `…N earlier` / `…N more`) counting what each side hid.
pub fn prompt_list_value(lines: &[String], focus: usize, max: usize) -> String {
    let total = lines.len();
    if total == 0 {
        return String::new();
    }
    let focus = focus.min(total - 1);
    let render = |lo: usize, hi: usize| {
        let mut out: Vec<String> = Vec::new();
        if lo > 0 {
            out.push(t!(
                th: format!("…ก่อนหน้า {lo} ข้อ"),
                en: format!("…{lo} earlier")
            ));
        }
        out.extend(lines[lo..hi].iter().cloned());
        if hi < total {
            out.push(t!(
                th: format!("…อีก {} ข้อ", total - hi),
                en: format!("…{} more", total - hi)
            ));
        }
        out.join("\n")
    };
    let (mut lo, mut hi) = (focus, focus + 1);
    let mut grew = true;
    while grew {
        grew = false;
        if hi < total && chars(&render(lo, hi + 1)) <= max {
            hi += 1;
            grew = true;
        }
        if lo > 0 && chars(&render(lo - 1, hi)) <= max {
            lo -= 1;
            grew = true;
        }
    }
    render(lo, hi).chars().take(max).collect()
}

/// `(job_id, backend, session_dir)` of the job the current phase runs.
fn run_job(run: Option<&Active>) -> Option<(&str, &str, &str)> {
    let run = run?;
    Some((
        run.job_id.as_deref()?,
        run.backend.as_deref()?,
        run.session_dir.as_deref()?,
    ))
}

/// Claude stream-json usage: peak prompt size (input + cache) and output summed per message id.
fn claude_stream_usage(stdout: &str) -> Option<(i64, i64)> {
    let mut peak_in = 0;
    let mut outs: Vec<(String, i64)> = Vec::new();
    for line in stdout.lines() {
        let Ok(event) = serde_json::from_str::<Value>(line.trim()) else {
            continue;
        };
        if event.get("type").and_then(Value::as_str) != Some("assistant") {
            continue;
        }
        let Some(usage) = event.pointer("/message/usage") else {
            continue;
        };
        let n = |k: &str| usage.get(k).and_then(Value::as_i64).unwrap_or(0);
        peak_in = peak_in.max(
            n("input_tokens") + n("cache_read_input_tokens") + n("cache_creation_input_tokens"),
        );
        let id = event
            .pointer("/message/id")
            .and_then(Value::as_str)
            // silent-ok: Option lookup; missing message id just never matches a seen slot
            .unwrap_or_default()
            .to_owned();
        match outs.iter_mut().find(|(seen, _)| *seen == id) {
            Some(slot) => slot.1 = n("output_tokens"),
            None => outs.push((id, n("output_tokens"))),
        }
    }
    let out: i64 = outs.iter().map(|(_, n)| n).sum();
    (peak_in > 0 || out > 0).then_some((peak_in, out))
}

/// `↑in ↓out · tok/s` for the running job, read live off its output files; `—` when no job
/// runs or the backend reports usage only at the end.
pub fn live_token_stats(run: Option<&Active>) -> String {
    let Some((job_id, backend, session_dir)) = run_job(run) else {
        return "—".into();
    };
    let harness = crate::harness::backend_profile(backend).is_some();
    if !harness && backend != CLAUDE {
        return "—".into();
    }
    let (stdout, stderr) = crate::session::job_io_paths(std::path::Path::new(session_dir), job_id);
    // ponytail: re-reads the whole file every tick; fine for one job's few MB, an offset
    // reader is the upgrade if it ever lags.
    let log_path = if harness { &stderr } else { &stdout };
    let text = std::fs::read(log_path)
        .inspect_err(|e| {
            // not created yet on the first ticks: normal, not worth a line per tick
            if e.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!(path = %log_path.display(), error = %e, reason = "job log unreadable", "eval: usage log read failed");
            }
        })
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        // silent-ok: the read error is logged above (NotFound skipped on purpose); empty text renders zero stats
        .unwrap_or_default();
    let (input, output, tps) = if harness {
        let raw = suite::usage_from_markers(&text);
        if raw.is_empty() {
            return "—".into();
        }
        let n = |k: &str| raw.get(k).and_then(Value::as_i64).unwrap_or(0);
        (
            n("input_tokens"),
            n("output_tokens"),
            raw.get("tokens_per_sec").and_then(Value::as_f64),
        )
    } else {
        match claude_stream_usage(&text) {
            Some((i, o)) => (i, o, None),
            None => return "—".into(),
        }
    };
    let mut line = format!(
        "↑{} ↓{}",
        crate::report::format_tokens(input),
        crate::report::format_tokens(output)
    );
    if let Some(tps) = tps.filter(|t| *t != 0.0) {
        line.push_str(&format!(" · {tps:.1} tok/s"));
    }
    line
}

/// The live card. With a running job it is the job heartbeat card (numbered activity,
/// tool-call footer) retitled, the eval fields first; over budget the oldest activity lines go.
pub fn progress_embed(
    payload: &Value,
    state: &EvalState,
    mode: &str,
    run: Option<&Active>,
    elapsed_s: Option<f64>,
    activity: Option<&Activity>,
) -> Embed {
    let calibration = mode == MODE_CALIBRATION;
    let title = if calibration {
        calibrating_title()
    } else {
        running_title()
    };
    let job = run_job(run);
    let mut card = match job {
        Some((job_id, _, _)) => {
            let head = crate::jobs::summary::Summary {
                job_id: job_id.to_owned(),
                secs: elapsed_s.unwrap_or_default().max(0.0) as u64, // silent-ok: no run clock yet shows 0s
                ..Default::default()
            };
            let mut card = live_progress::progress_embed(&head, activity, None, &[]);
            card.title = Some(title.to_owned());
            card.color = Some(BLURPLE);
            card
        }
        None => embed(title, None, BLURPLE),
    };
    let base_fields = std::mem::take(&mut card.fields);
    let text = |k: &str| payload.get(k).and_then(Value::as_str);
    let num = |k: &str| payload.get(k).and_then(Value::as_u64).unwrap_or(0);
    card.fields.push(field(
        t!(th: "ความคืบหน้า", en: "Progress"),
        format!(
            "prompt {}/{} · `{}`",
            num("index"),
            num("total"),
            text("prompt").unwrap_or("?")
        ),
        false,
    ));
    if let Some(arm) = run.and_then(|r| r.arm.as_deref()) {
        card.fields.push(field(
            "arm",
            t!(
                th: format!(
                    "`{arm}` — ตัวทดสอบ `{}` · ตัวตรวจ `{}`",
                    state.target, state.judge
                ),
                en: format!(
                    "`{arm}` — target `{}` · judge `{}`",
                    state.target, state.judge
                )
            ),
            false,
        ));
    }
    // silent-ok: Option lookup; empty event is handled by the is_empty branch below
    let event = text("event").unwrap_or_default();
    let phase = phase_text(event).map_or_else(
        || {
            if event.is_empty() {
                "—".into()
            } else {
                event.to_owned()
            }
        },
        str::to_owned,
    );
    card.fields
        .push(field(t!(th: "ขั้นตอน", en: "Step"), phase, true));
    card.fields.push(field(
        t!(th: "ตัวทดสอบ", en: "Target"),
        if calibration {
            "`reference build`".into()
        } else {
            format!("`{}`", state.target)
        },
        true,
    ));
    card.fields.push(field(
        t!(th: "ตัวตรวจ", en: "Judge"),
        format!("`{}`", state.judge),
        true,
    ));
    if let Some(dir) = text("run_dir").filter(|d| !d.is_empty()) {
        let value: String = format!("`{dir}`").chars().take(FIELD_MAX).collect();
        card.fields
            .push(field(t!(th: "โฟลเดอร์", en: "Folder"), value, false));
    }
    if let Some(run) = run {
        let lines = prompt_list_lines(run);
        if !lines.is_empty() {
            card.fields.push(field(
                t!(th: "รายการ prompt", en: "Prompt list"),
                prompt_list_value(&lines, run.results.len(), FIELD_MAX),
                false,
            ));
        }
        card.fields.push(field(
            "token / tok-per-sec",
            live_token_stats(Some(run)),
            true,
        ));
    }
    card.fields.extend(base_fields);
    if let Some(elapsed) = elapsed_s {
        let elapsed = t!(
            th: format!("เวลาใช้ไป {}", live_progress::format_elapsed(elapsed)),
            en: format!("Elapsed {}", live_progress::format_elapsed(elapsed))
        );
        let text = match card.footer.as_ref().filter(|_| job.is_some()) {
            Some(base) => format!("{} · {elapsed}", base.text),
            None => elapsed,
        };
        card.footer = footer(text);
    }
    fit_description(&mut card);
    card
}

/// Drop the oldest whole activity lines until the embed fits [`EMBED_BUDGET`].
fn fit_description(card: &mut Embed) {
    loop {
        let size = twilight_validate::embed::chars(card);
        let Some(description) = card.description.as_ref() else {
            return;
        };
        if size <= EMBED_BUDGET {
            return;
        }
        let inner = description
            .strip_prefix("```\n")
            .and_then(|d| d.strip_suffix("\n```"))
            .unwrap_or(description);
        let len = chars(inner);
        if len <= 3 {
            return;
        }
        // Bytes over, cut in chars: at least one char per pass so the loop ends.
        let over = (size - EMBED_BUDGET).max(1);
        let cut = live_progress::tail_text(inner, len.saturating_sub(over).max(3));
        card.description = Some(format!("```\n{cut}\n```"));
    }
}

/// A table as code-block fields of at most [`FIELD_MAX`] chars, split at row ends, the header
/// repeated in every part; first field `name`, the rest `name (ต่อ)` (en: `name (cont.)`). Never cuts a row.
pub fn table_fields(name: &str, rows: &[String], header: usize) -> Vec<EmbedField> {
    let wrap = |body: &[String]| format!("```\n{}\n```", body.join("\n"));
    let head: Vec<String> = rows.iter().take(header).cloned().collect();
    let mut parts: Vec<Vec<String>> = Vec::new();
    let mut current = head.clone();
    for row in rows.iter().skip(header) {
        let mut next = current.clone();
        next.push(row.clone());
        if current.len() > head.len() && chars(&wrap(&next)) > FIELD_MAX {
            parts.push(std::mem::replace(&mut current, head.clone()));
            current.push(row.clone());
        } else {
            current = next;
        }
    }
    parts.push(current);
    let more = t!(
        th: format!("{name} (ต่อ)"),
        en: format!("{name} (cont.)")
    );
    parts
        .iter()
        .enumerate()
        .map(|(i, body)| {
            // A single over-long row keeps its tail inside the fence.
            let text = wrap(body);
            let value = if chars(&text) > FIELD_MAX {
                format!(
                    "```\n{}\n```",
                    live_progress::tail_text(&body.join("\n"), FIELD_MAX - 8)
                )
            } else {
                text
            };
            field(if i == 0 { name } else { &more }, value, false)
        })
        .collect()
}

/// The score table: every row one prompt marked out of 100 on its own.
pub fn summary_embed(results: &[Value]) -> Embed {
    let scored: Vec<i64> = results
        .iter()
        .filter_map(|r| r.get("score").and_then(Value::as_i64))
        .collect();
    let description = if scored.is_empty() {
        t!(
            th: "ไม่มี prompt ไหนได้คะแนน",
            en: "No prompt got a score"
        )
        .to_owned()
    } else {
        #[allow(clippy::cast_precision_loss)]
        let mean = scored.iter().sum::<i64>() as f64 / scored.len() as f64;
        t!(
            th: format!(
                "**แต่ละ prompt คิดคะแนนแยกกัน เต็ม 100 ต่อ 1 prompt** (สถิติก็ของ prompt นั้น ๆ ไม่ได้รวมกัน)\n\
                 ค่าเฉลี่ยของคะแนนรายข้อ: **{mean:.1}** / 100 จาก {} prompt — ไม่ใช่คะแนนรวม",
                scored.len()
            ),
            en: format!(
                "**Each prompt is scored on its own, out of 100** (its stats are its own, not pooled)\n\
                 Mean of the per-prompt scores: **{mean:.1}** / 100 over {} prompts — not a total",
                scored.len()
            )
        )
    };
    let mut card = embed(
        t!(th: "🧪 Prompt eval — สรุป", en: "🧪 Prompt eval — summary"),
        Some(description),
        if scored.is_empty() { RED } else { GREEN },
    );
    card.fields = table_fields(
        t!(th: "ผล", en: "Result"),
        &report::summary_rows(results),
        1,
    );
    for record in results {
        // Failed before scoring (prepare, prime, I/O): the reason, so the row is not a bare `—`.
        if let Some(error) = record.get("error").and_then(Value::as_str) {
            card.fields.push(field(
                &format!("❌ {}", prompt_of(record)),
                format!("`{}`", live_progress::fence_safe(error))
                    .chars()
                    .take(FIELD_MAX)
                    .collect(),
                false,
            ));
            continue;
        }
        if record.get("status").and_then(Value::as_str) != Some(STATUS_JUDGE_TAMPERED) {
            continue;
        }
        let paths: Vec<&str> = record
            .get("tampered_paths")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).collect())
            // silent-ok: Option JSON lookup; absent tampered_paths renders an empty list
            .unwrap_or_default();
        let value = t!(
            th: format!(
                "ตัวตรวจแก้ไฟล์ในโฟลเดอร์ผลงาน — **ทิ้งคะแนนแล้ว**\nไฟล์ที่เปลี่ยน: `{}`",
                paths.join(", ")
            ),
            en: format!(
                "The judge edited files in the output folder — **score discarded**\nChanged files: `{}`",
                paths.join(", ")
            )
        );
        card.fields.push(field(
            &format!("🚫 {}", prompt_of(record)),
            value.chars().take(FIELD_MAX).collect(),
            false,
        ));
    }
    cap_fields(&mut card);
    card
}

/// Discord allows 25 fields; the overflow is counted in the last one.
fn cap_fields(card: &mut Embed) {
    if card.fields.len() > 25 {
        let hidden = card.fields.len() - 24;
        card.fields.truncate(24);
        card.fields.push(field(
            "…",
            t!(
                th: format!("อีก {hidden} รายการ — ดู `report.md` ในโฟลเดอร์ผล"),
                en: format!("{hidden} more — see `report.md` in the result folder")
            ),
            false,
        ));
    }
}

fn prompt_of(record: &Value) -> &str {
    record.get("prompt").and_then(Value::as_str).unwrap_or("?")
}

/// The calibration verdict, framed as a statement about the scorer.
pub fn calibration_embed(results: &[Value], skipped: &[String], min: i64) -> Embed {
    let ok = |r: &Value| r.get("calibration_ok").and_then(Value::as_bool);
    let drifted: Vec<&Value> = results.iter().filter(|r| ok(r) == Some(false)).collect();
    let unscored: Vec<&Value> = results.iter().filter(|r| ok(r).is_none()).collect();
    let mut card = if drifted.is_empty() {
        embed(
            calibrating_title(),
            Some(
                t!(
                    th: "✅ reference ทุกข้อยังได้คะแนนตามเกณฑ์ — ตัวตรวจยังเชื่อถือได้",
                    en: "✅ Every reference still scores to the rubric — the judge is still reliable"
                )
                .into(),
            ),
            GREEN,
        )
    } else {
        embed(
            calibrating_title(),
            Some(t!(
                th: format!(
                    "⚠️ reference {} ข้อได้คะแนนต่ำกว่า {min} — **สงสัยที่เกณฑ์หรือตัวตรวจ ไม่ใช่ผู้เข้าสอบ**",
                    drifted.len()
                ),
                en: format!(
                    "⚠️ {} reference(s) scored below {min} — **suspect the rubric or the judge, not the examinee**",
                    drifted.len()
                )
            )),
            ORANGE,
        )
    };
    card.fields = table_fields(
        t!(
            th: "ผล (คะแนนเต็ม 100 ต่อ 1 prompt)",
            en: "Result (out of 100 per prompt)"
        ),
        &report::calibration_rows(results),
        1,
    );
    for record in drifted {
        let score = record
            .get("score")
            .filter(|s| !s.is_null())
            .map_or("None".into(), Value::to_string);
        let verdict = record
            .get("verdict")
            .and_then(Value::as_str)
            .filter(|v| !v.is_empty())
            .unwrap_or(t!(th: "(ตัวตรวจไม่ได้สรุป)", en: "(the judge gave no verdict)"));
        card.fields.push(field(
            &format!("⚠️ {} — {score}/100", prompt_of(record)),
            verdict.chars().take(1000).collect(),
            false,
        ));
    }
    if !skipped.is_empty() {
        let names: Vec<String> = skipped.iter().map(|s| format!("`{s}`")).collect();
        let value = t!(
            th: format!("{}\nสร้างด้วย `!eval promote <run-dir>`", names.join(", ")),
            en: format!("{}\nCreate with `!eval promote <run-dir>`", names.join(", "))
        );
        card.fields.push(field(
            t!(
                th: "ข้ามไป (ยังไม่มี reference)",
                en: "Skipped (no reference yet)"
            ),
            value.chars().take(FIELD_MAX).collect(),
            false,
        ));
    }
    if !unscored.is_empty() {
        let names: Vec<String> = unscored
            .iter()
            .map(|r| {
                let status = r.get("status").and_then(Value::as_str).unwrap_or("None");
                format!("`{}` (`{status}`)", prompt_of(r))
            })
            .collect();
        card.fields.push(field(
            t!(th: "สอบเทียบไม่สำเร็จ", en: "Calibration failed"),
            names.join(", ").chars().take(FIELD_MAX).collect(),
            false,
        ));
    }
    card
}

/// The multi-arm verdict: per-arm means, threshold counts and the delta table, split over
/// fields rather than cut.
pub fn comparison_embed(arms: &[ArmOutcome]) -> Embed {
    let mut rows = report::build_comparison_report(arms);
    if rows.is_empty() {
        rows.push("(—)".into());
    }
    let mut card = embed(
        t!(
            th: "🧪 Prompt eval — เทียบหลาย arm",
            en: "🧪 Prompt eval — multi-arm comparison"
        ),
        Some(
            t!(
                th: "mean = คะแนนเฉลี่ยต่อ prompt (score/100) · delta เทียบกับ arm แรก",
                en: "mean = average score per prompt (score/100) · delta vs the first arm"
            )
            .into(),
        ),
        BLURPLE,
    );
    card.fields = table_fields(t!(th: "ผลเทียบ", en: "Comparison"), &rows, 0);
    card
}

/// The card posted when a run starts; edited in place by every tick, then by the result.
pub fn start_embed(mode: &str, suite_dir: &std::path::Path) -> Embed {
    if mode == MODE_CALIBRATION {
        embed(
            t!(
                th: "🎯 Prompt eval — กำลังสอบเทียบ",
                en: "🎯 Prompt eval — calibrating"
            ),
            Some(
                t!(
                    th: "ให้ตัวตรวจให้คะแนน reference build ด้วยเกณฑ์ชุดเดียวกับที่ใช้จริง",
                    en: "The judge scores the reference build with the same rubric used for real"
                )
                .into(),
            ),
            BLURPLE,
        )
    } else {
        embed(
            t!(th: "🧪 Prompt eval — กำลังเริ่ม", en: "🧪 Prompt eval — starting"),
            Some(t!(
                th: format!("ชุด `{}`", suite_dir.display()),
                en: format!("Suite `{}`", suite_dir.display())
            )),
            BLURPLE,
        )
    }
}
