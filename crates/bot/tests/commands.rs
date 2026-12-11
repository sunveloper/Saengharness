//! The `!commands` (`!model`, `!account`, `!usagedash`, `!kill`, `!progress`, `!clear`,
//! `!continue`) and their router arms (progress offer, 💀 kill, session-limit card, usage
//! dashboard Refresh, account panel), with the click halves of the account UI.

use crate::fake;
use crate::models_fake;

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use bot::balance::Balance;
use bot::cards::Cards;
use bot::claude::account::{AccountHooks, AccountSettings, Accounts, LoginChild};
use bot::claude::account_ui;
use bot::claude::profile::AccountSource;
use bot::claude::session_limit::{
    CardEdit, LimitDeps, LimitView, Pick, SessionLimit, TOGGLE_ID, expired_text,
};
use bot::claude::usage::{HttpReply, UsageHttp};
use bot::dispatch::commands::{CONTINUE_NUDGE_PROMPT, Commands, JobControl, KILL_ID, kill_button};
use bot::dispatch::{Dispatcher, Incoming, Input, Job};
use bot::kill_job::{JobProcs, kill_no_job_text};
use bot::live_progress::{CLICK_ON, LiveProgress, SCHEMA, Settings, status_text};
use bot::model_pick::select_options;
use bot::peak::{self, PeakGate};
use bot::prompt_eval::{Config, Eval, EvalHost};
use bot::prompt_eval_ui::EvalUi;
use bot::router::{Click, Router, Turn};
use chrono::{TimeZone, Utc};
use fake::*;
use models_fake::FakeThreads;
use serde_json::json;
use tokio::sync::mpsc::{self, UnboundedReceiver};
use twilight_model::channel::message::component::SelectMenuOption;
use twilight_model::channel::message::{Component, Embed};
use twilight_model::id::Id;

const MAIN: u64 = CHANNEL;
const OWNER: u64 = 42;
const THREAD: u64 = 70;

// ── fakes ───────────────────────────────────────────────────────────

/// The DeepSeek balance endpoint: always one balance.
struct BalanceHttp;

impl UsageHttp for BalanceHttp {
    fn get(&self, _url: &str, _headers: &[(&str, String)]) -> HttpReply {
        HttpReply {
            status: 200,
            body: Some(json!({"balance_infos": [{"currency": "USD", "topped_up_balance": "3.5"}]})),
            headers: Vec::new(),
        }
    }
}

const BALANCE: &str = "💳 Topped-up balance: `3.50 USD`";

#[derive(Default)]
struct FakeJobs {
    running: Mutex<Vec<String>>,
    pending: Mutex<Vec<String>>,
    backend: Mutex<String>,
    rounds: Mutex<HashMap<u64, u32>>,
    resets: Mutex<Vec<u64>>,
    repo: Mutex<Option<String>>,
    muted: Mutex<Vec<String>>,
    ping: Mutex<String>,
    pings: Mutex<Vec<(String, u64)>>,
    /// New threads run on the ge_web provider (the GE readiness check runs before the ping).
    ge_web: Mutex<bool>,
    armed: Mutex<Vec<u64>>,
    arm_fails: Mutex<bool>,
    forgotten: Mutex<Vec<u64>>,
    /// Prompts `start_watched` took; `None` = the fake has no job side (returns `None`).
    watched: Mutex<Option<Vec<String>>>,
    /// The whole job of every `start_watched` the fake took (same order as `watched`).
    watched_jobs: Mutex<Vec<Job>>,
    /// `set_backend` refuses (the store would not take the key).
    refuse_backend: Mutex<bool>,
    /// (channel, prompt) of every `side_turn`; the reply is `side_answer` (`""` = failed).
    side_prompts: Mutex<Vec<(u64, String)>>,
    side_answer: Mutex<String>,
    /// The wakeup store `!wakeup` and the next-message notes read.
    wakeups: Mutex<Option<Arc<bot::lounge::Lounge>>>,
    /// Queue rows `run_parked` was asked for; the first succeeds, later ones find nothing.
    run_parked: Mutex<Vec<i64>>,
    /// Queue rows `drop_parked` was asked for; the first finds a job, later ones nothing.
    drop_parked: Mutex<Vec<i64>>,
    /// `!feedback list`: the text read (None = no bot db) and the repos asked for.
    feedback_text: Mutex<Option<String>>,
    feedback_repos: Mutex<Vec<String>>,
    feedback_clear_text: Mutex<Option<String>>,
    feedback_clears: Mutex<usize>,
    /// `!feedback export`: the files handed back (None = no bot db) and the scopes asked for.
    feedback_files: Mutex<Option<Vec<bot::llm_feedback::ExportFile>>>,
    feedback_scopes: Mutex<Vec<Option<String>>>,
    /// `!auto`'s state per thread (`None` = no bot db).
    auto: Mutex<Option<bool>>,
    /// Set = the `!auto` state read fails with this cause.
    auto_err: Mutex<Option<String>>,
    /// Channels `compact_session` ran for; it answers `compacted <cid>`.
    compacted: Mutex<Vec<u64>>,
}

impl JobControl for FakeJobs {
    fn wakeups(&self) -> Option<Arc<bot::lounge::Lounge>> {
        self.wakeups.lock().unwrap().clone()
    }
    fn side_turn(
        &self,
        channel: u64,
        prompt: String,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = String> + Send>> {
        self.side_prompts.lock().unwrap().push((channel, prompt));
        let answer = self.side_answer.lock().unwrap().clone();
        Box::pin(async move { answer })
    }
    fn running(&self, _channel: u64) -> Vec<String> {
        self.running.lock().unwrap().clone()
    }
    fn cancel_pending(&self, _channel: u64) -> Vec<String> {
        std::mem::take(&mut *self.pending.lock().unwrap())
    }
    fn owner_spoke(&self, channel: u64) -> bool {
        self.rounds.lock().unwrap().remove(&channel).is_some()
    }
    fn continue_on(&self, channel: u64, rounds: u32) {
        self.rounds.lock().unwrap().insert(channel, rounds);
    }
    fn continue_take(&self, channel: u64) -> bool {
        match self.rounds.lock().unwrap().get_mut(&channel) {
            Some(left) => {
                *left -= 1;
                true
            }
            None => false,
        }
    }
    fn backend(&self, _channel: u64) -> String {
        self.backend.lock().unwrap().clone()
    }
    fn set_backend(&self, _channel: u64, backend: &str) -> bool {
        if *self.refuse_backend.lock().unwrap() {
            return false;
        }
        *self.backend.lock().unwrap() = backend.to_owned();
        true
    }
    fn display_name(&self, backend: &str) -> String {
        format!("{backend}-name")
    }
    fn clear_reset(&self, channel: u64) {
        self.resets.lock().unwrap().push(channel);
    }
    fn repo(&self, _channel: u64) -> Option<String> {
        self.repo.lock().unwrap().clone()
    }
    fn feedback_list(&self, repo: &str) -> Option<String> {
        self.feedback_repos.lock().unwrap().push(repo.to_owned());
        self.feedback_text.lock().unwrap().clone()
    }
    fn feedback_export(&self, repo: Option<&str>) -> Option<Vec<bot::llm_feedback::ExportFile>> {
        self.feedback_scopes
            .lock()
            .unwrap()
            .push(repo.map(str::to_owned));
        self.feedback_files.lock().unwrap().clone()
    }
    fn feedback_clear(&self) -> Option<String> {
        *self.feedback_clears.lock().unwrap() += 1;
        self.feedback_clear_text.lock().unwrap().clone()
    }
    fn auto_chip_get(&self, _channel: u64) -> Option<Result<bool, String>> {
        if let Some(error) = self.auto_err.lock().unwrap().clone() {
            return Some(Err(error));
        }
        self.auto.lock().unwrap().map(Ok)
    }
    fn auto_chip_set(&self, _channel: u64, on: bool) -> bool {
        let mut state = self.auto.lock().unwrap();
        if state.is_none() {
            return false;
        }
        *state = Some(on);
        true
    }
    fn mute_carryover(&self, repo: &str) -> bool {
        self.muted.lock().unwrap().push(repo.to_owned());
        true
    }
    fn ping_new_thread(&self, backend: &str, channel: u64) -> String {
        self.pings
            .lock()
            .unwrap()
            .push((backend.to_owned(), channel));
        self.ping.lock().unwrap().clone()
    }
    fn new_thread_on_ge_web(&self, _backend: &str, _channel: u64) -> bool {
        *self.ge_web.lock().unwrap()
    }
    fn forget_sub_agent_models(&self, channel: u64) {
        self.forgotten.lock().unwrap().push(channel);
    }
    fn arm_force_new(&self, channel: u64) -> bool {
        self.armed.lock().unwrap().push(channel);
        !*self.arm_fails.lock().unwrap()
    }
    fn compact_session(
        &self,
        channel: u64,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = String> + Send>> {
        self.compacted.lock().unwrap().push(channel);
        Box::pin(async move { format!("compacted {channel}") })
    }
    fn drop_parked(&self, row: i64) -> Option<Job> {
        let mut rows = self.drop_parked.lock().unwrap();
        rows.push(row);
        (rows.len() == 1).then(|| Job {
            channel: Id::new(THREAD),
            prompt: "dropped".into(),
            message: Some(bot::out::MessageRef {
                channel: Id::new(THREAD),
                message: Id::new(321),
            }),
            new_thread: false,
            repo: None,
            backend: None,
            kind: bot::dispatch::TurnKind::Owner,
        })
    }
    fn run_parked(&self, row: i64) -> bool {
        let mut rows = self.run_parked.lock().unwrap();
        rows.push(row);
        rows.len() == 1
    }
    fn start_watched(
        &self,
        job: Job,
    ) -> Option<(String, tokio::sync::oneshot::Receiver<(bool, String)>)> {
        let mut watched = self.watched.lock().unwrap();
        let prompts = watched.as_mut()?;
        self.watched_jobs.lock().unwrap().push(job.clone());
        prompts.push(job.prompt);
        let (_tx, rx) = tokio::sync::oneshot::channel();
        Some((format!("w{}", prompts.len()), rx))
    }
}

/// The session-limit side effects; nothing here is reached without an offer.
struct NoDeps;

impl LimitDeps for NoDeps {
    fn now(&self) -> f64 {
        0.0
    }
    fn display_name(&self, backend: &str) -> String {
        backend.to_owned()
    }
    fn has_model_choices(&self, _: &str) -> bool {
        false
    }
    fn parse_choice(&self, _: &str, _: &str) -> Option<Pick> {
        None
    }
    fn backend_options(&self, _: &str) -> Vec<SelectMenuOption> {
        Vec::new()
    }
    fn model_options(&self, _: &str, _: &Pick) -> Vec<SelectMenuOption> {
        Vec::new()
    }
    fn has_global_rules(&self, _: &str) -> bool {
        false
    }
    fn rules_text(&self) -> String {
        String::new()
    }
    fn repo_instruction(&self, _: u64) -> Option<String> {
        None
    }
    fn thread_gone(&self, _: u64) -> bool {
        false
    }
    fn job_running(&self, _: u64) -> bool {
        false
    }
    fn thread_pick(&self, _: u64) -> Pick {
        (None, None)
    }
    fn apply_pick(&self, _: u64, _: &Pick) {}
    fn ping(&self, _: u64, _: &str) -> String {
        String::new()
    }
    fn start_job(&self, _: &str, _: u64, _: Option<&str>) -> String {
        String::new()
    }
    fn set_thread_backend(&self, _: u64, _: &str) {}
    fn send_card(&self, _: u64, _: Embed, _: LimitView) -> Option<u64> {
        None
    }
    fn edit_card(&self, _: u64, _: CardEdit) {}
}

/// The `!eval` host: the dispatch tests never start a run.
struct NoEvalHost;

impl EvalHost for NoEvalHost {
    fn run(&self, _: &str, _: &str, _: u64, _: &str) -> Result<String, String> {
        Err("no backend in the dispatch tests".into())
    }
    fn prepare_session(&self, _: u64) -> Result<std::path::PathBuf, String> {
        Err("no sessions in the dispatch tests".into())
    }
    fn session_dir(&self, channel: u64) -> std::path::PathBuf {
        std::env::temp_dir().join(channel.to_string())
    }
    fn apply_pick(&self, _: u64, _: &str, _: Option<&str>, _: Option<&str>, _: Option<&str>) {}
    fn set_repo(&self, _: u64, _: &Path) {}
    fn rules_section(&self, _: &str) -> (String, Option<String>, Option<String>) {
        (String::new(), None, None)
    }
    fn kill_job(&self, _: &str) {}
    fn take_job_logs(&self, _: &str) -> Option<(String, String)> {
        None
    }
    fn local_url(&self, _: &str) -> Option<String> {
        None
    }
    fn llamacpp_models(&self, _: &str) -> Option<serde_json::Value> {
        None
    }
    fn store_run(&self, _: &serde_json::Value) -> Result<(), String> {
        Ok(())
    }
}

// ── rig ─────────────────────────────────────────────────────────────

struct Rig {
    fake: Arc<Fake>,
    d1: String,
    d2: String,
    jobs: Arc<FakeJobs>,
    threads: Arc<FakeThreads>,
    agy: Arc<models_fake::FakeStore>,
    commands: Arc<Commands>,
    cleared: Arc<Mutex<Vec<u64>>>,
    login: Arc<Mutex<LoginSeen>>,
    goals: Arc<bot::goal::Goals>,
    /// The `!work` card rows, so a test can seed a card bound to a thread.
    work_store: Arc<bot::work::Store>,
    /// What the login probe hook answers: `(ok, output)`; tests set the failed case.
    probe: Arc<Mutex<(bool, String)>>,
    _tmp: tempfile::TempDir,
    _models_tmp: crate::scratch::Scratch,
}

/// Commands never run a backend turn or touch Azure DevOps: the work half only needs the store.
struct NoWorkHost;

impl bot::work::WorkHost for NoWorkHost {
    fn run(&self, _backend: &str, _prompt: &str, _channel: u64, _job: &str) -> String {
        String::new()
    }

    fn prepare_session(&self, _channel: u64) -> Result<std::path::PathBuf, String> {
        Err("commands rig: no work host".into())
    }

    fn bind_thread(&self, _thread: u64, _backend: &str, _repo: &str) {}

    fn kill_job(&self, _job: &str) {}
}

fn s(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

fn rig() -> Rig {
    rig_guard(0)
}

/// `guard`: `weekly_max_pct`; 0 = guard off (a pick applies at once, the override is ignored).
fn rig_guard(guard: i64) -> Rig {
    rig_with(guard, &[])
}

/// `profiles`: names wired as a profile file ([`models_fake::with_profiles`]); empty = none.
fn rig_with(guard: i64, profiles: &[&str]) -> Rig {
    // Log fields run only for an enabled event: the commands' tracing lines count as code.
    fake::log_sink();
    let tmp = tempfile::tempdir().unwrap();
    let d1 = tmp.path().join("home").join(".claude");
    let d2 = tmp.path().join("claude-2");
    for (d, mail) in [(&d1, "a@x.com"), (&d2, "b@y.com")] {
        std::fs::create_dir_all(d).unwrap();
        std::fs::write(
            d.join(".claude.json"),
            json!({"oauthAccount": {"emailAddress": mail}}).to_string(),
        )
        .unwrap();
        // A logged-in account: a dir without a token needs a login and is never switched to.
        std::fs::write(
            d.join(".credentials.json"),
            json!({"claudeAiOauth": {"accessToken": format!("tok-{mail}")}}).to_string(),
        )
        .unwrap();
    }
    let (d1, d2) = (s(&d1), s(&d2));
    let cleared = Arc::new(Mutex::new(Vec::new()));
    let login = Arc::new(Mutex::new(LoginSeen::default()));
    let probe = Arc::new(Mutex::new((true, String::new())));
    let hooks = {
        let (cleared, login, probe) = (cleared.clone(), login.clone(), probe.clone());
        AccountHooks {
            clear_session: Arc::new(move |cid| cleared.lock().unwrap().push(cid)),
            login: Arc::new(move |_env, cwd| Ok(FakeLogin::spawn(&login, cwd))),
            probe: Arc::new(move |_dir: &str| probe.lock().unwrap().clone()),
            ..AccountHooks::default()
        }
    };
    let conn = common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let settings = AccountSettings {
        config_dirs: vec![d2.clone()],
        weekly_max_pct: guard,
        ..AccountSettings::default()
    };
    let accounts = Arc::new(Accounts::new(
        tmp.path().join("home"),
        settings,
        conn,
        hooks,
    ));
    let fake = Fake::new();
    let live = rusqlite::Connection::open_in_memory().unwrap();
    live.execute_batch(SCHEMA).unwrap();
    let progress = LiveProgress::new(live, Settings::default(), new_queue(&fake));
    let mut env = models_fake::blank();
    if !profiles.is_empty() {
        models_fake::with_profiles(&mut env, profiles, "", "");
    }
    let jobs = Arc::new(FakeJobs {
        backend: Mutex::new("claude".into()),
        ..FakeJobs::default()
    });
    let models = Arc::new(env.models);
    let models_for_eval = models.clone();
    let goals = Arc::new(
        bot::goal::Goals::open(&tmp.path().join("goal.db"), bot::goal::LOOP_CAP_DEFAULT).unwrap(),
    );
    let work_store = Arc::new(bot::work::Store::new(
        common::store::open(&tmp.path().join("work.db"), &[bot::MIGRATIONS]).unwrap(),
    ));
    let work = bot::work::Work::new(
        bot::work::Config::from_settings(
            &common::config::load(&tmp.path().join("work.toml"), |_| None).unwrap(),
        ),
        work_store.clone(),
        Arc::new(NoWorkHost),
        new_queue(&fake),
        None,
    );
    let commands = Arc::new(Commands {
        jobs: jobs.clone(),
        procs: Arc::new(JobProcs::default()),
        accounts,
        models,
        progress,
        limit: Some(SessionLimit::new(Arc::new(NoDeps), true)),
        usage: None,
        memory: Some(Arc::new(
            bot::memory_ui::MemoryUi::open(
                &tmp.path().join("memory.db"),
                memory::curated::CuratedSettings::default(),
            )
            .unwrap(),
        )),
        goals: Some(goals.clone()),
        browser: browser_inputs(),
        bsk: Some(Arc::new(bot::bsk_setup::Setup {
            pin: Err("rig: set per test".into()),
            moli_pin: Err("rig: set per test".into()),
            inputs: bsk_inputs(tmp.path()),
            http: reqwest::Client::new(),
            daemon: None,
        })),
        sessions: Arc::new(bot::session::SessionStore::new(
            tmp.path(),
            "claude",
            common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap(),
        )),
        forget: Some(bot::forget::Places::under(
            &tmp.path().join("data"),
            &tmp.path().join("data").join("bot.db"),
            &tmp.path().join("data").join("ctx.db"),
            &tmp.path().join("home"),
        )),
        skills: Some(Arc::new(bot::skills::Skills::new(
            None,
            common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap(),
        ))),
        balance: Arc::new(Balance::new(
            Arc::new(BalanceHttp),
            "sk-test".into(),
            Arc::new(|| 0.0),
        )),
        eval: Some(Arc::new(EvalUi::new(
            Arc::new(Eval::new(
                common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap(),
                models_for_eval,
            )),
            Config::new(&tmp.path().join("suite"), &tmp.path().join("eval-runs")),
            Arc::new(NoEvalHost),
            new_queue(&fake),
            None,
        ))),
        work: Some(work),
        ledger: Some(Arc::new(bot::turn_usage::Ledger::new(
            common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap(),
            Default::default(),
        ))),
    });
    Rig {
        _tmp: tmp,
        _models_tmp: env.tmp,
        fake,
        d1,
        d2,
        jobs,
        threads: env.threads,
        agy: env.agy,
        commands,
        cleared,
        login,
        goals,
        work_store,
        probe,
    }
}

fn dispatcher(rig: &Rig) -> (Dispatcher, UnboundedReceiver<Job>) {
    let (sender, receiver) = mpsc::unbounded_channel();
    let dispatcher = Dispatcher::new(
        out(&rig.fake),
        Some(Id::new(MAIN)),
        Some(Id::new(OWNER)),
        Box::new(|_, t| t.to_owned()),
        sender,
    )
    .with_commands(rig.commands.clone());
    (dispatcher, receiver)
}

fn incoming(id: u64, channel: u64, content: &str) -> Input {
    Input::Message(Incoming {
        id: Id::new(id),
        channel: Id::new(channel),
        parent: (channel != MAIN).then(|| Id::new(MAIN)),
        author: Id::new(OWNER),
        own: false,
        content: content.to_owned(),
        material: false,
        title: None,
    })
}

/// [`incoming`] carrying an attachment: the main channel still opens a thread for it (owner
/// 2026-11-11, gate C: plain chat there opens nothing).
fn upload(id: u64, channel: u64, content: &str) -> Input {
    match incoming(id, channel, content) {
        Input::Message(mut message) => {
            message.material = true;
            Input::Message(message)
        }
        other => other,
    }
}

/// Sends `content` in `channel` and returns every reply text sent by it.
async fn say(rig: &Rig, channel: u64, content: &str) -> Vec<String> {
    let (dispatcher, _jobs) = dispatcher(rig);
    let before = rig.fake.lock().sent.len();
    dispatcher.handle(incoming(1, channel, content)).await;
    rig.fake.lock().sent[before..]
        .iter()
        .map(|(_, m)| m.content.clone())
        .collect()
}

/// The cards store lives in the rig's own temp dir (a `std::mem::forget` of a fresh dir
/// here leaked one `%TEMP%\.tmp*` per call, docs/agent-lessons.md "TempDir before the
/// connection"); `Rig` drops its services before `_tmp`, so the dir does go away.
fn router(rig: &Rig) -> Router {
    let conn = common::store::open(&rig._tmp.path().join("cards.db"), &[bot::MIGRATIONS]).unwrap();
    let (sender, _turns) = mpsc::unbounded_channel();
    Router::new(
        new_queue(&rig.fake),
        Arc::new(Cards::new(conn)),
        Some(Id::new(MAIN)),
        Some(Id::new(OWNER)),
        sender,
    )
    .with_commands(rig.commands.clone())
}

/// [`router`], keeping the queue the replayed turns land in (the hold card's ✅).
fn router_turns(rig: &Rig) -> (Router, UnboundedReceiver<Turn>) {
    let conn = common::store::open(&rig._tmp.path().join("cards.db"), &[bot::MIGRATIONS]).unwrap();
    let (sender, turns) = mpsc::unbounded_channel();
    let router = Router::new(
        new_queue(&rig.fake),
        Arc::new(Cards::new(conn)),
        Some(Id::new(MAIN)),
        Some(Id::new(OWNER)),
        sender,
    )
    .with_commands(rig.commands.clone());
    (router, turns)
}

fn click(custom_id: &str, values: &[&str]) -> Click {
    Click {
        custom_id: custom_id.to_owned(),
        user: Some(Id::new(OWNER)),
        channel: Some(Id::new(THREAD)),
        parent: Some(Id::new(MAIN)),
        interaction: interaction(Some(msg(500))),
        components: Vec::new(),
        v2: false,
        values: values.iter().map(|v| (*v).to_owned()).collect(),
    }
}

fn select_default(options: &[SelectMenuOption]) -> Option<String> {
    options.iter().find(|o| o.default).map(|o| o.value.clone())
}

// ── !progress ───────────────────────────────────────────────────────

#[tokio::test]
async fn progress_command_and_shorthand_answer_from_the_preference() {
    let rig = rig();
    let on = say(&rig, THREAD, "!progress on").await;
    assert_eq!(on.len(), 1);
    assert!(on[0].starts_with("📡 เปิด live progress แล้ว"), "{on:?}");
    assert_eq!(say(&rig, THREAD, "!progress").await, [status_text(true)]);
    assert_eq!(say(&rig, THREAD, "!prgress").await, [status_text(true)]);
}

// ── !kill ───────────────────────────────────────────────────────────

#[tokio::test]
async fn kill_reports_no_job_then_the_instant_cancels() {
    let rig = rig();
    assert_eq!(say(&rig, THREAD, "!kill").await, [kill_no_job_text()]);
    rig.jobs
        .pending
        .lock()
        .unwrap()
        .push("`j1` (background check)".into());
    let reply = say(&rig, THREAD, "!kill").await;
    assert_eq!(
        reply,
        ["🔴 สั่ง kill แล้ว: `j1` (background check) — ส่ง prompt ใหม่ได้เลย"]
    );
}

#[test]
fn kill_button_is_a_danger_skull() {
    let json = serde_json::to_value(kill_button()).unwrap();
    assert_eq!(json["custom_id"], KILL_ID);
    assert_eq!(json["label"], "Kill");
    assert_eq!(json["emoji"]["name"], "💀");
    assert_eq!(json["style"], 4);
}

// ── !account ────────────────────────────────────────────────────────

#[tokio::test]
async fn account_list_and_switch_select_agree_when_stored_differs_from_resolved() {
    let rig = rig_guard(90);
    let acc = &rig.commands.accounts;
    acc.set_override(&rig.d2, false).unwrap();
    assert_eq!(
        acc.get_default_dir(),
        rig.d1,
        "stored default stays account 1"
    );
    let reply = say(&rig, MAIN, "!account").await.join("\n");
    let ticked: Vec<&str> = reply.lines().filter(|l| l.starts_with("✅ ")).collect();
    assert_eq!(ticked.len(), 1, "{reply}");
    assert!(
        ticked[0].starts_with("✅ 2. `b@y.com - claude-2`"),
        "{reply}"
    );
    assert_eq!(
        select_default(&account_ui::switch_options(acc, 0)).as_deref(),
        Some("2")
    );
}

#[tokio::test]
async fn account_in_a_thread_pins_that_thread() {
    let rig = rig();
    let reply = say(&rig, THREAD, "!account 2").await;
    assert_eq!(
        reply,
        [
            "✅ thread นี้ใช้ Claude account `b@y.com - claude-2` — เทิร์นหน้าเริ่ม session ใหม่บน account นี้ (ประวัติเดิมส่งต่อผ่าน carry-over brief)"
        ]
    );
    assert_eq!(
        rig.commands.accounts.thread_pin(THREAD),
        Some(rig.d2.clone())
    );
    assert_eq!(
        rig.commands.accounts.effective_dir(),
        rig.d1,
        "default untouched"
    );
    assert!(rig.cleared.lock().unwrap().contains(&THREAD));
}

#[tokio::test]
async fn account_in_main_switches_new_threads_and_main_sets_main() {
    let rig = rig();
    let acc = &rig.commands.accounts;
    let reply = say(&rig, MAIN, "!account b@y.com").await;
    assert_eq!(acc.effective_dir(), rig.d2);
    assert_eq!(
        reply,
        [format!(
            "✅ {}; thread เดิมไม่เปลี่ยน",
            acc.new_thread_account_text()
        )]
    );
    let reply = say(&rig, MAIN, "!account main 2").await;
    assert_eq!(acc.get_main_dir(), rig.d2);
    assert_eq!(
        reply,
        [format!(
            "⭐ main account = `b@y.com - claude-2` — {}",
            acc.new_thread_account_text()
        )]
    );
    let reply = say(&rig, MAIN, "!account 9").await;
    assert!(reply[0].starts_with("❌ ไม่รู้จัก account `9`\n"), "{reply:?}");
}

#[test]
fn accounts_is_the_profile_account_source() {
    let rig = rig();
    let acc: &Accounts = &rig.commands.accounts;
    acc.set_thread_dir(THREAD, &rig.d2).unwrap();
    let source: &dyn AccountSource = acc;
    assert_eq!(source.effective_dir(), acc.effective_dir());
    assert_eq!(source.default_dir(), acc.default_dir());
    assert_eq!(source.thread_pin(THREAD), Some(rig.d2.clone()));
    assert_eq!(
        source.thread_account(THREAD),
        acc.thread_account(Some(THREAD))
    );
    assert_eq!(source.thread_account(1), acc.effective_dir());
    assert_eq!(source.plan_of(&rig.d1), Accounts::plan_of(&rig.d1));
}

// ── !model ──────────────────────────────────────────────────────────

#[tokio::test]
async fn model_reply_and_select_agree_when_store_differs_from_thread() {
    let rig = rig();
    *rig.jobs.backend.lock().unwrap() = "agy".into();
    *rig.agy.model.lock().unwrap() = Some("gemini-3.8-flash".into());
    let reply = say(&rig, THREAD, "!model Gemini 4 Argon").await;
    assert_eq!(
        reply,
        [
            "🧠 ตั้งโมเดลของเธรดนี้ (`agy-name`) เป็น **Gemini 4 Argon** แล้ว — มีผลกับเทิร์นถัดไป (backend ที่รองรับการสลับโมเดล)"
        ]
    );
    let shown = say(&rig, THREAD, "!model").await;
    assert_eq!(
        shown,
        ["🧠 โมเดลของเธรดนี้ (`agy-name`): **Gemini 4 Argon** — ล้างด้วย `!model off`"]
    );
    let models = &rig.commands.models;
    let options = select_options(
        models,
        "agy",
        models.threads.thread_model(THREAD).as_deref(),
        models.threads.thread_effort(THREAD).as_deref(),
    );
    let default = options.iter().find(|o| o.default).expect("a default");
    assert_eq!(default.value, "Gemini 4 Argon|");
    let off = say(&rig, THREAD, "!model off").await;
    assert_eq!(off, ["🧠 ล้าง override แล้ว — `agy-name` กลับไปใช้ค่า default"]);
    assert_eq!(rig.threads.file(THREAD, "model"), None);
    assert_eq!(
        say(&rig, THREAD, "!model").await,
        ["🧠 เธรดนี้ใช้ค่า default ของ `agy-name` — ตั้ง override ด้วย `!model <ชื่อโมเดล>`"]
    );
}

#[tokio::test]
async fn model_command_in_a_harness_thread_shows_pins_and_clears_the_profile() {
    let rig = rig_with(0, &["a", "b"]);
    *rig.jobs.backend.lock().unwrap() = "anvil".into();
    let tail = "มี: `a`, `b` · เปลี่ยนด้วย `!model <profile>`, ล้างด้วย `!model off`";
    assert_eq!(
        say(&rig, THREAD, "!model").await,
        [format!(
            "🧠 เธรดนี้ใช้ **p · m-a** (profile แรกใน config) — {tail}"
        )]
    );
    assert_eq!(
        say(&rig, THREAD, "!model b").await,
        [format!(
            "🧠 ✅ ตั้ง profile แล้ว — เธรดนี้ใช้ **p · m-b** (ตั้งไว้ในเธรดนี้) — {tail}"
        )]
    );
    assert_eq!(rig.threads.file(THREAD, "profile").as_deref(), Some("b"));
    assert_eq!(
        say(&rig, THREAD, "!model gone").await,
        ["❌ ไม่มี profile `gone` ใน `config.toml` — มี: a, b"]
    );
    assert_eq!(rig.threads.file(THREAD, "profile").as_deref(), Some("b"));
    assert_eq!(
        say(&rig, THREAD, "!model off").await,
        [format!(
            "🧠 ✅ ล้าง profile ของเธรดแล้ว — เธรดนี้ใช้ **p · m-a** (profile แรกใน config) — {tail}"
        )]
    );
    assert_eq!(rig.threads.file(THREAD, "profile"), None);
}

// ── !continue ───────────────────────────────────────────────────────

#[tokio::test]
async fn continue_clamps_starts_a_nudge_and_turns_off() {
    let rig = rig();
    let (dispatcher, mut jobs) = dispatcher(&rig);
    dispatcher.handle(incoming(1, THREAD, "!continue 50")).await;
    let sent = rig.fake.lock().sent_contents();
    assert_eq!(
        sent,
        [
            "▶️ เปิด `!continue` แล้ว — จะพิมพ์ \"continue\" ต่ออัตโนมัติสูงสุด 20 รอบ ให้ครบ 20 รอบเสมอ (พิมพ์ `!continue off` เพื่อยกเลิก)"
        ]
    );
    let job = jobs.try_recv().expect("nudge job");
    assert_eq!(job.prompt, CONTINUE_NUDGE_PROMPT);
    assert_eq!(job.channel, Id::new(THREAD));
    assert_eq!(rig.jobs.rounds.lock().unwrap()[&THREAD], 19);
    dispatcher
        .handle(incoming(2, THREAD, "!continue off"))
        .await;
    dispatcher
        .handle(incoming(3, THREAD, "!continue off"))
        .await;
    dispatcher.handle(incoming(4, THREAD, "!continue x")).await;
    let sent = rig.fake.lock().sent_contents();
    assert_eq!(
        sent[1..],
        [
            "⏹ ปิด `!continue` แล้ว",
            "ℹ️ `!continue` ยังไม่ได้เปิดอยู่",
            "ใช้: `!continue [n]` หรือ `!continue off`",
        ]
    );
}

#[tokio::test]
async fn continue_waits_for_a_running_job() {
    let rig = rig();
    rig.jobs.running.lock().unwrap().push("j1".into());
    let (dispatcher, mut jobs) = dispatcher(&rig);
    dispatcher.handle(incoming(1, THREAD, "!continue")).await;
    assert!(jobs.try_recv().is_err());
    assert_eq!(rig.jobs.rounds.lock().unwrap()[&THREAD], 5);
}

// ── !clear ──────────────────────────────────────────────────────────

/// The thread's session dir as the rig's `SessionStore` lays it out, with a session id in it.
fn seed_session_dir(rig: &Rig) -> std::path::PathBuf {
    let dir = rig.commands.sessions.dir(THREAD);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("claude_session_id.txt"), "sid").unwrap();
    std::fs::write(dir.join("backend.txt"), "claude").unwrap();
    dir
}

/// `!clear` (owner 2026-11-18): no `/clear` job and no rules re-prime; the thread's whole
/// session dir goes, then the thread itself. Main channel = nothing.
#[tokio::test]
async fn clear_deletes_the_session_dir_and_the_thread() {
    let rig = rig();
    let dir = seed_session_dir(&rig);
    let (dispatcher, mut jobs) = dispatcher(&rig);
    dispatcher.handle(incoming(1, MAIN, "!clear")).await;
    assert!(rig.fake.lock().sent.is_empty());
    assert!(rig.fake.lock().deleted_channels.is_empty());
    dispatcher.handle(incoming(2, THREAD, "!clear")).await;
    assert!(jobs.try_recv().is_err(), "no /clear job");
    assert_eq!(*rig.jobs.resets.lock().unwrap(), [THREAD]);
    assert!(!dir.exists(), "session dir removed");
    assert_eq!(rig.fake.lock().deleted_channels, [THREAD]);
    assert_eq!(
        rig.fake.lock().sent_contents(),
        [bot::clear::working_text()],
        "the placeholder went with the thread; nothing else posted"
    );
    assert!(
        rig.fake.lock().contents().is_empty(),
        "no edit after the delete"
    );
}

/// A thread Discord will not delete: WARN only, the old messages are purged and the
/// placeholder says what was cleared.
#[tokio::test]
async fn clear_falls_back_to_a_reply_when_the_thread_stays() {
    let rig = rig();
    let dir = seed_session_dir(&rig);
    rig.fake
        .lock()
        .delete_channel_fail
        .insert(THREAD, fake::http(403));
    let replies = say(&rig, THREAD, "!clear").await;
    assert_eq!(replies, [bot::clear::working_text()]);
    assert!(!dir.exists(), "session dir removed anyway");
    assert_eq!(
        rig.fake.lock().contents(),
        [bot::clear::confirmation_text("claude-name", 0)]
    );
}

/// Owner 2026-11-20: `!clear` in a `!work` card's thread forgets that card too, so the next poll
/// works it again in a new thread; another thread's row stays and the reply names the card.
#[tokio::test]
async fn clear_in_a_work_thread_forgets_the_card() {
    let rig = rig();
    let card = bot::work::azdo::WorkItem {
        id: 4201,
        rev: 3,
        title: "t".into(),
        state: "Active".into(),
        work_item_type: "Task".into(),
        ..Default::default()
    };
    rig.work_store.upsert(&card, bot::work::IMPLEMENTING);
    rig.work_store
        .update(
            4201,
            &bot::work::Patch {
                thread_id: Some(THREAD),
                ..Default::default()
            },
        )
        .unwrap();
    let other = bot::work::azdo::WorkItem {
        id: 4202,
        ..card.clone()
    };
    rig.work_store.upsert(&other, bot::work::IMPLEMENTING);
    rig.work_store
        .update(
            4202,
            &bot::work::Patch {
                thread_id: Some(THREAD + 1),
                ..Default::default()
            },
        )
        .unwrap();
    rig.fake
        .lock()
        .delete_channel_fail
        .insert(THREAD, fake::http(403));
    let replies = say(&rig, THREAD, "!clear").await;
    assert_eq!(replies, [bot::clear::working_text()]);
    assert!(
        rig.work_store.get(4201).is_none(),
        "the cleared thread's card is forgotten"
    );
    assert!(
        rig.work_store.get(4202).is_some(),
        "another thread's card stays"
    );
    let edits = rig.fake.lock().contents();
    assert!(edits[0].contains("WI-4201"), "{edits:?}");
    assert!(!edits[0].contains("WI-4202"), "{edits:?}");
}

/// A job running in an unbound thread: refused before anything is touched.
#[tokio::test]
async fn clear_refuses_while_a_job_runs_in_the_thread() {
    let rig = rig();
    let dir = seed_session_dir(&rig);
    rig.jobs.running.lock().unwrap().push("`j1`".into());
    say(&rig, THREAD, "!clear").await;
    assert!(dir.exists(), "nothing removed");
    assert!(rig.fake.lock().deleted_channels.is_empty());
    assert!(rig.jobs.resets.lock().unwrap().is_empty());
    let edits = rig.fake.lock().contents();
    assert!(edits[0].starts_with("❌ ยังล้าง"), "{edits:?}");
}

#[tokio::test]
async fn clear_on_agy_starts_no_clear_job_and_carryover_mutes_the_repo() {
    let rig = rig();
    *rig.jobs.backend.lock().unwrap() = "agy".into();
    let (dispatcher, mut jobs) = dispatcher(&rig);
    dispatcher.handle(incoming(1, THREAD, "!clear")).await;
    assert!(jobs.try_recv().is_err());
    assert_eq!(*rig.jobs.resets.lock().unwrap(), [THREAD]);
    assert_eq!(
        say(&rig, THREAD, "!clear carryover").await,
        ["เธรดนี้ยังไม่ได้ผูกกับ repo — ไม่มี carry-over ให้ล้าง"]
    );
    *rig.jobs.repo.lock().unwrap() = Some(r"C:\repo".into());
    let reply = say(&rig, THREAD, "!clear carry-over").await;
    assert!(reply[0].starts_with(r"🧹 เธรดใหม่บน `C:\repo`"), "{reply:?}");
    assert_eq!(*rig.jobs.muted.lock().unwrap(), [r"C:\repo"]);
}

/// `!clear` in a thread bound to a repo forgets the repo first (owner, 2026-10-29): no
/// `/clear` job (the sessions are gone), the reply adds the forget line; a job running in
/// a thread of the repo refuses before anything is touched.
#[tokio::test]
async fn clear_in_a_bound_thread_forgets_the_repo() {
    let rig = rig();
    bind_repo(&rig);
    let key = goal_key(&rig);
    // The wipe reads `data/bot.db` (the rig's `Places`): seed the repo's goal there.
    let db = rig._tmp.path().join("data").join("bot.db");
    let conn = common::store::open(&db, &[memory::MIGRATIONS, bot::MIGRATIONS]).unwrap();
    conn.execute(
        "INSERT INTO goal (repo_key, objective, boundary, status, updated_at) VALUES (?1, 'o', 'b', 'active', 1)",
        [&key],
    )
    .unwrap();
    rig.jobs.running.lock().unwrap().push("`j1`".into());
    let refused = say(&rig, THREAD, "!clear").await;
    assert_eq!(refused, [bot::clear::working_text()], "placeholder first");
    let edits = rig.fake.lock().contents();
    assert_eq!(edits.len(), 1, "{edits:?}");
    assert!(edits[0].starts_with("❌ ยังล้าง repo ไม่ได้"), "{edits:?}");
    assert!(
        rig.jobs.resets.lock().unwrap().is_empty(),
        "refused before the reset"
    );
    rig.jobs.running.lock().unwrap().clear();

    let (dispatcher, mut jobs) = dispatcher(&rig);
    let before = rig.fake.lock().sent.len();
    dispatcher.handle(incoming(2, THREAD, "!clear all")).await;
    assert!(jobs.try_recv().is_err(), "no /clear job after a forget");
    assert_eq!(*rig.jobs.resets.lock().unwrap(), [THREAD]);
    let sent: Vec<String> = rig.fake.lock().sent[before..]
        .iter()
        .map(|(_, m)| m.content.clone())
        .collect();
    assert_eq!(sent, [bot::clear::working_text()], "{sent:?}");
    assert_eq!(rig.fake.lock().deleted_channels, [THREAD], "thread deleted");
    let left: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM goal WHERE repo_key = ?1",
            [&key],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(left, 0, "the repo's goal is forgotten");
}

/// `!clear all` deletes every thread of the repo, never the main channel nor a channel that
/// is not a thread.
#[tokio::test]
async fn clear_all_deletes_every_repo_thread_but_not_main_or_non_threads() {
    let rig = rig();
    bind_repo(&rig);
    let repo = rig._tmp.path().join("repo");
    // Threads of the repo are found by `pending_repo.txt`; 72 is no thread, MAIN is skipped.
    let sessions = bot::session::sessions_dir(&rig._tmp.path().join("data"));
    for cid in [71u64, 72, MAIN] {
        let dir = sessions.join(cid.to_string());
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("pending_repo.txt"),
            repo.to_string_lossy().as_bytes(),
        )
        .unwrap();
    }
    rig.fake
        .lock()
        .thread_parents
        .extend([(THREAD, MAIN), (71, MAIN)]);
    let (dispatcher, _jobs) = dispatcher(&rig);
    dispatcher.handle(incoming(2, THREAD, "!clear all")).await;
    let mut deleted = rig.fake.lock().deleted_channels.clone();
    deleted.sort();
    assert_eq!(deleted, [THREAD, 71], "both threads, not main or 72");
    let resets = rig.jobs.resets.lock().unwrap().clone();
    assert!(
        resets.contains(&71) && resets.contains(&THREAD),
        "{resets:?}"
    );
}

// ── !compact ────────────────────────────────────────────────────────

/// `!compact` (owner 2026-11-23): only on Anvil, only with no turn running; else a reason and
/// nothing compacted. On Anvil the reply is `JobControl::compact_session`'s.
#[tokio::test]
async fn compact_runs_only_on_an_idle_anvil_thread() {
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let rig = rig();
    *rig.jobs.backend.lock().unwrap() = "claude".into();
    assert_eq!(
        say(&rig, THREAD, "!compact").await,
        ["ℹ️ `!compact` only works on `anvil-name` or `agy-name` (this thread runs `claude-name`)"]
    );
    *rig.jobs.backend.lock().unwrap() = "agy".into();
    assert_eq!(
        say(&rig, THREAD, "!compact").await,
        [format!("compacted {THREAD}")]
    );
    rig.jobs.compacted.lock().unwrap().clear();
    *rig.jobs.backend.lock().unwrap() = "anvil".into();
    rig.jobs.running.lock().unwrap().push("`j1`".into());
    assert_eq!(
        say(&rig, THREAD, "!compact").await,
        ["⏳ A turn is running (`j1`): `!compact` waits until it ends"]
    );
    assert!(rig.jobs.compacted.lock().unwrap().is_empty());
    rig.jobs.running.lock().unwrap().clear();
    assert_eq!(
        say(&rig, THREAD, "!compact").await,
        [format!("compacted {THREAD}")]
    );
    assert_eq!(*rig.jobs.compacted.lock().unwrap(), [THREAD]);
}

#[tokio::test]
async fn compact_refusals_are_thai_by_default() {
    let rig = rig();
    *rig.jobs.backend.lock().unwrap() = "grok".into();
    let reply = say(&rig, THREAD, "!compact").await.join("\n");
    assert!(reply.contains("ใช้ได้เฉพาะ"), "{reply}");
    *rig.jobs.backend.lock().unwrap() = "anvil".into();
    rig.jobs.running.lock().unwrap().push("`j1`".into());
    let reply = say(&rig, THREAD, "!compact").await.join("\n");
    assert!(reply.contains("รอ"), "{reply}");
    assert!(rig.jobs.compacted.lock().unwrap().is_empty());
}

// ── !harnessnew ─────────────────────────────────────────────────────

#[tokio::test]
async fn harnessnew_arms_a_fresh_session_only_on_the_harness_backend() {
    let rig = rig();
    *rig.jobs.backend.lock().unwrap() = "claude".into();
    assert_eq!(
        say(&rig, THREAD, "!harnessnew").await,
        ["ℹ️ `!harnessnew` ใช้ได้เฉพาะตอนใช้ `anvil-name` (ตอนนี้ใช้ `claude-name`)"]
    );
    assert!(rig.jobs.armed.lock().unwrap().is_empty());
    *rig.jobs.backend.lock().unwrap() = "anvil".into();
    assert_eq!(
        say(&rig, THREAD, "!harnessnew").await,
        ["🔄 ข้อความถัดไปจะเริ่ม session ใหม่ของ `anvil-name` (บทสนทนาเดิมกับ backend จะไม่ถูกอ่านต่อ)"]
    );
    assert_eq!(*rig.jobs.armed.lock().unwrap(), [THREAD]);
    assert_eq!(*rig.jobs.forgotten.lock().unwrap(), [THREAD]);
    *rig.jobs.arm_fails.lock().unwrap() = true;
    assert_eq!(
        say(&rig, THREAD, "!harnessnew").await,
        ["❌ ตั้งค่า reset ไม่สำเร็จ — เขียนไฟล์ในโฟลเดอร์ session ไม่ได้"]
    );
    assert_eq!(
        rig.jobs.forgotten.lock().unwrap().len(),
        1,
        "failed arm: mapping kept"
    );
}

// ── usage / !usagedash ──────────────────────────────────────────────

/// `!usage` is gone: it points to `!tokens`, `!balance` and the usage button on every backend.
#[tokio::test]
async fn usage_shorthand_points_to_tokens() {
    let rig = rig();
    for backend in ["claude", "anvil", "agy"] {
        *rig.jobs.backend.lock().unwrap() = backend.into();
        assert_eq!(say(&rig, THREAD, "!usage").await, [bot::retired::usage()]);
    }
    assert!(bot::retired::usage().contains("!tokens"));
}

/// `!tokens` / `!token` read the `turn_usage` ledger through `usage_report`; `here` = this
/// thread; the reply is the `diag tokens` text in a code block.
#[tokio::test]
async fn tokens_reports_the_ledger_with_here_and_flags() {
    use bot::usage_report::{parse, render, report};
    let rig = rig();
    let ledger = rig.commands.ledger.clone().expect("rig wires a ledger");
    let now = chrono::Local::now();
    for (channel, backend, cost) in [(THREAD, "claude", 0.25), (MAIN, "anvil", 0.5)] {
        ledger.record(&bot::turn_usage::Row {
            ts: now.timestamp(),
            channel_id: channel,
            backend: backend.into(),
            calls: 1,
            cost_usd: Some(cost),
            status: "ok".into(),
            ..Default::default()
        });
    }
    let q = parse("here --by backend", now, Some(THREAD)).unwrap();
    let text = render(&report(&ledger.rows(q.since), &q), &q)
        + &bot::usage_report::thread_total_line(ledger.thread_cost(THREAD));
    assert_eq!(
        say(&rig, THREAD, "!tokens here --by backend").await,
        [format!(
            "```
{text}
```"
        )]
    );
    assert!(
        text.contains("claude  1 turns")
            && text.contains("hit -")
            && !text.contains("anvil  1 turns"),
        "{text}"
    );
    let all = say(&rig, MAIN, "!token --by backend").await.concat();
    assert!(
        all.contains("claude  1 turns") && all.contains("anvil  1 turns"),
        "{all}"
    );
    let bad = say(&rig, THREAD, "!tokens --by colour").await.concat();
    assert!(bad.starts_with("❌ --by colour"), "{bad}");
}

/// `!tokens here` ends with the thread's harness total: the same resolver and number as the
/// answer header's `[$turn/$thread]`, all time even when the report window is 7 days.
#[tokio::test]
async fn tokens_here_shows_the_harness_thread_total_the_header_shows() {
    let rig = rig();
    let ledger = rig.commands.ledger.clone().expect("rig wires a ledger");
    let now = chrono::Local::now().timestamp();
    let old = now - 30 * 86_400;
    for (ts, backend, cost) in [
        (old, "anvil", 1.5),
        (now, "anvil:cc", 0.25),
        (now, "claude", 9.0),
    ] {
        ledger.record(&bot::turn_usage::Row {
            ts,
            channel_id: THREAD,
            backend: backend.into(),
            calls: 1,
            cost_usd: Some(cost),
            status: "ok".into(),
            ..Default::default()
        });
    }
    // The job summary's `Σ` reads the same total.
    assert_eq!(bot::turn_usage::usd(ledger.thread_cost(THREAD)), "$1.75");
    let text = say(&rig, THREAD, "!tokens here").await.concat();
    assert!(
        text.contains("harness thread total $1.75 (all time)"),
        "{text}"
    );
    let main = say(&rig, MAIN, "!tokens").await.concat();
    assert!(!main.contains("thread total"), "no thread, no line: {main}");
}

/// `!browser status` inputs that resolve to nothing on any machine: a bsk path and a port file
/// that do not exist, CDP forced, launch off, one allowed domain.
fn browser_inputs() -> common::browser_status::Inputs {
    let missing = std::env::temp_dir().join("saengharness-no-such-browser-dir");
    common::browser_status::Inputs {
        transport: "cdp".into(),
        bsk_path: missing.join("bsk.exe").to_string_lossy().into_owned(),
        active_port: missing
            .join("DevToolsActivePort")
            .to_string_lossy()
            .into_owned(),
        launch: false,
        chrome_path: String::new(),
        allowed_domains: "example.com".into(),
        bsk_daemon: false,
        moli_path: missing.join("moli.exe").to_string_lossy().into_owned(),
        headless_first: false,
        own_chrome: false,
    }
}

/// `!browser install` inputs: a bsk path under the rig's temp dir that does not exist yet.
fn bsk_inputs(tmp: &Path) -> common::browser_status::Inputs {
    common::browser_status::Inputs {
        bsk_path: s(&tmp.join("bin").join("bsk.exe")),
        ..browser_inputs()
    }
}

/// A bsk install rig: [`rig`] whose `Setup` pins `asset` served from a loopback port.
fn bsk_rig(asset: &[u8], version: &str) -> (Rig, std::path::PathBuf) {
    let mut rig = rig();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/bsk.zip", listener.local_addr().unwrap());
    let body = asset.to_vec();
    std::thread::spawn(move || {
        use std::io::{Read, Write};
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut scratch = [0u8; 2048];
            let _ = stream.read(&mut scratch);
            let head = format!(
                "HTTP/1.1 200 OK
Content-Length: {}
Connection: close

",
                body.len()
            );
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(&body);
        }
    });
    let pin: &'static common::browser_status::Pin =
        Box::leak(Box::new(common::browser_status::Pin {
            tool: common::browser_status::Tool::Bsk,
            version: Box::leak(version.to_owned().into_boxed_str()),
            url: Box::leak(url.into_boxed_str()),
            sha256: Box::leak(bot::bsk_setup::sha256_hex(asset).into_boxed_str()),
        }));
    let target = rig._tmp.path().join("bin").join("bsk.exe");
    let cmds = Arc::get_mut(&mut rig.commands).expect("rig owns the commands");
    let moli: &'static common::browser_status::Pin =
        Box::leak(Box::new(common::browser_status::Pin {
            tool: common::browser_status::Tool::Moli,
            ..pin.clone()
        }));
    cmds.bsk = Some(Arc::new(bot::bsk_setup::Setup {
        pin: Ok(pin),
        moli_pin: Ok(moli),
        inputs: bsk_inputs(rig._tmp.path()),
        http: reqwest::Client::new(),
        daemon: None,
    }));
    (rig, target)
}

fn zip_of(name: &str, body: &[u8]) -> Vec<u8> {
    use std::io::Write;
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    zip.start_file(name, zip::write::SimpleFileOptions::default())
        .unwrap();
    zip.write_all(body).unwrap();
    zip.finish().unwrap().into_inner()
}

/// The card's ❌ says skipped; an unknown action posts nothing; ✅ downloads the pinned asset,
/// checks it, places it at the target and says why the `--version` check refused a non-bsk
/// body (the old exe is restored: here there was none, so nothing is left behind).
#[tokio::test]
async fn bsk_card_clicks_strip_the_buttons_and_answer() {
    let (rig, target) = bsk_rig(&zip_of("bsk.exe", b"not an exe"), "0.4.0");
    let r = router(&rig);
    let said = |before: usize| -> Vec<String> {
        rig.fake.lock().sent[before..]
            .iter()
            .map(|(_, m)| m.content.clone())
            .collect()
    };
    let before = rig.fake.lock().sent.len();
    r.click(click("saengharness:bsk:no", &[])).await;
    assert_eq!(said(before), ["❌ ไม่ติดตั้ง bsk"]);
    let before = rig.fake.lock().sent.len();
    r.click(click("saengharness:bsk:bogus", &[])).await;
    assert!(said(before).is_empty(), "an unknown action posts nothing");
    let before = rig.fake.lock().sent.len();
    r.click(click("saengharness:bsk:ok", &[])).await;
    let lines = said(before);
    assert_eq!(lines[0], "⏳ กำลังติดตั้ง…");
    assert!(
        lines[1].starts_with("❌ ติดตั้ง bsk ไม่สำเร็จ: the new bsk answered None")
            || lines[1].starts_with("❌ ติดตั้ง bsk ไม่สำเร็จ: the new bsk answered"),
        "{lines:?}"
    );
    assert!(!target.exists(), "a failed check leaves nothing behind");
}

/// `!browser install moli`: the Moli card (its own pin, `moli_path` target, `:moli` buttons); a
/// bad word after `install` is not an install; ❌ on the Moli card says moli.
#[tokio::test]
async fn browser_install_moli_posts_the_moli_card() {
    use bot::dispatch::commands::install_tool;
    use common::browser_status::Tool;
    assert_eq!(install_tool("install"), Some(Tool::Bsk));
    assert_eq!(install_tool(" INSTALL  Moli "), Some(Tool::Moli));
    assert_eq!(install_tool("install chrome"), None);
    assert_eq!(install_tool("install moli now"), None);
    assert_eq!(install_tool("open install"), None);
    let (rig, _bsk) = bsk_rig(&zip_of("moli.exe", b"x"), "1.1.24");
    let reply = say(&rig, THREAD, "!browser install moli").await;
    assert_eq!(reply.len(), 1, "{reply:?}");
    assert!(
        reply[0].contains("🧩 **ติดตั้ง Moli (headless browser)**"),
        "{}",
        reply[0]
    );
    assert!(
        reply[0].contains("`not installed` → `moli 1.1.24`"),
        "{}",
        reply[0]
    );
    assert!(reply[0].contains("moli.exe`"), "{}", reply[0]);
    let r = router(&rig);
    let before = rig.fake.lock().sent.len();
    r.click(click("saengharness:bsk:no:moli", &[])).await;
    let said: Vec<String> = rig.fake.lock().sent[before..]
        .iter()
        .map(|(_, m)| m.content.clone())
        .collect();
    assert_eq!(said, ["❌ ไม่ติดตั้ง moli"]);
}

/// Owner 2026-11-15 ("I only want to type !browser"): a `!browser <task>` whose turn starts on
/// Moli installs the pinned Moli itself (sha256-checked, no card) when it is missing, says the
/// outcome, and queues the task either way; a Moli already there installs nothing.
#[tokio::test]
async fn browser_task_installs_a_missing_moli_without_a_card() {
    let (mut rig, _bsk) = bsk_rig(&zip_of("moli.exe", b"not an exe"), "1.1.24");
    let moli = rig._tmp.path().join("moli").join("moli.exe");
    {
        let cmds = Arc::get_mut(&mut rig.commands).expect("rig owns the commands");
        let setup = Arc::get_mut(cmds.bsk.as_mut().unwrap()).expect("one owner");
        setup.inputs.transport = "auto".into();
        setup.inputs.headless_first = true;
        setup.inputs.moli_path = s(&moli);
    }
    *rig.jobs.backend.lock().unwrap() = "anvil".into();
    *rig.jobs.watched.lock().unwrap() = Some(Vec::new());
    let said = say(&rig, THREAD, "!browser open example.com").await;
    assert_eq!(said.len(), 3, "{said:?}");
    assert_eq!(said[0], "⏳ ติดตั้ง Moli (headless browser) ก่อนเริ่มงาน…");
    assert!(
        said[1].starts_with("❌ ติดตั้ง moli ไม่สำเร็จ: the new moli answered"),
        "{said:?}"
    );
    assert_eq!(said[2], "🧭 ส่งงาน browser sub-agent แล้ว: open example.com");
    assert!(
        !said.iter().any(|m| m.contains("saengharness:bsk")),
        "no card"
    );
    // A Moli in place: straight to the task.
    std::fs::create_dir_all(moli.parent().unwrap()).unwrap();
    std::fs::write(&moli, b"x").unwrap();
    let said = say(&rig, THREAD, "!browser open example.com").await;
    assert_eq!(said, ["🧭 ส่งงาน browser sub-agent แล้ว: open example.com"]);
}

/// `!browser install` with the rig's pin: the card names the loopback URL and the target.
#[tokio::test]
async fn browser_install_card_uses_the_setup_pin() {
    let (rig, target) = bsk_rig(&zip_of("bsk.exe", b"x"), "7.7.7");
    let reply = say(&rig, THREAD, "!browser install").await;
    assert_eq!(reply.len(), 1);
    assert!(
        reply[0].contains("`not installed` → `bsk 7.7.7`"),
        "{}",
        reply[0]
    );
    assert!(reply[0].contains("URL: <http://127.0.0.1:"), "{}", reply[0]);
    assert!(
        reply[0].contains(&format!("→ `{}`", target.display())),
        "{}",
        reply[0]
    );
}

/// `!browser status` replies on any backend without queuing a turn: the shared setup report.
#[tokio::test]
async fn browser_status_reports_setup_without_a_turn() {
    let rig = rig();
    let (dispatcher, mut queued) = dispatcher(&rig);
    let before = rig.fake.lock().sent.len();
    dispatcher
        .handle(incoming(1, THREAD, "!browser status"))
        .await;
    let sent: Vec<String> = rig.fake.lock().sent[before..]
        .iter()
        .map(|(_, m)| m.content.clone())
        .collect();
    assert_eq!(sent.len(), 1, "{sent:?}");
    let reply = &sent[0];
    assert!(
        reply.starts_with(
            "🧭 **browser status**
```text
Transport: none (configured cdp)"
        ),
        "{reply}"
    );
    assert!(reply.contains("bsk: not found at "), "{reply}");
    assert!(reply.contains("CDP: no DevToolsActivePort at "), "{reply}");
    assert!(reply.contains("Allowed domains: example.com"), "{reply}");
    assert!(reply.contains("Fix: fix [browser] bsk_path"), "{reply}");
    assert!(queued.try_recv().is_err(), "status queues no job");
    // The claude backend: `!browser <task>` is refused there, `status` still answers.
    assert_eq!(rig.jobs.backend(THREAD), "claude");
}

/// `!balance` answers the DeepSeek balance on any backend (the `balance` shorthand).
#[tokio::test]
async fn balance_shorthand_reports_deepseek_on_any_backend() {
    let rig = rig();
    assert_eq!(say(&rig, THREAD, "!balance").await, [BALANCE]);
    assert_eq!(say(&rig, MAIN, "!Balance").await, [BALANCE]);
}

#[tokio::test]
async fn usagedash_answers_its_usage_line() {
    let rig = rig();
    let reply = say(&rig, MAIN, "!usagedash").await;
    assert_eq!(
        reply,
        ["`!usagedash post` — โพสต์ข้อความ usage dashboard (เมื่อยังไม่มีหรือหายไป)"]
    );
}

// ── router arms ─────────────────────────────────────────────────────

#[tokio::test]
async fn progress_offer_click_reaches_live_progress() {
    let rig = rig();
    router(&rig).click(click(CLICK_ON, &[])).await;
    assert!(rig.commands.progress.enabled(Id::new(THREAD)));
}

#[tokio::test]
async fn kill_button_defers_then_replies_in_the_channel() {
    let rig = rig();
    router(&rig).click(click(KILL_ID, &[])).await;
    let state = rig.fake.lock();
    assert_eq!(state.defers, 1);
    assert_eq!(state.sent.len(), 1);
    assert_eq!(state.sent[0].0, THREAD);
    assert_eq!(state.sent[0].1.content, kill_no_job_text());
}

#[tokio::test]
async fn session_limit_toggle_without_a_card_says_expired() {
    let rig = rig();
    router(&rig).click(click(TOGGLE_ID, &[])).await;
    assert_eq!(rig.fake.lock().sent_contents(), [expired_text()]);
}

#[tokio::test]
async fn usagedash_refresh_without_a_dashboard_replies() {
    let rig = rig();
    router(&rig)
        .click(click("saengharness:usagedash:refresh", &[]))
        .await;
    assert_eq!(rig.fake.lock().sent_contents(), ["dashboard ยังไม่เริ่ม"]);
}

#[tokio::test]
async fn account_switch_select_applies_and_repaints_the_panel() {
    let rig = rig();
    router(&rig)
        .click(click(&account_ui::custom_id("switch"), &["2"]))
        .await;
    let acc = &rig.commands.accounts;
    assert_eq!(acc.effective_dir(), rig.d2);
    let state = rig.fake.lock();
    let (id, edit) = state.edits.last().expect("panel edit");
    assert_eq!(*id, 500);
    assert_eq!(
        edit.embeds.as_deref(),
        Some(&[account_ui::panel_embed(acc, 0)][..])
    );
    assert!(state.sent.is_empty(), "applied: nothing posted");
}

#[tokio::test]
async fn account_confirm_and_keep_carry_the_account_index() {
    let rig = rig_guard(90);
    let acc = &rig.commands.accounts;
    let view = account_ui::confirm_switch_view(acc, &rig.d2);
    let json = serde_json::to_string(&view.components()).unwrap();
    assert!(
        json.contains("saengharness:claude_account:confirm:2"),
        "{json}"
    );
    assert!(
        json.contains("saengharness:claude_account:keep:2"),
        "{json}"
    );
    let router = router(&rig);
    router
        .click(click("saengharness:claude_account:keep:2", &[]))
        .await;
    assert_eq!(acc.effective_dir(), rig.d1, "keep writes nothing");
    router
        .click(click("saengharness:claude_account:confirm:2", &[]))
        .await;
    assert_eq!(acc.effective_dir(), rig.d2);
    let state = rig.fake.lock();
    let texts: Vec<_> = state
        .edits
        .iter()
        .filter_map(|(_, e)| e.content.clone())
        .collect();
    assert_eq!(texts[0], account_ui::keep_text(&view));
    assert_eq!(texts[1], account_ui::confirm_switch(acc, &view).unwrap());
}

#[tokio::test]
async fn account_main_select_sets_main() {
    let rig = rig();
    router(&rig)
        .click(click(&account_ui::custom_id("main"), &["2"]))
        .await;
    assert_eq!(rig.commands.accounts.get_main_dir(), rig.d2);
    let state = rig.fake.lock();
    let content = state.edits.last().and_then(|(_, e)| e.content.clone());
    assert!(
        content
            .as_deref()
            .unwrap_or_default()
            .starts_with("⭐ main account = `b@y.com - claude-2`"),
        "{content:?}"
    );
}

#[tokio::test]
async fn account_remove_pick_select_and_confirm_delete_a_claude_n_folder() {
    let rig = rig();
    let acc = &rig.commands.accounts;
    let d3 = s(&Path::new(&rig.d1).parent().unwrap().join(".claude-3"));
    std::fs::create_dir_all(&d3).unwrap();
    let pick = (acc.account_dirs().iter().position(|d| *d == d3).unwrap() + 1).to_string();
    acc.set_default_dir(&d3).unwrap();
    let router = router(&rig);
    router
        .click(click(&account_ui::custom_id("remove_pick"), &[]))
        .await;
    {
        let state = rig.fake.lock();
        let json =
            serde_json::to_string(&state.sent.last().expect("pick sent").1.components).unwrap();
        assert_eq!(state.sent_contents(), [account_ui::remove_pick_text()]);
        assert!(
            json.contains("saengharness:claude_account:remove\""),
            "{json}"
        );
        assert!(
            !json.contains("claude-2"),
            "config dirs are not removable: {json}"
        );
    }
    router
        .click(click(&account_ui::custom_id("remove"), &[pick.as_str()]))
        .await;
    {
        let state = rig.fake.lock();
        let (_, edit) = state.edits.last().expect("confirm edit");
        assert_eq!(
            edit.content,
            Some(account_ui::remove_confirm_text(acc, &d3))
        );
        let json = serde_json::to_string(&edit.components).unwrap();
        assert!(
            json.contains(&format!(
                "saengharness:claude_account:remove_confirm:{}",
                d3.replace('\\', "\\\\")
            )),
            "{json}"
        );
    }
    assert!(acc.find(&d3).is_some(), "the select only asks");
    router
        .click(click(
            &format!("saengharness:claude_account:remove_confirm:{d3}"),
            &[],
        ))
        .await;
    assert_eq!(acc.find(&d3), None);
    assert_eq!(
        acc.effective_dir(),
        rig.d1,
        "default on it falls back to account 1"
    );
    assert!(!Path::new(&d3).exists(), "the folder is deleted");
    let state = rig.fake.lock();
    let (_, edit) = state.edits.last().expect("done edit");
    assert!(
        edit.content
            .as_deref()
            .unwrap_or_default()
            .starts_with("✅ ลบ `.claude-3` แล้ว"),
        "{:?}",
        edit.content
    );
    let json = serde_json::to_string(&edit.components).unwrap();
    assert!(
        !json.contains("remove_confirm"),
        "confirm button gone: {json}"
    );
}

// ── login (`start_login`, `LoginCardView`, `CodeModal`) ──

const LOGIN_URL: &str = "https://claude.com/cai/oauth/authorize?x=1";

#[derive(Default)]
struct LoginSeen {
    spawns: usize,
    codes: Vec<String>,
    killed: usize,
    /// The next spawn prints no URL and closes its output.
    no_url: bool,
}

/// A scripted `claude auth login`: prints the URL; a code containing `bad` gets `Invalid code`,
/// any other writes a token into its cwd and exits 0.
struct FakeLogin {
    out: Option<std::sync::mpsc::Sender<Vec<u8>>>,
    reader: Option<ChanReader>,
    dir: Option<std::path::PathBuf>,
    rc: Option<i32>,
    seen: Arc<Mutex<LoginSeen>>,
}

struct ChanReader {
    rx: std::sync::mpsc::Receiver<Vec<u8>>,
    buf: Vec<u8>,
}

impl std::io::Read for ChanReader {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        if self.buf.is_empty() {
            match self.rx.recv() {
                Ok(chunk) => self.buf = chunk,
                Err(_) => return Ok(0),
            }
        }
        let n = self.buf.len().min(out.len());
        out[..n].copy_from_slice(&self.buf[..n]);
        self.buf.drain(..n);
        Ok(n)
    }
}

impl FakeLogin {
    fn spawn(seen: &Arc<Mutex<LoginSeen>>, cwd: Option<&Path>) -> Box<dyn LoginChild> {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut state = seen.lock().unwrap();
        state.spawns += 1;
        let out = if std::mem::take(&mut state.no_url) {
            tx.send(b"Error: something went wrong\n".to_vec()).unwrap();
            None
        } else {
            tx.send(format!("visit: {LOGIN_URL}\nPaste code here if prompted > ").into_bytes())
                .unwrap();
            Some(tx)
        };
        Box::new(FakeLogin {
            out,
            reader: Some(ChanReader {
                rx,
                buf: Vec::new(),
            }),
            dir: cwd.map(Path::to_path_buf),
            rc: None,
            seen: seen.clone(),
        })
    }
}

impl LoginChild for FakeLogin {
    fn pid(&self) -> u32 {
        4242
    }
    fn take_output(&mut self) -> Vec<Box<dyn std::io::Read + Send>> {
        self.reader
            .take()
            .map(|r| Box::new(r) as Box<dyn std::io::Read + Send>)
            .into_iter()
            .collect()
    }
    fn write_stdin(&mut self, data: &str) -> std::io::Result<()> {
        self.seen.lock().unwrap().codes.push(data.trim().to_owned());
        if data.contains("bad") {
            let line = b"Invalid code. Please make sure the full code was copied.\n";
            self.out.as_ref().unwrap().send(line.to_vec()).unwrap();
        } else {
            let dir = self.dir.as_ref().expect("login cwd");
            std::fs::write(
                dir.join(".credentials.json"),
                json!({"claudeAiOauth": {"accessToken": "tok-new"}}).to_string(),
            )
            .unwrap();
            self.rc = Some(0);
            self.out = None;
        }
        Ok(())
    }
    fn try_wait(&mut self) -> std::io::Result<Option<i32>> {
        Ok(self.rc)
    }
    fn kill(&mut self) {
        self.seen.lock().unwrap().killed += 1;
        self.rc = Some(-1);
        self.out = None;
    }
}

/// The flow id on the latest login card's 📋 button.
fn flow_id(rig: &Rig) -> String {
    let state = rig.fake.lock();
    let all: Vec<_> = state.sent.iter().map(|(_, m)| &m.components).collect();
    let json = serde_json::to_string(&all).unwrap();
    let mark = "saengharness:claude_account:paste:";
    let at = json.rfind(mark).expect("a login card") + mark.len();
    json[at..]
        .chars()
        .take_while(char::is_ascii_digit)
        .collect()
}

fn texts(rig: &Rig) -> Vec<String> {
    rig.fake.lock().sent_contents()
}

fn edit_texts(rig: &Rig) -> Vec<String> {
    let state = rig.fake.lock();
    state
        .edits
        .iter()
        .filter_map(|(_, e)| e.content.clone())
        .collect()
}

#[tokio::test]
async fn account_relogin_posts_a_card_and_a_good_code_logs_in() {
    let rig = rig();
    let acc = rig.commands.accounts.clone();
    let router = router(&rig);
    router
        .click(click(&account_ui::custom_id("relogin_pick"), &[]))
        .await;
    assert_eq!(texts(&rig), [account_ui::relogin_pick_text()]);
    router
        .click(click(&account_ui::custom_id("relogin"), &["2"]))
        .await;
    assert_eq!(
        texts(&rig)[1..],
        [
            account_ui::preparing_text(&rig.d2, false),
            account_ui::login_card_text(&acc, &rig.d2, LOGIN_URL, false),
        ]
    );
    let id = flow_id(&rig);
    router
        .click(click(&account_ui::custom_id(&format!("paste:{id}")), &[]))
        .await;
    let modal = rig.fake.lock().modals.last().cloned().expect("a modal");
    assert_eq!(
        modal.custom_id,
        account_ui::custom_id(&format!("code:{id}"))
    );
    assert_eq!(
        (modal.inputs[0].min_length, modal.inputs[0].max_length),
        (4, 400)
    );
    router
        .click(click(&modal.custom_id, &[" good-code "]))
        .await;
    assert_eq!(rig.login.lock().unwrap().codes, ["good-code"]);
    let sent = texts(&rig);
    assert_eq!(sent[3], account_ui::checking_code_text());
    assert_eq!(
        sent[4],
        account_ui::proving_text(&rig.commands.accounts, &rig.d2),
        "the login is proven with a haiku/low ping before it is reported as done"
    );
    assert_eq!(
        sent[5],
        format!(
            "✅ login ใหม่ `b@y.com - claude-2` สำเร็จ — ตั้งเป็น default ของ thread ใหม่ไหม?{}",
            account_ui::probe_ok_suffix()
        )
    );
    let offer = serde_json::to_string(&rig.fake.lock().sent[5].1.components).unwrap();
    assert!(
        offer.contains("saengharness:claude_account:set_default:2"),
        "{offer}"
    );
    assert!(
        edit_texts(&rig).contains(&account_ui::card_done_text(&acc, &rig.d2)),
        "{:?}",
        edit_texts(&rig)
    );
    router.click(click(&modal.custom_id, &["good-code"])).await;
    assert_eq!(
        texts(&rig).last().map(String::as_str),
        Some(account_ui::expired_flow_text()),
        "a finished flow is gone"
    );
}

#[tokio::test]
async fn login_command_posts_the_pick_card_then_that_accounts_offer() {
    let rig = rig();
    assert_eq!(
        say(&rig, MAIN, "!login").await,
        [account_ui::relogin_pick_text()],
        "no arg = the panel's own account pick"
    );
    let pick = serde_json::to_string(&rig.fake.lock().sent.last().unwrap().1.components).unwrap();
    assert!(
        pick.contains("saengharness:claude_account:relogin"),
        "{pick}"
    );
    assert_eq!(
        say(&rig, MAIN, "!login b@y.com").await,
        [account_ui::login_offer_text(
            &rig.commands.accounts,
            &rig.d2
        )],
        "an account arg = that account's card"
    );
    let card = serde_json::to_string(&rig.fake.lock().sent.last().unwrap().1.components).unwrap();
    assert!(
        card.contains("saengharness:claude_account:relogin:2"),
        "the 🔑 carries the account's 1-based index: {card}"
    );
    assert!(
        say(&rig, MAIN, "!login nobody@x.com").await[0].starts_with("❌ ไม่รู้จัก account"),
        "an unknown account is refused"
    );
}

/// The 🔑 on a `!login` card is the panel's own `relogin` verb with the account's index in the
/// id (a button has no select value): the click starts that account's login.
#[tokio::test]
async fn login_cards_key_button_starts_that_accounts_login() {
    let rig = rig();
    let router = router(&rig);
    router
        .click(click(&account_ui::custom_id("relogin:2"), &[]))
        .await;
    assert_eq!(
        texts(&rig),
        [
            account_ui::preparing_text(&rig.d2, false),
            account_ui::login_card_text(&rig.commands.accounts, &rig.d2, LOGIN_URL, false),
        ]
    );
    assert_eq!(rig.login.lock().unwrap().spawns, 1);
}

/// 🔄 = logged in without a code for the CLI: a ping decides, and a ping that answers ends the
/// flow exactly like a good code. A ping that fails leaves the card up for another try.
#[tokio::test]
async fn account_login_check_button_proves_without_a_code() {
    let rig = rig();
    let router = router(&rig);
    router
        .click(click(&account_ui::custom_id("relogin"), &["2"]))
        .await;
    let id = flow_id(&rig);
    let check = account_ui::custom_id(&format!("check:{id}"));
    *rig.probe.lock().unwrap() = (false, "Error: no token yet".to_string());
    router.click(click(&check, &[])).await;
    let last = texts(&rig).pop().unwrap();
    assert!(
        last.starts_with("⌛ `b@y.com - claude-2` ยัง login ไม่เสร็จ"),
        "{last}"
    );
    assert!(last.contains("no token yet"), "{last}");
    assert_eq!(
        rig.login.lock().unwrap().killed,
        0,
        "the flow keeps waiting"
    );

    *rig.probe.lock().unwrap() = (true, String::new());
    router.click(click(&check, &[])).await;
    let sent = texts(&rig);
    assert_eq!(
        sent[sent.len() - 1],
        format!(
            "✅ login ใหม่ `b@y.com - claude-2` สำเร็จ — ตั้งเป็น default ของ thread ใหม่ไหม?{}",
            account_ui::probe_ok_suffix()
        )
    );
    assert_eq!(
        rig.login.lock().unwrap().killed,
        1,
        "the waiting CLI is settled"
    );
}

/// A ping that does not answer still leaves the login registered (the token is on disk) but the
/// reply says it is unproven, with the CLI's own tail.
#[tokio::test]
async fn account_login_reports_a_failed_probe_and_still_registers() {
    let rig = rig();
    let router = router(&rig);
    *rig.probe.lock().unwrap() = (false, "API Error: 429 rate limited".to_string());
    router
        .click(click(&account_ui::custom_id("relogin"), &["2"]))
        .await;
    let code = account_ui::custom_id(&format!("code:{}", flow_id(&rig)));
    router.click(click(&code, &["good-code"])).await;
    let last = texts(&rig).pop().unwrap();
    assert!(last.starts_with("✅ login ใหม่"), "{last}");
    assert!(last.contains("ping `haiku`/`low` ไม่ตอบ"), "{last}");
    assert!(last.contains("429 rate limited"), "{last}");
}

#[tokio::test]
async fn account_login_wrong_code_keeps_the_card_for_another_paste() {
    let rig = rig();
    let router = router(&rig);
    router
        .click(click(&account_ui::custom_id("relogin"), &["2"]))
        .await;
    let code = account_ui::custom_id(&format!("code:{}", flow_id(&rig)));
    router.click(click(&code, &["bad-code"])).await;
    assert_eq!(
        texts(&rig).last().map(String::as_str),
        Some(account_ui::invalid_code_text())
    );
    router.click(click(&code, &["good-code"])).await;
    assert!(
        texts(&rig).last().unwrap().starts_with("✅ login ใหม่"),
        "{:?}",
        texts(&rig)
    );
    assert_eq!(rig.login.lock().unwrap().spawns, 1);
}

#[tokio::test]
async fn account_login_cancel_kills_the_cli_and_a_late_code_is_expired() {
    let rig = rig();
    let router = router(&rig);
    router
        .click(click(&account_ui::custom_id("relogin"), &["2"]))
        .await;
    let id = flow_id(&rig);
    router
        .click(click(&account_ui::custom_id(&format!("cancel:{id}")), &[]))
        .await;
    assert_eq!(
        edit_texts(&rig).last().map(String::as_str),
        Some(account_ui::cancelled_text())
    );
    assert_eq!(rig.login.lock().unwrap().killed, 1);
    router
        .click(click(
            &account_ui::custom_id(&format!("code:{id}")),
            &["good"],
        ))
        .await;
    assert_eq!(
        texts(&rig).last().map(String::as_str),
        Some(account_ui::expired_flow_text())
    );
}

#[tokio::test]
async fn account_login_running_for_the_dir_reuses_the_url() {
    let rig = rig();
    let router = router(&rig);
    for _ in 0..2 {
        router
            .click(click(&account_ui::custom_id("relogin"), &["2"]))
            .await;
    }
    assert_eq!(
        texts(&rig).last(),
        Some(&account_ui::running_text(
            &rig.commands.accounts,
            &rig.d2,
            LOGIN_URL
        ))
    );
    assert_eq!(rig.login.lock().unwrap().spawns, 1);
}

#[tokio::test]
async fn account_add_prepares_a_new_dir_and_registers_it_on_success() {
    let rig = rig();
    let acc = rig.commands.accounts.clone();
    let new = s(&acc.next_new_dir());
    let router = router(&rig);
    router
        .click(click(&account_ui::custom_id("add"), &[]))
        .await;
    assert_eq!(texts(&rig)[0], account_ui::preparing_text(&new, true));
    assert!(Path::new(&new).is_dir(), "setup made the dir");
    let code = account_ui::custom_id(&format!("code:{}", flow_id(&rig)));
    router.click(click(&code, &["good-code"])).await;
    assert!(
        acc.account_dirs().contains(&new),
        "{:?}",
        acc.account_dirs()
    );
    assert!(
        texts(&rig).last().unwrap().starts_with("✅ เพิ่ม"),
        "{:?}",
        texts(&rig)
    );
}

#[tokio::test]
async fn account_login_without_a_url_cancels_and_shows_the_output() {
    let rig = rig();
    rig.login.lock().unwrap().no_url = true;
    router(&rig)
        .click(click(&account_ui::custom_id("relogin"), &["2"]))
        .await;
    assert_eq!(
        texts(&rig).last().map(String::as_str),
        Some(account_ui::no_url_text("Error: something went wrong\n").as_str())
    );
}

#[tokio::test]
async fn account_login_card_expires_after_the_timeout() {
    let rig = rig();
    let router = router(&rig).with_login_timeout(std::time::Duration::from_millis(50));
    router
        .click(click(&account_ui::custom_id("relogin"), &["2"]))
        .await;
    let id = flow_id(&rig);
    for _ in 0..100 {
        if rig.login.lock().unwrap().killed > 0 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert_eq!(rig.login.lock().unwrap().killed, 1);
    assert_eq!(
        edit_texts(&rig).last().map(String::as_str),
        Some(account_ui::card_expired_text())
    );
    router
        .click(click(&account_ui::custom_id(&format!("paste:{id}")), &[]))
        .await;
    assert!(
        rig.fake.lock().modals.is_empty(),
        "an expired card opens no modal"
    );
    assert_eq!(
        texts(&rig).last().map(String::as_str),
        Some(account_ui::expired_flow_text())
    );
}

/// The ✅ offer goes through the guard; the reply reads the resolver after the write.
#[tokio::test]
async fn account_set_default_after_login_applies_through_the_guard() {
    let rig = rig();
    let acc = rig.commands.accounts.clone();
    router(&rig)
        .click(click(&account_ui::custom_id("set_default:2"), &[]))
        .await;
    assert_eq!(acc.effective_dir(), rig.d2);
    assert_eq!(
        edit_texts(&rig).last().cloned(),
        Some(format!("✅ {}", acc.new_thread_account_text()))
    );
}

#[allow(dead_code)]
fn unused(_: Component) {}

// ── pre-open ping ───────────────────────────────────────────────────

#[tokio::test]
async fn a_failed_pre_open_ping_opens_no_thread_and_says_why() {
    let rig = rig();
    *rig.jobs.ping.lock().unwrap() = "❌ claude CLI not found".into();
    let (dispatcher, mut jobs) = dispatcher(&rig);
    dispatcher.handle(upload(1, MAIN, "hello")).await;
    assert_eq!(
        *rig.jobs.pings.lock().unwrap(),
        [("claude".to_owned(), MAIN)]
    );
    assert!(rig.fake.lock().opened_threads.is_empty());
    assert!(jobs.try_recv().is_err(), "no job without a thread");
    assert_eq!(
        rig.fake.lock().sent_contents(),
        [format!(
            "❌ ไม่ได้สร้าง thread ใหม่ เพราะเชื่อมต่อ `{}` ไม่สำเร็จ:
❌ claude CLI not found",
            rig.jobs.display_name("claude")
        )]
    );
}

#[tokio::test]
async fn a_good_pre_open_ping_opens_the_thread() {
    let rig = rig();
    *rig.jobs.ping.lock().unwrap() = "pong".into();
    let (dispatcher, mut jobs) = dispatcher(&rig);
    dispatcher.handle(upload(1, MAIN, "hello")).await;
    assert_eq!(rig.jobs.pings.lock().unwrap().len(), 1);
    assert_eq!(rig.fake.lock().opened_threads.len(), 1);
    assert!(jobs.try_recv().unwrap().new_thread);
}

/// Design ge-login-assist D3: a new thread on the ge_web provider runs the GE check first; with
/// no ge_web state installed (route off) it refuses with the `Off` text, no ping, no thread.
#[tokio::test]
async fn dispatch_refuses_a_ge_web_thread_when_ge_web_is_off() {
    let rig = rig();
    *rig.jobs.ping.lock().unwrap() = "pong".into();
    *rig.jobs.ge_web.lock().unwrap() = true;
    let (dispatcher, mut jobs) = dispatcher(&rig);
    dispatcher.handle(upload(1, MAIN, "hello")).await;
    assert!(
        rig.jobs.pings.lock().unwrap().is_empty(),
        "no ping after a refusal"
    );
    assert!(rig.fake.lock().opened_threads.is_empty());
    assert!(jobs.try_recv().is_err(), "no job without a thread");
    let sent = rig.fake.lock().sent_contents();
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert!(sent[0].starts_with("❌"), "{}", sent[0]);
    assert!(
        sent[0].contains("[saengharness] ge_web = true"),
        "{}",
        sent[0]
    );
    assert!(sent[0].contains("[ge_web] provider_name"), "{}", sent[0]);
}

#[tokio::test]
async fn a_message_in_a_thread_is_not_pinged() {
    let rig = rig();
    let (dispatcher, mut jobs) = dispatcher(&rig);
    dispatcher.handle(incoming(1, THREAD, "hello")).await;
    assert!(rig.jobs.pings.lock().unwrap().is_empty());
    assert!(!jobs.try_recv().unwrap().new_thread);
}

// ── peak gate ───────────────────────────────────────────────────────

/// Monday 09:00 ICT, the peak gate's clock here.
fn monday_9() -> chrono::DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 10, 19, 2, 0, 0).unwrap()
}

/// A rig whose one harness profile `a` runs provider `p` with `peak` (`""` = no peak key).
fn peak_rig(peak: &str) -> Rig {
    let rig = rig_with(0, &["a"]);
    std::fs::write(
        peak_config(&rig),
        format!(
            "[provider_p]
base_url = \"http://h\"
{peak}
[profile_a]
provider = \"p\"
model = \"m-a\"
"
        ),
    )
    .unwrap();
    *rig.jobs.backend.lock().unwrap() = "anvil".into();
    rig
}

fn peak_config(rig: &Rig) -> std::path::PathBuf {
    rig._models_tmp.path().join("config.toml")
}

/// [`peak_rig`]'s provider as the gate reads it.
fn peak_provider(rig: &Rig) -> common::config::profiles::Provider {
    common::config::profiles::read(&peak_config(rig))
        .unwrap()
        .providers
        .remove(0)
}

const WEEKDAYS_9_TO_10: &str = "peak = \"09:00-10:00\"";

/// A dispatcher whose peak gate always sees [`monday_9`].
fn peak_dispatcher(rig: &Rig, timeout_ms: u64) -> (Arc<Dispatcher>, UnboundedReceiver<Job>) {
    let (dispatcher, jobs) = dispatcher(rig);
    let gate = PeakGate::new(
        true,
        Arc::new(monday_9),
        std::time::Duration::from_millis(timeout_ms),
    );
    (Arc::new(dispatcher.with_peak(Arc::new(gate))), jobs)
}

fn ask(rig: &Rig, timeout_ms: u64) -> String {
    peak::ask_text(
        &peak_provider(rig),
        monday_9(),
        std::time::Duration::from_millis(timeout_ms),
    )
}

fn cancel(rig: &Rig) -> String {
    peak::cancel_text(&peak_provider(rig), monday_9())
}

/// Sends `content` in `channel` in the background and waits for the gate's question.
async fn ask_at_peak(rig: &Rig, d: &Arc<Dispatcher>, channel: u64) -> tokio::task::JoinHandle<()> {
    let before = rig.fake.lock().sent.len();
    let d = d.clone();
    // Owner 2026-11-11 (gate C): plain chat in the main channel opens nothing, so the peak flow
    // rides an upload — same caption, same job, same gate.
    let ask = upload(1, channel, "hello");
    let task = tokio::spawn(async move { d.handle(ask).await });
    while rig.fake.lock().sent.len() == before {
        tokio::task::yield_now().await;
    }
    task
}

#[tokio::test]
async fn peak_ok_lets_a_harness_message_open_its_thread() {
    let rig = peak_rig(WEEKDAYS_9_TO_10);
    *rig.jobs.ping.lock().unwrap() = "pong".into();
    let (d, mut jobs) = peak_dispatcher(&rig, 5_000);
    let first = ask_at_peak(&rig, &d, MAIN).await;
    assert!(
        rig.jobs.pings.lock().unwrap().is_empty(),
        "asked before the ping"
    );
    d.handle(incoming(2, MAIN, "!ok")).await;
    first.await.unwrap();
    assert_eq!(rig.fake.lock().sent_contents(), [ask(&rig, 5_000)]);
    assert_eq!(rig.jobs.pings.lock().unwrap().len(), 1);
    let job = jobs.try_recv().unwrap();
    assert!(job.new_thread);
    assert_eq!(job.prompt, "hello");
    assert!(jobs.try_recv().is_err(), "`!ok` is no job");
}

#[tokio::test]
async fn peak_other_reply_cancels_before_anything_reaches_the_backend() {
    let rig = peak_rig(WEEKDAYS_9_TO_10);
    let (d, mut jobs) = peak_dispatcher(&rig, 5_000);
    let first = ask_at_peak(&rig, &d, MAIN).await;
    d.handle(incoming(2, MAIN, "no")).await;
    first.await.unwrap();
    assert_eq!(
        rig.fake.lock().sent_contents(),
        [ask(&rig, 5_000), cancel(&rig)]
    );
    assert!(rig.jobs.pings.lock().unwrap().is_empty());
    assert!(rig.fake.lock().opened_threads.is_empty());
    assert!(jobs.try_recv().is_err());
}

#[tokio::test]
async fn peak_silence_cancels_a_thread_message() {
    let rig = peak_rig(WEEKDAYS_9_TO_10);
    let (d, mut jobs) = peak_dispatcher(&rig, 20);
    d.handle(incoming(1, THREAD, "hello")).await;
    assert_eq!(
        rig.fake.lock().sent_contents(),
        [ask(&rig, 20), cancel(&rig)]
    );
    assert!(jobs.try_recv().is_err());
}

#[tokio::test]
async fn peak_ok_in_a_thread_queues_the_job_there() {
    let rig = peak_rig(WEEKDAYS_9_TO_10);
    let (d, mut jobs) = peak_dispatcher(&rig, 5_000);
    let first = ask_at_peak(&rig, &d, THREAD).await;
    d.handle(incoming(2, THREAD, "!ok")).await;
    first.await.unwrap();
    let job = jobs.try_recv().unwrap();
    assert_eq!((job.channel.get(), job.new_thread), (THREAD, false));
}

/// M10.7: the provider's own windows decide; one without a peak key never asks.
#[tokio::test]
async fn peak_never_asks_for_a_provider_without_peak_hours() {
    for peak in [
        "",
        "peak = \"10:00-11:00\"",
        "peak_mon = \"\"
peak = \"09:00-10:00\"",
    ] {
        let rig = peak_rig(peak);
        let (d, mut jobs) = peak_dispatcher(&rig, 5_000);
        d.handle(incoming(1, THREAD, "hello")).await;
        assert!(rig.fake.lock().sent_contents().is_empty(), "{peak}");
        assert!(jobs.try_recv().is_ok(), "{peak}");
    }
}

#[tokio::test]
async fn peak_never_asks_a_claude_thread() {
    let rig = peak_rig(WEEKDAYS_9_TO_10);
    *rig.jobs.backend.lock().unwrap() = "claude".into();
    let (d, mut jobs) = peak_dispatcher(&rig, 5_000);
    d.handle(incoming(1, THREAD, "hello")).await;
    assert!(rig.fake.lock().sent_contents().is_empty());
    assert!(jobs.try_recv().is_ok());
}

// ── !backend ────────────────────────────────────────────────────────

/// `_switch_backend_locked`: the main channel switches silently (the dashboard shows it).
/// The old `GEMINI` name switches to `agy` (Gemini, back over ACP 2026-12-05).
#[tokio::test]
async fn backend_command_switches_the_main_channel_without_a_reply() {
    let rig = rig();
    assert!(say(&rig, MAIN, "!backend anvil").await.is_empty());
    assert_eq!(rig.jobs.backend(MAIN), "anvil");
    assert!(say(&rig, MAIN, "!backend GEMINI").await.is_empty());
    assert_eq!(rig.jobs.backend(MAIN), "agy");
}

#[tokio::test]
async fn backend_command_refuses_in_a_thread_and_names_the_current_one() {
    let rig = rig();
    assert_eq!(
        say(&rig, THREAD, "!backend claude").await,
        ["ℹ️ Thread นี้ผูกกับ `claude-name` ไว้แล้ว คำสั่งเปลี่ยน backend มีผลเฉพาะช่องหลัก ไม่มีผลใน thread"]
    );
    assert_eq!(rig.jobs.backend(THREAD), "claude");
}

#[tokio::test]
async fn backend_command_answers_the_same_backend_and_a_bad_name() {
    let rig = rig();
    assert_eq!(
        say(&rig, MAIN, "!backend claude").await,
        ["ℹ️ ช่องนี้ใช้ `claude-name` อยู่แล้ว"]
    );
    let usage = say(&rig, MAIN, "!backend nope").await;
    assert_eq!(usage.len(), 1);
    assert!(
        usage[0].starts_with("ใช้: `!backend anvil` (Recommend), `!backend claude`"),
        "{}",
        usage[0]
    );
    assert!(usage[0].ends_with("(ตอนนี้ใช้ `claude-name`)"), "{}", usage[0]);
    assert_eq!(say(&rig, MAIN, "!backend").await.len(), 1);
}

// ── !<key> backend shorthand (`_switch_backend`) ──

/// `!<key>` backend shorthand: the live keys switch; a retired `!gemini` answers nothing (`agy`
/// is in no list any more, 2026-12-02).
#[tokio::test]
async fn backend_shorthand_switches_the_main_channel_without_a_reply() {
    let rig = rig();
    assert!(say(&rig, MAIN, "!anvil").await.is_empty());
    assert_eq!(rig.jobs.backend(MAIN), "anvil");
    assert!(say(&rig, MAIN, "!CLAUDE").await.is_empty());
    assert_eq!(rig.jobs.backend(MAIN), "claude");
    assert!(say(&rig, MAIN, "!HARNESS").await.is_empty());
    assert_eq!(rig.jobs.backend(MAIN), "anvil");
}
#[tokio::test]
async fn backend_shorthand_typo_fuzzy_matches_the_backend() {
    let rig = rig();
    assert!(say(&rig, MAIN, "!anvl").await.is_empty());
    assert_eq!(rig.jobs.backend(MAIN), "anvil");
    assert_eq!(
        say(&rig, MAIN, "!anvli").await,
        ["ℹ️ ช่องนี้ใช้ `anvil-name` อยู่แล้ว"]
    );
}

#[tokio::test]
async fn backend_shorthand_in_a_thread_keeps_the_thread_backend() {
    let rig = rig();
    assert_eq!(
        say(&rig, THREAD, "!anvil").await,
        ["ℹ️ Thread นี้ผูกกับ `claude-name` ไว้แล้ว คำสั่งเปลี่ยน backend มีผลเฉพาะช่องหลัก ไม่มีผลใน thread"]
    );
    assert_eq!(rig.jobs.backend(THREAD), "claude");
}

// ── !skill ──────────────────────────────────────────────────────────

#[tokio::test]
async fn skills_command_is_routed_and_a_failed_prime_pins_nothing() {
    let r = rig();
    let list = say(&r, THREAD, "!skills").await.join("\n");
    assert!(list.contains("**Skills ที่มี:**\n• `cavecrew`"), "{list}");
    // FakeJobs has no backend turn: the prime fails, nothing is pinned.
    let reply = say(&r, THREAD, "!skill on scrutinize").await;
    assert!(
        reply
            .last()
            .unwrap()
            .starts_with("❌ เปิด skill `scrutinize` ไม่สำเร็จ"),
        "{reply:?}"
    );
    let skills = r.commands.skills.as_ref().unwrap();
    assert!(skills.active(THREAD).is_empty());
}

/// The `!skill on` flow through the dispatcher's host: the priming turn goes to the thread's
/// session, the pending notice (naming the resolved backend) is sent then deleted, and the
/// pin lands only after the turn answered.
#[tokio::test]
async fn skill_on_primes_the_thread_deletes_the_pending_notice_and_pins() {
    let r = rig();
    *r.jobs.side_answer.lock().unwrap() = "ok, active".into();
    let reply = say(&r, THREAD, "!skill on scrutinize").await;
    assert_eq!(reply.len(), 2, "{reply:?}");
    assert!(reply[0].contains("`claude-name`"), "{reply:?}");
    assert_eq!(
        reply[1],
        "✅ เปิด skill `scrutinize` (ค้างไว้ทั้งเธรด)".to_owned()
    );
    let prompts = r.jobs.side_prompts.lock().unwrap().clone();
    assert_eq!(prompts.len(), 1, "{prompts:?}");
    assert_eq!(prompts[0].0, THREAD);
    assert!(prompts[0].1.contains("scrutinize"), "{prompts:?}");
    // The pending notice was the first message sent: its id is the one deleted.
    assert_eq!(r.fake.lock().deletes, [1001]);
    let skills = r.commands.skills.as_ref().unwrap();
    assert_eq!(skills.active(THREAD), ["scrutinize"]);
}

/// A failed Discord delete of the pending notice is only logged: the pin still lands.
/// A failed send of the notice is only logged too (`say` answers `None`: nothing to delete).
#[tokio::test]
async fn skill_host_survives_a_failed_delete_and_a_failed_send() {
    let r = rig();
    *r.jobs.side_answer.lock().unwrap() = "ok".into();
    r.fake.lock().delete_fail = Some(transport("gone"));
    let reply = say(&r, THREAD, "!skill on scrutinize").await;
    assert_eq!(reply.len(), 2, "{reply:?}");
    assert_eq!(r.fake.lock().delete_attempts, 1);
    let skills = r.commands.skills.as_ref().unwrap();
    assert_eq!(skills.active(THREAD), ["scrutinize"]);

    let r = rig();
    *r.jobs.side_answer.lock().unwrap() = "ok".into();
    r.fake.lock().send_fail_after = Some((0, http(500)));
    assert!(say(&r, THREAD, "!skill on scrutinize").await.is_empty());
    let state = r.fake.lock();
    assert!(state.sent.is_empty());
    assert_eq!(state.delete_attempts, 0, "no notice id, nothing to delete");
    drop(state);
    let skills = r.commands.skills.as_ref().unwrap();
    assert_eq!(
        skills.active(THREAD),
        ["scrutinize"],
        "the pin is not tied to the reply"
    );
}

/// The one-shot `!skill <name> <args>` queues a normal job for the asking message.
#[tokio::test]
async fn skill_one_shot_queues_a_job_for_the_asking_message() {
    let r = rig();
    let (dispatcher, mut jobs) = dispatcher(&r);
    dispatcher
        .handle(incoming(77, THREAD, "!skill scrutinize check the diff"))
        .await;
    let job = jobs.try_recv().expect("a job is queued");
    assert_eq!(job.channel, Id::new(THREAD));
    assert!(job.prompt.contains("check the diff"), "{}", job.prompt);
    let asked = job.message.expect("tied to the asking message");
    assert_eq!((asked.channel.get(), asked.message.get()), (THREAD, 77));
    assert!(!job.new_thread && job.repo.is_none() && job.backend.is_none());
    assert!(r.fake.lock().sent.is_empty(), "a one-shot says nothing");
}

/// A closed job queue only logs; the one-shot does not panic.
#[tokio::test]
async fn skill_one_shot_with_a_closed_queue_is_dropped() {
    let r = rig();
    let (dispatcher, jobs) = dispatcher(&r);
    drop(jobs);
    dispatcher
        .handle(incoming(78, THREAD, "!skill scrutinize"))
        .await;
    assert!(r.fake.lock().sent.is_empty());
}

struct Teaches(Mutex<Vec<String>>);

impl bot::learning::Teacher for Teaches {
    fn teach(&self, backend: &str, _prompt: &str, _fresh: bool) -> String {
        self.0.lock().unwrap().push(backend.to_owned());
        "---\nname: parser-guard\ndescription: guard the parser\n---\nUse when parsing.".into()
    }
}

/// `!learn <topic>` through the dispatcher: the host's backend teaches, the draft is written
/// and the owner is told in the thread; `!learn` with no learning wired falls through.
#[tokio::test]
async fn learn_command_runs_on_the_thread_backend_and_replies() {
    use memory::experience::{Limits, Turn, record_experience};
    let r = rig();
    assert!(
        say(&r, THREAD, "!learn parser").await.is_empty(),
        "no learning wired: the command falls through"
    );
    let skills_dir = r._tmp.path().join("learn-skills");
    let mut conn = common::store::open(
        &r._tmp.path().join("learn.db"),
        &[memory::MIGRATIONS, bot::MIGRATIONS],
    )
    .unwrap();
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs_f64();
    let turn = Turn {
        job_id: "j1".into(),
        channel: THREAD as i64,
        backend: "claude".into(),
        prompt: "fix the parser".into(),
        result: "parser fixed".into(),
        status: "done".into(),
        ..Turn::default()
    };
    record_experience(&mut conn, &turn, ts, &Limits::default()).unwrap();
    let teacher = Arc::new(Teaches(Mutex::new(Vec::new())));
    let learning = Arc::new(bot::learning::Learning::new(
        skills_dir.clone(),
        conn,
        teacher.clone(),
    ));
    r.commands.skills.as_ref().unwrap().set_learning(learning);
    *r.jobs.backend.lock().unwrap() = "anvil".into();
    let reply = say(&r, THREAD, "!learn parser").await;
    assert_eq!(*teacher.0.lock().unwrap(), ["anvil"]);
    assert_eq!(reply.len(), 2, "{reply:?}");
    assert!(reply[1].contains("`parser-guard`"), "{reply:?}");
    assert!(skills_dir.join("parser-guard").join("SKILL.md").exists());
}

fn components_json(components: &[Component]) -> String {
    serde_json::to_string(components).unwrap()
}

// ── !tool ───────────────────────────────────────────────────────────

fn tool_options(components: &[Component]) -> Vec<SelectMenuOption> {
    let Component::Container(c) = &components[0] else {
        panic!("{components:?}")
    };
    c.components
        .iter()
        .find_map(|c| match c {
            Component::ActionRow(row) => match &row.components[0] {
                Component::SelectMenu(s) => s.options.clone(),
                _ => None,
            },
            _ => None,
        })
        .expect("select")
}

/// Owner 2026-11-06: `!tool` is Anvil only; `!tool on` posts one 🧭 Browser Tool option.
#[tokio::test]
async fn tool_refuses_off_anvil_and_posts_the_card_on_it() {
    let rig = rig();
    let refused = say(&rig, THREAD, "!tool on").await;
    assert_eq!(refused.len(), 1);
    assert!(refused[0].contains("Anvil เท่านั้น"), "{refused:?}");
    *rig.jobs.backend.lock().unwrap() = "anvil".into();
    assert!(say(&rig, THREAD, "!tool").await[0].contains("!tool on"));
    say(&rig, THREAD, "!tool on").await;
    let sent = rig.fake.lock().sent.last().unwrap().1.clone();
    let options = tool_options(&sent.components);
    let picked: Vec<(&str, &str)> = options
        .iter()
        .map(|o| (o.label.as_str(), o.value.as_str()))
        .collect();
    assert_eq!(
        picked,
        [
            ("🧭 Browser Tool", "browser"),
            ("🎮 Roblox Studio", "roblox")
        ]
    );
    assert!(options.iter().all(|o| !o.default));
}

/// One resolver (`get_tools`): the select's `default=` after a click, the `!tool on` card and
/// the `!tool off` reply agree; off empties what the next turn gets.
#[tokio::test]
async fn tool_click_and_off_read_the_same_resolver() {
    let rig = rig();
    *rig.jobs.backend.lock().unwrap() = "anvil".into();
    let id = format!("saengharness:tool:pick:{THREAD}");
    router(&rig).click(click(&id, &["roblox", "bogus"])).await;
    assert_eq!(rig.commands.sessions.get_tools(THREAD), ["roblox"]);
    let edited = rig.fake.lock().edits.last().expect("card edit").1.clone();
    let edited = edited.components.unwrap();
    assert_eq!(
        select_default(&tool_options(&edited)).as_deref(),
        Some("roblox")
    );
    assert!(components_json(&edited).contains("เปิดอยู่: 🎮 Roblox Studio"));
    say(&rig, THREAD, "!tool on").await;
    let posted = rig.fake.lock().sent.last().unwrap().1.components.clone();
    assert_eq!(posted, edited, "the posted card reads the same resolver");
    let off = say(&rig, THREAD, "!tool off").await;
    assert!(off[0].contains("ยังไม่ได้เปิด tool เสริม"), "{off:?}");
    assert!(rig.commands.sessions.get_tools(THREAD).is_empty());
}

// ── !eval ───────────────────────────────────────────────────────────

fn eval_of(rig: &Rig) -> Arc<EvalUi> {
    rig.commands.eval.clone().expect("eval wired")
}

#[tokio::test]
async fn eval_its_alias_and_the_fuzzy_shorthand_post_the_card_from_the_resolver() {
    let rig = rig();
    for text in ["!eval", "!evaluate", "!eva", "!EVAL status"] {
        say(&rig, THREAD, text).await;
        let card = eval_of(&rig).card(THREAD);
        let state = rig.fake.lock();
        let (channel, sent) = state
            .sent
            .last()
            .unwrap_or_else(|| panic!("{text}: no card"));
        assert_eq!(*channel, THREAD, "{text}");
        assert_eq!(sent.embeds, card.embeds, "{text}");
        assert_eq!(sent.components, card.components, "{text}");
    }
}

#[tokio::test]
async fn eval_subcommand_writes_the_store_and_replies() {
    let rig = rig();
    let replies = say(&rig, THREAD, "!eval target claude").await;
    assert_eq!(eval_of(&rig).store().get_state(THREAD).target, "claude");
    assert_eq!(replies.len(), 1, "{replies:?}");
    assert!(replies[0].contains("claude"), "{replies:?}");
}

#[tokio::test]
async fn eval_click_reaches_the_ui_and_repaints_from_the_resolver() {
    let rig = rig();
    let before = eval_of(&rig).store().get_state(THREAD).local_ctx;
    router(&rig)
        .click(click("saengharness:eval:local_ctx", &[]))
        .await;
    let ui = eval_of(&rig);
    assert_ne!(ui.store().get_state(THREAD).local_ctx, before);
    let state = rig.fake.lock();
    let (msg_id, edit) = state.edits.last().expect("card repainted");
    assert_eq!(*msg_id, 500);
    assert_eq!(edit.embeds.as_ref(), Some(&ui.card(THREAD).embeds));
}

// ── !goal ───────────────────────────────────────────────────────────

fn goal_key(rig: &Rig) -> String {
    let repo = rig._tmp.path().join("repo");
    bot::memory_ui::project_of(Some(&repo.to_string_lossy())).expect("a repo key")
}

fn bind_repo(rig: &Rig) {
    let repo = rig._tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    *rig.jobs.repo.lock().unwrap() = Some(repo.to_string_lossy().into_owned());
}

#[tokio::test]
async fn goal_set_shows_the_proposal_posts_the_card_and_clear_archives() {
    let rig = rig();
    bind_repo(&rig);
    let key = goal_key(&rig);

    let replies = say(&rig, THREAD, "!goal set Ship the card").await;
    let reply = replies.join("\n");
    assert!(reply.contains("🟡 เสนอ goal แล้ว"), "{reply}");
    // One line (owner 2026-11-18): the card carries the goal, the reply only says what changed.
    assert!(!reply.contains("Objective:"), "{reply}");
    let goal = rig.goals.get(&key).expect("goal proposed");
    assert!(matches!(goal.status, bot::goal::Status::Proposed));
    // The confirm card went out, not just text.
    let carded =
        rig.fake.lock().sent.iter().any(|(_, m)| {
            m.embeds.first().and_then(|e| e.title.as_deref()) == Some("🎯 Repo goal")
        });
    assert!(carded, "goal card posted");

    // `!goal` renders exactly the resolver render, no second card with buttons.
    let before = rig.fake.lock().sent.len();
    let replies = say(&rig, THREAD, "!goal").await;
    let goal = rig.goals.get(&key).unwrap();
    assert_eq!(replies.join("\n"), bot::goal_ui::reply_text(&goal));
    let after = rig.fake.lock().sent[before..]
        .iter()
        .filter(|(_, m)| m.v2)
        .count();
    assert_eq!(after, 0, "show sends text only: {}", after);

    let replies = say(&rig, THREAD, "!goal clear").await;
    assert!(replies.join("\n").contains("ทิ้ง goal แล้ว"), "{replies:?}");
    assert!(rig.goals.get(&key).is_none(), "goal archived");
    let replies = say(&rig, THREAD, "!goal clear").await;
    assert!(replies.join("\n").contains("ยังไม่มี goal"), "{replies:?}");
}

#[tokio::test]
async fn goal_go_starts_the_loop_and_goal_stop_ends_it() {
    let rig = rig();
    bind_repo(&rig);
    *rig.jobs.watched.lock().unwrap() = Some(Vec::new());
    let key = goal_key(&rig);
    // No goal yet: a hint, not a panic.
    let replies = say(&rig, THREAD, "!goal go").await;
    assert!(replies.join("\n").contains("ไม่มี goal"), "{replies:?}");
    say(&rig, THREAD, "!goal set Ship the card").await;
    // No acceptance item: nothing to verify, so `go` says how to add one (owner 2026-11-14).
    let replies = say(&rig, THREAD, "!goal go").await;
    assert!(replies.join("\n").contains("!goal add"), "{replies:?}");
    assert!(!rig.goals.get(&key).unwrap().loop_on);
    let replies = say(&rig, THREAD, "!goal add the card posts").await;
    assert!(replies.join("\n").contains("the card posts"), "{replies:?}");
    assert_eq!(rig.goals.get(&key).unwrap().acceptance.len(), 1);
    let replies = say(&rig, THREAD, "!goal add").await;
    assert!(replies.join("\n").contains("เพิ่มไม่ได้"), "{replies:?}");
    let replies = say(&rig, THREAD, "!goal go").await;
    assert!(
        replies.join("\n").contains("เริ่ม loop ของ goal แล้ว"),
        "{replies:?}"
    );
    let goal = rig.goals.get(&key).expect("goal");
    assert_eq!(goal.status.as_str(), "active");
    assert!(goal.loop_on, "!goal go starts the loop");
    // The reply reads the resolver after the write: the same loop label the card renders.
    assert!(
        replies
            .join("\n")
            .contains(&bot::goal_ui::loop_label(&goal)),
        "{replies:?}"
    );
    // A failed turn's scheduled retry goes with the stop.
    let store = Arc::new(bot::lounge::Lounge::open(&rig._tmp.path().join("bot.db")).unwrap());
    *rig.jobs.wakeups.lock().unwrap() = Some(store.clone());
    store
        .create_retry(
            THREAD as i64,
            bot::goal::GOAL_LOOP_PROMPT,
            600,
            bot::lounge::now(),
        )
        .unwrap();
    let replies = say(&rig, THREAD, "!goal stop").await;
    assert!(replies.join("\n").contains("หยุด loop แล้ว"), "{replies:?}");
    assert!(!rig.goals.get(&key).unwrap().loop_on);
    // Owner 2026-11-19: this run's own cap and hours; a bad argument is refused, nothing starts.
    let replies = say(&rig, THREAD, "!goal go --cap many").await;
    assert!(replies.join("\n").contains("--cap many"), "{replies:?}");
    assert!(!rig.goals.get(&key).unwrap().loop_on);
    say(&rig, THREAD, "!goal go --cap 7 --hours 20").await;
    let goal = rig.goals.get(&key).expect("goal");
    assert!(goal.loop_on);
    assert_eq!(goal.loop_cap, 7);
    assert_eq!(goal.loop_until - goal.loop_started, 20 * 3600);
    say(&rig, THREAD, "!goal stop").await;
    assert!(
        store.live_wakeups(Some(THREAD as i64)).unwrap().is_empty(),
        "the retry is cancelled"
    );
    let replies = say(&rig, THREAD, "!goal stop").await;
    assert!(replies.join("\n").contains("loop ไม่ได้เปิดอยู่"), "{replies:?}");
}

#[tokio::test]
async fn goal_reply_and_card_agree_when_stored_and_resolved_status_differ() {
    let rig = rig();
    bind_repo(&rig);
    let key = goal_key(&rig);
    rig.goals
        .propose(&key, "Ship it", &["a".into()], "", None)
        .unwrap();
    rig.goals.activate(&key).unwrap();
    // Stored: status `active` with every item met (hand edit). Resolved: done.
    let conn = rusqlite::Connection::open(rig._tmp.path().join("goal.db")).unwrap();
    conn.execute("UPDATE goal_items SET met = 1 WHERE repo_key = ?1", [&key])
        .unwrap();

    let replies = say(&rig, THREAD, "!goal").await;
    let goal = rig.goals.get(&key).unwrap();
    let embed = bot::goal_ui::card_embed(Some(&goal));
    let status = embed
        .fields
        .iter()
        .find(|f| f.name == "สถานะ")
        .map(|f| f.value.clone())
        .unwrap();
    assert_eq!(status, "✅ เสร็จครบ");
    assert!(
        replies.join("\n").contains("✅ เสร็จครบ"),
        "reply: {:?}",
        replies
    );
}

#[tokio::test]
async fn goal_without_a_repo_refuses_and_bad_verbs_get_the_usage() {
    let rig = rig();
    let replies = say(&rig, THREAD, "!goal").await;
    assert!(replies.join("\n").contains("ผูก repo"), "{replies:?}");
    bind_repo(&rig);
    let replies = say(&rig, THREAD, "!goal whatever").await;
    assert!(replies.join("\n").contains("!goal set"), "{replies:?}");
    let replies = say(&rig, THREAD, "!goal set   ").await;
    assert!(replies.join("\n").contains("❌"), "{replies:?}");
    assert!(rig.goals.get(&goal_key(&rig)).is_none());
    // A malformed set names the problem and shows an example; nothing is stored (owner 2026-11-18).
    for bad in ["!goal set - tests pass\n- docs", "!goal set! - tests pass"] {
        let reply = say(&rig, THREAD, bad).await.join("\n");
        assert!(reply.contains("ไม่มีเป้าหมาย"), "{reply}");
        assert!(reply.contains("```\n!goal set "), "example: {reply}");
        assert!(rig.goals.get(&goal_key(&rig)).is_none(), "{bad}");
    }
}

// ── branches the other tests leave dark ─────────────────────────────

/// `!browser <task>`: refused off the harness, usage when empty, queued through
/// `start_watched` with the browser prefix; a consumer with no job side posts nothing.
#[tokio::test]
async fn browser_task_refuses_off_harness_and_queues_on_it() {
    let rig = rig();
    let refused = say(&rig, THREAD, "!browser open example.com").await;
    assert_eq!(refused, ["❌ `!browser` ใช้ได้เมื่อเธรดนี้วิ่งบน Anvil เท่านั้น"]);
    *rig.jobs.backend.lock().unwrap() = "anvil".into();
    assert_eq!(
        say(&rig, THREAD, "!browser").await,
        [
            "ใช้: `!browser <task>` · `!browser --lite <task>` · `!browser status` · `!browser install [moli]`"
        ]
    );
    // No job side: the job is dropped quietly.
    assert!(
        say(&rig, THREAD, "!browser open example.com")
            .await
            .is_empty()
    );
    *rig.jobs.watched.lock().unwrap() = Some(Vec::new());
    assert_eq!(
        say(&rig, THREAD, "!browser open example.com").await,
        ["🧭 ส่งงาน browser sub-agent แล้ว: open example.com"]
    );
    let watched = rig.jobs.watched.lock().unwrap().clone().unwrap();
    assert_eq!(
        watched,
        [format!(
            "{}open example.com",
            bot::dispatch::commands::BROWSER_PROMPT_PREFIX
        )]
    );
}

/// `!browser --lite <task>` queues the same turn with the lite note after the prefix; a bare
/// `--lite` is a usage reply; `--literal` is a task, not the flag.
#[tokio::test]
async fn browser_lite_adds_the_lite_note() {
    use bot::dispatch::commands::{BROWSER_LITE_NOTE, BROWSER_PROMPT_PREFIX, split_lite};
    assert!(BROWSER_LITE_NOTE.contains("Moli"), "{BROWSER_LITE_NOTE}");
    assert_eq!(split_lite("--lite open a.com"), (true, "open a.com"));
    assert_eq!(split_lite("  --lite   "), (true, ""));
    assert_eq!(split_lite("--literal x"), (false, "--literal x"));
    assert_eq!(split_lite("open --lite"), (false, "open --lite"));
    let rig = rig();
    *rig.jobs.backend.lock().unwrap() = "anvil".into();
    *rig.jobs.watched.lock().unwrap() = Some(Vec::new());
    assert_eq!(
        say(&rig, THREAD, "!browser --lite").await,
        ["ใช้: `!browser --lite <task>`"]
    );
    say(&rig, THREAD, "!browser --lite open example.com").await;
    let watched = rig.jobs.watched.lock().unwrap().clone().unwrap();
    assert_eq!(
        watched,
        [format!(
            "{BROWSER_PROMPT_PREFIX}{BROWSER_LITE_NOTE}open example.com"
        )]
    );
}

/// ROADMAP §2 P1: no job side took the first turn — the loop goes back off and the owner is told,
/// instead of a card that says the loop runs while nothing does.
#[tokio::test]
async fn goal_go_with_a_dropped_first_turn_stops_the_loop_and_says_so() {
    let rig = rig();
    bind_repo(&rig);
    let key = goal_key(&rig);
    // `watched` stays None: `start_watched` returns None, like a closed job side.
    say(&rig, THREAD, "!goal set Ship the card\n- the card posts").await;
    let replies = say(&rig, THREAD, "!goal go").await;
    assert!(!rig.goals.get(&key).unwrap().loop_on, "{replies:?}");
    assert!(
        replies.join("\n").contains("เริ่ม turn แรกของ goal ไม่ได้"),
        "{replies:?}"
    );
}

/// ROADMAP §2 tests: the card's confirm press (through the real `Router`) and `!goal go` on the
/// same goal start the same job, and both give the loop to the thread they ran in.
#[tokio::test]
async fn the_goal_confirm_click_and_goal_go_start_the_same_job() {
    let rig = rig();
    bind_repo(&rig);
    let key = goal_key(&rig);
    *rig.jobs.watched.lock().unwrap() = Some(Vec::new());
    say(&rig, THREAD, "!goal set Ship the card\n- the card posts").await;
    let router = router(&rig)
        .with_goals(Some(rig.goals.clone()))
        .with_jobs(Some(rig.jobs.clone() as Arc<dyn JobControl>));
    let confirm = format!(
        "saengharness:goal:confirm:{}",
        bot::goal_ui::repo_slug(&key)
    );
    router.click(click(&confirm, &[])).await;
    let by_click = rig.goals.get(&key).unwrap();
    assert!(by_click.loop_on, "the click started the loop");
    say(&rig, THREAD, "!goal stop").await;
    assert!(!rig.goals.get(&key).unwrap().loop_on);
    say(&rig, THREAD, "!goal go").await;
    let by_command = rig.goals.get(&key).unwrap();
    let jobs = rig.jobs.watched_jobs.lock().unwrap().clone();
    assert_eq!(jobs.len(), 2, "one job per path: {jobs:?}");
    assert_eq!(jobs[0], jobs[1], "click and command start the same job");
    assert_eq!(
        jobs[0],
        Job::synthetic(
            Id::new(THREAD),
            bot::goal::GOAL_START_PROMPT,
            bot::dispatch::TurnKind::GoalLoop
        )
    );
    assert_eq!(
        (by_click.loop_channel, by_command.loop_channel),
        (Some(THREAD), Some(THREAD)),
        "both paths give the loop to this thread"
    );
    assert!(by_command.loop_on);
}

/// `!goal go` queues the loop's first turn through `start_watched` (the start prompt).
#[tokio::test]
async fn goal_go_queues_the_start_turn() {
    let rig = rig();
    bind_repo(&rig);
    *rig.jobs.watched.lock().unwrap() = Some(Vec::new());
    say(
        &rig,
        THREAD,
        "!goal set Ship the card
- the card posts",
    )
    .await;
    say(&rig, THREAD, "!goal go").await;
    let watched = rig.jobs.watched.lock().unwrap().clone().unwrap();
    assert_eq!(watched, [bot::goal::GOAL_START_PROMPT.to_owned()]);
}

/// `!account add`: a missing folder, a folder that is no `<home>/.claude-N`, and a new
/// profile dir without a token (the login hint); `~` expands to the user's home.
#[tokio::test]
async fn account_add_refuses_non_profiles_and_flags_a_missing_token() {
    let rig = rig();
    let gone = rig._tmp.path().join("gone");
    let reply = say(&rig, MAIN, &format!("!account add {}", gone.display())).await;
    assert_eq!(reply, [format!("❌ ไม่พบโฟลเดอร์ `{}`", gone.display())]);
    let reply = say(&rig, MAIN, "!account add ~").await;
    assert!(reply[0].starts_with("❌ "), "{reply:?}");
    let fresh = rig._tmp.path().join("home").join(".claude-3");
    std::fs::create_dir_all(&fresh).unwrap();
    let reply = say(&rig, MAIN, &format!("!account add \"{}\"", fresh.display())).await;
    assert_eq!(reply.len(), 1, "{reply:?}");
    assert!(reply[0].starts_with("✅ เพิ่ม `"), "{reply:?}");
    assert!(
        reply[0].ends_with("กด 🔑 Login ใหม่ บน dashboard"),
        "{reply:?}"
    );
    let reply = say(&rig, MAIN, "!account main nobody@x").await;
    assert!(
        reply[0].starts_with("❌ ไม่รู้จัก account `nobody@x`"),
        "{reply:?}"
    );
}

/// `!account` in a thread names the thread's pin (or none yet).
#[tokio::test]
async fn account_list_in_a_thread_names_its_pin() {
    let rig = rig();
    let reply = say(&rig, THREAD, "!account").await.join(
        "
",
    );
    assert!(reply.contains("thread นี้: ยังไม่ pin"), "{reply}");
    say(&rig, THREAD, "!account 2").await;
    let reply = say(&rig, THREAD, "!account").await.join(
        "
",
    );
    assert!(reply.contains("thread นี้: `b@y.com - claude-2`"), "{reply}");
}

/// A main-channel switch the store refuses still answers silently (the dashboard repaints).
#[tokio::test]
async fn backend_switch_the_store_refuses_keeps_the_backend() {
    let rig = rig();
    *rig.jobs.refuse_backend.lock().unwrap() = true;
    assert!(say(&rig, MAIN, "!backend anvil").await.is_empty());
    assert_eq!(rig.jobs.backend(MAIN), "claude");
}

/// `!memory` lists the stores, `pending` posts the card, a bad verb gets the usage.
#[tokio::test]
async fn memory_command_lists_posts_the_card_and_answers_usage() {
    let rig = rig();
    let list = say(&rig, THREAD, "!memory").await.join(
        "
",
    );
    assert!(list.contains("**"), "{list}");
    let (dispatcher, _jobs) = dispatcher(&rig);
    let before = rig.fake.lock().sent.len();
    dispatcher
        .handle(incoming(1, THREAD, "!memory pending"))
        .await;
    assert_eq!(rig.fake.lock().sent.len(), before + 1, "the card is posted");
    assert_eq!(
        say(&rig, THREAD, "!memory nonsense words here").await,
        [bot::memory_ui::usage()]
    );
}

/// 💀 with a live run that has no process: the reply says so.
#[tokio::test]
async fn kill_with_a_live_run_and_no_process_says_so() {
    let rig = rig();
    rig.jobs.running.lock().unwrap().push("`j1`".into());
    let reply = say(&rig, THREAD, "!kill").await;
    assert_eq!(reply, [bot::kill_job::kill_no_pid_text()]);
}

/// The shorthands that only log and reply: `!eval`, `!progress`.
#[tokio::test]
async fn the_eval_shorthand_posts_its_card() {
    let rig = rig();
    let (dispatcher, _jobs) = dispatcher(&rig);
    let before = rig.fake.lock().sent.len();
    dispatcher.handle(incoming(1, THREAD, "!eval")).await;
    assert_eq!(rig.fake.lock().sent.len(), before + 1, "one card");
}
// ── router click arms: edges (router/clicks.rs) ─────────────────────

/// A click whose channel nobody knows: no channel, no clicked message to fall back on.
fn bare_click(custom_id: &str, values: &[&str]) -> Click {
    Click {
        channel: None,
        interaction: interaction(None),
        ..click(custom_id, values)
    }
}

/// Nothing visible came out of the router for a click: one ack, no message, no edit.
fn only_acked(rig: &Rig) -> bool {
    let state = rig.fake.lock();
    state.defers == 1
        && state.sent.is_empty()
        && state.edits.is_empty()
        && state.original_edits.is_empty()
}

fn cmds_mut(rig: &mut Rig) -> &mut Commands {
    Arc::get_mut(&mut rig.commands).expect("rig owns the commands")
}

fn components_text(components: &[Component]) -> String {
    serde_json::to_string(components).unwrap()
}

/// The components as the card's builder made them: `Out` adds a ✖ to what it sends and edits.
fn without_delete(components: &[Component]) -> Vec<Component> {
    components
        .iter()
        .filter_map(|component| match component {
            Component::ActionRow(row) => {
                let kept: Vec<Component> = row
                    .components
                    .iter()
                    .filter(|c| {
                        !matches!(c, Component::Button(b)
                            if b.custom_id.as_deref() == Some(bot::out::DELETE_CUSTOM_ID))
                    })
                    .cloned()
                    .collect();
                (!kept.is_empty()).then_some(Component::ActionRow(
                    twilight_model::channel::message::component::ActionRow {
                        id: None,
                        components: kept,
                    },
                ))
            }
            other => Some(other.clone()),
        })
        .collect()
}

#[tokio::test]
async fn kill_click_with_no_channel_acks_and_posts_nothing() {
    let rig = rig();
    router(&rig).click(bare_click(KILL_ID, &[])).await;
    assert!(only_acked(&rig));
}

/// 💀 on a run with a registered pid marks the job owner-killed and names the pid; the pid is
/// one no process owns, so the tree kill touches nothing real.
#[tokio::test]
async fn kill_click_on_a_registered_run_marks_it_killed_and_names_the_pid() {
    let rig = rig();
    rig.jobs.running.lock().unwrap().push("j1".into());
    rig.commands.procs.children.set_job("j1", 0xFFFF_FFF0);
    router(&rig).click(click(KILL_ID, &[])).await;
    assert!(rig.commands.procs.is_owner_killed("j1"));
    let state = rig.fake.lock();
    assert_eq!(state.defers, 1);
    let [(channel, reply)] = state.sent.as_slice() else {
        panic!("{:?}", state.sent_contents());
    };
    assert_eq!(*channel, THREAD);
    assert!(
        reply
            .content
            .starts_with("🔴 สั่ง kill แล้ว: `j1` (pid 4294967280"),
        "{}",
        reply.content
    );
}

/// A reply Discord refuses is logged, not raised; the click is still acked.
#[tokio::test]
async fn a_reply_discord_refuses_is_logged_and_the_click_stays_acked() {
    let rig = rig();
    let log = fake::captured();
    rig.fake.lock().send_fail_after = Some((0, http(403)));
    router(&rig).click(click(KILL_ID, &[])).await;
    let state = rig.fake.lock();
    assert_eq!(state.defers, 1);
    assert!(state.sent.is_empty());
    assert!(
        log.borrow()
            .iter()
            .any(|line| line == "router: click reply not sent"),
        "{:?}",
        log.borrow()
    );
}

// ── memory card ─────────────────────────────────────────────────────

const MEMORY_REPO: Option<&str> = Some("git:example.com/owner/repo");

/// Stages one write while approval is on; its pending id.
fn stage_memory(ui: &bot::memory_ui::MemoryUi, content: &str) -> String {
    ui.command(MEMORY_REPO, "approval on");
    let result = format!(
        "ok\n{} {{\"target\": \"memory\", \"action\": \"add\", \"content\": \"{content}\"}}",
        memory::curated::MARKER
    );
    let reply = ui.after_turn(&result, 1, MEMORY_REPO, false);
    ui.command(MEMORY_REPO, "approval off");
    let notice = reply.lines().last().unwrap();
    notice
        .rsplit(' ')
        .next()
        .unwrap()
        .trim_end_matches(')')
        .to_owned()
}

#[tokio::test]
async fn memory_card_clicks_resolve_the_write_repaint_the_card_and_report_a_stale_one() {
    let _th = bot::i18n::scoped(bot::i18n::Lang::Th);
    let rig = rig();
    let ui = rig.commands.memory.clone().expect("memory wired");
    let keep = stage_memory(&ui, "alpha");
    let drop = stage_memory(&ui, "beta");
    let router = router(&rig);

    router
        .click(click(&format!("saengharness:memory:no:{drop}"), &[]))
        .await;
    {
        let state = rig.fake.lock();
        let (id, edit) = state.edits.last().expect("card repainted");
        assert_eq!(*id, 500);
        let embeds = edit.embeds.as_ref().expect("embed");
        assert_eq!(embeds, &ui.card().embeds, "the card reads the store");
        assert_eq!(embeds[0].title.as_deref(), Some("💾 Memory รออนุมัติ (1)"));
        assert!(state.sent.is_empty(), "a resolved write posts no line");
    }

    router
        .click(click(&format!("saengharness:memory:ok:{keep}"), &[]))
        .await;
    {
        let state = rig.fake.lock();
        let (_, edit) = state.edits.last().expect("card repainted");
        let json = components_text(edit.components.as_deref().unwrap_or_default());
        assert!(
            !json.contains("saengharness:memory:"),
            "no buttons left: {json}"
        );
        assert!(state.sent.is_empty());
    }

    router
        .click(click(&format!("saengharness:memory:ok:{keep}"), &[]))
        .await;
    let state = rig.fake.lock();
    assert_eq!(
        state.sent_contents(),
        [format!("❌ `{keep}`: No pending memory write '{keep}'.")]
    );
    assert_eq!(state.sent[0].0, THREAD, "the refusal goes to the channel");
}

#[tokio::test]
async fn memory_card_click_with_an_unknown_action_is_acked_only() {
    let rig = rig();
    router(&rig)
        .click(click("saengharness:memory:maybe:x", &[]))
        .await;
    assert!(only_acked(&rig));
}

#[tokio::test]
async fn memory_card_click_without_memory_wired_is_acked_only() {
    let mut rig = rig();
    cmds_mut(&mut rig).memory = None;
    router(&rig)
        .click(click("saengharness:memory:ok:m1", &[]))
        .await;
    assert!(only_acked(&rig));
}

// ── work / eval cards ───────────────────────────────────────────────

#[tokio::test]
async fn eval_and_work_cards_without_their_service_are_acked_only() {
    for (id, which) in [
        ("saengharness:eval:local_ctx", 0),
        ("saengharness:work:ok:42", 1),
    ] {
        let mut rig = rig();
        let cmds = cmds_mut(&mut rig);
        match which {
            0 => cmds.eval = None,
            _ => cmds.work = None,
        }
        router(&rig).click(click(id, &[])).await;
        assert!(only_acked(&rig), "{id}");
    }
}

/// The router arm (`saengharness:work:*`) hands an approval card click to `Work::click`: ❌ on an
/// open card moves its row to `rejected` and repaints the clicked card.
#[tokio::test]
async fn a_work_approval_click_reaches_the_work_feature() {
    let rig = rig();
    let id = rig.work_store.insert_approval(7, &[42]).unwrap();
    router(&rig)
        .click(click(&format!("saengharness:work:reject:{id}"), &[]))
        .await;
    assert_eq!(rig.work_store.approval(id).unwrap().status, "rejected");
    let edits = rig.fake.lock().edits.clone();
    assert!(
        edits
            .iter()
            .any(|(msg, e)| *msg == 500 && e.content.as_deref().is_some_and(|c| c.contains("🚫"))),
        "{edits:?}"
    );
}

// ── session-limit card ──────────────────────────────────────────────

#[tokio::test]
async fn session_limit_clicks_without_an_offer_say_the_card_expired() {
    use bot::claude::session_limit::{MODEL_SELECT_ID, SELECT_ID, SWITCH_ID};
    for (id, values) in [
        (SELECT_ID, vec!["agy"]),
        (MODEL_SELECT_ID, vec!["m|e"]),
        (SWITCH_ID, vec![]),
    ] {
        let rig = rig();
        router(&rig).click(click(id, &values)).await;
        assert_eq!(rig.fake.lock().sent_contents(), [expired_text()], "{id}");
    }
}

#[tokio::test]
async fn session_limit_clicks_with_nothing_to_answer_post_nothing() {
    use bot::claude::session_limit::SELECT_ID;
    // A select with no value, an unknown id, no channel, and a bot without the picker.
    for (c, picker_off) in [
        (click(SELECT_ID, &[]), false),
        (click("saengharness:session_limit:bogus", &[]), false),
        (bare_click(TOGGLE_ID, &[]), false),
        (click(TOGGLE_ID, &[]), true),
    ] {
        let mut rig = rig();
        if picker_off {
            cmds_mut(&mut rig).limit = None;
        }
        router(&rig).click(c).await;
        assert!(only_acked(&rig));
    }
}

#[tokio::test]
async fn session_limit_card_with_an_offer_toggles_and_refuses_unstaged_picks() {
    use bot::claude::session_limit::{
        MODEL_SELECT_ID, SWITCH_ID, foreign_model_text, not_chosen_text, toggle_off_text,
        toggle_on_text,
    };
    let rig = rig();
    let limit = rig.commands.limit.clone().expect("limit wired");
    limit.register(
        THREAD,
        4_000_000_000.0,
        "prompt",
        "claude",
        None,
        None,
        None,
    );
    let router = router(&rig);
    router.click(click(TOGGLE_ID, &[])).await;
    assert!(!limit.offer_state(THREAD).unwrap().auto_continue);
    router.click(click(TOGGLE_ID, &[])).await;
    assert!(limit.offer_state(THREAD).unwrap().auto_continue);
    router.click(click(MODEL_SELECT_ID, &["m|e"])).await;
    router.click(click(SWITCH_ID, &[])).await;
    assert_eq!(
        rig.fake.lock().sent_contents(),
        [
            toggle_off_text(),
            toggle_on_text(),
            foreign_model_text(),
            not_chosen_text()
        ]
    );
}

// ── usage dashboard Refresh ─────────────────────────────────────────

/// The usage board over the rig's temp dir: a dashboard (or none) whose numbers never change
/// on a clock that never moves, answering in `channel`.
fn usage_board(
    rig: &Rig,
    channel: Option<u64>,
    with_dash: bool,
) -> Arc<bot::dispatch::commands::UsageBoard> {
    use bot::claude::usage::UsageFetcher;
    use bot::claude::usage::dashboard::UsageDashboard;
    let db = rig._tmp.path().join("usage.db");
    let open = || common::store::open(&db, &[bot::MIGRATIONS]).unwrap();
    let dash = with_dash.then(|| {
        Mutex::new(UsageDashboard::new(
            Box::new(|_force| {
                Ok((
                    json!({
                        "five_hour": {"utilization": 30, "resets_at": "2026-10-11T15:00:00Z"},
                        "seven_day": {"utilization": 10, "resets_at": "2026-10-15T00:00:00Z"},
                    }),
                    Some("max".to_owned()),
                ))
            }),
            Arc::new(|| 1_000.0),
        ))
    });
    Arc::new(bot::dispatch::commands::UsageBoard {
        fetcher: Arc::new(UsageFetcher::new(
            Arc::new(BalanceHttp),
            open(),
            Arc::new(|| 0.0),
        )),
        dash,
        conn: common::store::Db::new(open()),
        channel,
    })
}

fn save_dash_state(board: &bot::dispatch::commands::UsageBoard, message_id: u64) {
    bot::claude::usage::dashboard::save_state(
        &board.conn.conn(),
        &bot::claude::usage::dashboard::DashState {
            channel_id: THREAD,
            message_id,
            missing_notified: false,
        },
    )
    .unwrap();
}

#[tokio::test]
async fn usage_refresh_click_is_dropped_when_it_cannot_be_the_dashboards() {
    for (c, board_channel) in [
        (bare_click("saengharness:usagedash:refresh", &[]), None),
        (click("saengharness:usagedash:reset", &[]), None),
        // Another channel than the dashboard's.
        (click("saengharness:usagedash:refresh", &[]), Some(MAIN)),
    ] {
        let mut rig = rig();
        let board = usage_board(&rig, board_channel, true);
        cmds_mut(&mut rig).usage = Some(board);
        router(&rig).click(c).await;
        assert!(only_acked(&rig));
    }
}

#[tokio::test]
async fn usage_refresh_click_says_why_it_did_nothing() {
    let refresh = "saengharness:usagedash:refresh";
    // A board whose loop never started.
    let mut rig = rig();
    let board = usage_board(&rig, Some(THREAD), false);
    cmds_mut(&mut rig).usage = Some(board);
    router(&rig).click(click(refresh, &[])).await;
    assert_eq!(rig.fake.lock().sent_contents(), ["dashboard ยังไม่เริ่ม"]);

    // A loop with no saved card: nothing to edit.
    let mut rig = self::rig();
    let board = usage_board(&rig, Some(THREAD), true);
    cmds_mut(&mut rig).usage = Some(board);
    router(&rig).click(click(refresh, &[])).await;
    assert_eq!(rig.fake.lock().sent_contents(), ["Refresh: unset"]);
}

/// The saved card is edited in place with the fresh numbers; a second click inside the
/// cooldown is told to wait and edits nothing.
#[tokio::test]
async fn usage_refresh_click_edits_the_saved_card_then_holds_the_cooldown() {
    let refresh = "saengharness:usagedash:refresh";
    let mut rig = rig();
    let board = usage_board(&rig, Some(THREAD), true);
    save_dash_state(&board, 1001);
    cmds_mut(&mut rig).usage = Some(board);
    let router = router(&rig);
    router.click(click(refresh, &[])).await;
    {
        let state = rig.fake.lock();
        let [(id, edit)] = state.edits.as_slice() else {
            panic!("{} edits", state.edits.len());
        };
        assert_eq!(*id, 1001);
        let embed = &edit.embeds.as_ref().expect("embed")[0];
        assert_eq!(embed.title.as_deref(), Some("USAGE DASHBOARD"));
        assert!(
            embed.fields[0].value.contains("Used 30%"),
            "{:?}",
            embed.fields
        );
        assert_eq!(state.sent_contents(), ["Refresh: edited"]);
        assert_eq!(state.sent[0].0, THREAD);
    }
    router.click(click(refresh, &[])).await;
    let state = rig.fake.lock();
    assert_eq!(state.edits.len(), 1, "the cooldown edits nothing");
    assert_eq!(state.sent_contents()[1], "⏳ รออีก 60 วินาที");
}

/// A saved card Discord no longer has: the main channel hears it once, the reply says missing.
#[tokio::test]
async fn usage_refresh_click_on_a_deleted_card_reports_missing_to_main() {
    let mut rig = rig();
    let board = usage_board(&rig, Some(THREAD), true);
    save_dash_state(&board, 1001);
    cmds_mut(&mut rig).usage = Some(board.clone());
    rig.fake.on_edit(|_, _| Step::Fail(http(404)));
    router(&rig)
        .click(click("saengharness:usagedash:refresh", &[]))
        .await;
    let state = rig.fake.lock();
    let sent = state.sent_contents();
    assert_eq!(sent.len(), 2, "{sent:?}");
    assert_eq!(state.sent[0].0, MAIN);
    assert!(
        sent[0].contains("ข้อความ usage dashboard หายไป"),
        "{}",
        sent[0]
    );
    assert_eq!(sent[1], "Refresh: missing");
    assert_eq!(state.sent[1].0, THREAD);
    let saved = bot::claude::usage::dashboard::load_state(&board.conn.conn()).unwrap();
    assert!(saved.missing_notified, "notified once");
}

// ── Claude account panel ────────────────────────────────────────────

#[tokio::test]
async fn account_page_click_repaints_the_requested_page_in_place() {
    let rig = rig();
    router(&rig)
        .click(click(&account_ui::custom_id("page:0"), &[]))
        .await;
    let acc = &rig.commands.accounts;
    let state = rig.fake.lock();
    let (id, edit) = state.edits.last().expect("panel edit");
    assert_eq!(*id, 500);
    assert_eq!(
        edit.embeds.as_deref(),
        Some(&[account_ui::panel_embed(acc, 0)][..])
    );
    assert_eq!(
        without_delete(edit.components.as_deref().unwrap_or_default()),
        account_ui::panel_components(acc, 0)
    );
    assert!(state.sent.is_empty());
}

/// The guard asks before moving new threads off main: the panel is put back, the question
/// and its buttons are posted, and nothing is written until ✅.
#[tokio::test]
async fn account_switch_that_needs_confirming_posts_the_question_and_writes_nothing() {
    let rig = rig_guard(90);
    router(&rig)
        .click(click(&account_ui::custom_id("switch:0"), &["2"]))
        .await;
    let acc = &rig.commands.accounts;
    assert_eq!(acc.effective_dir(), rig.d1, "nothing written yet");
    let question = acc.request_switch(&rig.d2).unwrap().1.expect("a question");
    let view = account_ui::confirm_switch_view(acc, &rig.d2);
    let state = rig.fake.lock();
    let (id, edit) = state.edits.last().expect("panel put back");
    assert_eq!(*id, 500);
    assert_eq!(
        edit.embeds.as_deref(),
        Some(&[account_ui::panel_embed(acc, 0)][..])
    );
    let [(channel, ask)] = state.sent.as_slice() else {
        panic!("{:?}", state.sent_contents());
    };
    assert_eq!(*channel, THREAD);
    assert_eq!(ask.content, question);
    assert_eq!(
        components_text(&without_delete(&ask.components)),
        components_text(&view.components())
    );
}

#[tokio::test]
async fn account_switch_refusals_are_worded_and_posted_in_the_channel() {
    let rig = rig();
    // Account 2 lost its token; "9" is no account at all.
    std::fs::remove_file(Path::new(&rig.d2).join(".credentials.json")).unwrap();
    let router = router(&rig);
    router
        .click(click(&account_ui::custom_id("switch:0"), &["2"]))
        .await;
    router
        .click(click(&account_ui::custom_id("switch:0"), &["9"]))
        .await;
    router
        .click(bare_click(&account_ui::custom_id("switch:0"), &["9"]))
        .await;
    let state = rig.fake.lock();
    assert_eq!(
        state.sent_contents(),
        [
            "⚪ `b@y.com - claude-2` ต้อง login ใหม่ก่อน — กด 🔑 Login ใหม่ บน panel หรือพิมพ์ `!login`",
            account_ui::gone_text(),
        ],
        "a click with no channel has nowhere to answer"
    );
    assert!(state.sent.iter().all(|(channel, _)| *channel == THREAD));
    assert_eq!(rig.commands.accounts.effective_dir(), rig.d1);
    // The panel is put back each time: twice on its message, once on the original response.
    assert_eq!(state.edits.len(), 2);
    assert_eq!(state.original_edits.len(), 1);
}

#[tokio::test]
async fn account_main_pick_posts_the_main_select_from_the_resolver() {
    let rig = rig();
    let router = router(&rig);
    router
        .click(click(&account_ui::custom_id("main_pick"), &[]))
        .await;
    router
        .click(bare_click(&account_ui::custom_id("main_pick"), &[]))
        .await;
    let acc = &rig.commands.accounts;
    let state = rig.fake.lock();
    assert_eq!(state.defers, 2);
    let [(channel, pick)] = state.sent.as_slice() else {
        panic!("{:?}", state.sent_contents());
    };
    assert_eq!(*channel, THREAD);
    assert_eq!(pick.content, account_ui::main_pick_text());
    assert_eq!(
        components_text(&without_delete(&pick.components)),
        components_text(&account_ui::main_select(acc))
    );
}

/// A pick whose account is gone says so on the card itself and changes nothing.
#[tokio::test]
async fn account_cards_for_a_vanished_account_say_gone_and_change_nothing() {
    let rig = rig();
    let router = router(&rig);
    router
        .click(click(&account_ui::custom_id("remove"), &["9"]))
        .await;
    router
        .click(click("saengharness:claude_account:confirm:9", &[]))
        .await;
    router
        .click(click("saengharness:claude_account:keep:9", &[]))
        .await;
    let state = rig.fake.lock();
    assert_eq!(state.edits.len(), 3);
    for (id, edit) in &state.edits {
        assert_eq!(*id, 500);
        assert_eq!(edit.content.as_deref(), Some(account_ui::gone_text()));
        let left = without_delete(edit.components.as_deref().expect("components set"));
        assert!(left.is_empty(), "buttons stripped: {left:?}");
    }
    assert!(state.sent.is_empty());
    assert_eq!(rig.commands.accounts.effective_dir(), rig.d1);
}

#[tokio::test]
async fn account_unknown_verb_is_acked_only() {
    let rig = rig();
    router(&rig)
        .click(click("saengharness:claude_account:bogus", &[]))
        .await;
    assert!(only_acked(&rig));
}

/// ✅ on removing account 1 is refused by the account store, on the card; its folder stays.
#[tokio::test]
async fn account_remove_confirm_never_deletes_account_one() {
    let rig = rig();
    let d1 = rig.d1.clone();
    router(&rig)
        .click(click(
            &format!("saengharness:claude_account:remove_confirm:{d1}"),
            &[],
        ))
        .await;
    assert!(Path::new(&d1).exists(), "account 1's folder is kept");
    assert!(rig.commands.accounts.find(&d1).is_some());
    let state = rig.fake.lock();
    let (_, edit) = state.edits.last().expect("card settled");
    assert!(
        edit.content
            .as_deref()
            .unwrap_or_default()
            .starts_with("❌ ลบไม่ได้"),
        "{:?}",
        edit.content
    );
}

/// i18n batch 6: the command replies follow the 🌐 pick (pinned En on this test thread).
#[tokio::test]
async fn command_replies_render_in_english_when_pinned_en() {
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let has_thai = |s: &str| s.chars().any(|c| ('\u{0E00}'..='\u{0E7F}').contains(&c));
    let rig = rig();
    let mut seen = Vec::new();
    for (channel, text, want) in [
        (THREAD, "!account 2", "✅ This thread"),
        (MAIN, "!account", "📧 **Claude accounts**"),
        (MAIN, "!account b@y.com", "existing threads are unchanged"),
        (
            MAIN,
            "!account main 2",
            "⭐ Main account = `b@y.com - claude-2`",
        ),
        (MAIN, "!account 9", "❌ Unknown account `9`"),
        (THREAD, "!continue off", "ℹ️ `!continue` is not on"),
        (
            THREAD,
            "!continue x",
            "Usage: `!continue [n]` or `!continue off`",
        ),
        (THREAD, "!model", "🧠 This thread uses the default of"),
        (THREAD, "!model Gemini 4 Argon", "Gemini 4 Argon"),
        (THREAD, "!model", "🧠 This thread's model"),
        (THREAD, "!model off", "🧠 Override cleared"),
    ] {
        let reply = say(&rig, channel, text).await.join("\n");
        assert!(reply.contains(want), "{text}: {reply}");
        seen.push(reply);
    }
    *rig.jobs.backend.lock().unwrap() = "claude".into();
    let not_harness = say(&rig, THREAD, "!harnessnew").await.join("\n");
    assert!(not_harness.contains("only works while on"), "{not_harness}");
    *rig.jobs.backend.lock().unwrap() = "anvil".into();
    let armed = say(&rig, THREAD, "!harnessnew").await.join("\n");
    assert!(armed.contains("The next message starts a fresh"), "{armed}");
    *rig.jobs.arm_fails.lock().unwrap() = true;
    let failed = say(&rig, THREAD, "!harnessnew").await.join("\n");
    assert!(failed.contains("Could not arm the reset"), "{failed}");
    seen.extend([not_harness, armed, failed]);
    for reply in &seen {
        assert!(!has_thai(reply), "Thai left: {reply}");
    }
}

/// Owner 2026-11-09: `!wakeup` lists the thread's wakeups, `!wakeup cancel w<id>` stops one of
/// this thread only, and the owner's next thread message carries the note to the model once.
#[tokio::test]
async fn wakeup_lists_cancels_and_the_next_message_carries_the_note() {
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let rig = rig();
    assert_eq!(
        say(&rig, THREAD, "!wakeup").await,
        ["❌ No scheduler this boot"]
    );
    let dir = crate::scratch::Scratch::new();
    let store = Arc::new(bot::lounge::Lounge::open(&dir.path().join("bot.db")).unwrap());
    *rig.jobs.wakeups.lock().unwrap() = Some(store.clone());
    let now = bot::lounge::now();
    let ours = store
        .create_wakeup(THREAD as i64, "check CI", 600, now)
        .unwrap();
    store.confirm_wakeup(ours.id, now).unwrap().unwrap();
    let theirs = store.create_wakeup(71, "other", 600, now).unwrap();
    assert_eq!(
        say(&rig, THREAD + 5, "!wakeup").await,
        ["⏰ No pending wakeup in this thread"]
    );
    let list = say(&rig, THREAD, "!wakeup").await.join(
        "
",
    );
    assert!(
        list.contains(&format!("`w{}` set", ours.id)) && !list.contains("other"),
        "{list}"
    );
    let foreign = say(&rig, THREAD, &format!("!wakeup cancel w{}", theirs.id)).await;
    assert_eq!(
        foreign,
        [format!(
            "❌ No pending wakeup `w{}` in this thread",
            theirs.id
        )]
    );
    assert!(say(&rig, THREAD, "!wakeup cancel").await[0].contains("Use `!wakeup cancel w<id>`"));
    let done = say(&rig, THREAD, &format!("!wakeup cancel W{}", ours.id)).await;
    assert!(
        done[0].starts_with(&format!("⏰ Wakeup `w{}` cancelled", ours.id)),
        "{done:?}"
    );
    assert!(store.live_wakeups(Some(THREAD as i64)).unwrap().is_empty());

    let (dispatcher, mut jobs) = dispatcher(&rig);
    dispatcher
        .handle(incoming(2, THREAD, "how is it going"))
        .await;
    let job = jobs.try_recv().expect("job queued");
    assert!(job.prompt.starts_with("[Wakeup update"), "{}", job.prompt);
    assert!(
        job.prompt
            .contains(&format!("w{}: cancelled by the owner", ours.id)),
        "{}",
        job.prompt
    );
    assert!(job.prompt.ends_with("how is it going"), "{}", job.prompt);
    dispatcher.handle(incoming(3, THREAD, "again")).await;
    assert_eq!(
        jobs.try_recv().expect("job queued").prompt,
        "again",
        "a note rides once"
    );
    assert!(
        store.task(theirs.id).unwrap().is_some(),
        "another thread's wakeup untouched"
    );
}

/// Owner 2026-11-09: ✅ arms the wakeup, ❌ rejects it (a note for the next message); the card
/// is edited to the outcome with its buttons gone; a second click finds nothing waiting.
#[tokio::test]
async fn wakeup_card_clicks_arm_or_reject_and_strip_the_buttons() {
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let rig = rig();
    let dir = crate::scratch::Scratch::new();
    let store = Arc::new(bot::lounge::Lounge::open(&dir.path().join("bot.db")).unwrap());
    let now = bot::lounge::now();
    let a = store
        .create_wakeup(THREAD as i64, "check CI", 600, now)
        .unwrap();
    let r = router(&rig);
    r.click(click(&format!("saengharness:wakeup:ok:{}", a.id), &[]))
        .await;
    assert_eq!(
        store.task(a.id).unwrap().unwrap().state,
        bot::lounge::WAKE_ASKED,
        "no store = no-op"
    );
    *rig.jobs.wakeups.lock().unwrap() = Some(store.clone());
    let edit = |rig: &Rig| rig.fake.lock().edits.last().expect("card edit").1.clone();
    r.click(click(&format!("saengharness:wakeup:ok:{}", a.id), &[]))
        .await;
    assert_eq!(
        store.task(a.id).unwrap().unwrap().state,
        bot::lounge::WAKE_ARMED
    );
    let e = edit(&rig);
    assert!(
        e.content
            .as_deref()
            .unwrap()
            .contains(&format!("!wakeup cancel w{}", a.id)),
        "{e:?}"
    );
    let rows = format!("{:?}", e.components);
    assert!(
        !rows.contains("saengharness:wakeup:"),
        "buttons left: {rows}"
    );
    r.click(click(&format!("saengharness:wakeup:no:{}", a.id), &[]))
        .await;
    assert!(edit(&rig).content.unwrap().contains("no longer waiting"));
    let b = store
        .create_wakeup(THREAD as i64, "poll", 600, now)
        .unwrap();
    r.click(click(&format!("saengharness:wakeup:no:{}", b.id), &[]))
        .await;
    assert!(edit(&rig).content.unwrap().contains("rejected"));
    assert_eq!(store.take_wakeup_notes(THREAD as i64).unwrap().len(), 1);
    assert_eq!(
        store.task(a.id).unwrap().unwrap().state,
        bot::lounge::WAKE_ARMED,
        "armed one kept"
    );
}

// ── the job-hold card (docs/job-hold.md) ────────────────────────────

/// Owner 2026-11-11 (bug report): the ✅ was acked and dropped — its id had no `saengharness:`
/// prefix and the router did not know the kind, so the kept prompt never ran.
#[tokio::test]
async fn the_job_hold_send_click_queues_the_held_prompt_as_a_turn() {
    let rig = rig();
    let sessions = rig.commands.sessions.clone();
    sessions
        .hold_job(THREAD, "269c5140", "continue from job 269c5140")
        .unwrap();
    let (r, mut turns) = router_turns(&rig);
    r.click(click(
        &bot::job_hold::custom_id("send", THREAD, "269c5140"),
        &[],
    ))
    .await;
    let turn = turns.try_recv().expect("the replayed turn");
    assert_eq!(turn.channel.get(), THREAD);
    assert_eq!(turn.text, "continue from job 269c5140");
    // The click approves; the run that follows spends the one pass.
    assert!(sessions.take_approval(THREAD, "269c5140"), "not approved");
    assert!(!sessions.take_approval(THREAD, "269c5140"), "only once");
    assert!(
        rig.fake
            .lock()
            .sent
            .iter()
            .any(|(_, m)| m.content.contains("ส่งต่อให้ agent")),
        "no confirmation line"
    );
}

/// Owner 2026-11-13: the parked notice's ✅ runs that queue row on this exe and repaints the
/// notice without its button; a second press (row gone) says so instead.
#[tokio::test]
async fn the_update_run_now_click_forces_the_parked_row_and_repaints_the_notice() {
    let rig = rig();
    let (r, mut turns) = router_turns(&rig);
    r.click(click(&bot::update::custom_id(77), &[])).await;
    assert_eq!(*rig.jobs.run_parked.lock().unwrap(), vec![77]);
    assert!(
        turns.try_recv().is_err(),
        "the ✅ starts the job itself, not a new turn"
    );
    let edits = rig.fake.lock().edits.clone();
    let (_, first) = edits.last().expect("the notice repainted");
    assert!(
        first.content.as_deref().unwrap_or("").contains("▶️"),
        "{first:?}"
    );
    let ids = fake::button_ids(first.components.as_deref().unwrap_or(&[]));
    assert!(
        !ids.iter().any(|id| id.contains(bot::update::KIND)),
        "the ✅ stayed: {ids:?}"
    );
    r.click(click(&bot::update::custom_id(77), &[])).await;
    let edits = rig.fake.lock().edits.clone();
    let (_, second) = edits.last().unwrap();
    assert!(
        second.content.as_deref().unwrap_or("").contains("⏸️"),
        "{second:?}"
    );
}

/// Owner 2026-11-18: the parked notice's ❌ drops the queued job (never sent after the update),
/// deletes the notice and swaps the owner's ⏳ for ❌; a second press finds nothing and repaints.
#[tokio::test]
async fn the_update_drop_click_drops_the_row_deletes_the_notice_and_marks_the_message() {
    let rig = rig();
    let (r, mut turns) = router_turns(&rig);
    r.click(click(&bot::update::drop_custom_id(78), &[])).await;
    assert_eq!(*rig.jobs.drop_parked.lock().unwrap(), vec![78]);
    assert!(turns.try_recv().is_err(), "a dropped job runs no turn");
    assert!(rig.jobs.run_parked.lock().unwrap().is_empty());
    {
        let state = rig.fake.lock();
        assert_eq!(state.deletes, vec![500], "the notice deleted");
        assert_eq!(
            state.reactions,
            vec![(321, "⏳".to_owned(), false), (321, "❌".to_owned(), true)]
        );
    }
    r.click(click(&bot::update::drop_custom_id(78), &[])).await;
    let state = rig.fake.lock();
    assert_eq!(state.deletes, vec![500], "nothing more deleted");
    let (_, edit) = state.edits.last().expect("the stale notice repainted");
    assert!(
        edit.content.as_deref().unwrap_or("").contains("⏸️"),
        "{edit:?}"
    );
    let ids = fake::button_ids(edit.components.as_deref().unwrap_or(&[]));
    assert!(!ids.iter().any(|id| id.contains("updatedrop")), "{ids:?}");
}

/// The ❌ forgets the prompt, and a ✅ on a card whose row is gone neither runs a turn nor stays
/// silent.
#[tokio::test]
async fn the_job_hold_drop_click_clears_the_row_and_a_late_send_says_so() {
    let rig = rig();
    let sessions = rig.commands.sessions.clone();
    sessions.hold_job(THREAD, "269c5140", "keep me").unwrap();
    let (r, mut turns) = router_turns(&rig);
    r.click(click(
        &bot::job_hold::custom_id("drop", THREAD, "269c5140"),
        &[],
    ))
    .await;
    assert_eq!(sessions.held_prompt(THREAD, "269c5140"), None);
    assert!(turns.try_recv().is_err(), "the ❌ ran a turn");

    r.click(click(
        &bot::job_hold::custom_id("send", THREAD, "269c5140"),
        &[],
    ))
    .await;
    assert!(turns.try_recv().is_err(), "a spent hold ran a turn");
    assert!(
        rig.fake
            .lock()
            .sent
            .iter()
            .any(|(_, m)| m.content.contains("ไม่ได้รอการยืนยัน")),
        "no refusal line"
    );
}

/// Owner 2026-11-12: with live progress on, the ✅ removes the confirm card (the ⏳ card speaks
/// for the turn); with it off the card stays readable.
#[tokio::test]
async fn the_job_hold_send_click_deletes_the_card_only_with_live_progress() {
    let rig = rig();
    let sessions = rig.commands.sessions.clone();
    rig.commands.progress.set(Id::new(THREAD), false);
    sessions.hold_job(THREAD, "269c5140", "keep me").unwrap();
    let (r, _turns) = router_turns(&rig);
    r.click(click(
        &bot::job_hold::custom_id("send", THREAD, "269c5140"),
        &[],
    ))
    .await;
    assert!(
        rig.fake.lock().deletes.is_empty(),
        "the card was deleted with live progress off"
    );

    rig.commands.progress.set(Id::new(THREAD), true);
    sessions.hold_job(THREAD, "269c5140", "keep me").unwrap();
    let (r, _turns) = router_turns(&rig);
    r.click(click(
        &bot::job_hold::custom_id("send", THREAD, "269c5140"),
        &[],
    ))
    .await;
    assert_eq!(
        rig.fake.lock().deletes,
        vec![500],
        "the confirm card was not deleted"
    );
}

/// Owner 2026-11-15 (Antigravity `/browser` match, gate B): the `!browser` turn's prefix carries
/// the delegation rules and still ends right before the task, so `browser_turn` matches it. The
/// browser agent's question comes back as its answer (a sub-agent's `ask_user` never reaches the
/// owner), so the main agent asks the owner itself and resumes that same agent.
#[test]
fn the_browser_prefix_carries_the_delegation_rules_and_ends_at_the_task() {
    use bot::dispatch::commands::BROWSER_PROMPT_PREFIX;
    for rule in [
        "clear condition to return on",
        "Do not invent unspecified user preferences",
        "When its answer is a question",
        "ask the owner with ask_user",
        "send_message that same agent",
        "same open tab",
        "costs nothing",
        "never kill it",
    ] {
        assert!(BROWSER_PROMPT_PREFIX.contains(rule), "missing {rule:?}");
    }
    assert!(
        BROWSER_PROMPT_PREFIX.ends_with("Task:\n"),
        "{BROWSER_PROMPT_PREFIX:?}"
    );
}

// ── easier !goal (owner 2026-11-18, gate: A+B+C+E) ─────────────────────

/// `!goal set` over several lines stores objective, items and boundary at once; the reply is
/// one line while the card (which renders the resolver) carries the goal.
#[tokio::test]
async fn goal_set_reads_items_and_boundary_from_one_message() {
    let rig = rig();
    bind_repo(&rig);
    *rig.jobs.watched.lock().unwrap() = Some(Vec::new());
    let key = goal_key(&rig);
    let replies = say(
        &rig,
        THREAD,
        "!goal set Ship the card\n- tests pass\n- docs updated\nboundary: crates/harness",
    )
    .await;
    assert_eq!(replies.len(), 2, "card + one line: {replies:?}");
    let goal = rig.goals.get(&key).expect("goal");
    assert_eq!(goal.objective, "Ship the card");
    assert_eq!(goal.acceptance.len(), 2);
    assert_eq!(goal.boundary, "crates/harness");
    assert!(replies[1].contains("🟡"), "{replies:?}");
    assert!(
        !replies[1].contains("Objective:"),
        "short reply: {replies:?}"
    );
    // Items given: no draft turn.
    assert!(
        rig.jobs
            .watched
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .is_empty()
    );
}

/// `!goal set` without items queues the backend draft turn; `!goal draft` asks again, only
/// while the goal is still a proposal.
#[tokio::test]
async fn goal_set_without_items_queues_a_draft_turn() {
    let rig = rig();
    bind_repo(&rig);
    *rig.jobs.watched.lock().unwrap() = Some(Vec::new());
    let key = goal_key(&rig);
    let replies = say(&rig, THREAD, "!goal set Ship the card").await;
    assert!(replies.join("\n").contains("ร่าง acceptance"), "{replies:?}");
    let prompts = rig.jobs.watched.lock().unwrap().clone().unwrap();
    assert_eq!(prompts, [bot::goal::GOAL_DRAFT_PROMPT]);
    say(&rig, THREAD, "!goal draft").await;
    assert_eq!(rig.jobs.watched.lock().unwrap().as_ref().unwrap().len(), 2);
    rig.goals.append_acceptance(&key, "x").unwrap();
    rig.goals.activate(&key).unwrap();
    let replies = say(&rig, THREAD, "!goal draft").await;
    assert!(replies.join("\n").contains("ยืนยันแล้ว"), "{replies:?}");
    assert_eq!(rig.jobs.watched.lock().unwrap().as_ref().unwrap().len(), 2);
}

/// `!goal set! ...` = set + confirm + loop in one message.
#[tokio::test]
async fn goal_set_bang_starts_the_loop_at_once() {
    let rig = rig();
    bind_repo(&rig);
    *rig.jobs.watched.lock().unwrap() = Some(Vec::new());
    let key = goal_key(&rig);
    let replies = say(&rig, THREAD, "!goal set! Ship it\n- tests pass").await;
    let goal = rig.goals.get(&key).expect("goal");
    assert_eq!(goal.status.as_str(), "active");
    assert!(goal.loop_on, "{replies:?}");
    assert_eq!(
        rig.jobs.watched.lock().unwrap().clone().unwrap(),
        [bot::goal::GOAL_START_PROMPT]
    );
}

/// `!goal rm` / `!goal edit` / `!goal boundary`: one-line replies, the card repainted.
#[tokio::test]
async fn goal_items_and_boundary_are_edited_by_command() {
    let rig = rig();
    bind_repo(&rig);
    let key = goal_key(&rig);
    let replies = say(&rig, THREAD, "!goal rm a1").await;
    assert!(replies.join("\n").contains("ยังไม่มี goal"), "{replies:?}");
    say(&rig, THREAD, "!goal set Ship it\n- a\n- b").await;
    let replies = say(&rig, THREAD, "!goal edit a1 a reworded").await;
    assert_eq!(
        rig.goals.get(&key).unwrap().acceptance[0].text,
        "a reworded"
    );
    let last = replies.last().unwrap();
    assert!(last.contains("`a1`") && !last.contains('\n'), "{replies:?}");
    say(&rig, THREAD, "!goal rm a2").await;
    assert_eq!(rig.goals.get(&key).unwrap().acceptance.len(), 1);
    let replies = say(&rig, THREAD, "!goal rm a9").await;
    assert!(replies.join("\n").contains("a9"), "{replies:?}");
    say(&rig, THREAD, "!goal boundary no db changes").await;
    assert_eq!(rig.goals.get(&key).unwrap().boundary, "no db changes");
    let replies = say(&rig, THREAD, "!goal add c").await;
    let last = replies.last().unwrap();
    // Ids are max + 1: a2 was removed, so the new item is a2 again.
    assert!(last.contains("`a2`") && last.contains('c'), "{replies:?}");
    assert!(!last.contains("Objective:"), "short reply: {replies:?}");
}

/// ROADMAP §2 P3: `!goal rm` of the last item while the loop runs stops the loop and says so;
/// before, `loop_on` stayed set and the loop went quiet with nothing to verify.
#[tokio::test]
async fn goal_rm_of_the_last_item_stops_the_loop_and_says_so() {
    let rig = rig();
    bind_repo(&rig);
    let key = goal_key(&rig);
    say(
        &rig,
        THREAD,
        "!goal set Ship it
- a",
    )
    .await;
    rig.goals.activate(&key).unwrap();
    rig.goals.start_loop(&key).unwrap().expect("loop on");
    let replies = say(&rig, THREAD, "!goal rm a1").await;
    assert!(!rig.goals.get(&key).unwrap().loop_on, "{replies:?}");
    assert!(
        replies
            .join(
                "
"
            )
            .contains(&bot::goal::loop_needs_items_text()),
        "{replies:?}"
    );
}

/// Owner 2026-11-21: `!feedback req|request|ask` starts the feedback turn (the card's button
/// sends the same prompt), bare `!feedback` lists the commands and starts no job, `!feedback list`
/// reads this repo's rows, and a bad argument (`help` too) gets the usage line.
#[tokio::test(start_paused = true)]
async fn feedback_command_asks_now_or_lists_this_repos_rows() {
    let rig = rig();
    *rig.jobs.repo.lock().unwrap() = Some("C:/repo".into());
    *rig.jobs.feedback_text.lock().unwrap() = Some("📝 rows".into());
    assert_eq!(
        say(&rig, THREAD, "!feedback list").await,
        vec!["📝 rows".to_owned()]
    );
    assert_eq!(
        rig.jobs.feedback_repos.lock().unwrap().as_slice(),
        ["C:/repo"]
    );
    // A thread with no repo reads the empty key; an unreadable table says so.
    *rig.jobs.repo.lock().unwrap() = None;
    *rig.jobs.feedback_text.lock().unwrap() = None;
    assert_eq!(
        say(&rig, THREAD, "!feedback list").await,
        vec![bot::llm_feedback::unreadable_list()]
    );
    assert_eq!(
        rig.jobs.feedback_repos.lock().unwrap().as_slice(),
        ["C:/repo", ""]
    );
    // The usage line (`help` is no longer a command), then the ask: a job in this thread
    // carrying the English prompt, for each word in any case.
    for word in ["now", "help"] {
        let usage = say(&rig, THREAD, &format!("!feedback {word}")).await;
        assert_eq!(usage, vec![bot::llm_feedback::usage_line()], "{word}");
    }
    let (dispatcher, mut jobs) = dispatcher(&rig);
    for (n, word) in ["req", "request", "ask", "ASK", "Req"]
        .into_iter()
        .enumerate()
    {
        dispatcher
            .handle(incoming(1 + n as u64, THREAD, &format!("!feedback {word}")))
            .await;
        let job = jobs.try_recv().expect("the feedback job");
        assert_eq!(job.channel, Id::new(THREAD), "{word}");
        assert_eq!(job.prompt, bot::llm_feedback::ASK_PROMPT, "{word}");
        assert!(job.message.is_none() && !job.new_thread && job.repo.is_none());
        assert!(jobs.try_recv().is_err(), "{word}: one job");
    }
    // Bare `!feedback` posts the command list and starts no job.
    assert_eq!(
        say(&rig, THREAD, "!feedback").await,
        vec![bot::llm_feedback::help_text()]
    );
    dispatcher.handle(incoming(9, THREAD, "!feedback")).await;
    assert!(jobs.try_recv().is_err(), "bare !feedback starts no job");
}

/// Owner 2026-12-03 (docs/sync-docs.md): `!sync-docs` and its typo aliases start a turn with
/// the sync prompt and move the thread's sync point to now (repo HEAD).
#[tokio::test(start_paused = true)]
async fn sync_docs_aliases_start_the_prompt_and_write_the_synced_state() {
    use common::rule_hook::sync_docs;
    let rig = rig();
    let repo = tempfile::tempdir().unwrap();
    let git = |args: &[&str]| {
        let ok = std::process::Command::new("git")
            .args(args)
            .current_dir(repo.path())
            .output()
            .unwrap()
            .status
            .success();
        assert!(ok, "git {args:?}");
    };
    git(&["init", "-q"]);
    git(&[
        "-c",
        "user.email=o@x.com",
        "-c",
        "user.name=O",
        "commit",
        "-q",
        "--allow-empty",
        "-m",
        "i",
    ]);
    let head = std::process::Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(repo.path())
        .output()
        .unwrap();
    let head = String::from_utf8_lossy(&head.stdout).trim().to_string();
    *rig.jobs.repo.lock().unwrap() = Some(repo.path().to_string_lossy().into_owned());
    let state = rig
        .commands
        .sessions
        .dir(THREAD)
        .join(sync_docs::STATE_NAME);
    let (dispatcher, mut jobs) = dispatcher(&rig);
    for (n, alias) in ["!sync-docs", "!sync-doc", "!syncdocs", "!SyncDoc"]
        .into_iter()
        .enumerate()
    {
        sync_docs::save(&state, &sync_docs::State::default()).unwrap();
        dispatcher
            .handle(incoming(1 + n as u64, THREAD, alias))
            .await;
        let job = jobs.try_recv().expect(alias);
        assert_eq!(job.channel, Id::new(THREAD), "{alias}");
        assert_eq!(job.prompt, sync_docs::PROMPT, "{alias}");
        assert_eq!(job.kind, bot::dispatch::TurnKind::Bot, "{alias}");
        assert!(jobs.try_recv().is_err(), "{alias}: one job");
        let s = sync_docs::load(&state).unwrap();
        assert!(s.synced && s.sync_head == head, "{alias}: {s:?}");
    }
}

/// Owner 2026-12-07: the post-turn sync-docs button runs the `!sync-docs` flow (sync state
/// written, a Bot turn with the sync prompt) and marks only itself pressed.
#[tokio::test(start_paused = true)]
async fn sync_docs_button_marks_synced_starts_the_prompt_and_disables_itself() {
    use common::rule_hook::sync_docs;
    use twilight_model::channel::message::Component;
    let rig = rig();
    let state = rig
        .commands
        .sessions
        .dir(THREAD)
        .join(sync_docs::STATE_NAME);
    let (router, mut turns) = router_turns(&rig);
    let card = bot::llm_feedback::card_with_sync_docs();
    let mut press = click(bot::llm_feedback::SYNC_DOCS_CUSTOM_ID, &[]);
    press.components = card.components.clone();
    router.click(press).await;
    assert_eq!(
        turns.try_recv().ok(),
        Some(Turn {
            channel: Id::new(THREAD),
            text: sync_docs::PROMPT.to_owned(),
            kind: bot::dispatch::TurnKind::Bot,
        })
    );
    assert!(turns.try_recv().is_err(), "one turn");
    assert!(sync_docs::load(&state).unwrap().synced);
    let state = rig.fake.lock();
    let Some((_, edit)) = state.edits.last() else {
        panic!("no edit: {:?}", state.edits);
    };
    let disabled: Vec<(String, bool)> = edit
        .components
        .iter()
        .flatten()
        .filter_map(|c| match c {
            Component::ActionRow(row) => Some(&row.components),
            _ => None,
        })
        .flatten()
        .filter_map(|c| match c {
            Component::Button(b) => Some((b.custom_id.clone().unwrap_or_default(), b.disabled)),
            _ => None,
        })
        .collect();
    assert_eq!(
        disabled,
        [
            (bot::llm_feedback::CUSTOM_ID.to_owned(), false),
            (bot::llm_feedback::SYNC_DOCS_CUSTOM_ID.to_owned(), true),
        ]
    );
}

/// Owner 2026-11-27: `!feedback export` posts the thread repo's file (`export all` every repo's,
/// any case), no rows = a text line, no bot db = the failure line; bare `!feedback` lists every
/// subcommand and an unknown word (`help` too) gets the usage line.
#[tokio::test]
async fn feedback_export_posts_a_file_and_help_lists_every_command() {
    let rig = rig();
    *rig.jobs.repo.lock().unwrap() = Some("C:/repo".into());
    let file = bot::llm_feedback::ExportFile {
        name: "feedback-repo-20261127-2028.md".into(),
        content: "## #1\n\n-- 1 row(s)\n".into(),
    };
    *rig.jobs.feedback_files.lock().unwrap() = Some(vec![file.clone()]);
    for word in ["export", "EXPORT", "export all", "Export  ALL"] {
        let before = rig.fake.lock().sent.len();
        say(&rig, THREAD, &format!("!feedback {word}")).await;
        let sent = rig.fake.lock().sent[before..].to_vec();
        assert_eq!(sent.len(), 1, "{word}");
        assert_eq!(sent[0].1.files.len(), 1, "{word}");
        assert_eq!(sent[0].1.files[0].name, file.name);
        assert_eq!(sent[0].1.files[0].bytes, file.content.as_bytes());
    }
    assert_eq!(
        rig.jobs.feedback_scopes.lock().unwrap().as_slice(),
        [
            Some("C:/repo".to_owned()),
            Some("C:/repo".to_owned()),
            None,
            None
        ]
    );
    // No rows: a text line, no file; no repo bound asks the pooled key.
    *rig.jobs.repo.lock().unwrap() = None;
    *rig.jobs.feedback_files.lock().unwrap() = Some(vec![]);
    assert_eq!(
        say(&rig, THREAD, "!feedback export").await,
        vec![bot::llm_feedback::export_empty(Some(""))]
    );
    assert_eq!(
        say(&rig, THREAD, "!feedback export all").await,
        vec![bot::llm_feedback::export_empty(None)]
    );
    assert_eq!(
        rig.jobs.feedback_scopes.lock().unwrap()[4],
        Some(String::new())
    );
    // No bot db: the failure line.
    *rig.jobs.feedback_files.lock().unwrap() = None;
    assert_eq!(
        say(&rig, THREAD, "!feedback export").await,
        vec![bot::llm_feedback::export_failed()]
    );
    // Bare `!feedback` lists every subcommand; an unknown word gets the usage line.
    assert_eq!(
        say(&rig, THREAD, "!feedback").await,
        vec![bot::llm_feedback::help_text()]
    );
    for command in bot::llm_feedback::COMMANDS {
        assert!(bot::llm_feedback::help_text().contains(command));
    }
    assert_eq!(
        say(&rig, THREAD, "!feedback exports").await,
        vec![bot::llm_feedback::usage_line()]
    );
}

/// Owner 2026-11-24: `!feedback clear` (and `clean` / `remove` / `rm`, any case) wipes this
/// machine's whole feedback table through the store and posts the store's line; no bot db says
/// so; nothing is sent to the backend; the usage line names the word.
#[tokio::test]
async fn feedback_clear_wipes_the_machines_table_and_posts_the_count() {
    let rig = rig();
    *rig.jobs.feedback_clear_text.lock().unwrap() = Some("🧹 cleared".into());
    for word in ["clear", "clean", "remove", "rm", "CLEAR"] {
        assert_eq!(
            say(&rig, THREAD, &format!("!feedback {word}")).await,
            vec!["🧹 cleared".to_owned()],
            "{word}"
        );
    }
    assert_eq!(*rig.jobs.feedback_clears.lock().unwrap(), 5);
    *rig.jobs.feedback_clear_text.lock().unwrap() = None;
    assert_eq!(
        say(&rig, THREAD, "!feedback clear").await,
        vec![bot::llm_feedback::clear_failed()]
    );
    let (dispatcher, mut jobs) = dispatcher(&rig);
    dispatcher.handle(incoming(1, THREAD, "!feedback rm")).await;
    assert!(jobs.try_recv().is_err(), "a clear queues no backend job");
    let usage = say(&rig, THREAD, "!feedback now").await;
    assert!(
        usage.iter().any(|text| text.contains("!feedback clear")),
        "{usage:?}"
    );
}

/// `!auto` (owner 2026-11-22): bare toggles, `on` / `off` set it, a bad argument gets the usage
/// line, and a thread without a store says so instead of guessing.
#[tokio::test]
async fn the_auto_command_toggles_the_followup_loop() {
    let rig = rig();
    assert_eq!(
        say(&rig, THREAD, "!auto").await,
        vec![bot::auto_chip::no_db()]
    );
    *rig.jobs.auto.lock().unwrap() = Some(false);
    assert_eq!(
        say(&rig, THREAD, "!auto").await,
        vec![bot::auto_chip::status_line(true)]
    );
    assert_eq!(*rig.jobs.auto.lock().unwrap(), Some(true));
    assert_eq!(
        say(&rig, THREAD, "!auto").await,
        vec![bot::auto_chip::status_line(false)]
    );
    assert_eq!(
        say(&rig, THREAD, "!auto off").await,
        vec![bot::auto_chip::status_line(false)]
    );
    let usage = say(&rig, THREAD, "!auto maybe").await;
    assert!(
        usage.iter().any(|text| text.contains("!auto on")),
        "{usage:?}"
    );
}

/// ROADMAP §3 P3: a state read failure is not "off": bare `!auto` says so and changes nothing,
/// while `!auto on` / `!auto off` need no read and still set it.
#[tokio::test]
async fn bare_auto_with_an_unreadable_state_changes_nothing() {
    let rig = rig();
    *rig.jobs.auto.lock().unwrap() = Some(false);
    *rig.jobs.auto_err.lock().unwrap() = Some("no such table: auto_chip".into());
    assert_eq!(
        say(&rig, THREAD, "!auto").await,
        vec![bot::auto_chip::read_failed("no such table: auto_chip")]
    );
    assert_eq!(
        *rig.jobs.auto.lock().unwrap(),
        Some(false),
        "the loop was not turned on blindly"
    );
    assert_eq!(
        say(&rig, THREAD, "!auto on").await,
        vec![bot::auto_chip::status_line(true)]
    );
    assert_eq!(*rig.jobs.auto.lock().unwrap(), Some(true));
}

// ---- `!output-schema` (t3-3) dispatcher arm ----

/// The session dir the dispatcher's commands read (`cmds.sessions.dir(cid)`).
fn session_dir(rig: &Rig, cid: u64) -> std::path::PathBuf {
    let dir = bot::session::sessions_dir(rig._tmp.path()).join(cid.to_string());
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// `!output-schema` (owner t3-3): set stores and echoes the schema, bare shows it, bad input is
/// refused with the usage line, and clear removes it (twice = nothing to clear).
#[tokio::test]
async fn the_output_schema_command_sets_shows_and_clears() {
    let rig = rig();
    let dir = session_dir(&rig, THREAD);
    // Bare with nothing stored: the None arm names the way to set one.
    let empty = say(&rig, THREAD, "!output-schema").await;
    assert_eq!(empty.len(), 1, "{empty:?}");
    assert!(empty[0].contains("output schema"), "{empty:?}");
    // Set: the reply echoes the schema, the file lands in the session dir.
    let set = say(
        &rig,
        THREAD,
        r#"!output-schema {"count": "number", "ok": "boolean"}"#,
    )
    .await;
    assert_eq!(set.len(), 1, "{set:?}");
    assert!(set[0].starts_with("📋"), "{set:?}");
    assert!(set[0].contains("count"), "{set:?}");
    assert!(set[0].contains("boolean"), "{set:?}");
    assert!(
        bot::output_schema::load_schema(&dir).is_some_and(|s| s.len() == 2),
        "the schema is stored in the session dir"
    );
    // Bare: reads back the stored schema.
    let shown = say(&rig, THREAD, "!output-schema").await;
    assert_eq!(shown, set, "{shown:?}");
    // Bad input: refused, the stored schema untouched.
    let bad = say(&rig, THREAD, r#"!output-schema {"a": "text"}"#).await;
    assert!(bad[0].contains("❌"), "{bad:?}");
    assert!(
        bad[0].contains("unknown type"),
        "the problem rides the reply: {bad:?}"
    );
    assert_eq!(
        bot::output_schema::load_schema(&dir).unwrap().len(),
        2,
        "the refused input changed nothing"
    );
    // Clear: gone, then a second clear says there was nothing.
    let cleared = say(&rig, THREAD, "!output-schema clear").await;
    assert!(cleared[0].contains("🗑️"), "{cleared:?}");
    assert!(bot::output_schema::load_schema(&dir).is_none());
    let again = say(&rig, THREAD, "!output-schema clear").await;
    assert!(again[0].contains("output schema"), "{again:?}");
    assert!(bot::output_schema::load_schema(&dir).is_none());
}

/// The non-Anvil `!tool` refusal carries the en text too (the i18n branch the gate counts).
#[tokio::test]
async fn the_tool_refusal_line_has_an_en_text() {
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let rig = rig();
    let replies = say(&rig, THREAD, "!tool off").await;
    assert_eq!(replies.len(), 1, "{replies:?}");
    assert!(replies[0].contains("Anvil"), "the en refusal: {replies:?}");
}

/// `store_schema` failing (the schema file's path is a directory) replies the save error and
/// stores nothing.
#[tokio::test]
async fn a_schema_store_failure_replies_the_error() {
    let rig = rig();
    let dir = session_dir(&rig, THREAD);
    std::fs::create_dir(bot::output_schema::schema_path(&dir)).unwrap();
    let replies = say(&rig, THREAD, r#"!output-schema {"count": "number"}"#).await;
    assert_eq!(replies.len(), 1, "{replies:?}");
    assert!(replies[0].contains("❌"), "{replies:?}");
    assert!(replies[0].contains("output schema"), "{replies:?}");
}

/// The `!goal` usage and the refused `!goal go` argument in en (the i18n branches the gate
/// counts; the goal replies are built on the dispatcher's thread, so the scoped pin reaches).
#[tokio::test]
async fn the_goal_usage_and_go_refusal_have_en_texts() {
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let rig = rig();
    *rig.jobs.repo.lock().unwrap() = Some("C:/repo".into());
    let usage = say(&rig, THREAD, "!goal what").await;
    assert!(
        usage.iter().any(|text| text.contains("Usage: `!goal`")),
        "{usage:?}"
    );
    let refused = say(&rig, THREAD, "!goal go --cap zero").await;
    assert!(
        refused
            .iter()
            .any(|text| text.contains("does not know `--cap zero`")),
        "{refused:?}"
    );
}

/// ROADMAP §2: the loop's retry task sits in the thread that owns the loop; `!goal stop` typed in
/// another thread of the same repo drops it too (before: only the typing thread's).
#[tokio::test]
async fn goal_stop_drops_the_retry_of_the_thread_that_owns_the_loop() {
    let rig = rig();
    bind_repo(&rig);
    *rig.jobs.watched.lock().unwrap() = Some(Vec::new());
    let key = goal_key(&rig);
    say(&rig, THREAD, "!goal set Ship the card").await;
    say(&rig, THREAD, "!goal add the card posts").await;
    say(&rig, THREAD, "!goal go").await;
    let owner = THREAD + 1000;
    rig.goals.set_loop_channel(&key, owner).unwrap().unwrap();
    let store = Arc::new(bot::lounge::Lounge::open(&rig._tmp.path().join("bot.db")).unwrap());
    *rig.jobs.wakeups.lock().unwrap() = Some(store.clone());
    store
        .create_retry(
            owner as i64,
            bot::goal::GOAL_LOOP_PROMPT,
            600,
            bot::lounge::now(),
        )
        .unwrap();
    say(&rig, THREAD, "!goal stop").await;
    assert!(!rig.goals.get(&key).unwrap().loop_on);
    assert!(
        store.live_wakeups(Some(owner as i64)).unwrap().is_empty(),
        "the owner thread's retry is cancelled"
    );
}
