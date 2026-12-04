//! Process-wide "busy" holds for background work the idle self-restart must not cut
//! (`bot::idle_restart`): codegraph indexing, memory consolidate, warmup. Hold a [`Hold`] for
//! the work's span; [`active`] names what runs now.

use std::collections::BTreeMap;
use std::sync::{Mutex, PoisonError};

static ACTIVE: Mutex<BTreeMap<&'static str, usize>> = Mutex::new(BTreeMap::new());

/// Counts `name` busy until dropped; nests (two holds of one name = busy until both drop).
#[must_use = "the work is busy only while the hold lives"]
pub struct Hold(&'static str);

pub fn hold(name: &'static str) -> Hold {
    *ACTIVE
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .entry(name)
        .or_default() += 1;
    Hold(name)
}

impl Drop for Hold {
    fn drop(&mut self) {
        let mut active = ACTIVE.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(count) = active.get_mut(self.0) {
            *count -= 1;
            if *count == 0 {
                active.remove(self.0);
            }
        }
    }
}

/// The names held now, sorted.
pub fn active() -> Vec<&'static str> {
    ACTIVE
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .keys()
        .copied()
        .collect()
}
