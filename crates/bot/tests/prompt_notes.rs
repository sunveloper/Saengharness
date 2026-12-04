//! `prompt_notes::render` (ROADMAP §5.4): the one notes-block renderer the feedback ask and the
//! preference block share. Their exact bytes are pinned in `llm_feedback` and `preference`.

use bot::prompt_notes::render;

#[test]
fn render_lists_notes_under_the_header_within_the_cap_then_the_footer() {
    let lines = vec!["one".to_owned(), "two".to_owned(), "three".to_owned()];
    assert_eq!(
        render("H", &lines, usize::MAX, None),
        "H\n- one\n- two\n- three"
    );
    // `H` + `\n- one` = 7 chars; `\n- two` would make 13 > 12: the list stops, the footer stays.
    assert_eq!(render("H", &lines, 12, Some("F")), "H\n- one\nF");
    assert_eq!(render("H", &[], 0, Some("F")), "H\nF");
    // The cap counts chars (5 here), not bytes (9).
    assert_eq!(render("ท", &["ก".to_owned()], 5, None), "ท\n- ก");
    assert_eq!(render("ท", &["ก".to_owned()], 4, None), "ท");
}
