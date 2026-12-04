//! The Claude Code OAuth credential: read the account dir's `.credentials.json`, decide whether it
//! is close to expiry, and merge a refreshed token back into that same file (the file the CLI
//! itself reads). Mirrors OmniRoute's `open-sse/services/tokenRefresh/providers/claudeOAuth.ts`.

use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

/// Claude Code's public OAuth client id (the CLI's own; the token endpoint checks it).
pub const CLIENT_ID: &str = "9d1c250a-e61b-44d9-88ed-5944d1962f5e";
pub const TOKEN_URL: &str = "https://api.anthropic.com/v1/oauth/token";
/// `expires_at_ms` is the CLI's own `expiresAt` (ms); freshness and the refresh answer are shared.
pub use crate::api_proxy::oauth::{Creds, REFRESH_LEAD_MS, fresh, parse_refresh};

/// `<dir>/.credentials.json`.
pub fn path(dir: &str) -> PathBuf {
    Path::new(dir).join(".credentials.json")
}

/// Reads the account's Claude OAuth block. `Err` carries the reason for the 401 body.
pub fn read(dir: &str) -> Result<Creds, String> {
    let file = path(dir);
    let text = std::fs::read_to_string(&file)
        .map_err(|err| format!("no Claude OAuth credentials in that account dir ({err})"))?;
    let doc: Value = serde_json::from_str(&text).map_err(|err| format!("credentials: {err}"))?;
    let oauth = doc
        .get("claudeAiOauth")
        .ok_or_else(|| "credentials carry no claudeAiOauth block".to_string())?;
    let field = |key: &str| {
        oauth
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_owned)
    };
    // silent-ok: a missing refresh token is the logged-out case, answered right below.
    let refresh_token = field("refreshToken").unwrap_or_default();
    let Some(access_token) = field("accessToken") else {
        // A logout that cleared only the access token leaves a refresh token that still works:
        // hand the creds on as stale (expiry 0) so the caller refreshes instead of failing the
        // turn as a non-retryable auth error. No refresh token = really logged out.
        if refresh_token.is_empty() {
            return Err("claudeAiOauth.accessToken is empty".to_string());
        }
        tracing::info!(
            op = "credentials",
            next = "refresh",
            "cc-api: access token empty"
        );
        return Ok(Creds {
            access_token: String::new(),
            refresh_token,
            expires_at_ms: 0,
        });
    };
    Ok(Creds {
        access_token,
        refresh_token,
        expires_at_ms: oauth.get("expiresAt").and_then(Value::as_i64).unwrap_or(0),
    })
}

/// Merges new tokens into the account's `.credentials.json`, keeping every other key the CLI
/// wrote there (scopes, subscriptionType, unrelated blocks).
pub fn write(dir: &str, creds: &Creds) -> std::io::Result<()> {
    let file = path(dir);
    let mut doc: Value = std::fs::read_to_string(&file)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_else(|| Value::Object(Map::new()));
    let Some(root) = doc.as_object_mut() else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "credentials.json is not an object",
        ));
    };
    let oauth = root
        .entry("claudeAiOauth")
        .or_insert_with(|| Value::Object(Map::new()));
    let Some(oauth) = oauth.as_object_mut() else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "claudeAiOauth is not an object",
        ));
    };
    oauth.insert(
        "accessToken".into(),
        Value::String(creds.access_token.clone()),
    );
    if !creds.refresh_token.is_empty() {
        oauth.insert(
            "refreshToken".into(),
            Value::String(creds.refresh_token.clone()),
        );
    }
    oauth.insert("expiresAt".into(), Value::from(creds.expires_at_ms));
    let text = serde_json::to_string_pretty(&doc)?;
    crate::api_proxy::oauth::replace_file(&file, "json.tmp", &(text + "\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn write_credentials(dir: &Path, doc: Value) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join(".credentials.json"), doc.to_string()).unwrap();
    }

    #[test]
    fn reads_the_claude_oauth_block() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().to_string_lossy().into_owned();
        write_credentials(
            temp.path(),
            json!({"claudeAiOauth": {
                "accessToken": " sk-ant-oat01-x ",
                "refreshToken": "sk-ant-ort01-y",
                "expiresAt": 1760000000000_i64
            }}),
        );
        assert_eq!(
            read(&dir),
            Ok(Creds {
                access_token: "sk-ant-oat01-x".into(),
                refresh_token: "sk-ant-ort01-y".into(),
                expires_at_ms: 1760000000000,
            })
        );
    }

    #[test]
    fn a_missing_or_partial_file_is_a_named_error() {
        let temp = tempfile::tempdir().unwrap();
        let empty = temp.path().to_string_lossy().into_owned();
        assert!(
            read(&empty)
                .unwrap_err()
                .contains("no Claude OAuth credentials")
        );

        let dir = temp.path().join("acct");
        write_credentials(&dir, json!({"claudeAiOauth": {"accessToken": "  "}}));
        assert_eq!(
            read(&dir.to_string_lossy()).unwrap_err(),
            "claudeAiOauth.accessToken is empty"
        );
        write_credentials(&dir, json!({"other": 1}));
        assert_eq!(
            read(&dir.to_string_lossy()).unwrap_err(),
            "credentials carry no claudeAiOauth block"
        );
    }

    /// A logout that cleared only the access token still holds a refresh token: hand it on as
    /// stale, so `cc_api::access_token` refreshes it instead of failing the turn for good.
    #[test]
    fn an_empty_access_token_with_a_refresh_token_is_refreshable() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().to_string_lossy().into_owned();
        write_credentials(
            temp.path(),
            json!({"claudeAiOauth": {"accessToken": "", "refreshToken": "r"}}),
        );
        assert_eq!(
            read(&dir),
            Ok(Creds {
                access_token: String::new(),
                refresh_token: "r".into(),
                expires_at_ms: 0,
            })
        );
    }

    #[test]
    fn write_keeps_the_other_keys_the_cli_wrote() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().to_string_lossy().into_owned();
        write_credentials(
            temp.path(),
            json!({
                "claudeAiOauth": {"accessToken": "old", "refreshToken": "r", "expiresAt": 1, "scopes": ["user:inference"], "subscriptionType": "max"},
                "installMethod": "native"
            }),
        );
        let creds = Creds {
            access_token: "new".into(),
            refresh_token: "r2".into(),
            expires_at_ms: 42,
        };
        write(&dir, &creds).unwrap();
        let doc: Value = serde_json::from_str(
            &std::fs::read_to_string(temp.path().join(".credentials.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(doc["claudeAiOauth"]["accessToken"], "new");
        assert_eq!(doc["claudeAiOauth"]["refreshToken"], "r2");
        assert_eq!(doc["claudeAiOauth"]["expiresAt"], 42);
        assert_eq!(doc["claudeAiOauth"]["subscriptionType"], "max");
        assert_eq!(doc["installMethod"], "native");
        assert_eq!(read(&dir).unwrap().access_token, "new");
        assert!(
            !temp.path().join(".credentials.json.tmp").exists(),
            "the temp file is renamed, not left behind"
        );
    }
}
