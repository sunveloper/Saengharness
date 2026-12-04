//! `cargo xtask changes`: what is uncommitted, grouped, plus the repo rules it may break.
//! Usage: cargo xtask changes
//! Prints `<group> (<n>): <names>` per group (`crates/<n>`, top dir, or `(root)`), then `⚠ `
//! warnings: code changed without a docs/ page or README.md, config.example.toml changed,
//! xtask/ changed without docs/dev-scripts.md; then `⚠⚠ SECRET staged in <file>:<line>: key <k>`
//! per staged `config*.toml` line with a secret-looking value (never the value). Always exit 0,
//! 2 when git fails.

use crate::util;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

const SHOWN: usize = 8;
const CODE_DIRS: [&str; 4] = ["crates/", "src/", "xtask/", "tests/"];
const SECRET_WORDS: [&str; 5] = ["TOKEN", "KEY", "SECRET", "PASSWORD", "WEBHOOK"];
const PLACEHOLDERS: [&str; 10] = [
    "your",
    "changeme",
    "change-me",
    "change_me",
    "replace",
    "example",
    "placeholder",
    "todo",
    "...",
    "xxx",
];

pub fn run(root: &Path, args: &[String]) -> Result<i32, String> {
    if let Some(a) = args.first() {
        return Err(format!("unknown option {a:?}"));
    }
    let paths = util::changed_paths(root)?;
    if paths.is_empty() {
        println!("no uncommitted changes");
    }
    for line in groups(&paths) {
        println!("{line}");
    }
    for warning in warnings(&paths) {
        println!("⚠ {warning}");
    }
    let staged = util::git(
        root,
        &[
            "diff",
            "--cached",
            "--name-only",
            "-z",
            "--diff-filter=ACMR",
        ],
    )?;
    for path in staged.split('\0').filter(|p| is_config(p)) {
        let spec = format!(":{path}");
        let text = util::git(root, &["show", spec.as_str()])?;
        for (line, what) in secret_lines(&text) {
            println!(
                "⚠⚠ SECRET staged in {path}:{line}: {what} — unstage it, never commit a secret"
            );
        }
    }
    Ok(0)
}

/// `<group> (<n>): a, b, …` per group: `crates/<n>`, the top dir, or `(root)`; names relative to
/// the group, at most 8 then `+<n> more`.
pub fn groups(paths: &[String]) -> Vec<String> {
    let mut groups: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for path in paths {
        let path = path.replace('\\', "/");
        let (group, name) = match path.strip_prefix("crates/").and_then(|r| r.split_once('/')) {
            Some((name, rest)) => (format!("crates/{name}"), rest.to_string()),
            None => match path.split_once('/') {
                Some((dir, rest)) => (dir.to_string(), rest.to_string()),
                None => ("(root)".to_string(), path.clone()),
            },
        };
        groups.entry(group).or_default().insert(name);
    }
    groups
        .into_iter()
        .map(|(group, names)| {
            let mut shown = names.iter().take(SHOWN).cloned().collect::<Vec<_>>();
            if names.len() > SHOWN {
                shown.push(format!("+{} more", names.len() - SHOWN));
            }
            format!("{group} ({}): {}", names.len(), shown.join(", "))
        })
        .collect()
}

/// changes.py's rules for this repo: docs ship with code, the gitignored configs follow
/// config.example.toml, xtask tasks are documented in docs/dev-scripts.md.
pub fn warnings(paths: &[String]) -> Vec<&'static str> {
    let paths: Vec<String> = paths.iter().map(|p| p.replace('\\', "/")).collect();
    let touched = |file: &str| paths.iter().any(|p| p == file);
    let under = |dir: &str| paths.iter().any(|p| p.starts_with(dir));
    let mut out = Vec::new();
    if CODE_DIRS.iter().any(|d| under(d)) && !under("docs/") && !touched("README.md") {
        out.push(
            "code changed but no docs/ page or README.md touched — docs ship in the same change",
        );
    }
    if touched("config.example.toml") {
        out.push(
            "config.example.toml changed — update config.toml and .dev/config.toml too \
             (gitignored, never staged)",
        );
    }
    if under("xtask/") && !touched("docs/dev-scripts.md") {
        out.push(
            "xtask/ changed but docs/dev-scripts.md not touched — document usage, options, output \
             and exit code",
        );
    }
    out
}

/// `config*.toml` in any directory.
fn is_config(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    name.starts_with("config") && name.ends_with(".toml")
}

/// Secret-looking lines of a TOML text as (line, `key <section.key>`), never the value: a key
/// containing TOKEN, KEY, SECRET, PASSWORD or WEBHOOK with a quoted non-placeholder value, or any
/// line holding a Discord webhook URL, a Discord bot token or an `sk-` key (comments included).
pub fn secret_lines(text: &str) -> Vec<(usize, String)> {
    let mut hits = Vec::new();
    let mut section = String::new();
    for (i, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.starts_with('[') && !line.contains('=') {
            let inner = line.trim_start_matches('[').split(']').next().unwrap_or("");
            section = inner.trim().to_string();
            continue;
        }
        let shaped = has_webhook(line) || has_bot_token(line) || has_sk_key(line);
        let entry = if line.starts_with('#') {
            None
        } else {
            line.split_once('=')
        };
        match entry {
            Some((key, value)) => {
                let key = key.trim();
                let last = key.rsplit('.').next().unwrap_or(key);
                let last = last.trim().trim_matches(['"', '\'']).to_uppercase();
                let named = SECRET_WORDS.iter().any(|w| last.contains(w))
                    && quoted(value).is_some_and(|v| !placeholder(v));
                if shaped || named {
                    let path = match section.as_str() {
                        "" => key.to_string(),
                        s => format!("{s}.{key}"),
                    };
                    hits.push((i + 1, format!("key {path}")));
                }
            }
            None if shaped => hits.push((i + 1, "secret-shaped text outside a key".to_string())),
            None => {}
        }
    }
    hits
}

/// The content of a one-line `"…"` or `'…'` TOML string; None for other values.
fn quoted(value: &str) -> Option<&str> {
    let value = value.trim_start();
    if value.starts_with("\"\"\"") || value.starts_with("'''") {
        return None;
    }
    let quote = value.chars().next().filter(|c| *c == '"' || *c == '\'')?;
    let body = &value[1..];
    let mut escaped = false;
    for (i, c) in body.char_indices() {
        match c {
            _ if escaped => escaped = false,
            '\\' if quote == '"' => escaped = true,
            c if c == quote => return Some(&body[..i]),
            _ => {}
        }
    }
    Some(body)
}

/// Empty, `<…>`, one repeated char, or a template word such as `your` / `changeme` / `...`.
fn placeholder(value: &str) -> bool {
    let v = value.trim().to_lowercase();
    let mut chars = v.chars();
    let first = chars.next();
    first.is_none()
        || chars.all(|c| Some(c) == first)
        || (v.contains('<') && v.contains('>'))
        || PLACEHOLDERS.iter().any(|p| v.contains(p))
}

fn token_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
}

/// `discord[app].com/api/[v<n>/]webhooks/<digits>/<token…>`.
fn has_webhook(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.match_indices("discord").any(|(i, _)| {
        let rest = &lower[i + "discord".len()..];
        let Some(mut rest) = rest
            .strip_prefix(".com/api/")
            .or_else(|| rest.strip_prefix("app.com/api/"))
        else {
            return false;
        };
        if let Some(version) = rest.strip_prefix('v') {
            let digits = version.bytes().take_while(u8::is_ascii_digit).count();
            match version[digits..].strip_prefix('/') {
                Some(after) if digits > 0 => rest = after,
                _ => return false,
            }
        }
        let Some(id) = rest.strip_prefix("webhooks/") else {
            return false;
        };
        let digits = id.bytes().take_while(u8::is_ascii_digit).count();
        digits > 0
            && id[digits..]
                .strip_prefix('/')
                .is_some_and(|token| token.bytes().next().is_some_and(token_byte))
    })
}

/// Discord bot token shape: base64url parts `<23-28>.<6-7>.<27+>` chars.
fn has_bot_token(text: &str) -> bool {
    text.split(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.')))
        .any(|run| {
            let lengths: Vec<usize> = run.split('.').map(str::len).collect();
            lengths
                .windows(3)
                .any(|w| (23..=28).contains(&w[0]) && (6..=7).contains(&w[1]) && w[2] >= 27)
        })
}

/// `sk-` at a word start followed by 20+ token chars (OpenAI / Anthropic style keys).
fn has_sk_key(text: &str) -> bool {
    text.match_indices("sk-").any(|(i, _)| {
        let starts_word = text[..i]
            .chars()
            .next_back()
            .is_none_or(|c| !(c.is_ascii_alphanumeric() || c == '_'));
        starts_word && text[i + 3..].bytes().take_while(|&b| token_byte(b)).count() >= 20
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn groups_split_crates_dirs_and_root_files() {
        let mut paths = strings(&[
            "crates/bot/src/a.rs",
            "crates/bot/Cargo.toml",
            "docs/config.md",
            "README.md",
        ]);
        paths.extend((1..=9).map(|n| format!("tests/t{n}.rs")));
        assert_eq!(
            groups(&paths),
            [
                "(root) (1): README.md",
                "crates/bot (2): Cargo.toml, src/a.rs",
                "docs (1): config.md",
                "tests (9): t1.rs, t2.rs, t3.rs, t4.rs, t5.rs, t6.rs, t7.rs, t8.rs, +1 more",
            ]
        );
        assert!(groups(&[]).is_empty());
    }

    #[test]
    fn warnings_follow_the_changes_rules() {
        let code =
            "code changed but no docs/ page or README.md touched — docs ship in the same change";
        let xtask = "xtask/ changed but docs/dev-scripts.md not touched — document usage, options, \
                     output and exit code";
        assert_eq!(warnings(&strings(&["crates/bot/src/a.rs"])), [code]);
        assert!(warnings(&strings(&["src/main.rs", "docs/a.md"])).is_empty());
        assert!(warnings(&strings(&["tests\\e2e.rs", "README.md"])).is_empty());
        assert_eq!(warnings(&strings(&["xtask/src/main.rs"])), [code, xtask]);
        assert!(warnings(&strings(&["xtask/src/main.rs", "docs/dev-scripts.md"])).is_empty());
        let config = warnings(&strings(&["config.example.toml"]));
        assert_eq!(config.len(), 1);
        assert!(config[0].starts_with("config.example.toml changed"));
        assert!(warnings(&strings(&["TODO.md", "assets/x.png"])).is_empty());
    }

    #[test]
    fn only_config_toml_files_are_scanned() {
        assert!(is_config("config.example.toml"));
        assert!(is_config(".dev/config.toml"));
        assert!(is_config("config.local.toml"));
        assert!(!is_config("Cargo.toml"));
        assert!(!is_config("config.rs"));
    }

    #[test]
    fn secret_lines_name_the_key_never_the_value() {
        // Fake secrets are assembled at runtime so no secret-shaped literal sits in the source.
        let bot = format!("{}.{}.{}", "M".repeat(24), "G".repeat(6), "x".repeat(27));
        let hook = format!(
            "https://discord.com/api/v10/webhooks/{}/{}",
            "1".repeat(18),
            "a".repeat(68)
        );
        let sk = format!("sk-{}", "A1".repeat(12));
        let text = format!(
            "# comment\n[discord]\ntoken = \"<bot token>\"\napp_id = \"1234\"\napi_key = \"\"\n\
             password = \"changeme\"\nwebhook = \"s3cr3t-value-9\"\nmax_tokens = 4096\r\n\
             [llm.openai]\nurl = \"https://discord.com/api/webhooks/<id>/<token>\"\n\
             key = '{sk}'\nnote = \"{hook}\"\n# old = \"{bot}\"\nhotkey = \"xxxx\"\n\
             [[backends]]\nname = \"{bot}\" # trailing\n"
        );
        let hits = secret_lines(&text);
        assert_eq!(
            hits,
            [
                (7, "key discord.webhook".to_string()),
                (11, "key llm.openai.key".to_string()),
                (12, "key llm.openai.note".to_string()),
                (13, "secret-shaped text outside a key".to_string()),
                (16, "key backends.name".to_string()),
            ]
        );
        for secret in [&bot, &hook, &sk, &"s3cr3t-value-9".to_string()] {
            assert!(hits.iter().all(|(_, what)| !what.contains(secret.as_str())));
        }
    }

    #[test]
    fn secret_shapes_need_their_full_form() {
        assert!(!has_webhook("https://discord.com/api/webhooks/abc/def"));
        assert!(!has_webhook("https://discord.com/api/webhooks/123"));
        assert!(has_webhook("discordapp.com/api/webhooks/9/x"));
        assert!(!has_sk_key(&format!("task-{}", "a".repeat(30))));
        assert!(!has_sk_key("sk-short"));
        let parts = |a: usize, b: usize, c: usize| {
            format!("{}.{}.{}", "a".repeat(a), "b".repeat(b), "c".repeat(c))
        };
        assert!(has_bot_token(&parts(26, 6, 38)));
        assert!(!has_bot_token(&parts(22, 6, 38)));
        assert!(!has_bot_token(&parts(24, 8, 38)));
        assert!(!has_bot_token(&parts(24, 6, 26)));
        assert_eq!(quoted(r#" "a\"b" # c"#), Some(r#"a\"b"#));
        assert_eq!(quoted(" 'x' "), Some("x"));
        assert_eq!(quoted(" 42"), None);
        assert_eq!(quoted(r#" """multi"#), None);
        assert!(placeholder(" ") && placeholder("****") && placeholder("<x>"));
        assert!(placeholder("your-token-here") && placeholder("REPLACE_ME"));
        assert!(!placeholder("s3cr3t-value-9"));
    }

    #[test]
    fn run_groups_prints_and_scans_staged_configs() {
        let root = std::env::temp_dir().join(format!("xtask-changes-run-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        // Outside a git repo the status fails: setup error.
        assert!(run(&root, &[]).is_err());
        assert!(util::git(&root, &["init", "-q"]).is_ok());
        assert!(util::git(&root, &["config", "user.name", "t"]).is_ok());
        assert!(util::git(&root, &["config", "user.email", "t@t.invalid"]).is_ok());
        std::fs::write(root.join("README.md"), "read\n").unwrap();
        assert!(util::git(&root, &["add", "."]).is_ok());
        assert!(util::git(&root, &["commit", "-q", "-m", "seed"]).is_ok());
        // An unstaged code change with no docs (warning) and a staged secret config.
        std::fs::create_dir_all(root.join("crates").join("bot").join("src")).unwrap();
        std::fs::write(root.join("crates/bot/src/a.rs"), "pub fn f() {}\n").unwrap();
        std::fs::write(root.join("config.toml"), "[discord]\nwebhook = \"hook\"\n").unwrap();
        assert!(util::git(&root, &["add", "config.toml"]).is_ok());
        // Unknown option errors before anything else.
        assert!(run(&root, &["--bogus".to_string()]).is_err());
        assert_eq!(run(&root, &[]).unwrap(), 0);
        std::fs::remove_dir_all(&root).ok();
    }
}
