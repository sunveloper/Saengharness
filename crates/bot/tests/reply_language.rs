//! The reply-language anchor and a new thread's priming text. Doc: docs/jobs.md.

use bot::clear::{
    REPLY_LANGUAGE_DEFAULT, new_thread_priming_text, reply_language_directive,
    resolve_reply_language,
};

#[test]
fn directive_names_the_configured_language() {
    assert!(reply_language_directive("Thai").contains("Thai"));
    assert!(reply_language_directive("Japanese").contains("Japanese"));
}

#[test]
fn directive_says_the_plumbing_language_is_not_a_hint() {
    let text = reply_language_directive("Thai");
    assert!(text.contains("NOT a hint") && text.contains("machine-generated"));
}

#[test]
fn directive_exempts_code_and_identifiers() {
    let text = reply_language_directive("Thai");
    assert!(text.contains("verbatim"));
    for term in ["Code", "file paths", "commands", "error strings"] {
        assert!(text.contains(term), "{term}");
    }
}

#[test]
fn directive_is_ascii_so_it_survives_a_command_line() {
    assert!(reply_language_directive("Thai").is_ascii());
}

#[test]
fn a_blank_override_falls_back_rather_than_blanking_the_rule() {
    for raw in [None, Some(""), Some("   "), Some("\t\n")] {
        assert_eq!(
            resolve_reply_language(raw),
            REPLY_LANGUAGE_DEFAULT,
            "{raw:?}"
        );
    }
}

#[test]
fn an_override_is_taken_as_given_once_trimmed() {
    for (raw, expected) in [
        ("Japanese", "Japanese"),
        ("  Thai  ", "Thai"),
        ("ไทย", "ไทย"),
    ] {
        assert_eq!(resolve_reply_language(Some(raw)), expected);
    }
}

#[test]
fn the_default_is_thai() {
    assert_eq!(REPLY_LANGUAGE_DEFAULT, "Thai");
}

#[test]
fn priming_carries_the_anchor_first_and_last() {
    let anchor = reply_language_directive("Thai");
    let sections = ["### A\n\na".to_owned(), "### B\n\nb".to_owned()];
    let text = new_thread_priming_text(&sections, "Thai").unwrap();
    assert!(text.starts_with(&format!("{anchor}\n\nFrom now on, follow ALL")));
    assert!(text.ends_with(&format!("### A\n\na\n\n### B\n\nb\n\n{anchor}")));
    assert!(text.contains("Reply briefly to acknowledge, don't do anything else.\n\n### A"));
}

#[test]
fn no_sections_means_no_priming_call() {
    assert_eq!(new_thread_priming_text(&[], "Thai"), None);
}
