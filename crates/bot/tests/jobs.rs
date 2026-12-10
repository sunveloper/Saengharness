//! Job consumer: reactions, delivery, the channel lock, renames, the follow-up chain, the
//! continue mode, `JobControl`, and pending recovery. Doc: docs/jobs.md.

use crate::fake;

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bot::attachments::{Attachment, Download, Forwarded};
use bot::cards::Cards;
use bot::claude::session_limit::SessionLimit;
use bot::clear::{carryover_muted_at, new_thread_priming_text, reply_language_directive};
use bot::dispatch::Job;
use bot::dispatch::commands::{CONTINUE_NUDGE_PROMPT, JobControl, KILL_ID};
use bot::goal::{GOAL_DRAFT_CONTRACT, GOAL_MARKER, Goals};
use bot::job_phase::JobPhases;
use bot::jobs::followup::{self, NUDGE};
use bot::jobs::recovery::{recovery_empty, recovery_result};
use bot::jobs::{
    Jobs, Parts, RunBackend, Shared, format_job_duration, narration_shows_it, same_text,
};
use bot::kill_job::JobProcs;
use bot::live_progress::{LiveProgress, Settings};
use bot::memory_feed::Feed;
use bot::memory_ui::MemoryUi;
use bot::out::edit_queue::EditQueue;
use bot::out::outbox::Outbox;
use bot::out::{
    ChannelState, Discord, Edit, Fut, Interaction, Message, MessageRef, Out, ThreadInfo,
};
use bot::post_turn::PostTurn;
use bot::preference::{self, Preferences, Scope, Source};
use bot::router::Click;
use bot::session::pending::{Marker, Pending};
use bot::session::{SessionStore, job_io_paths};
use bot::watch::{Limits, Snapshots};
use fake::{Fake, redactor, timing};
use memory::curated::{CuratedSettings, MARKER, NUDGE as MEMORY_NUDGE};
use twilight_model::channel::message::Component;
use twilight_model::id::Id;
use twilight_model::id::marker::{ChannelMarker, MessageMarker};

const CID: u64 = 42;

// ---- pure helpers ----

#[test]
fn durations_read_as_short_units() {
    let cases = [
        (0, "0s"),
        (59, "59s"),
        (300, "5m"),
        (421, "7m1s"),
        (3600, "1h0m"),
        (3784, "1h3m4s"),
    ];
    for (secs, want) in cases {
        assert_eq!(format_job_duration(secs), want, "{secs}s");
    }
}

#[test]
fn turn_inject_lists_added_blocks_in_order() {
    let mut inj = bot::jobs::Injected::new("do it");
    inj.add("skill_hint", "[hint]");
    inj.add("goals", "  "); // nothing added: skipped
    inj.add("memory", "memo");
    assert_eq!(inj.owner_chars(), 5);
    assert_eq!(inj.names(), "memory,skill_hint");
    assert_eq!(inj.sizes(), "memory:4,skill_hint:6");
    assert_eq!(inj.total(), 10);
}

/// Design prompt-injections step 1 (D): the owner's text right after `[Task]`, every injected
/// block under one `[Harness context ...]` heading in the inventory order whatever order the job
/// added them in; only a new thread's folded rules sit before `[Task]`, its language anchor last.
#[test]
fn turn_inject_renders_task_first_then_one_context_section_in_fixed_order() {
    use bot::jobs::{HARNESS_CONTEXT_HEADER, TASK_HEADER};
    let mut inj = bot::jobs::Injected::new("fix it");
    for (name, text) in [
        ("rules_fold", "ANCHOR"),
        ("skill_hint", "HINT"),
        ("tree_watch", "TREE"),
        ("output_schema", "SCHEMA"),
        ("send_file", "FILE"),
        ("keeper", "KEEP"),
        ("owner_emails", "EMAILS"),
        ("suite_gate", "SUITE"),
        ("workspace", "WS"),
        ("multi_item", "MULTI"),
        ("goals", "GOALS"),
        ("memory", "MEM"),
    ] {
        inj.add(name, text);
    }
    let want = format!(
        "{TASK_HEADER}\nfix it\n\n{HARNESS_CONTEXT_HEADER}\n\nMEM\n\nGOALS\n\nMULTI\n\nWS\n\nSUITE\n\nEMAILS\n\nKEEP\n\nFILE\n\nSCHEMA\n\nTREE\n\nHINT\n\nANCHOR"
    );
    assert_eq!(inj.render(true), want);
    assert_eq!(
        inj.names(),
        "memory,goals,multi_item,workspace,suite_gate,owner_emails,keeper,send_file,output_schema,tree_watch,skill_hint,rules_fold"
    );
    // A new thread's folded rules alone go before `[Task]`; they count toward `rules_fold`.
    inj.fold("RULES\n\nThe owner's message:\n\n");
    assert_eq!(
        inj.render(true),
        format!("RULES\n\nThe owner's message:\n\n{want}")
    );
    assert!(inj.sizes().ends_with("rules_fold:35"), "{}", inj.sizes());
    // No block at all: the owner's text goes as it is.
    assert_eq!(bot::jobs::Injected::new("plain").render(true), "plain");
    // A `!browser` turn keeps its own prefix first (no `[Task]` label).
    let mut browser = bot::jobs::Injected::new("Use the agent tool. Task:\nopen it");
    browser.add("keeper", "KEEP");
    assert_eq!(
        browser.render(false),
        format!("Use the agent tool. Task:\nopen it\n\n{HARNESS_CONTEXT_HEADER}\n\nKEEP")
    );
}

#[test]
fn same_text_ignores_whitespace_runs() {
    assert!(same_text("a  b\n c", "a b c"));
    assert!(!same_text("a b", "a b c"));
}

#[test]
fn followup_prompt_rules() {
    assert_eq!(
        followup::resolve_followup_prompt("tests are still running"),
        Some(NUDGE)
    );
    assert_eq!(
        followup::resolve_followup_prompt("ทำแล้ว เอาต่อไหม"),
        Some(followup::GO_AHEAD)
    );
    assert_eq!(followup::resolve_followup_prompt("done, all green"), None);
    assert_eq!(followup::resolve_followup_prompt("  "), None);
}

#[test]
fn owner_questions_and_options() {
    assert!(followup::asks_owner("ทำเสร็จแล้ว\nเอาแบบไหนดี?"));
    assert!(followup::asks_owner("Pick:\nA) fast\nB) safe"));
    assert!(!followup::asks_owner("Done. Tests pass."));
    let options = "still running\nA) wait\nB) stop";
    assert_eq!(followup::followup_source(options, false, false), "");
    assert_eq!(followup::followup_source("plain", false, false), "plain");
}

#[test]
fn delays_double_and_stop_after_three() {
    let secs: Vec<u64> = (1..=3)
        .map(|a| followup::followup_delay(a).as_secs())
        .collect();
    assert_eq!(secs, [120, 240, 480]);
    assert_eq!(followup::next_attempt(0), Some(1));
    assert_eq!(followup::next_attempt(2), Some(3));
    assert_eq!(followup::next_attempt(3), None);
}

#[test]
fn card_clicks_parse() {
    assert_eq!(
        followup::parse_click("saengharness:autofollow:check:2"),
        Some((true, 2))
    );
    assert_eq!(
        followup::parse_click("saengharness:autofollow:cancel:1"),
        Some((false, 1))
    );
    assert_eq!(followup::parse_click("saengharness:autofollow:x:1"), None);
    assert_eq!(followup::parse_click("saengharness:kill"), None);
}

#[test]
fn recovery_reads_raw_output_for_other_backends() {
    assert_eq!(recovery_result("anvil", " ", "\n"), recovery_empty());
    assert_eq!(recovery_result("anvil", "answer\n", "noise"), "answer");
    assert_eq!(recovery_result("anvil", "", "only err"), "only err");
}

/// A dead claude job's stdout is stream-json: recovery parses it like a live turn.
#[test]
fn recovery_parses_a_claude_stream_json_result() {
    let ok = [
        r#"{"type":"system","subtype":"init","session_id":"s1"}"#,
        r#"{"type":"result","subtype":"success","is_error":false,"result":"all green"}"#,
    ]
    .join(
        "
",
    );
    assert_eq!(recovery_result("claude", &ok, "noise"), "all green");
    let failed = r#"{"type":"result","subtype":"error","is_error":true,"result":"boom"}"#;
    assert_eq!(
        recovery_result("claude", failed, ""),
        format!("{}boom", bot::claude::stream::ERROR_PREFIX)
    );
    // Not JSON at all: the raw stdout stays; no stdout: the no-reply line carries stderr.
    assert_eq!(
        recovery_result(
            "claude",
            "plain text
",
            ""
        ),
        "plain text"
    );
    assert_eq!(
        recovery_result("claude", "", "rate limited"),
        format!("{}: rate limited", bot::claude::stream::no_reply_text())
    );
}

/// A dead agy job's stdout is stream-json: its `result` event, else the partial text.
#[test]
fn recovery_parses_an_agy_stream_json_result() {
    let done = r#"{"event":"result","result":{"response":" fixed it ","conversation_id":"c1"}}"#;
    assert_eq!(recovery_result("agy", done, ""), "fixed it");
    let partial = [
        r#"{"event":"init","conversation_id":"c1"}"#,
        r#"{"event":"step_update","step_update":{"step_type":"agent_response","text_delta":"half an answer"}}"#,
    ]
    .join("
");
    assert_eq!(recovery_result("agy", &partial, "x"), "half an answer");
    assert_eq!(
        recovery_result("agy", "garbage", "denied"),
        format!(
            "{}
denied",
            bot::agy::stream::ERROR_PREFIX
        )
    );
}

/// Both streams empty beats the per-backend parsers: every backend gets the one notice.
#[test]
fn recovery_of_empty_output_is_the_same_notice_for_every_backend() {
    for backend in ["claude", "agy", "anvil"] {
        assert_eq!(
            recovery_result(
                backend, "  ", "
"
            ),
            recovery_empty(),
            "{backend}"
        );
    }
}

// ---- rig ----

/// Wraps the shared fake; records reactions.
struct Recorder {
    fake: Arc<Fake>,
    reactions: Mutex<Vec<(u64, String, bool)>>,
}

impl Discord for Recorder {
    fn send<'a>(
        &'a self,
        channel: Id<ChannelMarker>,
        message: &'a Message,
    ) -> Fut<'a, Id<MessageMarker>> {
        self.fake.send(channel, message)
    }
    fn edit<'a>(&'a self, target: MessageRef, edit: &'a Edit) -> Fut<'a, ()> {
        self.fake.edit(target, edit)
    }
    fn delete(&self, target: MessageRef) -> Fut<'_, ()> {
        self.fake.delete(target)
    }
    fn channel_state(&self, channel: Id<ChannelMarker>) -> Fut<'_, ChannelState> {
        self.fake.channel_state(channel)
    }
    fn defer_update<'a>(&'a self, interaction: &'a Interaction) -> Fut<'a, ()> {
        self.fake.defer_update(interaction)
    }
    fn edit_original<'a>(&'a self, interaction: &'a Interaction, edit: &'a Edit) -> Fut<'a, ()> {
        self.fake.edit_original(interaction, edit)
    }
    fn message_ids(
        &self,
        channel: Id<ChannelMarker>,
        before: Option<Id<MessageMarker>>,
        limit: u16,
    ) -> Fut<'_, Vec<Id<MessageMarker>>> {
        self.fake.message_ids(channel, before, limit)
    }
    fn delete_messages<'a>(
        &'a self,
        channel: Id<ChannelMarker>,
        messages: &'a [Id<MessageMarker>],
    ) -> Fut<'a, ()> {
        self.fake.delete_messages(channel, messages)
    }
    fn threads(&self, channel: Id<ChannelMarker>) -> Fut<'_, Vec<ThreadInfo>> {
        self.fake.threads(channel)
    }
    fn delete_channel(&self, channel: Id<ChannelMarker>) -> Fut<'_, ()> {
        self.fake.delete_channel(channel)
    }
    fn create_thread_from_message<'a>(
        &'a self,
        target: MessageRef,
        name: &'a str,
    ) -> Fut<'a, Id<ChannelMarker>> {
        self.fake.create_thread_from_message(target, name)
    }
    fn thread_parent(&self, channel: Id<ChannelMarker>) -> Fut<'_, Option<Id<ChannelMarker>>> {
        self.fake.thread_parent(channel)
    }
    fn update_channel_name<'a>(&'a self, channel: Id<ChannelMarker>, name: &'a str) -> Fut<'a, ()> {
        self.fake.update_channel_name(channel, name)
    }
    fn channel_message(&self, target: MessageRef) -> Fut<'_, ()> {
        self.fake.channel_message(target)
    }
    fn react<'a>(&'a self, target: MessageRef, emoji: &'a str, on: bool) -> Fut<'a, ()> {
        self.reactions
            .lock()
            .unwrap()
            .push((target.message.get(), emoji.to_owned(), on));
        Box::pin(async { Ok(()) })
    }
}

/// Scripted replies (then "done"); records calls and peak concurrency.
#[derive(Default)]
struct FakeBackend {
    /// The job id `held_job` answers (`job_hold`); `None` = every prompt runs.
    held: Mutex<Option<String>>,
    replies: Mutex<VecDeque<String>>,
    calls: Mutex<Vec<(String, String, u64)>>,
    busy: AtomicUsize,
    peak: AtomicUsize,
    hold: Mutex<Duration>,
    rules: Mutex<String>,
    prime: Mutex<Vec<String>>,
    memory: Mutex<Option<Arc<MemoryUi>>>,
    preferences: Mutex<Option<Arc<Preferences>>>,
    goals: Mutex<Option<Arc<Goals>>>,
    gates: Mutex<Option<Arc<bot::gate::GateStore>>>,
    suffix: Mutex<String>,
    suffix_calls: Mutex<Vec<(String, bool)>>,
    feed: Mutex<Option<Arc<Feed>>>,
    asks: Mutex<Vec<serde_json::Value>>,
    chips: Mutex<Vec<bot::claude::stream::FollowupChip>>,
    /// One chip batch per turn (`take_followups` pops the next batch first).
    chip_batches: Mutex<VecDeque<Vec<bot::claude::stream::FollowupChip>>>,
    files: Mutex<Vec<(String, String)>>,
    /// A `browser_setup install` request the turn left (`take_bsk_request`): (reason, bsk_path).
    bsk_request: Mutex<Option<(String, String)>>,
    /// A `schedule_wakeup` request the turn left (`take_wakeup_request`): (task id, why).
    wakeup_request: Mutex<Option<(i64, String)>>,
    trip: Mutex<Option<bot::self_repair::Tripped>>,
    lounge: Mutex<Option<Arc<bot::lounge::Lounge>>>,
    /// The turn-usage ledger (`RunBackend::ledger`); `None` = no ledger.
    ledger: Mutex<Option<Arc<bot::turn_usage::Ledger>>>,
    /// Runs inside `run` (mid-turn side effects, e.g. the thread closing).
    on_run: Mutex<Option<Box<dyn Fn() + Send + Sync>>>,
    /// The post-turn rule check trailer (`Some` = on).
    rule_trailer: Mutex<Option<String>>,
    /// The post-turn background check (sloppy guard + verify gate).
    post_check: Mutex<Option<Arc<PostTurn>>>,
    /// The (model, effort) the badge shows.
    pick: Mutex<(Option<String>, Option<String>, Option<String>)>,
    /// The token record the run leaves for the experience row.
    tokens: Mutex<serde_json::Value>,
    /// The limits and the turn stats the summary card shows.
    usage: Mutex<Option<bot::claude::usage::Limits>>,
    stats: Mutex<Option<bot::turn_usage::TurnStats>>,
    /// `AUTO_FOLLOWUP` off.
    followup_off: AtomicBool,
    /// `[saengharness] auto_chip_max_turns|hours`; `None` = the defaults.
    auto_limits: Mutex<Option<bot::auto_chip::Limits>>,
    /// `[saengharness] multi_item_plan` off.
    multi_item_off: AtomicBool,
    /// The thread's pinned skills (`RunBackend::active_skills`).
    skills: Mutex<Option<Vec<String>>>,
    /// The policy violations the next turns leave (`take_violation`, one per turn).
    violations: Mutex<VecDeque<bot::orchestrator::TurnViolations>>,
    /// `RunBackend::agent_mode` (O.M7b); default direct.
    mode: Mutex<bot::orchestrator::Mode>,
    /// `[thread_settings] enabled` (`RunBackend::thread_settings_enabled`); default off.
    settings_on: AtomicBool,
    /// Set: `agent_mode` reads the thread's stored pick here like `Backends::agent_mode`
    /// (`thread_settings::resolve` with the orchestrator switch on).
    settings_db: Mutex<Option<Arc<SessionStore>>>,
    /// `RunBackend::ask_child`: the answer per child name (`Err` = the run failed) ...
    child_replies: Mutex<std::collections::HashMap<String, Result<String, String>>>,
    /// ... and the (role, prompt) of every child asked, in order.
    child_calls: Mutex<Vec<(String, String)>>,
}

impl RunBackend for FakeBackend {
    fn take_violation(&self, _channel_id: u64) -> Option<bot::orchestrator::TurnViolations> {
        self.violations.lock().unwrap().pop_front()
    }
    fn held_job(&self, _prompt: &str, _channel_id: u64) -> Option<String> {
        self.held.lock().unwrap().clone()
    }
    fn run(&self, backend: &str, prompt: &str, channel_id: u64, _job_id: &str) -> String {
        let now = self.busy.fetch_add(1, Ordering::SeqCst) + 1;
        self.peak.fetch_max(now, Ordering::SeqCst);
        self.calls
            .lock()
            .unwrap()
            .push((backend.into(), prompt.into(), channel_id));
        std::thread::sleep(*self.hold.lock().unwrap());
        if let Some(on_run) = &*self.on_run.lock().unwrap() {
            on_run();
        }
        self.busy.fetch_sub(1, Ordering::SeqCst);
        self.replies
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| "done".into())
    }
    fn rules_text(&self) -> String {
        self.rules.lock().unwrap().clone()
    }
    fn prime_sections(&self, _backend: &str) -> Vec<String> {
        self.prime.lock().unwrap().clone()
    }
    fn memory(&self) -> Option<Arc<MemoryUi>> {
        self.memory.lock().unwrap().clone()
    }
    fn preferences(&self) -> Option<Arc<Preferences>> {
        self.preferences.lock().unwrap().clone()
    }
    fn goals(&self) -> Option<Arc<Goals>> {
        self.goals.lock().unwrap().clone()
    }
    fn gates(&self) -> Option<Arc<bot::gate::GateStore>> {
        self.gates.lock().unwrap().clone()
    }
    fn memory_suffix(&self, prompt: &str, _cid: u64, new_thread: bool, _job_id: &str) -> String {
        self.suffix_calls
            .lock()
            .unwrap()
            .push((prompt.to_owned(), new_thread));
        self.suffix.lock().unwrap().clone()
    }

    fn feed(&self) -> Option<Arc<Feed>> {
        self.feed.lock().unwrap().clone()
    }
    fn active_skills(&self, _channel_id: u64) -> Option<Vec<String>> {
        self.skills.lock().unwrap().clone()
    }
    fn take_turn_tokens(&self, _job_id: &str) -> serde_json::Value {
        self.tokens.lock().unwrap().take()
    }
    fn take_asks(&self, _channel_id: u64) -> Vec<serde_json::Value> {
        std::mem::take(&mut *self.asks.lock().unwrap())
    }
    fn take_followups(&self, _channel_id: u64) -> Vec<bot::claude::stream::FollowupChip> {
        let next = self.chip_batches.lock().unwrap().pop_front();
        next.unwrap_or_else(|| std::mem::take(&mut *self.chips.lock().unwrap()))
    }
    fn take_sent_files(&self, _channel_id: u64) -> Vec<(String, String)> {
        std::mem::take(&mut *self.files.lock().unwrap())
    }
    fn take_trip(&self, _job_id: &str) -> Option<bot::self_repair::Tripped> {
        self.trip.lock().unwrap().take()
    }
    fn lounge(&self) -> Option<Arc<bot::lounge::Lounge>> {
        self.lounge.lock().unwrap().clone()
    }
    fn ledger(&self) -> Option<Arc<bot::turn_usage::Ledger>> {
        self.ledger.lock().unwrap().clone()
    }
    fn take_bsk_request(&self, _channel_id: u64) -> Option<(String, String)> {
        self.bsk_request.lock().unwrap().take()
    }
    fn take_wakeup_request(&self, _channel_id: u64) -> Option<(i64, String)> {
        self.wakeup_request.lock().unwrap().take()
    }
    fn rule_check_trailer(&self) -> Option<String> {
        self.rule_trailer.lock().unwrap().clone()
    }
    fn post_check(&self) -> Option<Arc<PostTurn>> {
        self.post_check.lock().unwrap().clone()
    }
    fn auto_followup(&self) -> bool {
        !self.followup_off.load(Ordering::SeqCst)
    }
    fn auto_chip_limits(&self) -> bot::auto_chip::Limits {
        self.auto_limits.lock().unwrap().unwrap_or_default()
    }
    fn multi_item_plan(&self) -> bool {
        !self.multi_item_off.load(Ordering::SeqCst)
    }
    fn agent_mode(&self, backend: &str, channel_id: u64) -> bot::orchestrator::Mode {
        match &*self.settings_db.lock().unwrap() {
            Some(db) => {
                let stored = db
                    .with_db(|c| bot::thread_settings::load(c, channel_id))
                    .and_then(|s| s.mode);
                bot::thread_settings::resolve(stored, true, backend, false, true)
            }
            None => *self.mode.lock().unwrap(),
        }
    }
    fn thread_settings_enabled(&self) -> bool {
        self.settings_on.load(Ordering::SeqCst)
    }
    fn ask_child(
        &self,
        _backend: &str,
        _channel_id: u64,
        _job_id: &str,
        child: &bot::llm_feedback::Child,
        prompt: &str,
    ) -> Result<String, String> {
        self.child_calls
            .lock()
            .unwrap()
            .push((child.role.clone(), prompt.to_owned()));
        self.child_replies
            .lock()
            .unwrap()
            .remove(&child.name)
            .unwrap_or_else(|| Err("no scripted reply".into()))
    }
    fn badge_pick(
        &self,
        _backend: &str,
        _channel_id: u64,
    ) -> (Option<String>, Option<String>, Option<String>) {
        self.pick.lock().unwrap().clone()
    }
    fn usage_limits(&self, _backend: &str, _channel_id: u64) -> Option<bot::claude::usage::Limits> {
        self.usage.lock().unwrap().clone()
    }
    fn take_turn_stats(&self, _job_id: &str) -> Option<bot::turn_usage::TurnStats> {
        self.stats.lock().unwrap().take()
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

struct Rig {
    fake: Arc<Fake>,
    rec: Arc<Recorder>,
    backend: Arc<FakeBackend>,
    jobs: Arc<Jobs>,
    tmp: crate::scratch::Scratch,
}

fn open(dir: &Path) -> rusqlite::Connection {
    common::store::open(&dir.join("bot.db"), &[bot::MIGRATIONS]).unwrap()
}

fn rig(replies: &[&str]) -> Rig {
    rig_owned(replies, None)
}

/// [`rig`] whose `Out` knows the owner id (so `notify` and `Out::ping` mention it).
fn rig_owned(replies: &[&str], owner: Option<u64>) -> Rig {
    rig_in(crate::scratch::Scratch::new(), replies, owner)
}

/// [`rig_owned`] on an existing data dir (`tmp`): a restart over the same bot.db.
fn rig_in(tmp: crate::scratch::Scratch, replies: &[&str], owner: Option<u64>) -> Rig {
    let fake = Fake::new();
    let rec = Arc::new(Recorder {
        fake: fake.clone(),
        reactions: Mutex::default(),
    });
    let out = Out::new(rec.clone(), redactor()).with_owner(owner.map(Id::new));
    let queue = EditQueue::new(out, timing());
    let backend = Arc::new(FakeBackend::default());
    backend
        .replies
        .lock()
        .unwrap()
        .extend(replies.iter().map(|r| r.to_string()));
    let shared = Shared {
        procs: Arc::new(JobProcs::default()),
        phases: Arc::new(JobPhases::new()),
        sessions: Arc::new(SessionStore::new(tmp.path(), "claude", open(tmp.path()))),
        live: LiveProgress::new(open(tmp.path()), Settings::default(), queue.clone()),
        snapshots: Arc::new(Snapshots::default()),
        pending: Arc::new(Pending::new(open(tmp.path()))),
    };
    let jobs = Jobs::new(Parts {
        shared,
        backend: backend.clone(),
        queue,
        outbox: Arc::new(Outbox::new(open(tmp.path()))),
        cards: Arc::new(Cards::new(open(tmp.path()))),
        download: Arc::new(NoDownload),
        limits: Limits::default(),
    });
    Rig {
        tmp,
        fake,
        rec,
        backend,
        jobs,
    }
}

fn asked(id: u64) -> MessageRef {
    MessageRef {
        channel: Id::new(CID),
        message: Id::new(id),
    }
}

fn job(prompt: &str, message: Option<u64>) -> Job {
    Job {
        channel: Id::new(CID),
        prompt: prompt.into(),
        message: message.map(asked),
        new_thread: false,
        repo: None,
        backend: None,
        kind: bot::dispatch::TurnKind::Owner,
    }
}

/// The feedback ask as `!feedback` and the card button start it (`TurnKind::FeedbackAsk`).
fn feedback_job(message: Option<u64>) -> Job {
    Job {
        kind: bot::dispatch::TurnKind::FeedbackAsk,
        ..job(bot::llm_feedback::ASK_PROMPT, message)
    }
}

/// Until no job runs in [`CID`].
async fn settle(jobs: &Jobs) {
    for _ in 0..2000 {
        tokio::task::yield_now().await;
        if !jobs.is_running(CID) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("jobs never settled");
}

/// The job summary card (`✅ Job <id>` / `❌ Job <id>` embed).
fn is_summary((_, m): &(u64, Message)) -> bool {
    m.embeds.iter().any(|e| {
        e.title
            .as_deref()
            .is_some_and(|t| t.starts_with("✅ Job ") || t.starts_with("❌ Job "))
    })
}

impl Rig {
    fn sent(&self) -> Vec<String> {
        self.fake.lock().sent_contents()
    }
    /// The summary card's embed; panics when none was sent.
    fn summary(&self) -> twilight_model::channel::message::Embed {
        let state = self.fake.lock();
        let (_, m) = state
            .sent
            .iter()
            .find(|m| is_summary(m))
            .expect("summary sent");
        m.embeds[0].clone()
    }
    /// The answer text: the message right after the summary card (`None` = no card).
    fn answer(&self) -> Option<String> {
        let state = self.fake.lock();
        let at = state.sent.iter().position(is_summary)?;
        Some(
            state
                .sent
                .get(at + 1)
                .map(|(_, m)| m.content.clone())
                .unwrap_or_default(),
        )
    }
    fn reactions(&self) -> Vec<(u64, String, bool)> {
        self.rec.reactions.lock().unwrap().clone()
    }
    /// The prompts the backend got, without the `<send_file>` line every non-harness turn carries
    /// (design send-file-all-backends F2); `raw_prompts` keeps it for the ordering tests. A
    /// prompt whose only block was that line reads as the owner's text alone (no `[Task]` label,
    /// no empty `[Harness context ...]` section).
    fn prompts(&self) -> Vec<String> {
        self.raw_prompts()
            .into_iter()
            .map(|p| without_file_line(&p))
            .collect()
    }
    fn raw_prompts(&self) -> Vec<String> {
        self.backend
            .calls
            .lock()
            .unwrap()
            .iter()
            .map(|c| c.1.clone())
            .collect()
    }
}

// ---- new thread: prime + language anchor (`_prime_new_thread`) ----

/// `p` without the `<send_file>` block and the `[Task]` label, so the owner's text leads; a
/// section left empty collapses to the owner's text alone.
fn without_file_line(p: &str) -> String {
    use bot::jobs::{HARNESS_CONTEXT_HEADER, TASK_HEADER};
    let p = p.replace(&format!("\n\n{}", common::send_file::PROMPT_LINE), "");
    let p = p.strip_prefix(&format!("{TASK_HEADER}\n")).unwrap_or(&p);
    p.strip_suffix(&format!("\n\n{HARNESS_CONTEXT_HEADER}"))
        .unwrap_or(p)
        .to_owned()
}

/// The owner's part of a rendered prompt: the text before the `[Harness context ...]` section.
fn owner_part(p: &str) -> &str {
    let p = p
        .strip_prefix(&format!("{}\n", bot::jobs::TASK_HEADER))
        .unwrap_or(p);
    p.split(&format!("\n\n{}", bot::jobs::HARNESS_CONTEXT_HEADER))
        .next()
        .unwrap_or(p)
}

/// A non-harness turn as `Jobs` renders it: `[Task]` + `owner`, then the context section with
/// `blocks` around the `<send_file>` line (design prompt-injections step 1, fixed order: the
/// blocks named before `send_file` in `before`, the rest in `after`).
fn rendered(owner: &str, before: &[&str], after: &[&str]) -> String {
    let mut blocks: Vec<&str> = before.to_vec();
    blocks.push(common::send_file::PROMPT_LINE);
    blocks.extend(after);
    format!(
        "{}\n{owner}\n\n{}\n\n{}",
        bot::jobs::TASK_HEADER,
        bot::jobs::HARNESS_CONTEXT_HEADER,
        blocks.join("\n\n")
    )
}

const RULES: &str = "### Project rules

## AGENTS.md
be terse";

fn new_thread(prompt: &str) -> Job {
    Job {
        new_thread: true,
        ..job(prompt, Some(900))
    }
}

#[tokio::test]
async fn a_new_thread_is_primed_then_its_first_turn_ends_with_the_language_anchor() {
    let r = rig(&["ack", "hello owner"]);
    r.backend.prime.lock().unwrap().push(RULES.into());
    r.jobs.start(new_thread("hi"), 0);
    settle(&r.jobs).await;
    let anchor = reply_language_directive("Thai");
    let prompts = r.prompts();
    assert_eq!(prompts.len(), 2, "{prompts:?}");
    assert_eq!(
        Some(prompts[0].clone()),
        new_thread_priming_text(&[RULES.to_owned()], "Thai")
    );
    assert!(prompts[0].starts_with(&anchor) && prompts[0].ends_with(&anchor));
    assert!(prompts[0].contains(RULES), "{}", prompts[0]);
    assert_eq!(r.raw_prompts()[1], rendered("hi", &[], &[&anchor]));
    let sent = r.sent();
    assert!(sent.iter().all(|s| !s.contains("ack")), "{sent:?}");
    assert!(sent.iter().any(|s| s.ends_with("hello owner")), "{sent:?}");
    // The transcript keeps the owner's message alone (owner 2026-11-07), not the anchored prompt.
    let transcript = r.jobs.shared().sessions.load_transcript(CID);
    assert_eq!(transcript[0].prompt, "hi");
}

/// 2026-10-29 jobs 15863ac1 / 6c77719c: a harness model took the separate "acknowledge only"
/// prime as a task (resumed old work, ran tools for 8+ min, no watchdog), holding the thread.
#[tokio::test]
async fn a_new_harness_thread_folds_the_rules_into_its_first_turn_without_a_prime_call() {
    let r = rig(&["hello owner"]);
    r.backend.prime.lock().unwrap().push(RULES.into());
    r.jobs.start(
        Job {
            backend: Some("anvil"),
            ..new_thread("hi")
        },
        0,
    );
    settle(&r.jobs).await;
    let anchor = reply_language_directive("Thai");
    let prompts = r.prompts();
    assert_eq!(prompts.len(), 1, "{prompts:?}");
    let first = &prompts[0];
    assert!(first.contains(RULES), "{first}");
    assert!(!first.contains("don't do anything else"), "{first}");
    // The folded rules alone sit before `[Task]`; the anchor stays the last line.
    let task = first.find(bot::jobs::TASK_HEADER).expect("task label");
    assert!(first[..task].contains(RULES), "{first}");
    assert!(
        first[task..].starts_with(&format!(
            "{}\nhi\n\n{}",
            bot::jobs::TASK_HEADER,
            bot::jobs::HARNESS_CONTEXT_HEADER
        )),
        "{first}"
    );
    assert!(first.ends_with(&anchor), "{first}");
}

#[tokio::test]
async fn the_memory_suffix_sits_between_the_prompt_and_the_language_anchor() {
    let r = rig(&[]);
    *r.backend.suffix.lock().unwrap() = "MEM".into();
    r.jobs.start(new_thread("hi"), 0);
    settle(&r.jobs).await;
    let anchor = reply_language_directive("Thai");
    assert_eq!(r.raw_prompts(), [rendered("hi", &["MEM"], &[&anchor])]);
    // The suffix is built from the bare prompt.
    assert_eq!(
        *r.backend.suffix_calls.lock().unwrap(),
        [("hi".to_owned(), true)]
    );
}

#[tokio::test]
async fn a_resumed_turn_gets_the_memory_suffix_without_the_anchor() {
    let r = rig(&[]);
    *r.backend.suffix.lock().unwrap() = "MEM".into();
    r.jobs.start(job("again", Some(901)), 0);
    settle(&r.jobs).await;
    assert_eq!(r.raw_prompts(), [rendered("again", &["MEM"], &[])]);
    assert_eq!(
        *r.backend.suffix_calls.lock().unwrap(),
        [("again".to_owned(), false)]
    );
}

#[tokio::test]
async fn an_empty_memory_suffix_leaves_the_prompt_alone() {
    let r = rig(&[]);
    r.jobs.start(job("plain", Some(902)), 0);
    settle(&r.jobs).await;
    assert_eq!(r.prompts(), ["plain".to_owned()]);
}

#[tokio::test]
async fn a_new_thread_without_sections_skips_the_prime_but_keeps_the_anchor() {
    let r = rig(&[]);
    r.jobs.start(new_thread("hi"), 0);
    settle(&r.jobs).await;
    let anchor = reply_language_directive("Thai");
    assert_eq!(r.raw_prompts(), [rendered("hi", &[], &[&anchor])]);
}

#[tokio::test]
async fn an_old_thread_is_neither_primed_nor_anchored() {
    let r = rig(&[]);
    r.backend.prime.lock().unwrap().push(RULES.into());
    r.jobs.start(job("hi", Some(900)), 0);
    settle(&r.jobs).await;
    assert_eq!(r.prompts(), ["hi"]);
}

// ---- consumer ----

#[tokio::test]
async fn a_job_reacts_answers_and_records_the_turn() {
    let r = rig(&["hello owner"]);
    r.jobs.start(job("hi", Some(900)), 0);
    settle(&r.jobs).await;
    assert_eq!(
        r.reactions(),
        [
            (900, "⏳".to_owned(), true),
            (900, "⏳".to_owned(), false),
            (900, "✅".to_owned(), true)
        ]
    );
    assert_eq!(r.answer().as_deref(), Some("hello owner"));
    let summary = r.summary().description.unwrap();
    assert!(summary.starts_with("🤖 Claude"), "{summary}");
    let transcript = r.jobs.shared().sessions.load_transcript(CID);
    assert_eq!(transcript.len(), 1);
    assert_eq!(transcript[0].prompt, "hi");
    assert!(Pending::new(open(r.tmp.path())).load_all().is_empty());
}

#[tokio::test]
async fn the_obs_marker_line_is_stripped_from_the_posted_text() {
    let r = rig(&["hello owner\nSAENGHARNESS_OBS {\"title\":\"t\",\"summary\":\"s\"}"]);
    r.jobs.start(job("hi", Some(900)), 0);
    settle(&r.jobs).await;
    assert_eq!(r.answer().as_deref(), Some("hello owner"));
    let transcript = r.jobs.shared().sessions.load_transcript(CID);
    assert!(!transcript[0].result.contains("SAENGHARNESS_OBS"));
}

// ---- update drain (docs/update.md) ----

#[tokio::test]
async fn a_job_started_while_draining_parks_and_replays_after_a_reopen() {
    let r = rig(&["after the update"]);
    let queue = Arc::new(bot::update::Queue::new(open(r.tmp.path())));
    r.jobs.begin_drain(queue);
    assert!(r.jobs.draining());
    r.jobs.start(job("parked prompt", Some(901)), 2);
    settle(&r.jobs).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(
        r.prompts().is_empty(),
        "ran while draining: {:?}",
        r.prompts()
    );
    assert!(
        r.sent().iter().any(|s| s.contains("⏸️")),
        "no parked notice: {:?}",
        r.sent()
    );
    // The successor: a fresh queue on the same db replays the job, attempt kept.
    let successor = rig(&["after the update"]);
    let reopened = bot::update::Queue::new(open(r.tmp.path()));
    assert_eq!(successor.jobs.replay(&reopened), 1);
    settle(&successor.jobs).await;
    assert_eq!(successor.prompts().len(), 1);
    assert!(successor.prompts()[0].contains("parked prompt"));
    assert_eq!(reopened.take_all().unwrap().len(), 0);
}

#[tokio::test]
async fn the_parked_notice_has_a_run_now_button_that_starts_that_job_on_this_exe() {
    // Owner 2026-11-13: while a build waits, the owner can force one queued message through
    // without waiting for the swap. The notice carries ✅; `run_parked(row)` takes that row out
    // of the queue and starts it here; the rest stay parked; a second press finds nothing.
    let r = rig(&["ran now", "never"]);
    let queue = Arc::new(bot::update::Queue::new(open(r.tmp.path())));
    r.jobs.begin_drain(queue.clone());
    r.jobs.start(job("urgent one", Some(901)), 0);
    r.jobs.start(job("can wait", Some(902)), 0);
    settle(&r.jobs).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    let (custom_id, row) = {
        let state = r.fake.lock();
        let (_, notice) = state
            .sent
            .iter()
            .find(|(_, m)| m.content.contains("⏸️"))
            .expect("parked notice");
        let id = fake::button_ids(&notice.components)
            .into_iter()
            .find(|id| id.contains(bot::update::KIND))
            .expect("a ✅ run-now button on the parked notice");
        let row = bot::update::parse_click(&id).expect("row id in the button");
        (id, row)
    };
    assert!(custom_id.starts_with(bot::cards::PREFIX), "{custom_id}");
    assert!(r.jobs.run_parked(row), "first press starts the job");
    settle(&r.jobs).await;
    assert_eq!(r.prompts(), vec!["urgent one".to_owned()]);
    assert!(r.jobs.draining(), "one forced job does not end the drain");
    assert!(!r.jobs.run_parked(row), "second press finds nothing");
    let left = queue.take_all().unwrap();
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].0.prompt, "can wait");
}

/// Owner 2026-11-18: the parked notice's ❌ takes that row out for good: the job never runs,
/// not here and not after the update; a second press and a press while not draining find nothing.
#[tokio::test]
async fn a_dropped_parked_job_never_runs() {
    let r = rig(&["never"]);
    let queue = Arc::new(bot::update::Queue::new(open(r.tmp.path())));
    assert!(r.jobs.drop_parked(1).is_none(), "not draining");
    r.jobs.begin_drain(queue.clone());
    r.jobs.start(job("cancel me", Some(903)), 0);
    settle(&r.jobs).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    let row = {
        let state = r.fake.lock();
        let (_, notice) = state
            .sent
            .iter()
            .find(|(_, m)| m.content.contains("⏸️"))
            .expect("parked notice");
        let id = fake::button_ids(&notice.components)
            .into_iter()
            .find(|id| id.contains(bot::update::DROP_KIND))
            .expect("a ❌ cancel button on the parked notice");
        bot::update::parse_drop(&id).expect("row id")
    };
    let dropped = r.jobs.drop_parked(row).expect("first press drops it");
    assert_eq!(dropped.prompt, "cancel me");
    assert!(
        r.jobs.drop_parked(row).is_none(),
        "second press finds nothing"
    );
    assert_eq!(r.jobs.end_drain(), 0, "nothing left to replay");
    settle(&r.jobs).await;
    assert!(r.prompts().is_empty(), "the dropped job never ran");
}

#[tokio::test]
async fn ending_the_drain_starts_the_parked_jobs_here() {
    let r = rig(&["ran"]);
    r.jobs
        .begin_drain(Arc::new(bot::update::Queue::new(open(r.tmp.path()))));
    r.jobs.start(job("wait for me", None), 0);
    assert!(r.prompts().is_empty());
    assert_eq!(r.jobs.end_drain(), 1);
    assert!(!r.jobs.draining());
    settle(&r.jobs).await;
    assert_eq!(r.prompts().len(), 1);
    assert_eq!(r.jobs.end_drain(), 0);
}

#[tokio::test]
async fn the_summary_card_names_the_pick_and_the_connecting_card_shows_it_too() {
    let r = rig(&["hello owner"]);
    *r.backend.pick.lock().unwrap() = (
        Some("opus".into()),
        Some("medium".into()),
        Some("som...lse@example.com - .claude-2".into()),
    );
    let repo = r.tmp.path().join(".claude");
    std::fs::create_dir_all(&repo).unwrap();
    r.jobs
        .shared()
        .sessions
        .save_pending_repo(CID, repo.to_str().unwrap());
    r.jobs.start(job("hi", Some(900)), 0);
    settle(&r.jobs).await;
    // No repo folder: the card names backend, model, effort and account only.
    let summary = r.summary().description.unwrap();
    assert!(
        summary.starts_with(
            "🤖 Claude ▸ Opus 5.5 ▸ 🎚️ Medium\n👤 som...lse@example.com · 📁 .claude-2 · ⏱️ "
        ),
        "{summary}"
    );
    assert_eq!(r.answer().as_deref(), Some("hello owner"));
    // The ⏳ card (owner 2026-11-03): author `working()`, its `⏳ Job` field opens with the same
    // model + account lines as the summary card (live progress off: the bare content line).
    let working = bot::live_progress::working();
    let first = r.fake.lock().sent[0].1.clone();
    match first.embeds.first() {
        Some(card) => {
            assert_eq!(card.author.as_ref().map(|a| a.name.as_str()), Some(working));
            let field = &card.fields[0];
            assert!(field.name.starts_with("⏳ Job "), "{field:?}");
            assert!(
                field.value.starts_with(
                    "🤖 Claude ▸ Opus 5.5 ▸ 🎚️ Medium
👤 som...lse@example.com · 📁 .claude-2 · ⏱️ 0s"
                ),
                "{field:?}"
            );
        }
        None => assert!(first.content.ends_with(working), "{first:?}"),
    }
}

/// Owner 2026-10-31: a job queued behind a running one in the same thread posted every sub
/// agent's `❌ … stopped` line a second time; only the job holding the channel watches them.
#[tokio::test]
async fn a_queued_job_does_not_post_the_running_jobs_sub_agent_lines() {
    let r = rig(&["first", "second"]);
    *r.backend.hold.lock().unwrap() = Duration::from_millis(2500);
    let agent = r
        .tmp
        .path()
        .join("sessions")
        .join(CID.to_string())
        .join("agents")
        .join("w1");
    *r.backend.on_run.lock().unwrap() = Some(Box::new(move || {
        std::fs::create_dir_all(&agent).unwrap();
        let events = agent.join("events.jsonl");
        if !events.exists() {
            std::fs::write(
                events,
                "{\"type\":\"start\"}\n{\"type\":\"agent_exit\",\"code\":null,\"killed\":true}\n",
            )
            .unwrap();
        }
    }));
    let harness = |prompt| Job {
        backend: Some("anvil"),
        ..job(prompt, Some(900))
    };
    r.jobs.start(harness("one"), 0);
    r.jobs.start(harness("two"), 0);
    settle(&r.jobs).await;
    let lines: Vec<String> = r
        .sent()
        .into_iter()
        .filter(|s| s.starts_with("❌ sub agent `w1`"))
        .collect();
    assert_eq!(lines.len(), 1, "{:?}", r.sent());
}

#[tokio::test]
async fn a_harness_cc_summary_carries_account_limits_tokens_and_cost() {
    let r = rig(&["hello owner"]);
    *r.backend.pick.lock().unwrap() = (
        Some("Claude · Opus 5.5".into()),
        Some("high".into()),
        Some("som...lse@example.com - .claude-2".into()),
    );
    *r.backend.usage.lock().unwrap() = Some(bot::claude::usage::Limits {
        five_hour: Some(12),
        seven_day: Some(34),
        month: None,
        scoped: None,
        resets: Default::default(),
    });
    *r.backend.stats.lock().unwrap() = Some(bot::turn_usage::TurnStats {
        tokens: common::usage::cost::Tokens {
            input: 21_200,
            output: 7_100,
            cache_read: 778_800,
            ..Default::default()
        },
        cost: Some((0.42, 3.456)),
    });
    r.jobs.start(
        Job {
            backend: Some("anvil"),
            ..job("hi", Some(900))
        },
        0,
    );
    settle(&r.jobs).await;
    let summary = r.summary().description.unwrap();
    assert!(
        !summary.contains("\n\n\n"),
        "one blank line between groups: {summary}"
    );
    let (head, stats) = summary
        .split_once("\n\n⬆️🔥")
        .map(|(head, stats)| (format!("{head}\n"), format!("⬆️🔥{stats}")))
        .expect("token lines");
    let (head, stats) = (head.as_str(), stats.as_str());
    assert!(
        head.starts_with(
            "🤖 Anvil ▸ Claude ▸ Opus 5.5 ▸ 🎚️ High\n👤 som...lse@example.com · 📁 .claude-2 · ⏱️ "
        ),
        "{summary}"
    );
    // Owner 2026-11-21: the token group says `—` when no cache-write counter arrived, and the
    // `⚡` rate line needs a clock — a fake job that settles in 0 s has none.
    assert!(
        stats.starts_with("⬆️🔥 `21.2k` · ⬆️💾 —\n⬇️🔥 `\u{a0}7.1k` · ⬇️💾 `778.8k`\n"),
        "{stats}"
    );
    assert!(!stats.contains('⚡'), "0 s, no rate: {stats}");
    let meter = stats
        .split("\n\n⏳ 5h ")
        .nth(1)
        .expect("meter group after the token lines");
    assert_eq!(
        meter,
        "▰▱▱▱▱▱▱▱▱▱ 12%\n📅 7d ▰▰▰▱▱▱▱▱▱▱ 34%\n💵 $0.4200 · Σ $3.46"
    );
    assert_eq!(r.answer().as_deref(), Some("hello owner"));
}

#[tokio::test]
async fn an_ask_turn_posts_the_ask_card_and_keeps_only_the_answer_text() {
    let ask = serde_json::json!({"type": "ask_user", "questions": [{"question": "Which?", "options": [{"label": "fast"}, {"label": "safe"}]}]});
    let reply = format!(
        "pick one

{}",
        bot::cards::format_ask_user_block(std::slice::from_ref(&ask))
    );
    let r = rig(&[&reply]);
    *r.backend.asks.lock().unwrap() = vec![ask];
    r.jobs.start(job("hi", Some(900)), 0);
    settle(&r.jobs).await;
    let answer = r.answer();
    let answer = answer.expect("answer sent");
    assert!(answer.ends_with("pick one"), "{answer}");
    let cards: Vec<String> = r
        .fake
        .lock()
        .sent
        .iter()
        .map(|(_, m)| format!("{:?}", m.components))
        .filter(|c| c.contains("saengharness:ask:"))
        .collect();
    assert_eq!(cards.len(), 1, "{cards:?}");
    assert!(cards[0].contains("Which?") && cards[0].contains("saengharness:ask:1"));
}

#[tokio::test]
async fn sent_file_uploads_follow_the_answer_and_a_gone_file_is_one_notice() {
    let r = rig(&["here is the report"]);
    let report = r.tmp.path().join("report.md");
    std::fs::write(
        &report,
        "# Report
all green
",
    )
    .unwrap();
    let gone = r.tmp.path().join("gone.txt");
    *r.backend.files.lock().unwrap() = vec![
        (
            report.to_string_lossy().into_owned(),
            "weekly report".into(),
        ),
        (gone.to_string_lossy().into_owned(), String::new()),
    ];
    r.jobs.start(job("send me the report", Some(900)), 0);
    settle(&r.jobs).await;
    let state = r.fake.lock();
    let answer = state.sent.iter().position(is_summary).expect("answer sent");
    let upload = state
        .sent
        .iter()
        .position(|(_, m)| !m.files.is_empty())
        .expect("file posted");
    assert!(upload > answer, "file before the answer");
    let (ch, m) = &state.sent[upload];
    assert_eq!(*ch, CID);
    assert_eq!(m.content, "weekly report");
    assert_eq!(m.files[0].name, "report.md");
    assert_eq!(
        m.files[0].bytes,
        b"# Report
all green
"
    );
    assert!(
        state
            .sent
            .iter()
            .any(|(_, m)| m.content.starts_with("⚠️ ส่งไฟล์ `gone.txt` ไม่ได้:")),
        "no notice for the missing file"
    );
}

/// A turn whose `browser_setup install` left a request posts the owner's install card after
/// the answer (the pinned build, the configured target); on a host the pin does not fit, the
/// reason line instead. Never installs by itself.
#[tokio::test]
async fn a_bsk_install_request_posts_the_card_after_the_answer() {
    let r = rig(&["asked the owner"]);
    let target = r.tmp.path().join("bin").join("bsk.exe");
    *r.backend.bsk_request.lock().unwrap() =
        Some(("bsk missing".into(), target.to_string_lossy().into_owned()));
    r.jobs.start(job("open example.com", Some(900)), 0);
    settle(&r.jobs).await;
    let state = r.fake.lock();
    let answer = state.sent.iter().position(is_summary).expect("answer sent");
    let card = state
        .sent
        .iter()
        .position(|(_, m)| m.content.contains("bsk"))
        .expect("bsk card or reason sent");
    assert!(card > answer, "card before the answer");
    let m = &state.sent[card].1;
    if common::browser_status::pin_for_this_os().is_ok() {
        assert!(m.content.contains("> bsk missing"), "{}", m.content);
        assert!(
            m.content.contains(&format!("→ `{}`", target.display())),
            "{}",
            m.content
        );
        assert_eq!(m.components.len(), 1);
    } else {
        assert!(m.content.starts_with("❌ bsk install: "), "{}", m.content);
    }
    assert!(!target.exists(), "the card installs nothing");
}

#[tokio::test]
async fn a_preference_marker_is_stored_stripped_and_carded() {
    let r = rig(&[&format!(
        "noted
{} {{\"rule\": \"reply in Thai\", \"scope\": \"global\"}}",
        preference::MARKER
    )]);
    let prefs = Arc::new(Preferences::open(&r.tmp.path().join("bot.db")).unwrap());
    *r.backend.preferences.lock().unwrap() = Some(prefs.clone());
    r.jobs.start(job("from now on reply in Thai", Some(900)), 0);
    settle(&r.jobs).await;
    let answer = r.answer();
    let answer = answer.expect("answer sent");
    assert!(answer.ends_with("noted"), "{answer}");
    let stored = prefs.all().unwrap();
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].rule, "reply in Thai");
    assert_eq!(stored[0].scope, Scope::Global);
    assert_eq!(
        stored[0].source,
        Some(Source {
            channel_id: CID,
            message_id: Some(900)
        })
    );
    let state = r.fake.lock();
    let card = state
        .sent
        .iter()
        .find(|(_, m)| m.embeds.first().and_then(|e| e.title.as_deref()) == Some("📝 จดไว้แล้ว"))
        .expect("preference card sent");
    assert_eq!(card.0, CID);
    let recorded: i64 = open(r.tmp.path())
        .query_row(
            "SELECT COUNT(*) FROM cards WHERE kind = 'pref'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(recorded, 1);
}

/// A goal store on the rig's db plus a repo dir; returns the store and the repo key the bot
/// resolves for that dir.
fn goal_rig(r: &Rig) -> (Arc<Goals>, std::path::PathBuf, String) {
    let goals =
        Arc::new(Goals::open(&r.tmp.path().join("bot.db"), bot::goal::LOOP_CAP_DEFAULT).unwrap());
    *r.backend.goals.lock().unwrap() = Some(goals.clone());
    *r.backend.preferences.lock().unwrap() = Some(Arc::new(
        Preferences::open(&r.tmp.path().join("bot.db")).unwrap(),
    ));
    let repo = r.tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let key = bot::memory_ui::project_of(Some(&repo.to_string_lossy())).expect("a repo key");
    (goals, repo, key)
}

#[tokio::test]
async fn the_goal_block_and_contracts_ride_the_prompt_inside_a_repo_only() {
    let r = rig(&["ok", "ok"]);
    let (goals, repo, key) = goal_rig(&r);
    goals
        .propose(&key, "Ship the card", &["card posts".into()], "", None)
        .unwrap();
    let mut first = job("work on it", Some(900));
    first.repo = Some(repo);
    r.jobs.start(first, 0);
    settle(&r.jobs).await;
    let prompt = r.prompts().pop().expect("a prompt");
    let goal_at = prompt.find("[Repo goal").expect("goal block");
    assert!(prompt.contains("Objective: Ship the card"), "{prompt}");
    // A proposal: the draft contract (owner 2026-11-18, gate E).
    let contract_at = prompt.find(GOAL_DRAFT_CONTRACT).expect("goal contract");
    let pref_at = prompt
        .find(preference::PREF_CONTRACT)
        .expect("pref contract");
    assert!(prompt.find("work on it").unwrap() < goal_at && goal_at < contract_at);
    assert!(
        contract_at < pref_at,
        "goal contract comes before siblings'"
    );
    // No gate store wired: its contract would invite markers nobody strips.
    assert!(!prompt.contains("[Gate marker]"), "{prompt}");

    let r = rig(&["ok"]);
    goal_rig(&r);
    r.jobs.start(job("hi", Some(900)), 0);
    settle(&r.jobs).await;
    let prompt = r.prompts().pop().expect("a prompt");
    assert!(
        !prompt.contains(GOAL_MARKER),
        "no repo, no goal inject: {prompt}"
    );
}

/// Owner 2026-11-16 (gate B): an enumerated order gets the multi-item planning block after the
/// goal blocks, repo or not; a one-item prompt and the setting off get none; the stored prompt
/// keeps only the owner's words.
#[tokio::test]
async fn an_enumerated_order_rides_with_the_multi_item_block_after_the_goal_blocks() {
    let r = rig(&["ok", "ok", "ok"]);
    let (goals, repo, key) = goal_rig(&r);
    goals
        .propose(&key, "Ship the card", &["card posts".into()], "", None)
        .unwrap();
    let order = "do both\n1. fix the card\n2. write its test";
    let mut first = job(order, Some(900));
    first.repo = Some(repo);
    r.jobs.start(first, 0);
    settle(&r.jobs).await;
    let prompt = r.prompts().pop().expect("a prompt");
    let block_at = prompt
        .find(bot::multi_item::HEADER)
        .expect("multi-item block");
    assert!(
        prompt.contains("[Multi-item request (2 items; do not recount)"),
        "{prompt}"
    );
    let goal_at = prompt.find("[Repo goal").expect("goal block");
    let pref_at = prompt
        .find(preference::PREF_CONTRACT)
        .expect("pref contract");
    assert!(
        goal_at < pref_at && pref_at < block_at,
        "the planning block comes after the goal blocks: {prompt}"
    );
    assert_eq!(prompt.matches(bot::multi_item::HEADER).count(), 1);
    // The transcript keeps the owner's words only.
    assert_eq!(owner_part(&prompt), order);

    // No repo, still injected; one item, not.
    r.jobs.start(job("A. one\nB. two", Some(901)), 0);
    settle(&r.jobs).await;
    assert!(
        r.prompts().pop().unwrap().contains(bot::multi_item::HEADER),
        "no repo still gets the block"
    );
    r.jobs.start(job("1. just one", Some(902)), 0);
    settle(&r.jobs).await;
    assert!(!r.prompts().pop().unwrap().contains(bot::multi_item::HEADER));

    let r = rig(&["ok"]);
    r.backend.multi_item_off.store(true, Ordering::SeqCst);
    r.jobs.start(job(order, Some(903)), 0);
    settle(&r.jobs).await;
    assert!(
        !r.prompts().pop().unwrap().contains(bot::multi_item::HEADER),
        "setting off"
    );
}

/// Owner 2026-11-29: an enumerated order whose own words ask for sequential work reaches the
/// backend without the planning block, goal blocks or not.
#[tokio::test]
async fn a_sequential_order_gets_no_multi_item_block() {
    let r = rig(&["ok"]);
    // lang-ok: owner phrase the bot matches, test input
    let order = "ทำตามลำดับ\n1. fix the card\n2. write its test";
    r.jobs.start(job(order, Some(910)), 0);
    settle(&r.jobs).await;
    let prompt = r.prompts().pop().expect("a prompt");
    assert!(prompt.contains(order), "{prompt}");
    assert!(!prompt.contains(bot::multi_item::HEADER), "{prompt}");
}

/// O.M7b: the job reads the thread's mode once (`RunBackend::agent_mode`): an orchestrator turn
/// gets the brief form of the multi-item block and its summary card says `Orchestrator`.
#[tokio::test]
async fn an_orchestrator_turn_gets_the_brief_form_block_and_the_card_names_the_mode() {
    let order = "do both\n1. fix the card\n2. write its test";
    let r = rig(&["ok", "ok"]);
    *r.backend.mode.lock().unwrap() = bot::orchestrator::Mode::Orchestrator;
    r.jobs.start(job(order, Some(904)), 0);
    settle(&r.jobs).await;
    let prompt = r.prompts().pop().unwrap();
    assert!(
        prompt.ends_with(&bot::multi_item::block(2, true)),
        "{prompt}"
    );
    let card = r.summary().description.unwrap();
    assert!(card.starts_with("🤖 Claude ▸ 🎼 Orchestrator"), "{card}");

    let r = rig(&["ok"]);
    r.jobs.start(job(order, Some(905)), 0);
    settle(&r.jobs).await;
    let prompt = r.prompts().pop().unwrap();
    assert!(
        prompt.ends_with(&bot::multi_item::block(2, false)),
        "{prompt}"
    );
    let card = r.summary().description.unwrap();
    assert!(!card.contains("🎼"), "direct shows no mode: {card}");
}

/// O.M7c (docs/orchestrator.md#phase): an orchestrator thread's owner message opens the task
/// (`intake`, titled with its first line) and a design gate its turn opens parks it in `design`;
/// a direct thread writes no `orchestrator/turn.json`.
#[tokio::test]
async fn an_orchestrator_turn_records_the_task_phase_in_the_turn_file() {
    let gate = format!(
        "draft ready\n{} {{\"question\": \"approve design docs/designs/w.md?\", \"options\": [\"approve\", \"revise: <what>\"], \"resume_when\": \"approve starts the implementation\", \"kind\": \"orchestrator_design\"}}",
        bot::gate::MARKER
    );
    let r = rig(&["ok", &gate]);
    let gates = Arc::new(bot::gate::GateStore::new(open(r.tmp.path())));
    *r.backend.gates.lock().unwrap() = Some(gates.clone());
    *r.backend.mode.lock().unwrap() = bot::orchestrator::Mode::Orchestrator;
    let repo = r.tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let dir = bot::session::sessions_dir(r.tmp.path()).join(CID.to_string());
    let mut first = job("add a login page\nwith a form", Some(906));
    first.repo = Some(repo.clone());
    r.jobs.start(first, 0);
    settle(&r.jobs).await;
    let task = common::orchestrator_turn::read(&dir).expect("turn file written");
    assert_eq!(
        (task.title.as_str(), task.phase.as_str()),
        ("add a login page", "intake")
    );
    let mut second = job("draft it", Some(907));
    second.repo = Some(repo);
    r.jobs.start(second, 0);
    settle(&r.jobs).await;
    let task = common::orchestrator_turn::read(&dir).unwrap();
    assert_eq!(
        (
            task.title.as_str(),
            task.phase.as_str(),
            task.design_doc.as_str()
        ),
        ("add a login page", "design", "docs/designs/w.md")
    );

    let r = rig(&["ok"]);
    r.jobs.start(job("add a login page", Some(908)), 0);
    settle(&r.jobs).await;
    let dir = bot::session::sessions_dir(r.tmp.path()).join(CID.to_string());
    assert_eq!(
        common::orchestrator_turn::read(&dir),
        None,
        "direct: no task"
    );
}

#[tokio::test]
async fn an_unreadable_goal_marker_is_fed_back_and_a_backend_goal_is_not() {
    // Owner 2026-11-13: a `SAENGHARNESS_GOAL` line without a JSON object or without a `met` list
    // is quoted back on the next prompt; a backend objective (ignored by rule, not unreadable)
    // and a readable tick leave no feedback.
    let bad = format!("{GOAL_MARKER} {{\"met\": [a1]}}");
    let r = rig(&[
        &format!("planned\n{bad}"),
        &format!("next\n{GOAL_MARKER} {{\"objective\": \"Ship it\"}}"),
        "third",
    ]);
    let (_goals, repo, _key) = goal_rig(&r);
    for prompt in ["one", "two", "three"] {
        let mut j = job(prompt, Some(900));
        j.repo = Some(repo.clone());
        r.jobs.start(j, 0);
        settle(&r.jobs).await;
    }
    let prompts = r.prompts();
    assert_eq!(prompts.len(), 3, "{prompts:?}");
    assert!(
        prompts
            .iter()
            .all(|p| !p.contains(bot::marker_feedback::HEADER)),
        "{prompts:?}"
    );
    let fixes = fix_prompts(&r);
    assert_eq!(
        fixes.len(),
        1,
        "a backend objective is not unreadable: {fixes:?}"
    );
    assert!(
        fixes[0].contains(&bad) && fixes[0].contains("SAENGHARNESS_GOAL {\"met\": [\"a1\"]}"),
        "{}",
        fixes[0]
    );
    let sent = r.sent();
    assert!(
        sent.iter().all(|s| !s.contains(GOAL_MARKER)),
        "marker text reached Discord: {sent:?}"
    );
}

#[tokio::test]
async fn a_backend_goal_marker_is_stripped_and_sets_nothing() {
    // Owner 2026-10-29 (gate B): only `!goal set` sets a goal.
    let r = rig(&[&format!(
        "planned
{GOAL_MARKER} {{\"objective\": \"Ship it\", \"acceptance\": [\"tests pass\"]}}"
    )]);
    let (goals, repo, key) = goal_rig(&r);
    let mut first = job("set the goal", Some(900));
    first.repo = Some(repo);
    r.jobs.start(first, 0);
    settle(&r.jobs).await;
    let answer = r.answer();
    let answer = answer.expect("answer sent");
    assert!(answer.ends_with("planned"), "{answer}");
    assert!(!answer.contains(GOAL_MARKER), "{answer}");
    assert!(goals.get(&key).is_none(), "a backend set a goal");
    let state = r.fake.lock();
    assert!(
        !state
            .sent
            .iter()
            .any(|(_, m)| m.embeds.first().and_then(|e| e.title.as_deref()) == Some("🎯 Repo goal")),
        "no goal card for a backend proposal"
    );
}

/// A goal store on the rig's db with `cap` continuations, wired into the rig.
fn goal_rig_with(r: &Rig, cap: u32) -> Arc<Goals> {
    let goals = Arc::new(Goals::open(&r.tmp.path().join("bot.db"), cap).unwrap());
    *r.backend.goals.lock().unwrap() = Some(goals.clone());
    goals
}

/// Polls `ok` for up to 15 s: the goal loop starts its chained job from the ending turn's task, so
/// a single `settle` can return before the next job registers (slow under the coverage gate's
/// 1-core cap).
async fn wait_until(mut ok: impl FnMut() -> bool) -> bool {
    for _ in 0..600 {
        if ok() {
            return true;
        }
        tokio::task::yield_now().await;
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    false
}

/// Active goal with an open item and the loop on.
fn looping_goal(goals: &Goals, key: &str) {
    goals
        .propose(key, "Ship it", &["tests pass".into()], "", None)
        .unwrap();
    goals.activate(key).unwrap();
    goals.start_loop(key).unwrap();
}

#[tokio::test]
async fn a_goal_loop_chains_the_next_turn_and_stops_when_the_items_are_met() {
    // Turn 1 leaves the item open, so the stop hook starts turn 2 by itself; turn 2 ticks it and
    // nothing chains after.
    let r = rig(&[
        "started",
        &format!("done\n{GOAL_MARKER} {{\"met\": [\"a1\"]}}"),
    ]);
    let (goals, repo, key) = goal_rig(&r);
    looping_goal(&goals, &key);
    let mut first = job("start", Some(900));
    first.repo = Some(repo);
    r.jobs.start(first, 0);
    let prompts = r.prompts();
    assert!(
        wait_until(|| {
            r.prompts()
                .iter()
                .filter(|p| p.starts_with(bot::goal::GOAL_LOOP_PROMPT))
                .count()
                == 1
                && goals.get(&key).is_some_and(|g| g.complete())
        })
        .await,
        "exactly one chained turn, then done: {:?}",
        prompts
    );
    settle(&r.jobs).await;
    // Owner 2026-11-15 (Antigravity stop hook): the chained turn's block says how long the loop
    // has run and which continuation this is.
    let chained: Vec<String> = r
        .prompts()
        .into_iter()
        .filter(|p| p.starts_with(bot::goal::GOAL_LOOP_PROMPT))
        .collect();
    assert!(
        chained[0].contains("\nTime spent so far: 0h 0m\nContinuation: #1\n"),
        "{}",
        chained[0]
    );
    let goal = goals.get(&key).expect("goal");
    assert!(
        goal.complete(),
        "the chained turn ticked the item: {goal:?}"
    );
    assert_eq!(goal.continuations, 1);
    assert!(!goal.loop_on, "a finished goal stops the loop");
}

/// Owner 2026-11-23 (ROADMAP §5.1 option A): a goal loop turn's allowed chips ride the next loop
/// prompt (`auto_chip::next_prompt`), the commit chip goes to the owner on its own card, exactly
/// as `!auto` does; the loop still owns its cap and stall rules.
#[tokio::test]
async fn a_goal_loop_turn_carries_the_allowed_chips_and_cards_the_commit_one() {
    let r = rig(&[
        "started",
        &format!(
            "done
{GOAL_MARKER} {{\"met\": [\"a1\"]}}"
        ),
    ]);
    let chip = |label: &str, prompt: &str| bot::claude::stream::FollowupChip {
        label: label.into(),
        prompt: prompt.into(),
    };
    r.backend.chip_batches.lock().unwrap().extend([
        vec![
            chip("Docs", "Add the docs page"),
            chip("Commit", "Commit the change"),
        ],
        Vec::new(),
    ]);
    let (goals, repo, key) = goal_rig(&r);
    looping_goal(&goals, &key);
    let mut first = job("start", Some(900));
    first.repo = Some(repo);
    r.jobs.start(first, 0);
    assert!(
        wait_until(|| goals.get(&key).is_some_and(|g| g.complete())).await,
        "{:?}",
        r.prompts()
    );
    settle(&r.jobs).await;
    let chained: Vec<String> = r
        .prompts()
        .into_iter()
        .filter(|p| p.starts_with(bot::goal::GOAL_LOOP_PROMPT))
        .collect();
    assert_eq!(chained.len(), 1, "{chained:?}");
    assert!(
        chained[0].contains(&format!(
            "{}
1. Add the docs page",
            bot::auto_chip::GOAL_CHIPS_HEAD
        )),
        "the allowed chip rides the loop prompt: {}",
        chained[0]
    );
    assert!(
        !chained[0].contains("Commit the change"),
        "the commit chip is not in the prompt"
    );
    assert_eq!(card_rows(&r, "followup"), 1, "one card: the held-back chip");
    let all = format!("{:?}", sent_with(&r, ""));
    assert!(
        all.contains("**Commit**") && !all.contains("**Docs**"),
        "the card holds the commit chip only: {all}"
    );
}

#[tokio::test]
async fn a_goal_loop_keeps_going_past_a_question_in_the_reply_text() {
    // Owner 2026-11-14: an unattended loop stopped at every "ต่อไหม?"; only a real ask
    // (ask_user card, open gate) pauses it now.
    let r = rig(&[
        "ทำขั้นแรกแล้ว ต่อขั้นถัดไปไหม?",
        &format!("done\n{GOAL_MARKER} {{\"met\": [\"a1\"]}}"),
    ]);
    let (goals, repo, key) = goal_rig(&r);
    looping_goal(&goals, &key);
    let mut first = job("start", Some(900));
    first.repo = Some(repo);
    r.jobs.start(first, 0);
    assert!(
        wait_until(|| goals.get(&key).is_some_and(|g| g.complete())).await,
        "the question did not stop the loop: {:?}",
        r.prompts()
    );
    settle(&r.jobs).await;
    assert!(
        !r.sent().iter().any(|s| s == &bot::goal::loop_paused_text()),
        "no pause line"
    );
    assert_eq!(goals.get(&key).unwrap().continuations, 1);
}

#[tokio::test]
async fn a_goal_loop_pauses_when_the_turn_asks_the_owner() {
    let r = rig(&["เลือกทางไหน"]);
    *r.backend.asks.lock().unwrap() = vec![serde_json::json!({"type": "ask_user"})];
    let (goals, repo, key) = goal_rig(&r);
    looping_goal(&goals, &key);
    let mut first = job("start", Some(900));
    first.repo = Some(repo);
    r.jobs.start(first, 0);
    assert!(
        wait_until(|| r.sent().iter().any(|s| s == &bot::goal::loop_paused_text())).await,
        "the pause line is posted"
    );
    settle(&r.jobs).await;
    let goal = goals.get(&key).expect("goal");
    assert!(goal.loop_on, "paused, not stopped");
    assert_eq!(goal.continuations, 0, "a paused turn is not counted");
}

/// A lounge store on the rig's db, wired as the scheduler the loop retries through.
fn lounge_rig(r: &Rig) -> Arc<bot::lounge::Lounge> {
    let lounge = Arc::new(bot::lounge::Lounge::open(&r.tmp.path().join("bot.db")).unwrap());
    *r.backend.lounge.lock().unwrap() = Some(lounge.clone());
    lounge
}

#[tokio::test]
async fn a_failed_goal_loop_turn_schedules_a_retry_and_the_fifth_stops_the_loop() {
    let r = rig(&[
        "❌ provider error: 503 overloaded",
        "❌ provider error: 503 overloaded",
    ]);
    let (goals, repo, key) = goal_rig(&r);
    let lounge = lounge_rig(&r);
    looping_goal(&goals, &key);
    let mut first = job("start", Some(900));
    first.repo = Some(repo.clone());
    let before = bot::lounge::now();
    r.jobs.start(first, 0);
    settle(&r.jobs).await;
    let retries: Vec<_> = lounge
        .live_wakeups(Some(CID as i64))
        .unwrap()
        .into_iter()
        .filter(|t| t.prompt == bot::goal::GOAL_LOOP_PROMPT)
        .collect();
    assert_eq!(retries.len(), 1, "one retry task: {retries:?}");
    let wait = retries[0].next_run_at - before;
    assert!(
        retries[0].state == bot::lounge::WAKE_ARMED,
        "armed, no confirm card"
    );
    assert!(
        (119.0..=125.0).contains(&wait),
        "first backoff 2 min, got {wait}"
    );
    let goal = goals.get(&key).unwrap();
    assert!(goal.loop_on && goal.loop_errors == 1, "{goal:?}");
    assert!(
        r.sent().iter().any(|s| s.starts_with("⏳")),
        "the retry line is posted: {:?}",
        r.sent()
    );
    // Three more failures counted elsewhere; the fifth in a row stops the loop.
    for _ in 0..3 {
        goals.loop_error(&key).unwrap();
    }
    let mut fifth = job("retry", Some(901));
    fifth.repo = Some(repo);
    r.jobs.start(fifth, 0);
    settle(&r.jobs).await;
    let goal = goals.get(&key).unwrap();
    assert!(!goal.loop_on, "stopped after {} errors", goal.loop_errors);
    assert!(
        r.sent().iter().any(|s| s == &bot::goal::loop_errors_text()),
        "the stop line is posted"
    );
    assert_eq!(
        lounge.live_wakeups(Some(CID as i64)).unwrap().len(),
        1,
        "no new retry after the stop"
    );
}

#[tokio::test]
async fn a_chained_goal_turn_drops_the_pending_retry() {
    let r = rig(&["still open"]);
    let (goals, repo, key) = goal_rig(&r);
    let lounge = lounge_rig(&r);
    looping_goal(&goals, &key);
    lounge
        .create_retry(
            CID as i64,
            bot::goal::GOAL_LOOP_PROMPT,
            600,
            bot::lounge::now(),
        )
        .unwrap();
    let mut first = job("start", Some(900));
    first.repo = Some(repo);
    r.jobs.start(first, 0);
    assert!(
        wait_until(|| lounge.live_wakeups(Some(CID as i64)).unwrap().is_empty()).await,
        "the chained turn replaced the retry"
    );
    goals.stop_loop(&key).unwrap();
    settle(&r.jobs).await;
}

#[tokio::test]
async fn a_goal_loop_past_its_time_limit_stops() {
    let r = rig(&["still open"]);
    let (goals, repo, key) = goal_rig(&r);
    looping_goal(&goals, &key);
    rusqlite::Connection::open(r.tmp.path().join("bot.db"))
        .unwrap()
        .execute("UPDATE goal SET loop_until = 1", [])
        .unwrap();
    let mut first = job("start", Some(900));
    first.repo = Some(repo);
    r.jobs.start(first, 0);
    settle(&r.jobs).await;
    assert!(
        !goals.get(&key).unwrap().loop_on,
        "the deadline stops the loop"
    );
    assert!(
        r.sent().iter().any(|s| s == &bot::goal::loop_time_text()),
        "the time line is posted"
    );
    assert!(
        !r.prompts()
            .iter()
            .any(|p| p.starts_with(bot::goal::GOAL_LOOP_PROMPT)),
        "nothing chained"
    );
}

/// Owner 2026-11-24 (gate A): the scheduler's retry of a failed loop turn (a `Bot` job with the
/// exact loop prompt) runs as a `GoalLoop` turn, so its watchdog ends at the loop deadline like
/// the loop's own turns; any other bot turn or an owner turn keeps its kind.
#[test]
fn a_scheduled_loop_retry_runs_as_a_goal_loop_turn() {
    use bot::dispatch::{Job, TurnKind};
    let ch = Id::new(CID);
    let retry = bot::jobs::as_loop_retry(Job::synthetic(
        ch,
        bot::goal::GOAL_LOOP_PROMPT,
        TurnKind::Bot,
    ));
    assert_eq!(retry.kind, TurnKind::GoalLoop);
    for (prompt, kind) in [
        ("!auto next", TurnKind::Bot),
        (bot::goal::GOAL_LOOP_PROMPT, TurnKind::Owner),
        (bot::goal::GOAL_LOOP_PROMPT, TurnKind::FeedbackAsk),
    ] {
        assert_eq!(
            bot::jobs::as_loop_retry(Job::synthetic(ch, prompt, kind)).kind,
            kind,
            "{prompt}"
        );
    }
}

/// Owner 2026-11-24: a loop turn the watchdog cut at the loop deadline ends as an error result;
/// past the deadline that stops the loop with the deadline notice instead of scheduling a retry
/// that would run one more turn after it.
#[tokio::test]
async fn a_failed_goal_loop_turn_past_its_deadline_stops_instead_of_retrying() {
    let r = rig(&["❌ Anvil hit the total cap 5m"]);
    let (goals, repo, key) = goal_rig(&r);
    let lounge = lounge_rig(&r);
    looping_goal(&goals, &key);
    rusqlite::Connection::open(r.tmp.path().join("bot.db"))
        .unwrap()
        .execute("UPDATE goal SET loop_until = 1", [])
        .unwrap();
    let mut first = job("start", Some(900));
    first.repo = Some(repo);
    r.jobs.start(first, 0);
    settle(&r.jobs).await;
    let retries = lounge.live_wakeups(Some(CID as i64)).unwrap();
    assert!(
        retries.is_empty(),
        "no retry past the deadline: {retries:?}"
    );
    assert!(!goals.get(&key).unwrap().loop_on, "the deadline stops it");
    assert!(
        r.sent().iter().any(|s| s == &bot::goal::loop_time_text()),
        "the time line is posted: {:?}",
        r.sent()
    );
}

#[tokio::test]
async fn a_goal_loop_stops_at_its_cap() {
    let r = rig(&["started", "still open"]);
    let (_, repo, key) = goal_rig(&r);
    let goals = goal_rig_with(&r, 1);
    looping_goal(&goals, &key);
    let mut first = job("start", Some(900));
    first.repo = Some(repo);
    r.jobs.start(first, 0);
    assert!(
        wait_until(|| goals.get(&key).is_some_and(|g| !g.loop_on)).await,
        "the cap stops the loop"
    );
    settle(&r.jobs).await;
    let prompts = r.prompts();
    assert_eq!(
        prompts
            .iter()
            .filter(|p| p.starts_with(bot::goal::GOAL_LOOP_PROMPT))
            .count(),
        1,
        "one chained turn, then the cap: {prompts:?}"
    );
    let goal = goals.get(&key).expect("goal");
    assert_eq!(goal.continuations, 1);
    assert!(
        r.sent().iter().any(|s| s == &bot::goal::loop_cap_text(1)),
        "the cap line is posted"
    );
}

/// ROADMAP §2 cost guard: the owner thread's ledger tokens since the loop started reach
/// `SAENGHARNESS_GOAL_TOKEN_CAP`, so the loop stops after the turn with the token-cap notice and
/// chains nothing; another thread's tokens and rows before the start do not count.
#[tokio::test]
async fn a_goal_loop_stops_when_its_ledger_tokens_reach_the_cap() {
    let r = rig(&["started", "still open"]);
    let (_, repo, key) = goal_rig(&r);
    let goals = Arc::new(
        // Stall check off and a 5-turn cap: without the token cap the loop would chain on.
        Goals::open(&r.tmp.path().join("bot.db"), 5)
            .unwrap()
            .with_stall_turns(0)
            .with_token_cap(1_000),
    );
    *r.backend.goals.lock().unwrap() = Some(goals.clone());
    let db = common::store::open(&r.tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let ledger = Arc::new(bot::turn_usage::Ledger::new(
        db,
        common::usage::pricing::PricingMap::default(),
    ));
    *r.backend.ledger.lock().unwrap() = Some(ledger.clone());
    looping_goal(&goals, &key);
    let started = goals.get(&key).unwrap().loop_started;
    let row = |ts: i64, channel_id: u64, input: u64| bot::turn_usage::Row {
        ts,
        channel_id,
        tokens: common::usage::cost::Tokens {
            input,
            ..Default::default()
        },
        ..Default::default()
    };
    ledger.record(&row(started - 10, CID, 5_000)); // before the loop
    ledger.record(&row(started, CID + 1, 5_000)); // another thread
    ledger.record(&row(started, CID, 1_200)); // this loop's turn
    let mut first = job("start", Some(900));
    first.repo = Some(repo);
    r.jobs.start(first, 0);
    settle(&r.jobs).await;
    let chained = r
        .prompts()
        .iter()
        .filter(|p| p.starts_with(bot::goal::GOAL_LOOP_PROMPT))
        .count();
    assert_eq!(chained, 0, "nothing chained past the token cap");
    let goal = goals.get(&key).unwrap();
    assert!(!goal.loop_on, "the token cap stops the loop");
    assert_eq!(goal.continuations, 0);
    assert!(
        r.sent()
            .iter()
            .any(|s| s == &bot::goal::loop_tokens_text(1_200, 1_000)),
        "the token-cap line is posted"
    );
}

/// Owner 2026-11-19 (thread TH19 looped on a blocker): turns that tick nothing
/// and report no new progress stop the loop after `stall_turns`, with a notice; a progress
/// line keeps it going.
#[tokio::test]
async fn a_goal_loop_without_progress_stops_after_the_stall_turns() {
    let r = rig(&[
        "started",
        &format!("measured\n{GOAL_MARKER} {{\"progress\": {{\"a1\": \"1/9\"}}}}"),
        "still stuck",
        "still stuck",
        "never reached",
    ]);
    let (_, repo, key) = goal_rig(&r);
    let goals = Arc::new(
        Goals::open(&r.tmp.path().join("bot.db"), bot::goal::LOOP_CAP_DEFAULT)
            .unwrap()
            .with_stall_turns(2),
    );
    *r.backend.goals.lock().unwrap() = Some(goals.clone());
    looping_goal(&goals, &key);
    let mut first = job("start", Some(900));
    first.repo = Some(repo);
    r.jobs.start(first, 0);
    assert!(
        wait_until(|| goals.get(&key).is_some_and(|g| !g.loop_on)).await,
        "the stall stops the loop"
    );
    settle(&r.jobs).await;
    let chained = r
        .prompts()
        .iter()
        .filter(|p| p.starts_with(bot::goal::GOAL_LOOP_PROMPT))
        .count();
    // start (owner turn: no stall, ROADMAP §2 P3) -> progress (reset) -> stuck (1) -> stuck (2 = stop).
    assert_eq!(chained, 3, "{:?}", r.prompts());
    assert!(
        r.sent().iter().any(|s| s == &bot::goal::loop_stall_text(2)),
        "the stall line is posted: {:?}",
        r.sent()
    );
}

#[tokio::test]
async fn a_gate_marker_drops_the_followup_chips_card() {
    // The answer asks the owner (a `SAENGHARNESS_GATE` marker) and suggests follow-up chips: the
    // gate card parks the thread, so the chips card must not stack under it (2026-10-27 job
    // 3ff534f1 posted both).
    let reply = format!(
        "asked\r\n{marker} {{\"question\": \"อนุมัติไหม?\", \"options\": [\"A\", \"B\"], \"resume_when\": \"ตอบแล้วทำต่อ\"}}\n<suggest_followups><followups>{{\"prompt\": \"p\", \"label\": \"chip label\"}}</followups></suggest_followups>",
        marker = bot::gate::MARKER
    );
    let r = rig(&[&reply]);
    let gates = Arc::new(bot::gate::GateStore::new(
        common::store::open(&r.tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap(),
    ));
    *r.backend.gates.lock().unwrap() = Some(gates.clone());
    r.backend
        .chips
        .lock()
        .unwrap()
        .push(bot::claude::stream::FollowupChip {
            label: "chip label".into(),
            prompt: "p".into(),
        });
    let repo = r.tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let mut first = job("need a decision", Some(900));
    first.repo = Some(repo.clone());
    r.jobs.start(first, 0);
    settle(&r.jobs).await;
    let key = tokio::task::spawn_blocking(move || {
        bot::gate::repo_key(Some(repo.to_string_lossy().as_ref()))
    })
    .await
    .unwrap();
    assert!(gates.get_open(&key, CID).is_some(), "gate opened");
    let cards = r
        .fake
        .lock()
        .sent
        .iter()
        .filter(|(c, m)| *c == CID && m.v2)
        .count();
    assert_eq!(cards, 1, "gate card only, no chips card stacked: {cards}");
}

/// Owner 2026-11-03: a finished job pings the owner once, on a lone `<@owner>` message sent
/// after the summary card, the answer and the gate card; nothing before it mentions anyone.
#[tokio::test]
async fn the_owner_ping_is_a_lone_last_message_after_every_card() {
    let reply = format!(
        "asked
{} {{\"question\": \"ok?\", \"options\": [\"A\", \"B\"], \"resume_when\": \"r\"}}",
        bot::gate::MARKER
    );
    let r = rig_owned(&[&reply], Some(4242));
    let gates = Arc::new(bot::gate::GateStore::new(
        common::store::open(&r.tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap(),
    ));
    *r.backend.gates.lock().unwrap() = Some(gates.clone());
    let repo = r.tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let mut first = job("need a decision", Some(900));
    first.repo = Some(repo);
    r.jobs.start(first, 0);
    settle(&r.jobs).await;
    let state = r.fake.lock();
    let mentions: Vec<usize> = state
        .sent
        .iter()
        .enumerate()
        .filter(|(_, (_, m))| format!("{m:?}").contains("<@4242>"))
        .map(|(i, _)| i)
        .collect();
    let last = state.sent.len() - 1;
    assert_eq!(mentions, vec![last], "one ping, last: {:?}", state.sent);
    assert_eq!(state.sent[last].1.content, "<@4242>");
    assert!(
        state.sent[..last].iter().any(|(_, m)| m.v2),
        "gate card before the ping"
    );
}

/// Owner 2026-12-10: a card thread (`!work`, kanban) gets no lone owner ping.
#[tokio::test]
async fn no_owner_ping_in_a_card_thread() {
    let r = rig_owned(&["done"], Some(4242));
    r.jobs.shared().sessions.set_card(CID);
    r.jobs.start(job("card work", Some(900)), 0);
    settle(&r.jobs).await;
    let state = r.fake.lock();
    assert!(!state.sent.is_empty(), "job result sent");
    assert!(
        !state.sent.iter().any(|(_, m)| m.content == "<@4242>"),
        "no ping: {:?}",
        state.sent
    );
}

/// A normal thread keeps its lone owner ping.
#[tokio::test]
async fn a_normal_thread_still_gets_the_owner_ping() {
    let r = rig_owned(&["done"], Some(4242));
    r.jobs.start(job("plain work", Some(900)), 0);
    settle(&r.jobs).await;
    let state = r.fake.lock();
    assert!(
        state.sent.iter().any(|(_, m)| m.content == "<@4242>"),
        "ping: {:?}",
        state.sent
    );
}

#[tokio::test]
async fn a_gate_marker_written_as_a_tag_opens_the_gate() {
    // Job 649cf379 (deepseek, 2026-10-31): `<SAENGHARNESS_GATE>{json}</SAENGHARNESS_GATE>`, body on
    // its own line so the line parser alone cannot read it.
    let reply = format!(
        "waiting\n<{m}>\n{{\"question\": \"รอไหม?\", \"options\": [\"A\", \"B\"], \"resume_when\": \"ตอบแล้ว\"}}\n</{m}>",
        m = bot::gate::MARKER
    );
    let r = rig(&[&reply]);
    let gates = Arc::new(bot::gate::GateStore::new(
        common::store::open(&r.tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap(),
    ));
    *r.backend.gates.lock().unwrap() = Some(gates.clone());
    let repo = r.tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let mut first = job("need a decision", Some(900));
    first.repo = Some(repo.clone());
    r.jobs.start(first, 0);
    settle(&r.jobs).await;
    let key = tokio::task::spawn_blocking(move || {
        bot::gate::repo_key(Some(repo.to_string_lossy().as_ref()))
    })
    .await
    .unwrap();
    let gate = gates.get_open(&key, CID).expect("gate opened");
    assert_eq!(gate.question, "รอไหม?");
    let sent = r.sent();
    assert!(
        sent.iter().all(|s| !s.contains(bot::gate::MARKER)),
        "marker text reached Discord: {sent:?}"
    );
}

/// Every turn-end fix-markers card's stored turn text, in post order (design prompt-injections
/// step 3 B); the fake hands out message ids 1001, 1002, ... in send order.
fn fix_prompts(r: &Rig) -> Vec<String> {
    let cards = Cards::new(open(r.tmp.path()));
    let sent: Vec<Message> = r.fake.lock().sent.iter().map(|(_, m)| m.clone()).collect();
    sent.iter()
        .enumerate()
        .filter(|(_, m)| {
            button_ids(m)
                .iter()
                .any(|b| b == bot::marker_feedback::CUSTOM_ID)
        })
        .map(|(i, _)| {
            bot::marker_feedback::stored(&cards, Id::new(1001 + i as u64))
                .unwrap()
                .expect("stored fix prompt")
        })
        .collect()
}

#[tokio::test]
async fn an_unreadable_gate_or_preference_marker_posts_the_fix_card_and_injects_nothing() {
    // Owner 2026-11-13 (bot half of docs/harness.md#marker-feedback): a marker line whose JSON
    // does not parse, or lacks its required key, is stripped. Design prompt-injections step 3
    // (B): the turn ends with a notice naming the markers and a "fix markers" button whose turn
    // is the feedback block; the next prompt carries nothing.
    let bad_gate = format!(
        "{} {{\"question\": \"go?\", \"options\": [A, B]}}",
        bot::gate::MARKER
    );
    let bad_pref = format!("{} {{\"scope\": \"repo\"}}", preference::MARKER);
    let r = rig(&[&format!("first\n{bad_gate}\n{bad_pref}"), "second", "third"]);
    let gates = Arc::new(bot::gate::GateStore::new(
        common::store::open(&r.tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap(),
    ));
    *r.backend.gates.lock().unwrap() = Some(gates);
    *r.backend.preferences.lock().unwrap() = Some(Arc::new(
        Preferences::open(&r.tmp.path().join("bot.db")).unwrap(),
    ));
    let repo = r.tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    for prompt in ["one", "two", "three"] {
        let mut j = job(prompt, Some(900));
        j.repo = Some(repo.clone());
        r.jobs.start(j, 0);
        settle(&r.jobs).await;
    }
    let prompts = r.prompts();
    assert_eq!(prompts.len(), 3, "{prompts:?}");
    assert!(
        prompts
            .iter()
            .all(|p| !p.contains(bot::marker_feedback::HEADER)),
        "nothing injected: {prompts:?}"
    );
    assert_eq!(owner_part(&prompts[1]), "two");
    let cards = sent_with(&r, "marker");
    assert_eq!(cards.len(), 1, "one card, first turn only: {:?}", r.sent());
    assert_eq!(button_ids(&cards[0]), [bot::marker_feedback::CUSTOM_ID]);
    assert!(
        cards[0].content.contains("`GATE`") && cards[0].content.contains("`PREFERENCE`"),
        "{}",
        cards[0].content
    );
    let fixes = fix_prompts(&r);
    assert_eq!(fixes.len(), 1);
    let fix = &fixes[0];
    assert!(
        fix.starts_with(bot::marker_feedback::HEADER)
            && fix.ends_with(bot::marker_feedback::FOOTER),
        "{fix}"
    );
    assert!(fix.contains(&bad_gate) && fix.contains(&bad_pref), "{fix}");
    assert!(
        fix.contains("SAENGHARNESS_GATE {\"question\":")
            && fix.contains("SAENGHARNESS_PREFERENCE {\"rule\":"),
        "{fix}"
    );
    let sent = r.sent();
    assert!(
        sent.iter()
            .all(|s| !s.contains(bot::gate::MARKER) && !s.contains(preference::MARKER)),
        "marker text reached Discord: {sent:?}"
    );
}

/// Design prompt-injections step 3 (B): a goal-loop turn posts no fix-markers card.
#[tokio::test]
async fn a_goal_loop_turn_skips_the_marker_fix_card() {
    let bad_gate = format!("{} {{\"question\": \"\"}}", bot::gate::MARKER);
    let r = rig(&[&format!("first\n{bad_gate}")]);
    *r.backend.gates.lock().unwrap() =
        Some(Arc::new(bot::gate::GateStore::new(open(r.tmp.path()))));
    let mut j = job(bot::goal::GOAL_LOOP_PROMPT, None);
    j.kind = bot::dispatch::TurnKind::GoalLoop;
    r.jobs.start(j, 0);
    settle(&r.jobs).await;
    assert_eq!(r.prompts().len(), 1);
    assert!(fix_prompts(&r).is_empty(), "{:?}", r.sent());
}

#[tokio::test]
async fn without_the_preference_store_the_marker_stays() {
    let reply = format!(
        "noted
{} {{\"rule\": \"x\"}}",
        preference::MARKER
    );
    let r = rig(&[&reply]);
    r.jobs.start(job("hi", Some(900)), 0);
    settle(&r.jobs).await;
    let answer = r.answer();
    assert!(answer.expect("answer sent").contains(preference::MARKER));
}

/// Design prompt-injections step 3 (B): a due memory review adds the "review memory" button to
/// the turn-end card and injects nothing; a failed memory write goes in the same card's fix
/// button; a goal-loop turn gets neither.
#[tokio::test]
async fn a_due_memory_review_offers_the_button_and_injects_nothing() {
    let r = rig(&[&format!("noted\n{MARKER} not json"), "done"]);
    let settings = CuratedSettings {
        nudge_interval: 1,
        ..CuratedSettings::default()
    };
    let ui = Arc::new(MemoryUi::open(&r.tmp.path().join("memory.db"), settings).unwrap());
    *r.backend.memory.lock().unwrap() = Some(ui.clone());
    r.jobs.start(job("hi", Some(900)), 0);
    settle(&r.jobs).await;
    assert_eq!(r.raw_prompts()[0], rendered("hi", &[], &[]));
    let card = r
        .fake
        .lock()
        .sent
        .iter()
        .map(|(_, m)| m.clone())
        .find(|m| button_ids(m).contains(&bot::memory_tool::REVIEW_MARKER_ID.to_owned()))
        .expect("review button posted");
    assert_eq!(
        button_ids(&card),
        [
            bot::marker_feedback::CUSTOM_ID,
            bot::memory_tool::REVIEW_MARKER_ID
        ]
    );
    let fixes = fix_prompts(&r);
    assert_eq!(fixes.len(), 1);
    assert!(
        fixes[0].starts_with(memory::curated::FAILURE_HEADER),
        "{}",
        fixes[0]
    );
    // A goal-loop turn: no card even when due.
    let before = r.fake.lock().sent.len();
    let mut j = job(bot::goal::GOAL_LOOP_PROMPT, Some(901));
    j.kind = bot::dispatch::TurnKind::GoalLoop;
    r.jobs.start(j, 0);
    settle(&r.jobs).await;
    let sent = r.fake.lock().sent.clone();
    assert!(
        sent[before..].iter().all(|(_, m)| button_ids(m).is_empty()
            || !button_ids(m).contains(&bot::memory_tool::REVIEW_MARKER_ID.to_owned())),
        "{sent:?}"
    );
}

#[tokio::test]
async fn memory_hooks_apply_the_reply_markers() {
    let r = rig(&[&format!(
        "noted
{MARKER} {{\"target\": \"user\", \"action\": \"add\", \"content\": \"prefers Thai\"}}"
    )]);
    let settings = CuratedSettings {
        nudge_interval: 1,
        ..CuratedSettings::default()
    };
    let ui = Arc::new(MemoryUi::open(&r.tmp.path().join("memory.db"), settings).unwrap());
    *r.backend.memory.lock().unwrap() = Some(ui.clone());
    r.jobs.start(job("hi", Some(900)), 0);
    settle(&r.jobs).await;
    let ran = r.raw_prompts()[0].clone();
    // Design prompt-injections step 3 (B): the nudge is a button, never prompt text.
    assert_eq!(ran, rendered("hi", &[], &[]));
    assert!(!ran.contains(MEMORY_NUDGE));
    let answer = r.answer();
    let answer = answer.expect("answer sent");
    assert!(!answer.contains(MARKER), "{answer}");
    assert!(
        answer.contains(
            "noted

💾 Memory updated (user: "
        ),
        "{answer}"
    );
    let transcript = r.jobs.shared().sessions.load_transcript(CID);
    assert_eq!(transcript[0].prompt, "hi", "the nudge is not stored");
    assert!(!transcript[0].result.contains(MARKER));
}

#[tokio::test]
async fn an_error_answer_marks_red_and_skips_the_transcript() {
    let r = rig(&["❌ boom"]);
    r.jobs.start(job("hi", Some(900)), 0);
    settle(&r.jobs).await;
    assert_eq!(r.reactions().last().unwrap().1, "❌");
    assert!(r.summary().title.unwrap().starts_with("❌ Job "));
    assert!(r.jobs.shared().sessions.load_transcript(CID).is_empty());
}

// ---- session-limit picker (docs/claude-accounts.md "Session-limit picker") ----

const LIMIT: &str = "❌ Claude error: You've hit your session limit · resets 1:40am (Asia/Bangkok)";

fn limiter(r: &Rig) -> (Arc<crate::session_limit::Fake>, Arc<SessionLimit>) {
    let fake = crate::session_limit::Fake::new();
    let sl = SessionLimit::new(fake.clone(), true);
    r.jobs.set_session_limit(sl.clone());
    (fake, sl)
}

#[tokio::test]
async fn a_claude_session_limit_answer_posts_the_picker_card() {
    let r = rig(&[LIMIT]);
    let (fake, sl) = limiter(&r);
    r.jobs.start(job("fix the login bug", Some(900)), 0);
    settle(&r.jobs).await;
    assert_eq!(fake.sent.load(Ordering::SeqCst), 1, "picker card posted");
    let offer = sl.offer_state(CID).expect("offer armed");
    assert!(
        offer.prompt.starts_with("fix the login bug"),
        "{}",
        offer.prompt
    );
    assert_eq!(offer.limited, "claude");
}

#[tokio::test]
async fn a_plain_error_or_another_backend_posts_no_picker_card() {
    let r = rig(&["❌ boom", LIMIT]);
    let (fake, sl) = limiter(&r);
    r.jobs.start(job("one", None), 0);
    settle(&r.jobs).await;
    r.jobs.note_thread_name(CID, "[fix login][Gemini]");
    r.jobs.start(job("two", None), 0);
    settle(&r.jobs).await;
    assert_eq!(fake.sent.load(Ordering::SeqCst), 0);
    assert!(sl.offer_state(CID).is_none());
}

#[tokio::test]
async fn the_retry_jobs_result_binds_the_thread_to_the_picked_backend() {
    let r = rig(&["fixed"]);
    let (fake, sl) = limiter(&r);
    assert!(r.jobs.shared().sessions.set_backend(CID, "claude"));
    let reset = crate::session_limit::now() + 3600.0;
    sl.register(CID, reset, "p", "claude", Some(910), None, None);
    let retry = Job {
        backend: Some("agy"),
        ..job("p", None)
    };
    let (id, _done) = r.jobs.start_watching(retry);
    sl.update(CID, |o| {
        o.retry_job_id = Some(id.clone());
        o.retry_backend = Some("agy".into());
    });
    settle(&r.jobs).await;
    assert_eq!(
        r.backend.calls.lock().unwrap()[0].0,
        "agy",
        "one-turn override"
    );
    assert_eq!(r.jobs.backend(CID), "claude", "override is not a binding");
    assert_eq!(
        fake.bound.lock().unwrap().clone(),
        vec![(CID, "agy".to_owned())]
    );
}

#[tokio::test]
async fn a_watched_job_hands_its_result_to_the_watcher() {
    let r = rig(&["hello owner", "❌ boom"]);
    let (id, done) = r.jobs.start_watching(job("hi", Some(900)));
    settle(&r.jobs).await;
    assert!(!id.is_empty());
    assert_eq!(done.await.unwrap(), (false, "hello owner".to_owned()));
    let (_, failed) = r.jobs.start_watching(job("again", Some(901)));
    settle(&r.jobs).await;
    let (error, text) = failed.await.unwrap();
    assert!(error, "{text}");
}

#[tokio::test]
async fn one_channel_runs_one_turn_at_a_time() {
    let r = rig(&[]);
    *r.backend.hold.lock().unwrap() = Duration::from_millis(60);
    r.jobs.start(job("one", None), 0);
    r.jobs.start(job("two", None), 0);
    assert_eq!(r.jobs.running(CID).len(), 2);
    settle(&r.jobs).await;
    assert_eq!(r.backend.calls.lock().unwrap().len(), 2);
    assert_eq!(r.backend.peak.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn the_thread_name_binds_the_backend() {
    let r = rig(&[]);
    r.jobs.note_thread_name(CID, "[fix login][Gemini]");
    assert_eq!(r.jobs.backend(CID), "agy");
    r.jobs.start(job("hi", None), 0);
    settle(&r.jobs).await;
    assert_eq!(r.backend.calls.lock().unwrap()[0].0, "agy");
    let summary = r.summary().description.unwrap();
    assert!(summary.starts_with("🤖 Gemini"), "{summary}");
}

#[tokio::test]
async fn forwarded_text_joins_the_prompt() {
    let r = rig(&[]);
    let fwd = Forwarded {
        content: "the log".into(),
        attachments: Vec::new(),
    };
    r.jobs.stash_material(900, Vec::new(), vec![fwd]);
    r.jobs.start(job("look", Some(900)), 0);
    settle(&r.jobs).await;
    assert_eq!(r.prompts(), ["look\n\n## Forwarded message\nthe log"]);
}

#[tokio::test]
async fn an_empty_prompt_runs_nothing() {
    let r = rig(&[]);
    r.jobs.start(job("  ", Some(900)), 0);
    settle(&r.jobs).await;
    assert!(r.prompts().is_empty());
    assert_eq!(
        r.reactions().last().unwrap(),
        &(900, "⏳".to_owned(), false)
    );
}

#[tokio::test]
async fn a_bot_turn_skips_a_closed_thread() {
    let r = rig(&[]);
    r.fake.lock().channels.insert(CID, Ok(ChannelState::Closed));
    r.jobs.start(job("nudge", None), 0);
    settle(&r.jobs).await;
    assert!(r.prompts().is_empty());
    assert!(r.sent().is_empty());
}

#[tokio::test]
async fn a_thread_closed_mid_turn_drops_the_stashed_cards() {
    let r = rig(&["pick one"]);
    *r.backend.asks.lock().unwrap() = vec![serde_json::json!({"type": "ask_user"})];
    *r.backend.chips.lock().unwrap() = vec![bot::claude::stream::FollowupChip {
        prompt: "go on".into(),
        label: "go on".into(),
    }];
    let fake = r.fake.clone();
    *r.backend.on_run.lock().unwrap() = Some(Box::new(move || {
        fake.lock().channels.insert(CID, Ok(ChannelState::Closed));
    }));
    r.jobs.start(job("hi", Some(900)), 0);
    settle(&r.jobs).await;
    assert!(
        !r.sent().iter().any(|s| s.contains("pick one")),
        "{:?}",
        r.sent()
    );
    // Left stashed, a reopened thread's next turn would post this turn's cards.
    assert!(r.backend.asks.lock().unwrap().is_empty(), "stale ask stash");
    assert!(
        r.backend.chips.lock().unwrap().is_empty(),
        "stale chip stash"
    );
}

/// Self-repair hooks are wired: a silent trip posts its notice, then
/// the 🛠 card whose packet is in the bot database.
#[tokio::test]
async fn a_watchdog_trip_posts_the_notice_then_the_self_repair_card() {
    let r = rig(&["partial"]);
    *r.backend.trip.lock().unwrap() = Some(bot::self_repair::Tripped {
        backend: "Claude".into(),
        trip: bot::watch::Trip {
            condition: bot::watch::Condition::Silent,
            held_s: 1800.0,
            limit_s: 1800.0,
            run_s: 2000.0,
            finding: None,
            tool: None,
        },
        stdout_tail: "last words".into(),
        stderr_tail: String::new(),
    });
    r.jobs.start(job("hi", Some(900)), 0);
    settle(&r.jobs).await;
    let sent = r.fake.lock().sent.clone();
    let notice = sent
        .iter()
        .position(|(_, m)| m.content.starts_with("⏹️ หยุด Claude"));
    let card = sent.iter().position(|(_, m)| {
        m.embeds
            .first()
            .and_then(|e| e.title.as_deref())
            .is_some_and(|t| t.starts_with("🛠") && t.contains("P1"))
    });
    assert!(notice.is_some() && card > notice, "{:?}", r.sent());
    let card = &sent[card.unwrap()].1;
    let id = card.components.iter().find_map(|row| match row {
        Component::ActionRow(row) => row
            .components
            .iter()
            .find_map(|c| match c {
                Component::Button(b) => b
                    .custom_id
                    .as_deref()?
                    .strip_prefix("saengharness:repair:run:"),
                _ => None,
            })
            .map(str::to_owned),
        _ => None,
    });
    let packet = bot::self_repair::load(&open(r.tmp.path()), &id.expect("run button"));
    let packet = packet.expect("packet saved");
    assert_eq!(
        (packet.channel_id, packet.stdout_tail.as_str()),
        (Some(CID), "last words")
    );
}

// ---- follow-up chain ----

#[tokio::test(start_paused = true)]
async fn a_waiting_answer_nudges_after_120s() {
    let r = rig(&["tests are still running"]);
    r.jobs.start(job("run tests", None), 0);
    settle(&r.jobs).await;
    assert!(r.sent().iter().any(|s| s.contains("Auto follow-up")));
    tokio::time::sleep(Duration::from_secs(121)).await;
    settle(&r.jobs).await;
    assert_eq!(r.prompts(), ["run tests", NUDGE]);
}

#[tokio::test(start_paused = true)]
async fn auto_followup_off_offers_no_chain() {
    let r = rig(&["tests are still running"]);
    r.backend.followup_off.store(true, Ordering::SeqCst);
    r.jobs.start(job("run tests", None), 0);
    settle(&r.jobs).await;
    tokio::time::sleep(Duration::from_secs(121)).await;
    settle(&r.jobs).await;
    assert!(
        !r.sent().iter().any(|s| s.contains("Auto follow-up")),
        "{:?}",
        r.sent()
    );
    assert_eq!(r.prompts(), ["run tests"]);
}

#[tokio::test(start_paused = true)]
async fn the_cancel_button_stops_the_chain() {
    let r = rig(&["still running"]);
    r.jobs.start(job("go", None), 0);
    settle(&r.jobs).await;
    let click = Click {
        custom_id: "saengharness:autofollow:cancel:1".into(),
        user: None,
        channel: Some(Id::new(CID)),
        parent: None,
        interaction: fake::interaction(None),
        components: Vec::new(),
        v2: false,
        values: Vec::new(),
    };
    assert!(r.jobs.click(&click).await);
    tokio::time::sleep(Duration::from_secs(300)).await;
    settle(&r.jobs).await;
    assert_eq!(r.prompts(), ["go"]);
}

#[tokio::test(start_paused = true)]
async fn the_chain_stops_after_three_rounds() {
    let r = rig(&["still running"; 4]);
    r.jobs.start(job("go", None), 0);
    for _ in 0..4 {
        settle(&r.jobs).await;
        tokio::time::sleep(Duration::from_secs(500)).await;
    }
    settle(&r.jobs).await;
    assert_eq!(r.prompts().len(), 4);
    assert!(r.sent().iter().any(|s| s == followup::chain_done()));
}

// ---- continue mode and JobControl ----

#[tokio::test]
async fn continue_nudges_until_the_rounds_run_out() {
    let r = rig(&["step", "step", "step"]);
    r.jobs.continue_on(CID, 2);
    r.jobs.start(job("start", None), 0);
    for _ in 0..4 {
        settle(&r.jobs).await;
    }
    assert_eq!(
        r.prompts(),
        ["start", CONTINUE_NUDGE_PROMPT, CONTINUE_NUDGE_PROMPT]
    );
    assert!(
        r.sent()
            .iter()
            .any(|s| s == "⏹ `!continue` หยุดแล้ว — ครบ 2 รอบแล้ว")
    );
}

#[tokio::test]
async fn continue_pauses_on_a_question() {
    let r = rig(&["which one should I pick?"]);
    r.jobs.continue_on(CID, 5);
    r.jobs.start(job("start", None), 0);
    settle(&r.jobs).await;
    assert_eq!(r.prompts(), ["start"]);
    assert!(r.sent().iter().any(|s| s == followup::continue_paused()));
    assert!(!r.jobs.owner_spoke(CID), "continue already off");
}

#[tokio::test]
async fn owner_spoke_ends_continue_and_take_counts_down() {
    let r = rig(&[]);
    assert!(!r.jobs.owner_spoke(CID));
    r.jobs.continue_on(CID, 1);
    assert!(r.jobs.continue_take(CID));
    assert!(!r.jobs.continue_take(CID), "no rounds left");
    assert!(r.jobs.owner_spoke(CID));
    assert!(!r.jobs.owner_spoke(CID));
    assert!(r.jobs.running(CID).is_empty());
    assert_eq!(r.jobs.display_name("agy"), "Gemini");
}

#[tokio::test(start_paused = true)]
async fn owner_spoke_cancels_a_pending_follow_up() {
    let r = rig(&["still running"]);
    r.jobs.start(job("go", None), 0);
    settle(&r.jobs).await;
    r.jobs.owner_spoke(CID);
    tokio::time::sleep(Duration::from_secs(300)).await;
    settle(&r.jobs).await;
    assert_eq!(r.prompts(), ["go"]);
}

#[tokio::test]
async fn owner_spoke_leaves_the_threads_wakeups_alone() {
    // Owner 2026-11-09: a message no longer cancels a wakeup; `!wakeup cancel w<id>` does.
    let r = rig(&[]);
    let lounge = Arc::new(bot::lounge::Lounge::open(&r.tmp.path().join("bot.db")).unwrap());
    *r.backend.lounge.lock().unwrap() = Some(lounge.clone());
    let now = bot::lounge::now();
    let wake = lounge
        .create_wakeup(CID as i64, "check CI", 600, now)
        .unwrap();
    lounge.confirm_wakeup(wake.id, now).unwrap().expect("armed");
    r.jobs.owner_spoke(CID);
    tokio::time::sleep(Duration::from_millis(200)).await;
    let left = lounge.task(wake.id).unwrap().expect("still there");
    assert_eq!(left.state, bot::lounge::WAKE_ARMED);
    assert!(r.sent().is_empty(), "{:?}", r.sent());
    assert!(r.jobs.wakeups().is_some());
}

/// Owner 2026-11-09: a turn that called `schedule_wakeup` gets the ✅/❌ card after its answer;
/// a request whose row is no longer waiting posts nothing.
#[tokio::test]
async fn a_wakeup_request_posts_the_confirm_card_after_the_answer() {
    let r = rig(&["asked for a wakeup", "again"]);
    let lounge = Arc::new(bot::lounge::Lounge::open(&r.tmp.path().join("bot.db")).unwrap());
    *r.backend.lounge.lock().unwrap() = Some(lounge.clone());
    let wake = lounge
        .create_wakeup(CID as i64, "check CI", 600, bot::lounge::now())
        .unwrap();
    *r.backend.wakeup_request.lock().unwrap() = Some((wake.id, "CI still running".into()));
    r.jobs.start(job("deploy", Some(900)), 0);
    settle(&r.jobs).await;
    let ok = format!("saengharness:wakeup:ok:{}", wake.id);
    {
        let state = r.fake.lock();
        let answer = state.sent.iter().position(is_summary).expect("answer sent");
        let card = state
            .sent
            .iter()
            .position(|(_, m)| m.content.contains(&format!("`w{}`", wake.id)))
            .expect("wakeup card sent");
        assert!(card > answer, "card before the answer");
        let m = &state.sent[card].1;
        assert!(m.content.contains("CI still running"), "{}", m.content);
        let ids = format!("{:?}", m.components);
        assert!(
            ids.contains(&ok) && ids.contains(&format!("saengharness:wakeup:no:{}", wake.id)),
            "{ids}"
        );
    }
    let before = r.fake.lock().sent.len();
    lounge
        .stop_wakeup(wake.id, bot::lounge::WAKE_REJECTED)
        .unwrap()
        .expect("stopped");
    *r.backend.wakeup_request.lock().unwrap() = Some((wake.id, String::new()));
    r.jobs.start(job("next", Some(901)), 0);
    settle(&r.jobs).await;
    let state = r.fake.lock();
    assert!(
        !state.sent[before..]
            .iter()
            .any(|(_, m)| format!("{:?}", m.components).contains(&ok)),
        "a stopped wakeup got a second card"
    );
}

#[tokio::test(start_paused = true)]
async fn continue_outranks_the_follow_up_chain() {
    // The chain was once offered on every finished turn, continue mode or not, so one finish
    // armed both (ROADMAP §5.1 D5). Owner 2026-11-23: continue > chain, one turn per finish.
    let r = rig(&["tests are still running", "step"]);
    r.jobs.continue_on(CID, 1);
    r.jobs.start(job("run tests", None), 0);
    settle(&r.jobs).await;
    tokio::time::sleep(Duration::from_secs(300)).await;
    settle(&r.jobs).await;
    assert!(
        !r.sent().iter().any(|s| s.contains("Auto follow-up")),
        "no chain card: {:?}",
        r.sent()
    );
    assert_eq!(r.prompts(), ["run tests", CONTINUE_NUDGE_PROMPT]);
}

fn has_kill(components: &[Component]) -> bool {
    components.iter().any(|c| match c {
        Component::ActionRow(row) => row
            .components
            .iter()
            .any(|b| matches!(b, Component::Button(b) if b.custom_id.as_deref() == Some(KILL_ID))),
        _ => false,
    })
}

#[tokio::test]
async fn the_connecting_card_carries_the_kill_button() {
    let r = rig(&["hi"]);
    r.jobs.start(job("go", None), 0);
    settle(&r.jobs).await;
    let state = r.fake.lock();
    let (_, card) = state.sent.first().expect("connecting card sent");
    assert!(has_kill(&card.components), "{:?}", card.components);
}

/// Until `ok` holds (real time, 10 s cap).
async fn until(what: &str, mut ok: impl FnMut() -> bool) {
    for _ in 0..500 {
        if ok() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("timed out waiting for {what}");
}

/// `!clear` (owner 2026-11-18): the rules are never sent again; the thread is deleted next.
#[tokio::test]
async fn clear_sends_nothing_to_the_backend() {
    let r = rig(&[]);
    *r.backend.rules.lock().unwrap() = "## Rules\nbe terse".into();
    r.jobs.clear_reset(CID);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(r.prompts().is_empty(), "{:?}", r.prompts());
}

/// `memory::MIGRATIONS` then `bot::MIGRATIONS` (feedback `reply_messages`), as
/// `wiring::open_feed` opens it.
const FEED_MIGRATIONS: &[common::store::Migrations] = &[memory::MIGRATIONS, bot::MIGRATIONS];

fn with_feed(r: &Rig) -> Arc<Feed> {
    let dir = r.tmp.path();
    let settings = common::config::load(&dir.join("config.toml"), |_: &str| None).unwrap();
    let feed = Feed::open(
        &dir.join("memory.db"),
        FEED_MIGRATIONS,
        &settings,
        dir.join("traces"),
    )
    .unwrap();
    let feed = Arc::new(feed);
    *r.backend.feed.lock().unwrap() = Some(feed.clone());
    feed
}

fn feed_count(feed: &Feed, sql: &str) -> i64 {
    feed.with(|c| c.query_row(sql, [], |row| row.get(0)).unwrap())
}

/// ROADMAP §4 v2 auto-improve (owner gate A, 2026-11-23): the thread's pinned skills land on the
/// turn's experience row, so `learning::skill_fail_stats` can see a failing skill.
#[tokio::test]
async fn a_finished_job_records_the_threads_pinned_skills() {
    let r = rig(&["fixed it"]);
    let feed = with_feed(&r);
    *r.backend.skills.lock().unwrap() = Some(vec!["rust-review".to_owned()]);
    r.jobs.start(job("fix the parser", Some(900)), 0);
    settle(&r.jobs).await;
    let skills: Option<String> = feed.with(|c| {
        c.query_row("SELECT active_skills FROM experience", [], |row| row.get(0))
            .unwrap()
    });
    assert_eq!(skills.as_deref(), Some(r#"["rust-review"]"#));
}

#[tokio::test]
async fn a_finished_job_records_experience_and_stores_its_turn_without_a_queue_row() {
    let r = rig(&["fixed it"]);
    let feed = with_feed(&r);
    r.jobs.start(job("fix the parser", Some(900)), 0);
    settle(&r.jobs).await;
    assert_eq!(
        feed_count(
            &feed,
            "SELECT COUNT(*) FROM experience WHERE status = 'done' AND channel = 42"
        ),
        1
    );
    assert_eq!(feed_count(&feed, "SELECT COUNT(*) FROM user_prompts"), 1);
    // The continuity registry mirrors the same turn (`session_registry.record_turn`).
    assert_eq!(
        feed_count(
            &feed,
            "SELECT COUNT(*) FROM registry_turns WHERE channel_id = 42 AND status = 'done' AND verified IS NULL AND usable_for_instruction = 1"
        ),
        1
    );
    assert_eq!(
        feed_count(&feed, "SELECT COUNT(*) FROM registry_sessions"),
        1
    );
}

#[tokio::test]
async fn a_finished_job_stores_the_turn_tokens_on_experience_and_registry_rows() {
    let r = rig(&["fixed it"]);
    let feed = with_feed(&r);
    *r.backend.tokens.lock().unwrap() = serde_json::json!({"badge": null, "billed": 559, "input": 3, "cache_read": 500, "cache_write": 16});
    r.jobs.start(job("fix the parser", Some(900)), 0);
    settle(&r.jobs).await;
    for table in ["experience", "registry_turns"] {
        assert_eq!(
            feed_count(
                &feed,
                &format!(
                    "SELECT COUNT(*) FROM {table} WHERE json_extract(tokens, '$.cache_read') = 500"
                )
            ),
            1,
            "{table}"
        );
    }
}

#[tokio::test]
async fn a_delivered_answer_maps_every_chunk_id_to_the_job() {
    // Feedback wiring: every posted chunk, never the deleted progress card.
    let long = format!("{} {}", "x".repeat(2500), "y".repeat(2500));
    let r = rig(&[long.as_str()]);
    let feed = with_feed(&r);
    r.jobs.start(job("fix the parser", Some(900)), 0);
    settle(&r.jobs).await;
    // Sent after the progress card: the header chunk plus every body chunk.
    let sent = r.sent();
    let header = sent
        .iter()
        .position(|s| s.contains("xxxx"))
        .expect("answer sent")
        - 1;
    let chunks = sent.len() - header;
    assert!(chunks >= 3, "{sent:?}");
    assert_eq!(
        feed_count(
            &feed,
            "SELECT COUNT(*) FROM reply_messages r JOIN experience e ON e.job_id = r.job_id WHERE r.channel_id = 42"
        ),
        chunks as i64
    );
}

#[tokio::test]
async fn clear_ends_the_channel_memory_session() {
    let r = rig(&["fixed it"]);
    let feed = with_feed(&r);
    r.jobs.start(job("fix the parser", Some(900)), 0);
    settle(&r.jobs).await;
    r.jobs.clear_reset(CID);
    assert_eq!(
        feed_count(
            &feed,
            "SELECT COUNT(*) FROM sessions WHERE status = 'completed'"
        ),
        1
    );
}

/// Skill lock: `!skill on|off`'s backend turn waits for the running
/// job instead of racing it on the same session.
#[tokio::test]
async fn skill_side_turn_waits_for_the_running_job() {
    let r = rig(&["job reply", "ack"]);
    *r.backend.hold.lock().unwrap() = Duration::from_millis(150);
    r.jobs.start(job("long job", None), 0);
    until("the job's run", || {
        !r.backend.calls.lock().unwrap().is_empty()
    })
    .await;
    let out = r.jobs.side_turn(CID, "Cancel all".into()).await;
    assert_eq!(r.backend.peak.load(Ordering::SeqCst), 1, "turns overlapped");
    assert_eq!(r.prompts(), ["long job", "Cancel all"]);
    assert_eq!(out, "ack");
}

/// The `JobControl` plumbing the commands call: each lands on the session store or backend.
#[tokio::test]
async fn job_control_reaches_the_session_store_and_the_backend() {
    let r = rig(&["done"]);
    assert!(r.jobs.set_backend(CID, "agy"));
    assert_eq!(r.jobs.shared().sessions.get_backend(CID), "agy");
    assert!(r.jobs.arm_force_new(CID));
    assert!(r.jobs.shared().sessions.consume_force_new(CID));
    assert_eq!(r.jobs.repo(CID), None);
    r.jobs.shared().sessions.save_pending_repo(CID, "C:/repo");
    assert_eq!(r.jobs.repo(CID).as_deref(), Some("C:/repo"));
    assert_eq!(r.jobs.ping_new_thread("claude", CID), "");
    let (_, rx) = r
        .jobs
        .start_watched(job("watched", None))
        .expect("consumer alive");
    assert_eq!(rx.await.unwrap(), (false, "done".to_owned()));
}

/// A backend that overrides only `run` gets the trait's defaults: nothing stashed, Thai reply
/// language, auto follow-up on.
#[test]
fn run_backend_defaults_leave_every_hook_empty() {
    struct Bare;
    impl RunBackend for Bare {
        fn run(&self, _: &str, _: &str, _: u64, _: &str) -> String {
            String::new()
        }
    }
    let b = Bare;
    assert_eq!(b.ping_new_thread("claude", CID), "");
    assert_eq!(b.reply_language(), bot::clear::REPLY_LANGUAGE_DEFAULT);
    assert!(b.lounge().is_none() && b.ledger().is_none());
    assert!(b.auto_followup());
    assert!(b.take_job_logs("j").is_none());
    assert!(b.card_meter("claude", CID).is_none());
    assert_eq!(b.usage_limits("claude", CID), None);
    assert_eq!(b.take_turn_stats("j"), None);
}

#[tokio::test]
async fn carryover_mute_is_stored_per_repo() {
    let r = rig(&[]);
    assert!(r.jobs.mute_carryover("C:/repo"));
    let conn = open(r.tmp.path());
    assert!(carryover_muted_at(&conn, "C:/repo").is_some());
    assert!(carryover_muted_at(&conn, "C:/other").is_none());
}

// ---- recovery ----

#[tokio::test]
async fn a_pending_marker_is_recovered_silently() {
    let r = rig(&[]);
    let dir = r.jobs.shared().sessions.prepare(CID).unwrap();
    let (stdout, stderr) = job_io_paths(&dir, "deadbeef");
    std::fs::write(&stdout, "recovered answer").unwrap();
    let marker = Marker {
        job_id: "deadbeef".into(),
        channel_id: CID,
        backend: "anvil".into(),
        prompt: "old prompt".into(),
        message_id: Some(900),
        connecting_message_id: Some(901),
        output_file: stdout.to_string_lossy().into_owned(),
        error_file: stderr.to_string_lossy().into_owned(),
        pid: None,
        cli_image: None,
        started_at: 0.0,
        kind: bot::dispatch::TurnKind::Owner,
    };
    Pending::new(open(r.tmp.path())).write(&marker).unwrap();
    assert_eq!(r.jobs.recover_pending().await, 1);
    assert_eq!(
        r.reactions(),
        [(900, "⏳".to_owned(), false), (900, "✅".to_owned(), true)]
    );
    assert_eq!(r.fake.lock().deletes, [901]);
    assert!(r.sent().is_empty(), "recovery posts nothing");
    let transcript = r.jobs.shared().sessions.load_transcript(CID);
    assert_eq!(transcript[0].result, "recovered answer");
    assert!(Pending::new(open(r.tmp.path())).load_all().is_empty());
    assert!(!stdout.exists());
}

/// Recovery runs on Ready while the consumer may already run a job: that job's own marker is
/// live, not a leftover (markers load before any job can start).
#[tokio::test]
async fn recovery_skips_the_marker_of_a_job_still_running() {
    let r = rig(&["answer"]);
    *r.backend.hold.lock().unwrap() = Duration::from_millis(500);
    r.jobs.start(job("hello", None), 0);
    until("the job's marker", || {
        !Pending::new(open(r.tmp.path())).load_all().is_empty()
    })
    .await;
    assert_eq!(r.jobs.recover_pending().await, 0);
    assert_eq!(Pending::new(open(r.tmp.path())).load_all().len(), 1);
}

// ---- post-turn check: sloppy guard, verify gate, rule check (`_background_check`) ----

fn git(repo: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args(args)
        .current_dir(repo)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
}

/// A committed repo with the file src/app.py.
fn git_repo(dir: &Path) -> PathBuf {
    let repo = dir.join("repo");
    std::fs::create_dir_all(repo.join("src")).unwrap();
    git(&repo, &["init", "-q"]);
    git(&repo, &["config", "user.email", "t@t"]);
    git(&repo, &["config", "user.name", "t"]);
    std::fs::write(repo.join("src").join("app.py"), "x = 1\n").unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "init"]);
    repo
}

/// The turn rewrites src/app.py with `text`.
fn edits(r: &Rig, repo: &Path, text: &'static str) {
    let file = repo.join("src").join("app.py");
    *r.backend.on_run.lock().unwrap() =
        Some(Box::new(move || std::fs::write(&file, text).unwrap()));
}

fn in_repo(prompt: &str, repo: &Path) -> Job {
    Job {
        repo: Some(repo.to_path_buf()),
        backend: None,
        ..job(prompt, Some(900))
    }
}

/// The `saengharness:notice:` button of a held notice.
fn notice_button(m: &Message) -> Option<String> {
    m.components.iter().find_map(|row| match row {
        Component::ActionRow(row) => row.components.iter().find_map(|c| match c {
            Component::Button(b) => b
                .custom_id
                .clone()
                .filter(|id| id.starts_with("saengharness:notice:")),
            _ => None,
        }),
        _ => None,
    })
}

/// The sent messages whose content or embed title holds `needle`.
fn sent_with(r: &Rig, needle: &str) -> Vec<Message> {
    r.fake
        .lock()
        .sent
        .iter()
        .map(|(_, m)| m.clone())
        .filter(|m| {
            m.content.contains(needle)
                || m.embeds
                    .iter()
                    .any(|e| e.title.as_deref().unwrap_or("").contains(needle))
        })
        .collect()
}

/// Every button custom id of a sent message.
fn button_ids(m: &Message) -> Vec<String> {
    m.components
        .iter()
        .filter_map(|component| match component {
            Component::ActionRow(row) => Some(&row.components),
            _ => None,
        })
        .flatten()
        .filter_map(|component| match component {
            Component::Button(button) => button.custom_id.clone(),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn a_rule_check_finding_posts_a_folded_detail_notice() {
    // R1: an English final reply to a Thai owner prompt.
    let r = rig(&[
        "I updated the config file and all the tests pass now, nothing else is pending here.",
    ]);
    let repo = git_repo(r.tmp.path());
    *r.backend.rule_trailer.lock().unwrap() = Some(String::new());
    r.jobs.start(in_repo("แก้ bug", &repo), 0);
    settle(&r.jobs).await;
    until("the rule-check notice", || {
        !sent_with(&r, "backend ไม่ทำตามกฎ").is_empty()
    })
    .await;
    let notices = sent_with(&r, "backend ไม่ทำตามกฎ");
    assert_eq!(notices.len(), 1);
    let embed = &notices[0].embeds[0];
    assert_eq!(embed.color, Some(0xE6_7E_22));
    assert_eq!(
        embed.description, None,
        "the report is folded behind the button"
    );
    assert!(
        notice_button(&notices[0]).is_some(),
        "{:?}",
        notices[0].components
    );
}

/// The post-turn seam with `SAENGHARNESS_VERIFY` on and `command` as the suite.
fn verify_with(r: &Rig, command: &str) -> Arc<PostTurn> {
    let post = Arc::new(PostTurn {
        checks: bot::bg_check::BgCheck::new(2),
        verify: bot::verify_gate::VerifySettings {
            enabled: true,
            command: Some(command.to_owned()),
            timeout_s: 60,
        },
        db: r.tmp.path().join("bot.db"),
    });
    *r.backend.post_check.lock().unwrap() = Some(post.clone());
    post
}

#[tokio::test]
async fn a_red_suite_posts_the_held_repair_prompt_and_records_unverified_false() {
    let r = rig(&["done"]);
    let feed = with_feed(&r);
    let repo = git_repo(r.tmp.path());
    verify_with(&r, "echo FAILED test_app& exit /b 1");
    edits(&r, &repo, "x = 2\n");
    r.jobs.start(in_repo("fix it", &repo), 0);
    settle(&r.jobs).await;
    until("the red verdict", || {
        feed_count(
            &feed,
            "SELECT COUNT(*) FROM registry_turns WHERE verified = 0",
        ) == 1
    })
    .await;
    let notices = sent_with(&r, "เทสต์ไม่ผ่าน");
    assert_eq!(notices.len(), 1, "{:?}", r.sent());
    assert!(notices[0].content.starts_with("⚠️ เทสต์ไม่ผ่าน"));
    assert!(notice_button(&notices[0]).is_some());
    assert!(
        !r.sent().iter().any(|s| s.contains("FAILED test_app")),
        "the repair prompt stays folded; the bot never sends it"
    );
    assert_eq!(r.prompts().len(), 1, "no auto fix job");
    assert_eq!(
        feed_count(
            &feed,
            "SELECT COUNT(*) FROM registry_turns WHERE usable_for_instruction = 0"
        ),
        1
    );
    assert_eq!(
        feed_count(&feed, "SELECT COUNT(*) FROM experience WHERE verified = 0"),
        1
    );
}

#[tokio::test]
async fn verify_off_scans_but_records_the_turn_unverified() {
    let r = rig(&["done"]);
    let feed = with_feed(&r);
    let repo = git_repo(r.tmp.path());
    let post = verify_with(&r, "echo FAILED test_app& exit /b 1");
    *r.backend.post_check.lock().unwrap() = Some(Arc::new(PostTurn {
        checks: post.checks.clone(),
        verify: bot::verify_gate::VerifySettings {
            enabled: false,
            ..post.verify.clone()
        },
        db: post.db.clone(),
    }));
    edits(&r, &repo, "x = 2\n");
    r.jobs.start(in_repo("fix it", &repo), 0);
    settle(&r.jobs).await;
    until("the turn row", || {
        feed_count(
            &feed,
            "SELECT COUNT(*) FROM registry_turns WHERE verified IS NULL",
        ) == 1
    })
    .await;
    assert!(sent_with(&r, "เทสต์ไม่ผ่าน").is_empty());
}

#[tokio::test]
async fn a_green_suite_settles_verified_true_and_posts_no_notice() {
    let r = rig(&["done"]);
    let feed = with_feed(&r);
    let repo = git_repo(r.tmp.path());
    verify_with(&r, "echo ok& exit /b 0");
    edits(&r, &repo, "x = 2\n");
    r.jobs.start(in_repo("fix it", &repo), 0);
    settle(&r.jobs).await;
    until("the green verdict", || {
        feed_count(
            &feed,
            "SELECT COUNT(*) FROM registry_turns WHERE verified = 1",
        ) == 1
    })
    .await;
    assert!(sent_with(&r, "เทสต์ไม่ผ่าน").is_empty(), "{:?}", r.sent());
    assert!(
        r.fake
            .lock()
            .sent
            .iter()
            .all(|(_, m)| notice_button(m).is_none()),
        "a green run posted a notice"
    );
}

/// Owner 2026-11-21: a turn that changed the tree ends with the feedback card — no model call;
/// pressing it is the only way the model is asked. Owner 2026-12-07: the same row carries the
/// sync-docs button (docs/sync-docs.md).
#[tokio::test]
async fn a_changed_tree_offers_the_feedback_and_sync_docs_buttons() {
    let r = rig(&["done"]);
    let repo = git_repo(r.tmp.path());
    edits(&r, &repo, "x = 2\n");
    r.jobs.start(in_repo("fix it", &repo), 0);
    settle(&r.jobs).await;
    until("the feedback card", || {
        !sent_with(&r, "📝 **รีวิว").is_empty()
    })
    .await;
    let cards = sent_with(&r, "📝 **รีวิว");
    assert_eq!(cards.len(), 1, "{:?}", r.sent());
    assert_eq!(
        button_ids(&cards[0]),
        [
            bot::llm_feedback::CUSTOM_ID,
            bot::llm_feedback::SYNC_DOCS_CUSTOM_ID
        ]
    );
    assert_eq!(r.prompts().len(), 1, "the card asks nothing by itself");
}

/// ROADMAP §4 P3: a goal loop turn that changes the tree posts no feedback card (one card per
/// unattended loop turn was spam); the owner's own turn still gets it.
#[tokio::test]
async fn a_goal_loop_turn_offers_no_feedback_card() {
    let r = rig(&["done"]);
    let repo = git_repo(r.tmp.path());
    edits(&r, &repo, "x = 2\n");
    let mut turn = in_repo(bot::goal::GOAL_LOOP_PROMPT, &repo);
    turn.kind = bot::dispatch::TurnKind::GoalLoop;
    r.jobs.start(turn, 0);
    settle(&r.jobs).await;
    // The card posts from the post-turn task: the owner-turn twin
    // (`a_changed_tree_offers_the_one_button_feedback_card`) sees it well inside this window.
    for _ in 0..120 {
        if !sent_with(&r, "📝 **รีว").is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(r.prompts().len(), 1);
    assert!(sent_with(&r, "📝 **รีวิว").is_empty(), "{:?}", r.sent());
}

/// Owner 2026-11-27: the repair turn is the plain ask plus the reason; no stored row is quoted.
#[tokio::test]
async fn the_feedback_repair_turn_quotes_no_stored_item() {
    let r = rig(&[
        "<llm_feedback>not json</llm_feedback>",
        "<llm_feedback>{\"items\":[]}</llm_feedback>",
    ]);
    let stored = bot::llm_feedback::Item {
        kind: "tool".into(),
        text: "the terminal needs --timeout".into(),
        fix: String::new(),
    };
    let old = bot::llm_feedback::Meta {
        job: "older".into(),
        channel: CID,
        repo: String::new(),
        backend: "anvil".into(),
        model: String::new(),
        role: String::new(),
    };
    bot::llm_feedback::insert(&open(r.tmp.path()), &old, &[stored]).unwrap();
    r.jobs.start(feedback_job(None), 0);
    settle(&r.jobs).await;
    let prompts = r.prompts();
    assert_eq!(prompts.len(), 2, "{prompts:?}");
    assert!(
        prompts[1].starts_with(bot::llm_feedback::ASK_PROMPT)
            && !prompts[1].contains("the terminal needs --timeout"),
        "{}",
        prompts[1]
    );
}

/// Owner 2026-11-21: a feedback turn stores its block in the bot db and the thread shows one
/// confirmation line instead of the model's marker text.
#[tokio::test]
async fn a_feedback_turn_stores_its_block_and_shows_one_confirmation_line() {
    let r = rig(&[
        "sure\n<llm_feedback>{\"items\":[{\"kind\":\"tool\",\"text\":\"read_files is slow\"},{\"kind\":\"rule\",\"text\":\"the rules repeat\"}]}</llm_feedback>",
    ]);
    r.jobs.start(feedback_job(Some(11)), 0);
    settle(&r.jobs).await;
    assert_eq!(r.answer(), Some(bot::llm_feedback::confirmation(2, 2)));
    let conn = open(r.tmp.path());
    assert_eq!(bot::llm_feedback::count(&conn, "").unwrap(), 2);
}

/// Owner 2026-11-27: the ask is the plain prompt (no stored row quoted back); a new item is
/// stored next to the old one and nothing raw leaks.
#[tokio::test]
async fn a_feedback_turn_sends_the_plain_ask() {
    let reply = "ok
<llm_feedback>{\"items\":[{\"kind\":\"tool\",\"text\":\"a new one\"}]}</llm_feedback>";
    let r = rig(&[reply]);
    r.jobs.shared().sessions.save_pending_repo(CID, "C:/repo");
    let old = bot::llm_feedback::Meta {
        job: "older".into(),
        channel: CID,
        repo: bot::llm_feedback::repo_key(Some("C:/repo")),
        backend: "anvil".into(),
        model: String::new(),
        role: String::new(),
    };
    let stored = bot::llm_feedback::Item {
        kind: "tool".into(),
        text: "the terminal needs --timeout".into(),
        fix: String::new(),
    };
    assert_eq!(
        bot::llm_feedback::insert(&open(r.tmp.path()), &old, &[stored]).unwrap(),
        1
    );
    r.jobs.start(feedback_job(Some(900)), 0);
    settle(&r.jobs).await;
    let prompts = r.prompts();
    assert!(
        prompts[0].starts_with(bot::llm_feedback::ASK_PROMPT)
            && !prompts[0].contains("the terminal needs --timeout"),
        "the ask is the plain prompt, no stored row: {}",
        prompts[0]
    );
    assert_eq!(
        bot::llm_feedback::count(
            &open(r.tmp.path()),
            &bot::llm_feedback::repo_key(Some("C:/repo"))
        )
        .unwrap(),
        2,
        "the new item joined the old one"
    );
    assert!(
        sent_with(&r, "<llm_feedback>").is_empty(),
        "the block never reaches the chat: {:?}",
        r.sent()
    );
}

/// A child folder `agents/<name>/` of the thread's session dir: `agent.json` and a session file.
fn child_folder(r: &Rig, name: &str, role: &str) {
    let dir = r.jobs.shared().sessions.dir(CID).join("agents").join(name);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("agent.json"),
        format!(r#"{{"description":"d","model":"m","agent":"{role}"}}"#),
    )
    .unwrap();
    std::fs::write(dir.join("main.json"), "{}").unwrap();
}

fn items_block(text: &str) -> String {
    format!(r#"<llm_feedback>{{"items":[{{"kind":"tool","text":"{text}"}}]}}</llm_feedback>"#)
}

fn feedback_roles(r: &Rig) -> Vec<(String, String)> {
    open(r.tmp.path())
        .prepare("SELECT role, text FROM llm_feedback ORDER BY id")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

/// Owner 2026-11-27: in orchestrator mode the orchestrator's feedback turn is followed by one ask
/// per recent sub-agent (the plain ask, its own role stored with its rows); a failed child is
/// skipped and the next still runs; one combined line names every agent.
#[tokio::test]
async fn an_orchestrator_feedback_turn_also_asks_its_children() {
    let r = rig(&[&items_block("orchestrator note")]);
    *r.backend.mode.lock().unwrap() = bot::orchestrator::Mode::Orchestrator;
    child_folder(&r, "a-broken", "scout");
    child_folder(&r, "b-coder", "coder");
    child_folder(&r, "c-reviewer", "reviewer");
    {
        let mut replies = r.backend.child_replies.lock().unwrap();
        replies.insert("a-broken".into(), Err("spawn failed".into()));
        replies.insert("b-coder".into(), Ok(items_block("coder note")));
        replies.insert("c-reviewer".into(), Ok(items_block("reviewer note")));
    }
    let ask = Job {
        backend: Some("anvil"),
        ..feedback_job(Some(920))
    };
    r.jobs.start(ask, 0);
    settle(&r.jobs).await;
    let mut asked: Vec<String> = r
        .backend
        .child_calls
        .lock()
        .unwrap()
        .iter()
        .map(|(role, prompt)| {
            assert_eq!(prompt, bot::llm_feedback::ASK_PROMPT);
            role.clone()
        })
        .collect();
    asked.sort();
    assert_eq!(
        asked,
        ["coder", "reviewer", "scout"],
        "the failed child did not stop the rest"
    );
    let mut rows = feedback_roles(&r);
    rows.sort();
    assert_eq!(
        rows,
        [
            ("coder".to_owned(), "coder note".to_owned()),
            ("orchestrator".to_owned(), "orchestrator note".to_owned()),
            ("reviewer".to_owned(), "reviewer note".to_owned()),
        ]
    );
    let line = r.answer().unwrap();
    assert!(
        line.starts_with("📝 feedback: 3 ใหม่ · ทั้งหมด 3 (")
            && line.contains("orchestrator 1")
            && line.contains("coder 1")
            && line.contains("reviewer 1"),
        "{line}"
    );
}

/// Owner 2026-11-27 (drift review): an orchestrator block that is still unreadable after the
/// repair turn keeps its note on the visible line next to the child counts.
#[tokio::test]
async fn a_malformed_orchestrator_note_stays_visible_next_to_the_child_counts() {
    let r = rig(&[
        "<llm_feedback>not json</llm_feedback>",
        "<llm_feedback>still not json</llm_feedback>",
    ]);
    *r.backend.mode.lock().unwrap() = bot::orchestrator::Mode::Orchestrator;
    child_folder(&r, "b-coder", "coder");
    r.backend
        .child_replies
        .lock()
        .unwrap()
        .insert("b-coder".into(), Ok(items_block("coder note")));
    let ask = Job {
        backend: Some("anvil"),
        ..feedback_job(Some(940))
    };
    r.jobs.start(ask, 0);
    settle(&r.jobs).await;
    let line = r.answer().unwrap();
    assert!(
        line.contains(&bot::llm_feedback::malformed_note("the block is not JSON")),
        "{line}"
    );
    assert!(line.contains("coder 1"), "{line}");
}

/// Owner 2026-11-27 (token cost): children whose answers stored no rows are not asked again by the
/// next feedback turn while their session is unchanged (the cut-off is the previous ask, not the
/// newest stored row).
#[tokio::test]
async fn an_unchanged_child_is_not_asked_again_after_an_empty_answer() {
    let empty = r#"<llm_feedback>{"items":[]}</llm_feedback>"#;
    let r = rig(&[empty, empty]);
    *r.backend.mode.lock().unwrap() = bot::orchestrator::Mode::Orchestrator;
    child_folder(&r, "b-coder", "coder");
    child_folder(&r, "c-reviewer", "reviewer");
    {
        let mut replies = r.backend.child_replies.lock().unwrap();
        replies.insert("b-coder".into(), Ok(empty.into()));
        replies.insert("c-reviewer".into(), Ok(empty.into()));
    }
    let ask = |m| Job {
        backend: Some("anvil"),
        ..feedback_job(Some(m))
    };
    r.jobs.start(ask(930), 0);
    settle(&r.jobs).await;
    assert_eq!(r.backend.child_calls.lock().unwrap().len(), 2);
    r.jobs.start(ask(931), 0);
    settle(&r.jobs).await;
    assert_eq!(
        r.backend.child_calls.lock().unwrap().len(),
        2,
        "no child re-asked"
    );
    assert!(feedback_roles(&r).is_empty());
}

/// Owner 2026-11-27: a direct Anvil turn (and a Claude one) asks no child even when an `agents`
/// folder exists, and its row carries `base3` (`''` on Claude).
#[tokio::test]
async fn a_direct_feedback_turn_asks_no_child() {
    let r = rig(&[&items_block("direct note")]);
    child_folder(&r, "b-coder", "coder");
    let ask = Job {
        backend: Some("anvil"),
        ..feedback_job(Some(921))
    };
    r.jobs.start(ask, 0);
    settle(&r.jobs).await;
    assert!(r.backend.child_calls.lock().unwrap().is_empty());
    assert_eq!(
        feedback_roles(&r),
        [("base3".to_owned(), "direct note".to_owned())]
    );
    assert_eq!(r.answer(), Some(bot::llm_feedback::confirmation(1, 1)));
}

/// Owner 2026-11-22 (job f2081df6 posted the raw `<llm_feedback>` block): the feedback turn is
/// recognized by the job's own prompt, never by the composed one — a preference block (or the
/// memory suffix, a goal, the language anchor) rides the same prompt, so an equality check against
/// `ASK_PROMPT` missed the turn and the block went to Discord as chat text.
#[tokio::test]
async fn a_feedback_turn_with_injected_blocks_still_stores_its_block() {
    let r = rig(&[
        "sure\n<llm_feedback>{\"items\":[{\"kind\":\"tool\",\"text\":\"cargo test rebuilds the whole tree\"}]}</llm_feedback>",
    ]);
    let (_, repo, key) = goal_rig(&r);
    let prefs = r
        .backend
        .preferences
        .lock()
        .unwrap()
        .clone()
        .expect("preferences wired");
    prefs
        .add(
            "Reply in Thai",
            Scope::Repo {
                repo_key: key.clone(),
            },
            None,
            None,
            preference::now(),
        )
        .unwrap();
    let mut feedback = feedback_job(None);
    feedback.repo = Some(repo.clone());
    r.jobs.start(feedback, 0);
    settle(&r.jobs).await;
    let prompt = r.prompts().pop().expect("a prompt");
    assert!(
        prompt.contains("[Owner preferences for this scope"),
        "the turn really carried an injected block: {prompt}"
    );
    assert_eq!(r.answer(), Some(bot::llm_feedback::confirmation(1, 1)));
    let conn = open(r.tmp.path());
    assert_eq!(
        bot::llm_feedback::count(&conn, &key).unwrap(),
        1,
        "stored under the project key the preference uses"
    );
}

/// Owner 2026-11-22: a block that did not read gets exactly one repair turn — the reason and the
/// exact shape — and the second answer is stored and shown as the confirmation line.
#[tokio::test]
async fn a_malformed_feedback_block_gets_one_repair_turn() {
    let r = rig(&[
        "I could not decide\n<llm_feedback>not json at all</llm_feedback>",
        "<llm_feedback>{\"items\":[{\"kind\":\"tool\",\"text\":\"the gate is slow\"}]}</llm_feedback>",
    ]);
    r.jobs.start(feedback_job(None), 0);
    settle(&r.jobs).await;
    let prompts = r.prompts();
    assert_eq!(prompts.len(), 2, "exactly one repair turn: {prompts:?}");
    assert!(
        prompts[1].contains("the block is not JSON")
            && prompts[1].contains(bot::llm_feedback::SHAPE),
        "the repair turn names the reason and the shape: {}",
        prompts[1]
    );
    assert_eq!(r.answer(), Some(bot::llm_feedback::confirmation(1, 1)));
    let conn = open(r.tmp.path());
    assert_eq!(bot::llm_feedback::count(&conn, "").unwrap(), 1);
}

/// A second unreadable block stops: two turns at most, the shape note is the visible line and
/// nothing is stored (no loop, no third ask).
#[tokio::test]
async fn a_second_malformed_block_posts_the_note_and_asks_no_more() {
    let bad = "nope\n<llm_feedback>still not json</llm_feedback>";
    let r = rig(&[bad, bad]);
    r.jobs.start(feedback_job(None), 0);
    settle(&r.jobs).await;
    assert_eq!(r.prompts().len(), 2, "never a third ask");
    let answer = r.answer().expect("an answer");
    assert!(
        answer.contains(bot::llm_feedback::SHAPE) && answer.contains("the block is not JSON"),
        "{answer}"
    );
    let conn = open(r.tmp.path());
    assert_eq!(bot::llm_feedback::count(&conn, "").unwrap(), 0);
}

/// Owner 2026-11-22 (`!auto`): the chips that are not commit/merge/test work are queued as the
/// next turns (no card), the forbidden one is skipped, and a turn with no chip gets one reminder.
#[tokio::test]
async fn auto_mode_queues_the_chips_that_are_not_commit_or_test_work() {
    let r = rig(&[
        "turn one",
        "the queued chip's answer",
        "the reminder's answer, still no block",
        "never reached",
    ]);
    let chips = |label: &str, prompt: &str| bot::claude::stream::FollowupChip {
        label: label.into(),
        prompt: prompt.into(),
    };
    r.backend.chip_batches.lock().unwrap().extend([
        vec![
            chips("Add the module", "Add the auto-chip module"),
            chips("Merge", "Merge the branch into main"),
        ],
        Vec::new(),
        Vec::new(),
    ]);
    auto_on(&r);
    r.jobs.start(job("do the work", Some(900)), 0);
    settle(&r.jobs).await;
    until("the whole auto chain", || r.prompts().len() >= 3).await;
    settle(&r.jobs).await;
    let prompts = r.prompts();
    assert_eq!(prompts[0], "do the work", "{prompts:?}");
    assert_eq!(
        prompts[1], "Add the auto-chip module",
        "the allowed chip is the next turn: {prompts:?}"
    );
    assert_eq!(
        prompts[2],
        bot::auto_chip::REMIND_PROMPT,
        "a turn with no chip asks once: {prompts:?}"
    );
    assert_eq!(prompts.len(), 3, "a second empty turn stops the loop");
    // ROADMAP §3 P1: the held-back Merge chip reaches the owner on its own card.
    assert_eq!(
        card_rows(&r, "followup"),
        1,
        "one card, the held-back chip only"
    );
    let all = format!("{:?}", sent_with(&r, ""));
    assert!(
        all.contains("**Merge**") && !all.contains("**Add the module**"),
        "the card holds the held-back chip only: {all}"
    );
    assert!(
        !sent_with(&r, "`!auto`").is_empty(),
        "each step is announced: {:?}",
        r.sent()
    );
}

/// A reminder that worked (chips came back) clears the flag: the next empty streak is asked
/// again, and only two empty turns in a row stop the chain.
#[tokio::test]
async fn auto_mode_reminds_again_after_a_turn_with_chips() {
    let r = rig(&[
        "turn one, no block",
        "the reminder's answer, with a block",
        "the queued chip's answer, no block",
        "the second reminder's answer, still no block",
        "never reached",
    ]);
    let chip = bot::claude::stream::FollowupChip {
        label: "Add the module".into(),
        prompt: "Add the auto-chip module".into(),
    };
    r.backend
        .chip_batches
        .lock()
        .unwrap()
        .extend([Vec::new(), vec![chip], Vec::new(), Vec::new()]);
    auto_on(&r);
    r.jobs.start(job("do the work", Some(900)), 0);
    settle(&r.jobs).await;
    until("the whole auto chain", || r.prompts().len() >= 4).await;
    settle(&r.jobs).await;
    let prompts = r.prompts();
    let remind = bot::auto_chip::REMIND_PROMPT;
    assert_eq!(prompts[1], remind, "{prompts:?}");
    assert_eq!(prompts[2], "Add the auto-chip module", "{prompts:?}");
    assert_eq!(prompts[3], remind, "asked again after chips: {prompts:?}");
    assert_eq!(prompts.len(), 4, "a second empty turn in a row stops");
}

/// Owner 2026-11-22: the allowed chips go out as ONE turn shaped like the card's own multi-select
/// pick (`cards::multi_prompt`), so the model ranks them and decides the order; the forbidden chip
/// is not in it.
#[tokio::test]
async fn auto_mode_sends_the_allowed_chips_as_one_turn() {
    let r = rig(&[
        "turn one",
        "the batch answer",
        "the reminder's answer, still no block",
        "never reached",
    ]);
    let chips = |label: &str, prompt: &str| bot::claude::stream::FollowupChip {
        label: label.into(),
        prompt: prompt.into(),
    };
    r.backend.chip_batches.lock().unwrap().extend([
        vec![
            chips("Docs", "Add the auto-chip docs page"),
            chips("Commit", "Commit the change"),
            chips("Store", "Write the store cases"),
            chips("Router", "Read the router"),
            chips("Count", "Count the chips"),
        ],
        Vec::new(),
        Vec::new(),
    ]);
    auto_on(&r);
    r.jobs.start(job("do the work", Some(900)), 0);
    settle(&r.jobs).await;
    until("the batch turn", || r.prompts().len() >= 2).await;
    settle(&r.jobs).await;
    let prompts = r.prompts();
    assert!(
        prompts[1].starts_with(
            "Do all 4 of these tasks in this turn:\n1. Add the auto-chip docs page\n2. Write the store cases\n3. Read the router\n4. Count the chips\n"
        ),
        "one multi-prompt turn with every allowed chip, card order: {}",
        prompts[1]
    );
    assert!(
        !prompts[1].contains("Commit the change"),
        "the forbidden chip is not in the batch: {}",
        prompts[1]
    );
    assert_eq!(
        card_rows(&r, "followup"),
        1,
        "the held-back Commit chip gets its own card"
    );
}

/// ROADMAP4 M3 (owner gate A 2026-11-24): on the real seam the second batch of a chain names the
/// first batch's chips under "Already offered in this chain" (normalized keys, `queued`) and
/// ends with the document-then-drop rule; the first batch carries the rule alone.
#[tokio::test]
async fn auto_mode_batches_carry_the_chain_ledger() {
    let r = rig(&["turn one", "batch one", "batch two", "never reached"]);
    let chip = |label: &str, prompt: &str| bot::claude::stream::FollowupChip {
        label: label.into(),
        prompt: prompt.into(),
    };
    r.backend.chip_batches.lock().unwrap().extend([
        vec![
            chip("ไล่ bullet 36 ตัว", "Chase the 36 bullets"),
            chip("Docs", "Add the docs page"),
        ],
        vec![
            chip("Store", "Write the store cases"),
            chip("Router", "Read the router"),
        ],
        Vec::new(),
    ]);
    auto_on(&r);
    r.jobs.start(job("do the work", Some(900)), 0);
    settle(&r.jobs).await;
    until("two batches", || r.prompts().len() >= 3).await;
    settle(&r.jobs).await;
    let prompts = r.prompts();
    // `multi_item::maybe_inject` appends its block after the batch, so the rule is inside.
    assert!(
        prompts[1].starts_with("Do all 2 of these tasks")
            && prompts[1].contains(bot::auto_chip::LEDGER_RULE)
            && !prompts[1].contains("Already offered"),
        "first batch: the rule alone: {}",
        prompts[1]
    );
    assert!(
        prompts[2].contains(&format!(
            "Already offered in this chain and not to be re-offered: ไล่ bullet # ตัว (queued); docs (queued).\n{}",
            bot::auto_chip::LEDGER_RULE
        )),
        "second batch names the first batch's chips: {}",
        prompts[2]
    );
}

/// ROADMAP §3 P1: the owner's own message is queued behind the running turn, so that turn queues
/// no auto chip — the queued turn's end decides the next step, and chains never stack.
#[tokio::test]
async fn auto_mode_queues_nothing_while_another_turn_waits_in_the_thread() {
    let r = rig(&["turn one", "turn two", "never reached", "never reached"]);
    *r.backend.hold.lock().unwrap() = Duration::from_millis(80);
    let chips = |label: &str, prompt: &str| bot::claude::stream::FollowupChip {
        label: label.into(),
        prompt: prompt.into(),
    };
    r.backend.chip_batches.lock().unwrap().extend([
        vec![chips("Docs", "Write the docs page")],
        vec![chips("Commit", "Commit the change")],
    ]);
    auto_on(&r);
    r.jobs.start(job("one", Some(900)), 0);
    r.jobs.start(job("two", Some(901)), 0);
    settle(&r.jobs).await;
    // The two owner jobs may start in either order under load (each `start` spawns); the set and
    // the count prove no auto turn ran.
    let mut prompts = r.prompts();
    prompts.sort();
    assert_eq!(
        prompts,
        ["one", "two"],
        "no auto turn behind a queued owner turn"
    );
}

/// ROADMAP §3 P2: a gate left open by an earlier turn still waits on the owner, so `!auto` queues
/// nothing (the goal loop's rule), not only when this turn opened it.
#[tokio::test]
async fn auto_mode_pauses_on_a_gate_an_earlier_turn_left_open() {
    let r = rig(&["turn one", "never reached"]);
    let gates = Arc::new(bot::gate::GateStore::new(
        common::store::open(&r.tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap(),
    ));
    *r.backend.gates.lock().unwrap() = Some(gates.clone());
    let repo = r.tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let path = repo.clone();
    let key = tokio::task::spawn_blocking(move || {
        bot::gate::repo_key(Some(path.to_string_lossy().as_ref()))
    })
    .await
    .unwrap();
    gates
        .open(
            &key,
            CID,
            "Which design?",
            &["A".into(), "B".into()],
            "design",
            "marker",
        )
        .expect("gate opened");
    r.backend
        .chip_batches
        .lock()
        .unwrap()
        .push_back(vec![bot::claude::stream::FollowupChip {
            label: "Docs".into(),
            prompt: "Write the docs page".into(),
        }]);
    auto_on(&r);
    let mut first = job("one", Some(900));
    first.repo = Some(repo);
    r.jobs.start(first, 0);
    settle(&r.jobs).await;
    let owner_words: Vec<String> = r
        .prompts()
        .iter()
        .map(|p| owner_part(p).to_string())
        .collect();
    assert_eq!(owner_words, ["one"], "no auto turn while a gate is open");
    // ROADMAP §3 P2: the pause is said in the thread, not only logged.
    let paused = bot::auto_chip::stopped(bot::auto_chip::Stop::Paused);
    assert!(
        r.sent().iter().any(|m| m.contains(&paused)),
        "the paused notice posts: {:?}",
        r.sent()
    );
}

/// Every chip names commit/merge/test work: nothing is queued, the card goes to the owner and the
/// loop stops (the mode stays on for the next owner turn).
#[tokio::test]
async fn auto_mode_stops_when_every_chip_is_commit_or_test_work() {
    let r = rig(&["turn one"]);
    let chips = |label: &str, prompt: &str| bot::claude::stream::FollowupChip {
        label: label.into(),
        prompt: prompt.into(),
    };
    r.backend.chip_batches.lock().unwrap().push_back(vec![
        chips("Merge", "Merge the branch into main"),
        chips("Test", "Run cargo test --all"),
    ]);
    auto_on(&r);
    r.jobs.start(job("do the work", Some(900)), 0);
    settle(&r.jobs).await;
    assert_eq!(r.prompts().len(), 1, "nothing is queued");
    assert_eq!(
        card_rows(&r, "followup"),
        1,
        "the owner gets the card: {:?}",
        r.sent()
    );
    assert!(
        !sent_with(&r, "`!auto`").is_empty(),
        "the stop is announced: {:?}",
        r.sent()
    );
    assert!(
        bot::auto_chip::enabled(&open(r.tmp.path()), CID),
        "the mode stays on for the next owner turn"
    );
}

/// ROADMAP4 M2 (owner gate A 2026-11-24, D2/D6): on the real seam an owner-action chip is carded,
/// never queued, and a chip already queued in this chain is dropped (no turn, no card) when the
/// model offers it again with a ticked counter; the chain then stops with `Stop::Repeats`.
#[tokio::test]
async fn auto_mode_cards_an_owner_action_chip_and_drops_a_repeat() {
    let r = rig(&["turn one", "auto one", "never reached", "never reached"]);
    let chip = |label: &str, prompt: &str| bot::claude::stream::FollowupChip {
        label: label.into(),
        prompt: prompt.into(),
    };
    r.backend.chip_batches.lock().unwrap().extend([
        vec![
            chip("ไล่ bullet 36 ตัว", "Chase the 36 bullets"),
            chip("กดยืนยัน w46 เพื่อให้ผมเดินงานต่ออัตโนมัติ", "Confirm w46"),
        ],
        vec![chip("ไล่ bullet 34 ตัว", "Chase the 34 bullets")],
    ]);
    auto_on(&r);
    r.jobs.start(job("do the work", Some(900)), 0);
    settle(&r.jobs).await;
    until("the auto turn", || r.prompts().len() >= 2).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    settle(&r.jobs).await;
    let prompts = r.prompts();
    assert_eq!(
        prompts,
        vec!["do the work", "Chase the 36 bullets"],
        "the owner action is not queued and the repeat starts no turn"
    );
    let all = format!("{:?}", sent_with(&r, ""));
    // `{:?}` escapes Thai combining marks: match the escaped form.
    let esc = |s: &str| format!("{s:?}").trim_matches('"').to_owned();
    assert!(
        all.contains(&esc("กดยืนยัน w46")),
        "the owner-action chip is on a card: {all}"
    );
    assert!(
        !all.contains(&esc("ไล่ bullet 34 ตัว")),
        "the repeat is dropped, not carded: {all}"
    );
    let repeats = bot::auto_chip::stopped(bot::auto_chip::Stop::Repeats);
    assert!(
        r.sent().iter().any(|m| m.contains(&repeats)),
        "the chain stops on the repeat: {:?}",
        r.sent()
    );
    let conn = open(r.tmp.path());
    assert!(
        bot::auto_chip::seen(&conn, CID).is_empty(),
        "the stop resets the chain's ledger"
    );
}

/// Owner 2026-11-23 (ROADMAP §5.1 decision 4, option C): `!auto` stops at its turn cap like the
/// goal loop — with `auto_chip_max_turns = 2` and a chip after every turn, the chain starts two
/// auto turns, then posts the cap stop line and the card goes to the owner.
#[tokio::test]
async fn auto_mode_stops_at_its_turn_cap() {
    let r = rig(&["turn one", "auto one", "auto two", "never reached"]);
    *r.backend.auto_limits.lock().unwrap() = Some(bot::auto_chip::Limits::new(2, 12));
    let chip = |n: &str| bot::claude::stream::FollowupChip {
        label: format!("Step {n}"),
        prompt: format!("Do step {n}"),
    };
    r.backend.chip_batches.lock().unwrap().extend([
        vec![chip("a")],
        vec![chip("b")],
        vec![chip("c")],
    ]);
    auto_on(&r);
    r.jobs.start(job("do the work", Some(900)), 0);
    settle(&r.jobs).await;
    until("the capped chain", || r.prompts().len() >= 3).await;
    settle(&r.jobs).await;
    let prompts = r.prompts();
    assert_eq!(
        prompts,
        vec!["do the work", "Do step a", "Do step b"],
        "two auto turns, then the cap"
    );
    assert!(
        r.sent().iter().any(|m| m.contains("auto_chip_max_turns")),
        "the cap stop is announced: {:?}",
        r.sent()
    );
    assert_eq!(
        card_rows(&r, "followup"),
        1,
        "the capped turn's chip goes to the owner"
    );
    let conn = open(r.tmp.path());
    assert_eq!(
        bot::auto_chip::chain(&conn, CID).map(|c| c.turns),
        Some(0),
        "the stop starts a new chain; the mode stays on"
    );
}

/// ROADMAP §3 P3: a turn with no chip block gets the reminder; nothing was dropped, so no
/// `job: follow-up chips dropped` line (it used to log `count=0 held=0`). The run sits on a
/// current-thread runtime inside `common::log::capture`, so every event of the chain is kept.
#[test]
fn the_reminder_logs_no_dropped_chips() {
    let (_, logs) = common::log::capture(|| {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let r = rig(&["turn one", "the reminder's answer", "never reached"]);
                auto_on(&r);
                r.jobs.start(job("do the work", Some(900)), 0);
                settle(&r.jobs).await;
                until("the reminder turn", || r.prompts().len() >= 2).await;
                settle(&r.jobs).await;
                assert_eq!(r.prompts()[1], bot::auto_chip::REMIND_PROMPT);
            })
    });
    let text: Vec<&str> = logs.iter().map(|e| e.text.as_str()).collect();
    assert!(
        text.iter().any(|t| t.contains("auto-chip: reminder sent")),
        "the capture sees the chain: {text:?}"
    );
    assert!(
        !text.iter().any(|t| t.contains("follow-up chips dropped")),
        "nothing was dropped: {text:?}"
    );
}

/// ROADMAP §3 P3: the reminder flag that cannot be stored would let every empty turn remind
/// again (up to the turn cap). Now the chain stops instead of sending the reminder and says so.
#[tokio::test]
async fn an_unstored_reminder_flag_stops_the_chain_instead_of_reminding() {
    let r = rig(&["turn one", "never reached", "never reached"]);
    auto_on(&r);
    open(r.tmp.path())
        .execute_batch(
            "CREATE TRIGGER no_remind BEFORE UPDATE OF reminded ON auto_chip
             WHEN NEW.reminded = 1 BEGIN SELECT RAISE(ABORT, 'disk full'); END;",
        )
        .unwrap();
    r.jobs.start(job("do the work", Some(900)), 0);
    settle(&r.jobs).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    settle(&r.jobs).await;
    assert_eq!(r.prompts(), vec!["do the work"], "no reminder turn");
    assert!(
        r.sent()
            .iter()
            .any(|m| m.contains(&bot::auto_chip::stopped(bot::auto_chip::Stop::Store))),
        "the stop is said: {:?}",
        r.sent()
    );
}

/// Turns the auto chip loop on for the rig's thread.
fn auto_on(r: &Rig) {
    let conn = open(r.tmp.path());
    assert!(bot::auto_chip::set(&conn, CID, true));
}

/// How many cards of `kind` the bot stored (`cards` table; a chip card is `followup`).
fn card_rows(r: &Rig, kind: &str) -> i64 {
    open(r.tmp.path())
        .query_row(
            "SELECT COUNT(*) FROM cards WHERE kind = ?1",
            [kind],
            |row| row.get(0),
        )
        .unwrap()
}

/// The verify db cannot be opened: the check settles unverified (nothing to open, no notice),
/// never a red run and never a panic.
#[tokio::test]
async fn an_unopenable_verify_db_settles_unverified_and_posts_no_notice() {
    let r = rig(&["done"]);
    let repo = git_repo(r.tmp.path());
    let post = verify_with(&r, "echo ok& exit /b 0");
    *r.backend.post_check.lock().unwrap() = Some(Arc::new(PostTurn {
        checks: post.checks.clone(),
        verify: post.verify.clone(),
        // A directory, never a db file: SQLite cannot open it.
        db: r.tmp.path().to_path_buf(),
    }));
    edits(&r, &repo, "x = 2\n");
    r.jobs.start(in_repo("fix it", &repo), 0);
    settle(&r.jobs).await;
    until("the check to finish", || post.checks.jobs().is_empty()).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(sent_with(&r, "เทสต์ไม่ผ่าน").is_empty(), "{:?}", r.sent());
    assert!(
        !r.sent()
            .iter()
            .any(|text| text == bot::verify_gate::not_verified_note()),
        "{:?}",
        r.sent()
    );
}

/// A suite that never started (its program is missing here) posts the plain `⚠️` note as its own
/// message — never a folded repair notice — and settles unverified.
#[tokio::test]
async fn a_missing_verify_program_posts_the_env_error_note_never_a_red_notice() {
    let r = rig(&["done"]);
    let repo = git_repo(r.tmp.path());
    verify_with(&r, "no-such-program-xyz-99");
    edits(&r, &repo, "x = 2\n");
    r.jobs.start(in_repo("fix it", &repo), 0);
    settle(&r.jobs).await;
    until("the env-error note", || {
        !sent_with(&r, "รันเทสต์ไม่ได้").is_empty()
    })
    .await;
    let notes = sent_with(&r, "รันเทสต์ไม่ได้");
    assert_eq!(notes.len(), 1, "{:?}", r.sent());
    assert!(notice_button(&notes[0]).is_none(), "folded into a notice");
    assert!(sent_with(&r, "เทสต์ไม่ผ่าน").is_empty(), "{:?}", r.sent());
}

#[tokio::test]
async fn a_cancelled_check_posts_not_verified_and_settles_unverified() {
    let r = rig(&["done"]);
    let feed = with_feed(&r);
    let repo = git_repo(r.tmp.path());
    let post = verify_with(&r, "ping -n 30 -w 1000 127.0.0.1 >nul& exit /b 1");
    edits(&r, &repo, "x = 2\n");
    r.jobs.start(in_repo("fix it", &repo), 0);
    settle(&r.jobs).await;
    until("the running check", || !post.checks.jobs().is_empty()).await;
    assert_eq!(
        post.checks.cancel_repo(&repo.to_string_lossy(), None).len(),
        1
    );
    until("the not-verified note", || {
        r.sent()
            .iter()
            .any(|s| s == bot::verify_gate::not_verified_note())
    })
    .await;
    until("the turn row", || {
        feed_count(
            &feed,
            "SELECT COUNT(*) FROM registry_turns WHERE verified IS NULL",
        ) == 1
    })
    .await;
}

#[tokio::test]
async fn kill_cancels_the_threads_background_check() {
    let r = rig(&["done"]);
    let repo = git_repo(r.tmp.path());
    let post = verify_with(&r, "ping -n 30 -w 1000 127.0.0.1 >nul& exit /b 1");
    edits(&r, &repo, "x = 2\n");
    let id = r.jobs.start(in_repo("fix it", &repo), 0);
    settle(&r.jobs).await;
    until("the running check", || !post.checks.jobs().is_empty()).await;
    assert_eq!(
        r.jobs.cancel_pending(42),
        vec![bot::kill_job::check_label(&id)]
    );
    until("the not-verified note", || {
        r.sent()
            .iter()
            .any(|s| s == bot::verify_gate::not_verified_note())
    })
    .await;
}

/// Owner 2026-11-11 (job id scope): a prompt naming another repo's job id stops before the
/// backend and posts the ✅/❌ card (`job_hold`); nothing reaches the model until the ✅.
#[tokio::test]
async fn a_held_job_id_stops_before_the_backend_and_posts_the_card() {
    let r = rig(&["the answer"]);
    *r.backend.held.lock().unwrap() = Some("269c5140".into());
    let prompt = "continue from job 269c5140";
    r.jobs.start(job(prompt, Some(1)), 0);
    settle(&r.jobs).await;
    assert!(
        r.backend.calls.lock().unwrap().is_empty(),
        "the backend ran while the id was held"
    );
    let sent = r.sent();
    assert!(
        sent.iter()
            .any(|text| text.contains("🔒") && text.contains("269c5140")),
        "no hold card: {sent:?}"
    );
    // The prompt is kept for the ✅ replay.
    let db = open(r.tmp.path());
    let stored: String = db
        .query_row(
            "SELECT prompt FROM job_hold WHERE channel_id = ?1 AND job_id = ?2",
            rusqlite::params![CID as i64, "269c5140"],
            |row| row.get(0),
        )
        .expect("the held prompt");
    assert_eq!(stored, prompt);
}

// ---- `SAENGHARNESS_OUTPUT` structured turn output (t3-3, docs/output-schema.md) ----

/// Stores `{"count": "number"}` as the rig channel's session schema; the dir the jobs read.
fn output_rig(r: &Rig) -> std::path::PathBuf {
    let dir = bot::session::sessions_dir(r.tmp.path()).join(CID.to_string());
    std::fs::create_dir_all(&dir).unwrap();
    bot::output_schema::store_schema(
        &dir,
        &bot::output_schema::parse_schema(r#"{"count": "number"}"#).unwrap(),
    )
    .unwrap();
    dir
}

#[tokio::test]
async fn an_output_schema_rides_the_prompt_and_a_valid_line_stores_last_output_and_cards_the_keys()
{
    let reply = "done\nSAENGHARNESS_OUTPUT {\"data\": {\"count\": 3}}";
    let r = rig(&[reply, "second"]);
    let dir = output_rig(&r);
    r.jobs.start(job("hi", Some(900)), 0);
    settle(&r.jobs).await;
    let prompts = r.prompts();
    assert!(prompts[0].contains("[Structured output"), "{}", prompts[0]);
    assert!(prompts[0].contains("- \"count\": number"), "{}", prompts[0]);
    let stored = std::fs::read_to_string(bot::output_schema::last_output_path(&dir)).unwrap();
    assert_eq!(stored, r#"{"count":3}"#);
    let summary = r.summary();
    let description = summary.description.expect("summary description");
    assert!(description.contains("📤 1 keys"), "{description}");
    let answer = r.answer().expect("answer sent");
    assert!(!answer.contains(bot::output_schema::MARKER), "{answer}");
    assert!(
        fix_prompts(&r).is_empty(),
        "a valid line leaves no feedback: {:?}",
        r.sent()
    );
    r.jobs.start(job("two", Some(901)), 0);
    settle(&r.jobs).await;
    let prompts = r.prompts();
    assert!(
        prompts[1].contains("[Structured output"),
        "the block rides every turn while the schema is set: {}",
        prompts[1]
    );
}

#[tokio::test]
async fn a_missing_or_wrong_typed_output_line_is_fed_back_on_the_next_turn() {
    let r = rig(&[
        "no marker at all",
        "wrong\nSAENGHARNESS_OUTPUT {\"data\": {\"count\": \"three\"}}",
        "third",
    ]);
    let dir = output_rig(&r);
    for prompt in ["one", "two", "three"] {
        r.jobs.start(job(prompt, Some(900)), 0);
        settle(&r.jobs).await;
    }
    assert!(std::fs::read(bot::output_schema::last_output_path(&dir)).is_err());
    let prompts = r.prompts();
    assert!(
        prompts
            .iter()
            .all(|p| !p.contains(bot::marker_feedback::HEADER)),
        "{prompts:?}"
    );
    let fixes = fix_prompts(&r);
    let second = &fixes[0];
    assert!(second.starts_with(bot::marker_feedback::HEADER), "{second}");
    assert!(second.contains("- got: no marker at all"), "{second}");
    let third = &fixes[1];
    assert!(
        third.contains("- got: SAENGHARNESS_OUTPUT {\"data\": {\"count\": \"three\"}}"),
        "{third}"
    );
    assert!(
        third.contains(&format!(
            "expected: {}",
            bot::output_schema::expected_form(
                &bot::output_schema::parse_schema(r#"{"count": "number"}"#).unwrap()
            )
        )),
        "{third}"
    );
    assert_eq!(owner_part(&prompts[2]), "three");
    // A thread without a schema gets no feedback and no block.
    let r = rig(&["plain", "after"]);
    r.jobs.start(job("one", Some(900)), 0);
    settle(&r.jobs).await;
    r.jobs.start(job("two", Some(901)), 0);
    settle(&r.jobs).await;
    let prompts = r.prompts();
    assert!(
        fix_prompts(&r).is_empty() && !prompts[1].contains("[Structured output"),
        "{}",
        prompts[1]
    );
}

#[tokio::test]
async fn a_goal_loop_prompt_carries_the_last_validated_output() {
    let r = rig(&[
        "started\nSAENGHARNESS_OUTPUT {\"data\": {\"count\": 3}}",
        &format!("done\n{GOAL_MARKER} {{\"met\": [\"a1\"]}}"),
    ]);
    let (goals, repo, key) = goal_rig(&r);
    looping_goal(&goals, &key);
    output_rig(&r);
    let mut first = job("start", Some(900));
    first.repo = Some(repo);
    r.jobs.start(first, 0);
    assert!(
        wait_until(|| {
            r.prompts()
                .iter()
                .any(|p| p.contains("Validated structured output of the last turn"))
        })
        .await,
        "the chained turn carries the JSON: {:?}",
        r.prompts()
    );
    settle(&r.jobs).await;
    let chained = r
        .prompts()
        .into_iter()
        .find(|p| p.contains("Validated structured output"))
        .expect("chained prompt");
    assert!(
        chained.contains(&format!(
            "Validated structured output of the last turn (last_output.json):\n{}",
            r#"{"count":3}"#
        )),
        "{chained}"
    );
}

/// A turn with both an unreadable gate line and a wrong output line feeds back BOTH: the output
/// step appends to the queued marker feedback, never overwrites it.
#[tokio::test]
async fn a_bad_gate_and_a_bad_output_line_in_one_turn_are_both_fed_back() {
    let bad_gate = format!(
        "{} {{\"question\": \"go?\", \"options\": [A, B]}}",
        bot::gate::MARKER
    );
    let r = rig(&[
        &format!("first\n{bad_gate}\nSAENGHARNESS_OUTPUT {{\"data\": {{\"count\": \"x\"}}}}"),
        "second",
    ]);
    let gates = Arc::new(bot::gate::GateStore::new(
        common::store::open(&r.tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap(),
    ));
    *r.backend.gates.lock().unwrap() = Some(gates);
    output_rig(&r);
    for prompt in ["one", "two"] {
        r.jobs.start(job(prompt, Some(900)), 0);
        settle(&r.jobs).await;
    }
    let fixes = fix_prompts(&r);
    let second = &fixes[0];
    assert!(second.contains(&bad_gate), "gate feedback kept: {second}");
    assert!(
        second.contains("- got: SAENGHARNESS_OUTPUT {\"data\": {\"count\": \"x\"}}"),
        "output feedback added: {second}"
    );
}

/// A rejected output line removes the previous turn's `last_output.json`, so the goal loop never
/// reads an older turn's values as this turn's.
#[tokio::test]
async fn a_rejected_output_line_drops_the_older_last_output() {
    let r = rig(&[
        "ok\nSAENGHARNESS_OUTPUT {\"data\": {\"count\": 3}}",
        "no marker this time",
    ]);
    let dir = output_rig(&r);
    r.jobs.start(job("one", Some(900)), 0);
    settle(&r.jobs).await;
    assert!(bot::output_schema::last_output_path(&dir).is_file());
    r.jobs.start(job("two", Some(901)), 0);
    settle(&r.jobs).await;
    assert!(
        !bot::output_schema::last_output_path(&dir).exists(),
        "stale last_output.json kept after a rejected turn"
    );
    assert_eq!(bot::output_schema::goal_output_block(&dir), "");
}

/// An empty reply has no line to quote: the feedback block carries an empty `got:` and the
/// schema's expected form (the `unwrap_or_default` arm of the got-selection).
#[tokio::test]
async fn an_empty_reply_feeds_back_an_empty_got_line() {
    let r = rig(&["", "second"]);
    output_rig(&r);
    for prompt in ["one", "two"] {
        r.jobs.start(job(prompt, Some(900)), 0);
        settle(&r.jobs).await;
    }
    let fixes = fix_prompts(&r);
    let second = &fixes[0];
    assert!(second.contains("- got: \n"), "empty got: {second}");
    assert!(
        second.contains(&format!(
            "expected: {}",
            bot::output_schema::expected_form(
                &bot::output_schema::parse_schema(r#"{"count": "number"}"#).unwrap()
            )
        )),
        "{second}"
    );
}

/// A validated line whose `last_output.json` cannot be written (the path is a directory) is
/// logged and left in the answer: no card keys, no strip, no feedback.
#[tokio::test]
async fn a_last_output_write_failure_keeps_the_marker_line_in_the_answer() {
    let reply = "done\nSAENGHARNESS_OUTPUT {\"data\": {\"count\": 3}}";
    let r = rig(&[reply, "second"]);
    let dir = output_rig(&r);
    // The write target is a directory: `fs::write` fails, the line stays.
    std::fs::create_dir(bot::output_schema::last_output_path(&dir)).unwrap();
    r.jobs.start(job("hi", Some(900)), 0);
    settle(&r.jobs).await;
    let summary = r.summary();
    assert!(
        !summary
            .description
            .clone()
            .unwrap_or_default()
            .contains("📤"),
        "no keys carded: {:?}",
        summary.description
    );
    let answer = r.answer().expect("answer sent");
    assert!(
        answer.contains(bot::output_schema::MARKER),
        "the marker line stays in the answer: {answer}"
    );
    let prompts = r.prompts();
    assert!(prompts.len() == 1, "one turn so far: {prompts:?}");
    assert!(
        fix_prompts(&r).is_empty(),
        "a write failure is not a marker rejection: {:?}",
        r.sent()
    );
}

// ---- ROADMAP §5.2: the job's `TurnKind` carries the per-turn policy ----

/// The rule hook's context for the rig thread after one job.
fn rule_context(r: &Rig) -> common::rule_hook::Context {
    let dir = bot::session::sessions_dir(r.tmp.path()).join(CID.to_string());
    common::rule_hook::load_context(&dir.join(common::rule_hook::CONTEXT_NAME)).unwrap()
}

/// The full-suite approval rides `Job::kind`, never the prompt text: an owner message that quotes
/// the goal loop prompt gets no approval, a goal loop job does whatever its prompt says.
#[tokio::test]
async fn the_suite_approval_follows_the_job_kind_not_the_prompt_text() {
    let r = rig(&["ok", "ok"]);
    let quoted = format!("why does this say: {}", bot::goal::GOAL_LOOP_PROMPT);
    r.jobs.start(job(&quoted, Some(11)), 0);
    settle(&r.jobs).await;
    assert!(
        !rule_context(&r).allow_suite,
        "an owner turn is never pre-approved"
    );
    r.jobs.start(
        Job::synthetic(Id::new(CID), "carry on", bot::dispatch::TurnKind::GoalLoop),
        0,
    );
    settle(&r.jobs).await;
    assert!(
        rule_context(&r).allow_suite,
        "a goal loop turn is pre-approved"
    );
}

/// Feedback theme 22 (docs/llm-feedback-triage.md, L#3 L#13 L#18): the prompt tells the model
/// up front what the rule hook will do with the full suite this turn, from the same flag the hook
/// reads, so the block is not found minutes into the verification step. The line is an injected
/// block: the transcript keeps the owner's words only.
#[tokio::test]
async fn the_prompt_names_the_suite_gate_from_the_same_flag_the_hook_reads() {
    let r = rig(&["ok", "ok", "ok", "ok"]);
    // No repo bound: no suite to gate, no line (a chat thread's prompt stays bare).
    r.jobs.start(job("hello", Some(10)), 0);
    settle(&r.jobs).await;
    assert_eq!(r.prompts().pop().unwrap(), "hello");

    let repo = r.tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    r.jobs
        .shared()
        .sessions
        .save_pending_repo(CID, &repo.to_string_lossy());
    r.jobs.start(job("tidy the parser", Some(11)), 0);
    settle(&r.jobs).await;
    let prompt = r.prompts().pop().expect("a prompt");
    assert!(
        prompt.contains(bot::rule_check::suite_gate_line(false)),
        "blocked line on an owner turn: {prompt}"
    );
    assert!(
        prompt.contains("blocked (run only the test files you touch)"),
        "{prompt}"
    );
    assert_eq!(
        prompt.matches(bot::rule_check::SUITE_GATE_HEADER).count(),
        1
    );
    assert_eq!(owner_part(&prompt), "tidy the parser");

    r.jobs.start(
        Job::synthetic(Id::new(CID), "carry on", bot::dispatch::TurnKind::GoalLoop),
        0,
    );
    settle(&r.jobs).await;
    let prompt = r.prompts().pop().unwrap();
    assert!(
        prompt.contains(bot::rule_check::suite_gate_line(true)),
        "allowed line on a goal loop turn: {prompt}"
    );
    assert!(
        !prompt.contains(bot::rule_check::suite_gate_line(false)),
        "{prompt}"
    );
    assert!(rule_context(&r).allow_suite, "line and hook agree");

    // The owner asked for the tests in words: the hook grants R6 on the prompt, the line says so.
    r.jobs.start(job("run the full tests please", Some(12)), 0);
    settle(&r.jobs).await;
    let prompt = r.prompts().pop().unwrap();
    assert!(
        prompt.contains(bot::rule_check::suite_gate_line(true)),
        "owner words grant: {prompt}"
    );
}

/// The suite gate line reads the owner text the hook judges: a gate-resumed prompt whose
/// `Resume condition:` line says "run the tests" must not grant the suite.
#[tokio::test]
async fn the_suite_gate_line_ignores_the_resume_condition_of_a_gate_resumed_prompt() {
    let r = rig(&["ok"]);
    let repo = r.tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    r.jobs
        .shared()
        .sessions
        .save_pending_repo(CID, &repo.to_string_lossy());
    let resumed = format!(
        "{}\nQuestion: which parser first?\nOwner answer: the json one\nResume condition: run the tests after the answer\n{}",
        bot::gate::RESUME_HEADER,
        bot::gate::RESUME_END
    );
    r.jobs.start(job(&resumed, Some(13)), 0);
    settle(&r.jobs).await;
    let prompt = r.prompts().pop().expect("a prompt");
    assert!(
        prompt.contains(bot::rule_check::suite_gate_line(false)),
        "resume condition must not grant the suite: {prompt}"
    );
}

/// ROADMAP §4: a feedback ask is about the harness, not the work: it leaves no experience row and
/// records no observation, while an owner turn in the same rig still does.
#[tokio::test]
async fn a_feedback_turn_records_no_experience_and_no_observation() {
    let r = rig(&[
        "ok
<llm_feedback>{\"items\":[{\"kind\":\"tool\",\"text\":\"slow\"}]}</llm_feedback>",
        "fixed it",
    ]);
    let feed = with_feed(&r);
    r.jobs.start(feedback_job(Some(900)), 0);
    settle(&r.jobs).await;
    let rows = |sql| feed_count(&feed, sql);
    assert_eq!(
        rows("SELECT COUNT(*) FROM experience"),
        0,
        "the ask is no experience"
    );
    assert_eq!(
        rows("SELECT COUNT(*) FROM observations"),
        0,
        "nor an observation"
    );
    r.jobs.start(job("fix the parser", Some(901)), 0);
    settle(&r.jobs).await;
    assert_eq!(
        rows("SELECT COUNT(*) FROM experience"),
        1,
        "an owner turn still is"
    );
}

/// ROADMAP §4: with `STREAM_NARRATION` the raw answer streamed, and the drop rule blanked the
/// feedback confirmation line; the bot's own line always posts now.
#[test]
fn the_feedback_line_survives_a_streamed_narration() {
    let raw = "ok <llm_feedback>{}</llm_feedback>";
    assert!(
        narration_shows_it(Some(raw), raw, false),
        "a plain answer is dropped"
    );
    assert!(
        !narration_shows_it(Some(raw), raw, true),
        "the feedback line is kept"
    );
    assert!(
        !narration_shows_it(None, raw, false),
        "nothing streamed: kept"
    );
}

/// ROADMAP §4: feedback rows key on `memory_ui::project_of` (the git remote), like goals and
/// preferences, so two worktrees of one repo share one list; the ask, the store and `!feedback
/// list` read the same key.
#[tokio::test]
async fn feedback_rows_key_on_the_project_not_the_folder() {
    let r = rig(&["ok
<llm_feedback>{\"items\":[{\"kind\":\"tool\",\"text\":\"one\"}]}</llm_feedback>"]);
    let (_, repo, key) = goal_rig(&r);
    r.jobs
        .shared()
        .sessions
        .save_pending_repo(CID, &repo.to_string_lossy());
    r.jobs.start(feedback_job(Some(900)), 0);
    settle(&r.jobs).await;
    let conn = open(r.tmp.path());
    assert_eq!(
        bot::llm_feedback::count(&conn, &key).unwrap(),
        1,
        "stored under {key}"
    );
    assert_eq!(
        bot::llm_feedback::repo_key(Some(&repo.to_string_lossy())),
        key
    );
    assert_eq!(
        bot::llm_feedback::repo_key(None),
        "",
        "no repo bound = the empty key"
    );
}

// ---- next-turn arbiter (ROADMAP §5.1) ----

/// D1: `!auto` and `!continue` both on used to start two bot turns per finish and spend a
/// continue round on a turn `!auto` already took. Now auto wins, continue keeps its rounds.
#[tokio::test]
async fn auto_and_continue_on_start_one_turn_per_finish() {
    let r = rig(&[
        "turn one",
        "the chip's answer",
        "the reminder's answer",
        "never",
    ]);
    let chip = |label: &str, prompt: &str| bot::claude::stream::FollowupChip {
        label: label.into(),
        prompt: prompt.into(),
    };
    r.backend.chip_batches.lock().unwrap().extend([
        vec![chip("Docs", "Update the docs")],
        Vec::new(),
        Vec::new(),
    ]);
    auto_on(&r);
    r.jobs.continue_on(CID, 3);
    r.jobs.start(job("do the work", Some(900)), 0);
    until("the chain to end", || {
        r.sent()
            .iter()
            .any(|s| s == "⏹ `!continue` หยุดแล้ว — ครบ 3 รอบแล้ว")
    })
    .await;
    settle(&r.jobs).await;
    let remind = bot::auto_chip::REMIND_PROMPT;
    let nudge = CONTINUE_NUDGE_PROMPT;
    // Each finish starts one turn: auto (higher) while it has a step, continue when auto stops;
    // a continue turn with no chip block re-arms auto's one reminder (its own rule). Continue
    // spends a round only on the turns it won: 3 nudges for `!continue 3`.
    assert_eq!(
        r.prompts(),
        [
            "do the work",
            "Update the docs",
            remind,
            nudge,
            remind,
            nudge,
            remind,
            nudge,
            remind
        ]
    );
}

/// D4: a chain armed on turn 1 is cancelled when a higher driver (continue) takes turn 2, so its
/// timer never fires a second bot prompt.
#[tokio::test(start_paused = true)]
async fn a_chain_armed_earlier_is_cancelled_when_another_driver_wins() {
    let r = rig(&["tests are still running", "done now", "done"]);
    r.jobs.start(job("run tests", None), 0);
    settle(&r.jobs).await;
    assert!(r.sent().iter().any(|s| s.contains("Auto follow-up")));
    r.jobs.continue_on(CID, 1);
    r.jobs.start(job("and the rest", None), 0);
    settle(&r.jobs).await;
    tokio::time::sleep(Duration::from_secs(300)).await;
    settle(&r.jobs).await;
    let prompts = r.prompts();
    assert_eq!(
        prompts,
        ["run tests", "and the rest", CONTINUE_NUDGE_PROMPT],
        "the old chain timer never fired"
    );
}

/// D2: a goal turn skipped because another turn waits in the thread used to count a stall all
/// the same (`count_turn` ran before the `queued_behind` skip). Two owner turns, one queued behind
/// the other, stall limit 2: before, turn one's skipped finish counted 1 and turn two's hit 2 and
/// stopped the loop, so no loop turn ever ran.
#[tokio::test]
async fn a_goal_skipped_behind_a_queued_turn_counts_no_stall() {
    let r = rig(&["one", "two", "loop", "never reached"]);
    *r.backend.hold.lock().unwrap() = Duration::from_millis(80);
    let (_, repo, key) = goal_rig(&r);
    let goals = Arc::new(
        Goals::open(&r.tmp.path().join("bot.db"), bot::goal::LOOP_CAP_DEFAULT)
            .unwrap()
            .with_stall_turns(2),
    );
    *r.backend.goals.lock().unwrap() = Some(goals.clone());
    looping_goal(&goals, &key);
    for (prompt, message) in [("one", 900), ("two", 901)] {
        let mut owner = job(prompt, Some(message));
        owner.repo = Some(repo.clone());
        r.jobs.start(owner, 0);
    }
    until("the loop turn", || r.prompts().len() >= 3).await;
    goals.stop_loop(&key).unwrap();
    settle(&r.jobs).await;
    let prompts = r.prompts();
    let owner = |p: &str| p.starts_with("one") || p.starts_with("two");
    assert!(owner(&prompts[0]) && owner(&prompts[1]), "{prompts:?}");
    assert!(
        prompts[2].starts_with(bot::goal::GOAL_LOOP_PROMPT),
        "turn two's end still chains the loop: {prompts:?}"
    );
    assert_eq!(
        goals.get(&key).unwrap().loop_stall,
        0,
        "neither owner turn counted: the skipped finish of turn one adds nothing, and since ROADMAP \r
         §2 P3 an owner turn adds no stall either (the loop is stopped before the loop turn ends)"
    );
}

/// ROADMAP §2 P3: an owner chat turn while the loop runs adds no stall (only the loop's own
/// turns can be stuck); before, every finished turn in the thread counted.
#[tokio::test]
async fn an_owner_turn_adds_no_goal_loop_stall() {
    let r = rig(&["chat", "loop", "never reached"]);
    let (goals, repo, key) = goal_rig(&r);
    looping_goal(&goals, &key);
    let mut owner = job("chat", Some(900));
    owner.repo = Some(repo);
    r.jobs.start(owner, 0);
    until("the loop turn", || r.prompts().len() >= 2).await;
    goals.stop_loop(&key).unwrap();
    settle(&r.jobs).await;
    assert!(r.prompts()[1].starts_with(bot::goal::GOAL_LOOP_PROMPT));
    assert_eq!(
        goals.get(&key).unwrap().loop_stall,
        0,
        "the owner turn counted no stall"
    );
}

/// ROADMAP §2 P3: a loop turn already queued when the owner clears the goal (or stops the
/// loop) does not run: the job re-reads the loop once it holds the thread.
#[tokio::test]
async fn a_queued_goal_loop_turn_after_a_clear_does_not_run() {
    let r = rig(&["one", "never reached", "never reached"]);
    *r.backend.hold.lock().unwrap() = Duration::from_millis(150);
    let (goals, repo, key) = goal_rig(&r);
    looping_goal(&goals, &key);
    let mut owner = job("one", Some(900));
    owner.repo = Some(repo);
    r.jobs.start(owner, 0);
    until("the owner turn", || !r.prompts().is_empty()).await;
    r.jobs.start(
        Job::synthetic(
            Id::new(CID),
            bot::goal::GOAL_LOOP_PROMPT,
            bot::dispatch::TurnKind::GoalLoop,
        ),
        0,
    );
    goals.clear(&key, "cleared by !goal").unwrap();
    settle(&r.jobs).await;
    assert_eq!(r.prompts().len(), 1, "{:?}", r.prompts());
}

/// ROADMAP §2 (owner 2026-11-23): a progress string that only changes (reworded, lower) is no
/// movement; before, any new string reset the stall count, so a backend could dodge it forever.
#[tokio::test]
async fn a_goal_loop_with_only_reworded_progress_still_stalls() {
    let r = rig(&[
        "started",
        &format!("measured\n{GOAL_MARKER} {{\"progress\": {{\"a1\": \"1/9\"}}}}"),
        &format!("rephrased\n{GOAL_MARKER} {{\"progress\": {{\"a1\": \"about one ninth done\"}}}}"),
        "still stuck",
        "never reached",
    ]);
    let (_, repo, key) = goal_rig(&r);
    let goals = Arc::new(
        Goals::open(&r.tmp.path().join("bot.db"), bot::goal::LOOP_CAP_DEFAULT)
            .unwrap()
            .with_stall_turns(2),
    );
    *r.backend.goals.lock().unwrap() = Some(goals.clone());
    looping_goal(&goals, &key);
    let mut first = job("start", Some(900));
    first.repo = Some(repo);
    r.jobs.start(first, 0);
    assert!(
        wait_until(|| goals.get(&key).is_some_and(|g| !g.loop_on)).await,
        "the stall stops the loop"
    );
    settle(&r.jobs).await;
    let chained = r
        .prompts()
        .iter()
        .filter(|p| p.starts_with(bot::goal::GOAL_LOOP_PROMPT))
        .count();
    // start (1) -> "1/9" advances (0) -> reworded (1) -> stuck (2 = stop): three chained turns.
    assert_eq!(chained, 3, "{:?}", r.prompts());
}

/// ROADMAP §2: one repo goal, two threads. Only the thread that owns the loop chains it; a turn
/// finishing in another thread of the same repo starts nothing and counts no cap.
#[tokio::test]
async fn only_the_thread_that_owns_the_goal_loop_chains_it() {
    let r = rig(&["owner thread turn", "other thread turn"]);
    let (goals, repo, key) = goal_rig(&r);
    looping_goal(&goals, &key);
    goals.set_loop_channel(&key, 777).unwrap();
    let mut other = job("work in the other thread", Some(900));
    other.repo = Some(repo);
    r.jobs.start(other, 0);
    settle(&r.jobs).await;
    let goal = goals.get(&key).unwrap();
    assert_eq!(goal.continuations, 0, "no cap spent by a foreign thread");
    assert_eq!(goal.loop_channel, Some(777));
    assert!(goal.loop_on, "the foreign finish does not stop the loop");
    assert_eq!(r.prompts().len(), 1, "nothing chained: {:?}", r.prompts());
}

/// ROADMAP §2 tests: two threads bound to one repo, both busy while the repo's goal loop runs.
/// The loop thread A started chains only in A; once thread B starts the loop again it chains
/// only in B. Owner turns of the other thread chain nothing and spend no cap.
#[tokio::test]
async fn two_threads_on_one_repo_each_keep_the_goal_loop_they_started() {
    const OTHER: u64 = 4343;
    let r = rig(&[]);
    let (_, repo, key) = goal_rig(&r);
    let goals = goal_rig_with(&r, 2);
    // (prompt head, channel) of every turn: enough to read a failure.
    let calls = |r: &Rig| -> Vec<(String, u64)> {
        r.backend
            .calls
            .lock()
            .unwrap()
            .iter()
            .map(|c| (without_file_line(&c.1).chars().take(30).collect(), c.2))
            .collect()
    };
    let loop_channels = |r: &Rig, skip: usize| -> Vec<u64> {
        calls(r)[skip..]
            .iter()
            .filter(|c| bot::goal::GOAL_LOOP_PROMPT.starts_with(&c.0))
            .map(|c| c.1)
            .collect()
    };
    let both_turns = |r: &Rig| {
        for channel in [CID, OTHER] {
            let mut owner = job("owner chat", None);
            owner.channel = Id::new(channel);
            owner.repo = Some(repo.clone());
            r.jobs.start(owner, 0);
        }
    };
    for (owner, round) in [(CID, 0), (OTHER, 1)] {
        let skip = calls(&r).len();
        if round == 0 {
            looping_goal(&goals, &key);
        } else {
            goals.start_loop(&key).unwrap();
        }
        goals.set_loop_channel(&key, owner).unwrap();
        both_turns(&r);
        assert!(
            wait_until(|| goals.get(&key).is_some_and(|g| !g.loop_on)
                && !r.jobs.is_running(CID)
                && !r.jobs.is_running(OTHER))
            .await,
            "round {round}: the cap stops the loop: {:?}",
            calls(&r)
        );
        let channels = loop_channels(&r, skip);
        assert_eq!(
            channels,
            [owner, owner],
            "round {round}: the loop stays in thread {owner}: {:?}",
            calls(&r)
        );
        assert_eq!(goals.get(&key).unwrap().continuations, 2);
        assert_eq!(goals.get(&key).unwrap().loop_channel, Some(owner));
    }
}

/// ROADMAP §2: a loop started before `loop_channel` (NULL owner) goes to the first thread that
/// finishes a turn, and only that one chains from then on.
#[tokio::test]
async fn an_unclaimed_goal_loop_goes_to_the_first_thread_that_finishes() {
    let r = rig(&["first thread turn", "still open"]);
    let (goals, repo, key) = goal_rig(&r);
    looping_goal(&goals, &key);
    assert_eq!(goals.get(&key).unwrap().loop_channel, None);
    let mut first = job("start", Some(900));
    first.repo = Some(repo);
    r.jobs.start(first, 0);
    assert!(
        wait_until(|| goals.get(&key).is_some_and(|g| g.continuations == 1)).await,
        "the first finisher chained: {:?}",
        r.prompts()
    );
    assert_eq!(goals.get(&key).unwrap().loop_channel, Some(CID));
    goals.stop_loop(&key).unwrap();
    settle(&r.jobs).await;
}

/// ROADMAP §2: a restart mid-turn leaves the loop ON and idle (only a finishing turn chains).
/// The boot pass starts the loop turn in the owner thread, once.
#[tokio::test]
async fn the_boot_pass_restarts_an_idle_goal_loop_once() {
    let r = rig(&["resumed turn", "never reached"]);
    let (goals, repo, key) = goal_rig(&r);
    looping_goal(&goals, &key);
    goals.set_loop_channel(&key, CID).unwrap();
    r.jobs
        .shared()
        .sessions
        .save_pending_repo(CID, &repo.to_string_lossy());
    assert_eq!(r.jobs.resume_goal_loops().await, 1);
    let prompts = r.prompts();
    assert!(
        wait_until(|| r
            .prompts()
            .iter()
            .any(|p| p.starts_with(bot::goal::GOAL_LOOP_PROMPT)))
        .await,
        "the loop turn ran: {prompts:?}"
    );
    goals.stop_loop(&key).unwrap();
    settle(&r.jobs).await;
    assert_eq!(
        goals.get(&key).unwrap().continuations,
        1,
        "one turn counted"
    );
    // Already running or finished: a second pass while a turn runs starts nothing.
    *r.backend.hold.lock().unwrap() = Duration::from_millis(300);
    goals.start_loop(&key).unwrap();
    goals.set_loop_channel(&key, CID).unwrap();
    assert_eq!(r.jobs.resume_goal_loops().await, 1);
    assert_eq!(
        r.jobs.resume_goal_loops().await,
        0,
        "a turn already runs in the thread"
    );
    goals.stop_loop(&key).unwrap();
    settle(&r.jobs).await;
}

/// ROADMAP §2: the pending-job recovery re-runs an interrupted turn; the boot pass must not add a
/// second one next to it, and a loop with a retry scheduled or a gate open waits for those.
#[tokio::test]
async fn the_boot_pass_skips_a_thread_with_a_pending_marker_or_a_scheduled_retry() {
    let r = rig(&["never reached"]);
    let (goals, repo, key) = goal_rig(&r);
    looping_goal(&goals, &key);
    goals.set_loop_channel(&key, CID).unwrap();
    r.jobs
        .shared()
        .sessions
        .save_pending_repo(CID, &repo.to_string_lossy());
    let marker = Marker {
        job_id: "deadbeef".into(),
        channel_id: CID,
        backend: "anvil".into(),
        prompt: "old prompt".into(),
        message_id: None,
        connecting_message_id: None,
        output_file: String::new(),
        error_file: String::new(),
        pid: None,
        cli_image: None,
        started_at: 0.0,
        kind: bot::dispatch::TurnKind::GoalLoop,
    };
    Pending::new(open(r.tmp.path())).write(&marker).unwrap();
    assert_eq!(r.jobs.resume_goal_loops().await, 0, "a marker is pending");
    Pending::new(open(r.tmp.path())).delete("deadbeef").unwrap();
    let lounge = lounge_rig(&r);
    lounge
        .create_retry(
            CID as i64,
            bot::goal::GOAL_LOOP_PROMPT,
            600,
            bot::lounge::now(),
        )
        .unwrap();
    assert_eq!(r.jobs.resume_goal_loops().await, 0, "a retry is scheduled");
    assert!(r.prompts().is_empty(), "no turn started: {:?}", r.prompts());
    assert_eq!(goals.get(&key).unwrap().continuations, 0);
}

/// A hard-stopped turn whose one violation is strike `n`.
fn strike(n: u32, of: u32, quarantined: bool) -> bot::orchestrator::TurnViolations {
    turn(&[n], of, quarantined, true)
}

/// A turn with one violation per strike in `strikes`; `hard` = the harness stopped it.
fn turn(
    strikes: &[u32],
    of: u32,
    quarantined: bool,
    hard: bool,
) -> bot::orchestrator::TurnViolations {
    bot::orchestrator::TurnViolations {
        events: strikes
            .iter()
            .map(|&n| one_violation(n, of, quarantined))
            .collect(),
        hard,
    }
}

fn one_violation(n: u32, of: u32, quarantined: bool) -> bot::orchestrator::Violation {
    bot::orchestrator::Violation {
        role: "orchestrator".into(),
        tool: "str_replace".into(),
        paths: vec!["crates/bot/src/jobs.rs".into()],
        classes: vec!["source".into()],
        layer: 2,
        strike: n,
        of,
        restored: false,
        quarantined,
    }
}

async fn strike_key(repo: &Path) -> String {
    let repo = repo.to_string_lossy().into_owned();
    tokio::task::spawn_blocking(move || bot::gate::repo_key(Some(&repo)))
        .await
        .unwrap()
}

fn texts(r: &Rig) -> Vec<String> {
    r.fake
        .lock()
        .sent
        .iter()
        .map(|(_, m)| m.content.clone())
        .collect()
}

#[tokio::test]
async fn a_violation_below_the_limit_posts_the_notice_and_queues_a_resume_turn() {
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let r = rig(&["stopped", "resumed"]);
    r.backend
        .violations
        .lock()
        .unwrap()
        .push_back(strike(1, 3, false));
    r.jobs.start(job("fix it", Some(910)), 0);
    settle(&r.jobs).await;
    // The resume job is a second job: wait for it too.
    tokio::time::sleep(Duration::from_millis(100)).await;
    settle(&r.jobs).await;
    let prompts = r.prompts();
    assert_eq!(prompts.len(), 2, "{prompts:?}");
    assert!(
        prompts[1].starts_with("[POLICY VIOLATION — strike 1 of 3]"),
        "{}",
        prompts[1]
    );
    assert!(
        texts(&r)
            .iter()
            .any(|t| t.starts_with('⛔') && t.contains("1/3"))
    );
}

#[tokio::test]
async fn a_violation_at_the_limit_opens_the_strike_gate_and_does_not_resume() {
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let r = rig(&["stopped"]);
    let gates = Arc::new(bot::gate::GateStore::new(
        common::store::open(&r.tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap(),
    ));
    *r.backend.gates.lock().unwrap() = Some(gates.clone());
    r.backend
        .violations
        .lock()
        .unwrap()
        .push_back(strike(3, 3, false));
    let repo = r.tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let mut j = job("fix it", Some(911));
    j.repo = Some(repo.clone());
    r.jobs.start(j, 0);
    settle(&r.jobs).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(r.prompts().len(), 1, "no resume turn: {:?}", r.prompts());
    let key = strike_key(&repo).await;
    let open = gates.get_open(&key, CID).expect("strike gate");
    assert_eq!(open.kind, bot::orchestrator::GATE_KIND);
    assert_eq!(open.options.len(), 2);
    assert!(texts(&r).iter().any(|t| t.starts_with('⛔')));
}

#[tokio::test]
async fn a_quarantined_violation_opens_the_gate_even_at_strike_one() {
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let r = rig(&["stopped"]);
    let gates = Arc::new(bot::gate::GateStore::new(
        common::store::open(&r.tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap(),
    ));
    *r.backend.gates.lock().unwrap() = Some(gates.clone());
    r.backend
        .violations
        .lock()
        .unwrap()
        .push_back(strike(1, 3, true));
    let repo = r.tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let mut j = job("fix it", Some(912));
    j.repo = Some(repo.clone());
    r.jobs.start(j, 0);
    settle(&r.jobs).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(r.prompts().len(), 1, "{:?}", r.prompts());
    let key = strike_key(&repo).await;
    let gate = gates.get_open(&key, CID).expect("quarantine gate");
    // The quarantine wording in either UI language (the job task does not inherit the test
    // thread's `i18n::scoped`): th "restore ...", en "restoring ..."; the strike-N text has neither.
    assert!(gate.question.contains("restor"), "{}", gate.question);
}

#[tokio::test]
async fn a_soft_turn_posts_one_notice_and_queues_no_resume_and_no_gate() {
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let r = rig(&["done another way", "unexpected"]);
    let gates = Arc::new(bot::gate::GateStore::new(
        common::store::open(&r.tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap(),
    ));
    *r.backend.gates.lock().unwrap() = Some(gates.clone());
    r.backend
        .violations
        .lock()
        .unwrap()
        .push_back(turn(&[1, 2], 3, false, false));
    let repo = r.tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let mut j = job("fix it", Some(914));
    j.repo = Some(repo.clone());
    r.jobs.start(j, 0);
    settle(&r.jobs).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    settle(&r.jobs).await;
    assert_eq!(r.prompts().len(), 1, "no resume turn: {:?}", r.prompts());
    let notices: Vec<_> = texts(&r)
        .into_iter()
        .filter(|t| t.starts_with('⛔'))
        .collect();
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert!(notices[0].contains("2/3"), "{}", notices[0]);
    assert!(
        notices[0].contains("crates/bot/src/jobs.rs"),
        "{}",
        notices[0]
    );
    let key = strike_key(&repo).await;
    assert!(gates.get_open(&key, CID).is_none(), "no strike gate");
}

#[tokio::test]
async fn a_hard_turn_with_several_events_posts_one_notice_and_one_resume() {
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let r = rig(&["stopped", "resumed"]);
    r.backend
        .violations
        .lock()
        .unwrap()
        .push_back(turn(&[1, 2], 3, false, true));
    r.jobs.start(job("fix it", Some(915)), 0);
    settle(&r.jobs).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    settle(&r.jobs).await;
    let prompts = r.prompts();
    assert_eq!(prompts.len(), 2, "{prompts:?}");
    assert!(
        prompts[1].starts_with("[POLICY VIOLATION — strike 2 of 3]"),
        "{}",
        prompts[1]
    );
    let notices = texts(&r)
        .into_iter()
        .filter(|t| t.starts_with('⛔'))
        .count();
    assert_eq!(notices, 1);
}

#[tokio::test]
async fn a_normal_turn_posts_no_notice_and_queues_nothing() {
    let r = rig(&["all good"]);
    r.jobs.start(job("hello", Some(913)), 0);
    settle(&r.jobs).await;
    assert_eq!(r.prompts().len(), 1);
    assert!(!texts(&r).iter().any(|t| t.starts_with('⛔')));
}

#[tokio::test]
async fn the_owners_message_resets_the_strikes_but_a_resume_turn_keeps_them() {
    let r = rig(&["a", "b"]);
    let store = bot::session::SessionStore::new(r.tmp.path(), "claude", open(r.tmp.path()));
    let dir = store.dir(CID);
    let file = dir.join("orchestrator").join("violations.jsonl");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "{\"strike\":1}\n").unwrap();
    r.jobs.start(
        Job::synthetic(
            Id::new(CID),
            "resume",
            bot::dispatch::TurnKind::PolicyResume,
        ),
        0,
    );
    settle(&r.jobs).await;
    assert!(file.exists(), "a resume turn keeps the count");
    r.jobs.start(job("new instruction", Some(914)), 0);
    settle(&r.jobs).await;
    assert!(!file.exists(), "the owner's message resets it");
}

// ---- held message cards: turn-end flush (docs/held-message.md) ----

/// Three held cards on the running job `job_id`: messages 3001..3003, `No.` 1..3.
fn held_cards(r: &Rig, job_id: &str) -> Vec<bot::held_message::Held> {
    let cards = &r.jobs.parts().cards;
    (1..=3u32)
        .map(|no| {
            let mut h = bot::held_message::Held::new(
                Id::new(CID),
                no,
                &format!("held text {no}"),
                Some(asked(800 + u64::from(no))),
                job_id,
            );
            bot::held_message::insert(cards, Id::new(3000 + u64::from(no)), &mut h).unwrap();
            h
        })
        .collect()
}

fn press(r: &Rig, h: &bot::held_message::Held, job_id: &str) {
    bot::held_message::press_next(&r.jobs.parts().cards, Id::new(h.card), &h.id, Some(job_id))
        .unwrap();
}

/// The (enabled) flags of the last edit that landed on `card`.
fn held_row(r: &Rig, card: u64) -> Vec<bool> {
    let state = r.fake.lock();
    let (_, edit) = state
        .edits
        .iter()
        .rev()
        .find(|(id, _)| *id == card)
        .expect("card repainted");
    let Some([Component::ActionRow(row)]) = edit.components.as_deref() else {
        panic!("one row: {edit:?}");
    };
    row.components
        .iter()
        .map(|c| matches!(c, Component::Button(b) if !b.disabled))
        .collect()
}

#[tokio::test]
async fn held_flush_sends_queued_cards_as_one_turn_in_press_order_and_ends_the_rest() {
    let r = rig(&["first", "second"]);
    *r.backend.hold.lock().unwrap() = Duration::from_millis(300);
    let id = r.jobs.start(job("work", Some(900)), 0);
    let cards = held_cards(&r, &id);
    press(&r, &cards[2], &id);
    press(&r, &cards[0], &id);
    settle(&r.jobs).await;
    let prompts = r.prompts();
    assert_eq!(prompts.len(), 2, "one flushed turn: {prompts:?}");
    let flushed = &prompts[1];
    let (third, first) = (
        flushed.find("held text 3").expect("card 3"),
        flushed.find("held text 1").expect("card 1"),
    );
    assert!(third < first, "press order: {flushed}");
    assert!(!flushed.contains("held text 2"), "unqueued stays held");
    assert!(!flushed.contains(bot::held_message::GATE_NOTE));
    tokio::time::sleep(Duration::from_millis(500)).await;
    let stored = bot::held_message::list(&r.jobs.parts().cards, Id::new(CID)).unwrap();
    let status: Vec<_> = stored.iter().map(|h| h.status).collect();
    use bot::held_message::Status::{Sent, Waiting};
    assert_eq!(status, [Sent, Waiting, Sent]);
    assert_eq!(held_row(&r, 3001), [false, false, false], "sent");
    assert_eq!(held_row(&r, 3002), [true, false, false], "ended row");
}

#[tokio::test]
async fn held_flush_while_a_gate_is_open_adds_the_note_and_keeps_the_gate() {
    let gate = format!(
        "asked\n{} {{\"question\": \"ok?\", \"options\": [\"A\", \"B\"], \"resume_when\": \"r\"}}",
        bot::gate::MARKER
    );
    let r = rig(&[&gate, "second"]);
    *r.backend.hold.lock().unwrap() = Duration::from_millis(300);
    let gates = Arc::new(bot::gate::GateStore::new(open(r.tmp.path())));
    *r.backend.gates.lock().unwrap() = Some(gates.clone());
    let repo = r.tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let mut first = job("need a decision", Some(900));
    first.repo = Some(repo.clone());
    let id = r.jobs.start(first, 0);
    let cards = held_cards(&r, &id);
    press(&r, &cards[1], &id);
    settle(&r.jobs).await;
    let prompts = r.prompts();
    assert_eq!(prompts.len(), 2, "{prompts:?}");
    assert!(
        prompts[1].starts_with(bot::held_message::GATE_NOTE),
        "{}",
        prompts[1]
    );
    assert!(prompts[1].contains("held text 2"));
    let key = tokio::task::spawn_blocking(move || {
        bot::gate::repo_key(Some(repo.to_string_lossy().as_ref()))
    })
    .await
    .unwrap();
    assert!(gates.get_open(&key, CID).is_some(), "gate stays open");
}

// ---- thread settings card (docs/designs/thread-settings.md D4, G-P1..G-P4) ----

/// An Anvil thread bound to a repo with `[thread_settings] enabled`; the fake's `agent_mode`
/// reads the stored pick through `thread_settings::resolve`.
fn settings_rig(r: &Rig) -> PathBuf {
    r.backend.settings_on.store(true, Ordering::SeqCst);
    *r.backend.settings_db.lock().unwrap() = Some(r.jobs.shared().sessions.clone());
    assert!(r.jobs.shared().sessions.set_backend(CID, "anvil"));
    let repo = r.tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    repo
}

fn anvil_in(prompt: &str, repo: &Path) -> Job {
    Job {
        backend: Some("anvil"),
        ..in_repo(prompt, repo)
    }
}

/// The settings cards sent (embed title).
fn settings_cards(r: &Rig) -> Vec<Message> {
    sent_with(r, "Thread settings")
}

fn start_click() -> Click {
    Click {
        custom_id: bot::thread_settings::custom_id(bot::thread_settings::Control::Start, CID),
        user: None,
        channel: Some(Id::new(CID)),
        parent: None,
        interaction: fake::interaction(Some(MessageRef {
            channel: Id::new(CID),
            message: Id::new(1001),
        })),
        components: Vec::new(),
        v2: false,
        values: Vec::new(),
    }
}

fn settings_router(r: &Rig) -> bot::router::Router {
    let (turns, _rx) = tokio::sync::mpsc::unbounded_channel();
    bot::router::Router::new(
        r.jobs.parts().queue.clone(),
        r.jobs.parts().cards.clone(),
        None,
        None,
        turns,
    )
    .with_jobs(Some(r.jobs.clone() as Arc<dyn JobControl>))
}

/// Hold, then Start through the real router click: the parked turn runs exactly once, a second
/// press re-queues nothing, and the Direct pick reaches the turn's resolver.
#[tokio::test]
async fn thread_settings_hold_then_start_requeues_the_job_exactly_once() {
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let r = rig(&["done"]);
    let repo = settings_rig(&r);
    r.jobs.start(anvil_in("build it", &repo), 0);
    settle(&r.jobs).await;
    assert!(r.prompts().is_empty(), "parked: {:?}", r.prompts());
    assert_eq!(settings_cards(&r).len(), 1);
    let router = settings_router(&r);
    let pick = Click {
        custom_id: bot::thread_settings::custom_id(bot::thread_settings::Control::Mode, CID),
        values: vec!["direct".into()],
        ..start_click()
    };
    router.click(pick).await;
    assert_eq!(
        r.backend.agent_mode("anvil", CID),
        bot::orchestrator::Mode::Direct
    );
    assert!(r.prompts().is_empty(), "a pick never starts the turn");
    router.click(start_click()).await;
    settle(&r.jobs).await;
    router.click(start_click()).await;
    settle(&r.jobs).await;
    let prompts = r.prompts();
    assert_eq!(prompts.len(), 1, "{prompts:?}");
    assert!(prompts[0].contains("build it"), "{}", prompts[0]);
    // The card was redrawn from the resolver after each write: Direct, then Start disabled.
    let edits = r.fake.lock().edits.clone();
    let last = edits.last().expect("card edited").1.clone();
    // The click builds the card on a blocking thread (the shipped UI language there), so only
    // language-free parts are asserted.
    let text = last.embeds.unwrap()[0].description.clone().unwrap();
    assert!(text.contains("**Direct**"), "{text}");
    let shown = serde_json::to_value(last.components.unwrap()).unwrap();
    assert_eq!(shown[2]["components"][0]["disabled"], true, "{shown}");
    assert_eq!(
        shown[0]["components"][0]["options"][1]["default"], true,
        "{shown}"
    );
    // Started: a later owner turn runs at once.
    r.jobs.start(anvil_in("next", &repo), 0);
    settle(&r.jobs).await;
    assert_eq!(r.prompts().len(), 2);
    assert_eq!(settings_cards(&r).len(), 1, "one card only");
}

/// G-P2: a follow-up while the first turn waits gets one line and never runs a second turn.
#[tokio::test]
async fn thread_settings_follow_up_while_parked_does_not_start_a_second_run() {
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let r = rig(&["done"]);
    let repo = settings_rig(&r);
    r.jobs.start(anvil_in("first", &repo), 0);
    settle(&r.jobs).await;
    r.jobs.start(
        Job {
            backend: Some("anvil"),
            ..job("second", Some(901))
        },
        0,
    );
    settle(&r.jobs).await;
    assert!(r.prompts().is_empty(), "{:?}", r.prompts());
    assert_eq!(settings_cards(&r).len(), 1, "no second card");
    assert!(
        r.sent()
            .iter()
            .any(|s| s == bot::thread_settings::press_start_text()),
        "{:?}",
        r.sent()
    );
    let stored = r
        .jobs
        .shared()
        .sessions
        .with_db(|c| bot::thread_settings::load(c, CID))
        .unwrap();
    assert_eq!(
        stored.parked.unwrap().prompt,
        "first",
        "the first turn stays parked"
    );
}

/// G-P1: a restart (new `Jobs` over the same bot.db) keeps the parked turn; Start runs it.
#[tokio::test]
async fn thread_settings_restart_requeues_a_parked_job() {
    let r = rig(&[]);
    let repo = settings_rig(&r);
    r.jobs.start(anvil_in("survive", &repo), 0);
    settle(&r.jobs).await;
    let Rig { tmp, jobs, .. } = r;
    drop(jobs);
    let r = rig_in(tmp, &["done"], None);
    settings_rig(&r);
    let card = r
        .jobs
        .thread_settings(CID, Some(bot::thread_settings::Press::Start))
        .await;
    assert!(card.is_some());
    settle(&r.jobs).await;
    let prompts = r.prompts();
    assert_eq!(prompts.len(), 1, "{prompts:?}");
    assert!(prompts[0].contains("survive"), "{}", prompts[0]);
}

/// P8 through the real router: an earlier in-place thread of the repo (listed by Discord) makes
/// the hold's default `worktree`; picking In-place is not stored but swaps Start for the
/// collision confirm; the confirm stores `in_place` + `collisions_ok` and starts the parked turn,
/// whose prompt carries the workspace line naming the shared thread.
#[tokio::test]
async fn thread_settings_confirm_stores_collisions_ok_and_starts() {
    use bot::thread_settings::{Control, Workspace};
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let r = rig(&["done"]);
    let repo = settings_rig(&r);
    let sessions = r.jobs.shared().sessions.clone();
    sessions.save_pending_repo(602, &repo.to_string_lossy());
    sessions
        .with_db(|c| bot::thread_settings::save_workspace(c, 602, Workspace::InPlace, false))
        .unwrap();
    {
        let mut fake = r.fake.lock();
        fake.thread_parents.insert(CID, 500);
        let listed = [CID, 602]
            .map(|id| bot::out::ThreadInfo {
                id: Id::new(id),
                last_message: None,
            })
            .to_vec();
        fake.threads.insert(500, Ok(listed));
    }
    r.jobs.start(anvil_in("build it", &repo), 0);
    settle(&r.jobs).await;
    assert!(r.prompts().is_empty());
    let stored = |c| {
        sessions
            .with_db(|db| bot::thread_settings::load(db, c))
            .unwrap()
    };
    assert_eq!(stored(CID).workspace, Workspace::Worktree, "P8 default");
    let card = settings_cards(&r).pop().unwrap();
    let ids = serde_json::to_string(&card.components).unwrap();
    assert!(ids.contains(&bot::thread_settings::custom_id(Control::Start, CID)));
    assert!(
        card.embeds[0]
            .description
            .clone()
            .unwrap()
            .contains("<#602>")
    );

    let router = settings_router(&r);
    let pick = Click {
        custom_id: bot::thread_settings::custom_id(Control::Workspace, CID),
        values: vec!["in_place".into()],
        ..start_click()
    };
    router.click(pick).await;
    assert_eq!(
        stored(CID).workspace,
        Workspace::Worktree,
        "not stored before the confirm"
    );
    let last = r.fake.lock().edits.last().unwrap().1.clone();
    let shown = serde_json::to_string(&last.components.unwrap()).unwrap();
    let confirm = bot::thread_settings::custom_id(Control::Confirm, CID);
    assert!(shown.contains(&confirm), "{shown}");
    assert!(r.prompts().is_empty(), "a pick never starts the turn");

    router
        .click(Click {
            custom_id: confirm,
            ..start_click()
        })
        .await;
    settle(&r.jobs).await;
    let s = stored(CID);
    assert_eq!(
        (s.workspace, s.collisions_ok, s.started),
        (Workspace::InPlace, true, true)
    );
    let prompts = r.prompts();
    assert_eq!(prompts.len(), 1, "{prompts:?}");
    assert!(prompts[0].contains("build it"));
    assert!(
        prompts[0].contains("[Workspace: in-place on the checked-out branch."),
        "{}",
        prompts[0]
    );
    assert!(
        prompts[0].contains("Shared with thread(s) 602."),
        "{}",
        prompts[0]
    );
}

/// P10/D5: a switch to in-place is never refused, even with an open task: it is stored, the card
/// says the agent resolves the leftovers, and the next turn's `workspace_switch` line names the
/// open task. The worktree direction is still refused while the phase is not idle.
#[tokio::test]
async fn thread_settings_workspace_switch_to_in_place_lands_when_phase_not_idle() {
    use bot::thread_settings::{Press, Workspace};
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let r = rig(&["done"]);
    let repo = settings_rig(&r);
    let sessions = r.jobs.shared().sessions.clone();
    sessions.save_pending_repo(CID, &repo.to_string_lossy());
    sessions
        .with_db(|c| bot::thread_settings::save_workspace(c, CID, Workspace::Worktree, false))
        .unwrap();
    let dir = sessions.dir(CID);
    bot::orchestrator::phase::on_owner_turn(&dir, "open task");
    let card = r
        .jobs
        .thread_settings(CID, Some(Press::Workspace(Workspace::InPlace)))
        .await
        .unwrap();
    let text = card.embeds[0].description.clone().unwrap();
    assert!(!text.contains("Workspace not changed"), "{text}");
    assert!(text.contains("the agent resolves"), "{text}");
    assert_eq!(
        sessions.with_db(|c| bot::thread_settings::workspace(c, CID)),
        Workspace::InPlace
    );
    assert!(!bot::orchestrator::phase::is_idle(&dir), "the task is kept");
    // Back to worktree under the open task: still refused.
    let back = r
        .jobs
        .thread_settings(CID, Some(Press::Workspace(Workspace::Worktree)))
        .await
        .unwrap();
    let text = back.embeds[0].description.clone().unwrap();
    assert!(text.contains("Workspace not changed"), "{text}");
    r.jobs.start(anvil_in("go on", &repo), 0);
    settle(&r.jobs).await;
    let prompts = r.prompts();
    assert_eq!(prompts.len(), 1, "{prompts:?}");
    assert!(
        prompts[0].contains("Workspace switched: worktree -> in-place")
            && prompts[0].contains("open task")
            && prompts[0].contains("Resolve these leftovers yourself"),
        "{}",
        prompts[0]
    );
}

/// P10/D5: the worktree direction is refused while the task phase is not idle (card says so,
/// the store keeps the old workspace); once idle it is stored.
#[tokio::test]
async fn thread_settings_workspace_switch_to_worktree_refused_when_phase_not_idle() {
    use bot::thread_settings::{Press, Workspace};
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let r = rig(&[]);
    settings_rig(&r);
    let sessions = r.jobs.shared().sessions.clone();
    sessions.save_pending_repo(CID, &r.tmp.path().join("repo").to_string_lossy());
    sessions
        .with_db(|c| bot::thread_settings::save_workspace(c, CID, Workspace::InPlace, false))
        .unwrap();
    let dir = sessions.dir(CID);
    bot::orchestrator::phase::on_owner_turn(&dir, "open task");
    let card = r
        .jobs
        .thread_settings(CID, Some(Press::Workspace(Workspace::Worktree)))
        .await
        .unwrap();
    let text = card.embeds[0].description.clone().unwrap();
    assert!(text.contains("Workspace not changed"), "{text}");
    assert!(text.contains("Workspace: **In-place**"), "{text}");
    assert_eq!(
        sessions.with_db(|c| bot::thread_settings::workspace(c, CID)),
        Workspace::InPlace
    );
    // Same workspace again is no switch: never refused.
    let same = r
        .jobs
        .thread_settings(CID, Some(Press::Workspace(Workspace::InPlace)))
        .await
        .unwrap();
    assert!(
        !same.embeds[0]
            .description
            .clone()
            .unwrap()
            .contains("not changed")
    );
    // Idle again: the switch lands.
    std::fs::remove_file(common::orchestrator_turn::path(&dir)).unwrap();
    r.jobs
        .thread_settings(CID, Some(Press::Workspace(Workspace::Worktree)))
        .await
        .unwrap();
    assert_eq!(
        sessions.with_db(|c| bot::thread_settings::workspace(c, CID)),
        Workspace::Worktree
    );
}

/// G-P4: goal loop, bot, feedback, browser and resume turns never park; G-P3: `!kill` drops a
/// parked turn so Start re-queues nothing.
#[tokio::test]
async fn thread_settings_non_owner_kinds_never_park_and_kill_drops_the_parked_turn() {
    use bot::dispatch::TurnKind;
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let r = rig(&[]);
    let repo = settings_rig(&r);
    for kind in [
        TurnKind::Bot,
        TurnKind::GoalLoop,
        TurnKind::FeedbackAsk,
        TurnKind::Browser,
        TurnKind::PolicyResume,
    ] {
        r.jobs.start(
            Job {
                kind,
                ..anvil_in("auto", &repo)
            },
            0,
        );
        settle(&r.jobs).await;
    }
    assert_eq!(r.prompts().len(), 5, "{:?}", r.prompts());
    assert!(settings_cards(&r).is_empty());

    let r = rig(&[]);
    let repo = settings_rig(&r);
    r.jobs.start(anvil_in("owner", &repo), 0);
    settle(&r.jobs).await;
    assert_eq!(settings_cards(&r).len(), 1);
    let cancelled = r.jobs.cancel_pending(CID);
    assert_eq!(cancelled, [bot::thread_settings::dropped_label()]);
    r.jobs
        .thread_settings(CID, Some(bot::thread_settings::Press::Start))
        .await;
    settle(&r.jobs).await;
    assert!(r.prompts().is_empty(), "{:?}", r.prompts());
}

/// Workspace switch G3/D4: the first turn after a stored switch carries the `workspace_switch`
/// line once; the next turn does not.
#[tokio::test]
async fn thread_settings_switch_line_in_the_first_prompt_only() {
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let r = rig(&["done"]);
    let repo = settings_rig(&r);
    let sessions = r.jobs.shared().sessions.clone();
    sessions.save_pending_repo(CID, &repo.to_string_lossy());
    sessions
        .with_db(|c| {
            bot::thread_settings::save_switch(
                c,
                CID,
                bot::thread_settings::Workspace::Worktree,
                false,
                Some("feature"),
                &[],
            )
        })
        .unwrap();
    r.jobs.start(anvil_in("first", &repo), 0);
    settle(&r.jobs).await;
    r.jobs.start(anvil_in("second", &repo), 0);
    settle(&r.jobs).await;
    let prompts = r.prompts();
    assert_eq!(prompts.len(), 2, "{prompts:?}");
    assert!(
        prompts[0].contains("Workspace switched: in-place -> worktree"),
        "{}",
        prompts[0]
    );
    assert!(!prompts[1].contains("Workspace switched"), "{}", prompts[1]);
}

/// Mode switch D5: a Mode pick that changes the resolved mode stores a one-shot note; the next
/// turn carries exactly one `[Mode switched: ...]` line naming the open task, the turn after
/// none; a pick that keeps the mode sets nothing; no open task = the short line.
#[tokio::test]
async fn thread_settings_mode_switch_line_once_and_names_the_open_task() {
    use bot::thread_settings::{Choice, Press};
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let r = rig(&["done"]);
    let repo = settings_rig(&r);
    let sessions = r.jobs.shared().sessions.clone();
    sessions.save_pending_repo(CID, &repo.to_string_lossy());
    let dir = sessions.dir(CID);
    bot::orchestrator::phase::on_owner_turn(&dir, "open task");
    let pick = |c| r.jobs.thread_settings(CID, Some(Press::Pick(c)));
    pick(Choice::Direct).await.unwrap();
    assert_eq!(
        r.backend.agent_mode("anvil", CID),
        bot::orchestrator::Mode::Direct
    );
    // Same mode again: no change, the pending note stays as it is (one line, not two).
    pick(Choice::Direct).await.unwrap();
    r.jobs.start(anvil_in("first", &repo), 0);
    settle(&r.jobs).await;
    r.jobs.start(anvil_in("second", &repo), 0);
    settle(&r.jobs).await;
    let prompts = r.prompts();
    assert_eq!(prompts.len(), 2, "{prompts:?}");
    assert_eq!(
        prompts[0].matches("[Mode switched:").count(),
        1,
        "{}",
        prompts[0]
    );
    assert!(
        prompts[0].contains(
            "[Mode switched: orchestrator -> direct. An orchestrator task is open (phase intake"
        ) && prompts[0].contains("switch back to Orchestrator"),
        "{}",
        prompts[0]
    );
    assert!(!prompts[1].contains("Mode switched"), "{}", prompts[1]);
    // A pick that keeps the mode sets nothing.
    pick(Choice::Direct).await.unwrap();
    assert_eq!(
        sessions.with_db(|c| bot::thread_settings::take_mode_note(c, CID)),
        None
    );
    // No open task: the short line, direct -> orchestrator.
    std::fs::remove_file(common::orchestrator_turn::path(&dir)).unwrap();
    pick(Choice::Orchestrator).await.unwrap();
    r.jobs.start(anvil_in("third", &repo), 0);
    settle(&r.jobs).await;
    let prompts = r.prompts();
    assert_eq!(prompts.len(), 3, "{prompts:?}");
    assert!(
        prompts[2].contains("[Mode switched: direct -> orchestrator. No orchestrator task is open"),
        "{}",
        prompts[2]
    );
}

/// Workspace switch D1: an explorer-style first job (bot kind, new thread, repo) gets its row
/// with the P8 default and the settings card, and runs at once (never parked).
#[tokio::test]
async fn thread_settings_explorer_first_job_posts_the_card_and_runs() {
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let r = rig(&["done"]);
    let repo = settings_rig(&r);
    let job = Job {
        kind: bot::dispatch::TurnKind::Bot,
        new_thread: true,
        message: None,
        ..anvil_in("open", &repo)
    };
    r.jobs.start(job, 0);
    settle(&r.jobs).await;
    assert_eq!(r.prompts().len(), 1, "{:?}", r.prompts());
    assert_eq!(settings_cards(&r).len(), 1);
    let s = r
        .jobs
        .shared()
        .sessions
        .with_db(|c| bot::thread_settings::load(c, CID))
        .unwrap();
    assert!(s.started && s.parked.is_none());
    assert_eq!(s.workspace, bot::thread_settings::Workspace::InPlace);
}

/// Workspace switch D1: a new `!work` thread's host hook (`LiveHost` -> `JobControl::
/// ensure_thread_row`) stores a started row with the P8 default and no card; an existing row stays.
#[tokio::test]
async fn thread_settings_work_thread_gets_the_bind_time_row() {
    use bot::work::WorkHost;
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let r = rig(&[]);
    let repo = settings_rig(&r);
    let sessions = r.jobs.shared().sessions.clone();
    sessions.save_pending_repo(CID, &repo.to_string_lossy());
    let host = bot::work::host::LiveHost {
        backend: r.backend.clone(),
        sessions: sessions.clone(),
        procs: r.jobs.shared().procs.clone(),
        jobs: Some(r.jobs.clone() as Arc<dyn JobControl>),
    };
    host.ensure_settings_row(CID).await;
    let s = sessions
        .with_db(|c| bot::thread_settings::load(c, CID))
        .unwrap();
    assert!(s.started && s.parked.is_none());
    assert_eq!(s.workspace, bot::thread_settings::Workspace::InPlace);
    assert!(settings_cards(&r).is_empty(), "no card for !work");
    sessions
        .with_db(|c| {
            bot::thread_settings::save_workspace(
                c,
                CID,
                bot::thread_settings::Workspace::Worktree,
                false,
            )
        })
        .unwrap();
    host.ensure_settings_row(CID).await;
    assert_eq!(
        sessions.with_db(|c| bot::thread_settings::workspace(c, CID)),
        bot::thread_settings::Workspace::Worktree
    );
}
