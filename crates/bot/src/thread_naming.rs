//! Thread names `[title][Display][sessionId]` ≤100 chars.
//!
//! The name is a thread's source of truth: its backend and session id are read back from it
//! on every message ([`parse_thread_name`]), and after each turn [`sync_thread_name`] makes it
//! match the binding again. Legacy `[Backend][id] title` names parse.

use twilight_model::id::Id;
use twilight_model::id::marker::ChannelMarker;

use crate::out::Out;

/// Discord's cap, counted in UTF-16 units like twilight's validation.
pub const MAX_LEN: usize = 100;
/// A session box holding this is no id.
const PLACEHOLDER: &str = "-";
/// Title of a thread with none.
const UNTITLED: &str = "session";

/// (backend key, display label) in display order: the one label resolver for every renderer
/// ([`crate::backend_taxonomy`]).
pub use crate::backend_taxonomy::BACKENDS;
/// Old key or label -> its key (Anvil spec steps 1-2, owner 2026-11-05): a thread named
/// `[Harness]`, a `backend.txt` or a transcript row from before still binds. Read only, never
/// written.
const ALIASES: [(&str, &str); 2] = [("harness", "anvil"), ("gemini", "agy")];
/// Keys a stored row may still hold though no list offers them (Gemini retired 2026-12-02):
/// they resolve, keep their display label, and a turn on them refuses (`backends::agy_turn`).
const RETIRED_KEYS: [&str; 1] = ["agy"];
/// Backends whose third box is the model the job ran on, never a session id.
const MODEL_BOX: [&str; 1] = ["anvil"];
/// The backend that never gets a session box.
const NO_SESSION: &str = "agy";

/// The display label of a backend key; an unknown key shows as itself.
pub fn label(backend: &str) -> &str {
    let key = ALIASES
        .iter()
        .find(|(old, _)| *old == backend)
        .map_or(backend, |(_, key)| key);
    if RETIRED_KEYS.contains(&key) {
        return crate::backend_taxonomy::backend_label(key);
    }
    BACKENDS
        .iter()
        .find(|(k, _)| *k == key)
        .map_or(backend, |(_, label)| label)
}

/// The backend key a label or key names, case- and space-insensitive; a trailing ` (80K)`
/// context suffix is ignored.
pub fn backend_from_label(text: &str) -> Option<&'static str> {
    let token = text.trim().to_lowercase();
    let token = token
        .split_once(" (")
        .map_or(token.as_str(), |(head, _)| head);
    if token.is_empty() {
        return None;
    }
    BACKENDS
        .iter()
        .find(|(key, label)| *key == token || label.to_lowercase() == token)
        .map(|(key, _)| *key)
        .or_else(|| RETIRED_KEYS.iter().find(|key| **key == token).copied())
        .or_else(|| {
            ALIASES
                .iter()
                .find(|(old, _)| *old == token)
                .map(|(_, key)| *key)
        })
}

/// `[title][Display]`, then `[model]` for a [`MODEL_BOX`] backend or `[sessionId]` for any other
/// but agy. The title is cut with "…" so the name fits [`MAX_LEN`]; the boxes after it never.
pub fn format_thread_name(
    backend: &str,
    title: &str,
    session: Option<&str>,
    model: Option<&str>,
) -> String {
    let body = title.split_whitespace().collect::<Vec<_>>().join(" ");
    let body = swap_brackets(if body.is_empty() { UNTITLED } else { &body });
    let mut suffix = format!("[{}]", label(backend));
    let session = session.map_or("", str::trim);
    if MODEL_BOX.contains(&backend) {
        if let Some(model) = model.filter(|model| !model.is_empty()) {
            suffix.push_str(&format!("[{}]", swap_brackets(model)));
        }
    } else if backend != NO_SESSION && !session.is_empty() && session != PLACEHOLDER {
        suffix.push_str(&format!("[{session}]"));
    }
    let room = MAX_LEN.saturating_sub(utf16_len(&suffix) + 2).max(1);
    let body = if utf16_len(&body) > room {
        format!("{}…", utf16_prefix(&body, room - 1))
    } else {
        body
    };
    format!("[{body}]{suffix}")
}

/// What a thread name says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Parsed {
    /// None: no box names a backend; the caller binds `DEFAULT_BACKEND`.
    pub backend: Option<&'static str>,
    /// None when the box is absent, holds `-`, or is a [`MODEL_BOX`] backend's model.
    pub session: Option<String>,
    /// The first box (new shape), the text after the boxes (legacy), or the whole name.
    pub title: String,
}

/// New shape `[title][Backend][sid]` is told by a backend label in box 2, legacy
/// `[Backend][sid] title` by one in box 1; anything else is `(None, None, name)`.
pub fn parse_thread_name(name: &str) -> Parsed {
    let raw = name.trim();
    let unknown = || Parsed {
        backend: None,
        session: None,
        title: raw.to_owned(),
    };
    let (boxes, rest) = boxes(raw);
    let Some(first) = boxes.first() else {
        return unknown();
    };
    let (backend, title, session) = match boxes.get(1).and_then(|label| backend_from_label(label)) {
        Some(backend) => (backend, first.trim(), boxes.get(2)),
        None => match backend_from_label(first) {
            Some(backend) => (backend, rest.trim(), boxes.get(1)),
            None => return unknown(),
        },
    };
    let session = session
        .map(|session| session.trim())
        .filter(|session| {
            !session.is_empty() && *session != PLACEHOLDER && !MODEL_BOX.contains(&backend)
        })
        .map(str::to_owned);
    Parsed {
        backend: Some(backend),
        session,
        title: title.to_owned(),
    }
}

/// The folder leaf of a repo path; None when it has none.
pub fn repo_leaf(repo: &str) -> Option<&str> {
    repo.trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next()
        .filter(|leaf| !leaf.is_empty())
}

/// A thread's binding after a turn.
#[derive(Debug, Clone, Copy)]
pub struct After<'a> {
    /// The backend the thread is bound to now.
    pub backend: &'a str,
    /// The model the job ran on: the third box of a [`MODEL_BOX`] backend.
    pub model: Option<&'a str>,
    /// The session id the backend stored for the thread after the turn.
    pub stored_session: Option<&'a str>,
    /// The channel was marked for a fresh session; the caller takes the mark (one-shot).
    pub invalidated: bool,
    /// The thread's pending repo path: its folder leaf replaces the prompt title.
    pub repo: Option<&'a str>,
}

/// What a finished turn changes.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Synced {
    /// The new name; None when the current one already matches.
    pub rename: Option<String>,
    /// The name's session id, to store over the one the backend reported.
    pub pin: Option<String>,
}

/// An id already in the name wins over the one the backend reports (a fork or post-compaction
/// session) unless the channel was invalidated; the label follows the binding even without an id.
pub fn sync(name: &str, after: &After<'_>) -> Synced {
    let parsed = parse_thread_name(name);
    let title = after
        .repo
        .and_then(repo_leaf)
        .unwrap_or(parsed.title.as_str());
    let (session, pin) = match parsed.session {
        Some(id) if parsed.backend == Some(after.backend) && !after.invalidated => {
            let differs = after
                .stored_session
                .is_some_and(|stored| !stored.is_empty() && stored != id);
            let pin = differs.then(|| id.clone());
            (Some(id), pin)
        }
        _ => (after.stored_session.map(str::to_owned), None),
    };
    let title = if title.is_empty() { UNTITLED } else { title };
    let new = format_thread_name(after.backend, title, session.as_deref(), after.model);
    Synced {
        rename: (new != name).then_some(new),
        pin,
    }
}

/// [`sync`], renaming `thread` through `out` (a failure is logged, never raised); returns the
/// session id the caller stores back. Call it for threads only, never the main channel.
pub async fn sync_thread_name(
    out: &Out,
    thread: Id<ChannelMarker>,
    name: &str,
    after: &After<'_>,
) -> Option<String> {
    let synced = sync(name, after);
    if let Some(pin) = &synced.pin {
        tracing::info!(
            channel = thread.get(),
            backend = after.backend,
            // silent-ok: stored_session is an Option; 0 is only the log value when none is stored
            reported = after.stored_session.unwrap_or_default(),
            session = %pin,
            reason = "backend reported another session; the id in the thread name wins",
            "thread-name: pin back"
        );
    }
    let reason = if after.invalidated {
        "session invalidated; name follows the new id"
    } else if after.repo.and_then(repo_leaf).is_some() {
        "repo leaf replaces the title"
    } else {
        "label/session/model follow the binding"
    };
    match &synced.rename {
        None => tracing::info!(
            channel = thread.get(),
            backend = after.backend,
            reason = "name already matches",
            "thread-name: unchanged"
        ),
        Some(new) => match out.update_channel_name(thread, new).await {
            Ok(_) => {
                tracing::info!(channel = thread.get(), backend = after.backend, name = %new, reason, "thread-name: renamed")
            }
            Err(error) => {
                tracing::warn!(channel = thread.get(), backend = after.backend, %error, reason, "thread-name: rename failed")
            }
        },
    }
    synced.pin
}

/// A bracket in a box would end it early and break the parse.
fn swap_brackets(text: &str) -> String {
    text.replace('[', "(").replace(']', ")")
}

/// The leading `[...]` boxes (a box may hold `[` but not `]`) and the text after them.
fn boxes(name: &str) -> (Vec<&str>, &str) {
    let mut found = Vec::new();
    let mut rest = name;
    while let Some(open) = rest.strip_prefix('[') {
        let Some(end) = open.find(']') else {
            break;
        };
        found.push(&open[..end]);
        rest = &open[end + 1..];
    }
    (found, rest)
}

fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// The longest prefix of `text` within `units` UTF-16 units.
use common::text::clip_utf16 as utf16_prefix;
