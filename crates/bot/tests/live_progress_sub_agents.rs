//! One ⏳ card per harness sub-agent (docs/progress.md#sub-agent-cards): the events-file
//! outcome, the per-tick plan, and the loop posting, deleting and closing cards. The live run is
//! smoke S11.8.

use crate::fake;

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use bot::live_progress::sub_agents::{
    Action, ClaudeTasks, Head, Heads, Outcome, Scan, Seen, Source, SubCards, Track, finished_line,
    outcome, plan,
};
use bot::live_progress::{LiveProgress, SCHEMA, Settings};
use fake::*;
use rusqlite::Connection;
use twilight_model::id::Id;

const RUNNING: &str = concat!(
    r#"{"type":"start","agentId":"base3","messageHistoryLength":0}"#,
    "\n",
    r#"{"type":"tool_call","toolCallId":"c1","toolName":"read_files","input":{"paths":["a.rs"]}}"#,
    "\n"
);

#[test]
fn outcome_reads_the_closing_exit_line() {
    assert_eq!(outcome(RUNNING), None);
    let done = format!(
        "{RUNNING}{}\n",
        r#"{"type":"agent_exit","code":0,"killed":false}"#
    );
    assert_eq!(outcome(&done), Some(Outcome::Done));
    let failed = format!(
        "{RUNNING}{}\n{}\n",
        r#"{"type":"error","message":"provider said 400"}"#,
        r#"{"type":"agent_exit","code":2,"killed":false}"#
    );
    assert_eq!(
        outcome(&failed),
        Some(Outcome::Failed("provider said 400".into()))
    );
    let bare = format!(
        "{RUNNING}{}\n",
        r#"{"type":"agent_exit","code":5,"killed":false}"#
    );
    assert_eq!(outcome(&bare), Some(Outcome::Failed("exit code 5".into())));
    let killed = format!(
        "{RUNNING}{}\n",
        r#"{"type":"agent_exit","code":null,"killed":true}"#
    );
    assert!(matches!(outcome(&killed), Some(Outcome::Failed(_))));
    // A tail cut mid-line skips the broken line.
    assert_eq!(outcome(&done[10..]), Some(Outcome::Done));
}

#[test]
fn the_finished_line_names_the_agent() {
    let done = finished_line("a1", &Outcome::Done, true, 400).unwrap();
    assert!(done.starts_with("✅ sub agent `a1` "), "{done}");
    let long = "x".repeat(900);
    let line = finished_line("a1", &Outcome::Failed(long), false, 400).unwrap();
    assert_eq!(
        line,
        format!(
            "❌ sub agent `a1`:
```text
{}…
```",
            "x".repeat(400)
        )
    );
}

/// Owner 2026-10-31: the done line is off by default (`SUB_AGENT_DONE_NOTICE`); a failed or
/// stopped line always posts, its error in a code block cut to `SUB_AGENT_ERROR_MAX_CHARS`.
#[test]
fn the_done_line_is_opt_in_and_errors_go_in_a_code_block() {
    assert_eq!(finished_line("a1", &Outcome::Done, false, 400), None);
    let stopped = finished_line("a1", &Outcome::Failed("stopped".into()), false, 400);
    assert_eq!(
        stopped.as_deref(),
        Some(
            "❌ sub agent `a1`:
```text
stopped
```"
        )
    );
    let short = finished_line("a1", &Outcome::Failed("abcdef".into()), false, 3).unwrap();
    assert!(
        short.contains(
            "
abc…
"
        ),
        "{short}"
    );
    let fenced = finished_line("a1", &Outcome::Failed("a ``` b".into()), false, 400).unwrap();
    assert_eq!(fenced.matches("```").count(), 2, "{fenced}");
    assert!(!Settings::default().sub_agent_done_notice);
    assert_eq!(Settings::default().sub_agent_error_max, 400);
}

fn at(s: u64) -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs(s)
}

fn sc(name: &str, modified: u64, len: u64, outcome: Option<Outcome>) -> Scan {
    Scan {
        name: name.into(),
        path: name.into(),
        tail: None,
        seen: Seen {
            modified: at(modified),
            len,
        },
        outcome,
        model: None,
        effort: None,
    }
}

#[test]
fn plan_opens_new_runs_closes_ended_ones_and_skips_old_turns() {
    let since = at(100);
    let none = HashMap::new();
    // Previous turn's file: nothing; a new running file: a card.
    assert_eq!(
        plan(&none, &[sc("old", 50, 9, Some(Outcome::Done))], since),
        []
    );
    assert_eq!(
        plan(&none, &[sc("a1", 120, 9, None)], since),
        [Action::Open("a1".into())]
    );
    // Started and ended between two ticks: the line only.
    assert_eq!(
        plan(&none, &[sc("a1", 120, 9, Some(Outcome::Done))], since),
        [Action::Close("a1".into(), Outcome::Done)]
    );
    let running = HashMap::from([("a1".to_string(), Track::Running)]);
    assert_eq!(plan(&running, &[sc("a1", 130, 20, None)], since), []);
    assert_eq!(
        plan(&running, &[sc("a1", 130, 30, Some(Outcome::Done))], since),
        [Action::Close("a1".into(), Outcome::Done)]
    );
    let seen = Seen {
        modified: at(130),
        len: 30,
    };
    let done = HashMap::from([("a1".to_string(), Track::Done(seen))]);
    // Unchanged since closed: nothing; rewritten (send_message rerun): a new card.
    assert_eq!(
        plan(&done, &[sc("a1", 130, 30, Some(Outcome::Done))], since),
        []
    );
    assert_eq!(
        plan(&done, &[sc("a1", 140, 5, None)], since),
        [Action::Open("a1".into())]
    );
}

/// Done lines on (`SUB_AGENT_DONE_NOTICE = true`), so the loop tests see every close.
fn live(fake: &Arc<Fake>) -> Arc<LiveProgress> {
    live_with(
        fake,
        Settings {
            sub_agent_done_notice: true,
            ..Settings::default()
        },
    )
}

/// Ticks every 1 s (the default is 5 s): the loop tests count passes in seconds.
fn live_with(fake: &Arc<Fake>, settings: Settings) -> Arc<LiveProgress> {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(SCHEMA).unwrap();
    let settings = Settings {
        interval: Duration::from_secs(1),
        ..settings
    };
    LiveProgress::new(conn, settings, new_queue(fake))
}

fn write(dir: &Path, name: &str, text: &str) {
    let folder = dir.join("agents").join(name);
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("events.jsonl"), text).unwrap();
}

async fn tick() {
    // The loop does blocking file reads; give it real time between paused ticks.
    for _ in 0..3 {
        tokio::time::sleep(Duration::from_millis(1100)).await;
        tokio::task::yield_now().await;
    }
}

#[tokio::test(start_paused = true)]
async fn a_sub_agent_gets_a_card_then_one_line_when_it_ends() {
    let tmp = tempfile::tempdir().unwrap();
    let fake = Fake::new();
    let live = live(&fake);
    write(tmp.path(), "a1", RUNNING);
    let cards = SubCards::spawn(
        live.clone(),
        "job1".into(),
        Id::new(CHANNEL),
        Source::Harness(tmp.path().join("agents")),
        SystemTime::UNIX_EPOCH,
        Heads::default(),
    );
    tick().await;
    let card_id = {
        let state = fake.lock();
        assert_eq!(state.sent.len(), 1, "{:?}", state.sent);
        let card = &state.sent[0].1.embeds[0];
        assert_eq!(card.title, None, "no `sub agent` title");
        assert!(job_field(&state.sent[0].1).contains("A1"), "{card:?}");
        assert_eq!(live.cards().len(), 1);
        1000 + 1
    };
    write(
        tmp.path(),
        "a1",
        &format!(
            "{RUNNING}{}\n",
            r#"{"type":"agent_exit","code":0,"killed":false}"#
        ),
    );
    tick().await;
    {
        let state = fake.lock();
        assert_eq!(state.deletes, [card_id]);
        assert_eq!(state.sent.len(), 2);
        assert!(
            state.sent[1].1.content.starts_with("✅ sub agent `a1` "),
            "{}",
            state.sent[1].1.content
        );
    }
    assert!(live.cards().is_empty());
    cards.finish().await;
    assert_eq!(
        fake.lock().sent.len(),
        2,
        "a closed run posts no second line"
    );
}

/// The `⏳ Job` field of a sent card: its first line is the head's model line.
fn job_field(msg: &bot::out::Message) -> String {
    msg.embeds[0].fields[0].value.clone()
}

fn head(backend: &str, model: &str, effort: &str) -> Head {
    Head {
        summary: bot::jobs::summary::Summary {
            backend: backend.into(),
            model: Some(model.into()),
            effort: Some(effort.into()),
            ..Default::default()
        },
        meter: None,
    }
}

/// Owner 2026-11-24 (gate A): a sub agent's ⏳ card heads with the profile it runs, laid out like
/// the job card (`summary::body_lines`). A run on its own profile (`agent.json` `profile`) reads
/// the resolver's head, a run on the parent's (blank profile) the parent job's; the stored
/// `agent.json` model never wins over the resolver's.
#[tokio::test(start_paused = true)]
async fn a_sub_agent_card_heads_with_the_profile_it_runs_not_the_parents() {
    let tmp = tempfile::tempdir().unwrap();
    let fake = Fake::new();
    let live = live(&fake);
    let meta = |name: &str, profile: &str| {
        std::fs::write(
            tmp.path().join("agents").join(name).join("agent.json"),
            format!(
                r#"{{"description":"d","profile":"{profile}","model":"stored-id","agent":"base3"}}"#
            ),
        )
        .unwrap();
    };
    write(tmp.path(), "own", RUNNING);
    meta("own", "cheap");
    write(tmp.path(), "same", RUNNING);
    meta("same", "");
    let asked = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = asked.clone();
    let heads = Heads {
        parent: head("anvil", "Claude · claude-opus-5-5", "xhigh"),
        profile: Arc::new(move |p: &str, effort: Option<&str>| {
            seen.lock()
                .unwrap()
                .push((p.to_owned(), effort.map(str::to_owned)));
            Some(head(
                "anvil",
                "DeepSeek · V4 Flash",
                effort.unwrap_or("low"),
            ))
        }),
    };
    let cards = SubCards::spawn(
        live.clone(),
        "job5".into(),
        Id::new(CHANNEL),
        Source::Harness(tmp.path().join("agents")),
        SystemTime::UNIX_EPOCH,
        heads,
    );
    tick().await;
    cards.finish().await;
    let state = fake.lock();
    let first = |name: &str| {
        let msg = state
            .sent
            .iter()
            .map(|(_, m)| m)
            .find(|m| {
                job_field(m).contains(&format!("▸ {}{} ▸", &name[..1].to_uppercase(), &name[1..]))
            })
            .unwrap_or_else(|| panic!("no card for {name}: {:?}", state.sent));
        job_field(msg).lines().next().unwrap().to_owned()
    };
    assert_eq!(
        first("own"),
        "🤖 Anvil ▸ Own ▸ DeepSeek ▸ V4 Flash ▸ 🎚️ Low",
        "own profile = the resolver's head"
    );
    assert_eq!(
        first("same"),
        "🤖 Anvil ▸ Same ▸ Claude ▸ Opus 5.5 ▸ 🎚️ Extra",
        "blank profile = the parent's head"
    );
    assert_eq!(
        *asked.lock().unwrap(),
        [("cheap".to_owned(), None)],
        "resolved once, own profile only; no agent.json effort = None (the profile's own)"
    );
}

/// Contract f (docs/designs/sub-agent-model-selection.md): `agent.json` `effort` = the level the
/// child runs; the head resolver gets it and the card shows it.
#[tokio::test(start_paused = true)]
async fn a_sub_agent_card_shows_the_agent_json_effort_when_present() {
    let tmp = tempfile::tempdir().unwrap();
    let fake = Fake::new();
    let live = live(&fake);
    write(tmp.path(), "kid", RUNNING);
    std::fs::write(
        tmp.path().join("agents/kid/agent.json"),
        r#"{"description":"d","profile":"cheap","effort":"high","model":"m","agent":"coder"}"#,
    )
    .unwrap();
    let asked = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = asked.clone();
    let heads = Heads {
        parent: head("anvil", "Claude · claude-opus-5-5", "xhigh"),
        profile: Arc::new(move |p: &str, effort: Option<&str>| {
            seen.lock()
                .unwrap()
                .push((p.to_owned(), effort.map(str::to_owned)));
            Some(head(
                "anvil",
                "DeepSeek · V4 Flash",
                effort.unwrap_or("low"),
            ))
        }),
    };
    let cards = SubCards::spawn(
        live.clone(),
        "job7".into(),
        Id::new(CHANNEL),
        Source::Harness(tmp.path().join("agents")),
        SystemTime::UNIX_EPOCH,
        heads,
    );
    tick().await;
    cards.finish().await;
    let state = fake.lock();
    assert_eq!(
        job_field(&state.sent[0].1).lines().next().unwrap(),
        "🤖 Anvil ▸ Coder ▸ DeepSeek ▸ V4 Flash ▸ 🎚️ High"
    );
    assert_eq!(
        *asked.lock().unwrap(),
        [("cheap".to_owned(), Some("high".to_owned()))]
    );
}

/// A profile the resolver no longer has keeps the parent's backend with the run's stored model
/// id, no effort: never the parent's model under the child's name.
#[tokio::test(start_paused = true)]
async fn an_unresolved_sub_agent_profile_shows_the_runs_model_id_not_the_parents() {
    let tmp = tempfile::tempdir().unwrap();
    let fake = Fake::new();
    let live = live(&fake);
    write(tmp.path(), "gone", RUNNING);
    std::fs::write(
        tmp.path().join("agents/gone/agent.json"),
        r#"{"description":"d","profile":"old","model":"glm-5.3-flash","agent":"base3"}"#,
    )
    .unwrap();
    let cards = SubCards::spawn(
        live.clone(),
        "job6".into(),
        Id::new(CHANNEL),
        Source::Harness(tmp.path().join("agents")),
        SystemTime::UNIX_EPOCH,
        Heads {
            parent: head("anvil", "Claude · claude-opus-5-5", "xhigh"),
            profile: Arc::new(|_, _| None),
        },
    );
    tick().await;
    cards.finish().await;
    let state = fake.lock();
    let field = job_field(&state.sent[0].1);
    assert_eq!(
        field.lines().next().unwrap(),
        "🤖 Anvil ▸ Gone ▸ glm-5.3-flash",
        "{field}"
    );
}

#[tokio::test(start_paused = true)]
async fn the_job_end_closes_a_still_running_card_as_stopped() {
    let tmp = tempfile::tempdir().unwrap();
    let fake = Fake::new();
    let live = live(&fake);
    write(tmp.path(), "bg", RUNNING);
    let cards = SubCards::spawn(
        live.clone(),
        "job2".into(),
        Id::new(CHANNEL),
        Source::Harness(tmp.path().join("agents")),
        SystemTime::UNIX_EPOCH,
        Heads::default(),
    );
    tick().await;
    assert_eq!(fake.lock().sent.len(), 1);
    cards.finish().await;
    let state = fake.lock();
    assert_eq!(state.deletes.len(), 1);
    assert!(
        state.sent[1]
            .1
            .content
            .starts_with("❌ sub agent `bg`:\n```text\n"),
        "{}",
        state.sent[1].1.content
    );
}

#[tokio::test(start_paused = true)]
async fn progress_off_posts_no_card_but_still_the_line() {
    let tmp = tempfile::tempdir().unwrap();
    let fake = Fake::new();
    let live = live(&fake);
    live.set(Id::new(CHANNEL), false);
    write(
        tmp.path(),
        "a1",
        &format!(
            "{RUNNING}{}\n",
            r#"{"type":"agent_exit","code":0,"killed":false}"#
        ),
    );
    let cards = SubCards::spawn(
        live.clone(),
        "job3".into(),
        Id::new(CHANNEL),
        Source::Harness(tmp.path().join("agents")),
        SystemTime::UNIX_EPOCH,
        Heads::default(),
    );
    tick().await;
    cards.finish().await;
    let state = fake.lock();
    assert!(state.deletes.is_empty());
    assert_eq!(state.sent.len(), 1);
    assert!(state.sent[0].1.content.starts_with("✅ sub agent `a1` "));
}

#[tokio::test(start_paused = true)]
async fn by_default_a_done_run_only_deletes_its_card_and_a_failed_one_posts() {
    let tmp = tempfile::tempdir().unwrap();
    let fake = Fake::new();
    let live = live_with(&fake, Settings::default());
    write(tmp.path(), "ok", RUNNING);
    write(tmp.path(), "bad", RUNNING);
    let cards = SubCards::spawn(
        live.clone(),
        "job4".into(),
        Id::new(CHANNEL),
        Source::Harness(tmp.path().join("agents")),
        SystemTime::UNIX_EPOCH,
        Heads::default(),
    );
    tick().await;
    assert_eq!(fake.lock().sent.len(), 2, "one card each");
    write(
        tmp.path(),
        "ok",
        &format!(
            "{RUNNING}{}
",
            r#"{"type":"agent_exit","code":0,"killed":false}"#
        ),
    );
    write(
        tmp.path(),
        "bad",
        &format!(
            "{RUNNING}{}
{}
",
            r#"{"type":"error","message":"boom"}"#,
            r#"{"type":"agent_exit","code":1,"killed":false}"#
        ),
    );
    tick().await;
    cards.finish().await;
    let state = fake.lock();
    assert_eq!(state.deletes.len(), 2);
    let lines: Vec<&str> = state.sent[2..]
        .iter()
        .map(|(_, m)| m.content.as_str())
        .collect();
    assert_eq!(
        lines,
        ["❌ sub agent `bad`:
```text
boom
```"]
    );
}

fn fixture() -> String {
    std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/claude/stream_sub_agents.jsonl"),
    )
    .unwrap()
}

/// The first `n` lines of the recorded claude run (CLI 2.1.306, two Agent-tool sub agents).
fn first_lines(n: usize) -> String {
    fixture()
        .lines()
        .take(n)
        .map(|l| format!("{l}\n"))
        .collect()
}

#[test]
fn claude_tasks_follow_task_started_child_lines_and_notifications() {
    let tmp = tempfile::tempdir().unwrap();
    let stdout = tmp.path().join("job.out");
    let mut tasks = ClaudeTasks::new(stdout.clone());
    assert!(tasks.read().is_empty(), "no stdout yet = no sub agent");
    // Both started; B already ran its Bash call (line 10).
    std::fs::write(&stdout, first_lines(10)).unwrap();
    let scans = tasks.read();
    let names: Vec<&str> = scans.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["count A", "count B"]);
    assert!(scans.iter().all(|s| s.outcome.is_none()), "{scans:?}");
    let b = scans[1].tail.as_deref().unwrap();
    assert!(
        b.contains("exit 3") && !b.contains("ALPHA"),
        "B's card reads only B's lines: {b}"
    );
    // The rest: both notifications say completed.
    std::fs::write(&stdout, fixture()).unwrap();
    let scans = tasks.read();
    assert_eq!(
        scans.iter().map(|s| s.outcome.clone()).collect::<Vec<_>>(),
        [Some(Outcome::Done), Some(Outcome::Done)]
    );
    // A closed run stays the same: `plan` posts its line once.
    assert_eq!(tasks.read(), scans);
}

/// A claude Agent-tool run's head (owner 2026-11-24): its call's `model` alias until its own
/// assistant line names the real id (CLI 2.1.306: `message.model`, recorded 2026-11-24), the
/// call's `effort` when asked; the parent's effort only while the run is on the parent's model.
#[test]
fn a_claude_sub_agent_card_heads_with_its_own_model() {
    use bot::live_progress::sub_agents::claude_head;
    let tmp = tempfile::tempdir().unwrap();
    let stdout = tmp.path().join("job.out");
    let call = |id: &str, input: &str| {
        format!(
            r#"{{"type":"assistant","message":{{"model":"claude-haiku-5-5","content":[{{"type":"tool_use","id":"{id}","name":"Agent","input":{input}}}]}},"parent_tool_use_id":null}}"#
        )
    };
    let started = |id: &str, desc: &str| {
        format!(
            r#"{{"type":"system","subtype":"task_started","task_id":"t-{id}","tool_use_id":"{id}","description":"{desc}","task_type":"local_agent"}}"#
        )
    };
    let child = |id: &str, model: &str| {
        format!(
            r#"{{"type":"assistant","message":{{"model":"{model}","content":[{{"type":"text","text":"hi"}}]}},"parent_tool_use_id":"{id}"}}"#
        )
    };
    let lines = [
        call("u1", r#"{"description":"s","prompt":"p","model":"sonnet"}"#),
        started("u1", "s"),
        call("u2", r#"{"description":"same","prompt":"p"}"#),
        started("u2", "same"),
        call(
            "u3",
            r#"{"description":"e","prompt":"p","model":"haiku","effort":"max"}"#,
        ),
        started("u3", "e"),
    ];
    std::fs::write(&stdout, lines.join("\n") + "\n").unwrap();
    let mut tasks = ClaudeTasks::new(stdout.clone());
    let parent = head("claude", "haiku", "high");
    let line = |s: &Scan| {
        let h = claude_head(&parent, s);
        (h.summary.model, h.summary.effort)
    };
    let scans = tasks.read();
    assert_eq!(
        scans.iter().map(line).collect::<Vec<_>>(),
        [
            (Some("sonnet".into()), None),
            (Some("haiku".into()), Some("high".into())),
            (Some("haiku".into()), Some("max".into())),
        ],
        "the call's alias; the parent's effort only on the parent's model; the asked effort"
    );
    let more = [
        child("u1", "claude-sonnet-5-5"),
        child("u2", "claude-haiku-5-5"),
    ];
    std::fs::write(&stdout, lines.join("\n") + "\n" + &more.join("\n") + "\n").unwrap();
    let scans = tasks.read();
    assert_eq!(
        scans.iter().take(2).map(line).collect::<Vec<_>>(),
        [
            (Some("claude-sonnet-5-5".into()), None),
            (Some("claude-haiku-5-5".into()), Some("high".into())),
        ],
        "the run's own id; `haiku` and `claude-haiku-5-5` are the same model"
    );
}

/// The sub agent's ⏳ card prices its live tokens with its head's meter (turn + thread total)
/// and shows the meter's limit bars, like the job card.
#[tokio::test(start_paused = true)]
async fn a_sub_agent_card_prices_its_tokens_with_its_heads_meter() {
    use bot::live_progress::CardMeter;
    let tmp = tempfile::tempdir().unwrap();
    let fake = Fake::new();
    let live = live(&fake);
    let usage = r#"{"type":"usage","agentId":"base3","input":2000,"output":500,"cacheHit":0,"cacheWrite":0}"#;
    write(tmp.path(), "a1", &format!("{RUNNING}{usage}\n"));
    let mut parent = head("anvil", "DeepSeek · V4 Flash", "low");
    parent.meter = Some(CardMeter {
        cost: Arc::new(|_| Some(0.25)),
        thread_before: 1.0,
        usage: Arc::new(|| {
            Some(bot::claude::usage::Limits {
                five_hour: Some(40),
                ..Default::default()
            })
        }),
    });
    let cards = SubCards::spawn(
        live.clone(),
        "job7".into(),
        Id::new(CHANNEL),
        Source::Harness(tmp.path().join("agents")),
        SystemTime::UNIX_EPOCH,
        Heads {
            parent,
            profile: Arc::new(|_, _| None),
        },
    );
    tick().await;
    cards.finish().await;
    let field = job_field(&fake.lock().sent[0].1);
    assert!(field.contains("💵 $0.2500 · Σ $1.25"), "{field}");
    assert!(field.contains("⏳ 5h ▰▰▰▰▱▱▱▱▱▱ 40%"), "{field}");
}

#[test]
fn a_claude_task_that_did_not_complete_fails_with_its_summary() {
    let tmp = tempfile::tempdir().unwrap();
    let stdout = tmp.path().join("job.out");
    let started = r#"{"type":"system","subtype":"task_started","task_id":"t1","tool_use_id":"u1","description":"probe","task_type":"local_agent"}"#;
    let shell = r#"{"type":"system","subtype":"task_started","task_id":"b1","tool_use_id":"u2","description":"npm test","task_type":"local_bash"}"#;
    let failed = r#"{"type":"system","subtype":"task_notification","task_id":"t1","tool_use_id":"u1","status":"failed","summary":"API Error: 529"}"#;
    std::fs::write(&stdout, format!("{started}\n{shell}\n{failed}\n")).unwrap();
    let scans = ClaudeTasks::new(stdout.clone()).read();
    assert_eq!(
        scans.len(),
        1,
        "a background shell is not a sub agent: {scans:?}"
    );
    assert_eq!(
        scans[0].outcome,
        Some(Outcome::Failed("API Error: 529".into()))
    );
    let bare =
        r#"{"type":"system","subtype":"task_notification","task_id":"t1","status":"killed"}"#;
    std::fs::write(&stdout, format!("{started}\n{bare}\n")).unwrap();
    let scans = ClaudeTasks::new(stdout).read();
    assert_eq!(scans[0].outcome, Some(Outcome::Failed("killed".into())));
}

#[tokio::test(start_paused = true)]
async fn each_claude_sub_agent_gets_a_card_then_one_line() {
    let tmp = tempfile::tempdir().unwrap();
    let stdout = tmp.path().join("job.out");
    let fake = Fake::new();
    let live = live(&fake);
    std::fs::write(&stdout, first_lines(10)).unwrap();
    let cards = SubCards::spawn(
        live.clone(),
        "job4".into(),
        Id::new(CHANNEL),
        Source::Claude(stdout.clone()),
        SystemTime::now(),
        Heads::default(),
    );
    tick().await;
    {
        let state = fake.lock();
        let cards: Vec<String> = state.sent.iter().map(|s| job_field(&s.1)).collect();
        assert_eq!(cards.len(), 2, "{cards:?}");
        assert!(cards[0].contains("Count A"), "{cards:?}");
        assert!(cards[1].contains("Count B"), "{cards:?}");
    }
    std::fs::write(&stdout, fixture()).unwrap();
    tick().await;
    cards.finish().await;
    let state = fake.lock();
    assert_eq!(state.deletes.len(), 2);
    let lines: Vec<&str> = state.sent[2..]
        .iter()
        .map(|s| s.1.content.as_str())
        .collect();
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(
        lines.iter().all(|l| l.starts_with("✅ sub agent `count ")),
        "{lines:?}"
    );
}

/// Owner 2026-12-03: a sub agent's card has no `sub agent` title; its role label (`Coder-4` for
/// `agent-4` on role `coder`) sits where the orchestrator card shows `Orchestrator`, and the
/// parent's orchestrator mark never shows on a child.
#[tokio::test(start_paused = true)]
async fn a_role_sub_agent_card_shows_its_role_label_and_no_title() {
    use bot::live_progress::sub_agents::agent_label;
    assert_eq!(agent_label("agent-4", Some("coder"), None), "Coder-4");
    assert_eq!(agent_label("agent-99", Some("scout"), None), "Scout-99");
    assert_eq!(agent_label("agent-4", Some("base3"), None), "Agent-4");
    assert_eq!(agent_label("agent-4", None, None), "Agent-4");
    // The spawn ordinal wins over the folder name; no ordinal keeps the old fallback.
    assert_eq!(agent_label("coder-W1", Some("coder"), Some(2)), "Coder-2");
    assert_eq!(agent_label("agent-4", Some("coder"), Some(7)), "Coder-7");
    assert_eq!(agent_label("coder-W1", Some("coder"), None), "Coder");
    assert_eq!(agent_label("base3", Some("base3"), Some(1)), "Base3");
    let tmp = tempfile::tempdir().unwrap();
    let fake = Fake::new();
    let live = live(&fake);
    write(tmp.path(), "agent-4", RUNNING);
    std::fs::write(
        tmp.path().join("agents/agent-4/agent.json"),
        r#"{"description":"d","profile":"","agent":"coder"}"#,
    )
    .unwrap();
    let mut parent = head("anvil", "Claude · claude-opus-5-5", "xhigh");
    parent.summary.mode = bot::orchestrator::Mode::Orchestrator;
    let cards = SubCards::spawn(
        live.clone(),
        "job9".into(),
        Id::new(CHANNEL),
        Source::Harness(tmp.path().join("agents")),
        SystemTime::UNIX_EPOCH,
        Heads {
            parent,
            ..Heads::default()
        },
    );
    tick().await;
    cards.finish().await;
    let state = fake.lock();
    let msg = &state.sent[0].1;
    assert_eq!(msg.embeds[0].title, None, "no `sub agent` title");
    let line = job_field(msg).lines().next().unwrap().to_owned();
    assert!(line.starts_with("🤖 Anvil ▸ Coder-4"), "{line}");
    assert!(!line.contains("Orchestrator"), "{line}");
}
