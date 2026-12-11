// From Codebuff (Apache-2.0), translated to Rust and modified; see docs/third-party-notices.md.
//! What ended a stream, and whether the harness may continue the step: cut-off streams, output
//! limits, guard trips and provider errors.

use std::time::{Duration, SystemTime};

use serde_json::Value;

use super::error::{LlmError, truncate};
use super::response::{FinishReason, StreamEvent};

const STREAM_INTERRUPTED: &str = "The connection dropped while the response was streaming, so the output above may be cut off mid-thought. Continue from where it left off (or start the step over if nothing useful arrived).";
const OUTPUT_LIMIT: &str = "The response hit its output token limit while still reasoning, so no answer was produced. Redo this step thinking much more briefly, and get to the response or tool calls quickly.";
const REASONING_ONLY: &str = "The response ended after reasoning without producing an answer or tool call. Continue this step, think more briefly, and get to the response or tool calls quickly.";

/// `MAX_CONSECUTIVE_STREAM_RECOVERIES`.
const MAX_RECOVERIES: u32 = 3;
/// Continuations an output-limit step gets (design output-limit-retry).
const MAX_OUTPUT_LIMIT_RECOVERIES: u32 = 1;

const PROVIDER_ERROR_DEFAULT_DELAY_MS: f64 = 1000.0;
const PROVIDER_RATE_LIMIT_DEFAULT_DELAY_MS: f64 = 2000.0;
const PROVIDER_ERROR_MAX_RETRY_DELAY_MS: f64 = 10_000.0;
const MAX_PROVIDER_ERROR_DETAIL_CHARS: usize = 500;
/// `type` of the server's own in-band upstream failure.
const UPSTREAM_ERROR_TYPE: &str = "upstream_error";
/// String codes an in-band error carries instead of an HTTP status.
const RETRYABLE_ERROR_CODES: [&str; 2] = ["server_error", "rate_limit_exceeded"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecoverySource {
    StreamInterrupted,
    OutputLimit,
    RepeatGuard,
    ReasoningRunaway,
    Timeout,
    ProviderError,
}

impl RecoverySource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::StreamInterrupted => "stream-interrupted",
            Self::OutputLimit => "output-limit",
            Self::RepeatGuard => "repeat-guard",
            Self::ReasoningRunaway => "reasoning-runaway",
            Self::Timeout => "timeout",
            Self::ProviderError => "provider-error",
        }
    }

    /// Continuation attempts this source gets in a row before the run gives up; guard trips are
    /// final (0) while the guards are on, an output limit gets one, guards off = unlimited.
    pub const fn retry_cap(self, guards_enabled: bool) -> u32 {
        if !guards_enabled {
            return u32::MAX;
        }
        match self {
            Self::RepeatGuard | Self::ReasoningRunaway | Self::Timeout => 0,
            Self::OutputLimit => MAX_OUTPUT_LIMIT_RECOVERIES,
            Self::StreamInterrupted | Self::ProviderError => MAX_RECOVERIES,
        }
    }

    /// Whether a continuation step may follow at all.
    pub fn is_retryable(self, guards_enabled: bool) -> bool {
        self.retry_cap(guards_enabled) > 0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StreamFinishInfo {
    pub finish_reason: FinishReason,
    pub has_usage: bool,
}

/// What one stream produced, for [`classify_stream_end`]; feed it with [`StreamEnd::observe`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StreamEnd {
    pub aborted: bool,
    /// `None` when the stream ended without a `Finish` event.
    pub finish: Option<StreamFinishInfo>,
    pub received_reasoning: bool,
    pub yielded_text: bool,
    pub yielded_tool_call: bool,
}

impl StreamEnd {
    pub fn observe(&mut self, event: &StreamEvent) {
        match event {
            StreamEvent::Reasoning(_) => self.received_reasoning = true,
            StreamEvent::Text(_) => self.yielded_text = true,
            StreamEvent::ToolCall(_) => self.yielded_tool_call = true,
            StreamEvent::Finish(finish) => self.finish = Some(finish.info()),
            StreamEvent::ChunkError(_) | StreamEvent::LiveUsage(_) => {}
        }
    }
}

/// A continuation the harness may run: `message` goes to the model as the next user turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recovery {
    pub source: RecoverySource,
    pub message: String,
    /// Wait before the continuation (provider errors only).
    pub delay: Option<Duration>,
    /// The provider's error text, cut to 500 chars (provider errors only).
    pub detail: Option<String>,
    pub status_code: Option<u16>,
}

impl Recovery {
    fn fixed(source: RecoverySource, message: &str) -> Self {
        Self {
            source,
            message: message.to_owned(),
            delay: None,
            detail: None,
            status_code: None,
        }
    }
}

/// `classifyStreamEnd`: a stream that ended without an error but without a usable answer.
pub fn classify_stream_end(end: &StreamEnd) -> Option<Recovery> {
    if end.aborted {
        return None;
    }
    let cut_off = end
        .finish
        .is_none_or(|finish| finish.finish_reason == FinishReason::Unknown && !finish.has_usage);
    if cut_off {
        return Some(Recovery::fixed(
            RecoverySource::StreamInterrupted,
            STREAM_INTERRUPTED,
        ));
    }
    if end.yielded_text || end.yielded_tool_call {
        return None;
    }
    if end
        .finish
        .is_some_and(|finish| finish.finish_reason == FinishReason::Length)
    {
        return Some(Recovery::fixed(RecoverySource::OutputLimit, OUTPUT_LIMIT));
    }
    end.received_reasoning
        .then(|| Recovery::fixed(RecoverySource::OutputLimit, REASONING_ONLY))
}

/// `classifyThrownStreamRecovery`: a stream that failed with a dropped connection.
pub fn classify_thrown(aborted: bool, error: &LlmError) -> Option<Recovery> {
    (!aborted && error.is_transient_network())
        .then(|| Recovery::fixed(RecoverySource::StreamInterrupted, STREAM_INTERRUPTED))
}

/// `classifyProviderErrorRecovery`: a 5xx, 429 or 408 the provider reported (in band or as the
/// response status), or the server's own in-band upstream failure. A `Retry` that ran out of
/// attempts is judged by its last error (job 784974bf: 4 x 503 ended the run instead of recovering).
pub fn classify_provider_error(aborted: bool, error: &LlmError) -> Option<Recovery> {
    if error.is_auth() {
        return None;
    }
    let error = match error {
        LlmError::Retry { errors, .. } => errors.last()?,
        other => other,
    };
    let LlmError::Api(error) = error else {
        return None;
    };
    // A status-bearing error carries an explicit retry verdict; respect it.
    if aborted || (error.status_code.is_some() && !error.is_retryable) {
        return None;
    }
    let body: Option<Value> = error
        .response_body
        .as_deref()
        .and_then(|body| serde_json::from_str(body).ok());
    let body = body.as_ref().and_then(|body| body.get("error"));
    let is_upstream = body
        .and_then(|body| body.get("type"))
        .and_then(Value::as_str)
        == Some(UPSTREAM_ERROR_TYPE);
    let status_code = error.status_code.or_else(|| {
        is_upstream
            .then(|| upstream_status_of(&error.message))
            .flatten()
    });
    let code = body
        .and_then(|body| body.get("code"))
        .and_then(Value::as_str);
    let rate_limited = match (status_code, code) {
        (Some(status), _) => {
            if !(status == 408 || status == 429 || (500..=599).contains(&status)) {
                return None;
            }
            status == 429
        }
        (None, Some(code)) if RETRYABLE_ERROR_CODES.contains(&code) => {
            code == "rate_limit_exceeded"
        }
        // The server lost the upstream without a status: the same class as a 502.
        (None, _) if is_upstream => false,
        (None, _) => return None,
    };
    let default_ms = if rate_limited {
        PROVIDER_RATE_LIMIT_DEFAULT_DELAY_MS
    } else {
        PROVIDER_ERROR_DEFAULT_DELAY_MS
    };
    let retry_after = retry_after_ms_of(
        error.retry_after_ms.as_deref(),
        error.retry_after.as_deref(),
        SystemTime::now(),
    );
    let delay_ms = retry_after
        .unwrap_or(default_ms)
        .min(PROVIDER_ERROR_MAX_RETRY_DELAY_MS);
    let message = match error.message.trim() {
        "" => status_code.map_or_else(
            || "no reason given".to_owned(),
            |status| format!("HTTP {status}"),
        ),
        message => message.to_owned(),
    };
    let detail = truncate(&message, MAX_PROVIDER_ERROR_DETAIL_CHARS);
    Some(Recovery {
        source: RecoverySource::ProviderError,
        message: format!(
            "The model provider reported an error while the response was streaming ({detail}), so the output above may be cut off mid-thought. Continue from where it left off (or start the step over if nothing useful arrived)."
        ),
        delay: Some(Duration::from_secs_f64(delay_ms / 1000.0)),
        detail: Some(detail),
        status_code,
    })
}

/// Status from `Upstream provider error (NNN)...`.
fn upstream_status_of(message: &str) -> Option<u16> {
    let rest = message.strip_prefix("Upstream provider error (")?;
    let digits = rest.get(..3)?;
    (digits.bytes().all(|b| b.is_ascii_digit()) && rest[3..].starts_with(')'))
        .then(|| digits.parse().ok())
        .flatten()
}

/// `retryAfterMsOf`: milliseconds from `retry-after-ms`, else `retry-after` (seconds or HTTP
/// date).
fn retry_after_ms_of(
    retry_after_ms: Option<&str>,
    retry_after: Option<&str>,
    now: SystemTime,
) -> Option<f64> {
    let valid = |ms: f64| ms.is_finite() && ms >= 0.0;
    if let Some(ms) = retry_after_ms
        .and_then(parse_number)
        .filter(|ms| valid(*ms))
    {
        return Some(ms);
    }
    let retry_after = retry_after?;
    if let Some(seconds) = parse_number(retry_after).filter(|seconds| valid(*seconds)) {
        return Some(seconds * 1000.0);
    }
    http_date_ms(retry_after, now).map(|ms| ms.max(0.0))
}

/// JS `Number(text)` for decimal text: trimmed, empty is 0.
fn parse_number(text: &str) -> Option<f64> {
    match text.trim() {
        "" => Some(0.0),
        text => text.parse().ok(),
    }
}

/// Signed milliseconds from `now` until an HTTP date.
pub(super) fn http_date_ms(text: &str, now: SystemTime) -> Option<f64> {
    let date = httpdate::parse_http_date(text.trim()).ok()?; // silent-ok: Option from a header the server may send malformed; caller treats None as no usable retry-after
    Some(match date.duration_since(now) {
        Ok(ahead) => ahead.as_secs_f64() * 1000.0,
        Err(behind) => -behind.duration().as_secs_f64() * 1000.0,
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::error::{ApiCallError, RetryReason};
    use super::super::response::Decoder;
    use super::*;

    fn end(finish: Option<(FinishReason, bool)>) -> StreamEnd {
        StreamEnd {
            finish: finish.map(|(finish_reason, has_usage)| StreamFinishInfo {
                finish_reason,
                has_usage,
            }),
            ..StreamEnd::default()
        }
    }

    fn source_of(end: &StreamEnd) -> Option<(RecoverySource, String)> {
        classify_stream_end(end).map(|recovery| (recovery.source, recovery.message))
    }

    #[test]
    fn stream_end_without_finish_or_usage_is_interrupted() {
        let interrupted = Some((
            RecoverySource::StreamInterrupted,
            STREAM_INTERRUPTED.to_owned(),
        ));
        assert_eq!(source_of(&end(None)), interrupted);
        let mut cut = end(Some((FinishReason::Unknown, false)));
        cut.yielded_text = true;
        assert_eq!(source_of(&cut), interrupted);
        cut.aborted = true;
        assert_eq!(source_of(&cut), None);
        let mut unknown_with_usage = end(Some((FinishReason::Unknown, true)));
        unknown_with_usage.yielded_text = true;
        assert_eq!(source_of(&unknown_with_usage), None);
    }

    #[test]
    fn stream_end_without_answer_asks_for_brevity() {
        let mut length = end(Some((FinishReason::Length, true)));
        length.received_reasoning = true;
        assert_eq!(
            source_of(&length),
            Some((RecoverySource::OutputLimit, OUTPUT_LIMIT.to_owned()))
        );
        let mut reasoning_only = end(Some((FinishReason::Stop, true)));
        reasoning_only.received_reasoning = true;
        assert_eq!(
            source_of(&reasoning_only),
            Some((RecoverySource::OutputLimit, REASONING_ONLY.to_owned()))
        );
        reasoning_only.yielded_tool_call = true;
        assert_eq!(source_of(&reasoning_only), None);
        assert_eq!(source_of(&end(Some((FinishReason::Stop, true)))), None);
    }

    #[test]
    fn thrown_stream_recovers_only_transient_drops() {
        let dropped = LlmError::Transport {
            message: "socket connection was closed unexpectedly".into(),
            transient: true,
        };
        let recovery = classify_thrown(false, &dropped).expect("transient drop recovers");
        assert_eq!(recovery.source, RecoverySource::StreamInterrupted);
        assert_eq!(classify_thrown(true, &dropped), None);
        let refused = LlmError::Transport {
            message: "invalid certificate".into(),
            transient: false,
        };
        assert_eq!(classify_thrown(false, &refused), None);
    }

    #[test]
    fn an_output_limit_gets_one_continuation_and_guards_stay_final() {
        assert_eq!(RecoverySource::OutputLimit.retry_cap(true), 1);
        assert!(RecoverySource::OutputLimit.is_retryable(true));
        assert_eq!(RecoverySource::StreamInterrupted.retry_cap(true), 3);
        assert_eq!(RecoverySource::RepeatGuard.retry_cap(true), 0);
        assert_eq!(RecoverySource::OutputLimit.retry_cap(false), u32::MAX);
    }

    #[test]
    fn guard_sources_are_final_only_with_guards_on() {
        for source in [
            RecoverySource::RepeatGuard,
            RecoverySource::ReasoningRunaway,
            RecoverySource::Timeout,
        ] {
            assert!(!source.is_retryable(true), "{}", source.as_str());
            assert!(source.is_retryable(false), "{}", source.as_str());
        }
        assert!(RecoverySource::OutputLimit.is_retryable(true));
        assert!(RecoverySource::StreamInterrupted.is_retryable(true));
        assert!(RecoverySource::ProviderError.is_retryable(true));
    }

    /// The in-band chunk as the stream decoder reports it.
    fn chunk_error(chunk: &Value) -> LlmError {
        let mut decoder = Decoder::new("http://x", std::time::Instant::now());
        decoder
            .decode(&chunk.to_string(), std::time::Instant::now())
            .expect_err("error chunk ends the stream")
    }

    fn late_failure(message: &str, extra: &Value) -> Value {
        let mut error = json!({"message": message});
        if let (Some(error), Some(extra)) = (error.as_object_mut(), extra.as_object()) {
            error.extend(extra.clone());
        }
        error["type"] = json!("upstream_error");
        json!({"error": error})
    }

    fn open_router_error(code: u16, message: &str, raw: Option<&str>) -> Value {
        let mut error = json!({"code": code, "message": message});
        if let Some(raw) = raw {
            error["metadata"] = json!({"raw": raw, "provider_name": "Space Bunny"});
        }
        json!({"id": "gen-1", "object": "chat.completion.chunk", "created": 1, "model": "test-model",
            "provider": "Space Bunny", "choices": [], "error": error})
    }

    fn responses_error(message: &str, code: Option<&str>) -> Value {
        json!({"id": "resp_1", "object": "chat.completion.chunk", "created": 1, "model": "test-model",
            "choices": [], "error": {"message": message, "code": code}})
    }

    #[test]
    fn retryable_provider_errors_get_a_capped_delay() {
        let upstream = "Upstream provider error";
        let cases = [
            (
                late_failure(&format!("{upstream} (502): Bad gateway"), &json!({})),
                Some(502),
                1000,
            ),
            (
                late_failure(
                    &format!("{upstream} (500): Internal Server Error"),
                    &json!({}),
                ),
                Some(500),
                1000,
            ),
            (
                late_failure(&format!("{upstream} (503): overloaded"), &json!({})),
                Some(503),
                1000,
            ),
            (
                late_failure(
                    &format!("{upstream} (429): Model is at capacity."),
                    &json!({}),
                ),
                Some(429),
                2000,
            ),
            (
                late_failure(
                    &format!("{upstream} (504): timed out"),
                    &json!({"code": "ETIMEDOUT"}),
                ),
                Some(504),
                1000,
            ),
            (
                late_failure(
                    &format!("{upstream}: the provider gave no reason"),
                    &json!({}),
                ),
                None,
                1000,
            ),
            // cc-api / agy-api: the upstream stream broke mid-way (2026-10-31).
            (
                late_failure("upstream: error decoding response body", &json!({})),
                None,
                1000,
            ),
            (
                open_router_error(502, "Provider returned error", Some("upstream timed out")),
                Some(502),
                1000,
            ),
            (
                open_router_error(429, "Rate limit exceeded", None),
                Some(429),
                2000,
            ),
            (
                responses_error(
                    "The server had an error while processing your request.",
                    Some("server_error"),
                ),
                None,
                1000,
            ),
            (
                responses_error("Rate limit reached.", Some("rate_limit_exceeded")),
                None,
                2000,
            ),
        ];
        for (chunk, status, delay_ms) in cases {
            let error = chunk_error(&chunk);
            let LlmError::Api(api) = &error else {
                panic!("{chunk}: expected an API error, got {error:?}");
            };
            let recovery = classify_provider_error(false, &error).expect("retryable");
            assert_eq!(recovery.source, RecoverySource::ProviderError, "{chunk}");
            assert_eq!(recovery.status_code, status, "{chunk}");
            assert_eq!(
                recovery.delay,
                Some(Duration::from_millis(delay_ms)),
                "{chunk}"
            );
            assert_eq!(
                recovery.detail.as_deref(),
                Some(api.message.as_str()),
                "{chunk}"
            );
            assert!(recovery.message.contains(&api.message), "{chunk}");
            assert_eq!(classify_provider_error(true, &error), None, "{chunk}");
        }
    }

    #[test]
    fn fatal_provider_errors_are_not_recovered() {
        let upstream = "Upstream provider error";
        let cases = [
            late_failure(
                &format!("{upstream} (400): maximum context length exceeded"),
                &json!({}),
            ),
            late_failure(&format!("{upstream} (401): Unauthorized"), &json!({})),
            late_failure(
                &format!("{upstream} (402): Insufficient balance"),
                &json!({}),
            ),
            late_failure(&format!("{upstream} (403): Forbidden"), &json!({})),
            late_failure(&format!("{upstream} (409): session superseded"), &json!({})),
            late_failure(
                &format!("{upstream} (428): start a session first"),
                &json!({}),
            ),
            open_router_error(403, "Input flagged for moderation", Some("violence")),
            open_router_error(400, "Provider returned error", Some("prompt is too long")),
            open_router_error(403, "Policy Violation: this user has been blocked", None),
            responses_error("Invalid prompt: flagged.", Some("invalid_prompt")),
            responses_error("Responses API error", None),
            json!({"error": {"message": "stream aborted"}}),
        ];
        for chunk in cases {
            assert_eq!(
                classify_provider_error(false, &chunk_error(&chunk)),
                None,
                "{chunk}"
            );
        }
    }

    fn too_many_requests(header: Option<(&str, &str)>) -> LlmError {
        let mut error = ApiCallError::new("Too Many Requests", "http://x", Some(429));
        match header {
            Some(("retry-after-ms", value)) => error.retry_after_ms = Some(value.to_owned()),
            Some((_, value)) => error.retry_after = Some(value.to_owned()),
            None => {}
        }
        LlmError::from(error)
    }

    fn delay_ms(error: &LlmError) -> Option<u128> {
        classify_provider_error(false, error)
            .and_then(|recovery| recovery.delay)
            .map(|delay| delay.as_millis())
    }

    #[test]
    fn constructed_errors_respect_verdicts_and_headers() {
        let mut capped = ApiCallError::new("Too Many Requests", "http://x", Some(429));
        capped.is_retryable = false;
        capped.response_body = Some(r#"{"error":"turn_spend_limit"}"#.to_owned());
        assert_eq!(
            classify_provider_error(false, &LlmError::from(capped)),
            None
        );
        let retry = LlmError::Retry {
            reason: RetryReason::MaxRetriesExceeded,
            errors: (0..4)
                .map(|_| {
                    LlmError::from(ApiCallError::new(
                        "Service Unavailable",
                        "http://x",
                        Some(503),
                    ))
                })
                .collect(),
        };
        // Job 784974bf (2026-11-13): four 503s exhaust `with_retries`; the wrapped `Retry` is
        // still a provider error, so the step recovers instead of ending the run.
        let recovery = classify_provider_error(false, &retry).expect("provider-error recovery");
        assert_eq!(recovery.source, RecoverySource::ProviderError);
        assert_eq!(recovery.status_code, Some(503));
        assert_eq!(recovery.detail.as_deref(), Some("Service Unavailable"));
        let plain = LlmError::InvalidResponse("Upstream provider error (502): Bad gateway".into());
        assert_eq!(classify_provider_error(false, &plain), None);
        let auth = LlmError::from(ApiCallError::new("This API key has expired", "u", None));
        assert_eq!(
            classify_provider_error(false, &auth),
            None,
            "auth is never recovered"
        );

        assert_eq!(
            delay_ms(&too_many_requests(Some(("retry-after", "3")))),
            Some(3000)
        );
        assert_eq!(
            delay_ms(&too_many_requests(Some(("Retry-After", "0")))),
            Some(0)
        );
        assert_eq!(
            delay_ms(&too_many_requests(Some(("retry-after-ms", "1500")))),
            Some(1500)
        );
        assert_eq!(
            delay_ms(&too_many_requests(Some(("retry-after", "120")))),
            Some(10_000)
        );
        assert_eq!(
            delay_ms(&too_many_requests(Some(("retry-after", "soon")))),
            Some(2000)
        );
        assert_eq!(delay_ms(&too_many_requests(None)), Some(2000));

        let mut unavailable = ApiCallError::new("Service Unavailable", "http://x", Some(503));
        let in_an_hour = SystemTime::now() + Duration::from_secs(3600);
        unavailable.retry_after = Some(httpdate::fmt_http_date(in_an_hour));
        assert_eq!(delay_ms(&LlmError::from(unavailable)), Some(10_000));

        let long = LlmError::from(ApiCallError::new("x".repeat(5000), "http://x", Some(502)));
        let detail = classify_provider_error(false, &long)
            .and_then(|recovery| recovery.detail)
            .expect("detail");
        assert!(detail.len() < 600, "{}", detail.len());
        let blank = LlmError::from(ApiCallError::new("  ", "http://x", Some(502)));
        let detail = classify_provider_error(false, &blank).and_then(|recovery| recovery.detail);
        assert_eq!(detail.as_deref(), Some("HTTP 502"));
    }

    #[test]
    fn retry_after_parsing() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let date = |offset: i64| {
            let at = if offset >= 0 {
                now + Duration::from_secs(offset.unsigned_abs())
            } else {
                now - Duration::from_secs(offset.unsigned_abs())
            };
            httpdate::fmt_http_date(at)
        };
        assert_eq!(retry_after_ms_of(Some("250"), Some("9"), now), Some(250.0));
        assert_eq!(retry_after_ms_of(Some("-1"), Some("9"), now), Some(9000.0));
        assert_eq!(retry_after_ms_of(Some("bad"), None, now), None);
        assert_eq!(retry_after_ms_of(None, Some(" 2 "), now), Some(2000.0));
        assert_eq!(retry_after_ms_of(None, Some(""), now), Some(0.0));
        assert_eq!(
            retry_after_ms_of(None, Some(&date(30)), now),
            Some(30_000.0)
        );
        assert_eq!(retry_after_ms_of(None, Some(&date(-30)), now), Some(0.0));
        assert_eq!(retry_after_ms_of(None, Some("soon"), now), None);
        assert_eq!(
            upstream_status_of("Upstream provider error (502): x"),
            Some(502)
        );
        assert_eq!(
            upstream_status_of("Upstream provider error (5023): x"),
            None
        );
        assert_eq!(upstream_status_of("Upstream provider error: x"), None);
    }
}
