//! Retired backends and commands with their replies.

use crate::backend_taxonomy::keys_line;
use crate::t;

/// Every retired `!<key>`. `grok` is live again since 2026-12-05 (the Grok CLI over ACP), `codex`
/// too (the Codex CLI over `codex app-server`).
pub const KEYS: [&str; 4] = ["copilot", "cursor", "opencode", "openai"];

/// `!research` is dropped (gate sec4 A); skill drafts come from `!learn`.
pub fn research() -> &'static str {
    t!(
        th: "❌ `!research` ถูกถอดออกจาก Saengharness แล้ว — ใช้ `!learn <topic>` แทน",
        en: "❌ `!research` was removed from Saengharness — use `!learn <topic>` instead"
    )
}

/// `!usage` is dropped (owner, 2026-10-26): token counts come from `!tokens`.
pub fn usage() -> &'static str {
    t!(
        th: "❌ `!usage` ถูกถอดออกแล้ว — ใช้ `!tokens [flags]` (`!tokens here` = thread นี้) ดู token/cost, `!balance` ดูยอด DeepSeek, ปุ่ม usage บน dashboard ดู limit ของ claude",
        en: "❌ `!usage` was removed — use `!tokens [flags]` (`!tokens here` = this thread) for token/cost, `!balance` for the DeepSeek balance, the usage button on the dashboard for claude limits"
    )
}

/// The reply to a retired `!<key>`; `None` for a live or unknown key.
pub fn reply(key: &str) -> Option<String> {
    KEYS.contains(&key).then(|| {
        t!(
            th: format!(
                "❌ `!{key}` — backend `{key}` ถูกถอดออกจาก Saengharness แล้ว — {}",
                left()
            ),
            en: format!(
                "❌ `!{key}` — backend `{key}` was removed from Saengharness — {}",
                left()
            )
        )
    })
}

/// What is left and how to pick .
fn left() -> String {
    t!(
        th: format!("เหลือ {}; พิมพ์ `!backend <ชื่อ>` เลือกใหม่", keys_line()),
        en: format!("left: {}; type `!backend <name>` to pick again", keys_line())
    )
}
