//! Boot settings, boot wiring, restart, start purge, idle thread delete: docs/lifecycle.md.

use crate::fake;
use crate::scratch::Scratch;

use std::collections::HashMap;
use std::ffi::OsString;
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use bot::cards::{Chip, followups_card};
use bot::dispatch::{Job, repo_instruction_prompt};
use bot::lifecycle::{
    BootError, BootSettings, Bot, HIDDEN_ARG, IDLE_CLEANUP_EVERY, MARKER_MAX_AGE_S, Marker,
    PurgeStep, RestartOps, Spawn, check_token, consume_marker, hidden_relaunch_args, idle_threads,
    intents, needs_hidden_relaunch, plan_purge, relaunch_args, relaunch_hidden_with, restart,
    snowflake, successor_flags, wait_for_exit, write_marker,
};
use bot::out::edit_queue::Timing;
use bot::out::outbox::late_note;
use bot::out::{DELETE_CUSTOM_ID, ThreadInfo};
use bot::retired::research;
use bot::router::Click;
use common::config::{self, Settings};
use common::error_webhook::host_name;
use common::store;
use fake::Fake;
use rusqlite::Connection;
use serde_json::{Value, json};
use tokio::sync::mpsc::UnboundedReceiver;
use twilight_gateway::{Event, Intents};
use twilight_model::channel::message::Component;
use twilight_model::gateway::payload::incoming::{InteractionCreate, MessageCreate, ThreadCreate};
use twilight_model::id::Id;
use twilight_model::id::marker::{ChannelMarker, MessageMarker};

const DAY_MS: u64 = 86_400_000;
const DISCORD_EPOCH_MS: u64 = 1_420_070_400_000;
const OWN: (&str, &str) = ("DISCORD_CHANNEL_ID", "7");
/// The bot's user id; [`ready`] announces it.
const ME: u64 = 99;
/// A foreign bot's channel while both bots run ([`OWN`] is this bot's).
const FOREIGN: u64 = 8;

fn settings(pairs: &[(&str, &str)]) -> Settings {
    fake::log_sink();
    let map: HashMap<String, String> = pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    let dir = tempfile::tempdir().unwrap();
    config::load(&dir.path().join("config.toml"), move |key: &str| {
        map.get(key).cloned()
    })
    .unwrap()
}

fn spacing(timing: &Timing) -> (Duration, Duration, Duration) {
    (timing.interval, timing.global_interval, timing.http_timeout)
}

/// A bot wired on a temp `bot.db` behind `fake`.
fn bot(fake: &Arc<Fake>, pairs: &[(&str, &str)]) -> (Scratch, Arc<Bot>) {
    let (dir, bot, _jobs) = wired(fake, pairs);
    (dir, bot)
}

/// [`bot`] and the jobs dispatch queues; a restart's spawn fails, so the bot keeps running.
fn wired(fake: &Arc<Fake>, pairs: &[(&str, &str)]) -> (Scratch, Arc<Bot>, UnboundedReceiver<Job>) {
    let refuse: Spawn = Box::new(|_| Err(io::Error::other("tests spawn no successor")));
    assembled(fake, pairs, refuse)
}

/// [`wired`] with `spawn` standing in for the successor launch.
fn assembled(
    fake: &Arc<Fake>,
    pairs: &[(&str, &str)],
    spawn: Spawn,
) -> (Scratch, Arc<Bot>, UnboundedReceiver<Job>) {
    let dir = Scratch::new();
    let (bot, jobs) = Bot::assemble(
        BootSettings::from_settings(&settings(pairs)),
        &dir.path().join("bot.db"),
        fake.clone(),
        fake::redactor(),
        spawn,
    )
    .unwrap();
    (dir, bot, jobs)
}

fn db(dir: &std::path::Path) -> Connection {
    store::open(&dir.join("bot.db"), &[bot::MIGRATIONS]).unwrap()
}

fn since_epoch() -> Duration {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap()
}

fn now_ms() -> u64 {
    u64::try_from(since_epoch().as_millis()).unwrap()
}

/// The snowflake of unix millisecond `ms`.
fn snow_at(ms: u64) -> u64 {
    (ms - DISCORD_EPOCH_MS) << 22
}

/// A snowflake `days` old.
fn snow(days: u64) -> u64 {
    snow_at(now_ms() - days * DAY_MS)
}

fn thread(id: u64, last_message: Option<u64>) -> ThreadInfo {
    ThreadInfo {
        id: Id::new(id),
        last_message: last_message.map(Id::new),
    }
}

/// Polls `done` on the (paused) tokio clock, up to 10 s.
async fn until(done: impl Fn() -> bool) {
    for _ in 0..1000 {
        if done() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("condition never held");
}

#[test]
fn unset_settings_take_the_defaults() {
    let boot = BootSettings::from_settings(&settings(&[]));
    assert_eq!(boot.token, "");
    assert_eq!((boot.channel, boot.owner), (None, None));
    assert!(!boot.reply_delete_button);
    assert!(boot.clear_on_start);
    assert!(!boot.show_tool_consoles);
    assert_eq!(boot.idle_days, 3);
    assert_eq!(boot.backend, "claude"); // owner, 2026-10-24
    assert_eq!(
        spacing(&boot.timing),
        (
            Duration::from_secs(1),
            Duration::from_millis(250),
            Duration::from_secs(30)
        )
    );
    assert_eq!(boot.timing.backoff, Timing::default().backoff);
    assert_eq!(boot.timing.max_attempts, 25);
}

/// A backend key or label in any case;
/// unset or unknown is Claude.
#[test]
fn the_backend_setting_resolves_keys_and_labels() {
    for (raw, backend) in [
        ("claude", "claude"),
        (" Claude ", "claude"),
        ("HARNESS", "anvil"),
        ("anvil", "anvil"),
        ("bogus", "claude"),
        ("", "claude"),
    ] {
        let boot = BootSettings::from_settings(&settings(&[("SAENGHARNESS_BACKEND", raw)]));
        assert_eq!(boot.backend, backend, "{raw:?}");
    }
}

/// `config.example.toml` holds `""`: numbers keep their default, a bool reads false, so
/// `CLEAR_MAIN_CHANNEL_ON_START` is `"true"` there.
#[test]
fn empty_values_keep_number_defaults_but_bools_read_false() {
    let keys = [
        "DISCORD_EDIT_QUEUE_INTERVAL_S",
        "DISCORD_EDIT_QUEUE_GLOBAL_INTERVAL_S",
        "DISCORD_EDIT_HTTP_TIMEOUT_S",
        "THREAD_IDLE_DELETE_DAYS",
        "SAENGHARNESS_REPLY_DELETE_BUTTON",
        "CLEAR_MAIN_CHANNEL_ON_START",
        "SHOW_TOOL_CONSOLES",
    ];
    let pairs: Vec<(&str, &str)> = keys.iter().map(|key| (*key, "")).collect();
    let boot = BootSettings::from_settings(&settings(&pairs));
    assert_eq!(spacing(&boot.timing), spacing(&Timing::default()));
    assert_eq!(boot.idle_days, 3);
    assert!(!boot.reply_delete_button);
    assert!(!boot.clear_on_start);
    assert!(!boot.show_tool_consoles);
}

#[test]
fn edit_timing_is_floored_and_capped() {
    let boot = BootSettings::from_settings(&settings(&[
        ("DISCORD_EDIT_QUEUE_INTERVAL_S", "inf"),
        ("DISCORD_EDIT_QUEUE_GLOBAL_INTERVAL_S", "-1"),
        ("DISCORD_EDIT_HTTP_TIMEOUT_S", "0.5"),
    ]));
    assert_eq!(
        spacing(&boot.timing),
        (
            Duration::from_secs(86_400),
            Duration::ZERO,
            Duration::from_secs(1)
        )
    );
    let boot = BootSettings::from_settings(&settings(&[
        ("DISCORD_EDIT_QUEUE_INTERVAL_S", "nan"),
        ("DISCORD_EDIT_QUEUE_GLOBAL_INTERVAL_S", "0.1"),
        ("DISCORD_EDIT_HTTP_TIMEOUT_S", "45"),
    ]));
    assert_eq!(
        spacing(&boot.timing),
        (
            Duration::ZERO,
            Duration::from_millis(100),
            Duration::from_secs(45)
        )
    );
}

#[test]
fn flags_and_idle_days_are_read_and_clamped() {
    let boot = BootSettings::from_settings(&settings(&[
        ("DISCORD_BOT_TOKEN", "abc"),
        ("SAENGHARNESS_REPLY_DELETE_BUTTON", "on"),
        ("CLEAR_MAIN_CHANNEL_ON_START", "off"),
        ("SHOW_TOOL_CONSOLES", "1"),
        ("THREAD_IDLE_DELETE_DAYS", "0"),
    ]));
    assert_eq!(boot.token, "abc");
    assert!(boot.reply_delete_button);
    assert!(!boot.clear_on_start);
    assert!(boot.show_tool_consoles);
    assert_eq!(boot.idle_days, 1);
    let boot = BootSettings::from_settings(&settings(&[("THREAD_IDLE_DELETE_DAYS", "999")]));
    assert_eq!(boot.idle_days, 365);
}

/// An id is read only when it is all ASCII digits.
#[test]
fn ids_are_ascii_digits_only() {
    let id = |raw: &str| snowflake::<ChannelMarker>(raw).map(Id::get);
    assert_eq!(id("123"), Some(123));
    for raw in [
        "",
        " 123",
        "123 ",
        "+5",
        "-5",
        "12a",
        "0",
        "99999999999999999999",
    ] {
        assert_eq!(id(raw), None, "{raw:?}");
    }
    let boot = BootSettings::from_settings(&settings(&[
        ("DISCORD_CHANNEL_ID", "42"),
        ("DISCORD_OWNER_ID", "x"),
    ]));
    assert_eq!(boot.channel.map(Id::get), Some(42));
    assert_eq!(boot.owner, None);
}

/// An empty token or the `PASTE_YOUR_BOT_TOKEN_HERE` placeholder stops boot.
#[test]
fn an_unset_or_placeholder_token_stops_boot() {
    for token in ["", "PASTE_YOUR_BOT_TOKEN_HERE"] {
        assert!(
            matches!(check_token(token), Err(BootError::NoToken)),
            "{token:?}"
        );
    }
    assert!(check_token("abc").is_ok());
}

/// All gateway intents minus members and presences.
#[test]
fn intents_are_all_but_members_and_presences() {
    let intents = intents();
    assert!(intents.contains(Intents::MESSAGE_CONTENT | Intents::GUILDS | Intents::GUILD_MESSAGES));
    assert!(!intents.intersects(Intents::GUILD_MEMBERS | Intents::GUILD_PRESENCES));
}

/// READY starts the outbox redelivery loop.
#[tokio::test(start_paused = true)]
async fn ready_delivers_what_the_outbox_holds() {
    let fake = Fake::new();
    let (_dir, bot) = bot(&fake, &[]);
    let chunks = ["hello".to_owned()];
    bot.outbox
        .enqueue("job-1", fake::channel(), &chunks)
        .unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(fake.lock().sent.is_empty());
    assert!(bot.on_ready(Id::new(ME)));
    until(|| !fake.lock().sent.is_empty()).await;
    assert_eq!(
        fake.lock().sent_contents(),
        [format!("{}hello", late_note())]
    );
}

/// A reconnect's READY reruns nothing.
#[tokio::test(start_paused = true)]
async fn only_the_first_ready_starts_the_background_work() {
    let fake = Fake::new();
    let (_dir, bot) = bot(&fake, &[]);
    assert!(bot.on_ready(Id::new(ME)));
    assert!(!bot.on_ready(Id::new(ME)));
}

/// READY purges the own channel, then posts the dashboard there; its id is stored for the next start.
#[tokio::test(start_paused = true)]
async fn ready_posts_the_dashboard_after_the_start_purge() {
    let fake = Fake::new();
    fake.lock().history.insert(fake::CHANNEL, vec![snow(0)]);
    let (dir, bot) = bot(&fake, &[OWN]);
    bot.handle(ready());
    let stored = || {
        db(dir.path())
            .query_row(
                "SELECT message_id FROM dashboard WHERE channel_id = 7",
                [],
                |row| row.get::<_, i64>(0),
            )
            .ok()
    };
    until(|| stored() == Some(1001)).await;
    let state = fake.lock();
    assert_eq!(state.order, ["delete", "send", "send"]);
    let (channel, posted) = &state.sent[0];
    assert_eq!(*channel, fake::CHANNEL);
    let title = format!("🎮 Saengharness Control Panel — {}", host_name());
    assert_eq!(posted.embeds[0].title, Some(title));
}

/// The dashboard 🔁 confirm: the click is
/// answered, then a successor spawns (`SHOW_TOOL_CONSOLES` passed on) with no restart marker,
/// so it purges the channel and posts a new dashboard.
#[tokio::test(start_paused = true)]
async fn the_dashboard_restart_hands_over_without_a_marker() {
    let fake = Fake::new();
    let spawn: Spawn = {
        let fake = fake.clone();
        Box::new(move |shown| {
            fake.lock()
                .order
                .push(if shown { "spawn shown" } else { "spawn" });
            Ok(())
        })
    };
    let (dir, bot, _jobs) = assembled(&fake, &[OWN, ("DISCORD_OWNER_ID", "42")], spawn);
    bot.handle(ready());
    until(|| fake.lock().sent.len() == 2).await;
    bot.handle(click(
        fake::CHANNEL,
        None,
        1001,
        "saengharness:main_dashboard:restart",
    ));
    until(|| fake.lock().sent.len() == 3).await;
    let confirm = fake.lock().sent[2]
        .1
        .components
        .iter()
        .flat_map(|component| match component {
            Component::ActionRow(row) => row.components.clone(),
            _ => Vec::new(),
        })
        .find_map(|component| match component {
            Component::Button(button) => button
                .custom_id
                .filter(|id| id.contains("restart_confirm:")),
            _ => None,
        })
        .expect("confirm button");
    bot.handle(click(fake::CHANNEL, None, 1003, &confirm));
    until(|| fake.lock().order.len() == 5).await;
    assert_eq!(fake.lock().order, ["send", "send", "send", "edit", "spawn"]);
    assert_eq!(
        consume_marker(&mut db(dir.path()), since_epoch().as_secs_f64()),
        None
    );
}

/// One resolver (AGENTS.md "UI state comes from one source"): the dashboard and a new thread's
/// name both show `BootSettings::backend`, the stored key `HARNESS` resolved.
#[tokio::test(start_paused = true)]
async fn the_dashboard_and_a_new_thread_show_the_resolved_backend() {
    let fake = Fake::new();
    let backend = ("SAENGHARNESS_BACKEND", "HARNESS");
    let (_dir, bot, mut jobs) = wired(&fake, &[OWN, ("DISCORD_OWNER_ID", "42"), backend]);
    bot.handle(ready());
    until(|| fake.lock().sent.len() == 2).await;
    // Owner 2026-11-11: plain text no longer opens a thread; an upload with the same caption does.
    let upload = json!([{
        "id": "2", "filename": "x.txt", "size": 1,
        "url": "https://cdn/x.txt", "proxy_url": "https://cdn/x.txt",
    }]);
    bot.handle(with_uploads(1, 7, 42, "fix the build", upload));
    let job = tokio::time::timeout(Duration::from_secs(10), jobs.recv()).await;
    assert!(job.unwrap().is_some());
    let state = fake.lock();
    let shown = state.sent[1].1.embeds[0]
        .description
        .clone()
        .unwrap_or_default();
    assert!(shown.starts_with("### ⚒️ สถานะปัจจุบัน: `Anvil`"), "{shown}");
    assert_eq!(
        state.opened_threads,
        [(fake::msg(1), "[fix the build][Anvil]".to_owned())]
    );
}

/// `!backend` stores the own channel's backend: the dashboard and the next thread's name read
/// that stored key, not the boot default (here `HARNESS`).
#[tokio::test(start_paused = true)]
async fn a_switched_backend_shows_on_the_dashboard_and_the_next_thread() {
    let fake = Fake::new();
    let dir = Scratch::new();
    let stored = dir.path().join("sessions").join("7");
    std::fs::create_dir_all(&stored).unwrap();
    std::fs::write(stored.join("backend.txt"), "claude").unwrap();
    let pairs = [
        OWN,
        ("DISCORD_OWNER_ID", "42"),
        ("SAENGHARNESS_BACKEND", "HARNESS"),
    ];
    let refuse: Spawn = Box::new(|_| Err(io::Error::other("tests spawn no successor")));
    let (bot, mut jobs) = Bot::assemble(
        BootSettings::from_settings(&settings(&pairs)),
        &dir.path().join("bot.db"),
        fake.clone(),
        fake::redactor(),
        refuse,
    )
    .unwrap();
    bot.handle(ready());
    until(|| fake.lock().sent.len() == 2).await;
    // Owner 2026-11-11: plain text no longer opens a thread; an upload with the same caption does.
    let upload = json!([{
        "id": "2", "filename": "x.txt", "size": 1,
        "url": "https://cdn/x.txt", "proxy_url": "https://cdn/x.txt",
    }]);
    bot.handle(with_uploads(1, 7, 42, "fix the build", upload));
    let job = tokio::time::timeout(Duration::from_secs(10), jobs.recv()).await;
    assert!(job.unwrap().is_some());
    let state = fake.lock();
    let shown = state.sent[1].1.embeds[0]
        .description
        .clone()
        .unwrap_or_default();
    assert!(shown.contains("สถานะปัจจุบัน: `Claude`"), "{shown}");
    assert_eq!(
        state.opened_threads,
        [(fake::msg(1), "[fix the build][Claude]".to_owned())]
    );
}

#[tokio::test(start_paused = true)]
async fn a_gateway_click_reaches_the_router() {
    let fake = Fake::new();
    let (_dir, bot) = bot(&fake, &[OWN, ("DISCORD_OWNER_ID", "42")]);
    bot.handle(delete_click());
    until(|| !fake.lock().deletes.is_empty()).await;
    assert_eq!(fake.lock().deletes, [901]);
}

/// The owner's ✖ on message 901 in the own channel, as the gateway delivers it.
fn delete_click() -> Event {
    click(fake::CHANNEL, None, 901, DELETE_CUSTOM_ID)
}

/// The owner's click on `custom_id` of bot message `message` in `channel`; in a thread the
/// interaction names its `parent`, as the gateway does.
fn click(channel: u64, parent: Option<u64>, message: u64, custom_id: &str) -> Event {
    interaction(click_raw(channel, parent, message, custom_id))
}

/// A select pick: `click` with `component_type` 3 and the picked values.
fn select(channel: u64, message: u64, custom_id: &str, values: &[&str]) -> Event {
    let mut raw = click_raw(channel, None, message, custom_id);
    raw["data"]["component_type"] = json!(3);
    raw["data"]["values"] = json!(values);
    interaction(raw)
}

fn interaction(raw: Value) -> Event {
    Event::InteractionCreate(Box::new(InteractionCreate(
        serde_json::from_value(raw).unwrap(),
    )))
}

fn click_raw(channel: u64, parent: Option<u64>, message: u64, custom_id: &str) -> Value {
    let mut raw = json!({
        "application_id": "1",
        "authorizing_integration_owners": {},
        "channel_id": channel.to_string(),
        "data": {"custom_id": custom_id, "component_type": 2},
        "id": "2",
        "member": {
            "deaf": false, "flags": 0, "mute": false, "roles": [],
            "user": {"id": "42", "username": "owner", "discriminator": "0"},
        },
        "message": {
            "attachments": [],
            "author": {"id": "1", "username": "bot", "discriminator": "0", "bot": true},
            "channel_id": channel.to_string(),
            "components": [],
            "content": "reply",
            "embeds": [],
            "id": message.to_string(),
            "mention_everyone": false,
            "mention_roles": [],
            "mentions": [],
            "pinned": false,
            "timestamp": "2026-10-21T00:00:00.000000+00:00",
            "tts": false,
            "type": 0,
        },
        "token": "token",
        "type": 3,
        "version": 1,
    });
    if let Some(parent) = parent {
        raw["channel"] =
            json!({"id": channel.to_string(), "type": 11, "parent_id": parent.to_string()});
    }
    raw
}

/// The owner's messages in the own channel and its threads
/// reach dispatch; another channel, a thread under it and another author do not.
#[tokio::test(start_paused = true)]
async fn gateway_messages_reach_dispatch_from_the_owner_in_the_own_channel_and_threads() {
    let fake = Fake::new();
    fake.lock().thread_parents.extend([(70, 7), (80, 8)]);
    let (_dir, bot) = bot(&fake, &[OWN, ("DISCORD_OWNER_ID", "42")]);
    bot.handle(ready());
    for (id, channel, author) in [(1, 8, 42), (2, 80, 42), (3, 7, 43), (4, 7, 42), (5, 70, 42)] {
        bot.handle(message(id, channel, author, "!research"));
    }
    until(|| replies(&fake).len() == 2).await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    let mut answered = replies(&fake);
    answered.sort();
    assert_eq!(
        answered,
        [(7, research().to_owned()), (70, research().to_owned())]
    );
}

/// The bot never answers itself; READY names it.
#[tokio::test(start_paused = true)]
async fn the_bots_own_messages_are_never_dispatched() {
    let fake = Fake::new();
    let (_dir, bot) = bot(&fake, &[OWN]);
    bot.handle(ready());
    bot.handle(message(1, 7, ME, "!research"));
    bot.handle(message(2, 7, 43, "!research"));
    until(|| !replies(&fake).is_empty()).await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(replies(&fake), [(7, research().to_owned())]);
}

/// A thread's parent is looked up once; THREAD_CREATE teaches one without a lookup; the own
/// channel needs none.
#[tokio::test(start_paused = true)]
async fn thread_parents_are_looked_up_once_and_learned_from_thread_create() {
    let fake = Fake::new();
    fake.lock().thread_parents.insert(70, 7);
    let (_dir, bot) = bot(&fake, &[OWN, ("DISCORD_OWNER_ID", "42")]);
    bot.handle(ready());
    bot.handle(thread_created(71, fake::CHANNEL));
    for (id, channel) in [(1, 70), (2, 70), (3, 71), (4, 7)] {
        let answered = replies(&fake).len() + 1;
        bot.handle(message(id, channel, 42, "!research"));
        until(|| replies(&fake).len() == answered).await;
    }
    assert_eq!(fake.lock().parent_lookups, [70]);
}

/// Owner 2026-11-11 (gate C): the own channel opens a thread from a folder path only; a plain-message
/// thread is gone. The path becomes the repo turn
/// and the thread is named `[<leaf>][backend]`.
#[tokio::test(start_paused = true)]
async fn a_folder_path_message_queues_its_job_in_a_new_thread() {
    let fake = Fake::new();
    let (_dir, bot, mut jobs) = wired(&fake, &[OWN, ("DISCORD_OWNER_ID", "42")]);
    bot.handle(ready());
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("app");
    std::fs::create_dir(&folder).unwrap();
    let path = folder.to_str().unwrap();
    bot.handle(message(1, 7, 42, path));
    let job = tokio::time::timeout(Duration::from_secs(10), jobs.recv()).await;
    assert_eq!(
        job.unwrap(),
        Some(Job {
            channel: Id::new(5001),
            prompt: repo_instruction_prompt(path),
            message: Some(fake::msg(1)),
            new_thread: true,
            repo: Some(std::path::PathBuf::from(path)),
            backend: None,
            kind: bot::dispatch::TurnKind::Owner,
        })
    );
    assert_eq!(
        fake.lock().opened_threads,
        [(fake::msg(1), "[app][Claude]".to_owned())]
    );
}

/// Owner 2026-11-11 (gate C): plain chat in the own channel is ignored — no thread, no job.
#[tokio::test(start_paused = true)]
async fn a_plain_message_in_the_own_channel_starts_nothing() {
    let fake = Fake::new();
    let (_dir, bot, mut jobs) = wired(&fake, &[OWN, ("DISCORD_OWNER_ID", "42")]);
    bot.handle(ready());
    bot.handle(message(1, 7, 42, "fix the build"));
    assert!(fake.lock().opened_threads.is_empty());
    assert!(jobs.try_recv().is_err());
}

/// An upload with no caption names the
/// thread after its file.
#[tokio::test(start_paused = true)]
async fn an_upload_names_its_thread_when_the_owner_typed_nothing() {
    let fake = Fake::new();
    let (_dir, bot, mut jobs) = wired(&fake, &[OWN, ("DISCORD_OWNER_ID", "42")]);
    bot.handle(ready());
    let upload = json!([{
        "id": "1", "filename": "report.pdf", "size": 10,
        "url": "https://cdn/report.pdf", "proxy_url": "https://cdn/report.pdf",
    }]);
    bot.handle(with_uploads(1, 7, 42, "", upload));
    let job = tokio::time::timeout(Duration::from_secs(10), jobs.recv()).await;
    assert!(job.unwrap().is_some_and(|job| job.new_thread));
    assert_eq!(
        fake.lock().opened_threads,
        [(fake::msg(1), "[report.pdf][Claude]".to_owned())]
    );
}

/// A card's turn is the owner's words; it starts a job in the card's
/// channel.
#[tokio::test(start_paused = true)]
async fn a_card_turn_becomes_a_job_in_its_channel() {
    let fake = Fake::new();
    let (_dir, bot, mut jobs) = wired(&fake, &[OWN, ("DISCORD_OWNER_ID", "42")]);
    bot.handle(ready());
    // The dashboard posts first.
    until(|| !fake.lock().sent.is_empty()).await;
    let card = followups_card(&[Chip {
        label: "Push".to_owned(),
        prompt: "push".to_owned(),
    }]);
    let posted = bot
        .cards
        .send(bot.queue.out(), fake::channel(), &card)
        .await
        .unwrap();
    let sent = fake.lock().sent.last().unwrap().1.clone();
    bot.router
        .click(Click {
            custom_id: "saengharness:followup:0".to_owned(),
            user: Some(Id::new(42)),
            channel: Some(fake::channel()),
            parent: None,
            interaction: fake::interaction(Some(fake::msg(posted.get()))),
            components: sent.components,
            v2: sent.v2,
            values: Vec::new(),
        })
        .await;
    let job = tokio::time::timeout(Duration::from_secs(10), jobs.recv()).await;
    assert_eq!(
        job.unwrap(),
        Some(Job {
            channel: fake::channel(),
            prompt: "push".to_owned(),
            message: None,
            new_thread: false,
            repo: None,
            backend: None,
            kind: bot::dispatch::TurnKind::Owner,
        })
    );
}

/// Coexistence (`bg:multi-machine`): the owner's prompts, commands and clicks in the foreign
/// bot's channel, in its old thread and in a thread it just opened get no Discord write and no
/// job; READY touches only the own channel. The same mix in the own channel and its thread
/// writes and starts jobs (the control).
#[tokio::test(start_paused = true)]
async fn a_foreign_bots_channel_and_threads_get_no_discord_write() {
    let fake = Fake::new();
    let (own_old, foreign_old, own_idle, foreign_idle) = (snow(1), snow(2), snow(10), snow(11));
    {
        let mut state = fake.lock();
        state
            .thread_parents
            .extend([(70, fake::CHANNEL), (80, FOREIGN)]);
        state
            .history
            .extend([(fake::CHANNEL, vec![own_old]), (FOREIGN, vec![foreign_old])]);
        state.threads.extend([
            (fake::CHANNEL, Ok(vec![thread(own_idle, None)])),
            (FOREIGN, Ok(vec![thread(foreign_idle, None)])),
        ]);
    }
    let (_dir, bot, mut jobs) = wired(&fake, &[OWN, ("DISCORD_OWNER_ID", "42")]);
    bot.handle(ready());
    bot.handle(thread_created(81, FOREIGN));
    for (channel, parent, base) in [
        (FOREIGN, None, 10),
        (80, Some(FOREIGN), 20),
        (81, Some(FOREIGN), 30),
    ] {
        for event in owner_mix(channel, parent, base) {
            bot.handle(event);
        }
    }
    tokio::time::sleep(Duration::from_secs(5)).await;
    let own_start = [
        format!("delete {own_old}"),
        format!("delete channel {own_idle}"),
        "send 7".to_owned(),
        "send 7".to_owned(),
    ];
    assert_eq!(writes(&fake), own_start);
    assert!(jobs.try_recv().is_err());

    for (channel, parent, base) in [(fake::CHANNEL, None, 100), (70, Some(fake::CHANNEL), 200)] {
        for event in owner_mix(channel, parent, base) {
            bot.handle(event);
        }
    }
    let mut started = Vec::new();
    for _ in 0..3 {
        let job = tokio::time::timeout(Duration::from_secs(10), jobs.recv()).await;
        started.push(job.unwrap().unwrap().channel.get());
    }
    started.sort_unstable();
    // Owner 2026-11-11 (gate C): the plain message in the own channel starts nothing; only the
    // `/agy` trigger there opens a thread.
    assert_eq!(started, [70, 70, 5001]);
    tokio::time::sleep(Duration::from_secs(5)).await;
    let control = [
        "ack",
        "ack",
        "delete 103",
        "delete 203",
        "send 7",
        "send 70",
        "thread on 101",
    ];
    let mut expected: Vec<String> = control
        .map(str::to_owned)
        .into_iter()
        .chain(own_start)
        .collect();
    expected.sort();
    assert_eq!(writes(&fake), expected);
}

/// The gateway's READY for the bot user [`ME`].
fn ready() -> Event {
    let raw = json!({
        "application": {"flags": 0, "id": "1"},
        "guilds": [],
        "resume_gateway_url": "wss://gateway.discord.gg",
        "session_id": "session",
        "user": {"discriminator": "0", "id": ME.to_string(), "mfa_enabled": false, "username": "bot"},
        "v": 10,
    });
    Event::Ready(serde_json::from_value(raw).unwrap())
}

/// Message `id` from `author` in `channel`, as the gateway delivers it.
fn message(id: u64, channel: u64, author: u64, content: &str) -> Event {
    with_uploads(id, channel, author, content, json!([]))
}

/// [`message`] carrying `attachments` (Discord attachment objects).
fn with_uploads(id: u64, channel: u64, author: u64, content: &str, attachments: Value) -> Event {
    let raw = json!({
        "attachments": attachments,
        "author": {"id": author.to_string(), "username": "user", "discriminator": "0"},
        "channel_id": channel.to_string(),
        "components": [],
        "content": content,
        "embeds": [],
        "id": id.to_string(),
        "mention_everyone": false,
        "mention_roles": [],
        "mentions": [],
        "pinned": false,
        "timestamp": "2026-10-21T00:00:00.000000+00:00",
        "tts": false,
        "type": 0,
    });
    Event::MessageCreate(Box::new(MessageCreate(
        serde_json::from_value(raw).unwrap(),
    )))
}

/// (channel, text) of every message sent but the dashboard (the one embed), in order.
fn replies(fake: &Fake) -> Vec<(u64, String)> {
    let state = fake.lock();
    let sent = state
        .sent
        .iter()
        .filter(|(_, message)| message.embeds.is_empty());
    sent.map(|(channel, message)| (*channel, message.content.clone()))
        .collect()
}

/// What the owner does in `channel` (a thread under `parent`): a plain prompt, an `/agy`
/// prompt, a retired command, then ✖ and a foreign gate button (`goal_ui.py:274`) on bot
/// messages `base + 3` and `base + 4`.
fn owner_mix(channel: u64, parent: Option<u64>, base: u64) -> [Event; 5] {
    [
        message(base, channel, 42, "fix the build"),
        message(base + 1, channel, 42, "/agy fix the build"),
        message(base + 2, channel, 42, "!research"),
        click(channel, parent, base + 3, DELETE_CUSTOM_ID),
        click(channel, parent, base + 4, "other:gate:3:0:approve"),
    ]
}

/// Every Discord write the fake took, one line each, sorted.
fn writes(fake: &Fake) -> Vec<String> {
    let state = fake.lock();
    let mut writes: Vec<String> = state
        .sent
        .iter()
        .map(|(channel, _)| format!("send {channel}"))
        .chain(
            state
                .edits
                .iter()
                .map(|(message, _)| format!("edit {message}")),
        )
        .chain(
            state
                .deletes
                .iter()
                .map(|message| format!("delete {message}")),
        )
        .chain(
            state
                .bulk_deletes
                .iter()
                .map(|ids| format!("bulk delete {ids:?}")),
        )
        .chain(
            state
                .deleted_channels
                .iter()
                .map(|channel| format!("delete channel {channel}")),
        )
        .chain(
            state
                .opened_threads
                .iter()
                .map(|(on, _)| format!("thread on {}", on.message)),
        )
        .chain((0..state.defers).map(|_| "ack".to_owned()))
        .chain(
            state
                .original_edits
                .iter()
                .map(|_| "edit original".to_owned()),
        )
        .collect();
    writes.sort();
    writes
}

/// The purge: young prefix in bulk, the rest one by one; exactly 14 days is young.
#[test]
fn the_purge_plan_bulks_the_young_prefix_and_singles_the_rest() {
    let now = now_ms();
    let id = |days: u64| Id::<MessageMarker>::new(snow_at(now - days * DAY_MS));
    let (young, old) = ([id(0), id(1), id(13)], [id(15), id(20)]);
    let page: Vec<_> = young.iter().chain(&old).copied().collect();
    assert_eq!(
        plan_purge(&page, now),
        [
            PurgeStep::Bulk(young.to_vec()),
            PurgeStep::Single(old[0]),
            PurgeStep::Single(old[1])
        ]
    );
    let single = [id(2), id(30)];
    assert_eq!(
        plan_purge(&single, now),
        [PurgeStep::Single(single[0]), PurgeStep::Single(single[1])]
    );
    let floor = snow_at(now - 14 * DAY_MS);
    let edge = [Id::new(floor + 1), Id::new(floor)];
    assert_eq!(plan_purge(&edge, now), [PurgeStep::Bulk(edge.to_vec())]);
    assert_eq!(plan_purge(&[], now), []);
}

/// The start purge bulk-deletes the whole own channel.
#[tokio::test(start_paused = true)]
async fn the_start_purge_empties_the_own_channel() {
    let fake = Fake::new();
    let (_dir, bot) = bot(&fake, &[OWN]);
    let (young, old) = (vec![snow(0), snow(1)], snow(20));
    fake.lock()
        .history
        .insert(fake::CHANNEL, [young.clone(), vec![old]].concat());
    assert_eq!(bot.clear_main_channel().await, None);
    let state = fake.lock();
    assert_eq!(state.bulk_deletes, [young]);
    assert_eq!(state.deletes, [old]);
    assert_eq!(state.order, ["bulk delete", "delete"]);
}

#[tokio::test(start_paused = true)]
async fn the_start_purge_pages_through_the_history() {
    let fake = Fake::new();
    let (_dir, bot) = bot(&fake, &[OWN]);
    let newest = snow(0);
    let young: Vec<u64> = (0..101).map(|n| newest - n).collect();
    let old = snow(30);
    fake.lock()
        .history
        .insert(fake::CHANNEL, [young.clone(), vec![old]].concat());
    let start = tokio::time::Instant::now();
    assert_eq!(bot.purge(fake::channel()).await, 102);
    assert!(start.elapsed() >= Duration::from_secs(1));
    let state = fake.lock();
    assert_eq!(state.bulk_deletes, [young[..100].to_vec()]);
    assert_eq!(state.deletes, [young[100], old]);
}

/// A failed delete stops the purge.
#[tokio::test(start_paused = true)]
async fn the_start_purge_stops_at_the_first_failed_delete() {
    let fake = Fake::new();
    let (_dir, bot) = bot(&fake, &[OWN]);
    {
        let mut state = fake.lock();
        let page = vec![snow(0), snow(1), snow(20), snow(30)];
        state.history.insert(fake::CHANNEL, page);
        state.delete_fail = Some(fake::http(403));
    }
    assert_eq!(bot.purge(fake::channel()).await, 2);
    let state = fake.lock();
    assert_eq!((state.bulk_deletes.len(), state.delete_attempts), (1, 1));
}

/// The purge is off without `CLEAR_MAIN_CHANNEL_ON_START` or a channel.
#[tokio::test(start_paused = true)]
async fn the_start_purge_needs_the_setting_and_a_channel() {
    for pairs in [&[OWN, ("CLEAR_MAIN_CHANNEL_ON_START", "off")][..], &[]] {
        let fake = Fake::new();
        let (_dir, bot) = bot(&fake, pairs);
        fake.lock().history.insert(fake::CHANNEL, vec![snow(0)]);
        assert_eq!(bot.clear_main_channel().await, None);
        assert_eq!(fake.lock().delete_attempts, 0, "{pairs:?}");
    }
}

/// A fresh marker keeps the channel and hands back the
/// dashboard message, once.
#[tokio::test(start_paused = true)]
async fn a_fresh_restart_marker_skips_the_start_purge_once() {
    let fake = Fake::new();
    let (dir, bot) = bot(&fake, &[OWN]);
    let message = snow(0);
    fake.lock().history.insert(fake::CHANNEL, vec![message]);
    let now = since_epoch().as_secs_f64();
    write_marker(&mut db(dir.path()), Some(Id::new(55)), "dashboard", now).unwrap();
    assert_eq!(bot.clear_main_channel().await, Some(Id::new(55)));
    assert_eq!(fake.lock().delete_attempts, 0);
    assert_eq!(bot.clear_main_channel().await, None);
    assert_eq!(fake.lock().deletes, [message]);
}

/// The restart marker is written, read once and consumed.
#[test]
fn the_restart_marker_round_trips_and_is_consumed() {
    let dir = tempfile::tempdir().unwrap();
    let mut conn = db(dir.path());
    write_marker(&mut conn, Some(Id::new(55)), "dashboard", 1000.0).unwrap();
    let marker = Marker {
        dashboard_message: Some(Id::new(55)),
        reason: "dashboard".to_owned(),
        at: 1000.0,
    };
    assert_eq!(consume_marker(&mut conn, 1000.5), Some(marker));
    assert_eq!(consume_marker(&mut conn, 1000.5), None);
    write_marker(&mut conn, None, "idle", 1000.0).unwrap();
    let marker = consume_marker(&mut conn, 1000.0).unwrap();
    assert_eq!(
        (marker.dashboard_message, marker.reason.as_str()),
        (None, "idle")
    );
}

/// A marker older than 600 s counts as none, and is gone.
#[test]
fn a_stale_restart_marker_is_dropped() {
    let dir = tempfile::tempdir().unwrap();
    let mut conn = db(dir.path());
    write_marker(&mut conn, None, "idle", 1000.0).unwrap();
    assert!(consume_marker(&mut conn, 1000.0 + MARKER_MAX_AGE_S).is_some());
    write_marker(&mut conn, None, "idle", 1000.0).unwrap();
    assert_eq!(consume_marker(&mut conn, 1001.0 + MARKER_MAX_AGE_S), None);
    assert_eq!(consume_marker(&mut conn, 1000.0), None);
}

/// An unreadable marker counts as none, and is gone.
#[test]
fn a_corrupt_restart_marker_is_dropped() {
    let dir = tempfile::tempdir().unwrap();
    let mut conn = db(dir.path());
    for body in ["not json", r#"{"reason": "idle"}"#, r#"{"at": "soon"}"#] {
        conn.execute(
            "INSERT OR REPLACE INTO restart_marker (id, body) VALUES (1, ?1)",
            [body],
        )
        .unwrap();
        assert_eq!(consume_marker(&mut conn, 0.0), None, "{body}");
        let left: i64 = conn
            .query_row("SELECT COUNT(*) FROM restart_marker", [], |row| row.get(0))
            .unwrap();
        assert_eq!(left, 0, "{body}");
    }
}

/// Idle counts from the last message, not creation;
/// exactly `days` old is not idle yet.
#[test]
fn idle_threads_go_by_their_last_message() {
    let now = now_ms();
    let at = |days: u64| snow_at(now - days * DAY_MS);
    let old_but_active = thread(at(10), Some(at(1)));
    let old_silent = thread(at(10) + 1, Some(at(5)));
    let old_empty = thread(at(4), None);
    let edge = thread(at(3), None);
    let new_empty = thread(at(1), None);
    let threads = [old_but_active, old_silent, old_empty, edge, new_empty];
    assert_eq!(
        idle_threads(&threads, now, 3),
        [old_silent.id, old_empty.id]
    );
}

/// Idle threads go; a failed delete is counted, not fatal.
#[tokio::test(start_paused = true)]
async fn the_idle_cleanup_deletes_idle_threads_and_counts_failures() {
    let fake = Fake::new();
    let (_dir, bot) = bot(&fake, &[OWN]);
    let (idle, refused, fresh) = (snow(10), snow(9), snow(0));
    {
        let mut state = fake.lock();
        let threads = [idle, refused, fresh].map(|id| thread(id, None)).to_vec();
        state.threads.insert(fake::CHANNEL, Ok(threads));
        state.delete_channel_fail.insert(refused, fake::http(403));
    }
    assert_eq!(bot.clean_idle_threads(fake::channel()).await, Some((1, 1)));
    assert_eq!(fake.lock().deleted_channels, [idle]);
    let down = Err(fake::transport("down"));
    fake.lock().threads.insert(fake::CHANNEL, down);
    assert_eq!(bot.clean_idle_threads(fake::channel()).await, None);
}

/// The cleanup runs at READY, then every 24 h.
#[tokio::test(start_paused = true)]
async fn the_idle_cleanup_runs_at_ready_and_every_24_h() {
    let fake = Fake::new();
    let (_dir, bot) = bot(&fake, &[OWN, ("CLEAR_MAIN_CHANNEL_ON_START", "off")]);
    let (first, second) = (snow(10), snow(10) - 1);
    let listed = |id| Ok(vec![thread(id, None)]);
    fake.lock().threads.insert(fake::CHANNEL, listed(first));
    assert!(bot.on_ready(Id::new(ME)));
    until(|| fake.lock().deleted_channels.len() == 1).await;
    fake.lock().threads.insert(fake::CHANNEL, listed(second));
    tokio::time::sleep(IDLE_CLEANUP_EVERY - Duration::from_secs(1)).await;
    assert_eq!(fake.lock().deleted_channels, [first]);
    until(|| fake.lock().deleted_channels.len() == 2).await;
    assert_eq!(fake.lock().deleted_channels, [first, second]);
}

/// The cleanup runs per new thread: a thread created under the
/// own channel does, a thread under another channel does not.
#[tokio::test(start_paused = true)]
async fn a_new_thread_under_the_own_channel_runs_the_idle_cleanup() {
    let fake = Fake::new();
    let (_dir, bot) = bot(&fake, &[OWN]);
    let idle = snow(10);
    fake.lock()
        .threads
        .insert(fake::CHANNEL, Ok(vec![thread(idle, None)]));
    bot.handle(thread_created(900, 8));
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(fake.lock().deleted_channels.is_empty());
    bot.handle(thread_created(900, fake::CHANNEL));
    until(|| !fake.lock().deleted_channels.is_empty()).await;
    assert_eq!(fake.lock().deleted_channels, [idle]);
}

fn thread_created(id: u64, parent: u64) -> Event {
    let raw = json!({"id": id.to_string(), "type": 11, "parent_id": parent.to_string()});
    Event::ThreadCreate(Box::new(ThreadCreate(serde_json::from_value(raw).unwrap())))
}

/// Records each restart step; the marker and the spawn fail on cue.
#[derive(Default)]
struct Ops {
    calls: Vec<&'static str>,
    marker: Option<(Option<Id<MessageMarker>>, String)>,
    marker_fails: bool,
    spawn_fails: bool,
}

impl RestartOps for Ops {
    fn write_marker(
        &mut self,
        dashboard: Option<Id<MessageMarker>>,
        reason: &str,
    ) -> Result<(), String> {
        self.calls.push("marker");
        self.marker = Some((dashboard, reason.to_owned()));
        if self.marker_fails {
            return Err("disk full".to_owned());
        }
        Ok(())
    }

    fn kill_children(&mut self) {
        self.calls.push("kill");
    }

    fn spawn(&mut self) -> io::Result<()> {
        self.calls.push("spawn");
        if self.spawn_fails {
            return Err(io::Error::other("no exe"));
        }
        Ok(())
    }

    fn release_lock(&mut self) {
        self.calls.push("release");
    }
}

/// The successor is spawned before this instance lets
/// go of the lock; the marker only when the channel is kept.
#[test]
fn a_restart_spawns_the_successor_before_releasing_the_lock() {
    let mut ops = Ops::default();
    restart(&mut ops, true, Some(Id::new(55)), "dashboard").unwrap();
    assert_eq!(ops.calls, ["marker", "kill", "spawn", "release"]);
    assert_eq!(
        ops.marker,
        Some((Some(Id::new(55)), "dashboard".to_owned()))
    );
    let mut ops = Ops::default();
    restart(&mut ops, false, None, "idle").unwrap();
    assert_eq!(ops.calls, ["kill", "spawn", "release"]);
}

/// A lost marker costs a purge, never the restart.
#[test]
fn a_lost_marker_still_restarts() {
    let mut ops = Ops {
        marker_fails: true,
        ..Ops::default()
    };
    restart(&mut ops, true, None, "dashboard").unwrap();
    assert_eq!(ops.calls, ["marker", "kill", "spawn", "release"]);
}

/// A failed spawn keeps the lock and the bot.
#[test]
fn a_failed_spawn_keeps_the_lock() {
    let mut ops = Ops {
        spawn_fails: true,
        ..Ops::default()
    };
    assert!(restart(&mut ops, false, None, "idle").is_err());
    assert_eq!(ops.calls, ["kill", "spawn"]);
}

#[test]
fn the_successor_gets_own_args_and_the_old_pid() {
    let args = |raw: &[&str]| raw.iter().map(OsString::from).collect::<Vec<_>>();
    let expected = args(&["--config", "c.toml", "--wait-pid", "42"]);
    assert_eq!(relaunch_args(args(&["--config", "c.toml"]), 42), expected);
    let again = args(&["--wait-pid", "7", "--config", "c.toml", "--wait-pid=8"]);
    assert_eq!(relaunch_args(again, 42), expected);
}

/// M9.8 (Open 24): a visible console the bot owns alone (startup task, Explorer double-click:
/// Windows Terminal hosts it, SW_HIDE cannot reach it) relaunches once windowless; a console
/// shared with the owner's terminal, a windowless one, debug mode or a relaunched run stays.
#[test]
fn only_a_visible_console_of_its_own_relaunches_once() {
    assert!(needs_hidden_relaunch(true, 1, false, false));
    assert!(
        !needs_hidden_relaunch(true, 2, false, false),
        "shared with a terminal"
    );
    assert!(
        !needs_hidden_relaunch(true, 0, false, false),
        "count unknown"
    );
    assert!(
        !needs_hidden_relaunch(false, 1, false, false),
        "CREATE_NO_WINDOW console"
    );
    assert!(!needs_hidden_relaunch(false, 0, false, false), "no console");
    assert!(
        !needs_hidden_relaunch(true, 1, true, false),
        "show_tool_consoles"
    );
    assert!(
        !needs_hidden_relaunch(true, 1, false, true),
        "already relaunched"
    );
}

/// The hidden relaunch keeps the owner's args and adds the marker once; never `--wait-pid`
/// (the parent exits at once and holds no lock yet).
#[test]
fn the_hidden_relaunch_argv_keeps_args_and_adds_the_marker_once() {
    let args = |raw: &[&str]| raw.iter().map(OsString::from).collect::<Vec<_>>();
    let expected = args(&["--config", "c.toml", HIDDEN_ARG]);
    assert_eq!(
        hidden_relaunch_args(args(&["--config", "c.toml"])),
        expected
    );
    assert_eq!(
        hidden_relaunch_args(args(&[HIDDEN_ARG, "--config", "c.toml"])),
        expected
    );
}

/// The relaunch spawns once with the marked argv and tells `main` to exit; a skip never spawns;
/// a failed spawn keeps the bot running in the visible console.
#[test]
fn the_hidden_relaunch_spawns_only_when_needed_and_survives_a_failed_spawn() {
    let args = || vec![OsString::from("--config"), OsString::from("c.toml")];
    let mut seen = Vec::new();
    assert!(relaunch_hidden_with(
        (true, 1),
        false,
        false,
        args(),
        &mut |a| {
            seen = a;
            Ok(())
        }
    ));
    assert_eq!(seen.last(), Some(&OsString::from(HIDDEN_ARG)));
    assert!(!relaunch_hidden_with(
        (true, 2),
        false,
        false,
        args(),
        &mut |_| { panic!("a shared console never spawns") }
    ));
    assert!(!relaunch_hidden_with(
        (true, 1),
        false,
        false,
        args(),
        &mut |_| { Err(io::Error::other("denied")) }
    ));
}

#[tokio::test(start_paused = true)]
async fn the_successor_waits_for_the_old_pid_then_gives_up() {
    let polls = AtomicUsize::new(0);
    let alive = |_pid| polls.fetch_add(1, Ordering::SeqCst) < 3;
    let (timeout, poll) = (Duration::from_secs(30), Duration::from_millis(100));
    assert!(wait_for_exit(42, alive, timeout, poll).await);
    assert_eq!(polls.load(Ordering::SeqCst), 4);
    let start = tokio::time::Instant::now();
    assert!(!wait_for_exit(42, |_| true, timeout, poll).await);
    assert!(start.elapsed() >= timeout);
}

/// Never DETACHED_PROCESS: Win32 ignores CREATE_NO_WINDOW with it, the console-less successor
/// `AllocConsole`s, and Windows 11 showed that console in a Windows Terminal window (live L2.7).
#[test]
fn the_successor_gets_a_console_of_its_own_windowless_unless_shown() {
    const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    assert_eq!(
        format!("{:#x}", successor_flags(false)),
        format!("{:#x}", CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP)
    );
    assert_eq!(
        format!("{:#x}", successor_flags(true)),
        format!("{:#x}", CREATE_NEW_CONSOLE | CREATE_NEW_PROCESS_GROUP)
    );
}

/// Answers every job with a fixed text.
struct Fixed;

impl bot::jobs::RunBackend for Fixed {
    fn run(&self, _backend: &str, _prompt: &str, _channel_id: u64, _job_id: &str) -> String {
        "fixed answer".into()
    }
}

fn wiring() -> bot::lifecycle::Wiring {
    bot::lifecycle::Wiring {
        backend: Box::new(|_| Arc::new(Fixed)),
        commands: None,
        loops: Vec::new(),
    }
}

/// Boot opens bot.db stores only once it holds the lock and has a token: the wiring is a
/// deferred builder, never called when boot stops early (the tray order).
#[tokio::test]
async fn boot_without_a_token_never_builds_the_wiring() {
    let dir = tempfile::tempdir().unwrap();
    let paths = common::paths::Paths::new(&dir.path().join("config.toml"), None);
    let built = Arc::new(AtomicUsize::new(0));
    let flag = built.clone();
    let build: bot::lifecycle::BuildWiring = Box::new(move || {
        flag.fetch_add(1, Ordering::SeqCst);
        Ok(wiring())
    });
    // Autostart off: the default is on and would register this test exe as the logon task.
    let off = settings(&[("SAENGHARNESS_AUTOSTART", "false")]);
    let booted = bot::lifecycle::run_with(&off, &paths, None, Some(build)).await;
    assert!(matches!(booted, Err(BootError::NoToken)), "{booted:?}");
    assert_eq!(built.load(Ordering::SeqCst), 0);
}

/// [`assembled`] with the job consumer wired to [`Fixed`].
fn with_jobs(
    fake: &Arc<Fake>,
    pairs: &[(&str, &str)],
) -> (Scratch, Arc<Bot>, UnboundedReceiver<Job>) {
    let dir = Scratch::new();
    let refuse: Spawn = Box::new(|_| Err(io::Error::other("tests spawn no successor")));
    let (bot, jobs) = Bot::assemble_with(
        BootSettings::from_settings(&settings(pairs)),
        &dir.path().join("bot.db"),
        fake.clone(),
        fake::redactor(),
        refuse,
        Some(wiring()),
    )
    .unwrap();
    (dir, bot, jobs)
}

#[tokio::test]
async fn ready_recovers_pending_jobs() {
    use bot::session::pending::{Marker as Pending, Pending as Store};
    let fake = Fake::new();
    let (dir, bot, _jobs) = with_jobs(&fake, &[OWN]);
    let out = dir.path().join("deadbeef.out");
    std::fs::write(&out, "left behind").unwrap();
    let marker = Pending {
        job_id: "deadbeef".into(),
        channel_id: 42,
        backend: "anvil".into(),
        prompt: "old".into(),
        message_id: None,
        connecting_message_id: None,
        output_file: out.to_string_lossy().into_owned(),
        error_file: dir
            .path()
            .join("deadbeef.err")
            .to_string_lossy()
            .into_owned(),
        pid: None,
        cli_image: None,
        started_at: 0.0,
        kind: bot::dispatch::TurnKind::Owner,
    };
    Store::new(db(dir.path())).write(&marker).unwrap();
    assert!(bot.on_ready(Id::new(ME)));
    until(|| Store::new(db(dir.path())).load_all().is_empty()).await;
    let transcript = bot.shared.sessions.load_transcript(42);
    assert_eq!(transcript[0].result, "left behind");
}

#[tokio::test]
async fn an_owner_message_runs_on_the_wired_backend() {
    let fake = Fake::new();
    let (_dir, bot, rx) = with_jobs(&fake, &[OWN, ("DISCORD_OWNER_ID", "42")]);
    let jobs = bot.jobs.clone().expect("consumer wired");
    tokio::spawn(jobs.run_loop(rx));
    bot.handle(ready());
    let upload = json!([{
        "id": "2", "filename": "x.txt", "size": 1,
        "url": "https://cdn/x.txt", "proxy_url": "https://cdn/x.txt",
    }]);
    bot.handle(with_uploads(1, 7, 42, "fix the build", upload));
    until(|| {
        let sent = fake.lock().sent_contents();
        sent.iter().any(|s| s.ends_with("fixed answer"))
    })
    .await;
}

/// docs/git-guard.md: the first scan of a clone whose hooks are off posts the alert to the main
/// channel.
#[tokio::test]
async fn a_git_guard_alert_reaches_the_main_channel() {
    let repo = tempfile::tempdir().unwrap();
    let init = std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(repo.path())
        .status()
        .unwrap();
    assert!(init.success());
    let fake = Fake::new();
    let path = repo.path().to_string_lossy().into_owned();
    let guard = (
        common::config::keys::SAENGHARNESS_GUARD_REPO.name,
        path.as_str(),
    );
    let (_dir, bot) = bot(&fake, &[OWN, guard]);
    assert!(bot.on_ready(Id::new(ME)));
    until(|| {
        replies(&fake)
            .iter()
            .any(|(channel, text)| *channel == fake::CHANNEL && text.contains("[hooks_path]"))
    })
    .await;
}

/// docs/health-report.md: boot failures reach the main channel at READY; the 📋 button reads the
/// wired report.
#[tokio::test]
async fn the_health_report_posts_boot_failures_and_backs_the_report_button() {
    let fake = Fake::new();
    let (dir, bot) = bot(&fake, &[OWN, ("DISCORD_OWNER_ID", "42")]);
    let db = dir.path().join("bot.db");
    let probe = bot::capabilities::Probe {
        token: String::new(),
        owner_set: true,
        data_dirs: vec![dir.path().to_path_buf()],
        backend: "anvil".into(),
        cli: Box::new(|_| true),
        free: |_| Ok(u64::MAX),
    };
    bot.wire_health_report(Arc::new(probe), &db);
    // One repo turn in the window so the report asks every per-repo source.
    let now = since_epoch().as_secs() as i64;
    Connection::open(&db)
        .unwrap()
        .execute(
            "INSERT INTO registry_turns (job_id, channel_id, repo_key, status, ts, prompt, result,
             is_new_thread, followup_attempt, repo_map_chars, carryover_chars, memory_chars,
             usable_for_instruction, signature, created_at, updated_at)
             VALUES ('j1', 7, 'repo', 'done', ?1, 'p', 'r', 0, 0, 0, 0, 0, 1, 's', 0, 0)",
            [now - 60],
        )
        .unwrap();
    assert!(bot.on_ready(Id::new(ME)));
    until(|| {
        fake.lock()
            .sent_contents()
            .iter()
            .any(|text| text.contains("health check") && text.contains("token"))
    })
    .await;
    let before = fake.lock().sent_contents().len();
    let report = format!("saengharness:{}:daily_report", bot::dashboard::KIND);
    bot.handle(click(fake::CHANNEL, None, 901, &report));
    until(|| fake.lock().sent_contents().len() > before).await;
}

/// docs/update.md: a staged `.new` drains (notice, new jobs park), an idle tick swaps and tries the
/// restart (refused here: parked jobs start on this exe); a swap that fails is not retried for the
/// same build; a `.new` deleted while draining cancels it.
#[tokio::test]
async fn the_update_tick_drains_swaps_and_cancels() {
    use bot::update::{Queue, Tick, old, staged};
    let fake = Fake::new();
    let (dir, bot, _rx) = with_jobs(&fake, &[OWN]);
    let jobs = bot.jobs.clone().expect("consumer wired");
    let queue = Arc::new(Queue::new(db(dir.path())));
    let exe = dir.path().join("saengharness.exe");
    std::fs::write(&exe, "v1").unwrap();
    let mut tick = Tick::new(0);

    assert!(!bot.update_tick(&exe, &queue, &jobs, &mut tick, 0.0).await);
    assert!(!jobs.draining(), "nothing staged");
    std::fs::write(staged(&exe), "v2").unwrap();
    // The outbox / edit queue may be busy for a tick: drain begins regardless.
    assert!(!bot.update_tick(&exe, &queue, &jobs, &mut tick, 1.0).await);
    assert!(jobs.draining());
    until(|| {
        replies(&fake)
            .iter()
            .any(|(_, t)| t.contains("saengharness.exe.new"))
    })
    .await;
    jobs.start(
        Job {
            channel: Id::new(42),
            prompt: "later".into(),
            message: None,
            new_thread: false,
            repo: None,
            backend: None,
            kind: bot::dispatch::TurnKind::Owner,
        },
        0,
    );
    assert!(!jobs.is_running(42), "parked, not running");
    // Idle -> swap; the restart is refused (tests spawn nothing): the parked job runs here.
    for at in 2..200 {
        bot.update_tick(&exe, &queue, &jobs, &mut tick, f64::from(at))
            .await;
        if !jobs.draining() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(!jobs.draining());
    assert_eq!(std::fs::read_to_string(&exe).unwrap(), "v2");
    assert_eq!(std::fs::read_to_string(old(&exe)).unwrap(), "v1");

    // A swap that fails: `.old` is a directory, so the leftover delete errors.
    std::fs::remove_file(old(&exe)).unwrap();
    std::fs::create_dir(old(&exe)).unwrap();
    std::fs::write(staged(&exe), "v3").unwrap();
    let mut tick = Tick::new(jobs.started_total());
    for at in 300..500 {
        bot.update_tick(&exe, &queue, &jobs, &mut tick, f64::from(at))
            .await;
        if tick.failed.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(tick.failed.is_some(), "swap failure recorded");
    assert!(!jobs.draining());
    assert_eq!(std::fs::read_to_string(&exe).unwrap(), "v2");
    until(|| replies(&fake).iter().any(|(_, t)| t.contains("⚠️"))).await;
    bot.update_tick(&exe, &queue, &jobs, &mut tick, 600.0).await;
    assert!(!jobs.draining(), "the failed build is not retried");

    // Drain, then `.new` deleted by hand: cancelled. Still draining past 30 min warns once.
    std::fs::remove_file(staged(&exe)).unwrap();
    std::fs::write(staged(&exe), "v4").unwrap();
    let mut tick = Tick::new(jobs.started_total());
    tick.phase = bot::update::Phase::Draining {
        since: 0.0,
        warned: 0.0,
    };
    tick.started = u64::MAX; // `job-started` = busy this tick
    bot.update_tick(&exe, &queue, &jobs, &mut tick, 3600.0)
        .await;
    assert_eq!(
        tick.phase,
        bot::update::Phase::Draining {
            since: 0.0,
            warned: 3600.0
        }
    );
    jobs.begin_drain(queue.clone());
    std::fs::remove_file(staged(&exe)).unwrap();
    bot.update_tick(&exe, &queue, &jobs, &mut tick, 3601.0)
        .await;
    assert_eq!(tick.phase, bot::update::Phase::Normal);
    assert!(!jobs.draining());
}

/// Owner 2026-11-18: the draining notice names both versions (an unrunnable `.new` reads `?`)
/// and is stored; the successor deletes it and says which version it runs now, once.
#[tokio::test]
async fn the_draining_notice_names_versions_and_the_successor_replaces_it() {
    use bot::update::{Queue, Tick, staged};
    let fake = Fake::new();
    let (dir, bot, _rx) = with_jobs(&fake, &[OWN]);
    let jobs = bot.jobs.clone().expect("consumer wired");
    let queue = Arc::new(Queue::new(db(dir.path())));
    let exe = dir.path().join("saengharness.exe");
    std::fs::write(&exe, "v1").unwrap();
    std::fs::write(staged(&exe), "not an exe").unwrap();
    let mut tick = Tick::new(0);
    bot.update_tick(&exe, &queue, &jobs, &mut tick, 1.0).await;
    until(|| replies(&fake).iter().any(|(_, t)| t.contains("➡️"))).await;
    let (posted, text) = {
        let state = fake.lock();
        let i = state
            .sent
            .iter()
            .position(|(_, m)| m.content.contains("➡️"))
            .unwrap();
        (1001 + i as u64, state.sent[i].1.content.clone())
    };
    assert!(
        text.contains(&format!("`{}` ➡️ `?`", bot::VERSION)),
        "{text}"
    );
    let notice = queue.take_notice().unwrap().expect("stored");
    assert_eq!(notice.message.message.get(), posted);
    assert_eq!(
        (notice.from.as_str(), notice.to.as_str()),
        (bot::VERSION, "?")
    );
    queue.save_notice(&notice).unwrap();
    // The successor.
    bot.announce_update(&queue, "v2099.01.01.000000").await;
    {
        let state = fake.lock();
        assert_eq!(state.deletes, vec![posted]);
        let last = &state.sent.last().unwrap().1.content;
        assert!(last.contains("`v2099.01.01.000000`"), "{last}");
        assert!(last.contains(&format!("`{}`", bot::VERSION)), "{last}");
    }
    let sent = fake.lock().sent.len();
    bot.announce_update(&queue, "v2099.01.01.000000").await;
    assert_eq!(fake.lock().sent.len(), sent, "a plain boot says nothing");
}

/// A restart that keeps the channel writes the marker first; a failed spawn leaves it for the
/// next boot and keeps this instance.
#[tokio::test]
async fn a_failed_restart_keeping_the_channel_leaves_its_marker() {
    let fake = Fake::new();
    let (dir, bot) = bot(&fake, &[OWN]);
    assert!(bot.restart_now(true, Some(Id::new(55)), "test").is_err());
    let marker = consume_marker(&mut db(dir.path()), since_epoch().as_secs_f64()).expect("marker");
    assert_eq!(marker.dashboard_message, Some(Id::new(55)));
    assert_eq!(marker.reason, "test");
}

/// 🤖 select on the dashboard stores the main channel's backend through the panel's setter
/// and repaints.
#[tokio::test]
async fn the_dashboard_backend_select_stores_the_pick() {
    let fake = Fake::new();
    let (_dir, bot) = bot(&fake, &[OWN, ("DISCORD_OWNER_ID", "42")]);
    assert!(bot.on_ready(Id::new(ME)));
    until(|| !fake.lock().sent.is_empty()).await;
    let defers = fake.lock().defers;
    let pick = format!("saengharness:{}:backend", bot::dashboard::KIND);
    bot.handle(select(fake::CHANNEL, 901, &pick, &["claude"]));
    until(|| fake.lock().defers > defers).await;
    until(|| bot.shared.sessions.get_backend(fake::CHANNEL) == "claude").await;
}

/// With the job consumer wired: the idle cleanup asks the jobs whether a thread is running
/// (none is, so the idle one goes) and a reaction reaches feedback through the jobs' feed
/// without a reply.
#[tokio::test]
async fn a_wired_bot_cleans_idle_threads_and_takes_reactions() {
    use twilight_model::channel::message::EmojiReactionType;
    use twilight_model::gateway::GatewayReaction;
    use twilight_model::gateway::payload::incoming::ReactionAdd;
    let fake = Fake::new();
    let (_dir, bot, _jobs) = with_jobs(&fake, &[OWN, ("DISCORD_OWNER_ID", "42")]);
    let idle = snow(10);
    fake.lock()
        .threads
        .insert(fake::CHANNEL, Ok(vec![thread(idle, None)]));
    assert_eq!(bot.clean_idle_threads(fake::channel()).await, Some((1, 0)));
    assert_eq!(fake.lock().deleted_channels, [idle]);
    bot.handle(Event::ReactionAdd(Box::new(ReactionAdd(GatewayReaction {
        burst: false,
        burst_colors: Vec::new(),
        channel_id: fake::channel(),
        emoji: EmojiReactionType::Unicode {
            name: "👍".into()
        },
        guild_id: None,
        member: None,
        message_author_id: None,
        message_id: Id::new(111),
        user_id: Id::new(42),
    }))));
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(fake.lock().sent.is_empty(), "feedback never replies");
}

/// With the job consumer wired: the dashboard shows the idle restart field, and the idle monitor
/// ticks.
#[tokio::test(start_paused = true)]
async fn a_wired_bot_runs_the_idle_monitor() {
    let fake = Fake::new();
    let idle = (
        common::config::keys::SAENGHARNESS_IDLE_RESTART_MIN.name,
        "30",
    );
    let (dir, bot, _jobs) = with_jobs(&fake, &[OWN, idle]);
    let db = dir.path().join("bot.db");
    let probe = bot::capabilities::Probe {
        token: "token".into(),
        owner_set: true,
        data_dirs: vec![dir.path().to_path_buf()],
        backend: "anvil".into(),
        cli: Box::new(|_| true),
        free: |_| Ok(u64::MAX),
    };
    bot.wire_health_report(Arc::new(probe), &db);
    assert!(bot.on_ready(Id::new(ME)));
    until(|| {
        fake.lock().sent.iter().any(|(_, message)| {
            message
                .embeds
                .iter()
                .flat_map(|embed| &embed.fields)
                .any(|field| field.name.contains("dle restart"))
        })
    })
    .await;
    tokio::time::sleep(Duration::from_secs(61)).await;
}

/// [`Fixed`] that also owns a gate store.
struct Gated(Arc<bot::gate::GateStore>);

impl bot::jobs::RunBackend for Gated {
    fn run(&self, backend: &str, prompt: &str, channel_id: u64, job_id: &str) -> String {
        Fixed.run(backend, prompt, channel_id, job_id)
    }
    fn gates(&self) -> Option<Arc<bot::gate::GateStore>> {
        Some(self.0.clone())
    }
}

/// An open gate older than `SAENGHARNESS_GATE_REMIND_HOURS` gets one reminder in the main
/// channel once the bot is READY.
#[tokio::test]
async fn a_stale_gate_is_reminded_in_the_main_channel() {
    let fake = Fake::new();
    let dir = Scratch::new();
    let db = dir.path().join("bot.db");
    let gates = Arc::new(bot::gate::GateStore::new(
        store::open(&db, &[bot::MIGRATIONS]).unwrap(),
    ));
    gates.open("repo", 70, "ship it?", &[], "", "").unwrap();
    Connection::open(&db)
        .unwrap()
        .execute("UPDATE gates SET created_at = 0", [])
        .unwrap();
    let backend: Arc<dyn bot::jobs::RunBackend> = Arc::new(Gated(gates));
    let wiring = bot::lifecycle::Wiring {
        backend: Box::new(move |_| backend.clone()),
        commands: None,
        loops: Vec::new(),
    };
    let refuse: Spawn = Box::new(|_| Err(io::Error::other("tests spawn no successor")));
    let hours = (bot::gate_card::REMIND_HOURS_KEY.name, "1");
    let (bot, _jobs) = Bot::assemble_with(
        BootSettings::from_settings(&settings(&[OWN, hours])),
        &db,
        fake.clone(),
        fake::redactor(),
        refuse,
        Some(wiring),
    )
    .unwrap();
    assert!(bot.on_ready(Id::new(ME)));
    until(|| {
        fake.lock()
            .sent
            .iter()
            .any(|(channel, m)| *channel == fake::CHANNEL && m.content.contains("ship it?"))
    })
    .await;
}

/// `git -C dir args`; asserts success, returns trimmed stdout.
fn git(dir: &std::path::Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

/// `SAENGHARNESS_SYNC_REPO` set: READY starts state sync, which pushes the bot.db export to the
/// sync repo's private remote.
#[tokio::test(flavor = "multi_thread")]
async fn ready_starts_state_sync_into_the_sync_repo() {
    let root = tempfile::tempdir().unwrap();
    let origin = root.path().join("origin.git");
    std::fs::create_dir_all(&origin).unwrap();
    git(&origin, &["init", "--bare", "-q", "-b", "main"]);
    let work = root.path().join("sync");
    git(
        root.path(),
        &[
            "clone",
            "-q",
            origin.to_str().unwrap(),
            work.to_str().unwrap(),
        ],
    );
    git(&work, &["config", "user.email", "bot@example.invalid"]);
    git(&work, &["config", "user.name", "Saengharness"]);
    git(&work, &["checkout", "-q", "-B", "main"]);
    let fake = Fake::new();
    let repo = work.to_string_lossy().into_owned();
    let sync = (bot::state_sync::REPO_KEY.name, repo.as_str());
    let (_dir, bot) = bot(&fake, &[OWN, sync]);
    assert!(bot.on_ready(Id::new(ME)));
    until(|| {
        std::process::Command::new("git")
            .arg("-C")
            .arg(&origin)
            .args(["rev-parse", "--verify", "-q", "main"])
            .status()
            .is_ok_and(|status| status.success())
    })
    .await;
}

/// A new thread's name binds its backend for the job consumer; a deleted thread closes its open
/// gates; an event the bot does not route changes nothing.
#[tokio::test]
async fn thread_events_note_names_and_close_gates() {
    let fake = Fake::new();
    let dir = Scratch::new();
    let db = dir.path().join("bot.db");
    let gates = Arc::new(bot::gate::GateStore::new(
        store::open(&db, &[bot::MIGRATIONS]).unwrap(),
    ));
    gates.open("repo", 70, "ship it?", &[], "", "").unwrap();
    let backend: Arc<dyn bot::jobs::RunBackend> = Arc::new(Gated(gates.clone()));
    let wiring = bot::lifecycle::Wiring {
        backend: Box::new(move |_| backend.clone()),
        commands: None,
        loops: Vec::new(),
    };
    let refuse: Spawn = Box::new(|_| Err(io::Error::other("tests spawn no successor")));
    let (bot, _jobs) = Bot::assemble_with(
        BootSettings::from_settings(&settings(&[OWN])),
        &db,
        fake.clone(),
        fake::redactor(),
        refuse,
        Some(wiring),
    )
    .unwrap();

    let raw = json!({"id": "71", "type": 11, "parent_id": "7", "name": "[OtherBot][Claude]"});
    bot.handle(Event::ThreadCreate(Box::new(ThreadCreate(
        serde_json::from_value(raw).unwrap(),
    ))));
    assert_eq!(bot.jobs.as_ref().unwrap().resolve_backend(71), "claude");

    // An open orchestrator task of the deleted thread is closed (phase idle).
    let session = bot.shared.sessions.dir(70);
    open_task(&session);
    let raw = json!({"id": "70", "guild_id": "1", "type": 11, "parent_id": "7"});
    bot.handle(Event::ThreadDelete(serde_json::from_value(raw).unwrap()));
    assert_eq!(gates.all("repo")[0].status, bot::gate::Status::Closed);
    until(|| task_phase(&session) == "idle").await;

    bot.handle(Event::GatewayHeartbeatAck);
    assert!(fake.lock().sent.is_empty());
}

/// The owner's follow-up button goes to the job consumer (which acks it); a non-owner's click
/// skips the consumer and the router acks it instead.
#[tokio::test]
async fn clicks_route_to_jobs_only_for_the_owner() {
    use bot::jobs::followup::AUTOFOLLOW_PREFIX;
    let cancel = format!("{AUTOFOLLOW_PREFIX}cancel:1");
    for owner in ["42", "43"] {
        let fake = Fake::new();
        let (_dir, bot, _jobs) = with_jobs(&fake, &[OWN, ("DISCORD_OWNER_ID", owner)]);
        bot.handle(click(fake::CHANNEL, None, 901, &cancel));
        until(|| fake.lock().defers == 1).await;
    }
}

/// A bot.db that turns unreadable after boot switches each READY loop off (ERROR logged) instead
/// of crashing: no gate reminder, no git-guard alert, no report button.
#[tokio::test]
async fn an_unreadable_store_switches_the_boot_loops_off() {
    let repo = tempfile::tempdir().unwrap();
    git(repo.path(), &["init", "-q"]);
    let fake = Fake::new();
    let dir = Scratch::new();
    let db = dir.path().join("bot.db");
    let gates = Arc::new(bot::gate::GateStore::new(
        store::open(&db, &[bot::MIGRATIONS]).unwrap(),
    ));
    gates.open("repo", 70, "ship it?", &[], "", "").unwrap();
    let backend: Arc<dyn bot::jobs::RunBackend> = Arc::new(Gated(gates));
    let raw = Connection::open(&db).unwrap();
    raw.execute("UPDATE gates SET created_at = 0", []).unwrap();
    let wiring = bot::lifecycle::Wiring {
        backend: Box::new(move |_| backend.clone()),
        commands: None,
        loops: Vec::new(),
    };
    let refuse: Spawn = Box::new(|_| Err(io::Error::other("tests spawn no successor")));
    let path = repo.path().to_string_lossy().into_owned();
    let pairs = [
        OWN,
        (bot::gate_card::REMIND_HOURS_KEY.name, "1"),
        (
            common::config::keys::SAENGHARNESS_GUARD_REPO.name,
            path.as_str(),
        ),
        (
            common::config::keys::SAENGHARNESS_SYNC_REPO.name,
            path.as_str(),
        ),
        (
            common::config::keys::SAENGHARNESS_IDLE_RESTART_MIN.name,
            "30",
        ),
    ];
    let (bot, _jobs) = Bot::assemble_with(
        BootSettings::from_settings(&settings(&pairs)),
        &db,
        fake.clone(),
        fake::redactor(),
        refuse,
        Some(wiring),
    )
    .unwrap();
    // Page 1 lives in the WAL until a checkpoint: move it to the file, then garble the file.
    raw.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
        .unwrap();
    std::fs::write(&db, [0xA5u8; 4096]).unwrap();
    let probe = bot::capabilities::Probe {
        token: "token".into(),
        owner_set: true,
        data_dirs: vec![dir.path().to_path_buf()],
        backend: "anvil".into(),
        cli: Box::new(|_| true),
        free: |_| Ok(u64::MAX),
    };
    bot.wire_health_report(Arc::new(probe), &db);
    assert!(bot.on_ready(Id::new(ME)));
    tokio::time::sleep(Duration::from_millis(500)).await;
    let texts: Vec<String> = fake
        .lock()
        .sent
        .iter()
        .map(|(_, m)| m.content.clone())
        .collect();
    assert!(
        !texts
            .iter()
            .any(|t| t.contains("ship it?") || t.contains("[hooks_path]")),
        "{texts:?}"
    );
}

/// A bot without a main channel has no dashboard: the health report keeps the probe and wires
/// no button.
#[tokio::test]
async fn the_health_report_needs_a_dashboard() {
    let fake = Fake::new();
    let (dir, bot) = bot(&fake, &[]);
    let probe = bot::capabilities::Probe {
        token: "token".into(),
        owner_set: true,
        data_dirs: vec![dir.path().to_path_buf()],
        backend: "anvil".into(),
        cli: Box::new(|_| true),
        free: |_| Ok(u64::MAX),
    };
    bot.wire_health_report(Arc::new(probe), &dir.path().join("bot.db"));
    assert!(fake.lock().sent.is_empty());
}

/// The owner's click the job consumer does not claim, or any click on a bot without one, goes to
/// the router (which acks it); an interaction that is no click is dropped unacked.
#[tokio::test]
async fn unclaimed_clicks_reach_the_router_and_non_clicks_drop() {
    let owner = ("DISCORD_OWNER_ID", "42");
    let fake = Fake::new();
    let (_dir, consumer, _jobs) = with_jobs(&fake, &[OWN, owner]);
    consumer.handle(click(fake::CHANNEL, None, 901, "no:such:button"));
    until(|| fake.lock().defers == 1).await;
    let fake = Fake::new();
    let (_dir, bot) = bot(&fake, &[OWN, owner]);
    bot.handle(click(fake::CHANNEL, None, 901, "no:such:button"));
    until(|| fake.lock().defers == 1).await;
    let mut ping = click_raw(fake::CHANNEL, None, 901, "no:such:button");
    ping["type"] = json!(1);
    ping.as_object_mut().unwrap().remove("data");
    bot.handle(interaction(ping));
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(fake.lock().defers, 1);
}

/// `run` waits out a `--wait-pid` that already exited, then a lock path it cannot use stops the
/// boot with the IO error (before any token check or store).
#[tokio::test]
async fn boot_stops_on_an_unusable_instance_lock() {
    let dir = tempfile::tempdir().unwrap();
    let paths = common::paths::Paths::new(&dir.path().join("config.toml"), None);
    std::fs::create_dir_all(&paths.lock).unwrap();
    std::fs::write(
        paths.lock.join("keep"),
        "a lock path that is a full directory",
    )
    .unwrap();
    let off = settings(&[("SAENGHARNESS_AUTOSTART", "false")]);
    let booted = bot::lifecycle::run(&off, &paths, Some(u32::MAX - 3)).await;
    assert!(matches!(booted, Err(BootError::Lock(_))), "{booted:?}");
}

/// `SAENGHARNESS_GATE_REMIND_HOURS=0` keeps a stale gate unreminded; idle restart and the RAM alert
/// both at 0 leave the monitor off.
#[tokio::test]
async fn zeroed_settings_switch_the_reminder_and_idle_monitor_off() {
    let fake = Fake::new();
    let dir = Scratch::new();
    let db = dir.path().join("bot.db");
    let gates = Arc::new(bot::gate::GateStore::new(
        store::open(&db, &[bot::MIGRATIONS]).unwrap(),
    ));
    gates.open("repo", 70, "ship it?", &[], "", "").unwrap();
    Connection::open(&db)
        .unwrap()
        .execute("UPDATE gates SET created_at = 0", [])
        .unwrap();
    let backend: Arc<dyn bot::jobs::RunBackend> = Arc::new(Gated(gates));
    let wiring = bot::lifecycle::Wiring {
        backend: Box::new(move |_| backend.clone()),
        commands: None,
        loops: Vec::new(),
    };
    let refuse: Spawn = Box::new(|_| Err(io::Error::other("tests spawn no successor")));
    let pairs = [
        OWN,
        (bot::gate_card::REMIND_HOURS_KEY.name, "0"),
        (
            common::config::keys::SAENGHARNESS_IDLE_RESTART_MIN.name,
            "0",
        ),
        (bot::idle_restart::RAM_ALERT_MB_KEY.name, "0"),
    ];
    let (bot, _jobs) = Bot::assemble_with(
        BootSettings::from_settings(&settings(&pairs)),
        &db,
        fake.clone(),
        fake::redactor(),
        refuse,
        Some(wiring),
    )
    .unwrap();
    assert!(bot.on_ready(Id::new(ME)));
    tokio::time::sleep(Duration::from_millis(300)).await;
    let texts: Vec<String> = fake
        .lock()
        .sent
        .iter()
        .map(|(_, m)| m.content.clone())
        .collect();
    assert!(!texts.iter().any(|t| t.contains("ship it?")), "{texts:?}");
}

/// A bot assembled without a job consumer hands the owner's click to the router.
#[tokio::test]
async fn without_a_job_consumer_the_router_takes_the_click() {
    let fake = Fake::new();
    let dir = Scratch::new();
    let refuse: Spawn = Box::new(|_| Err(io::Error::other("tests spawn no successor")));
    let (bot, _jobs) = Bot::assemble(
        BootSettings::from_settings(&settings(&[OWN, ("DISCORD_OWNER_ID", "42")])),
        &dir.path().join("bot.db"),
        fake.clone(),
        fake::redactor(),
        refuse,
    )
    .unwrap();
    bot.handle(click(fake::CHANNEL, None, 901, "no:such:button"));
    until(|| fake.lock().defers == 1).await;
}

/// The `twilight_model` message `message` builds (for the catch-up's REST answer).
fn rest_message(
    id: u64,
    channel: u64,
    author: u64,
    content: &str,
) -> twilight_model::channel::Message {
    match message(id, channel, author, content) {
        Event::MessageCreate(created) => created.0,
        _ => unreachable!(),
    }
}

/// Owner 2026-11-02 (gate B): messages sent while the gateway was down (no MESSAGE_CREATE) are
/// read after the channel's mark once it reconnects (a second READY or RESUMED) and dispatched
/// oldest first; one the gateway also delivered runs once; the bot's own messages are skipped.
#[tokio::test(start_paused = true)]
async fn a_reconnect_catches_up_messages_missed_while_the_gateway_was_down() {
    let fake = Fake::new();
    let (_dir, bot, mut jobs) = wired(&fake, &[OWN, ("DISCORD_OWNER_ID", "42")]);
    bot.handle(ready());
    until(|| fake.lock().sent.len() == 2).await;
    fake.lock().thread_parents.insert(70, 7);
    bot.handle(message(100, 70, 42, "first"));
    let job = tokio::time::timeout(Duration::from_secs(10), jobs.recv()).await;
    assert_eq!(job.unwrap().unwrap().prompt, "first");
    // Down: two owner messages and a bot echo never reach the gateway.
    fake.lock().missed.insert(
        70,
        vec![
            rest_message(103, 70, 42, "third"),
            rest_message(102, 70, ME, "bot echo"),
            rest_message(101, 70, 42, "second"),
            rest_message(100, 70, 42, "first"),
        ],
    );
    assert_eq!(bot.run_catch_up("ready").await, 2);
    let mut prompts = Vec::new();
    for _ in 0..2 {
        let job = tokio::time::timeout(Duration::from_secs(10), jobs.recv()).await;
        prompts.push(job.unwrap().unwrap().prompt);
    }
    assert_eq!(prompts, ["second", "third"]);
    // The gateway's late copy of 103 and a second catch-up add nothing.
    bot.handle(message(103, 70, 42, "third"));
    assert_eq!(bot.run_catch_up("resumed").await, 0);
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(jobs.try_recv().is_err(), "a message ran twice");
}

fn open_task(session: &std::path::Path) {
    common::orchestrator_turn::write(
        session,
        &common::orchestrator_turn::Task {
            title: "t".into(),
            phase: "intake".into(),
            ..Default::default()
        },
    )
    .unwrap();
}

fn task_phase(session: &std::path::Path) -> String {
    common::orchestrator_turn::read(session)
        .map(|t| t.phase)
        .unwrap_or_default()
}

/// A catch-up read that answers 404 `Unknown Channel` (thread deleted while the bot was down)
/// closes the thread's open orchestrator task; another error leaves it open.
#[tokio::test(start_paused = true)]
async fn a_catch_up_404_unknown_channel_closes_the_orchestrator_task() {
    let fake = Fake::new();
    let (_dir, bot, mut jobs) = wired(&fake, &[OWN, ("DISCORD_OWNER_ID", "42")]);
    bot.handle(ready());
    until(|| fake.lock().sent.len() == 2).await;
    fake.lock().thread_parents.insert(70, 7);
    fake.lock().thread_parents.insert(71, 7);
    bot.handle(message(200, 70, 42, "a"));
    bot.handle(message(300, 71, 42, "b"));
    for _ in 0..2 {
        tokio::time::timeout(Duration::from_secs(10), jobs.recv())
            .await
            .unwrap();
    }
    let (gone, other) = (bot.shared.sessions.dir(70), bot.shared.sessions.dir(71));
    open_task(&gone);
    open_task(&other);
    let not_found = bot::out::Error::Http {
        status: 404,
        code: Some(10003),
        message: "Unknown Channel".into(),
        retry_after: None,
    };
    fake.lock().missed_fail.insert(70, not_found);
    fake.lock()
        .missed_fail
        .insert(71, bot::out::Error::Other("down".into()));
    bot.run_catch_up("ready").await;
    until(|| task_phase(&gone) == "idle").await;
    assert_eq!(task_phase(&other), "intake");
}

/// A channel whose catch-up read fails is skipped (WARN); the others still catch up. RESUMED and
/// a second READY both start it through `handle`.
#[tokio::test(start_paused = true)]
async fn a_failed_catch_up_read_skips_that_channel_and_handle_starts_it() {
    let fake = Fake::new();
    let (_dir, bot, mut jobs) = wired(&fake, &[OWN, ("DISCORD_OWNER_ID", "42")]);
    bot.handle(ready());
    until(|| fake.lock().sent.len() == 2).await;
    fake.lock().thread_parents.insert(70, 7);
    fake.lock().thread_parents.insert(71, 7);
    bot.handle(message(200, 70, 42, "a"));
    bot.handle(message(300, 71, 42, "b"));
    for _ in 0..2 {
        tokio::time::timeout(Duration::from_secs(10), jobs.recv())
            .await
            .unwrap();
    }
    fake.lock()
        .missed_fail
        .insert(70, bot::out::Error::Other("down".into()));
    fake.lock()
        .missed
        .insert(71, vec![rest_message(301, 71, 42, "missed")]);
    bot.handle(Event::Resumed);
    let job = tokio::time::timeout(Duration::from_secs(10), jobs.recv()).await;
    assert_eq!(job.unwrap().unwrap().prompt, "missed");
    fake.lock()
        .missed
        .insert(71, vec![rest_message(302, 71, 42, "again")]);
    bot.handle(ready());
    let job = tokio::time::timeout(Duration::from_secs(10), jobs.recv()).await;
    assert_eq!(job.unwrap().unwrap().prompt, "again");
}
