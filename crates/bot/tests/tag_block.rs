//! `tag_block` (ROADMAP §5.4): the tag-block scanner the follow-up chips and the LLM feedback
//! block share. Each caller's own rules are pinned in `claude_stream` and `llm_feedback`.

use bot::tag_block::{self, Block, Masked};
use serde_json::json;

#[test]
fn the_tag_rule_takes_any_name_holding_the_word_any_case() {
    let tag = tag_block::tag("feedback");
    for hit in [
        "<feedback>",
        "</LLM_FEEDBACK>",
        "<my_feedback_notes>",
        "<llm-feedback-v2>",
        "<feedback attr=1>",
    ] {
        assert!(tag.is_match(hit), "{hit}");
    }
    for miss in ["<feed back>", "<followups>"] {
        assert!(!tag.is_match(miss), "{miss}");
    }
    let capture = tag.captures("</Feedback_X>").unwrap();
    assert_eq!((&capture[1], &capture[2]), ("/", "Feedback_X"));
}

#[test]
fn extract_pairs_the_outermost_tags_and_reports_strays_and_unclosed_ones() {
    let tag = tag_block::tag("followup");
    let text = "</followups>a<followups><followup>x</followup></suggest_followups>b<followups>c";
    let tags = tag_block::extract(&tag, text);
    assert_eq!(
        tags.blocks,
        vec![Block {
            start: 13,
            end: 66,
            body: (24, 46),
        }]
    );
    assert_eq!(&text[24..46], "<followup>x</followup>");
    assert_eq!(tags.strays, vec![(0, 12)]);
    assert_eq!(tags.unclosed, vec![67]);
    assert_eq!(tag_block::extract(&tag, "plain"), Default::default());
}

#[test]
fn the_mask_hides_code_spans_and_restores_them() {
    let text = "a `<x>` b\n```\n<x>\n```\n```json\n{\"keep\": 1}\n```";
    let masked = Masked::new(text, "\"keep\"");
    assert_eq!(masked.spans, ["`<x>`", "```\n<x>\n```"]);
    assert!(!masked.text.contains("<x>"), "{}", masked.text);
    assert!(
        masked.text.contains("{\"keep\": 1}"),
        "the kept fence stays"
    );
    assert_eq!(masked.unmask(&masked.text), text);
    // A placeholder index the model typed itself (out of range) stays as written.
    assert_eq!(masked.unmask("\u{E000}9\u{E001}"), "\u{E000}9\u{E001}");
    assert!(Masked::new("no code", "k").spans.is_empty());
}

#[test]
fn cut_drops_the_spans_in_any_order() {
    assert_eq!(tag_block::cut("0123456789", vec![(6, 8), (1, 3)]), "034589");
    assert_eq!(tag_block::cut("abc", Vec::new()), "abc");
}

#[test]
fn json_to_end_needs_the_value_to_close_the_text() {
    assert_eq!(tag_block::json_to_end("[1] \n"), Some(json!([1])));
    assert_eq!(
        tag_block::json_to_end("{\"a\":1}\n```"),
        Some(json!({"a": 1}))
    );
    assert_eq!(tag_block::json_to_end("{\"a\":1} more"), None);
    assert_eq!(tag_block::json_to_end("{\"a\":"), None);
}

#[test]
fn tag_takes_whitespace_and_attributes() {
    let tag = tag_block::tag("follow");
    for (text, slash, name) in [
        ("< followups >", "", "followups"),
        ("</ suggest_followings>", "/", "suggest_followings"),
        (r#"<follow-ups type="json">"#, "", "follow-ups"),
    ] {
        let c = tag.captures(text).unwrap_or_else(|| panic!("{text}"));
        assert_eq!((&c[1], &c[2]), (slash, name), "{text}");
    }
}
