//! Live smoke S11.222 (docs/smoke-checks.md, docs/dispatch.md `!compact`): `!compact`'s job half
//! for real — `Backends::compact_session` spawns this build's `saengharness harness compact` on a
//! seeded 60-message Anvil session (real spawn, no model call), the session file shrinks, the
//! stored size is cleared, and the next real DeepSeek turn resumes the compacted history: it
//! still names the code word the first (now summarized) owner message carried. Both replies are
//! posted to the Discord test channel, read back and deleted.
//! Unverified: `!compact` typed in a real client (the dispatch half is unit-tested in
//! `crates/bot/tests/commands.rs`). Needs `[provider_zai]` in `.dev/config.toml` (`dev_keys::live_env` / `pin_live`) and
//! `.dev/config.toml` with `DISCORD_BOT_TOKEN` + the test channel.
//! Run: `cargo test --test all smoke_compact:: -- --ignored --nocapture`.

use bot::claude::rollover::{HARNESS_STATE_FILE, RolloverState, load_state, save_state};
use common::llm::Message;
use harness::session::{self, Output, RunState};

use crate::smoke_harness_rollover::{CID, post_to_discord, rig_with};

const WORD: &str = "MAGNOLIA-77";

#[test]
#[ignore = "live: real harness compact + a real z.ai GLM turn + Discord test channel; run with --ignored"]
fn compact_shrinks_the_session_and_the_next_turn_resumes_it() {
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let r = rig_with(&[], &[]);
    let dir = r.sessions.prepare(CID).unwrap();
    let file = dir.join("main.json");
    let mut messages = vec![
        Message::User(format!(
            "Remember this code word for later: {WORD}. Reply with OK only."
        )),
        Message::Assistant {
            text: "OK".into(),
            reasoning: String::new(),
            tool_calls: vec![],
        },
    ];
    for i in 0..29 {
        messages.push(Message::User(format!(
            "Filler question {i}: {}",
            "lorem ipsum ".repeat(150)
        )));
        messages.push(Message::Assistant {
            text: format!("Filler answer {i}: {}", "dolor sit amet ".repeat(150)),
            reasoning: String::new(),
            tool_calls: vec![],
        });
    }
    let seeded = RunState {
        messages,
        output: Output::Text { text: "OK".into() },
        system: String::new(),
        ended_at: None,
    };
    session::save(&file, &seeded).unwrap();
    let state_path = dir.join(HARNESS_STATE_FILE);
    save_state(
        &state_path,
        &RolloverState {
            prefix_tokens: Some(30_000),
            ..Default::default()
        },
    )
    .unwrap();
    let size_before = std::fs::metadata(&file).unwrap().len();

    let reply = r.backends.compact_session(CID);
    println!("--- compact: {reply}");
    assert!(reply.starts_with("🗜️ Compacted"), "{reply}");
    let after = session::load(&file).unwrap().expect("session kept");
    let size_after = std::fs::metadata(&file).unwrap().len();
    println!(
        "messages {} -> {}, bytes {size_before} -> {size_after}",
        seeded.messages.len(),
        after.messages.len()
    );
    assert!(after.messages.len() < seeded.messages.len());
    assert!(size_after < size_before);
    assert_eq!(load_state(&state_path).prefix_tokens, None, "size cleared");
    post_to_discord(&r.dev, &reply);

    let recall = r.turn(
        "smoke-s11-220",
        "What code word did I tell you earlier in this conversation? Reply with the code word \
         only, or exactly UNKNOWN if you were never told one. Do not use tools.",
    );
    assert!(
        recall.contains(WORD),
        "the compacted history lost the word: {recall}"
    );
    post_to_discord(&r.dev, &recall);
}
