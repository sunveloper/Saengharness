//! Job-diff caller findings (diff-scan cases plus the hunk parser of the
//! sloppy-guard tests).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use common::codegraph::Settings;
use common::codegraph::diff::{
    Baseline, caller_findings, capture_baseline, iter_added_lines, scan_job_diff,
};

fn git(repo: &Path, args: &[&str]) -> bool {
    Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .output()
        .is_ok_and(|o| o.status.success())
}

/// A real git repo, or None when git is not installed (the test then passes vacuously).
fn git_repo() -> Option<(tempfile::TempDir, PathBuf)> {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("gitrepo");
    fs::create_dir_all(&root).unwrap();
    if !git(&root, &["init", "-q"]) {
        eprintln!("git not available: skipped");
        return None;
    }
    git(&root, &["config", "user.email", "t@example.com"]);
    git(&root, &["config", "user.name", "t"]);
    git(&root, &["config", "core.autocrlf", "false"]);
    Some((dir, root))
}

fn write(root: &Path, rel: &str, body: &str) {
    fs::write(root.join(rel), body).unwrap();
}

fn commit_base(root: &Path, lib: &str, user: &str) {
    write(root, "lib.py", lib);
    write(root, "user.py", user);
    assert!(git(root, &["add", "-A"]));
    assert!(git(root, &["commit", "-qm", "base"]));
}

const USER: &str = "from lib import target\n\ndef call_it():\n    return target(1)\n";

#[test]
fn scan_job_diff_reports_signature_break() {
    let Some((_dir, root)) = git_repo() else {
        return;
    };
    commit_base(&root, "def target(a):\n    pass\n", USER);
    let baseline = capture_baseline(&root);
    write(&root, "lib.py", "def target(a, b):\n    pass\n");
    let findings = scan_job_diff(&root, &baseline, &Settings::default());
    assert!(
        findings
            .iter()
            .any(|f| f.contains("callers not updated") && f.contains("user.py")),
        "{findings:?}"
    );
}

#[test]
fn scan_job_diff_reports_a_committed_signature_break() {
    let Some((_dir, root)) = git_repo() else {
        return;
    };
    commit_base(&root, "def target(a):\n    pass\n", USER);
    let baseline = capture_baseline(&root);
    write(&root, "lib.py", "def target(a, b):\n    pass\n");
    assert!(git(&root, &["commit", "-qam", "job"]));
    let findings = scan_job_diff(&root, &baseline, &Settings::default());
    assert!(
        findings.iter().any(|f| f.contains("user.py")),
        "{findings:?}"
    );
}

#[test]
fn scan_job_diff_quiet_on_a_clean_body_edit() {
    let Some((_dir, root)) = git_repo() else {
        return;
    };
    commit_base(&root, "def target(a):\n    return 1\n", USER);
    let baseline = capture_baseline(&root);
    write(&root, "lib.py", "def target(a):\n    return 2\n");
    assert_eq!(
        scan_job_diff(&root, &baseline, &Settings::default()),
        Vec::<String>::new()
    );
}

#[test]
fn scan_job_diff_disabled_skips_graph() {
    let Some((_dir, root)) = git_repo() else {
        return;
    };
    commit_base(
        &root,
        "def target(a):\n    pass\n",
        "def c():\n    return target(1)\n",
    );
    let baseline = capture_baseline(&root);
    write(&root, "lib.py", "def target(a, b):\n    pass\n");
    let off = Settings {
        enabled: false,
        ..Settings::default()
    };
    assert!(scan_job_diff(&root, &baseline, &off).is_empty());
}

#[test]
fn caller_findings_needs_a_commit() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("nogit");
    fs::create_dir_all(root.join(".git")).unwrap();
    write(&root, "a.py", "def a(x):\n    pass\n");
    assert!(caller_findings(&root, &Baseline::default(), &Settings::default()).is_empty());
}

#[test]
fn iter_added_lines_tracks_hunk_line_numbers() {
    let diff = "diff --git a/x.py b/x.py\nindex 1..2 100644\n--- a/x.py\n+++ b/x.py\n\
                @@ -1,3 +1,4 @@\n keep\n-old\n+new one\n+new two\n keep\n@@ -10 +11,2 @@\n+tail\n";
    assert_eq!(
        iter_added_lines(diff),
        vec![
            ("x.py".to_string(), 2, "new one".to_string()),
            ("x.py".to_string(), 3, "new two".to_string()),
            ("x.py".to_string(), 11, "tail".to_string()),
        ]
    );
}
