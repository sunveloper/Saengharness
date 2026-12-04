//! Branch names for `!work` (docs/daily-work.md#branch-names): `AZDO_BRANCH_FORMAT` rendered
//! with `{type} {ticket} {id} {date} {title} {seq}`, a per-day counter in `branch_seq`, every
//! `/` segment made a legal git ref component.

use std::collections::HashMap;
use std::sync::LazyLock;

use chrono::NaiveDateTime;
use chrono::format::{Item, StrftimeItems};
use regex::Regex;
use unicode_normalization::UnicodeNormalization;

use super::Store;

const MAX_TRIES: usize = 20;
pub const DEFAULT_DATE_FORMAT: &str = "%Y%m%d";

#[derive(Clone, Debug)]
pub struct BranchConfig {
    pub format: String,
    /// `day` = one counter per day; anything else = one per branch type.
    pub seq_scope: String,
    pub ticket_regex: String,
    /// strftime; an invalid one falls back to [`DEFAULT_DATE_FORMAT`] at load.
    pub date_format: String,
    /// Work item type (lowercase) -> branch type.
    pub type_map: HashMap<String, String>,
    pub default_type: String,
    pub seq_width: usize,
    pub slug_max: usize,
}

/// `"Bug=fix;Task=feature"` -> lowercase key map; malformed pairs are skipped.
pub fn parse_type_map(raw: &str) -> HashMap<String, String> {
    raw.split(';')
        .filter_map(|pair| {
            let (k, v) = pair.split_once('=')?;
            let (k, v) = (k.trim(), v.trim());
            (!k.is_empty() && !v.is_empty()).then(|| (k.to_lowercase(), v.to_owned()))
        })
        .collect()
}

/// True when chrono can render `format` without panicking.
pub fn valid_date_format(format: &str) -> bool {
    !format.is_empty() && !StrftimeItems::new(format).any(|i| matches!(i, Item::Error))
}

pub fn branch_type_for(cfg: &BranchConfig, kind: &str) -> String {
    cfg.type_map
        .get(&kind.trim().to_lowercase())
        .cloned()
        .unwrap_or_else(|| cfg.default_type.clone())
}

/// The ticket code from the title, else the tags; "" when absent or the regex is bad.
pub fn extract_ticket(cfg: &BranchConfig, title: &str, tags: &str) -> String {
    let Ok(re) = Regex::new(&cfg.ticket_regex) else {
        tracing::warn!(regex = %cfg.ticket_regex, reason = "bad AZDO_TICKET_REGEX", "work: ticket token disabled");
        return String::new();
    };
    for text in [title, tags] {
        if let Some(c) = re.captures(text) {
            let m = c.get(1).or_else(|| c.get(0));
            if let Some(m) = m {
                return m.as_str().to_owned();
            }
        }
    }
    String::new()
}

/// The `{ticket}` token: the extracted code, else `WI-<id>` (ROADMAP3 M1: a topic is never
/// empty, so `{type}/{ticket}-{date}{seq}` cannot collapse to `feature/2026112301`).
pub fn ticket_for(cfg: &BranchConfig, id: i64, title: &str, tags: &str) -> String {
    let ticket = extract_ticket(cfg, title, tags);
    if !ticket.is_empty() {
        return ticket;
    }
    let topic = format!("WI-{id}");
    tracing::info!(id, topic = %topic, "work: ticket token fallback");
    topic
}

/// ASCII-only lowercase slug: accents fold (NFKD), other scripts drop out entirely.
pub fn slugify(text: &str, max: usize) -> String {
    static NON_ALNUM: LazyLock<Regex> = LazyLock::new(|| Regex::new("[^a-z0-9]+").unwrap());
    let ascii: String = text
        .nfkd()
        .filter(char::is_ascii)
        .collect::<String>()
        .to_ascii_lowercase();
    let slug = NON_ALNUM.replace_all(&ascii, "-");
    let cut: String = slug.trim_matches('-').chars().take(max).collect();
    cut.trim_end_matches('-').to_owned()
}

/// One `/` segment made a legal ref component.
pub fn sanitize_ref_component(part: &str) -> String {
    static ILLEGAL: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"[\x00-\x20~^:?*\[\]\\@{}\x7f]+").unwrap());
    let mut s = ILLEGAL.replace_all(part, "-").into_owned();
    while s.contains("..") {
        s = s.replace("..", "-");
    }
    let mut s = s.trim_matches(|c| "-_./".contains(c)).to_owned();
    while let Some(stripped) = s.strip_suffix(".lock") {
        s = stripped.trim_matches(|c| "-_./".contains(c)).to_owned();
    }
    s
}

/// Squeezes separator runs, strips orphan separators at segment ends, drops empty segments.
pub fn collapse_separators(name: &str) -> String {
    static RUNS: LazyLock<Regex> = LazyLock::new(|| Regex::new("[-_.]{2,}").unwrap());
    name.split('/')
        .map(|seg| {
            let squeezed = RUNS.replace_all(seg, |c: &regex::Captures| c[0][..1].to_owned());
            squeezed.trim_matches(|c| "-_.".contains(c)).to_owned()
        })
        .filter(|seg| !seg.is_empty())
        .collect::<Vec<_>>()
        .join("/")
}

fn render(format: &str, values: &HashMap<&str, String>) -> String {
    static TOKEN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\{(\w*)\}").unwrap());
    let raw = TOKEN.replace_all(format, |c: &regex::Captures| {
        values.get(&c[1]).cloned().unwrap_or_default() // silent-ok: Option, unknown token renders empty
    });
    let parts: Vec<String> = raw.split('/').map(sanitize_ref_component).collect();
    collapse_separators(&parts.join("/"))
}

/// Reserves the next counter value and renders a name `exists` does not know. Err on an empty
/// render or after 20 taken names. The ticket is read from `title` and `tags`; `{title}` is the
/// slug of `slug` (the card title, or a `!work now` group's edited title, W2).
#[allow(clippy::too_many_arguments)]
pub fn build_branch_name(
    cfg: &BranchConfig,
    store: &Store,
    id: i64,
    kind: &str,
    title: &str,
    slug: &str,
    tags: &str,
    now: NaiveDateTime,
    exists: &dyn Fn(&str) -> bool,
) -> Result<String, String> {
    let branch_type = branch_type_for(cfg, kind);
    let scope = seq_scope(cfg, &branch_type);
    let day = now.format("%Y-%m-%d").to_string();
    let date_format = if valid_date_format(&cfg.date_format) {
        cfg.date_format.as_str()
    } else {
        DEFAULT_DATE_FORMAT
    };
    let mut values: HashMap<&str, String> = HashMap::from([
        ("type", branch_type.clone()),
        ("ticket", ticket_for(cfg, id, title, tags)),
        ("id", id.to_string()),
        ("date", now.format(date_format).to_string()),
        ("title", slugify(slug, cfg.slug_max)),
    ]);
    for _ in 0..MAX_TRIES {
        let seq = store.next_seq(&day, &scope);
        values.insert("seq", format!("{seq:0width$}", width = cfg.seq_width));
        let name = render(&cfg.format, &values);
        if name.is_empty() {
            return Err(format!(
                "AZDO_BRANCH_FORMAT {:?} rendered an empty branch name",
                cfg.format
            ));
        }
        if !exists(&name) {
            tracing::info!(id, branch = %name, scope = %scope, seq, "work: branch name picked");
            return Ok(name);
        }
        tracing::warn!(id, branch = %name, reason = "branch exists", "work: branch name skipped");
    }
    Err(format!(
        "no free branch name after {MAX_TRIES} tries for format {:?}",
        cfg.format
    ))
}

/// The counter key: `day` shares one counter, otherwise one per branch type.
pub fn seq_scope(cfg: &BranchConfig, branch_type: &str) -> String {
    if cfg.seq_scope.trim().eq_ignore_ascii_case("day") {
        "day".to_owned()
    } else {
        branch_type.to_owned()
    }
}
