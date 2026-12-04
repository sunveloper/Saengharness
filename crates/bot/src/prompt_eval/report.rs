//! Text the runner and card render: `report.md`, the score and calibration tables and
//! the multi-arm comparison (docs/prompt-eval.md). No Discord types here.

use std::path::Path;

use serde_json::Value;

use super::{MODE_CALIBRATION, MODE_SUITE};

/// `score/100`: every row is one prompt marked out of 100 alone; nothing is summed.
/// `time` = the target's build turn, `total` = prime + task + judge.
pub const SUMMARY_COLUMNS: [&str; 8] = [
    "prompt",
    "score/100",
    "in",
    "out",
    "tok/s",
    "tools",
    "time",
    "total",
];
pub const CALIBRATION_COLUMNS: [&str; 5] = ["prompt", "score/100", "floor", "ok?", "time"];
/// Constants, not config: moving them would make one day's comparison incomparable.
pub const COMPARISON_THRESHOLDS: [i64; 3] = [90, 80, 50];

pub fn format_duration(seconds: Option<f64>) -> String {
    let Some(s) = seconds.filter(|s| *s > 0.0) else {
        return "—".into();
    };
    if s < 60.0 {
        return format!("{s:.0}s");
    }
    let (minutes, secs) = (s as u64 / 60, s as u64 % 60);
    if minutes < 60 {
        return format!("{minutes}m{secs:02}s");
    }
    format!("{}h{:02}m", minutes / 60, minutes % 60)
}

fn score_cell(record: &Value) -> String {
    record
        .get("score")
        .and_then(Value::as_i64)
        .map_or("—".into(), |s| s.to_string())
}

fn prompt_cell(record: &Value) -> String {
    record
        .get("prompt")
        .and_then(Value::as_str)
        .unwrap_or("?")
        .to_string()
}

fn fixed_width_table<const N: usize>(columns: [&str; N], rows: &[[String; N]]) -> Vec<String> {
    let mut widths: Vec<usize> = columns.iter().map(|c| c.chars().count()).collect();
    for row in rows {
        for (w, cell) in widths.iter_mut().zip(row) {
            *w = (*w).max(cell.chars().count());
        }
    }
    let line = |cells: Vec<&str>| {
        cells
            .iter()
            .zip(&widths)
            .map(|(c, w)| format!("{c}{}", " ".repeat(w - c.chars().count())))
            .collect::<Vec<_>>()
            .join("  ")
            .trim_end()
            .to_string()
    };
    let mut out = vec![line(columns.to_vec())];
    out.extend(
        rows.iter()
            .map(|r| line(r.iter().map(String::as_str).collect())),
    );
    out
}

/// The final score table, one row per prompt; a missing score or statistic is `—`.
pub fn summary_rows(results: &[Value]) -> Vec<String> {
    let rows: Vec<[String; 8]> = results
        .iter()
        .map(|r| {
            let stats = r.get("stats").cloned().unwrap_or(Value::Null);
            let tokens = |key: &str| {
                stats
                    .get(key)
                    .and_then(Value::as_i64)
                    .filter(|n| *n != 0)
                    .map_or("—".into(), crate::report::format_tokens)
            };
            [
                prompt_cell(r),
                score_cell(r),
                tokens("input_tokens"),
                tokens("output_tokens"),
                stats
                    .get("tokens_per_sec")
                    .and_then(Value::as_f64)
                    .filter(|t| *t != 0.0)
                    .map_or("—".into(), |t| format!("{t:.1}")),
                stats
                    .get("tool_calls")
                    .map_or("—".into(), |t| t.to_string()),
                format_duration(stats.get("duration_s").and_then(Value::as_f64)),
                format_duration(r.get("total_duration_s").and_then(Value::as_f64)),
            ]
        })
        .collect();
    fixed_width_table(SUMMARY_COLUMNS, &rows)
}

pub fn calibration_mark(ok: Option<bool>) -> &'static str {
    match ok {
        Some(true) => "✅",
        Some(false) => "⚠️ drift",
        None => "—",
    }
}

/// What each reference build scored; no token columns (nothing was generated).
pub fn calibration_rows(results: &[Value]) -> Vec<String> {
    let rows: Vec<[String; 5]> = results
        .iter()
        .map(|r| {
            [
                prompt_cell(r),
                score_cell(r),
                r.get("calibration_min")
                    .filter(|v| !v.is_null())
                    .map_or("—".into(), |v| v.to_string()),
                calibration_mark(r.get("calibration_ok").and_then(Value::as_bool)).into(),
                format_duration(r.get("judge_duration_s").and_then(Value::as_f64)),
            ]
        })
        .collect();
    fixed_width_table(CALIBRATION_COLUMNS, &rows)
}

/// One arm's run in a multi-arm comparison; `error` = the arm never produced results.
#[derive(Clone, Debug, Default)]
pub struct ArmOutcome {
    pub name: String,
    pub error: Option<String>,
    pub results: Vec<Value>,
}

/// Per-arm stats always; a broken arm is reported loudly and deltas then skip it. Deltas
/// are against the FIRST complete arm; null-vs-null is a tie, null-vs-score is unrated.
pub fn build_comparison_report(arms: &[ArmOutcome]) -> Vec<String> {
    if arms.is_empty() {
        return vec!["(no arms)".into()];
    }
    let name = |a: &ArmOutcome| {
        if a.name.is_empty() {
            "?".to_string()
        } else {
            a.name.clone()
        }
    };
    let broken = |a: &ArmOutcome| a.error.is_some() || a.results.is_empty();
    let mut lines = Vec::new();
    for a in arms.iter().filter(|a| broken(a)) {
        lines.push(format!(
            "⚠️ arm {}: {}",
            name(a),
            a.error
                .as_deref()
                .unwrap_or(crate::t!(th: "ไม่มีผลลัพธ์", en: "no results"))
        ));
    }
    let rows: Vec<[String; 5]> = arms
        .iter()
        .map(|a| {
            let scores: Vec<Option<i64>> = a
                .results
                .iter()
                .filter(|r| r.is_object())
                .map(|r| r.get("score").and_then(Value::as_i64))
                .collect();
            let scored: Vec<i64> = scores.iter().flatten().copied().collect();
            let nulls = scores.len() - scored.len();
            let mean = if !scored.is_empty() {
                let m = scored.iter().sum::<i64>() as f64 / scored.len() as f64;
                format!("{m:.1} (null {nulls})")
            } else if !scores.is_empty() {
                format!("— (null {nulls})")
            } else {
                "—".into()
            };
            let count = |t: i64| {
                if scored.is_empty() {
                    "—".into()
                } else {
                    format!(
                        "{}/{}",
                        scored.iter().filter(|s| **s >= t).count(),
                        scored.len()
                    )
                }
            };
            [
                name(a),
                mean,
                count(COMPARISON_THRESHOLDS[0]),
                count(COMPARISON_THRESHOLDS[1]),
                count(COMPARISON_THRESHOLDS[2]),
            ]
        })
        .collect();
    lines.extend(fixed_width_table(
        ["arm", "mean", "≥90", "≥80", "≥50"],
        &rows,
    ));
    let complete: Vec<&ArmOutcome> = arms.iter().filter(|a| !broken(a)).collect();
    if complete.len() < 2 {
        return lines;
    }
    let tables: Vec<Vec<(String, Option<i64>)>> = complete
        .iter()
        .map(|a| {
            a.results
                .iter()
                .filter(|r| r.is_object())
                .map(|r| (prompt_cell(r), r.get("score").and_then(Value::as_i64)))
                .collect()
        })
        .collect();
    let lookup = |t: &[(String, Option<i64>)], stem: &str| {
        t.iter().find(|(p, _)| p == stem).map(|(_, s)| *s)
    };
    let mut stems: Vec<String> = Vec::new();
    for t in &tables {
        for (p, _) in t {
            if !stems.contains(p) {
                stems.push(p.clone());
            }
        }
    }
    let missing: Vec<&str> = stems
        .iter()
        .filter(|s| tables.iter().any(|t| lookup(t, s).is_none()))
        .map(String::as_str)
        .collect();
    if !missing.is_empty() {
        lines.push(crate::t!(
            th: format!("⚠️ ชุด prompt ไม่ครบทุก arm: {}", missing.join(", ")),
            en: format!("⚠️ The prompt set is not complete in every arm: {}", missing.join(", "))
        ));
    }
    let (mut improved, mut tied, mut regressed, mut unrated) = (0, 0, 0, 0);
    let mut details = Vec::new();
    let first = name(complete[0]);
    for (i, arm) in complete.iter().enumerate().skip(1) {
        for stem in &stems {
            let base = lookup(&tables[0], stem).flatten();
            let score = lookup(&tables[i], stem).flatten();
            let mark = match (base, score) {
                (None, None) => {
                    tied += 1;
                    "="
                }
                (None, _) | (_, None) => {
                    unrated += 1;
                    "·"
                }
                (Some(b), Some(s)) if s > b => {
                    improved += 1;
                    "↑"
                }
                (Some(b), Some(s)) if s < b => {
                    regressed += 1;
                    "↓"
                }
                _ => {
                    tied += 1;
                    "="
                }
            };
            let delta = match (base, score) {
                (Some(b), Some(s)) if s != b => format!(" ({:+})", s - b),
                _ => String::new(),
            };
            let shown = |v: Option<i64>| v.map_or("—".into(), |v| v.to_string());
            details.push(format!(
                "  {stem} [{first} → {}]: {} → {}{delta} {mark}",
                name(arm),
                shown(base),
                shown(score)
            ));
        }
    }
    lines.push(format!(
        "delta vs `{first}`: improved {improved} · tied {tied} · regressed {regressed} · unrated {unrated}"
    ));
    lines.extend(details);
    lines
}

/// `report.md` beside the artifacts: who ran, who judged, the score, stats, verdict.
pub fn write_report(run_dir: &Path, record: &Value) {
    let s = |k: &str| record.get(k).and_then(Value::as_str).unwrap_or("");
    let calibration = s("mode") == MODE_CALIBRATION;
    let folder = run_dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        // silent-ok: Option file_name of a run dir; empty folder label is fine
        .unwrap_or_default();
    let mode = if s("mode").is_empty() {
        MODE_SUITE
    } else {
        s("mode")
    };
    let mut lines = vec![
        format!("# {} — {folder}", s("prompt")),
        String::new(),
        format!("- mode: `{mode}`"),
        if calibration {
            format!("- reference build: `{}`", s("reference_dir"))
        } else {
            format!("- target backend: `{}`", s("target"))
        },
        format!(
            "- judge backend: `{}`{}",
            s("judge"),
            if s("judge_model").is_empty() {
                String::new()
            } else {
                format!(" (`{}` / `{}`)", s("judge_model"), s("judge_effort"))
            }
        ),
        format!("- status: `{}`", s("status")),
        format!(
            "- score (this prompt alone): {} / 100",
            record
                .get("score")
                .and_then(Value::as_i64)
                .map_or("— (judge reply unparseable)".into(), |v| v.to_string())
        ),
    ];
    if calibration {
        let verdict = match record.get("calibration_ok").and_then(Value::as_bool) {
            Some(true) => "✅ the scorer looks sane",
            Some(false) => {
                "⚠️ BELOW THE FLOOR: suspect the rubric or the judge, not the candidates"
            }
            None => "— not scored",
        };
        let floor = record
            .get("calibration_min")
            .cloned()
            .unwrap_or(Value::Null);
        lines.push(format!("- calibration floor: {floor} — {verdict}"));
    }
    if !s("forced_fail_reason").is_empty() {
        lines.push(format!("- ⚠️ forced fail: {}", s("forced_fail_reason")));
    }
    if let Some(total) = record.get("total_duration_s").and_then(Value::as_f64)
        && total > 0.0
    {
        lines.push(format!(
            "- total time (prime+task+judge): {}",
            format_duration(Some(total))
        ));
    }
    let stats = record
        .get("stats")
        .cloned()
        .unwrap_or(Value::Object(Default::default()));
    lines.extend([
        String::new(),
        "## Statistics".into(),
        String::new(),
        "```json".into(),
        // silent-ok: serde_json::to_string_pretty on a Value is infallible (string keys only)
        serde_json::to_string_pretty(&stats).unwrap_or_default(),
        "```".into(),
        String::new(),
        "## Judge verdict".into(),
        String::new(),
        if s("verdict").is_empty() {
            "(none)".into()
        } else {
            s("verdict").into()
        },
        String::new(),
    ]);
    if let Some(issues) = record.get("issues").and_then(Value::as_array)
        && !issues.is_empty()
    {
        lines.push("## Issues".into());
        lines.push(String::new());
        for i in issues {
            lines.push(format!(
                "- {}",
                i.as_str().map_or(i.to_string(), str::to_string)
            ));
        }
        lines.push(String::new());
    }
    write_text(&run_dir.join("report.md"), &lines.join("\n"));
}

pub fn write_json(path: &Path, value: &Value) {
    write_text(
        path,
        // silent-ok: serde_json::to_string_pretty on a Value is infallible (string keys only)
        &serde_json::to_string_pretty(value).unwrap_or_default(),
    );
}

fn write_text(path: &Path, text: &str) {
    if let Err(e) = std::fs::write(path, text) {
        tracing::warn!(path = %path.display(), error = %e, "eval: report file write failed");
    }
}
