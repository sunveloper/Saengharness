//! Live smoke S11.218 (docs/smoke-checks.md, docs/next-turn.md): the next-turn arbiter (ROADMAP
//! §5.1, owner option A). A real Discord thread in the test channel, the real `Jobs` + `Cards` +
//! `Out` over the scripted backend of `smoke_auto_chip` (no LLM). `!auto` and `!continue 2` are
//! both on; turn 1 suggests one allowed chip, every later turn none. Before, one finish started an
//! auto turn AND a continue nudge and spent a continue round on it. Asserts: the turns run one at a
//! time in the arbiter's order (auto's chip, auto's one reminder, then the continue nudges), each
//! `!continue` round is spent only on a turn continue won, and both stop lines post. Deletes the
//! thread and the starter. Unverified: a real model, a real `!continue` typed in the client.
//! Run: `cargo test --test all smoke_next_turn:: -- --ignored --nocapture`.

use std::time::Instant;

use bot::dispatch::commands::{CONTINUE_NUDGE_PROMPT, JobControl};
use bot::dispatch::{Job, TurnKind};

use crate::smoke_auto_chip::{chip, live, settle_and_read};

#[tokio::test(flavor = "multi_thread")]
#[ignore = "live: a real Discord thread in the test channel; run with --ignored"]
async fn auto_and_continue_start_one_turn_per_finish() {
    let l = live(
        "S11.218",
        vec![vec![chip("Docs", "Add the auto-chip docs page")]],
        false,
    )
    .await;
    l.jobs.continue_on(l.thread.get(), 2);
    let started = Instant::now();
    l.jobs.start(
        Job::synthetic(l.thread, "smoke S11.218: work", TurnKind::Owner),
        0,
    );
    let posted = settle_and_read(&l).await;
    let heads: Vec<String> = l
        .backend
        .suite
        .lock()
        .unwrap()
        .iter()
        .map(|(head, _)| head.clone())
        .collect();
    println!(
        "--- S11.218 {} ms; turns: {heads:?}; thread: {posted:?}",
        started.elapsed().as_millis()
    );
    let head = |p: &str| p.chars().take(40).collect::<String>();
    let remind = head(bot::auto_chip::REMIND_PROMPT);
    let nudge = head(CONTINUE_NUDGE_PROMPT);
    assert_eq!(
        heads,
        [
            head("smoke S11.218: work"),
            head("Add the auto-chip docs page"),
            remind.clone(),
            nudge.clone(),
            remind.clone(),
            nudge,
            remind,
        ],
        "one bot turn per finish, in arbiter order"
    );
    let has = |needle: &str| posted.iter().any(|m| m.contains(needle));
    assert!(has("ran the queued chip"), "auto's chip ran: {posted:?}");
    assert!(
        has("2 รอบแล้ว") || has("all 2 rounds used"),
        "continue spent exactly its 2 rounds: {posted:?}"
    );
    let _ = l.out.delete_channel(l.thread).await;
    let _ = l.out.delete(l.starter).await;
}
