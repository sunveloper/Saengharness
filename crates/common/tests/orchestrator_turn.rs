//! `orchestrator/turn.json` (ROADMAP M7 7c, docs/orchestrator.md#phase): the bot writes the
//! thread's task, the harness reads it into the Notebook `task`.

use common::orchestrator_turn::{self, Handover, Task};

#[test]
fn the_task_file_round_trips_and_a_missing_or_corrupt_one_reads_none() {
    let tmp = tempfile::tempdir().unwrap();
    let s = tmp.path();
    assert_eq!(orchestrator_turn::read(s), None, "no file");
    let task = Task {
        title: "add a login page".into(),
        phase: "implementing".into(),
        design_doc: "docs/designs/login.md".into(),
        base_sha: "96aba64".into(),
        ..Default::default()
    };
    orchestrator_turn::write(s, &task).unwrap();
    assert_eq!(
        orchestrator_turn::path(s),
        s.join("orchestrator").join("turn.json")
    );
    assert_eq!(orchestrator_turn::read(s), Some(task.clone()));
    let text = std::fs::read_to_string(orchestrator_turn::path(s)).unwrap();
    let v: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(v["phase"], "implementing", "{text}");
    assert_eq!(v["design_doc"], "docs/designs/login.md", "{text}");
    // Atomic: the temp file was renamed, nothing else is left in the dir.
    let names: Vec<String> = std::fs::read_dir(s.join("orchestrator"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, ["turn.json"]);
    // A field the reader does not know, or a missing one, still reads.
    std::fs::write(
        orchestrator_turn::path(s),
        r#"{"phase": "design", "extra": 1}"#,
    )
    .unwrap();
    assert_eq!(
        orchestrator_turn::read(s),
        Some(Task {
            phase: "design".into(),
            ..Task::default()
        })
    );
    std::fs::write(orchestrator_turn::path(s), "{not json").unwrap();
    assert_eq!(orchestrator_turn::read(s), None, "corrupt reads none");
}

/// O.M7d: the harness's `notebook {action: "handover"}` record, read by the bot after the turn
/// and archived under `orchestrator/history/` with the closed Notebook.
#[test]
fn the_handover_record_round_trips_and_is_archived_once() {
    let tmp = tempfile::tempdir().unwrap();
    let s = tmp.path();
    assert_eq!(orchestrator_turn::read_handover(s), None, "no file");
    let record = Handover {
        ts: "2026-11-26T10:00:00Z".into(),
        title: "add a login page".into(),
        design_doc: "docs/designs/login.md".into(),
        base_sha: "96aba64".into(),
        head: "c0ffee1".into(),
        items: vec!["W1 merged".into(), "DRIFT reviewed".into()],
        drift: "pass".into(),
        overrides: Vec::new(),
        ..Default::default()
    };
    orchestrator_turn::write_handover(s, &record).unwrap();
    assert_eq!(
        orchestrator_turn::handover_path(s),
        s.join("orchestrator").join("handover.json")
    );
    assert_eq!(orchestrator_turn::read_handover(s), Some(record.clone()));
    let to = orchestrator_turn::archive(s, &orchestrator_turn::handover_path(s), "handover")
        .unwrap()
        .expect("archived");
    assert!(
        to.starts_with(s.join("orchestrator").join("history")),
        "{to:?}"
    );
    assert!(to.to_string_lossy().ends_with("-handover.json"), "{to:?}");
    assert_eq!(orchestrator_turn::read_handover(s), None, "moved away");
    let moved: Handover = serde_json::from_str(&std::fs::read_to_string(&to).unwrap()).unwrap();
    assert_eq!(moved, record);
    // Nothing left to move: `None`, no error.
    assert_eq!(
        orchestrator_turn::archive(s, &orchestrator_turn::handover_path(s), "handover").unwrap(),
        None
    );
    std::fs::write(orchestrator_turn::handover_path(s), "{not json").unwrap();
    assert_eq!(
        orchestrator_turn::read_handover(s),
        None,
        "corrupt reads none"
    );
    // Unreadable (a dir where the file should be): logged, none; the write fails loudly.
    std::fs::remove_file(orchestrator_turn::handover_path(s)).unwrap();
    std::fs::create_dir_all(orchestrator_turn::handover_path(s)).unwrap();
    assert_eq!(orchestrator_turn::read_handover(s), None, "unreadable");
    assert!(orchestrator_turn::write_handover(s, &record).is_err());
}

/// The task's files the bot archives at handover: one list, each under `orchestrator/`.
#[test]
fn the_task_files_are_the_handover_notebook_and_repos_files() {
    let s = std::path::Path::new("sess");
    let files = orchestrator_turn::task_files(s);
    let dir = s.join("orchestrator");
    assert_eq!(
        files,
        [
            (dir.join("handover.json"), "handover"),
            (dir.join("notebook.json"), "notebook"),
            (dir.join("repos.json"), "repos"),
        ]
    );
    assert_eq!(orchestrator_turn::notebook_path(s), files[1].0);
    assert_eq!(orchestrator_turn::repos_path(s), files[2].0);
    assert_eq!(orchestrator_turn::handover_path(s), files[0].0);
}

fn git(dir: &std::path::Path, args: &[&str]) -> bool {
    std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .is_ok_and(|o| o.status.success())
}

/// D2 (docs/designs/repo-branch-rules.md): the integration branch renamed after spawn resolves to
/// the live name; detached, main/master, a gone dir or no dir fall back to the recorded name.
#[test]
fn live_work_branch_follows_a_rename_and_falls_back_to_the_recorded_name() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    if !git(&repo, &["init", "-q", "-b", "main"]) {
        eprintln!("git not available: skipped");
        return;
    }
    for args in [
        &["config", "user.email", "t@example.com"][..],
        &["config", "user.name", "t"],
        &["commit", "-q", "--allow-empty", "-m", "base"],
        &["switch", "-q", "-c", "2026-12-07-101500"],
    ] {
        assert!(git(&repo, args), "git {args:?}");
    }
    let mut task = Task {
        work_dir: repo.to_string_lossy().into_owned(),
        work_branch: "2026-12-07-101500".into(),
        ..Default::default()
    };
    assert_eq!(
        orchestrator_turn::live_work_branch(&task),
        "2026-12-07-101500"
    );
    assert!(git(&repo, &["branch", "-m", "feature/login"]));
    assert_eq!(
        orchestrator_turn::live_work_branch(&task),
        "feature/login",
        "renamed"
    );
    task.work_branch = "feature/login".into();
    assert!(git(&repo, &["switch", "-q", "-c", "other"]));
    assert_eq!(
        orchestrator_turn::live_work_branch(&task),
        "feature/login",
        "switched while the recorded branch exists"
    );
    task.work_branch = "2026-12-07-101500".into();
    assert!(git(&repo, &["switch", "-q", "main"]));
    assert_eq!(
        orchestrator_turn::live_work_branch(&task),
        "2026-12-07-101500",
        "main"
    );
    assert!(git(&repo, &["switch", "-q", "--detach", "HEAD"]));
    assert_eq!(
        orchestrator_turn::live_work_branch(&task),
        "2026-12-07-101500",
        "detached"
    );
    task.work_dir = tmp.path().join("gone").to_string_lossy().into_owned();
    assert_eq!(
        orchestrator_turn::live_work_branch(&task),
        "2026-12-07-101500",
        "gone dir"
    );
    task.work_dir = String::new();
    assert_eq!(
        orchestrator_turn::live_work_branch(&task),
        "2026-12-07-101500",
        "no dir"
    );
}
