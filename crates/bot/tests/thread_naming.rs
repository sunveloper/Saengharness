//! Thread naming: `[title][Display][sessionId]` names,
//! the pin-back after a turn and the label sync on a backend switch.

use crate::fake;

use bot::thread_naming::{
    After, MAX_LEN, Parsed, format_thread_name, parse_thread_name, sync, sync_thread_name,
};
use fake::{Fake, SECRET, http, out};
use twilight_model::id::Id;

const OLD: &str = "11111111-1111-1111-1111-111111111111";
const NEW: &str = "22222222-2222-2222-2222-222222222222";
const THREAD: u64 = 42;

fn after(backend: &str) -> After<'_> {
    After {
        backend,
        model: None,
        stored_session: None,
        invalidated: false,
        repo: None,
    }
}

fn parsed(backend: Option<&'static str>, session: Option<&str>, title: &str) -> Parsed {
    Parsed {
        backend,
        session: session.map(str::to_owned),
        title: title.to_owned(),
    }
}

/// The backend finished the turn on the NEW session.
fn turn_on_new(invalidated: bool) -> (String, bot::thread_naming::Synced) {
    let name = format_thread_name("claude", "work", Some(OLD), None);
    let after = After {
        stored_session: Some(NEW),
        invalidated,
        ..after("claude")
    };
    let synced = sync(&name, &after);
    (name, synced)
}

#[test]
fn ordinary_turn_pins_back_to_name_id() {
    let (_, synced) = turn_on_new(false);
    assert_eq!(synced.pin.as_deref(), Some(OLD));
    assert_eq!(synced.rename, None);
}

#[test]
fn invalidated_channel_renames_to_new_id() {
    let (_, synced) = turn_on_new(true);
    assert_eq!(synced.pin, None);
    assert_eq!(
        synced.rename,
        Some(format_thread_name("claude", "work", Some(NEW), None))
    );
}

#[test]
fn switch_to_backend_without_session_id_renames_label() {
    let name = format_thread_name("claude", "work", Some(OLD), None);
    let synced = sync(&name, &after("agy"));
    assert_eq!(synced.rename.as_deref(), Some("[work][Gemini]"));
}

#[test]
fn switch_to_harness_renames_label() {
    let name = format_thread_name("claude", "work", Some(OLD), None);
    let synced = sync(&name, &after("anvil"));
    assert_eq!(synced.rename.as_deref(), Some("[work][Anvil]"));
}

#[test]
fn switch_to_backend_with_session_id_keeps_box() {
    let name = format_thread_name("agy", "work", Some(OLD), None);
    let after = After {
        stored_session: Some(NEW),
        ..after("claude")
    };
    assert_eq!(
        sync(&name, &after).rename,
        Some(format_thread_name("claude", "work", Some(NEW), None))
    );
}

#[test]
fn same_backend_without_session_id_never_edits() {
    assert_eq!(sync("[work][Gemini]", &after("agy")).rename, None);
}

#[test]
fn format_puts_repo_first_without_spaces() {
    assert_eq!(
        format_thread_name("claude", "OtherBot", Some(OLD), None),
        format!("[OtherBot][Claude][{OLD}]")
    );
    assert_eq!(
        format_thread_name("claude", "OtherBot", None, None),
        "[OtherBot][Claude]"
    );
    assert_eq!(
        format_thread_name("agy", "OtherBot", Some(OLD), None),
        "[OtherBot][Gemini]"
    );
}

#[test]
fn long_repo_is_shortened_session_id_kept() {
    let name = format_thread_name("claude", &"x".repeat(120), Some(OLD), None);
    assert!(name.encode_utf16().count() <= MAX_LEN, "{name}");
    assert!(name.ends_with(&format!("…][Claude][{OLD}]")), "{name}");
    let title = &name[1..name.find(']').unwrap()];
    assert_eq!(
        parse_thread_name(&name),
        parsed(Some("claude"), Some(OLD), title)
    );
}

#[test]
fn brackets_in_repo_cannot_break_the_parse() {
    let name = format_thread_name("claude", "a]b[c", Some(OLD), None);
    assert_eq!(
        parse_thread_name(&name),
        parsed(Some("claude"), Some(OLD), "a)b(c")
    );
}

#[test]
fn parse_new_and_legacy_names() {
    assert_eq!(
        parse_thread_name(&format!("[OtherBot][Claude][{OLD}]")),
        parsed(Some("claude"), Some(OLD), "OtherBot")
    );
    assert_eq!(
        parse_thread_name("[OtherBot][Claude]"),
        parsed(Some("claude"), None, "OtherBot")
    );
    assert_eq!(
        parse_thread_name(&format!("[Claude][{OLD}] work")),
        parsed(Some("claude"), Some(OLD), "work")
    );
    assert_eq!(
        parse_thread_name("[Gemini] work"),
        parsed(Some("agy"), None, "work")
    );
    assert_eq!(
        parse_thread_name("plain title"),
        parsed(None, None, "plain title")
    );
}

#[test]
fn sync_swaps_prompt_title_for_repo_folder() {
    let name = format_thread_name("claude", "fix the login bug", Some(OLD), None);
    let after = After {
        stored_session: Some(OLD),
        repo: Some(r"C:\1\_Work\OtherBot\"),
        ..after("claude")
    };
    assert_eq!(
        sync(&name, &after).rename,
        Some(format!("[OtherBot][Claude][{OLD}]"))
    );
}

#[test]
fn harness_model_box_follows_the_job_model() {
    let after = After {
        model: Some("DeepSeek-V4-Pro-0813"),
        ..after("anvil")
    };
    assert_eq!(
        sync("[work][Anvil][DeepSeek-V4.1-Flash]", &after).rename,
        Some("[work][Anvil][DeepSeek-V4-Pro-0813]".to_owned())
    );
}

#[test]
fn model_box_is_not_a_session_id() {
    assert_eq!(
        parse_thread_name("[work][Anvil][GLM-5.3]"),
        parsed(Some("anvil"), None, "work")
    );
}

#[test]
fn model_box_only_for_harness() {
    assert_eq!(
        format_thread_name("claude", "work", None, Some("x")),
        "[work][Claude]"
    );
}

#[test]
fn sync_migrates_legacy_name() {
    let after = After {
        stored_session: Some(OLD),
        ..after("claude")
    };
    assert_eq!(
        sync(&format!("[Claude][{OLD}] work"), &after).rename,
        Some(format!("[work][Claude][{OLD}]"))
    );
}

// ── Saengharness-only: the context suffix, the UTF-16 cap, the rename through `out` ──

#[test]
fn context_suffix_still_parses() {
    assert_eq!(
        parse_thread_name("[work][Anvil (80K)]"),
        parsed(Some("anvil"), None, "work")
    );
}

#[test]
fn unknown_label_keeps_the_raw_name() {
    assert_eq!(
        parse_thread_name(" [foo][bar] baz "),
        parsed(None, None, "[foo][bar] baz")
    );
}

#[test]
fn cap_counts_utf16_units() {
    // 30 emoji are 30 chars but 60 UTF-16 units: fits by chars, not for Discord.
    for count in [30, 120] {
        let name = format_thread_name("claude", &"😀".repeat(count), Some(OLD), None);
        assert!(name.encode_utf16().count() <= MAX_LEN, "{name}");
        assert!(name.ends_with(&format!("…][Claude][{OLD}]")), "{name}");
    }
}

#[tokio::test]
async fn sync_renames_through_out() {
    let fake = Fake::new();
    let name = format_thread_name("claude", "work", Some(OLD), None);
    let pin = sync_thread_name(&out(&fake), Id::new(THREAD), &name, &after("agy")).await;
    assert_eq!(pin, None);
    assert_eq!(
        fake.lock().renames,
        vec![(THREAD, "[work][Gemini]".to_owned())]
    );
}

#[tokio::test]
async fn pin_back_needs_no_rename() {
    let fake = Fake::new();
    let name = format_thread_name("claude", "work", Some(OLD), None);
    let after = After {
        stored_session: Some(NEW),
        ..after("claude")
    };
    let pin = sync_thread_name(&out(&fake), Id::new(THREAD), &name, &after).await;
    assert_eq!(pin.as_deref(), Some(OLD));
    assert!(fake.lock().renames.is_empty());
}

#[tokio::test]
async fn failed_rename_is_swallowed() {
    let fake = Fake::new();
    fake.lock().rename_fail = Some(http(403));
    let pin = sync_thread_name(
        &out(&fake),
        Id::new(THREAD),
        "[work][Gemini]",
        &after("claude"),
    )
    .await;
    assert_eq!(pin, None);
    assert!(fake.lock().renames.is_empty());
}

#[tokio::test]
async fn rename_is_redacted() {
    let fake = Fake::new();
    let repo = format!("C:/src/{SECRET}");
    let after = After {
        repo: Some(&repo),
        ..after("agy")
    };
    sync_thread_name(&out(&fake), Id::new(THREAD), "[work][Gemini]", &after).await;
    let renames = fake.lock().renames.clone();
    assert_eq!(renames.len(), 1);
    assert!(!renames[0].1.contains(SECRET), "{renames:?}");
}
