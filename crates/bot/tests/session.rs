//! `bot::session` (the session dir, plus pin, prompt-file, pending-marker and helper cases).

use std::fs;
use std::path::Path;
use std::time::{Duration, SystemTime};

use bot::session::{
    self, PRESERVED_LOG_KEEP, SessionStore, THREAD_EFFORTS, backend_error_messages,
    expected_child_image, job_io_paths, looks_degenerate, preserve_job_logs, read_text_lossy,
};
use tempfile::TempDir;

fn bot_db(dir: &std::path::Path) -> rusqlite::Connection {
    common::store::open(&dir.join("bot.db"), &[bot::MIGRATIONS]).expect("open bot.db")
}

fn store() -> (TempDir, SessionStore) {
    let dir = TempDir::new().expect("tempdir");
    let store = SessionStore::new(dir.path(), "anvil", bot_db(dir.path()));
    (dir, store)
}

#[test]
fn prepare_session_dir_writes_gitignore() {
    let (dir, store) = store();
    let session_dir = store.prepare(12345).expect("prepare");
    assert_eq!(session_dir, dir.path().join("sessions").join("12345"));
    let content = fs::read_to_string(session_dir.join(".gitignore")).expect("gitignore");
    for pat in [
        "main*.json",
        "pending_ask.json",
        "message.md",
        "*_force_new",
        ".agents/",
        ".job_*",
        "discord_message_*",
        "_inbox/",
        "_attachments/",
        "backend.txt",
        "model.txt",
        "effort.txt",
        "local_ctx.txt",
        "skill.txt",
        "live_progress.txt",
        "claude_*.txt",
        "*_session_id.txt",
        "pending_repo.txt",
        "logs/",
    ] {
        assert!(
            content.lines().any(|line| line == pat),
            "missing pattern: {pat}"
        );
    }
}

#[test]
fn prepare_rewrites_a_stale_gitignore() {
    let (_dir, store) = store();
    let session_dir = store.dir(7);
    fs::create_dir_all(&session_dir).expect("mkdir");
    fs::write(session_dir.join(".gitignore"), "old\n").expect("write");
    store.prepare(7).expect("prepare");
    let content = fs::read_to_string(session_dir.join(".gitignore")).expect("gitignore");
    assert_eq!(content, session::GITIGNORE);
}

#[test]
fn prepare_reports_a_dir_it_cannot_create() {
    let dir = TempDir::new().expect("tempdir");
    let blocker = dir.path().join("sessions");
    fs::write(&blocker, "a file where the dir should be").expect("write");
    let store = SessionStore::new(dir.path(), "anvil", bot_db(dir.path()));
    let err = store.prepare(1).expect_err("must fail");
    assert!(
        err.starts_with("❌ เกิดข้อผิดพลาดขณะสร้างโฟลเดอร์เซสชัน: "),
        "{err}"
    );
}

#[test]
fn model_file_roundtrip() {
    let (_dir, store) = store();
    assert_eq!(store.get_model(999), None);
    store.set_model(999, Some("opus"));
    assert_eq!(store.get_model(999).as_deref(), Some("opus"));
    store.set_model(999, None);
    assert_eq!(store.get_model(999), None);
    store.set_model(999, Some(""));
    assert_eq!(store.get_model(999), None);
}

#[test]
fn effort_is_validated_at_write_and_read() {
    let (_dir, store) = store();
    assert_eq!(THREAD_EFFORTS, ["low", "medium", "high", "xhigh", "max"]);
    assert!(store.set_effort(5, Some("xhigh")));
    assert_eq!(store.get_effort(5), Some("xhigh"));
    assert!(!store.set_effort(5, Some("ultra")));
    assert_eq!(
        store.get_effort(5),
        Some("xhigh"),
        "a refused value writes nothing"
    );
    fs::write(store.dir(5).join("effort.txt"), "turbo\n").expect("write");
    assert_eq!(
        store.get_effort(5),
        None,
        "a hand-edited bad value reads as none"
    );
    assert!(store.set_effort(5, None));
    assert!(!store.dir(5).join("effort.txt").exists());
}

/// `!tool on/off` (owner 2026-11-06): known bundles only, unknown dropped, empty clears.
#[test]
fn unlocked_tools_keep_known_bundles_and_clear_on_off() {
    let (_dir, store) = store();
    assert!(store.get_tools(7).is_empty());
    assert!(store.set_tools(7, &["Browser".into(), "nope".into()]));
    assert_eq!(store.get_tools(7), vec!["browser".to_string()]);
    fs::write(store.dir(7).join("tools.txt"), "nope, browser ,browser\n").expect("write");
    assert_eq!(store.get_tools(7), vec!["browser".to_string()]);
    // Table order whatever the stored order (owner 2026-11-07: 🎮 Roblox Studio).
    assert!(store.set_tools(7, &["roblox".into(), "browser".into()]));
    assert_eq!(store.get_tools(7), ["browser", "roblox"]);
    // ⏰ Wakeup is a base tool again (owner 2026-11-09): a stored `wakeup` key is dropped.
    assert!(store.set_tools(7, &["wakeup".into(), "roblox".into()]));
    assert_eq!(store.get_tools(7), ["roblox"]);
    assert!(store.set_tools(7, &[]));
    assert!(store.get_tools(7).is_empty());
    assert!(!store.dir(7).join("tools.txt").exists());
}

#[test]
fn pin_claude_value_pins_the_first_value_and_keeps_it() {
    let (_dir, store) = store();
    assert_eq!(
        store.pin_claude_value(3, "claude_model", "opus", None),
        "opus"
    );
    assert_eq!(
        store.pin_claude_value(3, "claude_model", "sonnet", None),
        "opus",
        "a dashboard change never moves a running thread"
    );
    let path = store.dir(3).join("claude_model.txt");
    assert_eq!(fs::read_to_string(path).expect("pin"), "opus");
}

#[test]
fn pin_claude_value_repins_an_invalid_value_and_empty_pins_nothing() {
    let (_dir, store) = store();
    let valid: &[&str] = &THREAD_EFFORTS;
    fs::create_dir_all(store.dir(4)).expect("mkdir");
    fs::write(store.dir(4).join("claude_effort.txt"), "turbo").expect("write");
    assert_eq!(
        store.pin_claude_value(4, "claude_effort", "high", Some(valid)),
        "high"
    );
    assert_eq!(
        store.pin_claude_value(4, "claude_effort", "low", Some(valid)),
        "high"
    );
    assert_eq!(store.pin_claude_value(6, "claude_account", "", None), "");
    assert!(!store.dir(6).join("claude_account.txt").exists());
}

#[test]
fn backend_roundtrip_canonicalizes_and_falls_back_to_the_default() {
    let (dir, store) = store();
    assert_eq!(store.get_backend(10), "anvil", "nothing stored = default");
    assert!(store.set_backend(10, "Claude"));
    assert_eq!(store.get_backend(10), "claude");
    assert!(
        !store.set_backend(10, "nonsense"),
        "unknown backend refused"
    );
    assert_eq!(store.get_backend(10), "claude");
    // A fresh store (bot restart) reads the file back.
    let again = SessionStore::new(dir.path(), "agy", bot_db(dir.path()));
    assert_eq!(again.get_backend(10), "claude");
    // A label in the file resolves through the alias map; garbage falls back.
    fs::create_dir_all(again.dir(11)).expect("mkdir");
    fs::write(again.dir(11).join("backend.txt"), " Harness \n").expect("write");
    assert_eq!(again.get_backend(11), "anvil");
    fs::create_dir_all(again.dir(12)).expect("mkdir");
    fs::write(again.dir(12).join("backend.txt"), "retired-thing").expect("write");
    assert_eq!(again.get_backend(12), "agy");
}

/// M10.4d: `anvil:<profile>` (work, kanban picks) binds `anvil` plus that profile pin.
#[test]
fn set_backend_harness_profile_pins_the_profile() {
    let (_dir, store) = store();
    assert!(store.set_backend(16, "anvil:box"));
    assert_eq!(store.get_backend(16), "anvil");
    assert_eq!(
        fs::read_to_string(store.dir(16).join("profile.txt")).expect("read"),
        "box"
    );
}

#[test]
fn backend_falls_back_to_the_last_transcript_turn() {
    let (dir, store) = store();
    store.append_transcript(13, "agy", "p1", "r1");
    store.append_transcript(13, "Claude", "p2", "r2");
    let again = SessionStore::new(dir.path(), "anvil", bot_db(dir.path()));
    assert_eq!(
        again.get_backend(13),
        "claude",
        "no backend.txt: last turn wins"
    );
    store.append_transcript(14, "retired-thing", "p", "r");
    assert_eq!(again.get_backend(14), "anvil", "unknown label = default");
    fs::create_dir_all(again.dir(13)).expect("mkdir");
    fs::write(again.dir(13).join("backend.txt"), "agy").expect("write");
    let third = SessionStore::new(dir.path(), "anvil", bot_db(dir.path()));
    assert_eq!(
        third.get_backend(13),
        "agy",
        "backend.txt beats the transcript"
    );
}

#[test]
fn backend_is_cached_after_the_first_read() {
    let (_dir, store) = store();
    assert!(store.set_backend(20, "agy"));
    fs::write(store.dir(20).join("backend.txt"), "claude").expect("write");
    assert_eq!(store.get_backend(20), "agy", "cache wins until restart");
}

#[test]
fn thread_name_wins_over_the_stored_backend() {
    let (_dir, store) = store();
    assert!(store.set_backend(30, "agy"));
    assert_eq!(
        store.bind_from_thread_name(30, "[fix bug][Claude][abc-123]"),
        Some("claude")
    );
    assert_eq!(store.get_backend(30), "claude");
    assert_eq!(
        store.bind_from_thread_name(30, "plain name"),
        None,
        "no backend box: stored value stays"
    );
    assert_eq!(store.get_backend(30), "claude");
}

#[test]
fn backend_session_ids_globs_every_backend_file() {
    let (_dir, store) = store();
    let session_dir = store.prepare(40).expect("prepare");
    fs::write(session_dir.join("claude_session_id.txt"), " s-1 \n").expect("write");
    fs::write(session_dir.join("anvil_session_id.txt"), "h-2").expect("write");
    fs::write(session_dir.join("gemini_session_id.txt"), "  ").expect("write");
    fs::write(session_dir.join("model.txt"), "opus").expect("write");
    let ids = store.backend_session_ids(40);
    assert_eq!(ids.len(), 2, "{ids:?}");
    assert_eq!(ids["claude"], "s-1");
    assert_eq!(ids["anvil"], "h-2");
    assert!(store.backend_session_ids(41).is_empty());
}

#[test]
fn job_io_paths_are_hidden_files_in_the_session_dir() {
    let dir = Path::new("x");
    let (out, err) = job_io_paths(dir, "ab12");
    assert_eq!(out, dir.join(".job_ab12.stdout"));
    assert_eq!(err, dir.join(".job_ab12.stderr"));
}

#[test]
fn preserve_job_logs_warns_once_per_backend_error_event() {
    let tmp = TempDir::new().expect("tempdir");
    let out = tmp.path().join("out.txt");
    let long = format!("Invalid parameters for edit_files: {}", "x".repeat(600));
    fs::write(
        &out,
        [
            r#"{"type":"start"}"#.to_owned(),
            format!(r#"{{"type":"error","message":"{long}"}}"#),
            "not json".to_owned(),
            r#"{"type":"error","part":{"error":"rate limited"}}"#.to_owned(),
            r#"{"type":"finish"}"#.to_owned(),
        ]
        .join("\n"),
    )
    .expect("write");
    let session_dir = tmp.path().join("s");
    let warned = preserve_job_logs(&session_dir, "7fddcbaa", &out, &tmp.path().join("missing"));
    assert_eq!(
        warned,
        vec![
            format!(
                "job 7fddcbaa: backend error: {}",
                long.chars().take(500).collect::<String>()
            ),
            "job 7fddcbaa: backend error: rate limited".to_owned(),
        ]
    );
    assert!(
        session_dir
            .join("logs")
            .join("job_7fddcbaa.stdout")
            .is_file()
    );
    assert!(
        !session_dir
            .join("logs")
            .join("job_7fddcbaa.stderr")
            .exists()
    );
}

#[test]
fn preserve_job_logs_keeps_the_newest_twenty() {
    let tmp = TempDir::new().expect("tempdir");
    let logs = tmp.path().join("logs");
    fs::create_dir_all(&logs).expect("mkdir");
    let old = SystemTime::now() - Duration::from_secs(3600);
    for i in 0..25 {
        let path = logs.join(format!("job_old{i:02}.stdout"));
        fs::write(&path, "x").expect("write");
        let file = fs::File::options().write(true).open(&path).expect("open");
        file.set_modified(old + Duration::from_secs(i))
            .expect("mtime");
    }
    let out = tmp.path().join("o");
    fs::write(&out, "plain").expect("write");
    preserve_job_logs(tmp.path(), "new", &out, &tmp.path().join("e"));
    let names: Vec<String> = fs::read_dir(&logs)
        .expect("ls")
        .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names.len(), PRESERVED_LOG_KEEP, "{names:?}");
    assert!(names.contains(&"job_new.stdout".to_owned()));
    assert!(names.contains(&"job_old24.stdout".to_owned()));
    assert!(
        !names.contains(&"job_old05.stdout".to_owned()),
        "oldest pruned"
    );
}

#[test]
fn backend_error_messages_fall_back_through_the_fields() {
    let text = [
        r#"{"type":"error","part":{"message":"from part"}}"#,
        r#"{"type":"error","error":"top error"}"#,
        r#"  {"type":"error","message":""}"#,
        r#"{"type":"error","part":"not a dict","message":7}"#,
        r#"{"type":"text","message":"ignored"}"#,
        r#"["type","error"]"#,
        r#"{"broken"#,
    ]
    .join("\r\n");
    assert_eq!(
        backend_error_messages(&text),
        vec![
            "from part".to_owned(),
            "top error".to_owned(),
            r#"{"type":"error","message":""}"#.to_owned(),
            r#"{"type":"error","part":"not a dict","message":7}"#.to_owned(),
        ]
    );
}

#[test]
fn read_text_lossy_replaces_bad_bytes_and_missing_is_empty() {
    let tmp = TempDir::new().expect("tempdir");
    let path = tmp.path().join("bin");
    fs::write(&path, b"ok \xff end").expect("write");
    assert_eq!(read_text_lossy(&path), "ok \u{fffd} end");
    assert_eq!(read_text_lossy(&tmp.path().join("none")), "");
}

#[test]
fn looks_degenerate_needs_length_and_dominance() {
    assert!(!looks_degenerate("aaaaaaaaaaaaaa"), "14 chars is too short");
    assert!(looks_degenerate("aaaaaaaaaaaaaaa"));
    assert!(looks_degenerate("  ????????????????b  "), "16 of 17 = 0.94");
    // 17 of 20 = 0.85 exactly trips; 16 of 20 = 0.80 does not.
    assert!(looks_degenerate(&format!("{}xyz", "-".repeat(17))));
    assert!(!looks_degenerate(&format!("{}wxyz", "-".repeat(16))));
    assert!(!looks_degenerate("a normal answer with words in it"));
    assert!(looks_degenerate(&"ก".repeat(15)), "counts chars, not bytes");
}

#[test]
fn expected_child_image_maps_shims_to_cmd() {
    assert_eq!(expected_child_image("claude"), "cmd.exe");
    assert_eq!(expected_child_image(r"C:\npm\agy.CMD"), "cmd.exe");
    assert_eq!(expected_child_image("run.bat"), "cmd.exe");
    assert_eq!(expected_child_image(r"C:\bin\Claude.exe"), "Claude.exe");
}

#[test]
fn pid_zero_or_empty_image_is_never_running() {
    assert!(!session::is_pid_running_as(0, "cmd.exe"));
    assert!(!session::is_pid_running_as(std::process::id(), ""));
}

#[cfg(windows)]
#[test]
fn own_pid_runs_under_its_own_image_only() {
    let pid = std::process::id();
    let exe = std::env::current_exe().expect("exe");
    let image = exe
        .file_name()
        .expect("name")
        .to_string_lossy()
        .to_uppercase();
    assert!(session::is_pid_running_as(pid, &image), "case-insensitive");
    assert!(!session::is_pid_running_as(pid, "cmd.exe"));
}

#[test]
fn session_store_is_the_thread_store() {
    use bot::model_resolve::ThreadStore;
    let (_tmp, s) = store();
    let t: &dyn ThreadStore = &s;
    t.set_thread_model(1, Some("opus"));
    assert_eq!(t.thread_model(1).as_deref(), Some("opus"));
    assert!(!t.set_thread_effort(1, Some("bogus")));
    assert!(t.set_thread_effort(1, Some("high")));
    assert_eq!(t.thread_effort(1).as_deref(), Some("high"));
    assert_eq!(t.read_pin(1, "claude_model"), None);
    assert_eq!(t.pin(1, "claude_model", "sonnet", None), "sonnet");
    assert_eq!(t.read_pin(1, "claude_model").as_deref(), Some("sonnet"));
}
