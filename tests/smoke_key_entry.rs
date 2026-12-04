//! Live smoke S10.10 (M10.5): `!key llamacpp` posts the key card to the real Discord test
//! channel (read back: buttons, no key text); two 🔗 links open the real LAN listener on
//! `0.0.0.0:8767`, reached at the posted LAN address; the form GET answers, a POSTed fake key
//! passes the real llama.cpp `/v1/models` probe and lands in the temp `config.toml` (nothing
//! else changed), the used token then 404s, and the listener closes after the last token.
//! Every posted message is deleted at the end.
//! Unverified: a real client click on the buttons and a real Discord modal (unit-tested in
//! `crates/bot/tests/key_entry.rs`). Needs `LLAMACPP_BASE_URL` (env or `.dev/config.toml`) and a
//! running llama.cpp server; refuses env `DISCORD_CHANNEL_ID` (the hosting bot's).
//! Run: `cargo test --test all smoke_key_entry:: -- --ignored --nocapture`.

use std::fs;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};

use bot::dispatch::Incoming;
use bot::key_entry::KeyEntry;
use bot::out::edit_queue::{EditQueue, Timing};
use bot::out::{MessageRef, Out, Twilight};
use common::config::keys;
use common::redact::SharedRedactor;
use twilight_model::channel::message::Component;
use twilight_model::id::Id;

const OWNER: u64 = 1;

fn custom_ids(components: &[Component]) -> Vec<String> {
    let mut ids = Vec::new();
    for component in components {
        match component {
            Component::ActionRow(row) => ids.extend(custom_ids(&row.components)),
            Component::Button(button) => ids.extend(button.custom_id.clone()),
            _ => {}
        }
    }
    ids
}

#[test]
#[ignore = "live: Discord test channel + port 8767 + llama.cpp; run with --ignored"]
fn the_key_card_posts_and_the_lan_link_saves_a_probed_key() {
    use crate::smoke_harness_providers::{dev_settings, test_channel};

    let dev = dev_settings();
    let (token, channel) = test_channel(&dev);
    let llama = std::env::var(keys::LLAMACPP_BASE_URL.name)
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| dev.str(keys::LLAMACPP_BASE_URL));
    assert!(!llama.is_empty(), "LLAMACPP_BASE_URL not set (env or .dev)");
    let base = llama.trim_end_matches('/');
    let base = if base.ends_with("/v1") {
        base.to_owned()
    } else {
        format!("{base}/v1")
    };

    let tmp = tempfile::tempdir().unwrap();
    let cfg = tmp.path().join("config.toml");
    let before = format!(
        "# smoke S10.10\n[provider_llamacpp]\nbase_url = \"{base}\"\napi_key = \"\"\n\n[profile_local]\nprovider = \"llamacpp\"\nmodel = \"m\"\n"
    );
    fs::write(&cfg, &before).unwrap();

    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let out = Out::new(
            Arc::new(Twilight::new(token.clone())),
            SharedRedactor::default(),
        );
        let queue = EditQueue::new(out.clone(), Timing::default());
        let bind = SocketAddr::from((Ipv4Addr::UNSPECIFIED, 8767));
        let keys = KeyEntry::new(queue, cfg.clone(), Some(Id::new(OWNER)), bind);
        let client = twilight_http::Client::new(token);
        let recent = || async {
            client
                .channel_messages(channel)
                .limit(10)
                .await
                .expect("read channel")
                .models()
                .await
                .expect("decode messages")
        };

        let message = Incoming {
            id: Id::new(900),
            channel,
            parent: None,
            author: Id::new(OWNER),
            own: false,
            content: "!key llamacpp".to_owned(),
            material: false,
            title: None,
        };
        assert!(keys.command(&message).await);
        keys.post_link("llamacpp", channel).await;
        keys.post_link("llamacpp", channel).await;
        assert!(keys.is_listening());

        // Newest first: link 2, link 1, card.
        let mut posted = Vec::new();
        for _ in 0..20 {
            posted = recent().await;
            if posted.len() >= 3 && posted[2].content.starts_with("🔑 provider `llamacpp`") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        let card = &posted[2];
        assert!(card.content.contains("key: ยังไม่ตั้ง"), "{}", card.content);
        assert_eq!(
            custom_ids(&card.components),
            [
                "saengharness:key:modal:llamacpp",
                "saengharness:key:link:llamacpp"
            ]
        );
        println!("card read back: {:?}", card.content.lines().next());
        let url = |text: &str| -> String {
            let start = text.find("http://").expect("no link");
            text[start..].split_whitespace().next().unwrap().to_owned()
        };
        let (first, second) = (url(&posted[1].content), url(&posted[0].content));
        assert!(first.contains(":8767/key/"), "{first}");
        println!(
            "LAN link read back: {}",
            &first[..first.find("/key/").unwrap()]
        );
        let mut ids: Vec<_> = posted[..3].iter().map(|m| m.id).collect();

        let http = reqwest::Client::new();
        let get = http.get(&first).send().await.expect("GET over LAN");
        assert_eq!(get.status(), 200);
        assert!(get.text().await.unwrap().contains("<form"));
        let post = |url: String, body: &'static str| {
            http.post(url)
                .header("content-type", "application/x-www-form-urlencoded")
                .body(body)
                .send()
        };
        let saved = post(first.clone(), "key=smoke-fake-key").await.unwrap();
        let page = saved.text().await.unwrap();
        assert!(page.contains("✅"), "{page}");
        assert_eq!(
            fs::read_to_string(&cfg).unwrap(),
            before.replace("api_key = \"\"", "api_key = \"smoke-fake-key\"")
        );
        let line = common::redact::global().redact("key=smoke-fake-key");
        assert!(!line.contains("smoke-fake-key"), "{line}");
        println!("saved key redacted: {line}");
        assert_eq!(http.get(&first).send().await.unwrap().status(), 404);
        println!("used token: 404");
        assert!(keys.is_listening(), "second token still live");

        let last = post(second.clone(), "key=smoke-fake-key-2").await.unwrap();
        assert!(last.text().await.unwrap().contains("✅"));
        let deadline = Instant::now() + Duration::from_secs(5);
        while keys.is_listening() && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(!keys.is_listening(), "listener still up");
        assert!(
            reqwest::Client::new().get(&second).send().await.is_err(),
            "port 8767 still answers"
        );
        println!("listener closed");

        let mut replies = Vec::new();
        for _ in 0..20 {
            replies = recent()
                .await
                .into_iter()
                .filter(|m| m.content.starts_with("✅ บันทึก key ของ llamacpp แล้ว"))
                .collect();
            if replies.len() >= 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        assert_eq!(replies.len(), 2, "both saves reported in Discord");
        assert!(
            replies
                .iter()
                .all(|m| !m.content.contains("smoke-fake-key"))
        );
        ids.extend(replies.iter().map(|m| m.id));
        for id in ids {
            out.delete(MessageRef {
                channel,
                message: id,
            })
            .await
            .expect("delete smoke message");
        }
    });
}
