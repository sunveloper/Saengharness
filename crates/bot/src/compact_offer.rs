//! Manual compact: which pre-prompt step a turn runs and whether the turn-end button is offered
//! (design `docs/designs/manual-compact.md`). Pure decisions plus the per-session offer state
//! `compact_offer.json`.

use std::path::Path;

use crate::dispatch::TurnKind;

/// Session dir file of the offer state.
pub const OFFER_FILE: &str = "compact_offer.json";
/// The stored size reaching this many times the threshold compacts even with auto off.
pub const HARD_CEILING_FACTOR: i64 = 2;

/// The pre-prompt step of a turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pre {
    /// Nothing before the prompt.
    None,
    /// Today's automatic step (auto on, or an unattended turn).
    Auto,
    /// The owner armed the button.
    Armed,
    /// Far past the threshold with auto off.
    HardCeiling,
}

impl Pre {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Auto => "auto",
            Self::Armed => "armed",
            Self::HardCeiling => "hard_ceiling",
        }
    }
}

/// Which pre-prompt step runs. `reached` = the backend's own trigger (turns or tokens) fired;
/// `threshold` <= 0 = unknown, then `window` (tokens) gives the 90% ceiling.
pub fn mode(
    auto: bool,
    kind: TurnKind,
    reached: bool,
    prefix: Option<i64>,
    threshold: i64,
    window: Option<i64>,
    armed: bool,
) -> Pre {
    if armed {
        return Pre::Armed;
    }
    if reached && (auto || kind != TurnKind::Owner) {
        return Pre::Auto;
    }
    let ceiling = if threshold > 0 {
        Some(threshold.saturating_mul(HARD_CEILING_FACTOR))
    } else {
        window.filter(|w| *w > 0).map(|w| w.saturating_mul(9) / 10)
    };
    match (prefix, ceiling) {
        (Some(p), Some(c)) if p >= c => Pre::HardCeiling,
        _ => Pre::None,
    }
}

/// Post the turn-end button: auto off, not armed, threshold reached, and never offered or the size
/// grew another 20% of the threshold since the last offer.
pub fn offer(
    auto: bool,
    reached: bool,
    prefix: Option<i64>,
    threshold: i64,
    armed: bool,
    last_offered: Option<i64>,
) -> bool {
    if auto || armed || !reached {
        return false;
    }
    match (last_offered, prefix) {
        (None, _) => true,
        (Some(last), Some(p)) => p >= last.saturating_add((threshold / 5).max(1)),
        (Some(_), None) => false,
    }
}

/// What the turn-end button decision needs from a backend (`RunBackend::compact_offer_info`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OfferInfo {
    /// The channel's session dir (holds [`OFFER_FILE`]).
    pub dir: std::path::PathBuf,
    /// Stored session size in tokens.
    pub prefix: Option<i64>,
    pub threshold: i64,
    /// The backend's own trigger (turns or tokens) fired.
    pub reached: bool,
    /// The auto switch of the backend (`AGY_AUTO_COMPACT` / `[anvil] auto_rollover`).
    pub auto: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OfferState {
    pub armed: bool,
    pub last_offered: Option<i64>,
}

/// Defaults on a missing or corrupt file.
pub fn load(dir: &Path) -> OfferState {
    let path = dir.join(OFFER_FILE);
    let raw = match std::fs::read_to_string(&path) {
        Ok(raw) => raw,
        Err(error) => {
            if error.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!(op = "compact.offer", event = "read_failed", path = %path.display(), error = %error, next = "defaults used", "compact: offer state unreadable");
            }
            return OfferState::default();
        }
    };
    // silent-ok: corrupt JSON = defaults, rewritten on the next save
    let v: serde_json::Value = serde_json::from_str(&raw).unwrap_or_default();
    OfferState {
        armed: v.get("armed").and_then(|b| b.as_bool()).unwrap_or(false),
        last_offered: v.get("last_offered").and_then(|n| n.as_i64()),
    }
}

/// Atomic write (`.tmp` + rename); false (ERROR logged) when it failed.
pub fn save(dir: &Path, s: &OfferState) -> bool {
    let path = dir.join(OFFER_FILE);
    let body = serde_json::json!({"armed": s.armed, "last_offered": s.last_offered}).to_string();
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    match std::fs::write(&tmp, body).and_then(|()| std::fs::rename(&tmp, &path)) {
        Ok(()) => true,
        Err(error) => {
            tracing::error!(op = "compact.offer", event = "write_failed", path = %path.display(), error = %error, next = "offer state unchanged", "compact: offer state write failed");
            false
        }
    }
}

/// Back to defaults after a compact / rollover / clear of the session.
pub fn clear(dir: &Path) {
    let path = dir.join(OFFER_FILE);
    match std::fs::remove_file(&path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            tracing::error!(op = "compact.offer", event = "clear_failed", path = %path.display(), error = %error, next = "stale offer state stays", "compact: offer state clear failed");
        }
    }
}
