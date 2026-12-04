//! `!help`: the usage text from `assets/help.md`; the trigger line follows whether a main
//! channel is set; every live backend named, no retired one
//! (`bot_core._startup_usage_text`).

use bot::dispatch::{BACKENDS, help_text};
use bot::retired::KEYS;

/// The help half of the backend variants.
#[test]
fn every_live_backend_has_its_shorthand_in_help() {
    let text = help_text(true);
    for backend in BACKENDS {
        assert!(text.contains(&format!("`!{backend}`")), "{backend}");
    }
}

/// Owner 2026-11-06: help marks `!anvil` `(Recommend)`, like the backend selects; in both languages.
#[test]
fn help_recommends_anvil_in_both_languages() {
    let th = help_text(true);
    let en = {
        let _en = bot::i18n::scoped(bot::i18n::Lang::En);
        help_text(true)
    };
    assert_ne!(th, en);
    for text in [th, en] {
        assert_eq!(text.matches("`!anvil` (Recommend)").count(), 1, "{text}");
    }
}

#[test]
fn help_advertises_no_retired_command() {
    let text = help_text(true);
    for key in KEYS.into_iter().chain(["research"]) {
        assert!(!text.contains(&format!("`!{key}`")), "{key}");
    }
}

/// 2026-12-02: Gemini (`agy`) is retired, so the help names no agy/Gemini action in either
/// language (no `!agy`, no `AGY_MODEL`, no `!model` on agy).
#[test]
fn help_offers_no_gemini_action() {
    for lang in [bot::i18n::Lang::Th, bot::i18n::Lang::En] {
        let _scoped = bot::i18n::scoped(lang);
        let text = help_text(true);
        let lower = text.to_lowercase();
        for word in ["agy", "gemini"] {
            assert!(!lower.contains(word), "{lang:?}: {word} in {text}");
        }
    }
}

#[test]
fn help_names_no_old_product_name() {
    for text in [help_text(true), help_text(false)] {
        let lower = text.to_lowercase();
        for name in ["claude-mem", "claude_mem"] {
            assert!(!lower.contains(name), "{name}");
        }
    }
}

#[test]
fn the_trigger_line_follows_the_main_channel() {
    let opens = " — ข้อความใหม่แต่ละอันจะเปิด thread ใหม่ (session แยกกัน)";
    let main = help_text(true);
    let no_main = help_text(false);
    assert!(main.contains(&format!("- พิมพ์ข้อความในช่องนี้ได้เลย (ไม่ต้องมี prefix){opens}")));
    assert!(no_main.contains(&format!("- พิมพ์ `/agy <ข้อความ>`{opens}")));
    assert!(!main.contains("{trigger_line}") && !no_main.contains("{trigger_line}"));
}

/// `core.autocrlf` checks the asset out with CRLF; the text stays LF either way.
#[test]
fn help_has_no_carriage_return() {
    assert!(!help_text(true).contains('\r'));
}

/// The raw string keeps the braces of the path example.
#[test]
fn the_path_example_keeps_its_braces() {
    assert!(
        help_text(true).contains(r"`C:\{ANY_PATH}\{{YOUR_PROJECT}}` หรือ `\\server\share\path`")
    );
}
