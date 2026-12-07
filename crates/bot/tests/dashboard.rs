//! The main-channel dashboard: one panel per host, posted once and edited in place, its id kept
//! in SQLite; its buttons come through the router (M2
//! parts).

use crate::fake;
use crate::models_fake;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bot::cards::Cards;
use bot::dashboard::{Dashboard, KIND, Panel};
use bot::model_resolve::ModelStore;
use bot::out::edit_queue::EditQueue;
use bot::out::{
    ChannelState, DELETE_CUSTOM_ID, Discord, Edit, Error, Fut, Interaction, Message, MessageRef,
    Modal, Out, ThreadInfo,
};
use bot::router::{Click, Router};
use fake::*;
use tempfile::TempDir;
use tokio::sync::mpsc;
use tokio::time::sleep;
use twilight_model::channel::message::{Component, EmojiReactionType};
use twilight_model::id::Id;
use twilight_model::id::marker::{ChannelMarker, MessageMarker};

const OWNER: u64 = 42;
const HOST: &str = "HOST-1";
const ASK: &str = "🔁 **Restart บอท?** งาน backend ที่กำลังรันอยู่ทุกตัวจะถูก kill ทันที";

/// The fake behind a slower wire: sends land after `send_delay`; lookups answer `lookup` when
/// set.
struct Wire {
    fake: Arc<Fake>,
    send_delay: Duration,
    lookup: Option<Error>,
}

impl Discord for Wire {
    fn send<'a>(
        &'a self,
        channel: Id<ChannelMarker>,
        message: &'a Message,
    ) -> Fut<'a, Id<MessageMarker>> {
        Box::pin(async move {
            if !self.send_delay.is_zero() {
                sleep(self.send_delay).await;
            }
            self.fake.send(channel, message).await
        })
    }

    fn edit<'a>(&'a self, target: MessageRef, edit: &'a Edit) -> Fut<'a, ()> {
        self.fake.edit(target, edit)
    }

    fn delete(&self, target: MessageRef) -> Fut<'_, ()> {
        self.fake.delete(target)
    }

    fn channel_state(&self, channel: Id<ChannelMarker>) -> Fut<'_, ChannelState> {
        self.fake.channel_state(channel)
    }

    fn defer_update<'a>(&'a self, interaction: &'a Interaction) -> Fut<'a, ()> {
        self.fake.defer_update(interaction)
    }

    fn edit_original<'a>(&'a self, interaction: &'a Interaction, edit: &'a Edit) -> Fut<'a, ()> {
        self.fake.edit_original(interaction, edit)
    }

    fn modal<'a>(&'a self, interaction: &'a Interaction, modal: &'a Modal) -> Fut<'a, ()> {
        self.fake.modal(interaction, modal)
    }

    fn message_ids(
        &self,
        channel: Id<ChannelMarker>,
        before: Option<Id<MessageMarker>>,
        limit: u16,
    ) -> Fut<'_, Vec<Id<MessageMarker>>> {
        self.fake.message_ids(channel, before, limit)
    }

    fn delete_messages<'a>(
        &'a self,
        channel: Id<ChannelMarker>,
        messages: &'a [Id<MessageMarker>],
    ) -> Fut<'a, ()> {
        self.fake.delete_messages(channel, messages)
    }

    fn threads(&self, channel: Id<ChannelMarker>) -> Fut<'_, Vec<ThreadInfo>> {
        self.fake.threads(channel)
    }

    fn delete_channel(&self, channel: Id<ChannelMarker>) -> Fut<'_, ()> {
        self.fake.delete_channel(channel)
    }

    fn create_thread_from_message<'a>(
        &'a self,
        target: MessageRef,
        name: &'a str,
    ) -> Fut<'a, Id<ChannelMarker>> {
        self.fake.create_thread_from_message(target, name)
    }

    fn thread_parent(&self, channel: Id<ChannelMarker>) -> Fut<'_, Option<Id<ChannelMarker>>> {
        self.fake.thread_parent(channel)
    }

    fn update_channel_name<'a>(&'a self, channel: Id<ChannelMarker>, name: &'a str) -> Fut<'a, ()> {
        self.fake.update_channel_name(channel, name)
    }

    fn channel_message(&self, target: MessageRef) -> Fut<'_, ()> {
        match self.lookup.clone() {
            Some(error) => Box::pin(async move { Err(error) }),
            None => self.fake.channel_message(target),
        }
    }
}

struct Rig {
    fake: Arc<Fake>,
    queue: EditQueue,
    dashboard: Arc<Dashboard>,
    backend: Arc<Mutex<String>>,
    restarts: Arc<AtomicUsize>,
    dir: TempDir,
}

impl Rig {
    /// The same host after a restart: a new dashboard over the same database.
    fn restarted(&self) -> Dashboard {
        Dashboard::new(
            self.queue.clone(),
            open(&self.dir),
            channel(),
            panel(&self.backend, &self.restarts, &self.fake, "usage"),
        )
    }

    /// The router of this bot's main channel, owner [`OWNER`], answering dashboard clicks.
    fn router(&self) -> Router {
        let (turns, _dispatcher) = mpsc::unbounded_channel();
        Router::new(
            self.queue.clone(),
            Arc::new(Cards::new(open(&self.dir))),
            Some(channel()),
            Some(Id::new(OWNER)),
            turns,
        )
        .with_dashboard(self.dashboard.clone())
    }
}

fn open(dir: &TempDir) -> rusqlite::Connection {
    common::store::open(&dir.path().join("bot.db"), &[bot::MIGRATIONS]).expect("open bot.db")
}

/// The panel under test; a restart counts in `restarts` and lands in the fake's call `order`.
fn panel(
    backend: &Arc<Mutex<String>>,
    restarts: &Arc<AtomicUsize>,
    fake: &Arc<Fake>,
    help: &str,
) -> Panel {
    let stored = backend.clone();
    let backend = backend.clone();
    let restarts = restarts.clone();
    let fake = fake.clone();
    Panel {
        host: HOST.to_owned(),
        help: help.to_owned(),
        backend: Box::new(move || backend.lock().expect("backend").clone()),
        set_backend: Box::new(move |key| {
            *stored.lock().expect("backend") = key.to_owned();
            true
        }),
        restart: Box::new(move || {
            restarts.fetch_add(1, Ordering::SeqCst);
            fake.lock().order.push("restart");
        }),
        models: None,
    }
}

fn rig_with(send_delay: Duration, lookup: Option<Error>, help: &str) -> Rig {
    // No sysprompt select row unless a test sets its own list after building the rig.
    bot::system_prompts::set_embedded_for_thread(Some(&[]));
    let dir = tempfile::tempdir().expect("temp dir");
    let fake = Fake::new();
    let wire = Arc::new(Wire {
        fake: fake.clone(),
        send_delay,
        lookup,
    });
    let queue = EditQueue::new(Out::new(wire, redactor()), timing());
    let backend = Arc::new(Mutex::new("claude".to_owned()));
    let restarts = Arc::new(AtomicUsize::new(0));
    let dashboard = Arc::new(Dashboard::new(
        queue.clone(),
        open(&dir),
        channel(),
        panel(&backend, &restarts, &fake, help),
    ));
    Rig {
        dir,
        fake,
        queue,
        dashboard,
        backend,
        restarts,
    }
}

fn rig() -> Rig {
    rig_with(Duration::ZERO, None, "usage")
}

async fn settle(queue: &EditQueue) {
    assert!(queue.drain(Some(Duration::from_millis(300))).await);
    sleep(Duration::from_millis(300)).await;
}

fn id(action: &str) -> String {
    format!("saengharness:{KIND}:{action}")
}

/// `user` clicking `custom_id` on `message` in the main channel.
fn click(custom_id: &str, message: u64, user: u64) -> Click {
    Click {
        custom_id: custom_id.to_owned(),
        user: Some(Id::new(user)),
        channel: Some(channel()),
        parent: None,
        interaction: interaction(Some(msg(message))),
        components: Vec::new(),
        v2: false,
        values: Vec::new(),
    }
}

fn buttons(components: &[Component]) -> Vec<(String, bool)> {
    components
        .iter()
        .flat_map(|component| match component {
            Component::ActionRow(row) => row.components.clone(),
            _ => Vec::new(),
        })
        .filter_map(|component| match component {
            Component::Button(button) => Some((button.custom_id?, button.disabled)),
            _ => None,
        })
        .collect()
}

fn description(message: &Message) -> String {
    message.embeds[0].description.clone().unwrap_or_default()
}

/// The control panel (first post) and the backend message (second).
const MAIN: u64 = 1001;
const BACKEND: u64 = 1002;

/// The latest edit of `message`.
fn edit_of(edits: &[(u64, Edit)], message: u64) -> &Edit {
    &edits
        .iter()
        .rev()
        .find(|(id, _)| *id == message)
        .unwrap_or_else(|| panic!("no edit of {message}"))
        .1
}

/// The edited message ids, in order.
fn edited(edits: &[(u64, Edit)]) -> Vec<u64> {
    edits.iter().map(|(id, _)| *id).collect()
}

#[tokio::test(start_paused = true)]
async fn first_update_posts_then_edits_in_place() {
    // The dashboard half of the delete button.
    let rig = rig();
    rig.dashboard.update().await;
    assert_eq!(rig.dashboard.message(), Some(Id::new(1001)));
    rig.dashboard.update().await;
    settle(&rig.queue).await;
    let state = rig.fake.lock();
    assert_eq!(state.sent.len(), 2);
    for (channel, sent) in &state.sent {
        assert_eq!(*channel, CHANNEL);
        let ids: Vec<String> = buttons(&sent.components)
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        assert!(!ids.contains(&DELETE_CUSTOM_ID.to_owned()), "{ids:?}");
    }
    assert_eq!(edited(&state.edits), [MAIN, BACKEND]);
    let edit = edit_of(&state.edits, MAIN);
    assert_eq!(edit.embeds.as_ref().map(Vec::len), Some(1));
    assert_eq!(
        edit.components
            .as_ref()
            .map(|components| buttons(components).len()),
        Some(4)
    );
}

#[tokio::test(start_paused = true)]
async fn refresh_collapses_into_one_latest_edit() {
    let rig = rig();
    rig.dashboard.update().await;
    *rig.backend.lock().expect("backend") = "agy".to_owned();
    rig.dashboard.update().await;
    *rig.backend.lock().expect("backend") = "anvil".to_owned();
    rig.dashboard.update().await;
    assert!(rig.queue.is_pending(Id::new(BACKEND)));
    settle(&rig.queue).await;
    let state = rig.fake.lock();
    assert_eq!(edited(&state.edits), [MAIN, BACKEND]);
    let embeds = edit_of(&state.edits, BACKEND)
        .embeds
        .clone()
        .unwrap_or_default();
    let status = embeds[0].description.clone().unwrap_or_default();
    assert!(status.starts_with("### ⚒️ สถานะปัจจุบัน: `Anvil`"), "{status}");
}

#[tokio::test(start_paused = true)]
async fn concurrent_first_posts_send_one_dashboard() {
    let rig = rig_with(Duration::from_millis(10), None, "usage");
    tokio::join!(rig.dashboard.update(), rig.dashboard.update());
    settle(&rig.queue).await;
    assert_eq!(rig.fake.lock().sent.len(), 2);
}

#[tokio::test(start_paused = true)]
async fn deleted_dashboard_is_posted_again() {
    let rig = rig();
    rig.dashboard.update().await;
    rig.fake.lock().missing.insert(MAIN);
    rig.dashboard.update().await;
    settle(&rig.queue).await;
    assert_eq!(rig.dashboard.message(), Some(Id::new(1003)));
    let state = rig.fake.lock();
    assert_eq!(state.sent.len(), 4);
    assert!(state.edits.is_empty());
}

#[tokio::test(start_paused = true)]
async fn transient_lookup_error_edits_without_resend() {
    let rig = rig_with(Duration::ZERO, Some(transport("reset")), "usage");
    rig.dashboard.update().await;
    rig.dashboard.update().await;
    settle(&rig.queue).await;
    let state = rig.fake.lock();
    assert_eq!(state.sent.len(), 2);
    assert_eq!(edited(&state.edits), [MAIN, BACKEND]);
}

#[tokio::test(start_paused = true)]
async fn restart_reuses_stored_dashboard() {
    let rig = rig();
    rig.dashboard.update().await;
    let again = rig.restarted();
    assert_eq!(again.message(), Some(Id::new(1001)));
    assert_eq!(again.backend_message(), Some(Id::new(BACKEND)));
    again.update().await;
    settle(&rig.queue).await;
    let state = rig.fake.lock();
    assert_eq!(state.sent.len(), 2);
    assert_eq!(edited(&state.edits), [MAIN, BACKEND]);
}

#[tokio::test(start_paused = true)]
async fn failed_post_stores_nothing() {
    let rig = rig();
    rig.fake.lock().send_fail_after = Some((0, http(500)));
    rig.dashboard.update().await;
    assert_eq!(rig.dashboard.message(), None);
    rig.fake.lock().send_fail_after = None;
    rig.dashboard.update().await;
    assert_eq!(rig.dashboard.message(), Some(Id::new(1001)));
}

#[tokio::test(start_paused = true)]
async fn embed_names_host_and_backend() {
    let rig = rig();
    *rig.backend.lock().expect("backend") = "claude".to_owned();
    rig.dashboard.update().await;
    let state = rig.fake.lock();
    let embed = &state.sent[0].1.embeds[0];
    assert_eq!(
        embed.title.as_deref(),
        Some("🎮 Saengharness Control Panel — HOST-1")
    );
    assert_eq!(embed.color, Some(0x58_65_F2));
    assert_eq!(
        description(&state.sent[0].1),
        "💬 **เริ่มต้นใช้งาน:** พิมพ์ข้อความหรือ path โฟลเดอร์ในช่องนี้เพื่อเปิดเธรดใหม่"
    );
    assert_eq!(
        description(&state.sent[1].1),
        "### 🧠 สถานะปัจจุบัน: `Claude`\nเธรดใหม่ที่เปิดในช่องนี้จะใช้ **Claude** อัตโนมัติ"
    );
    assert_eq!(embed.fields.len(), 1);
    assert_eq!(embed.fields[0].name, "⚡ เมนูลัด");
    assert_eq!(
        embed.footer.as_ref().map(|footer| footer.text.as_str()),
        Some("Saengharness • คำสั่งแบบพิมพ์ยังคงใช้งานได้ตามปกติ (เช่น !claude, !ls, !help, !skill)")
    );
}

#[tokio::test(start_paused = true)]
async fn unknown_backend_shows_its_key() {
    let rig = rig();
    *rig.backend.lock().expect("backend") = "mystery".to_owned();
    rig.dashboard.update().await;
    let status = description(&rig.fake.lock().sent[1].1);
    assert!(
        status.starts_with("### 🤖 สถานะปัจจุบัน: `mystery`"),
        "{status}"
    );
}

#[tokio::test(start_paused = true)]
async fn rows_hold_at_most_five_components() {
    // The row-limit half (Kanban is M3)
    let rig = rig();
    rig.dashboard.update().await;
    let state = rig.fake.lock();
    for component in state.sent.iter().flat_map(|(_, sent)| &sent.components) {
        let Component::ActionRow(row) = component else {
            panic!("top-level {component:?} is no action row");
        };
        assert!(row.components.len() <= 5, "{row:?}");
    }
    let ids: Vec<String> = buttons(&state.sent[0].1.components)
        .into_iter()
        .map(|(id, _)| id)
        .collect();
    assert_eq!(ids, [id("help"), id("refresh"), id("restart"), id("lang")]);
}

#[tokio::test(start_paused = true)]
async fn help_click_posts_the_whole_usage_split_into_closable_popups() {
    // Owner 2026-10-21: past a limit the help is split, never cut. 100 lines of 99 chars:
    // ASCII hits the 4096-char description cap (40 lines a popup), Thai twilight's 6000-byte
    // embed total (19 lines a popup).
    for (unit, popups) in [("a", 3), ("ก", 6)] {
        let help = vec![unit.repeat(99); 100].join("\n");
        let rig = rig_with(Duration::ZERO, None, &help);
        rig.router().click(click(&id("help"), 500, OWNER)).await;
        let state = rig.fake.lock();
        assert_eq!(state.defers, 1);
        let shown: Vec<String> = state
            .sent
            .iter()
            .map(|(_, popup)| description(popup))
            .collect();
        assert_eq!(shown.join("\n").chars().count(), help.chars().count());
        assert_eq!(shown.join("\n"), help);
        assert_eq!(state.sent.len(), popups);
        for (_, popup) in &state.sent {
            assert_eq!(
                popup.embeds[0].title.as_deref(),
                Some("📖 วิธีใช้งาน Saengharness")
            );
            assert!(twilight_validate::message::embeds(&popup.embeds).is_ok());
            assert!(
                buttons(&popup.components)
                    .iter()
                    .any(|(id, _)| id == DELETE_CUSTOM_ID)
            );
        }
    }
}

/// 🔄 (owner 2026-11-20: clear the main channel, then post the dashboard anew — like a restart,
/// without one): the stored ids go first, so nothing is edited in a message the purge deleted.
#[tokio::test(start_paused = true)]
async fn refresh_click_clears_the_channel_and_posts_the_dashboard_again() {
    let rig = rig();
    rig.dashboard.update().await;
    settle(&rig.queue).await;
    let (panel, backend) = (
        rig.dashboard.message().expect("panel"),
        rig.dashboard.backend_message().expect("backend"),
    );
    rig.fake
        .lock()
        .history
        .insert(channel().get(), vec![900, backend.get(), 899, panel.get()]);
    rig.router().click(click(&id("refresh"), 1001, OWNER)).await;
    settle(&rig.queue).await;
    let state = rig.fake.lock();
    let mut purged = state.deletes.clone();
    purged.extend(state.bulk_deletes.iter().flatten().copied());
    for gone in [panel.get(), backend.get(), 900, 899] {
        assert!(purged.contains(&gone), "{gone} not deleted: {purged:?}");
    }
    assert_eq!(
        state.sent.len(),
        4,
        "two before the purge, two fresh after it; edits {:?}",
        edited(&state.edits)
    );
    assert_eq!(state.defers, 1);
    drop(state);
    assert_ne!(rig.dashboard.message(), Some(panel), "a new panel message");
    assert_ne!(
        rig.dashboard.backend_message(),
        Some(backend),
        "a new backend message"
    );
}

/// The 🌐 button's label and whether the embed's shortcut field names it, from one render.
fn lang_parts(
    components: &[Component],
    embed: &twilight_model::channel::message::Embed,
) -> (String, bool) {
    let label = components
        .iter()
        .flat_map(|component| match component {
            Component::ActionRow(row) => row.components.clone(),
            _ => Vec::new(),
        })
        .find_map(|component| match component {
            Component::Button(b) if b.custom_id.as_deref() == Some(id("lang").as_str()) => b.label,
            _ => None,
        })
        .expect("lang button");
    let shortcut = embed
        .fields
        .iter()
        .any(|f| f.value.contains(&format!("🌐 {label}")));
    (label, shortcut)
}

#[tokio::test(start_paused = true)]
async fn lang_click_switches_later_renders_and_persists() {
    // Thread-local pin: the click runs on this current-thread runtime, so toggle flips the pin.
    let _th = bot::i18n::scoped(bot::i18n::Lang::Th);
    let rig = rig();
    rig.dashboard.update().await;
    settle(&rig.queue).await;
    {
        let state = rig.fake.lock();
        let sent = &state.sent[0].1;
        assert_eq!(
            lang_parts(&sent.components, &sent.embeds[0]),
            ("English".to_owned(), true)
        );
    }
    rig.router().click(click(&id("lang"), 1001, OWNER)).await;
    settle(&rig.queue).await;
    assert_eq!(bot::i18n::lang(), bot::i18n::Lang::En);
    {
        let state = rig.fake.lock();
        assert_eq!(state.defers, 1);
        let edit = edit_of(&state.edits, MAIN);
        let embed = &edit.embeds.as_ref().expect("embeds")[0];
        let components = edit.components.as_ref().expect("components");
        // Button and embed shortcut agree on the new pick.
        assert_eq!(lang_parts(components, embed), ("ภาษาไทย".to_owned(), true));
        assert!(
            embed.fields.iter().any(|f| f.name == "⚡ Shortcuts"),
            "{embed:?}"
        );
    }
    // Stored pick wins over config on the next boot.
    assert_eq!(
        bot::i18n::load(&open(&rig.dir), "th").expect("load"),
        bot::i18n::Lang::En
    );
}

/// The 🧰 button's label and the "🧰" field value, from one render.
fn craft_parts(
    components: &[Component],
    embed: &twilight_model::channel::message::Embed,
) -> (Option<String>, Option<String>) {
    let label = components
        .iter()
        .flat_map(|component| match component {
            Component::ActionRow(row) => row.components.clone(),
            _ => Vec::new(),
        })
        .find_map(|component| match component {
            Component::Button(b) if b.custom_id.as_deref() == Some(id("craft").as_str()) => b.label,
            _ => None,
        });
    let field = embed
        .fields
        .iter()
        .find(|f| f.name.contains('🧰'))
        .map(|f| f.value.clone());
    (label, field)
}

/// Stored pick (🧰 click) and config (`rea`) differ: the button and the field both read the
/// resolver, and a REA-only config falls back so both renderers still agree.
#[tokio::test(start_paused = true)]
async fn craft_click_flips_the_provider_and_both_renderers_agree() {
    use bot::craft::{Config, Craft, Provider};
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let rig = rig();
    let server = |c: &str| Craft {
        command: c.into(),
        args: vec!["mcp".into()],
    };
    let config = Config {
        craft: Some(server("craft-anything-cli")),
        rea: Some(server("rea")),
        provider: "rea".into(),
    };
    rig.dashboard.set_craft(config.clone());
    rig.dashboard.update().await;
    settle(&rig.queue).await;
    {
        let state = rig.fake.lock();
        let sent = &state.sent[0].1;
        assert_eq!(
            craft_parts(&sent.components, &sent.embeds[0]),
            (Some("Craft Anything".into()), Some("REA".into()))
        );
    }
    rig.router().click(click(&id("craft"), MAIN, OWNER)).await;
    settle(&rig.queue).await;
    {
        let state = rig.fake.lock();
        let edit = edit_of(&state.edits, MAIN);
        assert_eq!(
            craft_parts(
                edit.components.as_ref().expect("components"),
                &edit.embeds.as_ref().expect("embeds")[0]
            ),
            (Some("REA".into()), Some("Craft Anything".into()))
        );
    }
    // What a turn starts reads the same stored pick.
    let conn = open(&rig.dir);
    assert_eq!(
        bot::craft::resolve(&conn, &config).map(|r| r.0),
        Some(Provider::Craft)
    );
    // Stored `craft` but no craft command: both renderers show the REA fallback.
    let rea_only = Config {
        craft: None,
        ..config
    };
    assert_eq!(
        bot::craft::resolve(&conn, &rea_only).map(|r| r.0),
        Some(Provider::Rea)
    );
    assert_eq!(
        bot::dashboard::craft_parts(Some(Provider::Rea)),
        ("Craft Anything".to_owned(), "REA".to_owned())
    );
}

#[tokio::test(start_paused = true)]
async fn the_dashboard_has_no_craft_button_when_neither_command_is_set() {
    let rig = rig();
    rig.dashboard.update().await;
    settle(&rig.queue).await;
    let state = rig.fake.lock();
    let sent = &state.sent[0].1;
    assert_eq!(craft_parts(&sent.components, &sent.embeds[0]), (None, None));
}

#[tokio::test(start_paused = true)]
async fn restart_asks_then_confirm_restarts() {
    let rig = rig();
    let router = rig.router();
    router.click(click(&id("restart"), 500, OWNER)).await;
    assert_eq!(rig.restarts.load(Ordering::SeqCst), 0);
    let confirm = {
        let state = rig.fake.lock();
        assert_eq!(state.sent.len(), 1);
        assert_eq!(state.sent[0].1.content, ASK);
        let ids = buttons(&state.sent[0].1.components);
        assert!(ids.iter().any(|(id, _)| id == DELETE_CUSTOM_ID), "{ids:?}");
        ids.into_iter()
            .map(|(id, _)| id)
            .find(|id| id.starts_with(&self::id("restart_confirm:")))
            .expect("confirm button")
    };
    router.click(click(&confirm, 1001, OWNER)).await;
    settle(&rig.queue).await;
    assert_eq!(rig.restarts.load(Ordering::SeqCst), 1);
    let state = rig.fake.lock();
    assert_eq!(state.defers, 2);
    let (message, edit) = state.edits.last().expect("confirm edit");
    assert_eq!(*message, 1001);
    assert_eq!(edit.content.as_deref(), Some("🔁 กำลัง restart บอท…"));
    assert_eq!(edit.components, Some(Vec::new()));
    // Answered before the process exits, then restarted once.
    assert_eq!(state.order, ["send", "edit", "restart"]);
}

#[tokio::test(start_paused = true)]
async fn expired_confirm_disables_without_restart() {
    let rig = rig();
    let router = rig.router();
    router.click(click(&id("restart"), 500, OWNER)).await;
    let components = rig.fake.lock().sent[0].1.components.clone();
    let mut late = click(&id("restart_confirm:0"), 1001, OWNER);
    late.components = components;
    router.click(late).await;
    settle(&rig.queue).await;
    assert_eq!(rig.restarts.load(Ordering::SeqCst), 0);
    let state = rig.fake.lock();
    let (_, edit) = state.edits.last().expect("disable edit");
    let ids = buttons(edit.components.as_deref().unwrap_or_default());
    assert!(
        ids.iter()
            .any(|(id, disabled)| id.starts_with(&self::id("restart_confirm:")) && *disabled),
        "{ids:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn non_owner_dashboard_click_is_only_acked() {
    // Without its ⛔ reply
    let rig = rig();
    rig.router()
        .click(click(&id("restart"), 500, OWNER + 1))
        .await;
    let state = rig.fake.lock();
    assert_eq!(state.defers, 1);
    assert!(state.sent.is_empty());
    assert_eq!(rig.restarts.load(Ordering::SeqCst), 0);
}

#[tokio::test(start_paused = true)]
async fn unknown_dashboard_action_is_acked() {
    let rig = rig();
    rig.router().click(click(&id("nope"), 500, OWNER)).await;
    let state = rig.fake.lock();
    assert_eq!(state.defers, 1);
    assert!(state.sent.is_empty());
}

#[tokio::test(start_paused = true)]
async fn router_without_dashboard_acks_dashboard_clicks() {
    let rig = rig();
    let (turns, _dispatcher) = mpsc::unbounded_channel();
    let router = Router::new(
        rig.queue.clone(),
        Arc::new(Cards::new(open(&rig.dir))),
        Some(channel()),
        Some(Id::new(OWNER)),
        turns,
    );
    router.click(click(&id("help"), 500, OWNER)).await;
    let state = rig.fake.lock();
    assert_eq!(state.defers, 1);
    assert!(state.sent.is_empty());
}

// ── model selects ───────────────────────────────────────────────────────

/// A dashboard on `backend` over `env`'s model resolver.
fn rig_on(backend: &str, mut env: models_fake::Env) -> (Rig, models_fake::Env) {
    let rig = rig();
    *rig.backend.lock().expect("backend") = backend.to_owned();
    let models = std::mem::replace(&mut env.models, models_fake::blank().models);
    let dashboard = Arc::new(Dashboard::new(
        rig.queue.clone(),
        open(&rig.dir),
        channel(),
        Panel {
            models: Some(Arc::new(models)),
            ..panel(&rig.backend, &rig.restarts, &rig.fake, "usage")
        },
    ));
    (Rig { dashboard, ..rig }, env)
}

/// The `default` option values of every select, top to bottom.
fn select_defaults(components: &[Component]) -> Vec<String> {
    select_options(components)
        .into_iter()
        .filter(|(_, default)| *default)
        .map(|(value, _)| value)
        .collect()
}

fn select_options(components: &[Component]) -> Vec<(String, bool)> {
    components
        .iter()
        .flat_map(|component| match component {
            Component::ActionRow(row) => row.components.clone(),
            _ => Vec::new(),
        })
        .filter_map(|component| match component {
            Component::SelectMenu(menu) => Some(menu.options.unwrap_or_default()),
            _ => None,
        })
        .flatten()
        .map(|option| (option.value, option.default))
        .collect()
}

/// O.M7b: the backend message's "🎼 Mode" line is `orchestrator::dashboard_line` (the job card and
/// `--agent` read the same resolver: `backends::the_agent_flag_the_job_card_and_the_dashboard_line_
/// agree_on_the_resolved_mode`); a claude backend has no line, an unwired dashboard none either.
#[tokio::test(start_paused = true)]
async fn the_backend_message_shows_the_resolved_mode_line_on_anvil_only() {
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let rig = rig();
    rig.dashboard.set_orchestrator(true);
    *rig.backend.lock().expect("backend") = "anvil".to_owned();
    rig.dashboard.update().await;
    settle(&rig.queue).await;
    let shown = description(&rig.fake.lock().sent[1].1);
    assert!(
        shown.ends_with(&format!(
            "\n{}",
            bot::orchestrator::dashboard_line(true, "anvil", true).unwrap()
        )),
        "{shown}"
    );
    assert!(
        shown.ends_with("\n🎼 New thread mode: **Orchestrator**"),
        "{shown}"
    );
    *rig.backend.lock().expect("backend") = "claude".to_owned();
    rig.dashboard.update().await;
    settle(&rig.queue).await;
    {
        let state = rig.fake.lock();
        let claude = edit_of(&state.edits, BACKEND)
            .embeds
            .clone()
            .unwrap_or_default()[0]
            .description
            .clone()
            .unwrap_or_default();
        assert!(!claude.contains("🎼"), "{claude}");
    }

    let unwired = rig_with(Duration::ZERO, None, "usage");
    *unwired.backend.lock().expect("backend") = "anvil".to_owned();
    unwired.dashboard.update().await;
    settle(&unwired.queue).await;
    assert!(!description(&unwired.fake.lock().sent[1].1).contains("🎼"));
}

/// M10.4e: no profile file = no harness model line and no model select (no per-backend store).
#[tokio::test(start_paused = true)]
async fn harness_without_a_profile_file_shows_only_the_backend_select() {
    let (rig, _env) = rig_on("anvil", models_fake::blank());
    rig.dashboard.update().await;
    let state = rig.fake.lock();
    assert_eq!(select_defaults(&state.sent[1].1.components), ["anvil"]);
    assert!(!description(&state.sent[1].1).contains("🧮"));
}

// ── backend / claude / agy selects (owner, 2026-10-24, gate B) ─────────

/// Discord answers 50035 for an enclosed alphanumeric (U+1F100..=U+1F1E5, e.g. the old grok
/// U+1F167) as a select-option emoji; regional indicators (U+1F1E6..) are fine.
#[tokio::test(start_paused = true)]
async fn no_select_option_emoji_is_an_enclosed_alphanumeric() {
    let rig = rig();
    rig.dashboard.update().await;
    let state = rig.fake.lock();
    let mut seen = 0;
    for component in &state.sent[1].1.components {
        let Component::ActionRow(row) = component else {
            continue;
        };
        for inner in &row.components {
            let Component::SelectMenu(menu) = inner else {
                continue;
            };
            for option in menu.options.clone().unwrap_or_default() {
                let Some(EmojiReactionType::Unicode { name }) = option.emoji else {
                    continue;
                };
                seen += 1;
                assert!(
                    !name
                        .chars()
                        .any(|c| ('\u{1F100}'..='\u{1F1E5}').contains(&c)),
                    "option {} emoji {name:?}",
                    option.value
                );
            }
        }
    }
    assert!(seen >= 5, "backend select options seen: {seen}");
}

#[tokio::test(start_paused = true)]
async fn claude_embed_and_selects_agree_on_the_plan_resolved_model() {
    let env = models_fake::blank();
    env.models
        .claude
        .set_claude_model("fable", None)
        .expect("fable on max");
    env.accounts
        .plans
        .lock()
        .unwrap()
        .insert(bot::claude::profile::account_key(&env.d1), "pro".to_owned());
    assert_eq!(env.models.claude.stored_model(None), "fable", "stored");
    let (rig, _env) = rig_on("claude", env);
    rig.dashboard.update().await;
    let state = rig.fake.lock();
    let status = description(&state.sent[1].1);
    assert!(
        status.contains("🧮 Model: **Opus 5.5 · medium**"),
        "{status}"
    );
    assert_eq!(
        select_defaults(&state.sent[1].1.components),
        ["claude", "opus", "medium"]
    );
}

#[tokio::test(start_paused = true)]
async fn agy_embed_and_selects_agree_on_the_env_default() {
    // Gemini (`agy`, back over ACP 2026-12-05): the backend select offers and defaults to it,
    // and the model/effort selects show the same pick as the status line.
    let (rig, env) = rig_on("agy", models_fake::env("gemini-3.8-flash"));
    assert_eq!(env.agy.model(), None, "nothing stored");
    rig.dashboard.update().await;
    let state = rig.fake.lock();
    let status = description(&state.sent[1].1);
    assert!(
        status.contains("🧮 Model: **gemini-3.8-flash · medium**"),
        "{status}"
    );
    assert_eq!(
        select_defaults(&state.sent[1].1.components),
        ["agy", "gemini-3.8-flash", "medium"]
    );
    assert!(options_of(&state.sent[1].1.components, "backend").contains(&"agy".to_owned()));
}

#[tokio::test(start_paused = true)]
async fn backend_and_effort_selects_write_their_stores_and_repaint() {
    let env = models_fake::env("gemini-3.8-flash");
    env.models
        .claude
        .set_claude_model("sonnet", None)
        .expect("sonnet");
    let (rig, _env) = rig_on("agy", env);
    rig.dashboard.update().await;
    let mut backend = click(&id("backend"), 1002, OWNER);
    backend.values = vec!["claude".to_owned()];
    rig.router().click(backend).await;
    settle(&rig.queue).await;
    assert_eq!(*rig.backend.lock().unwrap(), "claude");
    let mut effort = click(&id("effort"), 1002, OWNER);
    effort.values = vec!["high".to_owned()];
    rig.router().click(effort).await;
    settle(&rig.queue).await;
    let state = rig.fake.lock();
    let edit = edit_of(&state.edits, BACKEND);
    let status = edit.embeds.as_ref().expect("embeds")[0]
        .description
        .clone()
        .unwrap_or_default();
    assert!(status.contains("· high**"), "{status}");
    assert_eq!(
        select_defaults(edit.components.as_ref().expect("components")),
        ["claude", "sonnet", "high"]
    );
}

#[tokio::test(start_paused = true)]
async fn harness_profile_embed_and_select_agree_and_the_pick_writes_the_file() {
    let mut env = models_fake::blank();
    // Stale stored default: the file names a gone profile, the boot value names `b`.
    let config = models_fake::with_profiles(
        &mut env,
        &["a", "b"],
        "[anvil]\ndefault_profile = \"gone\"\n",
        "b",
    );
    let (rig, _env) = rig_on("anvil", env);
    rig.dashboard.update().await;
    {
        let state = rig.fake.lock();
        let status = description(&state.sent[1].1);
        assert!(status.contains("🧮 Model: **p · m-a**"), "{status}");
        assert_eq!(
            select_defaults(&state.sent[1].1.components),
            ["anvil", "p", "a"]
        );
    }
    let mut pick = click(&id("model"), 1002, OWNER);
    pick.values = vec!["b".to_owned()];
    rig.router().click(pick).await;
    settle(&rig.queue).await;
    let catalog = common::config::profiles::read(&config).unwrap();
    assert_eq!(catalog.default_profile.as_deref(), Some("b"));
    assert_eq!(
        catalog.providers[0].last_profile.as_deref(),
        Some("b"),
        "the provider remembers its model"
    );
    let state = rig.fake.lock();
    let edit = edit_of(&state.edits, BACKEND);
    let status = edit.embeds.as_ref().expect("embeds")[0]
        .description
        .clone()
        .unwrap_or_default();
    assert!(status.contains("🧮 Model: **p · m-b**"), "{status}");
    assert_eq!(
        select_defaults(edit.components.as_ref().expect("components")),
        ["anvil", "p", "b"]
    );
}

/// Owner 2026-11-28 (docs/designs/sub-agent-model-selection.md): the 🧩 Sub agent screen is
/// retired. An Anvil dashboard posts two messages; a stale screen id left in the DB column is
/// deleted on Discord and cleared by the first update (boot), once.
#[tokio::test(start_paused = true)]
async fn the_retired_sub_agent_screen_is_deleted_once_and_never_posted() {
    let mut env = models_fake::blank();
    models_fake::with_profiles(&mut env, &["a", "b"], "", "b");
    let (rig, _env) = rig_on("anvil", env);
    {
        let conn = open(&rig.dir);
        conn.execute(
            "INSERT INTO dashboard (channel_id, message_id, sub_agent_message_id) VALUES (?1, 4000, ?2)",
            [i64::try_from(channel().get()).unwrap(), 4242],
        )
        .unwrap();
    }
    rig.dashboard.update().await;
    settle(&rig.queue).await;
    {
        let state = rig.fake.lock();
        // The stored panel (4000) is edited; only the backend message is new: no sub agent screen.
        assert_eq!(state.sent.len(), 1, "backend only, no sub agent screen");
        assert_eq!(state.deletes, [4242], "the stale screen is deleted");
    }
    let column: Option<i64> = open(&rig.dir)
        .query_row(
            "SELECT sub_agent_message_id FROM dashboard WHERE channel_id = ?1",
            [i64::try_from(channel().get()).unwrap()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(column, None, "the column is cleared");
    rig.dashboard.update().await;
    settle(&rig.queue).await;
    assert_eq!(
        rig.fake.lock().deletes,
        [4242],
        "once: nothing left to delete"
    );
}

/// The harness ⚡ select writes the resolved profile's `effort` key; its default entry removes it.
#[tokio::test(start_paused = true)]
async fn harness_effort_pick_writes_the_profile_key_and_the_default_removes_it() {
    let mut env = models_fake::blank();
    let config = models_fake::with_config(
        &mut env,
        &ZAI_CC.replace("default_profile = \"gone\"", "default_profile = \"cc\""),
        "",
    );
    let (rig, _env) = rig_on("anvil", env);
    rig.dashboard.update().await;
    let effort = |name: &str| {
        common::config::profiles::read(&config)
            .unwrap()
            .profiles
            .into_iter()
            .find(|p| p.name == name)
            .and_then(|p| p.effort)
    };
    let mut pick = click(&id("effort"), 1002, OWNER);
    pick.values = vec!["xhigh".to_owned()];
    rig.router().click(pick).await;
    settle(&rig.queue).await;
    assert_eq!(
        effort("cc").as_deref(),
        Some("xhigh"),
        "the resolved profile"
    );
    assert_eq!(effort("cc_sonnet"), None);
    {
        let state = rig.fake.lock();
        let edit = edit_of(&state.edits, BACKEND);
        let rows = edit.components.as_ref().expect("components");
        assert_eq!(select_defaults(rows), ["anvil", "cc", "cc", "xhigh"]);
        // Discord rejects a message with more than 5 action rows (50035, 2026-10-27).
        assert!(rows.len() <= 5, "{} rows", rows.len());
    }
    let mut clear = click(&id("effort"), 1002, OWNER);
    clear.values = vec!["__default__".to_owned()];
    rig.router().click(clear).await;
    settle(&rig.queue).await;
    assert_eq!(effort("cc"), None, "default removes the key");
}

/// Owner, 2026-10-26: one provider per vendor (zai: 3 GLM models, no effort; cc: 4 Claude
/// models, effort low..max); `[anvil] default_profile` and `[provider_cc] last_profile` are
/// stale (gone profiles).
const ZAI_CC: &str = "[anvil]\ndefault_profile = \"gone\"\n\
    [provider_zai]\nbase_url = \"http://z\"\n\
    [provider_cc]\nbase_url = \"http://c\"\nefforts = \"low,medium,high,xhigh,max\"\nlast_profile = \"gone\"\n\
    [profile_glm53]\nprovider = \"zai\"\nmodel = \"GLM-5.3\"\n\
    [profile_glm53flash]\nprovider = \"zai\"\nmodel = \"GLM-5.3-Flash\"\n\
    [profile_glm53flashx]\nprovider = \"zai\"\nmodel = \"GLM-5.3-FlashX\"\n\
    [profile_cc]\nprovider = \"cc\"\nmodel = \"claude-opus-5-5\"\n\
    [profile_cc_fable]\nprovider = \"cc\"\nmodel = \"claude-fable-5-1\"\n\
    [profile_cc_sonnet]\nprovider = \"cc\"\nmodel = \"claude-sonnet-5-5\"\n\
    [profile_cc_haiku]\nprovider = \"cc\"\nmodel = \"claude-haiku-5-5\"\n";

/// The option values of the select `action`.
fn options_of(components: &[Component], action: &str) -> Vec<String> {
    components
        .iter()
        .flat_map(|component| match component {
            Component::ActionRow(row) => row.components.clone(),
            _ => Vec::new(),
        })
        .find_map(|component| match component {
            Component::SelectMenu(menu) if menu.custom_id == id(action) => {
                Some(menu.options.unwrap_or_default())
            }
            _ => None,
        })
        .unwrap_or_default()
        .into_iter()
        .map(|option| option.value)
        .collect()
}

/// a1 / a2 / a4: the 🤖 select lists each provider; 🧮 lists only that provider's models and ⚡
/// only its efforts; the embed and every select default read the resolver (stale stored names
/// resolve to the first profile, then cc's first).
#[tokio::test(start_paused = true)]
async fn each_provider_lists_its_own_models_and_efforts() {
    let mut env = models_fake::blank();
    models_fake::with_config(&mut env, ZAI_CC, "gone");
    let (rig, _env) = rig_on("anvil", env);
    rig.dashboard.update().await;
    {
        let state = rig.fake.lock();
        let sent = &state.sent[1].1;
        let status = description(sent);
        assert!(status.contains("🧮 Model: **Z.ai · GLM-5.3**"), "{status}");
        assert_eq!(select_defaults(&sent.components), ["anvil", "zai", "glm53"]);
        let backends = options_of(&sent.components, "backend");
        assert!(
            backends.contains(&"anvil".to_owned()) && !backends.iter().any(|b| b.contains(':')),
            "{backends:?}"
        );
        assert_eq!(options_of(&sent.components, "provider"), ["cc", "zai"]);
        assert_eq!(
            options_of(&sent.components, "model"),
            ["glm53", "glm53flashx", "glm53flash"]
        );
        assert!(
            options_of(&sent.components, "effort").is_empty(),
            "zai: no ⚡"
        );
    }
    let mut pick = click(&id("provider"), 1002, OWNER);
    pick.values = vec!["cc".to_owned()];
    rig.router().click(pick).await;
    settle(&rig.queue).await;
    let state = rig.fake.lock();
    let edit = edit_of(&state.edits, BACKEND);
    let components = edit.components.as_ref().expect("components");
    let status = edit.embeds.as_ref().expect("embeds")[0]
        .description
        .clone()
        .unwrap_or_default();
    assert!(
        status.contains("🧮 Model: **Claude (Subscription) · Opus 5.5**"),
        "{status}"
    );
    assert_eq!(
        select_defaults(components),
        ["anvil", "cc", "cc", "__default__"]
    );
    assert_eq!(
        options_of(components, "model"),
        ["cc_fable", "cc", "cc_sonnet", "cc_haiku"]
    );
    assert_eq!(
        options_of(components, "effort"),
        ["__default__", "low", "medium", "high", "xhigh", "max"]
    );
}

/// The select `action`'s menu.
fn menu_of(
    components: &[Component],
    action: &str,
) -> twilight_model::channel::message::component::SelectMenu {
    components
        .iter()
        .flat_map(|component| match component {
            Component::ActionRow(row) => row.components.clone(),
            _ => Vec::new(),
        })
        .find_map(|component| match component {
            Component::SelectMenu(menu) if menu.custom_id == id(action) => Some(menu),
            _ => None,
        })
        .expect("select")
}

/// A `[provider_*] name` / `[profile_*] name` is what every renderer shows (owner 2026-11-11):
/// the embed, the 🏢 select's options and placeholder, and the 🧮 select agree on the config
/// name, never the stored key or wire id.
#[tokio::test(start_paused = true)]
async fn a_config_name_shows_in_the_embed_and_both_selects() {
    const NAMED: &str = "[anvil]\ndefault_profile = \"minimax\"\n\
        [provider_opencode_go]\nname = \"OpenCode Go\"\nbase_url = \"http://go\"\n\
        [profile_minimax]\nname = \"MiniMax M3.1 Flash\"\nprovider = \"opencode_go\"\nmodel = \"minimax-m3.1-flash-free\"\n\
        [profile_go]\nprovider = \"opencode_go\"\nmodel = \"deepseek-v4.1-flash\"\n";
    let mut env = models_fake::blank();
    models_fake::with_config(&mut env, NAMED, "minimax");
    let (rig, _env) = rig_on("anvil", env);
    rig.dashboard.update().await;
    let state = rig.fake.lock();
    let sent = &state.sent[1].1;
    let status = description(sent);
    assert!(
        status.contains("🧮 Model: **OpenCode Go · MiniMax M3.1 Flash**"),
        "{status}"
    );
    let provider = menu_of(&sent.components, "provider");
    let labels: Vec<_> = provider
        .options
        .unwrap_or_default()
        .into_iter()
        .map(|o| o.label)
        .collect();
    assert_eq!(labels, ["OpenCode Go"]);
    assert!(
        provider
            .placeholder
            .as_deref()
            .unwrap_or_default()
            .contains("OpenCode Go"),
        "{:?}",
        provider.placeholder
    );
    let model = menu_of(&sent.components, "model");
    let labels: Vec<_> = model
        .options
        .unwrap_or_default()
        .into_iter()
        .map(|o| o.label)
        .collect();
    assert_eq!(labels, ["DeepSeek V4.1 Flash", "MiniMax M3.1 Flash"]);
    assert!(
        model
            .placeholder
            .as_deref()
            .unwrap_or_default()
            .contains("OpenCode Go · MiniMax M3.1 Flash"),
        "{:?}",
        model.placeholder
    );
}

/// Owner 2026-11-14: OpenCode Go's 🧮 lists dearest output first, then input, cache read, cache
/// write, then the newer id (`kimi-k3.1-pro` before `kimi-k3` at the same rates); the prices are
/// the file's `[pricing_*]` for `opencode_go`, so the shuffled config order never shows.
#[tokio::test(start_paused = true)]
async fn opencode_go_models_list_dearest_output_first() {
    let go = |name: &str, model: &str, rates: &str| {
        format!(
            "[profile_{name}]\nprovider = \"opencode_go\"\nmodel = \"{model}\"\n\
             [pricing_{name}]\nprovider = \"opencode_go\"\nmodel = \"{model}\"\n{rates}\n"
        )
    };
    let config = [
        "[anvil]\ndefault_profile = \"glm\"\n[provider_opencode_go]\nbase_url = \"http://go\"\n"
            .to_owned(),
        go(
            "glm",
            "glm-5.3-flash",
            "input = 0.15\noutput = 0.5\ncache_write = 0\ncache_read = 0.03",
        ),
        go(
            "k3",
            "kimi-k3",
            "input = 3\noutput = 15\ncache_write = 3\ncache_read = 0.3",
        ),
        go(
            "dspro",
            "deepseek-v4-pro",
            "input = 1.74\noutput = 3.48\ncache_write = 0\ncache_read = 0.145",
        ),
        go(
            "k31",
            "kimi-k3.1-pro",
            "input = 3\noutput = 15\ncache_write = 3\ncache_read = 0.3",
        ),
        go(
            "grok",
            "grok-4.7",
            "input = 2\noutput = 6\ncache_write = 0\ncache_read = 0.5",
        ),
        // Same output as grok, dearer input: before it.
        go(
            "dear",
            "house-x1",
            "input = 2.5\noutput = 6\ncache_write = 0",
        ),
        // Unpriced: last.
        "[profile_free]\nprovider = \"opencode_go\"\nmodel = \"house-unpriced-zz9\"\n".to_owned(),
    ]
    .concat();
    let mut env = models_fake::blank();
    models_fake::with_config(&mut env, &config, "glm");
    let (rig, _env) = rig_on("anvil", env);
    rig.dashboard.update().await;
    let state = rig.fake.lock();
    assert_eq!(
        options_of(&state.sent[1].1.components, "model"),
        ["k31", "k3", "dear", "grok", "dspro", "glm", "free"]
    );
}

/// The (value, label, default) of each option of the select `action`.
fn labelled(components: &[Component], action: &str) -> Vec<(String, String, bool)> {
    components
        .iter()
        .flat_map(|component| match component {
            Component::ActionRow(row) => row.components.clone(),
            _ => Vec::new(),
        })
        .find_map(|component| match component {
            Component::SelectMenu(menu) if menu.custom_id == id(action) => {
                Some(menu.options.unwrap_or_default())
            }
            _ => None,
        })
        .unwrap_or_default()
        .into_iter()
        .map(|option| (option.value, option.label, option.default))
        .collect()
}

/// Anvil spec step 3 (owner 2026-11-05, backend_taxonomy): the selects show the owner's display
/// names in his order (Anvil, Claude; providers cc, deepseek, zai; Fable before Opus;
/// `xhigh` = Extra) while the values stay the stored keys, and the embed line, the selects'
/// defaults and a job summary card all render stored `cc_fable` + `xhigh` the same way.
/// Gemini (`agy`) was retired 2026-12-02, so neither select offers it.
#[tokio::test(start_paused = true)]
async fn selects_embed_and_summary_render_the_taxonomy_names_in_its_order() {
    let mut env = models_fake::blank();
    models_fake::with_config(
        &mut env,
        &format!("{ZAI_CC}[provider_deepseek]\nbase_url = \"http://d\"\n[profile_deepseek]\nprovider = \"deepseek\"\nmodel = \"deepseek-v4-flash\"\n")
            .replace("model = \"claude-fable-5-1\"\n", "model = \"claude-fable-5-1\"\neffort = \"xhigh\"\n")
            .replace("default_profile = \"gone\"", "default_profile = \"cc_fable\""),
        "cc_fable",
    );
    let (rig, _env) = rig_on("anvil", env);
    rig.dashboard.update().await;
    let state = rig.fake.lock();
    let sent = &state.sent[1].1;
    let row = |action: &str| labelled(&sent.components, action);
    let pairs = |action: &str| -> Vec<(String, String)> {
        row(action).into_iter().map(|(v, l, _)| (v, l)).collect()
    };
    let own = |v: &[(&str, &str)]| -> Vec<(String, String)> {
        v.iter()
            .map(|(a, b)| ((*a).to_owned(), (*b).to_owned()))
            .collect()
    };
    assert_eq!(
        pairs("backend"),
        own(&[
            ("anvil", "Anvil (Recommend)"),
            ("claude", "Claude"),
            ("agy", "Gemini"),
            ("grok", "Grok"),
            ("codex", "ChatGPT")
        ])
    );
    assert_eq!(
        pairs("provider"),
        own(&[
            ("cc", "Claude (Subscription)"),
            ("deepseek", "DeepSeek"),
            ("zai", "Z.ai")
        ])
    );
    assert_eq!(
        pairs("model"),
        own(&[
            ("cc_fable", "Fable 5.2"),
            ("cc", "Opus 5.5"),
            ("cc_sonnet", "Sonnet 5.5"),
            ("cc_haiku", "Haiku 5.5"),
        ])
    );
    let efforts = row("effort");
    assert!(
        efforts.contains(&("xhigh".to_owned(), "Extra".to_owned(), true)),
        "{efforts:?}"
    );
    assert_eq!(
        select_defaults(&sent.components),
        ["anvil", "cc", "cc_fable", "xhigh"]
    );
    let status = description(sent);
    assert!(
        status.contains("🧮 Model: **Claude (Subscription) · Fable 5.2**"),
        "{status}"
    );
    // The job summary renders the badge's label for the same stored pick.
    let card = bot::jobs::summary::head_lines(&bot::jobs::summary::Summary {
        backend: "anvil".into(),
        model: Some("Claude · Fable 5.2".into()),
        effort: Some("xhigh".into()),
        ..bot::jobs::summary::Summary::default()
    });
    assert_eq!(card[0], "🤖 Anvil ▸ Claude ▸ Fable 5.2 ▸ 🎚️ Extra");
}

/// a3: a provider pick restores that provider's last model; the model brings its own effort.
#[tokio::test(start_paused = true)]
async fn a_provider_switch_restores_its_last_model_and_that_models_effort() {
    let mut env = models_fake::blank();
    models_fake::with_config(&mut env, ZAI_CC, "gone");
    let (rig, _env) = rig_on("anvil", env);
    rig.dashboard.update().await;
    let pick = |action: &str, value: &str| {
        let mut c = click(&id(action), 1002, OWNER);
        c.values = vec![value.to_owned()];
        c
    };
    let defaults = || {
        let state = rig.fake.lock();
        select_defaults(
            edit_of(&state.edits, BACKEND)
                .components
                .as_ref()
                .expect("components"),
        )
    };
    for (action, value) in [
        ("model", "glm53flashx"),
        ("provider", "cc"),
        ("model", "cc_sonnet"),
        ("effort", "high"),
        ("model", "cc_haiku"),
        ("effort", "low"),
        ("model", "cc_sonnet"),
    ] {
        rig.router().click(pick(action, value)).await;
        settle(&rig.queue).await;
    }
    assert_eq!(defaults(), ["anvil", "cc", "cc_sonnet", "high"]);
    rig.router().click(pick("provider", "zai")).await;
    settle(&rig.queue).await;
    assert_eq!(defaults(), ["anvil", "zai", "glm53flashx"]);
    assert_eq!(*rig.backend.lock().unwrap(), "anvil");
    rig.router().click(pick("provider", "cc")).await;
    settle(&rig.queue).await;
    assert_eq!(defaults(), ["anvil", "cc", "cc_sonnet", "high"]);
    rig.router().click(pick("provider", "nope")).await;
    settle(&rig.queue).await;
    assert_eq!(
        defaults(),
        ["anvil", "cc", "cc_sonnet", "high"],
        "unknown: no change"
    );
}

/// The custom ids of every select, top to bottom.
fn selects(components: &[Component]) -> Vec<String> {
    components
        .iter()
        .flat_map(|component| match component {
            Component::ActionRow(row) => row.components.clone(),
            _ => Vec::new(),
        })
        .filter_map(|component| match component {
            Component::SelectMenu(menu) => Some(menu.custom_id),
            _ => None,
        })
        .collect()
}

/// Owner, 2026-10-26: two messages, the control panel first, then every backend part (status,
/// model line, 🤖 / 🏢 / 🧮 / ⚡ selects); owner 2026-10-27: ⚙️ on the panel (the 🧩 third message
/// retired 2026-11-28).
#[tokio::test(start_paused = true)]
async fn the_backend_parts_post_as_a_second_message() {
    let mut env = models_fake::blank();
    models_fake::with_config(&mut env, ZAI_CC, "gone");
    let (rig, _env) = rig_on("anvil", env);
    rig.dashboard.update().await;
    assert_eq!(rig.dashboard.message(), Some(Id::new(1001)));
    assert_eq!(rig.dashboard.backend_message(), Some(Id::new(1002)));
    let state = rig.fake.lock();
    assert_eq!(state.sent.len(), 2);
    let (main, backend) = (&state.sent[0].1, &state.sent[1].1);
    assert!(
        selects(&main.components).is_empty(),
        "no select on the panel"
    );
    assert!(buttons(&main.components).contains(&(id("pp:open"), false)));
    assert!(
        !description(main).contains("สถานะปัจจุบัน"),
        "{}",
        description(main)
    );
    let status = description(backend);
    assert!(status.starts_with("### ⚒️ สถานะปัจจุบัน: `Anvil`"), "{status}");
    assert!(status.contains("🧮 Model: **Z.ai · GLM-5.3**"), "{status}");
    assert_eq!(
        selects(&backend.components),
        [id("backend"), id("provider"), id("model")]
    );
    assert!(buttons(&backend.components).is_empty(), "selects only");
}

/// A gone panel reposts both (the backend message stays below it); a gone backend message
/// reposts only itself.
#[tokio::test(start_paused = true)]
async fn a_gone_panel_reposts_both_in_order_a_gone_backend_message_only_itself() {
    let rig = rig();
    rig.dashboard.update().await;
    rig.fake.lock().missing.insert(1002);
    rig.dashboard.update().await;
    settle(&rig.queue).await;
    assert_eq!(rig.dashboard.message(), Some(Id::new(1001)));
    assert_eq!(rig.dashboard.backend_message(), Some(Id::new(1003)));
    rig.fake.lock().missing.insert(1001);
    rig.dashboard.update().await;
    settle(&rig.queue).await;
    assert_eq!(rig.dashboard.message(), Some(Id::new(1004)));
    assert_eq!(rig.dashboard.backend_message(), Some(Id::new(1005)));
    let state = rig.fake.lock();
    assert_eq!(
        state.deletes,
        [1003],
        "the live backend message goes so the order holds"
    );
    let edited: Vec<u64> = state.edits.iter().map(|(message, _)| *message).collect();
    assert_eq!(edited, [1001], "only the live panel was edited");
}

// ── ⚙️ profile panel (M10.8, owner gate A 2026-10-25) ──────────────────

/// The panel's ⭐ and the dashboard's profile select read one resolver: a stored default naming
/// a gone profile shows the resolved first profile in both.
#[tokio::test(start_paused = true)]
async fn profile_panel_star_and_dashboard_select_agree_on_the_resolved_default() {
    let mut env = models_fake::blank();
    models_fake::with_profiles(
        &mut env,
        &["a", "b"],
        "[anvil]\ndefault_profile = \"gone\"\n",
        "b",
    );
    let (rig, _env) = rig_on("anvil", env);
    rig.dashboard.update().await;
    assert!(
        buttons(&rig.fake.lock().sent[0].1.components).contains(&(id("pp:open"), false)),
        "⚙️ only with a profile file"
    );
    let label = rig.fake.lock().sent[0]
        .1
        .components
        .iter()
        .flat_map(|c| match c {
            Component::ActionRow(row) => row.components.clone(),
            _ => Vec::new(),
        })
        .find_map(|c| match c {
            Component::Button(b) if b.custom_id.as_deref() == Some(&id("pp:open")) => b.label,
            _ => None,
        });
    assert_eq!(label.as_deref(), Some("Anvil Profiles"));
    rig.router().click(click(&id("pp:open"), 1002, OWNER)).await;
    settle(&rig.queue).await;
    let state = rig.fake.lock();
    assert_eq!(
        select_defaults(&state.sent[1].1.components),
        ["anvil", "p", "a"]
    );
    let card = &state.sent.last().expect("the panel card").1.content;
    assert!(card.contains("⭐ `a`"), "{card}");
    assert!(card.contains("• `b`"), "{card}");
}

#[tokio::test(start_paused = true)]
async fn profile_panel_add_opens_a_modal_and_the_submit_writes_and_repaints() {
    let mut env = models_fake::blank();
    let config = models_fake::with_profiles(&mut env, &["a"], "", "a");
    let (rig, _env) = rig_on("anvil", env);
    rig.dashboard.update().await;
    rig.router().click(click(&id("pp:open"), 1004, OWNER)).await;
    settle(&rig.queue).await;
    rig.router()
        .click(click(&id("pp:add_profile"), 1004, OWNER))
        .await;
    let modal = rig.fake.lock().modals.last().cloned().expect("a modal");
    assert_eq!(modal.custom_id, id("pp:save:profile"));
    let mut submit = click(&modal.custom_id, 1004, OWNER);
    submit.values = ["c", "p", "m-c", "", ""].map(String::from).to_vec();
    rig.router().click(submit).await;
    settle(&rig.queue).await;
    let catalog = common::config::profiles::read(&config).unwrap();
    assert!(
        catalog
            .profiles
            .iter()
            .any(|p| p.name == "c" && p.model == "m-c")
    );
    let card = rig
        .fake
        .lock()
        .edits
        .iter()
        .rev()
        .find(|(message, _)| *message == 1004)
        .and_then(|(_, edit)| edit.content.clone())
        .expect("the card repainted");
    assert!(card.contains("`c`"), "{card}");
    let stranger = click(&id("pp:add_profile"), 1004, OWNER + 1);
    let before = rig.fake.lock().modals.len();
    rig.router().click(stranger).await;
    assert_eq!(
        rig.fake.lock().modals.len(),
        before,
        "only the owner edits profiles"
    );
}

// ── 📋 daily report (`_dashboard_daily_report`) ──

fn report_rig(collect: bot::report::Collect) -> Rig {
    let rig = rig();
    let daily = bot::report::Daily::new(open(&rig.dir), collect);
    rig.dashboard.set_report(Arc::new(daily));
    rig
}

fn one_repo() -> Vec<bot::report::Repo> {
    vec![bot::report::Repo {
        label: "acme/app".to_owned(),
        acceptance: Vec::new(),
        turns: vec![bot::report::Turn {
            job_id: "j1".to_owned(),
            repo_key: "git:acme/app".to_owned(),
            backend: Some("claude".to_owned()),
            status: "done".to_owned(),
            ts: bot::report::now(),
            prompt: "add tests".to_owned(),
            tokens: serde_json::json!({}),
        }],
        gates: Vec::new(),
    }]
}

#[tokio::test(start_paused = true)]
async fn report_button_only_when_wired() {
    let rig = rig();
    rig.dashboard.update().await;
    let wired = report_rig(Box::new(|_, _| Ok((Vec::new(), Vec::new()))));
    wired.dashboard.update().await;
    let plain = buttons(&rig.fake.lock().sent[0].1.components);
    let with = buttons(&wired.fake.lock().sent[0].1.components);
    assert!(!plain.iter().any(|(id, _)| id.ends_with(":daily_report")));
    assert!(with.contains(&(id("daily_report"), false)), "{with:?}");
}

/// 🖥️ "My Computer" = `!ls`: only when wired, buttons split at 5 per row, a press posts the
/// explorer card in the main channel.
#[tokio::test(start_paused = true)]
async fn my_computer_button_posts_the_ls_card() {
    let rig = report_rig(Box::new(|_, _| Ok((Vec::new(), Vec::new()))));
    let (tx, _queued) = mpsc::unbounded_channel();
    rig.dashboard
        .set_explorer(Arc::new(bot::explorer::Explorer::new(
            rig.queue.clone(),
            Arc::new(Cards::new(open(&rig.dir))),
            Some(Id::new(OWNER)),
            None,
            tx,
            Box::new(|_, title| title.to_owned()),
        )));
    rig.dashboard.update().await;
    let posted = rig.fake.lock().sent[0].1.components.clone();
    for component in &posted {
        let Component::ActionRow(row) = component else {
            panic!("top-level {component:?} is no action row");
        };
        assert!(row.components.len() <= 5, "{row:?}");
    }
    assert!(
        buttons(&posted).contains(&(id("my_computer"), false)),
        "{posted:?}"
    );

    rig.router()
        .click(click(&id("my_computer"), 1001, OWNER))
        .await;
    settle(&rig.queue).await;
    let state = rig.fake.lock();
    assert_eq!(state.sent.len(), 3, "{:?}", state.sent_contents());
    let (to, card) = &state.sent[2];
    assert_eq!(*to, CHANNEL);
    assert!(card.v2, "{card:?}");
    assert!(
        buttons_v2(&card.components)
            .iter()
            .any(|id| id.starts_with("saengharness:explorer:")),
        "{card:?}"
    );
}

/// Custom ids of every button in a Components V2 tree.
fn buttons_v2(components: &[Component]) -> Vec<String> {
    components
        .iter()
        .flat_map(|component| match component {
            Component::Container(container) => buttons_v2(&container.components),
            Component::ActionRow(row) => buttons_v2(&row.components),
            Component::Button(button) => button.custom_id.clone().into_iter().collect(),
            _ => Vec::new(),
        })
        .collect()
}

#[tokio::test(start_paused = true)]
async fn report_press_posts_once_then_the_button_is_used_until_six() {
    let rig = report_rig(Box::new(|_, _| Ok((one_repo(), Vec::new()))));
    rig.dashboard.update().await;
    rig.router()
        .click(click(&id("daily_report"), 1001, OWNER))
        .await;
    rig.router()
        .click(click(&id("daily_report"), 1001, OWNER))
        .await;
    settle(&rig.queue).await;
    let state = rig.fake.lock();
    let texts: Vec<&str> = state.sent[2..]
        .iter()
        .map(|(_, m)| m.content.as_str())
        .collect();
    assert_eq!(texts.len(), 3, "{texts:?}");
    assert!(texts[0].starts_with("📊 **รายงานประจำวัน**"), "{}", texts[0]);
    assert!(
        texts[1].starts_with("✅ ส่งรายงานแล้ว กดได้อีกหลัง "),
        "{}",
        texts[1]
    );
    assert_eq!(texts[2], "ใช้สิทธิ์วันนี้แล้ว กดได้อีกหลัง 06:00");
    let repaint = edit_of(&state.edits, MAIN).components.clone();
    assert!(
        buttons(&repaint.expect("repaint")).contains(&(id("daily_report"), true)),
        "button disabled after the post"
    );
}

#[tokio::test(start_paused = true)]
async fn report_press_with_nothing_to_say_keeps_the_slot() {
    let rig = report_rig(Box::new(|_, _| Ok((Vec::new(), Vec::new()))));
    rig.dashboard.update().await;
    rig.router()
        .click(click(&id("daily_report"), 1001, OWNER))
        .await;
    settle(&rig.queue).await;
    let state = rig.fake.lock();
    assert_eq!(state.sent.len(), 3);
    assert_eq!(state.sent[2].1.content, "ไม่มีความเคลื่อนไหว — ยังกดใหม่ได้วันนี้");
}

// ── 📧 Claude Account field + 👤 panel (owner 2026-10-24, P4) ──────────

/// Two accounts, guard on, main (`~/.claude`, `a@x.com`) over its 5h cap: the stored default
/// stays main while the resolver hands new threads `sunveloper@y.com`.
fn guarded_accounts(dir: &std::path::Path) -> Arc<bot::claude::account::Accounts> {
    use bot::claude::account::{AccountHooks, AccountSettings, Accounts};
    use serde_json::json;
    let d1 = dir.join("home").join(".claude");
    let d2 = dir.join("c2");
    for (d, mail) in [(&d1, "a@x.com"), (&d2, "sunveloper@y.com")] {
        std::fs::create_dir_all(d).unwrap();
        std::fs::write(
            d.join(".claude.json"),
            json!({"oauthAccount": {"emailAddress": mail}}).to_string(),
        )
        .unwrap();
        // The guard skips a spare with no token (needs login), so each dir carries one.
        std::fs::write(
            d.join(".credentials.json"),
            json!({"claudeAiOauth": {"accessToken": format!("tok-{mail}")}}).to_string(),
        )
        .unwrap();
    }
    let main = d1.to_string_lossy().into_owned();
    let hooks = AccountHooks {
        payload: Arc::new(move |d: &str| {
            Some(if d == main {
                json!({"five_hour": {"utilization": 100.0}, "seven_day": {"utilization": 50.0}})
            } else {
                json!({"five_hour": {"utilization": 3.0}, "seven_day": {"utilization": 20.0}})
            })
        }),
        ..AccountHooks::default()
    };
    let settings = AccountSettings {
        config_dirs: vec![d2.to_string_lossy().into_owned()],
        weekly_max_pct: 90,
        session_max_pct: 100,
        ..AccountSettings::default()
    };
    let conn = common::store::open(&dir.join("acc.db"), &[bot::MIGRATIONS]).unwrap();
    Arc::new(Accounts::new(dir.join("home"), settings, conn, hooks))
}

#[tokio::test(start_paused = true)]
async fn account_field_and_panel_agree_on_the_guard_resolved_account() {
    let rig = rig();
    let acc = guarded_accounts(rig.dir.path());
    assert!(acc.get_default_dir().ends_with(".claude"), "stored = main");
    let cached = Arc::new(|d: &str| {
        (!d.ends_with(".claude")).then(|| serde_json::json!({"seven_day": {"utilization": 20.0}}))
    });
    rig.dashboard.set_accounts(acc.clone(), cached);
    rig.dashboard.update().await;
    let field = {
        let state = rig.fake.lock();
        // Owner 2026-10-26: the 📧 field sits on the backend message only; owner 2026-10-27:
        // the 👤 button sits on the control panel (the backend message's 5 rows are selects).
        let panel = &state.sent[0].1;
        assert!(
            !panel.embeds[0]
                .fields
                .iter()
                .any(|f| f.name.starts_with('📧'))
        );
        assert!(
            !buttons(&state.sent[1].1.components)
                .iter()
                .any(|(b, _)| *b == id("account"))
        );
        let fields = &state.sent[1].1.embeds[0].fields;
        let field = fields
            .iter()
            .find(|f| f.name == "📧 Claude Account (2)")
            .expect("account field")
            .value
            .clone();
        let label = state.sent[0]
            .1
            .components
            .iter()
            .flat_map(|c| match c {
                Component::ActionRow(row) => row.components.clone(),
                _ => Vec::new(),
            })
            .find_map(|c| match c {
                Component::Button(b) if b.custom_id.as_deref() == Some(&id("account")) => b.label,
                _ => None,
            });
        assert_eq!(label.as_deref(), Some("Claude Accounts"));
        field
    };
    assert!(
        field.starts_with("`sun...per@y.com - c2` · spare · ไม่มี 5h limit · 20% · ?\n"),
        "{field}"
    );
    rig.router().click(click(&id("account"), 1002, OWNER)).await;
    settle(&rig.queue).await;
    let state = rig.fake.lock();
    let panel = &state.sent.last().expect("panel").1;
    let ticked = panel.embeds[0]
        .fields
        .iter()
        .find(|f| f.value.contains("✅ ใช้กับ thread ใหม่"))
        .expect("✅ row");
    assert_eq!(ticked.name, "2. sunveloper@y.com - c2");
    assert!(
        buttons(&panel.components)
            .iter()
            .any(|(id, _)| id == "saengharness:claude_account:add"),
        "panel controls"
    );
}

#[tokio::test(start_paused = true)]
async fn account_usage_change_redraws_only_when_the_line_changes() {
    let rig = rig();
    let acc = guarded_accounts(rig.dir.path());
    let pct = Arc::new(std::sync::Mutex::new(20.0));
    let read = pct.clone();
    let cached = Arc::new(move |_: &str| {
        Some(serde_json::json!({"seven_day": {"utilization": *read.lock().unwrap()}}))
    });
    rig.dashboard.set_accounts(acc, cached);
    rig.dashboard.update().await;
    settle(&rig.queue).await;
    assert!(
        !rig.dashboard.update_if_accounts_changed().await,
        "same %: no edit"
    );
    settle(&rig.queue).await;
    assert!(rig.fake.lock().edits.is_empty());
    // A claude turn recorded new usage: the next check redraws once.
    *pct.lock().unwrap() = 35.0;
    assert!(rig.dashboard.update_if_accounts_changed().await);
    settle(&rig.queue).await;
    assert!(!rig.dashboard.update_if_accounts_changed().await);
    settle(&rig.queue).await;
    let state = rig.fake.lock();
    assert_eq!(edited(&state.edits), [MAIN, BACKEND]);
    let fields = edit_of(&state.edits, BACKEND)
        .embeds
        .clone()
        .unwrap_or_default()[0]
        .fields
        .clone();
    let line = &fields
        .iter()
        .find(|f| f.name.starts_with("📧"))
        .expect("account field")
        .value;
    assert!(line.contains("ไม่มี 5h limit · 35%"), "{line}");
}

// ── 🔁 Idle restart field (owner 2026-10-24) ────────────────────────────

#[tokio::test(start_paused = true)]
async fn idle_restart_field_shows_the_ledger_time_only_when_wired() {
    let field = |rig: &Rig| {
        let state = rig.fake.lock();
        state.sent[0].1.embeds[0]
            .fields
            .iter()
            .find(|f| f.name == "🔁 Idle restart ล่าสุด")
            .map(|f| f.value.clone())
    };
    let unwired = rig();
    unwired.dashboard.update().await;
    assert_eq!(field(&unwired), None, "unwired: no field");
    let wired = rig();
    wired
        .dashboard
        .set_last_restart(Box::new(|| Some(1_792_826_459)));
    wired.dashboard.update().await;
    assert_eq!(
        field(&wired).as_deref(),
        Some(
            "<t:1792826459:f> (<t:1792826459:R>)
*ทำ 1 ครั้งต่อช่วง idle; ครั้งต่อไปต้องมีงานใหม่ก่อน"
        )
    );
    assert_eq!(
        bot::dashboard::idle_restart_value(None),
        "-
*ทำ 1 ครั้งต่อช่วง idle; ครั้งต่อไปต้องมีงานใหม่ก่อน"
    );
}

#[tokio::test(start_paused = true)]
async fn no_accounts_wired_no_field_no_button() {
    let rig = rig();
    rig.dashboard.update().await;
    let state = rig.fake.lock();
    let message = &state.sent[0].1;
    assert!(
        message.embeds[0]
            .fields
            .iter()
            .all(|f| !f.name.starts_with("📧 Claude Account"))
    );
    assert!(
        buttons(&message.components)
            .iter()
            .all(|(custom, _)| *custom != id("account"))
    );
}

/// Owner 2026-11-01 gate C: a select repaints without the `channel_message` lookups (🔄 still
/// looks up) and, gate A, lands ahead of a progress tick queued before it.
#[tokio::test(start_paused = true)]
async fn select_repaints_without_lookups_ahead_of_progress_ticks() {
    let env = models_fake::env("gemini-3.8-flash");
    let (rig, _env) = rig_on("agy", env);
    rig.dashboard.update().await;
    settle(&rig.queue).await;
    let before = rig.fake.lock().lookups;
    rig.queue.queue_edit(msg(777), text("progress tick"));
    let mut backend = click(&id("backend"), BACKEND, OWNER);
    backend.values = vec!["claude".to_owned()];
    rig.router().click(backend).await;
    settle(&rig.queue).await;
    {
        let state = rig.fake.lock();
        assert_eq!(state.lookups, before, "a select looks nothing up");
        let order: Vec<u64> = state.edits.iter().map(|(id, _)| *id).collect();
        assert_eq!(
            order.last(),
            Some(&777),
            "the tick lands after the repaint: {order:?}"
        );
        assert!(edit_of(&state.edits, BACKEND).embeds.is_some());
    }
    rig.router().click(click(&id("refresh"), 1001, OWNER)).await;
    settle(&rig.queue).await;
    // 🔄 clears the channel and posts the panel anew (owner 2026-11-20), so it looks nothing up.
    assert_eq!(
        rig.fake.lock().lookups,
        before,
        "🔄 no longer checks the messages exist"
    );
}

/// Retired 2026-12-02: an older `config.toml` that still holds `[provider_agy]` and its four
/// `[profile_agy*]` blocks does not bring Gemini back into the Anvil provider select, and the
/// ⚡ Effort select offers the provider's whole ladder for every model (the per-model filter
/// left with the retirement).
#[tokio::test(start_paused = true)]
async fn a_stored_gemini_provider_stays_hidden_and_efforts_keep_the_provider_ladder() {
    let mut env = models_fake::blank();
    let config = [
        "[provider_agy]\nname = \"Gemini\"\nbase_url = \"http://127.0.0.1:8766/agy/v1\"\nefforts = \"low,medium,high,xhigh\"\n",
        "[provider_deepseek]\nbase_url = \"https://api.deepseek.com\"\n",
        "[profile_ds]\nprovider = \"deepseek\"\nmodel = \"deepseek-v4-flash\"\n",
        "[profile_agy_neon]\nname = \"Gemini 4 Neon\"\nprovider = \"agy\"\nmodel = \"gemini-4-neon\"\neffort = \"medium\"\n",
        "[profile_agy_argon]\nname = \"Gemini 4 Argon\"\nprovider = \"agy\"\nmodel = \"gemini-4-argon\"\neffort = \"medium\"\n",
        "[profile_agy_hydrogen]\nname = \"Gemini 4 Hydrogen\"\nprovider = \"agy\"\nmodel = \"gemini-4-hydrogen\"\neffort = \"medium\"\n",
        "[profile_agy]\nname = \"Gemini 3.8 Flash\"\nprovider = \"agy\"\nmodel = \"gemini-3.8-flash\"\neffort = \"medium\"\n",
    ]
    .concat();
    models_fake::with_config(&mut env, &config, "agy_neon");
    let profiles = env.models.profiles.clone().unwrap();
    let (rig, _env) = rig_on("anvil", env);
    rig.dashboard.update().await;
    {
        let state = rig.fake.lock();
        // Gemini is the picked provider (`default_profile`), yet the select hides it; the
        // DeepSeek provider stays, so the row is not simply empty.
        assert_eq!(
            options_of(&state.sent[1].1.components, "provider"),
            ["deepseek"],
            "the provider select offers the retired Gemini"
        );
        assert_eq!(
            options_of(&state.sent[1].1.components, "effort"),
            ["__default__", "low", "medium", "high", "xhigh"],
            "argon keeps the provider's whole ladder"
        );
    }
    profiles.set_default(Some("agy_argon")).unwrap();
    rig.dashboard.update().await;
    settle(&rig.queue).await;
    {
        let state = rig.fake.lock();
        let backend_edit = edit_of(&state.edits, BACKEND);
        assert_eq!(
            options_of(backend_edit.components.as_ref().unwrap(), "effort"),
            ["__default__", "low", "medium", "high", "xhigh"],
            "no per-model effort filter any more"
        );
    }
}

/// Golden pin of every dashboard post before and after the `crate::components` swap (ROADMAP §5.8).
#[tokio::test]
async fn pin_the_dashboard_components() {
    let _th = bot::i18n::scoped(bot::i18n::Lang::Th);
    let rig = rig();
    rig.dashboard.update().await;
    settle(&rig.queue).await;
    let sent: Vec<_> = rig
        .fake
        .lock()
        .sent
        .iter()
        .map(|(_, m)| m.components.clone())
        .collect();
    let dir = rig.dir.path().display().to_string();
    crate::components::pin("dashboard", &sent, &[&dir]);
}

// ── 📝 system prompt select ──────────────────────────────────────────────

const PROMPTS: &[(&str, &str)] = &[("A.md", "x"), ("B.md", "y")];

/// The `default` option value of the 📝 select; `None` = no such select.
fn sysprompt_default(components: &[Component]) -> Option<String> {
    components
        .iter()
        .flat_map(|component| match component {
            Component::ActionRow(row) => row.components.clone(),
            _ => Vec::new(),
        })
        .find_map(|component| match component {
            Component::SelectMenu(menu) if menu.custom_id == id("sysprompt") => Some(
                menu.options
                    .unwrap_or_default()
                    .into_iter()
                    .find(|option| option.default)
                    .map(|option| option.value),
            ),
            _ => None,
        })
        .map(|value| value.unwrap_or_default())
}

/// D3: anvil + 2 embedded files = a 📝 select (none, A, B) after the profile selects, default =
/// the stored name; a click writes `[anvil] system_prompt` and the repaint (select default and
/// embed line, one resolver) shows it.
#[tokio::test(start_paused = true)]
async fn anvil_system_prompt_select_lists_the_files_and_a_pick_writes_the_key() {
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    bot::system_prompts::set_embedded_for_thread(Some(PROMPTS));
    let mut env = models_fake::blank();
    let config =
        models_fake::with_profiles(&mut env, &["a"], "[anvil]\nsystem_prompt = \"A.md\"\n", "a");
    let (rig, _env) = rig_on("anvil", env);
    bot::system_prompts::set_embedded_for_thread(Some(PROMPTS));
    rig.dashboard.update().await;
    {
        let state = rig.fake.lock();
        let components = &state.sent[1].1.components;
        assert_eq!(
            options_of(components, "sysprompt"),
            ["__none__", "A.md", "B.md"]
        );
        assert_eq!(sysprompt_default(components).as_deref(), Some("A.md"));
        let status = description(&state.sent[1].1);
        assert!(status.contains("\n📝 System prompt: **A**"), "{status}");
    }
    let mut pick = click(&id("sysprompt"), 1002, OWNER);
    pick.values = vec!["B.md".to_owned()];
    rig.router().click(pick).await;
    settle(&rig.queue).await;
    let text = std::fs::read_to_string(&config).unwrap();
    assert!(text.contains("system_prompt = \"B.md\""), "{text}");
    {
        let state = rig.fake.lock();
        let edit = edit_of(&state.edits, BACKEND);
        assert_eq!(
            sysprompt_default(edit.components.as_ref().expect("components")).as_deref(),
            Some("B.md")
        );
        let status = edit.embeds.as_ref().expect("embeds")[0]
            .description
            .clone()
            .unwrap_or_default();
        assert!(status.contains("📝 System prompt: **B**"), "{status}");
    }
    let mut clear = click(&id("sysprompt"), 1002, OWNER);
    clear.values = vec!["__none__".to_owned()];
    rig.router().click(clear).await;
    settle(&rig.queue).await;
    let text = std::fs::read_to_string(&config).unwrap();
    assert!(text.contains("system_prompt = \"\""), "{text}");
    bot::system_prompts::set_embedded_for_thread(None);
}

/// AGENTS.md "UI state comes from one source": a stored name that is not embedded renders as
/// none in the select AND the embed line.
#[tokio::test(start_paused = true)]
async fn a_stored_system_prompt_that_is_not_embedded_renders_none_in_both_places() {
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    bot::system_prompts::set_embedded_for_thread(Some(PROMPTS));
    let mut env = models_fake::blank();
    models_fake::with_profiles(
        &mut env,
        &["a"],
        "[anvil]\nsystem_prompt = \"Gone.md\"\n",
        "a",
    );
    let (rig, _env) = rig_on("anvil", env);
    bot::system_prompts::set_embedded_for_thread(Some(PROMPTS));
    rig.dashboard.update().await;
    {
        let state = rig.fake.lock();
        assert_eq!(
            sysprompt_default(&state.sent[1].1.components).as_deref(),
            Some("__none__")
        );
        let status = description(&state.sent[1].1);
        assert!(status.contains("📝 System prompt: **none**"), "{status}");
    }
    bot::system_prompts::set_embedded_for_thread(None);
}

/// No embedded file = no select and no line; any other backend = none either.
#[tokio::test(start_paused = true)]
async fn the_system_prompt_select_needs_anvil_and_embedded_files() {
    bot::system_prompts::set_embedded_for_thread(Some(&[]));
    let mut env = models_fake::blank();
    models_fake::with_profiles(&mut env, &["a"], "", "a");
    let (rig, _env) = rig_on("anvil", env);
    rig.dashboard.update().await;
    {
        let state = rig.fake.lock();
        assert_eq!(sysprompt_default(&state.sent[1].1.components), None);
        assert!(!description(&state.sent[1].1).contains("📝"));
    }
    bot::system_prompts::set_embedded_for_thread(Some(PROMPTS));
    let (rig, _env) = rig_on("claude", models_fake::env("gemini-3.8-flash"));
    bot::system_prompts::set_embedded_for_thread(Some(PROMPTS));
    rig.dashboard.update().await;
    {
        let state = rig.fake.lock();
        assert_eq!(sysprompt_default(&state.sent[1].1.components), None);
        assert!(!description(&state.sent[1].1).contains("📝"));
    }
    bot::system_prompts::set_embedded_for_thread(None);
}

/// anvil + a provider with efforts + files = backend, provider, model, effort, system prompt.
#[tokio::test(start_paused = true)]
async fn anvil_with_efforts_and_system_prompts_fills_exactly_five_rows() {
    bot::system_prompts::set_embedded_for_thread(Some(PROMPTS));
    let mut env = models_fake::blank();
    models_fake::with_config(
        &mut env,
        &ZAI_CC.replace("default_profile = \"gone\"", "default_profile = \"cc\""),
        "",
    );
    let (rig, _env) = rig_on("anvil", env);
    bot::system_prompts::set_embedded_for_thread(Some(PROMPTS));
    rig.dashboard.update().await;
    {
        let state = rig.fake.lock();
        let rows = &state.sent[1].1.components;
        assert_eq!(rows.len(), 5, "{rows:?}");
        assert_eq!(sysprompt_default(rows).as_deref(), Some("__none__"));
    }
    bot::system_prompts::set_embedded_for_thread(None);
}
