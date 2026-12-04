//! Live smoke S6.4 (docs/smoke-checks.md), verify-gate part: the post-turn verify check
//! (docs/verify-gate.md) on a real temp git repo with `SAENGHARNESS_VERIFY=on`. A real failing
//! command (`SAENGHARNESS_VERIFY_COMMAND`) yields the ⚠️ red notice with the fix prompt; a real
//! passing one goes green and the same tree is then skipped as remembered; a docs-only change
//! skips the run; a real suite past `SAENGHARNESS_VERIFY_TIMEOUT_S` has its whole tree killed (the
//! grandchild too) and reads as inconclusive; the job consumer's `SystemDeps::for_turn` deps go
//! red on a held turn (⏸️ headline). No Discord, no backend.
//! Run: `cargo test --test all smoke_verify_gate:: -- --ignored --nocapture`.

use std::collections::HashMap;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bot::bg_check::BgCheck;
use bot::verify_gate::{self, Notice, SystemDeps, VerifySettings};

fn git(repo: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args(args)
        .current_dir(repo)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
}

fn deps(db: &Path, repo: &Path, pairs: &[(&str, &str)], changed: bool) -> Arc<SystemDeps> {
    let map: HashMap<String, String> = pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    let settings = common::config::load(&db.with_file_name("config.toml"), move |k| {
        map.get(k).cloned()
    })
    .unwrap();
    Arc::new(SystemDeps {
        settings: VerifySettings::from_settings(&settings),
        conn: common::store::Db::open(db, &[bot::MIGRATIONS]).unwrap(),
        baseline: Some(common::codegraph::diff::capture_baseline(repo)),
        pre_untracked: Vec::new(),
        changed,
        turn_start: None,
    })
}

#[test]
#[ignore = "live smoke: real git repo, real cmd suites, real tree kill"]
fn verify_gate_runs_real_suites_and_kills_a_timed_out_tree() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    git(&repo, &["config", "user.email", "t@t"]);
    git(&repo, &["config", "user.name", "t"]);
    std::fs::write(repo.join("app.py"), "print(1)\n").unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "init"]);
    let r = repo.to_string_lossy().into_owned();
    let db = dir.path().join("bot.db");
    let checks = BgCheck::new(2);

    // Red: a real failing command after a code edit.
    let failing = deps(
        &db,
        &repo,
        &[
            ("SAENGHARNESS_VERIFY", "on"),
            (
                "SAENGHARNESS_VERIFY_COMMAND",
                "echo FAILED test_app& exit /b 1",
            ),
        ],
        true,
    );
    std::fs::write(repo.join("app.py"), "print(2)\n").unwrap();
    let started = Instant::now();
    let red = rt.block_on(verify_gate::check(&checks, "smoke1", &r, failing, false));
    println!("red: {:?} in {:?}", red.verdict, started.elapsed());
    assert_eq!(red.verdict, Some(false));
    let Some(Notice::Red { headline, prompt }) = red.notice else {
        panic!("expected the red notice: {:?}", red.notice);
    };
    assert!(headline.starts_with("⚠️ เทสต์ไม่ผ่าน"), "{headline}");
    assert!(prompt.contains("FAILED test_app") && prompt.contains("Exit code: 1"));

    // Green, then the same tree is remembered (no run: a failing command would go red).
    let passing = deps(
        &db,
        &repo,
        &[
            ("SAENGHARNESS_VERIFY", "on"),
            ("SAENGHARNESS_VERIFY_COMMAND", "echo ok& exit /b 0"),
        ],
        true,
    );
    let green = rt.block_on(verify_gate::check(&checks, "smoke2", &r, passing, false));
    assert_eq!(green.verdict, Some(true));
    assert!(verify_gate::tree_matches_last_green(
        &common::store::open(&db, &[bot::MIGRATIONS]).unwrap(),
        &r,
        "echo ok& exit /b 0"
    ));

    // Off by default: nothing runs.
    let off = deps(&db, &repo, &[], true);
    let skipped = rt.block_on(verify_gate::check(&checks, "smoke3", &r, off, false));
    assert_eq!((skipped.verdict, skipped.notice), (None, None));

    // Docs-only turn: skipped even with a failing command.
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "code"]);
    let docs = deps(
        &db,
        &repo,
        &[
            ("SAENGHARNESS_VERIFY", "on"),
            ("SAENGHARNESS_VERIFY_COMMAND", "exit /b 1"),
        ],
        true,
    );
    std::fs::write(repo.join("NOTES.md"), "x\n").unwrap();
    let docs_only = rt.block_on(verify_gate::check(&checks, "smoke4", &r, docs, false));
    assert_eq!((docs_only.verdict, docs_only.notice), (None, None));

    // The job consumer's deps (`SystemDeps::for_turn`): the turn-start baseline decides
    // `changed`; a real failing suite after a real code edit goes red.
    let start = Arc::new(bot::sloppy_guard::capture_baseline(&repo));
    std::fs::write(repo.join("app.py"), "print(3)\n").unwrap();
    let settings = VerifySettings {
        enabled: true,
        command: Some("echo FAILED turn_suite& exit /b 1".to_owned()),
        timeout_s: 60,
    };
    let turn = SystemDeps::for_turn(settings, &db, &repo, start).unwrap();
    assert!(turn.changed, "the turn edited app.py");
    let red = rt.block_on(verify_gate::check(
        &checks,
        "smoke5",
        &r,
        Arc::new(turn),
        true,
    ));
    assert_eq!(red.verdict, Some(false));
    let Some(Notice::Red { headline, prompt }) = red.notice else {
        panic!("expected the held red notice: {:?}", red.notice);
    };
    assert!(headline.starts_with("⏸️ เทสต์ไม่ผ่าน"), "{headline}");
    assert!(prompt.contains("FAILED turn_suite"));

    // Timeout: the whole tree dies, the call returns, the outcome is inconclusive.
    let pid_file = dir.path().join("grandchild.pid");
    let command = format!(
        "powershell -NoProfile -Command \"$p = Start-Process ping -ArgumentList '-n','300','127.0.0.1' -PassThru -NoNewWindow -RedirectStandardOutput '{out}'; Set-Content -Path '{pid}' -Value $p.Id; Start-Sleep 300\"",
        out = dir.path().join("ping.out").display(),
        pid = pid_file.display(),
    );
    let started = Instant::now();
    let o = verify_gate::run_verify(&r, &command, Duration::from_secs(10));
    println!("timeout run returned in {:?}: {o:?}", started.elapsed());
    assert!(o.timed_out && o.inconclusive());
    assert!(started.elapsed() < Duration::from_secs(40));
    let pid: u32 = std::fs::read_to_string(&pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let alive = || {
        common::process::process_snapshot()
            .iter()
            .any(|p| p.pid == pid)
    };
    let deadline = Instant::now() + Duration::from_secs(15);
    while alive() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(200));
    }
    assert!(!alive(), "grandchild {pid} survived the timeout");
    let note = verify_gate::verify_timeout_note(&o, 10);
    assert!(note.contains("รันเทสต์ไม่จบใน 10s"));
}
