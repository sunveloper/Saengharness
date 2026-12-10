//! `SAENGHARNESS_OBS` marker: one self-written observation per turn (docs/designs/obs-marker.md).

use crate::curated::{MarkerAt, json_object_after, take_markers};
use crate::store::strip_tags;
use serde_json::{Map, Value};

/// The marker word; only a whole line starting with it is taken.
pub const MARKER: &str = "SAENGHARNESS_OBS";

/// Session-block instruction (English: prompts to backends never follow the UI language).
pub const MARKER_FORMAT: &str = "End a turn that changed or learned something with one line: SAENGHARNESS_OBS {\"title\": \"<= 80 chars\", \"type\": \"bugfix|feature|refactor|change|discovery|decision\", \"summary\": \"<= 400 chars\", \"facts\": [\"<= 5 short facts\"], \"files\": [\"paths\"]}; skip it on a turn that only chats or reads.";

const TYPES: [&str; 6] = [
    "bugfix",
    "feature",
    "refactor",
    "change",
    "discovery",
    "decision",
];
const TITLE_CHARS: usize = 80;
const SUMMARY_CHARS: usize = 400;
const MAX_FACTS: usize = 5;
const MAX_FILES: usize = 20;

/// A validated marker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObsFields {
    pub title: String,
    pub obs_type: String,
    pub summary: String,
    pub facts: Vec<String>,
    pub files: Vec<String>,
}

/// What a reply's marker held.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Obs {
    Valid(ObsFields),
    /// Marker line present but unusable; the reason for the log.
    Invalid(String),
    Missing,
}

/// `(clean reply, marker)`: marker lines removed from the text; the last one wins.
pub fn take_obs(text: &str) -> (String, Obs) {
    let (clean, payloads) = take_markers(text, MARKER, MarkerAt::LineStart);
    let Some(last) = payloads.last() else {
        return (clean, Obs::Missing);
    };
    let obs = match json_object_after(last) {
        Some(map) => validate(&map),
        None => Obs::Invalid("no JSON object after the marker".into()),
    };
    (clean, obs)
}

fn text_field(map: &Map<String, Value>, key: &str, cap: usize) -> String {
    // silent-ok: Option, a missing or non-string field is empty and reported as Invalid by validate
    let raw = map.get(key).and_then(Value::as_str).unwrap_or_default();
    cut(strip_tags(raw).trim(), cap)
}

fn cut(text: &str, cap: usize) -> String {
    text.chars().take(cap).collect()
}

fn list_field(map: &Map<String, Value>, key: &str, max: usize, cap: usize) -> Vec<String> {
    let Some(Value::Array(items)) = map.get(key) else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(Value::as_str)
        .map(|s| cut(strip_tags(s).trim(), cap))
        .filter(|s| !s.is_empty())
        .take(max)
        .collect()
}

fn validate(map: &Map<String, Value>) -> Obs {
    let title = text_field(map, "title", TITLE_CHARS);
    if title.is_empty() {
        return Obs::Invalid("title missing or empty".into());
    }
    let summary = text_field(map, "summary", SUMMARY_CHARS);
    if summary.is_empty() {
        return Obs::Invalid("summary missing or empty".into());
    }
    let kind = map.get("type").and_then(Value::as_str).map(str::trim);
    let obs_type = match kind {
        Some(k) if TYPES.contains(&k) => k,
        _ => "change",
    };
    Obs::Valid(ObsFields {
        title,
        obs_type: obs_type.to_owned(),
        summary,
        facts: list_field(map, "facts", MAX_FACTS, SUMMARY_CHARS),
        files: list_field(map, "files", MAX_FILES, 300),
    })
}
