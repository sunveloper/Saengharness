//! The owner's names and order (Anvil spec step 3, TODO.md §1, owner 2026-11-05):
//! `bot::backend_taxonomy` is the one table every renderer reads.

use bot::backend_taxonomy::{
    ANVIL_PROVIDERS, BACKENDS, backend_label, effort_label, keys_line, model_label, model_name,
    model_rank, option_label, provider_label, provider_name, provider_rank, resolved_label,
};
use common::config::profiles::{Profile, Provider};
use std::path::Path;

/// Selects mark Anvil `(Recommend)` (owner 2026-11-06); the bare label (thread names, status)
/// stays, and no other backend changes.
#[test]
fn select_label_recommends_anvil_only() {
    assert_eq!(option_label("anvil"), "Anvil (Recommend)");
    assert_eq!(backend_label("anvil"), "Anvil");
    for (key, label) in BACKENDS.iter().filter(|(k, _)| *k != "anvil") {
        assert_eq!(option_label(key), *label);
    }
    assert_eq!(option_label("nope"), "nope");
    assert_eq!(
        keys_line(),
        "anvil (Recommend) / claude / agy / grok / codex"
    );
}

#[test]
fn both_backend_lists_offer_gemini() {
    // Back since 2026-12-05 as an ACP backend: in both lists, and the old shorthands resolve.
    assert!(bot::dispatch::BACKENDS.contains(&"agy"));
    assert!(BACKENDS.contains(&("agy", "Gemini")));
    assert_eq!(bot::dispatch::match_shorthand("gemini"), Some("agy"));
    assert_eq!(bot::dispatch::match_shorthand("gmeini"), Some("agy"));
    assert_eq!(
        bot::thread_naming::backend_from_label("Gemini"),
        Some("agy")
    );
}

/// The Grok CLI backend (2026-12-05) is a backend key; the Anvil provider `grok` stays as it is.
#[test]
fn both_backend_lists_offer_grok() {
    assert!(bot::dispatch::BACKENDS.contains(&"grok"));
    assert!(BACKENDS.contains(&("grok", "Grok")));
    assert_eq!(backend_label("grok"), "Grok");
    assert_eq!(provider_label("grok"), "Grok (Subscription)");
    assert_eq!(bot::dispatch::match_shorthand("grok"), Some("grok"));
    assert_eq!(bot::thread_naming::backend_from_label("Grok"), Some("grok"));
    assert!(!bot::retired::KEYS.contains(&"grok"));
}

/// The Codex CLI backend (2026-12-05) is backend key `codex`, label `ChatGPT`; the Anvil provider
/// `chatgpt` keeps its own label.
#[test]
fn both_backend_lists_offer_codex_as_chatgpt() {
    assert!(bot::dispatch::BACKENDS.contains(&"codex"));
    assert!(BACKENDS.contains(&("codex", "ChatGPT")));
    assert_eq!(backend_label("codex"), "ChatGPT");
    assert_eq!(provider_label("chatgpt"), "ChatGPT (Subscription)");
    assert_eq!(bot::dispatch::match_shorthand("codex"), Some("codex"));
    assert_eq!(bot::dispatch::match_shorthand("chatgpt"), Some("codex"));
    assert_eq!(
        bot::thread_naming::backend_from_label("ChatGPT"),
        Some("codex")
    );
    assert!(!bot::retired::KEYS.contains(&"codex"));
}

#[test]
fn backends_and_providers_follow_the_owner_order() {
    assert_eq!(
        BACKENDS,
        [
            ("anvil", "Anvil"),
            ("claude", "Claude"),
            ("agy", "Gemini"),
            ("grok", "Grok"),
            ("codex", "ChatGPT")
        ]
    );
    assert_eq!(bot::dispatch::BACKENDS, BACKENDS.map(|(key, _)| key));
    // The Anvil provider `agy` (the `/agy/v1` proxy) stays retired: no provider names it.
    assert!(!ANVIL_PROVIDERS.iter().any(|p| p.key == "agy"));
    let providers: Vec<_> = ANVIL_PROVIDERS.iter().map(|p| (p.key, p.display)).collect();
    assert_eq!(
        providers,
        [
            ("cc", "Claude (Subscription)"),
            ("claude_api", "Claude (API Key)"),
            ("deepseek", "DeepSeek"),
            ("zai", "Z.ai"),
            ("opencode_go", "OpenCode Go (Subscription)"),
            ("grok", "Grok (Subscription)"),
            ("chatgpt", "ChatGPT (Subscription)"),
            ("ge_web", "Gemini Enterprise (aipass)"),
            ("llamacpp", "llama.cpp"),
        ]
    );
    let cc: Vec<_> = ANVIL_PROVIDERS[0]
        .models
        .iter()
        .map(|m| m.display)
        .collect();
    assert_eq!(cc, ["Fable 5.2", "Opus 5.5", "Sonnet 5.5", "Haiku 5.5"]);
    let claude_api: Vec<_> = ANVIL_PROVIDERS[1].models.iter().map(|m| m.id).collect();
    assert_eq!(
        claude_api,
        [
            "claude-fable-5-1",
            "claude-opus-5-5",
            "claude-sonnet-5-5",
            "claude-haiku-5-5",
        ],
        "the API-key provider's models mirror the subscription one"
    );
    let zai: Vec<_> = ANVIL_PROVIDERS[3].models.iter().map(|m| m.id).collect();
    assert_eq!(zai, ["GLM-5.3", "GLM-5.3-FlashX", "GLM-5.3-Flash"]);
    let opencode_go: Vec<_> = ANVIL_PROVIDERS[4].models.iter().map(|m| m.id).collect();
    assert_eq!(
        opencode_go,
        [
            "deepseek-v4.1-flash",
            "grok-4.7",
            "deepseek-v4-pro",
            "kimi-k3",
            "kimi-k3.1-pro",
            "glm-5.3-flash",
            "claude-haiku-5-5"
        ]
    );
    let grok: Vec<_> = ANVIL_PROVIDERS[5]
        .models
        .iter()
        .map(|m| (m.id, m.display))
        .collect();
    assert_eq!(
        grok,
        [
            ("grok-4.7-build-fast", "Grok 4.7 Fast"),
            ("grok-4.7", "Grok 4.7"),
            ("grok-4.6", "Grok 4.6"),
            ("grok-4.5", "Grok 4.5")
        ]
    );
    // Owner 2026-11-19: the ten ChatGPT (Subscription) models, in the owner's order.
    let chatgpt: Vec<_> = ANVIL_PROVIDERS[6]
        .models
        .iter()
        .map(|m| (m.id, m.display))
        .collect();
    assert_eq!(
        chatgpt,
        [
            ("gpt-6.2-sol", "GPT-6.2-Sol"),
            ("gpt-6.2-astra", "GPT-6.2-Astra"),
            ("gpt-6.1-terra", "GPT-6.1 Terra"),
            ("gpt-6.1-sol", "GPT-6.1-Sol"),
            ("gpt-6-astra", "GPT-6-Astra"),
            ("gpt-6-sol", "GPT-6-Sol"),
            ("gpt-6-luna", "GPT-6-Luna"),
            ("gpt-5.6-sol", "GPT-5.6-Sol"),
            ("gpt-5.6-terra", "GPT-5.6-Terra"),
            ("gpt-5.6-luna", "GPT-5.6-Luna"),
        ]
    );
}

#[test]
fn labels_name_known_ids_and_pass_unknown_ones_through() {
    assert_eq!(backend_label("agy"), "Gemini");
    assert_eq!(backend_label("nope"), "nope");
    assert_eq!(provider_label("zai"), "Z.ai");
    assert_eq!(provider_label("claude_api"), "Claude (API Key)");
    assert_eq!(provider_label("opencode_go"), "OpenCode Go (Subscription)");
    assert_eq!(provider_label("mine"), "mine");
    assert_eq!(model_label("cc", "claude-opus-5-5"), "Opus 5.5");
    assert_eq!(model_label("claude_api", "claude-opus-5-5"), "Opus 5.5");
    assert_eq!(model_label("zai", "glm-5.3"), "GLM-5.3");
    assert_eq!(
        model_label("opencode_go", "deepseek-v4.1-flash"),
        "DeepSeek V4.1 Flash"
    );
    // Owner 2026-11-21: the same wire id the cc profiles use, named per provider.
    assert_eq!(
        model_label("opencode_go", "claude-haiku-5-5"),
        "Claude Haiku 5.5"
    );
    assert_eq!(
        model_label("deepseek", "deepseek-v4-flash"),
        "DeepSeek-V4.1-Flash-1017"
    );
    assert_eq!(
        model_label("deepseek", "deepseek-flash"),
        "DeepSeek-V4.1-Flash-1017"
    );
    // llama.cpp's model is shown verbatim (spec §1.2).
    assert_eq!(model_label("llamacpp", "qwen3-coder"), "qwen3-coder");
    assert_eq!(model_label("cc", "claude-fable-5-1"), "Fable 5.2");
    assert_eq!(model_label("claude_api", "claude-fable-5-1"), "Fable 5.2");
    assert_eq!(effort_label("xhigh"), "Extra");
    assert_eq!(effort_label("max"), "Max");
    assert_eq!(effort_label("ultra"), "Ultra");
    assert_eq!(provider_label("chatgpt"), "ChatGPT (Subscription)");
    assert_eq!(model_label("chatgpt", "gpt-6.1-terra"), "GPT-6.1 Terra");
    assert_eq!(effort_label("turbo"), "Turbo");
}

#[test]
fn ranks_put_unknown_entries_last() {
    assert!(provider_rank("cc") < provider_rank("claude_api"));
    assert!(provider_rank("claude_api") < provider_rank("deepseek"));
    assert!(provider_rank("zai") < provider_rank("opencode_go"));
    assert!(provider_rank("opencode_go") < provider_rank("grok"));
    assert!(provider_rank("grok") < provider_rank("chatgpt"));
    assert!(provider_rank("chatgpt") < provider_rank("llamacpp"));
    assert!(provider_rank("llamacpp") < provider_rank("mine"));
    assert!(model_rank("cc", "claude-fable-5-1") < model_rank("cc", "claude-opus-5-5"));
    assert!(model_rank("cc", "claude-haiku-5-5") < model_rank("cc", "claude-next"));
    assert!(
        model_rank("opencode_go", "deepseek-v4.1-flash")
            < model_rank("opencode_go", "another-model")
    );
    assert_eq!(
        model_rank("agy", "anything"),
        usize::MAX,
        "retired provider"
    );
}

/// A section's own `name` wins over the table and the table over the raw key / wire id (owner
/// 2026-11-11): a provider or model added to `config.toml` shows its own name after a restart,
/// with no code change.
#[test]
fn a_config_name_wins_over_the_table_and_the_table_over_the_key() {
    let pair = |display: Option<&str>, model: &str, model_display: Option<&str>| {
        (
            Provider {
                name: "opencode_go".into(),
                display: display.map(str::to_string),
                base_url: "https://opencode.ai/zen/go/v1".into(),
                api_key: String::new(),
                peak: None,
                efforts: Vec::new(),
                last_profile: None,
            },
            Profile {
                name: "minimax".into(),
                display: model_display.map(str::to_string),
                provider: "opencode_go".into(),
                model: model.into(),
                effort: None,
                context_tokens: None,
                max_output_tokens: None,
                tier: None,
                orchestrator: true,
            },
        )
    };
    let (provider, profile) = pair(
        Some("OpenCode Go"),
        "minimax-m3.1-flash-free",
        Some("MiniMax M3.1 Flash"),
    );
    assert_eq!(provider_name(&provider), "OpenCode Go");
    assert_eq!(model_name(&provider, &profile), "MiniMax M3.1 Flash");
    assert_eq!(
        resolved_label(&provider, &profile),
        "OpenCode Go · MiniMax M3.1 Flash"
    );
    // No name key: the table names a known id and passes an unknown one through.
    let (provider, profile) = pair(None, "deepseek-v4.1-flash", None);
    assert_eq!(provider_name(&provider), "OpenCode Go (Subscription)");
    assert_eq!(model_name(&provider, &profile), "DeepSeek V4.1 Flash");
    let (provider, profile) = pair(None, "minimax-m3.1-flash-free", None);
    assert_eq!(provider_name(&provider), "OpenCode Go (Subscription)");
    assert_eq!(model_name(&provider, &profile), "minimax-m3.1-flash-free");
    // A provider the table does not know shows its own key; with a name, that name.
    let (unknown, _) = pair(None, "m", None);
    let mut unknown = unknown;
    unknown.name = "mine".into();
    assert_eq!(provider_name(&unknown), "mine");
    unknown.display = Some("Mine".into());
    assert_eq!(provider_name(&unknown), "Mine");
}

/// `config.example.toml` spells out the table's name for every shipped pair (owner 2026-11-11):
/// the file is what the dashboard reads and what boot repair copies into an older `config.toml`,
/// so renaming a provider or model in the table must reach the file too.
#[test]
fn the_shipped_example_names_every_pair_with_the_table_name() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config.example.toml");
    let catalog = common::config::profiles::read(&path).expect("read config.example.toml");
    assert!(!catalog.profiles.is_empty(), "the example ships no profile");
    for provider in &catalog.providers {
        assert_eq!(
            provider.display.as_deref(),
            Some(provider_label(&provider.name)),
            "[provider_{}] ships no name key",
            provider.name
        );
    }
    for profile in &catalog.profiles {
        let provider = catalog
            .providers
            .iter()
            .find(|p| p.name == profile.provider)
            .expect("provider");
        if provider.name == "llamacpp" {
            // The local server's model changes: it shows verbatim by design.
            assert_eq!(profile.display, None, "[profile_llamacpp] names its model");
            continue;
        }
        assert_eq!(
            profile.display.as_deref(),
            Some(model_label(&provider.name, &profile.model)),
            "[profile_{}] ships no name key",
            profile.name
        );
    }
}
