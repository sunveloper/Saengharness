//! Display language of the bot's own Discord text ([i18n](../../../docs/i18n.md)). Prompts never
//! go through here. Pick order: the dashboard 🌐 toggle (DB `ui_lang`), else config `UI_LANG`.
//! A switch only changes text rendered after it; posted messages stay as they are.

use std::cell::Cell;
use std::sync::atomic::{AtomicU8, Ordering};

use rusqlite::{Connection, OptionalExtension};

/// The toggle's pick; no row = follow config `UI_LANG`.
pub const SCHEMA: &str =
    "CREATE TABLE ui_lang (id INTEGER PRIMARY KEY CHECK (id = 1), lang TEXT NOT NULL);";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lang {
    Th,
    En,
}

impl Lang {
    pub fn parse(code: &str) -> Option<Lang> {
        match code.trim().to_ascii_lowercase().as_str() {
            "th" => Some(Lang::Th),
            "en" => Some(Lang::En),
            _ => None,
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            Lang::Th => "th",
            Lang::En => "en",
        }
    }

    pub fn other(self) -> Lang {
        match self {
            Lang::Th => Lang::En,
            Lang::En => Lang::Th,
        }
    }
}

/// Process-wide pick: 0 = th, 1 = en. Th until [`load`] runs, so unit tests see Thai.
static CURRENT: AtomicU8 = AtomicU8::new(0);

thread_local! {
    /// A test's private pick ([`scoped`]); parallel tests never share the global.
    static OVERRIDE: Cell<Option<Lang>> = const { Cell::new(None) };
}

/// The language text rendered now uses.
pub fn lang() -> Lang {
    OVERRIDE.with(Cell::get).unwrap_or_else(|| {
        if CURRENT.load(Ordering::Relaxed) == 1 {
            Lang::En
        } else {
            Lang::Th
        }
    })
}

/// Sets the pick: the thread's [`scoped`] override when one is active, else the global.
pub fn set(lang: Lang) {
    if OVERRIDE.with(Cell::get).is_some() {
        OVERRIDE.with(|o| o.set(Some(lang)));
    } else {
        CURRENT.store(u8::from(lang == Lang::En), Ordering::Relaxed);
    }
}

/// Restores the previous override on drop.
pub struct Scoped(Option<Lang>);

impl Drop for Scoped {
    fn drop(&mut self) {
        OVERRIDE.with(|o| o.set(self.0));
    }
}

/// Pins this thread to `lang` until the guard drops (tests).
pub fn scoped(lang: Lang) -> Scoped {
    Scoped(OVERRIDE.with(|o| o.replace(Some(lang))))
}

/// The stored toggle wins; else config; an unknown config value = en.
pub fn resolve(stored: Option<&str>, config: &str) -> Lang {
    if let Some(lang) = stored.and_then(Lang::parse) {
        return lang;
    }
    Lang::parse(config).unwrap_or_else(|| {
        tracing::warn!(value = config, "i18n: unknown UI_LANG; en");
        Lang::En
    })
}

fn stored(conn: &Connection) -> rusqlite::Result<Option<String>> {
    conn.query_row("SELECT lang FROM ui_lang WHERE id = 1", [], |r| r.get(0))
        .optional()
}

/// Boot: resolves and sets the pick.
pub fn load(conn: &Connection, config: &str) -> rusqlite::Result<Lang> {
    let lang = resolve(stored(conn)?.as_deref(), config);
    set(lang);
    Ok(lang)
}

/// Dashboard 🌐: flips the pick, stores it, returns the new one.
pub fn toggle(conn: &mut Connection) -> rusqlite::Result<Lang> {
    let next = lang().other();
    common::store::write(conn, |tx| {
        tx.execute(
            "INSERT INTO ui_lang (id, lang) VALUES (1, ?1)
             ON CONFLICT(id) DO UPDATE SET lang = excluded.lang",
            [next.code()],
        )
    })?;
    set(next);
    Ok(next)
}

/// `t!(th: "…", en: "…")`: the arm for the current [`lang`]. Both arms must have one type.
#[macro_export]
macro_rules! t {
    (th: $th:expr, en: $en:expr $(,)?) => {
        match $crate::i18n::lang() {
            $crate::i18n::Lang::Th => $th,
            $crate::i18n::Lang::En => $en,
        }
    };
}
