//! The only Discord sender: redact, chunk, edit queue, outbox; never ephemeral.

pub mod edit_queue;
pub mod outbox;

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use common::redact::SharedRedactor;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use twilight_http::api_error::ApiError;
use twilight_http::error::ErrorType;
use twilight_http::request::channel::reaction::RequestReactionType;
use twilight_http::response::DeserializeBodyError;
use twilight_model::channel::message::component::{
    ActionRow, Button, ButtonStyle, Label, TextInput, TextInputStyle,
};
use twilight_model::channel::message::{AllowedMentions, Component, Embed, MessageFlags};
use twilight_model::http::attachment::Attachment;
use twilight_model::http::interaction::{
    InteractionResponse, InteractionResponseData, InteractionResponseType,
};
use twilight_model::id::Id;
use twilight_model::id::marker::{
    ApplicationMarker, ChannelMarker, InteractionMarker, MessageMarker, UserMarker,
};

use edit_queue::EditQueue;

/// Text chunk size; Discord's limit is [`DISCORD_MAX`], the gap leaves room for a prefix.
pub const DISCORD_CHUNK_SIZE: usize = 1900;
/// Discord's message content limit.
pub(crate) const DISCORD_MAX: usize = 2000;
const FENCE: &str = "```";
/// `"```\n"` or `"\n```"`: what closing or reopening a code fence adds to a chunk.
const FENCE_EDGE: usize = 4;
const V2_MIXED: &str = "components V2 message with content or embeds (Discord answers 400)";
/// The ✖ delete button's custom id: one router arm answers it on any message, after a restart.
pub const DELETE_CUSTOM_ID: &str = "saengharness:delete";
/// A label, not an emoji: Discord paints label text white on a danger button; a red emoji
/// vanished on it.
pub const DELETE_LABEL: &str = "✖";
/// Buttons in a full action row.
const ROW_MAX: usize = 5;

/// Whether [`Out`] adds the ✖ delete button to a message or a components edit.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum DeleteButton {
    /// Every bot message.
    #[default]
    Always,
    /// Backend reply text and its cards: only with `SAENGHARNESS_REPLY_DELETE_BUTTON` on.
    Reply,
    /// Excluded cards (dashboard, kill card, explorer, preference card) and re-renders that
    /// keep the clicked message's own components.
    Never,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct MessageRef {
    pub channel: Id<ChannelMarker>,
    pub message: Id<MessageMarker>,
}

/// A new message. No flags field: the ephemeral flag cannot be set through `out`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Message {
    pub content: String,
    pub embeds: Vec<Embed>,
    pub components: Vec<Component>,
    /// Components V2 (`IS_COMPONENTS_V2`): `components` is the whole message; content and
    /// embeds must stay empty.
    pub v2: bool,
    pub files: Vec<File>,
    pub delete_button: DeleteButton,
    /// The owner needs to look at this: [`Out::send`] prepends `<@owner>` (a TextDisplay for a
    /// V2 message). No-op without `DISCORD_OWNER_ID`. Exactly one message per event sets it.
    pub notify: bool,
    /// Set by [`Out::send`] (the owner id): the only user a message may ping.
    pub allow_user: Option<Id<UserMarker>>,
}

/// An attachment; a UTF-8 body is redacted like text, any other body goes as is.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct File {
    pub name: String,
    pub bytes: Vec<u8>,
}

/// A message edit: `None` leaves a field as is, `Some` replaces it (`Some("")` / `Some(vec![])`
/// clears it). New components get the ✖ per `delete_button`, so `Some(vec![])` leaves the ✖
/// alone unless `delete_button` is [`DeleteButton::Never`].
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Edit {
    pub content: Option<String>,
    pub embeds: Option<Vec<Embed>>,
    pub components: Option<Vec<Component>>,
    pub v2: bool,
    pub delete_button: DeleteButton,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChannelState {
    Open,
    /// An archived or locked thread: never unarchived, so nothing is sent there.
    Closed,
    /// Deleted, or the bot lost access.
    Gone,
}

/// A button click to answer. No Debug: it holds the interaction token.
#[derive(Clone)]
pub struct Interaction {
    pub application_id: Id<ApplicationMarker>,
    pub id: Id<InteractionMarker>,
    pub token: String,
    /// The message the button sits on; `None` when Discord gave none to edit, so the edit
    /// goes to the interaction's original response.
    pub message: Option<MessageRef>,
    pub acknowledged: bool,
}

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum Error {
    /// Discord answered with an error status.
    #[error("HTTP {status}: {message}")]
    Http {
        status: u16,
        /// Discord's JSON error code (50083: thread archived).
        code: Option<u64>,
        message: String,
        /// Seconds, on a 429.
        retry_after: Option<f64>,
    },
    /// No usable answer: DNS, connection reset, timeout, a non-JSON error page.
    #[error("{0}")]
    Transport(String),
    #[error("{0}")]
    Other(String),
}

impl Error {
    /// Worth retrying: a transport failure or a 5xx.
    pub fn is_transient(&self) -> bool {
        match self {
            Self::Transport(_) => true,
            Self::Http { status, .. } => *status >= 500,
            Self::Other(_) => false,
        }
    }

    /// The target can no longer take this call: 403, 404 or 50083 (thread archived).
    pub fn is_dead(&self) -> bool {
        matches!(self, Self::Http { status, code, .. }
            if *status == 403 || *status == 404 || *code == Some(50083))
    }

    /// The HTTP status Discord answered; None for a transport or other failure.
    pub fn status(&self) -> Option<u16> {
        match self {
            Self::Http { status, .. } => Some(*status),
            _ => None,
        }
    }

    pub fn is_rate_limited(&self) -> bool {
        matches!(self, Self::Http { status: 429, .. })
    }

    /// Discord's `retry_after`, clamped to 0..=3600 s; 5 s when missing or NaN.
    pub fn retry_after(&self) -> Duration {
        let seconds = match self {
            Self::Http {
                retry_after: Some(seconds),
                ..
            } if !seconds.is_nan() => seconds.clamp(0.0, 3600.0),
            _ => 5.0,
        };
        Duration::from_secs_f64(seconds)
    }
}

impl From<twilight_http::Error> for Error {
    fn from(error: twilight_http::Error) -> Self {
        match error.kind() {
            ErrorType::Response {
                error: api, status, ..
            } => Self::Http {
                status: status.get(),
                code: match api {
                    ApiError::General(general) => Some(general.code),
                    _ => None,
                },
                message: api.to_string(),
                retry_after: match api {
                    ApiError::Ratelimited(limited) => Some(limited.retry_after),
                    _ => None,
                },
            },
            // Parsing: a failed request whose body is not Discord's JSON error, i.e. a proxy or
            // Cloudflare page; in practice a 5xx, so retried like one.
            ErrorType::Parsing { .. }
            | ErrorType::RequestError
            | ErrorType::RequestTimedOut
            | ErrorType::RequestCanceled => Self::Transport(chain(&error)),
            // Raised without a request once Discord answered 401 to this token.
            ErrorType::Unauthorized => Self::Http {
                status: 401,
                code: None,
                message: chain(&error),
                retry_after: None,
            },
            _ => Self::Other(chain(&error)),
        }
    }
}

impl From<DeserializeBodyError> for Error {
    fn from(error: DeserializeBodyError) -> Self {
        Self::Other(chain(&error))
    }
}

/// The error and every source, `": "`-joined: a transport error's cause sits in its sources.
pub fn chain(error: &dyn std::error::Error) -> String {
    let mut text = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        text.push_str(": ");
        text.push_str(&cause.to_string());
        source = cause.source();
    }
    text
}

pub type Fut<'a, T> = Pin<Box<dyn Future<Output = Result<T, Error>> + Send + 'a>>;

/// Raw Discord HTTP; [`Twilight`] in the bot, a fake in tests. Callers go through [`Out`],
/// which redacts first.
pub trait Discord: Send + Sync {
    fn send<'a>(
        &'a self,
        channel: Id<ChannelMarker>,
        message: &'a Message,
    ) -> Fut<'a, Id<MessageMarker>>;
    fn edit<'a>(&'a self, target: MessageRef, edit: &'a Edit) -> Fut<'a, ()>;
    fn delete(&self, target: MessageRef) -> Fut<'_, ()>;
    fn channel_state(&self, channel: Id<ChannelMarker>) -> Fut<'_, ChannelState>;
    /// Acknowledges a button click without a new message (deferred update).
    fn defer_update<'a>(&'a self, interaction: &'a Interaction) -> Fut<'a, ()>;
    fn edit_original<'a>(&'a self, interaction: &'a Interaction, edit: &'a Edit) -> Fut<'a, ()>;
    /// Answers a click with a one-text-input modal. Default: no-op (test fakes).
    fn modal<'a>(&'a self, interaction: &'a Interaction, modal: &'a Modal) -> Fut<'a, ()> {
        // silent-ok: default no-op for test fakes discards its arguments; no error exists
        let _ = (interaction, modal);
        Box::pin(async { Ok(()) })
    }
    /// Up to `limit` (at most 100) message ids of `channel` older than `before`, newest first.
    fn message_ids(
        &self,
        channel: Id<ChannelMarker>,
        before: Option<Id<MessageMarker>>,
        limit: u16,
    ) -> Fut<'_, Vec<Id<MessageMarker>>>;
    /// Up to `limit` (at most 100) messages of `channel` newer than `after`, any order (the
    /// gateway catch-up, `crate::catch_up`). Default: none (test fakes).
    fn messages_after(
        &self,
        channel: Id<ChannelMarker>,
        after: Id<MessageMarker>,
        limit: u16,
    ) -> Fut<'_, Vec<twilight_model::channel::Message>> {
        // silent-ok: default no-op for test fakes discards its arguments; no error exists
        let _ = (channel, after, limit);
        Box::pin(async { Ok(Vec::new()) })
    }
    /// Bulk delete of 2..=100 messages younger than 14 days.
    fn delete_messages<'a>(
        &'a self,
        channel: Id<ChannelMarker>,
        messages: &'a [Id<MessageMarker>],
    ) -> Fut<'a, ()>;
    /// Every thread under `channel`: active, archived public and archived private.
    fn threads(&self, channel: Id<ChannelMarker>) -> Fut<'_, Vec<ThreadInfo>>;
    fn delete_channel(&self, channel: Id<ChannelMarker>) -> Fut<'_, ()>;
    /// Opens a public thread on `target`; the thread's id.
    fn create_thread_from_message<'a>(
        &'a self,
        target: MessageRef,
        name: &'a str,
    ) -> Fut<'a, Id<ChannelMarker>>;
    /// Adds `user` to `thread` (PUT /channels/{t}/thread-members/{u}). Default: no-op (test
    /// fakes).
    fn add_thread_member(&self, thread: Id<ChannelMarker>, user: Id<UserMarker>) -> Fut<'_, ()> {
        // silent-ok: default no-op for test fakes discards its arguments; no error exists
        let _ = (thread, user);
        Box::pin(async { Ok(()) })
    }
    /// `channel`'s parent when `channel` is a thread, else `None`.
    fn thread_parent(&self, channel: Id<ChannelMarker>) -> Fut<'_, Option<Id<ChannelMarker>>>;
    /// Renames a channel or thread (PATCH /channels/{id}).
    fn update_channel_name<'a>(&'a self, channel: Id<ChannelMarker>, name: &'a str) -> Fut<'a, ()>;
    /// Fetches one message (GET /channels/{c}/messages/{m}); a deleted one fails dead.
    fn channel_message(&self, target: MessageRef) -> Fut<'_, ()>;
    /// Adds (`on`) or removes the bot's own unicode `emoji` reaction on `target`. Default: no-op
    /// (test fakes).
    fn react<'a>(&'a self, target: MessageRef, emoji: &'a str, on: bool) -> Fut<'a, ()> {
        // silent-ok: default no-op for test fakes discards its arguments; no error exists
        let _ = (target, emoji, on);
        Box::pin(async { Ok(()) })
    }
    /// The guild `channel` belongs to (`None` for a DM). Default: `None` (test fakes).
    fn guild_of(
        &self,
        channel: Id<ChannelMarker>,
    ) -> Fut<'_, Option<Id<twilight_model::id::marker::GuildMarker>>> {
        // silent-ok: default no-op for test fakes discards its argument; no error exists
        let _ = channel;
        Box::pin(async { Ok(None) })
    }
    /// The boost tier (0..=3) of the guild `channel` belongs to; `None` for a DM. Default: `None`.
    fn premium_tier(&self, channel: Id<ChannelMarker>) -> Fut<'_, Option<u8>> {
        // silent-ok: default no-op for test fakes discards its argument; no error exists
        let _ = channel;
        Box::pin(async { Ok(None) })
    }
}

/// A modal of up to five short text inputs (custom ids `f0`..`f4`); its submit comes back as a
/// click whose `values` hold the typed texts in input order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Modal {
    pub custom_id: String,
    pub title: String,
    pub inputs: Vec<Input>,
}

/// One short text input of a [`Modal`]; `value` prefills it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Input {
    pub label: String,
    pub placeholder: String,
    pub min_length: u16,
    pub max_length: u16,
    pub value: Option<String>,
    pub required: bool,
    /// A multi-line box (`TextInputStyle::Paragraph`); false = one line.
    pub paragraph: bool,
}

impl Input {
    /// A required, empty input.
    pub fn required(label: &str, placeholder: &str, min_length: u16, max_length: u16) -> Self {
        Self {
            label: label.into(),
            placeholder: placeholder.into(),
            min_length,
            max_length,
            value: None,
            required: true,
            paragraph: false,
        }
    }
}

/// A thread as idle cleanup sees it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ThreadInfo {
    pub id: Id<ChannelMarker>,
    /// `None` while the thread has no message; its creation time counts then.
    pub last_message: Option<Id<MessageMarker>>,
}

/// Redacts every outbound field (content, embeds, components, file names and UTF-8 bodies),
/// adds the ✖ delete button, then calls [`Discord`]. Clones share one sender.
#[derive(Clone)]
pub struct Out {
    discord: Arc<dyn Discord>,
    redactor: SharedRedactor,
    reply_delete_button: bool,
    owner: Option<Id<UserMarker>>,
}

impl Out {
    pub fn new(discord: Arc<dyn Discord>, redactor: SharedRedactor) -> Self {
        Self {
            discord,
            redactor,
            reply_delete_button: false,
            owner: None,
        }
    }

    /// `DISCORD_OWNER_ID`: added to every thread [`Self::create_thread_from_message`] opens.
    pub fn with_owner(mut self, owner: Option<Id<UserMarker>>) -> Self {
        self.owner = owner;
        self
    }

    /// `SAENGHARNESS_REPLY_DELETE_BUTTON`: whether [`DeleteButton::Reply`] gets the ✖ (default off).
    pub fn with_reply_delete_button(mut self, on: bool) -> Self {
        self.reply_delete_button = on;
        self
    }

    /// Sends a new message; a V2 message with content or embeds is refused before any call.
    pub async fn send(
        &self,
        channel: Id<ChannelMarker>,
        message: &Message,
    ) -> Result<Id<MessageMarker>, Error> {
        let mut message = self.redact_message(message);
        fit_embeds(&mut message.embeds);
        if message.v2 && (!message.content.is_empty() || !message.embeds.is_empty()) {
            tracing::warn!(%channel, reason = V2_MIXED, "out: send refused");
            return Err(Error::Other(V2_MIXED.to_owned()));
        }
        if self.wants_delete(message.delete_button) {
            add_delete(&mut message.components, message.v2);
        }
        message.allow_user = self.owner;
        if message.notify
            && let Some(owner) = self.owner
        {
            add_mention(&mut message, owner);
        }
        let sent = self.discord.send(channel, &message).await;
        if let Ok(id) = &sent {
            tracing::debug!(%channel, message_id = %id, len = message.content.len(), "out: sent");
        }
        logged("send", Some(channel), sent)
    }

    /// A lone `<@owner>` message, the job's last (owner 2026-11-03): `Ok(None)` = no owner id,
    /// nothing sent.
    pub async fn ping(
        &self,
        channel: Id<ChannelMarker>,
    ) -> Result<Option<Id<MessageMarker>>, Error> {
        if self.owner.is_none() {
            return Ok(None);
        }
        let message = Message {
            notify: true,
            delete_button: DeleteButton::Never,
            ..Message::default()
        };
        self.send(channel, &message).await.map(Some)
    }

    pub async fn edit(&self, target: MessageRef, edit: &Edit) -> Result<(), Error> {
        let edit = self.checked_edit(edit)?;
        let edited = self.discord.edit(target, &edit).await;
        logged("edit", Some(target.channel), edited)
    }

    pub async fn delete(&self, target: MessageRef) -> Result<(), Error> {
        let deleted = self.discord.delete(target).await;
        logged("delete", Some(target.channel), deleted)
    }

    /// The guild of `channel`; `None` for a DM.
    pub async fn guild_of(
        &self,
        channel: Id<ChannelMarker>,
    ) -> Result<Option<Id<twilight_model::id::marker::GuildMarker>>, Error> {
        let guild = self.discord.guild_of(channel).await;
        logged("guild", Some(channel), guild)
    }

    /// The boost tier of `channel`'s guild (`None` = DM or unknown), cached 1 h per channel.
    /// A failed lookup is logged and reads as unknown (the 10 MB floor).
    pub async fn upload_tier(&self, channel: Id<ChannelMarker>) -> Option<u8> {
        if let Some(tier) = crate::send_file::cached_tier(channel.get()) {
            return tier;
        }
        let tier = match self.discord.premium_tier(channel).await {
            Ok(tier) => tier,
            Err(error) => {
                tracing::error!(op = "send_file.tier", %channel, %error, next = "10 MB cap", "out: guild tier lookup failed");
                None
            }
        };
        crate::send_file::store_tier(channel.get(), tier);
        tier
    }

    /// A dead lookup ([`Error::is_dead`]: 403, 404 or code 50083) reads as [`ChannelState::Gone`].
    pub async fn channel_state(&self, channel: Id<ChannelMarker>) -> Result<ChannelState, Error> {
        match self.discord.channel_state(channel).await {
            Err(error) if error.is_dead() => {
                tracing::info!(%channel, status = ?error.status(), "out: channel gone");
                Ok(ChannelState::Gone)
            }
            other => logged("channel state", Some(channel), other),
        }
    }

    pub async fn defer_update(&self, interaction: &Interaction) -> Result<(), Error> {
        let acked = self.discord.defer_update(interaction).await;
        logged(
            "defer update",
            interaction.message.map(|m| m.channel),
            acked,
        )
    }

    pub async fn modal(&self, interaction: &Interaction, modal: &Modal) -> Result<(), Error> {
        let opened = self.discord.modal(interaction, modal).await;
        logged("modal", interaction.message.map(|m| m.channel), opened)
    }

    pub async fn edit_original(&self, interaction: &Interaction, edit: &Edit) -> Result<(), Error> {
        let edit = self.checked_edit(edit)?;
        let edited = self.discord.edit_original(interaction, &edit).await;
        logged(
            "edit original",
            interaction.message.map(|m| m.channel),
            edited,
        )
    }

    pub async fn message_ids(
        &self,
        channel: Id<ChannelMarker>,
        before: Option<Id<MessageMarker>>,
        limit: u16,
    ) -> Result<Vec<Id<MessageMarker>>, Error> {
        let ids = self.discord.message_ids(channel, before, limit).await;
        logged("message ids", Some(channel), ids)
    }

    pub async fn messages_after(
        &self,
        channel: Id<ChannelMarker>,
        after: Id<MessageMarker>,
        limit: u16,
    ) -> Result<Vec<twilight_model::channel::Message>, Error> {
        let found = self.discord.messages_after(channel, after, limit).await;
        logged("messages after", Some(channel), found)
    }

    pub async fn delete_messages(
        &self,
        channel: Id<ChannelMarker>,
        messages: &[Id<MessageMarker>],
    ) -> Result<(), Error> {
        let deleted = self.discord.delete_messages(channel, messages).await;
        logged("bulk delete", Some(channel), deleted)
    }

    pub async fn threads(&self, channel: Id<ChannelMarker>) -> Result<Vec<ThreadInfo>, Error> {
        let threads = self.discord.threads(channel).await;
        logged("threads", Some(channel), threads)
    }

    pub async fn delete_channel(&self, channel: Id<ChannelMarker>) -> Result<(), Error> {
        let deleted = self.discord.delete_channel(channel).await;
        logged("delete channel", Some(channel), deleted)
    }

    /// Opens a public thread on `target`, named after redaction, then adds the owner (when set) as
    /// a member; a failed add is logged and the thread still returned.
    pub async fn create_thread_from_message(
        &self,
        target: MessageRef,
        name: &str,
    ) -> Result<Id<ChannelMarker>, Error> {
        let name = self.redactor.redact(name);
        let thread = self.discord.create_thread_from_message(target, &name).await;
        let thread = logged("create thread", Some(target.channel), thread)?;
        if let Some(owner) = self.owner {
            let added = self.discord.add_thread_member(thread, owner).await;
            // silent-ok: logged by logged(); add-member failure is non-fatal and already warned
            let _ = logged("add thread member", Some(thread), added);
        }
        Ok(thread)
    }

    pub async fn thread_parent(
        &self,
        channel: Id<ChannelMarker>,
    ) -> Result<Option<Id<ChannelMarker>>, Error> {
        let parent = self.discord.thread_parent(channel).await;
        logged("thread parent", Some(channel), parent)
    }

    fn wants_delete(&self, policy: DeleteButton) -> bool {
        match policy {
            DeleteButton::Always => true,
            DeleteButton::Reply => self.reply_delete_button,
            DeleteButton::Never => false,
        }
    }

    fn checked_edit(&self, edit: &Edit) -> Result<Edit, Error> {
        let mut edit = self.redact_edit(edit);
        if let Some(embeds) = &mut edit.embeds {
            fit_embeds(embeds);
        }
        let has_content = edit
            .content
            .as_deref()
            .is_some_and(|content| !content.is_empty());
        let has_embeds = edit
            .embeds
            .as_ref()
            .is_some_and(|embeds| !embeds.is_empty());
        if edit.v2 && (has_content || has_embeds) {
            tracing::warn!(reason = V2_MIXED, "out: edit refused");
            return Err(Error::Other(V2_MIXED.to_owned()));
        }
        if self.wants_delete(edit.delete_button)
            && let Some(components) = &mut edit.components
        {
            add_delete(components, edit.v2);
        }
        Ok(edit)
    }

    fn redact_message(&self, message: &Message) -> Message {
        Message {
            content: self.redactor.redact(&message.content),
            embeds: redact_models(&self.redactor, &message.embeds),
            components: redact_models(&self.redactor, &message.components),
            v2: message.v2,
            files: message
                .files
                .iter()
                .map(|file| self.redact_file(file))
                .collect(),
            delete_button: message.delete_button,
            notify: message.notify,
            allow_user: message.allow_user,
        }
    }

    fn redact_edit(&self, edit: &Edit) -> Edit {
        Edit {
            content: edit
                .content
                .as_deref()
                .map(|content| self.redactor.redact(content)),
            embeds: edit
                .embeds
                .as_deref()
                .map(|embeds| redact_models(&self.redactor, embeds)),
            components: edit
                .components
                .as_deref()
                .map(|components| redact_models(&self.redactor, components)),
            v2: edit.v2,
            delete_button: edit.delete_button,
        }
    }

    fn redact_file(&self, file: &File) -> File {
        let bytes = match std::str::from_utf8(&file.bytes) {
            Ok(text) => self.redactor.redact(text).into_bytes(),
            // silent-ok: non-UTF-8 file bytes (binary attachment) go out unredacted by design; no error to report
            Err(_) => file.bytes.clone(),
        };
        File {
            name: self.redactor.redact(&file.name),
            bytes,
        }
    }

    /// Renames a channel or thread; the name is redacted first.
    pub async fn update_channel_name(
        &self,
        channel: Id<ChannelMarker>,
        name: &str,
    ) -> Result<(), Error> {
        let name = self.redactor.redact(name);
        let renamed = self.discord.update_channel_name(channel, &name).await;
        logged("rename channel", Some(channel), renamed)
    }

    /// Ok while `target` exists; a deleted message fails [`Error::is_dead`].
    pub async fn channel_message(&self, target: MessageRef) -> Result<(), Error> {
        let found = self.discord.channel_message(target).await;
        logged("message lookup", Some(target.channel), found)
    }

    /// Adds or removes the bot's own status reaction (⏳ / ✅ / ❌) on `target`.
    pub async fn react(&self, target: MessageRef, emoji: &str, on: bool) -> Result<(), Error> {
        let reacted = self.discord.react(target, emoji, on).await;
        logged("react", Some(target.channel), reacted)
    }
}

/// Logs a failed Discord call once, here, for every caller: a dead target (403/404/50083, an
/// expected end) at INFO, any other failure at WARN with the HTTP status.
fn logged<T>(
    op: &str,
    channel: Option<Id<ChannelMarker>>,
    result: Result<T, Error>,
) -> Result<T, Error> {
    if let Err(error) = &result {
        let channel = channel.map(Id::get);
        if error.is_dead() {
            tracing::info!(op, ?channel, status = ?error.status(), %error, "out: target gone");
        } else {
            tracing::warn!(op, ?channel, status = ?error.status(), %error, "out: discord call failed");
        }
    }
    result
}

/// Appends the ✖ to the last action row (depth-first: V2 rows sit in containers) when it holds
/// fewer than 5 entries, all buttons; else adds a row of its own. Once per message.
// ponytail: a classic message with 5 full rows gets no ✖ (a sixth row is a 400), and V2 skips
// the 40-component check; shrink the card if one ever hits that.
/// Prepends `<@owner>` once: to the content, or as the first TextDisplay of a V2 message.
fn add_mention(message: &mut Message, owner: Id<UserMarker>) {
    let mention = format!("<@{owner}>");
    if message.v2 {
        message.components.insert(
            0,
            Component::TextDisplay(twilight_model::channel::message::component::TextDisplay {
                id: None,
                content: mention,
            }),
        );
    } else if message.content.is_empty() {
        message.content = mention;
    } else {
        message.content = format!("{mention} {}", message.content);
    }
    message.notify = false;
}

fn add_delete(components: &mut Vec<Component>, v2: bool) {
    if has_delete(components) {
        return;
    }
    if let Some(row) = last_row(components)
        && row.components.len() < ROW_MAX
        && row
            .components
            .iter()
            .all(|component| matches!(component, Component::Button(_)))
    {
        row.components.push(delete_button());
    } else if v2 || components.len() < ROW_MAX {
        components.push(Component::ActionRow(ActionRow {
            id: None,
            components: vec![delete_button()],
        }));
    }
}

fn delete_button() -> Component {
    Component::Button(Button {
        id: None,
        custom_id: Some(DELETE_CUSTOM_ID.to_owned()),
        disabled: false,
        emoji: None,
        label: Some(DELETE_LABEL.to_owned()),
        style: ButtonStyle::Danger,
        url: None,
        sku_id: None,
    })
}

fn has_delete(components: &[Component]) -> bool {
    components.iter().any(|component| match component {
        Component::Button(button) => button.custom_id.as_deref() == Some(DELETE_CUSTOM_ID),
        Component::ActionRow(row) => has_delete(&row.components),
        Component::Container(container) => has_delete(&container.components),
        Component::Section(section) => has_delete(std::slice::from_ref(&*section.accessory)),
        _ => false,
    })
}

fn last_row(components: &mut [Component]) -> Option<&mut ActionRow> {
    components
        .iter_mut()
        .rev()
        .find_map(|component| match component {
            Component::ActionRow(row) => Some(row),
            Component::Container(container) => last_row(&mut container.components),
            _ => None,
        })
}

/// twilight-validate sums the 6000 embed total in UTF-8 bytes (Discord counts chars), so it
/// refuses a Thai embed past ~2000 chars: descriptions are cut, last embed first, until it fits.
/// Last resort: senders split first ([`embed_parts`]), so a cut is logged.
fn fit_embeds(embeds: &mut [Embed]) {
    use twilight_validate::embed::{EMBED_TOTAL_LENGTH, chars};
    let mut over = embeds
        .iter()
        .map(chars)
        .sum::<usize>()
        .saturating_sub(EMBED_TOTAL_LENGTH);
    if over > 0 {
        tracing::warn!(
            count = over,
            reason = "embeds past twilight's 6000-byte total; descriptions cut",
            "out: embeds cut"
        );
    }
    for embed in embeds.iter_mut().rev() {
        let Some(description) = embed.description.as_mut().filter(|_| over > 0) else {
            continue;
        };
        let mut keep = description.len().saturating_sub(over);
        while !description.is_char_boundary(keep) {
            keep -= 1;
        }
        over = over.saturating_sub(description.len() - keep);
        description.truncate(keep);
    }
}

/// Redacts every string inside each model (embed, component) through its JSON form. A model
/// that changed but no longer parses is dropped with a warning: never sent unredacted.
fn redact_models<T: Serialize + DeserializeOwned + Clone>(
    redactor: &SharedRedactor,
    items: &[T],
) -> Vec<T> {
    items
        .iter()
        .filter_map(|item| {
            let mut value = match serde_json::to_value(item) {
                Ok(value) => value,
                Err(error) => {
                    tracing::warn!(
                        %error,
                        reason = "does not serialize",
                        "out: embed or component dropped"
                    );
                    return None;
                }
            };
            if !redact_json(redactor, &mut value) {
                return Some(item.clone());
            }
            match serde_json::from_value(value) {
                Ok(item) => Some(item),
                Err(error) => {
                    tracing::warn!(
                        %error,
                        reason = "redacted form no longer parses",
                        "out: embed or component dropped"
                    );
                    None
                }
            }
        })
        .collect()
}

/// Redacts every string value (not keys) in place; true when one changed.
fn redact_json(redactor: &SharedRedactor, value: &mut Value) -> bool {
    match value {
        Value::String(text) => {
            let redacted = redactor.redact(text);
            let changed = redacted != *text;
            if changed {
                *text = redacted;
            }
            changed
        }
        Value::Array(items) => items
            .iter_mut()
            .fold(false, |changed, item| redact_json(redactor, item) | changed),
        Value::Object(map) => map
            .values_mut()
            .fold(false, |changed, item| redact_json(redactor, item) | changed),
        _ => false,
    }
}

/// The bot's [`Discord`]: twilight-http. Unverified against real Discord until the M2.7 live run.
pub struct Twilight {
    client: twilight_http::Client,
}

impl Twilight {
    pub fn new(token: String) -> Self {
        Self {
            client: twilight_http::Client::new(token),
        }
    }
}

/// Sets the [`Edit`] fields on an `update_message` / `update_response` builder.
macro_rules! apply_edit {
    ($request:expr, $edit:expr) => {{
        let mut request = $request;
        let edit: &Edit = $edit;
        if let Some(content) = &edit.content {
            request = request.content((!content.is_empty()).then_some(content.as_str()));
        }
        if let Some(embeds) = &edit.embeds {
            request = request.embeds(Some(embeds.as_slice()));
        }
        if let Some(components) = &edit.components {
            request = request.components(Some(components.as_slice()));
        }
        if edit.v2 {
            request = request.flags(MessageFlags::IS_COMPONENTS_V2);
        }
        request
    }};
}

/// The `create_message` request for `message`.
fn create_message<'a>(
    client: &'a twilight_http::Client,
    channel: Id<ChannelMarker>,
    message: &'a Message,
    attachments: &'a [Attachment],
    mentions: &'a AllowedMentions,
) -> twilight_http::request::channel::message::CreateMessage<'a> {
    let mut request = client.create_message(channel);
    // Flags first: `components()` validates against the flags set so far, so a Container
    // added before IS_COMPONENTS_V2 fails as v1 ("request fields have invalid values").
    if message.v2 {
        request = request.flags(MessageFlags::IS_COMPONENTS_V2);
    }
    if !message.content.is_empty() {
        request = request.content(&message.content);
    }
    if !message.embeds.is_empty() {
        request = request.embeds(&message.embeds);
    }
    if !message.components.is_empty() {
        request = request.components(&message.components);
    }
    if !attachments.is_empty() {
        request = request.attachments(attachments);
    }
    request.allowed_mentions(Some(mentions))
}

/// Only the owner may be pinged: a model answer with `@everyone` or `<@other>` pings no one.
fn allowed_mentions(owner: Option<Id<UserMarker>>) -> AllowedMentions {
    AllowedMentions {
        parse: Vec::new(),
        users: owner.into_iter().collect(),
        ..AllowedMentions::default()
    }
}

impl Discord for Twilight {
    fn send<'a>(
        &'a self,
        channel: Id<ChannelMarker>,
        message: &'a Message,
    ) -> Fut<'a, Id<MessageMarker>> {
        Box::pin(async move {
            let attachments: Vec<Attachment> = message
                .files
                .iter()
                .enumerate()
                .map(|(i, file)| {
                    Attachment::from_bytes(file.name.clone(), file.bytes.clone(), i as u64)
                })
                .collect();
            let mentions = allowed_mentions(message.allow_user);
            let request = create_message(&self.client, channel, message, &attachments, &mentions);
            Ok(request.await?.model().await?.id)
        })
    }

    fn edit<'a>(&'a self, target: MessageRef, edit: &'a Edit) -> Fut<'a, ()> {
        Box::pin(async move {
            apply_edit!(
                self.client.update_message(target.channel, target.message),
                edit
            )
            .await?;
            Ok(())
        })
    }

    fn delete(&self, target: MessageRef) -> Fut<'_, ()> {
        Box::pin(async move {
            self.client
                .delete_message(target.channel, target.message)
                .await?;
            Ok(())
        })
    }

    fn guild_of(
        &self,
        channel: Id<ChannelMarker>,
    ) -> Fut<'_, Option<Id<twilight_model::id::marker::GuildMarker>>> {
        Box::pin(async move { Ok(self.client.channel(channel).await?.model().await?.guild_id) })
    }

    fn premium_tier(&self, channel: Id<ChannelMarker>) -> Fut<'_, Option<u8>> {
        Box::pin(async move {
            let Some(guild) = self.client.channel(channel).await?.model().await?.guild_id else {
                return Ok(None);
            };
            let tier = self.client.guild(guild).await?.model().await?.premium_tier;
            Ok(Some(u8::from(tier)))
        })
    }

    fn channel_state(&self, channel: Id<ChannelMarker>) -> Fut<'_, ChannelState> {
        Box::pin(async move {
            let channel = self.client.channel(channel).await?.model().await?;
            let closed = channel
                .thread_metadata
                .is_some_and(|thread| thread.archived || thread.locked);
            Ok(if closed {
                ChannelState::Closed
            } else {
                ChannelState::Open
            })
        })
    }

    fn defer_update<'a>(&'a self, interaction: &'a Interaction) -> Fut<'a, ()> {
        Box::pin(async move {
            let client = self.client.interaction(interaction.application_id);
            let response = InteractionResponse {
                kind: InteractionResponseType::DeferredUpdateMessage,
                data: None,
            };
            client
                .create_response(interaction.id, &interaction.token, &response)
                .await?;
            Ok(())
        })
    }

    fn modal<'a>(&'a self, interaction: &'a Interaction, modal: &'a Modal) -> Fut<'a, ()> {
        Box::pin(async move {
            let labels = modal.inputs.iter().enumerate().map(|(n, input)| {
                #[allow(deprecated)] // `TextInput::label`: the label lives on the wrapping `Label`.
                let text = TextInput {
                    id: None,
                    custom_id: format!("f{n}"),
                    label: None,
                    max_length: Some(input.max_length),
                    min_length: Some(input.min_length),
                    placeholder: (!input.placeholder.is_empty()).then(|| input.placeholder.clone()),
                    required: Some(input.required),
                    style: if input.paragraph {
                        TextInputStyle::Paragraph
                    } else {
                        TextInputStyle::Short
                    },
                    value: input.value.clone().filter(|v| !v.is_empty()),
                };
                Component::Label(Label {
                    id: None,
                    label: input.label.clone(),
                    description: None,
                    component: Box::new(Component::TextInput(text)),
                })
            });
            let response = InteractionResponse {
                kind: InteractionResponseType::Modal,
                data: Some(InteractionResponseData {
                    custom_id: Some(modal.custom_id.clone()),
                    title: Some(modal.title.clone()),
                    components: Some(labels.collect()),
                    ..InteractionResponseData::default()
                }),
            };
            let client = self.client.interaction(interaction.application_id);
            client
                .create_response(interaction.id, &interaction.token, &response)
                .await?;
            Ok(())
        })
    }

    fn edit_original<'a>(&'a self, interaction: &'a Interaction, edit: &'a Edit) -> Fut<'a, ()> {
        Box::pin(async move {
            let client = self.client.interaction(interaction.application_id);
            apply_edit!(client.update_response(&interaction.token), edit).await?;
            Ok(())
        })
    }

    fn message_ids(
        &self,
        channel: Id<ChannelMarker>,
        before: Option<Id<MessageMarker>>,
        limit: u16,
    ) -> Fut<'_, Vec<Id<MessageMarker>>> {
        Box::pin(async move {
            let request = self.client.channel_messages(channel);
            let response = match before {
                Some(before) => request.before(before).limit(limit).await?,
                None => request.limit(limit).await?,
            };
            let messages = response.models().await?;
            Ok(messages.into_iter().map(|message| message.id).collect())
        })
    }

    fn messages_after(
        &self,
        channel: Id<ChannelMarker>,
        after: Id<MessageMarker>,
        limit: u16,
    ) -> Fut<'_, Vec<twilight_model::channel::Message>> {
        Box::pin(async move {
            let request = self.client.channel_messages(channel).after(after);
            Ok(request.limit(limit).await?.models().await?)
        })
    }

    fn delete_messages<'a>(
        &'a self,
        channel: Id<ChannelMarker>,
        messages: &'a [Id<MessageMarker>],
    ) -> Fut<'a, ()> {
        Box::pin(async move {
            self.client.delete_messages(channel, messages).await?;
            Ok(())
        })
    }

    fn threads(&self, channel: Id<ChannelMarker>) -> Fut<'_, Vec<ThreadInfo>> {
        Box::pin(async move {
            let guild = self.client.channel(channel).await?.model().await?.guild_id;
            let mut listings = Vec::new();
            if let Some(guild) = guild {
                listings.push(("active", self.active_threads(guild).await));
            }
            listings.push((
                "archived public",
                self.archived_threads(channel, false).await,
            ));
            listings.push((
                "archived private",
                self.archived_threads(channel, true).await,
            ));
            let mut threads: Vec<ThreadInfo> = Vec::new();
            for (kind, listing) in listings {
                // A listing that fails is skipped.
                let found = match listing {
                    Ok(found) => found,
                    Err(error) => {
                        tracing::warn!(
                            %channel,
                            kind,
                            status = ?error.status(),
                            %error,
                            reason = "listing skipped",
                            "out: thread listing failed"
                        );
                        continue;
                    }
                };
                for thread in found {
                    if thread.parent_id == Some(channel)
                        && threads.iter().all(|known| known.id != thread.id)
                    {
                        threads.push(ThreadInfo {
                            id: thread.id,
                            last_message: thread.last_message_id.map(Id::cast),
                        });
                    }
                }
            }
            Ok(threads)
        })
    }

    fn delete_channel(&self, channel: Id<ChannelMarker>) -> Fut<'_, ()> {
        Box::pin(async move {
            self.client.delete_channel(channel).await?;
            Ok(())
        })
    }

    fn create_thread_from_message<'a>(
        &'a self,
        target: MessageRef,
        name: &'a str,
    ) -> Fut<'a, Id<ChannelMarker>> {
        Box::pin(async move {
            let thread = self
                .client
                .create_thread_from_message(target.channel, target.message, name)
                .await?
                .model()
                .await?;
            Ok(thread.id)
        })
    }

    fn add_thread_member(&self, thread: Id<ChannelMarker>, user: Id<UserMarker>) -> Fut<'_, ()> {
        Box::pin(async move {
            self.client.add_thread_member(thread, user).await?;
            Ok(())
        })
    }

    fn thread_parent(&self, channel: Id<ChannelMarker>) -> Fut<'_, Option<Id<ChannelMarker>>> {
        Box::pin(async move {
            let channel = self.client.channel(channel).await?.model().await?;
            Ok(channel.parent_id.filter(|_| channel.kind.is_thread()))
        })
    }

    fn update_channel_name<'a>(&'a self, channel: Id<ChannelMarker>, name: &'a str) -> Fut<'a, ()> {
        Box::pin(async move {
            self.client.update_channel(channel).name(name).await?;
            Ok(())
        })
    }

    fn channel_message(&self, target: MessageRef) -> Fut<'_, ()> {
        Box::pin(async move {
            self.client.message(target.channel, target.message).await?;
            Ok(())
        })
    }

    fn react<'a>(&'a self, target: MessageRef, emoji: &'a str, on: bool) -> Fut<'a, ()> {
        Box::pin(async move {
            let emoji = RequestReactionType::Unicode { name: emoji };
            if on {
                self.client
                    .create_reaction(target.channel, target.message, &emoji)
                    .await?;
            } else {
                self.client
                    .delete_current_user_reaction(target.channel, target.message, &emoji)
                    .await?;
            }
            Ok(())
        })
    }
}

impl Twilight {
    async fn active_threads(
        &self,
        guild: Id<twilight_model::id::marker::GuildMarker>,
    ) -> Result<Vec<twilight_model::channel::Channel>, Error> {
        Ok(self
            .client
            .active_threads(guild)
            .await?
            .model()
            .await?
            .threads)
    }

    /// Archived threads of `channel`, paged by archive time, no limit.
    async fn archived_threads(
        &self,
        channel: Id<ChannelMarker>,
        private: bool,
    ) -> Result<Vec<twilight_model::channel::Channel>, Error> {
        let mut all = Vec::new();
        let mut before: Option<String> = None;
        loop {
            let response = match (private, before.as_deref()) {
                (false, None) => self.client.public_archived_threads(channel).await?,
                (false, Some(at)) => {
                    self.client
                        .public_archived_threads(channel)
                        .before(at)
                        .await?
                }
                (true, None) => self.client.private_archived_threads(channel).await?,
                (true, Some(at)) => {
                    self.client
                        .private_archived_threads(channel)
                        .before(at)
                        .await?
                }
            };
            let listing = response.model().await?;
            let next = listing
                .threads
                .last()
                .and_then(|thread| thread.thread_metadata.as_ref())
                .map(|meta| meta.archive_timestamp.iso_8601().to_string());
            all.extend(listing.threads);
            match next {
                Some(at) if listing.has_more == Some(true) && before.as_ref() != Some(&at) => {
                    before = Some(at);
                }
                _ => return Ok(all),
            }
        }
    }
}

/// Splits `text` into chunks of at most `max` chars on line breaks; a line longer than `max`
/// is cut. A chunk that ends inside a code fence closes it and the next chunk reopens it.
/// A chunk that ends on a fence opener can run 4 chars past `max`.
pub fn chunk_text(text: &str, max: usize) -> Vec<String> {
    chunk_by(text, max, |chunk| chunk.chars().count())
}

/// `text` as Components V2 TextDisplay contents, split like [`chunk_text`]: twilight-validate
/// refuses a TextDisplay past 2000 UTF-8 bytes (Thai is 3 bytes a char), before Discord sees it.
pub fn text_display_parts(text: &str) -> Vec<String> {
    use twilight_validate::component::TEXT_DISPLAY_CONTENT_LENGTH_MAX;
    chunk_by(text, TEXT_DISPLAY_CONTENT_LENGTH_MAX - FENCE_EDGE, str::len)
}

/// `text` as embed descriptions under `title`, split like [`chunk_text`] so each part passes
/// twilight-validate: at most 4096 chars, and title plus part within the 6000 embed total,
/// which twilight sums in UTF-8 bytes. Owner 2026-10-21: a message past a Discord limit goes
/// out in as many messages as it needs, never cut.
pub fn embed_parts(title: &str, text: &str) -> Vec<String> {
    use twilight_validate::embed::{DESCRIPTION_LENGTH, EMBED_TOTAL_LENGTH};
    let budget = EMBED_TOTAL_LENGTH.saturating_sub(title.len());
    // Past 4096 chars `chars + slack` passes `budget`, so one cost holds both limits.
    let slack = budget.saturating_sub(DESCRIPTION_LENGTH);
    chunk_by(text, budget.saturating_sub(FENCE_EDGE), |part| {
        part.len().max(part.chars().count() + slack)
    })
}

/// [`chunk_text`] with `cost` for the char count: `cost` must be at least the char count and
/// grow by exactly 4 when `\n```` is appended.
fn chunk_by(text: &str, max: usize, cost: impl Fn(&str) -> usize) -> Vec<String> {
    let max = max.max(1);
    if cost(text) <= max {
        return vec![text.to_owned()];
    }
    let mut chunks = Vec::new();
    let mut current = String::new();
    let mut fence_open = false;
    for line in text.lines() {
        let line_len = cost(line);
        if line_len > max && !fence_open {
            if !current.is_empty() {
                chunks.push(std::mem::take(&mut current));
            }
            let mut parts: Vec<String> = pieces(line, max, &cost).map(str::to_owned).collect();
            // silent-ok: Vec::pop is an Option; pieces() yields at least one part for an over-long line
            current = parts.pop().unwrap_or_default();
            chunks.append(&mut parts);
            continue;
        }
        if fence_open && line_len + 2 * FENCE_EDGE > max {
            // An over-long line is not emitted as one chunk; each piece gets its own fence instead.
            if current != FENCE {
                chunks.push(format!("{current}\n{FENCE}"));
            }
            let size = max.saturating_sub(2 * FENCE_EDGE).max(1);
            let mut parts: Vec<String> = pieces(line, size, &cost)
                .map(|piece| format!("{FENCE}\n{piece}"))
                .collect();
            // No piece only for an empty line (max under 8): the fence stays reopened.
            current = parts.pop().unwrap_or_else(|| FENCE.to_owned());
            chunks.extend(parts.into_iter().map(|part| format!("{part}\n{FENCE}")));
            continue;
        }
        let candidate = if current.is_empty() {
            line.to_owned()
        } else {
            format!("{current}\n{line}")
        };
        let len = cost(&candidate) + if fence_open { FENCE_EDGE } else { 0 };
        if len > max {
            if fence_open {
                chunks.push(format!("{current}\n{FENCE}"));
                current = format!("{FENCE}\n{line}");
            } else {
                chunks.push(std::mem::replace(&mut current, line.to_owned()));
            }
        } else {
            current = candidate;
        }
        if line.trim().starts_with(FENCE) {
            fence_open = !fence_open;
        }
    }
    if !current.is_empty() && !(fence_open && current == FENCE) {
        chunks.push(if fence_open {
            format!("{current}\n{FENCE}")
        } else {
            current
        });
    }
    if chunks.is_empty() {
        chunks.push(String::new());
    }
    chunks
}

/// `line` in pieces, each the longest prefix left whose `cost` is within `size` (at least one
/// char); `cost` is at least the char count, so a piece never passes `size` chars.
fn pieces(line: &str, size: usize, cost: impl Fn(&str) -> usize) -> impl Iterator<Item = &str> {
    let mut rest = line;
    std::iter::from_fn(move || {
        if rest.is_empty() {
            return None;
        }
        // Byte ends of the first 1..=size chars; `cost` only grows along them.
        let ends: Vec<usize> = rest
            .char_indices()
            .skip(1)
            .map(|(at, _)| at)
            .chain([rest.len()])
            .take(size.max(1))
            .collect();
        let fit = ends
            .partition_point(|&end| cost(&rest[..end]) <= size)
            .max(1);
        let (piece, tail) = rest.split_at(ends[fit - 1]);
        rest = tail;
        Some(piece)
    })
}

/// Buttons that ride with a job result.
#[derive(Debug, Clone)]
pub enum View {
    /// Classic components: attached to the first chunk.
    Classic(Vec<Component>),
    /// A components V2 layout: its own message after the text (Discord answers 400 to a mix).
    Layout(Vec<Component>),
}

/// What [`send_job_result`] did.
#[derive(Debug, Default)]
pub struct Delivery {
    /// The redacted answer, chunked.
    pub chunks: Vec<String>,
    /// Chunks that reached Discord, from the first.
    pub sent: usize,
    /// Ids of every message sent, the layout message included.
    pub ids: Vec<Id<MessageMarker>>,
    /// The failure that stopped delivery.
    pub error: Option<Error>,
    /// The thread is archived, locked or deleted: nothing sent, nothing to redeliver.
    pub dropped: bool,
}

impl Delivery {
    /// Chunks for the outbox: none when the thread was dropped.
    pub fn unsent(&self) -> &[String] {
        if self.dropped {
            &[]
        } else {
            &self.chunks[self.sent..]
        }
    }
}

/// Delivers a job's answer to its thread: closes the progress card in the edit queue (no
/// stale edit lands after the answer), sends the job summary card, then the chunks (empty
/// `text` = none), then deletes the progress card. With a summary nothing pings: the caller
/// ends the job with [`Out::ping`]; without one chunk 0 pings. The caller hands
/// [`Delivery::unsent`] to the outbox (text only: a summary that failed to send is lost).
pub async fn send_job_result(
    queue: &EditQueue,
    channel: Id<ChannelMarker>,
    text: &str,
    card: Option<MessageRef>,
    view: Option<View>,
    summary: Option<Embed>,
) -> Delivery {
    let out = queue.out();
    if let Some(card) = card {
        queue.close(card.message);
    }
    // Redacted before chunking: a secret cut across two chunks matches in neither.
    let mut delivery = Delivery {
        chunks: if text.is_empty() {
            Vec::new()
        } else {
            chunk_text(&out.redactor.redact(text), DISCORD_CHUNK_SIZE)
        },
        ..Delivery::default()
    };
    tracing::info!(
        %channel,
        len = text.len(),
        count = delivery.chunks.len(),
        card = card.is_some(),
        summary = summary.is_some(),
        "out: job result delivery"
    );
    match crate::thread_presence::presence(out, channel).await {
        Ok(state) if crate::thread_presence::accepts_posts(state) => {
            let pinged = summary.is_some();
            if let Some(summary) = summary {
                let message = Message {
                    embeds: vec![summary],
                    delete_button: DeleteButton::Reply,
                    ..Message::default()
                };
                match out.send(channel, &message).await {
                    Ok(id) => delivery.ids.push(id),
                    Err(error) => delivery.error = Some(error),
                }
            }
            let (mut classic, layout) = match view {
                Some(View::Classic(components)) => (components, None),
                Some(View::Layout(components)) => (Vec::new(), Some(components)),
                None => (Vec::new(), None),
            };
            let chunks = if delivery.error.is_some() {
                &[][..]
            } else {
                &delivery.chunks[..]
            };
            for (index, chunk) in chunks.iter().enumerate() {
                let message = Message {
                    content: chunk.clone(),
                    components: std::mem::take(&mut classic),
                    delete_button: DeleteButton::Reply,
                    notify: index == 0 && !pinged,
                    ..Message::default()
                };
                match out.send(channel, &message).await {
                    Ok(id) => {
                        delivery.ids.push(id);
                        delivery.sent += 1;
                    }
                    Err(error) => {
                        delivery.error = Some(error);
                        break;
                    }
                }
            }
            if let Some(components) = layout
                && delivery.error.is_none()
            {
                let message = Message {
                    components,
                    v2: true,
                    delete_button: DeleteButton::Reply,
                    ..Message::default()
                };
                match out.send(channel, &message).await {
                    Ok(id) => delivery.ids.push(id),
                    Err(error) => delivery.error = Some(error),
                }
            }
        }
        Ok(state) => {
            tracing::warn!(
                %channel,
                state = ?state,
                outcome = "skipped",
                reason = "thread archived, locked or deleted; job result dropped",
                "out: job result delivery"
            );
            delivery.dropped = true;
        }
        Err(error) => delivery.error = Some(error),
    }
    if !delivery.dropped
        && let Some(card) = card
        && let Err(error) = out.delete(card).await
    {
        tracing::warn!(
            %channel,
            message_id = %card.message,
            status = ?error.status(),
            %error,
            reason = "progress card may stay on screen",
            "out: progress card delete failed"
        );
    }
    match &delivery.error {
        Some(error) => tracing::warn!(
            %channel,
            outcome = "error",
            count = delivery.chunks.len(),
            sent = delivery.sent,
            status = ?error.status(),
            %error,
            reason = "unsent chunks go to the outbox",
            "out: job result delivery"
        ),
        None if !delivery.dropped => tracing::info!(
            %channel,
            outcome = "ok",
            count = delivery.chunks.len(),
            sent = delivery.sent,
            "out: job result delivery"
        ),
        None => {}
    }
    delivery
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_v2_message_passes_twilights_components_v2_validation() {
        use twilight_http::request::TryIntoRequest;
        use twilight_model::channel::message::component::{Container, TextDisplay};
        let client = twilight_http::Client::new("token".into());
        let container = Component::Container(Container {
            id: None,
            accent_color: None,
            spoiler: None,
            components: vec![Component::TextDisplay(TextDisplay {
                id: None,
                content: "card".into(),
            })],
        });
        let message = Message {
            components: vec![container],
            v2: true,
            ..Message::default()
        };
        let mentions = AllowedMentions::default();
        let request = create_message(&client, Id::new(1), &message, &[], &mentions);
        if let Err(e) = request.try_into_request() {
            panic!("{e}");
        }
    }

    fn fences_balanced(chunk: &str) -> bool {
        chunk
            .lines()
            .filter(|line| line.trim().starts_with(FENCE))
            .count()
            % 2
            == 0
    }

    #[test]
    fn short_text_is_one_chunk() {
        assert_eq!(chunk_text("hello", 10), ["hello"]);
        assert_eq!(chunk_text("", 10), [""]);
    }

    #[test]
    fn long_text_splits_on_lines() {
        let text = (0..50)
            .map(|i| format!("line {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let chunks = chunk_text(&text, 40);
        assert!(chunks.len() > 1);
        assert!(chunks.iter().all(|chunk| chunk.chars().count() <= 40));
        assert_eq!(chunks.join("\n"), text);
    }

    #[test]
    fn code_fence_is_closed_and_reopened() {
        let body = (0..30)
            .map(|i| format!("let x{i} = {i};"))
            .collect::<Vec<_>>()
            .join("\n");
        let text = format!("intro\n```rust\n{body}\n```\noutro");
        let chunks = chunk_text(&text, 80);
        assert!(chunks.len() > 2);
        for chunk in &chunks {
            assert!(chunk.chars().count() <= 80, "{chunk:?}");
            assert!(fences_balanced(chunk), "{chunk:?}");
        }
        assert!(chunks[1].starts_with("```\n"));
    }

    #[test]
    fn long_line_outside_fence_is_cut_by_chars() {
        let chunks = chunk_text(&"ก".repeat(25), 10);
        assert_eq!(chunks, ["ก".repeat(10), "ก".repeat(10), "ก".repeat(5)]);
    }

    #[test]
    fn long_line_inside_fence_stays_fenced_and_under_max() {
        let text = format!("```\n{}\n```", "x".repeat(50));
        let chunks = chunk_text(&text, 20);
        for chunk in &chunks {
            assert!(chunk.chars().count() <= 20, "{chunk:?}");
            assert!(fences_balanced(chunk), "{chunk:?}");
        }
        let body: String = chunks
            .iter()
            .flat_map(|chunk| chunk.lines())
            .filter(|line| !line.starts_with(FENCE))
            .collect();
        assert_eq!(body, "x".repeat(50));
    }

    #[test]
    fn embed_parts_fit_twilights_limits_and_lose_nothing() {
        use twilight_validate::embed::{DESCRIPTION_LENGTH, EMBED_TOTAL_LENGTH};
        let title = "📖 help";
        let fits = |part: &String| {
            part.chars().count() <= DESCRIPTION_LENGTH
                && title.len() + part.len() <= EMBED_TOTAL_LENGTH
        };
        // One line each: ASCII hits the char cap, Thai and emoji the byte total; the cut inside
        // a line keeps every char whole.
        for text in ["a".repeat(9000), "ก".repeat(5000), "📖".repeat(4000)] {
            let parts = embed_parts(title, &text);
            assert_eq!(parts.len(), 3);
            assert!(parts.iter().all(fits));
            assert_eq!(parts.concat(), text);
        }
        // A fence opener filling a part to the char cap: its closing fence must still fit.
        let fenced = embed_parts(title, &format!("{}\n```\nb", "a".repeat(4092)));
        let sizes: Vec<usize> = fenced.iter().map(|part| part.chars().count()).collect();
        assert!(fenced.iter().all(fits), "{sizes:?}");
    }
    // ── `Twilight` against a loopback stub of Discord's REST API ───────────────────────────
    // `twilight_http::Client::builder().proxy(addr, true)` points every request at the stub, so
    // the real request builders, serialisation and error mapping run without Discord.

    use std::io::{BufRead, BufReader, Read, Write};
    use std::sync::Mutex;

    const STAMP: &str = "2026-10-30T12:00:00.000000+00:00";
    const API: &str = "/api/v10";

    /// One request the stub saw.
    #[derive(Clone, Debug)]
    struct Seen {
        method: String,
        target: String,
        body: String,
    }

    impl Seen {
        fn path(&self) -> &str {
            let path = self.target.split('?').next().unwrap_or_default();
            path.strip_prefix(API).unwrap_or(path)
        }

        fn query(&self) -> &str {
            self.target.split_once('?').map_or("", |(_, query)| query)
        }

        fn json(&self) -> Value {
            serde_json::from_str(&self.body).unwrap_or_else(|e| panic!("{e}: {:?}", self.body))
        }
    }

    type Answer = (u16, String);
    type Handler = dyn Fn(&Seen) -> Answer + Send + Sync;

    struct Stub {
        addr: String,
        seen: Arc<Mutex<Vec<Seen>>>,
    }

    impl Stub {
        fn start(route: impl Fn(&Seen) -> Answer + Send + Sync + 'static) -> Self {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind stub");
            let addr = listener.local_addr().expect("stub addr").to_string();
            let seen = Arc::new(Mutex::new(Vec::new()));
            let route: Arc<Handler> = Arc::new(route);
            let log = seen.clone();
            std::thread::spawn(move || {
                for conn in listener.incoming().flatten() {
                    let (route, log) = (route.clone(), log.clone());
                    std::thread::spawn(move || serve(conn, route.as_ref(), &log));
                }
            });
            Self { addr, seen }
        }

        /// A [`Twilight`] whose every request goes to this stub.
        fn twilight(&self) -> Twilight {
            Twilight {
                client: twilight_http::Client::builder()
                    .token("stub-token".to_owned())
                    .proxy(self.addr.clone(), true)
                    .ratelimiter(None)
                    .build(),
            }
        }

        fn requests(&self) -> Vec<Seen> {
            self.seen.lock().expect("stub log").clone()
        }

        fn last(&self) -> Seen {
            self.requests().pop().expect("a request reached the stub")
        }
    }

    fn serve(conn: std::net::TcpStream, route: &Handler, log: &Mutex<Vec<Seen>>) {
        let Ok(mut writer) = conn.try_clone() else {
            return;
        };
        let mut reader = BufReader::new(conn);
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap_or(0) == 0 {
                return;
            }
            let mut parts = line.split_whitespace();
            let (Some(method), Some(target)) = (parts.next(), parts.next()) else {
                return;
            };
            let (method, target) = (method.to_owned(), target.to_owned());
            let mut length = 0usize;
            loop {
                let mut header = String::new();
                if reader.read_line(&mut header).unwrap_or(0) == 0 {
                    return;
                }
                let header = header.trim_end();
                if header.is_empty() {
                    break;
                }
                if let Some((name, value)) = header.split_once(':')
                    && name.eq_ignore_ascii_case("content-length")
                {
                    length = value.trim().parse().unwrap_or(0);
                }
            }
            let mut body = vec![0; length];
            if reader.read_exact(&mut body).is_err() {
                return;
            }
            let seen = Seen {
                method,
                target,
                body: String::from_utf8_lossy(&body).into_owned(),
            };
            let (status, payload) = route(&seen);
            log.lock().expect("stub log").push(seen);
            let head = format!(
                "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
                payload.len()
            );
            if writer
                .write_all(head.as_bytes())
                .and_then(|()| writer.write_all(payload.as_bytes()))
                .is_err()
            {
                return;
            }
        }
    }

    fn message_json(message: u64) -> String {
        serde_json::json!({
            "attachments": [],
            "author": {"id": "2", "username": "bot", "discriminator": "0", "avatar": null},
            "channel_id": "7",
            "content": "",
            "edited_timestamp": null,
            "embeds": [],
            "id": message.to_string(),
            "mention_everyone": false,
            "mention_roles": [],
            "mentions": [],
            "pinned": false,
            "timestamp": STAMP,
            "tts": false,
            "type": 0,
        })
        .to_string()
    }

    fn metadata(archived: bool, locked: bool) -> Value {
        serde_json::json!({
            "archived": archived,
            "auto_archive_duration": 60,
            "archive_timestamp": STAMP,
            "locked": locked,
        })
    }

    /// A channel record: `kind` 11 is a public thread, 0 a guild text channel, 1 a DM.
    fn channel_json(
        channel: u64,
        kind: u8,
        guild: Option<u64>,
        parent: Option<u64>,
        meta: Option<Value>,
    ) -> Value {
        let mut json = serde_json::json!({"id": channel.to_string(), "type": kind});
        if let Some(guild) = guild {
            json["guild_id"] = guild.to_string().into();
        }
        if let Some(parent) = parent {
            json["parent_id"] = parent.to_string().into();
        }
        if let Some(meta) = meta {
            json["thread_metadata"] = meta;
        }
        json
    }

    fn thread_json(thread: u64, parent: u64, last: Option<u64>) -> Value {
        let mut json = channel_json(
            thread,
            11,
            Some(3),
            Some(parent),
            Some(metadata(true, false)),
        );
        if let Some(last) = last {
            json["last_message_id"] = last.to_string().into();
        }
        json
    }

    fn listing(threads: &[Value], has_more: Option<bool>) -> Answer {
        let mut json = serde_json::json!({"threads": threads, "members": []});
        if let Some(has_more) = has_more {
            json["has_more"] = has_more.into();
        }
        (200, json.to_string())
    }

    fn chan(channel: u64) -> Id<ChannelMarker> {
        Id::new(channel)
    }

    fn at(channel: u64, message: u64) -> MessageRef {
        MessageRef {
            channel: chan(channel),
            message: Id::new(message),
        }
    }

    fn click() -> Interaction {
        Interaction {
            application_id: Id::new(1),
            id: Id::new(2),
            token: "click-token".to_owned(),
            message: None,
            acknowledged: false,
        }
    }

    fn small_embed(description: &str) -> Embed {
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

    fn row() -> Component {
        Component::ActionRow(ActionRow {
            id: None,
            components: vec![delete_button()],
        })
    }

    /// What a healthy Discord answers to the routes the simple calls use.
    fn happy(seen: &Seen) -> Answer {
        let none = (204, String::new());
        match (seen.method.as_str(), seen.path()) {
            ("POST", "/channels/7/messages") => (200, message_json(1001)),
            ("GET", "/channels/7/messages") => {
                (200, format!("[{},{}]", message_json(30), message_json(20)))
            }
            ("GET", "/channels/7/messages/9") | ("PATCH", "/channels/7/messages/9") => {
                (200, message_json(9))
            }
            ("PATCH", "/webhooks/1/click-token/messages/@original") => (200, message_json(9)),
            ("DELETE", "/channels/7/messages/9")
            | ("POST", "/channels/7/messages/bulk-delete")
            | ("DELETE", "/channels/7")
            | ("PUT", "/channels/5/thread-members/42")
            | ("POST", "/interactions/2/click-token/callback") => none,
            ("PUT" | "DELETE", path) if path.starts_with("/channels/7/messages/9/reactions/") => {
                none
            }
            ("PATCH", "/channels/7") => {
                (200, channel_json(7, 11, Some(3), Some(5), None).to_string())
            }
            ("POST", "/channels/7/messages/9/threads") => (
                200,
                channel_json(55, 11, Some(3), Some(7), None).to_string(),
            ),
            _ => (
                404,
                r#"{"code":10003,"message":"Unknown Channel"}"#.to_owned(),
            ),
        }
    }

    #[tokio::test]
    async fn twilight_new_prefixes_the_token_as_a_bot() {
        let twilight = Twilight::new("abc".to_owned());
        assert_eq!(twilight.client.token(), Some("Bot abc"));
    }

    #[tokio::test]
    async fn twilight_sends_text_embeds_and_buttons_as_json() {
        let stub = Stub::start(happy);
        let message = Message {
            content: "hello".to_owned(),
            embeds: vec![small_embed("page")],
            components: vec![row()],
            ..Message::default()
        };
        let sent = stub.twilight().send(chan(7), &message).await;
        assert_eq!(sent, Ok(Id::new(1001)));
        let request = stub.last();
        assert_eq!(request.method, "POST");
        let body = request.json();
        assert_eq!(body["content"], "hello");
        assert_eq!(body["embeds"][0]["description"], "page");
        assert_eq!(
            body["components"][0]["components"][0]["label"],
            DELETE_LABEL
        );
        assert!(body.get("flags").is_none(), "{body}");
    }

    #[tokio::test]
    async fn twilight_sends_a_v2_layout_with_the_components_v2_flag() {
        use twilight_model::channel::message::component::{Container, TextDisplay};
        let stub = Stub::start(happy);
        let message = Message {
            components: vec![Component::Container(Container {
                id: None,
                accent_color: None,
                spoiler: None,
                components: vec![Component::TextDisplay(TextDisplay {
                    id: None,
                    content: "card".to_owned(),
                })],
            })],
            v2: true,
            ..Message::default()
        };
        stub.twilight()
            .send(chan(7), &message)
            .await
            .expect("send v2");
        let body = stub.last().json();
        assert_eq!(body["flags"], MessageFlags::IS_COMPONENTS_V2.bits());
        assert_eq!(body["components"][0]["components"][0]["content"], "card");
        assert!(body.get("content").is_none(), "{body}");
    }

    fn owner_out(stub: &Stub, owner: Option<u64>) -> Out {
        Out::new(Arc::new(stub.twilight()), SharedRedactor::default())
            .with_owner(owner.map(Id::new))
    }

    #[tokio::test]
    async fn a_notify_message_starts_with_the_owner_mention_and_only_the_owner_may_ping() {
        let stub = Stub::start(happy);
        let out = owner_out(&stub, Some(42));
        let message = Message {
            content: "done @everyone <@99>".to_owned(),
            notify: true,
            ..Message::default()
        };
        out.send(chan(7), &message).await.expect("send");
        let body = stub.last().json();
        assert_eq!(body["content"], "<@42> done @everyone <@99>");
        assert_eq!(body["allowed_mentions"]["parse"], serde_json::json!([]));
        assert_eq!(body["allowed_mentions"]["users"], serde_json::json!(["42"]));
    }

    #[tokio::test]
    async fn an_unflagged_message_has_no_mention_but_still_limits_pings() {
        let stub = Stub::start(happy);
        let out = owner_out(&stub, Some(42));
        let message = Message {
            content: "hi <@42>".to_owned(),
            ..Message::default()
        };
        out.send(chan(7), &message).await.expect("send");
        let body = stub.last().json();
        assert_eq!(body["content"], "hi <@42>");
        assert_eq!(body["allowed_mentions"]["parse"], serde_json::json!([]));
    }

    #[tokio::test]
    async fn no_owner_id_means_no_mention_and_nobody_may_be_pinged() {
        let stub = Stub::start(happy);
        let out = owner_out(&stub, None);
        let message = Message {
            content: "answer".to_owned(),
            notify: true,
            ..Message::default()
        };
        out.send(chan(7), &message).await.expect("send");
        let body = stub.last().json();
        assert_eq!(body["content"], "answer");
        assert_eq!(body["allowed_mentions"]["parse"], serde_json::json!([]));
        assert!(body["allowed_mentions"]["users"].is_null(), "{body}");
    }

    #[tokio::test]
    async fn a_notify_v2_message_gets_a_leading_text_display_and_no_content() {
        use twilight_model::channel::message::component::{Container, TextDisplay};
        let stub = Stub::start(happy);
        let out = owner_out(&stub, Some(42));
        let message = Message {
            components: vec![Component::Container(Container {
                id: None,
                accent_color: None,
                spoiler: None,
                components: vec![Component::TextDisplay(TextDisplay {
                    id: None,
                    content: "card".to_owned(),
                })],
            })],
            v2: true,
            notify: true,
            ..Message::default()
        };
        out.send(chan(7), &message).await.expect("send v2");
        let body = stub.last().json();
        assert_eq!(body["components"][0]["content"], "<@42>");
        assert_eq!(body["components"][1]["components"][0]["content"], "card");
        assert!(body.get("content").is_none(), "{body}");
    }

    #[tokio::test]
    async fn twilight_sends_files_as_a_multipart_upload() {
        let stub = Stub::start(happy);
        let message = Message {
            content: "see file".to_owned(),
            files: vec![File {
                name: "log.txt".to_owned(),
                bytes: b"line one".to_vec(),
            }],
            ..Message::default()
        };
        stub.twilight()
            .send(chan(7), &message)
            .await
            .expect("send file");
        let body = stub.last().body;
        for needle in ["log.txt", "line one", "see file"] {
            assert!(body.contains(needle), "{needle} missing: {body}");
        }
    }

    #[tokio::test]
    async fn twilight_edit_sets_only_the_fields_given() {
        let stub = Stub::start(happy);
        let twilight = stub.twilight();
        let all = Edit {
            content: Some(String::new()),
            embeds: Some(vec![small_embed("new")]),
            components: Some(vec![row()]),
            ..Edit::default()
        };
        twilight.edit(at(7, 9), &all).await.expect("edit all");
        let request = stub.last();
        assert_eq!(
            (request.method.as_str(), request.path()),
            ("PATCH", "/channels/7/messages/9")
        );
        let body = request.json();
        assert_eq!(body["content"], Value::Null);
        assert_eq!(body["embeds"][0]["description"], "new");
        assert_eq!(
            body["components"][0]["components"][0]["custom_id"],
            DELETE_CUSTOM_ID
        );

        let only_text = Edit {
            content: Some("words".to_owned()),
            v2: true,
            ..Edit::default()
        };
        twilight
            .edit(at(7, 9), &only_text)
            .await
            .expect("edit text");
        let body = stub.last().json();
        assert_eq!(body["content"], "words");
        assert_eq!(body["flags"], MessageFlags::IS_COMPONENTS_V2.bits());
        assert!(
            body.get("embeds").is_none() && body.get("components").is_none(),
            "{body}"
        );
    }

    #[tokio::test]
    async fn twilight_deletes_and_looks_up_messages() {
        let stub = Stub::start(happy);
        let twilight = stub.twilight();
        twilight.delete(at(7, 9)).await.expect("delete");
        assert_eq!(stub.last().method, "DELETE");
        twilight.channel_message(at(7, 9)).await.expect("lookup");
        assert_eq!(
            (stub.last().method.clone(), stub.last().path().to_owned()),
            ("GET".to_owned(), "/channels/7/messages/9".to_owned())
        );
        let gone = twilight.channel_message(at(7, 10)).await;
        assert!(gone.expect_err("unknown message").is_dead());
    }

    #[tokio::test]
    async fn twilight_answers_a_click_with_a_deferred_update_a_modal_or_an_edit() {
        let stub = Stub::start(happy);
        let twilight = stub.twilight();
        twilight.defer_update(&click()).await.expect("defer");
        assert_eq!(stub.last().json()["type"], 6);

        let modal = Modal {
            custom_id: "ask".to_owned(),
            title: "Ask".to_owned(),
            inputs: vec![
                Input {
                    value: Some("prefill".to_owned()),
                    ..Input::required("Name", "who", 1, 20)
                },
                Input {
                    value: Some(String::new()),
                    required: false,
                    paragraph: true,
                    ..Input::required("Empty", "", 0, 5)
                },
            ],
        };
        twilight.modal(&click(), &modal).await.expect("modal");
        let body = stub.last().json();
        assert_eq!(body["type"], 9);
        assert_eq!(body["data"]["custom_id"], "ask");
        assert_eq!(body["data"]["title"], "Ask");
        let first = &body["data"]["components"][0];
        assert_eq!(first["label"], "Name");
        assert_eq!(first["component"]["custom_id"], "f0");
        assert_eq!(first["component"]["placeholder"], "who");
        assert_eq!(first["component"]["value"], "prefill");
        assert_eq!(first["component"]["max_length"], 20);
        assert_eq!(first["component"]["style"], 1, "a plain input is Short");
        let second = &body["data"]["components"][1]["component"];
        assert_eq!(second["custom_id"], "f1");
        assert_eq!(
            second["style"], 2,
            "paragraph renders TextInputStyle::Paragraph"
        );
        assert_eq!(second["required"], false);
        assert!(
            second.get("placeholder").is_none() && second.get("value").is_none(),
            "{second}"
        );

        let edit = Edit {
            content: Some("done".to_owned()),
            ..Edit::default()
        };
        twilight
            .edit_original(&click(), &edit)
            .await
            .expect("edit original");
        let request = stub.last();
        assert_eq!(request.path(), "/webhooks/1/click-token/messages/@original");
        assert_eq!(request.json()["content"], "done");
    }

    #[tokio::test]
    async fn twilight_lists_message_ids_with_and_without_a_cursor() {
        let stub = Stub::start(happy);
        let twilight = stub.twilight();
        let ids = twilight.message_ids(chan(7), None, 50).await.expect("ids");
        assert_eq!(ids, [Id::new(30), Id::new(20)]);
        let query = stub.last().query().to_owned();
        assert!(
            query.contains("limit=50") && !query.contains("before"),
            "{query}"
        );
        twilight
            .message_ids(chan(7), Some(Id::new(40)), 2)
            .await
            .expect("ids before");
        let query = stub.last().query().to_owned();
        assert!(
            query.contains("before=40") && query.contains("limit=2"),
            "{query}"
        );
    }

    #[tokio::test]
    async fn twilight_bulk_deletes_ids_and_refuses_one() {
        let stub = Stub::start(happy);
        let twilight = stub.twilight();
        twilight
            .delete_messages(chan(7), &[Id::new(30), Id::new(20)])
            .await
            .expect("bulk delete");
        assert_eq!(
            stub.last().json()["messages"],
            serde_json::json!(["30", "20"])
        );
        let seen = stub.requests().len();
        let one = twilight.delete_messages(chan(7), &[Id::new(30)]).await;
        assert!(matches!(one, Err(Error::Other(_))), "{one:?}");
        assert_eq!(stub.requests().len(), seen, "one id never reaches Discord");
    }

    #[tokio::test]
    async fn twilight_reads_channel_state_guild_and_thread_parent() {
        let stub = Stub::start(|seen| match seen.path() {
            "/channels/7" => (200, channel_json(7, 0, Some(3), None, None).to_string()),
            "/channels/8" => (
                200,
                channel_json(8, 11, Some(3), Some(7), Some(metadata(false, false))).to_string(),
            ),
            "/channels/9" => (
                200,
                channel_json(9, 11, Some(3), Some(7), Some(metadata(true, false))).to_string(),
            ),
            "/channels/10" => (
                200,
                channel_json(10, 11, Some(3), Some(7), Some(metadata(false, true))).to_string(),
            ),
            "/channels/11" => (200, channel_json(11, 1, None, None, None).to_string()),
            _ => happy(seen),
        });
        let twilight = stub.twilight();
        let state = |n| twilight.channel_state(chan(n));
        assert_eq!(state(7).await, Ok(ChannelState::Open));
        assert_eq!(state(8).await, Ok(ChannelState::Open));
        assert_eq!(state(9).await, Ok(ChannelState::Closed));
        assert_eq!(state(10).await, Ok(ChannelState::Closed));
        assert!(state(99).await.expect_err("unknown channel").is_dead());

        assert_eq!(twilight.guild_of(chan(7)).await, Ok(Some(Id::new(3))));
        assert_eq!(twilight.guild_of(chan(11)).await, Ok(None));

        assert_eq!(twilight.thread_parent(chan(8)).await, Ok(Some(chan(7))));
        assert_eq!(twilight.thread_parent(chan(7)).await, Ok(None));
    }

    #[tokio::test]
    async fn twilight_threads_merge_active_and_paged_archived_listings() {
        let stub = Stub::start(
            |seen| match (seen.path(), seen.query().contains("before=")) {
                ("/channels/7", _) => (200, channel_json(7, 0, Some(3), None, None).to_string()),
                ("/guilds/3/threads/active", _) => {
                    listing(&[thread_json(60, 7, None), thread_json(61, 99, None)], None)
                }
                ("/channels/7/threads/archived/public", false) => listing(
                    &[thread_json(60, 7, None), thread_json(62, 7, Some(777))],
                    Some(true),
                ),
                ("/channels/7/threads/archived/public", true) => {
                    listing(&[thread_json(63, 7, None)], Some(true))
                }
                ("/channels/7/threads/archived/private", _) => (
                    403,
                    r#"{"code":50001,"message":"Missing Access"}"#.to_owned(),
                ),
                _ => happy(seen),
            },
        );
        let found = stub.twilight().threads(chan(7)).await.expect("threads");
        assert_eq!(
            found,
            [
                ThreadInfo {
                    id: chan(60),
                    last_message: None
                },
                ThreadInfo {
                    id: chan(62),
                    last_message: Some(Id::new(777))
                },
                ThreadInfo {
                    id: chan(63),
                    last_message: None
                },
            ]
        );
        let paths: Vec<String> = stub
            .requests()
            .iter()
            .map(|seen| seen.path().to_owned())
            .collect();
        assert_eq!(
            paths
                .iter()
                .filter(|p| p.ends_with("archived/public"))
                .count(),
            2,
            "{paths:?}"
        );
        assert!(
            paths.iter().any(|p| p.ends_with("archived/private")),
            "the failing listing was still asked: {paths:?}"
        );
    }

    #[tokio::test]
    async fn twilight_threads_of_a_dm_page_the_private_archive_only() {
        let stub = Stub::start(
            |seen| match (seen.path(), seen.query().contains("before=")) {
                ("/channels/7", _) => (200, channel_json(7, 1, None, None, None).to_string()),
                ("/channels/7/threads/archived/public", _) => listing(&[], None),
                ("/channels/7/threads/archived/private", false) => {
                    listing(&[thread_json(70, 7, None)], Some(true))
                }
                ("/channels/7/threads/archived/private", true) => {
                    listing(&[thread_json(71, 7, None)], Some(false))
                }
                _ => happy(seen),
            },
        );
        let found = stub.twilight().threads(chan(7)).await.expect("threads");
        let ids: Vec<u64> = found.iter().map(|thread| thread.id.get()).collect();
        assert_eq!(ids, [70, 71]);
        assert!(
            stub.requests()
                .iter()
                .all(|seen| !seen.path().contains("/guilds/")),
            "a DM has no guild to list active threads of"
        );
    }

    #[tokio::test]
    async fn twilight_threads_fail_when_the_channel_lookup_fails() {
        let stub = Stub::start(happy);
        let failed = stub.twilight().threads(chan(99)).await;
        assert!(failed.expect_err("unknown channel").is_dead());
    }

    #[tokio::test]
    async fn twilight_channel_calls_hit_their_routes() {
        let stub = Stub::start(happy);
        let twilight = stub.twilight();
        twilight
            .delete_channel(chan(7))
            .await
            .expect("delete channel");
        assert_eq!(
            (stub.last().method.clone(), stub.last().path().to_owned()),
            ("DELETE".to_owned(), "/channels/7".to_owned())
        );

        let thread = twilight
            .create_thread_from_message(at(7, 9), "topic")
            .await
            .expect("thread");
        assert_eq!(thread, chan(55));
        assert_eq!(stub.last().json()["name"], "topic");

        twilight
            .add_thread_member(chan(5), Id::new(42))
            .await
            .expect("member");
        assert_eq!(
            (stub.last().method.clone(), stub.last().path().to_owned()),
            ("PUT".to_owned(), "/channels/5/thread-members/42".to_owned())
        );

        twilight
            .update_channel_name(chan(7), "renamed")
            .await
            .expect("rename");
        assert_eq!(stub.last().json()["name"], "renamed");
        let invalid = twilight.update_channel_name(chan(7), "").await;
        assert!(matches!(invalid, Err(Error::Other(_))), "{invalid:?}");
    }

    #[tokio::test]
    async fn twilight_adds_and_removes_the_status_reaction() {
        let stub = Stub::start(happy);
        let twilight = stub.twilight();
        twilight.react(at(7, 9), "⏳", true).await.expect("add");
        let added = stub.last();
        twilight.react(at(7, 9), "⏳", false).await.expect("remove");
        let removed = stub.last();
        assert_eq!(
            (added.method.as_str(), removed.method.as_str()),
            ("PUT", "DELETE")
        );
        for request in [added, removed] {
            assert!(request.path().ends_with("/@me"), "{}", request.target);
            assert!(
                request.path().contains("/messages/9/reactions/"),
                "{}",
                request.target
            );
        }
    }

    #[tokio::test]
    async fn twilight_maps_discord_errors_into_the_error_type() {
        let stub = Stub::start(|seen| match seen.path() {
            "/channels/1/messages/1" => (
                403,
                r#"{"code":50001,"message":"Missing Access"}"#.to_owned(),
            ),
            "/channels/2/messages/1" => (
                400,
                r#"{"global":false,"message":"slow down","retry_after":1.5}"#.to_owned(),
            ),
            "/channels/3/messages/1" => (400, r#"{"embed":["fields"]}"#.to_owned()),
            "/channels/4/messages/1" => (502, "<html>bad gateway</html>".to_owned()),
            "/channels/5" => (200, "{}".to_owned()),
            _ => happy(seen),
        });
        let twilight = stub.twilight();

        let denied = twilight.channel_message(at(1, 1)).await.expect_err("403");
        assert_eq!(denied.status(), Some(403));
        assert!(denied.is_dead() && !denied.is_transient(), "{denied:?}");
        assert!(matches!(
            &denied,
            Error::Http {
                code: Some(50001),
                retry_after: None,
                ..
            }
        ));

        let limited = twilight
            .channel_message(at(2, 1))
            .await
            .expect_err("limited");
        assert!(
            matches!(&limited, Error::Http { status: 400, code: None, retry_after: Some(s), .. } if *s == 1.5),
            "{limited:?}"
        );
        assert_eq!(limited.retry_after(), Duration::from_millis(1500));

        let malformed = twilight
            .channel_message(at(3, 1))
            .await
            .expect_err("message error");
        assert!(
            matches!(&malformed, Error::Http { status: 400, code: None, retry_after: None, message } if message.contains("message fields invalid")),
            "{malformed:?}"
        );

        let page = twilight
            .channel_message(at(4, 1))
            .await
            .expect_err("html page");
        assert!(
            matches!(&page, Error::Transport(text) if text.contains("<html>") || !text.is_empty()),
            "{page:?}"
        );
        assert!(page.is_transient());

        let undecodable = twilight
            .channel_state(chan(5))
            .await
            .expect_err("empty channel");
        assert!(matches!(undecodable, Error::Other(_)), "{undecodable:?}");

        let too_long = Message {
            content: "x".repeat(2001),
            ..Message::default()
        };
        let refused = twilight.send(chan(7), &too_long).await;
        assert!(matches!(refused, Err(Error::Other(_))), "{refused:?}");
    }

    #[tokio::test]
    async fn twilight_reports_a_refused_connection_as_transport() {
        let closed = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = closed.local_addr().expect("addr").to_string();
        drop(closed);
        let twilight = Twilight {
            client: twilight_http::Client::builder()
                .token("t".to_owned())
                .proxy(addr, true)
                .ratelimiter(None)
                .build(),
        };
        let error = twilight
            .delete(at(7, 9))
            .await
            .expect_err("nothing listens");
        assert!(
            matches!(&error, Error::Transport(text) if text.contains(": ")),
            "{error:?}"
        );
        assert!(error.is_transient());
    }

    #[tokio::test]
    async fn twilight_stops_after_discord_answers_401() {
        let stub = Stub::start(|_| {
            (
                401,
                r#"{"code":0,"message":"401: Unauthorized"}"#.to_owned(),
            )
        });
        let twilight = stub.twilight();
        let first = twilight.delete(at(7, 9)).await.expect_err("401");
        assert_eq!(first.status(), Some(401));
        let second = twilight.delete(at(7, 9)).await.expect_err("remembered 401");
        assert!(
            matches!(
                &second,
                Error::Http {
                    status: 401,
                    code: None,
                    retry_after: None,
                    ..
                }
            ),
            "{second:?}"
        );
        assert_eq!(
            stub.requests().len(),
            1,
            "the second call never left the client"
        );
    }
}
