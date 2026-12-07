//! Repo goal store (M6.3). The goal is keyed by
//! repo identity, not by thread, and lives in SQLite (`goal`, `goal_items`, `goal_history`),
//! so a new thread on the same repo, on any backend, reads the same objective back.

use bot::goal::{
    ACCEPTANCE_MAX_CHARS, ACCEPTANCE_MAX_ITEMS, BOUNDARY_MAX_CHARS, CardRef, GoalError, Goals,
    LoopStep, OBJECTIVE_MAX_CHARS, Status, loop_step,
};
use tempfile::TempDir;

const KEY: &str = "github.com/sunveloper/example";

fn db(dir: &TempDir) -> std::path::PathBuf {
    dir.path().join("bot.db")
}

fn goals(dir: &TempDir) -> Goals {
    Goals::open(&db(dir), bot::goal::LOOP_CAP_DEFAULT).expect("open bot.db")
}

fn texts(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

#[test]
fn no_goal_reads_as_none() {
    let dir = TempDir::new().unwrap();
    let g = goals(&dir);
    assert!(g.get(KEY).is_none());
    assert!(g.get("").is_none());
}

#[test]
fn propose_writes_a_proposed_goal_with_ids() {
    let dir = TempDir::new().unwrap();
    let g = goals(&dir);
    let goal = g
        .propose(
            KEY,
            "Ship goal state",
            &texts(&["state layer", "card"]),
            "crates/ only",
            Some(7),
        )
        .unwrap();
    assert_eq!(goal.status, Status::Proposed);
    assert_eq!(goal.objective, "Ship goal state");
    assert_eq!(goal.boundary, "crates/ only");
    assert_eq!(goal.source_channel, Some(7));
    let items: Vec<(&str, &str, bool)> = goal
        .acceptance
        .iter()
        .map(|a| (a.id.as_str(), a.text.as_str(), a.met))
        .collect();
    assert_eq!(items, [("a1", "state layer", false), ("a2", "card", false)]);
    assert!(goal.updated_at > 0);
    assert_eq!(g.get(KEY), Some(goal));
}

#[test]
fn goal_rows_live_in_the_goal_tables() {
    let dir = TempDir::new().unwrap();
    goals(&dir)
        .propose(KEY, "x", &texts(&["one", "two"]), "", None)
        .unwrap();
    let conn = common::store::open(&db(&dir), &[bot::MIGRATIONS]).unwrap();
    let count = |sql: &str| -> i64 { conn.query_row(sql, [KEY], |r| r.get(0)).unwrap() };
    assert_eq!(count("SELECT COUNT(*) FROM goal WHERE repo_key = ?1"), 1);
    assert_eq!(
        count("SELECT COUNT(*) FROM goal_items WHERE repo_key = ?1"),
        2
    );
}

#[test]
fn survives_a_restart() {
    let dir = TempDir::new().unwrap();
    {
        let g = goals(&dir);
        g.propose(KEY, "durable", &texts(&["one"]), "", None)
            .unwrap();
        g.activate(KEY).unwrap();
    }
    let goal = goals(&dir).get(KEY).expect("goal after reopen");
    assert_eq!(goal.objective, "durable");
    assert_eq!(goal.status, Status::Active);
}

#[test]
fn activate_confirms_a_proposal() {
    let dir = TempDir::new().unwrap();
    let g = goals(&dir);
    g.propose(KEY, "x", &texts(&["a"]), "", None).unwrap();
    assert_eq!(g.activate(KEY).unwrap().unwrap().status, Status::Active);
    assert!(g.activate("github.com/none/none").unwrap().is_none());
}

#[test]
fn append_acceptance_continues_the_ids() {
    let dir = TempDir::new().unwrap();
    let g = goals(&dir);
    g.propose(KEY, "x", &texts(&["a", "b"]), "", None).unwrap();
    let goal = g.append_acceptance(KEY, "c").unwrap().unwrap();
    let ids: Vec<&str> = goal.acceptance.iter().map(|a| a.id.as_str()).collect();
    assert_eq!(ids, ["a1", "a2", "a3"]);
    assert!(g.append_acceptance(KEY, "   ").unwrap().is_none()); // blank is refused
}

#[test]
fn set_met_ticks_and_finishes_the_goal() {
    let dir = TempDir::new().unwrap();
    let g = goals(&dir);
    g.propose(KEY, "x", &texts(&["a", "b"]), "", None).unwrap();
    g.activate(KEY).unwrap();
    let goal = g.set_met(KEY, &texts(&["a1"]), true).unwrap().unwrap();
    let met: Vec<bool> = goal.acceptance.iter().map(|a| a.met).collect();
    assert_eq!(met, [true, false]);
    assert!(goal.acceptance[0].met_at.is_some());
    assert_eq!(goal.status, Status::Active);
    let goal = g.set_met(KEY, &texts(&["a2"]), true).unwrap().unwrap();
    assert_eq!(goal.status, Status::Done);
    // Unticking re-opens it.
    let goal = g.set_met(KEY, &texts(&["a2"]), false).unwrap().unwrap();
    assert_eq!(goal.status, Status::Active);
    assert!(goal.acceptance[1].met_at.is_none());
}

#[test]
fn set_met_ignores_unknown_ids() {
    let dir = TempDir::new().unwrap();
    let g = goals(&dir);
    g.propose(KEY, "x", &texts(&["a"]), "", None).unwrap();
    let before = g.get(KEY).unwrap();
    let goal = g
        .set_met(KEY, &texts(&["a9", "zz"]), true)
        .unwrap()
        .unwrap();
    assert_eq!(goal.acceptance, before.acceptance);
}

#[test]
fn a_proposal_never_finishes_by_ticking() {
    let dir = TempDir::new().unwrap();
    let g = goals(&dir);
    g.propose(KEY, "x", &texts(&["a"]), "", None).unwrap();
    let goal = g.set_met(KEY, &texts(&["a1"]), true).unwrap().unwrap();
    assert_eq!(goal.status, Status::Proposed);
}

#[test]
fn replacing_a_goal_archives_the_old_one() {
    let dir = TempDir::new().unwrap();
    let g = goals(&dir);
    g.propose(KEY, "first", &texts(&["a"]), "", None).unwrap();
    g.propose(KEY, "second", &texts(&["b"]), "", None).unwrap();
    assert_eq!(g.get(KEY).unwrap().objective, "second");
    let history = g.history(KEY);
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].reason, "replaced");
    assert_eq!(history[0].goal.objective, "first");
}

#[test]
fn a_new_proposal_keeps_the_repos_one_card() {
    let dir = TempDir::new().unwrap();
    let g = goals(&dir);
    g.propose(KEY, "first", &texts(&["a"]), "", None).unwrap();
    g.set_card_ref(KEY, 5, 9).unwrap();
    let goal = g.propose(KEY, "second", &texts(&["b"]), "", None).unwrap();
    let card = Some(CardRef {
        channel_id: 5,
        message_id: 9,
    });
    assert_eq!(goal.card, card);
    assert_eq!(g.get(KEY).unwrap().card, card);
    assert_eq!(g.repo_keys(), [KEY]);
}

#[test]
fn clear_archives_and_removes() {
    let dir = TempDir::new().unwrap();
    let g = goals(&dir);
    g.propose(KEY, "x", &texts(&["a"]), "", None).unwrap();
    assert!(g.clear(KEY, "cleared").unwrap());
    assert!(g.get(KEY).is_none());
    assert_eq!(g.history(KEY).last().unwrap().reason, "cleared");
    assert!(!g.clear(KEY, "cleared").unwrap()); // nothing left to clear
}

#[test]
fn input_is_validated_and_capped() {
    let dir = TempDir::new().unwrap();
    let g = goals(&dir);
    assert!(matches!(
        g.propose(KEY, "   ", &texts(&["a"]), "", None),
        Err(GoalError::Invalid(_))
    ));
    assert!(matches!(
        g.propose("", "x", &[], "", None),
        Err(GoalError::Invalid(_))
    ));
    let mut items = vec!["t".repeat(5_000), String::new(), "  ".to_string()];
    items.extend((0..30).map(|i| format!("item {i}")));
    let goal = g
        .propose(KEY, &"o".repeat(5_000), &items, &"b".repeat(5_000), None)
        .unwrap();
    assert!(goal.objective.chars().count() <= OBJECTIVE_MAX_CHARS);
    assert!(goal.boundary.chars().count() <= BOUNDARY_MAX_CHARS);
    assert!(
        goal.acceptance
            .iter()
            .all(|a| a.text.chars().count() <= ACCEPTANCE_MAX_CHARS)
    );
    assert!(goal.acceptance.iter().all(|a| !a.text.trim().is_empty())); // blanks dropped
    assert_eq!(goal.acceptance.len(), ACCEPTANCE_MAX_ITEMS);
}

#[test]
fn append_stops_at_the_item_cap() {
    let dir = TempDir::new().unwrap();
    let g = goals(&dir);
    let items: Vec<String> = (0..ACCEPTANCE_MAX_ITEMS).map(|n| format!("i{n}")).collect();
    g.propose(KEY, "x", &items, "", None).unwrap();
    assert!(g.append_acceptance(KEY, "one too many").unwrap().is_none());
}

#[test]
fn a_damaged_row_reads_as_no_goal() {
    let dir = TempDir::new().unwrap();
    let g = goals(&dir);
    g.propose(KEY, "x", &[], "", None).unwrap();
    g.propose(KEY, "y", &[], "", None).unwrap();
    let conn = common::store::open(&db(&dir), &[bot::MIGRATIONS]).unwrap();
    conn.execute("UPDATE goal_history SET goal = '{not json'", [])
        .unwrap();
    assert!(g.history(KEY).is_empty()); // unreadable history rows are skipped
    conn.execute("UPDATE goal SET status = 'weird'", [])
        .unwrap();
    assert!(g.get(KEY).is_none());
}

#[test]
fn repos_do_not_share_a_goal() {
    let dir = TempDir::new().unwrap();
    let g = goals(&dir);
    g.propose(KEY, "mine", &[], "", None).unwrap();
    assert!(g.get("github.com/other/repo").is_none());
}

#[test]
fn the_loop_starts_only_on_a_confirmed_goal_and_counts_its_turns() {
    let dir = TempDir::new().unwrap();
    let g = goals(&dir);
    g.propose(KEY, "Ship", &texts(&["a", "b"]), "", None)
        .unwrap();
    assert!(
        g.start_loop(KEY).unwrap().is_none(),
        "a proposal cannot loop"
    );
    g.activate(KEY).unwrap();
    let started = g.start_loop(KEY).unwrap().expect("loop started");
    assert!(started.loop_on);
    assert_eq!(started.continuations, 0);
    assert_eq!(started.loop_cap, bot::goal::LOOP_CAP_DEFAULT);
    let one = g.bump_continuation(KEY).unwrap().expect("counted");
    assert_eq!(one.continuations, 1);
    assert_eq!(g.get(KEY).unwrap().continuations, 1, "the count is durable");
}

#[test]
fn stopping_the_loop_keeps_the_goal_and_a_new_proposal_starts_clean() {
    let dir = TempDir::new().unwrap();
    let g = goals(&dir);
    g.propose(KEY, "Ship", &texts(&["a"]), "", None).unwrap();
    g.activate(KEY).unwrap();
    g.start_loop(KEY).unwrap().unwrap();
    g.bump_continuation(KEY).unwrap();
    assert!(g.stop_loop(KEY).unwrap());
    let goal = g.get(KEY).unwrap();
    assert!(!goal.loop_on);
    assert_eq!(goal.status, Status::Active);
    assert!(!g.stop_loop(KEY).unwrap(), "already off");
    g.propose(KEY, "Next", &texts(&["b"]), "", None).unwrap();
    let next = g.get(KEY).unwrap();
    assert!(!next.loop_on, "a new proposal starts clean");
    assert_eq!(next.continuations, 0);
}

#[test]
fn a_looping_goal_caps_at_the_cap_it_started_with() {
    let dir = TempDir::new().unwrap();
    let g = Goals::open(&db(&dir), 2).unwrap();
    g.propose(KEY, "Ship", &texts(&["a"]), "", None).unwrap();
    g.activate(KEY).unwrap();
    let goal = g.start_loop(KEY).unwrap().unwrap();
    assert_eq!(goal.loop_cap, 2);
    assert_eq!(loop_step(&goal), LoopStep::Continue);
    g.bump_continuation(KEY).unwrap();
    g.bump_continuation(KEY).unwrap();
    assert_eq!(loop_step(&g.get(KEY).unwrap()), LoopStep::Stop);
}

/// ROADMAP §2 cost guard: a loop's tokens = its owner thread's billed ledger tokens (input,
/// output, cache writes; cache reads free) since the loop started; the cap is reached at `>=`,
/// 0 = no cap, and the setting is clamped.
#[test]
fn the_loop_token_count_reads_the_owner_threads_ledger_rows_since_the_start() {
    use bot::turn_usage::Row;
    use common::usage::cost::Tokens;
    let row = |ts: i64, channel_id: u64, input: u64, cache_read: u64| Row {
        ts,
        channel_id,
        tokens: Tokens {
            input,
            output: 10,
            cache_read,
            cache_write_5m: 5,
            cache_write_1h: 1,
        },
        ..Row::default()
    };
    let rows = [
        row(99, 7, 1_000, 0),    // before the start
        row(100, 7, 100, 9_999), // counted: 100 + 10 + 5 + 1, cache read free
        row(150, 8, 1_000, 0),   // another thread
        row(200, 7, 200, 0),     // counted: 216
    ];
    assert_eq!(bot::goal::loop_tokens(&rows, 7, 100), 116 + 216);
    assert_eq!(bot::goal::loop_tokens(&rows, 7, 201), 0);
    assert!(bot::goal::over_token_cap(332, 332));
    assert!(!bot::goal::over_token_cap(331, 332));
    assert!(!bot::goal::over_token_cap(u64::MAX, 0), "0 = no cap");
    let dir = TempDir::new().unwrap();
    assert_eq!(goals(&dir).token_cap(), bot::goal::TOKEN_CAP_DEFAULT);
    assert_eq!(goals(&dir).with_token_cap(0).token_cap(), 0);
    assert_eq!(
        goals(&dir).with_token_cap(u64::MAX).token_cap(),
        bot::goal::TOKEN_CAP_MAX
    );
}

#[test]
fn loop_step_continues_only_while_items_are_open() {
    let dir = TempDir::new().unwrap();
    let g = goals(&dir);
    g.propose(KEY, "Ship", &texts(&["a", "b"]), "", None)
        .unwrap();
    g.activate(KEY).unwrap();
    let goal = g.start_loop(KEY).unwrap().unwrap();
    assert_eq!(loop_step(&goal), LoopStep::Continue);
    // Loop off: no step, even with items open.
    g.stop_loop(KEY).unwrap();
    assert_eq!(loop_step(&g.get(KEY).unwrap()), LoopStep::Stop);
    // Every item met: the resolved status is done and the loop reads off.
    g.start_loop(KEY).unwrap().unwrap();
    let ids = texts(&["a1", "a2"]);
    g.set_met(KEY, &ids, true).unwrap();
    let done = g.get(KEY).unwrap();
    assert_eq!(done.status, Status::Done);
    assert_eq!(loop_step(&done), LoopStep::Stop);
    // No acceptance items: nothing to verify, so no loop starts (owner 2026-11-14: `!goal add`).
    g.propose(KEY, "Bare objective", &[], "", None).unwrap();
    g.activate(KEY).unwrap();
    assert!(
        g.start_loop(KEY).unwrap().is_none(),
        "an item-less goal never loops"
    );
    assert_eq!(loop_step(&g.get(KEY).unwrap()), LoopStep::Stop);
    g.append_acceptance(KEY, "tests pass")
        .unwrap()
        .expect("item added");
    let looping = g
        .start_loop(KEY)
        .unwrap()
        .expect("loops once it has an item");
    assert_eq!(loop_step(&looping), LoopStep::Continue);
}

#[test]
fn a_started_loop_carries_its_deadline_and_stops_chaining_past_it() {
    let dir = TempDir::new().unwrap();
    let g = goals(&dir).with_loop_hours(3);
    g.propose(KEY, "Ship", &texts(&["a"]), "", None).unwrap();
    g.activate(KEY).unwrap();
    let before = bot::goal::now();
    let goal = g.start_loop(KEY).unwrap().unwrap();
    let until = goal.loop_until - before;
    assert!(
        (3 * 3600..=3 * 3600 + 5).contains(&until),
        "deadline {until}s from now"
    );
    assert_eq!(loop_step(&goal), LoopStep::Continue);
    // Past the deadline (the stored row, as after a night): no more chained turns.
    rusqlite::Connection::open(db(&dir))
        .unwrap()
        .execute("UPDATE goal SET loop_until = ?1", [before - 1])
        .unwrap();
    let late = g.get(KEY).unwrap();
    assert!(late.timed_out(bot::goal::now()) && late.loop_on);
    assert_eq!(loop_step(&late), LoopStep::Stop);
    // Hours clamp to 0..=LOOP_HOURS_MAX.
    let wide = goals(&dir).with_loop_hours(10_000);
    let goal = wide.start_loop(KEY).unwrap().unwrap();
    let hours = (goal.loop_until - bot::goal::now()) / 3600;
    assert!(hours >= i64::from(bot::goal::LOOP_HOURS_MAX) - 1, "{hours}");
}

/// Owner 2026-11-24: a loop started on the shipped defaults (no key in config.toml) has no turn
/// cap and no deadline (0 = unlimited); `Goals::open_with` is the boot wiring's one settings
/// reader, and an explicit value above the clamp lands on `LOOP_CAP_MAX`.
#[test]
fn a_loop_on_the_shipped_defaults_runs_unlimited() {
    let dir = TempDir::new().unwrap();
    let settings = |env: Vec<(&'static str, &'static str)>| {
        let env: std::collections::HashMap<_, _> = env.into_iter().collect();
        common::config::load(&dir.path().join("config.toml"), move |k| {
            env.get(k).map(|v| v.to_string())
        })
        .unwrap()
    };
    let g = Goals::open_with(&db(&dir), &settings(Vec::new())).unwrap();
    g.propose(KEY, "Ship it", &texts(&["a"]), "", None).unwrap();
    g.activate(KEY).unwrap();
    let goal = g.start_loop(KEY).unwrap().unwrap();
    assert_eq!(
        (goal.loop_cap, goal.loop_until),
        (0, 0),
        "no cap, no deadline"
    );
    assert!(goal.loop_started > 0);
    assert!(!goal.cap_spent() && !goal.timed_out(i64::MAX));
    assert_eq!(goal.cap_text(), "∞");
    // Far past the old 10000 cap the loop still chains.
    rusqlite::Connection::open(db(&dir))
        .unwrap()
        .execute("UPDATE goal SET continuations = 50000", [])
        .unwrap();
    let far = g.get(KEY).unwrap();
    assert_eq!(
        (far.loop_cap, far.continuations),
        (0, 50_000),
        "0 read back as 0"
    );
    assert_eq!(loop_step(&far), LoopStep::Continue);
    g.stop_loop(KEY).unwrap();
    // An explicit 0 in config.toml is unlimited too.
    let zero = Goals::open_with(
        &db(&dir),
        &settings(vec![
            ("SAENGHARNESS_GOAL_CONTINUATIONS", "0"),
            ("SAENGHARNESS_GOAL_MAX_HOURS", "0"),
        ]),
    )
    .unwrap();
    let goal = zero.start_loop(KEY).unwrap().unwrap();
    assert_eq!((goal.loop_cap, goal.loop_until), (0, 0));
    zero.stop_loop(KEY).unwrap();
    let wide = Goals::open_with(
        &db(&dir),
        &settings(vec![("SAENGHARNESS_GOAL_CONTINUATIONS", "50000")]),
    )
    .unwrap();
    assert_eq!(
        wide.start_loop(KEY).unwrap().unwrap().loop_cap,
        bot::goal::LOOP_CAP_MAX
    );
}

#[test]
fn failed_loop_turns_are_counted_and_a_chained_turn_resets_the_count() {
    let dir = TempDir::new().unwrap();
    let g = goals(&dir);
    g.propose(KEY, "Ship", &texts(&["a"]), "", None).unwrap();
    g.activate(KEY).unwrap();
    assert!(
        g.loop_error(KEY).unwrap().is_none(),
        "no loop, nothing counted"
    );
    g.start_loop(KEY).unwrap().unwrap();
    g.loop_error(KEY).unwrap().unwrap();
    assert_eq!(g.loop_error(KEY).unwrap().unwrap().loop_errors, 2);
    assert_eq!(g.get(KEY).unwrap().loop_errors, 2, "the count is durable");
    assert_eq!(g.bump_continuation(KEY).unwrap().unwrap().loop_errors, 0);
    g.loop_error(KEY).unwrap().unwrap();
    assert_eq!(
        g.start_loop(KEY).unwrap().unwrap().loop_errors,
        0,
        "a restart clears it"
    );
}

#[test]
fn a_failed_turn_waits_for_the_limit_reset_or_backs_off() {
    use bot::goal::retry_delay;
    let now = 1_000_000.0;
    // A parsed reset in 2 h: wait for it plus the 60 s grace.
    assert_eq!(retry_delay(1, Some(now + 7200.0), now), 7260);
    // No reset (or one already past): 2, 4, 8, 16 minutes, then 30 at most.
    assert_eq!(retry_delay(1, None, now), 120);
    assert_eq!(retry_delay(2, Some(now - 5.0), now), 240);
    assert_eq!(retry_delay(4, None, now), 960);
    assert_eq!(retry_delay(5, None, now), 1800);
    assert_eq!(retry_delay(40, None, now), 1800);
}

// ── easier !goal (owner 2026-11-18, gate: A+B+C+E) ─────────────────────

#[test]
fn one_set_message_carries_objective_items_and_boundary() {
    use bot::goal::parse_goal_set;
    let d = parse_goal_set(
        "Ship the card\nfor real\n- tests pass\n* docs\n  updated\n1. smoke green\n2) owner checks\nBoundary: crates/harness\n",
    );
    assert_eq!(d.objective, "Ship the card for real");
    assert_eq!(
        d.acceptance,
        ["tests pass", "docs updated", "smoke green", "owner checks"]
    );
    assert_eq!(d.boundary, "crates/harness");
    let thai = parse_goal_set("ทำ X\nขอบเขต: ห้ามแตะ db\n• ข้อแรก");
    assert_eq!(
        (thai.objective.as_str(), thai.boundary.as_str()),
        ("ทำ X", "ห้ามแตะ db")
    );
    assert_eq!(thai.acceptance, ["ข้อแรก"]);
    // One line stays the objective; a dash inside a word is not a bullet.
    let one = parse_goal_set("  fix the -v flag  ");
    assert_eq!(one.objective, "fix the -v flag");
    assert!(one.acceptance.is_empty() && one.boundary.is_empty());
    assert_eq!(parse_goal_set("-v flag").objective, "-v flag");
}

#[test]
fn a_draft_replaces_the_items_of_a_proposal_only() {
    let dir = TempDir::new().unwrap();
    let g = goals(&dir);
    assert!(
        g.draft_acceptance(KEY, &texts(&["x"])).unwrap().is_none(),
        "no goal"
    );
    g.propose(KEY, "Ship it", &texts(&["old"]), "", None)
        .unwrap();
    assert!(
        g.draft_acceptance(KEY, &texts(&[" ", ""]))
            .unwrap()
            .is_none(),
        "a blank draft changes nothing"
    );
    let many: Vec<String> = (0..20).map(|i| format!("item {i}")).collect();
    let goal = g.draft_acceptance(KEY, &many).unwrap().expect("drafted");
    assert_eq!(goal.status, Status::Proposed, "the owner still confirms");
    assert_eq!(goal.acceptance.len(), ACCEPTANCE_MAX_ITEMS);
    assert_eq!(goal.acceptance[0].id, "a1");
    assert_eq!(goal.acceptance[0].text, "item 0");
    g.activate(KEY).unwrap();
    assert!(
        g.draft_acceptance(KEY, &texts(&["late"]))
            .unwrap()
            .is_none(),
        "a confirmed goal takes no draft"
    );
    assert_eq!(g.get(KEY).unwrap().acceptance[0].text, "item 0");
}

#[test]
fn items_and_the_boundary_can_be_edited_and_removed() {
    let dir = TempDir::new().unwrap();
    let g = goals(&dir);
    assert!(g.remove_item(KEY, "a1").unwrap().is_none(), "no goal");
    assert!(g.set_boundary(KEY, "x").unwrap().is_none(), "no goal");
    g.propose(KEY, "Ship it", &texts(&["a", "b", "c"]), "", None)
        .unwrap();
    g.activate(KEY).unwrap();
    g.set_met(KEY, &texts(&["a1"]), true).unwrap();
    // Remove keeps the other ids (ticks refer to them); a new item takes max + 1.
    let goal = g.remove_item(KEY, "a2").unwrap().expect("removed");
    let ids: Vec<&str> = goal.acceptance.iter().map(|a| a.id.as_str()).collect();
    assert_eq!(ids, ["a1", "a3"]);
    assert!(g.remove_item(KEY, "a9").unwrap().is_none(), "unknown id");
    assert_eq!(
        g.append_acceptance(KEY, "d").unwrap().unwrap().acceptance[2].id,
        "a4"
    );
    // Edit rewrites the text and unticks a met item (its evidence was for the old text).
    let goal = g
        .edit_item(KEY, "a1", "  a, reworded ")
        .unwrap()
        .expect("edited");
    assert_eq!(goal.acceptance[0].text, "a, reworded");
    assert!(!goal.acceptance[0].met && goal.acceptance[0].met_at.is_none());
    assert!(
        g.edit_item(KEY, "a1", "   ").unwrap().is_none(),
        "blank text"
    );
    assert!(g.edit_item(KEY, "a9", "x").unwrap().is_none(), "unknown id");
    // Removing every open item settles a confirmed goal as done.
    g.set_met(KEY, &texts(&["a1"]), true).unwrap();
    g.remove_item(KEY, "a3").unwrap().unwrap();
    assert_eq!(
        g.remove_item(KEY, "a4").unwrap().unwrap().status,
        Status::Done
    );
    // Boundary: set, capped, cleared by a blank.
    let long = "b".repeat(BOUNDARY_MAX_CHARS + 50);
    assert_eq!(
        g.set_boundary(KEY, &long)
            .unwrap()
            .unwrap()
            .boundary
            .chars()
            .count(),
        BOUNDARY_MAX_CHARS
    );
    assert_eq!(g.set_boundary(KEY, "  ").unwrap().unwrap().boundary, "");
}

/// `!goal set` validation (owner 2026-11-18): what `parse_goal_set` read but `propose` would
/// drop or cut is refused, never silently trimmed.
#[test]
fn a_bad_set_message_names_its_problem() {
    use bot::goal::{SetProblem, check_goal_set, parse_goal_set};
    let ok = parse_goal_set(
        "Ship it
- tests pass
boundary: db",
    );
    assert_eq!(check_goal_set(&ok), Ok(()));
    assert_eq!(check_goal_set(&parse_goal_set("Ship it")), Ok(()));
    assert_eq!(
        check_goal_set(&parse_goal_set(
            "- tests pass
- docs"
        )),
        Err(SetProblem::NoObjective)
    );
    assert_eq!(
        check_goal_set(&parse_goal_set("")),
        Err(SetProblem::NoObjective)
    );
    let long = "x".repeat(OBJECTIVE_MAX_CHARS + 1);
    assert_eq!(
        check_goal_set(&parse_goal_set(&long)),
        Err(SetProblem::ObjectiveTooLong)
    );
    let many: String = (0..=ACCEPTANCE_MAX_ITEMS)
        .map(|i| {
            format!(
                "
- item {i}"
            )
        })
        .collect();
    assert_eq!(
        check_goal_set(&parse_goal_set(&format!("Ship it{many}"))),
        Err(SetProblem::TooManyItems(ACCEPTANCE_MAX_ITEMS + 1))
    );
    let item = "y".repeat(ACCEPTANCE_MAX_CHARS + 1);
    assert_eq!(
        check_goal_set(&parse_goal_set(&format!(
            "Ship it
- ok
- {item}"
        ))),
        Err(SetProblem::ItemTooLong(2))
    );
    let boundary = "z".repeat(BOUNDARY_MAX_CHARS + 1);
    assert_eq!(
        check_goal_set(&parse_goal_set(&format!(
            "Ship it
boundary: {boundary}"
        ))),
        Err(SetProblem::BoundaryTooLong)
    );
}

/// Owner 2026-11-19: a loop counts finished turns that move nothing; a turn that ticked or
/// reported new progress (`moved`) starts the count over; a new loop starts at 0.
#[test]
fn the_stall_count_grows_on_idle_turns_and_resets_on_a_moved_one() {
    let dir = TempDir::new().unwrap();
    let g = goals(&dir).with_stall_turns(2);
    g.propose(KEY, "Ship it", &texts(&["a", "b"]), "", None)
        .unwrap();
    g.activate(KEY).unwrap();
    assert!(
        g.count_turn(KEY, false).unwrap().is_none(),
        "no loop, no count"
    );
    g.start_loop(KEY).unwrap().unwrap();
    assert_eq!(g.count_turn(KEY, false).unwrap().unwrap().loop_stall, 1);
    let two = g.count_turn(KEY, false).unwrap().unwrap();
    assert!(bot::goal::stalled(&two, g.stall_turns()));
    assert!(!bot::goal::stalled(&two, 0), "0 never stalls");
    assert_eq!(g.count_turn(KEY, true).unwrap().unwrap().loop_stall, 0);
    let p = vec![("a1".to_string(), "3/10".to_string())];
    assert!(g.set_progress(KEY, &p).unwrap().is_some(), "new value");
    assert!(
        g.set_progress(KEY, &p).unwrap().is_none(),
        "same value = no change"
    );
    g.count_turn(KEY, false).unwrap();
    g.start_loop(KEY).unwrap().unwrap();
    assert_eq!(g.get(KEY).unwrap().loop_stall, 0);
}

#[test]
fn progress_is_stored_capped_and_cleared_by_an_edit() {
    let dir = TempDir::new().unwrap();
    let g = goals(&dir);
    g.propose(KEY, "Ship it", &texts(&["a"]), "", None).unwrap();
    let long = "9".repeat(bot::goal::PROGRESS_MAX_CHARS + 5);
    g.set_progress(
        KEY,
        &[("a1".into(), long), ("a9".into(), "unknown id".into())],
    )
    .unwrap()
    .unwrap();
    let item = &g.get(KEY).unwrap().acceptance[0];
    assert_eq!(
        item.progress.as_ref().map(|p| p.chars().count()),
        Some(bot::goal::PROGRESS_MAX_CHARS)
    );
    g.edit_item(KEY, "a1", "new text").unwrap().unwrap();
    assert_eq!(g.get(KEY).unwrap().acceptance[0].progress, None);
}

/// `!goal go --cap N --hours H` (owner 2026-11-19): this run's limits, clamped; the settings
/// stay for the next plain `!goal go`.
#[test]
fn a_loop_can_start_with_its_own_cap_and_hours() {
    use bot::goal::{LOOP_CAP_MAX, LoopLimits, parse_go_args};
    assert_eq!(parse_go_args(""), Ok(LoopLimits::default()));
    assert_eq!(
        parse_go_args("--hours 24 --cap 100"),
        Ok(LoopLimits {
            cap: Some(100),
            hours: Some(24)
        })
    );
    // Owner 2026-11-24: 0 = unlimited for this run.
    assert_eq!(
        parse_go_args("--cap 0 --hours 0"),
        Ok(LoopLimits {
            cap: Some(0),
            hours: Some(0)
        })
    );
    assert_eq!(parse_go_args("--cap -1"), Err("--cap -1".into()));
    assert_eq!(parse_go_args("--cap"), Err("--cap".into()));
    assert_eq!(parse_go_args("now"), Err("now".into()));
    let dir = TempDir::new().unwrap();
    let g = Goals::open(&db(&dir), 30).unwrap().with_loop_hours(12);
    g.propose(KEY, "Ship it", &texts(&["a"]), "", None).unwrap();
    g.activate(KEY).unwrap();
    let wide = g
        .start_loop_with(
            KEY,
            LoopLimits {
                cap: Some(LOOP_CAP_MAX + 1),
                hours: Some(24),
            },
        )
        .unwrap()
        .unwrap();
    assert_eq!(wide.loop_cap, LOOP_CAP_MAX);
    assert_eq!(wide.loop_until - wide.loop_started, 24 * 3600);
    let plain = g.start_loop(KEY).unwrap().unwrap();
    assert_eq!(plain.loop_cap, 30);
    assert_eq!(plain.loop_until - plain.loop_started, 12 * 3600);
    let open = g
        .start_loop_with(
            KEY,
            LoopLimits {
                cap: Some(0),
                hours: Some(0),
            },
        )
        .unwrap()
        .unwrap();
    assert_eq!(
        (open.loop_cap, open.loop_until),
        (0, 0),
        "--cap 0 --hours 0"
    );
}

/// ROADMAP §2 (owner 2026-11-23): only advancing progress is movement.
#[test]
fn progress_counts_as_movement_only_when_its_number_grows() {
    use bot::goal::progress_advanced as adv;
    assert!(adv(None, Some("3/10")), "first report above 0");
    assert!(adv(Some("839/963"), Some("900/963")));
    assert!(
        adv(Some("45%"), Some("1,204 of 9")),
        "comma digits read whole"
    );
    assert!(!adv(Some("3/10"), Some("3/10")), "same");
    assert!(!adv(Some("5/10"), Some("2/10")), "lower");
    assert!(
        !adv(Some("1/9"), Some("about one ninth")),
        "reworded, no number"
    );
    assert!(!adv(None, Some("0/9")), "a first report that is 0");
    assert!(!adv(Some("5/10"), None), "cleared");
    let dir = TempDir::new().unwrap();
    let g = goals(&dir);
    g.propose(KEY, "Ship it", &texts(&["a"]), "", None).unwrap();
    let p = |v: &str| vec![("a1".to_string(), v.to_string())];
    assert!(g.set_progress_report(KEY, &p("2/9")).unwrap().1);
    assert!(
        !g.set_progress_report(KEY, &p("two ninths")).unwrap().1,
        "stored (a change), not advanced"
    );
    assert!(g.set_progress_report(KEY, &p("5/9")).unwrap().1);
}

/// A fraction or a percentage is the measure, not the first number in the string (owner
/// 2026-11-23): a prefix like `attempt 3:` neither hides nor fakes movement, and a fraction is
/// compared as a ratio so a grown denominator is no advance.
#[test]
fn progress_compares_the_fraction_or_percentage_not_the_first_number() {
    use bot::goal::progress_advanced as adv;
    assert!(
        adv(Some("attempt 3: 1/9"), Some("attempt 3: 2/9")),
        "the fraction grew"
    );
    assert!(
        !adv(Some("attempt 3: 5/9"), Some("attempt 4: 1/9")),
        "the attempt counter grew, the fraction fell"
    );
    assert!(
        adv(Some("step 2: 40%"), Some("step 2: 60%")),
        "percent grew"
    );
    assert!(
        !adv(Some("step 1: 60%"), Some("step 2: 40%")),
        "percent fell"
    );
    assert!(
        !adv(Some("4/10"), Some("5/20")),
        "ratio fell, numerator grew"
    );
    assert!(
        adv(Some("3 of 10"), Some("4 of 10")),
        "`n of m` is a fraction"
    );
    assert!(
        adv(Some("10%"), Some("1/2")),
        "percent and fraction compare as ratios"
    );
    assert!(
        adv(Some("0/0"), Some("2 done")),
        "a zero denominator falls back to the number"
    );
}

/// ROADMAP §2: the loop belongs to one thread; an old row (NULL) is claimed by the first caller.
#[test]
fn a_loop_belongs_to_one_thread_and_an_unclaimed_one_goes_to_the_first_caller() {
    let dir = TempDir::new().unwrap();
    let g = goals(&dir);
    g.propose(KEY, "Ship it", &texts(&["a"]), "", None).unwrap();
    g.activate(KEY).unwrap();
    assert!(!g.claim_loop(KEY, 1).unwrap(), "loop off: nobody drives");
    g.start_loop(KEY).unwrap().unwrap();
    assert_eq!(g.get(KEY).unwrap().loop_channel, None);
    assert!(
        g.get(KEY).unwrap().loop_owned_by(2),
        "unclaimed: any thread"
    );
    assert!(g.claim_loop(KEY, 1).unwrap(), "first caller claims it");
    assert!(!g.claim_loop(KEY, 2).unwrap(), "the second is refused");
    assert!(g.claim_loop(KEY, 1).unwrap(), "the owner stays the owner");
    assert!(!g.get(KEY).unwrap().loop_owned_by(2));
    g.stop_loop(KEY).unwrap();
    assert_eq!(
        g.get(KEY).unwrap().loop_channel,
        Some(1),
        "kept for !goal stop"
    );
    // A new start gives the loop away again; the starting thread sets itself.
    g.start_loop(KEY).unwrap().unwrap();
    assert_eq!(g.get(KEY).unwrap().loop_channel, None);
    g.set_loop_channel(KEY, 3).unwrap().unwrap();
    assert!(g.set_loop_channel(KEY, 3).unwrap().is_none(), "no change");
    assert!(!g.claim_loop(KEY, 1).unwrap());
}

/// Design prompt-injections step 2: the joined inject block is the goal state, then the marker
/// contracts as its suffix; only the contracts part is skippable (the backends stub it).
#[test]
fn inject_parts_split_goal_state_from_marker_contracts() {
    let dir = TempDir::new().unwrap();
    let g = goals(&dir);
    assert_eq!(
        g.inject_parts(Some(KEY), &[]),
        (String::new(), String::new())
    );
    g.propose(KEY, "Ship it", &texts(&["a"]), "", None).unwrap();
    let (state, contracts) = g.inject_parts(Some(KEY), &[]);
    assert!(
        state.contains("Ship it") && !state.contains("[Goal marker]"),
        "{state}"
    );
    assert_eq!(contracts, bot::goal::GOAL_DRAFT_CONTRACT);
    assert_eq!(
        g.inject_blocks(Some(KEY), &[]),
        format!("{state}\n\n{contracts}")
    );
}
