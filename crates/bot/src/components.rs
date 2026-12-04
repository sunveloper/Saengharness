//! Discord component builders shared by every card (ROADMAP §5.8; docs/architecture.md#shared-helpers).
//! Each fills the twilight struct the same way the per-card copies did: no component `id`, no
//! url/sku, unicode emoji only, a text select of exactly one value.

use twilight_model::channel::message::component::{
    ActionRow, Button, ButtonStyle, SelectMenu, SelectMenuOption, SelectMenuType,
};
use twilight_model::channel::message::{Component, EmojiReactionType};

/// A custom-id button; `emoji` is a unicode emoji or none.
pub fn button(
    custom_id: String,
    label: &str,
    emoji: Option<&str>,
    style: ButtonStyle,
    disabled: bool,
) -> Component {
    Component::Button(Button {
        id: None,
        custom_id: Some(custom_id),
        disabled,
        emoji: emoji.map(unicode),
        label: Some(label.to_owned()),
        style,
        url: None,
        sku_id: None,
    })
}

/// One action row around `components`.
pub fn row(components: Vec<Component>) -> Component {
    Component::ActionRow(ActionRow {
        id: None,
        components,
    })
}

/// A text select that takes exactly one value (not wrapped in a row).
pub fn select(
    custom_id: String,
    placeholder: String,
    options: Vec<SelectMenuOption>,
    disabled: bool,
) -> Component {
    Component::SelectMenu(SelectMenu {
        id: None,
        channel_types: None,
        custom_id,
        default_values: None,
        disabled,
        kind: SelectMenuType::Text,
        max_values: Some(1),
        min_values: Some(1),
        options: Some(options),
        placeholder: Some(placeholder),
        required: None,
    })
}

/// A text select that takes any number of its options, none included (not wrapped in a row).
pub fn multi_select(
    custom_id: String,
    placeholder: String,
    options: Vec<SelectMenuOption>,
) -> Component {
    let count = u8::try_from(options.len()).unwrap_or(u8::MAX);
    let Component::SelectMenu(mut menu) = select(custom_id, placeholder, options, false) else {
        unreachable!("select builds a SelectMenu")
    };
    (menu.min_values, menu.max_values) = (Some(0), Some(count));
    Component::SelectMenu(menu)
}

/// One select option.
pub fn option(
    label: String,
    value: String,
    description: Option<String>,
    emoji: Option<String>,
    default: bool,
) -> SelectMenuOption {
    SelectMenuOption {
        default,
        description,
        emoji: emoji.map(|name| EmojiReactionType::Unicode { name }),
        label,
        value,
    }
}

fn unicode(name: &str) -> EmojiReactionType {
    EmojiReactionType::Unicode {
        name: name.to_owned(),
    }
}
