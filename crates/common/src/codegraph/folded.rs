//! Folded views of one file for the model: outline, one unfolded symbol, and the
//! closest-names hint after a miss. Pure and silent; the output shape is pinned by tests.

use std::collections::HashMap;

use super::parse::{ParsedSymbol, language_name, parse_for_outline};

/// Last line of [`render_available_symbols`] when entries were cut.
pub const AVAILABLE_MARKER: &str =
    "  ... more symbols omitted; unfold with a qualified name, not a bare one.";

fn icon(kind: &str) -> &'static str {
    match kind {
        "class" | "struct" => "◆",
        "function" | "method" => "ƒ",
        "interface" | "type" | "trait" => "◇",
        "enum" => "▣",
        "impl" | "namespace" => "◈",
        "const" => "●",
        "variable" => "○",
        _ => "·",
    }
}

/// Split into lines: every Unicode line boundary, `\r\n` as one, no trailing empty line.
fn split_lines(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut chars = s.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        let boundary = matches!(
            c,
            '\n' | '\r'
                | '\x0b'
                | '\x0c'
                | '\x1c'
                | '\x1d'
                | '\x1e'
                | '\u{85}'
                | '\u{2028}'
                | '\u{2029}'
        );
        if !boundary {
            continue;
        }
        out.push(&s[start..i]);
        start = i + c.len_utf8();
        if c == '\r'
            && let Some(&(j, '\n')) = chars.peek()
        {
            chars.next();
            start = j + 1;
        }
    }
    if start < s.len() {
        out.push(&s[start..]);
    }
    out
}

/// Parent before its own children: by line, the longer range first (stable).
fn ordered(symbols: impl Iterator<Item = ParsedSymbol>) -> Vec<ParsedSymbol> {
    let mut out: Vec<ParsedSymbol> = symbols.collect();
    out.sort_by_key(|s| (s.lineno, std::cmp::Reverse(s.end_lineno)));
    out
}

fn line_range(sym: &ParsedSymbol) -> String {
    if sym.end_lineno != 0 && sym.end_lineno != sym.lineno {
        format!("L{}-{}", sym.lineno, sym.end_lineno)
    } else {
        format!("L{}", sym.lineno)
    }
}

/// `📁 path (lang, N lines)`, the imports, then every definition with its parameter-only
/// signature, nested by indent, no bodies; cut at a line boundary within `max_chars`.
/// `None` when the file does not parse or defines nothing.
pub fn render_outline(path: &str, src: &str, max_chars: usize) -> Option<String> {
    let parsed = parse_for_outline(path, src)?;
    if parsed.symbols.is_empty() && parsed.imports.is_empty() {
        return None;
    }
    let lang = match language_name(path) {
        "" => "text",
        name => name,
    };
    let mut parts = vec![
        format!("📁 {path} ({lang}, {} lines)", split_lines(src).len()),
        String::new(),
    ];
    let imports = &parsed.imports;
    if !imports.is_empty() {
        parts.push(format!("  📦 Imports: {} statements", imports.len()));
        for (module, name, _) in imports.iter().take(10) {
            parts.push(if module.is_empty() {
                format!("    import {name}")
            } else {
                format!("    from {module} import {name}")
            });
        }
        if imports.len() > 10 {
            parts.push(format!("    ... +{} more", imports.len() - 10));
        }
        parts.push(String::new());
    }
    let mut rendered = Vec::new();
    for sym in ordered(parsed.symbols.into_iter().map(|(s, _)| s)) {
        let indent = "  ".repeat(sym.qualname.matches('.').count() + 1);
        rendered.push(format!(
            "{indent}{} {} ({})",
            icon(&sym.kind),
            sym.name,
            line_range(&sym)
        ));
        if !sym.signature.is_empty() {
            rendered.push(format!("{indent}  {}", sym.signature));
        }
    }
    let mut used: usize = parts.iter().map(|p| p.chars().count() + 1).sum();
    let mut kept = Vec::new();
    for chunk in &rendered {
        let size = chunk.chars().count();
        if used + size + 1 > max_chars {
            kept.push(format!(
                "  ... +{} more symbols",
                rendered.len() - kept.len()
            ));
            break;
        }
        kept.push(chunk.clone());
        used += size + 1;
    }
    parts.extend(kept);
    Some(parts.join("\n"))
}

/// One symbol's lines with the comment block right above it, headed `// 📍 path Lx-y`.
/// `name` is a qualname or, failing that, a bare name (first match). `None` on a miss.
pub fn render_unfold(path: &str, src: &str, name: &str) -> Option<String> {
    let parsed = parse_for_outline(path, src)?;
    let symbols = ordered(parsed.symbols.into_iter().map(|(s, _)| s));
    let found = symbols
        .iter()
        .find(|s| s.qualname == name)
        .or_else(|| symbols.iter().find(|s| s.name == name))?;
    let lines = split_lines(src);
    let prefixes: &[&str] = if matches!(language_name(path), "python" | "ruby") {
        &["#", "@"]
    } else {
        &["//", "/*", "*", "*/", "@", "--", "%"]
    };
    let first = found.lineno.saturating_sub(1);
    let mut start = first;
    while start > 0 {
        let trimmed = lines.get(start - 1).map_or("", |l| l.trim());
        if trimmed.is_empty() || prefixes.iter().any(|p| trimmed.starts_with(p)) {
            start -= 1;
        } else {
            break;
        }
    }
    while start < first && lines.get(start).is_none_or(|l| l.trim().is_empty()) {
        start += 1;
    }
    let wanted = if found.end_lineno == 0 {
        found.lineno
    } else {
        found.end_lineno
    };
    let end = wanted.min(lines.len());
    let body = lines.get(start..end.max(start)).unwrap_or(&[]).join("\n");
    Some(format!("// 📍 {path} L{}-{end}\n{body}", start + 1))
}

/// Exact 10, substring 5, in-order subsequence 1, summed per query part.
fn match_score(text: &str, parts: &[&str]) -> u32 {
    let hay: Vec<char> = text.chars().collect();
    parts
        .iter()
        .map(|part| {
            if text == *part {
                10
            } else if text.contains(part) {
                5
            } else {
                let mut index = 0;
                let mut matched = 0;
                let wanted: Vec<char> = part.chars().collect();
                for c in &wanted {
                    if let Some(at) = hay.iter().skip(index).position(|h| h == c) {
                        matched += 1;
                        index += at + 1;
                    }
                }
                u32::from(matched == wanted.len())
            }
        })
        .sum()
}

/// `  - Foo.bar (method)` lines, closest spelling to `missed` first, capped at `max_bytes`
/// with [`AVAILABLE_MARKER`] last when entries were cut. Empty when the file does not parse.
pub fn render_available_symbols(path: &str, src: &str, missed: &str, max_bytes: usize) -> String {
    let Some(parsed) = parse_for_outline(path, src) else {
        return String::new();
    };
    let query = missed.to_lowercase();
    let normalised: String = query
        .chars()
        .map(|c| if "_-/:#.".contains(c) { ' ' } else { c })
        .collect();
    let parts: Vec<&str> = normalised.split_whitespace().collect();
    let mut ranked: Vec<(String, f64, u32)> = parsed
        .symbols
        .iter()
        .map(|(s, _)| {
            let lower = s.qualname.to_lowercase();
            (
                format!("  - {} ({})", s.qualname, s.kind),
                sequence_ratio(&query, &lower),
                match_score(&lower, &parts),
            )
        })
        .collect();
    ranked.sort_by(|a, b| {
        b.1.partial_cmp(&a.1)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(b.2.cmp(&a.2))
    });
    let budget = max_bytes.saturating_sub(AVAILABLE_MARKER.len() + 1);
    let mut kept: Vec<&str> = Vec::new();
    let mut used = 0;
    for (line, _, _) in &ranked {
        let size = line.len() + usize::from(!kept.is_empty());
        if used + size > budget {
            break;
        }
        kept.push(line);
        used += size;
    }
    if kept.len() < ranked.len() {
        kept.push(AVAILABLE_MARKER);
    }
    kept.join("\n")
}

/// `difflib.SequenceMatcher(None, a, b).ratio()` over chars, autojunk included.
pub fn sequence_ratio(a: &str, b: &str) -> f64 {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let total = a.len() + b.len();
    if total == 0 {
        return 1.0;
    }
    let mut b2j: HashMap<char, Vec<usize>> = HashMap::new();
    for (j, &c) in b.iter().enumerate() {
        b2j.entry(c).or_default().push(j);
    }
    if b.len() >= 200 {
        let ntest = b.len() / 100 + 1;
        b2j.retain(|_, idxs| idxs.len() <= ntest);
    }
    let mut matched = 0;
    let mut queue = vec![(0, a.len(), 0, b.len())];
    while let Some((alo, ahi, blo, bhi)) = queue.pop() {
        let (i, j, k) = longest_match(&a, &b, &b2j, alo, ahi, blo, bhi);
        if k == 0 {
            continue;
        }
        matched += k;
        if alo < i && blo < j {
            queue.push((alo, i, blo, j));
        }
        if i + k < ahi && j + k < bhi {
            queue.push((i + k, ahi, j + k, bhi));
        }
    }
    2.0 * matched as f64 / total as f64
}

fn longest_match(
    a: &[char],
    b: &[char],
    b2j: &HashMap<char, Vec<usize>>,
    alo: usize,
    ahi: usize,
    blo: usize,
    bhi: usize,
) -> (usize, usize, usize) {
    let (mut besti, mut bestj, mut bestsize) = (alo, blo, 0);
    let mut j2len: HashMap<usize, usize> = HashMap::new();
    for (i, c) in a.iter().enumerate().take(ahi).skip(alo) {
        let mut next: HashMap<usize, usize> = HashMap::new();
        for &j in b2j.get(c).map_or(&[][..], Vec::as_slice) {
            if j < blo {
                continue;
            }
            if j >= bhi {
                break;
            }
            let k = j
                .checked_sub(1)
                .and_then(|p| j2len.get(&p))
                .copied()
                .unwrap_or(0)
                + 1;
            next.insert(j, k);
            if k > bestsize {
                (besti, bestj, bestsize) = (i + 1 - k, j + 1 - k, k);
            }
        }
        j2len = next;
    }
    while besti > alo && bestj > blo && a[besti - 1] == b[bestj - 1] {
        besti -= 1;
        bestj -= 1;
        bestsize += 1;
    }
    while besti + bestsize < ahi
        && bestj + bestsize < bhi
        && a[besti + bestsize] == b[bestj + bestsize]
    {
        bestsize += 1;
    }
    (besti, bestj, bestsize)
}
