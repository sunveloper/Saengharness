//! Thread transcript, the `transcript` table of the bot database (append through compacted render, the cache idle gate and the rollover transcript cases), plus the pending repo and the
//! harness force-new marker.

use bot::dispatch::repo_instruction_prompt;
use bot::session::SessionStore;
use bot::session::pending::now;
use bot::session::transcript::{
    self, Entry, condense_result, render_compacted, render_md, strip_injected_blocks,
};
use tempfile::TempDir;

fn bot_db(dir: &std::path::Path) -> rusqlite::Connection {
    common::store::open(&dir.join("bot.db"), &[bot::MIGRATIONS]).expect("open bot.db")
}

fn store() -> (TempDir, SessionStore) {
    let dir = TempDir::new().expect("tempdir");
    let store = SessionStore::new(dir.path(), "anvil", bot_db(dir.path()));
    (dir, store)
}

fn entry(backend: &str, prompt: &str, result: &str) -> Entry {
    Entry {
        backend: Some(backend.to_owned()),
        prompt: prompt.to_owned(),
        result: result.to_owned(),
        timestamp: None,
    }
}

/// Rows written straight to the table, like turns stored by an earlier run.
fn write_log(dir: &TempDir, cid: u64, turns: &[(&str, Option<f64>)]) {
    let mut conn = bot_db(dir.path());
    for (backend, timestamp) in turns {
        let entry = Entry {
            timestamp: *timestamp,
            ..entry(backend, "p", "r")
        };
        transcript::append(&mut conn, cid, &entry).expect("append");
    }
}

#[test]
fn append_writes_the_table_not_the_session_dir() {
    let (dir, store) = store();
    store.append_transcript(1, "claude", "hello", "สวัสดี");
    store.append_transcript(1, "agy", "again", "ok");
    store.append_transcript(2, "claude", "other thread", "x");
    let entries = store.load_transcript(1);
    assert_eq!(entries.len(), 2, "only thread 1: {entries:?}");
    assert_eq!(entries[0].backend.as_deref(), Some("claude"));
    assert_eq!(entries[0].result, "สวัสดี");
    assert_eq!(entries[1].result, "ok");
    let ts = entries[1].timestamp.expect("timestamp");
    assert!((now() - ts).abs() < 60.0, "{ts}");
    let again = SessionStore::new(dir.path(), "anvil", bot_db(dir.path()));
    assert_eq!(again.load_transcript(1), entries, "survives a restart");
    assert!(!store.dir(1).exists(), "nothing lands in the session dir");
    assert!(
        !dir.path().join("chat_archive").exists(),
        "no archive files"
    );
}

#[test]
fn a_repo_turn_becomes_the_pending_repo_not_a_transcript_entry() {
    let (_dir, store) = store();
    assert_eq!(store.load_pending_repo(2), None);
    store.append_transcript(2, "claude", &repo_instruction_prompt(r"C:\a"), "ok");
    store.append_transcript(2, "claude", &repo_instruction_prompt(r"C:\b"), "ok");
    assert!(store.load_transcript(2).is_empty());
    assert_eq!(
        store.load_pending_repo(2).as_deref(),
        Some(r"C:\b"),
        "latest wins"
    );
    store.save_pending_repo(2, "  ");
    assert_eq!(store.load_pending_repo(2), None, "blank reads as none");
}

#[test]
fn missing_log_reads_empty() {
    let (_dir, store) = store();
    assert!(store.load_transcript(3).is_empty());
    store.append_transcript(3, "claude", "p", "r");
    assert_eq!(store.load_transcript(3).len(), 1);
}

#[test]
fn newer_non_claude_turn_does_not_reset_claude_idle() {
    let (dir, store) = store();
    let now = now();
    write_log(
        &dir,
        4,
        &[("claude", Some(now - 3600.0)), ("agy", Some(now - 60.0))],
    );
    assert!(store.last_turn_age_s(4).expect("age") >= 3599.0);
}

#[test]
fn no_claude_entry_is_none() {
    let (dir, store) = store();
    write_log(&dir, 5, &[("agy", Some(now() - 60.0))]);
    assert_eq!(store.last_turn_age_s(5), None);
    assert_eq!(store.last_turn_age_s(6), None, "no log");
}

#[test]
fn latest_claude_entry_wins() {
    let (dir, store) = store();
    let now = now();
    write_log(
        &dir,
        7,
        &[
            ("claude", Some(now - 3600.0)),
            ("Claude", Some(now - 120.0)),
        ],
    );
    let age = store.last_turn_age_s(7).expect("age");
    assert!((119.0..200.0).contains(&age), "{age}");
}

#[test]
fn a_claude_entry_without_a_timestamp_is_none() {
    let (dir, store) = store();
    write_log(&dir, 8, &[("claude", Some(now() - 60.0)), ("claude", None)]);
    assert_eq!(store.last_turn_age_s(8), None);
}

#[test]
fn strip_injected_blocks_keeps_only_the_owner_prompt() {
    let blocks = [
        "[Repo goal — durable state kept by the bot]\nObjective: x\nOpen acceptance items:\n- a1: y",
        "[Waiting on the owner — do not decide these yourself]\n- q?",
        "[Owner preferences for this scope — follow them]\n- (repo) r",
        "[Goal marker]\nEmit a goal line.",
        "[Gate marker]\nEmit a gate line.",
        "[Preference marker]\nEmit a preference line.",
    ];
    let stub = "[Repo goal, owner gates, preferences and the marker contracts: unchanged since an earlier turn of this session — still in force.]";
    let full = "fix the bug in app.py\n\nmore detail";
    assert_eq!(
        strip_injected_blocks(&format!("{full}\n\n{}", blocks.join("\n\n"))),
        full
    );
    assert_eq!(strip_injected_blocks(&format!("{full}\n\n{stub}")), full);
    assert_eq!(strip_injected_blocks(full), full);
    assert_eq!(strip_injected_blocks(&blocks.join("\n\n")), "");
    assert_eq!(strip_injected_blocks("trailing  \n"), "trailing");
}

/// A new harness thread's first turn as `Jobs` builds it: folded rules, the owner's message,
/// the fresh-session memory suffix, the marker blocks and the language anchor.
fn wrapped(owner: &str) -> String {
    let rules = bot::clear::folded_rules_text(&["### Project rules\n\nbe terse".to_owned()])
        .expect("rules");
    format!(
        "{rules}{owner}\n\n{}\n\n[Carry-over from previous sessions on this repo]\nRepo: x\n\n\
         [Repo map — auto-generated, deterministic, may be incomplete]\nsrc/a.rs\n\n\
         [Owner preferences for this scope — follow them]\n- (repo) r\n\n{}",
        memory::inject::FRESH_SENTINEL,
        bot::clear::reply_language_directive("Thai")
    )
}

/// 2026-11-07 job 7f9ca663: a harness rollover seeded the transcript's first turn with the folded
/// rules still on it; the seed cap cut the turn's `### [anvil]` heading, so the new session read
/// the old "go into the repo and wait" message as the current order and only waited.
#[test]
fn strip_injected_blocks_drops_folded_rules_and_every_turn_wrapper() {
    let owner = "fix the bug in app.py\n\nmore detail";
    assert_eq!(strip_injected_blocks(&wrapped(owner)), owner);
    let failure = format!(
        "{}\n{{\"error\":\"x\"}}\n{}\n\n{owner}",
        memory::curated::FAILURE_HEADER,
        memory::curated::MARKER_FORMAT
    );
    assert_eq!(strip_injected_blocks(&failure), owner);
    let tails = [
        memory::curated::NUDGE.to_owned(),
        format!("{}\n- old work", memory::inject::RECALL_HEADER),
        bot::tree_watch::external_change_block(&["a.rs".to_owned()], 5),
    ];
    for tail in tails {
        assert_eq!(strip_injected_blocks(&format!("{owner}\n\n{tail}")), owner);
    }
}

/// Review D1 (MS.W2): a named job's memory block is injected context, never owner words.
#[test]
fn strip_injected_blocks_drops_a_job_memory_block() {
    let owner = "continue job 269c5140\n\nmore detail";
    let record = memory::job_memory::JobRecord {
        job_id: "269c5140".to_owned(),
        status: "done".to_owned(),
        backend: Some("cc".to_owned()),
        ts: 1_699_963_200,
        channel_id: 42,
        prompt: "do it sequentially".to_owned(),
        result: "ok".to_owned(),
    };
    let blocks = [
        memory::job_memory::render_job(&record, &[], 4000),
        memory::job_memory::job_not_found("269c5140"),
    ];
    for block in blocks {
        assert_eq!(strip_injected_blocks(&format!("{owner}\n\n{block}")), owner);
    }
}

#[test]
fn append_transcript_stores_only_the_owner_message() {
    let (_dir, store) = store();
    store.append_transcript(4, "anvil", &wrapped("fix it"), "done");
    let entries = store.load_transcript(4);
    assert_eq!(entries[0].prompt, "fix it");
    // The folded first turn of a repo-bound thread is the repo instruction: pending repo only.
    store.append_transcript(
        5,
        "anvil",
        &wrapped(&repo_instruction_prompt(r"C:\r")),
        "ok",
    );
    assert!(store.load_transcript(5).is_empty());
    assert_eq!(store.load_pending_repo(5).as_deref(), Some(r"C:\r"));
}

#[test]
fn a_compacted_transcript_skips_stored_repo_instructions_and_folded_rules() {
    let entries = [
        entry(
            "anvil",
            &wrapped(&repo_instruction_prompt(r"C:\r")),
            "rules read, waiting",
        ),
        entry("anvil", &wrapped("make it score"), "measured"),
    ];
    let text = render_compacted(&entries, 10);
    assert!(!text.contains("Follow ALL"), "{text}");
    assert!(!text.contains("The owner's message:"), "{text}");
    assert!(!text.contains("rules read, waiting"), "{text}");
    assert!(text.contains("### [anvil] make it score\n"), "{text}");
}

#[test]
fn compacted_transcript_has_no_injected_blocks() {
    let entries: Vec<Entry> = (0..5)
        .map(|i| {
            entry(
                "anvil",
                &format!("turn {i}\n\n[Goal marker]\nEmit a goal line."),
                "ok",
            )
        })
        .collect();
    let text = render_compacted(&entries, 2);
    assert!(!text.contains("[Goal marker]"), "{text}");
    assert!(text.contains("turn 0") && text.contains("turn 4"));
    assert!(text.contains("## Condensed earlier turns (3)"));
    assert!(text.contains("## Most recent turns (2, verbatim)"));
}

#[test]
fn compacted_render_shape() {
    assert_eq!(render_compacted(&[], 3), "");
    let one = [entry("claude", "q", "a")];
    let text = render_compacted(&one, 0);
    assert!(text.starts_with("# Past conversation in this thread\n\nThis continues"));
    assert!(
        !text.contains("Condensed"),
        "verbatim_turns floors at 1, nothing older"
    );
    assert!(text.ends_with("## Most recent turns (1, verbatim)\n\n### [claude] q\n\na\n"));
    let old = Entry {
        backend: None,
        result: "x".repeat(2000),
        ..entry("", "old", "")
    };
    let text = render_compacted(&[old, entry("claude", "new", "a")], 1);
    assert!(text.contains("### [?] old\n\n"), "{text}");
    assert!(text.contains("… [900 characters omitted] …"));
}

#[test]
fn condense_keeps_head_and_tail() {
    assert_eq!(condense_result("  short  ", 700, 400), "short");
    let text: String = format!("{}{}{}", "ก".repeat(10), "m".repeat(5), "z".repeat(4));
    assert_eq!(
        condense_result(&text, 10, 4),
        format!(
            "{}\n\n… [5 characters omitted] …\n\n{}",
            "ก".repeat(10),
            "z".repeat(4)
        )
    );
    assert_eq!(
        condense_result("head   middle   tail", 6, 6),
        "head\n\n… [8 characters omitted] …\n\ntail"
    );
}

#[test]
fn md_render_has_the_fixed_heading_and_entry_layout() {
    let text = render_md(&[entry("claude", "p1", "r1"), entry("agy", "p2", "r2")]);
    assert_eq!(
        text,
        "# Past conversation in this thread (a different backend session, not literally the same session, but this context helps continue the conversation)\n\n## [claude] p1\n\nr1\n\n---\n\n## [agy] p2\n\nr2\n"
    );
}

#[test]
fn harness_force_new_is_one_shot() {
    let (_dir, store) = store();
    assert!(!store.consume_force_new(9));
    assert!(store.arm_force_new(9));
    assert!(store.dir(9).join("harness_force_new").is_file());
    assert!(store.consume_force_new(9));
    assert!(!store.consume_force_new(9), "cleared as it is read");
    assert!(store.arm_force_new(9), "no mapping: still armed");
}

#[test]
fn arm_force_new_keeps_the_sub_agent_mapping_and_only_forget_deletes_it() {
    let (_dir, store) = store();
    std::fs::create_dir_all(store.dir(9)).unwrap();
    let mapping = store.dir(9).join(bot::session::SUB_AGENTS_FILE);
    std::fs::write(&mapping, "{\"version\":1,\"roles\":{}}").unwrap();
    std::fs::write(store.dir(9).join("profile.txt"), "cc").unwrap();
    // Degenerate recovery / learning teacher arm the marker only (TODO SM.6).
    assert!(store.arm_force_new(9));
    assert!(mapping.is_file(), "arm_force_new keeps sub_agents.json");
    // `!harnessnew` also forgets the mapping (design D4); other files stay.
    store.forget_sub_agent_models(9);
    assert!(!mapping.exists(), "sub_agents.json deleted");
    assert!(store.dir(9).join("profile.txt").is_file());
    store.forget_sub_agent_models(9); // no mapping: no-op
}
