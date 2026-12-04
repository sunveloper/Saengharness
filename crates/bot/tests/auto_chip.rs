//! Auto follow-up chips (`!auto`, owner 2026-11-22): which chip the loop runs, when it stops, the
//! reminder it sends, and the per-thread store. Doc: docs/auto-chip.md.

use bot::auto_chip::{self, REMIND_PROMPT, Step, Stop};
use bot::cards::Chip;

const CID: u64 = 11;

fn chip(label: &str, prompt: &str) -> Chip {
    Chip {
        label: label.into(),
        prompt: prompt.into(),
    }
}

/// Commit / merge / push / PR / test / coverage work is the owner's call, never a queued turn,
/// and nothing outside those six families is (owner 2026-11-22).
#[test]
fn commit_merge_push_test_and_coverage_chips_are_the_owners_call() {
    for text in [
        "Commit the fix",
        "commit and push",
        "Merge branch 2026-11-22-093552 into main",
        "Push the branch",
        "Open a PR",
        "Open a pull request",
        "Run cargo xtask test --all",
        "run the test suite",
        "Run cargo llvm-cov",
        "Check coverage",
        "Fix the merge conflict",
        "คอมมิตงานที่แก้",
        "merge เข้า main",
        "รันเทสต์ทั้งหมด",
        "วัด coverage",
    ] {
        assert!(
            auto_chip::forbidden(text),
            "these words make a chip the owner's call: {text}"
        );
    }
    for text in [
        "Add the auto-chip module to docs/",
        "Write the parser for the new card",
        "Read the router and explain the click path",
        // Owner 2026-11-22: `pr` needs a word boundary of its own; `product` is plain work.
        "product",
        "Refresh the product page",
        // Owner 2026-11-22: outside the six families, so the loop may run them.
        "Rebase on main",
        "Deploy to production",
        "production deploy",
        "build release",
        "build the docs site",
        "สรุปปัญหาในเธรดนี้",
    ] {
        assert!(!auto_chip::forbidden(text), "plain work: {text}");
    }
}

/// Owner 2026-11-22: only the label (the heading on the card) is checked — a chip whose prompt
/// mentions a commit still runs when its heading is plain work.
#[test]
fn only_the_label_of_a_chip_is_checked() {
    let chips = [chip("Add the module", "Commit and push it when it is done")];
    assert_eq!(
        auto_chip::decide(false, &chips),
        Step::Queue(vec!["Commit and push it when it is done".to_owned()])
    );
    let chips = [chip("Commit the fix", "write the case")];
    assert_eq!(
        auto_chip::decide(false, &chips),
        Step::Stop(Stop::OnlyForbidden)
    );
}

/// Owner 2026-11-22: three chips, two of them forbidden — the loop runs the one that is not.
#[test]
fn three_chips_with_two_forbidden_run_the_one_left() {
    let chips = [
        chip("Add the module", "Add the auto-chip module"),
        chip("Merge", "Merge the branch"),
        chip("Test", "Run cargo test"),
    ];
    assert_eq!(
        auto_chip::decide(false, &chips),
        Step::Queue(vec!["Add the auto-chip module".to_owned()])
    );
    // ROADMAP §3 P1: the two skipped ones are what the owner's card gets, in card order.
    let held: Vec<String> = auto_chip::held_back(&chips)
        .into_iter()
        .map(|c| c.label)
        .collect();
    assert_eq!(held, ["Merge", "Test"]);
    assert!(auto_chip::held_back(&chips[..1]).is_empty());
}

/// Owner 2026-11-22: there is no cap of three — every chip the model sent goes into the batch.
#[test]
fn every_chip_the_model_sent_is_in_the_batch() {
    let chips: Vec<Chip> = (1..=7)
        .map(|i| chip(&format!("Step {i}"), &format!("Do step {i}")))
        .collect();
    assert_eq!(
        auto_chip::decide(false, &chips),
        Step::Queue((1..=7).map(|i| format!("Do step {i}")).collect())
    );
}

/// Every chip forbidden: the loop stops and the card goes to the owner.
#[test]
fn every_chip_forbidden_stops_the_loop() {
    let chips = [
        chip("Merge", "Merge the branch"),
        chip("Test", "Run the tests"),
        chip("Commit", "Commit the change"),
    ];
    assert_eq!(
        auto_chip::decide(false, &chips),
        Step::Stop(Stop::OnlyForbidden)
    );
}

/// No chip at all (or an unreadable block): one reminder, then the loop stops — never an endless
/// ask.
#[test]
fn no_chip_reminds_once_and_then_stops() {
    assert_eq!(auto_chip::decide(false, &[]), Step::Remind);
    assert_eq!(auto_chip::decide(true, &[]), Step::Stop(Stop::Nothing));
}

/// The reminder carries the follow-ups rule with its example block, so the model can copy it.
#[test]
fn the_reminder_quotes_the_followups_rule_and_an_example() {
    assert!(REMIND_PROMPT.contains("format"), "{}", REMIND_PROMPT);
    // It tells "nothing left" from "block missing or wrong format".
    assert!(
        REMIND_PROMPT.contains("Is there really nothing left to do")
            && REMIND_PROMPT.contains("go missing or use the wrong format"),
        "{}",
        REMIND_PROMPT
    );
    // ROADMAP §3 P3: the reminder asks for the block only, never the whole answer again.
    assert!(
        REMIND_PROMPT.contains("Do not repeat or summarize your last answer"),
        "{}",
        REMIND_PROMPT
    );
    assert!(
        REMIND_PROMPT.contains("<suggest_followups>{\"followups\":[{\"prompt\":\"...\",\"label\":\"...\"}]}</suggest_followups>"),
        "{}",
        REMIND_PROMPT
    );
    assert!(
        REMIND_PROMPT.contains("<suggest_followups>{\"followups\":[]}</suggest_followups>"),
        "an empty block is how the model says there is nothing left: {}",
        REMIND_PROMPT
    );
    // English only: a prompt to a backend never follows the UI language.
    assert!(
        !REMIND_PROMPT
            .chars()
            .any(|c| ('\u{0e00}'..='\u{0e7f}').contains(&c)),
        "{}",
        REMIND_PROMPT
    );
}

/// Owner 2026-11-23 (ROADMAP §5.1 decision 4, option C): the chain's caps are the goal loop's
/// defaults and clamps; the turn cap and the wall clock from the first auto turn each stop it.
/// Owner 2026-11-24: 0 = no cap, and the shipped default is 0 for both.
#[test]
fn the_chain_stops_at_the_goal_loops_turn_and_hour_caps() {
    let limits = auto_chip::Limits::default();
    assert_eq!((limits.max_turns, limits.max_hours), (0, 0));
    assert_eq!(
        auto_chip::Limits::new(0, 0),
        limits,
        "0 stays 0, not clamped up to 1"
    );
    let chain = |turns, started| auto_chip::Chain {
        reminded: false,
        turns,
        started,
    };
    // Unlimited: a chain far past any old cap, a year after its first turn, keeps going.
    let year = 365 * 24 * 3600;
    assert_eq!(
        auto_chip::over_limit(&chain(50_000, 1), limits, 1 + year),
        None
    );
    // One side unlimited, the other still trips.
    let turns_only = auto_chip::Limits::new(3, 0);
    assert_eq!(
        auto_chip::over_limit(&chain(3, 1), turns_only, 1 + year),
        Some(Stop::Cap(3))
    );
    let hours_only = auto_chip::Limits::new(0, 2);
    assert_eq!(
        auto_chip::over_limit(&chain(50_000, 1), hours_only, 1 + 7199),
        None
    );
    assert_eq!(
        auto_chip::over_limit(&chain(50_000, 1), hours_only, 1 + 7200),
        Some(Stop::Time(2))
    );
    assert_eq!(auto_chip::Limits::new(99_999, 999).max_turns, 10_000);
    assert_eq!(auto_chip::Limits::new(99_999, 999).max_hours, 168);
    let limits = auto_chip::Limits::new(3, 2);
    let now = 100_000;
    assert_eq!(auto_chip::over_limit(&chain(0, 0), limits, now), None);
    assert_eq!(
        auto_chip::over_limit(&chain(2, now - 7199), limits, now),
        None
    );
    assert_eq!(
        auto_chip::over_limit(&chain(3, now), limits, now),
        Some(Stop::Cap(3))
    );
    assert_eq!(
        auto_chip::over_limit(&chain(1, now - 7200), limits, now),
        Some(Stop::Time(2))
    );
    for why in [Stop::Cap(3), Stop::Time(2)] {
        assert!(auto_chip::stopped(why).starts_with("⏹ `!auto` — "));
    }
}

/// The chain's count: `count_turn` stamps the start once, `reset_chain` and `set` clear it, an
/// off thread reads as no chain.
#[test]
fn the_chain_counts_its_turns_and_resets() {
    let dir = crate::scratch::Scratch::new();
    let conn = common::store::open(&dir.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    assert_eq!(auto_chip::chain(&conn, CID), None, "no row = off");
    assert!(auto_chip::set(&conn, CID, true));
    assert_eq!(
        auto_chip::chain(&conn, CID),
        Some(auto_chip::Chain::default())
    );
    assert!(auto_chip::count_turn(&conn, CID, 50));
    assert!(auto_chip::count_turn(&conn, CID, 90));
    let chain = auto_chip::chain(&conn, CID).unwrap();
    assert_eq!(
        (chain.turns, chain.started),
        (2, 50),
        "the first turn stamps the start"
    );
    assert!(auto_chip::set_reminded(&conn, CID, true));
    assert!(auto_chip::reset_chain(&conn, CID));
    assert_eq!(
        auto_chip::chain(&conn, CID),
        Some(auto_chip::Chain::default())
    );
    assert!(auto_chip::count_turn(&conn, CID, 60));
    assert!(auto_chip::set(&conn, CID, true));
    assert_eq!(
        auto_chip::chain(&conn, CID).map(|c| c.turns),
        Some(0),
        "re-arming resets"
    );
    assert!(auto_chip::set(&conn, CID, false));
    assert_eq!(auto_chip::chain(&conn, CID), None, "off = no chain");
}

/// Owner 2026-11-23 (ROADMAP §5.1 option A): one builder for `!auto` and the goal loop. Empty base
/// = `!auto` (one chip verbatim, several as the card's multi-pick prompt, none = no turn); a base
/// = the goal loop's prompt plus the numbered allowed chips. Forbidden chips never ride either.
#[test]
fn next_prompt_shapes_chips_the_same_for_auto_and_the_goal_loop() {
    let docs = chip("Docs", "Add the docs page");
    let store = chip("Store", "Write the store cases");
    let commit = chip("Commit", "Commit the change");
    assert_eq!(auto_chip::next_prompt("", &[], &[]), None);
    assert_eq!(
        auto_chip::next_prompt("", std::slice::from_ref(&commit), &[]),
        None
    );
    assert_eq!(
        auto_chip::next_prompt("", &[docs.clone(), commit.clone()], &[]).as_deref(),
        Some("Add the docs page")
    );
    assert_eq!(
        auto_chip::next_prompt("", &[docs.clone(), store.clone()], &[]),
        Some(format!(
            "{}

{}",
            bot::cards::multi_prompt(
                &["Add the docs page".into(), "Write the store cases".into()],
                false
            ),
            auto_chip::LEDGER_RULE
        ))
    );
    // ROADMAP §3 P2: an auto turn's multi-prompt leaves commits to the owner.
    let auto = auto_chip::next_prompt("", &[docs.clone(), store.clone()], &[]).unwrap();
    assert!(
        !auto.contains("commit as the repo rules require") && auto.contains("Do not commit"),
        "{auto}"
    );
    let base = bot::goal::GOAL_LOOP_PROMPT;
    assert_eq!(
        auto_chip::next_prompt(base, std::slice::from_ref(&commit), &[]).as_deref(),
        Some(base),
        "no allowed chip: the loop prompt alone"
    );
    assert_eq!(
        auto_chip::next_prompt(base, &[docs, commit, store], &[]).unwrap(),
        format!(
            "{base}

{}
1. Add the docs page
2. Write the store cases

{}",
            auto_chip::GOAL_CHIPS_HEAD,
            auto_chip::LEDGER_RULE
        )
    );
    assert!(auto_chip::GOAL_CHIPS_HEAD.is_ascii(), "English only");
}

/// ROADMAP4 M3 (owner gate A 2026-11-24, D5): a batch built from chips names the chain's ledger
/// (what was already offered, with its outcome), the document-then-drop rule and the "own test
/// before done" line — `!auto` and the goal loop alike; an empty ledger still carries the rule;
/// a single verbatim chip carries nothing (it is the owner's own pick shape); the ledger is cut to
/// its last [`auto_chip::LEDGER_MAX`] labels, oldest first out.
#[test]
fn next_prompt_names_the_chain_ledger() {
    let docs = chip("Docs", "Add the docs page");
    let store = chip("Store", "Write the store cases");
    let ledger = vec![
        ("ไล่ bullet # ตัว".to_owned(), "queued".to_owned()),
        ("gambler's dice".to_owned(), "queued".to_owned()),
    ];
    let block = auto_chip::ledger_block(&ledger);
    assert_eq!(
        block,
        format!(
            "Already offered in this chain and not to be re-offered: ไล่ bullet # ตัว (queued); gambler's dice (queued).\n{}",
            auto_chip::LEDGER_RULE
        )
    );
    assert!(auto_chip::LEDGER_RULE.is_ascii(), "English only");
    assert!(
        auto_chip::LEDGER_RULE.contains("docs/"),
        "document, then drop"
    );
    assert!(
        auto_chip::LEDGER_RULE.contains("shorter list is better than a padded one"),
        "fewer chips is fine"
    );
    assert!(
        auto_chip::ledger_block(&[]).starts_with(auto_chip::LEDGER_RULE),
        "an empty ledger still carries the rule, with no 'Already offered' line"
    );
    // The cap: 25 labels in, the last 20 out, oldest dropped.
    let many: Vec<(String, String)> = (0..25)
        .map(|i| (format!("label-{i:02}"), "queued".to_owned()))
        .collect();
    let capped = auto_chip::ledger_block(&many);
    assert!(!capped.contains("label-04") && capped.contains("label-05 (queued)"));
    assert!(capped.contains("label-24 (queued)"));
    assert_eq!(auto_chip::LEDGER_MAX, 20);

    // `!auto`: two allowed chips = the multi-prompt, the D5 sentence, then the ledger block.
    let auto = auto_chip::next_prompt("", &[docs.clone(), store.clone()], &ledger).unwrap();
    assert!(
        auto.starts_with(&bot::cards::multi_prompt(
            &["Add the docs page".into(), "Write the store cases".into()],
            false
        )),
        "{auto}"
    );
    assert!(
        auto.contains("Run the changed file's own test or check before you call a task done"),
        "D5: {auto}"
    );
    assert!(auto.ends_with(&block), "{auto}");
    // One chip verbatim: no block (the chip is the whole turn, like a single owner pick).
    assert_eq!(
        auto_chip::next_prompt("", std::slice::from_ref(&docs), &ledger).as_deref(),
        Some("Add the docs page")
    );
    // The goal loop: base, chips, then the same block.
    let base = bot::goal::GOAL_LOOP_PROMPT;
    let goal = auto_chip::next_prompt(base, &[docs, store], &ledger).unwrap();
    assert!(goal.starts_with(base) && goal.contains(auto_chip::GOAL_CHIPS_HEAD));
    assert!(goal.ends_with(&format!("\n\n{block}")), "{goal}");
    assert_eq!(
        auto_chip::next_prompt(base, &[], &ledger).as_deref(),
        Some(base),
        "no allowed chip: the loop prompt alone, no block"
    );
}

/// The store: per thread, survives a reopen, and the reminder flag resets on `set`/`reset`.
#[test]
fn the_store_toggles_and_keeps_the_reminder_flag() {
    let dir = crate::scratch::Scratch::new();
    let path = dir.path().join("bot.db");
    let conn = common::store::open(&path, &[bot::MIGRATIONS]).unwrap();
    assert!(!auto_chip::enabled(&conn, CID), "off by default");
    assert!(auto_chip::set(&conn, CID, true));
    assert!(auto_chip::enabled(&conn, CID));
    assert!(!auto_chip::reminded(&conn, CID));
    auto_chip::set_reminded(&conn, CID, true);
    assert!(auto_chip::reminded(&conn, CID));
    assert!(auto_chip::set(&conn, CID, true), "re-arming works");
    assert!(!auto_chip::reminded(&conn, CID), "arming clears the flag");
    assert!(auto_chip::set(&conn, CID, false));
    assert!(!auto_chip::enabled(&conn, CID));
    drop(conn);
    let conn = common::store::open(&path, &[bot::MIGRATIONS]).unwrap();
    assert!(!auto_chip::enabled(&conn, CID), "the state is durable");
}

/// ROADMAP §3 P3: no row reads as off without an error; a store that cannot be read is an error
/// the caller sees (bare `!auto` then refuses to toggle instead of turning the loop on blindly).
#[test]
fn the_state_read_tells_off_from_unreadable() {
    let dir = crate::scratch::Scratch::new();
    let conn = common::store::open(&dir.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    assert_eq!(auto_chip::state(&conn, CID), Ok(false), "no row = off");
    assert!(auto_chip::set(&conn, CID, true));
    assert_eq!(auto_chip::state(&conn, CID), Ok(true));
    conn.execute_batch("DROP TABLE auto_chip").unwrap();
    let err = auto_chip::state(&conn, CID).expect_err("a missing table is an error");
    assert!(err.contains("auto_chip"), "{err}");
    assert!(
        auto_chip::read_failed(&err).contains(&err),
        "the reply names the cause"
    );
}

/// ROADMAP §3 P3: the `!auto` status line and the "only forbidden chips left" stop name the same
/// six families the rule holds (owner gate C 2026-11-23 keeps the regex as it is).
#[test]
fn the_status_line_and_the_stop_name_all_six_families() {
    for lang in [bot::i18n::Lang::Th, bot::i18n::Lang::En] {
        let _pin = bot::i18n::scoped(lang);
        let on = auto_chip::status_line(true);
        let stop = auto_chip::stopped(Stop::OnlyForbidden);
        for word in ["commit", "merge", "push", "PR", "coverage"] {
            assert!(on.contains(word), "{lang:?} status: {word} missing in {on}");
            assert!(
                stop.contains(word),
                "{lang:?} stop: {word} missing in {stop}"
            );
        }
        let test = if lang == bot::i18n::Lang::Th {
            "เทสต์"
        } else {
            "test"
        };
        assert!(on.contains(test) && stop.contains(test), "{on} / {stop}");
    }
}

/// ROADMAP4 M2 (E1): a chip only the owner can act on (confirm, choose, "tell me") goes to the
/// card, never the queue; label only, English and Thai.
#[test]
fn owner_action_chips_are_told_apart_from_work() {
    for label in [
        "กดยืนยัน w46 เพื่อให้ผมเดินงานต่ออัตโนมัติ",
        "บอกงานถัดไปที่จะทำในโปรเจกต์ Slotbound Web",
        "Confirm the plan",
        "Choose option A or B",
        "ตัดสินใจเรื่อง schema",
    ] {
        assert!(auto_chip::owner_action(label), "owner action: {label}");
    }
    for label in [
        "ทำ N145 ทาง A: wrap CoreSelectFlow.defer/resume …",
        "Add the module",
        "Rebase on main",
        "Pressure-test nothing", // `\b`: `press` inside a word is not a press
    ] {
        assert!(!auto_chip::owner_action(label), "work: {label}");
    }
    let chips = [
        chip("Add the module", "Add the auto-chip module"),
        chip("Confirm the plan", "Confirm the plan"),
    ];
    assert_eq!(
        auto_chip::decide(false, &chips),
        Step::Queue(vec!["Add the auto-chip module".to_owned()])
    );
    let split = auto_chip::split(&chips, &[]);
    let card: Vec<&str> = split.card.iter().map(|c| c.label.as_str()).collect();
    assert_eq!(card, ["Confirm the plan"], "D6: the owner action is carded");
    assert_eq!(
        auto_chip::decide(false, &chips[1..]),
        Step::Stop(Stop::OwnerOnly),
        "nothing left to queue: the card is the owner's"
    );
}

/// ROADMAP4 M2 (E3): keep-or-revert / if-this-if-that chips in one batch are both carded.
#[test]
fn a_conditional_pair_is_carded_and_nothing_queued() {
    let keep = "รอผล rc-25t แล้วเทียบ … (ถ้าดีขึ้นให้คง clamp ไว้)";
    let revert = "ถ้า rc-25t แย่ลง: git revert 4e0b6e2 แล้ววัดใหม่";
    assert!(auto_chip::conditional_pair(keep, revert));
    assert!(auto_chip::conditional_pair(revert, keep));
    assert!(auto_chip::conditional_pair(
        "If the bench improves, ship it",
        "when it regresses, roll back"
    ));
    assert!(!auto_chip::conditional_pair(
        "Add the module",
        "Write the docs"
    ));
    assert!(!auto_chip::conditional_pair(
        "Ifconfig the box",
        "Write the docs"
    ));
    let chips = [chip(keep, "wait and compare"), chip(revert, "revert it")];
    let split = auto_chip::split(&chips, &[]);
    assert!(split.queue.is_empty(), "{:?}", split.queue);
    assert_eq!(split.card.len(), 2, "both halves carded");
    assert_eq!(
        auto_chip::decide(false, &chips),
        Step::Stop(Stop::OwnerOnly)
    );
}

/// ROADMAP4 M2 (E2): the ledger key folds counters and spacing, so `… 36 ตัว` and `… 34 ตัว` are
/// one item; capped at 60 chars.
#[test]
fn label_norm_folds_counters_case_and_spaces() {
    assert_eq!(
        auto_chip::label_norm("ไล่ bullet 36 ตัว"),
        auto_chip::label_norm("ไล่  Bullet 34   ตัว")
    );
    assert_eq!(
        auto_chip::label_norm("  Fix  ITEM 12 of 300 "),
        "fix item # of #"
    );
    assert_eq!(auto_chip::label_norm(&"x".repeat(90)).chars().count(), 60);
}

/// ROADMAP4 M2 (D2 whole chain): a chip queued in turn 1 is dropped (not carded) in turn 2, and
/// allowed again once `reset_chain` starts a new chain.
#[test]
fn a_queued_chip_is_dropped_next_turn_until_the_chain_resets() {
    let dir = crate::scratch::Scratch::new();
    let conn = common::store::open(&dir.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    assert!(auto_chip::set(&conn, CID, true));
    let turn1 = [chip("ไล่ bullet 36 ตัว", "chase 36 bullets")];
    assert_eq!(
        auto_chip::decide_with(false, &turn1, &[]),
        Step::Queue(vec!["chase 36 bullets".to_owned()])
    );
    assert!(auto_chip::record_seen(
        &conn,
        CID,
        &["ไล่ bullet 36 ตัว".to_owned()],
        "queued"
    ));
    let seen: Vec<String> = auto_chip::seen(&conn, CID)
        .into_iter()
        .map(|(l, _)| l)
        .collect();
    assert_eq!(seen, [auto_chip::label_norm("ไล่ bullet 36 ตัว")]);
    let turn2 = [
        chip("ไล่ bullet 34 ตัว", "chase 34 bullets"),
        chip("Write the docs", "Write the docs page"),
    ];
    assert_eq!(
        auto_chip::decide_with(false, &turn2, &seen),
        Step::Queue(vec!["Write the docs page".to_owned()])
    );
    let split = auto_chip::split(&turn2, &seen);
    assert!(split.card.is_empty(), "a repeat is dropped, not carded");
    assert_eq!(split.filtered.len(), 1);
    assert_eq!(
        auto_chip::decide_with(false, &turn2[..1], &seen),
        Step::Stop(Stop::Repeats),
        "every chip a repeat: the chain stops"
    );
    assert!(auto_chip::record_seen(
        &conn,
        CID,
        &["ไล่ bullet 34 ตัว".to_owned()],
        "queued"
    ));
    assert_eq!(auto_chip::seen(&conn, CID)[0].1, "queued");
    assert!(auto_chip::reset_chain(&conn, CID));
    assert!(
        auto_chip::seen(&conn, CID).is_empty(),
        "reset clears the ledger"
    );
    assert!(auto_chip::record_seen(
        &conn,
        CID,
        &["a".to_owned()],
        "queued"
    ));
    auto_chip::forget(&conn, CID);
    assert!(
        auto_chip::seen(&conn, CID).is_empty(),
        "forget clears the ledger"
    );
    for lang in [bot::i18n::Lang::Th, bot::i18n::Lang::En] {
        let _pin = bot::i18n::scoped(lang);
        for why in [Stop::OwnerOnly, Stop::Repeats] {
            assert!(auto_chip::stopped(why).contains("`!auto`"), "{why:?}");
        }
    }
}
