//! Observer queue (M4.9): rows survive a restart, retry 2 then failed, one running row per
//! session, session end marks the session completed. Fake links; no process or network.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use common::store::{Migrations, open};
use memory::experience::trace::ToolCall;
use memory::observer::{
    FailureKind, Link, LinkFailure, LinkId, Observer, ObserverConfig, SystemClock,
};
use memory::queue::{self, Queue, Step, TurnFeed};
use memory::store::{self, get_session, memory_session_id};
use rusqlite::Connection;
use serde_json::json;

const OBS: &str = "<observation><type>discovery</type><title>found it</title></observation>";
const SUMMARY: &str = "<summary><request>r</request><learned>l</learned></summary>";
const MIGRATIONS: &[Migrations] = &[Migrations {
    crate_name: "memory",
    steps: &[store::SCHEMA, queue::SCHEMA],
}];

/// Answers an observation prompt with [`OBS`], a summary prompt with [`SUMMARY`]; `fail` =
/// every call is a transport failure.
struct Fake {
    fail: bool,
}

impl Link for Fake {
    fn id(&self) -> LinkId {
        LinkId::Claude
    }
    fn call<'a>(
        &'a self,
        _system: &'a str,
        user: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<String, LinkFailure>> + Send + 'a>> {
        let reply = if self.fail {
            Err(LinkFailure {
                kind: FailureKind::Other,
                message: "down".into(),
            })
        } else if user.contains("<what_happened>") {
            Ok(OBS.to_string())
        } else {
            Ok(SUMMARY.to_string())
        };
        Box::pin(async move { reply })
    }
}

fn observer(fail: bool) -> Observer {
    Observer::new(
        vec![Box::new(Fake { fail })],
        Arc::new(SystemClock),
        ObserverConfig {
            skip_tools: vec!["TodoWrite".into()],
            llm_timeout: Duration::from_secs(5),
            retries: 0,
            retry_delay: Duration::ZERO,
            max_output_tokens: 4096,
        },
    )
}

fn call(name: &str, id: &str) -> ToolCall {
    ToolCall {
        tool_name: name.into(),
        tool_input: json!({"command": "ls"}),
        tool_use_id: id.into(),
        tool_response: json!("a.rs"),
    }
}

fn turn<'a>(channel: &'a str, calls: &'a [ToolCall]) -> TurnFeed<'a> {
    TurnFeed {
        channel,
        project: "proj",
        cwd: None,
        prompt: "fix the parser",
        last_message: "fixed",
        calls,
    }
}

fn reopen(path: &std::path::Path) -> Queue {
    Queue::open(open(path, MIGRATIONS).unwrap()).unwrap()
}

fn count(conn: &Connection, sql: &str) -> i64 {
    conn.query_row(sql, [], |r| r.get(0)).unwrap()
}

async fn drain(q: &Queue, obs: &Observer) -> Vec<Step> {
    let mut steps = Vec::new();
    while let Some(step) = q.run_one(obs).await.unwrap() {
        steps.push(step);
    }
    steps
}

#[tokio::test]
async fn queue_survives_restart() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bot.db");
    let calls = [call("Bash", "t1"), call("Read", "t2")];
    {
        let q = reopen(&path);
        assert_eq!(q.enqueue_turn(&turn("42", &calls)).unwrap(), 3);
        // A worker took the first row, then the bot died mid-call.
        assert!(q.claim().unwrap().is_some());
        assert_eq!(q.counts().unwrap(), (2, 1, 0));
    }
    let q = reopen(&path);
    assert_eq!(
        q.counts().unwrap(),
        (3, 0, 0),
        "running row resumed as pending at boot"
    );
    let steps = drain(&q, &observer(false)).await;
    assert_eq!(steps, vec![Step::Done; 3]);
    assert_eq!(q.counts().unwrap(), (0, 0, 0));
    let session = memory_session_id("42", "proj");
    q.with(|c| {
        assert_eq!(count(c, "SELECT COUNT(*) FROM user_prompts"), 1);
        assert_eq!(
            count(c, "SELECT COUNT(*) FROM observations"),
            1,
            "same title+narrative dedupes"
        );
        assert_eq!(
            count(
                c,
                "SELECT COUNT(*) FROM tool_uses WHERE observation_id IS NOT NULL"
            ),
            2
        );
        assert_eq!(count(c, "SELECT COUNT(*) FROM summaries"), 1);
        assert_eq!(get_session(c, &session).unwrap().unwrap().status, "active");
    });
}

#[tokio::test]
async fn failed_rows_retry_twice_then_stay_failed() {
    let dir = tempfile::tempdir().unwrap();
    let q = reopen(&dir.path().join("bot.db"));
    q.enqueue_turn(&turn("42", &[])).unwrap();
    let down = observer(true);
    let steps = drain(&q, &down).await;
    assert_eq!(steps, vec![Step::Retry, Step::Retry, Step::Failed]);
    assert_eq!(q.counts().unwrap(), (0, 0, 1));
    q.with(|c| {
        let err: String = c
            .query_row("SELECT last_error FROM memory_queue", [], |r| r.get(0))
            .unwrap();
        assert!(err.contains("every link failed"), "{err}");
    });
    // A failed row never blocks the session's later rows.
    q.enqueue_turn(&turn("42", &[])).unwrap();
    assert_eq!(drain(&q, &observer(false)).await, vec![Step::Done]);
}

#[tokio::test]
async fn one_running_row_per_session_in_order() {
    let dir = tempfile::tempdir().unwrap();
    let q = reopen(&dir.path().join("bot.db"));
    let calls = [call("Bash", "t1")];
    q.enqueue_turn(&turn("1", &calls)).unwrap();
    q.enqueue_turn(&turn("2", &calls)).unwrap();
    let a = q.claim().unwrap().unwrap();
    let b = q.claim().unwrap().unwrap();
    assert_ne!(
        a.session, b.session,
        "second worker takes the other session"
    );
    assert!(
        q.claim().unwrap().is_none(),
        "each session has a row running"
    );
    assert_eq!(a.kind, queue::Kind::Observe);
}

#[tokio::test]
async fn skipped_tool_is_done_without_a_call() {
    let dir = tempfile::tempdir().unwrap();
    let q = reopen(&dir.path().join("bot.db"));
    q.enqueue_turn(&turn("42", &[call("TodoWrite", "t1")]))
        .unwrap();
    assert_eq!(drain(&q, &observer(false)).await, vec![Step::Done; 2]);
    q.with(|c| assert_eq!(count(c, "SELECT COUNT(*) FROM observations"), 0));
}

#[tokio::test]
async fn session_end_marks_completed_and_next_turn_reopens() {
    let dir = tempfile::tempdir().unwrap();
    let q = reopen(&dir.path().join("bot.db"));
    q.enqueue_turn(&turn("42", &[])).unwrap();
    q.enqueue_turn(&turn("7", &[])).unwrap();
    assert_eq!(
        q.enqueue_end("42", "rollover").unwrap(),
        1,
        "only channel 42's session"
    );
    drain(&q, &observer(false)).await;
    let s42 = memory_session_id("42", "proj");
    let s7 = memory_session_id("7", "proj");
    q.with(|c| {
        assert_eq!(get_session(c, &s42).unwrap().unwrap().status, "completed");
        assert_eq!(get_session(c, &s7).unwrap().unwrap().status, "active");
    });
    q.enqueue_turn(&turn("42", &[])).unwrap();
    q.with(|c| {
        assert_eq!(get_session(c, &s42).unwrap().unwrap().status, "active");
        let n: i64 = c
            .query_row(
                "SELECT MAX(prompt_number) FROM user_prompts WHERE memory_session_id = ?1",
                [&s42],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 2, "prompt numbers continue across a session end");
    });
    assert_eq!(
        q.enqueue_end("99", "clear").unwrap(),
        0,
        "no session, nothing queued"
    );
}

/// Answers every observation prompt with a new title ("found it 1", "found it 2", ...), as an
/// LLM rewording its answer on a retry would; `panic` = every call panics.
struct Counting {
    calls: std::sync::atomic::AtomicUsize,
    panic: bool,
}

impl Link for Counting {
    fn id(&self) -> LinkId {
        LinkId::Claude
    }
    fn call<'a>(
        &'a self,
        _system: &'a str,
        user: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<String, LinkFailure>> + Send + 'a>> {
        assert!(!self.panic, "fake link panic");
        let n = self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        let reply = if user.contains("<what_happened>") {
            format!("<observation><type>discovery</type><title>found it {n}</title></observation>")
        } else {
            SUMMARY.to_string()
        };
        Box::pin(async move { Ok(reply) })
    }
}

fn counting(panic: bool) -> Observer {
    Observer::new(
        vec![Box::new(Counting {
            calls: Default::default(),
            panic,
        })],
        Arc::new(SystemClock),
        ObserverConfig {
            skip_tools: vec![],
            llm_timeout: Duration::from_secs(5),
            retries: 0,
            retry_delay: Duration::ZERO,
            max_output_tokens: 4096,
        },
    )
}

/// Risk: the observation committed, the tool-use insert failed, the retry stored a second
/// observation. Observation + tool use are one transaction, so the retry stores exactly one.
#[tokio::test]
async fn observe_retry_after_a_midway_failure_stores_no_duplicate() {
    let dir = tempfile::tempdir().unwrap();
    let q = reopen(&dir.path().join("bot.db"));
    q.enqueue_turn(&turn("42", &[call("Bash", "t1")])).unwrap();
    q.with(|c| {
        c.execute_batch(
            "CREATE TEMP TRIGGER tool_uses_down BEFORE INSERT ON tool_uses
             BEGIN SELECT RAISE(ABORT, 'disk gone'); END;",
        )
        .unwrap()
    });
    let obs = counting(false);
    assert_eq!(q.run_one(&obs).await.unwrap(), Some(Step::Retry));
    q.with(|c| c.execute_batch("DROP TRIGGER tool_uses_down;").unwrap());
    assert_eq!(drain(&q, &obs).await, vec![Step::Done; 2]);
    q.with(|c| {
        assert_eq!(
            count(c, "SELECT COUNT(*) FROM observations"),
            1,
            "the failed attempt's observation must roll back"
        );
        assert_eq!(count(c, "SELECT COUNT(*) FROM tool_uses"), 1);
    });
}

/// Risk: session + prompt committed before the queue rows, so a failed enqueue left an
/// orphan prompt. The whole turn is one transaction.
#[tokio::test]
async fn enqueue_failure_leaves_no_session_or_prompt() {
    let dir = tempfile::tempdir().unwrap();
    let q = reopen(&dir.path().join("bot.db"));
    q.with(|c| {
        c.execute_batch(
            "CREATE TEMP TRIGGER queue_down BEFORE INSERT ON memory_queue
             BEGIN SELECT RAISE(ABORT, 'disk gone'); END;",
        )
        .unwrap()
    });
    assert!(q.enqueue_turn(&turn("42", &[call("Bash", "t1")])).is_err());
    q.with(|c| {
        assert_eq!(
            count(c, "SELECT COUNT(*) FROM user_prompts"),
            0,
            "prompt row must roll back with the queue rows"
        );
        assert_eq!(count(c, "SELECT COUNT(*) FROM sessions"), 0);
    });
}

/// Risk: a panic inside `process` escaped `run_one` and left the row `running` until restart.
/// It now counts as a failed attempt: back to `pending`, `attempts` 1, `last_error` set.
#[tokio::test]
async fn a_panicking_row_goes_back_to_pending() {
    let dir = tempfile::tempdir().unwrap();
    let q = Arc::new(reopen(&dir.path().join("bot.db")));
    q.enqueue_turn(&turn("42", &[])).unwrap();
    let (q2, obs) = (q.clone(), Arc::new(counting(true)));
    let run = tokio::spawn(async move { q2.run_one(&obs).await.unwrap() }).await;
    match run {
        Ok(step) => assert_eq!(step, Some(Step::Retry)),
        Err(e) => panic!("run_one panicked: {e}"),
    }
    assert_eq!(q.counts().unwrap(), (1, 0, 0));
    q.with(|c| {
        let (attempts, err): (i64, String) = c
            .query_row("SELECT attempts, last_error FROM memory_queue", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        assert_eq!(attempts, 1);
        assert!(err.contains("fake link panic"), "{err}");
    });
}

/// Risk: `run_one` ran SQLite on the async thread, so a busy DB froze the runtime. On this
/// single-thread runtime a task spawned before `run_one` only runs if `run_one` yields while
/// the DB is locked; it is the one that lets the lock holder go.
#[tokio::test]
async fn run_one_yields_the_runtime_while_the_db_is_busy() {
    let dir = tempfile::tempdir().unwrap();
    let q = Arc::new(reopen(&dir.path().join("bot.db")));
    q.enqueue_turn(&turn("42", &[])).unwrap();
    let (locked_tx, locked_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let holder = {
        let q = q.clone();
        std::thread::spawn(move || {
            q.with(|_| {
                locked_tx.send(()).unwrap();
                release_rx.recv_timeout(Duration::from_secs(5)).is_ok()
            })
        })
    };
    locked_rx.recv().unwrap();
    tokio::spawn(async move { release_tx.send(()).unwrap() });
    assert_eq!(q.run_one(&observer(false)).await.unwrap(), Some(Step::Done));
    assert!(
        holder.join().unwrap(),
        "run_one blocked the runtime thread while the DB was locked"
    );
}

/// A `spawn_blocking` issued once the runtime has shut down is cancelled; `Queue::db` must then
/// stay pending (row stays `running`, resumed at next open) instead of panicking.
#[test]
fn db_task_cancelled_by_shutdown_does_not_panic() {
    use std::task::{Context, Poll, Wake};
    struct Noop;
    impl Wake for Noop {
        fn wake(self: Arc<Self>) {}
    }
    let dir = tempfile::tempdir().unwrap();
    let q = reopen(&dir.path().join("bot.db"));
    q.enqueue_turn(&turn("42", &[])).unwrap();
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let handle = rt.handle().clone();
    rt.shutdown_timeout(Duration::from_secs(1));
    let _guard = handle.enter();
    let obs = observer(false);
    let waker = Arc::new(Noop).into();
    let mut cx = Context::from_waker(&waker);
    let mut fut = Box::pin(q.run_one(&obs));
    let polled =
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| fut.as_mut().poll(&mut cx)));
    assert!(
        matches!(polled, Ok(Poll::Pending)),
        "cancelled DB task must never resolve nor panic"
    );
}
