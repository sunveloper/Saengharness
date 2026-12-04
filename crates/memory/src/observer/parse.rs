// From claude-mem (Apache-2.0), translated to Rust and modified; see docs/third-party-notices.md.
//! XML reply parser: `<observation>` blocks, one `<summary>`,
//! or the `<skip_summary />` sentinel. Silent: the chain logs outcomes.

use std::collections::BTreeSet;
use std::sync::LazyLock;

use regex::{Captures, Regex};
use unicode_segmentation::UnicodeSegmentation;

/// One parsed observation; `kind` is the emitted type (unknown types are kept).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedObservation {
    pub kind: String,
    pub title: Option<String>,
    pub subtitle: Option<String>,
    pub narrative: Option<String>,
    pub facts: Vec<String>,
    pub concepts: Vec<String>,
    pub files_read: Vec<String>,
    pub files_modified: Vec<String>,
}

/// A summary, or the skip sentinel (`skipped`, every field `None`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ParsedSummary {
    pub request: Option<String>,
    pub investigated: Option<String>,
    pub learned: Option<String>,
    pub completed: Option<String>,
    pub next_steps: Option<String>,
    pub notes: Option<String>,
    pub skipped: bool,
    pub skip_reason: Option<String>,
}

/// A valid reply: observations, or a summary, never both.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Parsed {
    pub observations: Vec<ParsedObservation>,
    pub summary: Option<ParsedSummary>,
    /// Sorted lowercase off-schema tags from salvaged blocks; `None` when there were none.
    pub schema_drift: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(clippy::large_enum_variant)] // short-lived return value; boxing buys nothing
pub enum ParseResult {
    Valid(Parsed),
    Invalid,
}

const TITLE_MAX_GRAPHEMES: usize = 120;
const TITLE_TRUNCATE_AT: usize = 117;

const SCHEMA_TAGS: [&str; 11] = [
    "type",
    "title",
    "subtitle",
    "narrative",
    "facts",
    "fact",
    "concepts",
    "concept",
    "files_read",
    "files_modified",
    "file",
];

const FIELD_ELEMENTS: [&str; 8] = [
    "type",
    "title",
    "subtitle",
    "narrative",
    "facts",
    "concepts",
    "files_read",
    "files_modified",
];

fn re(pattern: &str) -> Regex {
    Regex::new(pattern).expect("static parser regex")
}

static FENCE: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)^\s*```(?:xml)?\s*\n([\s\S]*?)\n```\s*$"));
static SKIP: LazyLock<Regex> =
    LazyLock::new(|| re(r#"(?i)<skip_summary(?:\s+reason="([^"]*)")?\s*/>"#));
static FIRST_ROOT: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)<(observation|summary)\b"));
static OBSERVATION: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)<observation>([\s\S]*?)</observation>"));
static SUMMARY: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)<summary>([\s\S]*?)</summary>"));
static LABEL_TITLE: LazyLock<Regex> = LazyLock::new(|| re(r"^\[\*\*title\*\*:\s*([\s\S]+?)\s*\]$"));
static REFERENCE: LazyLock<Regex> = LazyLock::new(|| {
    re(r"<!\[CDATA\[[\s\S]*?\]\]>|&(?:amp|lt|gt|quot|apos|#(?:x[0-9a-fA-F]+|[0-9]+));")
});
static DRIFT_TAG: LazyLock<Regex> = LazyLock::new(|| re(r"</?([A-Za-z_][A-Za-z0-9_-]*)\b[^>]*>"));
static SUMMARY_TAG: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)</?(?:summary|skip_summary)\b"));
static ANY_TAG: LazyLock<Regex> = LazyLock::new(|| re(r"<[^>]+>"));
/// `<NAME/>` or `<NAME>...</NAME>` per schema element (no backreferences in `regex`).
static FIELD_BLOCKS: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    FIELD_ELEMENTS
        .iter()
        .map(|n| re(&format!(r"(?i)<{n}(?:\s*/>|>[\s\S]*?</{n}>)")))
        .collect()
});

/// Parse one link reply. `types` = the mode's type ids; `types[0]` is the fallback type.
pub fn parse_agent_xml(raw: &str, types: &[&str]) -> ParseResult {
    if raw.trim().is_empty() {
        return ParseResult::Invalid;
    }
    let text = match FENCE.captures(raw) {
        Some(c) => c.get(1).map_or("", |m| m.as_str()),
        None => raw,
    };

    if let Some(c) = SKIP.captures(text) {
        return ParseResult::Valid(Parsed {
            observations: Vec::new(),
            summary: Some(ParsedSummary {
                skipped: true,
                skip_reason: c.get(1).map(|m| decode_xml_references(m.as_str())),
                ..ParsedSummary::default()
            }),
            schema_drift: None,
        });
    }

    let Some(root) = FIRST_ROOT.captures(text) else {
        return ParseResult::Invalid;
    };
    if root[1].eq_ignore_ascii_case("observation") {
        let mut drift = BTreeSet::new();
        let observations = parse_observation_blocks(text, types, &mut drift);
        if observations.is_empty() {
            return ParseResult::Invalid;
        }
        return ParseResult::Valid(Parsed {
            observations,
            summary: None,
            schema_drift: (!drift.is_empty()).then(|| drift.into_iter().collect()),
        });
    }

    match parse_summary_block(text) {
        Some(summary) => ParseResult::Valid(Parsed {
            observations: Vec::new(),
            summary: Some(summary),
            schema_drift: None,
        }),
        None => ParseResult::Invalid,
    }
}

fn parse_observation_blocks(
    text: &str,
    types: &[&str],
    drift: &mut BTreeSet<String>,
) -> Vec<ParsedObservation> {
    let mut out = Vec::new();
    for caps in OBSERVATION.captures_iter(text) {
        let content = &caps[1];
        let kind = extract_field(content, "type");
        let title = unwrap_label_wrapped_title(extract_field(content, "title"));
        let subtitle = extract_field(content, "subtitle");
        let narrative = extract_field(content, "narrative");
        let facts = extract_array_elements(content, "facts", "fact");
        let concepts = extract_array_elements(content, "concepts", "concept");
        let files_read = extract_array_elements(content, "files_read", "file");
        let files_modified = extract_array_elements(content, "files_modified", "file");

        // silent-ok: Option, an empty type list gives an empty kind
        let kind = kind.unwrap_or_else(|| types.first().copied().unwrap_or_default().to_string());
        let concepts: Vec<String> = concepts
            .iter()
            // silent-ok: split always yields a first item; Option default is unreachable
            .map(|c| c.split(':').next().unwrap_or_default().trim().to_string())
            .filter(|c| !c.is_empty() && *c != kind)
            .collect();

        let (mut title, mut narrative) = (title, narrative);
        if title.is_none() && narrative.is_none() && facts.is_empty() && concepts.is_empty() {
            let Some(salvage) = extract_unstructured(content) else {
                continue;
            };
            (title, narrative) = fallback(&salvage);
            for tag in DRIFT_TAG.captures_iter(content) {
                let name = tag[1].to_ascii_lowercase();
                if !SCHEMA_TAGS.contains(&name.as_str()) {
                    drift.insert(name);
                }
            }
        }

        out.push(ParsedObservation {
            kind,
            title,
            subtitle,
            narrative,
            facts,
            concepts,
            files_read,
            files_modified,
        });
    }
    out
}

fn parse_summary_block(text: &str) -> Option<ParsedSummary> {
    let content = SUMMARY.captures(text)?.get(1)?.as_str();
    let s = ParsedSummary {
        request: extract_field(content, "request"),
        investigated: extract_field(content, "investigated"),
        learned: extract_field(content, "learned"),
        completed: extract_field(content, "completed"),
        next_steps: extract_field(content, "next_steps"),
        notes: extract_field(content, "notes"),
        skipped: false,
        skip_reason: None,
    };
    let any = [
        &s.request,
        &s.investigated,
        &s.learned,
        &s.completed,
        &s.next_steps,
        &s.notes,
    ]
    .iter()
    .any(|f| f.is_some());
    any.then_some(s)
}

fn unwrap_label_wrapped_title(title: Option<String>) -> Option<String> {
    let title = title?;
    let inner = LABEL_TITLE
        .captures(&title)
        .map(|c| c[1].trim().to_string())
        // silent-ok: Option, a title without a label wrapper has no inner text and keeps the title
        .unwrap_or_default();
    Some(if inner.is_empty() { title } else { inner })
}

fn element_regex(name: &str) -> Regex {
    re(&format!(r"(?i)<{name}>([\s\S]*?)</{name}>"))
}

fn extract_field(content: &str, name: &str) -> Option<String> {
    let caps = element_regex(name).captures(content)?;
    let decoded = decode_xml_references(caps[1].trim());
    (!decoded.trim().is_empty()).then_some(decoded)
}

fn extract_array_elements(content: &str, array: &str, element: &str) -> Vec<String> {
    let Some(caps) = element_regex(array).captures(content) else {
        return Vec::new();
    };
    element_regex(element)
        .captures_iter(&caps[1])
        .map(|c| decode_xml_references(c[1].trim()))
        .filter(|v| !v.trim().is_empty())
        .collect()
}

/// Decode the five named entities and legal numeric references; CDATA and anything else
/// stays literal. One pass, so `&amp;lt;` becomes `&lt;`.
pub(crate) fn decode_xml_references(value: &str) -> String {
    REFERENCE
        .replace_all(value, |c: &Captures| {
            let r = &c[0];
            if r.starts_with("<![CDATA[") {
                return r.to_string();
            }
            let name = &r[1..r.len() - 1];
            let named = match name {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                _ => None,
            };
            if let Some(ch) = named {
                return ch.to_string();
            }
            let code = match name.strip_prefix("#x") {
                Some(hex) => u32::from_str_radix(hex, 16).ok(),
                None => name[1..].parse::<u32>().ok(),
            };
            match code {
                Some(cp)
                    if cp == 9
                        || cp == 10
                        || cp == 13
                        || (0x20..=0xD7FF).contains(&cp)
                        || (0xE000..=0xFFFD).contains(&cp)
                        || (0x10000..=0x10FFFF).contains(&cp) =>
                {
                    char::from_u32(cp).map_or_else(|| r.to_string(), String::from)
                }
                _ => r.to_string(),
            }
        })
        .into_owned()
}

fn extract_unstructured(content: &str) -> Option<String> {
    if SUMMARY_TAG.is_match(content) {
        return None;
    }
    let mut text = content.to_string();
    for block in FIELD_BLOCKS.iter() {
        text = block.replace_all(&text, " ").into_owned();
    }
    let text = ANY_TAG.replace_all(&text, " ").replace("\r\n", "\n");
    let joined = text
        .split('\n')
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    let joined = joined.trim();
    (!joined.is_empty()).then(|| joined.to_string())
}

fn fallback(text: &str) -> (Option<String>, Option<String>) {
    let lines: Vec<&str> = text
        .split('\n')
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let first = lines.first().copied().unwrap_or_else(|| text.trim());
    let graphemes: Vec<&str> = first.graphemes(true).collect();
    let (title, narrative_lines) = if graphemes.len() > TITLE_MAX_GRAPHEMES {
        let mut rest = vec![graphemes[TITLE_TRUNCATE_AT..].concat().trim().to_string()];
        rest.extend(lines.iter().skip(1).map(|l| l.to_string()));
        (
            format!("{}...", graphemes[..TITLE_TRUNCATE_AT].concat()),
            rest,
        )
    } else {
        (
            first.to_string(),
            lines.iter().skip(1).map(|l| l.to_string()).collect(),
        )
    };
    let narrative = narrative_lines
        .into_iter()
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    let narrative = narrative.trim();
    (
        Some(title),
        (!narrative.is_empty()).then(|| narrative.to_string()),
    )
}
