//! `bot::diag_smoke`: which combos get pinged and how one CLI run is judged (agy and claude
//! usage smokes, `verdict`). No real CLI here: smoke S9.37 runs them.

use bot::diag_smoke::{
    Target, agy_verdict, claude_verdict, combos, line, targets, transient, usage_summary,
};

const TABLE: &[(&str, &[&str])] = &[("flash", &["low", "high"]), ("argon", &[])];

fn s(v: &[&str]) -> Vec<String> {
    v.iter().map(|x| x.to_string()).collect()
}

fn pairs(v: &[(&str, &str)]) -> Vec<(String, String)> {
    v.iter()
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .collect()
}

/// Combos give no-effort models one run and honor filters.
#[test]
fn combos_give_a_ladderless_model_one_run_and_honor_filters() {
    assert_eq!(
        combos(TABLE, &[], &[]),
        pairs(&[("flash", "low"), ("flash", "high"), ("argon", "")])
    );
    assert_eq!(
        combos(TABLE, &[], &s(&["high"])),
        pairs(&[("flash", "high")])
    );
    assert_eq!(combos(TABLE, &s(&["argon"]), &[]), pairs(&[("argon", "")]));
    assert!(combos(TABLE, &s(&["nope"]), &[]).is_empty());
}

/// Every combo runs once per `--dir`, no dir = the default account.
#[test]
fn targets_cross_dirs_with_combos() {
    let c = pairs(&[("haiku", "low"), ("haiku", "max")]);
    let none = targets(&[], &c);
    assert_eq!(none.len(), 2);
    assert!(none.iter().all(|t| t.dir.is_none()));
    let two = targets(&s(&["C:/u/.claude-2", "C:/u/.claude-3"]), &c);
    assert_eq!(two.len(), 4);
    assert_eq!(two[2].dir.as_deref(), Some("C:/u/.claude-3"));
    assert_eq!(two[2].effort, "low");
}

#[test]
fn claude_verdict_reads_the_json_result() {
    let ok = r#"{"result":"pong\nhi","is_error":false,"modelUsage":{"claude-haiku-5-5":{}}}"#;
    assert_eq!(
        claude_verdict(Some(0), ok, ""),
        (true, "pong hi [claude-haiku-5-5]".to_string())
    );
    let err = r#"{"result":"limit reached","is_error":true}"#;
    assert_eq!(
        claude_verdict(Some(1), err, ""),
        (false, "limit reached".into())
    );
    assert_eq!(
        claude_verdict(Some(1), "", "boom\nAPI key invalid\n"),
        (false, "exit 1: API key invalid".into())
    );
    assert_eq!(
        claude_verdict(None, "", "timeout after 120s"),
        (false, "exit ?: timeout after 120s".into())
    );
}

/// A success verdict reports reply and model; error result and no result.
#[test]
fn agy_verdict_takes_the_last_result_and_the_init_model() {
    let out = [
        r#"{"event":"init","init":{"model":"gemini-3.8-flash"}}"#,
        r#"{"event":"result","result":{"status":"SUCCESS","response":"pong"}}"#,
    ]
    .join("\n");
    assert_eq!(
        agy_verdict(Some(0), &out, ""),
        (true, "pong [gemini-3.8-flash]".into())
    );
    let err =
        r#"{"event":"result","result":{"status":"ERROR","error":"503 No capacity available"}}"#;
    assert_eq!(
        agy_verdict(Some(1), err, ""),
        (false, "503 No capacity available".into())
    );
    assert_eq!(
        agy_verdict(Some(1), "", "boom\nconflicts with --effort\n"),
        (false, "exit 1: conflicts with --effort".into())
    );
}

/// A transient failure is retried once (the retry decision).
#[test]
fn only_capacity_errors_are_transient() {
    assert!(transient("503 No capacity available"));
    assert!(!transient("exit 1: conflicts with --effort"));
}

#[test]
fn a_line_names_the_profile_leaf_and_a_dash_for_no_effort() {
    let t = Target {
        dir: Some("C:/Users/me/.claude-2".into()),
        model: "haiku".into(),
        effort: "low".into(),
    };
    assert_eq!(
        line(&t, true, "pong"),
        "OK   haiku            low     .claude-2 pong"
    );
    let t = Target {
        dir: None,
        model: "argon".into(),
        effort: String::new(),
    };
    assert_eq!(line(&t, false, "x"), "FAIL argon            -       x");
}

/// The summary reports numbers and marks failures.
#[test]
fn usage_summary_reports_numbers_and_marks_failures() {
    let results = vec![
        (
            "a@x.com".to_string(),
            Ok(("pro".to_string(), Some(77.4), Some(42.0), 612)),
        ),
        (
            "b@y.com".to_string(),
            Ok((String::new(), None, Some(10.0), 380)),
        ),
        (
            "c@z.com".to_string(),
            Err("Usage API HTTP 429 (rate limited, retry in 300 s)".to_string()),
        ),
    ];
    let (code, lines) = usage_summary(&results, 0);
    assert_eq!(code, 1, "one account failed");
    assert!(
        lines
            .iter()
            .any(|l| l == "✓ a@x.com (pro) weekly=42% 5h=77% 612ms"),
        "{lines:?}"
    );
    assert!(
        lines
            .iter()
            .any(|l| l.contains("b@y.com (?)") && l.contains("5h=—")),
        "{lines:?}"
    );
    assert!(
        lines
            .iter()
            .any(|l| l.starts_with("✗ c@z.com: Usage API HTTP 429")),
        "{lines:?}"
    );
}

/// A cache miss is a failure; all good passes.
#[test]
fn usage_summary_fails_a_cache_miss_and_passes_all_good() {
    let good = vec![(
        "a@x.com".to_string(),
        Ok(("pro".to_string(), Some(1.0), Some(2.0), 5)),
    )];
    let (code, lines) = usage_summary(&good, 2);
    assert_eq!(code, 1);
    assert!(
        lines
            .iter()
            .any(|l| l.contains("cache broken") && l.contains("2 HTTP call(s)"))
    );
    let (code, lines) = usage_summary(&good, 0);
    assert_eq!(code, 0);
    assert!(lines.iter().any(|l| l.contains("0 HTTP calls")));
}

fn inputs_with_agy(path: &std::path::Path) -> common::process::ProgramInputs {
    common::process::ProgramInputs {
        agy_command: Some(path.display().to_string()),
        ..Default::default()
    }
}

/// `run_capture`: stdin reaches the child, its env is set, stdout/stderr and the code come back.
#[cfg(windows)]
#[test]
fn run_capture_feeds_stdin_and_returns_code_and_output() {
    use bot::diag_smoke::{TempDir, run_capture};
    let dir = TempDir::new("diag-smoke-test").unwrap();
    let fake = dir.path().join("agy.cmd");
    std::fs::write(
        &fake,
        "@echo off\r\nset /p LINE=\r\necho got %LINE% %SMOKE_X%\r\necho warn 1>&2\r\nexit /b 3\r\n",
    )
    .unwrap();
    let (code, out, err) = run_capture(
        &common::process::Program::Agy,
        &inputs_with_agy(&fake),
        &[],
        &[("SMOKE_X".into(), "env-ok".into())],
        Some("ping\n"),
        dir.path(),
        std::time::Duration::from_secs(30),
    );
    assert_eq!(code, Some(3));
    assert_eq!(out.trim(), "got ping env-ok");
    assert_eq!(err.trim(), "warn");
    let kept = dir.path().to_path_buf();
    drop(dir);
    assert!(!kept.exists(), "TempDir removes itself");
}

/// A child past its timeout is killed and reported; a program that cannot resolve is an error.
#[cfg(windows)]
#[test]
fn run_capture_times_out_and_reports_a_spawn_failure() {
    use bot::diag_smoke::{TempDir, run_capture};
    let dir = TempDir::new("diag-smoke-test").unwrap();
    let slow = dir.path().join("agy.cmd");
    std::fs::write(&slow, "@echo off\r\nping -n 30 -w 1000 127.0.0.1 >nul\r\n").unwrap();
    let started = std::time::Instant::now();
    let (code, _, err) = run_capture(
        &common::process::Program::Agy,
        &inputs_with_agy(&slow),
        &[],
        &[],
        None,
        dir.path(),
        std::time::Duration::from_secs(1),
    );
    assert_eq!(code, None);
    assert_eq!(err, "timeout after 1s");
    assert!(started.elapsed() < std::time::Duration::from_secs(20));
    let (code, out, err) = run_capture(
        &common::process::Program::Agy,
        &inputs_with_agy(&dir.path().join("missing.cmd")),
        &[],
        &[],
        None,
        dir.path(),
        std::time::Duration::from_secs(5),
    );
    assert_eq!((code, out.as_str()), (None, ""));
    assert!(!err.is_empty());
}

#[test]
fn utilization_reads_a_window_percent() {
    let data = serde_json::json!({"five_hour": {"utilization": 12.5}, "seven_day": {}});
    assert_eq!(bot::diag_smoke::utilization(&data, "five_hour"), Some(12.5));
    assert_eq!(bot::diag_smoke::utilization(&data, "seven_day"), None);
}

#[test]
fn claude_verdict_without_model_usage_and_agy_without_init_model() {
    assert_eq!(
        claude_verdict(Some(0), r#"{"result":"pong"}"#, ""),
        (true, "pong".into())
    );
    assert_eq!(
        claude_verdict(Some(0), r#"{"result":{"x":1}}"#, ""),
        (true, r#"{"x":1}"#.into())
    );
    let flat = r#"{"event":"result","status":"SUCCESS","response":"hi"}"#;
    assert_eq!(agy_verdict(Some(0), flat, ""), (true, "hi".into()));
    assert_eq!(
        agy_verdict(Some(0), "", ""),
        (false, "exit 0: no output".into())
    );
}
