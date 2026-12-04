//! Owner gates (M6.1): the SQLite `gates` store, the `SAENGHARNESS_GATE` marker, ask_user to a
//! durable gate, the resume prompt, the per-turn block, the no-burn rule and gone threads.
//! Repo keys are passed resolved (`""` = no repo), so no `goal_repo_key` monkeypatch is needed.

use std::collections::HashMap;
use std::path::Path;

use bot::gate::{
    self, GATE_CONTRACT, GateStore, KEEP_CLOSED, MARKER, OPTION_MAX_CHARS, OPTIONS_MAX,
    QUESTION_MAX_CHARS, RESUME_MAX_CHARS, Status,
};
use bot::jobs::followup::{followup_source, owner_must_answer};
use serde_json::json;
use tempfile::TempDir;

const KEY: &str = "github.com/sunveloper/example";
const OTHER: &str = "github.com/other/repo";

fn db(dir: &Path) -> rusqlite::Connection {
    common::store::open(&dir.join("bot.db"), &[bot::MIGRATIONS]).expect("open bot.db")
}

fn store() -> (TempDir, GateStore) {
    let tmp = tempfile::tempdir().unwrap();
    let store = GateStore::new(db(tmp.path()));
    (tmp, store)
}

fn opts(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

fn status_of(store: &GateStore, key: &str, id: &str) -> Status {
    store
        .all(key)
        .into_iter()
        .find(|g| g.id == id)
        .expect("gate kept")
        .status
}

// ── gate store ────────────────────────────────────────────────────────

#[test]
fn open_and_read_back() {
    let (_tmp, s) = store();
    let gate = s
        .open(
            KEY,
            7,
            "Which DB?",
            &opts(&["sqlite", "postgres"]),
            "owner picks a DB",
            "",
        )
        .unwrap();
    assert_eq!(gate.id, "g1");
    assert_eq!(gate.status, Status::Open);
    assert_eq!(gate.options, ["sqlite", "postgres"]);
    assert_eq!(gate.resume_when, "owner picks a DB");
    assert!(gate.created_at > 0 && gate.answer.is_none());
    assert_eq!(s.get_open(KEY, 7), Some(gate));
    assert_eq!(s.get_open(KEY, 8), None);
}

#[test]
fn gates_live_in_the_bot_db() {
    let (tmp, s) = store();
    s.open(KEY, 7, "q?", &[], "", "").unwrap();
    let n: i64 = db(tmp.path())
        .query_row(
            "SELECT COUNT(*) FROM gates WHERE repo_key = ?1",
            [KEY],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(n, 1);
}

#[test]
fn survives_a_restart() {
    let (tmp, s) = store();
    s.open(KEY, 7, "q?", &opts(&["a"]), "", "").unwrap();
    drop(s);
    let reopened = GateStore::new(db(tmp.path()));
    assert_eq!(reopened.get_open(KEY, 7).unwrap().question, "q?");
}

#[test]
fn one_open_gate_per_thread_newer_supersedes() {
    let (_tmp, s) = store();
    let first = s.open(KEY, 7, "first?", &[], "", "").unwrap();
    let second = s.open(KEY, 7, "second?", &[], "", "").unwrap();
    assert_eq!(second.id, "g2");
    assert_eq!(s.get_open(KEY, 7).unwrap().id, "g2");
    assert_eq!(status_of(&s, KEY, &first.id), Status::Superseded);
}

#[test]
fn threads_have_their_own_gates() {
    let (_tmp, s) = store();
    s.open(KEY, 7, "a?", &[], "", "").unwrap();
    s.open(KEY, 8, "b?", &[], "", "").unwrap();
    let channels: Vec<u64> = s.open_gates(KEY).iter().map(|g| g.channel_id).collect();
    assert_eq!(channels, [7, 8]);
}

#[test]
fn resolve_records_the_answer_once() {
    let (_tmp, s) = store();
    let gate = s.open(KEY, 7, "q?", &opts(&["x", "y"]), "", "").unwrap();
    let done = s.resolve(KEY, &gate.id, "y").unwrap();
    assert_eq!(done.status, Status::Resolved);
    assert_eq!(done.answer.as_deref(), Some("y"));
    assert!(done.resolved_at.unwrap() >= done.created_at);
    assert_eq!(s.get_open(KEY, 7), None);
    // A second resolve (double click, reply racing a button) changes nothing.
    assert_eq!(s.resolve(KEY, &gate.id, "x"), None);
    let kept = s.all(KEY).into_iter().find(|g| g.id == gate.id).unwrap();
    assert_eq!(kept.answer.as_deref(), Some("y"));
}

#[test]
fn resolve_rejects_a_blank_answer_and_unknown_ids() {
    let (_tmp, s) = store();
    let gate = s.open(KEY, 7, "q?", &[], "", "").unwrap();
    assert_eq!(s.resolve(KEY, &gate.id, "   "), None);
    assert_eq!(s.resolve(KEY, "g99", "x"), None);
    assert!(s.get_open(KEY, 7).is_some());
}

#[test]
fn gates_never_expire_on_their_own() {
    // Parked means parked: no timeout turns a gate into a resolved one.
    let (tmp, s) = store();
    let gate = s.open(KEY, 7, "q?", &[], "", "").unwrap();
    db(tmp.path())
        .execute("UPDATE gates SET created_at = 1", [])
        .unwrap();
    assert_eq!(s.get_open(KEY, 7).unwrap().id, gate.id);
}

#[test]
fn input_is_validated_and_capped() {
    let (_tmp, s) = store();
    assert!(s.open(KEY, 7, "  ", &[], "", "").is_err());
    assert!(s.open("", 7, "q?", &[], "", "").is_err());
    let mut options = vec!["o".repeat(500), String::new()];
    options.extend((0..30).map(|i| format!("opt{i}")));
    let gate = s
        .open(KEY, 7, &"q".repeat(5_000), &options, &"r".repeat(5_000), "")
        .unwrap();
    assert!(gate.question.chars().count() <= QUESTION_MAX_CHARS);
    assert!(gate.resume_when.chars().count() <= RESUME_MAX_CHARS);
    assert_eq!(gate.options.len(), OPTIONS_MAX);
    assert!(
        gate.options
            .iter()
            .all(|o| !o.trim().is_empty() && o.chars().count() <= OPTION_MAX_CHARS)
    );
}

#[test]
fn closed_gates_are_pruned() {
    let (_tmp, s) = store();
    for i in 0..KEEP_CLOSED + 10 {
        let g = s.open(KEY, 7, &format!("q{i}?"), &[], "", "").unwrap();
        s.resolve(KEY, &g.id, "ok").unwrap();
    }
    s.open(KEY, 7, "still open?", &[], "", "").unwrap();
    let gates = s.all(KEY);
    let closed = gates.iter().filter(|g| g.status != Status::Open).count();
    assert_eq!(closed, KEEP_CLOSED);
    let open = s.get_open(KEY, 7).unwrap();
    assert_eq!(open.question, "still open?");
    // ids keep counting up after pruning — never reused.
    assert_eq!(open.id, format!("g{}", KEEP_CLOSED + 11));
}

#[test]
fn a_damaged_row_reads_as_no_gate() {
    let (tmp, s) = store();
    s.open(KEY, 7, "q?", &[], "", "").unwrap();
    db(tmp.path())
        .execute("UPDATE gates SET options = '{nope'", [])
        .unwrap();
    assert_eq!(s.open_gates(KEY), []);
    assert_eq!(s.get_open(KEY, 7), None);
}

#[test]
fn open_gates_everywhere_spans_repos() {
    let (_tmp, s) = store();
    s.open(KEY, 7, "a?", &[], "", "").unwrap();
    s.open(OTHER, 9, "b?", &[], "", "").unwrap();
    let mut found: Vec<(String, u64)> = s
        .open_everywhere()
        .into_iter()
        .map(|g| (g.repo_key, g.channel_id))
        .collect();
    found.sort();
    assert_eq!(found, [(OTHER.to_string(), 9), (KEY.to_string(), 7)]);
}

#[test]
fn close_for_thread_closes_only_that_threads_open_gates() {
    let (_tmp, s) = store();
    s.open(KEY, 7, "a?", &[], "", "").unwrap();
    let answered = s.open(KEY, 7, "b?", &[], "", "").unwrap(); // supersedes a?
    s.resolve(KEY, &answered.id, "yes").unwrap();
    s.open(OTHER, 7, "c?", &[], "", "").unwrap();
    s.open(KEY, 8, "d?", &[], "", "").unwrap();
    assert_eq!(s.close_for_thread(7), 1);
    let left: Vec<(String, u64)> = s
        .open_everywhere()
        .into_iter()
        .map(|g| (g.repo_key, g.channel_id))
        .collect();
    assert_eq!(left, [(KEY.to_string(), 8)]);
    let statuses: HashMap<String, Status> = s
        .all(KEY)
        .into_iter()
        .chain(s.all(OTHER))
        .map(|g| (g.question, g.status))
        .collect();
    let want: HashMap<String, Status> = [
        ("a?", Status::Superseded),
        ("b?", Status::Resolved),
        ("c?", Status::Closed),
        ("d?", Status::Open),
    ]
    .into_iter()
    .map(|(q, st)| (q.to_string(), st))
    .collect();
    assert_eq!(statuses, want);
    assert_eq!(s.close_for_thread(7), 0);
}

#[test]
fn gate_notice_letters_options() {
    let (_tmp, s) = store();
    let gate = s
        .open(KEY, 7, "Which DB?", &opts(&["sqlite", "postgres"]), "", "")
        .unwrap();
    let notice = gate::gate_notice(Some(&gate)).unwrap();
    assert!(notice.contains("\nตัวเลือก:"));
    assert!(notice.contains("\nA. sqlite") && notice.contains("\nB. postgres"));
    // No gate → no notice, and option-less gates skip the block entirely.
    assert_eq!(gate::gate_notice(None), None);
    let bare = s.open(KEY, 8, "no options?", &[], "", "").unwrap();
    assert!(!gate::gate_notice(Some(&bare)).unwrap().contains("ตัวเลือก"));
}

#[test]
fn option_text_drops_only_its_own_letter() {
    assert_eq!(gate::option_text(0, "A: sqlite"), "sqlite");
    assert_eq!(gate::option_text(1, "(B) postgres"), "postgres");
    assert_eq!(gate::option_text(0, "B. other"), "B. other");
    assert_eq!(gate::option_text(0, "A."), "A.");
}

#[test]
fn gate_contract_asks_owner_language() {
    assert!(GATE_CONTRACT.contains("in the same language you use to reply to the owner"));
    assert!(GATE_CONTRACT.contains("only the JSON keys stay in English"));
    // The contract text itself stays English.
    assert!(
        GATE_CONTRACT.contains("the card shows it in full and the button shows only its letter")
    );
    assert!(GATE_CONTRACT.contains(&format!("{MARKER} {{\"question\"")));
}

// ── gate flow: the marker ────────────────────────────────────────

#[test]
fn marker_opens_a_gate_and_is_stripped() {
    let (_tmp, s) = store();
    let reply = format!(
        "Two ways to do this.\n{MARKER} {{\"question\": \"Which DB?\", \"options\": [\"sqlite\", \"postgres\"], \"resume_when\": \"owner picks\"}}"
    );
    let (text, gate) = s.apply_markers(&reply, KEY, 7);
    let gate = gate.unwrap();
    assert_eq!(text, "Two ways to do this.");
    assert_eq!(gate.question, "Which DB?");
    assert_eq!(gate.options, ["sqlite", "postgres"]);
    assert_eq!(s.get_open(KEY, 7).unwrap().id, gate.id);
}

#[test]
fn garbage_or_no_repo_opens_nothing() {
    let (_tmp, s) = store();
    let none = |t: String, key: &str| s.apply_markers(&t, key, 7);
    assert_eq!(none(format!("a\n{MARKER} {{nope"), KEY), ("a".into(), None));
    assert_eq!(
        none(format!("a\n{MARKER} {{\"question\": \"q?\"}}"), ""),
        ("a".into(), None)
    );
    assert_eq!(
        none(format!("a\n{MARKER} {{\"options\": [\"x\"]}}"), KEY),
        ("a".into(), None)
    );
    assert_eq!(s.open_gates(KEY), []);
}

#[test]
fn text_without_marker_is_untouched() {
    let (_tmp, s) = store();
    assert_eq!(s.apply_markers("  hi  ", KEY, 7), ("  hi  ".into(), None));
}

#[test]
fn first_valid_marker_wins_and_carries_its_kind() {
    let (_tmp, s) = store();
    let reply = format!(
        "x\n{MARKER} {{\"options\": []}}\n{MARKER} {{\"question\": \"Retry?\", \"options\": [\"yes\", 2], \"kind\": \"budget\"}}\n{MARKER} {{\"question\": \"third\"}}"
    );
    let (text, gate) = s.apply_markers(&reply, KEY, 7);
    let gate = gate.unwrap();
    assert_eq!(text, "x");
    assert_eq!(
        (gate.question.as_str(), gate.kind.as_str()),
        ("Retry?", "budget")
    );
    assert_eq!(gate.options, ["yes", "2"]);
    assert_eq!(s.open_gates(KEY).len(), 1);
}

// ── harness ask_user → durable gate ──────────────────────────────────

#[test]
fn ask_events_open_a_gate_from_the_first_question() {
    let (_tmp, s) = store();
    let events = [
        json!({"questions": [{"question": "  "}]}),
        json!({"questions": [
            {"question": "Which DB?", "options": [{"label": "sqlite"}, "postgres", {"label": ""}]},
            {"question": "later"}
        ]}),
    ];
    let gate = s.from_ask_events(KEY, 7, &events).unwrap();
    assert_eq!(gate.question, "Which DB?");
    assert_eq!(gate.options, ["sqlite", "postgres"]);
    // No repo: the caller keeps the non-durable ask card.
    assert_eq!(s.from_ask_events("", 8, &events), None);
    assert_eq!(s.from_ask_events(KEY, 8, &[json!({"questions": []})]), None);
}

/// Owner report 2026-11-11 (a card showed `A`/`B`/`C` with no explanation): the option's
/// `description` rides along with its label, the same `label (description)` the ask card renders
/// (`cards::option_line`). A blank or missing one reads as the bare label.
#[test]
fn ask_events_keep_each_options_description() {
    let (_tmp, s) = store();
    let events = [json!({"questions": [{
        "question": "Which design?",
        "options": [
            {"label": "A", "description": "name key from config"},
            {"label": "B", "description": ""},
            {"label": "C"}
        ]
    }]})];
    let gate = s.from_ask_events(KEY, 7, &events).unwrap();
    assert_eq!(gate.options, ["A (name key from config)", "B", "C"]);
    let text = bot::gate_card::card_text(&gate);
    assert!(text.contains("**A.** A (name key from config)"), "{text}");
}

// ── resuming ─────────────────────────────────────────────────────────

#[test]
fn owner_reply_resolves_and_gets_a_resume_block() {
    let (_tmp, s) = store();
    s.open(
        KEY,
        7,
        "Which DB?",
        &opts(&["sqlite", "postgres"]),
        "owner picks a DB",
        "",
    )
    .unwrap();
    let prompt = s.resume_prompt_for_reply(KEY, 7, "postgres please");
    assert!(prompt.ends_with("postgres please"));
    // A rollover seed lifts the block by these two lines (`claude::run::seed_then_prompt`).
    assert!(prompt.starts_with(gate::RESUME_HEADER), "{prompt}");
    assert!(
        prompt.contains(&format!("{}\n\npostgres please", gate::RESUME_END)),
        "{prompt}"
    );
    assert!(prompt.contains("Which DB?") && prompt.contains("owner picks a DB"));
    assert_eq!(s.get_open(KEY, 7), None);
    // The next message is an ordinary turn again.
    assert_eq!(s.resume_prompt_for_reply(KEY, 7, "thanks"), "thanks");
}

#[test]
fn reply_in_another_thread_does_not_resolve() {
    let (_tmp, s) = store();
    s.open(KEY, 7, "q?", &[], "", "").unwrap();
    assert_eq!(s.resume_prompt_for_reply(KEY, 8, "x"), "x");
    assert!(s.get_open(KEY, 7).is_some());
}

#[test]
fn button_answer_resolves_exactly_once() {
    let (_tmp, s) = store();
    let gate = s
        .open(KEY, 7, "Which DB?", &opts(&["sqlite"]), "", "")
        .unwrap();
    let prompt = s.resolve_and_prompt(KEY, &gate.id, "sqlite").unwrap();
    assert!(prompt.contains("Owner answer: sqlite") && prompt.ends_with("sqlite"));
    assert_eq!(s.resolve_and_prompt(KEY, &gate.id, "sqlite"), None);
}

#[test]
fn has_open_gate() {
    let (_tmp, s) = store();
    assert!(!s.has_open(KEY, 7));
    s.open(KEY, 7, "q?", &[], "", "").unwrap();
    assert!(s.has_open(KEY, 7));
    assert!(!s.has_open("", 7));
}

// ── the packet ───────────────────────────────────────────────────────

#[test]
fn open_gates_reach_every_turn_on_the_repo() {
    let (_tmp, s) = store();
    s.open(KEY, 7, "Which DB?", &opts(&["sqlite"]), "", "")
        .unwrap();
    s.open(KEY, 8, "Other?", &[], "", "").unwrap();
    let block = s.gates_block(KEY, Some(7)).unwrap();
    assert!(block.to_lowercase().contains("do not decide"));
    assert!(block.contains("- g1 (this thread): Which DB? (options: sqlite)"));
    assert!(block.contains("- g2 (another thread): Other?"));
    assert_eq!(s.gates_block(OTHER, Some(7)), None);
    assert_eq!(s.gates_block("", Some(7)), None);
}

#[test]
fn contract_and_blocks_are_english_only() {
    let (_tmp, s) = store();
    let gate = s.open(KEY, 7, "q?", &opts(&["a"]), "", "").unwrap();
    let fixed = format!(
        "{GATE_CONTRACT}{}{}",
        s.gates_block(KEY, Some(7)).unwrap(),
        gate::resume_block(&gate, "a")
    );
    assert!(
        !fixed
            .chars()
            .any(|c| ('\u{0e00}'..='\u{0e7f}').contains(&c))
    );
}

#[test]
fn owner_notice_shows_question_and_options() {
    let (_tmp, s) = store();
    let gate = s
        .open(KEY, 7, "Which DB?", &opts(&["sqlite", "postgres"]), "", "")
        .unwrap();
    let notice = gate::gate_notice(Some(&gate)).unwrap();
    assert!(
        notice.contains("Which DB?") && notice.contains("sqlite") && notice.contains("postgres")
    );
    assert!(notice.contains("รอ"));
}

// ── the no-burn rule ─────────────────────────────────────────────────

#[test]
fn followup_source_is_empty_while_a_gate_is_open() {
    let reply = "เอาต่อไหม"; // a keyword rule would auto-answer this with "ทำต่อไป"
    assert_eq!(followup_source(reply, false, true), "");
    assert_eq!(followup_source(reply, true, false), "");
    assert_eq!(followup_source(reply, false, false), reply);
}

#[test]
fn followup_source_is_empty_when_reply_offers_lettered_options() {
    let reply = "Pick one:\nA) keep the cache\nB) drop it\nเอาต่อไหม";
    assert_eq!(followup_source(reply, false, false), "");
    let report = "Done:\n1. fixed parser\n2. added test\nเอาต่อไหม";
    assert_eq!(followup_source(report, false, false), report);
}

#[test]
fn continue_mode_pauses_when_owner_must_answer() {
    for (reply, gate_open, expected) in [
        ("All green, pushed.", false, false),
        ("All green, pushed.", true, true),
        ("Should I also bump the version?", false, true),
        ("Options:\nA) merge\nB) rebase", false, true),
    ] {
        assert_eq!(owner_must_answer(reply, gate_open), expected, "{reply:?}");
    }
}

// ── gate thread gone ─────────────────────────────────────────────

#[tokio::test]
async fn startup_sweep_closes_only_gone_threads() {
    let (_tmp, s) = store();
    for thread in 1..=4u64 {
        s.open(KEY, thread, &format!("q{thread}?"), &[], "", "")
            .unwrap();
    }
    // 1 deleted, 2 archived, 3 a Discord blip (unknown), 4 open.
    let closed = gate::sweep_gone(&s, |thread| async move {
        match thread {
            1 | 2 => Some(true),
            3 => None,
            _ => Some(false),
        }
    })
    .await;
    assert_eq!(closed, 2);
    let mut left: Vec<u64> = s.open_everywhere().iter().map(|g| g.channel_id).collect();
    left.sort();
    assert_eq!(left, [3, 4]);
}

#[test]
fn thread_gone_event_closes_its_gate() {
    let (_tmp, s) = store();
    s.open(KEY, 5, "q?", &[], "", "").unwrap();
    s.open(KEY, 6, "q?", &[], "", "").unwrap();
    assert_eq!(s.close_for_thread(5), 1);
    let left: Vec<u64> = s.open_everywhere().iter().map(|g| g.channel_id).collect();
    assert_eq!(left, [6]);
}

/// ROADMAP2 M3: more than one kind hook (budget + orchestrator design); every hook sees every kind gate
/// and filters itself.
#[test]
fn every_answer_hook_sees_a_kind_gate() {
    use std::sync::{Arc, Mutex};
    let (_tmp, s) = store();
    let seen: Arc<Mutex<Vec<(&'static str, String)>>> = Arc::default();
    for name in ["budget", "design"] {
        let seen = seen.clone();
        s.set_answer_hook(Arc::new(move |g| {
            seen.lock().unwrap().push((name, g.kind.clone()))
        }));
    }
    let gate = s
        .open(KEY, 7, "q?", &["a".into()], "", "orchestrator_design")
        .unwrap();
    s.resolve(KEY, &gate.id, "a").unwrap();
    let plain = s.open(KEY, 7, "q2?", &[], "", "").unwrap();
    s.resolve(KEY, &plain.id, "x").unwrap();
    assert_eq!(
        *seen.lock().unwrap(),
        [
            ("budget", "orchestrator_design".to_owned()),
            ("design", "orchestrator_design".to_owned())
        ]
    );
}
