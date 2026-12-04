//! The ✖ delete button `Out` adds to every message: appended to the message's own last button
//! row, else a new row; backend replies get it only with `SAENGHARNESS_REPLY_DELETE_BUTTON` on.

use crate::fake;

use bot::out::edit_queue::EditQueue;
use bot::out::outbox::Outbox;
use bot::out::{
    DELETE_CUSTOM_ID, DELETE_LABEL, DeleteButton, Edit, Message, View, send_job_result,
};
use fake::*;
use twilight_model::channel::message::Component;
use twilight_model::channel::message::component::{
    ActionRow, Button, ButtonStyle, Container, SelectMenu, SelectMenuOption, SelectMenuType,
    TextDisplay,
};

/// Every custom_id, depth-first.
fn ids(components: &[Component]) -> Vec<String> {
    let mut found = Vec::new();
    for component in components {
        match component {
            Component::ActionRow(row) => found.extend(ids(&row.components)),
            Component::Container(container) => found.extend(ids(&container.components)),
            Component::Button(button) => found.extend(button.custom_id.clone()),
            Component::SelectMenu(menu) => found.push(menu.custom_id.clone()),
            _ => {}
        }
    }
    found
}

fn has_x(components: &[Component]) -> bool {
    ids(components).iter().any(|id| id == DELETE_CUSTOM_ID)
}

/// (style, label, has an emoji) of every ✖, depth-first.
fn x_looks(components: &[Component]) -> Vec<(ButtonStyle, Option<String>, bool)> {
    let mut found = Vec::new();
    for component in components {
        match component {
            Component::ActionRow(row) => found.extend(x_looks(&row.components)),
            Component::Container(container) => found.extend(x_looks(&container.components)),
            Component::Button(button) if button.custom_id.as_deref() == Some(DELETE_CUSTOM_ID) => {
                found.push((button.style, button.label.clone(), button.emoji.is_some()));
            }
            _ => {}
        }
    }
    found
}

fn button(custom_id: &str) -> Component {
    Component::Button(Button {
        id: None,
        custom_id: Some(custom_id.to_owned()),
        disabled: false,
        emoji: None,
        label: Some(custom_id.to_owned()),
        style: ButtonStyle::Secondary,
        url: None,
        sku_id: None,
    })
}

fn row(components: Vec<Component>) -> Component {
    Component::ActionRow(ActionRow {
        id: None,
        components,
    })
}

fn select(custom_id: &str) -> Component {
    Component::SelectMenu(SelectMenu {
        id: None,
        channel_types: None,
        custom_id: custom_id.to_owned(),
        default_values: None,
        disabled: false,
        kind: SelectMenuType::Text,
        max_values: None,
        min_values: None,
        options: Some(vec![SelectMenuOption {
            default: false,
            description: None,
            emoji: None,
            label: "x".to_owned(),
            value: "x".to_owned(),
        }]),
        placeholder: None,
        required: None,
    })
}

fn text_display(content: &str) -> Component {
    Component::TextDisplay(TextDisplay {
        id: None,
        content: content.to_owned(),
    })
}

fn container(components: Vec<Component>) -> Component {
    Component::Container(Container {
        id: None,
        accent_color: None,
        spoiler: None,
        components,
    })
}

fn card(components: Vec<Component>) -> Message {
    Message {
        components,
        ..Message::default()
    }
}

fn layout(components: Vec<Component>) -> Message {
    Message {
        components,
        v2: true,
        ..Message::default()
    }
}

/// What reached Discord when `message` went through a default `Out`.
async fn sent(message: Message) -> Message {
    let fake = Fake::new();
    out(&fake).send(channel(), &message).await.expect("send");
    fake.lock().sent[0].1.clone()
}

fn row_lengths(components: &[Component]) -> Vec<usize> {
    components
        .iter()
        .filter_map(|component| match component {
            Component::ActionRow(row) => Some(row.components.len()),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn card_gets_x_appended_to_its_own_row() {
    let sent = sent(card(vec![row(vec![button("a")])])).await;
    assert_eq!(sent.components.len(), 1);
    assert_eq!(ids(&sent.components), ["a", DELETE_CUSTOM_ID]);
    assert_eq!(
        x_looks(&sent.components),
        [(ButtonStyle::Danger, Some("✖".to_owned()), false)]
    );
}

#[tokio::test]
async fn full_row_or_select_row_gets_x_on_a_new_row() {
    let full = sent(card(vec![row((0..5)
        .map(|i| button(&i.to_string()))
        .collect())]))
    .await;
    assert_eq!(row_lengths(&full.components), [5, 1]);

    let menu = sent(card(vec![row(vec![select("s")])])).await;
    assert_eq!(ids(&menu.components), ["s", DELETE_CUSTOM_ID]);
    assert_eq!(menu.components.len(), 2);
}

#[tokio::test]
async fn x_is_added_once() {
    let sent = sent(card(vec![row(vec![button(DELETE_CUSTOM_ID)])])).await;
    assert_eq!(ids(&sent.components), [DELETE_CUSTOM_ID]);
}

#[tokio::test]
async fn v2_card_gets_x_in_its_last_action_row_or_a_new_row() {
    let boxed = sent(layout(vec![container(vec![
        text_display("hi"),
        row(vec![button("a")]),
    ])]))
    .await;
    assert_eq!(
        boxed.components.len(),
        1,
        "inside the container's row, not below it"
    );
    assert_eq!(ids(&boxed.components), ["a", DELETE_CUSTOM_ID]);

    let text_only = sent(layout(vec![text_display("hi")])).await;
    assert!(matches!(
        text_only.components.last(),
        Some(Component::ActionRow(_))
    ));
    assert_eq!(ids(&text_only.components), [DELETE_CUSTOM_ID]);
}

#[tokio::test]
async fn plain_send_gets_an_x_row() {
    let plain = sent(Message {
        content: "hi".to_owned(),
        ..Message::default()
    })
    .await;
    assert_eq!(plain.content, "hi");
    assert_eq!(row_lengths(&plain.components), [1]);
    assert_eq!(ids(&plain.components), [DELETE_CUSTOM_ID]);
}

#[tokio::test]
async fn classic_message_never_gets_a_sixth_row() {
    // Discord answers 400 to a sixth classic row: the ✖ is skipped instead.
    let rows = (0..5)
        .map(|r| row((0..5).map(|i| button(&format!("{r}{i}"))).collect()))
        .collect();
    let sent = sent(card(rows)).await;
    assert_eq!(row_lengths(&sent.components), [5; 5]);
    assert!(!has_x(&sent.components));
}

#[tokio::test]
async fn x_is_red_with_white_text_cross() {
    // Owner 2026-10-14: the red ❌ emoji vanished on a red button; label text renders white
    // on a danger button, so the cross is a label.
    assert_eq!(DELETE_LABEL, "✖");
    let payloads = [
        sent(Message::default()).await,
        sent(card(vec![row(vec![button("a")])])).await,
        sent(layout(vec![container(vec![row(vec![button("a")])])])).await,
    ];
    let looks: Vec<_> = payloads
        .iter()
        .flat_map(|message| x_looks(&message.components))
        .collect();
    assert_eq!(looks.len(), 3);
    assert!(
        looks
            .iter()
            .all(|look| *look == (ButtonStyle::Danger, Some(DELETE_LABEL.to_owned()), false)),
        "{looks:?}"
    );
}

#[tokio::test]
async fn backend_reply_x_follows_the_setting() {
    // Owner 2026-10-14: answer text and its question/follow-up cards get ✖ only with
    // `[saengharness] reply_delete_button` on (default off); everything else always does.
    for on in [false, true] {
        let fake = Fake::new();
        let out = out(&fake).with_reply_delete_button(on);
        let reply_card = Message {
            delete_button: DeleteButton::Reply,
            ..card(vec![row(vec![button("a")])])
        };
        out.send(channel(), &reply_card).await.expect("send");
        let queue = EditQueue::new(out.clone(), timing());
        let chips = View::Layout(vec![container(vec![row(vec![button("b")])])]);
        let delivery = send_job_result(&queue, channel(), "answer", None, Some(chips), None).await;
        assert!(delivery.error.is_none());
        let dir = tempfile::tempdir().expect("temp dir");
        let conn = common::store::open(&dir.path().join("bot.db"), &[bot::MIGRATIONS])
            .expect("open bot.db");
        let outbox = Outbox::new(conn);
        outbox
            .enqueue("j1", channel(), &["late answer".to_owned()])
            .expect("enqueue");
        assert_eq!(outbox.drain(&out).await, 1);
        let notice = Message {
            content: "bot notice".to_owned(),
            ..Message::default()
        };
        out.send(channel(), &notice).await.expect("send");

        let state = fake.lock();
        let x: Vec<bool> = state
            .sent
            .iter()
            .map(|(_, message)| has_x(&message.components))
            .collect();
        // reply card, answer text, chip card, redelivered answer, bot notice
        assert_eq!(x, [on, on, on, on, true], "reply_delete_button {on}");
    }
}

#[tokio::test]
async fn edit_gets_x_only_when_it_replaces_the_components() {
    let fake = Fake::new();
    let out = out(&fake);
    let replace = |delete_button| Edit {
        components: Some(vec![row(vec![button("a")])]),
        delete_button,
        ..Edit::default()
    };
    out.edit(msg(1), &text("progress")).await.expect("edit");
    out.edit(msg(1), &replace(DeleteButton::Always))
        .await
        .expect("edit");
    let cleared = Edit {
        components: Some(Vec::new()),
        ..Edit::default()
    };
    out.edit(msg(1), &cleared).await.expect("edit");
    out.edit(msg(1), &replace(DeleteButton::Never))
        .await
        .expect("edit");
    out.edit_original(&interaction(None), &replace(DeleteButton::Always))
        .await
        .expect("edit original");

    let state = fake.lock();
    let edits: Vec<_> = state
        .edits
        .iter()
        .map(|(_, edit)| edit.components.as_deref().map(ids))
        .collect();
    let id = |list: &[&str]| Some(list.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>());
    assert_eq!(
        edits,
        [
            None, // a text edit leaves Discord's components, ✖ included, as they are
            id(&["a", DELETE_CUSTOM_ID]),
            id(&[DELETE_CUSTOM_ID]),
            id(&["a"]),
        ]
    );
    let original = state.original_edits[0]
        .components
        .as_deref()
        .unwrap_or_default();
    assert_eq!(ids(original), ["a", DELETE_CUSTOM_ID]);
}
