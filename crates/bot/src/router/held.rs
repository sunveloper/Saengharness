//! Held message card clicks (`saengharness:held:<now|next|cancel>:<id>`, docs/held-message.md).

use crate::dispatch::{Job, TurnKind};
use crate::held_message::{self as held, Action, Held, Status, View};
use crate::out::{Message, MessageRef};

use super::{Click, Router};

impl Router {
    pub(super) async fn held(&self, mut click: Click) {
        let parsed = held::parse(&click.custom_id).map(|(a, id)| (a, id.to_owned()));
        let (Some((action, id)), Some(target)) = (parsed, click.interaction.message) else {
            tracing::warn!(op = "held_message", custom_id = %click.custom_id, reason = "malformed id or no message", "held: click ignored");
            self.ack(&click.interaction).await;
            return;
        };
        let channel = target.channel.get();
        let running = self
            .jobs
            .as_ref()
            .map(|jobs| jobs.running(channel))
            .unwrap_or_default(); // silent-ok: no job side wired = nothing runs
        let stored = match action {
            Action::Next => held::press_next(
                &self.cards,
                target.message,
                &id,
                running.first().map(String::as_str),
            ),
            Action::Cancel => held::cancel(&self.cards, target.message, &id),
            Action::Now => {
                if let Some(job) = running.first() {
                    tracing::info!(op = "held_message", id = %id, channel, running = %job, reason = "turn running", "held: send refused");
                    self.ack(&click.interaction).await;
                    let line = Message {
                        content: held::refused_text().to_owned(),
                        ..Message::default()
                    };
                    if let Err(error) = self.queue.out().send(target.channel, &line).await {
                        tracing::warn!(op = "held_message", id = %id, channel, %error, "held: refused line not sent");
                    }
                    return;
                }
                held::mark_sent(&self.cards, target.message, &id)
            }
        };
        let card = match stored {
            Ok(Some(card)) => card,
            Ok(None) => {
                tracing::warn!(op = "held_message", id = %id, channel, reason = "gone", "held: click ignored");
                self.ack(&click.interaction).await;
                return;
            }
            Err(error) => {
                tracing::error!(op = "held_message", id = %id, channel, %error, next = "click acked, card unchanged", "held: store write failed");
                self.ack(&click.interaction).await;
                return;
            }
        };
        let all = held::list(&self.cards, target.channel).unwrap_or_else(|error| {
            tracing::error!(op = "held_message", id = %id, channel, %error, next = "other cards not repainted", "held: store read failed");
            Vec::new()
        });
        let view = if running.contains(&card.turn_job) {
            View::TurnRunning
        } else {
            View::TurnEnded
        };
        let now = match action {
            Action::Now => Some(card.status != Status::Sent),
            _ => None,
        };
        // `mark_sent` returns the card before the change.
        let shown = match now {
            Some(_) => Held {
                status: Status::Sent,
                ..card.clone()
            },
            None => card.clone(),
        };
        tracing::info!(op = "held_message", id = %id, channel, button = ?action, to = ?shown.status, "held: click");
        let edit = held::edit(&shown, held::rank(&all, &shown), view);
        self.queue.respond_edit(&mut click.interaction, edit).await;
        if action != Action::Now {
            held::repaint_queued(&self.queue, &all, card.card);
        }
        if now == Some(true) {
            self.replay(&card, target).await;
        }
    }

    /// Button 1: the held text as a typed owner message (gate answer + wakeup notes, owner D2).
    async fn replay(&self, card: &Held, target: MessageRef) {
        let Some(replay) = &self.held else {
            tracing::error!(op = "held_message", id = %card.id, reason = "no job queue wired", "held: send dropped");
            return;
        };
        let wakeups = self.jobs.as_ref().and_then(|jobs| {
            jobs.owner_spoke(target.channel.get());
            jobs.wakeups()
        });
        let prompt = crate::dispatch::typed_prompt(
            self.queue.out(),
            replay.replies.as_ref(),
            wakeups,
            target.channel,
            card.prompt.clone(),
        )
        .await;
        let job = Job {
            message: card.asked(),
            ..Job::synthetic(target.channel, prompt, TurnKind::Owner)
        };
        if replay.jobs.send(job).is_err() {
            tracing::error!(op = "held_message", id = %card.id, channel = target.channel.get(), reason = "job queue closed", "held: send dropped");
        } else {
            tracing::info!(op = "held_message", id = %card.id, channel = target.channel.get(), "held: sent now");
        }
    }
}
