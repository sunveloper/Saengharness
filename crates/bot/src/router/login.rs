//! The account panel's login flow: 🔑 / ➕ spawn `claude auth login`, the card's 📋 opens the code modal, its
//! submit finishes the login. Flows live in memory only; a click on a forgotten id (restart,
//! timeout, done) says [`expired_flow_text`]. Doc: `docs/claude-accounts.md#login`.

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use super::clicks::{channel_of, settled};
use super::{Click, Router};
use crate::claude::account::{
    Accounts, LOGIN_TIMEOUT_S, LoginFlow, apply_setup, log_account, plan_setup,
};
use crate::claude::account_ui::{
    self, Pick, cancelled_text, card_expired_text, checking_code_text, expired_flow_text,
    gone_text, invalid_code_text,
};
use crate::dispatch::commands::Commands;
use crate::out::{Edit, Message, MessageRef};

const URL_WAIT: Duration = Duration::from_secs(60);
const CODE_WAIT: Duration = Duration::from_secs(90);

/// The running login flows by card id.
pub(super) struct Logins {
    next: AtomicU64,
    flows: Mutex<HashMap<u64, Entry>>,
    /// How long a card takes a code ([`LOGIN_TIMEOUT_S`]; tests shorten it).
    timeout: Duration,
}

#[derive(Clone)]
struct Entry {
    dir: String,
    new: bool,
    url: String,
    flow: Arc<Mutex<LoginFlow>>,
    card: Option<MessageRef>,
}

impl Logins {
    pub(super) fn new(timeout: Duration) -> Self {
        Logins {
            next: AtomicU64::new(1),
            flows: Mutex::new(HashMap::new()),
            timeout,
        }
    }

    pub(super) fn standard() -> Self {
        Self::new(Duration::from_secs(LOGIN_TIMEOUT_S))
    }

    fn map(&self) -> std::sync::MutexGuard<'_, HashMap<u64, Entry>> {
        self.flows.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn get(&self, id: u64) -> Option<Entry> {
        self.map().get(&id).cloned()
    }

    fn take(&self, id: u64) -> Option<Entry> {
        self.map().remove(&id)
    }

    fn running_url(&self, dir: &str) -> Option<String> {
        self.map()
            .values()
            .find(|e| e.dir == dir)
            .map(|e| e.url.clone())
    }
}

fn lock(flow: &Mutex<LoginFlow>) -> std::sync::MutexGuard<'_, LoginFlow> {
    flow.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Cancels off the async runtime (`cancel` kills a process tree).
async fn cancel(flow: Arc<Mutex<LoginFlow>>) {
    if let Err(e) = tokio::task::spawn_blocking(move || lock(&flow).cancel()).await {
        tracing::warn!(error = %e, reason = "cancel task failed", "router: login cancel failed");
    }
}

impl Router {
    /// `verb` is one of `relogin_pick`, `relogin`, `add`, `paste`, `code`, `cancel`,
    /// `set_default`; `arg` is the id after `:`, `value` the select value or pasted code.
    pub(super) async fn login_click(
        &self,
        cmds: &Arc<Commands>,
        verb: &str,
        arg: &str,
        value: &str,
        mut click: Click,
    ) {
        let acc = &cmds.accounts;
        // silent-ok: non-numeric card id becomes 0, which no login flow owns; the expired-card reply is shown
        let id = arg.parse::<u64>().unwrap_or_default();
        match verb {
            "relogin_pick" => {
                self.ack(&click.interaction).await;
                if let Some(channel) = channel_of(&click) {
                    let pick = Message {
                        content: account_ui::relogin_pick_text().to_owned(),
                        components: account_ui::relogin_select(acc),
                        ..Message::default()
                    };
                    self.send(channel, &pick).await;
                }
            }
            "relogin" | "add" => {
                self.ack(&click.interaction).await;
                let target = if verb == "add" {
                    Some(acc.next_new_dir().to_string_lossy().into_owned())
                } else if value.is_empty() {
                    // A 🔑 button carries the account's 1-based index in its id (`relogin:<n>`),
                    // the panel's select carries it in `value`.
                    acc.resolve(&id.to_string())
                } else {
                    acc.resolve(value)
                };
                match target {
                    Some(dir) => self.start_login(acc, &click, dir, verb == "add").await,
                    None => {
                        tracing::warn!(verb, reason = "account gone", "router: login skipped");
                        self.reply(&click, gone_text()).await;
                    }
                }
            }
            "paste" => match self.logins.get(id) {
                Some(_) => {
                    let modal = account_ui::code_modal(id);
                    // silent-ok: logged by Out::modal
                    let _ = self.queue.out().modal(&click.interaction, &modal).await;
                }
                None => {
                    self.ack(&click.interaction).await;
                    self.expired(&click, verb).await;
                }
            },
            "code" => {
                self.ack(&click.interaction).await;
                self.submit_code(acc, &click, id, value).await;
            }
            "check" => {
                self.ack(&click.interaction).await;
                self.check_login(acc, &click, id).await;
            }
            "cancel" => {
                if let Some(entry) = self.logins.take(id) {
                    cancel(entry.flow).await;
                }
                let edit = settled(cancelled_text().to_owned());
                self.queue.respond_edit(&mut click.interaction, edit).await;
            }
            "set_default" => {
                let edit = match acc
                    .resolve(arg)
                    .map(|dir| account_ui::pick_default(acc, &dir))
                {
                    None => settled(gone_text().to_owned()),
                    Some(Ok(Pick::Applied(text))) => settled(text),
                    Some(Ok(Pick::Confirm { text, view })) => Edit {
                        content: Some(text),
                        components: Some(view.components()),
                        ..Edit::default()
                    },
                    Some(Err(err)) => {
                        tracing::warn!(error = %err, "router: account switch refused");
                        settled(account_ui::switch_refused_text(&err))
                    }
                };
                self.queue.respond_edit(&mut click.interaction, edit).await;
                self.repaint().await;
            }
            _ => unreachable!("account() routes only login verbs here"),
        }
    }

    /// Prepares the dir (new only), spawns the CLI, waits for the URL, posts the card.
    async fn start_login(&self, acc: &Arc<Accounts>, click: &Click, dir: String, new: bool) {
        if let Some(url) = self.logins.running_url(&dir) {
            tracing::info!(account = %log_account(&dir), reason = "already running", "router: login reused");
            self.reply(click, &account_ui::running_text(acc, &dir, &url))
                .await;
            return;
        }
        self.reply(click, &account_ui::preparing_text(&dir, new))
            .await;
        // ponytail: the running check and the insert straddle the spawn; two clicks within the
        // URL wait each start a CLI. A pending entry per dir would close it.
        let started = {
            let (acc, dir) = (acc.clone(), dir.clone());
            tokio::task::spawn_blocking(move || {
                if new {
                    apply_setup(&plan_setup(Path::new(acc.default_dir()), Path::new(&dir)))?;
                }
                let flow = acc.start_login(&dir)?;
                let url = flow.wait_url(URL_WAIT);
                Ok::<_, std::io::Error>((flow, url))
            })
            .await
            .unwrap_or_else(|e| Err(std::io::Error::other(e.to_string())))
        };
        let (flow, url) = match started {
            Ok(started) => started,
            Err(err) => {
                tracing::warn!(account = %log_account(&dir), error = %err, "router: login start failed");
                self.reply(click, &account_ui::start_failed_text(&err))
                    .await;
                return;
            }
        };
        let flow = Arc::new(Mutex::new(flow));
        let Some(url) = url else {
            let output = lock(&flow).output();
            cancel(flow).await;
            self.reply(click, &account_ui::no_url_text(&output)).await;
            return;
        };
        let id = self.logins.next.fetch_add(1, Ordering::SeqCst);
        let card = Message {
            content: account_ui::login_card_text(acc, &dir, &url, new),
            components: account_ui::login_card_components(id),
            ..Message::default()
        };
        let card = match channel_of(click) {
            Some(channel) => match self.queue.out().send(channel, &card).await {
                Ok(message) => Some(MessageRef { channel, message }),
                Err(error) => {
                    tracing::warn!(%error, "router: login card not sent");
                    None
                }
            },
            None => None,
        };
        let Some(card) = card else {
            cancel(flow).await;
            return;
        };
        self.logins.map().insert(
            id,
            Entry {
                dir: dir.clone(),
                new,
                url,
                flow,
                card: Some(card),
            },
        );
        tracing::info!(id, account = %log_account(&dir), new, "router: login card posted");
        let (logins, out) = (self.logins.clone(), self.queue.out().clone());
        tokio::spawn(async move {
            tokio::time::sleep(logins.timeout).await;
            let Some(entry) = logins.take(id) else {
                return;
            };
            tracing::info!(id, account = %log_account(&entry.dir), "router: login card expired");
            cancel(entry.flow).await;
            if let Some(card) = entry.card {
                // silent-ok: logged by Out::edit; card already expired
                let _ = out
                    .edit(card, &settled(card_expired_text().to_owned()))
                    .await;
            }
        });
    }

    async fn submit_code(&self, acc: &Arc<Accounts>, click: &Click, id: u64, code: &str) {
        let Some(entry) = self.logins.get(id) else {
            return self.expired(click, "code").await;
        };
        self.reply(click, checking_code_text()).await;
        let (flow, code) = (entry.flow.clone(), code.to_owned());
        let submitted = tokio::task::spawn_blocking(move || {
            let mut flow = lock(&flow);
            if flow.finished {
                return None;
            }
            let ok = flow.submit_code(&code, CODE_WAIT);
            Some((ok, flow.finished, flow.output()))
        })
        .await
        .ok()
        .flatten();
        let Some((ok, finished, output)) = submitted else {
            return self.expired(click, "code").await;
        };
        if !ok && !finished {
            return self.reply(click, invalid_code_text()).await;
        }
        self.logins.take(id);
        if !ok {
            return self
                .reply(click, &account_ui::login_failed_text(&output))
                .await;
        }
        self.finish_login(acc, click, &entry, None).await;
    }

    /// 🔄 on the card: the owner finished the login in the browser with no code for the CLI.
    /// One real `haiku`/`low` ping decides; an answer ends the flow exactly like a good code.
    async fn check_login(&self, acc: &Arc<Accounts>, click: &Click, id: u64) {
        let Some(entry) = self.logins.get(id) else {
            return self.expired(click, "check").await;
        };
        self.reply(click, &account_ui::proving_text(acc, &entry.dir))
            .await;
        let probe = {
            let (acc, dir) = (acc.clone(), entry.dir.clone());
            tokio::task::spawn_blocking(move || acc.probe(&dir))
                .await
                .unwrap_or_else(|error| (false, format!("probe task failed: {error}")))
        };
        if !probe.0 {
            tracing::info!(
                id,
                account = %log_account(&entry.dir),
                reason = "probe failed",
                "router: login check not finished"
            );
            return self
                .reply(
                    click,
                    &account_ui::not_logged_in_text(acc, &entry.dir, &probe.1),
                )
                .await;
        }
        self.logins.take(id);
        self.finish_login(acc, click, &entry, Some(probe)).await;
    }

    /// A good code or a 🔄 check: cancel the CLI, register the account, prove it with one real
    /// `haiku`/`low` ping, post the result (+ the ✅ default offer), settle the card, repaint.
    /// `probe` = a ping already made (the 🔄 path); None = make one here.
    async fn finish_login(
        &self,
        acc: &Arc<Accounts>,
        click: &Click,
        entry: &Entry,
        probe: Option<(bool, String)>,
    ) {
        cancel(entry.flow.clone()).await;
        let registered = account_ui::login_succeeded(acc, &entry.dir, entry.new);
        let (ok, output) = match probe {
            Some(probe) => probe,
            None => {
                self.reply(click, &account_ui::proving_text(acc, &entry.dir))
                    .await;
                let (acc, dir) = (acc.clone(), entry.dir.clone());
                tokio::task::spawn_blocking(move || acc.probe(&dir))
                    .await
                    .unwrap_or_else(|error| (false, format!("probe task failed: {error}")))
            }
        };
        tracing::info!(
            account = %log_account(&entry.dir),
            ok,
            registered = registered.is_ok(),
            "router: login finished"
        );
        match registered {
            Ok((text, offer)) => {
                let content = if ok {
                    format!("{text}{}", account_ui::probe_ok_suffix())
                } else {
                    format!("{text}\n\n{}", account_ui::probe_failed_text(&output))
                };
                let message = Message {
                    content,
                    components: if offer {
                        account_ui::set_default_components(acc, &entry.dir)
                    } else {
                        Vec::new()
                    },
                    ..Message::default()
                };
                if let Some(channel) = channel_of(click) {
                    self.send(channel, &message).await;
                }
            }
            Err(err) => {
                tracing::warn!(error = %err, "router: login not registered");
                self.reply(click, &format!("❌ {err}")).await;
            }
        }
        if let Some(card) = entry.card {
            let done = settled(account_ui::card_done_text(acc, &entry.dir));
            // silent-ok: logged by Out::edit
            let _ = self.queue.out().edit(card, &done).await;
        }
        self.repaint().await;
    }

    async fn expired(&self, click: &Click, verb: &str) {
        tracing::warn!(verb, reason = "flow gone", "router: login click refused");
        self.reply(click, expired_flow_text()).await;
    }

    async fn reply(&self, click: &Click, text: &str) {
        if let Some(channel) = channel_of(click) {
            self.say(channel, text).await;
        }
    }
}
