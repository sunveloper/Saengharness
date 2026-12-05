//! The `run_agy` pieces, tested as pure functions:
//! settings, exe lookup, argv/stdin/env, conversation id file, gated GEMINI.md sync, lounge
//! block and the after-run decision (deliver / retry one effort lower / fail).

use bot::agy::watch::Verdict;
use bot::agy::{
    AfterRun, AgySettings, CONVERSATION_FILE, after_run, build_args, extra_env,
    format_lounge_context, full_prompt, global_rules_target, print_timeout_arg,
    read_conversation_id, resolve_agy_command, save_conversation_id, should_forget_conversation,
    stdin_line, sync_global_rules,
};
use serde_json::json;
use std::collections::HashMap;

fn s(v: &[&str]) -> Vec<String> {
    v.iter().map(|x| x.to_string()).collect()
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

#[test]
fn settings_defaults_and_overrides() {
    let d = AgySettings::from_settings(&settings(&[]));
    assert_eq!(d.command, None);
    assert_eq!(d.timeout_ms, 3_600_000);
    assert!(d.global_rules_sync);
    let o = AgySettings::from_settings(&settings(&[
        ("AGY_COMMAND", "  C:\\x\\agy.exe "),
        ("AGY_TIMEOUT_MS", "120000"),
        ("SAENGHARNESS_GLOBAL_RULES_SYNC", "true"),
    ]));
    assert_eq!(o.command.as_deref(), Some("C:\\x\\agy.exe"));
    assert_eq!(o.timeout_ms, 120_000);
    assert!(o.global_rules_sync);
    assert_eq!(
        AgySettings::from_settings(&settings(&[("AGY_COMMAND", "  ")])).command,
        None
    );
}

#[test]
fn exe_lookup_order() {
    let d = tempfile::tempdir().unwrap();
    let exe_dir = d.path().join("app");
    let home = d.path().join("home");
    let name = bot::agy::BINARY_NAME;
    let local = home.join("AppData").join("Local").join("agy").join("bin");
    let dot_local = home.join(".local").join("bin");
    for dir in [&exe_dir, &local, &dot_local] {
        std::fs::create_dir_all(dir).unwrap();
    }
    // Nothing installed: None, so the spawn layer falls back to a PATH search.
    assert_eq!(resolve_agy_command(None, Some(&exe_dir), Some(&home)), None);
    std::fs::write(dot_local.join(name), "").unwrap();
    assert_eq!(
        resolve_agy_command(None, Some(&exe_dir), Some(&home)),
        Some(dot_local.join(name).display().to_string())
    );
    std::fs::write(local.join(name), "").unwrap();
    assert_eq!(
        resolve_agy_command(None, Some(&exe_dir), Some(&home)),
        Some(local.join(name).display().to_string())
    );
    std::fs::write(exe_dir.join(name), "").unwrap();
    assert_eq!(
        resolve_agy_command(None, Some(&exe_dir), Some(&home)),
        Some(exe_dir.join(name).display().to_string())
    );
    // AGY_COMMAND wins, even when it does not exist (the spawn layer reports NotFound).
    assert_eq!(
        resolve_agy_command(Some("D:\\agy.exe"), Some(&exe_dir), Some(&home)),
        Some("D:\\agy.exe".to_string())
    );
}

#[test]
fn print_timeout_is_capped_at_ten_minutes() {
    assert_eq!(print_timeout_arg(3_600_000), "600s");
    assert_eq!(print_timeout_arg(120_000), "120s");
    assert_eq!(print_timeout_arg(1_500), "1s");
}

#[test]
fn args_new_conversation_and_resume() {
    let flags = s(&["--model", "gemini-4-carbon", "--effort", "low"]);
    let fresh = build_args(3_600_000, &flags, None);
    assert_eq!(
        fresh,
        s(&[
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--print-timeout",
            "600s",
            "--dangerously-skip-permissions",
            "--model",
            "gemini-4-carbon",
            "--effort",
            "low",
        ])
    );
    let resumed = build_args(60_000, &[], Some("conv-1"));
    assert_eq!(
        &resumed[resumed.len() - 2..],
        s(&["--conversation", "conv-1"])
    );
    assert!(!resumed.iter().any(|a| a == "--continue"));
    assert!(
        !fresh
            .iter()
            .any(|a| a == "--conversation" || a == "--continue")
    );
}

#[test]
fn stdin_is_one_user_event_line() {
    let line = stdin_line("สวัสดี \"q\"\nline2");
    assert!(line.ends_with('\n'));
    assert_eq!(line.matches('\n').count(), 1);
    assert!(
        line.contains("สวัสดี"),
        "non-ASCII kept raw (ensure_ascii=False)"
    );
    let v: serde_json::Value = serde_json::from_str(line.trim_end()).unwrap();
    assert_eq!(
        v,
        json!({"event": "user", "message": {"content": "สวัสดี \"q\"\nline2"}})
    );
}

#[test]
fn lounge_block_prefixes_the_prompt() {
    assert_eq!(format_lounge_context(&[]), "");
    assert_eq!(full_prompt(&[], "hello"), "hello");
    let entries = vec![
        json!({"label": "claude", "message": "built X"}),
        json!({"agent": "codex", "msg": "ran tests"}),
        json!({}),
    ];
    let p = full_prompt(&entries, "hello");
    assert_eq!(
        p,
        "## AI Lounge (recent activity from other agents on this machine — for awareness only, no need to reply to this):\n[claude] built X\n[codex] ran tests\n[agy] \n\nhello"
    );
    let many: Vec<_> = (0..12).map(|i| json!({"message": i.to_string()})).collect();
    let block = format_lounge_context(&many);
    assert!(
        !block.contains("[agy] 1\n") && block.contains("[agy] 2\n") && block.contains("[agy] 11\n")
    );
}

#[test]
fn extra_env_carries_the_lounge_url() {
    assert_eq!(
        extra_env("http://127.0.0.1:8766"),
        vec![(
            "SAENGHARNESS_LOUNGE_URL".to_string(),
            "http://127.0.0.1:8766".to_string()
        )]
    );
}

#[test]
fn conversation_id_persists_without_bom() {
    let d = tempfile::tempdir().unwrap();
    assert_eq!(read_conversation_id(d.path()), None);
    save_conversation_id(d.path(), "conv-1").unwrap();
    let raw = std::fs::read(d.path().join(CONVERSATION_FILE)).unwrap();
    assert_eq!(raw, b"conv-1");
    assert_eq!(CONVERSATION_FILE, "agy_conversation_id.txt");
    assert_eq!(read_conversation_id(d.path()).as_deref(), Some("conv-1"));
    std::fs::write(d.path().join(CONVERSATION_FILE), "\u{feff} conv-2 \r\n").unwrap();
    assert_eq!(read_conversation_id(d.path()).as_deref(), Some("conv-2"));
    std::fs::write(d.path().join(CONVERSATION_FILE), "  \n").unwrap();
    assert_eq!(read_conversation_id(d.path()), None);
}

#[test]
fn bricked_conversation_is_forgotten() {
    let bricked = "⚠️ Gemini error: conversation not found";
    assert!(should_forget_conversation(bricked, Some("c1")));
    assert!(should_forget_conversation(
        "⚠️ Gemini error:\nCONVERSATION gone",
        Some("c1")
    ));
    assert!(!should_forget_conversation(bricked, None));
    assert!(!should_forget_conversation(
        "⚠️ Gemini error: quota",
        Some("c1")
    ));
    assert!(!should_forget_conversation(
        "the conversation went well",
        Some("c1")
    ));
}

#[test]
fn rules_sync_is_gated_copies_and_skips_identical() {
    let d = tempfile::tempdir().unwrap();
    let target = global_rules_target(d.path());
    assert_eq!(target, d.path().join(".gemini").join("GEMINI.md"));
    let payload = "<!-- PAYLOAD -->\nrule one";

    assert!(!sync_global_rules(false, payload, &target));
    assert!(!target.exists(), "gate off writes nothing");
    assert!(!sync_global_rules(true, "", &target), "no payload");

    assert!(sync_global_rules(true, payload, &target));
    let raw = std::fs::read(&target).unwrap();
    assert_eq!(raw, format!("{payload}\n").as_bytes(), "verbatim, no BOM");

    let before = std::fs::metadata(&target).unwrap().modified().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(20));
    assert!(sync_global_rules(true, payload, &target));
    assert_eq!(
        std::fs::metadata(&target).unwrap().modified().unwrap(),
        before
    );
    assert!(!target.with_file_name("GEMINI.md.tmp").exists());
    assert!(!target.with_file_name("GEMINI.md.bak").exists());
}

#[test]
fn rules_sync_backs_up_a_hand_written_file_once() {
    let d = tempfile::tempdir().unwrap();
    let target = global_rules_target(d.path());
    std::fs::create_dir_all(target.parent().unwrap()).unwrap();
    std::fs::write(&target, "my own notes").unwrap();
    assert!(sync_global_rules(true, "<!-- PAYLOAD -->\nA", &target));
    let bak = target.with_file_name("GEMINI.md.bak");
    assert_eq!(std::fs::read_to_string(&bak).unwrap(), "my own notes");
    std::fs::write(&target, "edited again").unwrap();
    assert!(sync_global_rules(true, "<!-- PAYLOAD -->\nB", &target));
    assert_eq!(
        std::fs::read_to_string(&bak).unwrap(),
        "my own notes",
        "kept once"
    );
    assert_eq!(
        std::fs::read_to_string(&target).unwrap(),
        "<!-- PAYLOAD -->\nB\n"
    );
}

#[test]
fn after_run_decisions() {
    let flags = s(&["--model", "gemini-4-carbon", "--effort", "high"]);
    assert_eq!(after_run(None, 0, &flags), AfterRun::Done);
    assert_eq!(
        after_run(Some(&Verdict::Deliver("จาก transcript".into())), 0, &flags),
        AfterRun::Deliver("จาก transcript".into())
    );
    assert_eq!(
        after_run(Some(&Verdict::Retry("503 boom".into())), 0, &flags),
        AfterRun::Retry {
            flags: s(&["--model", "gemini-4-carbon", "--effort", "medium"]),
            badge: "Gemini 4 Carbon·medium (ลด effort จาก high หลัง error)".into(),
        }
    );
    // The retry stalls again: one retry only.
    assert_eq!(
        after_run(Some(&Verdict::Retry("e2".into())), 1, &flags),
        AfterRun::Fail("⚠️ Gemini error: e2".into())
    );
    // No lower rung (bottom of the ladder, a model without one, no model at all).
    let low = s(&["--model", "gemini-4-carbon", "--effort", "low"]);
    let no_ladder = s(&["--model", "gemini-pro-orchestrator"]);
    for f in [low, no_ladder, vec![]] {
        assert_eq!(
            after_run(Some(&Verdict::Retry("503 boom".into())), 0, &f),
            AfterRun::Fail("⚠️ Gemini error: 503 boom".into())
        );
    }
}

#[test]
fn exe_lookup_without_dirs_finds_nothing() {
    assert_eq!(resolve_agy_command(None, None, None), None);
}
