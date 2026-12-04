//! `cargo xtask check-runtime` (goal a3): the runtime spawns only through `common::process`,
//! names no Python/Node/Bun launcher, calls Discord's HTTP API only from `bot::out` and never
//! sets the ephemeral message flag.
//! Usage: cargo xtask check-runtime
//! Scans `src/**` and `crates/*/src/**` (`*.rs`) minus top-level test modules and comments;
//! `ALLOWED` lists literals that never spawn. Prints `file:line: reason` per hit, exit 1; clean
//! prints `check-runtime ok: <n> files`, exit 0.

use crate::util;
use std::ops::RangeInclusive;
use std::path::Path;

const LAUNCHERS: [&str; 10] = [
    "python", "python3", "py", "node", "npm", "npx", "bun", "bunx", "uv", "uvx",
];

/// (file, literal) pairs that name a launcher without running it.
const ALLOWED: [(&str, &str); 7] = [
    // The console minimizer hides `python.exe` windows that agents' repo tests open; it matches
    // window images and titles, never spawns.
    ("crates/common/src/process/console.rs", "python.exe"),
    // The Anthropic SDK header `X-Stainless-Runtime: node` the cc-api client sends as data.
    ("crates/bot/src/cc_api/identity.rs", "node"),
    // The verify gate's test command for a repo without a venv: text handed to the repo's own
    // test runner (`Program::RepoTestCommand`, the sanctioned shell path), not spawned here.
    ("crates/bot/src/verify_gate.rs", "python"),
    // Language names in the code-graph outline (`.py` -> "python"), compared and printed only.
    ("crates/common/src/codegraph/folded.rs", "python"),
    ("crates/common/src/codegraph/parse.rs", "python"),
    // The rule hook matches the first word of a command an agent ran; it reads it, never runs it.
    ("crates/common/src/rule_hook.rs", "npx"),
    // The vendored REA command names node for the craft gateway's argv (`Craft::command` splits
    // it back; the gateway spawns the config command, never this string).
    ("crates/bot/src/vendored.rs", "node"),
];

pub fn run(root: &Path, args: &[String]) -> Result<i32, String> {
    if let Some(a) = args.first() {
        return Err(format!("unknown option {a:?}"));
    }
    let mut files = Vec::new();
    for dir in util::code_roots(root)? {
        files.extend(
            util::walk(&dir)?
                .into_iter()
                .filter(|p| p.extension().is_some_and(|e| e == "rs")),
        );
    }
    let mut hits = Vec::new();
    for file in &files {
        hits.extend(scan(&util::rel(root, file), &util::read(file)?));
    }
    for hit in &hits {
        println!("{hit}");
    }
    if !hits.is_empty() {
        return Ok(1);
    }
    println!("check-runtime ok: {} files", files.len());
    Ok(0)
}

/// Rule hits in one source file, in line order. Test modules are not runtime: no rule applies.
pub fn scan(path: &str, src: &str) -> Vec<String> {
    let tests = test_spans(src);
    let runtime = |line: usize| !tests.iter().any(|span| span.contains(&line));
    let mut hits: Vec<(usize, String)> = Vec::new();
    for (i, line) in src.lines().enumerate() {
        let n = i + 1;
        if !runtime(n) || line.trim_start().starts_with("//") {
            continue;
        }
        if !spawn_allowed(path) && line.contains("Command::new(") {
            let why = "Command::new( outside crates/common/src/process";
            hits.push((n, format!("{path}:{n}: {why}")));
        }
        if !discord_allowed(path) && line.contains("twilight_http") {
            let why = "twilight_http outside crates/bot/src/out";
            hits.push((n, format!("{path}:{n}: {why}")));
        }
        // The owner cannot delete an "Only you can see this" reply.
        if line.contains("EPHEMERAL") {
            hits.push((n, format!("{path}:{n}: ephemeral message flag (banned)")));
        }
    }
    for (line, lit) in string_literals(src) {
        if runtime(line) && is_launcher(&lit) && !ALLOWED.contains(&(path, lit.as_str())) {
            hits.push((
                line,
                format!("{path}:{line}: forbidden runtime literal {lit:?}"),
            ));
        }
    }
    hits.sort_by_key(|(line, _)| *line);
    hits.into_iter().map(|(_, hit)| hit).collect()
}

fn spawn_allowed(path: &str) -> bool {
    path == "crates/common/src/process.rs" || path.starts_with("crates/common/src/process/")
}

/// `bot::out`: the only Discord sender, so the only place that redacts every send.
fn discord_allowed(path: &str) -> bool {
    path == "crates/bot/src/out.rs" || path.starts_with("crates/bot/src/out/")
}

/// 1-based line spans of top-level test modules: a column-0 `#[cfg(test)]` or
/// `#[cfg(all(test, …))]`, any further column-0 attributes, a `mod … {` line, through the first
/// column-0 `}` (rustfmt closes top-level items there). Any other test item stays scanned.
fn test_spans(src: &str) -> Vec<RangeInclusive<usize>> {
    let lines: Vec<&str> = src.lines().map(str::trim_end).collect();
    let mut spans = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        if lines[i] != "#[cfg(test)]" && !lines[i].starts_with("#[cfg(all(test,") {
            i += 1;
            continue;
        }
        let mut j = i + 1;
        while lines.get(j).is_some_and(|l| l.starts_with("#[")) {
            j += 1;
        }
        let opens_mod = lines.get(j).is_some_and(|l| {
            l.ends_with('{')
                && l.split_once("mod ")
                    .is_some_and(|(vis, _)| vis.is_empty() || vis.starts_with("pub"))
        });
        if !opens_mod {
            i = j;
            continue;
        }
        let end = (j + 1..lines.len())
            .find(|&k| lines[k] == "}")
            .unwrap_or(lines.len() - 1);
        spans.push(i + 1..=end + 1);
        i = end + 1;
    }
    spans
}

/// A launcher name, case-insensitive, with an optional `.exe` / `.cmd` suffix.
pub fn is_launcher(lit: &str) -> bool {
    let low = lit.to_ascii_lowercase();
    let stem = low
        .strip_suffix(".exe")
        .or_else(|| low.strip_suffix(".cmd"))
        .unwrap_or(&low);
    LAUNCHERS.contains(&stem)
}

/// Every string literal in Rust source as (start line, raw contents). Skips `//` and nested
/// `/* */` comments, char and byte literals, lifetimes and labels; reads `b"…"`, `c"…"` and raw
/// `r#"…"#` forms. Raw contents: escapes are not decoded.
pub fn string_literals(src: &str) -> Vec<(usize, String)> {
    let s: Vec<char> = src.chars().collect();
    let at = |i: usize| s.get(i).copied();
    let mut out = Vec::new();
    let (mut i, mut line) = (0, 1);
    while i < s.len() {
        let c = s[i];
        if c == '\n' {
            line += 1;
            i += 1;
        } else if c == '/' && at(i + 1) == Some('/') {
            while i < s.len() && s[i] != '\n' {
                i += 1;
            }
        } else if c == '/' && at(i + 1) == Some('*') {
            let mut depth = 0;
            while i < s.len() {
                if s[i] == '/' && at(i + 1) == Some('*') {
                    depth += 1;
                    i += 2;
                } else if s[i] == '*' && at(i + 1) == Some('/') {
                    depth -= 1;
                    i += 2;
                    if depth == 0 {
                        break;
                    }
                } else {
                    line += usize::from(s[i] == '\n');
                    i += 1;
                }
            }
        } else if c == '"' {
            let start = line;
            let (text, end) = cooked(&s, i + 1, &mut line);
            out.push((start, text));
            i = end;
        } else if c == '\'' {
            i = skip_quote(&s, i);
        } else if c.is_alphabetic() || c == '_' {
            let word_start = i;
            while i < s.len() && (s[i].is_alphanumeric() || s[i] == '_') {
                i += 1;
            }
            let word: String = s[word_start..i].iter().collect();
            match (word.as_str(), at(i)) {
                ("b" | "c", Some('"')) => {
                    let start = line;
                    let (text, end) = cooked(&s, i + 1, &mut line);
                    out.push((start, text));
                    i = end;
                }
                ("b", Some('\'')) => i = skip_quote(&s, i),
                ("r" | "br" | "cr", Some('"' | '#')) => {
                    let hashes = s[i..].iter().take_while(|&&h| h == '#').count();
                    // `r#ident` (raw identifier) has no quote: the next pass reads `ident`.
                    if at(i + hashes) == Some('"') {
                        let start = line;
                        let (text, end) = raw(&s, i + hashes + 1, hashes, &mut line);
                        out.push((start, text));
                        i = end;
                    }
                }
                _ => {}
            }
        } else {
            i += 1;
        }
    }
    out
}

/// Body of a `"…"` literal from just after its opening quote: (text, index after closing quote).
fn cooked(s: &[char], mut i: usize, line: &mut usize) -> (String, usize) {
    let start = i;
    while i < s.len() {
        match s[i] {
            '\\' => {
                *line += usize::from(s.get(i + 1) == Some(&'\n'));
                i += 2;
            }
            '"' => return (s[start..i].iter().collect(), i + 1),
            ch => {
                *line += usize::from(ch == '\n');
                i += 1;
            }
        }
    }
    (s[start..].iter().collect(), s.len())
}

/// Body of a raw literal closed by `"` plus `hashes` `#`s: (text, index after the close).
fn raw(s: &[char], mut i: usize, hashes: usize, line: &mut usize) -> (String, usize) {
    let start = i;
    while i < s.len() {
        if s[i] == '"' && (1..=hashes).all(|k| s.get(i + k) == Some(&'#')) {
            return (s[start..i].iter().collect(), i + 1 + hashes);
        }
        *line += usize::from(s[i] == '\n');
        i += 1;
    }
    (s[start..].iter().collect(), s.len())
}

/// Skips the char literal (`'x'`, `'\''`, `'\u{1F600}'`) or the lifetime/label quote at `s[i]`.
fn skip_quote(s: &[char], i: usize) -> usize {
    match (s.get(i + 1), s.get(i + 2)) {
        (Some('\\'), _) => {
            let mut j = i + 3;
            while j < s.len() && s[j] != '\'' && s[j] != '\n' {
                j += 1;
            }
            j + 1
        }
        (Some(c), Some('\'')) if *c != '\n' => i + 3,
        _ => i + 1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lits(src: &str) -> Vec<(usize, String)> {
        string_literals(src)
    }

    #[test]
    fn lexer_reads_every_string_form() {
        let src = "let a = \"x\";\nlet b = b\"y\"; let c = c\"z\";\nlet d = r#\"q \" q\"#;\n\
                   let e = br\"w\"; let f = \"es\\\"c\";\nlet g = \"multi\nline\"; let h = \"after\";";
        let got = lits(src);
        let want = [
            (1, "x"),
            (2, "y"),
            (2, "z"),
            (3, "q \" q"),
            (4, "w"),
            (4, "es\\\"c"),
            (5, "multi\nline"),
            (6, "after"),
        ];
        let got: Vec<(usize, &str)> = got.iter().map(|(l, t)| (*l, t.as_str())).collect();
        assert_eq!(got, want);
    }

    #[test]
    fn lexer_skips_comments_chars_and_lifetimes() {
        let src = "// \"python\"\n/* \"node\" /* \"npm\" */ \"bun\" */\nfn f<'a>(x: &'a str) {}\n\
                   let q = '\"'; let e = '\\''; let u = '\\u{1F600}'; let b = b'\"';\n\
                   'outer: loop { break 'outer; }\nlet r#match = 1; let s = \"kept\"; /// \"uv\"\n";
        let got = lits(src);
        assert_eq!(got, [(6, "kept".to_string())]);
    }

    #[test]
    fn launcher_match_is_exact_with_suffixes() {
        for yes in [
            "python", "Python3", "PY", "node.exe", "npm.cmd", "npx", "bun", "bunx", "uv", "UVX.EXE",
        ] {
            assert!(is_launcher(yes), "{yes}");
        }
        for no in [
            "pyo3",
            "python -m",
            "node_modules",
            "bundle",
            "uv.lock",
            "claude",
            "agy",
            "py.exe.bak",
        ] {
            assert!(!is_launcher(no), "{no}");
        }
    }

    #[test]
    fn scan_flags_spawns_and_launchers_outside_process() {
        let src = "use std::process::Command;\n// Command::new(\"x\")\nlet c = Command::new(\"node\");\n\
                   let ok = \"claude\";\nlet p = \"python.exe\";\n";
        assert_eq!(
            scan("crates/bot/src/x.rs", src),
            [
                "crates/bot/src/x.rs:3: Command::new( outside crates/common/src/process",
                "crates/bot/src/x.rs:3: forbidden runtime literal \"node\"",
                "crates/bot/src/x.rs:5: forbidden runtime literal \"python.exe\"",
            ]
        );
        let spawn = "let c = Command::new(prog);\n";
        assert!(scan("crates/common/src/process.rs", spawn).is_empty());
        assert!(scan("crates/common/src/process/win.rs", spawn).is_empty());
        assert_eq!(scan("src/main.rs", spawn).len(), 1);
        assert_eq!(
            scan("crates/common/src/process.rs", "let n = \"npx\";").len(),
            1
        );
    }

    #[test]
    fn scan_skips_top_level_test_modules_only() {
        let src = "let a = \"node\";\n#[cfg(test)]\nmod tests {\n    let b = \"npx\";\n    \
                   Command::new(\"x\");\n}\n#[cfg(all(test, windows))]\nmod win_tests {\n    \
                   let c = \"uv\";\n}\n#[cfg(test)]\nuse std::fmt;\nconst D: &str = \"py\";\n";
        assert_eq!(
            scan("crates/bot/src/x.rs", src),
            [
                "crates/bot/src/x.rs:1: forbidden runtime literal \"node\"",
                "crates/bot/src/x.rs:13: forbidden runtime literal \"py\"",
            ]
        );
    }

    #[test]
    fn allowlisted_literal_passes_only_in_its_file() {
        let src = "const T: [&str; 2] = [\"python.exe\", \"node.exe\"];\n";
        assert_eq!(
            scan("crates/common/src/process/console.rs", src),
            ["crates/common/src/process/console.rs:1: forbidden runtime literal \"node.exe\""]
        );
        assert_eq!(scan("crates/common/src/process/kill.rs", src).len(), 2);
        // Each data-only pair passes in its own file and nowhere else.
        for (file, lit) in &ALLOWED[1..] {
            let line = format!("let x = \"{lit}\";\n");
            assert!(scan(file, &line).is_empty(), "{file} {lit}");
            assert_eq!(scan("crates/bot/src/other.rs", &line).len(), 1, "{lit}");
        }
    }

    #[test]
    fn scan_keeps_discord_http_in_out_and_bans_ephemeral() {
        let src = "use twilight_http::Client;\n// twilight_http, EPHEMERAL\nlet f = MessageFlags::EPHEMERAL;\n";
        assert_eq!(
            scan("crates/bot/src/cards.rs", src),
            [
                "crates/bot/src/cards.rs:1: twilight_http outside crates/bot/src/out",
                "crates/bot/src/cards.rs:3: ephemeral message flag (banned)",
            ]
        );
        assert_eq!(
            scan("crates/bot/src/out.rs", src),
            ["crates/bot/src/out.rs:3: ephemeral message flag (banned)"]
        );
        assert_eq!(scan("crates/bot/src/out/edit_queue.rs", src).len(), 1);
    }

    #[test]
    fn run_scans_the_code_roots_of_its_root() {
        let root = std::env::temp_dir().join(format!("xtask-runtime-run-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        // Unknown option errors before anything else.
        assert!(run(&root, &["--bogus".to_string()]).is_err());
        // No src dirs at all: zero files scanned, clean.
        assert_eq!(run(&root, &[]).unwrap(), 0);
        // A launcher literal in a crate's src fails the run; a clean one passes.
        let dir = root.join("crates").join("c").join("src");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a.rs");
        std::fs::write(&file, "let p = \"python.exe\";\n").unwrap();
        assert_eq!(run(&root, &[]).unwrap(), 1);
        std::fs::write(&file, "let p = \"interpreter\";\n").unwrap();
        assert_eq!(run(&root, &[]).unwrap(), 0);
        std::fs::remove_dir_all(&root).ok();
    }
}
