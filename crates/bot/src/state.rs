//! In-memory bot state.

use std::collections::HashSet;
use std::sync::{Mutex, PoisonError};

use twilight_model::id::{Id, marker::MessageMarker};

/// The most ids [`Seen`] holds before it starts over.
const SEEN_CAP: usize = 2000;

/// Message ids already dispatched, so a replayed message starts no second job
/// .
#[derive(Debug, Default)]
pub struct Seen(Mutex<HashSet<Id<MessageMarker>>>);

impl Seen {
    /// `true` the first time `id` is seen.
    pub fn first(&self, id: Id<MessageMarker>) -> bool {
        let mut ids = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if !ids.insert(id) {
            return false;
        }
        // ponytail: every id past the cap is forgotten, so an old replay passes again; a
        // ring of the newest ids would not.
        if ids.len() > SEEN_CAP {
            tracing::info!(
                count = SEEN_CAP,
                reason = "cap reached",
                "dispatch: seen ids reset"
            );
            ids.clear();
            ids.insert(id);
        }
        true
    }
}
