//! Live smoke S11.231 (docs/smoke-checks.md, ROADMAP §5.5): the shared marker-line parser
//! (`memory::curated::take_markers`). A real test-channel thread, the real `Jobs` over the
//! scripted backend of S11.209 (no LLM), a real git repo and real SQLite stores for goal, gate and
//! preference. One reply carries a `SAENGHARNESS_GOAL` tick, a `SAENGHARNESS_GATE` question and a
//! `SAENGHARNESS_PREFERENCE` rule on their own lines (CRLF) plus prose; the thread is read back:
//! the answer posts with no marker line, the goal item is met, the gate is open with its options
//! and the preference is stored for the repo. Unverified: a real model; `SAENGHARNESS_MEMORY` (unit-tested: `curated::take_markers_*`).
//! Needs `DISCORD_BOT_TOKEN` and the test channel in `.dev/config.toml`.
//! Run: `cargo test --test all smoke_markers:: -- --ignored --nocapture`.

use std::process::Command;
use std::sync::Arc;
use std::time::Instant;

use bot::goal::{GOAL_MARKER, Goals};
use bot::preference::Preferences;

fn git(dir: &std::path::Path, args: &[&str]) {
    let status = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .status()
        .expect("git on PATH");
    assert!(status.success(), "git {args:?} failed");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "live: a real Discord thread in the test channel; run with --ignored"]
async fn one_reply_feeds_goal_gate_and_preference_and_posts_no_marker_line() {
    let l = crate::smoke_auto_chip::live("S11.231", Vec::new(), true).await;
    let repo = l._tmp.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    git(
        &repo,
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/sunveloper/markers-smoke.git",
        ],
    );
    let repo_s = repo.to_string_lossy().into_owned();
    let key = bot::memory_ui::project_of(Some(&repo_s)).expect("repo key");
    let goals = Arc::new(
        Goals::open(&l._tmp.path().join("goals.db"), bot::goal::LOOP_CAP_DEFAULT).unwrap(),
    );
    goals
        .propose(&key, "Ship the parser", &["parser".into()], "", None)
        .unwrap();
    goals.activate(&key).unwrap();
    *l.backend.goals.lock().unwrap() = Some(goals.clone());
    let prefs = Arc::new(Preferences::open(&l._tmp.path().join("prefs.db")).unwrap());
    *l.backend.prefs.lock().unwrap() = Some(prefs.clone());
    l.jobs
        .shared()
        .sessions
        .save_pending_repo(l.thread.get(), &repo_s);
    let rule = format!("smoke S11.231 rule {}", std::process::id());
    l.backend.replies.lock().unwrap().push_back(format!(
        "smoke S11.231: done\r\n{GOAL_MARKER} {{\"met\": [\"a1\"]}}\r\n\
         {} {{\"question\": \"Which DB?\", \"options\": [\"sqlite\", \"postgres\"]}}\r\n\
         {} {{\"rule\": \"{rule}\", \"scope\": \"repo\"}}\r\nend of answer",
        bot::gate::MARKER,
        bot::preference::MARKER,
    ));
    let started = Instant::now();
    let mut job = bot::dispatch::Job::synthetic(
        l.thread,
        "smoke S11.231: work",
        bot::dispatch::TurnKind::Owner,
    );
    job.repo = Some(repo.clone());
    l.jobs.start(job, 0);
    let posted = crate::smoke_auto_chip::settle_and_read(&l).await;
    let ms = started.elapsed().as_millis();
    let gates = l.backend.gates.clone().expect("gate store wired");
    let gate_key = bot::gate::repo_key(Some(&repo_s));
    let gate = gates.get_open(&gate_key, l.thread.get());
    let stored = prefs.all().unwrap();
    println!("--- S11.231 {ms} ms; gate {gate:?}; prefs {stored:?}; thread: {posted:?}");
    assert!(
        posted
            .iter()
            .any(|m| m.contains("smoke S11.231: done\\nend of answer")),
        "the answer posts with the marker lines cut: {posted:?}"
    );
    assert!(
        posted.iter().all(|m| !m.contains("SAENGHARNESS_")),
        "no marker line reaches Discord: {posted:?}"
    );
    assert!(goals.get(&key).unwrap().complete(), "the goal item is met");
    let gate = gate.expect("gate opened");
    assert_eq!(
        (gate.question.as_str(), gate.options.clone()),
        (
            "Which DB?",
            vec!["sqlite".to_owned(), "postgres".to_owned()]
        )
    );
    assert!(
        stored.iter().any(|p| p.rule == rule
            && p.source
                .as_ref()
                .is_some_and(|s| s.channel_id == l.thread.get())),
        "the preference is stored: {stored:?}"
    );
    let _ = l.out.delete_channel(l.thread).await;
    let _ = l.out.delete(l.starter).await;
}
