//! Retired backends and commands answer with a note instead of running: the old key, what is
//! left, how to pick again.

use bot::dispatch::BACKENDS;
use bot::retired::{KEYS, reply, research};

const LEFT: &str = "anvil (Recommend) / claude";

/// Only the two live backends are offered.
#[test]
fn only_the_two_live_backends_remain() {
    assert_eq!(BACKENDS, ["anvil", "claude"]);
    for key in KEYS {
        assert!(!BACKENDS.contains(&key), "{key}");
    }
    // Gemini (`agy`) retired 2026-12-02: not live, not in the retired-key table either.
    assert!(!BACKENDS.contains(&"agy"));
    assert!(!KEYS.contains(&"agy"));
}

/// A retired backend answers with ❌, its name and "ถอดออก".
#[test]
fn generic_retired_backends_name_themselves_and_what_is_left() {
    for key in ["copilot", "codex", "cursor", "grok", "opencode", "openai"] {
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
    let text = reply("codex").expect("codex");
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
