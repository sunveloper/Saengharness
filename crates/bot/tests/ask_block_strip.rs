//! The ask_user block appended to a parsed answer, and its removal once a card renders the
//! question instead.

use bot::cards::{ask_block_header, format_ask_user_block, strip_ask_block};
use serde_json::json;

fn block() -> String {
    format_ask_user_block(&[
        json!({"questions": [{"question": "ใช้ A หรือ B?", "options": ["A", "B"]}]}),
    ])
}

#[test]
fn format_starts_with_the_shared_header() {
    assert!(block().starts_with(ask_block_header()), "{}", block());
}

#[test]
fn strip_finds_the_header_of_either_language() {
    let th = block();
    let en = {
        let _en = bot::i18n::scoped(bot::i18n::Lang::En);
        assert!(block().starts_with("❓ **Anvil asks:**"), "{}", block());
        block()
    };
    assert_eq!(strip_ask_block(&format!("answer\n\n{en}")), "answer");
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    assert_eq!(strip_ask_block(&format!("answer\n\n{th}")), "answer");
}

#[test]
fn strip_keeps_the_answer_before_the_question() {
    let text = format!("แผนคือแก้สองทาง\n\n{}", block());
    assert_eq!(strip_ask_block(&text), "แผนคือแก้สองทาง");
}

#[test]
fn strip_of_a_question_only_reply_empties_the_text() {
    assert_eq!(strip_ask_block(&block()), "");
}

#[test]
fn strip_leaves_text_without_a_block_alone() {
    assert_eq!(strip_ask_block("คำตอบปกติ ไม่มีคำถาม"), "คำตอบปกติ ไม่มีคำถาม");
}

#[test]
fn format_lists_every_question_and_option() {
    let events = [
        json!({"questions": [
            {"header": "DB", "question": "Which?", "options": [
                {"label": "sqlite", "description": "file"}, "pg",
            ]},
            "not a question",
        ]}),
        json!({"questions": [{"question": "Also?", "options": ["yes"]}]}),
    ];
    assert_eq!(
        format_ask_user_block(&events),
        "❓ **Anvil ถามกลับ:**\n**DB** — Which?\n  • sqlite (file)\n  • pg\n**Also?**\n  • yes\n\
         _ตอบได้ 2 ทาง: กดปุ่มเลือกข้างล่าง หรือพิมพ์คำตอบเองในเธรด — คำตอบจะถูกส่งต่อให้ Anvil ในรอบถัดไป_"
    );
    assert_eq!(format_ask_user_block(&[]), "");
}
