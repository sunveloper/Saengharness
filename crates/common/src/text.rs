//! Char-safe text clips (ROADMAP §5.8). Limits count Unicode scalar values (`char`s), except
//! `clip_utf16` (UTF-16 code units, Discord's count). A clip never splits a char, so Thai and
//! emoji stay valid. Byte-limit cuts are not here: use `str::floor_char_boundary`.

/// Most items a rendered refusal/violation list shows; the rest collapse into `(+<n> more)`.
pub const PATH_CAP: usize = 20;

/// `a, b, ... (+<n> more)`: the first [`PATH_CAP`] items in order. Rendered text only; machine
/// records keep every item.
pub fn cap_list<S: AsRef<str>>(items: &[S]) -> String {
    let shown: Vec<&str> = items.iter().take(PATH_CAP).map(AsRef::as_ref).collect();
    let mut text = shown.join(", ");
    if items.len() > PATH_CAP {
        text.push_str(&format!(" (+{} more)", items.len() - PATH_CAP));
    }
    text
}

/// The first `max` chars of `text` (all of it when shorter).
pub fn clip_chars(text: &str, max: usize) -> &str {
    text.char_indices()
        .nth(max)
        .map_or(text, |(at, _)| &text[..at])
}

/// The last `max` chars of `text` (all of it when shorter; empty for 0).
pub fn clip_tail(text: &str, max: usize) -> &str {
    if max == 0 {
        return "";
    }
    text.char_indices()
        .rev()
        .nth(max - 1)
        .map_or(text, |(at, _)| &text[at..])
}

/// The first `max` chars of `text` plus `marker` when anything was cut, else `text` unchanged.
/// The result can be longer than `max`: `marker` comes on top.
pub fn clip_with(text: &str, max: usize, marker: &str) -> String {
    match text.char_indices().nth(max) {
        Some((at, _)) => format!("{}{marker}", &text[..at]),
        None => text.to_owned(),
    }
}

/// At most `max` chars in all: `text` when it fits, else its first `max - 1` chars plus `…`.
pub fn clip_fit(text: &str, max: usize) -> String {
    if text.chars().nth(max).is_none() {
        return text.to_owned();
    }
    format!("{}…", clip_chars(text, max.saturating_sub(1)))
}

/// The longest prefix of `text` that fits `units` UTF-16 code units.
pub fn clip_utf16(text: &str, units: usize) -> &str {
    let mut used = 0;
    for (index, ch) in text.char_indices() {
        used += ch.len_utf16();
        if used > units {
            return &text[..index];
        }
    }
    text
}
