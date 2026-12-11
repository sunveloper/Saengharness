// From Codebuff (Apache-2.0), translated to Rust and modified; see docs/third-party-notices.md.
//! Client errors: the AI SDK `APICallError` / `RetryError` shapes the harness classifies,
//! guard trips and the transient-network test, plus the error chunk schema.

use std::time::Duration;

use serde_json::{Map, Value};

use super::guards::{ReasoningTrip, RepetitionTrip};
use super::recovery::RecoverySource;

/// Lowercase message fragments of dropped connections (Bun, undici, browsers).
const TRANSIENT_MESSAGE_PATTERNS: [&str; 4] = [
    "socket connection was closed unexpectedly",
    "fetch failed",
    "failed to fetch",
    "network connection was lost",
];

/// HTTP-level failure: non-2xx status, in-band error chunk or unreadable success body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiCallError {
    pub message: String,
    pub url: String,
    pub status_code: Option<u16>,
    pub is_retryable: bool,
    /// Raw body (non-2xx, invalid JSON) or the re-serialized `{"error": …}` of an error chunk.
    pub response_body: Option<String>,
    /// `retry-after-ms` response header, verbatim.
    pub retry_after_ms: Option<String>,
    /// `retry-after` response header, verbatim.
    pub retry_after: Option<String>,
}

impl ApiCallError {
    /// `is_retryable` follows the AI SDK default: 408, 409, 429 or >= 500.
    pub fn new(
        message: impl Into<String>,
        url: impl Into<String>,
        status_code: Option<u16>,
    ) -> Self {
        Self {
            message: message.into(),
            url: url.into(),
            status_code,
            is_retryable: status_code
                .is_some_and(|code| matches!(code, 408 | 409 | 429) || code >= 500),
            response_body: None,
            retry_after_ms: None,
            retry_after: None,
        }
    }

    /// Keeps the `retry-after` / `retry-after-ms` headers. A wait past [`QUOTA_WAIT_SECS`] is a
    /// quota the caller must act on (an account at its weekly cap: the bot's cc-api says so with
    /// a 429 and the seconds to the reset, owner 2026-11-16), not a blip: `is_retryable` turns
    /// off, so neither the connect retry nor the stream recovery burns attempts on it.
    pub fn with_retry_after(
        mut self,
        retry_after_ms: Option<String>,
        retry_after: Option<String>,
    ) -> Self {
        let seconds = |text: &Option<String>, scale: f64| {
            text.as_deref()
                .and_then(|t| t.trim().parse::<f64>().ok())
                .map(|n| n / scale)
        };
        let wait = seconds(&retry_after_ms, 1000.0).or_else(|| seconds(&retry_after, 1.0));
        if wait.is_some_and(|w| w > QUOTA_WAIT_SECS) {
            self.is_retryable = false;
        }
        self.retry_after_ms = retry_after_ms;
        self.retry_after = retry_after;
        self
    }
}

/// The longest `retry-after` still treated as a transient rate limit (the AI SDK's own
/// `retry-after` ceiling for honoring the header); past it the error is final.
pub const QUOTA_WAIT_SECS: f64 = 60.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetryReason {
    MaxRetriesExceeded,
    ErrorNotRetryable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimeoutKind {
    Idle,
    Overall,
    NonstreamOverall,
}

impl TimeoutKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Overall => "overall",
            Self::NonstreamOverall => "nonstream-overall",
        }
    }
}

/// Which runaway guard stopped a request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GuardTrip {
    Repetition(RepetitionTrip),
    Reasoning(ReasoningTrip),
    Timeout { kind: TimeoutKind, limit: Duration },
}

impl GuardTrip {
    pub fn source(&self) -> RecoverySource {
        match self {
            Self::Repetition(_) => RecoverySource::RepeatGuard,
            Self::Reasoning(_) => RecoverySource::ReasoningRunaway,
            Self::Timeout { .. } => RecoverySource::Timeout,
        }
    }

    /// Owner-facing text. The idle trip is the only idle timeout (no 5-minute runtime fetch
    /// timeout behind it), so it speaks the idle-timeout message the bot's idle retry keys on
    /// (`IDLE_TIMEOUT_MARK`).
    pub fn message(&self) -> String {
        match self {
            Self::Repetition(_) => {
                "The response degenerated into a repeating loop and was stopped automatically."
                    .into()
            }
            Self::Reasoning(_) => {
                "The model spent too long reasoning without producing an answer or tool call and was stopped automatically.".into()
            }
            Self::Timeout {
                kind: TimeoutKind::Idle,
                limit,
            } => idle_timeout_message(*limit),
            Self::Timeout { .. } => {
                "The request exceeded its time limit and was stopped automatically.".into()
            }
        }
    }
}

/// Start of the idle-timeout text; the bot retries a turn whose output holds it.
pub const IDLE_TIMEOUT_PREFIX: &str = "Connection timed out: no data was received";

/// The idle-timeout user message with the real limit.
fn idle_timeout_message(limit: Duration) -> String {
    let secs = limit.as_secs();
    let span = match secs {
        0 => format!("{} ms", limit.as_millis()),
        60 => "1 minute".into(),
        s if s % 60 == 0 => format!("{} minutes", s / 60),
        1 => "1 second".into(),
        s => format!("{s} seconds"),
    };
    format!(
        "{IDLE_TIMEOUT_PREFIX} from the model provider for {span}, so the request was aborted.

         This can be a slow model start at the provider, or a connection dropped in transit (VPN, proxy, firewall, or flaky network).

         Retrying your message usually works. If it keeps happening, try a different model, or check your network/VPN/proxy."
    )
}

#[derive(Debug, thiserror::Error)]
pub enum LlmError {
    /// Provider error: non-2xx status, in-band error chunk or unreadable success body. Boxed to
    /// keep `Result<_, LlmError>` small; build it with `From`.
    #[error("{}", .0.message)]
    Api(Box<ApiCallError>),
    /// Connection failed or dropped; `transient` marks drops the harness may retry or resume.
    #[error("{message}")]
    Transport { message: String, transient: bool },
    /// Every attempt failed (`errors` in attempt order); text matches the AI SDK `RetryError`.
    #[error("{}", retry_message(.reason, .errors))]
    Retry {
        reason: RetryReason,
        errors: Vec<LlmError>,
    },
    /// A runaway guard stopped the request; never retried by the client.
    #[error("{}", .0.message())]
    Guard(GuardTrip),
    /// Stream or body broke the wire contract (bad JSON, tool call without a name).
    #[error("{0}")]
    InvalidResponse(String),
    /// The request body failed to serialize.
    #[error("request body: {0}")]
    Body(#[from] serde_json::Error),
    /// Client config rejected (bad URL, reserved `extra_body` key).
    #[error("invalid llm config: {0}")]
    Config(String),
}

impl From<ApiCallError> for LlmError {
    fn from(error: ApiCallError) -> Self {
        Self::Api(Box::new(error))
    }
}

impl LlmError {
    /// `isTransientNetworkError`: a dropped connection, possibly behind a `Retry`.
    pub fn is_transient_network(&self) -> bool {
        match self {
            Self::Transport { transient, .. } => *transient,
            Self::Retry { errors, .. } => errors.iter().any(Self::is_transient_network),
            Self::Api(error) => !self.is_auth() && message_is_transient(&error.message),
            _ => false,
        }
    }

    /// The provider rejected the API key (expired, invalid, forbidden): 401/403 or a body that
    /// says so. Never retried; the owner must save a new key (docs/designs/llm-auth-expired.md).
    pub fn is_auth(&self) -> bool {
        match self {
            Self::Api(error) => {
                matches!(error.status_code, Some(401 | 403))
                    || message_is_auth(&error.message)
                    || error.response_body.as_deref().is_some_and(message_is_auth)
            }
            Self::Retry { errors, .. } => errors.last().is_some_and(Self::is_auth),
            _ => false,
        }
    }

    /// Worth another attempt: a retryable status or a transient connect failure.
    pub(super) fn is_retryable(&self) -> bool {
        match self {
            Self::Api(error) => error.is_retryable,
            Self::Transport { transient, .. } => *transient,
            _ => false,
        }
    }
}

/// Lowercase fragments of a provider's "your key is bad" text.
const AUTH_MESSAGE_PATTERNS: [&str; 6] = [
    "api key has expired",
    "invalid api key",
    "incorrect api key",
    "invalid_api_key",
    "unauthorized",
    "authentication",
];

fn message_is_auth(message: &str) -> bool {
    let message = message.to_lowercase();
    AUTH_MESSAGE_PATTERNS
        .iter()
        .any(|pattern| message.contains(pattern))
}

pub(super) fn message_is_transient(message: &str) -> bool {
    let message = message.to_lowercase();
    TRANSIENT_MESSAGE_PATTERNS
        .iter()
        .any(|pattern| message.contains(pattern))
}

fn retry_message(reason: &RetryReason, errors: &[LlmError]) -> String {
    let attempts = errors.len();
    let last = errors.last().map(ToString::to_string).unwrap_or_default(); // silent-ok: Option::last on an empty error list; empty text is the fallback
    match reason {
        RetryReason::MaxRetriesExceeded => {
            format!("Failed after {attempts} attempts. Last error: {last}")
        }
        RetryReason::ErrorNotRetryable => {
            format!("Failed after {attempts} attempts with non-retryable error: '{last}'")
        }
    }
}

/// The `error` object when `value` matches the OpenAI-compatible error schema
/// (`{error: {message: string, type?, param?, code?: string | number, metadata?}}`).
pub(super) fn error_data(value: &Value) -> Option<&Map<String, Value>> {
    let error = value.get("error")?.as_object()?;
    let nullable = |key: &str, ok: fn(&Value) -> bool| {
        error
            .get(key)
            .is_none_or(|field| field.is_null() || ok(field))
    };
    let metadata_ok = |metadata: &Value| {
        metadata.as_object().is_some_and(|metadata| {
            ["raw", "provider_name"].iter().all(|key| {
                metadata
                    .get(*key)
                    .is_none_or(|field| field.is_null() || field.is_string())
            })
        })
    };
    let valid = error.get("message").is_some_and(Value::is_string)
        && nullable("type", Value::is_string)
        && nullable("code", |code| code.is_string() || code.is_number())
        && nullable("metadata", metadata_ok);
    valid.then_some(error)
}

/// `streamErrorChunkToApiCallError`: an in-band `{error}` chunk as a provider error.
pub(super) fn error_chunk_to_api_error(error: &Map<String, Value>, url: &str) -> ApiCallError {
    let base = error
        .get("message")
        .and_then(Value::as_str)
        .filter(|message| !message.is_empty())
        .map_or_else(|| Value::Object(error.clone()).to_string(), str::to_owned);
    let metadata = error.get("metadata");
    let raw = metadata
        .and_then(|metadata| metadata.get("raw"))
        .and_then(Value::as_str)
        .filter(|raw| !raw.is_empty());
    let message = match raw {
        Some(raw) => {
            let label = metadata
                .and_then(|metadata| metadata.get("provider_name"))
                .and_then(Value::as_str)
                .unwrap_or("Provider details");
            format!("{base} [{label}: {}]", truncate(raw, 1000))
        }
        None => base,
    };
    let status_code = error.get("code").and_then(|code| match code {
        Value::Number(number) => number
            .as_f64()
            .filter(|n| n.fract() == 0.0 && (0.0..=f64::from(u16::MAX)).contains(n))
            .map(|n| n as u16),
        Value::String(text) if text.len() == 3 && text.bytes().all(|b| b.is_ascii_digit()) => {
            text.parse().ok()
        }
        _ => None,
    });
    // The schema keeps only its own keys (metadata stays loose); `message` is replaced.
    let mut kept: Map<String, Value> = ["type", "param", "code", "metadata"]
        .iter()
        .filter_map(|key| Some(((*key).to_owned(), error.get(*key)?.clone())))
        .collect();
    kept.insert("message".to_owned(), Value::String(message.clone()));
    let mut api = ApiCallError::new(message, url, status_code);
    api.response_body = Some(serde_json::json!({ "error": kept }).to_string());
    api
}

/// First `max` chars plus `...` when longer.
pub(super) fn truncate(text: &str, max: usize) -> String {
    crate::text::clip_with(text, max, "...")
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn retryable_statuses_follow_ai_sdk_default() {
        for (status, retryable) in [
            (Some(408), true),
            (Some(409), true),
            (Some(429), true),
            (Some(500), true),
            (Some(503), true),
            (Some(400), false),
            (Some(404), false),
            (Some(200), false),
            (None, false),
        ] {
            assert_eq!(
                ApiCallError::new("x", "u", status).is_retryable,
                retryable,
                "{status:?}"
            );
        }
    }

    /// A `retry-after` past a minute (the cc-api's capped account) ends the retries; under it,
    /// `retry-after-ms` first, the status keeps its verdict; junk headers change nothing.
    #[test]
    fn a_long_retry_after_makes_a_rate_limit_final() {
        let limited = |ms: Option<&str>, secs: Option<&str>| {
            ApiCallError::new("capped", "u", Some(429))
                .with_retry_after(ms.map(str::to_owned), secs.map(str::to_owned))
        };
        assert!(!limited(None, Some("518400")).is_retryable, "six days");
        assert!(
            !limited(None, Some("61")).is_retryable,
            "just past the ceiling"
        );
        assert!(limited(None, Some("60")).is_retryable, "the ceiling itself");
        assert!(limited(None, Some("1")).is_retryable);
        assert!(
            limited(Some("5"), Some("518400")).is_retryable,
            "ms header wins"
        );
        assert!(
            !limited(Some("120000"), None).is_retryable,
            "two minutes in ms"
        );
        assert!(
            limited(Some("soon"), Some("later")).is_retryable,
            "junk ignored"
        );
        assert!(limited(None, None).is_retryable);
        let kept = limited(Some("7"), Some("8"));
        assert_eq!(
            (kept.retry_after_ms.as_deref(), kept.retry_after.as_deref()),
            (Some("7"), Some("8"))
        );
        let server = ApiCallError::new("down", "u", Some(503))
            .with_retry_after(None, Some("518400".to_owned()));
        assert!(!server.is_retryable, "a 5xx with a long wait is final too");
        assert!(
            !ApiCallError::new("bad", "u", Some(400))
                .with_retry_after(None, Some("1".to_owned()))
                .is_retryable,
            "a short wait never makes a 400 retryable"
        );
    }

    #[test]
    fn retry_error_text_matches_ai_sdk() {
        let errors = || {
            vec![
                LlmError::from(ApiCallError::new("Service Unavailable", "u", Some(503))),
                LlmError::from(ApiCallError::new("Bad Request", "u", Some(400))),
            ]
        };
        let exceeded = LlmError::Retry {
            reason: RetryReason::MaxRetriesExceeded,
            errors: errors(),
        };
        assert_eq!(
            exceeded.to_string(),
            "Failed after 2 attempts. Last error: Bad Request"
        );
        let fatal = LlmError::Retry {
            reason: RetryReason::ErrorNotRetryable,
            errors: errors(),
        };
        assert_eq!(
            fatal.to_string(),
            "Failed after 2 attempts with non-retryable error: 'Bad Request'"
        );
    }

    #[test]
    fn transient_network_walks_retry_errors_and_messages() {
        let dropped = || LlmError::Transport {
            message: "connection reset".into(),
            transient: true,
        };
        assert!(dropped().is_transient_network());
        assert!(
            LlmError::Retry {
                reason: RetryReason::MaxRetriesExceeded,
                errors: vec![
                    dropped(),
                    LlmError::from(ApiCallError::new("x", "u", Some(503)))
                ],
            }
            .is_transient_network()
        );
        assert!(
            LlmError::from(ApiCallError::new("TypeError: Fetch Failed", "u", None))
                .is_transient_network()
        );
        assert!(
            !LlmError::Transport {
                message: "invalid peer certificate".into(),
                transient: false
            }
            .is_transient_network()
        );
        assert!(!LlmError::InvalidResponse("fetch failed".into()).is_transient_network());
    }

    #[test]
    fn auth_errors_are_classified() {
        let api = |status, message: &str| LlmError::from(ApiCallError::new(message, "u", status));
        assert!(api(Some(401), "x").is_auth());
        assert!(api(Some(403), "x").is_auth());
        assert!(api(Some(400), "This API key has expired. Create a new API key").is_auth());
        assert!(!api(Some(429), "slow down").is_auth());
        assert!(!api(Some(500), "boom").is_auth());
        let mut body = ApiCallError::new("bad", "u", Some(400));
        body.response_body = Some(r#"{"error":{"code":"invalid_api_key"}}"#.into());
        assert!(LlmError::from(body).is_auth());
        let wrapped = LlmError::Retry {
            reason: RetryReason::ErrorNotRetryable,
            errors: vec![api(Some(503), "x"), api(Some(401), "x")],
        };
        assert!(wrapped.is_auth());
        let mut fetch = ApiCallError::new("fetch failed: unauthorized", "u", None);
        fetch.is_retryable = false;
        assert!(
            !LlmError::from(fetch).is_transient_network(),
            "auth is never transient"
        );
    }

    #[test]
    fn error_schema_rejects_wrong_field_types() {
        assert!(error_data(&json!({"error": {"message": "m"}})).is_some());
        assert!(
            error_data(&json!({"error": {"message": "m", "code": 429, "type": null}})).is_some()
        );
        assert!(
            error_data(&json!({"error": {"message": "m", "metadata": {"raw": "r", "extra": 1}}}))
                .is_some()
        );
        for bad in [
            json!({"error": "turn_spend_limit"}),
            json!({"error": {"code": 500}}),
            json!({"error": {"message": 5}}),
            json!({"error": {"message": "m", "type": 1}}),
            json!({"error": {"message": "m", "code": true}}),
            json!({"error": {"message": "m", "metadata": {"raw": 1}}}),
            json!({"choices": []}),
        ] {
            assert!(error_data(&bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn error_chunk_keeps_schema_keys_and_reads_status_from_code() {
        let chunk = json!({"error": {
            "message": "Provider returned error",
            "code": 429,
            "unknown": true,
            "metadata": {"raw": "deepseek-v4-flash is temporarily rate-limited upstream.", "provider_name": "DeepSeek"},
        }});
        let error = error_chunk_to_api_error(error_data(&chunk).expect("valid"), "http://x");
        assert_eq!(
            error.message,
            "Provider returned error [DeepSeek: deepseek-v4-flash is temporarily rate-limited upstream.]"
        );
        assert_eq!(error.status_code, Some(429));
        assert!(error.is_retryable);
        let body: Value =
            serde_json::from_str(error.response_body.as_deref().expect("body")).expect("JSON");
        assert_eq!(body["error"]["message"], json!(error.message));
        assert_eq!(body["error"]["code"], json!(429));
        assert!(body["error"].get("unknown").is_none());
        assert_eq!(
            body["error"]["metadata"]["provider_name"],
            json!("DeepSeek")
        );
    }

    #[test]
    fn error_chunk_status_code_forms() {
        let status = |code: Value| {
            let chunk = json!({"error": {"message": "m", "code": code}});
            error_chunk_to_api_error(error_data(&chunk).expect("valid"), "u").status_code
        };
        assert_eq!(status(json!(502)), Some(502));
        assert_eq!(status(json!("503")), Some(503));
        assert_eq!(status(json!("5030")), None);
        assert_eq!(status(json!("server_error")), None);
        assert_eq!(status(json!(502.5)), None);
    }

    #[test]
    fn error_chunk_message_fallbacks() {
        let chunk = json!({"error": {"message": "", "code": "x"}});
        let error = error_chunk_to_api_error(error_data(&chunk).expect("valid"), "u");
        assert_eq!(error.message, r#"{"message":"","code":"x"}"#);
        let long = "r".repeat(1500);
        let chunk = json!({"error": {"message": "m", "metadata": {"raw": long}}});
        let error = error_chunk_to_api_error(error_data(&chunk).expect("valid"), "u");
        assert_eq!(
            error.message,
            format!("m [Provider details: {}...]", "r".repeat(1000))
        );
    }
}
