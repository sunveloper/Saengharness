//! Capability registry + health checks.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use bot::capabilities::{
    self, CAPABILITIES, CHECK_IDS, Check, CheckResult, MIN_FREE_BYTES, Probe, Severity,
};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn probe(dir: &Path) -> Probe {
    Probe {
        token: "t0k3n".to_owned(),
        owner_set: true,
        data_dirs: vec![dir.join("a"), dir.join("b")],
        backend: "claude".to_owned(),
        cli: Box::new(|_| true),
        free: |_| Ok(5 * 1024 * 1024 * 1024),
    }
}

// ── the registry ─────────────────────────────────────────────────────

#[test]
fn registry_is_well_formed() {
    assert!(CAPABILITIES.len() >= 15, "{}", CAPABILITIES.len());
    let ids: HashSet<&str> = CAPABILITIES.iter().map(|c| c.id).collect();
    assert_eq!(ids.len(), CAPABILITIES.len(), "duplicate ids");
    for cap in CAPABILITIES {
        assert!(
            ["shipped", "experimental"].contains(&cap.status),
            "{}",
            cap.id
        );
        assert!(
            repo_root().join(cap.module).is_file(),
            "{}: module {} missing",
            cap.id,
            cap.module
        );
        assert!(
            repo_root().join(cap.doc).is_file(),
            "{}: doc {} missing",
            cap.id,
            cap.doc
        );
    }
}

#[test]
fn registry_covers_every_feature() {
    // The registry covers the new features, the wired ids only
    // (goal/quota/receipt/lease join when they are wired).
    let ids: HashSet<&str> = CAPABILITIES.iter().map(|c| c.id).collect();
    for id in [
        "health",
        "report",
        "outbox",
        "continuity",
        "dashboard",
        "goal",
        "gate",
        "preference",
        "self_repair",
        "verify_gate",
        "sloppy_guard",
        "skills",
    ] {
        assert!(ids.contains(id), "{id}");
    }
}

// ── the checks ───────────────────────────────────────────────────────

#[test]
fn token_check() {
    assert!(!capabilities::check_token("").ok);
    assert!(!capabilities::check_token("PASTE_YOUR_BOT_TOKEN_HERE").ok);
    assert_eq!(
        capabilities::check_token("").detail,
        "DISCORD_BOT_TOKEN is not set in config.toml"
    );
    assert!(capabilities::check_token("abc").ok);
}

#[test]
fn owner_check_is_a_warning() {
    let missing = capabilities::check_owner(false);
    assert!(!missing.ok);
    assert_eq!(missing.severity, Severity::Warn);
    assert!(capabilities::check_owner(true).ok);
}

#[test]
fn writable_check_cleans_up_its_probe() {
    let dir = tempfile::tempdir().expect("temp dir");
    let data = dir.path().join("data");
    let result = capabilities::check_writable(std::slice::from_ref(&data));
    assert!(result.ok, "{}", result.detail);
    assert_eq!(std::fs::read_dir(&data).expect("dir").count(), 0);
}

#[test]
fn writable_check_fails_when_the_parent_is_a_file() {
    let dir = tempfile::tempdir().expect("temp dir");
    let blocker = dir.path().join("blocker");
    std::fs::write(&blocker, "x").expect("file");
    let result = capabilities::check_writable(&[blocker.join("data")]);
    assert!(!result.ok);
    assert!(
        result.detail.starts_with("cannot write: "),
        "{}",
        result.detail
    );
}

#[test]
fn disk_check_needs_a_gibibyte() {
    let dir = tempfile::tempdir().expect("temp dir");
    let low = capabilities::check_disk(dir.path(), |_| Ok(200 * 1024 * 1024)).expect("check");
    assert!(!low.ok);
    assert!(low.detail.contains("200"), "{}", low.detail);
    assert_eq!(low.detail, "200 MB free (need ≥ 1024 MB)");
    let fine = capabilities::check_disk(dir.path(), |_| Ok(5 * MIN_FREE_BYTES)).expect("check");
    assert!(fine.ok);
}

#[test]
fn default_backend_check() {
    let missing = capabilities::check_default_backend("claude", false);
    assert!(!missing.ok);
    assert_eq!(missing.detail, "default backend `claude` CLI not found");
    assert!(capabilities::check_default_backend("claude", true).ok);
}

#[test]
fn bundled_skills_check() {
    assert!(!capabilities::check_skills(false).ok);
    assert!(capabilities::check_skills(true).ok);
}

// ── the runner ───────────────────────────────────────────────────────

#[test]
fn runner_never_aborts_on_a_failing_check() {
    // The runner never aborts on a raising check.
    let checks: Vec<Check> = vec![
        ("a", Box::new(|| Ok(CheckResult::new("a", true, "")))),
        ("b", Box::new(|| Err("disk on fire".to_owned()))),
        ("c", Box::new(|| panic!("melted"))),
        ("d", Box::new(|| Ok(CheckResult::new("d", true, "")))),
    ];
    let results = capabilities::run_checks(&checks);
    let ids: Vec<&str> = results.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(ids, ["a", "b", "c", "d"]);
    assert!(!results[1].ok && results[1].detail.contains("disk on fire"));
    assert!(!results[2].ok && results[2].detail.contains("melted"));
}

#[test]
fn default_list_runs_end_to_end() {
    let dir = tempfile::tempdir().expect("temp dir");
    let probe = Arc::new(probe(dir.path()));
    let results = probe.run();
    let ids: Vec<&str> = results.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(ids, CHECK_IDS);
    assert!(results.iter().all(|r| r.ok), "{results:?}");
}

#[test]
fn the_retired_exe_check_is_gone() {
    assert!(!CHECK_IDS.contains(&"bundled_binaries"));
}

// ── the reports ──────────────────────────────────────────────────────

#[test]
fn boot_report_is_silent_when_healthy() {
    let results = vec![CheckResult::new("token", true, "")];
    assert_eq!(capabilities::boot_report(&results), None);
}

#[test]
fn boot_report_lists_every_failure_once() {
    let results = vec![
        CheckResult::new(
            "token",
            false,
            "DISCORD_BOT_TOKEN is not set in config.toml",
        ),
        capabilities::check_owner(false),
        CheckResult::new("disk", true, "5000 MB free"),
    ];
    let text = capabilities::boot_report(&results).expect("report");
    assert_eq!(text.matches('•').count(), 2, "{text}");
    assert_eq!(
        text,
        "🩺 health check ตอนเปิดบอท — มีปัญหา:\n\
         • ❌ `token`: DISCORD_BOT_TOKEN is not set in config.toml\n\
         • ⚠️ `owner`: DISCORD_OWNER_ID is not set: cards are not owner-gated"
    );
}

#[test]
fn change_report_only_on_change() {
    let healthy = vec![
        CheckResult::new("token", true, ""),
        CheckResult::new("disk", true, ""),
    ];
    let state = capabilities::states(&healthy);
    assert_eq!(capabilities::change_report(&state, &healthy), None);
    let broken = vec![
        CheckResult::new("token", true, ""),
        CheckResult::new("disk", false, "200 MB free (need ≥ 1024 MB)"),
    ];
    let text = capabilities::change_report(&state, &broken).expect("broke");
    assert!(text.starts_with("🩺 health check — สถานะเปลี่ยน:"), "{text}");
    assert!(
        text.contains("`disk`") && !text.contains("`token`"),
        "{text}"
    );
    let state = capabilities::states(&broken);
    assert_eq!(capabilities::change_report(&state, &broken), None);
    let healed = capabilities::change_report(&state, &healthy).expect("healed");
    assert!(healed.contains("• ✅ `disk` กลับมาปกติ"), "{healed}");
    // An id never seen before counts as healthy before: failing is a change, passing is not.
    let fresh: HashMap<String, bool> = HashMap::new();
    assert_eq!(capabilities::change_report(&fresh, &healthy), None);
}

#[tokio::test(start_paused = true)]
async fn health_loop_sends_boot_failures_then_only_changes() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut probe = probe(dir.path());
    probe.token = String::new();
    let probe = Arc::new(probe);
    let sent = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let sink = sent.clone();
    let task = tokio::spawn(capabilities::health_loop(
        probe,
        std::time::Duration::from_secs(60),
        move |text| {
            let sink = sink.clone();
            async move { sink.lock().expect("sent").push(text) }
        },
    ));
    tokio::time::sleep(std::time::Duration::from_secs(150)).await;
    task.abort();
    let sent = sent.lock().expect("sent");
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert!(sent[0].contains("`token`"), "{}", sent[0]);
}
// ── gaps: probe from settings, odd failures, loop reports ────────────

fn settings_in(dir: &Path, pairs: &[(&str, &str)]) -> common::config::Settings {
    let map: HashMap<String, String> = pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect();
    common::config::load(&dir.join("config.toml"), move |k| map.get(k).cloned()).expect("settings")
}

fn probe_from(dir: &Path, pairs: &[(&str, &str)]) -> Probe {
    let settings = settings_in(dir, pairs);
    let boot = bot::lifecycle::BootSettings::from_settings(&settings);
    let paths = common::paths::Paths::new(&dir.join("config.toml"), None);
    Probe::from_settings(&boot, &settings, &paths)
}

#[test]
fn probe_from_settings_reads_boot_values_and_data_dirs() {
    let dir = tempfile::tempdir().expect("temp dir");
    let probe = probe_from(
        dir.path(),
        &[
            ("DISCORD_BOT_TOKEN", "tok-1"),
            ("DISCORD_OWNER_ID", "12345"),
            ("SAENGHARNESS_BACKEND", "Gemini"),
        ],
    );
    assert_eq!(probe.token, "tok-1");
    assert!(probe.owner_set);
    assert_eq!(probe.backend, "agy");
    assert_eq!(
        probe.data_dirs,
        [dir.path().to_path_buf(), dir.path().join("sessions")]
    );
    let unset = probe_from(dir.path(), &[("DISCORD_OWNER_ID", "")]);
    assert!(!unset.owner_set);
}

#[test]
fn probe_cli_lookup_follows_the_configured_commands() {
    let dir = tempfile::tempdir().expect("temp dir");
    let claude = dir.path().join("fake-claude.exe");
    let agy = dir.path().join("fake-agy.exe");
    std::fs::write(&claude, "x").expect("claude");
    std::fs::write(&agy, "x").expect("agy");
    let claude_s = claude.to_string_lossy().into_owned();
    let agy_s = agy.to_string_lossy().into_owned();
    let found = probe_from(
        dir.path(),
        &[("CLAUDE_COMMAND", &claude_s), ("AGY_COMMAND", &agy_s)],
    );
    assert!((found.cli)("claude"));
    assert!((found.cli)("agy"));
    // Built-in backends have no external CLI to miss.
    assert!((found.cli)("anvil"));

    let dead_claude = dir.path().join("gone").join("claude.exe");
    let dead_agy = dir.path().join("gone").join("agy.exe");
    let dead_claude_s = dead_claude.to_string_lossy().into_owned();
    let dead_agy_s = dead_agy.to_string_lossy().into_owned();
    let missing = probe_from(
        dir.path(),
        &[
            ("CLAUDE_COMMAND", &dead_claude_s),
            ("AGY_COMMAND", &dead_agy_s),
        ],
    );
    assert!(!(missing.cli)("claude"));
    assert!(!(missing.cli)("agy"));
    assert!((missing.cli)("anvil"));
}

#[test]
fn probe_from_settings_runs_a_full_check_with_a_missing_cli() {
    let dir = tempfile::tempdir().expect("temp dir");
    let dead = dir.path().join("gone").join("claude.exe");
    let dead_s = dead.to_string_lossy().into_owned();
    let probe = probe_from(
        dir.path(),
        &[
            ("DISCORD_BOT_TOKEN", "tok"),
            ("CLAUDE_COMMAND", &dead_s),
            ("SAENGHARNESS_BACKEND", "claude"),
        ],
    );
    let results = probe.run();
    let by_id = |id: &str| results.iter().find(|r| r.id == id).expect(id);
    assert!(by_id("token").ok);
    assert!(!by_id("owner").ok && by_id("owner").severity == Severity::Warn);
    assert!(by_id("writable").ok, "{}", by_id("writable").detail);
    assert!(!by_id("default_backend").ok);
    assert_eq!(
        by_id("default_backend").detail,
        "default backend `claude` CLI not found"
    );
    assert!(dir.path().join("sessions").is_dir());
}

#[test]
fn a_failing_free_space_lookup_becomes_a_failed_disk_result() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut probe = probe(dir.path());
    probe.free = |_| Err(std::io::Error::other("volume gone"));
    let results = probe.run();
    let disk = results.iter().find(|r| r.id == "disk").expect("disk");
    assert!(!disk.ok);
    assert_eq!(disk.detail, "check raised: volume gone");
    assert_eq!(results.iter().filter(|r| !r.ok).count(), 1, "{results:?}");
}

#[test]
fn disk_check_propagates_the_lookup_error() {
    let err = capabilities::check_disk(Path::new("."), |_| Err(std::io::Error::other("nope")))
        .expect_err("error");
    assert_eq!(err.to_string(), "nope");
}

#[test]
fn writable_check_fails_when_the_probe_file_cannot_be_written() {
    let dir = tempfile::tempdir().expect("temp dir");
    // A directory squatting on the probe file's name makes the write fail.
    std::fs::create_dir(dir.path().join(format!(".health-{}", std::process::id())))
        .expect("squatter");
    let result = capabilities::check_writable(&[dir.path().to_path_buf()]);
    assert!(!result.ok);
    assert!(
        result.detail.starts_with("cannot write: "),
        "{}",
        result.detail
    );
    assert!(
        result.detail.contains(&dir.path().display().to_string()),
        "{}",
        result.detail
    );
}

#[test]
fn runner_names_string_and_opaque_panics() {
    struct Opaque;
    let checks: Vec<Check> = vec![
        ("s", Box::new(|| panic!("{} on fire", "disk"))),
        ("o", Box::new(|| std::panic::panic_any(Opaque))),
    ];
    let results = capabilities::run_checks(&checks);
    assert_eq!(results[0].detail, "check panicked: disk on fire");
    assert_eq!(results[1].detail, "check panicked: unknown panic");
    assert!(results.iter().all(|r| !r.ok));
    assert_eq!(results[0].id, "s");
    assert_eq!(results[1].id, "o");
}

#[tokio::test(start_paused = true)]
async fn health_loop_posts_a_break_then_the_heal_and_stays_quiet_between() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut probe = probe(dir.path());
    let calls = Arc::new(AtomicUsize::new(0));
    let seen = calls.clone();
    // Runs: 0 healthy (boot), 1 and 2 broken, 3 healed.
    probe.cli = Box::new(move |_| !matches!(seen.fetch_add(1, Ordering::SeqCst), 1 | 2));
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    let task = tokio::spawn(capabilities::health_loop(
        Arc::new(probe),
        std::time::Duration::from_secs(60),
        move |text| {
            let tx = tx.clone();
            async move {
                tx.send(text).expect("receiver");
            }
        },
    ));
    let broke = rx.recv().await.expect("break report");
    assert!(
        broke.starts_with("🩺 health check — สถานะเปลี่ยน:"),
        "{broke}"
    );
    assert!(broke.contains("`default_backend`"), "{broke}");
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    let healed = rx.recv().await.expect("heal report");
    assert!(
        healed.contains("• ✅ `default_backend` กลับมาปกติ"),
        "{healed}"
    );
    // The second broken run (3rd call) posted nothing: the heal came on the 4th.
    assert_eq!(calls.load(Ordering::SeqCst), 4);
    task.abort();
    assert!(rx.try_recv().is_err());
}

struct Bomb;

impl Drop for Bomb {
    fn drop(&mut self) {
        panic!("bomb dropped");
    }
}

#[tokio::test(start_paused = true)]
async fn health_loop_skips_a_run_that_crashed() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut probe = probe(dir.path());
    let calls = Arc::new(AtomicUsize::new(0));
    let seen = calls.clone();
    // A payload whose drop panics escapes `run_checks`' catch_unwind: the blocking task dies.
    probe.cli = Box::new(move |_| {
        seen.fetch_add(1, Ordering::SeqCst);
        std::panic::panic_any(Bomb)
    });
    let sent = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let sink = sent.clone();
    let task = tokio::spawn(capabilities::health_loop(
        Arc::new(probe),
        std::time::Duration::from_secs(60),
        move |text| {
            let sink = sink.clone();
            async move { sink.lock().expect("sent").push(text) }
        },
    ));
    while calls.load(Ordering::SeqCst) < 3 {
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    }
    task.abort();
    assert!(!task.await.expect_err("aborted").is_panic());
    assert_eq!(*sent.lock().expect("sent"), Vec::<String>::new());
}
