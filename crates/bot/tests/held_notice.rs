//! Post-turn notices folded to one line + a 📄 button:
//! the notice is the headline; the button expands the same message in place and turns into
//! "ซ่อน". Clicks go through the real `Router`, the path a gateway click takes.

use crate::fake;

use std::path::Path;
use std::sync::Arc;

use bot::cards::Cards;
use bot::held_notice::{self, Notice, gone_text, hide, show_detail, show_prompt};
use bot::out::MessageRef;
use bot::out::edit_queue::EditQueue;
use bot::router::{Click, Router};
use fake::*;
use tempfile::TempDir;
use tokio::sync::mpsc;
use twilight_model::channel::message::component::Button;
use twilight_model::channel::message::{Component, EmojiReactionType};
use twilight_model::id::Id;

const OWNER: u64 = 42;

struct Rig {
    fake: Arc<Fake>,
    queue: EditQueue,
    cards: Arc<Cards>,
    router: Router,
    _dir: TempDir,
}

fn open(db: &Path) -> Arc<Cards> {
    Arc::new(Cards::new(
        common::store::open(db, &[bot::MIGRATIONS]).expect("open bot.db"),
    ))
}

fn router(queue: &EditQueue, cards: &Arc<Cards>) -> Router {
    let (sender, _turns) = mpsc::unbounded_channel();
    Router::new(
        queue.clone(),
        cards.clone(),
        Some(channel()),
        Some(Id::new(OWNER)),
        sender,
    )
}

fn rig() -> Rig {
    let dir = tempfile::tempdir().expect("temp dir");
    let cards = open(&dir.path().join("bot.db"));
    let fake = Fake::new();
    let queue = new_queue(&fake);
    let router = router(&queue, &cards);
    Rig {
        _dir: dir,
        fake,
        queue,
        cards,
        router,
    }
}

fn buttons(components: &[Component]) -> Vec<Button> {
    components
        .iter()
        .flat_map(|component| match component {
            Component::ActionRow(row) => buttons(&row.components),
            Component::Button(button) => vec![button.clone()],
            _ => Vec::new(),
        })
        .collect()
}

/// The notice button (the ✖ is the other one).
fn notice_button(components: &[Component]) -> Button {
    buttons(components)
        .into_iter()
        .find(|b| {
            b.custom_id
                .as_deref()
                .is_some_and(|id| id.starts_with("saengharness:notice:"))
        })
        .expect("a notice button")
}

fn emoji(button: &Button) -> String {
    match &button.emoji {
        Some(EmojiReactionType::Unicode { name }) => name.clone(),
        _ => String::new(),
    }
}

async fn post(rig: &Rig, notice: &Notice) -> MessageRef {
    let id = held_notice::post(rig.queue.out(), &rig.cards, channel(), notice)
        .await
        .expect("post");
    MessageRef {
        channel: channel(),
        message: id,
    }
}

/// The owner clicking `custom_id` on `message` in the main channel.
fn click(custom_id: &str, message: MessageRef) -> Click {
    Click {
        custom_id: custom_id.to_owned(),
        user: Some(Id::new(OWNER)),
        channel: Some(channel()),
        parent: None,
        interaction: interaction(Some(message)),
        components: Vec::new(),
        v2: false,
        values: Vec::new(),
    }
}

/// Clicks the notice button of `message` and returns the edit it got.
async fn toggle(rig: &Rig, router: &Router, message: MessageRef) -> bot::out::Edit {
    let custom_id = notice_button(&rig.cards_components(message))
        .custom_id
        .unwrap();
    let before = rig.fake.lock().edits.len();
    router.click(click(&custom_id, message)).await;
    let state = rig.fake.lock();
    assert_eq!(state.edits.len(), before + 1, "one in-place edit per click");
    let (id, edit) = state.edits.last().cloned().unwrap();
    assert_eq!(id, message.message.get(), "the clicked message is edited");
    edit
}

impl Rig {
    /// The components the message holds now: its latest edit's, else the sent ones.
    fn cards_components(&self, message: MessageRef) -> Vec<Component> {
        let state = self.fake.lock();
        let edited = state
            .edits
            .iter()
            .rev()
            .find(|(id, edit)| *id == message.message.get() && edit.components.is_some())
            .and_then(|(_, edit)| edit.components.clone());
        edited.unwrap_or_else(|| {
            let index = (message.message.get() - 1001) as usize;
            state.sent[index].1.components.clone()
        })
    }
}

#[tokio::test]
async fn a_notice_posts_only_the_headline_and_a_button() {
    let rig = rig();
    let body = "E   assert 1 == 2\n".repeat(200);
    post(
        &rig,
        &Notice::prompt("⚠️ เทสต์ไม่ผ่าน — ไม่ส่ง backend เอง", &body),
    )
    .await;
    let state = rig.fake.lock();
    assert_eq!(state.sent.len(), 1, "one message, the body stays folded");
    let message = &state.sent[0].1;
    assert_eq!(message.content, "⚠️ เทสต์ไม่ผ่าน — ไม่ส่ง backend เอง");
    let button = notice_button(&message.components);
    assert!(button.label.as_deref().unwrap().contains(show_prompt()));
    assert_eq!(emoji(&button), "📄");
    let id = button.custom_id.unwrap();
    let hex = id.strip_prefix("saengharness:notice:").unwrap();
    assert!(hex.len() == 32 && hex.chars().all(|c| c.is_ascii_hexdigit()));
}

#[tokio::test]
async fn a_click_expands_in_place_then_hides() {
    let rig = rig();
    let body = format!("x```y{}", "z".repeat(5000));
    let message = post(&rig, &Notice::prompt("⚠️ เทสต์ไม่ผ่าน", &body)).await;
    let shown = toggle(&rig, &rig.router, message).await;
    let text = shown.content.clone().unwrap();
    let (head, boxed) = text.split_once("```text\n").unwrap();
    assert!(head == "⚠️ เทสต์ไม่ผ่าน\n" && boxed.contains('x'));
    assert!(
        text.chars().count() <= 2000,
        "{} chars",
        text.chars().count()
    );
    assert!(text.ends_with("\n```") && text.matches("```").count() == 2);
    let button = notice_button(shown.components.as_deref().unwrap());
    assert!(button.label.as_deref().unwrap().ends_with(hide()));
    assert_eq!(emoji(&button), "🔼");
    // The rest of the body goes in more messages, never cut (owner rule).
    let extra: Vec<(u64, String)> = {
        let state = rig.fake.lock();
        state.sent[1..]
            .iter()
            .enumerate()
            .map(|(i, (_, m))| (1002 + i as u64, m.content.clone()))
            .collect()
    };
    assert!(
        !extra.is_empty(),
        "a 5005-char body does not fit one message"
    );
    let zs: usize = std::iter::once(&text)
        .chain(extra.iter().map(|(_, c)| c))
        .map(|c| c.matches('z').count())
        .sum();
    assert_eq!(zs, 5000, "nothing of the body is lost");
    for (_, content) in &extra {
        assert!(content.starts_with("```text\n") && content.ends_with("\n```"));
        assert!(content.chars().count() <= 2000);
    }
    let hidden = toggle(&rig, &rig.router, message).await;
    assert_eq!(hidden.content.as_deref(), Some("⚠️ เทสต์ไม่ผ่าน"));
    let button = notice_button(hidden.components.as_deref().unwrap());
    assert!(button.label.as_deref().unwrap().contains(show_prompt()));
    let deletes = rig.fake.lock().deletes.clone();
    for (id, _) in &extra {
        assert!(
            deletes.contains(id),
            "overflow message {id} left after fold"
        );
    }
}

#[tokio::test]
async fn an_embed_notice_folds_the_description() {
    let rig = rig();
    let notice = Notice::detail(
        "⚠️ backend ไม่ทำตามกฎ 1 ข้อ",
        "❌ **R1** reply not Thai",
        Some(0xE6_7E_22),
    );
    let message = post(&rig, &notice).await;
    {
        let state = rig.fake.lock();
        let sent = &state.sent[0].1;
        assert_eq!(
            sent.embeds[0].title.as_deref(),
            Some("⚠️ backend ไม่ทำตามกฎ 1 ข้อ")
        );
        assert!(
            sent.embeds[0]
                .description
                .as_deref()
                .unwrap_or("")
                .is_empty()
        );
        let label = notice_button(&sent.components).label.unwrap();
        assert!(label.contains(show_detail()));
    }
    let shown = toggle(&rig, &rig.router, message).await;
    let embeds = shown.embeds.unwrap();
    assert!(
        embeds[0]
            .description
            .as_deref()
            .unwrap()
            .contains("❌ **R1**")
    );
    assert_eq!(embeds[0].color, Some(0xE6_7E_22));
    let label = notice_button(shown.components.as_deref().unwrap())
        .label
        .unwrap();
    assert!(!label.contains(show_detail()));
}

#[tokio::test]
async fn a_notice_from_before_a_restart_still_expands() {
    let rig = rig();
    let message = post(
        &rig,
        &Notice::prompt("⚠️ a notice from before a restart", "TODO in a.py:3"),
    )
    .await;
    // A restart: a fresh store on the same file and a fresh router.
    let db = rig._dir.path().join("bot.db");
    let fresh = router(&rig.queue, &open(&db));
    let shown = toggle(&rig, &fresh, message).await;
    assert!(shown.content.unwrap().contains("TODO in a.py:3"));
}

#[tokio::test]
async fn an_old_notice_answers_gone_and_is_pruned() {
    let rig = rig();
    let message = post(&rig, &Notice::prompt("h", "body")).await;
    let db = rig._dir.path().join("bot.db");
    let conn = common::store::open(&db, &[bot::MIGRATIONS]).unwrap();
    conn.execute("UPDATE cards SET expires_at = 1.0", [])
        .unwrap();
    let custom_id = notice_button(&rig.cards_components(message))
        .custom_id
        .unwrap();
    rig.router.click(click(&custom_id, message)).await;
    {
        let state = rig.fake.lock();
        assert!(state.edits.is_empty(), "nothing to expand");
        assert_eq!(state.defers, 1, "the click is acked");
        assert_eq!(state.sent.last().unwrap().1.content, gone_text());
    }
    post(&rig, &Notice::prompt("h2", "body2")).await;
    let left: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM cards WHERE kind = 'notice'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(left, 1, "the 14-day-old notice is pruned on the next post");
}

#[tokio::test]
async fn ids_cannot_escape_the_store() {
    let rig = rig();
    let message = post(&rig, &Notice::prompt("h", "body")).await;
    rig.router
        .click(click("saengharness:notice:../../config", message))
        .await;
    let state = rig.fake.lock();
    assert!(state.edits.is_empty());
    assert_eq!(state.sent.last().unwrap().1.content, gone_text());
}
