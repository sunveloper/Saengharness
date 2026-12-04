use common::text::{cap_list, clip_chars, clip_fit, clip_tail, clip_utf16, clip_with};

#[test]
fn clip_chars_counts_chars_not_bytes() {
    assert_eq!(clip_chars("สวัสดีครับ", 3), "สวั");
    assert_eq!(clip_chars("a😀b", 2), "a😀");
    assert_eq!(clip_chars("abc", 3), "abc");
    assert_eq!(clip_chars("abc", 9), "abc");
    assert_eq!(clip_chars("abc", 0), "");
    assert_eq!(clip_chars("", 4), "");
}

#[test]
fn clip_tail_keeps_the_last_chars() {
    assert_eq!(clip_tail("abcไทย", 2), "ทย");
    assert_eq!(clip_tail("abc", 3), "abc");
    assert_eq!(clip_tail("ab", 5), "ab");
    assert_eq!(clip_tail("ab", 0), "");
    assert_eq!(clip_tail("", 2), "");
}

#[test]
fn clip_with_adds_the_marker_only_when_cut() {
    assert_eq!(clip_with("ภาษาไทย", 4, "..."), "ภาษา...");
    assert_eq!(clip_with("abc", 3, "..."), "abc");
    assert_eq!(clip_with("abcd", 3, "…"), "abc…");
    assert_eq!(clip_with("abcd", 0, "…"), "…");
    assert_eq!(clip_with("", 0, "..."), "");
}

#[test]
fn clip_fit_stays_within_the_limit_ellipsis_included() {
    assert_eq!(clip_fit("ภาษาไทย", 4), "ภาษ…");
    assert_eq!(clip_fit("abcd", 4), "abcd");
    assert_eq!(clip_fit("abcde", 4), "abc…");
    assert_eq!(clip_fit("ab", 0), "…");
    assert_eq!(clip_fit("", 0), "");
}

#[test]
fn clip_utf16_counts_surrogate_pairs_as_two() {
    assert_eq!(clip_utf16("a😀b", 2), "a");
    assert_eq!(clip_utf16("a😀b", 3), "a😀");
    assert_eq!(clip_utf16("ไทย", 3), "ไทย");
    assert_eq!(clip_utf16("ไทย", 2), "ไท");
    assert_eq!(clip_utf16("", 1), "");
}

#[test]
fn cap_list_shows_20_items_then_counts_the_rest() {
    let many: Vec<String> = (0..30).map(|i| format!("f{i}")).collect();
    let text = cap_list(&many);
    assert!(
        text.starts_with("f0, f1, ") && text.ends_with("f19 (+10 more)"),
        "{text}"
    );
    assert!(!text.contains("f20"), "{text}");
    assert_eq!(cap_list(&many[..20]), many[..20].join(", "));
    assert_eq!(cap_list(&["a", "b", "c"]), "a, b, c");
    assert_eq!(cap_list::<&str>(&[]), "");
}
