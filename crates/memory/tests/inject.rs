//! Prompt memory injection (M4.10): budget fit, recall, the fresh-session context render and
//! the per-turn / per-session composition.

use std::cell::Cell;
use std::collections::HashMap;

use chrono::{FixedOffset, TimeZone};
use common::config::{self, Settings};
use common::store::{Migrations, open};
use memory::inject::{
    BLOCK_SEPARATOR, CONTEXT_OUTPUT_LIMIT, DEFAULT_INJECT_MAX_CHARS, FRESH_SENTINEL, RECALL_HEADER,
    SESSION_SEPARATOR, TRUNCATION_MARK, context_block, fit_blocks, inject_max_chars, is_injected,
    recall_block, recall_hint, render_context, trim_context, turn_memory, with_session_memory,
};
use memory::job_memory::{
    DEFAULT_JOB_MEMORY_MAX_CHARS, HEADER as JOB_HEADER, JobRecord, TurnText, job_memory_max_chars,
    job_not_found, job_refs, render_job,
};
use memory::store::{DEDUP_SCHEMA, OUTCOMES_SCHEMA};
use memory::store::{NewObservation, NewSummary, SCHEMA, insert_observation, insert_summary};
use rusqlite::Connection;

const PROJ: &str = "proj";

fn db() -> (tempfile::TempDir, Connection) {
    let dir = tempfile::tempdir().unwrap();
    let conn = open(
        &dir.path().join("memory.db"),
        &[Migrations {
            crate_name: "memory",
            steps: &[SCHEMA, DEDUP_SCHEMA, OUTCOMES_SCHEMA],
        }],
    )
    .unwrap();
    (dir, conn)
}

fn settings(pairs: &[(&str, &str)]) -> Settings {
    let map: HashMap<String, String> = pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    let dir = tempfile::tempdir().unwrap();
    config::load(&dir.path().join("config.toml"), move |key: &str| {
        map.get(key).cloned()
    })
    .unwrap()
}

fn tz() -> FixedOffset {
    FixedOffset::east_opt(7 * 3600).unwrap()
}

fn at(d: u32, h: u32, m: u32, s: u32) -> i64 {
    tz().with_ymd_and_hms(2026, 10, d, h, m, s)
        .unwrap()
        .timestamp_millis()
}

#[allow(clippy::too_many_arguments)]
fn obs(
    conn: &mut Connection,
    kind: &str,
    title: &str,
    narrative: Option<&str>,
    disc: i64,
    epoch: i64,
) -> i64 {
    insert_observation(
        conn,
        &NewObservation {
            memory_session_id: "s1".into(),
            project: PROJ.into(),
            obs_type: kind.into(),
            title: title.into(),
            narrative: narrative.map(Into::into),
            prompt_number: 1,
            discovery_tokens: disc,
            created_at_epoch: Some(epoch),
            ..Default::default()
        },
    )
    .unwrap()
    .expect("stored")
}

fn summary(conn: &mut Connection, request: &str, epoch: i64) -> i64 {
    insert_summary(
        conn,
        &NewSummary {
            memory_session_id: "s1".into(),
            project: PROJ.into(),
            request: Some(request.into()),
            prompt_number: 1,
            created_at_epoch: Some(epoch),
            ..Default::default()
        },
    )
    .unwrap()
}

#[test]
fn reinforced_old_row_outranks_a_plain_one_and_the_recency_head_stays() {
    use memory::inject::pick_ranked;
    let now = 1_000 * 86_400_000_i64;
    let day = 86_400_000_i64;
    // newest first: 3 head rows, then 30-days-old plain and reinforced rows.
    let mut pool: Vec<(i64, Vec<i64>)> = (1..=3).map(|i| (now - i * 1000, vec![])).collect();
    pool.push((now - 30 * day, vec![]));
    pool.push((now - 30 * day - 1, vec![(now - day) / 1000]));
    assert_eq!(pick_ranked(&pool, 4, now), vec![0, 1, 2, 4]);
    // The head survives even when older rows score higher.
    let weak: Vec<(i64, Vec<i64>)> = vec![(now - 90 * day, vec![]); 3]
        .into_iter()
        .chain([(now - 90 * day - 1, vec![(now - day) / 1000; 5])])
        .collect();
    assert_eq!(pick_ranked(&weak, 3, now), vec![0, 1, 2]);
}

fn s(text: &str) -> String {
    text.to_string()
}

fn len(text: &str) -> usize {
    text.chars().count()
}

// ── budget fit ──────────────────────────────────────────────────────

#[test]
fn fit_blocks_keeps_everything_under_budget() {
    let blocks = vec!["a".repeat(40), "b".repeat(40), "c".repeat(40)];
    assert_eq!(fit_blocks(&blocks, 1000), blocks);
}

#[test]
fn fit_blocks_drops_the_last_block_first() {
    let blocks = vec!["a".repeat(40), "b".repeat(40), "c".repeat(40)];
    assert_eq!(
        fit_blocks(&blocks, 2 * (40 + 2)),
        vec!["a".repeat(40), "b".repeat(40), s("")]
    );
}

#[test]
fn fit_blocks_trims_the_block_that_straddles_the_budget() {
    let second = (0..10)
        .map(|i| format!("line {i} {}", "x".repeat(10)))
        .collect::<Vec<_>>()
        .join("\n");
    let out = fit_blocks(&["a".repeat(40), second], 70);
    assert_eq!(out[0], "a".repeat(40));
    assert!(out[1].ends_with(TRUNCATION_MARK), "{:?}", out[1]);
    assert!(len(&out[1]) <= 70 - 42 - 2 + 2, "{:?}", out[1]);
}

#[test]
fn fit_blocks_keeps_empty_slots_and_zero_budget() {
    let blocks = vec![s(""), "a".repeat(10)];
    assert_eq!(fit_blocks(&blocks, 12), blocks);
    assert_eq!(fit_blocks(&[s("a")], 0), vec![s("")]);
}

#[test]
fn trim_context_cuts_at_a_late_newline() {
    assert_eq!(trim_context("short", 100), "short");
    let text = format!("{}\n{}", "a".repeat(60), "b".repeat(60));
    let out = trim_context(&text, 80);
    assert_eq!(out, format!("{}{TRUNCATION_MARK}", "a".repeat(60)));
    assert_eq!(trim_context(&text, 1), "");
}

#[test]
fn inject_max_chars_defaults_clamps_and_rejects_garbage() {
    assert_eq!(inject_max_chars(&settings(&[])), DEFAULT_INJECT_MAX_CHARS);
    assert_eq!(DEFAULT_INJECT_MAX_CHARS, 16_000);
    let key = "SAENGHARNESS_INJECT_MAX_CHARS";
    assert_eq!(inject_max_chars(&settings(&[(key, "-5")])), 0);
    assert_eq!(inject_max_chars(&settings(&[(key, "900")])), 900);
    assert_eq!(
        inject_max_chars(&settings(&[(key, "lots")])),
        DEFAULT_INJECT_MAX_CHARS
    );
}

// ── recall ──────────────────────────────────────────────────────────

#[test]
fn recall_hint_matches_thai_and_english_back_references() {
    for hit in [
        "ทำเหมือนครั้งก่อน",
        "same as last time",
        "do it like before",
        "Same As Before please",
    ] {
        assert!(recall_hint(hit), "{hit}");
    }
    assert!(!recall_hint("add a button to the form"));
}

#[test]
fn recall_block_lists_hits_only_on_a_hint() {
    let (_dir, mut conn) = db();
    let id = obs(
        &mut conn,
        "bugfix",
        "login timeout",
        Some("raised the socket timeout"),
        0,
        at(21, 9, 0, 0),
    );
    let out = recall_block(&conn, Some(PROJ), "login timeout same as last time", 0);
    assert_eq!(
        out,
        format!("{RECALL_HEADER}\n- #{id} login timeout: raised the socket timeout")
    );
    assert_eq!(
        recall_block(&conn, Some(PROJ), "login timeout please", 0),
        ""
    );
    assert_eq!(
        recall_block(&conn, None, "login timeout same as last time", 0),
        ""
    );
    assert_eq!(
        recall_block(&conn, Some(PROJ), "nothing matches same as before", 0),
        ""
    );
}

// ── fresh-session context render ────────────────────────────────────

#[test]
fn render_context_empty_state() {
    let (_dir, conn) = db();
    let now = tz().with_ymd_and_hms(2026, 10, 22, 15, 5, 0).unwrap();
    assert_eq!(
        render_context(&conn, PROJ, &now).unwrap(),
        "# [proj] recent context, 2026-10-22 3:05pm GMT+7\nMode: Code Development (code)\n\nNo previous sessions found."
    );
}

#[test]
fn render_context_timeline_matches_the_worker_layout() {
    let (_dir, mut conn) = db();
    let a = obs(
        &mut conn,
        "bugfix",
        "Fix login",
        Some("n"),
        1000,
        at(21, 10, 0, 0),
    );
    let b = obs(
        &mut conn,
        "feature",
        "Add cache",
        None,
        0,
        at(21, 10, 0, 30),
    );
    let sid = summary(&mut conn, "Ship login", at(22, 8, 0, 0));
    let now = tz().with_ymd_and_hms(2026, 10, 22, 15, 5, 0).unwrap();
    let expected = format!(
        "# [proj] recent context, 2026-10-22 3:05pm GMT+7\n\
         Mode: Code Development (code)\n\
         \n\
         Legend: 🎯session ●bugfix ◆feature ↻refactor ✓change ○discovery ⚖decision ⚠security_alert ⚷security_note ⊘sensitive\n\
         Format: ID TIME TYPE TITLE\n\
         Fetch details: mem_search tool (search, timeline, details by ID)\n\
         \n\
         ### Oct 21, 2026\n\
         {a} 10:00a ● Fix login\n\
         {b} \" ◆ Add cache\n\
         ### Oct 22, 2026\n\
         S{sid} Ship login (Oct 22, 8:00 AM)"
    );
    assert_eq!(render_context(&conn, PROJ, &now).unwrap(), expected);
}

#[test]
fn render_context_fits_the_worker_output_limit() {
    let (_dir, mut conn) = db();
    for i in 0..25 {
        obs(
            &mut conn,
            "discovery",
            &"t".repeat(900),
            None,
            0,
            at(21, 9, 0, i),
        );
    }
    let now = tz().with_ymd_and_hms(2026, 10, 22, 15, 5, 0).unwrap();
    let out = render_context(&conn, PROJ, &now).unwrap();
    assert!(len(&out) <= CONTEXT_OUTPUT_LIMIT, "{}", len(&out));
    assert!(out.contains(&"t".repeat(900)));
}

#[test]
fn render_context_keeps_the_most_rows_that_fit() {
    let (_dir, mut conn) = db();
    for i in 0..20 {
        obs(
            &mut conn,
            "discovery",
            &format!("{i:02}{}", "t".repeat(598)),
            None,
            0,
            at(21, 9, 0, i),
        );
    }
    let now = tz().with_ymd_and_hms(2026, 10, 22, 15, 5, 0).unwrap();
    let out = render_context(&conn, PROJ, &now).unwrap();
    assert!(len(&out) <= CONTEXT_OUTPUT_LIMIT, "{}", len(&out));
    // halving would stop at 10 rows (distinct titles: dedup keeps each).
    let kept = out.matches(&"t".repeat(598)).count();
    assert!((11..20).contains(&kept), "{kept}");
}

#[test]
fn recall_block_skips_observations_older_than_the_window() {
    let (_dir, mut conn) = db();
    let old = chrono::Utc::now().timestamp_millis() - 200 * 86_400_000;
    let id = obs(&mut conn, "bugfix", "login timeout", None, 0, old);
    let prompt = "login timeout same as last time";
    assert_eq!(recall_block(&conn, Some(PROJ), prompt, 90), "");
    assert!(recall_block(&conn, Some(PROJ), prompt, 0).contains(&format!("#{id}")));
    assert!(recall_block(&conn, Some(PROJ), prompt, 365).contains(&format!("#{id}")));
}

#[test]
fn context_block_respects_the_smaller_limit() {
    let (_dir, mut conn) = db();
    obs(&mut conn, "bugfix", "Fix login", None, 0, at(21, 10, 0, 0));
    let now = tz().with_ymd_and_hms(2026, 10, 22, 15, 5, 0).unwrap();
    let full = context_block(&conn, Some(PROJ), 16_000, 16_000, &now);
    assert!(full.starts_with("# [proj] recent context"));
    let cut = context_block(&conn, Some(PROJ), 16_000, 120, &now);
    assert!(
        len(&cut) <= 120 && cut.ends_with(TRUNCATION_MARK),
        "{cut:?}"
    );
    assert!(len(&context_block(&conn, Some(PROJ), 100, 16_000, &now)) <= 100);
    assert_eq!(context_block(&conn, Some(PROJ), 16_000, 0, &now), "");
    assert_eq!(context_block(&conn, None, 16_000, 16_000, &now), "");
}

// ── job memory ──────────────────────────────────────────────────────

#[test]
fn job_refs_read_every_spelled_job_id_in_order_once() {
    assert_eq!(job_refs("ทำงานต่อจาก job 269c5140"), ["269c5140"]);
    assert_eq!(job_refs("continue from `job` 269c5140"), ["269c5140"]);
    assert_eq!(job_refs("Job 269C5140 please"), ["269c5140"]);
    for none in [
        "the job is done",
        "job abc",
        "job 269c51400",
        "notajob 269c5140",
    ] {
        assert!(job_refs(none).is_empty(), "{none}");
    }
    // Owner 2026-11-15: several jobs in one prompt, named order, a repeat (any case) once.
    assert_eq!(
        job_refs("continue Job 06adde15 and then Job 64181672, then job 06ADDE15 again"),
        ["06adde15", "64181672"]
    );
}

#[test]
fn job_memory_max_chars_defaults_clamps_and_rejects_garbage() {
    assert_eq!(DEFAULT_JOB_MEMORY_MAX_CHARS, 4000);
    assert_eq!(
        job_memory_max_chars(&settings(&[])),
        DEFAULT_JOB_MEMORY_MAX_CHARS
    );
    let key = "SAENGHARNESS_JOB_MEMORY_MAX_CHARS";
    assert_eq!(job_memory_max_chars(&settings(&[(key, "-5")])), 0);
    assert_eq!(job_memory_max_chars(&settings(&[(key, "900")])), 900);
    assert_eq!(
        job_memory_max_chars(&settings(&[(key, "later")])),
        DEFAULT_JOB_MEMORY_MAX_CHARS
    );
}

fn record(prompt: &str, result: &str) -> JobRecord {
    JobRecord {
        job_id: "269c5140".to_owned(),
        status: "error".to_owned(),
        backend: Some("cc".to_owned()),
        ts: 1_699_963_200,
        channel_id: 42,
        prompt: prompt.to_owned(),
        result: result.to_owned(),
    }
}

#[test]
fn the_job_block_names_the_request_the_answer_and_the_thread() {
    let turns = [TurnText {
        prompt: "earlier ask".to_owned(),
        result: "earlier answer".to_owned(),
    }];
    let block = render_job(
        &record("fix the parser", "gave up after the fourth retry"),
        &turns,
        DEFAULT_JOB_MEMORY_MAX_CHARS,
    );
    assert!(block.starts_with("## Job `269c5140`"), "{block:?}");
    assert!(block.contains("Status: error · backend cc"), "{block:?}");
    assert!(block.contains("· thread 42"), "{block:?}");
    assert!(block.contains("fix the parser"), "{block:?}");
    assert!(
        block.contains("gave up after the fourth retry"),
        "{block:?}"
    );
    assert!(block.contains("earlier ask"), "{block:?}");
    assert!(block.contains("earlier answer"), "{block:?}");
    assert!(block.contains("1 turn(s) of that thread"), "{block:?}");
    // An empty answer (a job still running) leaves the line out.
    let running = render_job(&record("long task", ""), &[], DEFAULT_JOB_MEMORY_MAX_CHARS);
    assert!(!running.contains("That turn's answer"), "{running:?}");
}

/// Both renderers start with `HEADER`, which the bot's transcript strips as an injected block.
#[test]
fn both_job_blocks_start_with_the_header() {
    let found = render_job(&record("p", "r"), &[], DEFAULT_JOB_MEMORY_MAX_CHARS);
    assert!(found.starts_with(JOB_HEADER), "{found:?}");
    assert!(
        found.starts_with("## Job `269c5140` — memory from"),
        "{found:?}"
    );
    let missing = job_not_found("269c5140");
    assert!(missing.starts_with(JOB_HEADER), "{missing:?}");
    assert!(
        missing.starts_with("## Job `269c5140` — no record on this machine\n"),
        "{missing:?}"
    );
}

#[test]
fn the_job_block_keeps_only_the_newest_transcript_turns() {
    let turns: Vec<TurnText> = (0..6)
        .map(|i| TurnText {
            prompt: format!("ask {i}"),
            result: format!("answer {i}"),
        })
        .collect();
    let block = render_job(&record("p", "r"), &turns, DEFAULT_JOB_MEMORY_MAX_CHARS);
    assert!(block.contains("4 turn(s) of that thread"), "{block:?}");
    assert!(
        !block.contains("ask 1") && !block.contains("ask 0"),
        "{block:?}"
    );
    assert!(block.contains("ask 5"), "{block:?}");
}

#[test]
fn the_job_block_is_trimmed_to_its_budget() {
    let block = render_job(&record(&"p".repeat(2000), &"r".repeat(2000)), &[], 300);
    assert!(len(&block) <= 300, "{}", len(&block));
    assert!(block.starts_with("## Job `269c5140`"), "{block:?}");
    assert!(block.ends_with(TRUNCATION_MARK), "{block:?}");
}

#[test]
fn an_unknown_job_id_says_so() {
    let block = job_not_found("deadbeef");
    assert!(block.starts_with("## Job `deadbeef`"), "{block:?}");
    assert!(block.contains("no record"), "{block:?}");
}

// ── composition ─────────────────────────────────────────────────────

#[test]
fn turn_memory_new_thread_orders_and_fits_blocks() {
    let block = "S".repeat(50);
    let max = (len(&block) + len(FRESH_SENTINEL) + 2 + 500) as i64;
    let asked = Cell::new(None);
    let (suffix, sizes) = turn_memory(
        true,
        len(&block),
        "",
        &"K".repeat(100),
        "#1 old fix",
        &"M".repeat(400),
        max,
        |room| {
            asked.set(Some(room));
            "C".repeat(300)
        },
    );
    assert_eq!(asked.get(), Some(500));
    assert!(suffix.starts_with(FRESH_SENTINEL), "{suffix:?}");
    let (k, c, r) = (
        suffix.find('K').unwrap(),
        suffix.find('C').unwrap(),
        suffix.find("#1").unwrap(),
    );
    assert!(k < c && c < r);
    assert!(
        !suffix.contains(&"M".repeat(400)),
        "lowest priority, cut first"
    );
    assert_eq!(sizes.carryover_chars, 100);
    assert!(sizes.memory_chars > 300);
    assert!(sizes.repo_map_chars < 400);
    assert!(len(&suffix) <= 500 + len(FRESH_SENTINEL) + 2 + 3 * 2);
}

#[test]
fn a_job_block_leads_the_new_thread_suffix() {
    let (suffix, sizes) = turn_memory(true, 0, "JOB", "CARRY", "", "", 16_000, |_| s(""));
    assert_eq!(suffix, format!("{FRESH_SENTINEL}\n\nJOB\n\nCARRY"));
    assert_eq!(sizes.job_chars, 3);
}

#[test]
fn turn_memory_resumed_turn_is_recall_and_the_job_block() {
    let called = Cell::new(false);
    let (suffix, sizes) = turn_memory(false, 0, "JOB", "K", "#1 old fix", "M", 16_000, |_| {
        called.set(true);
        s("C")
    });
    assert_eq!(suffix, "JOB\n\n#1 old fix");
    assert!(!called.get());
    assert_eq!(
        (
            sizes.job_chars,
            sizes.carryover_chars,
            sizes.memory_chars,
            sizes.repo_map_chars
        ),
        (3, 0, len(&suffix) - 3 - 2, 0)
    );
    let (recall_only, _) = turn_memory(false, 0, "", "", "#1 old fix", "M", 16_000, |_| s("C"));
    assert_eq!(recall_only, "#1 old fix");
    let (empty, _) = turn_memory(false, 0, "", "", "", "", 16_000, |_| s("C"));
    assert_eq!(empty, "");
}

#[test]
fn with_session_memory_prepends_context_then_block() {
    let block = "curated block";
    let asked = Cell::new(None);
    let out = with_session_memory("p", block, DEFAULT_INJECT_MAX_CHARS, |limit| {
        asked.set(Some(limit));
        s("context")
    });
    assert_eq!(
        out,
        format!("context{SESSION_SEPARATOR}{block}{SESSION_SEPARATOR}p")
    );
    assert_eq!(
        asked.get(),
        Some(DEFAULT_INJECT_MAX_CHARS - len(block) as i64)
    );

    with_session_memory("p", block, len(block) as i64 + 200, |limit| {
        asked.set(Some(limit));
        s("")
    });
    assert_eq!(asked.get(), Some(200));
}

#[test]
fn with_session_memory_skips_context_once_injected() {
    let prompt = format!("hi\n\n{FRESH_SENTINEL}\n\nctx");
    let called = Cell::new(false);
    let out = with_session_memory(&prompt, "B", 16_000, |_| {
        called.set(true);
        s("C")
    });
    assert!(!called.get());
    assert_eq!(out, format!("B{SESSION_SEPARATOR}{prompt}"));
    assert_eq!(with_session_memory("p", "", 16_000, |_| s("")), "p");
}

#[test]
fn is_injected_knows_the_retired_sentinel_without_spelling_it() {
    assert!(is_injected(&format!("x {FRESH_SENTINEL} y")));
    let old = FRESH_SENTINEL.replace("saengharness", "oldbot");
    assert!(is_injected(&old));
    assert!(!is_injected("<!-- fresh-session memory injected -->"));
    assert_eq!(BLOCK_SEPARATOR, "\n\n");
}

#[test]
fn recall_block_keeps_at_most_two_hits_per_session() {
    let (_d, mut conn) = db();
    for i in 0..6 {
        obs(
            &mut conn,
            "bugfix",
            &format!("login timeout fix {i}"),
            Some(&format!("raised socket timeout step {i}")),
            0,
            at(21, 9, i, 0),
        );
    }
    // one hit of another session, older: must make the cut
    insert_observation(
        &mut conn,
        &NewObservation {
            memory_session_id: "s2".into(),
            project: PROJ.into(),
            obs_type: "bugfix".into(),
            title: "login timeout elsewhere".into(),
            narrative: Some("other session".into()),
            prompt_number: 1,
            created_at_epoch: Some(at(20, 9, 0, 0)),
            ..Default::default()
        },
    )
    .unwrap();
    let out = recall_block(&conn, Some(PROJ), "login timeout same as last time", 0);
    let s1 = out.matches("login timeout fix").count();
    assert_eq!(s1, 2, "{out}");
    assert!(out.contains("login timeout elsewhere"), "{out}");
}
