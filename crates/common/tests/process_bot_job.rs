//! `join_bot_job` / `release_bot_job` (docs/process.md#bot-job) on real processes: this test
//! binary re-runs itself as a helper that joins the bot job, so the job never holds the test
//! runner (a release would kill other tests' children).

use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use common::process::{join_bot_job, process_snapshot, release_bot_job};

const HELPER: &str = "SAENGHARNESS_BOT_JOB_HELPER";

fn ping() -> std::process::Child {
    Command::new("ping")
        .args(["-n", "60", "127.0.0.1"])
        .stdout(Stdio::null())
        .spawn()
        .expect("ping")
}

fn alive(pid: u32) -> bool {
    process_snapshot().iter().any(|entry| entry.pid == pid)
}

fn wait_for(limit: Duration, mut done: impl FnMut() -> bool) -> bool {
    let until = Instant::now() + limit;
    while Instant::now() < until {
        if done() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    done()
}

/// The helper: in the bot job, one child before the release (the old bot's) and one after (the
/// successor's stand-in); prints both pids and what the release killed, then exits.
#[test]
#[allow(
    clippy::zombie_processes,
    reason = "the outer test checks and kills both children"
)]
fn helper() {
    if std::env::var_os(HELPER).is_none() {
        return;
    }
    assert!(join_bot_job(), "bot job not joined");
    assert!(join_bot_job(), "a second join must reuse the bot job");
    let old = ping();
    let killed = release_bot_job();
    let successor = ping();
    println!(
        "pids old={} successor={} killed={killed:?}",
        old.id(),
        successor.id()
    );
}

#[cfg(windows)]
#[test]
fn a_release_kills_the_old_children_and_lets_the_successor_outlive_the_bot() {
    let mut helper = Command::new(std::env::current_exe().expect("exe"))
        .args(["--exact", "process_bot_job::helper", "--nocapture"])
        .env(HELPER, "1")
        .stdout(Stdio::piped())
        .spawn()
        .expect("helper");
    let mut line = String::new();
    // Read up to the pids line only: the successor inherits the helper's stdout pipe, so EOF
    // waits for it. The reader stays open until the helper exits (a closed pipe fails it).
    // Match by substring, never by line start: with `RUST_TEST_THREADS=1` (the coverage
    // gate's serial mode, inherited by the helper) libtest prints its `test <name> ... `
    // prefix first, so the pids text lands mid-line and a `starts_with("pids ")` match
    // never fires (the loop then read to EOF for the successor ping's whole lifetime).
    let mut lines = BufReader::new(helper.stdout.take().expect("stdout")).lines();
    for next in lines.by_ref() {
        let next = next.expect("line");
        if next.contains("pids old=") {
            line = next;
            break;
        }
    }
    assert!(helper.wait().expect("wait").success(), "helper failed");
    drop(lines);
    let field = |name: &str| -> u32 {
        line.split_whitespace()
            .find_map(|part| part.strip_prefix(&format!("{name}=")))
            .and_then(|value| value.parse().ok())
            .unwrap_or_else(|| panic!("no {name} in {line:?}"))
    };
    let (old, successor) = (field("old"), field("successor"));
    assert!(
        line.contains(&format!("killed=[{old}]")),
        "the release killed something else: {line}"
    );
    assert!(
        wait_for(Duration::from_secs(5), || !alive(old)),
        "old child {old} alive"
    );
    // The helper (the old bot) is gone; its job must not have taken the successor with it.
    std::thread::sleep(Duration::from_millis(500));
    let outlived = alive(successor);
    let _ = Command::new("taskkill")
        .args(["/F", "/PID", &successor.to_string()])
        .output();
    assert!(outlived, "successor {successor} died with the old bot");
}
