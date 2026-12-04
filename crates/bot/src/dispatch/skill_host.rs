//! `!skill` / `!skills` on the dispatcher: [`crate::skills::Host`] over the asking message.
//! Doc: `docs/skills.md`.

use std::sync::Arc;

use twilight_model::id::Id;

use super::commands::Commands;
use super::{Dispatcher, Incoming, Job};
use crate::out::{DISCORD_CHUNK_SIZE, Message, MessageRef, chunk_text};
use crate::skills::{self, Host};

struct SkillHost<'a> {
    dispatcher: &'a Dispatcher,
    cmds: &'a Arc<Commands>,
    asked: MessageRef,
}

impl Host for SkillHost<'_> {
    fn backend(&self) -> String {
        self.cmds.jobs.backend(self.asked.channel.get())
    }

    fn display_name(&self, backend: &str) -> String {
        self.cmds.jobs.display_name(backend)
    }

    async fn side_turn(&self, prompt: String) -> String {
        self.cmds
            .jobs
            .side_turn(self.asked.channel.get(), prompt)
            .await
    }

    async fn say(&self, text: &str) -> Option<u64> {
        let mut last = None;
        for chunk in chunk_text(text, DISCORD_CHUNK_SIZE) {
            let message = Message {
                content: chunk,
                ..Message::default()
            };
            match self.dispatcher.out.send(self.asked.channel, &message).await {
                Ok(id) => last = Some(id.get()),
                Err(error) => {
                    tracing::warn!(channel = self.asked.channel.get(), %error, "skills: reply not sent");
                    return None;
                }
            }
        }
        last
    }

    async fn delete(&self, message: u64) {
        let Some(id) = Id::new_checked(message) else {
            return;
        };
        let target = MessageRef {
            channel: self.asked.channel,
            message: id,
        };
        if let Err(error) = self.dispatcher.out.delete(target).await {
            tracing::warn!(channel = self.asked.channel.get(), %error, "skills: pending notice not deleted");
        }
    }

    async fn react(&self, emoji: &str, on: bool) {
        self.dispatcher.react(self.asked, emoji, on).await;
    }

    fn start(&self, prompt: String) {
        self.dispatcher.start(Job {
            channel: self.asked.channel,
            prompt,
            message: Some(self.asked),
            new_thread: false,
            repo: None,
            backend: None,
            kind: crate::dispatch::TurnKind::Owner,
        });
    }
}

impl Dispatcher {
    /// `!skill ...` / `!skills` in the message's channel.
    pub(super) async fn skill(&self, cmds: &Arc<Commands>, message: &Incoming) {
        let Some(store) = cmds.skills.as_ref() else {
            return;
        };
        let host = SkillHost {
            dispatcher: self,
            cmds,
            asked: MessageRef {
                channel: message.channel,
                message: message.id,
            },
        };
        skills::command(store, &host, message.channel.get(), &message.content).await;
    }

    /// `!learn <topic>` in the message's channel (`docs/learning.md`).
    pub(super) async fn learn(&self, cmds: &Arc<Commands>, message: &Incoming) {
        let Some(learning) = cmds.skills.as_ref().and_then(|s| s.learning()) else {
            return;
        };
        let host = SkillHost {
            dispatcher: self,
            cmds,
            asked: MessageRef {
                channel: message.channel,
                message: message.id,
            },
        };
        learning
            .learn_command(&host, message.channel.get(), &message.content)
            .await;
    }
}
