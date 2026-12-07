//! Owner 2026-11-13, the bot half of docs/harness.md#marker-feedback: a `SAENGHARNESS_GATE`,
//! `SAENGHARNESS_PREFERENCE` or `SAENGHARNESS_GOAL` line the parser cannot read (no JSON object, or
//! its required key missing) is stripped like any marker, so nothing told the model. [`unreadable`] finds those
//! lines in a reply; [`block`] renders the note. Design prompt-injections step 3 (B, 2026-12-07):
//! the note is no longer prepended to the next prompt. `Jobs` posts a turn-end notice naming the
//! markers with a "fix markers" button ([`CUSTOM_ID`]); the note is stored in `cards` under
//! [`KIND`] by the notice's message id, and the router's click starts a turn with it ([`stored`]).

use memory::curated::json_object_after;
use rusqlite::OptionalExtension;
use twilight_model::channel::message::Component;
use twilight_model::channel::message::component::{Button, ButtonStyle};
use twilight_model::id::Id;
use twilight_model::id::marker::{ChannelMarker, MessageMarker};

use crate::cards::{Cards, sql_id};
use crate::goal::{self, GOAL_MARKER};
use crate::t;
use crate::{gate, preference};

/// Router kind and `cards.kind` of the fix-markers notice.
pub const KIND: &str = "markerfix";
/// The notice's button; the click reads the stored prompt by the clicked message id.
pub const CUSTOM_ID: &str = "saengharness:markerfix:run";
/// A stored prompt is kept as long as a held notice.
const KEEP_S: f64 = crate::held_notice::KEEP_DAYS as f64 * 86_400.0;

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

/// The short marker names (`GATE`, `OUTPUT`, ..) of `bad` pairs, in order, once: each expected
/// form starts with its `SAENGHARNESS_<NAME>` marker. Short, so no marker text reaches Discord.
pub fn names(bad: &[(String, String)]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for (_, form) in bad {
        let marker = form.split_whitespace().next().unwrap_or(""); // silent-ok: a blank form has no name
        let name = marker
            .strip_prefix("SAENGHARNESS_")
            .unwrap_or(marker)
            .to_owned();
        if !name.is_empty() && !out.contains(&name) {
            out.push(name);
        }
    }
    out
}

/// The notice line naming the unreadable `names`.
pub fn notice_line(names: &[String]) -> String {
    let names = names
        .iter()
        .map(|n| format!("`{n}`"))
        .collect::<Vec<_>>()
        .join(", ");
    t!(
        th: format!("⚠️ **marker อ่านไม่ได้** ในคำตอบนี้: {names} — บรรทัดนั้นถูกตัดทิ้งและไม่มีผล กดปุ่มให้โมเดลเขียนใหม่ (ไม่กด = ไม่มีอะไรเกิดขึ้น)"),
        en: format!("⚠️ **Unreadable marker lines** in this reply: {names} — they were stripped and had no effect. Press the button to have the model write them again (nothing happens unless you press it)")
    )
}

/// The "fix markers" button.
pub fn button() -> Component {
    Component::Button(Button {
        id: None,
        custom_id: Some(CUSTOM_ID.to_owned()),
        disabled: false,
        emoji: None,
        label: Some(t!(th: "🔧 แก้ marker", en: "🔧 Fix markers").to_owned()),
        style: ButtonStyle::Secondary,
        url: None,
        sku_id: None,
    })
}

/// Stores `prompt` as the turn the notice `message`'s button starts (`cards`, kind [`KIND`]).
pub fn store(
    cards: &Cards,
    channel: Id<ChannelMarker>,
    message: Id<MessageMarker>,
    prompt: &str,
) -> rusqlite::Result<()> {
    let channel = sql_id(channel.get())?;
    let message = sql_id(message.get())?;
    let state = serde_json::json!({ "prompt": prompt }).to_string();
    let now = common::clock::secs_f64();
    common::store::write(&mut cards.conn(), |tx| {
        tx.execute("DELETE FROM cards WHERE expires_at <= ?1", [now])?;
        tx.execute(
            "INSERT INTO cards (kind, channel_id, message_id, state, created_at, expires_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            (KIND, channel, message, &state, now, now + KEEP_S),
        )?;
        Ok(())
    })
}

/// The prompt stored for notice `message`; `None` = no live row (expired, unknown, unreadable).
pub fn stored(cards: &Cards, message: Id<MessageMarker>) -> rusqlite::Result<Option<String>> {
    let message = sql_id(message.get())?;
    let state: Option<String> = cards
        .conn()
        .query_row(
            "SELECT state FROM cards WHERE message_id = ?1 AND kind = ?2
             AND (expires_at IS NULL OR expires_at > ?3)",
            (message, KIND, common::clock::secs_f64()),
            |row| row.get(0),
        )
        .optional()?;
    Ok(state
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
        .and_then(|v| v["prompt"].as_str().map(str::to_owned)))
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
