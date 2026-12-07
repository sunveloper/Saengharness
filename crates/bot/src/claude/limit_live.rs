//! The live [`LimitDeps`] of the session-limit picker: Discord through the edit queue's `Out`,
//! thread files through the session store, jobs through [`JobControl`]. Doc:
//! `docs/claude-accounts.md` ("Session-limit picker").
//!
//! Every method runs on a blocking thread ([`SessionLimit`](super::session_limit::SessionLimit)
//! is driven from `spawn_blocking`), so the async Discord calls use `rt.block_on`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use twilight_model::channel::message::component::SelectMenuOption;
use twilight_model::channel::message::{Embed, EmojiReactionType};
use twilight_model::id::Id;

use super::profile::Failover;
use super::session_limit::{CardEdit, LimitDeps, LimitView, Pick, THREAD_CHECK_TIMEOUT_S};
use crate::backends::ANVIL;
use crate::dispatch::Job;
use crate::dispatch::commands::JobControl;
use crate::model_resolve::Models;
use crate::out::edit_queue::EditQueue;
use crate::out::{DeleteButton, Edit, Message, MessageRef};
use crate::session::SessionStore;
use crate::session::rules::Rules;
use crate::{dashboard, model_pick, thread_naming};

pub struct LiveLimit {
    pub models: Arc<Models>,
    pub sessions: Arc<SessionStore>,
    pub rules: Arc<Rules>,
    pub jobs: Arc<dyn JobControl>,
    pub queue: EditQueue,
    pub rt: tokio::runtime::Handle,
    /// Card message id to its channel, for [`LimitDeps::edit_card`].
    pub cards: Mutex<HashMap<u64, u64>>,
}

impl LiveLimit {
    fn view(&self, view: &LimitView) -> Vec<twilight_model::channel::message::Component> {
        view.components(self)
    }
}

impl LimitDeps for LiveLimit {
    fn now(&self) -> f64 {
        common::clock::secs_f64()
    }

    fn display_name(&self, backend: &str) -> String {
        match crate::harness::backend_profile(backend) {
            Some(Some(profile)) => format!("{} · {profile}", self.jobs.display_name(ANVIL)),
            _ => self.jobs.display_name(backend),
        }
    }

    fn has_model_choices(&self, backend: &str) -> bool {
        model_pick::has_model_choices(&self.models, backend)
    }

    fn parse_choice(&self, backend: &str, value: &str) -> Option<Pick> {
        model_pick::parse_choice(&self.models, backend, value).ok()
    }

    /// Every backend but `limited`, then one `anvil:<profile>` per profile (its
    /// provider, model and effort; owner 2026-11-04).
    fn backend_options(&self, limited: &str) -> Vec<SelectMenuOption> {
        let option = |key: &str, label: String, emoji: &str| SelectMenuOption {
            default: false,
            description: None,
            emoji: Some(EmojiReactionType::Unicode {
                name: emoji.to_owned(),
            }),
            label: label.chars().take(100).collect(),
            value: key.to_owned(),
        };
        thread_naming::BACKENDS
            .iter()
            .filter(|(key, _)| *key != limited)
            .map(|(key, _)| {
                option(
                    key,
                    crate::backend_taxonomy::option_label(key),
                    dashboard::emoji(key),
                )
            })
            .chain(
                self.models
                    .profile_backends()
                    .iter()
                    .map(|key| option(key, self.display_name(key), dashboard::emoji(ANVIL))),
            )
            .collect()
    }

    fn model_options(&self, backend: &str, pick: &Pick) -> Vec<SelectMenuOption> {
        dashboard::options(model_pick::select_options(
            &self.models,
            backend,
            pick.0.as_deref(),
            pick.1.as_deref(),
        ))
    }

    fn has_global_rules(&self, backend: &str) -> bool {
        self.rules.global_rules_target(backend, None).is_some()
    }

    fn rules_text(&self) -> String {
        self.rules.load_rules_text()
    }

    fn repo_instruction(&self, channel_id: u64) -> Option<String> {
        self.sessions
            .load_pending_repo(channel_id)
            .map(|path| crate::dispatch::repo_instruction_prompt(&path))
    }

    fn thread_gone(&self, channel_id: u64) -> bool {
        let out = self.queue.out().clone();
        let state = self.rt.block_on(tokio::time::timeout(
            Duration::from_secs_f64(THREAD_CHECK_TIMEOUT_S),
            async move { crate::thread_presence::presence(&out, Id::new(channel_id)).await },
        ));
        state.is_ok_and(|found| found.is_ok_and(crate::thread_presence::ended))
    }

    fn job_running(&self, channel_id: u64) -> bool {
        !self.jobs.running(channel_id).is_empty()
    }

    fn thread_pick(&self, channel_id: u64) -> Pick {
        (
            self.sessions.get_model(channel_id),
            self.sessions.get_effort(channel_id).map(str::to_owned),
        )
    }

    fn apply_pick(&self, channel_id: u64, pick: &Pick) {
        model_pick::apply_to_thread(
            &self.models,
            channel_id,
            pick.0.as_deref(),
            pick.1.as_deref(),
        );
    }

    fn ping(&self, channel_id: u64, backend: &str) -> String {
        self.jobs.ping_new_thread(backend, channel_id)
    }

    fn start_job(&self, prompt: &str, channel_id: u64, backend: Option<&str>) -> String {
        // `Job.backend` is a static key: a profile pick pins the thread's profile and runs
        // `anvil` (only anvil runs read the pin, so a failed retry leaves claude untouched).
        // ponytail: the pin outlives a failed retry; upgrade = an owned `Job.backend`.
        let backend = match backend.and_then(crate::harness::backend_profile) {
            Some(Some(profile)) => {
                if let Err(error) = self.models.set_thread_profile(channel_id, Some(profile)) {
                    tracing::warn!(channel = channel_id, profile, %error, "session-limit: profile pin failed");
                }
                Some(ANVIL)
            }
            _ => backend,
        };
        let job = Job {
            backend: backend.and_then(thread_naming::backend_from_label),
            ..Job::synthetic(Id::new(channel_id), prompt, crate::dispatch::TurnKind::Bot)
        };
        self.jobs
            .start_watched(job)
            .map(|(id, _)| id)
            .unwrap_or_else(|| {
                tracing::warn!(
                    reason = "job manager gone, watched job not started",
                    "claude: watched job not started"
                );
                String::new()
            })
    }

    fn set_thread_backend(&self, channel_id: u64, backend: &str) {
        self.sessions.set_backend(channel_id, backend);
    }

    fn send_card(&self, channel_id: u64, embed: Embed, view: LimitView) -> Option<u64> {
        let message = Message {
            embeds: vec![embed],
            components: self.view(&view),
            delete_button: DeleteButton::Never,
            ..Message::default()
        };
        let out = self.queue.out().clone();
        let sent = self
            .rt
            .block_on(async move { out.send(Id::new(channel_id), &message).await });
        match sent {
            Ok(id) => {
                let id = id.get();
                self.cards
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(id, channel_id);
                Some(id)
            }
            Err(error) => {
                tracing::warn!(channel = channel_id, %error, "session-limit: card send failed");
                None
            }
        }
    }

    fn edit_card(&self, card: u64, edit: CardEdit) {
        let channel = self
            .cards
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&card)
            .copied();
        let Some(channel) = channel else {
            tracing::warn!(
                card,
                reason = "unknown card",
                "session-limit: card edit skipped"
            );
            return;
        };
        let edit = match edit {
            CardEdit::Card { embed, view } => Edit {
                embeds: Some(vec![embed]),
                // silent-ok: Option view: no view means no components on the edit
                components: Some(view.map(|v| self.view(&v)).unwrap_or_default()),
                delete_button: DeleteButton::Never,
                ..Edit::default()
            },
            CardEdit::View(view) => Edit {
                components: Some(self.view(&view)),
                delete_button: DeleteButton::Never,
                ..Edit::default()
            },
        };
        self.queue.queue_edit(
            MessageRef {
                channel: Id::new(channel),
                message: Id::new(card),
            },
            edit,
        );
    }

    fn spares(&self, channel_id: u64) -> Vec<String> {
        self.models.claude.accounts().spares(channel_id)
    }

    fn move_account(&self, channel_id: u64, dir: &str) -> Option<Failover> {
        self.models.claude.accounts().move_to(channel_id, dir)
    }

    fn account_label(&self, dir: &str) -> String {
        self.models.claude.accounts().account_label(dir)
    }

    fn notice(&self, channel_id: u64, text: &str) {
        let message = Message {
            content: text.to_owned(),
            ..Message::default()
        };
        let out = self.queue.out().clone();
        let sent = self
            .rt
            .block_on(async move { out.send(Id::new(channel_id), &message).await });
        if let Err(error) = sent {
            tracing::warn!(channel = channel_id, %error, "session-limit: notice send failed");
        }
    }
}
