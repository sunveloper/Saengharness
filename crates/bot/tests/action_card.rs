//! The ActionCard: one accent Components V2 card whose lettered buttons answer an ask_user
//! question or start a follow-up turn (builder half; the
//! click half is in `router.rs`).

use crate::fake;

use std::collections::HashSet;

use bot::cards::{
    ASK_ACCENT, Card, Cards, Chip, FOLLOWUPS_ACCENT, ask_card, ask_footer, disable_buttons,
    followups_card, followups_footer, followups_header,
};
use bot::out::DELETE_CUSTOM_ID;
use fake::*;
use serde_json::json;
use tempfile::TempDir;
use twilight_model::channel::message::component::{Button, Container, SelectMenu};
use twilight_model::channel::message::{Component, EmojiReactionType};

fn cards() -> (TempDir, Cards) {
    let dir = tempfile::tempdir().expect("temp dir");
    let conn =
        common::store::open(&dir.path().join("bot.db"), &[bot::MIGRATIONS]).expect("open bot.db");
    (dir, Cards::new(conn))
}

fn chip(label: &str, prompt: &str) -> Chip {
    Chip {
        label: label.to_owned(),
        prompt: prompt.to_owned(),
    }
}

fn chips() -> Card {
    followups_card(&[chip("Suite", "run suite"), chip("Push", "push")])
}

/// The card's one Container.
fn container(components: &[Component]) -> &Container {
    match components {
        [Component::Container(container)] => container,
        other => panic!("not one container: {other:?}"),
    }
}

fn texts(components: &[Component]) -> Vec<String> {
    container(components)
        .components
        .iter()
        .filter_map(|component| match component {
            Component::TextDisplay(text) => Some(text.content.clone()),
            _ => None,
        })
        .collect()
}

/// Every button, depth first.
fn buttons(components: &[Component]) -> Vec<Button> {
    components
        .iter()
        .flat_map(|component| match component {
            Component::Button(button) => vec![button.clone()],
            Component::ActionRow(row) => buttons(&row.components),
            Component::Container(container) => buttons(&container.components),
            _ => Vec::new(),
        })
        .collect()
}

fn labels(components: &[Component]) -> Vec<String> {
    buttons(components)
        .into_iter()
        .filter_map(|button| button.label)
        .collect()
}

fn custom_ids(components: &[Component]) -> Vec<String> {
    buttons(components)
        .into_iter()
        .filter_map(|button| button.custom_id)
        .collect()
}

/// Entries per action row, depth first.
fn row_lengths(components: &[Component]) -> Vec<usize> {
    components
        .iter()
        .flat_map(|component| match component {
            Component::ActionRow(row) => vec![row.components.len()],
            Component::Container(container) => row_lengths(&container.components),
            _ => Vec::new(),
        })
        .collect()
}

/// Every select menu, depth first.
fn selects(components: &[Component]) -> Vec<SelectMenu> {
    components
        .iter()
        .flat_map(|component| match component {
            Component::SelectMenu(select) => vec![select.clone()],
            Component::ActionRow(row) => selects(&row.components),
            Component::Container(container) => selects(&container.components),
            _ => Vec::new(),
        })
        .collect()
}

fn emoji(button: &Button) -> Option<&str> {
    match &button.emoji {
        Some(EmojiReactionType::Unicode { name }) => Some(name.as_str()),
        _ => None,
    }
}

#[test]
fn chip_card_is_an_accent_card_with_lettered_buttons() {
    let card = chips();
    assert_eq!(card.answers, ["run suite", "push"]);
    let v2 = card.v2();
    assert_eq!(container(&v2).accent_color, Some(Some(FOLLOWUPS_ACCENT)));
    assert_eq!(
        texts(&v2),
        [
            format!(
                "{}\n**A.** **Suite** — run suite\n**B.** **Push** — push",
                followups_header()
            ),
            followups_footer().to_owned()
        ]
    );
    assert_eq!(labels(&v2), ["A", "B"]);
    assert_eq!(
        custom_ids(&v2),
        ["saengharness:followup:0", "saengharness:followup:1"]
    );
    let [select] = selects(&v2).try_into().expect("one multi-select");
    assert_eq!(select.custom_id, "saengharness:followup:multi");
    assert_eq!((select.min_values, select.max_values), (Some(1), Some(2)));
    let options: Vec<(String, String)> = select
        .options
        .unwrap_or_default()
        .into_iter()
        .map(|o| (o.label, o.value))
        .collect();
    assert_eq!(
        options,
        [
            ("A. run suite".to_owned(), "0".to_owned()),
            ("B. push".to_owned(), "1".to_owned())
        ]
    );
}

#[test]
fn a_single_chip_has_no_multi_select_and_option_labels_stay_within_50_chars() {
    let one = followups_card(&[chip("Only", "only step")]);
    assert!(selects(&one.v2()).is_empty());
    assert_eq!(one.footer, None);
    let long = "x".repeat(300);
    let card = followups_card(&[chip("L", &long), chip("S", "short")]);
    let [select] = selects(&card.v2()).try_into().expect("one multi-select");
    let label = &select.options.unwrap_or_default()[0].label;
    // 50, not Discord's 100: the labels share the card's byte budget (S5.24, 2026-11-01).
    assert_eq!(label.chars().count(), 50);
    // The classic fallback carries the select too.
    assert_eq!(selects(&card.classic().1).len(), 1);
}

#[test]
fn the_card_texts_follow_the_language_pick() {
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let v2 = chips().v2();
    let all = texts(&v2).join("\n");
    assert!(all.starts_with("### 💡 Suggested next steps\n"), "{all}");
    assert!(all.contains("Press a letter"), "{all}");
    let ask = ask_card(&[json!({"questions": [{"question": "Which?", "options": ["a"]}]})]);
    let ask_text = texts(&ask.v2()).join("\n");
    assert!(ask_text.starts_with("### ❓ Anvil asks\n"), "{ask_text}");
    assert!(
        !format!("{all}{ask_text}")
            .chars()
            .any(|c| ('\u{0E00}'..='\u{0E7F}').contains(&c)),
        "Thai left: {all}{ask_text}"
    );
}

#[tokio::test]
async fn a_click_disables_every_button_but_the_delete_and_marks_the_choice() {
    let (_dir, cards) = cards();
    let fake = Fake::new();
    let out = out(&fake).with_reply_delete_button(true);
    cards.send(&out, channel(), &chips()).await.expect("send");
    let sent = fake.lock().sent[0].1.components.clone();
    let after = disable_buttons(&sent, &["saengharness:followup:1".to_owned()]);
    let buttons = buttons(&after);
    assert_eq!(
        buttons
            .iter()
            .map(|button| button.custom_id.as_deref().unwrap_or_default())
            .collect::<Vec<_>>(),
        [
            "saengharness:followup:0",
            "saengharness:followup:1",
            DELETE_CUSTOM_ID
        ]
    );
    assert_eq!(
        buttons
            .iter()
            .map(|button| button.disabled)
            .collect::<Vec<_>>(),
        [true, true, false]
    );
    assert_eq!(
        buttons.iter().map(emoji).collect::<Vec<_>>(),
        [Some("❌"), Some("✅"), None]
    );
    assert_eq!(texts(&after), texts(&sent));
}

#[tokio::test]
async fn the_card_gets_the_delete_button_only_with_the_reply_setting_on() {
    for (on, count) in [(false, 2), (true, 3)] {
        let (_dir, cards) = cards();
        let fake = Fake::new();
        let out = out(&fake).with_reply_delete_button(on);
        cards.send(&out, channel(), &chips()).await.expect("send");
        let state = fake.lock();
        let message = &state.sent[0].1;
        assert!(message.v2);
        assert_eq!(buttons(&message.components).len(), count, "setting {on}");
    }
}

#[test]
fn chip_buttons_cap_at_12_in_rows_of_5() {
    let many: Vec<Chip> = (0..15)
        .map(|i| chip(&format!("c{i}"), &format!("p{i}")))
        .collect();
    let card = followups_card(&many);
    assert_eq!(card.answers.len(), 12);
    assert_eq!(card.answers.last().map(String::as_str), Some("p11"));
    assert!(!card.text.contains("c12"), "{}", card.text);
    // The multi-select row (12 options) first, then the buttons.
    assert_eq!(row_lengths(&card.v2()), [1, 5, 5, 2]);
    assert_eq!(labels(&card.v2()).last().map(String::as_str), Some("L"));
    assert_eq!(row_lengths(&card.classic().1), [1, 5, 5, 2]);
    let [select] = selects(&card.v2()).try_into().expect("one multi-select");
    assert_eq!(select.max_values, Some(12));
}

#[test]
fn ask_card_letters_the_first_question_and_answers_with_the_full_label() {
    let long = format!("use postgres {}", "x".repeat(120));
    let events = [json!({"questions": [
        {"header": "DB", "question": "Which?", "options": [
            {"label": "sqlite", "description": "file"}, long.as_str(),
        ]},
        {"question": "Also?", "options": ["yes"]},
    ]})];
    let card = ask_card(&events);
    assert_eq!(card.answers, ["sqlite", long.as_str()]);
    let v2 = card.v2();
    assert_eq!(container(&v2).accent_color, Some(Some(ASK_ACCENT)));
    assert_eq!(labels(&v2), ["A", "B"]);
    assert_eq!(
        custom_ids(&v2),
        ["saengharness:ask:0", "saengharness:ask:1"]
    );
    let texts = texts(&v2);
    assert_eq!(texts.len(), 2, "{texts:?}");
    assert!(
        texts[0].starts_with("### ❓ Anvil ถามกลับ\n**DB** — Which?\n**A.** sqlite (file)\n"),
        "{}",
        texts[0]
    );
    assert!(
        texts[0].contains(&format!("**B.** {long}\n**Also?**\n  • yes\n")),
        "{}",
        texts[0]
    );
    assert_eq!(texts[1], ask_footer());
}

#[test]
fn ask_options_past_12_stay_in_the_text_without_buttons() {
    let options: Vec<String> = (0..13).map(|i| format!("o{i}")).collect();
    let card = ask_card(&[json!({"questions": [{"question": "Pick", "options": options}]})]);
    assert_eq!(card.answers.len(), 12);
    assert!(card.text.contains("**L.** o11\n  • o12\n"), "{}", card.text);
}

#[test]
fn long_card_text_is_split_never_cut() {
    let long: Vec<Chip> = (0..12)
        .map(|i| chip(&format!("c{i}"), &"ก".repeat(400)))
        .collect();
    let full = std::iter::once(followups_header().to_owned())
        .chain(long.iter().enumerate().map(|(i, c)| {
            format!(
                "**{}.** **{}** — {}",
                (b'A' + i as u8) as char,
                c.label,
                c.prompt
            )
        }))
        .collect::<Vec<_>>()
        .join("\n");
    let card = followups_card(&long);
    assert!(!card.text.ends_with('…'), "card text was cut");
    assert!(
        card.text.chars().count() <= 3800,
        "{}",
        card.text.chars().count()
    );
    // Discord refuses V2 components past ~10,000 UTF-8 bytes (413, 40005; S5.24 probe).
    assert!(
        card.text.len() <= 9000,
        "card text {} bytes",
        card.text.len()
    );
    let rejoined = card
        .lead
        .iter()
        .chain([&card.text])
        .cloned()
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(rejoined, full, "text lost on the split");
    // The card keeps the tail, so the last option stays above its button.
    assert!(card.text.ends_with(&long[11].prompt));
    assert!(card.lead.iter().all(|part| part.chars().count() <= 2000));
    assert!(followups_card(&long[..1]).lead.is_empty());
}

#[tokio::test]
async fn a_long_thai_card_passes_twilights_validation() {
    use twilight_http::request::TryIntoRequest;
    use twilight_model::channel::message::MessageFlags;
    // Thai is 3 UTF-8 bytes a char; twilight caps one TextDisplay at 2000 bytes.
    let long: Vec<Chip> = (0..12)
        .map(|i| chip(&format!("c{i}"), &"ก".repeat(400)))
        .collect();
    let options: Vec<String> = (0..12).map(|i| format!("{i}{}", "ข".repeat(300))).collect();
    let ask = ask_card(&[json!({"questions": [{"question": "Q", "options": options}]})]);
    let client = twilight_http::Client::new("token".into());
    for card in [followups_card(&long), ask] {
        let components = card.v2();
        let request = client
            .create_message(twilight_model::id::Id::new(1))
            .flags(MessageFlags::IS_COMPONENTS_V2)
            .components(&components);
        if let Err(error) = request.try_into_request() {
            panic!("{:?} card refused: {error}", card.kind);
        }
    }
}

#[test]
fn custom_ids_stay_unique_and_within_100_chars() {
    let many: Vec<Chip> = (0..12).map(|i| chip("c", &format!("p{i}"))).collect();
    let options: Vec<String> = (0..12).map(|i| format!("o{i}")).collect();
    let ask = ask_card(&[json!({"questions": [{"question": "Q", "options": options}]})]);
    for card in [followups_card(&many), ask] {
        let ids = custom_ids(&card.v2());
        assert_eq!(ids.len(), 12);
        assert_eq!(ids.iter().collect::<HashSet<_>>().len(), 12, "{ids:?}");
        assert!(ids.iter().all(|id| id.len() <= 100), "{ids:?}");
    }
}

#[test]
fn a_multi_claim_names_each_picked_button_and_an_old_one_names_none() {
    use bot::cards::{choice_of, chosen_buttons};
    let picks = ["2".to_owned(), "0".to_owned(), "2".to_owned()];
    let claim = choice_of("saengharness:followup:multi", &picks);
    assert_eq!(claim, "saengharness:followup:multi=0,2");
    assert_eq!(
        chosen_buttons(&claim),
        ["saengharness:followup:0", "saengharness:followup:2"]
    );
    assert_eq!(
        choice_of("saengharness:followup:1", &[]),
        "saengharness:followup:1"
    );
    assert_eq!(
        chosen_buttons("saengharness:followup:1"),
        ["saengharness:followup:1"]
    );
    assert!(chosen_buttons("saengharness:followup:multi").is_empty());
}

#[test]
fn a_disable_with_no_choice_leaves_the_buttons_unmarked() {
    let card = followups_card(&[chip("A", "a"), chip("B", "b")]);
    let after = disable_buttons(&card.v2(), &[]);
    assert!(
        buttons(&after)
            .iter()
            .all(|b| b.emoji.is_none() && b.disabled)
    );
}
