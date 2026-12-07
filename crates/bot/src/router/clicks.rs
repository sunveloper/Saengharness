//! The command cards' clicks: progress offer, 💀 kill, session-limit card, usage dashboard
//! Refresh, Claude account panel, memory pending card. Every reply is a normal channel message. Doc: `docs/router.md`.

use std::sync::{Arc, PoisonError};

use twilight_model::id::Id;
use twilight_model::id::marker::ChannelMarker;

use super::{Click, Router, Turn};
use crate::claude::account_ui::{self, main_pick_text, remove_pick_text};
use crate::claude::session_limit::{MODEL_SELECT_ID, SELECT_ID, SWITCH_ID, TOGGLE_ID};
use crate::claude::usage::dashboard::{self, RefreshStep};
use crate::dispatch::commands::Commands;
use crate::goal_ui;
use crate::memory_ui;
use crate::out::{self, Edit, Message};
use crate::t;

impl Router {
    /// `kind` is one of the command kinds `click` routes here.
    pub(super) async fn command_click(&self, cmds: &Arc<Commands>, kind: &str, click: Click) {
        tracing::info!(custom_id = %click.custom_id, kind, "router: command click");
        match kind {
            "progress" => cmds.progress.click(click).await,
            "kill" => {
                self.ack(&click.interaction).await;
                let Some(channel) = channel_of(&click) else {
                    tracing::warn!(reason = "no channel", "router: kill click skipped");
                    return;
                };
                let reply = cmds.kill(channel.get()).await;
                self.say(channel, &reply).await;
            }
            "session_limit" => self.session_limit(cmds, click).await,
            "usagedash" => self.usage_refresh(cmds, click).await,
            memory_ui::KIND => self.memory(cmds, click).await,
            crate::job_hold::KIND => self.job_hold(cmds, click).await,
            crate::update::KIND => self.update_run(cmds, click).await,
            crate::update::DROP_KIND => self.update_drop(cmds, click).await,
            _ => self.account(cmds, click).await,
        }
    }

    /// The parked notice's ✅ (owner 2026-11-13, `update`): that queued job runs on this exe
    /// now; the notice loses its button either way.
    async fn update_run(&self, cmds: &Arc<Commands>, click: Click) {
        self.ack(&click.interaction).await;
        let Some(channel) = channel_of(&click) else {
            tracing::warn!(
                reason = "no channel",
                "router: update run-now click skipped"
            );
            return;
        };
        let Some(row) = crate::update::parse_click(&click.custom_id) else {
            tracing::warn!(custom_id = %click.custom_id, reason = "no row id", "router: update run-now click skipped");
            return;
        };
        let ran = cmds.jobs.run_parked(row);
        if let Some(card) = click.interaction.message {
            let edit = crate::out::Edit {
                content: Some(if ran {
                    t!(th: "▶️ ทำเลยบน exe เดิม (ไม่รออัปเดต)".to_owned(), en: "▶️ Running now on the current exe (not waiting for the update)".to_owned())
                } else {
                    t!(th: "⏸️ ข้อความนี้ไม่ได้รออยู่ในคิวแล้ว (เริ่มไปแล้วหลัง restart หรือกดไปก่อนหน้า)".to_owned(), en: "⏸️ This message is no longer queued (it already started after the restart, or was pressed before)".to_owned())
                }),
                components: Some(Vec::new()),
                ..crate::out::Edit::default()
            };
            if let Err(error) = self.queue.out().edit(card, &edit).await {
                tracing::warn!(channel = channel.get(), %error, "update: parked notice not repainted");
            }
        }
        tracing::info!(channel = channel.get(), row, ran, "update: run-now click");
    }

    /// The parked notice's ❌ (owner 2026-11-18): the queued job is dropped (never sent after the
    /// update), the notice deleted, and the owner's message gets ❌ in place of ⏳. A row
    /// already gone repaints the notice without buttons instead.
    async fn update_drop(&self, cmds: &Arc<Commands>, click: Click) {
        self.ack(&click.interaction).await;
        let Some(row) = crate::update::parse_drop(&click.custom_id) else {
            tracing::warn!(custom_id = %click.custom_id, reason = "no row id", "router: update drop click skipped");
            return;
        };
        let dropped = cmds.jobs.drop_parked(row);
        let asked = dropped.as_ref().and_then(|job| job.message);
        tracing::info!(row, dropped = dropped.is_some(), asked = ?asked.map(|m| m.message.get()), "update: drop click");
        let out = self.queue.out();
        if let Some(asked) = asked {
            for (emoji, on) in [
                (crate::jobs::PENDING_REACTION, false),
                (crate::jobs::ERROR_REACTION, true),
            ] {
                if let Err(error) = out.react(asked, emoji, on).await {
                    tracing::warn!(channel = asked.channel.get(), emoji, on, %error, "update: dropped message reaction not set");
                }
            }
        }
        let Some(card) = click.interaction.message else {
            return;
        };
        if dropped.is_some() {
            if let Err(error) = out.delete(card).await {
                tracing::warn!(channel = card.channel.get(), %error, "update: parked notice not deleted");
            }
            return;
        }
        let edit = Edit {
            content: Some(
                t!(th: "⏸️ ข้อความนี้ไม่ได้รออยู่ในคิวแล้ว (เริ่มไปแล้วหลัง restart หรือกดไปก่อนหน้า)".to_owned(), en: "⏸️ This message is no longer queued (it already started after the restart, or was pressed before)".to_owned()),
            ),
            components: Some(Vec::new()),
            ..Edit::default()
        };
        if let Err(error) = out.edit(card, &edit).await {
            tracing::warn!(channel = card.channel.get(), %error, "update: parked notice not repainted");
        }
    }

    /// The memory pending card's ✅/❌: resolve, repaint the card in place, post a `❌` line.
    async fn memory(&self, cmds: &Arc<Commands>, mut click: Click) {
        let Some(ui) = cmds.memory.clone() else {
            tracing::warn!(reason = "memory not wired", "router: memory click skipped");
            self.ack(&click.interaction).await;
            return;
        };
        let id = click.custom_id.clone();
        let outcome = match tokio::task::spawn_blocking(move || ui.click(&id)).await {
            Ok(Some(outcome)) => outcome,
            Ok(None) => {
                tracing::warn!(custom_id = %click.custom_id, reason = "unknown action", "router: memory click skipped");
                self.ack(&click.interaction).await;
                return;
            }
            Err(error) => {
                tracing::error!(%error, "router: memory click task failed");
                self.ack(&click.interaction).await;
                return;
            }
        };
        let card = Edit {
            embeds: Some(outcome.card.embeds),
            components: Some(outcome.card.components),
            ..Edit::default()
        };
        self.queue.respond_edit(&mut click.interaction, card).await;
        if let (Some(error), Some(channel)) = (outcome.error, channel_of(&click)) {
            self.say(channel, &error).await;
        }
    }

    /// The hold card's ✅/❌ for a job id of another repo: the ✅ replays the kept prompt as a
    /// normal turn, the ❌ forgets it (owner 2026-11-11, `job_hold`).
    async fn job_hold(&self, cmds: &Arc<Commands>, click: Click) {
        let Some(channel) = channel_of(&click) else {
            self.ack(&click.interaction).await;
            return;
        };
        let Some((action, _, job_id)) = crate::job_hold::parse(&click.custom_id) else {
            self.ack(&click.interaction).await;
            return;
        };
        let (action, job_id) = (action.to_owned(), job_id.to_owned());
        self.ack(&click.interaction).await;
        let sessions = cmds.sessions.clone();
        let cid = channel.get();
        let replayed = tokio::task::spawn_blocking(move || match action.as_str() {
            "send" => sessions
                .held_prompt(cid, &job_id)
                .filter(|_| sessions.approve_held_job(cid, &job_id)),
            _ => {
                sessions.drop_held_job(cid, &job_id);
                None
            }
        })
        .await
        .ok()
        .flatten();
        let Some(prompt) = replayed else {
            self.say(
                channel,
                t!(
                    th: "❌ รายการนี้ไม่ได้รอการยืนยันอยู่แล้ว",
                    en: "❌ That prompt is no longer waiting for a confirm"
                ),
            )
            .await;
            return;
        };
        if let Err(error) = self.turns.send(Turn {
            channel,
            text: prompt,
            kind: crate::dispatch::TurnKind::Owner,
        }) {
            tracing::warn!(channel = cid, %error, "job-hold: the replayed turn was not queued");
        }
        // With live progress on, the ⏳ card is about to speak for this turn: the confirm card
        // would sit between it and the answer (owner 2026-11-12).
        if cmds.progress.enabled(channel)
            && let Some(card) = click.interaction.message
        {
            self.queue.cancel_pending(card.message);
            if let Err(error) = self.queue.out().delete(card).await {
                tracing::warn!(channel = cid, %error, "job-hold: the confirm card was not deleted");
            }
        }
        self.say(
            channel,
            t!(th: "✅ ส่งต่อให้ agent แล้ว", en: "✅ Sent on to the agent"),
        )
        .await;
    }

    /// The preference card's scope select / discard: apply, repaint the card in place, post a
    /// refusal line.
    pub(super) async fn preference(&self, mut click: Click) {
        let Some(prefs) = self.preferences.clone() else {
            tracing::warn!(
                reason = "preferences not wired",
                "router: preference click skipped"
            );
            self.ack(&click.interaction).await;
            return;
        };
        let (id, values) = (click.custom_id.clone(), click.values.clone());
        let outcome = match tokio::task::spawn_blocking(move || prefs.click(&id, &values)).await {
            Ok(Some(outcome)) => outcome,
            Ok(None) => {
                tracing::warn!(custom_id = %click.custom_id, reason = "unknown action", "router: preference click skipped");
                self.ack(&click.interaction).await;
                return;
            }
            Err(error) => {
                tracing::error!(%error, "router: preference click task failed");
                self.ack(&click.interaction).await;
                return;
            }
        };
        let card = Edit {
            embeds: Some(outcome.card.embeds),
            components: Some(outcome.card.components),
            delete_button: outcome.card.delete_button,
            ..Edit::default()
        };
        self.queue.respond_edit(&mut click.interaction, card).await;
        if let (Some(error), Some(channel)) = (outcome.error, channel_of(&click)) {
            self.say(channel, &error).await;
        }
    }

    /// A goal card click (`goal_ui`): confirm / discard / tick, then the card repaints from the
    /// resolver; a store error goes to the channel.
    pub(super) async fn goal(&self, mut click: Click) {
        let Some(goals) = self.goals.clone() else {
            tracing::warn!(reason = "goals not wired", "router: goal click skipped");
            self.ack(&click.interaction).await;
            return;
        };
        let store = goals.clone();
        let (id, values) = (click.custom_id.clone(), click.values.clone());
        let outcome = match tokio::task::spawn_blocking(move || {
            goal_ui::click(&goals, &id, &values)
        })
        .await
        {
            Ok(Some(outcome)) => outcome,
            Ok(None) => {
                tracing::warn!(custom_id = %click.custom_id, reason = "unknown action", "router: goal click skipped");
                self.ack(&click.interaction).await;
                return;
            }
            Err(error) => {
                tracing::error!(%error, "router: goal click task failed");
                self.ack(&click.interaction).await;
                return;
            }
        };
        let card = Edit {
            embeds: Some(outcome.card.embeds),
            components: Some(outcome.card.components),
            delete_button: out::DeleteButton::Never,
            ..Edit::default()
        };
        self.queue.respond_edit(&mut click.interaction, card).await;
        // Confirming starts the loop: the goal's first turn, on `!goal go`'s own path
        // (`goal_ui::first_turn`, ROADMAP §5.2); a dropped one turns the loop back off.
        if let (Some(_), Some(channel), Some(key)) =
            (outcome.start, channel_of(&click), outcome.key.clone())
        {
            tracing::info!(
                channel = channel.get(),
                "router: goal confirmed, first turn"
            );
            if let Some(notice) = goal_ui::first_turn(
                self.jobs.as_deref(),
                &store,
                self.queue.out(),
                channel,
                &key,
            )
            .await
            {
                self.say(channel, &notice).await;
            }
        }
        if let (Some(error), Some(channel)) = (outcome.error, channel_of(&click)) {
            self.say(channel, &error).await;
        }
    }

    /// An owner-emails card click (`owner_emails`): save the picks, the card becomes the
    /// confirmation that reads the stored set. The thread's repo comes from its session.
    pub(super) async fn owner_emails(&self, mut click: Click) {
        let (Some(sessions), Some(channel)) = (self.approvals.clone(), channel_of(&click)) else {
            tracing::warn!(custom_id = %click.custom_id, reason = "sessions or channel missing", "router: emails click skipped");
            self.ack(&click.interaction).await;
            return;
        };
        let (id, values) = (click.custom_id.clone(), click.values.clone());
        let done = tokio::task::spawn_blocking(move || {
            let repo = sessions.load_pending_repo(channel.get())?;
            let authors = crate::owner_emails::authors(std::path::Path::new(&repo));
            sessions.with_db(|c| crate::owner_emails::click(c, &repo, &authors, &id, &values))
        })
        .await;
        let card = match done {
            Ok(Some(card)) => card,
            Ok(None) => {
                tracing::warn!(custom_id = %click.custom_id, reason = "not this thread's repo card", "router: emails click skipped");
                self.ack(&click.interaction).await;
                return;
            }
            Err(error) => {
                tracing::error!(%error, "router: emails click task failed");
                self.ack(&click.interaction).await;
                return;
            }
        };
        let edit = Edit {
            embeds: Some(card.embeds),
            components: Some(card.components),
            delete_button: out::DeleteButton::Never,
            ..Edit::default()
        };
        self.queue.respond_edit(&mut click.interaction, edit).await;
    }

    /// A thread settings card click (`thread_settings`, design D3): the Mode select saves, Start
    /// starts the thread and re-queues its parked first turn; the card is redrawn from the
    /// resolver after the write. A card id of another channel is ignored.
    pub(super) async fn thread_settings(&self, mut click: Click) {
        use crate::thread_settings::{self as ts, Choice, Control, Press, Workspace};
        let parsed = ts::parse(&click.custom_id);
        let here = channel_of(&click).map(Id::get);
        let press = match parsed {
            Some((Control::Start, ch)) if Some(ch) == here => Some((ch, Press::Start)),
            Some((Control::Confirm, ch)) if Some(ch) == here => Some((ch, Press::Confirm)),
            Some((Control::Mode, ch)) if Some(ch) == here => click
                .values
                .first()
                .and_then(|v| Choice::parse(v))
                .map(|c| (ch, Press::Pick(c))),
            Some((Control::Workspace, ch)) if Some(ch) == here => click
                .values
                .first()
                .and_then(|v| Workspace::parse(v))
                .map(|w| (ch, Press::Workspace(w))),
            _ => None,
        };
        let (Some((channel, press)), Some(jobs)) = (press, self.jobs.clone()) else {
            tracing::warn!(op = "thread_settings.click", custom_id = %click.custom_id, values = ?click.values, reason = "malformed id, other channel, bad value or no job side", "router: settings click acked only");
            self.ack(&click.interaction).await;
            return;
        };
        // A task, so a panic in the job side stays an acked click (as the blocking task did).
        let done =
            tokio::spawn(async move { jobs.thread_settings(channel, Some(press)).await }).await;
        let card = match done {
            Ok(Some(card)) => card,
            Ok(None) => {
                tracing::warn!(
                    op = "thread_settings.click",
                    channel,
                    reason = "not an Anvil thread with a repo",
                    "router: settings click acked only"
                );
                self.ack(&click.interaction).await;
                return;
            }
            Err(error) => {
                tracing::error!(op = "thread_settings.click", channel, %error, "router: settings click task failed");
                self.ack(&click.interaction).await;
                return;
            }
        };
        let edit = Edit {
            embeds: Some(card.embeds),
            components: Some(card.components),
            delete_button: out::DeleteButton::Never,
            ..Edit::default()
        };
        self.queue.respond_edit(&mut click.interaction, edit).await;
    }

    /// A `!kept` stop click (`keeper::ui`): stop the thread's process, the card becomes the
    /// refreshed list; another thread's name answers not found.
    pub(super) async fn kept(&self, mut click: Click) {
        let Some(channel) = channel_of(&click) else {
            tracing::warn!(custom_id = %click.custom_id, reason = "channel missing", "router: kept click skipped");
            self.ack(&click.interaction).await;
            return;
        };
        let (thread, id) = (channel.get(), click.custom_id.clone());
        let done = tokio::task::spawn_blocking(move || crate::keeper::ui::click(thread, &id)).await;
        match done {
            Ok(Some(Ok(card))) => {
                let edit = Edit {
                    embeds: Some(card.embeds),
                    components: Some(card.components),
                    delete_button: out::DeleteButton::Never,
                    ..Edit::default()
                };
                self.queue.respond_edit(&mut click.interaction, edit).await;
            }
            Ok(Some(Err(text))) => {
                self.ack(&click.interaction).await;
                self.say(channel, text).await;
            }
            Ok(None) => self.ack(&click.interaction).await,
            Err(error) => {
                tracing::error!(%error, "router: kept click task failed");
                self.ack(&click.interaction).await;
            }
        }
    }

    /// `saengharness:eval:*`: the `!eval` card, picker and 🧪 dashboard button.
    pub(super) async fn eval(&self, mut click: Click) {
        let ui = self.commands.as_ref().and_then(|c| c.eval.clone());
        let (Some(ui), Some(channel)) = (ui, channel_of(&click)) else {
            tracing::warn!(custom_id = %click.custom_id, reason = "eval not wired", "router: eval click skipped");
            self.ack(&click.interaction).await;
            return;
        };
        ui.click(
            channel,
            &click.custom_id,
            &click.values,
            &mut click.interaction,
        )
        .await;
    }

    /// The `!tool` card's select: stores the picked bundles, then repaints the card from the
    /// resolver (`SessionStore::get_tools`), so the card shows what the next turn gets.
    pub(super) async fn tool(&self, mut click: Click) {
        let (Some(cmds), Some(cid)) = (
            self.commands.as_ref(),
            crate::tool_ui::click_channel(&click.custom_id),
        ) else {
            tracing::warn!(custom_id = %click.custom_id, reason = "not wired or bad id", "router: tool click skipped");
            self.ack(&click.interaction).await;
            return;
        };
        let saved = cmds.sessions.set_tools(cid, &click.values);
        let picked = cmds.sessions.get_tools(cid);
        if !saved {
            tracing::error!(channel = cid, values = ?click.values, "router: tool picks not saved");
        }
        tracing::info!(channel = cid, saved, tools = %picked.join(","), "router: tool picks");
        let card = crate::tool_ui::card(cid, &picked);
        let edit = Edit {
            components: Some(card.components),
            v2: true,
            delete_button: out::DeleteButton::Never,
            ..Edit::default()
        };
        self.queue.respond_edit(&mut click.interaction, edit).await;
    }

    /// The wakeup confirm card (owner 2026-11-09): ✅ arms the row, ❌ rejects it (its note rides
    /// the owner's next message); the card is edited to the outcome, buttons gone.
    pub(super) async fn wakeup(&self, mut click: Click) {
        let store = self.commands.as_ref().and_then(|c| c.jobs.wakeups());
        let (Some(store), Some((ok, id))) = (store, crate::wakeup::click_action(&click.custom_id))
        else {
            tracing::warn!(custom_id = %click.custom_id, reason = "not wired or bad id", "router: wakeup click skipped");
            self.ack(&click.interaction).await;
            return;
        };
        let done = tokio::task::spawn_blocking(move || {
            if ok {
                store.confirm_wakeup(id, crate::lounge::now())
            } else if store
                .task(id)?
                .is_some_and(|t| t.state == crate::lounge::WAKE_ASKED)
            {
                // ❌ answers the card only; an armed wakeup stops via `!wakeup cancel`.
                store.stop_wakeup(id, crate::lounge::WAKE_REJECTED)
            } else {
                Ok(None)
            }
        })
        .await;
        let task = match done {
            Ok(Ok(task)) => task,
            Ok(Err(error)) => {
                tracing::error!(task = id, ok, %error, "router: wakeup answer not stored");
                None
            }
            Err(error) => {
                tracing::error!(task = id, ok, %error, "router: wakeup answer task failed");
                None
            }
        };
        tracing::info!(
            task = id,
            armed = ok,
            applied = task.is_some(),
            "router: wakeup answered"
        );
        let edit = Edit {
            content: Some(crate::wakeup::answered_text(task.as_ref(), ok, id)),
            components: Some(Vec::new()),
            ..Edit::default()
        };
        self.queue.respond_edit(&mut click.interaction, edit).await;
    }

    /// The owner approval card (`approval_card`): only `DISCORD_OWNER_ID` may answer (a non-owner
    /// click never reaches here); unset = every approval click refused, since an unowned approval
    /// is no gate. The card is edited to the answered (or the earlier) state, buttons gone.
    pub(super) async fn approve(&self, mut click: Click) {
        let parsed = crate::approval_card::click_action(&click.custom_id);
        let refused = match (&self.approvals, &parsed, self.owner, channel_of(&click)) {
            (None, ..) => Some("not wired"),
            (_, None, ..) => Some("bad id"),
            (_, _, None, _) => Some("DISCORD_OWNER_ID unset"),
            (_, _, _, None) => Some("no channel"),
            _ => None,
        };
        if let Some(reason) = refused {
            tracing::warn!(custom_id = %click.custom_id, user = ?click.user.map(Id::get), reason, "approval: click refused");
            self.ack(&click.interaction).await;
            return;
        }
        let (Some(sessions), Some((id, choice)), Some(owner), Some(channel)) = (
            self.approvals.clone(),
            parsed,
            self.owner,
            channel_of(&click),
        ) else {
            return; // silent-ok: every None was refused and logged above
        };
        let user = click.user.map_or(0, Id::get);
        if user != owner.get() {
            tracing::warn!(id = %id, user, reason = "not the owner", "approval: click refused");
            self.ack(&click.interaction).await;
            return;
        }
        let cid = channel.get();
        let outcome = tokio::task::spawn_blocking(move || {
            crate::approval_card::answer(&sessions, cid, &id, choice, user)
        })
        .await
        .unwrap_or_else(|e| {
            tracing::error!(channel = cid, error = %e, next = "card shows the failure", "approval: click task failed");
            crate::approval_card::Outcome::Failed {
                error: e.to_string(),
            }
        });
        let edit = crate::approval_card::closed(crate::approval_card::answered_text(&outcome));
        self.queue.respond_edit(&mut click.interaction, edit).await;
    }

    /// The owner's sub-agent models card (`models_card`): owner-only like [`Self::approve`]
    /// (`DISCORD_OWNER_ID` unset = refused). Each click repaints the card from its draft, or to
    /// the final text with no components once decided.
    pub(super) async fn models(&self, mut click: Click) {
        let parsed = crate::models_card::click_action(&click.custom_id);
        let user = click.user.map_or(0, Id::get);
        let refused = match (&self.approvals, &parsed, self.owner, channel_of(&click)) {
            (None, ..) => Some("not wired"),
            (_, None, ..) => Some("bad id"),
            (_, _, None, _) => Some("DISCORD_OWNER_ID unset"),
            (_, _, _, None) => Some("no channel"),
            (_, _, Some(owner), _) if owner.get() != user => Some("not the owner"),
            _ => None,
        };
        let (Some(sessions), Some((id, action)), Some(channel), None) =
            (self.approvals.clone(), parsed, channel_of(&click), refused)
        else {
            tracing::error!(op = "models_card", outcome = "refused", custom_id = %click.custom_id, user, reason = refused.unwrap_or(""), next = "acked only", "models card: click refused");
            self.ack(&click.interaction).await;
            return;
        };
        let session = sessions.dir(channel.get());
        let value = click.values.first().cloned();
        let edit = tokio::task::spawn_blocking(move || {
            crate::models_card::answer(&session, &id, action, value.as_deref())
        })
        .await
        .unwrap_or_else(|e| {
            tracing::error!(op = "models_card", outcome = "refused", error = %e, next = "card shows the failure", "models card: click task failed");
            crate::approval_card::closed(e.to_string())
        });
        self.queue.respond_edit(&mut click.interaction, edit).await;
    }

    /// The session-limit card (`SessionLimit` actions); a refusal or reply goes to the thread.
    async fn session_limit(&self, cmds: &Arc<Commands>, click: Click) {
        self.ack(&click.interaction).await;
        let (Some(limit), Some(channel)) = (cmds.limit.clone(), channel_of(&click)) else {
            tracing::warn!(
                custom_id = %click.custom_id,
                reason = "no session-limit deps or no channel",
                "router: session-limit click skipped"
            );
            return;
        };
        let cid = channel.get();
        let id = click.custom_id.clone();
        let value = click.values.first().cloned();
        let reply = tokio::task::spawn_blocking(move || match id.as_str() {
            SELECT_ID => value.and_then(|v| limit.choose_backend(cid, &v)),
            MODEL_SELECT_ID => value.and_then(|v| limit.set_limit_model(cid, &v)),
            SWITCH_ID => limit.switch_chosen(cid),
            TOGGLE_ID => Some(limit.toggle_auto_continue(cid)),
            other => {
                tracing::warn!(
                    custom_id = other,
                    reason = "unknown action",
                    "router: session-limit click skipped"
                );
                None
            }
        })
        .await;
        match reply {
            Ok(Some(text)) => self.say(channel, &text).await,
            Ok(None) => {}
            Err(error) => tracing::error!(%error, "router: session-limit click task failed"),
        }
    }

    /// The usage dashboard's Refresh: owner + cooldown gate, then a forced refresh of its
    /// message; replies `Refresh: <result>` (refresh button).
    async fn usage_refresh(&self, cmds: &Arc<Commands>, click: Click) {
        self.ack(&click.interaction).await;
        let Some(channel) = channel_of(&click) else {
            tracing::warn!(reason = "no channel", "router: usage refresh skipped");
            return;
        };
        if click.custom_id != dashboard::REFRESH_ID {
            tracing::info!(
                custom_id = %click.custom_id,
                reason = "unsupported",
                "router: usage click skipped"
            );
            return;
        }
        if let Some(board) = &cmds.usage
            && !dashboard::click_allowed(board.channel, channel.get())
        {
            tracing::info!(
                channel = channel.get(),
                reason = "not the usage dashboard channel",
                "router: usage refresh skipped"
            );
            return;
        }
        let owner = self.owner.map(Id::get);
        let user = click.user.map_or(0, Id::get);
        let task = cmds.clone();
        let step = tokio::task::spawn_blocking(move || {
            let Some(board) = &task.usage else {
                return Err(dashboard::refresh_click(owner, user, None)
                    .err()
                    // silent-ok: Result::err() is an Option; Ok means nothing to report, empty string is the default
                    .unwrap_or_default());
            };
            let mut dash = board
                .dash
                .as_ref()
                .map(|d| d.lock().unwrap_or_else(PoisonError::into_inner));
            dashboard::refresh_click(owner, user, dash.as_deref_mut())?;
            let Some(dash) = dash.as_deref_mut() else {
                return Err(
                    crate::t!(th: "dashboard ยังไม่เริ่ม", en: "The dashboard has not started yet")
                        .to_owned(),
                );
            };
            let acc = &task.accounts;
            let label = acc.account_label(&acc.effective_dir());
            let conn = board.conn.conn();
            Ok(dash.begin_refresh(&conn, Some(&label), true))
        })
        .await;
        let result = match step {
            Ok(Err(text)) => {
                tracing::info!(
                    outcome = "refused",
                    reason = %crate::log_preview(&text),
                    "router: usage refresh"
                );
                self.say(channel, &text).await;
                return;
            }
            Ok(Ok(RefreshStep::Done(result))) => result,
            Ok(Ok(RefreshStep::Edit {
                channel_id,
                message_id,
                embed,
            })) => self.usage_edit(cmds, channel_id, message_id, embed).await,
            Err(error) => {
                tracing::error!(%error, "router: usage refresh task failed");
                return;
            }
        };
        tracing::info!(outcome = result, "router: usage refresh");
        self.say(channel, &format!("Refresh: {result}")).await;
    }

    async fn usage_edit(
        &self,
        cmds: &Commands,
        channel_id: u64,
        message_id: u64,
        embed: twilight_model::channel::message::Embed,
    ) -> &'static str {
        let Some(board) = &cmds.usage else {
            tracing::warn!(reason = "no usage board", "router: usage edit skipped");
            return "error";
        };
        let (owner, main) = (self.owner.map(Id::get), self.main);
        crate::usage_board::finish(
            board,
            self.queue.out(),
            channel_id,
            message_id,
            embed,
            owner,
            main,
        )
        .await
    }

    /// The Claude account panel and its follow-up cards (click halves).
    /// Each reply reads the resolver after the write; a change repaints the dashboard.
    async fn account(&self, cmds: &Arc<Commands>, mut click: Click) {
        let acc = &cmds.accounts;
        let action = click
            .custom_id
            .strip_prefix(&account_ui::custom_id(""))
            .unwrap_or_default()
            .to_owned();
        let value = click.values.first().cloned().unwrap_or_default();
        let (verb, index) = action.split_once(':').unwrap_or((action.as_str(), ""));
        tracing::info!(verb, "router: account click");
        // `switch:<page>` / `page:<n>`; a panel posted before pages had none = page 0.
        // silent-ok: a missing or bad page index is the first page
        let page = index.parse().unwrap_or(0);
        let panel = |acc| Edit {
            embeds: Some(vec![account_ui::panel_embed(acc, page)]),
            components: Some(account_ui::panel_components(acc, page)),
            ..Edit::default()
        };
        match verb {
            "page" => {
                self.queue
                    .respond_edit(&mut click.interaction, panel(acc))
                    .await
            }
            "switch" => {
                let outcome = account_ui::switch_selected(acc, &value);
                let panel = panel(acc);
                self.queue.respond_edit(&mut click.interaction, panel).await;
                let channel = channel_of(&click);
                match (outcome, channel) {
                    (Ok(None), _) => self.repaint().await,
                    (Ok(Some((text, view))), Some(channel)) => {
                        let ask = Message {
                            content: text,
                            components: view.components(),
                            ..Message::default()
                        };
                        self.send(channel, &ask).await;
                    }
                    (Err(err), Some(channel)) => {
                        tracing::warn!(error = %err, "router: account switch refused");
                        self.say(channel, &account_ui::switch_refused_text(&err))
                            .await
                    }
                    (outcome, None) => tracing::warn!(
                        ok = outcome.is_ok(),
                        reason = "no channel",
                        "router: account switch reply skipped"
                    ),
                }
            }
            "main_pick" => {
                self.ack(&click.interaction).await;
                if let Some(channel) = channel_of(&click) {
                    let pick = Message {
                        content: main_pick_text().to_owned(),
                        components: account_ui::main_select(acc),
                        ..Message::default()
                    };
                    self.send(channel, &pick).await;
                }
            }
            "main" => {
                let text = account_ui::main_selected(acc, &value)
                    .unwrap_or_else(|_| account_ui::gone_text().to_owned());
                self.queue
                    .respond_edit(&mut click.interaction, settled(text))
                    .await;
                self.repaint().await;
            }
            "remove_pick" => {
                self.ack(&click.interaction).await;
                if let Some(channel) = channel_of(&click) {
                    let pick = Message {
                        content: remove_pick_text().to_owned(),
                        components: account_ui::remove_select(acc),
                        ..Message::default()
                    };
                    self.send(channel, &pick).await;
                }
            }
            "remove" => {
                let ask = match acc.resolve(&value) {
                    Some(dir) => Edit {
                        content: Some(account_ui::remove_confirm_text(acc, &dir)),
                        components: Some(account_ui::remove_confirm_components(&dir)),
                        ..Edit::default()
                    },
                    None => {
                        tracing::warn!(reason = "account gone", "router: account remove refused");
                        settled(account_ui::gone_text().to_owned())
                    }
                };
                self.queue.respond_edit(&mut click.interaction, ask).await;
            }
            "remove_confirm" => {
                let text = account_ui::remove_confirmed(acc, index);
                self.queue
                    .respond_edit(&mut click.interaction, settled(text))
                    .await;
                self.repaint().await;
            }
            "confirm" | "keep" => {
                // The view is rebuilt at click time: `force_main` follows the main account now.
                let Some(dir) = acc.resolve(index) else {
                    tracing::warn!(
                        verb,
                        reason = "account gone",
                        "router: account confirm refused"
                    );
                    let gone = settled(account_ui::gone_text().to_owned());
                    self.queue.respond_edit(&mut click.interaction, gone).await;
                    return;
                };
                let view = account_ui::confirm_switch_view(acc, &dir);
                let text = if verb == "confirm" {
                    account_ui::confirm_switch(acc, &view).unwrap_or_else(|e| format!("❌ {e}"))
                } else {
                    account_ui::keep_text(&view).to_owned()
                };
                self.queue
                    .respond_edit(&mut click.interaction, settled(text))
                    .await;
                if verb == "confirm" {
                    self.repaint().await;
                }
            }
            "relogin_pick" | "relogin" | "add" | "paste" | "code" | "check" | "cancel"
            | "set_default" => {
                let verb = verb.to_owned();
                let index = index.to_owned();
                self.login_click(cmds, &verb, &index, &value, click).await;
            }
            _ => {
                tracing::info!(
                    custom_id = %click.custom_id,
                    reason = "unsupported",
                    "router: account click acked only"
                );
                self.ack(&click.interaction).await;
            }
        }
    }

    pub(super) async fn repaint(&self) {
        if let Some(dashboard) = &self.dashboard {
            dashboard.update().await;
        }
    }

    /// 🛠 "รัน self-repair": disables the card, starts the skill turn in the packet's channel.
    pub(super) async fn repair(&self, mut click: Click) {
        let packet = crate::self_repair::packet_id(&click.custom_id).and_then(|id| {
            self.cards
                .with_conn(|conn| crate::self_repair::load(conn, id))
        });
        let Some((packet, channel)) =
            packet.and_then(|p| p.channel_id.map(|channel| (p, Id::new(channel))))
        else {
            tracing::warn!(custom_id = %click.custom_id, reason = "packet gone", "router: repair click");
            self.ack(&click.interaction).await;
            if let Some(channel) = channel_of(&click) {
                self.say(channel, crate::self_repair::gone()).await;
            }
            return;
        };
        let edit = Edit {
            components: Some(crate::cards::disable_buttons(&click.components, &[])),
            v2: click.v2,
            delete_button: out::DeleteButton::Never,
            ..Edit::default()
        };
        self.queue.respond_edit(&mut click.interaction, edit).await;
        tracing::info!(packet = %packet.id, kind = %packet.kind, channel = channel.get(), "router: repair turn");
        let text = crate::self_repair::repair_prompt(&packet);
        if self
            .turns
            .send(super::Turn {
                channel,
                text,
                kind: crate::dispatch::TurnKind::Owner,
            })
            .is_err()
        {
            tracing::warn!(
                channel = channel.get(),
                reason = "no dispatcher",
                "router: repair turn dropped"
            );
        }
    }

    /// A `!work now` approval card button or its ✏️ modal submit (`work::Work::click`).
    pub(super) async fn work(&self, click: Click) {
        let Some(work) = self.commands.as_ref().and_then(|c| c.work.clone()) else {
            tracing::warn!(custom_id = %click.custom_id, reason = "not wired", "router: work click skipped");
            self.ack(&click.interaction).await;
            return;
        };
        work.click(click).await;
    }

    /// A gate card button: resolve the gate with the option's full text, repaint the card
    /// answered, start the resumed turn in the gate's thread. A late press says [`ALREADY`].
    ///
    /// [`ALREADY`]: crate::gate_card::ALREADY
    pub(super) async fn gate(&self, mut click: Click) {
        use crate::gate_card::{self, Pressed};
        let Some(store) = &self.gates else {
            tracing::warn!(custom_id = %click.custom_id, reason = "no gate store", "router: click acked only");
            self.ack(&click.interaction).await;
            return;
        };
        match gate_card::press(store, &click.custom_id) {
            Pressed::Turn { gate, prompt } => {
                let edit = if click.v2 {
                    Edit {
                        components: Some(gate_card::view(&gate)),
                        v2: true,
                        delete_button: out::DeleteButton::Reply,
                        ..Edit::default()
                    }
                } else {
                    let (embed, components) = gate_card::classic(&gate);
                    Edit {
                        embeds: Some(vec![embed]),
                        components: Some(components),
                        delete_button: out::DeleteButton::Reply,
                        ..Edit::default()
                    }
                };
                self.queue.respond_edit(&mut click.interaction, edit).await;
                let channel = Id::new(gate.channel_id);
                tracing::info!(gate = %gate.id, repo = %gate.repo_key, channel = gate.channel_id, "router: gate answered by button");
                if self
                    .turns
                    .send(super::Turn {
                        channel,
                        text: prompt,
                        kind: crate::dispatch::TurnKind::Owner,
                    })
                    .is_err()
                {
                    tracing::warn!(
                        channel = gate.channel_id,
                        reason = "no dispatcher",
                        "router: gate turn dropped"
                    );
                }
            }
            Pressed::Already => {
                self.ack(&click.interaction).await;
                if let Some(channel) = channel_of(&click) {
                    self.say(channel, gate_card::already()).await;
                }
            }
            Pressed::Missing => {
                tracing::warn!(custom_id = %click.custom_id, reason = "gate not found", "router: click acked only");
                self.ack(&click.interaction).await;
            }
        }
    }

    pub(super) async fn say(&self, channel: Id<ChannelMarker>, text: &str) {
        let message = Message {
            content: text.to_owned(),
            ..Message::default()
        };
        self.send(channel, &message).await;
    }

    pub(super) async fn send(&self, channel: Id<ChannelMarker>, message: &Message) {
        if let Err(error) = self.queue.out().send(channel, message).await {
            tracing::warn!(
                %error,
                status = ?error.status(),
                channel = channel.get(),
                "router: click reply not sent"
            );
        }
    }
}

/// A card answered: its text, its buttons gone.
pub(super) fn settled(text: String) -> Edit {
    Edit {
        content: Some(text),
        components: Some(Vec::new()),
        ..Edit::default()
    }
}

/// Where a click's reply goes: the clicked channel, else the clicked message's.
pub(super) fn channel_of(click: &Click) -> Option<Id<ChannelMarker>> {
    click
        .channel
        .or(click.interaction.message.map(|target| target.channel))
}
