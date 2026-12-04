//! `cargo xtask check-config`: every config key read in shipped source is a `config.example.toml`
//! entry, so repair adds it and the example shows its default.
//! Usage: cargo xtask check-config (run by `.githooks/pre-commit`; docs/dev-scripts.md#check-config)
//! Scans the check-silent file set (non-test text of `src/`, `crates/*/src/`, `xtask/src/`):
//! `StrKey::new(` (any key kind) must name a `LEGACY` key by string literal; a listed key must be
//! read as `keys::NAME`. `env::var("NAME")` / `env::var_os("NAME")` with a section prefix of the
//! example (`SAENGHARNESS_`, `HARNESS_`, ...) must be a listed key, or carry `// config-ok: <reason>`
//! on its line or the line above.

use std::collections::BTreeSet;
use std::path::Path;

const EXAMPLE: &str = "config.example.toml";
const ALLOW: &str = "config-ok:";
/// Old names read as a fallback before their listed key; never added to the example.
const LEGACY: [&str; 1] = ["LLAMACPP_URL"];
const KINDS: [&str; 5] = ["StrKey", "BoolKey", "IntKey", "FloatKey", "ListKey"];
const ENV_READS: [&str; 2] = ["env::var(", "env::var_os("];

pub fn run(_root: &Path, args: &[String]) -> Result<i32, String> {
    run_in(Path::new("."), args)
}

fn run_in(cwd: &Path, args: &[String]) -> Result<i32, String> {
    if let [a, ..] = args {
        return Err(format!("unknown option {a:?}"));
    }
    let text = std::fs::read_to_string(cwd.join(EXAMPLE))
        .map_err(|e| format!("cannot read {EXAMPLE}: {e}"))?;
    let example = Example::parse(&text)?;
    let files = crate::check_silent::source_files(cwd)?;
    let mut failures = 0;
    for (path, text) in &files {
        for (line, message) in scan_text(text, &example) {
            println!("{path}:{line}: {message} (docs/dev-scripts.md#check-config)");
            failures += 1;
        }
    }
    if failures > 0 {
        return Ok(1);
    }
    println!(
        "check-config ok: {} files, {} keys",
        files.len(),
        example.names.len()
    );
    Ok(0)
}

/// Generated key names (`KEY`, `SECTION_KEY`, as `crates/common/build.rs` flattens them) and
/// section prefixes (`SECTION_`) of the example.
#[derive(Debug, Default)]
struct Example {
    names: BTreeSet<String>,
    prefixes: BTreeSet<String>,
}

impl Example {
    fn parse(text: &str) -> Result<Self, String> {
        let table: toml::Table = text
            .parse()
            .map_err(|e| format!("{EXAMPLE} does not parse: {e}"))?;
        let mut out = Self::default();
        for (key, value) in &table {
            match value {
                toml::Value::Table(_)
                    if key.starts_with("provider_")
                        || key.starts_with("profile_")
                        || key.starts_with("pricing_") => {}
                toml::Value::Table(section) => {
                    let prefix = format!("{}_", key.to_uppercase());
                    for sub_key in section.keys() {
                        out.names
                            .insert(format!("{prefix}{}", sub_key.to_uppercase()));
                    }
                    out.prefixes.insert(prefix);
                }
                _ => {
                    out.names.insert(key.to_uppercase());
                }
            }
        }
        Ok(out)
    }

    fn has_prefix(&self, name: &str) -> bool {
        self.prefixes.iter().any(|p| name.starts_with(p.as_str()))
    }
}

/// (1-based line, message) per rule break in one file's non-test text.
fn scan_text(text: &str, example: &Example) -> Vec<(usize, String)> {
    let test_cfg = concat!("#[cfg", "(test)]");
    let lines: Vec<&str> = text
        .lines()
        .take_while(|l| !l.trim_start().starts_with(test_cfg))
        .collect();
    let mut hits = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        if line.trim_start().starts_with("//") {
            continue;
        }
        let allowed = line.contains(ALLOW) || (i > 0 && lines[i - 1].contains(ALLOW));
        for kind in KINDS {
            let Some(at) = line.find(&format!("{kind}::new(")) else {
                continue;
            };
            let rest = line[at + kind.len() + 6..]
                .chars()
                .chain(lines[i + 1..].iter().flat_map(|l| l.chars()));
            let message = match literal(rest) {
                None => format!("{kind}::new name is not a string literal; use keys::*"),
                Some(name) if LEGACY.contains(&name.as_str()) => continue,
                Some(name) if example.names.contains(&name) => {
                    format!("{name} is generated; use keys::{name}")
                }
                Some(name) => format!(
                    "config key {name} is not in config.example.toml; add it there with its default"
                ),
            };
            hits.push((i + 1, message));
        }
        for read in ENV_READS {
            let Some(at) = line.find(read) else { continue };
            let Some(name) = literal(line[at + read.len()..].chars()) else {
                continue;
            };
            if allowed || example.names.contains(&name) || !example.has_prefix(&name) {
                continue;
            }
            hits.push((i + 1, format!(
                "env {name} has a config prefix but is not in config.example.toml; add it there, or mark `// {ALLOW} <reason>` if it is not a setting"
            )));
        }
    }
    hits
}

/// The `"NAME"` string literal that `chars` opens with (after whitespace), if any.
fn literal(chars: impl Iterator<Item = char>) -> Option<String> {
    let mut chars = chars.skip_while(|c| c.is_whitespace());
    if chars.next()? != '"' {
        return None;
    }
    let name: String = chars.take_while(|c| *c != '"').collect();
    name.chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_')
        .then_some(name)
        .filter(|n| !n.is_empty())
}

#[cfg(test)]
mod tests {
    #[test]
    fn run_in_rejects_unlisted_keys_and_passes_clean_sources() {
        let tmp = std::env::temp_dir().join(format!("xtask-cc-{}", std::process::id()));
        std::fs::create_dir_all(tmp.join("src")).unwrap();
        std::fs::write(
            tmp.join("config.example.toml"),
            "[saengharness]\nctx = true\n",
        )
        .unwrap();
        std::fs::write(
            tmp.join("src").join("key.rs"),
            "pub const K: StrKey = StrKey::new(\"SAENGHARNESS_NEW\", \"\");\n",
        )
        .unwrap();
        assert_eq!(run_in(&tmp, &[]).unwrap(), 1);
        std::fs::write(tmp.join("src").join("key.rs"), "pub fn f() {}\n").unwrap();
        assert_eq!(run_in(&tmp, &[]).unwrap(), 0);
        assert!(run_in(&tmp, &["--bogus".to_string()]).is_err());
        std::fs::remove_dir_all(&tmp).ok();
    }
    use super::*;

    const EX: &str = "TOP = \"\"\n\n[saengharness]\nctx = true\n\n[harness]\nmodel = \"\"\n\n[provider_box]\nbase_url = \"x\"\n";

    fn lines(text: &str) -> Vec<(usize, String)> {
        scan_text(text, &Example::parse(EX).unwrap())
    }

    #[test]
    fn example_names_and_prefixes_skip_owner_sections() {
        let ex = Example::parse(EX).unwrap();
        assert_eq!(
            ex.names.iter().map(String::as_str).collect::<Vec<_>>(),
            ["HARNESS_MODEL", "SAENGHARNESS_CTX", "TOP"]
        );
        assert_eq!(
            ex.prefixes.iter().map(String::as_str).collect::<Vec<_>>(),
            ["HARNESS_", "SAENGHARNESS_"]
        );
        let bad = Example::parse("[a\n").unwrap_err();
        assert!(bad.contains("does not parse"), "{bad}");
    }

    #[test]
    fn hand_made_keys_must_be_legacy_literals() {
        let text = "const A: StrKey = StrKey::new(\"SAENGHARNESS_NEW\", \"\");\nconst B: BoolKey = BoolKey::new(\"SAENGHARNESS_CTX\", true);\nconst C: StrKey = StrKey::new(\"LLAMACPP_URL\", \"\");\nconst D: IntKey = IntKey::new(\n    NAME,\n    3,\n);\nconst E: StrKey = StrKey::new(\n    \"HARNESS_OTHER\",\n    \"\",\n);\n";
        let got = lines(text);
        let at: Vec<usize> = got.iter().map(|(l, _)| *l).collect();
        assert_eq!(at, [1, 2, 4, 8], "{got:?}");
        assert!(
            got[0]
                .1
                .contains("SAENGHARNESS_NEW is not in config.example.toml")
        );
        assert!(got[1].1.contains("use keys::SAENGHARNESS_CTX"));
        assert!(got[2].1.contains("not a string literal"));
        assert!(
            got[3]
                .1
                .contains("HARNESS_OTHER is not in config.example.toml")
        );
    }

    #[test]
    fn env_reads_with_a_config_prefix_must_be_keys_or_marked() {
        let text = "let a = std::env::var(\"SAENGHARNESS_FOO\");\nlet b = env::var_os(\"HARNESS_MODEL\");\nlet c = std::env::var(\"USERPROFILE\");\n// config-ok: child env, not a setting\nlet d = std::env::var(\"HARNESS_LOG_LEVEL\");\nlet e = env::var(\"SAENGHARNESS_BAR\"); // config-ok: marker\n";
        let got = lines(text);
        assert_eq!(got.len(), 1, "{got:?}");
        assert_eq!(got[0].0, 1);
        assert!(got[0].1.contains("env SAENGHARNESS_FOO"));
    }

    #[test]
    fn comments_and_test_code_are_skipped() {
        let text = "// StrKey::new(\"SAENGHARNESS_NEW\", \"\")\nfn a() {}\n#[cfg(test)]\nmod tests {\n    const K: StrKey = StrKey::new(\"ANY\", \"\");\n}\n";
        assert_eq!(lines(text), []);
    }
}
