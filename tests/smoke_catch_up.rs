//! Live smoke S11.111 (docs/smoke-checks.md, docs/lifecycle.md#catch-up): owner 2026-11-02, gate
//! B. The gateway catch-up's REST read on the real Discord test channel: a mark is taken, two
//! messages are posted after it (standing in for ones sent while the gateway was down), and
//! `Out::messages_after` (real `Twilight`, the call `Bot::run_catch_up` makes) returns exactly
//! those two, newer than the mark, in id order after the sort; a message before the mark is not
//! returned. All deleted. Unverified: a real gateway drop (the shard cannot be cut on demand).
//! Run: `cargo test --test all smoke_catch_up:: -- --ignored --nocapture`.

use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use bot::lifecycle::{CHANNEL_KEY, TOKEN_KEY};
use bot::out::{Message, MessageRef, Out, Twilight};
use common::config;
use common::redact::SharedRedactor;
use twilight_model::id::Id;

#[test]
#[ignore = "live: Discord test channel; run with --ignored"]
fn messages_after_the_mark_are_read_back_for_the_catch_up() {
    let started = Instant::now();
    let dev = config::load(
        &Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(".dev")
            .join("config.toml"),
        |_| None,
    )
    .expect(".dev/config.toml: the owner copies it");
    let token = dev.str(TOKEN_KEY);
    let channel = dev.str(CHANNEL_KEY);
    assert!(
        channel.trim() != std::env::var(CHANNEL_KEY.name).unwrap_or_default().trim(),
        "{CHANNEL_KEY} in .dev is the hosting bot's channel; set the test channel"
    );
    let channel = Id::new(channel.trim().parse().expect("test channel id"));
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let out = Out::new(Arc::new(Twilight::new(token)), SharedRedactor::default());
        let say = |text: &str| Message {
            content: text.to_owned(),
            ..Message::default()
        };
        let before = out
            .send(channel, &say("S11.111 before"))
            .await
            .expect("send");
        let first = out
            .send(channel, &say("S11.111 missed 1"))
            .await
            .expect("send");
        let second = out
            .send(channel, &say("S11.111 missed 2"))
            .await
            .expect("send");
        let mut found = out
            .messages_after(channel, before, bot::catch_up::PAGE)
            .await
            .expect("messages after");
        found.sort_by_key(|m| m.id);
        let ids: Vec<_> = found.iter().map(|m| m.id).collect();
        let texts: Vec<_> = found.iter().map(|m| m.content.clone()).collect();
        for id in [before, first, second] {
            out.delete(MessageRef {
                channel,
                message: id,
            })
            .await
            .expect("delete");
        }
        println!("read back {texts:?}");
        assert_eq!(ids, vec![first, second]);
        assert_eq!(texts, ["S11.111 missed 1", "S11.111 missed 2"]);
    });
    println!("S11.111 ok in {:.1} s", started.elapsed().as_secs_f64());
}
