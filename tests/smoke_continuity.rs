//! Live smoke: the carry-over "Open work" section reads a repo's todo page for real. This repo
//! keeps its list in the root `TODO.md` (owner, 2026-11-04), so this runs `build_carryover` against
//! THIS repo's real `TODO.md` and a real SQLite store, then against a temp repo whose
//! `docs/todo.md` must lose to its root `TODO.md`.
//! Run: `cargo test --test all smoke_continuity:: -- --ignored --nocapture`.

use std::path::Path;

use common::repo_identity::Resolver;
use common::store;
use memory::continuity::{
    BriefRequest, PendingJob, ThreadState, TurnEntry, build_carryover, record_turn,
};

type FakeGit = fn(&str, &[&str]) -> Option<String>;

fn no_git(_: &str, _: &[&str]) -> Option<String> {
    None
}

fn open(dir: &Path) -> rusqlite::Connection {
    store::open(&dir.join("t.db"), &[memory::MIGRATIONS]).unwrap()
}

#[test]
#[ignore = "live: reads this repo's real TODO.md through a real SQLite store"]
fn carryover_open_work_reads_the_real_todo_page() {
    let repo = env!("CARGO_MANIFEST_DIR");
    let ids: Resolver<FakeGit> = Resolver::new(no_git as FakeGit);
    let key = ids.resolve(repo).repo_key;
    let dir = tempfile::tempdir().unwrap();
    let mut conn = open(dir.path());
    let entry = TurnEntry {
        job_id: "s1".to_owned(),
        channel_id: Some(1),
        status: "done".to_owned(),
        ts: Some(1_700_000_000),
        backend: Some("anvil".to_owned()),
        prompt: "soak the release".to_owned(),
        result: "ok".to_owned(),
        repo: Some(repo.to_owned()),
        ..TurnEntry::default()
    };
    record_turn(&mut conn, &ids, &entry, &ThreadState::default());
    let req = BriefRequest {
        repo_key: &key,
        repo_path: Some(repo),
        current_channel_id: Some(2),
        max_chars: 4000,
        muted_at: None,
        unfinished: &[] as &[PendingJob],
    };
    let brief = build_carryover(&conn, &ids, &req).expect("a brief for this repo");
    println!("{brief}");
    assert!(
        brief.contains("Open work (unticked in the repo's todo page):"),
        "{brief}"
    );
    assert!(brief.contains("M9.14"), "{brief}");

    // A root `TODO.md` still wins; the docs page is only the fallback.
    let tmp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(tmp.path().join("docs")).unwrap();
    std::fs::write(tmp.path().join("TODO.md"), "- [ ] root-page item\n").unwrap();
    std::fs::write(tmp.path().join("docs/todo.md"), "- [ ] docs-page item\n").unwrap();
    let other = BriefRequest {
        repo_path: tmp.path().to_str(),
        ..req
    };
    let brief = build_carryover(&conn, &ids, &other).expect("a brief for the temp repo");
    assert!(brief.contains("- root-page item"), "{brief}");
    assert!(!brief.contains("docs-page item"), "{brief}");
}
