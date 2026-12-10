//! The owner's names and order for backends, Anvil providers, their models and efforts (Anvil
//! spec §1, TODO.md; owner 2026-11-05). Product facts: every renderer (dashboard selects, cards,
//! the job summary, the badge, the thread name) reads them here. Array order **is** display
//! order. Config stays the source of ids (`[provider_*]`, `[profile_*]`, `efforts`); this table
//! only names and orders them. A section's own `name` key wins over this table ([`provider_name`],
//! [`model_name`]), so a provider or model added to `config.toml` shows its own name with no code
//! change. An id the table does not know shows as itself and sorts last in
//! config order (llama.cpp's `model` is shown verbatim by design).

use common::config::profiles::{Profile, Provider as ConfigProvider};

/// (backend key, display label), in display order: Anvil, Claude, Gemini, Grok. Gemini (`agy`) was
/// retired 2026-12-02 and is back since 2026-12-05 as an ACP backend (`backends::agy_turn`); Grok
/// (`grok`, the Grok Build CLI over ACP, `backends::grok_turn`) since 2026-12-05. Not the Anvil
/// provider `grok` below. ChatGPT (`codex`, the Codex CLI over `codex app-server`,
/// `backends::codex_turn`) since 2026-12-05; not the Anvil provider `chatgpt` below.
pub const BACKENDS: [(&str, &str); 5] = [
    ("anvil", "Anvil"),
    ("claude", "Claude"),
    ("agy", "Gemini"),
    ("grok", "Grok"),
    ("codex", "ChatGPT"),
];

/// One Anvil provider: its `[provider_<key>]` name, display name and known models.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Provider {
    pub key: &'static str,
    pub display: &'static str,
    pub models: &'static [Model],
}

/// One model: the wire id a `[profile_*] model` holds, and its display name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Model {
    pub id: &'static str,
    pub display: &'static str,
}

const fn m(id: &'static str, display: &'static str) -> Model {
    Model { id, display }
}

/// Anvil level 1 + 2 (spec §1.1, §1.2), in display order.
pub const ANVIL_PROVIDERS: &[Provider] = &[
    Provider {
        key: "cc",
        display: "Claude (Subscription)",
        models: &[
            m("claude-fable-5-1", "Fable 5.2"),
            m("claude-opus-5-5", "Opus 5.5"),
            m("claude-sonnet-5-5", "Sonnet 5.5"),
            m("claude-haiku-5-5", "Haiku 5.5"),
        ],
    },
    // The same models over a plain Anthropic API key (the claude-api endpoint, owner
    // 2026-11-10, gate B): model/effort selection mirrors the subscription provider.
    Provider {
        key: "claude_api",
        display: "Claude (API Key)",
        models: &[
            m("claude-fable-5-1", "Fable 5.2"),
            m("claude-opus-5-5", "Opus 5.5"),
            m("claude-sonnet-5-5", "Sonnet 5.5"),
            m("claude-haiku-5-5", "Haiku 5.5"),
        ],
    },
    Provider {
        key: "deepseek",
        display: "DeepSeek",
        models: &[
            m("deepseek-v4-pro", "DeepSeek-V4-Pro-0813"),
            m("deepseek-flash", "DeepSeek-V4.1-Flash-1017"),
            // The legacy id of the same Flash model until the step-4 migration rewrites it.
            m("deepseek-v4-flash", "DeepSeek-V4.1-Flash-1017"),
        ],
    },
    Provider {
        key: "zai",
        display: "Z.ai",
        models: &[
            m("GLM-5.3", "GLM-5.3"),
            m("GLM-5.3-FlashX", "GLM-5.3-FlashX"),
            m("GLM-5.3-Flash", "GLM-5.3-Flash"),
        ],
    },
    // OpenCode Go (Subscription), owner 2026-11-11: the OpenCode subscription's Go gateway as an
    // OpenAI-compatible provider. The harness adds the client identity headers the gateway
    // requires (`docs/opencode-go.md`); `deepseek-v4.1-flash` is the shipped default profile.
    Provider {
        key: "opencode_go",
        display: "OpenCode Go (Subscription)",
        models: &[
            m("deepseek-v4.1-flash", "DeepSeek V4.1 Flash"),
            // Owner 2026-11-14: priced by `[pricing_opencode_*]` (Go's own rates).
            m("grok-4.7", "Grok 4.7"),
            m("deepseek-v4-pro", "DeepSeek V4 Pro"),
            m("kimi-k3", "Kimi K3"),
            m("kimi-k3.1-pro", "Kimi K3.1 Pro"),
            m("glm-5.3-flash", "GLM-5.3-Flash"),
            // Owner 2026-11-21: the same wire id the cc/claude_api profiles run, named here.
            m("claude-haiku-5-5", "Claude Haiku 5.5"),
        ],
    },
    // Grok (Subscription), owner 2026-11-17: the Grok CLI login behind the bot's own
    // `/grok/v1` route (`docs/grok.md`); `grok-4.7` is the shipped default profile.
    Provider {
        key: "grok",
        display: "Grok (Subscription)",
        models: &[
            m("grok-4.7-build-fast", "Grok 4.7 Fast"),
            m("grok-4.7", "Grok 4.7"),
            m("grok-4.6", "Grok 4.6"),
            m("grok-4.5", "Grok 4.5"),
        ],
    },
    // ChatGPT (Subscription), owner 2026-11-19: the Codex CLI's ChatGPT login behind the bot's
    // own `/chatgpt/v1` route (`docs/chatgpt.md`); `gpt-6.2-sol` is the shipped default profile.
    Provider {
        key: "chatgpt",
        display: "ChatGPT (Subscription)",
        models: &[
            m("gpt-6.2-sol", "GPT-6.2-Sol"),
            m("gpt-6.2-astra", "GPT-6.2-Astra"),
            m("gpt-6.1-terra", "GPT-6.1 Terra"),
            m("gpt-6.1-sol", "GPT-6.1-Sol"),
            m("gpt-6-astra", "GPT-6-Astra"),
            m("gpt-6-sol", "GPT-6-Sol"),
            m("gpt-6-luna", "GPT-6-Luna"),
            m("gpt-5.6-sol", "GPT-5.6-Sol"),
            m("gpt-5.6-terra", "GPT-5.6-Terra"),
            m("gpt-5.6-luna", "GPT-5.6-Luna"),
        ],
    },
    // Gemini Enterprise (aipass) web chat behind the bot's own `/ge/v1` route (`docs/ge-web.md`).
    Provider {
        key: "ge_web",
        display: "Gemini Enterprise (aipass)",
        models: &[m("gemini-4-neon", "Gemini 4 Neon")],
    },
    // The local server's model changes, so no fixed model name (spec §1.2, assumed).
    Provider {
        key: "llamacpp",
        display: "llama.cpp",
        models: &[],
    },
];

/// Anvil level 3 (spec §1.3): (stored key, display), in ladder order. Display only: `xhigh`
/// stays the wire value. `ultra` = ChatGPT (Subscription) only (owner 2026-11-19).
pub const EFFORTS: [(&str, &str); 6] = [
    ("low", "Low"),
    ("medium", "Medium"),
    ("high", "High"),
    ("xhigh", "Extra"),
    ("max", "Max"),
    ("ultra", "Ultra"),
];

/// The display label of a backend key; an unknown key shows as itself.
pub fn backend_label(key: &str) -> &str {
    BACKENDS
        .iter()
        .find(|(k, _)| *k == key)
        .map_or(key, |(_, label)| label)
}

/// The label a backend *select* option shows: [`backend_label`], plus ` (Recommend)` for Anvil
/// (owner 2026-11-06). Selects only; thread names, cards and status lines keep the bare label.
pub fn option_label(key: &str) -> String {
    format!("{}{}", backend_label(key), recommend(key))
}

/// ` (Recommend)` after the backend the owner recommends (anvil), else empty (owner 2026-11-06).
pub fn recommend(key: &str) -> &'static str {
    if key == "anvil" { " (Recommend)" } else { "" }
}

/// `anvil (Recommend) / claude / agy`: the live keys for reply text (retired-backend notes).
pub fn keys_line() -> String {
    BACKENDS
        .iter()
        .map(|(key, _)| format!("{key}{}", recommend(key)))
        .collect::<Vec<_>>()
        .join(" / ")
}

fn provider(key: &str) -> Option<&'static Provider> {
    ANVIL_PROVIDERS.iter().find(|p| p.key == key)
}

/// An Anvil provider's display name; an unknown provider shows as its key.
pub fn provider_label(key: &str) -> &str {
    provider(key).map_or(key, |p| p.display)
}

/// A model id's display name under `provider`; an unknown id shows as itself.
pub fn model_label<'a>(provider_key: &str, id: &'a str) -> &'a str {
    provider(provider_key)
        .and_then(|p| p.models.iter().find(|m| m.id.eq_ignore_ascii_case(id)))
        .map_or(id, |m| m.display)
}

/// An effort's display name (`xhigh` -> `Extra`); an unknown one shows capitalized.
pub fn effort_label(effort: &str) -> String {
    if let Some((_, label)) = EFFORTS.iter().find(|(k, _)| *k == effort) {
        return (*label).to_owned();
    }
    let mut chars = effort.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

/// The name a provider shows: its `[provider_*] name`, else the table's display name, else its
/// key. Every renderer reads this, never the stored key.
pub fn provider_name(provider: &ConfigProvider) -> &str {
    provider
        .display
        .as_deref()
        .unwrap_or_else(|| provider_label(&provider.name))
}

/// The name a profile's model shows: its `[profile_*] name`, else the table's model display name,
/// else the wire id.
pub fn model_name<'a>(provider: &'a ConfigProvider, profile: &'a Profile) -> &'a str {
    profile
        .display
        .as_deref()
        .unwrap_or_else(|| model_label(&provider.name, &profile.model))
}

/// `Claude · Opus 5.5`: an Anvil profile's provider and model display names, both read through
/// [`provider_name`] / [`model_name`] so a config `name` wins.
pub fn resolved_label(provider: &ConfigProvider, profile: &Profile) -> String {
    format!(
        "{}{}{}",
        provider_name(provider),
        crate::profiles::LABEL_SEP,
        model_name(provider, profile)
    )
}

/// A provider's place in display order; unknown providers after every known one.
pub fn provider_rank(key: &str) -> usize {
    ANVIL_PROVIDERS
        .iter()
        .position(|p| p.key == key)
        .unwrap_or(ANVIL_PROVIDERS.len())
}

/// A model's place under its provider; unknown ids after every known one.
pub fn model_rank(provider_key: &str, id: &str) -> usize {
    provider(provider_key).map_or(usize::MAX, |p| {
        p.models
            .iter()
            .position(|m| m.id.eq_ignore_ascii_case(id))
            .unwrap_or(p.models.len())
    })
}
