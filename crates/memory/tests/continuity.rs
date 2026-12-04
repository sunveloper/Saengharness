//! `memory::continuity`: session registry, carry-over brief, the `record_repo` cases and the store
//! semantics on SQLite tables.

use std::collections::BTreeMap;
use std::path::Path;

use common::repo_identity::Resolver;
use common::store::{self, Migrations};
use memory::continuity::{
    self, BriefRequest, CarryoverSettings, HEADER, PendingJob, TURN_TEXT_MAX, ThreadState,
    TurnEntry, build_carryover, get_repo, get_session, get_turn, maybe_build_carryover,
    record_repo, record_turn, sessions_for_repo, signature, turns_for_repo,
};
use rusqlite::Connection;

const REPO_KEY: &str = "git:github.com/acme/app";
const REPO: &str = "C:\\src\\app";

type FakeGit = fn(&str, &[&str]) -> Option<String>;

fn acme_git(_: &str, args: &[&str]) -> Option<String> {
    (args[0] == "remote").then(|| "git@github.com:acme/app.git".to_owned())
}

fn no_git(_: &str, _: &[&str]) -> Option<String> {
    None
}

fn ids() -> Resolver<FakeGit> {
    Resolver::new(acme_git as FakeGit)
}

fn open(dir: &Path) -> Connection {
    const STEPS: &[&str] = &[continuity::SCHEMA];
    store::open(
        &dir.join("t.db"),
        &[Migrations {
            crate_name: "memory",
            steps: STEPS,
        }],
    )
    .unwrap()
}

fn entry(job_id: &str, channel: u64, status: &str, ts: i64) -> TurnEntry {
    TurnEntry {
        job_id: job_id.to_owned(),
        channel_id: Some(channel),
        status: status.to_owned(),
        ts: Some(ts),
        backend: Some("claude".to_owned()),
        prompt: "add a test".to_owned(),
        result: "done".to_owned(),
        repo: Some(REPO.to_owned()),
        user: Some(7),
        ..TurnEntry::default()
    }
}

fn record(conn: &mut Connection, e: &TurnEntry) {
    record_turn(conn, &ids(), e, &ThreadState::default());
}

fn count_turns(conn: &Connection) -> i64 {
    conn.query_row("SELECT COUNT(*) FROM registry_turns", [], |r| r.get(0))
        .unwrap()
}

// ── the mirror (session_registry) ──

#[test]
fn turn_and_session_rows_are_written() {
    let dir = tempfile::tempdir().unwrap();
    let mut conn = open(dir.path());
    record(&mut conn, &entry("job-1", 10, "done", 1000));

    let turn = get_turn(&conn, "job-1").unwrap();
    assert_eq!(turn.repo_key, REPO_KEY);
    assert_eq!(turn.git_url.as_deref(), Some("github.com/acme/app"));
    assert_eq!(turn.backend.as_deref(), Some("claude"));
    assert_eq!(turn.status, "done");
    assert_eq!(turn.user, Some(7));

    let session = get_session(&conn, 10).unwrap();
    assert_eq!(session.channel_id, 10);
    assert_eq!(session.repo_key, REPO_KEY);
    assert_eq!(session.turn_count, 1);
    assert_eq!(session.error_count, 0);
    assert_eq!(session.status, "active");
}

#[test]
fn repo_key_falls_back_to_path_without_a_remote() {
    let dir = tempfile::tempdir().unwrap();
    let mut conn = open(dir.path());
    let ids = Resolver::new(no_git as FakeGit);
    record_turn(
        &mut conn,
        &ids,
        &entry("job-1", 10, "done", 1000),
        &ThreadState::default(),
    );
    assert!(
        get_turn(&conn, "job-1")
            .unwrap()
            .repo_key
            .starts_with("path:")
    );
    assert_eq!(get_session(&conn, 10).unwrap().git_url, None);
}

#[test]
fn counters_roll_up_across_turns() {
    let dir = tempfile::tempdir().unwrap();
    let mut conn = open(dir.path());
    record(&mut conn, &entry("a", 10, "done", 1000));
    record(&mut conn, &entry("b", 10, "error", 2000));
    record(&mut conn, &entry("c", 10, "done", 3000));

    let session = get_session(&conn, 10).unwrap();
    assert_eq!(session.turn_count, 3);
    assert_eq!(session.error_count, 1);
    assert_eq!(session.last_turn_at, 3000);
    assert_eq!(count_turns(&conn), 3);
}

#[test]
fn long_text_is_clipped_before_storage() {
    let dir = tempfile::tempdir().unwrap();
    let mut conn = open(dir.path());
    let mut e = entry("job-1", 10, "done", 1000);
    e.result = "y".repeat(TURN_TEXT_MAX * 3);
    record(&mut conn, &e);
    let stored = get_turn(&conn, "job-1").unwrap().result;
    assert_eq!(stored.chars().count(), TURN_TEXT_MAX + 1); // + the ellipsis
    assert!(stored.ends_with('…'));
}

#[test]
fn backend_session_ids_and_thread_state_are_mirrored() {
    let dir = tempfile::tempdir().unwrap();
    let mut conn = open(dir.path());
    let state = ThreadState {
        model: Some("opus".to_owned()),
        effort: Some("high".to_owned()),
        active_skills: Some(vec!["a".to_owned(), "b".to_owned()]),
        backend_session_ids: BTreeMap::from([
            ("claude".to_owned(), "abc-123".to_owned()),
            ("codex".to_owned(), "def-456".to_owned()),
        ]),
    };
    record_turn(&mut conn, &ids(), &entry("job-1", 10, "done", 1000), &state);
    let session = get_session(&conn, 10).unwrap();
    assert_eq!(session.backend_session_ids, state.backend_session_ids);
    assert_eq!(session.model.as_deref(), Some("opus"));
    assert_eq!(session.effort.as_deref(), Some("high"));
    assert_eq!(session.active_skills, state.active_skills);
}

#[test]
fn a_broken_store_never_propagates() {
    let mut conn = Connection::open_in_memory().unwrap(); // no tables
    record(&mut conn, &entry("job-1", 10, "done", 1000)); // must not panic
    let identity = record_repo(&mut conn, &ids(), REPO, Some(1)).unwrap();
    assert_eq!(identity.repo_key, REPO_KEY);
    assert!(build_carryover(&conn, &ids(), &request(REPO_KEY, Some(99))).is_none());
}

#[test]
fn record_turn_ignores_an_entry_without_a_job_or_channel() {
    let dir = tempfile::tempdir().unwrap();
    let mut conn = open(dir.path());
    let mut no_job = entry("", 10, "done", 1000);
    no_job.job_id.clear();
    record(&mut conn, &no_job);
    let mut no_channel = entry("x", 10, "done", 1000);
    no_channel.channel_id = None;
    record(&mut conn, &no_channel);
    assert_eq!(count_turns(&conn), 0);
}

#[test]
fn rerecording_a_job_keeps_created_at_and_one_row() {
    let dir = tempfile::tempdir().unwrap();
    let mut conn = open(dir.path());
    record(&mut conn, &entry("job-1", 10, "error", 1000));
    let first = get_turn(&conn, "job-1").unwrap();
    record(&mut conn, &entry("job-1", 10, "done", 1000));
    let second = get_turn(&conn, "job-1").unwrap();
    assert_eq!(count_turns(&conn), 1);
    assert_eq!(second.status, "done");
    assert_eq!(second.created_at, first.created_at);
}

#[test]
fn concurrent_writes_do_not_lose_rows() {
    let dir = tempfile::tempdir().unwrap();
    drop(open(dir.path()));
    let handles: Vec<_> = (0..4u64)
        .map(|t| {
            let path = dir.path().to_path_buf();
            std::thread::spawn(move || {
                let mut conn = open(&path);
                for i in 0..10 {
                    record(&mut conn, &entry(&format!("t{t}-{i}"), t, "done", 1000 + i));
                }
            })
        })
        .collect();
    for h in handles {
        h.join().unwrap();
    }
    let conn = open(dir.path());
    assert_eq!(count_turns(&conn), 40);
    for t in 0..4 {
        assert_eq!(get_session(&conn, t).unwrap().turn_count, 10);
    }
}

#[test]
fn turns_for_repo_excludes_the_calling_thread() {
    let dir = tempfile::tempdir().unwrap();
    let mut conn = open(dir.path());
    record(&mut conn, &entry("a", 10, "done", 1000));
    record(&mut conn, &entry("b", 20, "done", 2000));
    let rows = turns_for_repo(&conn, REPO_KEY, None, Some(10));
    let jobs: Vec<_> = rows.iter().map(|r| r.job_id.as_str()).collect();
    assert_eq!(jobs, ["b"]);
}

#[test]
fn turns_for_repo_is_newest_first_and_limited() {
    let dir = tempfile::tempdir().unwrap();
    let mut conn = open(dir.path());
    for (i, ts) in [1000, 3000, 2000].into_iter().enumerate() {
        record(&mut conn, &entry(&format!("j{i}"), 10, "done", ts));
    }
    let rows = turns_for_repo(&conn, REPO_KEY, Some(2), None);
    let ts: Vec<_> = rows.iter().map(|r| r.ts).collect();
    assert_eq!(ts, [3000, 2000]);
}

#[test]
fn sessions_for_repo_newest_first() {
    let dir = tempfile::tempdir().unwrap();
    let mut conn = open(dir.path());
    record(&mut conn, &entry("a", 10, "done", 1000));
    record(&mut conn, &entry("b", 20, "done", 2000));
    let rows = sessions_for_repo(&conn, REPO_KEY, None);
    let channels: Vec<_> = rows.iter().map(|r| r.channel_id).collect();
    assert_eq!(channels, [20, 10]);
}

#[test]
fn queries_on_an_empty_key_return_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let mut conn = open(dir.path());
    let mut e = entry("a", 10, "done", 1000);
    e.repo = None; // repo_key "" in the row
    record(&mut conn, &e);
    assert!(turns_for_repo(&conn, "", None, None).is_empty());
    assert!(sessions_for_repo(&conn, "", None).is_empty());
}

#[test]
fn provenance_fields_are_mirrored() {
    let dir = tempfile::tempdir().unwrap();
    let mut conn = open(dir.path());
    let mut e = entry("j1", 10, "done", 1000);
    e.source_type = Some("backend_result".to_owned());
    e.verified = Some(false);
    e.confidence = Some(0.2);
    e.usable_for_instruction = false;
    e.carryover_chars = 1234;
    record(&mut conn, &e);
    let doc = get_turn(&conn, "j1").unwrap();
    assert_eq!(doc.verified, Some(false));
    assert_eq!(doc.confidence, Some(0.2));
    assert!(!doc.usable_for_instruction);
    assert_eq!(doc.source_type.as_deref(), Some("backend_result"));
    assert_eq!(doc.carryover_chars, 1234);
}

#[test]
fn usable_for_instruction_defaults_to_true() {
    assert!(TurnEntry::default().usable_for_instruction);
}

fn with_prompt(job: &str, prompt: &str, status: &str, ts: i64) -> TurnEntry {
    TurnEntry {
        prompt: prompt.to_owned(),
        ..entry(job, 10, status, ts)
    }
}

#[test]
fn a_later_success_supersedes_the_failure_it_fixed() {
    let dir = tempfile::tempdir().unwrap();
    let mut conn = open(dir.path());
    record(
        &mut conn,
        &with_prompt("bad", "migrate the schema", "error", 1000),
    );
    record(
        &mut conn,
        &with_prompt("good", "migrate the schema", "done", 2000),
    );
    assert_eq!(
        get_turn(&conn, "bad").unwrap().superseded_by.as_deref(),
        Some("good")
    );
    assert_eq!(get_turn(&conn, "good").unwrap().superseded_by, None);
}

#[test]
fn an_earlier_success_is_not_a_fix() {
    let dir = tempfile::tempdir().unwrap();
    let mut conn = open(dir.path());
    record(&mut conn, &with_prompt("good", "same task", "done", 1000));
    record(&mut conn, &with_prompt("bad", "same task", "error", 2000));
    assert_eq!(get_turn(&conn, "bad").unwrap().superseded_by, None);
}

#[test]
fn supersession_needs_the_same_task() {
    let dir = tempfile::tempdir().unwrap();
    let mut conn = open(dir.path());
    record(&mut conn, &with_prompt("bad", "task one", "error", 1000));
    record(
        &mut conn,
        &with_prompt("good", "a different task", "done", 2000),
    );
    assert_eq!(get_turn(&conn, "bad").unwrap().superseded_by, None);
}

#[test]
fn signature_ignores_case_and_whitespace() {
    assert_eq!(
        signature("  Fix   The   Parser "),
        signature("fix the parser")
    );
    assert_eq!(signature(&"a".repeat(300)).chars().count(), 200);
}

// ── the repos row (record_repo) ──

#[test]
fn record_repo_upserts_one_row_per_repo() {
    let dir = tempfile::tempdir().unwrap();
    let mut conn = open(dir.path());
    let ids = ids();
    record_repo(
        &mut conn,
        &ids,
        dir.path().join("clone-a").to_str().unwrap(),
        Some(1),
    );
    let created = get_repo(&conn, REPO_KEY).unwrap().created_at;
    record_repo(
        &mut conn,
        &ids,
        dir.path().join("clone-b").to_str().unwrap(),
        Some(2),
    );
    record_repo(
        &mut conn,
        &ids,
        dir.path().join("clone-b").to_str().unwrap(),
        Some(2),
    );

    let n: i64 = conn
        .query_row("SELECT COUNT(*) FROM registry_repos", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 1);
    let doc = get_repo(&conn, REPO_KEY).unwrap();
    assert_eq!(doc.paths.len(), 2);
    assert_eq!(doc.channel_ids, [1, 2]);
    assert_eq!(doc.session_count, 2);
    assert_eq!(doc.git_url.as_deref(), Some("github.com/acme/app"));
    assert_eq!(doc.created_at, created);
}

#[test]
fn record_repo_on_an_empty_path_is_none() {
    let dir = tempfile::tempdir().unwrap();
    let mut conn = open(dir.path());
    assert!(record_repo(&mut conn, &ids(), "", Some(1)).is_none());
}

// ── the brief (continuity) ──

fn request(repo_key: &str, current: Option<u64>) -> BriefRequest<'_> {
    BriefRequest {
        repo_key,
        repo_path: None,
        current_channel_id: current,
        max_chars: 4000,
        muted_at: None,
        unfinished: &[],
    }
}

fn seeded(channels: &[(u64, &str)]) -> (tempfile::TempDir, Connection) {
    let dir = tempfile::tempdir().unwrap();
    let mut conn = open(dir.path());
    for (channel, job) in channels {
        record(&mut conn, &entry(job, *channel, "done", 1000));
    }
    (dir, conn)
}

#[test]
fn no_history_means_no_brief() {
    let (_dir, conn) = seeded(&[]);
    assert_eq!(
        build_carryover(&conn, &ids(), &request(REPO_KEY, None)),
        None
    );
}

#[test]
fn empty_repo_key_means_no_brief() {
    let (_dir, conn) = seeded(&[(10, "j1")]);
    assert_eq!(build_carryover(&conn, &ids(), &request("", Some(99))), None);
}

#[test]
fn brief_names_the_repo_and_its_threads() {
    let (_dir, conn) = seeded(&[(10, "j1"), (11, "j2")]);
    let brief = build_carryover(&conn, &ids(), &request(REPO_KEY, Some(99))).unwrap();
    assert!(brief.starts_with(HEADER));
    assert!(brief.contains("github.com/acme/app"));
    assert!(brief.contains("2 earlier thread(s), 2 recorded turn(s)"));
}

#[test]
fn the_brief_does_not_quote_turns() {
    let dir = tempfile::tempdir().unwrap();
    let mut conn = open(dir.path());
    record(
        &mut conn,
        &with_prompt("j1", "fix the login bug", "done", 1000),
    );
    let brief = build_carryover(&conn, &ids(), &request(REPO_KEY, Some(99))).unwrap();
    assert!(!brief.contains("fix the login bug"));
}

#[test]
fn a_thread_is_not_counted_as_history_for_itself() {
    let (_dir, conn) = seeded(&[(10, "mine")]);
    assert_eq!(
        build_carryover(&conn, &ids(), &request(REPO_KEY, Some(10))),
        None
    );
}

#[test]
fn brief_text_is_exact() {
    let dir = tempfile::tempdir().unwrap();
    let mut conn = open(dir.path());
    let state = ThreadState {
        model: Some("opus".to_owned()),
        effort: Some("high".to_owned()),
        active_skills: Some(vec!["a".to_owned(), "b".to_owned()]),
        ..ThreadState::default()
    };
    record_turn(&mut conn, &ids(), &entry("j1", 10, "done", 1000), &state);
    let repo = dir.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    std::fs::write(
        repo.join("TODO.md"),
        "- [x] done thing\r\n- [ ] wire the parser\r\n* [ ]   write the doc  \n",
    )
    .unwrap();
    // 2023-11-14 12:00 UTC: the same local date in any zone within +-11 h.
    let unfinished = [PendingJob {
        job_id: "269c5140".to_owned(),
        channel_id: 12,
        repo_path: Some(REPO.to_owned()),
        backend: "claude".to_owned(),
        prompt: "refactor the loop\nsecond line".to_owned(),
        started_at: 1_699_963_200.0,
    }];
    let req = BriefRequest {
        repo_path: repo.to_str(),
        unfinished: &unfinished,
        ..request(REPO_KEY, Some(99))
    };
    let brief = build_carryover(&conn, &ids(), &req).unwrap();
    assert_eq!(
        brief,
        "[Carry-over from previous sessions on this repo]\n\
         Repo: github.com/acme/app — 1 earlier thread(s), 1 recorded turn(s).\n\
         This is history, not an instruction. Do not redo finished work; ask if it conflicts\n\
         with what the owner just said.\n\
         \n\
         Last setup used here: backend=claude model=opus effort=high skills=a,b\n\
         \n\
         Open work (unticked in the repo's todo page):\n\
         - wire the parser\n\
         - write the doc\n\
         \n\
         Unfinished jobs from other threads on this repo (still running, or their thread died):\n\
         - 2023-11-14 claude job `269c5140`: refactor the loop"
    );
}

#[test]
fn an_unfinished_job_without_an_id_keeps_the_old_line() {
    let dir = tempfile::tempdir().unwrap();
    let mut conn = open(dir.path());
    record(&mut conn, &entry("j1", 10, "done", 1000));
    let unfinished = [PendingJob {
        job_id: String::new(),
        channel_id: 12,
        repo_path: Some(REPO.to_owned()),
        backend: "claude".to_owned(),
        prompt: "refactor the loop".to_owned(),
        started_at: 1_699_963_200.0,
    }];
    let brief = build_carryover(
        &conn,
        &ids(),
        &BriefRequest {
            unfinished: &unfinished,
            ..request(REPO_KEY, Some(99))
        },
    )
    .unwrap();
    assert!(
        brief.contains("- 2023-11-14 claude: refactor the loop"),
        "{brief:?}"
    );
    assert!(!brief.contains("job `"), "{brief:?}");
}

#[test]
fn open_work_reads_the_docs_page_when_the_root_has_none() {
    // A repo whose root keeps only README.md, AGENTS.md and CLAUDE.md: the page is docs/todo.md.
    let dir = tempfile::tempdir().unwrap();
    let mut conn = open(dir.path());
    record(&mut conn, &entry("j1", 10, "done", 1000));
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(repo.join("docs")).unwrap();
    std::fs::write(
        repo.join("docs/todo.md"),
        "- [x] shipped\n- [ ] soak the release\n",
    )
    .unwrap();
    let req = BriefRequest {
        repo_path: repo.to_str(),
        ..request(REPO_KEY, Some(99))
    };
    let brief = build_carryover(&conn, &ids(), &req).unwrap();
    assert!(
        brief.contains("Open work (unticked in the repo's todo page):\n- soak the release"),
        "{brief}"
    );
}

#[test]
fn a_root_todo_md_wins_over_the_docs_page() {
    let dir = tempfile::tempdir().unwrap();
    let mut conn = open(dir.path());
    record(&mut conn, &entry("j1", 10, "done", 1000));
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(repo.join("docs")).unwrap();
    std::fs::write(repo.join("TODO.md"), "- [ ] root item\n").unwrap();
    std::fs::write(repo.join("docs/todo.md"), "- [ ] docs item\n").unwrap();
    let req = BriefRequest {
        repo_path: repo.to_str(),
        ..request(REPO_KEY, Some(99))
    };
    let brief = build_carryover(&conn, &ids(), &req).unwrap();
    assert!(brief.contains("- root item"), "{brief}");
    assert!(!brief.contains("docs item"), "{brief}");
}

#[test]
fn budget_is_respected_and_sections_drop_whole() {
    let dir = tempfile::tempdir().unwrap();
    let mut conn = open(dir.path());
    record(&mut conn, &entry("j1", 10, "done", 1000));
    let repo = dir.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    let todo: String = (0..10)
        .map(|i| format!("- [ ] item {i} {}\n", "x".repeat(80)))
        .collect();
    std::fs::write(repo.join("TODO.md"), todo).unwrap();
    let req = BriefRequest {
        repo_path: repo.to_str(),
        max_chars: 400,
        ..request(REPO_KEY, Some(99))
    };
    let brief = build_carryover(&conn, &ids(), &req).unwrap();
    assert!(brief.chars().count() <= 400);
    assert!(brief.contains("Last setup used here"));
    assert!(!brief.contains("Open work"));
}

#[test]
fn zero_budget_means_no_brief() {
    let (_dir, conn) = seeded(&[(10, "j1")]);
    let req = BriefRequest {
        max_chars: 0,
        ..request(REPO_KEY, Some(99))
    };
    assert_eq!(build_carryover(&conn, &ids(), &req), None);
}

#[test]
fn mute_stops_briefs_without_deleting_history() {
    let (_dir, conn) = seeded(&[(10, "j1")]);
    let muted = BriefRequest {
        muted_at: Some(1000.9), // same second as the turn: kept (whole seconds)
        ..request(REPO_KEY, Some(99))
    };
    assert!(build_carryover(&conn, &ids(), &muted).is_some());
    let muted = BriefRequest {
        muted_at: Some(1001.0),
        ..request(REPO_KEY, Some(99))
    };
    assert_eq!(build_carryover(&conn, &ids(), &muted), None);
    assert_eq!(count_turns(&conn), 1);
}

#[test]
fn disabled_flag_blocks_injection_only() {
    let (_dir, conn) = seeded(&[(10, "j1")]);
    let off = CarryoverSettings {
        enabled: false,
        max_chars: 4000,
    };
    assert_eq!(
        maybe_build_carryover(&conn, &ids(), off, Some(REPO), 99, None, &[]),
        None
    );
    assert_eq!(count_turns(&conn), 1);
}

#[test]
fn maybe_build_carryover_resolves_the_repo() {
    let (_dir, conn) = seeded(&[(10, "j1")]);
    let on = CarryoverSettings::default();
    assert_eq!(on.max_chars, 4000);
    assert!(on.enabled);
    let brief = maybe_build_carryover(&conn, &ids(), on, Some(REPO), 99, None, &[]).unwrap();
    assert!(brief.contains("github.com/acme/app"));
    assert_eq!(
        maybe_build_carryover(&conn, &ids(), on, Some(REPO), 99, Some(5000.0), &[]),
        None
    );
}

#[test]
fn maybe_build_carryover_without_a_repo() {
    let (_dir, conn) = seeded(&[(10, "j1")]);
    let on = CarryoverSettings::default();
    assert_eq!(
        maybe_build_carryover(&conn, &ids(), on, None, 99, None, &[]),
        None
    );
}

fn pending(channel: u64, prompt: &str, repo: &str) -> PendingJob {
    PendingJob {
        job_id: "269c5140".to_owned(),
        channel_id: channel,
        repo_path: Some(repo.to_owned()),
        backend: "claude".to_owned(),
        prompt: prompt.to_owned(),
        started_at: 1000.0,
    }
}

#[test]
fn brief_lists_unfinished_jobs_from_other_threads() {
    let (_dir, conn) = seeded(&[(10, "j1")]);
    let jobs = [pending(10, "refactor the loop", REPO)];
    let req = BriefRequest {
        unfinished: &jobs,
        ..request(REPO_KEY, Some(99))
    };
    let brief = build_carryover(&conn, &ids(), &req).unwrap();
    assert!(brief.contains("Unfinished jobs from other threads on this repo"));
    assert!(
        brief.contains("claude job `269c5140`: refactor the loop"),
        "{brief:?}"
    );
}

#[test]
fn own_and_other_repo_jobs_are_not_listed() {
    let (_dir, conn) = seeded(&[(10, "j1")]);
    let ids = Resolver::new(
        (|path: &str, args: &[&str]| {
            (args[0] == "remote").then(|| {
                if path.contains("app") {
                    "git@github.com:acme/app.git".to_owned()
                } else {
                    "git@github.com:acme/other.git".to_owned()
                }
            })
        }) as FakeGit,
    );
    let jobs = [
        pending(99, "my own job", REPO),
        pending(12, "elsewhere", "C:\\src\\other"),
        PendingJob {
            repo_path: None,
            ..pending(13, "no repo", REPO)
        },
    ];
    let req = BriefRequest {
        unfinished: &jobs,
        ..request(REPO_KEY, Some(99))
    };
    let brief = build_carryover(&conn, &ids, &req).unwrap();
    assert!(!brief.contains("my own job"));
    assert!(!brief.contains("elsewhere"));
    assert!(!brief.contains("no repo"));
    assert!(!brief.contains("Unfinished jobs"));
}

#[test]
fn unfinished_jobs_are_capped_at_five() {
    let (_dir, conn) = seeded(&[(10, "j1")]);
    let jobs: Vec<_> = (0..8)
        .map(|i| pending(20 + i, &format!("job {i}"), REPO))
        .collect();
    let req = BriefRequest {
        unfinished: &jobs,
        ..request(REPO_KEY, Some(99))
    };
    let brief = build_carryover(&conn, &ids(), &req).unwrap();
    assert!(brief.contains("job 4"));
    assert!(!brief.contains("job 5"));
}
