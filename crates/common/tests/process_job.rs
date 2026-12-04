//! `JobObject` (docs/process.md#job-object) on real child processes: each test makes its own
//! job and assigns only a `ping` it spawned itself; closing the job must end that child.
#![cfg(windows)]

use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Level, Metadata, Subscriber};

use common::process::{JobObject, release_bot_job};

#[derive(Clone, Default)]
struct Capture(Arc<Mutex<Vec<String>>>);

struct Message(String);

/// The message, then ` name=value` per field.
impl Visit for Message {
    fn record_str(&mut self, field: &Field, value: &str) {
        self.record_debug(field, &format_args!("{value}"));
    }
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        match field.name() {
            "message" => self.0.insert_str(0, &format!("{value:?}")),
            name => self.0 += &format!(" {name}={value:?}"),
        }
    }
}

impl Subscriber for Capture {
    fn enabled(&self, _: &Metadata<'_>) -> bool {
        true
    }
    fn new_span(&self, _: &Attributes<'_>) -> Id {
        Id::from_u64(1)
    }
    fn record(&self, _: &Id, _: &Record<'_>) {}
    fn record_follows_from(&self, _: &Id, _: &Id) {}
    fn event(&self, event: &Event<'_>) {
        if *event.metadata().level() == Level::WARN {
            let mut message = Message(String::new());
            event.record(&mut message);
            self.0.lock().unwrap().push(message.0);
        }
    }
    fn enter(&self, _: &Id) {}
    fn exit(&self, _: &Id) {}
}

/// The WARN lines `f` logged on this thread.
fn warnings(f: impl FnOnce()) -> Vec<String> {
    let capture = Capture::default();
    tracing::subscriber::with_default(capture.clone(), f);
    capture.0.lock().unwrap().clone()
}

fn ping() -> Child {
    Command::new("ping")
        .args(["-n", "30", "127.0.0.1"])
        .stdout(Stdio::null())
        .spawn()
        .expect("ping")
}

/// True once `child` has exited, polling up to `limit`.
fn exits_within(child: &mut Child, limit: Duration) -> bool {
    let until = Instant::now() + limit;
    while Instant::now() < until {
        if child.try_wait().expect("try_wait").is_some() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    child.try_wait().expect("try_wait").is_some()
}

/// Kills the child on scope exit so a failed assert never leaves a ping behind.
struct Reap(Child);

impl Drop for Reap {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn kill_ends_an_assigned_child_and_spares_an_unassigned_one() {
    let mut job = JobObject::new();
    let mut inside = Reap(ping());
    let mut outside = Reap(ping());
    job.assign(inside.0.id());
    assert!(
        !exits_within(&mut inside.0, Duration::from_millis(200)),
        "the assigned child died before the job closed"
    );
    job.kill();
    assert!(
        exits_within(&mut inside.0, Duration::from_secs(3)),
        "kill left the assigned child running"
    );
    assert!(
        outside.0.try_wait().expect("try_wait").is_none(),
        "kill ended a child that was never assigned"
    );
}

#[test]
fn dropping_the_job_ends_an_assigned_child() {
    let mut child = Reap(ping());
    {
        let job = JobObject::default();
        job.assign(child.0.id());
        assert!(!exits_within(&mut child.0, Duration::from_millis(200)));
    }
    assert!(
        exits_within(&mut child.0, Duration::from_secs(3)),
        "the drop left the assigned child running"
    );
}

#[test]
fn kill_is_idempotent_and_an_assign_after_it_is_a_no_op() {
    let mut job = JobObject::new();
    job.kill();
    job.kill();
    let mut child = Reap(ping());
    let logged = warnings(|| job.assign(child.0.id()));
    assert!(
        logged.is_empty(),
        "an assign on a closed job logged {logged:?}"
    );
    assert!(
        !exits_within(&mut child.0, Duration::from_millis(300)),
        "a closed job still took the child"
    );
    drop(job);
    assert!(
        child.0.try_wait().expect("try_wait").is_none(),
        "dropping a closed job ended the child"
    );
}

#[test]
fn assigning_a_pid_that_cannot_be_opened_warns_and_leaves_the_job_usable() {
    let mut job = JobObject::new();
    let mut child = Reap(ping());
    let logged = warnings(|| job.assign(u32::MAX));
    assert_eq!(logged.len(), 1, "{logged:?}");
    assert!(
        logged[0].contains("process: job assign skipped"),
        "{logged:?}"
    );
    assert!(logged[0].contains("OpenProcess failed"), "{logged:?}");
    assert!(
        logged[0].contains(&format!("pid={}", u32::MAX)),
        "{logged:?}"
    );
    // The failed assign did not poison the job: a real child still dies with it.
    job.assign(child.0.id());
    job.kill();
    assert!(exits_within(&mut child.0, Duration::from_secs(3)));
}

#[test]
fn assigning_an_exited_child_warns_that_the_assign_failed() {
    let job = JobObject::new();
    let mut gone = Command::new("cmd")
        .args(["/c", "exit", "0"])
        .spawn()
        .expect("cmd");
    gone.wait().expect("wait");
    // `gone` still holds its handle, so the pid is not reused and OpenProcess succeeds on the
    // dead process; the OS then refuses to put a terminated process in a job.
    let logged = warnings(|| job.assign(gone.id()));
    assert_eq!(logged.len(), 1, "{logged:?}");
    assert!(
        logged[0].contains("process: job assign skipped"),
        "{logged:?}"
    );
    assert!(
        logged[0].contains("AssignProcessToJobObject failed"),
        "{logged:?}"
    );
}

#[test]
fn releasing_without_a_bot_job_kills_nothing() {
    // This test binary never joins the bot job (only the env-gated helper in another test
    // does, in its own process), so a release is the documented empty no-op.
    assert!(release_bot_job().is_empty());
}
