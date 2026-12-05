//! Owner emails store (design owner-emails D1) and the rule check reading it.

use std::path::Path;

use std::sync::Arc;

use bot::owner_emails::{Asked, load, needs_ask, save};
use twilight_model::id::Id;

use crate::fake::{self, Fake};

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

fn repo_with(emails: &[String]) -> tempfile::TempDir {
    let repo = tempfile::tempdir().unwrap();
    git(repo.path(), &["init", "-q"]);
    for e in emails {
        git(
            repo.path(),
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
    repo
}

fn store(dir: &Path) -> Arc<bot::session::SessionStore> {
    let conn = common::store::open(&dir.join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    Arc::new(bot::session::SessionStore::new(dir, "claude", conn))
}

fn select_defaults(m: &bot::out::Message) -> Vec<(String, bool)> {
    let v = serde_json::to_value(&m.components).unwrap();
    v[0]["components"][0]["options"]
        .as_array()
        .unwrap()
        .iter()
        .map(|o| {
            (
                o["value"].as_str().unwrap().to_owned(),
                o["default"] == true,
            )
        })
        .collect()
}

#[test]
fn card_has_one_option_per_author_with_stored_defaults() {
    let m = bot::owner_emails::card("r", &v(&["a@x.com", "b@x.com"]), &v(&["b@x.com"]));
    assert_eq!(
        select_defaults(&m),
        vec![("a@x.com".to_owned(), false), ("b@x.com".to_owned(), true)]
    );
}

#[tokio::test]
async fn ask_posts_once_then_not_and_force_reposts() {
    let repo = repo_with(&v(&["a@x.com", "b@x.com"]));
    let r = repo.path().to_string_lossy().into_owned();
    let tmp = tempfile::tempdir().unwrap();
    let sessions = store(tmp.path());
    let fake = Fake::new();
    let out = fake::out(&fake);
    let ch = Id::new(7);
    assert_eq!(
        bot::owner_emails::ask(&sessions, &out, ch, &r, false).await,
        Asked::Posted
    );
    assert_eq!(fake.lock().sent.len(), 1);
    sessions
        .with_db(|c| save(c, &r, &v(&["a@x.com"]), &v(&["a@x.com", "b@x.com"])))
        .unwrap();
    assert_eq!(
        bot::owner_emails::ask(&sessions, &out, ch, &r, false).await,
        Asked::NotNeeded
    );
    assert_eq!(fake.lock().sent.len(), 1, "needs_ask false = no card");
    // `!emails`: posted again, stored one ticked.
    assert_eq!(
        bot::owner_emails::ask(&sessions, &out, ch, &r, true).await,
        Asked::Posted
    );
    let s = fake.lock();
    assert_eq!(s.sent.len(), 2);
    let comps = serde_json::to_value(&s.sent[1].1.components).unwrap();
    assert!(
        comps
            .to_string()
            .contains(&bot::owner_emails::custom_id(&r))
    );
}

#[tokio::test]
async fn more_than_25_authors_get_no_card_even_forced() {
    let many: Vec<String> = (0..26).map(|i| format!("a{i}@x.com")).collect();
    let repo = repo_with(&many);
    let tmp = tempfile::tempdir().unwrap();
    let sessions = store(tmp.path());
    let fake = Fake::new();
    let out = fake::out(&fake);
    let r = repo.path().to_string_lossy().into_owned();
    assert_eq!(
        bot::owner_emails::ask(&sessions, &out, Id::new(7), &r, true).await,
        Asked::TooMany(26)
    );
    assert!(fake.lock().sent.is_empty());
}

#[test]
fn click_saves_and_confirmation_reads_the_stored_set() {
    let (_d, conn) = db();
    let authors = v(&["a@x.com", "b@x.com"]);
    let id = bot::owner_emails::custom_id("r");
    // A pick outside the author list is dropped; the confirmation shows what `load` returns.
    let m = bot::owner_emails::click(&conn, "r", &authors, &id, &v(&["b@x.com", "evil@x.com"]))
        .unwrap();
    assert_eq!(load(&conn, "r"), v(&["b@x.com"]));
    let text = m.embeds[0].description.clone().unwrap();
    assert!(
        text.contains("b@x.com") && !text.contains("a@x.com") && !text.contains("evil"),
        "{text}"
    );
    assert!(bot::owner_emails::click(&conn, "other", &authors, &id, &[]).is_none());
    assert!(!needs_ask(&conn, "r", &authors), "answered");
}

#[test]
fn prompt_line_only_for_a_non_empty_set() {
    assert_eq!(bot::owner_emails::prompt_line(&[]), None);
    assert_eq!(
        bot::owner_emails::prompt_line(&v(&["a@x.com", "b@x.com"])).unwrap(),
        "[Owner emails for this repo: a@x.com, b@x.com. Commits by these count as one contributor.]"
    );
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
