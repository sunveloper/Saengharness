// From Codebuff (Apache-2.0), translated to Rust and modified; see docs/third-party-notices.md.
//! Skills: `<dir>/<name>/SKILL.md` with `name` + `description` frontmatter, listed in the `skill`
//! tool description.
//! Rules: docs/harness.md#skills.

use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skill {
    pub name: String,
    pub description: String,
    /// `disable-model-invocation: true`: loadable by name, not listed.
    pub manual_only: bool,
    pub path: PathBuf,
}

const MAX_DESCRIPTION: usize = 1024;

/// Extra skill dirs the bot passes (`<data>/skills`, `<data>/skills-embedded`), joined with the
/// OS path separator; lowest precedence, a later entry overrides an earlier one.
pub const EXTRA_DIRS_ENV: &str = "SAENGHARNESS_SKILL_DIRS";

/// The dirs named by [`EXTRA_DIRS_ENV`]; unset = none.
pub fn extra_dirs() -> Vec<PathBuf> {
    std::env::var_os(EXTRA_DIRS_ENV)
        .map(|v| {
            std::env::split_paths(&v)
                .filter(|p| !p.as_os_str().is_empty())
                .collect()
        })
        .unwrap_or_default() // silent-ok: env unset = no extra dirs, not an error
}

/// Every skill dir, lowest precedence first: the extra dirs, then `~/.claude/skills`,
/// `~/.agents/skills`, `<cwd>/.claude/skills`, `<cwd>/.agents/skills`.
pub fn roots(cwd: &Path, home: Option<&Path>, extra: &[PathBuf]) -> Vec<PathBuf> {
    let user = home.into_iter().chain([cwd]);
    extra
        .iter()
        .cloned()
        .chain(user.flat_map(|r| [r.join(".claude/skills"), r.join(".agents/skills")]))
        .collect()
}

/// [`load_from`] over [`roots`] with the env's [`extra_dirs`].
pub fn load(cwd: &Path, home: Option<&Path>) -> Vec<Skill> {
    load_from(&roots(cwd, home, &extra_dirs()))
}

/// Skills from `dirs`; a later dir overrides an earlier one by name. Sorted by name.
pub fn load_from(dirs: &[PathBuf]) -> Vec<Skill> {
    let mut found: Vec<Skill> = Vec::new();
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Some(skill) = read_skill(&entry.path()) else {
                continue;
            };
            found.retain(|s| s.name != skill.name);
            found.push(skill);
        }
    }
    found.sort_by(|a, b| a.name.cmp(&b.name));
    found
}

/// `<dir>/SKILL.md` when its folder name is valid and matches the frontmatter `name`.
pub fn read_skill(dir: &Path) -> Option<Skill> {
    let name = dir.file_name()?.to_str()?;
    if !valid_name(name) {
        return None;
    }
    let path = dir.join("SKILL.md");
    let text = std::fs::read_to_string(&path).ok()?; // silent-ok: a dir without a readable SKILL.md is not a skill; callers skip None
    let fields = frontmatter(&text)?;
    let get = |key: &str| {
        fields
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    };
    let description = get("description").filter(|d| !d.is_empty())?;
    if get("name") != Some(name) {
        return None;
    }
    // A `!learn` draft waits for the owner's `!skill approve` (docs/learning.md).
    if get("status").is_some_and(|s| s.eq_ignore_ascii_case("draft")) {
        return None;
    }
    // YAML boolean; any other value fails the schema, skill skipped.
    let manual_only = match get("disable-model-invocation") {
        None | Some("false" | "False" | "FALSE") => false,
        Some("true" | "True" | "TRUE") => true,
        Some(_) => return None,
    };
    Some(Skill {
        name: name.into(),
        description: description.chars().take(MAX_DESCRIPTION).collect(),
        manual_only,
        path,
    })
}

/// The `assets/skills/<name>/SKILL.md` texts a role row (`roles::RoleSpec` `active`/`listed`)
/// names, each role's own method skill `role-<id>` and the specialty skills
/// `specialty-<name>` (ROADMAP D15/D17); only those (a role gets nothing else from here).
const EMBEDDED: [(&str, &str); 17] = [
    (
        "caveman",
        include_str!("../../../assets/skills/caveman/SKILL.md"),
    ),
    (
        "caveman-commit",
        include_str!("../../../assets/skills/caveman-commit/SKILL.md"),
    ),
    (
        "caveman-review",
        include_str!("../../../assets/skills/caveman-review/SKILL.md"),
    ),
    (
        "converge",
        include_str!("../../../assets/skills/converge/SKILL.md"),
    ),
    (
        "ponytail",
        include_str!("../../../assets/skills/ponytail/SKILL.md"),
    ),
    (
        "scrutinize",
        include_str!("../../../assets/skills/scrutinize/SKILL.md"),
    ),
    ("spec", include_str!("../../../assets/skills/spec/SKILL.md")),
    (
        "superpowers",
        include_str!("../../../assets/skills/superpowers/SKILL.md"),
    ),
    (
        "role-orchestrator",
        include_str!("../../../assets/skills/role-orchestrator/SKILL.md"),
    ),
    (
        "role-scout",
        include_str!("../../../assets/skills/role-scout/SKILL.md"),
    ),
    (
        "role-coder",
        include_str!("../../../assets/skills/role-coder/SKILL.md"),
    ),
    (
        "role-reviewer",
        include_str!("../../../assets/skills/role-reviewer/SKILL.md"),
    ),
    (
        "role-writer",
        include_str!("../../../assets/skills/role-writer/SKILL.md"),
    ),
    (
        "specialty-backend",
        include_str!("../../../assets/skills/specialty-backend/SKILL.md"),
    ),
    (
        "specialty-frontend",
        include_str!("../../../assets/skills/specialty-frontend/SKILL.md"),
    ),
    (
        "specialty-infra",
        include_str!("../../../assets/skills/specialty-infra/SKILL.md"),
    ),
    (
        "specialty-data",
        include_str!("../../../assets/skills/specialty-data/SKILL.md"),
    ),
];

/// The embedded SKILL.md of `name`, CRLF read as LF (a Windows checkout embeds CRLF); `None` =
/// not embedded.
pub fn embedded(name: &str) -> Option<String> {
    EMBEDDED
        .iter()
        .find(|(n, _)| *n == name)
        .map(|(_, text)| text.replace("\r\n", "\n"))
}

/// [`Skill`] + content of the embedded `name` (`path` = `embedded/<name>/SKILL.md`, never read);
/// `None` = not embedded or its frontmatter fails [`frontmatter`].
pub fn embedded_skill(name: &str) -> Option<(Skill, String)> {
    let text = embedded(name)?;
    let fields = frontmatter(&text)?;
    let get = |key: &str| {
        fields
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.clone())
    };
    let skill = Skill {
        name: name.into(),
        description: get("description")?.chars().take(MAX_DESCRIPTION).collect(),
        manual_only: get("disable-model-invocation")
            .is_some_and(|v| v.eq_ignore_ascii_case("true")),
        path: PathBuf::from("embedded").join(name).join("SKILL.md"),
    };
    Some((skill, text))
}

/// `text` without its leading `---` frontmatter block, trimmed; no block = `text` trimmed.
pub fn body(text: &str) -> &str {
    let Some(rest) = text.strip_prefix("---\n") else {
        return text.trim(); // silent-ok: no frontmatter = the whole text is the body
    };
    match rest.find("\n---") {
        Some(end) => {
            let after = &rest[end + 4..];
            after.split_once('\n').map_or("", |(_, b)| b).trim()
        }
        None => text.trim(),
    }
}

/// `^[a-z0-9]+(-[a-z0-9]+)*$`, max 64.
pub fn valid_name(name: &str) -> bool {
    name.len() <= 64
        && name.split('-').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        })
}

/// Top-level `key: value` pairs of a leading `---` block: quotes stripped, indented lines folded
/// into the previous key (`|` keeps newlines). ponytail: no full YAML; nested maps
/// (`metadata:`) fold into one ignored string. Upgrade: a YAML crate if a skill needs more.
pub fn frontmatter(text: &str) -> Option<Vec<(String, String)>> {
    let mut lines = text.lines();
    if lines.next()?.trim_end() != "---" {
        return None;
    }
    let mut fields: Vec<(String, String, bool)> = Vec::new();
    for line in lines {
        if line.trim_end() == "---" {
            let fields: Vec<_> = fields
                .into_iter()
                .map(|(k, v, _)| (k, unquote(v.trim()).to_string()))
                .collect();
            return (!fields.is_empty()).then_some(fields);
        }
        if line.starts_with([' ', '\t']) {
            if let Some((_, value, literal)) = fields.last_mut() {
                let sep = if *literal { "\n" } else { " " };
                if !value.is_empty() {
                    value.push_str(sep);
                }
                value.push_str(line.trim());
            }
        } else if let Some((key, value)) = line.split_once(':') {
            let value = value.trim();
            let block = matches!(value, ">" | ">-" | "|" | "|-");
            let literal = value.starts_with('|');
            let value = if block { "" } else { value };
            fields.push((key.trim().into(), value.into(), literal));
        }
    }
    None
}

fn unquote(value: &str) -> &str {
    for q in ['"', '\''] {
        if let Some(inner) = value.strip_prefix(q).and_then(|v| v.strip_suffix(q)) {
            return inner;
        }
    }
    value
}

/// Listing cut for one `<description>`; the full text comes back through `query` or a load.
const LISTED_DESCRIPTION: usize = 160;

/// Score of an exact (or `-`/space folded) name match: above any token overlap.
const EXACT_SCORE: u32 = 1_000;

/// `(name, score)` of `skills` (`(name, description)`) matching `query`, best first: an exact
/// name (also with `-`/whitespace folded) on top, then query tokens found in the name (x3) plus
/// in the description (x1); ties by name; score 0 dropped. Copy of the bot's `skill_hint::rank`
/// (the bot does not depend on harness; docs/designs/skill-import-and-hint.md).
pub fn rank(query: &str, skills: &[(String, String)]) -> Vec<(String, u32)> {
    let fold = |s: &str| -> String {
        s.chars()
            .filter(|c| *c != '-' && !c.is_whitespace())
            .flat_map(char::to_lowercase)
            .collect()
    };
    let tokens = |s: &str| -> Vec<String> {
        s.split(|c: char| !c.is_alphanumeric())
            .filter(|t| !t.is_empty())
            .map(str::to_lowercase)
            .collect()
    };
    let folded = fold(query);
    let mut wanted = tokens(query);
    wanted.sort();
    wanted.dedup();
    let mut ranked: Vec<(String, u32)> = skills
        .iter()
        .filter_map(|(name, description)| {
            let score = if !folded.is_empty() && fold(name) == folded {
                EXACT_SCORE
            } else {
                let (n, d) = (tokens(name), tokens(description));
                wanted
                    .iter()
                    .map(|t| 3 * u32::from(n.contains(t)) + u32::from(d.contains(t)))
                    .sum()
            };
            (score > 0).then(|| (name.clone(), score))
        })
        .collect();
    ranked.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    ranked
}

/// The `{{AVAILABLE_SKILLS}}` text of the `skill` tool description; each description cut to
/// [`LISTED_DESCRIPTION`] chars (`...` marks a cut).
pub fn available_xml(skills: &[Skill]) -> String {
    let listed: Vec<_> = skills.iter().filter(|s| !s.manual_only).collect();
    if listed.is_empty() {
        return "There are no skills available. Do not use this tool because there are no skills to load.".into();
    }
    let items: String = listed
        .iter()
        .map(|s| {
            format!(
                "  <skill>\n    <name>{}</name>\n    <description>{}</description>\n  </skill>\n",
                escape(&s.name),
                escape(&cut(&s.description))
            )
        })
        .collect();
    format!("<available_skills>\n{items}</available_skills>")
}

fn cut(text: &str) -> String {
    if text.chars().count() <= LISTED_DESCRIPTION {
        return text.to_owned();
    }
    let head: String = text.chars().take(LISTED_DESCRIPTION - 3).collect();
    format!("{head}...")
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}
