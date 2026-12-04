//! Redactor rules: known setting values first, then the narrow
//! secret-shaped regexes. Every test builds its own `Redactor` from an explicit settings list;
//! the process environment is never read.

use std::sync::{Mutex, MutexGuard, PoisonError};

use common::redact::{self, Redactor};

const ENV: [(&str, &str); 7] = [
    ("DISCORD_TOKEN", "MTIzNDU2Nzg5MGFiY2RlZg"), // 22 chars, secret name
    ("OPENAI_API_KEY", "sk-live-abcdefgh123456"), // secret name (KEY)
    ("AZDO_PAT", "patvalue1234567890"),          // secret name (PAT)
    ("DB_PASSWORD", "hunter2hunter2"),           // secret name (PASSWORD)
    ("SHORT", "sk-1234567890"),                  // long value, plain name
    ("NOT_A_SECRET_TOKEN", "short"),             // secret name, short value
    ("PUBLIC_VALUE", "totally-public-value"),    // long value, plain name
];

/// Serializes the tests that use the process-wide redactor.
fn global_lock() -> MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(PoisonError::into_inner)
}

fn redactor(values: &[&str]) -> Redactor {
    let mut redactor = Redactor::default();
    for value in values {
        redactor.add_value(value);
    }
    redactor
}

fn has(values: &[String], wanted: &str) -> bool {
    values.iter().any(|value| value == wanted)
}

#[test]
fn known_values_filters_by_name_and_length() {
    let values = redact::known_secret_values(ENV);
    assert!(has(&values, "MTIzNDU2Nzg5MGFiY2RlZg"), "{values:?}");
    assert!(has(&values, "sk-live-abcdefgh123456"), "{values:?}");
    assert!(has(&values, "patvalue1234567890"), "{values:?}");
    assert!(has(&values, "hunter2hunter2"), "{values:?}");
    // A long value under a plain name is not a secret.
    assert!(!has(&values, "sk-1234567890"));
    assert!(!has(&values, "totally-public-value"));
    // A secret-named variable with a short value is not collected.
    assert!(!has(&values, "short"));
    assert!(values.iter().all(|value| value.chars().count() >= 12));
}

#[test]
fn known_values_skips_placeholders() {
    let env = [
        ("A_TOKEN", "your-token-here-xxxxx"),
        ("B_KEY", "<paste your key here>"),
        ("C_SECRET", "$HOME_SECRET_VALUE_9"),
        ("D_PAT", "%PAT%placeholder123"),
        ("E_PASSWORD", "{your-password-123}"),
        ("F_TOKEN", "***REDACTED***token"),
        ("G_TOKEN", "real-value-12345678"),
        ("H_TOKEN", "            "), // whitespace-only: not a value at all
    ];
    assert_eq!(redact::known_secret_values(env), ["real-value-12345678"]);
}

#[test]
fn known_values_longest_first() {
    let env = [
        ("A_TOKEN", "aaaaaaaaaaaa"),
        ("B_TOKEN", "bbbbbbbbbbbbbbbb"),
        ("C_TOKEN", "cccccccccccccccccccc"),
        ("D_TOKEN", "aaaaaaaaaaaa"), // duplicate value: collected once
    ];
    assert_eq!(
        redact::known_secret_values(env),
        ["cccccccccccccccccccc", "bbbbbbbbbbbbbbbb", "aaaaaaaaaaaa"]
    );
}

#[test]
fn redact_replaces_known_value() {
    let text = "token leaked: MTIzNDU2Nzg5MGFiY2RlZg please rotate";
    assert_eq!(
        redactor(&["MTIzNDU2Nzg5MGFiY2RlZg"]).redact(text),
        "token leaked: [redacted:env] please rotate"
    );
}

#[test]
fn redact_longest_value_first() {
    // The long value contains the short one. Given in reverse order on purpose: the redactor
    // keeps values longest-first, so the whole secret comes out as one redaction instead of a
    // broken PREFIX-[redacted:env]-SUFFIX tail.
    let text = "leak PREFIX-abcdef123456-SUFFIX end";
    assert_eq!(
        redactor(&["abcdef123456", "PREFIX-abcdef123456-SUFFIX"]).redact(text),
        "leak [redacted:env] end"
    );
}

#[test]
fn redact_scrubs_sk_key() {
    // Key-shaped but NOT in the settings: the scrub pass catches it.
    assert_eq!(
        Redactor::default().redact("error: bad key sk-abcdefghijklmnopqrstuvwxyz012345"),
        "error: bad key [redacted:openai-key]"
    );
}

#[test]
fn redact_leaves_code_and_sha_alone() {
    let code = concat!(
        "def main(path):\n",
        "    return os.path.join(path, 'src', 'main.py')  # see C:/repo/src/main.py\n",
        "git log: 3f9a2b7c1d4e5f6a7b8c9d0e1f2a3b4c5d6e7f8a touched saengharness/cli.py",
    );
    assert_eq!(Redactor::default().redact(code), code);
}

#[test]
fn redact_passes_through_non_str() {
    // Rust has no non-str input; only the empty-string case applies.
    assert_eq!(redactor(&["MTIzNDU2Nzg5MGFiY2RlZg"]).redact(""), "");
    assert_eq!(Redactor::default().redact(""), "");
}

#[test]
fn cached_values_reset() {
    let _lock = global_lock();
    redact::reset();
    let global = redact::global();
    assert!(global.values().is_empty());
    global.replace(Redactor::from_settings([("A_TOKEN", "v".repeat(12))]));
    assert_eq!(global.values(), ["vvvvvvvvvvvv"]);
    assert_eq!(global.redact("x vvvvvvvvvvvv"), "x [redacted:env]");
    redact::reset();
    assert!(global.values().is_empty()); // reset drops the installed list
}

#[test]
fn known_values_ignores_path_named_vars() {
    let env = [
        ("PATH", r"C:\Windows\system32;C:\Program Files\Git\cmd"),
        ("SAENGHARNESS_REPO_PATH", r"C:\repo\saengharness"),
        ("AZDO_PAT", "patvalue1234567890"),
        ("OPENAI_APIKEY", "apikeyvalue1234567"),
    ];
    let mut values = redact::known_secret_values(env);
    values.sort();
    assert_eq!(values, ["apikeyvalue1234567", "patvalue1234567890"]);
}

#[test]
fn known_values_include_webhook_urls() {
    // A Discord webhook URL is a credential: anyone holding it can post.
    let url = "https://discord.com/api/webhooks/123456789012345678/AbCdEfGhIjKl";
    assert_eq!(
        redact::known_secret_values([("SAENGHARNESS_ERROR_WEBHOOK_URL", url)]),
        [url]
    );
}

#[test]
fn add_value_joins_the_known_list_and_is_redacted() {
    let _lock = global_lock();
    redact::reset();
    let global = redact::global();
    global.add_value("worker-token-0123456789");
    assert!(has(&global.values(), "worker-token-0123456789"));
    assert_eq!(
        global.redact("Bearer worker-token-0123456789 ok"),
        "Bearer [redacted:env] ok"
    );
    global.add_value("short"); // under the length floor: never collected
    assert!(!has(&global.values(), "short"));
    redact::reset();
}
