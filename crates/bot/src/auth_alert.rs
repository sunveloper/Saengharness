//! One notice per provider when its API key is rejected (docs/designs/llm-auth-expired.md D3).
//! `raise` posts to the main channel once until `clear` (a saved key); a restart re-arms it.

use std::collections::HashSet;
use std::sync::{Mutex, OnceLock, PoisonError};

use crate::t;

/// Fixed, untranslated start of the auth reply: `work` keys on it, never on the translated text.
pub const AUTH_MARK: &str = "🔑 [auth] ";

/// `run_result.output.kind` the harness sets for a provider auth failure.
pub const KIND_AUTH: &str = "auth";

type Poster = Box<dyn Fn(String) + Send + Sync>;

#[derive(Default)]
pub struct AuthAlert {
    raised: Mutex<HashSet<String>>,
    poster: Mutex<Option<Poster>>,
}

/// The bot-wide instance; the lifecycle installs its main-channel poster at boot.
pub fn global() -> &'static AuthAlert {
    static GLOBAL: OnceLock<AuthAlert> = OnceLock::new();
    GLOBAL.get_or_init(AuthAlert::default)
}

/// The turn reply for a rejected key: starts with [`AUTH_MARK`], names the provider and the fix.
pub fn reply(provider: &str) -> String {
    let text = t!(
        th: format!("{provider} ปฏิเสธ API key (หมดอายุหรือไม่ถูกต้อง) — บันทึก key ใหม่ด้วย 🔑 บนแดชบอร์ดหรือ `!key {provider}` แล้วส่งข้อความอีกครั้ง"),
        en: format!("{provider} rejected the API key (expired or invalid). Save a new key with 🔑 on the dashboard or `!key {provider}`, then resend your message.")
    );
    format!("{AUTH_MARK}{text}")
}

/// The provider an auth `reply` names (its first word after [`AUTH_MARK`]); None for any other text.
pub fn provider_of(reply: &str) -> Option<&str> {
    reply.strip_prefix(AUTH_MARK)?.split_whitespace().next()
}

impl AuthAlert {
    pub fn set_poster(&self, poster: Poster) {
        *self.poster.lock().unwrap_or_else(PoisonError::into_inner) = Some(poster);
    }

    /// Posts the notice once per provider until [`clear`](Self::clear); true = posted now.
    pub fn raise(&self, provider: &str, source: &str) -> bool {
        let first = self
            .raised
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(provider.to_owned());
        if !first {
            tracing::info!(provider, source, "auth: alert suppressed");
            return false;
        }
        tracing::error!(
            provider,
            source,
            next = format!("!key {provider}"),
            "auth: provider rejected key"
        );
        match &*self.poster.lock().unwrap_or_else(PoisonError::into_inner) {
            Some(post) => post(reply(provider)),
            None => tracing::warn!(provider, "auth: no main channel poster; notice not posted"),
        }
        true
    }

    /// True when no unresolved alert exists for `provider`.
    pub fn is_clear(&self, provider: &str) -> bool {
        !self
            .raised
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(provider)
    }

    /// A key was saved for `provider`: the next rejection alerts again.
    pub fn clear(&self, provider: &str) {
        let had = self
            .raised
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(provider);
        tracing::info!(provider, had, "auth: alert cleared");
    }
}
