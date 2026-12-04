//! Fake Discord for the `out` tests: records every call; edits, sends and lookups fail on cue.
#![allow(dead_code)]

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use bot::out::edit_queue::{EditQueue, Timing};
use bot::out::{
    ChannelState, Discord, Edit, Error, Fut, Interaction, Message, MessageRef, Modal, Out,
    ThreadInfo,
};
use common::redact::{Redactor, SharedRedactor};
use tokio::time::Instant;
use twilight_model::channel::message::Embed;
use twilight_model::id::Id;
use twilight_model::id::marker::{ChannelMarker, MessageMarker, UserMarker};

/// A value [`redactor`] knows as a secret.
pub const SECRET: &str = "supersecretvalue123";
/// The channel [`msg`] points into.
pub const CHANNEL: u64 = 7;

/// What one edit call does.
pub enum Step {
    Ok,
    /// Answers Ok after this long.
    Delay(Duration),
    Fail(Error),
    /// Never answers.
    Hang,
}

/// Picks the [`Step`] from (message id, attempt index from 0).
pub type Hook = Box<dyn Fn(u64, usize) -> Step + Send>;

#[derive(Default)]
pub struct State {
    /// (channel id, message), in send order.
    pub sent: Vec<(u64, Message)>,
    /// (message id, edit) of every edit that landed, in order.
    pub edits: Vec<(u64, Edit)>,
    /// When each of `edits` landed, on the tokio clock.
    pub landed_at: Vec<Instant>,
    /// Edit calls per message id, landed or not.
    pub attempts: HashMap<u64, usize>,
    pub deletes: Vec<u64>,
    /// Single delete calls, landed or not.
    pub delete_attempts: usize,
    /// "send", "edit", "delete", "bulk delete", "thread" as they landed.
    pub order: Vec<&'static str>,
    pub defers: usize,
    pub modals: Vec<Modal>,
    pub original_edits: Vec<Edit>,
    pub edit_hook: Option<Hook>,
    /// Once this many messages went out, every send fails with the error.
    pub send_fail_after: Option<(usize, Error)>,
    /// Every Components V2 send fails with the error; classic sends still land.
    pub send_fail_v2: Option<Error>,
    /// Every delete fails with the error.
    pub delete_fail: Option<Error>,
    /// `channel_state` answers; a missing channel is open.
    pub channels: HashMap<u64, Result<ChannelState, Error>>,
    /// Message ids per channel, newest first: what `message_ids` pages through.
    pub history: HashMap<u64, Vec<u64>>,
    /// What `messages_after` reads per channel (the gateway catch-up); filtered by id.
    pub missed: HashMap<u64, Vec<twilight_model::channel::Message>>,
    /// `messages_after` on these channels fails with the error.
    pub missed_fail: HashMap<u64, Error>,
    /// Every bulk delete batch, in order.
    pub bulk_deletes: Vec<Vec<u64>>,
    /// `threads` answers per parent channel; a missing channel has none.
    pub threads: HashMap<u64, Result<Vec<ThreadInfo>, Error>>,
    pub deleted_channels: Vec<u64>,
    /// Deleting one of these channels fails with the error.
    pub delete_channel_fail: HashMap<u64, Error>,
    /// (source message, name) of each thread opened, in order.
    pub opened_threads: Vec<(MessageRef, String)>,
    /// Every thread open fails with the error.
    pub thread_fail: Option<Error>,
    /// (thread id, user id) of every thread member add that landed, in order.
    pub thread_members: Vec<(u64, u64)>,
    /// Every thread member add fails with the error.
    pub member_fail: Option<Error>,
    /// `thread_parent` answers: thread id to parent id; a missing channel is no thread.
    pub thread_parents: HashMap<u64, u64>,
    /// Every `thread_parent` call, in order.
    pub parent_lookups: Vec<u64>,
    next_id: u64,
    /// (channel id, name) of every rename that landed, in order.
    pub renames: Vec<(u64, String)>,
    /// Every rename fails with the error.
    pub rename_fail: Option<Error>,
    /// Message ids `channel_message` answers 404 for; any other id exists.
    pub missing: HashSet<u64>,
    /// `channel_message` calls.
    pub lookups: usize,
    /// `guild_of` answers; unset is a channel with no guild.
    pub guild: Option<Result<Option<u64>, Error>>,
    /// (message id, emoji, on) of every reaction call, in order.
    pub reactions: Vec<(u64, String, bool)>,
}

impl State {
    /// Content of every landed edit, in order.
    pub fn contents(&self) -> Vec<String> {
        self.edits
            .iter()
            .filter_map(|(_, edit)| edit.content.clone())
            .collect()
    }

    /// (message id, content) of every landed edit, in order.
    pub fn landed(&self) -> Vec<(u64, String)> {
        self.edits
            .iter()
            .map(|(id, edit)| (*id, edit.content.clone().unwrap_or_default()))
            .collect()
    }

    pub fn sent_contents(&self) -> Vec<String> {
        self.sent
            .iter()
            .map(|(_, message)| message.content.clone())
            .collect()
    }

    pub fn attempts_of(&self, id: u64) -> usize {
        self.attempts.get(&id).copied().unwrap_or(0)
    }

    fn send_failure(&self, message: &Message) -> Option<Error> {
        let v2 = self.send_fail_v2.as_ref().filter(|_| message.v2);
        let after = self
            .send_fail_after
            .as_ref()
            .filter(|(after, _)| self.sent.len() >= *after)
            .map(|(_, error)| error);
        v2.or(after).cloned()
    }
}

pub struct Fake(Mutex<State>);

impl Fake {
    pub fn new() -> Arc<Self> {
        Arc::new(Self(Mutex::new(State::default())))
    }

    pub fn lock(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn on_edit(&self, hook: impl Fn(u64, usize) -> Step + Send + 'static) {
        self.lock().edit_hook = Some(Box::new(hook));
    }
}

impl Discord for Fake {
    fn send<'a>(
        &'a self,
        channel: Id<ChannelMarker>,
        message: &'a Message,
    ) -> Fut<'a, Id<MessageMarker>> {
        let result = {
            let mut state = self.lock();
            match state.send_failure(message) {
                Some(error) => Err(error),
                None => {
                    state.order.push("send");
                    state.next_id += 1;
                    state.sent.push((channel.get(), message.clone()));
                    Ok(Id::new(1000 + state.next_id))
                }
            }
        };
        Box::pin(async move { result })
    }

    fn edit<'a>(&'a self, target: MessageRef, edit: &'a Edit) -> Fut<'a, ()> {
        let id = target.message.get();
        let step = {
            let mut state = self.lock();
            let count = state.attempts.entry(id).or_default();
            *count += 1;
            let attempt = *count - 1;
            state
                .edit_hook
                .as_ref()
                .map_or(Step::Ok, |hook| hook(id, attempt))
        };
        Box::pin(async move {
            match step {
                Step::Ok => {}
                Step::Delay(wait) => tokio::time::sleep(wait).await,
                Step::Fail(error) => return Err(error),
                Step::Hang => std::future::pending::<()>().await,
            }
            let mut state = self.lock();
            state.order.push("edit");
            state.edits.push((id, edit.clone()));
            state.landed_at.push(Instant::now());
            Ok(())
        })
    }

    fn delete(&self, target: MessageRef) -> Fut<'_, ()> {
        let result = {
            let mut state = self.lock();
            state.delete_attempts += 1;
            match state.delete_fail.clone() {
                Some(error) => Err(error),
                None => {
                    state.order.push("delete");
                    state.deletes.push(target.message.get());
                    Ok(())
                }
            }
        };
        Box::pin(async move { result })
    }

    fn channel_state(&self, channel: Id<ChannelMarker>) -> Fut<'_, ChannelState> {
        let answer = self
            .lock()
            .channels
            .get(&channel.get())
            .cloned()
            .unwrap_or(Ok(ChannelState::Open));
        Box::pin(async move { answer })
    }

    fn defer_update<'a>(&'a self, _interaction: &'a Interaction) -> Fut<'a, ()> {
        self.lock().defers += 1;
        Box::pin(async { Ok(()) })
    }

    fn modal<'a>(&'a self, _interaction: &'a Interaction, modal: &'a Modal) -> Fut<'a, ()> {
        self.lock().modals.push(modal.clone());
        Box::pin(async { Ok(()) })
    }

    fn edit_original<'a>(&'a self, _interaction: &'a Interaction, edit: &'a Edit) -> Fut<'a, ()> {
        self.lock().original_edits.push(edit.clone());
        Box::pin(async { Ok(()) })
    }

    fn message_ids(
        &self,
        channel: Id<ChannelMarker>,
        before: Option<Id<MessageMarker>>,
        limit: u16,
    ) -> Fut<'_, Vec<Id<MessageMarker>>> {
        let ids = self
            .lock()
            .history
            .get(&channel.get())
            .into_iter()
            .flatten()
            .filter(|id| before.is_none_or(|before| **id < before.get()))
            .take(usize::from(limit))
            .map(|id| Id::new(*id))
            .collect();
        Box::pin(async move { Ok(ids) })
    }

    fn messages_after(
        &self,
        channel: Id<ChannelMarker>,
        after: Id<MessageMarker>,
        limit: u16,
    ) -> Fut<'_, Vec<twilight_model::channel::Message>> {
        if let Some(error) = self.lock().missed_fail.get(&channel.get()).cloned() {
            return Box::pin(async move { Err(error) });
        }
        let found = self
            .lock()
            .missed
            .get(&channel.get())
            .into_iter()
            .flatten()
            .filter(|m| m.id.cast::<MessageMarker>() > after)
            .take(usize::from(limit))
            .cloned()
            .collect();
        Box::pin(async move { Ok(found) })
    }

    fn react<'a>(&'a self, target: MessageRef, emoji: &'a str, on: bool) -> Fut<'a, ()> {
        self.lock()
            .reactions
            .push((target.message.get(), emoji.to_owned(), on));
        Box::pin(async { Ok(()) })
    }

    fn delete_messages<'a>(
        &'a self,
        _channel: Id<ChannelMarker>,
        messages: &'a [Id<MessageMarker>],
    ) -> Fut<'a, ()> {
        {
            let mut state = self.lock();
            state.order.push("bulk delete");
            state
                .bulk_deletes
                .push(messages.iter().map(|id| id.get()).collect());
        }
        Box::pin(async { Ok(()) })
    }

    fn threads(&self, channel: Id<ChannelMarker>) -> Fut<'_, Vec<ThreadInfo>> {
        let answer = self
            .lock()
            .threads
            .get(&channel.get())
            .cloned()
            .unwrap_or(Ok(Vec::new()));
        Box::pin(async move { answer })
    }

    fn delete_channel(&self, channel: Id<ChannelMarker>) -> Fut<'_, ()> {
        let result = {
            let mut state = self.lock();
            match state.delete_channel_fail.get(&channel.get()).cloned() {
                Some(error) => Err(error),
                None => {
                    state.deleted_channels.push(channel.get());
                    Ok(())
                }
            }
        };
        Box::pin(async move { result })
    }

    fn create_thread_from_message<'a>(
        &'a self,
        target: MessageRef,
        name: &'a str,
    ) -> Fut<'a, Id<ChannelMarker>> {
        let result = {
            let mut state = self.lock();
            match state.thread_fail.clone() {
                Some(error) => Err(error),
                None => {
                    state.order.push("thread");
                    state.opened_threads.push((target, name.to_owned()));
                    Ok(Id::new(5000 + state.opened_threads.len() as u64))
                }
            }
        };
        Box::pin(async move { result })
    }

    fn add_thread_member(&self, thread: Id<ChannelMarker>, user: Id<UserMarker>) -> Fut<'_, ()> {
        let result = {
            let mut state = self.lock();
            match state.member_fail.clone() {
                Some(error) => Err(error),
                None => {
                    state.thread_members.push((thread.get(), user.get()));
                    Ok(())
                }
            }
        };
        Box::pin(async move { result })
    }

    fn thread_parent(&self, channel: Id<ChannelMarker>) -> Fut<'_, Option<Id<ChannelMarker>>> {
        let answer = {
            let mut state = self.lock();
            state.parent_lookups.push(channel.get());
            state
                .thread_parents
                .get(&channel.get())
                .copied()
                .map(Id::new)
        };
        Box::pin(async move { Ok(answer) })
    }

    fn update_channel_name<'a>(&'a self, channel: Id<ChannelMarker>, name: &'a str) -> Fut<'a, ()> {
        let result = {
            let mut state = self.lock();
            match state.rename_fail.clone() {
                Some(error) => Err(error),
                None => {
                    state.renames.push((channel.get(), name.to_owned()));
                    Ok(())
                }
            }
        };
        Box::pin(async move { result })
    }

    fn guild_of(
        &self,
        _channel: Id<ChannelMarker>,
    ) -> Fut<'_, Option<Id<twilight_model::id::marker::GuildMarker>>> {
        let answer = self
            .lock()
            .guild
            .clone()
            .unwrap_or(Ok(None))
            .map(|guild| guild.map(Id::new));
        Box::pin(async move { answer })
    }

    fn channel_message(&self, target: MessageRef) -> Fut<'_, ()> {
        let result = {
            let mut state = self.lock();
            state.lookups += 1;
            if state.missing.contains(&target.message.get()) {
                Err(http(404))
            } else {
                Ok(())
            }
        };
        Box::pin(async move { result })
    }
}

/// Knows [`SECRET`] as `DISCORD_BOT_TOKEN`.
pub fn redactor() -> SharedRedactor {
    SharedRedactor::new(Redactor::from_settings([("DISCORD_BOT_TOKEN", SECRET)]))
}

pub fn out(fake: &Arc<Fake>) -> Out {
    Out::new(fake.clone(), redactor())
}

/// Every button custom id in `components`, action rows and V2 containers walked depth first.
pub fn button_ids(
    components: &[twilight_model::channel::message::component::Component],
) -> Vec<String> {
    use twilight_model::channel::message::component::Component;
    components
        .iter()
        .flat_map(|c| match c {
            Component::ActionRow(row) => button_ids(&row.components),
            Component::Container(container) => button_ids(&container.components),
            Component::Button(button) => button.custom_id.clone().into_iter().collect(),
            _ => Vec::new(),
        })
        .collect()
}

/// Short spacing so paused-clock tests stay readable: 50 ms per message, 10 ms global.
pub fn timing() -> Timing {
    Timing {
        interval: Duration::from_millis(50),
        global_interval: Duration::from_millis(10),
        ..Timing::default()
    }
}

pub fn new_queue(fake: &Arc<Fake>) -> EditQueue {
    EditQueue::new(out(fake), timing())
}

pub fn text(content: &str) -> Edit {
    Edit {
        content: Some(content.to_owned()),
        ..Edit::default()
    }
}

pub fn msg(id: u64) -> MessageRef {
    MessageRef {
        channel: Id::new(CHANNEL),
        message: Id::new(id),
    }
}

pub fn channel() -> Id<ChannelMarker> {
    Id::new(CHANNEL)
}

pub fn transport(reason: &str) -> Error {
    Error::Transport(reason.to_owned())
}

pub fn http(status: u16) -> Error {
    Error::Http {
        status,
        code: None,
        message: format!("status {status}"),
        retry_after: None,
    }
}

pub fn embed(description: &str) -> Embed {
    Embed {
        author: None,
        color: None,
        description: Some(description.to_owned()),
        fields: Vec::new(),
        footer: None,
        image: None,
        kind: "rich".to_owned(),
        provider: None,
        thumbnail: None,
        timestamp: None,
        title: None,
        url: None,
        video: None,
    }
}

/// A button click on `message`, not yet acknowledged.
pub fn interaction(message: Option<MessageRef>) -> Interaction {
    Interaction {
        application_id: Id::new(1),
        id: Id::new(2),
        token: "token".to_owned(),
        message,
        acknowledged: false,
    }
}

/// Messages (and `last_heartbeat` / `rss_mb` fields) of the events logged on this thread.
pub type Log = std::rc::Rc<std::cell::RefCell<Vec<String>>>;

thread_local! {
    static LOG: Log = Log::default();
}

struct Lines;

impl tracing::field::Visit for Lines {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        let line = match field.name() {
            "message" => format!("{value:?}"),
            name @ ("last_heartbeat" | "rss_mb") => format!("{name}={value:?}"),
            _ => return,
        };
        LOG.with(|log| log.borrow_mut().push(line));
    }
}

/// Wants every event: `tracing` evaluates a macro's fields only for an enabled event, so
/// without a subscriber the log-field expressions never run under test. Keeps the event
/// messages of the current thread for [`captured`].
pub struct Sink;

impl tracing::Subscriber for Sink {
    fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
        true
    }
    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }
    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
    fn event(&self, event: &tracing::Event<'_>) {
        event.record(&mut Lines);
    }
    fn enter(&self, _: &tracing::span::Id) {}
    fn exit(&self, _: &tracing::span::Id) {}
}

/// Installs [`Sink`] as the global default once per test binary.
pub fn log_sink() {
    static SINK: std::sync::Once = std::sync::Once::new();
    // silent-ok: another module may own the global default; fields then run anyway
    SINK.call_once(|| drop(tracing::subscriber::set_global_default(Sink)));
}

/// Installs [`Sink`] and returns this thread's emptied event log (a current-thread
/// `#[tokio::test]` logs on the test thread).
pub fn captured() -> Log {
    log_sink();
    let log = LOG.with(Clone::clone);
    log.borrow_mut().clear();
    log
}
