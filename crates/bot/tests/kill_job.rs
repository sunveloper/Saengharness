//! `!kill` and the 💀 button's shared kill path.
//!
//! The Discord halves (`_handle_kill_command`, `KillJobView`, defer-before-kill) are wave-2
//! wiring; these cases drive `kill_jobs` with an injected kill fn. `running` = the caller's job map filtered to this thread's
//! running jobs, so the "finished job" and "other thread" cases are the empty slice.

use std::cell::RefCell;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bot::kill_job::{
    JobProcs, KillReport, check_label, is_error_result, kill_jobs, kill_leftover_text,
    kill_no_job_text, kill_no_pid_text, kill_reply_text, owner_killed_answered_result,
    owner_killed_result, retry_wait_label,
};

const JOB_ID: &str = "jobaaaa";
const OTHER_JOB_ID: &str = "jobbbbb";

fn ids(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

/// `kill_jobs` with a recording kill fn answering `ok`.
fn run(
    procs: &JobProcs,
    running: &[&str],
    cancelled: Vec<String>,
    ok: bool,
) -> (KillReport, Vec<u32>) {
    let killed = RefCell::new(Vec::new());
    let report = kill_jobs(procs, &ids(running), cancelled, |pid| {
        killed.borrow_mut().push(pid);
        ok
    });
    (report, killed.into_inner())
}

#[test]
fn command_without_running_job_says_so() {
    let procs = JobProcs::default();
    let (report, _) = run(&procs, &[], Vec::new(), true);
    assert!(kill_reply_text(&report).contains("ไม่มีงานกำลังรันในเธรดนี้"));
}

#[test]
fn job_in_another_thread_does_not_count() {
    let procs = JobProcs::default();
    procs.children.set_job(OTHER_JOB_ID, 4242);
    let (report, killed) = run(&procs, &[], Vec::new(), true);
    assert_eq!(kill_reply_text(&report), kill_no_job_text());
    assert!(killed.is_empty());
}

#[test]
fn command_kills_only_this_channels_job() {
    let procs = JobProcs::default();
    procs.children.set_job(JOB_ID, 1111);
    procs.children.set_job(OTHER_JOB_ID, 2222);
    let (report, killed) = run(&procs, &[JOB_ID], Vec::new(), true);
    assert_eq!(killed, vec![1111]);
    let out = kill_reply_text(&report);
    assert!(out.contains(JOB_ID) && out.contains("pid 1111"), "{out}");
}

#[test]
fn command_kill_reply_offers_new_prompt() {
    let procs = JobProcs::default();
    procs.children.set_job(JOB_ID, 1111);
    let (report, _) = run(&procs, &[JOB_ID], Vec::new(), true);
    assert_eq!(
        kill_reply_text(&report),
        "🔴 สั่ง kill แล้ว: `jobaaaa` (pid 1111) — ส่ง prompt ใหม่ได้เลย"
    );
}

#[test]
fn command_kill_flags_tree_that_survived() {
    let procs = JobProcs::default();
    procs.children.set_job(JOB_ID, 1111);
    let (report, _) = run(&procs, &[JOB_ID], Vec::new(), false);
    let out = kill_reply_text(&report);
    assert!(
        out.contains("pid 1111") && out.contains(kill_leftover_text()),
        "{out}"
    );
}

#[test]
fn command_kill_confirmed_tree_has_no_warning() {
    let procs = JobProcs::default();
    procs.children.set_job(JOB_ID, 1111);
    let (report, _) = run(&procs, &[JOB_ID], Vec::new(), true);
    assert!(!kill_reply_text(&report).contains(kill_leftover_text()));
}

#[test]
fn running_job_without_pid_warns() {
    let procs = JobProcs::default();
    let (report, killed) = run(&procs, &[JOB_ID], Vec::new(), true);
    assert!(killed.is_empty());
    assert!(kill_reply_text(&report).contains("ไม่พบ process"));
}

#[test]
fn kill_channel_jobs_reports_missing_pid() {
    let procs = JobProcs::default();
    let (report, _) = run(&procs, &[JOB_ID], Vec::new(), true);
    assert!(report.any_running && report.any_pid_missing && report.killed.is_empty());
}

#[test]
fn kill_channel_jobs_without_running_job_reports_false() {
    let procs = JobProcs::default();
    let (report, _) = run(&procs, &[], Vec::new(), true);
    assert!(!report.any_running && !report.any_pid_missing && report.killed.is_empty());
}

#[test]
fn killed_and_missing_pid_both_show() {
    // One job killed, another still before its spawn: success line plus the warning.
    let procs = JobProcs::default();
    procs.children.set_job(JOB_ID, 1111);
    let (report, _) = run(&procs, &[JOB_ID, OTHER_JOB_ID], Vec::new(), true);
    assert_eq!(
        kill_reply_text(&report),
        format!(
            "🔴 สั่ง kill แล้ว: `jobaaaa` (pid 1111) — ส่ง prompt ใหม่ได้เลย\n{}",
            kill_no_pid_text()
        )
    );
}

#[test]
fn cancelled_background_check_counts_as_running() {
    // The job already answered (not in `running`); its verify gate was cancelled.
    let procs = JobProcs::default();
    let (report, _) = run(&procs, &[], vec![check_label("jobC")], true);
    assert!(report.any_running);
    assert_eq!(
        kill_reply_text(&report),
        "🔴 สั่ง kill แล้ว: `jobC` (background check) — ส่ง prompt ใหม่ได้เลย"
    );
}

#[test]
fn kill_marks_the_job_as_owner_killed() {
    let procs = JobProcs::default();
    procs.children.set_job(JOB_ID, 1111);
    let marked_before_kill = RefCell::new(false);
    kill_jobs(&procs, &ids(&[JOB_ID]), Vec::new(), |_| {
        // The job thread wakes the moment the process dies: the mark must already be there.
        *marked_before_kill.borrow_mut() = procs.is_owner_killed(JOB_ID);
        true
    });
    assert!(*marked_before_kill.borrow());
    assert!(procs.pop_owner_killed(JOB_ID));
    assert!(!procs.pop_owner_killed(JOB_ID));
}

#[test]
fn unkilled_job_is_not_owner_killed() {
    assert!(!JobProcs::default().pop_owner_killed(OTHER_JOB_ID));
}

#[test]
fn kill_after_the_turn_finished_keeps_the_answer() {
    let procs = JobProcs::default();
    procs.mark_turn_finished(JOB_ID);
    let text = procs.killed_result(JOB_ID, "เสร็จแล้ว 36 passed");
    assert_eq!(
        text,
        format!("{}\n\nเสร็จแล้ว 36 passed", owner_killed_answered_result())
    );
    assert!(text.starts_with("⚠️ owner สั่ง kill หลัง backend ตอบจบแล้ว"));
    // Still an error result: no verify gate or follow-up.
    assert!(is_error_result(&text));
    // Consumed once: a later job cannot inherit the mark.
    assert!(!procs.turn_finished(JOB_ID));
}

#[test]
fn kill_mid_turn_discards_the_partial_output() {
    let procs = JobProcs::default();
    assert_eq!(
        procs.killed_result(JOB_ID, "partial reasoning..."),
        owner_killed_result()
    );
}

#[test]
fn finished_turn_with_an_error_result_still_says_killed() {
    let procs = JobProcs::default();
    procs.mark_turn_finished(JOB_ID);
    assert_eq!(
        procs.killed_result(JOB_ID, "❌ boom"),
        owner_killed_result()
    );
}

#[test]
fn turn_end_clears_the_finished_mark() {
    let procs = JobProcs::default();
    procs.mark_turn_finished(JOB_ID);
    procs.clear_turn_finished(JOB_ID);
    assert_eq!(procs.killed_result(JOB_ID, "answer"), owner_killed_result());
}

#[test]
fn error_result_prefixes() {
    for s in ["❌ x", "⚠️ x", "⏱️ x"] {
        assert!(is_error_result(s), "{s}");
    }
    assert!(!is_error_result("ok ❌"));
}

#[test]
fn a_kill_wakes_a_job_waiting_between_runs() {
    let procs = Arc::new(JobProcs::default());
    let waiter = {
        let procs = Arc::clone(&procs);
        std::thread::spawn(move || {
            let started = Instant::now();
            (
                procs.wait_between_runs(JOB_ID, Duration::from_secs(10)),
                started.elapsed(),
            )
        })
    };
    // No pid while waiting: the kill must still land, labelled as the wait.
    let deadline = Instant::now() + Duration::from_secs(5);
    let report = loop {
        let (report, pids) = run(&procs, &[JOB_ID], Vec::new(), true);
        if !report.killed.is_empty() || Instant::now() > deadline {
            assert!(pids.is_empty());
            break report;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(report.killed, vec![retry_wait_label(JOB_ID)]);
    let (killed, waited) = waiter.join().unwrap();
    assert!(killed);
    assert!(waited < Duration::from_secs(6), "waited {waited:?}");
    assert!(procs.pop_owner_killed(JOB_ID));
}

#[test]
fn an_unkilled_wait_runs_its_full_delay() {
    let procs = JobProcs::default();
    let started = Instant::now();
    assert!(!procs.wait_between_runs(JOB_ID, Duration::from_millis(150)));
    assert!(started.elapsed() >= Duration::from_millis(150));
    // Done waiting: a later kill sees no job to wake.
    let (report, _) = run(&procs, &[JOB_ID], Vec::new(), true);
    assert!(report.killed.is_empty() && report.any_pid_missing);
}
