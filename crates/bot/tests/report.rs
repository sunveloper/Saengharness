//! Daily progress report. Deterministic: state in, markdown
//! out, no model call. Fixed hierarchy: progress (≤ 8 per repo) / risks & blockers / next actions
//! / evidence last.

use std::sync::{Arc, Mutex};

use bot::report::{
    self, Acceptance, Daily, Gate, MESSAGE_MAX_CHARS, Outcome, PROGRESS_MAX, Repo, Sources, Turn,
};
use chrono::{Local, TimeZone};
use serde_json::json;

const T0: i64 = 1_800_000_000;
const DAY: i64 = 86_400;

fn turn(prompt: &str, status: &str, job: &str) -> Turn {
    Turn {
        job_id: job.to_owned(),
        repo_key: String::new(),
        backend: Some("claude".to_owned()),
        status: status.to_owned(),
        ts: T0 + 10,
        prompt: prompt.to_owned(),
        tokens: json!({}),
    }
}

fn done(prompt: &str) -> Turn {
    turn(prompt, "done", "j1")
}

fn with_tokens(mut turn: Turn, tokens: serde_json::Value) -> Turn {
    turn.tokens = tokens;
    turn
}

fn repo(turns: Vec<Turn>) -> Repo {
    Repo {
        label: "acme/app".to_owned(),
        acceptance: Vec::new(),
        turns,
        gates: Vec::new(),
    }
}

fn item(id: &str, text: &str, met_at: Option<i64>) -> Acceptance {
    Acceptance {
        id: id.to_owned(),
        text: text.to_owned(),
        met: met_at.is_some(),
        met_at,
    }
}

fn build(repos: &[Repo], health: &[String]) -> Option<String> {
    report::build_report(repos, health, T0, T0 + DAY)
}

// ── the builder ────────────────────────────────────────────────────

#[test]
fn nothing_happened_means_no_report() {
    assert_eq!(build(&[], &[]), None);
    assert_eq!(build(&[repo(Vec::new())], &[]), None);
}

#[test]
fn sections_come_in_the_fixed_order() {
    let mut r = repo(vec![done("add tests"), turn("fix bug", "error", "j2")]);
    r.acceptance = vec![item("a1", "state", Some(T0 + 5)), item("a2", "card", None)];
    r.gates = vec![Gate {
        channel_id: 7,
        question: "Which DB?".to_owned(),
    }];
    let text = build(&[r], &["disk: 200 MB free".to_owned()]).expect("report");
    let order: Vec<usize> = ["Progress", "Risks", "Next", "Evidence"]
        .iter()
        .map(|h| text.find(h).expect(h))
        .collect();
    let mut sorted = order.clone();
    sorted.sort_unstable();
    assert_eq!(order, sorted);
    let (progress, rest) = text.split_once("Risks").expect("risks");
    let (risks, rest) = rest.split_once("Next").expect("next");
    let (next, evidence) = rest.split_once("Evidence").expect("evidence");
    assert!(progress.contains("a1"), "{text}");
    assert!(risks.contains("⏸ <#7> Which DB?"), "{text}");
    assert!(risks.contains("disk: 200 MB free"), "{text}");
    assert!(next.contains("a2: card"), "{text}");
    assert!(evidence.contains("j2"), "{text}");
}

#[test]
fn progress_is_capped_at_eight_per_repo() {
    let turns = (0..20)
        .map(|i| turn(&format!("task {i}"), "done", &format!("j{i}")))
        .collect();
    let text = build(&[repo(turns)], &[]).expect("report");
    let progress = text.split("Risks").next().expect("progress");
    assert_eq!(progress.matches("• ").count(), PROGRESS_MAX);
    assert!(progress.contains("+12"), "{progress}");
}

#[test]
fn only_met_items_inside_the_window_count_as_progress() {
    let mut r = repo(vec![done("t")]);
    r.acceptance = vec![
        item("a1", "old", Some(T0 - 999)),
        item("a2", "new", Some(T0 + 1)),
    ];
    let text = build(&[r], &[]).expect("report");
    let progress = text.split("Risks").next().expect("progress");
    assert!(
        progress.contains("a2") && !progress.contains("a1"),
        "{progress}"
    );
}

#[test]
fn a_met_item_alone_makes_a_repo_active() {
    let mut r = repo(Vec::new());
    r.acceptance = vec![item("a1", "met", Some(T0 + 1))];
    assert!(build(&[r], &[]).is_some());
}

#[test]
fn repos_are_capped_and_the_message_fits_discord() {
    let repos: Vec<Repo> = (0..9)
        .map(|i| {
            let mut r = repo(
                (0..8)
                    .map(|k| turn(&"x".repeat(300), "done", &format!("j{i}-{k}")))
                    .collect(),
            );
            r.label = format!("r/{i}");
            r
        })
        .collect();
    let text = build(&repos, &[]).expect("report");
    assert!(text.chars().count() <= MESSAGE_MAX_CHARS, "{}", text.len());
    assert!(!text.contains("r/8"), "{text}");
}

#[test]
fn failed_turn_repeated_is_a_risk() {
    let turns = vec![turn("deploy", "error", "a"), turn("deploy", "error", "b")];
    let text = build(&[repo(turns)], &[]).expect("report");
    let risks = text
        .split("Risks")
        .nth(1)
        .and_then(|r| r.split("Next").next())
        .expect("risks");
    assert!(risks.contains("❌ deploy ×2"), "{risks}");
}

// ── the cache line ────────────────────────────────────────────────────

#[test]
fn cache_line_none_without_cache_fields() {
    assert_eq!(report::cache_line(&[]), None);
    assert_eq!(report::cache_line(&[done("t")]), None);
    let badge = with_tokens(done("t"), json!({"badge": "1.2k toks", "billed": 1200}));
    assert_eq!(report::cache_line(&[badge]), None);
    let read = with_tokens(done("t"), json!({"cache_read": 900}));
    assert!(report::cache_line(&[read]).is_some());
}

#[test]
fn cache_line_computes_hit_and_low_turns() {
    let turns = [
        with_tokens(
            done("a"),
            json!({"cache_read": 900, "cache_write": 50, "input": 50}),
        ),
        with_tokens(
            done("b"),
            json!({"cache_read": 100, "cache_write": 400, "input": 500}),
        ),
    ];
    assert_eq!(
        report::cache_line(&turns).as_deref(),
        Some(
            "  cache: hit 50% (read 1.0k / written 450 / uncached 550) over 2 turns — 1 turns below 50%"
        )
    );
}

#[test]
fn cache_line_skips_zero_total_turns() {
    let zero = with_tokens(done("z"), json!({"cache_read": 0}));
    assert_eq!(report::cache_line(std::slice::from_ref(&zero)), None);
    let line = report::cache_line(&[
        zero,
        with_tokens(done("a"), json!({"cache_read": 900, "input": 100})),
    ]);
    assert_eq!(
        line.as_deref(),
        Some(
            "  cache: hit 90% (read 900 / written 0 / uncached 100) over 1 turns — 0 turns below 50%"
        )
    );
}

#[test]
fn evidence_section_shows_cache_line() {
    let r = repo(vec![
        with_tokens(
            done("cache hit"),
            json!({"cache_read": 900, "cache_write": 50, "input": 50}),
        ),
        with_tokens(
            turn("cache miss", "error", "j2"),
            json!({"cache_read": 100, "cache_write": 400, "input": 500}),
        ),
        done("pre-tokens"),
    ]);
    let text = build(&[r], &[]).expect("report");
    let evidence: Vec<&str> = text
        .split("## Evidence")
        .nth(1)
        .expect("evidence")
        .lines()
        .collect();
    let at = evidence
        .iter()
        .position(|l| l.starts_with("acme/app:"))
        .expect("repo line");
    assert_eq!(
        evidence[at + 1],
        "  cache: hit 50% (read 1.0k / written 450 / uncached 550) over 2 turns — 1 turns below 50%"
    );
    assert_eq!(
        evidence.iter().filter(|l| l.contains("cache: hit")).count(),
        1
    );
}

#[test]
fn token_counts_are_compact() {
    assert_eq!(report::format_tokens(900), "900");
    assert_eq!(report::format_tokens(4523), "4.5k");
    assert_eq!(report::format_tokens(1_200_000), "1.2M");
}

// ── scheduling ─────────────────────────────────────────────────────

fn local(y: i32, mo: u32, d: u32, h: u32, mi: u32) -> i64 {
    Local
        .with_ymd_and_hms(y, mo, d, h, mi, 0)
        .earliest()
        .expect("local time")
        .timestamp()
}

#[test]
fn reset_boundary_is_the_most_recent_six_am() {
    assert_eq!(
        report::last_reset_at(local(2026, 9, 24, 5, 59)),
        local(2026, 9, 23, 6, 0)
    );
    assert_eq!(
        report::last_reset_at(local(2026, 9, 24, 6, 0)),
        local(2026, 9, 24, 6, 0)
    );
    assert_eq!(
        report::last_reset_at(local(2026, 9, 24, 23, 0)),
        local(2026, 9, 24, 6, 0)
    );
    assert_eq!(
        report::next_reset_at(local(2026, 9, 24, 5, 59)),
        local(2026, 9, 24, 6, 0)
    );
    assert_eq!(
        report::next_reset_at(local(2026, 9, 24, 6, 0)),
        local(2026, 9, 25, 6, 0)
    );
    assert_eq!(
        report::next_reset_at(local(2026, 9, 30, 23, 0)),
        local(2026, 10, 1, 6, 0)
    );
}

fn open(dir: &tempfile::TempDir) -> rusqlite::Connection {
    common::store::open(
        &dir.path().join("bot.db"),
        &[bot::MIGRATIONS, memory::MIGRATIONS],
    )
    .expect("open bot.db")
}

#[test]
fn the_button_is_used_until_the_next_six_am() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut conn = open(&dir);
    assert!(!report::used_today(&conn, local(2026, 9, 24, 10, 0)));
    report::remember_report(&mut conn, local(2026, 9, 24, 7, 0)).expect("remember");
    assert!(report::used_today(&conn, local(2026, 9, 24, 23, 0)));
    assert!(report::used_today(&conn, local(2026, 9, 25, 5, 59)));
    assert!(!report::used_today(&conn, local(2026, 9, 25, 6, 0)));
    // Pressed before 06:00: that slot belongs to the day before.
    report::remember_report(&mut conn, local(2026, 9, 25, 5, 0)).expect("remember");
    assert!(!report::used_today(&conn, local(2026, 9, 25, 6, 1)));
}

#[test]
fn last_report_is_remembered_so_a_restart_does_not_resend() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut conn = open(&dir);
    assert_eq!(report::last_report_at(&conn), None);
    report::remember_report(&mut conn, T0).expect("remember");
    drop(conn);
    assert_eq!(report::last_report_at(&open(&dir)), Some(T0));
}

type Sent = Arc<Mutex<Vec<String>>>;

fn daily(dir: &tempfile::TempDir, collect: report::Collect) -> (Daily, Sent) {
    (
        Daily::new(open(dir), collect),
        Arc::new(Mutex::new(Vec::new())),
    )
}

async fn press(daily: &Daily, sent: &Sent, now: i64) -> Outcome {
    let sink = sent.clone();
    daily
        .run_once(now, move |text| {
            sink.lock().expect("sent").push(text);
            async { Ok(()) }
        })
        .await
}

#[tokio::test]
async fn run_once_posts_and_remembers() {
    let dir = tempfile::tempdir().expect("temp dir");
    let windows = Arc::new(Mutex::new(Vec::new()));
    let seen = windows.clone();
    let (daily, sent) = daily(
        &dir,
        Box::new(move |since, until| {
            seen.lock().expect("windows").push((since, until));
            Ok((vec![repo(vec![done("t")])], Vec::new()))
        }),
    );
    assert_eq!(press(&daily, &sent, T0 + DAY).await, Outcome::Posted);
    let sent = sent.lock().expect("sent");
    assert_eq!(sent.len(), 1);
    assert!(sent[0].contains("Progress"), "{}", sent[0]);
    assert_eq!(report::last_report_at(&open(&dir)), Some(T0 + DAY));
    // No earlier report: the window is the last 24 h.
    assert_eq!(*windows.lock().expect("windows"), [(T0, T0 + DAY)]);
}

#[tokio::test]
async fn the_window_starts_at_the_last_report() {
    let dir = tempfile::tempdir().expect("temp dir");
    report::remember_report(&mut open(&dir), T0 - 5).expect("remember");
    let windows = Arc::new(Mutex::new(Vec::new()));
    let seen = windows.clone();
    let (daily, sent) = daily(
        &dir,
        Box::new(move |since, until| {
            seen.lock().expect("windows").push((since, until));
            Ok((Vec::new(), Vec::new()))
        }),
    );
    press(&daily, &sent, T0 + DAY).await;
    assert_eq!(*windows.lock().expect("windows"), [(T0 - 5, T0 + DAY)]);
}

#[tokio::test]
async fn an_empty_window_posts_nothing_and_keeps_the_slot() {
    let dir = tempfile::tempdir().expect("temp dir");
    let (daily, sent) = daily(&dir, Box::new(|_, _| Ok((Vec::new(), Vec::new()))));
    assert_eq!(press(&daily, &sent, T0).await, Outcome::Empty);
    assert!(sent.lock().expect("sent").is_empty());
    assert_eq!(report::last_report_at(&open(&dir)), None);
}

#[tokio::test]
async fn a_crashing_builder_says_so_instead_of_going_quiet() {
    let dir = tempfile::tempdir().expect("temp dir");
    let (daily, sent) = daily(&dir, Box::new(|_, _| Err("store locked".to_owned())));
    assert_eq!(press(&daily, &sent, T0).await, Outcome::Failed);
    let sent = sent.lock().expect("sent");
    assert_eq!(sent.len(), 1);
    assert!(
        sent[0].contains("store locked") && sent[0].contains("ไม่สำเร็จ"),
        "{}",
        sent[0]
    );
    assert_eq!(report::last_report_at(&open(&dir)), None);
}

// ── collecting ─────────────────────────────────────────────────────

fn insert_turn(conn: &rusqlite::Connection, job: &str, repo_key: &str, ts: i64, prompt: &str) {
    conn.execute(
        "INSERT INTO registry_turns (job_id, channel_id, repo_key, backend, status, ts, prompt,
             result, is_new_thread, followup_attempt, repo_map_chars, carryover_chars,
             memory_chars, usable_for_instruction, signature, created_at, updated_at, tokens)
         VALUES (?1, 1, ?2, 'claude', 'done', ?3, ?4, '', 0, 0, 0, 0, 0, 1, '', 0, 0,
             '{\"cache_read\": 5}')",
        rusqlite::params![job, repo_key, ts, prompt],
    )
    .expect("insert turn");
}

#[test]
fn collect_groups_turns_by_repo_with_goal_gates_and_health() {
    let dir = tempfile::tempdir().expect("temp dir");
    let conn = open(&dir);
    let app = "git:github.com/acme/app";
    insert_turn(&conn, "j1", app, T0 + 1, "a");
    insert_turn(&conn, "j2", app, T0 + 2, "b");
    insert_turn(&conn, "j3", "git:github.com/acme/other", T0 + 3, "c");
    insert_turn(&conn, "j4", "", T0 + 4, "no repo");
    insert_turn(&conn, "j5", app, T0 - 1, "before the window");
    insert_turn(&conn, "j6", app, T0 + DAY, "at the window's end");
    let sources = Sources {
        goal: Box::new(|key| {
            if key == "git:github.com/acme/app" {
                vec![item("a1", "x", None)]
            } else {
                Vec::new()
            }
        }),
        gates: Box::new(|key| {
            if key == "git:github.com/acme/app" {
                vec![Gate {
                    channel_id: 7,
                    question: "Which DB?".to_owned(),
                }]
            } else {
                Vec::new()
            }
        }),
        health: Box::new(|| vec!["disk: low".to_owned()]),
    };
    let (repos, health) = report::collect(&conn, &sources, T0, T0 + DAY).expect("collect");
    let labels: Vec<&str> = repos.iter().map(|r| r.label.as_str()).collect();
    assert_eq!(labels, ["github.com/acme/app", "github.com/acme/other"]);
    let jobs: Vec<&str> = repos[0].turns.iter().map(|t| t.job_id.as_str()).collect();
    assert_eq!(jobs, ["j1", "j2"]);
    assert_eq!(repos[0].turns[0].tokens["cache_read"], 5);
    assert_eq!(repos[0].acceptance[0].id, "a1");
    assert_eq!(repos[0].gates[0].question, "Which DB?");
    assert_eq!(health, ["disk: low"]);
}
