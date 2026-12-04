//! Live smoke S9.25 (docs/smoke-checks.md, docs/logging.md#exit-trace): a real child process
//! boots `bot::exit_trace` on a temp bot.db. Killed hard (TerminateProcess, as Task Manager, a
//! closed kill-on-close job or `taskkill /F`): the next boot reads `Unclean` with that child's
//! heartbeat. Exited through `clean_exit`: the next boot reads `Clean`.
//! Run: `cargo test --test all -- --ignored --exact smoke_exit_trace::a_killed_run_reads_unclean_at_the_next_boot`.

use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::time::Instant;

use bot::exit_trace::{CLEAN_EXIT, ExitTrace, HEARTBEAT, Previous};
use bot::loop_runs::LoopRuns;

const PROBE: &str = "SMOKE_EXIT_TRACE_DB";
const MODE: &str = "SMOKE_EXIT_TRACE_MODE";
const NAME: &str = "smoke_exit_trace::a_killed_run_reads_unclean_at_the_next_boot";

fn trace(db: &std::path::Path) -> ExitTrace {
    ExitTrace::new(LoopRuns::new(
        common::store::open(db, &[bot::MIGRATIONS]).expect("open bot.db"),
    ))
}

fn child(db: &std::path::Path, mode: &str) -> std::process::Child {
    Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", NAME, "--nocapture"])
        .env(PROBE, db)
        .env(MODE, mode)
        .stdout(Stdio::piped())
        .spawn()
        .expect("probe spawn")
}

/// Returns the probe's stdout, kept open: a closed pipe fails the probe's later prints.
fn wait_booted(probe: &mut std::process::Child) -> BufReader<std::process::ChildStdout> {
    let mut out = BufReader::new(probe.stdout.take().expect("stdout"));
    let mut line = String::new();
    while out.read_line(&mut line).expect("probe line") > 0 {
        if line.contains("probe: booted") {
            return out;
        }
        line.clear();
    }
    panic!("probe ended before boot");
}

#[test]
#[ignore = "live: spawns a real child process and kills it"]
fn a_killed_run_reads_unclean_at_the_next_boot() {
    if let Ok(db) = std::env::var(PROBE) {
        let trace = trace(db.as_ref());
        // The real Win32 console ctrl handler, registered in a real process.
        bot::exit_trace::log_console_ctrl();
        trace.boot();
        println!("probe: booted");
        if std::env::var(MODE).as_deref() == Ok("clean") {
            trace.clean_exit();
            return;
        }
        std::thread::sleep(std::time::Duration::from_secs(60));
        return;
    }
    let started = Instant::now();
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("bot.db");
    let mut killed = child(&db, "kill");
    wait_booted(&mut killed);
    // TerminateProcess: no drop, no shutdown path runs.
    killed.kill().expect("hard kill");
    killed.wait().expect("wait");
    let beat = LoopRuns::new(common::store::open(&db, &[bot::MIGRATIONS]).unwrap())
        .last(HEARTBEAT)
        .expect("the killed run's heartbeat");
    assert_eq!(
        trace(&db).boot(),
        Previous::Unclean {
            last_heartbeat: beat
        }
    );
    println!("killed run: unclean, last heartbeat {beat}");
    // That boot left its own heartbeat; a run that exits through clean_exit reads clean.
    let mut clean = child(&db, "clean");
    let mut rest = String::new();
    std::io::Read::read_to_string(&mut wait_booted(&mut clean), &mut rest).expect("drain");
    assert!(clean.wait().expect("wait").success(), "{rest}");
    let runs = LoopRuns::new(common::store::open(&db, &[bot::MIGRATIONS]).unwrap());
    let (beat, exit) = (
        runs.last(HEARTBEAT).unwrap(),
        runs.last(CLEAN_EXIT).unwrap(),
    );
    assert!(
        exit >= beat,
        "clean_exit row {exit} older than heartbeat {beat}"
    );
    assert_eq!(trace(&db).boot(), Previous::Clean);
    println!("clean run: clean; {:.2} s", started.elapsed().as_secs_f64());
}
