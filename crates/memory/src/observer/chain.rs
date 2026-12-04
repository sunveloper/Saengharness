//! The observer chain: claude haiku, then DeepSeek, then z.ai. A failing link is held (5 min,
//! 15 min on auth, none on context overflow) and the next one is tried; a malformed reply is
//! asked again once on the same link, then dropped.

use std::collections::HashMap;
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::Utc;
use common::config::Settings;
use common::config::keys;

use super::classify::{FailureKind, OutputClass, classify, failure_kind};
use super::mode::Mode;
use super::parse::{ParseResult, Parsed, parse_agent_xml};
use super::prompts::{
    OBS_PROMPT_FIELD_MAX_CHARS, ToolEvent, build_continuation_prompt, build_init_prompt,
    build_observation_prompt, build_summary_prompt, split_framing_prompt,
};

const HOLD: Duration = Duration::from_secs(5 * 60);
const AUTH_HOLD: Duration = Duration::from_secs(15 * 60);
const DEFAULT_MAX_OUTPUT_TOKENS: u32 = keys::MEMORY_OBSERVER_MAX_OUTPUT_TOKENS.default as u32;

/// Monotonic time source; tests swap in a fake.
pub trait Clock: Send + Sync {
    fn now(&self) -> Instant;
}

/// The real clock.
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Instant {
        Instant::now()
    }
}

/// One chain link.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LinkId {
    Claude,
    DeepSeek,
    Zai,
}

impl LinkId {
    /// Log / report name: the model the link runs.
    pub fn name(self) -> &'static str {
        match self {
            LinkId::Claude => "claude-haiku",
            LinkId::DeepSeek => "deepseek-flash",
            LinkId::Zai => "glm-5.3-flash",
        }
    }
}

/// A link call that produced no usable reply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkFailure {
    pub kind: FailureKind,
    pub message: String,
}

impl fmt::Display for LinkFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}: {}", self.kind, self.message)
    }
}

impl std::error::Error for LinkFailure {}

/// One model behind the chain: a system prompt plus one user turn in, raw text out.
pub trait Link: Send + Sync {
    fn id(&self) -> LinkId;
    fn call<'a>(
        &'a self,
        system: &'a str,
        user: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<String, LinkFailure>> + Send + 'a>>;
}

/// Observer knobs (`MEMORY_*`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObserverConfig {
    /// Tool names never observed (case-insensitive).
    pub skip_tools: Vec<String>,
    /// Per-call cap; a call past it counts as a transport failure.
    pub llm_timeout: Duration,
    /// Extra tries on a transport failure, same link.
    pub retries: u32,
    pub retry_delay: Duration,
    /// HTTP links' `max_tokens`.
    pub max_output_tokens: u32,
}

impl ObserverConfig {
    pub fn from_settings(settings: &Settings) -> Self {
        let timeout_ms = settings.int(keys::MEMORY_LLM_TIMEOUT_MS, 1_000, 3_600_000);
        Self {
            skip_tools: settings.list(keys::MEMORY_SKIP_TOOLS),
            llm_timeout: Duration::from_millis(timeout_ms as u64),
            retries: 2,
            retry_delay: Duration::from_secs(2),
            max_output_tokens: max_output_tokens(
                settings
                    .get(keys::MEMORY_OBSERVER_MAX_OUTPUT_TOKENS)
                    .as_deref(),
            ),
        }
    }
}

/// The worker's rule: digits only, 256..=1_000_000, else the default.
fn max_output_tokens(raw: Option<&str>) -> u32 {
    raw.filter(|r| !r.is_empty() && r.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|r| r.parse::<u32>().ok())
        .filter(|n| (256..=1_000_000).contains(n))
        .unwrap_or(DEFAULT_MAX_OUTPUT_TOKENS)
}

/// An HTTP link's endpoint, from settings.
#[derive(Clone)]
pub struct ChainSpec {
    pub link: LinkId,
    pub model: String,
    pub base_url: String,
    pub api_key: String,
}

impl fmt::Debug for ChainSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ChainSpec")
            .field("link", &self.link)
            .field("model", &self.model)
            .field("base_url", &self.base_url)
            .finish_non_exhaustive()
    }
}

/// The first `[provider_*]` with a key that matches `(name, host)`: `(base_url, api_key)`.
fn provider_link(
    catalog: &common::config::profiles::Catalog,
    matches: fn(&str, &str) -> bool,
) -> Option<(String, String)> {
    catalog.keyed(matches).map(|p| {
        let base = p.base_url.trim().trim_end_matches('/').to_string();
        (base, p.api_key.trim().to_string())
    })
}

/// HTTP links in chain order; a tier without an API key is left out. Keys come only from
/// `[provider_*]` sections: DeepSeek from a provider on `api.deepseek.com` (boot moves the
/// retired flat DeepSeek key there); z.ai from a provider on `*z.ai` or `[provider_zai]` (boot
/// moves the retired `[harness] openai_*` keys there, whatever their host).
pub fn chain_specs(settings: &Settings) -> Vec<ChainSpec> {
    let catalog = match common::config::profiles::read(settings.config_file()) {
        Ok(catalog) => catalog,
        Err(common::config::ConfigError::Io { source, .. })
            if source.kind() == std::io::ErrorKind::NotFound =>
        {
            common::config::profiles::Catalog::default()
        }
        Err(error) => {
            tracing::warn!(%error, "observer: provider sections unreadable, no HTTP tier");
            common::config::profiles::Catalog::default()
        }
    };
    let mut specs = Vec::new();
    if let Some((base_url, api_key)) = provider_link(&catalog, |_, h| {
        h == common::config::profiles::DEEPSEEK_HOST
    }) {
        specs.push(ChainSpec {
            link: LinkId::DeepSeek,
            model: LinkId::DeepSeek.name().to_string(),
            base_url,
            api_key,
        });
    }
    if let Some((base_url, api_key)) = provider_link(&catalog, |n, h| {
        h == "z.ai" || h.ends_with(".z.ai") || n == "zai"
    }) {
        specs.push(ChainSpec {
            link: LinkId::Zai,
            model: LinkId::Zai.name().to_string(),
            base_url,
            api_key,
        });
    }
    specs
}

/// One tool event to observe.
#[derive(Debug, Clone)]
pub struct ObserveRequest {
    pub user_prompt: String,
    /// 1 = first prompt of the session (init framing), else continuation framing.
    pub prompt_number: u32,
    pub prior_context: String,
    pub event: ToolEvent,
}

/// End-of-turn summary request.
#[derive(Debug, Clone)]
pub struct SummaryRequest {
    pub user_prompt: String,
    pub prompt_number: u32,
    pub prior_context: String,
    pub last_assistant_message: String,
}

/// What one observe / summarize call produced.
#[derive(Debug)]
pub enum Outcome {
    /// A valid reply of the asked kind and the link that gave it.
    Parsed { parsed: Parsed, link: LinkId },
    /// The link answered twice, both malformed: nothing stored.
    Dropped { link: LinkId, reason: String },
    /// The tool is on the skip list; no call made.
    SkippedTool,
}

#[derive(Debug, thiserror::Error)]
pub enum ObserverError {
    /// Every link failed or is held.
    #[error("observer: every link failed or is held ({} failed)", failures.len())]
    AllLinksFailed {
        failures: Vec<(LinkId, LinkFailure)>,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Want {
    Observations,
    Summary,
}

impl Want {
    fn label(self) -> &'static str {
        match self {
            Want::Observations => "observe",
            Want::Summary => "summarize",
        }
    }
}

/// The chain. No queue: one call at a time per caller.
pub struct Observer {
    links: Vec<Box<dyn Link>>,
    clock: Arc<dyn Clock>,
    config: ObserverConfig,
    holds: Mutex<HashMap<LinkId, Instant>>,
    mode: &'static Mode,
}

impl Observer {
    pub fn new(links: Vec<Box<dyn Link>>, clock: Arc<dyn Clock>, config: ObserverConfig) -> Self {
        Self {
            links,
            clock,
            config,
            holds: Mutex::new(HashMap::new()),
            mode: Mode::builtin(),
        }
    }

    /// When a held link comes back; `None` when it is not held.
    pub fn held_until(&self, link: LinkId) -> Option<Instant> {
        let until = *self
            .holds
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&link)?;
        (self.clock.now() < until).then_some(until)
    }

    /// Observe one tool event.
    pub async fn observe(&self, request: &ObserveRequest) -> Result<Outcome, ObserverError> {
        let tool = &request.event.tool_name;
        if self
            .config
            .skip_tools
            .iter()
            .any(|t| t.eq_ignore_ascii_case(tool))
        {
            tracing::debug!(tool = %tool, reason = "skip list", "observer: tool skipped");
            return Ok(Outcome::SkippedTool);
        }
        let (system, request_block) = self.framing(
            &request.user_prompt,
            &request.prior_context,
            request.prompt_number,
        );
        let user = |restate| {
            format!(
                "{request_block}\n\n{}",
                build_observation_prompt(&request.event, OBS_PROMPT_FIELD_MAX_CHARS, restate)
            )
        };
        self.run(&system, &user(false), &user(true), Want::Observations)
            .await
    }

    /// Summarize the end of a turn.
    pub async fn summarize(&self, request: &SummaryRequest) -> Result<Outcome, ObserverError> {
        let (system, request_block) = self.framing(
            &request.user_prompt,
            &request.prior_context,
            request.prompt_number,
        );
        let user = format!(
            "{request_block}\n\n{}",
            build_summary_prompt(self.mode, &request.last_assistant_message)
        );
        self.run(&system, &user, &user, Want::Summary).await
    }

    /// System instructions plus the request block that opens the user turn.
    fn framing(&self, user_prompt: &str, prior: &str, prompt_number: u32) -> (String, String) {
        let day = Utc::now().date_naive();
        let full = if prompt_number <= 1 {
            build_init_prompt(self.mode, user_prompt, prior, day)
        } else {
            build_continuation_prompt(self.mode, user_prompt, prior, day)
        };
        let split = split_framing_prompt(&full);
        // silent-ok: Option, no user request in the framing means an empty one
        (split.instructions, split.user_request.unwrap_or_default())
    }

    async fn run(
        &self,
        system: &str,
        user: &str,
        reask: &str,
        want: Want,
    ) -> Result<Outcome, ObserverError> {
        let started = self.clock.now();
        let mut failures = Vec::new();
        for link in &self.links {
            let id = link.id();
            if let Some(until) = self.held_until(id) {
                tracing::warn!(
                    link = id.name(),
                    reason = "held",
                    held_s = until.saturating_duration_since(self.clock.now()).as_secs(),
                    "observer: link skipped"
                );
                continue;
            }
            let text = match self.call(link.as_ref(), system, user).await {
                Ok(text) => text,
                Err(failure) => {
                    self.hold(id, &failure);
                    failures.push((id, failure));
                    continue;
                }
            };
            let first = match self.accept(&text, want) {
                Ok(parsed) => return Ok(self.parsed(want, parsed, id, started)),
                Err(reason) => reason,
            };
            tracing::warn!(
                link = id.name(),
                reason = first,
                len = text.len(),
                preview = %preview(&text),
                "observer: malformed reply, asking again"
            );
            let text = match self.call(link.as_ref(), system, reask).await {
                Ok(text) => text,
                Err(failure) => {
                    self.hold(id, &failure);
                    failures.push((id, failure));
                    continue;
                }
            };
            match self.accept(&text, want) {
                Ok(parsed) => return Ok(self.parsed(want, parsed, id, started)),
                Err(reason) => {
                    tracing::warn!(
                        step = want.label(),
                        link = id.name(),
                        reason,
                        len = text.len(),
                        preview = %preview(&text),
                        "observer: reply dropped"
                    );
                    return Ok(Outcome::Dropped {
                        link: id,
                        reason: reason.to_string(),
                    });
                }
            }
        }
        tracing::warn!(
            step = want.label(),
            count = failures.len(),
            outcome = "error",
            "observer: all links failed"
        );
        Err(ObserverError::AllLinksFailed { failures })
    }

    fn parsed(&self, want: Want, parsed: Parsed, link: LinkId, started: Instant) -> Outcome {
        tracing::info!(
            step = want.label(),
            link = link.name(),
            count = parsed.observations.len(),
            skipped = parsed.summary.as_ref().is_some_and(|s| s.skipped),
            ms = self
                .clock
                .now()
                .saturating_duration_since(started)
                .as_millis() as u64,
            outcome = "ok",
            "observer: reply parsed"
        );
        Outcome::Parsed { parsed, link }
    }

    /// One link call with timeout and transport retries; a prose reply naming a failure
    /// (auth, quota, ...) counts as that failure.
    async fn call(&self, link: &dyn Link, system: &str, user: &str) -> Result<String, LinkFailure> {
        let mut attempt = 0;
        loop {
            let result = match tokio::time::timeout(
                self.config.llm_timeout,
                link.call(system, user),
            )
            .await
            {
                // silent-ok: elapsed timeout becomes a Transport failure, retried and logged below
                Err(_) => Err(LinkFailure {
                    kind: FailureKind::Transport,
                    message: format!("timed out after {} ms", self.config.llm_timeout.as_millis()),
                }),
                Ok(Ok(text)) => match failure_kind(&text) {
                    Some(kind) => Err(LinkFailure {
                        kind,
                        message: text.trim().to_string(),
                    }),
                    None => Ok(text),
                },
                Ok(Err(failure)) => Err(failure),
            };
            match result {
                Err(f) if f.kind == FailureKind::Transport && attempt < self.config.retries => {
                    attempt += 1;
                    tracing::warn!(
                        link = link.id().name(),
                        attempt,
                        error = %preview(&f.message),
                        "observer: link retry"
                    );
                    tokio::time::sleep(self.config.retry_delay).await;
                }
                other => return other,
            }
        }
    }

    fn hold(&self, link: LinkId, failure: &LinkFailure) {
        let hold = match failure.kind {
            FailureKind::ContextOverflow => None,
            FailureKind::Auth => Some(AUTH_HOLD),
            _ => Some(HOLD),
        };
        tracing::warn!(
            link = link.name(),
            reason = ?failure.kind,
            hold_s = hold.map_or(0, |h| h.as_secs()),
            error = %preview(&failure.message),
            "observer: link failed, falling back"
        );
        if let Some(hold) = hold {
            self.holds
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(link, self.clock.now() + hold);
        }
    }

    /// A valid reply of the asked kind, else why not.
    fn accept(&self, text: &str, want: Want) -> Result<Parsed, &'static str> {
        match classify(text) {
            OutputClass::Idle => return Err("empty reply"),
            OutputClass::Prose => return Err("prose reply"),
            OutputClass::Xml => {}
        }
        let types: Vec<&str> = self.mode.types().iter().map(String::as_str).collect();
        let ParseResult::Valid(parsed) = parse_agent_xml(text, &types) else {
            return Err("unparseable xml");
        };
        let ok = match want {
            Want::Observations => {
                !parsed.observations.is_empty()
                    || parsed.summary.as_ref().is_some_and(|s| s.skipped)
            }
            Want::Summary => parsed.summary.is_some(),
        };
        if ok {
            Ok(parsed)
        } else {
            Err("wrong root tag")
        }
    }
}

/// At most 120 chars for a log field.
fn preview(text: &str) -> String {
    common::text::clip_chars(text, 120).to_owned()
}
