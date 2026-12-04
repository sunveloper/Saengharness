//! Live smoke S11.204 (docs/smoke-checks.md, docs/llm-feedback.md): the real path end to end
//! without Discord. A scripted local OpenAI-compatible provider answers the feedback prompt with
//! an `<llm_feedback>` block; a real `saengharness harness run --json` turn carries it back
//! (`bot::harness::parse_result`, the parser a job uses), then `llm_feedback::turn` — the seam
//! `jobs` calls — strips the block, stores the rows in a real bot.db (`bot::MIGRATIONS`), reads
//! the count back and renders the one confirmation line.
//! No Discord: the card, its button and the router click need a live channel and are covered by
//! unit tests (`llm_feedback::the_card_holds_exactly_one_button_with_the_router_id`,
//! `router::a_feedback_click_starts_the_feedback_turn_and_marks_the_button`).
//! Run: `cargo test --test all smoke_llm_feedback:: -- --ignored --nocapture`.
use std::process::{Command, Stdio};
use std::time::Instant;

use serde_json::json;

use crate::smoke_harness_background::scripted_provider;
use bot::dispatch::{Job, TurnKind};
use bot::llm_feedback;

const ANSWER: &str = "Here is my review.\n<llm_feedback>{\"items\":[{\"kind\":\"tool\",\"text\":\"read_files is slow on a big tree\"},{\"kind\":\"rule\",\"text\":\"the repo rules repeat what the tool doc says\"},{\"kind\":\"friction\",\"problem\":\"one command that runs build, tests and the gate is missing\",\"proposed_fix\":\"add a gate tool\"}]}</llm_feedback>";

#[test]
#[ignore = "live: a real saengharness binary against a scripted provider; run with --ignored"]
fn a_real_turn_stores_its_feedback_block_and_renders_one_line() {
    let (base, bodies) = scripted_provider(vec![json!({ "content": ANSWER })]);
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_string_lossy().into_owned();
    let started = Instant::now();
    let out = Command::new(env!("CARGO_BIN_EXE_saengharness"))
        .args([
            "harness",
            "run",
            "--headless",
            "--json",
            "--session-id",
            "fb1",
            "--session-dir",
            dir.as_str(),
            "--cwd",
            dir.as_str(),
            "--model",
            "scripted-model",
            "--prompt",
            llm_feedback::ASK_PROMPT,
        ])
        .envs(bot::harness::profile_env(&base, Some("x"), None))
        .env_remove("SAENGHARNESS_AGENT_DEPTH")
        .env_remove("SAENGHARNESS_AGENT_PROFILES")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let ms = started.elapsed().as_millis();
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    );
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");

    // The turn really carried the feedback prompt (English, the block's shape included).
    let asked = bodies.lock().unwrap()[0].to_string();
    assert!(
        asked.contains("From the start of this task until now"),
        "{asked}"
    );
    assert!(asked.contains("llm_feedback"), "{asked}");

    // The real reply, then the jobs seam: stored rows and one visible line.
    let reply = bot::harness::parse_result(&stdout, &stderr);
    assert!(reply.contains("<llm_feedback>"), "{reply}");
    let cards = bot::cards::Cards::new(
        common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap(),
    );
    let meta = llm_feedback::Meta {
        job: "smoke".into(),
        channel: 1,
        repo: "smoke-repo".into(),
        backend: "anvil".into(),
        model: "scripted-model".into(),
        role: String::new(),
    };
    let line = llm_feedback::turn(
        &cards,
        &meta,
        bot::dispatch::TurnKind::FeedbackAsk,
        &reply,
        false,
    )
    .expect("a feedback turn");
    assert_eq!(line, llm_feedback::confirmation(3, 3));
    assert!(!line.contains("llm_feedback"), "{line}");
    let count = cards.with_conn(|conn| llm_feedback::count(conn, "smoke-repo").unwrap());
    assert_eq!(count, 3);
    let rows = cards.with_conn(|conn| llm_feedback::last(conn, "smoke-repo", 10).unwrap());
    assert_eq!(
        rows.iter().map(|r| r.kind.as_str()).collect::<Vec<_>>(),
        ["friction", "rule", "tool"],
        "{rows:?}"
    );
    // A second identical turn inserts nothing new (per-repo dedupe) and still reads the total.
    let again = llm_feedback::turn(
        &cards,
        &meta,
        bot::dispatch::TurnKind::FeedbackAsk,
        &reply,
        false,
    )
    .expect("a feedback turn");
    assert_eq!(again, llm_feedback::confirmation(0, 3));
    assert!(
        llm_feedback::list_text(&cards, "smoke-repo").contains("Fix: add a gate tool"),
        "the list shows the stored problem and fix"
    );
    println!("{ms} ms; line {line:?}; again {again:?}; 3 rows stored");
}

/// Owner 2026-11-27 (S11.210; it quoted the stored items before): the ask a thread really receives
/// is the plain problems-only prompt. A real turn answers it; the captured body holds no stored
/// item and the new prompt's sentences, the reply's items store next to the old row, and an
/// identical second ask inserts nothing new (per-repo, per-role dedupe).
#[test]
#[ignore = "live: a real saengharness binary against a scripted provider; run with --ignored"]
fn the_ask_quotes_no_stored_item_and_the_model_adds_new_ones() {
    let (base, bodies) = scripted_provider(vec![json!({ "content": ANSWER })]);
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_string_lossy().into_owned();
    let cards = bot::cards::Cards::new(
        common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap(),
    );
    let meta = llm_feedback::Meta {
        job: "older".into(),
        channel: 1,
        repo: "smoke-repo".into(),
        backend: "anvil".into(),
        model: "scripted-model".into(),
        role: String::new(),
    };
    let old = llm_feedback::Item {
        kind: "friction".into(),
        text: "the terminal loses the exit code on a timeout".into(),
        fix: String::new(),
    };
    let conn = common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    assert_eq!(llm_feedback::insert(&conn, &meta, &[old]).unwrap(), 1);
    // What `Jobs::prompt` sends: the plain ask.
    let asked = llm_feedback::ASK_PROMPT;
    let started = Instant::now();
    let out = Command::new(env!("CARGO_BIN_EXE_saengharness"))
        .args([
            "harness",
            "run",
            "--headless",
            "--json",
            "--session-id",
            "fb3",
            "--session-dir",
            dir.as_str(),
            "--cwd",
            dir.as_str(),
            "--model",
            "scripted-model",
            "--prompt",
            asked,
        ])
        .envs(bot::harness::profile_env(&base, Some("x"), None))
        .env_remove("SAENGHARNESS_AGENT_DEPTH")
        .env_remove("SAENGHARNESS_AGENT_PROFILES")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let ms = started.elapsed().as_millis();
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    );
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    let body = bodies.lock().unwrap()[0].to_string();
    assert!(
        !body.contains("the terminal loses the exit code on a timeout"),
        "no stored item reaches the model: {body}"
    );
    assert!(
        body.contains("list only real problems you actually hit"),
        "{body}"
    );
    assert!(body.contains("Do not invent items"), "{body}");
    let reply = bot::harness::parse_result(&stdout, &stderr);
    let line = llm_feedback::turn(
        &cards,
        &meta,
        bot::dispatch::TurnKind::FeedbackAsk,
        &reply,
        false,
    )
    .expect("a feedback turn");
    assert_eq!(line, llm_feedback::confirmation(3, 4), "{reply}");
    let again = llm_feedback::turn(
        &cards,
        &meta,
        bot::dispatch::TurnKind::FeedbackAsk,
        &reply,
        false,
    )
    .expect("a feedback turn");
    assert_eq!(again, llm_feedback::confirmation(0, 4));
    println!("{ms} ms; line {line:?}; again {again:?}");
}

/// Owner 2026-11-22 (job f2081df6 put the raw `<llm_feedback>` block in the thread): the prompt a
/// thread really receives is the feedback prompt plus injected blocks (memory, preferences, the
/// language anchor), so `llm_feedback::is_ask` cannot read it — the seam recognizes the turn by the
/// job's own prompt. A real turn answers the composed prompt; the seam with the bare prompt stores
/// the rows and shows the one line, and the block never reaches the visible text.
#[test]
#[ignore = "live: a real saengharness binary against a scripted provider; run with --ignored"]
fn a_composed_prompt_turn_still_stores_its_block_on_the_seam() {
    let composed = format!(
        "{}\n\n[Owner preferences for this scope — follow them]\n- (repo) reply in Thai\n\n{}",
        llm_feedback::ASK_PROMPT,
        bot::clear::reply_language_directive("Thai")
    );
    let (base, bodies) = scripted_provider(vec![json!({ "content": ANSWER })]);
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_string_lossy().into_owned();
    let started = Instant::now();
    let out = Command::new(env!("CARGO_BIN_EXE_saengharness"))
        .args([
            "harness",
            "run",
            "--headless",
            "--json",
            "--session-id",
            "fb2",
            "--session-dir",
            dir.as_str(),
            "--cwd",
            dir.as_str(),
            "--model",
            "scripted-model",
            "--prompt",
            composed.as_str(),
        ])
        .envs(bot::harness::profile_env(&base, Some("x"), None))
        .env_remove("SAENGHARNESS_AGENT_DEPTH")
        .env_remove("SAENGHARNESS_AGENT_PROFILES")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let ms = started.elapsed().as_millis();
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    );
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    let asked = bodies.lock().unwrap()[0].to_string();
    assert!(
        asked.contains("Owner preferences for this scope"),
        "{asked}"
    );

    let reply = bot::harness::parse_result(&stdout, &stderr);
    assert!(reply.contains("<llm_feedback>"), "{reply}");
    let cards = bot::cards::Cards::new(
        common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap(),
    );
    let meta = llm_feedback::Meta {
        job: "smoke-composed".into(),
        channel: 1,
        repo: "smoke-repo".into(),
        backend: "anvil".into(),
        model: "scripted-model".into(),
        role: String::new(),
    };
    let line = llm_feedback::turn(
        &cards,
        &meta,
        bot::dispatch::TurnKind::FeedbackAsk,
        &reply,
        false,
    )
    .expect("a feedback turn");
    assert_eq!(line, llm_feedback::confirmation(3, 3));
    assert!(!line.contains("llm_feedback"), "{line}");
    let count = cards.with_conn(|conn| llm_feedback::count(conn, "smoke-repo").unwrap());
    assert_eq!(count, 3);
    println!(
        "{ms} ms; composed prompt {} chars; line {line:?}",
        composed.len()
    );
}

/// Owner 2026-11-22: a block that did not read gets one repair turn with the reason and the shape,
/// and the second answer stores. Two real turns: the first provider answer is not JSON inside the
/// tag, the second is the block; the note, then the confirmation line, on a real bot.db.
#[test]
#[ignore = "live: a real saengharness binary against a scripted provider; run with --ignored"]
fn a_malformed_answer_gets_one_repair_turn_and_then_stores() {
    let bad = "No block yet.\n<llm_feedback>this is not json</llm_feedback>";
    let (base, bodies) = scripted_provider(vec![
        json!({ "content": bad }),
        json!({ "content": ANSWER }),
    ]);
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_string_lossy().into_owned();
    let cards = bot::cards::Cards::new(
        common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap(),
    );
    let meta = llm_feedback::Meta {
        job: "smoke-repair".into(),
        channel: 1,
        repo: "smoke-repair-repo".into(),
        backend: "anvil".into(),
        model: "scripted-model".into(),
        role: String::new(),
    };
    let started = Instant::now();
    let turn = |session: &str, prompt: &str| {
        let out = Command::new(env!("CARGO_BIN_EXE_saengharness"))
            .args([
                "harness",
                "run",
                "--headless",
                "--json",
                "--session-id",
                session,
                "--session-dir",
                dir.as_str(),
                "--cwd",
                dir.as_str(),
                "--model",
                "scripted-model",
                "--prompt",
                prompt,
            ])
            .envs(bot::harness::profile_env(&base, Some("x"), None))
            .env_remove("SAENGHARNESS_AGENT_DEPTH")
            .env_remove("SAENGHARNESS_AGENT_PROFILES")
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let (stdout, stderr) = (
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        );
        assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
        bot::harness::parse_result(&stdout, &stderr)
    };
    let first = turn("fb3", llm_feedback::ASK_PROMPT);
    let asked = bodies.lock().unwrap()[0].to_string();
    assert!(
        asked.contains("never about the app or repo you are working on"),
        "{asked}"
    );
    let note = llm_feedback::record(&cards, &meta, &first);
    assert!(note.contains(llm_feedback::SHAPE), "{note}");
    assert_eq!(
        cards.with_conn(|conn| llm_feedback::count(conn, "smoke-repair-repo").unwrap()),
        0
    );

    let second = turn("fb3", &llm_feedback::repair_prompt("the block is not JSON"));
    let repair = bodies.lock().unwrap()[1].to_string();
    assert!(
        repair.contains("did not read (the block is not JSON)"),
        "{repair}"
    );
    assert!(
        repair.contains("Answer again with one block and nothing else"),
        "{repair}"
    );
    let line = llm_feedback::record(&cards, &meta, &second);
    assert_eq!(line, llm_feedback::confirmation(3, 3));
    assert!(!line.contains("llm_feedback"), "{line}");
    let ms = started.elapsed().as_millis();
    println!("{ms} ms; note {note:?}; repaired line {line:?}");
}

/// S11.217 (ROADMAP §4): a real test-channel thread and the real `Jobs` run a `FeedbackAsk` turn
/// in a real git repo with an `origin` remote: the row is stored under the project key
/// (`git:<remote>`, the key goals and preferences use), not the folder path, and the thread shows
/// the one confirmation line, never the raw block.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "live: a real Discord thread in the test channel; run with --ignored"]
async fn a_feedback_turn_in_a_git_repo_stores_under_the_project_key() {
    let l = crate::smoke_auto_chip::live("S11.217", vec![], false).await;
    let repo = l._tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    for args in [
        &["init", "-q"][..],
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/example/smoke-feedback.git",
        ][..],
    ] {
        let ok = Command::new("git")
            .args(args)
            .current_dir(&repo)
            .status()
            .unwrap()
            .success();
        assert!(ok, "git {args:?}");
    }
    l.backend.replies.lock().unwrap().push_back(
        "ok
<llm_feedback>{\"items\":[{\"kind\":\"tool\",\"text\":\"smoke S11.217 item\"}]}</llm_feedback>"
            .into(),
    );
    let started = Instant::now();
    l.jobs.start(
        Job {
            repo: Some(repo.clone()),
            ..Job::synthetic(l.thread, llm_feedback::ASK_PROMPT, TurnKind::FeedbackAsk)
        },
        0,
    );
    let posted = crate::smoke_auto_chip::settle_and_read(&l).await;
    let path = repo.to_string_lossy().into_owned();
    let key = tokio::task::spawn_blocking(move || llm_feedback::repo_key(Some(&path)))
        .await
        .unwrap();
    let db = common::store::open(&l._tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let under_key = llm_feedback::count(&db, &key).unwrap();
    let under_path = llm_feedback::count(&db, &repo.to_string_lossy()).unwrap();
    println!(
        "--- S11.217 {} ms; key={key} rows key={under_key} path={under_path}; thread: {posted:?}",
        started.elapsed().as_millis()
    );
    assert_eq!(key, "git:github.com/example/smoke-feedback");
    assert_eq!(
        (under_key, under_path),
        (1, 0),
        "stored under the project key"
    );
    let line = llm_feedback::confirmation(1, 1);
    assert!(
        posted.iter().any(|m| m.contains(&line)),
        "the line posts: {posted:?}"
    );
    assert!(
        !posted.iter().any(|m| m.contains("<llm_feedback>")),
        "no raw block: {posted:?}"
    );
    let _ = l.out.delete_channel(l.thread).await;
    let _ = l.out.delete(l.starter).await;
}

/// S11.221 (ROADMAP §4): the real `LiveProgress` tick loop with `STREAM_NARRATION` on reads a
/// claude stream-json stdout file whose feedback block is split by a tool call, and posts its
/// narration into a real test-channel thread: the prose posts, the raw `<llm_feedback>` block
/// never does (`LiveProgress::hide_feedback`, the mark `jobs` sets on a `FeedbackAsk` turn).
#[tokio::test(flavor = "multi_thread")]
#[ignore = "live: a real Discord thread in the test channel; run with --ignored"]
async fn a_feedback_turn_narration_never_posts_the_raw_block() {
    use bot::live_progress::{LiveProgress, Parser, Settings, StreamReader};
    use bot::out::edit_queue::{EditQueue, Timing};
    use bot::out::{Message, MessageRef};
    use std::io::Write;
    use std::time::Duration;

    let l = crate::smoke_auto_chip::live("S11.221", vec![], false).await;
    let db = common::store::open(&l._tmp.path().join("live.db"), &[bot::MIGRATIONS]).unwrap();
    let settings = Settings {
        stream_narration: true,
        interval: Duration::from_secs(1),
        ..Settings::default()
    };
    let live = LiveProgress::new(
        db,
        settings,
        EditQueue::new(l.out.clone(), Timing::default()),
    );
    let card = l
        .out
        .send(
            l.thread,
            &Message {
                content: "smoke S11.221 card".into(),
                ..Message::default()
            },
        )
        .await
        .expect("card");
    let card = MessageRef {
        channel: l.thread,
        message: card,
    };
    let stdout = l._tmp.path().join("out.jsonl");
    std::fs::write(&stdout, "").unwrap();
    let append = |line: serde_json::Value| {
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&stdout)
            .unwrap();
        writeln!(file, "{line}").unwrap();
    };
    let text = |t: &str| json!({"type": "assistant", "message": {"content": [{"type": "text", "text": t}]}});
    let tool = json!({"type": "assistant", "message": {"content": [{"type": "tool_use", "name": "Read", "input": {}}]}});
    let started = Instant::now();
    live.hide_feedback("s11221");
    let task = tokio::spawn(live.clone().run_loop(
        card,
        "s11221".into(),
        None,
        tokio::time::Instant::now(),
        Some(StreamReader::new(Parser::Claude, stdout.clone())),
        |_, _| twilight_model::channel::message::Embed {
            author: None,
            color: None,
            description: Some("tick".into()),
            fields: Vec::new(),
            footer: None,
            image: None,
            kind: "rich".into(),
            provider: None,
            thumbnail: None,
            timestamp: None,
            title: None,
            url: None,
            video: None,
        },
    ));
    append(text("S11.221 notes. <llm_feedback>{\"items\":["));
    append(tool.clone());
    tokio::time::sleep(Duration::from_secs(3)).await;
    append(text(
        "{\"kind\":\"tool\",\"text\":\"x\"}]}</llm_feedback> S11.221 bye",
    ));
    append(tool);
    tokio::time::sleep(Duration::from_secs(3)).await;
    task.abort();
    let _ = task.await;
    let streamed = live.streamed_text("s11221", Duration::from_secs(10)).await;
    let posted = crate::smoke_auto_chip::settle_and_read(&l).await;
    println!(
        "--- S11.221 {} ms; streamed {streamed:?}; thread: {posted:?}",
        started.elapsed().as_millis()
    );
    assert_eq!(streamed.as_deref(), Some("S11.221 notes. S11.221 bye"));
    assert!(
        posted.iter().any(|m| m.contains("S11.221 notes."))
            && posted.iter().any(|m| m.contains("S11.221 bye")),
        "the prose posts: {posted:?}"
    );
    assert!(
        !posted
            .iter()
            .any(|m| m.contains("llm_feedback") || m.contains("items")),
        "no raw block: {posted:?}"
    );
    let _ = l.out.delete_channel(l.thread).await;
    let _ = l.out.delete(l.starter).await;
}
/// S11.242 (ROADMAP §4 P3, 2026-11-23; owner 2026-11-27: no quoting): a real test-channel thread
/// and the real `Jobs`, no repo bound. A stored item sits under the pooled `""` key; the ask's
/// block does not read, so the one repair turn runs and does NOT carry that stored item; the repair
/// answer repeats it re-cased and re-spaced, which the normal-form dedupe skips: the thread shows
/// `0 new · 1 total`.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "live: a real Discord thread in the test channel; run with --ignored"]
async fn the_repair_turn_quotes_no_stored_item_and_a_recased_repeat_is_not_new() {
    let l = crate::smoke_auto_chip::live("S11.242", vec![], false).await;
    // The rig turns `!auto` on; its reminder would be a third prompt.
    assert!(bot::dispatch::commands::JobControl::auto_chip_set(
        l.jobs.as_ref(),
        l.thread.get(),
        false
    ));
    let db = common::store::open(&l._tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let old = llm_feedback::Meta {
        job: "s11242".into(),
        channel: l.thread.get(),
        repo: String::new(),
        backend: "anvil".into(),
        model: String::new(),
        role: String::new(),
    };
    let stored = llm_feedback::Item {
        kind: "tool".into(),
        text: "smoke S11.242 the terminal needs a timeout".into(),
        fix: String::new(),
    };
    assert_eq!(llm_feedback::insert(&db, &old, &[stored]).unwrap(), 1);
    l.backend.replies.lock().unwrap().extend([
        "<llm_feedback>not json</llm_feedback>".to_owned(),
        "<llm_feedback>{\"items\":[{\"kind\":\"tool\",\"text\":\"SMOKE s11.242  the terminal needs a timeout\"}]}</llm_feedback>"
            .to_owned(),
    ]);
    let started = Instant::now();
    l.jobs.start(
        Job::synthetic(l.thread, llm_feedback::ASK_PROMPT, TurnKind::FeedbackAsk),
        0,
    );
    let posted = crate::smoke_auto_chip::settle_and_read(&l).await;
    let prompts = l.backend.prompts.lock().unwrap().clone();
    println!(
        "--- S11.242 {} ms; prompts {}; rows {}; thread: {posted:?}",
        started.elapsed().as_millis(),
        prompts.len(),
        llm_feedback::count(&db, "").unwrap()
    );
    assert_eq!(prompts.len(), 2, "the ask and one repair: {prompts:?}");
    assert!(
        !prompts[1].contains("smoke S11.242 the terminal needs a timeout"),
        "the repair quotes no stored item: {}",
        prompts[1]
    );
    assert_eq!(
        llm_feedback::count(&db, "").unwrap(),
        1,
        "the repeat is not stored"
    );
    let line = llm_feedback::confirmation(0, 1);
    assert!(
        posted.iter().any(|m| m.contains(&line)),
        "the line posts: {posted:?}"
    );
    let _ = l.out.delete_channel(l.thread).await;
    let _ = l.out.delete(l.starter).await;
}

/// S11.254 (owner 2026-11-24): `!feedback clear` through the real dispatcher in a real test-channel
/// thread wipes this machine's whole `llm_feedback` table — rows of two repo keys and the no-repo
/// pool, seeded in the real bot.db — posts the count line, queues no backend job, and a second
/// clear reports 0. Unverified: nothing (the command is text in, text out).
#[tokio::test(flavor = "multi_thread")]
#[ignore = "live: a real Discord thread in the test channel; run with --ignored"]
async fn the_clear_command_wipes_every_repos_rows_on_this_machine() {
    use bot::dispatch::{Incoming, Input};
    use std::sync::Arc;
    use twilight_model::id::Id;

    let l = crate::smoke_auto_chip::live("S11.254", vec![], false).await;
    let db = common::store::open(&l._tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let item = |text: &str| llm_feedback::Item {
        kind: "tool".into(),
        text: text.into(),
        fix: String::new(),
    };
    let meta = |repo: &str| llm_feedback::Meta {
        job: "smoke".into(),
        channel: l.thread.get(),
        repo: repo.into(),
        backend: "anvil".into(),
        model: "scripted".into(),
        role: String::new(),
    };
    llm_feedback::insert(
        &db,
        &meta("git:example/a"),
        &[item("S11.254 a1"), item("S11.254 a2")],
    )
    .unwrap();
    llm_feedback::insert(&db, &meta("C:/b"), &[item("S11.254 b1")]).unwrap();
    llm_feedback::insert(&db, &meta(""), &[item("S11.254 pooled")]).unwrap();
    let goals = Arc::new(
        bot::goal::Goals::open(&l._tmp.path().join("goals.db"), bot::goal::LOOP_CAP_DEFAULT)
            .unwrap(),
    );
    let commands = crate::smoke_goal_card::live_commands(&l, &goals);
    let (jobs_tx, mut jobs_rx) = tokio::sync::mpsc::unbounded_channel();
    let dispatcher = bot::dispatch::Dispatcher::new(
        l.out.clone(),
        Some(l.starter.channel),
        Some(Id::new(42)),
        Box::new(|_, t| t.to_owned()),
        jobs_tx,
    )
    .with_commands(commands);
    let started = Instant::now();
    for (n, word) in ["clear", "rm"].into_iter().enumerate() {
        dispatcher
            .handle(Input::Message(Incoming {
                id: Id::new(10 + n as u64),
                channel: l.thread,
                parent: Some(l.starter.channel),
                author: Id::new(42),
                own: false,
                content: format!("!feedback {word}"),
                material: false,
                title: None,
            }))
            .await;
    }
    let posted = crate::smoke_auto_chip::settle_and_read(&l).await;
    let left: i64 = db
        .query_row("SELECT COUNT(*) FROM llm_feedback", [], |row| row.get(0))
        .unwrap();
    println!(
        "--- S11.254 {} ms; rows left {left}; thread: {posted:?}",
        started.elapsed().as_millis()
    );
    assert_eq!(left, 0, "every repo's rows are gone");
    assert!(jobs_rx.try_recv().is_err(), "a clear queues no backend job");
    for line in [llm_feedback::cleared(4), llm_feedback::cleared(0)] {
        assert!(
            posted.iter().any(|m| m.contains(&line)),
            "the line posts: {line} in {posted:?}"
        );
    }
    let _ = l.out.delete_channel(l.thread).await;
    let _ = l.out.delete(l.starter).await;
}

/// S11.285 (owner 2026-11-27): `!feedback export`, `export all` and bare `!feedback` (the command list) through the real
/// dispatcher in a real test-channel thread. Rows of two keys are seeded in the real bot.db (the
/// thread has no repo bound, so its key is the pooled `""`): `export` posts a Markdown attachment
/// holding only the pooled rows, `export all` one holding both, bare `!feedback` lists every subcommand; the
/// attachments are downloaded back from Discord. Unverified: a real client's download click.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "live: a real Discord thread in the test channel; run with --ignored"]
async fn export_posts_this_repos_rows_as_a_file_and_export_all_every_repos() {
    use bot::dispatch::{Incoming, Input};
    use std::sync::Arc;
    use twilight_model::id::Id;

    let l = crate::smoke_auto_chip::live("S11.285", vec![], false).await;
    let db = common::store::open(&l._tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let item = |text: &str| llm_feedback::Item {
        kind: "tool".into(),
        text: text.into(),
        fix: String::new(),
    };
    let meta = |repo: &str| llm_feedback::Meta {
        job: "smoke".into(),
        channel: l.thread.get(),
        repo: repo.into(),
        backend: "anvil".into(),
        model: "scripted".into(),
        role: "coder".into(),
    };
    llm_feedback::insert(&db, &meta("git:example/a"), &[item("S11.285 other repo")]).unwrap();
    llm_feedback::insert(&db, &meta(""), &[item("S11.285 pooled one")]).unwrap();
    llm_feedback::insert(&db, &meta(""), &[item("S11.285 pooled two")]).unwrap();
    let goals = Arc::new(
        bot::goal::Goals::open(&l._tmp.path().join("goals.db"), bot::goal::LOOP_CAP_DEFAULT)
            .unwrap(),
    );
    let commands = crate::smoke_goal_card::live_commands(&l, &goals);
    let (jobs_tx, mut jobs_rx) = tokio::sync::mpsc::unbounded_channel();
    let dispatcher = bot::dispatch::Dispatcher::new(
        l.out.clone(),
        Some(l.starter.channel),
        Some(Id::new(42)),
        Box::new(|_, t| t.to_owned()),
        jobs_tx,
    )
    .with_commands(commands);
    let started = Instant::now();
    for (n, word) in ["export", "EXPORT ALL", ""].into_iter().enumerate() {
        dispatcher
            .handle(Input::Message(Incoming {
                id: Id::new(10 + n as u64),
                channel: l.thread,
                parent: Some(l.starter.channel),
                author: Id::new(42),
                own: false,
                content: format!("!feedback {word}").trim_end().to_owned(),
                material: false,
                title: None,
            }))
            .await;
    }
    crate::smoke_auto_chip::settle_and_read(&l).await;
    let messages = twilight_http::Client::new(l.token.clone())
        .channel_messages(l.thread)
        .limit(20)
        .await
        .expect("read thread")
        .models()
        .await
        .expect("decode thread");
    let mut files = Vec::new();
    for message in &messages {
        for attachment in &message.attachments {
            let body = reqwest::get(&attachment.url)
                .await
                .expect("download")
                .text()
                .await
                .expect("text");
            files.push((attachment.filename.clone(), body));
        }
    }
    println!(
        "--- S11.285 {} ms; files {:?}",
        started.elapsed().as_millis(),
        files
    );
    assert_eq!(files.len(), 2, "two files: {files:?}");
    let own = files
        .iter()
        .find(|(name, _)| name.starts_with("feedback-no_repo-"))
        .expect("the thread's export");
    assert!(own.0.ends_with(".md"));
    assert!(own.1.contains("S11.285 pooled one") && own.1.contains("S11.285 pooled two"));
    assert!(!own.1.contains("S11.285 other repo"), "{}", own.1);
    assert!(own.1.contains("anvil/scripted coder") && own.1.contains("-- 2 row(s)"));
    let all = files
        .iter()
        .find(|(name, _)| name.starts_with("feedback-all-"))
        .expect("the export all");
    assert!(all.1.contains("S11.285 other repo") && all.1.contains("-- 3 row(s)"));
    let help = llm_feedback::help_text();
    assert!(
        messages.iter().any(|m| m.content == help),
        "the help text posts: {:?}",
        messages.iter().map(|m| &m.content).collect::<Vec<_>>()
    );
    assert!(jobs_rx.try_recv().is_err(), "no backend job queued");
    let _ = l.out.delete_channel(l.thread).await;
    let _ = l.out.delete(l.starter).await;
}

/// S11.284 (owner 2026-11-27, docs/llm-feedback.md#sub-agents-orchestrator-mode): the orchestrator
/// feedback path against a scripted provider with real `saengharness harness run` turns. The
/// orchestrator answers the ask in the thread's session dir; a `scout` child folder
/// (`agents/scout-1/agent.json` + its own session) is found by `children_to_ask`, resumed with the
/// exact argv `Backends::ask_child` builds (`harness::child_ask_plan`: `harness::argv` + `--read-only`, ASK_PROMPT on
/// stdin) and answers its own block. Both blocks store through `record_new`: rows carry the role
/// (`orchestrator`, `scout`) and `bot::VERSION`, the combined line names both, and the same text
/// from the two roles is stored twice.
#[test]
#[ignore = "live: a real saengharness binary against a scripted provider; run with --ignored"]
fn an_orchestrator_feedback_turn_stores_the_childs_role_and_the_version() {
    use std::io::Write;
    let block = |text: &str| {
        format!(
            "<llm_feedback>{{\"items\":[{{\"kind\":\"tool\",\"text\":\"{text}\"}}]}}</llm_feedback>"
        )
    };
    let (base, bodies) = scripted_provider(vec![
        json!({ "content": block("the same words from both agents") }),
        json!({ "content": "scout worked" }),
        json!({ "content": block("the same words from both agents") }),
    ]);
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_path_buf();
    let run = |session_dir: &std::path::Path, args: Vec<String>, prompt: &str| {
        let mut child = Command::new(env!("CARGO_BIN_EXE_saengharness"))
            .args(args)
            .envs(bot::harness::profile_env(&base, Some("x"), None))
            .env_remove("SAENGHARNESS_AGENT_PROFILES")
            .env_remove("SAENGHARNESS_UNLOCKED_TOOLS")
            .env(
                "SAENGHARNESS_AGENT_DEPTH",
                if session_dir == dir { "0" } else { "1" },
            )
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(prompt.as_bytes())
            .unwrap();
        let out = child.wait_with_output().unwrap();
        let (stdout, stderr) = (
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        );
        assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
        bot::harness::parse_result(&stdout, &stderr)
    };
    let cards = bot::cards::Cards::new(
        common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap(),
    );
    let meta = |role: &str| llm_feedback::Meta {
        job: "s11282".into(),
        channel: 7,
        repo: "smoke-orch-repo".into(),
        backend: "anvil".into(),
        model: "scripted-model".into(),
        role: role.into(),
    };

    // The orchestrator's own turn.
    let started = Instant::now();
    let own = run(
        &dir,
        bot::harness::argv(&dir, "orchestrator", "scripted-model", Some(&dir), false),
        llm_feedback::ASK_PROMPT,
    );
    let (_, own_new) = llm_feedback::record_new(&cards, &meta("orchestrator"), &own);
    assert_eq!(own_new, 1, "{own}");

    // A scout child that ran: the folder `agent` writes, plus a saved session.
    let scout = dir.join("agents").join("scout-1");
    std::fs::create_dir_all(&scout).unwrap();
    std::fs::write(
        scout.join("agent.json"),
        r#"{"description":"look","model":"scripted-model","agent":"scout","read_only":true}"#,
    )
    .unwrap();
    let mut work = bot::harness::argv(&scout, "scout", "scripted-model", Some(&dir), false);
    work.push("--read-only".into());
    run(&scout, work, "look around"); // the child's own work: saves its session
    let children = llm_feedback::children_to_ask(&dir, 0);
    assert_eq!(children.len(), 1, "{children:?}");
    assert_eq!(children[0].role, "scout");
    // The argv `Backends::ask_child` runs: the shared builder (pending repo = the session dir).
    let plan = bot::harness::child_ask_plan(
        Vec::new(),
        "scripted-model",
        &children[0],
        &dir,
        &dir,
        Some(&dir.to_string_lossy()),
        "debug",
    );
    assert!(plan.args.iter().any(|a| a == "--read-only"), "{plan:?}");
    let args = plan.args;
    let first = run(&children[0].dir, args.clone(), llm_feedback::ASK_PROMPT);
    let (_, new) = llm_feedback::record_new(&cards, &meta("scout"), &first);
    assert_eq!(new, 1, "the same text under another role stores: {first}");

    // A child's unreadable block is Malformed (jobs WARNs `child block malformed` with child + role).
    assert!(matches!(
        llm_feedback::parse_reply("<llm_feedback>not json</llm_feedback>"),
        llm_feedback::Parsed::Malformed(_)
    ));
    // The cut-off: the mark written after the child asks, so the child (whose session this ask just
    // rewrote) is not asked again by the next feedback turn, rows stored or not.
    assert_eq!(llm_feedback::last_ask_mark(&dir), 0);
    std::thread::sleep(std::time::Duration::from_millis(1100));
    llm_feedback::write_ask_mark(&dir);
    assert!(
        llm_feedback::children_to_ask(&dir, llm_feedback::last_ask_mark(&dir)).is_empty(),
        "an asked, unchanged child is not asked again"
    );

    let conn = common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let rows: Vec<(String, String, String)> = conn
        .prepare("SELECT role, version, text FROM llm_feedback ORDER BY id")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    let roles: Vec<&str> = rows.iter().map(|r| r.0.as_str()).collect();
    assert_eq!(roles, ["orchestrator", "scout"], "{rows:?}");
    assert!(rows.iter().all(|r| r.1 == bot::VERSION), "{rows:?}");
    let asked = bodies.lock().unwrap()[2].to_string();
    assert!(
        asked.contains("list only real problems you actually hit"),
        "{asked}"
    );
    let line = llm_feedback::combined_confirmation(
        &[("orchestrator".into(), own_new), ("scout".into(), new)],
        2,
    );
    assert!(
        line.contains("orchestrator 1") && line.contains("scout 1"),
        "{line}"
    );
    println!(
        "{} ms; {rows:?}; line {line:?}",
        started.elapsed().as_millis()
    );
}
