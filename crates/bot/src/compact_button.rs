//! The turn-end `🗜️ Compact` button (design `docs/designs/manual-compact.md`): a separate small
//! card (not the feedback card's row: that one only exists after a verified turn). A click toggles
//! `armed` in the session's `compact_offer.json`; the next prompt then compacts first.

use std::path::Path;

use twilight_model::channel::message::Component;
use twilight_model::channel::message::component::{ActionRow, Button, ButtonStyle};

use crate::compact_offer;
use crate::out::{DeleteButton, Message};
use crate::t;

/// Button custom id; the router kind is the segment after `saengharness:`.
pub const CUSTOM_ID: &str = "saengharness:compact:arm";
pub const KIND: &str = "compact";

/// Text and button row for the armed / disarmed state (a click edits the message to it).
pub fn card_parts(armed: bool) -> (String, Vec<Component>) {
    let (content, label) = if armed {
        (
            t!(th: "🗜️ จะ compact ก่อน prompt ถัดไป", en: "🗜️ Will compact before the next prompt"),
            t!(th: "↩️ ยกเลิก", en: "↩️ Cancel"),
        )
    } else {
        (
            t!(th: "🗜️ เซสชันใหญ่แล้ว — compact ก่อน prompt ถัดไปไหม?", en: "🗜️ The session is large — compact before the next prompt?"),
            t!(th: "🗜️ Compact", en: "🗜️ Compact"),
        )
    };
    let button = Component::Button(Button {
        id: None,
        custom_id: Some(CUSTOM_ID.to_owned()),
        disabled: false,
        emoji: None,
        label: Some(label.to_string()),
        style: ButtonStyle::Secondary,
        url: None,
        sku_id: None,
    });
    (
        content.to_string(),
        vec![Component::ActionRow(ActionRow {
            id: None,
            components: vec![button],
        })],
    )
}

/// The card posted at turn end.
pub fn card() -> Message {
    let (content, components) = card_parts(false);
    Message {
        content,
        components,
        delete_button: DeleteButton::Reply,
        ..Message::default()
    }
}

/// Click: flip `armed` in `dir`; `Some(new armed)`, `None` when the write failed (ERROR logged
/// by [`compact_offer::save`]).
pub fn toggle(dir: &Path) -> Option<bool> {
    let mut s = compact_offer::load(dir);
    s.armed = !s.armed;
    compact_offer::save(dir, &s).then_some(s.armed)
}

/// After posting the button: remember the size so it is not offered again until +20%.
pub fn mark_offered(dir: &Path, prefix: Option<i64>) {
    let mut s = compact_offer::load(dir);
    s.last_offered = prefix;
    compact_offer::save(dir, &s);
}
