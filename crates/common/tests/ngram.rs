//! Character n-grams for the codegraph prompt-to-file ranker.

use std::collections::HashSet;

use common::ngram::grams;

fn keys(text: &str, n: usize) -> HashSet<String> {
    grams(text, n).into_keys().collect()
}

#[test]
fn grams_are_character_based() {
    assert_eq!(keys("abcd", 3), HashSet::from(["abc".into(), "bcd".into()]));
}

#[test]
fn grams_normalize_case_and_whitespace() {
    assert_eq!(grams("AB  cd", 3), grams("ab cd", 3));
}

#[test]
fn text_shorter_than_n_still_yields_one_gram() {
    assert_eq!(keys("ab", 3), HashSet::from(["ab".into()]));
}

#[test]
fn empty_text_yields_nothing() {
    assert!(grams("", 3).is_empty());
    assert!(grams("   ", 3).is_empty());
}

#[test]
fn thai_without_spaces_produces_grams() {
    assert!(grams("แก้บั๊กตัวแปลง", 3).len() > 5);
}

#[test]
fn counts_repeats_and_counts_chars_not_bytes() {
    let out = grams("aaaa", 3);
    assert_eq!(out.get("aaa"), Some(&2));
    // 3 Thai chars = 9 bytes: one gram, not seven.
    assert_eq!(grams("กขค", 3).len(), 1);
}
