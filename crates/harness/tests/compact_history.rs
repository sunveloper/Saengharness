// From Codebuff (Apache-2.0), translated to Rust and modified; see docs/third-party-notices.md.
//! Mechanical context compaction (`harness::compact`) and token counting.
//! Rust history carries no tags or timestamps: the live prompt is an index, the cache gap a number.

use common::llm::{ApiCallError, LlmError, Message, ToolCall};
use harness::compact::{
    self, Compaction, DEFAULT_CACHE_EXPIRY_MIN_TOKENS, DEFAULT_CACHE_EXPIRY_MS, Request, Trigger,
};
use serde_json::{Value, json};

const MINUTE: u64 = 60 * 1000;

fn user(text: &str) -> Message {
    Message::User(text.into())
}

fn assistant(text: &str) -> Message {
    Message::Assistant {
        text: text.into(),
        reasoning: String::new(),
        tool_calls: vec![],
    }
}

fn call_with_id(id: &str, name: &str, input: Value) -> Message {
    Message::Assistant {
        text: String::new(),
        reasoning: String::new(),
        tool_calls: vec![ToolCall {
            id: id.into(),
            name: name.into(),
            arguments: input.to_string(),
        }],
    }
}

fn call(name: &str, input: Value) -> Message {
    call_with_id("c1", name, input)
}

fn result_with_id(id: &str, value: Value) -> Message {
    Message::Tool {
        tool_call_id: id.into(),
        content: value.to_string(),
    }
}

fn result(value: Value) -> Message {
    result_with_id("c1", value)
}

fn text(message: &Message) -> &str {
    match message {
        Message::User(text) | Message::System(text) => text,
        Message::Assistant { text, .. } => text,
        Message::Tool { content, .. } => content,
        Message::Image { data, .. } => data,
    }
}

fn image(data: &str) -> Message {
    Message::Image {
        media_type: "image/png".into(),
        data: data.into(),
    }
}

/// `compactMessages` with default budgets and no verbatim tail.
fn compact(messages: &[Message], live: Option<usize>) -> Compaction {
    compact::compact_messages(messages, live, compact::Budgets::default())
}

fn tail(messages: &[Message], live: Option<usize>, tail: usize) -> Compaction {
    compact::compact_messages(
        messages,
        live,
        compact::Budgets {
            verbatim_tail: tail,
            ..Default::default()
        },
    )
}

fn big_call(path: &str) -> Message {
    call("read_files", json!({ "paths": [path] }))
}

fn big_result(marker: &str) -> Message {
    result(json!({ "content": format!("{marker} {}", "x".repeat(3_000)) }))
}

// --- compactMessages ---

#[test]
fn replaces_history_with_a_summary_and_keeps_the_live_prompt() {
    let out = compact(
        &[
            user("old question"),
            assistant("old answer"),
            user("the live question"),
        ],
        Some(2),
    );
    assert_eq!(out.messages.len(), 2);
    let summary = text(&out.messages[0]);
    assert!(summary.contains("<conversation_summary>"));
    assert!(summary.contains("old question"));
    assert!(summary.contains("old answer"));
    assert_eq!(out.messages[1], user("the live question"));
    assert_eq!(out.live_prompt, Some(1));
}

#[test]
fn keeps_the_concrete_details_of_the_work() {
    let out = compact(
        &[
            user("fix the bug"),
            call_with_id(
                "a",
                "read_files",
                json!({ "paths": [{ "path": "src/server.ts", "offset": 0 }] }),
            ),
            call_with_id("b", "str_replace", json!({ "path": "src/server.ts" })),
            call_with_id(
                "c",
                "run_terminal_command",
                json!({ "command": "bun test" }),
            ),
            result_with_id("c", json!({ "exitCode": 1 })),
        ],
        Some(0),
    );
    let summary = text(&out.messages[0]);
    assert!(
        summary.contains("inspected files: src/server.ts"),
        "{summary}"
    );
    assert!(summary.contains("edited file: src/server.ts"));
    assert!(summary.contains("ran command: bun test"));
    assert!(summary.contains("Command failed with exit code: 1"));
}

#[test]
fn appends_a_continuation_prompt_mid_turn() {
    let out = compact(
        &[user("the live question"), assistant("working on it")],
        Some(0),
    );
    assert_eq!(out.messages.len(), 2);
    assert!(text(&out.messages[1]).contains("Continue the existing assistant turn"));
    assert!(text(&out.messages[0]).contains("the live question"));
    assert_eq!(out.live_prompt, None);
    assert!(out.stats.mid_turn);
}

#[test]
fn keeps_an_enormous_live_prompt_readable_mid_turn() {
    let huge = format!("IMPORTANT REQUEST {} FINAL LINE", "x".repeat(500_000));
    let mut history = vec![user(&huge)];
    history.extend((0..50).map(|i| assistant(&format!("step {i}"))));
    let out = compact(&history, Some(0));
    let summary = text(&out.messages[0]);
    assert!(summary.contains("IMPORTANT REQUEST"));
    assert!(summary.contains("FINAL LINE"));
    assert!(summary.contains("[...truncated "));
}

#[test]
fn folds_a_previous_summary_back_in() {
    let first = compact(
        &[user("the original request"), assistant("working on it")],
        Some(0),
    );
    let mut again = first.messages.clone();
    again.push(assistant("more work"));
    let second = compact(&again, first.live_prompt);
    assert_eq!(second.messages.len(), 2);
    let summary = text(&second.messages[0]);
    assert!(summary.contains("the original request"));
    assert!(summary.contains("more work"));
    assert_eq!(summary.matches("<conversation_summary>").count(), 1);
    assert!(second.stats.previous_summary_entry_count > 0);
    assert!(text(&second.messages[1]).contains("Continue the existing assistant turn"));
}

#[test]
fn a_user_message_mentioning_the_tag_is_not_a_summary() {
    let out = compact(
        &[
            user("why does the code emit <conversation_summary> around the memory?"),
            assistant("because the model needs a delimiter"),
            user("got it, now fix the bug"),
        ],
        Some(2),
    );
    assert!(text(&out.messages[0]).contains("why does the code emit"));
}

#[test]
fn spends_the_two_budgets_independently() {
    let mut history = vec![user("the first request I made")];
    history.extend((0..200).map(|i| assistant(&format!("step {i}: {}", "x".repeat(500)))));
    history.push(user("the live question"));
    let live = history.len() - 1;
    let out = compact::compact_messages(
        &history,
        Some(live),
        compact::Budgets {
            assistant_tool: 1_000,
            user: 50_000,
            verbatim_tail: 0,
            ..Default::default()
        },
    );
    assert!(text(&out.messages[0]).contains("the first request I made"));
    assert!(out.stats.dropped_assistant_tool_entry_count > 0);
    assert_eq!(out.stats.dropped_user_entry_count, 0);
}

#[test]
fn always_keeps_the_newest_entry() {
    let out = compact::compact_messages(
        &[
            user("old"),
            assistant(&format!("HUGE {}", "y".repeat(50_000))),
        ],
        Some(0),
        compact::Budgets {
            assistant_tool: 10,
            user: 10,
            verbatim_tail: 0,
            ..Default::default()
        },
    );
    assert!(out.stats.newest_entry_forced);
    assert!(text(&out.messages[0]).contains("HUGE"));
}

#[test]
fn summary_stays_under_the_default_budgets() {
    let mut history = vec![user("do the thing")];
    for i in 0..400 {
        history.push(if i % 2 == 0 {
            assistant(&format!("assistant turn {i} {}", "z".repeat(2_000)))
        } else {
            result(json!({ "content": "z".repeat(20_000) }))
        });
    }
    let out = compact(&history, Some(0));
    assert!(out.summary_text.chars().count().div_ceil(3) < 75_000);
}

#[test]
fn tool_results_keep_only_errors_and_edit_outcomes() {
    let out = compact(
        &[
            user("go"),
            call_with_id("a", "read_files", json!({ "paths": ["a.rs"] })),
            result_with_id("a", json!({ "content": "SECRET FILE BODY" })),
            call_with_id("b", "write_file", json!({ "path": "b.rs" })),
            result_with_id("b", json!({ "message": "Wrote b.rs" })),
            call_with_id("c", "code_search", json!({ "pattern": "fn main" })),
            result_with_id("c", json!({ "errorMessage": "rg failed" })),
        ],
        Some(0),
    );
    let summary = text(&out.messages[0]);
    assert!(!summary.contains("SECRET FILE BODY"));
    assert!(
        summary.contains("Edit result from write_file:\n{\"message\":\"Wrote b.rs\"}"),
        "{summary}"
    );
    assert!(summary.contains("Tool error from code_search: rg failed"));
    assert!(summary.contains("code search for \"fn main\""));
}

#[test]
fn think_tags_are_stripped_from_progress_notes() {
    let out = compact(
        &[user("q"), assistant("<think>private</think>public note")],
        Some(0),
    );
    let summary = text(&out.messages[0]);
    assert!(summary.contains("Progress note:\npublic note"));
    assert!(!summary.contains("private"));
}

// --- trigger ---

fn trigger_for(tokens: usize, gap: Option<u64>, ttl: Option<u64>) -> Option<Trigger> {
    compact::evaluate_trigger(
        tokens,
        400_000,
        gap,
        ttl,
        Some(DEFAULT_CACHE_EXPIRY_MIN_TOKENS),
    )
    .trigger
}

const WORTH: usize = DEFAULT_CACHE_EXPIRY_MIN_TOKENS + 1;
const TTL: Option<u64> = Some(DEFAULT_CACHE_EXPIRY_MS);

#[test]
fn trigger_quiet_while_the_context_fits_and_the_cache_is_warm() {
    assert_eq!(trigger_for(WORTH, Some(5 * MINUTE), TTL), None);
}

#[test]
fn trigger_fires_on_the_context_limit_with_a_warm_cache() {
    assert_eq!(
        trigger_for(500_000, Some(5 * MINUTE), TTL),
        Some(Trigger::ContextLimit)
    );
}

#[test]
fn trigger_fires_on_a_cold_cache_when_the_context_fits() {
    let check = compact::evaluate_trigger(
        WORTH,
        400_000,
        Some(45 * MINUTE),
        TTL,
        Some(DEFAULT_CACHE_EXPIRY_MIN_TOKENS),
    );
    assert_eq!(check.trigger, Some(Trigger::CacheExpiry));
    assert_eq!(check.cache_gap_ms, Some(45 * MINUTE));
}

#[test]
fn trigger_leaves_a_small_conversation_alone() {
    let check = compact::evaluate_trigger(
        DEFAULT_CACHE_EXPIRY_MIN_TOKENS - 1,
        400_000,
        Some(600 * MINUTE),
        TTL,
        Some(DEFAULT_CACHE_EXPIRY_MIN_TOKENS),
    );
    assert_eq!(check.trigger, None);
    assert_eq!(check.cache_gap_ms, None);
    assert_eq!(
        trigger_for(DEFAULT_CACHE_EXPIRY_MIN_TOKENS, Some(600 * MINUTE), TTL),
        Some(Trigger::CacheExpiry)
    );
}

#[test]
fn trigger_honours_a_custom_floor_and_none_removes_it() {
    assert_eq!(trigger_for(1_000, Some(45 * MINUTE), TTL), None);
    let with =
        |floor| compact::evaluate_trigger(1_000, 400_000, Some(45 * MINUTE), TTL, floor).trigger;
    assert_eq!(with(Some(500)), Some(Trigger::CacheExpiry));
    assert_eq!(with(None), Some(Trigger::CacheExpiry));
    let limit =
        compact::evaluate_trigger(500_000, 400_000, Some(45 * MINUTE), TTL, Some(10_000_000));
    assert_eq!(limit.trigger, Some(Trigger::ContextLimit));
}

#[test]
fn trigger_reports_both() {
    let both = trigger_for(500_000, Some(45 * MINUTE), TTL);
    assert_eq!(both, Some(Trigger::ContextLimitAndCacheExpiry));
    assert_eq!(both.unwrap().as_str(), "context_limit_and_cache_expiry");
}

#[test]
fn trigger_honours_a_custom_ttl_and_none_disables_it() {
    assert_eq!(trigger_for(WORTH, Some(10 * MINUTE), TTL), None);
    assert_eq!(
        trigger_for(WORTH, Some(10 * MINUTE), Some(5 * MINUTE)),
        Some(Trigger::CacheExpiry)
    );
    assert_eq!(
        trigger_for(WORTH, Some(45 * MINUTE), Some(60 * MINUTE)),
        None
    );
    let off = compact::evaluate_trigger(
        WORTH,
        400_000,
        Some(600 * MINUTE),
        None,
        Some(DEFAULT_CACHE_EXPIRY_MIN_TOKENS),
    );
    assert_eq!(off.trigger, None);
    assert_eq!(off.cache_gap_ms, None);
    assert_eq!(
        trigger_for(500_000, Some(600 * MINUTE), None),
        Some(Trigger::ContextLimit)
    );
}

// --- maybeCompactHistory ---

#[test]
fn maybe_compact_leaves_history_alone_without_a_trigger() {
    let history = [user("q")];
    assert!(compact::maybe_compact(Request::new(&history, Some(0), 10, 400_000)).is_none());
}

#[test]
fn maybe_compact_overflow_forces_the_context_limit() {
    let history = [user("q"), assistant("a")];
    let done = compact::maybe_compact(Request {
        overflow: true,
        ..Request::new(&history, Some(0), 10, 400_000)
    })
    .unwrap();
    assert_eq!(done.event["trigger_reason"], "context_limit");
    assert_eq!(done.event["context_overflow"], true);
}

#[test]
fn maybe_compact_logs_the_trigger_gap_and_stats() {
    let history = [assistant("previous turn answer"), user("the new question")];
    let done = compact::maybe_compact(Request {
        cache_gap_ms: Some(45 * MINUTE),
        ..Request::new(&history, Some(1), DEFAULT_CACHE_EXPIRY_MIN_TOKENS, 400_000)
    })
    .unwrap();
    let event = done.event.as_object().unwrap();
    assert_eq!(event["axiomEvent"], "context_compaction_completed");
    assert_eq!(event["trigger_reason"], "cache_expiry");
    assert_eq!(event["cache_gap_ms"], 45 * MINUTE);
    assert_eq!(event["cache_expiry_ms"], DEFAULT_CACHE_EXPIRY_MS);
    assert_eq!(
        event["context_token_count"],
        DEFAULT_CACHE_EXPIRY_MIN_TOKENS
    );
    for key in [
        "mid_turn",
        "user_budget",
        "assistant_tool_budget",
        "previous_summary_entry_count",
        "user_entry_count",
        "dropped_user_entry_count",
        "assistant_tool_entry_count",
        "dropped_assistant_tool_entry_count",
        "newest_entry_forced",
        "live_user_prompt_found",
        "summary_estimated_tokens",
        "cache_expiry_min_tokens",
        "max_context_length",
        "message_count",
        "verbatim_tail_message_count",
    ] {
        assert!(event.contains_key(key), "missing {key}");
    }
    let camel: Vec<_> = event
        .keys()
        .filter(|k| k.chars().any(|c| c.is_ascii_uppercase()))
        .collect();
    assert_eq!(camel, ["axiomEvent"]);
}

#[test]
fn maybe_compact_omits_cache_fields_when_disabled() {
    let history = [assistant("a"), user("q")];
    let done = compact::maybe_compact(Request {
        cache_gap_ms: Some(600 * MINUTE),
        cache_expiry_ms: None,
        ..Request::new(&history, Some(1), 500_000, 400_000)
    })
    .unwrap();
    assert_eq!(done.event["trigger_reason"], "context_limit");
    assert!(done.event.get("cache_gap_ms").is_none());
    assert!(done.event.get("cache_expiry_ms").is_none());
}

#[test]
fn maybe_compact_applies_passed_budgets() {
    let history = [
        user("an old question that fills the budget"),
        assistant("old answer"),
        assistant("another old reply"),
        user("the newest live question"),
    ];
    let done = compact::maybe_compact(Request {
        user_budget: 10,
        assistant_tool_budget: 1_000,
        verbatim_tail_tokens: Some(0),
        ..Request::new(&history, Some(3), 500_000, 400_000)
    })
    .unwrap();
    let summary = text(&done.compaction.messages[0]);
    assert!(!summary.contains("an old question that fills"));
    assert!(summary.contains("old answer"));
}

#[test]
fn maybe_compact_keeps_16_percent_verbatim() {
    let mut history = vec![user("build the feature")];
    for i in 0..6 {
        history.push(big_call(&format!("f{i}.ts")));
        history.push(big_result(&format!("BODY {i}")));
    }
    let done = compact::maybe_compact(Request::new(&history, Some(0), 20_000, 10_000)).unwrap();
    let kept: Vec<_> = done
        .compaction
        .messages
        .iter()
        .filter(|m| matches!(m, Message::Tool { .. }))
        .collect();
    assert_eq!(kept, [history.last().unwrap()]);
}

/// The old 25% ceiling went with the shares (owner 2026-11-03): at 100000 the budgets
/// are 12.5% and 5%, rounded, not 25000 / 20000.
#[test]
fn maybe_compact_budgets_are_the_window_shares() {
    let history = [user("q"), assistant("a")];
    let done = compact::maybe_compact(Request::new(&history, Some(0), 200_000, 100_000)).unwrap();
    assert_eq!(done.event["user_budget"], 13_000);
    assert_eq!(done.event["assistant_tool_budget"], 5_000);
}

// --- verbatim tail ---

#[test]
fn tail_keeps_the_newest_messages_verbatim() {
    let history = [
        user("build the feature"),
        assistant("OLD PROGRESS NOTE"),
        big_call("old.ts"),
        big_result("OLD FILE BODY"),
        big_call("new.ts"),
        big_result("NEW FILE BODY"),
    ];
    let out = tail(&history, Some(0), 1_500);
    assert_eq!(out.messages.len(), 4);
    assert!(text(&out.messages[0]).contains("OLD PROGRESS NOTE"));
    assert!(!text(&out.messages[0]).contains("new.ts"));
    assert_eq!(out.messages[1], history[4]);
    assert_eq!(out.messages[2], history[5]);
    assert!(text(&out.messages[3]).contains("Continue the existing assistant turn"));
}

#[test]
fn tail_never_keeps_a_result_without_its_call() {
    let history = [
        user("build the feature"),
        big_call("old.ts"),
        big_result("OLD FILE BODY"),
    ];
    let out = tail(&history, Some(0), 1_030);
    assert!(
        !out.messages
            .iter()
            .any(|m| matches!(m, Message::Tool { .. }))
    );
    assert!(text(&out.messages[0]).contains("inspected files: old.ts"));
}

#[test]
fn tail_goes_before_the_live_prompt_when_the_turn_has_not_started() {
    let history = [
        user("the first request"),
        assistant("FIRST ANSWER"),
        user("the live question"),
    ];
    let out = tail(&history, Some(2), 1_000);
    assert_eq!(out.messages.len(), 4);
    assert_eq!(out.messages[1], history[0]);
    assert_eq!(out.messages[2], history[1]);
    assert!(text(&out.messages[3]).contains("the live question"));
    assert_eq!(out.live_prompt, Some(3));
}

#[test]
fn tail_is_off_by_default() {
    let out = compact(&[user("q"), assistant("DONE WORK")], Some(0));
    assert_eq!(out.messages.len(), 2);
    assert!(text(&out.messages[0]).contains("DONE WORK"));
}

#[test]
fn tail_never_orphans_a_result_in_a_parallel_batch() {
    let body = |marker: &str| json!({ "content": format!("{marker} {}", "x".repeat(3_000)) });
    let history = [
        user("build the feature"),
        call_with_id("c1", "read_files", json!({ "paths": ["old.ts"] })),
        call_with_id("c2", "read_files", json!({ "paths": ["mid.ts"] })),
        result_with_id("c1", body("OLD FILE BODY")),
        result_with_id("c2", body("MID FILE BODY")),
        assistant("LATER PROGRESS NOTE"),
    ];
    let mut violations = vec![];
    for tokens in (0..=2_200).step_by(7) {
        let out = tail(&history, Some(0), tokens);
        let ids: Vec<&str> = out
            .messages
            .iter()
            .flat_map(|m| match m {
                Message::Assistant { tool_calls, .. } => {
                    tool_calls.iter().map(|c| c.id.as_str()).collect()
                }
                _ => vec![],
            })
            .collect();
        for m in &out.messages {
            if let Message::Tool { tool_call_id, .. } = m
                && !ids.contains(&tool_call_id.as_str())
            {
                violations.push(format!(
                    "tail {tokens}: tool {tool_call_id} without its call"
                ));
            }
        }
    }
    assert_eq!(violations, Vec::<String>::new());
}

// --- isContextOverflowError ---

fn api(message: &str, body: Option<&str>) -> LlmError {
    ApiCallError {
        message: message.into(),
        url: "http://x".into(),
        status_code: Some(400),
        is_retryable: false,
        response_body: body.map(Into::into),
        retry_after_ms: None,
        retry_after: None,
    }
    .into()
}

#[test]
fn overflow_recognizes_provider_wordings() {
    for message in [
        "This model's maximum context length is 131072 tokens. However, you requested 140000 tokens.",
        "prompt is too long: 210000 tokens > 200000 maximum",
        "the request exceeds the available context size, try increasing it",
        "context_length_exceeded",
        "Input is too long for requested model.",
    ] {
        assert!(
            compact::is_context_overflow(&api(message, None)),
            "{message}"
        );
    }
}

#[test]
fn overflow_reads_the_response_body_and_retry_errors() {
    let body = api(
        "Bad Request",
        Some(r#"{"error":{"code":"context_length_exceeded"}}"#),
    );
    assert!(compact::is_context_overflow(&body));
    let retry = LlmError::Retry {
        reason: common::llm::RetryReason::ErrorNotRetryable,
        errors: vec![body],
    };
    assert!(compact::is_context_overflow(&retry));
}

#[test]
fn overflow_ignores_other_errors() {
    assert!(!compact::is_context_overflow(&api(
        "rate limit exceeded",
        None
    )));
    assert!(!compact::is_context_overflow(&LlmError::Transport {
        message: "fetch failed".into(),
        transient: true,
    }));
}

// --- token estimate ---

#[test]
fn message_tokens_add_overhead_per_message() {
    let text = "hello world ".repeat(100);
    let count = compact::count_message_tokens(&[user(&text)]);
    let base = harness::tools::files::count_tokens(&text);
    assert!(count > base && count < base + 100, "{count} vs {base}");
    assert_eq!(compact::count_message_tokens(&[user(""), user("")]), 16);
}

#[test]
fn message_tokens_count_tool_calls_and_results() {
    let calls = compact::count_message_tokens(&[call("read_files", json!({ "paths": ["a.rs"] }))]);
    assert!(calls > 8);
    let results = compact::count_message_tokens(&[result(json!({ "content": "x".repeat(300) }))]);
    assert!(results > 8);
}

// IMAGE_TOKEN_ESTIMATE (an image counts 1600, whatever its size).
#[test]
fn message_tokens_count_an_image_as_1600() {
    assert_eq!(
        compact::count_message_tokens(&[image(&"A".repeat(400_000))]),
        1600 + 8
    );
}

// `lastUserImageParts`: images leave the summary text, the newest one
// is re-attached right after the summary; one already in the verbatim tail is not duplicated.
#[test]
fn compaction_carries_the_newest_summarized_image_after_the_summary() {
    let messages = [
        user("look at both"),
        call_with_id("a", "view_image", json!({ "path": "a.png" })),
        result_with_id("a", json!({ "ocrText": "first" })),
        image("OLD"),
        call_with_id("b", "view_image", json!({ "path": "b.png" })),
        result_with_id("b", json!({ "ocrText": "second" })),
        image("NEW"),
        assistant("seen"),
    ];
    let out = compact(&messages, Some(0));
    assert!(!out.summary_text.contains("NEW") && !out.summary_text.contains("OLD"));
    assert!(text(&out.messages[0]).starts_with("<conversation_summary>"));
    assert_eq!(out.messages[1], image("NEW"));
    assert_eq!(
        out.messages
            .iter()
            .filter(|m| matches!(m, Message::Image { .. }))
            .count(),
        1
    );

    let kept = tail(&messages, None, 1_000_000);
    assert_eq!(
        kept.messages
            .iter()
            .filter(|m| matches!(m, Message::Image { .. }))
            .count(),
        2,
        "{:?}",
        kept.messages
    );
}

/// Job 09bdfabf: 7 pictures of 1 MiB pass the 6 MiB trigger; the newest 3 (3 MiB) stay, the older
/// ones become the note in place, the next pass finds nothing to do and a summary skips the notes.
#[test]
fn trim_images_keeps_the_newest_within_the_byte_budget() {
    let mib = 1024 * 1024;
    let mut history = vec![user("look")];
    history.extend((0..7).map(|n| image(&n.to_string().repeat(mib))));
    let trim = compact::trim_images(&mut history).unwrap();
    assert_eq!(
        (trim.removed, trim.kept, trim.bytes_before, trim.bytes_after),
        (4, 3, 7 * mib, 3 * mib)
    );
    assert_eq!(history.len(), 8);
    assert!(
        history[1..5]
            .iter()
            .all(|m| *m == user(compact::TRIMMED_IMAGE_NOTE))
    );
    assert_eq!(history[5], image(&"4".repeat(mib)));
    assert_eq!(compact::trim_images(&mut history), None);
    let out = compact(&history, None);
    assert!(out.summary_text.contains("look"), "{}", out.summary_text);
    assert!(
        !out.summary_text.contains("picture was removed"),
        "{}",
        out.summary_text
    );
}

// --- summaries of tool calls and results (compactMessages entries) ---

const SEPARATOR: &str = "\n\n---\n\n";
/// The summary entries after the opening `[USER]` one, for a turn of `go` + one assistant message
/// per entry of `messages`.
fn entries_of(messages: Vec<Message>) -> Vec<String> {
    let mut history = vec![user("go")];
    history.extend(messages);
    let out = compact(&history, Some(0));
    let mut entries = out.summary_text.split(SEPARATOR);
    assert_eq!(entries.next(), Some("[USER]\ngo"));
    entries.map(str::to_string).collect()
}

/// One assistant message per `(tool, input)`; the entry each becomes in the summary.
fn call_lines(calls: Vec<(&str, Value)>) -> Vec<String> {
    entries_of(
        calls
            .into_iter()
            .enumerate()
            .map(|(i, (name, input))| call_with_id(&format!("c{i}"), name, input))
            .collect(),
    )
}

fn check_calls(calls: Vec<(&str, Value, String)>) {
    let expected: Vec<String> = calls.iter().map(|c| c.2.clone()).collect();
    let got = call_lines(calls.into_iter().map(|(n, i, _)| (n, i)).collect());
    assert_eq!(got, expected);
}

#[test]
fn file_tools_are_described_by_their_paths() {
    let c = |name, input, line: &str| (name, input, line.to_string());
    check_calls(vec![
        c("read_files", json!({}), "inspected files"),
        c("read_files", json!({ "paths": [] }), "inspected files"),
        c(
            "read_files",
            json!({ "paths": ["a.rs", { "path": "b.rs" }, 7] }),
            "inspected files: a.rs, b.rs, ",
        ),
        c("write_file", json!({ "path": "w.rs" }), "wrote file: w.rs"),
        c("write_file", json!({ "path": "" }), "wrote a file"),
        c("str_replace", json!({}), "edited a file"),
        c(
            "str_replace",
            json!({ "path": "s.rs" }),
            "edited file: s.rs",
        ),
        c(
            "list_directory",
            json!({ "path": "d" }),
            "listed directory: d",
        ),
        c("list_directory", json!({}), "listed a directory"),
        c("tree", json!({ "path": "t" }), "directory tree: t"),
        c("tree", json!({}), "directory tree"),
        c(
            "view_image",
            json!({ "path": "p.png" }),
            "viewed image: p.png",
        ),
        c("view_image", json!({}), "viewed an image"),
    ]);
}

#[test]
fn search_tools_are_described_by_their_query() {
    let c = |name, input, line: &str| (name, input, line.to_string());
    check_calls(vec![
        c(
            "code_search",
            json!({ "pattern": "fn x", "flags": "-i" }),
            "code search for \"fn x\" (-i)",
        ),
        c(
            "code_search",
            json!({ "pattern": "fn x" }),
            "code search for \"fn x\"",
        ),
        c("code_search", json!({ "flags": "-i" }), "code search"),
        c("code_search", json!({}), "code search"),
        c("glob", json!({ "pattern": "*.rs" }), "glob search for *.rs"),
        c("glob", json!({}), "glob search"),
        c(
            "web_search",
            json!({ "query": "rust" }),
            "web search for \"rust\"",
        ),
        c("web_search", json!({}), "web search"),
        c(
            "read_url",
            json!({ "url": "http://x" }),
            "read URL: http://x",
        ),
        c("read_url", json!({}), "read a URL"),
    ]);
}

#[test]
fn edit_and_command_tools_are_described_briefly() {
    let long = "x".repeat(60);
    let c = |name, input, line: &str| (name, input, line.to_string());
    check_calls(vec![
        c(
            "edit_files",
            json!({ "files": [{ "path": "a" }, { "path": "b" }, { "path": "c" }, { "path": "d" }, {}] }),
            "edited 5 file(s): a, b, c",
        ),
        c("edit_files", json!({ "files": [] }), "edited files"),
        c("edit_files", json!({}), "edited files"),
        c(
            "run_terminal_command",
            json!({ "command": long }),
            &format!("ran command: {}...", "x".repeat(50)),
        ),
        c("run_terminal_command", json!({}), "ran a terminal command"),
        c("suggest_followups", json!({}), "Suggested followups"),
        c("set_output", json!({}), "set structured output"),
        c("bogus_tool", json!({}), "used tool bogus_tool"),
    ]);
}

#[test]
fn todo_calls_report_progress_and_what_remains() {
    let c = |input, line: &str| ("write_todos", input, line.to_string());
    check_calls(vec![
        c(
            json!({ "todos": [
                { "task": "a", "completed": true },
                { "task": "b", "completed": 0 },
                { "task": "c", "completed": 1 },
                { "task": "d", "completed": "" },
                { "task": "e", "completed": null },
                { "task": "f", "completed": "yes" },
                { "completed": false },
            ] }),
            "Todos: 3/7 complete. Remaining:\n- b\n- d\n- e\n- ",
        ),
        c(
            json!({ "todos": [{ "task": "a", "completed": true }] }),
            "Todos: 1/1 complete (all done!)",
        ),
        c(json!({}), "Updated todos"),
    ]);
}

#[test]
fn memory_calls_name_the_store_and_each_change() {
    let c = |input, line: &str| ("memory", input, line.to_string());
    let long = "y".repeat(150);
    check_calls(vec![
        c(
            json!({ "target": "user", "action": "add", "content": "likes tea" }),
            "memory call on user profile: add \"likes tea\"",
        ),
        c(
            json!({ "target": "memory", "operations": [
                { "action": "add", "content": "x" },
                { "action": "replace", "old_text": "o", "content": null, "new_text": "n" },
                { "action": "remove", "old_text": "o" },
                { "action": "bogus" },
            ] }),
            "memory call on repo memory: add \"x\"; replace \"o\" with \"n\"; remove \"o\"; change",
        ),
        c(
            json!({ "action": "add", "content": long }),
            &format!("memory call on repo memory: add \"{}...\"", "y".repeat(100)),
        ),
    ]);
}

#[test]
fn ask_user_calls_list_the_questions() {
    let c = |input, line: &str| ("ask_user", input, line.to_string());
    check_calls(vec![
        c(
            json!({ "questions": [{ "question": "a?" }, { "question": "b?" }, {}] }),
            "Asked user: a?; b?; ",
        ),
        c(json!({ "questions": [] }), "Asked user question"),
        c(json!({}), "Asked user question"),
    ]);
}

#[test]
fn unparsable_call_arguments_summarize_like_an_empty_input() {
    let broken = Message::Assistant {
        text: String::new(),
        reasoning: String::new(),
        tool_calls: vec![ToolCall {
            id: "c0".into(),
            name: "write_file".into(),
            arguments: "{not json".into(),
        }],
    };
    assert_eq!(entries_of(vec![broken]), ["wrote a file"]);
}

#[test]
fn an_assistant_note_and_its_calls_share_one_entry() {
    let both = Message::Assistant {
        text: "looking now".into(),
        reasoning: "hidden".into(),
        tool_calls: vec![ToolCall {
            id: "c0".into(),
            name: "tree".into(),
            arguments: "{}".into(),
        }],
    };
    assert_eq!(
        entries_of(vec![both]),
        ["Progress note:\nlooking now", "directory tree"]
    );
}
/// The entries a tool result of `tool` with raw `content` adds to the summary.
fn result_entries(tool: &str, content: &str) -> Vec<String> {
    entries_of(vec![
        call_with_id("r", tool, json!({})),
        Message::Tool {
            tool_call_id: "r".into(),
            content: content.into(),
        },
    ])
    .split_off(1)
}

#[test]
fn tool_results_that_are_not_json_objects_leave_no_trace() {
    for content in ["plain text", "[1,2]", "42", "null", ""] {
        assert_eq!(result_entries("read_files", content), Vec::<String>::new());
    }
}

#[test]
fn tool_errors_prefer_error_message_and_are_clipped() {
    let both = json!({ "errorMessage": "first", "error": "second" }).to_string();
    assert_eq!(
        result_entries("glob", &both),
        ["Tool error from glob: first"]
    );
    let fallback = json!({ "errorMessage": "", "error": "second" }).to_string();
    assert_eq!(
        result_entries("glob", &fallback),
        ["Tool error from glob: second"]
    );
    let structured = json!({ "error": { "code": 7 } }).to_string();
    assert_eq!(
        result_entries("glob", &structured),
        ["Tool error from glob: {\"code\":7}"]
    );
    let long = json!({ "error": "e".repeat(150) }).to_string();
    assert_eq!(
        result_entries("glob", &long),
        [format!("Tool error from glob: {}...", "e".repeat(100))]
    );
    for none in [
        json!({ "error": "" }),
        json!({ "error": null }),
        json!({ "error": false }),
        json!({ "error": 0 }),
    ] {
        assert_eq!(
            result_entries("glob", &none.to_string()),
            Vec::<String>::new(),
            "{none}"
        );
    }
    assert_eq!(
        result_entries("glob", &json!({ "error": 3 }).to_string()),
        ["Tool error from glob: 3"]
    );
}

#[test]
fn only_a_failed_exit_code_of_a_command_is_kept() {
    let kept = |tool, value: Value| result_entries(tool, &value.to_string());
    assert_eq!(
        kept("run_terminal_command", json!({ "exitCode": 0 })),
        Vec::<String>::new()
    );
    assert_eq!(
        kept("run_terminal_command", json!({ "exitCode": 2 })),
        ["Command failed with exit code: 2"]
    );
    assert_eq!(
        kept("run_terminal_command", json!({ "stdout": "x" })),
        Vec::<String>::new()
    );
    assert_eq!(kept("glob", json!({ "exitCode": 2 })), Vec::<String>::new());
}

#[test]
fn ask_user_results_keep_the_answers() {
    let kept = |value: Value| result_entries("ask_user", &value.to_string());
    assert_eq!(
        kept(json!({ "skipped": true, "answers": [{ "otherText": "x" }] })),
        ["User skipped question"]
    );
    assert_eq!(
        kept(json!({ "answers": [
            { "otherText": "free text", "selectedOptions": ["a"] },
            { "selectedOptions": ["a", "b", 5] },
            { "selectedOption": "single" },
            {},
        ] })),
        ["User answered: free text; a, b; single; (no answer)"]
    );
    for none in [
        json!({ "answers": [] }),
        json!({ "answers": "x" }),
        json!({}),
    ] {
        assert_eq!(kept(none), Vec::<String>::new());
    }
}

#[test]
fn edit_results_are_kept_trimmed_and_clipped() {
    for tool in [
        "str_replace",
        "propose_str_replace",
        "write_file",
        "propose_write_file",
    ] {
        let content = format!("  {}  ", json!({ "ok": true }));
        assert_eq!(
            result_entries(tool, &content),
            [format!("Edit result from {tool}:\n{{\"ok\":true}}")]
        );
    }
    let long = json!({ "message": "m".repeat(3_000) }).to_string();
    let kept = result_entries("write_file", &long).remove(0);
    assert!(kept.ends_with("..."));
    assert_eq!(
        kept.chars().count(),
        "Edit result from write_file:\n".len() + 2003
    );
}

#[test]
fn an_error_and_an_edit_outcome_share_one_entry() {
    let content = json!({ "errorMessage": "boom" }).to_string();
    let entries = result_entries("write_file", &content);
    assert_eq!(entries.len(), 1);
    assert!(entries[0].starts_with("Tool error from write_file: boom\n\nEdit result"));
}

#[test]
fn a_long_user_answer_is_clipped_to_ten_thousand_chars() {
    let answers = json!({ "answers": [{ "otherText": "q".repeat(20_000) }] }).to_string();
    let entry = result_entries("ask_user", &answers).remove(0);
    assert_eq!(entry, format!("User answered: {}...", "q".repeat(10_000)));
}

#[test]
fn a_result_for_an_unknown_call_has_an_empty_tool_label() {
    let out = compact(
        &[
            user("go"),
            result_with_id("nobody", json!({ "errorMessage": "lost" })),
        ],
        Some(0),
    );
    assert!(out.summary_text.contains("Tool error from : lost"));
}

#[test]
fn system_and_blank_messages_follow_the_user_rules() {
    let out = compact(
        &[
            Message::System("system note".into()),
            user("   "),
            user("\n\t"),
            assistant("  "),
            assistant("<think>only thoughts</think>"),
            user("go"),
        ],
        Some(5),
    );
    assert_eq!(out.summary_text, "[USER]\nsystem note");
    assert_eq!(out.stats.user_entry_count, 1);
    assert_eq!(out.messages[1], user("go"));
}

#[test]
fn an_unterminated_think_tag_is_kept_as_text() {
    let out = compact(
        &[user("q"), assistant("start <think>never closed")],
        Some(0),
    );
    assert!(out.summary_text.contains("start <think>never closed"));
    let two = compact(
        &[user("q"), assistant("a<think>x</think>b<think>y</think>c")],
        Some(0),
    );
    assert!(two.summary_text.contains("Progress note:\nabc"));
}

#[test]
fn a_long_assistant_note_keeps_its_head_and_tail() {
    let note = format!("HEAD{}TAIL", "n".repeat(10_000));
    let out = compact(&[user("q"), assistant(&note)], Some(0));
    assert!(out.summary_text.contains("Progress note:\nHEAD"));
    assert!(out.summary_text.contains("[...truncated "));
    assert!(out.summary_text.contains("nTAIL"));
}

// --- previous summaries ---

const HEADER: &str = "This is a summary of the conversation so far. The original messages have been condensed to save context space.";

fn summary_message(body: &str) -> Message {
    user(&format!(
        "<conversation_summary>\n{HEADER}\n\n{body}\n</conversation_summary>\n\nHistorical memory only."
    ))
}

#[test]
fn a_previous_summary_is_split_into_user_and_other_entries() {
    let s = SEPARATOR;
    let body = format!(
        "<historical_memory>\n[USER]\nA{s}User request\nB{s}User message\nC{s}Current unresolved user request\nD{s}ran command: ls</historical_memory>"
    );
    let out = compact(
        &[summary_message(&body), assistant("next"), user("live")],
        Some(2),
    );
    assert_eq!(out.stats.previous_summary_entry_count, 5);
    assert_eq!(out.stats.user_entry_count, 4);
    assert_eq!(
        out.summary_text.split(SEPARATOR).collect::<Vec<_>>(),
        [
            "[USER]\nA",
            "User request\nB",
            "User message\nC",
            "Current unresolved user request\nD",
            "ran command: ls",
            "Progress note:\nnext"
        ]
    );
}

#[test]
fn a_previous_summary_without_memory_tags_still_parses() {
    let bare = user(&format!(
        "<conversation_summary>\n{HEADER}\nran command: ls\n</conversation_summary>\n\n{HEADER}"
    ));
    let out = compact(&[bare, assistant("more")], None);
    assert_eq!(
        out.summary_text,
        format!("ran command: ls{SEPARATOR}Progress note:\nmore")
    );
    let headerless = user(&format!(
        "<conversation_summary>\nran command: pwd\n</conversation_summary>\n\n{HEADER}"
    ));
    let out = compact(&[headerless, assistant("more")], None);
    assert_eq!(out.stats.previous_summary_entry_count, 1);
    assert!(out.summary_text.starts_with("ran command: pwd"));
}

#[test]
fn an_unterminated_summary_tag_yields_no_previous_entries() {
    let open = user(&format!("<conversation_summary>\nran command: ls {HEADER}"));
    let out = compact(&[open, assistant("more")], None);
    assert_eq!(out.stats.previous_summary_entry_count, 0);
    assert_eq!(out.summary_text, "Progress note:\nmore");
}

#[test]
fn the_newest_of_two_previous_summaries_wins() {
    let memory = |what| format!("<historical_memory>\nran command: {what}\n</historical_memory>");
    let out = compact(
        &[
            summary_message(&memory("old")),
            summary_message(&memory("new")),
            assistant("x"),
        ],
        None,
    );
    assert!(out.summary_text.contains("ran command: new"));
    assert!(!out.summary_text.contains("ran command: old"));
}

#[test]
fn a_live_prompt_index_past_the_history_is_ignored() {
    let out = compact(&[user("q"), assistant("a")], Some(9));
    assert!(!out.stats.live_user_prompt_found);
    assert_eq!(out.live_prompt, None);
    assert!(text(&out.messages[1]).contains("Continue the existing assistant turn"));
}

#[test]
fn an_empty_history_compacts_to_an_empty_summary() {
    let out = compact(&[], None);
    assert_eq!(out.summary_text, "");
    assert_eq!(out.stats.assistant_tool_entry_count, 0);
    assert!(!out.stats.newest_entry_forced);
    assert_eq!(out.messages.len(), 2);
}

// --- budgets, tail and model window ---

#[test]
fn the_user_budget_drops_old_user_entries_and_keeps_the_rest() {
    let out = compact::compact_messages(
        &[
            user(&"a".repeat(300)),
            user(&"b".repeat(300)),
            assistant("kept note"),
        ],
        None,
        compact::Budgets {
            assistant_tool: 1_000,
            user: 120,
            verbatim_tail: 0,
            ..Default::default()
        },
    );
    assert_eq!(out.stats.dropped_user_entry_count, 1);
    assert_eq!(out.stats.dropped_assistant_tool_entry_count, 0);
    assert!(out.summary_text.contains(&"b".repeat(300)));
    assert!(!out.summary_text.contains("aaaaaaaaaa"));
    assert!(!out.stats.newest_entry_forced);
}

#[test]
fn a_tail_larger_than_the_history_keeps_every_message() {
    let history = [user("q"), assistant("a1"), assistant("a2")];
    let out = tail(&history, None, 1_000_000);
    assert_eq!(out.stats.verbatim_tail_message_count, 3);
    assert_eq!(out.summary_text, "");
    assert_eq!(&out.messages[1..4], &history[..]);
}

#[test]
fn a_tail_that_starts_on_a_tool_result_moves_past_it() {
    let history = [
        user("build"),
        call_with_id("a", "tree", json!({})),
        result_with_id("a", json!({ "ok": true })),
        assistant("done"),
    ];
    let size = |m: &Message| {
        serde_json::to_string(m)
            .unwrap()
            .chars()
            .count()
            .div_ceil(3)
    };
    let out = tail(&history, None, size(&history[2]) + size(&history[3]));
    assert_eq!(out.stats.verbatim_tail_message_count, 1);
    assert_eq!(out.messages[1], history[3]);
}

#[test]
fn the_model_window_comes_from_the_env_or_the_default() {
    let budget = |value: Option<&str>| {
        compact::model_budget(&|key| {
            assert_eq!(key, compact::CONTEXT_TOKENS_ENV);
            value.map(str::to_string)
        })
    };
    assert_eq!(budget(Some(" 12345 ")).max_context, 12_345);
    for bad in [Some("0"), Some("-5"), Some("many"), Some(""), None] {
        assert_eq!(
            budget(bad).max_context,
            compact::DEFAULT_CONTEXT_TOKENS,
            "{bad:?}"
        );
    }
    let b = budget(None);
    assert_eq!(
        b.assistant_tool_budget,
        compact::DEFAULT_ASSISTANT_TOOL_BUDGET
    );
    assert_eq!(b.user_budget, compact::DEFAULT_USER_BUDGET);
}

/// Owner 2026-11-03: every budget is a share of the window, rounded to whole thousands (min
/// 1000); the shares come from the old fixed values at the 400000 default.
#[test]
fn budgets_are_shares_of_the_window_rounded_to_whole_thousands() {
    let all = |max: usize| {
        let b = compact::Budgets::for_context(max);
        [
            b.assistant_tool,
            b.user,
            b.verbatim_tail,
            b.user_message,
            b.assistant_message,
            b.tool_entry,
            compact::cache_expiry_floor(max),
        ]
    };
    assert_eq!(
        all(256_000),
        [13_000, 32_000, 41_000, 8_000, 1_000, 3_000, 90_000]
    );
    assert_eq!(
        all(400_000),
        [20_000, 50_000, 64_000, 13_000, 1_000, 5_000, 140_000]
    );
    assert_eq!(
        all(100_000),
        [5_000, 13_000, 16_000, 3_000, 1_000, 1_000, 35_000]
    );
    assert_eq!(all(2_000), [1_000; 7], "never under 1000");
    assert_eq!(compact::round_k(1_499.0), 1_000);
    assert_eq!(compact::round_k(1_500.0), 2_000);
    assert_eq!(compact::round_k(0.0), 1_000);
}

#[test]
fn the_model_budget_follows_the_window() {
    let b = compact::model_budget(&|_| Some("256000".into()));
    assert_eq!((b.assistant_tool_budget, b.user_budget), (13_000, 32_000));
}

#[test]
fn maybe_compact_spends_the_window_shares() {
    let history = [user("old ask"), assistant("old answer"), user("new ask")];
    let done = compact::maybe_compact(Request::new(&history, Some(2), 300_000, 256_000))
        .expect("over the window");
    let event = done.event.as_object().unwrap();
    assert_eq!(event["user_budget"], 32_000);
    assert_eq!(event["assistant_tool_budget"], 13_000);
    assert_eq!(event["cache_expiry_min_tokens"], 90_000);
}

#[test]
fn a_small_window_clips_one_long_user_message() {
    let long = format!("START {} END", "q".repeat(20_000));
    let history = [user(&long), assistant("ok"), user("live")];
    let small = compact::compact_messages(
        &history,
        Some(2),
        compact::Budgets {
            verbatim_tail: 0,
            ..compact::Budgets::for_context(100_000)
        },
    );
    assert!(
        small.summary_text.contains("[...truncated"),
        "3000 tokens = 9000 chars"
    );
    let default = compact(&history, Some(2));
    assert!(!default.summary_text.contains("[...truncated"));
}

#[test]
fn context_tokens_add_system_history_and_tool_schemas() {
    let history = [user("hello there")];
    let bare = compact::context_tokens("be brief", &history, &[]);
    assert_eq!(
        bare,
        harness::tools::files::count_tokens("be brief")
            + compact::count_message_tokens(&history)
            + harness::tools::files::count_tokens("[]")
    );
    let tools = [common::llm::ToolDef {
        name: "glob".into(),
        description: Some("find files".into()),
        parameters: json!({ "type": "object" }),
    }];
    let with = compact::context_tokens("be brief", &history, &tools);
    assert!(with > bare + 5, "{with} vs {bare}");
}

#[test]
fn system_messages_count_like_user_messages() {
    assert_eq!(
        compact::count_message_tokens(&[Message::System("some words here".into())]),
        compact::count_message_tokens(&[user("some words here")])
    );
}

#[test]
fn overflow_matches_a_plain_error_text_and_ignores_the_rest() {
    let transport = LlmError::Transport {
        message: "context window exceeded upstream".into(),
        transient: false,
    };
    assert!(compact::is_context_overflow(&transport));
    let body_only = api("Bad Request", Some("Prompt Is Too Long"));
    assert!(compact::is_context_overflow(&body_only));
    assert!(!compact::is_context_overflow(&api(
        "Bad Request",
        Some("quota")
    )));
    let retry = LlmError::Retry {
        reason: common::llm::RetryReason::ErrorNotRetryable,
        errors: vec![api("rate limit", None)],
    };
    assert!(!compact::is_context_overflow(&retry));
}

#[test]
fn maybe_compact_reports_the_cold_cache_alone_without_overflow_key() {
    let history = [assistant("a"), user("q")];
    let done = compact::maybe_compact(Request {
        cache_expiry_min_tokens: None,
        cache_gap_ms: Some(45 * MINUTE),
        ..Request::new(&history, Some(1), 5, 400_000)
    })
    .unwrap();
    assert_eq!(done.trigger, Trigger::CacheExpiry);
    assert!(done.event.get("context_overflow").is_none());
    assert!(done.event.get("cache_expiry_min_tokens").is_none());
    assert_eq!(done.event["message_count"], 2);
}

/// `!compact` (owner 2026-11-23): a forced request compacts far under every trigger and logs
/// trigger `manual`.
#[test]
fn a_forced_request_compacts_below_the_threshold() {
    let mut history = Vec::new();
    for i in 0..40 {
        history.push(user(&format!("ask {i} {}", "word ".repeat(200))));
        history.push(assistant(&format!("answer {i} {}", "done ".repeat(200))));
    }
    let tokens = compact::count_message_tokens(&history);
    assert!(tokens < 400_000 / 10, "far below the window: {tokens}");
    assert!(compact::maybe_compact(Request::new(&history, None, tokens, 400_000)).is_none());
    let done = compact::maybe_compact(Request {
        force: true,
        verbatim_tail_tokens: Some(tokens / 4),
        user_budget: tokens / 4,
        assistant_tool_budget: tokens / 8,
        ..Request::new(&history, None, tokens, 400_000)
    })
    .expect("forced");
    assert_eq!(done.trigger, Trigger::Manual);
    assert_eq!(done.event["trigger_reason"], "manual");
    let after = compact::count_message_tokens(&done.compaction.messages);
    assert!(after < tokens, "{after} < {tokens}");
}

/// The stored session between turns: compacted, the newest quarter kept verbatim, no trailing
/// "continue the turn" message (the next owner prompt follows), the rest of the state kept.
#[test]
fn compact_session_shrinks_a_stored_history_and_keeps_its_state() {
    let mut messages = Vec::new();
    for i in 0..30 {
        messages.push(user(&format!("ask {i} {}", "word ".repeat(300))));
        messages.push(assistant(&format!("answer {i} {}", "done ".repeat(300))));
    }
    let state = harness::session::RunState {
        messages: messages.clone(),
        output: harness::session::Output::Text {
            text: "last".into(),
        },
        system: "sys".into(),
        ended_at: Some(7),
    };
    let done = compact::compact_session(&state, 400_000).expect("something to compact");
    assert!(done.tokens_after < done.tokens_before, "{done:?}");
    assert_eq!(done.messages_before, 60);
    assert_eq!(done.messages_after, done.state.messages.len());
    assert!(text(&done.state.messages[0]).contains("<conversation_summary>"));
    // Smoke S11.222: the oldest owner message (a code word) must survive a manual compaction.
    assert!(
        text(&done.state.messages[0]).contains("ask 0 "),
        "oldest owner ask kept"
    );
    let last = done.state.messages.last().unwrap();
    assert_ne!(text(last), compact::CONTINUATION_TEXT);
    assert_eq!(
        text(last),
        text(messages.last().unwrap()),
        "newest kept verbatim"
    );
    assert_eq!(
        (done.state.system.as_str(), done.state.ended_at),
        ("sys", Some(7))
    );
    assert_eq!(done.event["trigger_reason"], "manual");
    let empty = harness::session::RunState {
        messages: vec![],
        ..state
    };
    assert!(compact::compact_session(&empty, 400_000).is_none());
}

fn issue(dir: &std::path::Path, n: usize) {
    harness::brief::issue_evidence(
        dir,
        &format!("cargo test case{n}"),
        "/wt",
        Some(0),
        5,
        &format!("noise\ntest result: ok. {n} passed\n\n"),
    );
}

#[test]
fn the_summary_lists_issued_evidence_ids() {
    let tmp = tempfile::tempdir().unwrap();
    issue(tmp.path(), 1);
    let history = [
        user("ask"),
        call(
            "run_terminal_command",
            json!({"command": "cargo test case1"}),
        ),
        result(json!({"exitCode": 0, "evidenceId": "E1"})),
        assistant("done"),
        user("live"),
    ];
    let mut c = compact(&history, Some(4));
    assert!(
        c.summary_text
            .contains("ran command (E1): cargo test case1"),
        "{}",
        c.summary_text
    );
    compact::append_evidence_block(&mut c.messages, tmp.path());
    let t = text(&c.messages[0]);
    assert!(
        t.contains("Evidence ids issued so far (cite exactly these):\nE1 exit 0 `cargo test case1` — test result: ok. 1 passed"),
        "{t}"
    );
    // No evidence file: the summary is untouched.
    let mut plain = compact(&history, Some(4));
    let before = text(&plain.messages[0]).to_string();
    compact::append_evidence_block(&mut plain.messages, &tmp.path().join("none"));
    assert_eq!(text(&plain.messages[0]), before);
}

#[test]
fn the_evidence_block_caps_at_40_rows() {
    let tmp = tempfile::tempdir().unwrap();
    for n in 1..=45 {
        issue(tmp.path(), n);
    }
    let block = compact::evidence_block(tmp.path()).unwrap();
    assert!(block.contains("(5 earlier ids omitted)"), "{block}");
    assert!(
        !block.contains("\nE5 exit") && block.contains("\nE6 exit") && block.contains("\nE45 exit"),
        "{block}"
    );
    assert_eq!(block.lines().count(), 42);
}
