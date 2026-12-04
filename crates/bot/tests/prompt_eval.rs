//! Prompt-eval state, suite files, judge prompt/parse and report text (docs/prompt-eval.md).
//! The runner itself is in `prompt_eval_run.rs`.

use crate::models_fake;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use bot::prompt_eval::judge::{build_judge_prompt, parse_judge_reply};
use bot::prompt_eval::report::{
    ArmOutcome, SUMMARY_COLUMNS, build_comparison_report, calibration_rows, format_duration,
    summary_rows,
};
use bot::prompt_eval::suite::{self, Artifact};
use bot::prompt_eval::{self as pe, Eval, EvalState};
use chrono::NaiveDate;
use serde_json::{Value, json};

const CH: u64 = 5150;

fn day() -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 9, 10).unwrap()
}

fn eval_env() -> (crate::scratch::Scratch, Eval, Arc<models_fake::FakeThreads>) {
    let models_fake::Env {
        models,
        threads,
        tmp,
        ..
    } = models_fake::blank();
    let conn = common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    (tmp, Eval::new(conn, Arc::new(models)), threads)
}

fn settings(pairs: &[(&str, &str)]) -> common::config::Settings {
    let map: HashMap<String, String> = pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    let dir = tempfile::tempdir().unwrap();
    common::config::load(&dir.path().join("config.toml"), move |k| {
        map.get(k).cloned()
    })
    .unwrap()
}

fn suite_dir(root: &Path, names: &[&str]) -> PathBuf {
    let dir = root.join("suite");
    std::fs::create_dir_all(&dir).unwrap();
    for n in names {
        std::fs::write(dir.join(format!("{n}.md")), format!("Build {n}.")).unwrap();
    }
    dir
}

fn rubric(root: &Path, stem: &str, criteria: Value) -> PathBuf {
    let dir = root.join("suite").join(suite::RUBRIC_DIR_NAME);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join(format!("{stem}.json")),
        json!({"version": 1, "criteria": criteria}).to_string(),
    )
    .unwrap();
    root.join("suite").join(format!("{stem}.md"))
}

fn ab() -> Value {
    json!([{"key": "a", "max": 60, "what": "first half"},
           {"key": "b", "max": 40, "what": "second half"}])
}

fn reference(root: &Path, stem: &str, files: &[(&str, &str)]) -> PathBuf {
    let dir = root
        .join("suite")
        .join(suite::REFERENCE_DIR_NAME)
        .join(stem);
    let files: Vec<(&str, &str)> = if files.is_empty() {
        vec![("index.html", "<html>reference build</html>")]
    } else {
        files.to_vec()
    };
    for (name, text) in files {
        let p = dir.join(name);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    dir
}

fn stems(paths: &[PathBuf]) -> Vec<String> {
    paths.iter().map(|p| suite::prompt_stem(p)).collect()
}

fn s(v: &[&str]) -> Vec<String> {
    v.iter().map(|x| x.to_string()).collect()
}

// ── usage ────────────────────────────────────────────────────────
#[test]
fn hosted_usage_splits_input_and_output() {
    let raw = suite::usage_raw(&json!({"input_tokens": 100, "output_tokens": 30,
                                       "cache_read_input_tokens": 900}));
    assert_eq!(raw["input_tokens"], 100);
    assert_eq!(raw["output_tokens"], 30);
    assert_eq!(raw["cache_read_tokens"], 900);
    assert_eq!(raw["billed_tokens"], 130);
}

#[test]
fn unreported_usage_groups_are_absent_not_zero() {
    assert!(!suite::usage_raw(&json!({"input_tokens": 5})).contains_key("cache_write_tokens"));
    assert!(suite::usage_raw(&Value::Null).is_empty());
    assert!(suite::usage_raw(&json!({"input_tokens": true})).is_empty());
}

#[test]
fn harness_markers_match_the_badge_maths() {
    let stderr = "SAENGHARNESS_USAGE {\"input\": 8000, \"output\": 100, \"tok_per_s\": 40.0, \"prompt_n\": 500}\n\
                  SAENGHARNESS_USAGE {\"input\": 20000, \"output\": 300, \"tok_per_s\": 20.0, \"prompt_n\": 700}";
    let raw = suite::usage_from_markers(stderr);
    assert_eq!(raw["input_tokens"], 20000);
    assert_eq!(raw["input_tokens_kind"], "peak");
    assert_eq!(raw["output_tokens"], 400);
    assert_eq!(raw["llm_calls"], 2);
    assert_eq!(raw["prefill_tokens"], 1200);
    let tps = raw["tokens_per_sec"].as_f64().unwrap();
    assert!((tps - 400.0 / 17.5).abs() < 1e-9);
}

#[test]
fn markers_without_prefill_leave_the_field_out() {
    let raw = suite::usage_from_markers("SAENGHARNESS_USAGE {\"input\": 10, \"output\": 5}");
    assert!(!raw.contains_key("prefill_tokens"));
    assert!(!raw.contains_key("tokens_per_sec"));
}

#[test]
fn malformed_markers_are_skipped() {
    assert!(
        suite::usage_from_markers("SAENGHARNESS_USAGE {not json}\nSAENGHARNESS_USAGE []")
            .is_empty()
    );
}

// ── state ────────────────────────────────────────────────────────
#[test]
fn state_defaults_when_no_row() {
    let (_t, ev, _e) = eval_env();
    let st = ev.get_state(CH);
    assert_eq!(st.target, pe::DEFAULT_TARGET);
    assert_eq!(pe::DEFAULT_TARGET, "anvil", "M10.4d: the default profile");
    assert_eq!(st.judge, pe::DEFAULT_JUDGE);
    assert_eq!((st.judge_model, st.judge_effort), (None, None));
    assert_eq!((st.target_model, st.target_effort), (None, None));
}

#[test]
fn claude_judge_defaults_to_the_pinned_pair_and_resets_on_switch() {
    let (_t, ev, _e) = eval_env();
    let st = ev.set_judge(CH, "claude").unwrap();
    assert_eq!(st.judge_model.as_deref(), Some(pe::DEFAULT_JUDGE_MODEL));
    assert_eq!(st.judge_effort.as_deref(), Some(pe::DEFAULT_JUDGE_EFFORT));
    let st = ev.set_judge(CH, "agy").unwrap();
    assert_eq!((st.judge_model, st.judge_effort), (None, None));
}

#[test]
fn model_picks_round_trip_and_reject_foreign_values() {
    let (_t, ev, _e) = eval_env();
    ev.set_target(CH, "claude").unwrap();
    let st = ev.set_target_pick(CH, "haiku|low").unwrap();
    assert_eq!(st.target_model.as_deref(), Some("haiku"));
    assert_eq!(st.target_effort.as_deref(), Some("low"));
    let st = ev.set_judge_pick(CH, "gemini-3.8-flash|high").unwrap();
    assert_eq!(st.judge_model.as_deref(), Some("gemini-3.8-flash"));
    assert!(ev.set_judge_pick(CH, "opus|high").is_none());
    let st = ev.get_state(CH);
    assert_eq!(st.judge_model.as_deref(), Some("gemini-3.8-flash"));
    assert_eq!(st.judge_effort.as_deref(), Some("high"));
    assert_eq!(
        st.target_model.as_deref(),
        Some("haiku"),
        "pick survives a reload"
    );
    assert!(
        ev.set_target(CH, "anvil:box")
            .unwrap()
            .target_model
            .is_none()
    );
    let cleared = ev
        .set_judge_pick(CH, bot::model_pick::DEFAULT_VALUE)
        .unwrap();
    assert!(cleared.judge_model.is_none());
}

#[test]
fn apply_pick_writes_thread_files_only_for_an_offered_pair() {
    let e = models_fake::blank();
    let cid = 777_001;
    pe::apply_pick(&e.models, cid, "claude", Some("opus"), Some("high"));
    assert_eq!(e.threads.file(cid, "model").as_deref(), Some("opus"));
    assert_eq!(e.threads.file(cid, "effort").as_deref(), Some("high"));
    pe::apply_pick(&e.models, cid, "agy", Some("opus"), Some("high"));
    assert_eq!(e.threads.file(cid, "model"), None);
    assert_eq!(e.threads.file(cid, "effort"), None);
}

#[test]
fn local_ctx_toggles_between_the_two_profiles_and_persists() {
    let (_t, ev, _e) = eval_env();
    assert_eq!(ev.get_state(CH).local_ctx, "128K");
    assert_eq!(ev.toggle_local_ctx(CH).local_ctx, "80K");
    assert_eq!(ev.get_state(CH).local_ctx, "80K");
    assert_eq!(ev.toggle_local_ctx(CH).local_ctx, "128K");
}

#[test]
fn unknown_stored_local_ctx_falls_back_to_the_default() {
    let (_t, ev, _e) = eval_env();
    ev.put_raw_state(CH, r#"{"local_ctx": "999K"}"#);
    assert_eq!(ev.get_state(CH).local_ctx, "128K");
}

#[test]
fn local_ctx_pins_only_on_a_local_backend() {
    assert_eq!(pe::pick_local_ctx(true, Some("80K")), Some("80K"));
    assert_eq!(pe::pick_local_ctx(false, Some("80K")), None);
}

#[test]
fn damaged_state_degrades_to_defaults() {
    let (_t, ev, _e) = eval_env();
    for body in ["", "{", "[]", r#"{"target": 7}"#, "null"] {
        ev.put_raw_state(CH, body);
        assert_eq!(ev.get_state(CH).target, pe::DEFAULT_TARGET, "body {body:?}");
    }
}

#[test]
fn unknown_backend_is_rejected_on_write() {
    let (_t, ev, _e) = eval_env();
    assert!(ev.set_target(CH, "notabackend").is_none());
    assert_eq!(ev.get_state(CH).target, pe::DEFAULT_TARGET);
}

#[test]
fn set_target_and_judge_roundtrip() {
    let (_t, ev, _e) = eval_env();
    assert_eq!(ev.set_target(CH, "claude").unwrap().target, "claude");
    assert_eq!(ev.set_judge(CH, "anvil:box").unwrap().judge, "anvil:box");
    let st = ev.get_state(CH);
    assert_eq!(
        (st.target.as_str(), st.judge.as_str()),
        ("claude", "anvil:box")
    );
}

#[test]
fn switching_to_sonnet_keeps_xhigh() {
    let (_t, ev, _e) = eval_env();
    ev.set_judge(CH, "claude");
    ev.set_judge_model(CH, "opus");
    ev.set_judge_effort(CH, "xhigh").unwrap();
    assert_eq!(
        ev.set_judge_model(CH, "sonnet")
            .unwrap()
            .judge_effort
            .as_deref(),
        Some("xhigh")
    );
}

#[test]
fn effort_the_model_does_not_offer_is_rejected() {
    let (_t, ev, _e) = eval_env();
    ev.set_judge(CH, "claude");
    ev.set_judge_model(CH, "sonnet");
    assert!(ev.set_judge_effort(CH, "ultra").is_none());
}

#[test]
fn selected_prompts_round_trip_and_accept_empty() {
    let (_t, ev, _e) = eval_env();
    assert!(ev.get_state(CH).selected_prompts.is_empty());
    ev.set_selected_prompts(CH, &s(&["beta"]));
    assert_eq!(ev.get_state(CH).selected_prompts, s(&["beta"]));
    ev.set_selected_prompts(CH, &[]);
    assert!(ev.get_state(CH).selected_prompts.is_empty());
}

#[test]
fn set_arms_validates_and_stores_overrides() {
    let (_t, ev, _e) = eval_env();
    let st = ev
        .set_arms(CH, &json!([{"name": "fast", "target": "claude"}]))
        .unwrap();
    assert_eq!(
        serde_json::to_value(&st.arms).unwrap(),
        json!([{"name": "fast", "target": "claude"}])
    );
    assert_eq!(ev.get_state(CH).arms, st.arms);
}

#[test]
fn set_arms_replaces_within_the_list_and_can_clear() {
    let (_t, ev, _e) = eval_env();
    let st = ev
        .set_arms(
            CH,
            &json!([{"name": "fast", "target": "claude"},
                               {"name": "fast", "target": "agy"}]),
        )
        .unwrap();
    assert_eq!(
        serde_json::to_value(&st.arms).unwrap(),
        json!([{"name": "fast", "target": "agy"}])
    );
    assert!(ev.set_arms(CH, &json!([])).unwrap().arms.is_empty());
}

#[test]
fn set_arms_rejects_invalid_entries() {
    let (_t, ev, _e) = eval_env();
    for bad in [
        json!([{"target": "claude"}]),
        json!([{"name": ""}]),
        json!([{"name": "x", "target": "nope"}]),
        json!([{"name": "x", "judge_effort": "mega"}]),
        json!([{"name": "x", "unknown": 1}]),
        json!("fast"),
    ] {
        assert!(ev.set_arms(CH, &bad).is_none(), "{bad}");
        assert!(ev.get_state(CH).arms.is_empty());
    }
}

#[test]
fn set_arms_checks_the_model_against_the_arms_own_judge() {
    let (_t, ev, _e) = eval_env();
    assert!(
        ev.set_arms(
            CH,
            &json!([{"name": "x", "judge": "agy", "judge_model": "opus"}])
        )
        .is_none()
    );
    assert!(
        ev.set_arms(
            CH,
            &json!([{"name": "x", "judge": "claude", "judge_model": "opus"}])
        )
        .is_some()
    );
    let ok = json!([{"name": "y", "judge": "agy", "judge_model": "gemini-3.8-flash", "judge_effort": "high"}]);
    assert!(ev.set_arms(CH, &ok).is_some());
}

#[test]
fn get_state_drops_a_damaged_arms_field() {
    let (_t, ev, _e) = eval_env();
    ev.put_raw_state(CH, r#"{"arms": "garbage"}"#);
    assert!(ev.get_state(CH).arms.is_empty());
}

#[test]
fn arm_override_drops_a_stale_target_pick() {
    let st = EvalState {
        target: "claude".into(),
        target_model: Some("haiku".into()),
        ..Default::default()
    };
    let arm = pe::Arm {
        name: "g".into(),
        target: Some("agy".into()),
        ..Default::default()
    };
    let armed = st.with_arm(&arm);
    assert_eq!((armed.target.as_str(), armed.target_model), ("agy", None));
}

// ── suite files ─────────────────────────────────────────────────
#[test]
fn selection_empty_narrow_and_stale() {
    let t = tempfile::tempdir().unwrap();
    let dir = suite_dir(t.path(), &["alpha", "beta"]);
    let all = suite::discover_prompts(&dir);
    assert_eq!(
        stems(&suite::selected_prompt_paths(&[], &all)),
        s(&["alpha", "beta"])
    );
    assert_eq!(
        stems(&suite::selected_prompt_paths(&s(&["beta"]), &all)),
        s(&["beta"])
    );
    assert_eq!(
        stems(&suite::selected_prompt_paths(&s(&["gone"]), &all)),
        s(&["alpha", "beta"])
    );
}

#[test]
fn run_folders_number_first_next_gap_and_exhaust() {
    let t = tempfile::tempdir().unwrap();
    let runs = t.path().join("eval-runs");
    let first = suite::next_run_dir("sand-physics", &runs, day()).unwrap();
    assert_eq!(first.file_name().unwrap(), "sand-physics-2026091001");
    suite::next_run_dir("sand-physics", &runs, day()).unwrap();
    let third = suite::next_run_dir("sand-physics", &runs, day()).unwrap();
    assert!(third.ends_with("sand-physics-2026091003"));
    std::fs::remove_dir(runs.join("sand-physics-2026091002")).unwrap();
    let gap = suite::next_run_dir("sand-physics", &runs, day()).unwrap();
    assert!(gap.ends_with("sand-physics-2026091002"));

    for seq in 1..=suite::MAX_RUN_SEQ {
        let d = runs.join(suite::run_dir_name("full", day(), seq));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("keep.txt"), "mine").unwrap();
    }
    let err = suite::next_run_dir("full", &runs, day()).unwrap_err();
    assert!(err.0.contains("all taken"), "{err}");
    assert_eq!(
        std::fs::read_to_string(runs.join("full-2026091099").join("keep.txt")).unwrap(),
        "mine"
    );
}

#[test]
fn discovery_is_sorted_and_picks_up_new_files() {
    let t = tempfile::tempdir().unwrap();
    let dir = suite_dir(t.path(), &["bravo", "alpha"]);
    assert_eq!(
        stems(&suite::discover_prompts(&dir)),
        s(&["alpha", "bravo"])
    );
    std::fs::write(dir.join("charlie.md"), "x").unwrap();
    assert_eq!(
        stems(&suite::discover_prompts(&dir)),
        s(&["alpha", "bravo", "charlie"])
    );
}

#[test]
fn shipped_prompts_run_easy_before_hard() {
    let t = tempfile::tempdir().unwrap();
    let dir = suite_dir(
        t.path(),
        &["kanban", "bravo", "dungeon-crawler", "sand-physics"],
    );
    assert_eq!(
        stems(&suite::discover_prompts(&dir)),
        s(&["sand-physics", "dungeon-crawler", "kanban", "bravo"])
    );
}

#[test]
fn missing_and_empty_suite_dirs_are_reported() {
    let t = tempfile::tempdir().unwrap();
    let missing = t.path().join("nope");
    assert!(suite::discover_prompts(&missing).is_empty());
    assert!(
        suite::suite_problem(&missing)
            .unwrap()
            .contains(&missing.display().to_string())
    );
    let empty = t.path().join("empty");
    std::fs::create_dir_all(&empty).unwrap();
    assert!(suite::suite_problem(&empty).is_some());
    assert!(suite::suite_problem(&suite_dir(t.path(), &["a"])).is_none());
}

#[test]
fn target_and_judge_channels_are_distinct_and_stable() {
    for owner in [1u64, 4242, 1_547_639_020_497_141_792] {
        let (tc, jc) = (pe::target_channel_id(owner), pe::judge_channel_id(owner));
        assert_ne!(tc, jc);
        assert_ne!(tc, owner);
        assert_eq!(tc, pe::target_channel_id(owner));
        assert!(pe::is_eval_channel(tc) && pe::is_eval_channel(jc));
        assert!(!pe::is_eval_channel(owner));
    }
}

#[test]
fn harvest_merges_usage_activity_and_artifacts() {
    let t = tempfile::tempdir().unwrap();
    let run = t.path().join("run");
    std::fs::create_dir_all(&run).unwrap();
    std::fs::write(run.join("index.html"), "<html>\n<body>\n</body>\n").unwrap();
    std::fs::write(run.join("stats.json"), "{}").unwrap();
    let stdout = json!({"type": "assistant", "message": {"content": [
        {"type": "tool_use", "name": "Write", "input": {"file_path": "index.html"}}]}})
    .to_string()
        + "\n";
    let logs = (
        stdout,
        "SAENGHARNESS_USAGE {\"input\": 100, \"output\": 50}".to_string(),
    );
    let stats = suite::harvest_stats("anvil", 12.5, &run, pe::STATUS_OK, Some(&logs));
    assert_eq!(stats["duration_s"], 12.5);
    assert_eq!(stats["output_tokens"], 50);
    assert!(stats["tool_calls"].as_u64().unwrap() >= 1);
    assert_eq!(
        stats["artifacts"],
        json!([{"path": "index.html", "bytes": 22, "lines": 3}])
    );
    assert_eq!(stats["artifact_count"], 1);
}

#[test]
fn harvest_survives_a_job_that_produced_nothing() {
    let t = tempfile::tempdir().unwrap();
    let stats = suite::harvest_stats("claude", 1.0, t.path(), pe::STATUS_ERROR, None);
    assert_eq!(stats["status"], pe::STATUS_ERROR);
    assert_eq!(stats["artifacts"], json!([]));
    assert!(stats.get("tokens_per_sec").is_none());
}

#[test]
fn preserve_log_copies_skips_empty_and_tolerates_none() {
    let t = tempfile::tempdir().unwrap();
    let logs = ("out text".to_string(), String::new());
    suite::preserve_log(t.path(), "target-task", Some(&logs));
    assert_eq!(
        std::fs::read_to_string(t.path().join("target-task.stdout.log")).unwrap(),
        "out text"
    );
    assert!(!t.path().join("target-task.stderr.log").exists());
    suite::preserve_log(t.path(), "judge", None);
    assert!(!t.path().join("judge.stdout.log").exists());
}

#[test]
fn manifest_ignores_bookkeeping_and_tracks_content() {
    let t = tempfile::tempdir().unwrap();
    std::fs::write(t.path().join("app.js"), "let a = 1;").unwrap();
    std::fs::write(t.path().join("report.md"), "# report").unwrap();
    let before = suite::manifest(t.path());
    assert_eq!(before.keys().cloned().collect::<Vec<_>>(), s(&["app.js"]));
    std::fs::write(t.path().join("app.js"), "let a = 2;").unwrap();
    assert_ne!(suite::manifest(t.path()), before);
}

#[test]
fn bookkeeping_only_matches_at_the_run_root() {
    let t = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(t.path().join("docs")).unwrap();
    std::fs::write(t.path().join("docs").join("report.md"), "agent work").unwrap();
    assert_eq!(
        suite::manifest(t.path())
            .keys()
            .cloned()
            .collect::<Vec<_>>(),
        s(&["docs/report.md"])
    );
}

fn two_big(dir: &Path) {
    std::fs::write(dir.join("big.txt"), "x".repeat(500)).unwrap();
    std::fs::write(dir.join("next.txt"), "y".repeat(500)).unwrap();
}

#[test]
fn artifacts_are_capped_per_file_and_in_total() {
    let t = tempfile::tempdir().unwrap();
    two_big(t.path());
    let items = suite::collect_artifacts(t.path(), 100, 120);
    let first = items[0].text.as_deref().unwrap();
    assert!(first.contains("truncated") && first.chars().count() < 200);
    assert!(
        items[1]
            .text
            .as_ref()
            .is_none_or(|x| x.chars().count() <= 60)
    );
    let clipped = suite::artifacts_clipped(&items).unwrap();
    assert!(clipped.truncated.contains(&"big.txt".to_string()));
}

#[test]
fn nothing_is_clipped_at_the_real_caps() {
    let t = tempfile::tempdir().unwrap();
    std::fs::write(t.path().join("index.html"), "x".repeat(60_000)).unwrap();
    for i in 0..7 {
        std::fs::write(t.path().join(format!("mod{i}.js")), "y".repeat(15_000)).unwrap();
    }
    let cfg = pe::Config::new(t.path(), t.path());
    let items = suite::collect_artifacts(t.path(), cfg.artifact_cap, cfg.total_cap);
    assert!(suite::artifacts_clipped(&items).is_none());
    assert!(items.iter().all(|i| i.text.is_some()));
}

// ── judge prompt ────────────────────────────────────────────────
#[test]
fn judge_is_told_truncation_was_not_the_agents_doing() {
    let t = tempfile::tempdir().unwrap();
    std::fs::write(t.path().join("big.txt"), "x".repeat(500)).unwrap();
    let items = suite::collect_artifacts(t.path(), 100, 120);
    let prompt = build_judge_prompt("a.md", "task", &items, pe::STATUS_OK, None);
    assert!(
        prompt
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .contains("not by the agent")
    );
}

#[test]
fn judge_prompt_never_names_the_run_folder() {
    let t = tempfile::tempdir().unwrap();
    let run = t.path().join("eval-runs").join("alpha-2026091001");
    std::fs::create_dir_all(&run).unwrap();
    std::fs::write(run.join("index.html"), "<html></html>").unwrap();
    let items = suite::collect_artifacts(&run, 200_000, 400_000);
    let prompt = build_judge_prompt("alpha.md", "Build alpha.", &items, pe::STATUS_OK, None);
    assert!(!prompt.contains(&run.display().to_string()));
    assert!(prompt.contains("Do NOT create, edit, move or delete any file"));
    assert!(prompt.contains("index.html"));
}

#[test]
fn judge_prompt_flags_a_failed_target_run() {
    let prompt = build_judge_prompt("a.md", "task", &[] as &[Artifact], pe::STATUS_TIMEOUT, None);
    assert!(prompt.contains(pe::STATUS_TIMEOUT));
    assert!(prompt.contains("NO files at all"));
}

#[test]
fn judge_json_parses_bare_fenced_and_embedded() {
    let body = r#"{"score": 87, "breakdown": {"physics": 40}, "issues": ["x"], "verdict": "ok"}"#;
    for reply in [
        body.to_string(),
        format!("Here is my grade:\n```json\n{body}\n```"),
        format!("Thinking... {body} done."),
    ] {
        let p = parse_judge_reply(&reply, None);
        assert_eq!(p.score, Some(87));
        assert_eq!(p.breakdown, json!({"physics": 40}));
        assert_eq!(p.issues, s(&["x"]));
    }
}

#[test]
fn unparseable_judge_reply_is_null_not_zero() {
    let p = parse_judge_reply("I think it is pretty good, maybe 80/100.", None);
    assert_eq!(p.score, None);
    assert!(p.raw.contains("pretty good"));
}

#[test]
fn out_of_range_score_is_rejected() {
    for bad in ["150", "-1", "true", "\"87\""] {
        assert_eq!(
            parse_judge_reply(&format!("{{\"score\": {bad}}}"), None).score,
            None,
            "{bad}"
        );
    }
    assert_eq!(
        parse_judge_reply(r#"{"score": 87.0}"#, None).score,
        Some(87)
    );
}

// ── rubric ──────────────────────────────────────────────────────
#[test]
fn every_shipped_rubric_is_valid() {
    let shipped = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/prompt-eval-suite");
    let prompts = suite::discover_prompts(&shipped);
    assert!(prompts.len() >= 3);
    for p in prompts {
        let r = suite::load_rubric(&p).unwrap_or_else(|| panic!("rubric for {}", p.display()));
        assert_eq!(
            r.criteria.iter().map(|c| c.max).sum::<i64>(),
            suite::RUBRIC_TOTAL
        );
    }
}

#[test]
fn rubric_and_reference_dirs_are_not_discovered() {
    let t = tempfile::tempdir().unwrap();
    suite_dir(t.path(), &["alpha"]);
    rubric(t.path(), "alpha", ab());
    reference(t.path(), "alpha", &[("notes.md", "# how this was built")]);
    assert_eq!(
        stems(&suite::discover_prompts(&t.path().join("suite"))),
        s(&["alpha"])
    );
}

#[test]
fn rubric_loads_and_missing_is_none() {
    let t = tempfile::tempdir().unwrap();
    suite_dir(t.path(), &["alpha", "beta"]);
    let p = rubric(t.path(), "alpha", ab());
    let r = suite::load_rubric(&p).unwrap();
    assert_eq!(
        r.criteria
            .iter()
            .map(|c| c.key.as_str())
            .collect::<Vec<_>>(),
        ["a", "b"]
    );
    assert!(suite::load_rubric(&t.path().join("suite").join("beta.md")).is_none());
}

#[test]
fn a_broken_rubric_is_refused() {
    let t = tempfile::tempdir().unwrap();
    suite_dir(t.path(), &["alpha"]);
    for criteria in [
        json!([{"key": "a", "max": 50}, {"key": "b", "max": 40}]),
        json!([{"key": "a", "max": 50}, {"key": "a", "max": 50}]),
        json!([{"key": "a", "max": 0}, {"key": "b", "max": 100}]),
        json!([{"key": "", "max": 100}]),
        json!([]),
    ] {
        let p = rubric(t.path(), "alpha", criteria.clone());
        assert!(suite::load_rubric(&p).is_none(), "{criteria}");
    }
    std::fs::write(t.path().join("suite/rubrics/alpha.json"), "{not json").unwrap();
    assert!(suite::load_rubric(&t.path().join("suite").join("alpha.md")).is_none());
}

#[test]
fn rubric_pins_the_keys_in_the_judge_prompt() {
    let t = tempfile::tempdir().unwrap();
    suite_dir(t.path(), &["alpha"]);
    let r = suite::load_rubric(&rubric(t.path(), "alpha", ab())).unwrap();
    let prompt = build_judge_prompt("alpha.md", "Build alpha.", &[], pe::STATUS_OK, Some(&r));
    for want in [
        "SCORING CRITERIA",
        "`a`",
        "EXACTLY the criteria keys",
        "\"a\": <0-60>",
    ] {
        assert!(prompt.contains(want), "missing {want}");
    }
    let free = build_judge_prompt("alpha.md", "Build alpha.", &[], pe::STATUS_OK, None);
    assert!(free.contains("keys are yours to choose") && !free.contains("SCORING CRITERIA"));
}

#[test]
fn breakdown_fit_against_the_rubric() {
    let t = tempfile::tempdir().unwrap();
    suite_dir(t.path(), &["alpha"]);
    let r = suite::load_rubric(&rubric(t.path(), "alpha", ab())).unwrap();
    let ok = parse_judge_reply(
        r#"{"score": 90, "breakdown": {"a": 55, "b": 35}}"#,
        Some(&r),
    );
    assert_eq!(ok.rubric_problems, None);
    for (reply, fragment) in [
        (
            r#"{"score": 55, "breakdown": {"a": 55}}"#,
            "missing criteria",
        ),
        (
            r#"{"score": 90, "breakdown": {"a": 55, "b": 30, "c": 5}}"#,
            "unexpected criteria",
        ),
        (
            r#"{"score": 100, "breakdown": {"a": 70, "b": 30}}"#,
            "outside 0-60",
        ),
        (
            r#"{"score": 99, "breakdown": {"a": 55, "b": 35}}"#,
            "breakdown sums to",
        ),
    ] {
        let p = parse_judge_reply(reply, Some(&r));
        let problems = p.rubric_problems.unwrap_or_default().join("; ");
        assert!(problems.contains(fragment), "{reply}: {problems}");
    }
    let kept = parse_judge_reply(
        r#"{"score": 90, "breakdown": {"a": 10, "b": 10}}"#,
        Some(&r),
    );
    assert_eq!(kept.score, Some(90));
    assert_eq!(kept.breakdown, json!({"a": 10, "b": 10}));
}

// ── reference / calibration helpers ─────────────────────────────
#[test]
fn empty_or_bookkeeping_only_reference_does_not_count() {
    let t = tempfile::tempdir().unwrap();
    let dir = suite_dir(t.path(), &["alpha"]);
    std::fs::create_dir_all(dir.join(suite::REFERENCE_DIR_NAME).join("alpha")).unwrap();
    assert!(!suite::has_reference(&dir.join("alpha.md")));
    assert!(suite::calibratable_prompts(&dir).is_empty());
    reference(
        t.path(),
        "alpha",
        &[("result.json", "{}"), ("report.md", "# old")],
    );
    assert!(!suite::has_reference(&dir.join("alpha.md")));
    reference(t.path(), "alpha", &[("src/report.md", "real work")]);
    assert!(
        suite::has_reference(&dir.join("alpha.md")),
        "a nested report.md is work"
    );
}

#[test]
fn calibration_floor_separates_unscored_from_failed() {
    assert_eq!(suite::calibration_ok(Some(95), 90), Some(true));
    assert_eq!(suite::calibration_ok(Some(40), 90), Some(false));
    assert_eq!(suite::calibration_ok(None, 90), None);
}

#[test]
fn promoting_keeps_the_work_and_drops_the_bookkeeping() {
    let t = tempfile::tempdir().unwrap();
    let dir = suite_dir(t.path(), &["alpha"]);
    let run = t.path().join("eval-runs").join("alpha-2026091001");
    std::fs::create_dir_all(run.join("src")).unwrap();
    std::fs::write(run.join("index.html"), "<html>built</html>").unwrap();
    std::fs::write(run.join("src").join("app.js"), "const a = 1;").unwrap();
    std::fs::write(run.join("result.json"), r#"{"score": 77}"#).unwrap();
    let dest = suite::install_reference(&run, &dir, false).unwrap();
    assert!(dest.join("index.html").is_file() && dest.join("src").join("app.js").is_file());
    assert!(!dest.join("result.json").exists());
    assert!(suite::has_reference(&dir.join("alpha.md")));
}

#[test]
fn promoting_never_silently_replaces_and_refuses_bad_runs() {
    let t = tempfile::tempdir().unwrap();
    let dir = suite_dir(t.path(), &["alpha"]);
    let existing = reference(t.path(), "alpha", &[]);
    let run = t.path().join("eval-runs").join("alpha-2026091001");
    std::fs::create_dir_all(&run).unwrap();
    std::fs::write(run.join("index.html"), "<html>new</html>").unwrap();
    assert!(suite::install_reference(&run, &dir, false).is_err());
    assert!(
        std::fs::read_to_string(existing.join("index.html"))
            .unwrap()
            .contains("reference build")
    );
    suite::install_reference(&run, &dir, true).unwrap();
    assert!(
        std::fs::read_to_string(existing.join("index.html"))
            .unwrap()
            .contains("new")
    );

    let typo = t.path().join("eval-runs").join("typo-2026091001");
    std::fs::create_dir_all(&typo).unwrap();
    std::fs::write(typo.join("index.html"), "x").unwrap();
    assert!(suite::install_reference(&typo, &dir, false).is_err());
    let empty = t.path().join("eval-runs").join("alpha-2026091002");
    std::fs::create_dir_all(&empty).unwrap();
    assert!(suite::install_reference(&empty, &dir, true).is_err());
    assert!(suite::install_reference(&t.path().join("nope"), &dir, true).is_err());
}

// ── suite dir resolution (config) ───────────────────────────────
#[test]
fn suite_dir_setting_wins_even_if_missing() {
    let t = tempfile::tempdir().unwrap();
    let st = settings(&[(pe::KEY_SUITE_DIR.name, "Z:/wherever")]);
    assert_eq!(
        suite::resolve_suite_dir(&st, t.path()),
        PathBuf::from("Z:/wherever")
    );
}

#[test]
fn default_suite_dir_is_materialised_from_the_binary() {
    let t = tempfile::tempdir().unwrap();
    let dir = suite::resolve_suite_dir(&settings(&[]), t.path());
    assert_eq!(dir, t.path().join("prompt-eval-suite"));
    assert_eq!(
        stems(&suite::discover_prompts(&dir))[..3],
        s(&["sand-physics", "dungeon-crawler", "kanban"])
    );
    assert!(suite::load_rubric(&dir.join("kanban.md")).is_some());
    assert!(suite::has_reference(&dir.join("kanban.md")));
}

#[test]
fn materialising_never_overwrites_an_edited_file() {
    let t = tempfile::tempdir().unwrap();
    let dir = suite::resolve_suite_dir(&settings(&[]), t.path());
    std::fs::write(dir.join("kanban.md"), "owner edit").unwrap();
    suite::resolve_suite_dir(&settings(&[]), t.path());
    assert_eq!(
        std::fs::read_to_string(dir.join("kanban.md")).unwrap(),
        "owner edit"
    );
}

#[test]
fn config_reads_the_eval_settings() {
    let t = tempfile::tempdir().unwrap();
    let cfg = pe::Config::from_settings(
        &settings(&[
            (pe::KEY_TARGET_TIMEOUT.name, "120"),
            (pe::KEY_CALIBRATION_MIN.name, "80"),
        ]),
        t.path(),
    );
    assert_eq!(cfg.target_timeout.as_secs(), 120);
    assert_eq!(cfg.calibration_min, 80);
    assert_eq!(cfg.runs_dir, t.path().join("eval-runs"));
    assert_eq!(pe::keep_days(&settings(&[])), 14);
    assert_eq!(
        pe::keep_days(&settings(&[(pe::KEY_RUNS_KEEP_DAYS.name, "0")])),
        1
    );
}

// ── retention ───────────────────────────────────────────────────
#[test]
fn retention_drops_old_run_dirs_and_their_rows() {
    let (t, ev, _e) = eval_env();
    let runs = t.path().join("eval-runs");
    let old = runs.join("alpha-2026010101");
    let fresh = runs.join("alpha-2026091001");
    std::fs::create_dir_all(&old).unwrap();
    std::fs::create_dir_all(&fresh).unwrap();
    for d in [&old, &fresh] {
        ev.store_run(&json!({"run_dir": d.display().to_string(), "prompt": "alpha"}))
            .unwrap();
    }
    // `now` 20 days ahead: both are 20 days old by mtime, so a 30-day keep spares them.
    let now = pe::now_s() + 20.0 * 86_400.0;
    assert_eq!(ev.prune_runs(&runs, 30, now), 0);
    assert_eq!(ev.prune_runs(&runs, 14, now), 2);
    assert!(!old.exists() && !fresh.exists() && ev.runs().is_empty());
}

// ── report text ─────────────────────────────────────────────────
#[test]
fn format_duration_bands() {
    assert_eq!(format_duration(None), "—");
    assert_eq!(format_duration(Some(0.0)), "—");
    assert_eq!(format_duration(Some(42.4)), "42s");
    assert_eq!(format_duration(Some(62.0)), "1m02s");
    assert_eq!(format_duration(Some(3_720.0)), "1h02m");
}

#[test]
fn summary_header_states_the_per_prompt_scale() {
    assert!(SUMMARY_COLUMNS.contains(&"score/100"));
    let rows = summary_rows(&[json!({"prompt": "alpha", "score": 88, "stats": {}})]);
    assert!(rows[0].contains("score/100"));
    assert!(rows[1].contains("88"));
}

#[test]
fn calibration_table_distinguishes_missing_from_unscored() {
    let rows = calibration_rows(&[
        json!({"prompt": "alpha", "score": 94, "calibration_min": 90, "calibration_ok": true, "judge_duration_s": 62}),
        json!({"prompt": "beta", "score": 55, "calibration_min": 90, "calibration_ok": false, "judge_duration_s": 70}),
        json!({"prompt": "gamma", "score": null, "status": "error", "calibration_ok": null}),
    ]);
    assert!(rows[1].contains("94") && rows[1].contains('✅'));
    assert!(rows[2].contains("drift"));
    assert!(rows[3].contains('—'));
}

fn arm(name: &str, scores: &[(&str, Option<i64>)], error: Option<&str>) -> ArmOutcome {
    ArmOutcome {
        name: name.into(),
        error: error.map(str::to_string),
        results: scores
            .iter()
            .map(|(p, s)| json!({"prompt": p, "score": s}))
            .collect(),
    }
}

fn comparison(arms: &[ArmOutcome]) -> String {
    build_comparison_report(arms).join("\n")
}

#[test]
fn comparison_means_exclude_null_scores_and_count_them() {
    let r = comparison(&[
        arm(
            "a",
            &[("p1", Some(80)), ("p2", Some(90)), ("p3", None)],
            None,
        ),
        arm(
            "b",
            &[("p1", Some(70)), ("p2", Some(85)), ("p3", Some(60))],
            None,
        ),
    ]);
    assert!(
        r.contains("85.0") && r.contains("71.7") && r.contains("null 1"),
        "{r}"
    );
}

#[test]
fn comparison_threshold_counts_are_per_scored_prompt() {
    let r = comparison(&[arm(
        "a",
        &[
            ("p1", Some(95)),
            ("p2", Some(85)),
            ("p3", Some(50)),
            ("p4", None),
        ],
        None,
    )]);
    assert!(
        r.contains("1/3") && r.contains("2/3") && r.contains("3/3"),
        "{r}"
    );
}

#[test]
fn comparison_delta_goes_against_the_first_arm() {
    let r = comparison(&[
        arm(
            "a",
            &[("p1", Some(80)), ("p2", Some(70)), ("p3", Some(60))],
            None,
        ),
        arm(
            "b",
            &[("p1", Some(90)), ("p2", Some(70)), ("p3", Some(40))],
            None,
        ),
    ]);
    for want in ["improved 1", "tied 1", "regressed 1", "+10", "-20"] {
        assert!(r.contains(want), "missing {want}: {r}");
    }
}

#[test]
fn comparison_null_pairs() {
    let r = comparison(&[
        arm("a", &[("p1", None), ("p2", Some(70))], None),
        arm("b", &[("p1", Some(90)), ("p2", None)], None),
    ]);
    assert!(
        r.contains("unrated 2") && r.contains("improved 0") && r.contains("regressed 0"),
        "{r}"
    );
    let r = comparison(&[
        arm("a", &[("p1", None)], None),
        arm("b", &[("p1", None)], None),
    ]);
    assert!(r.contains("tied 1"), "{r}");
}

#[test]
fn comparison_failed_arm_is_loud_and_skips_the_delta() {
    let r = comparison(&[
        arm("a", &[("p1", Some(80))], None),
        arm("b", &[], Some("backend ไม่รู้จัก")),
    ]);
    assert!(
        r.contains("⚠️")
            && r.contains("backend ไม่รู้จัก")
            && !r.contains("improved")
            && r.contains("80.0"),
        "{r}"
    );
}

#[test]
fn comparison_mismatched_prompt_sets_warn_and_align() {
    let r = comparison(&[
        arm("a", &[("p1", Some(80)), ("p2", Some(60))], None),
        arm("b", &[("p1", Some(90))], None),
    ]);
    assert!(
        r.contains("⚠️") && r.contains("improved 1") && r.contains("unrated 1"),
        "{r}"
    );
    let single = comparison(&[arm("a", &[("p1", Some(80))], None)]);
    assert!(single.contains("80.0") && !single.contains("improved"));
}
