// From Codebuff (Apache-2.0), translated to Rust and modified; see docs/third-party-notices.md.
//! The HTTP client: provider presets, request retry, the SSE stream loop with runaway guards and
//! timeouts, and the non-stream call. Also the direct-provider presets and the AI SDK-style
//! retry (`retryWithExponentialBackoff`, `getRetryDelayInMs`).

use std::collections::VecDeque;
use std::error::Error;
use std::fmt;
use std::io;
use std::mem;
use std::time::{Duration, SystemTime};

use eventsource_stream::{Event, EventStreamError, Eventsource};
use futures_util::stream::{self, BoxStream, StreamExt};
use reqwest::header::{CONTENT_TYPE, HeaderName, HeaderValue};
use serde_json::{Map, Value};
use tokio::time::Instant;

use super::error::{
    ApiCallError, GuardTrip, LlmError, RetryReason, TimeoutKind, error_data, message_is_transient,
};
use super::guards::{ReasoningGuard, RepetitionConfig, RepetitionGuard};
use super::recovery::http_date_ms;
use super::response::{Decoder, Generation, StreamEvent, parse_generation};
use super::wire::{ChatRequest, build_body};

/// Body keys the client writes itself; `extra_body` may not set them.
const RESERVED_BODY_KEYS: [&str; 7] = [
    "model",
    "max_tokens",
    "messages",
    "tools",
    "tool_choice",
    "stream",
    "stream_options",
];
const INITIAL_RETRY_DELAY_MS: f64 = 2000.0;
const BACKOFF_FACTOR: f64 = 2.0;

/// One provider endpoint and model.
#[derive(Clone)]
pub struct ClientConfig {
    /// Full `/chat/completions` URL.
    pub url: String,
    /// Sent as `Authorization: Bearer`; `None` sends no header.
    pub api_key: Option<String>,
    pub model: String,
    /// Extra top-level keys for stream bodies (`extraBody`).
    pub extra_body: Option<Map<String, Value>>,
    /// Headers sent on every call on top of the client's own (provider identity headers, e.g.
    /// OpenCode Go's `x-opencode-session`); names print in Debug, values never do.
    pub headers: Vec<(String, String)>,
    pub guards: GuardLimits,
}

impl fmt::Debug for ClientConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClientConfig")
            .field("url", &self.url)
            .field("api_key", &self.api_key.as_ref().map(|_| "<redacted>"))
            .field("model", &self.model)
            .field("extra_body", &self.extra_body)
            .field(
                "headers",
                &self
                    .headers
                    .iter()
                    .map(|(name, _)| name)
                    .collect::<Vec<_>>(),
            )
            .field("guards", &self.guards)
            .finish()
    }
}

impl ClientConfig {
    /// Any OpenAI-compatible base URL (z.ai: `https://api.z.ai/api/paas/v4/`, DeepSeek:
    /// `https://api.deepseek.com`): `chat/completions` under it. A missing or blank key sends no
    /// auth header (llama.cpp).
    pub fn openai_compatible(
        base_url: &str,
        api_key: Option<String>,
        model: impl Into<String>,
    ) -> Result<Self, LlmError> {
        let base = format!("{}/", base_url.trim_end_matches('/'));
        Ok(Self {
            url: join_url(&base, "chat/completions")?,
            api_key: api_key.filter(|k| !k.trim().is_empty()),
            model: model.into(),
            extra_body: None,
            headers: Vec::new(),
            guards: GuardLimits::default(),
        })
    }
}

/// Runaway guards and limits; `enabled = false` drops every guard, timeout and default
/// `max_tokens`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GuardLimits {
    pub enabled: bool,
    /// Stream `max_tokens` when the call sets none.
    pub max_tokens: u32,
    /// Whole stream, connect and retries included.
    pub request_timeout: Duration,
    /// Longest stretch without output.
    pub idle_timeout: Duration,
    /// Reasoning chunks since the last text or tool call.
    pub reasoning_limit: u64,
    pub repetition: RepetitionConfig,
    /// Non-stream `max_tokens` when the call sets none.
    pub nonstream_max_tokens: u32,
    /// Whole non-stream call, retries included.
    pub nonstream_timeout: Duration,
    /// An idle trip logs WARN, not ERROR: the caller retries it (the bot's idle retry,
    /// [`Self::BOT_IDLE_RETRY_ENV`]). Other trips stay ERROR.
    pub idle_trip_warn: bool,
}

impl GuardLimits {
    /// Child env the bot sets to `1` on a harness run it will retry once when that run ends with
    /// the idle-timeout text (`harness_turn.rs`); with it, the idle trip and the give-up line log
    /// WARN, not ERROR (no webhook alert for a turn the bot recovers). Unset or else = ERROR.
    pub const BOT_IDLE_RETRY_ENV: &'static str = "SAENGHARNESS_BOT_IDLE_RETRY";
}

impl Default for GuardLimits {
    fn default() -> Self {
        Self {
            enabled: true,
            max_tokens: 131_072,
            request_timeout: Duration::from_secs(172_800),
            idle_timeout: Duration::from_secs(280),
            reasoning_limit: 262_144,
            repetition: RepetitionConfig::default(),
            nonstream_max_tokens: 131_072,
            nonstream_timeout: Duration::from_secs(172_800),
            idle_trip_warn: false,
        }
    }
}

/// Per-call settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CallOptions {
    /// Wins over the guard default; with guards off `None` sends no `max_tokens`.
    pub max_tokens: Option<u32>,
    /// Attempts after the first (AI SDK `maxRetries`).
    pub max_retries: u32,
}

impl Default for CallOptions {
    fn default() -> Self {
        Self {
            max_tokens: None,
            max_retries: 2,
        }
    }
}

/// Events of one call; an `Err` is always the last item.
pub type EventStream = BoxStream<'static, Result<StreamEvent, LlmError>>;

type SseStream = BoxStream<'static, Result<Event, EventStreamError<reqwest::Error>>>;

/// OpenAI-compatible chat client. Clones share one connection pool.
#[derive(Debug, Clone)]
pub struct LlmClient {
    config: ClientConfig,
    http: reqwest::Client,
}

impl LlmClient {
    pub fn new(config: ClientConfig) -> Result<Self, LlmError> {
        reqwest::Url::parse(&config.url)
            .map_err(|error| LlmError::Config(format!("url {:?}: {error}", config.url)))?;
        if let Some(key) = config
            .extra_body
            .iter()
            .flat_map(Map::keys)
            .find(|key| RESERVED_BODY_KEYS.contains(&key.as_str()))
        {
            return Err(LlmError::Config(format!("extra_body may not set {key:?}")));
        }
        for (name, value) in &config.headers {
            HeaderName::from_bytes(name.as_bytes()).map_err(|error| {
                LlmError::Config(format!("invalid header name {name:?}: {error}"))
            })?;
            HeaderValue::from_str(value).map_err(|error| {
                LlmError::Config(format!("invalid header value for {name:?}: {error}"))
            })?;
        }
        let http = reqwest::Client::builder()
            .user_agent(concat!("saengharness/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|error| LlmError::Config(error_chain(&error)))?;
        Ok(Self { config, http })
    }

    /// Optional top-level body keys this client sends (`extra_body`), e.g. `reasoning_effort`.
    pub fn extra_keys(&self) -> Vec<String> {
        self.config
            .extra_body
            .iter()
            .flat_map(Map::keys)
            .cloned()
            .collect()
    }

    /// The settings this client was built with.
    pub fn config(&self) -> &ClientConfig {
        &self.config
    }

    /// The same client minus `extra_body`; shares the connection pool.
    pub fn without_extra_body(&self) -> Self {
        let mut client = self.clone();
        client.config.extra_body = None;
        client
    }

    /// Streams one call. The connect is retried (`max_retries`); after that any failure ends
    /// the stream. With guards on, a trip or timeout ends it with [`LlmError::Guard`]; the
    /// timers start here, not at the first poll.
    pub fn stream(&self, request: &ChatRequest, options: CallOptions) -> EventStream {
        let guards = self.config.guards;
        let max_tokens = options
            .max_tokens
            .or(guards.enabled.then_some(guards.max_tokens));
        let body = match build_body(
            request,
            &self.config.model,
            max_tokens,
            true,
            self.config.extra_body.as_ref(),
        ) {
            Ok(body) => body,
            Err(error) => return stream::once(async move { Err(LlmError::Body(error)) }).boxed(),
        };
        tracing::info!(
            model = %self.config.model,
            max_tokens = ?max_tokens,
            guards = guards.enabled,
            "llm: stream"
        );
        let started = Instant::now();
        let mut state = StreamState {
            client: self.clone(),
            body,
            max_retries: options.max_retries,
            started,
            overall: guards
                .enabled
                .then(|| started.checked_add(guards.request_timeout))
                .flatten(),
            idle: None,
            phase: Phase::Connect,
            pending: VecDeque::new(),
            repetition: RepetitionGuard::new(guards.repetition),
            reasoning: ReasoningGuard::new(guards.reasoning_limit),
            yielded_content: false,
            yielded_tool_call: false,
            keepalive_count: 0,
        };
        state.reset_idle();
        stream::unfold(state, StreamState::advance).boxed()
    }

    /// One non-stream call (`doGenerate`), retried like the stream connect. With guards on,
    /// the whole call, retries included, is cut off at `nonstream_timeout`.
    pub async fn generate(
        &self,
        request: &ChatRequest,
        options: CallOptions,
    ) -> Result<Generation, LlmError> {
        let guards = self.config.guards;
        let max_tokens = options
            .max_tokens
            .or(guards.enabled.then_some(guards.nonstream_max_tokens));
        let body = build_body(request, &self.config.model, max_tokens, false, None)?;
        let body = body.as_slice();
        let call = with_retries(options.max_retries, move || self.generate_once(body));
        let started = Instant::now();
        let model = &self.config.model;
        let done = |result: Result<Generation, LlmError>| {
            match &result {
                Ok(_) => {
                    tracing::info!(%model, ms = millis(started.elapsed()), outcome = "ok", "llm: generate")
                }
                Err(e) => {
                    tracing::info!(%model, ms = millis(started.elapsed()), outcome = "error", error = %e, "llm: generate")
                }
            }
            result
        };
        if !guards.enabled {
            return done(call.await);
        }
        match tokio::time::timeout(guards.nonstream_timeout, call).await {
            Ok(result) => done(result),
            // silent-ok: timeout trip is logged by log_trip below and returned as LlmError::Guard
            Err(_) => {
                let trip = GuardTrip::Timeout {
                    kind: TimeoutKind::NonstreamOverall,
                    limit: guards.nonstream_timeout,
                };
                log_trip(&trip, 0, 0, started.elapsed(), &self.config.model, false);
                Err(LlmError::Guard(trip))
            }
        }
    }

    async fn generate_once(&self, body: &[u8]) -> Result<Generation, LlmError> {
        let response = self.send_once(body).await?;
        let status = response.status().as_u16();
        let text = response.text().await.map_err(|error| {
            let message = format!(
                "Failed to process successful response: {}",
                error_chain(&error)
            );
            LlmError::from(ApiCallError::new(message, &self.config.url, Some(status)))
        })?;
        parse_generation(&text, &self.config.url, status)
    }

    /// One POST; a non-2xx status becomes an `Api` error with the body and retry headers.
    async fn send_once(&self, body: &[u8]) -> Result<reqwest::Response, LlmError> {
        let mut request = self
            .http
            .post(self.config.url.as_str())
            .header(CONTENT_TYPE, "application/json")
            .body(body.to_vec());
        for (name, value) in &self.config.headers {
            request = request.header(name.as_str(), value.as_str());
        }
        if let Some(key) = &self.config.api_key {
            request = request.bearer_auth(key);
        }
        let response = request
            .send()
            .await
            .map_err(|error| transport_error(&error))?;
        if response.status().is_success() {
            return Ok(response);
        }
        Err(LlmError::from(api_error(response, &self.config.url).await))
    }
}

/// `createJsonErrorResponseHandler`: the error schema's `message`, else the status reason.
async fn api_error(response: reqwest::Response, url: &str) -> ApiCallError {
    let status = response.status();
    let header = |name: &str| {
        response
            .headers()
            .get(name)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned)
    };
    let retry_after_ms = header("retry-after-ms");
    let retry_after = header("retry-after");
    let text = response.text().await.unwrap_or_else(|e| {
        tracing::warn!(
            error = %e,
            status = status.as_u16(),
            reason = "error body unreadable, status reason used",
            "llm: api error body lost"
        );
        String::new()
    });
    let reason = status
        .canonical_reason()
        .map_or_else(|| format!("HTTP {}", status.as_u16()), str::to_owned);
    let message = if text.trim().is_empty() {
        reason
    } else {
        serde_json::from_str::<Value>(&text)
            .ok()
            .as_ref()
            .and_then(error_data)
            .and_then(|error| error.get("message"))
            .and_then(Value::as_str)
            .map_or(reason, str::to_owned)
    };
    let mut error = ApiCallError::new(message, url, Some(status.as_u16()))
        .with_retry_after(retry_after_ms, retry_after);
    error.response_body = Some(text);
    error
}

/// One stream's loop state, driven by [`stream::unfold`].
struct StreamState {
    client: LlmClient,
    body: Vec<u8>,
    max_retries: u32,
    started: Instant,
    /// `None` with guards off.
    overall: Option<Instant>,
    /// Pushed back by every output chunk; `None` with guards off.
    idle: Option<Instant>,
    phase: Phase,
    /// Items ready for the consumer; an `Err` is always the last.
    pending: VecDeque<Result<StreamEvent, LlmError>>,
    repetition: RepetitionGuard,
    reasoning: ReasoningGuard,
    yielded_content: bool,
    yielded_tool_call: bool,
    /// `event: ping` frames seen; each pushed the idle deadline back.
    keepalive_count: u64,
}

enum Phase {
    Connect,
    Read {
        events: SseStream,
        decoder: Box<Decoder>,
    },
    Done,
}

impl StreamState {
    async fn advance(mut self) -> Option<(Result<StreamEvent, LlmError>, Self)> {
        loop {
            if let Some(item) = self.pending.pop_front() {
                return Some((item, self));
            }
            match mem::replace(&mut self.phase, Phase::Done) {
                Phase::Done => return None,
                Phase::Connect => self.connect().await,
                Phase::Read { events, decoder } => self.read(events, decoder).await,
            }
        }
    }

    async fn connect(&mut self) {
        let attempt_started = std::time::Instant::now();
        let client = &self.client;
        let body = self.body.as_slice();
        let sent = race(
            self.overall,
            self.idle,
            with_retries(self.max_retries, move || client.send_once(body)),
        )
        .await;
        match sent {
            Err(kind) => self.timeout(kind),
            Ok(Err(error)) => self.fail(error),
            Ok(Ok(response)) => {
                self.reset_idle();
                self.phase = Phase::Read {
                    events: response.bytes_stream().eventsource().boxed(),
                    decoder: Box::new(Decoder::new(&self.client.config.url, attempt_started)),
                };
            }
        }
    }

    async fn read(&mut self, mut events: SseStream, mut decoder: Box<Decoder>) {
        match race(self.overall, self.idle, events.next()).await {
            Err(kind) => self.timeout(kind),
            Ok(None) => {
                if !self.apply(decoder.finish()) {
                    self.log_healthy();
                }
            }
            Ok(Some(Err(error))) => self.fail(sse_error(error)),
            // A keepalive (cc-api forwards Anthropic's `ping` while the model thinks silently):
            // proof the connection lives, not a chunk to decode.
            Ok(Some(Ok(event))) if event.event == "ping" => {
                self.keepalive_count += 1;
                self.reset_idle();
                self.phase = Phase::Read { events, decoder };
            }
            Ok(Some(Ok(event))) => match decoder.decode(&event.data, std::time::Instant::now()) {
                Err(error) => self.fail(error),
                Ok(decoded) => {
                    if decoded.active {
                        self.reset_idle();
                    }
                    if !self.apply(decoded.events) {
                        self.phase = Phase::Read { events, decoder };
                    }
                }
            },
        }
    }

    /// Queues `events` through the guards; true when one tripped (the stream ends after the
    /// tripping event).
    fn apply(&mut self, events: Vec<StreamEvent>) -> bool {
        let enabled = self.client.config.guards.enabled;
        for event in events {
            let trip = match &event {
                StreamEvent::Reasoning(text) if enabled => {
                    self.reasoning.add_reasoning_chunk();
                    self.repetition
                        .feed(text)
                        .map(GuardTrip::Repetition)
                        .or_else(|| self.reasoning.check().map(GuardTrip::Reasoning))
                }
                StreamEvent::Text(text) => {
                    self.yielded_content = true;
                    enabled
                        .then(|| {
                            self.reasoning.mark_content_or_tool_call();
                            self.repetition.feed(text).map(GuardTrip::Repetition)
                        })
                        .flatten()
                }
                StreamEvent::ToolCall(_) => {
                    self.yielded_tool_call = true;
                    if enabled {
                        self.reasoning.mark_content_or_tool_call();
                        self.repetition.reset();
                    }
                    None
                }
                _ => None,
            };
            self.pending.push_back(Ok(event));
            if let Some(trip) = trip {
                self.trip(trip);
                return true;
            }
        }
        false
    }

    fn trip(&mut self, trip: GuardTrip) {
        log_trip(
            &trip,
            self.reasoning.reasoning_chunk_count(),
            self.keepalive_count,
            self.started.elapsed(),
            &self.client.config.model,
            self.client.config.guards.idle_trip_warn,
        );
        self.pending.push_back(Err(LlmError::Guard(trip)));
    }

    fn timeout(&mut self, kind: TimeoutKind) {
        let guards = self.client.config.guards;
        let limit = match kind {
            TimeoutKind::Idle => guards.idle_timeout,
            TimeoutKind::Overall | TimeoutKind::NonstreamOverall => guards.request_timeout,
        };
        self.trip(GuardTrip::Timeout { kind, limit });
    }

    fn reset_idle(&mut self) {
        let guards = self.client.config.guards;
        self.idle = guards
            .enabled
            .then(|| Instant::now().checked_add(guards.idle_timeout))
            .flatten();
    }

    fn log_healthy(&self) {
        tracing::info!(
            metric = "llm_guard_healthy_completion",
            reasoning_chunk_count = self.reasoning.reasoning_chunk_count(),
            has_yielded_content = self.yielded_content,
            has_yielded_tool_call = self.yielded_tool_call,
            keepalive_count = self.keepalive_count,
            ms = millis(self.started.elapsed()),
            model = %self.client.config.model,
            outcome = "ok",
            "llm: stream done"
        );
    }

    /// Ends the stream with `error`, logging the outcome.
    fn fail(&mut self, error: LlmError) {
        tracing::info!(
            keepalive_count = self.keepalive_count,
            ms = millis(self.started.elapsed()),
            model = %self.client.config.model,
            outcome = "error",
            error = %error,
            "llm: stream done"
        );
        self.pending.push_back(Err(error));
    }
}

fn log_trip(
    trip: &GuardTrip,
    reasoning_chunk_count: u64,
    keepalive_count: u64,
    elapsed: Duration,
    model: &str,
    idle_trip_warn: bool,
) {
    if trip_retried_by_caller(trip, idle_trip_warn) {
        tracing::warn!(
            metric = "llm_guard_tripped",
            guard = trip.source().as_str(),
            trip = ?trip,
            reasoning_chunk_count,
            keepalive_count,
            ms = millis(elapsed),
            model,
            next = "bot idle retry",
            "llm: guard tripped, request aborted"
        );
        return;
    }
    tracing::error!(
        metric = "llm_guard_tripped",
        guard = trip.source().as_str(),
        trip = ?trip,
        reasoning_chunk_count,
        keepalive_count,
        ms = millis(elapsed),
        model,
        "llm: guard tripped, request aborted"
    );
}

/// The caller retries this trip (WARN, not ERROR): only an idle trip, only with
/// [`GuardLimits::idle_trip_warn`].
fn trip_retried_by_caller(trip: &GuardTrip, idle_trip_warn: bool) -> bool {
    idle_trip_warn
        && matches!(
            trip,
            GuardTrip::Timeout {
                kind: TimeoutKind::Idle,
                ..
            }
        )
}

fn millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

/// `work`, unless a deadline passes first; a deadline wins a tie.
async fn race<T>(
    overall: Option<Instant>,
    idle: Option<Instant>,
    work: impl Future<Output = T>,
) -> Result<T, TimeoutKind> {
    tokio::select! {
        biased;
        () = deadline(overall) => Err(TimeoutKind::Overall),
        () = deadline(idle) => Err(TimeoutKind::Idle),
        value = work => Ok(value),
    }
}

async fn deadline(at: Option<Instant>) {
    match at {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}

/// AI SDK `retryWithExponentialBackoff`: up to `max_retries` more attempts after a retryable
/// error, waiting 2 s, 4 s, … or the server's `retry-after`.
async fn with_retries<T, F, Fut>(max_retries: u32, mut attempt: F) -> Result<T, LlmError>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<T, LlmError>>,
{
    let mut errors = Vec::new();
    let mut delay_ms = INITIAL_RETRY_DELAY_MS;
    loop {
        let error = match attempt().await {
            Ok(value) => return Ok(value),
            Err(error) => error,
        };
        if max_retries == 0 {
            return Err(error);
        }
        let tries = errors.len() + 1;
        if tries > max_retries as usize {
            errors.push(error);
            return Err(LlmError::Retry {
                reason: RetryReason::MaxRetriesExceeded,
                errors,
            });
        }
        if !error.is_retryable() {
            if tries == 1 {
                return Err(error);
            }
            errors.push(error);
            return Err(LlmError::Retry {
                reason: RetryReason::ErrorNotRetryable,
                errors,
            });
        }
        let wait_ms = match &error {
            LlmError::Api(api) => retry_delay_ms(
                api.retry_after_ms.as_deref(),
                api.retry_after.as_deref(),
                delay_ms,
                SystemTime::now(),
            ),
            _ => delay_ms,
        };
        tracing::warn!(
            attempt = tries,
            max = max_retries,
            wait_ms = wait_ms as u64,
            error = %error,
            "llm: retrying"
        );
        errors.push(error);
        tokio::time::sleep(Duration::from_secs_f64(wait_ms / 1000.0)).await;
        delay_ms *= BACKOFF_FACTOR;
    }
}

/// AI SDK `getRetryDelayInMs`: `retry-after-ms`, else `retry-after` (seconds or HTTP date),
/// when under a minute or under the backoff; else the backoff.
fn retry_delay_ms(
    retry_after_ms: Option<&str>,
    retry_after: Option<&str>,
    exponential_ms: f64,
    now: SystemTime,
) -> f64 {
    fn present(header: Option<&str>) -> Option<&str> {
        header.filter(|value| !value.is_empty())
    }
    let float = |text: &str| text.trim().parse::<f64>().ok().filter(|ms| !ms.is_nan());
    present(retry_after_ms)
        .and_then(float)
        .or_else(|| {
            let retry_after = present(retry_after)?;
            float(retry_after)
                .map(|seconds| seconds * 1000.0)
                .or_else(|| http_date_ms(retry_after, now))
        })
        .filter(|ms| *ms >= 0.0 && (*ms < 60_000.0 || *ms < exponential_ms))
        .unwrap_or(exponential_ms)
}

fn join_url(base: &str, path: &str) -> Result<String, LlmError> {
    reqwest::Url::parse(base)
        .and_then(|url| url.join(path))
        .map(String::from)
        .map_err(|error| LlmError::Config(format!("url {base:?}: {error}")))
}

/// `error` and its sources, joined by `: `.
fn error_chain(error: &(dyn Error + 'static)) -> String {
    std::iter::successors(Some(error), |&error| error.source())
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(": ")
}

/// `transient` when the connection was refused, reset, timed out or cut mid-body, or the host
/// did not resolve (hyper's `dns error`: a network blip, retried like a refused connect).
fn transport_error(error: &reqwest::Error) -> LlmError {
    let message = error_chain(error);
    let dropped = std::iter::successors(Some(error as &(dyn Error + 'static)), |&error| {
        error.source()
    })
    .filter_map(|error| error.downcast_ref::<io::Error>())
    .any(|error| {
        matches!(
            error.kind(),
            io::ErrorKind::ConnectionRefused
                | io::ErrorKind::ConnectionReset
                | io::ErrorKind::ConnectionAborted
                | io::ErrorKind::BrokenPipe
                | io::ErrorKind::TimedOut
                | io::ErrorKind::UnexpectedEof
        )
    });
    let transient = dropped
        || message_is_transient(&message)
        || message.contains("connection closed before message completed")
        || message.contains("dns error");
    LlmError::Transport { message, transient }
}

fn sse_error(error: EventStreamError<reqwest::Error>) -> LlmError {
    match error {
        EventStreamError::Transport(error) => transport_error(&error),
        other => LlmError::InvalidResponse(format!("invalid event stream: {other}")),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn only_an_idle_trip_the_caller_retries_logs_warn() {
        let idle = GuardTrip::Timeout {
            kind: TimeoutKind::Idle,
            limit: Duration::from_secs(280),
        };
        let overall = GuardTrip::Timeout {
            kind: TimeoutKind::Overall,
            limit: Duration::from_secs(280),
        };
        assert!(trip_retried_by_caller(&idle, true));
        assert!(!trip_retried_by_caller(&idle, false), "default stays ERROR");
        assert!(!trip_retried_by_caller(&overall, true), "only idle trips");
        assert!(!GuardLimits::default().idle_trip_warn);
    }

    #[test]
    fn openai_compatible_builds_the_endpoint_url() {
        let deepseek =
            ClientConfig::openai_compatible("https://api.deepseek.com", Some("k".into()), "m")
                .expect("valid url");
        assert_eq!(deepseek.url, "https://api.deepseek.com/chat/completions");
        assert_eq!(deepseek.api_key.as_deref(), Some("k"));
        assert_eq!(deepseek.extra_body, None);
        for key in [None, Some(String::new()), Some(" ".into())] {
            let llama = ClientConfig::openai_compatible("http://192.168.1.102:18080", key, "local")
                .expect("valid url");
            assert_eq!(llama.url, "http://192.168.1.102:18080/chat/completions");
            assert_eq!(llama.api_key, None);
        }
        for base in [
            "https://api.z.ai/api/paas/v4",
            "https://api.z.ai/api/paas/v4/",
        ] {
            let zai = ClientConfig::openai_compatible(base, None, "glm-4.6").expect("valid url");
            assert_eq!(zai.url, "https://api.z.ai/api/paas/v4/chat/completions");
        }
        assert!(matches!(
            ClientConfig::openai_compatible("not a url", None, "m"),
            Err(LlmError::Config(_))
        ));
    }

    #[test]
    fn client_rejects_bad_config_and_redacts_the_key() {
        let config = ClientConfig::openai_compatible(
            "https://api.deepseek.com",
            Some("sk-secret-123".into()),
            "m",
        )
        .expect("valid url");
        let client = LlmClient::new(config.clone()).expect("valid config");
        let debug = format!("{client:?}");
        assert!(
            !debug.contains("sk-secret-123") && debug.contains("<redacted>"),
            "{debug}"
        );
        let mut reserved = config.clone();
        reserved.extra_body = json!({"stream": false}).as_object().cloned();
        assert!(matches!(
            LlmClient::new(reserved),
            Err(LlmError::Config(message)) if message == r#"extra_body may not set "stream""#
        ));
        let mut headed = config.clone();
        headed.headers = vec![
            ("x-opencode-session".into(), "ses_secret-value".into()),
            ("x-opencode-client".into(), "desktop".into()),
        ];
        let debug = format!("{:?}", LlmClient::new(headed).expect("valid headers"));
        assert!(
            debug.contains("x-opencode-session")
                && debug.contains("x-opencode-client")
                && !debug.contains("ses_secret-value"),
            "{debug}"
        );
        let mut bad_name = config.clone();
        bad_name.headers = vec![("bad header".into(), "v".into())];
        assert!(matches!(
            LlmClient::new(bad_name),
            Err(LlmError::Config(message)) if message.starts_with("invalid header name")
        ));
        let mut bad_value = config.clone();
        bad_value.headers = vec![("x-opencode-session".into(), "line\nbreak".into())];
        assert!(matches!(
            LlmClient::new(bad_value),
            Err(LlmError::Config(message)) if message.starts_with("invalid header value")
        ));
        let mut bad_url = config;
        bad_url.url = "nowhere".to_owned();
        assert!(matches!(LlmClient::new(bad_url), Err(LlmError::Config(_))));
    }

    #[test]
    fn retry_delay_follows_get_retry_delay_in_ms() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let delay = |ms, after, exponential| retry_delay_ms(ms, after, exponential, now);
        assert_eq!(delay(None, None, 2000.0), 2000.0);
        assert_eq!(delay(Some("1500"), Some("9"), 2000.0), 1500.0);
        assert_eq!(delay(Some("soon"), Some("2"), 4000.0), 2000.0);
        assert_eq!(delay(None, Some("120"), 2000.0), 2000.0);
        assert_eq!(delay(None, Some("120"), 200_000.0), 120_000.0);
        let date = httpdate::fmt_http_date(now + Duration::from_secs(30));
        assert_eq!(delay(None, Some(date.as_str()), 2000.0), 30_000.0);
        assert_eq!(delay(Some("-5"), None, 2000.0), 2000.0);
        assert_eq!(delay(Some(""), Some(""), 2000.0), 2000.0);
        assert_eq!(delay(Some("0"), None, 2000.0), 0.0);
    }

    fn status_error(status: u16, message: &str) -> LlmError {
        LlmError::from(ApiCallError::new(message, "http://x", Some(status)))
    }

    /// `with_retries` over scripted attempts: result, attempts made, virtual time waited.
    async fn retried(
        max_retries: u32,
        script: Vec<Result<u8, LlmError>>,
    ) -> (Result<u8, LlmError>, usize, Duration) {
        let started = Instant::now();
        let mut script = VecDeque::from(script);
        let mut attempts = 0;
        let result = with_retries(max_retries, || {
            attempts += 1;
            let next = script.pop_front().expect("script covers every attempt");
            async move { next }
        })
        .await;
        (result, attempts, started.elapsed())
    }

    /// Job 28bf00ca (2026-10-29): one failed DNS lookup during a network blip ended a 25-min
    /// turn; a lookup failure is a connect failure like a refused socket, so it retries.
    #[tokio::test]
    async fn an_unresolvable_host_is_a_transient_transport_error() {
        // RFC 2606: `.invalid` never resolves.
        let error = reqwest::Client::new()
            .get("http://saengharness-dns-probe.invalid/")
            .send()
            .await
            .expect_err("`.invalid` must not resolve");
        let error = transport_error(&error);
        assert!(
            matches!(
                &error,
                LlmError::Transport {
                    transient: true,
                    ..
                }
            ),
            "{error:?}"
        );
        assert!(error.is_retryable(), "{error:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn retries_back_off_until_max_retries() {
        let script = vec![
            Err(status_error(500, "Internal Server Error")),
            Err(status_error(500, "Internal Server Error")),
            Err(status_error(503, "Service Unavailable")),
        ];
        let (result, attempts, waited) = retried(2, script).await;
        let error = result.expect_err("every attempt failed");
        assert_eq!(
            error.to_string(),
            "Failed after 3 attempts. Last error: Service Unavailable"
        );
        assert!(matches!(
            &error,
            LlmError::Retry { reason: RetryReason::MaxRetriesExceeded, errors } if errors.len() == 3
        ));
        assert_eq!((attempts, waited), (3, Duration::from_millis(6000)));
    }

    #[tokio::test(start_paused = true)]
    async fn non_retryable_errors_stop_the_retries() {
        let (result, attempts, waited) =
            retried(2, vec![Err(status_error(400, "Bad Request"))]).await;
        assert!(matches!(result, Err(LlmError::Api(_))), "{result:?}");
        assert_eq!((attempts, waited), (1, Duration::ZERO));

        let script = vec![
            Err(status_error(429, "Too Many Requests")),
            Err(status_error(400, "Bad Request")),
        ];
        let (result, attempts, waited) = retried(2, script).await;
        let error = result.expect_err("second attempt is fatal");
        assert_eq!(
            error.to_string(),
            "Failed after 2 attempts with non-retryable error: 'Bad Request'"
        );
        assert!(matches!(
            error,
            LlmError::Retry {
                reason: RetryReason::ErrorNotRetryable,
                ..
            }
        ));
        assert_eq!((attempts, waited), (2, Duration::from_millis(2000)));

        let (result, attempts, _) = retried(0, vec![Err(status_error(503, "x"))]).await;
        assert!(matches!(result, Err(LlmError::Api(_))), "{result:?}");
        assert_eq!(attempts, 1);
    }

    #[tokio::test(start_paused = true)]
    async fn retries_honor_retry_after_and_transient_drops() {
        let mut limited = ApiCallError::new("Too Many Requests", "http://x", Some(429));
        limited.retry_after_ms = Some("10".to_owned());
        let (result, attempts, waited) =
            retried(2, vec![Err(LlmError::from(limited)), Ok(7)]).await;
        assert_eq!(
            (result.ok(), attempts, waited),
            (Some(7), 2, Duration::from_millis(10))
        );

        let dropped = |transient| LlmError::Transport {
            message: "connection reset".to_owned(),
            transient,
        };
        let (result, attempts, waited) = retried(2, vec![Err(dropped(true)), Ok(1)]).await;
        assert_eq!(
            (result.ok(), attempts, waited),
            (Some(1), 2, Duration::from_millis(2000))
        );
        let (result, attempts, _) = retried(2, vec![Err(dropped(false))]).await;
        assert!(
            matches!(result, Err(LlmError::Transport { .. })),
            "{result:?}"
        );
        assert_eq!(attempts, 1);
    }
}
