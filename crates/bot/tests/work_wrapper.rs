//! docs/designs/work-wrapper-commit.md: the ledger reader, the porcelain intersection and the git
//! helpers that commit and push only the card's wrapper files.

use bot::work::{git, wrapper};
use std::path::Path;
use std::process::Command;

fn sh(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

fn line(root: &str, path: &str, stamp: u64) -> String {
    format!("{{\"root\":\"{root}\",\"path\":\"{path}\",\"agent\":\"main\",\"stamp\":{stamp}}}")
}

#[test]
fn ledger_paths_filters_root_and_stamp_and_dedups() {
    let text = [
        line("C:/1/CPP", "docs/a.md", 10),
        line("c:\\\\1\\\\cpp\\\\", "docs/b.md", 20),
        line("C:/1/CPP", "docs/old.md", 5),
        line("C:/1/CPP/Cost Production", "src/x.rs", 30),
        line("C:/1/CPP", "docs/a.md", 40),
        "{torn".to_owned(),
    ]
    .join("\n");
    assert_eq!(
        wrapper::ledger_paths(&text, "C:/1/CPP", 10),
        vec!["docs/a.md", "docs/b.md"]
    );
}

#[test]
fn porcelain_paths_reads_rename_quotes_and_drops_nested_repo_dirs() {
    let status = " M docs/a.md\n?? _PBI/new.md\nR  old.md -> new.md\n?? \"sp ace.md\"\n?? Cost Production/\n";
    assert_eq!(
        wrapper::porcelain_paths(status),
        vec!["docs/a.md", "_PBI/new.md", "new.md", "sp ace.md"]
    );
}

#[test]
fn split_changed_keeps_only_ledger_files_as_ours() {
    let ledger = vec!["a.md".to_owned(), "gone.md".to_owned()];
    let changed = vec!["a.md".to_owned(), "b.md".to_owned()];
    let (ours, foreign) = wrapper::split_changed(&ledger, &changed);
    assert_eq!((ours, foreign), (vec!["a.md".into()], vec!["b.md".into()]));
}

#[test]
fn wrapper_files_reads_the_session_ledger_and_a_missing_one_means_all_foreign() {
    let dir = tempfile::tempdir().unwrap();
    let (ours, foreign) = wrapper::wrapper_files(dir.path(), "C:/w", 0, " M a.md\n");
    assert!(ours.is_empty() && foreign == ["a.md"]);
    std::fs::write(
        dir.path().join("write_ledger.jsonl"),
        line("C:/w", "a.md", 7),
    )
    .unwrap();
    let (ours, foreign) = wrapper::wrapper_files(dir.path(), "c:/W", 5, " M a.md\n M b.md\n");
    assert_eq!((ours, foreign), (vec!["a.md".into()], vec!["b.md".into()]));
}

#[test]
fn commit_paths_commits_only_the_listed_files_and_push_current_reaches_the_remote() {
    let tmp = tempfile::tempdir().unwrap();
    let origin = tmp.path().join("o.git");
    let w = tmp.path().join("w");
    sh(
        tmp.path(),
        &["init", "--bare", "-b", "main", origin.to_str().unwrap()],
    );
    sh(
        tmp.path(),
        &["clone", "-q", origin.to_str().unwrap(), w.to_str().unwrap()],
    );
    for (k, v) in [("user.email", "t@example.com"), ("user.name", "t")] {
        sh(&w, &["config", k, v]);
    }
    std::fs::write(w.join("a.md"), "1\n").unwrap();
    sh(&w, &["checkout", "-q", "-b", "main"]);
    sh(&w, &["add", "a.md"]);
    sh(&w, &["commit", "-q", "-m", "init"]);
    sh(&w, &["push", "-q", "-u", "origin", "main"]);
    std::fs::write(w.join("a.md"), "2\n").unwrap();
    std::fs::write(w.join("mine.md"), "m\n").unwrap();
    std::fs::write(w.join("other.md"), "o\n").unwrap();
    let dir = w.to_str().unwrap();
    git::pull_rebase(dir).unwrap();
    let sha = git::commit_paths(
        dir,
        &["a.md".into(), "mine.md".into()],
        "docs(WI-1): t",
        "#1",
    )
    .unwrap();
    git::push_current(dir).unwrap();
    assert_eq!(sha, sh(&origin, &["rev-parse", "--short", "main"]));
    let files = sh(&origin, &["show", "--name-only", "--format=", "main"]);
    assert_eq!(files.lines().collect::<Vec<_>>(), ["a.md", "mine.md"]);
    assert_eq!(git::status_porcelain(dir).unwrap(), "?? other.md");
}
