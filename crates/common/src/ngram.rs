//! Character n-grams for prompt-to-file ranking (M4.5).
//!
//! Character-based, so Thai (no word spaces) still yields grams. Pure, silent.

use std::collections::HashMap;
use std::sync::LazyLock;

use regex::Regex;

static WHITESPACE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+").expect("static regex"));

/// Count of every `n`-char window of `text`, lowercased with whitespace runs collapsed to one
/// space. Text of at most `n` chars yields itself once; blank text yields nothing.
pub fn grams(text: &str, n: usize) -> HashMap<String, usize> {
    let lowered = text.trim().to_lowercase();
    let collapsed = WHITESPACE.replace_all(&lowered, " ");
    let chars: Vec<char> = collapsed.chars().collect();
    let mut out = HashMap::new();
    if chars.is_empty() {
        return out;
    }
    if chars.len() <= n {
        out.insert(collapsed.into_owned(), 1);
        return out;
    }
    for window in chars.windows(n.max(1)) {
        *out.entry(window.iter().collect()).or_insert(0) += 1;
    }
    out
}
