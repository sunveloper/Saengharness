//! Suite files on disk: prompt discovery, run folders, artifacts, rubrics, the reference
//! build, usage counters and retention (docs/prompt-eval.md).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use chrono::NaiveDate;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use super::{EvalError, KEY_SUITE_DIR};
use crate::t;
use common::config::Settings;

/// Known stems run easy→hard; any other `.md` sorts after them by path.
pub const SUITE_PROMPT_ORDER: [&str; 3] = ["sand-physics", "dungeon-crawler", "kanban"];
pub const MAX_RUN_SEQ: u32 = 99;
pub const RUBRIC_DIR_NAME: &str = "rubrics";
pub const RUBRIC_TOTAL: i64 = 100;
pub const REFERENCE_DIR_NAME: &str = "reference";
pub const CALIBRATION_STEM_SUFFIX: &str = "-calib";
pub const SUITE_DIR_NAME: &str = "prompt-eval-suite";
const USAGE_MARK: &str = "SAENGHARNESS_USAGE ";

/// Files the runner itself writes into a run folder; matched by root-relative path only,
/// so an agent's own `docs/report.md` is still work.
pub const BOOKKEEPING: [&str; 9] = [
    "stats.json",
    "result.json",
    "report.md",
    "target-prime.stdout.log",
    "target-prime.stderr.log",
    "target-task.stdout.log",
    "target-task.stderr.log",
    "judge.stdout.log",
    "judge.stderr.log",
];

macro_rules! embedded {
    ($($rel:literal),* $(,)?) => {
        &[$(($rel, include_str!(concat!("../../../../assets/prompt-eval-suite/", $rel)))),*]
    };
}

/// The shipped suite, written under `<data>/prompt-eval-suite` when a file is missing.
const EMBEDDED_SUITE: &[(&str, &str)] = embedded!(
    "dungeon-crawler.md",
    "kanban.md",
    "pelican-riding-a-bicycle.md",
    "sand-physics.md",
    "reference/README.md",
    "reference/dungeon-crawler/index.html",
    "reference/kanban/README.md",
    "reference/kanban/css/components.css",
    "reference/kanban/css/style.css",
    "reference/kanban/css/theme.css",
    "reference/kanban/index.html",
    "reference/kanban/js/app.js",
    "reference/kanban/js/dragdrop.js",
    "reference/kanban/js/modal.js",
    "reference/kanban/js/render.js",
    "reference/kanban/js/state.js",
    "reference/kanban/js/storage.js",
    "reference/pelican-riding-a-bicycle/result.svg",
    "reference/sand-physics/index.html",
    "rubrics/dungeon-crawler.json",
    "rubrics/kanban.json",
    "rubrics/pelican-riding-a-bicycle.json",
    "rubrics/sand-physics.json",
);

/// `SAENGHARNESS_EVAL_SUITE_DIR` when set (used as is, even if missing); else
/// `<data>/prompt-eval-suite`, with every missing shipped file written (an edited file is
/// never overwritten).
pub fn resolve_suite_dir(settings: &Settings, data_dir: &Path) -> PathBuf {
    let custom = settings.str(KEY_SUITE_DIR);
    if !custom.trim().is_empty() {
        return PathBuf::from(custom.trim());
    }
    let dir = data_dir.join(SUITE_DIR_NAME);
    let mut written = 0;
    for (rel, text) in EMBEDDED_SUITE {
        let path = dir.join(rel);
        if path.exists() {
            continue;
        }
        let result = path
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| std::fs::write(&path, text));
        match result {
            Ok(()) => written += 1,
            Err(e) => {
                tracing::warn!(path = %path.display(), error = %e, "eval: suite file write failed")
            }
        }
    }
    if written > 0 {
        tracing::info!(dir = %dir.display(), written, "eval: shipped suite materialised");
    }
    dir
}

pub fn prompt_stem(path: &Path) -> String {
    path.file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        // silent-ok: Option file_stem; empty stem is the fallback
        .unwrap_or_default()
}

/// Every top-level `.md` prompt, known stems first (easy→hard), the rest by path.
pub fn discover_prompts(dir: &Path) -> Vec<PathBuf> {
    let Ok(read) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut found: Vec<PathBuf> = read
        .filter_map(|e| {
            e.inspect_err(|err| tracing::warn!(dir = %dir.display(), error = %err, reason = "dir entry skipped", "eval: suite dir entry unreadable"))
                .ok()
        })
        .map(|e| e.path())
        .filter(|p| p.is_file() && p.extension().is_some_and(|x| x == "md"))
        .collect();
    let rank = |p: &PathBuf| {
        let stem = prompt_stem(p);
        SUITE_PROMPT_ORDER
            .iter()
            .position(|s| *s == stem)
            .unwrap_or(SUITE_PROMPT_ORDER.len())
    };
    found.sort_by(|a, b| (rank(a), a).cmp(&(rank(b), b)));
    found
}

/// The owner-facing reason the suite cannot run, or `None`.
pub fn suite_problem(dir: &Path) -> Option<String> {
    if !dir.is_dir() {
        return Some(t!(
            th: format!("❌ ไม่พบโฟลเดอร์ prompt suite: `{}`", dir.display()),
            en: format!("❌ Prompt suite folder not found: `{}`", dir.display())
        ));
    }
    if discover_prompts(dir).is_empty() {
        return Some(t!(
            th: format!("❌ ไม่มีไฟล์ `.md` ใน `{}`", dir.display()),
            en: format!("❌ No `.md` file in `{}`", dir.display())
        ));
    }
    None
}

/// The checked stems; none checked, or none still present, means all.
pub fn selected_prompt_paths(selected: &[String], prompts: &[PathBuf]) -> Vec<PathBuf> {
    let narrowed: Vec<PathBuf> = prompts
        .iter()
        .filter(|p| selected.contains(&prompt_stem(p)))
        .cloned()
        .collect();
    if narrowed.is_empty() {
        prompts.to_vec()
    } else {
        narrowed
    }
}

pub fn run_dir_name(stem: &str, day: NaiveDate, seq: u32) -> String {
    format!("{stem}-{}{seq:02}", day.format("%Y%m%d"))
}

/// Create and return the first free `<runs>/<stem>-<YYYYMMDD><NN>`; creating the folder is
/// the claim, so an existing one is never reused.
pub fn next_run_dir(stem: &str, runs_dir: &Path, day: NaiveDate) -> Result<PathBuf, EvalError> {
    std::fs::create_dir_all(runs_dir).map_err(|e| {
        EvalError(format!(
            "cannot create the eval runs directory {}: {e}",
            runs_dir.display()
        ))
    })?;
    for seq in 1..=MAX_RUN_SEQ {
        let candidate = runs_dir.join(run_dir_name(stem, day, seq));
        match std::fs::create_dir(&candidate) {
            Ok(()) => return Ok(candidate),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => {
                return Err(EvalError(format!(
                    "cannot create the run folder {}: {e}",
                    candidate.display()
                )));
            }
        }
    }
    Err(EvalError(format!(
        "run numbers 01-{MAX_RUN_SEQ} for `{stem}` on {} are all taken",
        day.format("%Y%m%d")
    )))
}

/// Every file under `dir` as (root-relative `/` path, absolute path): files of a folder
/// sorted, then its subfolders sorted.
fn walk_files(dir: &Path) -> Vec<(String, PathBuf)> {
    fn walk(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) {
        let Ok(read) = std::fs::read_dir(dir) else {
            return;
        };
        let mut entries: Vec<PathBuf> = read
            .filter_map(|e| {
                e.inspect_err(|err| tracing::warn!(dir = %dir.display(), error = %err, reason = "dir entry skipped", "eval: suite dir entry unreadable"))
                    .ok()
            })
            .map(|e| e.path())
            .collect();
        entries.sort();
        let (dirs, files): (Vec<PathBuf>, Vec<PathBuf>) =
            entries.into_iter().partition(|p| p.is_dir());
        for f in files {
            let rel = f
                .strip_prefix(root)
                .unwrap_or(&f)
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/");
            out.push((rel, f));
        }
        for d in dirs {
            walk(root, &d, out);
        }
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out);
    out
}

fn work_files(dir: &Path) -> Vec<(String, PathBuf)> {
    walk_files(dir)
        .into_iter()
        .filter(|(rel, _)| !BOOKKEEPING.contains(&rel.as_str()))
        .collect()
}

/// `{path, bytes, lines}` (or `binary: true`) per artifact, bookkeeping excluded.
pub fn artifact_entries(dir: &Path) -> Vec<Value> {
    work_files(dir)
        .into_iter()
        .filter_map(|(rel, path)| {
            let bytes = std::fs::metadata(&path)
                .inspect_err(|e| tracing::warn!(path = %path.display(), error = %e, reason = "artifact skipped", "eval: artifact stat failed"))
                .ok()?
                .len();
            let mut entry = json!({"path": rel, "bytes": bytes});
            match std::fs::read(&path).ok().map(String::from_utf8) {
                Some(Ok(text)) => entry["lines"] = json!(text.lines().count()),
                _ => entry["binary"] = json!(true),
            }
            Some(entry)
        })
        .collect()
}

/// `{root-relative path: sha256}` of the artifacts; taken either side of the judge turn.
pub fn manifest(dir: &Path) -> BTreeMap<String, String> {
    work_files(dir)
        .into_iter()
        .filter_map(|(rel, path)| {
            let data = std::fs::read(&path)
                .inspect_err(|e| tracing::warn!(path = %path.display(), error = %e, reason = "file left out of manifest", "eval: manifest file read failed"))
                .ok()?;
            Some((rel, format!("{:x}", Sha256::digest(&data))))
        })
        .collect()
}

/// One artifact as the judge sees it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Artifact {
    pub path: String,
    pub bytes: u64,
    pub text: Option<String>,
    pub note: Option<String>,
    pub truncated: bool,
}

/// Artifact text for the judge, capped per file and in total (chars); a cut leaves a
/// visible marker so the judge knows the file is partial.
pub fn collect_artifacts(dir: &Path, per_file: usize, total: usize) -> Vec<Artifact> {
    let mut used = 0usize;
    let mut out = Vec::new();
    for entry in artifact_entries(dir) {
        // silent-ok: Option JSON lookup; absent path becomes an empty string
        let path = entry["path"].as_str().unwrap_or_default().to_string();
        let bytes = entry["bytes"].as_u64().unwrap_or(0);
        let mut item = Artifact {
            path: path.clone(),
            bytes,
            ..Default::default()
        };
        if entry.get("binary").is_some() {
            item.note = Some("binary file, not shown".into());
        } else if used >= total {
            item.note = Some("omitted — total artifact budget exhausted".into());
        } else {
            match std::fs::read_to_string(dir.join(&path)) {
                Err(e) => {
                    tracing::warn!(path = %path, error = %e, reason = "artifact marked unreadable", "eval: artifact read failed");
                    item.note = Some("unreadable".into());
                }
                Ok(text) => {
                    let budget = per_file.min(total - used);
                    let text = if text.chars().count() > budget {
                        item.truncated = true;
                        let cut: String = text.chars().take(budget).collect();
                        format!("{cut}\n... (truncated, {bytes} bytes total)")
                    } else {
                        text
                    };
                    used += text.chars().count();
                    item.text = Some(text);
                }
            }
        }
        out.push(item);
    }
    out
}

/// Which artifacts a cap actually bit.
#[derive(Clone, Debug, PartialEq)]
pub struct Clipped {
    pub truncated: Vec<String>,
    pub omitted: Vec<String>,
}

pub fn artifacts_clipped(items: &[Artifact]) -> Option<Clipped> {
    let truncated: Vec<String> = items
        .iter()
        .filter(|a| a.truncated)
        .map(|a| a.path.clone())
        .collect();
    let omitted: Vec<String> = items
        .iter()
        .filter(|a| {
            a.text.is_none()
                && a.note
                    .as_deref()
                    .is_some_and(|n| n.contains("budget exhausted"))
        })
        .map(|a| a.path.clone())
        .collect();
    (!truncated.is_empty() || !omitted.is_empty()).then_some(Clipped { truncated, omitted })
}

#[derive(Clone, Debug, PartialEq)]
pub struct Criterion {
    pub key: String,
    pub max: i64,
    pub what: String,
}

/// A prompt's fixed mark scheme; criteria maxima sum to [`RUBRIC_TOTAL`].
#[derive(Clone, Debug, PartialEq)]
pub struct Rubric {
    pub version: Value,
    pub criteria: Vec<Criterion>,
}

impl Rubric {
    pub fn keys(&self) -> Vec<String> {
        self.criteria.iter().map(|c| c.key.clone()).collect()
    }
}

pub fn rubric_path(prompt: &Path) -> PathBuf {
    prompt
        .parent()
        .unwrap_or(Path::new(""))
        .join(RUBRIC_DIR_NAME)
        .join(format!("{}.json", prompt_stem(prompt)))
}

/// The prompt's rubric, or `None` (missing, damaged or not summing to 100: the judge then
/// picks its own categories).
pub fn load_rubric(prompt: &Path) -> Option<Rubric> {
    let path = rubric_path(prompt);
    let data: Value = serde_json::from_str(&std::fs::read_to_string(&path).ok()?).ok()?;
    let shown = path.display();
    let Some(items) = data.get("criteria").and_then(Value::as_array) else {
        tracing::warn!("eval: rubric {shown} has no criteria list; scoring without it");
        return None;
    };
    let mut criteria = Vec::new();
    for item in items {
        let Some(obj) = item.as_object() else {
            tracing::warn!("eval: rubric {shown} has a non-object criterion; scoring without it");
            return None;
        };
        let key = obj.get("key").and_then(Value::as_str).map(str::trim);
        let Some(key) = key.filter(|k| !k.is_empty()) else {
            tracing::warn!("eval: rubric {shown} has a criterion with no key; scoring without it");
            return None;
        };
        let max = obj.get("max").and_then(Value::as_i64).filter(|m| *m > 0);
        let Some(max) = max else {
            let raw = obj.get("max").cloned().unwrap_or(Value::Null);
            tracing::warn!(
                "eval: rubric {shown} criterion {key:?} has max={raw}; scoring without it"
            );
            return None;
        };
        let what = match obj.get("what") {
            Some(Value::String(s)) => s.clone(),
            Some(Value::Null) | None => String::new(),
            Some(other) => other.to_string(),
        };
        criteria.push(Criterion {
            key: key.to_string(),
            max,
            what,
        });
    }
    let mut keys: Vec<&str> = criteria.iter().map(|c| c.key.as_str()).collect();
    keys.sort_unstable();
    keys.dedup();
    if criteria.is_empty() || keys.len() != criteria.len() {
        tracing::warn!("eval: rubric {shown} has empty or duplicate keys; scoring without it");
        return None;
    }
    let total: i64 = criteria.iter().map(|c| c.max).sum();
    if total != RUBRIC_TOTAL {
        tracing::warn!(
            "eval: rubric {shown} maxima sum to {total}, not {RUBRIC_TOTAL}; scoring without it"
        );
        return None;
    }
    Some(Rubric {
        version: data.get("version").cloned().unwrap_or(json!(1)),
        criteria,
    })
}

pub fn reference_dir(prompt: &Path) -> PathBuf {
    prompt
        .parent()
        .unwrap_or(Path::new(""))
        .join(REFERENCE_DIR_NAME)
        .join(prompt_stem(prompt))
}

/// A reference build exists: its folder holds at least one non-bookkeeping file.
pub fn has_reference(prompt: &Path) -> bool {
    !work_files(&reference_dir(prompt)).is_empty()
}

pub fn calibratable_prompts(suite_dir: &Path) -> Vec<PathBuf> {
    discover_prompts(suite_dir)
        .into_iter()
        .filter(|p| has_reference(p))
        .collect()
}

/// Promote a finished run folder into its prompt's reference build (bookkeeping dropped);
/// an existing reference is replaced only with `overwrite`.
pub fn install_reference(
    run_dir: &Path,
    suite_dir: &Path,
    overwrite: bool,
) -> Result<PathBuf, EvalError> {
    if !run_dir.is_dir() {
        return Err(EvalError(format!(
            "no such run folder: {}",
            run_dir.display()
        )));
    }
    let name = run_dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        // silent-ok: Option file_name of a run dir; empty name is the fallback
        .unwrap_or_default();
    let re = regex::Regex::new(r"-\d{8}\d{2}$").expect("static regex");
    let stem = re.replace(&name, "").into_owned();
    let mut known: Vec<String> = discover_prompts(suite_dir)
        .iter()
        .map(|p| prompt_stem(p))
        .collect();
    known.sort();
    if !known.contains(&stem) {
        let list = if known.is_empty() {
            "none".to_string()
        } else {
            known.join(", ")
        };
        return Err(EvalError(format!(
            "`{stem}` is not a prompt in the suite ({list})"
        )));
    }
    let dest = suite_dir.join(REFERENCE_DIR_NAME).join(&stem);
    if dest.is_dir() && !overwrite {
        return Err(EvalError(format!(
            "reference for `{stem}` already exists: {}",
            dest.display()
        )));
    }
    let files = work_files(run_dir);
    if files.is_empty() {
        return Err(EvalError(format!(
            "{} holds no artifacts to keep as a reference",
            run_dir.display()
        )));
    }
    let copy = || -> std::io::Result<()> {
        if dest.is_dir() {
            std::fs::remove_dir_all(&dest)?;
        }
        for (rel, src) in &files {
            let target = dest.join(rel);
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::copy(src, target)?;
        }
        Ok(())
    };
    copy().map_err(|e| EvalError(format!("cannot install the reference for `{stem}`: {e}")))?;
    tracing::info!(stem, dest = %dest.display(), files = files.len(), "eval: reference installed");
    Ok(dest)
}

/// Copy the reference's non-bookkeeping files into `dest` (a calibration run folder).
pub fn copy_reference(reference: &Path, dest: &Path) -> std::io::Result<Vec<String>> {
    let mut copied = Vec::new();
    for (rel, src) in work_files(reference) {
        let target = dest.join(&rel);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::copy(&src, target)?;
        copied.push(rel);
    }
    Ok(copied)
}

/// Did the reference clear the floor? `None` = never scored (different from a fail).
pub fn calibration_ok(score: Option<i64>, minimum: i64) -> Option<bool> {
    score.map(|s| s >= minimum)
}

fn number(v: Option<&Value>) -> Option<f64> {
    match v {
        Some(Value::Number(n)) => n.as_f64(),
        _ => None,
    }
}

const BILLED_FIELDS: [&str; 6] = [
    "input_tokens",
    "output_tokens",
    "cache_creation_input_tokens",
    "inputTokens",
    "outputTokens",
    "cacheWriteTokens",
];
const CACHE_READ_FIELDS: [&str; 3] = [
    "cache_read_input_tokens",
    "cached_input_tokens",
    "cacheReadTokens",
];

fn sum_fields(usage: &Value, fields: &[&str]) -> i64 {
    fields
        .iter()
        .filter_map(|f| number(usage.get(f)))
        .map(|n| n as i64)
        .sum()
}

/// A hosted backend's `usage` as stats counters; a group with no reported field is absent,
/// never 0. Nothing billed and nothing read from cache = `{}`.
pub fn usage_raw(usage: &Value) -> Map<String, Value> {
    let mut raw = Map::new();
    if !usage.is_object() {
        return raw;
    }
    let billed = sum_fields(usage, &BILLED_FIELDS);
    if billed <= 0 && sum_fields(usage, &CACHE_READ_FIELDS) <= 0 {
        return raw;
    }
    raw.insert("billed_tokens".into(), json!(billed));
    let groups: [(&str, &[&str]); 4] = [
        ("input_tokens", &["input_tokens", "inputTokens"]),
        ("output_tokens", &["output_tokens", "outputTokens"]),
        (
            "cache_write_tokens",
            &["cache_creation_input_tokens", "cacheWriteTokens"],
        ),
        ("cache_read_tokens", &CACHE_READ_FIELDS),
    ];
    for (name, fields) in groups {
        if fields.iter().any(|f| number(usage.get(f)).is_some()) {
            raw.insert(name.into(), json!(sum_fields(usage, fields)));
        }
    }
    raw
}

fn marker_int(v: Option<&Value>) -> i64 {
    number(v).map_or(0, |n| (n as i64).max(0))
}

/// Harness `SAENGHARNESS_USAGE {json}` stderr markers combined the badge's way: input is the
/// peak, output sums, tok/s is output-weighted. No valid marker = `{}`.
pub fn usage_from_markers(stderr: &str) -> Map<String, Value> {
    let (mut peak_in, mut calls, mut total_out, mut prefilled, mut total_input) = (0, 0, 0, 0, 0);
    let mut cache_hit: Option<i64> = None;
    let mut uncached: Option<i64> = None;
    let mut generation_s = 0.0;
    for line in stderr.lines() {
        let Some(body) = line.trim_end().strip_prefix(USAGE_MARK) else {
            continue;
        };
        let Ok(Value::Object(data)) = serde_json::from_str::<Value>(body) else {
            continue;
        };
        let call_in = marker_int(data.get("input"));
        let call_out = marker_int(data.get("output"));
        calls += 1;
        peak_in = peak_in.max(call_in);
        total_out += call_out;
        prefilled += marker_int(data.get("prompt_n"));
        total_input += call_in;
        if data.contains_key("cache_hit") {
            let hit = marker_int(data.get("cache_hit"));
            cache_hit = Some(cache_hit.unwrap_or(0) + hit);
            uncached = Some(uncached.unwrap_or(0) + (call_in - hit).max(0));
        } else if data.contains_key("prompt_n") {
            uncached = Some(uncached.unwrap_or(0) + marker_int(data.get("prompt_n")).min(call_in));
        }
        if let Some(tps) = number(data.get("tok_per_s")).filter(|t| *t > 0.0)
            && call_out > 0
        {
            generation_s += call_out as f64 / tps;
        }
    }
    let mut raw = Map::new();
    if peak_in <= 0 && total_out <= 0 {
        return raw;
    }
    raw.insert("input_tokens".into(), json!(peak_in));
    raw.insert("input_tokens_kind".into(), json!("peak"));
    raw.insert("output_tokens".into(), json!(total_out));
    raw.insert("llm_calls".into(), json!(calls));
    if generation_s > 0.0 {
        raw.insert(
            "tokens_per_sec".into(),
            json!(total_out as f64 / generation_s),
        );
        raw.insert("generation_seconds".into(), json!(generation_s));
    }
    if prefilled > 0 {
        raw.insert("prefill_tokens".into(), json!(prefilled));
    }
    if let Some(hit) = cache_hit {
        raw.insert("cache_read_tokens".into(), json!(hit));
    }
    match uncached {
        None => raw.insert("billed_tokens".into(), json!(peak_in + total_out)),
        Some(u) => {
            raw.insert("badge_cache_tokens".into(), json!((total_input - u).max(0)));
            raw.insert("billed_tokens".into(), json!(u + total_out))
        }
    };
    raw
}

/// Everything measurable about one target turn: status, time, token counters (absent when
/// the backend reports none), tool activity and the artifact list.
pub fn harvest_stats(
    backend: &str,
    duration_s: f64,
    run_dir: &Path,
    status: &str,
    logs: Option<&(String, String)>,
) -> Value {
    let mut stats = Map::new();
    stats.insert("backend".into(), json!(backend));
    stats.insert("status".into(), json!(status));
    stats.insert(
        "duration_s".into(),
        json!((duration_s * 1000.0).round() / 1000.0),
    );
    if let Some((stdout, stderr)) = logs {
        let mut usage = usage_from_markers(stderr);
        if usage.is_empty() && !stdout.trim().is_empty() {
            let parsed = crate::claude::stream::parse_claude_result(stdout, stderr);
            // silent-ok: Option usage; no usage means no extra stats
            usage = parsed.usage.as_ref().map(usage_raw).unwrap_or_default();
        }
        stats.extend(usage);
        if !stdout.is_empty() {
            let activity = crate::live_progress::parse_claude(stdout)
                .or_else(|| crate::live_progress::parse_agy(stdout))
                .or_else(|| crate::live_progress::parse_harness(stdout));
            if let Some(a) = activity {
                stats.insert("tool_calls".into(), json!(a.tool_count));
                stats.insert("files_touched".into(), json!(a.file_count));
            }
        }
    }
    let artifacts = artifact_entries(run_dir);
    stats.insert("artifact_count".into(), json!(artifacts.len()));
    stats.insert("artifacts".into(), Value::Array(artifacts));
    Value::Object(stats)
}

/// Keep one turn's raw CLI output as `<label>.stdout.log` / `.stderr.log` (non-empty only),
/// before the next reset wipes the session.
pub fn preserve_log(run_dir: &Path, label: &str, logs: Option<&(String, String)>) {
    let Some((stdout, stderr)) = logs else {
        return;
    };
    for (text, suffix) in [(stdout, "stdout"), (stderr, "stderr")] {
        if text.is_empty() {
            continue;
        }
        let path = run_dir.join(format!("{label}.{suffix}.log"));
        if let Err(e) = std::fs::write(&path, text) {
            tracing::warn!(path = %path.display(), error = %e, "eval: turn log copy failed");
        }
    }
}

/// Run folders under `runs_dir` whose mtime is older than `keep_days`; each is deleted and
/// returned.
pub fn prune_run_dirs(runs_dir: &Path, keep_days: i64, now: f64) -> Vec<PathBuf> {
    let cutoff = now - keep_days as f64 * 86_400.0;
    let Ok(read) = std::fs::read_dir(runs_dir) else {
        return Vec::new();
    };
    let mut pruned = Vec::new();
    for entry in read.filter_map(|e| {
        e.inspect_err(|err| tracing::warn!(dir = %runs_dir.display(), error = %err, reason = "dir entry skipped", "eval: runs dir entry unreadable"))
            .ok()
    }) {
        let path = entry.path();
        let mtime = entry
            .metadata()
            .ok()
            .filter(|m| m.is_dir())
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs_f64());
        let Some(mtime) = mtime else { continue };
        if mtime >= cutoff {
            continue;
        }
        match std::fs::remove_dir_all(&path) {
            Ok(()) => pruned.push(path),
            Err(e) => {
                tracing::warn!(dir = %path.display(), error = %e, "eval: old run folder delete failed")
            }
        }
    }
    pruned.sort();
    pruned
}
