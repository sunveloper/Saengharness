//! Live smoke: a prompt that names old job ids carries every named job's memory into a real
//! backend turn (owner 2026-11-15: several ids in one prompt, each gets its block). A temp db
//! holds two `registry_turns` rows and their threads' transcripts, `MemoryInject` builds the
//! suffix, and a real claude haiku turn answers from it: the blocker id only each old turn's
//! answer names comes back, in the order the prompt named the jobs.
//! Needs `claude` on PATH (or env `CLAUDE_COMMAND`) and a logged-in account; costs one haiku
//! turn. Run: `cargo test --test all smoke_job_memory:: -- --ignored --nocapture`
//! (docs/dev-scripts.md#smoke).

use std::io::Read;
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bot::memory_inject::{MemoryInject, Turn};
use common::config::Settings;
use common::process::{ConsoleMode, Program, ProgramInputs, SpawnSpec, std_command};
use memory::job_memory::job_refs;

const TIMEOUT: Duration = Duration::from_secs(180);
/// Per job: its id, its thread, and the blocker id only its recorded answer names.
const JOBS: [(&str, i64, &str); 2] = [
    ("269c5140", 1_568_000_000_000, "ORCHID-42"),
    ("7f3e9a01", 1_568_000_000_001, "LOTUS-7"),
];
const PROMPT: &str = "Answer only from the job memory blocks below. Reply with the blocker id \
                      of job 269c5140, then the blocker id of job 7f3e9a01, separated by one \
                      space, and nothing else.";

fn settings(dir: &Path) -> Arc<Settings> {
    Arc::new(common::config::load(&dir.join("config.toml"), |_| None).unwrap())
}

/// Runs one claude turn with `prompt` in `repo`; returns its stream-json stdout.
fn claude_turn(inputs: &ProgramInputs, repo: &Path, prompt: &str) -> String {
    let args = [
        "-p",
        "--output-format",
        "stream-json",
        "--verbose",
        "--model",
        "haiku",
        "--allowedTools=Read",
        prompt,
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

#[test]
#[ignore = "live: real claude CLI + account; run with --ignored"]
fn a_prompt_naming_jobs_puts_every_jobs_memory_in_a_real_turn() {
    let tmp = tempfile::tempdir().unwrap();
    let (repo, data) = (tmp.path().join("repo"), tmp.path().join("data"));
    for dir in [&repo, &data] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let db = data.join("saengharness.db");
    let inject = MemoryInject::open(&db, settings(&data)).unwrap();
    {
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.execute_batch(bot::session::transcript::SCHEMA)
            .unwrap();
        for (id, channel, sigil) in JOBS {
            let answer = format!("blocked by {sigil}: the parser test never finished");
            conn.execute(
                "INSERT INTO registry_turns (job_id, channel_id, repo_key, backend, status, ts,
                 prompt, result, is_new_thread, followup_attempt, repo_map_chars,
                 carryover_chars, memory_chars, usable_for_instruction, signature, created_at,
                 updated_at)
                 VALUES (?1, ?2, 'git:github.com/acme/app', 'claude', 'error', 1699963200,
                 'fix the parser', ?3, 0, 0, 0, 0, 0, 0, 's', 1, 1)",
                rusqlite::params![id, channel, answer],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO transcript (channel_id, backend, prompt, result, timestamp)
                 VALUES (?1, 'claude', 'fix the parser', ?2, 1.0)",
                rusqlite::params![channel, format!("blocked by {sigil}")],
            )
            .unwrap();
        }
    }

    let ids = job_refs(PROMPT);
    assert_eq!(ids, [JOBS[0].0, JOBS[1].0], "both named jobs, in order");
    let turn = Turn {
        channel_id: 7,
        prompt: PROMPT,
        new_thread: false,
        repo: None,
        muted_at: None,
        unfinished: &[],
        jobs: &ids,
        session_block: "",
    };
    let suffix = inject.turn_suffix(&turn, &|_| {});
    for (id, _, sigil) in JOBS {
        assert!(
            suffix.contains(&format!("## Job `{id}`")) && suffix.contains(sigil),
            "the injected blocks carry job {id}'s answer: {suffix}"
        );
    }

    let inputs = ProgramInputs {
        claude_command: std::env::var("CLAUDE_COMMAND").ok(),
        ..ProgramInputs::default()
    };
    let stream = claude_turn(&inputs, &repo, &format!("{PROMPT}\n\n{suffix}"));
    let reply = bot::claude::stream::parse_claude_result(&stream, "").reply;
    println!("suffix {} chars; reply {reply:?}", suffix.chars().count());
    let (first, second) = (reply.find(JOBS[0].2), reply.find(JOBS[1].2));
    assert!(
        matches!((first, second), (Some(a), Some(b)) if a < b),
        "the real turn answered from both jobs' memory, in order: {reply:?}"
    );
    // A prompt without an id injects no job block.
    assert!(job_refs("fix the parser").is_empty());
}
