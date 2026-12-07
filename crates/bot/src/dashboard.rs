//! Main-channel dashboard: one "Saengharness Control Panel — {host}" embed per host, posted once
//! and edited in place; its message id lives in the `dashboard` table so restarts reuse it.
//! Buttons come through the router as kind [`KIND`].

use common::store::Db;
use std::cmp::Ordering;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

use common::usage::pricing::PricingMap;
use rusqlite::{Connection, OptionalExtension};
use twilight_model::channel::message::component::{ButtonStyle, SelectMenuOption};
use twilight_model::channel::message::embed::{EmbedField, EmbedFooter};
use twilight_model::channel::message::{Component, Embed, EmojiReactionType};
use twilight_model::id::Id;
use twilight_model::id::marker::{ChannelMarker, MessageMarker};

use crate::backend_taxonomy;
use crate::backends::ANVIL;
use crate::cards::{PREFIX, disable_buttons, sql_id};
use crate::claude::account::{Accounts, PayloadHook, log_account};
use crate::claude::account_ui;
use crate::explorer::Explorer;
use crate::model_pick;
use crate::model_resolve;
use crate::out::edit_queue::EditQueue;
use crate::out::{DeleteButton, Edit, Interaction, Message, MessageRef, Modal, embed_parts};
use crate::profile_panel::{self, Target};
use crate::profiles::{self, Resolved};
use crate::report::{self, Daily, Outcome};
use crate::router::Click;
use crate::system_prompts;
use crate::t;
use crate::thread_naming;
use common::config::profiles::Catalog;

/// Router kind of every dashboard button: `saengharness:main_dashboard:<action>`.
pub const KIND: &str = "main_dashboard";
const COLOR: u32 = 0x58_65_F2;
/// Action of the 🌐 button: flips the display language ([`crate::i18n::toggle`]).
const LANG: &str = "lang";
/// Action of the 🧰 button: flips the craft tools' provider ([`crate::craft::toggle`]).
const CRAFT: &str = "craft";

fn shortcuts() -> &'static str {
    t!(
        th: "• **📖 วิธีใช้:** ดูคำสั่งและคู่มือ\n• **🔄 รีเฟรช:** ล้างข้อความในช่องนี้แล้ววาด dashboard ใหม่\n\
             • **🌐 English:** สลับภาษาข้อความของบอท",
        en: "• **📖 Help:** commands and guide\n• **🔄 Refresh:** clear this channel and draw the dashboard again\n\
             • **🌐 ภาษาไทย:** switch the bot's text language",
    )
}

fn footer() -> &'static str {
    t!(
        th: "Saengharness • คำสั่งแบบพิมพ์ยังคงใช้งานได้ตามปกติ (เช่น !claude, !ls, !help, !skill)",
        en: "Saengharness • Typed commands still work (e.g. !claude, !ls, !help, !skill)",
    )
}

fn help_title() -> &'static str {
    t!(th: "📖 วิธีใช้งาน Saengharness", en: "📖 How to use Saengharness")
}

fn restart_ask() -> &'static str {
    t!(
        th: "🔁 **Restart บอท?** งาน backend ที่กำลังรันอยู่ทุกตัวจะถูก kill ทันที",
        en: "🔁 **Restart the bot?** Every running backend job is killed at once",
    )
}

fn restarting() -> &'static str {
    t!(th: "🔁 กำลัง restart บอท…", en: "🔁 Restarting the bot…")
}

/// The 🌐 button's label: the language a click switches to, in that language.
pub fn lang_label() -> &'static str {
    t!(th: "English", en: "ภาษาไทย")
}
/// Action of the confirm button, followed by the unix second it was asked.
const CONFIRM: &str = "restart_confirm:";
/// Seconds a restart prompt stays answerable.
const CONFIRM_SECS: u64 = 60;
/// Action of the backend select (the main channel's `!<backend>`).
const BACKEND: &str = "backend";
/// Action of the model select (claude, agy, harness).
const MODEL: &str = "model";
/// Action of the effort select (claude, agy models with a ladder).
const EFFORT: &str = "effort";
/// Action of the provider select (harness): a pick restores that provider's last profile
/// ([`profiles::Profiles::set_provider`]).
const PROVIDER: &str = "provider";
/// Action of the 📝 system prompt select (anvil): a pick writes `[anvil] system_prompt`
/// ([`system_prompts::set_pick`]).
const SYSPROMPT: &str = "sysprompt";
/// The 📝 select value for "no system prompt".
const SYSPROMPT_NONE: &str = "__none__";
/// The select value that clears the stored pick (back to the backend's env default).
const MODEL_DEFAULT: &str = "__default__";
/// A system prompt file name as shown: without `.md`.
fn prompt_label(name: &str) -> &str {
    name.strip_suffix(".md").unwrap_or(name)
}
/// The model line when a backend gets no model flag.
fn no_model() -> &'static str {
    t!(th: "default ของ CLI (ไม่ส่ง --model)", en: "CLI default (no --model)")
}
/// Action of the 👤 Claude account button.
const ACCOUNT: &str = "account";
/// Action of the daily report button.
const REPORT: &str = "daily_report";
/// Action of the 🖥️ "My Computer" button: the `!ls` card in this channel.
pub const MY_COMPUTER: &str = "my_computer";
/// ⚙️ profile panel actions ([`crate::profile_panel`]): `pp:open`, `pp:save:...`, ...
const PANEL: &str = "pp:";

/// What the dashboard shows and does; the wiring fills it.
pub struct Panel {
    /// Machine name in the title.
    pub host: String,
    /// The `!help` usage text the 📖 popup shows.
    pub help: String,
    /// The backend a new thread in the main channel gets: the one resolver the owner sees.
    pub backend: Box<dyn Fn() -> String + Send + Sync>,
    /// Stores the main channel's backend (`SessionStore::set_backend`); `false` = refused.
    pub set_backend: Box<dyn Fn(&str) -> bool + Send + Sync>,
    /// Restarts the bot; runs after the confirm click is answered.
    pub restart: Box<dyn Fn() + Send + Sync>,
    /// The model resolver behind the harness model line and select; `None` = neither shown.
    pub models: Option<std::sync::Arc<crate::model_resolve::Models>>,
}

pub struct Dashboard {
    queue: EditQueue,
    // ponytail: SQLite calls run on the async worker thread, fine for one row per refresh; move
    // them to `spawn_blocking` if the dashboard ever gets busy.
    db: Db,
    channel: Id<ChannelMarker>,
    panel: Panel,
    /// Held across lookup and post, so concurrent first updates post one dashboard.
    post: tokio::sync::Mutex<()>,
    /// The 📋 daily report; boot sets it, unset = no button.
    report: OnceLock<Arc<Daily>>,
    /// Claude accounts for the "📧 Claude Account" field and the 👤 button, with the cache-only
    /// usage read; boot sets it, unset = neither.
    accounts: OnceLock<(Arc<Accounts>, PayloadHook)>,
    /// The `!ls` browser behind the 🖥️ button; boot sets it, unset = no button.
    explorer: OnceLock<Arc<Explorer>>,
    /// The last idle self-restart (`idle_restart::Ledger::last_restart`, epoch s) for the
    /// "🔁 Idle restart" field; boot sets it when idle restart is on, unset = no field.
    last_restart: OnceLock<LastRestart>,
    /// The "📧 Claude Account" line last drawn, for [`Dashboard::update_if_accounts_changed`].
    accounts_shown: Mutex<Option<String>>,
    /// Both craft commands + the configured pick; boot sets it when either command is set,
    /// unset = no 🧰 button or field.
    craft: OnceLock<crate::craft::Config>,
    /// `[orchestrator] enabled` for the "🎼 Mode" line ([`crate::orchestrator::dashboard_line`]);
    /// boot sets it, unset = no line.
    orchestrator: OnceLock<bool>,
}

/// The 🧰 button's label and the "🧰 Craft tools" field, both from [`crate::craft::resolve`]:
/// the label names the provider a click switches to, the field the one turns use now.
pub fn craft_parts(resolved: Option<crate::craft::Provider>) -> (String, String) {
    match resolved {
        Some(p) => (p.other().label().to_owned(), p.label().to_owned()),
        None => (
            "-".to_owned(),
            t!(th: "ปิด (ไม่มี command)", en: "off (no command)").to_owned(),
        ),
    }
}

/// Reads the last idle restart (epoch seconds), on every render.
pub type LastRestart = Box<dyn Fn() -> Option<i64> + Send + Sync>;

/// The "🔁 Idle restart ล่าสุด" value: a Discord timestamp (local to the reader) plus a
/// relative one; `-` when the bot never idle-restarted. A note line follows: once per idle period.
pub fn idle_restart_value(last: Option<i64>) -> String {
    let at = last.map_or("-".to_owned(), |at| format!("<t:{at}:f> (<t:{at}:R>)"));
    t!(
        th: format!("{at}\n*ทำ 1 ครั้งต่อช่วง idle; ครั้งต่อไปต้องมีงานใหม่ก่อน"),
        en: format!("{at}\n*Once per idle period; the next one needs new work first"),
    )
}

impl Dashboard {
    /// `conn` must have [`crate::MIGRATIONS`] applied.
    pub fn new(
        queue: EditQueue,
        conn: Connection,
        channel: Id<ChannelMarker>,
        panel: Panel,
    ) -> Self {
        Self {
            queue,
            db: Db::new(conn),
            channel,
            panel,
            post: tokio::sync::Mutex::new(()),
            report: OnceLock::new(),
            accounts: OnceLock::new(),
            explorer: OnceLock::new(),
            last_restart: OnceLock::new(),
            accounts_shown: Default::default(),
            craft: OnceLock::new(),
            orchestrator: OnceLock::new(),
        }
    }

    /// Wires the "🎼 Mode" line of the backend message (once; a second call is ignored).
    pub fn set_orchestrator(&self, enabled: bool) {
        if self.orchestrator.set(enabled).is_err() {
            tracing::warn!("dashboard: orchestrator mode already wired; ignored");
        }
    }

    /// Wires the 🧰 craft provider button + field (once; a second call is ignored).
    pub fn set_craft(&self, config: crate::craft::Config) {
        if self.craft.set(config).is_err() {
            tracing::warn!("dashboard: craft already wired; ignored");
        }
    }

    /// The provider craft tools use now ([`crate::craft::resolve`]); `None` = off or not wired.
    fn craft_resolved(&self) -> Option<crate::craft::Provider> {
        let config = self.craft.get()?;
        crate::craft::resolve(&self.db.conn(), config).map(|(p, _)| p)
    }

    /// Wires the "🔁 Idle restart ล่าสุด" field (once; a second call is ignored).
    pub fn set_last_restart(&self, read: LastRestart) {
        if self.last_restart.set(read).is_err() {
            tracing::warn!("dashboard: last restart already wired; ignored");
        }
    }

    /// Wires the 🖥️ "My Computer" button (once; a second call is ignored).
    pub fn set_explorer(&self, explorer: Arc<Explorer>) {
        if self.explorer.set(explorer).is_err() {
            tracing::warn!("dashboard: explorer already wired; ignored");
        }
    }

    /// Wires the 📋 daily report button (once; a second call is ignored).
    pub fn set_report(&self, daily: Arc<Daily>) {
        if self.report.set(daily).is_err() {
            tracing::warn!("dashboard: report already wired; ignored");
        }
    }

    /// Wires the "📧 Claude Account" field and the 👤 button (once; a second call is ignored).
    /// `cached` reads the usage cache only: a render never fetches.
    pub fn set_accounts(&self, accounts: Arc<Accounts>, cached: PayloadHook) {
        if self.accounts.set((accounts, cached)).is_err() {
            tracing::warn!("dashboard: accounts already wired; ignored");
        }
    }

    /// Redraws when the "📧 Claude Account" line (5h/weekly %, from the usage cache a claude
    /// turn or fetch fills) differs from the last one drawn; true when it redrew.
    pub async fn update_if_accounts_changed(&self) -> bool {
        let Some((accounts, cached)) = self.accounts.get() else {
            return false;
        };
        let line = account_ui::dashboard_line(accounts, cached.as_ref());
        if self.shown().as_deref() == Some(line.as_str()) {
            return false;
        }
        tracing::info!(
            channel = self.channel.get(),
            "dashboard: account usage changed"
        );
        self.update().await;
        true
    }

    /// The stored control-panel message (the first of the two) of this channel.
    pub fn message(&self) -> Option<Id<MessageMarker>> {
        self.stored_id("message_id")
    }

    /// The stored backend message (the second, below the panel) of this channel.
    pub fn backend_message(&self) -> Option<Id<MessageMarker>> {
        self.stored_id("backend_message_id")
    }

    /// `column` is one of the id columns of the `dashboard` table, never input.
    fn stored_id(&self, column: &str) -> Option<Id<MessageMarker>> {
        let found = sql_id(self.channel.get()).and_then(|channel| {
            self.db
                .conn()
                .query_row(
                    &format!("SELECT {column} FROM dashboard WHERE channel_id = ?1"),
                    [channel],
                    |row| row.get::<_, Option<i64>>(0),
                )
                .optional()
        });
        match found {
            Ok(id) => id
                .flatten()
                .and_then(|id| u64::try_from(id).ok())
                .and_then(Id::new_checked),
            Err(error) => {
                tracing::error!(%error, column, "dashboard: id lookup failed; posting a new one");
                None
            }
        }
    }

    /// Edits the stored messages in place (through the edit queue, latest wins); posts the ones
    /// not stored or gone per Discord. A gone panel reposts both, the old backend message
    /// deleted first so the order holds. Never resends on any other error.
    pub async fn update(&self) {
        self.paint_all(true).await;
    }

    /// A select / toggle answer (owner 2026-11-01, gate C): [`Self::update`] without the three
    /// `channel_message` lookups, the stored ids trusted. A message deleted meanwhile closes in
    /// the edit queue; the next [`Self::update`] (🔄, boot, account change) reposts the panel.
    async fn repaint(&self) {
        self.paint_all(false).await;
    }

    async fn paint_all(&self, lookup: bool) {
        let _post = self.post.lock().await;
        tracing::info!(channel = self.channel.get(), lookup, "dashboard: update");
        let main = self.live(self.message(), lookup).await;
        let gone = main.is_none();
        let stored_backend = self.backend_message();
        let backend = if gone {
            self.drop_stored(stored_backend, "backend").await
        } else {
            self.live(stored_backend, lookup).await
        };
        self.drop_retired_sub_agent().await;
        if !self
            .paint(main, self.embed(), self.components(), Self::store)
            .await
        {
            return;
        }
        self.paint(
            backend,
            self.backend_embed(),
            self.backend_components(),
            Self::store_backend,
        )
        .await;
    }

    /// The retired 🧩 Sub agent screen (owner 2026-11-28, docs/designs/sub-agent-model-selection.md):
    /// a stored `sub_agent_message_id` is deleted on Discord and the column cleared, so the first
    /// update after the upgrade (boot) removes it once; nothing when the column is empty. A failed
    /// delete (not gone) keeps the id for the next update.
    async fn drop_retired_sub_agent(&self) {
        let Some(message) = self.stored_id("sub_agent_message_id") else {
            return;
        };
        let target = MessageRef {
            channel: self.channel,
            message,
        };
        if let Err(error) = self.queue.out().delete(target).await
            && !error.is_dead()
        {
            return tracing::warn!(op = "dashboard.retire_sub_agent", channel = self.channel.get(), message_id = message.get(), %error, status = ?error.status(), next = "retried next update", "dashboard: retired sub agent screen not deleted");
        }
        let cleared = sql_id(self.channel.get()).and_then(|channel| {
            common::store::write(&mut self.db.conn(), |tx| {
                tx.execute(
                    "UPDATE dashboard SET sub_agent_message_id = NULL WHERE channel_id = ?1",
                    [channel],
                )
            })
        });
        match cleared {
            Ok(_) => tracing::info!(
                op = "dashboard.retire_sub_agent",
                channel = self.channel.get(),
                message_id = message.get(),
                outcome = "deleted",
                "dashboard: retired sub agent screen removed"
            ),
            Err(error) => {
                tracing::error!(op = "dashboard.retire_sub_agent", channel = self.channel.get(), message_id = message.get(), %error, next = "deleted again next update", "dashboard: sub agent id not cleared")
            }
        }
    }

    /// The stored message deleted and `None` for the paint that follows (a gone panel reposts
    /// the three in order); a failed delete keeps the id for the next update.
    async fn drop_stored(
        &self,
        message: Option<Id<MessageMarker>>,
        what: &str,
    ) -> Option<MessageRef> {
        let message = message?;
        let target = MessageRef {
            channel: self.channel,
            message,
        };
        match self.queue.out().delete(target).await {
            Err(error) if !error.is_dead() => tracing::warn!(
                message_id = message.get(),
                %error,
                status = ?error.status(),
                "dashboard: old {what} message not deleted"
            ),
            _ => tracing::info!(
                message_id = message.get(),
                "dashboard: old {what} message dropped"
            ),
        }
        None
    }

    /// The stored message unless none or gone per Discord; another lookup error keeps it.
    /// `lookup` false trusts the stored id (no request).
    async fn live(&self, message: Option<Id<MessageMarker>>, lookup: bool) -> Option<MessageRef> {
        let target = MessageRef {
            channel: self.channel,
            message: message?,
        };
        if !lookup {
            return Some(target);
        }
        match self.queue.out().channel_message(target).await {
            Err(error) if error.is_dead() => {
                tracing::info!(
                    message_id = target.message.get(),
                    %error,
                    "dashboard: message gone; reposting"
                );
                None
            }
            lookup => {
                if let Err(error) = lookup {
                    tracing::warn!(
                        message_id = target.message.get(),
                        %error,
                        status = ?error.status(),
                        "dashboard: lookup failed; editing anyway"
                    );
                }
                Some(target)
            }
        }
    }

    /// Queues the edit of a live message, else posts and `store`s it; false = the post failed.
    async fn paint(
        &self,
        live: Option<MessageRef>,
        embed: Embed,
        components: Vec<Component>,
        store: fn(&Self, Id<MessageMarker>),
    ) -> bool {
        if let Some(target) = live {
            let edit = Edit {
                embeds: Some(vec![embed]),
                components: Some(components),
                delete_button: DeleteButton::Never,
                ..Edit::default()
            };
            // Owner-facing: ahead of every progress tick (owner 2026-11-01, gate A).
            self.queue.queue_edit_urgent(target, edit);
            tracing::info!(
                message_id = target.message.get(),
                "dashboard: repaint queued"
            );
            return true;
        }
        let post = Message {
            embeds: vec![embed],
            components,
            delete_button: DeleteButton::Never,
            ..Message::default()
        };
        match self.queue.out().send(self.channel, &post).await {
            Ok(message) => {
                store(self, message);
                tracing::info!(message_id = message.get(), "dashboard: posted");
                true
            }
            Err(error) => {
                tracing::warn!(
                    %error,
                    status = ?error.status(),
                    "dashboard: post failed"
                );
                false
            }
        }
    }

    /// 🔄 (owner 2026-11-20): clears the channel the way a restart's start purge does, then
    /// posts the three messages again — only the process keeps running. Public for the live
    /// smoke, which cannot click a button.
    pub async fn refresh(&self) {
        let channel = self.channel;
        let deleted = crate::lifecycle::purge_channel(self.queue.out(), channel).await;
        self.forget_ids();
        tracing::info!(
            channel = channel.get(),
            count = deleted,
            "dashboard: refresh purge"
        );
        self.update().await;
    }

    /// The stored ids now point at messages the purge deleted: the row goes (its `message_id`
    /// is `NOT NULL`, so it cannot be blanked), so the paint that follows posts the three anew
    /// instead of editing gone messages.
    fn forget_ids(&self) {
        let cleared = sql_id(self.channel.get()).and_then(|channel| {
            common::store::write(&mut self.db.conn(), |tx| {
                tx.execute("DELETE FROM dashboard WHERE channel_id = ?1", [channel])
            })
        });
        if let Err(error) = cleared {
            tracing::error!(
                %error,
                "dashboard: ids not forgotten; the next update edits deleted messages"
            );
        }
    }

    /// A click the router routed here: owner-checked, on this bot's channel.
    pub async fn click(&self, click: Click) {
        let prefix = format!("{PREFIX}{KIND}:");
        let action = click
            .custom_id
            .strip_prefix(prefix.as_str())
            .unwrap_or_default()
            .to_owned();
        tracing::info!(custom_id = %click.custom_id, action = %action, "dashboard: click");
        match action.as_str() {
            "help" => self.help(&click).await,
            "refresh" => {
                self.ack(&click.interaction).await;
                self.refresh().await;
            }
            "restart" => self.ask_restart(&click).await,
            LANG => {
                self.ack(&click.interaction).await;
                match crate::i18n::toggle(&mut self.db.conn()) {
                    Ok(lang) => tracing::info!(lang = lang.code(), "dashboard: language switched"),
                    Err(error) => tracing::error!(%error, "dashboard: language not switched"),
                }
                self.repaint().await;
            }
            CRAFT => {
                self.ack(&click.interaction).await;
                if let Some(config) = self.craft.get() {
                    match crate::craft::toggle(&mut self.db.conn(), config) {
                        Ok(now) => tracing::info!(
                            provider = now.map_or("off", |p| p.code()),
                            "dashboard: craft provider switched"
                        ),
                        Err(error) => {
                            tracing::error!(%error, "dashboard: craft provider not switched")
                        }
                    }
                }
                self.repaint().await;
            }
            BACKEND => self.pick_backend(&click).await,
            PROVIDER => self.pick_provider(&click).await,
            SYSPROMPT => self.pick_system_prompt(&click).await,
            MODEL => self.pick_model(&click).await,
            EFFORT => self.pick_effort(&click).await,
            REPORT => self.daily_report(&click).await,
            ACCOUNT => self.account_panel(&click).await,
            MY_COMPUTER => {
                self.ack(&click.interaction).await;
                if let Some(explorer) = self.explorer.get() {
                    explorer
                        .open_card(self.channel, &explorer.resume_path())
                        .await;
                }
            }
            other if other.starts_with(PANEL) => {
                self.profile_click(&click, &other[PANEL.len()..]).await
            }
            other => match other.strip_prefix(CONFIRM) {
                Some(asked) => self.confirm_restart(click, asked).await,
                None => {
                    tracing::warn!(
                        custom_id = %click.custom_id,
                        reason = "unknown action",
                        "dashboard: click acked only"
                    );
                    self.ack(&click.interaction).await;
                }
            },
        }
    }

    /// The profile a new harness thread runs ([`Self::harness_profile`]): `(backend, profile
    /// name, label)`; `None` off harness or without a profile file.
    fn harness_model(&self) -> Option<(String, Option<String>, String)> {
        // silent-ok: no profile in the file = the no-model label; the turn names the fix
        let (name, label) = self
            .harness_profile()?
            .map_or((None, no_model().to_owned()), |(_, r)| {
                (Some(r.profile.name.clone()), profiles::label(&r))
            });
        Some(((self.panel.backend)(), name, label))
    }

    /// `anvil` with a profile file wired: the catalog and the profile a new thread runs
    /// ([`model_resolve::Models::harness_profile`], the turn's resolver).
    fn harness_profile(&self) -> Option<Result<(Catalog, Resolved), String>> {
        if (self.panel.backend)() != ANVIL {
            return None;
        }
        self.panel.models.as_ref()?.harness_profile(None)
    }

    /// The profile file handle, whatever the backend (the ⚙️ panel edits it on any backend).
    fn profile_file(&self) -> Option<&profiles::Profiles> {
        self.panel.models.as_ref()?.profiles.as_ref()
    }

    /// 📝 `(embedded names, the pick a new thread gets)` for anvil with a profile file wired and
    /// at least one embedded file; `None` otherwise. The one resolver the 📝 select and the
    /// embed line both read ([`system_prompts::new_thread_pick_at`], also the turn's reader).
    fn system_prompt_pick(&self) -> Option<(Vec<String>, Option<String>)> {
        if (self.panel.backend)() != ANVIL {
            return None;
        }
        let file = self.profile_file()?;
        let names = system_prompts::names();
        if names.is_empty() {
            return None;
        }
        Some((
            names,
            system_prompts::new_thread_pick_at(file.config_file()),
        ))
    }

    /// [`select_prices`] of the profile file; none = the embedded table.
    fn select_prices(&self) -> PricingMap {
        self.profile_file()
            .map_or_else(PricingMap::default, |f| select_prices(f.config_file()))
    }

    /// ⚙️ card of the file now: ⭐ = the profile a new harness thread runs (the 🧮 select's
    /// resolver); an empty catalog resolves none.
    fn profile_card(&self, confirm: Option<&Target>) -> Result<Message, String> {
        let file = self
            .profile_file()
            .ok_or(t!(th: "❌ ไม่มีไฟล์ profile", en: "❌ No profile file"))?;
        let (catalog, default) = match file.for_thread(None) {
            Ok((catalog, r)) => (catalog, Some(r.profile.name)),
            // silent-ok: no resolvable default (no profile yet) = no ⭐
            Err(_) => (
                common::config::profiles::read(file.config_file()).map_err(|e| {
                    t!(
                        th: format!("❌ อ่าน profile ไม่ได้: {e}"),
                        en: format!("❌ Profile unreadable: {e}"),
                    )
                })?,
                None,
            ),
        };
        Ok(profile_panel::card(&catalog, default.as_deref(), confirm))
    }

    /// Repaints the clicked ⚙️ card in place.
    async fn repaint_profiles(&self, click: &Click, confirm: Option<&Target>) {
        let card = match self.profile_card(confirm) {
            Ok(card) => card,
            Err(error) => return self.reply_error(error).await,
        };
        let Some(target) = click.interaction.message else {
            return tracing::warn!(
                reason = "no message",
                "dashboard: profile card repaint skipped"
            );
        };
        self.queue.queue_edit_urgent(
            target,
            Edit {
                content: Some(card.content),
                components: Some(card.components),
                delete_button: DeleteButton::Always,
                ..Edit::default()
            },
        );
    }

    async fn open_modal(&self, click: &Click, modal: Modal) {
        if let Err(error) = self.queue.out().modal(&click.interaction, &modal).await {
            tracing::warn!(%error, status = ?error.status(), "dashboard: profile modal failed");
        }
    }

    /// The edit modal of select value `value` (`profile:<n>` / `provider:<n>`) in the file now.
    fn edit_modal(path: &Path, value: &str) -> Option<Modal> {
        let catalog = common::config::profiles::read(path).ok()?; // silent-ok: unreadable = the "not found" reply
        match Target::parse(value)? {
            Target::Profile(name) => catalog
                .profiles
                .iter()
                .find(|p| p.name == name)
                .map(|p| profile_panel::profile_modal(Some(p))),
            Target::Provider(name) => catalog
                .providers
                .iter()
                .find(|p| p.name == name)
                .map(|p| profile_panel::provider_modal(Some(p))),
        }
    }

    /// ⚙️ panel `pp:<action>`: open / refresh / cancel the card, add and edit modals, their
    /// submits (`save:<profile|provider>[:<name>]`), remove with a confirm row.
    async fn profile_click(&self, click: &Click, action: &str) {
        let Some(path) = self.profile_file().map(|f| f.config_file().to_path_buf()) else {
            self.ack(&click.interaction).await;
            return tracing::warn!(
                reason = "no profile file",
                "dashboard: profile click ignored"
            );
        };
        let value = click.values.first().map_or("", String::as_str);
        match action {
            "open" => {
                self.ack(&click.interaction).await;
                match self.profile_card(None) {
                    Ok(card) => {
                        if let Err(error) = self.queue.out().send(self.channel, &card).await {
                            tracing::warn!(%error, status = ?error.status(), "dashboard: profile card failed");
                        }
                    }
                    Err(error) => self.reply_error(error).await,
                }
            }
            "refresh" | "cancel" => {
                self.ack(&click.interaction).await;
                self.repaint_profiles(click, None).await;
            }
            "add_profile" => {
                self.open_modal(click, profile_panel::profile_modal(None))
                    .await
            }
            "add_provider" => {
                self.open_modal(click, profile_panel::provider_modal(None))
                    .await
            }
            "edit" => match Self::edit_modal(&path, value) {
                Some(modal) => self.open_modal(click, modal).await,
                None => {
                    self.ack(&click.interaction).await;
                    self.reply_error(t!(
                        th: format!("❌ ไม่พบ `{value}` แล้ว: กด 🔄"),
                        en: format!("❌ `{value}` is gone: press 🔄"),
                    ))
                    .await;
                }
            },
            "remove" => {
                self.ack(&click.interaction).await;
                self.repaint_profiles(click, Target::parse(value).as_ref())
                    .await;
            }
            other => {
                self.ack(&click.interaction).await;
                let saved =
                    if let Some(target) = other.strip_prefix("confirm:").and_then(Target::parse) {
                        profile_panel::remove(&path, &target).map(|()| None)
                    } else if let Some(rest) = other.strip_prefix("save:") {
                        let (kind, name) = rest
                            .split_once(':')
                            .map_or((rest, None), |(kind, name)| (kind, Some(name)));
                        match kind {
                            "profile" => profile_panel::save_profile(&path, name, &click.values)
                                .map(|_| None),
                            _ => profile_panel::save_provider(&path, name, &click.values)
                                .map(|saved| name.is_none().then_some(saved)),
                        }
                    } else {
                        return tracing::warn!(
                            action = other,
                            reason = "unknown action",
                            "dashboard: profile click acked only"
                        );
                    };
                match saved {
                    Err(error) => self.reply_error(error).await,
                    Ok(added) => {
                        tracing::info!(action = other, "dashboard: profile file changed");
                        self.repaint_profiles(click, None).await;
                        self.update().await;
                        self.post_key_card(&path, added).await;
                    }
                }
            }
        }
    }

    /// A new provider's key goes through the key_entry card.
    async fn post_key_card(&self, path: &Path, added: Option<String>) {
        let Some(name) = added else { return };
        let provider = common::config::profiles::read(path)
            .ok() // silent-ok: just written; a failed read skips the key card
            .and_then(|c| c.providers.into_iter().find(|p| p.name == name));
        let Some(provider) = provider else { return };
        let card = crate::key_entry::card(&provider);
        if let Err(error) = self.queue.out().send(self.channel, &card).await {
            tracing::warn!(%error, status = ?error.status(), "dashboard: key card failed");
        }
    }

    /// claude / agy: `(backend, model, effort)` a new thread gets
    /// ([`crate::model_resolve::Models::new_thread_pick`], the one resolver the embed and the
    /// selects read); `None` for any other backend or without a resolver.
    fn profile_pick(&self) -> Option<(String, Option<String>, Option<String>)> {
        let models = self.panel.models.as_ref()?;
        let backend = (self.panel.backend)();
        let profiled = backend == model_resolve::CLAUDE || models.backend(&backend).is_some();
        if !profiled || !model_pick::has_model_choices(models, &backend) {
            return None;
        }
        let (model, effort) = models.new_thread_pick(&backend);
        Some((backend, model, effort))
    }

    /// The embed's model line text, from the same resolvers as the selects.
    fn model_label(&self) -> Option<String> {
        if let Some((_, _, label)) = self.harness_model() {
            return Some(label);
        }
        let (backend, model, effort) = self.profile_pick()?;
        let models = self.panel.models.as_ref()?;
        Some(match model {
            Some(model) => {
                model_pick::choice_label(models, &backend, Some(&model), effort.as_deref())
            }
            None => no_model().to_owned(),
        })
    }

    /// The backend message: status, what a new thread runs, the model line and the 📧 account field.
    fn backend_embed(&self) -> Embed {
        let backend = (self.panel.backend)();
        let display = thread_naming::label(&backend);
        let model_line = self
            .model_label()
            .map(|label| format!("\n🧮 Model: **{label}**"))
            // silent-ok: no model label means no model line
            .unwrap_or_default();
        // 📝 line after the model line, before the mode line; anvil with embedded files only.
        let model_line = match self.system_prompt_pick() {
            Some((_, pick)) => {
                let shown = pick.as_deref().map_or_else(
                    || t!(th: "ไม่ใช้", en: "none").to_owned(),
                    |name| prompt_label(name).to_owned(),
                );
                format!("{model_line}\n📝 System prompt: **{shown}**")
            }
            None => model_line,
        };
        // Same resolution as `Backends::agent_mode`: an unresolved profile keeps today's `true`.
        let profile_ok = self
            .harness_profile()
            .and_then(Result::ok) // silent-ok: no profile = `agent_mode` logs profile_unresolved, mode unchanged
            .is_none_or(|(_, r)| r.profile.orchestrator);
        let model_line = match self
            .orchestrator
            .get()
            .and_then(|&on| crate::orchestrator::dashboard_line(on, &backend, profile_ok))
        {
            Some(mode) => format!("{model_line}\n{mode}"),
            None => model_line,
        };
        let icon = emoji(&backend);
        let mut embed = embed(
            "🤖 Backend".to_owned(),
            t!(
                th: format!(
                    "### {icon} สถานะปัจจุบัน: `{display}`\nเธรดใหม่ที่เปิดในช่องนี้จะใช้ **{display}** อัตโนมัติ{model_line}"
                ),
                en: format!(
                    "### {icon} Current status: `{display}`\nNew threads opened in this channel use **{display}** automatically{model_line}"
                ),
            ),
        );
        if let Some((accounts, cached)) = self.accounts.get() {
            let line = account_ui::dashboard_line(accounts, cached.as_ref());
            *self.shown() = Some(line.clone());
            embed.fields.push(EmbedField {
                inline: false,
                name: account_ui::dashboard_title(accounts),
                value: line,
            });
        }
        embed
    }

    /// The control panel message: everything but the backend parts.
    fn embed(&self) -> Embed {
        let mut embed = embed(
            format!("🎮 Saengharness Control Panel — {}", self.panel.host),
            t!(
                th: "💬 **เริ่มต้นใช้งาน:** พิมพ์ข้อความหรือ path โฟลเดอร์ในช่องนี้เพื่อเปิดเธรดใหม่",
                en: "💬 **Get started:** type a message or a folder path in this channel to open a new thread",
            )
            .to_owned(),
        );
        embed.fields = vec![EmbedField {
            inline: false,
            name: t!(th: "⚡ เมนูลัด", en: "⚡ Shortcuts").to_owned(),
            value: shortcuts().to_owned(),
        }];
        if self.craft.get().is_some() {
            embed.fields.push(EmbedField {
                inline: false,
                name: t!(th: "🧰 เครื่องมือ craft", en: "🧰 Craft tools").to_owned(),
                value: craft_parts(self.craft_resolved()).1,
            });
        }
        if let Some(read) = self.last_restart.get() {
            embed.fields.push(EmbedField {
                inline: false,
                name: t!(th: "🔁 Idle restart ล่าสุด", en: "🔁 Last idle restart").to_owned(),
                value: idle_restart_value(read()),
            });
        }
        embed.footer = Some(EmbedFooter {
            icon_url: None,
            proxy_icon_url: None,
            text: footer().to_owned(),
        });
        embed
    }

    fn store(&self, message: Id<MessageMarker>) {
        let stored = sql_id(self.channel.get()).and_then(|channel| {
            let message = sql_id(message.get())?;
            common::store::write(&mut self.db.conn(), |tx| {
                tx.execute(
                    "INSERT INTO dashboard (channel_id, message_id) VALUES (?1, ?2)
                     ON CONFLICT(channel_id) DO UPDATE SET message_id = excluded.message_id,
                     backend_message_id = NULL",
                    [channel, message],
                )
            })
        });
        if let Err(error) = stored {
            tracing::error!(%error, "dashboard: id not stored; the next update posts again");
        }
    }

    /// The backend message id, on the row [`Self::store`] wrote just before.
    fn store_backend(&self, message: Id<MessageMarker>) {
        let stored = sql_id(self.channel.get()).and_then(|channel| {
            let message = sql_id(message.get())?;
            common::store::write(&mut self.db.conn(), |tx| {
                tx.execute(
                    "UPDATE dashboard SET backend_message_id = ?2 WHERE channel_id = ?1",
                    [channel, message],
                )
            })
        });
        if let Err(error) = stored {
            tracing::error!(%error, "dashboard: backend id not stored; the next update posts again");
        }
    }

    /// 📖: the whole usage text as closable popups under the dashboard, as many as it needs.
    async fn help(&self, click: &Click) {
        self.ack(&click.interaction).await;
        let parts = embed_parts(help_title(), &self.panel.help);
        tracing::info!(count = parts.len(), "dashboard: help popup");
        for part in parts {
            let popup = Message {
                embeds: vec![embed(help_title().to_owned(), part)],
                delete_button: DeleteButton::Always,
                ..Message::default()
            };
            if let Err(error) = self.queue.out().send(self.channel, &popup).await {
                tracing::warn!(
                    %error,
                    status = ?error.status(),
                    "dashboard: help popup failed; rest skipped"
                );
                return;
            }
        }
    }

    /// 👤: posts the Claude account panel (the `!account` controls) to this channel; its clicks
    /// go to the router's account handler, which repaints this dashboard after a change.
    async fn account_panel(&self, click: &Click) {
        self.ack(&click.interaction).await;
        let Some((accounts, _)) = self.accounts.get() else {
            tracing::warn!(
                reason = "accounts not wired",
                "dashboard: account panel skipped"
            );
            return;
        };
        let panel = Message {
            embeds: vec![account_ui::panel_embed(accounts, 0)],
            components: account_ui::panel_components(accounts, 0),
            delete_button: DeleteButton::Always,
            ..Message::default()
        };
        match self.queue.out().send(self.channel, &panel).await {
            Ok(_) => tracing::info!(
                account = %log_account(&accounts.effective_dir()),
                "dashboard: account panel posted"
            ),
            Err(error) => {
                tracing::warn!(%error, status = ?error.status(), "dashboard: account panel failed")
            }
        }
    }

    /// 📋: posts the daily report to this channel, once per day (reset 06:00 local).
    async fn daily_report(&self, click: &Click) {
        self.ack(&click.interaction).await;
        let Some(daily) = self.report.get() else {
            tracing::warn!(
                reason = "report not wired",
                "dashboard: report click ignored"
            );
            return;
        };
        let out = self.queue.out();
        let outcome = daily
            .press(report::now(), |text| async move {
                let message = Message {
                    content: text,
                    ..Message::default()
                };
                out.send(self.channel, &message)
                    .await
                    .map(drop)
                    .map_err(|error| error.to_string())
            })
            .await;
        tracing::info!(outcome = ?outcome, "dashboard: report press");
        let reply = match outcome {
            Outcome::Posted => {
                self.update().await;
                let reset = chrono::TimeZone::timestamp_opt(
                    &chrono::Local,
                    report::next_reset_at(report::now()),
                    0,
                )
                .single()
                .map(|t| t.format("%d/%m %H:%M").to_string())
                // silent-ok: chrono single() is an Option; an ambiguous local time shows an empty reset
                .unwrap_or_default();
                t!(
                    th: format!("✅ ส่งรายงานแล้ว กดได้อีกหลัง {reset}"),
                    en: format!("✅ Report sent; press again after {reset}"),
                )
            }
            Outcome::Empty => t!(
                th: "ไม่มีความเคลื่อนไหว — ยังกดใหม่ได้วันนี้",
                en: "No activity — you can press again today",
            )
            .to_owned(),
            Outcome::Failed => t!(
                th: "สร้างรายงานไม่สำเร็จ — ยังกดใหม่ได้วันนี้",
                en: "Report failed — you can press again today",
            )
            .to_owned(),
            Outcome::Used => t!(
                th: "ใช้สิทธิ์วันนี้แล้ว กดได้อีกหลัง 06:00",
                en: "Already used today; press again after 06:00",
            )
            .to_owned(),
        };
        let message = Message {
            content: reply,
            delete_button: DeleteButton::Always,
            ..Message::default()
        };
        if let Err(error) = out.send(self.channel, &message).await {
            tracing::warn!(%error, status = ?error.status(), "dashboard: report reply failed");
        }
    }

    /// 🔁: asks first; the confirm button carries the second it was asked.
    async fn ask_restart(&self, click: &Click) {
        self.ack(&click.interaction).await;
        let prompt = Message {
            content: restart_ask().to_owned(),
            components: vec![row(vec![button(
                &format!("{CONFIRM}{}", unix_now()),
                t!(th: "ยืนยัน Restart", en: "Confirm restart"),
                "🔁",
                ButtonStyle::Danger,
            )])],
            delete_button: DeleteButton::Always,
            ..Message::default()
        };
        if let Err(error) = self.queue.out().send(self.channel, &prompt).await {
            tracing::warn!(
                %error,
                status = ?error.status(),
                "dashboard: restart prompt failed"
            );
        }
    }

    /// Answers first (the restart kills this process), then restarts; a late click only
    /// disables the prompt.
    async fn confirm_restart(&self, mut click: Click, asked: &str) {
        let fresh = asked
            .parse::<u64>()
            .is_ok_and(|asked| unix_now().saturating_sub(asked) <= CONFIRM_SECS);
        let edit = if fresh {
            Edit {
                content: Some(restarting().to_owned()),
                components: Some(Vec::new()),
                delete_button: DeleteButton::Never,
                ..Edit::default()
            }
        } else {
            Edit {
                components: Some(disable_buttons(&click.components, &[])),
                v2: click.v2,
                delete_button: DeleteButton::Never,
                ..Edit::default()
            }
        };
        self.queue.respond_edit(&mut click.interaction, edit).await;
        if fresh {
            tracing::info!(outcome = "confirmed", "dashboard: restart click");
            (self.panel.restart)();
        } else {
            tracing::info!(
                outcome = "expired",
                reason = "prompt older than 60s",
                "dashboard: restart click"
            );
        }
    }

    /// 🧮 select: writes the backend's store (the default entry clears it), then repaints from
    /// the resolver; a rejected value posts the reason under the dashboard.
    async fn pick_model(&self, click: &Click) {
        self.ack(&click.interaction).await;
        let Some(models) = self.panel.models.as_ref() else {
            tracing::warn!(
                reason = "no model resolver wired",
                "dashboard: model pick skipped"
            );
            return;
        };
        let backend = (self.panel.backend)();
        let value = click.values.first().map_or("", String::as_str);
        let model = (value != MODEL_DEFAULT && !value.is_empty()).then_some(value);
        let written = match (&models.profiles, self.harness_profile()) {
            (Some(file), Some(_)) => file.set_default(model).map(|()| {
                let resolved = self.harness_model().map(|(_, _, label)| label);
                tracing::info!(
                    picked = model.unwrap_or(""),
                    resolved = resolved.as_deref().unwrap_or(""),
                    "dashboard: default profile picked"
                );
            }),
            _ => models.profile_set(&backend, model, None, None).map(|()| {
                let (resolved, effort) = models.new_thread_pick(&backend);
                tracing::info!(
                    backend = %backend,
                    picked = model.unwrap_or(""),
                    resolved = resolved.as_deref().unwrap_or(""),
                    effort = effort.as_deref().unwrap_or(""),
                    "dashboard: model picked"
                );
            }),
        };
        if let Err(error) = written {
            tracing::warn!(backend = %backend, picked = value, %error, "dashboard: model pick rejected");
            let reply = Message {
                content: t!(
                    th: format!("❌ เปลี่ยน model ไม่สำเร็จ: {error}"),
                    en: format!("❌ Model change failed: {error}"),
                ),
                delete_button: DeleteButton::Always,
                ..Message::default()
            };
            if let Err(error) = self.queue.out().send(self.channel, &reply).await {
                tracing::warn!(%error, status = ?error.status(), "dashboard: model error reply failed");
            }
        }
        self.repaint().await;
    }

    /// ⚡ select: harness = the profile a new thread runs gets its `effort` key ([`profiles::Profiles::set_effort`]);
    /// claude / agy = the effort of the model a new thread gets, written to the backend's store,
    /// then a repaint from the resolver.
    async fn pick_effort(&self, click: &Click) {
        self.ack(&click.interaction).await;
        let value = click.values.first().map_or("", String::as_str);
        if let (Some(file), Some(Ok((_, picked)))) = (self.profile_file(), self.harness_profile()) {
            // harness: the ⚡ pick is the profile's own `effort` key (the default entry removes it).
            let name = picked.profile.name;
            let effort = (value != MODEL_DEFAULT && !value.is_empty()).then_some(value);
            match file.set_effort(&name, effort) {
                Ok(()) => tracing::info!(
                    profile = %name,
                    picked = effort.unwrap_or(""),
                    "dashboard: profile effort picked"
                ),
                Err(error) => {
                    tracing::warn!(profile = %name, picked = value, %error, "dashboard: profile effort rejected");
                    self.reply_error(t!(
                        th: format!("❌ เปลี่ยน effort ไม่สำเร็จ: {error}"),
                        en: format!("❌ Effort change failed: {error}"),
                    ))
                    .await;
                }
            }
            self.repaint().await;
            return;
        }
        let (Some((backend, model, _)), Some(models)) =
            (self.profile_pick(), self.panel.models.as_ref())
        else {
            tracing::warn!(
                reason = "backend has no effort pick",
                "dashboard: effort pick skipped"
            );
            self.repaint().await;
            return;
        };
        match models.profile_set(&backend, model.as_deref(), Some(value), None) {
            Ok(()) => {
                let (model, effort) = models.new_thread_pick(&backend);
                tracing::info!(
                    backend = %backend,
                    picked = value,
                    model = model.as_deref().unwrap_or(""),
                    effort = effort.as_deref().unwrap_or(""),
                    "dashboard: effort picked"
                );
            }
            Err(error) => {
                tracing::warn!(backend = %backend, picked = value, %error, "dashboard: effort pick rejected");
                self.reply_error(t!(
                    th: format!("❌ เปลี่ยน effort ไม่สำเร็จ: {error}"),
                    en: format!("❌ Effort change failed: {error}"),
                ))
                .await;
            }
        }
        self.repaint().await;
    }

    /// 🏢 select (harness): the provider new threads run, on its last profile; the sub agent
    /// moves to the same profile (`Profiles::set_default`, owner 2026-11-02). Then a repaint from the resolver.
    async fn pick_provider(&self, click: &Click) {
        self.ack(&click.interaction).await;
        let provider = click.values.first().map_or("", String::as_str);
        let picked = self
            .profile_file()
            .ok_or_else(|| t!(th: "❌ ไม่มีไฟล์ profile", en: "❌ No profile file").to_owned())
            .and_then(|file| file.set_provider(provider));
        match picked {
            Ok(profile) => tracing::info!(provider, %profile, "dashboard: provider picked"),
            Err(error) => {
                tracing::warn!(provider, %error, "dashboard: provider pick rejected");
                self.reply_error(error).await;
            }
        }
        self.repaint().await;
    }

    /// 📝 select (anvil): the system prompt file a NEW thread gets (`__none__` = none), written to
    /// `[anvil] system_prompt`; then a repaint from the resolver.
    async fn pick_system_prompt(&self, click: &Click) {
        self.ack(&click.interaction).await;
        let value = click.values.first().map_or("", String::as_str);
        let name = (value != SYSPROMPT_NONE && !value.is_empty()).then_some(value);
        let picked = self
            .profile_file()
            .ok_or_else(|| t!(th: "❌ ไม่มีไฟล์ profile", en: "❌ No profile file").to_owned())
            .and_then(|file| system_prompts::set_pick(file.config_file(), name));
        match picked {
            Ok(()) => tracing::info!(
                op = "system_prompt.pick",
                file = name.unwrap_or("none"),
                outcome = "saved",
                "dashboard: system prompt picked"
            ),
            Err(error) => {
                tracing::warn!(
                    op = "system_prompt.pick",
                    file = name.unwrap_or("none"),
                    outcome = "rejected",
                    error,
                    "dashboard: system prompt pick rejected"
                );
                self.reply_error(error).await;
            }
        }
        self.repaint().await;
    }

    /// 🤖 select: the backend new threads in the main channel get (`!<backend>` there). Then a
    /// repaint from the resolver.
    async fn pick_backend(&self, click: &Click) {
        self.ack(&click.interaction).await;
        let value = click.values.first().map_or("", String::as_str);
        if !crate::dispatch::BACKENDS.contains(&value) {
            tracing::warn!(
                picked = value,
                reason = "unknown backend",
                "dashboard: backend pick rejected"
            );
        } else if (self.panel.set_backend)(value) {
            tracing::info!(picked = value, resolved = %(self.panel.backend)(), "dashboard: backend picked");
        } else {
            tracing::warn!(
                picked = value,
                reason = "store refused the key",
                "dashboard: backend not stored"
            );
            self.reply_error(t!(
                th: format!("❌ เปลี่ยน backend ไม่สำเร็จ: `{value}`"),
                en: format!("❌ Backend change failed: `{value}`"),
            ))
            .await;
        }
        self.repaint().await;
    }

    async fn reply_error(&self, content: String) {
        let reply = Message {
            content,
            delete_button: DeleteButton::Always,
            ..Message::default()
        };
        if let Err(error) = self.queue.out().send(self.channel, &reply).await {
            tracing::warn!(%error, status = ?error.status(), "dashboard: error reply failed");
        }
    }

    /// Control panel rows: the buttons, at most 5 per row.
    fn components(&self) -> Vec<Component> {
        let mut buttons = vec![
            button(
                "help",
                t!(th: "วิธีใช้", en: "Help"),
                "📖",
                ButtonStyle::Secondary,
            ),
            button(
                "refresh",
                t!(th: "รีเฟรช", en: "Refresh"),
                "🔄",
                ButtonStyle::Secondary,
            ),
            button("restart", "Restart", "🔁", ButtonStyle::Danger),
            button(LANG, lang_label(), "🌐", ButtonStyle::Secondary),
        ];
        if self.craft.get().is_some() {
            let (label, _) = craft_parts(self.craft_resolved());
            buttons.push(button(CRAFT, &label, "🧰", ButtonStyle::Secondary));
        }
        if let Some(daily) = self.report.get() {
            let mut report = button(
                REPORT,
                t!(th: "รายงานประจำวัน", en: "Daily report"),
                "📋",
                ButtonStyle::Secondary,
            );
            if let Component::Button(button) = &mut report {
                button.disabled = daily.used_today(report::now());
            }
            buttons.push(report);
        }
        if self.explorer.get().is_some() {
            buttons.push(button(
                MY_COMPUTER,
                "My Computer",
                "🖥️",
                ButtonStyle::Secondary,
            ));
        }
        // 👤 Claude accounts; ⚙️ edits the profile file on any backend. Here, not on the backend
        // message: its 5 harness selects already fill Discord's 5-row cap (owner 2026-10-27).
        if self.accounts.get().is_some() {
            buttons.push(button(
                ACCOUNT,
                "Claude Accounts",
                "👤",
                ButtonStyle::Secondary,
            ));
        }
        if self.profile_file().is_some() {
            buttons.push(button(
                &format!("{PANEL}open"),
                "Anvil Profiles",
                "⚙️",
                ButtonStyle::Secondary,
            ));
        }
        buttons.chunks(5).map(|chunk| row(chunk.to_vec())).collect()
    }

    /// Backend message rows: 🤖 backend select; harness: 🏢 provider, 🧮 model and ⚡ effort
    /// (when the provider has `efforts`); claude / agy: their model and effort selects. Defaults
    /// and placeholders read the same resolvers as the embed. Selects only (👤 / ⚙️ sit on the
    /// control panel): at most 5 rows.
    fn backend_components(&self) -> Vec<Component> {
        let backend = (self.panel.backend)();
        let mut rows = vec![select(
            BACKEND,
            {
                let current = thread_naming::label(&backend);
                t!(
                    th: format!("🤖 Backend เธรดใหม่ (ปัจจุบัน: {current})"),
                    en: format!("🤖 New-thread backend (now: {current})"),
                )
            },
            self.backend_options(&backend),
        )];
        rows.extend(self.profile_selects());
        if let Some(Ok((catalog, picked))) = self.harness_profile() {
            rows.push(select(
                PROVIDER,
                {
                    let current = backend_taxonomy::provider_name(&picked.provider);
                    t!(
                        th: format!("🏢 Provider (ปัจจุบัน: {current})"),
                        en: format!("🏢 Provider (now: {current})"),
                    )
                },
                provider_options(&catalog, &picked),
            ));
            rows.push(select(
                MODEL,
                {
                    let current = profiles::label(&picked);
                    t!(
                        th: format!("🧮 Model (ปัจจุบัน: {current})"),
                        en: format!("🧮 Model (now: {current})"),
                    )
                },
                profile_options(&catalog, &picked, &self.select_prices()),
            ));
            // ⚡ only for a provider with `efforts` (filtered per model on Gemini, gate B).
            let ladder = profiles::offered_efforts(&picked.provider, &picked.profile.model);
            if !ladder.is_empty() {
                let effort = picked.profile.effort.as_deref();
                let mut efforts = vec![model_pick::SelectChoice {
                    label: t!(th: "ค่า default (provider)", en: "Default (provider)").to_owned(),
                    value: MODEL_DEFAULT.to_owned(),
                    emoji: String::new(),
                    description: Some(
                        t!(
                            th: "ลบ effort ออกจาก profile — ไม่ส่ง ใช้ค่าของ provider",
                            en: "Remove effort from the profile — not sent, provider default",
                        )
                        .to_owned(),
                    ),
                    default: effort.is_none(),
                }];
                efforts.extend(model_pick::ladder_options(&ladder, effort));
                rows.push(select(
                    EFFORT,
                    {
                        let current =
                            effort.map_or_else(|| "-".to_owned(), backend_taxonomy::effort_label);
                        t!(
                            th: format!("⚡ Effort (ปัจจุบัน: {current})"),
                            en: format!("⚡ Effort (now: {current})"),
                        )
                    },
                    options(efforts),
                ));
            }
        }
        if let Some((names, pick)) = self.system_prompt_pick() {
            // Discord allows 5 action rows; anvil holds backend, provider, model, effort + this.
            if rows.len() >= 5 {
                tracing::warn!(
                    op = "system_prompt.select",
                    outcome = "skipped",
                    rows = rows.len(),
                    "dashboard: no room for the system prompt select"
                );
            } else {
                rows.push(self.system_prompt_select(&names, pick.as_deref()));
            }
        }
        rows
    }

    /// 📝 select: "none" then one option per embedded file; `default` = `pick`
    /// ([`Self::system_prompt_pick`]), none when it is `None`.
    fn system_prompt_select(&self, names: &[String], pick: Option<&str>) -> Component {
        let choice = |label: &str, value: &str, default: bool| model_pick::SelectChoice {
            label: label.to_owned(),
            value: value.to_owned(),
            emoji: String::new(),
            description: None,
            default,
        };
        let mut choices = vec![choice(
            t!(th: "ไม่ใช้ system prompt", en: "No system prompt"),
            SYSPROMPT_NONE,
            pick.is_none(),
        )];
        choices.extend(
            names
                .iter()
                .map(|name| choice(prompt_label(name), name, pick == Some(name.as_str()))),
        );
        let current = pick.map_or_else(|| t!(th: "ไม่ใช้", en: "none"), prompt_label);
        select(
            SYSPROMPT,
            t!(
                th: format!("📝 System prompt (ปัจจุบัน: {current})"),
                en: format!("📝 System prompt (now: {current})"),
            ),
            options(choices),
        )
    }

    /// 🤖 select options: each backend, default = the resolved one.
    fn backend_options(&self, backend: &str) -> Vec<SelectMenuOption> {
        thread_naming::BACKENDS
            .iter()
            .map(|(key, _)| SelectMenuOption {
                default: *key == backend,
                description: None,
                emoji: Some(EmojiReactionType::Unicode {
                    name: emoji(key).to_owned(),
                }),
                label: crate::backend_taxonomy::option_label(key),
                value: (*key).to_owned(),
            })
            .collect()
    }

    /// claude / agy: the 🧮 model select and, when the model has a ladder, the ⚡ effort select.
    fn profile_selects(&self) -> Vec<Component> {
        let (Some((backend, model, effort)), Some(models)) =
            (self.profile_pick(), self.panel.models.as_ref())
        else {
            return Vec::new();
        };
        // silent-ok: no model label means empty display text
        let label = self.model_label().unwrap_or_default();
        // claude always has a model; agy can clear back to its env default.
        let clear = (backend != model_resolve::CLAUDE).then_some((
            MODEL_DEFAULT,
            t!(th: "ค่า default (config)", en: "Default (config)"),
            t!(
                th: "ไม่ override — ใช้ค่า default ของ backend นี้",
                en: "No override — use this backend's default",
            ),
        ));
        let mut rows = vec![select(
            MODEL,
            {
                let name = thread_naming::label(&backend);
                t!(
                    th: format!("🧮 Model {name} (ปัจจุบัน: {label})"),
                    en: format!("🧮 Model {name} (now: {label})"),
                )
            },
            options(model_pick::model_options(
                models,
                &backend,
                model.as_deref(),
                clear,
            )),
        )];
        let efforts =
            model_pick::effort_options(models, &backend, model.as_deref(), effort.as_deref());
        if !efforts.is_empty() {
            rows.push(select(
                EFFORT,
                {
                    let current = effort
                        .as_deref()
                        .map_or_else(|| "-".to_owned(), backend_taxonomy::effort_label);
                    t!(
                        th: format!("⚡ Effort (ปัจจุบัน: {current})"),
                        en: format!("⚡ Effort (now: {current})"),
                    )
                },
                options(efforts),
            ));
        }
        rows
    }

    async fn ack(&self, interaction: &Interaction) {
        if let Err(error) = self.queue.out().defer_update(interaction).await {
            tracing::warn!(%error, status = ?error.status(), "dashboard: click ack failed");
        }
    }

    fn shown(&self) -> MutexGuard<'_, Option<String>> {
        self.accounts_shown
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

/// The emoji that marks a backend on the dashboard.
pub(crate) fn emoji(backend: &str) -> &'static str {
    match backend {
        crate::model_resolve::AGY => "✨",
        crate::model_resolve::GROK => "🌌",
        crate::model_resolve::CODEX => "🌀",
        "claude" => "🧠",
        "anvil" => "⚒️",
        _ => "🤖",
    }
}

fn embed(title: String, description: String) -> Embed {
    Embed {
        author: None,
        color: Some(COLOR),
        description: Some(description),
        fields: Vec::new(),
        footer: None,
        image: None,
        kind: "rich".to_owned(),
        provider: None,
        thumbnail: None,
        timestamp: None,
        title: Some(title),
        url: None,
        video: None,
    }
}

/// The select options of `choices`; an empty emoji goes out as none (Discord rejects `""`).
pub(crate) fn options(choices: Vec<model_pick::SelectChoice>) -> Vec<SelectMenuOption> {
    choices
        .into_iter()
        .map(|c| SelectMenuOption {
            default: c.default,
            description: c.description,
            emoji: (!c.emoji.is_empty()).then_some(EmojiReactionType::Unicode { name: c.emoji }),
            label: c.label,
            value: c.value,
        })
        .collect()
}
/// 🏢 options: the providers with a profile, in the taxonomy's order (unknown ones after, in
/// config order), labelled with their display names; Discord: at most 25 options per select.
/// A retired provider is hidden ([`crate::profile_panel::provider_shown`]): an older
/// `config.toml` that still holds `[provider_agy]` lists it in neither renderer (2026-12-02).
pub fn provider_options(catalog: &Catalog, picked: &Resolved) -> Vec<SelectMenuOption> {
    let mut providers: Vec<_> = catalog
        .providers
        .iter()
        .filter(|v| crate::profile_panel::provider_shown(&v.name))
        .filter(|v| catalog.profiles.iter().any(|p| p.provider == v.name))
        .collect();
    providers.sort_by_key(|v| backend_taxonomy::provider_rank(&v.name));
    providers
        .into_iter()
        .take(25)
        .map(|v| SelectMenuOption {
            default: v.name == picked.provider.name,
            description: None,
            emoji: None,
            label: backend_taxonomy::provider_name(v)
                .chars()
                .take(100)
                .collect(),
            value: v.name.clone(),
        })
        .collect()
}

/// The prices the 🧮 select sorts by: `config_file`'s `[pricing_*]`, then the embedded table
/// (`PricingMap::price_for`). An unreadable file = the embedded table only, logged.
pub fn select_prices(config_file: &Path) -> PricingMap {
    common::config::pricing::read(config_file).unwrap_or_else(|error| {
        tracing::warn!(op = "dashboard.select_prices", path = %config_file.display(), %error,
            "dashboard: price overrides unreadable, 🧮 order uses the embedded table");
        PricingMap::default()
    })
}

/// 🧮 options: the picked provider's profiles in the taxonomy's model order (unknown ids after,
/// in config order), labelled with the model's display name, the profile name below. OpenCode
/// Go (owner 2026-11-14) sorts by price instead ([`by_price`]).
pub fn profile_options(
    catalog: &Catalog,
    picked: &Resolved,
    prices: &PricingMap,
) -> Vec<SelectMenuOption> {
    let provider = picked.provider.name.as_str();
    let mut profiles: Vec<_> = catalog
        .profiles
        .iter()
        .filter(|p| p.provider == provider)
        .collect();
    if provider == crate::opencode_go::PROVIDER {
        profiles.sort_by(|a, b| by_price(prices, provider, &a.model, &b.model));
    } else {
        profiles.sort_by_key(|p| backend_taxonomy::model_rank(provider, &p.model));
    }
    profiles
        .into_iter()
        .take(25)
        .map(|p| SelectMenuOption {
            default: p.name == picked.profile.name,
            description: Some(p.name.chars().take(100).collect()),
            emoji: None,
            label: backend_taxonomy::model_name(&picked.provider, p)
                .chars()
                .take(100)
                .collect(),
            value: p.name.clone(),
        })
        .collect()
}

/// Dearest first (owner 2026-11-14): output, then input, cache read, cache write (USD per token
/// on `provider`), then the newer model id ([`newer_first`]). An unpriced model sorts last.
pub(crate) fn by_price(prices: &PricingMap, provider: &str, a: &str, b: &str) -> Ordering {
    let key = |model: &str| {
        prices
            .price_for(Some(provider), model)
            .map(|p| [p.output, p.input, p.cache_read, p.cache_write])
    };
    let rates = |k: Option<[f64; 4]>| k.unwrap_or([f64::NEG_INFINITY; 4]);
    let (ka, kb) = (rates(key(a)), rates(key(b)));
    ka.iter()
        .zip(&kb)
        .map(|(x, y)| y.total_cmp(x))
        .find(|o| o.is_ne())
        .unwrap_or_else(|| newer_first(a, b))
}

/// Model ids, newer first: digit runs compare as numbers (`kimi-k3.1-pro` before `kimi-k3`,
/// `glm-5.10` before `glm-5.9`), the rest case-insensitively; a longer id after an equal prefix
/// counts newer.
fn newer_first(a: &str, b: &str) -> Ordering {
    fn parts(s: &str) -> Vec<(bool, String)> {
        let mut out: Vec<(bool, String)> = Vec::new();
        for c in s.to_ascii_lowercase().chars() {
            let digit = c.is_ascii_digit();
            match out.last_mut() {
                Some((d, run)) if *d == digit => run.push(c),
                _ => out.push((digit, c.to_string())),
            }
        }
        out
    }
    let cmp = |(da, x): &(bool, String), (db, y): &(bool, String)| match (da, db) {
        (true, true) => {
            let (x, y) = (x.trim_start_matches('0'), y.trim_start_matches('0'));
            x.len().cmp(&y.len()).then_with(|| x.cmp(y))
        }
        _ => x.cmp(y),
    };
    let (pa, pb) = (parts(a), parts(b));
    pa.iter()
        .zip(&pb)
        .map(|(x, y)| cmp(x, y))
        .find(|o| o.is_ne())
        .unwrap_or_else(|| pa.len().cmp(&pb.len()))
        .reverse()
}

/// One row holding the dashboard select `action`.
pub(crate) fn select(
    action: &str,
    placeholder: String,
    options: Vec<SelectMenuOption>,
) -> Component {
    row(vec![crate::components::select(
        format!("{PREFIX}{KIND}:{action}"),
        placeholder.chars().take(150).collect(),
        options,
        false,
    )])
}

pub(crate) fn button(action: &str, label: &str, emoji: &str, style: ButtonStyle) -> Component {
    crate::components::button(
        format!("{PREFIX}{KIND}:{action}"),
        label,
        Some(emoji),
        style,
        false,
    )
}

pub(crate) use crate::components::row;

fn unix_now() -> u64 {
    common::clock::secs_i64().unsigned_abs()
}
