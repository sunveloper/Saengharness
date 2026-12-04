//! `dispatch::difflib::ratio` equals CPython 3.12 `difflib.SequenceMatcher(None, a, b).ratio()`
//! (every expected value printed by CPython 3.12.10), and
//! `char_overlap_ratio` is the shared-character ratio.

use bot::dispatch::char_overlap_ratio;
use bot::dispatch::difflib::ratio;

#[test]
fn ratios_equal_cpython() {
    let cases = [
        ("cladue", "claude", 0.8333333333333334),
        ("pleh", "help", 0.25),
        ("alceud", "claude", 0.5),
        ("eva", "eval", 0.8571428571428571),
        ("evaluate", "eval", 0.6666666666666666),
        ("harnes", "harness", 0.9230769230769231),
        ("gemni", "gemini", 0.9090909090909091),
        ("clera", "clear", 0.8),
        ("modle", "model", 0.8),
        ("balnce", "balance", 0.9230769230769231),
        ("cl", "clear", 0.5714285714285714),
        ("xyz", "help", 0.0),
        ("abxcd", "abcd", 0.8888888888888888),
        ("private", "primate", 0.8571428571428571),
        ("kitten", "sitting", 0.6153846153846154),
        ("qabxcd", "abycdf", 0.6666666666666666),
        ("lead", "clear", 0.6666666666666666),
        ("ls", "lead", 0.3333333333333333),
        ("leda", "lead", 0.75),
        ("evalu", "eval", 0.8888888888888888),
    ];
    for (a, b, cpython) in cases {
        assert_eq!(ratio(a, b), cpython, "{a} vs {b}");
    }
}

/// The longest match is found in `b` for each char of `a`, so swapping them can change the score.
#[test]
fn the_order_of_a_and_b_matters() {
    assert_eq!(ratio("tide", "diet"), 0.25);
    assert_eq!(ratio("diet", "tide"), 0.5);
}

#[test]
fn empty_sequences() {
    assert_eq!(ratio("", ""), 1.0);
    assert_eq!(ratio("", "a"), 0.0);
    assert_eq!(ratio("a", ""), 0.0);
}

#[test]
fn chars_not_bytes() {
    assert_eq!(ratio("สวัสดี", "สวีดี"), 0.7272727272727273);
}

/// A `b` of 200+ chars does not index a char seen more than `len / 100 + 1` times.
#[test]
fn autojunk_ignores_popular_chars_of_a_long_b() {
    let a = format!("{}x", "a".repeat(10));
    let b = format!("x{}", "a".repeat(250));
    assert_eq!(ratio(&a, &b), 0.007633587786259542);
}

/// An unindexed (popular) char still extends a match after it, even an empty one.
#[test]
fn a_match_grows_forward_over_popular_chars() {
    assert_eq!(ratio(&"ab".repeat(10), &"ab".repeat(150)), 0.125);
}

/// CPython matches `a[0..3]` with `b[249..252]`: the `x` match grows back over two `a`s.
#[test]
fn a_match_grows_back_over_popular_chars() {
    let b = format!("b{}x", "a".repeat(250));
    assert_eq!(ratio("aax", &b), 0.023529411764705882);
}

#[test]
fn char_overlap_counts_shared_chars_with_repeats() {
    assert_eq!(char_overlap_ratio("alceud", "claude"), 1.0);
    assert_eq!(char_overlap_ratio("aab", "abb"), 0.6666666666666666);
    assert_eq!(char_overlap_ratio("leda", "lead"), 1.0);
}

#[test]
fn char_overlap_of_an_empty_string_is_zero() {
    assert_eq!(char_overlap_ratio("", "a"), 0.0);
    assert_eq!(char_overlap_ratio("a", ""), 0.0);
    assert_eq!(char_overlap_ratio("", ""), 0.0);
}
