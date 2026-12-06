//! O.M7b (ROADMAP M7, docs/orchestrator.md#mode): the one mode resolver
//! `orchestrator::mode(enabled, backend, card, profile_ok)` and the dashboard line it renders.

use bot::orchestrator::{Mode, dashboard_line, mode};

#[test]
fn the_mode_is_orchestrator_on_anvil_only_with_the_switch_on() {
    let on = Mode::Orchestrator;
    let off = Mode::Direct;
    for (enabled, backend, card, profile_ok, want) in [
        (true, "anvil", false, true, on),
        (true, "anvil:glm53flash", false, true, on),
        // The pre-rename key reads as Anvil.
        (true, "harness", false, true, on),
        // D1: claude and agy stay direct.
        (true, "claude", false, true, off),
        (true, "agy", false, true, off),
        (true, "", false, true, off),
        (false, "anvil", false, true, off),
        (false, "anvil:glm53flash", false, true, off),
        (false, "claude", false, true, off),
        // A card thread edits repo_path itself: always direct.
        (true, "anvil", true, true, off),
        (true, "anvil:glm53flash", true, true, off),
        // A profile with `orchestrator = false` is always direct.
        (true, "anvil", false, false, off),
        (true, "anvil:glm53flash", false, false, off),
    ] {
        assert_eq!(
            mode(enabled, backend, card, profile_ok),
            want,
            "{enabled} {backend} {card} {profile_ok}"
        );
    }
    assert_eq!((on.agent(), off.agent()), ("orchestrator", "base3"));
    assert_eq!(off.agent(), bot::harness::AGENT);
    assert_eq!(Mode::default(), off);
}

/// A card thread: the job card label and the harness `--agent` id both come from the one
/// resolver's `Mode`, and a non-card thread in the same setup stays Orchestrator.
#[test]
fn a_card_thread_renders_direct_on_the_label_and_the_agent_id() {
    let card = mode(true, "anvil", true, true);
    assert_eq!(
        (card.label(), card.agent()),
        ("Direct", bot::harness::AGENT)
    );
    let plain = mode(true, "anvil", false, true);
    assert_eq!(
        (plain.label(), plain.agent()),
        ("Orchestrator", "orchestrator")
    );
}

#[test]
fn the_dashboard_line_names_the_mode_of_an_anvil_backend_only() {
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    assert_eq!(
        dashboard_line(true, "anvil", true).as_deref(),
        Some("🎼 New thread mode: **Orchestrator**")
    );
    assert_eq!(
        dashboard_line(false, "anvil:glm53flash", true).as_deref(),
        Some("🎼 New thread mode: **Direct**")
    );
    assert_eq!(dashboard_line(true, "claude", true), None);
    assert_eq!(dashboard_line(true, "agy", true), None);
    let _th = bot::i18n::scoped(bot::i18n::Lang::Th);
    assert_eq!(
        dashboard_line(true, "anvil", true).as_deref(),
        Some("🎼 โหมด thread ใหม่: **Orchestrator**")
    );
}
