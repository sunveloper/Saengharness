//! Redact: mask known secret values in text before it leaves the process.
//!
//! Two passes, both deliberately narrow (falsely redacting code, git shas or paths is the main
//! risk): the known secret values from the settings as plain substrings, longest first; then
//! [`scrub`], regexes for secret shapes no value is known for.

use std::borrow::Cow;
use std::fmt;
use std::sync::{Arc, LazyLock, OnceLock, PoisonError, RwLock, RwLockReadGuard};

use regex::{Captures, Regex};

/// A setting holds a secret when a `_` segment of its name ends in one of these.
/// WEBHOOK: a Discord webhook URL (`SAENGHARNESS_ERROR_WEBHOOK_URL`) lets anyone post.
const SECRET_NAME_PARTS: [&str; 6] = ["TOKEN", "KEY", "SECRET", "PAT", "PASSWORD", "WEBHOOK"];
/// Shorter values could match ordinary words or code identifiers.
const MIN_VALUE_LEN: usize = 12;
/// Template values ("your-token-here", "<paste>", "$VAR", "%VAR%", "{...}", "***") are
/// instructions, not secrets. Compared lower-cased.
const PLACEHOLDER_PREFIXES: [&str; 6] = ["your-", "<", "$", "%", "{", "***"];
/// `KEY=os.environ[...]`, `KEY=$TOKEN`, `KEY=<your-token>` are instructions too.
const ASSIGN_PLACEHOLDER_PREFIXES: [&str; 8] =
    ["os.", "process.env", "$", "%", "<", "{", "***", "your-"];
const REDACTED: &str = "[redacted:env]";

/// High precision only: a pattern that also matches ordinary code corrupts the text it
/// protects, a worse failure than missing one exotic token shape.
static SECRET_PATTERNS: LazyLock<Vec<(String, Regex)>> =
    LazyLock::new(|| {
        [
        // PEM first: its base64 body must not be half-eaten by a shorter pattern.
        (
            "private-key",
            r"(?s)-----BEGIN [A-Z ]*PRIVATE KEY-----.*?-----END [A-Z ]*PRIVATE KEY-----",
        ),
        ("anthropic-key", r"\bsk-ant-[A-Za-z0-9_\-]{20,}"),
        ("openai-key", r"\bsk-[A-Za-z0-9_\-]{20,}"),
        ("github-token", r"\b(?:ghp|gho|ghu|ghs|ghr)_[A-Za-z0-9]{36,}"),
        ("github-pat", r"\bgithub_pat_[A-Za-z0-9_]{50,}"),
        ("slack-token", r"\bxox[baprs]-[A-Za-z0-9\-]{10,}"),
        ("aws-key-id", r"\b(?:AKIA|ASIA)[0-9A-Z]{16}\b"),
        ("google-key", r"\bAIza[0-9A-Za-z_\-]{35}\b"),
        (
            "discord-token",
            r"\b[MNO][A-Za-z0-9_\-]{23,26}\.[A-Za-z0-9_\-]{6}\.[A-Za-z0-9_\-]{27,}",
        ),
        ("bearer", r"(?i)\bBearer\s+[A-Za-z0-9._\-]{20,}"),
        (
            "conn-string",
            r"(?i)\b(?:postgres(?:ql)?|mysql|mongodb(?:\+srv)?|amqp|redis)://[^\s:@/]+:[^\s:@/]+@",
        ),
        (
            "jwt",
            r"\beyJ[A-Za-z0-9_\-]{10,}\.[A-Za-z0-9_\-]{10,}\.[A-Za-z0-9_\-]{10,}",
        ),
        ("stripe-key", r"\b(?:sk_live|rk_live|sk_test)_[A-Za-z0-9]{24,}"),
        ("gitlab-token", r"\bglpat-[A-Za-z0-9_\-]{20,}"),
        ("huggingface-token", r"\bhf_[A-Za-z0-9]{30,}"),
        ("npm-token", r"\bnpm_[A-Za-z0-9]{36}\b"),
        ("google-oauth-token", r"\bya29\.[A-Za-z0-9_\-]{20,}"),
        (
            "sendgrid-key",
            r"\bSG\.[A-Za-z0-9_\-]{22}\.[A-Za-z0-9_\-]{43}",
        ),
    ]
    .into_iter()
    .map(|(kind, pattern)| {
        let regex = Regex::new(pattern).expect("secret pattern compiles");
        (format!("[redacted:{kind}]"), regex)
    })
    .collect()
    });

/// `NAME=value` for the names that are always secrets. The name stays so the text still reads
/// as "this set a token"; only the value goes.
static ENV_ASSIGN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"\b(DISCORD_BOT_TOKEN|AZDO_PAT|ANTHROPIC_API_KEY|CERAMIC_API_KEY|DEEPSEEK_API_KEY",
        r"|GITHUB_TOKEN|OPENAI_API_KEY|SERPAPI_API_KEY|SERPER_API_KEY)",
        r#"(\s*[=:]\s*["']?)([^\s"'\\,}]{8,})"#,
    ))
    .expect("env assignment pattern compiles")
});

/// `scheme://user:password@host`: only the password goes. `conn-string` runs first and takes
/// the whole credential for its fixed schemes.
static URL_CREDENTIALS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(\b[a-z][a-z0-9+.\-]*://[^\s:@/]+:)[^\s:@/]+(@)")
        .expect("url credentials pattern compiles")
});

/// `Cookie:` / `Set-Cookie:` header value, only when it holds a `name=value` pair. Stops at a
/// quote or backslash so JSON stays parseable.
static COOKIE_HEADER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)\b((?:set-)?cookie\s*:\s*)[^\r\n"\\=]*=[^\r\n"\\]*"#)
        .expect("cookie header pattern compiles")
});

/// Generic `name=value`, `"name": "value"`, `name=value&` (see [`scrub_keyed`]).
static KEYED_VALUE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r#"(["']?)\b([A-Za-z][A-Za-z0-9_\-]*)(["']?\s*[=:]\s*["']?)"#,
        r#"([^\s"'\\,}&]{8,})"#,
    ))
    .expect("keyed value pattern compiles")
});

/// Known secret values, kept longest first so a longer secret is replaced before a shorter
/// one it contains: one redaction covers the whole value instead of leaving a broken tail.
#[derive(Clone, Default)]
pub struct Redactor {
    values: Vec<String>,
}

impl Redactor {
    /// A redactor holding [`known_secret_values`] of `settings` (name, value).
    pub fn from_settings<I, K, V>(settings: I) -> Self
    where
        I: IntoIterator<Item = (K, V)>,
        K: AsRef<str>,
        V: AsRef<str>,
    {
        Self {
            values: known_secret_values(settings),
        }
    }

    pub fn values(&self) -> &[String] {
        &self.values
    }

    /// Registers a secret that is not in the settings (a per-launch worker token). Same length
    /// floor as [`known_secret_values`]; longest-first order kept.
    pub fn add_value(&mut self, value: &str) {
        let value = value.trim();
        if value.chars().count() < MIN_VALUE_LEN || self.values.iter().any(|known| known == value) {
            return;
        }
        self.values.push(value.to_owned());
        sort_longest_first(&mut self.values);
    }

    /// Every known value in `text` becomes `[redacted:env]` (plain substring replace, never a
    /// regex built from the value), then [`scrub`] runs on the result.
    pub fn redact(&self, text: &str) -> String {
        if text.is_empty() {
            return String::new();
        }
        let mut out = text.to_owned();
        for value in &self.values {
            if out.contains(value.as_str()) {
                out = out.replace(value.as_str(), REDACTED);
            }
        }
        scrub(&out).0
    }
}

impl fmt::Debug for Redactor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The count only: a secret value must never reach a log line.
        f.debug_struct("Redactor")
            .field("values", &self.values.len())
            .finish()
    }
}

/// A [`Redactor`] shared between the log writer, the error webhook and outbound Discord text;
/// a value added later reaches every holder. Clones share one list.
#[derive(Clone, Default)]
pub struct SharedRedactor(Arc<RwLock<Redactor>>);

impl SharedRedactor {
    pub fn new(redactor: Redactor) -> Self {
        Self(Arc::new(RwLock::new(redactor)))
    }

    pub fn redact(&self, text: &str) -> String {
        self.read().redact(text)
    }

    pub fn add_value(&self, value: &str) {
        self.0
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .add_value(value);
    }

    /// Swaps in a new list (startup, re-reading the settings).
    pub fn replace(&self, redactor: Redactor) {
        *self.0.write().unwrap_or_else(PoisonError::into_inner) = redactor;
    }

    pub fn values(&self) -> Vec<String> {
        self.read().values.clone()
    }

    fn read(&self) -> RwLockReadGuard<'_, Redactor> {
        // Poison-tolerant: the panic hook redacts while a panicking thread may hold the lock.
        self.0.read().unwrap_or_else(PoisonError::into_inner)
    }
}

impl fmt::Debug for SharedRedactor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("SharedRedactor").finish_non_exhaustive()
    }
}

/// The process-wide redactor; startup installs the settings list with [`SharedRedactor::replace`].
pub fn global() -> &'static SharedRedactor {
    static GLOBAL: OnceLock<SharedRedactor> = OnceLock::new();
    GLOBAL.get_or_init(SharedRedactor::default)
}

/// Empties the process-wide redactor (tests).
pub fn reset() {
    global().replace(Redactor::default());
}

/// Values of secret-named settings, longest first. A setting qualifies when a `_` segment of
/// its upper-cased name ends in TOKEN, KEY, SECRET, PAT, PASSWORD or WEBHOOK and its trimmed
/// value is at least 12 chars and not a placeholder.
pub fn known_secret_values<I, K, V>(settings: I) -> Vec<String>
where
    I: IntoIterator<Item = (K, V)>,
    K: AsRef<str>,
    V: AsRef<str>,
{
    let mut values: Vec<String> = settings
        .into_iter()
        .filter_map(|(name, raw)| {
            let value = raw.as_ref().trim();
            let keep = value.chars().count() >= MIN_VALUE_LEN
                && is_secret_name(name.as_ref())
                && !has_prefix(value, &PLACEHOLDER_PREFIXES);
            keep.then(|| value.to_owned())
        })
        .collect();
    sort_longest_first(&mut values);
    values
}

/// Redacts secret-shaped strings; returns the text and how many were hit. The replacement has
/// no quote, backslash or newline, so JSON and JSONL stay parseable.
pub fn scrub(text: &str) -> (String, usize) {
    let mut out = text.to_owned();
    let mut hits = 0;
    for (replacement, pattern) in SECRET_PATTERNS.iter() {
        let replaced = pattern.replace_all(&out, |_: &Captures<'_>| {
            hits += 1;
            replacement.as_str()
        });
        if let Cow::Owned(replaced) = replaced {
            out = replaced;
        }
    }
    // Counted by hand: a placeholder keeps its match and is no hit.
    let replaced = ENV_ASSIGN.replace_all(&out, |caps: &Captures<'_>| {
        if has_prefix(&caps[3], &ASSIGN_PLACEHOLDER_PREFIXES) {
            caps[0].to_owned()
        } else {
            hits += 1;
            format!("{}{}{REDACTED}", &caps[1], &caps[2])
        }
    });
    if let Cow::Owned(replaced) = replaced {
        out = replaced;
    }
    let replaced = URL_CREDENTIALS.replace_all(&out, |caps: &Captures<'_>| {
        hits += 1;
        format!("{}[redacted:url-password]{}", &caps[1], &caps[2])
    });
    if let Cow::Owned(replaced) = replaced {
        out = replaced;
    }
    let replaced = COOKIE_HEADER.replace_all(&out, |caps: &Captures<'_>| {
        hits += 1;
        format!("{}[redacted:cookie]", &caps[1])
    });
    if let Cow::Owned(replaced) = replaced {
        out = replaced;
    }
    (out, hits)
}

/// Generic keyed-value redaction, opt-in (`[memory] redact_keyed_values`, memory store only; a
/// bare name like `monkey=...` can false-positive, so it is not part of [`scrub`]). A name for
/// which [`is_secret_name`] holds, in env (`NAME=value`), JSON (`"name": "value"`) or query
/// (`name=value&`) form, with a value of 8+ chars that has a letter and is no placeholder: the
/// value becomes `[redacted:env]`, name and punctuation stay.
pub fn scrub_keyed(text: &str) -> (String, usize) {
    let mut hits = 0;
    let out = KEYED_VALUE.replace_all(text, |caps: &Captures<'_>| {
        let value = &caps[4];
        let keep = !is_secret_name(&caps[2])
            || !value.chars().any(char::is_alphabetic)
            || value.starts_with("[redacted:")
            || has_prefix(value, &ASSIGN_PLACEHOLDER_PREFIXES);
        if keep {
            return caps[0].to_owned();
        }
        hits += 1;
        format!("{}{}{}{REDACTED}", &caps[1], &caps[2], &caps[3])
    });
    (out.into_owned(), hits)
}

/// Per `_` segment, not substring: `"PAT"` in `"PATH"` would collect PATH and every `*_PATH`
/// setting, redacting repo paths in output. A segment ending in a part (APIKEY) still counts.
pub fn is_secret_name(name: &str) -> bool {
    name.to_uppercase()
        .split('_')
        .any(|segment| SECRET_NAME_PARTS.iter().any(|part| segment.ends_with(part)))
}

fn has_prefix(value: &str, prefixes: &[&str]) -> bool {
    let lower = value.to_lowercase();
    prefixes.iter().any(|prefix| lower.starts_with(prefix))
}

fn sort_longest_first(values: &mut Vec<String>) {
    values.sort_by(|a, b| {
        b.chars()
            .count()
            .cmp(&a.chars().count())
            .then_with(|| a.cmp(b))
    });
    values.dedup();
}
