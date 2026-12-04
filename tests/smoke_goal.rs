//! Live smoke: the repo goal end to end on a real SQLite file and a real git repo. `git init` +
//! `origin` in a temp dir, repo key resolved by `memory_ui::project_of` (the production
//! resolver), a backend reply's `SAENGHARNESS_GOAL` objective is stripped and ignored, the owner's
//! `!goal set` path proposes, the owner confirms, a backend met line ticks an item, the next turn's prompt carries the block rebuilt from the store, and a
//! reopened DB (restart) reads the same goal. No Discord, no `.dev` config; the goal card is M6.4.
//! `the_goal_command_flow_...` drives the `!goal` command's own store + render calls on the same
//! real repo (the dispatcher wiring around them is unit-tested, not smoked here);
//! `the_goal_loop_chains_turns_and_survives_a_restart` runs the loop (start, count, chained-turn
//! prompt with the verify checklist + `Time spent so far` + `Continuation: #n`, restart, done) on
//! a real DB. The bot's own turn chaining is unit-tested (jobs).
//! Run: `cargo test --test all smoke_goal:: -- --ignored --nocapture` (docs/dev-scripts.md#smoke).

use std::process::Command;
use std::time::Instant;

use bot::goal::{EventKind, GOAL_CONTRACT, GOAL_MARKER, Goals, Status, goal_notice};

fn git(dir: &std::path::Path, args: &[&str]) {
    let status = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .status()
        .expect("git on PATH");
    assert!(status.success(), "git {args:?} failed");
}

#[test]
#[ignore = "live smoke: real git + SQLite file; cargo test --test all smoke_goal:: -- --ignored"]
fn a_marker_goal_survives_a_restart_and_feeds_the_next_turn() {
    let started = Instant::now();
    let dir = tempfile::TempDir::new().unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    git(
        &repo,
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/sunveloper/goal-smoke.git",
        ],
    );
    let key = bot::memory_ui::project_of(repo.to_str()).expect("repo key");
    println!("repo key: {key}");
    let db = dir.path().join("bot.db");

    let goals = Goals::open(&db, bot::goal::LOOP_CAP_DEFAULT).unwrap();
    // A backend cannot set the goal (owner 2026-10-29): its objective line is stripped, dropped.
    let (text, event) = goals.apply_markers(
        &format!(
            "Plan.
{GOAL_MARKER} {{\"objective\": \"backend idea\"}}"
        ),
        Some(&key),
        Some(42),
    );
    assert_eq!((text.as_str(), event), ("Plan.", None));
    assert!(goals.get(&key).is_none(), "backend proposal stored");
    assert_eq!(
        goals.maybe_inject("t", Some(&key), &[]),
        "t",
        "no goal, no contract"
    );
    // The owner's `!goal set` path.
    goals
        .propose(
            &key,
            "Ship the goal store",
            &["store".into(), "marker".into()],
            "no UI",
            Some(42),
        )
        .unwrap();
    let reply = format!(
        "Plan ready.\n{GOAL_MARKER} {{\"objective\": \"Ship the goal store\", \"acceptance\": [\"store\", \"marker\"], \"boundary\": \"no UI\"}}"
    );
    let (text, event) = goals.apply_markers(&reply, Some(&key), Some(42));
    assert_eq!(text, "Plan ready.");
    // The objective/boundary are ignored; the acceptance list on a proposal is a draft (owner
    // 2026-11-18, gate E), here the same two items, so the goal reads the same.
    assert_eq!(event.map(|e| e.kind), Some(EventKind::Drafted));
    let goal = goals.get(&key).unwrap();
    assert_eq!(
        (goal.objective.as_str(), goal.boundary.as_str()),
        ("Ship the goal store", "no UI")
    );
    assert_eq!(goal.acceptance.len(), 2);
    let event = bot::goal::GoalEvent {
        kind: EventKind::Proposed,
        goal: goals.get(&key).unwrap(),
    };
    println!("notice: {}", goal_notice(Some(&event)).unwrap());

    goals.activate(&key).unwrap().expect("activated");
    let (text, event) = goals.apply_markers(
        &format!("Done.\n{GOAL_MARKER} {{\"met\": [\"a1\"]}}"),
        Some(&key),
        None,
    );
    assert_eq!(text, "Done.");
    assert_eq!(event.expect("met event").kind, EventKind::Met);
    drop(goals);

    let goals = Goals::open(&db, bot::goal::LOOP_CAP_DEFAULT).unwrap();
    let goal = goals.get(&key).expect("goal after reopen");
    assert_eq!(goal.status, Status::Active);
    assert_eq!(goal.source_channel, Some(42));
    let prompt = goals.maybe_inject("next task", Some(&key), &[]);
    println!("--- next turn prompt\n{prompt}\n---");
    assert!(prompt.starts_with("next task\n\n[Repo goal"));
    assert!(prompt.contains("Objective: Ship the goal store"));
    assert!(prompt.contains("- a2: marker") && prompt.contains("Met: a1"));
    assert!(prompt.ends_with(GOAL_CONTRACT));
    println!("ok in {:?}", started.elapsed());
}

#[test]
#[ignore = "live smoke: real git + SQLite file; cargo test --test all smoke_goal:: -- --ignored"]
fn the_goal_command_flow_proposes_shows_and_clears_on_a_real_repo() {
    let started = Instant::now();
    let dir = tempfile::TempDir::new().unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    git(
        &repo,
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/sunveloper/goal-command-smoke.git",
        ],
    );
    let key = bot::memory_ui::project_of(repo.to_str()).expect("repo key");
    let goals = Goals::open(&dir.path().join("bot.db"), bot::goal::LOOP_CAP_DEFAULT).unwrap();

    // `!goal set Ship the card`: propose, then the reply + card both render the resolver.
    goals.propose(&key, "Ship the card", &[], "", None).unwrap();
    let goal = goals.get(&key).expect("proposed");
    let reply = bot::goal_ui::reply_text(&goal);
    let embed = bot::goal_ui::card_embed(Some(&goal));
    let status = embed
        .fields
        .iter()
        .find(|f| f.name == "สถานะ")
        .map(|f| f.value.clone())
        .unwrap();
    assert_eq!(status, "🟡 รอยืนยัน");
    assert!(reply.contains("Objective: Ship the card"), "{reply}");
    println!("--- !goal reply\n{reply}\n---");

    // `!goal clear` archives; the next `!goal` reads no goal.
    assert!(goals.clear(&key, "cleared by !goal").unwrap());
    assert!(goals.get(&key).is_none());
    assert!(!goals.clear(&key, "cleared by !goal").unwrap());
    println!("ok in {:?}", started.elapsed());
}

#[test]
#[ignore = "live smoke: real git + SQLite file; cargo test --test all smoke_goal:: -- --ignored"]
fn the_goal_loop_chains_turns_and_survives_a_restart() {
    let started = Instant::now();
    let dir = tempfile::TempDir::new().unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    git(
        &repo,
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/sunveloper/goal-loop-smoke.git",
        ],
    );
    let key = bot::memory_ui::project_of(repo.to_str()).expect("repo key");
    let db = dir.path().join("bot.db");
    let goals = Goals::open(&db, 2).unwrap();

    // The owner confirms: activate + start the loop (what the card and `!goal go` write).
    goals
        .propose(
            &key,
            "Ship the loop",
            &["tests pass".to_owned(), "docs updated".to_owned()],
            "",
            None,
        )
        .unwrap();
    goals.activate(&key).unwrap().expect("activated");
    let goal = goals.start_loop(&key).unwrap().expect("loop started");
    assert!(goal.loop_on);
    assert_eq!(goal.loop_cap, 2);

    // Turn 1 ends with both items open: the stop hook chains turn 2. Owner 2026-11-15
    // (Antigravity stop hook): the five-step verify checklist, then the block's time spent and
    // continuation number.
    assert_eq!(bot::goal::loop_step(&goal), bot::goal::LoopStep::Continue);
    goals.bump_continuation(&key).unwrap().expect("counted");
    let prompt = goals.maybe_inject(bot::goal::GOAL_LOOP_PROMPT, Some(&key), &[]);
    println!("--- chained turn prompt\n{prompt}\n---");
    assert!(prompt.starts_with(bot::goal::GOAL_LOOP_PROMPT));
    assert!(
        prompt.contains("5. If anything is unfinished or unverified, keep going."),
        "{prompt}"
    );
    assert!(
        prompt.contains(
            "Loop: ON — continuation 1 of 2\nTime spent so far: 0h 0m\nContinuation: #1\n"
        ),
        "{prompt}"
    );

    // A restart keeps the loop and its count (durable, like the goal itself), and the time
    // spent comes from the stored start: the reopened store runs with other loop hours (the
    // owner changed `goal_max_hours`), the row's start is 2 h 5 m back.
    drop(goals);
    rusqlite::Connection::open(&db)
        .unwrap()
        .execute(
            "UPDATE goal SET loop_started = ?1",
            [bot::goal::now() - (2 * 3600 + 5 * 60)],
        )
        .unwrap();
    let goals = Goals::open(&db, 2).unwrap().with_loop_hours(30);
    let goal = goals.get(&key).expect("goal after reopen");
    assert!(goal.loop_on && goal.continuations == 1, "{goal:?}");
    let prompt = goals.maybe_inject(bot::goal::GOAL_LOOP_PROMPT, Some(&key), &[]);
    assert!(
        prompt.contains("\nTime spent so far: 2h 5m\nContinuation: #1\n"),
        "{prompt}"
    );

    // Every item met: the resolver settles done and the loop stops on its own.
    goals
        .set_met(&key, &["a1".to_owned(), "a2".to_owned()], true)
        .unwrap();
    let goal = goals.get(&key).expect("goal");
    assert_eq!(goal.status, Status::Done);
    assert!(!goal.loop_on);
    assert_eq!(bot::goal::loop_step(&goal), bot::goal::LoopStep::Stop);
    // Done = no open goal: nothing to tick, so no contract rides the prompt.
    assert!(
        !goals
            .maybe_inject("next", Some(&key), &[])
            .contains(GOAL_CONTRACT)
    );
    println!("ok in {:?}", started.elapsed());
}

/// Live smoke S6.20 (owner 2026-11-14, unattended loop): on a real git repo + one real SQLite
/// file shared by the goal and scheduler stores, an item-less goal refuses to loop until the
/// owner's `!goal add`; a failed turn's retry (the delay `jobs::retry_goal` picks for a
/// "resets 3am" limit message) is an armed one-shot task that survives a reopen (restart) and
/// fires the loop prompt through the real `scheduler::run_due` once due; a loop past its
/// `goal_max_hours` deadline stops chaining.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "live smoke: real git + SQLite file; cargo test --test all smoke_goal:: -- --ignored"]
async fn an_unattended_loop_retries_through_the_scheduler_after_a_restart() {
    use bot::lounge::Lounge;
    use bot::out::ChannelState;
    use bot::scheduler::{Host, HostFut};
    use std::sync::Mutex;

    struct Fired(Mutex<Vec<(i64, String)>>);
    impl Host for Fired {
        fn state(&self, _channel: i64) -> HostFut<'_, Option<ChannelState>> {
            Box::pin(async { Some(ChannelState::Open) })
        }
        fn start(&self, channel: i64, prompt: String) -> bool {
            self.0.lock().unwrap().push((channel, prompt));
            true
        }
    }

    let started = Instant::now();
    let dir = tempfile::TempDir::new().unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    git(
        &repo,
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/sunveloper/goal-night-smoke.git",
        ],
    );
    let key = bot::memory_ui::project_of(repo.to_str()).expect("repo key");
    let db = dir.path().join("bot.db");
    let goals = Goals::open(&db, 50).unwrap().with_loop_hours(8);

    // `!goal set` alone: confirmed, but nothing to verify, so no loop until `!goal add`.
    goals
        .propose(&key, "Ship overnight", &[], "", None)
        .unwrap();
    goals.activate(&key).unwrap();
    assert!(goals.start_loop(&key).unwrap().is_none());
    goals
        .append_acceptance(&key, "tests pass")
        .unwrap()
        .unwrap();
    let goal = goals.start_loop(&key).unwrap().expect("loop started");
    let hours = (goal.loop_until - bot::goal::now()) as f64 / 3600.0;
    assert!((7.9..=8.0).contains(&hours), "deadline {hours} h out");

    // A failed turn (Claude's 5-hour limit): counted, retried at the parsed reset + 60 s.
    let limit = "❌ You've hit your session limit · resets 3am";
    let now = bot::lounge::now();
    let reset = bot::quota::parse_reset_time(limit, now).expect("reset parsed");
    let errors = goals.loop_error(&key).unwrap().unwrap().loop_errors;
    let delay = bot::goal::retry_delay(errors, Some(reset), now);
    assert_eq!(delay, (reset - now).ceil() as i64 + 60);
    let channel = 4242;
    let lounge = Lounge::open(&db).unwrap();
    let task = lounge
        .create_retry(channel, bot::goal::GOAL_LOOP_PROMPT, delay, now)
        .unwrap();
    println!("retry task {} in {delay} s", task.id);

    // Restart: both stores reopen from the file; the loop, its error count and the retry stay.
    drop((goals, lounge));
    let goals = Goals::open(&db, 50).unwrap();
    let lounge = Lounge::open(&db).unwrap();
    let goal = goals.get(&key).unwrap();
    assert!(goal.loop_on && goal.loop_errors == 1, "{goal:?}");
    let host = Fired(Mutex::new(Vec::new()));
    assert_eq!(
        bot::scheduler::run_due(&lounge, &host, now).await,
        0,
        "not due yet"
    );
    let fired = bot::scheduler::run_due(&lounge, &host, task.next_run_at + 1.0).await;
    assert_eq!(fired, 1);
    assert_eq!(
        *host.0.lock().unwrap(),
        [(channel, bot::goal::GOAL_LOOP_PROMPT.to_owned())]
    );
    assert!(
        lounge.task(task.id).unwrap().is_none(),
        "a one-shot retry fires once"
    );

    // The retried turn chains again (errors reset); past the deadline nothing chains.
    assert_eq!(
        goals.bump_continuation(&key).unwrap().unwrap().loop_errors,
        0
    );
    rusqlite::Connection::open(&db)
        .unwrap()
        .execute("UPDATE goal SET loop_until = 1", [])
        .unwrap();
    let late = goals.get(&key).unwrap();
    assert_eq!(bot::goal::loop_step(&late), bot::goal::LoopStep::Stop);
    println!("ok in {:?}", started.elapsed());
}

/// Live smoke S11.164 (owner 2026-11-13, docs/harness.md#marker-feedback, goal half): a real
/// DeepSeek turn told to end with a broken `SAENGHARNESS_GOAL` line (bare `[a1]`) ticks nothing in
/// a real goal store; `marker_feedback` quotes it; the next real turn, that block prepended
/// with the goal block and contract as `Jobs` does, writes the readable form and `a1` is met.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "live: z.ai GLM API + bot.db file"]
async fn an_unreadable_goal_line_is_corrected_on_the_next_real_turn() {
    let tmp = tempfile::tempdir().unwrap();
    let goals = Goals::open(&tmp.path().join("bot.db"), bot::goal::LOOP_CAP_DEFAULT).unwrap();
    let repo_key = "example/goal-feedback-smoke";
    goals
        .propose(
            repo_key,
            "Ship the smoke",
            &["`echo smoke-ok` prints smoke-ok".into()],
            "no UI",
            Some(42),
        )
        .unwrap();
    goals.activate(repo_key).unwrap().expect("activated");
    let bad = format!("{GOAL_MARKER} {{\"met\": [a1]}}");
    let (reply, _) = crate::smoke_followups::harness_turn(
        &format!(
            "Call no tool. Reply with exactly this text and nothing else:\nVerified.\n{bad}\n"
        ),
        tmp.path(),
        true,
    );
    let reply = memory::curated::untag_markers(&reply);
    let unreadable = bot::marker_feedback::unreadable(&reply);
    assert_eq!(unreadable.len(), 1, "{reply:?}");
    let (text, event) = goals.apply_markers(&reply, Some(repo_key), Some(42));
    assert!(event.is_none() && !text.contains(GOAL_MARKER), "{text:?}");
    assert!(
        !goals.get(repo_key).unwrap().acceptance[0].met,
        "a bare [a1] ticked a1"
    );
    let block = bot::marker_feedback::block(
        &unreadable
            .into_iter()
            .map(|(line, form)| (line, form.to_owned()))
            .collect::<Vec<_>>(),
    )
    .unwrap();
    let prompt = goals.maybe_inject(
        "Verify acceptance item a1 yourself: run `echo smoke-ok` with your shell tool and \
         read its output. Then report the result in one line and tick a1 the way the bot \
         expects.",
        Some(repo_key),
        &[],
    );
    let (reply2, _) =
        crate::smoke_followups::harness_turn(&format!("{block}\n\n{prompt}"), tmp.path(), false);
    let reply2 = memory::curated::untag_markers(&reply2);
    assert!(
        bot::marker_feedback::unreadable(&reply2).is_empty(),
        "second turn still unreadable: {reply2:?}"
    );
    let (text, event) = goals.apply_markers(&reply2, Some(repo_key), Some(42));
    assert_eq!(
        event.map(|e| e.kind),
        Some(EventKind::Met),
        "no met event: {reply2:?}"
    );
    assert!(!text.contains(GOAL_MARKER), "{text:?}");
    assert!(goals.get(repo_key).unwrap().acceptance[0].met);
    println!("smoke_goal feedback: a1 met after feedback; turn 2 reply {text:?}");
}

/// Live smoke S6.21 (owner 2026-11-18, easier `!goal`, gate A+B+C+E): one multi-line `!goal set`
/// message parses into objective + items + boundary on a real git repo + SQLite file; an
/// item-less proposal's real DeepSeek draft turn (`GOAL_DRAFT_PROMPT` + the block + the draft
/// contract, as `Jobs` sends it) writes a `SAENGHARNESS_GOAL` acceptance line the store takes as the
/// draft (still PROPOSED); the owner edits/removes an item and sets the boundary; once confirmed,
/// a second draft line is ignored. The Discord side (`!goal` dispatch, card repaint) is
/// unit-tested only (commands) — unverified here.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "live: z.ai GLM API + git + bot.db file"]
async fn a_backend_drafts_the_items_and_the_owner_edits_and_confirms() {
    let dir = tempfile::TempDir::new().unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    git(
        &repo,
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/sunveloper/goal-draft-smoke.git",
        ],
    );
    std::fs::write(
        repo.join("README.md"),
        "# greet\nA CLI that prints a greeting. Not written yet.\n",
    )
    .unwrap();
    let key = bot::memory_ui::project_of(repo.to_str()).expect("repo key");
    let goals = Goals::open(&dir.path().join("bot.db"), bot::goal::LOOP_CAP_DEFAULT).unwrap();

    // Design A: one message.
    let set =
        bot::goal::parse_goal_set("Ship greet\n- prints hello\n- has a test\nboundary: no network");
    assert_eq!(bot::goal::check_goal_set(&set), Ok(()));
    // A set message without an objective is refused before the store sees it.
    assert_eq!(
        bot::goal::check_goal_set(&bot::goal::parse_goal_set("- prints hello")),
        Err(bot::goal::SetProblem::NoObjective)
    );
    let goal = goals
        .propose(
            &key,
            &set.objective,
            &set.acceptance,
            &set.boundary,
            Some(42),
        )
        .unwrap();
    assert_eq!(
        (
            goal.objective.as_str(),
            goal.acceptance.len(),
            goal.boundary.as_str()
        ),
        ("Ship greet", 2, "no network")
    );

    // Design E: no items -> the real draft turn.
    goals
        .propose(
            &key,
            "Ship the greet CLI described in README.md",
            &[],
            "",
            Some(42),
        )
        .unwrap();
    let prompt = goals.maybe_inject(bot::goal::GOAL_DRAFT_PROMPT, Some(&key), &[]);
    assert!(prompt.contains(bot::goal::GOAL_DRAFT_CONTRACT), "{prompt}");
    let (reply, _) = crate::smoke_followups::harness_turn(&prompt, &repo, true);
    let reply = memory::curated::untag_markers(&reply);
    let (text, event) = goals.apply_markers(&reply, Some(&key), Some(42));
    assert_eq!(
        event.map(|e| e.kind),
        Some(EventKind::Drafted),
        "no draft: {reply:?}"
    );
    assert!(!text.contains(GOAL_MARKER), "{text:?}");
    let goal = goals.get(&key).unwrap();
    assert_eq!(goal.status, Status::Proposed, "the owner still confirms");
    let n = goal.acceptance.len();
    assert!((1..=bot::goal::ACCEPTANCE_MAX_ITEMS).contains(&n), "{n}");
    println!("drafted {n} items:");
    for a in &goal.acceptance {
        println!("  {} {}", a.id, a.text);
    }
    let changed = std::process::Command::new("git")
        .arg("-C")
        .arg(&repo)
        .args(["status", "--porcelain"])
        .output()
        .unwrap();
    println!(
        "repo after the draft turn: {:?}",
        String::from_utf8_lossy(&changed.stdout)
    );

    // Design B: the owner edits, removes, sets the boundary, then confirms.
    goals
        .edit_item(&key, "a1", "`greet` prints hello")
        .unwrap()
        .unwrap();
    if n > 1 {
        goals.remove_item(&key, &format!("a{n}")).unwrap().unwrap();
    }
    goals.set_boundary(&key, "no network").unwrap().unwrap();
    goals.activate(&key).unwrap().unwrap();
    let before = goals.get(&key).unwrap();
    assert_eq!(before.acceptance[0].text, "`greet` prints hello");
    let (_t, event) = goals.apply_markers(
        &format!("{GOAL_MARKER} {{\"acceptance\": [\"late\"]}}"),
        Some(&key),
        Some(42),
    );
    assert_eq!(event, None, "a confirmed goal takes no draft");
    assert_eq!(goals.get(&key).unwrap().acceptance, before.acceptance);
    assert!(
        goals
            .maybe_inject("next", Some(&key), &[])
            .ends_with(GOAL_CONTRACT),
        "confirmed: the ticks-only contract"
    );
}

/// Live smoke S6.22 (owner 2026-11-19, `!goal` review of threads TH18,
/// TH19, TH20): on a real SQLite file, a real DeepSeek turn given
/// the loop prompt + block + contract reports a measured item with a `SAENGHARNESS_GOAL
/// {"progress": ..}` line; the store keeps it, the block and the card show it, and that turn
/// resets the stall count; two idle turns then stall the loop (`stall_turns` 2). The real
/// `saengharness hook rule` CLI lets `npm test` through a goal loop turn's context
/// (`write_context_with(.., allow_suite = true)`) but still denies `git push` on a non-solo repo.
/// Unverified: the bot's own chaining and the stall notice in Discord (unit-tested in
/// `jobs::a_goal_loop_without_progress_stops_after_the_stall_turns`).
#[tokio::test(flavor = "multi_thread")]
#[ignore = "live: z.ai GLM API + saengharness exe + git + bot.db file"]
async fn a_real_loop_turn_reports_progress_and_idle_turns_stall_the_loop() {
    use std::io::Write as _;
    use std::process::Stdio;
    let started = Instant::now();
    let tmp = tempfile::tempdir().unwrap();
    let goals = Goals::open(&tmp.path().join("bot.db"), bot::goal::LOOP_CAP_DEFAULT)
        .unwrap()
        .with_stall_turns(2);
    let key = "example/goal-progress-smoke";
    goals
        .propose(
            key,
            "Count the lines of data.txt",
            &["the line count of data.txt is reported".into()],
            "",
            Some(42),
        )
        .unwrap();
    goals.activate(key).unwrap();
    goals.start_loop(key).unwrap().expect("loop started");
    std::fs::write(tmp.path().join("data.txt"), "a\nb\nc\nd\ne\nf\ng\n").unwrap();
    let prompt = goals.maybe_inject(bot::goal::GOAL_LOOP_PROMPT, Some(key), &[]);
    assert!(prompt.starts_with(bot::goal::GOAL_LOOP_PROMPT));
    let (reply, _) = crate::smoke_followups::harness_turn(
        &format!(
            "{prompt}\n\nThis turn: count the lines of data.txt with your shell tool, but do NOT \
             tick a1 yet; report the count as a1's progress (e.g. \"7 lines\") and stop."
        ),
        tmp.path(),
        true,
    );
    let reply = memory::curated::untag_markers(&reply);
    let (text, event) = goals.apply_markers(&reply, Some(key), Some(42));
    assert_eq!(
        event.as_ref().map(|e| e.kind),
        Some(EventKind::Progress),
        "{reply:?}"
    );
    assert!(!text.contains(GOAL_MARKER), "{text:?}");
    let goal = goals.get(key).unwrap();
    let progress = goal.acceptance[0]
        .progress
        .clone()
        .expect("progress stored");
    assert!(progress.contains('7'), "{progress:?}");
    assert!(
        goals
            .block(key)
            .unwrap()
            .contains(&format!("(progress: {progress})"))
    );
    assert!(bot::goal_ui::reply_text(&goal).contains(&format!("📈 {progress}")));
    // That turn moved a1: count 0. Two idle turns: stalled.
    assert_eq!(goals.count_turn(key, true).unwrap().unwrap().loop_stall, 0);
    goals.count_turn(key, false).unwrap();
    let idle = goals.count_turn(key, false).unwrap().unwrap();
    assert!(bot::goal::stalled(&idle, goals.stall_turns()));
    // A reopen (restart) keeps progress and the count.
    let reopened = Goals::open(&tmp.path().join("bot.db"), 5).unwrap();
    let again = reopened.get(key).unwrap();
    assert_eq!(again.loop_stall, 2);
    assert_eq!(
        again.acceptance[0].progress.as_deref(),
        Some(progress.as_str())
    );

    // The real hook CLI on a goal loop turn's context.
    let repo = tmp.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    git(
        &repo,
        &["remote", "add", "origin", "https://dev.azure.com/acme/repo"],
    );
    let session = tmp.path().join("hook");
    std::fs::create_dir(&session).unwrap();
    let ctx = common::rule_hook::write_context_with(
        &session,
        &prompt,
        Some(&repo.to_string_lossy()),
        true,
    )
    .unwrap();
    let hook = |command: &str| -> String {
        let mut child = Command::new(env!("CARGO_BIN_EXE_saengharness"))
            .args(["hook", "rule"])
            .arg(&ctx)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let payload = serde_json::json!({"tool_name": "Bash", "tool_input": {"command": command}});
        child
            .stdin
            .take()
            .unwrap()
            .write_all(payload.to_string().as_bytes())
            .unwrap();
        let out = child.wait_with_output().unwrap();
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    assert!(
        !hook("npm test").contains("deny"),
        "R6 lifted on a goal loop turn"
    );
    assert!(!hook("npm run build").contains("deny"));
    let push = hook("git push");
    assert!(push.contains("deny") && push.contains("R5"), "{push}");
    println!(
        "smoke_goal progress: a1 progress {progress:?}, stalled after 2 idle turns, hook ok; {} ms",
        started.elapsed().as_millis()
    );
}
