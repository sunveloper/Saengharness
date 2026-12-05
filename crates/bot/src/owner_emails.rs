//! Per-repo owner emails (design `docs/designs/owner-emails.md` D1): the author emails the owner
//! marked as theirs. `common::rule_hook::not_solo_reasons` counts them as ONE author. Keyed by the
//! repo path as `pending_repo.txt` holds it, like `carryover_mute`. Emails are stored lowercase
//! and never logged.
use rusqlite::{Connection, params};

/// `owner_emails`: the marked emails; `owner_emails_asked`: when the owner last answered and the
/// JSON list of author emails that card showed (`seen`). A step of [`crate::MIGRATIONS`].
pub const SCHEMA: &str = "CREATE TABLE owner_emails (
    repo TEXT NOT NULL,
    email TEXT NOT NULL,
    PRIMARY KEY (repo, email)
);
CREATE TABLE owner_emails_asked (
    repo TEXT PRIMARY KEY,
    asked_at REAL,
    seen TEXT
);";

/// The emails marked for `repo` (sorted); a read failure is logged and answers empty (fail
/// closed: the one-author rule applies).
pub fn load(conn: &Connection, repo: &str) -> Vec<String> {
    let read = || -> rusqlite::Result<Vec<String>> {
        let mut stmt =
            conn.prepare("SELECT email FROM owner_emails WHERE repo = ?1 ORDER BY email")?;
        stmt.query_map([repo], |r| r.get(0))?.collect()
    };
    read().unwrap_or_else(|error| {
        tracing::error!(op = "owner_emails.load", repo, %error, next = "empty set", "owner emails not read");
        Vec::new()
    })
}

/// Replaces `repo`'s marked emails with `chosen` and records `seen` (the authors the card
/// listed) as asked now; one transaction.
pub fn save(
    conn: &Connection,
    repo: &str,
    chosen: &[String],
    seen: &[String],
) -> rusqlite::Result<()> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64());
    let seen_json =
        serde_json::to_string(&seen.iter().map(|e| e.to_lowercase()).collect::<Vec<_>>())
            .unwrap_or_else(|_| "[]".into()); // silent-ok: a Vec<String> always serializes
    let result = (|| {
        let tx = conn.unchecked_transaction()?;
        tx.execute("DELETE FROM owner_emails WHERE repo = ?1", [repo])?;
        for email in chosen {
            tx.execute(
                "INSERT OR IGNORE INTO owner_emails (repo, email) VALUES (?1, ?2)",
                params![repo, email.to_lowercase()],
            )?;
        }
        tx.execute(
            "INSERT INTO owner_emails_asked (repo, asked_at, seen) VALUES (?1, ?2, ?3)
             ON CONFLICT(repo) DO UPDATE SET asked_at = excluded.asked_at, seen = excluded.seen",
            params![repo, now, seen_json],
        )?;
        tx.commit()
    })();
    match &result {
        Ok(()) => tracing::info!(
            op = "owner_emails.save",
            repo,
            chosen = chosen.len(),
            "owner emails saved"
        ),
        Err(error) => {
            tracing::error!(op = "owner_emails.save", repo, %error, next = "not saved", "owner emails not saved")
        }
    }
    result
}

/// Whether the owner should be asked: more than one author, at most
/// [`common::rule_hook::MAX_OWNER_AUTHORS`] of them (Discord select cap; more = never asked and
/// not solo), and no answer yet or an author the last card did not list.
pub fn needs_ask(conn: &Connection, repo: &str, authors: &[String]) -> bool {
    if authors.len() <= 1 {
        return false;
    }
    if authors.len() > common::rule_hook::MAX_OWNER_AUTHORS {
        tracing::info!(
            op = "owner_emails.too_many",
            repo,
            authors = authors.len(),
            "owner emails: too many authors, no card"
        );
        return false;
    }
    let seen: Option<Option<String>> = conn
        .query_row("SELECT seen FROM owner_emails_asked WHERE repo = ?1", [repo], |r| r.get(0))
        .map(Some)
        .or_else(|e| match e {
            rusqlite::Error::QueryReturnedNoRows => Ok(None),
            e => Err(e),
        })
        .unwrap_or_else(|error| {
            tracing::error!(op = "owner_emails.needs_ask", repo, %error, next = "treated as answered", "owner emails asked-row not read");
            Some(Some("[]".into()))
        });
    let Some(seen) = seen else { return true };
    let seen: Vec<String> = seen
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default(); // silent-ok: unparsable seen = nothing seen, ask again
    authors.iter().any(|a| !seen.contains(&a.to_lowercase()))
}
