//! Skill hint (docs/skill-hint.md): an owner turn that asks to use or find a skill
//! (`use skill x`, `find a skill for y`, the Thai forms) gets an English `[Skill hint]` block in
//! front of its prompt naming the matching local skills and the exact call that loads one.
//! Local library only; never searches online.

use std::sync::LazyLock;

use regex::Regex;

use crate::backends::ANVIL;
use crate::dispatch::TurnKind;
use crate::model_resolve::CLAUDE;

/// First line of every hint; the block ends at the first blank line.
pub const HEADER: &str = "[Skill hint]";

/// Most skills a fuzzy hint lists.
const TOP: usize = 5;
/// Longest description a listed skill shows, in chars.
const DESCRIPTION_MAX: usize = 120;
/// Score of an exact (or `-`/space folded) name match: above any token overlap.
const EXACT_SCORE: u32 = 1_000;
/// Suffix `skills::Library::list` puts on a draft's description.
const DRAFT_MARK: &str = "⏳ draft";

// lang-ok: matches the owner's Thai trigger words, never Discord text
static TRIGGER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        // lang-ok: matches the owner's Thai trigger words, never Discord text
        r"(?i)(?:(ใช้|หา)\s*(?:สกิล|ทักษะ|skill)|\b(use)\s+(?:the\s+)?skill\b|\b(find)\s+(?:a\s+)?skill\b|\b(search)\s+skills?\b)",
    )
    .expect("skill hint trigger regex")
});

/// What the owner asked for: `query` = the text after the trigger (first line, trimmed of
/// spaces, quotes and `:`); `find` = a search verb (`find`, `search`, the Thai one).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ask {
    pub query: String,
    pub find: bool,
}

/// The hint for one turn plus its log facts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hint {
    pub text: String,
    pub matched: usize,
    pub exact: bool,
    pub query: String,
}

/// The owner's skill ask in `owner_text`; `None` = no trigger.
pub fn trigger(owner_text: &str) -> Option<Ask> {
    let caps = TRIGGER.captures(owner_text)?;
    let verb = (1..=4).find_map(|i| caps.get(i))?.as_str().to_lowercase();
    let rest = &owner_text[caps.get(0)?.end()..];
    // silent-ok: no text after the trigger reads as an empty query
    let line = rest.lines().next().unwrap_or_default();
    let query = line
        .trim_matches(|c: char| c.is_whitespace() || matches!(c, '`' | '"' | '\'' | ':'))
        .to_owned();
    // lang-ok: the Thai search verb of the trigger regex
    let find = matches!(verb.as_str(), "หา" | "find" | "search");
    Some(Ask { query, find })
}

/// `(name, score)` of `skills` matching `query`, best first: an exact name (also with
/// `-`/whitespace folded) on top, then query tokens found in the name (x3) plus in the
/// description (x1); ties by name; score 0 dropped. Copy of `harness::skills::rank` (the bot
/// does not depend on harness).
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

/// How `backend` loads skill `name`; `None` = a backend with no skill tool the hint can name.
fn call(backend: &str, name: &str) -> Option<String> {
    match backend {
        ANVIL => Some(format!("skill {{\"name\": \"{name}\"}}")),
        CLAUDE => Some(format!("the Skill tool with skill \"{name}\"")),
        _ => None,
    }
}

/// The `[Skill hint]` block for one turn: owner turns only, a trigger with a non-empty query,
/// a backend with a skill tool. `skills` = `Library::list()` (drafts and `role-*`/`specialty-*`
/// are dropped here).
pub fn for_turn(
    kind: TurnKind,
    owner_text: &str,
    skills: &[(String, String)],
    backend: &str,
) -> Option<Hint> {
    if kind != TurnKind::Owner {
        return None;
    }
    let ask = trigger(owner_text).filter(|a| !a.query.is_empty())?;
    call(backend, "")?;
    let skills: Vec<(String, String)> = skills
        .iter()
        .filter(|(n, d)| {
            !n.starts_with("role-") && !n.starts_with("specialty-") && !d.ends_with(DRAFT_MARK)
        })
        .cloned()
        .collect();
    let ranked = rank(&ask.query, &skills);
    let q = &ask.query;
    let exact = ranked.first().is_some_and(|(_, s)| *s >= EXACT_SCORE);
    let text = if exact {
        let name = &ranked[0].0;
        format!(
            "{HEADER} The owner asked for skill `{name}`. Load it first: {}.",
            call(backend, name)?
        )
    } else if ranked.is_empty() {
        format!(
            "{HEADER} No local skill matches `{q}`; list them with the skill tool or `!skills`."
        )
    } else {
        let mut lines = vec![format!("{HEADER} Local skills matching `{q}`:")];
        for (name, _) in ranked.iter().take(TOP) {
            let desc = skills
                .iter()
                .find(|(n, _)| n == name)
                .map(|(_, d)| d.chars().take(DESCRIPTION_MAX).collect::<String>())
                // silent-ok: every ranked name came from `skills`
                .unwrap_or_default();
            lines.push(format!("- {name}: {desc}"));
        }
        lines.push(format!(
            "Load the best fit now with {} before answering; only if none of these fits the request, say so and continue without one.",
            call(backend, "<name>")?
        ));
        lines.join("\n")
    };
    Some(Hint {
        text,
        matched: if exact { 1 } else { ranked.len() },
        exact,
        query: ask.query,
    })
}
