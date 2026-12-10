use bot::compact_offer::{self, OfferState, Pre, load, mode, offer, save};
use bot::dispatch::TurnKind::{self, GoalLoop, Owner};

fn m(auto: bool, kind: TurnKind, reached: bool, prefix: Option<i64>, armed: bool) -> Pre {
    mode(auto, kind, reached, prefix, 1000, None, armed)
}

#[test]
fn mode_armed_wins_over_everything() {
    assert_eq!(m(false, Owner, false, Some(1), true), Pre::Armed);
    assert_eq!(m(true, GoalLoop, true, Some(5000), true), Pre::Armed);
}

#[test]
fn mode_auto_on_or_unattended_at_threshold_is_auto() {
    assert_eq!(m(true, Owner, true, Some(1000), false), Pre::Auto);
    assert_eq!(m(false, GoalLoop, true, Some(1000), false), Pre::Auto);
    assert_eq!(m(false, TurnKind::Bot, true, Some(1000), false), Pre::Auto);
}

#[test]
fn mode_auto_off_owner_below_ceiling_is_none() {
    assert_eq!(m(false, Owner, true, Some(1999), false), Pre::None);
    assert_eq!(m(true, Owner, false, Some(10), false), Pre::None);
    assert_eq!(m(false, Owner, true, None, false), Pre::None);
}

#[test]
fn mode_hard_ceiling_at_twice_the_threshold() {
    assert_eq!(m(false, Owner, true, Some(2000), false), Pre::HardCeiling);
}

#[test]
fn mode_unknown_threshold_uses_ninety_percent_of_the_window() {
    let f = |p| mode(false, Owner, false, Some(p), 0, Some(1000), false);
    assert_eq!(f(899), Pre::None);
    assert_eq!(f(900), Pre::HardCeiling);
    assert_eq!(
        mode(false, Owner, false, Some(900), 0, None, false),
        Pre::None
    );
}

#[test]
fn offer_needs_auto_off_unarmed_and_reached() {
    assert!(offer(false, true, Some(1000), 1000, false, None));
    assert!(!offer(true, true, Some(1000), 1000, false, None));
    assert!(!offer(false, true, Some(1000), 1000, true, None));
    assert!(!offer(false, false, Some(10), 1000, false, None));
}

#[test]
fn offer_again_only_after_twenty_percent_growth() {
    assert!(!offer(false, true, Some(1199), 1000, false, Some(1000)));
    assert!(offer(false, true, Some(1200), 1000, false, Some(1000)));
    assert!(!offer(false, true, None, 1000, false, Some(1000)));
}

#[test]
fn state_round_trips_and_clears() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(load(dir.path()), OfferState::default());
    let s = OfferState {
        armed: true,
        last_offered: Some(42),
    };
    assert!(save(dir.path(), &s));
    assert_eq!(load(dir.path()), s);
    compact_offer::clear(dir.path());
    assert_eq!(load(dir.path()), OfferState::default());
}

#[test]
fn button_toggle_arms_then_disarms_and_the_card_text_follows() {
    use bot::compact_button::{CUSTOM_ID, card_parts, toggle};
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(toggle(dir.path()), Some(true));
    assert!(load(dir.path()).armed);
    assert_eq!(toggle(dir.path()), Some(false));
    assert!(!load(dir.path()).armed);
    let text = |armed| {
        let (content, rows) = card_parts(armed);
        let twilight_model::channel::message::Component::ActionRow(row) = &rows[0] else {
            panic!("{rows:?}")
        };
        let twilight_model::channel::message::Component::Button(b) = &row.components[0] else {
            panic!("{row:?}")
        };
        assert_eq!(b.custom_id.as_deref(), Some(CUSTOM_ID));
        (content, b.label.clone().unwrap())
    };
    assert_eq!(text(true).0, "🗜️ Will compact before the next prompt");
    assert_eq!(text(true).1, "↩️ Cancel");
    assert_eq!(text(false).1, "🗜️ Compact");
    // A missing dir: the write fails, no new state.
    assert_eq!(toggle(&dir.path().join("nope")), None);
}

#[test]
fn corrupt_state_reads_as_defaults() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join(compact_offer::OFFER_FILE), "{nope").unwrap();
    assert_eq!(load(dir.path()), OfferState::default());
}
