//! Live smoke S9.17 (docs/smoke-checks.md, docs/dashboard.md): the dashboard posted to the test
//! channel over the claude / agy model resolver; read back the backend message's `🧮 Model:` line and the
//! select defaults (backend, model, effort) for claude opus · medium, then backend agy
//! (env default `gemini-3.8-flash`), then a claude sonnet · high store write (what the selects
//! write); then backend harness over a profile file (two messages: the sub-agent screen is
//! retired, owner 2026-11-28), a provider with `efforts` reads back ⚡ (≤ 5 rows, Discord
//! rejects a 6th), a backend pick + effort through `Profiles::set_default` / `set_effort`, then a
//! backend 🏢 pick through `Profiles::set_provider`, and ⚙️ read back on the control panel; all
//! deleted.
//!
//! Unverified: a real client click on the selects (handlers unit-tested in
//! `crates/bot/tests/dashboard.rs`). Refuses env `DISCORD_CHANNEL_ID` (the hosting bot's).
//! Run: `cargo test --test all smoke_dashboard_picks:: -- --ignored --nocapture`.

use crate::models_fake;

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use bot::dashboard::{Dashboard, Panel};
use bot::lifecycle::{CHANNEL_KEY, TOKEN_KEY};
use bot::out::edit_queue::{EditQueue, Timing};
use bot::out::{MessageRef, Out, Twilight};
use common::config;
use common::redact::SharedRedactor;
use twilight_model::channel::message::Component;
use twilight_model::id::Id;

fn select_defaults(components: &[Component]) -> Vec<String> {
    components
        .iter()
        .flat_map(|c| match c {
            Component::ActionRow(row) => row.components.clone(),
            _ => Vec::new(),
        })
        .filter_map(|c| match c {
            Component::SelectMenu(menu) => menu.options,
            _ => None,
        })
        .flatten()
        .filter(|o| o.default)
        .map(|o| o.value)
        .collect()
}

#[test]
#[ignore = "live: Discord test channel; run with --ignored"]
fn the_dashboard_shows_and_follows_the_claude_and_agy_picks() {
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

    let mut env = models_fake::env("gemini-3.8-flash");
    env.models
        .claude
        .set_claude_model("opus", None)
        .expect("opus");
    let config = models_fake::with_profiles(&mut env, &["a", "b"], "", "");
    let models = Arc::new(std::mem::replace(
        &mut env.models,
        models_fake::blank().models,
    ));
    let backend = Arc::new(Mutex::new("claude".to_owned()));
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let out = Out::new(
            Arc::new(Twilight::new(token.clone())),
            SharedRedactor::default(),
        );
        let queue = EditQueue::new(out.clone(), Timing::default());
        let conn = common::store::open(&env.tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
        let read_backend = backend.clone();
        let dashboard = Dashboard::new(
            queue,
            conn,
            channel,
            Panel {
                host: "smoke-s9-17".to_owned(),
                help: String::new(),
                backend: Box::new(move || read_backend.lock().unwrap().clone()),
                set_backend: Box::new(|_| false),
                restart: Box::new(|| {}),
                models: Some(models.clone()),
            },
        );
        let client = twilight_http::Client::new(token);
        let read = |expect: &'static str, defaults: Vec<&'static str>| {
            let client = &client;
            let dashboard = &dashboard;
            async move {
                dashboard.update().await;
                let id = dashboard.backend_message().expect("backend message posted");
                let mut last = String::new();
                // The edit queue flushes asynchronously; poll the read-back briefly.
                for _ in 0..20 {
                    let m = client
                        .message(channel, id)
                        .await
                        .expect("fetch dashboard")
                        .model()
                        .await
                        .expect("decode dashboard");
                    last = m
                        .embeds
                        .first()
                        .and_then(|e| e.description.clone())
                        .unwrap_or_default();
                    if last.contains(expect) {
                        assert_eq!(select_defaults(&m.components), defaults);
                        println!("dashboard read back: {expect} / defaults {defaults:?}");
                        return id;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                }
                panic!("dashboard never showed {expect}: {last}");
            }
        };
        read(
            "🧮 Model: **Opus 5.5 · medium**",
            vec!["claude", "opus", "medium"],
        )
        .await;
        *backend.lock().unwrap() = "agy".to_owned();
        read(
            "🧮 Model: **gemini-3.8-flash · medium**",
            vec!["agy", "gemini-3.8-flash", "medium"],
        )
        .await;
        *backend.lock().unwrap() = "claude".to_owned();
        models
            .profile_set("claude", Some("sonnet"), Some("high"), None)
            .expect("store write");
        read("· high**", vec!["claude", "sonnet", "high"]).await;
        *backend.lock().unwrap() = "anvil".to_owned();
        read(
            "🧮 Model: **p · m-a**",
            vec!["anvil", "p", "a"],
        )
        .await;
        // `default_profile = "b"` moves the 🧮 line, so the read-back cannot race the edit queue
        // on an unchanged description.
        std::fs::write(
            &config,
            "[anvil]\ndefault_profile = \"b\"\n\n[provider_p]\nbase_url = \"http://h\"\n[profile_a]\nprovider = \"p\"\nmodel = \"m-a\"\n[profile_b]\nprovider = \"p\"\nmodel = \"m-b\"\n",
        )
        .unwrap();
        read(
            "🧮 Model: **p · m-b**",
            vec!["anvil", "p", "b"],
        )
        .await;
        // A provider with `efforts` adds ⚡: 4 selects on the backend message (real Discord
        // rejects a 6th row, 50035 on 2026-10-27).
        // `default_profile = "a"` moves the 🧮 line (no race with the step above).
        std::fs::write(
            &config,
            "[anvil]\ndefault_profile = \"a\"\n\n[provider_p]\nbase_url = \"http://h\"\nefforts = \"low,high\"\n[profile_a]\nprovider = \"p\"\nmodel = \"m-a\"\neffort = \"high\"\n[profile_b]\nprovider = \"p\"\nmodel = \"m-b\"\n",
        )
        .unwrap();
        read(
            "🧮 Model: **p · m-a**",
            vec!["anvil", "p", "a", "high"],
        )
        .await;
        bot::profiles::Profiles::new(&config, "")
            .set_default(Some("b"))
            .expect("backend pick");
        bot::profiles::Profiles::new(&config, "")
            .set_effort("b", Some("low"))
            .expect("backend effort");
        read(
            "🧮 Model: **p · m-b**",
            vec!["anvil", "p", "b", "low"],
        )
        .await;
        // The backend's 🏢 pick (its handler's write): provider p's last profile b.
        assert_eq!(
            bot::profiles::Profiles::new(&config, "")
                .set_provider("p")
                .expect("backend provider pick"),
            "b"
        );
        read(
            "🧮 Model: **p · m-b**",
            vec!["anvil", "p", "b", "low"],
        )
        .await;
        let catalog = common::config::profiles::read(&config).unwrap();
        assert_eq!(
            catalog
                .profiles
                .iter()
                .find(|p| p.name == "b")
                .and_then(|p| p.effort.as_deref()),
            Some("low"),
            "profile b keeps low"
        );
        let panel = client
            .message(channel, dashboard.message().expect("panel posted"))
            .await
            .expect("fetch panel")
            .model()
            .await
            .expect("decode panel");
        let on_panel = panel
            .components
            .iter()
            .flat_map(|c| match c {
                Component::ActionRow(row) => row.components.clone(),
                _ => Vec::new(),
            })
            .any(|c| matches!(c, Component::Button(b) if b.custom_id.as_deref() == Some("saengharness:main_dashboard:pp:open")));
        assert!(on_panel, "⚙️ on the control panel");
        // 🔄 (owner 2026-11-20): the refresh action clears the channel the way the boot purge
        // does, then posts the messages anew. The old ids answer 404 after it.
        let before = [
            dashboard.message().expect("panel posted"),
            dashboard.backend_message().expect("backend posted"),
        ];
        dashboard.refresh().await;
        for old in before {
            assert!(
                client.message(channel, old).await.is_err(),
                "🔄 did not delete message {old}"
            );
        }
        let fresh = dashboard.message().expect("panel posted again");
        assert!(
            !before.contains(&fresh),
            "🔄 reused the purged panel id {fresh}"
        );
        let _ = client
            .message(channel, fresh)
            .await
            .expect("fetch the fresh panel")
            .model()
            .await
            .expect("decode the fresh panel");
        println!("refresh: channel cleared, panel reposted as {fresh}");
        // The backend message and the control panel (split since 87ba02b); 🔄 already purged the
        // ones posted before it.
        for message in [
            dashboard.backend_message().expect("backend posted again"),
            fresh,
        ] {
            out.delete(MessageRef { channel, message })
                .await
                .expect("delete dashboard");
        }
    });
    println!("{:.1} s", started.elapsed().as_secs_f64());
}
