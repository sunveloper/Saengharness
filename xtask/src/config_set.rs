//! `cargo xtask config-set`: rewrites ONE `key = value` line of a TOML config in place.
//! Usage: cargo xtask config-set <key> <value> [--section <name>] [--file <path>] [--dry-run]
//! Default file = `<repo>/config.toml` (install.cmd copies it next to the exe). `<value>` is a
//! TOML literal (`200`, `"text"`, `true`). Keeps every other byte: line endings, BOM, indent and
//! a trailing `# comment`. Never prints a value (the file holds secrets). Prints
//! `config-set: [<section>] <key> at <file>:<line> changed|unchanged` (`would change` with
//! `--dry-run`). Exit 0 ok; 2 usage error, missing file, key absent or ambiguous, bad value.
//! docs/dev-scripts.md#config-set.

use crate::util;
use std::path::{Path, PathBuf};

pub fn run(root: &Path, args: &[String]) -> Result<i32, String> {
    let mut pos = Vec::new();
    let (mut section, mut file, mut dry) = (None, root.join("config.toml"), false);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--section" => section = Some(util::value(&mut it, a)?.to_string()),
            "--file" => file = PathBuf::from(util::value(&mut it, a)?),
            "--dry-run" => dry = true,
            _ if a.starts_with("--") => return Err(format!("unknown option {a:?}")),
            _ => pos.push(a.as_str()),
        }
    }
    let [key, value] = pos[..] else {
        return Err(
            "usage: config-set <key> <value> [--section <name>] [--file <path>] [--dry-run]".into(),
        );
    };
    let text = util::read(&file)?;
    let edit = set(&text, section.as_deref(), key, value)?;
    let verb = match (edit.text == text, dry) {
        (true, _) => "unchanged",
        (false, true) => "would change",
        (false, false) => {
            write(&file, &edit.text)?;
            "changed"
        }
    };
    println!(
        "config-set: [{}] {key} at {}:{} {verb}",
        edit.section,
        file.display(),
        edit.line
    );
    Ok(0)
}

/// The rewritten text, the 1-based line and the section of the one line it touched.
#[derive(Debug)]
pub struct Edit {
    pub text: String,
    pub line: usize,
    pub section: String,
}

/// ponytail: line-based, so a `key =` line inside a multi-line string would match too; config
/// files here hold none. Upgrade path: toml_edit.
/// `text` with the value of `key` (in `section`, else the one table holding it) set to `value`.
pub fn set(text: &str, section: Option<&str>, key: &str, value: &str) -> Result<Edit, String> {
    toml::from_str::<toml::Table>(&format!("{key} = {value}")).map_err(|e| {
        format!(
            "{key} = <value> is not valid TOML: {}",
            util::first_line(&e.to_string())
        )
    })?;
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let mut table = String::new();
    let mut hits = Vec::new();
    for (i, raw) in lines.iter().enumerate() {
        let body = raw.trim_start_matches('\u{feff}').trim();
        if let Some(name) = header(body) {
            table = name;
        } else if line_key(body) == Some(key) && section.is_none_or(|s| s == table) {
            hits.push((i, table.clone()));
        }
    }
    let (i, table) = match &hits[..] {
        [one] => one.clone(),
        [] => return Err(format!("{key} not found{}", scope(section))),
        _ => {
            let at: Vec<String> = hits
                .iter()
                .map(|(i, t)| format!("[{t}] line {}", i + 1))
                .collect();
            return Err(format!(
                "{key} is in {}; pick one with --section",
                at.join(", ")
            ));
        }
    };
    let mut out: String = lines[..i].concat();
    out.push_str(&rewrite(lines[i], value));
    out.push_str(&lines[i + 1..].concat());
    Ok(Edit {
        text: out,
        line: i + 1,
        section: table,
    })
}

fn scope(section: Option<&str>) -> String {
    // silent-ok: Option, no section given = empty suffix
    section.map(|s| format!(" in [{s}]")).unwrap_or_default()
}

/// `[name]` / `[[name]]` as `name`.
fn header(body: &str) -> Option<String> {
    let inner = body.strip_prefix('[')?;
    let end = inner.find(']')?;
    Some(inner[..end].trim_matches(['[', ' ']).to_string())
}

/// The bare key of a `key = value` line.
fn line_key(body: &str) -> Option<&str> {
    let (k, _) = body.split_once('=')?;
    let k = k.trim();
    (!k.is_empty() && !k.starts_with('#')).then_some(k)
}

/// `raw` with its value replaced; indent, `key =` spacing, trailing comment and EOL kept.
fn rewrite(raw: &str, value: &str) -> String {
    let eol_at = raw.trim_end_matches(['\r', '\n']).len();
    let (line, eol) = raw.split_at(eol_at);
    let eq = line.find('=').expect("line_key matched an `=`");
    let (head, rest) = line.split_at(eq + 1);
    let pad = &rest[..rest.len() - rest.trim_start().len()];
    let comment = comment_of(rest.trim_start()).map(|c| format!(" {c}"));
    // silent-ok: Option, a line without a comment keeps none
    let comment = comment.unwrap_or_default();
    format!("{head}{pad}{value}{comment}{eol}")
}

/// The `# ...` tail of a value, skipping `#` inside a quoted string.
fn comment_of(value: &str) -> Option<&str> {
    let mut quote = None;
    let mut prev = ' ';
    for (i, c) in value.char_indices() {
        match (quote, c) {
            (None, '"' | '\'') => quote = Some(c),
            (Some(q), _) if c == q && !(q == '"' && prev == '\\') => quote = None,
            (None, '#') => return Some(&value[i..]),
            _ => {}
        }
        prev = c;
    }
    None
}

/// Write through a sibling temp file + rename, so a crash never leaves half a config.
fn write(file: &Path, text: &str) -> Result<(), String> {
    let tmp = file.with_extension("toml.config-set.tmp");
    std::fs::write(&tmp, text).map_err(|e| format!("write {}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, file).map_err(|e| format!("replace {}: {e}", file.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOC: &str = "\u{feff}# top\r\n[saengharness]\r\n  goal_continuations = 30 # turns\r\ntoken = \"s#cret\"\r\n\r\n[other]\r\ntoken = \"x\"\r\nlast=1";

    #[test]
    fn only_the_named_line_changes_and_its_layout_stays() {
        let e = set(DOC, None, "goal_continuations", "200").unwrap();
        assert_eq!((e.line, e.section.as_str()), (3, "saengharness"));
        assert_eq!(
            e.text,
            DOC.replace(
                "goal_continuations = 30 # turns",
                "goal_continuations = 200 # turns"
            )
        );
        let e = set(DOC, None, "last", "2").unwrap();
        assert!(
            e.text.ends_with("\r\nlast=2"),
            "no EOL on the last line: {:?}",
            e.text
        );
    }

    #[test]
    fn a_key_in_two_tables_needs_section_and_a_hash_in_a_string_is_not_a_comment() {
        let err = set(DOC, None, "token", "\"y\"").unwrap_err();
        assert_eq!(
            err,
            "token is in [saengharness] line 4, [other] line 7; pick one with --section"
        );
        assert!(!err.contains("cret"), "never echoes a value");
        let e = set(DOC, Some("saengharness"), "token", "\"y\"").unwrap();
        assert!(
            e.text
                .contains("\r\ntoken = \"y\"\r\n\r\n[other]\r\ntoken = \"x\""),
            "{:?}",
            e.text
        );
        assert_eq!(comment_of("\"a\\\"#b\" # c"), Some("# c"));
    }

    #[test]
    fn absent_key_or_bad_value_is_refused() {
        assert_eq!(set(DOC, None, "nope", "1").unwrap_err(), "nope not found");
        assert_eq!(
            set(DOC, Some("other"), "goal_continuations", "1").unwrap_err(),
            "goal_continuations not found in [other]"
        );
        assert!(
            set(DOC, None, "last", "two words")
                .unwrap_err()
                .starts_with("last = <value> is not valid TOML")
        );
    }

    #[test]
    fn run_writes_once_dry_run_writes_nothing_and_options_are_checked() {
        let dir = std::env::temp_dir().join(format!("xtask-config-set-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("config.toml");
        std::fs::write(&file, DOC).unwrap();
        let args = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let f = file.to_str().unwrap();
        assert_eq!(
            run(&dir, &args(&["last", "5", "--dry-run", "--file", f])),
            Ok(0)
        );
        assert_eq!(std::fs::read_to_string(&file).unwrap(), DOC);
        assert_eq!(
            run(&dir, &args(&["last", "5"])),
            Ok(0),
            "default file = <root>/config.toml"
        );
        assert!(std::fs::read_to_string(&file).unwrap().ends_with("last=5"));
        assert_eq!(
            run(&dir, &args(&["last", "5", "--section", "other"])),
            Ok(0),
            "unchanged"
        );
        assert!(
            run(&dir, &args(&["last"]))
                .unwrap_err()
                .starts_with("usage:")
        );
        assert_eq!(
            run(&dir, &args(&["--bogus"])).unwrap_err(),
            "unknown option \"--bogus\""
        );
        assert!(run(&dir, &args(&["a", "1", "--file", "missing.toml"])).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
