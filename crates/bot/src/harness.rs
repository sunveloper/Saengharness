//! The `anvil` backend's pure half (the backend key was `harness`): the CLI argv, the `--json`
//! event stream to a reply, the stderr diagnostics and
//! the usage markers. The turn itself is `backends::harness_turn`. See docs/runner.md "Backends".

use std::path::Path;
use std::sync::LazyLock;

use common::llm::strip_think_scaffolding;
use regex::Regex;
use serde_json::Value;

use crate::cards::format_ask_user_block;
use crate::t;

/// Display name in replies, phases and the watchdog.
pub const DISPLAY_NAME: &str = "Anvil";
/// Session id every thread resumes: the file is `<session dir>/main.json`.
pub const SESSION_ID: &str = "main";
/// The agent a direct-mode turn runs (`crates/harness` `DEFAULT_AGENT`); an orchestrator-mode
/// turn runs `orchestrator` ([`crate::orchestrator::mode`]).
pub const AGENT: &str = "base3";

/// Env the harness reads the profile's base URL from (`crates/harness` `run::BASE_URL_ENV`).
pub const BASE_URL_ENV: &str = "SAENGHARNESS_LLM_BASE_URL";
/// Env for the profile's key (`run::API_KEY_ENV`); unset = no auth header.
pub const API_KEY_ENV: &str = "SAENGHARNESS_LLM_API_KEY";
/// Env for the profile's context window (`compact::CONTEXT_TOKENS_ENV`); unset = 400k.
pub const CONTEXT_TOKENS_ENV: &str = "SAENGHARNESS_CONTEXT_TOKENS";
/// Env for the profile's effort (`run::EFFORT_ENV`), sent as `reasoning_effort`; unset = none.
pub const EFFORT_ENV: &str = "SAENGHARNESS_LLM_EFFORT";
/// Env for the profile's output cap (`run::MAX_OUTPUT_TOKENS_ENV`), sent as `max_tokens`; unset =
/// the harness guard default.
pub const MAX_OUTPUT_TOKENS_ENV: &str = "SAENGHARNESS_MAX_OUTPUT_TOKENS";
/// Env for the profile's provider name (`run::PROVIDER_ENV`), named in unsupported-field warnings.
pub const PROVIDER_ENV: &str = "SAENGHARNESS_LLM_PROVIDER";
/// Env for the provider's extra request headers as JSON (`run::HEADERS_ENV`): the OpenCode
/// identity set of an [`crate::opencode_go`] provider; unset = none.
pub const HEADERS_ENV: &str = "SAENGHARNESS_LLM_HEADERS";
/// Base URL of the built-in `harness` profile.
pub const DEEPSEEK_BASE_URL: &str = "https://api.deepseek.com";

/// `anvil:<profile>`: an internal backend value (eval target, `[azdo] backend`,
/// `pending_jobs`) that runs that profile; bare `anvil` = the thread's profile.
pub const PROFILE_KEY_PREFIX: &str = "anvil:";
/// The backend key before the Anvil rename (owner 2026-11-05): read as [`crate::backends::ANVIL`]
/// (bare or with `:<profile>`), never written; the boot backfill rewrites stored rows
/// (`crate::MIGRATIONS`, last step). Keep the alias for at least one release.
pub const OLD_KEY: &str = "harness";
/// The profile a backend value names: `Some(None)` = bare `anvil` (or a blank `anvil:`),
/// `Some(Some(name))` = `anvil:<name>`, `None` = not this backend. The old `harness` /
/// `harness:<name>` ([`OLD_KEY`]) read the same.
pub fn backend_profile(backend: &str) -> Option<Option<&str>> {
    let rest = [crate::backends::ANVIL, OLD_KEY]
        .into_iter()
        .find_map(|key| backend.strip_prefix(key))?;
    if rest.is_empty() {
        return Some(None);
    }
    let name = rest.strip_prefix(':')?;
    Some(Some(name.trim()).filter(|n| !n.is_empty()))
}

/// `backend` with an old key ([`OLD_KEY`], [`crate::agy::OLD_KEY`]) replaced by the new one;
/// anything else unchanged.
pub fn canonical_key(backend: &str) -> String {
    match backend_profile(backend) {
        Some(None) => crate::backends::ANVIL.to_owned(),
        Some(Some(name)) => profile_backend(name),
        None if backend == crate::agy::OLD_KEY => crate::model_resolve::AGY.to_owned(),
        None => backend.to_owned(),
    }
}

/// The backend value that runs profile `name`.
pub fn profile_backend(name: &str) -> String {
    format!("{PROFILE_KEY_PREFIX}{name}")
}

/// The profile env one turn hands the harness: base URL, key (`None` = no header), context
/// window (`None` = the harness default).
pub fn profile_env(
    base_url: &str,
    api_key: Option<&str>,
    context_tokens: Option<i64>,
) -> Vec<(String, String)> {
    let mut env = vec![(BASE_URL_ENV.to_string(), base_url.to_string())];
    env.extend(api_key.map(|k| (API_KEY_ENV.to_string(), k.to_string())));
    env.extend(context_tokens.map(|n| (CONTEXT_TOKENS_ENV.to_string(), n.to_string())));
    env
}

/// The harness's window when a profile sets no `context_tokens` (`crates/harness`
/// `compact::DEFAULT_CONTEXT_TOKENS`; the bot never links the harness crate).
pub const DEFAULT_CONTEXT_TOKENS: i64 = 400_000;
/// Share of the window [`rollover_threshold`] rolls over at when `[anvil] rollover_tokens`
/// is 0 (owner 2026-11-03).
pub const ROLLOVER_SHARE: f64 = 0.8;

/// The rollover size of a turn: `setting` when it is not 0 (`< 0` = never), else
/// [`ROLLOVER_SHARE`] of `context_tokens` (unset = [`DEFAULT_CONTEXT_TOKENS`]), whole thousands.
pub fn rollover_threshold(setting: i64, context_tokens: Option<i64>) -> i64 {
    if setting != 0 {
        return setting;
    }
    let window = context_tokens.unwrap_or(DEFAULT_CONTEXT_TOKENS) as f64;
    ((window * ROLLOVER_SHARE / 1000.0).round() as i64).max(1) * 1000
}

/// Env the harness `agent` tool reads its profiles from (`crates/harness`
/// `tools::agents::PROFILES_ENV`).
pub const AGENT_PROFILES_ENV: &str = "SAENGHARNESS_AGENT_PROFILES";
/// Env with the profile key this thread's turn runs: the orchestrator's sub-agent ceiling
/// (`tools::agents::PARENT_PROFILE_ENV`; docs/designs/sub-agent-model-selection.md).
pub const AGENT_PARENT_PROFILE_ENV: &str = "SAENGHARNESS_AGENT_PARENT_PROFILE";
/// Env with the sub-agent rules payload the turn writes beside the session
/// (`<session dir>/sub_agent_rules.md`: `Rules::sub_agent_text`, the child's own rules, not the
/// main thread's prime). A sub-agent never sees the new-thread fold, so every `agent` child
/// inherits this file and fences it into its own system prompt (`crates/harness`
/// `prompt::RULES_FILE_ENV`).
pub const BACKEND_RULES_FILE_ENV: &str = "SAENGHARNESS_BACKEND_RULES_FILE";
/// Env with the path of the thread's model system prompt file, written per turn beside the
/// session (`system_prompts::TURN_FILE`); a new top-level harness session puts its text first in
/// the system message (`crates/harness` `prompt::SYSTEM_PROMPT_FILE_ENV`). Unset = no file.
pub const SYSTEM_PROMPT_FILE_ENV: &str = "SAENGHARNESS_SYSTEM_PROMPT_FILE";
/// Env with the browser sub-agent's allowlist (`[browser] allowed_domains` csv;
/// `tools::browser::ALLOWED_DOMAINS_ENV`). Empty = deny all.
pub const BROWSER_ALLOWED_DOMAINS_ENV: &str = "SAENGHARNESS_BROWSER_ALLOWED_DOMAINS";
/// Env with the browser sub-agent's DevToolsActivePort path (`[browser] active_port`;
/// `tools::browser::ACTIVE_PORT_ENV`). Empty = Chrome's default user-data dir.
pub const BROWSER_ACTIVE_PORT_ENV: &str = "SAENGHARNESS_BROWSER_ACTIVE_PORT";
/// Env: `1` = the browser tool starts Chrome itself when no DevTools port answers
/// (`[browser] launch`).
pub const BROWSER_LAUNCH_ENV: &str = "SAENGHARNESS_BROWSER_LAUNCH";
/// Env with the Chrome executable for that launch (`[browser] chrome_path`); empty = search the
/// platform default locations.
pub const BROWSER_CHROME_ENV: &str = "SAENGHARNESS_BROWSER_CHROME";
/// Env with the launched Chrome's profile dir (`[browser] profile_dir`); empty in the config means
/// `<data>/browser-profile`, which the bot always sends.
pub const BROWSER_PROFILE_ENV: &str = "SAENGHARNESS_BROWSER_PROFILE";
/// Env: `1` = the bot's own Chrome only (`[browser] own_chrome`; `tools::browser::OWN_ENV`).
pub const BROWSER_OWN_ENV: &str = "SAENGHARNESS_BROWSER_OWN";
/// Env with the transport choice (`[browser] transport`: auto/bsk/cdp; `tools::browser::
/// TRANSPORT_ENV`).
pub const BROWSER_TRANSPORT_ENV: &str = "SAENGHARNESS_BROWSER_TRANSPORT";
/// Env with the Lightpanda launcher (`[browser] lightpanda_command`; `tools::browser::LIGHTPANDA_ENV`).
pub const BROWSER_LIGHTPANDA_ENV: &str = "SAENGHARNESS_BROWSER_LIGHTPANDA";
/// Env with Lightpanda's CDP port (`[browser] lightpanda_port`; `tools::browser::LIGHTPANDA_PORT_ENV`).
pub const BROWSER_LIGHTPANDA_PORT_ENV: &str = "SAENGHARNESS_BROWSER_LIGHTPANDA_PORT";
/// Extra skill dirs for the harness `skill` tool (`skills::harness_dirs`; `harness::skills::
/// EXTRA_DIRS_ENV`).
pub const SKILL_DIRS_ENV: &str = "SAENGHARNESS_SKILL_DIRS";
/// Dir of the orchestrator role rule file overrides, `<data>/roles` (`crates/harness`
/// `roles::DIR_ENV`; docs/orchestrator.md#roles).
pub const ROLES_DIR_ENV: &str = "SAENGHARNESS_ROLES_DIR";
/// Floor of both strike limits (`harness::policy_guard::STRIKE_FLOOR`; the bot does not depend on
/// the harness crate, so the number is named here too, design orchestrator-open-shell D1).
pub const STRIKE_FLOOR: u32 = 7;
/// `[orchestrator] strikes_before_owner` (`harness::policy_guard::STRIKES_ENV`, O.M4).
pub const POLICY_STRIKES_ENV: &str = "SAENGHARNESS_POLICY_STRIKES";
/// `[orchestrator] child_strikes` (`harness::policy_guard::CHILD_STRIKES_ENV`): a role child's
/// guard refusals before it stops.
pub const POLICY_CHILD_STRIKES_ENV: &str = "SAENGHARNESS_POLICY_CHILD_STRIKES";
/// `1`/`0` = `[orchestrator] soft_block`: a refusal below the limit lets the turn go on
/// (`harness::policy_guard`, docs/designs/anvil-soft-block-and-approval.md).
pub const POLICY_SOFT_ENV: &str = "SAENGHARNESS_POLICY_SOFT";
/// `[orchestrator] merge_main` (`ask|auto|never`; `harness::tools::merge`, D3 reads it).
pub const ORCH_MERGE_MAIN_ENV: &str = "SAENGHARNESS_ORCH_MERGE_MAIN";
/// `[orchestrator] main_only_repos` matched the thread's repo (`1`/`0`;
/// `harness::tools::merge::MAIN_ONLY_ENV`, design main-only-repos D1).
pub const ORCH_MAIN_ONLY_ENV: &str = "SAENGHARNESS_ORCH_MAIN_ONLY";
/// The raw `[orchestrator] main_only_repos` entries, newline-joined: the harness refuses an
/// `add_repo` of one of them (`harness::tools::merge::MAIN_ONLY_REPOS_ENV`, D1).
pub const ORCH_MAIN_ONLY_REPOS_ENV: &str = "SAENGHARNESS_ORCH_MAIN_ONLY_REPOS";
/// `[orchestrator] post_diff` (`harness::shell_guard::POST_DIFF_ENV`, O.M3).
pub const POLICY_POST_DIFF_ENV: &str = "SAENGHARNESS_POLICY_POST_DIFF";
/// `[orchestrator] digest_chars` (`harness::tools::notebook::DIGEST_CHARS_ENV`, O.M5).
pub const NOTEBOOK_DIGEST_CHARS_ENV: &str = "SAENGHARNESS_NOTEBOOK_DIGEST_CHARS";
/// `[orchestrator] result_digest` `1|0` (`harness::brief::RESULT_DIGEST_ENV`): a role child's
/// result reaches the orchestrator as a digest.
pub const RESULT_DIGEST_ENV: &str = "SAENGHARNESS_RESULT_DIGEST";

/// `[orchestrator] merge_main` resolved: `ask` | `auto` | `never`; anything else reads `ask`
/// (WARN once).
pub fn merge_main(settings: &common::config::Settings) -> &'static str {
    let raw = settings.str(common::config::keys::ORCHESTRATOR_MERGE_MAIN);
    match raw.trim().to_lowercase().as_str() {
        "ask" => "ask",
        "auto" => "auto",
        "never" => "never",
        other => {
            static WARNED: std::sync::Once = std::sync::Once::new();
            WARNED.call_once(|| {
                tracing::warn!(
                    op = "orchestrator.config",
                    key = "orchestrator.merge_main",
                    value = other,
                    used = "ask",
                    "config: bad value, default used"
                )
            });
            "ask"
        }
    }
}

/// `[orchestrator] full_shell` `1|0` (`harness::shell_guard::FULL_SHELL_ENV`, design
/// unattended-run D1).
pub const ORCH_FULL_SHELL_ENV: &str = "SAENGHARNESS_ORCH_FULL_SHELL";
/// `[orchestrator] extra_repos_max` (`harness::tools::merge::EXTRA_REPOS_MAX_ENV`, D4).
pub const ORCH_EXTRA_REPOS_MAX_ENV: &str = "SAENGHARNESS_ORCH_EXTRA_REPOS_MAX";

/// The owner's merge answer `<branch>@<head>` (`harness::tools::merge::MERGE_APPROVED_ENV`).
pub const ORCH_MERGE_APPROVED_ENV: &str = "SAENGHARNESS_ORCH_MERGE_APPROVED";

/// The thread's workspace `in_place|worktree` (`harness::shell_guard::in_place`, design
/// thread-settings P0); every harness turn, orchestrator and base3.
pub const WORKSPACE_ENV: &str = "SAENGHARNESS_WORKSPACE";

/// The `[orchestrator]` settings every Anvil turn passes to the harness (docs/orchestrator.md),
/// plus the owner's merge approval of this session when one is stored (bot memory only), and the
/// thread's resolved `workspace` ([`crate::thread_settings::workspace`]).
pub fn orchestrator_env(
    settings: &common::config::Settings,
    session_dir: &std::path::Path,
    repo: Option<&std::path::Path>,
    workspace: crate::thread_settings::Workspace,
) -> Vec<(String, String)> {
    use common::config::keys;
    let mut env = vec![
        (WORKSPACE_ENV.to_string(), workspace.as_str().to_string()),
        (
            POLICY_STRIKES_ENV.to_string(),
            settings
                .int(
                    keys::ORCHESTRATOR_STRIKES_BEFORE_OWNER,
                    i64::from(STRIKE_FLOOR),
                    100,
                )
                .to_string(),
        ),
        (
            POLICY_CHILD_STRIKES_ENV.to_string(),
            settings
                .int(
                    keys::ORCHESTRATOR_CHILD_STRIKES,
                    i64::from(STRIKE_FLOOR),
                    100,
                )
                .to_string(),
        ),
        (
            POLICY_SOFT_ENV.to_string(),
            if settings.bool(keys::ORCHESTRATOR_SOFT_BLOCK) {
                "1"
            } else {
                "0"
            }
            .into(),
        ),
        (ORCH_MERGE_MAIN_ENV.to_string(), merge_main(settings).into()),
        (
            ORCH_FULL_SHELL_ENV.to_string(),
            if settings.bool(keys::ORCHESTRATOR_FULL_SHELL) {
                "1"
            } else {
                "0"
            }
            .into(),
        ),
        (
            ORCH_EXTRA_REPOS_MAX_ENV.to_string(),
            settings
                .int(keys::ORCHESTRATOR_EXTRA_REPOS_MAX, 1, 100)
                .to_string(),
        ),
        (
            common::worktree_gc::CLEANUP_ENV.to_string(),
            if settings.bool(keys::ORCHESTRATOR_WORKTREE_CLEANUP) {
                "1"
            } else {
                "0"
            }
            .into(),
        ),
        (
            POLICY_POST_DIFF_ENV.to_string(),
            settings.str(keys::ORCHESTRATOR_POST_DIFF),
        ),
        (
            NOTEBOOK_DIGEST_CHARS_ENV.to_string(),
            settings
                .int(keys::ORCHESTRATOR_DIGEST_CHARS, 200, 20_000)
                .to_string(),
        ),
        (
            RESULT_DIGEST_ENV.to_string(),
            if settings.bool(keys::ORCHESTRATOR_RESULT_DIGEST) {
                "1"
            } else {
                "0"
            }
            .into(),
        ),
    ];
    // `[orchestrator] main_only_repos`: the thread's repo marked (design main-only-repos D1; one
    // resolver).
    let main_only = repo.is_some_and(|repo| crate::orchestrator::phase::main_only(repo, settings));
    env.push((
        ORCH_MAIN_ONLY_ENV.to_string(),
        if main_only { "1" } else { "0" }.into(),
    ));
    // The harness cannot read the config: the raw entries let `add_repo` refuse a main-only extra
    // checkout (D1).
    env.push((
        ORCH_MAIN_ONLY_REPOS_ENV.to_string(),
        settings.list(keys::ORCHESTRATOR_MAIN_ONLY_REPOS).join("\n"),
    ));
    if let Some(approved) = crate::orchestrator::phase::merge_approval(session_dir) {
        tracing::info!(
            op = "orchestrator.merge_gate",
            approved,
            "orchestrator: merge approval passed to the turn"
        );
        env.push((ORCH_MERGE_APPROVED_ENV.to_string(), approved));
    }
    env
}

/// The `[efficiency]` settings every Anvil turn passes to the harness (`harness::efficiency::
/// Config::from_env`, docs/efficiency.md#wiring): `SAENGHARNESS_EFFICIENCY_<KEY>`. `ledger` stays
/// bot-side (it gates the `call_usage` rows only).
pub fn efficiency_env(settings: &common::config::Settings) -> Vec<(String, String)> {
    use common::config::keys;
    let flag = |on: bool| if on { "1" } else { "0" }.to_string();
    let count = |key| settings.int(key, 0, 10_000_000).to_string();
    [
        ("ENABLED", flag(settings.bool(keys::EFFICIENCY_ENABLED))),
        ("NORMALIZE", flag(settings.bool(keys::EFFICIENCY_NORMALIZE))),
        (
            "COLLAPSE_REPEATS",
            flag(settings.bool(keys::EFFICIENCY_COLLAPSE_REPEATS)),
        ),
        (
            "COMMAND_FILTERS",
            flag(settings.bool(keys::EFFICIENCY_COMMAND_FILTERS)),
        ),
        ("ELIDE_TOKENS", count(keys::EFFICIENCY_ELIDE_TOKENS)),
        ("ELIDE_HEAD_LINES", count(keys::EFFICIENCY_ELIDE_HEAD_LINES)),
        ("ELIDE_TAIL_LINES", count(keys::EFFICIENCY_ELIDE_TAIL_LINES)),
        (
            "ELIDE_NEEDLE_LINES",
            count(keys::EFFICIENCY_ELIDE_NEEDLE_LINES),
        ),
        (
            "READ_DEDUP",
            flag(settings.bool(keys::EFFICIENCY_READ_DEDUP)),
        ),
        ("LOOP_WARN", count(keys::EFFICIENCY_LOOP_WARN)),
        ("LOOP_STOP", count(keys::EFFICIENCY_LOOP_STOP)),
    ]
    .into_iter()
    .map(|(name, value)| (format!("SAENGHARNESS_EFFICIENCY_{name}"), value))
    .collect()
}

/// Comma list of the ask-tier keys (`[anvil] approval_tools`; the harness tier check reads it).
pub const APPROVAL_TOOLS_ENV: &str = "SAENGHARNESS_APPROVAL_TOOLS";

/// The owner approval env of one Anvil turn (docs/designs/anvil-soft-block-and-approval.md):
/// `grants` from `approval_card::turn_grants`, `attended` only for an owner or `!browser` turn
/// (`kind` `None` = a side turn with no marker: unattended), the wait and the ask-tier list.
/// `mode` = the turn's resolved agent mode: an orchestrator run on an owner message uses
/// `unattended` while `[orchestrator] bypass_approval_wait` is on (default; design
/// task-unattended-approvals D1 — it stops the wait, it grants nothing).
pub fn approval_env(
    settings: &common::config::Settings,
    grants: &[String],
    kind: Option<crate::dispatch::TurnKind>,
    mode: crate::orchestrator::Mode,
    owner_prompt: &str,
) -> Vec<(String, String)> {
    use crate::dispatch::TurnKind;
    use common::approval;
    use common::config::keys;
    #[allow(clippy::cast_possible_wrap)]
    let (min, max) = (
        approval::TIMEOUT_MIN_S as i64,
        approval::TIMEOUT_MAX_S as i64,
    );
    let bypass = mode == crate::orchestrator::Mode::Orchestrator
        && kind == Some(TurnKind::Owner)
        && settings.bool(keys::ORCHESTRATOR_BYPASS_APPROVAL_WAIT);
    let approval_mode = if !bypass && matches!(kind, Some(TurnKind::Owner | TurnKind::Browser)) {
        "attended"
    } else {
        "unattended"
    };
    // Kinds the owner's message orders still raise a card in the unattended turn (design
    // owner-ordered-approval); the words grant nothing.
    let ordered = bypass.then(|| common::rule_hook::ordered_kinds(owner_prompt).join(","));
    if bypass {
        tracing::info!(
            op = "orchestrator.approval",
            agent = mode.agent(),
            turn = ?kind,
            mode = approval_mode,
            key = "orchestrator.bypass_approval_wait",
            ordered = ordered.as_deref().unwrap_or(""),
            "orchestrator: approval mode switched"
        );
    }
    let grants = serde_json::to_string(grants).unwrap_or_else(|e| {
        tracing::error!(error = %e, next = "no grants this turn", "approval: grants not encoded");
        "[]".into()
    });
    let mut env = vec![
        (approval::TOOL_GRANTS_ENV.to_string(), grants),
        (
            approval::APPROVAL_MODE_ENV.to_string(),
            approval_mode.into(),
        ),
        (
            approval::APPROVAL_TIMEOUT_ENV.to_string(),
            settings
                .int(keys::ANVIL_APPROVAL_TIMEOUT_S, min, max)
                .to_string(),
        ),
        (
            approval::MODELS_TIMEOUT_ENV.to_string(),
            settings
                .int(keys::ANVIL_MODELS_CARD_TIMEOUT_S, min, max)
                .to_string(),
        ),
        (
            APPROVAL_TOOLS_ENV.to_string(),
            settings.str(keys::ANVIL_APPROVAL_TOOLS),
        ),
    ];
    if let Some(list) = ordered {
        env.push((approval::ORDERED_KINDS_ENV.to_string(), list));
    }
    env
}
/// `1` = `[browser] headless_first` (`tools::browser::HEADLESS_FIRST_ENV`).
pub const BROWSER_HEADLESS_FIRST_ENV: &str = "SAENGHARNESS_BROWSER_HEADLESS_FIRST";
/// Env with the Moli executable (`[browser] moli_path`; `tools::browser::MOLI_ENV`); empty = search.
pub const BROWSER_MOLI_ENV: &str = "SAENGHARNESS_BROWSER_MOLI";
/// Env with Moli's CDP port (`[browser] moli_port`; `tools::browser::MOLI_PORT_ENV`).
pub const BROWSER_MOLI_PORT_ENV: &str = "SAENGHARNESS_BROWSER_MOLI_PORT";
/// `1` = a `!browser --lite` turn: Moli for this task (`tools::browser::LITE_ENV`).
pub const BROWSER_LITE_ENV: &str = "SAENGHARNESS_BROWSER_LITE";
/// Env with the bsk executable (`[browser] bsk_path`; `tools::browser::BSK_ENV`); empty = search.
pub const BROWSER_BSK_ENV: &str = "SAENGHARNESS_BROWSER_BSK";
/// `1` = the bot supervises the bsk daemon (`[browser] bsk_daemon`; `tools::browser::
/// BSK_DAEMON_ENV`).
pub const BROWSER_BSK_DAEMON_ENV: &str = "SAENGHARNESS_BROWSER_BSK_DAEMON";

/// One sub-agent profile row of [`AGENT_PROFILES_ENV`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProfileRow {
    pub name: String,
    pub model: String,
    /// The env a turn on this profile gets (its own effort included).
    pub env: Vec<(String, String)>,
    /// The `[provider_*]` key.
    pub provider: String,
    /// The model's display name ([`crate::backend_taxonomy::model_name`]).
    pub display: String,
    pub tier: Option<u32>,
    /// [`crate::profiles::offered_efforts`] of the profile; empty = no effort dimension.
    pub efforts: Vec<String>,
}

impl ProfileRow {
    /// The row of resolved profile `r` with `env`.
    pub fn of(r: &crate::profiles::Resolved, env: Vec<(String, String)>) -> Self {
        Self {
            name: r.profile.name.clone(),
            model: r.profile.model.clone(),
            env,
            provider: r.provider.name.clone(),
            display: crate::backend_taxonomy::model_name(&r.provider, &r.profile).to_string(),
            tier: r.profile.tier,
            efforts: crate::profiles::offered_efforts(&r.provider, &r.profile.model)
                .into_iter()
                .map(str::to_string)
                .collect(),
        }
    }
}

/// [`AGENT_PROFILES_ENV`] for [`ProfileRow`]s: JSON `{"<name>": {"model", "env": {...},
/// "provider", "display", "tier": int|null, "efforts": [..]}}`.
pub fn agent_profiles_env(rows: &[ProfileRow]) -> (String, String) {
    let map: serde_json::Map<String, Value> = rows
        .iter()
        .map(|row| {
            let env: serde_json::Map<String, Value> = row
                .env
                .iter()
                .map(|(k, v)| (k.clone(), Value::from(v.as_str())))
                .collect();
            (
                row.name.clone(),
                serde_json::json!({
                    "model": row.model,
                    "env": env,
                    "provider": row.provider,
                    "display": row.display,
                    "tier": row.tier,
                    "efforts": row.efforts,
                }),
            )
        })
        .collect();
    (
        AGENT_PROFILES_ENV.to_string(),
        Value::Object(map).to_string(),
    )
}

/// The run produced no reply, no error and no question.
pub fn no_reply_mark() -> &'static str {
    t!(
        th: "⚠️ Anvil ไม่ส่งข้อความอะไรกลับมา",
        en: "⚠️ Anvil sent nothing back"
    )
}
/// On a question turn, how much of the streamed text stays above the final one-liner.
const ASK_CONTEXT_TAIL_CHARS: usize = 3000;
/// Stderr kept when nothing else explains an empty run.
const DIAGNOSTICS_TAIL_CHARS: usize = 1500;
pub(crate) const USAGE_MARK: &str = "SAENGHARNESS_USAGE ";
/// Reply prefix after the harness compacted mid-turn.
pub fn compact_notice_template() -> &'static str {
    t!(
        th: "🗜️ Anvil compact context แล้ว {count} ครั้ง (~{pre}k tokens) — รายละเอียดเก่าถูกสรุป",
        en: "🗜️ Anvil compacted the context {count} time(s) (~{pre}k tokens); older details were summarized"
    )
}
/// The logger's own line shape only: `[thinking]` is teed to stderr too and can quote the text.
static COMPACTION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?m)^\[[^\]\n]*\] \[harness:info\] Context compaction completed .*?"context_token_count":(\d+)"#)
        .unwrap()
});
const USAGE_LIVE_MARK: &str = "SAENGHARNESS_USAGE_LIVE ";
/// A reply holding this was cut off by the provider's stalled stream (the harness idle guard,
/// `common::llm::GuardTrip` idle text); the turn resumes once on the same session.
pub const IDLE_TIMEOUT_MARK: &str = common::llm::IDLE_TIMEOUT_PREFIX;
/// Wait before the idle-timeout retry.
pub const IDLE_RETRY_DELAY: std::time::Duration = std::time::Duration::from_secs(15);
/// Stdin of the idle-timeout retry.
pub const IDLE_RETRY_PROMPT: &str = "Your previous turn was cut off by a connection timeout mid-reply. Continue the task from where you stopped; do not redo finished steps.";
/// Reply prefix after the idle-timeout retry ran.
pub fn idle_retry_notice() -> &'static str {
    t!(
        th: "🔁 connection ค้าง — ลองใหม่อัตโนมัติ (1/1)",
        en: "🔁 Connection stalled; retrying automatically (1/1)"
    )
}

/// The input tokens of the run's last model call (the last [`USAGE_MARK`] line with a positive
/// `input`): the session size the next turn resumes with. `None` when no call reported one.
pub fn last_call_input(stderr: &str) -> Option<i64> {
    stderr
        .lines()
        .filter_map(|l| l.trim().strip_prefix(USAGE_MARK))
        // silent-ok: stderr lines that are not usage JSON are skipped by design
        .filter_map(|json| serde_json::from_str::<Value>(json).ok())
        .filter_map(|v| v.get("input").and_then(Value::as_i64))
        .rfind(|&n| n > 0)
}

/// The typed events of a `--json` stdout (other lines skipped).
fn events(stdout: &str) -> impl Iterator<Item = Value> + '_ {
    stdout
        .lines()
        // silent-ok: stdout lines that are not JSON events are skipped by design
        .filter_map(|l| serde_json::from_str::<Value>(l.trim()).ok())
        .filter(|e| e.get("type").and_then(Value::as_str).is_some())
}

fn kind(event: &Value) -> &str {
    event.get("type").and_then(Value::as_str).unwrap_or("")
}

/// The handoff run's summary: its final text reply without think blocks; `None` when the run
/// failed or replied nothing. A tool call is logged: the handoff prompt forbids tools.
pub fn handoff_summary(stdout: &str, job_id: &str) -> Option<String> {
    let mut summary = None;
    for event in events(stdout) {
        match kind(&event) {
            "tool_call" => {
                let tool = event.get("toolName").and_then(Value::as_str).unwrap_or("?");
                tracing::warn!(job_id, tool, "harness: handoff called a tool");
            }
            "run_result" => {
                let output = event.get("output");
                let text = output
                    .filter(|o| o.get("type").and_then(Value::as_str) == Some("text"))
                    .and_then(|o| o.get("text"))
                    .and_then(Value::as_str);
                summary = text.map(|t| strip_think_scaffolding(t).trim().to_string());
            }
            _ => {}
        }
    }
    summary.filter(|s| !s.is_empty())
}

/// The run's ask_user events, in order (the ask card's questions).
pub fn ask_events(stdout: &str) -> Vec<Value> {
    events(stdout).filter(|e| kind(e) == "ask_user").collect()
}

/// Max files one reply uploads (Discord's per-message cap).
pub const MAX_SENT_FILES: usize = 10;

/// The files the run's `send_file` events attached (the harness checked each `<send_file>`
/// block of the answer), in order, deduped, at most [`MAX_SENT_FILES`]: `(absolute path,
/// caption)`. An event without `bytes` is not a checked file and is skipped.
pub fn sent_files(stdout: &str) -> Vec<(String, String)> {
    let mut files: Vec<(String, String)> = Vec::new();
    for e in events(stdout).filter(|e| kind(e) == "send_file" && e.get("bytes").is_some()) {
        let Some(path) = e.get("path").and_then(Value::as_str) else {
            continue;
        };
        if files.len() < MAX_SENT_FILES && !files.iter().any(|(p, _)| p == path) {
            let caption = e.get("caption").and_then(Value::as_str).unwrap_or_default(); // silent-ok: caption is optional
            files.push((path.to_string(), caption.trim().to_string()));
        }
    }
    files
}

/// `_recover_from_degenerate_reply`'s notice; the turn has armed `--force-new` already.
pub fn degenerate_notice(display: &str) -> String {
    t!(
        th: format!(
            "⚠️ {display} ตอบกลับมาเป็นข้อความซ้ำวนไม่มีความหมาย (model กำลัง collapse) — รีเซ็ต session ให้อัตโนมัติแล้ว ลองส่งข้อความใหม่อีกครั้ง"
        ),
        en: format!(
            "⚠️ {display} replied with meaningless repeated text (the model is collapsing); the session was reset automatically, please send your message again"
        )
    )
}

/// A collapsed model: the reply repeats one char, or the run never streamed text and its
/// reasoning repeats one char (a collapse can burn the whole run inside reasoning).
pub fn collapsed(stdout: &str, reply: &str) -> bool {
    use crate::runner::looks_degenerate;
    if looks_degenerate(reply) {
        return true;
    }
    let mut reasoning = String::new();
    for event in events(stdout) {
        match kind(&event) {
            "text" => return false,
            "reasoning_chunk" => {
                reasoning.push_str(event.get("chunk").and_then(Value::as_str).unwrap_or(""));
            }
            _ => {}
        }
    }
    looks_degenerate(&reasoning)
}

/// `saengharness harness run …` args (the prompt goes on stdin). `--read-allow-all` on every turn
/// (owner 2026-11-16, gate B: the gitignore guard hid files the model needed; the harness keeps
/// the `.env` secret rule and the 10 MB cap; sub-agents inherit the flag): docs/harness.md#tools.
/// `agent` = [`crate::orchestrator::Mode::agent`] of the thread.
pub fn argv(
    session_dir: &Path,
    agent: &str,
    model: &str,
    cwd: Option<&Path>,
    force_new: bool,
) -> Vec<String> {
    let mut args: Vec<String> = ["harness", "run", "--headless", "--session-id", SESSION_ID]
        .map(String::from)
        .into();
    args.extend([
        "--session-dir".into(),
        session_dir.to_string_lossy().into_owned(),
        "--agent".into(),
        agent.into(),
        "--json".into(),
        "--read-allow-all".into(),
        "--model".into(),
        model.into(),
    ]);
    if let Some(dir) = cwd {
        args.extend(["--cwd".into(), dir.to_string_lossy().into_owned()]);
    }
    if force_new {
        args.push("--force-new".into());
    }
    args
}

/// The harness's sub-agent depth env (`harness::tools::agents::DEPTH_ENV`): a child gets no agent tools.
pub const CHILD_DEPTH_ENV: &str = "SAENGHARNESS_AGENT_DEPTH";
/// The parent's git toplevel a child's edit tools refuse (`worktree::PARENT_TREE_ENV`).
pub const CHILD_PARENT_TREE_ENV: &str = "SAENGHARNESS_AGENT_PARENT_TREE";

/// What one child feedback ask runs: [`child_ask_plan`]'s output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChildAsk {
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    /// The run's `--cwd`; `None` = neither the child's nor the thread's repo exists.
    pub cwd: Option<std::path::PathBuf>,
    /// The `--model` the run gets.
    pub model: String,
}

/// The profile a child feedback ask runs: `profile` (the child's `agent.json`) as the sub-agent
/// resolver reads it, at `effort` (its `agent.json` `effort`) when present
/// ([`crate::profiles::with_effort`]); empty = the thread's own ([`crate::profiles::profile_for`]
/// on `session_dir` with `default`). `Err` = the reason (file unreadable, profile no longer
/// offered).
pub fn resolve_child_profile(
    config_file: &Path,
    session_dir: &Path,
    default: &str,
    profile: &str,
    effort: Option<&str>,
) -> Result<crate::profiles::Resolved, String> {
    if profile.is_empty() {
        return crate::profiles::profile_for(config_file, session_dir, None, default);
    }
    let catalog = common::config::profiles::read(config_file).map_err(|e| e.to_string())?;
    crate::profiles::sub_agent_profile(&catalog, profile)
        .map(|r| crate::profiles::with_effort(r, effort))
        .ok_or_else(|| format!("profile \"{profile}\" is no longer offered"))
}

/// Argv, env and cwd of one feedback ask of `child` (docs/llm-feedback.md#sub-agents): the argv of
/// [`argv`] on the child's own dir and role plus `--read-only`; `profile_env` (the resolved
/// profile's env) then log level, depth 1, the parent tree when the child has one, skill dirs,
/// roles dir, and the sub-agent rules file when `session_dir` holds it. Model = the child's, else
/// `profile_model`. cwd = the child's when that dir exists, else `pending_repo` when it exists.
/// Only reads the file system for those three existence checks.
pub fn child_ask_plan(
    profile_env: Vec<(String, String)>,
    profile_model: &str,
    child: &crate::llm_feedback::Child,
    data_dir: &Path,
    session_dir: &Path,
    pending_repo: Option<&str>,
    log_level: &str,
) -> ChildAsk {
    let mut env = profile_env;
    env.push(("HARNESS_LOG_LEVEL".to_string(), log_level.to_string()));
    env.push((CHILD_DEPTH_ENV.to_string(), "1".to_string()));
    env.extend(
        child
            .parent_tree
            .iter()
            .map(|tree| (CHILD_PARENT_TREE_ENV.to_string(), tree.clone())),
    );
    match std::env::join_paths(crate::skills::harness_dirs(data_dir)) {
        Ok(dirs) => env.push((
            SKILL_DIRS_ENV.to_string(),
            dirs.to_string_lossy().into_owned(),
        )),
        Err(error) => {
            tracing::warn!(dir = %data_dir.display(), %error, "harness: skill dirs not passed to the feedback child")
        }
    }
    env.push((
        ROLES_DIR_ENV.to_string(),
        data_dir.join("roles").to_string_lossy().into_owned(),
    ));
    let rules_file = session_dir.join(crate::session::rules::SUB_AGENT_FILE);
    if rules_file.is_file() {
        env.push((
            BACKEND_RULES_FILE_ENV.to_string(),
            rules_file.to_string_lossy().into_owned(),
        ));
    }
    let cwd = child
        .cwd
        .as_deref()
        .map(Path::new)
        .filter(|p| p.is_dir())
        .map(Path::to_path_buf)
        .or_else(|| {
            pending_repo
                .map(std::path::PathBuf::from)
                .filter(|p| p.is_dir())
        });
    let model = if child.model.is_empty() {
        profile_model.to_string()
    } else {
        child.model.clone()
    };
    let mut args = argv(&child.dir, &child.role, &model, cwd.as_deref(), false);
    args.push("--read-only".into());
    ChildAsk {
        args,
        env,
        cwd,
        model,
    }
}

/// `saengharness harness compact` args for `!compact` (`crates/harness` `cli::run_compact`).
pub fn compact_argv(session_dir: &Path) -> Vec<String> {
    [
        "harness",
        "compact",
        "--session-id",
        SESSION_ID,
        "--session-dir",
    ]
    .map(String::from)
    .into_iter()
    .chain([session_dir.to_string_lossy().into_owned()])
    .collect()
}

/// The `compact_result` line of `saengharness harness compact` (counts 0 when absent).
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
pub struct CompactResult {
    pub status: String,
    #[serde(default)]
    pub tokens_before: u64,
    #[serde(default)]
    pub tokens_after: u64,
    #[serde(default)]
    pub messages_before: u64,
    #[serde(default)]
    pub messages_after: u64,
}

/// The last `compact_result` line in `stdout`; `None` = no such line (the caller logs it).
pub fn compact_result(stdout: &str) -> Option<CompactResult> {
    stdout
        .lines()
        .rev()
        // silent-ok: non-JSON lines are not the result line; a missing result is logged by the caller
        .filter_map(|line| serde_json::from_str::<Value>(line.trim()).ok())
        .find(|v| v["type"] == "compact_result")
        .and_then(|v| serde_json::from_value(v).ok()) // silent-ok: a malformed result line reads as none; the caller logs it
}

/// `!compact`'s reply for one [`CompactResult`].
pub fn compact_reply(r: &CompactResult) -> String {
    use crate::live_progress::thousands;
    let (before, after) = (thousands(r.tokens_before), thousands(r.tokens_after));
    let (m_before, m_after) = (r.messages_before, r.messages_after);
    match r.status.as_str() {
        "compacted" => t!(
            th: format!("🗜️ compact แล้ว: ~{before} → ~{after} tokens ({m_before} → {m_after} messages) — รายละเอียดเก่าถูกสรุป ข้อความถัดไปเริ่มจากประวัติที่ compact แล้ว"),
            en: format!("🗜️ Compacted: ~{before} → ~{after} tokens ({m_before} → {m_after} messages); older details were summarized, the next message starts from the compacted history")
        ),
        "unchanged" => t!(
            th: format!("ℹ️ ประวัติเล็กอยู่แล้ว (~{before} tokens, {m_before} messages) — ไม่ได้แก้"),
            en: format!("ℹ️ The history is already small (~{before} tokens, {m_before} messages); left as is")
        ),
        _ => t!(
            th: "ℹ️ เธรดนี้ยังไม่มี session ของ Anvil ให้ compact",
            en: "ℹ️ This thread has no Anvil session to compact yet"
        )
        .to_string(),
    }
}

/// The reply for one run: the run_result's final text (think blocks stripped; a question turn
/// keeps a tail of the streamed text plus the ask block), else the streamed text, else the error
/// events, else the ask block, else raw stdout when it never was an event stream, else
/// [`no_reply_mark`] with the stderr diagnostics. Unsupported-field warnings (`error` events,
/// source [`UNSUPPORTED_SOURCE`]) go above whichever reply wins, one per line.
pub fn parse_result(stdout: &str, stderr: &str) -> String {
    let notes: Vec<String> = stdout
        .lines()
        // silent-ok: non-JSON lines are plain stdout; parse_reply handles them.
        .filter_map(|line| serde_json::from_str::<Value>(line.trim()).ok())
        .filter(|e| e["type"] == "error" && e["source"] == UNSUPPORTED_SOURCE)
        .filter_map(|e| e["message"].as_str().map(str::to_string))
        .collect();
    let reply = parse_reply(stdout, stderr);
    if notes.is_empty() {
        reply
    } else {
        format!("{}\n\n{reply}", notes.join("\n"))
    }
}

/// The `kind` of the run_result's error output (`"auth"` = the provider rejected the key,
/// docs/designs/llm-auth-expired.md D2); `None` for a text result or an untagged error.
pub fn result_kind(stdout: &str) -> Option<String> {
    stdout
        .lines()
        // silent-ok: non-JSON lines are not the result line
        .filter_map(|line| serde_json::from_str::<Value>(line.trim()).ok())
        .filter(|v| v["type"] == "run_result")
        .next_back()
        .and_then(|v| v["output"]["kind"].as_str().map(str::to_owned))
}

/// `error` event source of a harness unsupported-field warning (`run::UNSUPPORTED_SOURCE`).
pub const UNSUPPORTED_SOURCE: &str = "unsupported";

fn parse_reply(stdout: &str, stderr: &str) -> String {
    let mut texts = Vec::new();
    let mut errors = Vec::new();
    let mut asks = Vec::new();
    let mut run_result: Option<Value> = None;
    let mut saw_event = false;
    for line in stdout.lines() {
        let Ok(event) = serde_json::from_str::<Value>(line.trim()) else {
            continue;
        };
        let Some(kind) = event.get("type").and_then(Value::as_str) else {
            continue;
        };
        // Only typed objects are events: a plain reply can carry bare JSON lines (chips).
        saw_event = true;
        let field = |name| {
            event
                .get(name)
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string()
        };
        match kind {
            "text" => texts.push(field("text")),
            "error" if event["source"] != UNSUPPORTED_SOURCE => errors.push(field("message")),
            "ask_user" => asks.push(event.clone()),
            "run_result" => run_result = Some(event.clone()),
            _ => {}
        }
    }
    let ask_block = format_ask_user_block(&asks);
    let with_ask = |text: String| {
        if ask_block.is_empty() {
            text
        } else {
            format!("{text}\n\n{ask_block}")
        }
    };
    if let Some(output) = run_result.as_ref().and_then(|r| r.get("output")) {
        let str_of = |name| output.get(name).and_then(Value::as_str);
        match str_of("type") {
            Some("error") => {
                let msg = str_of("message")
                    .filter(|m| !m.is_empty())
                    .unwrap_or("agent run failed");
                return format!("⚠️ {DISPLAY_NAME} error: {msg}");
            }
            Some("text") => {
                // The final reply, never the joined stream: mid-turn text can echo whole files.
                let mut result = strip_think_scaffolding(str_of("text").unwrap_or(""))
                    .trim()
                    .to_string();
                // A marker-only final reply (job 99ed2fe2: answer text, then a tool call, then
                // the marker) carries no content — the reply lives in the earlier texts. Same
                // capped context tail as an ask turn; the pipeline strips the marker lines.
                if (!asks.is_empty() || marker_only(&result)) && !texts.is_empty() {
                    let turn = strip_think_scaffolding(&texts.join("\n"))
                        .trim()
                        .to_string();
                    if !turn.is_empty() {
                        let tail = tail_chars(&turn, ASK_CONTEXT_TAIL_CHARS);
                        result = if tail.ends_with(&result) {
                            tail.to_string()
                        } else {
                            format!("{tail}\n\n{result}")
                        };
                    }
                }
                if !result.is_empty() || !ask_block.is_empty() {
                    return with_ask(result).trim_start().to_string();
                }
            }
            // Hard guard stop (exit 5): short line, not the no-reply mark + stderr dump; the
            // kill-switch card follows separately. Streamed text still wins below.
            Some("policy_violation") if texts.is_empty() => {
                let msg = str_of("message").unwrap_or("");
                return t!(
                    th: format!("⛔ {DISPLAY_NAME} หยุดเทิร์นนี้: {msg}"),
                    en: format!("⛔ {DISPLAY_NAME} stopped the turn: {msg}")
                );
            }
            _ => {}
        }
    }
    // A tool error retried to success still leaves an error event: the reply wins.
    if !texts.is_empty() {
        return with_ask(
            strip_think_scaffolding(&texts.join("\n"))
                .trim()
                .to_string(),
        );
    }
    if !errors.is_empty() {
        return format!("⚠️ {DISPLAY_NAME} error: {}", errors.join("; "));
    }
    if !ask_block.is_empty() {
        return ask_block;
    }
    // Raw stdout only when it never was an event stream: a run killed mid-reasoning leaves
    // thousands of reasoning_chunk lines.
    let raw = stdout.trim();
    if !raw.is_empty() && !saw_event {
        return raw.to_string();
    }
    let diagnostics = stderr_diagnostics(stderr);
    if diagnostics.is_empty() {
        no_reply_mark().to_string()
    } else {
        format!("{}: {diagnostics}", no_reply_mark())
    }
}

/// True when the text has content and every non-blank line is a host marker
/// (`SAENGHARNESS_GATE` / `SAENGHARNESS_GOAL` / `SAENGHARNESS_MEMORY` / `SAENGHARNESS_PREFERENCE` / `SAENGHARNESS_OBS`),
/// which the job pipeline strips: a reply made only of them has no visible content. A marker
/// written as a tag counts too (`untag_markers`, the pipeline's first marker step).
fn marker_only(text: &str) -> bool {
    let text = memory::curated::untag_markers(text);
    let mut any = false;
    for line in text.lines().map(str::trim).filter(|line| !line.is_empty()) {
        if !line.starts_with("SAENGHARNESS_") {
            return false;
        }
        any = true;
    }
    any
}

/// Stderr worth showing for an empty run: no `[..] [harness:debug|info]` lines, no usage
/// markers; the last [`DIAGNOSTICS_TAIL_CHARS`] chars.
pub fn stderr_diagnostics(stderr: &str) -> String {
    let kept: Vec<&str> = stderr
        .lines()
        .map(|l| l.trim_end_matches('\r'))
        .filter(|l| {
            !l.starts_with(USAGE_MARK)
                && !l.starts_with(USAGE_LIVE_MARK)
                && !l.starts_with(crate::call_usage::EFFICIENCY_MARK)
                && !is_chatty(l)
        })
        .collect();
    tail_chars(kept.join("\n").trim(), DIAGNOSTICS_TAIL_CHARS).to_string()
}

fn is_chatty(line: &str) -> bool {
    line.strip_prefix('[')
        .and_then(|rest| rest.split_once("] "))
        .is_some_and(|(_, rest)| {
            rest.starts_with("[harness:debug]") || rest.starts_with("[harness:info]")
        })
}

use common::text::clip_tail as tail_chars;

/// Token totals of one run, summed over its `SAENGHARNESS_USAGE` lines (one per LLM call).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Usage {
    pub calls: u64,
    pub input: u64,
    pub output: u64,
    pub cache_hit: u64,
    /// Cache-write part of `input` (the cc endpoint's `cache_creation_tokens`).
    pub cache_write: u64,
    /// The largest single-call input (the budget bills `peak_input + output`).
    pub peak_input: u64,
}

/// The job summary's token buckets (`TurnUsage::from_harness`), cost unset; `None` = no marker.
pub fn turn_stats(u: &Usage) -> Option<crate::turn_usage::TurnStats> {
    (u.calls > 0).then(|| crate::turn_usage::TurnStats {
        tokens: crate::turn_usage::TurnUsage::from_harness(u).tokens,
        cost: None,
    })
}

/// Sums the per-call usage markers; live lines and malformed JSON are skipped.
pub fn usage_totals(stderr: &str) -> Usage {
    let mut u = Usage::default();
    for line in stderr.lines() {
        let Some(json) = line.trim().strip_prefix(USAGE_MARK) else {
            continue;
        };
        let Ok(v) = serde_json::from_str::<Value>(json) else {
            continue;
        };
        let n = |k| v.get(k).and_then(Value::as_u64).unwrap_or(0);
        u.calls += 1;
        u.input += n("input");
        u.peak_input = u.peak_input.max(n("input"));
        u.output += n("output");
        u.cache_hit += n("cache_hit");
        u.cache_write += n("cache_write");
    }
    u
}

/// [`compact_notice_template`] with the compaction count and the last pre-compact size in k; `None`
/// when the run never compacted.
pub fn compact_notice(stderr: &str) -> Option<String> {
    let sizes: Vec<u128> = COMPACTION
        .captures_iter(stderr)
        // silent-ok: non-numeric capture is skipped, notice uses the numeric ones
        .filter_map(|c| c[1].parse().ok())
        .collect();
    let last = *sizes.last()?;
    Some(
        compact_notice_template()
            .replace("{count}", &sizes.len().to_string())
            .replace(
                "{pre}",
                &crate::claude::stream::round_half_even_k(last).to_string(),
            ),
    )
}
