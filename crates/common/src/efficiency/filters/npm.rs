//! `npm install|ci|add` and `pnpm install|add`: notices, funding text, progress bars and
//! deprecation warnings go (their count stays in the marker); error blocks, other warnings and the
//! summary stay.

type Out = Option<(Vec<String>, String)>;

/// `npm warn deprecated x@1: ..` (npm 7+), `npm WARN deprecated ..` (npm 6), ` WARN  deprecated ..`
/// and `WARN deprecated ..` (pnpm).
fn is_deprecated(line: &str) -> bool {
    let t = line.trim_start();
    let t = t.strip_prefix("npm ").unwrap_or(t);
    let Some(t) = t.strip_prefix("warn").or_else(|| t.strip_prefix("WARN")) else {
        return false;
    };
    t.trim_start().starts_with("deprecated")
}

/// `+++++-----` bars of pnpm's `Packages: +N` line.
fn is_bar(t: &str) -> bool {
    t.len() > 3 && t.bytes().all(|b| matches!(b, b'+' | b'-'))
}

fn is_noise(line: &str) -> bool {
    let t = line.trim();
    t.starts_with("npm notice")
        || t.starts_with("Progress:")
        || t.contains("looking for funding")
        || t.contains("run `npm fund`")
        || t.contains("pnpm fund")
        || is_bar(t)
}

/// npm / pnpm install output. Recognised by one of its own lines (`npm ERR!`, `npm warn`, `added N
/// packages`, `up to date`, `Packages: +N`, `Done in`, `Progress:`, `ERR_PNPM`); anything else
/// stays whole.
pub fn install(lines: &[&str]) -> Out {
    let known = lines.iter().any(|l| {
        let t = l.trim();
        t.starts_with("npm ")
            || t.starts_with("added ")
            || t.starts_with("up to date")
            || t.starts_with("Packages: ")
            || t.starts_with("Done in ")
            || t.starts_with("Progress:")
            || t.contains("ERR_PNPM")
    });
    if !known {
        return None;
    }
    // The last `Progress:` line stays; the earlier ones are noise.
    let last_progress = lines
        .iter()
        .rposition(|l| l.trim().starts_with("Progress:"));
    let mut out: Vec<String> = Vec::with_capacity(lines.len());
    let mut deprecated = 0usize;
    for (i, l) in lines.iter().enumerate() {
        if is_deprecated(l) {
            deprecated += 1;
        } else if !is_noise(l) || Some(i) == last_progress {
            out.push((*l).to_owned());
        }
    }
    let note = if deprecated > 0 {
        format!("{deprecated} deprecated warnings")
    } else {
        String::new()
    };
    Some((out, note))
}
