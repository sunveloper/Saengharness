//! The ONE precedence for a run's model / effort / account (M3):
//!
//! thread override (`!model`, effort) > thread pin (claude: `claude_model` / `claude_effort`,
//! written on the first turn when `pin`) > backend profile store (claude: [`ProfileStore`] per
//! account; agy: agy profile) > backend env default > nothing (no flag). Anvil backends read
//! the profile file instead (M10.4e): the thread's `!model <profile>` pin, else the default.
//!
//! Every runner calls [`Models::resolve`]; nothing else re-implements the order. Thread files
//! come from [`ThreadStore`] (M3.9), the agy store from [`ModelStore`] (M3.6).

use std::sync::Arc;

use common::config::profiles::Catalog;

use crate::claude::profile::{CLAUDE_EFFORTS, ModelSpec, ProfileStore, model_spec};
use crate::profiles::{EFFORT_PIN, PROFILE_PIN, Resolved};
use crate::t;

pub const SOURCE_THREAD: &str = "thread";
pub const SOURCE_PIN: &str = "pin";
pub const SOURCE_PROFILE: &str = "profile";
pub const SOURCE_ENV: &str = "env";
pub const SOURCE_NONE: &str = "none";
/// A profile model the account's plan cannot run fell back to the first allowed one.
pub const SOURCE_PLAN_FALLBACK: &str = "profile:plan-fallback";

pub const CLAUDE: &str = "claude";
/// agy's backend key (was `gemini` until the agy rename, owner 2026-11-05;
/// [`crate::agy::OLD_KEY`] still reads as this).
pub const AGY: &str = "agy";
/// The Grok CLI backend's key (`grok agent stdio`, `docs/grok-cli.md`).
pub const GROK: &str = "grok";
/// The Codex CLI backend's key (`codex app-server`, label `ChatGPT`, `docs/codex-cli.md`).
pub const CODEX: &str = "codex";

/// The model / effort / account a run uses.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pick {
    pub backend: String,
    /// `None` = send no model flag.
    pub model: Option<String>,
    pub effort: Option<String>,
    /// claude: the config dir the run uses.
    pub account: Option<String>,
    /// Which layer decided the model (`SOURCE_*`).
    pub source: &'static str,
}

/// Per-thread files (`sessions/<cid>/…`). M3.9's `SessionStore`
/// implements it.
pub trait ThreadStore: Send + Sync {
    /// `!model` override (`model.txt`).
    fn thread_model(&self, channel_id: u64) -> Option<String>;
    /// Effort override (`effort.txt`), only values on the widest ladder.
    fn thread_effort(&self, channel_id: u64) -> Option<String>;
    /// `None` / `""` clears.
    fn set_thread_model(&self, channel_id: u64, model: Option<&str>);
    /// `None` / `""` clears; `false` = rejected, nothing written.
    fn set_thread_effort(&self, channel_id: u64, effort: Option<&str>) -> bool;
    /// `<name>.txt` trimmed, `None` when missing or empty. Never writes.
    fn read_pin(&self, channel_id: u64, name: &str) -> Option<String>;
    /// `_pin_claude_value`: a stored value (valid per `valid`) wins; else pin `current` (an empty
    /// one pins nothing) and return it.
    fn pin(&self, channel_id: u64, name: &str, current: &str, valid: Option<&[&str]>) -> String;
    /// Overwrite `<name>.txt`; `None` / `""` removes it. `false` = the write failed.
    fn set_pin(&self, channel_id: u64, name: &str, value: Option<&str>) -> bool;
}

/// A non-claude backend's dashboard store (agy profile).
pub trait ModelStore: Send + Sync {
    /// Pickable models, dashboard order; `efforts` = the model's ladder.
    fn table(&self) -> Vec<ModelSpec>;
    /// The stored pick; `None` = nothing picked.
    fn model(&self) -> Option<String>;
    /// The stored effort of `model`; `None` when it has no ladder.
    fn effort(&self, model: &str) -> Option<String>;
    /// Write the pick (`None` model clears); `Err` = a value the table rejects.
    fn set(&self, model: Option<&str>, effort: Option<&str>) -> Result<(), String>;
    /// The backend's CLI offered these models (`(id, name)`, its order): a store that follows
    /// the CLI makes them its [`Self::table`]. Default: ignored.
    fn discovered(&self, offered: &[(String, String)]) {
        // silent-ok: a fixed-table store has nothing to learn
        let _ = offered;
    }
    /// Whether a turn should re-read the CLI's model list (codex: none cached, or older than an
    /// hour). Default: never.
    fn refresh_due(&self) -> bool {
        false
    }
}

/// One non-claude backend with a model store (agy): model + effort on a ladder, never pinned.
pub struct Backend {
    pub key: String,
    /// Env default model; `""` = none.
    pub env_default: String,
    pub store: Arc<dyn ModelStore>,
}

/// Everything resolution reads.
pub struct Models {
    pub threads: Arc<dyn ThreadStore>,
    pub claude: Arc<ProfileStore>,
    pub backends: Vec<Backend>,
    /// The harness profile file (M10.4c); `None` = harness backends send no model.
    pub profiles: Option<crate::profiles::Profiles>,
}

fn non_empty(value: Option<String>) -> Option<String> {
    value.filter(|v| !v.is_empty())
}

impl Models {
    pub fn backend(&self, key: &str) -> Option<&Backend> {
        self.backends.iter().find(|b| b.key == key)
    }

    /// The profile a harness thread runs (`channel_id` `None` = a new thread): the turn's resolver
    /// ([`crate::profiles::profile_for`]) that every renderer reads, with the thread's effort pin
    /// ([`EFFORT_PIN`]) applied. `None` = no profile file wired.
    pub fn harness_profile(
        &self,
        channel_id: Option<u64>,
    ) -> Option<Result<(Catalog, Resolved), String>> {
        let pin = channel_id.and_then(|cid| self.threads.read_pin(cid, PROFILE_PIN));
        let effort_pin = channel_id.and_then(|cid| self.threads.read_pin(cid, EFFORT_PIN));
        Some(
            self.profiles
                .as_ref()?
                .for_thread(pin.as_deref())
                .map(|(catalog, r)| {
                    (
                        catalog,
                        crate::profiles::apply_effort_pin(r, effort_pin.as_deref()),
                    )
                }),
        )
    }

    /// The local server `backend` runs on in thread `channel_id` (`None` = a new thread): its
    /// profile's provider `base_url` when [`crate::profiles::is_local`]. Bare `anvil` = the
    /// thread's profile, `anvil:<n>` = profile n; `None` for other backends or no profile file.
    pub fn local_url(&self, backend: &str, channel_id: Option<u64>) -> Option<String> {
        let r = self.backend_profile(backend, channel_id)?.ok()?; // silent-ok: no readable profile = nothing local
        crate::profiles::is_local(&r.provider).then(|| r.provider.base_url.trim().to_string())
    }

    /// The profile harness `backend` runs in thread `channel_id` (`None` = a new thread): bare
    /// `anvil` = the thread's pin and effort pin ([`Self::harness_profile`]), `anvil:<n>` / an
    /// old variant key = profile n with its own effort. `None` for other backends or no profile
    /// file.
    pub fn backend_profile(
        &self,
        backend: &str,
        channel_id: Option<u64>,
    ) -> Option<Result<Resolved, String>> {
        match crate::harness::backend_profile(backend)? {
            None => Some(self.harness_profile(channel_id)?.map(|(_, r)| r)),
            Some(name) => Some(
                self.profiles
                    .as_ref()?
                    .for_thread(Some(name))
                    .map(|(_, r)| r),
            ),
        }
    }

    /// The harness pick: the profile's model and effort, as the turn runs them.
    fn harness_pick(&self, backend: &str, channel_id: Option<u64>) -> Pick {
        let (model, effort, source) = match self.backend_profile(backend, channel_id) {
            Some(Ok(r)) => {
                let source = if r.source == crate::profiles::Source::Pinned {
                    SOURCE_PIN
                } else {
                    SOURCE_PROFILE
                };
                (Some(r.profile.model), r.profile.effort, source)
            }
            Some(Err(error)) => {
                tracing::warn!(backend, %error, "backend: harness profile unreadable, no model");
                (None, None, SOURCE_NONE)
            }
            None => (None, None, SOURCE_NONE),
        };
        Pick {
            backend: backend.to_string(),
            model: non_empty(model),
            effort: non_empty(effort),
            account: None,
            source,
        }
    }

    /// `anvil:<name>` per profile in the file: the eval / kanban selects offer them.
    pub fn profile_backends(&self) -> Vec<String> {
        match self.harness_profile(None) {
            Some(Ok((catalog, _))) => catalog
                .profiles
                .iter()
                .map(|p| crate::harness::profile_backend(&p.name))
                .collect(),
            _ => Vec::new(), // silent-ok: no profile file = no profile keys to offer
        }
    }

    /// `!model <profile>` in a harness thread: pin `name` (`None` clears); a name the file lacks
    /// is refused with the names it has.
    pub fn set_thread_profile(&self, channel_id: u64, name: Option<&str>) -> Result<(), String> {
        let name = name.map(str::trim).filter(|n| !n.is_empty());
        if let Some(name) = name {
            let (catalog, _) = self.harness_profile(None).ok_or_else(|| {
                t!(th: "❌ ไม่มีไฟล์ profile", en: "❌ No profile file").to_string()
            })??;
            crate::profiles::known(&catalog, name)?;
        }
        if self.threads.set_pin(channel_id, PROFILE_PIN, name) {
            Ok(())
        } else {
            Err(t!(th: "❌ บันทึก profile ของ thread ไม่ได้", en: "❌ Could not save the thread profile").into())
        }
    }

    /// `resolve`: the pick for this thread's next run on `backend`. `pin = false` only reads
    /// (session limit, previews). `account` forces a claude account (the pre-thread ping).
    pub fn resolve(
        &self,
        backend: &str,
        channel_id: u64,
        pin: bool,
        account: Option<&str>,
    ) -> Pick {
        let pick = self.pick_for(backend, channel_id, pin, account);
        tracing::info!(
            backend,
            channel = channel_id,
            pin,
            model = pick.model.as_deref().unwrap_or(""),
            effort = pick.effort.as_deref().unwrap_or(""),
            account = %pick.account.as_deref().map_or_else(|| "-".to_string(), crate::claude::profile::account_tag),
            source = pick.source,
            "backend: model resolved"
        );
        pick
    }

    /// The model a new thread on a harness `backend` gets: its profile's (the default for bare
    /// `anvil`); `(None, SOURCE_NONE)` for other backends or no profile file.
    pub fn new_thread_model(&self, backend: &str) -> (Option<String>, &'static str) {
        let pick = self.harness_pick(backend, None);
        (pick.model, pick.source)
    }

    /// (model, effort) a new thread on `backend` gets, as the dashboard shows it: claude = the
    /// effective account's profile (plan-filtered), agy = store then env default with the
    /// model's stored effort, harness = [`Self::new_thread_model`]. (None, None) otherwise.
    pub fn new_thread_pick(&self, backend: &str) -> (Option<String>, Option<String>) {
        if backend == CLAUDE {
            return self.profile_get(CLAUDE, None);
        }
        if crate::harness::backend_profile(backend).is_some() {
            let pick = self.harness_pick(backend, None);
            return (pick.model, pick.effort);
        }
        match self.backend(backend) {
            Some(b) => {
                let env = Some(b.env_default.trim().to_string()).filter(|e| !e.is_empty());
                let model = non_empty(b.store.model()).or(env);
                let effort = non_empty(model.as_deref().and_then(|m| b.store.effort(m)));
                (model, effort)
            }
            None => (None, None),
        }
    }

    fn pick_for(&self, backend: &str, channel_id: u64, pin: bool, account: Option<&str>) -> Pick {
        if crate::harness::backend_profile(backend).is_some() {
            return self.harness_pick(backend, Some(channel_id));
        }
        let thread_model = non_empty(self.threads.thread_model(channel_id));
        let thread_effort = non_empty(self.threads.thread_effort(channel_id));
        if backend == CLAUDE {
            return self.resolve_claude(channel_id, thread_model, thread_effort, pin, account);
        }
        let pick = |model, effort, source| Pick {
            backend: backend.to_string(),
            model,
            effort,
            account: None,
            source,
        };
        let Some(spec) = self.backend(backend) else {
            tracing::warn!(
                backend,
                channel = channel_id,
                reason = "no model store for this backend; thread override only",
                "backend: model store missing"
            );
            let source = if thread_model.is_some() {
                SOURCE_THREAD
            } else {
                SOURCE_NONE
            };
            return pick(thread_model, thread_effort, source);
        };
        let stored = non_empty(spec.store.model());
        let env = Some(spec.env_default.trim().to_string()).filter(|e| !e.is_empty());
        // A thread keeps the model / effort its first turn ran (owner, 2026-10-27): a turn
        // (`pin`) writes `<backend>_model` / `<backend>_effort`; read-only callers only read.
        // An agy thread pinned before the agy rename keeps reading its `gemini_*` pins; they are
        // never written (a pinned turn writes nothing).
        let old_pins = backend == AGY
            && self
                .threads
                .read_pin(channel_id, &format!("{AGY}_model"))
                .is_none()
            && self
                .threads
                .read_pin(channel_id, &format!("{}_model", crate::agy::OLD_KEY))
                .is_some();
        let key = if old_pins {
            crate::agy::OLD_KEY
        } else {
            backend
        };
        let model_pin = format!("{key}_model");
        let effort_pin = format!("{key}_effort");
        let pinned = non_empty(self.threads.read_pin(channel_id, &model_pin));
        let (model, source) = if let Some(m) = thread_model {
            (m, SOURCE_THREAD)
        } else if let Some(m) = pinned {
            (m, SOURCE_PIN)
        } else if let Some(m) = stored {
            (m, SOURCE_PROFILE)
        } else if let Some(m) = env {
            (m, SOURCE_ENV)
        } else {
            return pick(None, None, SOURCE_NONE);
        };
        let first_turn = pin && source != SOURCE_THREAD && source != SOURCE_PIN;
        if first_turn {
            self.threads.pin(channel_id, &model_pin, &model, None);
        }
        let ladder: Vec<&str> = spec
            .store
            .table()
            .iter()
            .find(|s| s.key == model)
            .map(|s| s.efforts.to_vec())
            .unwrap_or_default(); // silent-ok: unknown model has no effort ladder, Option lookup
        let effort = if ladder.is_empty() {
            None
        } else {
            let pinned_effort = self
                .threads
                .read_pin(channel_id, &effort_pin)
                .filter(|e| ladder.contains(&e.as_str()));
            match thread_effort {
                Some(e) if ladder.contains(&e.as_str()) => Some(e),
                _ if source == SOURCE_PIN && pinned_effort.is_some() => pinned_effort,
                _ => spec.store.effort(&model),
            }
        };
        let effort = non_empty(effort);
        if first_turn && let Some(e) = &effort {
            self.threads.pin(channel_id, &effort_pin, e, None);
        }
        pick(Some(model), effort, source)
    }

    fn resolve_claude(
        &self,
        channel_id: u64,
        thread_model: Option<String>,
        thread_effort: Option<String>,
        pin: bool,
        account: Option<&str>,
    ) -> Pick {
        let profile = &self.claude;
        if let Some(account) = account.filter(|a| !a.is_empty()) {
            // The pre-thread ping proves the account the NEW thread gets: that account's own
            // profile is the whole answer; this channel's pins must not leak across.
            let model = non_empty(Some(profile.get_claude_model(Some(account))));
            let effort = model
                .as_deref()
                .and_then(|m| non_empty(Some(profile.get_claude_effort(Some(m), Some(account)))));
            let source = if model.is_some() {
                SOURCE_PROFILE
            } else {
                SOURCE_NONE
            };
            return Pick {
                backend: CLAUDE.to_string(),
                model,
                effort,
                account: Some(account.to_string()),
                source,
            };
        }
        let accounts = profile.accounts();
        let account = if pin {
            accounts.thread_dir(channel_id)
        } else {
            accounts.thread_account(channel_id)
        };
        let acct = Some(account.as_str());
        let profile_model = profile.get_claude_model(acct);
        let fallback = !profile_model.is_empty() && {
            let raw = profile.stored_model(acct);
            model_spec(&raw).is_some() && !profile.allowed_models(acct).contains(&raw.as_str())
        };
        let profile_source = if fallback {
            SOURCE_PLAN_FALLBACK
        } else {
            SOURCE_PROFILE
        };
        let pinned_model = non_empty(if pin {
            Some(
                self.threads
                    .pin(channel_id, "claude_model", &profile_model, None),
            )
        } else {
            self.threads.read_pin(channel_id, "claude_model")
        });
        let (model, source) = match (thread_model, pinned_model) {
            (Some(m), _) => (Some(m), SOURCE_THREAD),
            (None, Some(p)) => {
                let source = if p != profile_model {
                    SOURCE_PIN
                } else {
                    profile_source
                };
                (Some(p), source)
            }
            (None, None) if !profile_model.is_empty() => (Some(profile_model), profile_source),
            (None, None) => (None, SOURCE_NONE),
        };
        let profile_effort = model
            .as_deref()
            .map(|m| profile.get_claude_effort(Some(m), acct))
            .unwrap_or_default(); // silent-ok: no model means no profile effort, Option
        let pinned_effort = non_empty(if pin {
            Some(self.threads.pin(
                channel_id,
                "claude_effort",
                &profile_effort,
                Some(CLAUDE_EFFORTS),
            ))
        } else {
            self.threads.read_pin(channel_id, "claude_effort")
        });
        let effort = thread_effort
            .or(pinned_effort)
            .or_else(|| non_empty(Some(profile_effort)));
        Pick {
            backend: CLAUDE.to_string(),
            model,
            effort,
            account: Some(account),
            source,
        }
    }

    /// `profile_get`: (model, effort) the backend's store holds; (None, None) without a store.
    pub fn profile_get(
        &self,
        backend: &str,
        account: Option<&str>,
    ) -> (Option<String>, Option<String>) {
        if backend == CLAUDE {
            let model = non_empty(Some(self.claude.get_claude_model(account)));
            let effort = model
                .as_deref()
                .and_then(|m| non_empty(Some(self.claude.get_claude_effort(Some(m), account))));
            return (model, effort);
        }
        match self.backend(backend) {
            Some(b) => {
                let model = non_empty(b.store.model());
                let effort = non_empty(model.as_deref().and_then(|m| b.store.effort(m)));
                (model, effort)
            }
            None => (None, None),
        }
    }

    /// `profile_set`: write the backend's store; `Err` for a backend without one or a value its
    /// table rejects.
    pub fn profile_set(
        &self,
        backend: &str,
        model: Option<&str>,
        effort: Option<&str>,
        account: Option<&str>,
    ) -> Result<(), String> {
        let model = model.filter(|m| !m.is_empty());
        let effort = effort.filter(|e| !e.is_empty());
        tracing::info!(
            backend,
            model = model.unwrap_or(""),
            effort = effort.unwrap_or(""),
            account = %account.map_or_else(|| "-".to_string(), crate::claude::profile::account_tag),
            "backend: profile set"
        );
        let result = self.profile_set_inner(backend, model, effort, account);
        if let Err(e) = &result {
            tracing::warn!(backend, error = %e, outcome = "error", "backend: profile set rejected");
        }
        result
    }

    fn profile_set_inner(
        &self,
        backend: &str,
        model: Option<&str>,
        effort: Option<&str>,
        account: Option<&str>,
    ) -> Result<(), String> {
        if backend == CLAUDE {
            if let Some(m) = model {
                self.claude.set_claude_model(m, account)?;
            }
            if let Some(e) = effort {
                self.claude.set_claude_effort(e, model, account)?;
            }
            return Ok(());
        }
        match self.backend(backend) {
            Some(b) => b.store.set(model, effort.filter(|_| model.is_some())),
            None => Err(format!("backend '{backend}' has no model profile store")),
        }
    }
}
