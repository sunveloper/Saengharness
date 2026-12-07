//! Brief, Report and attestation (ROADMAP §Communication schemas, M6; TODO.md O.M6): the
//! orchestrator's `brief` (strict schema, rendered to the English text the child sees, its
//! `files.write` = the child's write scope), the child's `SAENGHARNESS_REPORT` line, the
//! system-issued evidence ids of a child's commands, the diff facts of its tree and the
//! attestation that compares them. docs/orchestrator.md#brief-and-report.
//!
//! ponytail: the overlap test is conservative (literal prefixes); a claimed line range is judged
//! against its file's hunk span with a 5-line slack; codegraph symbols come from a fresh parse of
//! each changed file, not the repo index.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write as _;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::log::Level;
use crate::tools::log;

/// `stdout_tail` cap, chars (ROADMAP §Report).
pub const TAIL_CHARS: usize = 2000;
/// A claimed line range may sit this many lines outside its file's hunks and still match.
const LINE_SLACK: usize = 5;

/// The machine line a child's final answer ends with.
pub const REPORT_MARKER: &str = "SAENGHARNESS_REPORT";
/// `<child session dir>/evidence.jsonl`: one [`Evidence`] per command, ids `E<n>` in order.
pub const EVIDENCE_FILE: &str = "evidence.jsonl";
/// `agents/<name>/brief.json`: the child's latest brief (attestation reads it).
pub const BRIEF_FILE: &str = "brief.json";
/// The line under every attestation block (O.R3 pairing: the `report` guard's refusal tag).
const ATTESTED_BY: &str = "Checked by the system against git and the issued evidence ids.";
/// `brief.persona` values: the EGM persona files (`assets/egm/agents/<name>.md`), reviewer only.
pub const PERSONAS: [&str; 10] = [
    "bootstrap_orchestrator",
    "codebase_details",
    "comprehension",
    "design_critic",
    "implementation_readiness",
    "inventive_catalyst",
    "structural",
    "style",
    "synthesizer",
    "zoom_out",
];
/// The EGM persona bodies (`assets/egm/agents/<name>.md`, verbatim); one row per [`PERSONAS`].
const PERSONA_FILES: &[(&str, &str)] = &[
    (
        "bootstrap_orchestrator",
        include_str!("../../../assets/egm/agents/bootstrap_orchestrator.md"),
    ),
    (
        "codebase_details",
        include_str!("../../../assets/egm/agents/codebase_details.md"),
    ),
    (
        "comprehension",
        include_str!("../../../assets/egm/agents/comprehension.md"),
    ),
    (
        "design_critic",
        include_str!("../../../assets/egm/agents/design_critic.md"),
    ),
    (
        "implementation_readiness",
        include_str!("../../../assets/egm/agents/implementation_readiness.md"),
    ),
    (
        "inventive_catalyst",
        include_str!("../../../assets/egm/agents/inventive_catalyst.md"),
    ),
    (
        "structural",
        include_str!("../../../assets/egm/agents/structural.md"),
    ),
    ("style", include_str!("../../../assets/egm/agents/style.md")),
    (
        "synthesizer",
        include_str!("../../../assets/egm/agents/synthesizer.md"),
    ),
    (
        "zoom_out",
        include_str!("../../../assets/egm/agents/zoom_out.md"),
    ),
];

/// The persona file text of `name`; `None` = not an EGM persona.
pub fn persona(name: &str) -> Option<&'static str> {
    PERSONA_FILES
        .iter()
        .find(|(n, _)| *n == name)
        .map(|(_, body)| *body)
}

/// `brief.report.required` values: the report fields a brief may make mandatory.
pub const REPORT_FIELDS: [&str; 9] = [
    "status",
    "added",
    "modified",
    "deleted",
    "symbols",
    "acceptance",
    "evidence",
    "verdict",
    "defects",
];

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Brief {
    pub work_item: String,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub specialty: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub persona: Option<String>,
    /// Blank only for a `resume` (filled from the stored brief by [`Brief::fill_from`]).
    #[serde(default)]
    pub goal: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub context: Vec<String>,
    #[serde(default)]
    pub files: Files,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub acceptance: Vec<Acceptance>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub constraints: Vec<String>,
    #[serde(default)]
    pub report: ReportSpec,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<Revision>,
    /// Why a second reviewer is briefed on an item that has one (ROADMAP §Session reuse rules).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Files {
    #[serde(default)]
    pub read: Vec<String>,
    #[serde(default)]
    pub write: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Acceptance {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub criterion: String,
    #[serde(default)]
    pub verify: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReportSpec {
    #[serde(default)]
    pub required: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Revision {
    #[serde(default)]
    pub of_report: String,
    #[serde(default)]
    pub defects: Vec<Defect>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Defect {
    pub id: String,
    #[serde(rename = "where")]
    pub at: String,
    pub what: String,
    /// One [`cited`] entry as a whole (its `E<digits>` tokens are the ids it cites, none = text);
    /// a list is joined with `, `.
    #[serde(deserialize_with = "text_or_list")]
    pub evidence: String,
}

/// The `SAENGHARNESS_REPORT {json}` payload; every field optional (ROADMAP §Report). A real model
/// writes a one-item list as a string and `notes` as a list (S11.281): both are accepted
/// ([`one_or_many`], [`text_or_lines`]); evidence entries keep only their leading id.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ChildReport {
    pub work_item: String,
    pub status: String,
    #[serde(deserialize_with = "one_or_many")]
    pub added: Vec<String>,
    pub modified: Vec<Modified>,
    #[serde(deserialize_with = "one_or_many")]
    pub deleted: Vec<String>,
    #[serde(deserialize_with = "one_or_many")]
    pub symbols: Vec<String>,
    pub acceptance: Vec<Met>,
    #[serde(deserialize_with = "evidence_ids")]
    pub evidence: Vec<String>,
    pub verdict: Option<String>,
    #[serde(deserialize_with = "defects_lenient")]
    pub defects: Vec<Defect>,
    #[serde(deserialize_with = "text_or_lines")]
    pub notes: String,
    /// Actions a guard refused the child (design role-guidebook D4); the system adds the ones it
    /// recorded ([`system_blocked`]).
    pub blocked: Vec<Blocked>,
    /// The JSON keys the child wrote (`report.required` is judged on these).
    #[serde(skip)]
    pub present: Vec<String>,
}

/// One refused action (design role-guidebook D4): `action` = a `guidebook::Action::key`
/// (`write:source`, `shell:push_main`, a tool name), `targets` = its paths, `authorized` = actor
/// ids, `guard` = the guard id.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Blocked {
    pub action: String,
    #[serde(deserialize_with = "one_or_many")]
    pub targets: Vec<String>,
    #[serde(deserialize_with = "one_or_many")]
    pub authorized: Vec<String>,
    pub guard: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Modified {
    pub path: String,
    /// `1-9`, or a bare line number (`23`).
    #[serde(deserialize_with = "text_or_number")]
    pub lines: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Met {
    pub id: String,
    pub met: bool,
    #[serde(deserialize_with = "evidence_ids")]
    pub evidence: Vec<String>,
}

/// A list of strings, or one string as a one-item list; `null` = empty.
fn one_or_many<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<String>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum OneOrMany {
        One(Item),
        Many(Vec<Item>),
    }
    // An object becomes its `id` string, else its JSON text.
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Item {
        Text(String),
        Obj(serde_json::Map<String, Value>),
    }
    let text = |i: Item| match i {
        Item::Text(s) => s,
        Item::Obj(m) => match m.get("id") {
            Some(Value::String(s)) => s.clone(),
            _ => Value::Object(m).to_string(),
        },
    };
    Ok(match Option::<OneOrMany>::deserialize(d)? {
        None => Vec::new(),
        Some(OneOrMany::One(i)) => vec![text(i)],
        Some(OneOrMany::Many(v)) => v.into_iter().map(text).collect(),
    })
}

/// [`one_or_many`], each entry cut to its leading evidence id (`E2: cargo test exit 0` -> `E2`)
/// or split when it is only ids (`E2,E3`); an entry with no leading id stays whole: [`attest`]
/// then reads every `E<digits>` token inside it as a cited id, and an entry with none is
/// unchecked text, never fabricated.
fn evidence_ids<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<String>, D::Error> {
    let mut ids = Vec::new();
    for e in one_or_many(d)? {
        let parts: Vec<&str> = e.split(',').map(str::trim).collect();
        if parts.len() > 1 && parts.iter().all(|p| leading_id(p).as_deref() == Some(*p)) {
            ids.extend(parts.into_iter().map(str::to_owned));
        } else {
            ids.push(leading_id(&e).unwrap_or(e));
        }
    }
    Ok(ids)
}

/// `E<digits>` at the start of `text`, ended by the text's end or a non-alphanumeric char.
fn leading_id(text: &str) -> Option<String> {
    leading_tag(text, 'E')
}

/// `<tag><digits>` at the start of `text`, ended by the text's end or a non-alphanumeric char.
fn leading_tag(text: &str, tag: char) -> Option<String> {
    let t = text.trim();
    let digits = t.strip_prefix(tag)?;
    let n = digits.chars().take_while(char::is_ascii_digit).count();
    let ends = digits[n..]
        .chars()
        .next()
        .is_none_or(|c| !c.is_alphanumeric());
    (n > 0 && ends).then(|| t[..=n].to_string())
}

/// Defects as objects or plain strings (MM.6, real coder/reviewer reports); a string keeps its
/// text in `what` and a leading `D<digits>` as `id`; `null` = empty.
fn defects_lenient<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<Defect>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Entry {
        Text(String),
        Full(Defect),
    }
    let entries = Option::<Vec<Entry>>::deserialize(d)?.unwrap_or_default(); // silent-ok: null = no defects
    Ok(entries
        .into_iter()
        .map(|e| match e {
            Entry::Full(d) => d,
            Entry::Text(what) => Defect {
                id: leading_tag(&what, 'D').unwrap_or_default(), // silent-ok: no D<n> prefix = no id
                what,
                ..Defect::default()
            },
        })
        .collect())
}

/// A string, or a list of strings joined by newlines; `null` = empty.
fn text_or_lines<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    Ok(one_or_many(d)?.join("\n"))
}

/// A string, or a list of strings joined by `, `; `null` = empty.
fn text_or_list<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    Ok(one_or_many(d)?.join(", "))
}

/// A string, or a number as its decimal text; `null` = empty.
fn text_or_number<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum TextOrNumber {
        Text(String),
        Number(serde_json::Number),
    }
    Ok(match Option::<TextOrNumber>::deserialize(d)? {
        None => String::new(),
        Some(TextOrNumber::Text(s)) => s,
        Some(TextOrNumber::Number(n)) => n.to_string(),
    })
}

/// One system-issued evidence record (a child's `run_terminal_command`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Evidence {
    pub id: String,
    pub command: String,
    pub cwd: String,
    pub exit: Option<i32>,
    pub ms: u64,
    pub stdout_tail: String,
    /// Last non-empty output line, redacted, clipped to 120 chars (the compaction evidence block).
    pub last_line: String,
}

/// What git says the child changed vs the brief's base commit (committed + uncommitted).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Facts {
    pub base: String,
    pub branch: String,
    pub added: Vec<String>,
    pub modified: Vec<String>,
    pub deleted: Vec<String>,
    /// New-side line ranges `(start, end)` per changed path (`git diff -U0`).
    pub hunks: BTreeMap<String, Vec<(usize, usize)>>,
    /// Qualnames of the symbols the hunks touch (`common::codegraph::parse_source`).
    pub symbols: Vec<String>,
    /// The same qualnames per changed path (a test path's symbols are not `symbol not listed`).
    pub file_symbols: BTreeMap<String, Vec<String>>,
    /// The child's tree the facts were read from (an `investigate` citation is checked here).
    pub tree: PathBuf,
}

/// The system's verdict on one report. Only an `E<digits>` id the system never issued is
/// fabricated; evidence text with no id is counted in `uncited` and never judged.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Attestation {
    pub work_item: String,
    pub report_id: String,
    pub status: String,
    pub verdict: Option<String>,
    /// The brief's kind is a reviewer kind (`kinds_for("reviewer")`): picks the trailer text, as
    /// `notebook::on_report` picks by role, not by the report's `verdict` field.
    pub reviewer: bool,
    /// One line per mismatch, class first (`not changed: ...`, `evidence not issued: ...`).
    pub mismatches: Vec<String>,
    /// Range/symbol checks not run (grouped dir/glob entry, or rewritten file): one summary line.
    pub skipped: usize,
    pub verified: Vec<String>,
    /// `E1 `<command>` exit 0` per verified id, same order (the rendered block shows them).
    pub verified_lines: Vec<String>,
    /// `E1 exit 0: <last line clipped 80>` per verified id, same order: the orchestrator copy.
    pub verified_short: Vec<String>,
    /// An `E<digits>` id cited anywhere in the report (an entry, inside text, a defect's
    /// evidence) that the system never issued.
    pub fabricated: Vec<String>,
    /// Evidence entries holding no `E<digits>` id (a reviewer's defect text, a guard refusal that
    /// got no id), trimmed, clipped to 80 chars, deduped: unchecked, not a mismatch.
    pub uncited: Vec<String>,
    /// Changed codegraph symbols the report does not list: informational, never a mismatch.
    pub unlisted_symbols: Vec<String>,
    /// `path:N[-M]` entries (read evidence) outside an investigate check: counted, unchecked.
    pub file_lines: usize,
    /// `path:N[-M]` citations of an `investigate` report found inside the tree.
    pub citations: Vec<String>,
    /// Required report fields the child left out.
    pub incomplete: Vec<String>,
    /// The run's soft guard blocks (P1, `policy_guard::soft_blocks`): the turn went on past them.
    pub violations: Vec<String>,
    /// The system's blocks of this run merged with the child's `blocked` ([`merge_blocked`]).
    pub blocked: Vec<Blocked>,
}

fn invalid(field: &str, message: impl std::fmt::Display) -> String {
    format!("brief.{field}: {message}")
}

/// Kinds a role may be briefed with (ROADMAP §Brief).
fn kinds_for(role: &str) -> &'static [&'static str] {
    match role {
        "coder" | "writer" => &["new", "revision", "resume"],
        "reviewer" => &["review", "re_review", "design_review", "drift", "resume"],
        "scout" => &["investigate", "resume"],
        _ => &[],
    }
}

/// A role that owns an item and writes its files.
pub fn writes(role: &str) -> bool {
    matches!(role, "coder" | "writer")
}

fn check_glob(glob: &str) -> Result<(), String> {
    let g = glob.replace('\\', "/");
    if g.trim().is_empty() {
        return Err("an empty glob".into());
    }
    if g.starts_with('/') || g.get(1..2) == Some(":") || g.split('/').any(|s| s == "..") {
        return Err(format!(
            "{glob:?} must be root-relative inside the repo (no leading `/`, drive or `..`)"
        ));
    }
    common::policy::Scope::parse(&json!({"write": [g]}).to_string()).map(|_| ())
}

/// Parse and validate the `brief` argument for a child of `role` (strict keys).
pub fn parse(value: &Value, role: &str) -> Result<Brief, String> {
    let brief: Brief = serde_json::from_value(value.clone()).map_err(|e| format!("brief: {e}"))?;
    if brief.work_item.trim().is_empty() {
        return Err(invalid(
            "work_item",
            "expected a non-empty id (W1, W2, ...)",
        ));
    }
    if brief.goal.trim().is_empty() && brief.kind != "resume" {
        return Err(invalid(
            "goal",
            "expected one paragraph: the outcome, not the steps",
        ));
    }
    let kinds = kinds_for(role);
    if !kinds.contains(&brief.kind.as_str()) {
        return Err(invalid(
            "kind",
            format!(
                "{:?} is not a kind for the {role} role; expected {}",
                brief.kind,
                kinds.join(" | ")
            ),
        ));
    }
    if let Some(s) = brief
        .specialty
        .as_ref()
        .filter(|s| !crate::roles::SPECIALTY_NAMES.contains(&s.as_str()))
    {
        return Err(invalid(
            "specialty",
            format!(
                "{s:?}; expected {}",
                crate::roles::SPECIALTY_NAMES.join(" | ")
            ),
        ));
    }
    if let Some(p) = &brief.persona {
        if role != "reviewer" {
            return Err(invalid(
                "persona",
                format!("only a reviewer takes a persona, not the {role} role"),
            ));
        }
        if !PERSONAS.contains(&p.as_str()) {
            return Err(invalid(
                "persona",
                format!("{p:?}; expected {}", PERSONAS.join(" | ")),
            ));
        }
    }
    if let Some(f) = brief
        .report
        .required
        .iter()
        .find(|f| !REPORT_FIELDS.contains(&f.as_str()))
    {
        return Err(invalid(
            "report.required",
            format!("{f:?}; expected {}", REPORT_FIELDS.join(" | ")),
        ));
    }
    if !brief.files.write.is_empty() && !writes(role) {
        return Err(invalid(
            "files.write",
            format!("the {role} role writes no files; drop files.write"),
        ));
    }
    for glob in &brief.files.write {
        check_glob(glob).map_err(|e| invalid("files.write", e))?;
    }
    if let Some(a) = brief
        .acceptance
        .iter()
        .find(|a| a.id.trim().is_empty() || a.criterion.trim().is_empty())
    {
        return Err(invalid(
            "acceptance",
            format!("{:?} needs an id and a criterion", a.id),
        ));
    }
    let named = brief
        .revision
        .as_ref()
        .is_some_and(|r| !r.of_report.trim().is_empty() && !r.defects.is_empty());
    if brief.kind == "revision" && !named {
        return Err(invalid(
            "revision",
            "a revision brief names of_report and at least one defect",
        ));
    }
    Ok(brief)
}

fn bullets(items: &[String]) -> String {
    items
        .iter()
        .map(|i| format!("- {i}"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn or_none(items: &[String], none: &str) -> String {
    if items.is_empty() {
        format!("- {none}")
    } else {
        bullets(items)
    }
}

/// The fixed state check a `resume` brief opens with (design resume-and-evidence-table D1).
const RESUME_BLOCK: &str = "Your previous run on this item ended without a report (infra error). Before anything else: run `git status --short` and `git log --oneline -5` in your worktree, compare with the brief, and continue from the real state. Do not redo committed steps.";

impl Brief {
    /// A `resume` may omit what the orchestrator already said: fill each empty field from the
    /// child's stored brief (`agents/<name>/brief.json`).
    pub fn fill_from(&mut self, stored: &Brief) {
        if self.goal.trim().is_empty() {
            self.goal = stored.goal.clone();
        }
        if self.files == Files::default() {
            self.files = stored.files.clone();
        }
        if self.acceptance.is_empty() {
            self.acceptance = stored.acceptance.clone();
        }
        if self.context.is_empty() {
            self.context = stored.context.clone();
        }
        if self.constraints.is_empty() {
            self.constraints = stored.constraints.clone();
        }
        if self.report == ReportSpec::default() {
            self.report = stored.report.clone();
        }
        if self.specialty.is_none() {
            self.specialty = stored.specialty.clone();
        }
        if self.persona.is_none() {
            self.persona = stored.persona.clone();
        }
    }

    /// A `revision`/`resume` to the agent holding the same item keeps its earlier write scope:
    /// `files.write` becomes stored globs (in order) then new ones, deduplicated. Returns how many
    /// stored globs were added. A revision cannot narrow scope (accepted, design D5).
    pub fn merge_scope(&mut self, stored: &Brief) -> usize {
        let mut merged: Vec<String> = Vec::new();
        for glob in stored.files.write.iter().chain(&self.files.write) {
            if !merged.contains(glob) {
                merged.push(glob.clone());
            }
        }
        let added = merged
            .iter()
            .filter(|g| !self.files.write.contains(g))
            .count();
        self.files.write = merged;
        added
    }
}

/// The English text the child sees (`# Brief W1 — coder (new)`, `## Goal`, ...).
pub fn render(brief: &Brief, role: &str, revision: u32) -> String {
    let kind = if brief.kind == "revision" {
        format!("revision {revision}")
    } else {
        brief.kind.clone()
    };
    let mut parts = vec![format!("# Brief {} — {role} ({kind})", brief.work_item)];
    if brief.kind == "resume" {
        parts.push(RESUME_BLOCK.to_string());
    }
    parts.push(format!("## Goal\n\n{}", brief.goal.trim()));
    if !brief.context.is_empty() {
        parts.push(format!("## Context\n\n{}", bullets(&brief.context)));
    }
    parts.push(format!(
        "## Files\n\nRead first:\n{}\n\nMay change (your write scope; any other write is refused):\n{}",
        or_none(&brief.files.read, "(none named)"),
        or_none(&brief.files.write, "nothing: this brief changes no file")
    ));
    if !brief.acceptance.is_empty() {
        let lines: Vec<String> = brief
            .acceptance
            .iter()
            .map(|a| {
                let verify = a.verify.trim();
                let verify = if verify.is_empty() {
                    String::new()
                } else {
                    format!(" — verify: `{verify}`")
                };
                format!("- {} {}{verify}", a.id, a.criterion.trim())
            })
            .collect();
        parts.push(format!("## Acceptance\n\n{}", lines.join("\n")));
    }
    if !brief.constraints.is_empty() {
        parts.push(format!("## Constraints\n\n{}", bullets(&brief.constraints)));
    }
    if let Some(r) = brief.revision.as_ref().filter(|_| brief.kind == "revision") {
        let lines: Vec<String> = r
            .defects
            .iter()
            .map(|d| {
                let ev = if d.evidence.is_empty() {
                    "-"
                } else {
                    &d.evidence
                };
                format!("- {} {} {} (evidence {ev})", d.id, d.at, d.what)
            })
            .collect();
        parts.push(format!(
            "## Defects to fix\n\nFrom report {}:\n{}",
            r.of_report,
            lines.join("\n")
        ));
    }
    let required = if brief.report.required.is_empty() {
        "none (every field optional)".to_string()
    } else {
        brief.report.required.join(", ")
    };
    parts.push(format!(
        "## Report\n\nFill your role skill's report template, then end your final answer with one line `{REPORT_MARKER} {{json}}` (fields: work_item, status, added, modified [{{path, lines}}], deleted, symbols, acceptance [{{id, met, evidence}}], evidence, verdict, defects, notes, blocked [{{action, targets, authorized, guard}}]; required: {required}). Cite only the evidence ids your commands' results showed you (E1, E2, ...): the system checks every claim against git and its own records."
    ));
    parts.join("\n\n")
}

/// The child's `SAENGHARNESS_POLICY_SCOPE` value: `{"write": [..]}`; `None` = no write globs.
pub fn scope_json(brief: &Brief) -> Option<String> {
    (!brief.files.write.is_empty()).then(|| json!({"write": brief.files.write}).to_string())
}

/// The last `SAENGHARNESS_REPORT {json}` line of `text`: `Ok(None)` = none, `Err` = unreadable.
pub fn parse_report(text: &str) -> Result<Option<ChildReport>, String> {
    let Some(line) = text
        .lines()
        .rev()
        .map(|l| l.trim().trim_matches('`').trim())
        .find(|l| l.starts_with(REPORT_MARKER))
    else {
        return Ok(None);
    };
    let raw = line[REPORT_MARKER.len()..].trim();
    let value: Value = serde_json::from_str(raw)
        .map_err(|e| format!("{REPORT_MARKER} line is not one JSON object: {e}"))?;
    // from_str (not from_value): the error then carries line/column of the failing field.
    let mut report: ChildReport = serde_json::from_str(raw).map_err(|e| {
        format!(
            "{REPORT_MARKER} fields: {e} (in `{}`)",
            raw.chars().take(200).collect::<String>()
        )
    })?;
    let mut present: Vec<String> = value
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(_, v)| !v.is_null())
        .map(|(k, _)| k.clone())
        .collect();
    present.sort();
    report.present = present;
    Ok(Some(report))
}

/// The newest `cap` chars of `text`, secrets redacted.
fn tail(text: &str, cap: usize) -> String {
    let (text, _) = common::redact::scrub(&common::redact::global().redact(text));
    let n = text.chars().count();
    text.chars().skip(n.saturating_sub(cap)).collect()
}

/// Serializes the id count + append within this process (one child = one process).
static EVIDENCE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Append one evidence record to `<session_dir>/evidence.jsonl`; returns it with its id.
pub fn issue_evidence(
    session_dir: &Path,
    command: &str,
    cwd: &str,
    exit: Option<i32>,
    ms: u64,
    stdout: &str,
) -> Evidence {
    let _guard = EVIDENCE_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let evidence = Evidence {
        id: format!("E{}", read_evidence(session_dir).len() + 1),
        command: tail(command, TAIL_CHARS),
        cwd: cwd.to_owned(),
        exit,
        ms,
        stdout_tail: tail(stdout, TAIL_CHARS),
        last_line: tail(
            stdout
                .lines()
                .rev()
                .find(|l| !l.trim().is_empty())
                .unwrap_or_default() // silent-ok: a blank output has no last line
                .trim(),
            120,
        ),
    };
    let path = session_dir.join(EVIDENCE_FILE);
    let written = serde_json::to_string(&evidence)
        .map_err(std::io::Error::other)
        .and_then(|line| {
            std::fs::create_dir_all(session_dir)?;
            let mut f = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)?;
            writeln!(f, "{line}")
        });
    if let Err(e) = written {
        log(
            Level::Error,
            "brief: evidence write failed",
            json!({"op": "evidence", "path": path.display().to_string(), "error": e.to_string(), "next": "the id is shown, the attestation will not find it"}),
        );
    }
    evidence
}

/// Every evidence record of a child session, in id order.
pub fn read_evidence(session_dir: &Path) -> Vec<Evidence> {
    let path = session_dir.join(EVIDENCE_FILE);
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Vec::new(),
        Err(e) => {
            log(
                Level::Error,
                "brief: evidence read failed",
                json!({"op": "evidence", "path": path.display().to_string(), "error": e.to_string(), "next": "no evidence verified"}),
            );
            return Vec::new();
        }
    };
    let mut out = Vec::new();
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        match serde_json::from_str(line) {
            Ok(e) => out.push(e),
            Err(e) => log(
                Level::Warn,
                "brief: evidence line unreadable",
                json!({"op": "evidence", "path": path.display().to_string(), "error": e.to_string(), "next": "skipped"}),
            ),
        }
    }
    out
}

/// `@@ -a,b +c,d @@` -> `(c, c + d - 1)`; a pure deletion (`d = 0`) -> `(c, c)`.
fn hunk_range(line: &str) -> Option<(usize, usize)> {
    let plus = line.split_whitespace().find(|w| w.starts_with('+'))?;
    let mut it = plus[1..].split(',');
    let start: usize = it.next()?.parse().ok()?; // silent-ok: not a number = not a hunk/range header
    let count: usize = match it.next() {
        Some(c) => c.parse().ok()?, // silent-ok: not a number = not a hunk/range header
        None => 1,
    };
    let start = start.max(1);
    Some((start, start + count.max(1) - 1))
}

/// `git diff` facts of `tree` vs `base` (committed and uncommitted, untracked = added). `base` is
/// any tree-ish: a commit, or the tree a main-only child's worktree was seeded from (D5).
pub fn diff_facts(tree: &Path, base: &str) -> Result<Facts, String> {
    let git = |args: &[&str]| crate::shell_guard::git_out(tree, args);
    let base_tree = git(&["rev-parse", "--verify", "-q", &format!("{base}^{{tree}}")])
        .map_err(|e| format!("base {base} is not a commit or tree here: {e}"))?;
    // `Facts.base` stays the sha the diff line shows: the commit when `base` is one, else the tree.
    let base_sha = git(&["rev-parse", "--verify", "-q", &format!("{base}^{{commit}}")])
        .unwrap_or_else(|_| base_tree.clone()); // silent-ok: a tree base has no commit
    // main-only repo (design main-only-repos D5): nothing is committed, so the worktree is the
    // only state; diff the base tree against a snapshot of it, and a seeded untracked file reads
    // unchanged instead of an add of a file the base reports deleted.
    let snap = if crate::shell_guard::shared_tree() {
        Some(common::process::snapshot_tree(tree)?)
    } else {
        None
    };
    let mut range = vec![base_tree.as_str()];
    if let Some(snap) = snap.as_deref() {
        range.push(snap);
    }
    // silent-ok: a detached or odd HEAD only blanks the branch label
    let branch = git(&["rev-parse", "--abbrev-ref", "HEAD"]).unwrap_or_default();
    let (mut added, mut modified, mut deleted) =
        (BTreeSet::new(), BTreeSet::new(), BTreeSet::new());
    let mut names = vec!["diff", "--name-status", "--no-renames"];
    names.extend(range.iter().copied());
    for line in git(&names)?.lines() {
        let mut cols = line.split('\t');
        let (Some(status), Some(path)) = (cols.next(), cols.next()) else {
            continue;
        };
        let set = match status.chars().next() {
            Some('A') => &mut added,
            Some('D') => &mut deleted,
            _ => &mut modified,
        };
        set.insert(path.to_owned());
    }
    if snap.is_none() {
        for path in git(&["ls-files", "--others", "--exclude-standard"])?.lines() {
            added.insert(path.trim().to_owned());
        }
    }
    let mut hunks: BTreeMap<String, Vec<(usize, usize)>> = BTreeMap::new();
    let mut current = String::new();
    let mut hunk_args = vec!["diff", "-U0", "--no-renames"];
    hunk_args.extend(range.iter().copied());
    for line in git(&hunk_args)?.lines() {
        if let Some(path) = line.strip_prefix("+++ b/") {
            current = path.to_owned();
        } else if line.starts_with("+++ ") {
            current.clear();
        } else if let Some(r) =
            hunk_range(line).filter(|_| line.starts_with("@@") && !current.is_empty())
        {
            hunks.entry(current.clone()).or_default().push(r);
        }
    }
    let mut symbols = BTreeSet::new();
    let mut file_symbols: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for path in added.iter().chain(modified.iter()) {
        let Ok(src) = std::fs::read_to_string(tree.join(path)) else {
            continue; // binary or unreadable: no hunks, no symbols
        };
        let ranges = hunks
            .entry(path.clone())
            .or_insert_with(|| vec![(1, src.lines().count().max(1))]);
        let Some(parsed) = common::codegraph::parse_source(path, &src) else {
            continue; // not a language codegraph parses
        };
        for (s, _) in &parsed.symbols {
            if ranges
                .iter()
                .any(|&(a, b)| s.lineno <= b && a <= s.end_lineno)
            {
                symbols.insert(s.qualname.clone());
                file_symbols
                    .entry(path.clone())
                    .or_default()
                    .push(s.qualname.clone());
            }
        }
    }
    Ok(Facts {
        base: base_sha,
        branch,
        added: added.into_iter().collect(),
        modified: modified.into_iter().collect(),
        deleted: deleted.into_iter().collect(),
        hunks,
        symbols: symbols.into_iter().collect(),
        file_symbols,
        tree: tree.to_path_buf(),
    })
}

/// `path:N` / `path:N-M` -> `(path, N, M)`; `path:N:C` (line:col) -> `(path, N, N)`; anything
/// else (prose, an id) -> `None`.
fn citation(token: &str) -> Option<(&str, usize, usize)> {
    let (path, spec) = token.rsplit_once(':')?;
    if path.is_empty() || token.contains(char::is_whitespace) {
        return None;
    }
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if let Some((file, line)) = path
        .rsplit_once(':')
        .filter(|(f, l)| !f.is_empty() && digits(l))
        && digits(spec)
    {
        let n = line.parse().ok()?; // silent-ok: an overflowing line number = not a citation
        return Some((file, n, n));
    }
    let (a, b) = lines_of(spec)?;
    Some((path, a, b))
}

/// A token without its markdown/sentence wrapping: `` `a.rs:1` ``, `(a.rs:1)`, `a.rs:1.`, `a.rs:1:`.
fn citation_trim(token: &str) -> &str {
    token
        .trim_start_matches(['`', '('])
        .trim_end_matches(['`', '(', ')', ',', ';', '.', ':'])
}

/// The citation tokens of one evidence entry: a `,`/`;` list where every part is a citation
/// (`a.rs:1, b.rs:2`), else the leading token when it is one (`a.rs:12 handles X`, prose after
/// it ignored); empty = not a citation.
fn citation_tokens(entry: &str) -> Vec<&str> {
    let parts: Vec<&str> = entry
        .split([',', ';'])
        .map(|p| citation_trim(p.trim()))
        .collect();
    if parts.len() > 1 && parts.iter().all(|p| citation(p).is_some()) {
        return parts;
    }
    let lead = citation_trim(
        entry.split_whitespace().next().unwrap_or_default(), // silent-ok: a blank entry has no token
    );
    citation(lead).map_or_else(Vec::new, |_| vec![lead])
}

/// Why a citation does not hold in `tree` (missing, outside the tree, past the end), or `None`.
fn citation_off(tree: &Path, path: &str, a: usize, b: usize) -> Option<String> {
    let (Ok(root), Ok(file)) = (tree.canonicalize(), tree.join(path).canonicalize()) else {
        return Some("no such file in the tree".into());
    };
    if !file.starts_with(&root) {
        return Some("path is outside the tree".into());
    }
    let n = match std::fs::read(&file) {
        Ok(bytes) => String::from_utf8_lossy(&bytes).lines().count(),
        Err(e) => return Some(format!("unreadable: {e}")),
    };
    (a == 0 || b > n).then(|| format!("file has {n} lines"))
}

fn lines_of(spec: &str) -> Option<(usize, usize)> {
    let mut it = spec.trim().split('-');
    let a: usize = it.next()?.trim().parse().ok()?; // silent-ok: not a number = not a hunk/range header
    let b: usize = match it.next() {
        Some(b) => b.trim().parse().ok()?, // silent-ok: not a number = not a hunk/range header
        None => a,
    };
    Some((a.min(b), a.max(b)))
}

fn exit_text(exit: Option<i32>) -> String {
    exit.map_or_else(|| "none".to_string(), |c| c.to_string())
}

/// Every `E<digits>` token inside `text` (bounded by the text's ends or a non-alphanumeric char,
/// so `E2E` and `SE2` are none), in order; empty = the text cites no evidence id.
fn file_line_re() -> &'static regex::Regex {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r"^[\w./\\-]+:\d+(-\d+)?").expect("static regex"))
}

fn id_tokens(text: &str) -> Vec<String> {
    let mut prev_alnum = false;
    let mut ids = Vec::new();
    for (i, c) in text.char_indices() {
        if !prev_alnum && c == 'E' {
            ids.extend(leading_id(&text[i..]));
        }
        prev_alnum = c.is_alphanumeric();
    }
    ids
}

/// Every evidence entry a report cites (top level, acceptance, defects; a defect's whole
/// `evidence` string is one entry), trimmed, blanks dropped, first mention order. An entry is
/// judged by [`attest`]: its `E<digits>` tokens ([`id_tokens`]) are the ids it cites, an entry
/// with none is text.
fn cited(r: &ChildReport) -> Vec<String> {
    let mut entries: Vec<String> = r.evidence.clone();
    for m in &r.acceptance {
        entries.extend(m.evidence.iter().cloned());
    }
    entries.extend(r.defects.iter().map(|d| d.evidence.clone()));
    let mut seen = BTreeSet::new();
    entries.retain_mut(|e| {
        *e = e.trim().to_owned();
        !e.is_empty() && seen.insert(e.clone())
    });
    entries
}

/// Symbol notation folded to the codegraph form: `::` and `#` become `.`, surrounding backticks
/// and a trailing `()` are dropped (`` `Type::method()` `` = `Type.method`).
fn norm_symbol(s: &str) -> String {
    let s = s.trim().trim_matches('`').trim();
    s.strip_suffix("()")
        .unwrap_or(s)
        .replace("::", ".")
        .replace('#', ".")
}

/// A changed symbol counts as listed by its exact name or a path-qualified form of it, or when
/// it is nested (`<listed>.<inner>`, any depth) in a listed symbol; both sides go through
/// [`norm_symbol`]. A listed child never covers its parent.
fn listed(symbols: &[String], sym: &str) -> bool {
    let sym = norm_symbol(sym);
    let symbols: Vec<String> = symbols.iter().map(|s| norm_symbol(s)).collect();
    let parents = sym.match_indices('.').map(|(i, _)| &sym[..i]);
    std::iter::once(sym.as_str()).chain(parents).any(|c| {
        symbols
            .iter()
            .any(|s| s == c || s.ends_with(&format!(".{c}")))
    })
}

/// [`attest`] on a [`parse_report`] result: an unreadable line is a `missing` report whose
/// mismatch names the parse error, not an absent line.
pub fn attest_parsed(
    brief: &Brief,
    parsed: &Result<Option<ChildReport>, String>,
    facts: Option<&Facts>,
    evidence: &[Evidence],
    report_id: &str,
) -> Attestation {
    match parsed {
        Ok(r) => attest(brief, r.as_ref(), facts, evidence, report_id),
        Err(e) => Attestation {
            work_item: brief.work_item.clone(),
            report_id: report_id.to_owned(),
            status: "missing".into(),
            reviewer: kinds_for("reviewer").contains(&brief.kind.as_str()),
            mismatches: vec![format!("report unreadable: {e}")],
            ..Attestation::default()
        },
    }
}

/// Compare a report with the facts and the issued evidence (pure).
pub fn attest(
    brief: &Brief,
    report: Option<&ChildReport>,
    facts: Option<&Facts>,
    evidence: &[Evidence],
    report_id: &str,
) -> Attestation {
    let mut a = Attestation {
        work_item: brief.work_item.clone(),
        report_id: report_id.to_owned(),
        reviewer: kinds_for("reviewer").contains(&brief.kind.as_str()),
        ..Attestation::default()
    };
    let Some(r) = report else {
        a.status = "missing".into();
        a.mismatches.push(format!(
            "no report: the final answer has no {REPORT_MARKER} line"
        ));
        return a;
    };
    a.status = if r.status.is_empty() {
        "unknown".into()
    } else {
        r.status.clone()
    };
    a.verdict = r.verdict.clone();
    a.incomplete = brief
        .report
        .required
        .iter()
        .filter(|f| !r.present.contains(f))
        .cloned()
        .collect();
    let mut seen_ids = BTreeSet::new();
    for entry in cited(r) {
        let issued = evidence.iter().any(|e| e.id == entry);
        let cites = if brief.kind == "investigate" && !issued {
            citation_tokens(&entry)
        } else {
            Vec::new()
        };
        if !cites.is_empty() {
            // No facts (not a git tree): the citation is not judged, and not fabricated either.
            let Some(f) = facts else { continue };
            for token in cites {
                let Some((path, s, e)) = citation(token) else {
                    continue; // citation_tokens returns citations only
                };
                match citation_off(&f.tree, path, s, e) {
                    None => a.citations.push(token.to_owned()),
                    Some(why) => {
                        log(
                            Level::Warn,
                            "brief: citation off",
                            json!({"op": "attest", "item": brief.work_item, "citation": token, "entry": entry, "tree": f.tree, "why": why, "next": "mismatch"}),
                        );
                        a.mismatches.push(format!("citation off: {token} {why}"));
                    }
                }
            }
        } else {
            let ids = id_tokens(&entry);
            if ids.is_empty() && file_line_re().is_match(&entry) {
                a.file_lines += 1; // read evidence: counted, not checked
                continue;
            }
            if ids.is_empty() {
                // Text with no evidence id (a guard refusal gets none): unchecked, not fabricated.
                let text: String = entry.chars().take(80).collect();
                if !a.uncited.contains(&text) {
                    a.uncited.push(text);
                }
                continue;
            }
            for id in ids {
                if !seen_ids.insert(id.clone()) {
                    continue;
                }
                if evidence.iter().any(|e| e.id == id) {
                    a.verified_lines.push(evidence_label(evidence, &id));
                    a.verified_short.push(evidence_short(evidence, &id));
                    a.verified.push(id);
                } else {
                    a.mismatches.push(format!(
                        "evidence not issued: {id} was never given to this agent"
                    ));
                    a.fabricated.push(id);
                }
            }
        }
    }
    if !a.uncited.is_empty() {
        log(
            Level::Info,
            "brief: evidence text without an id",
            json!({"op": "attest", "item": brief.work_item, "count": a.uncited.len()}),
        );
    }
    // A reviewer's fail is proven by a failing run: exit != 0 backs a fail, not a met criterion.
    if r.verdict.as_deref() != Some("fail") {
        for m in r.acceptance.iter().filter(|m| m.met) {
            // An id cited inside text (`see E2`) counts like a leading one; each id once.
            let ids: BTreeSet<String> = m.evidence.iter().flat_map(|e| id_tokens(e)).collect();
            for e in ids
                .iter()
                .filter_map(|id| evidence.iter().find(|e| &e.id == id))
                .filter(|e| e.exit != Some(0))
            {
                a.mismatches.push(format!(
                    "evidence exit {}: {} backs {} as met",
                    exit_text(e.exit),
                    e.id,
                    m.id
                ));
            }
        }
    }
    let Some(f) = facts else {
        return a;
    };
    let changed: BTreeSet<&str> = f
        .added
        .iter()
        .chain(&f.modified)
        .chain(&f.deleted)
        .map(String::as_str)
        .collect();
    if writes_kind(&brief.kind) {
        let claimed: BTreeSet<&str> = r
            .added
            .iter()
            .map(String::as_str)
            .chain(r.modified.iter().map(|m| m.path.as_str()))
            .chain(r.deleted.iter().map(String::as_str))
            .collect();
        // A dir (`a/b/`) or glob (`a/**`) entry covers every changed file under it.
        let groups: Vec<&str> = claimed
            .iter()
            .copied()
            .filter(|p| p.ends_with('/') || p.contains('*'))
            .collect();
        let in_group = |p: &str, g: &str| {
            if g.ends_with('/') {
                p.starts_with(g)
            } else {
                glob_matches(g, p)
            }
        };
        let covered = |p: &str| groups.iter().any(|g| in_group(p, g));
        for p in claimed.difference(&changed) {
            if groups.contains(p) && changed.iter().any(|c| in_group(c, p)) {
                continue;
            }
            a.mismatches.push(format!(
                "not changed: {p} is claimed but git shows no change"
            ));
        }
        for p in changed.difference(&claimed) {
            if covered(p) {
                a.skipped += 1;
                continue;
            }
            a.mismatches.push(format!(
                "not listed: {p} changed but the report does not list it"
            ));
        }
        for m in &r.modified {
            let (Some((s, e)), Some(hunks)) = (lines_of(&m.lines), f.hunks.get(&m.path)) else {
                continue;
            };
            if rewritten(f, &m.path, hunks) {
                a.skipped += 1;
                continue;
            }
            let lo = hunks.iter().map(|h| h.0).min().unwrap_or(1); // silent-ok: a hunk list is never empty
            let hi = hunks.iter().map(|h| h.1).max().unwrap_or(lo); // silent-ok: as above
            if s + LINE_SLACK < lo || e > hi + LINE_SLACK {
                a.mismatches.push(format!(
                    "line range off: {} {} vs hunks {}",
                    m.path,
                    m.lines,
                    ranges(hunks)
                ));
            }
        }
        for sym in f
            .symbols
            .iter()
            .filter(|s| !test_symbol(f, s) && !listed(&r.symbols, s))
        {
            if f.file_symbols
                .iter()
                .any(|(p, syms)| covered(p) && syms.contains(sym))
            {
                a.skipped += 1;
                continue;
            }
            a.unlisted_symbols.push(sym.clone());
        }
    }
    if !brief.files.write.is_empty() {
        for p in changed
            .iter()
            .filter(|p| !brief.files.write.iter().any(|g| glob_matches(g, p)))
        {
            a.mismatches
                .push(format!("out of scope: {p} is outside files.write"));
        }
    }
    a
}

/// A file whose hunks (new side) cover more than half of its lines in `f.tree`: a rewrite, so a
/// reported range cannot be judged. An unreadable file is never a rewrite.
fn rewritten(f: &Facts, path: &str, hunks: &[(usize, usize)]) -> bool {
    let Ok(text) = std::fs::read_to_string(f.tree.join(path)) else {
        return false;
    };
    let total = text.lines().count();
    let changed: usize = hunks.iter().map(|(s, e)| e.saturating_sub(*s) + 1).sum();
    total > 0 && changed * 2 > total
}

/// A changed symbol in test code: inside a `tests` module (`tests.` qualname prefix, a Rust
/// `#[cfg(test)] mod tests`) or found only in test-class paths (`common::policy::Class::Test`).
fn test_symbol(f: &Facts, sym: &str) -> bool {
    if sym.starts_with("tests.") {
        return true;
    }
    let ctx = common::policy::ClassCtx {
        state_dirs: &[],
        ignored: None,
        first_line: None,
    };
    let mut holders = f
        .file_symbols
        .iter()
        .filter(|(_, syms)| syms.iter().any(|s| s == sym))
        .map(|(p, _)| common::policy::Class::of(&f.tree, Path::new(p), &ctx))
        .peekable();
    holders.peek().is_some() && holders.all(|c| c == common::policy::Class::Test)
}

/// Kinds whose report claims file changes (the owner's kinds).
fn writes_kind(kind: &str) -> bool {
    kind == "new" || kind == "revision" || kind == "resume"
}

fn ranges(hunks: &[(usize, usize)]) -> String {
    hunks
        .iter()
        .map(|(a, b)| format!("{a}-{b}"))
        .collect::<Vec<_>>()
        .join(",")
}

impl Attestation {
    /// The `attestation W1/R2: ...` block appended to the `agent`/`send_message` result; its
    /// evidence part lists verified ids, FABRICATED (never issued) ids, checked citations and the
    /// count of text entries without an id (`none cited` only when nothing was cited).
    pub fn render(&self, facts: Option<&Facts>) -> String {
        self.render_as(facts, false)
    }

    /// The orchestrator copy: no codegraph symbols list, evidence entries without command text
    /// ([`evidence_short`]); every other part as [`Attestation::render`].
    pub fn render_short(&self, facts: Option<&Facts>) -> String {
        self.render_as(facts, true)
    }

    fn render_as(&self, facts: Option<&Facts>, short: bool) -> String {
        let mut parts = vec![format!(
            "attestation {}/{}: status {}",
            self.work_item, self.report_id, self.status
        )];
        if let Some(v) = &self.verdict {
            parts.push(format!("verdict {v}"));
        }
        match facts {
            Some(f) => {
                let branch = if f.branch.is_empty() { "-" } else { &f.branch };
                parts.push(format!(
                    "diff (system): +{} files, {} modified, {} deleted vs {} on {branch}",
                    f.added.len(),
                    f.modified.len(),
                    f.deleted.len(),
                    &f.base[..f.base.len().min(7)],
                ));
                let total = f.added.len() + f.modified.len() + f.deleted.len();
                let off = self
                    .mismatches
                    .iter()
                    .filter(|m| m.starts_with("not listed"))
                    .count();
                parts.push(format!(
                    "claims: {}/{total} paths match",
                    total.saturating_sub(off)
                ));
                if !short && !f.symbols.is_empty() {
                    parts.push(format!("symbols (codegraph): {}", f.symbols.join(", ")));
                }
            }
            None => parts.push("diff (system): not a git work tree, claims not judged".into()),
        }
        let labels = if short {
            &self.verified_short
        } else {
            &self.verified_lines
        };
        let lines = if labels.len() == self.verified.len() {
            labels
        } else {
            &self.verified
        };
        let mut ev: Vec<String> = lines.iter().map(|l| format!("{l} (verified)")).collect();
        ev.extend(
            self.fabricated
                .iter()
                .map(|id| format!("{id} cited but not issued (FABRICATED)")),
        );
        ev.extend(
            self.citations
                .iter()
                .map(|c| format!("{c} (citation checked)")),
        );
        if self.file_lines > 0 {
            ev.push(format!(
                "{} file:line citations (not checked)",
                self.file_lines
            ));
        }
        if !self.uncited.is_empty() {
            ev.push(format!(
                "{} text entries without an evidence id (not checked)",
                self.uncited.len()
            ));
        }
        if !self.unlisted_symbols.is_empty() {
            let n = self.unlisted_symbols.len();
            // The orchestrator copy keeps a count only (it has no symbols list either).
            let l = if short {
                n.to_string()
            } else {
                let mut l = self.unlisted_symbols[..n.min(5)].join(", ");
                if n > 5 {
                    l.push_str(&format!(" +{} more", n - 5));
                }
                l
            };
            parts.push(format!("symbols not in report (info): {l}"));
        }
        if ev.is_empty() {
            ev.push("none cited".into());
        }
        parts.push(format!("evidence: {}", ev.join(", ")));
        if !self.incomplete.is_empty() {
            parts.push(format!("incomplete: {}", self.incomplete.join(", ")));
        }
        if !self.violations.is_empty() {
            parts.push(format!(
                "violations: {} soft-blocked ({})",
                self.violations.len(),
                self.violations.join("; ")
            ));
        }
        if !self
            .mismatches
            .iter()
            .any(|m| m.starts_with("out of scope"))
        {
            parts.push("scope: all changed paths inside files.write".into());
        }
        if self.skipped > 0 {
            parts.push(format!(
                "{} range/symbol checks skipped (grouped path or rewrite)",
                self.skipped
            ));
        }
        let n = self.mismatches.len();
        // Mirrors tools/notebook.rs: `on_report` sets an owner report's item to `reported` and
        // stores a reviewer `pass` that is not clean as `pass-unverified`; `verdict` accepts only
        // after a reviewer `pass` with >= 1 verified evidence id, or with `override_reason`.
        let next = if self.clean() {
            ""
        } else if self.reviewer && self.verdict.as_deref() == Some("pass") {
            " → counts as pass-unverified, the item is not reviewed; accept refused until a clean reviewer pass, or give override_reason"
        } else if self.reviewer {
            " → check these"
        } else {
            " → check these; accept still needs a clean reviewer pass with at least 1 verified evidence id, or override_reason"
        };
        parts.push(format!("mismatches: {n}{next}"));
        let mut text = parts.join("; ");
        for m in &self.mismatches {
            text.push_str("\n- ");
            text.push_str(m);
        }
        text
    }

    /// Clean = no mismatch, nothing fabricated, nothing required missing.
    pub fn clean(&self) -> bool {
        self.mismatches.is_empty() && self.fabricated.is_empty() && self.incomplete.is_empty()
    }
}

/// `E1 exit 0 `cargo test x::` +2 lines: test result: ok` (design orchestrator-result-digest
/// D2): the command's first line clipped 100, ` +<n> lines` when it had more, then the
/// output's last line clipped 100 when not empty. An id with no record = the id alone.
fn evidence_label(evidence: &[Evidence], id: &str) -> String {
    let Some(e) = evidence.iter().find(|e| e.id == id) else {
        return id.to_owned();
    };
    let first = e.command.lines().next().unwrap_or_default().trim(); // silent-ok: no line = empty command
    let extra = e.command.lines().count().saturating_sub(1);
    let mut label = format!(
        "{id} exit {} `{}`",
        exit_text(e.exit),
        common::text::clip_fit(first, 100)
    );
    if extra > 0 {
        label.push_str(&format!(" +{extra} lines"));
    }
    let last = e.last_line.trim();
    if !last.is_empty() {
        label.push_str(&format!(": {}", common::text::clip_fit(last, 100)));
    }
    label
}

/// `E1 exit 0: test result: ok` (the orchestrator copy): no command text, the output's last
/// line clipped 80, none = `E1 exit 0`. An id with no record = the id alone.
fn evidence_short(evidence: &[Evidence], id: &str) -> String {
    let Some(e) = evidence.iter().find(|e| e.id == id) else {
        return id.to_owned();
    };
    let mut label = format!("{id} exit {}", exit_text(e.exit));
    let last = e.last_line.trim();
    if !last.is_empty() {
        label.push_str(&format!(": {}", common::text::clip_fit(last, 80)));
    }
    label
}

/// Env: `[orchestrator] result_digest`, set by the bot; `0`/`false` = a role child's result
/// reaches the orchestrator whole (the kill switch).
pub const RESULT_DIGEST_ENV: &str = "SAENGHARNESS_RESULT_DIGEST";

/// [`RESULT_DIGEST_ENV`] is not `0`/`false` (unset = on).
pub fn digest_on() -> bool {
    !std::env::var(RESULT_DIGEST_ENV)
        .is_ok_and(|r| matches!(r.trim().to_ascii_lowercase().as_str(), "0" | "false"))
}

/// Most acceptance, defect or mismatch lines a digest shows; the rest is `(+n more)`.
const DIGEST_LINES: usize = 10;

/// `agents/<agent>/result-R<seq>.md`, relative to the orchestrator's session dir.
pub fn result_rel(agent: &str, seq: u32) -> String {
    format!("agents/{agent}/result-R{}.md", seq.max(1))
}

/// Write a child's full result once to `<child_dir>/result-R<seq>.md`, never overwriting: an
/// existing file with other text is an `Err`, with the same text `Ok`.
pub fn store_result(child_dir: &Path, seq: u32, text: &str) -> Result<PathBuf, String> {
    use std::io::Write;
    let path = child_dir.join(format!("result-R{}.md", seq.max(1)));
    let shown = path.display();
    std::fs::create_dir_all(child_dir).map_err(|e| format!("{shown}: {e}"))?;
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
    {
        Ok(mut f) => f
            .write_all(text.as_bytes())
            .map(|()| path.clone())
            .map_err(|e| format!("{shown}: {e}")),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            match std::fs::read_to_string(&path) {
                Ok(old) if old == text => Ok(path),
                Ok(_) => Err(format!(
                    "{shown}: exists with other text, never overwritten"
                )),
                Err(e) => Err(format!("{shown}: {e}")),
            }
        }
        Err(e) => Err(format!("{shown}: {e}")),
    }
}

/// `items` joined with `; `, at most [`DIGEST_LINES`] plus `(+n more)`; none = `-`.
fn capped(mut items: Vec<String>) -> String {
    if items.is_empty() {
        return "-".into();
    }
    let more = items.len().saturating_sub(DIGEST_LINES);
    items.truncate(DIGEST_LINES);
    if more > 0 {
        items.push(format!("(+{more} more)"));
    }
    items.join("; ")
}

/// The attestation block with its mismatch lines (`- ...`) capped at [`DIGEST_LINES`] plus
/// `(+n more)`; every other line unchanged.
pub fn short_attestation(block: &str) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut seen = 0;
    for l in block.lines() {
        if l.starts_with("- ") {
            seen += 1;
            if seen > DIGEST_LINES {
                continue;
            }
        }
        out.push(l.to_owned());
    }
    if seen > DIGEST_LINES {
        let at = out
            .iter()
            .rposition(|l| l.starts_with("- "))
            .map_or(out.len(), |i| i + 1);
        out.insert(at, format!("(+{} more)", seen - DIGEST_LINES));
    }
    out.join("\n")
}

/// The digest of a role child's result (design orchestrator-result-digest D1); `None` = no
/// parseable `SAENGHARNESS_REPORT` line (the text stays whole). `attestation` = the block, whose
/// `Blocked:` lines the digest repeats unchanged.
pub fn result_digest(
    text: &str,
    record: &BriefRecord,
    agent: &str,
    attestation: Option<&str>,
) -> Option<String> {
    let r = parse_report(text).ok().flatten()?;
    let flat = |s: &str, n: usize| {
        common::text::clip_fit(&s.split_whitespace().collect::<Vec<_>>().join(" "), n)
    };
    let dash = |s: String| if s.is_empty() { "-".to_owned() } else { s };
    let seq = record.seq.max(1);
    let acceptance = r
        .acceptance
        .iter()
        .map(|m| {
            let ev = if m.evidence.is_empty() {
                "(no evidence)".to_owned()
            } else {
                m.evidence.join(",")
            };
            format!("{} {} {ev}", m.id, if m.met { "met" } else { "NOT met" })
        })
        .collect();
    let defects = r
        .defects
        .iter()
        .map(|d| format!("{} {}: {}", d.id, flat(&d.at, 160), flat(&d.what, 160)))
        .collect();
    let blocked: Vec<&str> = attestation
        .into_iter()
        .flat_map(str::lines)
        .filter(|l| l.starts_with("Blocked: "))
        .collect();
    let before: Vec<&str> = text
        .lines()
        .take_while(|l| !l.trim().trim_matches('`').trim().starts_with(REPORT_MARKER))
        .collect();
    let summary = before
        .join("\n")
        .split("\n\n")
        .map(str::trim)
        .find(|p| !p.is_empty())
        .unwrap_or_default() // silent-ok: no prose = no summary
        .to_owned();
    let item = if r.work_item.is_empty() {
        &record.brief.work_item
    } else {
        &r.work_item
    };
    Some(format!(
        "Report {item}/R{seq} ({}): status {}; verdict {}\nacceptance: {}\ndefects: {}\nblocked: {}\nnotes: {}\nsummary: {}\nfull text: {} (notebook view agent={agent} shows it)",
        record.role,
        if r.status.is_empty() {
            "unknown"
        } else {
            &r.status
        },
        r.verdict.as_deref().unwrap_or("-"),
        capped(acceptance),
        capped(defects),
        if blocked.is_empty() {
            "-".to_owned()
        } else {
            format!("\n{}", blocked.join("\n"))
        },
        dash(flat(&r.notes, 300)),
        dash(flat(&summary, 300)),
        result_rel(agent, seq),
    ))
}

/// A defect's fingerprint: normalized `where` + `what` (case, spacing, line numbers folded).
pub fn defect_fp(defect: &Defect) -> String {
    let at = defect.at.trim().to_lowercase().replace('\\', "/");
    let file = at.split(':').next().unwrap_or_default(); // silent-ok: split yields one part at least
    let what: String = defect
        .what
        .to_lowercase()
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect();
    let what = what.split_whitespace().collect::<Vec<_>>().join(" ");
    format!("{file}|{what}")
}

/// The text before the first glob metacharacter, and whether there was one.
fn literal_prefix(glob: &str) -> (&str, bool) {
    match glob.find(['*', '?', '[', '{']) {
        Some(i) => (&glob[..i], true),
        None => (glob, false),
    }
}

fn glob_matches(glob: &str, path: &str) -> bool {
    common::policy::Scope::parse(&json!({"write": [glob]}).to_string())
        .is_ok_and(|s| s.allows(Path::new(""), Path::new(path)))
}

/// `agents/<name>/brief.json`: the brief a child runs under, what it was checked against.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct BriefRecord {
    pub brief: Brief,
    /// The child's role id (`coder`, `reviewer`, ...).
    pub role: String,
    /// Diff facts start here: the tree's HEAD at the item's first brief, or for a revision the
    /// previous report's `report_head` (when set); blank = not a git work tree.
    pub base: String,
    /// The tree's HEAD when this run's report was attested (`child_end`); blank = not yet.
    pub report_head: String,
    /// The child's working dir.
    pub tree: String,
    /// Briefs this child got so far: the report id is `R<seq>`.
    pub seq: u32,
}

/// The brief record of child session `dir`; `None` = it runs without one (a free prompt).
pub fn read_record(dir: &Path) -> Option<BriefRecord> {
    let path = dir.join(BRIEF_FILE);
    let text = std::fs::read_to_string(&path).ok()?; // silent-ok: no brief.json = a free-prompt child
    match serde_json::from_str(&text) {
        Ok(record) => Some(record),
        Err(e) => {
            log(
                Level::Error,
                "brief: record unreadable",
                json!({"op": "brief_record", "path": path.display().to_string(), "error": e.to_string(), "next": "the child's report is not attested"}),
            );
            None
        }
    }
}

/// Write `record` to `<dir>/brief.json`; ERROR on failure (the attestation then has no brief).
pub fn write_record(dir: &Path, record: &BriefRecord) {
    let path = dir.join(BRIEF_FILE);
    let written = serde_json::to_vec_pretty(record)
        .map_err(std::io::Error::other)
        .and_then(|bytes| {
            std::fs::create_dir_all(dir)?;
            std::fs::write(&path, bytes)
        });
    if let Err(e) = written {
        log(
            Level::Error,
            "brief: record write failed",
            json!({"op": "brief_record", "path": path.display().to_string(), "error": e.to_string(), "next": "the child runs, its report is not attested"}),
        );
    }
}

/// The child's run ended (the background registry, once per run): a text answer is attested
/// against its brief (`diff_facts` from `record.base`, the evidence it was issued) and recorded
/// in the orchestrator's Notebook (`notebook` = its session dir; `None` = none kept); a
/// violation marks the agent `violated`. Returns the block appended to the agent result.
pub fn child_end(
    record: &BriefRecord,
    agent: &str,
    child_dir: &Path,
    notebook: Option<&Path>,
    output: &crate::session::Output,
) -> Option<String> {
    child_end_both(record, agent, child_dir, notebook, output).map(|b| b.0)
}

/// [`child_end`] plus the orchestrator copy of the block (`(full, short)`; the short one is
/// [`Attestation::render_short`] with its mismatch lines capped by [`short_attestation`]).
pub fn child_end_both(
    record: &BriefRecord,
    agent: &str,
    child_dir: &Path,
    notebook: Option<&Path>,
    output: &crate::session::Output,
) -> Option<(String, String)> {
    use crate::session::Output;
    let parent = if notebook.is_some() {
        "orchestrator"
    } else {
        ""
    };
    let text = match output {
        Output::Text { text } => text,
        Output::PolicyViolation { .. } => {
            if let Some(nb) = notebook {
                note_violation(child_dir, nb, agent);
            }
            return None;
        }
        Output::Error { .. } => return None,
    };
    let parsed = parse_report(text);
    if let Err(e) = &parsed {
        log(
            Level::Warn,
            "brief: report unreadable",
            json!({"op": "attest", "agent": agent, "item": record.brief.work_item, "error": e, "next": "attested as unreadable"}),
        );
    }
    let report = parsed.clone().ok().flatten();
    let facts = if record.base.is_empty() {
        None
    } else {
        match diff_facts(Path::new(&record.tree), &record.base) {
            Ok(f) => Some(f),
            Err(e) => {
                log(
                    Level::Error,
                    "brief: diff facts failed",
                    json!({"op": "attest", "agent": agent, "tree": record.tree, "base": record.base, "error": e, "next": "claims not judged"}),
                );
                None
            }
        }
    };
    let report_id = format!("R{}", record.seq.max(1));
    let mut a = attest_parsed(
        &record.brief,
        &parsed,
        facts.as_ref(),
        &read_evidence(child_dir),
        &report_id,
    );
    a.violations = crate::policy_guard::soft_blocks(child_dir);
    if let Some(role) = common::policy::Role::of(&record.role) {
        let told = report.as_ref().map_or(&[][..], |r| r.blocked.as_slice());
        a.blocked = merge_blocked(system_blocked(child_dir, role, false), told);
    }
    if !record.base.is_empty() {
        match crate::shell_guard::git_out(Path::new(&record.tree), &["rev-parse", "HEAD"]) {
            Ok(head) => write_record(
                child_dir,
                &BriefRecord {
                    report_head: head.trim().to_owned(),
                    ..record.clone()
                },
            ),
            Err(e) => log(
                Level::Warn,
                "brief: report head unreadable",
                json!({"op": "report_head", "agent": agent, "tree": record.tree, "error": e, "next": "the next revision diffs from the old base"}),
            ),
        }
    }
    if let Some(nb) = notebook {
        let defects = report.as_ref().map_or(&[][..], |r| r.defects.as_slice());
        crate::tools::notebook::on_report(nb, parent, agent, &record.role, &a, defects);
    } else {
        log(
            Level::Info,
            "agent: report attested",
            json!({"op": "attest", "item": a.work_item, "agent": agent, "mismatches": a.mismatches.len(),
                   "verified": a.verified.len(), "fabricated": a.fabricated.len(), "notebook": false}),
        );
    }
    let blocked = blocked_lines(&a.blocked, notebook);
    let tail = format!(
        "{ATTESTED_BY} {}",
        common::policy::guard_tag(common::policy::GUARD_REPORT)
    );
    let finish = |mut block: String| {
        for line in &blocked {
            block.push('\n');
            block.push_str(line);
        }
        format!("{block}\n{tail}")
    };
    let short = short_attestation(&a.render_short(facts.as_ref()));
    Some((finish(a.render(facts.as_ref())), finish(short)))
}

/// A child's run ended in a policy violation (no attestation): its `Blocked:` lines, from this
/// run's soft blocks plus the violation line ([`system_blocked`] hard), routed for the
/// orchestrator; `None` = not a role child or nothing recorded.
pub fn violation_blocked(
    child_dir: &Path,
    child_role: &str,
    notebook: Option<&Path>,
) -> Option<String> {
    let role = common::policy::Role::of(child_role).filter(|r| !r.top_level())?;
    let lines = blocked_lines(&system_blocked(child_dir, role, true), notebook);
    (!lines.is_empty()).then(|| lines.join("\n"))
}

/// The blocks the system recorded in child session `child_dir` (design role-guidebook D4): each
/// soft block of this run (`policy_guard::SOFT_FILE`) and, when `hard` (the run ended in a
/// policy violation), its newest violation line; deduped by action + targets. System-attested:
/// present even when the child's report omits them.
pub fn system_blocked(child_dir: &Path, role: common::policy::Role, hard: bool) -> Vec<Blocked> {
    use crate::policy_guard;
    let text = std::fs::read_to_string(policy_guard::soft_file(child_dir)).unwrap_or_default(); // silent-ok: no file = no soft block
    let mut lines: Vec<Value> = text
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok()) // silent-ok: a torn line is skipped
        .collect();
    if hard && let Some(v) = policy_guard::last_violation(child_dir) {
        lines.push(v);
    }
    let strs = |v: &Value, k: &str| -> Vec<String> {
        v[k].as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|s| s.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default() // silent-ok: absent = empty
    };
    let system = lines.iter().map(|v| {
        let refusal = policy_guard::Refusal {
            role,
            tool: v["tool"].as_str().unwrap_or_default().to_owned(), // silent-ok: absent = blank
            paths: strs(v, "paths"),
            classes: strs(v, "classes")
                .iter()
                .filter_map(|id| {
                    common::policy::Class::ALL
                        .into_iter()
                        .find(|c| c.id() == id)
                })
                .collect(),
            reason: v["reason"].as_str().unwrap_or_default().to_owned(), // silent-ok: an old line has no reason
            // An unknown or absent kind (an old line) falls back to reason wording / class.
            kind: v["kind"]
                .as_str()
                .and_then(common::policy::guidebook::route)
                .map(|r| r.kind),
            layer: v["layer"].as_u64().map_or(policy_guard::LAYER, |l| l as u8),
            restored: false,
            quarantined: false,
        };
        let action = policy_guard::refusal_action(&refusal);
        let route = policy_guard::route(&action, role, None, &refusal.paths);
        Blocked {
            action: action.key(),
            authorized: route.ids(),
            guard: v["guard"]
                .as_str()
                .unwrap_or_else(|| crate::shell_guard::guard_id(&refusal))
                .to_owned(),
            targets: refusal.paths,
        }
    });
    merge_blocked(system.collect(), &[])
}

fn blocked_key(b: &Blocked) -> (String, Vec<String>) {
    let mut targets: Vec<String> = b.targets.iter().map(|t| t.replace('\\', "/")).collect();
    targets.sort();
    (b.action.trim().to_owned(), targets)
}

/// `system` first, then each `told` (the child's report) entry whose action + targets is new;
/// duplicates inside either list dropped.
pub fn merge_blocked(system: Vec<Blocked>, told: &[Blocked]) -> Vec<Blocked> {
    let mut seen = BTreeSet::new();
    system
        .into_iter()
        .chain(told.iter().cloned())
        .filter(|b| !b.action.trim().is_empty() && seen.insert(blocked_key(b)))
        .collect()
}

/// The `guidebook::Action` a [`Blocked::action`] key names: `write:<class>`, `read:<class>`, a
/// `GUARD_ROUTES` kind or a tool name the guidebook covers; `None` = unknown.
fn action_of(key: &str) -> Option<common::policy::guidebook::Action<'_>> {
    use common::policy::guidebook::{Action, GUARD_ROUTES};
    let class = |id: &str| {
        common::policy::Class::ALL
            .into_iter()
            .find(|c| c.id() == id)
    };
    if let Some(id) = key.strip_prefix("write:") {
        return class(id).map(Action::Write);
    }
    if let Some(id) = key.strip_prefix("read:") {
        return class(id).map(Action::Read);
    }
    if let Some(r) = GUARD_ROUTES.iter().find(|r| r.kind == key) {
        return Some(Action::Guard {
            id: r.id,
            kind: r.kind,
        });
    }
    let known = crate::tools::role_guide::tool_names().iter().any(|t| {
        t == key
            || t.strip_suffix('*')
                .is_some_and(|prefix| key.starts_with(prefix))
    });
    known.then_some(Action::Tool(key))
}

/// One `Blocked: <action> on <targets>; authorized: [..]; next: ..` line per block (design
/// role-guidebook D5): `authorized` and `next` are `policy_guard::route` for the orchestrator
/// (`notebook` = its session dir: a path an active item owns routes to that item's owner). An
/// action the guidebook does not know keeps the child's `authorized`.
pub fn blocked_lines(blocked: &[Blocked], notebook: Option<&Path>) -> Vec<String> {
    let lines: Vec<String> = blocked
        .iter()
        .map(|b| {
            let targets = if b.targets.is_empty() {
                "-".to_owned()
            } else {
                b.targets.join(", ")
            };
            let route = match action_of(b.action.trim()) {
                Some(action) => crate::policy_guard::route(
                    &action,
                    common::policy::Role::Orchestrator,
                    notebook,
                    &b.targets,
                )
                .text(),
                None => format!(
                    "authorized: [{}]; next: unknown action; ask role_guide {{action}} for its route",
                    b.authorized.join(", ")
                ),
            };
            format!("Blocked: {} on {targets}; {route}", b.action.trim())
        })
        .collect();
    if !lines.is_empty() {
        log(
            Level::Info,
            "brief: blocked routed",
            json!({"op": "blocked", "count": lines.len(), "actions": blocked.iter().map(|b| b.action.as_str()).collect::<Vec<_>>()}),
        );
    }
    lines
}

/// A child's run ended in a violation: the orchestrator's Notebook marks it `violated` with the
/// strike of its newest violation line (none = 1).
pub fn note_violation(child_dir: &Path, notebook: &Path, agent: &str) {
    let strike = crate::policy_guard::last_violation(child_dir)
        .and_then(|v| v["strike"].as_u64())
        .map_or(1, |s| u32::try_from(s).unwrap_or(u32::MAX)); // silent-ok: no line = strike 1, a huge one saturates
    crate::tools::notebook::on_violation(notebook, "orchestrator", agent, strike);
}

/// Two write globs overlap unless their literal prefixes diverge (conservative); a literal path
/// is matched against the other glob exactly.
pub fn globs_overlap(a: &str, b: &str) -> bool {
    let (a, b) = (a.replace('\\', "/"), b.replace('\\', "/"));
    let ((pa, wild_a), (pb, wild_b)) = (literal_prefix(&a), literal_prefix(&b));
    match (wild_a, wild_b) {
        (false, false) => a == b,
        (true, false) => glob_matches(&a, &b),
        (false, true) => glob_matches(&b, &a),
        (true, true) => pa.starts_with(pb) || pb.starts_with(pa),
    }
}
