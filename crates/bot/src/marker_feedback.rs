//! Owner 2026-11-13, the bot half of docs/harness.md#marker-feedback: a `SAENGHARNESS_GATE`,
//! `SAENGHARNESS_PREFERENCE` or `SAENGHARNESS_GOAL` line the parser cannot read (no JSON object, or
//! its required key missing) is stripped like any marker, so nothing told the model. [`unreadable`] finds those
//! lines in a reply; [`block`] renders the note `Jobs` puts at the top of the channel's next
//! prompt (once; `session::transcript::INJECTED_PREFIXES` strips it from the stored prompt).

use memory::curated::json_object_after;

use crate::goal::{self, GOAL_MARKER};
use crate::{gate, preference};

/// First line of the block; the transcript cuts from here to [`FOOTER`].
pub const HEADER: &str = "[Marker feedback — a marker line in your last reply was unreadable]";
/// Last line of the block.
pub const FOOTER: &str =
    "Write the exact form next time; the unreadable line was stripped and had no effect.";

const GATE_FORM: &str = r#"SAENGHARNESS_GATE {"question": "one clear question", "options": ["A", "B"], "resume_when": "what the answer unlocks"}"#;
const PREF_FORM: &str =
    r#"SAENGHARNESS_PREFERENCE {"rule": "one imperative sentence", "scope": "repo"}"#;
const GOAL_FORM: &str = r#"SAENGHARNESS_GOAL {"met": ["a1"]}"#;

/// Every gate/preference/goal marker line in `text` (after `untag_markers`) the stores skip:
/// `(the line, the expected form)`, in order. The same checks as `GateStore::apply_markers`
/// (`question` non-empty), `Preferences::apply_markers` (`rule` non-empty) and
/// `Goals::apply_markers` (a non-empty `met` list or `progress` map; a backend `objective` / `acceptance` /
/// `boundary` is ignored by rule, not unreadable, so it gets no feedback).
pub fn unreadable(text: &str) -> Vec<(String, &'static str)> {
    let mut out = Vec::new();
    for line in text.lines() {
        for (marker, form, readable) in [
            (gate::MARKER, GATE_FORM, gate_readable as Check),
            (preference::MARKER, PREF_FORM, pref_readable),
            (GOAL_MARKER, GOAL_FORM, goal_readable),
        ] {
            let Some(at) = line.find(marker) else {
                continue;
            };
            let data = json_object_after(&line[at + marker.len()..]);
            if !data.is_some_and(readable) {
                out.push((line.trim().to_owned(), form));
            }
        }
    }
    out
}

type Data = serde_json::Map<String, serde_json::Value>;
type Check = fn(Data) -> bool;

fn text_at(data: &Data, key: &str) -> bool {
    data.get(key)
        .and_then(|v| v.as_str())
        .is_some_and(|v| !v.trim().is_empty())
}

fn gate_readable(data: Data) -> bool {
    text_at(&data, "question")
}

fn pref_readable(data: Data) -> bool {
    text_at(&data, "rule")
}

fn goal_readable(data: Data) -> bool {
    ["objective", "acceptance", "boundary"]
        .iter()
        .any(|k| data.contains_key(*k))
        || !goal::as_list(data.get("met")).is_empty()
        || !goal::progress_pairs(data.get("progress")).is_empty()
}

/// The feedback block for `bad` (from [`unreadable`]); `None` when empty. `SAENGHARNESS_OUTPUT`
/// pairs carry the schema's expected form, so the shape is `(line, form)` both sides.
pub fn block(bad: &[(String, String)]) -> Option<String> {
    if bad.is_empty() {
        return None;
    }
    let mut lines = vec![HEADER.to_owned()];
    for (line, form) in bad {
        lines.push(format!("- got: {line}\n  expected: {form}"));
    }
    lines.push(FOOTER.to_owned());
    Some(lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn readable_markers_give_no_feedback() {
        let text = format!(
            "ok\n{} {{\"question\": \"go?\", \"options\": [\"A\"]}}\n{} {{\"rule\": \"never push\"}}",
            gate::MARKER,
            preference::MARKER
        );
        assert!(unreadable(&text).is_empty());
        assert_eq!(block(&[]), None);
    }

    #[test]
    fn goal_lines_need_a_met_list_unless_they_carry_a_backend_goal() {
        let ok = format!(
            "{GOAL_MARKER} {{\"met\": [\"a1\", 2]}}\n{GOAL_MARKER} {{\"objective\": \"Ship it\"}}"
        );
        assert!(unreadable(&ok).is_empty(), "{:?}", unreadable(&ok));
        let bad = format!(
            "{GOAL_MARKER} {{\"met\": [a1]}}\n{GOAL_MARKER} {{\"met\": []}}\n{GOAL_MARKER} {{\"done\": \"a1\"}}"
        );
        let found = unreadable(&bad);
        assert_eq!(found.len(), 3, "{found:?}");
        assert!(found.iter().all(|(_, form)| *form == GOAL_FORM));
    }

    #[test]
    fn bad_json_and_missing_keys_are_quoted_with_the_form() {
        let text = format!(
            "ok\n{} {{\"question\": \"go?\", \"options\": [A]}}\n{} {{\"scope\": \"repo\"}}\n{} nothing",
            gate::MARKER,
            preference::MARKER,
            gate::MARKER
        );
        let bad = unreadable(&text);
        assert_eq!(bad.len(), 3, "{bad:?}");
        assert_eq!(bad[0].1, GATE_FORM);
        assert_eq!(bad[1].1, PREF_FORM);
        assert!(bad[2].0.ends_with("nothing"));
        let note = block(
            &bad.iter()
                .map(|(l, f)| (l.clone(), f.to_string()))
                .collect::<Vec<_>>(),
        )
        .unwrap();
        assert!(note.starts_with(HEADER) && note.ends_with(FOOTER), "{note}");
        assert_eq!(note.matches("- got: ").count(), 3);
    }
}
