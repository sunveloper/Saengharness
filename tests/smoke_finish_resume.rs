//! Live smoke S5.42 (docs/smoke-checks.md, docs/runner.md finish grace): a resumed claude turn
//! whose session left a background task. Job 234cd7e4: on `--resume` the claude CLI reports the
//! stopped task with a `result` (num_turns 0) before the real turn's `system`/`init`; the finish
//! detector fired on it and the grace killed the real turn, so the reply was empty. Turn 1 (real
//! claude CLI through `Backends::run`, `--model haiku`, owner's default login) starts a
//! background `ping` and is tree-killed at its finish event (task still running); turn 2 resumes and runs a ~7 s foreground `ping` with `finish_grace`
//! cut to 3 s. Asserts: turn 2's stdout holds a `result` before a later `init` (the repro
//! happened), turn 2 ends `RunEnd::Exited` (no grace kill), its reply is `TWO`. No Discord.
//! S5.43: one turn starts a ~19 s background `ping` with `finish_grace` 3 s; the CLI outlives
//! its `result` until the stream reports the task set empty (no grace kill mid-task).
//! Run: `cargo test --test all smoke_finish_resume:: -- --ignored --nocapture`.

use crate::models_fake;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bot::backends::{AccountEnv, Backends, Deps};
use bot::job_phase::JobPhases;
use bot::kill_job::JobProcs;
use bot::model_resolve::CLAUDE;
use bot::runner::{RunEnd, run_cli};
use bot::session::SessionStore;
use bot::session::pending::Pending;
use bot::session::rules::Rules;
use bot::watch::Snapshots;
use common::config;

const CID: u64 = 5125;

struct NoAccounts;

impl AccountEnv for NoAccounts {
    fn env_for(&self, _dir: &str) -> Vec<(String, String)> {
        Vec::new()
    }
    fn account_label(&self, _dir: &str) -> String {
        String::new()
    }
}

/// Line index of the first `result` event and of the last `system`/`init` event.
fn result_then_init(stdout: &str) -> (Option<usize>, Option<usize>) {
    let mut result = None;
    let mut init = None;
    for (i, line) in stdout.lines().enumerate() {
        let Ok(ev) = serde_json::from_str::<serde_json::Value>(line.trim()) else {
            continue;
        };
        match (ev["type"].as_str(), ev["subtype"].as_str()) {
            (Some("result"), _) if result.is_none() => result = Some(i),
            (Some("system"), Some("init")) => init = Some(i),
            _ => {}
        }
    }
    (result, init)
}

struct KillAfterFinish<'a> {
    inner: &'a mut dyn bot::runner::RunHooks,
    on: bool,
}

impl bot::runner::RunHooks for KillAfterFinish<'_> {
    fn on_spawn(&mut self, pid: u32, exe: &std::path::Path) {
        self.inner.on_spawn(pid, exe);
    }
    fn on_poll(&mut self, tick: &bot::runner::Tick<'_>) -> bot::runner::Verdict {
        if self.on && tick.finished {
            return bot::runner::Verdict::Kill("smoke: turn 1 done".into());
        }
        self.inner.on_poll(tick)
    }
    fn before_cleanup(&mut self, out: &std::path::Path, err: &std::path::Path) {
        self.inner.before_cleanup(out, err);
    }
}

type Runs = Arc<Mutex<Vec<(RunEnd, String)>>>;

/// Real `Backends` over a temp dir; every `run_cli` gets `grace` and records its end and stdout.
/// `kill_first`: the first run is tree-killed once its finish event shows (an owner `!kill`
/// with a background task still running), so the session keeps a stopped task.
fn backends(tmp: &std::path::Path, grace: Duration, kill_first: bool) -> (Backends, Runs) {
    let kill_first = Arc::new(AtomicBool::new(kill_first));
    let map: HashMap<String, String> = [("CLAUDE_FLAGS", "--model haiku")]
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .into();
    let settings = config::load(&tmp.join("config.toml"), move |k| map.get(k).cloned()).unwrap();
    let db = || common::store::open(&tmp.join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let sessions = Arc::new(SessionStore::new(tmp, CLAUDE, db()));
    let e = models_fake::blank();
    let runs: Runs = Arc::default();
    let spawn = {
        let runs = runs.clone();
        Arc::new(
            move |mut spec: bot::runner::RunSpec,
                  procs: &JobProcs,
                  hooks: &mut dyn bot::runner::RunHooks| {
                spec.limits.finish_grace = grace;
                let mut hooks = KillAfterFinish {
                    inner: hooks,
                    on: kill_first.swap(false, Ordering::SeqCst),
                };
                let out = run_cli(spec, procs, &mut hooks);
                if let Ok(o) = &out {
                    runs.lock().unwrap().push((o.end.clone(), o.stdout.clone()));
                }
                out
            },
        )
    };
    let backends = Backends::new(Deps {
        settings: Arc::new(settings),
        sessions: sessions.clone(),
        models: Arc::new(e.models),
        accounts: Arc::new(NoAccounts),
        rules: Arc::new(Rules::new(tmp.into(), tmp.join("home"), false, "", "")),
        procs: Arc::new(JobProcs::default()),
        phases: Arc::new(JobPhases::new()),
        snapshots: Arc::new(Snapshots::default()),
        pending: Arc::new(Pending::new(db())),
        exe: env!("CARGO_BIN_EXE_saengharness").into(),
        home: tmp.join("home"),
        ctx_db: tmp.join("ctx.db"),
        lounge_url: String::new(),
        spawn,
        memory: None,
        inject: None,
        feed: None,
    });

    (backends, runs)
}

#[test]
#[ignore = "live: two real claude CLI turns; run with --ignored"]
fn resumed_turn_after_a_background_task_is_not_grace_killed() {
    let tmp = tempfile::tempdir().unwrap();
    let (backends, runs) = backends(tmp.path(), Duration::from_secs(3), true);
    let started = Instant::now();
    let first = backends.run(
        CLAUDE,
        "Use the Bash tool with run_in_background set to true to run `ping -n 300 -w 1000 127.0.0.1`. \
         Do not wait for it. Then reply with exactly: STARTED",
        CID,
        "smoke-s5-42-a",
    );
    println!("turn 1 in {} ms: {first:?}", started.elapsed().as_millis());

    let turn2 = Instant::now();
    let reply = backends.run(
        CLAUDE,
        "Use the Bash tool to run `ping -n 8 -w 1000 127.0.0.1` in the foreground and wait for it. \
         Then reply with exactly: TWO",
        CID,
        "smoke-s5-42-b",
    );
    println!("turn 2 in {} ms: {reply:?}", turn2.elapsed().as_millis());
    let runs = runs.lock().unwrap();
    let (end, stdout) = runs.last().expect("turn 2 ran no CLI");
    let (result, init) = result_then_init(stdout);
    println!("turn 2 end {end:?}, first result line {result:?}, last init line {init:?}");
    assert!(
        result.zip(init).is_some_and(|(r, i)| r < i),
        "no result before a later init: the CLI did not reproduce job 234cd7e4\n{stdout}"
    );
    assert_eq!(*end, RunEnd::Exited, "turn 2 grace-killed");
    assert!(reply.contains("TWO"), "turn 2 reply: {reply:?}");
    println!("--- total {:.1}s", started.elapsed().as_secs_f64());
}

#[test]
#[ignore = "live: a real claude CLI turn; run with --ignored"]
fn a_running_background_task_holds_the_grace_kill() {
    // S5.43, 2026-10-29: the CLI sends `result`, then stays alive for its background task; the
    // grace kill took sub agents and `run_in_background` shells 60 s after every answer.
    let tmp = tempfile::tempdir().unwrap();
    let (backends, runs) = backends(tmp.path(), Duration::from_secs(3), false);
    let started = Instant::now();
    let reply = backends.run(
        CLAUDE,
        "Use the Bash tool with run_in_background set to true to run `ping -n 20 -w 1000 127.0.0.1`.          Do not wait for it. Then reply with exactly: STARTED",
        CID,
        "smoke-s5-43",
    );
    let took = started.elapsed();
    println!("turn in {} ms: {reply:?}", took.as_millis());
    let runs = runs.lock().unwrap();
    let (end, stdout) = runs.last().expect("no CLI ran");
    let ended = stdout.lines().any(|l| {
        serde_json::from_str::<serde_json::Value>(l.trim()).is_ok_and(|ev| {
            ev["subtype"] == "background_tasks_changed"
                && ev["tasks"].as_array().is_some_and(Vec::is_empty)
        })
    });
    println!("end {end:?}, task ended in stream {ended}");
    // The reply is the CLI's follow-up turn on the task notification, after STARTED.
    assert!(
        stdout.contains("STARTED"),
        "no STARTED answer
{stdout}"
    );
    assert!(
        ended,
        "the background task never finished in the stream
{stdout}"
    );
    assert!(
        took >= Duration::from_secs(15),
        "killed while the task ran: {took:?}"
    );
}
