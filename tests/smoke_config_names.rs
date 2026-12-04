//! Live smoke S11.154 (docs/smoke-checks.md, docs/dashboard.md#backend-taxonomy): a
//! `[provider_*] name` / `[profile_*] name` is what every renderer shows, so a provider or model
//! added to `config.toml` shows its own name after a restart with no code change (owner
//! 2026-11-11).
//! 1. `a_config_name_replaces_the_key_in_every_label` (no Discord): a real `config.toml` on disk
//!    through the real TOML reader and `bot::profiles::Profiles`: the label reads
//!    `OpenCode Go · MiniMax M3.1 Flash`, the profile without a `name` keeps the table's model
//!    name, and `config.example.toml` (no `name` key) still reads the built-in names.
//! 2. `the_dashboard_posts_a_config_name_to_discord` (Discord test channel, needs
//!    `.dev/config.toml`): posts that config's backend message and reads the 🏢 / 🧮 option
//!    labels and placeholders back.
//! Unverified: a real client click on the selects.
//! Run: `cargo test --test all smoke_config_names:: -- --ignored --nocapture`.

use std::path::{Path, PathBuf};

use bot::backend_taxonomy;
use common::config::profiles;

const NAMED: &str = "[anvil]\ndefault_profile = \"minimax\"\n\
    [provider_opencode_go]\nname = \"OpenCode Go\"\nbase_url = \"http://go\"\n\
    [profile_minimax]\nname = \"MiniMax M3.1 Flash\"\nprovider = \"opencode_go\"\nmodel = \"minimax-m3.1-flash-free\"\nmax_output_tokens = 131072\n\
    [profile_go]\nprovider = \"opencode_go\"\nmodel = \"deepseek-v4.1-flash\"\n";

fn named(dir: &Path) -> PathBuf {
    let path = dir.join("config.toml");
    std::fs::write(&path, NAMED).unwrap();
    path
}

fn example() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("config.example.toml")
}

#[test]
#[ignore = "live: a real config.toml through the real resolvers; run with --ignored"]
fn a_config_name_replaces_the_key_in_every_label() {
    let tmp = tempfile::tempdir().unwrap();
    let path = named(tmp.path());
    let catalog = profiles::read(&path).expect("read the named config");
    let p = bot::profiles::Profiles::new(&path, "minimax");
    let (_, r) = p.for_thread(None).expect("resolve the default profile");
    let label = bot::profiles::label(&r);
    println!("label: {label}");
    assert_eq!(label, "OpenCode Go · MiniMax M3.1 Flash");
    let provider = catalog.providers.first().expect("one provider");
    assert_eq!(backend_taxonomy::provider_name(provider), "OpenCode Go");
    let find = |name: &str| {
        catalog
            .profiles
            .iter()
            .find(|x| x.name == name)
            .expect("profile")
    };
    assert_eq!(
        backend_taxonomy::model_name(provider, find("minimax")),
        "MiniMax M3.1 Flash"
    );
    // No `name` key on this profile: the table's name for the same provider still applies.
    assert_eq!(
        backend_taxonomy::model_name(provider, find("go")),
        "DeepSeek V4.1 Flash"
    );
    assert_eq!(
        backend_taxonomy::provider_label(&provider.name),
        "OpenCode Go (Subscription)",
        "the table itself is unchanged by a config name"
    );
    // The shipped example names every pair with the built-in name, so `config.toml` is the source
    // the dashboard reads and a rename in the table cannot silently drift from the file.
    let shipped = profiles::read(&example()).expect("read config.example.toml");
    for provider in &shipped.providers {
        assert_eq!(
            provider.display.as_deref(),
            Some(backend_taxonomy::provider_label(&provider.name)),
            "{} ships no name key",
            provider.name
        );
    }
    for profile in &shipped.profiles {
        let provider = shipped
            .providers
            .iter()
            .find(|p| p.name == profile.provider)
            .expect("provider");
        if provider.name == "llamacpp" {
            // The local server's model changes: it shows verbatim by design.
            assert_eq!(profile.display, None, "{} names its model", profile.name);
            continue;
        }
        assert_eq!(
            profile.display.as_deref(),
            Some(backend_taxonomy::model_label(
                &provider.name,
                &profile.model
            )),
            "{} ships no name key",
            profile.name
        );
    }
    // An installed config.toml gains the keys by repair: the example's `name` is added to the
    // section the file already holds, its own values kept (owner 2026-11-11).
    let dir = std::env::temp_dir().join(format!("saengharness-smoke-names-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    let installed = dir.join("config.toml");
    std::fs::write(
        &installed,
        "[provider_zai]\nbase_url = \"http://z\"\napi_key = \"sk-1\"\n",
    )
    .expect("write config.toml");
    let defaults = std::fs::read_to_string(example()).expect("read config.example.toml");
    let added = common::config::repair::repair(
        &installed,
        &common::config::repair::Embedded {
            config: None,
            example: &defaults,
        },
        "00",
    )
    .expect("repair");
    assert!(
        added.iter().any(|key| key == "provider_zai.name"),
        "repair added {added:?}"
    );
    let text = std::fs::read_to_string(&installed).expect("read back");
    assert!(
        text.contains("name = \"Z.ai\"") && text.contains("api_key = \"sk-1\""),
        "{text}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[ignore = "live: Discord test channel (needs .dev/config.toml); run with --ignored"]
fn the_dashboard_posts_a_config_name_to_discord() {
    use crate::models_fake;
    use crate::smoke_harness_providers::{dev_settings, test_channel};
    use bot::dashboard::{Dashboard, Panel};
    use bot::out::edit_queue::{EditQueue, Timing};
    use bot::out::{MessageRef, Out, Twilight};
    use common::redact::SharedRedactor;
    use std::sync::Arc;
    use twilight_model::channel::message::Component;

    let dev = dev_settings();
    let (token, channel) = test_channel(&dev);
    let mut env = models_fake::blank();
    let config = named(env.tmp.path());
    env.models.profiles = Some(bot::profiles::Profiles::new(&config, "minimax"));
    let models = Arc::new(env.models);
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let out = Out::new(
            Arc::new(Twilight::new(token.clone())),
            SharedRedactor::default(),
        );
        let queue = EditQueue::new(out.clone(), Timing::default());
        let conn = common::store::open(&env.tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
        let dashboard = Dashboard::new(
            queue,
            conn,
            channel,
            Panel {
                host: "smoke-config-names".to_owned(),
                help: String::new(),
                backend: Box::new(|| "anvil".to_owned()),
                set_backend: Box::new(|_| false),
                restart: Box::new(|| {}),
                models: Some(models.clone()),
            },
        );
        dashboard.update().await;
        let panel = dashboard.message().expect("panel posted");
        let id = dashboard.backend_message().expect("backend message posted");
        let client = twilight_http::Client::new(token);
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        let m = client
            .message(channel, id)
            .await
            .expect("fetch")
            .model()
            .await
            .expect("decode");
        let menus: Vec<_> = m
            .components
            .iter()
            .filter_map(|c| match c {
                Component::ActionRow(row) => row.components.first().cloned(),
                _ => None,
            })
            .filter_map(|c| match c {
                Component::SelectMenu(s) => Some(s),
                _ => None,
            })
            .collect();
        let select = |action: &str| {
            menus
                .iter()
                .find(|s| s.custom_id.ends_with(&format!(":{action}")))
                .map(|s| {
                    (
                        s.options
                            .clone()
                            .unwrap_or_default()
                            .into_iter()
                            .map(|o| o.label)
                            .collect::<Vec<_>>(),
                        s.placeholder.clone().unwrap_or_default(),
                    )
                })
                .expect("select")
        };
        let (providers, provider_placeholder) = select("provider");
        let (models, model_placeholder) = select("model");
        println!("providers: {providers:?} ({provider_placeholder})");
        println!("models: {models:?} ({model_placeholder})");
        assert_eq!(providers, ["OpenCode Go"]);
        assert!(
            provider_placeholder.contains("OpenCode Go"),
            "{provider_placeholder}"
        );
        assert_eq!(models, ["DeepSeek V4.1 Flash", "MiniMax M3.1 Flash"]);
        assert!(
            model_placeholder.contains("OpenCode Go · MiniMax M3.1 Flash"),
            "{model_placeholder}"
        );
        for message in [id, panel] {
            out.delete(MessageRef { channel, message })
                .await
                .expect("delete");
        }
    });
}
