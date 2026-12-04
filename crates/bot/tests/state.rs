//! In-memory bot state: the dispatched-message dedupe .

use bot::state::Seen;
use twilight_model::id::Id;

#[test]
fn a_message_is_dispatched_once() {
    let seen = Seen::default();
    assert!(seen.first(Id::new(1)));
    assert!(!seen.first(Id::new(1)));
    assert!(seen.first(Id::new(2)));
}

/// The set is cleared whole once it holds more than 2000 ids, keeping only the newest.
#[test]
fn past_2000_ids_the_set_starts_over() {
    let seen = Seen::default();
    for id in 1..=2000 {
        assert!(seen.first(Id::new(id)), "{id}");
    }
    assert!(!seen.first(Id::new(1)));
    assert!(seen.first(Id::new(2001)));
    assert!(seen.first(Id::new(1)));
    assert!(!seen.first(Id::new(2001)));
}
