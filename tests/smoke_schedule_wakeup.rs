//! Live smoke S11.6 (docs/smoke-checks.md, docs/harness.md#schedule_wakeup): a real DeepSeek
//! harness turn through `Backends::run` (real spawn, the bot's per-turn env) calls
//! `schedule_wakeup`; the one-shot row lands in the rig's bot.db for the rig's thread; the real
//! `scheduler::run_due` past its time hands the prompt to a host that runs it as the next turn of
//! the same thread (`Backends::run`), which answers; the row is gone and never fires again.
//! Owner 2026-11-09: every row waits for the owner's ✅ (`Lounge::confirm_wakeup`) first.
//! The scheduling turn's reply carries the ⏰ wakeup notice with the row's run time.
//! Needs what `smoke_harness_rollover` needs (DeepSeek key). No Discord.
//! Run: `cargo test --test all smoke_schedule_wakeup:: -- --ignored --nocapture`.

use std::sync::{Arc, Mutex};

use bot::lounge::Lounge;
use bot::out::ChannelState;
use bot::scheduler::{self, Host, HostFut};

use crate::smoke_harness_rollover::{CID, rig_with};

#[derive(Default)]
struct Queue(Mutex<Vec<(i64, String)>>);

impl Host for Queue {
    fn state(&self, _channel: i64) -> HostFut<'_, Option<ChannelState>> {
        Box::pin(async { Some(ChannelState::Open) })
    }
    fn start(&self, channel: i64, prompt: String) -> bool {
        self.0.lock().unwrap().push((channel, prompt));
        true
    }
}

#[test]
#[ignore = "live: real z.ai GLM turns; run with --ignored"]
fn a_real_turn_schedules_a_wakeup_and_the_scheduler_runs_it_once() {
    let db = tempfile::tempdir().unwrap();
    let lounge = Arc::new(Lounge::open(&db.path().join("bot.db")).unwrap());
    let rig = rig_with(&[], &[]).with_lounge(lounge.clone());
    let reply = rig.turn(
        "smoke-s11-6a",
        "Use the schedule_wakeup tool now: delay_seconds 60, prompt \"Reply with the single word WOKE.\". Then reply with SCHEDULED only.",
    );
    let tasks = lounge.tasks().unwrap();
    println!("reply {reply:?}; tasks {tasks:?}");
    assert_eq!(tasks.len(), 1, "{tasks:?}");
    let task = &tasks[0];
    assert!(task.once && task.channel_id == CID as i64, "{task:?}");
    // Owner 2026-10-29: the reply announces the wakeup (run time + why) before it fires.
    assert!(
        reply.contains('⏰') && reply.contains(&bot::live_progress::clock(task.next_run_at)),
        "{reply}"
    );
    assert!(task.prompt.contains("WOKE"), "{task:?}");
    assert_eq!(
        task.state,
        bot::lounge::WAKE_ASKED,
        "waits for the owner's ✅"
    );
    lounge
        .confirm_wakeup(task.id, bot::lounge::now())
        .unwrap()
        .expect("armed");
    let host = Queue::default();
    let rt = tokio::runtime::Runtime::new().unwrap();
    assert_eq!(
        rt.block_on(scheduler::run_due(&lounge, &host, task.next_run_at - 1.0)),
        0
    );
    assert_eq!(
        rt.block_on(scheduler::run_due(&lounge, &host, task.next_run_at + 1.0)),
        1
    );
    assert!(
        lounge.tasks().unwrap().is_empty(),
        "one-shot row left behind"
    );
    assert_eq!(
        rt.block_on(scheduler::run_due(
            &lounge,
            &host,
            task.next_run_at + 3600.0
        )),
        0
    );
    let fired = host.0.lock().unwrap().clone();
    assert_eq!(fired.len(), 1);
    let woke = rig.turn("smoke-s11-6b", &fired[0].1);
    assert!(woke.to_uppercase().contains("WOKE"), "{woke}");
}

/// Live S11.150 (owner 2026-11-09): `schedule_wakeup` is a base tool and every wakeup waits for
/// the owner. A real DeepSeek turn with NO `!tool on` bundle schedules one in a real bot.db
/// (unconfirmed); the confirm card (`wakeup::card`) is posted to the real Discord test channel and
/// read back with its ✅/❌ ids; unconfirmed it never fires; ✅ (`confirm_wakeup`, what the click
/// runs) arms it; `!wakeup` lists it; `!wakeup cancel w<id>` (`stop_wakeup`) stops it and the
/// scheduler fires 0; the note block rides the next message once. Unverified: a real client click.
#[test]
#[ignore = "live: real z.ai GLM turn + real Discord test channel; run with --ignored"]
fn a_wakeup_waits_for_the_owners_confirm_card_and_cancel_leaves_a_note() {
    use bot::lifecycle::{CHANNEL_KEY, TOKEN_KEY};
    use bot::out::{MessageRef, Out, Twilight};
    let dev = common::config::load(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(".dev")
            .join("config.toml"),
        |_| None,
    )
    .expect(".dev/config.toml: the owner copies it");
    let token = dev.str(TOKEN_KEY);
    let channel = dev.str(CHANNEL_KEY);
    assert!(
        channel.trim() != std::env::var(CHANNEL_KEY.name).unwrap_or_default().trim(),
        "{CHANNEL_KEY} in .dev is the hosting bot's channel; set the test channel"
    );
    let channel = twilight_model::id::Id::new(channel.trim().parse().expect("test channel id"));

    let db = tempfile::tempdir().unwrap();
    let lounge = Arc::new(Lounge::open(&db.path().join("bot.db")).unwrap());
    let rig = rig_with(&[], &[]).with_lounge(lounge.clone());
    assert!(rig.sessions.get_tools(CID).is_empty(), "no bundle picked");
    let reply = rig.turn(
        "smoke-s11-150",
        "Use the schedule_wakeup tool now: delay_seconds 600, prompt \"Check the CI run.\". Then reply with SCHEDULED only.",
    );
    let tasks = lounge.tasks().unwrap();
    println!("reply {reply:?}; tasks {tasks:?}");
    assert_eq!(tasks.len(), 1, "{tasks:?}");
    let task = tasks[0].clone();
    assert_eq!(task.state, bot::lounge::WAKE_ASKED);
    assert!(reply.contains('⏰'), "{reply}");
    let (id, why) = rig
        .backends
        .take_wakeup_request(CID)
        .expect("the turn left a card request");
    assert_eq!(id, task.id);

    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let card = bot::wakeup::card(&task, &why, bot::lounge::now());
    let rt = tokio::runtime::Runtime::new().unwrap();
    let posted = rt.block_on(async {
        let out = Out::new(
            Arc::new(Twilight::new(token.clone())),
            common::redact::SharedRedactor::default(),
        );
        let client = twilight_http::Client::new(token);
        let message = out.send(channel, &card).await.expect("post card");
        let posted = client
            .message(channel, message)
            .await
            .expect("fetch card")
            .model()
            .await
            .expect("decode card");
        out.delete(MessageRef { channel, message })
            .await
            .expect("delete card");
        posted
    });
    let ids = format!("{:?}", posted.components);
    println!("posted {:?} {ids}", posted.content);
    assert!(
        posted.content.contains(&format!("`w{}`", task.id)),
        "{}",
        posted.content
    );
    assert!(
        ids.contains(&format!("saengharness:wakeup:ok:{}", task.id))
            && ids.contains(&format!("saengharness:wakeup:no:{}", task.id)),
        "{ids}"
    );

    let host = Queue::default();
    let armed = lounge
        .confirm_wakeup(task.id, bot::lounge::now())
        .unwrap()
        .expect("armed");
    assert_eq!(armed.state, bot::lounge::WAKE_ARMED);
    let list = bot::wakeup::list_text(
        &lounge.live_wakeups(Some(CID as i64)).unwrap(),
        bot::lounge::now(),
    );
    assert!(list.contains(&format!("`w{}` set", task.id)), "{list}");
    let stopped = lounge
        .stop_wakeup(task.id, bot::lounge::WAKE_CANCELLED)
        .unwrap()
        .expect("cancelled");
    assert!(
        bot::wakeup::cancel_text(&format!("w{}", task.id), Some(&stopped)).contains("cancelled")
    );
    assert_eq!(
        rt.block_on(scheduler::run_due(&lounge, &host, task.next_run_at + 60.0)),
        0
    );
    let next = bot::wakeup::with_notes(&lounge, CID as i64, "how is it going".into());
    println!("next message {next:?}");
    assert!(
        next.contains(&format!("w{}: cancelled by the owner", task.id))
            && next.ends_with("how is it going"),
        "{next}"
    );
    assert_eq!(
        bot::wakeup::with_notes(&lounge, CID as i64, "again".into()),
        "again"
    );
}

/// Live S11.148 (owner 2026-11-08): a turn that only waits for the owner schedules nothing. The old
/// description ("use it to check back … instead of waiting") let two real turns of thread
/// TH09 write 1 h wakeups while they only waited for the owner's logs; this drives
/// that same shape of turn for real and asserts no task landed and the reply has no ⏰ notice.
#[test]
#[ignore = "live: real z.ai GLM turn; run with --ignored"]
fn a_turn_that_only_waits_for_the_owner_schedules_no_wakeup() {
    let db = tempfile::tempdir().unwrap();
    let lounge = Arc::new(Lounge::open(&db.path().join("bot.db")).unwrap());
    let rig = rig_with(&[], &[]).with_lounge(lounge.clone());
    let reply = rig.turn(
        "smoke-s11-148",
        "The workspace is empty on purpose. Create run.txt whose only line is `cargo build --release`, then tell the owner to run it and paste the output here; do not run it yourself.",
    );
    let tasks = lounge.tasks().unwrap();
    println!("reply {reply:?}; tasks {tasks:?}");
    assert!(
        reply.contains("run.txt"),
        "the turn did not do the work: {reply}"
    );
    assert!(
        tasks.is_empty(),
        "a waiting turn scheduled a wakeup: {tasks:?}"
    );
    assert!(!reply.contains('⏰'), "{reply}");
}

/// Keyless S11.43: the wakeup tool over a real on-disk bot.db (the harness opens it in-process),
/// the stderr marker -> reply notice, and the real scheduler firing the one-shot row once.
#[test]
#[ignore = "live: real sqlite file + real scheduler; run with --ignored"]
fn a_wakeup_call_over_a_real_db_leaves_a_notice_and_fires_once() {
    let started = std::time::Instant::now();
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("bot.db");
    let lounge = Lounge::open(&db).unwrap();
    let env_vars = bot::wakeup::harness_env(Some(&db), 4242);
    let env = |k: &str| {
        env_vars
            .iter()
            .find(|(name, _)| name == k)
            .map(|(_, v)| v.clone())
    };
    let input =
        serde_json::json!({"delay_seconds": 90, "prompt": "check the deploy", "reason": "CI slow"});
    let out = bot::wakeup::call(&input, &env, 5000.0);
    println!("call -> {out}");
    assert_eq!(out["runsAt"], 5090.0, "{out}");
    let marker = bot::wakeup::marker(&input, &out).expect("marker");
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let notice = bot::wakeup::notice(&format!("noise\n{marker}\n"), 5000.0).expect("notice");
    println!("notice -> {notice}");
    assert!(
        notice.contains("CI slow") && notice.contains("1m30s"),
        "{notice}"
    );

    let tasks = lounge.tasks().unwrap();
    assert_eq!(tasks.len(), 1, "{tasks:?}");
    assert!(
        tasks[0].once && tasks[0].channel_id == 4242,
        "{:?}",
        tasks[0]
    );
    lounge
        .confirm_wakeup(tasks[0].id, 5000.0)
        .unwrap()
        .expect("armed");

    let host = Queue::default();
    let rt = tokio::runtime::Runtime::new().unwrap();
    assert_eq!(rt.block_on(scheduler::run_due(&lounge, &host, 5089.0)), 0);
    assert_eq!(rt.block_on(scheduler::run_due(&lounge, &host, 5091.0)), 1);
    assert_eq!(rt.block_on(scheduler::run_due(&lounge, &host, 9999.0)), 0);
    assert_eq!(
        host.0.lock().unwrap().clone(),
        vec![(4242, "check the deploy".to_string())]
    );
    assert!(lounge.tasks().unwrap().is_empty());
    println!("took {:?}", started.elapsed());
}

/// Keyless S11.57: the real `run_loop` on the real clock over an on-disk bot.db. A due repeating
/// task fires at the first real tick (30 s) and moves to its next grid slot; a second task whose
/// reschedule is blocked by a trigger (a failing store) is skipped, never fired every tick.
#[test]
#[ignore = "live: real sqlite file + real scheduler loop, ~32 s; run with --ignored"]
fn the_real_scheduler_loop_fires_a_due_task_on_its_tick_and_skips_a_stuck_one() {
    let started = std::time::Instant::now();
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("bot.db");
    let lounge = Arc::new(Lounge::open(&db).unwrap());
    let now = bot::lounge::now();
    let good = lounge
        .create_task(11, "ping good", 60, now - 600.0)
        .unwrap();
    // The stuck task's row cannot be updated: the loop must skip it (fire 0 times).
    let stuck = lounge
        .create_task(22, "ping stuck", 60, now - 600.0)
        .unwrap();
    rusqlite::Connection::open(&db)
        .unwrap()
        .execute_batch(&format!(
            "CREATE TRIGGER stuck BEFORE UPDATE ON scheduled_tasks WHEN old.id = {} \
             BEGIN SELECT RAISE(ABORT, 'blocked'); END;",
            stuck.id
        ))
        .unwrap();

    let host = Arc::new(Queue::default());
    let cell: Arc<std::sync::OnceLock<Arc<dyn Host>>> = Arc::new(std::sync::OnceLock::new());
    cell.set(host.clone() as Arc<dyn Host>).ok().unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let looping = tokio::spawn(scheduler::run_loop(lounge.clone(), cell.clone()));
        tokio::time::sleep(scheduler::TICK + std::time::Duration::from_secs(2)).await;
        looping.abort();
    });
    let fired = host.0.lock().unwrap().clone();
    println!("fired {fired:?}");
    assert_eq!(fired, vec![(11, "ping good".to_string())]);
    let next = lounge.task(good.id).unwrap().unwrap().next_run_at;
    assert!(next > bot::lounge::now(), "moved past now: {next}");
    assert_eq!(
        lounge.task(stuck.id).unwrap().unwrap().next_run_at,
        good.next_run_at,
        "the stuck row kept its slot"
    );
    println!("took {:?}", started.elapsed());
}
