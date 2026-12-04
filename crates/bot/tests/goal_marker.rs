//! Goal marker + per-turn goal packet (M6.3). The backend writes `SAENGHARNESS_GOAL {...}`; the bot strips the
//! line, updates the repo's goal, and compiles the goal into every turn's prompt from the store,
//! never from model memory. (`json_object_after` is covered by the memory crate's tests.)

use bot::goal::{
    EventKind, GOAL_CONTRACT, GOAL_DRAFT_CONTRACT, GOAL_DRAFT_PROMPT, GOAL_MARKER as M, GoalEvent,
    Goals, Sibling, Status, goal_notice,
};
use tempfile::TempDir;

const KEY: &str = "github.com/sunveloper/example";
const REPO: Option<&str> = Some(KEY);

fn goals(dir: &TempDir) -> Goals {
    Goals::open(&dir.path().join("bot.db"), bot::goal::LOOP_CAP_DEFAULT).expect("open bot.db")
}

fn texts(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

// ── applying markers ────────────────────────────────────────────────

#[test]
fn a_backend_objective_is_stripped_and_never_sets_a_goal() {
    // Owner 2026-10-29 (gate B): only `!goal set` sets a goal; a backend's proposal is dropped.
    let dir = TempDir::new().unwrap();
    let g = goals(&dir);
    let reply = format!(
        "Plan ready.\n{M} {{\"objective\": \"Ship goal state\", \"acceptance\": [\"state\", \"card\"], \"boundary\": \"crates/\"}}\nNext I will write tests."
    );
    let (text, event) = g.apply_markers(&reply, REPO, Some(7));
    assert_eq!(text, "Plan ready.\nNext I will write tests.");
    assert_eq!(event, None);
    assert!(g.get(KEY).is_none());
}

#[test]
fn a_backend_cannot_change_or_extend_the_owner_goal() {
    let dir = TempDir::new().unwrap();
    let g = goals(&dir);
    g.propose(KEY, "Ship goal state", &texts(&["state"]), "", None)
        .unwrap();
    g.activate(KEY).unwrap();
    for reply in [
        format!(
            "{M} {{\"objective\": \"  ship GOAL state \", \"acceptance\": [\"state\", \"card\"]}}"
        ),
        format!("{M} {{\"objective\": \"Something else\", \"acceptance\": [\"x\"]}}"),
    ] {
        let (_text, event) = g.apply_markers(&reply, REPO, Some(7));
        assert_eq!(event, None, "{reply}");
    }
    let goal = g.get(KEY).unwrap();
    assert_eq!(goal.objective, "Ship goal state");
    assert_eq!(goal.status, Status::Active);
    let items: Vec<&str> = goal.acceptance.iter().map(|a| a.text.as_str()).collect();
    assert_eq!(items, ["state"]);
    assert!(g.history(KEY).is_empty());
    // A tick in the same marker as an ignored objective still counts.
    let (_text, event) = g.apply_markers(
        &format!("{M} {{\"objective\": \"Other\", \"met\": [\"a1\"]}}"),
        REPO,
        Some(7),
    );
    assert_eq!(event.unwrap().kind, EventKind::Met);
    assert_eq!(g.get(KEY).unwrap().objective, "Ship goal state");
}

#[test]
fn met_marker_ticks_items() {
    let dir = TempDir::new().unwrap();
    let g = goals(&dir);
    g.propose(KEY, "x", &texts(&["a", "b"]), "", None).unwrap();
    g.activate(KEY).unwrap();
    let (_text, event) = g.apply_markers(&format!("{M} {{\"met\": [\"a1\"]}}"), REPO, Some(7));
    let met: Vec<bool> = g
        .get(KEY)
        .unwrap()
        .acceptance
        .iter()
        .map(|a| a.met)
        .collect();
    assert_eq!(met, [true, false]);
    assert_eq!(event.unwrap().kind, EventKind::Met);
}

#[test]
fn garbage_marker_is_stripped_and_ignored() {
    let dir = TempDir::new().unwrap();
    let g = goals(&dir);
    let (text, event) = g.apply_markers(&format!("hello\n{M} {{not json\nbye"), REPO, Some(7));
    assert_eq!(text, "hello\nbye");
    assert!(event.is_none());
    assert!(g.get(KEY).is_none());
}

#[test]
fn no_repo_strips_but_stores_nothing() {
    let dir = TempDir::new().unwrap();
    let g = goals(&dir);
    let (text, event) =
        g.apply_markers(&format!("ok\n{M} {{\"objective\": \"x\"}}"), None, Some(7));
    assert_eq!(text, "ok");
    assert!(event.is_none());
    assert!(g.get(KEY).is_none());
}

#[test]
fn text_without_a_marker_is_untouched() {
    let dir = TempDir::new().unwrap();
    let reply = "  plain reply\n\nwith spacing  ";
    assert_eq!(
        goals(&dir).apply_markers(reply, REPO, Some(7)),
        (reply.to_string(), None)
    );
}

// ── the per-turn packet ─────────────────────────────────────────────

#[test]
fn goal_block_lists_objective_and_open_items() {
    let dir = TempDir::new().unwrap();
    let g = goals(&dir);
    g.propose(
        KEY,
        "Ship goal state",
        &texts(&["state layer", "card"]),
        "crates/ only",
        None,
    )
    .unwrap();
    g.activate(KEY).unwrap();
    g.set_met(KEY, &texts(&["a1"]), true).unwrap();
    let block = g.block(KEY).unwrap();
    assert!(block.contains("Objective: Ship goal state"));
    assert!(block.contains("Boundary: crates/ only"));
    assert!(block.contains("- a2: card"));
    assert!(!block.contains("- a1: state layer")); // met items are not open work
    assert!(block.contains("Met: a1"));
}

#[test]
fn proposed_goal_is_labelled_unconfirmed() {
    let dir = TempDir::new().unwrap();
    let g = goals(&dir);
    g.propose(KEY, "x", &texts(&["a"]), "", None).unwrap();
    assert!(g.block(KEY).unwrap().contains("PROPOSED"));
}

#[test]
fn no_block_without_a_goal_or_when_done() {
    let dir = TempDir::new().unwrap();
    let g = goals(&dir);
    assert!(g.block(KEY).is_none());
    g.propose(KEY, "x", &texts(&["a"]), "", None).unwrap();
    g.activate(KEY).unwrap();
    g.set_met(KEY, &texts(&["a1"]), true).unwrap();
    assert!(g.block(KEY).is_none());
}

#[test]
fn packet_is_regenerated_from_the_store_every_turn() {
    let dir = TempDir::new().unwrap();
    let g = goals(&dir);
    g.propose(KEY, "first objective", &texts(&["a"]), "", None)
        .unwrap();
    let first = g.maybe_inject("do it", REPO, &[]);
    assert!(first.starts_with("do it"));
    assert!(first.contains("first objective"));
    assert!(
        first.contains(GOAL_DRAFT_CONTRACT),
        "a proposal gets the draft contract"
    );
    g.propose(KEY, "second objective", &texts(&["b"]), "", None)
        .unwrap();
    let second = g.maybe_inject("do it", REPO, &[]);
    assert!(second.contains("second objective") && !second.contains("first objective"));
}

#[test]
fn no_goal_means_no_goal_contract() {
    // Nothing to tick and no way to propose: the backend is not told about goal markers.
    let dir = TempDir::new().unwrap();
    let out = goals(&dir).maybe_inject("hi", REPO, &[]);
    assert!(!out.contains(GOAL_CONTRACT), "{out}");
    assert!(!out.contains(M), "{out}");
    assert_eq!(out, "hi");
}

#[test]
fn the_contract_only_offers_ticks() {
    assert!(GOAL_CONTRACT.contains("{\"met\": [\"a1\"]}"));
    assert!(!GOAL_CONTRACT.contains("\"objective\""), "{GOAL_CONTRACT}");
    assert!(GOAL_CONTRACT.contains("never propose"), "{GOAL_CONTRACT}");
}

#[test]
fn no_repo_means_no_injection() {
    let dir = TempDir::new().unwrap();
    assert_eq!(goals(&dir).maybe_inject("hi", None, &[]), "hi");
}

#[test]
fn sibling_blocks_and_contracts_keep_their_order() {
    // goal block, gates, prefs, then the goal / gate / pref contracts (goal_inject_blocks).
    let dir = TempDir::new().unwrap();
    let g = goals(&dir);
    g.propose(KEY, "x", &texts(&["a"]), "", None).unwrap();
    let siblings = [
        Sibling {
            block: Some("GATES".into()),
            contract: "GATE-C",
        },
        Sibling {
            block: None,
            contract: "PREF-C",
        },
    ];
    let out = g.inject_blocks(REPO, &siblings);
    let at = |s: &str| out.find(s).unwrap_or_else(|| panic!("{s} missing"));
    assert!(at("[Repo goal") < at("GATES"));
    assert!(at("GATES") < at(GOAL_DRAFT_CONTRACT));
    assert!(at(GOAL_DRAFT_CONTRACT) < at("GATE-C"));
    assert!(at("GATE-C") < at("PREF-C"));
}

#[test]
fn packet_text_is_english_only() {
    let dir = TempDir::new().unwrap();
    let g = goals(&dir);
    g.propose(KEY, "x", &texts(&["a"]), "", None).unwrap();
    let fixed = format!(
        "{GOAL_CONTRACT}{GOAL_DRAFT_CONTRACT}{}",
        g.block(KEY).unwrap()
    );
    assert!(
        !fixed
            .chars()
            .any(|c| ('\u{0e00}'..='\u{0e7f}').contains(&c))
    ); // no Thai
}

#[test]
fn goal_notice_per_event_kind() {
    let dir = TempDir::new().unwrap();
    let g = goals(&dir);
    let goal = g
        .propose(KEY, "Ship it", &texts(&["a", "b"]), "", None)
        .unwrap();
    assert!(goal_notice(None).is_none());
    let proposed = goal_notice(Some(&GoalEvent {
        kind: EventKind::Proposed,
        goal,
    }))
    .unwrap();
    assert!(proposed.contains("Ship it") && proposed.contains("ยังไม่ยืนยัน"));
    g.activate(KEY).unwrap();
    let goal = g.set_met(KEY, &texts(&["a1"]), true).unwrap().unwrap();
    let ticked = goal_notice(Some(&GoalEvent {
        kind: EventKind::Met,
        goal,
    }))
    .unwrap();
    assert!(ticked.contains("เหลือ 1 ข้อ"));
    let goal = g.set_met(KEY, &texts(&["a2"]), true).unwrap().unwrap();
    let done = goal_notice(Some(&GoalEvent {
        kind: EventKind::Met,
        goal,
    }))
    .unwrap();
    assert!(done.contains("เสร็จครบ"));
}

// ── Antigravity `/goal` continuation (owner 2026-11-15) ──────────

/// The loop prompt carries the stop hook's five-step verify checklist; while the loop is on, the
/// per-turn block (it rides every chained turn) carries the hook's own `Time spent so far` and
/// `Continuation: #n` lines under the unchanged `Loop:` line. The time is read from the row's
/// `loop_started` (`start_loop`), never derived from `SAENGHARNESS_GOAL_MAX_HOURS`: that setting can
/// change between the loop's start and a later turn.
#[test]
fn the_loop_prompt_audits_deliverables_and_the_block_shows_time_and_continuation() {
    use bot::goal::GOAL_LOOP_PROMPT;
    for line in [
        "You are still working toward the user's goal. Do not stop until the task is fully complete.",
        "1. Re-read the original request",
        "2. Build a checklist that maps every explicit requirement and deliverable to concrete evidence.",
        "3. For each deliverable, confirm it is done by checking actual output",
        "4. Wanting to be done or having spent effort is not the same as being done. Only real evidence counts.",
        "5. If anything is unfinished or unverified, keep going.",
        "If there is still work to do, take the next step now.",
    ] {
        assert!(GOAL_LOOP_PROMPT.contains(line), "missing {line:?}");
    }

    let dir = TempDir::new().unwrap();
    let g = goals(&dir).with_loop_hours(3);
    g.propose(KEY, "Ship it", &texts(&["a"]), "", None).unwrap();
    g.activate(KEY).unwrap();
    let off = g.block(KEY).unwrap();
    assert!(
        !off.contains("Time spent so far") && !off.contains("Continuation: #"),
        "no loop, no loop lines: {off}"
    );
    g.start_loop(KEY).unwrap().unwrap();
    g.bump_continuation(KEY).unwrap();
    let block = g.block(KEY).unwrap();
    // The shipped cap is 0 = unlimited (owner 2026-11-24): the block says ∞.
    assert!(
        block.contains("\nLoop: ON — continuation 1 of ∞\nTime spent so far: 0h 0m\nContinuation: #1\nObjective: Ship it"),
        "{block}"
    );

    // 3 h 7 m 30 s later, read through a store opened with other hours (the setting changed);
    // 30 s of slack so a second ticking between the UPDATE and `block` still reads 3h 7m.
    let goal = g.get(KEY).unwrap();
    assert!(goal.loop_started > 0, "start_loop records when it started");
    let db = rusqlite::Connection::open(dir.path().join("bot.db")).unwrap();
    db.execute(
        "UPDATE goal SET loop_started = ?1",
        [bot::goal::now() - (3 * 3600 + 7 * 60 + 30)],
    )
    .unwrap();
    let later = goals(&dir).with_loop_hours(12).block(KEY).unwrap();
    assert!(later.contains("\nTime spent so far: 3h 7m\n"), "{later}");
    assert_eq!(
        bot::goal::time_spent(&goal, goal.loop_started - 5),
        "0h 0m",
        "a clock behind the start reads 0"
    );

    // A loop started before the step (no start time): no time line; the count stays.
    db.execute("UPDATE goal SET loop_started = 0", []).unwrap();
    let legacy = g.block(KEY).unwrap();
    assert!(
        !legacy.contains("Time spent so far") && legacy.contains("\nContinuation: #1\n"),
        "{legacy}"
    );
    // Stopped: neither line.
    g.stop_loop(KEY).unwrap();
    let stopped = g.block(KEY).unwrap();
    assert!(
        !stopped.contains("Time spent so far") && !stopped.contains("Continuation: #"),
        "{stopped}"
    );
}

// ── backend drafts (owner 2026-11-18, gate E) ───────────────────────

/// A backend may draft the acceptance items of a PROPOSED goal only; the owner still confirms.
/// Its objective and boundary are ignored either way.
#[test]
fn a_backend_drafts_items_of_a_proposal_and_nothing_else() {
    let dir = TempDir::new().unwrap();
    let g = goals(&dir);
    g.propose(KEY, "Ship it", &[], "owner boundary", None)
        .unwrap();
    let reply = format!(
        "Drafted.\n{M} {{\"objective\": \"Other\", \"boundary\": \"none\", \"acceptance\": [\"tests pass\", \"docs updated\"]}}"
    );
    let (text, event) = g.apply_markers(&reply, REPO, Some(7));
    assert_eq!(text, "Drafted.");
    let event = event.expect("drafted event");
    assert_eq!(event.kind, EventKind::Drafted);
    let goal = g.get(KEY).unwrap();
    assert_eq!(goal.status, Status::Proposed);
    assert_eq!(
        (goal.objective.as_str(), goal.boundary.as_str()),
        ("Ship it", "owner boundary")
    );
    let items: Vec<&str> = goal.acceptance.iter().map(|a| a.text.as_str()).collect();
    assert_eq!(items, ["tests pass", "docs updated"]);
    assert!(goal_notice(Some(&event)).unwrap().contains("2"));
    // Once confirmed, a draft is ignored.
    g.activate(KEY).unwrap();
    let (_text, event) =
        g.apply_markers(&format!("{M} {{\"acceptance\": [\"x\"]}}"), REPO, Some(7));
    assert_eq!(event, None);
    assert_eq!(g.get(KEY).unwrap().acceptance.len(), 2);
}

#[test]
fn only_a_proposal_gets_the_draft_contract() {
    let dir = TempDir::new().unwrap();
    let g = goals(&dir);
    g.propose(KEY, "Ship it", &[], "", None).unwrap();
    let proposed = g.maybe_inject("hi", REPO, &[]);
    assert!(proposed.contains(GOAL_DRAFT_CONTRACT), "{proposed}");
    assert!(GOAL_DRAFT_CONTRACT.contains(r#"{"acceptance": ["#));
    g.append_acceptance(KEY, "a").unwrap();
    g.activate(KEY).unwrap();
    let active = g.maybe_inject("hi", REPO, &[]);
    assert!(active.contains(GOAL_CONTRACT) && !active.contains(GOAL_DRAFT_CONTRACT));
    // The draft turn's own text: English, read-only, ends in the acceptance marker.
    for needle in ["Draft", "change no file", r#"{"acceptance": ["#] {
        assert!(GOAL_DRAFT_PROMPT.contains(needle), "{needle}");
    }
    assert!(
        !format!("{GOAL_DRAFT_PROMPT}{GOAL_DRAFT_CONTRACT}")
            .chars()
            .any(|c| ('\u{0e00}'..='\u{0e7f}').contains(&c))
    );
}

/// Owner 2026-11-19: `{"progress": {..}}` stores where an open item stands; the block, the card
/// and the `!goal` reply all show it from the one resolver.
#[test]
fn a_progress_marker_shows_in_the_block_the_card_and_the_reply() {
    let dir = TempDir::new().unwrap();
    let g = goals(&dir);
    g.propose(KEY, "Ship it", &texts(&["fights exact", "docs"]), "", None)
        .unwrap();
    g.activate(KEY).unwrap();
    let (clean, event) = g.apply_markers(
        &format!("measured\n{M} {{\"progress\": {{\"a1\": \"839/963\", \"a2\": 4}}}}"),
        REPO,
        Some(7),
    );
    assert_eq!(clean, "measured");
    assert_eq!(event.map(|e| e.kind), Some(EventKind::Progress));
    let goal = g.get(KEY).unwrap();
    assert_eq!(goal.acceptance[0].progress.as_deref(), Some("839/963"));
    assert_eq!(goal.acceptance[1].progress.as_deref(), Some("4"));
    let block = g.block(KEY).unwrap();
    assert!(
        block.contains("- a1: fights exact (progress: 839/963)"),
        "{block}"
    );
    let reply = bot::goal_ui::reply_text(&goal);
    let card = serde_json::to_string(&bot::goal_ui::card_embed(Some(&goal))).unwrap();
    assert!(reply.contains("fights exact — 📈 839/963"), "{reply}");
    assert!(card.contains("fights exact — 📈 839/963"), "{card}");
    // A met item's old progress is not shown.
    g.set_met(KEY, &texts(&["a1"]), true).unwrap();
    let reply = bot::goal_ui::reply_text(&g.get(KEY).unwrap());
    assert!(!reply.contains("839/963"), "{reply}");
    // The same value again is no event.
    let (_, event) = g.apply_markers(&format!("{M} {{\"progress\": {{\"a2\": 4}}}}"), REPO, None);
    assert_eq!(event, None);
}

/// Owner 2026-11-19 (threads TH20, TH19): the prompts ask for
/// evidence per tick, progress for measured items, reachable draft items, and state the
/// full-suite approval of a loop turn.
#[test]
fn the_goal_prompts_ask_for_evidence_progress_and_reachable_items() {
    use bot::dispatch::TurnKind;
    use bot::goal::{GOAL_LOOP_PROMPT, GOAL_START_PROMPT};
    for p in [GOAL_START_PROMPT, GOAL_LOOP_PROMPT, GOAL_CONTRACT] {
        assert!(p.contains("evidence line"), "{p}");
    }
    for p in [GOAL_LOOP_PROMPT, GOAL_CONTRACT] {
        assert!(p.contains(r#"{"progress": {"a2": "#), "{p}");
    }
    for p in [GOAL_START_PROMPT, GOAL_LOOP_PROMPT] {
        assert!(p.contains("full test suite and builds"), "{p}");
    }
    for needle in ["commits that already", "waits for the owner", "progress"] {
        assert!(GOAL_DRAFT_PROMPT.contains(needle), "{needle}");
    }
    // The approval rides the job's kind (ROADMAP §5.2), not the prompt text.
    assert!(TurnKind::GoalLoop.allows_suite());
    for kind in [
        TurnKind::Owner,
        TurnKind::Bot,
        TurnKind::FeedbackAsk,
        TurnKind::Browser,
    ] {
        assert!(!kind.allows_suite(), "{kind:?}");
    }
    assert!(
        !format!("{GOAL_START_PROMPT}{GOAL_LOOP_PROMPT}{GOAL_DRAFT_PROMPT}{GOAL_CONTRACT}")
            .chars()
            .any(|c| ('\u{0e00}'..='\u{0e7f}').contains(&c))
    );
}
