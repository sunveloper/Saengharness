//! `Out`: every outbound field redacted, V2 messages kept apart from text, closed threads left
//! alone (the no-ephemeral rule is enforced by `cargo xtask check-runtime`).

use crate::fake;

use bot::out::edit_queue::EditQueue;
use bot::out::{ChannelState, Edit, Error, File, Message, View, send_job_result};
use fake::*;
use twilight_model::channel::message::Component;
use twilight_model::channel::message::component::{
    ActionRow, Button, ButtonStyle, Container, TextDisplay,
};
use twilight_model::id::Id;

const REDACTED: &str = "[redacted:env]";

fn leaked(text: &str) -> bool {
    text.contains(SECRET)
}

fn text_display(content: &str) -> Component {
    Component::TextDisplay(TextDisplay {
        id: None,
        content: content.to_owned(),
    })
}

fn button_row() -> Component {
    Component::ActionRow(ActionRow {
        id: None,
        components: vec![Component::Button(Button {
            id: None,
            custom_id: Some("stop".to_owned()),
            disabled: false,
            emoji: None,
            label: Some("Stop".to_owned()),
            style: ButtonStyle::Danger,
            url: None,
            sku_id: None,
        })],
    })
}

#[tokio::test]
async fn send_redacts_content_embeds_v2_text_and_files() {
    let fake = Fake::new();
    let out = out(&fake);
    let plain = Message {
        content: format!("token {SECRET}"),
        embeds: vec![embed(&format!("embed {SECRET}"))],
        files: vec![File {
            name: format!("{SECRET}.txt"),
            bytes: format!("log {SECRET}").into_bytes(),
        }],
        ..Message::default()
    };
    out.send(channel(), &plain).await.expect("send");
    let layout = Message {
        components: vec![Component::Container(Container {
            id: None,
            accent_color: None,
            spoiler: None,
            components: vec![text_display(&format!("card {SECRET}"))],
        })],
        v2: true,
        ..Message::default()
    };
    out.send(channel(), &layout).await.expect("send v2");

    let state = fake.lock();
    let sent = &state.sent[0].1;
    assert_eq!(sent.content, format!("token {REDACTED}"));
    let description = sent.embeds[0].description.as_deref().unwrap_or_default();
    assert!(
        description.contains(REDACTED) && !leaked(description),
        "{description:?}"
    );
    assert!(!leaked(&sent.files[0].name), "{:?}", sent.files[0].name);
    let body = String::from_utf8(sent.files[0].bytes.clone()).expect("UTF-8 body");
    assert_eq!(body, format!("log {REDACTED}"));
    let Component::Container(container) = &state.sent[1].1.components[0] else {
        panic!("container lost: {:?}", state.sent[1].1.components);
    };
    let Component::TextDisplay(display) = &container.components[0] else {
        panic!("text display lost: {:?}", container.components);
    };
    assert_eq!(display.content, format!("card {REDACTED}"));
}

#[tokio::test]
async fn binary_file_is_sent_as_is() {
    let fake = Fake::new();
    let bytes = vec![0xff, 0xfe, 0x00, 0x80];
    let message = Message {
        files: vec![File {
            name: "dump.bin".to_owned(),
            bytes: bytes.clone(),
        }],
        ..Message::default()
    };
    out(&fake).send(channel(), &message).await.expect("send");
    assert_eq!(fake.lock().sent[0].1.files[0].bytes, bytes);
}

#[tokio::test]
async fn edits_are_redacted() {
    let fake = Fake::new();
    let out = out(&fake);
    out.edit(msg(1), &text(&format!("edit {SECRET}")))
        .await
        .expect("edit");
    let original = Edit {
        embeds: Some(vec![embed(&format!("page {SECRET}"))]),
        ..Edit::default()
    };
    out.edit_original(&interaction(None), &original)
        .await
        .expect("edit original");

    let state = fake.lock();
    assert_eq!(state.contents(), [format!("edit {REDACTED}")]);
    let embeds = state.original_edits[0]
        .embeds
        .as_deref()
        .unwrap_or_default();
    let description = embeds[0].description.as_deref().unwrap_or_default();
    assert_eq!(description, format!("page {REDACTED}"));
}

#[tokio::test]
async fn secret_cut_by_the_chunk_boundary_is_still_redacted() {
    let fake = Fake::new();
    let queue = new_queue(&fake);
    let answer = format!("{}{SECRET}{}", "a".repeat(1890), "b".repeat(100));
    let delivery = send_job_result(&queue, channel(), &answer, None, None, None).await;
    assert!(delivery.error.is_none());
    let sent = fake.lock().sent_contents();
    assert!(sent.len() > 1);
    for chunk in &sent {
        assert!(
            !chunk.contains("supersecre") && !chunk.contains("tvalue123"),
            "{chunk:?}"
        );
    }
}

fn summary_card() -> twilight_model::channel::message::Embed {
    bot::jobs::summary::summary_embed(&bot::jobs::summary::Summary {
        job_id: "j1".into(),
        backend: "claude".into(),
        ..Default::default()
    })
}

/// Job summary (docs/jobs.md): the card goes first; neither it nor the chunks ping (the job's
/// lone `Out::ping` does, owner 2026-11-03); an empty body sends the card alone.
#[tokio::test]
async fn the_summary_card_goes_first_and_nothing_pings() {
    let fake = Fake::new();
    let queue = EditQueue::new(out(&fake).with_owner(Some(Id::new(4242))), timing());
    let delivery = send_job_result(
        &queue,
        channel(),
        "answer",
        None,
        None,
        Some(summary_card()),
    )
    .await;
    assert!(delivery.error.is_none());
    assert_eq!(delivery.ids.len(), 2);
    assert_eq!((delivery.sent, delivery.chunks.len()), (1, 1));
    {
        let state = fake.lock();
        let (card, text) = (&state.sent[0].1, &state.sent[1].1);
        assert_eq!(card.embeds[0].title.as_deref(), Some("✅ Job j1"));
        assert_eq!(card.content, "");
        assert_eq!(text.content, "answer");
    }

    let fake = Fake::new();
    let queue = new_queue(&fake);
    let delivery = send_job_result(&queue, channel(), "", None, None, Some(summary_card())).await;
    assert!(delivery.chunks.is_empty() && delivery.unsent().is_empty());
    assert_eq!(fake.lock().sent.len(), 1, "card only");
}

/// A summary send that fails leaves every answer chunk for the outbox.
#[tokio::test]
async fn a_failed_summary_card_queues_the_whole_answer() {
    let fake = Fake::new();
    fake.lock().send_fail_after = Some((0, http(500)));
    let queue = new_queue(&fake);
    let delivery = send_job_result(
        &queue,
        channel(),
        "answer",
        None,
        None,
        Some(summary_card()),
    )
    .await;
    assert!(delivery.error.is_some());
    assert_eq!(delivery.unsent(), ["answer".to_owned()]);
    assert!(fake.lock().sent.is_empty());
}

#[tokio::test]
async fn layout_view_goes_in_its_own_message_after_the_text() {
    let fake = Fake::new();
    let queue = new_queue(&fake);
    let view = View::Layout(vec![text_display("buttons here")]);
    let delivery = send_job_result(&queue, channel(), "answer", None, Some(view), None).await;
    assert!(delivery.error.is_none());
    assert_eq!(delivery.ids.len(), 2);
    let state = fake.lock();
    let (text, layout) = (&state.sent[0].1, &state.sent[1].1);
    assert_eq!(text.content, "answer");
    assert!(text.components.is_empty() && !text.v2);
    assert!(layout.v2 && layout.content.is_empty() && layout.embeds.is_empty());
    assert_eq!(layout.components.len(), 1);
}

#[tokio::test]
async fn classic_view_rides_on_the_first_chunk_only() {
    let fake = Fake::new();
    let queue = new_queue(&fake);
    let view = View::Classic(vec![button_row()]);
    send_job_result(&queue, channel(), &"a".repeat(3000), None, Some(view), None).await;
    let state = fake.lock();
    assert_eq!(state.sent.len(), 2);
    assert_eq!(state.sent[0].1.components.len(), 1);
    assert!(state.sent[1].1.components.is_empty());
}

#[tokio::test]
async fn v2_mixed_with_text_is_refused_before_any_call() {
    let fake = Fake::new();
    let out = out(&fake);
    let message = Message {
        content: "text".to_owned(),
        components: vec![text_display("layout")],
        v2: true,
        ..Message::default()
    };
    assert!(matches!(
        out.send(channel(), &message).await,
        Err(Error::Other(_))
    ));
    let edit = Edit {
        v2: true,
        ..text("text")
    };
    assert!(matches!(
        out.edit(msg(1), &edit).await,
        Err(Error::Other(_))
    ));
    let state = fake.lock();
    assert!(state.sent.is_empty() && state.attempts.is_empty());
}

#[tokio::test]
async fn closed_thread_drops_the_answer_and_keeps_the_card() {
    let fake = Fake::new();
    fake.lock()
        .channels
        .insert(CHANNEL, Ok(ChannelState::Closed));
    let queue = new_queue(&fake);
    let delivery = send_job_result(&queue, channel(), "answer", Some(msg(908)), None, None).await;
    assert!(delivery.dropped);
    assert!(delivery.unsent().is_empty());
    let state = fake.lock();
    assert!(state.sent.is_empty());
    assert!(state.deletes.is_empty());
}

#[tokio::test]
async fn dead_lookup_reads_as_gone() {
    let fake = Fake::new();
    fake.lock().channels.insert(CHANNEL, Err(http(404)));
    assert_eq!(
        out(&fake).channel_state(channel()).await,
        Ok(ChannelState::Gone)
    );
}

/// A new thread gets the owner (`DISCORD_OWNER_ID`) as a member right away; a failed add keeps
/// the thread; no owner = no add.
#[tokio::test]
async fn new_thread_adds_the_owner() {
    let fake = Fake::new();
    let owned = out(&fake).with_owner(Some(Id::new(42)));
    let thread = owned
        .create_thread_from_message(msg(9), "t")
        .await
        .expect("thread");
    assert_eq!(fake.lock().thread_members, vec![(thread.get(), 42)]);

    fake.lock().member_fail = Some(http(403));
    let kept = owned.create_thread_from_message(msg(10), "t").await;
    assert!(kept.is_ok(), "{kept:?}");

    fake.lock().member_fail = None;
    out(&fake)
        .create_thread_from_message(msg(11), "t")
        .await
        .expect("thread");
    let state = fake.lock();
    assert_eq!(state.opened_threads.len(), 3);
    assert_eq!(state.thread_members.len(), 1);
}

/// twilight-validate sums the 6000 embed total in UTF-8 bytes (Discord counts chars), so 4000
/// Thai chars (12000 bytes) were refused live: L2.1 📖 "embed at index 0 is invalid". The cut
/// lands on a char boundary.
#[tokio::test]
async fn thai_embeds_are_cut_to_twilights_byte_budget() {
    let fake = Fake::new();
    let out = out(&fake);
    let thai = format!("a{}", "ก".repeat(4000));
    let message = Message {
        embeds: vec![embed(&thai)],
        ..Message::default()
    };
    out.send(channel(), &message).await.expect("send");
    let edit = Edit {
        embeds: Some(vec![embed(&thai)]),
        ..Edit::default()
    };
    out.edit(msg(1), &edit).await.expect("edit");

    let state = fake.lock();
    let edited = state.edits[0].1.embeds.as_deref().unwrap_or_default();
    for embeds in [state.sent[0].1.embeds.as_slice(), edited] {
        let valid = twilight_validate::message::embeds(embeds).map_err(|error| error.to_string());
        assert_eq!(valid, Ok(()));
        let description = embeds[0].description.as_deref().unwrap_or_default();
        assert_eq!(description, format!("a{}", "ก".repeat(1999)));
    }
}
