//! Retired backends and commands answer with a note instead of running: the old key, what is
//! left, how to pick again.

use bot::dispatch::BACKENDS;
use bot::retired::{KEYS, reply, research};

const LEFT: &str = "anvil (Recommend) / claude / agy / grok / codex";

/// Only the five live backends are offered (Gemini and Grok over ACP, ChatGPT over
/// `codex app-server`, all since 2026-12-05).
#[test]
fn only_the_five_live_backends_remain() {
    assert_eq!(BACKENDS, ["anvil", "claude", "agy", "grok", "codex"]);
    for key in KEYS {
        assert!(!BACKENDS.contains(&key), "{key}");
    }
    assert!(!KEYS.contains(&"agy"));
    assert!(!KEYS.contains(&"grok"));
    assert!(!KEYS.contains(&"codex"));
    assert_eq!(reply("codex"), None, "codex is live again");
}

/// A retired backend answers with ❌, its name and "ถอดออก".
#[test]
fn generic_retired_backends_name_themselves_and_what_is_left() {
    for key in ["copilot", "cursor", "opencode", "openai"] {
        assert_eq!(
            reply(key),
            Some(format!(
                "❌ `!{key}` — backend `{key}` ถูกถอดออกจาก Saengharness แล้ว — เหลือ {LEFT}; พิมพ์ `!backend <ชื่อ>` เลือกใหม่"
            ))
        );
    }
}

/// The retired note lists every live backend.
#[test]
fn every_live_backend_is_in_the_retired_note() {
    let text = reply("copilot").expect("copilot");
    for backend in BACKENDS {
        assert!(text.contains(backend), "{backend}");
    }
}

/// Gate sec4 A: `!research` is dropped, its skill drafts come from `!learn`.
#[test]
fn research_points_at_learn() {
    assert_eq!(
        research(),
        "❌ `!research` ถูกถอดออกจาก Saengharness แล้ว — ใช้ `!learn <topic>` แทน"
    );
}

#[test]
fn live_or_unknown_keys_have_no_reply() {
    for key in BACKENDS.into_iter().chain(["harnessnew", "help", ""]) {
        assert_eq!(reply(key), None, "{key}");
    }
}
