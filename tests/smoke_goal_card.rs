//! Live smoke (S6.2): the goal card. `goal_card_clicks_drive_the_store_and_the_next_prompt` runs a
//! real `git init` repo (key from `memory_ui::project_of`) and a real SQLite file: the owner's
//! `!goal set` call proposes (a backend `SAENGHARNESS_GOAL` objective line is stripped, ignored), the card offers confirm + discard + tick, the router's click
//! path (`goal_ui::click`) confirms and ticks, and the card and the next turn's inject block agree
//! after each click (one resolver); discard archives it into history. Needs only `git` on PATH.
//! `goal_card_posts_ticks_and_edits_in_discord` posts the card to the test channel through the
//! real `Out`, reads it back, applies a tick through `goal_ui::click`, repaints it with
//! `goal_ui::post_card` (edit in place), reads it again, then deletes it. Unverified: a real
//! client click. Needs `.dev/config.toml` with `DISCORD_BOT_TOKEN` and the test channel; refuses
//! env `DISCORD_CHANNEL_ID` (the hosting bot's channel).
//! Run: `cargo test --test all smoke_goal_card:: -- --ignored --nocapture` (docs/dev-scripts.md#smoke).

use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::time::Instant;

use bot::dispatch::commands::Commands;
use bot::goal::{GOAL_MARKER, Goals, Status};
use bot::goal_ui;
use bot::lifecycle::{CHANNEL_KEY, TOKEN_KEY};
use bot::out::edit_queue::{EditQueue, Timing};
use bot::out::{MessageRef, Out, Twilight};
use common::config;
use common::redact::SharedRedactor;
use twilight_model::channel::Message;
use twilight_model::channel::message::Component;
use twilight_model::id::Id;
use twilight_model::id::marker::{ChannelMarker, MessageMarker};

fn git(dir: &Path, args: &[&str]) {
    let status = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .status()
        .expect("git on PATH");
    assert!(status.success(), "git {args:?} failed");
}

/// A real repo with an origin; returns its key from the production resolver.
fn repo_key(dir: &Path) -> String {
    let repo = dir.join("repo");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    git(
        &repo,
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/sunveloper/goal-card-smoke.git",
        ],
    );
    bot::memory_ui::project_of(repo.to_str()).expect("repo key")
}

/// The owner's `!goal set` call (only the owner sets a goal, 2026-10-29); a backend line with
/// the same objective is stripped; its acceptance list is a draft of the proposal (owner
/// 2026-11-18, gate E), here the same items, so the goal reads the same.
fn propose(goals: &Goals, key: &str) {
    goals
        .propose(
            key,
            "Ship the goal card",
            &["card".into(), "inject".into()],
            "no gate UI",
            Some(42),
        )
        .expect("propose");
    let reply = format!(
        "Plan ready.\n{GOAL_MARKER} {{\"objective\": \"Ship the goal card\", \"acceptance\": [\"card\", \"inject\"], \"boundary\": \"no gate UI\"}}"
    );
    let (text, event) = goals.apply_markers(&reply, Some(key), Some(42));
    assert_eq!(text, "Plan ready.");
    assert_eq!(event.map(|e| e.kind), Some(bot::goal::EventKind::Drafted));
    let goal = goals.get(key).unwrap();
    assert_eq!(
        (
            goal.objective.as_str(),
            goal.boundary.as_str(),
            goal.acceptance.len()
        ),
        ("Ship the goal card", "no gate UI", 2)
    );
}

/// Every button and select custom id, in order.
fn ids(components: &[Component]) -> Vec<String> {
    components
        .iter()
        .flat_map(|row| match row {
            Component::ActionRow(row) => row.components.clone(),
            other => vec![other.clone()],
        })
        .filter_map(|c| match c {
            Component::Button(b) => b.custom_id,
            Component::SelectMenu(s) => Some(s.custom_id),
            _ => None,
        })
        .collect()
}

fn status_field(embeds: &[twilight_model::channel::message::Embed]) -> String {
    embeds
        .iter()
        .flat_map(|e| &e.fields)
        .find(|f| f.name == "สถานะ")
        .map(|f| f.value.clone())
        .unwrap_or_default()
}

fn click(goals: &Goals, action: &str, key: &str, values: &[&str]) -> Vec<Component> {
    let id = format!("saengharness:goal:{action}:{}", goal_ui::repo_slug(key));
    let values: Vec<String> = values.iter().map(|v| v.to_string()).collect();
    let click = goal_ui::click(goals, &id, &values).expect("a goal card id");
    assert!(click.error.is_none(), "{action}: {:?}", click.error);
    let status = status_field(&click.card.embeds);
    let block = goals.inject_blocks(Some(key), &[]);
    println!("after {action}: card {status:?}\n{block}\n---");
    click.card.components
}

#[test]
#[ignore = "live smoke: real git + SQLite file; cargo test --test all smoke_goal_card:: -- --ignored"]
fn goal_card_clicks_drive_the_store_and_the_next_prompt() {
    let started = Instant::now();
    let dir = tempfile::TempDir::new().unwrap();
    let key = repo_key(dir.path());
    println!("repo key: {key}");
    let db = dir.path().join("bot.db");
    let goals = Goals::open(&db, bot::goal::LOOP_CAP_DEFAULT).unwrap();
    propose(&goals, &key);

    let card = goal_ui::card(&goals, &key);
    let slug = goal_ui::repo_slug(&key);
    assert_eq!(
        ids(&card.components),
        [
            format!("saengharness:goal:confirm:{slug}"),
            format!("saengharness:goal:discard:{slug}"),
            format!("saengharness:goal:tick:{slug}"),
        ]
    );
    assert_eq!(status_field(&card.embeds), "🟡 รอยืนยัน");
    assert!(
        goals
            .inject_blocks(Some(&key), &[])
            .contains("Status: PROPOSED")
    );

    let after = click(&goals, "confirm", &key, &[]);
    assert!(!ids(&after).iter().any(|i| i.contains(":confirm:")));
    assert!(
        goals
            .inject_blocks(Some(&key), &[])
            .contains("Status: active")
    );

    click(&goals, "tick", &key, &["a1"]);
    let block = goals.inject_blocks(Some(&key), &[]);
    assert!(block.contains("- a2: inject") && block.contains("Met: a1"));
    drop(goals);

    // Restart: the stateless id still routes, and both renderers read the reopened store.
    let goals = Goals::open(&db, bot::goal::LOOP_CAP_DEFAULT).unwrap();
    click(&goals, "tick", &key, &["a1", "a2"]);
    assert_eq!(goals.get(&key).unwrap().status, Status::Done);
    assert_eq!(
        status_field(&goal_ui::card(&goals, &key).embeds),
        "✅ เสร็จครบ"
    );
    assert!(!goals.inject_blocks(Some(&key), &[]).contains("[Repo goal"));

    let after = click(&goals, "discard", &key, &[]);
    assert!(after.is_empty() && goals.get(&key).is_none());
    assert_eq!(goals.history(&key).first().unwrap().reason, "discarded");
    println!("ok in {:?}", started.elapsed());
}

/// Token and test channel from `.dev/`, the files the test bot reads; process env is ignored
/// so the hosting bot's values never leak in.
fn discord() -> (String, Id<ChannelMarker>) {
    let file = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(".dev")
        .join("config.toml");
    let settings = config::load(&file, |_| None).expect(".dev/config.toml: the owner copies it");
    let token = settings.str(TOKEN_KEY);
    assert!(!token.is_empty(), "{TOKEN_KEY} missing in .dev/config.toml");
    let channel = settings.str(CHANNEL_KEY);
    let hosting = std::env::var(CHANNEL_KEY.name).unwrap_or_default();
    assert!(
        channel.trim() != hosting.trim(),
        "{CHANNEL_KEY} in .dev is the hosting bot's channel; set the test channel"
    );
    let id: u64 = channel
        .trim()
        .parse()
        .expect("test channel id is not a number");
    (token, Id::new(id))
}

async fn fetch(
    client: &twilight_http::Client,
    channel: Id<ChannelMarker>,
    id: Id<MessageMarker>,
) -> Message {
    client
        .message(channel, id)
        .await
        .expect("fetch card")
        .model()
        .await
        .expect("decode card")
}

#[test]
#[ignore = "live: real Discord test channel; run with --ignored"]
fn goal_card_posts_ticks_and_edits_in_discord() {
    let (token, channel) = discord();
    let dir = tempfile::TempDir::new().unwrap();
    let key = repo_key(dir.path());
    let goals = Goals::open(&dir.path().join("bot.db"), bot::goal::LOOP_CAP_DEFAULT).unwrap();
    propose(&goals, &key);
    goals.activate(&key).unwrap().expect("activated");

    let rt = tokio::runtime::Runtime::new().unwrap();
    let (posted, ticked, first, second) = rt.block_on(async {
        let out = Out::new(
            Arc::new(Twilight::new(token.clone())),
            SharedRedactor::default(),
        );
        let client = twilight_http::Client::new(token);
        assert!(
            goal_ui::post_card(&goals, &out, channel, &key).await,
            "post"
        );
        let first = goals.get(&key).unwrap().card.expect("card ref");
        let message = Id::<MessageMarker>::new(first.message_id);
        let posted = fetch(&client, channel, message).await;
        let id = format!("saengharness:goal:tick:{}", goal_ui::repo_slug(&key));
        let click = goal_ui::click(&goals, &id, &["a1".to_owned()]).expect("goal id");
        assert!(click.error.is_none(), "{:?}", click.error);
        assert!(
            goal_ui::post_card(&goals, &out, channel, &key).await,
            "repaint"
        );
        let second = goals.get(&key).unwrap().card.expect("card ref");
        let ticked = fetch(&client, channel, message).await;
        out.delete(MessageRef { channel, message })
            .await
            .expect("delete card");
        (posted, ticked, first.message_id, second.message_id)
    });

    let report = format!(
        "posted: {:?} {:?}\nticked: {:?}",
        status_field(&posted.embeds),
        ids(&posted.components),
        ticked
            .embeds
            .iter()
            .flat_map(|e| &e.fields)
            .map(|f| &f.value)
            .collect::<Vec<_>>(),
    );
    println!("{report}");
    assert!(
        posted.flags.is_none_or(|f| f.bits() & 64 == 0),
        "card is ephemeral"
    );
    assert_eq!(status_field(&posted.embeds), "🟢 active", "{report}");
    assert_eq!(
        first, second,
        "repaint posted a new card instead of editing"
    );
    let ticked_text: String = ticked
        .embeds
        .iter()
        .flat_map(|e| &e.fields)
        .map(|f| f.value.as_str())
        .collect();
    assert!(ticked_text.contains("☑ `a1`"), "tick not shown:\n{report}");
}

/// S6.23 (ROADMAP §2 P1): the confirm press starts the loop, its first turn is dropped (no
/// dispatcher), `goal_ui::start_dropped` turns the loop back off and the card repainted in the
/// test channel reads `⏹ ปิดอยู่`, then the notice is posted. Unverified: a real client press.
#[test]
#[ignore = "live: real Discord test channel; run with --ignored"]
fn goal_card_shows_the_loop_off_after_a_dropped_first_turn() {
    let (token, channel) = discord();
    let dir = tempfile::TempDir::new().unwrap();
    let key = repo_key(dir.path());
    let goals =
        Arc::new(Goals::open(&dir.path().join("bot.db"), bot::goal::LOOP_CAP_DEFAULT).unwrap());
    propose(&goals, &key);
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (running, stopped, notice) = rt.block_on(async {
        let out = Out::new(
            Arc::new(Twilight::new(token.clone())),
            SharedRedactor::default(),
        );
        let client = twilight_http::Client::new(token);
        let id = format!("saengharness:goal:confirm:{}", goal_ui::repo_slug(&key));
        let click = goal_ui::click(&goals, &id, &[]).expect("goal id");
        assert!(click.start.is_some(), "confirm returns the first turn");
        assert!(goal_ui::post_card(&goals, &out, channel, &key).await);
        let card = goals.get(&key).unwrap().card.expect("card ref");
        let message = Id::<MessageMarker>::new(card.message_id);
        let running = fetch(&client, channel, message).await;
        // No job side: the shared first-turn path the router and `!goal go` both run (ROADMAP
        // §5.2) stops the loop, repaints the card and returns the notice.
        let text = goal_ui::first_turn(
            None,
            &goals,
            &out,
            channel,
            click.key.as_deref().expect("key"),
        )
        .await
        .expect("a notice");
        let sent = out
            .send(
                channel,
                &bot::out::Message {
                    content: text.clone(),
                    ..Default::default()
                },
            )
            .await
            .expect("notice");
        let stopped = fetch(&client, channel, message).await;
        let notice = fetch(&client, channel, sent).await;
        for m in [message, sent] {
            out.delete(MessageRef {
                channel,
                message: m,
            })
            .await
            .expect("delete");
        }
        (running, stopped, notice)
    });
    let values = |m: &Message| -> String {
        m.embeds
            .iter()
            .flat_map(|e| &e.fields)
            .map(|f| f.value.clone())
            .collect::<Vec<_>>()
            .join(" | ")
    };
    println!(
        "--- S6.23 running: {}\nstopped: {}\nnotice: {}",
        values(&running),
        values(&stopped),
        notice.content
    );
    assert!(values(&running).contains("🔁"), "loop shown on first");
    assert!(
        values(&stopped).contains("⏹"),
        "loop shown off after the drop"
    );
    assert!(!goals.get(&key).unwrap().loop_on);
    assert!(notice.content.contains("!goal go"), "{}", notice.content);
}

/// S6.24 (ROADMAP §5.2): the confirm press's first turn on the one transport — a real test-channel
/// thread, the real `Jobs` (scripted backend, no LLM) behind `goal_ui::first_turn`: the
/// `Job::synthetic` start prompt really runs (its answer posts in the thread), the loop stays on.
/// Unverified: a real client press on the card.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "live: real Discord test channel; run with --ignored"]
async fn goal_first_turn_runs_through_the_real_jobs() {
    let l = crate::smoke_auto_chip::live("S6.24", Vec::new(), false).await;
    let key = repo_key(l._tmp.path());
    let goals = Arc::new(
        Goals::open(&l._tmp.path().join("goals.db"), bot::goal::LOOP_CAP_DEFAULT).unwrap(),
    );
    propose(&goals, &key);
    let id = format!("saengharness:goal:confirm:{}", goal_ui::repo_slug(&key));
    let click = goal_ui::click(&goals, &id, &[]).expect("goal id");
    assert!(click.start.is_some(), "confirm returns the first turn");
    let started = Instant::now();
    let notice = goal_ui::first_turn(
        Some(l.jobs.as_ref() as &dyn bot::dispatch::commands::JobControl),
        &goals,
        &l.out,
        l.thread,
        &key,
    )
    .await;
    let posted = crate::smoke_auto_chip::settle_and_read(&l).await;
    println!(
        "--- S6.24 {} ms; notice {notice:?}; thread messages: {posted:?}",
        started.elapsed().as_millis()
    );
    assert!(notice.is_none(), "the job side took the turn");
    assert!(
        posted.iter().any(|m| m.contains("first answer")),
        "the start turn ran and answered: {posted:?}"
    );
    assert!(goals.get(&key).unwrap().loop_on, "the loop stays on");
    // ROADMAP §5.2: the start turn ran as `TurnKind::GoalLoop`, so the rule hook context the real
    // job wrote before it ran pre-approves the full suite (no prompt-text match); the `!auto`
    // reminder after it is a plain bot turn and gets no approval.
    let suite = l.backend.suite.lock().unwrap().clone();
    println!("--- S6.24 allow_suite per turn: {suite:?}");
    assert_eq!(
        suite.first().map(|t| t.1),
        Some(true),
        "the start turn is pre-approved"
    );
    assert!(
        suite[1..].iter().all(|t| !t.1),
        "later bot turns are not: {suite:?}"
    );
    let _ = l.out.delete_channel(l.thread).await;
    let _ = l.out.delete(l.starter).await;
}

/// S11.220 (owner 2026-11-23, ROADMAP §5.1 option A): a goal loop turn's chips go through the
/// builder `!auto` uses (`auto_chip::next_prompt`). A real test-channel thread, the real `Jobs`
/// (scripted backend, no LLM) with a real goal store and a real git repo: turn 1 suggests an
/// allowed `Docs` chip and a `Commit` chip; the loop's next turn carries the Docs chip under
/// `GOAL_CHIPS_HEAD` and not the commit one, which posts on its own chip card; turn 2 ticks the
/// item and the loop ends. `!auto` is off. Unverified: a real model, a real client press.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "live: real Discord test channel; run with --ignored"]
async fn a_goal_loop_turn_carries_its_allowed_chips() {
    use crate::smoke_auto_chip::chip;
    let l = crate::smoke_auto_chip::live(
        "S11.220",
        vec![
            vec![
                chip("Docs", "Add the goal docs page"),
                chip("Commit", "Commit the change"),
            ],
            Vec::new(),
        ],
        false,
    )
    .await;
    assert!(bot::dispatch::commands::JobControl::auto_chip_set(
        l.jobs.as_ref(),
        l.thread.get(),
        false
    ));
    let key = repo_key(l._tmp.path());
    let goals = Arc::new(
        Goals::open(&l._tmp.path().join("goals.db"), bot::goal::LOOP_CAP_DEFAULT).unwrap(),
    );
    goals
        .propose(&key, "Ship the docs", &["docs page".into()], "", None)
        .unwrap();
    goals.activate(&key).unwrap();
    goals.start_loop(&key).unwrap();
    *l.backend.goals.lock().unwrap() = Some(goals.clone());
    l.backend.replies.lock().unwrap().extend([
        "smoke S11.220: first loop answer".to_owned(),
        format!(
            "smoke S11.220: docs done
{GOAL_MARKER} {{\"met\": [\"a1\"]}}"
        ),
    ]);
    let mut job = bot::dispatch::Job::synthetic(
        l.thread,
        "smoke S11.220: work",
        bot::dispatch::TurnKind::Owner,
    );
    job.repo = Some(l._tmp.path().join("repo"));
    let started = Instant::now();
    l.jobs.start(job, 0);
    let deadline = Instant::now() + std::time::Duration::from_secs(60);
    while !goals.get(&key).is_some_and(|g| g.complete()) {
        assert!(Instant::now() < deadline, "the loop never ticked the item");
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }
    let posted = crate::smoke_auto_chip::settle_and_read(&l).await;
    let prompts = l.backend.prompts.lock().unwrap().clone();
    println!(
        "--- S11.220 {} ms; {} turns; loop prompt tail: {:?}",
        started.elapsed().as_millis(),
        prompts.len(),
        prompts.get(1).map(|p| p
            .lines()
            .skip_while(|l| !l.starts_with("Suggested next steps"))
            .take(3)
            .collect::<Vec<_>>())
    );
    assert_eq!(
        prompts.len(),
        2,
        "the owner turn + one loop turn: {prompts:?}"
    );
    assert!(prompts[1].starts_with(bot::goal::GOAL_LOOP_PROMPT));
    assert!(
        prompts[1].contains(&format!(
            "{}
1. Add the goal docs page",
            bot::auto_chip::GOAL_CHIPS_HEAD
        )),
        "the allowed chip rides the loop prompt: {}",
        prompts[1]
    );
    assert!(
        !prompts[1].contains("Commit the change"),
        "the commit chip is not in it"
    );
    let cards: Vec<&String> = posted
        .iter()
        .filter(|m| m.contains("saengharness:followup:0"))
        .collect();
    println!("--- S11.220 chip cards: {cards:?}");
    assert_eq!(cards.len(), 1, "one chip card: {posted:?}");
    assert!(
        cards[0].contains("**Commit**") && !cards[0].contains("**Docs**"),
        "the card holds the commit chip only: {cards:?}"
    );
    let _ = l.out.delete_channel(l.thread).await;
    let _ = l.out.delete(l.starter).await;
}

/// A goal with one open item and the loop on, wired into the live rig (`!auto` off).
async fn looping_rig(name: &str) -> (crate::smoke_auto_chip::Live, Arc<Goals>, String) {
    let l = crate::smoke_auto_chip::live(name, Vec::new(), false).await;
    assert!(bot::dispatch::commands::JobControl::auto_chip_set(
        l.jobs.as_ref(),
        l.thread.get(),
        false
    ));
    let key = repo_key(l._tmp.path());
    let goals = Arc::new(
        Goals::open(&l._tmp.path().join("goals.db"), bot::goal::LOOP_CAP_DEFAULT)
            .unwrap()
            .with_stall_turns(2),
    );
    goals
        .propose(&key, "Ship the smoke", &["item".into()], "", None)
        .unwrap();
    goals.activate(&key).unwrap();
    goals.start_loop(&key).unwrap();
    *l.backend.goals.lock().unwrap() = Some(goals.clone());
    l.jobs.shared().sessions.save_pending_repo(
        l.thread.get(),
        &l._tmp.path().join("repo").to_string_lossy(),
    );
    (l, goals, key)
}

/// S6.25 (ROADMAP §2): a restart mid-turn left the loop ON and idle. A real test-channel thread,
/// the real `Jobs`, a real goal store: the boot pass (`resume_goal_loops`) starts the loop turn
/// there (the notice and the answer post), a second pass while it runs starts nothing, and a
/// thread with a pending marker is left to the pending-job recovery. Unverified: a real restart.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "live: real Discord test channel; run with --ignored"]
async fn the_boot_pass_restarts_an_idle_goal_loop_in_its_thread() {
    let (l, goals, key) = looping_rig("S6.25").await;
    goals.set_loop_channel(&key, l.thread.get()).unwrap();
    l.backend.replies.lock().unwrap().push_back(format!(
        "smoke S6.25: resumed loop turn\n{GOAL_MARKER} {{\"met\": [\"a1\"]}}"
    ));
    let marker = bot::session::pending::Marker {
        job_id: "s625".into(),
        channel_id: l.thread.get(),
        backend: "anvil".into(),
        prompt: "interrupted".into(),
        message_id: None,
        connecting_message_id: None,
        output_file: String::new(),
        error_file: String::new(),
        pid: None,
        cli_image: None,
        started_at: 0.0,
        kind: bot::dispatch::TurnKind::GoalLoop,
    };
    let pending = l.jobs.shared().pending.clone();
    pending.write(&marker).unwrap();
    let skipped = l.jobs.resume_goal_loops().await;
    pending.delete("s625").unwrap();
    println!("--- S6.25 pass with a pending marker started {skipped}");
    assert_eq!(skipped, 0, "the pending marker is the recovery's");
    let started = Instant::now();
    let first = l.jobs.resume_goal_loops().await;
    let second = l.jobs.resume_goal_loops().await;
    let posted = crate::smoke_auto_chip::settle_and_read(&l).await;
    println!(
        "--- S6.25 {} ms; passes {first}/{second}; thread: {posted:?}",
        started.elapsed().as_millis()
    );
    assert_eq!((first, second), (1, 0), "once, never twice");
    assert!(
        posted.iter().any(|m| m.contains("resumed loop turn")),
        "the loop turn ran in the thread: {posted:?}"
    );
    assert!(
        posted
            .iter()
            .any(|m| m.contains(&bot::goal::loop_resumed_text())),
        "the resume notice posted: {posted:?}"
    );
    assert_eq!(goals.get(&key).unwrap().continuations, 1);
    assert!(goals.get(&key).unwrap().complete());
    let _ = l.out.delete_channel(l.thread).await;
    let _ = l.out.delete(l.starter).await;
}

/// S6.26 (ROADMAP §2): one repo goal, the loop owned by one thread. A real test-channel thread
/// that does NOT own the loop finishes a turn: nothing chains, no cap is spent; once the loop is
/// given to it, the same kind of turn chains the loop turn. Unverified: two real threads.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "live: real Discord test channel; run with --ignored"]
async fn only_the_owner_thread_chains_the_repo_goal_loop() {
    let (l, goals, key) = looping_rig("S6.26").await;
    goals.set_loop_channel(&key, 1).unwrap();
    let repo = l._tmp.path().join("repo");
    let mut turn = bot::dispatch::Job::synthetic(
        l.thread,
        "smoke S6.26: foreign",
        bot::dispatch::TurnKind::Owner,
    );
    turn.repo = Some(repo.clone());
    l.backend.replies.lock().unwrap().extend([
        "smoke S6.26: foreign thread turn".to_owned(),
        "smoke S6.26: owner thread turn".to_owned(),
        format!("smoke S6.26: loop turn\n{GOAL_MARKER} {{\"met\": [\"a1\"]}}"),
    ]);
    l.jobs.start(turn, 0);
    let _ = crate::smoke_auto_chip::settle_and_read(&l).await;
    let foreign = goals.get(&key).unwrap();
    println!(
        "--- S6.26 foreign finish: continuations {}, owner {:?}",
        foreign.continuations, foreign.loop_channel
    );
    assert_eq!(foreign.continuations, 0, "no cap spent by a foreign thread");
    assert_eq!(
        l.backend.prompts.lock().unwrap().len(),
        1,
        "nothing chained"
    );
    goals.set_loop_channel(&key, l.thread.get()).unwrap();
    let mut turn = bot::dispatch::Job::synthetic(
        l.thread,
        "smoke S6.26: owner",
        bot::dispatch::TurnKind::Owner,
    );
    turn.repo = Some(repo);
    l.jobs.start(turn, 0);
    let posted = crate::smoke_auto_chip::settle_and_read(&l).await;
    let prompts = l.backend.prompts.lock().unwrap().clone();
    println!(
        "--- S6.26 owner finish: {} turns; thread: {posted:?}",
        prompts.len()
    );
    assert_eq!(
        prompts.len(),
        3,
        "owner turn + one chained loop turn: {prompts:?}"
    );
    assert!(prompts[2].starts_with(bot::goal::GOAL_LOOP_PROMPT));
    assert!(goals.get(&key).unwrap().complete());
    let _ = l.out.delete_channel(l.thread).await;
    let _ = l.out.delete(l.starter).await;
}

/// S6.27 (ROADMAP §2): the stall check counts advancing progress only. A real test-channel
/// thread, the real `Jobs`, stall limit 2: turn 1 reports `1/9` (advances), turn 2 only rewords it
/// and turn 3 changes nothing — the loop stops with the stall notice in the thread (before, the
/// reworded string reset the count and the loop ran on). Unverified: a real model's wording.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "live: real Discord test channel; run with --ignored"]
async fn reworded_progress_no_longer_keeps_the_goal_loop_alive() {
    let (l, goals, key) = looping_rig("S6.27").await;
    goals.set_loop_channel(&key, l.thread.get()).unwrap();
    let progress = |text: &str, v: &str| {
        format!("smoke S6.27: {text}\n{GOAL_MARKER} {{\"progress\": {{\"a1\": \"{v}\"}}}}")
    };
    l.backend.replies.lock().unwrap().extend([
        "smoke S6.27: start".to_owned(),
        progress("measured", "1/9"),
        progress("reworded", "about one ninth done"),
        "smoke S6.27: stuck".to_owned(),
        "smoke S6.27: never reached".to_owned(),
    ]);
    let mut turn = bot::dispatch::Job::synthetic(
        l.thread,
        "smoke S6.27: work",
        bot::dispatch::TurnKind::Owner,
    );
    turn.repo = Some(l._tmp.path().join("repo"));
    let started = Instant::now();
    l.jobs.start(turn, 0);
    let posted = crate::smoke_auto_chip::settle_and_read(&l).await;
    let turns = l.backend.prompts.lock().unwrap().len();
    println!(
        "--- S6.27 {} ms; {turns} turns; thread: {posted:?}",
        started.elapsed().as_millis()
    );
    assert!(
        !goals.get(&key).unwrap().loop_on,
        "the stall stopped the loop"
    );
    assert_eq!(
        turns, 4,
        "owner turn + 3 loop turns, the 4th loop turn never ran"
    );
    assert!(
        posted
            .iter()
            .any(|m| m.contains(&bot::goal::loop_stall_text(2))),
        "the stall notice posted: {posted:?}"
    );
    let _ = l.out.delete_channel(l.thread).await;
    let _ = l.out.delete(l.starter).await;
}

/// S6.28 (owner 2026-11-23): progress compares the fraction, not the first number. Same rig as
/// S6.27, stall limit 2: `attempt 3: 1/9` (advances), `attempt 4: 1/9` (a bigger first number,
/// same fraction) and a marker-less turn stop the loop; the first-number rule read 3 -> 4 as
/// movement and ran on. Unverified: a real model's wording.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "live: real Discord test channel; run with --ignored"]
async fn a_growing_attempt_counter_is_not_goal_progress() {
    let (l, goals, key) = looping_rig("S6.28").await;
    goals.set_loop_channel(&key, l.thread.get()).unwrap();
    let progress =
        |v: &str| format!("smoke S6.28: {v}\n{GOAL_MARKER} {{\"progress\": {{\"a1\": \"{v}\"}}}}");
    l.backend.replies.lock().unwrap().extend([
        "smoke S6.28: start".to_owned(),
        progress("attempt 3: 1/9"),
        progress("attempt 4: 1/9"),
        "smoke S6.28: stuck".to_owned(),
        "smoke S6.28: never reached".to_owned(),
    ]);
    let mut turn = bot::dispatch::Job::synthetic(
        l.thread,
        "smoke S6.28: work",
        bot::dispatch::TurnKind::Owner,
    );
    turn.repo = Some(l._tmp.path().join("repo"));
    let started = Instant::now();
    l.jobs.start(turn, 0);
    let posted = crate::smoke_auto_chip::settle_and_read(&l).await;
    let turns = l.backend.prompts.lock().unwrap().len();
    println!(
        "--- S6.28 {} ms; {turns} turns; thread: {posted:?}",
        started.elapsed().as_millis()
    );
    assert!(
        !goals.get(&key).unwrap().loop_on,
        "the stall stopped the loop"
    );
    assert_eq!(
        turns, 4,
        "owner turn + 3 loop turns, the 4th loop turn never ran"
    );
    assert!(
        posted
            .iter()
            .any(|m| m.contains(&bot::goal::loop_stall_text(2))),
        "the stall notice posted: {posted:?}"
    );
    let _ = l.out.delete_channel(l.thread).await;
    let _ = l.out.delete(l.starter).await;
}

/// S6.29 (ROADMAP §2 cost guard): a real test-channel thread, the real `Jobs`, a real goal store
/// and a real `turn_usage` ledger (bot.db file); each scripted turn records 400 input tokens the
/// way `Backends::run_on` does. Token cap 1000, stall check off: the owner turn + 2 loop turns
/// reach 1200 >= 1000, the loop stops with `loop_tokens_text(1200, 1000)` in the thread and the
/// 4th reply is never used. Unverified: a real backend's reported usage.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "live: real Discord test channel; run with --ignored"]
async fn the_goal_loop_stops_at_its_ledger_token_cap() {
    let (l, _, key) = looping_rig("S6.29").await;
    let goals = Arc::new(
        Goals::open(&l._tmp.path().join("goals.db"), bot::goal::LOOP_CAP_DEFAULT)
            .unwrap()
            .with_stall_turns(0)
            .with_token_cap(1_000),
    );
    *l.backend.goals.lock().unwrap() = Some(goals.clone());
    goals.set_loop_channel(&key, l.thread.get()).unwrap();
    let ledger_db =
        common::store::open(&l._tmp.path().join("ledger.db"), &[bot::MIGRATIONS]).unwrap();
    let ledger = Arc::new(bot::turn_usage::Ledger::new(
        ledger_db,
        common::usage::pricing::PricingMap::default(),
    ));
    *l.backend.ledger.lock().unwrap() = Some((ledger.clone(), 400));
    l.backend.replies.lock().unwrap().extend([
        "smoke S6.29: start".to_owned(),
        "smoke S6.29: loop turn 1".to_owned(),
        "smoke S6.29: loop turn 2".to_owned(),
        "smoke S6.29: never reached".to_owned(),
    ]);
    let mut turn = bot::dispatch::Job::synthetic(
        l.thread,
        "smoke S6.29: work",
        bot::dispatch::TurnKind::Owner,
    );
    turn.repo = Some(l._tmp.path().join("repo"));
    let started = Instant::now();
    l.jobs.start(turn, 0);
    let posted = crate::smoke_auto_chip::settle_and_read(&l).await;
    let turns = l.backend.prompts.lock().unwrap().len();
    let spent = bot::goal::loop_tokens(&ledger.rows(0), l.thread.get(), 0);
    println!(
        "--- S6.29 {} ms; {turns} turns; ledger {spent} tokens; thread: {posted:?}",
        started.elapsed().as_millis()
    );
    assert!(
        !goals.get(&key).unwrap().loop_on,
        "the token cap stopped the loop"
    );
    assert_eq!(turns, 3, "owner turn + 2 loop turns, then the cap");
    assert_eq!(spent, 1_200);
    assert!(
        posted
            .iter()
            .any(|m| m.contains(&bot::goal::loop_tokens_text(1_200, 1_000))),
        "the token-cap notice posted: {posted:?}"
    );
    let _ = l.out.delete_channel(l.thread).await;
    let _ = l.out.delete(l.starter).await;
}

/// S6.33 (owner 2026-11-24): the unlimited defaults (0 = no cap) reach the real loop and chain.
/// A real test-channel thread, the real `Jobs`, a goal store opened by the boot wiring's own
/// reader (`Goals::open_with`) over a config with no goal keys: the started loop carries cap 0 and
/// no deadline (`loop_until` 0), the card posted in the thread reads `0/∞`, the `!auto` caps read
/// through the real `Backends` are 0 / 0, and one owner turn chains a loop turn that ticks the
/// item (a 0 cap never stops the chain).
#[tokio::test(flavor = "multi_thread")]
#[ignore = "live: real Discord test channel; run with --ignored"]
async fn the_unlimited_defaults_reach_the_goal_loop_and_the_auto_chain() {
    use bot::jobs::RunBackend;
    let l = crate::smoke_auto_chip::live("S6.33", Vec::new(), false).await;
    assert!(bot::dispatch::commands::JobControl::auto_chip_set(
        l.jobs.as_ref(),
        l.thread.get(),
        false
    ));
    let key = repo_key(l._tmp.path());
    let settings = config::load(&l._tmp.path().join("goal-config.toml"), |_| None).unwrap();
    let goals = Arc::new(Goals::open_with(&l._tmp.path().join("goals.db"), &settings).unwrap());
    goals
        .propose(&key, "Ship the smoke", &["item".into()], "", None)
        .unwrap();
    goals.activate(&key).unwrap();
    let goal = goals.start_loop(&key).unwrap().expect("loop started");
    goals.set_loop_channel(&key, l.thread.get()).unwrap();
    *l.backend.goals.lock().unwrap() = Some(goals.clone());
    let auto = l.backend.auto_chip_limits();
    println!(
        "--- S6.33 loop cap {} until {}; auto {auto:?}",
        goal.loop_cap, goal.loop_until
    );
    assert_eq!(
        (goal.loop_cap, goal.loop_until),
        (0, 0),
        "no cap, no deadline"
    );
    assert_eq!((auto.max_turns, auto.max_hours), (0, 0));

    assert!(goal_ui::post_card(&goals, &l.out, l.thread, &key).await);
    let card = goals.get(&key).unwrap().card.expect("card ref");
    let client = twilight_http::Client::new(l.token.clone());
    let posted = fetch(&client, l.thread, Id::new(card.message_id)).await;
    let fields: Vec<String> = posted
        .embeds
        .iter()
        .flat_map(|e| &e.fields)
        .map(|f| f.value.clone())
        .collect();
    println!("--- S6.33 card fields: {fields:?}");
    assert!(
        fields.iter().any(|f| f.contains("0/∞")),
        "the card shows the unlimited cap: {fields:?}"
    );

    l.backend.replies.lock().unwrap().extend([
        "smoke S6.33: owner turn".to_owned(),
        format!("smoke S6.33: loop turn\n{GOAL_MARKER} {{\"met\": [\"a1\"]}}"),
    ]);
    let mut turn = bot::dispatch::Job::synthetic(
        l.thread,
        "smoke S6.33: work",
        bot::dispatch::TurnKind::Owner,
    );
    turn.repo = Some(l._tmp.path().join("repo"));
    let started = Instant::now();
    l.jobs.start(turn, 0);
    let thread = crate::smoke_auto_chip::settle_and_read(&l).await;
    let prompts = l.backend.prompts.lock().unwrap().clone();
    let after = goals.get(&key).unwrap();
    println!(
        "--- S6.33 {} ms; {} turns; continuations {}/{}; thread: {}",
        started.elapsed().as_millis(),
        prompts.len(),
        after.continuations,
        after.loop_cap,
        thread.len()
    );
    assert_eq!(prompts.len(), 2, "owner turn + one loop turn: {prompts:?}");
    assert!(prompts[1].starts_with(bot::goal::GOAL_LOOP_PROMPT));
    assert_eq!((after.continuations, after.loop_cap), (1, 0));
    assert!(after.complete());
    let _ = l.out.delete_channel(l.thread).await;
    let _ = l.out.delete(l.starter).await;
}

/// S6.34 (owner 2026-11-24): one goal-loop turn cannot outlive the loop's deadline. A real
/// test-channel thread, the real `Jobs`, the real `Backends::watch_limits` over the same goal
/// store; the loop's deadline is set 75 s out, and the loop turn runs a real child (a 300 s
/// `ping`) under the real `run_cli` + `WatchHooks` with the limits the job gets. The watchdog
/// cap is the time left (~75 s, not the 336 h long cap), the child is killed at it, and the loop
/// stops with the deadline notice instead of scheduling a retry.
#[cfg(windows)]
#[tokio::test(flavor = "multi_thread")]
#[ignore = "live: real Discord test channel + a real child; run with --ignored"]
async fn a_goal_loop_turn_is_killed_at_the_loop_deadline() {
    let (l, goals, key) = looping_rig("S6.34").await;
    goals.set_loop_channel(&key, l.thread.get()).unwrap();
    *l.backend.watched.lock().unwrap() = Some("ping -n 300 -w 1000 127.0.0.1 >nul".into());
    l.backend
        .replies
        .lock()
        .unwrap()
        .push_back("smoke S6.34: owner turn".to_owned());
    let until = bot::goal::now() + 75;
    rusqlite::Connection::open(l._tmp.path().join("goals.db"))
        .unwrap()
        .execute("UPDATE goal SET loop_until = ?1", [until])
        .unwrap();
    let mut turn = bot::dispatch::Job::synthetic(
        l.thread,
        "smoke S6.34: work",
        bot::dispatch::TurnKind::Owner,
    );
    turn.repo = Some(l._tmp.path().join("repo"));
    let started = Instant::now();
    l.jobs.start(turn, 0);
    // The loop turn runs ~75 s: longer than `settle_and_read`'s own 60 s wait.
    while l.jobs.is_running(l.thread.get()) {
        assert!(
            started.elapsed() < std::time::Duration::from_secs(180),
            "the loop turn outlived its deadline cap"
        );
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    }
    let took = started.elapsed();
    let posted = crate::smoke_auto_chip::settle_and_read(&l).await;
    let runs = l.backend.watch_runs.lock().unwrap().clone();
    let after = goals.get(&key).unwrap();
    println!(
        "--- S6.34 {} ms; watched runs (cap s, end): {runs:?}; loop_on {}; thread: {posted:?}",
        took.as_millis(),
        after.loop_on
    );
    assert_eq!(runs.len(), 1, "one loop turn ran the child: {runs:?}");
    let (cap, end) = &runs[0];
    assert!(
        (60.0..=76.0).contains(cap),
        "the cap is the time left, not the long cap: {cap}"
    );
    assert!(end.starts_with("killed:"), "the watchdog killed it: {end}");
    assert!(took < std::time::Duration::from_secs(120), "{took:?}");
    assert!(!after.loop_on, "the deadline stopped the loop");
    assert_eq!(after.loop_errors, 0, "no retry counted past the deadline");
    assert!(
        posted
            .iter()
            .any(|m| m.contains(&bot::goal::loop_time_text())),
        "the deadline notice posted: {posted:?}"
    );
    let _ = l.out.delete_channel(l.thread).await;
    let _ = l.out.delete(l.starter).await;
}

/// S6.35 (owner 2026-11-24, gate A): the scheduler's retry of a failed loop turn is capped at the
/// loop deadline too. Same rig as S6.34, but the turn enters the way a fired retry does: the
/// real `card_job::start_watched` (the scheduler's `Host::start`) with the exact loop prompt as a
/// `Bot` job; `Jobs` relabels it `GoalLoop`, so `watch_limits` cuts its cap to the time left.
#[cfg(windows)]
#[tokio::test(flavor = "multi_thread")]
#[ignore = "live: real Discord test channel + a real child; run with --ignored"]
async fn a_scheduled_loop_retry_is_killed_at_the_loop_deadline() {
    let (l, goals, key) = looping_rig("S6.35").await;
    goals.set_loop_channel(&key, l.thread.get()).unwrap();
    *l.backend.watched.lock().unwrap() = Some("ping -n 300 -w 1000 127.0.0.1 >nul".into());
    let until = bot::goal::now() + 75;
    rusqlite::Connection::open(l._tmp.path().join("goals.db"))
        .unwrap()
        .execute("UPDATE goal SET loop_until = ?1", [until])
        .unwrap();
    let started = Instant::now();
    let fired =
        bot::card_job::start_watched(&*l.jobs, l.thread.get(), bot::goal::GOAL_LOOP_PROMPT, false);
    assert!(fired.is_some(), "the retry started");
    while l.jobs.is_running(l.thread.get()) {
        assert!(
            started.elapsed() < std::time::Duration::from_secs(180),
            "the retry outlived its deadline cap"
        );
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    }
    let took = started.elapsed();
    let posted = crate::smoke_auto_chip::settle_and_read(&l).await;
    let runs = l.backend.watch_runs.lock().unwrap().clone();
    let after = goals.get(&key).unwrap();
    println!(
        "--- S6.35 {} ms; watched runs (cap s, end): {runs:?}; loop_on {}; thread: {posted:?}",
        took.as_millis(),
        after.loop_on
    );
    assert_eq!(runs.len(), 1, "the retry ran the child once: {runs:?}");
    let (cap, end) = &runs[0];
    assert!(
        (60.0..=76.0).contains(cap),
        "the retry's cap is the time left, not the 24 h normal cap: {cap}"
    );
    assert!(end.starts_with("killed:"), "the watchdog killed it: {end}");
    assert!(!after.loop_on, "the deadline stopped the loop");
    assert!(
        posted
            .iter()
            .any(|m| m.contains(&bot::goal::loop_time_text())),
        "the deadline notice posted: {posted:?}"
    );
    let _ = l.out.delete_channel(l.thread).await;
    let _ = l.out.delete(l.starter).await;
}

/// S6.30 (ROADMAP §2 P3, 2026-11-23): a real test-channel thread owning the loop. An owner turn
/// chains the loop turn and adds no stall (only loop turns count); then a loop turn started after
/// the goal is cleared never reaches the backend and leaves no connecting card in the thread.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "live: real Discord test channel; run with --ignored"]
async fn owner_turns_add_no_stall_and_a_loop_turn_after_a_clear_runs_nothing() {
    let (l, goals, key) = looping_rig("S6.30").await;
    goals.set_loop_channel(&key, l.thread.get()).unwrap();
    l.backend.replies.lock().unwrap().extend([
        "smoke S6.30: owner chat turn".to_owned(),
        "smoke S6.30: loop turn, still stuck".to_owned(),
        "smoke S6.30: never reached".to_owned(),
    ]);
    let mut turn = bot::dispatch::Job::synthetic(
        l.thread,
        "smoke S6.30: owner",
        bot::dispatch::TurnKind::Owner,
    );
    turn.repo = Some(l._tmp.path().join("repo"));
    let started = Instant::now();
    l.jobs.start(turn, 0);
    let _ = crate::smoke_auto_chip::settle_and_read(&l).await;
    let after = goals.get(&key).unwrap();
    let prompts = l.backend.prompts.lock().unwrap().clone();
    println!(
        "--- S6.30 owner + loop: {} turns, stall {}, {} ms",
        prompts.len(),
        after.loop_stall,
        started.elapsed().as_millis()
    );
    // stall_turns 2: owner turn 0 (ROADMAP §2 P3), loop turn 1, loop turn 2 = stop. When the
    // owner turn counted, the loop stopped after one loop turn (2 prompts).
    assert_eq!(prompts.len(), 3, "owner turn + two loop turns: {prompts:?}");
    assert!(
        prompts[1..]
            .iter()
            .all(|p| p.starts_with(bot::goal::GOAL_LOOP_PROMPT))
    );
    assert_eq!(after.loop_stall, 2, "{after:?}");
    assert!(!after.loop_on, "the stall stopped it");
    goals.stop_loop(&key).unwrap();
    let _ = crate::smoke_auto_chip::settle_and_read(&l).await;
    let before = l.backend.prompts.lock().unwrap().len();
    goals.clear(&key, "smoke S6.30").unwrap();
    l.jobs.start(
        bot::dispatch::Job::synthetic(
            l.thread,
            bot::goal::GOAL_LOOP_PROMPT,
            bot::dispatch::TurnKind::GoalLoop,
        ),
        0,
    );
    let posted = crate::smoke_auto_chip::settle_and_read(&l).await;
    let after_clear = l.backend.prompts.lock().unwrap().len();
    println!(
        "--- S6.30 after clear: prompts {before} -> {after_clear}; {} ms; thread: {}",
        started.elapsed().as_millis(),
        posted.len()
    );
    assert_eq!(after_clear, before, "the cleared loop's turn ran nothing");
    assert!(
        !posted.iter().any(|m| m.contains("⏳ job")),
        "no connecting card left: {posted:?}"
    );
    let _ = l.out.delete_channel(l.thread).await;
    let _ = l.out.delete(l.starter).await;
}

/// The real `Commands` over the live rig's real `Jobs` (only `!goal` is driven): goals wired,
/// the rest idle or temp-dir only.
pub(crate) fn live_commands(l: &crate::smoke_auto_chip::Live, goals: &Arc<Goals>) -> Arc<Commands> {
    let tmp = l._tmp.path();
    let db = || common::store::open(&tmp.join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let accounts = Arc::new(bot::claude::account::Accounts::new(
        tmp.join("home"),
        bot::claude::account::AccountSettings::default(),
        db(),
        bot::claude::account::AccountHooks::default(),
    ));
    let live = rusqlite::Connection::open_in_memory().unwrap();
    live.execute_batch(bot::live_progress::SCHEMA).unwrap();
    let queue = EditQueue::new(l.out.clone(), Timing::default());
    let sessions = Arc::new(bot::session::SessionStore::new(tmp, "anvil", db()));
    Arc::new(Commands {
        jobs: l.jobs.clone(),
        procs: Arc::new(bot::kill_job::JobProcs::default()),
        accounts: accounts.clone(),
        models: Arc::new(bot::model_resolve::Models {
            threads: sessions.clone(),
            claude: Arc::new(bot::claude::profile::ProfileStore::new(
                tmp,
                bot::claude::profile::BootDefaults {
                    model: String::new(),
                    effort: String::new(),
                },
                accounts,
            )),
            backends: Vec::new(),
            profiles: None,
        }),
        progress: bot::live_progress::LiveProgress::new(
            live,
            bot::live_progress::Settings::default(),
            queue,
        ),
        limit: None,
        usage: None,
        memory: None,
        balance: Arc::new(bot::balance::Balance::new(
            Arc::new(NoHttp),
            String::new(),
            bot::claude::usage::UsageFetcher::monotonic(),
        )),
        skills: None,
        eval: None,
        work: None,
        ledger: None,
        goals: Some(goals.clone()),
        browser: Default::default(),
        bsk: None,
        forget: None,
        sessions,
    })
}

struct NoHttp;

impl bot::claude::usage::UsageHttp for NoHttp {
    fn get(&self, _: &str, _: &[(&str, String)]) -> bot::claude::usage::HttpReply {
        bot::claude::usage::HttpReply {
            status: 0,
            body: None,
            headers: Vec::new(),
        }
    }
}

const OWNER: u64 = 42;

/// S6.31 (ROADMAP §2 tests, 2026-11-23): click path == command path. In one real test-channel
/// thread over the real `Jobs`: the goal card's confirm press through the real `Router`
/// (`Router::click`) and `!goal go` through the real `Dispatcher` start the same first turn on
/// the same goal: both runs are `GOAL_START_PROMPT` in that thread, both answers post there,
/// and both paths give the loop to the thread. Unverified: a real client press (synthetic
/// interaction, Discord rejects its ack).
#[tokio::test(flavor = "multi_thread")]
#[ignore = "live: real Discord test channel; run with --ignored"]
async fn the_confirm_press_and_goal_go_start_the_same_turn() {
    let l = crate::smoke_auto_chip::live("S6.31", Vec::new(), false).await;
    assert!(bot::dispatch::commands::JobControl::auto_chip_set(
        l.jobs.as_ref(),
        l.thread.get(),
        false
    ));
    let key = repo_key(l._tmp.path());
    l.jobs.shared().sessions.save_pending_repo(
        l.thread.get(),
        &l._tmp.path().join("repo").to_string_lossy(),
    );
    let goals = Arc::new(
        Goals::open(&l._tmp.path().join("goals.db"), bot::goal::LOOP_CAP_DEFAULT).unwrap(),
    );
    goals
        .propose(&key, "Ship the smoke", &["item".into()], "", None)
        .unwrap();
    *l.backend.goals.lock().unwrap() = Some(goals.clone());
    l.backend.replies.lock().unwrap().extend([
        "smoke S6.31: click start".to_owned(),
        "smoke S6.31: command start".to_owned(),
    ]);
    let commands = live_commands(&l, &goals);
    let started = Instant::now();
    // The click: the real router, the card's real confirm id.
    let (turns, _turns_rx) = tokio::sync::mpsc::unbounded_channel();
    let router = bot::router::Router::new(
        EditQueue::new(l.out.clone(), Timing::default()),
        Arc::new(bot::cards::Cards::new(
            common::store::open(&l._tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap(),
        )),
        Some(l.starter.channel),
        Some(Id::new(OWNER)),
        turns,
    )
    .with_goals(Some(goals.clone()))
    .with_jobs(Some(
        l.jobs.clone() as Arc<dyn bot::dispatch::commands::JobControl>
    ))
    .with_commands(commands.clone());
    router
        .click(bot::router::Click {
            custom_id: format!("saengharness:goal:confirm:{}", goal_ui::repo_slug(&key)),
            user: Some(Id::new(OWNER)),
            channel: Some(l.thread),
            parent: Some(l.starter.channel),
            interaction: bot::out::Interaction {
                application_id: Id::new(1),
                id: Id::new(2),
                token: "smoke-token-no-such-interaction".to_owned(),
                message: Some(l.starter),
                acknowledged: false,
            },
            components: Vec::new(),
            v2: false,
            values: Vec::new(),
        })
        .await;
    let _ = crate::smoke_auto_chip::settle_and_read(&l).await;
    let by_click = goals.get(&key).unwrap();
    goals.stop_loop(&key).unwrap();
    // The command: the real dispatcher, an owner message in the thread.
    let (jobs_tx, _jobs_rx) = tokio::sync::mpsc::unbounded_channel();
    let dispatcher = bot::dispatch::Dispatcher::new(
        l.out.clone(),
        Some(l.starter.channel),
        Some(Id::new(OWNER)),
        Box::new(|_, t| t.to_owned()),
        jobs_tx,
    )
    .with_commands(commands);
    dispatcher
        .handle(bot::dispatch::Input::Message(bot::dispatch::Incoming {
            id: Id::new(3),
            channel: l.thread,
            parent: Some(l.starter.channel),
            author: Id::new(OWNER),
            own: false,
            content: "!goal go".to_owned(),
            material: false,
            title: None,
        }))
        .await;
    let posted = crate::smoke_auto_chip::settle_and_read(&l).await;
    let by_command = goals.get(&key).unwrap();
    goals.stop_loop(&key).unwrap();
    let prompts = l.backend.prompts.lock().unwrap().clone();
    let channels = l.backend.channels.lock().unwrap().clone();
    let suite = l.backend.suite.lock().unwrap().clone();
    println!(
        "--- S6.31 {} ms; channels {channels:?}; suite {suite:?}; owners {:?}/{:?}",
        started.elapsed().as_millis(),
        by_click.loop_channel,
        by_command.loop_channel
    );
    let starts: Vec<(u64, bool)> = prompts
        .iter()
        .zip(&channels)
        .zip(&suite)
        .filter(|((p, _), _)| p.starts_with(bot::goal::GOAL_START_PROMPT))
        .map(|((_, c), s)| (*c, s.1))
        .collect();
    assert_eq!(
        starts,
        [(l.thread.get(), true), (l.thread.get(), true)],
        "one start turn per path, same thread, same GoalLoop kind: {prompts:?}"
    );
    assert_eq!(
        (by_click.loop_channel, by_command.loop_channel),
        (Some(l.thread.get()), Some(l.thread.get()))
    );
    for answer in ["click start", "command start"] {
        assert!(
            posted.iter().any(|m| m.contains(answer)),
            "{answer} not posted: {posted:?}"
        );
    }
    let _ = l.out.delete_channel(l.thread).await;
    let _ = l.out.delete(l.starter).await;
}

/// S6.32 (ROADMAP §2 tests, 2026-11-23): two real test-channel threads bound to one repo, both
/// running owner turns while the repo's goal loop runs (cap 2). Thread A owns the loop: both
/// chained loop turns run in A, B chains nothing. Then the loop starts again owned by B: both
/// loop turns run in B. Unverified: a real model.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "live: real Discord test channel; run with --ignored"]
async fn two_threads_on_one_repo_each_keep_their_own_goal_loop() {
    let l = crate::smoke_auto_chip::live("S6.32 A", Vec::new(), false).await;
    let other_starter = l
        .out
        .send(
            l.starter.channel,
            &bot::out::Message {
                content: "smoke S6.32 B".to_owned(),
                ..Default::default()
            },
        )
        .await
        .expect("second starter");
    let other_starter = MessageRef {
        channel: l.starter.channel,
        message: other_starter,
    };
    let other = l
        .out
        .create_thread_from_message(other_starter, "smoke S6.32 B")
        .await
        .expect("second thread");
    let key = repo_key(l._tmp.path());
    let repo = l._tmp.path().join("repo");
    for t in [l.thread, other] {
        assert!(bot::dispatch::commands::JobControl::auto_chip_set(
            l.jobs.as_ref(),
            t.get(),
            false
        ));
        l.jobs
            .shared()
            .sessions
            .save_pending_repo(t.get(), &repo.to_string_lossy());
    }
    let goals = Arc::new(Goals::open(&l._tmp.path().join("goals.db"), 2).unwrap());
    goals
        .propose(&key, "Ship the smoke", &["item".into()], "", None)
        .unwrap();
    goals.activate(&key).unwrap();
    *l.backend.goals.lock().unwrap() = Some(goals.clone());
    let started = Instant::now();
    let mut rounds = Vec::new();
    for owner in [l.thread, other] {
        let skip = l.backend.channels.lock().unwrap().len();
        goals.start_loop(&key).unwrap();
        goals.set_loop_channel(&key, owner.get()).unwrap();
        for t in [l.thread, other] {
            let mut turn = bot::dispatch::Job::synthetic(
                t,
                "smoke S6.32: owner chat",
                bot::dispatch::TurnKind::Owner,
            );
            turn.repo = Some(repo.clone());
            l.jobs.start(turn, 0);
        }
        let deadline = Instant::now() + std::time::Duration::from_secs(60);
        while goals.get(&key).is_some_and(|g| g.loop_on)
            || l.jobs.is_running(l.thread.get())
            || l.jobs.is_running(other.get())
        {
            assert!(Instant::now() < deadline, "the loop never hit its cap");
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        }
        let prompts = l.backend.prompts.lock().unwrap().clone();
        let channels = l.backend.channels.lock().unwrap().clone();
        let loop_channels: Vec<u64> = prompts[skip..]
            .iter()
            .zip(&channels[skip..])
            .filter(|(p, _)| p.starts_with(bot::goal::GOAL_LOOP_PROMPT))
            .map(|(_, c)| *c)
            .collect();
        rounds.push((owner.get(), loop_channels));
    }
    let posted_b = twilight_http::Client::new(l.token.clone())
        .channel_messages(other)
        .limit(20)
        .await
        .expect("read thread B")
        .models()
        .await
        .expect("decode thread B")
        .len();
    let posted_a = crate::smoke_auto_chip::settle_and_read(&l).await.len();
    println!(
        "--- S6.32 {} ms; A={} B={}; rounds (owner, loop turn channels): {rounds:?}; messages A {posted_a} B {posted_b}",
        started.elapsed().as_millis(),
        l.thread.get(),
        other.get()
    );
    for (owner, loop_channels) in &rounds {
        assert_eq!(
            loop_channels,
            &vec![*owner, *owner],
            "the loop stays in its owner thread"
        );
    }
    let _ = l.out.delete_channel(other).await;
    let _ = l.out.delete(other_starter).await;
    let _ = l.out.delete_channel(l.thread).await;
    let _ = l.out.delete(l.starter).await;
}
