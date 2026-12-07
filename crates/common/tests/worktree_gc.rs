//! `common::worktree_gc`: the one safe worktree remove, live references and the orphan sweep
//! (docs/designs/worktree-lifecycle.md), on real temp git repos.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use common::orchestrator_turn::{self, Handover, Task};
use common::process::{GitOpts, git_text};
use common::worktree_gc::{
    CLEANUP_ENV, Outcome, live_refs, main_worktree, notebook_rows, sweep_orphans, try_remove,
    wt_root,
};

/// `CLEANUP_ENV` is process-wide: every test that reaches `try_remove` holds this lock.
static ENV: Mutex<()> = Mutex::new(());

fn lock() -> std::sync::MutexGuard<'static, ()> {
    ENV.lock().unwrap_or_else(|e| e.into_inner())
}

fn git(dir: &Path, args: &[&str]) -> String {
    let opts = GitOpts {
        scrub_env: true,
        ..Default::default()
    };
    git_text(dir, args, &opts).unwrap_or_else(|e| panic!("git {args:?} in {dir:?}: {e}"))
}

fn commit(dir: &Path, file: &str) {
    std::fs::write(dir.join(file), file).unwrap();
    git(dir, &["add", file]);
    git(
        dir,
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.com",
            "commit",
            "-q",
            "-m",
            file,
        ],
    );
}

/// `<tmp>/repo` on `main` with one commit.
fn repo(tmp: &Path) -> PathBuf {
    let main = tmp.join("repo");
    std::fs::create_dir_all(&main).unwrap();
    git(&main, &["init", "-q", "-b", "main"]);
    commit(&main, "a.txt");
    main
}

/// `<repo>-wt/<name>` on a new branch `<name>` from main's HEAD.
fn add(main: &Path, name: &str) -> PathBuf {
    let wt = wt_root(main).join(name);
    git(
        main,
        &[
            "worktree",
            "add",
            "-q",
            &wt.to_string_lossy(),
            "-b",
            name,
            "HEAD",
        ],
    );
    wt
}

/// Set a directory's mtime (std only: a dir handle needs backup semantics on Windows).
fn set_dir_mtime(dir: &Path, when: std::time::SystemTime) {
    #[cfg(windows)]
    let f = {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_WRITE_ATTRIBUTES + FILE_FLAG_BACKUP_SEMANTICS
        std::fs::OpenOptions::new()
            .access_mode(0x100)
            .custom_flags(0x0200_0000)
            .open(dir)
            .unwrap()
    };
    #[cfg(not(windows))]
    let f = std::fs::File::open(dir).unwrap();
    f.set_modified(when).unwrap();
}

fn has_branch(main: &Path, name: &str) -> bool {
    !git(main, &["branch", "--list", name]).is_empty()
}

fn none() -> BTreeSet<PathBuf> {
    BTreeSet::new()
}

#[test]
fn merged_clean_worktree_is_removed_with_its_branch() {
    let _g = lock();
    let tmp = tempfile::tempdir().unwrap();
    let main = repo(tmp.path());
    let wt = add(&main, "feat");
    commit(&wt, "b.txt");
    git(&main, &["merge", "-q", "--ff-only", "feat"]);
    assert_eq!(
        main_worktree(&wt).map(|p| std::fs::canonicalize(p).unwrap()),
        Some(std::fs::canonicalize(&main).unwrap())
    );
    assert_eq!(
        try_remove(&main, &wt, "feat", "main", &none(), None),
        Outcome::Removed
    );
    assert!(!wt.exists());
    assert!(!has_branch(&main, "feat"));
}

/// `main` ignores and lists `node_modules/` (one file in it); `wt` gets the link.
fn linked_deps(main: &Path, wt: &Path) {
    std::fs::write(main.join(".gitignore"), "node_modules/\n").unwrap();
    std::fs::write(main.join(".worktreeinclude"), "node_modules/\n").unwrap();
    std::fs::create_dir_all(main.join("node_modules/pkg")).unwrap();
    std::fs::write(main.join("node_modules/pkg/index.js"), "x").unwrap();
    assert_eq!(
        common::worktree_include::copy_includes(main, wt).unwrap(),
        ["node_modules/"]
    );
}

#[test]
fn linked_deps_are_unlinked_before_removal_and_main_keeps_them() {
    let _g = lock();
    let tmp = tempfile::tempdir().unwrap();
    let main = repo(tmp.path());
    let wt = add(&main, "deps");
    linked_deps(&main, &wt);
    assert_eq!(
        try_remove(&main, &wt, "deps", "main", &none(), None),
        Outcome::Removed
    );
    assert!(!wt.exists());
    assert!(main.join("node_modules/pkg/index.js").exists());
}

#[test]
fn an_unlink_failure_keeps_the_worktree() {
    let _g = lock();
    let tmp = tempfile::tempdir().unwrap();
    let main = repo(tmp.path());
    let wt = add(&main, "stuck");
    linked_deps(&main, &wt);
    // A read-only junction (Windows) or read-only parent (unix) refuses the unlink.
    let locked = if cfg!(windows) {
        wt.join("node_modules")
    } else {
        wt.clone()
    };
    let original = std::fs::symlink_metadata(&locked).unwrap().permissions();
    let mut ro = original.clone();
    ro.set_readonly(true);
    std::fs::set_permissions(&locked, ro).unwrap();
    let out = try_remove(&main, &wt, "stuck", "main", &none(), None);
    std::fs::set_permissions(&locked, original).unwrap();
    assert!(
        matches!(&out, Outcome::Kept(r) if r.starts_with("link not removed: ")),
        "{out:?}"
    );
    assert!(wt.exists() && has_branch(&main, "stuck"));
    assert!(main.join("node_modules/pkg/index.js").exists());
}

#[test]
fn child_merged_only_into_an_integration_branch_is_removed_with_its_branch() {
    let _g = lock();
    let tmp = tempfile::tempdir().unwrap();
    let main = repo(tmp.path());
    let integ = add(&main, "integ");
    let child = add(&main, "child");
    commit(&child, "b.txt");
    git(&integ, &["merge", "-q", "--ff-only", "child"]);
    assert_eq!(
        try_remove(&main, &child, "child", "integ", &none(), Some(&integ)),
        Outcome::Removed
    );
    assert!(!child.exists());
    assert!(!has_branch(&main, "child"));
}

#[test]
fn each_unsafe_case_is_kept_with_its_reason_and_nothing_removed() {
    let _g = lock();
    let tmp = tempfile::tempdir().unwrap();
    let main = repo(tmp.path());
    let kept = |wt: &Path, branch: &str, live: &BTreeSet<PathBuf>, own: Option<&Path>| {
        let out = try_remove(&main, wt, branch, "main", live, own);
        assert!(wt.exists(), "{wt:?} removed");
        out
    };
    let k = |s: &str| Outcome::Kept(s.into());

    let dirty = add(&main, "dirty");
    std::fs::write(dirty.join("a.txt"), "changed").unwrap();
    assert_eq!(kept(&dirty, "dirty", &none(), None), k("dirty"));

    let untracked = add(&main, "untracked");
    std::fs::create_dir_all(untracked.join("sub")).unwrap();
    std::fs::write(untracked.join("sub/new.txt"), "x").unwrap();
    assert_eq!(kept(&untracked, "untracked", &none(), None), k("dirty"));

    let unmerged = add(&main, "unmerged");
    commit(&unmerged, "c.txt");
    assert_eq!(
        kept(&unmerged, "unmerged", &none(), None),
        k("unmerged into main")
    );

    assert_eq!(kept(&main, "main", &none(), None), k("main worktree"));

    let on_main = add(&main, "x");
    git(&on_main, &["checkout", "-q", "--detach"]);
    git(&main, &["checkout", "-q", "-b", "trunk"]);
    git(&on_main, &["checkout", "-q", "main"]);
    assert_eq!(kept(&on_main, "main", &none(), None), k("main branch"));

    let own = add(&main, "own");
    assert_eq!(kept(&own, "own", &none(), Some(&own)), k("own tree"));

    let used = add(&main, "used");
    let live: BTreeSet<PathBuf> = [used.clone()].into();
    assert_eq!(kept(&used, "used", &live, None), k("in use"));

    let mismatch = add(&main, "mismatch");
    assert_eq!(
        kept(&mismatch, "other", &none(), None),
        k("branch mismatch")
    );

    let stray = tmp.path().join("stray");
    std::fs::create_dir_all(&stray).unwrap();
    assert_eq!(
        kept(&stray, "used", &none(), None),
        k("not a registered worktree")
    );

    let off = add(&main, "off");
    // SAFETY: every test touching the env holds `ENV`.
    unsafe { std::env::set_var(CLEANUP_ENV, "0") };
    let out = kept(&off, "off", &none(), None);
    unsafe { std::env::remove_var(CLEANUP_ENV) };
    assert_eq!(out, k("cleanup off"));

    for b in [
        "dirty",
        "untracked",
        "unmerged",
        "own",
        "used",
        "mismatch",
        "off",
    ] {
        assert!(has_branch(&main, b), "branch {b} deleted");
    }
}

fn session(root: &Path, name: &str, phase: &str, work_dir: &str, rows: serde_json::Value) {
    let s = root.join(name);
    std::fs::create_dir_all(s.join("orchestrator")).unwrap();
    let task = Task {
        phase: phase.into(),
        work_dir: work_dir.into(),
        ..Default::default()
    };
    orchestrator_turn::write(&s, &task).unwrap();
    std::fs::write(
        orchestrator_turn::notebook_path(&s),
        serde_json::json!({ "agents": rows }).to_string(),
    )
    .unwrap();
}

#[test]
fn live_refs_reads_open_tasks_and_open_rows_only() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    session(
        root,
        "a",
        "implementing",
        "/w/open",
        serde_json::json!([
            {"name": "c1", "cwd": "/w/child", "branch": "c1", "status": "working"},
            {"name": "c2", "cwd": "/w/closed", "branch": "c2", "status": "closed"},
        ]),
    );
    session(root, "b", "idle", "/w/idle", serde_json::json!([]));
    session(root, "c", "handover", "/w/handed", serde_json::json!([]));
    session(
        root,
        "d",
        "design",
        "/w/except",
        serde_json::json!([{"cwd": "/w/except-child", "status": "idle"}]),
    );
    std::fs::create_dir_all(root.join("plain")).unwrap();
    let got = live_refs(root, Some(&root.join("d")));
    let want: BTreeSet<PathBuf> = ["/w/open", "/w/child"].map(PathBuf::from).into();
    assert_eq!(got, want);
    assert_eq!(notebook_rows(&root.join("d"))[0].cwd, "/w/except-child");
    std::fs::write(orchestrator_turn::notebook_path(&root.join("d")), "{bad").unwrap();
    assert!(notebook_rows(&root.join("d")).is_empty());
    assert!(notebook_rows(&root.join("missing")).is_empty());
}

fn agent(session: &Path, name: &str, json: &str) {
    let dir = session.join("agents").join(name);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("agent.json"), json).unwrap();
}

#[test]
fn agent_cwd_in_a_plain_session_is_live_and_the_sweep_keeps_it() {
    let _g = lock();
    let tmp = tempfile::tempdir().unwrap();
    let main = repo(tmp.path());
    let wt = add(&main, "kid");
    let root = tmp.path().join("sessions");
    let plain = root.join("plain");
    agent(&plain, "x", &serde_json::json!({ "cwd": wt }).to_string());
    agent(&plain, "blank", r#"{"cwd": "  "}"#);
    agent(&plain, "bad", "{bad");
    std::fs::create_dir_all(plain.join("agents").join("nofile")).unwrap();
    agent(&root.join("skip"), "y", r#"{"cwd": "/w/skipped"}"#);
    let live = live_refs(&root, Some(&root.join("skip")));
    assert_eq!(live, [wt.clone()].into());
    std::thread::sleep(Duration::from_millis(1100));
    let swept = sweep_orphans(&main, "main", &live, None, Duration::from_secs(1));
    assert!(swept.removed.is_empty(), "{swept:?}");
    assert_eq!(swept.kept, [(wt.clone(), "kid".into(), "in use".into())]);
    assert!(wt.exists());
}

#[test]
fn agent_cwd_with_a_closed_notebook_row_is_not_live() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    session(
        root,
        "o",
        "idle",
        "",
        serde_json::json!([
            {"name": "x", "cwd": "", "status": "closed"},
            {"name": "y", "cwd": "/w/y", "status": "working"},
        ]),
    );
    agent(&root.join("o"), "x", r#"{"cwd": "/w/x"}"#);
    agent(&root.join("o"), "z", r#"{"cwd": "/w/z"}"#);
    let want: BTreeSet<PathBuf> = ["/w/y", "/w/z"].map(PathBuf::from).into();
    assert_eq!(live_refs(root, None), want);
}

#[test]
fn sweep_removes_old_merged_orphans_skips_young_and_keeps_unmerged() {
    let _g = lock();
    let tmp = tempfile::tempdir().unwrap();
    let main = repo(tmp.path());
    let old = add(&main, "old");
    let unmerged = add(&main, "work");
    commit(&unmerged, "c.txt");
    let outside = tmp.path().join("elsewhere");
    git(
        &main,
        &[
            "worktree",
            "add",
            "-q",
            &outside.to_string_lossy(),
            "-b",
            "out",
            "HEAD",
        ],
    );
    let detached = add(&main, "det");
    git(&detached, &["checkout", "-q", "--detach"]);
    let young = add(&main, "young");
    // Explicit mtimes: no wall-clock gap between the sweep's age reads matters.
    let hour_ago = std::time::SystemTime::now() - Duration::from_secs(3600);
    for dir in [&old, &unmerged, &outside, &detached] {
        set_dir_mtime(dir, hour_ago);
    }
    set_dir_mtime(
        &young,
        std::time::SystemTime::now() + Duration::from_secs(3600),
    );
    let swept = sweep_orphans(&main, "main", &none(), None, Duration::from_secs(600));
    assert_eq!(swept.removed.len(), 1, "{swept:?}");
    assert_eq!(swept.removed[0].1, "old");
    assert!(!old.exists() && !has_branch(&main, "old"));
    let mut kept: Vec<(&str, &str)> = swept
        .kept
        .iter()
        .map(|(_, b, r)| (b.as_str(), r.as_str()))
        .collect();
    kept.sort();
    assert_eq!(kept, [("", "detached"), ("work", "unmerged into main")]);
    assert!(young.exists() && unmerged.exists() && outside.exists() && detached.exists());
}

#[test]
fn handover_leftovers_round_trip_and_an_older_file_still_parses() {
    let tmp = tempfile::tempdir().unwrap();
    let s = tmp.path();
    let h = Handover {
        title: "t".into(),
        leftovers: vec!["/w/x feat: dirty".into()],
        ..Default::default()
    };
    orchestrator_turn::write_handover(s, &h).unwrap();
    assert_eq!(orchestrator_turn::read_handover(s), Some(h));
    std::fs::write(
        orchestrator_turn::handover_path(s),
        r#"{"title": "old", "main": "merged"}"#,
    )
    .unwrap();
    let old = orchestrator_turn::read_handover(s).unwrap();
    assert_eq!((old.title.as_str(), old.leftovers.len()), ("old", 0));
}
