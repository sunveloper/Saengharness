//! Per-repo owner emails (design `docs/designs/owner-emails.md` D1): the author emails the owner
//! marked as theirs. `common::rule_hook::not_solo_reasons` counts them as ONE author. Keyed by the
//! repo path as `pending_repo.txt` holds it, like `carryover_mute`. Emails are stored lowercase
//! and never logged.
use rusqlite::{Connection, params};
use twilight_model::channel::message::component::SelectMenuOption;
use twilight_model::channel::message::embed::Embed;
use twilight_model::id::Id;
use twilight_model::id::marker::ChannelMarker;

use crate::cards::PREFIX;
use crate::goal_ui::repo_slug;
use crate::out::{DeleteButton, Message, Out};
use crate::t;

pub const KIND: &str = "emails";
const BLURPLE: u32 = 0x5865F2;
const GREEN: u32 = 0x2ECC71;
/// Discord's select option label/value cap.
const OPTION_MAX: usize = 100;

/// `saengharness:emails:pick:<repo slug>`.
pub fn custom_id(repo: &str) -> String {
    format!("{PREFIX}{KIND}:pick:{}", repo_slug(repo))
}

/// The author emails of `repo`'s git log (lowercase), most commits first; empty on a git failure
/// (logged).
pub fn authors(repo: &std::path::Path) -> Vec<String> {
    let out = common::process::git(
        repo,
        &["log", "--format=%ae"],
        &common::process::GitOpts::default(),
    );
    let text = match out {
        Ok(c) if c.exit_code == Some(0) => c.stdout,
        Ok(c) => {
            tracing::warn!(op = "owner_emails.authors", exit = ?c.exit_code, next = "no authors", "git log failed");
            return Vec::new();
        }
        Err(error) => {
            tracing::warn!(op = "owner_emails.authors", %error, next = "no authors", "git log not run");
            return Vec::new();
        }
    };
    let mut counts: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for email in text.split_whitespace() {
        *counts.entry(email.to_lowercase()).or_default() += 1;
    }
    let mut list: Vec<(String, usize)> = counts.into_iter().collect();
    list.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    list.into_iter().map(|(email, _)| email).collect()
}

/// The turn-prompt line naming the owner's emails (design D4); `None` for an empty set.
pub fn prompt_line(owner: &[String]) -> Option<String> {
    (!owner.is_empty()).then(|| {
        format!(
            "[Owner emails for this repo: {}. Commits by these count as one contributor.]",
            owner.join(", ")
        )
    })
}

fn embed(color: u32, description: String) -> Embed {
    Embed {
        author: None,
        color: Some(color),
        description: Some(description),
        fields: Vec::new(),
        footer: None,
        image: None,
        kind: "rich".to_owned(),
        provider: None,
        thumbnail: None,
        timestamp: None,
        title: Some("📧 Owner emails".to_owned()),
        url: None,
        video: None,
    }
}

/// The card: one option per author, `stored` ones ticked.
pub fn card(repo: &str, authors: &[String], stored: &[String]) -> Message {
    let options: Vec<SelectMenuOption> = authors
        .iter()
        .map(|a| {
            // ponytail: an email over Discord's 100-char cap is cut and its pick is then dropped;
            // upgrade: index values.
            let shown: String = a.chars().take(OPTION_MAX).collect();
            crate::components::option(shown.clone(), shown, None, None, stored.contains(a))
        })
        .collect();
    Message {
        embeds: vec![embed(
            BLURPLE,
            t!(
                th: "repo นี้มีผู้เขียนหลายอีเมล — ติ๊กอีเมลที่เป็นของคุณ (นับเป็นผู้เขียนคนเดียว) เปลี่ยนได้ด้วย `!emails`",
                en: "This repo has several author emails — tick the ones that are yours (they count as one author). Change later with `!emails`"
            )
            .to_owned(),
        )],
        components: vec![crate::components::row(vec![crate::components::multi_select(
            custom_id(repo),
            t!(th: "อีเมลของฉัน...", en: "My emails...").to_owned(),
            options,
        )])],
        delete_button: DeleteButton::Never,
        ..Message::default()
    }
}

/// The confirmation; reads [`load`] (the resolver) so it shows what is stored.
pub fn confirmation(conn: &Connection, repo: &str) -> Message {
    let stored = load(conn, repo);
    let text = if stored.is_empty() {
        t!(
            th: "บันทึกแล้ว: ไม่มีอีเมลใดเป็นของคุณ".to_owned(),
            en: "Saved: none of these emails are yours".to_owned()
        )
    } else {
        t!(
            th: format!("บันทึกแล้ว: {}", stored.join(", ")),
            en: format!("Saved: {}", stored.join(", "))
        )
    };
    Message {
        embeds: vec![embed(GREEN, text)],
        delete_button: DeleteButton::Never,
        ..Message::default()
    }
}

/// A pick click for the thread's `repo`; `None` = not this repo's card id. Picks are filtered to
/// `authors` (trust boundary), saved; the result is the confirmation (or the not-saved notice).
pub fn click(
    conn: &Connection,
    repo: &str,
    authors: &[String],
    custom_id_in: &str,
    values: &[String],
) -> Option<Message> {
    (custom_id_in == custom_id(repo)).then_some(())?;
    let chosen: Vec<String> = authors
        .iter()
        .filter(|a| values.contains(a))
        .cloned()
        .collect();
    Some(match save(conn, repo, &chosen, authors) {
        Ok(()) => confirmation(conn, repo),
        // silent-ok: `save` logged the error with the repo and cause
        Err(_) => Message {
            embeds: vec![embed(
                BLURPLE,
                t!(th: "❌ บันทึกอีเมลไม่สำเร็จ", en: "❌ Emails were not saved").to_owned(),
            )],
            delete_button: DeleteButton::Never,
            ..Message::default()
        },
    })
}

/// What [`ask`] did.
#[derive(Debug, PartialEq, Eq)]
pub enum Asked {
    Posted,
    NotNeeded,
    TooMany(usize),
    SendFailed,
}

/// Posts the card in `channel` for `repo` when `force` or [`needs_ask`] says so. More than 25
/// authors never gets a card.
pub async fn ask(
    sessions: &std::sync::Arc<crate::session::SessionStore>,
    out: &Out,
    channel: Id<ChannelMarker>,
    repo: &str,
    force: bool,
) -> Asked {
    let (s, r) = (sessions.clone(), repo.to_owned());
    let prepared = tokio::task::spawn_blocking(move || {
        let list = authors(std::path::Path::new(&r));
        if list.len() > common::rule_hook::MAX_OWNER_AUTHORS {
            tracing::info!(op = "owner_emails.too_many", repo = %repo_slug(&r), authors = list.len(), "owner emails: too many authors, no card");
            return Err(list.len());
        }
        let go = s.with_db(|c| (force && list.len() > 1) || needs_ask(c, &r, &list));
        Ok(go.then(|| {
            let stored = s.with_db(|c| load(c, &r));
            (card(&r, &list, &stored), list.len())
        }))
    })
    .await;
    let (message, n) = match prepared {
        Ok(Err(n)) => return Asked::TooMany(n),
        Ok(Ok(Some(p))) => p,
        Ok(Ok(None)) => return Asked::NotNeeded,
        Err(error) => {
            tracing::error!(op = "owner_emails.ask", repo = %repo_slug(repo), %error, "ask task failed");
            return Asked::NotNeeded;
        }
    };
    match out.send(channel, &message).await {
        Ok(_) => {
            tracing::info!(op = "owner_emails.ask", repo = %repo_slug(repo), authors = n, "owner emails card sent");
            Asked::Posted
        }
        Err(error) => {
            tracing::error!(op = "owner_emails.ask", repo = %repo_slug(repo), %error, next = "no card", "owner emails card not sent");
            Asked::SendFailed
        }
    }
}

/// `!emails` reply when the repo has no second author to choose from.
pub fn single_author_text() -> &'static str {
    t!(
        th: "ℹ️ repo นี้มีผู้เขียนไม่เกินหนึ่งคน — ไม่ต้องเลือกอีเมล",
        en: "ℹ️ This repo has at most one author email — nothing to pick"
    )
}

/// `!emails` reply when the repo has more than 25 authors.
pub fn too_many_text(n: usize) -> String {
    t!(
        th: format!("ℹ️ repo นี้มีผู้เขียน {n} คน (เกิน 25) — ไม่แสดงการ์ด และ repo ยังไม่นับเป็น solo"),
        en: format!("ℹ️ This repo has {n} authors (over 25): no card, and the repo stays not solo")
    )
}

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
