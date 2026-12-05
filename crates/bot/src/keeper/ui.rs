//! `!kept` card (docs/keeper.md): the thread's kept processes, one stop button per running one,
//! plus the summary-card `kept: <n>` line and the thread-close stop. Reads only the global
//! service ([`super::api::service`]); the thread id is the channel id.

use std::time::Duration;

use twilight_model::channel::message::component::ButtonStyle;
use twilight_model::channel::message::embed::Embed;

use super::{KeptInfo, KeptState};
use crate::cards::PREFIX;
use crate::components::{button, row};
use crate::out::{DeleteButton, Message};
use crate::t;

/// Router kind: `saengharness:kept:stop:<name>`.
pub const KIND: &str = "kept";
const BLURPLE: u32 = 0x5865F2;
/// Discord: 5 rows of 5 buttons.
const MAX_BUTTONS: usize = 25;

/// Stop button id for `name`.
pub fn stop_id(name: &str) -> String {
    format!("{PREFIX}{KIND}:stop:{name}")
}

/// The process name of a stop click id, `None` for any other id.
pub fn stop_name(custom_id: &str) -> Option<&str> {
    custom_id
        .strip_prefix(PREFIX)?
        .strip_prefix(KIND)?
        .strip_prefix(":stop:")
}

fn uptime(started: std::time::SystemTime) -> String {
    let s = started.elapsed().map_or(0, |d: Duration| d.as_secs());
    match s {
        0..60 => format!("{s}s"),
        60..3600 => format!("{}m", s / 60),
        _ => format!("{}h{}m", s / 3600, s % 3600 / 60),
    }
}

fn line(i: &KeptInfo) -> String {
    let state = match i.state {
        KeptState::Running => "running".to_owned(),
        KeptState::Exited(Some(code)) => format!("exited code={code}"),
        KeptState::Exited(None) => "exited".to_owned(),
    };
    format!(
        "`{}` pid {} · {state} · {}",
        i.name,
        i.pid,
        uptime(i.started)
    )
}

/// The card for `rows`: empty = one line saying none; a stop button per running process.
pub fn card(rows: &[KeptInfo]) -> Message {
    let text = if rows.is_empty() {
        t!(
            th: "ℹ️ thread นี้ไม่มี process ที่ค้างไว้",
            en: "ℹ️ This thread keeps no processes"
        )
        .to_owned()
    } else {
        rows.iter().map(line).collect::<Vec<_>>().join("\n")
    };
    let buttons: Vec<_> = rows
        .iter()
        .filter(|i| i.state == KeptState::Running)
        .take(MAX_BUTTONS)
        .map(|i| {
            button(
                stop_id(&i.name),
                &format!("{} {}", t!(th: "หยุด", en: "Stop"), i.name),
                Some("⏹️"),
                ButtonStyle::Danger,
                false,
            )
        })
        .collect();
    let components = buttons.chunks(5).map(|c| row(c.to_vec())).collect();
    Message {
        embeds: vec![Embed {
            author: None,
            color: Some(BLURPLE),
            description: Some(text),
            fields: Vec::new(),
            footer: None,
            image: None,
            kind: "rich".to_owned(),
            provider: None,
            thumbnail: None,
            timestamp: None,
            title: Some("🧷 Kept processes".to_owned()),
            url: None,
            video: None,
        }],
        components,
        delete_button: DeleteButton::Never,
        ..Message::default()
    }
}

/// `!kept` reply for `thread`; `None` when the keeper is off.
pub fn list_card(thread: u64) -> Option<Message> {
    let svc = super::api::service()?;
    Some(card(&svc.keeper.list(thread)))
}

/// A stop click in `thread`: `Some(Ok(card))` = stopped, the refreshed card;
/// `Some(Err(text))` = not found (another thread's name or already gone); `None` = not a stop id
/// or the keeper is off.
pub fn click(thread: u64, custom_id: &str) -> Option<Result<Message, &'static str>> {
    let name = stop_name(custom_id)?;
    let svc = super::api::service()?;
    Some(match svc.keeper.stop(thread, name, "kept_button") {
        Ok(_) => Ok(card(&svc.keeper.list(thread))),
        // silent-ok: `Keeper::stop` logged the refusal with thread and name
        Err(_) => Err(t!(
            th: "❌ ไม่พบ process นี้ (หยุดไปแล้ว?)",
            en: "❌ No such kept process (already stopped?)"
        )),
    })
}

/// Running processes of `thread` for the summary card; `None` when 0 or the keeper is off.
pub fn running_count(thread: u64) -> Option<usize> {
    let svc = super::api::service()?;
    let n = svc
        .keeper
        .list(thread)
        .iter()
        .filter(|i| i.state == KeptState::Running)
        .count();
    (n > 0).then_some(n)
}

/// The summary-card line for `n` running kept processes.
pub fn summary_line(n: usize) -> String {
    format!("{}: {n}", t!(th: "ค้างไว้", en: "kept"))
}

/// Append the `kept: <n>` line to a summary card when `thread` has running kept processes.
pub fn add_summary_line(card: &mut Embed, thread: u64) {
    if let Some(n) = running_count(thread) {
        let d = card.description.get_or_insert_with(String::new);
        d.push_str(&format!("\n{}", summary_line(n)));
    }
}

/// Thread archived, locked or deleted: stop its kept processes; returns the count.
pub fn stop_on_close(thread: u64, reason: &str) -> usize {
    let Some(svc) = super::api::service() else {
        return 0;
    };
    let n = svc.keeper.stop_thread(thread, "thread_closed");
    if n > 0 {
        tracing::info!(
            op = "keep.thread_closed",
            thread,
            reason,
            stopped = n,
            "keeper: thread closed"
        );
    }
    n
}
