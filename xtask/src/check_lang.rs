//! `cargo xtask check-lang`: no new Thai Discord text outside `t!(th: .., en: ..)`.
//! Usage: cargo xtask check-lang [--write-baseline | --list <path-prefix>] (run by `.githooks/pre-commit`;
//! docs/dev-scripts.md#check-lang)
//! Scans `crates/bot/src/` `.rs` files (check-silent's file set, text before the first test-module
//! cfg attribute) for string literals holding Thai (U+0E00..U+0E7F) outside a `t!(..)` call. A
//! literal is fine when `// lang-ok: <reason>` (a matcher of Thai input, not Discord text; a backend
//! prompt is English only, docs/i18n.md#prompts-to-backends) is on its first line or
//! the line above. Per-path counts above `xtask/lang-baseline.txt` fail.

use std::collections::BTreeMap;
use std::path::Path;

use crate::check_silent::source_files;

const BASELINE: &str = "xtask/lang-baseline.txt";
const ALLOW: &str = "lang-ok:";
const SCOPE: &str = "crates/bot/src/";
/// Split so check-smoke does not take this line for the start of the test module.
const TEST_CFG: &str = concat!("#[cfg", "(test)]");

/// path -> line numbers (1-based) of Thai literals outside `t!`.
type Found = BTreeMap<String, Vec<usize>>;
/// path -> allowed count.
type Baseline = BTreeMap<String, usize>;

pub fn run(_root: &Path, args: &[String]) -> Result<i32, String> {
    run_in(Path::new("."), args)
}

fn run_in(cwd: &Path, args: &[String]) -> Result<i32, String> {
    let (write, list) = match args {
        [] => (false, None),
        [a] if a == "--write-baseline" => (true, None),
        [a, prefix] if a == "--list" => (false, Some(prefix.as_str())),
        [a, ..] => return Err(format!("unknown option {a:?}")),
    };
    let found: Found = source_files(cwd)?
        .into_iter()
        .filter(|(rel, _)| rel.starts_with(SCOPE))
        .map(|(rel, text)| (rel, scan_text(&text)))
        .filter(|(_, lines)| !lines.is_empty())
        .collect();
    if let Some(prefix) = list {
        let mut n = 0;
        for (path, lines) in found.iter().filter(|(p, _)| p.starts_with(prefix)) {
            for line in lines {
                println!("{path}:{line}");
                n += 1;
            }
        }
        println!("check-lang: {n} site(s) under {prefix}");
        return Ok(0);
    }
    let base_path = cwd.join(BASELINE);
    if write {
        std::fs::write(&base_path, render_baseline(&found))
            .map_err(|e| format!("cannot write {BASELINE}: {e}"))?;
        let total: usize = found.values().map(Vec::len).sum();
        println!("check-lang: baseline written, {total} site(s)");
        return Ok(0);
    }
    let baseline = match std::fs::read_to_string(&base_path) {
        Ok(text) => parse_baseline(&text)?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Baseline::new(),
        Err(e) => return Err(format!("cannot read {BASELINE}: {e}")),
    };
    let lines = verdict(&found, &baseline);
    for line in &lines {
        println!("{line}");
    }
    if !lines.is_empty() {
        return Ok(1);
    }
    let total: usize = found.values().map(Vec::len).sum();
    let allowed: usize = baseline.values().sum();
    println!("check-lang ok: {total} baselined site(s) of {allowed} allowed");
    Ok(0)
}

fn is_thai(c: char) -> bool {
    ('\u{0E00}'..='\u{0E7F}').contains(&c)
}

fn is_ident(c: Option<&char>) -> bool {
    c.is_some_and(|c| c.is_alphanumeric() || *c == '_')
}

/// First lines (1-based) of string literals holding Thai outside `t!(..)` and without
/// `lang-ok`, in one file's non-test text. A char scan: comments, char literals and raw strings
/// are skipped so their quotes and parens do not count.
fn scan_text(text: &str) -> Vec<usize> {
    let lines: Vec<&str> = text
        .lines()
        .take_while(|l| !l.trim_start().starts_with(TEST_CFG))
        .collect();
    let allowed = |line: usize| {
        lines[line - 1].contains(ALLOW) || (line > 1 && lines[line - 2].contains(ALLOW))
    };
    let c: Vec<char> = lines.join("\n").chars().collect();
    let at = |i: usize| c.get(i);
    let (mut i, mut line, mut depth) = (0, 1, 0usize);
    // Paren depths at which a `t!(` opened.
    let mut t_depths: Vec<usize> = Vec::new();
    let mut hits = Vec::new();
    while i < c.len() {
        match c[i] {
            '\n' => line += 1,
            '/' if at(i + 1) == Some(&'/') => {
                while i < c.len() && c[i] != '\n' {
                    i += 1;
                }
                continue;
            }
            '/' if at(i + 1) == Some(&'*') => {
                i += 2;
                while i < c.len() && !(c[i] == '*' && at(i + 1) == Some(&'/')) {
                    line += usize::from(c[i] == '\n');
                    i += 1;
                }
                i += 2;
                continue;
            }
            '\'' if at(i + 1) == Some(&'\\') => {
                // Past the escaped char, so `'\''` does not end on its own quote.
                i += 3;
                while i < c.len() && c[i] != '\'' {
                    i += 1;
                }
            }
            '\'' if at(i + 2) == Some(&'\'') => i += 2,
            '"' | 'r' => {
                // `r"..."` / `r#"..."#` (also `br`), else a plain `"..."`.
                let raw = c[i] == 'r'
                    && (!is_ident(i.checked_sub(1).and_then(at))
                        || (i >= 1 && c[i - 1] == 'b' && !is_ident(i.checked_sub(2).and_then(at))));
                let mut hashes = 0;
                if raw {
                    let mut j = i + 1;
                    while at(j) == Some(&'#') {
                        j += 1;
                    }
                    if at(j) != Some(&'"') {
                        i += 1;
                        continue;
                    }
                    hashes = j - i - 1;
                    i = j;
                } else if c[i] == 'r' {
                    i += 1;
                    continue;
                }
                let start = line;
                let mut thai = false;
                i += 1;
                while i < c.len() {
                    match c[i] {
                        '\\' if !raw => {
                            // A \-newline continuation still ends a source line.
                            i += 1;
                            line += usize::from(at(i) == Some(&'\n'));
                        }
                        '"' if (1..=hashes).all(|k| at(i + k) == Some(&'#')) => break,
                        '\n' => line += 1,
                        ch => thai |= is_thai(ch),
                    }
                    i += 1;
                }
                i += hashes;
                if thai && t_depths.is_empty() && !allowed(start) && hits.last() != Some(&start) {
                    hits.push(start);
                }
            }
            '(' => {
                depth += 1;
                if i >= 2
                    && c[i - 1] == '!'
                    && c[i - 2] == 't'
                    && !is_ident(i.checked_sub(3).and_then(at))
                {
                    t_depths.push(depth);
                }
            }
            ')' => {
                if t_depths.last() == Some(&depth) {
                    t_depths.pop();
                }
                depth = depth.saturating_sub(1);
            }
            _ => {}
        }
        i += 1;
    }
    hits
}

/// `count<TAB>path` lines; blank and `#` lines skipped.
fn parse_baseline(text: &str) -> Result<Baseline, String> {
    let mut base = Baseline::new();
    for (n, line) in text.lines().enumerate() {
        let line = line.trim_end_matches('\r');
        if line.trim().is_empty() || line.starts_with('#') {
            continue;
        }
        let bad = || format!("{BASELINE}:{}: expected count<TAB>path", n + 1);
        let Some((count, path)) = line.split_once('\t') else {
            return Err(bad());
        };
        base.insert(path.to_owned(), count.parse::<usize>().map_err(|_| bad())?);
    }
    Ok(base)
}

fn render_baseline(found: &Found) -> String {
    let mut out = String::from(
        "# cargo xtask check-lang baseline: count<TAB>path. Shrink only; regenerate with\n# cargo xtask check-lang --write-baseline (docs/dev-scripts.md#check-lang).\n",
    );
    for (path, lines) in found {
        out.push_str(&format!("{}\t{path}\n", lines.len()));
    }
    out
}

/// One failure line per site of a path whose count exceeds its baseline.
fn verdict(found: &Found, baseline: &Baseline) -> Vec<String> {
    let mut out = Vec::new();
    for (path, lines) in found {
        let allowed = baseline.get(path).copied().unwrap_or(0);
        if lines.len() > allowed {
            for line in lines {
                out.push(format!(
                    "{path}:{line}: Thai text outside t!(..) ({} found, {allowed} baselined); use t!(th: .., en: ..), English for a backend prompt, or `// lang-ok: <reason>` for a matcher (docs/i18n.md)",
                    lines.len()
                ));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn scan_text_finds_thai_outside_t_macro() {
        let thai = "\u{0e17}\u{0e14}\u{0e2a}\u{0e2d}\u{0e1b}";
        let text = format!(
            "fn f() {{\n    let s = \"{thai}\";\n    let t = t!(th: \"{thai}\", en: \"ok\");\n}}\n"
        );
        assert_eq!(scan_text(&text), vec![2]);
    }

    #[test]
    fn lang_baseline_roundtrip_and_verdict() {
        let mut found = Found::new();
        found.insert("crates/bot/src/a.rs".to_string(), vec![2, 9]);
        let parsed = parse_baseline(&render_baseline(&found)).unwrap();
        assert_eq!(parsed.get("crates/bot/src/a.rs"), Some(&2));
        assert!(verdict(&found, &parsed).is_empty());
        let mut under = Baseline::new();
        under.insert("crates/bot/src/a.rs".to_string(), 1);
        // One failure line per over-count site, not per (path, kind).
        let lines = verdict(&found, &under);
        assert_eq!(lines.len(), 2);
        assert!(lines[0].contains("crates/bot/src/a.rs"), "{}", lines[0]);
    }
    use super::*;

    #[test]
    fn continuation_lines_keep_the_line_count() {
        // The backslash-newline inside the first literal must not shift the later site's line, so
        // a `lang-ok` comment on the line above it still applies.
        let text = "fn a() {\n    let s = \"one \\\ntwo\";\n    // lang-ok: prompt\n    let p = \"ไทย\";\n    let q = \"ไทย\";\n}\n";
        assert_eq!(scan_text(text), [6]);
    }

    #[test]
    fn flags_thai_literals_outside_t() {
        let text = "fn a() {\n    say(\"สวัสดี\");\n    let s = format!(\n        \"{x} เสร็จ\",\n    );\n    let r = r#\"ข้อความ \"quoted\"\"#;\n    let ok = \"plain\";\n}\n";
        assert_eq!(scan_text(text), [2, 4, 6]);
    }

    #[test]
    fn t_calls_markers_comments_and_test_code_pass() {
        let text = "fn a() {\n    let s = t!(th: \"ไทย\", en: \"Thai\");\n    let m = crate::t!(\n        th: format!(\"{} ครั้ง\", f(1)),\n        en: format!(\"{} calls\", f(1)),\n    );\n    // ภาษาไทยในคอมเมนต์\n    let c = '(';\n    // lang-ok: prompt to the backend\n    let p = \"ตอบเป็นภาษาไทย\";\n    let q = \"สั้นๆ\"; // lang-ok: prompt\n    /* บล็อก \"x\" */\n}\n#[cfg(test)]\nmod tests {\n    fn t() { f(\"ไทย\"); }\n}\n";
        assert_eq!(scan_text(text), Vec::<usize>::new());
        // A Thai literal after a closed t!(..) counts again.
        assert_eq!(scan_text("t!(th: \"ก\", en: \"a\");\nsay(\"ข\");\n"), [2]);
    }

    #[test]
    fn baseline_round_trip_and_verdict_counts() {
        let mut found = Found::new();
        found.insert("crates/bot/src/x.rs".into(), vec![3, 9]);
        let base = parse_baseline(&render_baseline(&found)).unwrap();
        assert_eq!(base.get("crates/bot/src/x.rs"), Some(&2));
        assert!(verdict(&found, &base).is_empty());
        found.get_mut("crates/bot/src/x.rs").unwrap().push(12);
        let lines = verdict(&found, &base);
        assert_eq!(lines.len(), 3);
        assert!(lines[2].starts_with("crates/bot/src/x.rs:12: Thai text outside t!(..)"));
        assert!(
            parse_baseline("bad\n")
                .unwrap_err()
                .contains("expected count")
        );
    }

    #[test]
    fn run_in_flags_thai_without_a_baseline_and_passes_with_one() {
        let thai = "\u{0e17}\u{0e14}";
        let tmp = std::env::temp_dir().join(format!("xtask-lang-run-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(tmp.join("crates/bot/src")).unwrap();
        std::fs::write(
            tmp.join("crates/bot/src/a.rs"),
            format!("fn a() {{\n    say(\"{thai}\");\n}}\n"),
        )
        .unwrap();
        // The baseline lives under <cwd>/xtask; create the dir for --write-baseline.
        std::fs::create_dir_all(tmp.join("xtask")).unwrap();
        // Unknown option errors before anything else.
        assert!(run_in(&tmp, &["--bogus".to_string()]).is_err());
        // No baseline: one failure line per site.
        assert_eq!(run_in(&tmp, &[]).unwrap(), 1);
        // --list prints the sites under the prefix and stays green.
        assert_eq!(
            run_in(&tmp, &["--list".to_string(), "crates".to_string()]).unwrap(),
            0
        );
        // The written baseline allows every site; a smaller count fails again.
        assert_eq!(run_in(&tmp, &["--write-baseline".to_string()]).unwrap(), 0);
        let base = tmp.join("xtask").join("lang-baseline.txt");
        assert_eq!(run_in(&tmp, &[]).unwrap(), 0);
        // A zero count rejects the site again.
        std::fs::write(&base, "0\tcrates/bot/src/a.rs\n").unwrap();
        assert_eq!(run_in(&tmp, &[]).unwrap(), 1);
        // A broken baseline row is a setup error.
        std::fs::write(&base, "bad\n").unwrap();
        assert!(run_in(&tmp, &[]).is_err());
        std::fs::remove_dir_all(&tmp).ok();
    }
}
