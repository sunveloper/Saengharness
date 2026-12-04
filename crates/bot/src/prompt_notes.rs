//! The one renderer of a notes block in a backend prompt (ROADMAP §5.4): a header line, one
//! `- <line>` per note while the block stays within its cap, then an optional footer. Used by
//! `preference::Preferences::prefs_block` (1200-char cap, the no-authority footer; the feedback
//! ask's stored-items section used it until owner 2026-11-27). English only: it goes to backends
//! (docs/i18n.md#prompts-to-backends).

/// `header`, then `\n- <line>` for each line until one would take the block past `max_chars`
/// (chars, header included, footer not), then `\n<footer>`.
pub fn render(header: &str, lines: &[String], max_chars: usize, footer: Option<&str>) -> String {
    let mut block = header.to_owned();
    let mut len = block.chars().count();
    for line in lines {
        let line = format!("\n- {line}");
        let line_len = line.chars().count();
        if len + line_len > max_chars {
            break;
        }
        block.push_str(&line);
        len += line_len;
    }
    if let Some(footer) = footer {
        block.push('\n');
        block.push_str(footer);
    }
    block
}
