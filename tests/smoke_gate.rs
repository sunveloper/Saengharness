//! Live smoke S6.9 (docs/smoke-checks.md): the owner gate store + `SAENGHARNESS_GATE` marker
//! (docs/gate.md) on a real bot.db file and a real git repo. The repo key comes from real `git`
//! (origin remote); a reply's marker opens a gate and is stripped; the gate survives a reopen of
//! the db; the per-turn block lists it; the owner's reply resolves it into the resume prompt;
//! the startup sweep closes a gone thread's gate and keeps one whose lookup failed.
//! Needs `git` on PATH; no Discord, no `.dev` config.
//! Run: `cargo test --test all smoke_gate:: -- --ignored --nocapture`.

use std::path::Path;
use std::process::Command;
use std::time::Instant;

use bot::gate::{self, GateStore, MARKER, Status};
use bot::harness::parse_result;

fn git(dir: &Path, args: &[&str]) {
    let ok = Command::new("git")
        .args(args)
        .current_dir(dir)
        .status()
        .expect("git on PATH")
        .success();
    assert!(ok, "git {args:?} failed");
}

fn open_store(db: &Path) -> GateStore {
    GateStore::new(common::store::open(db, &[bot::MIGRATIONS]).expect("open bot.db"))
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "live: real git repo + bot.db file"]
async fn a_marker_parks_the_thread_and_the_owner_reply_resumes_it() {
    let started = Instant::now();
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    git(
        &repo,
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/example/gate-smoke.git",
        ],
    );
    let key = gate::repo_key(Some(&repo.to_string_lossy()));
    assert!(key.contains("example/gate-smoke"), "repo key {key:?}");
    let db = tmp.path().join("bot.db");

    let store = open_store(&db);
    let reply = format!(
        "Two ways to do this.\n{MARKER} {{\"question\": \"Which DB?\", \"options\": [\"A: sqlite\", \"postgres\"], \"resume_when\": \"owner picks a DB\"}}"
    );
    let (text, opened) = store.apply_markers(&reply, &key, 101);
    let opened = opened.expect("gate opened");
    assert_eq!(text, "Two ways to do this.");
    let notice = gate::gate_notice(Some(&opened)).unwrap();
    assert!(
        notice.contains("\nA. sqlite") && notice.contains("\nB. postgres"),
        "{notice}"
    );
    store.open(&key, 102, "Other thread?", &[], "", "").unwrap();
    store.open(&key, 103, "Lookup fails?", &[], "", "").unwrap();
    drop(store);

    // A restart: the gate is still open in the file.
    let store = open_store(&db);
    assert_eq!(store.get_open(&key, 101).unwrap().id, opened.id);
    let block = store.gates_block(&key, Some(101)).unwrap();
    assert!(
        block.contains(&format!("- {} (this thread): Which DB?", opened.id)),
        "{block}"
    );

    let prompt = store.resume_prompt_for_reply(&key, 101, "postgres");
    assert!(prompt.contains("Owner answer: postgres") && prompt.ends_with("\n\npostgres"));
    assert_eq!(store.all(&key)[0].status, Status::Resolved);
    assert!(!store.has_open(&key, 101));

    // The 99ed2fe2 shape: the model answers, calls a tool, ends with the marker alone. The
    // parsed reply keeps the mid-turn text, and the strip leaves exactly that text.
    let gate_line = format!(
        "{MARKER} {{\"question\": \"Shape ok?\", \"options\": [\"yes\"], \"resume_when\": \"shape\"}}"
    );
    let j = |s: &str| serde_json::to_string(s).unwrap();
    let stdout = format!(
        "{{\"type\":\"text\",\"text\":{}}}\n\
         {{\"type\":\"tool_call\",\"toolCallId\":\"t1\",\"toolName\":\"write_todos\",\"input\":{{}}}}\n\
         {{\"type\":\"run_result\",\"sessionId\":\"main\",\"sessionFile\":\"x/main.json\",\
         \"output\":{{\"type\":\"text\",\"text\":{}}}}}",
        j("the real answer before the tool call"),
        j(&gate_line),
    );

    // 102 gone, 103 unknown (Discord blip): only 102 closes.
    let parsed = parse_result(&stdout, "");
    assert!(
        parsed.contains("the real answer before the tool call") && parsed.contains(MARKER),
        "parsed reply lost the mid-turn text: {parsed}"
    );
    let (text, opened) = store.apply_markers(&parsed, &key, 104);
    assert_eq!(text, "the real answer before the tool call", "{text}");
    let opened = opened.expect("marker-only tail must still open the gate");
    store.resolve(&key, &opened.id, "ok").unwrap();

    let closed = gate::sweep_gone(
        &store,
        |thread| async move { (thread == 102).then_some(true) },
    )
    .await;
    assert_eq!(closed, 1);
    let left: Vec<u64> = store
        .open_everywhere()
        .iter()
        .map(|g| g.channel_id)
        .collect();
    assert_eq!(left, [103]);
    println!(
        "smoke_gate: key={key} gate={} closed={closed} {:.1}s",
        opened.id,
        started.elapsed().as_secs_f64()
    );
}

/// Live smoke S11.163 (owner 2026-11-13, docs/harness.md#marker-feedback, bot half): a real
/// DeepSeek turn told to end with a broken `SAENGHARNESS_GATE` line (bare `[A, B]`) opens no gate
/// in a real bot.db; `marker_feedback` quotes it; the next real turn, that block prepended as
/// `Jobs` does, writes the readable form and the store opens the gate.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "live: z.ai GLM API + bot.db file"]
async fn an_unreadable_gate_line_is_corrected_on_the_next_real_turn() {
    let tmp = tempfile::tempdir().unwrap();
    let store = open_store(&tmp.path().join("bot.db"));
    let repo_key = "example/feedback-smoke";
    let bad = format!("{MARKER} {{\"question\": \"Which DB?\", \"options\": [sqlite, postgres]}}");
    let (reply, _) = crate::smoke_followups::harness_turn(
        &format!(
            "Call no tool. Reply with exactly this text and nothing else:\nDeciding.\n{bad}\n"
        ),
        tmp.path(),
        true,
    );
    let reply = memory::curated::untag_markers(&reply);
    let unreadable = bot::marker_feedback::unreadable(&reply);
    assert_eq!(unreadable.len(), 1, "{reply:?}");
    let (text, opened) = store.apply_markers(&reply, repo_key, 201);
    assert!(opened.is_none() && !text.contains(MARKER), "{text:?}");
    let block = bot::marker_feedback::block(
        &unreadable
            .into_iter()
            .map(|(line, form)| (line, form.to_owned()))
            .collect::<Vec<_>>(),
    )
    .unwrap();
    let (reply2, _) = crate::smoke_followups::harness_turn(
        &format!(
            "{block}\n\nCall no tool. Ask me again which DB to use (sqlite or postgres) the way \
             the bot expects: one line of text, then the gate marker line."
        ),
        tmp.path(),
        false,
    );
    let reply2 = memory::curated::untag_markers(&reply2);
    assert!(
        bot::marker_feedback::unreadable(&reply2).is_empty(),
        "second turn still unreadable: {reply2:?}"
    );
    let (text, opened) = store.apply_markers(&reply2, repo_key, 201);
    let opened = opened.unwrap_or_else(|| panic!("no gate opened: {reply2:?}"));
    assert!(!text.contains(MARKER), "{text:?}");
    println!(
        "smoke_gate feedback: gate={} question={:?} options={:?}",
        opened.id, opened.question, opened.options
    );
}
