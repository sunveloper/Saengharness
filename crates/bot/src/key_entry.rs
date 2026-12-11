//! `!key <provider>`: sets a `[provider_<name>]` `api_key` from Discord without the owner
//! typing it in chat (docs/harness.md#key-entry).
//!
//! The card offers a Discord modal and a one-shot LAN link (`[anvil] key_link_port`, token
//! valid [`TTL`], one use). Either way the key is saved only after `GET {base_url}/models`
//! answers 2xx with it. The card says whether a key is set, never the key; no log holds it.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use axum::extract::{Form, Path as UrlPath, State};
use axum::http::StatusCode;
use axum::response::{Html, IntoResponse, Response};
use common::config::profiles::{self, Catalog, PROVIDER_PREFIX};
use common::config::write;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use twilight_model::channel::message::component::{ActionRow, ButtonStyle, Component};
use twilight_model::id::Id;
use twilight_model::id::marker::{ChannelMarker, UserMarker};

use crate::cards::PREFIX;
use crate::dispatch::Incoming;
use crate::out::edit_queue::EditQueue;
use crate::out::{DeleteButton, Input, Message, Modal};
use crate::router::Click;
use crate::t;

/// The custom-id kind: `saengharness:key:<action>:<provider>`.
pub const KIND: &str = "key";
/// How long a LAN link token stays usable.
pub const TTL: Duration = Duration::from_secs(600);
/// How long the `/models` probe may take.
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(10);

fn stranger() -> &'static str {
    t!(
        th: "⛔ `!key` ใช้ได้เฉพาะเจ้าของบอท (`DISCORD_OWNER_ID`)",
        en: "⛔ `!key` is for the bot owner only (`DISCORD_OWNER_ID`)"
    )
}

fn gone() -> &'static str {
    t!(
        th: "ลิงก์นี้หมดอายุหรือใช้ไปแล้ว: กด 🔗 บนการ์ด `!key` ใหม่",
        en: "This link has expired or was already used: press 🔗 on a new `!key` card"
    )
}

/// One minted LAN link.
#[derive(Debug, Clone)]
pub struct Link {
    pub provider: String,
    pub channel: u64,
    born: Instant,
}

impl Link {
    fn fresh(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.born) < TTL
    }
}

/// Live LAN link tokens; `now` comes from the caller so tests drive expiry.
#[derive(Debug, Default)]
pub struct Links(HashMap<String, Link>);

impl Links {
    /// A new 32-byte random token (64 hex chars) for `provider`, replies going to `channel`.
    pub fn mint(&mut self, provider: &str, channel: u64, now: Instant) -> String {
        self.0.retain(|_, link| link.fresh(now));
        let mut bytes = [0u8; 32];
        getrandom::fill(&mut bytes).expect("OS random source");
        let token = bytes.iter().fold(String::new(), |mut hex, b| {
            let _ = write!(hex, "{b:02x}"); // silent-ok: writing to a String cannot fail
            hex
        });
        let link = Link {
            provider: provider.to_owned(),
            channel,
            born: now,
        };
        self.0.insert(token.clone(), link);
        token
    }

    /// The link behind `token` while fresh; does not use it up.
    pub fn peek(&self, token: &str, now: Instant) -> Option<&Link> {
        self.0.get(token).filter(|link| link.fresh(now))
    }

    /// Uses `token` up: the link while fresh, then never again.
    pub fn take(&mut self, token: &str, now: Instant) -> Option<Link> {
        self.0.remove(token).filter(|link| link.fresh(now))
    }

    /// Any fresh token left.
    pub fn live(&self, now: Instant) -> bool {
        self.0.values().any(|link| link.fresh(now))
    }
}

/// `GET {base_url}/models` with `key` as Bearer: the model count on 2xx, else `HTTP <code>` or
/// the transport error.
pub async fn probe(
    http: &reqwest::Client,
    base_url: &str,
    key: &str,
    timeout: Duration,
) -> Result<usize, String> {
    let url = format!("{}/models", base_url.trim_end_matches('/'));
    let response = http
        .get(&url)
        .bearer_auth(key)
        .timeout(timeout)
        .send()
        .await
        .map_err(|error| error.to_string())?;
    let status = response.status();
    if !status.is_success() {
        return Err(format!("HTTP {}", status.as_u16()));
    }
    let body = response.text().await.map_err(|error| error.to_string())?;
    Ok(serde_json::from_str::<serde_json::Value>(&body)
        .ok()
        .and_then(|v| v.get("data")?.as_array().map(Vec::len))
        .unwrap_or(0)) // silent-ok: a 2xx without a `data` list still accepts the key
}

/// The running LAN listener.
struct Server {
    addr: SocketAddr,
    /// Some until shutdown is asked.
    stop: Option<oneshot::Sender<()>>,
    task: JoinHandle<()>,
}

struct Inner {
    queue: EditQueue,
    config: PathBuf,
    owner: Option<Id<UserMarker>>,
    bind: SocketAddr,
    http: reqwest::Client,
    links: Mutex<Links>,
    server: Mutex<Option<Server>>,
}

/// The `!key` command, its card clicks and the LAN link listener.
pub struct KeyEntry(Arc<Inner>);

impl KeyEntry {
    /// `bind` = the LAN listener address (`0.0.0.0:<key_link_port>` in production).
    pub fn new(
        queue: EditQueue,
        config: PathBuf,
        owner: Option<Id<UserMarker>>,
        bind: SocketAddr,
    ) -> Self {
        Self(Arc::new(Inner {
            queue,
            config,
            owner,
            bind,
            http: reqwest::Client::new(),
            links: Mutex::default(),
            server: Mutex::default(),
        }))
    }

    /// `!key <provider>`; false = not this command.
    pub async fn command(&self, message: &Incoming) -> bool {
        let mut words = message.content.split_whitespace();
        if !words.next().is_some_and(|w| w.eq_ignore_ascii_case("!key")) {
            return false;
        }
        let name = words.next().unwrap_or_default().to_ascii_lowercase();
        let inner = &self.0;
        if inner.owner != Some(message.author) {
            tracing::info!(
                user = message.author.get(),
                reason = "not the owner",
                "key: refused"
            );
            inner.say(message.channel, stranger()).await;
            return true;
        }
        let card = match inner.provider(&name) {
            Ok((provider, _)) => card(&provider),
            Err(line) => {
                inner.say(message.channel, &line).await;
                return true;
            }
        };
        if let Err(error) = inner.queue.out().send(message.channel, &card).await {
            tracing::warn!(%error, channel = message.channel.get(), "key: card not sent");
        }
        true
    }

    /// A card button or the modal submit.
    pub async fn click(&self, click: Click) {
        let inner = &self.0;
        let action = click
            .custom_id
            .strip_prefix(&format!("{PREFIX}{KIND}:"))
            // silent-ok: the router sends only `saengharness:key:` ids; "" matches no verb.
            .unwrap_or_default();
        let (verb, name) = action.split_once(':').unwrap_or((action, ""));
        if verb == "modal" {
            if let Err(error) = inner
                .queue
                .out()
                .modal(&click.interaction, &modal(name))
                .await
            {
                tracing::warn!(%error, "key: modal not opened");
            }
            return;
        }
        if let Err(error) = inner.queue.out().defer_update(&click.interaction).await {
            tracing::warn!(%error, "key: defer failed");
        }
        let Some(channel) = click.channel else {
            tracing::warn!(custom_id = %click.custom_id, reason = "no channel", "key: click dropped");
            return;
        };
        match verb {
            "link" => self.post_link(name, channel).await,
            "submit" => {
                let key = click.values.first().map_or("", String::as_str);
                inner.say(channel, &inner.apply(name, key).await).await;
            }
            _ => tracing::warn!(custom_id = %click.custom_id, "key: unknown action"),
        }
    }

    /// What 🔗 does: mints a token, opens the listener if needed, posts the URL in `channel`.
    pub async fn post_link(&self, name: &str, channel: Id<ChannelMarker>) {
        let reply = match Inner::link(&self.0, name, channel.get()) {
            Ok(url) => t!(
                th: format!(
                    "🔗 เปิดในเครื่องที่อยู่ LAN เดียวกัน (ใช้ได้ครั้งเดียว ภายใน {} นาที): {url}",
                    TTL.as_secs() / 60
                ),
                en: format!(
                    "🔗 Open on a machine on the same LAN (one use, within {} min): {url}",
                    TTL.as_secs() / 60
                )
            ),
            Err(line) => line,
        };
        self.0.say(channel, &reply).await;
    }

    /// The LAN listener is up (shutdown not finished).
    pub fn is_listening(&self) -> bool {
        self.0
            .server
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .is_some_and(|server| !server.task.is_finished())
    }
}

impl Inner {
    async fn say(&self, channel: Id<ChannelMarker>, text: &str) {
        let message = Message {
            content: text.to_owned(),
            ..Message::default()
        };
        if let Err(error) = self.queue.out().send(channel, &message).await {
            tracing::warn!(%error, channel = channel.get(), "key: reply failed");
        }
    }

    /// The provider `name` from the file now, or the ❌ line listing the names.
    fn provider(&self, name: &str) -> Result<(profiles::Provider, Catalog), String> {
        let catalog = profiles::read(&self.config).map_err(|error| {
            t!(
                th: format!("❌ อ่าน config ไม่ได้: {error}"),
                en: format!("❌ Cannot read config: {error}")
            )
        })?;
        match catalog.providers.iter().find(|p| p.name == name) {
            Some(provider) => Ok((provider.clone(), catalog)),
            None => Err(unknown(name, &catalog)),
        }
    }

    /// Probes `key` on `provider`, saves it on 2xx; the reply line.
    async fn apply(&self, name: &str, key: &str) -> String {
        let key = key.trim();
        if key.is_empty() {
            return t!(
                th: format!("❌ {name}: key ว่าง"),
                en: format!("❌ {name}: key is empty")
            );
        }
        let provider = match self.provider(name) {
            Ok((provider, _)) => provider,
            Err(line) => return line,
        };
        let count = match probe(&self.http, &provider.base_url, key, PROBE_TIMEOUT).await {
            Ok(count) => count,
            Err(reason) => {
                tracing::info!(provider = name, %reason, outcome = "not saved", "key: probe failed");
                return t!(
                    th: format!("❌ {name}: key ใช้ไม่ได้ ({reason})"),
                    en: format!("❌ {name}: key does not work ({reason})")
                );
            }
        };
        // Logs and Discord scrub it from now on, not only after the next start.
        common::redact::global().add_value(key);
        let section = format!("{PROVIDER_PREFIX}{name}");
        match write::set(&self.config, Some(&section), "api_key", key) {
            Ok(_) => {
                crate::auth_alert::global().clear(name);
                tracing::info!(
                    provider = name,
                    models = count,
                    outcome = "saved",
                    "key: set"
                );
                t!(
                    th: format!("✅ บันทึก key ของ {name} แล้ว (models: {count})"),
                    en: format!("✅ Saved the key of {name} (models: {count})")
                )
            }
            Err(error) => {
                tracing::error!(%error, provider = name, "key: write failed");
                t!(
                    th: format!("❌ บันทึก key ไม่ได้: {error}"),
                    en: format!("❌ Cannot save the key: {error}")
                )
            }
        }
    }

    /// Mints a token for `name` and makes sure the listener runs; the URL to post.
    fn link(this: &Arc<Self>, name: &str, channel: u64) -> Result<String, String> {
        this.provider(name)?;
        let now = Instant::now();
        let token = this
            .links
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .mint(name, channel, now);
        let addr = match Self::listen(this) {
            Ok(addr) => addr,
            Err(error) => {
                this.links
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .take(&token, now);
                tracing::warn!(%error, port = this.bind.port(), "key: listener not opened");
                return Err(t!(
                    th: format!("❌ เปิดพอร์ต {} ไม่ได้: {error}", this.bind.port()),
                    en: format!("❌ Cannot open port {}: {error}", this.bind.port())
                ));
            }
        };
        let expiry = Arc::clone(this);
        tokio::spawn(async move {
            tokio::time::sleep(TTL).await;
            expiry.close_if_idle();
        });
        let host = if this.bind.ip().is_unspecified() {
            lan_ip()
        } else {
            this.bind.ip()
        };
        tracing::info!(provider = name, port = addr.port(), "key: link minted");
        Ok(format!("http://{host}:{}/key/{token}", addr.port()))
    }

    /// The running listener's address, or a new one bound on `bind`.
    fn listen(this: &Arc<Self>) -> std::io::Result<SocketAddr> {
        let mut server = this.server.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(running) = server.as_ref()
            && running.stop.is_some()
            && !running.task.is_finished()
        {
            return Ok(running.addr);
        }
        let listener = std::net::TcpListener::bind(this.bind)?;
        listener.set_nonblocking(true)?;
        let listener = tokio::net::TcpListener::from_std(listener)?;
        let addr = listener.local_addr()?;
        let app = axum::Router::new()
            .route(
                "/key/{token}",
                axum::routing::get(form_page).post(form_submit),
            )
            .with_state(Arc::clone(this));
        let (stop, stopped) = oneshot::channel::<()>();
        let task = tokio::spawn(async move {
            let shutdown = async {
                let _ = stopped.await; // silent-ok: a dropped sender also means stop
            };
            if let Err(error) = axum::serve(listener, app)
                .with_graceful_shutdown(shutdown)
                .await
            {
                tracing::warn!(%error, "key: listener failed");
            }
            tracing::info!(port = addr.port(), "key: listener closed");
        });
        tracing::info!(port = addr.port(), "key: listener opened");
        *server = Some(Server {
            addr,
            stop: Some(stop),
            task,
        });
        Ok(addr)
    }

    /// Stops the listener once no fresh token is left.
    fn close_if_idle(&self) {
        let live = self
            .links
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .live(Instant::now());
        if live {
            return;
        }
        let mut server = self.server.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(stop) = server.as_mut().and_then(|s| s.stop.take())
            && stop.send(()).is_err()
        {
            tracing::debug!("key: listener already gone");
        }
    }
}

async fn form_page(State(inner): State<Arc<Inner>>, UrlPath(token): UrlPath<String>) -> Response {
    let provider = inner
        .links
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .peek(&token, Instant::now())
        .map(|link| link.provider.clone());
    let Some(provider) = provider else {
        return (StatusCode::NOT_FOUND, Html(page(gone()))).into_response();
    };
    let body = t!(
        th: format!(
            "<h3>API key: {}</h3><form method=\"post\"><input type=\"password\" name=\"key\" \
             autocomplete=\"off\" required autofocus size=\"60\"> <button>บันทึก</button></form>\
             <p>ใช้ได้ครั้งเดียว; บันทึกเมื่อ <code>/models</code> ผ่านเท่านั้น</p>",
            escape(&provider)
        ),
        en: format!(
            "<h3>API key: {}</h3><form method=\"post\"><input type=\"password\" name=\"key\" \
             autocomplete=\"off\" required autofocus size=\"60\"> <button>Save</button></form>\
             <p>One use; saved only when <code>/models</code> passes</p>",
            escape(&provider)
        )
    );
    Html(page(&body)).into_response()
}

async fn form_submit(
    State(inner): State<Arc<Inner>>,
    UrlPath(token): UrlPath<String>,
    Form(fields): Form<HashMap<String, String>>,
) -> Response {
    let link = inner
        .links
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take(&token, Instant::now());
    let Some(link) = link else {
        return (StatusCode::NOT_FOUND, Html(page(gone()))).into_response();
    };
    let key = fields.get("key").map_or("", String::as_str);
    let reply = inner.apply(&link.provider, key).await;
    inner.say(Id::new(link.channel), &reply).await;
    inner.close_if_idle();
    Html(page(&format!("<p>{}</p>", escape(&reply)))).into_response()
}

fn page(body: &str) -> String {
    format!(
        "<!doctype html><meta charset=\"utf-8\"><meta name=\"viewport\" \
         content=\"width=device-width\"><title>Saengharness key</title>{body}"
    )
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// This machine's LAN address (the route to a public IP; no packet is sent), else loopback.
pub(crate) fn lan_ip() -> IpAddr {
    let found = std::net::UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).and_then(|socket| {
        socket.connect((Ipv4Addr::new(8, 8, 8, 8), 80))?;
        socket.local_addr()
    });
    match found {
        Ok(addr) => addr.ip(),
        Err(error) => {
            tracing::warn!(%error, fallback = "127.0.0.1", "key: no LAN address");
            IpAddr::V4(Ipv4Addr::LOCALHOST)
        }
    }
}

/// The ❌ line for a missing provider, listing the ones that exist.
fn unknown(name: &str, catalog: &Catalog) -> String {
    let names: Vec<String> = catalog
        .providers
        .iter()
        .map(|p| format!("`{}`", p.name))
        .collect();
    if names.is_empty() {
        return t!(
            th: "❌ ยังไม่มี `[provider_<name>]` ใน config",
            en: "❌ No `[provider_<name>]` in config yet"
        )
        .to_owned();
    }
    let head = if name.is_empty() {
        t!(
            th: "❌ ใช้ `!key <provider>`",
            en: "❌ Use `!key <provider>`"
        )
        .to_owned()
    } else {
        t!(
            th: format!("❌ ไม่มี provider `{name}`"),
            en: format!("❌ No provider `{name}`")
        )
    };
    t!(
        th: format!("{head}: มี {}", names.join(", ")),
        en: format!("{head}: available {}", names.join(", "))
    )
}

/// The key card of `provider`; the profile panel posts it after adding one.
pub fn card(provider: &profiles::Provider) -> Message {
    let status = if provider.api_key.is_empty() {
        t!(th: "ยังไม่ตั้ง", en: "not set")
    } else {
        t!(th: "ตั้งแล้ว ✅", en: "set ✅")
    };
    let content = t!(
        th: format!(
            "🔑 provider `{}` ({})\nkey: {status}\nกรอก key ทางไหนก็ได้: บันทึกเมื่อ `GET /models` ผ่านเท่านั้น",
            provider.name, provider.base_url
        ),
        en: format!(
            "🔑 provider `{}` ({})\nkey: {status}\nEnter the key either way: it is saved only when `GET /models` passes",
            provider.name, provider.base_url
        )
    );
    let name = &provider.name;
    Message {
        content,
        components: vec![Component::ActionRow(ActionRow {
            id: None,
            components: vec![
                button(
                    &format!("modal:{name}"),
                    t!(th: "กรอกใน Discord", en: "Enter in Discord"),
                    "📝",
                ),
                button(
                    &format!("link:{name}"),
                    t!(th: "ลิงก์ LAN", en: "LAN link"),
                    "🔗",
                ),
            ],
        })],
        delete_button: DeleteButton::Never,
        ..Message::default()
    }
}

fn button(action: &str, label: &str, emoji: &str) -> Component {
    crate::components::button(
        format!("{PREFIX}{KIND}:{action}"),
        label,
        Some(emoji),
        ButtonStyle::Primary,
        false,
    )
}

fn modal(name: &str) -> Modal {
    Modal {
        custom_id: format!("{PREFIX}{KIND}:submit:{name}"),
        title: format!("API key: {name}"),
        inputs: vec![Input::required(
            "key",
            t!(
                th: "วาง key (ทดสอบ /models ก่อนบันทึก)",
                en: "Paste the key (/models is tested before saving)"
            ),
            1,
            4000,
        )],
    }
}
