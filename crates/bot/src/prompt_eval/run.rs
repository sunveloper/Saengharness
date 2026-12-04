//! The runner: per-thread registry, the suite loop (prime, task, judge), multi-arm runs
//! and calibration (docs/prompt-eval.md). Blocking; the UI calls it off the event loop.

use std::collections::HashMap;
use std::panic::AssertUnwindSafe;
use std::path::Path;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::report::{ArmOutcome, write_json, write_report};
use super::suite::{self, prompt_stem};
use super::{
    Config, EvalError, EvalHost, EvalState, MODE_CALIBRATION, MODE_SUITE, STATUS_ERROR,
    STATUS_JUDGE_TAMPERED, STATUS_OK, STATUS_STOPPED, STATUS_TIMEOUT, judge_channel_id,
    pick_local_ctx, reset_eval_session, target_channel_id,
};
use crate::prompt_eval::judge::{build_judge_prompt, parse_judge_reply};
use crate::t;

pub const PRIME_PROMPT: &str = "Your working directory for the next task is:

{run_dir}

Every file you create for that task must be written inside that directory. Do
not create files anywhere else, and do not modify anything outside it.

Do not start any work yet — the task itself arrives in the next message. Reply
with the single word READY once you are working in that directory.";

pub fn busy() -> &'static str {
    t!(th: "⚠️ มี eval รันอยู่แล้วในเธรดนี้", en: "⚠️ An eval is already running in this thread")
}
pub fn stopped_reason() -> &'static str {
    t!(
        th: "หยุดตามคำสั่ง — ไม่ส่งให้ตัวตรวจ",
        en: "Stopped on request — not sent to the judge"
    )
}

static READY_RE: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"(?i)\bREADY\b").expect("static regex"));

/// What one run needs: the bot seam, paths/ceilings, and the owner thread it reports to.
#[derive(Clone)]
pub struct Ctx {
    pub host: Arc<dyn EvalHost>,
    pub cfg: Config,
    pub owner: u64,
}

/// One thread's in-flight run, read by the progress card's tick via [`active_run`].
#[derive(Clone, Debug, Default)]
pub struct Active {
    pub stop: bool,
    pub total: usize,
    pub index: usize,
    pub prompt: Option<String>,
    pub mode: String,
    pub arm: Option<String>,
    pub prompts: Vec<String>,
    pub results: Vec<Value>,
    pub phase: Option<String>,
    pub job_id: Option<String>,
    pub session_dir: Option<String>,
    pub backend: Option<String>,
    pub started: Option<Instant>,
}

/// In memory only: a restart kills the backend processes anyway.
static ACTIVE: LazyLock<Mutex<HashMap<u64, Active>>> = LazyLock::new(Default::default);

fn registry() -> std::sync::MutexGuard<'static, HashMap<u64, Active>> {
    ACTIVE.lock().unwrap_or_else(|e| e.into_inner())
}

/// Mark `owner` busy; `false` = a suite or calibration already runs there (they share the
/// judge session, which every judge turn wipes).
pub fn claim(owner: u64, mode: &str, prompts: Vec<String>, arm: Option<&str>) -> bool {
    let mut reg = registry();
    if reg.contains_key(&owner) {
        return false;
    }
    reg.insert(
        owner,
        Active {
            total: prompts.len(),
            mode: mode.into(),
            arm: arm.map(str::to_string),
            prompts,
            started: Some(Instant::now()),
            ..Default::default()
        },
    );
    true
}

pub fn release(owner: u64) {
    registry().remove(&owner);
}

pub fn is_running(owner: u64) -> bool {
    registry().contains_key(&owner)
}

pub fn active_run(owner: u64) -> Option<Active> {
    registry().get(&owner).cloned()
}

/// Stop after the current phase; `false` = nothing runs.
pub fn request_stop(owner: u64) -> bool {
    match registry().get_mut(&owner) {
        Some(run) => {
            run.stop = true;
            true
        }
        None => false,
    }
}

/// [`request_stop`] plus a kill of the in-flight turn, so the current phase returns now
/// instead of at its timeout.
pub fn request_hard_stop(host: &dyn EvalHost, owner: u64) -> bool {
    let job = {
        let mut reg = registry();
        let Some(run) = reg.get_mut(&owner) else {
            return false;
        };
        run.stop = true;
        run.job_id.clone()
    };
    if let Some(job) = job {
        tracing::info!(owner, job, "eval: hard stop kills the running turn");
        host.kill_job(&job);
    }
    true
}

fn stop_requested(owner: u64) -> bool {
    registry().get(&owner).is_some_and(|r| r.stop)
}

/// Fold an event's phase/job/session into the registry, then call the card; a panicking
/// card callback never kills the run.
fn emit(owner: u64, on_event: &mut dyn FnMut(&Value), payload: Value) {
    if let Some(run) = registry().get_mut(&owner) {
        run.phase = payload["event"].as_str().map(str::to_string);
        for (key, slot) in [
            ("job_id", &mut run.job_id),
            ("session_dir", &mut run.session_dir),
            ("backend", &mut run.backend),
        ] {
            if let Some(v) = payload[key].as_str().filter(|v| !v.is_empty()) {
                *slot = Some(v.to_string());
            }
        }
    }
    if std::panic::catch_unwind(AssertUnwindSafe(|| on_event(&payload))).is_err() {
        tracing::warn!(owner, "eval: progress callback panicked; run continues");
    }
}

/// One backend turn with a wall-clock ceiling: (reply, status, seconds). On expiry the
/// job is killed through the same path `!kill` uses.
pub fn run_turn(
    host: &Arc<dyn EvalHost>,
    prompt: &str,
    channel: u64,
    backend: &str,
    job: &str,
    timeout: Duration,
) -> (String, &'static str, f64) {
    let started = Instant::now();
    let (tx, rx) = mpsc::channel();
    let (h, p, b, j) = (
        host.clone(),
        prompt.to_string(),
        backend.to_string(),
        job.to_string(),
    );
    std::thread::spawn(move || {
        let out = std::panic::catch_unwind(AssertUnwindSafe(|| h.run(&b, &p, channel, &j)));
        // silent-ok: receiver is gone after the recv_timeout path gave up; the late result is meant to be dropped
        let _ = tx.send(out);
    });
    let (reply, status) = match rx.recv_timeout(timeout) {
        Ok(Ok(Ok(reply))) => {
            let status = if crate::kill_job::is_error_result(&reply) {
                STATUS_ERROR
            } else {
                STATUS_OK
            };
            (reply, status)
        }
        Ok(Ok(Err(e))) => {
            tracing::warn!(job, error = %e, "eval: turn raised");
            (format!("⚠️ backend error: {e}"), STATUS_ERROR)
        }
        Ok(Err(_)) | Err(RecvTimeoutError::Disconnected) => {
            tracing::error!(job, "eval: turn panicked");
            ("⚠️ backend error: panic".to_string(), STATUS_ERROR)
        }
        Err(RecvTimeoutError::Timeout) => {
            let secs = timeout.as_secs_f64();
            tracing::info!(job, timeout_s = secs, "eval: turn hit its ceiling, killing");
            host.kill_job(job);
            (
                t!(
                    th: format!("⚠️ backend เกินเวลา {secs:.0} วินาที"),
                    en: format!("⚠️ backend timed out after {secs:.0} s")
                ),
                STATUS_TIMEOUT,
            )
        }
    };
    (reply, status, started.elapsed().as_secs_f64())
}

fn clip(text: &str, n: usize) -> String {
    common::text::clip_chars(text, n).to_owned()
}

fn job_base(prefix: &str, index: usize, stem: &str) -> String {
    let hash = sha1_smol::Sha1::from(stem).digest().to_string();
    format!("{prefix}{index:02}-{}", &hash[..6])
}

fn now_iso() -> String {
    chrono::Local::now().format("%Y-%m-%dT%H:%M:%S").to_string()
}

fn mark_stopped(record: &mut Value, phase: &str) {
    tracing::info!(prompt = %record["prompt"], phase, "eval: stop honoured mid-prompt");
    record["status"] = json!(STATUS_STOPPED);
    record["score"] = Value::Null;
    record["verdict"] = Value::Null;
    record["forced_fail_reason"] = json!(stopped_reason());
}

/// Score one folder of artifacts into `record`. Shared verbatim by a scored and a
/// calibration run, so calibration measures the same instrument.
#[allow(clippy::too_many_arguments)]
fn judge_phase(
    ctx: &Ctx,
    state: &EvalState,
    record: &mut Value,
    prompt_path: &Path,
    prompt_text: &str,
    run_dir: &Path,
    target_status: &str,
    job: &str,
) -> Result<(), EvalError> {
    let stem = prompt_stem(prompt_path);
    let judge_cid = judge_channel_id(ctx.owner);
    let before = suite::manifest(run_dir);
    let judge_dir = reset_eval_session(ctx.host.as_ref(), judge_cid)?;
    ctx.host.apply_pick(
        judge_cid,
        &state.judge,
        state.judge_model.as_deref(),
        state.judge_effort.as_deref(),
        pick_local_ctx(
            ctx.host.local_url(&state.judge).is_some(),
            Some(&state.local_ctx),
        ),
    );
    let artifacts = suite::collect_artifacts(run_dir, ctx.cfg.artifact_cap, ctx.cfg.total_cap);
    if let Some(c) = suite::artifacts_clipped(&artifacts) {
        tracing::warn!(stem, truncated = ?c.truncated, omitted = ?c.omitted, "eval: artifacts clipped before judging");
        record["artifacts_clipped"] = json!({"truncated": c.truncated, "omitted": c.omitted});
    }
    let rubric = suite::load_rubric(prompt_path);
    record["rubric"] = rubric.as_ref().map_or(
        Value::Null,
        |r| json!({"version": r.version, "keys": r.keys()}),
    );
    let name = prompt_path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        // silent-ok: Option file_name of the prompt path; empty name is fine
        .unwrap_or_default();
    let prompt = build_judge_prompt(
        &name,
        prompt_text,
        &artifacts,
        target_status,
        rubric.as_ref(),
    );
    record["judge_prompt_chars"] = json!(prompt.chars().count());
    let (reply, status, secs) = run_turn(
        &ctx.host,
        &prompt,
        judge_cid,
        &state.judge,
        job,
        ctx.cfg.judge_timeout,
    );
    if status == STATUS_ERROR {
        tracing::warn!(stem, reply = %clip(&reply, 300), "eval: judge run errored");
    }
    suite::preserve_log(run_dir, "judge", ctx.host.take_job_logs(job).as_ref());
    let _ = judge_dir;
    let scored = parse_judge_reply(&reply, rubric.as_ref());
    if let Some(p) = &scored.rubric_problems {
        tracing::warn!(stem, problems = ?p, "eval: judge breakdown does not fit the rubric");
        record["rubric_problems"] = json!(p);
    }
    record["score"] = json!(scored.score);
    record["breakdown"] = scored.breakdown;
    record["issues"] = json!(scored.issues);
    record["verdict"] = json!(scored.verdict);
    record["judge_status"] = json!(status);
    record["judge_duration_s"] = json!((secs * 1000.0).round() / 1000.0);
    let after = suite::manifest(run_dir);
    if after != before {
        let mut changed: Vec<&String> = before
            .keys()
            .chain(after.keys())
            .filter(|k| before.get(*k) != after.get(*k))
            .collect();
        changed.sort();
        changed.dedup();
        tracing::warn!(stem, changed = ?changed, "eval: judge modified the run folder");
        record["status"] = json!(STATUS_JUDGE_TAMPERED);
        record["score"] = Value::Null;
        record["tampered_paths"] = json!(changed);
    }
    Ok(())
}

/// The local server the target or the judge runs on, if either does.
fn local_url(host: &dyn EvalHost, state: &EvalState) -> Option<String> {
    host.local_url(&state.target)
        .or_else(|| host.local_url(&state.judge))
}

fn finish(ctx: &Ctx, run_dir: &Path, record: &Value, store: bool) {
    write_json(&run_dir.join("result.json"), record);
    write_report(run_dir, record);
    if store && let Err(e) = ctx.host.store_run(record) {
        tracing::warn!(run_dir = %run_dir.display(), error = %e, "eval: run row store failed");
    }
}

/// Prime, task, judge for one prompt. `arm` is tagged before `result.json` is written.
#[allow(clippy::too_many_arguments)]
fn run_one_prompt(
    ctx: &Ctx,
    state: &EvalState,
    arm: Option<&str>,
    prompt_path: &Path,
    index: usize,
    total: usize,
    on_event: &mut dyn FnMut(&Value),
) -> Result<Value, EvalError> {
    let started = Instant::now();
    let stem = prompt_stem(prompt_path);
    let prompt_text = std::fs::read_to_string(prompt_path)
        .map_err(|e| EvalError(format!("cannot read {}: {e}", prompt_path.display())))?;
    let day = chrono::Local::now().date_naive();
    let run_dir = suite::next_run_dir(&stem, &ctx.cfg.runs_dir, day)?;
    let run_dir_s = run_dir.display().to_string();
    let target_cid = target_channel_id(ctx.owner);
    let base = job_base("eval", index, &stem);
    let mut record = json!({
        "prompt": stem,
        "prompt_file": prompt_path.display().to_string(),
        "run_dir": run_dir_s,
        "mode": MODE_SUITE,
        "target": state.target,
        "target_model": state.target_model,
        "target_effort": state.target_effort,
        "judge": state.judge,
        "judge_model": state.judge_model,
        "judge_effort": state.judge_effort,
        "local_ctx": state.local_ctx,
        "started_at": now_iso(),
    });
    if let Some(a) = arm {
        record["arm"] = json!(a);
    }
    tracing::info!(stem, index, total, target = %state.target, judge = %state.judge, arm, "eval: prompt start");

    let target_dir = reset_eval_session(ctx.host.as_ref(), target_cid)?;
    let target_dir_s = target_dir.display().to_string();
    ctx.host.apply_pick(
        target_cid,
        &state.target,
        state.target_model.as_deref(),
        state.target_effort.as_deref(),
        pick_local_ctx(
            ctx.host.local_url(&state.target).is_some(),
            Some(&state.local_ctx),
        ),
    );
    ctx.host.set_repo(target_cid, &run_dir);
    let (section, via, sha1) = ctx.host.rules_section(&state.target);
    record["rules_via"] = json!(via);
    record["rules_sha1"] = json!(sha1);
    let mut prime = PRIME_PROMPT.replace("{run_dir}", &run_dir_s);
    if !section.is_empty() {
        prime.push_str("\n\n");
        prime.push_str(&section);
    }
    let prime_job = format!("{base}-prime");
    let event = |name: &str, job: &str, session: &str, backend: &str| {
        json!({"event": name, "index": index, "total": total, "prompt": stem,
               "run_dir": run_dir_s, "job_id": job, "session_dir": session, "backend": backend})
    };
    emit(
        ctx.owner,
        on_event,
        event("prime", &prime_job, &target_dir_s, &state.target),
    );
    let (prime_reply, _, _) = run_turn(
        &ctx.host,
        &prime,
        target_cid,
        &state.target,
        &prime_job,
        ctx.cfg.target_timeout,
    );
    let ack = READY_RE.is_match(&prime_reply);
    record["acknowledged"] = json!(ack);
    if !ack {
        tracing::info!(stem, reply = %clip(&prime_reply, 200), "eval: target did not reply READY");
    }
    suite::preserve_log(
        &run_dir,
        "target-prime",
        ctx.host.take_job_logs(&prime_job).as_ref(),
    );

    if stop_requested(ctx.owner) {
        mark_stopped(&mut record, "prime");
    } else {
        let task_job = format!("{base}-task");
        emit(
            ctx.owner,
            on_event,
            event("task", &task_job, &target_dir_s, &state.target),
        );
        let (reply, status, secs) = run_turn(
            &ctx.host,
            &prompt_text,
            target_cid,
            &state.target,
            &task_job,
            ctx.cfg.target_timeout,
        );
        record["target_reply"] = json!(reply);
        record["status"] = json!(status);
        if status == STATUS_ERROR {
            tracing::warn!(stem, reply = %clip(&reply, 300), "eval: target run errored");
        }
        let logs = ctx.host.take_job_logs(&task_job);
        let stats = suite::harvest_stats(&state.target, secs, &run_dir, status, logs.as_ref());
        write_json(&run_dir.join("stats.json"), &stats);
        suite::preserve_log(&run_dir, "target-task", logs.as_ref());
        let no_artifacts = stats["artifacts"].as_array().is_none_or(Vec::is_empty);
        record["stats"] = stats;
        if stop_requested(ctx.owner) {
            mark_stopped(&mut record, "task");
        } else if status == STATUS_TIMEOUT {
            record["score"] = Value::Null;
            record["verdict"] = Value::Null;
            record["forced_fail_reason"] = json!(t!(
                th: format!(
                    "เกินเวลา {:.0} วินาที — ไม่ส่งให้ตัวตรวจ ถือว่า fail ทันที",
                    ctx.cfg.target_timeout.as_secs_f64()
                ),
                en: format!(
                    "Timed out after {:.0} s — not sent to the judge, counted as a fail",
                    ctx.cfg.target_timeout.as_secs_f64()
                )
            ));
            tracing::info!(stem, "eval: forced fail, target timeout, judge skipped");
        } else if status == STATUS_ERROR && no_artifacts {
            record["score"] = Value::Null;
            record["verdict"] = Value::Null;
            record["forced_fail_reason"] = json!(t!(
                th: "target error และไม่มีไฟล์ใดถูกสร้าง — ไม่ส่งให้ตัวตรวจ ถือว่า fail ทันที",
                en: "target error and no file was created — not sent to the judge, counted as a fail"
            ));
            tracing::info!(
                stem,
                "eval: forced fail, target errored with no artifacts, judge skipped"
            );
        } else {
            let judge_job = format!("{base}-judge");
            let judge_session = ctx.host.session_dir(judge_channel_id(ctx.owner));
            emit(
                ctx.owner,
                on_event,
                event(
                    "judge",
                    &judge_job,
                    &judge_session.display().to_string(),
                    &state.judge,
                ),
            );
            judge_phase(
                ctx,
                state,
                &mut record,
                prompt_path,
                &prompt_text,
                &run_dir,
                status,
                &judge_job,
            )?;
            if stop_requested(ctx.owner) && record["judge_status"] != json!(STATUS_OK) {
                mark_stopped(&mut record, "judge");
            }
        }
    }
    if let Some(url) = local_url(ctx.host.as_ref(), state) {
        record["llamacpp_models"] = ctx.host.llamacpp_models(&url).unwrap_or(Value::Null);
    }
    record["finished_at"] = json!(now_iso());
    record["total_duration_s"] = json!(started.elapsed().as_secs_f64());
    finish(ctx, &run_dir, &record, true);
    tracing::info!(stem, status = %record["status"], score = %record["score"], "eval: prompt done");
    Ok(record)
}

/// A prompt that could not even start (unreadable file, no free run folder, session
/// reset refused) becomes an error row, so the card always gets an outcome.
fn error_record(state: &EvalState, arm: Option<&str>, stem: &str, err: &EvalError) -> Value {
    tracing::error!(stem, error = %err, "eval: prompt failed before scoring");
    let mut r = json!({"prompt": stem, "status": STATUS_ERROR, "score": null,
                       "error": err.0, "target": state.target, "judge": state.judge});
    if let Some(a) = arm {
        r["arm"] = json!(a);
    }
    r
}

#[derive(Clone, Debug, Default)]
pub struct SuiteOutcome {
    pub error: Option<String>,
    pub results: Vec<Value>,
    pub stopped: bool,
}

/// Every selected prompt through target then judge. `on_event` gets `prime`, `task`,
/// `judge`, `prompt_done`, `stopped`, `suite_done`.
pub fn run_suite(
    ctx: &Ctx,
    state: &EvalState,
    arm: Option<&str>,
    on_event: &mut dyn FnMut(&Value),
) -> SuiteOutcome {
    if let Some(problem) = suite::suite_problem(&ctx.cfg.suite_dir) {
        tracing::warn!(dir = %ctx.cfg.suite_dir.display(), "eval: suite unusable");
        return SuiteOutcome {
            error: Some(problem),
            ..Default::default()
        };
    }
    let prompts = suite::selected_prompt_paths(
        &state.selected_prompts,
        &suite::discover_prompts(&ctx.cfg.suite_dir),
    );
    let stems: Vec<String> = prompts.iter().map(|p| prompt_stem(p)).collect();
    if !claim(ctx.owner, MODE_SUITE, stems, arm) {
        return SuiteOutcome {
            error: Some(busy().into()),
            ..Default::default()
        };
    }
    tracing::info!(
        owner = ctx.owner,
        prompts = prompts.len(),
        arm,
        "eval: suite start"
    );
    let total = prompts.len();
    let mut results = Vec::new();
    let mut stopped = false;
    for (i, path) in prompts.iter().enumerate() {
        let index = i + 1;
        {
            let mut reg = registry();
            if let Some(run) = reg.get_mut(&ctx.owner) {
                stopped = run.stop;
                if !stopped {
                    run.index = index;
                    run.prompt = Some(prompt_stem(path));
                }
            }
        }
        if stopped {
            emit(
                ctx.owner,
                on_event,
                json!({"event": "stopped", "index": index, "total": total}),
            );
            break;
        }
        let record = run_one_prompt(ctx, state, arm, path, index, total, on_event)
            .unwrap_or_else(|e| error_record(state, arm, &prompt_stem(path), &e));
        stopped = record["status"] == STATUS_STOPPED;
        if let Some(run) = registry().get_mut(&ctx.owner) {
            run.results.push(record.clone());
        }
        emit(
            ctx.owner,
            on_event,
            json!({"event": "prompt_done", "index": index, "total": total, "record": record}),
        );
        results.push(record);
        if stopped {
            emit(
                ctx.owner,
                on_event,
                json!({"event": "stopped", "index": index, "total": total}),
            );
            break;
        }
    }
    release(ctx.owner);
    tracing::info!(
        owner = ctx.owner,
        done = results.len(),
        stopped,
        "eval: suite done"
    );
    on_event(&json!({"event": "suite_done", "results": results}));
    SuiteOutcome {
        error: None,
        results,
        stopped,
    }
}

#[derive(Clone, Debug, Default)]
pub struct MultiOutcome {
    pub error: Option<String>,
    pub stopped: bool,
    pub arms: Vec<ArmOutcome>,
}

impl MultiOutcome {
    /// Every arm's rows in arm order (what `eval_zero_packet` and the tables read).
    pub fn flat_results(&self) -> Vec<Value> {
        self.arms.iter().flat_map(|a| a.results.clone()).collect()
    }
}

/// The same prompt set through each arm's override, in order. A failed arm is recorded
/// and the rest still run; a stop ends the current arm and starts no further one.
pub fn run_multi_arm(
    ctx: &Ctx,
    state: &EvalState,
    on_event: &mut dyn FnMut(&Value),
) -> MultiOutcome {
    if state.arms.is_empty() {
        let out = run_suite(ctx, state, None, on_event);
        return MultiOutcome {
            error: out.error.clone(),
            stopped: out.stopped,
            arms: vec![ArmOutcome {
                name: String::new(),
                error: out.error,
                results: out.results,
            }],
        };
    }
    let mut arms = Vec::new();
    let mut stopped = false;
    for arm in &state.arms {
        let arm_state = state.with_arm(arm);
        tracing::info!(arm = %arm.name, target = %arm_state.target, judge = %arm_state.judge, "eval: arm start");
        on_event(
            &json!({"event": "arm", "arm": arm.name, "target": arm_state.target,
                         "judge": arm_state.judge}),
        );
        let out = run_suite(ctx, &arm_state, Some(&arm.name), on_event);
        stopped |= out.stopped;
        arms.push(ArmOutcome {
            name: arm.name.clone(),
            error: out.error,
            results: out.results,
        });
        if stopped {
            break;
        }
    }
    MultiOutcome {
        error: None,
        stopped,
        arms,
    }
}

#[derive(Clone, Debug, Default)]
pub struct CalibrationOutcome {
    pub error: Option<String>,
    pub results: Vec<Value>,
    pub skipped: Vec<String>,
    pub stopped: bool,
}

/// Re-score every reference build through the live judge and rubric; measures the
/// scorer. Prompts with no reference are named in `skipped`, not run.
pub fn run_calibration(
    ctx: &Ctx,
    state: &EvalState,
    on_event: &mut dyn FnMut(&Value),
) -> CalibrationOutcome {
    if let Some(problem) = suite::suite_problem(&ctx.cfg.suite_dir) {
        return CalibrationOutcome {
            error: Some(problem),
            ..Default::default()
        };
    }
    let all = suite::discover_prompts(&ctx.cfg.suite_dir);
    let skipped: Vec<String> = all
        .iter()
        .filter(|p| !suite::has_reference(p))
        .map(|p| prompt_stem(p))
        .collect();
    let prompts = suite::selected_prompt_paths(
        &state.selected_prompts,
        &suite::calibratable_prompts(&ctx.cfg.suite_dir),
    );
    if prompts.is_empty() {
        return CalibrationOutcome {
            error: Some(t!(
                th: format!(
                    "❌ ยังไม่มี reference build — สร้างด้วย `!eval promote <run-dir>` หรือวางไฟล์ไว้ใน `{}`",
                    ctx.cfg.suite_dir.join(suite::REFERENCE_DIR_NAME).display()
                ),
                en: format!(
                    "❌ No reference build yet — create one with `!eval promote <run-dir>` or put the files in `{}`",
                    ctx.cfg.suite_dir.join(suite::REFERENCE_DIR_NAME).display()
                )
            )),
            ..Default::default()
        };
    }
    let stems: Vec<String> = prompts.iter().map(|p| prompt_stem(p)).collect();
    if !claim(ctx.owner, MODE_CALIBRATION, stems, None) {
        return CalibrationOutcome {
            error: Some(busy().into()),
            skipped,
            ..Default::default()
        };
    }
    tracing::info!(owner = ctx.owner, prompts = prompts.len(), skipped = ?skipped, "eval: calibration start");
    let total = prompts.len();
    let mut results = Vec::new();
    let mut stopped = false;
    for (i, path) in prompts.iter().enumerate() {
        let index = i + 1;
        {
            let mut reg = registry();
            if let Some(run) = reg.get_mut(&ctx.owner) {
                stopped = run.stop;
                if !stopped {
                    run.index = index;
                    run.prompt = Some(prompt_stem(path));
                }
            }
        }
        if stopped {
            emit(
                ctx.owner,
                on_event,
                json!({"event": "stopped", "index": index, "total": total}),
            );
            break;
        }
        let record =
            calibrate_one_prompt(ctx, state, path, index, total, on_event).unwrap_or_else(|e| {
                let mut r = error_record(state, None, &prompt_stem(path), &e);
                r["mode"] = json!(MODE_CALIBRATION);
                r["calibration_ok"] = Value::Null;
                r
            });
        if let Some(run) = registry().get_mut(&ctx.owner) {
            run.results.push(record.clone());
        }
        emit(
            ctx.owner,
            on_event,
            json!({"event": "prompt_done", "index": index, "total": total, "record": record}),
        );
        results.push(record);
    }
    release(ctx.owner);
    tracing::info!(
        owner = ctx.owner,
        done = results.len(),
        stopped,
        "eval: calibration done"
    );
    on_event(&json!({"event": "calibration_done", "results": results, "skipped": skipped}));
    CalibrationOutcome {
        error: None,
        results,
        skipped,
        stopped,
    }
}

fn calibrate_one_prompt(
    ctx: &Ctx,
    state: &EvalState,
    prompt_path: &Path,
    index: usize,
    total: usize,
    on_event: &mut dyn FnMut(&Value),
) -> Result<Value, EvalError> {
    let stem = prompt_stem(prompt_path);
    let mut record = json!({
        "prompt": stem,
        "prompt_file": prompt_path.display().to_string(),
        "mode": MODE_CALIBRATION,
        "target": null,
        "judge": state.judge,
        "judge_model": state.judge_model,
        "judge_effort": state.judge_effort,
        "calibration_min": ctx.cfg.calibration_min,
        "started_at": now_iso(),
    });
    let prompt_text = std::fs::read_to_string(prompt_path)
        .map_err(|e| EvalError(format!("cannot read {}: {e}", prompt_path.display())))?;
    let source = suite::reference_dir(prompt_path);
    let day = chrono::Local::now().date_naive();
    let run_dir = suite::next_run_dir(
        &format!("{stem}{}", suite::CALIBRATION_STEM_SUFFIX),
        &ctx.cfg.runs_dir,
        day,
    )?;
    record["run_dir"] = json!(run_dir.display().to_string());
    record["reference_dir"] = json!(source.display().to_string());
    let copied = suite::copy_reference(&source, &run_dir)
        .map_err(|e| EvalError(format!("cannot copy the reference build: {e}")))?;
    record["reference_files"] = json!(copied.len());
    record["status"] = json!(STATUS_OK);
    let job = format!("{}-judge", job_base("calib", index, &stem));
    let session = ctx.host.session_dir(judge_channel_id(ctx.owner));
    emit(
        ctx.owner,
        on_event,
        json!({"event": "calibrate", "index": index, "total": total, "prompt": stem,
               "run_dir": record["run_dir"], "job_id": job,
               "session_dir": session.display().to_string(), "backend": state.judge}),
    );
    judge_phase(
        ctx,
        state,
        &mut record,
        prompt_path,
        &prompt_text,
        &run_dir,
        STATUS_OK,
        &job,
    )?;
    let ok = suite::calibration_ok(record["score"].as_i64(), ctx.cfg.calibration_min);
    record["calibration_ok"] = json!(ok);
    if ok == Some(false) {
        tracing::warn!(stem, score = %record["score"], floor = ctx.cfg.calibration_min,
            "eval: calibration BELOW FLOOR, suspect the rubric or the judge");
    }
    record["finished_at"] = json!(now_iso());
    finish(ctx, &run_dir, &record, false);
    Ok(record)
}
