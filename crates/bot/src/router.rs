//! Component router: `saengharness:<kind>:<action>[:<id>]` ids, ownership and owner guard.
//!
//! Check order (docs/router.md): ownership (this bot's card, or a click in its channel or one
//! of that channel's threads; else no response, so the machine that owns it answers), then the
//! owner, then the kind. Never ephemeral.

mod agy_login;
mod clicks;
mod ge_login;
mod held;
mod login;

use std::sync::Arc;

use tokio::sync::mpsc::UnboundedSender;
use twilight_model::application::interaction::modal::ModalInteractionComponent;
use twilight_model::application::interaction::{Interaction as Gateway, InteractionData};
use twilight_model::channel::message::{Component, MessageFlags};
use twilight_model::id::Id;
use twilight_model::id::marker::{ChannelMarker, UserMarker};

use crate::cards::{Answer, Cards, PREFIX, disable_buttons};
use crate::claude::account_ui;
use crate::dashboard::{self, Dashboard};
use crate::dispatch::commands::Commands;
use crate::goal::Goals;
use crate::goal_ui;
use crate::held_notice;
use crate::llm_feedback;
use crate::memory_ui;
use crate::out::edit_queue::EditQueue;
use crate::out::{DeleteButton, Edit, Interaction, MessageRef};
use crate::preference::{self, Preferences};

/// A turn a card click starts: `text` as the owner's message in `channel`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Turn {
    pub channel: Id<ChannelMarker>,
    pub text: String,
    /// The job's kind: [`TurnKind::Owner`] for a card that carries the owner's pick,
    /// [`TurnKind::FeedbackAsk`] for the feedback card's button.
    pub kind: crate::dispatch::TurnKind,
}

/// One component click, as the router reads it.
pub struct Click {
    pub custom_id: String,
    pub user: Option<Id<UserMarker>>,
    /// Where it was clicked: a channel, or a thread of `parent`.
    pub channel: Option<Id<ChannelMarker>>,
    pub parent: Option<Id<ChannelMarker>>,
    pub interaction: Interaction,
    /// The clicked message's components, as Discord holds them.
    pub components: Vec<Component>,
    /// The clicked message is Components V2.
    pub v2: bool,
    /// A select's chosen values; empty for a button.
    pub values: Vec<String>,
}

impl Click {
    /// The click in a gateway interaction; None when it is no component click. The thread
    /// parent comes from Discord's partial channel when it is a thread; without one the channel
    /// id decides alone.
    pub fn from_interaction(interaction: &Gateway) -> Option<Self> {
        let (custom_id, values) = match &interaction.data {
            Some(InteractionData::MessageComponent(data)) => {
                (data.custom_id.clone(), data.values.clone())
            }
            // A modal submit: the typed texts are the values, in input order.
            Some(InteractionData::ModalSubmit(data)) => {
                (data.custom_id.clone(), modal_text(&data.components))
            }
            _ => return None,
        };
        #[allow(deprecated)]
        let channel_id = interaction.channel_id;
        let channel = interaction.channel.as_ref();
        let message = interaction.message.as_ref();
        Some(Self {
            custom_id,
            user: interaction.author_id(),
            channel: channel.map(|channel| channel.id).or(channel_id),
            // A text channel's `parent_id` is its category, not a thread parent.
            parent: channel
                .filter(|channel| channel.kind.is_thread())
                .and_then(|channel| channel.parent_id),
            interaction: Interaction {
                application_id: interaction.application_id,
                id: interaction.id,
                token: interaction.token.clone(),
                message: message.map(|message| MessageRef {
                    channel: message.channel_id,
                    message: message.id,
                }),
                acknowledged: false,
            },
            components: message
                .map(|message| message.components.clone())
                // silent-ok: no source message means no components; empty Vec is the default
                .unwrap_or_default(),
            v2: message
                .and_then(|message| message.flags)
                .is_some_and(|flags| flags.contains(MessageFlags::IS_COMPONENTS_V2)),
            values,
        })
    }
}

/// `components` with only the `ActionRow` button `custom_id` disabled; the rest stay pressable.
fn disable_one(components: &[Component], custom_id: &str) -> Vec<Component> {
    let mut components = components.to_vec();
    for component in &mut components {
        if let Component::ActionRow(row) = component {
            for button in &mut row.components {
                if let Component::Button(b) = button
                    && b.custom_id.as_deref() == Some(custom_id)
                {
                    b.disabled = true;
                }
            }
        }
    }
    components
}

/// Every text input's value in a modal submit, in order.
fn modal_text(components: &[ModalInteractionComponent]) -> Vec<String> {
    components
        .iter()
        .flat_map(|c| match c {
            ModalInteractionComponent::TextInput(input) => vec![input.value.clone()],
            ModalInteractionComponent::Label(label) => {
                modal_text(std::slice::from_ref(&*label.component))
            }
            ModalInteractionComponent::ActionRow(row) => modal_text(&row.components),
            _ => Vec::new(),
        })
        .collect()
}

/// Answers this bot's component clicks.
pub struct Router {
    queue: EditQueue,
    cards: Arc<Cards>,
    /// This bot's channel; None owns every click.
    main: Option<Id<ChannelMarker>>,
    /// The only user whose clicks act; None lets everyone.
    owner: Option<Id<UserMarker>>,
    turns: UnboundedSender<Turn>,
    /// Answers [`dashboard::KIND`] clicks; None acks them.
    dashboard: Option<Arc<Dashboard>>,
    /// Answers the command cards (progress offer, 💀, session limit, usage, account panel);
    /// None acks them.
    commands: Option<Arc<Commands>>,
    /// Answers the preference cards; None acks them.
    preferences: Option<Arc<Preferences>>,
    /// Answers the gate cards; None acks them.
    gates: Option<Arc<crate::gate::GateStore>>,
    /// Answers the goal cards; None acks them.
    goals: Option<Arc<Goals>>,
    /// Starts the goal confirm press's first turn (`goal_ui::first_turn`); None = dropped.
    jobs: Option<Arc<dyn crate::dispatch::commands::JobControl>>,
    /// Answers the `!terminal` pager; None acks it.
    terminal: Option<Arc<crate::terminal::Terminal>>,
    /// Answers the `!ls` / `!explorer` card; None acks it.
    explorer: Option<Arc<crate::explorer::Explorer>>,
    /// Answers the `!key` card and its modal; None acks them.
    key_entry: Option<Arc<crate::key_entry::KeyEntry>>,
    /// The account panel's running `claude auth login` flows.
    logins: Arc<login::Logins>,
    /// The `!agy login` sign-in the 📋 button feeds; None = `agy::login::installed()`.
    agy_login: Option<Arc<crate::agy::login::Login>>,
    /// Answers the owner approval cards (`approval_card`); None acks them.
    approvals: Option<Arc<crate::session::SessionStore>>,
    /// Replays a held card's `Send now` as a typed owner turn; None = the press is dropped (ERROR).
    held: Option<crate::held_message::Replay>,
}

impl Router {
    pub fn new(
        queue: EditQueue,
        cards: Arc<Cards>,
        main: Option<Id<ChannelMarker>>,
        owner: Option<Id<UserMarker>>,
        turns: UnboundedSender<Turn>,
    ) -> Self {
        Self {
            queue,
            cards,
            main,
            owner,
            turns,
            dashboard: None,
            commands: None,
            preferences: None,
            gates: None,
            goals: None,
            jobs: None,
            terminal: None,
            explorer: None,
            key_entry: None,
            logins: Arc::new(login::Logins::standard()),
            agy_login: None,
            approvals: None,
            held: None,
        }
    }

    /// Where a held card's `Send now` goes (`held_message`): the gate replies and the job queue.
    pub fn with_held(mut self, replay: crate::held_message::Replay) -> Self {
        self.held = Some(replay);
        self
    }

    /// The thread sessions the approval card clicks write their grant and decision under.
    pub fn with_approvals(mut self, sessions: Option<Arc<crate::session::SessionStore>>) -> Self {
        self.approvals = sessions;
        self
    }

    /// The agy sign-in the `!agy login` 📋 button feeds (tests; boot uses the installed one).
    pub fn with_agy_login(mut self, login: Arc<crate::agy::login::Login>) -> Self {
        self.agy_login = Some(login);
        self
    }

    /// How long a login card takes a code (default `LOGIN_TIMEOUT_S`).
    pub fn with_login_timeout(mut self, timeout: std::time::Duration) -> Self {
        self.logins = Arc::new(login::Logins::new(timeout));
        self
    }

    pub fn with_terminal(mut self, terminal: Arc<crate::terminal::Terminal>) -> Self {
        self.terminal = Some(terminal);
        self
    }

    pub fn with_explorer(mut self, explorer: Arc<crate::explorer::Explorer>) -> Self {
        self.explorer = Some(explorer);
        self
    }

    pub fn with_key_entry(mut self, key_entry: Arc<crate::key_entry::KeyEntry>) -> Self {
        self.key_entry = Some(key_entry);
        self
    }

    pub fn with_preferences(mut self, preferences: Option<Arc<Preferences>>) -> Self {
        self.preferences = preferences;
        self
    }

    pub fn with_gates(mut self, gates: Option<Arc<crate::gate::GateStore>>) -> Self {
        self.gates = gates;
        self
    }

    pub fn with_goals(mut self, goals: Option<Arc<Goals>>) -> Self {
        self.goals = goals;
        self
    }

    /// The job side the goal confirm press starts its first turn on (the `!goal go` path).
    pub fn with_jobs(
        mut self,
        jobs: Option<Arc<dyn crate::dispatch::commands::JobControl>>,
    ) -> Self {
        self.jobs = jobs;
        self
    }

    pub fn with_commands(mut self, commands: Arc<Commands>) -> Self {
        self.commands = Some(commands);
        self
    }

    pub fn with_dashboard(mut self, dashboard: Arc<Dashboard>) -> Self {
        self.dashboard = Some(dashboard);
        self
    }

    pub async fn click(&self, mut click: Click) {
        if !self.owns(&click) {
            tracing::info!(
                custom_id = %click.custom_id,
                channel = ?click.channel.map(Id::get),
                outcome = "skipped",
                reason = "another bot's click",
                "router: click ownership"
            );
            return;
        }
        if self.owner.is_some_and(|owner| click.user != Some(owner)) {
            tracing::info!(
                custom_id = %click.custom_id,
                user = ?click.user.map(Id::get),
                outcome = "acked only",
                reason = "not the owner",
                "router: owner guard"
            );
            self.ack(&click.interaction).await;
            return;
        }
        let kind = click
            .custom_id
            .strip_prefix(PREFIX)
            .map(|rest| rest.split_once(':').map_or(rest, |(kind, _)| kind));
        tracing::info!(
            custom_id = %click.custom_id,
            kind = kind.unwrap_or(""),
            "router: click"
        );
        if let Some(name) = crate::feature_usage::click_name(&click.custom_id) {
            crate::feature_usage::hit(&name);
        }
        match kind {
            Some("delete") => self.delete(&click.interaction).await,
            Some("ask" | "followup") => self.answer(click).await,
            Some(llm_feedback::KIND) => self.feedback(click).await,
            Some(llm_feedback::SYNC_DOCS_KIND) => self.sync_docs(click).await,
            Some(crate::compact_button::KIND) => self.compact(click).await,
            Some(crate::marker_feedback::KIND) => self.marker_fix(click).await,
            Some(crate::memory_tool::REVIEW_KIND) => self.memory_review(click).await,
            Some(preference::KIND) => self.preference(click).await,
            Some(goal_ui::KIND) => self.goal(click).await,
            Some(crate::owner_emails::KIND) => self.owner_emails(click).await,
            Some(crate::thread_settings::KIND) => self.thread_settings(click).await,
            Some(crate::keeper::ui::KIND) => self.kept(click).await,
            Some(crate::tool_ui::KIND) => self.tool(click).await,
            Some(crate::wakeup::KIND) => self.wakeup(click).await,
            Some(crate::approval_card::KIND) => self.approve(click).await,
            Some(crate::models_card::KIND) => self.models(click).await,
            Some(crate::prompt_eval_ui::KIND) => self.eval(click).await,
            Some(held_notice::KIND) => {
                held_notice::click(
                    &self.queue,
                    &self.cards,
                    &mut click.interaction,
                    &click.custom_id,
                )
                .await
            }
            Some(crate::self_repair::KIND) => self.repair(click).await,
            Some(crate::agy::login::KIND) => self.agy_login(click).await,
            Some(crate::ge_web::login_card::KIND) => self.ge_login(click).await,
            Some(crate::bsk_setup::KIND) => {
                let setup = self.commands.as_ref().and_then(|c| c.bsk.clone());
                crate::bsk_setup::click(setup, &self.queue, click).await
            }
            Some(crate::gate_card::KIND) => self.gate(click).await,
            Some(crate::held_message::KIND) => self.held(click).await,
            Some(crate::work::KIND) => self.work(click).await,
            Some(crate::terminal::KIND) => match &self.terminal {
                Some(terminal) => terminal.click(click).await,
                None => {
                    tracing::warn!(
                        custom_id = %click.custom_id,
                        reason = "no terminal",
                        "router: click acked only"
                    );
                    self.ack(&click.interaction).await;
                }
            },
            Some(crate::explorer::KIND) => match &self.explorer {
                Some(explorer) => explorer.click(click).await,
                None => {
                    tracing::warn!(
                        custom_id = %click.custom_id,
                        reason = "no explorer",
                        "router: click acked only"
                    );
                    self.ack(&click.interaction).await;
                }
            },
            Some(crate::key_entry::KIND) => match &self.key_entry {
                Some(key_entry) => key_entry.click(click).await,
                None => {
                    tracing::warn!(
                        custom_id = %click.custom_id,
                        reason = "no key entry",
                        "router: click acked only"
                    );
                    self.ack(&click.interaction).await;
                }
            },
            Some(dashboard::KIND) => match &self.dashboard {
                Some(dashboard) => dashboard.click(click).await,
                None => {
                    tracing::warn!(
                        custom_id = %click.custom_id,
                        reason = "no dashboard",
                        "router: click acked only"
                    );
                    self.ack(&click.interaction).await;
                }
            },
            Some(
                kind @ ("progress"
                | "kill"
                | "session_limit"
                | "usagedash"
                | account_ui::KIND
                | memory_ui::KIND
                | crate::job_hold::KIND
                | crate::update::KIND
                | crate::update::DROP_KIND),
            ) => match self.commands.clone() {
                Some(cmds) => {
                    let kind = kind.to_owned();
                    self.command_click(&cmds, &kind, click).await
                }
                None => {
                    tracing::warn!(
                        custom_id = %click.custom_id,
                        reason = "no commands",
                        "router: click acked only"
                    );
                    self.ack(&click.interaction).await;
                }
            },
            _ => {
                tracing::warn!(
                    custom_id = %click.custom_id,
                    reason = "unknown component",
                    "router: click acked only"
                );
                self.ack(&click.interaction).await;
            }
        }
    }

    /// The feedback card's one button (`saengharness:feedback:ask`): mark it pressed and start the
    /// feedback turn in that thread — the same enqueue a follow-up chip click makes, so no owner
    /// typing is needed and the model is asked once.
    async fn feedback(&self, mut click: Click) {
        let Some(channel) = click.channel else {
            tracing::warn!(
                custom_id = %click.custom_id,
                reason = "no channel",
                "router: feedback click skipped"
            );
            self.ack(&click.interaction).await;
            return;
        };
        if click.custom_id != llm_feedback::CUSTOM_ID {
            tracing::warn!(
                custom_id = %click.custom_id,
                reason = "unknown action",
                "router: feedback click acked only"
            );
            self.ack(&click.interaction).await;
            return;
        }
        tracing::info!(channel = channel.get(), "router: feedback click");
        let turn = Turn {
            channel,
            text: llm_feedback::ASK_PROMPT.to_owned(),
            kind: crate::dispatch::TurnKind::FeedbackAsk,
        };
        // ROADMAP §4 P3: the button is marked pressed only once the turn is queued; a dropped
        // turn acks the click and leaves the button pressable for a retry.
        if self.turns.send(turn).is_err() {
            tracing::error!(
                channel = channel.get(),
                reason = "no dispatcher",
                next = "click acked, button left enabled",
                "router: feedback turn dropped"
            );
            self.ack(&click.interaction).await;
            return;
        }
        // The card may also hold the sync-docs button: only this one is marked pressed.
        let edit = Edit {
            components: Some(disable_one(&click.components, llm_feedback::CUSTOM_ID)),
            v2: click.v2,
            delete_button: DeleteButton::Never,
            ..Edit::default()
        };
        self.queue.respond_edit(&mut click.interaction, edit).await;
    }

    /// The turn-end compact button (`saengharness:compact:arm`): toggle `armed` in the thread's
    /// session dir and edit the card to the armed / disarmed state.
    async fn compact(&self, mut click: Click) {
        let (Some(sessions), Some(channel)) = (self.approvals.clone(), click.channel) else {
            tracing::error!(op = "compact.button", outcome = "skipped", custom_id = %click.custom_id, channel = ?click.channel.map(Id::get), reason = "sessions or channel missing", next = "click acked only", "router: compact click");
            self.ack(&click.interaction).await;
            return;
        };
        if click.custom_id != crate::compact_button::CUSTOM_ID {
            tracing::warn!(custom_id = %click.custom_id, reason = "unknown action", "router: compact click acked only");
            self.ack(&click.interaction).await;
            return;
        }
        let dir = sessions.dir(channel.get());
        let armed = tokio::task::spawn_blocking(move || crate::compact_button::toggle(&dir))
            .await
            .unwrap_or_else(|error| {
                tracing::error!(op = "compact.button", channel = channel.get(), %error, "router: compact toggle task failed");
                None
            });
        let Some(armed) = armed else {
            tracing::error!(
                op = "compact.button",
                outcome = "write_failed",
                channel = channel.get(),
                next = "click acked, card unchanged",
                "router: compact click"
            );
            self.ack(&click.interaction).await;
            return;
        };
        tracing::info!(
            op = "compact.button",
            outcome = if armed { "armed" } else { "disarmed" },
            channel = channel.get(),
            "router: compact click"
        );
        let (content, components) = crate::compact_button::card_parts(armed);
        let edit = Edit {
            content: Some(content),
            components: Some(components),
            v2: click.v2,
            delete_button: DeleteButton::Never,
            ..Edit::default()
        };
        self.queue.respond_edit(&mut click.interaction, edit).await;
    }

    /// The post-turn sync-docs button (`saengharness:syncdocs:run`, docs/sync-docs.md): the
    /// `!sync-docs` flow — mark the thread synced, start the sync turn — then mark it pressed.
    async fn sync_docs(&self, mut click: Click) {
        let (Some(channel), Some(cmds)) = (click.channel, self.commands.as_ref()) else {
            tracing::warn!(
                op = "sync_docs.button",
                outcome = "skipped",
                custom_id = %click.custom_id,
                channel = ?click.channel.map(Id::get),
                error = "no channel or no commands",
                next = "click acked, button left enabled",
                "router: sync-docs click"
            );
            self.ack(&click.interaction).await;
            return;
        };
        if click.custom_id != llm_feedback::SYNC_DOCS_CUSTOM_ID {
            tracing::warn!(
                op = "sync_docs.button",
                outcome = "skipped",
                custom_id = %click.custom_id,
                error = "unknown action",
                next = "click acked",
                "router: sync-docs click"
            );
            self.ack(&click.interaction).await;
            return;
        }
        cmds.mark_synced(channel.get());
        let text = common::rule_hook::sync_docs::PROMPT.to_owned();
        self.start_bot_turn(&mut click, channel, text, "sync_docs.button")
            .await;
    }

    /// A turn-end button that starts a Bot turn (sync-docs, fix markers, review memory): queue
    /// `text` in `channel`, then mark only the clicked button pressed. A dropped turn acks the
    /// click and leaves the button pressable for a retry.
    async fn start_bot_turn(
        &self,
        click: &mut Click,
        channel: Id<ChannelMarker>,
        text: String,
        op: &'static str,
    ) {
        let turn = Turn {
            channel,
            text,
            kind: crate::dispatch::TurnKind::Bot,
        };
        if self.turns.send(turn).is_err() {
            tracing::warn!(
                op,
                outcome = "dropped",
                channel = channel.get(),
                error = "no dispatcher",
                next = "click acked, button left enabled",
                "router: button turn"
            );
            self.ack(&click.interaction).await;
            return;
        }
        tracing::info!(
            op,
            outcome = "started",
            channel = channel.get(),
            "router: button turn"
        );
        let edit = Edit {
            components: Some(disable_one(&click.components, &click.custom_id)),
            v2: click.v2,
            delete_button: DeleteButton::Never,
            ..Edit::default()
        };
        self.queue.respond_edit(&mut click.interaction, edit).await;
    }

    /// The turn-end "fix markers" button (`saengharness:markerfix:run`, design prompt-injections
    /// step 3 B): starts a turn with the marker-feedback note stored for the clicked notice.
    async fn marker_fix(&self, mut click: Click) {
        const OP: &str = "marker_feedback.button";
        let stored = match (click.channel, click.interaction.message) {
            (Some(_), Some(target)) if click.custom_id == crate::marker_feedback::CUSTOM_ID => {
                crate::marker_feedback::stored(&self.cards, target.message)
                    .map_err(|e| e.to_string())
            }
            _ => Err("no channel, no message or unknown action".to_owned()),
        };
        let (channel, text) = match (click.channel, stored) {
            (Some(channel), Ok(Some(text))) => (channel, text),
            (_, stored) => {
                let error = stored
                    .err()
                    .unwrap_or_else(|| "no stored feedback (expired)".to_owned()); // silent-ok: Ok(None) is the expired case named here
                tracing::warn!(op = OP, outcome = "skipped", custom_id = %click.custom_id, %error, next = "click acked", "router: fix-markers click");
                self.ack(&click.interaction).await;
                return;
            }
        };
        self.start_bot_turn(&mut click, channel, text, OP).await;
    }

    /// The turn-end "review memory" button (`saengharness:memreview:<tool|marker>`, design
    /// prompt-injections step 3 B): starts the review turn (`memory_tool::review_prompt`).
    async fn memory_review(&self, mut click: Click) {
        const OP: &str = "memory_nudge.button";
        let prompt = crate::memory_tool::review_prompt(&click.custom_id);
        let (Some(channel), Some(text)) = (click.channel, prompt) else {
            tracing::warn!(op = OP, outcome = "skipped", custom_id = %click.custom_id, error = "no channel or unknown action", next = "click acked", "router: review-memory click");
            self.ack(&click.interaction).await;
            return;
        };
        self.start_bot_turn(&mut click, channel, text.to_owned(), OP)
            .await;
    }

    /// Several machines share one Discord app: a click is this bot's when it lands on one of
    /// its cards, in its channel or in a thread of it.
    fn owns(&self, click: &Click) -> bool {
        let Some(main) = self.main else {
            return true;
        };
        if click.channel == Some(main) || click.parent == Some(main) {
            return true;
        }
        let Some(target) = click.interaction.message else {
            return false;
        };
        self.cards.contains(target.message).unwrap_or_else(|error| {
            tracing::warn!(%error, reason = "card lookup failed", "router: click left to its owner");
            false
        })
    }

    /// Silent ack: Discord stops waiting, the channel shows nothing.
    async fn ack(&self, interaction: &Interaction) {
        if let Err(error) = self.queue.out().defer_update(interaction).await {
            tracing::warn!(%error, status = ?error.status(), "router: click ack failed");
        }
    }

    /// ✖: the message goes with its queued edits; a delete Discord refuses still acks.
    async fn delete(&self, interaction: &Interaction) {
        let Some(target) = interaction.message else {
            tracing::warn!(reason = "no message", "router: delete click acked only");
            self.ack(interaction).await;
            return;
        };
        self.queue.cancel_pending(target.message);
        match self.queue.out().delete(target).await {
            Ok(()) => tracing::info!(
                channel = target.channel.get(),
                message_id = target.message.get(),
                "router: message deleted"
            ),
            Err(error) => {
                tracing::warn!(
                    %error,
                    status = ?error.status(),
                    message_id = target.message.get(),
                    "router: delete failed; acked"
                );
                self.ack(interaction).await;
            }
        }
    }

    /// An ActionCard button: every click disables the card, ✅ on the first claim's button(s),
    /// ❌ on the rest; only the first starts its turn.
    async fn answer(&self, mut click: Click) {
        let Some(target) = click.interaction.message else {
            tracing::warn!(reason = "no message", "router: card click acked only");
            self.ack(&click.interaction).await;
            return;
        };
        let answer = self
            .cards
            .answer_values(target.message, &click.custom_id, &click.values);
        let (mark, turn) = match answer {
            Ok(Answer::Turn(text)) => (
                Some(crate::cards::choice_of(&click.custom_id, &click.values)),
                Some(text),
            ),
            Ok(Answer::Already(first)) => (Some(first), None),
            Ok(Answer::Missing) => (None, None),
            Err(error) => {
                tracing::error!(%error, "router: card answer failed");
                self.ack(&click.interaction).await;
                return;
            }
        };
        let edit = Edit {
            components: Some(disable_buttons(
                &click.components,
                &mark
                    .as_deref()
                    .map(crate::cards::chosen_buttons)
                    .unwrap_or_default(), // silent-ok: no claim (Missing) = disabled, unmarked
            )),
            v2: click.v2,
            delete_button: DeleteButton::Never,
            ..Edit::default()
        };
        self.queue.respond_edit(&mut click.interaction, edit).await;
        tracing::info!(
            message_id = target.message.get(),
            outcome = if turn.is_some() {
                "turn"
            } else if mark.is_some() {
                "already answered"
            } else {
                "no card"
            },
            "router: card answered"
        );
        let Some(text) = turn else {
            return;
        };
        if self
            .turns
            .send(Turn {
                channel: target.channel,
                text,
                kind: crate::dispatch::TurnKind::Owner,
            })
            .is_err()
        {
            tracing::warn!(
                channel = target.channel.get(),
                reason = "no dispatcher",
                "router: card turn dropped"
            );
        }
    }
}
