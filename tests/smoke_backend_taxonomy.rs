//! Live smoke (Anvil spec step 3, owner 2026-11-05; docs/dashboard.md#backend-taxonomy): the
//! owner's names and order on the real shipped profiles.
//! 1. `the_shipped_profiles_render_the_owner_names_in_order` (no Discord): reads the repo's real
//!    `config.example.toml` through `common::config::profiles::read` and `bot::profiles::Profiles`,
//!    then renders every `[profile_*]` with `bot::profiles::label` and the job-summary line: each
//!    shipped profile gets a display name (no raw id leaks), providers sort cc, claude_api,
//!    deepseek, zai, opencode_go, grok, chatgpt, agy, llamacpp, and `[profile_cc_fable]` at `xhigh` reads
//!    `Anvil ▸ Claude (Subscription) ▸ Fable 5.2 ▸ Extra`.
//! 2. `the_dashboard_posts_the_names_in_order` (Discord test channel, needs `.dev/config.toml`):
//!    posts the backend message for that config and reads back option labels, order and emojis
//!    (`⚒️ Anvil (Recommend)` first, owner 2026-11-06).
//!    Unverified until the owner copies `.dev/config.toml`; a real client click is never driven.
//! Run: `cargo test --test all smoke_backend_taxonomy:: -- --ignored --nocapture`.

use std::path::Path;

use bot::backend_taxonomy;
use common::config::profiles;

fn example() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("config.example.toml")
}

#[test]
#[ignore = "live: the shipped config.example.toml through the real resolvers; run with --ignored"]
fn the_shipped_profiles_render_the_owner_names_in_order() {
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("config.toml");
    std::fs::copy(example(), &file).unwrap();
    let catalog = profiles::read(&file).expect("read the shipped profiles");
    let p = bot::profiles::Profiles::new(&file, "");
    let mut providers: Vec<&str> = catalog
        .providers
        .iter()
        .filter(|v| catalog.profiles.iter().any(|x| x.provider == v.name))
        .map(|v| v.name.as_str())
        .collect();
    providers.sort_by_key(|v| backend_taxonomy::provider_rank(v));
    println!("providers: {providers:?}");
    assert_eq!(
        providers,
        [
            "cc",
            "claude_api",
            "deepseek",
            "zai",
            "opencode_go",
            "grok",
            "chatgpt",
            "llamacpp"
        ],
        "Gemini (`agy`) is retired (2026-12-02): its provider left the shipped example"
    );
    for profile in &catalog.profiles {
        let (_, r) = p.for_thread(Some(&profile.name)).expect("resolve");
        let label = bot::profiles::label(&r);
        println!("{:>14}: {label}", profile.name);
        assert!(
            label.starts_with(backend_taxonomy::provider_label(&profile.provider))
                && !label.starts_with(&format!("{} ·", profile.name))
                || profile.provider == profile.name,
            "{label}"
        );
        if profile.provider != "llamacpp" {
            assert_ne!(
                backend_taxonomy::model_rank(&profile.provider, &profile.model),
                backend_taxonomy::ANVIL_PROVIDERS
                    .iter()
                    .find(|v| v.key == profile.provider)
                    .map_or(usize::MAX, |v| v.models.len()),
                "{} has no display name",
                profile.model
            );
        }
    }
    p.set_effort("cc_fable", Some("xhigh"))
        .expect("effort write");
    let (_, r) = p.for_thread(Some("cc_fable")).expect("resolve");
    let line = bot::jobs::summary::head_lines(&bot::jobs::summary::Summary {
        backend: "anvil".into(),
        model: Some(bot::profiles::label(&r)),
        effort: r.profile.effort.clone(),
        ..bot::jobs::summary::Summary::default()
    });
    println!("summary: {}", line[0]);
    assert_eq!(
        line[0],
        "🤖 Anvil ▸ Claude (Subscription) ▸ Fable 5.2 ▸ 🎚️ Extra"
    );
}

#[test]
#[ignore = "live: Discord test channel (needs .dev/config.toml); run with --ignored"]
fn the_dashboard_posts_the_names_in_order() {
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
    let text = std::fs::read_to_string(example()).unwrap();
    models_fake::with_config(&mut env, &text, "cc_fable");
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
                host: "smoke-taxonomy".to_owned(),
                help: String::new(),
                backend: Box::new(|| "anvil".to_owned()),
                set_backend: Box::new(|_| false),
                restart: Box::new(|| {}),
                models: Some(models.clone()),
            },
        );
        models
            .profiles
            .as_ref()
            .unwrap()
            .set_default(Some("cc_fable"))
            .unwrap();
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
        let backend_emojis: Vec<String> = m
            .components
            .iter()
            .find_map(|c| match c {
                Component::ActionRow(row) => match row.components.first() {
                    Some(Component::SelectMenu(s)) => Some(s.options.clone().unwrap_or_default()),
                    _ => None,
                },
                _ => None,
            })
            .unwrap_or_default()
            .into_iter()
            .map(|o| match o.emoji {
                Some(twilight_model::channel::message::EmojiReactionType::Unicode { name }) => name,
                other => format!("{other:?}"),
            })
            .collect();
        println!("backend emojis: {backend_emojis:?}");
        assert_eq!(backend_emojis, ["⚒️", "🧠", "✨"]);
        let labels: Vec<Vec<String>> = m
            .components
            .iter()
            .filter_map(|c| match c {
                Component::ActionRow(row) => row.components.first().cloned(),
                _ => None,
            })
            .filter_map(|c| match c {
                Component::SelectMenu(s) => Some(
                    s.options
                        .unwrap_or_default()
                        .into_iter()
                        .map(|o| o.label)
                        .collect(),
                ),
                _ => None,
            })
            .collect();
        println!("read back: {labels:?}");
        assert_eq!(labels[0], ["Anvil (Recommend)", "Claude"]);
        assert_eq!(
            labels[1],
            [
                "Claude (Subscription)",
                "Claude (API Key)",
                "DeepSeek",
                "Z.ai",
                "OpenCode Go (Subscription)",
                "llama.cpp"
            ]
        );
        assert_eq!(
            labels[2],
            ["Fable 5.2", "Opus 5.5", "Sonnet 5.5", "Haiku 5.5"]
        );
        for message in [id, panel] {
            out.delete(MessageRef { channel, message })
                .await
                .expect("delete");
        }
    });
}
