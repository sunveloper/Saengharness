//! The Grok CLI's OAuth login: read `<grok home>/auth.json`, decide whether its access token is
//! close to expiry, build the refresh form, and merge a refreshed token back into that same file
//! (the file the CLI itself reads), keeping every other field.
//!
//! Shape (CLI 1.0.88, read 2026-11-17): one top-level entry (`"<issuer>::<client id>"`) whose
//! object holds `key` (the access token, sent as `Bearer`), `refresh_token`, `expires_at`
//! (RFC 3339), `oidc_issuer`, `oidc_client_id`, `auth_mode` (`oidc`) and account fields the bot
//! never reads but must keep (`user_id`, `email`, `team_id`, ...).

use std::path::{Path, PathBuf};

use chrono::DateTime;
use serde_json::Value;

/// Refresh this long before `expires_at` (shared with every proxy login).
pub use crate::api_proxy::oauth::REFRESH_LEAD_MS;
/// The issuer when the file names none (the CLI's own default).
pub const DEFAULT_ISSUER: &str = "https://auth.x.ai";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Creds {
    /// The top-level entry name the login sits under (written back to the same entry).
    pub entry: String,
    pub access_token: String,
    pub refresh_token: String,
    /// Milliseconds since the epoch, decoded from `expires_at`; 0 = unreadable (forces a refresh).
    pub expires_at_ms: i64,
    pub issuer: String,
    pub client_id: String,
}

/// `<grok home>/auth.json`: `grok_home` = env `GROK_HOME` when set and non-blank, else
/// `<home>/.grok` (the CLI's own rule).
pub fn path_in(home: &Path, grok_home: Option<&str>) -> PathBuf {
    grok_home
        .map(str::trim)
        .filter(|dir| !dir.is_empty())
        .map_or_else(|| home.join(".grok"), PathBuf::from)
        .join("auth.json")
}

/// RFC 3339 `expires_at` → epoch ms; unreadable = 0 (forces a refresh).
pub fn expiry_ms(value: &Value) -> i64 {
    value
        .as_str()
        .and_then(|text| DateTime::parse_from_rfc3339(text).ok())
        .map(|time| time.timestamp_millis())
        .unwrap_or(0)
}

/// The login entry: the first top-level object carrying a non-empty `key`.
fn entry(doc: &Value) -> Option<(&String, &Value)> {
    doc.as_object()?.iter().find(|(_, value)| {
        value
            .get("key")
            .and_then(Value::as_str)
            .is_some_and(|key| !key.trim().is_empty())
    })
}

/// Parses the file text. `Err` carries the reason for the 401 body (never a token).
pub fn parse(text: &str) -> Result<Creds, String> {
    let doc: Value = serde_json::from_str(text).map_err(|err| format!("grok auth.json: {err}"))?;
    let (name, login) =
        entry(&doc).ok_or_else(|| "grok auth.json holds no login with a key".to_string())?;
    let field = |key: &str| {
        login
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_owned)
    };
    Ok(Creds {
        entry: name.clone(),
        // silent-ok: `entry` only matches a login whose key is non-empty
        access_token: field("key").unwrap_or_default(),
        // silent-ok: a login without a refresh token still works until it expires
        refresh_token: field("refresh_token").unwrap_or_default(),
        expires_at_ms: expiry_ms(login.get("expires_at").unwrap_or(&Value::Null)),
        issuer: field("oidc_issuer").unwrap_or_else(|| DEFAULT_ISSUER.to_owned()),
        // silent-ok: no client id = the refresh is refused with that reason
        client_id: field("oidc_client_id").unwrap_or_default(),
    })
}

/// Reads and parses `path`. `Err` names the path and the reason.
pub fn read(path: &Path) -> Result<Creds, String> {
    let text = std::fs::read_to_string(path).map_err(|err| {
        format!(
            "no Grok CLI login at {} ({err}); run `grok login`",
            path.display()
        )
    })?;
    parse(&text)
}

pub use crate::api_proxy::oauth::fresh;

/// `<issuer>/.well-known/openid-configuration`.
pub fn discovery_url(issuer: &str) -> String {
    format!(
        "{}/.well-known/openid-configuration",
        issuer.trim_end_matches('/')
    )
}

/// The token endpoint when discovery fails: `<issuer>/oauth2/token` (what x.ai's discovery
/// named on 2026-11-17).
pub fn fallback_token_url(issuer: &str) -> String {
    format!("{}/oauth2/token", issuer.trim_end_matches('/'))
}

/// The refresh request body (form-urlencoded, a public client: no secret).
pub fn refresh_form(refresh_token: &str, client_id: &str) -> String {
    form_urlencoded::Serializer::new(String::new())
        .append_pair("grant_type", "refresh_token")
        .append_pair("refresh_token", refresh_token)
        .append_pair("client_id", client_id)
        .finish()
}

/// Token endpoint answer → creds. `expires_in` is seconds (absent = 1 h); a missing
/// `refresh_token` keeps the old one (no rotation).
pub fn parse_refresh(body: &Value, previous: &Creds, now_ms: i64) -> Option<Creds> {
    let access_token = body.get("access_token")?.as_str()?.trim().to_owned();
    if access_token.is_empty() {
        return None;
    }
    let refresh_token = body
        .get("refresh_token")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .unwrap_or(&previous.refresh_token)
        .to_owned();
    let expires_in = body
        .get("expires_in")
        .and_then(Value::as_i64)
        .unwrap_or(3600);
    Some(Creds {
        access_token,
        refresh_token,
        expires_at_ms: now_ms + expires_in * 1000,
        ..previous.clone()
    })
}

/// `expires_at` in the CLI's own shape (`2026-11-17T12:26:45.827136Z`).
pub fn expiry_text(expires_at_ms: i64) -> String {
    DateTime::from_timestamp_millis(expires_at_ms)
        // silent-ok: an out-of-range value writes the epoch, which forces a refresh on the next read
        .unwrap_or_default()
        .to_rfc3339_opts(chrono::SecondsFormat::Micros, true)
}

/// The file text with `creds` merged into its login entry: `key`, `refresh_token`, `expires_at`
/// replaced, every other field and entry kept in place (`serde_json` `preserve_order`).
pub fn merged(text: &str, creds: &Creds) -> Result<String, String> {
    let mut doc: Value =
        serde_json::from_str(text).map_err(|err| format!("grok auth.json: {err}"))?;
    let login = doc
        .get_mut(&creds.entry)
        .and_then(Value::as_object_mut)
        .ok_or_else(|| format!("grok auth.json lost the login entry {}", creds.entry))?;
    login.insert("key".into(), Value::String(creds.access_token.clone()));
    if !creds.refresh_token.is_empty() {
        login.insert(
            "refresh_token".into(),
            Value::String(creds.refresh_token.clone()),
        );
    }
    login.insert(
        "expires_at".into(),
        Value::String(expiry_text(creds.expires_at_ms)),
    );
    let mut out =
        serde_json::to_string_pretty(&doc).map_err(|err| format!("grok auth.json: {err}"))?;
    if text.ends_with('\n') {
        out.push('\n');
    }
    Ok(out)
}

/// Merges `creds` into the file on disk: re-read, [`merged`], temp file beside it, rename onto
/// it (a concurrent reader, the CLI, never sees a half-written file).
pub fn write(path: &Path, creds: &Creds) -> Result<(), String> {
    let text =
        std::fs::read_to_string(path).map_err(|err| format!("grok auth.json unreadable: {err}"))?;
    let out = merged(&text, creds)?;
    crate::api_proxy::oauth::replace_file(path, "json.saengharness.tmp", &out)
        .map_err(|err| format!("grok auth.json {err}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const ENTRY: &str = "https://auth.x.ai::b1a00492-073a-47ea-816f-4c329264a828";

    /// The CLI's shape, unknown fields included, pretty with no trailing newline (as on disk).
    fn file() -> String {
        serde_json::to_string_pretty(&json!({ENTRY: {
            "key": "eyJ.old",
            "auth_mode": "oidc",
            "create_time": "2026-11-01T00:00:00.000000Z",
            "user_id": "u-1",
            "email": "a@b.c",
            "team_zero_data_retention": false,
            "coding_data_retention_opt_out": true,
            "refresh_token": "rt-old",
            "expires_at": "2026-11-17T12:26:45.827136Z",
            "oidc_issuer": "https://auth.x.ai",
            "oidc_client_id": "b1a00492-073a-47ea-816f-4c329264a828"
        }}))
        .unwrap()
    }

    #[test]
    fn the_login_entry_parses_with_its_issuer_and_client() {
        let creds = parse(&file()).unwrap();
        assert_eq!(creds.entry, ENTRY);
        assert_eq!(creds.access_token, "eyJ.old");
        assert_eq!(creds.refresh_token, "rt-old");
        assert_eq!(creds.issuer, "https://auth.x.ai");
        assert_eq!(creds.client_id, "b1a00492-073a-47ea-816f-4c329264a828");
        assert_eq!(
            creds.expires_at_ms,
            DateTime::parse_from_rfc3339("2026-11-17T12:26:45.827136Z")
                .unwrap()
                .timestamp_millis()
        );
        let bare = parse(&json!({"x": {"key": "k"}}).to_string()).unwrap();
        assert_eq!(bare.issuer, DEFAULT_ISSUER, "no issuer = the CLI default");
        assert_eq!(bare.expires_at_ms, 0, "no expiry forces a refresh");
    }

    #[test]
    fn a_missing_or_keyless_file_is_a_named_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("auth.json");
        assert!(read(&path).unwrap_err().contains("grok login"));
        std::fs::write(&path, "{\"x\": {\"key\": \"\"}}").unwrap();
        assert_eq!(
            read(&path).unwrap_err(),
            "grok auth.json holds no login with a key"
        );
        std::fs::write(&path, "not json").unwrap();
        assert!(read(&path).unwrap_err().starts_with("grok auth.json:"));
    }

    #[test]
    fn grok_home_overrides_the_home_dir() {
        let home = Path::new("C:/Users/me");
        assert_eq!(path_in(home, None), home.join(".grok").join("auth.json"));
        assert_eq!(
            path_in(home, Some("  ")),
            home.join(".grok").join("auth.json")
        );
        assert_eq!(
            path_in(home, Some("D:/g")),
            Path::new("D:/g").join("auth.json")
        );
    }

    #[test]
    fn a_token_within_five_minutes_of_expiry_is_refreshed() {
        let now = 1_000_000_000_000;
        assert!(fresh(now + 3_600_000, now));
        assert!(fresh(now + REFRESH_LEAD_MS + 1, now));
        assert!(!fresh(now + REFRESH_LEAD_MS, now), "inside the lead");
        assert!(!fresh(now - 1, now), "past");
        assert!(!fresh(0, now), "unreadable");
    }

    #[test]
    fn the_refresh_form_and_endpoints_follow_the_issuer() {
        assert_eq!(
            refresh_form("rt/+=1", "cid"),
            "grant_type=refresh_token&refresh_token=rt%2F%2B%3D1&client_id=cid"
        );
        assert_eq!(
            discovery_url("https://auth.x.ai/"),
            "https://auth.x.ai/.well-known/openid-configuration"
        );
        assert_eq!(
            fallback_token_url("https://auth.x.ai"),
            "https://auth.x.ai/oauth2/token"
        );
    }

    #[test]
    fn a_refresh_answer_keeps_the_old_refresh_token_unless_rotated() {
        let now = 1_000_000_000_000;
        let old = parse(&file()).unwrap();
        let kept = parse_refresh(
            &json!({"access_token": "new", "expires_in": 21600}),
            &old,
            now,
        )
        .unwrap();
        assert_eq!(kept.access_token, "new");
        assert_eq!(kept.refresh_token, "rt-old");
        assert_eq!(kept.expires_at_ms, now + 21_600_000);
        assert_eq!(kept.entry, ENTRY);
        let rotated = parse_refresh(
            &json!({"access_token": "n", "refresh_token": "rt-new"}),
            &old,
            now,
        )
        .unwrap();
        assert_eq!(rotated.refresh_token, "rt-new");
        assert_eq!(rotated.expires_at_ms, now + 3_600_000, "default 1 h");
        assert!(parse_refresh(&json!({"access_token": " "}), &old, now).is_none());
        assert!(parse_refresh(&json!({"error": "invalid_grant"}), &old, now).is_none());
    }

    #[test]
    fn write_back_keeps_every_other_field_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("auth.json");
        let before = file();
        std::fs::write(&path, &before).unwrap();
        let mut creds = parse(&before).unwrap();
        creds.access_token = "eyJ.new".into();
        creds.refresh_token = "rt-new".into();
        creds.expires_at_ms = 1_794_918_408_000;
        write(&path, &creds).unwrap();
        let after = std::fs::read_to_string(&path).unwrap();
        assert!(!after.ends_with('\n'), "no newline added");
        let (old, new): (Value, Value) = (
            serde_json::from_str(&before).unwrap(),
            serde_json::from_str(&after).unwrap(),
        );
        let (old, new) = (&old[ENTRY], &new[ENTRY]);
        assert_eq!(new["key"], "eyJ.new");
        assert_eq!(new["refresh_token"], "rt-new");
        assert_eq!(new["expires_at"], "2026-11-17T12:26:48.000000Z");
        let keys = |v: &Value| v.as_object().unwrap().keys().cloned().collect::<Vec<_>>();
        assert_eq!(keys(old), keys(new), "same fields, same order");
        for (name, value) in old.as_object().unwrap() {
            if !["key", "refresh_token", "expires_at"].contains(&name.as_str()) {
                assert_eq!(&new[name], value, "{name} kept");
            }
        }
        assert!(
            !path.with_extension("json.saengharness.tmp").exists(),
            "temp renamed"
        );
        assert_eq!(read(&path).unwrap().access_token, "eyJ.new");
    }

    #[test]
    fn write_back_keeps_a_trailing_newline_and_an_unrotated_refresh_token() {
        let text = format!("{}\n", file());
        let mut creds = parse(&text).unwrap();
        creds.refresh_token = String::new();
        let out = merged(&text, &creds).unwrap();
        assert!(out.ends_with("}\n"));
        assert_eq!(parse(&out).unwrap().refresh_token, "rt-old");
        creds.entry = "gone".into();
        assert!(
            merged(&text, &creds)
                .unwrap_err()
                .contains("lost the login entry")
        );
        assert!(merged("[", &creds).is_err());
        let dir = tempfile::tempdir().unwrap();
        assert!(
            write(&dir.path().join("none.json"), &creds)
                .unwrap_err()
                .contains("unreadable")
        );
    }
}
