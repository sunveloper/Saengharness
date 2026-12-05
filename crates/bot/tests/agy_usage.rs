//! `agy::usage`: the `/usage` parser on the recorded answer + hand cases, and the probe on a
//! fake CLI (argument check, timeout kill, non-zero exit, billed-prompt stop). No real agy.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use bot::agy::usage::{Parsed, is_third_party, parse, probe_with};
use bot::claude::usage::Limits;

const FIXTURE: &str = include_str!("fixtures/agy_usage.json");

fn quota(body: &str, third_party: bool) -> Limits {
    match parse(body, third_party) {
        Parsed::Quota(l) => l,
        other => panic!("expected a quota, got {other:?}"),
    }
}

fn ts(rfc3339: &str) -> i64 {
    chrono::DateTime::parse_from_rfc3339(rfc3339)
        .unwrap()
        .timestamp()
}

#[test]
fn recorded_answer_maps_the_gemini_group() {
    let l = quota(FIXTURE, false);
    assert_eq!(l.five_hour, Some(1));
    assert_eq!(l.seven_day, Some(10));
    assert_eq!(l.resets.five_hour, Some(ts("2026-12-05T22:34:02Z")));
    assert_eq!(l.resets.seven_day, Some(ts("2026-12-09T03:32:27Z")));
}

#[test]
fn third_party_model_reads_the_3p_group_with_no_resets() {
    let l = quota(FIXTURE, true);
    assert_eq!((l.five_hour, l.seven_day), (Some(0), Some(0)));
    assert_eq!(l.resets.five_hour, None);
    assert_eq!(l.resets.seven_day, None);
}

#[test]
fn model_family_split() {
    assert!(is_third_party(Some("claude-opus-5-5")));
    assert!(is_third_party(Some("GPT-6")));
    assert!(!is_third_party(Some("gemini-4-neon")));
    assert!(!is_third_party(None));
}

#[test]
fn billed_prompt_shapes_are_detected() {
    let turns = r#"{"conversation_id":"","status":"SUCCESS","response":"x","num_turns":1}"#;
    let id = r#"{"conversation_id":"3179a4c0-1","status":"SUCCESS","response":"x","num_turns":0}"#;
    assert_eq!(parse(turns, false), Parsed::Billed);
    assert_eq!(parse(id, false), Parsed::Billed);
}

#[test]
fn unknown_shapes_are_none() {
    for body in [
        "not json",
        "{}",
        r#"{"status":"ERROR","conversation_id":"","num_turns":0}"#,
        r#"{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[]}}}"#,
        r#"{"status":"SUCCESS","command":{"name":"other","data":{}}}"#,
    ] {
        assert_eq!(parse(body, false), Parsed::Unknown, "{body}");
    }
}

#[test]
fn two_buckets_on_one_window_take_the_binding_one() {
    let body = r#"{"status":"SUCCESS","conversation_id":"","num_turns":0,"command":{"name":"usage","data":{"groups":[
      {"name":"G","buckets":[
        {"id":"x-5h","window":"5h","remaining_fraction":0.8,"reset_time":"2026-12-05T22:00:00Z"},
        {"id":"y-5h","window":"5h","remaining_fraction":0.25,"reset_time":"2026-12-05T23:00:00Z"},
        {"id":"z-5h","window":"5h","remaining_fraction":0,"disabled":true}]}]}}}"#;
    let l = quota(body, false);
    assert_eq!(l.five_hour, Some(75));
    assert_eq!(l.resets.five_hour, Some(ts("2026-12-05T23:00:00Z")));
    assert_eq!(l.seven_day, None);
}

/// A fake `agy` script: prints `FIXTURE` only for `-p /usage ...`, any other argv prints a billed
/// answer; `calls` (beside the script) gets a line per run. `mode` = `ok`, `slow`, `fail`.
pub fn fake_cli(dir: &Path, mode: &str) -> PathBuf {
    std::fs::write(dir.join("answer.json"), FIXTURE).unwrap();
    let billed = r#"{"conversation_id":"c-1","status":"SUCCESS","num_turns":1}"#;
    std::fs::write(dir.join("billed.json"), billed).unwrap();
    #[cfg(windows)]
    {
        let path = dir.join("fake-agy.cmd");
        let body = match mode {
            "slow" => "ping -n 60 127.0.0.1 >nul\r\n".to_string(),
            "fail" => "echo boom me@example.com 1>&2\r\nexit /b 3\r\n".to_string(),
            "billed" => "type \"%~dp0billed.json\"\r\n".to_string(),
            _ => "if \"%~1\"==\"-p\" if \"%~2\"==\"/usage\" (type \"%~dp0answer.json\") else (type \"%~dp0billed.json\")\r\n".to_string(),
        };
        std::fs::write(
            &path,
            format!("@echo off\r\necho x>>\"%~dp0calls\"\r\n{body}"),
        )
        .unwrap();
        path
    }
    #[cfg(not(windows))]
    {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join("fake-agy");
        let body = match mode {
            "slow" => "sleep 60".to_string(),
            "fail" => "echo 'boom me@example.com' >&2; exit 3".to_string(),
            "billed" => "cat \"$D/billed.json\"".to_string(),
            _ => "if [ \"$1\" = -p ] && [ \"$2\" = /usage ]; then cat \"$D/answer.json\"; else cat \"$D/billed.json\"; fi".to_string(),
        };
        std::fs::write(
            &path,
            format!("#!/bin/sh\nD=\"$(dirname \"$0\")\"\necho x >> \"$D/calls\"\n{body}\n"),
        )
        .unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }
}

const WAIT: Duration = Duration::from_secs(20);

#[test]
fn probe_passes_usage_as_one_argument_and_parses() {
    let dir = tempfile::tempdir().unwrap();
    let cli = fake_cli(dir.path(), "ok");
    let stop = AtomicBool::new(false);
    let l = probe_with(&cli, false, WAIT, &stop).expect("quota");
    assert_eq!((l.five_hour, l.seven_day), (Some(1), Some(10)));
    assert!(!stop.load(Ordering::Relaxed));
}

#[test]
fn probe_kills_a_hung_cli_at_the_timeout() {
    let dir = tempfile::tempdir().unwrap();
    let cli = fake_cli(dir.path(), "slow");
    let started = std::time::Instant::now();
    let l = probe_with(
        &cli,
        false,
        Duration::from_millis(700),
        &AtomicBool::new(false),
    );
    assert!(l.is_none());
    assert!(started.elapsed() < Duration::from_secs(15));
}

#[test]
fn probe_nonzero_exit_is_none() {
    let dir = tempfile::tempdir().unwrap();
    let cli = fake_cli(dir.path(), "fail");
    assert!(probe_with(&cli, false, WAIT, &AtomicBool::new(false)).is_none());
}

#[test]
fn probe_billed_answer_is_none_and_stops_later_probes() {
    let dir = tempfile::tempdir().unwrap();
    let cli = fake_cli(dir.path(), "billed");
    let stop = AtomicBool::new(false);
    assert!(probe_with(&cli, false, WAIT, &stop).is_none());
    assert!(stop.load(Ordering::Relaxed));
    let calls = || {
        std::fs::read_to_string(dir.path().join("calls"))
            .unwrap()
            .lines()
            .count()
    };
    assert_eq!(calls(), 1);
    assert!(probe_with(&cli, false, WAIT, &stop).is_none());
    assert_eq!(calls(), 1, "a stopped probe never spawns");
}

#[test]
fn probe_missing_cli_is_none() {
    let dir = tempfile::tempdir().unwrap();
    let gone = dir.path().join("nope").join("agy");
    assert!(probe_with(&gone, false, WAIT, &AtomicBool::new(false)).is_none());
}
