//! CLI-login OAuth pieces the proxies share (docs/api-proxy.md#oauth): the creds shape of the
//! Claude and agy logins, the 5-minute freshness lead, the token endpoint's refresh answer, and
//! the atomic write-back onto a file the CLI reads concurrently. The refresh HTTP call and each
//! file's own shape stay with the provider (`*/token.rs`).

use std::path::Path;

use serde_json::Value;

/// Refresh this long before expiry so a turn never starts on a dead token.
pub const REFRESH_LEAD_MS: i64 = 5 * 60 * 1000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Creds {
    pub access_token: String,
    pub refresh_token: String,
    /// Milliseconds since the epoch.
    pub expires_at_ms: i64,
}

/// A token this far from expiry is still good for a whole turn.
pub fn fresh(expires_at_ms: i64, now_ms: i64) -> bool {
    expires_at_ms - now_ms > REFRESH_LEAD_MS
}

pub use common::clock::millis_i64 as now_ms;

/// Token endpoint answer → creds. `expires_in` is seconds (absent = 1 h); a missing or blank
/// `refresh_token` keeps `previous_refresh` (no rotation). `None` = no access token.
pub fn parse_refresh(body: &Value, previous_refresh: &str, now_ms: i64) -> Option<Creds> {
    let access_token = body.get("access_token")?.as_str()?.trim().to_owned();
    if access_token.is_empty() {
        return None;
    }
    let refresh_token = body
        .get("refresh_token")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .unwrap_or(previous_refresh)
        .to_owned();
    let expires_in = body
        .get("expires_in")
        .and_then(Value::as_i64)
        .unwrap_or(3600);
    Some(Creds {
        access_token,
        refresh_token,
        expires_at_ms: now_ms + expires_in * 1000,
    })
}

/// Writes `text` to `path` through a temp file beside it (`path` with extension `temp_ext`) and a
/// rename, so a concurrent reader (the CLI) never sees a half-written file. The error names the
/// step: `temp: …` or `rename: …`.
pub fn replace_file(path: &Path, temp_ext: &str, text: &str) -> std::io::Result<()> {
    let temp = path.with_extension(temp_ext);
    let step =
        |name: &str, err: std::io::Error| std::io::Error::new(err.kind(), format!("{name}: {err}"));
    std::fs::write(&temp, text).map_err(|err| step("temp", err))?;
    std::fs::rename(&temp, path).map_err(|err| step("rename", err))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn fresh_needs_more_than_the_lead() {
        let now = 1_000_000_000;
        assert!(fresh(now + REFRESH_LEAD_MS + 1, now));
        assert!(!fresh(now + REFRESH_LEAD_MS, now));
        assert!(!fresh(0, now));
        assert!(now_ms() > 1_700_000_000_000);
    }

    #[test]
    fn a_refresh_answer_keeps_the_old_refresh_token_unless_rotated() {
        let kept = parse_refresh(&json!({"access_token": " a "}), "old", 10).unwrap();
        assert_eq!(
            kept,
            Creds {
                access_token: "a".into(),
                refresh_token: "old".into(),
                expires_at_ms: 10 + 3_600_000,
            }
        );
        let rotated = parse_refresh(
            &json!({"access_token": "a", "refresh_token": "new", "expires_in": 60}),
            "old",
            0,
        )
        .unwrap();
        assert_eq!(
            (rotated.refresh_token.as_str(), rotated.expires_at_ms),
            ("new", 60_000)
        );
        assert!(parse_refresh(&json!({"access_token": " "}), "old", 0).is_none());
        assert!(parse_refresh(&json!({}), "old", 0).is_none());
    }

    #[test]
    fn replace_file_leaves_no_temp_and_names_a_failed_step() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("auth.json");
        std::fs::write(&path, "old").unwrap();
        replace_file(&path, "json.tmp", "new").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "new");
        assert!(!path.with_extension("json.tmp").exists());
        let missing = dir.path().join("no-such-dir").join("auth.json");
        let err = replace_file(&missing, "json.tmp", "x").unwrap_err();
        assert!(err.to_string().starts_with("temp: "), "{err}");
    }
}
