//! What the five OpenAI-compatible proxies on the bot's socket share (docs/api-proxy.md):
//! `cc_api`, `claude_api`, `chatgpt_api`, `grok_api`, `opencode_api`.
//!
//! - [`relay`]: the streaming answer loop (idle cut, error frame, keepalive, `[DONE]`).
//! - [`openai`]: OpenAI chunk / completion / usage builders.
//! - [`oauth`]: CLI-login creds, freshness, refresh answer, atomic token-file write.
//! - here: the error body, the route layers, `serves`, `uuid_v4`, effort clamping.
//!
//! The Host guard is [`crate::lan::loopback_guard`].

pub mod oauth;
pub mod openai;
pub mod relay;
#[cfg(test)]
pub mod testkit;

use axum::Router;
use axum::extract::DefaultBodyLimit;
use axum::http::StatusCode;
use axum::middleware;
use axum::response::{IntoResponse, Response};
use serde_json::json;

pub use relay::{PING, Relay, next_chunk, relay_sse};

/// The OpenAI error shape every proxy answers with: `{"error": {"message", "type"}}`.
pub fn error_body(status: StatusCode, message: impl Into<String>, kind: &str) -> Response {
    (
        status,
        axum::Json(json!({"error": {"message": message.into(), "type": kind}})),
    )
        .into_response()
}

/// `router` behind `guard` ([`crate::lan::loopback_guard`]) and the proxies' body cap
/// ([`crate::cc_api::MAX_BODY_BYTES`]).
pub fn guarded<S>(router: Router<S>, guard: crate::lan::ProxyGuard) -> Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    router
        .layer(middleware::from_fn_with_state(
            guard,
            crate::lan::loopback_guard,
        ))
        .layer(DefaultBodyLimit::max(crate::cc_api::MAX_BODY_BYTES))
}

/// Whether a provider `base_url` points at `prefix` on the bot's socket (`bot_url` =
/// `http://127.0.0.1:<port>`); `localhost` counts as `127.0.0.1`.
pub fn serves(base_url: &str, bot_url: &str, prefix: &str) -> bool {
    let base = base_url.replacen("://localhost:", "://127.0.0.1:", 1);
    base.strip_prefix(bot_url)
        .is_some_and(|rest| rest.starts_with(prefix))
}

pub fn random_bytes<const N: usize>() -> [u8; N] {
    let mut bytes = [0u8; N];
    getrandom::fill(&mut bytes).expect("OS random source");
    bytes
}

/// Format-correct UUIDv4 from 16 random bytes.
pub fn uuid_v4() -> String {
    let mut b = random_bytes::<16>();
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let hex: String = b.iter().map(|byte| format!("{byte:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

/// Whether `model` is in `list` (case-insensitive, trimmed).
pub fn listed(list: &[&str], model: &str) -> bool {
    list.iter().any(|m| m.eq_ignore_ascii_case(model.trim()))
}

/// The effort a model takes: `top` on a `capped` model becomes `down`; `None` = unchanged.
pub fn clamp_effort(
    model: &str,
    effort: &str,
    top: &str,
    capped: &[&str],
    down: &'static str,
) -> Option<&'static str> {
    (effort == top && listed(capped, model)).then_some(down)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uuid_v4_has_the_v4_shape_and_differs_per_call() {
        let id = uuid_v4();
        let parts: Vec<&str> = id.split('-').collect();
        assert_eq!(
            parts.iter().map(|p| p.len()).collect::<Vec<_>>(),
            [8, 4, 4, 4, 12]
        );
        assert!(id.chars().all(|c| c == '-' || c.is_ascii_hexdigit()));
        assert!(parts[2].starts_with('4'), "{id}");
        assert!(matches!(&parts[3][..1], "8" | "9" | "a" | "b"), "{id}");
        assert_ne!(id, uuid_v4());
    }

    #[test]
    fn clamp_effort_lowers_only_the_top_effort_on_a_listed_model() {
        let capped = ["model-a"];
        assert_eq!(
            clamp_effort(" Model-A ", "xhigh", "xhigh", &capped, "high"),
            Some("high")
        );
        assert_eq!(
            clamp_effort("model-a", "high", "xhigh", &capped, "high"),
            None
        );
        assert_eq!(
            clamp_effort("model-b", "xhigh", "xhigh", &capped, "high"),
            None
        );
    }

    #[test]
    fn serves_matches_the_prefix_on_the_bot_socket_only() {
        let bot = "http://127.0.0.1:8766";
        assert!(serves("http://localhost:8766/x/v1", bot, "/x/v1"));
        assert!(!serves("http://127.0.0.1:8766/v1", bot, "/x/v1"));
        assert!(!serves("http://10.0.0.5:8766/x/v1", bot, "/x/v1"));
    }

    #[tokio::test]
    async fn error_body_is_the_openai_error_shape() {
        let response = error_body(StatusCode::BAD_GATEWAY, "upstream: x", "upstream_error");
        assert_eq!(response.status(), 502);
        let bytes = axum::body::to_bytes(response.into_body(), 1024)
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(
            body,
            json!({"error": {"message": "upstream: x", "type": "upstream_error"}})
        );
    }
}
