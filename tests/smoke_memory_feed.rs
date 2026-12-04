//! Live smoke: the memory feed end to end. A real claude haiku turn's stdout becomes the job
//! trace (`TraceCapture`), `Feed::after_turn` records experience and queues observer rows, and
//! the real observer chain (`build_links`: claude CLI first) drains the queue into observations
//! and summaries. Data dir is a temp dir: the feed never opens a DB outside it.
//! Needs `claude` on PATH (or env `CLAUDE_COMMAND`) and a logged-in account; costs one haiku
//! turn plus the observer calls. Run: `cargo test --test all smoke_memory_feed:: -- --ignored
//! --nocapture` (docs/dev-scripts.md#smoke).

use std::io::Read;
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bot::memory_feed::{Feed, FinishedTurn, TraceCapture};
use bot::runner::RunHooks;
use common::process::{ConsoleMode, Program, ProgramInputs, SpawnSpec, std_command};
use memory::observer::{Observer, ObserverConfig, SystemClock, build_links};

const TIMEOUT: Duration = Duration::from_secs(300);
const PROMPT: &str = "Read calc.py with the Read tool, then say in one sentence what bug \
                      `average` has. Do not edit anything.";

/// Runs one claude turn in `repo`; returns its stream-json stdout.
fn claude_turn(inputs: &ProgramInputs, repo: &std::path::Path) -> String {
    let args = [
        "-p",
        "--output-format",
        "stream-json",
        "--verbose",
        "--model",
        "haiku",
        // `=`: the flag is variadic, a separate value would swallow the prompt.
        "--allowedTools=Read",
        PROMPT,
    ];
    let spec = SpawnSpec {
        program: &Program::Claude,
        inputs,
        args: args.into_iter().map(Into::into).collect(),
        cwd: Some(repo.to_path_buf()),
        console: ConsoleMode::NoWindow,
        show_tool_consoles: false,
    };
    let mut child = std_command(&spec)
        .expect("claude CLI not found: put it on PATH or set CLAUDE_COMMAND")
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdout = child.stdout.take().unwrap();
    let reader = std::thread::spawn(move || {
        let mut text = String::new();
        let _ = stdout.read_to_string(&mut text);
        text
    });
    let start = Instant::now();
    while child.try_wait().unwrap().is_none() {
        if start.elapsed() > TIMEOUT {
            let _ = child.kill();
            panic!("claude did not finish in {TIMEOUT:?}");
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    reader.join().unwrap()
}

fn count(feed: &Feed, sql: &str) -> i64 {
    feed.queue()
        .with(|c| c.query_row(sql, [], |r| r.get(0)).unwrap())
}

#[test]
#[ignore = "live: real claude CLI + account; run with --ignored"]
fn real_turn_feeds_experience_and_the_observer_drains_into_observations() {
    let tmp = tempfile::tempdir().unwrap();
    let (repo, data) = (tmp.path().join("repo"), tmp.path().join("data"));
    for dir in [&repo, &data] {
        std::fs::create_dir_all(dir).unwrap();
    }
    std::fs::write(
        repo.join("calc.py"),
        "def average(values):\n    return sum(values) / (len(values) - 1)\n",
    )
    .unwrap();
    let settings = common::config::load(&data.join("config.toml"), |_| None).unwrap();
    let feed = Feed::open(
        &data.join("saengharness.db"),
        &[memory::MIGRATIONS],
        &settings,
        data.join("traces"),
    )
    .unwrap();
    let inputs = ProgramInputs {
        claude_command: std::env::var("CLAUDE_COMMAND").ok(),
        ..ProgramInputs::default()
    };

    let stream = claude_turn(&inputs, &repo);
    let (stdout, stderr) = (data.join("job_s1.stdout"), data.join("job_s1.stderr"));
    std::fs::write(&stdout, &stream).unwrap();
    TraceCapture {
        traces_dir: Some(feed.traces_dir()),
        job: Some("s1"),
    }
    .before_cleanup(&stdout, &stderr);
    let repo_path = repo.to_string_lossy().into_owned();
    // The turn's real token record, as the ledger row hands it to the experience row.
    let usage = bot::turn_usage::TurnUsage::from_claude(&bot::claude::stream::parse_claude_result(
        &stream, "",
    ));
    let tokens = bot::turn_usage::Row {
        tokens: usage.tokens,
        calls: usage.calls,
        ..Default::default()
    }
    .token_record();
    feed.after_turn(&FinishedTurn {
        job_id: "s1",
        channel: 42,
        backend: "claude",
        prompt: PROMPT,
        result: "done",
        error: false,
        repo: Some(&repo_path),
        new_thread: true,
        attempt: 0,
        verified: None,
        state: Default::default(),
        tokens: tokens.clone(),
    });
    let queued = count(
        &feed,
        "SELECT COUNT(*) FROM memory_queue WHERE kind = 'observe'",
    );

    // `~/.claude` (account 1 has no env), as the bot's `env_for` gives it.
    let links = build_links(
        &settings,
        &inputs,
        &data.join("observer"),
        Arc::new(Vec::new),
    )
    .unwrap();
    let observer = Observer::new(
        links,
        Arc::new(SystemClock),
        ObserverConfig::from_settings(&settings),
    );
    let rt = tokio::runtime::Runtime::new().unwrap();
    let steps = rt.block_on(async {
        let (start, mut steps) = (Instant::now(), Vec::new());
        while let Some(step) = feed.queue().run_one(&observer).await.unwrap() {
            steps.push(format!("{step:?}"));
            assert!(
                start.elapsed() < TIMEOUT * 2,
                "queue not drained: {steps:?}"
            );
        }
        steps
    });

    let (pending, running, failed) = feed.queue().counts().unwrap();
    let experience = count(
        &feed,
        "SELECT COUNT(*) FROM experience WHERE status = 'done' \
         AND json_extract(tokens, '$.cache_read') IS NOT NULL",
    );
    let registry = count(
        &feed,
        "SELECT COUNT(*) FROM registry_turns WHERE json_extract(tokens, '$.input') IS NOT NULL",
    );
    let observations = count(&feed, "SELECT COUNT(*) FROM observations");
    let summaries = count(&feed, "SELECT COUNT(*) FROM summaries");
    let report = format!(
        "stream {} bytes, {} tool_use, queued observe {queued}, steps {steps:?}, left {pending}/{running}/{failed}, \
         experience {experience}, registry {registry}, tokens {tokens}, observations {observations}, summaries {summaries}",
        stream.len(),
        stream.matches("\"tool_use\"").count()
    );
    println!("{report}");
    assert!(
        feed.traces_dir().join("job_s1.jsonl").is_file(),
        "no trace: {report}"
    );
    assert!(queued >= 1, "trace held no tool call: {report}");
    assert_eq!((experience, registry), (1, 1), "{report}");
    assert_eq!((pending, running, failed), (0, 0, 0), "{report}");
    assert!(
        observations + summaries >= 1,
        "observer stored nothing: {report}"
    );
}

/// 2026-10-27: the observer's claude link runs on the account its env names (the bot hands
/// `Accounts::env_for(effective_dir)`), not on `~/.claude`. One real haiku call on the first
/// `~/.claude-N` with credentials; that dir's `.claude.json` (rewritten by every CLI run) must
/// move. Run: `cargo test --test all smoke_memory_feed::the_observer -- --ignored --nocapture`.
#[test]
#[ignore = "live: real claude CLI + a ~/.claude-N account; run with --ignored"]
fn the_observer_claude_link_runs_on_the_account_it_is_handed() {
    use memory::observer::{ClaudeLink, Link};
    let home = std::path::PathBuf::from(std::env::var("USERPROFILE").expect("USERPROFILE"));
    let dir = (2..30)
        .map(|n| home.join(format!(".claude-{n}")))
        .find(|d| d.join(".credentials.json").is_file())
        .expect("a ~/.claude-N account with credentials");
    let state = dir.join(".claude.json");
    let before = std::fs::metadata(&state).and_then(|m| m.modified()).ok();
    let tmp = tempfile::tempdir().unwrap();
    let inputs = ProgramInputs {
        claude_command: std::env::var("CLAUDE_COMMAND").ok(),
        ..ProgramInputs::default()
    };
    let env = vec![(
        "CLAUDE_CONFIG_DIR".to_string(),
        dir.to_string_lossy().into_owned(),
    )];
    let link = ClaudeLink::new(inputs, tmp.path(), TIMEOUT, Arc::new(move || env.clone())).unwrap();
    let started = Instant::now();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let out = rt.block_on(link.call("Reply with the single word PONG.", "ping"));
    let after = std::fs::metadata(&state).and_then(|m| m.modified()).ok();
    println!(
        "account {} ({:.1} s): {out:?}; .claude.json {before:?} -> {after:?}",
        dir.display(),
        started.elapsed().as_secs_f64()
    );
    let text = out.expect("observer claude call");
    assert!(text.to_uppercase().contains("PONG"), "{text}");
    assert!(after > before, "the CLI did not run on {}", dir.display());
}
