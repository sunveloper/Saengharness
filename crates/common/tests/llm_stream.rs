//! `common::llm` against mock OpenAI-compatible servers: streaming, tool calls, retries, guards,
//! in-band errors and dropped connections.

use std::collections::VecDeque;
use std::convert::Infallible;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::Response;
use axum::routing::post;
use common::llm::{
    CallOptions, CallUsage, ChatRequest, ClientConfig, Finish, FinishReason, Generation, GuardTrip,
    LlmClient, LlmError, Message, RecoverySource, RetryReason, StreamEnd, StreamEvent, TimeoutKind,
    ToolCall, TripReason, Usage, classify_provider_error, classify_stream_end, classify_thrown,
};
use futures_util::{StreamExt, stream};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const DONE: &str = "data: [DONE]\n\n";

enum Reply {
    /// Status, headers, body.
    Full(StatusCode, Vec<(&'static str, String)>, String),
    /// Event-stream frames; `hang` keeps the connection open after the last one.
    Sse { frames: Vec<String>, hang: bool },
    /// Event-stream frames, each sent after its delay.
    Paced(Vec<(Duration, String)>),
}

/// One request seen: `Authorization`, body, headers.
type Seen = (Option<String>, String, HeaderMap);

/// Scripted replies, one per request, and every request seen.
#[derive(Clone, Default)]
struct Mock {
    replies: Arc<Mutex<VecDeque<Reply>>>,
    requests: Arc<Mutex<Vec<Seen>>>,
}

impl Mock {
    fn requests(&self) -> Vec<Seen> {
        self.requests.lock().unwrap().clone()
    }

    fn body(&self, index: usize) -> Value {
        serde_json::from_str(&self.requests()[index].1).expect("request body is JSON")
    }
}

async fn handle(State(mock): State<Mock>, headers: HeaderMap, body: String) -> Response {
    let authorization = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    mock.requests
        .lock()
        .unwrap()
        .push((authorization, body, headers));
    let reply = mock.replies.lock().unwrap().pop_front();
    match reply.expect("a scripted reply for every request") {
        Reply::Full(status, headers, body) => {
            let mut response = Response::builder().status(status);
            for (name, value) in headers {
                response = response.header(name, value);
            }
            response.body(Body::from(body)).unwrap()
        }
        Reply::Sse { frames, hang } => {
            let frames = stream::iter(frames.into_iter().map(Ok::<_, Infallible>));
            let body = if hang {
                Body::from_stream(frames.chain(stream::pending()))
            } else {
                Body::from_stream(frames)
            };
            Response::builder()
                .header(header::CONTENT_TYPE, "text/event-stream")
                .body(body)
                .unwrap()
        }
        Reply::Paced(frames) => {
            let frames = stream::iter(frames).then(|(delay, frame)| async move {
                tokio::time::sleep(delay).await;
                Ok::<_, Infallible>(frame)
            });
            Response::builder()
                .header(header::CONTENT_TYPE, "text/event-stream")
                .body(Body::from_stream(frames))
                .unwrap()
        }
    }
}

/// Starts a mock server; returns its base URL.
async fn serve(replies: Vec<Reply>) -> (String, Mock) {
    let mock = Mock::default();
    mock.replies.lock().unwrap().extend(replies);
    let app = Router::new()
        .route("/chat/completions", post(handle))
        .with_state(mock.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (base, mock)
}

fn sse(frames: Vec<String>) -> Reply {
    Reply::Sse {
        frames,
        hang: false,
    }
}

fn config(base: &str) -> ClientConfig {
    ClientConfig::openai_compatible(base, Some("test-key".into()), "test-model").expect("valid url")
}

/// Keyless endpoint with `timings_per_token` in the body (a llama.cpp profile).
fn local(base: &str) -> ClientConfig {
    let mut config = ClientConfig::openai_compatible(base, None, "local").expect("valid url");
    config.extra_body = json!({"timings_per_token": true}).as_object().cloned();
    config
}

fn client(config: ClientConfig) -> LlmClient {
    LlmClient::new(config).expect("valid config")
}

fn request() -> ChatRequest {
    ChatRequest {
        messages: vec![Message::User("hi".to_owned())],
        ..ChatRequest::default()
    }
}

/// Drains one stream; asserts nothing follows an error.
async fn run(client: &LlmClient, options: CallOptions) -> (Vec<StreamEvent>, Option<LlmError>) {
    let mut stream = client.stream(&request(), options);
    let mut events = Vec::new();
    while let Some(item) = stream.next().await {
        match item {
            Ok(event) => events.push(event),
            Err(error) => {
                assert!(stream.next().await.is_none(), "an error ends the stream");
                return (events, Some(error));
            }
        }
    }
    (events, None)
}

fn no_retries() -> CallOptions {
    CallOptions {
        max_retries: 0,
        ..CallOptions::default()
    }
}

fn data(chunk: &Value) -> String {
    format!("data: {chunk}\n\n")
}

fn delta(delta: Value) -> String {
    data(&json!({"id": "chatcmpl-1", "choices": [{"index": 0, "delta": delta}]}))
}

fn text(content: &str) -> String {
    delta(json!({ "content": content }))
}

fn stop() -> String {
    data(
        &json!({"id": "chatcmpl-1", "choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}]}),
    )
}

fn finish(reason: FinishReason) -> StreamEvent {
    StreamEvent::Finish(Finish {
        reason,
        usage: Usage::default(),
        call_usage: None,
        response_id: Some("chatcmpl-1".to_owned()),
    })
}

fn stream_end(events: &[StreamEvent]) -> StreamEnd {
    let mut end = StreamEnd::default();
    events.iter().for_each(|event| end.observe(event));
    end
}

#[tokio::test]
async fn healthy_stream_yields_reasoning_text_and_finish() {
    let usage = json!({
        "id": "chatcmpl-1",
        "choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}],
        "usage": {
            "prompt_tokens": 10,
            "completion_tokens": 2,
            "total_tokens": 12,
            "prompt_cache_hit_tokens": 8,
            "prompt_tokens_details": {"cached_tokens": 8}
        }
    });
    let frames = vec![
        ": connecting\n\n".to_owned(),
        delta(json!({"role": "assistant", "reasoning_content": "think"})),
        text("Hello"),
        data(&usage),
        DONE.to_owned(),
    ];
    let (base, mock) = serve(vec![sse(frames)]).await;
    let (events, error) = run(&client(config(&base)), CallOptions::default()).await;
    assert!(error.is_none(), "{error:?}");
    let expected_finish = Finish {
        reason: FinishReason::Stop,
        usage: Usage {
            input_tokens: Some(10),
            output_tokens: Some(2),
            total_tokens: Some(12),
            reasoning_tokens: None,
            cached_input_tokens: Some(8),
        },
        call_usage: Some(CallUsage {
            input: Some(10),
            output: Some(2),
            cache_hit: Some(8),
            ..CallUsage::default()
        }),
        response_id: Some("chatcmpl-1".to_owned()),
    };
    assert_eq!(
        events,
        [
            StreamEvent::Reasoning("think".to_owned()),
            StreamEvent::Text("Hello".to_owned()),
            StreamEvent::Finish(expected_finish),
        ]
    );
    assert_eq!(classify_stream_end(&stream_end(&events)), None);
    let requests = mock.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].0.as_deref(), Some("Bearer test-key"));
    let body = mock.body(0);
    assert_eq!(body["model"], "test-model");
    assert_eq!(body["max_tokens"], 131_072);
    assert_eq!(body["stream"], true);
    assert_eq!(body["stream_options"], json!({"include_usage": true}));
}

/// Provider identity headers (OpenCode Go's `x-opencode-session`) ride every call; the rest of
/// the request is untouched (`docs/opencode-go.md`).
#[tokio::test]
async fn extra_headers_ride_the_wire_on_stream_and_generate() {
    let (base, mock) = serve(vec![
        sse(vec![text("ok"), DONE.to_owned()]),
        Reply::Full(
            StatusCode::OK,
            vec![("content-type", "application/json".to_owned())],
            json!({"choices": [{"message": {"role": "assistant", "content": "ok"}}]}).to_string(),
        ),
    ])
    .await;
    let mut config = config(&base);
    config.headers = vec![
        ("x-opencode-session".into(), "ses_abc".into()),
        ("x-opencode-client".into(), "desktop".into()),
    ];
    let client = client(config);
    let (_, error) = run(&client, CallOptions::default()).await;
    assert!(error.is_none(), "{error:?}");
    client
        .generate(&request(), CallOptions::default())
        .await
        .unwrap();
    let requests = mock.requests();
    assert_eq!(requests.len(), 2);
    for (_, _, headers) in &requests {
        assert_eq!(
            headers
                .get("x-opencode-session")
                .and_then(|v| v.to_str().ok()),
            Some("ses_abc")
        );
        assert_eq!(
            headers
                .get("x-opencode-client")
                .and_then(|v| v.to_str().ok()),
            Some("desktop")
        );
    }
}

#[tokio::test]
async fn guards_off_send_no_default_max_tokens() {
    let replies = vec![
        sse(vec![text("x"), DONE.to_owned()]),
        sse(vec![text("y"), DONE.to_owned()]),
    ];
    let (base, mock) = serve(replies).await;
    let mut config = config(&base);
    config.guards.enabled = false;
    let client = client(config);
    let (events, error) = run(&client, CallOptions::default()).await;
    assert!(error.is_none(), "{error:?}");
    assert_eq!(events[0], StreamEvent::Text("x".to_owned()));
    assert!(mock.body(0).get("max_tokens").is_none());
    let options = CallOptions {
        max_tokens: Some(64),
        ..CallOptions::default()
    };
    let (_, error) = run(&client, options).await;
    assert!(error.is_none(), "{error:?}");
    assert_eq!(mock.body(1)["max_tokens"], 64);
}

#[tokio::test]
async fn llama_preset_sends_timings_and_reads_them() {
    let timings = json!({
        "id": "chatcmpl-1",
        "choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}],
        "timings": {
            "prompt_n": 7,
            "predicted_n": 3,
            "predicted_per_second": 41.26,
            "prompt_per_second": 812.04
        }
    });
    let (base, mock) = serve(vec![sse(vec![text("Hi"), data(&timings), DONE.to_owned()])]).await;
    let config = local(&base);
    let (events, error) = run(&client(config), CallOptions::default()).await;
    assert!(error.is_none(), "{error:?}");
    let Some(StreamEvent::Finish(finish)) = events.last() else {
        panic!("no finish: {events:?}");
    };
    assert_eq!(
        finish.call_usage,
        Some(CallUsage {
            input: Some(7),
            output: Some(3),
            prompt_n: Some(7),
            cache_hit: None,
            cache_write: None,
            tok_per_s: Some(41.3),
            prompt_tok_per_s: Some(812.0),
        })
    );
    let (authorization, body, _) = &mock.requests()[0];
    assert_eq!(authorization, &None);
    assert!(
        body.ends_with(r#""stream_options":{"include_usage":true},"timings_per_token":true}"#),
        "{body}"
    );
}

#[tokio::test]
async fn stream_cut_without_finish_is_interrupted() {
    let (base, _mock) = serve(vec![sse(vec![text("half an ans")])]).await;
    let (events, error) = run(&client(config(&base)), CallOptions::default()).await;
    assert!(error.is_none(), "{error:?}");
    assert_eq!(
        events,
        [
            StreamEvent::Text("half an ans".to_owned()),
            finish(FinishReason::Unknown)
        ]
    );
    let recovery = classify_stream_end(&stream_end(&events)).expect("cut off");
    assert_eq!(recovery.source, RecoverySource::StreamInterrupted);
}

#[tokio::test]
async fn split_tool_call_arrives_whole() {
    let frames = vec![
        delta(json!({"tool_calls": [{
            "index": 0,
            "id": "call_1",
            "type": "function",
            "function": {"name": "read", "arguments": "{\"pa"}
        }]})),
        delta(json!({"tool_calls": [{"index": 0, "function": {"arguments": "th\":\"a\"}"}}]})),
        data(
            &json!({"id": "chatcmpl-1", "choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls"}]}),
        ),
        DONE.to_owned(),
    ];
    let (base, _mock) = serve(vec![sse(frames)]).await;
    let (events, error) = run(&client(config(&base)), CallOptions::default()).await;
    assert!(error.is_none(), "{error:?}");
    let call = ToolCall {
        id: "call_1".to_owned(),
        name: "read".to_owned(),
        arguments: r#"{"path":"a"}"#.to_owned(),
    };
    assert_eq!(
        events,
        [StreamEvent::ToolCall(call), finish(FinishReason::ToolCalls)]
    );
}

/// Triage #29 (H2): a call is marked finished at its first parsable argument prefix, so a later
/// delta for it is dropped and the emitted call keeps that prefix. The drop logs
/// `llm.stream.delta_dropped` (no assertion here: the global subscriber is not captured in this
/// binary).
#[tokio::test]
async fn tool_call_deltas_after_the_first_parsable_prefix_are_dropped() {
    let frames = vec![
        delta(json!({"tool_calls": [{
            "index": 0,
            "id": "call_2",
            "type": "function",
            "function": {"name": "agent", "arguments": "{}"}
        }]})),
        delta(
            json!({"tool_calls": [{"index": 0, "function": {"arguments": "{\"brief\":{\"goal\":\"g\"}}"}}]}),
        ),
        data(
            &json!({"id": "chatcmpl-2", "choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls"}]}),
        ),
        DONE.to_owned(),
    ];
    let (base, _mock) = serve(vec![sse(frames)]).await;
    let (events, error) = run(&client(config(&base)), CallOptions::default()).await;
    assert!(error.is_none(), "{error:?}");
    let call = ToolCall {
        id: "call_2".to_owned(),
        name: "agent".to_owned(),
        arguments: "{}".to_owned(),
    };
    assert_eq!(
        events,
        [StreamEvent::ToolCall(call), finish(FinishReason::ToolCalls)]
    );
}

#[tokio::test]
async fn in_band_rate_limit_is_a_provider_error() {
    let chunk = json!({"error": {"message": "Rate limit reached", "type": "rate_limit_error", "code": 429}});
    let (base, mock) = serve(vec![sse(vec![data(&chunk)])]).await;
    let (events, error) = run(&client(config(&base)), CallOptions::default()).await;
    assert!(events.is_empty(), "{events:?}");
    let error = error.expect("in-band error");
    let LlmError::Api(api) = &error else {
        panic!("not an API error: {error:?}");
    };
    assert_eq!(
        (api.status_code, api.message.as_str()),
        (Some(429), "Rate limit reached")
    );
    let recovery = classify_provider_error(false, &error).expect("retryable status");
    assert_eq!(recovery.source, RecoverySource::ProviderError);
    assert_eq!(recovery.delay, Some(Duration::from_secs(2)));
    assert_eq!(
        mock.requests().len(),
        1,
        "a stream that connected is not retried"
    );
}

#[tokio::test]
async fn in_band_error_after_text_keeps_the_text() {
    let chunk = json!({"error": {"message": "upstream connect error", "code": 502}});
    let (base, _mock) = serve(vec![sse(vec![text("partial"), data(&chunk)])]).await;
    let (events, error) = run(&client(config(&base)), CallOptions::default()).await;
    assert_eq!(events, [StreamEvent::Text("partial".to_owned())]);
    let error = error.expect("in-band error");
    let recovery = classify_provider_error(false, &error).expect("retryable status");
    assert_eq!(recovery.delay, Some(Duration::from_secs(1)));
    assert_eq!(recovery.detail.as_deref(), Some("upstream connect error"));
    assert_eq!(recovery.status_code, Some(502));
}

#[tokio::test]
async fn rate_limited_connect_is_retried_after_retry_after_ms() {
    let limited = Reply::Full(
        StatusCode::TOO_MANY_REQUESTS,
        vec![("retry-after-ms", "10".to_owned())],
        r#"{"error":{"message":"slow down"}}"#.to_owned(),
    );
    let (base, mock) = serve(vec![
        limited,
        sse(vec![text("ok"), stop(), DONE.to_owned()]),
    ])
    .await;
    let (events, error) = run(&client(config(&base)), CallOptions::default()).await;
    assert!(error.is_none(), "{error:?}");
    assert_eq!(
        events,
        [
            StreamEvent::Text("ok".to_owned()),
            finish(FinishReason::Stop)
        ]
    );
    let requests = mock.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(
        requests[0].1, requests[1].1,
        "the retry resends the same body"
    );
}

/// A 429 whose `retry-after` is past a minute is a quota the caller must act on (the cc-api's
/// capped account, owner 2026-11-16: reset in six days), not a blip: no retry, the error is the
/// server's own message, and the recovery classifier leaves it alone too.
#[tokio::test]
async fn a_rate_limit_with_a_long_retry_after_is_not_retried() {
    let body = r#"{"error":{"message":"account at its 7-day cap · resets 02:59","type":"rate_limit_error"}}"#;
    let capped = Reply::Full(
        StatusCode::TOO_MANY_REQUESTS,
        vec![("retry-after", "518400".to_owned())],
        body.to_owned(),
    );
    let (base, mock) = serve(vec![capped]).await;
    let (events, error) = run(&client(config(&base)), CallOptions::default()).await;
    assert!(events.is_empty(), "{events:?}");
    let error = error.expect("capped");
    let LlmError::Api(api) = &error else {
        panic!("not an API error: {error:?}");
    };
    assert_eq!(
        (api.status_code, api.message.as_str(), api.is_retryable),
        (Some(429), "account at its 7-day cap · resets 02:59", false)
    );
    assert_eq!(api.retry_after.as_deref(), Some("518400"));
    assert_eq!(classify_provider_error(false, &error), None);
    assert_eq!(mock.requests().len(), 1, "no retry against a six-day wait");

    // Under a minute the same status stays the AI SDK's retryable rate limit.
    let brief = Reply::Full(
        StatusCode::TOO_MANY_REQUESTS,
        vec![
            ("retry-after", "1".to_owned()),
            ("retry-after-ms", "5".to_owned()),
        ],
        body.to_owned(),
    );
    let (base, mock) = serve(vec![brief, sse(vec![text("ok"), stop(), DONE.to_owned()])]).await;
    let (_, error) = run(&client(config(&base)), CallOptions::default()).await;
    assert!(error.is_none(), "{error:?}");
    assert_eq!(mock.requests().len(), 2);
}

#[tokio::test]
async fn server_errors_exhaust_the_retries() {
    let failure = |body: &str| {
        Reply::Full(
            StatusCode::INTERNAL_SERVER_ERROR,
            vec![("retry-after-ms", "0".to_owned())],
            body.to_owned(),
        )
    };
    let boom = r#"{"error":{"message":"boom"}}"#;
    let (base, mock) = serve(vec![failure(boom), failure(boom), failure("")]).await;
    let (events, error) = run(&client(config(&base)), CallOptions::default()).await;
    assert!(events.is_empty(), "{events:?}");
    let error = error.expect("every attempt failed");
    assert_eq!(
        error.to_string(),
        "Failed after 3 attempts. Last error: Internal Server Error"
    );
    let LlmError::Retry {
        reason: RetryReason::MaxRetriesExceeded,
        errors,
    } = &error
    else {
        panic!("not a retry error: {error:?}");
    };
    assert_eq!(errors.len(), 3);
    assert_eq!(errors[0].to_string(), "boom");
    assert_eq!(mock.requests().len(), 3);
}

#[tokio::test]
async fn client_error_is_not_retried() {
    let body = r#"{"error":{"message":"bad model","type":"invalid_request_error"}}"#;
    let reply = Reply::Full(StatusCode::BAD_REQUEST, Vec::new(), body.to_owned());
    let (base, mock) = serve(vec![reply]).await;
    let (_, error) = run(&client(config(&base)), CallOptions::default()).await;
    let error = error.expect("bad request");
    let LlmError::Api(api) = &error else {
        panic!("not an API error: {error:?}");
    };
    assert_eq!(
        (api.status_code, api.message.as_str()),
        (Some(400), "bad model")
    );
    assert_eq!(api.response_body.as_deref(), Some(body));
    assert!(!api.is_retryable);
    assert_eq!(classify_provider_error(false, &error), None);
    assert_eq!(mock.requests().len(), 1);
}

#[tokio::test]
async fn silent_stream_trips_the_idle_timeout() {
    let reply = Reply::Sse {
        frames: vec![delta(json!({ "reasoning_content": "hmm" }))],
        hang: true,
    };
    let (base, _mock) = serve(vec![reply]).await;
    let mut config = config(&base);
    config.guards.idle_timeout = Duration::from_millis(200);
    let (events, error) = run(&client(config), CallOptions::default()).await;
    assert_eq!(events, [StreamEvent::Reasoning("hmm".to_owned())]);
    let Some(LlmError::Guard(trip)) = error else {
        panic!("no guard trip: {error:?}");
    };
    assert!(matches!(
        trip,
        GuardTrip::Timeout { kind: TimeoutKind::Idle, limit } if limit == Duration::from_millis(200)
    ));
    assert_eq!(trip.source(), RecoverySource::Timeout);
    assert!(!trip.source().is_retryable(true));
}

/// Jobs 9b62a48a / 17231091 (2026-11-04): Opus thinking with `display: omitted` streams only
/// `event: ping` for minutes. A ping is a keepalive for the idle timer, never a chunk to decode.
#[tokio::test]
async fn pings_keep_a_quiet_stream_alive() {
    let ping = (
        Duration::from_millis(100),
        "event: ping\ndata: {}\n\n".to_owned(),
    );
    let mut frames = vec![ping; 10];
    frames.extend([text("done"), stop(), DONE.to_owned()].map(|frame| (Duration::ZERO, frame)));
    let (base, _mock) = serve(vec![Reply::Paced(frames)]).await;
    let mut config = config(&base);
    config.guards.idle_timeout = Duration::from_millis(400);
    let (events, error) = run(&client(config), no_retries()).await;
    assert!(error.is_none(), "{error:?}");
    assert_eq!(
        events,
        [
            StreamEvent::Text("done".to_owned()),
            finish(FinishReason::Stop)
        ]
    );
}

#[tokio::test]
async fn long_stream_trips_the_overall_timeout() {
    let reply = Reply::Sse {
        frames: vec![text("x")],
        hang: true,
    };
    let (base, _mock) = serve(vec![reply]).await;
    let mut config = config(&base);
    config.guards.request_timeout = Duration::from_millis(300);
    let (events, error) = run(&client(config), CallOptions::default()).await;
    assert_eq!(events, [StreamEvent::Text("x".to_owned())]);
    assert!(
        matches!(
            error,
            Some(LlmError::Guard(GuardTrip::Timeout {
                kind: TimeoutKind::Overall,
                ..
            }))
        ),
        "{error:?}"
    );
}

#[tokio::test]
async fn repeated_chunks_trip_the_repetition_guard() {
    let frames = vec![
        text("ha"),
        text("ha"),
        text("ha"),
        text("ha"),
        DONE.to_owned(),
    ];
    let (base, _mock) = serve(vec![sse(frames)]).await;
    let mut config = config(&base);
    config.guards.repetition.run_length = 3;
    let (events, error) = run(&client(config), CallOptions::default()).await;
    assert_eq!(events, vec![StreamEvent::Text("ha".to_owned()); 3]);
    let Some(LlmError::Guard(GuardTrip::Repetition(trip))) = error else {
        panic!("no repetition trip: {error:?}");
    };
    assert_eq!(
        (trip.reason, trip.chunk_count),
        (TripReason::IdenticalRun, 3)
    );
}

#[tokio::test]
async fn generate_returns_the_whole_message() {
    let response = json!({
        "id": "gen-1",
        "choices": [{
            "message": {
                "role": "assistant",
                "content": "Hi",
                "reasoning_content": "hmm",
                "tool_calls": [{"id": "call_9", "type": "function", "function": {"name": "read", "arguments": "{}"}}]
            },
            "finish_reason": "tool_calls"
        }],
        "usage": {"prompt_tokens": 5, "completion_tokens": 3, "total_tokens": 8, "prompt_cache_hit_tokens": 4}
    });
    let reply = Reply::Full(StatusCode::OK, Vec::new(), response.to_string());
    let (base, mock) = serve(vec![reply]).await;
    let config = local(&base);
    let generation = client(config)
        .generate(&request(), CallOptions::default())
        .await
        .expect("generation");
    let expected = Generation {
        text: "Hi".to_owned(),
        reasoning: "hmm".to_owned(),
        tool_calls: vec![ToolCall {
            id: "call_9".to_owned(),
            name: "read".to_owned(),
            arguments: "{}".to_owned(),
        }],
        finish_reason: FinishReason::ToolCalls,
        usage: Usage {
            input_tokens: Some(5),
            output_tokens: Some(3),
            total_tokens: Some(8),
            ..Usage::default()
        },
        call_usage: Some(CallUsage {
            input: Some(5),
            output: Some(3),
            cache_hit: Some(4),
            ..CallUsage::default()
        }),
        response_id: Some("gen-1".to_owned()),
    };
    assert_eq!(generation, expected);
    let body = mock.body(0);
    assert_eq!(body["max_tokens"], 131_072);
    for key in ["stream", "stream_options", "timings_per_token"] {
        assert!(body.get(key).is_none(), "{key} in a non-stream body");
    }
}

#[tokio::test]
async fn generate_trips_the_nonstream_timeout() {
    let reply = Reply::Sse {
        frames: Vec::new(),
        hang: true,
    };
    let (base, _mock) = serve(vec![reply]).await;
    let mut config = config(&base);
    config.guards.nonstream_timeout = Duration::from_millis(200);
    let error = client(config)
        .generate(&request(), CallOptions::default())
        .await
        .expect_err("body never ends");
    assert!(
        matches!(
            error,
            LlmError::Guard(GuardTrip::Timeout {
                kind: TimeoutKind::NonstreamOverall,
                ..
            })
        ),
        "{error:?}"
    );
}

/// Reads one request: the head, then `content-length` bytes of body.
async fn read_request(socket: &mut TcpStream) {
    let mut request = Vec::new();
    let mut buffer = [0u8; 4096];
    let head_end = loop {
        let read = socket.read(&mut buffer).await.unwrap();
        assert!(read > 0, "request cut short");
        request.extend_from_slice(&buffer[..read]);
        if let Some(end) = request.windows(4).position(|window| window == b"\r\n\r\n") {
            break end + 4;
        }
    };
    let head = String::from_utf8_lossy(&request[..head_end]).to_lowercase();
    let length: usize = head
        .lines()
        .find_map(|line| line.strip_prefix("content-length:"))
        .map_or(0, |value| value.trim().parse().unwrap());
    while request.len() < head_end + length {
        let read = socket.read(&mut buffer).await.unwrap();
        assert!(read > 0, "body cut short");
        request.extend_from_slice(&buffer[..read]);
    }
}

#[tokio::test]
async fn dropped_connection_mid_stream_is_interrupted() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        read_request(&mut socket).await;
        let frame = text("partial ");
        let head = "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ntransfer-encoding: chunked\r\n\r\n";
        // One chunk, then close without the terminating `0` chunk.
        let reply = format!("{head}{:x}\r\n{frame}\r\n", frame.len());
        socket.write_all(reply.as_bytes()).await.unwrap();
        socket.shutdown().await.unwrap();
    });
    let (events, error) = run(&client(config(&base)), no_retries()).await;
    assert_eq!(events, [StreamEvent::Text("partial ".to_owned())]);
    let error = error.expect("dropped mid-stream");
    assert!(
        matches!(
            error,
            LlmError::Transport {
                transient: true,
                ..
            }
        ),
        "{error:?}"
    );
    let recovery = classify_thrown(false, &error).expect("transient drop");
    assert_eq!(recovery.source, RecoverySource::StreamInterrupted);
}

#[tokio::test]
async fn refused_connect_is_a_transient_transport_error() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    drop(listener);
    let (events, error) = run(&client(config(&base)), no_retries()).await;
    assert!(events.is_empty(), "{events:?}");
    let error = error.expect("nothing listens");
    assert!(
        matches!(
            error,
            LlmError::Transport {
                transient: true,
                ..
            }
        ),
        "{error:?}"
    );
}
