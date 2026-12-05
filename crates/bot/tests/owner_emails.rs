//! Owner emails store (design owner-emails D1) and the rule check reading it.

use std::path::Path;

use bot::owner_emails::{load, needs_ask, save};

fn db() -> (tempfile::TempDir, rusqlite::Connection) {
    let dir = tempfile::tempdir().unwrap();
    let conn = common::store::open(&dir.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    (dir, conn)
}

fn v(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

#[test]
fn save_then_load_lowercases_and_replaces() {
    let (_d, conn) = db();
    assert!(load(&conn, "C:/r").is_empty());
    save(
        &conn,
        "C:/r",
        &v(&["A@X.com", "b@x.com"]),
        &v(&["a@x.com", "b@x.com"]),
    )
    .unwrap();
    assert_eq!(load(&conn, "C:/r"), v(&["a@x.com", "b@x.com"]));
    save(&conn, "C:/r", &v(&["b@x.com"]), &v(&["a@x.com", "b@x.com"])).unwrap();
    assert_eq!(load(&conn, "C:/r"), v(&["b@x.com"]));
    assert!(load(&conn, "C:/other").is_empty());
}

#[test]
fn needs_ask_rules() {
    let (_d, conn) = db();
    let two = v(&["a@x.com", "b@x.com"]);
    assert!(!needs_ask(&conn, "r", &v(&["a@x.com"])), "one author");
    assert!(needs_ask(&conn, "r", &two), "no answer yet");
    save(&conn, "r", &[], &two).unwrap(); // answered "none are mine" still counts as answered
    assert!(!needs_ask(&conn, "r", &two), "answered");
    assert!(
        needs_ask(&conn, "r", &v(&["a@x.com", "b@x.com", "C@x.com"])),
        "new author after the answer"
    );
}

#[test]
fn more_than_25_authors_never_ask() {
    let (_d, conn) = db();
    let many: Vec<String> = (0..26).map(|i| format!("a{i}@x.com")).collect();
    assert!(!needs_ask(&conn, "r", &many));
}

fn git(dir: &Path, args: &[&str]) {
    let ok = std::process::Command::new("git")
        .args(["-c", "user.name=t", "-c", "commit.gpgsign=false"])
        .args(args)
        .current_dir(dir)
        .status()
        .unwrap()
        .success();
    assert!(ok, "git {args:?}");
}

#[test]
fn rule_check_r4_uses_the_owner_set() {
    let repo = tempfile::tempdir().unwrap();
    let p = repo.path();
    git(p, &["init", "-q"]);
    git(
        p,
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/sunveloper/demo.git",
        ],
    );
    for e in ["a@x.com", "b@x.com"] {
        git(
            p,
            &[
                "-c",
                &format!("user.email={e}"),
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "x",
            ],
        );
    }
    let base = bot::rule_check::Baseline::capture(p);
    git(
        p,
        &[
            "-c",
            "user.email=a@x.com",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "new",
        ],
    );
    let run = |owner: Vec<String>| {
        let mut b = base.clone();
        b.owner_emails = owner;
        bot::rule_check::check_turn(&bot::rule_check::Turn {
            reply: "",
            owner_prompt: "fix",
            allow_suite: false,
            repo: Some(p),
            baseline: Some(&b),
            trace: None,
            trailer: "",
        })
    };
    // A commit this turn, not asked for: R4 unless both authors are the owner's.
    assert!(
        run(v(&["a@x.com", "b@x.com"]))
            .iter()
            .all(|f| f.rule != "R4")
    );
    assert!(run(vec![]).iter().any(|f| f.rule == "R4"));
}
