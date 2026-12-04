//! English-only LLM<->LLM text (`common::policy::check_english`, ROADMAP D11/D12, TODO.md
//! O.R2): a non-ASCII letter outside backticks or a code fence refuses the text; quoted ones pass
//! up to `MAX_QUOTED_NON_ENGLISH` per message. docs/orchestrator.md#language-guard.

use common::policy::{MAX_QUOTED_NON_ENGLISH, NotEnglish, check_english};

/// Thai "sawasdee": 6 chars, all `is_alphabetic` (the 2 combining vowels too).
const THAI: &str = "\u{0E2A}\u{0E27}\u{0E31}\u{0E2A}\u{0E14}\u{0E35}";

fn thai_letters(n: usize) -> String {
    "\u{0E01}".repeat(n)
}

#[test]
fn the_table_of_texts_and_verdicts() {
    // (text, outside, inside); (0, <= cap) = Ok.
    let rows: Vec<(String, usize, usize)> = vec![
        ("Fix the parser and report.".into(), 0, 0),
        (format!("Translate {THAI} please"), 6, 0),
        (format!("Set the label to `{THAI}` exactly."), 0, 6),
        (format!("Strings:\n```\n{THAI}\n```\nDone."), 0, 6),
        (format!("Strings:\n~~~text\n{THAI}\n~~~\n"), 0, 6),
        (format!("Double ``a ` {THAI}`` span."), 0, 6),
        (
            format!("`{}`", thai_letters(MAX_QUOTED_NON_ENGLISH)),
            0,
            200,
        ),
        (
            format!("`{}`", thai_letters(MAX_QUOTED_NON_ENGLISH + 1)),
            0,
            201,
        ),
        (
            "Arrows \u{2192} dashes \u{2014} \u{2264} emoji \u{1F600} box \u{2500}".into(),
            0,
            0,
        ),
        ("Order a caf\u{e9} now".into(), 1, 0),
        // An unbalanced single backtick is plain text.
        (format!("odd ` tick {THAI}"), 6, 0),
        // An unterminated fence runs to the end.
        (format!("```\n{THAI}\nno close"), 0, 6),
        // Text after a closed fence is plain again.
        (format!("```\nx\n```\n{THAI}"), 6, 0),
    ];
    for (text, outside, inside) in rows {
        let got = check_english(&text);
        let ok = outside == 0 && inside <= MAX_QUOTED_NON_ENGLISH;
        match got {
            Ok(()) => assert!(ok, "{text:?}: Ok, want outside {outside} inside {inside}"),
            Err(NotEnglish {
                outside: o,
                inside: i,
                ref sample,
            }) => {
                assert!(!ok, "{text:?}: refused {o}/{i}, want Ok");
                assert_eq!((o, i), (outside, inside), "{text:?}");
                assert_eq!(sample.is_empty(), o == 0, "{text:?}: sample {sample:?}");
            }
        }
    }
}

#[test]
fn the_sample_shows_the_first_letter_and_is_capped() {
    let text = format!("{}{THAI}{}", "a".repeat(100), "b".repeat(100));
    let v = check_english(&text).unwrap_err();
    assert!(v.sample.contains('\u{0E2A}'), "{:?}", v.sample);
    assert!(v.sample.chars().count() <= 40, "{:?}", v.sample);
    assert!(!v.sample.contains('\n'));
    let reason = v.reason();
    assert!(
        reason.contains("6 non-English letters outside code spans"),
        "{reason}"
    );
    assert!(reason.contains("backticks"), "{reason}");
    assert!(reason.is_ascii() || reason.contains(&v.sample), "{reason}");
    assert!(!reason.contains('\n'), "{reason}");
}

#[test]
fn an_over_cap_quote_names_the_cap() {
    let text = format!("`{}`", thai_letters(201));
    let reason = check_english(&text).unwrap_err().reason();
    assert!(
        reason.contains("201 quoted non-English letters"),
        "{reason}"
    );
    assert!(reason.contains("200"), "{reason}");
}
