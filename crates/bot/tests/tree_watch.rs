//! Tree watch repo snapshots
//! at turn end, change detection at the next turn start, the prompt block, and the snapshot row
//! in the bot database.

use std::path::Path;
use std::process::Command;

use bot::session::SessionStore;
use bot::tree_watch::{
    self as tw, MAX_LISTED_FILES, Snapshot, changed_paths, external_change_block, take_snapshot,
};
use sha1_smol::Sha1;
use tempfile::TempDir;

fn git(repo: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(args)
        .current_dir(repo)
        .output()
        .expect("git runs");
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// A real git repo with one committed file: tracked.txt = "v1\n".
fn repo() -> (TempDir, std::path::PathBuf) {
    let tmp = TempDir::new().expect("tempdir");
    let r = tmp.path().join("repo");
    std::fs::create_dir(&r).unwrap();
    git(&r, &["init", "-q"]);
    git(&r, &["config", "user.email", "test@example.com"]);
    git(&r, &["config", "user.name", "Test"]);
    git(&r, &["config", "core.autocrlf", "false"]);
    std::fs::write(r.join("tracked.txt"), b"v1\n").unwrap();
    git(&r, &["add", "."]);
    git(&r, &["commit", "-qm", "init"]);
    (tmp, r)
}

fn sha1(bytes: &[u8]) -> String {
    Sha1::from(bytes).digest().to_string()
}

fn store(dir: &Path) -> SessionStore {
    let db = common::store::open(&dir.join("bot.db"), &[bot::MIGRATIONS]).expect("open bot.db");
    SessionStore::new(dir, "anvil", db)
}

fn strs(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

// ── take_snapshot ──

#[test]
fn snapshot_none_outside_git() {
    let tmp = TempDir::new().unwrap();
    assert_eq!(take_snapshot(Path::new("")), None);
    assert_eq!(take_snapshot(&tmp.path().join("nope")), None);
    let plain = tmp.path().join("plain");
    std::fs::create_dir(&plain).unwrap();
    assert_eq!(take_snapshot(&plain), None);
}

#[test]
fn snapshot_lists_modified_and_untracked() {
    let (_tmp, r) = repo();
    std::fs::write(r.join("tracked.txt"), b"v2\n").unwrap();
    std::fs::write(r.join("untracked.txt"), b"brand new\n").unwrap();
    let snap = take_snapshot(&r).expect("snapshot");
    assert_eq!(snap.head, git(&r, &["rev-parse", "HEAD"]).trim());
    assert_eq!(
        snap.files,
        [
            ("tracked.txt".to_string(), sha1(b"v2\n")),
            ("untracked.txt".to_string(), sha1(b"brand new\n")),
        ]
        .into()
    );
}

#[test]
fn deleted_file_hashes_as_deleted() {
    let (_tmp, r) = repo();
    std::fs::remove_file(r.join("tracked.txt")).unwrap();
    let snap = take_snapshot(&r).expect("snapshot");
    assert_eq!(
        snap.files.get("tracked.txt").map(String::as_str),
        Some("deleted")
    );
}

#[test]
fn rename_line_takes_new_path() {
    let (_tmp, r) = repo();
    git(&r, &["mv", "tracked.txt", "renamed.txt"]);
    let snap = take_snapshot(&r).expect("snapshot");
    assert_eq!(
        snap.files,
        [("renamed.txt".to_string(), sha1(b"v1\n"))].into()
    );
}

// ── changed_paths ──

#[test]
fn no_change_no_paths() {
    let (_tmp, r) = repo();
    let before = take_snapshot(&r);
    let after = take_snapshot(&r);
    assert!(before.is_some());
    assert_eq!(
        changed_paths(before.as_ref(), after.as_ref(), &r),
        Vec::<String>::new()
    );
}

#[test]
fn identical_rewrite_ignored() {
    let (_tmp, r) = repo();
    let before = take_snapshot(&r);
    std::fs::write(r.join("tracked.txt"), b"v1\n").unwrap();
    let after = take_snapshot(&r);
    assert_eq!(
        changed_paths(before.as_ref(), after.as_ref(), &r),
        Vec::<String>::new()
    );
}

#[test]
fn edit_between_snapshots_reported() {
    let (_tmp, r) = repo();
    let before = take_snapshot(&r);
    std::fs::write(r.join("tracked.txt"), b"v2\n").unwrap();
    let after = take_snapshot(&r);
    assert_eq!(
        changed_paths(before.as_ref(), after.as_ref(), &r),
        ["tracked.txt"]
    );
}

#[test]
fn new_commit_reported() {
    let (_tmp, r) = repo();
    let before = take_snapshot(&r).unwrap();
    std::fs::write(r.join("committed.txt"), b"committed\n").unwrap();
    std::fs::write(r.join("tracked.txt"), b"v2\n").unwrap();
    git(&r, &["add", "."]);
    git(&r, &["commit", "-qm", "second"]);
    let after = take_snapshot(&r).unwrap();
    assert_ne!(after.head, before.head);
    assert_eq!(
        changed_paths(Some(&before), Some(&after), &r),
        ["committed.txt", "tracked.txt"]
    );
}

#[test]
fn changed_paths_none_args() {
    let (_tmp, r) = repo();
    let snap = take_snapshot(&r);
    assert!(changed_paths(None, snap.as_ref(), &r).is_empty());
    assert!(changed_paths(snap.as_ref(), None, &r).is_empty());
}

// ── external_change_block ──

#[test]
fn block_empty_and_capped() {
    assert_eq!(external_change_block(&[], MAX_LISTED_FILES), "");
    let paths: Vec<String> = (0..25).map(|i| format!("dir/f{i:02}.py")).collect();
    let block = external_change_block(&paths, MAX_LISTED_FILES);
    let lines: Vec<&str> = block.lines().collect();
    assert_eq!(
        lines[0],
        "[Changed outside this thread since your last turn]"
    );
    assert_eq!(
        lines[1],
        "These files were changed by the owner or another agent after your previous reply. \
         Treat the current on-disk content as intended: re-read before editing and do not \
         revert these changes."
    );
    let listed: Vec<String> = paths[..20].iter().map(|p| format!("- {p}")).collect();
    assert_eq!(lines[2..22], listed[..]);
    assert_eq!(lines[22], "- ... and 5 more");
    assert_eq!(lines.len(), 23);

    let small = external_change_block(&paths, 2);
    let small: Vec<&str> = small.lines().collect();
    assert_eq!(small[2..4], ["- dir/f00.py", "- dir/f01.py"]);
    assert_eq!(small[4], "- ... and 23 more");

    assert!(!external_change_block(&paths[..20], MAX_LISTED_FILES).contains("..."));
}

// ── the snapshot row (SQLite; was tree_snapshot.json) ──

#[test]
fn save_load_roundtrip_and_bad_rows() {
    let tmp = TempDir::new().unwrap();
    let sessions = store(tmp.path());
    assert_eq!(sessions.load_tree_snapshot(7), None);
    let snap = Snapshot {
        head: "abc123".into(),
        files: [("a.txt".to_string(), sha1(b"x"))].into(),
    };
    sessions.save_tree_snapshot(7, &snap);
    assert_eq!(sessions.load_tree_snapshot(7), Some(snap.clone()));
    assert_eq!(sessions.load_tree_snapshot(8), None, "keyed by thread");
    // A second save replaces the row.
    let next = Snapshot {
        head: "def456".into(),
        files: Default::default(),
    };
    sessions.save_tree_snapshot(7, &next);
    assert_eq!(sessions.load_tree_snapshot(7), Some(next));

    // Corrupt or wrong-shaped `files` JSON reads as no snapshot.
    let db = rusqlite::Connection::open(tmp.path().join("bot.db")).unwrap();
    for bad in ["not json {{", "[\"a\"]", "{\"a.txt\": 1}"] {
        db.execute(
            "UPDATE tree_snapshot SET files = ?1 WHERE channel_id = 7",
            [bad],
        )
        .unwrap();
        assert_eq!(tw::load(&db, 7), None, "{bad}");
    }
}

// ── turn-flow wrappers ──

#[test]
fn inject_noop_without_snapshot() {
    let (_tmp, r) = repo();
    std::fs::write(r.join("tracked.txt"), b"v2\n").unwrap();
    assert_eq!(
        tw::inject_external_changes("hello", r.to_str(), None),
        "hello"
    );
}

#[test]
fn inject_noop_on_missing_paths() {
    let (tmp, r) = repo();
    let saved = take_snapshot(&r);
    assert_eq!(
        tw::inject_external_changes("hello", None, saved.as_ref()),
        "hello"
    );
    let gone = tmp.path().join("gone");
    assert_eq!(
        tw::inject_external_changes("hello", gone.to_str(), saved.as_ref()),
        "hello"
    );
    assert_eq!(tw::turn_end_snapshot(None), None);
    assert_eq!(tw::turn_end_snapshot(gone.to_str()), None);
}

#[test]
fn record_then_external_edit_injects_block() {
    let (tmp, r) = repo();
    let sessions = store(tmp.path());
    sessions.record_turn_end(7, r.to_str());
    std::fs::write(r.join("tracked.txt"), b"edited outside\n").unwrap();
    let out = sessions.inject_external_changes(7, "hello", r.to_str());
    assert_eq!(
        out,
        format!(
            "hello\n\n{}",
            external_change_block(&strs(&["tracked.txt"]), MAX_LISTED_FILES)
        )
    );
    assert!(out.contains("- tracked.txt"));
}

#[test]
fn record_then_no_change_no_block() {
    let (tmp, r) = repo();
    let sessions = store(tmp.path());
    sessions.record_turn_end(7, r.to_str());
    assert_eq!(
        sessions.inject_external_changes(7, "hello", r.to_str()),
        "hello"
    );
}

#[test]
fn record_outside_git_writes_no_row() {
    let tmp = TempDir::new().unwrap();
    let sessions = store(tmp.path());
    sessions.record_turn_end(7, tmp.path().to_str());
    assert_eq!(sessions.load_tree_snapshot(7), None);
}
