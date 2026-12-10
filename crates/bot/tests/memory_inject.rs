//! `memory_inject`: the bot-side gathering around `memory::inject` (phases, sentinel, prefix).

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

use bot::memory_inject::{
    MemoryInject, PHASE_CARRYOVER, PHASE_JOB_MEMORY, PHASE_MEMORY, PHASE_REPO_MAP, Turn,
};
use memory::continuity::PendingJob;
use memory::inject::FRESH_SENTINEL;

use crate::fake;

fn settings(pairs: &[(&str, &str)]) -> Arc<common::config::Settings> {
    let map: HashMap<String, String> = pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    let dir = tempfile::tempdir().unwrap();
    Arc::new(
        common::config::load(&dir.path().join("config.toml"), move |k| {
            map.get(k).cloned()
        })
        .unwrap(),
    )
}

fn inject(dir: &tempfile::TempDir) -> MemoryInject {
    MemoryInject::open(&dir.path().join("memory.db"), settings(&[])).unwrap()
}

fn turn(new_thread: bool) -> Turn<'static> {
    Turn {
        channel_id: 7,
        prompt: "hi",
        new_thread,
        repo: None,
        muted_at: None,
        unfinished: &[],
        jobs: &[],
        session_block: "",
    }
}

#[test]
fn a_new_thread_without_a_repo_gets_the_sentinel_alone() {
    let dir = tempfile::tempdir().unwrap();
    let phases = RefCell::new(Vec::new());
    let suffix = inject(&dir).turn_suffix(&turn(true), &|p| phases.borrow_mut().push(p.to_owned()));
    assert_eq!(suffix, FRESH_SENTINEL);
    // No repo: no repo-map phase.
    assert_eq!(*phases.borrow(), [PHASE_CARRYOVER, PHASE_MEMORY]);
}

#[test]
fn a_resumed_turn_without_recall_adds_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let phases = RefCell::new(Vec::new());
    let suffix =
        inject(&dir).turn_suffix(&turn(false), &|p| phases.borrow_mut().push(p.to_owned()));
    assert_eq!(suffix, "");
    assert_eq!(*phases.borrow(), [PHASE_MEMORY]);
}

#[test]
fn the_session_prefix_puts_the_block_before_the_prompt() {
    let dir = tempfile::tempdir().unwrap();
    let prompt = format!("hi\n\n{FRESH_SENTINEL}");
    assert_eq!(
        inject(&dir).session_prefix(&prompt, None, "BLOCK"),
        format!("BLOCK\n\n---\n\n{prompt}")
    );
    assert_eq!(inject(&dir).session_prefix("hi", None, ""), "hi");
}

/// A throwaway git-looking repo (the code graph lives inside `.git`) with one Python symbol.
fn repo_dir() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join(".git")).unwrap();
    std::fs::write(
        dir.path().join("mod.py"),
        "def only_symbol(a, b):
    pass
",
    )
    .unwrap();
    dir
}

#[test]
fn a_new_thread_on_a_repo_adds_the_repo_map_after_its_phase() {
    fake::log_sink();
    let (dir, repo) = (tempfile::tempdir().unwrap(), repo_dir());
    let repo_path = repo.path().to_str().unwrap();
    let phases = RefCell::new(Vec::new());
    let mut t = turn(true);
    t.repo = Some(repo_path);
    t.prompt = "where is only_symbol";
    let suffix = inject(&dir).turn_suffix(&t, &|p| phases.borrow_mut().push(p.to_owned()));
    assert_eq!(
        *phases.borrow(),
        [PHASE_CARRYOVER, PHASE_REPO_MAP, PHASE_MEMORY]
    );
    assert!(
        suffix.contains("only_symbol") && suffix.contains("mod.py"),
        "{suffix}"
    );
}

#[test]
fn a_repo_map_is_skipped_when_the_codegraph_is_switched_off() {
    fake::log_sink();
    let (dir, repo) = (tempfile::tempdir().unwrap(), repo_dir());
    let inject = MemoryInject::open(
        &dir.path().join("memory.db"),
        settings(&[("SAENGHARNESS_CODEGRAPH", "0")]),
    )
    .unwrap();
    let phases = RefCell::new(Vec::new());
    let mut t = turn(true);
    t.repo = Some(repo.path().to_str().unwrap());
    let suffix = inject.turn_suffix(&t, &|p| phases.borrow_mut().push(p.to_owned()));
    assert_eq!(*phases.borrow(), [PHASE_CARRYOVER, PHASE_MEMORY]);
    assert!(!suffix.contains("only_symbol"), "{suffix}");
}

#[test]
fn the_session_prefix_logs_the_added_size_and_keeps_the_prompt_last() {
    fake::log_sink();
    let dir = tempfile::tempdir().unwrap();
    let out = inject(&dir).session_prefix("question", None, "CURATED");
    assert!(out.starts_with("CURATED"), "{out}");
    assert!(out.ends_with("question"), "{out}");
}

#[test]
fn open_fails_when_the_db_path_is_a_directory() {
    let dir = tempfile::tempdir().unwrap();
    assert!(MemoryInject::open(dir.path(), settings(&[])).is_err());
}

#[test]
fn open_restamps_a_stale_segmenter_index() {
    fake::log_sink();
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("memory.db");
    {
        let mut conn = common::store::open(&db, &[memory::MIGRATIONS]).unwrap();
        memory::store::insert_observation(
            &mut conn,
            &memory::store::NewObservation {
                memory_session_id: "s1".into(),
                project: "p".into(),
                obs_type: "discovery".into(),
                title: "stale segment".into(),
                prompt_number: 1,
                ..Default::default()
            },
        )
        .unwrap()
        .expect("stored");
        conn.execute("UPDATE observations SET seg = 'old'", [])
            .unwrap();
        conn.execute("DELETE FROM memory_meta", []).unwrap();
    }
    MemoryInject::open(&db, settings(&[])).unwrap();
    let conn = rusqlite::Connection::open(&db).unwrap();
    let seg: String = conn
        .query_row("SELECT seg FROM observations", [], |r| r.get(0))
        .unwrap();
    assert_ne!(seg, "old");
    let stamp: String = conn
        .query_row("SELECT value FROM memory_meta", [], |r| r.get(0))
        .unwrap();
    assert_eq!(stamp, memory::search::ICU_SEGMENTER_VERSION);
}

#[test]
fn open_survives_a_failing_segmenter_check() {
    fake::log_sink();
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("memory.db");
    {
        let conn = common::store::open(&db, &[memory::MIGRATIONS]).unwrap();
        conn.execute("DROP TABLE memory_meta", []).unwrap();
    }
    // The check errors (no stamp table); the injector still opens and answers.
    let inject = MemoryInject::open(&db, settings(&[])).unwrap();
    assert_eq!(inject.session_prefix("hi", None, ""), "hi");
}

// ── exclude_projects (P5 inject side) ───────────────────────────────

#[test]
fn an_excluded_repo_gets_no_context_and_no_recall_but_an_open_one_does() {
    fake::log_sink();
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("config.toml");
    std::fs::write(&cfg, "[memory]\nexclude_projects = [\"*excluded-repo*\"]\n").unwrap();
    let settings = Arc::new(common::config::load(&cfg, |_| None).unwrap());
    let db = dir.path().join("memory.db");
    let inject = MemoryInject::open(&db, settings).unwrap();
    let mut conn = rusqlite::Connection::open(&db).unwrap();
    let mut paths = Vec::new();
    for name in ["excluded-repo", "open-repo"] {
        let p = dir.path().join(name);
        std::fs::create_dir_all(&p).unwrap();
        let p = p.to_string_lossy().into_owned();
        let project = bot::memory_ui::project_of(Some(&p)).expect("a key");
        memory::store::insert_observation(
            &mut conn,
            &memory::store::NewObservation {
                memory_session_id: format!("s-{name}"),
                project,
                obs_type: "discovery".into(),
                title: "zebra last time".into(),
                prompt_number: 1,
                ..Default::default()
            },
        )
        .unwrap()
        .expect("stored");
        paths.push(p);
    }
    let mut t = turn(true);
    t.prompt = "zebra last time";
    t.repo = Some(&paths[1]);
    let suffix = inject.turn_suffix(&t, &|_| {});
    assert!(suffix.contains("zebra last time"), "{suffix}");
    assert!(suffix.contains("recent context"), "{suffix}");
    t.repo = Some(&paths[0]);
    let suffix = inject.turn_suffix(&t, &|_| {});
    assert!(!suffix.contains("zebra last time"), "{suffix}");
    assert!(!suffix.contains("recent context"), "{suffix}");

    let prefix = inject.session_prefix("hi", Some(&paths[1]), "");
    assert!(prefix.contains("recent context"), "{prefix}");
    assert_eq!(inject.session_prefix("hi", Some(&paths[0]), ""), "hi");
}

// ── job memory ──────────────────────────────────────────────────────

/// An injector whose db holds one recorded turn (`job`) and its thread's transcript.
fn job_db(
    dir: &tempfile::TempDir,
    job: &str,
    channel: u64,
    settings: Arc<common::config::Settings>,
) -> MemoryInject {
    let db = dir.path().join("memory.db");
    let inject = MemoryInject::open(&db, settings).unwrap();
    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.execute_batch(bot::session::transcript::SCHEMA)
        .unwrap();
    conn.execute(
        "INSERT INTO registry_turns (job_id, channel_id, repo_key, backend, status, ts, prompt,
         result, is_new_thread, followup_attempt, repo_map_chars, carryover_chars,
         memory_chars, usable_for_instruction, signature, created_at, updated_at)
         VALUES (?1, ?2, 'git:github.com/acme/app', 'cc', 'error', 1699963200,
         'fix the parser', 'gave up after the fourth retry', 0, 0, 0, 0, 0, 0, 's', 1, 1)",
        rusqlite::params![job, channel as i64],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO transcript (channel_id, backend, prompt, result, timestamp)
         VALUES (?1, 'cc', 'earlier ask', 'earlier answer', 1.0)",
        [channel as i64],
    )
    .unwrap();
    inject
}

#[test]
fn a_prompt_naming_a_job_carries_that_jobs_memory_first() {
    fake::log_sink();
    let dir = tempfile::tempdir().unwrap();
    let inject = job_db(&dir, "269c5140", 42, settings(&[]));
    let phases = RefCell::new(Vec::new());
    let mut t = turn(true);
    t.prompt = "ทำงานต่อจาก job 269c5140";
    let ids = ["269c5140".to_owned()];
    t.jobs = &ids;
    let suffix = inject.turn_suffix(&t, &|p| phases.borrow_mut().push(p.to_owned()));
    assert_eq!(
        *phases.borrow(),
        [PHASE_JOB_MEMORY, PHASE_CARRYOVER, PHASE_MEMORY]
    );
    assert!(
        suffix.starts_with(&format!("{FRESH_SENTINEL}\n\n## Job `269c5140`")),
        "{suffix}"
    );
    assert!(
        suffix.contains("fix the parser") && suffix.contains("gave up after the fourth retry"),
        "{suffix}"
    );
    assert!(suffix.contains("earlier ask"), "{suffix}");
}

#[test]
fn a_resumed_thread_gets_the_job_block_without_the_sentinel() {
    fake::log_sink();
    let dir = tempfile::tempdir().unwrap();
    let inject = job_db(&dir, "269c5140", 42, settings(&[]));
    let mut t = turn(false);
    let ids = ["269c5140".to_owned()];
    t.jobs = &ids;
    let suffix = inject.turn_suffix(&t, &|_| {});
    assert!(suffix.starts_with("## Job `269c5140`"), "{suffix}");
    assert!(!suffix.contains(FRESH_SENTINEL), "{suffix}");
}

#[test]
fn a_running_job_from_the_pending_markers_still_gets_a_block() {
    fake::log_sink();
    let dir = tempfile::tempdir().unwrap();
    let unfinished = [PendingJob {
        job_id: "abcd1234".to_owned(),
        channel_id: 42,
        repo_path: None,
        backend: "claude".to_owned(),
        prompt: "long refactor".to_owned(),
        started_at: 1_699_963_200.0,
    }];
    let mut t = turn(false);
    let ids = ["abcd1234".to_owned()];
    t.jobs = &ids;
    t.unfinished = &unfinished;
    let suffix = inject(&dir).turn_suffix(&t, &|_| {});
    assert!(
        suffix.contains("Status: running · backend claude"),
        "{suffix}"
    );
    assert!(suffix.contains("long refactor"), "{suffix}");
}

#[test]
fn an_unknown_job_id_says_there_is_no_record() {
    fake::log_sink();
    let dir = tempfile::tempdir().unwrap();
    let mut t = turn(false);
    let ids = ["deadbeef".to_owned()];
    t.jobs = &ids;
    let suffix = inject(&dir).turn_suffix(&t, &|_| {});
    assert!(suffix.starts_with("## Job `deadbeef`"), "{suffix}");
    assert!(suffix.contains("no record"), "{suffix}");
}

#[test]
fn the_job_block_obeys_its_own_char_key() {
    fake::log_sink();
    let dir = tempfile::tempdir().unwrap();
    let inject = job_db(
        &dir,
        "269c5140",
        42,
        settings(&[("SAENGHARNESS_JOB_MEMORY_MAX_CHARS", "0")]),
    );
    let mut t = turn(false);
    let ids = ["269c5140".to_owned()];
    t.jobs = &ids;
    let suffix = inject.turn_suffix(&t, &|_| {});
    assert_eq!(suffix, "");
}

// ── job id scope (`job_hold`, owner 2026-11-11) ───────────────────────

#[test]
fn a_job_id_belongs_only_to_the_repo_its_marker_names() {
    let dir = tempfile::tempdir().unwrap();
    let inject = inject(&dir);
    let here = dir.path().join("repo-here");
    let elsewhere = dir.path().join("repo-elsewhere");
    std::fs::create_dir_all(&here).unwrap();
    std::fs::create_dir_all(&elsewhere).unwrap();
    let (here, elsewhere) = (
        here.to_string_lossy().into_owned(),
        elsewhere.to_string_lossy().into_owned(),
    );
    let key = bot::memory_ui::project_of(Some(&here)).expect("a key");
    let other = bot::memory_ui::project_of(Some(&elsewhere)).expect("a key");
    assert_ne!(key, other, "two folders are two repos");
    let jobs = [memory::continuity::PendingJob {
        job_id: "269c5140".into(),
        channel_id: 1,
        repo_path: Some(here.clone()),
        backend: "claude".into(),
        prompt: "the running one".into(),
        started_at: 0.0,
    }];

    assert!(
        inject.job_in_scope("269c5140", Some(&key), &jobs),
        "same folder"
    );
    assert!(
        !inject.job_in_scope("269c5140", Some(&other), &jobs),
        "another folder's job never follows this thread"
    );
    assert!(
        !inject.job_in_scope("deadbeef", Some(&key), &jobs),
        "an id no record knows is nobody's"
    );
    assert!(
        !inject.job_in_scope("269c5140", None, &jobs),
        "a thread with no folder owns no job"
    );
}
