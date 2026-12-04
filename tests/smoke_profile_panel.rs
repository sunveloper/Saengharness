//! Live smoke S10.12 (docs/smoke-checks.md, docs/harness.md#profile-panel): the ⚙️ profile panel
//! writes on a temp config (add provider with a per-day peak, add / edit / remove profile, the
//! in-use and duplicate refusals), then its card and the remove-confirm card posted to the test
//! channel and read back (lines, select values, button ids); deleted.
//!
//! Unverified: a real client click and real modal typing (the dashboard `pp:` handlers are
//! unit-tested in `crates/bot/tests/dashboard.rs`). Refuses env `DISCORD_CHANNEL_ID` (the hosting
//! bot's). Run: `cargo test --test all smoke_profile_panel:: -- --ignored --nocapture`.

use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use bot::lifecycle::{CHANNEL_KEY, TOKEN_KEY};
use bot::out::{MessageRef, Out, Twilight};
use bot::profile_panel::{self, Target};
use common::config::{self, profiles};
use common::redact::SharedRedactor;
use twilight_model::channel::message::Component;
use twilight_model::id::Id;

const BASE: &str = "[anvil]\ndefault_profile = \"a\"\n\n[provider_p]\nbase_url = \"http://127.0.0.1:9\"\napi_key = \"\"\n\n[profile_a]\nprovider = \"p\"\nmodel = \"m-a\"\n";

fn values(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

/// Every custom id and select value on a message, in order.
fn ids(components: &[Component]) -> Vec<String> {
    components
        .iter()
        .flat_map(|c| match c {
            Component::ActionRow(row) => row.components.clone(),
            _ => Vec::new(),
        })
        .flat_map(|c| match c {
            Component::Button(b) => b.custom_id.into_iter().collect::<Vec<_>>(),
            Component::SelectMenu(m) => std::iter::once(m.custom_id)
                .chain(m.options.unwrap_or_default().into_iter().map(|o| o.value))
                .collect(),
            _ => Vec::new(),
        })
        .collect()
}

#[test]
#[ignore = "live: Discord test channel; run with --ignored"]
fn the_profile_panel_writes_the_file_and_its_card_reads_back() {
    let started = Instant::now();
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

    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("config.toml");
    std::fs::write(&path, BASE).unwrap();
    let peak = "mon-fri 08:00-11:00,13:00-17:00; sun 10:00-12:00";
    profile_panel::save_provider(&path, None, &values(&["q", "http://127.0.0.1:8", peak])).unwrap();
    profile_panel::save_profile(&path, None, &values(&["c", "q", "m-c", "low", "64000"])).unwrap();
    profile_panel::save_profile(&path, Some("a"), &values(&["p", "m-a2", "high", ""])).unwrap();
    let err =
        profile_panel::save_profile(&path, None, &values(&["c", "q", "x", "", ""])).unwrap_err();
    assert!(err.contains("มีอยู่แล้ว"), "{err}");
    let err = profile_panel::remove(&path, &Target::Provider("q".into())).unwrap_err();
    assert!(err.contains("profile: c "), "{err}");
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(
        text.contains("peak_mon = \"08:00-11:00,13:00-17:00\""),
        "{text}"
    );
    let catalog = profiles::read(&path).unwrap();
    let q = catalog.providers.iter().find(|p| p.name == "q").unwrap();
    assert_eq!(profile_panel::format_week(q.peak.as_ref().unwrap()), peak);
    println!(
        "file: {} profiles, {} providers, peak round-trips",
        catalog.profiles.len(),
        catalog.providers.len()
    );

    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let out = Out::new(Arc::new(Twilight::new(token.clone())), SharedRedactor::default());
        let client = twilight_http::Client::new(token);
        let post = |card: bot::out::Message| {
            let (out, client) = (&out, &client);
            async move {
                let id = out.send(channel, &card).await.expect("post card");
                let m = client
                    .message(channel, id)
                    .await
                    .expect("fetch card")
                    .model()
                    .await
                    .expect("decode card");
                out.delete(MessageRef { channel, message: id }).await.expect("delete card");
                (m.content, ids(&m.components))
            }
        };
        let (content, got) = post(profile_panel::card(&catalog, Some("a"), None)).await;
        for line in [
            "⭐ `a` · p · `m-a2` · high",
            "• `c` · q · `m-c` · low · ctx 64000",
            "• `q` · http://127.0.0.1:8 · key — · peak mon-fri 08:00-11:00,13:00-17:00; sun 10:00-12:00",
        ] {
            assert!(content.contains(line), "{line} missing: {content}");
        }
        for id in [
            "saengharness:main_dashboard:pp:edit",
            "profile:c",
            "provider:q",
            "saengharness:main_dashboard:pp:remove",
            "saengharness:main_dashboard:pp:add_profile",
            "saengharness:main_dashboard:pp:add_provider",
            "saengharness:main_dashboard:pp:refresh",
        ] {
            assert!(got.iter().any(|g| g == id), "{id} missing: {got:?}");
        }
        println!("card read back: {} lines, ids {got:?}", content.lines().count());

        profile_panel::remove(&path, &Target::Profile("a".into())).unwrap();
        let after = profiles::read(&path).unwrap();
        assert_eq!(after.default_profile.as_deref(), Some(""));
        let target = Target::Profile("c".into());
        let (content, got) = post(profile_panel::card(&after, None, Some(&target))).await;
        assert!(content.contains("ลบ profile `c`?") && !content.contains("⭐"), "{content}");
        assert!(got.contains(&"saengharness:main_dashboard:pp:confirm:profile:c".to_string()), "{got:?}");
        println!("confirm card read back: {got:?}");
    });
    println!("{:.1} s", started.elapsed().as_secs_f64());
}
