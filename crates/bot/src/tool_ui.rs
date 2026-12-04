//! The `!tool on` card (owner 2026-11-06): one multi-select of the tool bundles an Anvil thread
//! can unlock ([`crate::session::UNLOCKABLE_TOOLS`]); each option is one bundle (🧭 Browser Tool =
//! `browser` with every action + `browser_setup`). Every render reads
//! [`crate::session::SessionStore::get_tools`], the resolver the turn's env also reads. Custom id
//! `saengharness:tool:pick:<channel>`: stateless, routed after a restart. Doc: `docs/dispatch.md#tool`.

use twilight_model::channel::message::Component;
use twilight_model::channel::message::component::{
    ActionRow, Container, SelectMenu, SelectMenuOption, SelectMenuType,
};

use crate::cards::{PREFIX, text_display};
use crate::out::{DeleteButton, Message};
use crate::session::UNLOCKABLE_TOOLS;
use crate::t;

pub const KIND: &str = "tool";

const ACCENT_ON: u32 = 0x2E_CC71;
const ACCENT_OFF: u32 = 0x60_7D8B;

/// The owner-facing name of a bundle key.
pub fn label(key: &str) -> String {
    match key {
        "browser" => "🧭 Browser Tool".to_owned(),
        "roblox" => "🎮 Roblox Studio".to_owned(),
        other => other.to_owned(),
    }
}

fn description(key: &str) -> Option<String> {
    match key {
        "browser" => Some(
            t!(
                th: "คุม Chrome จริง: เปิดเว็บ คลิก พิมพ์ screenshot ดาวน์โหลด (ครบทุก action)",
                en: "Drive the real Chrome: open, click, type, screenshot, download (every action)"
            )
            .to_owned(),
        ),
        "roblox" => Some(
            t!(
                th: "MCP ของ Roblox Studio: รัน Luau อ่าน/แก้ script ดู instance จับภาพจอ",
                en: "Roblox Studio MCP: run Luau, read/edit scripts, inspect instances, capture the screen"
            )
            .to_owned(),
        ),
        _ => None,
    }
}

/// The status line every renderer shares: what the next turn gets.
pub fn status_line(picked: &[String]) -> String {
    if picked.is_empty() {
        return t!(th: "ยังไม่ได้เปิด tool เสริม", en: "No extra tool unlocked").to_owned();
    }
    let names: Vec<String> = picked.iter().map(|k| label(k)).collect();
    t!(
        th: format!("เปิดอยู่: {}", names.join(", ")),
        en: format!("Unlocked: {}", names.join(", "))
    )
}

fn custom_id(channel_id: u64) -> String {
    format!("{PREFIX}{KIND}:pick:{channel_id}")
}

/// The card for `channel_id` with `picked` (the resolver's value) preselected.
pub fn card(channel_id: u64, picked: &[String]) -> Message {
    let options: Vec<SelectMenuOption> = UNLOCKABLE_TOOLS
        .iter()
        .map(|key| SelectMenuOption {
            default: picked.iter().any(|p| p == key),
            description: description(key),
            emoji: None,
            label: label(key),
            value: (*key).to_owned(),
        })
        .collect();
    let text = format!(
        "{}\n{}",
        t!(th: "🧰 **Tool เสริมของ Anvil**", en: "🧰 **Anvil extra tools**"),
        status_line(picked)
    );
    let footer = t!(
        th: "-# เลือกได้หลายตัว · มีผลตั้งแต่ turn ถัดไป · เอาออกทั้งหมด หรือ `!tool off` = ปิด",
        en: "-# pick several · applies from the next turn · clear all or `!tool off` = off"
    );
    let accent = if picked.is_empty() {
        ACCENT_OFF
    } else {
        ACCENT_ON
    };
    Message {
        components: vec![Component::Container(Container {
            id: None,
            accent_color: Some(Some(accent)),
            spoiler: None,
            components: vec![
                text_display(&text),
                Component::ActionRow(ActionRow {
                    id: None,
                    components: vec![Component::SelectMenu(SelectMenu {
                        id: None,
                        channel_types: None,
                        custom_id: custom_id(channel_id),
                        default_values: None,
                        disabled: false,
                        kind: SelectMenuType::Text,
                        max_values: Some(options.len() as u8),
                        min_values: Some(0),
                        options: Some(options),
                        placeholder: Some(
                            t!(th: "🧰 เลือก tool ที่จะปลดล็อก...", en: "🧰 Pick the tools to unlock...")
                                .to_owned(),
                        ),
                        required: None,
                    })],
                }),
                text_display(footer),
            ],
        })],
        v2: true,
        delete_button: DeleteButton::Never,
        ..Message::default()
    }
}

/// The channel of a `!tool` card click; `None` = not ours.
pub fn click_channel(custom_id: &str) -> Option<u64> {
    custom_id
        .strip_prefix(PREFIX)?
        .strip_prefix(KIND)?
        .strip_prefix(":pick:")?
        .parse()
        .ok() // silent-ok: a foreign custom id is not ours to answer
}
