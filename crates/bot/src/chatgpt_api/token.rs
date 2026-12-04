//! The Codex CLI's ChatGPT login: read `<codex home>/auth.json`, decide whether its access token
//! is close to expiry (the JWT's own `exp`), build the refresh form, and merge a refreshed token
//! back into that same file (the file the CLI itself reads), keeping every other field.
//!
//! Shape (CLI 0.170.0, read 2026-11-19): `auth_mode` (`chatgpt`), `OPENAI_API_KEY` (null),
//! `tokens` { `id_token`, `access_token` (a JWT from `auth.openai.com`, sent as `Bearer`),
//! `refresh_token`, `account_id` (sent as `chatgpt-account-id`), `oauth_provenance` { `issuer`,
//! `client_id` }, `login_owner_id` }, `last_refresh` (RFC 3339).

use std::path::{Path, PathBuf};

use base64::Engine as _;
use chrono::DateTime;
use serde_json::Value;

/// Refresh this long before the token's `exp` (shared with every proxy login).
pub use crate::api_proxy::oauth::REFRESH_LEAD_MS;
/// The issuer when the file names none (the CLI's own default).
pub const DEFAULT_ISSUER: &str = "https://auth.openai.com";
/// The scope the CLI asks for on refresh.
pub const SCOPE: &str = "openid profile email offline_access";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Creds {
    pub access_token: String,
    pub refresh_token: String,
    /// `tokens.id_token`; replaced when a refresh answer carries one.
    pub id_token: String,
    /// The ChatGPT workspace (`chatgpt-account-id` header).
    pub account_id: String,
    /// Milliseconds since the epoch, the access token's JWT `exp`; 0 = unreadable (forces a
    /// refresh).
    pub expires_at_ms: i64,
    pub issuer: String,
    pub client_id: String,
}

/// `<codex home>/auth.json`: `codex_home` = env `CODEX_HOME` when set and non-blank, else
/// `<home>/.codex` (the CLI's own rule).
pub fn path_in(home: &Path, codex_home: Option<&str>) -> PathBuf {
    codex_home
        .map(str::trim)
        .filter(|dir| !dir.is_empty())
        .map_or_else(|| home.join(".codex"), PathBuf::from)
        .join("auth.json")
}

/// The JSON payload of a JWT (`header.payload.signature`); `None` = not a readable JWT.
pub fn jwt_claims(token: &str) -> Option<Value> {
    let payload = token.split('.').nth(1)?;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload.trim_end_matches('='))
        // silent-ok: None = not a JWT; expiry then reads 0, which forces a logged refresh
        .ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// The token's `exp` in epoch ms; unreadable = 0 (forces a refresh).
pub fn expiry_ms(access_token: &str) -> i64 {
    jwt_claims(access_token)
        .and_then(|claims| claims.get("exp").and_then(Value::as_i64))
        .map_or(0, |exp| exp * 1000)
}

/// Parses the file text. `Err` carries the reason for the 401 body (never a token).
pub fn parse(text: &str) -> Result<Creds, String> {
    let doc: Value = serde_json::from_str(text).map_err(|err| format!("codex auth.json: {err}"))?;
    let tokens = &doc["tokens"];
    let field = |value: &Value| {
        value
            .as_str()
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_owned)
    };
    let access_token = field(&tokens["access_token"]).ok_or_else(|| {
        "codex auth.json holds no ChatGPT login (tokens.access_token); run `codex login`"
            .to_string()
    })?;
    let claims = jwt_claims(&access_token).unwrap_or(Value::Null);
    Ok(Creds {
        expires_at_ms: expiry_ms(&access_token),
        // silent-ok: a login without a refresh token still works until it expires
        refresh_token: field(&tokens["refresh_token"]).unwrap_or_default(),
        // silent-ok: only written back when a refresh answer carries a new one
        id_token: field(&tokens["id_token"]).unwrap_or_default(),
        // silent-ok: no account id = the header is left out and upstream judges the call
        account_id: field(&tokens["account_id"]).unwrap_or_default(),
        issuer: field(&tokens["oauth_provenance"]["issuer"])
            .unwrap_or_else(|| DEFAULT_ISSUER.to_owned()),
        client_id: field(&tokens["oauth_provenance"]["client_id"])
            .or_else(|| field(&claims["client_id"]))
            // silent-ok: no client id = the refresh is refused with that reason
            .unwrap_or_default(),
        access_token,
    })
}

/// Reads and parses `path`. `Err` names the path and the reason.
pub fn read(path: &Path) -> Result<Creds, String> {
    let text = std::fs::read_to_string(path).map_err(|err| {
        format!(
            "no Codex CLI login at {} ({err}); run `codex login`",
            path.display()
        )
    })?;
    parse(&text)
}

pub use crate::api_proxy::oauth::fresh;

/// `<issuer>/oauth/token` (the endpoint the CLI refreshes at).
pub fn token_url(issuer: &str) -> String {
    format!("{}/oauth/token", issuer.trim_end_matches('/'))
}

/// The refresh request body (form-urlencoded, a public client: no secret).
pub fn refresh_form(refresh_token: &str, client_id: &str) -> String {
    form_urlencoded::Serializer::new(String::new())
        .append_pair("grant_type", "refresh_token")
        .append_pair("refresh_token", refresh_token)
        .append_pair("client_id", client_id)
        .append_pair("scope", SCOPE)
        .finish()
}

/// Token endpoint answer → creds. Expiry from the new JWT's `exp`, else `expires_in` seconds
/// (absent = 1 h); a missing `refresh_token` / `id_token` keeps the old one.
pub fn parse_refresh(body: &Value, previous: &Creds, now_ms: i64) -> Option<Creds> {
    let access_token = body.get("access_token")?.as_str()?.trim().to_owned();
    if access_token.is_empty() {
        return None;
    }
    let keep = |key: &str, old: &str| {
        body.get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .unwrap_or(old)
            .to_owned()
    };
    let expires_at_ms = match expiry_ms(&access_token) {
        0 => {
            let expires_in = body
                .get("expires_in")
                .and_then(Value::as_i64)
                .unwrap_or(3600);
            now_ms + expires_in * 1000
        }
        exp => exp,
    };
    Some(Creds {
        refresh_token: keep("refresh_token", &previous.refresh_token),
        id_token: keep("id_token", &previous.id_token),
        expires_at_ms,
        access_token,
        ..previous.clone()
    })
}

/// `last_refresh` in the CLI's own shape (`2026-11-19T06:31:40.243402900Z`, here micros).
pub fn now_text(now_ms: i64) -> String {
    DateTime::from_timestamp_millis(now_ms)
        // silent-ok: an out-of-range clock writes the epoch; the CLI only reads it as a hint
        .unwrap_or_default()
        .to_rfc3339_opts(chrono::SecondsFormat::Micros, true)
}

/// The file text with `creds` merged into `tokens`: `access_token`, `refresh_token`, `id_token`
/// replaced, `last_refresh` = `now_ms`, every other field kept in place (`preserve_order`).
pub fn merged(text: &str, creds: &Creds, now_ms: i64) -> Result<String, String> {
    let mut doc: Value =
        serde_json::from_str(text).map_err(|err| format!("codex auth.json: {err}"))?;
    let tokens = doc
        .get_mut("tokens")
        .and_then(Value::as_object_mut)
        .ok_or_else(|| "codex auth.json lost its tokens object".to_string())?;
    let mut set = |key: &str, value: &str| {
        if !value.is_empty() {
            tokens.insert(key.into(), Value::String(value.to_owned()));
        }
    };
    set("access_token", &creds.access_token);
    set("refresh_token", &creds.refresh_token);
    set("id_token", &creds.id_token);
    if let Some(root) = doc.as_object_mut() {
        root.insert("last_refresh".into(), Value::String(now_text(now_ms)));
    }
    let mut out =
        serde_json::to_string_pretty(&doc).map_err(|err| format!("codex auth.json: {err}"))?;
    if text.ends_with('\n') {
        out.push('\n');
    }
    Ok(out)
}

/// Merges `creds` into the file on disk: re-read, [`merged`], temp file beside it, rename onto
/// it (a concurrent reader, the CLI, never sees a half-written file).
pub fn write(path: &Path, creds: &Creds, now_ms: i64) -> Result<(), String> {
    let text = std::fs::read_to_string(path)
        .map_err(|err| format!("codex auth.json unreadable: {err}"))?;
    let out = merged(&text, creds, now_ms)?;
    crate::api_proxy::oauth::replace_file(path, "json.saengharness.tmp", &out)
        .map_err(|err| format!("codex auth.json {err}"))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use serde_json::json;

    /// A fake JWT with the given claims (signature is junk: nothing here checks it).
    pub(crate) fn jwt(claims: &Value) -> String {
        let engine = base64::engine::general_purpose::URL_SAFE_NO_PAD;
        format!(
            "{}.{}.sig",
            engine.encode(br#"{"alg":"RS256"}"#),
            engine.encode(claims.to_string())
        )
    }

    /// The CLI's shape, unknown fields included, pretty with a trailing newline (as on disk).
    fn file(access: &str) -> String {
        let doc = json!({
            "auth_mode": "chatgpt",
            "OPENAI_API_KEY": null,
            "tokens": {
                "id_token": "id-old",
                "access_token": access,
                "refresh_token": "rt-old",
                "oauth_provenance": {"issuer": "https://auth.openai.com", "client_id": "app_X"},
                "login_owner_id": "owner-1",
                "account_id": "acc-1"
            },
            "last_refresh": "2026-11-19T06:31:40.243402900Z"
        });
        format!("{}\n", serde_json::to_string_pretty(&doc).unwrap())
    }

    #[test]
    fn the_login_parses_with_its_account_issuer_client_and_jwt_expiry() {
        let access = jwt(&json!({"exp": 1_795_000_000, "client_id": "app_jwt"}));
        let creds = parse(&file(&access)).unwrap();
        assert_eq!(creds.access_token, access);
        assert_eq!(creds.refresh_token, "rt-old");
        assert_eq!(creds.id_token, "id-old");
        assert_eq!(creds.account_id, "acc-1");
        assert_eq!(creds.issuer, "https://auth.openai.com");
        assert_eq!(creds.client_id, "app_X", "provenance wins over the JWT");
        assert_eq!(creds.expires_at_ms, 1_795_000_000_000);
        let bare = parse(
            &json!({"tokens": {"access_token": jwt(&json!({"client_id": "app_jwt"}))}}).to_string(),
        )
        .unwrap();
        assert_eq!(bare.issuer, DEFAULT_ISSUER, "no issuer = the CLI default");
        assert_eq!(
            bare.client_id, "app_jwt",
            "the JWT's client when no provenance"
        );
        assert_eq!(bare.expires_at_ms, 0, "no exp forces a refresh");
        assert_eq!(expiry_ms("not-a-jwt"), 0);
        assert_eq!(expiry_ms("a.!!!.c"), 0);
    }

    #[test]
    fn a_missing_or_tokenless_file_is_a_named_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("auth.json");
        assert!(read(&path).unwrap_err().contains("codex login"));
        std::fs::write(&path, r#"{"auth_mode": "apikey", "OPENAI_API_KEY": "sk"}"#).unwrap();
        assert!(read(&path).unwrap_err().contains("no ChatGPT login"));
        std::fs::write(&path, "not json").unwrap();
        assert!(read(&path).unwrap_err().starts_with("codex auth.json:"));
    }

    #[test]
    fn codex_home_overrides_the_home_dir() {
        let home = Path::new("C:/Users/me");
        assert_eq!(path_in(home, None), home.join(".codex").join("auth.json"));
        assert_eq!(
            path_in(home, Some(" ")),
            home.join(".codex").join("auth.json")
        );
        assert_eq!(
            path_in(home, Some("D:/c")),
            Path::new("D:/c").join("auth.json")
        );
    }

    #[test]
    fn a_token_within_five_minutes_of_expiry_is_refreshed() {
        let now = 1_000_000_000_000;
        assert!(fresh(now + 3_600_000, now));
        assert!(fresh(now + REFRESH_LEAD_MS + 1, now));
        assert!(!fresh(now + REFRESH_LEAD_MS, now), "inside the lead");
        assert!(!fresh(0, now), "unreadable");
    }

    #[test]
    fn the_refresh_form_and_endpoint_follow_the_cli() {
        assert_eq!(
            refresh_form("rt/+=1", "app_X"),
            "grant_type=refresh_token&refresh_token=rt%2F%2B%3D1&client_id=app_X&scope=openid+profile+email+offline_access"
        );
        assert_eq!(
            token_url("https://auth.openai.com/"),
            "https://auth.openai.com/oauth/token"
        );
    }

    #[test]
    fn a_refresh_answer_reads_the_new_exp_and_keeps_what_it_lacks() {
        let now = 1_000_000_000_000;
        let old = parse(&file(&jwt(&json!({"exp": 1})))).unwrap();
        let new_access = jwt(&json!({"exp": 1_796_000_000}));
        let rotated = parse_refresh(
            &json!({"access_token": new_access, "refresh_token": "rt-new", "id_token": "id-new"}),
            &old,
            now,
        )
        .unwrap();
        assert_eq!(rotated.expires_at_ms, 1_796_000_000_000);
        assert_eq!(rotated.refresh_token, "rt-new");
        assert_eq!(rotated.id_token, "id-new");
        assert_eq!(rotated.account_id, "acc-1");
        let kept = parse_refresh(
            &json!({"access_token": "opaque", "expires_in": 60}),
            &old,
            now,
        )
        .unwrap();
        assert_eq!(kept.refresh_token, "rt-old");
        assert_eq!(kept.id_token, "id-old");
        assert_eq!(
            kept.expires_at_ms,
            now + 60_000,
            "expires_in when no JWT exp"
        );
        let default = parse_refresh(&json!({"access_token": "opaque"}), &old, now).unwrap();
        assert_eq!(default.expires_at_ms, now + 3_600_000, "default 1 h");
        assert!(parse_refresh(&json!({"access_token": " "}), &old, now).is_none());
        assert!(parse_refresh(&json!({"error": "invalid_grant"}), &old, now).is_none());
    }

    #[test]
    fn write_back_keeps_every_other_field_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("auth.json");
        let before = file("old-access");
        std::fs::write(&path, &before).unwrap();
        let mut creds = parse(&before).unwrap();
        creds.access_token = jwt(&json!({"exp": 2}));
        creds.refresh_token = "rt-new".into();
        let now = 1_795_070_000_000;
        write(&path, &creds, now).unwrap();
        let after = std::fs::read_to_string(&path).unwrap();
        assert!(after.ends_with("}\n"), "trailing newline kept");
        let (old, new): (Value, Value) = (
            serde_json::from_str(&before).unwrap(),
            serde_json::from_str(&after).unwrap(),
        );
        let keys = |v: &Value| v.as_object().unwrap().keys().cloned().collect::<Vec<_>>();
        assert_eq!(keys(&old), keys(&new), "same top fields, same order");
        assert_eq!(keys(&old["tokens"]), keys(&new["tokens"]));
        assert_eq!(new["tokens"]["refresh_token"], "rt-new");
        assert_eq!(new["tokens"]["id_token"], "id-old");
        assert_eq!(new["tokens"]["account_id"], "acc-1");
        assert_eq!(
            new["tokens"]["oauth_provenance"],
            old["tokens"]["oauth_provenance"]
        );
        assert_eq!(new["OPENAI_API_KEY"], Value::Null);
        assert_eq!(new["last_refresh"], now_text(now));
        assert!(!path.with_extension("json.saengharness.tmp").exists());
        assert_eq!(read(&path).unwrap().access_token, creds.access_token);
    }

    #[test]
    fn write_back_refuses_a_broken_file() {
        let creds = parse(&file("a")).unwrap();
        assert!(
            merged("{\"x\": 1}", &creds, 0)
                .unwrap_err()
                .contains("lost its tokens")
        );
        assert!(merged("[", &creds, 0).is_err());
        assert!(
            !merged("{\"tokens\": {}}", &creds, 0)
                .unwrap()
                .ends_with('\n')
        );
        let dir = tempfile::tempdir().unwrap();
        assert!(
            write(&dir.path().join("none.json"), &creds, 0)
                .unwrap_err()
                .contains("unreadable")
        );
    }
}
