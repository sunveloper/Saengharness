//! OpenCode Go (Subscription): the client identity its gateway requires.
//!
//! The Go lane (`https://opencode.ai/zen/go/v1`) is OpenAI-compatible, but a request without
//! `x-opencode-session` answers `400 MissingSessionID` (measured 2026-11-11), so the Anvil
//! provider [`PROVIDER`] sends the same identity set OmniRoute synthesizes for its `opencode-go`
//! provider (`open-sse/utils/opencodeHeaders.ts` `applyCliDefaults` / `canonicalId`,
//! `opencodeSessionIdentity.ts`): `x-opencode-session` in the canonical `ses_` shape, plus
//! `x-opencode-request`, `x-opencode-client` and `x-opencode-project`.
//!
//! One conversation mints one id: the seed is the Discord channel, so every turn of a thread
//! reuses its `ses_` value (upstream prompt-cache affinity and routing), and a new thread gets a
//! new one. The value encodes OpenCode CLI's `Identifier.descending()` (`~((ts << 12) | counter)`
//! over 48 bits) with the counter pinned to 1, the same encoding OmniRoute's `canonicalId` mints.

use sha2::{Digest, Sha256};

/// The host whose gateway takes these headers (the Go and Zen lanes share it).
pub const HOST: &str = "opencode.ai";
/// The `[provider_<name>]` the shipped pair uses ([`crate::backend_taxonomy`] names it
/// `OpenCode Go (Subscription)`).
pub const PROVIDER: &str = "opencode_go";

const BASE62: &[u8; 62] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
/// OpenCode's within-millisecond sequence, pinned: the gateway only accepts the 12-bit window
/// `0xFC0..=0xFFF`, which `~1` lands in.
const COUNTER: u64 = 1;
const MASK_48: u64 = (1 << 48) - 1;
/// Bits the seed hash may carry into the inverted low-48.
const TS_MASK: u64 = (1 << 36) - 1;

/// The header set for a profile on `base_url`, JSON (the harness's `SAENGHARNESS_LLM_HEADERS`
/// shape); `None` for any other host, so the headers never ride a DeepSeek / z.ai call.
pub fn headers_for(base_url: &str, seed: &str) -> Option<String> {
    (common::config::profiles::host(base_url) == HOST).then(|| headers_json(seed))
}

/// The identity headers of conversation `seed` as a JSON object.
pub fn headers_json(seed: &str) -> String {
    serde_json::json!({
        "x-opencode-session": session_id(seed),
        "x-opencode-request": request_id(seed),
        "x-opencode-client": "desktop",
        "x-opencode-project": "global",
    })
    .to_string()
}

/// `ses_` + 12 hex (the descending time part) + 14 base62.
pub fn session_id(seed: &str) -> String {
    let bytes = hash("ses_", seed);
    let hashed = ((u64::from(bytes[0]) << 28)
        | (u64::from(bytes[1]) << 20)
        | (u64::from(bytes[2]) << 12)
        | (u64::from(bytes[3]) << 4)
        | (u64::from(bytes[4]) >> 4))
        & TS_MASK;
    let value = !((hashed << 12) | COUNTER) & MASK_48;
    format!("ses_{value:012x}{}", base62(&bytes, 14))
}

/// `msg_` + 12 hex + 14 base62 (the request id; the gateway does not value-check it).
pub fn request_id(seed: &str) -> String {
    let bytes = hash("msg_", seed);
    let hex: String = bytes[..6].iter().map(|b| format!("{b:02x}")).collect();
    format!("msg_{hex}{}", base62(&bytes, 14))
}

fn hash(prefix: &str, seed: &str) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(b"opencode\0");
    hasher.update(prefix.as_bytes());
    hasher.update(b"\0");
    hasher.update(seed.as_bytes());
    hasher.finalize().into()
}

/// 14 base62 chars from the hash's bytes 6..20 (`base62From(bytes.subarray(6), 14)`).
fn base62(bytes: &[u8; 32], len: usize) -> String {
    bytes[6..]
        .iter()
        .take(len)
        .map(|byte| BASE62[usize::from(byte % 62)] as char)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `ses_` + 12 lowercase hex + 14 base62; the hex time part decodes into the counter window.
    #[test]
    fn the_session_id_has_the_canonical_opencode_shape() {
        let id = session_id("1234567890");
        assert_eq!(id.len(), 30, "{id}");
        let (hex, tail) = id["ses_".len()..].split_at(12);
        assert!(hex.bytes().all(|b| b.is_ascii_hexdigit()), "{id}");
        assert!(tail.bytes().all(|b| b.is_ascii_alphanumeric()), "{id}");
        let value = u64::from_str_radix(hex, 16).expect("hex");
        // `~((ts << 12) | 1)` leaves the low 12 bits as `~1 & 0xFFF` = 0xFFE.
        assert_eq!(value & 0xFFF, 0xFFE, "{id}");
    }

    /// Stable per conversation across turns and renames of the process: the same seed mints the
    /// same ids, another seed mints another pair.
    #[test]
    fn ids_are_stable_per_seed_and_distinct_across_seeds() {
        assert_eq!(session_id("thread-1"), session_id("thread-1"));
        assert_eq!(request_id("thread-1"), request_id("thread-1"));
        assert_ne!(session_id("thread-1"), session_id("thread-2"));
        assert_ne!(request_id("thread-1"), request_id("thread-2"));
        assert_ne!(session_id("thread-1"), request_id("thread-1"));
        let id = request_id("1234567890");
        assert_eq!(id.len(), 30, "{id}");
        assert!(id.starts_with("msg_"), "{id}");
    }

    /// The header JSON carries the full identity set, only for the OpenCode host.
    #[test]
    fn headers_are_json_and_only_for_the_opencode_host() {
        let json = headers_for("https://opencode.ai/zen/go/v1", "thread-1").expect("opencode host");
        let value: serde_json::Value = serde_json::from_str(&json).expect("JSON");
        assert_eq!(
            value["x-opencode-session"],
            serde_json::Value::String(session_id("thread-1"))
        );
        assert_eq!(
            value["x-opencode-request"],
            serde_json::Value::String(request_id("thread-1"))
        );
        assert_eq!(value["x-opencode-client"], "desktop");
        assert_eq!(value["x-opencode-project"], "global");
        for other in [
            "https://api.deepseek.com",
            "https://api.z.ai/api/paas/v4/",
            "http://127.0.0.1:8080/v1",
        ] {
            assert_eq!(headers_for(other, "thread-1"), None, "{other}");
        }
    }
}
