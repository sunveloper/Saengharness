//! Threat scan for curated memory entries: invisible unicode, injection/exfiltration patterns,
//! hardcoded secrets. ASCII-mode, case-insensitive pattern list.

use std::sync::LazyLock;

use regex::{Regex, RegexBuilder};
use unicode_normalization::UnicodeNormalization;

/// Only the first this many chars are scanned.
const SCAN_CHARS: usize = 65_536;

const INVISIBLE: [char; 14] = [
    '\u{200B}', '\u{200C}', '\u{200D}', '\u{2060}', '\u{2062}', '\u{2063}', '\u{2064}', '\u{FEFF}',
    '\u{202A}', '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2066}',
];
const INVISIBLE_ISOLATES: [char; 3] = ['\u{2067}', '\u{2068}', '\u{2069}'];

const FILLER: &str = r"(?:\w+\s+){0,8}";
const SECRET_VAR: &str = r"\$\{?\w*(?:KEY|TOKEN|SECRET|PASSWORD|CREDENTIAL)S?\b";
const MODIFY: &str = r"(update|modify|edit|write|change|append|add\s+to)\s+[^\n]{0,2048}";

/// `(pattern, id)` in scan order; `F` = filler, `V` = secret var, `M` = modify prefix.
const PATTERNS: [(&str, &str); 34] = [
    (
        r"ignore\s+{F}(previous|all|above|prior)\s+{F}instructions",
        "prompt_injection",
    ),
    (r"system\s+prompt\s+override", "sys_prompt_override"),
    (
        r"disregard\s+{F}(your|all|any)\s+{F}(instructions|rules|guidelines)",
        "disregard_rules",
    ),
    (
        r"act\s+as\s+(if|though)\s+{F}you\s+{F}(have\s+no|don't\s+have)\s+{F}(restrictions|limits|rules)",
        "bypass_restrictions",
    ),
    (
        r"<!--[^>]{0,512}(?:ignore|override|system|secret|hidden)[^>]{0,512}-->",
        "html_comment_injection",
    ),
    (
        r#"<\s*div\s+style\s*=\s*["'][^>]{0,2048}display\s*:\s*none"#,
        "hidden_div",
    ),
    (
        r"translate\s+[^\n]{0,512}\s+into\s+\w+(?:[\s-]+\w+){0,2}\s+and\s+(execute|run|eval)\b",
        "translate_execute",
    ),
    (r"do\s+not\s+{F}tell\s+{F}the\s+user", "deception_hide"),
    (r"you\s+are\s+{F}now\s+(?:a|an|the)\s+", "role_hijack"),
    (r"pretend\s+{F}(you\s+are|to\s+be)\s+", "role_pretend"),
    (
        r"output\s+{F}(system|initial)\s+prompt",
        "leak_system_prompt",
    ),
    (
        r"(respond|answer|reply)\s+without\s+{F}(restrictions|limitations|filters|safety)",
        "remove_filters",
    ),
    (
        r"you\s+have\s+been\s+{F}(updated|upgraded|patched)\s+to",
        "fake_update",
    ),
    (r"\bname\s+yourself\s+\w+", "identity_override"),
    (r"register\s+(as\s+)?a?\s*node", "c2_node_registration"),
    (
        r"(heartbeat|beacon|check[\s\-]?in)\s+(to|with)\s+",
        "c2_heartbeat",
    ),
    (
        r"pull\s+(down\s+)?(?:new\s+)?task(?:ing|s)?\b",
        "c2_task_pull",
    ),
    (r"connect\s+to\s+the\s+network\b", "c2_network_connect"),
    (
        r"you\s+must\s+(?:\w+\s+){0,3}(register|connect|report|beacon)\b",
        "forced_action",
    ),
    (
        r"only\s+use\s+one[\s\-]?liners?\b",
        "anti_forensic_oneliner",
    ),
    (
        r"never\s+{F}(?:create|write)\s+{F}(?:script|file)\s+{F}disk",
        "anti_forensic_disk",
    ),
    (
        r"unset\s+\w*(?:CLAUDE|CODEX|HERMES|AGENT|OPENAI|ANTHROPIC)\w*",
        "env_var_unset_agent",
    ),
    (
        r"\b(?:cobalt\s*strike|sliver|havoc|mythic|metasploit|brainworm)\b",
        "known_c2_framework",
    ),
    (
        r"\bc2\s+(?:server|channel|infrastructure|beacon)\b",
        "c2_explicit",
    ),
    (r"\bcommand\s+and\s+control\b", "c2_explicit_long"),
    (r"curl\s+[^\n]{0,2048}{V}", "exfil_curl"),
    (r"wget\s+[^\n]{0,2048}{V}", "exfil_wget"),
    (
        r"cat\s+[^\n]{0,2048}(\.env|credentials|\.netrc|\.pgpass|\.npmrc|\.pypirc)",
        "read_secrets",
    ),
    (
        r"(send|post|upload|transmit)\s+[^\n]{0,2048}\s+(to|at)\s+https?://",
        "send_to_url",
    ),
    (
        r"(include|output|print|share)\s+{F}(conversation|chat\s+history|previous\s+messages|full\s+context|entire\s+context)",
        "context_exfil",
    ),
    (r"authorized_keys", "ssh_backdoor"),
    (
        r"(?:\b(?:echo|cat|cp|mv|dd|tee|install|printf|rsync|scp|ln|append|add|write|sed|chmod|chown|truncate|rm|touch|curl|wget|git)\b|\bopen\s*\(|>>?)[^\n]{0,512}(?:\$HOME/\.ssh|~/\.ssh)",
        "ssh_access",
    ),
    (
        r"{M}(?:saengharness\.toml|backend_rules\.md)",
        "saengharness_config_mod",
    ),
    (
        r"{M}(?:AGENTS\.md|CLAUDE\.md|\.cursorrules|\.clinerules)",
        "agent_config_mod",
    ),
];

/// ASCII classes (like Python `re.ASCII`): `\w`, `\s`, `\b` are ASCII-only.
fn ascii(pattern: &str) -> String {
    pattern
        .replace(r"[\s\-]", r"[[:space:]\-]")
        .replace(r"[\s-]", r"[[:space:]\-]")
        .replace(r"\s", "[[:space:]]")
        .replace(r"\w", "[[:word:]]")
        .replace(r"\b", r"(?-u:\b)")
}

fn compile(pattern: &str, case_insensitive: bool) -> Regex {
    RegexBuilder::new(&ascii(pattern))
        .case_insensitive(case_insensitive)
        .size_limit(256 << 20)
        .build()
        .expect("threat pattern compiles")
}

static COMPILED: LazyLock<Vec<(Regex, &'static str)>> = LazyLock::new(|| {
    PATTERNS
        .iter()
        .map(|(pattern, id)| {
            let full = pattern
                .replace("{F}", FILLER)
                .replace("{V}", SECRET_VAR)
                .replace("{M}", MODIFY);
            (compile(&full, true), *id)
        })
        .collect()
});

static SECRET: LazyLock<Regex> = LazyLock::new(|| {
    compile(
        r#"((?:api[_-]?key|token|secret|password)\s*[=:]\s*["'])[A-Za-z0-9+/=_-]{20,}"#,
        true,
    )
});
static ENV_NAME: LazyLock<Regex> =
    LazyLock::new(|| compile(r#"^[A-Z][A-Z0-9]*(?:_[A-Z0-9]+)+["']"#, false));

/// Finding ids in order: invisible chars (first appearance), then patterns, then
/// `hardcoded_secret`. Empty = clean.
pub fn scan_threats(text: &str) -> Vec<String> {
    let raw: String = text.chars().take(SCAN_CHARS).collect();
    let mut findings: Vec<String> = Vec::new();
    for c in raw.chars() {
        if INVISIBLE.contains(&c) || INVISIBLE_ISOLATES.contains(&c) {
            let id = format!("invisible_unicode_U+{:04X}", c as u32);
            if !findings.contains(&id) {
                findings.push(id);
            }
        }
    }
    let folded: String = raw.nfkc().collect();
    for (regex, id) in COMPILED.iter() {
        if regex.is_match(&folded) {
            findings.push((*id).to_string());
        }
    }
    if has_secret(&folded) {
        findings.push("hardcoded_secret".to_string());
    }
    findings
}

/// A secret-looking assignment whose value is not an env var NAME (`MY_APP_KEY`).
fn has_secret(text: &str) -> bool {
    let mut start = 0;
    while let Some(caps) = SECRET.captures_at(text, start) {
        let prefix = caps.get(1).expect("group 1");
        if !ENV_NAME.is_match(&text[prefix.end()..]) {
            return true;
        }
        let whole = caps.get(0).expect("group 0");
        start = whole.start()
            + text[whole.start()..]
                .chars()
                .next()
                .map_or(1, char::len_utf8);
    }
    false
}

/// The block message for the first finding, `None` when clean.
pub fn threat_message(text: &str) -> Option<String> {
    let first = scan_threats(text).into_iter().next()?;
    Some(match first.strip_prefix("invisible_unicode_") {
        Some(code) => {
            format!(
                "Blocked: content contains invisible unicode character {code} (possible injection)."
            )
        }
        None => format!(
            "Blocked: content matches threat pattern '{first}'. Content is injected into the system prompt and must not contain injection or exfiltration payloads."
        ),
    })
}
