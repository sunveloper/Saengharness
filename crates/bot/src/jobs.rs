//! Job consumer: runs each dispatched [`Job`] on a backend, delivers the answer, recovers jobs a
//! restart cut off, and drives the auto follow-up chain and the `!continue` mode.
//! Doc: docs/jobs.md.

pub mod followup;
pub mod recovery;
pub mod summary;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tokio::sync::mpsc::UnboundedReceiver;
use tokio::task::AbortHandle;
use tokio::time::Instant;
use twilight_model::channel::message::Component;
use twilight_model::channel::message::component::ActionRow;
use twilight_model::id::Id;
use twilight_model::id::marker::ChannelMarker;

use crate::attachments::{self, Attachment, Download, Forwarded};
use crate::auto_chip;
use crate::backends::{ANVIL, Backends};
use crate::cards::{Cards, Chip, ask_card, followups_card, strip_ask_block};
use crate::claude::session_limit::{SessionLimit, is_session_limit_error};
use crate::claude::stream::FollowupChip;
use crate::clear;
use crate::dispatch::commands::{CONTINUE_NUDGE_PROMPT, JobControl, kill_button};
use crate::dispatch::{Job, TurnKind, log_preview};
use crate::gate::{self, GateStore};
use crate::goal::{self, GoalEvent};
use crate::goal_ui;
use crate::held_notice;
use crate::job_phase::JobPhases;
use crate::kill_job::{JobProcs, is_error_result};
use crate::live_progress::{LiveProgress, Parser, StreamReader, finishing_embed, job_renderer};
use crate::marker_feedback;
use crate::memory_feed::{Feed, FinishedTurn};
use crate::memory_ui::{self, MemoryUi};
use crate::model_resolve::{AGY, CLAUDE};
use crate::multi_item;
use crate::next_turn::{self, ChainPlan, Decision, Driver, Facts, Wants};
use crate::out::edit_queue::EditQueue;
use crate::out::outbox::Outbox;
use crate::out::{DeleteButton, Edit, Message, MessageRef, send_job_result};
use crate::output_schema;
use crate::post_turn::{self, PostTurn};
use crate::preference::{self, Preferences};
use crate::router::Click;
use crate::rule_check;
use crate::self_repair::{self, Tripped};
use crate::session::pending::{Marker, Pending, now};
use crate::session::{SessionStore, job_io_paths, read_text_lossy};
use crate::sloppy_guard;
use crate::thread_naming::{self, After};
use crate::watch::{self, Limits, RECOVERY_POLL, Recovery, Snapshots};
use followup::{
    by_user, cancelled, card_buttons, card_status, card_text, chain_done, checking_note,
    continue_error, continue_paused, followup_delay, followup_source, next_attempt,
    owner_must_answer, parse_click, replaced, resolve_followup_prompt, skip_running, thread_closed,
};
use recovery::recovery_result;

pub const PENDING_REACTION: &str = "⏳";
pub const DONE_REACTION: &str = "✅";
pub const ERROR_REACTION: &str = "❌";
/// How long delivery waits for the streamed narration posts to land.
const STREAM_WAIT: Duration = Duration::from_secs(10);
/// Follow-up card countdown repaint.
const TICK: Duration = Duration::from_secs(1);

/// Runs one backend turn; blocking, so the consumer calls it in `spawn_blocking`. The `take_*`
/// hooks read what the last `run` left (defaults: nothing).
pub trait RunBackend: Send + Sync {
    fn run(&self, backend: &str, prompt: &str, channel_id: u64, job_id: &str) -> String;
    /// The job id `prompt` names that must not reach the backend before the owner's ✅
    /// (`job_hold`); `None` = nothing to hold. Default: nothing (`job_hold` is memory-driven).
    fn held_job(&self, prompt: &str, channel_id: u64) -> Option<String> {
        // silent-ok: default no-op for test fakes discards its arguments; no error exists
        let _ = (prompt, channel_id);
        None
    }
    /// The follow-up chips of the channel's last reply (emptied).
    fn take_followups(&self, channel_id: u64) -> Vec<FollowupChip> {
        // silent-ok: unused default-method parameter, not an error
        let _ = channel_id;
        Vec::new()
    }
    /// The `send_user_file` uploads of the channel's last reply (emptied): (path, caption).
    fn take_sent_files(&self, channel_id: u64) -> Vec<(String, String)> {
        // silent-ok: unused default-method parameter, not an error
        let _ = channel_id;
        Vec::new()
    }
    /// The ask_user events of the channel's last reply (emptied); non-empty = post the ask card.
    fn take_asks(&self, channel_id: u64) -> Vec<serde_json::Value> {
        // silent-ok: unused default-method parameter, not an error
        let _ = channel_id;
        Vec::new()
    }
    /// The `browser_setup install` request of the channel's last reply (emptied): (the reason,
    /// `[browser] bsk_path`); `Some` = post the owner's bsk install card.
    fn take_bsk_request(&self, channel_id: u64) -> Option<(String, String)> {
        // silent-ok: unused default-method parameter, not an error
        let _ = channel_id;
        None
    }
    /// The `schedule_wakeup` request of the channel's last reply (emptied): (task id, why);
    /// `Some` = post the owner's confirm card.
    fn take_wakeup_request(&self, channel_id: u64) -> Option<(i64, String)> {
        // silent-ok: unused default-method parameter, not an error
        let _ = channel_id;
        None
    }
    /// The orchestrator policy violation of the channel's last reply (emptied); `Some` = post
    /// the ⛔ notice, then the resume turn or the strike card (`crate::orchestrator`).
    fn take_violation(&self, channel_id: u64) -> Option<crate::orchestrator::TurnViolations> {
        // silent-ok: unused default-method parameter, not an error
        let _ = channel_id;
        None
    }
    /// The watchdog trip that ended the job, with the run's tails.
    fn take_trip(&self, job_id: &str) -> Option<Tripped> {
        // silent-ok: unused default-method parameter, not an error
        let _ = job_id;
        None
    }
    /// The job's `tokens` record for its experience / registry rows (emptied); `Null` = none.
    fn take_turn_tokens(&self, job_id: &str) -> serde_json::Value {
        // silent-ok: unused default-method parameter, not an error
        let _ = job_id;
        serde_json::Value::Null
    }
    /// The session id was dropped on purpose this turn.
    fn take_invalidated(&self, channel_id: u64) -> bool {
        // silent-ok: unused default-method parameter, not an error
        let _ = channel_id;
        false
    }
    /// `!compact` on `channel_id`'s Anvil session (`Backends::compact_session`); the reply.
    /// Blocking. Default: `""` (test fakes).
    fn compact_session(&self, channel_id: u64) -> String {
        // silent-ok: unused default-method parameter, not an error
        let _ = channel_id;
        String::new()
    }
    /// The turn-end compact button inputs of `backend` on `channel_id` (session dir, size,
    /// threshold, auto flag); `None` = no button for this backend. Default: `None` (test fakes).
    fn compact_offer_info(
        &self,
        backend: &str,
        channel_id: u64,
    ) -> Option<crate::compact_offer::OfferInfo> {
        // silent-ok: unused default-method parameters, not an error
        let _ = (backend, channel_id);
        None
    }
    /// The rules payload `!clear` re-primes with; `""` = none (no re-prime).
    fn rules_text(&self) -> String {
        String::new()
    }
    /// A new thread's labelled priming sections; empty = no priming call.
    fn prime_sections(&self, backend: &str) -> Vec<String> {
        // silent-ok: unused default-method parameter, not an error
        let _ = backend;
        Vec::new()
    }
    /// `REPLY_LANGUAGE`, resolved.
    fn reply_language(&self) -> String {
        clear::REPLY_LANGUAGE_DEFAULT.to_owned()
    }
    /// The pre-open ping (`JobControl::ping_new_thread`).
    fn ping_new_thread(&self, backend: &str, channel_id: u64) -> String {
        // silent-ok: unused default-method parameters, not an error
        let _ = (backend, channel_id);
        String::new()
    }
    /// `JobControl::new_thread_on_ge_web`.
    fn new_thread_on_ge_web(&self, backend: &str, channel_id: u64) -> bool {
        // silent-ok: unused default-method parameters, not an error
        let _ = (backend, channel_id);
        false
    }
    /// The curated memory turn hooks (`memory_ui`); `None` = no memory hooks.
    fn memory(&self) -> Option<Arc<MemoryUi>> {
        None
    }
    /// The turn's memory suffix (`memory_inject`: carry-over, context, recall, repo map);
    /// `""` = nothing appended. Blocking.
    fn memory_suffix(
        &self,
        prompt: &str,
        channel_id: u64,
        new_thread: bool,
        job_id: &str,
    ) -> String {
        // silent-ok: unused default-method parameters, not an error
        let _ = (prompt, channel_id, new_thread, job_id);
        String::new()
    }

    /// The memory feed (experience + memory rows); `None` = no feed.
    fn feed(&self) -> Option<Arc<Feed>> {
        None
    }
    /// The thread's pinned skills (`skills::Skills::active`) for its experience row, which v2
    /// auto-improve reads (`learning::skill_fail_stats`); `None` = no skill store. Blocking.
    fn active_skills(&self, channel_id: u64) -> Option<Vec<String>> {
        // silent-ok: unused default-method parameter, not an error
        let _ = channel_id;
        None
    }
    /// The skill hint's list ([`Backends::skill_hint_skills`]); `None` = hint off. Blocking.
    fn skill_hint_skills(&self) -> Option<Vec<(String, String)>> {
        None
    }
    /// The owner gate store (`gate`); `None` = no gates.
    fn gates(&self) -> Option<Arc<GateStore>> {
        None
    }

    /// The scheduled-task store (`lounge`, wakeups); `None` = off.
    fn lounge(&self) -> Option<Arc<crate::lounge::Lounge>> {
        None
    }

    /// The turn-usage ledger (`turn_usage`); `None` = no ledger (tests): the card shows no $.
    fn ledger(&self) -> Option<Arc<crate::turn_usage::Ledger>> {
        None
    }

    /// The ⏳ card's meter for a harness turn ([`Backends::card_meter`]); `None` = tokens only.
    fn card_meter(
        &self,
        backend: &str,
        channel_id: u64,
    ) -> Option<crate::live_progress::CardMeter> {
        // silent-ok: unused default-method parameters, not an error
        let _ = (backend, channel_id);
        None
    }

    /// Owner preferences (`SAENGHARNESS_PREFERENCE` markers); `None` = markers stay in the reply.
    fn preferences(&self) -> Option<Arc<Preferences>> {
        None
    }

    /// Repo goals (`SAENGHARNESS_GOAL` markers, goal inject block, goal card); `None` = off.
    fn goals(&self) -> Option<Arc<crate::goal::Goals>> {
        None
    }

    /// A repo goal reached `done`: drop the sessions that should not carry its context on
    /// (agy: `AGY_CLEAR_ON_GOAL_DONE`). Default none.
    fn goal_done(&self, _repo_key: &str) {}

    /// The post-turn rule check: `Some(R3 trailer)` when on; `None` = off.
    fn rule_check_trailer(&self) -> Option<String> {
        None
    }

    /// The post-turn sloppy scan + verify gate; `None` = scan only, verify off.
    fn post_check(&self) -> Option<Arc<PostTurn>> {
        None
    }

    /// `AUTO_FOLLOWUP`: offer the auto follow-up chain after a waiting answer.
    fn auto_followup(&self) -> bool {
        true
    }

    /// `[saengharness] auto_chip_max_turns|hours`: the `!auto` chain's caps.
    fn auto_chip_limits(&self) -> auto_chip::Limits {
        auto_chip::Limits::default()
    }

    /// `[saengharness] multi_item_plan`: append the planning block to an enumerated multi-item
    /// prompt ([`multi_item::maybe_inject`]).
    fn multi_item_plan(&self) -> bool {
        true
    }

    /// The agent `backend` runs on `channel_id` ([`crate::orchestrator::mode`]); the job card,
    /// the multi-item block and `harness::argv` read it.
    fn agent_mode(&self, backend: &str, channel_id: u64) -> crate::orchestrator::Mode {
        // silent-ok: unused default-method parameters, not an error
        let _ = (backend, channel_id);
        crate::orchestrator::Mode::Direct
    }

    /// Why the settings card's Mode select is locked ([`Backends::mode_lock`]); default none.
    fn mode_lock(&self, backend: &str, channel_id: u64) -> Option<crate::thread_settings::Lock> {
        // silent-ok: unused default-method parameters, not an error
        let _ = (backend, channel_id);
        None
    }

    /// Whether the thread runs on the ge-web route ([`Backends::thread_on_ge_web`]): Direct and
    /// in place always; default no.
    fn thread_on_ge_web(&self, channel_id: u64) -> bool {
        // silent-ok: unused default-method parameter, not an error
        let _ = channel_id;
        false
    }

    /// `[thread_settings] enabled` ([`Backends::thread_settings_enabled`]); default off.
    fn thread_settings_enabled(&self) -> bool {
        false
    }

    /// `[thread_settings] workspace` ([`Backends::workspace_default`]); default in-place.
    fn workspace_default(&self) -> crate::thread_settings::Workspace {
        crate::thread_settings::Workspace::InPlace
    }

    /// Resumes one sub-agent of an orchestrator thread read-only with `prompt` (the feedback ask)
    /// and returns its reply (`Err` = the run failed). Default: unsupported.
    fn ask_child(
        &self,
        backend: &str,
        channel_id: u64,
        job_id: &str,
        child: &crate::llm_feedback::Child,
        prompt: &str,
    ) -> Result<String, String> {
        // silent-ok: unused default-method parameters, not an error
        let _ = (backend, channel_id, job_id, child, prompt);
        Err("child asks are not supported by this backend".to_owned())
    }

    /// Auto-learning after the experience row (`docs/learning.md`); `None` = off.
    fn learning(&self) -> Option<Arc<crate::learning::Learning>> {
        None
    }
    /// The raw (stdout, stderr) of an `!eval` job (emptied); `None` = not kept.
    fn take_job_logs(&self, job_id: &str) -> Option<(String, String)> {
        // silent-ok: unused default-method parameter, not an error
        let _ = job_id;
        None
    }
    /// The (model, effort, masked account label) the job badge shows; all `None` = backend only.
    fn badge_pick(
        &self,
        backend: &str,
        channel_id: u64,
    ) -> (Option<String>, Option<String>, Option<String>) {
        // silent-ok: unused default-method parameters, not an error
        let _ = (backend, channel_id);
        (None, None, None)
    }
    /// The ⏳ card head of a harness sub agent on its own profile ([`Backends::sub_agent_head`]);
    /// `None` = the run's model id under the parent's backend.
    fn sub_agent_head(
        &self,
        profile: &str,
        effort: Option<&str>,
        channel_id: u64,
    ) -> Option<crate::live_progress::sub_agents::Head> {
        // silent-ok: unused default-method parameters, not an error
        let _ = (profile, effort, channel_id);
        None
    }
    /// The billed account's 5h / weekly use for the summary card (claude, harness cc); `None` =
    /// no limit lines.
    fn usage_limits(&self, backend: &str, channel_id: u64) -> Option<crate::claude::usage::Limits> {
        // silent-ok: unused default-method parameters, not an error
        let _ = (backend, channel_id);
        None
    }
    /// The job's tokens + cost for the summary card (harness; emptied); `None` = no lines.
    fn take_turn_stats(&self, job_id: &str) -> Option<crate::turn_usage::TurnStats> {
        // silent-ok: unused default-method parameter, not an error
        let _ = job_id;
        None
    }
    /// Where a harness turn's `approval_request` lines go (`approval_card`). Default: dropped.
    fn set_approval_sink(
        &self,
        sink: tokio::sync::mpsc::UnboundedSender<crate::approval_card::Posting>,
    ) {
        // silent-ok: a backend without harness turns never raises a request
        let _ = sink;
    }
}

impl RunBackend for Backends {
    fn run(&self, backend: &str, prompt: &str, channel_id: u64, job_id: &str) -> String {
        Backends::run(self, backend, prompt, channel_id, job_id)
    }
    fn compact_session(&self, channel_id: u64) -> String {
        Backends::compact_session(self, channel_id)
    }
    fn compact_offer_info(
        &self,
        backend: &str,
        channel_id: u64,
    ) -> Option<crate::compact_offer::OfferInfo> {
        Backends::compact_offer_info(self, backend, channel_id)
    }
    fn held_job(&self, prompt: &str, channel_id: u64) -> Option<String> {
        Backends::held_job(self, prompt, channel_id)
    }
    fn take_followups(&self, channel_id: u64) -> Vec<FollowupChip> {
        Backends::take_followups(self, channel_id)
    }
    fn take_asks(&self, channel_id: u64) -> Vec<serde_json::Value> {
        Backends::take_asks(self, channel_id)
    }
    fn take_sent_files(&self, channel_id: u64) -> Vec<(String, String)> {
        Backends::take_sent_files(self, channel_id)
    }
    fn take_trip(&self, job_id: &str) -> Option<Tripped> {
        Backends::take_trip(self, job_id)
    }
    fn take_bsk_request(&self, channel_id: u64) -> Option<(String, String)> {
        Backends::take_bsk_request(self, channel_id)
    }
    fn take_wakeup_request(&self, channel_id: u64) -> Option<(i64, String)> {
        Backends::take_wakeup_request(self, channel_id)
    }
    fn take_violation(&self, channel_id: u64) -> Option<crate::orchestrator::TurnViolations> {
        Backends::take_violation(self, channel_id)
    }
    fn take_job_logs(&self, job_id: &str) -> Option<(String, String)> {
        Backends::take_job_logs(self, job_id)
    }
    fn take_turn_tokens(&self, job_id: &str) -> serde_json::Value {
        Backends::take_turn_tokens(self, job_id)
    }
    fn take_invalidated(&self, channel_id: u64) -> bool {
        Backends::take_invalidated(self, channel_id)
    }
    fn rules_text(&self) -> String {
        Backends::rules_text(self)
    }
    fn prime_sections(&self, backend: &str) -> Vec<String> {
        Backends::prime_sections(self, backend)
    }
    fn reply_language(&self) -> String {
        Backends::reply_language(self)
    }
    fn ping_new_thread(&self, backend: &str, channel_id: u64) -> String {
        Backends::ping_new_thread(self, backend, channel_id)
    }
    fn new_thread_on_ge_web(&self, backend: &str, channel_id: u64) -> bool {
        Backends::new_thread_on_ge_web(self, backend, channel_id)
    }
    fn memory(&self) -> Option<Arc<MemoryUi>> {
        Backends::memory(self)
    }
    fn preferences(&self) -> Option<Arc<Preferences>> {
        Backends::preferences(self)
    }
    fn goals(&self) -> Option<Arc<crate::goal::Goals>> {
        Backends::goals(self)
    }
    fn goal_done(&self, repo_key: &str) {
        self.clear_agy_for_repo(repo_key);
    }
    fn memory_suffix(
        &self,
        prompt: &str,
        channel_id: u64,
        new_thread: bool,
        job_id: &str,
    ) -> String {
        Backends::memory_suffix(self, prompt, channel_id, new_thread, job_id)
    }

    fn feed(&self) -> Option<Arc<Feed>> {
        Backends::feed(self)
    }
    fn active_skills(&self, channel_id: u64) -> Option<Vec<String>> {
        Backends::active_skills(self, channel_id)
    }
    fn skill_hint_skills(&self) -> Option<Vec<(String, String)>> {
        Backends::skill_hint_skills(self)
    }
    fn gates(&self) -> Option<Arc<GateStore>> {
        Backends::gates(self)
    }
    fn lounge(&self) -> Option<Arc<crate::lounge::Lounge>> {
        Backends::lounge(self)
    }
    fn ledger(&self) -> Option<Arc<crate::turn_usage::Ledger>> {
        Backends::ledger(self)
    }

    fn card_meter(
        &self,
        backend: &str,
        channel_id: u64,
    ) -> Option<crate::live_progress::CardMeter> {
        Some(Backends::card_meter(self, backend, channel_id))
    }

    fn rule_check_trailer(&self) -> Option<String> {
        Backends::rule_check_trailer(self)
    }
    fn post_check(&self) -> Option<Arc<PostTurn>> {
        Backends::post_check(self)
    }
    fn auto_followup(&self) -> bool {
        Backends::auto_followup(self)
    }
    fn auto_chip_limits(&self) -> auto_chip::Limits {
        Backends::auto_chip_limits(self)
    }
    fn multi_item_plan(&self) -> bool {
        Backends::multi_item_plan(self)
    }
    fn agent_mode(&self, backend: &str, channel_id: u64) -> crate::orchestrator::Mode {
        Backends::agent_mode(self, backend, channel_id)
    }
    fn mode_lock(&self, backend: &str, channel_id: u64) -> Option<crate::thread_settings::Lock> {
        Backends::mode_lock(self, backend, channel_id)
    }
    fn thread_on_ge_web(&self, channel_id: u64) -> bool {
        Backends::thread_on_ge_web(self, channel_id)
    }
    fn thread_settings_enabled(&self) -> bool {
        Backends::thread_settings_enabled(self)
    }
    fn workspace_default(&self) -> crate::thread_settings::Workspace {
        Backends::workspace_default(self)
    }
    fn ask_child(
        &self,
        backend: &str,
        channel_id: u64,
        job_id: &str,
        child: &crate::llm_feedback::Child,
        prompt: &str,
    ) -> Result<String, String> {
        Backends::ask_child(self, backend, channel_id, job_id, child, prompt)
    }
    fn learning(&self) -> Option<Arc<crate::learning::Learning>> {
        Backends::learning(self)
    }
    fn badge_pick(
        &self,
        backend: &str,
        channel_id: u64,
    ) -> (Option<String>, Option<String>, Option<String>) {
        Backends::badge_pick(self, backend, channel_id)
    }
    fn sub_agent_head(
        &self,
        profile: &str,
        effort: Option<&str>,
        channel_id: u64,
    ) -> Option<crate::live_progress::sub_agents::Head> {
        Backends::sub_agent_head(self, profile, effort, channel_id)
    }
    fn usage_limits(&self, backend: &str, channel_id: u64) -> Option<crate::claude::usage::Limits> {
        Backends::usage_limits(self, backend, channel_id)
    }
    fn take_turn_stats(&self, job_id: &str) -> Option<crate::turn_usage::TurnStats> {
        Backends::take_turn_stats(self, job_id)
    }
    fn set_approval_sink(
        &self,
        sink: tokio::sync::mpsc::UnboundedSender<crate::approval_card::Posting>,
    ) {
        Backends::set_approval_sink(self, sink);
    }
}

/// The state the consumer shares with the backends and the commands.
#[derive(Clone)]
pub struct Shared {
    pub procs: Arc<JobProcs>,
    pub phases: Arc<JobPhases>,
    pub sessions: Arc<SessionStore>,
    pub live: Arc<LiveProgress>,
    pub snapshots: Arc<Snapshots>,
    /// Crash-recovery markers; the backends record the CLI pid on spawn.
    pub pending: Arc<Pending>,
}

/// What [`Jobs::new`] wires.
pub struct Parts {
    pub shared: Shared,
    pub backend: Arc<dyn RunBackend>,
    pub queue: EditQueue,
    pub outbox: Arc<Outbox>,
    pub cards: Arc<Cards>,
    pub download: Arc<dyn Download>,
    pub limits: Limits,
}

struct Chain {
    attempt: u32,
    prompt: &'static str,
    card: Option<MessageRef>,
    timer: Option<AbortHandle>,
}

#[derive(Default)]
struct State {
    locks: HashMap<u64, Arc<tokio::sync::Mutex<()>>>,
    running: HashMap<u64, Vec<String>>,
    names: HashMap<u64, String>,
    // ponytail: a stash whose message never becomes a job stays; evict by age if it grows.
    material: HashMap<u64, (Vec<Attachment>, Vec<Forwarded>)>,
    chains: HashMap<u64, Chain>,
    /// Channel to (nudges left, rounds asked).
    continues: HashMap<u64, (u32, u32)>,
    /// Channel to jobs started so far (lets `!clear` see its `/clear` job start and end).
    started: HashMap<u64, u64>,
    /// Job id to the caller waiting on its `(is_error, result)` (`start_watching`, kanban).
    watchers: HashMap<String, tokio::sync::oneshot::Sender<(bool, String)>>,
    /// Channel to the unreadable gate/preference/goal marker lines of its last reply, posted at
    /// turn end on the fix-markers card (`marker_feedback`, design prompt-injections step 3 B);
    /// `SAENGHARNESS_OUTPUT` pairs carry the thread schema's expected form.
    marker_feedback: HashMap<u64, Vec<(String, String)>>,
}

/// The job consumer and registry.
pub struct Jobs {
    p: Parts,
    state: Mutex<State>,
    /// Self handle for `&self` trait methods that spawn tasks (`clear_reset`).
    me: std::sync::Weak<Jobs>,
    /// The session-limit picker; set once after the commands are built (they own it).
    limit: std::sync::OnceLock<Arc<SessionLimit>>,
    /// Draining for an update (`crate::update`): new jobs park in this queue instead of running.
    drain: Mutex<Option<Arc<crate::update::Queue>>>,
}

/// Removes a job from the running map when its task ends, panics included.
struct Running {
    jobs: Arc<Jobs>,
    channel: u64,
    id: String,
}

impl Drop for Running {
    fn drop(&mut self) {
        let mut state = self.jobs.state();
        state.watchers.remove(&self.id);
        if let Some(ids) = state.running.get_mut(&self.channel) {
            ids.retain(|id| id != &self.id);
            if ids.is_empty() {
                state.running.remove(&self.channel);
            }
        }
    }
}

/// The transcript keeps the owner's part: drop the `<send_file>` prompt line (design
/// send-file-all-backends F2), which `strip_injected_blocks` does not know.
fn without_file_line(prompt: &str) -> String {
    prompt.replace(&format!("\n\n{}", common::send_file::PROMPT_LINE), "")
}

/// Labels the owner's text in a turn prompt that carries injected blocks (design
/// prompt-injections step 1).
pub const TASK_HEADER: &str = "[Task]";
/// Heads the one section holding every injected block, after the owner's text.
pub const HARNESS_CONTEXT_HEADER: &str = "[Harness context: standing rules, not tasks]";

/// Fixed block order under [`HARNESS_CONTEXT_HEADER`] (docs/prompt-injections.md rows); the
/// language anchor (`rules_fold`) stays the last line of the prompt.
const BLOCK_ORDER: [&str; 14] = [
    "memory",
    "goals",
    "multi_item",
    "workspace",
    "workspace_switch",
    "mode_switch",
    "suite_gate",
    "owner_emails",
    "keeper",
    "send_file",
    "output_schema",
    "tree_watch",
    "skill_hint",
    "rules_fold",
];

/// Turn-start injection recorder (docs/prompt-injections.md#turn-start-blocks): collects each
/// named block's text (blank ones skipped), then [`Injected::render`] builds the prompt once:
/// a new thread's folded rules, `[Task]` + the owner's text, one [`HARNESS_CONTEXT_HEADER`]
/// section with the blocks in [`BLOCK_ORDER`]. Only names and sizes, never content, reach the
/// `op=turn.inject` log line.
pub struct Injected {
    owner: String,
    fold: String,
    blocks: Vec<(&'static str, String)>,
}

impl Injected {
    pub fn new(owner: &str) -> Self {
        Self {
            owner: owner.to_owned(),
            fold: String::new(),
            blocks: Vec::new(),
        }
    }

    /// Adds `name`'s block; kept in [`BLOCK_ORDER`] whatever order the job adds them in.
    pub fn add(&mut self, name: &'static str, text: &str) {
        // Stored verbatim: the backend finds each static block by `rfind` (`dedupe_inject`).
        if text.trim().is_empty() {
            return;
        }
        let rank = |n: &str| {
            BLOCK_ORDER
                .iter()
                .position(|o| *o == n)
                .unwrap_or(usize::MAX)
        };
        let at = self
            .blocks
            .iter()
            .position(|(n, _)| rank(n) > rank(name))
            .unwrap_or(self.blocks.len());
        self.blocks.insert(at, (name, text.to_owned()));
    }

    /// A new thread's folded rules (ending in `clear::OWNER_MESSAGE_LABEL`): the one block that
    /// goes before `[Task]`; counted as `rules_fold`.
    pub fn fold(&mut self, rules: &str) {
        self.fold = rules.to_owned();
    }

    /// The turn prompt. `label` false keeps a prompt whose start a backend reads (`!browser`)
    /// first, without `[Task]`. No block: the owner's text as it is.
    pub fn render(&self, label: bool) -> String {
        if self.blocks.is_empty() {
            return format!("{}{}", self.fold, self.owner);
        }
        let blocks: Vec<&str> = self.blocks.iter().map(|(_, t)| t.as_str()).collect();
        let task = if label {
            format!("{TASK_HEADER}\n{}", self.owner)
        } else {
            self.owner.clone()
        };
        format!(
            "{}{task}\n\n{HARNESS_CONTEXT_HEADER}\n\n{}",
            self.fold,
            blocks.join("\n\n")
        )
    }

    /// `(name, chars)` per block in order, the fold merged into `rules_fold`.
    fn entries(&self) -> Vec<(&'static str, usize)> {
        let mut out: Vec<(&'static str, usize)> = Vec::new();
        for (name, text) in &self.blocks {
            let n = text.chars().count();
            match out.last_mut() {
                Some((last, total)) if last == name => *total += n,
                _ => out.push((name, n)),
            }
        }
        let fold = self.fold.chars().count();
        if fold > 0 {
            match out.iter_mut().find(|(n, _)| *n == "rules_fold") {
                Some((_, total)) => *total += fold,
                None => out.push(("rules_fold", fold)),
            }
        }
        out
    }

    pub fn owner_chars(&self) -> usize {
        self.owner.chars().count()
    }

    pub fn total(&self) -> usize {
        self.entries().iter().map(|(_, n)| n).sum()
    }

    pub fn names(&self) -> String {
        self.entries()
            .iter()
            .map(|(name, _)| *name)
            .collect::<Vec<_>>()
            .join(",")
    }

    pub fn sizes(&self) -> String {
        let sizes: Vec<String> = self
            .entries()
            .iter()
            .map(|(name, n)| format!("{name}:{n}"))
            .collect();
        sizes.join(",")
    }
}

/// A turn of the goal loop: its own continuation (`TurnKind::GoalLoop`) or the scheduled retry
/// of a failed one, which the scheduler starts as a `Bot` turn with the exact loop prompt
/// ([`as_loop_retry`] relabels it `GoalLoop` at start).
fn is_loop_turn(job: &Job) -> bool {
    job.kind == TurnKind::GoalLoop || job.prompt == goal::GOAL_LOOP_PROMPT
}

/// Owner 2026-11-24 (gate A): the scheduled retry of a failed loop turn (a `Bot` job carrying the
/// exact loop prompt) runs as a `GoalLoop` turn, so its pending marker gives it the loop turn's
/// policy: the long watchdog cap cut at the loop deadline, the full-suite approval.
pub fn as_loop_retry(mut job: Job) -> Job {
    if job.kind == TurnKind::Bot && job.prompt == goal::GOAL_LOOP_PROMPT {
        tracing::info!(
            op = "goal.retry_kind",
            channel = job.channel.get(),
            "goal: loop retry runs as a GoalLoop turn"
        );
        job.kind = TurnKind::GoalLoop;
    }
    job
}

/// 8 hex chars, unique per process run.
pub fn new_job_id() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        // silent-ok: clock before the unix epoch falls back to 0 nanos, id seed only
        .unwrap_or_default()
        .as_nanos();
    let seed = format!(
        "{nanos}:{}:{}",
        COUNTER.fetch_add(1, Ordering::Relaxed),
        std::process::id()
    );
    sha1_smol::Sha1::from(seed).digest().to_string()[..8].to_owned()
}

/// `0s`, `59s`, `5m`, `7m1s`, `1h0m`, `1h3m4s`.
pub fn format_job_duration(secs: u64) -> String {
    let (h, m, s) = (secs / 3600, secs % 3600 / 60, secs % 60);
    match (h, m, s) {
        (0, 0, s) => format!("{s}s"),
        (0, m, 0) => format!("{m}m"),
        (0, m, s) => format!("{m}m{s}s"),
        (h, m, 0) => format!("{h}h{m}m"),
        (h, m, s) => format!("{h}h{m}m{s}s"),
    }
}

/// The bot phase while the backend runs (the `🤖 System:` status line).
pub const WAITING_PHASE: &str = "Waiting for backend";

/// The model's display label per backend: claude `Opus 5.5`, agy its label, else unchanged.
/// The job id with `backend`'s badge pick on `channel_id`: the model + account lines the ⏳ card,
/// the summary card and a sub-agent worker card share.
pub fn job_head(
    runner: &dyn RunBackend,
    job_id: &str,
    backend: &str,
    channel_id: u64,
) -> summary::Summary {
    let (model, effort, account) = runner.badge_pick(backend, channel_id);
    summary::Summary {
        job_id: job_id.to_owned(),
        backend: backend.to_owned(),
        model,
        effort,
        account,
        mode: runner.agent_mode(backend, channel_id),
        ..summary::Summary::default()
    }
}

pub fn model_label(backend: &str, model: &str) -> String {
    match backend {
        CLAUDE => crate::claude::profile::claude_model_label(model),
        AGY => crate::agy::profile::model_label(Some(model)),
        crate::model_resolve::GROK => crate::grok::profile::model_label(model),
        crate::model_resolve::CODEX => crate::codex::profile::model_label(model),
        _ => model.to_owned(),
    }
}

/// Whether the streamed narration already showed the answer, so its body is dropped. A turn whose
/// body is the bot's own line (the feedback confirmation) keeps it whatever streamed (ROADMAP §4:
/// with `STREAM_NARRATION` on the raw `<llm_feedback>` block streamed and the line was blanked).
pub fn narration_shows_it(streamed: Option<&str>, result: &str, own_line: bool) -> bool {
    !own_line && streamed.is_some_and(|s| same_text(s, result))
}

/// Equal once whitespace runs are normalized (streamed narration vs the final answer).
pub fn same_text(a: &str, b: &str) -> bool {
    a.split_whitespace().eq(b.split_whitespace())
}

pub(crate) fn parser(backend: &str) -> Option<Parser> {
    match backend {
        CLAUDE => Some(Parser::Claude),
        AGY => Some(Parser::Agy),
        crate::backends::ANVIL => Some(Parser::Harness),
        _ => None,
    }
}

/// The `!work` runner, set once at boot: an owner turn that ends in a merged card thread commits
/// the wrapper docs it wrote (docs/designs/work-wrapper-commit.md addendum).
static WORK: std::sync::OnceLock<Arc<crate::work::Work>> = std::sync::OnceLock::new();

pub fn set_work(work: Arc<crate::work::Work>) {
    // silent-ok: OnceLock::set fails only when already set, first runner wins
    let _ = WORK.set(work);
}

/// Disables a follow-up card's buttons under `note`.
async fn close_card(queue: &EditQueue, card: Option<MessageRef>, attempt: u32, note: &str) {
    if let Some(card) = card {
        let edit = Edit {
            content: Some(card_text(note)),
            components: Some(card_buttons(attempt, true)),
            ..Edit::default()
        };
        queue.flush_edit(card, edit).await;
    }
}

impl Jobs {
    pub fn new(parts: Parts) -> Arc<Self> {
        Arc::new_cyclic(|me| Self {
            p: parts,
            state: Mutex::default(),
            me: me.clone(),
            limit: std::sync::OnceLock::new(),
            drain: Mutex::default(),
        })
    }

    /// Update drain on (docs/update.md): from now on every new job but a watched one (kanban)
    /// is parked in `queue` for the successor.
    pub fn begin_drain(&self, queue: Arc<crate::update::Queue>) {
        *self.drain.lock().unwrap_or_else(PoisonError::into_inner) = Some(queue);
        tracing::info!("job: drain on; new jobs park");
    }

    /// Whether new jobs park now.
    pub fn draining(&self) -> bool {
        self.drain
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_some()
    }

    /// Drain off (swap failed or `.new` gone): the parked jobs start here, oldest first.
    pub fn end_drain(self: &Arc<Self>) -> usize {
        let queue = self
            .drain
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        let Some(queue) = queue else {
            return 0;
        };
        tracing::info!("job: drain off");
        self.replay(&queue)
    }

    /// Starts every job parked in `queue` (successor boot, or drain off); the count.
    pub fn replay(self: &Arc<Self>, queue: &crate::update::Queue) -> usize {
        let parked = match queue.take_all() {
            Ok(parked) => parked,
            Err(error) => {
                tracing::error!(%error, "job: parked jobs unreadable; none replayed");
                return 0;
            }
        };
        let count = parked.len();
        for (job, attempt) in parked {
            tracing::info!(
                channel = job.channel.get(),
                attempt,
                "job: parked job replayed"
            );
            self.start(job, attempt);
        }
        tracing::info!(count, "job: replay done");
        count
    }

    /// While draining: `job` stored for the successor and its thread told; false = run it now
    /// (not draining, or the store failed: a job is never lost).
    fn park(self: &Arc<Self>, job: &Job, attempt: u32) -> bool {
        let queue = self
            .drain
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let Some(queue) = queue else {
            return false;
        };
        let channel = job.channel.get();
        let row = match queue.push(job, attempt) {
            Ok(row) => row,
            Err(error) => {
                tracing::error!(channel, attempt, %error, "job: park failed; running it on this exe");
                return false;
            }
        };
        tracing::info!(
            channel,
            attempt,
            row,
            len = job.prompt.len(),
            "job: parked for the update"
        );
        let jobs = self.clone();
        let ch = job.channel;
        tokio::spawn(async move {
            let message = Message {
                content: crate::update::parked_notice(),
                components: crate::update::components(row),
                ..Message::default()
            };
            if let Err(error) = jobs.p.queue.out().send(ch, &message).await {
                tracing::warn!(channel = ch.get(), %error, "job: parked notice not sent");
            }
        });
        true
    }

    /// The parked notice's ❌ (owner 2026-11-18): queue row `row` leaves the queue and never
    /// runs; the dropped job (its `message` gets the ❌ reaction), `None` = no such row.
    pub fn drop_parked(&self, row: i64) -> Option<Job> {
        let queue = self
            .drain
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let Some(queue) = queue else {
            tracing::info!(row, reason = "not draining", "job: parked drop skipped");
            return None;
        };
        match queue.take(row) {
            Ok(Some((job, attempt))) => {
                tracing::info!(
                    row,
                    channel = job.channel.get(),
                    attempt,
                    len = job.prompt.len(),
                    "job: parked job dropped"
                );
                Some(job)
            }
            Ok(None) => {
                tracing::info!(row, reason = "no such row", "job: parked drop skipped");
                None
            }
            Err(error) => {
                tracing::error!(row, %error, next = "row stays queued", "job: parked drop failed");
                None
            }
        }
    }

    /// The parked notice's ✅ (owner 2026-11-13): queue row `row` leaves the queue and starts on
    /// this exe now, the drain untouched; false = no such row (already replayed or forced, or
    /// not draining any more: the successor ran it).
    pub fn run_parked(self: &Arc<Self>, row: i64) -> bool {
        let queue = self
            .drain
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let Some(queue) = queue else {
            tracing::info!(row, reason = "not draining", "job: parked run-now skipped");
            return false;
        };
        match queue.take(row) {
            Ok(Some((job, attempt))) => {
                tracing::info!(
                    row,
                    channel = job.channel.get(),
                    attempt,
                    "job: parked job forced on this exe"
                );
                self.start_with(job, attempt, None, false);
                true
            }
            Ok(None) => {
                tracing::info!(row, reason = "no such row", "job: parked run-now skipped");
                false
            }
            Err(error) => {
                tracing::error!(row, %error, "job: parked run-now failed");
                false
            }
        }
    }

    /// Hands every job result to `limit` and offers its picker on a claude session-limit error.
    pub fn set_session_limit(&self, limit: Arc<SessionLimit>) {
        // silent-ok: OnceLock::set fails only when already set, first limit wins
        let _ = self.limit.set(limit);
    }

    pub fn shared(&self) -> &Shared {
        &self.p.shared
    }

    pub fn parts(&self) -> &Parts {
        &self.p
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Drains dispatch's queue, one task per job.
    pub async fn run_loop(self: Arc<Self>, mut rx: UnboundedReceiver<Job>) {
        while let Some(job) = rx.recv().await {
            self.start(job, 0);
        }
    }

    /// Starts `job` (`attempt` = its follow-up round, 0 = not a follow-up); returns its id.
    /// The job counts as running from this call on.
    pub fn start(self: &Arc<Self>, job: Job, attempt: u32) -> String {
        self.start_with(job, attempt, None, true)
    }

    /// [`Jobs::start`] plus a receiver of the job's `(is_error, result)`; it closes without a
    /// value when the job ends before producing a result (skipped, killed, panicked).
    pub fn start_watching(
        self: &Arc<Self>,
        job: Job,
    ) -> (String, tokio::sync::oneshot::Receiver<(bool, String)>) {
        let (tx, rx) = tokio::sync::oneshot::channel();
        (self.start_with(job, 0, Some(tx), true), rx)
    }

    /// `parkable` false = runs even while draining (the ✅ of a parked notice).
    fn start_with(
        self: &Arc<Self>,
        job: Job,
        attempt: u32,
        watcher: Option<tokio::sync::oneshot::Sender<(bool, String)>>,
        parkable: bool,
    ) -> String {
        let id = new_job_id();
        let job = as_loop_retry(job);
        if parkable && watcher.is_none() && self.park(&job, attempt) {
            return id;
        }
        let channel = job.channel.get();
        {
            let mut state = self.state();
            if let Some(watcher) = watcher {
                state.watchers.insert(id.clone(), watcher);
            }
            state.running.entry(channel).or_default().push(id.clone());
            *state.started.entry(channel).or_default() += 1;
        }
        let guard = Running {
            jobs: self.clone(),
            channel,
            id: id.clone(),
        };
        tracing::info!(job = %id, channel, attempt, "job: queued");
        let jobs = self.clone();
        let job_id = id.clone();
        tokio::spawn(async move {
            let _guard = guard;
            jobs.run_job(job, job_id, attempt).await;
        });
        id
    }

    pub fn is_running(&self, channel: u64) -> bool {
        self.state().running.contains_key(&channel)
    }

    /// Channels with a job running now (idle restart, storage cleanup keep set).
    pub fn running_channels(&self) -> Vec<u64> {
        self.state().running.keys().copied().collect()
    }

    /// Jobs started in this process so far, every channel (idle restart: a job that started
    /// and ended between two ticks still counts as activity).
    pub fn started_total(&self) -> u64 {
        self.state().started.values().sum()
    }

    /// Background verify checks running now.
    pub fn bg_checks(&self) -> usize {
        self.p
            .backend
            .post_check()
            .map_or(0, |post| post.checks.jobs().len())
    }

    /// Ends the channel's memory session (`!clear`, thread delete); no feed = nothing.
    pub fn end_memory_session(&self, channel: u64, reason: &str) {
        if let Some(feed) = self.p.backend.feed() {
            feed.end_channel(channel, reason);
        }
    }

    /// The thread's current name (THREAD_CREATE / THREAD_UPDATE): binds the backend and is
    /// renamed after each turn.
    pub fn note_thread_name(&self, channel: u64, name: &str) {
        tracing::info!(channel, name, "thread-name: noted");
        self.state().names.insert(channel, name.to_owned());
    }

    /// A message's uploads and forwards, read into the prompt when its job starts.
    pub fn stash_material(&self, message: u64, own: Vec<Attachment>, forwarded: Vec<Forwarded>) {
        if !own.is_empty() || !forwarded.is_empty() {
            tracing::info!(
                message_id = message,
                count = own.len(),
                forwarded = forwarded.len(),
                "job: material stashed"
            );
            self.state().material.insert(message, (own, forwarded));
        }
    }

    /// The backend a channel runs on: the thread name's label binds it, else the stored one.
    pub fn resolve_backend(&self, channel: u64) -> &'static str {
        let sessions = &self.p.shared.sessions;
        let name = self.state().names.get(&channel).cloned();
        match name.and_then(|name| sessions.bind_from_thread_name(channel, &name)) {
            Some(backend) => {
                tracing::info!(
                    channel,
                    backend,
                    reason = "thread name",
                    "job: backend resolved"
                );
                backend
            }
            None => {
                let backend = sessions.get_backend(channel);
                tracing::info!(channel, backend, reason = "stored", "job: backend resolved");
                backend
            }
        }
    }

    /// One backend call carrying the labelled standing sections
    /// (only rules: skills are not primed), wrapped in the language anchor; none = no call. Its
    /// reply is never shown; a failure is only logged.
    async fn prime_new_thread(&self, cid: u64, backend: &'static str) {
        let runner = self.p.backend.clone();
        let prime = tokio::task::spawn_blocking(move || {
            let text = clear::new_thread_priming_text(
                &runner.prime_sections(backend),
                &runner.reply_language(),
            )?;
            Some(runner.run(backend, &text, cid, ""))
        })
        .await;
        match prime {
            Ok(None) => tracing::info!(
                channel = cid,
                backend,
                outcome = "skipped",
                reason = "no priming sections",
                "job: prime new thread"
            ),
            Ok(Some(result)) if is_error_result(&result) => tracing::warn!(
                channel = cid,
                backend,
                outcome = "error",
                len = result.len(),
                preview = %log_preview(&result),
                reason = "error result; reply ignored",
                "job: prime new thread"
            ),
            Ok(Some(result)) => tracing::info!(
                channel = cid,
                backend,
                outcome = "ok",
                len = result.len(),
                "job: prime new thread"
            ),
            Err(error) => tracing::warn!(
                channel = cid,
                backend,
                outcome = "error",
                %error,
                reason = "priming task failed",
                "job: prime new thread"
            ),
        }
    }

    fn channel_lock(&self, channel: u64) -> Arc<tokio::sync::Mutex<()>> {
        self.state().locks.entry(channel).or_default().clone()
    }

    /// Archived, locked or deleted counts as unavailable; a failed lookup does not.
    async fn available(&self, channel: Id<ChannelMarker>) -> bool {
        match crate::thread_presence::presence(self.p.queue.out(), channel).await {
            Ok(state) => !crate::thread_presence::ended(state),
            Err(error) => {
                tracing::warn!(
                    channel = channel.get(),
                    %error,
                    reason = "lookup failed; counted as available",
                    "job: channel state unknown"
                );
                true
            }
        }
    }

    /// The 🛠 self-repair card after a trip notice; any failure costs only the card (WARN).
    async fn repair_card(&self, ch: Id<ChannelMarker>, id: &str, tripped: &Tripped) {
        let repo = self.p.shared.sessions.load_pending_repo(ch.get());
        let git_status = match repo {
            Some(repo) => tokio::task::spawn_blocking(move || {
                use common::repo_identity::Git;
                common::repo_identity::SystemGit::default().run(&repo, &["status", "--short"])
            })
            .await
            .ok()
            .flatten()
            .unwrap_or_default(),
            None => String::new(),
        };
        let Some(packet) = self_repair::trip_packet(tripped, id, ch.get(), &git_status) else {
            tracing::info!(job = %id, reason = "no card for this trip", "job: self-repair card skipped");
            return;
        };
        if let Err(error) = self
            .p
            .cards
            .with_conn(|conn| self_repair::save(conn, &packet))
        {
            tracing::warn!(job = %id, %error, "job: self-repair card skipped");
            return;
        }
        let message = self_repair::repair_message(&packet);
        match self.p.queue.out().send(ch, &message).await {
            Ok(_) => tracing::info!(
                job = %id,
                packet = %packet.id,
                kind = %packet.kind,
                "job: self-repair card posted"
            ),
            Err(error) => tracing::warn!(job = %id, %error, "job: self-repair card not sent"),
        }
    }

    /// The turn's `send_user_file` uploads, one message per file (caption as content); an
    /// unreadable file or a failed upload is one notice line, the rest still go.
    async fn post_sent_files(
        &self,
        job: &str,
        channel: Id<ChannelMarker>,
        files: Vec<(String, String)>,
    ) {
        for (path, caption) in files {
            let name = std::path::Path::new(&path)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "file".into());
            let max_mb = crate::send_file::config().map_or(0, |c| c.max_mb);
            let tier = if max_mb > 0 {
                None
            } else {
                self.p.queue.out().upload_tier(channel).await
            };
            let cap = crate::send_file::cap_bytes(max_mb, tier);
            let on_disk = tokio::fs::metadata(&path)
                .await
                .map(|m| m.len())
                .unwrap_or(0);
            if on_disk > cap {
                tracing::info!(op = "send_file.upload", job, name = %name, size = on_disk, cap, outcome = "over cap: link", "job: sent file over the cap");
                self.say_over_cap(channel, std::path::Path::new(&path), on_disk, cap)
                    .await;
                continue;
            }
            let bytes = match tokio::fs::read(&path).await {
                Ok(bytes) => bytes,
                Err(error) => {
                    tracing::warn!(job, %error, "job: sent file unreadable");
                    self.say(channel, &sent_file_failed(&name, &error.to_string()))
                        .await;
                    continue;
                }
            };
            let size = bytes.len();
            let message = Message {
                content: caption,
                files: vec![crate::out::File {
                    name: name.clone(),
                    bytes,
                }],
                ..Message::default()
            };
            match self.p.queue.out().send(channel, &message).await {
                Ok(_) => {
                    tracing::info!(op = "send_file.upload", job, name = %name, size, cap, outcome = "posted", "job: sent file posted")
                }
                Err(error) if crate::send_file::is_too_large(&error) => {
                    tracing::info!(op = "send_file.upload", job, name = %name, size, cap, outcome = "discord 413: link", "job: sent file too large for Discord");
                    self.say_over_cap(channel, std::path::Path::new(&path), size as u64, cap)
                        .await;
                }
                Err(error) => {
                    tracing::error!(op = "send_file.upload", job, name = %name, size, cap, %error, "job: sent file not posted");
                    tracing::warn!(job, %error, "job: sent file not posted");
                    self.say(channel, &sent_file_failed(&name, &error.to_string()))
                        .await;
                }
            }
        }
    }

    /// The over-the-cap line (LAN link or local path) of one file.
    async fn say_over_cap(
        &self,
        channel: Id<ChannelMarker>,
        path: &std::path::Path,
        size: u64,
        cap: u64,
    ) {
        let line = crate::send_file::over_cap_line(
            path,
            size,
            cap,
            crate::send_file::config(),
            crate::key_entry::lan_ip(),
        );
        self.say(channel, &line).await;
    }

    /// The owner's bsk install card a `browser_setup install` call asked for (`bsk_setup`);
    /// no install applies here (other OS, no home) = that reason as a line.
    async fn post_bsk_card(
        &self,
        job: &str,
        channel: Id<ChannelMarker>,
        reason: String,
        path: String,
    ) {
        let card =
            tokio::task::spawn_blocking(move || crate::bsk_setup::machine_card(&path, &reason))
                .await
                .unwrap_or_else(|e| Err(format!("card task failed: {e}")));
        match card {
            Ok(card) => match self.p.queue.out().send(channel, &card).await {
                Ok(_) => tracing::info!(job, "job: bsk install card posted"),
                Err(error) => tracing::warn!(job, %error, "job: bsk install card not posted"),
            },
            Err(why) => {
                tracing::info!(job, reason = %why, "job: bsk install not offered");
                self.say(channel, &format!("❌ bsk install: {why}")).await;
            }
        }
    }

    /// The owner's ✅/❌ card for wakeup `task` (owner 2026-11-09); a row already answered or
    /// gone posts nothing.
    async fn post_wakeup_card(
        &self,
        job: &str,
        channel: Id<ChannelMarker>,
        task: i64,
        why: String,
    ) {
        let Some(lounge) = self.p.backend.lounge() else {
            tracing::warn!(
                job,
                task,
                reason = "no lounge store",
                "job: wakeup card not posted"
            );
            return;
        };
        let row = tokio::task::spawn_blocking(move || lounge.task(task)).await;
        let row = match row {
            Ok(Ok(Some(row))) if row.state == crate::lounge::WAKE_ASKED => row,
            Ok(Ok(other)) => {
                tracing::info!(job, task, state = ?other.map(|t| t.state), "job: wakeup card skipped (not waiting)");
                return;
            }
            Ok(Err(error)) => {
                tracing::warn!(job, task, %error, "job: wakeup card not posted");
                return;
            }
            Err(error) => {
                tracing::warn!(job, task, %error, "job: wakeup card not posted");
                return;
            }
        };
        let card = crate::wakeup::card(&row, &why, crate::lounge::now());
        match self.p.queue.out().send(channel, &card).await {
            Ok(message) => tracing::info!(
                job,
                task,
                message_id = message.get(),
                "job: wakeup card posted"
            ),
            Err(error) => tracing::warn!(job, task, %error, "job: wakeup card not posted"),
        }
    }

    /// The thread settings card as the resolvers read it now (design thread-settings D3, P8,
    /// P10). `shown` = a workspace not stored yet (the hold's P8 default, an in-place pick waiting
    /// for the collision confirm); `None` = the stored one ([`crate::thread_settings::workspace`]).
    async fn settings_card(
        &self,
        cid: u64,
        backend: &str,
        started: bool,
        note: Option<crate::thread_settings::Note>,
        shown: Option<crate::thread_settings::Workspace>,
        earlier: crate::thread_settings::Earlier,
    ) -> Message {
        use crate::thread_settings as ts;
        let sessions = &self.p.shared.sessions;
        let card = sessions.is_card(cid);
        let ge = self.p.backend.thread_on_ge_web(cid);
        let workspace = shown
            .filter(|_| !card && !ge)
            .unwrap_or_else(|| ts::resolved_workspace(sessions, cid, ge));
        let collisions_ok = sessions
            .with_db(|c| ts::load(c, cid))
            .is_some_and(|s| s.collisions_ok);
        let branch = self.repo_branch(cid).await;
        let space = ts::Space::new(workspace, earlier, collisions_ok, branch.as_deref());
        let space = if card {
            space.card_locked()
        } else if ge {
            space.locked_by(ts::Lock::GeWeb)
        } else {
            space
        };
        ts::card(
            cid,
            self.p.backend.agent_mode(backend, cid),
            self.p.backend.mode_lock(backend, cid),
            started,
            note,
            &space,
        )
    }

    /// The checked-out branch of the thread's repo; `None` = no repo or git failed (WARN logged).
    async fn repo_branch(&self, cid: u64) -> Option<String> {
        let repo = self.p.shared.sessions.load_pending_repo(cid)?;
        tokio::task::spawn_blocking(move || {
            crate::sloppy_guard::run_git(
                std::path::Path::new(&repo),
                &["rev-parse", "--abbrev-ref", "HEAD"],
            )
            .trim()
            .to_owned()
        })
        .await
        .ok()
        .filter(|b| !b.is_empty())
    }

    /// A settings card press or `!settings` (design D3/D5, P8, P10); the card to show, read from
    /// the resolvers after any write. `None` = not an Anvil thread bound to a repo.
    async fn settings_press(
        &self,
        channel: u64,
        press: Option<crate::thread_settings::Press>,
    ) -> Option<Message> {
        use crate::thread_settings::{self as ts, Note, Press, Workspace};
        let ch = Id::new_checked(channel)?;
        let sessions = self.p.shared.sessions.clone();
        let backend = self.resolve_backend(channel);
        if crate::harness::backend_profile(backend).is_none()
            || sessions
                .load_pending_repo(channel)
                .is_none_or(|r| r.trim().is_empty())
        {
            tracing::info!(
                op = "thread_settings.card",
                channel,
                backend,
                outcome = "refused",
                reason = "not an Anvil thread with a repo",
                "thread settings: no card"
            );
            return None;
        }
        let ge_of = |id| self.p.backend.thread_on_ge_web(id);
        let earlier = ts::earlier(self.p.queue.out(), &sessions, channel, &ge_of).await;
        let ge = ge_of(channel);
        let (mut note, mut shown, mut start) = (None, None, false);
        // P10/D5: never to worktree under an open task; to in-place is never refused (the open
        // task goes to the LLM in the `workspace_switch` line, see `apply_workspace`).
        let switch_refused = |to: Workspace| {
            let current = ts::resolved_workspace(&sessions, channel, ge);
            let refused = to != current
                && to == Workspace::Worktree
                && !crate::orchestrator::phase::is_idle(&sessions.dir(channel));
            if refused {
                tracing::info!(
                    op = "thread_settings.workspace",
                    channel,
                    from = current.as_str(),
                    to = to.as_str(),
                    outcome = "refused",
                    reason = "task phase not idle",
                    "thread settings: workspace switch refused"
                );
            }
            refused
        };
        match press {
            None => {}
            // A card thread (`!work`, kanban) is always Direct and in place: no pick changes it.
            Some(_) if ts::card_refuses(sessions.is_card(channel), press) => {
                tracing::info!(
                    op = "thread_settings.press",
                    channel,
                    press = ?press,
                    outcome = "refused",
                    reason = "card thread",
                    "thread settings: card thread stays direct and in place"
                );
                note = Some(Note::CardThread);
            }
            // ge-direct-format D1-D3: a ge-web thread is Direct and in place the same way.
            Some(_) if ts::card_refuses(ge, press) => {
                tracing::info!(
                    op = "thread_settings.press",
                    channel,
                    press = ?press,
                    outcome = "refused",
                    reason = "ge_web",
                    "thread settings: ge-web thread stays direct and in place"
                );
                note = Some(Note::GeWeb);
            }
            Some(Press::Pick(choice)) => {
                let before = self.p.backend.agent_mode(backend, channel);
                // A held thread never ran a turn: its first turn is no switch.
                let started = sessions
                    .with_db(|c| ts::load(c, channel))
                    .is_none_or(|s| s.started);
                if sessions.with_db(|c| ts::save(c, channel, choice)).is_err() {
                    // silent-ok: `save` logged the ERROR with the channel and cause
                    note = Some(Note::NotSaved);
                } else {
                    let after = self.p.backend.agent_mode(backend, channel);
                    tracing::info!(
                        op = "thread_settings.mode",
                        channel,
                        from = before.label(),
                        to = after.label(),
                        started,
                        "thread settings: mode picked"
                    );
                    // D5: the next turn's `mode_switch` line. Two modes only: a pending flag plus
                    // another change is back where the last turn ran, so the flag goes.
                    if before != after
                        && started
                        && sessions
                            .with_db(|c| ts::take_mode_note(c, channel))
                            .is_none()
                    {
                        // silent-ok: `save_mode_note` logged the ERROR; the mode itself is stored
                        let _ = sessions.with_db(|c| ts::save_mode_note(c, channel, after));
                    }
                }
            }
            Some(Press::Workspace(to)) => {
                let confirmed = sessions
                    .with_db(|c| ts::load(c, channel))
                    .is_some_and(|s| s.collisions_ok);
                if switch_refused(to) {
                    note = Some(Note::Busy);
                } else if to == Workspace::InPlace && !confirmed && !earlier.in_place().is_empty() {
                    // P8: not stored until the owner confirms the collisions.
                    tracing::info!(op = "thread_settings.workspace", channel, in_place = ?earlier.in_place(), outcome = "confirm_needed", "thread settings: in-place waits for the collision confirm");
                    shown = Some(to);
                } else {
                    note = self.apply_workspace(channel, to, false, &earlier).await;
                }
            }
            Some(Press::Confirm) => {
                note = self
                    .apply_workspace(channel, Workspace::InPlace, true, &earlier)
                    .await;
                start = note.is_none() || note == Some(Note::Handed);
            }
            Some(Press::Start) => start = true,
        }
        if start {
            match sessions.with_db(|c| ts::start(c, channel)) {
                Ok(parked) => {
                    let mode = self.p.backend.agent_mode(backend, channel);
                    let workspace = ts::resolved_workspace(&sessions, channel, ge);
                    tracing::info!(
                        op = "thread_settings.start",
                        channel,
                        mode = mode.label(),
                        workspace = workspace.as_str(),
                        requeued = parked.is_some(),
                        "thread settings: started"
                    );
                    if let Some(parked) = parked {
                        match self.me.upgrade() {
                            Some(me) => {
                                me.start(parked.into_job(ch), 0);
                            }
                            None => tracing::error!(
                                op = "thread_settings.start",
                                channel,
                                reason = "job side gone",
                                next = "turn lost",
                                "thread settings: parked turn not started"
                            ),
                        }
                    }
                }
                // silent-ok: `start` logged the ERROR with the channel and cause
                Err(_) => note = Some(Note::NotSaved),
            }
        }
        // The card reads the store (the resolver) after the write.
        let started = sessions
            .with_db(|c| ts::load(c, channel))
            .is_none_or(|s| s.started);
        Some(
            self.settings_card(channel, backend, started, note, shown, earlier)
                .await,
        )
    }

    /// Design workspace-switch D1: a repo thread's binding turn that did not park gets its row
    /// with the P8 default (no row = `worktree` would run although P8 found no other thread). An
    /// existing row is untouched. A bot-kind binding turn (explorer) also posts the settings card.
    async fn ensure_settings_row(&self, job: &Job, id: &str) {
        let card = job.kind == crate::dispatch::TurnKind::Bot && job.new_thread;
        self.ensure_row_for(job.channel, job.backend, id, card)
            .await;
    }

    /// [`Self::ensure_settings_row`] for a thread with no job at hand (`!work`, via
    /// `JobControl::ensure_thread_row`); `card` = also post the settings card.
    async fn ensure_row_for(
        &self,
        ch: Id<ChannelMarker>,
        backend: Option<&'static str>,
        id: &str,
        card: bool,
    ) {
        let cid = ch.get();
        let backend = backend.unwrap_or_else(|| self.resolve_backend(cid));
        let sessions = self.p.shared.sessions.clone();
        if crate::harness::backend_profile(backend).is_none()
            || sessions.is_card(cid)
            || sessions
                .with_db(|c| crate::thread_settings::load(c, cid))
                .is_some()
        {
            return;
        }
        let ge_of = |id| self.p.backend.thread_on_ge_web(id);
        let earlier =
            crate::thread_settings::earlier(self.p.queue.out(), &sessions, cid, &ge_of).await;
        let default =
            crate::thread_settings::default_workspace(self.p.backend.workspace_default(), &earlier);
        let created = sessions
            .with_db(|c| crate::thread_settings::ensure_row(c, cid, default))
            .unwrap_or(false); // silent-ok: `ensure_row` logged the ERROR; the thread keeps the no-row default
        tracing::info!(op = "thread_settings.ensure_row", job = %id, channel = cid, workspace = default.as_str(), earlier = ?earlier.threads.iter().map(|(t, _)| *t).collect::<Vec<_>>(), created, card, "thread settings: row at bind time");
        if created && card {
            let card = self
                .settings_card(cid, backend, true, None, None, earlier)
                .await;
            if let Err(error) = self.p.queue.out().send(ch, &card).await {
                tracing::error!(op = "thread_settings.ensure_row", job = %id, channel = cid, %error, next = "no card; the row stays", "thread settings: card not sent");
            }
        }
    }

    /// Stores workspace `to`; a real switch (design workspace-switch D3) first runs the git side
    /// off the async threads ([`crate::thread_settings::switch_checkout`]). `None` = stored; a
    /// refusal or failure is the card note and nothing is stored. To in-place never refuses (D5):
    /// an open task and every git leftover are stored for the next turn's `workspace_switch` line
    /// (`Note::Handed`).
    async fn apply_workspace(
        &self,
        channel: u64,
        to: crate::thread_settings::Workspace,
        confirmed: bool,
        earlier: &crate::thread_settings::Earlier,
    ) -> Option<crate::thread_settings::Note> {
        use crate::thread_settings::{self as ts, Note, Workspace};
        let sessions = self.p.shared.sessions.clone();
        let row = sessions.with_db(|c| ts::load(c, channel));
        let current = row.as_ref().map(|s| s.workspace).unwrap_or_default(); // silent-ok: no row = worktree, the resolver's default
        let repo = sessions
            .load_pending_repo(channel)
            .map(PathBuf::from)
            .filter(|p| p.is_dir());
        let mut return_branch = None;
        let mut leftovers = Vec::new();
        let mut switched = false;
        if to != current {
            let dir = sessions.dir(channel);
            if to == Workspace::InPlace
                && let Some(task) = crate::orchestrator::phase::state(&dir)
                    .filter(|_| !crate::orchestrator::phase::is_idle(&dir))
            {
                tracing::info!(op = "thread_settings.switch", channel, to = to.as_str(), outcome = "handed_to_llm", reason = "task phase not idle", phase = %task.phase, title = %task.title, "thread settings: open task handed to the LLM");
                leftovers.push(format!(
                    "the task '{}' is still open (phase {}): carry it on in place",
                    task.title, task.phase
                ));
            }
            if let Some(repo) = repo {
                let back = row.and_then(|s| s.return_branch);
                let shared = earlier.in_place();
                let result = tokio::task::spawn_blocking(move || {
                    ts::switch_checkout(&repo, &dir, to, back.as_deref(), &shared)
                })
                .await;
                match result {
                    Ok(Ok(done)) => {
                        return_branch = done.return_branch;
                        leftovers.extend(done.leftovers);
                    }
                    Ok(Err(note)) => return Some(note),
                    Err(error) if to == Workspace::InPlace => {
                        tracing::error!(op = "thread_settings.switch", channel, to = to.as_str(), %error, outcome = "handed_to_llm", next = "workspace stored; the LLM checks the checkout", "thread settings: switch task failed");
                        leftovers.push(format!("the git side of the switch did not run ({error}): check the checkout and any integration worktree yourself"));
                    }
                    Err(error) => {
                        tracing::error!(op = "thread_settings.switch", channel, to = to.as_str(), %error, next = "workspace unchanged", "thread settings: switch task failed");
                        return Some(Note::GitFailed {
                            error: error.to_string(),
                        });
                    }
                }
            }
            switched = true;
        }
        let saved = if switched {
            sessions.with_db(|c| {
                ts::save_switch(
                    c,
                    channel,
                    to,
                    confirmed,
                    return_branch.as_deref(),
                    &leftovers,
                )
            })
        } else {
            sessions.with_db(|c| ts::save_workspace(c, channel, to, confirmed))
        };
        match saved {
            // silent-ok: the save fns logged the ERROR with the channel and cause
            Err(_) => Some(Note::NotSaved),
            Ok(()) if !leftovers.is_empty() => Some(Note::Handed),
            Ok(()) => None,
        }
    }

    /// D4: a new Anvil thread's first owner turn posts the settings card and parks until Start
    /// (the row's `prompt` keeps it across a restart, G-P1). `true` = the job ends here: parked,
    /// or a follow-up while the first turn waits (one "press Start" line, no turn, G-P2). Only
    /// owner turns, `[thread_settings] enabled`, Anvil, a bound repo, not a card thread; a thread
    /// with no row waits only on its binding turn (`job.repo`), so older threads never park.
    async fn settings_hold(&self, job: &Job, id: &str) -> bool {
        let (ch, cid) = (job.channel, job.channel.get());
        if !crate::thread_settings::parks(job.kind) || !self.p.backend.thread_settings_enabled() {
            return false;
        }
        let backend = job.backend.unwrap_or_else(|| self.resolve_backend(cid));
        let sessions = self.p.shared.sessions.clone();
        if crate::harness::backend_profile(backend).is_none()
            || sessions.is_card(cid)
            || sessions
                .load_pending_repo(cid)
                .is_none_or(|r| r.trim().is_empty())
        {
            return false;
        }
        let row = sessions.with_db(|c| crate::thread_settings::load(c, cid));
        match &row {
            Some(s) if s.started => return false,
            Some(s) if s.parked.is_some() => {
                tracing::info!(op = "thread_settings.hold", job = %id, channel = cid, outcome = "refused", reason = "first turn waits for Start", "thread settings: follow-up not run");
                self.say(ch, crate::thread_settings::press_start_text())
                    .await;
                return true;
            }
            Some(_) => {}
            None if job.repo.is_none() => return false,
            None => {}
        }
        // P8: an earlier thread of the same repo makes `worktree` the default.
        let ge_of = |id| self.p.backend.thread_on_ge_web(id);
        let earlier =
            crate::thread_settings::earlier(self.p.queue.out(), &sessions, cid, &ge_of).await;
        let default =
            crate::thread_settings::default_workspace(self.p.backend.workspace_default(), &earlier);
        tracing::info!(
            op = "thread_settings.earlier",
            job = %id,
            channel = cid,
            repo = sessions.load_pending_repo(cid).as_deref().unwrap_or(""),
            threads = ?earlier.threads.iter().map(|(t, _)| *t).collect::<Vec<_>>(),
            failed = earlier.failed,
            default = default.as_str(),
            "thread settings: workspace default"
        );
        let shown = row.is_none().then_some(default);
        let card = self
            .settings_card(cid, backend, false, None, shown, earlier.clone())
            .await;
        let posted = match self.p.queue.out().send(ch, &card).await {
            Ok(message) => message,
            Err(error) => {
                tracing::error!(op = "thread_settings.hold", job = %id, channel = cid, %error, next = "turn runs with the defaults", "thread settings: card not sent");
                return false;
            }
        };
        let parked = crate::thread_settings::Parked::of(job, Some(posted.get()));
        if sessions
            .with_db(|c| crate::thread_settings::hold(c, cid, &parked, default))
            .is_err()
        {
            // silent-ok: `hold` logged the ERROR with the channel and cause; D9: the card says
            // not saved and the turn runs with the defaults.
            let shown = self
                .settings_card(
                    cid,
                    backend,
                    true,
                    Some(crate::thread_settings::Note::NotSaved),
                    None,
                    earlier,
                )
                .await;
            self.p.queue.queue_edit(
                MessageRef {
                    channel: ch,
                    message: posted,
                },
                Edit {
                    embeds: Some(shown.embeds),
                    components: Some(shown.components),
                    delete_button: DeleteButton::Never,
                    ..Edit::default()
                },
            );
            return false;
        }
        tracing::info!(
            op = "thread_settings.hold",
            job = %id,
            channel = cid,
            backend,
            card = posted.get(),
            "thread settings: first turn parked until Start"
        );
        true
    }

    async fn say(&self, channel: Id<ChannelMarker>, text: &str) {
        let message = Message {
            content: text.to_owned(),
            ..Message::default()
        };
        if let Err(error) = self.p.queue.out().send(channel, &message).await {
            tracing::warn!(channel = channel.get(), %error, "job: notice not sent");
        }
    }

    /// The kill-switch flow after a turn ended in a policy violation (docs/orchestrator.md#kill-switch):
    /// one ⛔ notice per turn; a hard stop then queues a `PolicyResume` turn (strike below the
    /// limit) or opens the strike card; a soft turn (recovered in the turn) queues nothing.
    async fn handle_violation(
        self: &Arc<Self>,
        job: &str,
        ch: Id<ChannelMarker>,
        t: crate::orchestrator::TurnViolations,
    ) {
        use crate::orchestrator::{self, Next};
        let cid = ch.get();
        let notice = orchestrator::turn_notice(&t);
        let Some(next) = t.next() else {
            let last = t.last();
            tracing::info!(
                channel = cid,
                job,
                count = t.events.len(),
                last_strike = last.strike,
                of = last.of,
                next = "none",
                "orchestrator: soft blocks recovered"
            );
            self.say(ch, &notice).await;
            return;
        };
        let v = t.last().clone();
        tracing::info!(
            channel = cid,
            job,
            count = t.events.len(),
            strike = v.strike,
            of = v.of,
            layer = v.layer,
            restored = v.restored,
            quarantined = v.quarantined,
            next = next.as_str(),
            "orchestrator: violation seen"
        );
        self.say(ch, &notice).await;
        if next == Next::Resume {
            let prompt = orchestrator::resume_prompt(&v);
            let resumed = self.start(Job::synthetic(ch, prompt, TurnKind::PolicyResume), 0);
            tracing::info!(channel = cid, job, resume_job = %resumed, strike = v.strike, "orchestrator: resume queued");
            return;
        }
        let Some(store) = self.p.backend.gates() else {
            tracing::error!(
                channel = cid,
                job,
                strike = v.strike,
                reason = "no gate store",
                next = "thread stays stopped; the owner's next message resumes it",
                "orchestrator: strike gate not opened"
            );
            return;
        };
        let sessions = self.p.shared.sessions.clone();
        let opened = {
            let (store, v) = (store.clone(), v.clone());
            tokio::task::spawn_blocking(move || {
                let key = gate::repo_key(sessions.load_pending_repo(cid).as_deref());
                orchestrator::open_gate(&store, &key, cid, &v)
            })
            .await
        };
        match opened {
            Ok(Ok(g)) => {
                tracing::info!(channel = cid, job, gate = %g.id, strike = v.strike, kind = orchestrator::GATE_KIND, "orchestrator: strike gate opened");
                crate::gate_card::post_or_notice(self.p.queue.out(), &store, ch, &g).await;
            }
            Ok(Err(error)) => {
                tracing::error!(channel = cid, job, strike = v.strike, %error, next = "thread stays stopped; the owner's next message resumes it", "orchestrator: strike gate not opened");
            }
            Err(error) => {
                tracing::error!(channel = cid, job, strike = v.strike, %error, reason = "blocking task failed", next = "thread stays stopped; the owner's next message resumes it", "orchestrator: strike gate not opened");
            }
        }
    }

    async fn react(&self, target: Option<MessageRef>, emoji: &str, on: bool) {
        if let Some(target) = target
            && let Err(error) = self.p.queue.out().react(target, emoji, on).await
        {
            tracing::warn!(
                channel = target.channel.get(),
                emoji,
                on,
                %error,
                "job: reaction not set"
            );
        }
    }

    /// The prompt the backend receives: the job's own text plus any material read for it. A
    /// feedback ask is the plain ask: no stored row is quoted back (owner 2026-11-27).
    async fn prompt(&self, job: &Job, session: Option<&std::path::Path>) -> String {
        self.prompt_text(job, session).await
    }

    /// The child asks of an orchestrator feedback turn: each recent sub-agent resumed read-only
    /// with [`crate::llm_feedback::ASK_PROMPT`], sequentially; a failed child is a WARN and the
    /// next one still runs. `None` = no child was asked (the orchestrator's own line stands).
    async fn ask_children(
        &self,
        meta: &crate::llm_feedback::Meta,
        since: i64,
        own_new: usize,
    ) -> Option<String> {
        let (cid, backend) = (meta.channel, meta.backend.as_str());
        let dir = self.p.shared.sessions.dir(cid);
        let children = crate::llm_feedback::children_to_ask(&dir, since);
        if children.is_empty() {
            return None;
        }
        tracing::info!(op = "child_asks", job = %meta.job, channel = cid, since, count = children.len(), "llm-feedback: asking sub-agents");
        let mut per_role = vec![(meta.role.clone(), own_new)];
        for child in children {
            let (runner, name, prompt, job_id, kid) = (
                self.p.backend.clone(),
                backend.to_owned(),
                crate::llm_feedback::ASK_PROMPT.to_owned(),
                meta.job.clone(),
                child.clone(),
            );
            let answer = tokio::task::spawn_blocking(move || {
                runner.ask_child(&name, cid, &job_id, &kid, &prompt)
            })
            .await
            .unwrap_or_else(|error| Err(format!("task failed: {error}")));
            let reply = match answer {
                Ok(reply) if !reply.trim().is_empty() && !is_error_result(&reply) => reply,
                Ok(reply) => {
                    tracing::warn!(op = "child_ask", job = %meta.job, channel = cid, child = %child.name, role = %child.role, error = %reply.chars().take(200).collect::<String>(), next = "skip", "llm-feedback: child ask failed");
                    continue;
                }
                Err(error) => {
                    tracing::warn!(op = "child_ask", job = %meta.job, channel = cid, child = %child.name, role = %child.role, %error, next = "skip", "llm-feedback: child ask failed");
                    continue;
                }
            };
            let child_meta = crate::llm_feedback::Meta {
                role: child.role.clone(),
                model: child.model.clone(),
                ..meta.clone()
            };
            if let crate::llm_feedback::Parsed::Malformed(reason) =
                crate::llm_feedback::parse_reply(&reply)
            {
                tracing::warn!(op = "child_ask", job = %meta.job, channel = cid, child = %child.name, role = %child.role, reason, next = "skip", "llm-feedback: child block malformed");
            }
            let (_, new) = crate::llm_feedback::record_new(&self.p.cards, &child_meta, &reply);
            tracing::info!(op = "child_ask", job = %meta.job, channel = cid, child = %child.name, role = %child.role, new, "llm-feedback: child answered");
            match per_role.iter_mut().find(|(role, _)| *role == child.role) {
                Some((_, n)) => *n += new,
                None => per_role.push((child.role.clone(), new)),
            }
        }
        let total = self
            .p
            .cards
            .with_conn(|conn| crate::llm_feedback::count(conn, &meta.repo))
            .unwrap_or_else(|error| {
                tracing::warn!(op = "count", job = %meta.job, %error, "llm-feedback: count failed");
                0
            });
        Some(crate::llm_feedback::combined_confirmation(&per_role, total))
    }

    async fn prompt_text(&self, job: &Job, session: Option<&std::path::Path>) -> String {
        let material = job
            .message
            .and_then(|m| self.state().material.remove(&m.message.get()));
        let Some((own, forwarded)) = material else {
            return job.prompt.trim().to_owned();
        };
        let files = attachments::combined(&own, &forwarded);
        let read = if files.is_empty() {
            String::new()
        } else {
            attachments::read_attachments(&files, session, &*self.p.download).await
        };
        tracing::info!(
            channel = job.channel.get(),
            count = files.len(),
            forwarded = forwarded.len(),
            len = read.len(),
            "job: material read"
        );
        attachments::prompt(&job.prompt, &attachments::forwarded_text(&forwarded), &read)
    }

    async fn run_job(self: Arc<Self>, job: Job, id: String, attempt: u32) {
        let Shared {
            procs,
            phases,
            sessions,
            live,
            snapshots,
            ..
        } = self.p.shared.clone();
        let out = self.p.queue.out();
        let ch = job.channel;
        let cid = ch.get();
        let asked = job.message;
        self.react(asked, PENDING_REACTION, true).await;
        if let Some(repo) = &job.repo {
            tracing::info!(job = %id, channel = cid, path = %repo.display(), "job: repo bound");
            sessions.save_pending_repo(cid, &repo.to_string_lossy());
            // Owner-emails card (design owner-emails D2): once per new author set.
            crate::owner_emails::ask(&sessions, out, ch, &repo.to_string_lossy(), false).await;
        }
        // Thread settings card (design thread-settings D4): a new Anvil thread's first owner
        // turn waits for Start; a follow-up while it waits gets one line, no turn (G-P2).
        if self.settings_hold(&job, &id).await {
            self.react(asked, PENDING_REACTION, false).await;
            return;
        }
        if job.repo.is_some() {
            self.ensure_settings_row(&job, &id).await;
        }
        let session = match sessions.prepare(cid) {
            Ok(dir) => Some(dir),
            Err(error) => {
                tracing::warn!(
                    job = %id,
                    channel = cid,
                    %error,
                    reason = "falls back to the plain session dir",
                    "job: session dir not prepared"
                );
                None
            }
        };
        // The owner's own message starts the thread's strikes over (docs/orchestrator.md#kill-switch).
        if crate::orchestrator::resets_strikes(job.kind)
            && let Some(dir) = &session
        {
            let dir = dir.clone();
            if let Err(error) =
                tokio::task::spawn_blocking(move || crate::orchestrator::reset_strikes(&dir)).await
            {
                tracing::error!(job = %id, channel = cid, %error, reason = "blocking task failed", next = "strikes keep counting", "orchestrator: strike reset lost");
            }
        }
        let prompt = self.prompt(&job, session.as_deref()).await;
        if prompt.is_empty() {
            tracing::info!(
                job = %id,
                channel = cid,
                outcome = "skipped",
                reason = "empty prompt",
                "job: done"
            );
            self.react(asked, PENDING_REACTION, false).await;
            return;
        }
        // Owner 2026-11-11: a job id of ANOTHER repo (or one no record knows) never reaches the
        // backend before the owner's ✅ (`job_hold`): the prompt is kept and replayed by the click.
        let held = {
            let (runner, text) = (self.p.backend.clone(), prompt.clone());
            tokio::task::spawn_blocking(move || runner.held_job(&text, cid))
                .await
                .ok()
                .flatten()
        };
        if let Some(held) = held {
            let (store, text, id2) = (sessions.clone(), prompt.clone(), held.clone());
            let written = tokio::task::spawn_blocking(move || store.hold_job(cid, &id2, &text))
                .await
                .map_err(|error| error.to_string())
                .and_then(|result| result.map_err(|error| error.to_string()));
            if let Err(error) = written {
                tracing::warn!(job = %id, channel = cid, %error, "job-hold: prompt not stored");
            }
            if let Err(error) = crate::job_hold::post(out, ch, cid, &held, &prompt).await {
                tracing::warn!(job = %id, channel = cid, %error, "job-hold: card not sent");
            }
            tracing::info!(
                job = %id,
                channel = cid,
                held = %held,
                outcome = "held",
                "job: done"
            );
            self.react(asked, PENDING_REACTION, false).await;
            return;
        }
        if asked.is_none() && !self.available(ch).await {
            tracing::info!(
                job = %id,
                channel = cid,
                outcome = "skipped",
                reason = "thread closed or gone; continue mode dropped",
                "job: done"
            );
            self.state().continues.remove(&cid);
            return;
        }
        live.cancel_auto_off(ch);
        // In-turn rule hook (claude `hook rule`, harness in-process) judges against this
        // turn's owner text and repo.
        if let Some(dir) = &session {
            let repo = sessions.load_pending_repo(cid);
            // A goal loop turn may run the full suite and builds (owner 2026-11-19): the owner
            // is away and cannot approve R6 mid-loop.
            let allow_suite = job.kind.allows_suite();
            if allow_suite {
                tracing::info!(job = %id, channel = cid, "rule hook: goal loop turn, full suite allowed");
            }
            // A gate-resumed turn: the card's question + answer count as owner text (D2).
            let owner = crate::gate::owner_text(&job.prompt);
            if job.prompt.starts_with(crate::gate::RESUME_HEADER) {
                tracing::info!(job = %id, channel = cid, len = owner.len(), "rule hook: owner text from gate");
            }
            if common::rule_hook::write_context_full(
                dir,
                &owner,
                repo.as_deref(),
                allow_suite,
                &repo
                    .as_deref()
                    .map(|r| self.p.cards.with_conn(|c| crate::owner_emails::load(c, r)))
                    .unwrap_or_default(), // silent-ok: no repo = no owner emails
            )
            .is_none()
            {
                tracing::warn!(job = %id, channel = cid, path = %dir.display(), reason = "hook lets everything run", "rule hook: context not written");
            }
        }
        // Post-turn rule check: snapshot the repo before the run.
        let rule_trailer = self.p.backend.rule_check_trailer();
        let rule_repo = sessions
            .load_pending_repo(cid)
            .map(PathBuf::from)
            .filter(|p| rule_trailer.is_some() && p.is_dir());
        let rule_baseline = match rule_repo.clone() {
            Some(repo) => {
                let owner = self
                    .p
                    .cards
                    .with_conn(|c| crate::owner_emails::load(c, &repo.to_string_lossy()));
                tokio::task::spawn_blocking(move || {
                    let mut base = rule_check::Baseline::capture(&repo);
                    base.owner_emails = owner;
                    base
                })
                .await
                .ok()
            }
            None => None,
        };
        let backend = job.backend.unwrap_or_else(|| self.resolve_backend(cid));
        // Held for the whole turn: a CLI update waits for it, and this waits for a running update.
        let _cli_lease = crate::cli_update::global().lease(backend).await;
        tracing::info!(
            job = %id,
            channel = cid,
            backend,
            attempt,
            new_thread = job.new_thread,
            nudge = asked.is_none(),
            len = prompt.len(),
            preview = %log_preview(&prompt),
            "job: start"
        );
        // The ⏳ card's and the summary card's shared model + account lines.
        let head = job_head(self.p.backend.as_ref(), &id, backend, cid);
        let orchestrated = head.mode == crate::orchestrator::Mode::Orchestrator;
        // The thread's workspace (thread-settings P10, the one resolver the harness env reads too):
        // intake, the multi-item block and the per-turn line follow it.
        let workspace = crate::thread_settings::resolved_workspace(
            &sessions,
            cid,
            self.p.backend.thread_on_ge_web(cid),
        );
        let in_place = workspace == crate::thread_settings::Workspace::InPlace;
        // The open task before this message may open one: the `mode_switch` line names it.
        let task_before = crate::orchestrator::phase::state(&sessions.dir(cid))
            .filter(|_| !crate::orchestrator::phase::is_idle(&sessions.dir(cid)));
        // The owner's message opens the orchestrator's task (`idle` -> `intake`) before the
        // harness reads `orchestrator/turn.json` into the Notebook (docs/orchestrator.md#phase).
        if orchestrated
            && job.kind == crate::dispatch::TurnKind::Owner
            && let Some(dir) = &session
        {
            let (dir, text) = (dir.clone(), job.prompt.clone());
            let repo = sessions
                .load_pending_repo(cid)
                .map(PathBuf::from)
                .filter(|p| p.is_dir());
            if let Err(error) = tokio::task::spawn_blocking(move || {
                crate::orchestrator::phase::on_owner_turn_at(
                    &dir,
                    &text,
                    repo.as_deref(),
                    workspace,
                )
            })
            .await
            {
                tracing::error!(job = %id, channel = cid, %error, reason = "blocking task failed", next = "phase unchanged", "orchestrator: owner turn not recorded");
            }
        }
        let kill = vec![Component::ActionRow(ActionRow {
            id: None,
            components: vec![kill_button()],
        })];
        let connecting = if live.enabled(ch) {
            Message {
                embeds: vec![crate::live_progress::progress_embed(&head, None, None, &[])],
                components: kill,
                delete_button: DeleteButton::Never,
                ..Message::default()
            }
        } else {
            Message {
                content: format!("⏳ job `{id}` {}", crate::live_progress::working()),
                components: kill,
                delete_button: DeleteButton::Never,
                ..Message::default()
            }
        };
        let card = match out.send(ch, &connecting).await {
            Ok(message) => Some(MessageRef {
                channel: ch,
                message,
            }),
            Err(error) => {
                tracing::warn!(
                    job = %id,
                    channel = cid,
                    %error,
                    reason = "no progress card this job",
                    "job: connecting card not sent"
                );
                None
            }
        };
        let dir = session.unwrap_or_else(|| sessions.dir(cid));
        let (stdout, stderr) = job_io_paths(&dir, &id);
        let marker = Marker {
            job_id: id.clone(),
            channel_id: cid,
            backend: backend.to_owned(),
            prompt: prompt.clone(),
            message_id: asked.map(|m| m.message.get()),
            connecting_message_id: card.map(|c| c.message.get()),
            output_file: stdout.to_string_lossy().into_owned(),
            error_file: stderr.to_string_lossy().into_owned(),
            pid: None,
            cli_image: None,
            started_at: now(),
            kind: job.kind,
        };
        match self.p.shared.pending.write(&marker) {
            Ok(()) => tracing::info!(job = %id, channel = cid, "job: pending marker written"),
            Err(error) => tracing::warn!(
                job = %id,
                channel = cid,
                %error,
                reason = "a restart cannot recover this job",
                "job: pending marker not written"
            ),
        }
        let started = Instant::now();
        let turn_nanos = crate::work::wrapper::now_nanos();
        // The card's Tokens field meter (harness only: the only parser with `type=usage`
        // events): price, thread total and the billed account's 5h/7d, or an OpenCode Go
        // thread's 5h/7d/1m (`card_meter`). Off the reactor: the Go probe blocks up to 5 s.
        let meter = match card.filter(|_| parser(backend) == Some(Parser::Harness)) {
            Some(_) => {
                let runner = self.p.backend.clone();
                tokio::task::spawn_blocking(move || runner.card_meter(backend, cid))
                    .await
                    .unwrap_or_else(|error| {
                        tracing::warn!(job = %id, %error, reason = "card without a meter", "job: card meter task failed");
                        None
                    })
            }
            None => None,
        };
        // A sub agent on the parent's profile heads its card like the job card (owner 2026-11-24).
        let parent_head = crate::live_progress::sub_agents::Head {
            // A child runs a role or base3, never the orchestrator: its card shows no mode.
            summary: summary::Summary {
                mode: crate::orchestrator::Mode::Direct,
                ..head.clone()
            },
            meter: meter.clone(),
        };
        let progress = card.map(|card| {
            let parser = parser(backend);
            let status = {
                let (phases, snapshots, file, id) = (
                    phases.clone(),
                    snapshots.clone(),
                    stdout.clone(),
                    id.clone(),
                );
                move || {
                    let snap = snapshots.get(&id);
                    let mut lines = Vec::new();
                    if let Some(line) = snap.as_ref().and_then(|s| watch::warning_line(s, now())) {
                        lines.push(line);
                    }
                    if let Some(line) = phases.status_line(&id, Some(&file), snap.as_ref()) {
                        lines.push(line);
                    }
                    lines
                }
            };
            let render = job_renderer(head.clone(), parser, Some(stdout.clone()), status, meter);
            let stream = parser.map(|p| StreamReader::new(p, stdout.clone()));
            if job.kind == TurnKind::FeedbackAsk {
                live.hide_feedback(&id);
            }
            tokio::spawn(
                live.clone()
                    .run_loop(card, id.clone(), Some(ch), started, stream, render),
            )
        });
        // One card per sub-agent (docs/progress.md#sub-agent-cards); spawned once this job holds
        // the channel lock: a queued job watching the same agents dir would close the running
        // job's sub agents a second time.
        let sub_cards;
        // Design prompt-injections step 1 (D): every block below is collected, not appended;
        // `injected.render` builds `[Task]` + owner text + one `[Harness context ...]` section.
        let mut injected = Injected::new(&prompt);
        let owner = prompt;
        // Memory suffix (carry-over, context, recall, repo map; `memory_inject`).
        let suffix = {
            let (runner, text, job_id) = (self.p.backend.clone(), owner.clone(), id.clone());
            let new_thread = job.new_thread;
            tokio::task::spawn_blocking(move || {
                runner.memory_suffix(&text, cid, new_thread, &job_id)
            })
            .await
            .unwrap_or_else(|error| {
                tracing::warn!(job = %id, %error, "memory-inject: suffix task failed");
                String::new()
            })
        };
        injected.add("memory", &suffix);
        // Repo goal + open gates + preferences blocks, then their marker contracts, joined by
        // blank lines; only inside a repo.
        // The backend rebuilds the contracts part (`Goals::turn_parts`) and stubs it on a resumed
        // session that already got it unchanged (`claude::run::dedupe_inject`, feedback theme 8).
        if let Some(goals) = self.p.backend.goals() {
            let (gates, prefs) = (self.p.backend.gates(), self.p.backend.preferences());
            let sessions = sessions.clone();
            let block = tokio::task::spawn_blocking(move || {
                let path = sessions.load_pending_repo(cid);
                let key = memory_ui::project_of(path.as_deref());
                goals.turn_blocks(key.as_deref(), cid, gates.as_deref(), prefs.as_deref())
            })
            .await
            .unwrap_or_else(|error| {
                tracing::warn!(job = %id, %error, "goal: inject task failed");
                String::new()
            });
            injected.add("goals", &block);
        }
        // An enumerated multi-item order gets its planning block (owner 2026-11-16; every
        // backend, repo or not): triage, easy and important first, parallel sub-agents per
        // branch, this agent merges. Per turn, since a standing rule was forgotten on long jobs.
        // Detected on the owner's text alone (a recalled list in the memory suffix is no order).
        let with_plan = multi_item::maybe_inject_at(
            &owner,
            self.p.backend.multi_item_plan(),
            orchestrated,
            in_place,
        );
        // silent-ok: no plan block = the owner's text back unchanged, nothing to add
        let plan = with_plan.strip_prefix(owner.as_str()).unwrap_or_default();
        injected.add("multi_item", plan.trim_start());
        // Thread-settings P5/P8: an in-place thread's per-turn workspace line, naming the other
        // in-place threads Discord lists for the same repo.
        if in_place && sessions.load_pending_repo(cid).is_some() {
            let ge_of = |id| self.p.backend.thread_on_ge_web(id);
            let shared = crate::thread_settings::earlier(out, &sessions, cid, &ge_of)
                .await
                .in_place();
            let branch = self.repo_branch(cid).await;
            if let Some(line) =
                crate::thread_settings::prompt_line(workspace, branch.as_deref(), &shared)
            {
                injected.add("workspace", &line);
            }
        }
        // Workspace switch G3/D4: the first turn after a switch says so once (flag cleared here).
        if let Some(repo) = sessions.load_pending_repo(cid)
            && let Some((to, leftovers)) =
                sessions.with_db(|c| crate::thread_settings::take_switch_note(c, cid))
        {
            let task = crate::orchestrator::phase::state(&sessions.dir(cid));
            let work = task
                .as_ref()
                .filter(|t| !t.work_dir.is_empty())
                .map(|t| (t.work_dir.as_str(), t.work_branch.as_str()));
            let branch = self.repo_branch(cid).await;
            let line =
                crate::thread_settings::switch_line(to, &repo, branch.as_deref(), work, &leftovers);
            tracing::info!(op = "thread_settings.switch_note", job = %id, channel = cid, workspace = to.as_str(), leftovers = leftovers.len(), "thread settings: switch line injected");
            injected.add("workspace_switch", &line);
        }
        // Mode switch D5: the first turn after a Mode pick that changed the mode says so once,
        // naming the open orchestrator task (a Direct turn keeps cwd = the repo).
        if let Some(repo) = sessions.load_pending_repo(cid)
            && let Some(to) = sessions.with_db(|c| crate::thread_settings::take_mode_note(c, cid))
        {
            let task = &task_before;
            let line = crate::thread_settings::mode_line(
                to,
                &repo,
                task.as_ref().map(|t| {
                    (
                        t.phase.as_str(),
                        t.work_dir.as_str(),
                        t.work_branch.as_str(),
                    )
                }),
            );
            tracing::info!(op = "thread_settings.mode_note", job = %id, channel = cid, to = to.label(), task = task.is_some(), "thread settings: mode switch line injected");
            injected.add("mode_switch", &line);
        }
        // The suite gate up front (feedback theme 22): one line from the flag the rule hook reads
        // (`allow_suite` above + the owner's own words), so the model does not find the R6 block
        // minutes into its verification step. Repo-bound turns only, like the goal blocks: R6 is
        // about a project's suite. Stripped from the transcript like every block.
        if sessions.load_pending_repo(cid).is_some() {
            // Same owner text the hook judges (`gate::owner_text`), not the raw resume block.
            let allowed = common::rule_hook::suite_allowed(
                &crate::gate::owner_text(&job.prompt),
                job.kind.allows_suite(),
            );
            tracing::info!(job = %id, channel = cid, allowed, "rule hook: suite gate line");
            injected.add("suite_gate", rule_check::suite_gate_line(allowed));
            let emails = sessions
                .load_pending_repo(cid)
                .map(|r| sessions.with_db(|c| crate::owner_emails::load(c, &r)));
            if let Some(line) = emails.as_deref().and_then(crate::owner_emails::prompt_line) {
                injected.add("owner_emails", &line);
            }
        }
        // Keeper hint (design agy-usage K7): every backend, repo-bound or not.
        if let Some(line) = crate::keeper::api::prompt_line(crate::keeper::api::service().is_some())
        {
            injected.add("keeper", line);
        }
        // `<send_file>` hint for every non-harness backend (design send-file-all-backends F2).
        injected.add(
            "send_file",
            crate::send_file::prompt_with_line(String::new(), backend).trim_start(),
        );
        // `SAENGHARNESS_OUTPUT` schema (t3-3): a thread with one gets the structured-output block
        // riding with the turn, like the other injected blocks.
        {
            let sessions = self.p.shared.sessions.clone();
            let schema =
                tokio::task::spawn_blocking(move || output_schema::load_schema(&sessions.dir(cid)))
                    .await
                    .unwrap_or_else(|error| {
                        tracing::warn!(job = %id, %error, "output-schema: schema read task failed");
                        None
                    });
            if let Some(s) = schema {
                injected.add("output_schema", &output_schema::block(&s));
            }
        }
        // Tree watch: repo files changed outside this thread since its last turn (`tree_watch`).
        // The same repo gets the sloppy-guard diff baseline (None: no repo dir).
        let (tree, guard) = {
            let store = sessions.clone();
            tokio::task::spawn_blocking(move || {
                let repo = store.load_pending_repo(cid);
                let tree = store.inject_external_changes(cid, "", repo.as_deref());
                let guard = repo
                    .map(PathBuf::from)
                    .filter(|r| r.is_dir())
                    .map(|r| (sloppy_guard::capture_baseline(&r), r));
                (tree, guard)
            })
            .await
            .unwrap_or_else(|error| {
                tracing::warn!(job = %id, %error, "tree-watch: turn-start task failed");
                (String::new(), None)
            })
        };
        injected.add("tree_watch", tree.trim_start());
        // This turn edits the repo: other threads' post-turn checks there would verify a moving
        // target; this thread's run on.
        if let (Some(post), Some((_, repo))) = (self.p.backend.post_check(), &guard) {
            let cancelled = post.checks.cancel_repo(&repo.to_string_lossy(), Some(ch));
            if !cancelled.is_empty() {
                tracing::info!(job = %id, cancelled = %cancelled.join(", "), "post-turn: checks cancelled, new job in repo");
            }
        }
        // Skill hint (docs/skill-hint.md): an owner turn asking to use/find a skill gets the
        // `[Skill hint]` block right before its text (after any folded new-thread rules).
        // The transcript strips it again (`transcript::INJECTED_PREFIXES`).
        if job.kind == TurnKind::Owner {
            let (runner, text) = (self.p.backend.clone(), job.prompt.clone());
            let hint = tokio::task::spawn_blocking(move || {
                let skills = runner.skill_hint_skills()?;
                crate::skill_hint::for_turn(TurnKind::Owner, &text, &skills, backend)
            })
            .await
            .unwrap_or_else(|error| {
                tracing::warn!(job = %id, %error, "skill-hint: task failed, no hint");
                None
            });
            if let Some(hint) = hint {
                let query: String = common::redact::scrub(&hint.query)
                    .0
                    .chars()
                    .take(80)
                    .collect();
                tracing::info!(job = %id, channel = cid, op = "skill_hint", matched = hint.matched, exact = hint.exact, query = %query, "skill-hint: block added");
                injected.add("skill_hint", &hint.text);
            }
        }
        // A new thread's first turn ends with the language anchor (the prompt's last line); the
        // pending marker above holds the bare prompt; the transcript strips the anchor and the
        // folded rules again (`transcript::strip_injected_blocks`, owner 2026-11-07).
        // A new harness thread gets its rules here, not in a separate prime call (`prime_new_thread`);
        // they are the one block before `[Task]`.
        if job.new_thread {
            let language = self.p.backend.reply_language();
            let rules = if backend == ANVIL {
                let runner = self.p.backend.clone();
                let folded = tokio::task::spawn_blocking(move || {
                    clear::folded_rules_text(&runner.prime_sections(backend))
                })
                .await
                .unwrap_or_else(|error| {
                    tracing::warn!(job = %id, %error, "job: rules fold task failed");
                    None
                });
                tracing::info!(
                    job = %id,
                    backend,
                    folded = folded.is_some(),
                    "job: new-thread rules folded into first turn"
                );
                // silent-ok: None = no rule sections (logged above as folded=false)
                folded.unwrap_or_default()
            } else {
                String::new()
            };
            injected.fold(&rules);
            injected.add("rules_fold", &clear::reply_language_directive(&language));
        }
        // Design prompt-injections step 3 (B): marker feedback (row 13) and the memory review
        // nudge (row 14) are owner-pressed buttons on the turn-end card (`post_turn_end_card`),
        // never prompt text. A turn the review button started stages replace/remove writes.
        let memory = self.p.backend.memory();
        let review_turn = memory.is_some() && MemoryUi::review_turn(&owner);
        // Same count as the old nudge (every `memory_nudge_interval`-th owner message turn).
        let review_due = match &memory {
            Some(ui) => {
                let (ui, owner_turn, sessions) = (ui.clone(), asked.is_some(), sessions.clone());
                tokio::task::spawn_blocking(move || {
                    let project = memory_ui::project_of(sessions.load_pending_repo(cid).as_deref());
                    ui.review_due(
                        cid,
                        owner_turn,
                        backend,
                        &sessions.dir(cid),
                        project.as_deref(),
                    )
                })
                .await
                .unwrap_or_else(|error| {
                    tracing::warn!(op = "memory_nudge.button", job = %id, channel = cid, %error, next = "no review button this turn", "memory: review count task failed");
                    false
                })
            }
            None => false,
        };
        // A `!browser` turn keeps its prefix first: the harness reads it (`harness_turn::browser_turn`).
        let prompt =
            injected.render(!owner.starts_with(crate::dispatch::commands::BROWSER_PROMPT_PREFIX));
        tracing::info!(
            op = "turn.inject",
            job = %id,
            channel = cid,
            blocks = %injected.names(),
            chars = injected.total(),
            owner_chars = injected.owner_chars(),
            sizes = %injected.sizes(),
            "job: turn-start blocks injected"
        );
        let result = {
            let lock = self.channel_lock(cid);
            let _turn = lock.lock().await;
            // ROADMAP §2 P3: a loop turn queued before `!goal stop` / `!goal clear` re-reads the
            // loop once it holds the thread; a loop that is off now runs nothing.
            if is_loop_turn(&job) && !self.goal_loop_on(cid).await {
                tracing::info!(
                    job = %id,
                    channel = cid,
                    outcome = "skipped",
                    reason = "goal loop stopped or cleared while the turn was queued",
                    "job: done"
                );
                if let Some(progress) = progress {
                    progress.abort();
                }
                if let Some(card) = card
                    && let Err(error) = out.delete(card).await
                {
                    tracing::warn!(job = %id, channel = cid, %error, "job: connecting card not deleted");
                }
                if let Err(error) = self.p.shared.pending.delete(&id) {
                    tracing::warn!(job = %id, %error, reason = "a restart may recover it again", "job: pending marker not dropped");
                }
                return;
            }
            sub_cards = {
                use crate::live_progress::sub_agents::{AGENTS_DIR, Heads, Source, SubCards};
                let source = match parser(backend) {
                    Some(Parser::Harness) => Some(Source::Harness(dir.join(AGENTS_DIR))),
                    Some(Parser::Claude) => Some(Source::Claude(stdout.clone())),
                    _ => None,
                };
                let runner = self.p.backend.clone();
                let heads = Heads {
                    parent: parent_head,
                    profile: Arc::new(move |profile, effort| {
                        runner.sub_agent_head(profile, effort, cid)
                    }),
                };
                source.map(|source| {
                    SubCards::spawn(
                        live.clone(),
                        id.clone(),
                        ch,
                        source,
                        std::time::SystemTime::now(),
                        heads,
                    )
                })
            };
            tracing::info!(job = %id, phase = "prepare", "job: phase");
            phases.set_phase(&id, "Preparing prompt");
            if job.new_thread && backend != ANVIL {
                tracing::info!(job = %id, phase = "prime", "job: phase");
                phases.set_phase(
                    &id,
                    "Preparing prompt: new thread setup (default skills + rules)",
                );
                self.prime_new_thread(cid, backend).await;
            }
            tracing::info!(job = %id, phase = "backend", backend, "job: phase");
            crate::feature_usage::hit(&format!("backend:{backend}"));
            // The ⏳ card's model line names the pick; the phase says only what the bot waits on.
            phases.set_phase(&id, WAITING_PHASE);
            let runner = self.p.backend.clone();
            let (job_id, text) = (id.clone(), prompt.clone());
            let ran = Instant::now();
            let result =
                tokio::task::spawn_blocking(move || runner.run(backend, &text, cid, &job_id))
                    .await
                    .unwrap_or_else(|error| {
                        tracing::warn!(job = %id, %error, "job: backend task failed");
                        format!("❌ backend crashed: {error}")
                    });
            let killed = procs.pop_owner_killed(&id);
            let ms = ran.elapsed().as_millis() as u64;
            let outcome = if killed {
                "killed"
            } else if is_error_result(&result) {
                "error"
            } else {
                "ok"
            };
            tracing::info!(
                job = %id,
                channel = cid,
                backend,
                ms,
                outcome,
                len = result.len(),
                preview = %log_preview(&result),
                "job: backend result"
            );
            if killed {
                procs.killed_result(&id, &result)
            } else {
                result
            }
        };
        // A marker written as a tag (`<SAENGHARNESS_GATE>{..}</SAENGHARNESS_GATE>`, job 649cf379)
        // becomes the `SAENGHARNESS_X {json}` line every marker step below reads.
        let mut result = memory::curated::untag_markers(&result);
        // A gate/preference/goal line the stores below will skip (bad JSON, missing key) is
        // queued for the next prompt's feedback block; only stores that are wired strip their
        // marker.
        {
            let bad: Vec<(String, String)> = marker_feedback::unreadable(&result)
                .into_iter()
                .map(|(line, form)| (line, form.to_owned()))
                .filter(|(line, _)| {
                    (line.contains(gate::MARKER) && self.p.backend.gates().is_some())
                        || (line.contains(preference::MARKER)
                            && self.p.backend.preferences().is_some())
                        || (line.contains(goal::GOAL_MARKER) && self.p.backend.goals().is_some())
                })
                .collect();
            if !bad.is_empty() {
                tracing::info!(job = %id, channel = cid, count = bad.len(), lines = ?bad.iter().map(|(l, _)| l.as_str()).collect::<Vec<_>>(), next = "feedback block at the top of the next prompt", "marker-feedback: unreadable marker line");
                self.state().marker_feedback.insert(cid, bad);
            }
        }
        // `SAENGHARNESS_OUTPUT` (t3-3): a thread with an output schema validates the reply's data
        // line; the validated JSON is stored as `last_output.json` and the line stripped, or
        // the exact expected form is queued for the next prompt (marker feedback). Error
        // results pass through untouched. The file work runs off the async thread.
        let mut output_keys: Option<usize> = None;
        if !is_error_result(&result) {
            let (dir, text) = (self.p.shared.sessions.dir(cid), result.clone());
            let step = tokio::task::spawn_blocking(move || output_schema::post_turn(&dir, &text))
                .await
                .unwrap_or_else(|error| {
                    tracing::warn!(job = %id, channel = cid, %error, next = "the reply passes unvalidated", "output-schema: post-turn task failed");
                    output_schema::PostTurn::NoSchema
                });
            match step {
                output_schema::PostTurn::NoSchema => {}
                output_schema::PostTurn::Stored { shown, keys } => {
                    output_keys = Some(keys);
                    result = shown;
                    tracing::info!(job = %id, channel = cid, keys, "output-schema: stored");
                }
                output_schema::PostTurn::WriteFailed { error } => {
                    tracing::warn!(job = %id, channel = cid, %error, "output-schema: last_output not written")
                }
                output_schema::PostTurn::Rejected {
                    problem,
                    got,
                    form,
                    dropped,
                } => {
                    tracing::info!(job = %id, channel = cid, reason = %problem, dropped_last_output = dropped, next = "feedback block at the top of the next prompt", "output-schema: marker rejected");
                    // Appended: a bad gate/preference/goal line of this turn keeps its entry.
                    self.state()
                        .marker_feedback
                        .entry(cid)
                        .or_default()
                        .push((got, form));
                }
            }
        }
        // `SAENGHARNESS_GOAL` lines: applied to the repo goal and stripped, first of the marker
        // steps; error results pass through untouched. The card follows the reply.
        let goals = self.p.backend.goals();
        let (result, goal_event): (String, Option<GoalEvent>) = match &goals {
            Some(store) if result.contains(goal::GOAL_MARKER) && !is_error_result(&result) => {
                let (store, text, sessions) = (store.clone(), result.clone(), sessions.clone());
                tokio::task::spawn_blocking(move || {
                    let repo = memory_ui::project_of(sessions.load_pending_repo(cid).as_deref());
                    store.apply_markers(&text, repo.as_deref(), Some(cid))
                })
                .await
                .unwrap_or_else(|error| {
                    tracing::warn!(job = %id, %error, "goal: marker step failed");
                    (result, None)
                })
            }
            _ => (result, None),
        };
        // A goal fully met: agy threads of the repo start the next task with a fresh session.
        if let Some(event) = &goal_event
            && event.kind == goal::EventKind::Met
            && event.goal.status == goal::Status::Done
        {
            let (backend, repo) = (self.p.backend.clone(), event.goal.repo_key.clone());
            if let Err(error) = tokio::task::spawn_blocking(move || backend.goal_done(&repo)).await
            {
                tracing::error!(job = %id, channel = cid, %error, reason = "blocking task failed", next = "agy sessions kept", "agy: goal-done clear failed");
            }
        }
        // `SAENGHARNESS_GATE` lines: stripped, the first valid one parks the thread. Before the
        // memory markers and on error results too (a stop
        // gate rides an error reply).
        let gates = self.p.backend.gates();
        let (mut result, gate_key, opened) = match &gates {
            Some(store) => {
                let (store, text, sessions) = (store.clone(), result.clone(), sessions.clone());
                tokio::task::spawn_blocking(move || {
                    let key = gate::repo_key(sessions.load_pending_repo(cid).as_deref());
                    let (text, opened) = store.apply_markers(&text, &key, cid);
                    (text, key, opened)
                })
                .await
                .unwrap_or_else(|error| {
                    tracing::warn!(job = %id, %error, "gate: marker step failed");
                    (result, String::new(), None)
                })
            }
            None => (result, String::new(), None),
        };
        // `merge_main` ask: the harness wrote `merge_request.json`; the bot opens the durable merge
        // card itself (no LLM marker needed). A gate the reply opened wins; none is opened twice.
        let opened = match (opened, &gates) {
            (None, Some(store)) if orchestrated => {
                let (store, dir, sessions) = (store.clone(), dir.clone(), sessions.clone());
                tokio::task::spawn_blocking(move || {
                    let key = gate::repo_key(sessions.load_pending_repo(cid).as_deref());
                    crate::orchestrator::phase::open_merge_gate(&store, &key, cid, &dir)
                })
                .await
                .unwrap_or_else(|error| {
                    tracing::error!(job = %id, channel = cid, %error, reason = "blocking task failed", next = "no merge card this turn", "orchestrator: merge card not opened");
                    None
                })
            }
            (opened, _) => opened,
        };
        // A design gate this orchestrator turn opened parks its task in `design`.
        if orchestrated
            && let Some(gate) = &opened
            && crate::orchestrator::phase::is_design_kind(&gate.kind)
        {
            let (dir, question) = (dir.clone(), gate.question.clone());
            if let Err(error) = tokio::task::spawn_blocking(move || {
                crate::orchestrator::phase::on_design_gate(&dir, &question)
            })
            .await
            {
                tracing::error!(job = %id, channel = cid, %error, reason = "blocking task failed", next = "phase unchanged", "orchestrator: design gate not recorded");
            }
        }
        // O.M7d: a `notebook handover` this turn closes the task (`handover` -> `idle`); no
        // handover and no Notebook item drops the empty integration worktree (D-W3).
        if orchestrated {
            let dir = dir.clone();
            let checkout = sessions.load_pending_repo(cid).filter(|_| in_place);
            match tokio::task::spawn_blocking(move || {
                let h = crate::orchestrator::phase::on_turn_end(&dir)?;
                // P9: in place, the notice names the checkout, its branch and committed yes/no.
                Some(match checkout {
                    Some(repo) => Some(crate::orchestrator::phase::in_place_notice(
                        std::path::Path::new(&repo),
                    )),
                    None => crate::orchestrator::phase::branch_notice(&h),
                })
            })
            .await
            {
                // D4: work that did not reach main names its branch.
                Ok(Some(notice)) => {
                    if let Some(notice) = notice {
                        result.push_str(&notice);
                    }
                }
                Ok(None) => {}
                Err(error) => {
                    tracing::error!(job = %id, channel = cid, %error, reason = "blocking task failed", next = "task stays open", "orchestrator: handover not recorded");
                }
            }
        }
        // `SAENGHARNESS_MEMORY` lines: applied, stripped, owner notices appended (error results
        // pass through untouched).
        let result = match &memory {
            Some(ui) => {
                let (ui, text, sessions) = (ui.clone(), result.clone(), sessions.clone());
                tokio::task::spawn_blocking(move || {
                    let project = memory_ui::project_of(sessions.load_pending_repo(cid).as_deref());
                    ui.after_turn(&text, cid, project.as_deref(), review_turn)
                })
                .await
                .unwrap_or_else(|error| {
                    tracing::warn!(job = %id, %error, "memory: turn hook failed");
                    result
                })
            }
            None => result,
        };
        // `SAENGHARNESS_OBS` line: stripped from the reply, kept for the memory feed (error
        // results pass through untouched).
        let (result, obs) = if is_error_result(&result) {
            (result, memory::obs::Obs::Missing)
        } else {
            memory::obs::take_obs(&result)
        };
        // `SAENGHARNESS_PREFERENCE` lines: stored, stripped; their cards follow the reply (error
        // results pass through untouched).
        let prefs = self.p.backend.preferences();
        let (result, pref_ids) = match &prefs {
            Some(store) if result.contains(preference::MARKER) && !is_error_result(&result) => {
                let (store, text, sessions) = (store.clone(), result.clone(), sessions.clone());
                let message = asked.map(|m| m.message.get());
                tokio::task::spawn_blocking(move || {
                    let repo = memory_ui::project_of(sessions.load_pending_repo(cid).as_deref());
                    let (clean, stored) = store.apply_markers(&text, repo.as_deref(), cid, message);
                    (clean, stored.into_iter().map(|p| p.id).collect())
                })
                .await
                .unwrap_or_else(|error| {
                    tracing::warn!(job = %id, %error, "preference: turn hook failed");
                    (result, Vec::new())
                })
            }
            _ => (result, Vec::<String>::new()),
        };
        let error = is_error_result(&result);
        if let Some(watcher) = self.state().watchers.remove(&id) {
            // silent-ok: watcher receiver dropped means nobody waits for this result
            let _ = watcher.send((error, result.clone()));
        }
        // The one retry job a session-limit offer waits on binds / re-offers; it may start a job
        // or fetch the thread, so off the runtime.
        if let Some(limit) = self.limit.get().cloned() {
            let job_id = id.clone();
            if let Err(err) =
                tokio::task::spawn_blocking(move || limit.notify_job_result(&job_id, error)).await
            {
                tracing::warn!(job = %id, error = %err, reason = "blocking task failed", "job: session-limit notify lost");
            }
        }
        {
            let store = sessions.clone();
            if let Err(err) = tokio::task::spawn_blocking(move || {
                let repo = store.load_pending_repo(cid);
                store.record_turn_end(cid, repo.as_deref());
            })
            .await
            {
                tracing::warn!(job = %id, channel = cid, error = %err, reason = "blocking task failed", "job: turn end not recorded");
            }
        }
        // Experience + continuity rows wait for the post-turn verdict when a check runs
        // (`post_turn::start` settles them); otherwise they settle unverified here.
        let mut settle: Option<post_turn::Settle> = None;
        let tokens = self.p.backend.take_turn_tokens(&id);
        let feed = self.p.backend.feed().filter(|_| {
            let meta = job.kind.is_meta();
            if meta {
                tracing::info!(
                    job = %id,
                    channel = cid,
                    kind = job.kind.as_str(),
                    reason = "a meta turn is about the harness, not the work",
                    "memory-feed: experience and learning skipped"
                );
            }
            !meta
        });
        if let Some(feed) = feed {
            let store = sessions.clone();
            let pins = self.p.backend.clone();
            let turn_end = tokio::task::spawn_blocking(move || {
                let state = memory::continuity::ThreadState {
                    model: store.get_model(cid),
                    effort: store.get_effort(cid).map(str::to_owned),
                    active_skills: pins.active_skills(cid),
                    backend_session_ids: store.backend_session_ids(cid),
                };
                (store.load_pending_repo(cid), state)
            })
            .await;
            match turn_end {
                Ok((repo, state)) => {
                    let (job_id, ran, text) = (id.clone(), prompt.clone(), result.clone());
                    let new_thread = job.new_thread;
                    let learning = self.p.backend.learning();
                    let out = self.p.queue.out().clone();
                    let handle = tokio::runtime::Handle::current();
                    settle = Some(Box::new(move |verified| {
                        feed.after_turn(&FinishedTurn {
                            job_id: &job_id,
                            channel: cid,
                            backend,
                            prompt: &ran,
                            result: &text,
                            error,
                            repo: repo.as_deref(),
                            new_thread,
                            attempt,
                            verified,
                            state,
                            tokens,
                            obs,
                        });
                        if let Some(learning) = learning {
                            handle.spawn(crate::learning::after_turn(learning, out, cid, error));
                        }
                    }));
                }
                Err(error) => tracing::warn!(job = %id, %error, "memory-feed: turn hook failed"),
            }
        }
        let guard = guard.filter(|_| !error);
        if guard.is_none()
            && let Some(settle) = settle.take()
            && let Err(error) = tokio::task::spawn_blocking(move || settle(None)).await
        {
            tracing::warn!(job = %id, %error, "memory-feed: turn hook failed");
        }
        if error {
            tracing::warn!(
                job = %id,
                channel = cid,
                reason = "error result",
                "transcript: append skipped"
            );
        } else {
            // The owner's text before any block (`[Task]`/`[Harness context]` never stored).
            sessions.append_transcript(cid, backend, &owner, &result);
            tracing::info!(
                job = %id,
                channel = cid,
                len = prompt.len() + result.len(),
                "transcript: appended"
            );
        }
        tracing::info!(job = %id, phase = "deliver", "job: phase");
        phases.set_phase(&id, "Sending result");
        if let Some(progress) = progress {
            progress.abort();
        }
        if let Some(sub_cards) = sub_cards {
            sub_cards.finish().await;
        }
        match self.p.shared.pending.delete(&id) {
            Ok(_) => tracing::info!(job = %id, "job: pending marker dropped"),
            Err(e) => tracing::warn!(
                job = %id,
                error = %e,
                reason = "a restart may recover it again",
                "job: pending marker not dropped"
            ),
        }
        procs.clear_turn_finished(&id);
        live.schedule_auto_off(ch);
        if !self.available(ch).await {
            tracing::info!(
                job = %id,
                channel = cid,
                outcome = "skipped",
                reason = "thread closed or gone; answer not posted",
                "job: done"
            );
            live.drop_narration(&id);
            live.forget(&id);
            // Drop what the delivery path would have taken: left stashed, a reopened thread's
            // next turn would post this turn's ask card / chips.
            let (asks, chips) = (
                self.p.backend.take_asks(cid).len(),
                self.p.backend.take_followups(cid).len()
                    + self.p.backend.take_sent_files(cid).len(),
            );
            let trip = self.p.backend.take_trip(&id).is_some();
            let chips = chips
                + usize::from(self.p.backend.take_bsk_request(cid).is_some())
                + usize::from(self.p.backend.take_wakeup_request(cid).is_some())
                + usize::from(self.p.backend.take_violation(cid).is_some());
            if asks + chips > 0 || trip {
                tracing::info!(job = %id, asks, chips, trip, "job: closed-thread leftovers dropped");
            }
            self.state().continues.remove(&cid);
            phases.clear_phase(&id);
            if let Some(settle) = settle
                && let Err(err) = tokio::task::spawn_blocking(move || settle(None)).await
            {
                tracing::warn!(job = %id, channel = cid, error = %err, reason = "blocking task failed", "job: settle lost");
            }
            return;
        }
        if let Some(card) = card
            && live.enabled(ch)
        {
            let edit = Edit {
                content: Some(String::new()),
                embeds: Some(vec![finishing_embed(&id)]),
                ..Edit::default()
            };
            self.p.queue.flush_edit(card, edit).await;
        }
        let asks = self.p.backend.take_asks(cid);
        // A harness ask_user batch parks the thread as a durable gate when no marker did; the
        // gate notice then replaces the ask card.
        let opened = match (opened, &gates) {
            (None, Some(store)) if !asks.is_empty() => store.from_ask_events(&gate_key, cid, &asks),
            (opened, _) => opened,
        };
        let mut body = result.as_str();
        if !asks.is_empty() {
            // The ask card carries the questions as buttons; the text keeps only the answer.
            body = strip_ask_block(body);
        }
        // A feedback turn (`!feedback`, the post-turn card's button): the model's block is stored
        // per repo and never shown; the answer is one confirmation line (`llm_feedback`). The
        // job's own prompt, never the composed one: the memory suffix, the goal/preference blocks
        // and the language anchor ride the same prompt, so `is_ask` on it never matched and the raw
        // block reached Discord as chat text (owner 2026-11-22, job f2081df6).
        let repo = crate::llm_feedback::repo_key(sessions.load_pending_repo(cid).as_deref());
        // silent-ok: a job without a resolved model is not a failure; the empty text is stored
        let model = head.model.clone().unwrap_or_default();
        let mode = self.p.backend.agent_mode(backend, cid);
        let meta = crate::llm_feedback::Meta {
            job: id.clone(),
            channel: cid,
            repo,
            backend: backend.to_owned(),
            model,
            role: crate::llm_feedback::role_of(backend, mode),
        };
        // The cut-off for the child asks: when the previous ask finished (a mark file, so an ask
        // that stored nothing still moves it).
        let ask_dir = sessions.dir(cid);
        let since = (job.kind == TurnKind::FeedbackAsk
            && mode == crate::orchestrator::Mode::Orchestrator)
            .then(|| crate::llm_feedback::last_ask_mark(&ask_dir));
        let mut own_new = 0;
        let mut feedback =
            crate::llm_feedback::turn_new(&self.p.cards, &meta, job.kind, &result, error).map(
                |(line, new)| {
                    own_new = new;
                    line
                },
            );
        let mut last_reply = result.clone();
        // One repair turn (owner 2026-11-22): a block that did not read is asked again in the same
        // thread with the reason and the exact shape; a second failure keeps the note, never a loop.
        if feedback.is_some()
            && let crate::llm_feedback::Parsed::Malformed(reason) =
                crate::llm_feedback::parse_reply(&result)
        {
            let repair = crate::llm_feedback::repair_prompt(reason);
            let (runner, text, name, job_id) = (
                self.p.backend.clone(),
                repair,
                backend.to_owned(),
                id.clone(),
            );
            let retry = tokio::task::spawn_blocking(move || runner.run(&name, &text, cid, &job_id))
                .await
                .unwrap_or_else(|error| {
                    tracing::warn!(job = %id, %error, "llm-feedback: repair task failed");
                    String::new()
                });
            if retry.trim().is_empty() || is_error_result(&retry) {
                tracing::warn!(
                    job = %id,
                    channel = cid,
                    reason,
                    outcome = "repair turn failed; the note stands",
                    "llm-feedback: repair"
                );
            } else {
                tracing::info!(
                    job = %id,
                    channel = cid,
                    reason,
                    len = retry.len(),
                    "llm-feedback: repair turn"
                );
                let (line, new) = crate::llm_feedback::record_new(&self.p.cards, &meta, &retry);
                own_new = new;
                feedback = Some(line);
                last_reply = retry;
            }
        }
        // A block still unreadable after the repair keeps its note beside the child counts.
        let own_note = feedback.clone().filter(|_| {
            matches!(
                crate::llm_feedback::parse_reply(&last_reply),
                crate::llm_feedback::Parsed::Malformed(_)
            )
        });
        // Orchestrator mode (owner 2026-11-27): the sub-agents that worked since the last ask answer
        // the same ask; their rows carry their own role and the line sums every agent.
        if let (Some(since), Some(_)) = (since, &feedback) {
            if let Some(combined) = self.ask_children(&meta, since, own_new).await {
                feedback = Some(match own_note {
                    Some(note) => format!(
                        "{note}
{combined}"
                    ),
                    None => combined,
                });
            }
            crate::llm_feedback::write_ask_mark(&ask_dir);
        }
        if let Some(line) = &feedback {
            body = line;
        }
        let streamed = match backend {
            CLAUDE => live.streamed_text(&id, STREAM_WAIT).await,
            _ => None,
        };
        // The feedback line is the bot's own text, never what the narration streamed: it always
        // posts (ROADMAP §4: `STREAM_NARRATION` blanked it when the raw block had streamed).
        if narration_shows_it(streamed.as_deref(), &result, feedback.is_some()) {
            tracing::info!(
                job = %id,
                reason = "streamed narration already shows the answer",
                "job: answer body dropped"
            );
            body = "";
        }
        let secs = started.elapsed().as_secs();
        // Claude: the billed account's 5h/weekly use after this turn.
        let runner = self.p.backend.clone();
        let limits = tokio::task::spawn_blocking(move || runner.usage_limits(backend, cid))
            .await
            .unwrap_or_else(|error| {
                tracing::warn!(job = %id, %error, reason = "summary without limits", "job: usage limits task failed");
                None
            });
        let mut summary = summary::summary_embed(&summary::Summary {
            error,
            secs,
            limits,
            stats: self.p.backend.take_turn_stats(&id),
            output_keys,
            ..head
        });
        crate::keeper::ui::add_summary_line(&mut summary, cid);
        let text = body;
        let delivery = send_job_result(&self.p.queue, ch, text, card, None, Some(summary)).await;
        let unsent = delivery.unsent().len();
        self.record_reply_ids(&id, cid, &delivery.ids);
        tracing::info!(
            job = %id,
            channel = cid,
            len = text.len(),
            count = unsent,
            "job: answer delivered"
        );
        if unsent > 0 {
            match self.p.outbox.enqueue(&id, ch, delivery.unsent()) {
                Ok(_) => tracing::warn!(
                    job = %id,
                    count = unsent,
                    reason = "send failed; outbox retries",
                    "job: unsent answer queued"
                ),
                Err(e) => tracing::error!(job = %id, error = %e, "job: unsent answer not queued"),
            }
        }
        live.forget(&id);
        self.post_sent_files(&id, ch, self.p.backend.take_sent_files(cid))
            .await;
        if let Some((reason, bsk_path)) = self.p.backend.take_bsk_request(cid) {
            self.post_bsk_card(&id, ch, reason, bsk_path).await;
        }
        if let Some((task, why)) = self.p.backend.take_wakeup_request(cid) {
            self.post_wakeup_card(&id, ch, task, why).await;
        }
        if let Some(violation) = self.p.backend.take_violation(cid) {
            self.handle_violation(&id, ch, violation).await;
        }
        // After the error answer: the picker card offering another backend. `offer` posts the
        // card with a blocking send, so off the runtime.
        if let Some(limit) = self.limit.get().cloned()
            && backend == CLAUDE
            && error
            && is_session_limit_error(&result)
        {
            let reset_at = crate::quota::parse_reset_time(&result, now());
            // The retry runs through `run_job` again, which adds the blocks anew.
            let ran = owner.clone();
            if let Err(err) = tokio::task::spawn_blocking(move || {
                limit.offer(cid, backend, &ran, reset_at, streamed.as_deref())
            })
            .await
            {
                tracing::warn!(job = %id, channel = cid, error = %err, reason = "blocking task failed", "job: session-limit offer lost");
            }
        }
        if let Some(tripped) = self.p.backend.take_trip(&id) {
            let (name, trip) = (&tripped.backend, &tripped.trip);
            tracing::warn!(job = %id, backend = %name, trip = ?trip, "job: watchdog trip");
            self.say(ch, &watch::trip_notice(name, trip)).await;
            self.repair_card(ch, &id, &tripped).await;
        }
        if let Some(gate) = &opened {
            tracing::info!(job = %id, channel = cid, gate = %gate.id, "gate: card posted");
            match self.p.backend.gates() {
                Some(store) => crate::gate_card::post_or_notice(out, &store, ch, gate).await,
                None => {
                    // No ping: the answer above already pinged (owner 2026-11-02).
                    // silent-ok: Option notice: no notice text means an empty say, nothing to show
                    self.say(ch, &gate::gate_notice(Some(gate)).unwrap_or_default())
                        .await;
                }
            }
        } else if !asks.is_empty() {
            tracing::info!(job = %id, count = asks.len(), "job: ask card");
            if let Err(e) = self.p.cards.send(out, ch, &ask_card(&asks)).await {
                tracing::warn!(job = %id, error = %e, "job: ask card not sent");
            }
        }
        let chips: Vec<Chip> = self
            .p
            .backend
            .take_followups(cid)
            .into_iter()
            .map(|c| Chip {
                label: c.label,
                prompt: c.prompt,
            })
            .collect();
        // `!auto` (owner 2026-11-22): with the loop on for this thread, the chips that name no
        // commit/merge/test work become the next turns, a turn without a readable chip block is
        // asked once with the rule and its example, and the card is posted when the owner is the
        // one to decide. Capped like the goal loop (owner 2026-11-23, ROADMAP §5.1 decision 4):
        // `auto_chip_max_turns` turns / `auto_chip_max_hours` per chain.
        let mode = self.p.cards.with_conn(|conn| auto_chip::chain(conn, cid));
        let limits = self.p.backend.auto_chip_limits();
        // Any open gate on this thread, not only one this turn opened (ROADMAP §3 P2: the goal
        // loop's rule; a gate left from an earlier turn still waits on the owner).
        let gate_open = gates
            .as_ref()
            .is_some_and(|store| store.has_open(&gate_key, cid));
        let mut auto_queued = 0usize;
        // Held message cards: the queued ones go out as one owner turn before `Facts` are read,
        // so `queued_behind` is true and the bot drivers yield (docs/held-message.md).
        self.flush_held(ch, &id, gate_open || !asks.is_empty());
        // ROADMAP §3 P1: a turn already waits in this thread (the owner wrote during this one):
        // that turn ends with its own chips, so this one queues nothing and chains never stack.
        let facts = Facts {
            error,
            asked_user: !asks.is_empty(),
            gate_open,
            queued_behind: self.queued_behind(cid),
            loop_turn: is_loop_turn(&job),
        };
        let busy = mode.is_some() && facts.queued_behind;
        // ROADMAP4 M2: the chain's ledger (chips already queued in it) and this turn's sort:
        // owner-action and conditional-pair chips go to the card, repeats are dropped. M3: the
        // batch prompt names the ledger (`auto_chip::ledger_block`), so it is read in full.
        let ledger: Vec<(String, String)> = match mode {
            Some(_) => self.p.cards.with_conn(|conn| auto_chip::seen(conn, cid)),
            None => Vec::new(),
        };
        let seen: Vec<String> = ledger.iter().map(|(label, _)| label.clone()).collect();
        let auto_split = auto_chip::split(&chips, &seen);
        let auto_step = mode.filter(|_| !error && !facts.held()).map(|chain| {
            auto_chip::over_limit(&chain, limits, goal::now()).map_or_else(
                || auto_chip::decide_with(chain.reminded, &chips, &seen),
                auto_chip::Step::Stop,
            )
        });
        // A turn that brought chips ends the empty streak: the next empty turn is asked again.
        if mode.is_some_and(|c| c.reminded)
            && !chips.is_empty()
            && !error
            && self
                .p
                .cards
                .with_conn(|conn| auto_chip::set_reminded(conn, cid, false))
        {
            tracing::info!(job = %id, channel = cid, "auto-chip: reminder flag cleared");
        }
        // A tick or a new progress value this turn: the goal loop's stall count starts over.
        let goal_moved = goal_event
            .as_ref()
            .is_some_and(|e| matches!(e.kind, goal::EventKind::Met | goal::EventKind::Progress));
        // ROADMAP §5.1: every driver proposes, one wins, only the winner starts a turn.
        let (wants, chain_plan) = self
            .propose(
                cid,
                &facts,
                &result,
                attempt,
                goal_moved,
                auto_step.as_ref(),
            )
            .await;
        let decision = next_turn::arbitrate(&facts, &wants);
        tracing::info!(
            job = %id,
            channel = cid,
            winner = decision.winner.map_or("none", Driver::as_str),
            losers = %next_turn::names(&decision.losers),
            ?facts,
            "next_turn: decided"
        );
        // ROADMAP4 M2: a stop the filter made cards its sort only (repeats left out); a cap or
        // time stop still cards every chip.
        let filter_stop = matches!(
            auto_step,
            Some(auto_chip::Step::Stop(
                auto_chip::Stop::OnlyForbidden
                    | auto_chip::Stop::OwnerOnly
                    | auto_chip::Stop::Repeats
            ))
        );
        if let Some(step) = auto_step {
            match step {
                auto_chip::Step::Queue(_) | auto_chip::Step::Remind
                    if !decision.won(Driver::Auto) =>
                {
                    tracing::info!(
                        job = %id,
                        channel = cid,
                        winner = decision.winner.map_or("none", Driver::as_str),
                        loser = "auto",
                        reason = "other driver",
                        "next_turn: skipped"
                    );
                }
                auto_chip::Step::Queue(prompts) => {
                    auto_queued = prompts.len();
                    auto_chip::log_filtered(&id, cid, &auto_split);
                    let labels: Vec<String> =
                        auto_split.queue.iter().map(|c| c.label.clone()).collect();
                    // `record_seen` WARNs `auto-chip: ledger not written`; the queue goes on.
                    self.p
                        .cards
                        .with_conn(|conn| auto_chip::record_seen(conn, cid, &labels, "queued"));
                    tracing::info!(
                        job = %id,
                        channel = cid,
                        count = auto_queued,
                        "auto-chip: chips queued"
                    );
                    self.count_auto_turn(cid);
                    self.say(ch, &auto_chip::queued(auto_queued)).await;
                    // One turn for the whole set, exactly like the card's multi-select pick
                    // (owner 2026-11-22: the model ranks them and does them in that turn); a
                    // single chip goes out verbatim, as a single pick does. The builder the
                    // goal loop shares (`auto_chip::next_prompt`).
                    let prompt = auto_chip::next_prompt("", &auto_split.queue, &ledger)
                        // silent-ok: `Queue` holds at least one allowed chip, so the builder is Some
                        .unwrap_or_default();
                    self.start(Job::synthetic(ch, prompt, TurnKind::Bot), 0);
                }
                auto_chip::Step::Remind
                    if !self
                        .p
                        .cards
                        .with_conn(|conn| auto_chip::set_reminded(conn, cid, true)) =>
                {
                    // ROADMAP §3 P3: an unstored flag reads `false` next finish, so every empty
                    // turn would remind again: stop instead (`set_reminded` already WARNed).
                    self.p
                        .cards
                        .with_conn(|conn| auto_chip::reset_chain(conn, cid));
                    tracing::error!(
                        job = %id,
                        channel = cid,
                        next = "chain stopped, no reminder turn",
                        "auto-chip: reminder flag not stored"
                    );
                    self.say(ch, &auto_chip::stopped(auto_chip::Stop::Store))
                        .await;
                }
                auto_chip::Step::Remind => {
                    auto_queued = 1;
                    self.count_auto_turn(cid);
                    tracing::info!(job = %id, channel = cid, "auto-chip: reminder sent");
                    self.say(ch, &auto_chip::reminding()).await;
                    self.start(
                        Job::synthetic(ch, auto_chip::REMIND_PROMPT, TurnKind::Bot),
                        0,
                    );
                }
                auto_chip::Step::Stop(why) => {
                    auto_chip::log_filtered(&id, cid, &auto_split);
                    self.p
                        .cards
                        .with_conn(|conn| auto_chip::reset_chain(conn, cid));
                    tracing::info!(
                        job = %id,
                        channel = cid,
                        ?why,
                        chips = chips.len(),
                        "auto-chip: chain stopped"
                    );
                    self.say(ch, &auto_chip::stopped(why)).await;
                }
            }
        } else if mode.is_some() {
            tracing::info!(
                job = %id,
                channel = cid,
                error,
                busy,
                gate_open,
                reason = if busy {
                    "a turn is already queued in the thread"
                } else {
                    "the turn failed or waits on the owner"
                },
                "auto-chip: chain paused"
            );
            // ROADMAP §3 P2: the owner sees why the chain did not go on. A turn already waiting
            // in the thread (`busy`) is the owner's own and ends with its chips: no notice.
            if !busy {
                self.say(ch, &auto_chip::stopped(auto_chip::Stop::Paused))
                    .await;
            }
        }
        // The goal loop's next turn carries the allowed chips too (owner 2026-11-23, ROADMAP §5.1
        // option A: `auto_chip::next_prompt`), so they leave the card the same way.
        let goal_takes_chips = decision.won(Driver::Goal) && !chips.is_empty();
        // ROADMAP §3 P3: a reminder turn means this turn brought no chip, so nothing is dropped
        // (it used to log `follow-up chips dropped count=0 held=0`).
        if (auto_queued > 0 || goal_takes_chips) && !chips.is_empty() {
            // The allowed chips run; the commit/test ones stay the owner's call, on a card
            // (ROADMAP §3 P1: before, the whole card was dropped and those steps were lost).
            // `!auto` cards its own sort (forbidden + owner action + conditional pairs; repeats
            // dropped, ROADMAP4 M2); the goal loop keeps the forbidden ones only.
            let held = if auto_queued > 0 {
                auto_split.card.clone()
            } else {
                auto_chip::held_back(&chips)
            };
            tracing::info!(
                job = %id,
                count = chips.len() - held.len(),
                held = held.len(),
                reason = if auto_queued > 0 {
                    "the auto loop owns the next turns"
                } else {
                    "the goal loop's next turn carries them"
                },
                "job: follow-up chips dropped"
            );
            if !held.is_empty()
                && let Err(e) = self.p.cards.send(out, ch, &followups_card(&held)).await
            {
                tracing::warn!(job = %id, error = %e, held = held.len(), "job: held-back chips not sent");
            }
        } else if (!asks.is_empty() || opened.is_some()) && !chips.is_empty() {
            tracing::info!(
                job = %id,
                count = chips.len(),
                reason = if asks.is_empty() { "gate card wins" } else { "ask card wins" },
                "job: follow-up chips dropped"
            );
        } else if filter_stop {
            let card = &auto_split.card;
            tracing::info!(job = %id, count = card.len(), dropped = chips.len() - card.len(), "job: follow-up chips");
            if !card.is_empty()
                && let Err(e) = self.p.cards.send(out, ch, &followups_card(card)).await
            {
                tracing::warn!(job = %id, error = %e, "job: follow-up chips not sent");
            }
        } else if !chips.is_empty() {
            tracing::info!(job = %id, count = chips.len(), "job: follow-up chips");
            if let Err(e) = self.p.cards.send(out, ch, &followups_card(&chips)).await {
                tracing::warn!(job = %id, error = %e, "job: follow-up chips not sent");
            }
        }
        if let (Some(store), Some(event)) = (&goals, &goal_event) {
            // The card, or the one-line notice when the card cannot be posted.
            if !goal_ui::post_card(store, out, ch, &event.goal.repo_key).await
                && let Some(notice) = goal::goal_notice(Some(event))
            {
                let message = Message {
                    content: notice,
                    ..Message::default()
                };
                if let Err(error) = out.send(ch, &message).await {
                    tracing::error!(job = %id, %error, "goal: card and notice both failed");
                }
            }
        }
        if let Some(store) = &prefs {
            for pref_id in &pref_ids {
                store.post_card(out, ch, pref_id).await;
            }
        }
        self.rename(ch, backend).await;
        self.react(asked, PENDING_REACTION, false).await;
        let mark = if error { ERROR_REACTION } else { DONE_REACTION };
        self.react(asked, mark, true).await;
        if let Some(trailer) = rule_trailer.filter(|_| !error) {
            let trace = self
                .p
                .backend
                .feed()
                .map(|f| memory::experience::trace::trace_path(f.traces_dir(), &id));
            let (out, cards, job_id, reply, owner) = (
                out.clone(),
                self.p.cards.clone(),
                id.clone(),
                result.clone(),
                job.prompt.clone(),
            );
            let allow_suite = job.kind.allows_suite();
            tokio::spawn(async move {
                let checked = tokio::task::spawn_blocking(move || {
                    rule_check::check_turn(&rule_check::Turn {
                        reply: &reply,
                        owner_prompt: &owner,
                        allow_suite,
                        repo: rule_repo.as_deref(),
                        baseline: rule_baseline.as_ref(),
                        trace: trace.as_deref(),
                        trailer: &trailer,
                    })
                })
                .await;
                let findings = match checked {
                    Ok(findings) => findings,
                    Err(error) => {
                        tracing::warn!(job = %job_id, %error, reason = "no notice", "rule check: failed");
                        return;
                    }
                };
                if findings.is_empty() {
                    tracing::info!(job = %job_id, "rule check: clean");
                    return;
                }
                let rules: Vec<&str> = findings.iter().map(|f| f.rule).collect();
                tracing::info!(job = %job_id, rules = %rules.join(", "), "rule check: found");
                if let Some(notice) = rule_check::notice(&job_id, &findings)
                    && let Err(error) = held_notice::post(&out, &cards, ch, &notice).await
                {
                    tracing::warn!(job = %job_id, %error, "rule check: notice not sent");
                }
            });
        }
        self.after_turn(
            ch, &facts, &result, goal_moved, &decision, chain_plan, &chips,
        )
        .await;
        self.post_turn_end_card(&id, ch, is_loop_turn(&job), backend, review_due)
            .await;
        if job.kind == TurnKind::Owner && !error {
            self.post_compact_button(&id, ch, backend).await;
        }
        if job.kind == TurnKind::Owner
            && !error
            && self.shared().sessions.is_card(cid)
            && let Some(work) = WORK.get().cloned()
        {
            tokio::spawn(async move {
                let _busy = common::busy::hold("work-card");
                work.commit_wrapper_after_owner_turn(cid, turn_nanos).await;
            });
        }
        // The job's one owner ping: a lone `<@owner>` after every card and notice above
        // (owner 2026-11-03); none when the thread is gone, none in a card thread (owner
        // 2026-12-10: `!work` and kanban card threads carry no @owner tag).
        if self.shared().sessions.is_card(cid) {
            tracing::info!(job = %id, channel = cid, reason = "card thread", "job: owner ping skipped");
        } else if !delivery.dropped
            && let Err(error) = out.ping(ch).await
        {
            tracing::warn!(job = %id, channel = cid, %error, "job: owner ping not sent");
        }
        // Post-turn check: the sloppy-guard scan of the turn's own added lines, then the verify
        // gate (`SAENGHARNESS_VERIFY=on`); notices fold behind `held_notice`, the verdict settles the
        // experience + continuity rows.
        if let Some((baseline, repo)) = guard {
            let held_now = !asks.is_empty()
                || opened.is_some()
                || followup::owner_must_answer(&result, gate_open);
            let gates = gates.clone();
            let held = Box::new(move || {
                held_now || gates.as_ref().is_some_and(|g| g.has_open(&gate_key, cid))
            });
            let post = self
                .p
                .backend
                .post_check()
                .unwrap_or_else(|| Arc::new(PostTurn::scan_only()));
            let turn = post_turn::Turn {
                job: id.clone(),
                channel: ch,
                repo,
                baseline,
                held,
                // ROADMAP §4 P3: an unattended goal loop turn changes the tree every turn; one
                // card each was spam. The owner's own turns keep it.
                offer_feedback: !is_loop_turn(&job),
            };
            let settle = settle.unwrap_or_else(|| Box::new(|_| {}));
            post_turn::start(post, out.clone(), self.p.cards.clone(), turn, settle);
        }
        phases.clear_phase(&id);
        tracing::info!(
            job = %id,
            channel = cid,
            ms = started.elapsed().as_millis() as u64,
            outcome = if error { "error" } else { "ok" },
            "job: done"
        );
    }

    /// Design prompt-injections step 3 (B): the turn-end notice with the owner-pressed buttons
    /// that replaced two prompt blocks. "Fix markers" (`marker_feedback`) when the reply had an
    /// unreadable gate/preference/goal/output marker or a failed `SAENGHARNESS_MEMORY` write: its
    /// turn text (the feedback block, then the failure note) is stored by the notice's message
    /// id. "Review memory" (`memory_tool`) when the review was due. A goal-loop turn posts none.
    async fn post_turn_end_card(
        &self,
        id: &str,
        ch: Id<ChannelMarker>,
        loop_turn: bool,
        backend: &str,
        review_due: bool,
    ) {
        let cid = ch.get();
        // silent-ok: no entry = no unreadable marker this turn
        let bad = self
            .state()
            .marker_feedback
            .remove(&cid)
            .unwrap_or_default();
        if loop_turn {
            if !bad.is_empty() || review_due {
                tracing::info!(op = "marker_feedback.card", job = %id, channel = cid, outcome = "skipped", reason = "goal loop turn", markers = bad.len(), review_due, "job: turn-end card skipped");
            }
            return;
        }
        let failures = self.p.backend.memory().and_then(|ui| ui.take_failures(cid));
        let mut names = marker_feedback::names(&bad);
        if failures.is_some() {
            names.push("MEMORY".to_owned());
        }
        let prompt = [marker_feedback::block(&bad), failures]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join("\n\n");
        let mut lines = Vec::new();
        let mut buttons = Vec::new();
        if !prompt.is_empty() {
            lines.push(marker_feedback::notice_line(&names));
            buttons.push(marker_feedback::button());
        }
        if review_due {
            lines.push(crate::memory_tool::review_line());
            buttons.push(crate::memory_tool::review_button(
                crate::harness::backend_profile(backend).is_some(),
            ));
        }
        if buttons.is_empty() {
            return;
        }
        let card = Message {
            content: lines.join("\n"),
            components: vec![Component::ActionRow(ActionRow {
                id: None,
                components: buttons,
            })],
            delete_button: DeleteButton::Reply,
            ..Message::default()
        };
        let markers = names.join(",");
        match self.p.queue.out().send(ch, &card).await {
            Ok(message) => {
                if !prompt.is_empty() {
                    if let Err(error) = marker_feedback::store(&self.p.cards, ch, message, &prompt)
                    {
                        tracing::error!(op = "marker_feedback.card", job = %id, channel = cid, message_id = message.get(), %error, next = "the fix button answers nothing", "job: marker feedback not stored");
                    }
                    tracing::info!(op = "marker_feedback.card", job = %id, channel = cid, outcome = "posted", markers = %markers, "job: fix-markers button offered");
                }
                if review_due {
                    tracing::info!(op = "memory_nudge.button", job = %id, channel = cid, backend, outcome = "offered", "job: review-memory button offered");
                }
            }
            Err(error) => {
                tracing::warn!(op = "marker_feedback.card", job = %id, channel = cid, markers = %markers, review_due, %error, next = "buttons not offered; the feedback is dropped", "job: turn-end card not sent");
            }
        }
    }

    /// Manual compact (docs/designs/manual-compact.md): after a done owner turn on anvil / agy whose
    /// session reached the threshold with auto off, one `🗜️ Compact` card (separate from the
    /// feedback card, which only exists after a verified turn).
    async fn post_compact_button(&self, id: &str, ch: Id<ChannelMarker>, backend: &str) {
        let cid = ch.get();
        let run = self.p.backend.clone();
        let name = backend.to_owned();
        let Some(info) = tokio::task::spawn_blocking(move || run.compact_offer_info(&name, cid))
            .await
            .unwrap_or_else(|error| {
                tracing::error!(op = "compact.button", job = %id, channel = cid, %error, next = "no button", "job: compact offer task failed");
                None
            })
        else {
            return;
        };
        let state = crate::compact_offer::load(&info.dir);
        let offer = crate::compact_offer::offer(
            info.auto,
            info.reached,
            info.prefix,
            info.threshold,
            state.armed,
            state.last_offered,
        );
        tracing::info!(op = "compact.button", job = %id, channel = cid, backend, offer, prefix = ?info.prefix, threshold = info.threshold, auto = info.auto, armed = state.armed, last_offered = ?state.last_offered, "job: compact button decision");
        if !offer {
            return;
        }
        match self
            .p
            .queue
            .out()
            .send(ch, &crate::compact_button::card())
            .await
        {
            Ok(_) => crate::compact_button::mark_offered(&info.dir, info.prefix),
            Err(error) => {
                tracing::warn!(op = "compact.button", job = %id, channel = cid, %error, next = "button not offered", "job: compact button not sent");
            }
        }
    }

    /// Thread name after the turn: bound backend, model when it ran this job, session pin.
    async fn rename(&self, ch: Id<ChannelMarker>, ran: &str) {
        let cid = ch.get();
        let Some(name) = self.state().names.get(&cid).cloned() else {
            tracing::info!(
                channel = cid,
                outcome = "skipped",
                reason = "no thread name known",
                "thread-name: sync"
            );
            return;
        };
        let sessions = &self.p.shared.sessions;
        let bound = sessions.get_backend(cid);
        // harness: the profile label the badge shows (one resolver); others: the `!model` override.
        let model = (bound == ran)
            .then(|| match bound {
                crate::backends::ANVIL => self.p.backend.badge_pick(bound, cid).0,
                _ => sessions.get_model(cid),
            })
            .flatten();
        let stored = sessions.backend_session_ids(cid).remove(bound);
        let repo = sessions.load_pending_repo(cid);
        let after = After {
            backend: bound,
            model: model.as_deref(),
            stored_session: stored.as_deref(),
            invalidated: self.p.backend.take_invalidated(cid),
            repo: repo.as_deref(),
        };
        let renamed = thread_naming::sync(&name, &after).rename;
        tracing::info!(
            channel = cid,
            backend = bound,
            renamed = renamed.is_some(),
            "thread-name: sync"
        );
        if let Some(renamed) = renamed {
            self.note_thread_name(cid, &renamed);
        }
        let pin = thread_naming::sync_thread_name(self.p.queue.out(), ch, &name, &after).await;
        if let Some(pin) = pin {
            let file = sessions.dir(cid).join(format!("{bound}_session_id.txt"));
            match std::fs::write(&file, pin) {
                Ok(()) => tracing::info!(
                    channel = cid,
                    backend = bound,
                    path = %file.display(),
                    "thread-name: session pin written"
                ),
                Err(e) => tracing::warn!(
                    channel = cid,
                    path = %file.display(),
                    error = %e,
                    "thread-name: session pin not written"
                ),
            }
        }
    }

    /// `!auto` won the next turn: one more turn on the chain's count (its caps,
    /// `auto_chip::over_limit`).
    fn count_auto_turn(&self, cid: u64) {
        let now = goal::now();
        if !self
            .p
            .cards
            .with_conn(|conn| auto_chip::count_turn(conn, cid, now))
        {
            tracing::warn!(
                channel = cid,
                reason = "the cap may allow one extra turn",
                "auto-chip: chain turn not counted"
            );
        }
    }

    /// What each driver wants after this turn, read-only (ROADMAP §5.1): no store is written
    /// here, so a driver that loses changes nothing and proposes again at the next finish.
    async fn propose(
        &self,
        cid: u64,
        facts: &Facts,
        result: &str,
        attempt: u32,
        goal_moved: bool,
        auto_step: Option<&auto_chip::Step>,
    ) -> (Wants, ChainPlan) {
        let auto = matches!(
            auto_step,
            Some(auto_chip::Step::Queue(_) | auto_chip::Step::Remind)
        );
        let source = followup_source(result, facts.asked_user, facts.gate_open);
        let chain = match resolve_followup_prompt(source) {
            None => ChainPlan::Nothing,
            Some(_) if !self.p.backend.auto_followup() => ChainPlan::Off,
            Some(prompt) => match next_attempt(attempt) {
                Some(next) => ChainPlan::Offer(next, prompt),
                None => ChainPlan::Done,
            },
        };
        let continue_ = !owner_must_answer(result, facts.gate_open)
            && self
                .state()
                .continues
                .get(&cid)
                .is_some_and(|(left, _)| *left > 0);
        let goal = match (self.p.backend.goals(), facts.error) {
            (Some(store), false) => match self.goal_repo_key(cid).await {
                Some(key) => store.get(&key).is_some_and(|g| {
                    // ROADMAP §2: only the thread that owns the loop drives it. An owner turn
                    // adds no stall (ROADMAP §2 P3), so it proposes on the stored count.
                    let stall = store.stall_turns();
                    g.loop_owned_by(cid)
                        && if facts.loop_turn || goal_moved {
                            next_turn::goal_wants_turn(&g, goal_moved, stall)
                        } else {
                            !goal::stalled(&g, stall)
                                && goal::loop_step(&g) == goal::LoopStep::Continue
                        }
                }),
                None => false,
            },
            _ => false,
        };
        let wants = Wants {
            goal,
            auto,
            continue_,
            chain: matches!(chain, ChainPlan::Offer(..)),
        };
        (wants, chain)
    }

    /// The continue mode, the follow-up chain and the goal loop after a finished turn; only the
    /// [`Decision`]'s winner starts a turn.
    #[allow(clippy::too_many_arguments)] // one call site per turn end; a params struct adds nothing
    async fn after_turn(
        self: &Arc<Self>,
        ch: Id<ChannelMarker>,
        facts: &Facts,
        result: &str,
        goal_moved: bool,
        decision: &Decision,
        chain: ChainPlan,
        chips: &[Chip],
    ) {
        let (error, asked_user, gate_open) = (facts.error, facts.asked_user, facts.gate_open);
        let cid = ch.get();
        let continuing = self.state().continues.contains_key(&cid);
        if error {
            tracing::info!(
                channel = cid,
                continuing,
                reason = "error result: no follow-up, continue mode stopped",
                "job: after-turn skipped"
            );
            if continuing {
                self.state().continues.remove(&cid);
                self.say(ch, continue_error()).await;
            }
            // An unattended goal loop survives a failed turn: a scheduled retry.
            self.retry_goal(ch, result).await;
            return;
        }
        // ROADMAP §5.1 D4: another driver's turn replaces a chain armed on an earlier turn, so
        // its timer never fires a second bot prompt.
        if decision.winner.is_some_and(|w| w != Driver::Chain) {
            self.cancel_chain(cid, replaced()).await;
        }
        match chain {
            ChainPlan::Nothing => {}
            ChainPlan::Off => tracing::info!(
                channel = cid,
                reason = "AUTO_FOLLOWUP off",
                "job: follow-up skipped"
            ),
            ChainPlan::Offer(next, prompt) if decision.won(Driver::Chain) => {
                tracing::info!(channel = cid, attempt = next, "job: follow-up offered");
                self.offer_chain(ch, next, prompt).await
            }
            ChainPlan::Offer(next, _) => tracing::info!(
                channel = cid,
                attempt = next,
                winner = decision.winner.map_or("none", Driver::as_str),
                loser = "chain",
                reason = if facts.held() { "held" } else { "other driver" },
                "next_turn: skipped"
            ),
            ChainPlan::Done => {
                tracing::info!(
                    channel = cid,
                    reason = "max attempts reached",
                    "job: follow-up chain done"
                );
                self.say(ch, chain_done()).await
            }
        }
        // An `ask_user` card pauses `!continue` too (ROADMAP §5.1: one pause rule).
        let must_answer = asked_user || owner_must_answer(result, gate_open);
        if continuing {
            if must_answer {
                tracing::info!(
                    channel = cid,
                    gate_open,
                    reason = "reply asks the owner",
                    "job: continue paused"
                );
                self.state().continues.remove(&cid);
                self.say(ch, continue_paused()).await;
            } else {
                self.advance_continue(ch, decision).await;
            }
        }
        // The goal loop: Antigravity's goal stop hook, run after a finished turn. Unattended
        // (owner 2026-11-14): only a real question (an `ask_user` card, an open gate) pauses it,
        // never the reply's wording.
        self.advance_goal(ch, facts, goal_moved, decision, chips)
            .await;
    }

    /// A failed turn while the repo's goal loop runs: count it and schedule the loop prompt as a
    /// one-shot task (durable: a restart keeps it), at a parsed limit reset or on a backoff; at
    /// [`goal::LOOP_ERROR_MAX`] in a row the loop stops. No retry for an owner kill, or when the
    /// session-limit picker owns the thread (its own "continue" re-enters the loop).
    async fn retry_goal(self: &Arc<Self>, ch: Id<ChannelMarker>, result: &str) {
        let cid = ch.get();
        let Some(store) = self.p.backend.goals() else {
            return;
        };
        let Some(key) = self.goal_repo_key(cid).await else {
            return;
        };
        if !store.get(&key).is_some_and(|g| g.loop_on) {
            return;
        }
        if !self.owns_goal_loop(&store, &key, cid, "retry").await {
            return;
        }
        let killed = [
            crate::kill_job::owner_killed_result(),
            crate::kill_job::owner_killed_answered_result(),
        ]
        .iter()
        .any(|p| result.starts_with(p));
        let picker = self
            .limit
            .get()
            .is_some_and(|l| l.offer_state(cid).is_some());
        if killed || picker {
            tracing::info!(
                channel = cid,
                repo = %key,
                reason = if killed { "owner kill" } else { "session-limit picker owns the thread" },
                "goal: loop retry skipped"
            );
            return;
        }
        // Owner 2026-11-24: a turn the watchdog cut at the loop deadline (or any failure past
        // it) ends the loop as `advance_goal` would, not with a retry that runs after it.
        if let Some(goal) = store.get(&key).filter(|g| g.timed_out(goal::now())) {
            if let Err(error) = store.stop_loop(&key) {
                tracing::warn!(op = "goal.loop", channel = cid, repo = %key, %error, "goal: loop not stopped");
            }
            tracing::info!(
                op = "goal.loop",
                channel = cid,
                repo = %key,
                until = goal.loop_until,
                reason = "time limit after a failed turn",
                "goal: loop done"
            );
            self.say(ch, &goal::loop_time_text()).await;
            return;
        }
        let goal = match store.loop_error(&key) {
            Ok(Some(g)) => g,
            Ok(None) => return,
            Err(error) => {
                tracing::warn!(channel = cid, repo = %key, %error, "goal: loop not counted");
                return;
            }
        };
        if goal.loop_errors >= goal::LOOP_ERROR_MAX {
            if let Err(error) = store.stop_loop(&key) {
                tracing::warn!(channel = cid, repo = %key, %error, "goal: loop not stopped");
            }
            tracing::info!(channel = cid, repo = %key, count = goal.loop_errors, reason = "errors in a row", "goal: loop done");
            self.say(ch, &goal::loop_errors_text()).await;
            return;
        }
        let Some(lounge) = self.p.backend.lounge() else {
            tracing::warn!(channel = cid, repo = %key, reason = "no scheduler store; the next owner message re-enters the loop", "goal: loop retry not scheduled");
            return;
        };
        let now = crate::lounge::now();
        let reset_at = crate::quota::parse_reset_time(result, now);
        let delay = goal::retry_delay(goal.loop_errors, reset_at, now);
        match lounge.create_retry(cid as i64, goal::GOAL_LOOP_PROMPT, delay, now) {
            Ok(task) => {
                tracing::info!(
                    channel = cid,
                    repo = %key,
                    task = task.id,
                    delay_s = delay,
                    reset_parsed = reset_at.is_some(),
                    count = goal.loop_errors,
                    "goal: loop retry scheduled"
                );
                let at = crate::claude::session_limit::hhmm(task.next_run_at);
                self.say(ch, &goal::loop_retry_text(goal.loop_errors, &at))
                    .await;
            }
            Err(error) => tracing::error!(
                channel = cid,
                repo = %key,
                %error,
                delay_s = delay,
                reason = "the next owner message re-enters the loop",
                "goal: loop retry not scheduled"
            ),
        }
    }

    /// ROADMAP §2 (one repo goal, many threads): only the thread that owns the loop chains or
    /// retries it; a loop nobody claimed yet (started before the `loop_channel` column) goes to
    /// the first thread that finishes a turn. A store error lets the turn drive (old behaviour).
    async fn owns_goal_loop(
        &self,
        store: &Arc<goal::Goals>,
        key: &str,
        cid: u64,
        step: &'static str,
    ) -> bool {
        let (store, repo) = (store.clone(), key.to_owned());
        let claim = tokio::task::spawn_blocking(move || store.claim_loop(&repo, cid)).await;
        match claim {
            Ok(Ok(true)) => true,
            Ok(Ok(false)) => {
                tracing::info!(
                    channel = cid,
                    repo = key,
                    step,
                    reason = "another thread owns the loop",
                    "goal: loop step skipped"
                );
                false
            }
            Ok(Err(error)) => {
                tracing::error!(channel = cid, repo = key, step, %error, reason = "claim failed, this thread drives", "goal: loop owner not read");
                true
            }
            Err(error) => {
                tracing::error!(channel = cid, repo = key, step, %error, reason = "claim task failed, this thread drives", "goal: loop owner not read");
                true
            }
        }
    }

    /// Boot pass (ROADMAP §2): a loop left ON by a restart mid-turn would sit idle, since only a
    /// finishing turn chains. Run after [`Jobs::recover_pending`], so a marker the recovery
    /// collected is gone. For each goal with the loop on whose owner thread has no job running,
    /// no pending marker, no open gate and no scheduled retry, start the loop turn. Returns how
    /// many loops it restarted.
    pub async fn resume_goal_loops(self: &Arc<Self>) -> usize {
        let Some(store) = self.p.backend.goals() else {
            return 0;
        };
        let lister = store.clone();
        let goals = tokio::task::spawn_blocking(move || {
            lister
                .repo_keys()
                .into_iter()
                .filter_map(|key| lister.get(&key))
                .filter(|g| g.loop_on)
                .collect::<Vec<_>>()
        })
        .await
        .unwrap_or_else(|error| {
            tracing::error!(%error, "goal: boot resume list failed");
            Vec::new()
        });
        let marked: Vec<u64> = self
            .p
            .shared
            .pending
            .load_all()
            .iter()
            .map(|m| m.channel_id)
            .collect();
        let mut started = 0;
        for g in goals {
            let key = g.repo_key.clone();
            // An unclaimed loop (older row): the thread its card sits in, else the one that set it.
            let Some(cid) = g
                .loop_channel
                .or(g.card.map(|c| c.channel_id))
                .or(g.source_channel)
            else {
                tracing::warn!(repo = %key, reason = "loop has no thread", "goal: boot resume skipped");
                continue;
            };
            let skip = if self.is_running(cid) || marked.contains(&cid) {
                Some("a turn is running or pending in the thread")
            } else if goal::loop_step(&g) != goal::LoopStep::Continue {
                Some("the loop has nothing left to chain")
            } else if self.has_loop_retry(cid) {
                Some("a retry is scheduled")
            } else if self
                .p
                .backend
                .gates()
                .is_some_and(|gates| gates.has_open(&key, cid))
            {
                Some("a gate waits for the owner")
            } else {
                None
            };
            if let Some(reason) = skip {
                tracing::info!(channel = cid, repo = %key, reason, "goal: boot resume skipped");
                continue;
            }
            let Some(ch) = Id::<ChannelMarker>::new_checked(cid) else {
                continue;
            };
            if crate::thread_presence::presence(self.p.queue.out(), ch)
                .await
                .is_ok_and(crate::thread_presence::deleted)
            {
                tracing::info!(channel = cid, repo = %key, reason = "channel gone", "goal: boot resume skipped");
                continue;
            }
            let (claimer, repo) = (store.clone(), key.clone());
            let counted = tokio::task::spawn_blocking(move || {
                claimer.set_loop_channel(&repo, cid)?;
                claimer.bump_continuation(&repo)
            })
            .await;
            match counted {
                Ok(Ok(Some(g))) => {
                    tracing::info!(channel = cid, repo = %key, count = g.continuations, cap = g.loop_cap, "goal: boot resume, loop turn started");
                    self.say(ch, &goal::loop_resumed_text()).await;
                    self.start(
                        Job::synthetic(ch, goal::GOAL_LOOP_PROMPT, TurnKind::GoalLoop),
                        0,
                    );
                    started += 1;
                }
                Ok(Ok(None)) => {}
                Ok(Err(error)) => {
                    tracing::error!(channel = cid, repo = %key, %error, reason = "loop stays idle until a turn ends", "goal: boot resume failed")
                }
                Err(error) => {
                    tracing::error!(channel = cid, repo = %key, %error, "goal: boot resume task failed")
                }
            }
        }
        tracing::info!(count = started, "goal: boot resume done");
        started
    }

    /// An armed or asked loop retry waits in `channel`'s scheduler: it re-enters the loop itself.
    fn has_loop_retry(&self, cid: u64) -> bool {
        let Some(lounge) = self.p.backend.lounge() else {
            return false;
        };
        lounge
            .live_wakeups(Some(cid as i64))
            .map(|tasks| tasks.iter().any(|t| t.prompt == goal::GOAL_LOOP_PROMPT))
            .unwrap_or_else(|error| {
                tracing::warn!(channel = cid, %error, "goal: boot resume retry lookup failed");
                false
            })
    }

    /// The repo key of `channel`'s bound repo (the same `project_of` the inject block uses).
    async fn goal_repo_key(&self, cid: u64) -> Option<String> {
        let sessions = self.p.shared.sessions.clone();
        tokio::task::spawn_blocking(move || {
            memory_ui::project_of(sessions.load_pending_repo(cid).as_deref())
                .filter(|k| !k.is_empty())
        })
        .await
        .ok()
        .flatten()
    }

    /// Mirrors Antigravity's `goal_stop_hook`: while the repo goal's loop is on and items are
    /// open, chain the next turn ([`goal::GOAL_LOOP_PROMPT`]). Pauses while the owner must answer
    /// (the gate starts its own turn), stops when the goal is finished or the cap is spent.
    async fn advance_goal(
        self: &Arc<Self>,
        ch: Id<ChannelMarker>,
        facts: &Facts,
        moved: bool,
        decision: &Decision,
        chips: &[Chip],
    ) {
        let (asked_user, gate_open) = (facts.asked_user, facts.gate_open);
        let cid = ch.get();
        let Some(store) = self.p.backend.goals() else {
            return;
        };
        let Some(key) = self.goal_repo_key(cid).await else {
            return;
        };
        let Some(goal) = store.get(&key) else {
            return;
        };
        if !goal.loop_on {
            return;
        }
        if !self.owns_goal_loop(&store, &key, cid, "chain").await {
            return;
        }
        if asked_user || gate_open {
            tracing::info!(
                channel = cid,
                repo = %key,
                asked_user,
                gate_open,
                reason = "the turn asked the owner",
                "goal: loop paused"
            );
            self.say(ch, &goal::loop_paused_text()).await;
            return;
        }
        // Another turn already waits in this thread (the owner's message, a retry): its end
        // re-enters the loop. Checked before `count_turn` (ROADMAP §5.1 D2: a skipped turn no
        // longer counts toward the stall).
        if facts.queued_behind {
            tracing::info!(channel = cid, repo = %key, reason = "a turn is already queued", "goal: loop chain skipped");
            return;
        }
        // Owner 2026-11-19: a loop that ticks nothing and moves no progress for N turns in a row
        // is stuck (thread TH19 looped on an emulator blocker); stop it with a
        // notice instead of spending the cap. A tick or new progress this turn resets it.
        // ROADMAP §2 P3: only the loop's own turn can be stuck; an owner chat turn counts no stall
        // (a tick or new progress it brings still resets the count).
        let goal = if goal.status == goal::Status::Active
            && !goal.complete()
            && (facts.loop_turn || moved)
        {
            match store.count_turn(&key, moved) {
                Ok(Some(g)) => g,
                Ok(None) => goal,
                Err(error) => {
                    tracing::warn!(channel = cid, repo = %key, %error, reason = "stall not counted, chain continues", "goal: loop turn not counted");
                    goal
                }
            }
        } else {
            goal
        };
        if goal::stalled(&goal, store.stall_turns()) {
            if let Err(error) = store.stop_loop(&key) {
                tracing::warn!(channel = cid, repo = %key, %error, "goal: loop not stopped");
            }
            tracing::info!(
                channel = cid,
                repo = %key,
                stall = goal.loop_stall,
                max = store.stall_turns(),
                count = goal.continuations,
                reason = "no progress",
                "goal: loop done"
            );
            crate::goal_ui::post_card(&store, self.p.queue.out(), ch, &key).await;
            self.say(ch, &goal::loop_stall_text(goal.loop_stall)).await;
            return;
        }
        // ROADMAP §2 cost guard: the owner thread's ledger tokens since the loop started reach
        // `SAENGHARNESS_GOAL_TOKEN_CAP` (0 = off; a loop started before `loop_started` has no start).
        if goal::loop_step(&goal) == goal::LoopStep::Continue
            && store.token_cap() > 0
            && goal.loop_started > 0
            && let Some(ledger) = self.p.backend.ledger()
        {
            let since = goal.loop_started;
            let tokens = tokio::task::spawn_blocking(move || {
                goal::loop_tokens(&ledger.rows(since), cid, since)
            })
            .await
            .unwrap_or_else(|error| {
                tracing::warn!(channel = cid, repo = %key, %error, reason = "token cap not checked, chain continues", "goal: loop tokens not read");
                0
            });
            if goal::over_token_cap(tokens, store.token_cap()) {
                if let Err(error) = store.stop_loop(&key) {
                    tracing::warn!(channel = cid, repo = %key, %error, "goal: loop not stopped");
                }
                tracing::info!(
                    op = "goal.loop",
                    channel = cid,
                    repo = %key,
                    count = goal.continuations,
                    tokens,
                    cap = store.token_cap(),
                    since,
                    reason = "token_cap",
                    "goal: loop done"
                );
                crate::goal_ui::post_card(&store, self.p.queue.out(), ch, &key).await;
                self.say(ch, &goal::loop_tokens_text(tokens, store.token_cap()))
                    .await;
                return;
            }
        }
        match goal::loop_step(&goal) {
            // The arbiter's read-only proposal and this write path disagree (the store moved
            // between them): the goal did not win, so it starts nothing.
            goal::LoopStep::Continue if !decision.won(Driver::Goal) => {
                tracing::warn!(
                    channel = cid,
                    repo = %key,
                    winner = decision.winner.map_or("none", Driver::as_str),
                    reason = "goal did not win the arbiter",
                    "goal: loop chain skipped"
                );
            }
            goal::LoopStep::Continue => {
                match store.bump_continuation(&key) {
                    Ok(Some(g)) => tracing::info!(
                        channel = cid,
                        repo = %key,
                        count = g.continuations,
                        cap = g.loop_cap,
                        "goal: loop turn started"
                    ),
                    Ok(None) => return,
                    Err(error) => {
                        tracing::warn!(channel = cid, repo = %key, %error, "goal: loop not counted");
                        return;
                    }
                }
                // The loop is moving again: a retry scheduled after an earlier failed turn would
                // run one turn too many.
                if let Some(lounge) = self.p.backend.lounge() {
                    match lounge.delete_once(cid as i64, goal::GOAL_LOOP_PROMPT) {
                        Ok(0) => {}
                        Ok(count) => {
                            tracing::info!(channel = cid, count, "goal: loop retry dropped")
                        }
                        Err(error) => {
                            tracing::warn!(channel = cid, %error, reason = "the retry may run one extra turn", "goal: loop retry not dropped")
                        }
                    }
                }
                // The goal loop's acceptance evaluation (t3-3): the last turn's validated
                // output rides the prompt verbatim, beside the acceptance items.
                let sessions = self.p.shared.sessions.clone();
                let output = tokio::task::spawn_blocking(move || {
                    output_schema::goal_output_block(&sessions.dir(cid))
                })
                .await
                .unwrap_or_else(|error| {
                    tracing::warn!(channel = cid, %error, "output-schema: last_output read task failed");
                    String::new()
                });
                // The turn's allowed chips ride the loop prompt (owner 2026-11-23, ROADMAP §5.1
                // option A), built by the same `auto_chip::next_prompt` `!auto` uses, with the
                // thread's `!auto` ledger when one exists (ROADMAP4 M3; the goal loop writes none).
                let ledger = self.p.cards.with_conn(|conn| auto_chip::seen(conn, cid));
                let base = auto_chip::next_prompt(goal::GOAL_LOOP_PROMPT, chips, &ledger)
                    .unwrap_or_else(|| goal::GOAL_LOOP_PROMPT.to_owned());
                let prompt = format!("{base}{output}");
                self.start(Job::synthetic(ch, prompt, TurnKind::GoalLoop), 0);
            }
            // The cap ran out: stop the loop and say so. Any other stop while items are open is
            // a goal with nothing to verify yet (no acceptance items): leave the loop on, so the
            // turn that adds them re-enters it.
            goal::LoopStep::Stop if goal.cap_spent() => {
                if let Err(error) = store.stop_loop(&key) {
                    tracing::warn!(channel = cid, repo = %key, %error, "goal: loop not stopped");
                }
                tracing::info!(
                    channel = cid,
                    repo = %key,
                    count = goal.continuations,
                    cap = goal.loop_cap,
                    "goal: loop done"
                );
                self.say(ch, &goal::loop_cap_text(goal.loop_cap)).await;
            }
            goal::LoopStep::Stop if goal.loop_on && goal.timed_out(goal::now()) => {
                if let Err(error) = store.stop_loop(&key) {
                    tracing::warn!(channel = cid, repo = %key, %error, "goal: loop not stopped");
                }
                tracing::info!(
                    channel = cid,
                    repo = %key,
                    until = goal.loop_until,
                    reason = "time limit",
                    "goal: loop done"
                );
                self.say(ch, &goal::loop_time_text()).await;
            }
            goal::LoopStep::Stop => {}
        }
    }

    /// The repo goal of `cid`'s thread has its loop on. No goal store or no repo = `true`
    /// (nothing to re-check, the turn runs as before).
    async fn goal_loop_on(&self, cid: u64) -> bool {
        let Some(store) = self.p.backend.goals() else {
            return true;
        };
        let Some(key) = self.goal_repo_key(cid).await else {
            return true;
        };
        tokio::task::spawn_blocking(move || store.get(&key).is_some_and(|g| g.loop_on))
            .await
            .unwrap_or_else(|error| {
                tracing::warn!(channel = cid, %error, reason = "the turn runs", "goal: loop state task failed");
                true
            })
    }

    /// More than the running turn is registered in `cid` (a queued job waits on the lock).
    /// Turn end of `job_id` in `ch`: its `Queued` held cards go out as one owner turn (press
    /// order; `gate_open` = the not-an-answer note, no gate answer) and are repainted `Sent`; its
    /// other not-sent cards are repainted to the ended row. Store errors log and skip.
    fn flush_held(self: &Arc<Self>, ch: Id<ChannelMarker>, job_id: &str, gate_open: bool) {
        let cards = &self.p.cards;
        let queued = match crate::held_message::take_queued(cards, ch, job_id) {
            Ok(queued) => queued,
            Err(error) => {
                tracing::error!(op = "held_message", channel = ch.get(), job = %job_id, %error, next = "queued cards stay queued until restart", "held: flush failed");
                return;
            }
        };
        if let Some(first) = queued.first() {
            let prompt = crate::held_message::flush_prompt(&queued, gate_open);
            let started = self.start(
                Job {
                    message: first.asked(),
                    ..Job::synthetic(ch, prompt, TurnKind::Owner)
                },
                0,
            );
            tracing::info!(op = "held_message", channel = ch.get(), job = %job_id, started = %started, cards = queued.len(), gate_note = gate_open, "held: flush");
        }
        let all = crate::held_message::list(cards, ch).unwrap_or_else(|error| {
            tracing::error!(op = "held_message", channel = ch.get(), %error, next = "ended cards not repainted", "held: store read failed");
            Vec::new()
        });
        let view = crate::held_message::View::TurnEnded;
        let ended = all
            .iter()
            .filter(|h| h.turn_job == job_id && h.status != crate::held_message::Status::Sent);
        for held in queued.iter().chain(ended) {
            if let Some(target) = crate::held_message::card_ref(held) {
                self.p
                    .queue
                    .queue_edit(target, crate::held_message::edit(held, None, view));
            }
        }
    }

    fn queued_behind(&self, cid: u64) -> bool {
        self.state()
            .running
            .get(&cid)
            .is_some_and(|ids| ids.len() > 1)
    }

    async fn advance_continue(self: &Arc<Self>, ch: Id<ChannelMarker>, decision: &Decision) {
        let cid = ch.get();
        let used_up = {
            let mut state = self.state();
            match state.continues.get_mut(&cid) {
                None => {
                    tracing::info!(channel = cid, reason = "mode off", "job: continue skipped");
                    return;
                }
                Some((0, max)) => {
                    let max = *max;
                    state.continues.remove(&cid);
                    Some(max)
                }
                // Lost to a higher driver: no round is spent (ROADMAP §5.1 D1).
                Some((left, _)) if !decision.won(Driver::Continue) => {
                    tracing::info!(
                        channel = cid,
                        left = *left,
                        winner = decision.winner.map_or("none", Driver::as_str),
                        loser = "continue",
                        reason = "other driver",
                        "next_turn: skipped"
                    );
                    return;
                }
                Some((left, _)) => {
                    *left -= 1;
                    None
                }
            }
        };
        match used_up {
            Some(max) => {
                tracing::info!(
                    channel = cid,
                    count = max,
                    reason = "rounds used up",
                    "job: continue done"
                );
                self.say(
                    ch,
                    &crate::t!(
                        th: format!("⏹ `!continue` หยุดแล้ว — ครบ {max} รอบแล้ว"),
                        en: format!("⏹ `!continue` stopped — all {max} rounds used")
                    ),
                )
                .await;
            }
            None => {
                tracing::info!(channel = cid, "job: continue nudge");
                self.start(Job::synthetic(ch, CONTINUE_NUDGE_PROMPT, TurnKind::Bot), 0);
            }
        }
    }

    async fn offer_chain(
        self: &Arc<Self>,
        ch: Id<ChannelMarker>,
        attempt: u32,
        prompt: &'static str,
    ) {
        let cid = ch.get();
        self.cancel_chain(cid, replaced()).await;
        let delay = followup_delay(attempt);
        let message = Message {
            content: card_text(&card_status(attempt, delay.as_secs_f64())),
            components: card_buttons(attempt, false),
            delete_button: DeleteButton::Never,
            ..Message::default()
        };
        let card = match self.p.queue.out().send(ch, &message).await {
            Ok(message) => Some(MessageRef {
                channel: ch,
                message,
            }),
            Err(error) => {
                tracing::warn!(
                    channel = cid,
                    %error,
                    reason = "the timer still runs the follow-up",
                    "job: follow-up card not sent"
                );
                None
            }
        };
        tracing::info!(
            channel = cid,
            attempt,
            ms = delay.as_millis() as u64,
            "job: follow-up timer started"
        );
        let deadline = Instant::now() + delay;
        let jobs = self.clone();
        let timer = tokio::spawn(async move {
            loop {
                tokio::time::sleep(TICK).await;
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    break;
                }
                if let Some(card) = card {
                    let edit = Edit {
                        content: Some(card_text(&card_status(attempt, left.as_secs_f64()))),
                        ..Edit::default()
                    };
                    jobs.p.queue.queue_edit(card, edit);
                }
            }
            jobs.execute_chain(cid, attempt, false).await;
        });
        self.state().chains.insert(
            cid,
            Chain {
                attempt,
                prompt,
                card,
                timer: Some(timer.abort_handle()),
            },
        );
    }

    fn take_chain(&self, channel: u64, attempt: Option<u32>) -> Option<Chain> {
        let mut state = self.state();
        let matches = state
            .chains
            .get(&channel)
            .is_some_and(|c| attempt.is_none_or(|a| a == c.attempt));
        if matches {
            state.chains.remove(&channel)
        } else {
            None
        }
    }

    async fn cancel_chain(&self, channel: u64, reason: &str) {
        if let Some(chain) = self.take_chain(channel, None) {
            tracing::info!(
                channel,
                attempt = chain.attempt,
                reason,
                "job: follow-up cancelled"
            );
            if let Some(timer) = &chain.timer {
                timer.abort();
            }
            close_card(
                &self.p.queue,
                chain.card,
                chain.attempt,
                &format!("🛑 {reason}"),
            )
            .await;
        }
    }

    async fn execute_chain(self: &Arc<Self>, channel: u64, attempt: u32, clicked: bool) {
        let Some(chain) = self.take_chain(channel, Some(attempt)) else {
            tracing::info!(
                channel,
                attempt,
                clicked,
                reason = "chain gone or replaced",
                "job: follow-up skipped"
            );
            return;
        };
        if clicked && let Some(timer) = &chain.timer {
            timer.abort();
        }
        let ch = Id::new(channel);
        if !self.available(ch).await {
            tracing::info!(
                channel,
                attempt,
                reason = "thread closed or gone",
                "job: follow-up skipped"
            );
            close_card(&self.p.queue, chain.card, attempt, thread_closed()).await;
            return;
        }
        close_card(
            &self.p.queue,
            chain.card,
            attempt,
            &checking_note(attempt, clicked),
        )
        .await;
        if self.is_running(channel) {
            tracing::info!(
                channel,
                attempt,
                reason = "a job is running",
                "job: follow-up skipped"
            );
            self.say(ch, skip_running()).await;
            return;
        }
        tracing::info!(channel, attempt, clicked, "job: follow-up run");
        self.start(Job::synthetic(ch, chain.prompt, TurnKind::Bot), attempt);
    }

    /// A follow-up card button (`saengharness:autofollow:*`); false for any other click.
    pub async fn click(self: &Arc<Self>, click: &Click) -> bool {
        let Some((check, attempt)) = parse_click(&click.custom_id) else {
            return false;
        };
        tracing::info!(
            channel = click.channel.map(Id::get),
            attempt,
            check,
            "job: follow-up click"
        );
        if let Err(error) = self.p.queue.out().defer_update(&click.interaction).await {
            tracing::warn!(%error, "job: follow-up click not acknowledged");
        }
        let Some(ch) = click.channel else {
            tracing::warn!(
                attempt,
                reason = "click has no channel",
                "job: follow-up skipped"
            );
            return true;
        };
        if check {
            self.execute_chain(ch.get(), attempt, true).await;
        } else if let Some(chain) = self.take_chain(ch.get(), Some(attempt)) {
            tracing::info!(
                channel = ch.get(),
                attempt,
                reason = by_user(),
                "job: follow-up cancelled"
            );
            if let Some(timer) = &chain.timer {
                timer.abort();
            }
            close_card(
                &self.p.queue,
                chain.card,
                attempt,
                &format!("🛑 {}", by_user()),
            )
            .await;
        } else {
            tracing::info!(
                channel = ch.get(),
                attempt,
                reason = "chain gone or replaced",
                "job: follow-up skipped"
            );
        }
        true
    }

    /// Boot: every pending marker is waited out (its CLI may outlive the bot), its result read
    /// back silently; a marker whose job is running now is skipped. Returns how many markers
    /// were recovered.
    /// Close the open gates of a thread that is gone (deleted, archived, locked).
    pub fn close_gates_for_thread(&self, channel: u64) -> usize {
        self.p
            .backend
            .gates()
            .map_or(0, |store| store.close_for_thread(channel))
    }

    /// The memory feed (bot.db experience store), for owner 👍/👎 feedback; `None` = memory off.
    pub fn feed(&self) -> Option<Arc<Feed>> {
        self.p.backend.feed()
    }

    /// Maps every delivered answer message to the job, so an owner 👍/👎 on it reaches the
    /// job's experience row (`feedback`). No feed = skipped.
    fn record_reply_ids(
        &self,
        id: &str,
        cid: u64,
        ids: &[Id<twilight_model::id::marker::MessageMarker>],
    ) {
        let Some(feed) = self.p.backend.feed() else {
            return;
        };
        let ids: Vec<u64> = ids.iter().map(|m| m.get()).collect();
        feed.with(|c| crate::feedback::record_reply_messages(c, id, cid, &ids, now()));
    }

    /// The owner gate store, for the gate card's router and reply wiring; `None` = no gates.
    pub fn gates(&self) -> Option<Arc<GateStore>> {
        self.p.backend.gates()
    }

    /// Startup: close the gates of threads that went away while the bot was down; a failed
    /// lookup keeps the gate.
    pub async fn sweep_gates(&self) -> usize {
        let Some(store) = self.p.backend.gates() else {
            return 0;
        };
        let out = self.p.queue.out();
        gate::sweep_gone(&store, |thread| async move {
            let id = Id::<ChannelMarker>::new_checked(thread)?;
            match crate::thread_presence::presence(out, id).await {
                Ok(state) => Some(crate::thread_presence::ended(state)),
                Err(error) => {
                    tracing::warn!(channel = thread, %error, "gate: thread lookup failed");
                    None
                }
            }
        })
        .await
    }

    pub async fn recover_pending(self: &Arc<Self>) -> usize {
        let mut tasks = Vec::new();
        let markers = self.p.shared.pending.load_all();
        tracing::info!(count = markers.len(), "job: recovery start");
        for marker in markers {
            if marker.job_id.is_empty() || marker.channel_id == 0 {
                tracing::warn!(
                    job = %marker.job_id,
                    channel = marker.channel_id,
                    reason = "marker lacks a job id or channel",
                    "job: recovery marker dropped"
                );
                if let Err(error) = self.p.shared.pending.delete(&marker.job_id) {
                    tracing::warn!(job = %marker.job_id, %error, "job: pending marker not dropped");
                }
                continue;
            }
            // A job the consumer started since boot owns this marker: not a leftover.
            if self
                .state()
                .running
                .values()
                .flatten()
                .any(|id| *id == marker.job_id)
            {
                tracing::info!(
                    job = %marker.job_id,
                    reason = "job running since boot owns the marker",
                    "job: recovery skipped"
                );
                continue;
            }
            let jobs = self.clone();
            tasks.push(tokio::spawn(async move { jobs.recover_one(marker).await }));
        }
        let count = tasks.len();
        for task in tasks {
            if let Err(error) = task.await {
                tracing::warn!(%error, "job: recovery task failed");
            }
        }
        tracing::info!(count, "job: recovery done");
        count
    }

    async fn recover_one(&self, marker: Marker) {
        let output = PathBuf::from(&marker.output_file);
        let errors = PathBuf::from(&marker.error_file);
        tracing::info!(
            job = %marker.job_id,
            channel = marker.channel_id,
            backend = %marker.backend,
            pid = marker.pid,
            "job: recovery wait"
        );
        if let (Some(pid), Some(image)) = (marker.pid, marker.cli_image.clone()) {
            let limits = self.p.limits.clone();
            let limits = if marker.kind.long() {
                limits.long()
            } else {
                limits
            };
            // A recovered goal-loop turn keeps the loop deadline cap (`Backends::watch_limits`).
            let limits = match (marker.kind, self.p.backend.goals()) {
                (TurnKind::GoalLoop, Some(store)) => {
                    let goal = match self.goal_repo_key(marker.channel_id).await {
                        Some(key) => store.get(&key),
                        None => None,
                    };
                    goal::cap_turn_at_deadline(
                        limits,
                        goal.as_ref(),
                        marker.started_at,
                        &marker.job_id,
                        marker.channel_id,
                    )
                }
                _ => limits,
            };
            let mut watch =
                Recovery::new(limits, Some(marker.started_at), Some(output.clone()), now());
            let mut killed = false;
            loop {
                let image = image.clone();
                let alive = tokio::task::spawn_blocking(move || {
                    crate::session::is_pid_running_as(pid, &image)
                })
                .await
                .unwrap_or(false);
                if !alive {
                    break;
                }
                if !killed && let Some(trip) = watch.poll(now()) {
                    let reason = watch::trip_reason(thread_naming::label(&marker.backend), &trip);
                    tracing::warn!(
                        job = %marker.job_id,
                        pid,
                        reason = %reason,
                        "job: recovery watchdog kill"
                    );
                    killed = true;
                    match tokio::task::spawn_blocking(move || {
                        common::process::kill::kill_process_tree(pid)
                    })
                    .await
                    {
                        Ok(true) => {}
                        Ok(false) => tracing::warn!(
                            job = %marker.job_id,
                            pid,
                            outcome = "leftover",
                            "job: recovery kill not confirmed"
                        ),
                        Err(error) => tracing::warn!(
                            job = %marker.job_id,
                            pid,
                            %error,
                            "job: recovery kill task failed"
                        ),
                    }
                }
                tokio::time::sleep(RECOVERY_POLL).await;
            }
        }
        let (out_text, err_text) = (read_text_lossy(&output), read_text_lossy(&errors));
        let result = recovery_result(&marker.backend, &out_text, &err_text);
        let error = is_error_result(&result);
        let ch = Id::new(marker.channel_id);
        let out = self.p.queue.out();
        if crate::thread_presence::presence(out, ch)
            .await
            .is_ok_and(crate::thread_presence::deleted)
        {
            tracing::info!(
                job = %marker.job_id,
                channel = marker.channel_id,
                outcome = "skipped",
                reason = "channel gone",
                "job: recovered"
            );
        } else {
            let asked = marker
                .message_id
                .and_then(Id::new_checked)
                .map(|message| MessageRef {
                    channel: ch,
                    message,
                });
            self.react(asked, PENDING_REACTION, false).await;
            let mark = if error { ERROR_REACTION } else { DONE_REACTION };
            self.react(asked, mark, true).await;
            if let Some(message) = marker.connecting_message_id.and_then(Id::new_checked)
                && let Err(error) = out
                    .delete(MessageRef {
                        channel: ch,
                        message,
                    })
                    .await
            {
                tracing::warn!(
                    job = %marker.job_id,
                    %error,
                    "job: recovery connecting card not deleted"
                );
            }
            if !marker.prompt.is_empty() && !error {
                self.p.shared.sessions.append_transcript(
                    marker.channel_id,
                    &marker.backend,
                    &without_file_line(&marker.prompt),
                    &result,
                );
                tracing::info!(
                    job = %marker.job_id,
                    channel = marker.channel_id,
                    len = marker.prompt.len() + result.len(),
                    "transcript: appended"
                );
            } else {
                tracing::warn!(
                    job = %marker.job_id,
                    channel = marker.channel_id,
                    reason = if error { "error result" } else { "empty prompt" },
                    "transcript: append skipped"
                );
            }
            tracing::info!(
                job = %marker.job_id,
                channel = marker.channel_id,
                outcome = if error { "error" } else { "ok" },
                len = result.len(),
                preview = %log_preview(&result),
                "job: recovered"
            );
        }
        for file in [&output, &errors] {
            if let Err(error) = std::fs::remove_file(file)
                && error.kind() != std::io::ErrorKind::NotFound
            {
                tracing::warn!(job = %marker.job_id, path = %file.display(), %error, "job: recovery output not removed");
            }
        }
        if let Err(e) = self.p.shared.pending.delete(&marker.job_id) {
            tracing::warn!(job = %marker.job_id, error = %e, "job: pending marker not dropped");
        }
    }
}

impl JobControl for Jobs {
    fn start_watched(
        &self,
        job: Job,
    ) -> Option<(String, tokio::sync::oneshot::Receiver<(bool, String)>)> {
        self.me.upgrade().map(|me| me.start_watching(job))
    }
    fn forget_sub_agent_models(&self, channel: u64) {
        self.p.shared.sessions.forget_sub_agent_models(channel);
    }
    fn arm_force_new(&self, channel: u64) -> bool {
        self.p.shared.sessions.arm_force_new(channel)
    }
    fn run_parked(&self, row: i64) -> bool {
        self.me.upgrade().is_some_and(|me| me.run_parked(row))
    }
    fn drop_parked(&self, row: i64) -> Option<Job> {
        Jobs::drop_parked(self, row)
    }
    fn running(&self, channel: u64) -> Vec<String> {
        self.state()
            .running
            .get(&channel)
            .cloned()
            // silent-ok: HashMap lookup: no running entry means the default value
            .unwrap_or_default()
    }

    /// The thread's post-turn checks, and a first turn parked for the settings card (G-P3).
    fn cancel_pending(&self, channel: u64) -> Vec<String> {
        let Some(ch) = Id::new_checked(channel) else {
            return Vec::new();
        };
        let mut cancelled = Vec::new();
        // silent-ok: `take_parked` logged a store failure with the channel and cause
        if let Ok(Some(parked)) = self
            .p
            .shared
            .sessions
            .with_db(|c| crate::thread_settings::take_parked(c, channel))
        {
            // The card redraw asks Discord for the earlier threads (P8): off this sync call.
            if let (Some(card), Some(me)) = (parked.card_ref(ch), self.me.upgrade()) {
                tokio::spawn(async move {
                    let backend = me.resolve_backend(channel);
                    let ge_of = |id| me.p.backend.thread_on_ge_web(id);
                    let earlier = crate::thread_settings::earlier(
                        me.p.queue.out(),
                        &me.p.shared.sessions,
                        channel,
                        &ge_of,
                    )
                    .await;
                    let shown = me
                        .settings_card(
                            channel,
                            backend,
                            false,
                            Some(crate::thread_settings::Note::Dropped),
                            None,
                            earlier,
                        )
                        .await;
                    me.p.queue.queue_edit(
                        card,
                        Edit {
                            embeds: Some(shown.embeds),
                            components: Some(shown.components),
                            delete_button: DeleteButton::Never,
                            ..Edit::default()
                        },
                    );
                });
            }
            cancelled.push(crate::thread_settings::dropped_label());
        }
        if let Some(post) = self.p.backend.post_check() {
            cancelled.extend(
                post.checks
                    .cancel_channel(ch)
                    .iter()
                    .map(|job| crate::kill_job::check_label(job)),
            );
        }
        cancelled
    }

    fn thread_settings(
        &self,
        channel: u64,
        press: Option<crate::thread_settings::Press>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Option<Message>> + Send + '_>> {
        Box::pin(self.settings_press(channel, press))
    }

    fn ensure_thread_row(
        &self,
        channel: u64,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + '_>> {
        Box::pin(async move {
            if let Some(ch) = Id::new_checked(channel) {
                self.ensure_row_for(ch, None, "work", false).await;
            }
        })
    }

    fn wakeups(&self) -> Option<Arc<crate::lounge::Lounge>> {
        self.p.backend.lounge()
    }

    fn owner_spoke(&self, channel: u64) -> bool {
        // The owner's message starts a new chain: the loop may remind once again, and its turn
        // count and clock start over.
        self.p
            .cards
            .with_conn(|conn| auto_chip::reset_chain(conn, channel));
        // Owner 2026-11-09: a message no longer cancels the thread's wakeup (`!wakeup cancel`).
        let (chain, was_on) = {
            let mut state = self.state();
            (
                state.chains.remove(&channel),
                state.continues.remove(&channel).is_some(),
            )
        };
        if let Some(chain) = chain {
            tracing::info!(
                channel,
                attempt = chain.attempt,
                reason = cancelled(),
                "job: follow-up cancelled"
            );
            if let Some(timer) = &chain.timer {
                timer.abort();
            }
            let queue = self.p.queue.clone();
            tokio::spawn(async move {
                close_card(
                    &queue,
                    chain.card,
                    chain.attempt,
                    &format!("🛑 {}", cancelled()),
                )
                .await;
            });
        }
        was_on
    }

    fn continue_on(&self, channel: u64, rounds: u32) {
        tracing::info!(channel, count = rounds, "job: continue on");
        self.state().continues.insert(channel, (rounds, rounds));
    }

    fn continue_take(&self, channel: u64) -> bool {
        let taken = match self.state().continues.get_mut(&channel) {
            Some((left, _)) if *left > 0 => {
                *left -= 1;
                true
            }
            _ => false,
        };
        tracing::info!(
            channel,
            outcome = if taken { "ok" } else { "skipped" },
            "job: continue take"
        );
        taken
    }

    fn backend(&self, channel: u64) -> String {
        self.resolve_backend(channel).to_owned()
    }

    fn side_turn(
        &self,
        channel: u64,
        prompt: String,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = String> + Send>> {
        let Some(jobs) = self.me.upgrade() else {
            tracing::warn!(
                channel,
                reason = "job consumer dropped",
                "skills: side turn skipped"
            );
            return Box::pin(async { String::new() });
        };
        Box::pin(async move {
            let lock = jobs.channel_lock(channel);
            let _held = lock.lock().await;
            let backend = jobs.resolve_backend(channel);
            let run = jobs.p.backend.clone();
            tracing::info!(channel, backend, len = prompt.len(), "skills: side turn");
            tokio::task::spawn_blocking(move || run.run(backend, &prompt, channel, ""))
                .await
                .unwrap_or_else(|error| {
                    tracing::warn!(channel, %error, "skills: side turn task failed");
                    String::new()
                })
        })
    }

    /// `!compact`: under the channel's turn lock, so no turn starts on a half-written session.
    fn compact_session(
        &self,
        channel: u64,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = String> + Send>> {
        let Some(jobs) = self.me.upgrade() else {
            tracing::warn!(
                op = "compact",
                channel,
                reason = "job consumer dropped",
                next = "no compaction",
                "cmd: compact skipped"
            );
            return Box::pin(async { String::new() });
        };
        Box::pin(async move {
            let lock = jobs.channel_lock(channel);
            let _held = lock.lock().await;
            let run = jobs.p.backend.clone();
            tokio::task::spawn_blocking(move || run.compact_session(channel))
                .await
                .unwrap_or_else(|error| {
                    tracing::error!(op = "compact", channel, %error, next = "no reply text", "cmd: compact task failed");
                    String::new()
                })
        })
    }

    fn set_backend(&self, channel: u64, backend: &str) -> bool {
        self.p.shared.sessions.set_backend(channel, backend)
    }

    fn display_name(&self, backend: &str) -> String {
        thread_naming::label(backend).to_owned()
    }

    /// `!clear` (owner 2026-11-18): ends the memory session; the thread is deleted next, so no
    /// rules re-prime and no backend call.
    fn clear_reset(&self, channel: u64) {
        self.end_memory_session(channel, "clear");
        self.p
            .cards
            .with_conn(|conn| auto_chip::forget(conn, channel));
    }

    fn auto_chip_get(&self, channel: u64) -> Option<Result<bool, String>> {
        Some(
            self.p
                .cards
                .with_conn(|conn| auto_chip::state(conn, channel)),
        )
    }

    fn auto_chip_set(&self, channel: u64, on: bool) -> bool {
        self.p
            .cards
            .with_conn(|conn| auto_chip::set(conn, channel, on))
    }

    fn repo(&self, channel: u64) -> Option<String> {
        self.p.shared.sessions.load_pending_repo(channel)
    }

    /// `!feedback list` reads the bot db the cards table lives in (`llm_feedback`).
    fn feedback_list(&self, repo: &str) -> Option<String> {
        Some(crate::llm_feedback::list_text(
            &self.p.cards,
            &crate::llm_feedback::repo_key(Some(repo)),
        ))
    }
    fn feedback_clear(&self) -> Option<String> {
        Some(crate::llm_feedback::clear_text(&self.p.cards))
    }
    fn feedback_export(&self, repo: Option<&str>) -> Option<Vec<crate::llm_feedback::ExportFile>> {
        crate::llm_feedback::export_files(
            &self.p.cards,
            repo.map(|repo| crate::llm_feedback::repo_key(Some(repo)))
                .as_deref(),
        )
    }

    /// Persists the per-repo mute (`clear::CARRYOVER_SCHEMA`); briefs themselves are M4.
    fn mute_carryover(&self, repo: &str) -> bool {
        self.p.shared.sessions.mute_carryover(repo)
    }
    fn ping_new_thread(&self, backend: &str, channel: u64) -> String {
        self.p.backend.ping_new_thread(backend, channel)
    }
    fn new_thread_on_ge_web(&self, backend: &str, channel: u64) -> bool {
        self.p.backend.new_thread_on_ge_web(backend, channel)
    }
}

/// The notice for a `send_user_file` upload that did not go out.
fn sent_file_failed(name: &str, error: &str) -> String {
    crate::t!(th: format!("⚠️ ส่งไฟล์ `{name}` ไม่ได้: {error}"), en: format!("⚠️ Could not send file `{name}`: {error}"))
}
