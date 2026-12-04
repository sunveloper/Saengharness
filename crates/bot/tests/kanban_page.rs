//! Static checks on the embedded board page; doc `docs/kanban.md`.

use bot::kanban::STATUSES;
use bot::kanban_api::PAGE;

#[test]
fn page_uses_itim_font() {
    assert!(PAGE.contains("family=Itim"));
    let body = PAGE.find("body{").expect("body rule");
    let rule = &PAGE[body..body + PAGE[body..].find('}').unwrap()];
    assert!(rule.contains("'Itim'"), "{rule}");
}

#[test]
fn page_labels_minutes_and_required_fields() {
    assert!(PAGE.contains("(minutes)"));
    assert!(!PAGE.contains("Timeout (min)"));
    assert!(PAGE.contains("class=\"req\""));
    assert!(PAGE.contains("* required"));
    assert!(PAGE.contains("function showRow"));
    assert!(PAGE.contains("data-row"));
}

#[test]
fn page_has_folder_picker() {
    for needle in [
        "id=\"fsDlg\"",
        "/api/kanban/fs",
        "name=\"repo_path\"",
        "openFsPicker()",
    ] {
        assert!(PAGE.contains(needle), "{needle}");
    }
}

#[test]
fn page_locks_running_cards_and_shows_commit_status() {
    for needle in [
        ".card.locked",
        "=== 'In Progress'",
        "el.draggable === false",
        "c.commit_status",
        "cs-Uncommitted{color:var(--red)",
    ] {
        assert!(PAGE.contains(needle), "{needle}");
    }
}

#[test]
fn page_asks_secret_only_on_demand() {
    assert!(!PAGE.contains("promptSecret();\n"));
    assert!(PAGE.contains("$('#secret').hidden = false"));
}

#[test]
fn page_has_status_tips_and_tooltips() {
    let tips = PAGE.find("STATUS_TIPS").expect("STATUS_TIPS");
    let block = &PAGE[tips..tips + PAGE[tips..].find("};").unwrap()];
    for status in STATUSES {
        assert!(block.contains(status), "{status}");
    }
    for needle in ["ว่างไว้ = ใช้ชื่อโฟลเดอร์", "data-tip", "hastip"]
    {
        assert!(PAGE.contains(needle), "{needle}");
    }
}

/// Layout per docs/kanban.md#page: board sidebar, card detail side panel, theme toggle, keys.
#[test]
fn page_has_sidebar_panel_theme_and_keys() {
    for needle in [
        "id=\"side\"",
        "data-board=",
        "id=\"panel\"",
        "id=\"pStatus\"",
        "[data-theme=dark]",
        "saengharness_kanban_theme",
        "prefers-color-scheme",
        "e.key === 'n'",
        "e.key === '/'",
        "e.key === 'Escape'",
        "requestSubmit()",
        "data-add=",
        "function ago",
    ] {
        assert!(PAGE.contains(needle), "{needle}");
    }
    assert!(
        !PAGE.contains("id=\"cardDlg\""),
        "card editor moved to #panel"
    );
}

#[test]
fn page_calls_only_known_api_segments() {
    let mut rest = PAGE;
    while let Some(at) = rest.find("/api/kanban/") {
        rest = &rest[at + "/api/kanban/".len()..];
        let segment: String = rest
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect();
        assert!(
            ["meta", "boards", "cards", "prompts", "fs", ""].contains(&segment.as_str()),
            "{segment}"
        );
    }
}
