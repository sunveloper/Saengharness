//! The streaming answer loop of every proxy (docs/api-proxy.md#relay): read the upstream body
//! with an idle cut ([`next_chunk`]), turn each chunk into SSE frames ([`Relay::feed`]), and on a
//! broken or idle upstream send one OpenAI error frame. What differs per proxy is pinned by its
//! [`Relay`] impl: keepalive on an untranslatable event (cc-api, claude-api, chatgpt-api), a
//! closing chunk (agy-api), `[DONE]` after a break (cc-api, claude-api, chatgpt-api) or not
//! (agy-api, grok-api, opencode-api).

use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::http::{StatusCode, header};
use axum::response::Response;
use futures_util::StreamExt;
use serde_json::{Value, json};

/// Sent for an upstream event with nothing to translate; the harness client resets its idle clock
/// on it (`common::llm` `read`).
pub const PING: &[u8] = b"event: ping\ndata: {}\n\n";
/// The OpenAI end-of-stream frame.
pub const DONE: &[u8] = b"data: [DONE]\n\n";

/// One proxy's translation of its upstream stream into SSE frames.
pub trait Relay: Send + 'static {
    /// The frames one upstream body chunk produces (may be none).
    fn feed(&mut self, bytes: &Bytes) -> Vec<Bytes>;
    /// The frames after the upstream ended (and after a break, when [`Self::finish_after_error`]).
    fn finish(&mut self) -> Vec<Bytes>;
    /// Whether a broken stream still gets [`Self::finish`] after its error frame.
    fn finish_after_error(&self) -> bool;
}

/// Forwards the upstream bytes untouched (grok-api, opencode-api: the upstream already speaks
/// OpenAI). No keepalive, no `[DONE]` of its own, nothing after a break.
pub struct Passthrough;

impl Relay for Passthrough {
    fn feed(&mut self, bytes: &Bytes) -> Vec<Bytes> {
        vec![bytes.clone()]
    }

    fn finish(&mut self) -> Vec<Bytes> {
        Vec::new()
    }

    fn finish_after_error(&self) -> bool {
        false
    }
}

/// Named SSE events (`event:` + JSON `data:`, [`crate::cc_api::stream::SseParser`]) translated one
/// by one (cc-api, claude-api, chatgpt-api). An event with nothing to translate becomes a
/// [`PING`]: Anthropic's `ping`, and the empty `thinking_delta` Opus beats every 1-2 s while it
/// thinks with `display: omitted` (jobs 9b62a48a / 17231091, 2026-11-04), still prove the turn is
/// alive. Ends with `[DONE]`, also after a break.
pub struct Events<F> {
    parser: crate::cc_api::stream::SseParser,
    translate: F,
}

impl<F> Events<F>
where
    F: FnMut(&str, &Value) -> Vec<Value> + Send + 'static,
{
    pub fn new(translate: F) -> Self {
        Self {
            parser: Default::default(),
            translate,
        }
    }
}

impl<F> Relay for Events<F>
where
    F: FnMut(&str, &Value) -> Vec<Value> + Send + 'static,
{
    fn feed(&mut self, bytes: &Bytes) -> Vec<Bytes> {
        let mut out = Vec::new();
        for (event, data) in self.parser.feed_bytes(bytes) {
            out.extend(frames(&(self.translate)(&event, &data), true));
        }
        out
    }

    fn finish(&mut self) -> Vec<Bytes> {
        vec![Bytes::from_static(DONE)]
    }

    fn finish_after_error(&self) -> bool {
        true
    }
}

/// `data: <chunk>\n\n` per translated chunk; with `keepalive`, an empty translation becomes one
/// [`PING`] (the event still proves the turn is alive, so the harness idle guard judges the
/// upstream, not the translation).
pub fn frames(out: &[Value], keepalive: bool) -> Vec<Bytes> {
    if out.is_empty() && keepalive {
        return vec![Bytes::from_static(PING)];
    }
    out.iter().map(data).collect()
}

pub fn data(chunk: &Value) -> Bytes {
    Bytes::from(format!("data: {chunk}\n\n"))
}

/// The next body chunk of a streaming upstream answer, or an error once `idle` passes with no
/// byte ([`crate::cc_api::UPSTREAM_IDLE`]).
pub async fn next_chunk<S, E>(chunks: &mut S, idle: Duration) -> Option<Result<Bytes, String>>
where
    S: futures_util::Stream<Item = Result<Bytes, E>> + Unpin,
    E: std::fmt::Display,
{
    match tokio::time::timeout(idle, chunks.next()).await {
        Ok(next) => next.map(|chunk| chunk.map_err(|err| err.to_string())),
        // silent-ok: the elapsed timer becomes the returned error; the caller logs it
        Err(_) => Some(Err(format!(
            "no data from upstream for {} s",
            idle.as_secs_f64()
        ))),
    }
}

/// The SSE response for `chunks` run through `relay` on a spawned task. `op` names the proxy in
/// the log; `fallback` is the status of the (unreachable in practice) body-build failure.
pub fn relay_sse<S, E, R>(
    chunks: S,
    idle: Duration,
    op: &'static str,
    mut relay: R,
    fallback: StatusCode,
) -> Response
where
    S: futures_util::Stream<Item = Result<Bytes, E>> + Unpin + Send + 'static,
    E: std::fmt::Display,
    R: Relay,
{
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<Result<Bytes, std::io::Error>>();
    tokio::spawn(async move {
        let mut chunks = chunks;
        while let Some(chunk) = next_chunk(&mut chunks, idle).await {
            let bytes = match chunk {
                Ok(bytes) => bytes,
                Err(err) => {
                    let finish = relay.finish_after_error();
                    tracing::warn!(op, error = %err, finish, "api-proxy: upstream stream broke");
                    let line = json!({"error": {"message": format!("upstream: {err}"), "type": "upstream_error"}});
                    if tx.send(Ok(data(&line))).is_err() || !finish {
                        return;
                    }
                    break;
                }
            };
            for frame in relay.feed(&bytes) {
                if tx.send(Ok(frame)).is_err() {
                    tracing::info!(op, "api-proxy: client left mid-stream");
                    return;
                }
            }
        }
        for frame in relay.finish() {
            if tx.send(Ok(frame)).is_err() {
                return;
            }
        }
    });
    let body = Body::from_stream(futures_util::stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|item| (item, rx))
    }));
    Response::builder()
        .header(header::CONTENT_TYPE, "text/event-stream")
        .header(header::CACHE_CONTROL, "no-cache")
        .body(body)
        .unwrap_or_else(|err| {
            tracing::error!(op, error = %err, "api-proxy: stream body not built");
            super::error_body(fallback, "stream body", "api_error")
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Feeds `chunk` text as one OpenAI content chunk, or nothing for `""`; ends with `end`.
    struct Echo {
        keepalive: bool,
        end: Vec<Bytes>,
        after_error: bool,
    }

    impl Relay for Echo {
        fn feed(&mut self, bytes: &Bytes) -> Vec<Bytes> {
            let out: Vec<Value> = if bytes.is_empty() {
                Vec::new()
            } else {
                vec![json!({"c": String::from_utf8_lossy(bytes)})]
            };
            frames(&out, self.keepalive)
        }

        fn finish(&mut self) -> Vec<Bytes> {
            std::mem::take(&mut self.end)
        }

        fn finish_after_error(&self) -> bool {
            self.after_error
        }
    }

    fn echo(keepalive: bool, after_error: bool) -> Echo {
        Echo {
            keepalive,
            end: vec![Bytes::from_static(DONE)],
            after_error,
        }
    }

    async fn run<R: Relay>(items: Vec<Result<Bytes, String>>, relay: R) -> String {
        let response = relay_sse(
            futures_util::stream::iter(items),
            Duration::from_secs(5),
            "test",
            relay,
            StatusCode::BAD_GATEWAY,
        );
        assert_eq!(
            response.headers()[header::CONTENT_TYPE],
            "text/event-stream"
        );
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap();
        String::from_utf8(bytes.to_vec()).unwrap()
    }

    #[tokio::test]
    async fn an_untranslatable_event_is_a_keepalive_only_when_asked() {
        let items = vec![Ok(Bytes::from("a")), Ok(Bytes::new())];
        let kept = run(items.clone(), echo(true, true)).await;
        assert_eq!(
            kept,
            "data: {\"c\":\"a\"}\n\nevent: ping\ndata: {}\n\ndata: [DONE]\n\n"
        );
        let dropped = run(items, echo(false, true)).await;
        assert_eq!(dropped, "data: {\"c\":\"a\"}\n\ndata: [DONE]\n\n");
    }

    #[tokio::test]
    async fn a_break_sends_one_error_frame_then_finishes_only_when_asked() {
        let items = vec![
            Ok(Bytes::from("a")),
            Err("reset".to_owned()),
            Ok(Bytes::from("never")),
        ];
        let error =
            "data: {\"error\":{\"message\":\"upstream: reset\",\"type\":\"upstream_error\"}}\n\n";
        let finished = run(items.clone(), echo(true, true)).await;
        assert_eq!(
            finished,
            format!("data: {{\"c\":\"a\"}}\n\n{error}data: [DONE]\n\n")
        );
        let stopped = run(items, echo(true, false)).await;
        assert_eq!(stopped, format!("data: {{\"c\":\"a\"}}\n\n{error}"));
    }

    #[tokio::test]
    async fn events_ping_an_empty_translation_and_end_with_done_even_after_a_break() {
        let translate = |event: &str, data: &Value| -> Vec<Value> {
            if event == "ping" {
                Vec::new()
            } else {
                vec![json!({"t": data["t"]})]
            }
        };
        let items = vec![
            Ok(Bytes::from(
                "event: ping\ndata: {}\n\nevent: x\ndata: {\"t\"",
            )),
            Ok(Bytes::from(":1}\n\n")),
            Err("reset".to_owned()),
        ];
        let out = run(items, Events::new(translate)).await;
        assert_eq!(
            out,
            "event: ping\ndata: {}\n\ndata: {\"t\":1}\n\n\
             data: {\"error\":{\"message\":\"upstream: reset\",\"type\":\"upstream_error\"}}\n\n\
             data: [DONE]\n\n"
        );
    }

    #[tokio::test]
    async fn passthrough_forwards_bytes_and_adds_nothing() {
        let items = vec![
            Ok(Bytes::from("data: x\n\n")),
            Ok(Bytes::from("data: [DONE]\n\n")),
        ];
        assert_eq!(run(items, Passthrough).await, "data: x\n\ndata: [DONE]\n\n");
        let broken = vec![Ok(Bytes::from("data: x\n\n")), Err("cut".to_owned())];
        let out = run(broken, Passthrough).await;
        assert!(
            out.ends_with("upstream: cut\",\"type\":\"upstream_error\"}}\n\n"),
            "{out}"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_silent_upstream_is_cut_after_idle() {
        let silent = futures_util::stream::pending::<Result<Bytes, String>>();
        let mut silent = Box::pin(silent);
        let next = next_chunk(&mut silent, Duration::from_secs(3)).await;
        assert_eq!(next, Some(Err("no data from upstream for 3 s".to_owned())));
        let mut done = futures_util::stream::iter(Vec::<Result<Bytes, String>>::new());
        assert_eq!(next_chunk(&mut done, Duration::from_secs(3)).await, None);
    }
}
