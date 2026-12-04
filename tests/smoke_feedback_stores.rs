//! Live smoke S11.234 (docs/smoke-checks.md, ROADMAP §5.4): the shared feedback-store logic on a
//! real model reply. One real DeepSeek turn (`saengharness harness run --json`) answers verbatim with
//! prose, a quoted `` `<llm_feedback>` `` mention, a `<suggest_followups>` block and an
//! `<llm_feedback>` block. Both parsers, now on one `tag_block` scanner, read that reply: the
//! chips (`claude::stream::strip_and_extract_followups`) and the feedback items (`llm_feedback::
//! turn` into a real bot.db), each leaving the other's block alone; `!feedback list` renders the
//! stored row (the ask itself quotes none since owner 2026-11-27); learning reads the experience row's `verified` (a
//! verify-gate red, then the owner's 👍 through `feedback::set_feedback`). The fully stripped reply
//! is posted to the Discord test channel, read back (no tag text) and deleted.
//! Needs `[provider_zai]` in `.dev/config.toml` (`dev_keys::live_env` / `pin_live`), `DISCORD_BOT_TOKEN` and the test channel
//! in `.dev/config.toml`. Run: `cargo test --test all smoke_feedback_stores:: -- --ignored --nocapture`.

use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use bot::feedback::{Feedback, set_feedback};
use bot::lifecycle::{CHANNEL_KEY, TOKEN_KEY};
use bot::llm_feedback;
use bot::out::{Message, MessageRef, Out, Twilight};
use common::config;
use common::redact::SharedRedactor;
use memory::experience::{Limits, Turn, load_experience, record_experience};
use twilight_model::id::Id;

const REPLY: &str = "Done S11.234: use `<llm_feedback>` only at the end.\n<suggest_followups>{\"followups\":[{\"prompt\":\"Run the parser tests\",\"label\":\"Tests\"}]}</suggest_followups>\n<llm_feedback>{\"items\":[{\"kind\":\"tool\",\"text\":\"S11.234 the terminal hides exit codes\"}]}</llm_feedback>";

#[test]
#[ignore = "live: z.ai GLM API + real Discord test channel"]
fn one_real_reply_feeds_both_tag_parsers_the_notes_renderer_and_the_verdict() {
    let dev = config::load(
        &Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(".dev")
            .join("config.toml"),
        |_| None,
    )
    .expect(".dev/config.toml: the owner copies it");
    let token = dev.str(TOKEN_KEY);
    assert!(!token.is_empty(), "{TOKEN_KEY} missing in .dev/config.toml");
    let channel = dev.str(CHANNEL_KEY);
    assert!(
        channel.trim() != std::env::var(CHANNEL_KEY.name).unwrap_or_default().trim(),
        "{CHANNEL_KEY} in .dev is the hosting bot's channel; set the test channel"
    );
    let channel = Id::new(channel.trim().parse().expect("test channel id"));

    let started = Instant::now();
    let tmp = tempfile::tempdir().unwrap();
    let prompt = format!(
        "Call no tool. Reply with exactly the text between the two lines of dashes, byte for byte, nothing before or after it.\n-----\n{REPLY}\n-----\n"
    );
    let (reply, _) = crate::smoke_followups::harness_turn(&prompt, tmp.path(), true);

    // (b) the chips' scanner reads its block and leaves the feedback block (and the mention).
    let (shown, chips) = bot::claude::stream::strip_and_extract_followups(&reply);
    assert_eq!(chips.len(), 1, "{reply}");
    assert_eq!(chips[0].prompt, "Run the parser tests");
    assert!(!shown.contains("followups"), "{shown}");
    assert!(
        shown.contains("<llm_feedback>{"),
        "the chips leave the feedback block: {shown}"
    );
    // (b) the feedback scanner on the same reply: the quoted mention stays text.
    let (visible, items) = llm_feedback::strip_and_extract(&shown);
    assert_eq!(items.len(), 1, "{shown}");
    assert_eq!(items[0].text, "S11.234 the terminal hides exit codes");
    assert!(visible.contains("`<llm_feedback>`"), "{visible}");
    assert!(!visible.contains("\"items\""), "{visible}");

    // The jobs seam stores it in a real bot.db; (c) `!feedback list` renders it.
    let db = || {
        common::store::open(
            &tmp.path().join("bot.db"),
            &[memory::MIGRATIONS, bot::MIGRATIONS],
        )
        .unwrap()
    };
    let cards = bot::cards::Cards::new(db());
    let meta = llm_feedback::Meta {
        job: "s11233".into(),
        channel: channel.get(),
        repo: "git:smoke/s11-233".into(),
        backend: "anvil".into(),
        model: "deepseek".into(),
        role: String::new(),
    };
    let line = llm_feedback::turn(
        &cards,
        &meta,
        bot::dispatch::TurnKind::FeedbackAsk,
        &shown,
        false,
    )
    .expect("a feedback turn");
    assert_eq!(line, llm_feedback::confirmation(1, 1));
    let list = llm_feedback::list_text(&cards, &meta.repo);
    assert!(
        list.contains("• `tool` S11.234 the terminal hides exit codes"),
        "{list}"
    );

    // (a) learning reads the row's `verified`: the gate's red, then the owner's 👍 over it.
    let mut conn = db();
    let turn = Turn {
        job_id: "s11233".into(),
        channel: channel.get() as i64,
        backend: "anvil".into(),
        prompt: "fix the smoke parser".into(),
        result: visible.clone(),
        status: "done".into(),
        verified: Some(false),
        ..Turn::default()
    };
    record_experience(&mut conn, &turn, 1.0, &Limits::default()).unwrap();
    let row = |c: &rusqlite::Connection| load_experience(c).unwrap().remove(0);
    assert!(
        bot::learning::is_failure(&row(&conn)),
        "the gate's red counts"
    );
    assert!(set_feedback(&mut conn, "s11233", Some(Feedback::Up), 2.0));
    assert!(
        bot::learning::is_success(&row(&conn)),
        "the owner's 👍 wins"
    );

    // The stripped reply goes to the real test channel and reads back without tag text.
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _inside = rt.enter();
    let out = Out::new(
        Arc::new(Twilight::new(token.clone())),
        SharedRedactor::default(),
    );
    let posted = rt.block_on(async {
        let message = out
            .send(
                channel,
                &Message {
                    content: format!("smoke S11.234: {visible}\n{line}"),
                    ..Message::default()
                },
            )
            .await
            .expect("post reply");
        let back = twilight_http::Client::new(token)
            .message(channel, message)
            .await
            .expect("fetch reply")
            .model()
            .await
            .expect("decode reply");
        out.delete(MessageRef { channel, message })
            .await
            .expect("delete reply");
        back.content
    });
    println!(
        "--- S11.234 {:.1}s; posted {posted:?}; list {list:?}",
        started.elapsed().as_secs_f64()
    );
    assert!(posted.contains("Done S11.234"), "{posted}");
    assert!(
        !posted.contains("followups") && !posted.contains("\"items\""),
        "{posted}"
    );
}
