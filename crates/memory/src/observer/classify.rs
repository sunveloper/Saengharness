// From claude-mem (Apache-2.0), translated to Rust and modified; see docs/third-party-notices.md.
//! Reply classifier: XML vs idle vs prose, and which link
//! failure a prose reply reports (auth, quota, context overflow, transport).

use std::sync::LazyLock;

use regex::Regex;

/// Shape of a raw link reply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputClass {
    /// Carries an `<observation>`, `<summary>` or `<skip_summary>` tag.
    Xml,
    /// Blank.
    Idle,
    /// Anything else.
    Prose,
}

/// Why a link failed; decides the hold (see `chain`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FailureKind {
    Auth,
    Quota,
    ContextOverflow,
    Transport,
    Other,
}

fn re(pattern: &str) -> Regex {
    Regex::new(pattern).expect("static observer regex")
}

fn res(patterns: &[&str]) -> Vec<Regex> {
    patterns.iter().map(|p| re(p)).collect()
}

static XML: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)<(?:observation|summary)\b|<skip_summary\b"));
static WS: LazyLock<Regex> = LazyLock::new(|| re(r"\s+"));

static QUOTA: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    res(&[
        r"\byou'?ve (?:hit|reached) your\b.{0,40}\blimit\b",
        r"^(?:your )?credit balance is too low\b",
        r"\bsession limit\b",
        r"\bout of (?:usage )?credits\b",
        r"/usage-credits\b",
        r"\bclaude\b.*\busage\b.*\blimit\b.*\b(?:reached|exceeded|exhausted|reset|resets|try again)\b",
        r"\b(?:reached|exceeded|exhausted)\b.*\bclaude\b.*\busage\b.*\blimit\b",
        r"\bweekly\b.*\b(?:limit|quota)\b.*\b(?:reached|exceeded|exhausted|reset|resets|try again)\b",
        r"\b(?:reached|exceeded|exhausted)\b.*\bweekly\b.*\b(?:limit|quota)\b",
        r"\bsubscription\b.*\b(?:limit|quota)\b.*\b(?:reached|exceeded|exhausted|reset|resets|try again)\b",
        r"\b(?:rate limit|quota)\b.*\b(?:subscription|weekly|claude usage)\b.*\b(?:reached|exceeded|exhausted|reset|resets|try again)\b",
    ])
});

static OVERFLOW: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    res(&[
        r"\b(?:prompt|input|conversation|request) is too long\b",
        r"\bmaximum context length\b",
        r"\bcontext (?:window|length|limit)\b.{0,30}\b(?:exceeded|too (?:long|large)|overflow)\b",
        r"\bexceeds?\b.{0,30}\bcontext (?:window|length|limit)\b",
        r"\b(?:too many|exceeds the maximum number of) (?:input )?tokens\b",
        r"\breduce the length of the messages\b",
    ])
});

static ORG_DISABLED: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"^your organization has disabled claude (?:[a-z]+ )?subscription access for claude code\s*(?:[.!]|[·|:\-–—]\s*use an anthropic api key instead,? or ask your admin to enable access\s*[.!]?)?\s*$",
    )
});

static AUTH: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    res(&[
        r"^not logged in\b\s*[.!]?\s*$",
        r"^not logged in\b\s*[·|:\-–—]\s*(?:please\s+)?run\s+/login\b\s*[.!]?\s*$",
        r"(?:^|[·|]\s*)please run /login\b\s*[.!]?\s*$",
        r"\bfailed to authenticate\b",
        r"\bauthentication (?:failed|failure|error)\b",
        r"\b(?:authentication|auth)\b.{0,20}\b(?:required|expired|invalid|again)\b.{0,20}/login\b",
        r"\b(?:api|http)\s*(?:error\s*)?:?\s*(?:401|403)\b",
        r"\b(?:(?:401|403)\s+(?:unauthorized|forbidden)|status\s*[:=]?\s*(?:401|403)|request failed with\s+(?:401|403))\b",
        r"/login\b.{0,40}\b(?:to\s+authenticate|again|to\s+continue|and\s+retry|reauthenticate|credentials|provider|claude)\b",
    ])
});

const ERRNO: &str = "econnrefused|econnreset|etimedout|enotfound|enetunreach|ehostunreach|epipe|econnaborted|eai_again|eproto";

static NETWORK_CONDITION: LazyLock<Regex> = LazyLock::new(|| {
    re(&format!(
        r"\b(?:connect|connection|network|socket|dns|proxy|tls|ssl|certificate|unreachable|{ERRNO})\b|\bfetch failed\b|\bsocket hang up\b"
    ))
});
static STREAM_CUT: LazyLock<Regex> =
    LazyLock::new(|| re(r"\bclosed mid-response\b|\bpremature close\b|\bended unexpectedly\b"));
static ENV_FNC: LazyLock<Regex> =
    LazyLock::new(|| re(r"^(?:fetch|network|connection)\s*error\b\s*(?::|-|–|—|$)\s*"));
static ENV_AHR: LazyLock<Regex> =
    LazyLock::new(|| re(r"^(?:api|http|request)\s*error\b\s*(?::|-|–|—|$)\s*"));
static ENV_BARE: LazyLock<Regex> = LazyLock::new(|| re(r"^error\s*:\s*"));
static CLAUSE: LazyLock<Regex> =
    LazyLock::new(|| re(r"\b(?:is|are|was|were|be|been|being|has|have|had)\b"));
static CONCRETE_FAILURE: LazyLock<Regex> = LazyLock::new(|| {
    re(&format!(
        r"\b(?:{ERRNO}|unreachable|refused|timed out)\b|\bfetch failed\b|\bsocket hang up\b|\breset by peer\b"
    ))
});
static TRANSPORT: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    vec![
        re(&format!(
            r"^(?:connect|getaddrinfo|read|write|socket)\b.*\b(?:{ERRNO})\b"
        )),
        re(&format!(r"^(?:{ERRNO})\b")),
        re(r"^(?:fetch failed|socket hang up|connectionrefused)\b"),
        re(
            r"^(?:api error:\s*)?connection closed mid-response\.?(?:\s*the response above may be incomplete\.?)?$",
        ),
        re(r"^(?:api|request) error:\s*request timed out\.?$"),
        re(r"^(?:api|http|request)\s*(?:error\s*)?:?\s*5\d{2}\b"),
        re(r"^request failed with\s+5\d{2}\b"),
        re(r"^status\s*[:=]?\s*5\d{2}\b"),
        re(
            r"^5\d{2}\s+(?:internal server error|bad gateway|service unavailable|gateway timeout)\b",
        ),
    ]
});

/// Lowercase, collapse whitespace, trim; `None` when blank or carrying observer XML.
fn prose(text: &str) -> Option<String> {
    if text.trim().is_empty() || XML.is_match(text) {
        return None;
    }
    Some(WS.replace_all(&text.to_lowercase(), " ").trim().to_string())
}

fn any(set: &[Regex], text: &str) -> bool {
    set.iter().any(|r| r.is_match(text))
}

/// Classify a raw reply.
pub fn classify(text: &str) -> OutputClass {
    if text.trim().is_empty() {
        OutputClass::Idle
    } else if XML.is_match(text) {
        OutputClass::Xml
    } else {
        OutputClass::Prose
    }
}

pub fn is_quota(text: &str) -> bool {
    prose(text).is_some_and(|t| any(&QUOTA, &t))
}

pub fn is_context_overflow(text: &str) -> bool {
    prose(text).is_some_and(|t| any(&OVERFLOW, &t))
}

/// The org-level "subscription access disabled" notice, whole reply only.
pub fn is_org_disabled(text: &str) -> bool {
    if text.trim().is_empty() {
        return false;
    }
    let t = WS.replace_all(&text.to_lowercase(), " ").trim().to_string();
    ORG_DISABLED.is_match(&t)
}

pub fn is_auth_failure(text: &str) -> bool {
    prose(text).is_some_and(|t| any(&AUTH, &t) || is_org_disabled(text))
}

fn envelope(env: &Regex, text: &str, require_network: bool) -> bool {
    let Some(m) = env.find(text) else {
        return false;
    };
    let detail = text[m.end()..].trim();
    if require_network && !NETWORK_CONDITION.is_match(detail) && !STREAM_CUT.is_match(detail) {
        return false;
    }
    if detail.is_empty() || !CLAUSE.is_match(detail) {
        return true;
    }
    CONCRETE_FAILURE.is_match(detail) || STREAM_CUT.is_match(detail)
}

pub fn is_transport_failure(text: &str) -> bool {
    let Some(t) = prose(text) else {
        return false;
    };
    if is_auth_failure(text) {
        return false;
    }
    envelope(&ENV_FNC, &t, false)
        || envelope(&ENV_AHR, &t, true)
        || envelope(&ENV_BARE, &t, true)
        || any(&TRANSPORT, &t)
}

/// The failure a prose reply reports, checked auth, quota, overflow, transport; `None` = not
/// a recognised failure.
pub fn failure_kind(text: &str) -> Option<FailureKind> {
    if is_auth_failure(text) {
        Some(FailureKind::Auth)
    } else if is_quota(text) {
        Some(FailureKind::Quota)
    } else if is_context_overflow(text) {
        Some(FailureKind::ContextOverflow)
    } else if is_transport_failure(text) {
        Some(FailureKind::Transport)
    } else {
        None
    }
}
