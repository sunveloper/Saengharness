//! `kanban_runner::LiveHost` (the live `Host` of the kanban loop): Discord through `Out` over the
//! fake Discord, the real `SessionStore` in a temp data dir, the real `JobProcs`, a recording
//! `JobControl`, and real `git` in a temp repo. Each method runs and its effect is read back.
//! The tree kill only ever sees a pid that does not exist.

use crate::fake::{self, Fake};

use std::sync::{Arc, Mutex, OnceLock};

use bot::dispatch::Job;
use bot::dispatch::commands::JobControl;
use bot::kanban_runner::{Host, LiveHost};
use bot::kill_job::JobProcs;
use bot::out::ChannelState;
use bot::session::SessionStore;
use tokio::sync::oneshot;
use twilight_model::id::Id;

const MAIN: u64 = 70;
const THREAD: i64 = 8080;
const JOB: &str = "kb-job-1";
/// A pid no process owns: the tree kill finds an empty census and touches nothing real.
const NO_SUCH_PID: u32 = 0xFFFF_FFF0;

#[derive(Default)]
struct Jobs {
    /// (channel, prompt, new_thread, message set) of every watched start.
    started: Mutex<Vec<(u64, String, bool, bool)>>,
    /// `start_watched` answers `None`.
    gone: Mutex<bool>,
}

impl JobControl for Jobs {
    fn running(&self, _: u64) -> Vec<String> {
        Vec::new()
    }
    fn cancel_pending(&self, _: u64) -> Vec<String> {
        Vec::new()
    }
    fn owner_spoke(&self, _: u64) -> bool {
        false
    }
    fn continue_on(&self, _: u64, _: u32) {}
    fn continue_take(&self, _: u64) -> bool {
        false
    }
    fn backend(&self, _: u64) -> String {
        "claude".to_owned()
    }
    fn set_backend(&self, _: u64, _: &str) -> bool {
        true
    }
    fn display_name(&self, backend: &str) -> String {
        backend.to_owned()
    }
    fn clear_reset(&self, _: u64) {}
    fn repo(&self, _: u64) -> Option<String> {
        None
    }
    fn mute_carryover(&self, _: &str) -> bool {
        true
    }
    fn start_watched(&self, job: Job) -> Option<(String, oneshot::Receiver<(bool, String)>)> {
        if *self.gone.lock().unwrap() {
            return None;
        }
        self.started.lock().unwrap().push((
            job.channel.get(),
            job.prompt,
            job.new_thread,
            job.message.is_some(),
        ));
        let (_tx, rx) = oneshot::channel();
        Some(("job-77".to_owned(), rx))
    }
}

struct Rig {
    host: LiveHost,
    fake: Arc<Fake>,
    jobs: Arc<Jobs>,
    sessions: Arc<SessionStore>,
    procs: Arc<JobProcs>,
    tmp: tempfile::TempDir,
}

fn rig(main: Option<u64>) -> Rig {
    // Log fields run only for an enabled event: the host's tracing lines count as code.
    fake::log_sink();
    let tmp = tempfile::tempdir().unwrap();
    let db = common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let sessions = Arc::new(SessionStore::new(tmp.path(), "claude", db));
    let procs = Arc::new(JobProcs::default());
    let jobs = Arc::new(Jobs::default());
    let fake = Fake::new();
    Rig {
        host: LiveHost {
            out: fake::out(&fake),
            main: main.map(Id::new),
            sessions: sessions.clone(),
            jobs: jobs.clone(),
            procs: procs.clone(),
            guild: OnceLock::new(),
        },
        fake,
        jobs,
        sessions,
        procs,
        tmp,
    }
}

fn sent(r: &Rig) -> Vec<(u64, String)> {
    r.fake
        .lock()
        .sent
        .iter()
        .map(|(channel, m)| (*channel, m.content.clone()))
        .collect()
}

fn git_in(dir: &std::path::Path, args: &[&str]) {
    let status = std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .expect("git on PATH")
        .status;
    assert!(status.success(), "git {args:?}");
}

#[tokio::test]
async fn ready_learns_the_guild_of_the_main_channel() {
    let r = rig(Some(MAIN));
    r.fake.lock().guild = Some(Ok(Some(4242)));
    assert_eq!(r.host.guild(), None, "unknown before ready");
    r.host.ready().await;
    assert_eq!(r.host.guild(), Some(4242));
}

#[tokio::test]
async fn ready_without_a_guild_or_a_main_channel_or_after_a_failed_lookup_learns_nothing() {
    let r = rig(Some(MAIN));
    r.host.ready().await;
    assert_eq!(r.host.guild(), None, "a DM-like channel has no guild");
    r.fake.lock().guild = Some(Err(fake::transport("down")));
    r.host.ready().await;
    assert_eq!(r.host.guild(), None, "lookup failed");
    let none = rig(None);
    none.fake.lock().guild = Some(Ok(Some(1)));
    none.host.ready().await;
    assert_eq!(none.host.guild(), None, "no main channel to ask about");
}

#[tokio::test]
async fn announce_goes_to_the_main_channel_and_a_long_line_in_chunks() {
    let r = rig(Some(MAIN));
    r.host.announce("🗂️ KB-1 «t» → In Progress").await;
    assert_eq!(
        sent(&r),
        vec![(MAIN, "🗂️ KB-1 «t» → In Progress".to_owned())]
    );
    let long = "a".repeat(4000);
    r.host.announce(&long).await;
    let chunks: Vec<_> = sent(&r).into_iter().skip(1).collect();
    assert_eq!(chunks.len(), 3, "1900 + 1900 + 200");
    assert!(chunks.iter().all(|(channel, _)| *channel == MAIN));
    let joined: String = chunks.iter().map(|(_, text)| text.as_str()).collect();
    assert_eq!(joined.replace('\n', ""), long);
}

#[tokio::test]
async fn announce_without_a_main_channel_sends_nothing() {
    let r = rig(None);
    r.host.announce("lost").await;
    assert!(sent(&r).is_empty());
}

#[tokio::test]
async fn announce_survives_a_refused_send() {
    let r = rig(Some(MAIN));
    r.fake.lock().send_fail_after = Some((0, fake::http(403)));
    r.host.announce("refused").await;
    assert!(sent(&r).is_empty());
}

#[tokio::test]
async fn post_goes_to_the_thread_and_stops_at_the_first_refused_chunk() {
    let r = rig(Some(MAIN));
    r.host.post(THREAD, "card started").await;
    assert_eq!(sent(&r), vec![(THREAD as u64, "card started".to_owned())]);
    // Room for one message only: the second chunk is refused, the third is never tried.
    r.fake.lock().send_fail_after = Some((2, fake::http(500)));
    r.host.post(THREAD, &"b".repeat(5000)).await;
    assert_eq!(sent(&r).len(), 2, "one chunk landed, then the failure");
}

#[tokio::test]
async fn post_to_an_impossible_thread_id_is_dropped() {
    let r = rig(Some(MAIN));
    r.host.post(-5, "negative").await;
    r.host.post(0, "zero").await;
    assert!(sent(&r).is_empty());
}

#[tokio::test]
async fn thread_open_is_true_only_for_an_open_thread() {
    let r = rig(Some(MAIN));
    assert!(
        r.host.thread_open(THREAD).await,
        "the fake's default is open"
    );
    {
        let mut state = r.fake.lock();
        state
            .channels
            .insert(THREAD as u64, Ok(ChannelState::Closed));
        state.channels.insert(9, Ok(ChannelState::Gone));
        state.channels.insert(10, Err(fake::transport("down")));
        state.channels.insert(11, Err(fake::http(404)));
    }
    assert!(!r.host.thread_open(THREAD).await, "archived or locked");
    assert!(!r.host.thread_open(9).await, "gone");
    assert!(!r.host.thread_open(10).await, "lookup failed");
    assert!(!r.host.thread_open(11).await, "404 reads as gone");
    assert!(!r.host.thread_open(-1).await, "impossible id");
    assert!(!r.host.thread_open(0).await, "zero id");
}

#[tokio::test]
async fn create_thread_posts_a_header_and_opens_the_thread_on_it() {
    let r = rig(Some(MAIN));
    let id = r.host.create_thread("KB-3 fix it").await;
    assert_eq!(id, Some(5001), "the id the fake Discord opened");
    assert_eq!(sent(&r), vec![(MAIN, "🗂️ KB-3 fix it".to_owned())]);
    let state = r.fake.lock();
    assert_eq!(state.opened_threads.len(), 1);
    let (target, name) = &state.opened_threads[0];
    assert_eq!(target.channel.get(), MAIN);
    assert_eq!(name, "KB-3 fix it");
}

#[tokio::test]
async fn create_thread_fails_without_a_main_channel_a_header_or_a_thread() {
    let none = rig(None);
    assert_eq!(none.host.create_thread("x").await, None);
    assert!(sent(&none).is_empty());

    let no_header = rig(Some(MAIN));
    no_header.fake.lock().send_fail_after = Some((0, fake::http(403)));
    assert_eq!(no_header.host.create_thread("x").await, None);
    assert!(no_header.fake.lock().opened_threads.is_empty());

    let refused = rig(Some(MAIN));
    refused.fake.lock().thread_fail = Some(fake::http(403));
    assert_eq!(refused.host.create_thread("x").await, None);
    assert_eq!(sent(&refused).len(), 1, "the header went out, no thread");
}

#[test]
fn bind_thread_pins_backend_repo_model_and_effort() {
    let r = rig(Some(MAIN));
    r.host.bind_thread(
        THREAD,
        "agy",
        "C:/repos/shop",
        Some("gemini-pro"),
        Some("high"),
    );
    let cid = THREAD as u64;
    assert_eq!(r.sessions.get_backend(cid), "agy");
    assert_eq!(
        r.sessions.load_pending_repo(cid).as_deref(),
        Some("C:/repos/shop")
    );
    assert_eq!(r.sessions.get_model(cid).as_deref(), Some("gemini-pro"));
    assert_eq!(r.sessions.get_effort(cid), Some("high"));
}

#[test]
fn bind_thread_without_model_or_effort_leaves_those_untouched() {
    let r = rig(Some(MAIN));
    let cid = THREAD as u64;
    r.sessions.set_model(cid, Some("kept"));
    assert!(r.sessions.set_effort(cid, Some("low")));
    r.host
        .bind_thread(THREAD, "claude", "C:/repos/shop", None, None);
    assert_eq!(r.sessions.get_model(cid).as_deref(), Some("kept"));
    assert_eq!(r.sessions.get_effort(cid), Some("low"));
}

#[test]
fn bind_thread_with_an_unknown_effort_stores_none_but_binds_the_rest() {
    let r = rig(Some(MAIN));
    let cid = THREAD as u64;
    r.host
        .bind_thread(THREAD, "claude", "C:/repos/shop", Some("m"), Some("turbo"));
    assert_eq!(r.sessions.get_effort(cid), None, "refused effort");
    assert_eq!(r.sessions.get_model(cid).as_deref(), Some("m"));
    assert_eq!(
        r.sessions.load_pending_repo(cid).as_deref(),
        Some("C:/repos/shop")
    );
}

#[test]
fn start_job_hands_the_card_turn_to_the_job_manager() {
    let r = rig(Some(MAIN));
    let (job, _done) = r
        .host
        .start_job(THREAD, "do card 5".into(), true)
        .expect("job started");
    assert_eq!(job, "job-77");
    r.host.start_job(THREAD, "again".into(), false).unwrap();
    assert_eq!(
        *r.jobs.started.lock().unwrap(),
        vec![
            (THREAD as u64, "do card 5".to_owned(), true, false),
            (THREAD as u64, "again".to_owned(), false, false),
        ],
        "a card turn carries no source message"
    );
}

#[test]
fn start_job_without_a_manager_or_with_a_bad_thread_is_none() {
    let r = rig(Some(MAIN));
    assert!(r.host.start_job(-1, "x".into(), true).is_none());
    assert!(r.host.start_job(0, "x".into(), true).is_none());
    assert!(r.jobs.started.lock().unwrap().is_empty());
    *r.jobs.gone.lock().unwrap() = true;
    assert!(r.host.start_job(THREAD, "x".into(), true).is_none());
}

#[test]
fn kill_job_marks_the_registered_job_owner_killed_and_leaves_others_alone() {
    let r = rig(Some(MAIN));
    r.procs.children.set_job(JOB, NO_SUCH_PID);
    r.procs.children.set_job("other-job", NO_SUCH_PID);
    assert!(!r.procs.is_owner_killed(JOB));
    r.host.kill_job(JOB);
    assert!(r.procs.is_owner_killed(JOB), "marked before the tree kill");
    assert!(!r.procs.is_owner_killed("other-job"));
}

#[test]
fn kill_job_without_a_registered_pid_marks_nothing() {
    let r = rig(Some(MAIN));
    r.host.kill_job("never-spawned");
    assert!(!r.procs.is_owner_killed("never-spawned"));
}

#[test]
fn git_runs_in_the_repo_and_trims_the_output() {
    let r = rig(Some(MAIN));
    let repo = r.tmp.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    git_in(&repo, &["init", "-q"]);
    let path = repo.to_string_lossy().into_owned();
    assert_eq!(
        r.host.git(&path, &["status", "--porcelain"]).as_deref(),
        Some(""),
        "a clean tree is an empty answer, not a failure"
    );
    std::fs::write(repo.join("a.txt"), "x").unwrap();
    assert_eq!(
        r.host.git(&path, &["status", "--porcelain"]).as_deref(),
        Some("?? a.txt"),
        "trailing newline trimmed"
    );
}

#[test]
fn git_failure_is_none() {
    let r = rig(Some(MAIN));
    let plain = r.tmp.path().join("plain");
    std::fs::create_dir(&plain).unwrap();
    let plain = plain.to_string_lossy().into_owned();
    assert_eq!(
        r.host.git(&plain, &["rev-parse", "--abbrev-ref", "@{u}"]),
        None,
        "git exits non-zero"
    );
    let missing = r.tmp.path().join("nope").to_string_lossy().into_owned();
    assert_eq!(r.host.git(&missing, &["status"]), None, "no such directory");
}
