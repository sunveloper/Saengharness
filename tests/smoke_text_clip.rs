//! Live smoke S11.244 (ROADMAP §5.8; docs/architecture.md#shared-helpers): `common::text`.
//! Posts `bot::job_hold::excerpt` (the hold card's quote, now `common::text::clip_with`) of a
//! 300-char Thai + emoji prompt to the .dev test channel, fetches it, checks Discord stored the
//! exact 200 chars + `…` (no split char), deletes it. A second test stores a 4008-char Thai +
//! emoji prompt through `memory::store::insert_user_prompt` (capped by `store::cap_chars`, now
//! `common::text::clip_chars`) into a real on-disk memory DB, reopens it and reads back exactly
//! `PROMPT_MAX_CHARS` whole chars.
//! Run: `cargo test --test all smoke_text_clip:: -- --ignored --nocapture`.

use std::sync::Arc;
use std::time::Instant;

use bot::out::{Message, MessageRef, Out, Twilight};
use common::redact::SharedRedactor;

#[test]
#[ignore = "live: Discord test channel; run with --ignored"]
fn a_clipped_thai_quote_reads_back_from_discord_intact() {
    use crate::smoke_harness_providers::{dev_settings, test_channel};
    let started = Instant::now();
    let dev = dev_settings();
    let (token, channel) = test_channel(&dev);
    let prompt = "สวัสดี😀 ".repeat(38); // 8 chars a time, 304 chars, emoji = 2 UTF-16 units
    let quote = bot::job_hold::excerpt(&prompt);
    assert_eq!(quote.chars().count(), 201, "{quote}");
    assert!(quote.ends_with('…'));
    assert_eq!(
        common::text::clip_chars(&quote, 200),
        common::text::clip_chars(prompt.trim_end(), 200)
    );
    let content = format!("S11.244 smoke: shared text clip\n{quote}");
    let card = Message {
        content: content.clone(),
        ..Message::default()
    };
    let rt = tokio::runtime::Runtime::new().unwrap();
    let back = rt.block_on(async {
        let out = Out::new(
            Arc::new(Twilight::new(token.clone())),
            SharedRedactor::default(),
        );
        let sent = out.send(channel, &card).await.expect("posted");
        let m = twilight_http::Client::new(token)
            .message(channel, sent)
            .await
            .expect("fetch")
            .model()
            .await
            .expect("decode");
        out.delete(MessageRef {
            channel,
            message: sent,
        })
        .await
        .expect("delete");
        m.content
    });
    println!(
        "read back {} chars in {:?}",
        back.chars().count(),
        started.elapsed()
    );
    assert_eq!(back, content);
}

#[test]
#[ignore = "live: real SQLite file in a temp dir; run with --ignored"]
fn a_thai_prompt_stored_in_memory_reads_back_capped_by_chars() {
    use memory::store::{NewUserPrompt, PROMPT_MAX_CHARS, insert_user_prompt};
    let started = Instant::now();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let prompt = "สวัสดี😀x".repeat(501); // 8 chars a time, 4008 chars, the cut lands after an emoji
    {
        let mut conn = common::store::open(&path, &[memory::MIGRATIONS]).unwrap();
        insert_user_prompt(
            &mut conn,
            &NewUserPrompt {
                content_session_id: "c-smoke-clip".into(),
                memory_session_id: "s-smoke-clip".into(),
                project: "smoke-text-clip".into(),
                prompt_number: 1,
                prompt_text: prompt.clone(),
                created_at_epoch: Some(1_791_460_800_000),
            },
        )
        .unwrap();
    }
    let conn = common::store::open(&path, &[memory::MIGRATIONS]).unwrap();
    let back: String = conn
        .query_row("SELECT prompt_text FROM user_prompts", [], |r| r.get(0))
        .unwrap();
    println!(
        "memory read back {} chars in {:?}",
        back.chars().count(),
        started.elapsed()
    );
    assert_eq!(back.chars().count(), PROMPT_MAX_CHARS);
    assert_eq!(back, common::text::clip_chars(&prompt, PROMPT_MAX_CHARS));
    assert!(back.ends_with("สวัสดี😀x"));
}
