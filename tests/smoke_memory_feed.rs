//! Live smoke: the memory feed end to end. A real claude haiku turn's stdout becomes the job
//! trace (`TraceCapture`), `Feed::after_turn` records experience and, with no
//! `SAENGHARNESS_OBS` marker, one raw observation (`memory::obs::record_turn`, no observer LLM).
//! Data dir is a temp dir: the feed never opens a DB outside it.
//! Needs `claude` on PATH (or env `CLAUDE_COMMAND`) and a logged-in account; costs one haiku
//! turn. Run: `cargo test --test all smoke_memory_feed:: -- --ignored
//! --nocapture` (docs/dev-scripts.md#smoke).

use std::io::Read;
use std::process::Stdio;
use std::time::{Duration, Instant};

use bot::memory_feed::{Feed, FinishedTurn, TraceCapture};
use bot::runner::RunHooks;
use common::process::{ConsoleMode, Program, ProgramInputs, SpawnSpec, std_command};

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
    feed.with(|c| c.query_row(sql, [], |r| r.get(0)).unwrap())
}

#[test]
#[ignore = "live: real claude CLI + account; run with --ignored"]
fn real_turn_feeds_experience_and_records_its_observation() {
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
        obs: memory::obs::Obs::Missing,
    });
    let tool_uses = count(&feed, "SELECT COUNT(*) FROM tool_uses");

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
        "stream {} bytes, {} tool_use, tool_uses rows {tool_uses}, \
         experience {experience}, registry {registry}, tokens {tokens}, observations {observations}, summaries {summaries}",
        stream.len(),
        stream.matches("\"tool_use\"").count()
    );
    println!("{report}");
    assert!(
        feed.traces_dir().join("job_s1.jsonl").is_file(),
        "no trace: {report}"
    );
    assert!(tool_uses >= 1, "trace held no tool call: {report}");
    assert_eq!((experience, registry), (1, 1), "{report}");
    // Missing marker + >= 1 tool call = one raw record, no summary.
    assert!(observations >= 1, "no raw observation: {report}");
}
