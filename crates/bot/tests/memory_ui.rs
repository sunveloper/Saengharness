//! `!memory`, the pending-write card and the per-turn memory hooks.

use bot::memory_ui::{CardClick, MemoryUi, Reply, usage};
use memory::curated::{CuratedSettings, MARKER, NUDGE};
use twilight_model::channel::message::Component;

const REPO: Option<&str> = Some("git:example.com/owner/repo");

fn ui_with(settings: CuratedSettings) -> (tempfile::TempDir, MemoryUi) {
    let dir = tempfile::tempdir().unwrap();
    let ui = MemoryUi::open(&dir.path().join("saengharness.db"), settings).unwrap();
    (dir, ui)
}

fn ui() -> (tempfile::TempDir, MemoryUi) {
    ui_with(CuratedSettings::default())
}

fn text(reply: Reply) -> String {
    match reply {
        Reply::Text(text) => text,
        Reply::Card(_) => panic!("expected text, got the card"),
    }
}

fn marker(json: &str) -> String {
    format!("ok\n{MARKER} {json}")
}

/// Stages one write while approval is on; returns its pending id.
fn stage(ui: &MemoryUi, content: &str) -> String {
    ui.command(REPO, "approval on");
    let reply = ui.after_turn(
        &marker(&format!(
            r#"{{"target": "memory", "action": "add", "content": "{content}"}}"#
        )),
        1,
        REPO,
        false,
    );
    ui.command(REPO, "approval off");
    let notice = reply.lines().last().unwrap();
    notice
        .rsplit(' ')
        .next()
        .unwrap()
        .trim_end_matches(')')
        .to_string()
}

fn button_ids(components: &[Component]) -> Vec<String> {
    components
        .iter()
        .flat_map(|row| match row {
            Component::ActionRow(row) => row.components.clone(),
            other => vec![other.clone()],
        })
        .filter_map(|c| match c {
            Component::Button(b) => b.custom_id,
            _ => None,
        })
        .collect()
}

// ── turn hooks ─────────────────────────────────────────────────────────────

#[test]
fn nudge_fires_on_every_nth_owner_turn() {
    let (_dir, ui) = ui_with(CuratedSettings {
        nudge_interval: 3,
        ..CuratedSettings::default()
    });
    let got: Vec<(String, bool)> = (0..4)
        .map(|_| ui.before_turn("p", 50, true, "claude"))
        .collect();
    assert_eq!(
        got.iter().map(|(_, n)| *n).collect::<Vec<_>>(),
        [false, false, true, false]
    );
    assert_eq!(got[2].0, format!("p\n\n{NUDGE}"));
    assert_eq!(got[3].0, "p");
}

#[test]
fn nudge_off_at_zero() {
    let (_dir, ui) = ui_with(CuratedSettings {
        nudge_interval: 0,
        ..CuratedSettings::default()
    });
    assert_eq!(
        ui.before_turn("p", 51, true, "claude"),
        ("p".to_string(), false)
    );
}

#[test]
fn nudge_skips_card_turns_and_harness_backends() {
    let (_dir, ui) = ui_with(CuratedSettings {
        nudge_interval: 1,
        ..CuratedSettings::default()
    });
    assert!(!ui.before_turn("p", 54, false, "claude").1);
    assert!(!ui.before_turn("p", 54, true, "anvil").1);
    assert!(ui.before_turn("p", 54, true, "agy").1);
}

#[test]
fn memory_write_resets_the_nudge_count() {
    let (_dir, ui) = ui_with(CuratedSettings {
        nudge_interval: 2,
        ..CuratedSettings::default()
    });
    ui.before_turn("p", 52, true, "claude");
    ui.after_turn(
        &marker(r#"{"target": "user", "action": "add", "content": "fact"}"#),
        52,
        None,
        false,
    );
    assert_eq!(
        ui.before_turn("p", 52, true, "claude"),
        ("p".to_string(), false)
    );
    assert!(ui.before_turn("p", 52, true, "claude").1);
}

#[test]
fn markers_are_stripped_and_notices_appended() {
    let (_dir, ui) = ui();
    let reply = ui.after_turn(
        &marker(r#"{"target": "user", "action": "add", "content": "prefers Thai"}"#),
        55,
        None,
        false,
    );
    assert!(
        reply.starts_with("ok\n\n💾 Memory updated (user: "),
        "{reply}"
    );
    assert!(!reply.contains(MARKER));
    assert!(text(ui.command(None, "")).contains("1. prefers Thai"));
}

#[test]
fn error_results_keep_their_marker_lines() {
    let (_dir, ui) = ui();
    let failed = format!("❌ backend crashed\n{MARKER} {{\"action\": \"add\"}}");
    assert_eq!(ui.after_turn(&failed, 56, None, false), failed);
}

#[test]
fn a_failed_marker_write_comes_back_once_on_the_next_prompt() {
    let (_dir, ui) = ui();
    let reply = ui.after_turn(&format!("ok\n{MARKER} not json"), 57, None, false);
    assert_eq!(reply, "ok");
    let (prompt, _) = ui.before_turn("next", 57, false, "claude");
    assert!(
        prompt.ends_with("\n\nnext") && prompt.len() > "next".len() + 2,
        "{prompt}"
    );
    assert_eq!(ui.before_turn("next", 57, false, "claude").0, "next");
}

// ── !memory ────────────────────────────────────────────────────────────────

#[test]
fn memory_list_numbers_both_stores() {
    let (_dir, ui) = ui();
    ui.after_turn(
        &marker(r#"{"target": "user", "action": "add", "content": "prefers Thai"}"#),
        1,
        REPO,
        false,
    );
    let listed = text(ui.command(REPO, ""));
    assert!(listed.starts_with("**USER.md** ("), "{listed}");
    assert!(listed.contains("1. prefers Thai"));
    assert!(
        listed.contains("**MEMORY.md** (0% — 0/2,200 chars)\n(ว่าง)"),
        "{listed}"
    );
    assert_eq!(text(ui.command(REPO, "list")), listed);
}

#[test]
fn memory_list_says_off_and_unbound() {
    let (_dir, ui) = ui_with(CuratedSettings {
        user_enabled: false,
        ..CuratedSettings::default()
    });
    assert_eq!(
        text(ui.command(None, "")),
        "**USER.md** — ปิดอยู่\n\n**MEMORY.md** — เธรดนี้ยังไม่ได้ผูก repo"
    );
}

#[test]
fn memory_approve_all_and_reject() {
    let (_dir, ui) = ui();
    let first = stage(&ui, "alpha");
    let second = stage(&ui, "beta");
    assert_eq!(
        text(ui.command(REPO, &format!("reject {second}"))),
        format!("✅ `{second}`")
    );
    assert_eq!(
        text(ui.command(REPO, "approve all")),
        format!("✅ `{first}`")
    );
    assert!(text(ui.command(REPO, "")).contains("1. alpha"));
    assert_eq!(text(ui.command(REPO, "approve all")), "ไม่มี memory รออนุมัติ");
    assert_eq!(
        text(ui.command(REPO, "reject nope")),
        "❌ `nope`: No pending memory write 'nope'."
    );
}

#[test]
fn memory_approval_switch_stages_marker_writes() {
    let (_dir, ui) = ui();
    assert!(text(ui.command(REPO, "approval on")).starts_with("🔒"));
    let reply = ui.after_turn(
        &marker(r#"{"target": "user", "action": "add", "content": "fact"}"#),
        53,
        REPO,
        false,
    );
    assert!(reply.contains("staged for approval"), "{reply}");
    assert!(text(ui.command(REPO, "")).contains("**USER.md** (0%"));
    assert!(text(ui.command(REPO, "approval off")).starts_with("🔓"));
    assert!(!ui.approval());
    assert!(matches!(ui.command(REPO, "pending"), Reply::Card(_)));
    assert_eq!(text(ui.command(REPO, "bogus")), usage());
    assert_eq!(text(ui.command(REPO, "approve")), usage());
}

// ── the pending card ───────────────────────────────────────────────────────

#[test]
fn pending_card_lists_records_with_ok_and_no_buttons() {
    let (_dir, ui) = ui();
    let empty = ui.card();
    let embed = &empty.embeds[0];
    assert_eq!(embed.title.as_deref(), Some("💾 Memory รออนุมัติ (0)"));
    assert_eq!(embed.description.as_deref(), Some("ไม่มี memory รออนุมัติ"));
    assert!(button_ids(&empty.components).is_empty());

    let id = stage(&ui, "alpha");
    let card = ui.card();
    let embed = &card.embeds[0];
    assert_eq!(embed.title.as_deref(), Some("💾 Memory รออนุมัติ (1)"));
    assert!(
        embed
            .description
            .as_deref()
            .unwrap()
            .starts_with(&format!("`{id}` "))
    );
    assert_eq!(
        embed.footer.as_ref().map(|f| f.text.as_str()),
        Some("✅ เขียนจริง · ❌ ทิ้ง")
    );
    assert_eq!(
        button_ids(&card.components),
        [
            format!("saengharness:memory:ok:{id}"),
            format!("saengharness:memory:no:{id}")
        ]
    );
}

#[test]
fn pending_card_caps_at_twelve_records() {
    let (_dir, ui) = ui();
    for i in 0..13 {
        stage(&ui, &format!("fact {i}"));
    }
    let card = ui.card();
    assert_eq!(button_ids(&card.components).len(), 24);
    assert!(card.components.len() <= 5);
    let description = card.embeds[0].description.clone().unwrap();
    assert!(
        description.ends_with("…อีก 1 รายการ — `!memory approve all` / `reject all`"),
        "{description}"
    );
}

#[test]
fn card_clicks_approve_or_reject_and_repaint() {
    let (_dir, ui) = ui();
    let keep = stage(&ui, "alpha");
    let drop = stage(&ui, "beta");
    let CardClick { error, card } = ui.click(&format!("saengharness:memory:no:{drop}")).unwrap();
    assert_eq!(error, None);
    assert_eq!(
        card.embeds[0].title.as_deref(),
        Some("💾 Memory รออนุมัติ (1)")
    );
    let CardClick { error, card } = ui.click(&format!("saengharness:memory:ok:{keep}")).unwrap();
    assert_eq!(error, None);
    assert!(button_ids(&card.components).is_empty());
    assert!(text(ui.command(REPO, "")).contains("1. alpha"));
    let gone = ui.click(&format!("saengharness:memory:ok:{keep}")).unwrap();
    assert_eq!(
        gone.error.as_deref(),
        Some(format!("❌ `{keep}`: No pending memory write '{keep}'.").as_str())
    );
    assert!(ui.click("saengharness:memory:maybe:x").is_none());
}
