//! The `Logged in` card of the GE thread-open check (design ge-login-assist D3): a new thread on
//! the ge_web provider found Gemini Enterprise signed out, so the open waits behind this card.
//! The press re-checks ([`super::control::check`]); signed in = the stored open runs. Pending opens
//! live in memory only (one per channel, newest wins; a restart loses them = the owner resends).

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex, PoisonError};

use twilight_model::channel::message::Component;
use twilight_model::channel::message::component::ButtonStyle;
use twilight_model::id::Id;
use twilight_model::id::marker::ChannelMarker;

use super::control::{Ready, ready_now, render_ready};
use crate::cards::PREFIX;
use crate::out::{Message, Out};
use crate::t;

pub const KIND: &str = "ge_login";

/// `saengharness:ge_login:done:<flow>`.
pub fn custom_id(flow: u64) -> String {
    format!("{PREFIX}{KIND}:done:{flow}")
}

/// The flow of a [`custom_id`]; `None` for any other id.
pub fn parse_flow(custom_id: &str) -> Option<u64> {
    custom_id
        .strip_prefix(PREFIX)?
        .strip_prefix(KIND)?
        .strip_prefix(":done:")?
        .parse()
        .ok()
}

pub fn components(flow: u64, disabled: bool) -> Vec<Component> {
    vec![crate::components::row(vec![crate::components::button(
        custom_id(flow),
        t!(th: "ล็อกอินแล้ว", en: "Logged in"),
        Some("✅"),
        ButtonStyle::Success,
        disabled,
    )])]
}

/// The card text under the readiness text.
pub fn card_text(ready_text: &str) -> String {
    t!(
        th: format!("{ready_text}\nล็อกอินเสร็จแล้วกด ✅ บอตจะเปิด thread ให้เอง"),
        en: format!("{ready_text}\nWhen you are logged in, press ✅ and the bot opens the thread"),
    )
}

pub fn done_text() -> String {
    t!(
        th: "✅ Gemini Enterprise ล็อกอินแล้ว: กำลังเปิด thread".to_owned(),
        en: "✅ Gemini Enterprise is signed in: opening the thread".to_owned(),
    )
}

pub fn expired_text() -> String {
    t!(
        th: "การเปิด thread นี้หมดอายุแล้ว (บอตรีสตาร์ทหรือมีข้อความใหม่กว่า): ส่งข้อความเดิมอีกครั้ง".to_owned(),
        en: "This thread open expired (the bot restarted or a newer message replaced it): send the message again".to_owned(),
    )
}

pub type Resume = Box<dyn FnOnce() -> Pin<Box<dyn Future<Output = ()> + Send>> + Send>;

/// One open waiting for the owner's login.
pub struct PendingOpen {
    /// The channel the open came from (one pending open per channel).
    pub channel: u64,
    /// Runs the open the check held back (ping, then thread, then job).
    pub resume: Resume,
}

#[derive(Default)]
pub struct Pending {
    next: AtomicU64,
    by_flow: Mutex<HashMap<u64, PendingOpen>>,
}

impl Pending {
    /// Stores `open`, dropping an older one of the same channel; its flow id.
    pub fn put(&self, open: PendingOpen) -> u64 {
        let flow = self.next.fetch_add(1, Ordering::Relaxed) + 1;
        let mut map = self.by_flow.lock().unwrap_or_else(PoisonError::into_inner);
        map.retain(|_, p| p.channel != open.channel);
        map.insert(flow, open);
        flow
    }

    pub fn contains(&self, flow: u64) -> bool {
        self.by_flow
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains_key(&flow)
    }

    pub fn take(&self, flow: u64) -> Option<PendingOpen> {
        self.by_flow
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&flow)
    }
}

static PENDING: LazyLock<Pending> = LazyLock::new(Pending::default);

/// The bot's one pending-open map (dispatch, explorer and the router share it).
pub fn pending() -> &'static Pending {
    &PENDING
}

/// What the thread-open check says.
pub enum Gate {
    /// Signed in: go on with the ping and the thread.
    Go,
    /// Signed out: the `Logged in` card holds the open.
    Held,
    /// No thread: the owner-facing reason.
    Refused(String),
}

/// The refusal of a thread open on GE: `ready`'s text under the no-thread line.
pub fn refusal(ready: &Ready) -> String {
    let text = render_ready(ready);
    t!(
        th: format!("❌ ไม่ได้สร้าง thread ใหม่ เพราะ Gemini Enterprise ยังไม่พร้อม:\n{text}"),
        en: format!("❌ No new thread was created: Gemini Enterprise is not ready:\n{text}"),
    )
}

/// The GE readiness check before a thread opens off `channel` (design ge-login-assist D3):
/// signed in = [`Gate::Go`]; signed out = the `Logged in` card in `channel` holding `resume`;
/// anything else = [`Gate::Refused`].
pub async fn gate(out: &Out, channel: Id<ChannelMarker>, resume: Resume) -> Gate {
    gate_on(out, channel, ready_now().await, resume).await
}

/// [`gate`] with the readiness already known (tests drive it without Chrome).
pub async fn gate_on(out: &Out, channel: Id<ChannelMarker>, ready: Ready, resume: Resume) -> Gate {
    tracing::info!(
        op = "ge_web.open_check",
        channel = channel.get(),
        outcome = ready.name()
    );
    match ready {
        Ready::SignedIn => Gate::Go,
        Ready::NeedsLogin => {
            let flow = pending().put(PendingOpen {
                channel: channel.get(),
                resume,
            });
            let card = Message {
                content: card_text(&render_ready(&Ready::NeedsLogin)),
                components: components(flow, false),
                ..Message::default()
            };
            match out.send(channel, &card).await {
                Ok(id) => {
                    tracing::info!(
                        op = "ge_web.open_check",
                        channel = channel.get(),
                        flow,
                        card = id.get(),
                        outcome = "held"
                    );
                    Gate::Held
                }
                Err(error) => {
                    // silent-ok: the dropped open is refused below, the owner resends
                    let _ = pending().take(flow);
                    tracing::error!(op = "ge_web.open_check", channel = channel.get(), flow, %error, next = "open refused", "ge-web: login card not sent");
                    Gate::Refused(refusal(&Ready::NeedsLogin))
                }
            }
        }
        other => Gate::Refused(refusal(&other)),
    }
}
