//! The in-process harness `memory` tool: the env contract the bot hands the harness, approval
//! staging onto the owner's card, and the tool schema. Store semantics are covered by `memory/tests/curated.rs`.

use std::collections::HashMap;

use bot::memory_tool::{
    APPROVAL_ENV, DB_ENV, NUDGE_INTERVAL_ENV, NUDGE_TAG, ORIGIN, PROJECT_ENV, harness_call,
    harness_tool, review_nudge, turns_since_memory,
};
use bot::memory_ui::MemoryUi;
use common::llm::{Message, ToolCall};
use memory::curated::{CuratedSettings, ObservationRows, Store, ToolTurn};
use serde_json::{Value, json};

const REPO: Option<&str> = Some("git:example.com/owner/repo");

fn ui() -> (tempfile::TempDir, MemoryUi) {
    let dir = tempfile::tempdir().unwrap();
    let ui = MemoryUi::open(
        &dir.path().join("saengharness.db"),
        CuratedSettings::default(),
    )
    .unwrap();
    (dir, ui)
}

fn lookup(env: Vec<(String, String)>) -> impl Fn(&str) -> Option<String> {
    let map: HashMap<String, String> = env.into_iter().collect();
    move |k| map.get(k).cloned()
}

#[test]
fn harness_tool_is_the_ts_memory_tool() {
    let tool = harness_tool();
    assert_eq!(tool.name, "memory");
    let props = tool.parameters["properties"].as_object().unwrap();
    let mut keys: Vec<&str> = props.keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        [
            "action",
            "content",
            "new_text",
            "old_text",
            "operations",
            "target"
        ]
    );
    assert_eq!(tool.parameters["required"], json!(["target"]));
    assert_eq!(props["target"]["enum"], json!(["memory", "user"]));
    assert!(
        tool.description
            .starts_with("Keep durable facts in persistent memory.")
    );
    assert!(tool.description.contains("<memory_params_example>"));
}

/// UI state from one source: the env carries the resolved switch, not the stored setting.
#[test]
fn harness_env_carries_the_resolved_approval_not_the_stored_setting() {
    let (dir, ui) = ui();
    let env = lookup(ui.harness_env(REPO));
    assert_eq!(env(APPROVAL_ENV).as_deref(), Some("0"));
    ui.command(REPO, "approval on");
    let env = lookup(ui.harness_env(REPO));
    assert_eq!(
        env(APPROVAL_ENV).as_deref(),
        Some(if ui.approval() { "1" } else { "0" })
    );
    assert_eq!(env(APPROVAL_ENV).as_deref(), Some("1"));
    assert_eq!(
        env(DB_ENV).as_deref(),
        Some(
            dir.path()
                .join("saengharness.db")
                .to_string_lossy()
                .as_ref()
        )
    );
    assert_eq!(env(PROJECT_ENV).as_deref(), REPO);
    assert_eq!(
        lookup(ui.harness_env(None))(PROJECT_ENV).as_deref(),
        Some("")
    );
}

#[test]
fn an_approval_turn_stages_the_write_onto_the_owner_card() {
    let (_dir, ui) = ui();
    ui.command(REPO, "approval on");
    let env = lookup(ui.harness_env(REPO));
    let mut turn = ToolTurn::new(false);
    let out = harness_call(
        json!({"target": "user", "action": "add", "content": "Owner reads Thai"}),
        &mut turn,
        &env,
    );
    assert_eq!(
        (out["success"].clone(), out["staged"].clone()),
        (json!(true), json!(true)),
        "{out}"
    );
    let id = out["pending_id"].as_str().unwrap().to_string();
    let card = ui.card();
    assert_eq!(
        card.embeds[0].title.as_deref(),
        Some("💾 Memory รออนุมัติ (1)")
    );
    assert!(
        card.embeds[0]
            .description
            .as_deref()
            .unwrap()
            .starts_with(&format!("`{id}` "))
    );
    assert!(!ui.session_block(REPO).contains("Owner reads Thai"));
}

#[test]
fn approval_off_writes_at_once_and_the_list_shows_it() {
    let (_dir, ui) = ui();
    let env = lookup(ui.harness_env(REPO));
    let mut turn = ToolTurn::new(false);
    let out = harness_call(
        json!({"target": "memory", "action": "add", "content": "Repo uses cargo"}),
        &mut turn,
        &env,
    );
    assert_eq!(out["done"], json!(true), "{out}");
    assert!(ui.session_block(REPO).contains("Repo uses cargo"));
}

/// The TS schema's `coerceToArray`: a JSON-string `operations` is parsed into the batch.
#[test]
fn a_json_string_operations_batch_is_coerced() {
    let (_dir, ui) = ui();
    let env = lookup(ui.harness_env(REPO));
    let mut turn = ToolTurn::new(false);
    let ops = r#"[{"action":"add","content":"fact one"},{"action":"add","content":"fact two"}]"#;
    let out = harness_call(
        json!({"target": "memory", "operations": ops}),
        &mut turn,
        &env,
    );
    assert_eq!(out["entry_count"], json!(2), "{out}");
}

#[test]
fn a_review_turn_stages_a_remove_with_the_harness_origin() {
    let (dir, ui) = ui();
    let env = lookup(ui.harness_env(REPO));
    let mut turn = ToolTurn::new(true);
    let seed = json!({"target": "memory", "action": "add", "content": "seed entry"});
    assert_eq!(harness_call(seed, &mut turn, &env)["success"], json!(true));
    let removed = harness_call(
        json!({"target": "memory", "action": "remove", "old_text": "seed"}),
        &mut turn,
        &env,
    );
    assert_eq!(removed["proposal_staged"], json!(true), "{removed}");
    assert!(ui.session_block(REPO).contains("seed entry"));
    let mut conn =
        common::store::open(&dir.path().join("saengharness.db"), &[memory::MIGRATIONS]).unwrap();
    let pending = Store::new(
        &mut conn,
        &ObservationRows,
        REPO,
        &CuratedSettings::default(),
    )
    .list_pending();
    let origins: Vec<&str> = pending.iter().map(|r| r.origin.as_str()).collect();
    assert_eq!(origins, [ORIGIN]);
}

#[test]
fn no_db_env_is_a_tool_error_not_a_panic() {
    let mut turn = ToolTurn::new(false);
    let out: Value = harness_call(
        json!({"target": "user", "action": "add", "content": "x"}),
        &mut turn,
        &|_| None,
    );
    assert_eq!(out["success"], json!(false));
    assert!(
        out["error"]
            .as_str()
            .unwrap()
            .starts_with("Memory store error"),
        "{out}"
    );
}

// ── review nudge (TS `memory-tool.test.ts` "review nudge") ─────────────────

fn owner(text: &str) -> Message {
    Message::User(text.into())
}

fn memory_call() -> Vec<Message> {
    vec![
        Message::Assistant {
            text: String::new(),
            reasoning: String::new(),
            tool_calls: vec![ToolCall {
                id: "t1".into(),
                name: "memory".into(),
                arguments: "{}".into(),
            }],
        },
        Message::Tool {
            tool_call_id: "t1".into(),
            content: "{}".into(),
        },
    ]
}

#[test]
fn counts_owner_turns_since_the_last_memory_call_or_nudge_current_turn_included() {
    assert_eq!(turns_since_memory(&[]), 1);
    assert_eq!(turns_since_memory(&[owner("a"), owner("b")]), 3);
    let mut history = vec![owner("a")];
    history.extend(memory_call());
    history.push(owner("b"));
    assert_eq!(turns_since_memory(&history), 2);
    let tagged = format!("b {NUDGE_TAG} review");
    assert_eq!(
        turns_since_memory(&[owner("a"), owner(&tagged), owner("c")]),
        2
    );
    // Harness notes (`<system>`) and compaction text are not owner turns.
    assert_eq!(
        turns_since_memory(&[owner("a"), owner("<system>step limit</system>")]),
        2
    );
}

#[test]
fn nudge_due_at_the_interval_off_at_0_without_the_tool_or_on_an_empty_prompt() {
    let (_dir, ui) = ui();
    let mut env = ui.harness_env(REPO);
    env.push((NUDGE_INTERVAL_ENV.into(), "3".into()));
    let env = lookup(env);
    let tools = vec!["memory".to_string()];
    let two = [owner("a"), owner("b")];
    assert_eq!(review_nudge("next", &[owner("a")], &tools, &env), None);
    let due = review_nudge("next", &two, &tools, &env).expect("due");
    assert!(due.starts_with(NUDGE_TAG), "{due}");
    assert!(
        due.ends_with("a replace or remove is staged for the owner's approval."),
        "{due}"
    );
    let off = |k: &str| {
        if k == NUDGE_INTERVAL_ENV {
            Some("0".into())
        } else {
            env(k)
        }
    };
    assert_eq!(review_nudge("next", &two, &tools, &off), None);
    assert_eq!(
        review_nudge("next", &two, &["read_files".to_string()], &env),
        None
    );
    assert_eq!(review_nudge("  ", &two, &tools, &env), None);
}

#[test]
fn nudge_needs_a_store_that_is_on() {
    let dir = tempfile::tempdir().unwrap();
    let settings = CuratedSettings {
        user_enabled: false,
        nudge_interval: 1,
        ..CuratedSettings::default()
    };
    let ui = MemoryUi::open(&dir.path().join("saengharness.db"), settings).unwrap();
    let tools = vec!["memory".to_string()];
    // No repo bound and the user store off: nothing to review.
    let env = lookup(ui.harness_env(None));
    assert_eq!(review_nudge("next", &[], &tools, &env), None);
    // A repo bound: the memory store is on.
    let env = lookup(ui.harness_env(REPO));
    assert!(review_nudge("next", &[], &tools, &env).is_some());
}

#[test]
fn harness_env_carries_the_nudge_interval() {
    let dir = tempfile::tempdir().unwrap();
    let settings = CuratedSettings {
        nudge_interval: 7,
        ..CuratedSettings::default()
    };
    let ui = MemoryUi::open(&dir.path().join("saengharness.db"), settings).unwrap();
    let env = lookup(ui.harness_env(REPO));
    assert_eq!(env(NUDGE_INTERVAL_ENV).as_deref(), Some("7"));
}
