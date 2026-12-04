//! Live smokes S11.209 … S11.247 (docs/smoke-checks.md, docs/auto-chip.md): `!auto`.
//! A real Discord thread in the test channel, the real `Jobs` + the real `Cards`/`Out`; the
//! backend answers a fixed script with its chips (no LLM, like S5.41). The allowed set goes out as
//! ONE turn: this smoke's single allowed chip verbatim (two chips become `cards::multi_prompt`,
//! `jobs::auto_mode_sends_the_allowed_chips_as_one_turn`). Asserts: turn 1's allowed chip really
//! runs as the next turn (its answer posts, the loop says `as one turn`), the chip card is not
//! posted, and turn 2's chip set (only a `merge` step) posts the card and stops the loop. The
//! forbidden rule reads a chip's label only (owner 2026-11-22), which is what these labels are,
//! and the loop carries every allowed chip (no cap of three: `auto_chip::every_chip_the_model_sent_is_in_the_batch`).
//! Deletes the thread and the starter. Unverified: a real client press on the card, a real model.
//! Needs `DISCORD_BOT_TOKEN` and the test channel in `.dev/config.toml`; refuses env
//! `DISCORD_CHANNEL_ID` (the hosting bot's channel).
//! Run: `cargo test --test all smoke_auto_chip:: -- --ignored --nocapture`.

use crate::models_fake;

use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bot::attachments::{Attachment, Download};
use bot::backends::{ANVIL, AccountEnv, Backends};
use bot::cards::Cards;
use bot::claude::stream::FollowupChip;
use bot::dispatch::Job;
use bot::job_phase::JobPhases;
use bot::jobs::{Jobs, Parts, RunBackend, Shared};
use bot::kill_job::JobProcs;
use bot::lifecycle::{CHANNEL_KEY, TOKEN_KEY};
use bot::live_progress::{LiveProgress, Settings};
use bot::out::edit_queue::{EditQueue, Timing};
use bot::out::outbox::Outbox;
use bot::out::{Message, MessageRef, Out, Twilight};
use bot::runner::run_cli;
use bot::session::SessionStore;
use bot::session::pending::Pending;
use bot::session::rules::Rules;
use bot::watch::{Limits, Snapshots};
use common::config;
use common::redact::SharedRedactor;
use twilight_model::id::Id;
use twilight_model::id::marker::ChannelMarker;

const ALLOWED: &str = "Add the auto-chip docs page";
const FORBIDDEN: &str = "Commit the change";

struct NoAccounts;

impl AccountEnv for NoAccounts {
    fn env_for(&self, _dir: &str) -> Vec<(String, String)> {
        Vec::new()
    }
    fn account_label(&self, _dir: &str) -> String {
        String::new()
    }
}

struct NoDownload;

impl Download for NoDownload {
    fn fetch<'a>(
        &'a self,
        _: &'a Attachment,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<u8>, String>> + Send + 'a>> {
        Box::pin(async { Err("offline".to_owned()) })
    }
}

/// Two scripted turns: the first suggests the allowed chip plus a commit chip, the second (the
/// queued turn) suggests only a merge chip. Each turn hands its chips to the real seam.
pub(crate) struct Scripted {
    turn: std::sync::atomic::AtomicUsize,
    chips: std::sync::Mutex<std::collections::VecDeque<Vec<FollowupChip>>>,
    pub(crate) gates: Option<Arc<bot::gate::GateStore>>,
    /// The sessions root: each turn reads its thread's rule hook context as it runs (S6.24).
    root: std::path::PathBuf,
    /// `(prompt head, allow_suite)` of every turn, read while it ran.
    pub(crate) suite: std::sync::Mutex<Vec<(String, bool)>>,
    /// Answers a smoke scripts itself (S11.217), taken before the fixed ones.
    pub(crate) replies: std::sync::Mutex<std::collections::VecDeque<String>>,
    /// The real `Backends` over the rig's settings: the `!auto` caps are read through it (S11.219).
    settings: Arc<Backends>,
    /// A goal store a smoke wires in (S11.220); `None` = no goal loop.
    pub(crate) goals: std::sync::Mutex<Option<Arc<bot::goal::Goals>>>,
    /// Every turn's full prompt, in run order (S11.220).
    pub(crate) prompts: std::sync::Mutex<Vec<String>>,
    /// The channel of every turn, same order as `prompts` (S6.32).
    pub(crate) channels: std::sync::Mutex<Vec<u64>>,
    /// A preference store a smoke wires in (S11.231); `None` = no preference markers.
    pub(crate) prefs: std::sync::Mutex<Option<Arc<bot::preference::Preferences>>>,
    /// A real ledger plus the input tokens each turn records in it, as `Backends::run_on` does
    /// (S6.29); `None` = no ledger.
    pub(crate) ledger: std::sync::Mutex<Option<(Arc<bot::turn_usage::Ledger>, u64)>>,
    /// A shell line a goal-loop turn runs as a real child under the real watchdog, with the
    /// limits `Backends::watch_limits` picks for the job (S6.34); `None` = scripted replies only.
    pub(crate) watched: std::sync::Mutex<Option<String>>,
    /// The total cap (s) and the end of every watched run, in run order (S6.34).
    pub(crate) watch_runs: std::sync::Mutex<Vec<(f64, String)>>,
}

impl Scripted {
    /// One goal-loop turn as a real child through `run_cli` + `WatchHooks`, the way
    /// `Backends::spawn_watched` runs a CLI; a trip answers the error line the turn would end on.
    fn run_watched(&self, line: String, channel_id: u64, job_id: &str) -> String {
        use bot::runner::{RunEnd, RunLimits, RunSpec, cli_env};
        use common::process::{Program, ProgramInputs};
        let limits = self.settings.watch_limits(job_id, bot::watch::epoch_now());
        let cap = limits.max_total_s;
        let mut hooks = bot::watch::WatchHooks::new(
            limits,
            "Anvil",
            Some(job_id),
            Arc::new(Snapshots::default()),
            bot::watch::epoch_now(),
        );
        let cwd = bot::session::sessions_dir(&self.root).join(channel_id.to_string());
        std::fs::create_dir_all(&cwd).unwrap();
        let spec = RunSpec {
            program: Program::RepoTestCommand(line),
            inputs: ProgramInputs::default(),
            args: Vec::new(),
            cwd,
            env: cli_env(std::env::vars(), &[], "", false),
            stdin: None,
            job_id: Some(job_id.to_owned()),
            log_tag: String::new(),
            display_name: "Anvil".into(),
            cli_path: "smoke".into(),
            install_hint: None,
            show_tool_consoles: false,
            kill_on_degenerate: false,
            limits: RunLimits {
                poll: Duration::from_millis(500),
                finish_grace: Duration::from_secs(60),
            },
        };
        let out = run_cli(spec, &JobProcs::default(), &mut hooks).expect("watched run");
        let end = match &out.end {
            RunEnd::Killed(reason) => format!("killed: {reason}"),
            other => format!("{other:?}"),
        };
        self.watch_runs.lock().unwrap().push((cap, end));
        match hooks.trip() {
            Some(trip) => format!("❌ {}", bot::watch::trip_reason("Anvil", trip)),
            None => "smoke: watched child exited".into(),
        }
    }
}

pub(crate) fn chip(label: &str, prompt: &str) -> FollowupChip {
    FollowupChip {
        label: label.into(),
        prompt: prompt.into(),
    }
}

impl RunBackend for Scripted {
    fn run(&self, _backend: &str, prompt: &str, channel_id: u64, _job_id: &str) -> String {
        let ctx = bot::session::sessions_dir(&self.root)
            .join(channel_id.to_string())
            .join(common::rule_hook::CONTEXT_NAME);
        let allow = common::rule_hook::load_context(&ctx).is_ok_and(|c| c.allow_suite);
        let head: String = prompt.chars().take(40).collect();
        self.suite.lock().unwrap().push((head, allow));
        self.prompts.lock().unwrap().push(prompt.to_owned());
        self.channels.lock().unwrap().push(channel_id);
        if let Some((ledger, input)) = &*self.ledger.lock().unwrap() {
            ledger.record(&bot::turn_usage::Row {
                ts: bot::goal::now(),
                channel_id,
                backend: "anvil".into(),
                tokens: common::usage::cost::Tokens {
                    input: *input,
                    ..Default::default()
                },
                calls: 1,
                status: "ok".into(),
                ..Default::default()
            });
        }
        let watched = self.watched.lock().unwrap().clone();
        if let Some(line) = watched
            && prompt.starts_with(bot::goal::GOAL_LOOP_PROMPT)
        {
            return self.run_watched(line, channel_id, _job_id);
        }
        if let Some(reply) = self.replies.lock().unwrap().pop_front() {
            return reply;
        }
        if prompt == ALLOWED {
            return "smoke S11.209: ran the queued chip".into();
        }
        let turn = self.turn.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        match turn {
            0 => "smoke S11.209: first answer".into(),
            _ => "smoke S11.209: second answer, merge only".into(),
        }
    }
    fn take_followups(&self, _channel_id: u64) -> Vec<FollowupChip> {
        self.chips.lock().unwrap().pop_front().unwrap_or_default()
    }
    fn gates(&self) -> Option<Arc<bot::gate::GateStore>> {
        self.gates.clone()
    }
    fn auto_chip_limits(&self) -> bot::auto_chip::Limits {
        self.settings.auto_chip_limits()
    }
    fn goals(&self) -> Option<Arc<bot::goal::Goals>> {
        self.goals.lock().unwrap().clone()
    }
    fn preferences(&self) -> Option<Arc<bot::preference::Preferences>> {
        self.prefs.lock().unwrap().clone()
    }
    fn ledger(&self) -> Option<Arc<bot::turn_usage::Ledger>> {
        self.ledger.lock().unwrap().as_ref().map(|(l, _)| l.clone())
    }
}

/// The live rig: a real thread in the test channel, the real `Jobs` over the scripted backend,
/// `!auto` on for that thread; `gates` wires a real gate store (S11.216).
pub(crate) struct Live {
    pub(crate) token: String,
    pub(crate) out: Out,
    pub(crate) starter: MessageRef,
    pub(crate) thread: Id<ChannelMarker>,
    pub(crate) jobs: Arc<Jobs>,
    pub(crate) backend: Arc<Scripted>,
    pub(crate) _tmp: tempfile::TempDir,
}

pub(crate) async fn live(name: &str, chips: Vec<Vec<FollowupChip>>, gates: bool) -> Live {
    live_with(name, chips, gates, Vec::new()).await
}

/// [`live`] with setting overrides (key name, value), read as env by the real config loader.
pub(crate) async fn live_with(
    name: &str,
    chips: Vec<Vec<FollowupChip>>,
    gates: bool,
    env: Vec<(&'static str, String)>,
) -> Live {
    let dev = config::load(
        &Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(".dev")
            .join("config.toml"),
        |_| None,
    )
    .expect(".dev/config.toml: the owner copies it");
    let token = dev.str(TOKEN_KEY);
    assert!(!token.is_empty(), "{TOKEN_KEY} missing in .dev/config.toml");
    let channel = dev.str(CHANNEL_KEY);
    assert!(
        channel.trim() != std::env::var(CHANNEL_KEY.name).unwrap_or_default().trim(),
        "{CHANNEL_KEY} in .dev is the hosting bot's channel; set the test channel"
    );
    let channel: Id<ChannelMarker> = Id::new(channel.trim().parse().expect("test channel id"));

    let tmp = tempfile::tempdir().unwrap();
    let env: std::collections::HashMap<&str, String> = env.into_iter().collect();
    let settings = config::load(&tmp.path().join("config.toml"), move |k| {
        env.get(k).cloned()
    })
    .unwrap();
    let db = || common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let sessions = Arc::new(SessionStore::new(tmp.path(), ANVIL, db()));
    let procs = Arc::new(JobProcs::default());
    let phases = Arc::new(JobPhases::new());
    let snapshots = Arc::new(Snapshots::default());
    let e = models_fake::blank();
    // The goal store a looping smoke opens on the same file (S6.34: the loop deadline cap).
    let goals = Arc::new(
        bot::goal::Goals::open(&tmp.path().join("goals.db"), bot::goal::LOOP_CAP_DEFAULT).unwrap(),
    );
    let inner = Backends::new(bot::backends::Deps {
        settings: Arc::new(settings),
        sessions: sessions.clone(),
        models: Arc::new(e.models),
        accounts: Arc::new(NoAccounts),
        rules: Arc::new(Rules::new(
            tmp.path().into(),
            tmp.path().join("home"),
            false,
            "",
            "",
        )),
        procs: procs.clone(),
        phases: phases.clone(),
        snapshots: snapshots.clone(),
        pending: Arc::new(Pending::new(db())),
        exe: env!("CARGO_BIN_EXE_saengharness").into(),
        home: tmp.path().join("home"),
        ctx_db: tmp.path().join("ctx.db"),
        lounge_url: String::new(),
        spawn: Arc::new(run_cli),
        memory: None,
        inject: None,
        feed: None,
    })
    .with_goals(Some(goals));
    let inner = Arc::new(inner);

    let out = Out::new(
        Arc::new(Twilight::new(token.to_owned())),
        SharedRedactor::default(),
    );
    let starter = out
        .send(
            channel,
            &Message {
                content: format!("smoke {name}: !auto"),
                ..Message::default()
            },
        )
        .await
        .expect("starter message");
    let starter = MessageRef {
        channel,
        message: starter,
    };
    let thread = out
        .create_thread_from_message(starter, &format!("smoke {name}"))
        .await
        .expect("create thread");
    let queue = EditQueue::new(out.clone(), Timing::default());
    let cards = Arc::new(Cards::new(db()));
    let backend = Arc::new(Scripted {
        turn: std::sync::atomic::AtomicUsize::new(0),
        chips: std::sync::Mutex::new(chips.into_iter().collect()),
        gates: gates.then(|| Arc::new(bot::gate::GateStore::new(db()))),
        root: tmp.path().to_path_buf(),
        suite: std::sync::Mutex::default(),
        replies: std::sync::Mutex::default(),
        settings: inner,
        goals: std::sync::Mutex::default(),
        prompts: std::sync::Mutex::default(),
        channels: std::sync::Mutex::default(),
        prefs: std::sync::Mutex::default(),
        ledger: std::sync::Mutex::default(),
        watched: std::sync::Mutex::default(),
        watch_runs: std::sync::Mutex::default(),
    });
    let jobs = Jobs::new(Parts {
        shared: Shared {
            procs,
            phases,
            sessions,
            live: LiveProgress::new(db(), Settings::default(), queue.clone()),
            snapshots,
            pending: Arc::new(Pending::new(db())),
        },
        backend: backend.clone(),
        queue,
        outbox: Arc::new(Outbox::new(db())),
        cards: cards.clone(),
        download: Arc::new(NoDownload),
        limits: Limits::default(),
    });
    // The mode the owner turns on with `!auto` (the command itself: commands::the_auto_command_*).
    assert!(cards.with_conn(|conn| bot::auto_chip::set(conn, thread.get(), true)));
    Live {
        token: token.to_owned(),
        out,
        starter,
        thread,
        jobs,
        backend,
        _tmp: tmp,
    }
}

/// Wait for the thread's chain to end, then read back its last 20 messages (content + v2
/// components as JSON).
pub(crate) async fn settle_and_read(l: &Live) -> Vec<String> {
    let deadline = Instant::now() + Duration::from_secs(60);
    while l.jobs.is_running(l.thread.get()) {
        assert!(Instant::now() < deadline, "the chain still runs after 60 s");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    tokio::time::sleep(Duration::from_secs(2)).await;
    twilight_http::Client::new(l.token.clone())
        .channel_messages(l.thread)
        .limit(20)
        .await
        .expect("read thread")
        .models()
        .await
        .expect("decode thread")
        .iter()
        .map(|m| serde_json::to_string(&(&m.content, &m.components)).unwrap())
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "live: a real Discord thread in the test channel; run with --ignored"]
async fn the_loop_runs_the_allowed_chip_and_stops_on_the_merge_chip() {
    let l = live(
        "S11.209",
        vec![
            vec![chip("Docs", ALLOWED), chip("Commit", FORBIDDEN)],
            vec![chip("Merge", "Merge branch into main")],
        ],
        false,
    )
    .await;
    let started = Instant::now();
    l.jobs.start(
        Job {
            channel: l.thread,
            prompt: "smoke S11.209: work".into(),
            message: None,
            new_thread: false,
            repo: None,
            backend: None,
            kind: bot::dispatch::TurnKind::Owner,
        },
        0,
    );
    let posted = settle_and_read(&l).await;
    let has = |needle: &str| posted.iter().any(|m| m.contains(needle));
    let ms = started.elapsed().as_millis();
    println!("{ms} ms; thread messages: {posted:?}");

    assert!(
        has("ran the queued chip"),
        "the allowed chip ran as the next turn: {posted:?}"
    );
    assert!(has("`!auto`"), "the loop announced itself: {posted:?}");
    // Turn 2 IS the queued chip (`run` answers it with `ran the queued chip`); its chip set is
    // the merge-only one. The old `second answer, merge only` assertion could never hold
    // (corrected 2026-11-22, first real run).
    assert!(
        !has("Add the auto-chip docs page"),
        "the allowed chip never shows on a card: {posted:?}"
    );
    assert!(
        has("saengharness:followup:0"),
        "the merge-only turn posts the card: {posted:?}"
    );
    // ROADMAP §3 P1: turn 1's held-back Commit chip reaches the owner on its own card while the
    // allowed chip runs; with the merge-only card that makes two.
    let cards: Vec<&String> = posted
        .iter()
        .filter(|m| m.contains("saengharness:followup:0"))
        .collect();
    println!("--- S11.215 {} chip card(s): {cards:?}", cards.len());
    assert_eq!(cards.len(), 2, "held-back card + merge card: {posted:?}");
    assert!(
        cards
            .iter()
            .any(|m| m.contains("**Commit**") && !m.contains("**Docs**")),
        "one card holds only the held-back Commit chip: {cards:?}"
    );
    let _ = l.out.delete_channel(l.thread).await;
    let _ = l.out.delete(l.starter).await;
}

/// S11.216 (ROADMAP §3 P2): a gate an earlier turn left open still waits on the owner, so the
/// allowed chip is NOT queued: it posts on the normal chip card, nothing runs after turn 1.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "live: a real Discord thread in the test channel; run with --ignored"]
async fn the_loop_pauses_on_a_gate_an_earlier_turn_left_open() {
    let l = live("S11.216", vec![vec![chip("Docs", ALLOWED)]], true).await;
    let repo = l._tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let path = repo.clone();
    let key = tokio::task::spawn_blocking(move || {
        bot::gate::repo_key(Some(path.to_string_lossy().as_ref()))
    })
    .await
    .unwrap();
    let gates = l.backend.gates.clone().expect("gate store wired");
    gates
        .open(
            &key,
            l.thread.get(),
            "smoke S11.216: which design?",
            &["A".into(), "B".into()],
            "design",
            "marker",
        )
        .expect("gate opened");
    let started = Instant::now();
    l.jobs.start(
        Job {
            channel: l.thread,
            prompt: "smoke S11.216: work".into(),
            message: None,
            new_thread: false,
            repo: Some(repo),
            backend: None,
            kind: bot::dispatch::TurnKind::Owner,
        },
        0,
    );
    let posted = settle_and_read(&l).await;
    let has = |needle: &str| posted.iter().any(|m| m.contains(needle));
    println!(
        "--- S11.216 {} ms; thread messages: {posted:?}",
        started.elapsed().as_millis()
    );
    assert!(
        !has("ran the queued chip"),
        "no auto turn while the gate is open: {posted:?}"
    );
    assert!(
        has("saengharness:followup:0") && has("**Docs**"),
        "the paused chain leaves the chip on the owner's card: {posted:?}"
    );
    assert!(
        gates.get_open(&key, l.thread.get()).is_some(),
        "gate still open"
    );
    // ROADMAP §3 P2 (2026-11-23): the pause is said in the thread (`Stop::Paused`).
    assert!(
        has(&bot::auto_chip::stopped(bot::auto_chip::Stop::Paused)),
        "the paused notice posts: {posted:?}"
    );
    let _ = l.out.delete_channel(l.thread).await;
    let _ = l.out.delete(l.starter).await;
}

/// S11.219 (owner 2026-11-23, ROADMAP §5.1 decision 4, option C): the chain's turn cap, read from
/// the real config loader (`SAENGHARNESS_AUTO_CHIP_MAX_TURNS` = 1) through the real `Backends`. Turn 1
/// suggests an allowed chip, which runs as the one auto turn; that turn suggests another allowed
/// chip, and the cap stops the loop: the stop line names `auto_chip_max_turns` and the chip goes
/// to the owner on a card instead of running.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "live: a real Discord thread in the test channel; run with --ignored"]
async fn the_loop_stops_at_its_turn_cap() {
    let l = live_with(
        "S11.219",
        vec![
            vec![chip("Docs", ALLOWED)],
            vec![chip("Store", "Write the store cases")],
        ],
        false,
        vec![(
            common::config::keys::SAENGHARNESS_AUTO_CHIP_MAX_TURNS.name,
            "1".into(),
        )],
    )
    .await;
    let started = Instant::now();
    l.jobs.start(
        Job::synthetic(
            l.thread,
            "smoke S11.219: work",
            bot::dispatch::TurnKind::Owner,
        ),
        0,
    );
    let posted = settle_and_read(&l).await;
    let has = |needle: &str| posted.iter().any(|m| m.contains(needle));
    println!(
        "{} ms; thread messages: {posted:?}",
        started.elapsed().as_millis()
    );
    let heads: Vec<String> = l
        .backend
        .suite
        .lock()
        .unwrap()
        .iter()
        .map(|(head, _)| head.clone())
        .collect();
    println!("--- S11.219 turns: {heads:?}");
    assert_eq!(heads.len(), 2, "the owner turn + one auto turn: {heads:?}");
    assert!(
        has("ran the queued chip"),
        "the one auto turn ran: {posted:?}"
    );
    assert!(
        has("auto_chip_max_turns"),
        "the cap stop line posts: {posted:?}"
    );
    assert!(
        posted
            .iter()
            .any(|m| m.contains("saengharness:followup:0") && m.contains("**Store**")),
        "the capped chip goes to the owner on a card: {posted:?}"
    );
    let _ = l.out.delete_channel(l.thread).await;
    let _ = l.out.delete(l.starter).await;
}

/// S11.227 (ROADMAP §3 P2, 2026-11-23): two allowed chips go out as one `!auto` turn whose
/// multi-prompt tells the model to leave commits to the owner (`cards::multi_prompt(.., false)`);
/// the forbidden chip stays on the owner's card. ROADMAP4 M3 (2026-11-24): that batch ends with
/// the "own test before done" line and `LEDGER_RULE`; the chain's second batch names the first
/// batch's chips under "Already offered in this chain" (the ledger read back from the real db).
#[tokio::test(flavor = "multi_thread")]
#[ignore = "live: a real Discord thread in the test channel; run with --ignored"]
async fn the_auto_multi_prompt_leaves_commits_to_the_owner() {
    let l = live(
        "S11.227",
        vec![
            vec![
                chip("Docs", ALLOWED),
                chip("Store", "Write the store cases"),
                chip("Commit", FORBIDDEN),
            ],
            vec![
                chip("Router", "Read the router"),
                chip("Count", "Count the chips"),
            ],
        ],
        false,
    )
    .await;
    let started = Instant::now();
    l.jobs.start(
        Job::synthetic(
            l.thread,
            "smoke S11.227: work",
            bot::dispatch::TurnKind::Owner,
        ),
        0,
    );
    let posted = settle_and_read(&l).await;
    let prompts = l.backend.prompts.lock().unwrap().clone();
    println!(
        "--- S11.227 {} ms; prompts: {prompts:?}; thread: {posted:?}",
        started.elapsed().as_millis()
    );
    let auto = prompts
        .iter()
        .find(|p| p.starts_with("Do all 2 of these tasks"))
        .expect("one multi-prompt auto turn");
    assert!(auto.contains(ALLOWED) && auto.contains("Write the store cases"));
    assert!(
        auto.contains("Do not commit") && !auto.contains("commit as the repo rules require"),
        "{auto}"
    );
    assert!(!auto.contains(FORBIDDEN), "{auto}");
    assert!(
        auto.contains("Run the changed file's own test or check before you call a task done")
            && auto.contains(bot::auto_chip::LEDGER_RULE)
            && !auto.contains("Already offered"),
        "M3: the first batch carries D5 and the rule, no ledger yet: {auto}"
    );
    let second = prompts
        .iter()
        .find(|p| p.starts_with("Do all 2 of these tasks") && p.contains("Read the router"))
        .expect("the chain's second batch");
    assert!(
        second.contains(&format!(
            "Already offered in this chain and not to be re-offered: docs (queued); store (queued).\n{}",
            bot::auto_chip::LEDGER_RULE
        )),
        "M3: the second batch names the first batch's chips: {second}"
    );
    assert!(
        posted
            .iter()
            .any(|m| m.contains("saengharness:followup:0") && m.contains("**Commit**")),
        "the commit chip is the owner's card: {posted:?}"
    );
    let _ = l.out.delete_channel(l.thread).await;
    let _ = l.out.delete(l.starter).await;
}

/// S11.240 (ROADMAP §3 P3, 2026-11-23): a turn with no chip gets one reminder turn whose prompt
/// asks for the block only (never the answer again), the `asking the model once` line posts in the
/// real thread, and a second empty turn stops the chain with the `nothing left` line.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "live: a real Discord thread in the test channel; run with --ignored"]
async fn the_reminder_asks_for_the_block_only() {
    let l = live("S11.240", vec![Vec::new(), Vec::new()], false).await;
    let started = Instant::now();
    l.jobs.start(
        Job::synthetic(
            l.thread,
            "smoke S11.240: work",
            bot::dispatch::TurnKind::Owner,
        ),
        0,
    );
    let posted = settle_and_read(&l).await;
    let has = |needle: &str| posted.iter().any(|m| m.contains(needle));
    let prompts = l.backend.prompts.lock().unwrap().clone();
    println!(
        "--- S11.240 {} ms; prompts: {}; thread: {posted:?}",
        started.elapsed().as_millis(),
        prompts.len()
    );
    assert_eq!(
        prompts.len(),
        2,
        "the owner turn + one reminder: {prompts:?}"
    );
    assert_eq!(prompts[1], bot::auto_chip::REMIND_PROMPT);
    assert!(prompts[1].contains("Do not repeat or summarize your last answer"));
    assert!(has("ถามโมเดลอีกรอบ"), "the reminder line posts: {posted:?}");
    assert!(
        has("โมเดลไม่มีขั้นต่อไปแล้ว"),
        "the second empty turn stops: {posted:?}"
    );
    let _ = l.out.delete_channel(l.thread).await;
    let _ = l.out.delete(l.starter).await;
}

/// A reminder that worked (chips came back) clears the flag: the next empty turn is asked again,
/// and the empty turn after that stops the chain.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "live: a real Discord thread in the test channel; run with --ignored"]
async fn the_reminder_comes_back_after_a_turn_with_chips() {
    let l = live(
        "the-reminder-comes-back",
        vec![
            Vec::new(),
            vec![chip("Docs", ALLOWED)],
            Vec::new(),
            Vec::new(),
        ],
        false,
    )
    .await;
    l.jobs.start(
        Job::synthetic(
            l.thread,
            "smoke reminder comes back: work",
            bot::dispatch::TurnKind::Owner,
        ),
        0,
    );
    let posted = settle_and_read(&l).await;
    let prompts = l.backend.prompts.lock().unwrap().clone();
    println!("--- reminder comes back; prompts: {prompts:?}; thread: {posted:?}");
    assert_eq!(
        prompts.len(),
        4,
        "work, reminder, chip, reminder: {prompts:?}"
    );
    assert_eq!(prompts[1], bot::auto_chip::REMIND_PROMPT);
    assert_eq!(prompts[2], ALLOWED);
    assert_eq!(prompts[3], bot::auto_chip::REMIND_PROMPT, "asked again");
    let _ = l.out.delete_channel(l.thread).await;
    let _ = l.out.delete(l.starter).await;
}

/// S11.241 (ROADMAP §3 P3, 2026-11-23): the reminder flag cannot be stored (a SQLite trigger
/// refuses the write in the real bot.db), so the chain stops with the `Stop::Store` line in the
/// real thread instead of starting a reminder turn it could never count.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "live: a real Discord thread in the test channel; run with --ignored"]
async fn an_unstored_reminder_flag_stops_the_chain() {
    let l = live("S11.241", vec![Vec::new()], false).await;
    common::store::open(&l._tmp.path().join("bot.db"), &[bot::MIGRATIONS])
        .unwrap()
        .execute_batch(
            "CREATE TRIGGER no_remind BEFORE UPDATE OF reminded ON auto_chip
             WHEN NEW.reminded = 1 BEGIN SELECT RAISE(ABORT, 'smoke: disk full'); END;",
        )
        .unwrap();
    let started = Instant::now();
    l.jobs.start(
        Job::synthetic(
            l.thread,
            "smoke S11.241: work",
            bot::dispatch::TurnKind::Owner,
        ),
        0,
    );
    let posted = settle_and_read(&l).await;
    let prompts = l.backend.prompts.lock().unwrap().clone();
    println!(
        "--- S11.241 {} ms; prompts: {}; thread: {posted:?}",
        started.elapsed().as_millis(),
        prompts.len()
    );
    assert_eq!(prompts.len(), 1, "no reminder turn: {prompts:?}");
    assert!(
        posted.iter().any(|m| m.contains("เก็บสถานะลง bot.db ไม่ได้")),
        "the store stop posts: {posted:?}"
    );
    let _ = l.out.delete_channel(l.thread).await;
    let _ = l.out.delete(l.starter).await;
}

/// S11.247 (ROADMAP4 M2, owner gate A 2026-11-24): the chain's ledger in the real bot.db. Turn 1
/// answers `ไล่ bullet 36 ตัว` + `Confirm the plan`: only the first runs as turn 2, the owner action
/// posts on its own chip card. Turn 2 offers `ไล่ bullet 34 ตัว` (the same item, counter ticked):
/// dropped by `label_norm`, no third turn, no card for it, the `Stop::Repeats` line posts.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "live: a real Discord thread in the test channel; run with --ignored"]
async fn a_repeated_chip_is_not_queued_twice() {
    let l = live(
        "S11.247",
        vec![
            vec![
                chip("ไล่ bullet 36 ตัว", "Chase the 36 bullets"),
                chip("Confirm the plan", "Confirm the plan"),
            ],
            vec![chip("ไล่ bullet 34 ตัว", "Chase the 34 bullets")],
        ],
        false,
    )
    .await;
    let started = Instant::now();
    l.jobs.start(
        Job::synthetic(
            l.thread,
            "smoke S11.247: work",
            bot::dispatch::TurnKind::Owner,
        ),
        0,
    );
    let posted = settle_and_read(&l).await;
    let has = |needle: &str| posted.iter().any(|m| m.contains(needle));
    let prompts = l.backend.prompts.lock().unwrap().clone();
    println!(
        "--- S11.247 {} ms; prompts: {prompts:?}; thread: {posted:?}",
        started.elapsed().as_millis()
    );
    assert_eq!(
        prompts,
        ["smoke S11.247: work", "Chase the 36 bullets"],
        "the owner action is not queued, the repeat starts no turn"
    );
    assert!(
        posted
            .iter()
            .any(|m| m.contains("saengharness:followup:0") && m.contains("**Confirm the plan**")),
        "the owner action is on a card: {posted:?}"
    );
    assert!(
        !has("**ไล่ bullet 34 ตัว**"),
        "the repeat is dropped, not carded: {posted:?}"
    );
    assert!(
        has("เคยคิวไปแล้ว") || has("already queued"),
        "the repeats stop posts: {posted:?}"
    );
    let _ = l.out.delete_channel(l.thread).await;
    let _ = l.out.delete(l.starter).await;
}
